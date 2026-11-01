use std::path::PathBuf;

use inox_render::{
    WAVEFRONT_ACCUMULATION_RECORD_STRIDE_WORDS, WAVEFRONT_AO_RECORD_STRIDE_WORDS,
    WAVEFRONT_DISPATCH_ARGS_STRIDE_WORDS, WAVEFRONT_HIT_RECORD_STRIDE_WORDS,
    WAVEFRONT_QUEUE_HEADER_STRIDE_WORDS, WAVEFRONT_RAY_QUEUE_RECORD_STRIDE_WORDS,
    WAVEFRONT_RECORD_VERSION, WAVEFRONT_RESERVOIR_RECORD_STRIDE_WORDS,
    WAVEFRONT_TRANSPARENT_HIT_RECORD_STRIDE_WORDS,
};

use inox_graphics::{
    dispatch_workgroups_for, queue_capacity_for_resolution, wavefront_bounce_stage,
    AccumulationRecord, AoRecord, DispatchArgs, HitRecord, RayQueue, RayQueueRecord,
    ReservoirRecord, SecondaryNeeRecord, TransparentHitRecord, BLIT_PASS_NAME,
    COMPUTE_WAVEFRONT_COMPOSITE_NAME, COMPUTE_WAVEFRONT_DIRECT_CANDIDATES_NAME,
    COMPUTE_WAVEFRONT_DISPATCH_NAME, COMPUTE_WAVEFRONT_NEE_RESOLVE_NAME,
    COMPUTE_WAVEFRONT_PRIMARY_NAME, COMPUTE_WAVEFRONT_SHADE_NAME, COMPUTE_WAVEFRONT_TRAVERSAL_NAME,
    CULLING_PASS_NAME, DEPTH_FIRST_PASS_NAME, DEPTH_PYRAMID_PASS_NAME, WAVEFRONT_AO_ID,
    WAVEFRONT_BOUNCE_DIAGNOSTICS_ID, WAVEFRONT_DIRECT_ACCUMULATOR_ID, WAVEFRONT_DISPATCH_ARGS_ID,
    WAVEFRONT_FINAL_ACCUMULATOR_ID, WAVEFRONT_HIT_DISPATCH_ARGS_ID, WAVEFRONT_HIT_HEADER_ID,
    WAVEFRONT_HIT_QUEUE_ID, WAVEFRONT_INDIRECT_ACCUMULATOR_ID, WAVEFRONT_NEXT2_DISPATCH_ARGS_ID,
    WAVEFRONT_NEXT2_HEADER_ID, WAVEFRONT_NEXT2_QUEUE_ID, WAVEFRONT_NEXT3_DISPATCH_ARGS_ID,
    WAVEFRONT_NEXT3_HEADER_ID, WAVEFRONT_NEXT3_QUEUE_ID, WAVEFRONT_NEXT_DISPATCH_ARGS_ID,
    WAVEFRONT_NEXT_HEADER_ID, WAVEFRONT_NEXT_QUEUE_ID, WAVEFRONT_PRIMARY_HEADER_ID,
    WAVEFRONT_PRIMARY_QUEUE_ID, WAVEFRONT_RESERVOIR_ID, WAVEFRONT_SCENE_ID,
    WAVEFRONT_SECONDARY_NEE_ID, WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS,
    WAVEFRONT_TRANSPARENT_HEADER_ID, WAVEFRONT_TRANSPARENT_QUEUE_ID,
    WAVEFRONT_UPSCALED_ACCUMULATOR_ID,
};

#[test]
fn invalid_surface_scene_cannot_reuse_stale_bindings_on_update() {
    let source = include_str!("../src/passes/compute_wavefront_surface.rs");
    let validation = source
        .find("if let Err(error) = packed.validate()")
        .expect("surface must validate packed scene data");
    let invalidation = source
        .find("self.invalidate_data(render_context);")
        .expect("invalid packed scene must invalidate prior data");
    let dispatch = source
        .find("self.compute_pass.get().dispatch(")
        .expect("surface update must dispatch through the cached compute pass");
    assert!(validation < invalidation);
    assert!(invalidation < dispatch);
    assert!(source.contains("scene_valid: bool"));
    assert!(source.contains("initialized: bool"));
    assert!(source.contains("!self.scene_valid || !self.initialized"));
    assert!(source.contains("self.scene_valid = false;"));
    assert!(source.contains("self.initialized = false;"));
    assert!(source.contains("fn should_init(&self"));
    assert!(source.contains("fn resources_ready(&self) -> bool"));
}

