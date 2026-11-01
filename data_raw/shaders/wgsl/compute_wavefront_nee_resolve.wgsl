#import "common.inc"
#import "packed_scene.inc"
#import "utils.inc"
#import "matrix_utils.inc"
#import "geom_utils.inc"
#import "wavefront_records.inc"
#import "wavefront_lighting.inc"
#import "wavefront_bsdf.inc"

struct Accumulator {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    history_length: u32,
    flags: u32,
};
struct BvhNode {
    min: vec3<f32>,
    miss: i32,
    max: vec3<f32>,
    reference: i32,
};

@group(0) @binding(0) var<uniform> constant_data: ConstantData;
@group(0) @binding(1) var<storage, read> scene_data: array<u32>;
@group(1) @binding(0) var<storage, read> source_ray_queue: array<WavefrontRay>;
@group(1) @binding(1) var<storage, read> source_hit_header: array<WavefrontQueueHeader>;
@group(1) @binding(2) var<storage, read> source_hit_queue: array<WavefrontHit>;
@group(1) @binding(3) var<storage, read_write> secondary_nee_records: array<WavefrontSecondaryNee>;
@group(1) @binding(4) var<storage, read_write> indirect_accumulator: array<Accumulator>;
@group(2) @binding(0) var<storage, read_write> wavefront_bounce_diagnostics: array<atomic<u32>>;

#import "wavefront_bounce_diagnostics.inc"

fn finite_scalar(value: f32) -> bool {
    return value == value && abs(value) < 65504.0;
}
fn finite_vector(value: vec3<f32>) -> bool {
    return all(value == value) && all(abs(value) < vec3<f32>(65504.0));
}
fn sanitize_vector(value: vec3<f32>) -> vec3<f32> {
    return select(vec3<f32>(0.0), clamp(value, vec3<f32>(0.0), vec3<f32>(65504.0)), finite_vector(value));
}
fn safe_normalize(value: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(value, value);
    return select(fallback, value * inverseSqrt(max(length_squared, MATH_EPSILON)),
        finite_scalar(length_squared) && length_squared > MATH_EPSILON);
}
fn hash_u32(value: u32) -> u32 {
    var x = value;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}

#import "wavefront_accumulation.inc"

fn synthetic_light_source_instance(light_id: u32) -> u32 {
    if (!scene_index_valid(10u, light_id, 16u)) { return 0xffffffffu; }
    let light_base = table_offset(10u) + light_id * 16u;
    if (scene_data[light_base + 15u] != GPULIGHT_SYNTHETIC_EMISSIVE_MARKER) { return 0xffffffffu; }
    return scene_data[light_base + 14u];
}

fn load_bvh(index: u32) -> BvhNode {
    if (!scene_index_valid(7u, index, 8u)) {
        return BvhNode(vec3<f32>(0.0), -1, vec3<f32>(0.0), -1);
    }
    let base = table_offset(7u) + index * 8u;
    return BvhNode(
        load_vec3(base),
        bitcast<i32>(scene_data[base + 3u]),
        load_vec3(base + 4u),
        bitcast<i32>(scene_data[base + 7u]),
    );
}
fn aabb_hit(
    origin: vec3<f32>,
    direction: vec3<f32>,
    max_distance: f32,
    aabb_min: vec3<f32>,
    aabb_max: vec3<f32>,
) -> bool {
    let inv = 1.0 / direction;
    let t0 = (aabb_min - origin) * inv;
    let t1 = (aabb_max - origin) * inv;
    let near = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), min(t0.z, t1.z));
    let far = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), max(t0.z, t1.z));
    return near <= far && far > 0.0 && near < max_distance;
}
fn tri_hit(
    origin: vec3<f32>,
    direction: vec3<f32>,
    max_distance: f32,
    v0: vec3<f32>,
    v1: vec3<f32>,
    v2: vec3<f32>,
) -> bool {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let p = cross(direction, e2);
    let det = dot(e1, p);
    if (abs(det) <= MATH_EPSILON) { return false; }
    let inv = 1.0 / det;
    let s = origin - v0;
    let u = dot(s, p) * inv;
    let q = cross(s, e1);
    let v = dot(direction, q) * inv;
    let t = dot(e2, q) * inv;
    return u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > HIT_EPSILON && t < max_distance;
}

