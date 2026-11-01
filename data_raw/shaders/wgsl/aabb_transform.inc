fn transform_aabb_bounds(
    aabb_min: vec3<f32>,
    aabb_max: vec3<f32>,
    position: vec3<f32>,
    orientation: vec4<f32>,
    scale: vec3<f32>,
) -> array<vec3<f32>, 2> {
    var bounds = array<vec3<f32>, 2>(
        vec3<f32>(1e30, 1e30, 1e30),
        vec3<f32>(-1e30, -1e30, -1e30),
    );

    for (var corner_index = 0u; corner_index < 8u; corner_index++) {
        let local_corner = vec3<f32>(
            select(aabb_min.x, aabb_max.x, (corner_index & 1u) != 0u),
            select(aabb_min.y, aabb_max.y, (corner_index & 2u) != 0u),
            select(aabb_min.z, aabb_max.z, (corner_index & 4u) != 0u),
        );
        let world_corner = transform_vector(local_corner, position, orientation, scale);
        bounds[0] = min(bounds[0], world_corner);
        bounds[1] = max(bounds[1], world_corner);
    }

    return bounds;
}