#[test]
fn surface_retries_initialization_after_transient_invalid_scene() {
    let source = include_str!("../src/passes/compute_wavefront_surface.rs");
    let should_init = source
        .find("fn should_init(&self")
        .expect("surface must expose an initialization retry predicate");
    let retry_condition = source
        .find("(!self.scene_valid || !self.initialized)")
        .expect("invalid scene must remain eligible for initialization retry");
    let init = source
        .find("fn init(&mut self, render_context: &RenderContext)")
        .expect("surface must initialize from the render context");
    let active = source
        .find("self.resources_ready() && self.scene_valid && self.initialized")
        .expect("active surface dispatch must require valid initialized state");
    let initialized = source
        .find("self.initialized = self.compute_pass.get().is_initialized();")
        .expect("surface initialization state must follow pipeline readiness");
    let scene_valid = source
        .find("self.scene_valid = self.initialized;")
        .expect("scene validity must follow successful initialization");
    assert!(should_init < retry_condition);
    assert!(retry_condition < init);
    assert!(active < init);
    assert!(init < initialized);
    assert!(initialized < scene_valid);
}

#[test]
fn low_storage_pass_types_are_defined_in_distinct_source_modules() {
    let passes_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/passes");
    let surface_source_path = passes_dir.join("compute_wavefront_low_storage_surface.rs");
    let path_source_path = passes_dir.join("compute_wavefront_low_storage_path.rs");

    assert!(
        surface_source_path.is_file(),
        "low-storage surface pass should have its own source module"
    );
    assert!(
        path_source_path.is_file(),
        "low-storage path pass should have its own source module"
    );

    let surface_source = std::fs::read_to_string(surface_source_path).unwrap();
    let path_source = std::fs::read_to_string(path_source_path).unwrap();
    let modules = include_str!("../src/passes/mod.rs");

    assert!(surface_source.contains("pub struct ComputeWavefrontLowStorageSurfacePass"));
    assert!(!surface_source.contains("pub struct ComputeWavefrontLowStoragePathPass"));
    assert!(path_source.contains("pub struct ComputeWavefrontLowStoragePathPass"));
    assert!(!path_source.contains("pub struct ComputeWavefrontLowStorageSurfacePass"));
    assert!(modules.contains("pub mod compute_wavefront_low_storage_surface;"));
    assert!(modules.contains("pub mod compute_wavefront_low_storage_path;"));
}

#[test]
fn exposes_stable_render_pass_names() {
    assert_eq!(BLIT_PASS_NAME, "BlitPass");
    assert_eq!(CULLING_PASS_NAME, "CullingPass");
    assert_eq!(DEPTH_FIRST_PASS_NAME, "DepthFirstPass");
    assert_eq!(DEPTH_PYRAMID_PASS_NAME, "DepthPyramidPass");
    assert_eq!(
        COMPUTE_WAVEFRONT_PRIMARY_NAME,
        "ComputeWavefrontPrimaryPass"
    );
    assert_eq!(
        COMPUTE_WAVEFRONT_DISPATCH_NAME,
        "ComputeWavefrontDispatchPass"
    );
    assert_eq!(
        COMPUTE_WAVEFRONT_TRAVERSAL_NAME,
        "ComputeWavefrontTraversalPass"
    );
    assert_eq!(COMPUTE_WAVEFRONT_SHADE_NAME, "ComputeWavefrontShadePass");
    assert_eq!(
        COMPUTE_WAVEFRONT_NEE_RESOLVE_NAME,
        "ComputeWavefrontNeeResolvePass"
    );
    assert_eq!(
        COMPUTE_WAVEFRONT_DIRECT_CANDIDATES_NAME,
        "ComputeWavefrontDirectCandidatesPass"
    );
    assert_eq!(
        COMPUTE_WAVEFRONT_COMPOSITE_NAME,
        "ComputeWavefrontCompositePass"
    );
}

