#import "common.inc"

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
var<storage, read> direct_accumulator: array<Accumulator>;
@group(0) @binding(3)
var<storage, read> indirect_accumulator: array<Accumulator>;

fn sanitize_radiance(value: vec3<f32>) -> vec3<f32> {
    let finite = all(value == value) && all(abs(value) < vec3<f32>(65504.0));
    return select(vec3<f32>(0.0), clamp(value, vec3<f32>(0.0), vec3<f32>(65504.0)), finite);
}

@compute
@workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    // All producers allocate render-resolution accumulators. Keep that stride
    // here; output scaling is handled by the reconstruction pass.
    let width = u32(constant_data.render_width);
    let height = u32(constant_data.render_height);
    if (id.x >= width || id.y >= height) { return; }
    let pixel = id.y * width + id.x;
    let direct = direct_accumulator[pixel].radiance_and_weight.xyz;
    let indirect_record = indirect_accumulator[pixel];
    var indirect = vec3<f32>(0.0);
    var sampled_this_frame = false;
    if (indirect_record.history_length == constant_data.frame_serial
        && indirect_record.flags == constant_data.history_epoch) {
        indirect = sanitize_radiance(indirect_record.radiance_and_weight.xyz);
        sampled_this_frame = indirect_record.radiance_and_weight.w > 0.5;
    }
    // The direct accumulator already contains the explicit shadow-visibility
    // estimate. Multiplying it by hemisphere AO applies a second, unrelated
    // occlusion term and biases direct lighting low.
    let result = sanitize_radiance(direct + indirect);
    let luminance = dot(result, vec3<f32>(0.2126, 0.7152, 0.0722));
    final_accumulator[pixel].radiance_and_weight =
        vec4<f32>(result, select(0.0, 1.0, sampled_this_frame));
    final_accumulator[pixel].first_and_second_moment = vec2<f32>(luminance, luminance * luminance);
}
