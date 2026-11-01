use downcast_rs::{impl_downcast, Downcast};

use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use crate::{
    JobHandle, JobHandlerRw, JobHandlerTrait, JobId, Phases, ScheduleGraphError, System, SystemId,
    SystemRunner,
};

pub trait Phase: Downcast + Send + Sync {
    fn get_name(&self) -> &str;
    fn should_run_when_not_focused(&self) -> bool;
    fn get_jobs_id_to_wait(&self) -> &[JobId];
    fn init(&mut self);
    fn run(
        &mut self,
        is_focused: bool,
        job_handler: &JobHandlerRw,
    ) -> Result<bool, ScheduleGraphError>;
    fn uninit(&mut self);
}
impl_downcast!(Phase);

#[derive(Clone)]
struct PhaseTask {
    id: SystemId,
    dependencies: Vec<usize>,
    requires_main_thread: bool,
}

struct PhaseTaskSnapshot {
    tasks: Vec<PhaseTask>,
}

impl PhaseTaskSnapshot {
    fn build(
        systems_running: &[SystemId],
        systems_runners: &HashMap<SystemId, SystemRunner>,
    ) -> Self {
        let indices: HashMap<SystemId, usize> = systems_running
            .iter()
            .copied()
            .enumerate()
            .map(|(index, id)| (id, index))
            .collect();
        let tasks = systems_running
            .iter()
            .copied()
            .map(|id| {
                let dependencies = systems_runners[&id]
                    .dependencies()
                    .iter()
                    .map(|dependency| {
                        *indices
                            .get(dependency)
                            .expect("system dependency has a task-list index")
                    })
                    .collect();
                PhaseTask {
                    id,
                    dependencies,
                    requires_main_thread: systems_runners[&id].requires_main_thread(),
                }
            })
            .collect();
        Self { tasks }
    }
}

pub struct PhaseWithSystems {
    name: String,
    phase: Phases,
    systems_runners: HashMap<SystemId, SystemRunner>,
    task_snapshot: Option<PhaseTaskSnapshot>,
    systems_running: Vec<SystemId>,
    systems_to_add: Vec<SystemId>,
    systems_to_remove: Vec<SystemId>,
    can_continue: Arc<AtomicBool>,
}

