use inox_graphics::{dispatch_workgroups_for, queue_capacity_for_resolution};
use inox_render::FrameDimensions;

#[test]
fn non_default_output_keeps_fixed_source_queue_and_dispatch_sizes() {
    let dimensions = FrameDimensions::new(321, 197).unwrap();
    let render = dimensions.render_dimensions();
    assert_eq!(render, (1920, 1080));
    assert_eq!(
        queue_capacity_for_resolution(
            render.0,
            render.1,
            16,
            1,
            inox_render::QueueCapacityLimits {
                fallback_capacity: u32::MAX,
                ..Default::default()
            },
        )
        .unwrap(),
        1920 * 1080
    );
    assert_eq!(
        [
            dispatch_workgroups_for(render.0, 8),
            dispatch_workgroups_for(render.1, 8),
        ],
        dimensions.dispatch
    );
    assert_eq!(dimensions.dispatch, [240, 135]);
}

#[test]
fn large_output_keeps_fixed_source_queue_and_dispatch_sizes() {
    let dimensions = FrameDimensions::new(3820, 2117).unwrap();
    let render = dimensions.render_dimensions();

    assert_eq!(render, (1920, 1080));
    assert_eq!(
        queue_capacity_for_resolution(
            render.0,
            render.1,
            16,
            1,
            inox_render::QueueCapacityLimits {
                fallback_capacity: u32::MAX,
                ..Default::default()
            },
        )
        .unwrap(),
        1920 * 1080
    );
    assert_eq!(
        [
            dispatch_workgroups_for(render.0, 8),
            dispatch_workgroups_for(render.1, 8),
        ],
        [240, 135]
    );
    assert_eq!(dimensions.dispatch, [240, 135]);
}

#[test]
fn zero_resize_clamps_output_but_keeps_fixed_source() {
    let dimensions = FrameDimensions::new(0, 0).unwrap();
    let render = dimensions.render_dimensions();
    assert_eq!(dimensions.surface, inox_render::Extent2d::new(1, 1));
    assert_eq!(render, (1920, 1080));
    assert_eq!(
        queue_capacity_for_resolution(
            render.0,
            render.1,
            16,
            1,
            inox_render::QueueCapacityLimits::default(),
        )
        .unwrap(),
        1920 * 1080
    );
    assert_eq!(
        [
            dispatch_workgroups_for(render.0, 8),
            dispatch_workgroups_for(render.1, 8),
        ],
        [240, 135]
    );
}

#[test]
fn resized_hiz_extent_uses_output_and_fixed_source_mip_counts() {
    let dimensions = FrameDimensions::new(17, 9).unwrap();
    assert_eq!(dimensions.hiz_mip_count(), 5);
    assert_eq!(dimensions.render_hiz_mip_count(), 11);
}

#[test]
fn area_downscale_shader_has_a_fixed_per_invocation_budget() {
    let source = std::fs::read_to_string(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../data_raw/shaders/wgsl/compute_wavefront_upscale.wgsl"),
    )
    .unwrap();

    assert!(
        source.contains("AREA_REDUCTION_CHUNK_SIZE"),
        "fixed-source downscaling must divide source footprints into bounded chunks"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn oversized_upscale_storage_is_rejected_without_changing_valid_dimensions() {
    use std::sync::Arc;

    use futures::executor::block_on;
    use inox_messenger::MessageHub;
    use inox_render::RenderContext;
    use inox_resources::SharedData;

    use inox_graphics::AccumulationRecord;

    let Some(render_context) = block_on(RenderContext::create_headless(
        Arc::new(SharedData::default()),
        Arc::new(MessageHub::default()),
    )) else {
        eprintln!("SKIPPED: storage-limit regression requires a native WebGPU adapter");
        return;
    };

    let capabilities = render_context.capabilities();
    let negotiated_limit = capabilities
        .max_storage_buffer_binding_size
        .min(capabilities.max_buffer_size);
    let record_bytes = std::mem::size_of::<AccumulationRecord>() as u64;
    let pixels_over_limit = negotiated_limit / record_bytes + 1;
    let texture_limit = u64::from(
        render_context
            .webgpu
            .device
            .limits()
            .max_texture_dimension_2d,
    );
    let width = (pixels_over_limit as f64).sqrt().ceil() as u64;
    let width = width.min(texture_limit).max(1);
    let height = pixels_over_limit.div_ceil(width);
    if height > texture_limit {
        eprintln!("SKIPPED: negotiated storage limit exceeds a testable 2D extent");
        return;
    }
    let width = width as u32;
    let height = height as u32;
    let requested_pixels = u64::from(width) * u64::from(height);
    let requested_bytes = requested_pixels * record_bytes;
    assert!(requested_bytes > negotiated_limit);

    let previous_dimensions = render_context.frame_dimensions();
    let previous_buffer_count = render_context.buffers().len();
    let previous_target_count = render_context.num_render_targets();
    let rejection = render_context.try_set_surface_size(width, height);
    assert!(
        rejection.is_err(),
        "{width}x{height} requires {requested_bytes} bytes, above negotiated limit {negotiated_limit}"
    );
    let diagnostic = rejection.unwrap_err().to_string();
    assert!(
        diagnostic.contains(&requested_bytes.to_string()),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains(&negotiated_limit.to_string()),
        "{diagnostic}"
    );
    assert_eq!(render_context.frame_dimensions(), previous_dimensions);
    assert_eq!(render_context.buffers().len(), previous_buffer_count);
    assert_eq!(render_context.num_render_targets(), previous_target_count);

    assert!(render_context.try_set_surface_size(64, 64).is_ok());
    assert_eq!(render_context.frame_dimensions().surface.width, 64);
    assert_eq!(render_context.frame_dimensions().surface.height, 64);
}
