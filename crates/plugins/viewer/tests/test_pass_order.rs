use std::collections::HashSet;

use inox_commands::CommandParser;
use inox_graphics::{
    wavefront_auxiliary_bindings, wavefront_bounce_stage, wavefront_primary_bindings,
    wavefront_primary_shade_bindings, RadiancePackedData, RayPackedData, ThroughputPackedData,
    WAVEFRONT_AO_ID, WAVEFRONT_DIRECT_ACCUMULATOR_ID, WAVEFRONT_HIT_DISPATCH_ARGS_ID,
    WAVEFRONT_HIT_HEADER_ID, WAVEFRONT_HIT_QUEUE_ID, WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    WAVEFRONT_PRIMARY_QUEUE_ID, WAVEFRONT_SCENE_ID, WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
    WAVEFRONT_TRANSPARENT_HEADER_ID, WAVEFRONT_TRANSPARENT_QUEUE_ID,
    WAVEFRONT_UPSCALED_ACCUMULATOR_ID,
};
use inox_platform::window_size_from_parser;
use inox_uid::{generate_uid_from_type, Uid};
use inox_viewer::viewer::{
    production_construction_records, production_graph, production_graph_with_storage_budget,
    production_pass_registrations, production_pass_registrations_with_storage_budget,
    production_pass_registrations_with_wavefront, validate_production_graph,
    ProductionPassMetadata,
};

fn pass_metadata() -> Vec<ProductionPassMetadata> {
    production_pass_registrations()
        .into_iter()
        .flat_map(|registration| registration.passes)
        .collect()
}

fn active_pass_names() -> Vec<String> {
    pass_metadata()
        .into_iter()
        .filter(|pass| pass.enabled)
        .map(|pass| pass.id)
        .collect()
}

#[test]
fn initial_viewer_dimensions_use_fixed_source_before_resource_creation() {
    let source = include_str!("../src/viewer.rs");
    assert!(source.contains("Window::create("));
    assert!(source.contains("FrameDimensions::new("));
    assert!(source.contains("render_context.set_frame_dimensions(initial_dimensions)"));
    assert!(source.contains("initial_width, initial_height"));

    let parser = CommandParser::from_string("-window_size 320 240");
    assert_eq!(window_size_from_parser(&parser, 1920, 1080), (320, 240));
}

#[test]
fn window_system_republishes_initial_physical_metrics_after_ui_registration() {
    let source = include_str!("../../../core/src/systems/window_system.rs");
    assert!(source.contains("fn requires_main_thread(&self) -> bool {"));
    assert!(source.contains("WindowEvent::ScaleFactorChanged(self.window.scale_factor())"));
    assert!(source.contains("WindowEvent::SizeChanged("));
    assert!(source.contains("self.window.width()"));
    assert!(source.contains("self.window.height()"));
}

#[test]
fn viewer_exposes_sampling_presets_and_overridable_path_quality_controls() {
    let widget = include_str!("../src/widgets/info.rs");
    assert!(widget.contains("Path tracing quality"));
    assert!(widget.contains("Preview"));
    assert!(widget.contains("Reference"));
    assert!(widget.contains("Target SPP"));
    assert!(widget.contains("Primary rays per frame"));
    assert!(widget.contains("Secondary NEE samples"));
    assert!(widget.contains("set_target_spp"));
    assert!(widget.contains("set_max_rays_per_frame"));
    assert!(widget.contains("set_secondary_nee_samples"));
    assert!(widget.contains("const REFERENCE_BOUNCES: u32 = 8;"));
    assert!(widget.contains("if preset == QUALITY_PRESET_REFERENCE"));
    assert!(widget.contains("set_num_bounces(render_context, REFERENCE_BOUNCES)"));
}

#[test]
fn viewer_only_exposes_implemented_upscaler_modes() {
    let widget = include_str!("../src/widgets/info.rs");
    assert!(widget.contains("Upscaler"));
    assert!(!widget.contains("UPSCALER_TEMPORAL"));
}

#[test]
fn viewer_does_not_offer_render_scale_override() {
    let widget = include_str!("../src/widgets/info.rs");
    assert!(!widget.contains("Render scale:"));
    assert!(!widget.contains("set_render_scale"));
}

#[test]
fn scene_targets_use_render_resolution_while_final_history_uses_output_resolution() {
    let source = include_str!("../src/viewer.rs");
    let render_context = include_str!("../../../render/src/common/render_context.rs");
    let targets_start = source
        .find("fn create_render_targets(")
        .expect("viewer target creation must exist");
    let targets_end = source[targets_start..]
        .find("fn create_data_buffers(")
        .expect("viewer target creation must end before data buffer setup");
    let targets = &source[targets_start..targets_start + targets_end];

    assert_eq!(targets.matches("RenderTargetResolution::Render").count(), 8);
    assert!(targets.contains("create_mip_chain_render_target_with_resolution"));
    assert!(render_context
        .contains("RenderTargetResolution::Render => dimensions.render_hiz_mip_count()"));
    for target in ["_frame0", "_frame1", "_upscaled"] {
        assert!(targets.contains(&format!(
            "let {target} = render_context.create_render_target("
        )));
    }
}

#[test]
fn viewer_camera_projection_uses_fixed_render_extent_after_resize() {
    let source = include_str!("../src/systems/viewer_system.rs");
    assert!(source.contains("fn update_camera_projections(&mut self, dimensions: (u32, u32))"));
    assert!(source.contains("self.render_context.frame_dimensions().render"));
    assert!(source.contains("dimensions.0.max(1)"));
    assert!(source.contains("dimensions.1.max(1)"));
    assert!(!source.contains("resize_dimensions = Some((*width, *height))"));
}