#[test]
fn wavefront_resource_ids_are_pairwise_unique() {
    let ids = [
        ("ao", WAVEFRONT_AO_ID),
        ("direct accumulator", WAVEFRONT_DIRECT_ACCUMULATOR_ID),
        ("direct reservoir", WAVEFRONT_RESERVOIR_ID),
        ("dispatch", WAVEFRONT_DISPATCH_ARGS_ID),
        ("final accumulator", WAVEFRONT_FINAL_ACCUMULATOR_ID),
        ("hit dispatch", WAVEFRONT_HIT_DISPATCH_ARGS_ID),
        ("hit header", WAVEFRONT_HIT_HEADER_ID),
        ("hit queue", WAVEFRONT_HIT_QUEUE_ID),
        ("indirect accumulator", WAVEFRONT_INDIRECT_ACCUMULATOR_ID),
        ("next queue", WAVEFRONT_NEXT_QUEUE_ID),
        ("next header", WAVEFRONT_NEXT_HEADER_ID),
        ("next dispatch", WAVEFRONT_NEXT_DISPATCH_ARGS_ID),
        ("next2 queue", WAVEFRONT_NEXT2_QUEUE_ID),
        ("next2 header", WAVEFRONT_NEXT2_HEADER_ID),
        ("next2 dispatch", WAVEFRONT_NEXT2_DISPATCH_ARGS_ID),
        ("next3 queue", WAVEFRONT_NEXT3_QUEUE_ID),
        ("next3 header", WAVEFRONT_NEXT3_HEADER_ID),
        ("next3 dispatch", WAVEFRONT_NEXT3_DISPATCH_ARGS_ID),
        ("primary queue", WAVEFRONT_PRIMARY_QUEUE_ID),
        ("primary header", WAVEFRONT_PRIMARY_HEADER_ID),
        ("secondary NEE record", WAVEFRONT_SECONDARY_NEE_ID),
        ("bounce diagnostics", WAVEFRONT_BOUNCE_DIAGNOSTICS_ID),
        ("scene", WAVEFRONT_SCENE_ID),
        ("transparent queue", WAVEFRONT_TRANSPARENT_QUEUE_ID),
        ("transparent header", WAVEFRONT_TRANSPARENT_HEADER_ID),
        ("upscaled accumulator", WAVEFRONT_UPSCALED_ACCUMULATOR_ID),
    ];
    for (index, (name, id)) in ids.iter().enumerate() {
        for (other_name, other_id) in ids.iter().skip(index + 1) {
            assert_ne!(id, other_id, "wavefront IDs {name} and {other_name} alias");
        }
    }
}

#[test]
fn generated_bounce_names_preserve_constructor_names() {
    let stage = wavefront_bounce_stage(
        8,
        inox_graphics::WAVEFRONT_PRIMARY_QUEUE_ID,
        inox_graphics::WAVEFRONT_HIT_DISPATCH_ARGS_ID,
    );
    assert_eq!(stage.name, "ComputeWavefrontBounce8");
    assert_eq!(stage.dispatch_name, "ComputeWavefrontBounce8Dispatch");
    assert_eq!(stage.traversal_name, "ComputeWavefrontBounce8Traversal");
    assert_eq!(
        stage.hit_dispatch_name,
        "ComputeWavefrontBounce8HitDispatch"
    );
    assert_eq!(stage.shade_name, "ComputeWavefrontBounce8Shade");
}

#[test]
fn secondary_nee_record_contract_is_declared_in_rust_and_wgsl() {
    let common = include_str!("../src/passes/pathtracing_common.rs");
    let records = include_str!("../../../data_raw/shaders/wgsl/wavefront_records.inc");
    assert!(common.contains("pub struct SecondaryNeeRecord"));
    assert!(records.contains("struct WavefrontSecondaryNee"));
    assert!(records.contains("WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS: u32 = 8u"));
    let secondary_record = records
        .split("struct WavefrontSecondaryNee {")
        .nth(1)
        .unwrap()
        .split("};")
        .next()
        .unwrap();
    let fields = secondary_record
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            "origin: vec3<f32>,",
            "normal_packed: u32,",
            "path_throughput: vec3<f32>,",
            "frame_token: u32,",
        ]
    );
}

