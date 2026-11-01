use crate::{
    JobHandlerRw, JobHandlerTrait, Phase, PhaseWaitPolicy, PhaseWithSystems, Phases,
    ScheduleGraphError, System, SystemId,
};
use std::{collections::HashMap, sync::RwLock};

pub type SchedulerRw = RwLock<Scheduler>;

pub struct Scheduler {
    is_running: bool,
    is_started: bool,
    phases: HashMap<Phases, PhaseWithSystems>,
    phase_wait_policies: HashMap<Phases, PhaseWaitPolicy>,
}

impl Default for Scheduler {
    fn default() -> Self {
        let phases = Phases::iterator()
            .map(|phase| (phase, PhaseWithSystems::new(phase)))
            .collect();
        let phase_wait_policies = Phases::iterator()
            .map(|phase| (phase, PhaseWaitPolicy::default()))
            .collect();
        Self {
            is_running: true,
            is_started: false,
            phases,
            phase_wait_policies,
        }
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.uninit();
    }
}

unsafe impl Sync for Scheduler {}
unsafe impl Send for Scheduler {}

impl Scheduler {
    pub fn start(&mut self) {
        self.is_started = true;
    }

    pub fn resume(&mut self) {
        self.is_running = true;
    }

    pub fn cancel(&mut self) {
        self.is_running = false;
    }

    pub fn uninit(&mut self) {
        self.cancel();
        for phase in Phases::iterator() {
            if let Some(phase) = self.phases.get_mut(&phase) {
                phase.uninit();
            }
        }
    }

    pub fn run_once(
        &mut self,
        is_focused: bool,
        job_handler: &JobHandlerRw,
    ) -> Result<bool, ScheduleGraphError> {
        if !self.is_started {
            return Ok(self.is_running);
        }
        inox_profiler::scoped_profile!("scheduler::run_once");
        job_handler.begin_frame(&self.phase_wait_policies)?;
        let mut can_continue = self.is_running;
        for phase_id in Phases::iterator() {
            job_handler.begin_phase(phase_id)?;
            let phase = self
                .phases
                .get_mut(&phase_id)
                .expect("all phase IDs are initialized");
            inox_profiler::scoped_profile!("{}[{:?}]", "scheduler::run_phase", phase_id);
            let phase_can_continue = phase.run(is_focused, job_handler)?;
            can_continue &= phase_can_continue;
        }
        Ok(can_continue)
    }

    pub fn set_phase_wait_policy(
        &mut self,
        phase: Phases,
        policy: PhaseWaitPolicy,
    ) -> Result<(), ScheduleGraphError> {
        if matches!(
            &policy,
            PhaseWaitPolicy::WaitForPriorities(priorities)
                if priorities.contains(&crate::JobPriority::Count)
        ) {
            return Err(ScheduleGraphError::InvalidPriority);
        }
        self.phase_wait_policies.insert(phase, policy);
        Ok(())
    }

    pub fn phase_wait_policy(&self, phase: Phases) -> &PhaseWaitPolicy {
        self.phase_wait_policies
            .get(&phase)
            .expect("all phase IDs are initialized")
    }

    pub fn add_system<S>(
        &mut self,
        phase_id: Phases,
        system: S,
        dependencies: Option<&[SystemId]>,
        job_handler: &JobHandlerRw,
    ) -> Result<(), ScheduleGraphError>
    where
        S: System,
    {
        self.phases
            .get_mut(&phase_id)
            .expect("all phase IDs are initialized")
            .add_system_with_dependencies(system, dependencies, job_handler)?;
        Ok(())
    }

    pub fn remove_system(&mut self, phase: Phases, system_id: &SystemId) {
        if let Some(phase) = self.phases.get_mut(&phase) {
            phase.remove_system(system_id);
        }
    }

    pub fn execute_on_systems<F>(&mut self, mut f: F)
    where
        F: FnMut(&mut dyn System),
    {
        self.phases
            .values_mut()
            .for_each(|phase| phase.execute_on_systems(&mut f));
    }

    pub fn execute_on_system<S, F>(&mut self, f: F)
    where
        S: System + Sized + 'static,
        F: FnMut(&mut S) + Copy,
    {
        self.phases
            .values_mut()
            .for_each(|phase| phase.execute_on_system::<S, F>(f));
    }
}
