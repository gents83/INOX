#import "common.inc"
#import "packed_scene.inc"
#import "utils.inc"
#import "wavefront_records.inc"
#import "wavefront_bsdf.inc"

struct Accumulator {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    history_length: u32,
    flags: u32,
};

@group(0) @binding(0)
var<uniform> constant_data: ConstantData;

@group(1) @binding(0)
var<storage, read> gbuffer_world: array<f32>;
@group(1) @binding(1)
var<storage, read> gbuffer_material: array<f32>;
@group(1) @binding(2)
var<storage, read> gbuffer_auxiliary: array<f32>;
@group(1) @binding(3)
var<storage, read_write> ray_queue_header: array<WavefrontQueueHeader>;
@group(1) @binding(4)
var<storage, read_write> ray_queue: array<WavefrontRay>;
@group(1) @binding(5)
var<storage, read> scene_data: array<u32>;
@group(1) @binding(6)
var<storage, read> history_accumulator: array<Accumulator>;
@group(1) @binding(7)
var<storage, read_write> indirect_accumulator: array<Accumulator>;

fn finite_scalar(value: f32) -> bool {
    return value == value && abs(value) < 65504.0;
}

fn finite_vector(value: vec3<f32>) -> bool {
    return all(value == value) && all(abs(value) < vec3<f32>(65504.0));
}

fn mark_primary_zero_sample(pixel_index: u32) {
    indirect_accumulator[pixel_index] = Accumulator(
        vec4<f32>(0.0, 0.0, 0.0, 1.0),
        vec2<f32>(0.0),
        constant_data.frame_serial,
        constant_data.history_epoch,
    );
}

fn primary_material_record_valid(material_id: u32) -> bool {
    let storage_words = arrayLength(&scene_data);
    if (storage_words < PACKED_SCENE_HEADER_WORDS
        || scene_data[0u] != PACKED_BUFFER_MAGIC
        || scene_data[1u] != PACKED_BUFFER_VERSION
        || scene_data[2u] != storage_words) {
        return false;
    }
    let material_header = 4u + 8u * 4u;
    let material_words = scene_data[material_header + 1u];
    if (scene_data[material_header + 2u] != 48u || material_words % 48u != 0u) {
        return false;
    }
    return scene_index_valid(8u, material_id, 48u);
}

fn append_primary_ray(ray: WavefrontRay) -> bool {
    let slot = atomicAdd(&ray_queue_header[0].count, 1u);
    if (slot < ray_queue_header[0].capacity) {
        ray_queue[slot] = ray;
        return true;
    }
    atomicStore(&ray_queue_header[0].overflowed, 1u);
    atomicAdd(&ray_queue_header[0].dropped_records, 1u);
    return false;
}

fn primary_pixel_is_scheduled(pixel_index: u32, pixel_count: u32, budget: u32) -> bool {
    if (pixel_count == 0u || budget == 0u || pixel_index >= pixel_count) { return false; }
    let chunk_count = pixel_count / budget + select(0u, 1u, pixel_count % budget != 0u);
    let rotation = select(constant_data.frame_serial - 1u, 0u, constant_data.frame_serial == 0u)
        % chunk_count;
    let start = rotation * budget;
    let chunk_size = min(budget, pixel_count - start);
    return pixel_index >= start && pixel_index < start + chunk_size;
}

const WORKGROUP_SIZE: u32 = 8u;
const PRIMARY_DIAGNOSTIC_INVALID_GBUFFER_RANGE: u32 = 1u;
const PRIMARY_DIAGNOSTIC_INVALID_NORMAL: u32 = 3u;
const PRIMARY_DIAGNOSTIC_INVALID_MATERIAL: u32 = 4u;
const PRIMARY_DIAGNOSTIC_INVALID_POSITION: u32 = 5u;
const PRIMARY_DIAGNOSTIC_INVALID_CAMERA: u32 = 6u;
const PRIMARY_DIAGNOSTIC_INVALID_VIEW: u32 = 7u;
const PRIMARY_DIAGNOSTIC_INVALID_SCENE_MATERIAL: u32 = 8u;
const PRIMARY_DIAGNOSTIC_QUEUE_OVERFLOW: u32 = 9u;

fn record_primary_unprogressed(pixel_index: u32, reason: u32) {
    if ((constant_data.flags & CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS) == 0u
        || pixel_index >= arrayLength(&indirect_accumulator)) {
        return;
    }
    indirect_accumulator[pixel_index] = Accumulator(
        vec4<f32>(0.0),
        vec2<f32>(f32(reason), 0.0),
        constant_data.frame_serial,
        constant_data.history_epoch,
    );
}

fn decode_normal(data_index: u32) -> vec3<f32> {
    return octahedral_unmapping(unpack2x16float(bitcast<u32>(gbuffer_world[data_index + 3u])));
}

