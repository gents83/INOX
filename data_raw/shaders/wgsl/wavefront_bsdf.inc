const WAVEFRONT_BSDF_LOBE_DIFFUSE: u32 = 0u;
const WAVEFRONT_BSDF_LOBE_SPECULAR: u32 = 1u;
const WAVEFRONT_BSDF_LOBE_TRANSMISSION: u32 = 2u;
const WAVEFRONT_BSDF_LOBE_INVALID: u32 = 0xffffffffu;
const WAVEFRONT_BSDF_DELTA_ROUGHNESS: f32 = 0.2;

struct WavefrontMaterial {
    base_color: vec3<f32>,
    roughness: f32,
    metallic: f32,
    ior: f32,
    transmission: f32,
};

struct WavefrontBsdfSample {
    direction: vec3<f32>,
    lobe: u32,
    p_lobe: f32,
    p_direction: f32,
    is_delta: bool,
};

fn wavefront_bsdf_finite_scalar(value: f32) -> bool {
    return value == value && abs(value) < 65504.0;
}

fn wavefront_bsdf_finite_vector(value: vec3<f32>) -> bool {
    return all(value == value) && all(abs(value) < vec3<f32>(65504.0));
}

fn wavefront_bsdf_hash_u32(value: u32) -> u32 {
    var x = value;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}

fn wavefront_bsdf_random01(seed: u32) -> f32 {
    return (f32(wavefront_bsdf_hash_u32(seed) & 0x00ffffffu) + 0.5) / 16777216.0;
}

fn wavefront_bsdf_safe_normalize(value: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(value, value);
    if (!wavefront_bsdf_finite_scalar(length_squared) || length_squared <= MATH_EPSILON) {
        return fallback;
    }
    return value * inverseSqrt(length_squared);
}

fn wavefront_bsdf_load_material(material_id: u32) -> WavefrontMaterial {
    let fallback = WavefrontMaterial(vec3<f32>(0.8), 1.0, 0.0, 1.5, 0.0);
    if (!packed_scene_valid() || !scene_index_valid(8u, material_id, 48u)) {
        return fallback;
    }
    let offset = table_offset(8u) + material_id * 48u;
    let roughness = bitcast<f32>(scene_data[offset + 16u]);
    let metallic = bitcast<f32>(scene_data[offset + 17u]);
    let ior = bitcast<f32>(scene_data[offset + 18u]);
    let transmission = bitcast<f32>(scene_data[offset + 19u]);
    let base_color = vec3<f32>(
        bitcast<f32>(scene_data[offset + 20u]),
        bitcast<f32>(scene_data[offset + 21u]),
        bitcast<f32>(scene_data[offset + 22u]),
    );
    return WavefrontMaterial(
        clamp(max(vec3<f32>(
            select(0.8, base_color.x, wavefront_bsdf_finite_scalar(base_color.x)),
            select(0.8, base_color.y, wavefront_bsdf_finite_scalar(base_color.y)),
            select(0.8, base_color.z, wavefront_bsdf_finite_scalar(base_color.z)),
        ), vec3<f32>(0.0)), vec3<f32>(0.0), vec3<f32>(65504.0)),
        clamp(select(1.0, roughness, wavefront_bsdf_finite_scalar(roughness)), 0.045, 1.0),
        clamp(select(0.0, metallic, wavefront_bsdf_finite_scalar(metallic)), 0.0, 1.0),
        clamp(select(1.5, ior, wavefront_bsdf_finite_scalar(ior)), 1.001, 3.0),
        clamp(select(0.0, transmission, wavefront_bsdf_finite_scalar(transmission)), 0.0, 1.0),
    );
}

fn wavefront_bsdf_oriented_normal(normal: vec3<f32>, view: vec3<f32>) -> vec3<f32> {
    let n = wavefront_bsdf_safe_normalize(normal, vec3<f32>(0.0, 1.0, 0.0));
    let v = wavefront_bsdf_safe_normalize(view, n);
    return select(-n, n, dot(v, n) >= 0.0);
}

fn wavefront_bsdf_dielectric_fresnel(cosine: f32, ior: f32) -> f32 {
    let eta = (ior - 1.0) / (ior + 1.0);
    let f0 = eta * eta;
    let grazing = pow(1.0 - clamp(cosine, 0.0, 1.0), 5.0);
    return clamp(f0 + (1.0 - f0) * grazing, 0.0, 1.0);
}

