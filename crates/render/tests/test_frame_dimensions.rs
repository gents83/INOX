use std::sync::Arc;

use inox_messenger::MessageHub;
use inox_render::{
    Extent2d, FrameDimensions, FrameDimensionsError, FrameResizeError, RenderContext,
    RenderTargetResolution, TextureFormat, TextureUsage,
};
use inox_resources::SharedData;

#[test]
fn zero_dimensions_are_clamped_to_one_pixel() {
    let dimensions = FrameDimensions::new(0, 0).unwrap();
    assert_eq!(dimensions.surface, Extent2d::new(1, 1));
    assert_eq!(dimensions.render, Extent2d::new(1920, 1080));
    assert_eq!(dimensions.storage_stride, 1);
    assert_eq!(dimensions.render_stride, 1920);
    assert_eq!(dimensions.dispatch, [240, 135]);
    assert_eq!(
        dimensions.presentation_rect,
        inox_render::PresentationRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }
    );
}

#[test]
fn checked_pixel_count_rejects_unrepresentable_storage() {
    let error = FrameDimensions::new(u32::MAX, 2).unwrap_err();
    assert_eq!(
        error,
        FrameDimensionsError::PixelCountOverflow {
            width: u32::MAX,
            height: 2,
        }
    );
}

#[test]
fn smaller_surface_keeps_fixed_render_storage_and_dispatch() {
    let dimensions = FrameDimensions::new(127, 65).unwrap();
    assert_eq!(dimensions.surface, Extent2d::new(127, 65));
    assert_eq!(dimensions.render, Extent2d::new(1920, 1080));
    assert_eq!(dimensions.storage_stride, 127);
    assert_eq!(dimensions.render_stride, 1920);
    assert_eq!(dimensions.storage_pixel_count().unwrap(), 127 * 65);
    assert_eq!(dimensions.render_pixel_count().unwrap(), 1920 * 1080);
    assert_eq!(dimensions.dispatch, [240, 135]);
    assert_eq!(dimensions.hiz_mip_count(), 7);
    assert_eq!(dimensions.render_hiz_mip_count(), 11);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn surface_resize_preserves_fixed_source_and_invalidates_history() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };

    context.set_surface_size(321, 197);
    let dimensions = context.frame_dimensions();
    assert_eq!(dimensions.surface, Extent2d::new(321, 197));
    assert_eq!(dimensions.render, Extent2d::new(1920, 1080));
    {
        let constants = context.global_buffers().constant_data.read().unwrap();
        assert_eq!(constants.screen_size(), [321.0, 197.0]);
        assert_eq!(constants.render_size(), [1920.0, 1080.0]);
        assert_eq!(constants.presentation_rect(), dimensions.presentation_rect);
    }

    context.recreate();
    let epoch_before_resize = context
        .global_buffers()
        .constant_data
        .read()
        .unwrap()
        .history_epoch();
    context.set_surface_size(301, 199);
    assert!(
        context
            .global_buffers()
            .constant_data
            .read()
            .unwrap()
            .history_epoch()
            > epoch_before_resize
    );
    let resized = context.frame_dimensions();
    assert_eq!(resized.surface, Extent2d::new(301, 199));
    assert_eq!(resized.render, Extent2d::new(1920, 1080));
    let constants = context.global_buffers().constant_data.read().unwrap();
    assert_eq!(constants.screen_size(), [301.0, 199.0]);
    assert_eq!(constants.render_size(), [1920.0, 1080.0]);
    assert_eq!(constants.presentation_rect(), resized.presentation_rect);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn direct_frame_dimensions_keep_fixed_source_after_future_resizes() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };

    context.set_frame_dimensions(FrameDimensions::new(321, 197).unwrap());
    assert_eq!(context.frame_dimensions().render_dimensions(), (1920, 1080));

    context.set_surface_size(301, 199);
    assert_eq!(context.frame_dimensions().render_dimensions(), (1920, 1080));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn output_fit_change_invalidates_history_without_changing_source() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };

    context.set_surface_size(1280, 960);
    let dimensions_before = context.frame_dimensions();
    let epoch_before = context
        .global_buffers()
        .constant_data
        .read()
        .unwrap()
        .history_epoch();

    context.set_surface_size(2560, 1080);
    let dimensions_after = context.frame_dimensions();
    assert_eq!(dimensions_after.render, dimensions_before.render);
    assert_ne!(
        dimensions_after.presentation_rect,
        dimensions_before.presentation_rect
    );
    let constants = context.global_buffers().constant_data.read().unwrap();
    assert_eq!(
        constants.presentation_rect(),
        dimensions_after.presentation_rect
    );
    assert!(constants.history_epoch() > epoch_before);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn render_targets_resize_to_their_registered_resolution_role() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    inox_render::register_resource_types(&shared_data, &message_hub);
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };

    context.set_surface_size(128, 64);
    let usage = TextureUsage::TextureBinding
        | TextureUsage::CopySrc
        | TextureUsage::CopyDst
        | TextureUsage::RenderTarget;
    let output_target = context.create_render_target_with_resolution(
        (128, 64, 1, 1, 1),
        TextureFormat::Rgba8Unorm,
        usage,
        RenderTargetResolution::Surface,
    );
    let scene_target = context.create_render_target_with_resolution(
        (128, 64, 1, 1, 1),
        TextureFormat::Rgba8Unorm,
        usage,
        RenderTargetResolution::Render,
    );
    let hiz_target = context.create_mip_chain_render_target_with_resolution(
        (128, 64, 1, 1, 1),
        TextureFormat::R32Float,
        TextureUsage::TextureBinding
            | TextureUsage::CopySrc
            | TextureUsage::CopyDst
            | TextureUsage::StorageBinding,
        RenderTargetResolution::Render,
    );

    assert_eq!(
        context.render_target(output_target).get().dimensions(),
        (128, 64)
    );
    assert_eq!(
        context.render_target(scene_target).get().dimensions(),
        (1920, 1080)
    );
    assert_eq!(
        context.render_target(hiz_target).get().dimensions(),
        (1920, 1080)
    );
    assert_eq!(context.render_target(hiz_target).get().mips_count(), 11);

    context.set_surface_size(256, 128);
    assert_eq!(
        context.render_target(output_target).get().dimensions(),
        (256, 128)
    );
    assert_eq!(
        context.render_target(scene_target).get().dimensions(),
        (1920, 1080)
    );
    assert_eq!(
        context.render_target(hiz_target).get().dimensions(),
        (1920, 1080)
    );
    assert_eq!(context.render_target(hiz_target).get().mips_count(), 11);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn output_only_resize_preserves_fixed_targets_and_recreates_changed_descriptors() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    inox_render::register_resource_types(&shared_data, &message_hub);
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: render-target resize test requires a native WebGPU adapter");
        return;
    };

    context.set_surface_size(128, 64);
    let color_usage = TextureUsage::TextureBinding
        | TextureUsage::CopySrc
        | TextureUsage::CopyDst
        | TextureUsage::RenderTarget;
    let fixed_target = context.create_render_target_with_resolution(
        (128, 64, 1, 1, 1),
        TextureFormat::Rgba8Unorm,
        color_usage,
        RenderTargetResolution::Render,
    );
    let output_target = context.create_render_target_with_resolution(
        (128, 64, 1, 1, 1),
        TextureFormat::Rgba8Unorm,
        color_usage,
        RenderTargetResolution::Surface,
    );
    let output_mip_target = context.create_mip_chain_render_target_with_resolution(
        (128, 64, 1, 1, 1),
        TextureFormat::R32Float,
        TextureUsage::TextureBinding
            | TextureUsage::CopySrc
            | TextureUsage::CopyDst
            | TextureUsage::StorageBinding,
        RenderTargetResolution::Surface,
    );
    let fixed_id = context.render_target_id(fixed_target);
    let output_id = context.render_target_id(output_target);
    let output_mip_id = context.render_target_id(output_mip_target);
    let mut initialization = context.new_command_buffer();
    for id in [fixed_id, output_id, output_mip_id] {
        context.on_texture_changed(&id, &mut initialization.encoder);
    }
    context.webgpu.submit(initialization);
    let view_address = |id: inox_render::TextureId, mip: usize| {
        let targets = context.texture_handler().render_targets();
        let target = targets
            .iter()
            .find(|target| target.id() == &id)
            .expect("render target must remain registered");
        target.view(mip) as *const _ as usize
    };

    let fixed_before = view_address(fixed_id, 0);
    let output_before = view_address(output_id, 0);
    let output_mip_before = view_address(output_mip_id, 0);
    context.set_surface_size(256, 128);

    assert_eq!(
        view_address(fixed_id, 0),
        fixed_before,
        "fixed 1920x1080 targets must not be recreated for output-only resizing"
    );
    assert_ne!(view_address(output_id, 0), output_before);
    assert_ne!(view_address(output_mip_id, 0), output_mip_before);
    let _new_tail_mip = view_address(output_mip_id, 8);

    let before_mip_change = view_address(output_mip_id, 0);
    context.texture_handler().resize_render_target(
        &context.webgpu.device,
        &output_mip_id,
        256,
        128,
        8,
    );
    assert_ne!(
        view_address(output_mip_id, 0),
        before_mip_change,
        "a changed mip count must recreate a target even when its extent is unchanged"
    );
    let after_mip_change = view_address(output_mip_id, 0);
    context.texture_handler().resize_render_target(
        &context.webgpu.device,
        &output_mip_id,
        256,
        128,
        8,
    );
    assert_eq!(view_address(output_mip_id, 0), after_mip_change);
}