#[test]
fn viewer_reapplies_fixed_projection_for_late_camera_resources() {
    let source = include_str!("../src/systems/viewer_system.rs");
    let events = source
        .find("fn update_events(&mut self)")
        .expect("viewer event update must exist");
    let render_dimensions = source[events..]
        .find("frame_dimensions().render")
        .expect("event update must select the fixed render extent");
    let render_dimensions = &source[events + render_dimensions..];
    assert!(render_dimensions
        .contains("self.update_camera_projections((dimensions.width, dimensions.height));"));
    assert!(source.contains("self.check_command_line_arguments();"));
    assert!(source.contains("fn update_camera_projections(&mut self, dimensions: (u32, u32))"));
}

#[test]
fn native_cornell_image_smoke_is_opt_in_and_bounded() {
    let viewer = include_str!("../src/viewer.rs");
    let render_context = include_str!("../../../render/src/common/render_context.rs");
    assert!(viewer.contains("parser.has(\"native_cornell_smoke\")"));
    assert!(!viewer.contains("contains(\"cornell_box\")"));
    let smoke_gate = viewer
        .find("if Self::native_cornell_smoke_enabled(&parser)")
        .expect("native diagnostics must be guarded by the explicit smoke flag");
    let queue_diagnostics = viewer
        .find("render_context.add_post_submit_callback(report_wavefront_queue_diagnostics)")
        .expect("native queue diagnostics must be registered in smoke mode");
    assert!(smoke_gate < queue_diagnostics);
    assert!(viewer.contains("native_cornell_sample_check_due"));
    assert!(viewer.contains("report_cornell_sample_progress(context)"));
    assert!(viewer.contains("Self::native_cornell_sample_attempt_limit(quality.0)"));
    let target_check = viewer
        .find("context.completed_frame_target().is_none()")
        .expect("unpublished Finalize submissions must not consume retry attempts");
    let attempt_increment = viewer
        .find("attempts_for_callback.fetch_add(1, Ordering::AcqRel)")
        .expect("completed submissions must increment retry attempts");
    assert!(target_check < attempt_increment);
    assert!(viewer.contains("report_cornell_image_diagnostics"));
    assert!(render_context.contains("read_render_target_rgba32f"));
    assert!(render_context.contains("opt-in image correctness smoke modes"));
}

#[test]
fn native_cornell_smoke_applies_reference_quality_before_frame_submission() {
    let viewer = include_str!("../src/viewer.rs");
    let create_systems = viewer
        .split("fn create_systems(")
        .nth(1)
        .expect("viewer system creation must exist");
    let smoke_gate = create_systems
        .find("if Self::native_cornell_smoke_enabled(&parser)")
        .expect("smoke quality must remain opt-in");
    let smoke_block = source_braced_block(create_systems, smoke_gate);
    assert!(smoke_block.contains("apply_reference_quality(render_context);"));
    assert_eq!(
        create_systems
            .matches("apply_reference_quality(render_context);")
            .count(),
        1,
        "only the explicit smoke branch may apply Reference quality"
    );

    let apply_quality = create_systems
        .find("apply_reference_quality(render_context);")
        .expect("smoke must configure quality");
    let quality_marker = create_systems
        .find("INOX_NATIVE_CORNELL_SMOKE_QUALITY")
        .expect("selected smoke quality must be observable");
    let readback_registration = create_systems
        .find("render_context.add_post_submit_callback(report_wavefront_queue_diagnostics)")
        .expect("smoke readback callback must be registered");
    let first_submit_registration = create_systems
        .find("Phases::EndFrame, rendering_draw_system")
        .expect("render submission system must be registered");
    assert!(smoke_gate < apply_quality);
    assert!(apply_quality < quality_marker && quality_marker < readback_registration);
    assert!(apply_quality < first_submit_registration);
}

fn source_braced_block(source: &str, start: usize) -> &str {
    let open_brace = source[start..]
        .find('{')
        .map(|offset| start + offset)
        .expect("source block must open");
    let mut depth = 0;
    for (offset, character) in source[open_brace..].char_indices() {
        match character {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &source[open_brace + 1..open_brace + offset];
                }
            }
            _ => {}
        }
    }
    panic!("source block must close");
}

