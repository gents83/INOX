struct SurfaceHit {
    position: vec3<f32>,
    normal: vec3<f32>,
    material_id: u32,
    instance_id: u32,
    valid: bool,
};

fn reconstruct_surface(hit: WavefrontHit) -> SurfaceHit {
    if (hit.visibility_id == 0u || !scene_index_valid(3u, hit.instance_id, 4u)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }
    let instance_base = table_offset(3u) + hit.instance_id * 4u;
    let transform_id = scene_data[instance_base];
    let mesh_id = scene_data[instance_base + 1u];
    if (!scene_index_valid(4u, transform_id, 16u) || !scene_index_valid(5u, mesh_id, 16u)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }
    let mesh = load_mesh(mesh_id);
    if (!mesh.valid || !scene_index_valid(6u, hit.meshlet_index, 20u)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }
    let meshlet_base = table_offset(6u) + hit.meshlet_index * 20u;
    let indices_offset = scene_data[meshlet_base + 1u];
    let indices_count = scene_data[meshlet_base + 2u];
    if (indices_count < 3u || (indices_count % 3u) != 0u
        || hit.primitive_id >= indices_count / 3u
        || !range_has_indexed_words(0u, indices_offset, hit.primitive_id, 3u, 3u)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }
    let index_base = table_offset(0u) + indices_offset + hit.primitive_id * 3u;
    let i0 = scene_data[index_base];
    let i1 = scene_data[index_base + 1u];
    let i2 = scene_data[index_base + 2u];
    if (!range_has_words_at(1u, mesh.vertices_position_offset, i0, 1u)
        || !range_has_words_at(1u, mesh.vertices_position_offset, i1, 1u)
        || !range_has_words_at(1u, mesh.vertices_position_offset, i2, 1u)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }

    let transform_base = table_offset(4u) + transform_id * 16u;
    let orientation = vec4<f32>(
        load_scene_f32(transform_base), load_scene_f32(transform_base + 1u),
        load_scene_f32(transform_base + 2u), load_scene_f32(transform_base + 3u),
    );
    let position = vec3<f32>(
        load_scene_f32(transform_base + 4u),
        load_scene_f32(transform_base + 5u),
        load_scene_f32(transform_base + 6u),
    );
    let bb_min = vec3<f32>(
        load_scene_f32(transform_base + 8u),
        load_scene_f32(transform_base + 9u),
        load_scene_f32(transform_base + 10u),
    );
    let bb_max = vec3<f32>(
        load_scene_f32(transform_base + 12u),
        load_scene_f32(transform_base + 13u),
        load_scene_f32(transform_base + 14u),
    );
    let scale = vec3<f32>(
        load_scene_f32(transform_base + 7u),
        load_scene_f32(transform_base + 11u),
        load_scene_f32(transform_base + 15u),
    );
    let mesh_base = table_offset(5u) + mesh_id * 16u;
    let vertex_offset = scene_data[mesh_base];
    if (!finite_vector(position) || !finite_vector(scale)
        || !finite_vector(orientation.xyz) || !finite_vector(bb_min) || !finite_vector(bb_max)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }
    let size = abs(bb_max - bb_min);
    let p0 = bb_min + unpack_unorm_to_3_f32(scene_data[table_offset(1u) + vertex_offset + i0]) * size;
    let p1 = bb_min + unpack_unorm_to_3_f32(scene_data[table_offset(1u) + vertex_offset + i1]) * size;
    let p2 = bb_min + unpack_unorm_to_3_f32(scene_data[table_offset(1u) + vertex_offset + i2]) * size;
    let w0 = transform_vector(p0, position, orientation, scale);
    let w1 = transform_vector(p1, position, orientation, scale);
    let w2 = transform_vector(p2, position, orientation, scale);
    let barycentric = hit.barycentric;
    let hit_position = w0 * (1.0 - barycentric.x - barycentric.y)
        + w1 * barycentric.x + w2 * barycentric.y;
    let face_normal = cross(w1 - w0, w2 - w0);
    let face_length_squared = dot(face_normal, face_normal);
    let material_id_signed = mesh.material_index;
    if (!finite_vector(hit_position) || !finite_scalar(face_length_squared)
        || face_length_squared <= MATH_EPSILON || material_id_signed < 0
        || !scene_index_valid(8u, u32(material_id_signed), 48u)) {
        return SurfaceHit(vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0), 0u, hit.instance_id, false);
    }
    return SurfaceHit(
        hit_position,
        safe_normalize(face_normal, vec3<f32>(0.0, 1.0, 0.0)),
        u32(material_id_signed),
        hit.instance_id,
        true,
    );
}

