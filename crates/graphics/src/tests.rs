use std::{path::PathBuf, sync::Arc};

use inox_core::Context;
use inox_render::{FrameDimensions, Pass, RenderContext};
use inox_uid::generate_random_uid;

use crate::{
    passes::{
        blit::source_index_for_published_target,
        compute_wavefront_upscale::ComputeWavefrontUpscalePass,
        pathtracing_common::{
            accumulation_records_as_rgba, cornell_final_target_pixel_diagnostic,
            cornell_packed_scene_snapshot_bytes, cornell_surface_masks, diagnose_cornell_image,
            diagnose_cornell_image_with_masks, indirect_transport_diagnostics_by_material_id,
            packed_material_base_color, packed_material_mask_data,
            packed_scene_instance_material_mappings, progressive_history_as_rgba,
            progressive_history_material_radiance_by_id, progressive_sample_progress,
            CornellPackedMaterial, PackedSceneInstanceMaterialMapping,
        },
    },
    AccumulationRecord, WavefrontSurfaceRecord, WAVEFRONT_SURFACE_RECORDS_ID,
    WAVEFRONT_SURFACE_RECORD_VALID, WAVEFRONT_UPSCALED_ACCUMULATOR_ID,
};
use inox_render::{GPUInstance, GPUMaterial, PackedSceneBuilder, SceneTableKind};

#[test]
fn cornell_packed_scene_snapshot_preserves_tlas_root_and_word_order() {
    let bytes = cornell_packed_scene_snapshot_bytes(8, &[0x1122_3344, 0xaabb_ccdd]);

    assert_eq!(
        bytes,
        [8, 0, 0, 0, 0x44, 0x33, 0x22, 0x11, 0xdd, 0xcc, 0xbb, 0xaa,],
    );
}

#[test]
fn reduced_storage_surface_record_matches_the_wgsl_word_layout() {
    assert_eq!(std::mem::size_of::<WavefrontSurfaceRecord>() / 4, 8);
    assert_eq!(WAVEFRONT_SURFACE_RECORD_VALID, 1);
    assert_ne!(WAVEFRONT_SURFACE_RECORDS_ID, inox_uid::Uid::default());
}

struct WorkingDirectoryGuard(PathBuf);

impl WorkingDirectoryGuard {
    fn enter(path: PathBuf) -> Self {
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(path).unwrap();
        Self(previous)
    }
}

impl Drop for WorkingDirectoryGuard {
    fn drop(&mut self) {
        std::env::set_current_dir(&self.0).unwrap();
    }
}

#[test]
fn blit_selects_the_source_published_by_finalize() {
    let sources = [generate_random_uid(), generate_random_uid()];

    assert_eq!(
        source_index_for_published_target(&sources, Some(sources[0])),
        Some(0)
    );
    assert_eq!(
        source_index_for_published_target(&sources, Some(sources[1])),
        Some(1)
    );
    assert_eq!(source_index_for_published_target(&sources, None), None);
    assert_eq!(
        source_index_for_published_target(&sources, Some(generate_random_uid())),
        None
    );
}

#[test]
fn upscale_resize_marks_output_buffer_dirty_only_when_pixel_count_changes() {
    let _working_directory =
        WorkingDirectoryGuard::enter(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let context = Arc::new(Context::default());
    inox_render::register_resource_types(context.shared_data(), context.message_hub());
    let Some(render_context) = futures::executor::block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    )) else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };
    let render_context = Arc::new(render_context);
    let mut pass = ComputeWavefrontUpscalePass::create(&context, &render_context);
    let binding_buffers = render_context.binding_data_buffer();
    let destination = render_context
        .global_buffers()
        .vector_with_id::<AccumulationRecord>(WAVEFRONT_UPSCALED_ACCUMULATOR_ID);
    let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
    assert!(binding_buffers.bind_buffer(
        Some("Upscaled Accumulator"),
        &mut *destination.write().unwrap(),
        None,
        usage,
        &render_context,
    ));
    binding_buffers.clear_buffers_changed();

    let resized = FrameDimensions::new(1916, 1125).unwrap();
    pass.set_dimensions(resized);
    assert!(binding_buffers.bind_buffer(
        Some("Upscaled Accumulator"),
        &mut *destination.write().unwrap(),
        None,
        usage,
        &render_context,
    ));

    binding_buffers.clear_buffers_changed();
    pass.set_dimensions(resized);
    assert!(!binding_buffers.bind_buffer(
        Some("Upscaled Accumulator"),
        &mut *destination.write().unwrap(),
        None,
        usage,
        &render_context,
    ));
}

