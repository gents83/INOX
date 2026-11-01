use inox_bvh::GPUBVHNode;
use inox_math::{Mat4Ops, Matrix4};
use inox_render::{
    pack_meshlet_range, transform_bvh_bounds, unpack_meshlet_range, GPUInstance, GPULight,
    GPUMaterial, GPUMesh, GPUMeshlet, GPUTransform, GPUVertexIndices, GPUVertexPosition,
    GlobalBuffers, PackedLightAliasData, PackedSceneBuilder, PackedSceneHeader, PackedTableRange,
    SceneTableKind, GPULIGHT_SYNTHETIC_EMISSIVE_MARKER, INSTANCE_DATA_ID, PACKED_BUFFER_MAGIC,
    PACKED_BUFFER_VERSION, PACKED_LIGHT_ALIAS_CAPACITY, PACKED_LIGHT_ALIAS_FLAG_OVERFLOW,
    PACKED_SCENE_HEADER_WORDS,
};

#[test]
fn packed_scene_header_has_an_exact_word_addressable_layout() {
    assert_eq!(std::mem::size_of::<PackedSceneHeader>(), 208);
    assert_eq!(std::mem::size_of::<PackedSceneHeader>() / 4, 52);
    assert_eq!(std::mem::size_of::<PackedTableRange>(), 16);
}

#[test]
fn packed_scene_stores_aligned_ranges_for_each_table() {
    let mut builder = PackedSceneBuilder::new();
    builder.append_typed(SceneTableKind::Indices, &[1u32, 2, 3], 1);
    builder.append_words(SceneTableKind::Bvh, &[4, 5, 6, 7], 4);
    let scene = builder.finish();

    assert_eq!(scene.words()[0], PACKED_BUFFER_MAGIC);
    assert_eq!(scene.words()[1], PACKED_BUFFER_VERSION);
    assert_eq!(scene.range(SceneTableKind::Indices).count_words, 3);
    assert_eq!(scene.range(SceneTableKind::Bvh).offset_words % 4, 0);
    assert!(scene.validate().is_ok());
}

#[test]
fn packed_scene_rejects_ranges_that_overlap_header() {
    let mut builder = PackedSceneBuilder::new();
    builder.append_words(SceneTableKind::Indices, &[1, 2, 3, 4], 1);
    let mut scene = builder.finish();
    scene.words_mut()[4] = (PACKED_SCENE_HEADER_WORDS - 1) as u32;
    assert!(scene.validate().is_err());
}

#[test]
fn packed_scene_rejects_counts_that_are_not_stride_aligned() {
    let mut builder = PackedSceneBuilder::new();
    builder.append_words(SceneTableKind::Indices, &[1, 2, 3, 4], 2);
    let mut scene = builder.finish();
    scene.words_mut()[5] = 3;
    assert!(scene.validate().is_err());
}

#[test]
fn packed_scene_keeps_every_table_range_inside_the_payload() {
    let mut builder = PackedSceneBuilder::new();
    builder.append_words(SceneTableKind::Meshes, &[1, 2, 3, 4], 4);
    builder.append_words(SceneTableKind::Bvh, &[3, 4, 5, 6], 4);
    let mut scene = builder.finish();
    assert!(scene.validate().is_ok());

    for kind in [
        SceneTableKind::Indices,
        SceneTableKind::VertexPositions,
        SceneTableKind::VertexAttributes,
        SceneTableKind::Instances,
        SceneTableKind::Transforms,
        SceneTableKind::Meshes,
        SceneTableKind::Meshlets,
        SceneTableKind::Bvh,
        SceneTableKind::Materials,
        SceneTableKind::Textures,
        SceneTableKind::Lights,
        SceneTableKind::LightAliases,
    ] {
        let range = scene.range(kind);
        assert!(range.offset_words as usize + range.count_words as usize <= scene.words().len());
        assert!(range.count_words == 0 || range.stride_words > 0);
    }

    scene.words_mut()[2] = 4;
    assert!(scene.validate().is_err());
}

