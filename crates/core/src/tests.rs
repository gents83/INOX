use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Barrier, RwLock,
    },
};

use crate::schedule::{
    graph::{ScheduleGraph, ScheduleJobSpec},
    job::{
        pause_next_waiting_job_publication, pause_next_worker_failure_buffered,
        set_next_job_raw_for_test, submit_phase_jobs, Job, PhaseJobSpec, ReadySnapshot,
    },
    JobHandle, JobHandler, JobHandlerTrait, JobPriority, PhaseWaitPolicy, Phases,
    ScheduleGraphError, INDEPENDENT_JOB_ID,
};

#[cfg(feature = "scheduler-perf-instrumentation")]
use crate::schedule::job::{dispatch_idle_once_for_test, MAX_DEFERRED_COMPLETIONS_PER_BUFFER};

#[cfg(feature = "scheduler-perf-instrumentation")]
#[test]
fn idle_dispatch_metrics_measure_empty_polls_and_fast_skips() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    dispatch_idle_once_for_test(&handler);

    let metrics = handler.read().unwrap().idle_dispatch_metrics();
    assert_eq!(metrics.idle_dispatch_attempts, 1);
    assert_eq!(metrics.idle_dispatch_no_waiters, 1);
    assert_eq!(metrics.idle_dispatch_fast_skips, 1);
    assert_eq!(metrics.idle_dispatch_state_lock_entries, 0);
    handler.stop();
}

#[cfg(feature = "scheduler-perf-instrumentation")]
#[test]
fn worker_completion_buffer_pushes_batch_multiple_records() {
    const TARGET_JOBS: usize = 1_000;
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    let completed = Arc::new(AtomicUsize::new(0));

    for _ in 0..TARGET_JOBS {
        let completed = completed.clone();
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "completion buffer batch regression",
                JobPriority::Medium,
                move || {
                    completed.fetch_add(1, Ordering::Relaxed);
                },
            )
            .unwrap();
    }
    handler.start(&can_continue);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while completed.load(Ordering::Relaxed) < TARGET_JOBS {
        assert!(
            std::time::Instant::now() < deadline,
            "worker pool did not execute every benchmark job"
        );
        std::thread::yield_now();
    }

    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
    let metrics = handler.read().unwrap().idle_dispatch_metrics();
    assert!(metrics.completion_records_pushed >= TARGET_JOBS / 2);
    assert!(metrics.completion_buffer_push_batches < metrics.completion_records_pushed);
    assert!(metrics.max_completion_batch_len > 1);
}

#[cfg(feature = "scheduler-perf-instrumentation")]
#[test]
fn worker_flushes_partial_completion_batch_when_fifo_becomes_idle() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    let completed = Arc::new(AtomicBool::new(false));
    let completed_in_job = completed.clone();
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "partial completion batch",
            JobPriority::Medium,
            move || completed_in_job.store(true, Ordering::Release),
        )
        .unwrap();
    handler.start(&can_continue);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut completion_published = false;
    while std::time::Instant::now() < deadline {
        completion_published = completed.load(Ordering::Acquire)
            && handler
                .read()
                .unwrap()
                .idle_dispatch_metrics()
                .completion_records_pushed
                > 0;
        if completion_published {
            break;
        }
        std::thread::yield_now();
    }

    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
    assert!(
        completion_published,
        "worker did not publish its partial completion batch after the FIFO emptied"
    );
}

#[cfg(feature = "scheduler-perf-instrumentation")]
#[test]
fn idle_completion_buffers_are_flushed_at_the_backlog_limit() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    let (started_tx, started_rx) = mpsc::channel();
    let mut releases = Vec::new();
    for _ in 0..4 {
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let started = started_tx.clone();
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "completion-buffer worker blocker",
                JobPriority::High,
                move || {
                    started.send(()).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                },
            )
            .unwrap();
        releases.push(release_tx);
    }
    drop(started_tx);

    let completed = Arc::new(AtomicUsize::new(0));
    const TARGET_JOBS: usize = 600;
    for _ in 0..TARGET_JOBS {
        let completed = completed.clone();
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "completion-buffer workload",
                JobPriority::Medium,
                move || {
                    completed.fetch_add(1, Ordering::Relaxed);
                },
            )
            .unwrap();
    }
    handler.start(&can_continue);
    for _ in 0..4 {
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while completed.load(Ordering::Relaxed) < TARGET_JOBS {
        assert!(
            std::time::Instant::now() < deadline,
            "worker pool did not finish the bounded-buffer workload"
        );
        std::thread::yield_now();
    }
    for release in releases {
        release.send(()).unwrap();
    }
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();

    let metrics = handler.read().unwrap().idle_dispatch_metrics();
    assert!(metrics.forced_completion_buffer_drains > 0);
    assert!(metrics.max_completion_buffer_len <= MAX_DEFERRED_COMPLETIONS_PER_BUFFER);
    assert_eq!(
        metrics.completion_buffer_lock_attempts, metrics.completion_buffer_push_batches,
        "each non-overflow completion batch should take the buffer lock once"
    );
}