#[test]
fn accumulator_color_diagnostic_reuses_spatial_gate_and_ignores_stale_indirect() {
    let frame_serial = 17;
    let history_epoch = 4;
    let records = [
        AccumulationRecord {
            radiance_and_weight: [1.5, 0.05, 0.02, 1.0],
            history_length: frame_serial,
            flags: history_epoch,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [0.2, 0.2, 0.2, 1.0],
            history_length: frame_serial,
            flags: history_epoch,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [0.02, 1.2, 0.05, 1.0],
            history_length: frame_serial,
            flags: history_epoch,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [1.5, 0.05, 0.02, 1.0],
            history_length: frame_serial - 1,
            flags: history_epoch,
            ..Default::default()
        },
    ];

    let rgba = accumulation_records_as_rgba(&records, Some((frame_serial, history_epoch)));

    assert_eq!(rgba.len(), records.len() * 4);
    assert_eq!(&rgba[12..15], &[0.0, 0.0, 0.0]);
    let diagnostic = diagnose_cornell_image(4, 1, &rgba);
    assert!(diagnostic.red_green_separation);
    assert!(diagnostic.red_wall_score > 0.02);
    assert!(diagnostic.green_wall_score > 0.02);
}

#[test]
fn packed_scene_material_lookup_returns_base_color_for_visible_materials() {
    let materials = [
        GPUMaterial {
            base_color: [0.63, 0.065, 0.05, 1.0],
            ..Default::default()
        },
        GPUMaterial {
            base_color: [0.14, 0.45, 0.091, 1.0],
            emissive_color: [0.25, 0.5, 1.0],
            emissive_strength: 2.0,
            ..Default::default()
        },
    ];
    let mut builder = PackedSceneBuilder::new();
    builder.append_typed(
        SceneTableKind::Materials,
        &materials,
        std::mem::size_of::<GPUMaterial>() / 4,
    );
    let scene = builder.finish();

    assert_eq!(
        packed_material_base_color(scene.words(), 0),
        Some([0.63, 0.065, 0.05])
    );
    assert_eq!(
        packed_material_base_color(scene.words(), 1),
        Some([0.14, 0.45, 0.091])
    );
    assert_eq!(
        packed_material_mask_data(scene.words(), 1),
        Some(CornellPackedMaterial {
            base_color: [0.14, 0.45, 0.091],
            emissive_color: [0.25, 0.5, 1.0],
            emissive_strength: 2.0,
        })
    );
    assert_eq!(packed_material_base_color(scene.words(), 2), None);
    assert_eq!(packed_material_mask_data(scene.words(), 2), None);
    assert_eq!(packed_material_base_color(&[], 0), None);
}

#[test]
fn packed_scene_instance_material_mapping_follows_gpu_instance_records() {
    let instances = [
        GPUInstance {
            transform_id: 4,
            mesh_id: 2,
            meshlet_id: 11,
            command_id: 17,
        },
        GPUInstance {
            transform_id: 5,
            mesh_id: 1,
            meshlet_id: 13,
            command_id: 19,
        },
    ];
    let mut builder = PackedSceneBuilder::new();
    builder.append_typed(SceneTableKind::Instances, &instances, 4);
    builder.append_words(SceneTableKind::Transforms, &[0; 6 * 16], 16);
    let mut meshes = vec![0; 3 * 16];
    meshes[2 * 16 + 3] = 5;
    meshes[16 + 3] = 7;
    builder.append_words(SceneTableKind::Meshes, &meshes, 16);
    builder.append_words(SceneTableKind::Materials, &[0; 8 * 48], 48);
    let scene = builder.finish();

    let instances_range = scene.range(SceneTableKind::Instances);
    assert_eq!(
        &scene.words()[instances_range.offset_words as usize
            ..(instances_range.offset_words + instances_range.count_words) as usize],
        &[4, 2, 11, 17, 5, 1, 13, 19],
        "the packed instance table must preserve the shader's four-word record order"
    );
    assert_eq!(
        packed_scene_instance_material_mappings(scene.words()),
        Some(vec![
            PackedSceneInstanceMaterialMapping {
                instance_id: 0,
                transform_id: 4,
                mesh_id: 2,
                material_id: 5,
            },
            PackedSceneInstanceMaterialMapping {
                instance_id: 1,
                transform_id: 5,
                mesh_id: 1,
                material_id: 7,
            },
        ])
    );
}

