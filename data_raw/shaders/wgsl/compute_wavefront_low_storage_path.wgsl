#import "common.inc"
#import "packed_scene.inc"
#import "utils.inc"
#import "matrix_utils.inc"
#import "geom_utils.inc"
#import "wavefront_records.inc"
#import "wavefront_bsdf.inc"
#import "wavefront_lighting.inc"
#import "wavefront_trace.inc"
#import "wavefront_surface.inc"
#import "texture_utils.inc"

struct Accumulator {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    history_length: u32,
    flags: u32,
};

struct Continuation {
    direction: vec3<f32>,
    throughput: vec3<f32>,
    valid: bool,
    nee_covers_emissive_hit: bool,
};

@group(0) @binding(0) var<uniform> constant_data: ConstantData;
@group(0) @binding(1) var<storage, read> scene_data: array<u32>;
@group(1) @binding(0) var<storage, read> surface_records: array<WavefrontSurfaceRecord>;
@group(1) @binding(1) var<storage, read> history_accumulator: array<Accumulator>;
@group(1) @binding(2) var<storage, read_write> final_accumulator: array<Accumulator>;
@group(1) @binding(3) var<uniform> textures: Textures;

fn hash_u32(value: u32) -> u32 {
    return wavefront_bsdf_hash_u32(value);
}

fn finite_scalar(value: f32) -> bool {
    return value == value && abs(value) < 65504.0;
}

fn finite_vector(value: vec3<f32>) -> bool {
    return all(value == value) && all(abs(value) < vec3<f32>(65504.0));
}

fn safe_normalize(value: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    return wavefront_bsdf_safe_normalize(value, fallback);
}

fn analytic_sky(direction: vec3<f32>) -> vec3<f32> {
    let height = clamp(direction.y * 0.5 + 0.5, 0.0, 1.0);
    return mix(vec3<f32>(0.015, 0.02, 0.04), vec3<f32>(0.12, 0.22, 0.45), height);
}

fn environment_radiance(direction: vec3<f32>) -> vec3<f32> {
    let texture_index = constant_data.environment_texture_index;
    if (texture_index >= MAX_NUM_TEXTURES) { return analytic_sky(direction); }
    let normalized = safe_normalize(direction, vec3<f32>(0.0, 1.0, 0.0));
    let uv = vec2<f32>(
        atan2(normalized.z, normalized.x) / (2.0 * MATH_PI) + 0.5,
        asin(clamp(normalized.y, -1.0, 1.0)) / MATH_PI + 0.5,
    );
    let sampled = sample_texture(vec3<f32>(uv, f32(texture_index))).xyz;
    return select(analytic_sky(normalized), sampled, finite_vector(sampled));
}

fn material_emission(material_id: u32) -> vec3<f32> {
    if (!scene_index_valid(8u, material_id, 48u)) { return vec3<f32>(0.0); }
    let base = table_offset(8u) + material_id * 48u;
    let color = vec3<f32>(
        load_scene_f32(base + 24u),
        load_scene_f32(base + 25u),
        load_scene_f32(base + 26u),
    );
    let strength = load_scene_f32(base + 27u);
    if (!finite_vector(color) || !finite_scalar(strength)) { return vec3<f32>(0.0); }
    return max(color, vec3<f32>(0.0)) * max(strength, 0.0);
}

fn synthetic_light_source_instance(light_id: u32) -> u32 {
    if (!scene_index_valid(10u, light_id, 16u)) { return 0xffffffffu; }
    let base = table_offset(10u) + light_id * 16u;
    if (scene_data[base + 15u] != GPULIGHT_SYNTHETIC_EMISSIVE_MARKER) { return 0xffffffffu; }
    return scene_data[base + 14u];
}

