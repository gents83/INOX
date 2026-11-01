use std::{
    any::Any,
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex, RwLock, Weak,
    },
    thread,
};

#[cfg(test)]
use std::sync::Barrier;

use inox_uid::Uid;

use crate::{
    schedule::graph::ScheduleJobSpec, JobHandle, PhaseWaitPolicy, Phases, ScheduleGraph,
    ScheduleGraphError, Worker,
};

fn reserve_job_handles(next_job: &AtomicU64, count: usize) -> Result<u64, ScheduleGraphError> {
    let count = u64::try_from(count).map_err(|_| ScheduleGraphError::JobHandleExhausted)?;
    next_job
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |next| {
            next.checked_add(count)
        })
        .map_err(|_| ScheduleGraphError::JobHandleExhausted)
}

#[cfg(not(target_arch = "wasm32"))]
const NUM_WORKER_THREADS: usize = 5;
#[cfg(not(target_arch = "wasm32"))]
pub(super) const COMPLETION_BUFFER_BATCH_SIZE: usize = 32;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MAX_DEFERRED_COMPLETIONS_PER_BUFFER: usize = 256;
pub type JobId = Uid;
pub const INDEPENDENT_JOB_ID: JobId = inox_uid::generate_static_uid_from_string("IndependentJob");

#[cfg(feature = "scheduler-perf-instrumentation")]
#[derive(Clone, Copy, Debug, Default)]
pub struct IdleDispatchMetrics {
    pub idle_dispatch_attempts: usize,
    pub idle_dispatch_no_waiters: usize,
    pub idle_dispatch_state_lock_entries: usize,
    pub idle_dispatch_fast_skips: usize,
    pub idle_completion_records_drained: usize,
    pub completion_records_drained: usize,
    pub max_completion_buffer_len: usize,
    pub forced_completion_buffer_drains: usize,
    pub completion_buffer_lock_attempts: usize,
    pub completion_buffer_push_batches: usize,
    pub completion_records_pushed: usize,
    pub max_completion_batch_len: usize,
}

#[cfg(feature = "scheduler-perf-instrumentation")]
impl IdleDispatchMetrics {
    pub fn merge(&mut self, other: Self) {
        self.idle_dispatch_attempts += other.idle_dispatch_attempts;
        self.idle_dispatch_no_waiters += other.idle_dispatch_no_waiters;
        self.idle_dispatch_state_lock_entries += other.idle_dispatch_state_lock_entries;
        self.idle_dispatch_fast_skips += other.idle_dispatch_fast_skips;
        self.idle_completion_records_drained += other.idle_completion_records_drained;
        self.completion_records_drained += other.completion_records_drained;
        self.max_completion_buffer_len = self
            .max_completion_buffer_len
            .max(other.max_completion_buffer_len);
        self.forced_completion_buffer_drains += other.forced_completion_buffer_drains;
        self.completion_buffer_lock_attempts += other.completion_buffer_lock_attempts;
        self.completion_buffer_push_batches += other.completion_buffer_push_batches;
        self.completion_records_pushed += other.completion_records_pushed;
        self.max_completion_batch_len = self
            .max_completion_batch_len
            .max(other.max_completion_batch_len);
    }
}