#[test]
fn instance_bounds_include_all_corners_under_rotation() {
    let node = GPUBVHNode {
        min: [0.0, 0.0, 0.0],
        max: [2.0, 1.0, 1.0],
        miss: -1,
        reference: 0,
    };
    let matrix = Matrix4::from_euler_angles(inox_math::Vector3::new(
        0.0,
        0.0,
        std::f32::consts::FRAC_PI_2,
    ));
    let bounds = transform_bvh_bounds(&node, matrix, 3);
    assert!((bounds.min().x + 1.0).abs() < 1e-5);
    assert!(bounds.min().y.abs() < 1e-5);
    assert!(bounds.max().x.abs() < 1e-5);
    assert!((bounds.max().y - 2.0).abs() < 1e-5);
    assert_eq!(bounds.index(), 3);
}

#[test]
fn packed_scene_rejects_overlapping_payload_ranges() {
    let mut builder = PackedSceneBuilder::new();
    builder.append_words(SceneTableKind::Meshes, &[1, 2, 3, 4], 1);
    builder.append_words(SceneTableKind::Bvh, &[5, 6, 7, 8], 1);
    let mut scene = builder.finish();
    let meshes = scene.range(SceneTableKind::Meshes);
    let bvh_base = 4 + SceneTableKind::Bvh as usize * 4;
    scene.words_mut()[bvh_base] = meshes.offset_words + 1;
    assert_eq!(scene.validate(), Err("packed scene table ranges overlap"));
}

#[test]
fn packed_meshlet_ranges_preserve_checked_offsets() {
    let packed = pack_meshlet_range(12, 34).unwrap();
    assert_eq!(unpack_meshlet_range(packed), (12, 34));
    assert!(pack_meshlet_range(34, 12).is_err());
    assert!(pack_meshlet_range(0, u16::MAX as usize + 1).is_err());
}

#[test]
fn light_alias_table_handles_empty_and_single_power() {
    let empty = PackedLightAliasData::from_powers(&[]);
    assert_eq!(empty.header().count, 0);
    assert_eq!(empty.words().len(), 4);

    let single = PackedLightAliasData::from_powers(&[3.0]);
    assert_eq!(single.header().count, 1);
    let record = single.record(0).unwrap();
    assert_eq!(record.alias_index, 0);
    assert_eq!(record.selection_probability, 1.0);
    assert_eq!(record.proposal_pdf, 1.0);
}

#[test]
fn light_alias_table_sanitizes_zero_nonfinite_and_marks_overflow() {
    let values = [0.0, f32::NAN, f32::INFINITY, 2.0, 1.0];
    let aliases = PackedLightAliasData::from_powers(&values);
    assert_eq!(aliases.header().count, values.len() as u32);
    assert!(aliases.record(3).unwrap().proposal_pdf > 0.0);
    assert_eq!(aliases.record(0).unwrap().proposal_pdf, 0.0);
    assert_eq!(aliases.record(1).unwrap().proposal_pdf, 0.0);
    assert_eq!(aliases.record(2).unwrap().proposal_pdf, 0.0);

    let oversized = PackedLightAliasData::from_powers(&vec![1.0; PACKED_LIGHT_ALIAS_CAPACITY + 1]);
    assert_eq!(
        oversized.header().count as usize,
        PACKED_LIGHT_ALIAS_CAPACITY
    );
    assert_ne!(
        oversized.header().flags & PACKED_LIGHT_ALIAS_FLAG_OVERFLOW,
        0
    );
}

#[test]
fn packed_scene_preserves_finite_representative_light_power() {
    let light = GPULight {
        position: [0.0, 1.0, 0.0],
        color: [1.0, 0.25, 0.1],
        intensity: 8.0,
        ..Default::default()
    };
    let power = light.sampling_power();
    assert!(power.is_finite() && power > 0.0);
    let aliases = PackedLightAliasData::from_lights(&[light]);
    assert_eq!(aliases.header().count, 1);
    assert!(aliases.record(0).unwrap().proposal_pdf > 0.0);
}