@compute
@workgroup_size(WORKGROUP_SIZE, WORKGROUP_SIZE, 1)
fn main(@builtin(global_invocation_id) global_invocation_id: vec3<u32>) {
    let dimensions = vec2<u32>(u32(constant_data.render_width), u32(constant_data.render_height));
    let pixel = global_invocation_id.xy;
    if (pixel.x >= dimensions.x || pixel.y >= dimensions.y) {
        return;
    }

    let pixel_index = pixel.y * dimensions.x + pixel.x;
    let pixel_count = dimensions.x * dimensions.y;
    let effective_budget = min(
        min(constant_data.max_rays_per_frame, ray_queue_header[0].capacity),
        pixel_count,
    );
    if (!primary_pixel_is_scheduled(pixel_index, pixel_count, effective_budget)
        || pixel_index >= arrayLength(&history_accumulator)
        || pixel_index >= arrayLength(&indirect_accumulator)) {
        return;
    }
    let history = history_accumulator[pixel_index];
    let sample_count = select(0u, history.history_length, history.flags == constant_data.history_epoch);
    let target_spp = target_spp_from_settings(constant_data.sampling_settings);
    if (sample_count >= target_spp) { return; }

    let data_index = pixel_index * SIZE_OF_DATA_BUFFER_ELEMENT;
    let world_length = arrayLength(&gbuffer_world);
    let material_length = arrayLength(&gbuffer_material);
    if (data_index > world_length || world_length - data_index < SIZE_OF_DATA_BUFFER_ELEMENT
        || data_index > material_length || material_length - data_index < SIZE_OF_DATA_BUFFER_ELEMENT) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_GBUFFER_RANGE);
        return;
    }
    let surface_marker = gbuffer_material[data_index + 1u];
    if (!finite_scalar(surface_marker) || surface_marker != 1.0) {
        return;
    }
    let normal = decode_normal(data_index);
    if (!finite_vector(normal) || length(normal) < MATH_EPSILON) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_NORMAL);
        return;
    }

    let material_value = gbuffer_material[data_index];
    if (!finite_scalar(material_value) || material_value < 0.0
        || material_value >= f32(MAX_NUM_MATERIALS) || floor(material_value) != material_value) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_MATERIAL);
        return;
    }
    let material_id = u32(material_value);
    if (!primary_material_record_valid(material_id)) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_SCENE_MATERIAL);
        return;
    }
    let material = wavefront_bsdf_load_material(material_id);
    let position = vec3<f32>(
        gbuffer_world[data_index],
        gbuffer_world[data_index + 1u],
        gbuffer_world[data_index + 2u]
    );
    if (!finite_vector(position)) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_POSITION);
        return;
    }
    let camera_position = constant_data.inv_view[3].xyz;
    if (!finite_vector(camera_position)) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_CAMERA);
        return;
    }
    let view = wavefront_bsdf_safe_normalize(camera_position - position, normal);
    if (!finite_vector(view)) {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_INVALID_VIEW);
        return;
    }
    let face_normal = wavefront_bsdf_oriented_normal(normal, view);
    let seed = wavefront_bsdf_hash_u32(pixel_index ^ constant_data.frame_index ^ sample_count * 31u);
    let selector = wavefront_bsdf_random01(seed);
    let sample = vec2<f32>(
        wavefront_bsdf_random01(seed ^ 0xa511e9b3u),
        wavefront_bsdf_random01(seed ^ 0x9e3779b9u),
    );
    let bsdf_sample = wavefront_bsdf_sample(material, normal, view, selector, sample);
    if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_INVALID) {
        mark_primary_zero_sample(pixel_index);
        return;
    }
    if (!finite_scalar(bsdf_sample.p_lobe) || bsdf_sample.p_lobe <= MATH_EPSILON
        || !finite_scalar(bsdf_sample.p_direction) || bsdf_sample.p_direction <= MATH_EPSILON
        || !finite_vector(bsdf_sample.direction)) {
        mark_primary_zero_sample(pixel_index);
        return;
    }

    let probabilities = wavefront_bsdf_lobe_probabilities(material, normal, view);
    let tir = wavefront_bsdf_is_tir(material, normal, view);
    var throughput: vec3<f32>;
    if (tir && probabilities.x <= MATH_EPSILON) {
        throughput = vec3<f32>(1.0);
    } else if (bsdf_sample.is_delta) {
        throughput = wavefront_bsdf_delta_value(
            material, normal, view, bsdf_sample.lobe, bsdf_sample.p_lobe,
        );
    } else {
        let value = wavefront_bsdf_evaluate_lobe(
            material, normal, view, bsdf_sample.direction, bsdf_sample.lobe,
        );
        let cosine = abs(dot(face_normal, bsdf_sample.direction));
        throughput = value * cosine / (bsdf_sample.p_lobe * bsdf_sample.p_direction);
    }
    if (!finite_vector(throughput)) {
        mark_primary_zero_sample(pixel_index);
        return;
    }
    throughput = clamp(throughput, vec3<f32>(0.0), vec3<f32>(65504.0));
    if (length(throughput) <= MATH_EPSILON) {
        mark_primary_zero_sample(pixel_index);
        return;
    }

    let origin = position + face_normal * select(-HIT_EPSILON, HIT_EPSILON, dot(face_normal, bsdf_sample.direction) >= 0.0);
    if (!finite_vector(origin)) {
        mark_primary_zero_sample(pixel_index);
        return;
    }
    let ray = WavefrontRay(
        vec4<f32>(origin, HIT_EPSILON),
        vec4<f32>(bsdf_sample.direction, MAX_TRACING_DISTANCE),
        vec4<f32>(throughput, 1.0),
        pixel_index,
        1u,
        RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
        sample_count
    );
    if (append_primary_ray(ray)) {
        indirect_accumulator[pixel_index] = Accumulator(
            vec4<f32>(0.0, 0.0, 0.0, 1.0),
            vec2<f32>(0.0),
            constant_data.frame_serial,
            constant_data.history_epoch,
        );
    } else {
        record_primary_unprogressed(pixel_index, PRIMARY_DIAGNOSTIC_QUEUE_OVERFLOW);
    }
}