fn wavefront_bsdf_fresnel_color(material: WavefrontMaterial, cosine: f32) -> vec3<f32> {
    let f_dielectric = wavefront_bsdf_dielectric_fresnel(cosine, material.ior);
    let grazing = pow(1.0 - clamp(cosine, 0.0, 1.0), 5.0);
    let f_metal = material.base_color + (vec3<f32>(1.0) - material.base_color) * grazing;
    return mix(vec3<f32>(f_dielectric), f_metal, material.metallic);
}

fn wavefront_bsdf_lobe_probabilities(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>) -> vec3<f32> {
    let n = wavefront_bsdf_oriented_normal(normal, view);
    let v = wavefront_bsdf_safe_normalize(view, n);
    let f_dielectric = wavefront_bsdf_dielectric_fresnel(max(dot(n, v), 0.0), material.ior);
    let p_specular = clamp(mix(f_dielectric, 1.0, material.metallic), 0.0, 1.0);
    let p_transmission = clamp(material.transmission * (1.0 - material.metallic) * (1.0 - f_dielectric), 0.0, 1.0);
    let p_diffuse = clamp((1.0 - material.metallic) * (1.0 - material.transmission) * (1.0 - f_dielectric), 0.0, 1.0);
    let total = p_diffuse + p_specular + p_transmission;
    if (!wavefront_bsdf_finite_scalar(total) || total <= MATH_EPSILON) {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    return vec3<f32>(p_diffuse, p_specular, p_transmission) / total;
}

fn wavefront_bsdf_ggx_distribution(n_dot_h: f32, roughness: f32) -> f32 {
    let alpha = max(roughness, 0.045) * max(roughness, 0.045);
    let alpha_squared = alpha * alpha;
    let denominator = n_dot_h * n_dot_h * (alpha_squared - 1.0) + 1.0;
    return alpha_squared / max(MATH_PI * denominator * denominator, MATH_EPSILON);
}

fn wavefront_bsdf_sample_ggx_half_vector(normal: vec3<f32>, roughness: f32, sample: vec2<f32>) -> vec3<f32> {
    let u = clamp(sample, vec2<f32>(0.0), vec2<f32>(0.99999994));
    let alpha = max(roughness, 0.045) * max(roughness, 0.045);
    let alpha_squared = alpha * alpha;
    let phi = 2.0 * MATH_PI * u.x;
    let cos_theta = sqrt(max((1.0 - u.y) / (1.0 + (alpha_squared - 1.0) * u.y), 0.0));
    let sin_theta = sqrt(max(1.0 - cos_theta * cos_theta, 0.0));
    let basis = orthonormal_basis(normal);
    let local = vec3<f32>(cos(phi) * sin_theta, sin(phi) * sin_theta, cos_theta);
    return wavefront_bsdf_safe_normalize(
        basis.tangent * local.x + basis.bitangent * local.y + normal * local.z,
        normal,
    );
}

fn wavefront_bsdf_diffuse_weight(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>) -> f32 {
    let n = wavefront_bsdf_oriented_normal(normal, view);
    let v = wavefront_bsdf_safe_normalize(view, n);
    let f_dielectric = wavefront_bsdf_dielectric_fresnel(max(dot(n, v), 0.0), material.ior);
    return (1.0 - material.metallic) * (1.0 - material.transmission) * (1.0 - f_dielectric);
}

fn wavefront_bsdf_evaluate_lobe(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>, direction: vec3<f32>, lobe: u32) -> vec3<f32> {
    let n = wavefront_bsdf_oriented_normal(normal, view);
    let v = wavefront_bsdf_safe_normalize(view, n);
    let l = wavefront_bsdf_safe_normalize(direction, vec3<f32>(0.0));
    let n_dot_v = dot(n, v);
    let n_dot_l = dot(n, l);
    if (!wavefront_bsdf_finite_scalar(n_dot_v) || !wavefront_bsdf_finite_scalar(n_dot_l)
        || n_dot_v <= MATH_EPSILON || n_dot_l <= MATH_EPSILON) {
        return vec3<f32>(0.0);
    }
    if (lobe == WAVEFRONT_BSDF_LOBE_DIFFUSE) {
        return material.base_color * wavefront_bsdf_diffuse_weight(material, n, v) / MATH_PI;
    }
    if (lobe != WAVEFRONT_BSDF_LOBE_SPECULAR || material.roughness < WAVEFRONT_BSDF_DELTA_ROUGHNESS) {
        return vec3<f32>(0.0);
    }
    let half_vector = wavefront_bsdf_safe_normalize(v + l, n);
    let n_dot_h = max(dot(n, half_vector), 0.0);
    let v_dot_h = max(dot(v, half_vector), 0.0);
    if (n_dot_h <= MATH_EPSILON || v_dot_h <= MATH_EPSILON) { return vec3<f32>(0.0); }
    let distribution = wavefront_bsdf_ggx_distribution(n_dot_h, material.roughness);
    let direction_pdf = distribution * n_dot_h / (4.0 * v_dot_h);
    let fresnel = wavefront_bsdf_fresnel_color(material, v_dot_h);
    let value = fresnel * direction_pdf / n_dot_l;
    return select(vec3<f32>(0.0), value, wavefront_bsdf_finite_vector(value));
}

fn wavefront_bsdf_evaluate(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>, direction: vec3<f32>) -> vec3<f32> {
    let diffuse = wavefront_bsdf_evaluate_lobe(material, normal, view, direction, WAVEFRONT_BSDF_LOBE_DIFFUSE);
    let specular = wavefront_bsdf_evaluate_lobe(material, normal, view, direction, WAVEFRONT_BSDF_LOBE_SPECULAR);
    let value = diffuse + specular;
    return select(vec3<f32>(0.0), value, wavefront_bsdf_finite_vector(value));
}

fn wavefront_bsdf_direction_pdf(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>, direction: vec3<f32>, lobe: u32) -> f32 {
    let n = wavefront_bsdf_oriented_normal(normal, view);
    let v = wavefront_bsdf_safe_normalize(view, n);
    let l = wavefront_bsdf_safe_normalize(direction, vec3<f32>(0.0));
    let n_dot_l = dot(n, l);
    if (!wavefront_bsdf_finite_scalar(n_dot_l) || n_dot_l <= MATH_EPSILON) { return 0.0; }
    if (lobe == WAVEFRONT_BSDF_LOBE_DIFFUSE) { return n_dot_l / MATH_PI; }
    if (lobe != WAVEFRONT_BSDF_LOBE_SPECULAR || material.roughness < WAVEFRONT_BSDF_DELTA_ROUGHNESS) { return 0.0; }
    let half_vector = wavefront_bsdf_safe_normalize(v + l, n);
    let n_dot_h = max(dot(n, half_vector), 0.0);
    let v_dot_h = abs(dot(v, half_vector));
    if (n_dot_h <= MATH_EPSILON || v_dot_h <= MATH_EPSILON) { return 0.0; }
    let pdf = wavefront_bsdf_ggx_distribution(n_dot_h, material.roughness) * n_dot_h / (4.0 * v_dot_h);
    return select(0.0, pdf, wavefront_bsdf_finite_scalar(pdf) && pdf > 0.0);
}

fn wavefront_bsdf_eta(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>) -> f32 {
    let n = wavefront_bsdf_safe_normalize(normal, vec3<f32>(0.0, 1.0, 0.0));
    let v = wavefront_bsdf_safe_normalize(view, n);
    let entering = dot(v, n) >= 0.0;
    return select(material.ior, 1.0 / material.ior, entering);
}

fn wavefront_bsdf_is_tir(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>) -> bool {
    let probabilities = wavefront_bsdf_lobe_probabilities(material, normal, view);
    if (probabilities.z <= MATH_EPSILON) { return false; }
    let n = wavefront_bsdf_oriented_normal(normal, view);
    let v = wavefront_bsdf_safe_normalize(view, n);
    let refracted = refract(-v, n, wavefront_bsdf_eta(material, normal, view));
    let refracted_length_squared = dot(refracted, refracted);
    return !wavefront_bsdf_finite_vector(refracted)
        || !wavefront_bsdf_finite_scalar(refracted_length_squared)
        || refracted_length_squared <= MATH_EPSILON;
}

fn wavefront_bsdf_delta_value(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>, lobe: u32, p_lobe: f32) -> vec3<f32> {
    if (!wavefront_bsdf_finite_scalar(p_lobe) || p_lobe <= MATH_EPSILON) { return vec3<f32>(0.0); }
    if (lobe == WAVEFRONT_BSDF_LOBE_SPECULAR) {
        let n = wavefront_bsdf_oriented_normal(normal, view);
        let v = wavefront_bsdf_safe_normalize(view, n);
        let probabilities = wavefront_bsdf_lobe_probabilities(material, normal, view);
        let fresnel = wavefront_bsdf_fresnel_color(material, max(dot(n, v), 0.0));
        if (wavefront_bsdf_is_tir(material, normal, view)) {
            return (fresnel + vec3<f32>(probabilities.z)) / p_lobe;
        }
        return fresnel / p_lobe;
    }
    if (lobe == WAVEFRONT_BSDF_LOBE_TRANSMISSION) {
        let probabilities = wavefront_bsdf_lobe_probabilities(material, normal, view);
        let eta = wavefront_bsdf_eta(material, normal, view);
        return material.base_color * probabilities.z * eta * eta / p_lobe;
    }
    return vec3<f32>(0.0);
}

fn wavefront_bsdf_sample(material: WavefrontMaterial, normal: vec3<f32>, view: vec3<f32>, selector: f32, sample: vec2<f32>) -> WavefrontBsdfSample {
    let invalid = WavefrontBsdfSample(vec3<f32>(0.0), WAVEFRONT_BSDF_LOBE_INVALID, 0.0, 0.0, false);
    if (!wavefront_bsdf_finite_vector(normal) || !wavefront_bsdf_finite_vector(view)
        || !wavefront_bsdf_finite_scalar(selector) || !wavefront_bsdf_finite_vector(vec3<f32>(sample, 0.0))) {
        return invalid;
    }
    let n_raw = wavefront_bsdf_safe_normalize(normal, vec3<f32>(0.0, 1.0, 0.0));
    let v = wavefront_bsdf_safe_normalize(view, n_raw);
    let n = wavefront_bsdf_oriented_normal(n_raw, v);
    let probabilities = wavefront_bsdf_lobe_probabilities(material, n_raw, v);
    let eta = wavefront_bsdf_eta(material, n_raw, v);
    let refracted = refract(-v, n, eta);
    let refracted_length_squared = dot(refracted, refracted);
    let tir = probabilities.z > MATH_EPSILON && (!wavefront_bsdf_finite_vector(refracted)
        || !wavefront_bsdf_finite_scalar(refracted_length_squared) || refracted_length_squared <= MATH_EPSILON);
    let reflection = wavefront_bsdf_safe_normalize(reflect(-v, n), n);
    let choice = clamp(selector, 0.0, 0.99999994);
    if (tir) {
        let p_reflection = probabilities.y + probabilities.z;
        if (probabilities.x <= MATH_EPSILON) {
            return WavefrontBsdfSample(reflection, WAVEFRONT_BSDF_LOBE_SPECULAR, 1.0, 1.0, true);
        }
        if (choice < p_reflection) {
            return WavefrontBsdfSample(reflection, WAVEFRONT_BSDF_LOBE_SPECULAR, p_reflection, 1.0, true);
        }
    } else {
        if (choice < probabilities.z && probabilities.z > 0.0) {
            return WavefrontBsdfSample(
                wavefront_bsdf_safe_normalize(refracted, -n),
                WAVEFRONT_BSDF_LOBE_TRANSMISSION,
                probabilities.z,
                1.0,
                true,
            );
        }
        if (choice < probabilities.z + probabilities.y && probabilities.y > 0.0) {
            if (material.roughness < WAVEFRONT_BSDF_DELTA_ROUGHNESS) {
                return WavefrontBsdfSample(reflection, WAVEFRONT_BSDF_LOBE_SPECULAR, probabilities.y, 1.0, true);
            }
            let half_vector = wavefront_bsdf_sample_ggx_half_vector(n, material.roughness, sample);
            let direction = wavefront_bsdf_safe_normalize(reflect(-v, half_vector), vec3<f32>(0.0));
            if (dot(n, direction) <= MATH_EPSILON) { return invalid; }
            let pdf = wavefront_bsdf_direction_pdf(material, n_raw, v, direction, WAVEFRONT_BSDF_LOBE_SPECULAR);
            if (!wavefront_bsdf_finite_scalar(pdf) || pdf <= MATH_EPSILON) { return invalid; }
            return WavefrontBsdfSample(direction, WAVEFRONT_BSDF_LOBE_SPECULAR, probabilities.y, pdf, false);
        }
    }
    if (probabilities.x > 0.0) {
        let u = clamp(sample, vec2<f32>(0.0), vec2<f32>(0.99999994));
        let phi = 2.0 * MATH_PI * u.x;
        let radius = sqrt(u.y);
        let local = vec3<f32>(radius * cos(phi), radius * sin(phi), sqrt(max(1.0 - u.y, 0.0)));
        let basis = orthonormal_basis(n);
        let direction = wavefront_bsdf_safe_normalize(
            basis.tangent * local.x + basis.bitangent * local.y + n * local.z,
            n,
        );
        let pdf = wavefront_bsdf_direction_pdf(material, n_raw, v, direction, WAVEFRONT_BSDF_LOBE_DIFFUSE);
        if (!wavefront_bsdf_finite_scalar(pdf) || pdf <= MATH_EPSILON) { return invalid; }
        return WavefrontBsdfSample(direction, WAVEFRONT_BSDF_LOBE_DIFFUSE, probabilities.x, pdf, false);
    }
    return invalid;
}