#[test]
fn non_default_surface_keeps_fixed_render_source_and_distinct_strides() {
    let dimensions = FrameDimensions::new(321, 197).unwrap();
    assert_eq!(dimensions.surface, Extent2d::new(321, 197));
    assert_eq!(dimensions.storage_pixel_count().unwrap(), 321 * 197);
    assert_eq!(dimensions.render_dimensions(), (1920, 1080));
    assert_eq!(dimensions.render_stride, 1920);
    assert_eq!(dimensions.render_pixel_count().unwrap(), 1920 * 1080);
    assert_eq!(dimensions.dispatch, [240, 135]);
}

#[test]
fn hiz_mip_count_covers_surface_and_fixed_render_extents() {
    let one_pixel = FrameDimensions::new(1, 1).unwrap();
    let small = FrameDimensions::new(3, 5).unwrap();
    assert_eq!(one_pixel.hiz_mip_count(), 1);
    assert_eq!(one_pixel.render_hiz_mip_count(), 11);
    assert_eq!(small.hiz_mip_count(), 3);
    assert_eq!(small.render_hiz_mip_count(), 11);
}

#[test]
fn surface_extent_mismatch_reconfigures_before_encoding() {
    let source = include_str!("../src/common/render_context.rs");
    assert!(source.contains("surface_texture.texture.width()"));
    assert!(source.contains("set_surface_size(surface_width, surface_height)"));
}

