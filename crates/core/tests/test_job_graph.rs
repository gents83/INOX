#![cfg(not(target_arch = "wasm32"))]

use std::{
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, RwLock,
    },
    thread,
    time::Duration,
};

use inox_core::{
    JobHandler, JobHandlerTrait, JobPriority, PhaseWaitPolicy, Phases, ScheduleGraphError,
    INDEPENDENT_JOB_ID,
};

fn policies(default: PhaseWaitPolicy) -> HashMap<Phases, PhaseWaitPolicy> {
    Phases::iterator()
        .map(|phase| (phase, default.clone()))
        .collect()
}

fn advance_to_update(handler: &Arc<RwLock<JobHandler>>, can_continue: &Arc<AtomicBool>) {
    handler
        .begin_frame(&policies(PhaseWaitPolicy::WaitAll))
        .unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        handler.begin_phase(phase).unwrap();
        handler.run_phase(phase, can_continue).unwrap();
    }
    handler.begin_phase(Phases::Update).unwrap();
}

#[test]
fn dropping_a_dequeued_phase_job_completes_it_and_releases_dependents() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    advance_to_update(&handler, &can_continue);

    let order = Arc::new(Mutex::new(Vec::new()));
    let predecessor = handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "dropped predecessor",
            JobPriority::Low,
            &[],
            || {},
        )
        .unwrap();
    let dependent_order = order.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "released dependent",
            JobPriority::High,
            &[predecessor],
            move || dependent_order.lock().unwrap().push("dependent"),
        )
        .unwrap();

    drop(handler.get_job().expect("predecessor was queued"));
    handler
        .get_job()
        .expect("dropping the predecessor dispatches its dependent")
        .execute();
    handler.run_phase(Phases::Update, &can_continue).unwrap();

    assert_eq!(*order.lock().unwrap(), ["dependent"]);
    handler.stop();
}

#[test]
fn a_panicking_phase_job_returns_an_error_and_keeps_dependents_blocked() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    advance_to_update(&handler, &can_continue);

    let failed = handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "panicking predecessor",
            JobPriority::High,
            &[],
            || panic!("intentional test panic"),
        )
        .unwrap();
    let dependent_ran = Arc::new(AtomicBool::new(false));
    let dependent_ran_in_job = dependent_ran.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "blocked dependent",
            JobPriority::High,
            &[failed],
            move || dependent_ran_in_job.store(true, Ordering::SeqCst),
        )
        .unwrap();

    let result = catch_unwind(AssertUnwindSafe(|| {
        handler.run_phase(Phases::Update, &can_continue)
    }));
    assert!(matches!(
        result,
        Ok(Err(ScheduleGraphError::JobPanicked {
            handle: Some(handle),
            job,
            message,
        })) if handle == failed
            && job == "panicking predecessor"
            && message == "intentional test panic"
    ));
    assert!(handler.get_job().is_none(), "the dependent was dispatched");
    assert!(!dependent_ran.load(Ordering::SeqCst));
    handler.stop();
}

#[test]
fn scheduler_does_not_dispatch_new_jobs_after_a_job_panics() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    advance_to_update(&handler, &can_continue);
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "fatal job",
            JobPriority::High,
            &[],
            || panic!("fatal scheduler test panic"),
        )
        .unwrap();

    assert!(matches!(
        handler.run_phase(Phases::Update, &can_continue),
        Err(ScheduleGraphError::JobPanicked { .. })
    ));
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "after failure",
            JobPriority::Low,
            || {},
        )
        .unwrap();
    assert!(handler.get_job().is_none());
    handler.stop();
}

