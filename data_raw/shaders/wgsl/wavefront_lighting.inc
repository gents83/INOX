fn light_alias_count() -> u32 {
    if (!packed_scene_valid()) { return 0u; }
    let words = table_words(11u);
    let offset = table_offset(11u);
    if (words < PACKED_LIGHT_ALIAS_HEADER_WORDS || !range_has_words(11u, 0u, words)
        || scene_data[offset] != PACKED_LIGHT_ALIAS_VERSION) { return 0u; }
    return min(scene_data[offset + 1u], (words - PACKED_LIGHT_ALIAS_HEADER_WORDS) / PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS);
}

fn light_alias_overflowed() -> bool {
    if (!packed_scene_valid()) { return false; }
    let words = table_words(11u);
    let offset = table_offset(11u);
    if (words < PACKED_LIGHT_ALIAS_HEADER_WORDS || !range_has_words(11u, 0u, words)
        || scene_data[offset] != PACKED_LIGHT_ALIAS_VERSION) { return false; }
    return (scene_data[offset + 2u] & PACKED_LIGHT_ALIAS_FLAG_OVERFLOW) != 0u;
}

fn sample_light_alias(seed: u32, count: u32) -> vec2<u32> {
    let words = table_words(11u);
    if (count == 0u || !packed_table_range_valid(11u, 0u, words, table_stride(11u))
        || count > (words - PACKED_LIGHT_ALIAS_HEADER_WORDS) / PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS) { return vec2<u32>(0u); }
    let table_relative = PACKED_LIGHT_ALIAS_HEADER_WORDS;
    let bucket = hash_u32(seed) % count;
    let record_relative = table_relative + bucket * PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS;
    if (!range_has_words(11u, record_relative, PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS)) { return vec2<u32>(0u); }
    let record = table_offset(11u) + record_relative;
    let q = load_scene_f32(record + 1u);
    let coin = f32(hash_u32(seed ^ 0x9e3779b9u)) / 4294967296.0;
    let alias_index = min(scene_data[record], count - 1u);
    let selected = min(select(bucket, alias_index, coin >= q), count - 1u);
    let selected_relative = table_relative + selected * PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS;
    if (!range_has_words(11u, selected_relative, PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS)) { return vec2<u32>(0u); }
    let selected_record = table_offset(11u) + selected_relative;
    return vec2<u32>(selected, bitcast<u32>(load_scene_f32(selected_record + 2u)));
}

fn evaluate_light(position: vec3<f32>, normal: vec3<f32>, light_id: u32) -> vec3<f32> {
    if (!scene_index_valid(10u, light_id, 16u)) { return vec3<f32>(0.0); }
    let light_base = table_offset(10u) + light_id * 16u;
    let light_position = vec3<f32>(load_scene_f32(light_base), load_scene_f32(light_base + 1u), load_scene_f32(light_base + 2u));
    let light_color = vec3<f32>(load_scene_f32(light_base + 8u), load_scene_f32(light_base + 9u), load_scene_f32(light_base + 10u));
    let intensity = load_scene_f32(light_base + 7u);
    let to_light = light_position - position;
    let distance_sq = dot(to_light, to_light);
    if (!finite_scalar(distance_sq) || distance_sq <= 0.0001 || !finite_scalar(intensity) || !finite_vector(light_color)) {
        return vec3<f32>(0.0);
    }
    let contribution = max(dot(normal, safe_normalize(to_light, vec3<f32>(0.0, 1.0, 0.0))), 0.0)
        * max(intensity, 0.0) / distance_sq * max(light_color, vec3<f32>(0.0));
    return select(vec3<f32>(0.0), contribution, finite_vector(contribution));
}

