pub const SIZE_OF_DATA_BUFFER_ELEMENT: usize = 4;
#[cfg(not(target_arch = "wasm32"))]
use crate::{WAVEFRONT_AO_ID, WAVEFRONT_DIRECT_ACCUMULATOR_ID, WAVEFRONT_SCENE_ID};
#[cfg(not(target_arch = "wasm32"))]
use inox_render::AsBinding;
use inox_render::{PresentationRect, RenderContext};
#[cfg(not(target_arch = "wasm32"))]
use inox_render::{SceneTableKind, PACKED_SCENE_HEADER_WORDS};
use inox_uid::{generate_static_uid_from_string, generate_uid_from_string, Uid};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, OnceLock};

pub const WAVEFRONT_QUEUE_VERSION: u32 = inox_render::WAVEFRONT_RECORD_VERSION;
pub const RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED: u32 = 1;
pub const RAY_FLAG_SECONDARY_NEE_ESTIMATED: u32 = 2;
pub const WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS: usize = 8;
pub const WAVEFRONT_SECONDARY_NEE_ID: Uid = generate_static_uid_from_string("WF_SECONDARY_NEE");
pub const WAVEFRONT_BOUNCE_DIAGNOSTICS_ID: Uid =
    generate_static_uid_from_string("WF_BOUNCE_DIAGNOSTICS");
pub const WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT: usize = 8;
pub const WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT: usize = 257;
pub const WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE: usize = 12;
pub const WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT: usize = WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT
    * WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT
    * WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE;
pub const WAVEFRONT_BOUNCE_DIAGNOSTIC_LUMINANCE_SCALE: f32 = 256.0;
pub const WAVEFRONT_FIRST_HIT_MATERIAL_TAG_SCALE: f32 = 512.0;
pub const WAVEFRONT_INDIRECT_ACCUMULATOR_ID: Uid =
    generate_static_uid_from_string("WF_INDIRECT_ACCUMULATOR");
pub const WAVEFRONT_FINAL_ACCUMULATOR_ID: Uid =
    generate_static_uid_from_string("WF_FINAL_ACCUMULATOR");
pub const WAVEFRONT_DENOISE_HISTORY_ID: Uid = generate_static_uid_from_string("WF_DENOISE_HISTORY");
pub const WAVEFRONT_UPSCALED_ACCUMULATOR_ID: Uid =
    generate_static_uid_from_string("WF_UPSCALED_ACCUMULATOR");
pub const WAVEFRONT_SURFACE_RECORDS_ID: Uid = generate_static_uid_from_string("WF_SURFACE_RECORDS");
pub const WAVEFRONT_SURFACE_RECORD_VALID: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavefrontQueueBindingIds {
    pub ray_queue: inox_uid::Uid,
    pub ray_header: inox_uid::Uid,
    pub hit_queue: inox_uid::Uid,
    pub hit_header: inox_uid::Uid,
    pub dispatch_args: inox_uid::Uid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavefrontBounceBindingIds {
    pub source_ray_queue: inox_uid::Uid,
    pub source_hit_queue: inox_uid::Uid,
    pub source_hit_header: inox_uid::Uid,
    pub destination_ray_queue: inox_uid::Uid,
    pub destination_ray_header: inox_uid::Uid,
    pub dispatch_args: inox_uid::Uid,
}

pub fn wavefront_primary_bindings() -> WavefrontQueueBindingIds {
    WavefrontQueueBindingIds {
        ray_queue: crate::WAVEFRONT_PRIMARY_QUEUE_ID,
        ray_header: crate::WAVEFRONT_PRIMARY_HEADER_ID,
        hit_queue: crate::WAVEFRONT_HIT_QUEUE_ID,
        hit_header: crate::WAVEFRONT_HIT_HEADER_ID,
        dispatch_args: crate::WAVEFRONT_DISPATCH_ARGS_ID,
    }
}

pub fn wavefront_primary_shade_bindings() -> WavefrontQueueBindingIds {
    WavefrontQueueBindingIds {
        dispatch_args: crate::WAVEFRONT_HIT_DISPATCH_ARGS_ID,
        ..wavefront_primary_bindings()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WavefrontBounceStage {
    pub index: u32,
    pub name: String,
    pub dispatch_name: String,
    pub traversal_name: String,
    pub hit_dispatch_name: String,
    pub shade_name: String,
    pub nee_resolve_name: String,
    pub bindings: WavefrontBounceBindingIds,
    pub traversal_bindings: WavefrontQueueBindingIds,
    pub shade_bindings: WavefrontQueueBindingIds,
    pub destination_dispatch_args: Uid,
}

/// The generated bounce graph needs one source queue for the primary stage and
/// two destination queues for sequential ping-pong. Headers and dispatch args
/// remain stage-specific because they are written/read by different generated
/// passes, but the ray payload storage is never live for two adjacent stages at
/// once.
pub const WAVEFRONT_BOUNCE_QUEUE_COUNT: usize = 2;

pub fn wavefront_bounce_queue_id(index: u32) -> Uid {
    assert!(
        (1..=8).contains(&index),
        "wavefront bounce index must be 1..=8"
    );
    match (index - 1) as usize % WAVEFRONT_BOUNCE_QUEUE_COUNT {
        0 => crate::WAVEFRONT_NEXT_QUEUE_ID,
        1 => crate::WAVEFRONT_NEXT2_QUEUE_ID,
        _ => unreachable!("ping-pong queue index is bounded to two queues"),
    }
}

/// Derive the queue, header, dispatch resource, and pass names for one
/// generated bounce stage. The viewer uses this metadata to construct the
/// same graph that the pass-order contract inspects.
pub fn wavefront_bounce_stage(
    index: u32,
    source_ray_queue: Uid,
    source_dispatch_args: Uid,
) -> WavefrontBounceStage {
    assert!(
        (1..=8).contains(&index),
        "wavefront bounce index must be 1..=8"
    );
    let zero_based = index - 1;
    let destination_ray_queue = wavefront_bounce_queue_id(index);
    let destination_ray_header =
        generate_uid_from_string(&format!("WAVEFRONT_BOUNCE_{zero_based}_HEADER"));
    let destination_dispatch_args =
        generate_uid_from_string(&format!("WAVEFRONT_BOUNCE_{zero_based}_DISPATCH"));
    let source_ray_header = if index == 1 {
        crate::WAVEFRONT_PRIMARY_HEADER_ID
    } else {
        generate_uid_from_string(&format!("WAVEFRONT_BOUNCE_{}_HEADER", zero_based - 1))
    };
    WavefrontBounceStage {
        index,
        name: format!("ComputeWavefrontBounce{index}"),
        dispatch_name: format!("ComputeWavefrontBounce{index}Dispatch"),
        traversal_name: format!("ComputeWavefrontBounce{index}Traversal"),
        hit_dispatch_name: format!("ComputeWavefrontBounce{index}HitDispatch"),
        shade_name: format!("ComputeWavefrontBounce{index}Shade"),
        nee_resolve_name: format!("ComputeWavefrontBounce{index}NeeResolve"),
        bindings: WavefrontBounceBindingIds {
            source_ray_queue,
            source_hit_queue: crate::WAVEFRONT_HIT_QUEUE_ID,
            source_hit_header: crate::WAVEFRONT_HIT_HEADER_ID,
            destination_ray_queue,
            destination_ray_header,
            dispatch_args: source_dispatch_args,
        },
        traversal_bindings: WavefrontQueueBindingIds {
            ray_queue: destination_ray_queue,
            ray_header: destination_ray_header,
            hit_queue: crate::WAVEFRONT_HIT_QUEUE_ID,
            hit_header: crate::WAVEFRONT_HIT_HEADER_ID,
            dispatch_args: destination_dispatch_args,
        },
        shade_bindings: WavefrontQueueBindingIds {
            ray_queue: source_ray_queue,
            ray_header: source_ray_header,
            hit_queue: crate::WAVEFRONT_HIT_QUEUE_ID,
            hit_header: crate::WAVEFRONT_HIT_HEADER_ID,
            dispatch_args: source_dispatch_args,
        },
        destination_dispatch_args,
    }
}

/// Build the complete generated bounce graph using the same stage inputs that
/// the viewer's bounce factory consumes.
pub fn wavefront_bounce_stages() -> Vec<WavefrontBounceStage> {
    let mut stages = Vec::with_capacity(8);
    let mut source_queue = crate::WAVEFRONT_PRIMARY_QUEUE_ID;
    for index in 1..=8 {
        // Every bounce consumes the shared hit-dispatch arguments written by
        // its preceding hit-dispatch pass.  The per-bounce destination args
        // are only the traversal producer for the next stage.
        let stage =
            wavefront_bounce_stage(index, source_queue, crate::WAVEFRONT_HIT_DISPATCH_ARGS_ID);
        source_queue = stage.bindings.destination_ray_queue;
        stages.push(stage);
    }
    stages
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavefrontAuxiliaryBindings {
    pub transparent_queue: Uid,
    pub transparent_header: Uid,
    pub ao_state: Uid,
}

/// Shared handoff IDs used by the transparency producer/resolve pair and the
/// AO producer/resolve pair.
pub fn wavefront_auxiliary_bindings() -> WavefrontAuxiliaryBindings {
    WavefrontAuxiliaryBindings {
        transparent_queue: crate::WAVEFRONT_TRANSPARENT_QUEUE_ID,
        transparent_header: crate::WAVEFRONT_TRANSPARENT_HEADER_ID,
        ao_state: crate::WAVEFRONT_AO_ID,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavefrontPipelineDescriptor {
    pub pipeline: &'static str,
    pub shader: &'static str,
}

/// Pipeline descriptors referenced by active wavefront pass constructors.
/// Generated bounces reuse the next-bounce, dispatch, traversal, and shade
/// descriptors, so the descriptor table is the source of truth for shader
/// validation rather than a second hand-maintained shader inventory.
pub const WAVEFRONT_PRODUCTION_PIPELINES: &[WavefrontPipelineDescriptor] = &[
    WavefrontPipelineDescriptor {
        pipeline: crate::DEBUG_PIPELINE,
        shader: "debug.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_SURFACE_PIPELINE,
        shader: "compute_wavefront_surface.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_LOW_STORAGE_SURFACE_PIPELINE,
        shader: "compute_wavefront_low_storage_surface.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_PIPELINE,
        shader: "compute_wavefront_low_storage_path.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_TRANSPARENCY_PIPELINE,
        shader: "compute_wavefront_transparency.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_AO_RESOLVE_PIPELINE,
        shader: "compute_wavefront_ao_resolve.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_DIRECT_CANDIDATES_PIPELINE,
        shader: "compute_wavefront_direct_candidates.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_VISIBILITY_PIPELINE,
        shader: "compute_wavefront_visibility.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_NEE_RESOLVE_PIPELINE,
        shader: "compute_wavefront_nee_resolve.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_PRIMARY_PIPELINE,
        shader: "compute_wavefront_primary.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_DISPATCH_PIPELINE,
        shader: "compute_wavefront_dispatch.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_TRAVERSAL_PIPELINE,
        shader: "compute_wavefront_traversal.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_SHADE_PIPELINE,
        shader: "compute_wavefront_shade.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_NEXT_BOUNCE_PIPELINE,
        shader: "compute_wavefront_next_bounce.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_COMPOSITE_PIPELINE,
        shader: "compute_wavefront_composite.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_TRANSPARENCY_RESOLVE_PIPELINE,
        shader: "compute_wavefront_transparency_resolve.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_DENOISE_TEMPORAL_PIPELINE,
        shader: "compute_wavefront_denoise_temporal.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_DENOISE_BILATERAL_PIPELINE,
        shader: "compute_wavefront_denoise_bilateral.wgsl",
    },
    WavefrontPipelineDescriptor {
        pipeline: crate::COMPUTE_WAVEFRONT_UPSCALE_PIPELINE,
        shader: "compute_wavefront_upscale.wgsl",
    },
];

pub fn wavefront_production_shader_files() -> Vec<&'static str> {
    let mut shaders = WAVEFRONT_PRODUCTION_PIPELINES
        .iter()
        .map(|descriptor| descriptor.shader)
        .collect::<Vec<_>>();
    shaders.sort_unstable();
    shaders.dedup();
    shaders
}

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct RayPackedData(pub f32);

/// Compact surface input shared by reduced-storage path tracing stages.
#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct WavefrontSurfaceRecord {
    pub position: [f32; 4],
    pub normal_packed: u32,
    pub material_id: u32,
    pub instance_id: u32,
    pub flags: u32,
}

/// Per-pixel first-indirect-hit NEE handoff consumed by the visibility pass.
/// The monotonic frame token rejects stale records without per-frame clears.
#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct SecondaryNeeRecord {
    pub origin: [f32; 3],
    pub normal_packed: u32,
    pub path_throughput: [f32; 3],
    pub frame_token: u32,
}

/// A fixed-size ray record optimized for coalesced queue access.
#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct RayQueueRecord {
    pub origin_and_t_min: [f32; 4],
    pub direction_and_t_max: [f32; 4],
    pub throughput: [f32; 4],
    pub pixel_index: u32,
    pub bounce: u32,
    pub flags: u32,
    pub sample_index: u32,
}

/// A traversal result consumed by hit classification and surface preparation.
#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct HitRecord {
    pub distance: f32,
    pub visibility_id: u32,
    pub instance_id: u32,
    pub primitive_id: u32,
    pub barycentric: [f32; 2],
    pub ray_index: u32,
    pub meshlet_index: u32,
}

/// Surface-independent accumulation state used by temporal reconstruction.
#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct AccumulationRecord {
    pub radiance_and_weight: [f32; 4],
    pub first_and_second_moment: [f32; 2],
    pub history_length: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct ReservoirRecord {
    pub selected_light_id: u32,
    pub candidate_count: u32,
    pub weight_sum: f32,
    pub target_pdf: f32,
    pub selected_weight: f32,
    pub age: u32,
    pub flags: u32,
    pub confidence: f32,
}

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct AoRecord {
    pub visibility: f32,
    pub radius: f32,
    pub sample_count: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct TransparentHitRecord {
    pub pixel_index: u32,
    pub material_id: u32,
    pub depth: f32,
    pub alpha: f32,
    pub color: [f32; 4],
    pub layer: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct DispatchArgs {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

#[repr(C)]
#[derive(Default, PartialEq, Eq, Clone, Copy, Debug)]
pub struct QueueHeader {
    pub version: u32,
    pub count: u32,
    pub capacity: u32,
    pub overflowed: u32,
    pub requested_capacity: u32,
    pub dropped_records: u32,
}

impl QueueHeader {
    pub fn is_overflowed(self) -> bool {
        self.overflowed != 0
    }
}

/// A header read back from a submitted GPU frame. Keeping the complete header
/// makes both overflow and the amount of truncation observable to diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueOverflowDiagnostic {
    pub name: String,
    pub requested_capacity: u32,
    pub actual_capacity: u32,
    pub overflowed: bool,
    pub dropped_records: u32,
    pub active_bounce_count: u32,
    pub header: QueueHeader,
}

/// The fixed graph has three auxiliary headers and one destination header per
/// generated bounce. A successful diagnostic must contain every one of them.
#[cfg(not(target_arch = "wasm32"))]
pub const EXPECTED_WAVEFRONT_QUEUE_HEADER_COUNT: usize = 3 + 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueDiagnosticMarkerState {
    pub complete: bool,
    pub no_overflow: bool,
}

pub fn queue_diagnostic_marker_state(
    diagnostics: &[QueueOverflowDiagnostic],
    expected: usize,
) -> QueueDiagnosticMarkerState {
    let complete = diagnostics.len() == expected;
    QueueDiagnosticMarkerState {
        complete,
        no_overflow: complete
            && diagnostics.iter().all(|diagnostic| {
                !diagnostic.header.is_overflowed() && diagnostic.header.dropped_records == 0
            }),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WavefrontBounceMaterialDiagnostic {
    pub bounce: u32,
    pub material_id: Option<u32>,
    pub hits: u32,
    pub misses: u32,
    pub invalid_materials: u32,
    pub terminal: u32,
    pub rejected: u32,
    pub continued: u32,
    pub queue_dropped: u32,
    pub nee_samples: u32,
    pub nee_occluded: u32,
    pub nee_visible: u32,
    pub nee_contributions: u32,
    pub nee_max_clipped_luminance: f32,
}

pub fn wavefront_bounce_diagnostic_counter_offset(
    bounce: u32,
    material_bucket: u32,
    metric: u32,
) -> Option<usize> {
    if bounce == 0
        || bounce as usize > WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT
        || material_bucket as usize >= WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT
        || metric as usize >= WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE
    {
        return None;
    }
    Some(
        ((bounce as usize - 1) * WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT
            + material_bucket as usize)
            * WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE
            + metric as usize,
    )
}

pub fn wavefront_bounce_diagnostic_records(
    words: &[u32],
) -> Option<Vec<WavefrontBounceMaterialDiagnostic>> {
    if words.len() != WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT {
        return None;
    }

    let mut records = Vec::new();
    for bounce in 1..=WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT as u32 {
        for material_bucket in 0..WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT as u32 {
            let base = wavefront_bounce_diagnostic_counter_offset(bounce, material_bucket, 0)?;
            let metrics = &words[base..base + WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE];
            if metrics.iter().all(|value| *value == 0) {
                continue;
            }
            let nee_contributions = metrics[10];
            let nee_max_clipped_luminance =
                metrics[11] as f32 / WAVEFRONT_BOUNCE_DIAGNOSTIC_LUMINANCE_SCALE;
            records.push(WavefrontBounceMaterialDiagnostic {
                bounce,
                material_id: (material_bucket
                    < WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT as u32 - 1)
                    .then_some(material_bucket),
                hits: metrics[0],
                misses: metrics[1],
                invalid_materials: metrics[2],
                terminal: metrics[3],
                rejected: metrics[4],
                continued: metrics[5],
                queue_dropped: metrics[6],
                nee_samples: metrics[7],
                nee_occluded: metrics[8],
                nee_visible: metrics[9],
                nee_contributions,
                nee_max_clipped_luminance,
            });
        }
    }
    Some(records)
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueHeaderReadbackError {
    pub expected: usize,
    pub received: usize,
    pub missing: Vec<String>,
}

/// Read every bound wavefront queue header from the GPU.
///
/// Header buffers retain `COPY_SRC`, and this function deliberately reads
/// the GPU buffer through a temporary staging allocation rather than the
/// CPU-side mirror. Call it after the frame submission (the readback waits
/// for completion on native backends). WebGPU/WASM does not expose the
/// synchronous poll needed by this path, so diagnostics are native-only.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_wavefront_queue_diagnostics(
    render_context: &RenderContext,
) -> Result<Vec<QueueOverflowDiagnostic>, QueueHeaderReadbackError> {
    let mut headers = vec![
        ("primary".to_string(), crate::WAVEFRONT_PRIMARY_HEADER_ID),
        ("hit".to_string(), crate::WAVEFRONT_HIT_HEADER_ID),
        (
            "transparency".to_string(),
            crate::WAVEFRONT_TRANSPARENT_HEADER_ID,
        ),
    ];
    headers.extend(wavefront_bounce_stages().into_iter().map(|stage| {
        (
            format!("bounce{}", stage.index),
            stage.bindings.destination_ray_header,
        )
    }));

    let active_bounce_count = render_context
        .global_buffers()
        .constant_data
        .read()
        .map(|data| data.num_bounces())
        .unwrap_or(0);
    let expected = EXPECTED_WAVEFRONT_QUEUE_HEADER_COUNT;
    if headers.len() != expected {
        return Err(QueueHeaderReadbackError {
            expected,
            received: headers.len(),
            missing: vec!["wavefront-graph-header-set".to_string()],
        });
    }
    let mut missing = Vec::new();
    let mut diagnostics = Vec::with_capacity(expected);
    for (name, id) in headers {
        let Some(header_buffer) = render_context
            .global_buffers()
            .vector_with_id::<QueueHeader>(id)
            .read()
            .ok()
            .map(|buffer| buffer.buffer_id())
        else {
            missing.push(name);
            continue;
        };
        let Some(header) = render_context
            .read_buffer_as::<QueueHeader>(header_buffer)
            .and_then(|headers| headers.into_iter().next())
        else {
            missing.push(name);
            continue;
        };
        diagnostics.push(QueueOverflowDiagnostic {
            name,
            requested_capacity: header.requested_capacity,
            actual_capacity: header.capacity,
            overflowed: header.is_overflowed(),
            dropped_records: header.dropped_records,
            active_bounce_count,
            header,
        });
    }
    if diagnostics.len() != expected {
        return Err(QueueHeaderReadbackError {
            expected,
            received: diagnostics.len(),
            missing,
        });
    }
    Ok(diagnostics)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_wavefront_bounce_diagnostics(
    render_context: &RenderContext,
) -> Option<Vec<WavefrontBounceMaterialDiagnostic>> {
    let buffer = render_context
        .global_buffers()
        .vector_with_id::<u32>(WAVEFRONT_BOUNCE_DIAGNOSTICS_ID)
        .read()
        .ok()
        .map(|data| data.buffer_id())?;
    let words = render_context.read_buffer_as::<u32>(buffer)?;
    wavefront_bounce_diagnostic_records(&words)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_primary_ray_samples(
    render_context: &RenderContext,
    ray_count: usize,
) -> Option<Vec<RayQueueRecord>> {
    const RAYS_PER_SEGMENT: usize = 2048;
    const SEGMENTS: usize = 5;
    let sample_count = ray_count.min(RAYS_PER_SEGMENT);
    if sample_count == 0 {
        return Some(Vec::new());
    }
    let record_size = std::mem::size_of::<RayQueueRecord>();
    let segment_bytes = sample_count.checked_mul(record_size)?;
    let final_start = ray_count.saturating_sub(sample_count);
    let starts = (0..SEGMENTS)
        .map(|segment| final_start.saturating_mul(segment) / (SEGMENTS - 1))
        .collect::<Vec<_>>();
    let total_bytes = segment_bytes.checked_mul(starts.len())?;
    let buffer_id = render_context
        .global_buffers()
        .vector_with_id::<RayQueueRecord>(crate::WAVEFRONT_PRIMARY_QUEUE_ID)
        .read()
        .ok()
        .map(|queue| queue.buffer_id())?;
    let buffers = render_context.buffers();
    let source = buffers.get(&buffer_id)?.gpu_buffer()?;
    if source.size() < (ray_count.checked_mul(record_size)? as u64) {
        return None;
    }
    let staging = render_context
        .webgpu
        .device
        .create_buffer(&wgpu::BufferDescriptor {
            label: Some("Cornell primary ray sample readback"),
            size: total_bytes as u64,
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        });
    let mut encoder =
        render_context
            .webgpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Cornell primary ray sample encoder"),
            });
    for (segment, start) in starts.iter().enumerate() {
        encoder.copy_buffer_to_buffer(
            source,
            (*start * record_size) as u64,
            &staging,
            (segment * segment_bytes) as u64,
            segment_bytes as u64,
        );
    }
    let submission = render_context.webgpu.queue.submit(Some(encoder.finish()));
    let slice = staging.slice(..);
    let mapped = std::sync::Arc::new(Mutex::new(None));
    let mapped_result = mapped.clone();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        if let Ok(mut mapped) = mapped_result.lock() {
            *mapped = Some(result);
        }
    });
    if render_context
        .webgpu
        .device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(std::time::Duration::from_secs(15)),
        })
        .is_err()
    {
        staging.unmap();
        return None;
    }
    if !matches!(mapped.lock().ok()?.take()?, Ok(())) {
        staging.unmap();
        return None;
    }
    let view = slice.get_mapped_range().ok()?;
    let records = view
        .chunks_exact(record_size)
        .map(|record| {
            let read_f32 = |word: usize| {
                f32::from_ne_bytes(record[word * 4..word * 4 + 4].try_into().unwrap())
            };
            let read_u32 = |word: usize| {
                u32::from_ne_bytes(record[word * 4..word * 4 + 4].try_into().unwrap())
            };
            RayQueueRecord {
                origin_and_t_min: std::array::from_fn(read_f32),
                direction_and_t_max: std::array::from_fn(|index| read_f32(4 + index)),
                throughput: std::array::from_fn(|index| read_f32(8 + index)),
                pixel_index: read_u32(12),
                bounce: read_u32(13),
                flags: read_u32(14),
                sample_index: read_u32(15),
            }
        })
        .collect();
    drop(view);
    staging.unmap();
    Some(records)
}

/// Packed material values used to derive Cornell diagnostic surface masks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornellPackedMaterial {
    pub base_color: [f32; 3],
    pub emissive_color: [f32; 3],
    pub emissive_strength: f32,
}