fn emissive_triangle_buffers() -> GlobalBuffers {
    let buffers = GlobalBuffers::default();
    buffers.buffer::<GPUMaterial>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMaterial {
            emissive_color: [2.0, 1.0, 0.5],
            emissive_strength: 3.0,
            ..Default::default()
        },
    );
    buffers.buffer::<GPUMesh>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMesh {
            vertices_position_offset: 0,
            material_index: 0,
            ..Default::default()
        },
    );
    buffers.buffer::<GPUMeshlet>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMeshlet {
            indices_offset: 0,
            indices_count: 3,
            bounding_sphere: [0.5, 0.5, 0.0, 1.0],
            ..Default::default()
        },
    );
    buffers
        .buffer::<GPUVertexIndices>()
        .write()
        .unwrap()
        .allocate(
            &inox_uid::generate_random_uid(),
            &[
                GPUVertexIndices(0),
                GPUVertexIndices(1),
                GPUVertexIndices(2),
            ],
        );
    buffers
        .buffer::<GPUVertexPosition>()
        .write()
        .unwrap()
        .allocate(
            &inox_uid::generate_random_uid(),
            &[
                GPUVertexPosition(0),
                GPUVertexPosition(1023 << 20),
                GPUVertexPosition(1023 << 10),
            ],
        );
    buffers
        .vector_with_id::<GPUInstance>(INSTANCE_DATA_ID)
        .write()
        .unwrap()
        .extend([
            GPUInstance {
                transform_id: 0,
                mesh_id: 0,
                meshlet_id: 0,
                command_id: 0,
            },
            GPUInstance {
                transform_id: 1,
                mesh_id: 0,
                meshlet_id: 0,
                command_id: 1,
            },
        ]);
    buffers.vector::<GPUTransform>().write().unwrap().extend([
        GPUTransform {
            orientation: [0.0, 0.0, 0.0, 1.0],
            position_scale_x: [0.0, 0.0, 0.0, 1.0],
            bb_min_scale_y: [0.0, 0.0, 0.0, 1.0],
            bb_max_scale_z: [1.0, 1.0, 0.0, 1.0],
        },
        GPUTransform {
            orientation: [0.0, 0.0, 0.0, 1.0],
            position_scale_x: [2.0, -1.0, 3.0, 1.0],
            bb_min_scale_y: [0.0, 0.0, 0.0, 1.0],
            bb_max_scale_z: [1.0, 1.0, 0.0, 1.0],
        },
    ]);
    buffers
}

