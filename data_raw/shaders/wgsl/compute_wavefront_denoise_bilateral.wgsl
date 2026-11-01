#import "common.inc"

const FILTER_RADIUS: i32 = 2;
const MIN_RANGE_VARIANCE: f32 = 0.0025;
const SPATIAL_FALLOFF: f32 = 0.25;

struct Accumulator {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    history_length: u32,
    flags: u32,
};

@group(0) @binding(0)
var<uniform> constant_data: ConstantData;
@group(0) @binding(1)
var<storage, read_write> final_accumulator: array<Accumulator>;
@group(0) @binding(2)
var<storage, read> history_accumulator: array<Accumulator>;

fn finite_scalar(value: f32) -> bool {
    return value == value && abs(value) < 65504.0;
}

fn finite_color(value: vec3<f32>) -> bool {
    return all(value == value) && all(abs(value) < vec3<f32>(65504.0));
}

fn sanitize_color(value: vec3<f32>) -> vec3<f32> {
    return select(
        vec3<f32>(0.0),
        clamp(value, vec3<f32>(0.0), vec3<f32>(65504.0)),
        finite_color(value),
    );
}

fn record_variance(record: Accumulator) -> f32 {
    let mean = record.first_and_second_moment.x;
    let second_moment = record.first_and_second_moment.y;
    if (!finite_scalar(mean) || !finite_scalar(second_moment)) {
        return 0.0;
    }
    return max(second_moment - mean * mean, 0.0);
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn load_history(pixel: vec2<i32>, dimensions: vec2<u32>) -> Accumulator {
    let maximum = vec2<i32>(dimensions) - vec2<i32>(1);
    let clamped_pixel = clamp(pixel, vec2<i32>(0), maximum);
    let index = u32(clamped_pixel.y) * dimensions.x + u32(clamped_pixel.x);
    return history_accumulator[index];
}

@compute
@workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let dimensions = vec2<u32>(
        u32(constant_data.render_width),
        u32(constant_data.render_height),
    );
    if (id.x >= dimensions.x || id.y >= dimensions.y) {
        return;
    }

    let pixel = id.y * dimensions.x + id.x;
    let center = history_accumulator[pixel];
    let center_color = sanitize_color(center.radiance_and_weight.xyz);
    var output = center;

    if (center.history_length == 0u || center.flags != constant_data.history_epoch) {
        output.radiance_and_weight = vec4<f32>(center_color, center.radiance_and_weight.w);
        final_accumulator[pixel] = output;
        return;
    }

    let center_luminance = luminance(center_color);
    let center_variance = record_variance(center);
    var weighted_color = vec3<f32>(0.0);
    var total_weight = 0.0;

    for (var offset_y = -FILTER_RADIUS; offset_y <= FILTER_RADIUS; offset_y += 1) {
        for (var offset_x = -FILTER_RADIUS; offset_x <= FILTER_RADIUS; offset_x += 1) {
            let neighbor = load_history(
                vec2<i32>(id.xy) + vec2<i32>(offset_x, offset_y),
                dimensions,
            );
            if (neighbor.history_length == 0u || neighbor.flags != center.flags) {
                continue;
            }

            let neighbor_color = neighbor.radiance_and_weight.xyz;
            if (!finite_color(neighbor_color)) {
                continue;
            }
            let neighbor_luminance = luminance(neighbor_color);
            let luminance_delta = center_luminance - neighbor_luminance;
            let range_variance = max(
                center_variance + record_variance(neighbor),
                MIN_RANGE_VARIANCE,
            );
            let spatial_distance = f32(offset_x * offset_x + offset_y * offset_y);
            let spatial_weight = exp(-SPATIAL_FALLOFF * spatial_distance);
            let range_weight = exp(
                -(luminance_delta * luminance_delta) / (2.0 * range_variance),
            );
            let weight = spatial_weight * range_weight;
            if (finite_scalar(weight) && weight > 0.0) {
                weighted_color += neighbor_color * weight;
                total_weight += weight;
            }
        }
    }

    var filtered_color = center_color;
    if (finite_scalar(total_weight) && total_weight > 1e-8) {
        filtered_color = sanitize_color(weighted_color / total_weight);
    }
    output.radiance_and_weight = vec4<f32>(filtered_color, center.radiance_and_weight.w);
    final_accumulator[pixel] = output;
}