#[test]
fn indirect_transport_diagnostics_group_the_latest_sample_by_surface_material() {
    let materials = [
        [7.0, 1.0, 0.0, 0.0],
        [7.0, 1.0, 0.0, 0.0],
        [6.0, 1.0, 0.0, 0.0],
        [5.0, 0.0, 0.0, 0.0],
        [8.0, 1.0, 0.0, 0.0],
    ];
    let records = [
        AccumulationRecord {
            radiance_and_weight: [1.0, 0.0, 0.0, 1.0],
            first_and_second_moment: [1.0, 0.3],
            history_length: 41,
            flags: 9,
        },
        AccumulationRecord {
            radiance_and_weight: [0.0, 1.0, 0.0, 1.0],
            first_and_second_moment: [1.0, 0.5],
            history_length: 41,
            flags: 9,
        },
        AccumulationRecord {
            radiance_and_weight: [0.0, 0.0, 10.0, 1.0],
            first_and_second_moment: [10.0, 10.0],
            history_length: 40,
            flags: 9,
        },
        AccumulationRecord {
            radiance_and_weight: [100.0, 0.0, 0.0, 1.0],
            first_and_second_moment: [100.0, 100.0],
            history_length: 41,
            flags: 9,
        },
        AccumulationRecord {
            radiance_and_weight: [100.0, 0.0, 0.0, 1.0],
            first_and_second_moment: [100.0, 100.0],
            history_length: 41,
            flags: 8,
        },
    ];

    assert_eq!(
        indirect_transport_diagnostics_by_material_id(&materials, &records, 9),
        Some((41, vec![(7, 2, [0.5, 0.5, 0.0], [2.0, 0.8], 0.0)],)),
    );
}

#[test]
fn progressive_sample_progress_filters_old_epochs_and_counts_target_pixels() {
    let records = [
        AccumulationRecord {
            history_length: 2,
            flags: 7,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 8,
            flags: 7,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 256,
            flags: 6,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 12,
            flags: 7,
            ..Default::default()
        },
    ];

    let active_surface_mask = [true; 4];
    let progress = progressive_sample_progress(&records, &active_surface_mask, 7, 8);

    assert_eq!(progress.active_surface_pixels, 4);
    assert_eq!(progress.output_pixels, 4);
    assert_eq!(progress.min_spp, 0);
    assert_eq!(progress.max_spp, 12);
    assert!((progress.mean_spp - 22.0 / 4.0).abs() < 1.0e-5);
    assert_eq!(progress.target_spp_pixels, 2);
    assert!(!progress.target_reached());

    let completed_records = [
        AccumulationRecord {
            history_length: 8,
            flags: 7,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 12,
            flags: 7,
            ..Default::default()
        },
    ];
    let completed = progressive_sample_progress(&completed_records, &[true; 2], 7, 8);
    assert!(completed.target_reached());
}