#[test]
fn packed_synthetic_emissive_lights_sample_meshlet_surface_and_preserve_power() {
    let buffers = emissive_triangle_buffers();
    let packed = buffers.packed_scene_data();
    let light_range = packed.range(SceneTableKind::Lights);
    assert_eq!(light_range.stride_words, 16);
    assert_eq!(light_range.count_words, 8 * 16);
    let words = &packed.words()[light_range.offset_words as usize
        ..(light_range.offset_words + light_range.count_words) as usize];
    let (records, remainder) = words.as_chunks::<16>();
    assert!(
        remainder.is_empty(),
        "light table contains a partial record"
    );
    let records = records.to_vec();

    let repeated = buffers.packed_scene_data();
    let repeated_range = repeated.range(SceneTableKind::Lights);
    let repeated_words = &repeated.words()[repeated_range.offset_words as usize
        ..(repeated_range.offset_words + repeated_range.count_words) as usize];
    assert_eq!(
        words, repeated_words,
        "representative records must be stable"
    );

    let color = [2.0, 1.0, 0.5];
    let luminance = color[0] * 0.2126 + color[1] * 0.7152 + color[2] * 0.0722;
    let legacy_intensity = 3.0
        * luminance
        * (std::f32::consts::PI * 1.0f32.powi(2)).max(0.01)
        * 4.0
        * std::f32::consts::PI;
    let legacy_power = GPULight {
        color,
        intensity: legacy_intensity,
        ..Default::default()
    }
    .sampling_power();
    let quantization_tolerance = 1.0 / 1023.0 + 1.0e-5;
    let mut source_counts = [0usize; 2];
    let mut source_powers = [0.0f32; 2];

    for record in records {
        let source = record[14] as usize;
        assert!(source < source_counts.len());
        assert_eq!(record[15], GPULIGHT_SYNTHETIC_EMISSIVE_MARKER);
        source_counts[source] += 1;

        let position = [record[0], record[1], record[2]].map(f32::from_bits);
        assert!(position.iter().all(|value| value.is_finite()));
        let base = if source == 0 {
            [0.0, 0.0, 0.0]
        } else {
            [2.0, -1.0, 3.0]
        };
        let local = std::array::from_fn::<_, 3, _>(|axis| position[axis] - base[axis]);
        assert!(local[0] >= -quantization_tolerance && local[0] <= 1.0 + quantization_tolerance);
        assert!(local[1] >= -quantization_tolerance && local[1] <= 1.0 + quantization_tolerance);
        assert!(local[2].abs() <= quantization_tolerance);
        assert!(local[0] + local[1] <= 1.0 + 2.0 * quantization_tolerance);

        let intensity = f32::from_bits(record[7]);
        let record_color = [record[8], record[9], record[10]].map(f32::from_bits);
        let record_luminance =
            record_color[0] * 0.2126 + record_color[1] * 0.7152 + record_color[2] * 0.0722;
        source_powers[source] += intensity * record_luminance;
    }

    assert_eq!(source_counts, [4, 4]);
    for (source, summed_power) in source_powers.into_iter().enumerate() {
        let relative_error = ((summed_power - legacy_power) / legacy_power).abs();
        assert!(
            relative_error <= 1.0e-4,
            "source {source} representative power differs from its legacy single-point power: {summed_power} vs {legacy_power}"
        );
    }
}

#[test]
fn packed_synthetic_emissive_light_records_source_instance() {
    assert_eq!(std::mem::size_of::<GPULight>() / 4, 16);
    let buffers = GlobalBuffers::default();
    buffers.buffer::<GPUMaterial>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMaterial {
            emissive_color: [2.0, 1.0, 0.5],
            emissive_strength: 3.0,
            ..Default::default()
        },
    );
    buffers.buffer::<GPUMesh>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMesh {
            material_index: 0,
            ..Default::default()
        },
    );
    buffers.buffer::<GPUMeshlet>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPUMeshlet {
            bounding_sphere: [0.0, 0.0, 0.0, 1.0],
            ..Default::default()
        },
    );
    buffers
        .vector_with_id::<GPUInstance>(INSTANCE_DATA_ID)
        .write()
        .unwrap()
        .extend([
            GPUInstance {
                transform_id: 0,
                mesh_id: 0,
                meshlet_id: 0,
                command_id: 0,
            },
            GPUInstance {
                transform_id: 0,
                mesh_id: 0,
                meshlet_id: 0,
                command_id: 1,
            },
        ]);
    buffers
        .vector::<GPUTransform>()
        .write()
        .unwrap()
        .push(GPUTransform {
            orientation: [0.0, 0.0, 0.0, 1.0],
            position_scale_x: [0.0, 0.0, 0.0, 1.0],
            bb_min_scale_y: [0.0, 0.0, 0.0, 1.0],
            bb_max_scale_z: [1.0, 1.0, 1.0, 1.0],
        });

    // Simulate an ordinary light that reuses padding bits; packing must clear
    // the synthetic marker rather than confusing it with a mesh emitter.
    buffers.buffer::<GPULight>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPULight {
            _padding1: f32::from_bits(77),
            _padding2: f32::from_bits(GPULIGHT_SYNTHETIC_EMISSIVE_MARKER),
            ..Default::default()
        },
    );

    let packed = buffers.packed_scene_data();
    let range = packed.range(SceneTableKind::Lights);
    assert_eq!(range.count_words, 3 * 16);
    let words = &packed.words()[range.offset_words as usize..];
    assert_eq!(
        &words[14..16],
        &[0, 0],
        "ordinary point lights are unmarked"
    );
    assert_eq!(words[16 + 14], 0);
    assert_eq!(words[16 + 15], GPULIGHT_SYNTHETIC_EMISSIVE_MARKER);
    assert_eq!(
        words[32 + 14],
        1,
        "second emitter retains its source instance ID"
    );
    assert_eq!(words[32 + 15], GPULIGHT_SYNTHETIC_EMISSIVE_MARKER);
}