#[test]
fn ready_task_snapshot_only_matches_the_graph_and_waiting_revisions_it_captured() {
    let mut snapshot = ReadySnapshot::default();
    assert!(snapshot.ready_jobs(4, 9).is_none());

    snapshot.store(4, 9, Vec::new());
    assert_eq!(snapshot.ready_jobs(4, 9), Some([].as_slice()));
    assert!(snapshot.ready_jobs(5, 9).is_none());
    assert!(snapshot.ready_jobs(4, 10).is_none());
}

#[test]
fn dropping_an_unsubmitted_job_restores_its_pending_count() {
    let pending = Arc::new(AtomicUsize::new(0));
    let job = Job::new("unsubmitted", || {}, pending.clone());
    assert_eq!(pending.load(Ordering::Relaxed), 1);

    drop(job);

    assert_eq!(pending.load(Ordering::Relaxed), 0);
}

#[test]
fn optional_job_handles_use_niche_optimized_storage() {
    assert_eq!(
        std::mem::size_of::<Option<JobHandle>>(),
        std::mem::size_of::<JobHandle>()
    );
}

#[test]
fn schedule_graph_handle_allocation_returns_exhaustion_instead_of_wrapping() {
    let mut graph = ScheduleGraph::default();
    graph.set_handle_floor(u64::MAX - 1);

    let last = graph
        .register_unphased_independent_job(JobPriority::Low)
        .unwrap();
    assert_eq!(last.get(), u64::MAX - 1);
    assert!(matches!(
        graph.register_unphased_independent_job(JobPriority::Low),
        Err(ScheduleGraphError::JobHandleExhausted)
    ));
}

#[test]
fn schedule_graph_batch_handle_allocation_rejects_exhausted_ranges_atomically() {
    let mut graph = ScheduleGraph::default();
    open_update_phase(&mut graph);
    graph.set_handle_floor(u64::MAX - 1);
    let specs = [
        ScheduleJobSpec {
            priority: JobPriority::High,
            predecessors: Vec::new(),
        },
        ScheduleJobSpec {
            priority: JobPriority::Low,
            predecessors: vec![0],
        },
    ];

    assert!(matches!(
        graph.register_jobs_batch(Phases::Update, &specs),
        Err(ScheduleGraphError::JobHandleExhausted)
    ));
    let last = graph
        .register_unphased_independent_job(JobPriority::Low)
        .unwrap();
    assert_eq!(last.get(), u64::MAX - 1);
}

#[test]
fn dispatcher_handle_allocation_returns_exhaustion_instead_of_wrapping() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    set_next_job_raw_for_test(&handler, u64::MAX - 1);

    let last = handler
        .add_job(&INDEPENDENT_JOB_ID, "last job", JobPriority::Medium, || {})
        .unwrap();
    assert_eq!(last.get(), u64::MAX - 1);
    assert!(matches!(
        handler.add_job(
            &INDEPENDENT_JOB_ID,
            "exhausted job",
            JobPriority::Medium,
            || {}
        ),
        Err(ScheduleGraphError::JobHandleExhausted)
    ));
    handler.stop();
}