impl CornellPackedMaterial {
    fn is_emissive(self) -> bool {
        self.emissive_strength > 0.0 && self.emissive_color.iter().any(|value| *value > 0.0)
    }
}

/// G-buffer-derived surface masks aligned with the render-source pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct CornellSurfaceMasks {
    pub active: Vec<bool>,
    pub red_wall: Vec<bool>,
    pub green_wall: Vec<bool>,
    pub ceiling: Vec<bool>,
    pub non_emissive_active: Vec<bool>,
}

/// Result of the opt-in native Cornell-box image diagnostic.
#[derive(Clone, Debug, PartialEq)]
pub struct CornellImageDiagnostic {
    pub finite: bool,
    pub coverage: f32,
    pub mean_luminance: f32,
    pub non_black: bool,
    pub non_white: bool,
    pub red_wall_band: usize,
    pub green_wall_band: usize,
    pub red_wall_score: f32,
    pub green_wall_score: f32,
    pub red_green_separation: bool,
    pub bright_ceiling: bool,
    pub surface_masks_valid: bool,
    pub active_surface_pixels: usize,
    pub red_wall_pixels: usize,
    pub green_wall_pixels: usize,
    pub ceiling_pixels: usize,
    pub non_emissive_active_pixels: usize,
    pub ceiling_luminance: f32,
    pub non_emissive_luminance: f32,
}

impl CornellImageDiagnostic {
    pub fn passed(&self) -> bool {
        self.finite
            && self.coverage > 0.01
            && self.non_black
            && self.non_white
            && (self.active_surface_pixels == 0 || self.surface_masks_valid)
            && self.red_green_separation
            && self.bright_ceiling
    }