#[test]
fn progressive_sample_progress_excludes_uncovered_background_pixels() {
    let records = [
        AccumulationRecord {
            history_length: 0,
            flags: 7,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 0,
            flags: 7,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 8,
            flags: 7,
            ..Default::default()
        },
        AccumulationRecord {
            history_length: 8,
            flags: 7,
            ..Default::default()
        },
    ];
    let active_surface_mask = [false, false, true, true];

    let progress = progressive_sample_progress(&records, &active_surface_mask, 7, 8);

    assert_eq!(progress.active_surface_pixels, 2);
    assert_eq!(progress.output_pixels, 4);
    assert_eq!(progress.min_spp, 8);
    assert_eq!(progress.max_spp, 8);
    assert_eq!(progress.mean_spp, 8.0);
    assert_eq!(progress.target_spp_pixels, 2);
    assert!(progress.target_reached());

    let stale_active_records = [
        records[0],
        records[1],
        records[2],
        AccumulationRecord {
            history_length: 256,
            flags: 6,
            ..Default::default()
        },
    ];
    let stale_active_progress =
        progressive_sample_progress(&stale_active_records, &active_surface_mask, 7, 8);

    assert_eq!(stale_active_progress.active_surface_pixels, 2);
    assert_eq!(stale_active_progress.min_spp, 0);
    assert_eq!(stale_active_progress.max_spp, 8);
    assert_eq!(stale_active_progress.mean_spp, 4.0);
    assert_eq!(stale_active_progress.target_spp_pixels, 1);
    assert!(!stale_active_progress.target_reached());

    let empty_surface_progress = progressive_sample_progress(&records, &[false; 4], 7, 8);
    assert_eq!(empty_surface_progress.active_surface_pixels, 0);
    assert!(!empty_surface_progress.target_reached());

    let mismatched_progress = progressive_sample_progress(&records, &[true; 3], 7, 8);
    assert_eq!(mismatched_progress.active_surface_pixels, 0);
    assert_eq!(mismatched_progress.output_pixels, records.len());
    assert!(!mismatched_progress.target_reached());
}

#[test]
fn progressive_sample_progress_does_not_reach_zero_spp_target_without_samples() {
    let records = [AccumulationRecord {
        history_length: 0,
        flags: 7,
        ..Default::default()
    }];

    let progress = progressive_sample_progress(&records, &[true], 7, 0);

    assert_eq!(progress.active_surface_pixels, 1);
    assert_eq!(progress.target_spp_pixels, 0);
    assert!(!progress.target_reached());
}

#[test]
fn progressive_history_color_diagnostic_ignores_stale_epochs() {
    let red = AccumulationRecord {
        radiance_and_weight: [1.5, 0.05, 0.02, 256.0],
        history_length: 256,
        flags: 7,
        ..Default::default()
    };
    let neutral = AccumulationRecord {
        radiance_and_weight: [0.2, 0.2, 0.2, 256.0],
        history_length: 256,
        flags: 7,
        ..Default::default()
    };
    let green = AccumulationRecord {
        radiance_and_weight: [0.02, 1.2, 0.05, 256.0],
        history_length: 256,
        flags: 7,
        ..Default::default()
    };
    let stale_red = AccumulationRecord { flags: 6, ..red };
    let records = [red, red, neutral, neutral, green, stale_red];

    let rgba = progressive_history_as_rgba(&records, 7);

    assert_eq!(&rgba[20..23], &[0.0, 0.0, 0.0]);
    let diagnostic = diagnose_cornell_image(6, 1, &rgba);
    assert_eq!(diagnostic.red_wall_band, 0);
    assert_eq!(diagnostic.green_wall_band, 2);
    assert!(diagnostic.red_green_separation);
}

#[test]
fn progressive_history_material_radiance_groups_visible_ids_and_filters_stale_pixels() {
    let materials = [
        [4.0, 0.0, 0.0, 0.0],
        [5.0, 0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0, 0.0],
        [5.0, 0.0, 0.0, 0.0],
        [5.0, 0.0, 0.0, 0.0],
        [6.5, 0.0, 0.0, 0.0],
    ];
    let history = [
        AccumulationRecord {
            radiance_and_weight: [2.0, 0.2, 0.1, 1.0],
            history_length: 1,
            flags: 9,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [0.1, 2.0, 0.3, 1.0],
            history_length: 1,
            flags: 9,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [4.0, 0.4, 0.3, 1.0],
            history_length: 3,
            flags: 9,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [20.0, 0.0, 0.0, 1.0],
            history_length: 7,
            flags: 8,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [10.0, 0.0, 0.0, 1.0],
            history_length: 0,
            flags: 9,
            ..Default::default()
        },
        AccumulationRecord {
            radiance_and_weight: [0.0, 0.0, 10.0, 1.0],
            history_length: 2,
            flags: 9,
            ..Default::default()
        },
    ];

    assert_eq!(
        progressive_history_material_radiance_by_id(&materials, &history, 9),
        Some(vec![(4, 2, [3.0, 0.3, 0.2]), (5, 1, [0.1, 2.0, 0.3])]),
    );
    assert_eq!(
        progressive_history_material_radiance_by_id(&materials, &history[..5], 9),
        None,
        "material and history rows must align"
    );
}

