#import "../../../../data_raw/shaders/wgsl/matrix_utils.inc"
#import "../../../../data_raw/shaders/wgsl/aabb_transform.inc"

@group(0) @binding(0)
var<storage, read_write> results: array<vec4<f32>>;

@compute @workgroup_size(1)
fn main() {
    let position = vec3<f32>(1.25, -2.0, 0.75);
    let orientation = vec4<f32>(0.0, 0.0, 0.70710678118, 0.70710678118);
    let scale = vec3<f32>(2.0, 3.0, 0.5);
    let local_point = vec3<f32>(1.0, 2.0, -1.0);
    let rotation = matrix_from_orientation(orientation);
    let model = transform_matrix(position, orientation, scale);
    let inverse_model = matrix_inverse(model);
    let transposed_model = matrix_transpose(model);

    results[0] = vec4<f32>(rotate_vector(local_point, orientation), 0.0);
    results[1] = vec4<f32>(transform_vector(local_point, position, orientation, scale), 1.0);
    results[2] = model * vec4<f32>(local_point, 1.0);
    results[3] = inverse_model * results[2];
    for (var column = 0u; column < 4u; column++) {
        results[4u + column] = rotation[column];
        results[8u + column] = model[column];
        results[12u + column] = inverse_model[column];
        results[16u + column] = transposed_model[column];
    }

    let bounds_position = vec3<f32>(-0.4, 1.3, -2.1);
    let bounds_orientation = vec4<f32>(0.3, -0.4, 0.2, 0.842614977);
    let bounds_scale = vec3<f32>(2.0, 0.7, 1.4);
    let local_min = vec3<f32>(-1.3, -0.5, -2.0);
    let local_max = vec3<f32>(0.8, 1.6, 0.6);
    let bounds = transform_aabb_bounds(
        local_min,
        local_max,
        bounds_position,
        bounds_orientation,
        bounds_scale,
    );
    results[20] = vec4<f32>(bounds[0], 0.0);
    results[21] = vec4<f32>(bounds[1], 0.0);
}