#[test]
fn a_worker_survives_a_panicking_job_and_phase_waiters_receive_the_error() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    advance_to_update(&handler, &can_continue);

    let failed = handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "worker panic",
            JobPriority::High,
            &[],
            || panic!("worker test panic"),
        )
        .unwrap();
    let dependent_ran = Arc::new(AtomicBool::new(false));
    let dependent_ran_in_job = dependent_ran.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "worker panic dependent",
            JobPriority::High,
            &[failed],
            move || dependent_ran_in_job.store(true, Ordering::SeqCst),
        )
        .unwrap();

    assert!(matches!(
        handler.run_phase(Phases::Update, &can_continue),
        Err(ScheduleGraphError::JobPanicked { handle: Some(handle), .. }) if handle == failed
    ));
    assert!(!dependent_ran.load(Ordering::SeqCst));

    can_continue.store(false, Ordering::SeqCst);
    let stop_result = catch_unwind(AssertUnwindSafe(|| handler.stop()));
    assert!(
        stop_result.is_ok(),
        "workers should not panic while joining after a job panic"
    );
}

#[test]
fn stale_job_handles_are_not_reused_after_stop() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let stale = handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "before stop",
            JobPriority::Medium,
            || {},
        )
        .unwrap();
    handler.stop();

    let fresh = handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "after stop",
            JobPriority::Medium,
            || {},
        )
        .unwrap();
    assert_ne!(stale, fresh);

    let can_continue = Arc::new(AtomicBool::new(true));
    advance_to_update(&handler, &can_continue);
    assert!(handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "stale dependency",
            JobPriority::High,
            &[stale],
            || {},
        )
        .is_err());
    handler.stop();
}

#[test]
fn dropping_a_job_after_stop_does_not_underflow_the_new_pending_counter() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "held across stop",
            JobPriority::Medium,
            || {},
        )
        .unwrap();
    let held = handler.get_job().expect("independent job was queued");
    handler.stop();

    drop(held);
    assert!(!handler.has_pending_jobs(&INDEPENDENT_JOB_ID));

    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "new generation",
            JobPriority::Medium,
            || {},
        )
        .unwrap();
    assert!(handler.has_pending_jobs(&INDEPENDENT_JOB_ID));
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
    assert!(!handler.has_pending_jobs(&INDEPENDENT_JOB_ID));
}

#[test]
fn inline_job_completion_releases_dependent_jobs_in_graph_order() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    advance_to_update(&handler, &can_continue);

    let order = Arc::new(Mutex::new(Vec::new()));
    let first_order = order.clone();
    let first = handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "inline predecessor",
            JobPriority::Low,
            &[],
            move || first_order.lock().unwrap().push("first"),
        )
        .unwrap();
    let dependent_order = order.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "inline dependent",
            JobPriority::High,
            &[first],
            move || dependent_order.lock().unwrap().push("dependent"),
        )
        .unwrap();

    handler.run_phase(Phases::Update, &can_continue).unwrap();

    assert_eq!(*order.lock().unwrap(), ["first", "dependent"]);
    handler.stop();
}

#[test]
fn an_independent_job_is_materialized_when_a_phase_job_depends_on_it() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    advance_to_update(&handler, &can_continue);

    let order = Arc::new(Mutex::new(Vec::new()));
    let predecessor_order = order.clone();
    let predecessor = handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "detached predecessor",
            JobPriority::Low,
            move || predecessor_order.lock().unwrap().push("predecessor"),
        )
        .unwrap();
    let dependent_order = order.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "dependent phase job",
            JobPriority::High,
            &[predecessor],
            move || dependent_order.lock().unwrap().push("dependent"),
        )
        .unwrap();

    handler.run_phase(Phases::Update, &can_continue).unwrap();

    assert_eq!(*order.lock().unwrap(), ["predecessor", "dependent"]);
    handler.stop();
}