#[test]
fn packed_synthetic_emissive_representatives_respect_alias_capacity() {
    const EMISSIVE_INSTANCE_COUNT: usize = 257;

    let buffers = emissive_triangle_buffers();
    let instances = buffers.vector_with_id::<GPUInstance>(INSTANCE_DATA_ID);
    let mut instances = instances.write().unwrap();
    instances.clear();
    instances.extend(
        (0..EMISSIVE_INSTANCE_COUNT).map(|instance_index| GPUInstance {
            transform_id: 0,
            mesh_id: 0,
            meshlet_id: 0,
            command_id: instance_index as i32,
        }),
    );
    drop(instances);

    let ordinary_position = [17.0, 19.0, 23.0];
    buffers.buffer::<GPULight>().write().unwrap().push(
        &inox_uid::generate_random_uid(),
        GPULight {
            position: ordinary_position,
            color: [1.0, 0.5, 0.25],
            intensity: 2.0,
            ..Default::default()
        },
    );

    let packed = buffers.packed_scene_data();
    let light_range = packed.range(SceneTableKind::Lights);
    assert_eq!(light_range.stride_words, 16);
    assert_eq!(
        light_range.count_words as usize,
        PACKED_LIGHT_ALIAS_CAPACITY * 16
    );
    let light_words = &packed.words()[light_range.offset_words as usize
        ..(light_range.offset_words + light_range.count_words) as usize];
    let mut representative_counts = vec![0usize; EMISSIVE_INSTANCE_COUNT];

    let (light_records, remainder) = light_words.as_chunks::<16>();
    assert!(
        remainder.is_empty(),
        "light table contains a partial record"
    );
    for (record_index, record) in light_records.iter().enumerate() {
        if record_index == 0 {
            assert_eq!(
                &record[..3],
                &ordinary_position.map(f32::to_bits),
                "ordinary light remains first"
            );
            assert_eq!(&record[14..16], &[0, 0], "ordinary light is unmarked");
            continue;
        }

        assert_eq!(record[15], GPULIGHT_SYNTHETIC_EMISSIVE_MARKER);
        let source_instance = record[14] as usize;
        assert!(source_instance < EMISSIVE_INSTANCE_COUNT);
        representative_counts[source_instance] += 1;
    }

    for (instance, count) in representative_counts.into_iter().enumerate() {
        assert!(
            (1..=4).contains(&count),
            "emissive instance {instance} has {count} representatives"
        );
    }

    let alias_range = packed.range(SceneTableKind::LightAliases);
    let alias_words = &packed.words()[alias_range.offset_words as usize
        ..(alias_range.offset_words + alias_range.count_words) as usize];
    assert_eq!(alias_words[1] as usize, PACKED_LIGHT_ALIAS_CAPACITY);
    assert_eq!(
        alias_words[2] & PACKED_LIGHT_ALIAS_FLAG_OVERFLOW,
        0,
        "alias table is not overflowed"
    );
}