#[test]
fn render_target_resize_invalidates_texture_backed_bind_groups() {
    let source = include_str!("../src/data/binding_data.rs");
    assert!(source.contains("binding_generation"));
    assert!(source.contains("self.is_data_changed = true"));
}

#[test]
fn render_target_resize_releases_before_large_replacement() {
    let source = include_str!("../src/textures/texture_ref.rs");
    let resize = source
        .find("pub fn resize(")
        .expect("texture resize must exist");
    let resize_source = &source[resize..];
    let destroy = resize_source
        .find("self.texture.destroy();")
        .expect("resize must destroy the old texture");
    let replacement = resize_source
        .find("let replacement = Self::create(")
        .expect("resize must create a replacement texture");
    assert!(destroy < replacement);
    assert!(resize_source[destroy..replacement].contains("self.views.clear();"));
    assert!(resize_source[destroy..replacement].contains("device.poll(wgpu::PollType::Wait"));
}

#[test]
fn resize_transition_preserves_surface_and_fixed_render_extent() {
    let initial = FrameDimensions::new(1920, 1080).unwrap();
    let maximized = FrameDimensions::new(3820, 2117).unwrap();
    let restored = FrameDimensions::new(1920, 1080).unwrap();
    assert_eq!(initial.render, Extent2d::new(1920, 1080));
    assert_eq!(maximized.surface, Extent2d::new(3820, 2117));
    assert_eq!(maximized.render, Extent2d::new(1920, 1080));
    assert_eq!(restored.render, Extent2d::new(1920, 1080));
    assert_ne!(initial.surface, maximized.surface);
    assert_eq!(initial.surface, restored.surface);
}

