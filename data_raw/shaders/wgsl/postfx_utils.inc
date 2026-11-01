const FXAA_SPAN_MAX: f32 = 8.0;
const FXAA_REDUCE_MUL: f32 = 1.0 / 8.0;
const FXAA_REDUCE_MIN: f32 = 1.0 / 128.0;

fn load_fxaa_texel(
    t: texture_2d<f32>,
    pixel: vec2<i32>,
    dimensions: vec2<f32>,
) -> vec3<f32> {
    let max_pixel = vec2<i32>(dimensions) - vec2<i32>(1);
    return textureLoad(t, clamp(pixel, vec2<i32>(0), max_pixel), 0).rgb;
}

fn fxaa_sample(t: texture_2d<f32>, position: vec2<f32>, dimensions: vec2<f32>) -> vec3<f32> {
    let texel_position = position - vec2<f32>(0.5);
    let base_pixel = vec2<i32>(floor(texel_position));
    let weight = fract(texel_position);
    let top_left = load_fxaa_texel(t, base_pixel, dimensions);
    if (all(weight == vec2<f32>(0.0))) {
        return top_left;
    }

    let top_right = load_fxaa_texel(t, base_pixel + vec2<i32>(1, 0), dimensions);
    let bottom_left = load_fxaa_texel(t, base_pixel + vec2<i32>(0, 1), dimensions);
    let bottom_right = load_fxaa_texel(t, base_pixel + vec2<i32>(1, 1), dimensions);
    let top = mix(top_left, top_right, weight.x);
    let bottom = mix(bottom_left, bottom_right, weight.x);
    return mix(top, bottom, weight.y);
}

fn fxaa(t: texture_2d<f32>, p: vec2<f32>, dimensions: vec2<f32>) -> vec3<f32> {
    let rgbNW = fxaa_sample(t, p + vec2<f32>(-1.0, -1.0), dimensions);
    let rgbNE = fxaa_sample(t, p + vec2<f32>(1.0, -1.0), dimensions);
    let rgbSW = fxaa_sample(t, p + vec2<f32>(-1.0, 1.0), dimensions);
    let rgbSE = fxaa_sample(t, p + vec2<f32>(1.0, 1.0), dimensions);
    let rgbM = fxaa_sample(t, p, dimensions);

    let luma = vec3<f32>(0.299, 0.587, 0.114);
    let lumaNW = dot(rgbNW, luma);
    let lumaNE = dot(rgbNE, luma);
    let lumaSW = dot(rgbSW, luma);
    let lumaSE = dot(rgbSE, luma);
    let lumaM = dot(rgbM, luma);

    var dir: vec2<f32>;
    dir.x = -(lumaNW + lumaNE - (lumaSW + lumaSE));
    dir.y = lumaNW + lumaSW - (lumaNE + lumaSE);
    let lumaSum = lumaNW + lumaNE + lumaSW + lumaSE;
    let dirReduce = max(lumaSum * (0.25 * FXAA_REDUCE_MUL), FXAA_REDUCE_MIN);
    let rcpDirMin = 1.0 / (min(abs(dir.x), abs(dir.y)) + dirReduce);
    dir = min(vec2<f32>(FXAA_SPAN_MAX), max(vec2<f32>(-FXAA_SPAN_MAX), dir * rcpDirMin));
    let rgbA = 0.5 * (
        fxaa_sample(t, p + dir * (1.0 / 3.0 - 0.5), dimensions)
        + fxaa_sample(t, p + dir * (2.0 / 3.0 - 0.5), dimensions)
    );

    let rgbB = rgbA * 0.5 + 0.25 * (
        fxaa_sample(t, p + dir * (0.0 / 3.0 - 0.5), dimensions)
        + fxaa_sample(t, p + dir * (3.0 / 3.0 - 0.5), dimensions)
    );
    let lumaB = dot(rgbB, luma);
    let lumaMin = min(lumaM, min(min(lumaNW, lumaNE), min(lumaSW, lumaSE)));
    let lumaMax = max(lumaM, max(max(lumaNW, lumaNE), max(lumaSW, lumaSE)));

    return select(rgbB, rgbA, lumaB < lumaMin || lumaB > lumaMax);
}