#[test]
fn deferred_worker_completion_satisfies_a_later_dependency() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    advance_to_update(&handler, &can_continue);

    let (predecessor_done_tx, predecessor_done_rx) = mpsc::channel();
    let predecessor = handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "deferred completion predecessor",
            JobPriority::Medium,
            move || predecessor_done_tx.send(()).unwrap(),
        )
        .unwrap();
    predecessor_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("predecessor closure should run");

    let (dependent_done_tx, dependent_done_rx) = mpsc::channel();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "dependent after deferred completion",
            JobPriority::High,
            &[predecessor],
            move || dependent_done_tx.send(()).unwrap(),
        )
        .unwrap();
    handler.run_phase(Phases::Update, &can_continue).unwrap();
    dependent_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("a later dependency should observe the detached completion");

    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn a_high_priority_dependent_job_waits_for_its_low_priority_predecessor() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    advance_to_update(&handler, &can_continue);

    let order = Arc::new(Mutex::new(Vec::new()));
    let low_order = order.clone();
    let low = handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "low predecessor",
            JobPriority::Low,
            &[],
            move || low_order.lock().unwrap().push("low"),
        )
        .unwrap();
    let high_order = order.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "high dependent",
            JobPriority::High,
            &[low],
            move || high_order.lock().unwrap().push("high"),
        )
        .unwrap();

    handler.run_phase(Phases::Update, &can_continue).unwrap();

    assert_eq!(*order.lock().unwrap(), ["low", "high"]);
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn selected_phase_wait_policy_allows_low_priority_work_to_continue() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    let mut phase_policies = policies(PhaseWaitPolicy::WaitAll);
    phase_policies.insert(
        Phases::Update,
        PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High, JobPriority::Medium]),
    );
    handler.begin_frame(&phase_policies).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        handler.begin_phase(phase).unwrap();
        handler.run_phase(phase, &can_continue).unwrap();
    }
    handler.begin_phase(Phases::Update).unwrap();

    let release = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let task_release = release.clone();
    let task_finished = finished.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "background low-priority job",
            JobPriority::Low,
            &[],
            move || {
                while !task_release.load(Ordering::SeqCst) {
                    thread::yield_now();
                }
                task_finished.store(true, Ordering::SeqCst);
            },
        )
        .unwrap();

    handler.run_phase(Phases::Update, &can_continue).unwrap();
    assert!(!finished.load(Ordering::SeqCst));
    release.store(true, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !finished.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(finished.load(Ordering::SeqCst));
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn wait_all_phase_policy_blocks_until_low_priority_work_finishes() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    advance_to_update(&handler, &can_continue);

    let release = Arc::new(AtomicBool::new(false));
    let task_release = release.clone();
    let (started_tx, started_rx) = mpsc::channel();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "blocking low-priority job",
            JobPriority::Low,
            &[],
            move || {
                started_tx.send(()).unwrap();
                while !task_release.load(Ordering::SeqCst) {
                    thread::yield_now();
                }
            },
        )
        .unwrap();

    let phase_handler = handler.clone();
    let phase_can_continue = can_continue.clone();
    let (phase_done_tx, phase_done_rx) = mpsc::channel();
    let phase = thread::spawn(move || {
        let result = phase_handler.run_phase(Phases::Update, &phase_can_continue);
        phase_done_tx.send(result).unwrap();
    });

    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(phase_done_rx.try_recv().is_err());
    release.store(true, Ordering::SeqCst);
    phase_done_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    phase.join().unwrap();
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn stopping_job_handler_stops_workers_when_continue_flag_is_still_true() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);

    let stopping_handler = handler.clone();
    let (stopped_tx, stopped_rx) = mpsc::channel();
    let stop_thread = thread::spawn(move || {
        stopping_handler.stop();
        stopped_tx.send(()).unwrap();
    });

    let stopped_without_external_signal =
        stopped_rx.recv_timeout(Duration::from_millis(100)).is_ok();
    can_continue.store(false, Ordering::SeqCst);
    if !stopped_without_external_signal {
        stopped_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    stop_thread.join().unwrap();

    assert!(stopped_without_external_signal);
    assert!(!can_continue.load(Ordering::SeqCst));
}