fn direct_nee(
    position: vec3<f32>,
    surface_normal: vec3<f32>,
    view: vec3<f32>,
    material: WavefrontMaterial,
    pixel: u32,
    sample_index: u32,
    bounce: u32,
    throughput: vec3<f32>,
) -> vec3<f32> {
    let light_count = table_words(10u) / 16u;
    if (light_count == 0u) { return vec3<f32>(0.0); }
    let alias_count = light_alias_count();
    let requested_samples = (constant_data.sampling_settings >> 16u) & 0xffffu;
    let sample_count = clamp(requested_samples, 1u, 4u);
    let normal = wavefront_bsdf_oriented_normal(surface_normal, view);
    let epsilon = max(HIT_EPSILON, max(max(abs(position.x), abs(position.y)), abs(position.z)) * 1.0e-5);
    var radiance = vec3<f32>(0.0);
    for (var sample = 0u; sample < sample_count; sample += 1u) {
        let seed = pixel ^ (sample_index * 0x9e3779b9u) ^ (bounce * 31u) ^ (sample * 0x68bc21ebu) ^ constant_data.frame_index;
        var light_id = 0u;
        var proposal_pdf = 0.0;
        if (alias_count > 0u) {
            let chosen = sample_light_alias(seed, alias_count);
            light_id = chosen.x;
            proposal_pdf = bitcast<f32>(chosen.y);
        } else {
            light_id = hash_u32(seed) % light_count;
            proposal_pdf = 1.0 / f32(light_count);
        }
        if (light_id >= light_count || !finite_scalar(proposal_pdf) || proposal_pdf <= MATH_EPSILON) { continue; }
        let light_base = table_offset(10u) + light_id * 16u;
        let light_position = vec3<f32>(load_scene_f32(light_base), load_scene_f32(light_base + 1u), load_scene_f32(light_base + 2u));
        let to_light = light_position - position;
        let distance_squared = dot(to_light, to_light);
        if (!finite_vector(light_position) || !finite_scalar(distance_squared) || distance_squared <= MATH_EPSILON) { continue; }
        let distance = sqrt(distance_squared);
        let direction = safe_normalize(to_light, normal);
        if (dot(normal, direction) <= MATH_EPSILON) { continue; }
        let shadow = trace_scene(position + normal * epsilon, direction);
        let ignored_instance = synthetic_light_source_instance(light_id);
        let blocked = shadow.visibility_id != 0u && shadow.distance < distance - epsilon
            && shadow.instance_id != ignored_instance;
        if (blocked) { continue; }
        let bsdf = wavefront_bsdf_evaluate(material, surface_normal, view, direction);
        let light = evaluate_light(position, normal, light_id);
        let contribution = throughput * bsdf * light / (proposal_pdf * f32(sample_count));
        if (finite_vector(contribution)) { radiance += contribution; }
    }
    return select(vec3<f32>(0.0), radiance, finite_vector(radiance));
}

fn direct_light_represents_emissive_instance(instance_id: u32) -> bool {
    let light_count = table_words(10u) / 16u;
    for (var light_id = 0u; light_id < light_count; light_id += 1u) {
        if (synthetic_light_source_instance(light_id) == instance_id) { return true; }
    }
    return false;
}

fn sample_continuation(
    material: WavefrontMaterial,
    normal: vec3<f32>,
    view: vec3<f32>,
    seed: u32,
    throughput_in: vec3<f32>,
    bounce: u32,
) -> Continuation {
    let invalid = Continuation(vec3<f32>(0.0), vec3<f32>(0.0), false, false);
    let probabilities = wavefront_bsdf_lobe_probabilities(material, normal, view);
    let tir = wavefront_bsdf_is_tir(material, normal, view);
    let selector = wavefront_bsdf_random01(seed);
    let sample = vec2<f32>(
        wavefront_bsdf_random01(seed ^ 0xa511e9b3u),
        wavefront_bsdf_random01(seed ^ 0x9e3779b9u),
    );
    let bsdf_sample = wavefront_bsdf_sample(material, normal, view, selector, sample);
    if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_INVALID
        || !finite_scalar(bsdf_sample.p_lobe) || bsdf_sample.p_lobe <= MATH_EPSILON
        || !finite_scalar(bsdf_sample.p_direction) || bsdf_sample.p_direction <= MATH_EPSILON
        || !finite_vector(bsdf_sample.direction)) { return invalid; }

    var next_throughput = vec3<f32>(0.0);
    if (tir && probabilities.x <= MATH_EPSILON) {
        next_throughput = throughput_in;
    } else if (bsdf_sample.is_delta) {
        if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_SPECULAR) {
            next_throughput = throughput_in * wavefront_bsdf_delta_value(
                material, normal, view, bsdf_sample.lobe, bsdf_sample.p_lobe,
            );
        } else if (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_TRANSMISSION) {
            let eta = wavefront_bsdf_eta(material, normal, view);
            let eta_scale = select(eta * eta, 1.0, tir);
            next_throughput = throughput_in * material.base_color * probabilities.z * eta_scale / bsdf_sample.p_lobe;
        } else {
            return invalid;
        }
    } else {
        let bsdf = wavefront_bsdf_evaluate_lobe(material, normal, view, bsdf_sample.direction, bsdf_sample.lobe);
        let cosine = abs(dot(wavefront_bsdf_oriented_normal(normal, view), bsdf_sample.direction));
        if (!finite_scalar(cosine) || cosine <= MATH_EPSILON) { return invalid; }
        next_throughput = throughput_in * bsdf * cosine / (bsdf_sample.p_lobe * bsdf_sample.p_direction);
    }
    if (!finite_vector(next_throughput)) { return invalid; }
    next_throughput = clamp(next_throughput, vec3<f32>(0.0), vec3<f32>(65504.0));
    if (length(next_throughput) <= MATH_EPSILON) { return invalid; }
    if (bounce >= constant_data.min_roulette_depth) {
        let survival = clamp(max(max(next_throughput.x, next_throughput.y), next_throughput.z), 0.05, 0.99);
        if (!finite_scalar(survival) || wavefront_bsdf_random01(seed ^ 0x68bc21ebu) > survival) { return invalid; }
        next_throughput /= survival;
    }
    let nee_covers_emissive_hit = !bsdf_sample.is_delta
        && (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_DIFFUSE
            || (bsdf_sample.lobe == WAVEFRONT_BSDF_LOBE_SPECULAR
                && material.roughness >= WAVEFRONT_BSDF_DELTA_ROUGHNESS));
    return Continuation(
        bsdf_sample.direction,
        next_throughput,
        finite_vector(next_throughput),
        nee_covers_emissive_hit,
    );
}

