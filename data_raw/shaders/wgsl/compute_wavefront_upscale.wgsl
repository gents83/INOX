#import "common.inc"

const AREA_REDUCTION_CHUNK_SIZE: u32 = 256u;
const AREA_MODE_OUTPUT: u32 = 0u;
const AREA_MODE_PARTIALS: u32 = 1u;
const AREA_MODE_REDUCE: u32 = 2u;

struct Accumulator {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    history_length: u32,
    flags: u32,
};

struct AreaPartial {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    total_weight: f32,
    padding: u32,
};

struct AreaReductionParams {
    mode: u32,
    input_partials_per_pixel: u32,
    output_partials_per_pixel: u32,
    input_scratch_index: u32,
    output_scratch_index: u32,
    staged_area_filter: u32,
    padding: vec2<u32>,
};

@group(0) @binding(0) var<uniform> constant_data: ConstantData;
@group(0) @binding(1) var<storage, read> source: array<Accumulator>;
@group(0) @binding(2) var<storage, read_write> destination: array<Accumulator>;
@group(0) @binding(3) var<storage, read_write> area_scratch_a: array<AreaPartial>;
@group(0) @binding(4) var<storage, read_write> area_scratch_b: array<AreaPartial>;
@group(0) @binding(5) var<uniform> area_params: AreaReductionParams;

fn load_source(pixel: vec2<i32>, dimensions: vec2<u32>) -> Accumulator {
    let max_pixel = vec2<i32>(dimensions) - vec2<i32>(1);
    let clamped_pixel = clamp(pixel, vec2<i32>(0), max_pixel);
    let index = u32(clamped_pixel.y) * dimensions.x + u32(clamped_pixel.x);
    return source[index];
}

fn load_area_partial(index: u32, scratch_index: u32) -> AreaPartial {
    if (scratch_index == 0u) {
        return area_scratch_a[index];
    }
    return area_scratch_b[index];
}

fn store_area_partial(index: u32, scratch_index: u32, partial: AreaPartial) {
    if (scratch_index == 0u) {
        area_scratch_a[index] = partial;
    } else {
        area_scratch_b[index] = partial;
    }
}

fn bilinear_sample(position: vec2<f32>, render_size: vec2<u32>) -> Accumulator {
    let source_base = vec2<i32>(floor(position));
    let weight = fract(position);
    let top_left = load_source(source_base, render_size);
    let top_right = load_source(source_base + vec2<i32>(1, 0), render_size);
    let bottom_left = load_source(source_base + vec2<i32>(0, 1), render_size);
    let bottom_right = load_source(source_base + vec2<i32>(1, 1), render_size);

    let top_radiance = mix(top_left.radiance_and_weight, top_right.radiance_and_weight, weight.x);
    let bottom_radiance = mix(bottom_left.radiance_and_weight, bottom_right.radiance_and_weight, weight.x);
    let radiance = mix(top_radiance, bottom_radiance, weight.y);
    let top_moments = mix(top_left.first_and_second_moment, top_right.first_and_second_moment, weight.x);
    let bottom_moments = mix(bottom_left.first_and_second_moment, bottom_right.first_and_second_moment, weight.x);
    let moments = mix(top_moments, bottom_moments, weight.y);
    let history_pixel = vec2<i32>(floor(position + vec2<f32>(0.5)));
    let history = load_source(history_pixel, render_size);
    return Accumulator(radiance, moments, history.history_length, history.flags);
}

fn area_sample_chunk(
    source_min: vec2<f32>,
    source_max: vec2<f32>,
    render_size: vec2<u32>,
    chunk_index: u32,
) -> AreaPartial {
    let first_pixel = vec2<i32>(floor(source_min));
    let end_pixel = vec2<i32>(ceil(source_max));
    let footprint_size = vec2<u32>(max(end_pixel - first_pixel, vec2<i32>(1)));
    let sample_count = footprint_size.x * footprint_size.y;
    var radiance = vec4<f32>(0.0);
    var moments = vec2<f32>(0.0);
    var total_weight = 0.0;

    for (var local_index = 0u; local_index < AREA_REDUCTION_CHUNK_SIZE; local_index += 1u) {
        let sample_index = chunk_index * AREA_REDUCTION_CHUNK_SIZE + local_index;
        if (sample_index >= sample_count) {
            break;
        }
        let pixel = first_pixel + vec2<i32>(
            i32(sample_index % footprint_size.x),
            i32(sample_index / footprint_size.x),
        );
        let overlap_x = max(
            0.0,
            min(source_max.x, f32(pixel.x + 1)) - max(source_min.x, f32(pixel.x)),
        );
        let overlap_y = max(
            0.0,
            min(source_max.y, f32(pixel.y + 1)) - max(source_min.y, f32(pixel.y)),
        );
        let weight = overlap_x * overlap_y;
        if (weight > 0.0) {
            let sample = load_source(pixel, render_size);
            radiance += sample.radiance_and_weight * weight;
            moments += sample.first_and_second_moment * weight;
            total_weight += weight;
        }
    }

    return AreaPartial(radiance, moments, total_weight, 0u);
}

