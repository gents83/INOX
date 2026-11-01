#[cfg(not(target_arch = "wasm32"))]
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

#[cfg(not(target_arch = "wasm32"))]
const NATIVE_CORNELL_SAMPLE_CHECK_INTERVAL: u32 = 8;

use inox_core::{define_plugin, ContextRc, Plugin, SystemUID, WindowSystem};
use inox_graph::{Dependency, Graph, GraphError, GraphValidation, Node, PassResources};

#[cfg(not(target_arch = "wasm32"))]
use inox_graphics::{
    report_cornell_algorithm_diagnostics, report_cornell_image_diagnostics,
    report_cornell_sample_progress, report_wavefront_queue_diagnostics, DrawPreparationResults,
    ACTIVE_INSTANCE_DATA_ID, DRAW_PREPARATION_RESULT_BUFFER_ID, MESHLETS_COUNT_ID,
};
use inox_graphics::{
    wavefront_auxiliary_bindings, wavefront_bounce_stages, BlitPass, CommandsPass,
    ComputeDiffuseLightingPass, ComputeGBufferPass, ComputeIndirectBouncePass,
    ComputeIndirectSetupPass, ComputeInstancesPass, ComputeShadowAOPass,
    ComputeSpecularLightingPass, ComputeWavefrontAoResolvePass, ComputeWavefrontCompositePass,
    ComputeWavefrontDenoisePass, ComputeWavefrontDirectCandidatesPass,
    ComputeWavefrontDispatchPass, ComputeWavefrontLowStoragePathPass,
    ComputeWavefrontLowStorageSurfacePass, ComputeWavefrontNeeResolvePass,
    ComputeWavefrontNextBouncePass, ComputeWavefrontPrimaryPass, ComputeWavefrontShadePass,
    ComputeWavefrontSurfacePass, ComputeWavefrontTransparencyPass,
    ComputeWavefrontTransparencyResolvePass, ComputeWavefrontTraversalPass,
    ComputeWavefrontUpscalePass, ComputeWavefrontVisibilityPass, CullingPass, DebugOptions,
    DebugPass, DepthFirstPass, DepthPyramidPass, FinalizePass, RadiancePackedData, RayPackedData,
    ThroughputPackedData, VisibilityBufferPass, WavefrontBounceBindingIds,
    WavefrontQueueBindingIds, WireframePass, WAVEFRONT_AO_ID, WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
    WAVEFRONT_DISPATCH_ARGS_ID, WAVEFRONT_FINAL_ACCUMULATOR_ID, WAVEFRONT_HIT_DISPATCH_ARGS_ID,
    WAVEFRONT_HIT_HEADER_ID, WAVEFRONT_HIT_QUEUE_ID, WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    WAVEFRONT_NEXT2_DISPATCH_ARGS_ID, WAVEFRONT_NEXT2_HEADER_ID, WAVEFRONT_NEXT2_QUEUE_ID,
    WAVEFRONT_NEXT3_DISPATCH_ARGS_ID, WAVEFRONT_NEXT3_HEADER_ID, WAVEFRONT_NEXT3_QUEUE_ID,
    WAVEFRONT_NEXT_DISPATCH_ARGS_ID, WAVEFRONT_NEXT_HEADER_ID, WAVEFRONT_NEXT_QUEUE_ID,
    WAVEFRONT_PRIMARY_HEADER_ID, WAVEFRONT_PRIMARY_QUEUE_ID, WAVEFRONT_RESERVOIR_ID,
    WAVEFRONT_SCENE_ID, WAVEFRONT_SECONDARY_NEE_ID, WAVEFRONT_SURFACE_RECORDS_ID,
    WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID, WAVEFRONT_UPSCALED_ACCUMULATOR_ID, WIREFRAME_PASS_NAME,
};
use inox_platform::Window;
#[cfg(target_arch = "wasm32")]
use inox_render::signal_browser_smoke_marker;
use inox_render::{
    rendering_system::RenderingSystem, update_system::UpdateSystem, FrameDimensions, GPULight,
    GPUMaterial, GPUTexture, Pass, RenderContext, RenderContextRc, RenderPass,
    RenderTargetResolution, Renderer, RendererRw, TextureFormat, TextureUsage, DEFAULT_HEIGHT,
    DEFAULT_WIDTH,
};
#[cfg(not(target_arch = "wasm32"))]
use inox_render::{
    AsBinding, DrawIndexedCommand, GPUInstance, GPUTransform, SceneTableKind,
    CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS, INSTANCE_DATA_ID,
};
use inox_resources::ConfigBase;
use inox_scene::{ObjectSystem, ScriptSystem};
use inox_serialize::{read_from_file, SerializationType};
use inox_ui::{UIPass, UISystem, UI_PASS_NAME};
use inox_uid::{generate_uid_from_type, Uid};

#[cfg(not(target_arch = "wasm32"))]
use crate::widgets::info::apply_reference_quality;
use crate::{config::Config, systems::viewer_system::ViewerSystem};

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "tests.rs"]
mod tests;

const ADD_UI_PASS: bool = true;
const DEBUG_OPTIONS: DebugOptions = DebugOptions::disabled();

const MAX_NUM_LIGHTS: usize = 512;
const MAX_NUM_TEXTURES: usize = 2048;
const MAX_NUM_MATERIALS: usize = 256;
#[cfg(not(target_arch = "wasm32"))]
const NATIVE_CORNELL_GEOMETRY_DIAGNOSTIC_FRAME_LIMIT: u32 = 4;

pub type ProductionPassFactory = fn(&ContextRc, &RenderContextRc);

/// Generic graph metadata exposed under the legacy viewer names for source
/// compatibility. Factories remain viewer-specific; nodes and edges do not.
pub type ProductionPassMetadata = Node<String, PassResources<Uid>>;
pub type ProductionGraphDependency = Dependency<String, Uid>;

pub struct ProductionPassRegistration {
    pub passes: Vec<ProductionPassMetadata>,
    pub dependencies: Vec<ProductionGraphDependency>,
    factory: ProductionPassFactory,
    /// Disabled legacy passes still register for compatibility, but a
    /// capability-gated wavefront registration must not construct pipelines.
    construct: bool,
}

impl ProductionPassRegistration {
    pub fn constructs_pipelines(&self) -> bool {
        self.construct
    }

    fn new_with_construction(
        names: impl IntoIterator<Item = String>,
        enabled: bool,
        factory: ProductionPassFactory,
        dependencies: Vec<ProductionGraphDependency>,
        construct: bool,
    ) -> Self {
        Self {
            passes: names
                .into_iter()
                .map(|name| production_pass_node(name, enabled))
                .collect(),
            dependencies,
            factory,
            construct,
        }
    }
}

