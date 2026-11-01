use std::{
    future::Future,
    sync::Arc,
    task::{Context as TaskContext, Poll, Wake, Waker},
};

use super::Viewer;
use inox_commands::CommandParser;
use inox_messenger::MessageHub;
use inox_render::{RenderContext, MAX_PRIMARY_RAYS_PER_FRAME};
use inox_resources::SharedData;

fn block_on<F: Future>(future: F) -> F::Output {
    struct ThreadWaker(std::thread::Thread);

    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut context = TaskContext::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(output) => return output,
            Poll::Pending => std::thread::park(),
        }
    }
}

#[test]
fn cornell_load_file_alone_does_not_enable_native_smoke() {
    let parser = CommandParser::from_string("-load_file models/cornell_box/cornell_box.scene");

    assert!(!Viewer::native_cornell_smoke_enabled(&parser));
}

#[test]
fn explicit_native_cornell_smoke_flag_enables_smoke() {
    let parser = CommandParser::from_string(
        "-load_file models/cornell_box/cornell_box.scene -native_cornell_smoke",
    );

    assert!(Viewer::native_cornell_smoke_enabled(&parser));
}

#[test]
fn native_cornell_smoke_waits_for_reference_sample_target() {
    assert!(!Viewer::native_cornell_sample_check_due(7, 256));
    assert!(!Viewer::native_cornell_sample_check_due(254, 256));
    assert!(Viewer::native_cornell_sample_check_due(255, 256));
    assert!(!Viewer::native_cornell_sample_check_due(262, 256));
    assert!(Viewer::native_cornell_sample_check_due(263, 256));
    assert!(Viewer::native_cornell_sample_check_due(287, 256));
}

#[test]
fn native_cornell_smoke_allows_one_target_length_retry_window() {
    assert_eq!(Viewer::native_cornell_sample_attempt_limit(256), 512);
    assert_eq!(
        Viewer::native_cornell_sample_attempt_limit(u32::MAX),
        u32::MAX
    );
}

#[test]
fn native_geometry_diagnostics_are_bounded_and_frame_indexed() {
    let source = include_str!("viewer.rs");
    let completed_frames = std::sync::atomic::AtomicU32::new(0);

    assert_eq!(
        Viewer::claim_native_cornell_geometry_frame_index(&completed_frames),
        Some(0)
    );
    assert_eq!(
        Viewer::claim_native_cornell_geometry_frame_index(&completed_frames),
        Some(1)
    );
    assert_eq!(
        Viewer::claim_native_cornell_geometry_frame_index(&completed_frames),
        Some(2)
    );
    assert_eq!(
        Viewer::claim_native_cornell_geometry_frame_index(&completed_frames),
        Some(3)
    );
    assert_eq!(
        Viewer::claim_native_cornell_geometry_frame_index(&completed_frames),
        None
    );
    assert_eq!(
        completed_frames.load(std::sync::atomic::Ordering::Acquire),
        4
    );
    let smoke_gate = source
        .find("if Self::native_cornell_smoke_enabled(&parser)")
        .expect("geometry readbacks must be inside the explicit smoke gate");
    let stage_readback = source
        .find("Self::report_cornell_geometry_stage_diagnostics")
        .expect("stage diagnostics must be registered");
    assert!(smoke_gate < stage_readback);
    assert!(source.contains("INOX_NATIVE_CORNELL_GEOMETRY_STAGE"));
    assert!(!source.contains("static REPORTED: std::sync::OnceLock<()>"));
}

#[test]
fn reference_quality_values_are_a_stable_non_gpu_contract() {
    assert_eq!(
        crate::widgets::info::reference_quality_values(),
        [256, MAX_PRIMARY_RAYS_PER_FRAME, 4, 8]
    );
}

#[test]
#[ignore = "requires a native WebGPU adapter; run explicitly on a native adapter"]
fn reference_quality_helper_applies_all_reference_sampling_settings() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let render_context = block_on(RenderContext::create_headless(shared_data, message_hub))
        .expect("explicit adapter-required Reference settings test needs a native WebGPU adapter");

    assert_eq!(
        render_context
            .global_buffers()
            .constant_data
            .read()
            .unwrap()
            .num_bounces(),
        2,
        "smoke starts from the default two-bounce Custom settings"
    );

    crate::widgets::info::apply_reference_quality(&render_context);

    let constants = render_context.global_buffers().constant_data.clone();
    let constants = constants.read().unwrap();
    assert_eq!(constants.target_spp(), 256);
    assert_eq!(constants.max_rays_per_frame(), MAX_PRIMARY_RAYS_PER_FRAME);
    assert_eq!(constants.secondary_nee_samples(), 4);
    assert_eq!(constants.num_bounces(), 8);
}
