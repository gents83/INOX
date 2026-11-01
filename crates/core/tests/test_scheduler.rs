#![cfg(not(target_arch = "wasm32"))]

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, RwLock,
    },
    thread,
    time::Duration,
};

use inox_core::{
    JobHandler, JobHandlerRw, JobHandlerTrait, JobPriority, PhaseWaitPolicy, Phases, Scheduler,
    System, SystemUID, INDEPENDENT_JOB_ID,
};
use inox_uid::generate_uid_from_string;

#[derive(Default)]
struct TestSystem {
    counter: Arc<AtomicUsize>,
}

impl TestSystem {
    fn new(_name: &str, counter: Arc<AtomicUsize>) -> Self {
        Self { counter }
    }
}

inox_core::implement_unique_system_uid!(TestSystem);

impl System for TestSystem {
    fn read_config(&mut self, _plugin_name: &str) {}
    fn should_run_when_not_focused(&self) -> bool {
        false
    }
    fn init(&mut self) {}
    fn run(&mut self) -> bool {
        self.counter.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn uninit(&mut self) {}
}

#[test]
fn test_job_handler_single_thread() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));

    // Force single thread via logic simulation or just rely on the handler's capability
    // Since we cannot change the constant NUM_WORKER_THREADS at runtime easily without mocking or cfg,
    // we test the general job execution flow.
    // However, we can start the handler.

    job_handler.start(&can_continue);

    let counter = Arc::new(AtomicUsize::new(0));
    let c = counter.clone();

    job_handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "TestJob",
            JobPriority::High,
            move || {
                c.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();

    // Give some time for execution
    thread::sleep(Duration::from_millis(100));

    assert_eq!(counter.load(Ordering::SeqCst), 1);

    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn test_job_priorities() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let high_counter = Arc::new(AtomicUsize::new(0));
    let low_counter = Arc::new(AtomicUsize::new(0));

    let hc = high_counter.clone();
    let lc = low_counter.clone();

    // Add Low priority job that takes some time
    job_handler
        .add_job(&INDEPENDENT_JOB_ID, "LowJob", JobPriority::Low, move || {
            thread::sleep(Duration::from_millis(50));
            lc.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

    // Add High priority job
    job_handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "HighJob",
            JobPriority::High,
            move || {
                hc.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();

    // High job should ideally finish before Low job in a loaded system,
    // or at least both should finish.
    thread::sleep(Duration::from_millis(200));

    assert_eq!(high_counter.load(Ordering::SeqCst), 1);
    assert_eq!(low_counter.load(Ordering::SeqCst), 1);

    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn main_thread_system_runs_on_caller_thread_with_workers_active() {
    struct CallerThreadSystem {
        executed_on: mpsc::Sender<thread::ThreadId>,
    }
    inox_core::implement_unique_system_uid!(CallerThreadSystem);
    impl System for CallerThreadSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn requires_main_thread(&self) -> bool {
            true
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.executed_on.send(thread::current().id()).unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let (executed_on_tx, executed_on_rx) = mpsc::channel();
    scheduler
        .add_system(
            Phases::PlatformUpdate,
            CallerThreadSystem {
                executed_on: executed_on_tx,
            },
            None,
            &job_handler,
        )
        .unwrap();

    let caller_thread = thread::current().id();
    scheduler.run_once(true, &job_handler).unwrap();
    let system_thread = executed_on_rx.recv().unwrap();
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();

    assert_eq!(system_thread, caller_thread);
}

#[test]
fn mixed_independent_phase_keeps_affine_on_caller_and_worker_on_worker() {
    struct AffineSystem {
        executed_on: mpsc::Sender<thread::ThreadId>,
    }
    inox_core::implement_unique_system_uid!(AffineSystem);
    impl System for AffineSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn requires_main_thread(&self) -> bool {
            true
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.executed_on.send(thread::current().id()).unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    struct WorkerSystem {
        executed_on: mpsc::Sender<thread::ThreadId>,
    }
    inox_core::implement_unique_system_uid!(WorkerSystem);
    impl System for WorkerSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.executed_on.send(thread::current().id()).unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let (affine_tx, affine_rx) = mpsc::channel();
    let (worker_tx, worker_rx) = mpsc::channel();
    scheduler
        .add_system(
            Phases::PlatformUpdate,
            AffineSystem {
                executed_on: affine_tx,
            },
            None,
            &job_handler,
        )
        .unwrap();
    scheduler
        .add_system(
            Phases::PlatformUpdate,
            WorkerSystem {
                executed_on: worker_tx,
            },
            None,
            &job_handler,
        )
        .unwrap();

    let caller_thread = thread::current().id();
    scheduler.run_once(true, &job_handler).unwrap();
    let affine_thread = affine_rx.recv().unwrap();
    let worker_thread = worker_rx.recv().unwrap();
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();

    assert_eq!(affine_thread, caller_thread);
    assert_ne!(worker_thread, caller_thread);
}

#[test]
fn mixed_independent_phase_overlaps_affine_and_worker_execution() {
    struct AffineSystem {
        affine_started: mpsc::Sender<()>,
        worker_started: Mutex<mpsc::Receiver<()>>,
        overlapped_worker: Arc<AtomicBool>,
        executed_on: mpsc::Sender<thread::ThreadId>,
    }
    inox_core::implement_unique_system_uid!(AffineSystem);
    impl System for AffineSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn requires_main_thread(&self) -> bool {
            true
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.executed_on.send(thread::current().id()).unwrap();
            self.affine_started.send(()).unwrap();
            self.overlapped_worker.store(
                self.worker_started
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(2))
                    .is_ok(),
                Ordering::SeqCst,
            );
            true
        }
        fn uninit(&mut self) {}
    }

    struct WorkerSystem {
        worker_started: mpsc::Sender<()>,
        affine_started: Mutex<mpsc::Receiver<()>>,
        overlapped_affine: Arc<AtomicBool>,
        executed_on: mpsc::Sender<thread::ThreadId>,
    }
    inox_core::implement_unique_system_uid!(WorkerSystem);
    impl System for WorkerSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.executed_on.send(thread::current().id()).unwrap();
            self.worker_started.send(()).unwrap();
            self.overlapped_affine.store(
                self.affine_started
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(2))
                    .is_ok(),
                Ordering::SeqCst,
            );
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let (affine_started_tx, affine_started_rx) = mpsc::channel();
    let (worker_started_tx, worker_started_rx) = mpsc::channel();
    let affine_overlap = Arc::new(AtomicBool::new(false));
    let worker_overlap = Arc::new(AtomicBool::new(false));
    let (affine_thread_tx, affine_thread_rx) = mpsc::channel();
    let (worker_thread_tx, worker_thread_rx) = mpsc::channel();
    scheduler
        .add_system(
            Phases::PlatformUpdate,
            AffineSystem {
                affine_started: affine_started_tx,
                worker_started: Mutex::new(worker_started_rx),
                overlapped_worker: affine_overlap.clone(),
                executed_on: affine_thread_tx,
            },
            None,
            &job_handler,
        )
        .unwrap();
    scheduler
        .add_system(
            Phases::PlatformUpdate,
            WorkerSystem {
                worker_started: worker_started_tx,
                affine_started: Mutex::new(affine_started_rx),
                overlapped_affine: worker_overlap.clone(),
                executed_on: worker_thread_tx,
            },
            None,
            &job_handler,
        )
        .unwrap();

    let caller_thread = thread::current().id();
    let run_result = scheduler.run_once(true, &job_handler);
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();

    assert!(run_result.is_ok(), "mixed phase failed: {run_result:?}");
    assert!(affine_overlap.load(Ordering::SeqCst));
    assert!(worker_overlap.load(Ordering::SeqCst));
    assert_eq!(
        affine_thread_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap(),
        caller_thread
    );
    assert_ne!(
        worker_thread_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap(),
        caller_thread
    );
}

#[test]
fn dependent_worker_affine_worker_chain_preserves_order_and_affinity() {
    struct ProducerSystem {
        events: Arc<Mutex<Vec<&'static str>>>,
        executed_on: mpsc::Sender<(&'static str, thread::ThreadId)>,
    }
    inox_core::implement_unique_system_uid!(ProducerSystem);
    impl System for ProducerSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.events.lock().unwrap().push("worker_before");
            self.executed_on
                .send(("worker_before", thread::current().id()))
                .unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    struct AffineMiddleSystem {
        events: Arc<Mutex<Vec<&'static str>>>,
        executed_on: mpsc::Sender<(&'static str, thread::ThreadId)>,
    }
    inox_core::implement_unique_system_uid!(AffineMiddleSystem);
    impl System for AffineMiddleSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn requires_main_thread(&self) -> bool {
            true
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            assert_eq!(*self.events.lock().unwrap(), ["worker_before"]);
            self.events.lock().unwrap().push("affine_middle");
            self.executed_on
                .send(("affine_middle", thread::current().id()))
                .unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    struct ConsumerSystem {
        events: Arc<Mutex<Vec<&'static str>>>,
        executed_on: mpsc::Sender<(&'static str, thread::ThreadId)>,
    }
    inox_core::implement_unique_system_uid!(ConsumerSystem);
    impl System for ConsumerSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            assert_eq!(
                *self.events.lock().unwrap(),
                ["worker_before", "affine_middle"]
            );
            self.events.lock().unwrap().push("worker_after");
            self.executed_on
                .send(("worker_after", thread::current().id()))
                .unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let events = Arc::new(Mutex::new(Vec::new()));
    let (executed_tx, executed_rx) = mpsc::channel();
    scheduler
        .add_system(
            Phases::Update,
            ProducerSystem {
                events: events.clone(),
                executed_on: executed_tx.clone(),
            },
            None,
            &job_handler,
        )
        .unwrap();
    scheduler
        .add_system(
            Phases::Update,
            AffineMiddleSystem {
                events: events.clone(),
                executed_on: executed_tx.clone(),
            },
            Some(&[ProducerSystem::system_id()]),
            &job_handler,
        )
        .unwrap();
    scheduler
        .add_system(
            Phases::Update,
            ConsumerSystem {
                events: events.clone(),
                executed_on: executed_tx,
            },
            Some(&[AffineMiddleSystem::system_id()]),
            &job_handler,
        )
        .unwrap();

    let caller_thread = thread::current().id();
    scheduler.run_once(true, &job_handler).unwrap();
    let mut executed = (0..3)
        .map(|_| executed_rx.recv().unwrap())
        .collect::<Vec<_>>();
    executed.sort_by_key(|(name, _)| match *name {
        "worker_before" => 0,
        "affine_middle" => 1,
        "worker_after" => 2,
        _ => unreachable!(),
    });
    let event_order = events.lock().unwrap().clone();
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();

    assert_eq!(
        event_order,
        ["worker_before", "affine_middle", "worker_after"]
    );
    assert_ne!(executed[0].1, caller_thread);
    assert_eq!(executed[1].1, caller_thread);
    assert_ne!(executed[2].1, caller_thread);
}

#[test]
fn main_thread_system_can_submit_a_graph_job_to_its_active_phase() {
    struct NestedJobSystem {
        job_handler: JobHandlerRw,
        nested_runs: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(NestedJobSystem);
    impl System for NestedJobSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn requires_main_thread(&self) -> bool {
            true
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            let nested_runs = self.nested_runs.clone();
            self.job_handler
                .add_phase_job(
                    Phases::PlatformUpdate,
                    &INDEPENDENT_JOB_ID,
                    "nested phase job",
                    JobPriority::High,
                    &[],
                    move || {
                        nested_runs.fetch_add(1, Ordering::SeqCst);
                    },
                )
                .unwrap();
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let nested_runs = Arc::new(AtomicUsize::new(0));
    scheduler
        .add_system(
            Phases::PlatformUpdate,
            NestedJobSystem {
                job_handler: job_handler.clone(),
                nested_runs: nested_runs.clone(),
            },
            None,
            &job_handler,
        )
        .unwrap();

    scheduler.run_once(true, &job_handler).unwrap();
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();

    assert_eq!(nested_runs.load(Ordering::SeqCst), 1);
}

#[test]
fn test_scheduler_phases() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let mut scheduler = Scheduler::default();
    scheduler.start();

    let update_counter = Arc::new(AtomicUsize::new(0));
    let render_counter = Arc::new(AtomicUsize::new(0));

    scheduler
        .add_system(
            Phases::Update,
            TestSystem::new("UpdateSystem", update_counter.clone()),
            None,
            &job_handler,
        )
        .unwrap();

    scheduler
        .add_system(
            Phases::Render,
            TestSystem::new("RenderSystem", render_counter.clone()),
            None,
            &job_handler,
        )
        .unwrap();

    // Run scheduler
    scheduler.run_once(true, &job_handler).unwrap();

    // Both systems should have run
    assert_eq!(update_counter.load(Ordering::SeqCst), 1);
    assert_eq!(render_counter.load(Ordering::SeqCst), 1);

    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn test_scheduler_dependencies() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let mut scheduler = Scheduler::default();
    scheduler.start();

    let counter = Arc::new(AtomicUsize::new(0));

    let _sys1_id = generate_uid_from_string("TestSystem1");
    let _sys2_id = generate_uid_from_string("TestSystem2");

    // System 1 increments to 1
    let c1 = counter.clone();
    struct Sys1 {
        counter: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(Sys1);
    impl System for Sys1 {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.counter.store(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    // System 2 checks if counter is 1, then sets to 2
    let c2 = counter.clone();
    struct Sys2 {
        counter: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(Sys2);
    impl System for Sys2 {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            if self.counter.load(Ordering::SeqCst) == 1 {
                self.counter.store(2, Ordering::SeqCst);
            }
            true
        }
        fn uninit(&mut self) {}
    }

    scheduler
        .add_system(Phases::Update, Sys1 { counter: c1 }, None, &job_handler)
        .unwrap();

    // Add Sys2 with dependency on Sys1 (conceptually via phase order or explicit deps if supported within phase)
    // Note: The current scheduler implementation in memory runs phases sequentially.
    // Within a phase, systems run in parallel via jobs.
    // So to test strict ordering, we should put them in different phases OR use the dependencies param.

    // Let's test dependencies within the same phase
    scheduler
        .add_system(
            Phases::Update,
            Sys2 { counter: c2 },
            Some(&[Sys1::system_id()]),
            &job_handler,
        )
        .unwrap();

    scheduler.run_once(true, &job_handler).unwrap();

    assert_eq!(counter.load(Ordering::SeqCst), 2);

    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn test_phase_wait_logic() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let mut scheduler = Scheduler::default();
    scheduler.start();

    let counter = Arc::new(AtomicUsize::new(0));
    let c = counter.clone();

    // System that spawns a job and waits for it implicitly by being in a phase
    // In reality, the scheduler waits for jobs launched by the phase.
    // We can simulate a system that takes time.
    struct SlowSystem {
        counter: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(SlowSystem);
    impl System for SlowSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            thread::sleep(Duration::from_millis(100));
            self.counter.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    scheduler
        .add_system(
            Phases::Update,
            SlowSystem { counter: c },
            None,
            &job_handler,
        )
        .unwrap();

    // This call should block until SlowSystem is done because scheduler waits for phase completion
    scheduler.run_once(true, &job_handler).unwrap();

    assert_eq!(counter.load(Ordering::SeqCst), 1);

    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn test_stress_concurrent_jobs() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let total_jobs = 1000;
    let counter = Arc::new(AtomicUsize::new(0));

    for _ in 0..total_jobs {
        let c = counter.clone();
        job_handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "StressJob",
                JobPriority::Medium,
                move || {
                    c.fetch_add(1, Ordering::SeqCst);
                },
            )
            .unwrap();
    }

    // Wait for all jobs to finish
    // Since we don't have a direct "wait_all" on handler exposed for tests easily, we loop
    let mut retries = 0;
    while counter.load(Ordering::SeqCst) < total_jobs && retries < 100 {
        thread::sleep(Duration::from_millis(50));
        retries += 1;
    }

    assert_eq!(counter.load(Ordering::SeqCst), total_jobs);

    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn scheduler_rejects_unknown_system_dependencies() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let mut scheduler = Scheduler::default();
    let missing = generate_uid_from_string("MissingDependency");

    assert!(scheduler
        .add_system(
            Phases::Update,
            TestSystem::default(),
            Some(&[missing]),
            &job_handler,
        )
        .is_err());
}

#[test]
fn scheduler_accepts_per_phase_priority_wait_policy() {
    let mut scheduler = Scheduler::default();

    assert!(scheduler
        .set_phase_wait_policy(
            Phases::Update,
            PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High, JobPriority::Medium]),
        )
        .is_ok());
}

struct LowPriorityJobSystem {
    job_handler: JobHandlerRw,
    started: mpsc::Sender<()>,
    release: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

inox_core::implement_unique_system_uid!(LowPriorityJobSystem);

impl System for LowPriorityJobSystem {
    fn read_config(&mut self, _: &str) {}
    fn should_run_when_not_focused(&self) -> bool {
        false
    }
    fn init(&mut self) {}
    fn run(&mut self) -> bool {
        let started = self.started.clone();
        let release = self.release.clone();
        let finished = self.finished.clone();
        self.job_handler
            .add_phase_job(
                Phases::Update,
                &INDEPENDENT_JOB_ID,
                "scheduler low-priority probe",
                JobPriority::Low,
                &[],
                move || {
                    started.send(()).unwrap();
                    while !release.load(Ordering::SeqCst) {
                        thread::yield_now();
                    }
                    finished.store(true, Ordering::SeqCst);
                },
            )
            .unwrap();
        true
    }
    fn uninit(&mut self) {}
}

#[test]
fn independent_system_batch_obeys_selected_priority_wait_policy() {
    struct BlockingSystem {
        started: mpsc::Sender<()>,
        release: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
    }
    inox_core::implement_unique_system_uid!(BlockingSystem);
    impl System for BlockingSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.started.send(()).unwrap();
            while !self.release.load(Ordering::SeqCst) {
                thread::yield_now();
            }
            self.finished.store(true, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);
    let mut scheduler = Scheduler::default();
    scheduler.start();
    scheduler
        .set_phase_wait_policy(
            Phases::Update,
            PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::Low]),
        )
        .unwrap();

    let release = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel();
    scheduler
        .add_system(
            Phases::Update,
            BlockingSystem {
                started: started_tx,
                release: release.clone(),
                finished: finished.clone(),
            },
            None,
            &job_handler,
        )
        .unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    let scheduler_job_handler = job_handler.clone();
    let scheduler_thread = thread::spawn(move || {
        let result = scheduler.run_once(true, &scheduler_job_handler);
        done_tx.send(result).unwrap();
        scheduler
    });

    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert!(!finished.load(Ordering::SeqCst));
    release.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !finished.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(finished.load(Ordering::SeqCst));
    let mut scheduler = scheduler_thread.join().unwrap();
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn scheduler_advances_when_configured_to_skip_low_priority_waits() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let mut scheduler = Scheduler::default();
    scheduler.start();
    scheduler
        .set_phase_wait_policy(
            Phases::Update,
            PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High, JobPriority::Medium]),
        )
        .unwrap();

    let release = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = mpsc::channel();
    scheduler
        .add_system(
            Phases::Update,
            LowPriorityJobSystem {
                job_handler: job_handler.clone(),
                started: started_tx,
                release: release.clone(),
                finished: finished.clone(),
            },
            None,
            &job_handler,
        )
        .unwrap();

    let (done_tx, done_rx) = mpsc::channel();
    let scheduler_job_handler = job_handler.clone();
    let scheduler_thread = thread::spawn(move || {
        let result = scheduler.run_once(true, &scheduler_job_handler);
        done_tx.send(result).unwrap();
    });

    let started = started_rx.recv_timeout(Duration::from_secs(2)).is_ok();
    let early_result = done_rx.recv_timeout(Duration::from_millis(100)).ok();
    let completed_without_waiting = matches!(early_result.as_ref(), Some(Ok(_)));
    release.store(true, Ordering::SeqCst);
    let run_result = match early_result {
        Some(result) => result,
        None => done_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
    };
    scheduler_thread.join().unwrap();
    assert!(run_result.is_ok());

    assert!(started);
    assert!(completed_without_waiting);
    assert!(finished.load(Ordering::SeqCst));
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();
}

#[test]
fn phase_task_list_refreshes_after_system_addition_and_removal() {
    struct SourceSystem {
        source: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(SourceSystem);
    impl System for SourceSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.source.store(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    struct DependentSystem {
        source: Arc<AtomicUsize>,
        runs: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(DependentSystem);
    impl System for DependentSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            assert_eq!(self.source.load(Ordering::SeqCst), 1);
            self.runs.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let source = Arc::new(AtomicUsize::new(0));
    let dependent_runs = Arc::new(AtomicUsize::new(0));
    scheduler
        .add_system(
            Phases::Update,
            SourceSystem {
                source: source.clone(),
            },
            None,
            &job_handler,
        )
        .unwrap();
    scheduler.run_once(true, &job_handler).unwrap();

    scheduler
        .add_system(
            Phases::Update,
            DependentSystem {
                source: source.clone(),
                runs: dependent_runs.clone(),
            },
            Some(&[SourceSystem::system_id()]),
            &job_handler,
        )
        .unwrap();
    scheduler.run_once(true, &job_handler).unwrap();
    scheduler.remove_system(Phases::Update, &SourceSystem::system_id());
    scheduler.run_once(true, &job_handler).unwrap();

    assert_eq!(source.load(Ordering::SeqCst), 1);
    assert_eq!(dependent_runs.load(Ordering::SeqCst), 2);
    scheduler.uninit();
    job_handler.stop();
}

#[test]
fn duplicate_system_dependencies_do_not_stall_future_frames() {
    struct DuplicateDependencySystem {
        counter: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(DuplicateDependencySystem);
    impl System for DuplicateDependencySystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.counter.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    job_handler.start(&can_continue);

    let mut scheduler = Scheduler::default();
    scheduler.start();
    let source_counter = Arc::new(AtomicUsize::new(0));
    let dependent_counter = Arc::new(AtomicUsize::new(0));
    scheduler
        .add_system(
            Phases::Update,
            TestSystem::new("source", source_counter.clone()),
            None,
            &job_handler,
        )
        .unwrap();
    scheduler
        .add_system(
            Phases::Update,
            DuplicateDependencySystem {
                counter: dependent_counter.clone(),
            },
            Some(&[TestSystem::system_id(), TestSystem::system_id()]),
            &job_handler,
        )
        .unwrap();

    let first_frame = scheduler.run_once(true, &job_handler);
    let second_frame = scheduler.run_once(true, &job_handler);
    scheduler.uninit();
    can_continue.store(false, Ordering::SeqCst);
    job_handler.stop();

    assert!(first_frame.is_ok());
    assert!(second_frame.is_ok());
    assert_eq!(source_counter.load(Ordering::SeqCst), 2);
    assert_eq!(dependent_counter.load(Ordering::SeqCst), 2);
}

#[test]
fn removing_a_system_before_its_first_run_cancels_the_pending_addition() {
    struct PendingRemovalSystem {
        init_count: Arc<AtomicUsize>,
        run_count: Arc<AtomicUsize>,
        uninit_count: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(PendingRemovalSystem);
    impl System for PendingRemovalSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {
            self.init_count.fetch_add(1, Ordering::SeqCst);
        }
        fn run(&mut self) -> bool {
            self.run_count.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {
            self.uninit_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let mut scheduler = Scheduler::default();
    scheduler.start();
    let init_count = Arc::new(AtomicUsize::new(0));
    let run_count = Arc::new(AtomicUsize::new(0));
    let uninit_count = Arc::new(AtomicUsize::new(0));
    scheduler
        .add_system(
            Phases::Update,
            PendingRemovalSystem {
                init_count: init_count.clone(),
                run_count: run_count.clone(),
                uninit_count: uninit_count.clone(),
            },
            None,
            &job_handler,
        )
        .unwrap();
    scheduler.remove_system(Phases::Update, &PendingRemovalSystem::system_id());

    scheduler.run_once(true, &job_handler).unwrap();

    assert_eq!(init_count.load(Ordering::SeqCst), 0);
    assert_eq!(run_count.load(Ordering::SeqCst), 0);
    assert_eq!(uninit_count.load(Ordering::SeqCst), 0);
    scheduler.uninit();
    job_handler.stop();
}

#[test]
fn excluded_phase_jobs_execute_inline_when_workers_are_not_started() {
    struct InlineUnwaitedSystem {
        runs: Arc<AtomicUsize>,
    }
    inox_core::implement_unique_system_uid!(InlineUnwaitedSystem);
    impl System for InlineUnwaitedSystem {
        fn read_config(&mut self, _: &str) {}
        fn should_run_when_not_focused(&self) -> bool {
            false
        }
        fn init(&mut self) {}
        fn run(&mut self) -> bool {
            self.runs.fetch_add(1, Ordering::SeqCst);
            true
        }
        fn uninit(&mut self) {}
    }

    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let mut scheduler = Scheduler::default();
    scheduler.start();
    scheduler
        .set_phase_wait_policy(
            Phases::Update,
            PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::Low]),
        )
        .unwrap();
    let runs = Arc::new(AtomicUsize::new(0));
    scheduler
        .add_system(
            Phases::Update,
            InlineUnwaitedSystem { runs: runs.clone() },
            None,
            &job_handler,
        )
        .unwrap();

    scheduler.run_once(true, &job_handler).unwrap();

    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert!(!job_handler.has_pending_jobs(&InlineUnwaitedSystem::system_id()));
    scheduler.uninit();
    job_handler.stop();
}

#[test]
fn no_worker_phase_executes_excluded_jobs_after_its_last_waited_job() {
    let job_handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    let policies = HashMap::from([(
        Phases::Update,
        PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High]),
    )]);
    job_handler.begin_frame(&policies).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        job_handler.begin_phase(phase).unwrap();
        job_handler.run_phase(phase, &can_continue).unwrap();
    }
    job_handler.begin_phase(Phases::Update).unwrap();

    let waited_runs = Arc::new(AtomicUsize::new(0));
    let waited_in_job = waited_runs.clone();
    job_handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "waited inline phase job",
            JobPriority::High,
            &[],
            move || {
                waited_in_job.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();
    let excluded_runs = Arc::new(AtomicUsize::new(0));
    let excluded_in_job = excluded_runs.clone();
    job_handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "excluded inline phase job",
            JobPriority::Low,
            &[],
            move || {
                excluded_in_job.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();

    job_handler
        .run_phase(Phases::Update, &can_continue)
        .unwrap();

    let counts = (
        waited_runs.load(Ordering::SeqCst),
        excluded_runs.load(Ordering::SeqCst),
    );
    job_handler.stop();
    assert_eq!(counts, (1, 1));
}