#[derive(Clone)]
pub(super) struct JobCompletion {
    handle: Option<JobHandle>,
    failure: Option<Box<ScheduleGraphError>>,
    #[cfg(not(target_arch = "wasm32"))]
    phase_became_ready: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl JobCompletion {
    pub(super) fn requires_immediate_flush(&self) -> bool {
        self.failure.is_some() || self.phase_became_ready
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        return (*message).to_owned();
    }
    "non-string panic payload".to_owned()
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(super) struct CompletionBuffer {
    jobs: Mutex<Vec<JobCompletion>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl CompletionBuffer {
    fn try_push_batch(
        &self,
        completions: &mut Vec<JobCompletion>,
        max_len: usize,
    ) -> Result<usize, ()> {
        let mut jobs = self.jobs.lock().unwrap();
        let new_len = jobs.len().saturating_add(completions.len());
        if new_len > max_len {
            return Err(());
        }
        jobs.append(completions);
        Ok(jobs.len())
    }

    fn drain(&self) -> Vec<JobCompletion> {
        std::mem::take(&mut *self.jobs.lock().unwrap())
    }
}

#[derive(Debug, Default)]
pub(crate) struct ReadySnapshot {
    graph_revision: u64,
    waiting_revision: u64,
    ready_jobs: Vec<JobHandle>,
    valid: bool,
}

impl ReadySnapshot {
    pub(crate) fn ready_jobs(
        &self,
        graph_revision: u64,
        waiting_revision: u64,
    ) -> Option<&[JobHandle]> {
        (self.valid
            && self.graph_revision == graph_revision
            && self.waiting_revision == waiting_revision)
            .then_some(self.ready_jobs.as_slice())
    }

    pub(crate) fn store(
        &mut self,
        graph_revision: u64,
        waiting_revision: u64,
        ready_jobs: Vec<JobHandle>,
    ) {
        self.graph_revision = graph_revision;
        self.waiting_revision = waiting_revision;
        self.ready_jobs = ready_jobs;
        self.valid = true;
    }

    fn invalidate(&mut self) {
        self.ready_jobs.clear();
        self.valid = false;
    }
}

pub struct Job {
    func: Option<Box<dyn FnOnce() + Send + Sync>>,
    pending_jobs: Arc<AtomicUsize>,
    name: String,
    pending_counted: bool,
    phase_wait_counter: Option<Arc<AtomicUsize>>,
    handle: Option<JobHandle>,
    dispatcher: Option<Weak<JobDispatcher>>,
}

unsafe impl Sync for Job {}
unsafe impl Send for Job {}

impl Job {
    pub fn new<F>(name: impl Into<String>, func: F, pending_jobs: Arc<AtomicUsize>) -> Self
    where
        F: FnOnce() + Send + Sync + 'static,
    {
        pending_jobs.fetch_add(1, Ordering::Relaxed);
        Self {
            func: Some(Box::new(func)),
            pending_jobs,
            name: name.into(),
            pending_counted: true,
            phase_wait_counter: None,
            handle: None,
            dispatcher: None,
        }
    }

    pub fn get_name(&self) -> &str {
        self.name.as_str()
    }

    pub(super) fn attach_dispatcher(&mut self, dispatcher: &Arc<JobDispatcher>) {
        self.dispatcher = Some(Arc::downgrade(dispatcher));
    }

    pub fn execute(self) {
        let dispatcher = self.dispatcher.clone();
        if let Some(completion) = self.execute_with_completion() {
            let failure = completion.failure.clone();
            if let Some(dispatcher) = dispatcher.and_then(|dispatcher| dispatcher.upgrade()) {
                dispatcher.complete_inline(completion);
            }
            if let Some(failure) = failure {
                std::panic::panic_any(*failure);
            }
        }
    }

    pub(super) fn execute_with_completion(mut self) -> Option<JobCompletion> {
        inox_profiler::scoped_profile!("Job {}", self.name);
        let func = self.func.take().expect("job function is present");
        let failure = catch_unwind(AssertUnwindSafe(func)).err().map(|payload| {
            Box::new(ScheduleGraphError::JobPanicked {
                handle: self.handle,
                job: self.name.clone(),
                message: panic_message(payload.as_ref()),
            })
        });
        if failure.is_some() {
            if let Some(dispatcher) = self.dispatcher.as_ref().and_then(Weak::upgrade) {
                dispatcher.failure_pending.store(true, Ordering::Release);
                if self.phase_wait_counter.is_some() {
                    dispatcher
                        .phase_failure_pending
                        .store(true, Ordering::Release);
                }
            }
        }
        self.pending_jobs.fetch_sub(1, Ordering::Relaxed);
        self.pending_counted = false;
        let phase_became_ready = self
            .phase_wait_counter
            .as_ref()
            .is_some_and(|counter| counter.fetch_sub(1, Ordering::AcqRel) == 1);
        self.name.clear();
        #[cfg(target_arch = "wasm32")]
        let _ = phase_became_ready;
        #[cfg(not(target_arch = "wasm32"))]
        let completion_required = self.handle.is_some() || phase_became_ready || failure.is_some();
        #[cfg(target_arch = "wasm32")]
        let completion_required = self.handle.is_some() || failure.is_some();
        completion_required.then_some(JobCompletion {
            handle: self.handle,
            failure,
            #[cfg(not(target_arch = "wasm32"))]
            phase_became_ready,
        })
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !self.pending_counted {
            return;
        }
        self.pending_jobs.fetch_sub(1, Ordering::Relaxed);
        self.pending_counted = false;
        let phase_became_ready = self
            .phase_wait_counter
            .as_ref()
            .is_some_and(|counter| counter.fetch_sub(1, Ordering::AcqRel) == 1);
        #[cfg(target_arch = "wasm32")]
        let _ = phase_became_ready;
        #[cfg(not(target_arch = "wasm32"))]
        let completion_needed = self.handle.is_some() || phase_became_ready;
        #[cfg(target_arch = "wasm32")]
        let completion_needed = self.handle.is_some();
        if completion_needed {
            if let Some(dispatcher) = self.dispatcher.as_ref().and_then(Weak::upgrade) {
                dispatcher.complete_inline(JobCompletion {
                    handle: self.handle,
                    failure: None,
                    #[cfg(not(target_arch = "wasm32"))]
                    phase_became_ready,
                });
            }
        }
    }
}

pub type JobHandlerRw = Arc<RwLock<JobHandler>>;
pub type JobReceiverRw = Arc<Mutex<Receiver<Job>>>;

#[cfg(test)]
pub(crate) fn pause_next_waiting_job_publication(
    handler: &JobHandlerRw,
    published: Arc<Barrier>,
    resume: Arc<Barrier>,
) {
    let dispatcher = handler.read().unwrap().dispatcher.clone();
    *dispatcher.publication_barriers.lock().unwrap() = Some((published, resume));
}

#[cfg(test)]
pub(crate) fn pause_next_worker_failure_buffered(
    handler: &JobHandlerRw,
    published: Arc<Barrier>,
    resume: Arc<Barrier>,
) {
    let dispatcher = handler.read().unwrap().dispatcher.clone();
    *dispatcher.failure_buffer_barriers.lock().unwrap() = Some((published, resume));
}

#[cfg(all(test, feature = "scheduler-perf-instrumentation"))]
pub(crate) fn dispatch_idle_once_for_test(handler: &JobHandlerRw) {
    handler
        .read()
        .unwrap()
        .dispatcher
        .dispatch_ready_from_idle();
}

#[cfg(test)]
pub(crate) fn set_next_job_raw_for_test(handler: &JobHandlerRw, raw: u64) {
    let dispatcher = handler.read().unwrap().dispatcher.clone();
    dispatcher.next_job.store(raw, Ordering::Release);
    dispatcher.state.lock().unwrap().graph.set_handle_floor(raw);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobPriority {
    High = 0,
    Medium = 1,
    Low = 2,
    Count = 3,
}

impl From<usize> for JobPriority {
    fn from(value: usize) -> Self {
        match value {
            0 => JobPriority::High,
            1 => JobPriority::Medium,
            2 => JobPriority::Low,
            3 => JobPriority::Count,
            _ => panic!("Invalid job priority"),
        }
    }
}

pub(crate) struct PhaseJobSpec {
    pub category: JobId,
    pub name: String,
    pub priority: JobPriority,
    pub predecessors: Vec<usize>,
    pub func: Box<dyn FnOnce() + Send + Sync>,
}

struct PhaseJobSubmission {
    job: Job,
    priority: JobPriority,
    predecessors: Vec<usize>,
}

struct JobChannel {
    sender: Sender<Job>,
    receiver: JobReceiverRw,
}

impl Default for JobChannel {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self {
            sender,
            receiver: Arc::new(Mutex::new(receiver)),
        }
    }
}

struct DispatchState {
    graph: ScheduleGraph,
    waiting_jobs: HashMap<JobHandle, Job>,
    job_batch_depth: usize,
    graph_revision: u64,
    waiting_revision: u64,
    ready_snapshot: ReadySnapshot,
    candidate_scratch: Vec<JobHandle>,
    job_failure: Option<ScheduleGraphError>,
}

impl DispatchState {
    fn graph_changed(&mut self) {
        self.graph_revision = self.graph_revision.wrapping_add(1);
        self.ready_snapshot.invalidate();
    }

    fn waiting_jobs_changed(&mut self) {
        self.waiting_revision = self.waiting_revision.wrapping_add(1);
        self.ready_snapshot.invalidate();
    }
}

struct JobSubmissionBatchGuard<'a> {
    depth: &'a AtomicUsize,
}

impl<'a> JobSubmissionBatchGuard<'a> {
    fn new(depth: &'a AtomicUsize) -> Self {
        depth.fetch_add(1, Ordering::AcqRel);
        Self { depth }
    }
}

impl Drop for JobSubmissionBatchGuard<'_> {
    fn drop(&mut self) {
        self.depth.fetch_sub(1, Ordering::Release);
    }
}

pub(super) struct JobDispatcher {
    state: Mutex<DispatchState>,
    next_job: AtomicU64,
    job_batch_depth: AtomicUsize,
    sender: Sender<Job>,
    #[cfg(not(target_arch = "wasm32"))]
    completion_buffers: Mutex<Vec<Arc<CompletionBuffer>>>,
    worker_threads: Mutex<Vec<thread::Thread>>,
    worker_count: AtomicUsize,
    next_worker: AtomicUsize,
    #[cfg(not(target_arch = "wasm32"))]
    phase_waiter: Mutex<Option<thread::Thread>>,
    waiting_jobs_count: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    idle_dispatch_attempts: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    idle_dispatch_no_waiters: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    idle_dispatch_state_lock_entries: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    idle_dispatch_fast_skips: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    idle_completion_records_drained: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    completion_records_drained: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    max_completion_buffer_len: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    forced_completion_buffer_drains: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    completion_buffer_lock_attempts: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    completion_buffer_push_batches: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    completion_records_pushed: AtomicUsize,
    #[cfg(feature = "scheduler-perf-instrumentation")]
    max_completion_batch_len: AtomicUsize,
    failure_pending: AtomicBool,
    phase_failure_pending: AtomicBool,
    closed: AtomicBool,
    #[cfg(test)]
    publication_barriers: Mutex<Option<(Arc<Barrier>, Arc<Barrier>)>>,
    #[cfg(test)]
    failure_buffer_barriers: Mutex<Option<(Arc<Barrier>, Arc<Barrier>)>>,
}

#[cfg(not(target_arch = "wasm32"))]
struct PhaseWaitRegistration<'a> {
    dispatcher: &'a JobDispatcher,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> PhaseWaitRegistration<'a> {
    fn new(dispatcher: &'a JobDispatcher) -> Self {
        *dispatcher.phase_waiter.lock().unwrap() = Some(thread::current());
        Self { dispatcher }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for PhaseWaitRegistration<'_> {
    fn drop(&mut self) {
        *self.dispatcher.phase_waiter.lock().unwrap() = None;
    }
}

impl JobDispatcher {
    fn new(sender: Sender<Job>) -> Self {
        Self {
            state: Mutex::new(DispatchState {
                graph: ScheduleGraph::default(),
                waiting_jobs: HashMap::new(),
                job_batch_depth: 0,
                graph_revision: 0,
                waiting_revision: 0,
                ready_snapshot: ReadySnapshot::default(),
                candidate_scratch: Vec::new(),
                job_failure: None,
            }),
            next_job: AtomicU64::new(0),
            job_batch_depth: AtomicUsize::new(0),
            sender,
            #[cfg(not(target_arch = "wasm32"))]
            completion_buffers: Mutex::new(Vec::new()),
            worker_threads: Mutex::new(Vec::new()),
            worker_count: AtomicUsize::new(0),
            next_worker: AtomicUsize::new(0),
            #[cfg(not(target_arch = "wasm32"))]
            phase_waiter: Mutex::new(None),
            waiting_jobs_count: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            idle_dispatch_attempts: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            idle_dispatch_no_waiters: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            idle_dispatch_state_lock_entries: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            idle_dispatch_fast_skips: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            idle_completion_records_drained: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            completion_records_drained: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            max_completion_buffer_len: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            forced_completion_buffer_drains: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            completion_buffer_lock_attempts: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            completion_buffer_push_batches: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            completion_records_pushed: AtomicUsize::new(0),
            #[cfg(feature = "scheduler-perf-instrumentation")]
            max_completion_batch_len: AtomicUsize::new(0),
            failure_pending: AtomicBool::new(false),
            phase_failure_pending: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            #[cfg(test)]
            publication_barriers: Mutex::new(None),
            #[cfg(test)]
            failure_buffer_barriers: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn pause_after_waiting_job_insert(&self) {
        if let Some((published, resume)) = self.publication_barriers.lock().unwrap().take() {
            published.wait();
            resume.wait();
        }
    }

    #[cfg(test)]
    fn pause_after_worker_failure_buffered(&self) {
        if let Some((published, resume)) = self.failure_buffer_barriers.lock().unwrap().take() {
            published.wait();
            resume.wait();
        }
    }

    fn submit(
        self: &Arc<Self>,
        mut job: Job,
        phase: Option<Phases>,
        priority: JobPriority,
        after: &[JobHandle],
    ) -> Result<JobHandle, ScheduleGraphError> {
        if priority == JobPriority::Count {
            return Err(ScheduleGraphError::InvalidPriority);
        }
        if phase.is_none()
            && after.is_empty()
            && self.job_batch_depth.load(Ordering::Acquire) == 0
            && self.waiting_jobs_count.load(Ordering::Acquire) == 0
        {
            let state = self.state.lock().unwrap();
            if self.closed.load(Ordering::Acquire) {
                return Err(ScheduleGraphError::FrameNotActive);
            }
            if state.job_batch_depth == 0
                && state.waiting_jobs.is_empty()
                && state.job_failure.is_none()
                && !self.failure_pending.load(Ordering::Acquire)
                && self.waiting_jobs_count.load(Ordering::Acquire) == 0
            {
                let raw_handle = reserve_job_handles(&self.next_job, 1)?;
                let handle = JobHandle::try_from_raw(raw_handle)
                    .ok_or(ScheduleGraphError::JobHandleExhausted)?;
                job.handle = Some(handle);
                let result = self.sender.send(job);
                drop(state);
                if let Err(error) = result {
                    eprintln!("could not send independent job to the worker queue: {error}");
                } else {
                    self.wake_workers(1);
                }
                return Ok(handle);
            }
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(ScheduleGraphError::FrameNotActive);
        }

        let (handle, dispatched) = {
            let mut state = self.state.lock().unwrap();
            if self.closed.load(Ordering::Acquire) {
                return Err(ScheduleGraphError::FrameNotActive);
            }
            if !after.is_empty() {
                self.drain_completed_locked(&mut state, false);
            }
            let raw_handle = reserve_job_handles(&self.next_job, 1)?;
            let handle = JobHandle::try_from_raw(raw_handle)
                .ok_or(ScheduleGraphError::JobHandleExhausted)?;
            let handle_limit = self.next_job.load(Ordering::Acquire);
            if let Err(error) =
                state
                    .graph
                    .register_dispatched_job(handle, phase, priority, after, handle_limit)
            {
                state.graph.invalidate_dispatched_handle(handle);
                return Err(error);
            }
            state.graph_changed();
            job.phase_wait_counter = phase.and_then(|_| state.graph.job_phase_wait_counter(handle));
            job.handle = Some(handle);
            let dispatched = if state.job_batch_depth > 0 {
                state.waiting_jobs.insert(handle, job);
                state.waiting_jobs_changed();
                self.waiting_jobs_count.fetch_add(1, Ordering::Release);
                0
            } else if state.job_failure.is_none()
                && !self.failure_pending.load(Ordering::Acquire)
                && after.is_empty()
                && state.waiting_jobs.is_empty()
                && state.graph.take_ready_job(handle)?
            {
                if let Err(error) = self.sender.send(job) {
                    eprintln!("could not send graph-ready job to the worker queue: {error}");
                    0
                } else {
                    1
                }
            } else {
                state.waiting_jobs.insert(handle, job);
                state.waiting_jobs_changed();
                #[cfg(test)]
                self.pause_after_waiting_job_insert();
                self.waiting_jobs_count.fetch_add(1, Ordering::Release);
                if after.is_empty() {
                    0
                } else {
                    self.dispatch_ready_locked(&mut state)
                }
            };
            (handle, dispatched)
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        Ok(handle)
    }

    fn submit_phase_jobs(
        self: &Arc<Self>,
        phase: Phases,
        submissions: Vec<PhaseJobSubmission>,
    ) -> Result<(), ScheduleGraphError> {
        if submissions.is_empty() {
            return Ok(());
        }
        let _submission_batch = JobSubmissionBatchGuard::new(&self.job_batch_depth);
        let independent = submissions
            .iter()
            .all(|submission| submission.predecessors.is_empty());
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            if self.closed.load(Ordering::Acquire) {
                return Err(ScheduleGraphError::FrameNotActive);
            }
            if independent
                && state.job_batch_depth == 0
                && state.job_failure.is_none()
                && !self.failure_pending.load(Ordering::Acquire)
            {
                let priorities: Vec<_> = submissions
                    .iter()
                    .map(|submission| submission.priority)
                    .collect();
                let counters = state
                    .graph
                    .register_independent_phase_batch(phase, &priorities)?;
                for (mut submission, phase_wait_counter) in submissions.into_iter().zip(counters) {
                    submission.job.phase_wait_counter = phase_wait_counter;
                    if let Err(error) = self.sender.send(submission.job) {
                        eprintln!(
                            "could not send independent phase job to the worker queue: {error}"
                        );
                    }
                }
                priorities.len()
            } else {
                let specs: Vec<_> = submissions
                    .iter()
                    .map(|submission| ScheduleJobSpec {
                        priority: submission.priority,
                        predecessors: submission.predecessors.clone(),
                    })
                    .collect();
                self.drain_completed_locked(&mut state, false);
                let first_handle = reserve_job_handles(&self.next_job, specs.len())?;
                let handle_end = self.next_job.load(Ordering::Acquire);
                let handles: Vec<_> = (first_handle..handle_end)
                    .map(|raw| {
                        JobHandle::try_from_raw(raw)
                            .expect("reserved job-handle ranges exclude u64::MAX")
                    })
                    .collect();
                let registrations = match state
                    .graph
                    .register_jobs_batch_with_handles(phase, &specs, &handles)
                {
                    Ok(registrations) => registrations,
                    Err(error) => {
                        state.graph.invalidate_dispatched_handles(&handles);
                        return Err(error);
                    }
                };
                state.graph_changed();
                for (mut submission, registration) in submissions.into_iter().zip(registrations) {
                    submission.job.phase_wait_counter = registration.phase_wait_counter;
                    submission.job.handle = Some(registration.handle);
                    state
                        .waiting_jobs
                        .insert(registration.handle, submission.job);
                }
                state.waiting_jobs_changed();
                self.waiting_jobs_count
                    .fetch_add(specs.len(), Ordering::Release);
                self.dispatch_ready_locked(&mut state)
            }
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        Ok(())
    }

    fn begin_phase_job_batch(&self) -> Result<(), ScheduleGraphError> {
        let mut state = self.state.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return Err(ScheduleGraphError::FrameNotActive);
        }
        state.job_batch_depth += 1;
        self.job_batch_depth.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    fn end_phase_job_batch(&self) -> Result<(), ScheduleGraphError> {
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            if state.job_batch_depth == 0 {
                return Err(ScheduleGraphError::JobBatchNotActive);
            }
            state.job_batch_depth -= 1;
            if state.job_batch_depth == 0 {
                self.dispatch_ready_locked(&mut state)
            } else {
                0
            }
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        self.job_batch_depth.fetch_sub(1, Ordering::Release);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn dispatch_ready_from_idle(&self) {
        #[cfg(feature = "scheduler-perf-instrumentation")]
        self.idle_dispatch_attempts.fetch_add(1, Ordering::Relaxed);
        let no_graph_waiters = self.waiting_jobs_count.load(Ordering::Acquire) == 0;
        #[cfg(feature = "scheduler-perf-instrumentation")]
        if no_graph_waiters {
            self.idle_dispatch_no_waiters
                .fetch_add(1, Ordering::Relaxed);
        }
        if no_graph_waiters
            && self.job_batch_depth.load(Ordering::Acquire) == 0
            && !self.failure_pending.load(Ordering::Acquire)
            && !self.closed.load(Ordering::Acquire)
        {
            #[cfg(feature = "scheduler-perf-instrumentation")]
            self.idle_dispatch_fast_skips
                .fetch_add(1, Ordering::Relaxed);
            return;
        }
        #[cfg(feature = "scheduler-perf-instrumentation")]
        self.idle_dispatch_state_lock_entries
            .fetch_add(1, Ordering::Relaxed);
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            self.dispatch_ready_locked_from_idle(&mut state)
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
    }

    pub(super) fn dispatch_ready(&self) {
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            self.dispatch_ready_locked(&mut state)
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
    }

    #[cfg(feature = "scheduler-perf-instrumentation")]
    fn idle_dispatch_metrics(&self) -> IdleDispatchMetrics {
        IdleDispatchMetrics {
            idle_dispatch_attempts: self.idle_dispatch_attempts.load(Ordering::Relaxed),
            idle_dispatch_no_waiters: self.idle_dispatch_no_waiters.load(Ordering::Relaxed),
            idle_dispatch_state_lock_entries: self
                .idle_dispatch_state_lock_entries
                .load(Ordering::Relaxed),
            idle_dispatch_fast_skips: self.idle_dispatch_fast_skips.load(Ordering::Relaxed),
            idle_completion_records_drained: self
                .idle_completion_records_drained
                .load(Ordering::Relaxed),
            completion_records_drained: self.completion_records_drained.load(Ordering::Relaxed),
            max_completion_buffer_len: self.max_completion_buffer_len.load(Ordering::Relaxed),
            forced_completion_buffer_drains: self
                .forced_completion_buffer_drains
                .load(Ordering::Relaxed),
            completion_buffer_lock_attempts: self
                .completion_buffer_lock_attempts
                .load(Ordering::Relaxed),
            completion_buffer_push_batches: self
                .completion_buffer_push_batches
                .load(Ordering::Relaxed),
            completion_records_pushed: self.completion_records_pushed.load(Ordering::Relaxed),
            max_completion_batch_len: self.max_completion_batch_len.load(Ordering::Relaxed),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn create_completion_buffer(&self) -> Arc<CompletionBuffer> {
        let buffer = Arc::new(CompletionBuffer::default());
        self.completion_buffers.lock().unwrap().push(buffer.clone());
        buffer
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn drain_completed_locked(&self, state: &mut DispatchState, _idle_dispatch: bool) {
        let mut graph_changed = false;
        for buffer in self.completion_buffers.lock().unwrap().iter() {
            let completions = buffer.drain();
            #[cfg(feature = "scheduler-perf-instrumentation")]
            {
                let drained = completions.len();
                self.completion_records_drained
                    .fetch_add(drained, Ordering::Relaxed);
                if _idle_dispatch {
                    self.idle_completion_records_drained
                        .fetch_add(drained, Ordering::Relaxed);
                }
            }
            for completion in completions {
                if let Some(failure) = completion.failure {
                    state.job_failure.get_or_insert(*failure);
                    self.phase_failure_pending.store(false, Ordering::Release);
                    continue;
                }
                let Some(handle) = completion.handle else {
                    continue;
                };
                match state.graph.complete_dispatched_job_with_limit(
                    handle,
                    self.next_job.load(Ordering::Acquire),
                ) {
                    Ok(()) => graph_changed = true,
                    Err(error) => eprintln!("could not complete graph job: {error}"),
                }
            }
        }
        if graph_changed {
            state.graph_changed();
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn drain_completed_locked(&self, _state: &mut DispatchState, _idle_dispatch: bool) {}

    fn dispatch_ready_locked(&self, state: &mut DispatchState) -> usize {
        self.dispatch_ready_locked_from(state, false)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn dispatch_ready_locked_from_idle(&self, state: &mut DispatchState) -> usize {
        self.dispatch_ready_locked_from(state, true)
    }

    fn dispatch_ready_locked_from(&self, state: &mut DispatchState, idle_dispatch: bool) -> usize {
        if self.closed.load(Ordering::Acquire) {
            return 0;
        }
        self.drain_completed_locked(state, idle_dispatch);
        if state.job_failure.is_some()
            || self.failure_pending.load(Ordering::Acquire)
            || state.job_batch_depth > 0
        {
            return 0;
        }
        if state.waiting_jobs.is_empty() {
            return 0;
        }
        if state
            .ready_snapshot
            .ready_jobs(state.graph_revision, state.waiting_revision)
            .is_some()
        {
            return 0;
        }

        let mut candidates = std::mem::take(&mut state.candidate_scratch);
        candidates.clear();
        candidates.extend(state.waiting_jobs.keys().copied());
        let ready_result = state.graph.take_ready_jobs(&candidates);
        state.candidate_scratch = candidates;
        let ready = match ready_result {
            Ok(ready) => ready,
            Err(error) => {
                eprintln!("could not collect graph-ready jobs: {error}");
                return 0;
            }
        };
        if ready.is_empty() {
            state
                .ready_snapshot
                .store(state.graph_revision, state.waiting_revision, Vec::new());
            return 0;
        }

        let mut dispatched = 0;
        let mut waiting_changed = false;
        for handle in ready {
            let Some(job) = state.waiting_jobs.remove(&handle) else {
                continue;
            };
            waiting_changed = true;
            self.waiting_jobs_count.fetch_sub(1, Ordering::AcqRel);
            if let Err(error) = self.sender.send(job) {
                eprintln!("could not send graph-ready job to the worker queue: {error}");
            }
            dispatched += 1;
        }
        if waiting_changed {
            state.waiting_jobs_changed();
        }
        state
            .ready_snapshot
            .store(state.graph_revision, state.waiting_revision, Vec::new());
        dispatched
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn complete_from_worker_batch(
        &self,
        completions: &mut Vec<JobCompletion>,
        buffer: &CompletionBuffer,
    ) {
        if completions.is_empty() {
            return;
        }
        if self.closed.load(Ordering::Acquire) {
            completions.clear();
            return;
        }
        let phase_became_ready = completions
            .iter()
            .any(|completion| completion.phase_became_ready);
        let failed = completions
            .iter()
            .any(|completion| completion.failure.is_some());
        if failed {
            self.failure_pending.store(true, Ordering::Release);
        }
        let records = completions.len();
        debug_assert!(records <= MAX_DEFERRED_COMPLETIONS_PER_BUFFER);
        #[cfg(test)]
        let failure_buffered = failed;
        let buffer_len = loop {
            #[cfg(feature = "scheduler-perf-instrumentation")]
            self.completion_buffer_lock_attempts
                .fetch_add(1, Ordering::Relaxed);
            match buffer.try_push_batch(completions, MAX_DEFERRED_COMPLETIONS_PER_BUFFER) {
                Ok(buffer_len) => break buffer_len,
                Err(()) => {
                    #[cfg(feature = "scheduler-perf-instrumentation")]
                    self.forced_completion_buffer_drains
                        .fetch_add(1, Ordering::Relaxed);
                    self.dispatch_ready();
                    if self.closed.load(Ordering::Acquire) {
                        completions.clear();
                        return;
                    }
                }
            }
        };
        #[cfg(feature = "scheduler-perf-instrumentation")]
        {
            self.completion_buffer_push_batches
                .fetch_add(1, Ordering::Relaxed);
            self.completion_records_pushed
                .fetch_add(records, Ordering::Relaxed);
            self.max_completion_batch_len
                .fetch_max(records, Ordering::Relaxed);
            self.max_completion_buffer_len
                .fetch_max(buffer_len, Ordering::Relaxed);
        }
        #[cfg(not(feature = "scheduler-perf-instrumentation"))]
        let _ = (records, buffer_len);
        if buffer_len >= MAX_DEFERRED_COMPLETIONS_PER_BUFFER
            && self.waiting_jobs_count.load(Ordering::Acquire) == 0
        {
            #[cfg(feature = "scheduler-perf-instrumentation")]
            self.forced_completion_buffer_drains
                .fetch_add(1, Ordering::Relaxed);
            self.dispatch_ready();
        }
        #[cfg(test)]
        if failure_buffered {
            self.pause_after_worker_failure_buffered();
        }
        self.notify_completion(phase_became_ready || failed);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn has_waiting_graph_jobs(&self) -> bool {
        self.waiting_jobs_count.load(Ordering::Acquire) > 0
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn should_flush_worker_completions(&self) -> bool {
        self.closed.load(Ordering::Acquire)
            || self.failure_pending.load(Ordering::Acquire)
            || self.job_batch_depth.load(Ordering::Acquire) > 0
            || self.waiting_jobs_count.load(Ordering::Acquire) > 0
    }

    fn complete_inline(&self, completion: JobCompletion) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let failed = completion.failure.is_some();
        if failed {
            self.failure_pending.store(true, Ordering::Release);
        }
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            if let Some(failure) = completion.failure {
                state.job_failure.get_or_insert(*failure);
                self.phase_failure_pending.store(false, Ordering::Release);
                0
            } else if let Some(handle) = completion.handle {
                if let Err(error) = state.graph.complete_dispatched_job_with_limit(
                    handle,
                    self.next_job.load(Ordering::Acquire),
                ) {
                    eprintln!("could not complete graph job: {error}");
                    return;
                }
                state.graph_changed();
                self.dispatch_ready_locked(&mut state)
            } else {
                0
            }
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if completion.phase_became_ready || failed {
            self.notify_phase_waiter();
        }
    }

    fn execute_job_inline(&self, job: Job) {
        if let Some(completion) = job.execute_with_completion() {
            self.complete_inline(completion);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn complete_inline_batch(&self, completions: Vec<JobCompletion>) {
        if completions.is_empty() {
            return;
        }
        let phase_became_ready = completions
            .iter()
            .any(|completion| completion.phase_became_ready);
        let failed = completions
            .iter()
            .any(|completion| completion.failure.is_some());
        if failed {
            self.failure_pending.store(true, Ordering::Release);
        }
        if !completions
            .iter()
            .any(|completion| completion.handle.is_some() && completion.failure.is_none())
            && !failed
        {
            if phase_became_ready {
                self.notify_phase_waiter();
            }
            return;
        }
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            let mut graph_changed = false;
            for completion in completions {
                if let Some(failure) = completion.failure {
                    state.job_failure.get_or_insert(*failure);
                    self.phase_failure_pending.store(false, Ordering::Release);
                    continue;
                }
                let Some(handle) = completion.handle else {
                    continue;
                };
                match state.graph.complete_dispatched_job_with_limit(
                    handle,
                    self.next_job.load(Ordering::Acquire),
                ) {
                    Ok(()) => graph_changed = true,
                    Err(error) => eprintln!("could not complete graph job: {error}"),
                }
            }
            if graph_changed {
                state.graph_changed();
            }
            self.dispatch_ready_locked(&mut state)
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        if phase_became_ready || failed {
            self.notify_phase_waiter();
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn execute_inline_job(&self, job: Job, completions: &mut Vec<JobCompletion>) {
        let Some(completion) = job.execute_with_completion() else {
            return;
        };
        let phase_became_ready = completion.phase_became_ready;
        completions.push(completion);
        if phase_became_ready {
            self.complete_inline_batch(std::mem::take(completions));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn notify_completion(&self, phase_became_ready: bool) {
        if !phase_became_ready && self.waiting_jobs_count.load(Ordering::Acquire) == 0 {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(waiter) = self.phase_waiter.lock().unwrap().clone() {
                waiter.unpark();
            } else if self.waiting_jobs_count.load(Ordering::Acquire) > 0 {
                self.dispatch_ready();
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.dispatch_ready();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn notify_phase_waiter(&self) {
        if let Some(waiter) = self.phase_waiter.lock().unwrap().clone() {
            waiter.unpark();
        }
    }

    fn begin_frame(
        &self,
        policies: &HashMap<Phases, PhaseWaitPolicy>,
    ) -> Result<(), ScheduleGraphError> {
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            self.drain_completed_locked(&mut state, false);
            state
                .graph
                .begin_frame_with_handle_limit(policies, self.next_job.load(Ordering::Acquire))?;
            state.graph_changed();
            self.dispatch_ready_locked(&mut state)
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        Ok(())
    }

    fn begin_phase(&self, phase: Phases) -> Result<(), ScheduleGraphError> {
        let dispatched = {
            let mut state = self.state.lock().unwrap();
            self.drain_completed_locked(&mut state, false);
            state.graph.begin_phase(phase)?;
            state.graph_changed();
            self.dispatch_ready_locked(&mut state)
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        Ok(())
    }

    fn run_phase(
        &self,
        handler: &JobHandler,
        phase: Phases,
        can_continue: &Arc<AtomicBool>,
    ) -> Result<(), ScheduleGraphError> {
        let (_wait_counter, phase_complete, dispatched, failure) = {
            let mut state = self.state.lock().unwrap();
            let dispatched = self.dispatch_ready_locked(&mut state);
            let failure = state.job_failure.clone();
            let phase_complete = if failure.is_none()
                && !self.phase_failure_pending.load(Ordering::Acquire)
                && self.worker_count.load(Ordering::Acquire) != 0
            {
                state.graph.try_complete_phase(phase)?
            } else {
                false
            };
            if phase_complete {
                state.graph_changed();
            }
            (
                state.graph.phase_wait_counter(phase),
                phase_complete,
                dispatched,
                failure,
            )
        };
        if dispatched > 0 {
            self.wake_workers(dispatched);
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
        if phase_complete {
            return Ok(());
        }

        #[cfg(not(target_arch = "wasm32"))]
        let workers_active = self.worker_count.load(Ordering::Acquire) != 0;
        #[cfg(not(target_arch = "wasm32"))]
        let _phase_waiter = (workers_active
            && (_wait_counter.load(Ordering::Acquire) > 0
                || self.phase_failure_pending.load(Ordering::Acquire)))
        .then(|| PhaseWaitRegistration::new(self));

        #[cfg(not(target_arch = "wasm32"))]
        let mut inline_completions = Vec::new();

        loop {
            #[cfg(not(target_arch = "wasm32"))]
            if !workers_active {
                if let Some(job) = handler.get_job() {
                    self.execute_inline_job(job, &mut inline_completions);
                    continue;
                }
                if !inline_completions.is_empty() {
                    self.complete_inline_batch(std::mem::take(&mut inline_completions));
                    continue;
                }
            }
            #[cfg(target_arch = "wasm32")]
            if let Some(job) = handler.get_job() {
                self.execute_job_inline(job);
                continue;
            }

            let (phase_complete, dispatched, failure) = {
                let mut state = self.state.lock().unwrap();
                let dispatched = self.dispatch_ready_locked(&mut state);
                let failure = state.job_failure.clone();
                let phase_complete =
                    if failure.is_none() && !self.phase_failure_pending.load(Ordering::Acquire) {
                        state.graph.try_complete_phase(phase)?
                    } else {
                        false
                    };
                if phase_complete {
                    state.graph_changed();
                }
                (phase_complete, dispatched, failure)
            };
            if dispatched > 0 {
                self.wake_workers(dispatched);
            }
            if let Some(failure) = failure {
                return Err(failure);
            }
            if phase_complete {
                return Ok(());
            }
            #[cfg(not(target_arch = "wasm32"))]
            let job = if workers_active {
                None
            } else {
                handler.get_job()
            };
            #[cfg(target_arch = "wasm32")]
            let job = handler.get_job();

            if let Some(job) = job {
                #[cfg(not(target_arch = "wasm32"))]
                if !workers_active {
                    self.execute_inline_job(job, &mut inline_completions);
                    continue;
                }
                self.execute_job_inline(job);
            } else if can_continue.load(Ordering::SeqCst) {
                #[cfg(not(target_arch = "wasm32"))]
                if workers_active {
                    thread::park();
                } else {
                    thread::yield_now();
                }
                #[cfg(target_arch = "wasm32")]
                thread::yield_now();
            } else {
                thread::yield_now();
            }
        }
    }

    fn set_worker_threads(&self, threads: Vec<thread::Thread>) {
        let count = threads.len();
        *self.worker_threads.lock().unwrap() = threads;
        self.worker_count.store(count, Ordering::Release);
    }

    fn wake_workers(&self, count: usize) {
        if count == 0 || self.worker_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let workers = self.worker_threads.lock().unwrap();
        if workers.is_empty() {
            return;
        }
        let wake_count = count.min(workers.len());
        let start = self.next_worker.fetch_add(wake_count, Ordering::Relaxed) % workers.len();
        for offset in 0..wake_count {
            workers[(start + offset) % workers.len()].unpark();
        }
    }

    fn open(&self) {
        self.closed.store(false, Ordering::Release);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(waiter) = self.phase_waiter.lock().unwrap().clone() {
            waiter.unpark();
        }
        self.wake_workers(usize::MAX);
    }

    fn reset(&self) {
        let mut state = self.state.lock().unwrap();
        state.waiting_jobs.clear();
        state.waiting_jobs_changed();
        state.candidate_scratch.clear();
        state.job_failure = None;
        self.failure_pending.store(false, Ordering::Release);
        self.phase_failure_pending.store(false, Ordering::Release);
        state.job_batch_depth = 0;
        self.job_batch_depth.store(0, Ordering::Release);
        self.waiting_jobs_count.store(0, Ordering::Release);
        let handle_floor = self.next_job.load(Ordering::Acquire);
        state.graph = ScheduleGraph::default();
        state.graph.set_handle_floor(handle_floor);
        state.graph_changed();
        drop(state);
        #[cfg(not(target_arch = "wasm32"))]
        self.completion_buffers.lock().unwrap().clear();
        self.worker_count.store(0, Ordering::Release);
        self.worker_threads.lock().unwrap().clear();
    }
}

pub struct JobHandler {
    channel: JobChannel,
    dispatcher: Arc<JobDispatcher>,
    independent_pending: Arc<AtomicUsize>,
    pending_jobs: RwLock<HashMap<JobId, Arc<AtomicUsize>>>,
    workers: HashMap<String, Worker>,
    workers_can_continue: Option<Arc<AtomicBool>>,
}

unsafe impl Sync for JobHandler {}
unsafe impl Send for JobHandler {}

impl Default for JobHandler {
    fn default() -> Self {
        let channel = JobChannel::default();
        let independent_pending = Arc::new(AtomicUsize::new(0));
        let pending_jobs = HashMap::from([(INDEPENDENT_JOB_ID, independent_pending.clone())]);
        Self {
            dispatcher: Arc::new(JobDispatcher::new(channel.sender.clone())),
            channel,
            independent_pending,
            pending_jobs: RwLock::new(pending_jobs),
            workers: HashMap::new(),
            workers_can_continue: None,
        }
    }
}

impl JobHandler {
    #[cfg(feature = "scheduler-perf-instrumentation")]
    pub fn idle_dispatch_metrics(&self) -> IdleDispatchMetrics {
        self.dispatcher.idle_dispatch_metrics()
    }

    #[inline]
    fn get_pending_jobs_count(&self, job_category: &JobId) -> usize {
        inox_profiler::scoped_profile!("JobHandler::get_pending_jobs_count");
        if let Ok(pending_jobs) = self.pending_jobs.read() {
            if let Some(pending_jobs) = pending_jobs.get(job_category) {
                return pending_jobs.load(Ordering::Relaxed);
            }
        }
        0
    }

    #[inline]
    fn get_job(&self) -> Option<Job> {
        inox_profiler::scoped_profile!("JobHandler::get_job");
        let mut job = self.channel.receiver.get_job()?;
        job.attach_dispatcher(&self.dispatcher);
        Some(job)
    }

    #[cfg(target_arch = "wasm32")]
    #[inline]
    fn execute_all_jobs(&self) {
        inox_profiler::scoped_profile!("JobHandler::execute_all_jobs");
        loop {
            self.dispatcher.dispatch_ready();
            let mut executed = false;
            while let Some(job) = self.get_job() {
                self.dispatcher.execute_job_inline(job);
                executed = true;
            }
            if !executed {
                break;
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn add_worker(
        &mut self,
        name: &str,
        can_continue: &Arc<AtomicBool>,
        receiver: JobReceiverRw,
    ) -> &mut Worker {
        let key = String::from(name);
        let worker = self.workers.entry(key).or_default();
        if !worker.is_started() {
            let completion_buffer = self.dispatcher.create_completion_buffer();
            worker.start(
                name,
                can_continue,
                receiver,
                self.dispatcher.clone(),
                completion_buffer,
            );
        }
        worker
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[inline]
    fn setup_worker_threads(&mut self, can_continue: &Arc<AtomicBool>) {
        for index in 0..NUM_WORKER_THREADS {
            self.add_worker(
                format!("Worker{index}").as_str(),
                can_continue,
                self.channel.receiver.clone(),
            );
        }
        let threads = self.workers.values().filter_map(Worker::thread).collect();
        self.dispatcher.set_worker_threads(threads);
    }

    #[cfg(target_arch = "wasm32")]
    #[inline]
    fn setup_worker_threads(&mut self, _can_continue: &Arc<AtomicBool>) {
        self.dispatcher.set_worker_threads(Vec::new());
    }

    fn pending_counter(&self, job_category: &JobId) -> Arc<AtomicUsize> {
        if *job_category == INDEPENDENT_JOB_ID {
            return self.independent_pending.clone();
        }
        if let Some(counter) = self.pending_jobs.read().unwrap().get(job_category).cloned() {
            return counter;
        }
        self.pending_jobs
            .write()
            .unwrap()
            .entry(*job_category)
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .clone()
    }

    fn add_job<F>(
        &self,
        job_category: &JobId,
        job_name: &str,
        job_priority: JobPriority,
        phase: Option<Phases>,
        dependencies: &[JobHandle],
        func: F,
    ) -> Result<JobHandle, ScheduleGraphError>
    where
        F: FnOnce() + Send + Sync + 'static,
    {
        let pending_jobs = self.pending_counter(job_category);
        let job = Job::new(job_name, func, pending_jobs);
        self.dispatcher
            .submit(job, phase, job_priority, dependencies)
    }

    fn submit_phase_jobs(
        &self,
        phase: Phases,
        specs: Vec<PhaseJobSpec>,
    ) -> Result<(), ScheduleGraphError> {
        let mut submissions = Vec::with_capacity(specs.len());
        for spec in specs {
            let pending_jobs = self.pending_counter(&spec.category);
            let job = Job::new(spec.name, spec.func, pending_jobs);
            submissions.push(PhaseJobSubmission {
                job,
                priority: spec.priority,
                predecessors: spec.predecessors,
            });
        }
        self.dispatcher.submit_phase_jobs(phase, submissions)
    }

    fn clear(&mut self) {
        if let Some(can_continue) = &self.workers_can_continue {
            can_continue.store(false, Ordering::SeqCst);
        }
        self.dispatcher.close();
        for worker in self.workers.values_mut() {
            worker.stop();
        }
        while let Some(job) = self.channel.receiver.get_job() {
            drop(job);
        }
        self.dispatcher.reset();
        if let Ok(mut pending_jobs) = self.pending_jobs.write() {
            pending_jobs.clear();
            self.independent_pending = Arc::new(AtomicUsize::new(0));
            pending_jobs.insert(INDEPENDENT_JOB_ID, self.independent_pending.clone());
        }

        self.workers_can_continue = None;
        self.dispatcher.open();
    }
}

pub(crate) fn submit_phase_jobs(
    job_handler: &JobHandlerRw,
    phase: Phases,
    specs: Vec<PhaseJobSpec>,
) -> Result<(), ScheduleGraphError> {
    job_handler.read().unwrap().submit_phase_jobs(phase, specs)
}

pub trait JobHandlerTrait {
    fn add_job<F>(
        &self,
        job_category: &JobId,
        job_name: &str,
        job_priority: JobPriority,
        func: F,
    ) -> Result<JobHandle, ScheduleGraphError>
    where
        F: FnOnce() + Send + Sync + 'static;

    fn add_phase_job<F>(
        &self,
        phase: Phases,
        job_category: &JobId,
        job_name: &str,
        job_priority: JobPriority,
        dependencies: &[JobHandle],
        func: F,
    ) -> Result<JobHandle, ScheduleGraphError>
    where
        F: FnOnce() + Send + Sync + 'static;

    fn begin_phase_job_batch(&self) -> Result<(), ScheduleGraphError>;
    fn end_phase_job_batch(&self) -> Result<(), ScheduleGraphError>;

    fn begin_frame(
        &self,
        policies: &HashMap<Phases, PhaseWaitPolicy>,
    ) -> Result<(), ScheduleGraphError>;
    fn begin_phase(&self, phase: Phases) -> Result<(), ScheduleGraphError>;
    fn run_phase(
        &self,
        phase: Phases,
        can_continue: &Arc<AtomicBool>,
    ) -> Result<(), ScheduleGraphError>;
    fn get_job(&self) -> Option<Job>;
    fn has_pending_jobs(&self, job_category: &JobId) -> bool;
    fn has_active_workers(&self) -> bool;
    fn update_workers(&self, can_continue: &Arc<AtomicBool>, is_enabled: bool);
    fn start(&self, can_continue: &Arc<AtomicBool>);
    fn stop(&self);
}

impl JobHandlerTrait for JobHandlerRw {
    fn add_job<F>(
        &self,
        job_category: &JobId,
        job_name: &str,
        job_priority: JobPriority,
        func: F,
    ) -> Result<JobHandle, ScheduleGraphError>
    where
        F: FnOnce() + Send + Sync + 'static,
    {
        self.read()
            .unwrap()
            .add_job(job_category, job_name, job_priority, None, &[], func)
    }

    fn add_phase_job<F>(
        &self,
        phase: Phases,
        job_category: &JobId,
        job_name: &str,
        job_priority: JobPriority,
        dependencies: &[JobHandle],
        func: F,
    ) -> Result<JobHandle, ScheduleGraphError>
    where
        F: FnOnce() + Send + Sync + 'static,
    {
        self.read().unwrap().add_job(
            job_category,
            job_name,
            job_priority,
            Some(phase),
            dependencies,
            func,
        )
    }

    fn begin_phase_job_batch(&self) -> Result<(), ScheduleGraphError> {
        self.read().unwrap().dispatcher.begin_phase_job_batch()
    }

    fn end_phase_job_batch(&self) -> Result<(), ScheduleGraphError> {
        self.read().unwrap().dispatcher.end_phase_job_batch()
    }

    fn begin_frame(
        &self,
        policies: &HashMap<Phases, PhaseWaitPolicy>,
    ) -> Result<(), ScheduleGraphError> {
        self.read().unwrap().dispatcher.begin_frame(policies)
    }

    fn begin_phase(&self, phase: Phases) -> Result<(), ScheduleGraphError> {
        self.read().unwrap().dispatcher.begin_phase(phase)
    }

    fn run_phase(
        &self,
        phase: Phases,
        can_continue: &Arc<AtomicBool>,
    ) -> Result<(), ScheduleGraphError> {
        let handler = self.read().unwrap();
        handler.dispatcher.run_phase(&handler, phase, can_continue)
    }

    #[inline]
    fn has_pending_jobs(&self, job_category: &JobId) -> bool {
        self.read().unwrap().get_pending_jobs_count(job_category) > 0
    }

    #[inline]
    fn has_active_workers(&self) -> bool {
        self.read()
            .unwrap()
            .dispatcher
            .worker_count
            .load(Ordering::Acquire)
            > 0
    }

    #[inline]
    fn get_job(&self) -> Option<Job> {
        self.read().unwrap().get_job()
    }

    #[inline]
    fn start(&self, can_continue: &Arc<AtomicBool>) {
        let mut handler = self.write().unwrap();
        handler.workers_can_continue = Some(can_continue.clone());
        handler.dispatcher.open();
        handler.setup_worker_threads(can_continue);
        handler.dispatcher.dispatch_ready();
    }

    #[inline]
    fn stop(&self) {
        self.write().unwrap().clear();
    }

    fn update_workers(&self, can_continue: &Arc<AtomicBool>, is_enabled: bool) {
        #[cfg(target_arch = "wasm32")]
        {
            self.read().unwrap().execute_all_jobs();
        }
        if can_continue.load(Ordering::SeqCst) && !is_enabled {
            can_continue.store(is_enabled, Ordering::SeqCst);
            self.stop();
        } else if !can_continue.load(Ordering::SeqCst) && is_enabled {
            can_continue.store(is_enabled, Ordering::SeqCst);
            self.start(can_continue);
        }
    }
}

pub trait JobReceiverTrait {
    fn get_job(&self) -> Option<Job>;
}

impl JobReceiverTrait for JobReceiverRw {
    fn get_job(&self) -> Option<Job> {
        inox_profiler::scoped_profile!("JobReceiver::get_job");
        let receiver = self.lock().unwrap();
        if let Ok(job) = receiver.try_recv() {
            drop(receiver);
            return Some(job);
        }
        None
    }
}