fn occluded(origin: vec3<f32>, direction: vec3<f32>, max_distance: f32, ignored_instance: u32) -> bool {
    var tlas_stack: array<i32, 64>;
    var tlas_sp = 1u;
    tlas_stack[0] = i32(constant_data.tlas_starting_index);
    var steps = 0u;
    while (tlas_sp > 0u && steps < 256u) {
        steps += 1u;
        tlas_sp -= 1u;
        let node_index = tlas_stack[tlas_sp];
        if (node_index < 0) { continue; }
        let node = load_bvh(u32(node_index));
        if (!aabb_hit(origin, direction, max_distance, node.min, node.max)) { continue; }
        if (node.reference < 0) {
            let left = node_index + 1;
            let left_node = load_bvh(u32(left));
            if (tlas_sp < 62u && left_node.miss >= 0) {
                tlas_stack[tlas_sp] = left_node.miss;
                tlas_sp += 1u;
            }
            if (tlas_sp < 64u) {
                tlas_stack[tlas_sp] = left;
                tlas_sp += 1u;
            }
            continue;
        }
        let instance = u32(node.reference);
        // Synthetic point representatives are on their source mesh; ignore only that selected source.
        if (instance == ignored_instance || !scene_index_valid(3u, instance, 4u)) { continue; }
        let ib = table_offset(3u) + instance * 4u;
        let transform_id = scene_data[ib];
        let mesh_index = scene_data[ib + 1u];
        if (!scene_index_valid(4u, transform_id, 16u) || !scene_index_valid(5u, mesh_index, 16u)) { continue; }
        let transform_base = table_offset(4u) + transform_id * 16u;
        let mesh_base = table_offset(5u) + mesh_index * 16u;
        let orientation = vec4<f32>(
            load_f32(transform_base), load_f32(transform_base + 1u),
            load_f32(transform_base + 2u), load_f32(transform_base + 3u));
        let position = load_vec3(transform_base + 4u);
        let scale = vec3<f32>(
            load_f32(transform_base + 7u), load_f32(transform_base + 11u), load_f32(transform_base + 15u));
        let inv_matrix = matrix_inverse(transform_matrix(position, orientation, scale));
        let local_origin = (inv_matrix * vec4<f32>(origin, 1.0)).xyz;
        let local_direction = (inv_matrix * vec4<f32>(direction, 0.0)).xyz;
        var blas_stack: array<i32, 64>;
        var blas_sp = 1u;
        blas_stack[0] = bitcast<i32>(scene_data[mesh_base + 5u]);
        var blas_steps = 0u;
        while (blas_sp > 0u && blas_steps < 256u) {
            blas_steps += 1u;
            blas_sp -= 1u;
            let blas_index = blas_stack[blas_sp];
            if (blas_index < 0) { continue; }
            let blas_node = load_bvh(u32(blas_index));
            if (!aabb_hit(local_origin, local_direction, max_distance, blas_node.min, blas_node.max)) { continue; }
            if (blas_node.reference < 0) {
                let left = blas_index + 1;
                let left_node = load_bvh(u32(left));
                if (blas_sp < 62u && left_node.miss >= 0) {
                    blas_stack[blas_sp] = left_node.miss;
                    blas_sp += 1u;
                }
                if (blas_sp < 64u) {
                    blas_stack[blas_sp] = left;
                    blas_sp += 1u;
                }
                continue;
            }
            let meshlet_start = scene_data[mesh_base + 4u];
            let relative_meshlet = u32(blas_node.reference);
            if (!scene_relative_index_valid(6u, meshlet_start, relative_meshlet, 20u)) { continue; }
            let meshlet_index = meshlet_start + relative_meshlet;
            let meshlet_base = table_offset(6u) + meshlet_index * 20u;
            let indices_offset = scene_data[meshlet_base + 1u];
            let indices_count = scene_data[meshlet_base + 2u];
            if (indices_count < 3u || (indices_count % 3u) != 0u
                || !range_has_words(0u, indices_offset, indices_count)) { continue; }
            let triangle_count = indices_count / 3u;
            let vertex_offset = scene_data[mesh_base];
            if (!range_has_words(4u, 8u, 8u)) { continue; }
            let transform_min = load_vec3(transform_base + 8u);
            let transform_max = load_vec3(transform_base + 12u);
            let size = abs(transform_max - transform_min);
            for (var triangle = 0u; triangle < triangle_count; triangle += 1u) {
                if (!range_has_indexed_words(0u, indices_offset, triangle, 3u, 3u)) { continue; }
                let index_offset = table_offset(0u) + indices_offset + triangle * 3u;
                let i0 = scene_data[index_offset];
                let i1 = scene_data[index_offset + 1u];
                let i2 = scene_data[index_offset + 2u];
                if (!range_has_words_at(1u, vertex_offset, i0, 1u)
                    || !range_has_words_at(1u, vertex_offset, i1, 1u)
                    || !range_has_words_at(1u, vertex_offset, i2, 1u)) { continue; }
                let vertex_base = table_offset(1u) + vertex_offset;
                let p0 = transform_min + unpack_unorm_to_3_f32(scene_data[vertex_base + i0]) * size;
                let p1 = transform_min + unpack_unorm_to_3_f32(scene_data[vertex_base + i1]) * size;
                let p2 = transform_min + unpack_unorm_to_3_f32(scene_data[vertex_base + i2]) * size;
                if (tri_hit(
                    origin,
                    direction,
                    max_distance,
                    transform_vector(p0, position, orientation, scale),
                    transform_vector(p1, position, orientation, scale),
                    transform_vector(p2, position, orientation, scale),
                )) { return true; }
            }
        }
    }
    return false;
}