type CornellMaskFixture = (
    Vec<[f32; 4]>,
    Vec<[f32; 4]>,
    Vec<CornellPackedMaterial>,
    Vec<f32>,
);

fn cornell_mask_fixture() -> CornellMaskFixture {
    const PIXELS: usize = 100;
    const NORMAL_POSITIVE_Y: u32 = 0x3c00_0000;
    const NORMAL_NEGATIVE_X: u32 = 0x0000_bc00;
    const NORMAL_POSITIVE_X: u32 = 0x0000_3c00;
    const NORMAL_POSITIVE_Z: u32 = 0x0000_0000;
    const NORMAL_NEGATIVE_Y: u32 = 0xbc00_0000;

    let packed_materials = vec![
        CornellPackedMaterial {
            base_color: [0.63, 0.065, 0.05],
            emissive_color: [0.0; 3],
            emissive_strength: 0.0,
        },
        CornellPackedMaterial {
            base_color: [0.14, 0.45, 0.091],
            emissive_color: [0.0; 3],
            emissive_strength: 0.0,
        },
        CornellPackedMaterial {
            base_color: [0.725, 0.710, 0.680],
            emissive_color: [0.0; 3],
            emissive_strength: 0.0,
        },
        CornellPackedMaterial {
            base_color: [0.78; 3],
            emissive_color: [1.0; 3],
            emissive_strength: 8.0,
        },
    ];
    let mut world_records = Vec::with_capacity(PIXELS);
    let mut material_records = Vec::with_capacity(PIXELS);
    let mut pixels = Vec::with_capacity(PIXELS * 4);

    for pixel in 0..PIXELS {
        let (material_id, position, normal, color) = match pixel {
            0..6 => (
                0.0,
                [-2.0, (pixel % 5) as f32 * 0.1, 0.0],
                NORMAL_NEGATIVE_X,
                [1.8, 0.08, 0.05],
            ),
            6..12 => (
                1.0,
                [2.0, (pixel % 5) as f32 * 0.1, 0.0],
                NORMAL_POSITIVE_X,
                [0.06, 1.5, 0.08],
            ),
            12..18 => (
                2.0,
                [(pixel % 5) as f32 * 0.1, 2.0, (pixel % 7) as f32 * 0.1],
                NORMAL_POSITIVE_Y,
                [4.0, 4.0, 4.0],
            ),
            18..24 => (
                2.0,
                [(pixel % 5) as f32 * 0.1, 0.0, (pixel % 7) as f32 * 0.1],
                NORMAL_POSITIVE_Y,
                [0.3, 0.3, 0.3],
            ),
            24..30 => (
                2.0,
                [(pixel % 5) as f32 * 0.1, (pixel % 9) as f32 * 0.1, 1.0],
                NORMAL_POSITIVE_Z,
                [0.3, 0.3, 0.3],
            ),
            _ => (
                3.0,
                [(pixel % 5) as f32 * 0.1, 1.8, (pixel % 7) as f32 * 0.1],
                NORMAL_NEGATIVE_Y,
                [100.0, 100.0, 100.0],
            ),
        };
        world_records.push([
            position[0],
            position[1],
            position[2],
            f32::from_bits(normal),
        ]);
        material_records.push([material_id, 1.0, 1.0, 0.0]);
        pixels.extend_from_slice(&color);
        pixels.push(1.0);
    }

    (world_records, material_records, packed_materials, pixels)
}

fn shifted_cornell_mask_fixture(
    world_records: &[[f32; 4]],
    material_records: &[[f32; 4]],
    pixels: &[f32],
    shift: usize,
) -> (Vec<[f32; 4]>, Vec<[f32; 4]>, Vec<f32>) {
    let pixel_count = world_records.len();
    let mut shifted_world = vec![[0.0; 4]; pixel_count];
    let mut shifted_material = vec![[0.0; 4]; pixel_count];
    let mut shifted_pixels = vec![0.0; pixel_count * 4];
    for source in 0..pixel_count {
        let destination = (source + shift) % pixel_count;
        shifted_world[destination] = world_records[source];
        shifted_material[destination] = material_records[source];
        shifted_pixels[destination * 4..destination * 4 + 4]
            .copy_from_slice(&pixels[source * 4..source * 4 + 4]);
    }
    (shifted_world, shifted_material, shifted_pixels)
}

