use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, RwLock,
    },
    time::Instant,
};

use inox_core::{
    JobHandler, JobHandlerRw, JobHandlerTrait, JobPriority, Phases, Scheduler, System, SystemId,
    SystemUID, INDEPENDENT_JOB_ID,
};

#[cfg(feature = "scheduler-perf-instrumentation")]
use inox_core::IdleDispatchMetrics;

trait EnsureRunSuccess {
    fn ensure(self);
}

impl EnsureRunSuccess for bool {
    fn ensure(self) {
        assert!(self, "baseline scheduler stopped unexpectedly");
    }
}

impl<E: std::fmt::Debug> EnsureRunSuccess for Result<bool, E> {
    fn ensure(self) {
        assert!(self.expect("scheduler frame returned an error"));
    }
}

struct BenchSystem<const ID: usize> {
    calls: Arc<AtomicUsize>,
}

impl<const ID: usize> SystemUID for BenchSystem<ID> {
    fn system_id() -> SystemId {
        inox_uid::generate_uid_from_string(std::any::type_name::<Self>())
    }
}

impl<const ID: usize> System for BenchSystem<ID> {
    fn read_config(&mut self, _plugin_name: &str) {}
    fn should_run_when_not_focused(&self) -> bool {
        false
    }
    fn init(&mut self) {}
    fn run(&mut self) -> bool {
        self.calls.fetch_add(1, Ordering::Relaxed);
        true
    }
    fn uninit(&mut self) {}
}

fn register_systems(
    scheduler: &mut Scheduler,
    job_handler: &JobHandlerRw,
    calls: &Arc<AtomicUsize>,
    count: usize,
) {
    macro_rules! register {
        ($($id:literal),* $(,)?) => {
            $(
                if count > $id {
                    let _ = scheduler.add_system(
                        Phases::Update,
                        BenchSystem::<$id> { calls: calls.clone() },
                        None,
                        job_handler,
                    );
                }
            )*
        };
    }

    register!(
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
        48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
    );
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|left, right| left.partial_cmp(right).unwrap());
    samples[samples.len() / 2]
}

fn scheduler_frame_ns(system_count: usize, with_workers: bool) -> f64 {
    const WARMUP_FRAMES: usize = 25;
    const MEASURED_FRAMES: usize = 500;
    const SAMPLES: usize = 9;

    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let job_handler = Arc::new(RwLock::new(JobHandler::default()));
        let can_continue = Arc::new(AtomicBool::new(true));
        if with_workers {
            job_handler.start(&can_continue);
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let mut scheduler = Scheduler::default();
        scheduler.start();
        register_systems(&mut scheduler, &job_handler, &calls, system_count);

        for _ in 0..WARMUP_FRAMES {
            scheduler.run_once(true, &job_handler).ensure();
        }
        let start = Instant::now();
        for _ in 0..MEASURED_FRAMES {
            scheduler.run_once(true, &job_handler).ensure();
        }
        samples.push(start.elapsed().as_nanos() as f64 / MEASURED_FRAMES as f64);

        scheduler.uninit();
        can_continue.store(false, Ordering::SeqCst);
        job_handler.stop();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            system_count * (WARMUP_FRAMES + MEASURED_FRAMES),
            "each benchmarked system should run once per frame"
        );
    }
    median(samples)
}

fn job_submission_ns(job_count: usize) -> f64 {
    const SAMPLES: usize = 31;
    let mut samples = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let job_handler = Arc::new(RwLock::new(JobHandler::default()));
        let start = Instant::now();
        for _ in 0..job_count {
            let _ = job_handler.add_job(
                &INDEPENDENT_JOB_ID,
                "scheduler benchmark",
                JobPriority::Medium,
                || {},
            );
        }
        samples.push(start.elapsed().as_nanos() as f64 / job_count as f64);
        job_handler.stop();
    }
    median(samples)
}

fn job_completion_ns(job_count: usize) -> f64 {
    const SAMPLES: usize = 9;
    let mut samples = Vec::with_capacity(SAMPLES);
    #[cfg(feature = "scheduler-perf-instrumentation")]
    let mut idle_dispatch_metrics = IdleDispatchMetrics::default();
    for _ in 0..SAMPLES {
        let job_handler = Arc::new(RwLock::new(JobHandler::default()));
        let can_continue = Arc::new(AtomicBool::new(true));
        job_handler.start(&can_continue);
        let completed = Arc::new(AtomicUsize::new(0));
        let start = Instant::now();
        for _ in 0..job_count {
            let completed = completed.clone();
            let _ = job_handler.add_job(
                &INDEPENDENT_JOB_ID,
                "scheduler completion benchmark",
                JobPriority::Medium,
                move || {
                    completed.fetch_add(1, Ordering::Relaxed);
                },
            );
        }
        while completed.load(Ordering::Relaxed) < job_count {
            std::thread::yield_now();
        }
        samples.push(start.elapsed().as_nanos() as f64 / job_count as f64);
        can_continue.store(false, Ordering::SeqCst);
        job_handler.stop();
        #[cfg(feature = "scheduler-perf-instrumentation")]
        idle_dispatch_metrics.merge(job_handler.read().unwrap().idle_dispatch_metrics());
    }
    #[cfg(feature = "scheduler-perf-instrumentation")]
    println!(
        "job-completion idle-dispatch samples={SAMPLES} calls={} no_waiters={} state_lock_entries={} fast_skips={} idle_records_drained={} records_drained={} max_buffer={} forced_drains={} buffer_lock_attempts={} push_batches={} records_pushed={} max_batch={}",
        idle_dispatch_metrics.idle_dispatch_attempts,
        idle_dispatch_metrics.idle_dispatch_no_waiters,
        idle_dispatch_metrics.idle_dispatch_state_lock_entries,
        idle_dispatch_metrics.idle_dispatch_fast_skips,
        idle_dispatch_metrics.idle_completion_records_drained,
        idle_dispatch_metrics.completion_records_drained,
        idle_dispatch_metrics.max_completion_buffer_len,
        idle_dispatch_metrics.forced_completion_buffer_drains,
        idle_dispatch_metrics.completion_buffer_lock_attempts,
        idle_dispatch_metrics.completion_buffer_push_batches,
        idle_dispatch_metrics.completion_records_pushed,
        idle_dispatch_metrics.max_completion_batch_len,
    );
    median(samples)
}

fn main() {
    for job_count in [100, 500, 1_000, 2_000] {
        println!(
            "job-submit count={job_count} median_ns_per_job={:.0}",
            job_submission_ns(job_count)
        );
        println!(
            "job-completion count={job_count} median_ns_per_job={:.0}",
            job_completion_ns(job_count)
        );
    }
    for system_count in [0, 1, 4, 8, 16, 32, 64] {
        for (mode, with_workers) in [("inline", false), ("workers", true)] {
            println!(
                "scheduler systems={system_count} mode={mode} median_ns_per_frame={:.0}",
                scheduler_frame_ns(system_count, with_workers)
            );
        }
    }
}
