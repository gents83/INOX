use std::{
    collections::{HashMap, HashSet},
    fmt,
    num::NonZeroU64,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use inox_graph::{Dependency, Graph, GraphError, Node};

use crate::{JobPriority, Phases, SystemId};

/// The completion rule for jobs assigned to one phase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PhaseWaitPolicy {
    /// Wait for every phase-owned job before advancing.
    #[default]
    WaitAll,
    /// Wait only for jobs whose priority is in this set.
    WaitForPriorities(Vec<JobPriority>),
}

impl PhaseWaitPolicy {
    fn waits_for(&self, priority: JobPriority) -> bool {
        match self {
            Self::WaitAll => true,
            Self::WaitForPriorities(priorities) => priorities.contains(&priority),
        }
    }
}

/// A unique handle for one submitted job instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobHandle(NonZeroU64);

impl JobHandle {
    pub fn get(self) -> u64 {
        self.0.get().wrapping_sub(1)
    }

    pub(crate) fn try_from_raw(value: u64) -> Option<Self> {
        value.checked_add(1).and_then(NonZeroU64::new).map(Self)
    }
}

pub(crate) fn checked_job_handle_range(
    start: u64,
    count: usize,
) -> Result<(u64, u64), ScheduleGraphError> {
    let count = u64::try_from(count).map_err(|_| ScheduleGraphError::JobHandleExhausted)?;
    let end = start
        .checked_add(count)
        .ok_or(ScheduleGraphError::JobHandleExhausted)?;
    Ok((start, end))
}