#[test]
fn cornell_surface_mask_diagnostics_follow_materials_not_screen_bands() {
    let (world, materials, packed, pixels) = cornell_mask_fixture();
    let masks = cornell_surface_masks(&world, &materials, &packed).expect("surface masks");
    let rect = inox_render::PresentationRect {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };
    let diagnostic = diagnose_cornell_image_with_masks(10, 10, &pixels, rect, &masks);

    assert!(
        diagnostic.passed(),
        "fixture diagnostic: {}",
        diagnostic.summary()
    );
    assert_eq!(diagnostic.active_surface_pixels, 100);
    assert_eq!(diagnostic.red_wall_pixels, 6);
    assert_eq!(diagnostic.green_wall_pixels, 6);
    assert_eq!(diagnostic.ceiling_pixels, 6);
    assert_eq!(diagnostic.non_emissive_active_pixels, 30);
    assert!(diagnostic.red_wall_score > 0.02);
    assert!(diagnostic.green_wall_score > 0.02);
    assert!(diagnostic.bright_ceiling);

    let reordered_packed = vec![packed[2], packed[1], packed[0], packed[3]];
    let mut reordered_materials = materials.clone();
    for record in &mut reordered_materials {
        record[0] = match record[0] as usize {
            0 => 2.0,
            1 => 1.0,
            2 => 0.0,
            3 => 3.0,
            _ => unreachable!(),
        };
    }
    let reordered_masks = cornell_surface_masks(&world, &reordered_materials, &reordered_packed)
        .expect("permuted table surface masks");
    let reordered = diagnose_cornell_image_with_masks(10, 10, &pixels, rect, &reordered_masks);
    assert_eq!(diagnostic.red_wall_pixels, reordered.red_wall_pixels);
    assert_eq!(diagnostic.green_wall_pixels, reordered.green_wall_pixels);
    assert_eq!(diagnostic.ceiling_pixels, reordered.ceiling_pixels);
    assert!((diagnostic.red_wall_score - reordered.red_wall_score).abs() < 1.0e-6);
    assert!((diagnostic.green_wall_score - reordered.green_wall_score).abs() < 1.0e-6);
    assert!((diagnostic.ceiling_luminance - reordered.ceiling_luminance).abs() < 1.0e-6);

    let (shifted_world, shifted_materials, shifted_pixels) =
        shifted_cornell_mask_fixture(&world, &materials, &pixels, 37);
    let shifted_masks = cornell_surface_masks(&shifted_world, &shifted_materials, &packed)
        .expect("shifted surface masks");
    let shifted = diagnose_cornell_image_with_masks(10, 10, &shifted_pixels, rect, &shifted_masks);
    assert_eq!(diagnostic.red_wall_pixels, shifted.red_wall_pixels);
    assert_eq!(diagnostic.green_wall_pixels, shifted.green_wall_pixels);
    assert_eq!(diagnostic.ceiling_pixels, shifted.ceiling_pixels);
    assert!((diagnostic.red_wall_score - shifted.red_wall_score).abs() < 1.0e-6);
    assert!((diagnostic.green_wall_score - shifted.green_wall_score).abs() < 1.0e-6);
    assert!((diagnostic.ceiling_luminance - shifted.ceiling_luminance).abs() < 1.0e-6);

    let mut upscaled = vec![0.0; 22 * 22 * 4];
    for y in 0..20 {
        for x in 0..20 {
            let source = ((y / 2) * 10 + x / 2) * 4;
            let destination = ((y + 1) * 22 + x + 1) * 4;
            upscaled[destination..destination + 4].copy_from_slice(&pixels[source..source + 4]);
        }
    }
    let upscaled = diagnose_cornell_image_with_masks(
        22,
        22,
        &upscaled,
        inox_render::PresentationRect {
            x: 1,
            y: 1,
            width: 20,
            height: 20,
        },
        &masks,
    );
    assert!(
        upscaled.passed(),
        "upscaled diagnostic: {}",
        upscaled.summary()
    );
    assert!((diagnostic.red_wall_score - upscaled.red_wall_score).abs() < 1.0e-6);
    assert!((diagnostic.green_wall_score - upscaled.green_wall_score).abs() < 1.0e-6);
}

