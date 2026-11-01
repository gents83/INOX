const WAVEFRONT_RAY_QUEUE_RECORD_STRIDE_WORDS: u32 = 16u;
const WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS: u32 = 8u;
const RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED: u32 = 1u;
const RAY_FLAG_SECONDARY_NEE_ESTIMATED: u32 = 2u;
const GPULIGHT_SYNTHETIC_EMISSIVE_MARKER: u32 = 0x5746454du;
const WAVEFRONT_HIT_RECORD_STRIDE_WORDS: u32 = 8u;
const WAVEFRONT_ACCUMULATION_RECORD_STRIDE_WORDS: u32 = 8u;
const WAVEFRONT_RESERVOIR_RECORD_STRIDE_WORDS: u32 = 8u;
const WAVEFRONT_AO_RECORD_STRIDE_WORDS: u32 = 4u;
const WAVEFRONT_TRANSPARENT_HIT_RECORD_STRIDE_WORDS: u32 = 10u;
const WAVEFRONT_DISPATCH_ARGS_STRIDE_WORDS: u32 = 3u;
const WAVEFRONT_QUEUE_HEADER_STRIDE_WORDS: u32 = 6u;
const PACKED_LIGHT_ALIAS_VERSION: u32 = 1u;
const PACKED_LIGHT_ALIAS_HEADER_WORDS: u32 = 4u;
const PACKED_LIGHT_ALIAS_RECORD_STRIDE_WORDS: u32 = 4u;
const PACKED_LIGHT_ALIAS_FLAG_OVERFLOW: u32 = 1u;

struct WavefrontRay {
    origin_and_t_min: vec4<f32>,
    direction_and_t_max: vec4<f32>,
    throughput: vec4<f32>,
    pixel_index: u32,
    bounce: u32,
    flags: u32,
    sample_index: u32,
};

struct WavefrontQueueHeader {
    version: u32,
    count: atomic<u32>,
    capacity: u32,
    overflowed: atomic<u32>,
    requested_capacity: u32,
    dropped_records: atomic<u32>,
};

struct WavefrontDispatchArgs {
    x: u32,
    y: u32,
    z: u32,
};

struct WavefrontHit {
    distance: f32,
    visibility_id: u32,
    instance_id: u32,
    primitive_id: u32,
    barycentric: vec2<f32>,
    ray_index: u32,
    meshlet_index: u32,
};

struct WavefrontSecondaryNee {
    origin: vec3<f32>,
    normal_packed: u32,
    path_throughput: vec3<f32>,
    frame_token: u32,
};

struct WavefrontSurfaceRecord {
    position: vec4<f32>,
    normal_packed: u32,
    material_id: u32,
    instance_id: u32,
    flags: u32,
};