#[test]
fn production_metadata_has_unique_entries_and_complete_queue_chain() {
    let metadata = pass_metadata();
    let active = active_pass_names();
    let names: HashSet<_> = active.iter().map(String::as_str).collect();
    assert_eq!(names.len(), active.len());
    assert_eq!(active.len(), 71);

    let fixed_prefix = [
        "DepthFirstPass",
        "DepthPyramidPass",
        "ComputeInstancesPass",
        "CullingPass",
        "CommandsPass",
        "VisibilityBufferPass",
        "ComputeWavefrontSurfacePass",
        "ComputeWavefrontTransparencyPass",
        "ComputeWavefrontDirectCandidatesPass",
        "ComputeWavefrontAoResolvePass",
        "ComputeWavefrontPrimaryPass",
        "ComputeWavefrontDispatchPass",
        "ComputeWavefrontTraversalPass",
        "ComputeWavefrontHitDispatchPass",
    ];
    assert_eq!(&active[..fixed_prefix.len()], fixed_prefix);

    let mut position = fixed_prefix.len();
    let stages = inox_graphics::wavefront_bounce_stages();
    for (index, stage) in stages.iter().enumerate() {
        let expected = [
            stage.name.as_str(),
            stage.shade_name.as_str(),
            stage.nee_resolve_name.as_str(),
            stage.dispatch_name.as_str(),
            stage.traversal_name.as_str(),
            stage.hit_dispatch_name.as_str(),
        ];
        assert_eq!(&active[position..position + expected.len()], expected);
        position += expected.len();
        if let Some(next_stage) = stages.get(index + 1) {
            let resolver_position = active
                .iter()
                .position(|pass| pass == &stage.nee_resolve_name)
                .unwrap();
            let next_dispatch_position = active
                .iter()
                .position(|pass| pass == &next_stage.dispatch_name)
                .unwrap();
            assert!(resolver_position < next_dispatch_position);
        }
    }
    assert_eq!(
        active[position..]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "ComputeWavefrontVisibilityPass",
            "ComputeWavefrontTransparencyDispatchPass",
            "ComputeWavefrontTransparencyResolvePass",
            "ComputeWavefrontCompositePass",
            "ComputeWavefrontDenoiseTemporalPass",
            "ComputeWavefrontDenoiseBilateralPass",
            "ComputeWavefrontUpscalePass",
            "FinalizePass",
            "BlitPass",
        ]
    );

    let disabled = metadata
        .into_iter()
        .filter(|pass| !pass.enabled)
        .map(|pass| pass.id)
        .collect::<HashSet<_>>();
    assert_eq!(
        disabled,
        [
            "ComputeGBufferPass",
            "ComputeShadowAOPass",
            "ComputeDiffuseLightingPass",
            "ComputeSpecularLightingPass",
            "ComputeIndirectSetupPass",
            "ComputeIndirectBouncePass",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
}

#[test]
fn registration_table_exposes_actual_auxiliary_and_bounce_handoffs() {
    let registrations = production_pass_registrations();
    let construction = production_construction_records();
    let construction_for = |pass: &str| {
        construction
            .iter()
            .find(|record| record.pass == pass)
            .unwrap_or_else(|| panic!("missing construction record for {pass}"))
    };
    let auxiliary = wavefront_auxiliary_bindings();
    let has_resources = |pass: &str, resources: &[Uid]| {
        resources
            .iter()
            .all(|resource| construction_for(pass).resources.contains(resource))
    };
    assert!(has_resources(
        "ComputeWavefrontTransparencyPass",
        &[auxiliary.transparent_queue, auxiliary.transparent_header]
    ));
    assert!(has_resources(
        "ComputeWavefrontTransparencyResolvePass",
        &[auxiliary.transparent_queue, auxiliary.transparent_header]
    ));
    assert!(has_resources(
        "ComputeWavefrontDirectCandidatesPass",
        &[auxiliary.ao_state]
    ));
    assert!(has_resources(
        "ComputeWavefrontAoResolvePass",
        &[auxiliary.ao_state]
    ));
    for legacy in [
        "ComputeGBufferPass",
        "ComputeShadowAOPass",
        "ComputeDiffuseLightingPass",
        "ComputeSpecularLightingPass",
        "ComputeIndirectSetupPass",
        "ComputeIndirectBouncePass",
    ] {
        assert!(!construction_for(legacy).enabled);
    }
    let dependency = |pass: &str| {
        registrations
            .iter()
            .flat_map(|registration| registration.dependencies.iter())
            .find(|entry| entry.successor == pass)
            .unwrap_or_else(|| panic!("missing dependency metadata for {pass}"))
    };
    let has_dependency = |successor: &str, predecessor: &str, resource: Uid| {
        registrations
            .iter()
            .flat_map(|registration| registration.dependencies.iter())
            .any(|entry| {
                entry.successor == successor
                    && entry.predecessor == predecessor
                    && entry.metadata == resource
            })
    };

    let bounce_registration = registrations
        .iter()
        .find(|registration| {
            registration
                .passes
                .iter()
                .any(|pass| pass.id == "ComputeWavefrontBounce1")
        })
        .expect("missing generated bounce registration");
    assert_eq!(bounce_registration.passes.len(), 48);
    let graph = production_graph();
    let primary_gbuffer_resources = [
        generate_uid_from_type::<RayPackedData>(),
        generate_uid_from_type::<RadiancePackedData>(),
        generate_uid_from_type::<ThroughputPackedData>(),
    ];
    for stage in inox_graphics::wavefront_bounce_stages() {
        assert!(has_resources(
            &stage.name,
            &[
                stage.bindings.source_ray_queue,
                stage.bindings.source_hit_queue,
                stage.bindings.source_hit_header,
                stage.bindings.destination_ray_queue,
                stage.bindings.destination_ray_header,
                stage.bindings.dispatch_args,
                WAVEFRONT_SCENE_ID,
            ]
        ));
        let bounce_node = graph
            .nodes()
            .iter()
            .find(|node| node.id == stage.name)
            .expect("generated bounce node must exist");
        assert!(bounce_node.metadata.reads.contains(&WAVEFRONT_SCENE_ID));
        for resource in primary_gbuffer_resources {
            assert!(
                !bounce_node.metadata.reads.contains(&resource),
                "{} must not read a primary G-buffer resource",
                stage.name
            );
            assert!(
                !bounce_registration.dependencies.iter().any(|dependency| {
                    dependency.successor == stage.name && dependency.metadata == resource
                }),
                "{} must not have a stale primary G-buffer handoff",
                stage.name
            );
        }
        assert!(has_resources(
            &stage.dispatch_name,
            &[
                stage.bindings.destination_ray_header,
                stage.destination_dispatch_args,
                inox_graphics::WAVEFRONT_SECONDARY_NEE_ID,
            ]
        ));
        assert!(has_resources(
            &stage.shade_name,
            &[
                stage.bindings.source_ray_queue,
                stage.bindings.source_hit_queue,
                stage.bindings.source_hit_header,
                stage.bindings.dispatch_args,
            ]
        ));
        assert!(has_resources(
            &stage.nee_resolve_name,
            &[
                stage.bindings.source_ray_queue,
                stage.bindings.source_hit_queue,
                stage.bindings.source_hit_header,
                stage.bindings.dispatch_args,
                inox_graphics::WAVEFRONT_SECONDARY_NEE_ID,
                WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
            ]
        ));
    }
    assert_eq!(
        dependency("ComputeWavefrontTransparencyResolvePass").predecessor,
        "ComputeWavefrontTransparencyPass"
    );
    assert_eq!(
        dependency("ComputeWavefrontTransparencyResolvePass").metadata,
        WAVEFRONT_TRANSPARENT_QUEUE_ID
    );
    assert_eq!(
        dependency("ComputeWavefrontAoResolvePass").predecessor,
        "ComputeWavefrontDirectCandidatesPass"
    );
    assert_eq!(
        dependency("ComputeWavefrontAoResolvePass").metadata,
        WAVEFRONT_AO_ID
    );
    assert_eq!(
        dependency("ComputeWavefrontVisibilityPass").predecessor,
        "ComputeWavefrontDirectCandidatesPass"
    );
    assert_eq!(
        dependency("ComputeWavefrontVisibilityPass").metadata,
        inox_graphics::WAVEFRONT_RESERVOIR_ID
    );
    assert!(has_dependency(
        "ComputeWavefrontVisibilityPass",
        "ComputeWavefrontAoResolvePass",
        WAVEFRONT_AO_ID
    ));
    assert!(has_dependency(
        "ComputeWavefrontCompositePass",
        "ComputeWavefrontVisibilityPass",
        WAVEFRONT_DIRECT_ACCUMULATOR_ID
    ));
    let stages = inox_graphics::wavefront_bounce_stages();
    let final_stage = stages
        .last()
        .expect("production graph requires a final wavefront bounce");
    assert!(has_dependency(
        "ComputeWavefrontCompositePass",
        &final_stage.shade_name,
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID
    ));
    assert!(has_dependency(
        "FinalizePass",
        "ComputeWavefrontUpscalePass",
        WAVEFRONT_UPSCALED_ACCUMULATOR_ID
    ));

    let stage = wavefront_bounce_stage(
        1,
        WAVEFRONT_PRIMARY_QUEUE_ID,
        WAVEFRONT_HIT_DISPATCH_ARGS_ID,
    );
    assert_eq!(
        dependency(&stage.name).predecessor,
        "ComputeWavefrontPrimaryPass"
    );
    assert_eq!(dependency(&stage.dispatch_name).predecessor, stage.name);
    assert_eq!(
        dependency(&stage.traversal_name).predecessor,
        stage.dispatch_name
    );
    assert_eq!(
        dependency(&stage.hit_dispatch_name).predecessor,
        stage.traversal_name
    );
    assert!(has_dependency(
        &stage.shade_name,
        "ComputeWavefrontHitDispatchPass",
        WAVEFRONT_HIT_DISPATCH_ARGS_ID,
    ));
    assert!(has_dependency(
        &stage.shade_name,
        "ComputeWavefrontTraversalPass",
        WAVEFRONT_HIT_QUEUE_ID,
    ));
}

#[test]
fn per_bounce_nee_resolvers_serialize_handoffs_and_history() {
    let active = active_pass_names();
    let stages = inox_graphics::wavefront_bounce_stages();
    let graph = production_graph();
    let node = |name: &str| {
        graph
            .nodes()
            .iter()
            .find(|node| node.id == name)
            .unwrap_or_else(|| panic!("missing graph node {name}"))
    };
    let has_dependency = |successor: &str, predecessor: &str, resource: Uid| {
        graph.dependencies().iter().any(|edge| {
            edge.successor == successor
                && edge.predecessor == predecessor
                && edge.metadata == resource
        })
    };
    let position = |name: &str| {
        active
            .iter()
            .position(|pass| pass == name)
            .unwrap_or_else(|| panic!("missing pass {name}"))
    };

    for stage in &stages {
        let next_bounce = position(&stage.name);
        let shade = position(&stage.shade_name);
        let resolver = position(&stage.nee_resolve_name);
        let dispatch = position(&stage.dispatch_name);
        let traversal = position(&stage.traversal_name);
        assert!(
            next_bounce < resolver,
            "{} precedes its resolver",
            stage.name
        );
        assert!(
            shade < resolver,
            "{} shade precedes its resolver",
            stage.name
        );
        assert!(
            resolver < dispatch,
            "{} resolver precedes next dispatch",
            stage.name
        );
        assert!(
            dispatch < traversal,
            "{} dispatch precedes traversal",
            stage.name
        );
        assert_eq!(
            active
                .iter()
                .filter(|pass| *pass == &stage.nee_resolve_name)
                .count(),
            1,
            "each bounce registers exactly one resolver"
        );
        assert!(has_dependency(
            &stage.nee_resolve_name,
            &stage.name,
            inox_graphics::WAVEFRONT_SECONDARY_NEE_ID,
        ));
        assert!(has_dependency(
            &stage.nee_resolve_name,
            &stage.shade_name,
            WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
        ));
        assert!(has_dependency(
            &stage.dispatch_name,
            &stage.nee_resolve_name,
            inox_graphics::WAVEFRONT_SECONDARY_NEE_ID,
        ));

        let resolver_node = node(&stage.nee_resolve_name);
        assert!(resolver_node
            .metadata
            .reads
            .contains(&stage.bindings.source_ray_queue));
        assert!(resolver_node
            .metadata
            .reads
            .contains(&stage.bindings.source_hit_queue));
        assert!(resolver_node
            .metadata
            .reads
            .contains(&stage.bindings.source_hit_header));
        assert!(resolver_node
            .metadata
            .reads
            .contains(&stage.bindings.dispatch_args));
        assert!(resolver_node
            .metadata
            .writes
            .contains(&inox_graphics::WAVEFRONT_SECONDARY_NEE_ID));
        assert!(resolver_node
            .metadata
            .writes
            .contains(&WAVEFRONT_INDIRECT_ACCUMULATOR_ID));
    }

    let final_stage = stages.last().expect("fixed graph has eight bounce stages");
    let composite = position("ComputeWavefrontCompositePass");
    assert!(position(&final_stage.shade_name) < composite);
    assert!(position(&final_stage.nee_resolve_name) < composite);
    assert!(has_dependency(
        "ComputeWavefrontCompositePass",
        &final_stage.shade_name,
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    ));
    assert!(has_dependency(
        "ComputeWavefrontCompositePass",
        &final_stage.nee_resolve_name,
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    ));

    let visibility_node = node("ComputeWavefrontVisibilityPass");
    assert_eq!(
        active
            .iter()
            .filter(|pass| pass.as_str() == "ComputeWavefrontVisibilityPass")
            .count(),
        1,
        "primary reservoir visibility and AO execute once"
    );
    assert_eq!(
        active
            .iter()
            .filter(|pass| pass.as_str() == "ComputeWavefrontAoResolvePass")
            .count(),
        1,
        "primary AO resolve executes once"
    );
    assert!(visibility_node
        .metadata
        .reads
        .contains(&inox_graphics::WAVEFRONT_RESERVOIR_ID));
    assert!(visibility_node.metadata.reads.contains(&WAVEFRONT_AO_ID));
    assert!(visibility_node
        .metadata
        .writes
        .contains(&WAVEFRONT_DIRECT_ACCUMULATOR_ID));
    assert!(visibility_node.metadata.writes.contains(&WAVEFRONT_AO_ID));
    assert!(!visibility_node
        .metadata
        .reads
        .contains(&inox_graphics::WAVEFRONT_SECONDARY_NEE_ID));
    assert!(!visibility_node
        .metadata
        .writes
        .contains(&WAVEFRONT_INDIRECT_ACCUMULATOR_ID));
}

#[test]
fn surface_primary_graph_contract_covers_shared_gbuffer_resources() {
    let world = generate_uid_from_type::<RayPackedData>();
    let material = generate_uid_from_type::<RadiancePackedData>();
    let auxiliary = generate_uid_from_type::<ThroughputPackedData>();
    let graph = production_graph();
    let node = |name: &str| {
        graph
            .nodes()
            .iter()
            .find(|node| node.id == name)
            .unwrap_or_else(|| panic!("missing graph node {name}"))
    };
    let surface = node("ComputeWavefrontSurfacePass");
    let primary = node("ComputeWavefrontPrimaryPass");
    assert_eq!(surface.metadata.writes, vec![world, material, auxiliary]);
    assert_eq!(
        primary.metadata.reads,
        vec![world, material, auxiliary, WAVEFRONT_SCENE_ID]
    );
    for resource in [world, material, auxiliary] {
        assert!(graph.dependencies().iter().any(|dependency| {
            dependency.predecessor == "ComputeWavefrontSurfacePass"
                && dependency.successor == "ComputeWavefrontPrimaryPass"
                && dependency.metadata == resource
        }));
    }
    assert!(node("ComputeWavefrontTransparencyPass")
        .metadata
        .reads
        .contains(&material));
    assert!(node("ComputeWavefrontDirectCandidatesPass")
        .metadata
        .reads
        .contains(&world));
}

#[test]
fn surface_primary_edge_mutation_fails_graph_validation() {
    let graph = production_graph();
    let edge = graph
        .dependencies()
        .iter()
        .find(|dependency| {
            dependency.predecessor == "ComputeWavefrontSurfacePass"
                && dependency.successor == "ComputeWavefrontPrimaryPass"
        })
        .expect("missing surface-to-primary dependency");
    let mut moved = graph.dependencies().to_vec();
    let replacement = inox_graph::Dependency::new(
        "ComputeWavefrontSurfacePass".to_owned(),
        "ComputeWavefrontPrimaryPass".to_owned(),
        WAVEFRONT_PRIMARY_QUEUE_ID,
    );
    let index = moved
        .iter()
        .position(|candidate| candidate == edge)
        .unwrap();
    moved[index] = replacement;
    let invalid = inox_graph::Graph::from_parts(graph.nodes().to_vec(), moved);
    assert!(
        invalid.validate_pass_resources().is_err(),
        "moved edge must fail validation"
    );

    let mut removed = graph.dependencies().to_vec();
    removed.retain(|candidate| {
        !(candidate.predecessor == "ComputeWavefrontSurfacePass"
            && candidate.successor == "ComputeWavefrontPrimaryPass")
    });
    let invalid = inox_graph::Graph::from_parts(graph.nodes().to_vec(), removed);
    assert!(
        invalid.dependencies().iter().all(|candidate| {
            !(candidate.predecessor == "ComputeWavefrontSurfacePass"
                && candidate.successor == "ComputeWavefrontPrimaryPass")
        }),
        "surface-to-primary edge removal must be observable"
    );
    assert_ne!(
        invalid.dependencies(),
        graph.dependencies(),
        "removing the surface-to-primary handoff must change the validated graph"
    );
}

#[test]
fn wavefront_graph_contract_connects_queues_headers_and_dispatch_resources() {
    let primary = wavefront_primary_bindings();
    assert_eq!(primary.ray_queue, WAVEFRONT_PRIMARY_QUEUE_ID);
    assert_eq!(
        primary.ray_header,
        inox_graphics::WAVEFRONT_PRIMARY_HEADER_ID
    );
    assert_eq!(
        primary.dispatch_args,
        inox_graphics::WAVEFRONT_DISPATCH_ARGS_ID
    );
    let primary_shade = wavefront_primary_shade_bindings();
    assert_eq!(primary_shade.ray_queue, primary.ray_queue);
    assert_eq!(primary_shade.ray_header, primary.ray_header);
    assert_eq!(primary_shade.hit_queue, primary.hit_queue);
    assert_eq!(primary_shade.hit_header, primary.hit_header);
    assert_eq!(primary_shade.dispatch_args, WAVEFRONT_HIT_DISPATCH_ARGS_ID);
    assert_eq!(primary.hit_queue, WAVEFRONT_HIT_QUEUE_ID);
    assert_eq!(primary.hit_header, WAVEFRONT_HIT_HEADER_ID);

    let mut source_queue = WAVEFRONT_PRIMARY_QUEUE_ID;
    let mut source_header = inox_graphics::WAVEFRONT_PRIMARY_HEADER_ID;
    let mut source_dispatch = WAVEFRONT_HIT_DISPATCH_ARGS_ID;
    for index in 1..=8 {
        let stage = wavefront_bounce_stage(index, source_queue, source_dispatch);
        assert_eq!(stage.bindings.source_ray_queue, source_queue);
        assert_eq!(stage.bindings.source_hit_queue, WAVEFRONT_HIT_QUEUE_ID);
        assert_eq!(stage.bindings.source_hit_header, WAVEFRONT_HIT_HEADER_ID);
        assert_eq!(stage.bindings.dispatch_args, source_dispatch);
        assert_eq!(
            stage.traversal_bindings.ray_queue,
            stage.bindings.destination_ray_queue
        );
        assert_eq!(
            stage.traversal_bindings.ray_header,
            stage.bindings.destination_ray_header
        );
        assert_eq!(
            stage.traversal_bindings.dispatch_args,
            stage.destination_dispatch_args
        );
        assert_eq!(stage.traversal_bindings.hit_queue, WAVEFRONT_HIT_QUEUE_ID);
        assert_eq!(stage.traversal_bindings.hit_header, WAVEFRONT_HIT_HEADER_ID);
        assert_eq!(
            stage.shade_bindings.ray_queue,
            stage.bindings.source_ray_queue
        );
        assert_eq!(stage.shade_bindings.ray_header, source_header);
        assert_eq!(
            stage.shade_bindings.hit_queue,
            stage.bindings.source_hit_queue
        );
        assert_eq!(
            stage.shade_bindings.hit_header,
            stage.bindings.source_hit_header
        );
        assert_eq!(
            stage.shade_bindings.dispatch_args,
            stage.bindings.dispatch_args
        );
        source_queue = stage.bindings.destination_ray_queue;
        source_header = stage.bindings.destination_ray_header;
        source_dispatch = WAVEFRONT_HIT_DISPATCH_ARGS_ID;
    }

    let auxiliary = wavefront_auxiliary_bindings();
    assert_eq!(auxiliary.transparent_queue, WAVEFRONT_TRANSPARENT_QUEUE_ID);
    assert_eq!(
        auxiliary.transparent_header,
        WAVEFRONT_TRANSPARENT_HEADER_ID
    );
    assert_eq!(auxiliary.ao_state, WAVEFRONT_AO_ID);
}

#[test]
fn transparency_resolve_uses_gpu_count_dispatch_handoff() {
    let graph = production_graph();
    let node = |name: &str| {
        graph
            .nodes()
            .iter()
            .find(|node| node.id == name)
            .unwrap_or_else(|| panic!("missing graph node {name}"))
    };
    let transparency = node("ComputeWavefrontTransparencyPass");
    let dispatch = node("ComputeWavefrontTransparencyDispatchPass");
    let resolve = node("ComputeWavefrontTransparencyResolvePass");
    assert!(transparency
        .metadata
        .writes
        .contains(&WAVEFRONT_TRANSPARENT_HEADER_ID));
    assert!(dispatch
        .metadata
        .reads
        .contains(&WAVEFRONT_TRANSPARENT_HEADER_ID));
    assert!(dispatch
        .metadata
        .writes
        .contains(&WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID));
    assert!(resolve
        .metadata
        .reads
        .contains(&WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID));
    assert!(resolve
        .metadata
        .reads
        .contains(&WAVEFRONT_TRANSPARENT_HEADER_ID));
    assert!(resolve
        .metadata
        .reads
        .contains(&WAVEFRONT_TRANSPARENT_QUEUE_ID));
    assert!(resolve
        .metadata
        .writes
        .contains(&inox_graphics::WAVEFRONT_FINAL_ACCUMULATOR_ID));

    for (predecessor, successor, resource) in [
        (
            "ComputeWavefrontTransparencyPass",
            "ComputeWavefrontTransparencyDispatchPass",
            WAVEFRONT_TRANSPARENT_HEADER_ID,
        ),
        (
            "ComputeWavefrontTransparencyDispatchPass",
            "ComputeWavefrontTransparencyResolvePass",
            WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
        ),
        (
            "ComputeWavefrontTransparencyPass",
            "ComputeWavefrontTransparencyResolvePass",
            WAVEFRONT_TRANSPARENT_QUEUE_ID,
        ),
        (
            "ComputeWavefrontTransparencyPass",
            "ComputeWavefrontTransparencyResolvePass",
            WAVEFRONT_TRANSPARENT_HEADER_ID,
        ),
    ] {
        assert!(graph.dependencies().iter().any(|dependency| {
            dependency.predecessor == predecessor
                && dependency.successor == successor
                && dependency.metadata == resource
        }));
    }

    let validation = graph
        .validate_pass_resources()
        .expect("transparency dispatch graph must validate");
    let position = |name: &str| {
        validation
            .order
            .iter()
            .position(|pass| pass == name)
            .unwrap_or_else(|| panic!("missing pass {name} from validated graph"))
    };
    assert!(
        position("ComputeWavefrontTransparencyPass")
            < position("ComputeWavefrontTransparencyDispatchPass")
    );
    assert!(
        position("ComputeWavefrontTransparencyDispatchPass")
            < position("ComputeWavefrontTransparencyResolvePass")
    );

    let registrations = production_pass_registrations();
    assert!(registrations.iter().any(|registration| {
        registration.constructs_pipelines()
            && registration
                .passes
                .iter()
                .any(|pass| pass.id == "ComputeWavefrontTransparencyDispatchPass" && pass.enabled)
    }));

    let resolve_source =
        include_str!("../../../graphics/src/passes/compute_wavefront_transparency.rs");
    let resolve_impl = resolve_source
        .split("impl Pass for ComputeWavefrontTransparencyResolvePass")
        .nth(1)
        .expect("transparency resolver implementation must exist");
    assert!(resolve_impl.contains(".dispatch_indirect("));
    assert!(
        !resolve_impl.contains("self.queue.read().unwrap().len()"),
        "resolve dispatch must not use allocated queue capacity"
    );
}

#[test]
fn production_graph_is_validated_before_concrete_registration_order() {
    let validation = validate_production_graph().expect("production graph must validate");
    let active = active_pass_names();
    assert_eq!(validation.order, active);

    let graph = production_graph();
    let edge = |predecessor: &str, successor: &str, resource| {
        graph
            .dependencies()
            .iter()
            .find(|dependency| {
                dependency.predecessor == predecessor
                    && dependency.successor == successor
                    && dependency.metadata == resource
            })
            .unwrap_or_else(|| panic!("missing graph edge {predecessor} -> {successor}"))
    };
    edge(
        "ComputeWavefrontDirectCandidatesPass",
        "ComputeWavefrontAoResolvePass",
        WAVEFRONT_AO_ID,
    );
    edge(
        "ComputeWavefrontDispatchPass",
        "ComputeWavefrontTraversalPass",
        inox_graphics::WAVEFRONT_DISPATCH_ARGS_ID,
    );
    edge(
        "ComputeWavefrontHitDispatchPass",
        "ComputeWavefrontBounce1Shade",
        WAVEFRONT_HIT_DISPATCH_ARGS_ID,
    );
    edge(
        "ComputeWavefrontAoResolvePass",
        "ComputeWavefrontVisibilityPass",
        WAVEFRONT_AO_ID,
    );
    edge(
        "ComputeWavefrontVisibilityPass",
        "ComputeWavefrontCompositePass",
        WAVEFRONT_DIRECT_ACCUMULATOR_ID,
    );
    let stages = inox_graphics::wavefront_bounce_stages();
    let final_stage = stages
        .last()
        .expect("production graph requires a final wavefront bounce");
    edge(
        &final_stage.shade_name,
        "ComputeWavefrontCompositePass",
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    );
    edge(
        "ComputeWavefrontTransparencyResolvePass",
        "ComputeWavefrontCompositePass",
        inox_graphics::WAVEFRONT_FINAL_ACCUMULATOR_ID,
    );

    let history_id = inox_graphics::WAVEFRONT_DENOISE_HISTORY_ID;
    let temporal = graph
        .nodes()
        .iter()
        .find(|node| node.id == "ComputeWavefrontDenoiseTemporalPass")
        .expect("temporal denoiser node must exist");
    let bilateral = graph
        .nodes()
        .iter()
        .find(|node| node.id == "ComputeWavefrontDenoiseBilateralPass")
        .expect("bilateral denoiser node must exist");
    assert!(temporal.metadata.reads.contains(&history_id));
    assert!(temporal.metadata.writes.contains(&history_id));
    assert!(bilateral.metadata.reads.contains(&history_id));
    assert!(bilateral
        .metadata
        .writes
        .contains(&inox_graphics::WAVEFRONT_FINAL_ACCUMULATOR_ID));
    edge(
        "ComputeWavefrontDenoiseTemporalPass",
        "ComputeWavefrontDenoiseBilateralPass",
        history_id,
    );
}

#[test]
fn reduced_storage_graph_keeps_an_enabled_upscaled_producer_for_finalize() {
    let registrations = production_pass_registrations_with_wavefront(false);
    let graph = inox_viewer::viewer::production_graph_with_wavefront(false);
    let validation = graph
        .validate_pass_resources()
        .expect("reduced-storage graph must validate");
    let producer = graph
        .nodes()
        .iter()
        .find(|node| {
            node.enabled
                && node
                    .metadata
                    .writes
                    .contains(&WAVEFRONT_UPSCALED_ACCUMULATOR_ID)
        })
        .expect("reduced-storage graph must produce Finalize's upscaled accumulator");
    let finalize_edge = graph.dependencies().iter().find(|dependency| {
        dependency.successor == "FinalizePass"
            && dependency.metadata == WAVEFRONT_UPSCALED_ACCUMULATOR_ID
    });

    assert_eq!(
        finalize_edge.map(|edge| edge.predecessor.as_str()),
        Some(producer.id.as_str())
    );
    assert!(validation.order.contains(&producer.id));
    assert!(validation.order.contains(&"FinalizePass".to_owned()));
    assert!(!validation.order.contains(&"ComputeGBufferPass".to_owned()));
    assert!(registrations.iter().any(|registration| {
        registration.constructs_pipelines()
            && registration.passes.iter().any(|pass| {
                pass.enabled
                    && pass
                        .metadata
                        .writes
                        .contains(&WAVEFRONT_UPSCALED_ACCUMULATOR_ID)
            })
    }));
}

#[test]
fn storage_profiles_keep_a_complete_producer_chain_for_finalize() {
    for storage_budget in [4, 6, 8] {
        let registrations = production_pass_registrations_with_storage_budget(storage_budget);
        let graph = production_graph_with_storage_budget(storage_budget);
        let validation = graph
            .validate_pass_resources()
            .unwrap_or_else(|error| panic!("{storage_budget}-buffer graph failed: {error}"));
        let active = registrations
            .iter()
            .flat_map(|registration| registration.passes.iter())
            .filter(|pass| pass.enabled)
            .map(|pass| pass.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(active, validation.order);

        let upscaled_producer = graph
            .nodes()
            .iter()
            .find(|node| {
                node.enabled
                    && node
                        .metadata
                        .writes
                        .contains(&WAVEFRONT_UPSCALED_ACCUMULATOR_ID)
            })
            .expect("every profile must produce Finalize's upscaled accumulator");
        assert!(graph.dependencies().iter().any(|edge| {
            edge.predecessor == upscaled_producer.id
                && edge.successor == "FinalizePass"
                && edge.metadata == WAVEFRONT_UPSCALED_ACCUMULATOR_ID
        }));
        assert!(!active.contains(&"ComputeGBufferPass".to_owned()));

        if storage_budget < 8 {
            assert!(active.contains(&"ComputeWavefrontLowStorageSurfacePass".to_owned()));
            assert!(active.contains(&"ComputeWavefrontLowStoragePathPass".to_owned()));
            assert!(!active.contains(&"ComputeWavefrontSurfacePass".to_owned()));
            assert!(!active.contains(&"VisibilityBufferPass".to_owned()));
            assert!(!active.contains(&"ComputeWavefrontPrimaryPass".to_owned()));
            let low_path = graph
                .nodes()
                .iter()
                .find(|node| node.id == "ComputeWavefrontLowStoragePathPass")
                .unwrap();
            assert!(low_path.metadata.reads.contains(&WAVEFRONT_SCENE_ID));
            assert!(graph.dependencies().iter().any(|edge| {
                edge.predecessor == "ComputeWavefrontLowStorageSurfacePass"
                    && edge.successor == "ComputeWavefrontLowStoragePathPass"
                    && edge.metadata == inox_graphics::WAVEFRONT_SURFACE_RECORDS_ID
            }));
            assert!(low_path
                .metadata
                .writes
                .contains(&inox_graphics::WAVEFRONT_FINAL_ACCUMULATOR_ID));
            assert!(graph.dependencies().iter().any(|edge| {
                edge.predecessor == "ComputeWavefrontLowStoragePathPass"
                    && edge.successor == "ComputeWavefrontDenoiseTemporalPass"
                    && edge.metadata == inox_graphics::WAVEFRONT_FINAL_ACCUMULATOR_ID
            }));
        } else {
            assert!(active.contains(&"ComputeWavefrontPrimaryPass".to_owned()));
            assert!(!active.contains(&"ComputeWavefrontLowStoragePathPass".to_owned()));
        }
    }
}

#[test]
fn production_pass_contract_keeps_dependencies_and_reconstruction_tail_ordered() {
    let active = active_pass_names();
    let position = |name: &str| active.iter().position(|pass| pass == name).unwrap();
    assert!(position("DepthFirstPass") < position("VisibilityBufferPass"));
    assert!(
        position("ComputeWavefrontSurfacePass") < position("ComputeWavefrontDirectCandidatesPass")
    );
    assert!(
        position("ComputeWavefrontDirectCandidatesPass")
            < position("ComputeWavefrontVisibilityPass")
    );
    assert!(position("ComputeWavefrontVisibilityPass") < position("ComputeWavefrontCompositePass"));
    assert!(position("ComputeWavefrontCompositePass") < position("FinalizePass"));
    assert!(position("ComputeWavefrontUpscalePass") < position("FinalizePass"));
    assert!(
        position("ComputeWavefrontTransparencyPass")
            < position("ComputeWavefrontTransparencyResolvePass")
    );
    assert!(position("ComputeWavefrontAoResolvePass") < position("ComputeWavefrontCompositePass"));
}
