const WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT: u32 = 8u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT: u32 = MAX_NUM_MATERIALS + 1u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE: u32 = 12u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_MISS: u32 = 1u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_INVALID_MATERIAL: u32 = 2u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_TERMINAL: u32 = 3u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_REJECTED: u32 = 4u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_CONTINUED: u32 = 5u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_QUEUE_DROPPED: u32 = 6u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_SAMPLES: u32 = 7u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_OCCLUDED: u32 = 8u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_VISIBLE: u32 = 9u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_CONTRIBUTIONS: u32 = 10u;
const WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_LUMINANCE: u32 = 11u;

fn record_wavefront_bounce_diagnostic(
    bounce: u32,
    material_bucket: u32,
    metric: u32,
    value: u32,
) {
    if ((constant_data.flags & CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS) == 0u
        || bounce == 0u || bounce > WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT
        || material_bucket >= WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT
        || metric >= WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE) {
        return;
    }
    let index = ((bounce - 1u) * WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT
        + material_bucket) * WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE + metric;
    if (index < arrayLength(&wavefront_bounce_diagnostics)) {
        atomicAdd(&wavefront_bounce_diagnostics[index], value);
    }
}

fn record_wavefront_bounce_nee_luminance(bounce: u32, material_id: u32, value: vec3<f32>) {
    let luminance = dot(value, vec3<f32>(0.2126, 0.7152, 0.0722));
    if (luminance != luminance || abs(luminance) >= 65504.0 || luminance < 0.0) { return; }
    if ((constant_data.flags & CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS) == 0u
        || bounce == 0u || bounce > WAVEFRONT_BOUNCE_DIAGNOSTIC_BOUNCE_COUNT
        || material_id >= MAX_NUM_MATERIALS) {
        return;
    }
    let index = ((bounce - 1u) * WAVEFRONT_BOUNCE_DIAGNOSTIC_MATERIAL_BUCKET_COUNT
        + material_id) * WAVEFRONT_BOUNCE_DIAGNOSTIC_COUNTER_STRIDE
        + WAVEFRONT_BOUNCE_DIAGNOSTIC_NEE_LUMINANCE;
    if (index < arrayLength(&wavefront_bounce_diagnostics)) {
        let quantized = u32(round(clamp(luminance, 0.0, 1.0) * 256.0));
        atomicMax(&wavefront_bounce_diagnostics[index], quantized);
    }
}
