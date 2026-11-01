use std::thread::{self, JoinHandle};

#[cfg(not(target_arch = "wasm32"))]
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[cfg(not(target_arch = "wasm32"))]
use super::job::{CompletionBuffer, JobDispatcher, COMPLETION_BUFFER_BATCH_SIZE};
#[cfg(not(target_arch = "wasm32"))]
use crate::{JobReceiverRw, JobReceiverTrait};

#[cfg(not(target_arch = "wasm32"))]
const WORKER_IDLE_FLUSH_DELAY: Duration = Duration::from_millis(10);

#[derive(Default)]
pub struct Worker {
    thread_handle: Option<JoinHandle<bool>>,
}

impl Worker {
    pub fn is_started(&self) -> bool {
        self.thread_handle.is_some()
    }
    pub fn thread(&self) -> Option<thread::Thread> {
        self.thread_handle
            .as_ref()
            .map(|handle| handle.thread().clone())
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn start(
        &mut self,
        name: &str,
        can_continue: &Arc<AtomicBool>,
        receiver: JobReceiverRw,
        dispatcher: Arc<JobDispatcher>,
        completion_buffer: Arc<CompletionBuffer>,
    ) {
        if self.thread_handle.is_none() {
            let builder = thread::Builder::new().name(name.into());
            let can_continue = can_continue.clone();

            let t = builder
                .spawn(move || {
                    inox_profiler::register_profiler_thread!();
                    let mut completions = Vec::with_capacity(COMPLETION_BUFFER_BATCH_SIZE);
                    let mut idle_since = None;
                    loop {
                        let mut job = receiver.get_job();
                        if job.is_none() {
                            let idle_flush_due =
                                idle_since.get_or_insert_with(Instant::now).elapsed()
                                    >= WORKER_IDLE_FLUSH_DELAY;
                            if (idle_flush_due && !completions.is_empty())
                                || dispatcher.should_flush_worker_completions()
                            {
                                dispatcher.complete_from_worker_batch(
                                    &mut completions,
                                    &completion_buffer,
                                );
                            }
                            dispatcher.dispatch_ready_from_idle();
                            if !completions.is_empty()
                                && dispatcher.should_flush_worker_completions()
                            {
                                dispatcher.complete_from_worker_batch(
                                    &mut completions,
                                    &completion_buffer,
                                );
                            }
                            job = receiver.get_job();
                        }
                        if job.is_some() {
                            idle_since = None;
                        }
                        let executed = if let Some(mut job) = job {
                            job.attach_dispatcher(&dispatcher);
                            if let Some(completion) = job.execute_with_completion() {
                                let flush_immediately = completion.requires_immediate_flush();
                                completions.push(completion);
                                if flush_immediately
                                    || completions.len() >= COMPLETION_BUFFER_BATCH_SIZE
                                    || dispatcher.has_waiting_graph_jobs()
                                {
                                    dispatcher.complete_from_worker_batch(
                                        &mut completions,
                                        &completion_buffer,
                                    );
                                }
                            }
                            true
                        } else {
                            false
                        };
                        if !executed {
                            if !can_continue.load(Ordering::SeqCst) {
                                dispatcher.complete_from_worker_batch(
                                    &mut completions,
                                    &completion_buffer,
                                );
                                return false;
                            }
                            thread::park_timeout(WORKER_IDLE_FLUSH_DELAY);
                        }
                    }
                })
                .unwrap();
            self.thread_handle = Some(t);
        }
    }

    pub fn wakeup(&self) {
        if let Some(t) = &self.thread_handle {
            t.thread().unpark();
        }
    }

    pub fn stop(&mut self) {
        self.wakeup();
        if let Some(t) = self.thread_handle.take() {
            t.join().unwrap();
            self.thread_handle = None;
        }
    }
}
