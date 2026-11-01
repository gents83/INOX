#import "common.inc"
#import "packed_scene.inc"
#import "utils.inc"
#import "matrix_utils.inc"
#import "wavefront_records.inc"
#import "wavefront_lighting.inc"
#import "wavefront_bsdf.inc"

@group(0) @binding(0) var<uniform> constant_data: ConstantData;
@group(0) @binding(1) var<storage, read> scene_data: array<u32>;
@group(1) @binding(0) var<storage, read> ray_queue: array<WavefrontRay>;
@group(1) @binding(1) var<storage, read> hit_queue_header: array<WavefrontQueueHeader>;
@group(1) @binding(2) var<storage, read> hit_queue: array<WavefrontHit>;
@group(1) @binding(3) var<storage, read_write> next_queue_header: array<WavefrontQueueHeader>;
@group(1) @binding(4) var<storage, read_write> next_queue: array<WavefrontRay>;
@group(1) @binding(5) var<storage, read_write> secondary_nee_records: array<WavefrontSecondaryNee>;
@group(2) @binding(0) var<storage, read_write> wavefront_bounce_diagnostics: array<atomic<u32>>;

#import "wavefront_bounce_diagnostics.inc"

fn append_next(ray: WavefrontRay) -> bool {
    let slot = atomicAdd(&next_queue_header[0].count, 1u);
    if (slot < next_queue_header[0].capacity) {
        next_queue[slot] = ray;
        return true;
    }
    atomicStore(&next_queue_header[0].overflowed, 1u);
    atomicAdd(&next_queue_header[0].dropped_records, 1u);
    return false;
}
fn hash_u32(v: u32) -> u32 { var x=v; x ^= x>>16u; x*=0x7feb352du; x ^= x>>15u; x*=0x846ca68bu; return x^(x>>16u); }
fn random01(seed: u32) -> f32 { return (f32(hash_u32(seed) & 0x00ffffffu) + 0.5) / 16777216.0; }
fn load_material(material_id: u32, word: u32) -> f32 {
    if (!scene_index_valid(8u, material_id, 48u) || word >= 48u) { return 0.0; }
    return bitcast<f32>(scene_data[table_offset(8u) + material_id * 48u + word]);
}
fn finite_scalar(value: f32) -> bool { return value == value && abs(value) < 65504.0; }
fn finite_vector(value: vec3<f32>) -> bool { return all(value == value) && all(abs(value) < vec3<f32>(65504.0)); }
fn finite_or(value: f32, fallback: f32) -> f32 { return select(fallback, value, finite_scalar(value)); }
fn safe_normalize(value: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(value, value);
    return select(fallback, value * inverseSqrt(max(length_squared, MATH_EPSILON)), finite_scalar(length_squared) && length_squared > MATH_EPSILON);
}
fn fresnel_schlick(cosine: f32, ior: f32) -> f32 {
    let r0 = (1.0 - ior) / (1.0 + ior);
    let base = r0 * r0;
    return clamp(base + (1.0 - base) * pow(1.0 - clamp(cosine, 0.0, 1.0), 5.0), 0.0, 1.0);
}
fn cosine_sample(normal: vec3<f32>, seed: u32) -> vec3<f32> {
    let phi = 2.0 * MATH_PI * random01(seed);
    let radius = sqrt(random01(seed ^ 0x9e3779b9u));
    let basis = orthonormal_basis(normal);
    let local = vec3<f32>(radius * cos(phi), radius * sin(phi), sqrt(max(0.0, 1.0 - radius * radius)));
    return safe_normalize(basis.tangent * local.x + basis.bitangent * local.y + normal * local.z, normal);
}

