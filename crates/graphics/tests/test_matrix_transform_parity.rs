#![cfg(not(target_arch = "wasm32"))]

use std::{borrow::Cow, path::PathBuf, sync::Arc, time::Duration};

use futures::executor::block_on;
use inox_binarizer::ShaderCompiler;
use inox_math::{Mat4Ops, Matrix4, Quat, Quaternion, Vector3, Vector4};
use inox_messenger::MessageHub;
use inox_platform::PLATFORM_TYPE_WEB;
use inox_render::RenderContext;
use inox_resources::SharedData;

const RESULT_VECTOR_COUNT: usize = 22;
const TOLERANCE: f32 = 1.0e-4;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/test_matrix_transform_parity.wgsl")
}

fn production_fixture_source() -> String {
    let path = fixture_path();
    let source = std::fs::read_to_string(&path).expect("read matrix parity WGSL fixture");
    ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::preprocess_wgsl_source(&path, source)
        .expect("preprocess fixture with production WGSL includes")
}

fn dispatch_fixture() -> Option<Vec<[f32; 4]>> {
    let Some(context) = block_on(RenderContext::create_headless(
        Arc::new(SharedData::default()),
        Arc::new(MessageHub::default()),
    )) else {
        eprintln!("SKIPPED: matrix transform parity requires a native WebGPU adapter");
        return None;
    };
    let device = &context.webgpu.device;
    let queue = &context.webgpu.queue;
    let shader_source = production_fixture_source();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production matrix transform parity fixture"),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(shader_source)),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("production matrix transform parity pipeline"),
        layout: None,
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let result_size = (RESULT_VECTOR_COUNT * std::mem::size_of::<[f32; 4]>()) as u64;
    let result_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("matrix transform parity results"),
        size: result_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("matrix transform parity bind group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: result_buffer.as_entire_binding(),
        }],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("matrix transform parity encoder"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("matrix transform parity pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("matrix transform parity readback"),
        size: result_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_buffer_to_buffer(&result_buffer, 0, &readback, 0, result_size);
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("matrix transform parity submission completes");

    let slice = readback.slice(..);
    let mapped_status = Arc::new(std::sync::Mutex::new(None));
    let callback_status = mapped_status.clone();
    slice.map_async(wgpu::MapMode::Read, move |status| {
        *callback_status.lock().unwrap() = Some(status);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("matrix transform parity readback mapping completes");
    assert!(matches!(*mapped_status.lock().unwrap(), Some(Ok(()))));
    let mapped = slice
        .get_mapped_range()
        .expect("matrix transform parity results map");
    let results = mapped
        .chunks_exact(16)
        .map(|bytes| {
            std::array::from_fn(|component| {
                f32::from_ne_bytes(bytes[component * 4..component * 4 + 4].try_into().unwrap())
            })
        })
        .collect();
    drop(mapped);
    readback.unmap();
    Some(results)
}

fn assert_vec4_close(actual: [f32; 4], expected: [f32; 4], description: &str) {
    for (component, (actual, expected)) in actual.into_iter().zip(expected).enumerate() {
        assert!(
            (actual - expected).abs() <= TOLERANCE,
            "{description} component {component}: expected {expected}, got {actual}"
        );
    }
}

fn matrix_columns(matrix: Matrix4) -> [[f32; 4]; 4] {
    [
        [matrix.x.x, matrix.x.y, matrix.x.z, matrix.x.w],
        [matrix.y.x, matrix.y.y, matrix.y.z, matrix.y.w],
        [matrix.z.x, matrix.z.y, matrix.z.z, matrix.z.w],
        [matrix.w.x, matrix.w.y, matrix.w.z, matrix.w.w],
    ]
}

fn transposed_columns(matrix: Matrix4) -> [[f32; 4]; 4] {
    [
        [matrix.x.x, matrix.y.x, matrix.z.x, matrix.w.x],
        [matrix.x.y, matrix.y.y, matrix.z.y, matrix.w.y],
        [matrix.x.z, matrix.y.z, matrix.z.z, matrix.w.z],
        [matrix.x.w, matrix.y.w, matrix.z.w, matrix.w.w],
    ]
}

fn vector4(vector: Vector3, w: f32) -> [f32; 4] {
    [vector.x, vector.y, vector.z, w]
}

#[test]
#[ignore = "requires a native WebGPU adapter"]
fn production_matrix_helpers_match_rust_matrix4() {
    let results =
        dispatch_fixture().expect("matrix transform parity requires a native WebGPU adapter");
    let position = Vector3::new(1.25, -2.0, 0.75);
    let orientation = Quaternion::new(
        std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    );
    let scale = Vector3::new(2.0, 3.0, 0.5);
    let local_point = Vector3::new(1.0, 2.0, -1.0);
    let rotation = Matrix4::from(orientation);
    let model = Matrix4::from_translation_orientation_scale(position, orientation, scale);
    let inverse = model
        .try_inverse()
        .expect("nonuniform TRS matrix is invertible");

    assert_vec4_close(
        results[0],
        vector4(orientation.transform_vector(local_point), 0.0),
        "rotate_vector parity",
    );
    let transformed_point = model * Vector4::new(local_point.x, local_point.y, local_point.z, 1.0);
    assert_vec4_close(
        results[1],
        [
            transformed_point.x,
            transformed_point.y,
            transformed_point.z,
            1.0,
        ],
        "transform_vector must apply T*R*S to column vectors",
    );
    assert_vec4_close(
        results[2],
        [
            transformed_point.x,
            transformed_point.y,
            transformed_point.z,
            transformed_point.w,
        ],
        "transform_matrix parity",
    );
    assert_vec4_close(
        results[3],
        [local_point.x, local_point.y, local_point.z, 1.0],
        "matrix_inverse round-trip",
    );

    for (index, expected) in matrix_columns(rotation).into_iter().enumerate() {
        assert_vec4_close(
            results[4 + index],
            expected,
            "matrix_from_orientation parity",
        );
    }
    for (index, expected) in matrix_columns(model).into_iter().enumerate() {
        assert_vec4_close(
            results[8 + index],
            expected,
            "transform_matrix columns parity",
        );
    }
    for (index, expected) in matrix_columns(inverse).into_iter().enumerate() {
        assert_vec4_close(results[12 + index], expected, "matrix_inverse parity");
    }
    for (index, expected) in transposed_columns(model).into_iter().enumerate() {
        assert_vec4_close(results[16 + index], expected, "matrix_transpose parity");
    }
}

fn transformed_bounds_from_rust() -> (Vector3, Vector3, [Vector3; 8]) {
    let position = Vector3::new(-0.4, 1.3, -2.1);
    let orientation = Quaternion::new(0.842614977, 0.3, -0.4, 0.2);
    let scale = Vector3::new(2.0, 0.7, 1.4);
    let local_min = Vector3::new(-1.3, -0.5, -2.0);
    let local_max = Vector3::new(0.8, 1.6, 0.6);
    let model = Matrix4::from_translation_orientation_scale(position, orientation, scale);
    let corners = std::array::from_fn(|index| {
        let local = Vector3::new(
            if index & 1 == 0 {
                local_min.x
            } else {
                local_max.x
            },
            if index & 2 == 0 {
                local_min.y
            } else {
                local_max.y
            },
            if index & 4 == 0 {
                local_min.z
            } else {
                local_max.z
            },
        );
        let transformed = model * Vector4::new(local.x, local.y, local.z, 1.0);
        Vector3::new(
            transformed.x / transformed.w,
            transformed.y / transformed.w,
            transformed.z / transformed.w,
        )
    });
    let mut world_min = corners[0];
    let mut world_max = corners[0];
    for corner in corners.iter().skip(1) {
        world_min.x = world_min.x.min(corner.x);
        world_min.y = world_min.y.min(corner.y);
        world_min.z = world_min.z.min(corner.z);
        world_max.x = world_max.x.max(corner.x);
        world_max.y = world_max.y.max(corner.y);
        world_max.z = world_max.z.max(corner.z);
    }
    (world_min, world_max, corners)
}

#[test]
#[ignore = "requires a native WebGPU adapter"]
fn culling_bounds_contain_all_eight_transformed_aabb_corners() {
    let results = dispatch_fixture().expect("AABB bounds parity requires a native WebGPU adapter");
    let gpu_min = Vector3::new(results[20][0], results[20][1], results[20][2]);
    let gpu_max = Vector3::new(results[21][0], results[21][1], results[21][2]);
    let (expected_min, expected_max, corners) = transformed_bounds_from_rust();

    for (corner_index, corner) in corners.iter().enumerate() {
        assert!(
            corner.x >= gpu_min.x - TOLERANCE
                && corner.y >= gpu_min.y - TOLERANCE
                && corner.z >= gpu_min.z - TOLERANCE
                && corner.x <= gpu_max.x + TOLERANCE
                && corner.y <= gpu_max.y + TOLERANCE
                && corner.z <= gpu_max.z + TOLERANCE,
            "GPU bounds [{gpu_min:?}, {gpu_max:?}] exclude Rust-transformed AABB corner {corner_index}: {corner:?}"
        );
    }
    assert_vec4_close(
        results[20],
        vector4(expected_min, 0.0),
        "all-corner transformed AABB minimum",
    );
    assert_vec4_close(
        results[21],
        vector4(expected_max, 0.0),
        "all-corner transformed AABB maximum",
    );
}

#[test]
fn production_culling_uses_the_tested_aabb_helper() {
    let shader_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data_raw/shaders/wgsl");
    let culling_path = shader_root.join("compute_culling.wgsl");
    let culling_source =
        std::fs::read_to_string(&culling_path).expect("read production culling shader");
    let fixture_source =
        std::fs::read_to_string(fixture_path()).expect("read parity fixture source");

    assert!(
        ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::validate_wgsl_file(&culling_path),
        "production culling shader must preprocess and validate with its helper"
    );
    assert!(
        culling_source.contains("#import \"aabb_transform.inc\""),
        "compute_culling.wgsl must import the bounds helper exercised by the GPU fixture"
    );
    let helper_call = culling_source
        .split("let world_bounds = transform_aabb_bounds(")
        .nth(1)
        .and_then(|remainder| remainder.split(");").next())
        .unwrap_or_default();
    assert!(
        helper_call.contains("meshlet.aabb_min") && helper_call.contains("meshlet.aabb_max"),
        "compute_culling.wgsl must pass both local AABB corners to the tested helper"
    );
    assert!(
        fixture_source.contains("#import \"../../../../data_raw/shaders/wgsl/aabb_transform.inc\""),
        "the GPU fixture must import the same production bounds helper"
    );
}
