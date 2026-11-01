use crate::common::{
    global_buffers::{EmissiveSampleCache, EmissiveSampleCacheIdentity},
    render_context::{
        decode_surface_pixel, select_present_mode, surface_readback_due, surface_usage_for_readback,
    },
};
use inox_math::Vector3;

use crate::{
    GPUInstance, GPULight, GPUMaterial, GPUMesh, GPUMeshlet, GPUTransform, GPUVertexIndices,
    GPUVertexPosition, GlobalBuffers, RenderContext, SceneTableKind, INSTANCE_DATA_ID,
    PACKED_LIGHT_ALIAS_CAPACITY,
};

#[test]
fn vsync_prefers_auto_vsync_when_supported() {
    let supported = [
        wgpu::PresentMode::Immediate,
        wgpu::PresentMode::AutoVsync,
        wgpu::PresentMode::Fifo,
    ];

    assert_eq!(
        select_present_mode(&supported, true),
        wgpu::PresentMode::AutoVsync
    );
}

#[test]
fn vsync_falls_back_to_fifo_when_auto_vsync_is_unavailable() {
    let supported = [wgpu::PresentMode::Immediate, wgpu::PresentMode::Fifo];

    assert_eq!(
        select_present_mode(&supported, true),
        wgpu::PresentMode::Fifo
    );
}

#[test]
fn vsync_falls_back_to_first_mode_when_auto_vsync_and_fifo_are_unavailable() {
    let supported = [wgpu::PresentMode::AutoNoVsync, wgpu::PresentMode::Immediate];

    assert_eq!(
        select_present_mode(&supported, true),
        wgpu::PresentMode::AutoNoVsync
    );
}

#[test]
fn no_vsync_prefers_immediate_when_supported() {
    let supported = [
        wgpu::PresentMode::AutoNoVsync,
        wgpu::PresentMode::Immediate,
        wgpu::PresentMode::Fifo,
    ];

    assert_eq!(
        select_present_mode(&supported, false),
        wgpu::PresentMode::Immediate
    );
}

#[test]
fn no_vsync_falls_back_to_auto_no_vsync_when_immediate_is_unavailable() {
    let supported = [wgpu::PresentMode::Fifo, wgpu::PresentMode::AutoNoVsync];

    assert_eq!(
        select_present_mode(&supported, false),
        wgpu::PresentMode::AutoNoVsync
    );
}

#[test]
fn no_vsync_falls_back_to_first_mode_when_fast_modes_are_unavailable() {
    let supported = [wgpu::PresentMode::Fifo, wgpu::PresentMode::Mailbox];

    assert_eq!(
        select_present_mode(&supported, false),
        wgpu::PresentMode::Fifo
    );
}

#[test]
fn empty_present_mode_list_falls_back_to_fifo() {
    assert_eq!(select_present_mode(&[], false), wgpu::PresentMode::Fifo);
    assert_eq!(select_present_mode(&[], true), wgpu::PresentMode::Fifo);
}

fn emissive_sample_cache_identity() -> EmissiveSampleCacheIdentity {
    EmissiveSampleCacheIdentity {
        source_instance: 2,
        mesh_id: 7,
        meshlet_id: 11,
    }
}

#[test]
fn surface_readback_usage_requires_opt_in_and_copy_src_capability() {
    use wgpu::TextureUsages;

    let diagnostic_usage = surface_usage_for_readback(
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        true,
    );
    assert!(diagnostic_usage.contains(TextureUsages::COPY_SRC));

    let unsupported_usage = surface_usage_for_readback(TextureUsages::RENDER_ATTACHMENT, true);
    assert_eq!(unsupported_usage, TextureUsages::RENDER_ATTACHMENT);

    let default_usage = surface_usage_for_readback(
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        false,
    );
    assert_eq!(default_usage, TextureUsages::RENDER_ATTACHMENT);
}

#[test]
fn surface_readback_waits_for_sample_target_and_current_blit_output() {
    let completed_target = Some(3);
    let frame_serial = 277;

    assert!(!surface_readback_due(
        completed_target,
        frame_serial,
        false,
        Some((3, 0, frame_serial)),
    ));
    assert!(!surface_readback_due(
        completed_target,
        frame_serial,
        true,
        Some((3, 0, frame_serial - 1)),
    ));
    assert!(!surface_readback_due(
        completed_target,
        frame_serial,
        true,
        Some((2, 0, frame_serial)),
    ));
    assert!(surface_readback_due(
        completed_target,
        frame_serial,
        true,
        Some((3, 0, frame_serial)),
    ));
}