#[test]
fn packed_synthetic_emissive_transform_preserves_representative_order() {
    let buffers = emissive_triangle_buffers();
    let before = buffers.packed_scene_data();
    let before_range = before.range(SceneTableKind::Lights);
    let before_words = &before.words()[before_range.offset_words as usize
        ..(before_range.offset_words + before_range.count_words) as usize];
    let (before_chunks, remainder) = before_words.as_chunks::<16>();
    assert!(
        remainder.is_empty(),
        "light table contains a partial record"
    );
    let before_records = before_chunks
        .iter()
        .map(|record| {
            (
                [record[0], record[1], record[2]].map(f32::from_bits),
                record[14],
                record[15],
            )
        })
        .collect::<Vec<_>>();

    let delta = [3.0, 4.0, -7.0];
    {
        let transforms = buffers.vector::<GPUTransform>();
        let mut transforms = transforms.write().unwrap();
        for (axis, offset) in delta.into_iter().enumerate() {
            transforms[1].position_scale_x[axis] += offset;
        }
    }

    let after = buffers.packed_scene_data();
    let after_range = after.range(SceneTableKind::Lights);
    assert_eq!(before_range.count_words, after_range.count_words);
    let after_words = &after.words()[after_range.offset_words as usize
        ..(after_range.offset_words + after_range.count_words) as usize];
    let (after_chunks, remainder) = after_words.as_chunks::<16>();
    assert!(
        remainder.is_empty(),
        "light table contains a partial record"
    );
    let after_records = after_chunks
        .iter()
        .map(|record| {
            (
                [record[0], record[1], record[2]].map(f32::from_bits),
                record[14],
                record[15],
            )
        })
        .collect::<Vec<_>>();

    assert_eq!(before_records.len(), 8);
    assert_eq!(
        before_records
            .iter()
            .map(|record| record.1)
            .collect::<Vec<_>>(),
        [0, 0, 0, 0, 1, 1, 1, 1],
        "representatives retain per-source order"
    );
    assert_eq!(
        after_records
            .iter()
            .map(|record| record.1)
            .collect::<Vec<_>>(),
        [0, 0, 0, 0, 1, 1, 1, 1],
        "a transform-only update must preserve light IDs"
    );

    for (index, (before, after)) in before_records.iter().zip(&after_records).enumerate() {
        assert_eq!(before.1, after.1, "source marker at representative {index}");
        assert_eq!(before.2, GPULIGHT_SYNTHETIC_EMISSIVE_MARKER);
        assert_eq!(after.2, before.2);
        for (axis, delta_axis) in delta.iter().enumerate() {
            let expected = if before.1 == 0 { 0.0 } else { *delta_axis };
            assert!(
                (after.0[axis] - before.0[axis] - expected).abs() < 2.0e-6,
                "representative {index} axis {axis} did not follow transform delta"
            );
        }
    }
}

#[test]
fn packed_scene_validates_light_alias_header_and_range() {
    let aliases = PackedLightAliasData::from_powers(&[1.0, 2.0, 4.0]);
    let mut builder = PackedSceneBuilder::new();
    builder.append_light_aliases(&aliases);
    let scene = builder.finish();
    assert_eq!(
        scene.range(SceneTableKind::LightAliases).count_words,
        aliases.words().len() as u32
    );
    assert!(scene.validate().is_ok());
}

#[test]
fn packed_scene_rejects_alias_indices_outside_the_table() {
    let aliases = PackedLightAliasData::from_powers(&[1.0, 2.0]);
    let mut builder = PackedSceneBuilder::new();
    builder.append_light_aliases(&aliases);
    let mut scene = builder.finish();
    let offset = scene.range(SceneTableKind::LightAliases).offset_words as usize;
    scene.words_mut()[offset + 4] = 2;
    assert_eq!(
        scene.validate(),
        Err("packed light alias record is invalid")
    );
}

#[test]
fn packed_scene_rejects_nonfinite_or_out_of_range_alias_probabilities() {
    for (word_offset, value) in [(5, f32::NAN.to_bits()), (6, 2.0f32.to_bits())] {
        let aliases = PackedLightAliasData::from_powers(&[1.0, 2.0]);
        let mut builder = PackedSceneBuilder::new();
        builder.append_light_aliases(&aliases);
        let mut scene = builder.finish();
        let offset = scene.range(SceneTableKind::LightAliases).offset_words as usize;
        scene.words_mut()[offset + word_offset] = value;
        assert_eq!(
            scene.validate(),
            Err("packed light alias record is invalid")
        );
    }
}
