use std::{
    panic::{catch_unwind, resume_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, RwLock,
    },
};

use crate::{
    schedule::job::PhaseJobSpec, JobHandle, JobHandlerRw, JobHandlerTrait, JobPriority, Phases,
    ScheduleGraphError, System, SystemId, SystemRw,
};

const STATE_READY: u8 = 0;
const STATE_RUNNING: u8 = 2;
const STATE_EXECUTED: u8 = 3;
const STATE_FAILED: u8 = 4;

pub struct SystemRunner {
    system_id: SystemId,
    job_name: String,
    system: SystemRw,
    dependencies: Vec<SystemId>,
    state: Arc<AtomicU8>,
    job_handler: JobHandlerRw,
}

impl SystemRunner {
    pub fn new<S>(system: S, job_handler: JobHandlerRw) -> Self
    where
        S: System + 'static,
    {
        let job_name = format!("execute_system[{}]", system.name());
        Self {
            system_id: S::system_id(),
            job_name,
            system: Arc::new(RwLock::new(Box::new(system))),
            dependencies: Vec::new(),
            state: Arc::new(AtomicU8::new(STATE_READY)),
            job_handler,
        }
    }

    pub fn init(&mut self) {
        self.system.write().unwrap().init();
    }

    pub fn should_run_when_not_focused(&self) -> bool {
        self.system.read().unwrap().should_run_when_not_focused()
    }

    pub fn uninit(&mut self) {
        self.system.write().unwrap().uninit();
    }

    pub fn state(&self) -> Arc<AtomicU8> {
        self.state.clone()
    }

    pub fn dependencies(&self) -> &[SystemId] {
        &self.dependencies
    }

    pub fn add_dependencies(&mut self, dependencies: Vec<SystemId>) {
        self.dependencies = dependencies;
    }

    pub fn call_fn<F>(&mut self, f: &mut F)
    where
        F: FnMut(&mut dyn System),
    {
        let mut system = self.system.write().unwrap();
        f(system.as_mut());
    }

    fn execute_system(
        system: &SystemRw,
        state: &AtomicU8,
        can_continue: &AtomicBool,
        is_focused: bool,
    ) {
        state.store(STATE_RUNNING, Ordering::SeqCst);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let should_run_when_not_focused = system.read().unwrap().should_run_when_not_focused();
            if is_focused || should_run_when_not_focused {
                let result = can_continue.load(Ordering::SeqCst) && system.write().unwrap().run();
                can_continue.store(result, Ordering::SeqCst);
            }
        }));
        match result {
            Ok(()) => state.store(STATE_EXECUTED, Ordering::SeqCst),
            Err(payload) => {
                state.store(STATE_FAILED, Ordering::SeqCst);
                resume_unwind(payload);
            }
        }
    }

    pub fn requires_main_thread(&self) -> bool {
        self.system.read().unwrap().requires_main_thread()
    }

    pub(crate) fn execute_inline(&self, can_continue: &Arc<AtomicBool>, is_focused: bool) {
        Self::execute_system(&self.system, &self.state, can_continue, is_focused);
    }

    pub fn execute_on_system<S, F>(&mut self, mut f: F)
    where
        S: System + Sized + 'static,
        F: FnMut(&mut S),
    {
        if let Some(system) = self.system.write().unwrap().as_mut().downcast_mut() {
            f(system);
        }
    }

    pub(crate) fn phase_job_spec(
        &self,
        predecessors: Vec<usize>,
        can_continue: Arc<AtomicBool>,
        is_focused: bool,
    ) -> PhaseJobSpec {
        let system = self.system.clone();
        let state = self.state.clone();
        PhaseJobSpec {
            category: self.system_id,
            name: self.job_name.clone(),
            priority: JobPriority::High,
            predecessors,
            func: Box::new(move || {
                Self::execute_system(&system, &state, &can_continue, is_focused);
            }),
        }
    }

    pub fn execute_as_graph_job(
        &mut self,
        phase: Phases,
        dependencies: &[JobHandle],
        can_continue: Arc<AtomicBool>,
        is_focused: bool,
    ) -> Result<JobHandle, ScheduleGraphError> {
        let system = self.system.clone();
        let state = self.state.clone();
        let system_id = self.system_id;
        self.job_handler.add_phase_job(
            phase,
            &system_id,
            &self.job_name,
            JobPriority::High,
            dependencies,
            move || {
                Self::execute_system(&system, &state, &can_continue, is_focused);
            },
        )
    }

    pub fn is_ready(&self) -> bool {
        self.state.load(Ordering::SeqCst) == STATE_READY
    }

    pub fn is_executed(&self) -> bool {
        self.state.load(Ordering::SeqCst) == STATE_EXECUTED
    }

    pub fn is_running(&self) -> bool {
        self.state.load(Ordering::SeqCst) == STATE_RUNNING
    }

    pub fn is_failed(&self) -> bool {
        self.state.load(Ordering::SeqCst) == STATE_FAILED
    }
}