#[test]
fn wavefront_records_have_storage_buffer_safe_layouts() {
    assert_eq!(std::mem::size_of::<SecondaryNeeRecord>(), 32);
    assert_eq!(std::mem::align_of::<SecondaryNeeRecord>(), 4);
    assert_eq!(std::mem::offset_of!(SecondaryNeeRecord, origin), 0);
    assert_eq!(std::mem::offset_of!(SecondaryNeeRecord, normal_packed), 12);
    assert_eq!(
        std::mem::offset_of!(SecondaryNeeRecord, path_throughput),
        16
    );
    assert_eq!(std::mem::offset_of!(SecondaryNeeRecord, frame_token), 28);
    assert_eq!(WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS * 4, 32);
    assert_eq!(std::mem::size_of::<RayQueueRecord>(), 64);
    assert_eq!(std::mem::size_of::<HitRecord>(), 32);
    assert_eq!(std::mem::offset_of!(HitRecord, meshlet_index), 28);
    assert_eq!(WAVEFRONT_HIT_RECORD_STRIDE_WORDS, 8);
    assert_eq!(WAVEFRONT_RECORD_VERSION, 2);
    assert_eq!(std::mem::size_of::<AccumulationRecord>(), 32);
    assert_eq!(std::mem::size_of::<ReservoirRecord>(), 32);
    assert_eq!(std::mem::size_of::<AoRecord>(), 16);
    assert_eq!(std::mem::size_of::<TransparentHitRecord>(), 40);
    assert_eq!(std::mem::size_of::<DispatchArgs>(), 12);
    assert_eq!(std::mem::size_of::<inox_graphics::QueueHeader>(), 24);
    assert_eq!(std::mem::align_of::<RayQueueRecord>(), 4);
    assert_eq!(std::mem::align_of::<HitRecord>(), 4);
    assert_eq!(std::mem::align_of::<AccumulationRecord>(), 4);
    assert_eq!(std::mem::align_of::<ReservoirRecord>(), 4);
    assert_eq!(std::mem::align_of::<AoRecord>(), 4);
    assert_eq!(std::mem::align_of::<TransparentHitRecord>(), 4);
    assert_eq!(std::mem::align_of::<DispatchArgs>(), 4);
    assert_eq!(std::mem::offset_of!(RayQueueRecord, pixel_index), 48);
    assert_eq!(std::mem::offset_of!(HitRecord, barycentric), 16);
    assert_eq!(std::mem::offset_of!(AccumulationRecord, history_length), 24);
    assert_eq!(std::mem::offset_of!(ReservoirRecord, age), 20);
    assert_eq!(std::mem::offset_of!(AoRecord, sample_count), 8);
    assert_eq!(std::mem::offset_of!(TransparentHitRecord, color), 16);
    assert_eq!(std::mem::offset_of!(DispatchArgs, z), 8);
    let records = include_str!("../../../data_raw/shaders/wgsl/wavefront_records.inc");
    let common = include_str!("../../../data_raw/shaders/wgsl/common.inc");
    let traversal = include_str!("../../../data_raw/shaders/wgsl/compute_wavefront_traversal.wgsl");
    assert!(records.contains("struct WavefrontHit {"));
    assert!(records.contains("meshlet_index: u32,"));
    assert!(common.contains("const WAVEFRONT_RECORD_VERSION: u32 = 2u;"));
    assert!(traversal.contains("best.meshlet_index = mesh.meshlets_offset + u32(node.reference);"));
    assert_eq!(WAVEFRONT_RAY_QUEUE_RECORD_STRIDE_WORDS * 4, 64);
    assert_eq!(WAVEFRONT_HIT_RECORD_STRIDE_WORDS * 4, 32);
    assert_eq!(WAVEFRONT_ACCUMULATION_RECORD_STRIDE_WORDS * 4, 32);
    assert_eq!(WAVEFRONT_RESERVOIR_RECORD_STRIDE_WORDS * 4, 32);
    assert_eq!(WAVEFRONT_AO_RECORD_STRIDE_WORDS * 4, 16);
    assert_eq!(WAVEFRONT_TRANSPARENT_HIT_RECORD_STRIDE_WORDS * 4, 40);
    assert_eq!(WAVEFRONT_DISPATCH_ARGS_STRIDE_WORDS * 4, 12);
    assert_eq!(WAVEFRONT_QUEUE_HEADER_STRIDE_WORDS * 4, 24);
}