#[test]
fn rejected_job_submission_does_not_increment_category_pending_count() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    advance_to_update(&handler, &can_continue);
    handler.run_phase(Phases::Update, &can_continue).unwrap();

    assert!(handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "rejected closed-phase job",
            JobPriority::Low,
            &[],
            || {},
        )
        .is_err());
    assert!(!handler.has_pending_jobs(&INDEPENDENT_JOB_ID));

    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn queued_jobs_follow_graph_order_instead_of_executor_priority_channels() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);

    let (started_tx, started_rx) = mpsc::channel();
    for _ in 0..5 {
        let started_tx = started_tx.clone();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "worker blocker",
                JobPriority::High,
                move || {
                    let worker = thread::current().name().unwrap().to_owned();
                    started_tx.send((worker, release_tx)).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                },
            )
            .unwrap();
    }
    drop(started_tx);

    let mut worker_releases = HashMap::new();
    while worker_releases.len() < 5 {
        let (worker, release) = started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        worker_releases.insert(worker, release);
    }

    let (order_tx, order_rx) = mpsc::channel();
    let low_order = order_tx.clone();
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "queued low-priority job",
            JobPriority::Low,
            move || low_order.send("low").unwrap(),
        )
        .unwrap();
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "queued high-priority job",
            JobPriority::High,
            move || order_tx.send("high").unwrap(),
        )
        .unwrap();

    if let Some(release) = worker_releases.remove("Worker0") {
        release.send(()).unwrap();
    }
    let observed = [
        order_rx.recv_timeout(Duration::from_secs(2)).ok(),
        order_rx.recv_timeout(Duration::from_secs(2)).ok(),
    ];

    for release in worker_releases.into_values() {
        release.send(()).unwrap();
    }
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();

    assert_eq!(observed, [Some("low"), Some("high")]);
}

#[test]
fn open_submission_batch_holds_direct_jobs_until_priority_order_is_known() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);

    let release = Arc::new(AtomicBool::new(false));
    let (blocker_tx, blocker_rx) = mpsc::channel();
    for _ in 0..4 {
        let started = blocker_tx.clone();
        let release = release.clone();
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "batch worker blocker",
                JobPriority::High,
                move || {
                    started.send(()).unwrap();
                    while !release.load(Ordering::SeqCst) {
                        thread::yield_now();
                    }
                },
            )
            .unwrap();
    }
    drop(blocker_tx);
    for _ in 0..4 {
        blocker_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    advance_to_update(&handler, &can_continue);

    let (order_tx, order_rx) = mpsc::channel();
    handler.begin_phase_job_batch().unwrap();
    let high_order = order_tx.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "batched high-priority phase job",
            JobPriority::High,
            &[],
            move || high_order.send("high").unwrap(),
        )
        .unwrap();
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "batched low-priority independent job",
            JobPriority::Low,
            move || order_tx.send("low").unwrap(),
        )
        .unwrap();
    thread::sleep(Duration::from_millis(50));
    assert!(order_rx.try_recv().is_err());

    handler.end_phase_job_batch().unwrap();
    handler.run_phase(Phases::Update, &can_continue).unwrap();
    assert_eq!(
        order_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "high"
    );
    assert_eq!(
        order_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "low"
    );

    release.store(true, Ordering::SeqCst);
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn phase_submission_batch_prioritizes_ready_jobs_before_fifo_dispatch() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    advance_to_update(&handler, &can_continue);

    let (started_tx, started_rx) = mpsc::channel();
    for _ in 0..5 {
        let started_tx = started_tx.clone();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "worker blocker",
                JobPriority::High,
                move || {
                    let worker = thread::current().name().unwrap().to_owned();
                    started_tx.send((worker, release_tx)).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                },
            )
            .unwrap();
    }
    drop(started_tx);
    let mut worker_releases = HashMap::new();
    while worker_releases.len() < 5 {
        let (worker, release) = started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        worker_releases.insert(worker, release);
    }

    handler.begin_phase_job_batch().unwrap();
    let (order_tx, order_rx) = mpsc::channel();
    let low_order = order_tx.clone();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "batched low-priority job",
            JobPriority::Low,
            &[],
            move || low_order.send("low").unwrap(),
        )
        .unwrap();
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "batched high-priority job",
            JobPriority::High,
            &[],
            move || order_tx.send("high").unwrap(),
        )
        .unwrap();
    handler.end_phase_job_batch().unwrap();

    if let Some(release) = worker_releases.remove("Worker0") {
        release.send(()).unwrap();
    }
    let observed = [
        order_rx.recv_timeout(Duration::from_secs(2)).ok(),
        order_rx.recv_timeout(Duration::from_secs(2)).ok(),
    ];
    for release in worker_releases.into_values() {
        release.send(()).unwrap();
    }
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();

    assert_eq!(observed, [Some("high"), Some("low")]);
}