impl PhaseWithSystems {
    pub fn new(phase: Phases) -> Self {
        Self {
            name: format!("{phase:?}"),
            phase,
            systems_runners: HashMap::new(),
            task_snapshot: None,
            systems_running: Vec::new(),
            systems_to_add: Vec::new(),
            systems_to_remove: Vec::new(),
            can_continue: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn execute_on_systems<F>(&mut self, f: &mut F)
    where
        F: FnMut(&mut dyn System),
    {
        self.systems_runners
            .iter_mut()
            .for_each(|(_, system_data)| system_data.call_fn(f));
    }

    pub fn execute_on_system<S, F>(&mut self, f: F)
    where
        S: System + Sized + 'static,
        F: FnMut(&mut S),
    {
        if let Some(system_data) = self.systems_runners.get_mut(&S::system_id()) {
            system_data.execute_on_system(f);
        }
    }

    pub fn add_system_with_dependencies<S>(
        &mut self,
        system: S,
        dependencies: Option<&[SystemId]>,
        job_handler: &JobHandlerRw,
    ) -> Result<&mut Self, ScheduleGraphError>
    where
        S: System,
    {
        let id = S::system_id();
        if self.systems_runners.contains_key(&id) {
            return Err(ScheduleGraphError::DuplicateSystem { id });
        }
        let dependencies = dependencies.unwrap_or_default();
        let mut unique_dependencies = Vec::with_capacity(dependencies.len());
        let mut seen_dependencies = HashSet::with_capacity(dependencies.len());
        for dependency in dependencies {
            if !self.systems_runners.contains_key(dependency) {
                return Err(ScheduleGraphError::UnknownSystemDependency { id: *dependency });
            }
            if seen_dependencies.insert(*dependency) {
                unique_dependencies.push(*dependency);
            }
        }

        let mut runner = SystemRunner::new(system, job_handler.clone());
        runner.add_dependencies(unique_dependencies);
        match self.systems_runners.entry(id) {
            Entry::Vacant(entry) => {
                self.systems_to_add.push(id);
                entry.insert(runner);
            }
            Entry::Occupied(_) => return Err(ScheduleGraphError::DuplicateSystem { id }),
        }
        self.task_snapshot = None;
        Ok(self)
    }

    pub fn remove_system(&mut self, system_id: &SystemId) -> &mut Self {
        if !self.systems_to_remove.contains(system_id) {
            self.systems_to_remove.push(*system_id);
        }
        self
    }

    fn remove_all_systems(&mut self) -> &mut Self {
        for id in self.systems_running.iter() {
            if !self.systems_to_remove.contains(id) {
                self.systems_to_remove.push(*id);
            }
        }
        self
    }

    fn execute_systems(
        &mut self,
        is_focused: bool,
        job_handler: &JobHandlerRw,
    ) -> Result<bool, ScheduleGraphError> {
        inox_profiler::scoped_profile!("phase::execute_systems");
        if self.task_snapshot.is_none() {
            self.task_snapshot = Some(PhaseTaskSnapshot::build(
                &self.systems_running,
                &self.systems_runners,
            ));
        }
        let tasks = self
            .task_snapshot
            .as_ref()
            .expect("task snapshot was just initialized")
            .tasks
            .clone();
        let can_continue = self.can_continue.clone();
        let main_thread_task_count = tasks
            .iter()
            .filter(|task| task.requires_main_thread)
            .count();
        if let [task] = tasks.as_slice() {
            if task.requires_main_thread {
                self.systems_runners
                    .get(&task.id)
                    .expect("task snapshot references a running system")
                    .execute_inline(&can_continue, is_focused);
            } else {
                let specs = vec![self.systems_runners[&task.id].phase_job_spec(
                    task.dependencies.clone(),
                    can_continue.clone(),
                    is_focused,
                )];
                crate::schedule::job::submit_phase_jobs(job_handler, self.phase, specs)?;
            }
        } else if main_thread_task_count > 0 && job_handler.has_active_workers() {
            self.execute_mixed_systems(&tasks, is_focused)?;
        } else if main_thread_task_count > 0 {
            // With no worker pool, the phase runner would execute all queued
            // jobs on this thread anyway. Running the topological task list
            // directly also preserves caller-thread affinity.
            for task in &tasks {
                self.systems_runners
                    .get(&task.id)
                    .expect("task snapshot references a running system")
                    .execute_inline(&can_continue, is_focused);
            }
        } else {
            let specs = tasks
                .iter()
                .map(|task| {
                    self.systems_runners
                        .get(&task.id)
                        .expect("task snapshot references a running system")
                        .phase_job_spec(task.dependencies.clone(), can_continue.clone(), is_focused)
                })
                .collect();
            crate::schedule::job::submit_phase_jobs(job_handler, self.phase, specs)?;
        }
        job_handler.run_phase(self.phase, &self.can_continue)?;
        Ok(self.can_continue.load(Ordering::Relaxed))
    }

    fn execute_mixed_systems(
        &mut self,
        tasks: &[PhaseTask],
        is_focused: bool,
    ) -> Result<(), ScheduleGraphError> {
        let mut has_main_thread_ancestor = Vec::with_capacity(tasks.len());
        for task in tasks {
            has_main_thread_ancestor.push(
                task.requires_main_thread
                    || task
                        .dependencies
                        .iter()
                        .any(|dependency| has_main_thread_ancestor[*dependency]),
            );
        }
        let can_continue = self.can_continue.clone();
        let mut submitted = vec![false; tasks.len()];
        let mut handles: Vec<Option<JobHandle>> = vec![None; tasks.len()];

        // Submit the worker-only subgraph up front. This keeps independent
        // worker-safe systems running while the caller waits for affine tasks.
        for (index, task) in tasks.iter().enumerate() {
            if has_main_thread_ancestor[index] {
                continue;
            }
            let dependencies = task
                .dependencies
                .iter()
                .map(|dependency| {
                    handles[*dependency]
                        .expect("worker-only dependencies are submitted in topological order")
                })
                .collect::<Vec<_>>();
            let handle = self
                .systems_runners
                .get_mut(&task.id)
                .expect("task snapshot references a running system")
                .execute_as_graph_job(
                    self.phase,
                    &dependencies,
                    can_continue.clone(),
                    is_focused,
                )?;
            handles[index] = Some(handle);
            submitted[index] = true;
        }

        loop {
            let mut made_progress = false;
            for task in tasks.iter().filter(|task| task.requires_main_thread) {
                if self.systems_runners[&task.id].is_executed()
                    || !task.dependencies.iter().all(|dependency| {
                        self.systems_runners[&tasks[*dependency].id].is_executed()
                    })
                {
                    continue;
                }
                self.systems_runners[&task.id].execute_inline(&can_continue, is_focused);
                made_progress = true;
            }

            for (index, task) in tasks.iter().enumerate() {
                if task.requires_main_thread || submitted[index] {
                    continue;
                }
                if !task
                    .dependencies
                    .iter()
                    .all(|dependency| self.systems_runners[&tasks[*dependency].id].is_executed())
                {
                    continue;
                }
                self.systems_runners
                    .get_mut(&task.id)
                    .expect("task snapshot references a running system")
                    .execute_as_graph_job(self.phase, &[], can_continue.clone(), is_focused)?;
                submitted[index] = true;
                made_progress = true;
            }

            if tasks
                .iter()
                .any(|task| self.systems_runners[&task.id].is_failed())
                || tasks
                    .iter()
                    .all(|task| self.systems_runners[&task.id].is_executed())
            {
                // Let JobHandler::run_phase surface a worker panic after its
                // completion record has been collected, without running dependents.
                return Ok(());
            }
            if !made_progress {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn remove_pending_systems_from_execution(&mut self) -> &mut Self {
        let changed = !self.systems_to_remove.is_empty();
        for id in self.systems_to_remove.drain(..) {
            let was_running =
                if let Some(index) = self.systems_running.iter().position(|system| *system == id) {
                    self.systems_running.remove(index);
                    true
                } else {
                    false
                };
            self.systems_to_add.retain(|pending| *pending != id);
            if let Some(mut system_runner) = self.systems_runners.remove(&id) {
                if was_running {
                    system_runner.uninit();
                }
            }
            for runner in self.systems_runners.values_mut() {
                let dependencies = runner
                    .dependencies()
                    .iter()
                    .copied()
                    .filter(|dependency| *dependency != id)
                    .collect();
                runner.add_dependencies(dependencies);
            }
        }
        if changed {
            self.task_snapshot = None;
        }
        self
    }

    fn add_pending_systems_into_execution(&mut self) -> &mut Self {
        let changed = !self.systems_to_add.is_empty();
        for id in &self.systems_to_add {
            if let Some(system_runner) = self.systems_runners.get_mut(id) {
                system_runner.init();
            }
        }
        self.systems_running.append(&mut self.systems_to_add);
        if changed {
            self.task_snapshot = None;
        }
        self
    }
}

impl Phase for PhaseWithSystems {
    fn get_name(&self) -> &str {
        &self.name
    }

    fn should_run_when_not_focused(&self) -> bool {
        self.systems_running.iter().any(|id| {
            self.systems_runners
                .get(id)
                .is_some_and(SystemRunner::should_run_when_not_focused)
        })
    }

    fn init(&mut self) {
        self.add_pending_systems_into_execution();
    }

    fn run(
        &mut self,
        is_focused: bool,
        job_handler: &JobHandlerRw,
    ) -> Result<bool, ScheduleGraphError> {
        self.remove_pending_systems_from_execution()
            .add_pending_systems_into_execution();
        self.execute_systems(is_focused, job_handler)
    }

    fn uninit(&mut self) {
        self.remove_all_systems()
            .remove_pending_systems_from_execution();
        self.systems_running.clear();
    }

    fn get_jobs_id_to_wait(&self) -> &[JobId] {
        &self.systems_running
    }
}

unsafe impl Send for PhaseWithSystems {}
unsafe impl Sync for PhaseWithSystems {}