fn dependency(pass: &str, predecessor: &str, resource: Uid) -> ProductionGraphDependency {
    Dependency::new(predecessor.to_owned(), pass.to_owned(), resource)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductionConstructionRecord {
    pub pass: String,
    pub enabled: bool,
    pub resources: Vec<Uid>,
}

fn wavefront_gbuffer_resource_ids() -> [Uid; 3] {
    // These are the type-derived IDs used by the concrete surface, primary,
    // transparency, and direct-candidate bindings. Keeping the graph on the
    // same IDs makes the packed G-buffer handoff explicit and verifiable.
    [
        generate_uid_from_type::<RayPackedData>(),
        generate_uid_from_type::<RadiancePackedData>(),
        generate_uid_from_type::<ThroughputPackedData>(),
    ]
}

fn production_pass_node(name: String, enabled: bool) -> ProductionPassMetadata {
    let auxiliary = wavefront_auxiliary_bindings();
    let [gbuffer_world, gbuffer_material, gbuffer_auxiliary] = wavefront_gbuffer_resource_ids();
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    match name.as_str() {
        "ComputeWavefrontSurfacePass" => {
            writes.extend([gbuffer_world, gbuffer_material, gbuffer_auxiliary]);
        }
        "ComputeWavefrontLowStorageSurfacePass" => {
            reads.push(WAVEFRONT_SCENE_ID);
            writes.extend([
                gbuffer_world,
                gbuffer_material,
                WAVEFRONT_SURFACE_RECORDS_ID,
            ]);
        }
        "ComputeWavefrontLowStoragePathPass" => {
            reads.extend([
                WAVEFRONT_SURFACE_RECORDS_ID,
                WAVEFRONT_SCENE_ID,
                inox_graphics::WAVEFRONT_DENOISE_HISTORY_ID,
            ]);
            writes.push(WAVEFRONT_FINAL_ACCUMULATOR_ID);
        }
        "ComputeWavefrontTransparencyPass" => {
            reads.push(gbuffer_material);
            writes.extend([auxiliary.transparent_queue, auxiliary.transparent_header]);
        }
        "ComputeWavefrontTransparencyDispatchPass" => {
            reads.push(auxiliary.transparent_header);
            writes.push(WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID);
        }
        "ComputeWavefrontTransparencyResolvePass" => {
            reads.extend([
                auxiliary.transparent_queue,
                auxiliary.transparent_header,
                WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
            ]);
            writes.push(WAVEFRONT_FINAL_ACCUMULATOR_ID);
        }
        "ComputeWavefrontDirectCandidatesPass" => {
            reads.extend([gbuffer_world, gbuffer_material]);
            writes.extend([
                WAVEFRONT_RESERVOIR_ID,
                WAVEFRONT_AO_ID,
                inox_graphics::WAVEFRONT_DIRECT_ACCUMULATOR_ID,
            ]);
        }
        "ComputeWavefrontAoResolvePass" => {
            reads.push(WAVEFRONT_AO_ID);
            writes.push(WAVEFRONT_AO_ID);
        }
        "ComputeWavefrontVisibilityPass" => {
            reads.extend([
                gbuffer_world,
                gbuffer_material,
                WAVEFRONT_RESERVOIR_ID,
                WAVEFRONT_AO_ID,
                inox_graphics::WAVEFRONT_DIRECT_ACCUMULATOR_ID,
            ]);
            writes.extend([
                inox_graphics::WAVEFRONT_DIRECT_ACCUMULATOR_ID,
                WAVEFRONT_AO_ID,
            ]);
        }
        "ComputeWavefrontCompositePass" => {
            reads.extend([
                WAVEFRONT_FINAL_ACCUMULATOR_ID,
                inox_graphics::WAVEFRONT_DIRECT_ACCUMULATOR_ID,
                WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
            ]);
            writes.push(WAVEFRONT_FINAL_ACCUMULATOR_ID);
        }
        "ComputeWavefrontDenoiseTemporalPass" => {
            reads.extend([
                WAVEFRONT_FINAL_ACCUMULATOR_ID,
                inox_graphics::WAVEFRONT_DENOISE_HISTORY_ID,
            ]);
            writes.extend([
                WAVEFRONT_FINAL_ACCUMULATOR_ID,
                inox_graphics::WAVEFRONT_DENOISE_HISTORY_ID,
            ]);
        }
        "ComputeWavefrontDenoiseBilateralPass" => {
            reads.push(inox_graphics::WAVEFRONT_DENOISE_HISTORY_ID);
            writes.push(WAVEFRONT_FINAL_ACCUMULATOR_ID);
        }
        "ComputeWavefrontUpscalePass" => {
            reads.push(WAVEFRONT_FINAL_ACCUMULATOR_ID);
            writes.push(WAVEFRONT_UPSCALED_ACCUMULATOR_ID);
        }
        "FinalizePass" => {
            reads.push(WAVEFRONT_UPSCALED_ACCUMULATOR_ID);
        }
        "ComputeWavefrontPrimaryPass" => {
            reads.extend([
                gbuffer_world,
                gbuffer_material,
                gbuffer_auxiliary,
                WAVEFRONT_SCENE_ID,
            ]);
            writes.extend([WAVEFRONT_PRIMARY_QUEUE_ID, WAVEFRONT_PRIMARY_HEADER_ID]);
        }
        "ComputeWavefrontDispatchPass" => {
            reads.push(WAVEFRONT_PRIMARY_HEADER_ID);
            writes.push(WAVEFRONT_DISPATCH_ARGS_ID);
        }
        "ComputeWavefrontTraversalPass" => {
            reads.extend([
                WAVEFRONT_PRIMARY_QUEUE_ID,
                WAVEFRONT_PRIMARY_HEADER_ID,
                WAVEFRONT_DISPATCH_ARGS_ID,
            ]);
            writes.extend([WAVEFRONT_HIT_QUEUE_ID, WAVEFRONT_HIT_HEADER_ID]);
        }
        "ComputeWavefrontHitDispatchPass" => {
            reads.push(WAVEFRONT_HIT_HEADER_ID);
            writes.push(WAVEFRONT_HIT_DISPATCH_ARGS_ID);
        }
        _ => {
            if let Some(stage) = wavefront_bounce_stages().into_iter().find(|stage| {
                name == stage.name
                    || name == stage.dispatch_name
                    || name == stage.traversal_name
                    || name == stage.hit_dispatch_name
                    || name == stage.shade_name
                    || name == stage.nee_resolve_name
            }) {
                if name == stage.name {
                    reads.extend([
                        stage.bindings.source_ray_queue,
                        stage.bindings.source_hit_queue,
                        stage.bindings.source_hit_header,
                        stage.bindings.dispatch_args,
                        WAVEFRONT_SCENE_ID,
                        WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
                    ]);
                    writes.extend([
                        stage.bindings.destination_ray_queue,
                        stage.bindings.destination_ray_header,
                        WAVEFRONT_SECONDARY_NEE_ID,
                        WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
                    ]);
                } else if name == stage.shade_name {
                    reads.extend([
                        stage.shade_bindings.ray_queue,
                        stage.shade_bindings.ray_header,
                        stage.shade_bindings.hit_queue,
                        stage.shade_bindings.hit_header,
                        stage.shade_bindings.dispatch_args,
                        WAVEFRONT_SCENE_ID,
                    ]);
                    writes.push(WAVEFRONT_INDIRECT_ACCUMULATOR_ID);
                } else if name == stage.nee_resolve_name {
                    reads.extend([
                        stage.bindings.source_ray_queue,
                        stage.bindings.source_hit_queue,
                        stage.bindings.source_hit_header,
                        stage.bindings.dispatch_args,
                        WAVEFRONT_SCENE_ID,
                        WAVEFRONT_SECONDARY_NEE_ID,
                        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
                        WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
                    ]);
                    writes.extend([
                        WAVEFRONT_SECONDARY_NEE_ID,
                        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
                        WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
                    ]);
                } else if name == stage.dispatch_name {
                    // The NEE record is a sequencing token: dispatch cannot
                    // begin the next traversal until this stage consumes it.
                    reads.extend([
                        stage.bindings.destination_ray_header,
                        WAVEFRONT_SECONDARY_NEE_ID,
                    ]);
                    writes.push(stage.destination_dispatch_args);
                } else if name == stage.traversal_name {
                    reads.extend([
                        stage.traversal_bindings.ray_queue,
                        stage.traversal_bindings.ray_header,
                        stage.traversal_bindings.dispatch_args,
                    ]);
                    writes.extend([WAVEFRONT_HIT_QUEUE_ID, WAVEFRONT_HIT_HEADER_ID]);
                } else if name == stage.hit_dispatch_name {
                    reads.push(WAVEFRONT_HIT_HEADER_ID);
                    writes.push(WAVEFRONT_HIT_DISPATCH_ARGS_ID);
                }
            }
        }
    }
    Node::new(name, enabled, PassResources::new(reads, writes))
}

/// Construction inputs shared by the production factories and graph tests.
/// The bounce factory consumes `wavefront_bounce_stages()` directly; auxiliary
/// factories consume the same `wavefront_auxiliary_bindings()` values below.
pub fn production_construction_records() -> Vec<ProductionConstructionRecord> {
    production_construction_records_with_wavefront(true)
}

pub fn production_construction_records_with_wavefront(
    wavefront_layout_supported: bool,
) -> Vec<ProductionConstructionRecord> {
    production_construction_records_with_storage_budget(if wavefront_layout_supported {
        8
    } else {
        4
    })
}

pub fn production_construction_records_with_storage_budget(
    storage_budget: u32,
) -> Vec<ProductionConstructionRecord> {
    production_graph_with_storage_budget(storage_budget)
        .nodes()
        .iter()
        .map(|node| {
            let mut resources = node.metadata.reads.clone();
            resources.extend(node.metadata.writes.iter().copied());
            resources.sort_unstable();
            resources.dedup();
            ProductionConstructionRecord {
                pass: node.id.clone(),
                enabled: node.enabled,
                resources,
            }
        })
        .collect()
}

fn validate_construction_record(pass: &str, enabled: bool, resources: &[Uid]) {
    let graph = production_graph();
    let node = graph
        .nodes()
        .iter()
        .find(|node| node.id == pass)
        .unwrap_or_else(|| panic!("missing graph node for {pass}"));
    assert_eq!(node.enabled, enabled, "graph flag diverged for {pass}");
    for resource in resources {
        assert!(
            node.metadata
                .reads
                .iter()
                .chain(node.metadata.writes.iter())
                .any(|entry| entry == resource),
            "graph metadata is missing construction resource for {pass}"
        );
    }
}

/// The single production registration table. Its factories construct the
/// actual passes, while the same rows expose observed names, enabled flags,
/// and graph handoffs to integration tests.
pub fn production_pass_registrations() -> Vec<ProductionPassRegistration> {
    production_pass_registrations_with_storage_budget(8)
}

/// Compatibility wrapper for callers that still describe the full layout as a
/// boolean. A false value selects the verified four-buffer fallback.
pub fn production_pass_registrations_with_wavefront(
    wavefront_layout_supported: bool,
) -> Vec<ProductionPassRegistration> {
    production_pass_registrations_with_storage_budget(if wavefront_layout_supported {
        8
    } else {
        4
    })
}

/// Select the production graph for the negotiated four-, six-, or eight-buffer
/// profile. The low profiles use a packed-surface path with no queue-heavy
/// wavefront bindings.
pub fn production_pass_registrations_with_storage_budget(
    storage_budget: u32,
) -> Vec<ProductionPassRegistration> {
    match storage_budget {
        4 | 6 => reduced_storage_pass_registrations(),
        8 => full_wavefront_pass_registrations(),
        _ => panic!("unsupported wavefront storage budget: {storage_budget}"),
    }
}

fn full_wavefront_pass_registrations() -> Vec<ProductionPassRegistration> {
    let wavefront_layout_supported = true;
    let mut registrations = Vec::new();
    let add =
        |registrations: &mut Vec<ProductionPassRegistration>, names: &[&str], enabled, factory| {
            let is_wavefront = names
                .iter()
                .any(|name| name.starts_with("ComputeWavefront"));
            registrations.push(ProductionPassRegistration::new_with_construction(
                names.iter().map(|name| (*name).to_owned()),
                enabled && (!is_wavefront || wavefront_layout_supported),
                factory,
                Vec::new(),
                !is_wavefront || wavefront_layout_supported,
            ));
        };

    add(
        &mut registrations,
        &["DepthFirstPass", "DepthPyramidPass"],
        true,
        Viewer::create_depth_pyramid_pass,
    );
    add(
        &mut registrations,
        &["ComputeInstancesPass"],
        true,
        Viewer::create_instances_pass,
    );
    add(
        &mut registrations,
        &["CullingPass", "CommandsPass"],
        true,
        Viewer::create_culling_pass,
    );
    add(
        &mut registrations,
        &["VisibilityBufferPass"],
        true,
        Viewer::create_visibility_pass,
    );
    add(
        &mut registrations,
        &["ComputeGBufferPass"],
        false,
        Viewer::create_gbuffer_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontSurfacePass"],
        true,
        Viewer::create_wavefront_surface_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontTransparencyPass"],
        true,
        Viewer::create_wavefront_transparency_pass,
    );
    add(
        &mut registrations,
        &["ComputeShadowAOPass"],
        false,
        Viewer::create_shadow_ao_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontDirectCandidatesPass"],
        true,
        Viewer::create_wavefront_direct_candidates_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontAoResolvePass"],
        true,
        Viewer::create_wavefront_ao_resolve_pass,
    );
    add(
        &mut registrations,
        &["ComputeDiffuseLightingPass"],
        false,
        Viewer::create_diffuse_lighting_pass,
    );
    add(
        &mut registrations,
        &["ComputeSpecularLightingPass"],
        false,
        Viewer::create_specular_lighting_pass,
    );
    add(
        &mut registrations,
        &["ComputeIndirectSetupPass"],
        false,
        Viewer::create_indirect_setup_pass,
    );
    add(
        &mut registrations,
        &["ComputeIndirectBouncePass"],
        false,
        Viewer::create_indirect_bounce_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontPrimaryPass"],
        true,
        Viewer::create_wavefront_primary_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontDispatchPass"],
        true,
        Viewer::create_wavefront_dispatch_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontTraversalPass"],
        true,
        Viewer::create_wavefront_traversal_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontHitDispatchPass"],
        true,
        Viewer::create_wavefront_hit_dispatch_pass,
    );
    let mut ray_queue_producers = HashMap::from([(
        WAVEFRONT_PRIMARY_QUEUE_ID,
        "ComputeWavefrontPrimaryPass".to_owned(),
    )]);
    let mut previous_traversal = "ComputeWavefrontTraversalPass".to_owned();
    let mut previous_hit_dispatch = "ComputeWavefrontHitDispatchPass".to_owned();
    let mut previous_nee_resolve = None::<String>;
    let mut bounce_names = Vec::new();
    let mut bounce_dependencies = Vec::new();
    for stage in wavefront_bounce_stages() {
        bounce_names.extend([
            stage.name.clone(),
            stage.shade_name.clone(),
            stage.nee_resolve_name.clone(),
            stage.dispatch_name.clone(),
            stage.traversal_name.clone(),
            stage.hit_dispatch_name.clone(),
        ]);
        // Ping-pong ray queues mean the correct producer is the most recent
        // bounce that wrote each queue, not always the immediately prior pass.
        let source_ray_producer = ray_queue_producers
            .get(&stage.bindings.source_ray_queue)
            .cloned()
            .expect("every generated bounce source queue has a producer");
        if let Some(previous_nee_resolve) = previous_nee_resolve.as_ref() {
            bounce_dependencies.push(dependency(
                &stage.name,
                previous_nee_resolve,
                WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
            ));
        }
        bounce_dependencies.extend([
            dependency(
                &stage.name,
                &source_ray_producer,
                stage.bindings.source_ray_queue,
            ),
            dependency(
                &stage.name,
                &previous_traversal,
                stage.bindings.source_hit_queue,
            ),
            dependency(
                &stage.name,
                &previous_traversal,
                stage.bindings.source_hit_header,
            ),
            dependency(
                &stage.name,
                &previous_hit_dispatch,
                stage.bindings.dispatch_args,
            ),
            dependency(
                &stage.shade_name,
                &source_ray_producer,
                stage.shade_bindings.ray_queue,
            ),
            dependency(
                &stage.shade_name,
                &source_ray_producer,
                stage.shade_bindings.ray_header,
            ),
            dependency(
                &stage.shade_name,
                &previous_traversal,
                stage.shade_bindings.hit_queue,
            ),
            dependency(
                &stage.shade_name,
                &previous_traversal,
                stage.shade_bindings.hit_header,
            ),
            dependency(
                &stage.shade_name,
                &previous_hit_dispatch,
                stage.shade_bindings.dispatch_args,
            ),
            dependency(
                &stage.nee_resolve_name,
                &source_ray_producer,
                stage.bindings.source_ray_queue,
            ),
            dependency(
                &stage.nee_resolve_name,
                &previous_traversal,
                stage.bindings.source_hit_queue,
            ),
            dependency(
                &stage.nee_resolve_name,
                &previous_traversal,
                stage.bindings.source_hit_header,
            ),
            dependency(
                &stage.nee_resolve_name,
                &previous_hit_dispatch,
                stage.bindings.dispatch_args,
            ),
            dependency(
                &stage.nee_resolve_name,
                &stage.name,
                WAVEFRONT_SECONDARY_NEE_ID,
            ),
            dependency(
                &stage.nee_resolve_name,
                &stage.shade_name,
                WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
            ),
            dependency(
                &stage.dispatch_name,
                &stage.name,
                stage.bindings.destination_ray_header,
            ),
            dependency(
                &stage.dispatch_name,
                &stage.nee_resolve_name,
                WAVEFRONT_SECONDARY_NEE_ID,
            ),
            dependency(
                &stage.traversal_name,
                &stage.dispatch_name,
                stage.destination_dispatch_args,
            ),
            dependency(
                &stage.hit_dispatch_name,
                &stage.traversal_name,
                WAVEFRONT_HIT_HEADER_ID,
            ),
        ]);
        bounce_dependencies.push(dependency(
            &stage.nee_resolve_name,
            &stage.name,
            WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
        ));
        previous_nee_resolve = Some(stage.nee_resolve_name.clone());
        ray_queue_producers.insert(stage.bindings.destination_ray_queue, stage.name.clone());
        previous_traversal = stage.traversal_name;
        previous_hit_dispatch = stage.hit_dispatch_name;
    }
    registrations.push(ProductionPassRegistration::new_with_construction(
        bounce_names,
        wavefront_layout_supported,
        Viewer::create_wavefront_bounce_chain,
        bounce_dependencies,
        wavefront_layout_supported,
    ));
    add(
        &mut registrations,
        &["ComputeWavefrontVisibilityPass"],
        true,
        Viewer::create_wavefront_visibility_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontTransparencyDispatchPass"],
        true,
        Viewer::create_wavefront_transparency_dispatch_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontTransparencyResolvePass"],
        true,
        Viewer::create_wavefront_transparency_resolve_pass,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontCompositePass"],
        true,
        Viewer::create_wavefront_composite_pass,
    );
    add(
        &mut registrations,
        &[
            "ComputeWavefrontDenoiseTemporalPass",
            "ComputeWavefrontDenoiseBilateralPass",
        ],
        true,
        Viewer::create_wavefront_denoiser_passes,
    );
    add(
        &mut registrations,
        &["ComputeWavefrontUpscalePass"],
        true,
        Viewer::create_wavefront_upscale_pass,
    );
    add(
        &mut registrations,
        &["FinalizePass"],
        true,
        Viewer::create_finalize_pass,
    );
    add(
        &mut registrations,
        &["BlitPass"],
        true,
        Viewer::create_blit_pass,
    );

    let mut add_dependency = |pass: &str, predecessor: &str, resource: Uid| {
        registrations
            .iter_mut()
            .find(|registration| registration.passes.iter().any(|entry| entry.id == pass))
            .expect("production dependency references an unregistered pass")
            .dependencies
            .push(dependency(pass, predecessor, resource));
    };
    let [gbuffer_world, gbuffer_material, gbuffer_auxiliary] = wavefront_gbuffer_resource_ids();
    for resource in [gbuffer_world, gbuffer_material, gbuffer_auxiliary] {
        add_dependency(
            "ComputeWavefrontPrimaryPass",
            "ComputeWavefrontSurfacePass",
            resource,
        );
    }
    add_dependency(
        "ComputeWavefrontDirectCandidatesPass",
        "ComputeWavefrontSurfacePass",
        gbuffer_material,
    );
    add_dependency(
        "ComputeWavefrontDispatchPass",
        "ComputeWavefrontPrimaryPass",
        WAVEFRONT_PRIMARY_HEADER_ID,
    );
    add_dependency(
        "ComputeWavefrontTraversalPass",
        "ComputeWavefrontDispatchPass",
        WAVEFRONT_DISPATCH_ARGS_ID,
    );
    add_dependency(
        "ComputeWavefrontHitDispatchPass",
        "ComputeWavefrontTraversalPass",
        WAVEFRONT_HIT_HEADER_ID,
    );
    let auxiliary = wavefront_auxiliary_bindings();
    add_dependency(
        "ComputeWavefrontTransparencyDispatchPass",
        "ComputeWavefrontTransparencyPass",
        auxiliary.transparent_header,
    );
    add_dependency(
        "ComputeWavefrontTransparencyResolvePass",
        "ComputeWavefrontTransparencyPass",
        auxiliary.transparent_queue,
    );
    add_dependency(
        "ComputeWavefrontTransparencyResolvePass",
        "ComputeWavefrontTransparencyPass",
        auxiliary.transparent_header,
    );
    add_dependency(
        "ComputeWavefrontTransparencyResolvePass",
        "ComputeWavefrontTransparencyDispatchPass",
        WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
    );
    add_dependency(
        "ComputeWavefrontAoResolvePass",
        "ComputeWavefrontDirectCandidatesPass",
        auxiliary.ao_state,
    );
    add_dependency(
        "ComputeWavefrontVisibilityPass",
        "ComputeWavefrontDirectCandidatesPass",
        WAVEFRONT_RESERVOIR_ID,
    );
    add_dependency(
        "ComputeWavefrontVisibilityPass",
        "ComputeWavefrontAoResolvePass",
        WAVEFRONT_AO_ID,
    );
    let bounce_stages = wavefront_bounce_stages();
    let final_bounce = bounce_stages
        .last()
        .expect("production graph requires a final wavefront bounce");
    let final_bounce_shade = final_bounce.shade_name.clone();
    let final_bounce_nee_resolve = final_bounce.nee_resolve_name.clone();
    add_dependency(
        "ComputeWavefrontCompositePass",
        "ComputeWavefrontTransparencyResolvePass",
        WAVEFRONT_FINAL_ACCUMULATOR_ID,
    );
    add_dependency(
        "ComputeWavefrontCompositePass",
        "ComputeWavefrontVisibilityPass",
        inox_graphics::WAVEFRONT_DIRECT_ACCUMULATOR_ID,
    );
    add_dependency(
        "ComputeWavefrontCompositePass",
        &final_bounce_shade,
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    );
    add_dependency(
        "ComputeWavefrontCompositePass",
        &final_bounce_nee_resolve,
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    );
    add_dependency(
        "ComputeWavefrontDenoiseTemporalPass",
        "ComputeWavefrontCompositePass",
        WAVEFRONT_FINAL_ACCUMULATOR_ID,
    );
    add_dependency(
        "ComputeWavefrontDenoiseBilateralPass",
        "ComputeWavefrontDenoiseTemporalPass",
        inox_graphics::WAVEFRONT_DENOISE_HISTORY_ID,
    );
    add_dependency(
        "ComputeWavefrontUpscalePass",
        "ComputeWavefrontDenoiseBilateralPass",
        WAVEFRONT_FINAL_ACCUMULATOR_ID,
    );
    if wavefront_layout_supported {
        add_dependency(
            "FinalizePass",
            "ComputeWavefrontUpscalePass",
            WAVEFRONT_UPSCALED_ACCUMULATOR_ID,
        );
    }

    registrations
}

fn reduced_storage_pass_registrations() -> Vec<ProductionPassRegistration> {
    let active_order = [
        "ComputeWavefrontLowStorageSurfacePass",
        "ComputeWavefrontLowStoragePathPass",
        "ComputeWavefrontDenoiseTemporalPass",
        "ComputeWavefrontDenoiseBilateralPass",
        "ComputeWavefrontUpscalePass",
        "FinalizePass",
        "BlitPass",
    ];
    let active: HashSet<&str> = active_order.into_iter().collect();
    let positions = active_order
        .iter()
        .enumerate()
        .map(|(index, name)| (*name, index))
        .collect::<HashMap<_, _>>();
    let mut registrations = full_wavefront_pass_registrations();

    for registration in &mut registrations {
        for pass in &mut registration.passes {
            pass.enabled = active.contains(pass.id.as_str());
        }
        registration.construct = registration.passes.iter().any(|pass| pass.enabled);
        registration.dependencies.retain(|edge| {
            active.contains(edge.predecessor.as_str()) && active.contains(edge.successor.as_str())
        });
    }

    registrations.extend([
        ProductionPassRegistration::new_with_construction(
            ["ComputeWavefrontLowStorageSurfacePass".to_owned()],
            true,
            Viewer::create_wavefront_low_storage_surface_pass,
            Vec::new(),
            true,
        ),
        ProductionPassRegistration::new_with_construction(
            ["ComputeWavefrontLowStoragePathPass".to_owned()],
            true,
            Viewer::create_wavefront_low_storage_path_pass,
            vec![dependency(
                "ComputeWavefrontLowStoragePathPass",
                "ComputeWavefrontLowStorageSurfacePass",
                WAVEFRONT_SURFACE_RECORDS_ID,
            )],
            true,
        ),
    ]);
    registrations.sort_by_key(|registration| {
        registration
            .passes
            .iter()
            .filter_map(|pass| positions.get(pass.id.as_str()).copied())
            .min()
            .unwrap_or(usize::MAX)
    });

    registrations
        .iter_mut()
        .find(|registration| {
            registration
                .passes
                .iter()
                .any(|pass| pass.id == "ComputeWavefrontDenoiseTemporalPass")
        })
        .expect("reduced-storage graph includes temporal denoising")
        .dependencies
        .push(dependency(
            "ComputeWavefrontDenoiseTemporalPass",
            "ComputeWavefrontLowStoragePathPass",
            WAVEFRONT_FINAL_ACCUMULATOR_ID,
        ));

    registrations
}

/// Build the portable graph from the same registration declarations used by
/// the concrete factories. No GPU objects are created while constructing it.
pub fn production_graph() -> Graph<String, PassResources<Uid>, Uid> {
    production_graph_with_wavefront(true)
}

pub fn production_graph_with_wavefront(
    wavefront_layout_supported: bool,
) -> Graph<String, PassResources<Uid>, Uid> {
    production_graph_with_storage_budget(if wavefront_layout_supported { 8 } else { 4 })
}

pub fn production_graph_with_storage_budget(
    storage_budget: u32,
) -> Graph<String, PassResources<Uid>, Uid> {
    let registrations = production_pass_registrations_with_storage_budget(storage_budget);
    let nodes = registrations
        .iter()
        .flat_map(|registration| registration.passes.iter().cloned());
    let dependencies = registrations
        .iter()
        .flat_map(|registration| registration.dependencies.iter().cloned());
    Graph::from_parts(nodes, dependencies)
}

pub fn validate_production_graph() -> Result<GraphValidation<String>, GraphError<String>> {
    production_graph().validate_pass_resources()
}

/// Compatibility view over the registration table for callers interested only
/// in pass names and enabled flags.
pub fn production_pass_metadata() -> Vec<ProductionPassMetadata> {
    production_pass_registrations()
        .into_iter()
        .flat_map(|registration| registration.passes)
        .collect()
}

pub fn active_registered_pass_names(render_context: &RenderContext) -> Vec<String> {
    registered_pass_metadata(render_context)
        .into_iter()
        .filter(|pass| pass.enabled)
        .map(|pass| pass.id)
        .collect()
}

/// Read the pass metadata recorded by the actual render-context registration.
pub fn registered_pass_metadata(render_context: &RenderContext) -> Vec<ProductionPassMetadata> {
    render_context
        .passes()
        .iter()
        .map(|(pass, enabled)| production_pass_node(pass.name().to_owned(), *enabled))
        .collect()
}

enum RenderTargetType {
    Visibility = 0,
    Depth = 1,
    HiZ = 2,
    Frame0 = 3,
    Frame1 = 4,
    Normal = 5,
    Motion = 6,
    Albedo = 7,
    Variance = 8,
    Denoised = 9,
    Upscaled = 10,
}

pub struct Viewer {
    _renderer: RendererRw,
}
define_plugin!(Viewer);

impl Plugin for Viewer {
    fn create(context: &ContextRc) -> Self {
        let window = {
            Window::create(
                "INOX Engine".to_string(),
                0,
                0,
                DEFAULT_WIDTH,
                DEFAULT_HEIGHT,
                PathBuf::from("").as_path(),
                context.message_hub(),
            )
        };

        // Render scene data at the fixed source resolution; the output surface
        // remains independent and is reconfigured from the acquired texture.
        let initial_dimensions = FrameDimensions::new(window.width(), window.height())
            .expect("clamped initial viewer dimensions must fit checked arithmetic");
        let initial_width = initial_dimensions.surface.width;
        let initial_height = initial_dimensions.surface.height;
        let context_rc = context.clone();
        let _renderer = Renderer::new(window.handle(), context, move |render_context| {
            // The surface starts with renderer defaults; make the clamped window
            // dimensions authoritative before creating any size-dependent resources.
            render_context.set_frame_dimensions(initial_dimensions);
            Self::create_data_buffers(render_context, initial_width, initial_height);
            Self::create_systems(&context_rc, render_context);
            Self::create_render_targets(render_context, initial_width, initial_height);
            Self::create_render_passes(&context_rc, render_context, DEBUG_OPTIONS);
        });

        let window_system = WindowSystem::new(window, context);
        context
            .add_system(inox_core::Phases::PlatformUpdate, window_system, None)
            .expect("window system registration should be valid");

        Viewer { _renderer }
    }

    fn name(&self) -> &str {
        "inox_viewer"
    }

    fn prepare(&mut self, _context: &ContextRc) {}

    fn unprepare(&mut self, context: &ContextRc) {
        context.remove_system(inox_core::Phases::Update, &ViewerSystem::system_id());
        if ADD_UI_PASS {
            context.remove_system(inox_core::Phases::Update, &UISystem::system_id());
        }

        context.remove_system(inox_core::Phases::Update, &ScriptSystem::system_id());
        context.remove_system(inox_core::Phases::Update, &ObjectSystem::system_id());

        context.remove_system(
            inox_core::Phases::PlatformUpdate,
            &WindowSystem::system_id(),
        );
        context.remove_system(inox_core::Phases::Render, &UpdateSystem::system_id());
        context.remove_system(inox_core::Phases::Render, &RenderingSystem::system_id());
    }

    fn load_config(&mut self, context: &ContextRc) {
        let config = Config::default();
        let shared_data = context.shared_data().clone();

        read_from_file(
            config.get_filepath(self.name()).as_path(),
            SerializationType::Json,
            Box::new(move |data: Config| {
                if let Some(ui_pass) =
                    shared_data.match_resource(|r: &RenderPass| r.name() == UI_PASS_NAME)
                {
                    ui_pass.get_mut().set_pipeline(&data.ui_pass_pipeline);
                }
                if let Some(wireframe_pass) =
                    shared_data.match_resource(|r: &RenderPass| r.name() == WIREFRAME_PASS_NAME)
                {
                    wireframe_pass
                        .get_mut()
                        .set_pipeline(&data.wireframe_pass_pipeline);
                }
            }),
        );
    }
}

#[allow(dead_code)]
impl Viewer {
    #[cfg(not(target_arch = "wasm32"))]
    fn native_cornell_smoke_enabled(parser: &inox_commands::CommandParser) -> bool {
        parser.has("native_cornell_smoke")
    }

    /// Bounds the smoke to one target-length retry window after nominal SPP.
    #[cfg(not(target_arch = "wasm32"))]
    fn native_cornell_sample_attempt_limit(target_spp: u32) -> u32 {
        target_spp.saturating_add(target_spp)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn native_cornell_sample_check_due(attempt: u32, target_spp: u32) -> bool {
        let completed_frames = attempt.saturating_add(1);
        completed_frames >= target_spp
            && (completed_frames - target_spp).is_multiple_of(NATIVE_CORNELL_SAMPLE_CHECK_INTERVAL)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn claim_native_cornell_geometry_frame_index(frames: &AtomicU32) -> Option<u32> {
        frames
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |frame_index| {
                (frame_index < NATIVE_CORNELL_GEOMETRY_DIAGNOSTIC_FRAME_LIMIT)
                    .then_some(frame_index + 1)
            })
            .ok()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn report_cornell_geometry_stage_diagnostics(
        render_context: &RenderContext,
        sample_frame_index: u32,
    ) {
        let buffers = render_context.global_buffers();
        let source_instances = buffers.vector_with_id::<GPUInstance>(INSTANCE_DATA_ID);
        let active_instances = buffers.vector_with_id::<GPUInstance>(ACTIVE_INSTANCE_DATA_ID);
        let transforms = buffers.vector::<GPUTransform>();
        let commands = buffers.vector::<DrawIndexedCommand>();
        let meshlet_counts = buffers.vector_with_id::<u32>(MESHLETS_COUNT_ID);
        let packed = buffers.packed_scene_data();
        let meshlet_range = packed.range(SceneTableKind::Meshlets);
        let instance_inputs = source_instances
            .read()
            .unwrap()
            .iter()
            .map(|instance| {
                let base = meshlet_range.offset_words as usize + instance.meshlet_id as usize * 20;
                packed.words().get(base..base + 12).map(|meshlet| {
                    (
                        instance.transform_id,
                        instance.mesh_id,
                        instance.meshlet_id,
                        f32::from_bits(meshlet[7]),
                        f32::from_bits(meshlet[11]),
                        [
                            f32::from_bits(meshlet[4]),
                            f32::from_bits(meshlet[5]),
                            f32::from_bits(meshlet[6]),
                        ],
                        [
                            f32::from_bits(meshlet[8]),
                            f32::from_bits(meshlet[9]),
                            f32::from_bits(meshlet[10]),
                        ],
                    )
                })
            })
            .collect::<Vec<_>>();
        let transform_inputs = transforms
            .read()
            .unwrap()
            .iter()
            .take(8)
            .map(|transform| {
                (
                    transform.orientation,
                    transform.position_scale_x,
                    transform.bb_min_scale_y,
                    transform.bb_max_scale_z,
                )
            })
            .collect::<Vec<_>>();
        let camera = buffers.constant_data.read().unwrap();
        let camera_inputs = (
            camera.view(),
            camera.proj(),
            camera.screen_size(),
            camera.render_size(),
        );
        drop(camera);
        if sample_frame_index == 0 {
            eprintln!(
                "INOX_NATIVE_CORNELL_GEOMETRY_INPUTS instances={:?} transforms={:?} meshlets={:?} camera={:?}",
                source_instances.read().unwrap().iter().take(8).map(|instance| (
                    instance.transform_id,
                    instance.mesh_id,
                    instance.meshlet_id,
                )).collect::<Vec<_>>(),
                transform_inputs,
                instance_inputs,
                camera_inputs,
            );
        }

        let source_gpu = render_context
            .read_buffer_as::<GPUInstance>(source_instances.read().unwrap().buffer_id());
        let active_gpu = render_context
            .read_buffer_as::<GPUInstance>(active_instances.read().unwrap().buffer_id());
        let transforms_gpu =
            render_context.read_buffer_as::<GPUTransform>(transforms.read().unwrap().buffer_id());
        let meshlet_counts_gpu =
            render_context.read_buffer_as::<u32>(meshlet_counts.read().unwrap().buffer_id());
        let commands_gpu = render_context
            .read_buffer_as::<DrawIndexedCommand>(commands.read().unwrap().buffer_id());
        let preparation = render_context
            .read_buffer_as::<DrawPreparationResults>(DRAW_PREPARATION_RESULT_BUFFER_ID);
        let scene_gpu = render_context.read_buffer_as::<u32>(
            buffers
                .vector_with_id::<u32>(WAVEFRONT_SCENE_ID)
                .read()
                .unwrap()
                .buffer_id(),
        );

        let summarize_instances = |values: &Vec<GPUInstance>| {
            (
                values.len(),
                values
                    .iter()
                    .filter(|instance| instance.command_id >= 0)
                    .count(),
                values.first().map(|instance| {
                    (
                        instance.transform_id,
                        instance.mesh_id,
                        instance.meshlet_id,
                        instance.command_id,
                    )
                }),
            )
        };
        let source_gpu_summary = source_gpu.as_ref().map(summarize_instances);
        let active_gpu_summary = active_gpu.as_ref().map(summarize_instances);
        let transforms_gpu_count = transforms_gpu.as_ref().map(Vec::len);
        let meshlet_counts_summary = meshlet_counts_gpu.as_ref().map(|values| {
            (
                values.len(),
                values.iter().filter(|count| **count > 0).count(),
                values.iter().map(|count| u64::from(*count)).sum::<u64>(),
            )
        });
        let commands_gpu_summary = commands_gpu.as_ref().map(|values| {
            (
                values.len(),
                values
                    .iter()
                    .filter(|command| command.instance_count > 0 || command.vertex_count > 0)
                    .count(),
                values
                    .iter()
                    .find(|command| command.instance_count > 0)
                    .map(|command| {
                        (
                            command.vertex_count,
                            command.instance_count,
                            command.base_index,
                            command.vertex_offset,
                            command.base_instance,
                        )
                    }),
            )
        });
        let preparation_summary = preparation.as_ref().and_then(|values| {
            values.first().map(|value| {
                (
                    value.draw_vertices_count,
                    value.active_instances_count,
                    value.commands_count,
                    value.instances_count,
                )
            })
        });
        let visibility_summary =
            render_context
                .read_render_target_r32uint(0)
                .map(|(_, _, values)| {
                    (
                        values.len(),
                        values.iter().filter(|value| **value != 0).count(),
                        values.iter().find(|value| **value != 0).copied(),
                    )
                });
        let world = buffers.vector::<RayPackedData>();
        let material = buffers.vector::<RadiancePackedData>();
        let world_gpu =
            render_context.read_buffer_as::<RayPackedData>(world.read().unwrap().buffer_id());
        let material_gpu = render_context
            .read_buffer_as::<RadiancePackedData>(material.read().unwrap().buffer_id());
        let world_summary = world_gpu.as_ref().map(|values| {
            (
                values.len(),
                values
                    .iter()
                    .filter(|value| value.0.is_finite() && value.0 != 0.0)
                    .count(),
                values
                    .iter()
                    .find(|value| value.0.is_finite() && value.0 != 0.0)
                    .map(|value| value.0),
            )
        });
        let material_summary = material_gpu.as_ref().map(|values| {
            (
                values.len(),
                values
                    .iter()
                    .filter(|value| value.0.is_finite() && value.0 != 0.0)
                    .count(),
            )
        });

        eprintln!(
            "INOX_NATIVE_CORNELL_GEOMETRY_STAGE sample_frame_index={} scene_gpu_words={:?} instances_cpu={} instances_gpu={:?} transforms_cpu={} transforms_gpu={:?} active_instances_cpu={} culling_active_gpu={:?} culling_meshlet_counts={:?} commands_cpu={} commands_gpu={:?} prep={:?} visibility={:?} world={:?} material={:?}",
            sample_frame_index,
            scene_gpu.as_ref().map(Vec::len),
            source_instances.read().unwrap().len(),
            source_gpu_summary,
            transforms.read().unwrap().len(),
            transforms_gpu_count,
            active_instances.read().unwrap().len(),
            active_gpu_summary,
            meshlet_counts_summary,
            commands.read().unwrap().len(),
            commands_gpu_summary,
            preparation_summary,
            visibility_summary,
            world_summary,
            material_summary,
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn native_cornell_scene_ready(render_context: &RenderContext) -> bool {
        let packed = render_context.global_buffers().packed_scene_data();
        [
            SceneTableKind::Instances,
            SceneTableKind::Meshes,
            SceneTableKind::Materials,
            SceneTableKind::Lights,
        ]
        .iter()
        .all(|kind| packed.range(*kind).count_words > 0)
    }

    fn create_systems(context: &ContextRc, render_context: &RenderContextRc) {
        let render_update_system = UpdateSystem::new(render_context, context);
        let rendering_draw_system = RenderingSystem::new(render_context, context);
        let mut ui_system = if ADD_UI_PASS {
            Some(UISystem::new(context))
        } else {
            None
        };

        #[cfg(not(target_arch = "wasm32"))]
        {
            let parser = inox_commands::CommandParser::from_command_line();
            if Self::native_cornell_smoke_enabled(&parser) {
                apply_reference_quality(render_context);
                render_context
                    .global_buffers()
                    .constant_data
                    .write()
                    .unwrap()
                    .add_flag(render_context, CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS);
                let quality = {
                    let constants = render_context.global_buffers().constant_data.clone();
                    let constants = constants.read().unwrap();
                    (
                        constants.target_spp(),
                        constants.secondary_nee_samples(),
                        constants.num_bounces(),
                    )
                };
                eprintln!(
                    "INOX_NATIVE_CORNELL_SMOKE_QUALITY target_spp={} nee_samples={} active_bounces={}",
                    quality.0, quality.1, quality.2,
                );
                render_context.add_post_submit_callback(report_wavefront_queue_diagnostics);
                // Wait for the selected SPP target before the synchronous image readback.
                // Retry sample-history checks in bounded eight-frame intervals; ordinary
                // viewer startup remains readback-free.
                let max_attempts = Self::native_cornell_sample_attempt_limit(quality.0);
                let attempts = Arc::new(AtomicU32::new(0));
                let attempts_for_callback = attempts.clone();
                let geometry_frames = Arc::new(AtomicU32::new(0));
                let geometry_frames_for_callback = geometry_frames.clone();
                render_context.add_post_submit_callback(move |context| {
                    // Asset loading can span many submitted frames. Do not
                    // spend sample attempts on an empty scene.
                    if !Self::native_cornell_scene_ready(context)
                        || context.completed_frame_target().is_none()
                    {
                        return;
                    }
                    if let Some(sample_frame_index) =
                        Self::claim_native_cornell_geometry_frame_index(
                            &geometry_frames_for_callback,
                        )
                    {
                        Self::report_cornell_geometry_stage_diagnostics(
                            context,
                            sample_frame_index,
                        );
                        if sample_frame_index + 1 == NATIVE_CORNELL_GEOMETRY_DIAGNOSTIC_FRAME_LIMIT {
                            report_cornell_algorithm_diagnostics(context);
                        }
                    }
                    let attempt = attempts_for_callback.fetch_add(1, Ordering::AcqRel);
                    if attempt < max_attempts
                        && Self::native_cornell_sample_check_due(attempt, quality.0)
                    {
                        if report_cornell_sample_progress(context) {
                            context.mark_surface_readback_ready();
                            report_cornell_image_diagnostics(context);
                            attempts_for_callback.store(max_attempts, Ordering::Release);
                        } else if attempt.saturating_add(1) >= max_attempts {
                            eprintln!(
                                "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS_LIMIT_REACHED attempts={} target_spp={}",
                                attempt + 1,
                                quality.0,
                            );
                            report_cornell_algorithm_diagnostics(context);
                            attempts_for_callback.store(max_attempts, Ordering::Release);
                        }
                    }
                });
                eprintln!(
                    "INOX_NATIVE_CORNELL_IMAGE_SMOKE_ENABLED target_spp={} max_attempts={} sample_check_interval={}",
                    quality.0,
                    max_attempts,
                    NATIVE_CORNELL_SAMPLE_CHECK_INTERVAL,
                );
            }
        }
        // Browser queue/output markers are emitted only by completed GPU work.
        // Construction proves neither initialized headers nor finite/nonzero pixels.
        let viewer_system = ViewerSystem::new(context, render_context, false);
        let object_system = ObjectSystem::new(context);
        let script_system = ScriptSystem::new(context);

        context
            .add_system(inox_core::Phases::Render, render_update_system, None)
            .expect("render update system registration should be valid");
        context
            .add_system(inox_core::Phases::EndFrame, rendering_draw_system, None)
            .expect("render submission system registration should be valid");

        context
            .add_system(inox_core::Phases::Update, object_system, None)
            .expect("object system registration should be valid");
        context
            .add_system(inox_core::Phases::Update, script_system, None)
            .expect("script system registration should be valid");

        if let Some(ui_system) = ui_system.take() {
            context
                .add_system(inox_core::Phases::Update, ui_system, None)
                .expect("UI system registration should be valid");
        }
        context
            .add_system(inox_core::Phases::Update, viewer_system, None)
            .expect("viewer system registration should be valid");
    }
    fn create_render_targets(render_context: &RenderContextRc, width: u32, height: u32) {
        let single_sample = 1;
        let usage = TextureUsage::TextureBinding
            | TextureUsage::CopySrc
            | TextureUsage::CopyDst
            | TextureUsage::RenderTarget;

        //Visibility,
        let _visibility = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::R32Uint,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_visibility == RenderTargetType::Visibility as usize);
        //Depth,
        let _depth = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::Depth32Float,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_depth == RenderTargetType::Depth as usize);
        //HiZ,
        let _hzb = render_context.create_mip_chain_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::R32Float,
            TextureUsage::TextureBinding
                | TextureUsage::CopySrc
                | TextureUsage::CopyDst
                | TextureUsage::StorageBinding,
            RenderTargetResolution::Render,
        );
        debug_assert!(_hzb == RenderTargetType::HiZ as usize);
        //Frame0,
        let _frame0 = render_context.create_render_target(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rgba32Float,
            usage,
        );
        debug_assert!(_frame0 == RenderTargetType::Frame0 as usize);
        //Frame1,
        let _frame1 = render_context.create_render_target(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rgba32Float,
            usage,
        );
        debug_assert!(_frame1 == RenderTargetType::Frame1 as usize);
        // Auxiliary history targets used by temporal denoising and reconstruction.
        let _normal = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rgba16Float,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_normal == RenderTargetType::Normal as usize);
        let _motion = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rg16Float,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_motion == RenderTargetType::Motion as usize);
        let _albedo = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rgba8Unorm,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_albedo == RenderTargetType::Albedo as usize);
        let _variance = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rg16Float,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_variance == RenderTargetType::Variance as usize);
        let _denoised = render_context.create_render_target_with_resolution(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rgba16Float,
            usage,
            RenderTargetResolution::Render,
        );
        debug_assert!(_denoised == RenderTargetType::Denoised as usize);
        let _upscaled = render_context.create_render_target(
            (width, height, single_sample, 1, 1),
            TextureFormat::Rgba16Float,
            usage,
        );
        debug_assert!(_upscaled == RenderTargetType::Upscaled as usize);
    }
    fn create_data_buffers(render_context: &RenderContextRc, _width: u32, _height: u32) {
        render_context
            .global_buffers()
            .buffer::<GPUTexture>()
            .write()
            .unwrap()
            .prealloc::<MAX_NUM_TEXTURES>();
        render_context
            .global_buffers()
            .buffer::<GPULight>()
            .write()
            .unwrap()
            .prealloc::<MAX_NUM_LIGHTS>();
        render_context
            .global_buffers()
            .buffer::<GPUMaterial>()
            .write()
            .unwrap()
            .prealloc::<MAX_NUM_MATERIALS>();
    }
    fn create_render_passes(
        context: &ContextRc,
        render_context: &RenderContextRc,
        debug_options: DebugOptions,
    ) {
        let Some(storage_budget) = render_context.capabilities().wavefront_storage_budget else {
            eprintln!(
                "wavefront initialization requires at least {} storage buffers per shader stage",
                inox_render::platform::MIN_WAVEFRONT_STORAGE_BUFFERS_PER_SHADER_STAGE
            );
            return;
        };
        let registrations = production_pass_registrations_with_storage_budget(storage_budget);
        let graph = production_graph_with_storage_budget(storage_budget);
        let validation = match graph.validate_pass_resources() {
            Ok(validation) => validation,
            Err(error) => {
                eprintln!("wavefront production graph validation failed: {error}");
                return;
            }
        };
        let declared_active = registrations
            .iter()
            .flat_map(|registration| registration.passes.iter())
            .filter(|pass| pass.enabled)
            .map(|pass| pass.id.as_str())
            .collect::<Vec<_>>();
        if declared_active
            != validation
                .order
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        {
            eprintln!("wavefront production graph order diverges from concrete registration order");
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        eprintln!(
            "INOX_NATIVE_WAVEFRONT_GRAPH_OK storage_budget={} order={} active_nodes={}",
            storage_budget,
            validation.order.len(),
            declared_active.len(),
        );
        #[cfg(target_arch = "wasm32")]
        signal_browser_smoke_marker(
            "graph_order",
            &format!("validated:{}", validation.order.len()),
        );
        for registration in &registrations {
            if registration.construct {
                (registration.factory)(context, render_context);
            }
        }

        let observed = registered_pass_metadata(render_context);
        let expected = registrations
            .iter()
            .filter(|registration| registration.construct)
            .flat_map(|registration| registration.passes.iter().cloned())
            .collect::<Vec<_>>();
        assert_eq!(
            observed, expected,
            "actual production pass registration diverged from the registration table"
        );

        Self::create_debug_pass(context, render_context, debug_options);
        Self::create_wireframe_pass(
            context,
            render_context,
            storage_budget == 8 && render_context.capabilities().wireframe,
        );
        Self::create_ui_pass(context, render_context, ADD_UI_PASS);
    }
    fn create_instances_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let instances_pass = ComputeInstancesPass::create(context, render_context);
        render_context.add_pass(instances_pass, true);
    }
    fn create_culling_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut culling_pass = CullingPass::create(context, render_context);
        culling_pass.set_hzb_texture(&render_context.render_target(RenderTargetType::HiZ as usize));
        render_context.add_pass(culling_pass, true);
        let commands_pass = CommandsPass::create(context, render_context);
        render_context.add_pass(commands_pass, true);
    }
    fn create_visibility_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let visibility_pass = VisibilityBufferPass::create(context, render_context);
        visibility_pass
            .add_render_target(&render_context.render_target(RenderTargetType::Visibility as usize))
            .add_depth_target(&render_context.render_target(RenderTargetType::Depth as usize));
        render_context.add_pass(visibility_pass, true);
    }
    fn create_gbuffer_pass(context: &ContextRc, render_context: &RenderContextRc) {
        validate_construction_record("ComputeGBufferPass", false, &[]);
        let mut gbuffer_pass = ComputeGBufferPass::create(context, render_context);
        gbuffer_pass
            .set_visibility_texture(
                &render_context.render_target_id(RenderTargetType::Visibility as usize),
                render_context.render_resolution(),
            )
            .set_depth_texture(&render_context.render_target_id(RenderTargetType::Depth as usize));
        // Replaced by the packed-scene surface pass below.
        render_context.add_pass(gbuffer_pass, false);
    }
    fn create_shadow_ao_pass(context: &ContextRc, render_context: &RenderContextRc) {
        validate_construction_record("ComputeShadowAOPass", false, &[]);
        let mut shadow_ao_pass = ComputeShadowAOPass::create(context, render_context);
        shadow_ao_pass.set_dimensions(render_context.render_resolution());
        // Replaced by the packed AO/direct queues.
        render_context.add_pass(shadow_ao_pass, false);
    }
    fn create_diffuse_lighting_pass(context: &ContextRc, render_context: &RenderContextRc) {
        validate_construction_record("ComputeDiffuseLightingPass", false, &[]);
        let mut diffuse_pass = ComputeDiffuseLightingPass::create(context, render_context);
        diffuse_pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(diffuse_pass, false);
    }
    fn create_specular_lighting_pass(context: &ContextRc, render_context: &RenderContextRc) {
        validate_construction_record("ComputeSpecularLightingPass", false, &[]);
        let mut specular_pass = ComputeSpecularLightingPass::create(context, render_context);
        specular_pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(specular_pass, false);
    }
    fn create_indirect_setup_pass(context: &ContextRc, render_context: &RenderContextRc) {
        validate_construction_record("ComputeIndirectSetupPass", false, &[]);
        let mut indirect_setup_pass = ComputeIndirectSetupPass::create(context, render_context);
        indirect_setup_pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(indirect_setup_pass, false);
    }
    fn create_indirect_bounce_pass(context: &ContextRc, render_context: &RenderContextRc) {
        validate_construction_record("ComputeIndirectBouncePass", false, &[]);
        let mut indirect_bounce_pass = ComputeIndirectBouncePass::create(context, render_context);
        indirect_bounce_pass.set_dimensions(render_context.render_resolution());
        // Replaced by compact packed-scene wavefront traversal.
        render_context.add_pass(indirect_bounce_pass, false);
    }
    fn create_wavefront_primary_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontPrimaryPass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_dispatch_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let pass = ComputeWavefrontDispatchPass::create(context, render_context);
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_traversal_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontTraversalPass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_hit_dispatch_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_HIT_HEADER_ID,
            WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            "ComputeWavefrontHitDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_transparency_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let auxiliary = wavefront_auxiliary_bindings();
        validate_construction_record(
            "ComputeWavefrontTransparencyPass",
            true,
            &[auxiliary.transparent_queue, auxiliary.transparent_header],
        );
        let mut pass = ComputeWavefrontTransparencyPass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_surface_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontSurfacePass::create(context, render_context);
        let visibility = render_context.render_target(RenderTargetType::Visibility as usize);
        let depth = render_context.render_target(RenderTargetType::Depth as usize);
        pass.set_visibility_texture(visibility.id(), render_context.render_resolution())
            .set_depth_texture(depth.id());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_low_storage_surface_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let mut pass = ComputeWavefrontLowStorageSurfacePass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_low_storage_path_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let mut pass = ComputeWavefrontLowStoragePathPass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_ao_resolve_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let auxiliary = wavefront_auxiliary_bindings();
        validate_construction_record("ComputeWavefrontAoResolvePass", true, &[auxiliary.ao_state]);
        let mut pass = ComputeWavefrontAoResolvePass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_direct_candidates_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let auxiliary = wavefront_auxiliary_bindings();
        validate_construction_record(
            "ComputeWavefrontDirectCandidatesPass",
            true,
            &[auxiliary.ao_state],
        );
        let mut pass = ComputeWavefrontDirectCandidatesPass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_visibility_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontVisibilityPass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_bounce_chain(context: &ContextRc, render_context: &RenderContextRc) {
        for stage in wavefront_bounce_stages() {
            validate_construction_record(
                &stage.name,
                true,
                &[
                    stage.bindings.source_ray_queue,
                    stage.bindings.source_hit_queue,
                    stage.bindings.source_hit_header,
                    stage.bindings.destination_ray_queue,
                    stage.bindings.destination_ray_header,
                    stage.bindings.dispatch_args,
                    WAVEFRONT_SECONDARY_NEE_ID,
                    WAVEFRONT_SCENE_ID,
                    WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
                ],
            );
            validate_construction_record(
                &stage.dispatch_name,
                true,
                &[
                    stage.bindings.destination_ray_header,
                    stage.destination_dispatch_args,
                ],
            );
            validate_construction_record(
                &stage.traversal_name,
                true,
                &[
                    stage.traversal_bindings.ray_queue,
                    stage.traversal_bindings.ray_header,
                    stage.traversal_bindings.dispatch_args,
                ],
            );
            validate_construction_record(
                &stage.hit_dispatch_name,
                true,
                &[
                    stage.bindings.source_hit_header,
                    WAVEFRONT_HIT_DISPATCH_ARGS_ID,
                ],
            );
            validate_construction_record(
                &stage.shade_name,
                true,
                &[
                    stage.shade_bindings.ray_queue,
                    stage.shade_bindings.ray_header,
                    stage.shade_bindings.hit_queue,
                    stage.shade_bindings.hit_header,
                    stage.shade_bindings.dispatch_args,
                    WAVEFRONT_SCENE_ID,
                    WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
                ],
            );
            validate_construction_record(
                &stage.nee_resolve_name,
                true,
                &[
                    stage.bindings.source_ray_queue,
                    stage.bindings.source_hit_queue,
                    stage.bindings.source_hit_header,
                    stage.bindings.dispatch_args,
                    WAVEFRONT_SCENE_ID,
                    WAVEFRONT_SECONDARY_NEE_ID,
                    WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
                    WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
                ],
            );
            let mut next = ComputeWavefrontNextBouncePass::create_for_queues(
                context,
                render_context,
                stage.bindings,
                stage.name.as_str(),
            );
            next.set_dimensions(render_context.render_resolution());
            render_context.add_pass(next, true);
            let mut shade = ComputeWavefrontShadePass::create_for_queues(
                context,
                render_context,
                stage.shade_bindings,
                stage.shade_name.as_str(),
            );
            shade.set_dimensions(render_context.render_resolution());
            render_context.add_pass(shade, true);
            let mut nee_resolve = ComputeWavefrontNeeResolvePass::create_for_stage(
                context,
                render_context,
                stage.nee_resolve_name.as_str(),
                stage.bindings,
            );
            nee_resolve.set_dimensions(render_context.render_resolution());
            render_context.add_pass(nee_resolve, true);
            let dispatch = ComputeWavefrontDispatchPass::create_for_header(
                context,
                render_context,
                stage.bindings.destination_ray_header,
                stage.destination_dispatch_args,
                stage.dispatch_name.as_str(),
            );
            render_context.add_pass(dispatch, true);
            let mut traversal = ComputeWavefrontTraversalPass::create_for_queues(
                context,
                render_context,
                stage.traversal_bindings,
                stage.traversal_name.as_str(),
            );
            traversal.set_dimensions(render_context.render_resolution());
            render_context.add_pass(traversal, true);
            let hit_dispatch = ComputeWavefrontDispatchPass::create_for_header(
                context,
                render_context,
                stage.bindings.source_hit_header,
                WAVEFRONT_HIT_DISPATCH_ARGS_ID,
                stage.hit_dispatch_name.as_str(),
            );
            render_context.add_pass(hit_dispatch, true);
        }
    }
    fn create_wavefront_next_bounce_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontNextBouncePass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_next_dispatch_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_NEXT_HEADER_ID,
            WAVEFRONT_NEXT_DISPATCH_ARGS_ID,
            "ComputeWavefrontNextDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_next_traversal_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontTraversalPass::create_for_queues(
            context,
            render_context,
            WavefrontQueueBindingIds {
                ray_queue: WAVEFRONT_NEXT_QUEUE_ID,
                ray_header: WAVEFRONT_NEXT_HEADER_ID,
                hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                hit_header: WAVEFRONT_HIT_HEADER_ID,
                dispatch_args: WAVEFRONT_NEXT_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontNextTraversalPass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_next_hit_dispatch_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_HIT_HEADER_ID,
            WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            "ComputeWavefrontNextHitDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_next_shade_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontShadePass::create_for_queues(
            context,
            render_context,
            WavefrontQueueBindingIds {
                ray_queue: WAVEFRONT_NEXT_QUEUE_ID,
                ray_header: WAVEFRONT_NEXT_HEADER_ID,
                hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                hit_header: WAVEFRONT_HIT_HEADER_ID,
                dispatch_args: WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontNextShadePass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_second_bounce_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontNextBouncePass::create_for_queues(
            context,
            render_context,
            WavefrontBounceBindingIds {
                source_ray_queue: WAVEFRONT_NEXT_QUEUE_ID,
                source_hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                source_hit_header: WAVEFRONT_HIT_HEADER_ID,
                destination_ray_queue: WAVEFRONT_NEXT2_QUEUE_ID,
                destination_ray_header: WAVEFRONT_NEXT2_HEADER_ID,
                dispatch_args: WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontSecondBouncePass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_second_dispatch_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_NEXT2_HEADER_ID,
            WAVEFRONT_NEXT2_DISPATCH_ARGS_ID,
            "ComputeWavefrontSecondDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_second_traversal_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let mut pass = ComputeWavefrontTraversalPass::create_for_queues(
            context,
            render_context,
            WavefrontQueueBindingIds {
                ray_queue: WAVEFRONT_NEXT2_QUEUE_ID,
                ray_header: WAVEFRONT_NEXT2_HEADER_ID,
                hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                hit_header: WAVEFRONT_HIT_HEADER_ID,
                dispatch_args: WAVEFRONT_NEXT2_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontSecondTraversalPass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_second_hit_dispatch_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_HIT_HEADER_ID,
            WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            "ComputeWavefrontSecondHitDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_second_shade_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontShadePass::create_for_queues(
            context,
            render_context,
            WavefrontQueueBindingIds {
                ray_queue: WAVEFRONT_NEXT2_QUEUE_ID,
                ray_header: WAVEFRONT_NEXT2_HEADER_ID,
                hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                hit_header: WAVEFRONT_HIT_HEADER_ID,
                dispatch_args: WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontSecondShadePass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_third_bounce_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontNextBouncePass::create_for_queues(
            context,
            render_context,
            WavefrontBounceBindingIds {
                source_ray_queue: WAVEFRONT_NEXT2_QUEUE_ID,
                source_hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                source_hit_header: WAVEFRONT_HIT_HEADER_ID,
                destination_ray_queue: WAVEFRONT_NEXT3_QUEUE_ID,
                destination_ray_header: WAVEFRONT_NEXT3_HEADER_ID,
                dispatch_args: WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontThirdBouncePass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_third_dispatch_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_NEXT3_HEADER_ID,
            WAVEFRONT_NEXT3_DISPATCH_ARGS_ID,
            "ComputeWavefrontThirdDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_third_traversal_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let mut pass = ComputeWavefrontTraversalPass::create_for_queues(
            context,
            render_context,
            WavefrontQueueBindingIds {
                ray_queue: WAVEFRONT_NEXT3_QUEUE_ID,
                ray_header: WAVEFRONT_NEXT3_HEADER_ID,
                hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                hit_header: WAVEFRONT_HIT_HEADER_ID,
                dispatch_args: WAVEFRONT_NEXT3_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontThirdTraversalPass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_third_hit_dispatch_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            WAVEFRONT_HIT_HEADER_ID,
            WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            "ComputeWavefrontThirdHitDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_third_shade_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontShadePass::create_for_queues(
            context,
            render_context,
            WavefrontQueueBindingIds {
                ray_queue: WAVEFRONT_NEXT3_QUEUE_ID,
                ray_header: WAVEFRONT_NEXT3_HEADER_ID,
                hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                hit_header: WAVEFRONT_HIT_HEADER_ID,
                dispatch_args: WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            },
            "ComputeWavefrontThirdShadePass",
        );
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_composite_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontCompositePass::create(context, render_context);
        pass.set_dimensions(render_context.render_resolution());
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_transparency_dispatch_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let auxiliary = wavefront_auxiliary_bindings();
        validate_construction_record(
            "ComputeWavefrontTransparencyDispatchPass",
            true,
            &[
                auxiliary.transparent_header,
                WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
            ],
        );
        let pass = ComputeWavefrontDispatchPass::create_for_header(
            context,
            render_context,
            auxiliary.transparent_header,
            WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
            "ComputeWavefrontTransparencyDispatchPass",
        );
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_transparency_resolve_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
    ) {
        let auxiliary = wavefront_auxiliary_bindings();
        validate_construction_record(
            "ComputeWavefrontTransparencyResolvePass",
            true,
            &[
                auxiliary.transparent_queue,
                auxiliary.transparent_header,
                WAVEFRONT_TRANSPARENT_DISPATCH_ARGS_ID,
            ],
        );
        let pass = ComputeWavefrontTransparencyResolvePass::create(context, render_context);
        render_context.add_pass(pass, true);
    }
    fn create_wavefront_denoiser_passes(context: &ContextRc, render_context: &RenderContextRc) {
        let mut temporal = ComputeWavefrontDenoisePass::create(context, render_context);
        temporal.set_dimensions(render_context.render_resolution());
        render_context.add_pass(temporal, true);
        let mut bilateral = ComputeWavefrontDenoisePass::create_bilateral(context, render_context);
        bilateral.set_dimensions(render_context.render_resolution());
        render_context.add_pass(bilateral, true);
    }
    fn create_wavefront_upscale_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut pass = ComputeWavefrontUpscalePass::create(context, render_context);
        pass.set_dimensions(render_context.frame_dimensions());
        render_context.add_pass(pass, true);
    }
    fn create_finalize_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut finalize_pass = FinalizePass::create(context, render_context);
        finalize_pass.set_frame_textures([
            &render_context.render_target(RenderTargetType::Frame0 as usize),
            &render_context.render_target(RenderTargetType::Frame1 as usize),
        ]);
        render_context.add_pass(finalize_pass, true);
    }
    fn create_blit_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut blit_pass = BlitPass::create(context, render_context);
        blit_pass.set_sources([
            &render_context.render_target_id(RenderTargetType::Frame0 as usize),
            &render_context.render_target_id(RenderTargetType::Frame1 as usize),
        ]);
        render_context.add_pass(blit_pass, true);
    }
    fn create_depth_pyramid_pass(context: &ContextRc, render_context: &RenderContextRc) {
        let mut depth_first_pass = DepthFirstPass::create(context, render_context);
        depth_first_pass
            .set_depth_texture(render_context.render_target(RenderTargetType::Depth as usize))
            .set_hzb_texture(render_context.render_target(RenderTargetType::HiZ as usize));
        render_context.add_pass(depth_first_pass, true);

        let mut depth_pyramid_pass = DepthPyramidPass::create(context, render_context);
        depth_pyramid_pass
            .set_depth_texture(render_context.render_target(RenderTargetType::Depth as usize))
            .set_hzb_texture(render_context.render_target(RenderTargetType::HiZ as usize));
        render_context.add_pass(depth_pyramid_pass, true);
    }
    fn create_debug_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
        options: DebugOptions,
    ) {
        if !options.is_enabled() {
            return;
        }
        let dimensions = render_context.frame_dimensions();
        let mut debug_pass =
            DebugPass::create_with_options(context, render_context, dimensions, options);
        debug_pass
            .set_visibility_texture(
                &render_context.render_target_id(RenderTargetType::Visibility as usize),
            )
            .set_depth_texture(&render_context.render_target_id(RenderTargetType::Depth as usize))
            .set_finalize_texture(
                &render_context.render_target_id(RenderTargetType::Frame0 as usize),
            );
        render_context.add_pass(debug_pass, true);
    }
    fn create_wireframe_pass(
        context: &ContextRc,
        render_context: &RenderContextRc,
        is_enabled: bool,
    ) {
        if !is_enabled {
            return;
        }
        let wireframe_pass = WireframePass::create(context, render_context);
        render_context.add_pass(wireframe_pass, is_enabled);
    }
    fn create_ui_pass(context: &ContextRc, render_context: &RenderContextRc, is_enabled: bool) {
        if !is_enabled {
            return;
        }
        let ui_pass = UIPass::create(context, render_context);
        render_context.add_pass(ui_pass, is_enabled);
    }
}
