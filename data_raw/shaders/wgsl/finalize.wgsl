#import "common.inc"
#import "utils.inc"
#import "color_utils.inc"

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct FragmentOutput {
    @location(0) color: vec4<f32>,
};


@group(0) @binding(0)
var<uniform> constant_data: ConstantData;
struct Accumulator {
    radiance_and_weight: vec4<f32>,
    first_and_second_moment: vec2<f32>,
    history_length: u32,
    flags: u32,
};

@group(0) @binding(1)
var<storage, read> final_accumulator: array<Accumulator>;

@vertex
fn vs_main(@builtin(vertex_index) in_vertex_index: u32) -> VertexOutput {
    //only one triangle, exceeding the viewport size
    let uv = vec2<f32>(f32((in_vertex_index << 1u) & 2u), f32(in_vertex_index & 2u));
    let pos = vec4<f32>(uv * vec2<f32>(2., -2.) + vec2<f32>(-1., 1.), 0., 1.);

    var vertex_out: VertexOutput;
    vertex_out.clip_position = pos;
    vertex_out.uv = uv;
    return vertex_out;
}

@fragment
fn fs_main(v_in: VertexOutput) -> @location(0) vec4<f32> {
    let dimensions = vec2<u32>(u32(constant_data.screen_width), u32(constant_data.screen_height));
    let pixel = vec2<f32>(v_in.uv.x * constant_data.screen_width, v_in.uv.y * constant_data.screen_height);

    // The accumulator follows the active render resolution. Do not use the
    // compile-time default dimensions when the window or render scale changes.
    let data_dimensions = dimensions;
    let data_pixel = min(
        vec2<u32>(pixel),
        data_dimensions - vec2<u32>(1u),
    );
    let pixel_index = data_pixel.y * data_dimensions.x + data_pixel.x;

    let radiance = final_accumulator[pixel_index].radiance_and_weight.xyz;
    let finite_radiance = all(radiance == radiance)
        && all(abs(radiance) < vec3<f32>(65504.0));
    let out_color = vec4<f32>(select(vec3<f32>(0.0), radiance, finite_radiance), 1.0);
    return out_color;
}
