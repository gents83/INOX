#import "common.inc"
#import "packed_scene.inc"
#import "utils.inc"
#import "matrix_utils.inc"
#import "geom_utils.inc"
#import "wavefront_records.inc"
#import "wavefront_trace.inc"
#import "wavefront_surface.inc"

@group(0) @binding(0) var<uniform> constant_data: ConstantData;
@group(0) @binding(1) var<storage, read> scene_data: array<u32>;
@group(1) @binding(0) var<storage, read_write> surface_records: array<WavefrontSurfaceRecord>;
@group(1) @binding(1) var<storage, read_write> gbuffer_world: array<f32>;
@group(1) @binding(2) var<storage, read_write> gbuffer_material: array<f32>;

fn finite_scalar(value: f32) -> bool {
    return value == value && abs(value) < 65504.0;
}

fn finite_vector(value: vec3<f32>) -> bool {
    return all(value == value) && all(abs(value) < vec3<f32>(65504.0));
}

fn safe_normalize(value: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let length_squared = dot(value, value);
    return select(fallback, value * inverseSqrt(max(length_squared, MATH_EPSILON)),
        finite_scalar(length_squared) && length_squared > MATH_EPSILON);
}

fn write_empty(pixel: u32, offset: u32) {
    gbuffer_world[offset] = 0.0;
    gbuffer_world[offset + 1u] = 0.0;
    gbuffer_world[offset + 2u] = 0.0;
    gbuffer_world[offset + 3u] = 0.0;
    gbuffer_material[offset] = 0.0;
    gbuffer_material[offset + 1u] = 0.0;
    gbuffer_material[offset + 2u] = 1.0;
    gbuffer_material[offset + 3u] = 0.0;
    surface_records[pixel] = WavefrontSurfaceRecord(vec4<f32>(0.0), 0u, 0u, 0u, 0u);
}

@compute
@workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!packed_scene_valid()) { return; }
    let width = u32(constant_data.render_width);
    let height = u32(constant_data.render_height);
    if (id.x >= width || id.y >= height) { return; }
    let pixel = id.y * width + id.x;
    let offset = pixel * SIZE_OF_DATA_BUFFER_ELEMENT;
    if (pixel >= arrayLength(&surface_records)
        || offset > arrayLength(&gbuffer_world)
        || arrayLength(&gbuffer_world) - offset < SIZE_OF_DATA_BUFFER_ELEMENT
        || offset > arrayLength(&gbuffer_material)
        || arrayLength(&gbuffer_material) - offset < SIZE_OF_DATA_BUFFER_ELEMENT) { return; }

    let uv = (vec2<f32>(id.xy) + vec2<f32>(0.5))
        / vec2<f32>(f32(width), f32(height));
    let clip = vec4<f32>(uv.x * 2.0 - 1.0, (1.0 - uv.y) * 2.0 - 1.0, 1.0, 1.0);
    let world_h = constant_data.inverse_view_proj * clip;
    let camera = constant_data.inv_view[3].xyz;
    if (!finite_vector(camera) || !finite_scalar(world_h.w) || abs(world_h.w) <= MATH_EPSILON) {
        write_empty(pixel, offset);
        return;
    }
    let world_position = world_h.xyz / world_h.w;
    let direction = safe_normalize(world_position - camera, vec3<f32>(0.0, 0.0, -1.0));
    if (!finite_vector(world_position) || !finite_vector(direction)) {
        write_empty(pixel, offset);
        return;
    }

    let hit = trace_scene(camera, direction);
    if (hit.visibility_id == 0u) {
        write_empty(pixel, offset);
        return;
    }
    let surface = reconstruct_surface(hit);
    if (!surface.valid || !finite_vector(surface.position) || !finite_vector(surface.normal)) {
        write_empty(pixel, offset);
        return;
    }
    let normal_packed = pack2x16float(octahedral_mapping(surface.normal));
    gbuffer_world[offset] = surface.position.x;
    gbuffer_world[offset + 1u] = surface.position.y;
    gbuffer_world[offset + 2u] = surface.position.z;
    gbuffer_world[offset + 3u] = bitcast<f32>(normal_packed);
    gbuffer_material[offset] = f32(surface.material_id);
    gbuffer_material[offset + 1u] = 1.0;
    gbuffer_material[offset + 2u] = 1.0;
    gbuffer_material[offset + 3u] = 0.0;
    surface_records[pixel] = WavefrontSurfaceRecord(
        vec4<f32>(surface.position, 1.0),
        normal_packed,
        surface.material_id,
        surface.instance_id,
        1u,
    );
}