@compute
@workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!packed_scene_valid()) { return; }
    let index = id.x;
    let count = min(atomicLoad(&hit_queue_header[0].count), hit_queue_header[0].capacity);
    if (index >= count) { return; }
    let hit = hit_queue[index];
    if (hit.ray_index >= arrayLength(&ray_queue)) { return; }
    let ray = ray_queue[hit.ray_index];
    if (hit.visibility_id == 0u) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, MAX_NUM_MATERIALS, WAVEFRONT_BOUNCE_DIAGNOSTIC_MISS, 1u,
        );
        return;
    }

    let ray_origin = ray.origin_and_t_min.xyz;
    let ray_direction = ray.direction_and_t_max.xyz;
    if (!finite_scalar(hit.distance) || hit.distance <= 0.0
        || !finite_vector(ray_origin) || !finite_vector(ray_direction)) { return; }
    let direction_length_squared = dot(ray_direction, ray_direction);
    if (!finite_scalar(direction_length_squared) || direction_length_squared <= MATH_EPSILON) { return; }
    let hit_position = ray_origin + ray_direction * hit.distance;
    if (!finite_vector(hit_position)
        || !scene_index_valid(6u, hit.meshlet_index, 20u)
        || !scene_index_valid(3u, hit.instance_id, 4u)) { return; }

    // The hit carries an absolute meshlet-table index. The instance selects its
    // transform and mesh; the meshlet supplies the primitive's packed indices.
    let instance_base = table_offset(3u) + hit.instance_id * 4u;
    let transform_id = scene_data[instance_base];
    let mesh_index = scene_data[instance_base + 1u];
    if (!scene_index_valid(4u, transform_id, 16u)
        || !scene_index_valid(5u, mesh_index, 16u)) { return; }
    let mesh_base = table_offset(5u) + mesh_index * 16u;
    let meshlet_base = table_offset(6u) + hit.meshlet_index * 20u;
    let meshlets_offset = scene_data[mesh_base + 4u];
    if (hit.meshlet_index < meshlets_offset
        || !scene_relative_index_valid(6u, meshlets_offset, hit.meshlet_index - meshlets_offset, 20u)
        || scene_data[meshlet_base] != mesh_index) { return; }

    let meshlet_indices_offset = scene_data[meshlet_base + 1u];
    let meshlet_indices_count = scene_data[meshlet_base + 2u];
    if (meshlet_indices_count < 3u || (meshlet_indices_count % 3u) != 0u
        || hit.primitive_id >= meshlet_indices_count / 3u
        || !range_has_words(0u, meshlet_indices_offset, meshlet_indices_count)
        || !range_has_indexed_words(0u, meshlet_indices_offset, hit.primitive_id, 3u, 3u)) { return; }
    let index_offset = table_offset(0u) + meshlet_indices_offset + hit.primitive_id * 3u;
    let i0 = scene_data[index_offset];
    let i1 = scene_data[index_offset + 1u];
    let i2 = scene_data[index_offset + 2u];
    let vertex_offset = scene_data[mesh_base];
    if (!range_has_words_at(1u, vertex_offset, i0, 1u)
        || !range_has_words_at(1u, vertex_offset, i1, 1u)
        || !range_has_words_at(1u, vertex_offset, i2, 1u)) { return; }

    let transform_base = table_offset(4u) + transform_id * 16u;
    let orientation = vec4<f32>(
        load_f32(transform_base),
        load_f32(transform_base + 1u),
        load_f32(transform_base + 2u),
        load_f32(transform_base + 3u));
    let transform_position = load_vec3(transform_base + 4u);
    let bb_min = load_vec3(transform_base + 8u);
    let bb_max = load_vec3(transform_base + 12u);
    let scale = vec3<f32>(
        load_f32(transform_base + 7u),
        load_f32(transform_base + 11u),
        load_f32(transform_base + 15u));
    if (!finite_vector(orientation.xyz) || !finite_scalar(orientation.w)
        || !finite_vector(transform_position) || !finite_vector(bb_min)
        || !finite_vector(bb_max) || !finite_vector(scale)) { return; }

    let size = abs(bb_max - bb_min);
    let vertex_base = table_offset(1u) + vertex_offset;
    let p0 = bb_min + unpack_unorm_to_3_f32(scene_data[vertex_base + i0]) * size;
    let p1 = bb_min + unpack_unorm_to_3_f32(scene_data[vertex_base + i1]) * size;
    let p2 = bb_min + unpack_unorm_to_3_f32(scene_data[vertex_base + i2]) * size;
    let w0 = transform_vector(p0, transform_position, orientation, scale);
    let w1 = transform_vector(p1, transform_position, orientation, scale);
    let w2 = transform_vector(p2, transform_position, orientation, scale);
    if (!finite_vector(w0) || !finite_vector(w1) || !finite_vector(w2)) { return; }
    let face_normal = cross(w1 - w0, w2 - w0);
    let face_normal_length_squared = dot(face_normal, face_normal);
    if (!finite_scalar(face_normal_length_squared) || face_normal_length_squared <= MATH_EPSILON) { return; }
    let surface_normal = safe_normalize(face_normal, vec3<f32>(0.0, 1.0, 0.0));

    let material_index = bitcast<i32>(scene_data[mesh_base + 3u]);
    if (material_index < 0 || material_index >= i32(MAX_NUM_MATERIALS)
        || !scene_index_valid(8u, u32(material_index), 48u)) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, MAX_NUM_MATERIALS,
            WAVEFRONT_BOUNCE_DIAGNOSTIC_INVALID_MATERIAL, 1u,
        );
        return;
    }
    let material_id = u32(material_index);
    record_wavefront_bounce_diagnostic(ray.bounce, material_id, 0u, 1u);
    let material = wavefront_bsdf_load_material(material_id);
    let base_color = material.base_color;
    let incoming = safe_normalize(ray_direction, vec3<f32>(0.0, -1.0, 0.0));
    let view = -incoming;
    let front_face = dot(view, surface_normal) >= 0.0;
    let normal = select(-surface_normal, surface_normal, front_face);
    let eta = wavefront_bsdf_eta(material, surface_normal, view);
    let candidate_refraction = refract(-view, normal, eta);
    let candidate_refraction_length_squared = dot(candidate_refraction, candidate_refraction);
    let probabilities = wavefront_bsdf_lobe_probabilities(material, surface_normal, view);
    let material_tir = probabilities.z > MATH_EPSILON
        && (!finite_vector(candidate_refraction) || !finite_scalar(candidate_refraction_length_squared)
            || candidate_refraction_length_squared <= MATH_EPSILON);
    let diffuse_probability = probabilities.x;
    let tir = material_tir && diffuse_probability <= MATH_EPSILON;
    let seed = hash_u32(ray.pixel_index ^ constant_data.frame_index ^ ray.bounce * 31u ^ ray.sample_index);
    let selector = random01(seed);
    // Store one per-pixel handoff for every hit with a supported continuous
    // NEE response, before depth or roulette can terminate this path.
    let continuous_bsdf_available = diffuse_probability > MATH_EPSILON
        || (probabilities.y > MATH_EPSILON
            && material.roughness >= WAVEFRONT_BSDF_DELTA_ROUGHNESS);
    var nee_valid = false;
    if (constant_data.frame_serial != 0u && continuous_bsdf_available
        && ray.pixel_index < arrayLength(&secondary_nee_records)
        && finite_vector(ray.throughput.xyz)) {
        let light_count = table_words(10u) / 16u;
        let hit_scale = max(max(abs(hit_position.x), abs(hit_position.y)), abs(hit_position.z));
        let origin_epsilon = max(HIT_EPSILON, hit_scale * 1.0e-5);
        let visibility_origin = hit_position + normal * origin_epsilon;
        if (light_count > 0u && scene_index_valid(10u, 0u, 16u)
            && finite_scalar(hit_scale) && finite_scalar(origin_epsilon)
            && finite_vector(visibility_origin)) {
            secondary_nee_records[ray.pixel_index] = WavefrontSecondaryNee(
                visibility_origin,
                pack2x16float(octahedral_mapping(normal)),
                ray.throughput.xyz,
                constant_data.frame_serial,
            );
            nee_valid = true;
        }
    }
    if (ray.bounce >= constant_data.max_path_depth) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_TERMINAL, 1u,
        );
        return;
    }

    var direction = vec3<f32>(0.0);
    var bsdf = vec3<f32>(0.0);
    var p_lobe = 0.0;
    var p_direction = 0.0;
    var eta_scale = 1.0;
    var throughput: vec3<f32>;
    var nee_covers_continuation = false;
    if (tir) {
        // Pure transmission TIR is a unit-mass mirror event. Opaque materials
        // never take this shortcut and retain their diffuse/specular mixture.
        direction = safe_normalize(reflect(-view, normal), normal);
        bsdf = vec3<f32>(1.0);
        p_lobe = 1.0;
        p_direction = 1.0;
        throughput = ray.throughput.xyz;
        if (!finite_vector(throughput)) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
            );
            return;
        }
    }
    if (!tir) {
        let sample_seed = select(0xa511e9b3u, 0x51ed270bu, selector >= probabilities.z + probabilities.y);
        let random_sample = vec2<f32>(
            random01(seed ^ sample_seed),
            random01(seed ^ 0x9e3779b9u),
        );
        let bsdf_sample = wavefront_bsdf_sample(material, surface_normal, view, selector, random_sample);
        if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_INVALID
            || bsdf_sample.p_lobe <= MATH_EPSILON || bsdf_sample.p_direction <= MATH_EPSILON
            || !finite_vector(bsdf_sample.direction)) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
            );
            return;
        }
        nee_covers_continuation = nee_valid && !bsdf_sample.is_delta
            && (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_DIFFUSE
                || (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_SPECULAR
                    && material.roughness >= WAVEFRONT_BSDF_DELTA_ROUGHNESS));
        direction = bsdf_sample.direction;
        p_lobe = bsdf_sample.p_lobe;
        p_direction = bsdf_sample.p_direction;
        if (bsdf_sample.is_delta) {
            if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_SPECULAR) {
                bsdf = wavefront_bsdf_delta_value(
                    material, surface_normal, view, bsdf_sample.lobe, p_lobe,
                );
                throughput = ray.throughput.xyz * bsdf;
            } else if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_TRANSMISSION) {
                bsdf = material.base_color * probabilities.z;
                eta_scale = select(eta * eta, 1.0, material_tir);
                throughput = ray.throughput.xyz * bsdf * eta_scale / p_lobe;
            } else {
                return;
            }
        } else {
            bsdf = wavefront_bsdf_evaluate_lobe(
                material, surface_normal, view, direction, bsdf_sample.lobe,
            );
            let cosine_out = abs(dot(normal, direction));
            if (!finite_scalar(cosine_out) || cosine_out <= MATH_EPSILON) {
                record_wavefront_bounce_diagnostic(
                    ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
                );
                return;
            }
            throughput = ray.throughput.xyz * bsdf * cosine_out * eta_scale / (p_lobe * p_direction);
        }
        if (!finite_vector(throughput)) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
            );
            return;
        }
    }
    if (!finite_vector(direction) || !finite_vector(bsdf) || !finite_scalar(p_lobe) || !finite_scalar(p_direction)
        || p_lobe <= MATH_EPSILON || p_direction <= MATH_EPSILON) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
        );
        return;
    }
    throughput = clamp(throughput, vec3<f32>(0.0), vec3<f32>(65504.0));
    if (length(throughput) <= MATH_EPSILON) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
        );
        return;
    }
    if (ray.bounce >= constant_data.min_roulette_depth) {
        let survival = clamp(max(max(throughput.x, throughput.y), throughput.z), 0.05, 0.99);
        if (!finite_scalar(survival)) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
            );
            return;
        }
        if (random01(seed ^ 0x68bc21ebu) > survival) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
            );
            return;
        }
        throughput /= survival;
        if (!finite_vector(throughput)) {
            record_wavefront_bounce_diagnostic(
                ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
            );
            return;
        }
    }
    let hit_scale = max(max(abs(hit_position.x), abs(hit_position.y)), abs(hit_position.z));
    let origin_epsilon = max(HIT_EPSILON, hit_scale * 1.0e-5);
    if (!finite_scalar(hit_scale) || !finite_scalar(origin_epsilon)) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
        );
        return;
    }
    let origin = hit_position + normal * select(-origin_epsilon, origin_epsilon, dot(direction, normal) >= 0.0);
    if (!finite_vector(origin)) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED, 1u,
        );
        return;
    }
    var ray_flags = ray.flags & ~(RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED | RAY_FLAG_SECONDARY_NEE_ESTIMATED);
    if (nee_covers_continuation) { ray_flags |= RAY_FLAG_SECONDARY_NEE_ESTIMATED; }
    let queued = append_next(WavefrontRay(vec4<f32>(origin, HIT_EPSILON), vec4<f32>(direction, MAX_TRACING_DISTANCE), vec4<f32>(throughput, 1.0), ray.pixel_index, ray.bounce + 1u, ray_flags, ray.sample_index));
    if (queued) {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_CONTINUED, 1u,
        );
    } else {
        record_wavefront_bounce_diagnostic(
            ray.bounce, material_id, WAVEFRONT_BOUNCE_DIAGNOSTIC_QUEUE_DROPPED, 1u,
        );
    }
}