fn area_sample_direct(
    source_min: vec2<f32>,
    source_max: vec2<f32>,
    render_size: vec2<u32>,
) -> Accumulator {
    let partial = area_sample_chunk(source_min, source_max, render_size, 0u);
    let history_pixel = vec2<i32>(floor((source_min + source_max) * 0.5));
    let history = load_source(history_pixel, render_size);
    let inverse_weight = 1.0 / max(partial.total_weight, 1e-8);
    return Accumulator(
        partial.radiance_and_weight * inverse_weight,
        partial.first_and_second_moment * inverse_weight,
        history.history_length,
        history.flags,
    );
}

fn reduce_area_partials(pixel_index: u32, output_partial_index: u32) {
    let input_base = pixel_index * area_params.input_partials_per_pixel
        + output_partial_index * AREA_REDUCTION_CHUNK_SIZE;
    let input_end = pixel_index * area_params.input_partials_per_pixel
        + area_params.input_partials_per_pixel;
    var radiance = vec4<f32>(0.0);
    var moments = vec2<f32>(0.0);
    var total_weight = 0.0;

    for (var local_index = 0u; local_index < AREA_REDUCTION_CHUNK_SIZE; local_index += 1u) {
        let input_index = input_base + local_index;
        if (input_index >= input_end) {
            break;
        }
        let partial = load_area_partial(input_index, area_params.input_scratch_index);
        radiance += partial.radiance_and_weight;
        moments += partial.first_and_second_moment;
        total_weight += partial.total_weight;
    }

    let output_index = pixel_index * area_params.output_partials_per_pixel
        + output_partial_index;
    store_area_partial(
        output_index,
        area_params.output_scratch_index,
        AreaPartial(radiance, moments, total_weight, 0u),
    );
}

@compute
@workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let output_size = vec2<u32>(u32(constant_data.screen_width), u32(constant_data.screen_height));
    let render_size = vec2<u32>(u32(constant_data.render_width), u32(constant_data.render_height));
    let rect = constant_data.presentation_rect;
    let rect_origin = rect.xy;
    let rect_size = rect.zw;

    if (area_params.mode == AREA_MODE_PARTIALS) {
        let partial_index = id.x;
        let pixel_index = id.y;
        let content_pixel_count = rect_size.x * rect_size.y;
        if (partial_index >= area_params.output_partials_per_pixel
            || pixel_index >= content_pixel_count
            || rect_size.x == 0u) {
            return;
        }
        let local_pixel = vec2<u32>(pixel_index % rect_size.x, pixel_index / rect_size.x);
        let source_scale = vec2<f32>(render_size) / vec2<f32>(rect_size);
        let source_min = vec2<f32>(local_pixel) * source_scale;
        let source_max = vec2<f32>(local_pixel + vec2<u32>(1)) * source_scale;
        let partial = area_sample_chunk(source_min, source_max, render_size, partial_index);
        store_area_partial(
            pixel_index * area_params.output_partials_per_pixel + partial_index,
            area_params.output_scratch_index,
            partial,
        );
        return;
    }

    if (area_params.mode == AREA_MODE_REDUCE) {
        let output_partial_index = id.x;
        let pixel_index = id.y;
        let content_pixel_count = rect_size.x * rect_size.y;
        if (output_partial_index >= area_params.output_partials_per_pixel
            || pixel_index >= content_pixel_count) {
            return;
        }
        reduce_area_partials(pixel_index, output_partial_index);
        return;
    }

    if (id.x >= output_size.x || id.y >= output_size.y
        || render_size.x == 0u || render_size.y == 0u) {
        return;
    }

    let output_index = id.y * output_size.x + id.x;
    if (rect_size.x == 0u || rect_size.y == 0u) {
        destination[output_index] = Accumulator(vec4<f32>(0.0), vec2<f32>(0.0), 0u, 0u);
        return;
    }
    if (id.x < rect_origin.x || id.y < rect_origin.y
        || id.x >= rect_origin.x + rect_size.x || id.y >= rect_origin.y + rect_size.y) {
        destination[output_index] = Accumulator(vec4<f32>(0.0), vec2<f32>(0.0), 0u, 0u);
        return;
    }

    let local_pixel = id.xy - rect_origin;
    if (all(rect_size == render_size)) {
        destination[output_index] = load_source(vec2<i32>(local_pixel), render_size);
        return;
    }

    let source_scale = vec2<f32>(render_size) / vec2<f32>(rect_size);
    if (any(rect_size < render_size)) {
        let source_min = vec2<f32>(local_pixel) * source_scale;
        let source_max = vec2<f32>(local_pixel + vec2<u32>(1)) * source_scale;
        if (area_params.staged_area_filter != 0u) {
            let content_index = local_pixel.y * rect_size.x + local_pixel.x;
            let partial = load_area_partial(content_index, area_params.input_scratch_index);
            let history_pixel = vec2<i32>(floor((source_min + source_max) * 0.5));
            let history = load_source(history_pixel, render_size);
            let inverse_weight = 1.0 / max(partial.total_weight, 1e-8);
            destination[output_index] = Accumulator(
                partial.radiance_and_weight * inverse_weight,
                partial.first_and_second_moment * inverse_weight,
                history.history_length,
                history.flags,
            );
        } else {
            destination[output_index] = area_sample_direct(source_min, source_max, render_size);
        }
        return;
    }

    let source_position = (vec2<f32>(local_pixel) + vec2<f32>(0.5)) * source_scale - vec2<f32>(0.5);
    destination[output_index] = bilinear_sample(source_position, render_size);
}