#[test]
fn dispatcher_batch_handle_allocation_rejects_exhausted_ranges_atomically() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    set_next_job_raw_for_test(&handler, u64::MAX - 1);
    handler.begin_frame(&HashMap::new()).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        handler.begin_phase(phase).unwrap();
        handler.run_phase(phase, &can_continue).unwrap();
    }
    handler.begin_phase(Phases::Update).unwrap();

    let result = submit_phase_jobs(
        &handler,
        Phases::Update,
        vec![
            PhaseJobSpec {
                category: INDEPENDENT_JOB_ID,
                name: "batch first".to_owned(),
                priority: JobPriority::High,
                predecessors: Vec::new(),
                func: Box::new(|| {}),
            },
            PhaseJobSpec {
                category: INDEPENDENT_JOB_ID,
                name: "batch second".to_owned(),
                priority: JobPriority::Low,
                predecessors: vec![0],
                func: Box::new(|| {}),
            },
        ],
    );
    assert!(matches!(
        result,
        Err(ScheduleGraphError::JobHandleExhausted)
    ));

    let last = handler
        .add_job(&INDEPENDENT_JOB_ID, "last job", JobPriority::Medium, || {})
        .unwrap();
    assert_eq!(last.get(), u64::MAX - 1);
    handler.stop();
}

#[test]
fn detached_jobs_materialize_when_a_later_job_depends_on_them() {
    let mut graph = ScheduleGraph::default();
    let predecessor = graph
        .register_unphased_independent_job(JobPriority::Low)
        .unwrap();

    let dependent = graph
        .register_job(None, JobPriority::High, &[predecessor])
        .unwrap();
    assert!(!graph.take_ready_job(dependent).unwrap());

    graph.complete_dispatched_job(predecessor).unwrap();
    assert!(graph.take_ready_job(dependent).unwrap());
}

#[test]
fn a_completed_detached_job_satisfies_a_later_dependency() {
    let mut graph = ScheduleGraph::default();
    let predecessor = graph
        .register_unphased_independent_job(JobPriority::Medium)
        .unwrap();
    graph.complete_dispatched_job(predecessor).unwrap();

    let dependent = graph
        .register_job(None, JobPriority::High, &[predecessor])
        .unwrap();
    assert!(graph.take_ready_job(dependent).unwrap());
}

#[test]
fn failed_dependency_materialization_preserves_detached_state() {
    let mut graph = ScheduleGraph::default();
    let stale = graph
        .register_unphased_independent_job(JobPriority::Medium)
        .unwrap();
    graph.complete_dispatched_job(stale).unwrap();
    graph.begin_frame(&HashMap::new()).unwrap();

    let active = graph
        .register_unphased_independent_job(JobPriority::Low)
        .unwrap();
    assert!(graph
        .register_job(None, JobPriority::High, &[active, stale])
        .is_err());

    graph.complete_dispatched_job(active).unwrap();
    let dependent = graph
        .register_job(None, JobPriority::High, &[active])
        .unwrap();
    assert!(graph.take_ready_job(dependent).unwrap());
}

fn open_update_phase(graph: &mut ScheduleGraph) {
    graph.begin_frame(&HashMap::new()).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();
}

#[test]
fn independent_phase_batch_uses_wait_policy_counters() {
    let mut policies = HashMap::new();
    policies.insert(
        Phases::Update,
        PhaseWaitPolicy::WaitForPriorities(vec![JobPriority::High]),
    );
    let mut graph = ScheduleGraph::default();
    graph.begin_frame(&policies).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        graph.begin_phase(phase).unwrap();
        graph.complete_phase(phase).unwrap();
    }
    graph.begin_phase(Phases::Update).unwrap();

    let counters = graph
        .register_independent_phase_batch(Phases::Update, &[JobPriority::High, JobPriority::Low])
        .unwrap();
    assert!(counters[0].is_some());
    assert!(counters[1].is_none());
    assert!(!graph.phase_ready_to_complete(Phases::Update));
    counters[0].as_ref().unwrap().fetch_sub(1, Ordering::AcqRel);
    assert!(graph.phase_ready_to_complete(Phases::Update));
}