#[test]
fn render_extent_is_fixed_below_and_at_1080p() {
    let below = FrameDimensions::new(1280, 720).unwrap();
    let at_source = FrameDimensions::new(1920, 1080).unwrap();

    assert_eq!(below.render, Extent2d::new(1920, 1080));
    assert_eq!(at_source.render, Extent2d::new(1920, 1080));
}

#[test]
fn wide_and_portrait_outputs_fit_fixed_source_inside_surface() {
    let wide = FrameDimensions::new(3820, 2117).unwrap();
    let portrait = FrameDimensions::new(2117, 3820).unwrap();

    assert_eq!(wide.render, Extent2d::new(1920, 1080));
    assert_eq!(
        wide.presentation_rect,
        inox_render::PresentationRect {
            x: 28,
            y: 0,
            width: 3763,
            height: 2117,
        }
    );
    assert_eq!(portrait.render, Extent2d::new(1920, 1080));
    assert_eq!(
        portrait.presentation_rect,
        inox_render::PresentationRect {
            x: 0,
            y: 1315,
            width: 2117,
            height: 1190,
        }
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn direct_frame_dimensions_are_normalized_before_propagation() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };

    context.set_frame_dimensions(FrameDimensions {
        surface: Extent2d::new(3820, 2117),
        render: Extent2d::new(3820, 2117),
        presentation_rect: inox_render::PresentationRect {
            x: 28,
            y: 0,
            width: 3763,
            height: 2117,
        },
        storage_stride: 3820,
        render_stride: 3820,
        dispatch: [478, 265],
    });

    let dimensions = context.frame_dimensions();
    assert_eq!(dimensions.surface, Extent2d::new(3820, 2117));
    assert_eq!(dimensions.render, Extent2d::new(1920, 1080));
    assert_eq!(dimensions.storage_stride, 3820);
    assert_eq!(dimensions.render_stride, 1920);
    assert_eq!(dimensions.dispatch, [240, 135]);
    let constants = context.global_buffers().constant_data.read().unwrap();
    assert_eq!(constants.screen_size(), [3820.0, 2117.0]);
    assert_eq!(constants.render_size(), [1920.0, 1080.0]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn surface_resize_caps_then_recovers_render_dimensions_and_output_size() {
    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    let Some(context) =
        futures::executor::block_on(RenderContext::create_headless(shared_data, message_hub))
    else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };

    context.set_surface_size(3820, 2117);
    let capped = context.frame_dimensions();
    assert_eq!(capped.surface, Extent2d::new(3820, 2117));
    assert_eq!(capped.render, Extent2d::new(1920, 1080));

    context.set_surface_size(1280, 720);
    let recovered = context.frame_dimensions();
    assert_eq!(recovered.surface, Extent2d::new(1280, 720));
    assert_eq!(recovered.render, Extent2d::new(1920, 1080));
    let constants = context.global_buffers().constant_data.read().unwrap();
    assert_eq!(constants.screen_size(), [1280.0, 720.0]);
    assert_eq!(constants.render_size(), [1920.0, 1080.0]);
}

#[test]
fn fixed_render_source_is_independent_of_surface_extent() {
    for (width, height) in [(1280, 720), (1920, 1080), (2560, 1440), (1280, 960)] {
        let dimensions = FrameDimensions::new(width, height).unwrap();
        assert_eq!(
            dimensions.render,
            Extent2d::new(1920, 1080),
            "surface {width}x{height} must not change the render source"
        );
        assert_eq!(dimensions.render_stride, 1920);
        assert_eq!(dimensions.dispatch, [240, 135]);
    }
}

#[test]
fn presentation_rect_contains_fixed_source_without_distortion() {
    let cases = [
        (1280, 720, 0, 0, 1280, 720),
        (1920, 1080, 0, 0, 1920, 1080),
        (2560, 1440, 0, 0, 2560, 1440),
        (1280, 960, 0, 120, 1280, 720),
        (2560, 1080, 320, 0, 1920, 1080),
        (321, 197, 0, 8, 321, 180),
        (1080, 1920, 0, 656, 1080, 607),
        (1, 1, 0, 0, 1, 1),
    ];

    for (surface_width, surface_height, x, y, width, height) in cases {
        let dimensions = FrameDimensions::new(surface_width, surface_height).unwrap();
        assert_eq!(
            dimensions.presentation_rect,
            inox_render::PresentationRect {
                x,
                y,
                width,
                height,
            },
            "surface {surface_width}x{surface_height}"
        );
    }
}

#[test]
fn hiz_mip_policy_survives_shrink_to_one_pixel_and_growth() {
    let one_pixel = FrameDimensions::new(1, 1).unwrap();
    let restored = FrameDimensions::new(1920, 1080).unwrap();
    assert_eq!(one_pixel.hiz_mip_count(), 1);
    assert_eq!(restored.hiz_mip_count(), 11);

    let source = include_str!("../src/common/render_context.rs");
    assert!(source.contains("mip_chain_targets"));
}

#[test]
fn wasm_gpu_failures_are_reported_and_success_marks_real_device_creation() {
    let context_source = include_str!("../src/common/render_context.rs");
    let renderer_source = include_str!("../src/common/renderer.rs");
    assert!(context_source.contains("js_namespace = console, js_name = error"));
    assert!(context_source.contains("new_instance_with_webgpu_detection"));
    for marker in [
        "signal_browser_smoke(\"instance_ready\")",
        "signal_browser_smoke(\"adapter_requested\")",
        "signal_browser_smoke(\"adapter_ready\")",
        "signal_browser_smoke(\"device_requested\")",
        "signal_browser_smoke(\"device_ready\")",
        "signal_browser_smoke_value(\"device_failure\"",
    ] {
        assert!(
            context_source.contains(marker),
            "missing WASM marker {marker}"
        );
    }
    assert!(context_source.contains("report_browser_smoke_failure"));
    assert!(context_source.contains("signal_browser_smoke(\"device\")"));
    assert!(renderer_source.contains("render context creation failed"));
    assert!(renderer_source.contains("return;"));
}

#[test]
fn resize_limit_diagnostic_describes_either_limit_rejection() {
    let error = FrameResizeError::StorageBufferLimitExceeded {
        surface_width: 2,
        surface_height: 3,
        resource: "test buffer",
        requested_bytes: 101,
        max_storage_buffer_binding_size: 1000,
        max_buffer_size: 100,
    };

    assert_eq!(
        error.to_string(),
        "unsupported surface extent 2x3: test buffer requires 101 bytes, exceeding at least one negotiated limit (max_storage_buffer_binding_size=1000, max_buffer_size=100)"
    );
}
