const WAVEFRONT_FIRST_HIT_MATERIAL_TAG_SCALE: f32 = 512.0;

fn add_indirect(pixel_index: u32, value: vec3<f32>) {
    if (pixel_index >= arrayLength(&indirect_accumulator) || !finite_vector(value)) { return; }
    var accumulator = indirect_accumulator[pixel_index];
    if (accumulator.history_length != constant_data.frame_serial
        || accumulator.flags != constant_data.history_epoch) {
        accumulator = Accumulator(
            vec4<f32>(0.0),
            vec2<f32>(0.0),
            constant_data.frame_serial,
            constant_data.history_epoch,
        );
    }
    let current = sanitize_vector(accumulator.radiance_and_weight.xyz);
    let sample_marker = max(accumulator.radiance_and_weight.w, 1.0);
    accumulator.radiance_and_weight = vec4<f32>(sanitize_vector(current + value), sample_marker);
    indirect_accumulator[pixel_index] = accumulator;
}

// The per-frame indirect scratch does not consume luminance moments downstream.
// Keep NEE and suppressed-emission estimates separate for native diagnostics.
fn record_indirect_luminance_diagnostic(pixel_index: u32, value: vec3<f32>, diagnostic_slot: u32) {
    if (pixel_index >= arrayLength(&indirect_accumulator) || !finite_vector(value)) { return; }
    var accumulator = indirect_accumulator[pixel_index];
    if (accumulator.history_length != constant_data.frame_serial
        || accumulator.flags != constant_data.history_epoch) {
        accumulator = Accumulator(
            vec4<f32>(0.0, 0.0, 0.0, 1.0),
            vec2<f32>(0.0),
            constant_data.frame_serial,
            constant_data.history_epoch,
        );
    }
    let luminance = dot(value, vec3<f32>(0.2126, 0.7152, 0.0722));
    if (!finite_scalar(luminance) || luminance < 0.0) { return; }
    if (diagnostic_slot == 0u) {
        accumulator.first_and_second_moment.x += 1.0;
    } else if (diagnostic_slot == 1u) {
        accumulator.first_and_second_moment.y += luminance;
    } else {
        accumulator.radiance_and_weight.w += 1.0;
    }
    indirect_accumulator[pixel_index] = accumulator;
}

fn record_first_bounce_hit_material(pixel_index: u32, bounce: u32, material_id: u32) {
    if ((constant_data.flags & CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS) == 0u
        || bounce != 1u || material_id >= MAX_NUM_MATERIALS
        || pixel_index >= arrayLength(&indirect_accumulator)) { return; }
    var accumulator = indirect_accumulator[pixel_index];
    if (accumulator.history_length != constant_data.frame_serial
        || accumulator.flags != constant_data.history_epoch) {
        accumulator = Accumulator(
            vec4<f32>(0.0),
            vec2<f32>(0.0),
            constant_data.frame_serial,
            constant_data.history_epoch,
        );
    }
    let marker = max(floor(accumulator.radiance_and_weight.w), 1.0);
    let encoded_material = f32(material_id + 1u) / WAVEFRONT_FIRST_HIT_MATERIAL_TAG_SCALE;
    accumulator.radiance_and_weight.w = marker + encoded_material;
    indirect_accumulator[pixel_index] = accumulator;
}