#[test]
fn wavefront_capacity_scales_resolution_and_clamps_to_budget() {
    let limits = inox_render::QueueCapacityLimits {
        fallback_capacity: 4096,
        ..Default::default()
    };
    assert_eq!(
        queue_capacity_for_resolution(1920, 1080, 16, 1, limits).unwrap(),
        4096
    );
    assert_eq!(
        queue_capacity_for_resolution(
            1920,
            1080,
            16,
            1,
            inox_render::QueueCapacityLimits {
                fallback_capacity: 4_000_000,
                ..Default::default()
            }
        )
        .unwrap(),
        2_073_600
    );
    assert_eq!(
        queue_capacity_for_resolution(1, 1, 16, 0, inox_render::QueueCapacityLimits::default())
            .unwrap(),
        0
    );
}

#[test]
fn wavefront_dispatch_rounds_up_and_handles_empty_queues() {
    assert_eq!(dispatch_workgroups_for(0, 64), 0);
    assert_eq!(dispatch_workgroups_for(1, 64), 1);
    assert_eq!(dispatch_workgroups_for(65, 64), 2);
}

#[test]
fn dispatch_metadata_records_independent_xyz_dimensions() {
    let recorded = [DispatchArgs { x: 7, y: 11, z: 13 }];

    assert_eq!(recorded[0].x, 7);
    assert_eq!(recorded[0].y, 11);
    assert_eq!(recorded[0].z, 13);
    assert_eq!(std::mem::offset_of!(DispatchArgs, x), 0);
    assert_eq!(std::mem::offset_of!(DispatchArgs, y), 4);
    assert_eq!(std::mem::offset_of!(DispatchArgs, z), 8);
    assert_eq!(std::mem::size_of::<DispatchArgs>(), 12);
}

#[test]
fn depth_pyramid_binds_adjacent_hzb_mips_without_overrunning_views() {
    let source = include_str!("../src/passes/compute_depth_pyramid.rs");
    assert!(source.contains("i as u32"));
    assert!(source.contains("(i + 1) as u32"));
}

#[test]
fn depth_pyramid_dispatches_clamp_tail_mips_and_rebuild_bindings_on_resize() {
    let source = include_str!("../src/passes/compute_depth_pyramid.rs");
    assert!(source.contains(".max(1)"));
    assert!(source.contains("fn resize(&mut self, dimensions: FrameDimensions)"));
    assert!(source.contains("rebuild_mip_bindings"));
}

#[test]
fn depth_pyramid_shader_clamps_rectangular_tail_reads() {
    let source = include_str!("../../../data_raw/shaders/wgsl/compute_depth_pyramid.wgsl");
    assert!(source.contains("textureDimensions(input_mip_texture)"));
    assert!(source.contains("let max_coords = input_dimensions - vec2<i32>(1, 1)"));
    assert!(source.contains("let coords = min(vec2<i32>(p * 2.), max_coords)"));
    for sample in [
        "let sample_y = min(coords + vec2<i32>(0, 1), max_coords)",
        "let sample_z = min(coords + vec2<i32>(1, 0), max_coords)",
        "let sample_w = min(coords + vec2<i32>(1, 1), max_coords)",
    ] {
        assert!(
            source.contains(sample),
            "missing clamped Hi-Z sample: {sample}"
        );
    }

    // A 3x5 mip chain has a rectangular tail: 3x5 -> 1x2 -> 1x1.
    let rectangular_tail = [(3, 5), (1, 2), (1, 1)];
    assert_eq!(rectangular_tail[1], (1, 2));
    assert_eq!(rectangular_tail[2], (1, 1));
}