#[test]
fn independent_phase_jobs_wait_for_an_open_outer_batch_to_close() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.begin_frame(&HashMap::new()).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        handler.begin_phase(phase).unwrap();
        handler.run_phase(phase, &can_continue).unwrap();
    }
    handler.begin_phase(Phases::Update).unwrap();
    handler.begin_phase_job_batch().unwrap();

    let ran = Arc::new(AtomicBool::new(false));
    let ran_in_job = ran.clone();
    submit_phase_jobs(
        &handler,
        Phases::Update,
        vec![PhaseJobSpec {
            category: INDEPENDENT_JOB_ID,
            name: "nested independent phase job".to_owned(),
            priority: JobPriority::High,
            predecessors: Vec::new(),
            func: Box::new(move || ran_in_job.store(true, Ordering::SeqCst)),
        }],
    )
    .unwrap();

    assert!(
        handler.get_job().is_none(),
        "phase job entered the worker queue before the outer batch closed"
    );
    assert!(!ran.load(Ordering::SeqCst));

    handler.end_phase_job_batch().unwrap();
    handler
        .get_job()
        .expect("phase job should be released when the outer batch closes")
        .execute();
    assert!(ran.load(Ordering::SeqCst));
    handler.run_phase(Phases::Update, &can_continue).unwrap();
    handler.stop();
}

#[test]
fn independent_fast_path_cannot_overtake_a_published_graph_job() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.begin_frame(&HashMap::new()).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        handler.begin_phase(phase).unwrap();
        handler.run_phase(phase, &can_continue).unwrap();
    }
    handler.begin_phase(Phases::Update).unwrap();

    let completed_predecessor = handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "completed predecessor",
            JobPriority::Medium,
            || {},
        )
        .unwrap();
    handler.get_job().unwrap().execute();

    let published = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    pause_next_waiting_job_publication(&handler, published.clone(), resume.clone());
    let graph_handler = handler.clone();
    let graph_submission = std::thread::spawn(move || {
        graph_handler
            .add_phase_job(
                Phases::Update,
                &INDEPENDENT_JOB_ID,
                "published graph job",
                JobPriority::High,
                &[completed_predecessor],
                || {},
            )
            .unwrap()
    });

    published.wait();
    let (started_tx, started_rx) = mpsc::channel();
    let (submitted_tx, submitted_rx) = mpsc::channel();
    let independent_handler = handler.clone();
    let independent_submission = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let handle = independent_handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "independent fast-path job",
                JobPriority::Low,
                || {},
            )
            .unwrap();
        submitted_tx.send(handle).unwrap();
    });
    started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    let submitted_before_publication_completed = submitted_rx
        .recv_timeout(std::time::Duration::from_millis(50))
        .is_ok();

    resume.wait();
    graph_submission.join().unwrap();
    independent_submission.join().unwrap();
    assert!(!submitted_before_publication_completed);

    let first = handler.get_job().expect("graph job should be queued first");
    let second = handler.get_job().expect("independent job should follow");
    assert_eq!(first.get_name(), "published graph job");
    assert_eq!(second.get_name(), "independent fast-path job");
    first.execute();
    second.execute();
    handler.run_phase(Phases::Update, &can_continue).unwrap();
    handler.stop();
}

#[test]
fn buffered_worker_panic_blocks_new_fast_path_dispatch_before_drain() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);

    let (started_tx, started_rx) = mpsc::channel();
    let mut releases = Vec::new();
    for _ in 0..5 {
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let started = started_tx.clone();
        handler
            .add_job(
                &INDEPENDENT_JOB_ID,
                "failure race worker blocker",
                JobPriority::High,
                move || {
                    started.send(()).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                },
            )
            .unwrap();
        releases.push(release_tx);
    }
    drop(started_tx);
    for _ in 0..5 {
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
    }

    let published = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    pause_next_worker_failure_buffered(&handler, published.clone(), resume.clone());
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "worker panic before independent submit",
            JobPriority::High,
            || panic!("buffered worker panic"),
        )
        .unwrap();
    releases.remove(0).send(()).unwrap();
    published.wait();

    let ran = Arc::new(AtomicBool::new(false));
    let ran_in_job = ran.clone();
    handler
        .add_job(
            &INDEPENDENT_JOB_ID,
            "after buffered worker panic",
            JobPriority::Low,
            move || ran_in_job.store(true, Ordering::SeqCst),
        )
        .unwrap();
    let overtaking_job = handler.get_job();
    let overtook = overtaking_job.is_some();
    drop(overtaking_job);

    resume.wait();
    for release in releases {
        release.send(()).unwrap();
    }
    can_continue.store(false, Ordering::SeqCst);
    handler.stop();

    assert!(
        !overtook,
        "the independent fast path bypassed a buffered panic"
    );
    assert!(!ran.load(Ordering::SeqCst));
}