    pub fn summary(&self) -> String {
        format!(
            "finite={} coverage={:.3} mean_luminance={:.3} non_black={} non_white={} masks_valid={} active={} red_wall={} green_wall={} ceiling={} non_emissive={} red_score={:.4} green_score={:.4} ceiling_luminance={:.4} non_emissive_luminance={:.4} red_green_separation={} bright_ceiling={}",
            self.finite,
            self.coverage,
            self.mean_luminance,
            self.non_black,
            self.non_white,
            self.surface_masks_valid,
            self.active_surface_pixels,
            self.red_wall_pixels,
            self.green_wall_pixels,
            self.ceiling_pixels,
            self.non_emissive_active_pixels,
            self.red_wall_score,
            self.green_wall_score,
            self.ceiling_luminance,
            self.non_emissive_luminance,
            self.red_green_separation,
            self.bright_ceiling,
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CornellFinalTargetPixelDiagnostic {
    pub content_pixels: usize,
    pub near_white_pixels: usize,
    pub mean_rgb: [f32; 3],
    pub min_rgb: [f32; 3],
    pub max_rgb: [f32; 3],
    pub samples_rgb: [[f32; 3]; 3],
}

impl CornellFinalTargetPixelDiagnostic {
    pub(crate) fn summary(&self) -> String {
        let near_white_fraction = if self.content_pixels == 0 {
            0.0
        } else {
            self.near_white_pixels as f32 / self.content_pixels as f32
        };
        format!(
            "pixels={} raw_mean_rgb=({:.4},{:.4},{:.4}) raw_min_rgb=({:.4},{:.4},{:.4}) raw_max_rgb=({:.4},{:.4},{:.4}) near_white_pixels={} near_white_fraction={:.4} samples_rgb={:?}",
            self.content_pixels,
            self.mean_rgb[0],
            self.mean_rgb[1],
            self.mean_rgb[2],
            self.min_rgb[0],
            self.min_rgb[1],
            self.min_rgb[2],
            self.max_rgb[0],
            self.max_rgb[1],
            self.max_rgb[2],
            self.near_white_pixels,
            near_white_fraction,
            self.samples_rgb,
        )
    }
}

pub(crate) fn cornell_final_target_pixel_diagnostic(
    width: u32,
    height: u32,
    pixels: &[f32],
    rect: inox_render::PresentationRect,
) -> Option<CornellFinalTargetPixelDiagnostic> {
    let output_pixels = (width as usize).checked_mul(height as usize)?;
    if width == 0
        || height == 0
        || pixels.len() != output_pixels.checked_mul(4)?
        || rect.width == 0
        || rect.height == 0
        || rect
            .x
            .checked_add(rect.width)
            .is_none_or(|right| right > width)
        || rect
            .y
            .checked_add(rect.height)
            .is_none_or(|bottom| bottom > height)
    {
        return None;
    }

    let content_pixels = (rect.width as usize).checked_mul(rect.height as usize)?;
    if content_pixels == 0 {
        return None;
    }
    let mut minimum = [f32::INFINITY; 3];
    let mut maximum = [f32::NEG_INFINITY; 3];
    let mut sum = [0.0f64; 3];
    let mut near_white_pixels = 0usize;
    for y in rect.y as usize..(rect.y + rect.height) as usize {
        for x in rect.x as usize..(rect.x + rect.width) as usize {
            let offset = (y * width as usize + x) * 4;
            let rgb = [pixels[offset], pixels[offset + 1], pixels[offset + 2]];
            if rgb.iter().any(|value| !value.is_finite()) {
                return None;
            }
            for channel in 0..3 {
                minimum[channel] = minimum[channel].min(rgb[channel]);
                maximum[channel] = maximum[channel].max(rgb[channel]);
                sum[channel] += f64::from(rgb[channel]);
            }
            if rgb.iter().all(|value| *value >= 0.95)
                && rgb.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                    - rgb.iter().copied().fold(f32::INFINITY, f32::min)
                    <= 0.05
            {
                near_white_pixels += 1;
            }
        }
    }

    let middle_y = rect.y + rect.height / 2;
    let sample_x = [
        rect.x + rect.width / 4,
        rect.x + rect.width / 2,
        rect.x + rect.width.saturating_mul(3) / 4,
    ];
    let samples_rgb = sample_x.map(|x| {
        let offset = (middle_y as usize * width as usize + x as usize) * 4;
        [pixels[offset], pixels[offset + 1], pixels[offset + 2]]
    });
    Some(CornellFinalTargetPixelDiagnostic {
        content_pixels,
        near_white_pixels,
        mean_rgb: sum.map(|value| (value / content_pixels as f64) as f32),
        min_rgb: minimum,
        max_rgb: maximum,
        samples_rgb,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn accumulation_records_as_rgba(
    records: &[AccumulationRecord],
    frame_token: Option<(u32, u32)>,
) -> Vec<f32> {
    let mut pixels = Vec::with_capacity(records.len().saturating_mul(4));
    for record in records {
        let is_current = frame_token.is_none_or(|(frame_serial, history_epoch)| {
            record.history_length == frame_serial && record.flags == history_epoch
        });
        if is_current {
            pixels.extend_from_slice(&record.radiance_and_weight[..3]);
        } else {
            pixels.extend_from_slice(&[0.0; 3]);
        }
        pixels.push(1.0);
    }
    pixels
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn progressive_history_as_rgba(
    records: &[AccumulationRecord],
    history_epoch: u32,
) -> Vec<f32> {
    let mut pixels = Vec::with_capacity(records.len().saturating_mul(4));
    for record in records {
        if record.flags == history_epoch && record.history_length > 0 {
            pixels.extend_from_slice(&record.radiance_and_weight[..3]);
        } else {
            pixels.extend_from_slice(&[0.0; 3]);
        }
        pixels.push(1.0);
    }
    pixels
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CornellSampleProgress {
    pub(crate) active_surface_pixels: usize,
    pub(crate) output_pixels: usize,
    pub(crate) min_spp: u32,
    pub(crate) max_spp: u32,
    pub(crate) mean_spp: f32,
    pub(crate) target_spp_pixels: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl CornellSampleProgress {
    pub(crate) fn target_reached(&self) -> bool {
        self.active_surface_pixels > 0 && self.target_spp_pixels == self.active_surface_pixels
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn primary_return_diagnostic_name(code: f32) -> Option<&'static str> {
    if !code.is_finite() || code.fract() != 0.0 {
        return None;
    }
    match code as u32 {
        1 => Some("gbuffer_range"),
        3 => Some("invalid_normal"),
        4 => Some("invalid_material"),
        5 => Some("invalid_position"),
        6 => Some("invalid_camera"),
        7 => Some("invalid_view"),
        8 => Some("invalid_scene_material"),
        9 => Some("queue_overflow"),
        _ => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cornell_primary_under_target_diagnostic_summary(
    history_records: &[AccumulationRecord],
    active_surface_mask: &[bool],
    indirect_records: &[AccumulationRecord],
    history_epoch: u32,
    frame_serial: u32,
    target_spp: u32,
    width: u32,
    budget: u32,
) -> String {
    if history_records.len() != active_surface_mask.len()
        || history_records.len() != indirect_records.len()
    {
        return "unavailable_buffer_lengths".to_string();
    }

    const MAX_EXAMPLES: usize = 16;
    let pixel_count = u32::try_from(history_records.len()).unwrap_or(u32::MAX);
    let mut path_counts = std::collections::BTreeMap::<&str, usize>::new();
    let mut examples = Vec::new();
    let mut under_target_pixels = 0usize;
    for (pixel_index, ((history, active), indirect)) in history_records
        .iter()
        .zip(active_surface_mask)
        .zip(indirect_records)
        .enumerate()
    {
        if !active {
            continue;
        }
        let sample_count = if history.flags == history_epoch {
            history.history_length
        } else {
            0
        };
        if sample_count >= target_spp {
            continue;
        }
        under_target_pixels += 1;

        let current_record =
            indirect.history_length == frame_serial && indirect.flags == history_epoch;
        let path = if current_record && indirect.radiance_and_weight[3] > 0.5 {
            "sample_recorded"
        } else if current_record {
            primary_return_diagnostic_name(indirect.first_and_second_moment[0])
                .unwrap_or("unprogressed_record")
        } else if primary_pixel_is_scheduled(pixel_index as u32, frame_serial, pixel_count, budget)
        {
            "scheduled_without_record"
        } else {
            "not_scheduled_this_frame"
        };
        *path_counts.entry(path).or_default() += 1;
        if examples.len() < MAX_EXAMPLES {
            let pixel = pixel_index as u32;
            let x = if width == 0 { 0 } else { pixel % width };
            let y = if width == 0 { 0 } else { pixel / width };
            examples.push(format!("{pixel}@{x},{y}:spp={sample_count}:{path}"));
        }
    }

    let paths = path_counts
        .into_iter()
        .map(|(path, count)| format!("{path}={count}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "under_target_active_pixels={under_target_pixels} paths=[{paths}] examples=[{}]",
        examples.join(" ")
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn progressive_history_material_radiance_by_id(
    material_records: &[[f32; 4]],
    history_records: &[AccumulationRecord],
    history_epoch: u32,
) -> Option<Vec<(u32, usize, [f32; 3])>> {
    use std::collections::BTreeMap;

    if material_records.len() != history_records.len() {
        return None;
    }

    let mut totals = BTreeMap::<u32, (usize, [f64; 3])>::new();
    for (material, history) in material_records.iter().zip(history_records) {
        let material_id = material[0];
        if !material_id.is_finite()
            || !(0.0..1024.0).contains(&material_id)
            || material_id.fract() != 0.0
            || history.flags != history_epoch
            || history.history_length == 0
        {
            continue;
        }

        let entry = totals.entry(material_id as u32).or_default();
        entry.0 += 1;
        for channel in 0..3 {
            entry.1[channel] += f64::from(history.radiance_and_weight[channel]);
        }
    }

    Some(
        totals
            .into_iter()
            .map(|(material_id, (pixels, total))| {
                let mean = total.map(|value| (value / pixels as f64) as f32);
                (material_id, pixels, mean)
            })
            .collect(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
type IndirectTransportDiagnosticsByMaterialId = (u32, Vec<(u32, usize, [f32; 3], [f32; 2], f32)>);

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn indirect_transport_diagnostics_by_material_id(
    material_records: &[[f32; 4]],
    indirect_records: &[AccumulationRecord],
    history_epoch: u32,
) -> Option<IndirectTransportDiagnosticsByMaterialId> {
    use std::collections::BTreeMap;

    if material_records.len() != indirect_records.len() {
        return None;
    }

    let mut serial_counts = BTreeMap::<u32, usize>::new();
    for (material, record) in material_records.iter().zip(indirect_records) {
        if material[1] == 1.0
            && record.flags == history_epoch
            && record.history_length > 0
            && record.radiance_and_weight[3] > 0.5
        {
            *serial_counts.entry(record.history_length).or_default() += 1;
        }
    }
    let frame_serial = serial_counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(serial, _)| serial)?;

    let mut totals = BTreeMap::<u32, (usize, [f64; 3], [f64; 2], f64)>::new();
    for (material, record) in material_records.iter().zip(indirect_records) {
        let material_id = material[0];
        if material[1] != 1.0
            || !material_id.is_finite()
            || !(0.0..1024.0).contains(&material_id)
            || material_id.fract() != 0.0
            || record.history_length != frame_serial
            || record.flags != history_epoch
            || record.radiance_and_weight[3] <= 0.5
        {
            continue;
        }

        let entry = totals.entry(material_id as u32).or_default();
        entry.0 += 1;
        for channel in 0..3 {
            entry.1[channel] += f64::from(record.radiance_and_weight[channel]);
        }
        for channel in 0..2 {
            entry.2[channel] += f64::from(record.first_and_second_moment[channel]);
        }
        entry.3 += f64::from(record.radiance_and_weight[3].floor());
    }

    Some((
        frame_serial,
        totals
            .into_iter()
            .map(
                |(material_id, (pixels, radiance, diagnostics, sample_marker))| {
                    let radiance = radiance.map(|value| (value / pixels as f64) as f32);
                    let diagnostics = diagnostics.map(|value| value as f32);
                    let nee_covered_continuations = (sample_marker - pixels as f64) as f32;
                    (
                        material_id,
                        pixels,
                        radiance,
                        diagnostics,
                        nee_covered_continuations,
                    )
                },
            )
            .collect(),
    ))
}

#[derive(Clone, Debug, PartialEq)]
pub struct FirstBounceMaterialTransferDiagnostic {
    pub source_material_id: u32,
    pub first_hit_material_id: u32,
    pub pixels: usize,
    pub mean_indirect_radiance: [f32; 3],
}

#[cfg(not(target_arch = "wasm32"))]
pub fn first_bounce_material_transfer_diagnostics_by_id(
    material_records: &[[f32; 4]],
    indirect_records: &[AccumulationRecord],
    history_epoch: u32,
) -> Option<(u32, Vec<FirstBounceMaterialTransferDiagnostic>)> {
    use std::collections::BTreeMap;

    if material_records.len() != indirect_records.len() {
        return None;
    }
    let mut serial_counts = BTreeMap::<u32, usize>::new();
    for (material, record) in material_records.iter().zip(indirect_records) {
        if material[1] == 1.0
            && record.flags == history_epoch
            && record.history_length > 0
            && record.radiance_and_weight[3] > 0.5
        {
            *serial_counts.entry(record.history_length).or_default() += 1;
        }
    }
    let frame_serial = serial_counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(serial, _)| serial)?;
    let mut totals = BTreeMap::<(u32, u32), (usize, [f64; 3])>::new();
    for (material, record) in material_records.iter().zip(indirect_records) {
        let source_material = material[0];
        if material[1] != 1.0
            || !source_material.is_finite()
            || !(0.0..256.0).contains(&source_material)
            || source_material.fract() != 0.0
            || record.history_length != frame_serial
            || record.flags != history_epoch
            || record.radiance_and_weight[3] <= 0.5
        {
            continue;
        }
        let encoded_target = (record.radiance_and_weight[3].fract()
            * WAVEFRONT_FIRST_HIT_MATERIAL_TAG_SCALE)
            .round();
        if !encoded_target.is_finite() || !(1.0..=256.0).contains(&encoded_target) {
            continue;
        }
        let target_material = encoded_target as u32 - 1;
        let entry = totals
            .entry((source_material as u32, target_material))
            .or_default();
        entry.0 += 1;
        for channel in 0..3 {
            entry.1[channel] += f64::from(record.radiance_and_weight[channel]);
        }
    }
    Some((
        frame_serial,
        totals
            .into_iter()
            .map(
                |((source_material_id, first_hit_material_id), (pixels, total))| {
                    FirstBounceMaterialTransferDiagnostic {
                        source_material_id,
                        first_hit_material_id,
                        pixels,
                        mean_indirect_radiance: total.map(|value| (value / pixels as f64) as f32),
                    }
                },
            )
            .collect(),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn progressive_sample_progress(
    records: &[AccumulationRecord],
    active_surface_mask: &[bool],
    history_epoch: u32,
    target_spp: u32,
) -> CornellSampleProgress {
    let mut progress = CornellSampleProgress {
        output_pixels: records.len(),
        ..Default::default()
    };
    if records.len() != active_surface_mask.len() {
        return progress;
    }

    let mut min_spp = u32::MAX;
    let mut total_spp = 0u64;
    for (record, is_active_surface) in records.iter().zip(active_surface_mask) {
        if !is_active_surface {
            continue;
        }

        let sample_count = if record.flags == history_epoch {
            record.history_length
        } else {
            0
        };
        progress.active_surface_pixels += 1;
        min_spp = min_spp.min(sample_count);
        progress.max_spp = progress.max_spp.max(sample_count);
        total_spp += u64::from(sample_count);
        progress.target_spp_pixels += usize::from(sample_count > 0 && sample_count >= target_spp);
    }

    if progress.active_surface_pixels > 0 {
        progress.min_spp = min_spp;
        progress.mean_spp = total_spp as f32 / progress.active_surface_pixels as f32;
    }
    progress
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn packed_material_base_color(
    scene_words: &[u32],
    material_id: u32,
) -> Option<[f32; 3]> {
    let word_count = *scene_words.get(2)? as usize;
    if word_count < PACKED_SCENE_HEADER_WORDS || word_count > scene_words.len() {
        return None;
    }

    let range_base = 4usize.checked_add(SceneTableKind::Materials as usize * 4)?;
    let offset = *scene_words.get(range_base)? as usize;
    let count = *scene_words.get(range_base + 1)? as usize;
    let stride = *scene_words.get(range_base + 2)? as usize;
    if stride < 23 || count == 0 || !count.is_multiple_of(stride) {
        return None;
    }
    let table_end = offset.checked_add(count)?;
    if table_end > word_count {
        return None;
    }

    let record_index = usize::try_from(material_id).ok()?;
    let record_offset = offset.checked_add(record_index.checked_mul(stride)?)?;
    let record_end = record_offset.checked_add(stride)?;
    if record_end > table_end {
        return None;
    }
    let color_offset = record_offset.checked_add(20)?;
    let color_end = color_offset.checked_add(3)?;
    if color_end > record_end {
        return None;
    }
    let color = [0, 1, 2].map(|channel| f32::from_bits(scene_words[color_offset + channel]));
    color.iter().all(|value| value.is_finite()).then_some(color)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn packed_material_mask_data(
    scene_words: &[u32],
    material_id: u32,
) -> Option<CornellPackedMaterial> {
    let word_count = *scene_words.get(2)? as usize;
    if word_count < PACKED_SCENE_HEADER_WORDS || word_count > scene_words.len() {
        return None;
    }

    let range_base = 4usize.checked_add(SceneTableKind::Materials as usize * 4)?;
    let offset = *scene_words.get(range_base)? as usize;
    let count = *scene_words.get(range_base + 1)? as usize;
    let stride = *scene_words.get(range_base + 2)? as usize;
    if stride < 28 || count == 0 || !count.is_multiple_of(stride) {
        return None;
    }
    let table_end = offset.checked_add(count)?;
    if table_end > word_count {
        return None;
    }

    let record_offset =
        offset.checked_add(usize::try_from(material_id).ok()?.checked_mul(stride)?)?;
    let record_end = record_offset.checked_add(stride)?;
    if record_end > table_end {
        return None;
    }
    let base_color = [0, 1, 2].map(|channel| {
        scene_words
            .get(record_offset + 20 + channel)
            .copied()
            .map(f32::from_bits)
            .unwrap_or(f32::NAN)
    });
    let emissive_color = [0, 1, 2].map(|channel| {
        scene_words
            .get(record_offset + 24 + channel)
            .copied()
            .map(f32::from_bits)
            .unwrap_or(f32::NAN)
    });
    let emissive_strength = scene_words
        .get(record_offset + 27)
        .copied()
        .map(f32::from_bits)?;
    (base_color
        .iter()
        .chain(emissive_color.iter())
        .all(|value| value.is_finite())
        && emissive_strength.is_finite())
    .then_some(CornellPackedMaterial {
        base_color,
        emissive_color,
        emissive_strength,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn packed_material_mask_table(
    scene_words: &[u32],
) -> Option<Vec<CornellPackedMaterial>> {
    let range_base = 4usize.checked_add(SceneTableKind::Materials as usize * 4)?;
    let count = *scene_words.get(range_base + 1)? as usize;
    let stride = *scene_words.get(range_base + 2)? as usize;
    if count == 0 || stride < 28 || !count.is_multiple_of(stride) {
        return None;
    }
    (0..count / stride)
        .map(|material_id| packed_material_mask_data(scene_words, material_id as u32))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PackedSceneInstanceMaterialMapping {
    pub instance_id: u32,
    pub transform_id: u32,
    pub mesh_id: u32,
    pub material_id: u32,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn cornell_packed_scene_snapshot_bytes(tlas_start: u32, scene_words: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((scene_words.len() + 1) * std::mem::size_of::<u32>());
    bytes.extend_from_slice(&tlas_start.to_le_bytes());
    for word in scene_words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes
}

pub(crate) fn packed_scene_instance_material_mappings(
    scene_words: &[u32],
) -> Option<Vec<PackedSceneInstanceMaterialMapping>> {
    let word_count = *scene_words.get(2)? as usize;
    if word_count < PACKED_SCENE_HEADER_WORDS || word_count > scene_words.len() {
        return None;
    }

    let table = |kind: SceneTableKind, expected_stride: usize| {
        let header = 4usize.checked_add((kind as usize).checked_mul(4)?)?;
        let offset = *scene_words.get(header)? as usize;
        let count = *scene_words.get(header + 1)? as usize;
        let stride = *scene_words.get(header + 2)? as usize;
        let end = offset.checked_add(count)?;
        (stride == expected_stride && count.is_multiple_of(stride) && end <= word_count)
            .then_some((offset, count / stride))
    };
    let (instance_offset, instance_count) = table(SceneTableKind::Instances, 4)?;
    let (transform_offset, transform_count) = table(SceneTableKind::Transforms, 16)?;
    let (mesh_offset, mesh_count) = table(SceneTableKind::Meshes, 16)?;
    let (material_offset, material_count) = table(SceneTableKind::Materials, 48)?;
    let mut mappings = Vec::with_capacity(instance_count);

    for instance_id in 0..instance_count {
        let base = instance_offset.checked_add(instance_id.checked_mul(4)?)?;
        let transform_id = *scene_words.get(base)?;
        let mesh_id = *scene_words.get(base + 1)?;
        if transform_id as usize >= transform_count || mesh_id as usize >= mesh_count {
            return None;
        }
        let mesh = mesh_offset.checked_add((mesh_id as usize).checked_mul(16)?)?;
        let material_id = *scene_words.get(mesh + 3)? as i32;
        if material_id < 0 || material_id as usize >= material_count {
            return None;
        }
        if transform_offset
            .checked_add((transform_id as usize).checked_mul(16)?)?
            .checked_add(16)?
            > word_count
            || material_offset
                .checked_add((material_id as usize).checked_mul(48)?)?
                .checked_add(48)?
                > word_count
        {
            return None;
        }
        mappings.push(PackedSceneInstanceMaterialMapping {
            instance_id: instance_id as u32,
            transform_id,
            mesh_id,
            material_id: material_id as u32,
        });
    }

    Some(mappings)
}

fn half_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = ((bits >> 10) & 0x1f) as i32;
    let fraction = (bits & 0x03ff) as u32;
    match exponent {
        0 if fraction == 0 => sign * 0.0,
        0 => sign * (fraction as f32 / 1024.0) * 2.0f32.powi(-14),
        31 if fraction == 0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + fraction as f32 / 1024.0) * 2.0f32.powi(exponent - 15),
    }
}

fn decode_packed_octahedral_normal(packed: u32) -> Option<[f32; 3]> {
    let mut x = half_to_f32(packed as u16);
    let mut y = half_to_f32((packed >> 16) as u16);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let z = 1.0 - x.abs() - y.abs();
    if z < 0.0 {
        let old_x = x;
        x = (1.0 - y.abs()) * if old_x >= 0.0 { 1.0 } else { -1.0 };
        y = (1.0 - old_x.abs()) * if y >= 0.0 { 1.0 } else { -1.0 };
    }
    let length = (x * x + y * y + z * z).sqrt();
    (length.is_finite() && length > 1.0e-6).then_some([x / length, y / length, z / length])
}

// Exclude the near-neutral beige material's small red-channel bias.
const CORNELL_BASE_COLOR_DOMINANCE_MINIMUM: f32 = 0.05;

fn enough_surface_pixels(surface_pixels: usize, active_pixels: usize) -> bool {
    active_pixels > 0 && surface_pixels as f64 >= active_pixels as f64 * 0.01
}

/// Derive the Cornell surface masks from the packed G-buffer and material table.
pub fn cornell_surface_masks(
    world_records: &[[f32; 4]],
    material_records: &[[f32; 4]],
    packed_base_colors: &[CornellPackedMaterial],
) -> Option<CornellSurfaceMasks> {
    use std::collections::BTreeSet;

    if world_records.is_empty()
        || world_records.len() != material_records.len()
        || packed_base_colors.is_empty()
    {
        return None;
    }

    let mut active = vec![false; world_records.len()];
    let mut non_emissive_active = vec![false; world_records.len()];
    let mut material_ids = vec![None; world_records.len()];
    let mut positions = vec![[0.0; 3]; world_records.len()];
    let mut normals = vec![[0.0; 3]; world_records.len()];
    let mut min_world_y = f32::INFINITY;
    let mut max_world_y = f32::NEG_INFINITY;

    for (index, (world, material)) in world_records.iter().zip(material_records).enumerate() {
        let valid = material[1];
        if !valid.is_finite() {
            return None;
        }
        if valid == 0.0 {
            continue;
        }
        if valid != 1.0 {
            return None;
        }

        let material_id = material[0];
        if !material_id.is_finite()
            || material_id < 0.0
            || material_id.fract() != 0.0
            || material_id as usize >= packed_base_colors.len()
        {
            return None;
        }
        let position = [world[0], world[1], world[2]];
        if position.iter().any(|value| !value.is_finite()) {
            return None;
        }
        let normal = decode_packed_octahedral_normal(world[3].to_bits())?;
        let packed_material = packed_base_colors[material_id as usize];
        if packed_material
            .base_color
            .iter()
            .chain(packed_material.emissive_color.iter())
            .any(|value| !value.is_finite())
            || !packed_material.emissive_strength.is_finite()
        {
            return None;
        }

        active[index] = true;
        non_emissive_active[index] = !packed_material.is_emissive();
        material_ids[index] = Some(material_id as usize);
        positions[index] = position;
        normals[index] = normal;
        min_world_y = min_world_y.min(position[1]);
        max_world_y = max_world_y.max(position[1]);
    }

    let active_count = active.iter().filter(|value| **value).count();
    if active_count == 0 {
        return None;
    }

    let mut red_material_ids = BTreeSet::new();
    let mut green_material_ids = BTreeSet::new();
    for material_id in material_ids.iter().flatten().copied() {
        let [red, green, blue] = packed_base_colors[material_id].base_color;
        if red - green.max(blue) > CORNELL_BASE_COLOR_DOMINANCE_MINIMUM {
            red_material_ids.insert(material_id);
        }
        if green - red.max(blue) > CORNELL_BASE_COLOR_DOMINANCE_MINIMUM {
            green_material_ids.insert(material_id);
        }
    }
    if red_material_ids.len() != 1 || green_material_ids.len() != 1 {
        return None;
    }
    let red_material_id = *red_material_ids.first()?;
    let green_material_id = *green_material_ids.first()?;
    if red_material_id == green_material_id {
        return None;
    }

    let red_wall = material_ids
        .iter()
        .map(|material_id| *material_id == Some(red_material_id))
        .collect::<Vec<_>>();
    let green_wall = material_ids
        .iter()
        .map(|material_id| *material_id == Some(green_material_id))
        .collect::<Vec<_>>();

    let world_y_range = max_world_y - min_world_y;
    let plane_tolerance = (world_y_range * 0.01).max(1.0e-4);
    let mut upper_horizontal = active
        .iter()
        .enumerate()
        .filter_map(|(index, is_active)| {
            (*is_active
                && non_emissive_active[index]
                && normals[index][1].abs() >= 0.95
                && positions[index][1] >= max_world_y - plane_tolerance * 2.0)
                .then_some((positions[index][1], index))
        })
        .collect::<Vec<_>>();
    upper_horizontal.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut upper_planes: Vec<Vec<(f32, usize)>> = Vec::new();
    for candidate in upper_horizontal {
        match upper_planes.last_mut() {
            Some(plane) if candidate.0 - plane[0].0 <= plane_tolerance => plane.push(candidate),
            _ => upper_planes.push(vec![candidate]),
        }
    }
    let mut coherent_upper_planes = upper_planes
        .into_iter()
        .filter(|plane| {
            let plane_min = plane.first().unwrap().0;
            let plane_max = plane.last().unwrap().0;
            enough_surface_pixels(plane.len(), active_count)
                && plane_max - plane_min <= plane_tolerance
                && max_world_y - plane_max <= plane_tolerance * 2.0
        })
        .collect::<Vec<_>>();
    if coherent_upper_planes.len() != 1 {
        return None;
    }
    let ceiling_plane = coherent_upper_planes.pop()?;
    let mut ceiling = vec![false; world_records.len()];
    for (_, index) in ceiling_plane {
        ceiling[index] = true;
    }

    let red_count = red_wall.iter().filter(|value| **value).count();
    let green_count = green_wall.iter().filter(|value| **value).count();
    let ceiling_count = ceiling.iter().filter(|value| **value).count();
    let non_emissive_count = non_emissive_active.iter().filter(|value| **value).count();
    if !enough_surface_pixels(red_count, active_count)
        || !enough_surface_pixels(green_count, active_count)
        || !enough_surface_pixels(ceiling_count, active_count)
        || non_emissive_count == 0
    {
        return None;
    }
    for index in 0..active.len() {
        if (red_wall[index] && green_wall[index])
            || (red_wall[index] && ceiling[index])
            || (green_wall[index] && ceiling[index])
        {
            return None;
        }
    }

    Some(CornellSurfaceMasks {
        active,
        red_wall,
        green_wall,
        ceiling,
        non_emissive_active,
    })
}

/// Check Cornell-like image invariants over the full linear HDR image.
///
/// Inputs are RGBA float pixels in row-major top-to-bottom order. Values are tone-mapped only
/// for metrics, so the thresholds remain stable for HDR accumulators.
pub fn diagnose_cornell_image(width: u32, height: u32, pixels: &[f32]) -> CornellImageDiagnostic {
    diagnose_cornell_image_in_rect(
        width,
        height,
        pixels,
        PresentationRect {
            x: 0,
            y: 0,
            width,
            height,
        },
    )
}

/// Check image invariants within the fitted scene rectangle, excluding output bars.
pub fn diagnose_cornell_image_in_rect(
    width: u32,
    height: u32,
    pixels: &[f32],
    rect: PresentationRect,
) -> CornellImageDiagnostic {
    let pixel_count = width as usize * height as usize;
    let finite = pixels.len() == pixel_count * 4 && pixels.iter().all(|value| value.is_finite());
    let rect_right = rect.x.checked_add(rect.width);
    let rect_bottom = rect.y.checked_add(rect.height);
    if width == 0
        || height == 0
        || rect.width == 0
        || rect.height == 0
        || rect_right.is_none_or(|right| right > width)
        || rect_bottom.is_none_or(|bottom| bottom > height)
        || pixels.len() < pixel_count * 4
    {
        return CornellImageDiagnostic {
            finite,
            coverage: 0.0,
            mean_luminance: 0.0,
            non_black: false,
            non_white: true,
            red_wall_band: usize::MAX,
            green_wall_band: usize::MAX,
            red_wall_score: 0.0,
            green_wall_score: 0.0,
            red_green_separation: false,
            bright_ceiling: false,
            surface_masks_valid: false,
            active_surface_pixels: 0,
            red_wall_pixels: 0,
            green_wall_pixels: 0,
            ceiling_pixels: 0,
            non_emissive_active_pixels: 0,
            ceiling_luminance: 0.0,
            non_emissive_luminance: 0.0,
        };
    }

    let content_pixel_count = rect.width as usize * rect.height as usize;
    let mut sum_luminance = 0.0;
    let mut covered = 0usize;
    let mut bands = [[0.0f32; 3]; 3];
    let mut band_counts = [0usize; 3];
    let mut top_sum = 0.0;
    let mut lower_sum = 0.0;
    for local_y in 0..rect.height as usize {
        let y = rect.y as usize + local_y;
        for local_x in 0..rect.width as usize {
            let x = rect.x as usize + local_x;
            let offset = (y * width as usize + x) * 4;
            let rgb = [pixels[offset], pixels[offset + 1], pixels[offset + 2]];
            let mapped = rgb.map(|value| value.max(0.0) / (1.0 + value.max(0.0)));
            let luminance = 0.2126 * mapped[0] + 0.7152 * mapped[1] + 0.0722 * mapped[2];
            sum_luminance += luminance;
            covered += usize::from(luminance > 0.002);
            let band = (local_x * 3 / rect.width as usize).min(2);
            bands[band]
                .iter_mut()
                .zip(mapped)
                .for_each(|(dst, value)| *dst += value);
            band_counts[band] += 1;
            if local_y * 4 < rect.height as usize {
                top_sum += luminance;
            } else {
                lower_sum += luminance;
            }
        }
    }
    for (band, count) in bands.iter_mut().zip(band_counts) {
        if count != 0 {
            band.iter_mut().for_each(|value| *value /= count as f32);
        }
    }
    let mean_luminance = sum_luminance / content_pixel_count as f32;
    let coverage = covered as f32 / content_pixel_count as f32;
    let red_scores = bands.map(|band| band[0] - band[1].max(band[2]));
    let green_scores = bands.map(|band| band[1] - band[0].max(band[2]));
    let red_wall_band = red_scores
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index)
        .unwrap_or(usize::MAX);
    let green_wall_band = green_scores
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index)
        .unwrap_or(usize::MAX);
    let red_wall_score = red_scores[red_wall_band];
    let green_wall_score = green_scores[green_wall_band];
    let red_green_separation = red_wall_band.abs_diff(green_wall_band) >= 1
        && red_wall_score > 0.02
        && green_wall_score > 0.02;
    let top_mean = top_sum / (content_pixel_count as f32 * 0.25);
    let lower_mean = lower_sum / (content_pixel_count as f32 * 0.75);

    CornellImageDiagnostic {
        finite,
        coverage,
        mean_luminance,
        non_black: coverage > 0.01 && mean_luminance > 0.005,
        non_white: mean_luminance < 0.95,
        red_wall_band,
        green_wall_band,
        red_wall_score,
        green_wall_score,
        red_green_separation,
        bright_ceiling: top_mean > 0.12 && top_mean > lower_mean * 1.10 + 0.01,
        surface_masks_valid: false,
        active_surface_pixels: 0,
        red_wall_pixels: 0,
        green_wall_pixels: 0,
        ceiling_pixels: 0,
        non_emissive_active_pixels: 0,
        ceiling_luminance: top_mean,
        non_emissive_luminance: lower_mean,
    }
}

fn infer_mask_source_dimensions(
    mask_pixel_count: usize,
    presentation_rect: inox_render::PresentationRect,
) -> Option<(usize, usize)> {
    if presentation_rect.width == 0 || presentation_rect.height == 0 || mask_pixel_count == 0 {
        return None;
    }
    let rect_width = presentation_rect.width as usize;
    let rect_height = presentation_rect.height as usize;
    if rect_width.checked_mul(rect_height)? == mask_pixel_count {
        return Some((rect_width, rect_height));
    }

    let expected_aspect = rect_width as f64 / rect_height as f64;
    let mut best = None::<(f64, usize, usize)>;
    let max_width = (mask_pixel_count as f64).sqrt() as usize;
    for width in 1..=max_width {
        if !mask_pixel_count.is_multiple_of(width) {
            continue;
        }
        let height = mask_pixel_count / width;
        for (source_width, source_height) in [(width, height), (height, width)] {
            let aspect = source_width as f64 / source_height as f64;
            let error = (aspect / expected_aspect).ln().abs();
            if best.is_none_or(|(best_error, _, _)| error < best_error) {
                best = Some((error, source_width, source_height));
            }
        }
    }
    let (error, width, height) = best?;
    (error <= 0.01).then_some((width, height))
}

/// Check the completed image against G-buffer-derived Cornell surface masks.
pub fn diagnose_cornell_image_with_masks(
    width: u32,
    height: u32,
    pixels: &[f32],
    presentation_rect: inox_render::PresentationRect,
    masks: &CornellSurfaceMasks,
) -> CornellImageDiagnostic {
    let mut diagnostic = diagnose_cornell_image_in_rect(width, height, pixels, presentation_rect);
    diagnostic.red_wall_band = usize::MAX;
    diagnostic.green_wall_band = usize::MAX;
    diagnostic.red_wall_score = 0.0;
    diagnostic.green_wall_score = 0.0;
    diagnostic.red_green_separation = false;
    diagnostic.bright_ceiling = false;
    diagnostic.surface_masks_valid = false;

    diagnostic.active_surface_pixels = masks.active.iter().filter(|value| **value).count();
    diagnostic.red_wall_pixels = masks.red_wall.iter().filter(|value| **value).count();
    diagnostic.green_wall_pixels = masks.green_wall.iter().filter(|value| **value).count();
    diagnostic.ceiling_pixels = masks.ceiling.iter().filter(|value| **value).count();
    diagnostic.non_emissive_active_pixels = masks
        .non_emissive_active
        .iter()
        .filter(|value| **value)
        .count();

    let mask_len = masks.active.len();
    let same_length = mask_len > 0
        && masks.red_wall.len() == mask_len
        && masks.green_wall.len() == mask_len
        && masks.ceiling.len() == mask_len
        && masks.non_emissive_active.len() == mask_len;
    let Some((source_width, source_height)) = same_length
        .then(|| infer_mask_source_dimensions(mask_len, presentation_rect))
        .flatten()
    else {
        return diagnostic;
    };
    if source_width.checked_mul(source_height) != Some(mask_len) {
        return diagnostic;
    }

    let active_count = diagnostic.active_surface_pixels;
    let subsets_valid = (0..mask_len).all(|index| {
        (!masks.red_wall[index]
            || masks.active[index] && !masks.green_wall[index] && !masks.ceiling[index])
            && (!masks.green_wall[index] || masks.active[index] && !masks.ceiling[index])
            && (!masks.ceiling[index] || masks.active[index])
            && (!masks.non_emissive_active[index] || masks.active[index])
    });
    let source_masks_valid = subsets_valid
        && enough_surface_pixels(diagnostic.red_wall_pixels, active_count)
        && enough_surface_pixels(diagnostic.green_wall_pixels, active_count)
        && enough_surface_pixels(diagnostic.ceiling_pixels, active_count)
        && diagnostic.non_emissive_active_pixels > 0;
    if !source_masks_valid
        || width == 0
        || height == 0
        || pixels.len() != width as usize * height as usize * 4
        || presentation_rect.width == 0
        || presentation_rect.height == 0
        || presentation_rect
            .x
            .checked_add(presentation_rect.width)
            .is_none_or(|right| right > width)
        || presentation_rect
            .y
            .checked_add(presentation_rect.height)
            .is_none_or(|bottom| bottom > height)
    {
        return diagnostic;
    }

    let mut red_score = 0.0f64;
    let mut green_score = 0.0f64;
    let mut ceiling_luminance = 0.0f64;
    let mut non_emissive_luminance = 0.0f64;
    let mut sampled_red = 0usize;
    let mut sampled_green = 0usize;
    let mut sampled_ceiling = 0usize;
    let mut sampled_non_emissive = 0usize;
    for local_y in 0..presentation_rect.height as usize {
        let source_y = (((local_y as f64 + 0.5) * source_height as f64)
            / presentation_rect.height as f64) as usize;
        let source_y = source_y.min(source_height - 1);
        let output_y = presentation_rect.y as usize + local_y;
        for local_x in 0..presentation_rect.width as usize {
            let source_x = (((local_x as f64 + 0.5) * source_width as f64)
                / presentation_rect.width as f64) as usize;
            let source_index = source_y * source_width + source_x.min(source_width - 1);
            let output_x = presentation_rect.x as usize + local_x;
            let pixel_offset = (output_y * width as usize + output_x) * 4;
            let rgb = [
                pixels[pixel_offset],
                pixels[pixel_offset + 1],
                pixels[pixel_offset + 2],
            ];
            let mapped = rgb.map(|value| {
                let value = value.max(0.0);
                value / (1.0 + value)
            });
            let luminance = 0.2126 * mapped[0] + 0.7152 * mapped[1] + 0.0722 * mapped[2];

            if masks.red_wall[source_index] {
                red_score += f64::from(mapped[0] - mapped[1].max(mapped[2]));
                sampled_red += 1;
            }
            if masks.green_wall[source_index] {
                green_score += f64::from(mapped[1] - mapped[0].max(mapped[2]));
                sampled_green += 1;
            }
            if masks.ceiling[source_index] {
                ceiling_luminance += f64::from(luminance);
                sampled_ceiling += 1;
            }
            if masks.non_emissive_active[source_index] {
                non_emissive_luminance += f64::from(luminance);
                sampled_non_emissive += 1;
            }
        }
    }

    if sampled_red == 0 || sampled_green == 0 || sampled_ceiling == 0 || sampled_non_emissive == 0 {
        return diagnostic;
    }
    diagnostic.red_wall_score = (red_score / sampled_red as f64) as f32;
    diagnostic.green_wall_score = (green_score / sampled_green as f64) as f32;
    diagnostic.ceiling_luminance = (ceiling_luminance / sampled_ceiling as f64) as f32;
    diagnostic.non_emissive_luminance =
        (non_emissive_luminance / sampled_non_emissive as f64) as f32;
    diagnostic.surface_masks_valid = true;
    diagnostic.red_green_separation =
        diagnostic.red_wall_score > 0.02 && diagnostic.green_wall_score > 0.02;
    diagnostic.bright_ceiling = diagnostic.ceiling_luminance > 0.12
        && diagnostic.ceiling_luminance > diagnostic.non_emissive_luminance * 1.10 + 0.01;
    diagnostic
}

/// Read and publish every queue header after a submitted frame completes.
///
/// The staging readback waits for GPU completion, so this is safe to register
/// as a post-submit callback rather than inspecting the CPU-side mirror.
#[cfg(not(target_arch = "wasm32"))]
pub fn report_wavefront_queue_diagnostics(render_context: &RenderContext) {
    static OVERFLOW_STATES: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    static HEADER_COMPLETE_MARKER_EMITTED: OnceLock<()> = OnceLock::new();
    static NO_OVERFLOW_MARKER_EMITTED: OnceLock<()> = OnceLock::new();
    let states = OVERFLOW_STATES.get_or_init(|| Mutex::new(HashMap::new()));
    let diagnostics = match read_wavefront_queue_diagnostics(render_context) {
        Ok(diagnostics) => diagnostics,
        Err(error) => {
            eprintln!(
                "INOX_NATIVE_WAVEFRONT_QUEUE_HEADERS_FAILED expected={} received={} missing={}",
                error.expected,
                error.received,
                error.missing.join(","),
            );
            return;
        }
    };
    let frame_serial = render_context
        .global_buffers()
        .constant_data
        .read()
        .ok()
        .map(|constants| constants.frame_serial())
        .unwrap_or(0);
    if frame_serial.is_multiple_of(8) {
        let counts = diagnostics
            .iter()
            .map(|diagnostic| format!("{}={}", diagnostic.name, diagnostic.header.count))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!("INOX_NATIVE_WAVEFRONT_QUEUE_COUNTS frame_serial={frame_serial} {counts}");
    }
    let marker_state =
        queue_diagnostic_marker_state(&diagnostics, EXPECTED_WAVEFRONT_QUEUE_HEADER_COUNT);
    if marker_state.complete && HEADER_COMPLETE_MARKER_EMITTED.set(()).is_ok() {
        eprintln!(
            "INOX_NATIVE_WAVEFRONT_QUEUE_HEADERS_COMPLETE count={} expected={} active_bounces={}",
            diagnostics.len(),
            EXPECTED_WAVEFRONT_QUEUE_HEADER_COUNT,
            diagnostics
                .first()
                .map(|diagnostic| diagnostic.active_bounce_count)
                .unwrap_or(0),
        );
    }
    if marker_state.no_overflow && NO_OVERFLOW_MARKER_EMITTED.set(()).is_ok() {
        eprintln!(
            "INOX_NATIVE_WAVEFRONT_QUEUE_NO_OVERFLOW count={} expected={} active_bounces={}",
            diagnostics.len(),
            EXPECTED_WAVEFRONT_QUEUE_HEADER_COUNT,
            diagnostics
                .first()
                .map(|diagnostic| diagnostic.active_bounce_count)
                .unwrap_or(0),
        );
    }
    let Ok(mut states) = states.lock() else {
        return;
    };

    for diagnostic in diagnostics {
        let overflowed = diagnostic.header.is_overflowed();
        let was_overflowed = states
            .insert(diagnostic.name.clone(), overflowed)
            .unwrap_or(false);
        // Report only transitions into overflow. Persistent overflow is deduplicated
        // until the queue recovers, keeping frame-by-frame diagnostics usable.
        if overflowed && !was_overflowed {
            eprintln!(
                "wavefront queue {} overflowed: count={} capacity={} requested={} dropped={} active_bounces={}",
                diagnostic.name,
                diagnostic.header.count,
                diagnostic.actual_capacity,
                diagnostic.requested_capacity,
                diagnostic.dropped_records,
                diagnostic.active_bounce_count,
            );
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn report_cornell_algorithm_diagnostics(render_context: &RenderContext) {
    use std::collections::BTreeMap;

    let buffers = render_context.global_buffers();
    let world = buffers.vector::<RayPackedData>();
    let material = buffers.vector::<RadiancePackedData>();
    let world_id = world.read().ok().map(|data| data.buffer_id());
    let material_id = material.read().ok().map(|data| data.buffer_id());
    let Some(world) = world_id.and_then(|id| render_context.read_buffer_as::<f32>(id)) else {
        eprintln!("INOX_NATIVE_CORNELL_ALGORITHM_DIAGNOSTICS gbuffer=unavailable");
        return;
    };
    let Some(material) = material_id.and_then(|id| render_context.read_buffer_as::<f32>(id)) else {
        eprintln!("INOX_NATIVE_CORNELL_ALGORITHM_DIAGNOSTICS material_buffer=unavailable");
        return;
    };
    let world_nonzero = world
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|record| record[..3].iter().any(|value| *value != 0.0))
        .count();
    eprintln!(
        "INOX_NATIVE_CORNELL_GBUFFER_WORLD_DIAGNOSTICS records={} nonzero={}",
        world.len() / 4,
        world_nonzero
    );
    let mut histogram = BTreeMap::<u32, usize>::new();
    let mut material_pixels = 0usize;
    for value in material.as_chunks::<4>().0.iter().map(|record| record[0]) {
        if value.is_finite() && (0.0..1024.0).contains(&value) && value.fract() == 0.0 {
            *histogram.entry(value as u32).or_default() += 1;
            material_pixels += 1;
        }
    }
    let scene = buffers.vector_with_id::<u32>(WAVEFRONT_SCENE_ID);
    let scene_words = scene
        .read()
        .ok()
        .map(|data| data.buffer_id())
        .and_then(|buffer| render_context.read_buffer_as::<u32>(buffer))
        .unwrap_or_default();
    let table = |kind: usize| -> Option<(usize, usize, usize)> {
        let base = 4usize.checked_add(kind.checked_mul(4)?)?;
        let offset = *scene_words.get(base)? as usize;
        let count = *scene_words.get(base + 1)? as usize;
        let stride = *scene_words.get(base + 2)? as usize;
        (offset.checked_add(count)? <= scene_words.len()).then_some((offset, count, stride))
    };
    match packed_scene_instance_material_mappings(&scene_words) {
        Some(mappings) => {
            eprintln!("INOX_NATIVE_CORNELL_INSTANCE_MATERIAL_MAPPING rows={mappings:?}")
        }
        None => eprintln!("INOX_NATIVE_CORNELL_INSTANCE_MATERIAL_MAPPING unavailable"),
    }
    let tlas_start = buffers
        .constant_data
        .read()
        .ok()
        .map(|constants| constants.tlas_starting_index())
        .unwrap_or(u32::MAX);
    if let Some(path) = std::env::var_os("INOX_NATIVE_CORNELL_DUMP_PACKED_SCENE") {
        let snapshot = cornell_packed_scene_snapshot_bytes(tlas_start, &scene_words);
        match std::fs::write(&path, snapshot) {
            Ok(()) => eprintln!(
                "INOX_NATIVE_CORNELL_PACKED_SCENE_DUMP words={} tlas_start={} result=written",
                scene_words.len(),
                tlas_start,
            ),
            Err(error) => eprintln!(
                "INOX_NATIVE_CORNELL_PACKED_SCENE_DUMP words={} tlas_start={} result=failed error={error}",
                scene_words.len(),
                tlas_start,
            ),
        }
    }
    let tlas_root = table(7).and_then(|(offset, count, stride)| {
        let node_count = count / stride.max(1);
        let node_index = tlas_start as usize;
        if stride < 8 || node_index >= node_count {
            return None;
        }
        let base = offset.checked_add(node_index.checked_mul(stride)?)?;
        let minimum = [0, 1, 2].map(|axis| {
            scene_words
                .get(base + axis)
                .copied()
                .map(f32::from_bits)
                .unwrap_or(f32::NAN)
        });
        let maximum = [4, 5, 6].map(|axis| {
            scene_words
                .get(base + axis)
                .copied()
                .map(f32::from_bits)
                .unwrap_or(f32::NAN)
        });
        let miss = scene_words
            .get(base + 3)
            .copied()
            .map(|value| value as i32)?;
        let reference = scene_words
            .get(base + 7)
            .copied()
            .map(|value| value as i32)?;
        Some((minimum, maximum, miss, reference, node_count))
    });
    if let Some((minimum, maximum, miss, reference, node_count)) = tlas_root {
        eprintln!(
            "INOX_NATIVE_CORNELL_TLAS_ROOT start={} nodes={} min={:?} max={:?} miss={} ref={}",
            tlas_start, node_count, minimum, maximum, miss, reference,
        );
    } else {
        eprintln!(
            "INOX_NATIVE_CORNELL_TLAS_ROOT unavailable start={}",
            tlas_start
        );
    }
    let primary_ray_count = read_wavefront_queue_diagnostics(render_context)
        .ok()
        .and_then(|diagnostics| {
            diagnostics
                .into_iter()
                .find(|diagnostic| diagnostic.name == "primary")
                .map(|diagnostic| diagnostic.header.count as usize)
        })
        .unwrap_or(0);
    let primary_rays = read_primary_ray_samples(render_context, primary_ray_count);
    let mut samples_by_material = BTreeMap::<u32, Vec<String>>::new();
    let mut inspected_rays = 0usize;
    if let Some(primary_rays) = primary_rays {
        inspected_rays = primary_rays.len();
        for ray in primary_rays {
            let pixel = ray.pixel_index as usize;
            let Some(base) = pixel.checked_mul(4) else {
                continue;
            };
            if base + 3 >= material.len() || base + 3 >= world.len() {
                continue;
            }
            let material_value = material[base];
            if !material_value.is_finite()
                || !(0.0..256.0).contains(&material_value)
                || material_value.fract() != 0.0
            {
                continue;
            }
            let source_material_id = material_value as u32;
            if !(4..=7).contains(&source_material_id) {
                continue;
            }
            let samples = samples_by_material.entry(source_material_id).or_default();
            if samples.len() >= 2 {
                continue;
            }
            let gbuffer_position = [world[base], world[base + 1], world[base + 2]];
            let normal_bits = world[base + 3].to_bits();
            let inside_tlas = tlas_root.is_some_and(|(minimum, maximum, _, _, _)| {
                (0..3).all(|axis| {
                    gbuffer_position[axis] >= minimum[axis]
                        && gbuffer_position[axis] <= maximum[axis]
                })
            });
            samples.push(format!(
                "pixel={} gpos={:?} normal_bits=0x{:08x} ray_origin={:?} ray_direction={:?} direction_length={:.3} throughput={:?} inside_tlas={}",
                ray.pixel_index,
                gbuffer_position,
                normal_bits,
                &ray.origin_and_t_min[..3],
                &ray.direction_and_t_max[..3],
                (ray.direction_and_t_max[..3].iter().map(|value| value * value).sum::<f32>()).sqrt(),
                &ray.throughput[..3],
                inside_tlas,
            ));
        }
    }
    let ray_sample_summary = samples_by_material
        .into_iter()
        .map(|(material_id, samples)| format!("source_id{material_id}={samples:?}"))
        .collect::<Vec<_>>()
        .join(" ");
    eprintln!(
        "INOX_NATIVE_CORNELL_PRIMARY_RAY_SAMPLES primary_count={} inspected={} {}",
        primary_ray_count,
        inspected_rays,
        if ray_sample_summary.is_empty() {
            "unavailable"
        } else {
            &ray_sample_summary
        },
    );
    let mut instance_meshes = BTreeMap::<u32, usize>::new();
    if let Some((offset, count, stride)) = table(3) {
        for base in (offset..offset + count).step_by(stride.max(1)) {
            if let Some(value) = scene_words.get(base + 1).copied() {
                *instance_meshes.entry(value).or_default() += 1;
            }
        }
    }
    eprintln!(
        "INOX_NATIVE_CORNELL_INSTANCE_MESH_DIAGNOSTICS histogram={:?}",
        instance_meshes
    );
    let mut mesh_materials = BTreeMap::<i32, usize>::new();
    if let Some((offset, count, stride)) = table(5) {
        for base in (offset..offset + count).step_by(stride.max(1)) {
            if let Some(value) = scene_words.get(base + 3).copied() {
                *mesh_materials.entry(value as i32).or_default() += 1;
            }
        }
    }
    eprintln!(
        "INOX_NATIVE_CORNELL_MESH_MATERIAL_DIAGNOSTICS histogram={:?}",
        mesh_materials
    );
    let mut emissive_ids = Vec::new();
    if let Some((offset, count, stride)) = table(8) {
        for id in 0..(count / stride.max(1)) {
            let base = offset + id * stride;
            let strength = scene_words
                .get(base + 27)
                .copied()
                .map(f32::from_bits)
                .unwrap_or(0.0);
            let color = [24usize, 25, 26].map(|index| {
                scene_words
                    .get(base + index)
                    .copied()
                    .map(f32::from_bits)
                    .unwrap_or(0.0)
            });
            if strength.is_finite() && strength > 0.0 && color.iter().any(|value| *value > 0.0) {
                emissive_ids.push(id as u32);
            }
        }
    }
    let emissive_pixels = material
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|record| record[0].is_finite() && emissive_ids.contains(&(record[0] as u32)))
        .count();

    let describe_accumulator = |name: &str, id| {
        let Some(records) = buffers
            .vector_with_id::<AccumulationRecord>(id)
            .read()
            .ok()
            .map(|data| data.buffer_id())
            .and_then(|buffer| render_context.read_buffer_as::<AccumulationRecord>(buffer))
        else {
            eprintln!("{name}=unavailable");
            return None;
        };
        let mut nonzero = 0usize;
        let mut sum = [0.0f64; 3];
        let mut max = [0.0f32; 3];
        for record in &records {
            if record.radiance_and_weight[..3]
                .iter()
                .any(|value| *value != 0.0)
            {
                nonzero += 1;
            }
            for channel in 0..3 {
                sum[channel] += record.radiance_and_weight[channel] as f64;
                max[channel] = max[channel].max(record.radiance_and_weight[channel]);
            }
        }
        let count = records.len().max(1) as f64;
        eprintln!(
            "{name}=pixels:{} nonzero:{} mean=({:.4},{:.4},{:.4}) max=({:.4},{:.4},{:.4})",
            records.len(),
            nonzero,
            sum[0] / count,
            sum[1] / count,
            sum[2] / count,
            max[0],
            max[1],
            max[2]
        );
        Some(records)
    };

    let direct_records = describe_accumulator(
        "INOX_NATIVE_CORNELL_DIRECT_DIAGNOSTICS",
        WAVEFRONT_DIRECT_ACCUMULATOR_ID,
    );
    let indirect_records = describe_accumulator(
        "INOX_NATIVE_CORNELL_INDIRECT_DIAGNOSTICS",
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    );
    let (render_width, render_height) = render_context.frame_dimensions().render_dimensions();
    let frame_token = buffers
        .constant_data
        .read()
        .ok()
        .map(|constants| (constants.frame_serial(), constants.history_epoch()));
    let direct_color_diagnostic = direct_records.as_ref().map(|records| {
        let pixels = accumulation_records_as_rgba(records, None);
        diagnose_cornell_image(render_width, render_height, &pixels)
    });
    let indirect_color_diagnostic = match (indirect_records.as_ref(), frame_token) {
        (Some(records), Some(frame_token)) => {
            let pixels = accumulation_records_as_rgba(records, Some(frame_token));
            Some(diagnose_cornell_image(render_width, render_height, &pixels))
        }
        _ => None,
    };
    let direct_color_summary = direct_color_diagnostic
        .as_ref()
        .map(CornellImageDiagnostic::summary)
        .unwrap_or_else(|| "unavailable".to_string());
    let indirect_color_summary = indirect_color_diagnostic
        .as_ref()
        .map(CornellImageDiagnostic::summary)
        .unwrap_or_else(|| "unavailable".to_string());
    eprintln!(
        "INOX_NATIVE_CORNELL_STAGE_COLOR_DIAGNOSTICS direct=[{}] indirect=[{}]",
        direct_color_summary, indirect_color_summary
    );

    let mut lights = String::new();
    if let Some((offset, count, stride)) = table(10) {
        let light_count = count / stride.max(1);
        for light_id in 0..light_count.min(4) {
            let base = offset + light_id * stride;
            let field = |index: usize| {
                scene_words
                    .get(base + index)
                    .copied()
                    .map(f32::from_bits)
                    .unwrap_or(0.0)
            };
            lights.push_str(&format!(
                " id{}=p({:.3},{:.3},{:.3}) intensity={:.3} c({:.3},{:.3},{:.3});",
                light_id,
                field(0),
                field(1),
                field(2),
                field(7),
                field(8),
                field(9),
                field(10)
            ));
        }
        eprintln!(
            "INOX_NATIVE_CORNELL_REPRESENTATIVE_LIGHTS count={}{}",
            light_count, lights
        );
    } else {
        eprintln!("INOX_NATIVE_CORNELL_REPRESENTATIVE_LIGHTS unavailable");
    }
    eprintln!(
        "INOX_NATIVE_CORNELL_MATERIAL_DIAGNOSTICS pixels={} histogram={:?} emissive_ids={:?} emissive_pixels={}",
        material_pixels, histogram, emissive_ids, emissive_pixels
    );
    let material_colors = histogram
        .iter()
        .map(|(material_id, pixel_count)| {
            match packed_material_base_color(&scene_words, *material_id) {
                Some([red, green, blue]) => format!(
                    "id{}:pixels={} base_color=({:.3},{:.3},{:.3})",
                    material_id, pixel_count, red, green, blue
                ),
                None => format!(
                    "id{}:pixels={} base_color=unavailable",
                    material_id, pixel_count
                ),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    eprintln!(
        "INOX_NATIVE_CORNELL_PACKED_MATERIAL_BASE_COLORS scene_words={} {}",
        scene_words.len(),
        material_colors
    );
    let history_records = buffers
        .vector_with_id::<AccumulationRecord>(WAVEFRONT_DENOISE_HISTORY_ID)
        .read()
        .ok()
        .map(|data| data.buffer_id())
        .and_then(|buffer| render_context.read_buffer_as::<AccumulationRecord>(buffer));
    let material_history_summary = match (frame_token, history_records) {
        (Some((_, history_epoch)), Some(history_records)) => {
            progressive_history_material_radiance_by_id(
                material.as_chunks::<4>().0,
                &history_records,
                history_epoch,
            )
            .map(|diagnostics| {
                if diagnostics.is_empty() {
                    return "no_current_material_pixels".to_string();
                }
                diagnostics
                    .into_iter()
                    .map(|(material_id, pixels, mean)| {
                        format!(
                            "id{}:pixels={} mean=({:.4},{:.4},{:.4})",
                            material_id, pixels, mean[0], mean[1], mean[2]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        }
        _ => None,
    }
    .unwrap_or_else(|| "unavailable".to_string());
    eprintln!(
        "INOX_NATIVE_CORNELL_MATERIAL_HISTORY_RADIANCE_DIAGNOSTICS frame_token={:?} {}",
        frame_token, material_history_summary
    );
    let indirect_transport_summary = match (indirect_records.as_ref(), frame_token) {
        (Some(records), Some((_, history_epoch))) => {
            indirect_transport_diagnostics_by_material_id(
                material.as_chunks::<4>().0,
                records,
                history_epoch,
            )
            .map(|(frame_serial, diagnostics)| {
                let values = diagnostics
                    .into_iter()
                    .map(|(material_id, pixels, radiance, estimators, sample_marker)| {
                        format!(
                            "id{}:pixels={} rgb=({:.4},{:.4},{:.4}) surface_hits={:.0} nee_luma={:.4} shade_records={:.0}",
                            material_id,
                            pixels,
                            radiance[0],
                            radiance[1],
                            radiance[2],
                            estimators[0],
                            estimators[1],
                            sample_marker.max(0.0),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("frame_serial={frame_serial} {values}")
            })
        }
        _ => None,
    }
    .unwrap_or_else(|| "unavailable".to_string());
    eprintln!(
        "INOX_NATIVE_CORNELL_INDIRECT_TRANSPORT_DIAGNOSTICS {}",
        indirect_transport_summary
    );
    let bounce_transport_summary = read_wavefront_bounce_diagnostics(render_context)
        .map(|records| {
            records
                .into_iter()
                .map(|record| {
                    let material = record
                        .material_id
                        .map(|id| format!("id{id}"))
                        .unwrap_or_else(|| "other".to_string());
                    format!(
                        "b{}:{} hits={} misses={} invalid={} terminal={} rejected={} continued={} dropped={} nee_samples={} nee_occluded={} nee_visible={} nee_added={} nee_max_luma={:.4}",
                        record.bounce,
                        material,
                        record.hits,
                        record.misses,
                        record.invalid_materials,
                        record.terminal,
                        record.rejected,
                        record.continued,
                        record.queue_dropped,
                        record.nee_samples,
                        record.nee_occluded,
                        record.nee_visible,
                        record.nee_contributions,
                        record.nee_max_clipped_luminance,
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_else(|| "unavailable".to_string());
    eprintln!(
        "INOX_NATIVE_CORNELL_BOUNCE_TRANSPORT_DIAGNOSTICS {}",
        bounce_transport_summary
    );
    let first_bounce_transfer_summary = match (indirect_records.as_ref(), frame_token) {
        (Some(records), Some((_, history_epoch))) => {
            first_bounce_material_transfer_diagnostics_by_id(
                material.as_chunks::<4>().0,
                records,
                history_epoch,
            )
            .map(|(frame_serial, transfers)| {
                let values = transfers
                    .into_iter()
                    .map(|transfer| {
                        format!(
                            "source{}->first_hit{}:pixels={} indirect_rgb=({:.4},{:.4},{:.4})",
                            transfer.source_material_id,
                            transfer.first_hit_material_id,
                            transfer.pixels,
                            transfer.mean_indirect_radiance[0],
                            transfer.mean_indirect_radiance[1],
                            transfer.mean_indirect_radiance[2],
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("frame_serial={frame_serial} {values}")
            })
        }
        _ => None,
    }
    .unwrap_or_else(|| "unavailable".to_string());
    eprintln!(
        "INOX_NATIVE_CORNELL_FIRST_BOUNCE_MATERIAL_TRANSFER_DIAGNOSTICS {}",
        first_bounce_transfer_summary
    );
    let ao = buffers.vector_with_id::<AoRecord>(WAVEFRONT_AO_ID);
    if let Some(buffer) = ao.read().ok().map(|data| data.buffer_id()) {
        if let Some(records) = render_context.read_buffer_as::<AoRecord>(buffer) {
            let finite = records
                .iter()
                .filter(|record| record.visibility.is_finite())
                .count();
            let mean = records.iter().map(|record| record.visibility).sum::<f32>()
                / records.len().max(1) as f32;
            eprintln!(
                "INOX_NATIVE_CORNELL_VISIBILITY_DIAGNOSTICS ao_pixels={} finite={} mean_ao={:.4}",
                records.len(),
                finite,
                mean
            );
        }
    }
    describe_accumulator(
        "INOX_NATIVE_CORNELL_DIRECT_DIAGNOSTICS",
        WAVEFRONT_DIRECT_ACCUMULATOR_ID,
    );
    describe_accumulator(
        "INOX_NATIVE_CORNELL_INDIRECT_DIAGNOSTICS",
        WAVEFRONT_INDIRECT_ACCUMULATOR_ID,
    );
    if let Ok(headers) = read_wavefront_queue_diagnostics(render_context) {
        let counts = headers
            .into_iter()
            .map(|diagnostic| format!("{}={}", diagnostic.name, diagnostic.header.count))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!("INOX_NATIVE_CORNELL_QUEUE_COUNTS {counts}");
    }
    if let Ok(headers) = read_wavefront_queue_diagnostics(render_context) {
        let counts = headers
            .into_iter()
            .map(|diagnostic| format!("{}={}", diagnostic.name, diagnostic.header.count))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!("INOX_NATIVE_CORNELL_QUEUE_COUNTS {counts}");
    }
    eprintln!(
        "INOX_NATIVE_CORNELL_GBUFFER_DIAGNOSTICS world_words={} material_words={}",
        world.len(),
        material.len()
    );
}

#[cfg(not(target_arch = "wasm32"))]
pub fn report_cornell_sample_progress(render_context: &RenderContext) -> bool {
    let buffers = render_context.global_buffers();
    let constants = buffers.constant_data.read().unwrap();
    let target_spp = constants.target_spp();
    let history_epoch = constants.history_epoch();
    let frame_serial = constants.frame_serial();
    let requested_rays = constants.max_rays_per_frame();
    drop(constants);

    let history = buffers.vector_with_id::<AccumulationRecord>(WAVEFRONT_DENOISE_HISTORY_ID);
    let records = history
        .read()
        .ok()
        .map(|data| data.buffer_id())
        .and_then(|buffer| render_context.read_buffer_as::<AccumulationRecord>(buffer));
    let Some(records) = records else {
        eprintln!(
            "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS unavailable frame_serial={} target_spp={}",
            frame_serial, target_spp
        );
        return false;
    };

    let material = buffers.vector::<RadiancePackedData>();
    let material = material
        .read()
        .ok()
        .map(|data| data.buffer_id())
        .and_then(|buffer| render_context.read_buffer_as::<f32>(buffer));
    let Some(material) = material else {
        eprintln!(
            "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS material_buffer=unavailable frame_serial={} target_spp={}",
            frame_serial, target_spp
        );
        return false;
    };

    let (width, height) = render_context.frame_dimensions().render_dimensions();
    let Some(output_pixels) = (width as usize).checked_mul(height as usize) else {
        eprintln!(
            "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS invalid_dimensions width={} height={}",
            width, height
        );
        return false;
    };
    let Some(expected_material_words) = output_pixels.checked_mul(4) else {
        eprintln!(
            "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS invalid_dimensions width={} height={}",
            width, height
        );
        return false;
    };
    if records.len() != output_pixels || material.len() != expected_material_words {
        eprintln!(
            "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS invalid_buffer_lengths frame_serial={} history_pixels={} material_words={} output_pixels={} expected_material_words={}",
            frame_serial,
            records.len(),
            material.len(),
            output_pixels,
            expected_material_words
        );
        return false;
    }

    let active_surface_mask = material
        .as_chunks::<4>()
        .0
        .iter()
        .map(|record| record[1].is_finite() && record[1] == 1.0)
        .collect::<Vec<_>>();
    let progress =
        progressive_sample_progress(&records, &active_surface_mask, history_epoch, target_spp);
    let surface_coverage = if progress.output_pixels == 0 {
        0.0
    } else {
        progress.active_surface_pixels as f32 / progress.output_pixels as f32
    };
    let target_fraction = if progress.active_surface_pixels == 0 {
        0.0
    } else {
        progress.target_spp_pixels as f32 / progress.active_surface_pixels as f32
    };
    eprintln!(
        "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS frame_serial={} target_spp={} active_surface_pixels={} output_pixels={} surface_coverage={:.3} min_spp={} max_spp={} mean_spp={:.2} target_pixels={} target_fraction={:.3}",
        frame_serial,
        target_spp,
        progress.active_surface_pixels,
        progress.output_pixels,
        surface_coverage,
        progress.min_spp,
        progress.max_spp,
        progress.mean_spp,
        progress.target_spp_pixels,
        target_fraction
    );
    let unprogressed_pixels = progress
        .active_surface_pixels
        .saturating_sub(progress.target_spp_pixels);
    static PRIMARY_UNDER_TARGET_DIAGNOSTICS_EMITTED: OnceLock<()> = OnceLock::new();
    if (1..=4096).contains(&unprogressed_pixels)
        && PRIMARY_UNDER_TARGET_DIAGNOSTICS_EMITTED.set(()).is_ok()
    {
        let indirect =
            buffers.vector_with_id::<AccumulationRecord>(WAVEFRONT_INDIRECT_ACCUMULATOR_ID);
        let indirect = indirect
            .read()
            .ok()
            .map(|data| data.buffer_id())
            .and_then(|buffer| render_context.read_buffer_as::<AccumulationRecord>(buffer));
        let queue_capacity = buffers
            .vector_with_id::<crate::RayQueueRecord>(crate::WAVEFRONT_PRIMARY_QUEUE_ID)
            .read()
            .map(|queue| queue.len())
            .unwrap_or(0);
        let budget = effective_primary_ray_budget(
            requested_rays,
            queue_capacity_u32(queue_capacity),
            u32::try_from(output_pixels).unwrap_or(u32::MAX),
        );
        let summary = indirect
            .as_deref()
            .map(|indirect_records| {
                cornell_primary_under_target_diagnostic_summary(
                    &records,
                    &active_surface_mask,
                    indirect_records,
                    history_epoch,
                    frame_serial,
                    target_spp,
                    width,
                    budget,
                )
            })
            .unwrap_or_else(|| "indirect_accumulator=unavailable".to_string());
        eprintln!(
            "INOX_NATIVE_CORNELL_PRIMARY_UNDER_TARGET frame_serial={} target_spp={} scheduled_budget={} {}",
            frame_serial, target_spp, budget, summary,
        );
    }

    let target_reached = progress.target_reached();
    if target_reached {
        let history_pixels = progressive_history_as_rgba(&records, history_epoch);
        let history_diagnostic = diagnose_cornell_image(width, height, &history_pixels);
        eprintln!(
            "INOX_NATIVE_CORNELL_PROGRESSIVE_HISTORY_COLOR_DIAGNOSTICS {}",
            history_diagnostic.summary()
        );
    }
    target_reached
}

/// Run the bounded native image smoke against the completed Finalize target only.
#[cfg(not(target_arch = "wasm32"))]
pub fn report_cornell_image_diagnostics(render_context: &RenderContext) -> bool {
    let Some(target) = render_context.completed_frame_target() else {
        eprintln!("INOX_NATIVE_CORNELL_IMAGE_READBACK_SKIPPED unpublished");
        return false;
    };
    report_cornell_algorithm_diagnostics(render_context);
    let Some((width, height, pixels)) = render_context.read_render_target_rgba32f(target) else {
        eprintln!("INOX_NATIVE_CORNELL_IMAGE_READBACK_FAILED target={target}");
        return false;
    };
    let presentation_rect = render_context.frame_dimensions().presentation_rect;
    match cornell_final_target_pixel_diagnostic(width, height, &pixels, presentation_rect) {
        Some(pixel_diagnostic) => eprintln!(
            "INOX_NATIVE_CORNELL_FINAL_TARGET_PIXEL_DIAGNOSTICS {}",
            pixel_diagnostic.summary(),
        ),
        None => eprintln!("INOX_NATIVE_CORNELL_FINAL_TARGET_PIXEL_DIAGNOSTICS unavailable"),
    }
    let buffers = render_context.global_buffers();
    let world_id = buffers
        .vector::<RayPackedData>()
        .read()
        .ok()
        .map(|data| data.buffer_id());
    let material_id = buffers
        .vector::<RadiancePackedData>()
        .read()
        .ok()
        .map(|data| data.buffer_id());
    let scene_id = buffers
        .vector_with_id::<u32>(WAVEFRONT_SCENE_ID)
        .read()
        .ok()
        .map(|data| data.buffer_id());
    let (render_width, render_height) = render_context.frame_dimensions().render_dimensions();
    let Some(world) = world_id.and_then(|id| render_context.read_buffer_as::<f32>(id)) else {
        eprintln!("INOX_NATIVE_CORNELL_SURFACE_MASKS_FAILED world_buffer=unavailable");
        return false;
    };
    let Some(material) = material_id.and_then(|id| render_context.read_buffer_as::<f32>(id)) else {
        eprintln!("INOX_NATIVE_CORNELL_SURFACE_MASKS_FAILED material_buffer=unavailable");
        return false;
    };
    let Some(scene_words) = scene_id.and_then(|id| render_context.read_buffer_as::<u32>(id)) else {
        eprintln!("INOX_NATIVE_CORNELL_SURFACE_MASKS_FAILED packed_scene=unavailable");
        return false;
    };
    let (world_records, world_remainder) = world.as_chunks::<4>();
    let (material_records, material_remainder) = material.as_chunks::<4>();
    let expected_source_pixels = (render_width as usize).checked_mul(render_height as usize);
    if !world_remainder.is_empty()
        || !material_remainder.is_empty()
        || expected_source_pixels != Some(world_records.len())
        || world_records.len() != material_records.len()
    {
        eprintln!(
            "INOX_NATIVE_CORNELL_SURFACE_MASKS_FAILED world_records={} material_records={} render_source={}x{}",
            world_records.len(),
            material_records.len(),
            render_width,
            render_height,
        );
        return false;
    }
    let Some(packed_materials) = packed_material_mask_table(&scene_words) else {
        eprintln!("INOX_NATIVE_CORNELL_SURFACE_MASKS_FAILED packed_material_table=unavailable");
        return false;
    };
    let Some(surface_masks) =
        cornell_surface_masks(world_records, material_records, &packed_materials)
    else {
        eprintln!(
            "INOX_NATIVE_CORNELL_SURFACE_MASKS_FAILED active={} materials={}",
            world_records.len(),
            packed_materials.len(),
        );
        return false;
    };
    let diagnostic = diagnose_cornell_image_with_masks(
        width,
        height,
        &pixels,
        presentation_rect,
        &surface_masks,
    );
    eprintln!(
        "INOX_NATIVE_CORNELL_FINAL_COLOR_DIAGNOSTICS {}",
        diagnostic.summary(),
    );
    if diagnostic.passed() {
        eprintln!(
            "INOX_NATIVE_CORNELL_IMAGE_PASS target={} {}",
            target,
            diagnostic.summary()
        );
        return true;
    }
    eprintln!(
        "INOX_NATIVE_CORNELL_IMAGE_FAILED target={} {}",
        target,
        diagnostic.summary()
    );
    false
}

/// Queue readback is unavailable on pinned WebGPU/WASM; keep this path silent.
#[cfg(target_arch = "wasm32")]
pub fn report_wavefront_queue_diagnostics(_render_context: &RenderContext) {
    // WebGPU/WASM has no synchronous poll/readback path. Do not publish a
    // queue-header success marker until asynchronous GPU validation exists.
}

/// Aggregate queue budget for portable/constrained adapters with roughly 512
/// MiB available. This includes primary plus two ping-pong ray queues, the
/// shared hit queue, and the four-layer transparency queue. `GPUVector` keeps
/// a CPU `Vec` mirror for every GPU queue, so the aggregate estimate includes
/// both copies.
pub const WAVEFRONT_QUEUE_MEMORY_BUDGET_BYTES: usize = 512 * 1024 * 1024;
/// Discrete native adapters get a bounded 2 GiB aggregate fallback budget,
/// enough to cover the fixed 1920x1080 render-source queues. Explicit negotiated
/// adapter byte limits still win, so constrained native adapters remain
/// bounded; this is not a physical-VRAM guarantee.
pub const WAVEFRONT_NATIVE_QUEUE_MEMORY_BUDGET_BYTES: usize = 2 * 1024 * 1024 * 1024;
/// Keep the larger discrete-native queue policy through 2,304,000 render-source
/// pixels. The fixed 1920x1080 viewer source is below this threshold; larger
/// render domains use the conservative aggregate fallback.
pub const WAVEFRONT_NATIVE_FULL_QUEUE_PIXEL_LIMIT: u64 = 1_920 * 1_200;
pub const WAVEFRONT_QUEUE_GPU_BYTES_PER_CAPACITY_ENTRY: usize = (WAVEFRONT_BOUNCE_QUEUE_COUNT + 1)
    * std::mem::size_of::<RayQueueRecord>()
    + std::mem::size_of::<HitRecord>()
    + 4 * std::mem::size_of::<TransparentHitRecord>();
pub const WAVEFRONT_QUEUE_HOST_BYTES_PER_CAPACITY_ENTRY: usize =
    WAVEFRONT_QUEUE_GPU_BYTES_PER_CAPACITY_ENTRY;
pub const WAVEFRONT_QUEUE_BYTES_PER_CAPACITY_ENTRY: usize =
    WAVEFRONT_QUEUE_GPU_BYTES_PER_CAPACITY_ENTRY + WAVEFRONT_QUEUE_HOST_BYTES_PER_CAPACITY_ENTRY;
pub const WAVEFRONT_QUEUE_FALLBACK_CAPACITY: usize =
    WAVEFRONT_QUEUE_MEMORY_BUDGET_BYTES / WAVEFRONT_QUEUE_BYTES_PER_CAPACITY_ENTRY;
#[cfg(not(target_arch = "wasm32"))]
pub const WAVEFRONT_NATIVE_QUEUE_FALLBACK_CAPACITY: usize =
    WAVEFRONT_NATIVE_QUEUE_MEMORY_BUDGET_BYTES / WAVEFRONT_QUEUE_BYTES_PER_CAPACITY_ENTRY;
/// Hard ceiling used by error recovery. Keep it at least as high as the
/// discrete-native fallback so a calculation failure cannot silently lower
/// that negotiated policy; portable/WASM callers remain capped by their
/// 512 MiB fallback limits.
pub const MAX_WAVEFRONT_QUEUE_CAPACITY: usize =
    WAVEFRONT_NATIVE_QUEUE_MEMORY_BUDGET_BYTES / WAVEFRONT_QUEUE_BYTES_PER_CAPACITY_ENTRY;

pub fn wavefront_queue_memory_bytes(capacity: usize) -> usize {
    capacity.saturating_mul(WAVEFRONT_QUEUE_BYTES_PER_CAPACITY_ENTRY)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapacityError {
    ArithmeticOverflow,
    ZeroRecordSize,
    ZeroFallbackCapacity,
}

impl std::fmt::Display for CapacityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ArithmeticOverflow => write!(f, "queue capacity arithmetic overflowed"),
            Self::ZeroRecordSize => write!(f, "queue record size must be non-zero"),
            Self::ZeroFallbackCapacity => write!(f, "queue fallback capacity must be non-zero"),
        }
    }
}

impl std::error::Error for CapacityError {}

/// Calculate a queue's requested and allocatable entry count using checked
/// arithmetic. Adapter byte limits are negotiated at device creation; a zero
/// limit means unavailable and uses the finite portable fallback.
pub fn queue_capacity_for_resolution(
    width: u32,
    height: u32,
    record_size: u32,
    multiplier: u32,
    limits: inox_render::QueueCapacityLimits,
) -> Result<u32, CapacityError> {
    if limits.fallback_capacity == 0 {
        return Err(CapacityError::ZeroFallbackCapacity);
    }
    if width == 0 || height == 0 || multiplier == 0 {
        return Ok(0);
    }
    if record_size == 0 {
        return Err(CapacityError::ZeroRecordSize);
    }
    let requested = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(u64::from(multiplier)))
        .ok_or(CapacityError::ArithmeticOverflow)?;
    let fallback = u64::from(limits.fallback_capacity);
    let storage_entries = if limits.max_storage_buffer_binding_size == 0 {
        fallback
    } else {
        limits.max_storage_buffer_binding_size / u64::from(record_size)
    };
    let buffer_entries = if limits.max_buffer_size == 0 {
        fallback
    } else {
        limits.max_buffer_size / u64::from(record_size)
    };
    let actual = requested
        .min(fallback)
        .min(storage_entries)
        .min(buffer_entries)
        .min(u64::from(u32::MAX));
    Ok(actual as u32)
}

pub fn queue_requested_capacity(
    width: u32,
    height: u32,
    multiplier: u32,
) -> Result<u32, CapacityError> {
    u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(u64::from(multiplier)))
        .ok_or(CapacityError::ArithmeticOverflow)
        .map(|value| value.min(u64::from(u32::MAX)) as u32)
}

pub fn portable_queue_capacity_limits() -> inox_render::QueueCapacityLimits {
    inox_render::QueueCapacityLimits {
        fallback_capacity: WAVEFRONT_QUEUE_FALLBACK_CAPACITY as u32,
        ..Default::default()
    }
}

pub fn queue_fallback_capacity_for_adapter(discrete_adapter: bool) -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    if discrete_adapter {
        return WAVEFRONT_NATIVE_QUEUE_FALLBACK_CAPACITY;
    }
    let _ = discrete_adapter;
    WAVEFRONT_QUEUE_FALLBACK_CAPACITY
}

pub fn negotiated_queue_capacity_limits(
    render_context: &RenderContext,
) -> inox_render::QueueCapacityLimits {
    let mut limits = inox_render::QueueCapacityLimits::from(render_context.capabilities());
    limits.fallback_capacity = queue_capacity_u32(queue_fallback_capacity_for_adapter(
        render_context.capabilities().discrete_adapter,
    ));
    limits
}

/// Reduce the retained queue budget for render-source extents larger than the
/// validated threshold. Queue overflow is preferable to a fatal device allocation
/// failure and remains visible in the queue headers.
pub fn queue_capacity_limits_for_extent(
    mut limits: inox_render::QueueCapacityLimits,
    width: u32,
    height: u32,
) -> inox_render::QueueCapacityLimits {
    #[cfg(not(target_arch = "wasm32"))]
    if limits.fallback_capacity == queue_capacity_u32(WAVEFRONT_NATIVE_QUEUE_FALLBACK_CAPACITY)
        && u64::from(width).saturating_mul(u64::from(height))
            > WAVEFRONT_NATIVE_FULL_QUEUE_PIXEL_LIMIT
    {
        limits.fallback_capacity = queue_capacity_u32(WAVEFRONT_QUEUE_FALLBACK_CAPACITY);
    }
    limits
}

pub fn queue_capacity_u32(capacity: usize) -> u32 {
    u32::try_from(capacity).unwrap_or(u32::MAX)
}

pub fn dispatch_workgroups_for(item_count: u32, workgroup_size: u32) -> u32 {
    if item_count == 0 || workgroup_size == 0 {
        0
    } else {
        item_count.div_ceil(workgroup_size)
    }
}

/// Bound primary path submissions by the user request, queue capacity, and source pixels.
pub fn effective_primary_ray_budget(requested: u32, capacity: u32, pixel_count: u32) -> u32 {
    requested.min(capacity).min(pixel_count)
}

/// Select a deterministic, rotating disjoint chunk of source pixels per frame.
pub fn primary_pixel_is_scheduled(
    pixel_index: u32,
    frame_serial: u32,
    pixel_count: u32,
    budget: u32,
) -> bool {
    if pixel_count == 0 || budget == 0 || pixel_index >= pixel_count {
        return false;
    }
    let budget = budget.min(pixel_count);
    let chunk_count = pixel_count.div_ceil(budget);
    let start = (frame_serial.saturating_sub(1) % chunk_count) * budget;
    let chunk_size = budget.min(pixel_count - start);
    pixel_index >= start && pixel_index < start + chunk_size
}

pub fn primary_pixel_sample_is_pending(sample_count: u32, target_spp: u32) -> bool {
    target_spp != 0 && sample_count < target_spp
}

/// Clamp transport controls to the bounded queue graph supported by the renderer.
pub fn bounded_path_depth(max_depth: u32) -> u32 {
    max_depth.min(8)
}

/// Return the unbiased survival probability used by the shader roulette step.
pub fn roulette_survival_probability(throughput: [f32; 3]) -> f32 {
    let maximum = throughput
        .into_iter()
        .map(|value| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                0.0
            }
        })
        .fold(0.0, f32::max);
    maximum.clamp(0.05, 0.99)
}

pub fn reflect_direction(incoming: [f32; 3], normal: [f32; 3]) -> [f32; 3] {
    let dot = incoming[0] * normal[0] + incoming[1] * normal[1] + incoming[2] * normal[2];
    [
        incoming[0] - 2.0 * dot * normal[0],
        incoming[1] - 2.0 * dot * normal[1],
        incoming[2] - 2.0 * dot * normal[2],
    ]
}

/// Return eta_i / eta_t for a ray crossing an air/material boundary.
///
/// `front_face` is true when the ray enters the material. The shader uses the
/// same convention after orienting the shading normal against the incident
/// direction.
pub fn ior_ratio(front_face: bool, material_ior: f32) -> f32 {
    let ior = if material_ior.is_finite() {
        material_ior.clamp(1.001, 3.0)
    } else {
        1.5
    };
    if front_face {
        1.0 / ior
    } else {
        ior
    }
}

/// Compute refraction, returning None for total internal reflection.
pub fn refract_direction(incoming: [f32; 3], normal: [f32; 3], eta: f32) -> Option<[f32; 3]> {
    let eta = if eta.is_finite() {
        eta.max(f32::EPSILON)
    } else {
        1.0
    };
    let cosine = -(incoming[0] * normal[0] + incoming[1] * normal[1] + incoming[2] * normal[2]);
    let k = 1.0 - eta * eta * (1.0 - cosine * cosine);
    if k <= 0.0 {
        return None;
    }
    Some([
        eta * incoming[0] + (eta * cosine - k.sqrt()) * normal[0],
        eta * incoming[1] + (eta * cosine - k.sqrt()) * normal[1],
        eta * incoming[2] + (eta * cosine - k.sqrt()) * normal[2],
    ])
}

/// CPU-side mirror of the GPU append queue used for sizing and deterministic
/// tests. The GPU implementation uses the same header semantics.
pub struct RayQueue<T> {
    records: Vec<T>,
    header: QueueHeader,
}

impl<T> RayQueue<T> {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            records: Vec::with_capacity(capacity),
            header: QueueHeader {
                version: WAVEFRONT_QUEUE_VERSION,
                count: 0,
                capacity: capacity.min(u32::MAX as usize) as u32,
                overflowed: 0,
                requested_capacity: capacity.min(u32::MAX as usize) as u32,
                dropped_records: 0,
            },
        }
    }

    pub fn append(&mut self, record: T) -> bool {
        if self.records.len() >= self.records.capacity() {
            self.header.overflowed = 1;
            self.header.dropped_records = self.header.dropped_records.saturating_add(1);
            return false;
        }
        self.records.push(record);
        self.header.count = self.records.len() as u32;
        true
    }

    pub fn reset(&mut self) {
        self.records.clear();
        self.header.count = 0;
        self.header.overflowed = 0;
        self.header.dropped_records = 0;
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn is_overflowed(&self) -> bool {
        self.header.overflowed != 0
    }

    pub fn header(&self) -> QueueHeader {
        self.header
    }

    pub fn records(&self) -> &[T] {
        &self.records
    }
}

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct RadiancePackedData(pub f32);

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct ThroughputPackedData(pub f32);

#[repr(C)]
#[derive(Default, PartialEq, Clone, Copy, Debug)]
pub struct DebugPackedData(pub f32);