fn hit_material_id(hit: WavefrontHit) -> u32 {
    if (!scene_index_valid(3u, hit.instance_id, 4u)) { return 0xffffffffu; }
    let instance_base = table_offset(3u) + hit.instance_id * 4u;
    let mesh_index = scene_data[instance_base + 1u];
    if (!scene_index_valid(5u, mesh_index, 16u)
        || !scene_index_valid(6u, hit.meshlet_index, 20u)) { return 0xffffffffu; }
    let mesh_base = table_offset(5u) + mesh_index * 16u;
    let meshlet_base = table_offset(6u) + hit.meshlet_index * 20u;
    let meshlets_offset = scene_data[mesh_base + 4u];
    if (hit.meshlet_index < meshlets_offset
        || !scene_relative_index_valid(6u, meshlets_offset, hit.meshlet_index - meshlets_offset, 20u)
        || scene_data[meshlet_base] != mesh_index) { return 0xffffffffu; }
    let material_index = bitcast<i32>(scene_data[mesh_base + 3u]);
    if (material_index < 0 || material_index >= i32(MAX_NUM_MATERIALS)
        || !scene_index_valid(8u, u32(material_index), 48u)) { return 0xffffffffu; }
    return u32(material_index);
}

@compute
@workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!packed_scene_valid() || constant_data.frame_serial == 0u) { return; }
    let hit_index = id.x;
    let hit_count = min(atomicLoad(&source_hit_header[0].count), source_hit_header[0].capacity);
    if (hit_index >= hit_count || hit_index >= arrayLength(&source_hit_queue)) { return; }
    let hit = source_hit_queue[hit_index];
    if (hit.visibility_id == 0u || !finite_scalar(hit.distance) || hit.distance <= 0.0
        || hit.ray_index >= arrayLength(&source_ray_queue)) { return; }
    let ray = source_ray_queue[hit.ray_index];
    let pixel = ray.pixel_index;
    if (pixel >= arrayLength(&secondary_nee_records)
        || pixel >= arrayLength(&indirect_accumulator)) { return; }

    let handoff = secondary_nee_records[pixel];
    if (handoff.frame_token != constant_data.frame_serial) { return; }
    // One queue entry owns one path per pixel and consumes its handoff exactly once.
    secondary_nee_records[pixel].frame_token = 0u;
    if (!finite_vector(handoff.origin) || !finite_vector(handoff.path_throughput)) { return; }

    let material_id = hit_material_id(hit);
    if (material_id == 0xffffffffu) { return; }
    let material = wavefront_bsdf_load_material(material_id);
    let normal = wavefront_bsdf_safe_normalize(
        octahedral_unmapping(unpack2x16float(handoff.normal_packed)),
        vec3<f32>(0.0, 1.0, 0.0),
    );
    let view = wavefront_bsdf_safe_normalize(-ray.direction_and_t_max.xyz, normal);
    if (!finite_vector(view)) { return; }

    let light_count = table_count(10u) / 16u;
    let sample_count = secondary_nee_samples_from_settings(constant_data.sampling_settings);
    if (light_count == 0u || sample_count == 0u) { return; }
    let alias_count = light_alias_count();
    for (var nee_sample = 0u; nee_sample < sample_count; nee_sample += 1u) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_SAMPLES, 1u,
        );
        let light_seed = hash_u32(pixel ^ constant_data.frame_serial
            ^ (nee_sample * 0x9e3779b9u) ^ 0x6c8e9cf5u);
        var light_id = hash_u32(light_seed) % light_count;
        var selection_probability = 1.0 / f32(light_count);
        if (alias_count > 0u && !light_alias_overflowed()) {
            let selected = sample_light_alias(light_seed, alias_count);
            light_id = selected.x;
            selection_probability = bitcast<f32>(selected.y);
        }
        if (light_id >= light_count || !scene_index_valid(10u, light_id, 16u)
            || !finite_scalar(selection_probability) || selection_probability <= 0.0
            || selection_probability > 1.0) { continue; }

        let light_base = table_offset(10u) + light_id * 16u;
        let light_position = load_vec3(light_base);
        let to_light = light_position - handoff.origin;
        let distance_squared = dot(to_light, to_light);
        if (!finite_vector(light_position) || !finite_scalar(distance_squared)
            || distance_squared <= MATH_EPSILON) { continue; }
        let distance = sqrt(distance_squared);
        let direction = safe_normalize(to_light, normal);
        let bsdf = wavefront_bsdf_evaluate(material, normal, view, direction);
        if (!finite_vector(bsdf) || all(abs(bsdf) <= vec3<f32>(MATH_EPSILON))) { continue; }
        let ignored_instance = synthetic_light_source_instance(light_id);
        if (occluded(handoff.origin, direction, distance, ignored_instance)) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_OCCLUDED, 1u,
            );
            continue;
        }
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_VISIBLE, 1u,
        );
        let light_evaluation = evaluate_light(handoff.origin, normal, light_id);
        let contribution = handoff.path_throughput * bsdf * light_evaluation
            / (selection_probability * f32(sample_count));
        if (finite_vector(contribution)) {
            add_indirect(pixel, contribution);
            record_indirect_luminance_diagnostic(pixel, contribution, 1u);
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id,
                WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_CONTRIBUTIONS, 1u,
            );
            record_wavefront_bounce_nee_luminance(ray.bounce, material_id, contribution);
        }
    }
}