#[test]
fn awaited_worker_panic_cannot_complete_its_phase_before_failure_is_published() {
    let handler = Arc::new(RwLock::new(JobHandler::default()));
    let can_continue = Arc::new(AtomicBool::new(true));
    handler.start(&can_continue);
    handler.begin_frame(&HashMap::new()).unwrap();
    for phase in [
        Phases::StartFrame,
        Phases::PlatformUpdate,
        Phases::PreUpdate,
    ] {
        handler.begin_phase(phase).unwrap();
        handler.run_phase(phase, &can_continue).unwrap();
    }
    handler.begin_phase(Phases::Update).unwrap();

    let published = Arc::new(Barrier::new(2));
    let resume = Arc::new(Barrier::new(2));
    pause_next_worker_failure_buffered(&handler, published.clone(), resume.clone());
    handler
        .add_phase_job(
            Phases::Update,
            &INDEPENDENT_JOB_ID,
            "awaited panic before phase barrier",
            JobPriority::High,
            &[],
            || panic!("awaited phase test panic"),
        )
        .unwrap();

    let (waiter_tx, waiter_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let phase_handler = handler.clone();
    let phase_continue = can_continue.clone();
    let phase_thread = std::thread::spawn(move || {
        waiter_tx.send(std::thread::current()).unwrap();
        result_tx
            .send(phase_handler.run_phase(Phases::Update, &phase_continue))
            .unwrap();
    });
    let phase_waiter = waiter_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();

    published.wait();
    phase_waiter.unpark();
    let early_result = result_rx
        .recv_timeout(std::time::Duration::from_millis(50))
        .ok();
    assert!(
        !early_result.as_ref().is_some_and(Result::is_ok),
        "the phase barrier completed before the buffered panic was recorded"
    );

    resume.wait();
    let result = early_result.unwrap_or_else(|| {
        result_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("phase waiter should be woken when the panic is published")
    });
    phase_thread.join().unwrap();
    assert!(matches!(
        result,
        Err(ScheduleGraphError::JobPanicked { .. })
    ));

    can_continue.store(false, Ordering::SeqCst);
    handler.stop();
}

#[test]
fn batched_phase_jobs_preserve_priority_and_dependency_order() {
    let mut graph = ScheduleGraph::default();
    open_update_phase(&mut graph);

    let specs = [
        crate::schedule::graph::ScheduleJobSpec {
            priority: JobPriority::High,
            predecessors: vec![],
        },
        crate::schedule::graph::ScheduleJobSpec {
            priority: JobPriority::Low,
            predecessors: vec![],
        },
        crate::schedule::graph::ScheduleJobSpec {
            priority: JobPriority::High,
            predecessors: vec![0],
        },
    ];
    let registrations = graph.register_jobs_batch(Phases::Update, &specs).unwrap();
    let handles: Vec<_> = registrations
        .iter()
        .map(|registration| registration.handle)
        .collect();

    assert_eq!(graph.ready_jobs(), [handles[0], handles[1]]);
    graph.complete_job(handles[0]).unwrap();
    assert_eq!(graph.ready_jobs(), [handles[2], handles[1]]);
    graph.complete_job(handles[2]).unwrap();
    graph.complete_job(handles[1]).unwrap();
    assert!(graph.phase_ready_to_complete(Phases::Update));
}

#[test]
fn invalid_batched_phase_dependencies_roll_back_all_handles() {
    let mut graph = ScheduleGraph::default();
    open_update_phase(&mut graph);

    assert!(graph
        .register_jobs_batch(
            Phases::Update,
            &[
                crate::schedule::graph::ScheduleJobSpec {
                    priority: JobPriority::High,
                    predecessors: vec![1],
                },
                crate::schedule::graph::ScheduleJobSpec {
                    priority: JobPriority::High,
                    predecessors: vec![],
                },
            ],
        )
        .is_err());
    let registrations = graph
        .register_jobs_batch(
            Phases::Update,
            &[crate::schedule::graph::ScheduleJobSpec {
                priority: JobPriority::High,
                predecessors: vec![],
            }],
        )
        .unwrap();
    assert_eq!(registrations[0].handle.get(), 0);
}