#[test]
fn surface_pixel_decoder_handles_rgba_and_bgra_srgb_and_linear_formats() {
    let rgba_bytes = [10, 20, 30, 255];
    let bgra_bytes = [30, 20, 10, 255];

    for format in [
        wgpu::TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ] {
        assert_eq!(decode_surface_pixel(format, rgba_bytes), Some([10, 20, 30]));
    }
    for format in [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb,
    ] {
        assert_eq!(decode_surface_pixel(format, bgra_bytes), Some([10, 20, 30]));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn present_without_acquired_surface_reports_not_presented() {
    let context = inox_core::Context::default();
    let Some(render_context) = futures::executor::block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    )) else {
        eprintln!("SKIPPED: presentation regression requires a native WebGPU adapter");
        return;
    };

    assert!(
        !render_context.present(),
        "a headless context has no acquired surface texture to present"
    );
}

#[test]
fn emissive_sample_cache_hits_for_unchanged_geometry_and_transform() {
    let mut cache = EmissiveSampleCache::default();
    let mut builds = 0;
    let signature = [0; 16];
    let build_samples = || {
        builds += 1;
        vec![Vector3::new(1.0, 2.0, 3.0)]
    };

    let first = cache.get_or_build(
        emissive_sample_cache_identity(),
        signature,
        1,
        build_samples,
    );
    let repeated = cache.get_or_build(emissive_sample_cache_identity(), signature, 1, || {
        builds += 1;
        vec![Vector3::new(9.0, 9.0, 9.0)]
    });

    assert_eq!(first, [Vector3::new(1.0, 2.0, 3.0)]);
    assert_eq!(repeated, first);
    assert_eq!(
        builds, 1,
        "an unchanged sample key must not rebuild triangles"
    );
}

#[test]
fn emissive_sample_cache_rebuilds_world_positions_after_transform_change() {
    let mut cache = EmissiveSampleCache::default();
    let mut builds = 0;
    let mut moved_signature = [0; 16];
    moved_signature[4] = 1.0f32.to_bits();

    let original = cache.get_or_build(emissive_sample_cache_identity(), [0; 16], 1, || {
        builds += 1;
        vec![Vector3::new(1.0, 2.0, 3.0)]
    });
    let moved = cache.get_or_build(emissive_sample_cache_identity(), moved_signature, 1, || {
        builds += 1;
        vec![Vector3::new(2.0, 2.0, 3.0)]
    });

    assert_eq!(original, [Vector3::new(1.0, 2.0, 3.0)]);
    assert_eq!(moved, [Vector3::new(2.0, 2.0, 3.0)]);
    assert_eq!(
        builds, 2,
        "a changed transform signature must rebuild samples"
    );
}

#[test]
fn emissive_sample_cache_invalidates_after_mesh_geometry_change() {
    let mut cache = EmissiveSampleCache::default();
    let mut builds = 0;
    let identity = emissive_sample_cache_identity();
    let signature = [0; 16];
    let before_replacement = cache.get_or_build(identity, signature, 1, || {
        builds += 1;
        vec![Vector3::new(builds as f32, 0.0, 0.0)]
    });
    cache.invalidate_geometry();
    let after_replacement = cache.get_or_build(identity, signature, 1, || {
        builds += 1;
        vec![Vector3::new(builds as f32, 0.0, 0.0)]
    });

    assert_eq!(before_replacement, [Vector3::new(1.0, 0.0, 0.0)]);
    assert_eq!(after_replacement, [Vector3::new(2.0, 0.0, 0.0)]);
    assert_eq!(
        builds, 2,
        "mesh geometry changes must invalidate sampled positions"
    );
}