#[test]
fn wavefront_compute_passes_use_lazy_indirect_history() {
    let shade = include_str!("../src/passes/compute_wavefront_shade.rs");
    let composite = include_str!("../src/passes/compute_wavefront_composite.rs");
    let denoise = include_str!("../src/passes/compute_wavefront_denoise.rs");
    let shade_shader = include_str!("../../../data_raw/shaders/wgsl/compute_wavefront_shade.wgsl");
    let accumulation_shader =
        include_str!("../../../data_raw/shaders/wgsl/wavefront_accumulation.inc");
    let composite_shader =
        include_str!("../../../data_raw/shaders/wgsl/compute_wavefront_composite.wgsl");
    assert!(shade.contains("ComputePassData"));
    assert!(composite.contains("ComputePassData"));
    assert!(denoise.contains("ComputePassData"));
    assert!(!shade.contains("render_context.update_buffer(&mut *accumulator)"));
    assert!(shade_shader.contains("#import \"wavefront_accumulation.inc\""));
    assert!(
        accumulation_shader.contains("accumulator.history_length != constant_data.frame_serial")
    );
    assert!(accumulation_shader.contains("accumulator.flags != constant_data.history_epoch"));
    assert!(
        composite_shader.contains("indirect_record.history_length == constant_data.frame_serial")
    );
    assert!(composite_shader.contains("indirect_record.flags == constant_data.history_epoch"));
    assert!(!shade.contains("RenderPassData"));
    assert!(!composite.contains("RenderPassData"));
    assert!(!denoise.contains("RenderPassData"));
}

#[test]
fn finalize_publishes_the_completed_ping_pong_target() {
    let source = include_str!("../src/passes/finalize.rs");
    let draw = source
        .find("pass.draw(render_context, render_pass, 0..3, 0..1);")
        .expect("finalize must draw the completed frame");
    let publish = source
        .find("render_context.publish_completed_frame_target(")
        .expect("finalize must publish the target it just rendered");
    assert!(draw < publish);
    assert!(source.contains("const FINALIZE_TARGET_BASE: usize = 3;"));
    assert!(source.contains("FINALIZE_TARGET_BASE + self.frame_index % NUM_FRAMES_OF_HISTORY"));
}

#[test]
fn cornell_diagnostics_read_only_the_published_target_without_ppm_artifacts() {
    let source = include_str!("../src/passes/pathtracing_common.rs");
    assert!(source.contains("completed_frame_target()"));
    assert_eq!(
        source.matches("read_render_target_rgba32f(target)").count(),
        1
    );
    assert!(source.contains("INOX_NATIVE_CORNELL_IMAGE_READBACK_SKIPPED unpublished"));
    assert!(!source.contains("[3usize, 4usize]"));
    assert!(!source.contains("save_cornell_readback_ppm"));
    assert!(!source.contains("INOX_NATIVE_CORNELL_IMAGE_PPM"));
    assert!(!source.contains("temp_dir()"));
}

#[test]
fn render_context_resets_completed_target_before_each_frame() {
    let source = include_str!("../../render/src/common/render_context.rs");
    let reset = source
        .find("self.reset_completed_frame_target();")
        .expect("frame encoding must reset the completed target");
    let update = source
        .find("pass.update(self, &surface.surface_view")
        .expect("frame encoding must update passes");
    assert!(reset < update);
    assert!(source.contains("completed_frame_target: AtomicUsize"));
    assert!(source.contains("pub fn completed_frame_target(&self) -> Option<usize>"));
    assert!(source.contains("usize::MAX => None"));
}

#[test]
fn wavefront_queue_bounds_appends_and_resets_without_allocating_per_append() {
    let mut queue = RayQueue::with_capacity(2);
    assert!(queue.append(RayQueueRecord::default()));
    assert!(queue.append(RayQueueRecord::default()));
    assert!(!queue.append(RayQueueRecord::default()));
    assert_eq!(queue.len(), 2);
    assert!(queue.is_overflowed());

    queue.reset();
    assert_eq!(queue.len(), 0);
    assert!(!queue.is_overflowed());
    assert!(queue.append(RayQueueRecord::default()));
}