#[test]
fn cornell_surface_masks_fail_closed_for_missing_or_ambiguous_surfaces() {
    let (world, materials, packed, pixels) = cornell_mask_fixture();

    let mut missing_red = packed.clone();
    missing_red[0].base_color = [0.5; 3];
    assert!(cornell_surface_masks(&world, &materials, &missing_red).is_none());

    let mut missing_ceiling_world = world.clone();
    for record in &mut missing_ceiling_world[12..18] {
        record[3] = f32::from_bits(0);
    }
    assert!(cornell_surface_masks(&missing_ceiling_world, &materials, &packed).is_none());

    let mut ambiguous_ceiling_world = world.clone();
    for record in &mut ambiguous_ceiling_world[24..30] {
        record[1] = 1.97;
        record[3] = f32::from_bits(0x3c00_0000);
    }
    assert!(cornell_surface_masks(&ambiguous_ceiling_world, &materials, &packed).is_none());

    let mut ambiguous_red = packed.clone();
    ambiguous_red[2].base_color = [0.8, 0.1, 0.05];
    assert!(cornell_surface_masks(&world, &materials, &ambiguous_red).is_none());

    let mut undersized_world = world.clone();
    let mut undersized_materials = materials.clone();
    for record in &mut undersized_materials[1..6] {
        record[0] = 2.0;
    }
    for index in 0..100 {
        undersized_world.push([0.0, 0.5, index as f32 * 0.01, f32::from_bits(0)]);
        undersized_materials.push([2.0, 1.0, 1.0, 0.0]);
    }
    let undersized_masks = cornell_surface_masks(&undersized_world, &undersized_materials, &packed);
    assert!(undersized_masks.is_none());

    let mut nonfinite_world = world.clone();
    nonfinite_world[0][0] = f32::NAN;
    assert!(cornell_surface_masks(&nonfinite_world, &materials, &packed).is_none());

    let masks = cornell_surface_masks(&world, &materials, &packed).expect("valid surface masks");
    let rect = inox_render::PresentationRect {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };
    let mut overlapping_masks = masks.clone();
    overlapping_masks.green_wall[0] = true;
    let overlapping = diagnose_cornell_image_with_masks(10, 10, &pixels, rect, &overlapping_masks);
    assert!(!overlapping.surface_masks_valid);
    assert!(!overlapping.passed());

    let mut nonfinite_pixels = pixels;
    nonfinite_pixels[0] = f32::INFINITY;
    let nonfinite = diagnose_cornell_image_with_masks(10, 10, &nonfinite_pixels, rect, &masks);
    assert!(!nonfinite.finite);
    assert!(!nonfinite.passed());
}

#[test]
fn cornell_final_target_pixel_diagnostics_distinguish_white_from_rendered_color() {
    let rect = inox_render::PresentationRect {
        x: 0,
        y: 0,
        width: 3,
        height: 1,
    };
    let pixels = [
        1.8, 0.08, 0.05, 1.0, 0.1, 0.2, 0.3, 1.0, 100.0, 100.0, 100.0, 1.0,
    ];
    let diagnostic = cornell_final_target_pixel_diagnostic(3, 1, &pixels, rect)
        .expect("finite final target pixels");

    assert_eq!(diagnostic.content_pixels, 3);
    assert_eq!(diagnostic.near_white_pixels, 1);
    assert_eq!(diagnostic.samples_rgb[1], [0.1, 0.2, 0.3]);
    assert_eq!(diagnostic.min_rgb, [0.1, 0.08, 0.05]);
    assert_eq!(diagnostic.max_rgb, [100.0; 3]);

    let white_pixels = [1.0; 16];
    let white = cornell_final_target_pixel_diagnostic(
        2,
        2,
        &white_pixels,
        inox_render::PresentationRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        },
    )
    .expect("finite white final target pixels");
    assert_eq!(white.near_white_pixels, white.content_pixels);
}
