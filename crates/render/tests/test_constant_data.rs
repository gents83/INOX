use std::sync::Arc;

use inox_messenger::MessageHub;
use inox_render::{ConstantData, RenderContext, DENOISER_TEMPORAL_VARIANCE, UPSCALER_NATIVE};
use inox_resources::SharedData;

#[test]
fn constant_data_matches_wgsl_uniform_alignment() {
    assert_eq!(std::mem::size_of::<ConstantData>(), 448);
}

#[test]
fn quality_defaults_select_portable_temporal_denoising_and_native_resolution() {
    let data = ConstantData::default();
    assert_eq!(data.denoiser_mode(), DENOISER_TEMPORAL_VARIANCE);
    assert_eq!(data.upscaler_mode(), UPSCALER_NATIVE);
    assert_eq!(
        data.presentation_rect(),
        inox_render::PresentationRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    );
    assert_eq!(data.max_transparency_layers(), 4);
    assert_eq!(data.num_bounces(), 2);
}

#[test]
fn progressive_sampling_defaults_are_bounded_and_preserve_current_nee_quality() {
    let data = ConstantData::default();
    assert_eq!(data.target_spp(), 256);
    assert_eq!(data.max_rays_per_frame(), 1920 * 1080);
    assert_eq!(data.secondary_nee_samples(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn sampling_control_setters_clamp_values_and_invalidate_history() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };
    let constants = context.global_buffers().constant_data.clone();

    let initial_epoch = constants.read().unwrap().history_epoch();
    constants.write().unwrap().set_target_spp(&context, 0);
    assert_eq!(constants.read().unwrap().target_spp(), 1);
    let target_epoch = constants.read().unwrap().history_epoch();
    assert!(target_epoch > initial_epoch);

    constants
        .write()
        .unwrap()
        .set_target_spp(&context, u32::MAX);
    assert_eq!(constants.read().unwrap().target_spp(), 256);
    let clamped_target_epoch = constants.read().unwrap().history_epoch();
    constants
        .write()
        .unwrap()
        .set_target_spp(&context, u32::MAX);
    assert_eq!(
        constants.read().unwrap().history_epoch(),
        clamped_target_epoch
    );

    constants
        .write()
        .unwrap()
        .set_max_rays_per_frame(&context, 0);
    assert_eq!(constants.read().unwrap().max_rays_per_frame(), 1);
    constants
        .write()
        .unwrap()
        .set_max_rays_per_frame(&context, u32::MAX);
    assert_eq!(constants.read().unwrap().max_rays_per_frame(), 1920 * 1080);

    constants
        .write()
        .unwrap()
        .set_secondary_nee_samples(&context, 0);
    assert_eq!(constants.read().unwrap().secondary_nee_samples(), 1);
    constants
        .write()
        .unwrap()
        .set_secondary_nee_samples(&context, u32::MAX);
    assert_eq!(constants.read().unwrap().secondary_nee_samples(), 4);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn path_depth_changes_invalidate_progressive_history() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };
    let constants = context.global_buffers().constant_data.clone();

    let epoch = constants.read().unwrap().history_epoch();
    constants.write().unwrap().set_num_bounces(&context, 3);
    let bounce_epoch = constants.read().unwrap().history_epoch();
    assert!(bounce_epoch > epoch);

    constants.write().unwrap().set_max_path_depth(&context, 4);
    let depth_epoch = constants.read().unwrap().history_epoch();
    assert!(depth_epoch > bounce_epoch);

    constants
        .write()
        .unwrap()
        .set_min_roulette_depth(&context, 1);
    let roulette_epoch = constants.read().unwrap().history_epoch();
    assert!(roulette_epoch > depth_epoch);

    constants.write().unwrap().set_forced_lod_level(&context, 0);
    assert!(constants.read().unwrap().history_epoch() > roulette_epoch);
}