fn trace_path(surface: WavefrontSurfaceRecord, pixel: u32, sample_index: u32) -> vec3<f32> {
    if ((surface.flags & 1u) == 0u) { return vec3<f32>(0.0); }
    let material = wavefront_bsdf_load_material(surface.material_id);
    let normal = octahedral_unmapping(unpack2x16float(surface.normal_packed));
    let position = surface.position.xyz;
    let camera = constant_data.inv_view[3].xyz;
    let view = safe_normalize(camera - position, normal);
    if (!finite_vector(normal) || !finite_vector(position) || !finite_vector(view)) { return vec3<f32>(0.0); }
    let seed = hash_u32(pixel ^ constant_data.frame_index ^ sample_index * 31u);
    var radiance = material_emission(surface.material_id);
    radiance += direct_nee(position, normal, view, material, pixel, sample_index, 0u, vec3<f32>(1.0));
    let primary = sample_continuation(material, normal, view, seed, vec3<f32>(1.0), 0u);
    if (!primary.valid || constant_data.max_path_depth == 0u) {
        return select(vec3<f32>(0.0), clamp(radiance, vec3<f32>(0.0), vec3<f32>(65504.0)), finite_vector(radiance));
    }

    var origin = position + normal * select(-HIT_EPSILON, HIT_EPSILON, dot(primary.direction, normal) >= 0.0);
    var direction = primary.direction;
    var throughput = primary.throughput;
    var suppress_emissive_hit = primary.nee_covers_emissive_hit && table_words(10u) > 0u;
    for (var bounce = 1u; bounce <= constant_data.max_path_depth; bounce += 1u) {
        let hit = trace_scene(origin, direction);
        if (hit.visibility_id == 0u) {
            radiance += throughput * environment_radiance(direction);
            break;
        }
        let surface_hit = reconstruct_surface(hit);
        if (!surface_hit.valid) { break; }
        let hit_material = wavefront_bsdf_load_material(surface_hit.material_id);
        let hit_view = -direction;
        let represented_emitter = direct_light_represents_emissive_instance(surface_hit.instance_id);
        if (!suppress_emissive_hit || !represented_emitter) {
            radiance += throughput * material_emission(surface_hit.material_id);
        }
        radiance += direct_nee(
            surface_hit.position,
            surface_hit.normal,
            hit_view,
            hit_material,
            pixel,
            sample_index,
            bounce,
            throughput,
        );
        if (bounce >= constant_data.max_path_depth) { break; }
        let continuation_seed = hash_u32(seed ^ (bounce * 0x9e3779b9u));
        let continuation = sample_continuation(
            hit_material,
            surface_hit.normal,
            hit_view,
            continuation_seed,
            throughput,
            bounce,
        );
        if (!continuation.valid) { break; }
        suppress_emissive_hit = continuation.nee_covers_emissive_hit && table_words(10u) > 0u;
        let hit_scale = max(max(abs(surface_hit.position.x), abs(surface_hit.position.y)), abs(surface_hit.position.z));
        let epsilon = max(HIT_EPSILON, hit_scale * 1.0e-5);
        let oriented_normal = wavefront_bsdf_oriented_normal(surface_hit.normal, hit_view);
        origin = surface_hit.position + oriented_normal * select(-epsilon, epsilon, dot(continuation.direction, oriented_normal) >= 0.0);
        direction = continuation.direction;
        throughput = continuation.throughput;
    }
    if (!finite_vector(radiance)) { return vec3<f32>(0.0); }
    return clamp(radiance, vec3<f32>(0.0), vec3<f32>(65504.0));
}

@compute
@workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!packed_scene_valid()) { return; }
    let width = u32(constant_data.render_width);
    let height = u32(constant_data.render_height);
    if (id.x >= width || id.y >= height) { return; }
    let pixel = id.y * width + id.x;
    if (pixel >= arrayLength(&surface_records) || pixel >= arrayLength(&history_accumulator)
        || pixel >= arrayLength(&final_accumulator)) { return; }
    let surface = surface_records[pixel];
    if ((surface.flags & 1u) == 0u) {
        final_accumulator[pixel] = Accumulator(
            vec4<f32>(0.0), vec2<f32>(0.0), constant_data.frame_serial, constant_data.history_epoch,
        );
        return;
    }
    let history = history_accumulator[pixel];
    let sample_count = select(0u, history.history_length, history.flags == constant_data.history_epoch);
    if (sample_count >= target_spp_from_settings(constant_data.sampling_settings)) { return; }
    let radiance = trace_path(surface, pixel, sample_count);
    let luminance = dot(radiance, vec3<f32>(0.2126, 0.7152, 0.0722));
    final_accumulator[pixel] = Accumulator(
        vec4<f32>(radiance, 1.0),
        vec2<f32>(luminance, luminance * luminance),
        constant_data.frame_serial,
        constant_data.history_epoch,
    );
}