#[test]
fn emissive_sample_cache_rebuilds_when_allocated_sample_count_changes() {
    let mut cache = EmissiveSampleCache::default();
    let mut builds = 0;
    let identity = emissive_sample_cache_identity();
    let signature = [0; 16];
    let one_sample = cache.get_or_build(identity, signature, 1, || {
        builds += 1;
        vec![Vector3::new(1.0, 0.0, 0.0)]
    });
    let four_samples = cache.get_or_build(identity, signature, 4, || {
        builds += 1;
        vec![
            Vector3::new(1.0, 0.0, 0.0),
            Vector3::new(2.0, 0.0, 0.0),
            Vector3::new(3.0, 0.0, 0.0),
            Vector3::new(4.0, 0.0, 0.0),
        ]
    });

    assert_eq!(one_sample.len(), 1);
    assert_eq!(four_samples.len(), 4);
    assert_eq!(builds, 2, "the allocated count is part of the cache key");
}

#[test]
fn packed_scene_keeps_cache_for_emitter_without_capacity() {
    let buffers = GlobalBuffers::default();
    buffers.buffer::<GPUMaterial>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMaterial {
            emissive_color: [2.0, 1.0, 0.5],
            emissive_strength: 3.0,
            ..Default::default()
        },
    );
    buffers.buffer::<GPUMesh>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMesh {
            vertices_position_offset: 0,
            material_index: 0,
            ..Default::default()
        },
    );
    buffers.buffer::<GPUMeshlet>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMeshlet {
            indices_offset: 0,
            indices_count: 3,
            bounding_sphere: [0.5, 0.5, 0.0, 1.0],
            ..Default::default()
        },
    );
    buffers
        .buffer::<GPUVertexIndices>()
        .write()
        .unwrap()
        .allocate(
            &inox_uid::generate_random_uid(),
            &[
                GPUVertexIndices(0),
                GPUVertexIndices(1),
                GPUVertexIndices(2),
            ],
        );
    buffers
        .buffer::<GPUVertexPosition>()
        .write()
        .unwrap()
        .allocate(
            &inox_uid::generate_random_uid(),
            &[
                GPUVertexPosition(0),
                GPUVertexPosition(1023 << 20),
                GPUVertexPosition(1023 << 10),
            ],
        );
    buffers
        .vector_with_id::<GPUInstance>(INSTANCE_DATA_ID)
        .write()
        .unwrap()
        .extend([
            GPUInstance {
                transform_id: 0,
                mesh_id: 0,
                meshlet_id: 0,
                command_id: 0,
            },
            GPUInstance {
                transform_id: 1,
                mesh_id: 0,
                meshlet_id: 0,
                command_id: 1,
            },
        ]);
    buffers.vector::<GPUTransform>().write().unwrap().extend([
        GPUTransform {
            orientation: [0.0, 0.0, 0.0, 1.0],
            position_scale_x: [0.0, 0.0, 0.0, 1.0],
            bb_min_scale_y: [0.0, 0.0, 0.0, 1.0],
            bb_max_scale_z: [1.0, 1.0, 0.0, 1.0],
        },
        GPUTransform {
            orientation: [0.0, 0.0, 0.0, 1.0],
            position_scale_x: [2.0, -1.0, 3.0, 1.0],
            bb_min_scale_y: [0.0, 0.0, 0.0, 1.0],
            bb_max_scale_z: [1.0, 1.0, 0.0, 1.0],
        },
    ]);
    let direct_lights = vec![GPULight::default(); PACKED_LIGHT_ALIAS_CAPACITY - 1];
    buffers
        .buffer::<GPULight>()
        .write()
        .unwrap()
        .allocate(&inox_uid::generate_random_uid(), &direct_lights);

    let first_pack = buffers.packed_scene_data();
    assert_eq!(
        first_pack.range(SceneTableKind::Lights).count_words as usize / 16,
        PACKED_LIGHT_ALIAS_CAPACITY
    );
    let builds_after_first_pack = buffers.emissive_sample_build_count();
    assert_eq!(builds_after_first_pack, 2, "both emitters are sampled once");

    let second_pack = buffers.packed_scene_data();
    assert_eq!(
        second_pack.range(SceneTableKind::Lights).count_words as usize / 16,
        PACKED_LIGHT_ALIAS_CAPACITY
    );
    assert_eq!(
        buffers.emissive_sample_build_count(),
        builds_after_first_pack,
        "an active emitter without an assigned light slot must reuse its cached sample"
    );
}