/// Identifier for vertices in the runtime phase/job DAG.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScheduleNodeId {
    PhaseStart(Phases),
    PhaseEnd(Phases),
    Job(JobHandle),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ScheduleNodeMetadata {
    PhaseStart(Phases),
    PhaseEnd(Phases),
    Job {
        phase: Option<Phases>,
        priority: JobPriority,
        waits_for_phase_end: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ScheduleEdgeKind {
    PhaseBarrier,
    PhaseOrder,
    PhaseStart,
    PhaseWait,
    JobDependency,
}

#[derive(Clone, Debug)]
pub(crate) struct ScheduleJobSpec {
    pub priority: JobPriority,
    pub predecessors: Vec<usize>,
}

#[derive(Debug)]
pub(crate) struct RegisteredPhaseJob {
    pub handle: JobHandle,
    pub phase_wait_counter: Option<Arc<AtomicUsize>>,
}

/// Runtime state and fixed phase barriers for one frame's scheduling DAG.
#[derive(Debug)]
pub struct ScheduleGraph {
    frame: Option<u64>,
    next_frame: u64,
    next_job: u64,
    frame_job_start: u64,
    active_detached: HashSet<JobHandle>,
    completed_detached: HashSet<JobHandle>,
    invalid_handles: HashSet<JobHandle>,
    graph: Graph<ScheduleNodeId, ScheduleNodeMetadata, ScheduleEdgeKind>,
    policies: HashMap<Phases, PhaseWaitPolicy>,
    phase_wait_counts: HashMap<Phases, Arc<AtomicUsize>>,
    has_frame_edges: bool,
    completed: HashSet<ScheduleNodeId>,
    queued: HashSet<JobHandle>,
    active_phase: Option<Phases>,
}

fn new_phase_graph() -> Graph<ScheduleNodeId, ScheduleNodeMetadata, ScheduleEdgeKind> {
    let phases: Vec<Phases> = Phases::iterator().collect();
    let nodes = phases.iter().copied().flat_map(|phase| {
        [
            Node::new(
                ScheduleNodeId::PhaseStart(phase),
                true,
                ScheduleNodeMetadata::PhaseStart(phase),
            ),
            Node::new(
                ScheduleNodeId::PhaseEnd(phase),
                true,
                ScheduleNodeMetadata::PhaseEnd(phase),
            ),
        ]
    });
    let mut dependencies = Vec::new();
    for phase in phases.iter().copied() {
        dependencies.push(Dependency::new(
            ScheduleNodeId::PhaseStart(phase),
            ScheduleNodeId::PhaseEnd(phase),
            ScheduleEdgeKind::PhaseBarrier,
        ));
    }
    for adjacent in phases.windows(2) {
        dependencies.push(Dependency::new(
            ScheduleNodeId::PhaseEnd(adjacent[0]),
            ScheduleNodeId::PhaseStart(adjacent[1]),
            ScheduleEdgeKind::PhaseOrder,
        ));
    }

    let mut graph = Graph::new(Vec::new(), Vec::new());
    graph
        .try_extend(nodes, dependencies)
        .expect("fixed phase barrier graph is acyclic");
    graph
}

impl Default for ScheduleGraph {
    fn default() -> Self {
        Self {
            frame: None,
            next_frame: 0,
            next_job: 0,
            frame_job_start: 0,
            active_detached: HashSet::new(),
            completed_detached: HashSet::new(),
            invalid_handles: HashSet::new(),
            graph: new_phase_graph(),
            policies: HashMap::new(),
            phase_wait_counts: Phases::iterator()
                .map(|phase| (phase, Arc::new(AtomicUsize::new(0))))
                .collect(),
            has_frame_edges: false,
            completed: HashSet::new(),
            queued: HashSet::new(),
            active_phase: None,
        }
    }
}

impl ScheduleGraph {
    pub(crate) fn set_handle_floor(&mut self, handle_floor: u64) {
        self.next_job = handle_floor;
        self.frame_job_start = handle_floor;
        self.active_detached.clear();
        self.completed_detached.clear();
        self.invalid_handles.clear();
    }

    /// Begins a frame, retaining shared phase barriers and outstanding jobs.
    pub fn begin_frame(
        &mut self,
        policies: &HashMap<Phases, PhaseWaitPolicy>,
    ) -> Result<(), ScheduleGraphError> {
        self.begin_frame_with_handle_limit(policies, self.next_job)
    }

    pub(crate) fn begin_frame_with_handle_limit(
        &mut self,
        policies: &HashMap<Phases, PhaseWaitPolicy>,
        handle_limit: u64,
    ) -> Result<(), ScheduleGraphError> {
        if self.active_phase.is_some()
            || self
                .frame
                .is_some_and(|_| Phases::iterator().any(|phase| !self.phase_was_completed(phase)))
        {
            return Err(ScheduleGraphError::FrameAlreadyActive);
        }
        if policies.values().any(|policy| {
            matches!(policy, PhaseWaitPolicy::WaitForPriorities(priorities) if priorities.contains(&JobPriority::Count))
        }) {
            return Err(ScheduleGraphError::InvalidPriority);
        }

        let completed_jobs: HashSet<JobHandle> = self
            .completed
            .iter()
            .filter_map(|id| match id {
                ScheduleNodeId::Job(handle) => Some(*handle),
                ScheduleNodeId::PhaseStart(_) | ScheduleNodeId::PhaseEnd(_) => None,
            })
            .collect();
        let remove_frame_edges = self.has_frame_edges;
        if !completed_jobs.is_empty() || remove_frame_edges {
            self.graph.retain_graph(
                |node| match node.id {
                    ScheduleNodeId::Job(handle) => !completed_jobs.contains(&handle),
                    ScheduleNodeId::PhaseStart(_) | ScheduleNodeId::PhaseEnd(_) => true,
                },
                |dependency| {
                    !remove_frame_edges
                        || matches!(
                            dependency.metadata,
                            ScheduleEdgeKind::PhaseBarrier
                                | ScheduleEdgeKind::PhaseOrder
                                | ScheduleEdgeKind::JobDependency
                        )
                },
            );
        }
        if !completed_jobs.is_empty() {
            self.queued
                .retain(|handle| !completed_jobs.contains(handle));
        }
        self.has_frame_edges = false;
        for raw_handle in self.frame_job_start..handle_limit {
            let handle = JobHandle::try_from_raw(raw_handle)
                .expect("reserved job-handle ranges exclude u64::MAX");
            let id = ScheduleNodeId::Job(handle);
            if self.graph.contains_node(&id)
                || self.completed.contains(&id)
                || self.completed_detached.contains(&handle)
                || self.invalid_handles.contains(&handle)
            {
                continue;
            }
            self.active_detached.insert(handle);
        }
        self.completed_detached.clear();
        self.frame_job_start = handle_limit;
        self.invalid_handles
            .retain(|handle| handle.get() >= handle_limit);
        let frame = self.next_frame;
        self.next_frame = frame.wrapping_add(1);
        self.frame = Some(frame);
        self.policies = policies.clone();
        for wait_count in self.phase_wait_counts.values() {
            wait_count.store(0, Ordering::Release);
        }
        self.completed.clear();
        self.active_phase = None;
        Ok(())
    }

    /// Opens a phase only after its predecessor phase's end barrier completed.
    pub fn begin_phase(&mut self, phase: Phases) -> Result<(), ScheduleGraphError> {
        self.frame.ok_or(ScheduleGraphError::FrameNotActive)?;
        if self.active_phase.is_some() {
            return Err(ScheduleGraphError::PhaseAlreadyActive);
        }
        let previous_phase = Phases::iterator()
            .take_while(|candidate| *candidate != phase)
            .last();
        if previous_phase
            .is_some_and(|previous| !self.completed.contains(&ScheduleNodeId::PhaseEnd(previous)))
        {
            return Err(ScheduleGraphError::PhaseNotReady { phase });
        }
        let id = ScheduleNodeId::PhaseStart(phase);
        self.completed.insert(id);
        self.active_phase = Some(phase);
        Ok(())
    }

    /// Allocates an edge-free, unphased job handle without inserting a graph node.
    #[cfg(test)]
    pub(crate) fn register_unphased_independent_job(
        &mut self,
        priority: JobPriority,
    ) -> Result<JobHandle, ScheduleGraphError> {
        if priority == JobPriority::Count {
            return Err(ScheduleGraphError::InvalidPriority);
        }
        let (raw_handle, next_job) = checked_job_handle_range(self.next_job, 1)?;
        let handle =
            JobHandle::try_from_raw(raw_handle).ok_or(ScheduleGraphError::JobHandleExhausted)?;
        self.next_job = next_job;
        Ok(handle)
    }

    /// Adds a job and its dependency edges transactionally.
    pub fn register_job(
        &mut self,
        phase: Option<Phases>,
        priority: JobPriority,
        after: &[JobHandle],
    ) -> Result<JobHandle, ScheduleGraphError> {
        let (raw_handle, next_job) = checked_job_handle_range(self.next_job, 1)?;
        let handle =
            JobHandle::try_from_raw(raw_handle).ok_or(ScheduleGraphError::JobHandleExhausted)?;
        self.register_job_with_handle(handle, phase, priority, after, raw_handle)?;
        self.next_job = next_job;
        Ok(handle)
    }

    pub(crate) fn register_dispatched_job(
        &mut self,
        handle: JobHandle,
        phase: Option<Phases>,
        priority: JobPriority,
        after: &[JobHandle],
        handle_limit: u64,
    ) -> Result<(), ScheduleGraphError> {
        self.register_job_with_handle(handle, phase, priority, after, handle_limit)
    }

    pub(crate) fn invalidate_dispatched_handle(&mut self, handle: JobHandle) {
        self.invalid_handles.insert(handle);
    }

    pub(crate) fn invalidate_dispatched_handles(&mut self, handles: &[JobHandle]) {
        self.invalid_handles.extend(handles.iter().copied());
    }

    fn is_detached_active(&self, handle: JobHandle, handle_limit: u64) -> bool {
        !self.invalid_handles.contains(&handle)
            && (self.active_detached.contains(&handle)
                || (handle.get() >= self.frame_job_start
                    && handle.get() < handle_limit
                    && !self.completed_detached.contains(&handle)
                    && !self.graph.contains_node(&ScheduleNodeId::Job(handle))))
    }

    fn register_job_with_handle(
        &mut self,
        handle: JobHandle,
        phase: Option<Phases>,
        priority: JobPriority,
        after: &[JobHandle],
        handle_limit: u64,
    ) -> Result<(), ScheduleGraphError> {
        if priority == JobPriority::Count {
            return Err(ScheduleGraphError::InvalidPriority);
        }
        if let Some(phase) = phase {
            if self.frame.is_none() {
                return Err(ScheduleGraphError::FrameNotActive);
            }
            if self.completed.contains(&ScheduleNodeId::PhaseEnd(phase)) {
                return Err(ScheduleGraphError::PhaseClosed { phase });
            }
        }

        let waits_for_phase_end = phase.is_some_and(|phase| {
            self.policies
                .get(&phase)
                .is_none_or(|policy| policy.waits_for(priority))
        });
        let id = ScheduleNodeId::Job(handle);
        let mut nodes = Vec::with_capacity(after.len() + 1);
        let mut dependencies = Vec::with_capacity(2 + after.len());
        let mut materialized = Vec::with_capacity(after.len());
        let mut seen = HashSet::with_capacity(after.len());
        if let Some(phase) = phase {
            dependencies.push(Dependency::new(
                ScheduleNodeId::PhaseStart(phase),
                id,
                ScheduleEdgeKind::PhaseStart,
            ));
            if waits_for_phase_end {
                dependencies.push(Dependency::new(
                    id,
                    ScheduleNodeId::PhaseEnd(phase),
                    ScheduleEdgeKind::PhaseWait,
                ));
            }
        }
        for predecessor in after {
            if !seen.insert(*predecessor) {
                return Err(ScheduleGraphError::Graph(GraphError::DuplicateDependency {
                    predecessor: ScheduleNodeId::Job(*predecessor),
                    successor: id,
                }));
            }
            let predecessor_id = ScheduleNodeId::Job(*predecessor);
            if self.completed_detached.contains(predecessor) {
                continue;
            }
            if !self.graph.contains_node(&predecessor_id)
                && self.is_detached_active(*predecessor, handle_limit)
            {
                nodes.push(Node::new(
                    predecessor_id,
                    true,
                    ScheduleNodeMetadata::Job {
                        phase: None,
                        priority: JobPriority::Medium,
                        waits_for_phase_end: false,
                    },
                ));
                materialized.push(*predecessor);
            }
            dependencies.push(Dependency::new(
                predecessor_id,
                id,
                ScheduleEdgeKind::JobDependency,
            ));
        }
        nodes.push(Node::new(
            id,
            true,
            ScheduleNodeMetadata::Job {
                phase,
                priority,
                waits_for_phase_end,
            },
        ));
        self.graph
            .try_extend(nodes, dependencies)
            .map_err(ScheduleGraphError::Graph)?;
        for predecessor in materialized {
            self.active_detached.remove(&predecessor);
            self.queued.insert(predecessor);
        }
        if let Some(phase) = phase {
            self.has_frame_edges = true;
            if waits_for_phase_end {
                self.phase_wait_counts[&phase].fetch_add(1, Ordering::AcqRel);
            }
        }
        Ok(())
    }

    /// Registers a phase's jobs as one transactional graph extension.
    #[cfg(test)]
    pub(crate) fn register_jobs_batch(
        &mut self,
        phase: Phases,
        specs: &[ScheduleJobSpec],
    ) -> Result<Vec<RegisteredPhaseJob>, ScheduleGraphError> {
        let (first_handle, next_job) = checked_job_handle_range(self.next_job, specs.len())?;
        let handles: Vec<JobHandle> = (first_handle..next_job)
            .map(|raw| {
                JobHandle::try_from_raw(raw).expect("reserved job-handle ranges exclude u64::MAX")
            })
            .collect();
        let registrations = self.register_jobs_batch_with_handles(phase, specs, &handles)?;
        self.next_job = next_job;
        Ok(registrations)
    }

    pub(crate) fn register_jobs_batch_with_handles(
        &mut self,
        phase: Phases,
        specs: &[ScheduleJobSpec],
        handles: &[JobHandle],
    ) -> Result<Vec<RegisteredPhaseJob>, ScheduleGraphError> {
        if self.frame.is_none() {
            return Err(ScheduleGraphError::FrameNotActive);
        }
        if self.completed.contains(&ScheduleNodeId::PhaseEnd(phase)) {
            return Err(ScheduleGraphError::PhaseClosed { phase });
        }
        if specs.iter().any(|spec| spec.priority == JobPriority::Count) {
            return Err(ScheduleGraphError::InvalidPriority);
        }
        if specs.is_empty() {
            return Ok(Vec::new());
        }

        debug_assert_eq!(specs.len(), handles.len());
        let mut nodes = Vec::with_capacity(specs.len());
        let dependency_count = specs
            .iter()
            .map(|spec| spec.predecessors.len())
            .sum::<usize>();
        let mut dependencies = Vec::with_capacity(specs.len() * 2 + dependency_count);
        let mut waits_for_phase_end = Vec::with_capacity(specs.len());

        for (index, spec) in specs.iter().enumerate() {
            let id = ScheduleNodeId::Job(handles[index]);
            let waits = self
                .policies
                .get(&phase)
                .is_none_or(|policy| policy.waits_for(spec.priority));
            waits_for_phase_end.push(waits);
            nodes.push(Node::new(
                id,
                true,
                ScheduleNodeMetadata::Job {
                    phase: Some(phase),
                    priority: spec.priority,
                    waits_for_phase_end: waits,
                },
            ));
            dependencies.push(Dependency::new(
                ScheduleNodeId::PhaseStart(phase),
                id,
                ScheduleEdgeKind::PhaseStart,
            ));
            if waits {
                dependencies.push(Dependency::new(
                    id,
                    ScheduleNodeId::PhaseEnd(phase),
                    ScheduleEdgeKind::PhaseWait,
                ));
            }
            for &predecessor_index in &spec.predecessors {
                if predecessor_index >= index {
                    let predecessor = if let Some(handle) = handles.get(predecessor_index).copied()
                    {
                        handle
                    } else {
                        let base = handles.first().map_or(self.next_job, |handle| handle.get());
                        let offset = u64::try_from(predecessor_index)
                            .map_err(|_| ScheduleGraphError::JobHandleExhausted)?;
                        let raw = base
                            .checked_add(offset)
                            .ok_or(ScheduleGraphError::JobHandleExhausted)?;
                        JobHandle::try_from_raw(raw)
                            .ok_or(ScheduleGraphError::JobHandleExhausted)?
                    };
                    return Err(ScheduleGraphError::Graph(GraphError::UnknownPredecessor {
                        id: ScheduleNodeId::Job(predecessor),
                    }));
                }
                dependencies.push(Dependency::new(
                    ScheduleNodeId::Job(handles[predecessor_index]),
                    id,
                    ScheduleEdgeKind::JobDependency,
                ));
            }
        }

        self.graph
            .try_extend(nodes, dependencies)
            .map_err(ScheduleGraphError::Graph)?;
        let wait_count = waits_for_phase_end.iter().filter(|&&waits| waits).count();
        if wait_count > 0 {
            self.phase_wait_counts[&phase].fetch_add(wait_count, Ordering::AcqRel);
        }
        self.has_frame_edges = true;

        let wait_counter = self.phase_wait_counts.get(&phase).cloned();
        Ok(handles
            .iter()
            .copied()
            .zip(waits_for_phase_end)
            .map(|(handle, waits)| RegisteredPhaseJob {
                handle,
                phase_wait_counter: waits.then(|| {
                    wait_counter
                        .as_ref()
                        .expect("phase wait counter is initialized")
                        .clone()
                }),
            })
            .collect())
    }

    /// Tracks active-phase jobs with no dependency edges using only phase counters.
    pub(crate) fn register_independent_phase_batch(
        &mut self,
        phase: Phases,
        priorities: &[JobPriority],
    ) -> Result<Vec<Option<Arc<AtomicUsize>>>, ScheduleGraphError> {
        self.frame.ok_or(ScheduleGraphError::FrameNotActive)?;
        if self.active_phase != Some(phase) {
            return Err(ScheduleGraphError::PhaseNotActive { phase });
        }
        if priorities.contains(&JobPriority::Count) {
            return Err(ScheduleGraphError::InvalidPriority);
        }

        let waits: Vec<bool> = priorities
            .iter()
            .map(|priority| {
                self.policies
                    .get(&phase)
                    .is_none_or(|policy| policy.waits_for(*priority))
            })
            .collect();
        let wait_count = waits.iter().filter(|&&wait| wait).count();
        let counter = self.phase_wait_counts.get(&phase).cloned();
        if wait_count > 0 {
            counter
                .as_ref()
                .expect("phase wait counter is initialized")
                .fetch_add(wait_count, Ordering::AcqRel);
        }
        Ok(waits
            .into_iter()
            .map(|wait| wait.then(|| counter.as_ref().unwrap().clone()))
            .collect())
    }

    /// Returns all ready, not-yet-queued jobs in priority and declaration order.
    pub fn ready_jobs(&self) -> Vec<JobHandle> {
        let candidates: Vec<JobHandle> = self
            .graph
            .nodes()
            .iter()
            .filter_map(|node| match node.id {
                ScheduleNodeId::Job(handle) => Some(handle),
                ScheduleNodeId::PhaseStart(_) | ScheduleNodeId::PhaseEnd(_) => None,
            })
            .collect();
        self.ready_jobs_for(&candidates, self.next_job)
            .unwrap_or_default()
    }

    /// Marks one newly registered job queued when all graph predecessors are complete.
    pub fn take_ready_job(&mut self, handle: JobHandle) -> Result<bool, ScheduleGraphError> {
        if self.completed_detached.contains(&handle)
            || self.is_detached_active(handle, self.next_job)
        {
            return Ok(false);
        }
        if self.queued.contains(&handle) {
            return Ok(false);
        }
        let id = ScheduleNodeId::Job(handle);
        let ready = self
            .graph
            .is_ready(&id, &self.completed)
            .map_err(|_| ScheduleGraphError::UnknownJob { handle })?;
        if !ready {
            return Ok(false);
        }
        self.queued.insert(handle);
        Ok(true)
    }

    /// Takes one fresh priority-ordered ready view and marks its jobs queued together.
    pub fn take_ready_jobs(
        &mut self,
        candidates: &[JobHandle],
    ) -> Result<Vec<JobHandle>, ScheduleGraphError> {
        if let [handle] = candidates {
            return Ok(self
                .take_ready_job(*handle)?
                .then_some(*handle)
                .into_iter()
                .collect());
        }
        let ready = self.ready_jobs_for(candidates, self.next_job)?;
        self.queued.extend(ready.iter().copied());
        Ok(ready)
    }

    fn ready_jobs_for(
        &self,
        candidates: &[JobHandle],
        handle_limit: u64,
    ) -> Result<Vec<JobHandle>, ScheduleGraphError> {
        let mut seen = HashSet::with_capacity(candidates.len());
        let mut candidate_ids = Vec::with_capacity(candidates.len());
        for handle in candidates {
            if !seen.insert(*handle) {
                continue;
            }
            let id = ScheduleNodeId::Job(*handle);
            if self.graph.contains_node(&id) {
                candidate_ids.push(id);
            } else if !self.completed_detached.contains(handle)
                && !self.is_detached_active(*handle, handle_limit)
            {
                return Err(ScheduleGraphError::Graph(GraphError::UnknownNodeId { id }));
            }
        }

        let ready =
            self.graph
                .ready_nodes_by_ids(&candidate_ids, &self.completed, |left, right| {
                    let rank =
                        |node: &Node<ScheduleNodeId, ScheduleNodeMetadata>| match &node.metadata {
                            ScheduleNodeMetadata::Job { priority, .. } => *priority as u8,
                            ScheduleNodeMetadata::PhaseStart(_)
                            | ScheduleNodeMetadata::PhaseEnd(_) => JobPriority::Count as u8 + 1,
                        };
                    rank(left).cmp(&rank(right))
                })
                .map_err(ScheduleGraphError::Graph)?;
        let mut ready: Vec<_> = ready
            .into_iter()
            .filter_map(|node| match (node.id, &node.metadata) {
                (ScheduleNodeId::Job(handle), ScheduleNodeMetadata::Job { priority, .. })
                    if !self.queued.contains(&handle) =>
                {
                    Some((handle, *priority))
                }
                _ => None,
            })
            .collect();
        ready.sort_by_key(|(handle, priority)| (*priority as u8, handle.get()));
        Ok(ready.into_iter().map(|(handle, _)| handle).collect())
    }

    /// Marks a ready job as submitted to the executor.
    pub fn mark_queued(&mut self, handle: JobHandle) -> Result<(), ScheduleGraphError> {
        if self.completed_detached.contains(&handle)
            || self.is_detached_active(handle, self.next_job)
        {
            return Err(ScheduleGraphError::JobNotReady { handle });
        }
        let id = ScheduleNodeId::Job(handle);
        let ready = self
            .graph
            .is_ready(&id, &self.completed)
            .map_err(|_| ScheduleGraphError::UnknownJob { handle })?;
        if !ready {
            return Err(ScheduleGraphError::JobNotReady { handle });
        }
        self.queued.insert(handle);
        Ok(())
    }

    pub(crate) fn job_phase_wait_counter(&self, handle: JobHandle) -> Option<Arc<AtomicUsize>> {
        match &self.graph.node(&ScheduleNodeId::Job(handle))?.metadata {
            ScheduleNodeMetadata::Job {
                phase: Some(phase),
                waits_for_phase_end: true,
                ..
            } => self.phase_wait_counts.get(phase).cloned(),
            _ => None,
        }
    }

    /// Marks an executed job complete and makes its dependents eligible.
    pub fn complete_job(&mut self, handle: JobHandle) -> Result<(), ScheduleGraphError> {
        self.complete_job_inner(handle, true, self.next_job)
            .map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn complete_dispatched_job(
        &mut self,
        handle: JobHandle,
    ) -> Result<(), ScheduleGraphError> {
        self.complete_dispatched_job_with_limit(handle, self.next_job)
    }

    pub(crate) fn complete_dispatched_job_with_limit(
        &mut self,
        handle: JobHandle,
        handle_limit: u64,
    ) -> Result<(), ScheduleGraphError> {
        self.complete_job_inner(handle, false, handle_limit)
            .map(|_| ())
    }

    fn complete_job_inner(
        &mut self,
        handle: JobHandle,
        decrement_phase_wait: bool,
        handle_limit: u64,
    ) -> Result<bool, ScheduleGraphError> {
        let id = ScheduleNodeId::Job(handle);
        if !self.graph.contains_node(&id) {
            if self.completed_detached.contains(&handle) {
                return Err(ScheduleGraphError::JobAlreadyCompleted { handle });
            }
            if self.is_detached_active(handle, handle_limit) {
                self.active_detached.remove(&handle);
                self.completed_detached.insert(handle);
                return Ok(false);
            }
            return Err(ScheduleGraphError::UnknownJob { handle });
        }
        let node = self
            .graph
            .node(&id)
            .ok_or(ScheduleGraphError::UnknownJob { handle })?;
        if self.completed.contains(&id) {
            return Err(ScheduleGraphError::JobAlreadyCompleted { handle });
        }
        if !self.queued.contains(&handle)
            && !self
                .graph
                .is_ready(&id, &self.completed)
                .map_err(|_| ScheduleGraphError::UnknownJob { handle })?
        {
            return Err(ScheduleGraphError::JobNotReady { handle });
        }
        let waited_phase = match &node.metadata {
            ScheduleNodeMetadata::Job {
                phase,
                waits_for_phase_end: true,
                ..
            } => *phase,
            _ => None,
        };
        self.queued.remove(&handle);
        self.completed.insert(id);
        let phase_became_ready = if decrement_phase_wait {
            if let Some(phase) = waited_phase {
                let waiting = &self.phase_wait_counts[&phase];
                let previous = waiting.fetch_sub(1, Ordering::AcqRel);
                debug_assert!(previous > 0);
                self.active_phase == Some(phase) && previous == 1
            } else {
                false
            }
        } else {
            false
        };
        Ok(phase_became_ready)
    }

    /// Whether the phase completion barrier can advance under its wait policy.
    pub fn phase_ready_to_complete(&self, phase: Phases) -> bool {
        self.frame.is_some()
            && self.active_phase == Some(phase)
            && self.phase_wait_counts[&phase].load(Ordering::Acquire) == 0
    }

    pub(crate) fn phase_wait_counter(&self, phase: Phases) -> Arc<AtomicUsize> {
        self.phase_wait_counts[&phase].clone()
    }

    /// Completes the active phase barrier if all waited jobs are complete.
    pub fn try_complete_phase(&mut self, phase: Phases) -> Result<bool, ScheduleGraphError> {
        self.frame.ok_or(ScheduleGraphError::FrameNotActive)?;
        if self.active_phase != Some(phase) {
            return Err(ScheduleGraphError::PhaseNotActive { phase });
        }
        if self.phase_wait_counts[&phase].load(Ordering::Acquire) != 0 {
            return Ok(false);
        }
        self.completed.insert(ScheduleNodeId::PhaseEnd(phase));
        self.active_phase = None;
        Ok(true)
    }

    /// Completes the active phase barrier or reports that waited jobs remain.
    pub fn complete_phase(&mut self, phase: Phases) -> Result<(), ScheduleGraphError> {
        if self.try_complete_phase(phase)? {
            Ok(())
        } else {
            Err(ScheduleGraphError::PhaseNotComplete { phase })
        }
    }

    fn phase_was_completed(&self, phase: Phases) -> bool {
        self.completed.contains(&ScheduleNodeId::PhaseEnd(phase))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleGraphError {
    Graph(GraphError<ScheduleNodeId>),
    FrameAlreadyActive,
    FrameNotActive,
    PhaseAlreadyActive,
    PhaseNotReady {
        phase: Phases,
    },
    PhaseNotActive {
        phase: Phases,
    },
    PhaseNotComplete {
        phase: Phases,
    },
    PhaseClosed {
        phase: Phases,
    },
    UnknownJob {
        handle: JobHandle,
    },
    JobNotReady {
        handle: JobHandle,
    },
    JobAlreadyCompleted {
        handle: JobHandle,
    },
    JobPanicked {
        handle: Option<JobHandle>,
        job: String,
        message: String,
    },
    JobBatchNotActive,
    UnknownSystemDependency {
        id: SystemId,
    },
    DuplicateSystem {
        id: SystemId,
    },
    InvalidPriority,
    JobHandleExhausted,
}

impl fmt::Display for ScheduleGraphError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Graph(error) => write!(f, "{error}"),
            Self::FrameAlreadyActive => write!(f, "a scheduling frame is already active"),
            Self::FrameNotActive => write!(f, "no scheduling frame is active"),
            Self::PhaseAlreadyActive => write!(f, "a scheduling phase is already active"),
            Self::PhaseNotReady { phase } => write!(f, "phase {phase:?} is not ready"),
            Self::PhaseNotActive { phase } => write!(f, "phase {phase:?} is not active"),
            Self::PhaseNotComplete { phase } => {
                write!(f, "phase {phase:?} still has awaited jobs pending")
            }
            Self::PhaseClosed { phase } => write!(f, "phase {phase:?} is already complete"),
            Self::UnknownJob { handle } => write!(f, "unknown job handle {}", handle.get()),
            Self::JobNotReady { handle } => {
                write!(f, "job handle {} is not ready", handle.get())
            }
            Self::JobAlreadyCompleted { handle } => {
                write!(f, "job handle {} is already complete", handle.get())
            }
            Self::JobPanicked {
                handle,
                job,
                message,
            } => {
                if let Some(handle) = handle {
                    write!(
                        f,
                        "job {job:?} (handle {}) panicked: {message}",
                        handle.get()
                    )
                } else {
                    write!(f, "job {job:?} panicked: {message}")
                }
            }
            Self::JobBatchNotActive => write!(f, "no phase job batch is active"),
            Self::UnknownSystemDependency { id } => {
                write!(f, "unknown system dependency: {id}")
            }
            Self::DuplicateSystem { id } => write!(f, "system is already registered: {id}"),
            Self::InvalidPriority => write!(f, "the Count sentinel is not a job priority"),
            Self::JobHandleExhausted => write!(f, "job handle space is exhausted"),
        }
    }
}

impl std::error::Error for ScheduleGraphError {}
