use std::fs;
use std::path::PathBuf;

use inox_graphics::{
    diagnose_cornell_image, diagnose_cornell_image_in_rect, dispatch_workgroups_for,
    wavefront_bounce_stages, HitRecord, QueueHeader, RayQueueRecord,
    WAVEFRONT_HIT_DISPATCH_ARGS_ID,
};

fn shader(name: &str) -> String {
    fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../data_raw/shaders/wgsl")
            .join(name),
    )
    .unwrap()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GoldenPixel {
    normal: [f32; 3],
    material: Option<u32>,
    emissive: [f32; 3],
    sky: [f32; 3],
}

fn cornell_like_fixture(width: usize, height: usize) -> Vec<f32> {
    let mut pixels = vec![0.03; width * height * 4];
    for y in 0..height {
        for x in 0..width {
            let offset = (y * width + x) * 4;
            let color = if y < height / 4 {
                [4.0, 4.0, 4.0]
            } else if x < width / 3 {
                [1.8, 0.08, 0.05]
            } else if x >= 2 * width / 3 {
                [0.06, 1.5, 0.08]
            } else {
                [0.35, 0.30, 0.25]
            };
            pixels[offset..offset + 3].copy_from_slice(&color);
            pixels[offset + 3] = 1.0;
        }
    }
    pixels
}

#[test]
fn cornell_native_diagnostics_cover_scene_handoff_and_transport_outputs() {
    let surface_pass = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/passes/compute_wavefront_surface.rs"),
    )
    .unwrap();
    assert!(
        surface_pass.contains("render_context.update_buffer"),
        "surface must upload late scene data before dispatch"
    );
    let common = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/passes/pathtracing_common.rs"),
    )
    .unwrap();
    for marker in [
        "INOX_NATIVE_CORNELL_MATERIAL_DIAGNOSTICS",
        "INOX_NATIVE_CORNELL_REPRESENTATIVE_LIGHTS",
        "INOX_NATIVE_CORNELL_DIRECT_DIAGNOSTICS",
        "INOX_NATIVE_CORNELL_INDIRECT_DIAGNOSTICS",
        "INOX_NATIVE_CORNELL_VISIBILITY_DIAGNOSTICS",
    ] {
        assert!(
            common.contains(marker),
            "missing Cornell diagnostic marker {marker}"
        );
    }
}

#[test]
fn cornell_native_diagnostics_report_material_colors_and_stage_scores() {
    let common = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/passes/pathtracing_common.rs"),
    )
    .unwrap();
    for marker in [
        "INOX_NATIVE_CORNELL_PACKED_MATERIAL_BASE_COLORS",
        "INOX_NATIVE_CORNELL_STAGE_COLOR_DIAGNOSTICS",
        "INOX_NATIVE_CORNELL_FINAL_COLOR_DIAGNOSTICS",
        "INOX_NATIVE_CORNELL_PROGRESSIVE_HISTORY_COLOR_DIAGNOSTICS",
        "INOX_NATIVE_CORNELL_SAMPLE_PROGRESS",
        "accumulation_records_as_rgba",
    ] {
        assert!(
            common.contains(marker),
            "missing Cornell stage-color diagnostic {marker}"
        );
    }
}

#[test]
fn cornell_image_diagnostic_accepts_spatial_fixture_and_rejects_failures() {
    let fixture = cornell_like_fixture(12, 8);
    let diagnostic = diagnose_cornell_image(12, 8, &fixture);
    assert!(
        diagnostic.passed(),
        "fixture diagnostic: {}",
        diagnostic.summary()
    );
    assert!(diagnostic.red_green_separation);
    assert!(diagnostic.red_wall_score > 0.02);
    assert!(diagnostic.green_wall_score > 0.02);
    assert!(diagnostic.bright_ceiling);

    let black = vec![0.0; 12 * 8 * 4];
    assert!(!diagnose_cornell_image(12, 8, &black).passed());
    let white = vec![1.0; 12 * 8 * 4];
    assert!(!diagnose_cornell_image(12, 8, &white).passed());
    let nonfinite = vec![f32::NAN; 12 * 8 * 4];
    assert!(!diagnose_cornell_image(12, 8, &nonfinite).passed());
}

#[test]
fn cornell_image_diagnostic_ignores_black_letterbox_bars() {
    let source = cornell_like_fixture(16, 9);
    let mut output = vec![0.0; 16 * 12 * 4];
    for y in 0..9 {
        let source_start = y * 16 * 4;
        let output_start = (y + 1) * 16 * 4;
        output[output_start..output_start + 16 * 4]
            .copy_from_slice(&source[source_start..source_start + 16 * 4]);
    }

    let diagnostic = diagnose_cornell_image_in_rect(
        16,
        12,
        &output,
        inox_render::PresentationRect {
            x: 0,
            y: 1,
            width: 16,
            height: 9,
        },
    );
    assert!(
        diagnostic.passed(),
        "letterboxed fixture diagnostic: {}",
        diagnostic.summary()
    );
    assert_eq!(diagnostic.coverage, 1.0);
    assert!(diagnostic.red_green_separation);
    assert!(diagnostic.bright_ceiling);
}

fn finite_normal(normal: [f32; 3]) -> bool {
    normal.iter().all(|value| value.is_finite())
        && normal.iter().map(|value| value * value).sum::<f32>() > 1.0e-6
}

fn golden_transport(pixel: GoldenPixel) -> Option<([f32; 3], bool)> {
    if !finite_normal(pixel.normal) {
        return None;
    }
    let material = pixel.material?;
    let result = std::array::from_fn(|index| pixel.emissive[index] + pixel.sky[index]);
    assert!(
        material < 1 << 20,
        "material must be valid before packed access"
    );
    Some((result, result.iter().any(|value| *value > 0.0)))
}

#[test]
fn cpu_golden_model_covers_gbuffer_queues_and_terminal_radiance() {
    let pixel = GoldenPixel {
        normal: [0.0, 1.0, 0.0],
        material: Some(3),
        emissive: [2.0, 0.5, 0.0],
        sky: [0.1, 0.2, 0.4],
    };
    let (radiance, nonzero) =
        golden_transport(pixel).expect("valid G-buffer pixel must produce a ray");
    assert!(
        finite_normal(pixel.normal),
        "G-buffer normal must be finite and nonzero"
    );
    assert_eq!(radiance, [2.1, 0.7, 0.4]);
    assert!(nonzero, "final accumulation must not be black");
    assert!(
        radiance.iter().any(|value| *value < 1.0),
        "final accumulation must not be white"
    );

    let invalid_material = GoldenPixel {
        material: None,
        ..pixel
    };
    assert!(
        golden_transport(invalid_material).is_none(),
        "invalid material must terminate"
    );

    let sky_only = GoldenPixel {
        material: Some(3),
        emissive: [0.0; 3],
        sky: [0.1, 0.2, 0.4],
        ..pixel
    };
    assert_eq!(golden_transport(sky_only).unwrap().0, [0.1, 0.2, 0.4]);
}

#[test]
fn cpu_stage_contracts_separate_surface_and_fixed_render_extents() {
    let dimensions = inox_render::FrameDimensions::new(8, 4).unwrap();
    assert_eq!(dimensions.surface, inox_render::Extent2d::new(8, 4));
    assert_eq!(dimensions.render, inox_render::Extent2d::new(1920, 1080));
    assert_eq!(dimensions.storage_stride, 8);
    assert_eq!(dimensions.render_stride, 1920);
    assert_eq!(dimensions.render_pixel_count().unwrap(), 1920 * 1080);
    assert_eq!(dimensions.storage_pixel_count().unwrap(), 32);
    assert_eq!(dispatch_workgroups_for(4 * 2, 64), 1);

    let surface = shader("compute_wavefront_surface.wgsl");
    assert!(!surface.contains("constant_data.screen_width"));
    assert!(!surface.contains("constant_data.screen_height"));
    assert!(surface.contains("constant_data.render_width"));
    assert!(surface.contains("constant_data.render_height"));
    assert!(surface.contains("surface_pixel_to_world(render_pixel, render_dimensions, depth)"));

    for name in [
        "compute_wavefront_primary.wgsl",
        "compute_wavefront_traversal.wgsl",
        "compute_wavefront_dispatch.wgsl",
    ] {
        assert!(
            !shader(name).contains("render_scale"),
            "{name} must use pixel indices carried by the render-sized queue"
        );
    }
    let composite = shader("compute_wavefront_composite.wgsl");
    assert!(composite.contains("let width = u32(constant_data.render_width)"));
    assert!(!composite.contains("screen_width * constant_data.render_scale"));
}

#[test]
fn traversal_preserves_world_ray_parameter_under_instance_scaling() {
    let source = shader("raytracing.inc");
    let helper_start = source
        .find("fn transform_world_ray_to_local")
        .expect("ray traversal must define the local-ray transform helper");
    let helper = &source[helper_start..source.find("fn traverse_blas_stack").unwrap()];
    assert!(helper.contains("vec4<f32>(world_origin, 1.)"));
    assert!(helper.contains("vec4<f32>(world_direction, 0.)"));
    assert!(
        !helper.contains("normalize"),
        "non-uniform inverse scale must not renormalize local direction"
    );

    let traversal = shader("compute_wavefront_traversal.wgsl");
    let traversal_helper_start = traversal
        .find("fn transform_world_ray_to_local")
        .expect("wavefront traversal must define the local-ray transform helper");
    let traversal_helper =
        &traversal[traversal_helper_start..traversal.find("fn intersect_aabb").unwrap()];
    assert!(traversal_helper.contains("vec4<f32>(world_origin, 1.0)"));
    assert!(traversal_helper.contains("vec4<f32>(world_direction, 0.0)"));
    assert!(!traversal_helper.contains("normalize("));
    let blas = traversal
        .find("fn trace_blas")
        .and_then(|start| {
            traversal[start..]
                .find("fn trace_scene")
                .map(|end| &traversal[start..start + end])
        })
        .expect("wavefront BLAS traversal must be present");
    assert!(blas.contains("intersect_aabb(local_origin, local_direction"));
    assert!(blas.contains("intersect_triangle(world_origin, world_direction"));
}

#[test]
fn bounce_consumers_read_the_shared_hit_dispatch_producer() {
    for stage in wavefront_bounce_stages() {
        assert_eq!(
            stage.bindings.dispatch_args, WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            "bounce {} must consume the dispatch args written by hit dispatch",
            stage.index
        );
    }
}

#[test]
fn cpu_queue_headers_have_explicit_producer_consumer_contract() {
    let mut primary = QueueHeader {
        capacity: 4,
        ..QueueHeader::default()
    };
    let mut hits = QueueHeader {
        capacity: 4,
        ..QueueHeader::default()
    };
    assert_eq!(primary.count, 0);
    primary.count = 2;
    hits.count = primary.count;
    assert_eq!(hits.count, 2, "hit consumer must see producer count");
    primary.count = 0;
    hits.count = 0;
    assert_eq!(primary.count, 0);
    assert_eq!(hits.count, 0);

    let ray = RayQueueRecord {
        origin_and_t_min: [0.0, 0.0, 0.0, 0.001],
        direction_and_t_max: [0.0, 1.0, 0.0, 1000.0],
        throughput: [1.0, 0.8, 0.6, 1.0],
        ..RayQueueRecord::default()
    };
    let hit = HitRecord {
        distance: 1.0,
        visibility_id: 1,
        barycentric: [0.25, 0.25],
        ..HitRecord::default()
    };
    assert!(ray.origin_and_t_min.iter().all(|value| value.is_finite()));
    assert!(ray
        .direction_and_t_max
        .iter()
        .all(|value| value.is_finite()));
    assert!(ray.throughput.iter().all(|value| value.is_finite()));
    assert!(hit.distance.is_finite() && hit.barycentric.iter().all(|value| value.is_finite()));
}

#[cfg(not(target_arch = "wasm32"))]
mod native_gpu {
    use futures::executor::block_on;
    use inox_binarizer::ShaderCompiler;
    use inox_graphics::passes::pathtracing_common::{
        negotiated_queue_capacity_limits, queue_capacity_for_resolution,
        queue_fallback_capacity_for_adapter, HitRecord, QueueHeader, RayQueueRecord,
        TransparentHitRecord,
    };
    use inox_messenger::MessageHub;
    use inox_platform::PLATFORM_TYPE_WEB;
    use inox_render::RenderContext;
    use inox_resources::SharedData;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    fn readback(device: &wgpu::Device, queue: &wgpu::Queue, buffer: &wgpu::Buffer) -> Vec<u8> {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wavefront integration readback"),
            size: buffer.size(),
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("wavefront integration readback encoder"),
        });
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, buffer.size());
        queue.submit(Some(encoder.finish()));
        let slice = staging.slice(..);
        let done = Arc::new(std::sync::Mutex::new(None));
        let done_clone = done.clone();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            *done_clone.lock().unwrap() = Some(result);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(10)),
            })
            .expect("GPU readback poll must complete");
        assert!(matches!(*done.lock().unwrap(), Some(Ok(()))));
        let bytes = slice
            .get_mapped_range()
            .expect("GPU readback mapping must be accessible")
            .to_vec();
        staging.unmap();
        bytes
    }

    fn production_shader(name: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../data_raw/shaders/wgsl")
            .join(name);
        ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::preprocess_wgsl_source(
            &path,
            std::fs::read_to_string(&path).unwrap(),
        )
        .expect("production shader preprocessing must match the binarizer")
    }

    fn write_bytes(queue: &wgpu::Queue, buffer: &wgpu::Buffer, bytes: &[u8]) {
        queue.write_buffer(buffer, 0, bytes);
    }

    fn storage_buffer(device: &wgpu::Device, size: u64, label: &str) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
        })
    }

    #[test]
    fn native_selected_queue_policy_allocates_and_reads_small_extent() {
        let shared_data = Arc::new(SharedData::default());
        let message_hub = Arc::new(MessageHub::default());
        let Some(context) = block_on(RenderContext::create_headless(shared_data, message_hub))
        else {
            eprintln!("SKIPPED: no native WebGPU adapter available");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let limits = negotiated_queue_capacity_limits(&context);
        assert_eq!(
            limits.fallback_capacity as usize,
            queue_fallback_capacity_for_adapter(context.capabilities().discrete_adapter)
        );

        let dimensions = (16, 16);
        let pixels = dimensions.0 as usize * dimensions.1 as usize;
        let primary = queue_capacity_for_resolution(
            dimensions.0,
            dimensions.1,
            std::mem::size_of::<RayQueueRecord>() as u32,
            1,
            limits,
        )
        .unwrap() as usize;
        let hit = queue_capacity_for_resolution(
            dimensions.0,
            dimensions.1,
            std::mem::size_of::<HitRecord>() as u32,
            1,
            limits,
        )
        .unwrap() as usize;
        let transparency = queue_capacity_for_resolution(
            dimensions.0,
            dimensions.1,
            std::mem::size_of::<TransparentHitRecord>() as u32,
            4,
            limits,
        )
        .unwrap() as usize;
        assert!(primary >= pixels);
        assert!(hit >= pixels);
        assert!(transparency >= pixels);

        let primary_buffer = storage_buffer(
            device,
            (primary * std::mem::size_of::<RayQueueRecord>()) as u64,
            "policy primary queue",
        );
        let hit_buffer = storage_buffer(
            device,
            (hit * std::mem::size_of::<HitRecord>()) as u64,
            "policy hit queue",
        );
        let transparency_buffer = storage_buffer(
            device,
            (transparency * std::mem::size_of::<TransparentHitRecord>()) as u64,
            "policy transparency queue",
        );
        assert_eq!(
            readback(device, queue, &primary_buffer).len(),
            primary_buffer.size() as usize
        );
        assert_eq!(
            readback(device, queue, &hit_buffer).len(),
            hit_buffer.size() as usize
        );
        assert_eq!(
            readback(device, queue, &transparency_buffer).len(),
            transparency_buffer.size() as usize
        );

        let header = storage_buffer(
            device,
            std::mem::size_of::<QueueHeader>() as u64,
            "policy header",
        );
        let header_words = [
            inox_graphics::WAVEFRONT_QUEUE_VERSION,
            pixels as u32,
            primary as u32,
            0,
            pixels as u32,
            0,
        ];
        let header_bytes = header_words
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect::<Vec<_>>();
        write_bytes(queue, &header, &header_bytes);
        let read_header = readback(device, queue, &header);
        assert_eq!(read_header, header_bytes);
    }

    #[test]
    fn headless_gpu_runs_production_primary_and_composite_sources() {
        let shared_data = Arc::new(SharedData::default());
        let message_hub = Arc::new(MessageHub::default());
        let Some(context) = block_on(RenderContext::create_headless(shared_data, message_hub))
        else {
            eprintln!("SKIPPED: no native WebGPU adapter available");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let mut constant_bytes = vec![0u8; std::mem::size_of::<inox_render::ConstantData>()];
        constant_bytes[320..324].copy_from_slice(&1.0f32.to_ne_bytes());
        constant_bytes[324..328].copy_from_slice(&1.0f32.to_ne_bytes());
        constant_bytes[328..332].copy_from_slice(&1.0f32.to_ne_bytes());
        constant_bytes[332..336].copy_from_slice(&1.0f32.to_ne_bytes());
        constant_bytes[424..428].copy_from_slice(&(256u32 | (1u32 << 16)).to_ne_bytes());
        constant_bytes[428..432].copy_from_slice(&(1920u32 * 1080).to_ne_bytes());
        let constant = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("production constant data"),
            size: constant_bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        write_bytes(queue, &constant, &constant_bytes);

        let primary_source = production_shader("compute_wavefront_primary.wgsl");
        let primary_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production wavefront primary"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(primary_source)),
        });
        let primary = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("production wavefront primary pipeline"),
            layout: None,
            module: &primary_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let world = storage_buffer(device, 16, "production G-buffer world");
        let material = storage_buffer(device, 16, "production G-buffer material");
        let scene_auxiliary = storage_buffer(device, 16, "production G-buffer auxiliary");
        let mut material_words = vec![0u32; 48];
        material_words[20..23].copy_from_slice(&[1.0f32.to_bits(); 3]);
        let mut packed_scene = inox_render::PackedSceneBuilder::new();
        packed_scene.append_words(inox_render::SceneTableKind::Materials, &material_words, 48);
        let packed_scene_words = packed_scene.finish().words().to_vec();
        let scene = storage_buffer(
            device,
            (packed_scene_words.len() * 4) as u64,
            "production primary packed scene",
        );
        let packed_scene_bytes = packed_scene_words
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect::<Vec<_>>();
        let gbuffer_zeros = [0.0f32; 4]
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect::<Vec<_>>();
        let gbuffer_material_record = [0.0f32, 1.0, 1.0, 0.0]
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect::<Vec<_>>();
        write_bytes(queue, &scene, &packed_scene_bytes);
        write_bytes(queue, &world, &gbuffer_zeros);
        write_bytes(queue, &material, &gbuffer_material_record);
        write_bytes(queue, &scene_auxiliary, &gbuffer_zeros);
        let header = storage_buffer(device, 24, "production primary header");
        let rays = storage_buffer(device, 64, "production primary queue");
        let history = storage_buffer(device, 32, "production progressive history");
        let indirect = storage_buffer(device, 32, "production indirect accumulator");
        write_bytes(queue, &history, &[0; 32]);
        write_bytes(queue, &indirect, &[0; 32]);
        let mut header_words = Vec::new();
        for word in [0u32, 0, 1, 0, 1, 0] {
            header_words.extend_from_slice(&word.to_ne_bytes());
        }
        write_bytes(queue, &header, &header_words);
        let primary_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("production primary bind group 0"),
            layout: &primary.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: constant.as_entire_binding(),
            }],
        });
        let primary_group_entries = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: world.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: material.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: header.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: rays.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: scene.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: history.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: indirect.as_entire_binding(),
            },
        ];
        let primary_group_1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("production primary bind group 1"),
            layout: &primary.get_bind_group_layout(1),
            entries: &primary_group_entries,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("production primary encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("production primary pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&primary);
            pass.set_bind_group(0, &primary_group, &[]);
            pass.set_bind_group(1, &primary_group_1, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        queue.submit(Some(encoder.finish()));
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(10)),
            })
            .expect("primary submission must complete");
        let header_words = readback(device, queue, &header);
        let primary_count = u32::from_ne_bytes(header_words[4..8].try_into().unwrap());
        assert_eq!(primary_count, 1, "production primary queue count stage");
        let ray_bytes = readback(device, queue, &rays);
        let primary_marker = readback(device, queue, &indirect);
        assert_eq!(
            f32::from_ne_bytes(primary_marker[12..16].try_into().unwrap()),
            1.0,
            "a successfully enqueued primary path must mark one current-frame film sample"
        );
        let ray_values = (0..12)
            .map(|index| {
                f32::from_ne_bytes(ray_bytes[index * 4..index * 4 + 4].try_into().unwrap())
            })
            .collect::<Vec<_>>();
        assert!(
            ray_values.iter().all(|value| value.is_finite()),
            "production primary ray record must be finite"
        );
        assert!(
            ray_values.iter().any(|value| *value != 0.0),
            "production primary ray record must be nonzero"
        );

        let composite_source = production_shader("compute_wavefront_composite.wgsl");
        let composite_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production wavefront composite"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(composite_source)),
        });
        let composite = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("production wavefront composite pipeline"),
            layout: None,
            module: &composite_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let final_accumulator = storage_buffer(device, 32, "production final accumulator");
        let direct = storage_buffer(device, 32, "production direct accumulator");
        let indirect = storage_buffer(device, 32, "production indirect accumulator");
        let mut direct_bytes = Vec::new();
        for value in [2.0f32, 0.5, 0.25, 1.0] {
            direct_bytes.extend_from_slice(&value.to_ne_bytes());
        }
        write_bytes(queue, &direct, &direct_bytes);
        let mut indirect_bytes = Vec::new();
        for value in [0.1f32, 0.2, 0.3, 1.0] {
            indirect_bytes.extend_from_slice(&value.to_ne_bytes());
        }
        write_bytes(queue, &indirect, &indirect_bytes);
        let composite_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("production composite bind group"),
            layout: &composite.get_bind_group_layout(0),
            entries: &[
                constant.as_entire_binding(),
                final_accumulator.as_entire_binding(),
                direct.as_entire_binding(),
                indirect.as_entire_binding(),
            ]
            .iter()
            .enumerate()
            .map(|(binding, resource)| wgpu::BindGroupEntry {
                binding: binding as u32,
                resource: resource.clone(),
            })
            .collect::<Vec<_>>(),
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("production composite encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("production composite pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&composite);
            pass.set_bind_group(0, &composite_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        queue.submit(Some(encoder.finish()));
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(10)),
            })
            .expect("composite submission must complete");
        let output = readback(device, queue, &final_accumulator);
        let output_values = (0..3)
            .map(|index| f32::from_ne_bytes(output[index * 4..index * 4 + 4].try_into().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(
            f32::from_ne_bytes(output[12..16].try_into().unwrap()),
            1.0,
            "the composite must mark the current frame's completed path sample"
        );
        assert!(
            output_values.iter().all(|value| value.is_finite()),
            "production final accumulation must be finite"
        );
        assert!(
            output_values.iter().any(|value| *value > 0.0),
            "production final accumulation must be nonzero"
        );
        assert!(
            output_values.iter().any(|value| *value < 1.0),
            "production final accumulation must not be white"
        );
    }

    #[test]
    fn production_primary_schedule_samples_each_pixel_once_per_budget_cycle() {
        let shared_data = Arc::new(SharedData::default());
        let message_hub = Arc::new(MessageHub::default());
        let Some(context) = block_on(RenderContext::create_headless(shared_data, message_hub))
        else {
            eprintln!("SKIPPED: no native WebGPU adapter available");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let width = 11u32;
        let pixel_count = width as usize;
        let budget = 4u32;

        let mut constant_bytes = vec![0u8; std::mem::size_of::<inox_render::ConstantData>()];
        for (offset, value) in [
            (320, width as f32),
            (324, 1.0),
            (328, width as f32),
            (332, 1.0),
        ] {
            constant_bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (offset, value) in [
            (336, 1u32),
            (404, 8),
            (408, 4),
            (416, 1),
            (424, 256 | (1 << 16)),
            (428, budget),
        ] {
            constant_bytes[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constant = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("primary schedule constants"),
            size: constant_bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        write_bytes(queue, &constant, &constant_bytes);

        let material = inox_render::GPUMaterial {
            roughness_factor: 0.0,
            metallic_factor: 0.0,
            ior: 1.001,
            base_color: [1.0; 4],
            ..Default::default()
        };
        let mut scene_builder = inox_render::PackedSceneBuilder::new();
        scene_builder.append_typed(
            inox_render::SceneTableKind::Materials,
            &[material],
            std::mem::size_of::<inox_render::GPUMaterial>() / 4,
        );
        let scene_words = scene_builder.finish().words().to_vec();
        let scene = storage_buffer(
            device,
            (scene_words.len() * 4) as u64,
            "primary schedule scene",
        );
        let scene_bytes = scene_words
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect::<Vec<_>>();
        write_bytes(queue, &scene, &scene_bytes);

        let world = storage_buffer(device, (pixel_count * 16) as u64, "schedule G-buffer world");
        let mut world_words = vec![0.0f32; pixel_count * 4];
        let (world_records, world_remainder) = world_words.as_chunks_mut::<4>();
        assert!(world_remainder.is_empty());
        for record in world_records {
            record[3] = 0.0;
        }
        let world_bytes = world_words
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect::<Vec<_>>();
        write_bytes(queue, &world, &world_bytes);
        let material_buffer = storage_buffer(
            device,
            (pixel_count * 16) as u64,
            "schedule G-buffer material",
        );
        let mut material_words = vec![0.0f32; pixel_count * 4];
        let (material_records, material_remainder) = material_words.as_chunks_mut::<4>();
        assert!(material_remainder.is_empty());
        for record in material_records {
            record[1] = 1.0;
            record[2] = 1.0;
        }
        let material_bytes = material_words
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect::<Vec<_>>();
        write_bytes(queue, &material_buffer, &material_bytes);
        let ray_header = storage_buffer(device, 24, "schedule primary header");
        let ray_queue = storage_buffer(device, u64::from(budget) * 64, "schedule primary rays");
        let history = storage_buffer(device, (pixel_count * 32) as u64, "schedule history");
        let indirect = storage_buffer(device, (pixel_count * 32) as u64, "schedule indirect");
        write_bytes(queue, &history, &vec![0; pixel_count * 32]);
        write_bytes(queue, &indirect, &vec![0; pixel_count * 32]);

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production primary schedule shader"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(production_shader(
                "compute_wavefront_primary.wgsl",
            ))),
        });
        let primary = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("production primary schedule pipeline"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("primary schedule constants"),
            layout: &primary.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: constant.as_entire_binding(),
            }],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("primary schedule buffers"),
            layout: &primary.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: scene.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });

        let mut sample_counts = vec![0u32; pixel_count];
        for frame_serial in 1..=3u32 {
            queue.write_buffer(&constant, 420, &frame_serial.to_ne_bytes());
            let header_words = [
                inox_graphics::WAVEFRONT_QUEUE_VERSION,
                0,
                budget,
                0,
                budget,
                0,
            ];
            let header_bytes = header_words
                .iter()
                .flat_map(|word| word.to_ne_bytes())
                .collect::<Vec<_>>();
            write_bytes(queue, &ray_header, &header_bytes);

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("primary schedule encoder"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("primary schedule dispatch"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&primary);
                pass.set_bind_group(0, &group0, &[]);
                pass.set_bind_group(1, &group1, &[]);
                pass.dispatch_workgroups(width.div_ceil(8), 1, 1);
            }
            queue.submit(Some(encoder.finish()));
            let header = readback(device, queue, &ray_header);
            let count = u32::from_ne_bytes(header[4..8].try_into().unwrap());
            assert_eq!(count, if frame_serial < 3 { budget } else { budget - 1 });
            assert_eq!(u32::from_ne_bytes(header[12..16].try_into().unwrap()), 0);
            assert_eq!(u32::from_ne_bytes(header[20..24].try_into().unwrap()), 0);
            let rays = readback(device, queue, &ray_queue);
            for ray_index in 0..count as usize {
                let pixel_offset = ray_index * 64 + 12 * 4;
                let pixel_index =
                    u32::from_ne_bytes(rays[pixel_offset..pixel_offset + 4].try_into().unwrap());
                assert!(pixel_index < width);
                sample_counts[pixel_index as usize] += 1;
            }
        }
        assert_eq!(sample_counts, vec![1; pixel_count]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native_causal_smoke {
    use futures::executor::block_on;
    use inox_binarizer::ShaderCompiler;
    use inox_core::Context;
    use inox_graphics::{
        wavefront_bounce_diagnostic_records, AccumulationRecord, ComputeInstancesPass,
        ComputeWavefrontNextBouncePass, ComputeWavefrontUpscalePass, DispatchArgs, HitRecord,
        QueueHeader, RadiancePackedData, RayPackedData, RayQueueRecord, SecondaryNeeRecord,
        WavefrontBounceBindingIds, COMPUTE_WAVEFRONT_NEXT_BOUNCE_PIPELINE,
        COMPUTE_WAVEFRONT_UPSCALE_PIPELINE, RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
        RAY_FLAG_SECONDARY_NEE_ESTIMATED, WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT,
        WAVEFRONT_FINAL_ACCUMULATOR_ID, WAVEFRONT_HIT_DISPATCH_ARGS_ID, WAVEFRONT_HIT_HEADER_ID,
        WAVEFRONT_HIT_QUEUE_ID, WAVEFRONT_NEXT_HEADER_ID, WAVEFRONT_NEXT_QUEUE_ID,
        WAVEFRONT_PRIMARY_QUEUE_ID, WAVEFRONT_QUEUE_VERSION, WAVEFRONT_SCENE_ID,
        WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS, WAVEFRONT_UPSCALED_ACCUMULATOR_ID,
    };
    use inox_messenger::MessageHub;
    use inox_platform::{PLATFORM_TYPE_PC, PLATFORM_TYPE_WEB};
    use inox_render::{
        AsBinding, ComputePipeline, GPUMesh, GPUMeshlet, Mesh, Pass, RenderContext, Shader,
        ShaderData, TextureView,
    };
    use inox_resources::{Data, DataTypeResource, ResourceTrait, SerializableResource, SharedData};
    use inox_scene::Object;
    use inox_uid::{generate_random_uid, generate_uid_from_string};
    use std::borrow::Cow;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    static WORKING_DIRECTORY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct WorkingDirectoryGuard {
        previous: PathBuf,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl WorkingDirectoryGuard {
        fn enter(path: PathBuf) -> Self {
            let lock = WORKING_DIRECTORY_LOCK.lock().unwrap();
            let previous = std::env::current_dir().unwrap();
            std::env::set_current_dir(path).unwrap();
            Self {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for WorkingDirectoryGuard {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.previous).unwrap();
        }
    }

    const WIDTH: u32 = 4;
    const HEIGHT: u32 = 4;
    const PIXELS: usize = (WIDTH * HEIGHT) as usize;
    const CONSTANT_BYTES: usize = std::mem::size_of::<inox_render::ConstantData>();
    fn production_shader(name: &str) -> String {
        production_shader_with_texture_array(name, false)
    }

    fn production_shader_with_texture_array(name: &str, texture_array: bool) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../data_raw/shaders/wgsl")
            .join(name);
        let source = std::fs::read_to_string(&path).unwrap();
        if texture_array {
            ShaderCompiler::<{ PLATFORM_TYPE_PC }>::preprocess_wgsl_source(&path, source)
                .expect("PC production preprocessing must match the binarizer")
        } else {
            ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::preprocess_wgsl_source(&path, source)
                .expect("Web production preprocessing must match the binarizer")
        }
    }

    fn storage(device: &wgpu::Device, bytes: u64, label: &str, indirect: bool) -> wgpu::Buffer {
        let mut usage = wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST;
        if indirect {
            usage |= wgpu::BufferUsages::INDIRECT;
        }
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes,
            mapped_at_creation: false,
            usage,
        })
    }

    fn uniform(device: &wgpu::Device, bytes: u64, label: &str) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes,
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    }

    fn bytes_u32(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect()
    }
    fn bytes_f32(values: &[f32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect()
    }
    fn write(queue: &wgpu::Queue, buffer: &wgpu::Buffer, bytes: &[u8]) {
        queue.write_buffer(buffer, 0, bytes);
    }

    fn poll(device: &wgpu::Device) {
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(10)),
            })
            .expect("GPU submission must complete");
    }
    fn read(device: &wgpu::Device, queue: &wgpu::Queue, source: &wgpu::Buffer) -> Vec<u8> {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("causal smoke readback"),
            size: source.size(),
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("causal readback"),
        });
        encoder.copy_buffer_to_buffer(source, 0, &staging, 0, source.size());
        queue.submit(Some(encoder.finish()));
        poll(device);
        let slice = staging.slice(..);
        let result = Arc::new(std::sync::Mutex::new(None));
        let callback = result.clone();
        slice.map_async(wgpu::MapMode::Read, move |value| {
            *callback.lock().unwrap() = Some(value)
        });
        poll(device);
        assert!(matches!(*result.lock().unwrap(), Some(Ok(()))));
        let bytes = slice.get_mapped_range().expect("mapped readback").to_vec();
        staging.unmap();
        bytes
    }
    fn read_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let row_bytes = width * 4;
        let padded_row_bytes = (row_bytes + 255) & !255;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("causal texture readback"),
            size: (padded_row_bytes * height) as u64,
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("causal texture readback encoder"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: Default::default(),
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        poll(device);
        let slice = staging.slice(..);
        let done = Arc::new(std::sync::Mutex::new(None));
        let done_clone = done.clone();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            *done_clone.lock().unwrap() = Some(result)
        });
        poll(device);
        assert!(matches!(*done.lock().unwrap(), Some(Ok(()))));
        let mapped = slice
            .get_mapped_range()
            .expect("mapped texture readback")
            .to_vec();
        staging.unmap();
        mapped
            .chunks(padded_row_bytes as usize)
            .flat_map(|row| row[..row_bytes as usize].iter().copied())
            .collect()
    }

    fn u32_at(bytes: &[u8], index: usize) -> u32 {
        u32::from_ne_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
    }
    fn f32_at(bytes: &[u8], index: usize) -> f32 {
        f32::from_ne_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
    }
    fn half_to_f32(bits: u16) -> f32 {
        let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
        let exponent = ((bits >> 10) & 0x1f) as i32;
        let fraction = (bits & 0x03ff) as u32;
        match exponent {
            0 if fraction == 0 => sign * 0.0,
            0 => sign * (fraction as f32 / 1024.0) * 2f32.powi(-14),
            31 if fraction == 0 => sign * f32::INFINITY,
            31 => f32::NAN,
            _ => sign * (1.0 + fraction as f32 / 1024.0) * 2f32.powi(exponent - 15),
        }
    }
    fn decode_packed_normal(packed: u32) -> [f32; 3] {
        let mut x = half_to_f32(packed as u16);
        let mut y = half_to_f32((packed >> 16) as u16);
        let z = 1.0 - x.abs() - y.abs();
        if z < 0.0 {
            let old_x = x;
            x = (1.0 - y.abs()) * old_x.signum();
            y = (1.0 - old_x.abs()) * y.signum();
        }
        let length = (x * x + y * y + z * z).sqrt();
        [x / length, y / length, z / length]
    }
    fn stage(stage: &str, ok: bool, details: impl std::fmt::Display) {
        assert!(
            ok,
            "first failing production wavefront stage: {stage}: {details}"
        );
    }
    fn pipeline(device: &wgpu::Device, name: &str) -> wgpu::ComputePipeline {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(name),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(production_shader(name))),
        });
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(name),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        })
    }
    fn dispatch(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipe: &wgpu::ComputePipeline,
        groups: &[&wgpu::BindGroup],
        x: u32,
        y: u32,
        z: u32,
    ) {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("causal stage"),
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("causal stage pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipe);
        for (index, group) in groups.iter().enumerate() {
            pass.set_bind_group(index as u32, *group, &[]);
        }
        pass.dispatch_workgroups(x, y, z);
        drop(pass);
        queue.submit(Some(encoder.finish()));
        poll(device);
    }

    struct UpscaleGroupBuffers<'a> {
        constants: &'a wgpu::Buffer,
        source: &'a wgpu::Buffer,
        destination: &'a wgpu::Buffer,
        scratch_a: &'a wgpu::Buffer,
        scratch_b: &'a wgpu::Buffer,
        params: &'a wgpu::Buffer,
    }

    fn upscale_group(
        device: &wgpu::Device,
        upscale: &wgpu::ComputePipeline,
        buffers: UpscaleGroupBuffers<'_>,
        label: &str,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &upscale.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffers.constants.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: buffers.source.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffers.destination.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: buffers.scratch_a.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: buffers.scratch_b.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: buffers.params.as_entire_binding(),
                },
            ],
        })
    }

    #[test]
    fn headless_upscale_reconstructs_render_extent_into_surface_extent() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native upscale test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let output_size = (3u32, 3u32);
        let render_size = (2u32, 2u32);

        let mut constants = vec![0u8; CONSTANT_BYTES];
        constants[320..324].copy_from_slice(&(output_size.0 as f32).to_ne_bytes());
        constants[324..328].copy_from_slice(&(output_size.1 as f32).to_ne_bytes());
        constants[328..332].copy_from_slice(&(render_size.0 as f32).to_ne_bytes());
        constants[332..336].copy_from_slice(&(render_size.1 as f32).to_ne_bytes());
        for (index, value) in [0u32, 0, 3, 3].iter().enumerate() {
            let offset = 432 + index * 4;
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constants_buffer = uniform(device, CONSTANT_BYTES as u64, "upscale constants");
        write(queue, &constants_buffer, &constants);

        let source_values = [
            [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [0.0, 1.0, 0.0, 1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0, 1.0, 2.0, 4.0],
        ];
        let mut source_bytes = Vec::with_capacity(4 * 32);
        for value in source_values {
            source_bytes.extend_from_slice(&bytes_f32(&value));
            source_bytes.extend_from_slice(&4u32.to_ne_bytes());
            source_bytes.extend_from_slice(&7u32.to_ne_bytes());
        }
        let source = storage(device, source_bytes.len() as u64, "upscale source", false);
        write(queue, &source, &source_bytes);
        let destination = storage(device, 9 * 32, "upscale destination", false);

        let upscale = pipeline(device, "compute_wavefront_upscale.wgsl");
        let scratch_a = storage(device, 32, "upscale scratch A", false);
        let scratch_b = storage(device, 32, "upscale scratch B", false);
        let area_params = uniform(device, 32, "upscale area parameters");
        write(queue, &area_params, &bytes_u32(&[0; 8]));
        let group = upscale_group(
            device,
            &upscale,
            UpscaleGroupBuffers {
                constants: &constants_buffer,
                source: &source,
                destination: &destination,
                scratch_a: &scratch_a,
                scratch_b: &scratch_b,
                params: &area_params,
            },
            "upscale bind group",
        );
        dispatch(device, queue, &upscale, &[&group], 1, 1, 1);
        let output = read(device, queue, &destination);
        let read_f32 = |pixel: usize, channel: usize| {
            let offset = pixel * 32 + channel * 4;
            f32::from_ne_bytes(output[offset..offset + 4].try_into().unwrap())
        };

        assert!((read_f32(0, 0) - 0.0).abs() < 0.0001);
        assert!((read_f32(0, 1) - 0.0).abs() < 0.0001);
        assert!((read_f32(4, 0) - 0.5).abs() < 0.0001);
        assert!((read_f32(4, 1) - 0.5).abs() < 0.0001);
        assert!((read_f32(8, 0) - 1.0).abs() < 0.0001);
        assert!((read_f32(8, 1) - 1.0).abs() < 0.0001);
        for pixel in 0..9 {
            assert!(read_f32(pixel, 3).is_finite());
            assert!((read_f32(pixel, 3) - 1.0).abs() < 0.0001);
            let offset = pixel * 32 + 28;
            assert_eq!(
                u32::from_ne_bytes(output[offset..offset + 4].try_into().unwrap()),
                7
            );
        }

        // Native resolution must preserve every source texel exactly.
        constants[320..324].copy_from_slice(&(render_size.0 as f32).to_ne_bytes());
        constants[324..328].copy_from_slice(&(render_size.1 as f32).to_ne_bytes());
        constants[328..332].copy_from_slice(&(render_size.0 as f32).to_ne_bytes());
        constants[332..336].copy_from_slice(&(render_size.1 as f32).to_ne_bytes());
        for (index, value) in [0u32, 0, 2, 2].iter().enumerate() {
            let offset = 432 + index * 4;
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        write(queue, &constants_buffer, &constants);
        dispatch(device, queue, &upscale, &[&group], 1, 1, 1);
        let native_output = read(device, queue, &destination);
        for (pixel, expected) in source_values.iter().enumerate() {
            for (channel, expected) in expected.iter().enumerate() {
                let offset = pixel * 32 + channel * 4;
                let actual =
                    f32::from_ne_bytes(native_output[offset..offset + 4].try_into().unwrap());
                assert!((actual - expected).abs() < 0.0001);
            }
            let history_offset = pixel * 32 + 24;
            assert_eq!(
                u32::from_ne_bytes(
                    native_output[history_offset..history_offset + 4]
                        .try_into()
                        .unwrap()
                ),
                4
            );
            assert_eq!(
                u32::from_ne_bytes(
                    native_output[history_offset + 4..history_offset + 8]
                        .try_into()
                        .unwrap()
                ),
                7
            );
        }
    }

    #[test]
    fn headless_upscale_preserves_non_square_native_pixel_rows() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native upscale test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let dimensions = (5u32, 3u32);
        let mut constants = vec![0u8; CONSTANT_BYTES];
        for (offset, value) in [
            (320, dimensions.0 as f32),
            (324, dimensions.1 as f32),
            (328, dimensions.0 as f32),
            (332, dimensions.1 as f32),
        ] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (index, value) in [0u32, 0, dimensions.0, dimensions.1].iter().enumerate() {
            let offset = 432 + index * 4;
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constants_buffer = uniform(
            device,
            CONSTANT_BYTES as u64,
            "rectangular upscale constants",
        );
        write(queue, &constants_buffer, &constants);

        let mut source_bytes = Vec::with_capacity((dimensions.0 * dimensions.1 * 32) as usize);
        for row in 0..dimensions.1 {
            for column in 0..dimensions.0 {
                let pixel = row * dimensions.0 + column;
                source_bytes.extend_from_slice(&bytes_f32(&[
                    pixel as f32,
                    row as f32,
                    column as f32,
                    1.0,
                    pixel as f32,
                    row as f32,
                ]));
                source_bytes.extend_from_slice(&4u32.to_ne_bytes());
                source_bytes.extend_from_slice(&7u32.to_ne_bytes());
            }
        }
        let source = storage(
            device,
            source_bytes.len() as u64,
            "rectangular upscale source",
            false,
        );
        write(queue, &source, &source_bytes);
        let destination = storage(
            device,
            u64::from(dimensions.0 * dimensions.1 * 32),
            "rectangular upscale destination",
            false,
        );
        let upscale = pipeline(device, "compute_wavefront_upscale.wgsl");
        let scratch_a = storage(device, 32, "rectangular upscale scratch A", false);
        let scratch_b = storage(device, 32, "rectangular upscale scratch B", false);
        let area_params = uniform(device, 32, "rectangular upscale area parameters");
        write(queue, &area_params, &bytes_u32(&[0; 8]));
        let group = upscale_group(
            device,
            &upscale,
            UpscaleGroupBuffers {
                constants: &constants_buffer,
                source: &source,
                destination: &destination,
                scratch_a: &scratch_a,
                scratch_b: &scratch_b,
                params: &area_params,
            },
            "rectangular upscale bind group",
        );
        dispatch(device, queue, &upscale, &[&group], 1, 1, 1);
        let output = read(device, queue, &destination);

        for row in 0..dimensions.1 {
            for column in 0..dimensions.0 {
                let pixel = (row * dimensions.0 + column) as usize;
                let offset = pixel * 32;
                let value = |channel: usize| {
                    f32::from_ne_bytes(
                        output[offset + channel * 4..offset + channel * 4 + 4]
                            .try_into()
                            .unwrap(),
                    )
                };
                assert_eq!(
                    value(0),
                    pixel as f32,
                    "row-major source pixel {row},{column}"
                );
                assert_eq!(value(1), row as f32, "source row {row},{column}");
                assert_eq!(value(2), column as f32, "source column {row},{column}");
                assert_eq!(value(3), 1.0, "source weight {row},{column}");
                assert_eq!(
                    u32::from_ne_bytes(output[offset + 24..offset + 28].try_into().unwrap()),
                    4,
                    "history length {row},{column}"
                );
                assert_eq!(
                    u32::from_ne_bytes(output[offset + 28..offset + 32].try_into().unwrap()),
                    7,
                    "history epoch {row},{column}"
                );
            }
        }
    }

    #[test]
    fn headless_upscale_preserves_16_9_and_clears_letterbox_bars() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native letterbox test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let output_size = (16u32, 12u32);
        let render_size = (16u32, 9u32);
        let presentation_rect = [0u32, 1, 16, 9];

        let mut constants = vec![0u8; CONSTANT_BYTES];
        for (offset, value) in [
            (320, output_size.0 as f32),
            (324, output_size.1 as f32),
            (328, render_size.0 as f32),
            (332, render_size.1 as f32),
        ] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (index, value) in presentation_rect.iter().enumerate() {
            let offset = 432 + index * 4;
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constants_buffer = uniform(device, CONSTANT_BYTES as u64, "letterbox constants");
        write(queue, &constants_buffer, &constants);

        let mut source_bytes = Vec::with_capacity((render_size.0 * render_size.1 * 32) as usize);
        for _ in 0..render_size.0 * render_size.1 {
            source_bytes.extend_from_slice(&bytes_f32(&[0.25, 0.5, 0.75, 1.0, 0.5, 0.25]));
            source_bytes.extend_from_slice(&4u32.to_ne_bytes());
            source_bytes.extend_from_slice(&7u32.to_ne_bytes());
        }
        let source = storage(device, source_bytes.len() as u64, "letterbox source", false);
        write(queue, &source, &source_bytes);
        let destination = storage(
            device,
            (output_size.0 * output_size.1 * 32) as u64,
            "letterbox destination",
            false,
        );
        let upscale = pipeline(device, "compute_wavefront_upscale.wgsl");
        let scratch_a = storage(device, 32, "letterbox scratch A", false);
        let scratch_b = storage(device, 32, "letterbox scratch B", false);
        let area_params = uniform(device, 32, "letterbox area parameters");
        write(queue, &area_params, &bytes_u32(&[0; 8]));
        let group = upscale_group(
            device,
            &upscale,
            UpscaleGroupBuffers {
                constants: &constants_buffer,
                source: &source,
                destination: &destination,
                scratch_a: &scratch_a,
                scratch_b: &scratch_b,
                params: &area_params,
            },
            "letterbox upscale bind group",
        );
        dispatch(device, queue, &upscale, &[&group], 2, 2, 1);
        let output = read(device, queue, &destination);
        for y in [0usize, 10, 11] {
            for x in 0..output_size.0 as usize {
                let pixel = y * output_size.0 as usize + x;
                let offset = pixel * 32;
                assert_eq!(
                    f32::from_ne_bytes(output[offset..offset + 4].try_into().unwrap()),
                    0.0
                );
                assert_eq!(
                    u32::from_ne_bytes(output[offset + 24..offset + 28].try_into().unwrap()),
                    0
                );
                assert_eq!(
                    u32::from_ne_bytes(output[offset + 28..offset + 32].try_into().unwrap()),
                    0
                );
            }
        }
        for y in [1usize, 5, 9] {
            let offset = (y * output_size.0 as usize + 8) * 32;
            let red = f32::from_ne_bytes(output[offset..offset + 4].try_into().unwrap());
            assert!(
                (red - 0.25).abs() < 0.0001,
                "content pixel (8,{y}) red={red}"
            );
            assert_eq!(
                u32::from_ne_bytes(output[offset + 24..offset + 28].try_into().unwrap()),
                4
            );
            assert_eq!(
                u32::from_ne_bytes(output[offset + 28..offset + 32].try_into().unwrap()),
                7
            );
        }
    }

    #[test]
    fn headless_downscale_averages_the_source_pixel_footprint() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native downscale test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let mut constants = vec![0u8; CONSTANT_BYTES];
        for (offset, value) in [(320, 1.0f32), (324, 1.0), (328, 4.0), (332, 1.0)] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (offset, value) in [(432, 0u32), (436, 0), (440, 1), (444, 1)] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constants_buffer = uniform(device, CONSTANT_BYTES as u64, "downscale constants");
        write(queue, &constants_buffer, &constants);

        let mut source_bytes = Vec::with_capacity(4 * 32);
        for red in [0.0f32, 0.0, 0.0, 1.0] {
            source_bytes.extend_from_slice(&bytes_f32(&[red, 0.0, 0.0, 1.0, 0.0, 0.0]));
            source_bytes.extend_from_slice(&4u32.to_ne_bytes());
            source_bytes.extend_from_slice(&7u32.to_ne_bytes());
        }
        let source = storage(device, source_bytes.len() as u64, "downscale source", false);
        write(queue, &source, &source_bytes);
        let destination = storage(device, 32, "downscale destination", false);
        let upscale = pipeline(device, "compute_wavefront_upscale.wgsl");
        let scratch_a = storage(device, 32, "downscale scratch A", false);
        let scratch_b = storage(device, 32, "downscale scratch B", false);
        let area_params = uniform(device, 32, "downscale area parameters");
        write(queue, &area_params, &bytes_u32(&[0; 8]));
        let group = upscale_group(
            device,
            &upscale,
            UpscaleGroupBuffers {
                constants: &constants_buffer,
                source: &source,
                destination: &destination,
                scratch_a: &scratch_a,
                scratch_b: &scratch_b,
                params: &area_params,
            },
            "downscale bind group",
        );
        dispatch(device, queue, &upscale, &[&group], 1, 1, 1);
        let output = read(device, queue, &destination);
        assert!((f32::from_ne_bytes(output[0..4].try_into().unwrap()) - 0.25).abs() < 0.0001);
    }

    #[test]
    fn headless_fixed_source_downscale_to_one_pixel_preserves_area_average() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: 1x1 downscale test requires a native WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let render_size = (1920u32, 1080u32);
        let output_size = (1u32, 1u32);
        let source_bytes_len = u64::from(render_size.0)
            * u64::from(render_size.1)
            * std::mem::size_of::<inox_graphics::AccumulationRecord>() as u64;
        if source_bytes_len > device.limits().max_storage_buffer_binding_size
            || source_bytes_len > device.limits().max_buffer_size
        {
            eprintln!("SKIPPED: adapter cannot bind the fixed 1920x1080 accumulation source");
            return;
        }

        let mut constants = vec![0u8; CONSTANT_BYTES];
        for (offset, value) in [
            (320, output_size.0 as f32),
            (324, output_size.1 as f32),
            (328, render_size.0 as f32),
            (332, render_size.1 as f32),
        ] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (index, value) in [0u32, 0, 1, 1].iter().enumerate() {
            let offset = 432 + index * 4;
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constants_buffer = uniform(device, CONSTANT_BYTES as u64, "1x1 downscale constants");
        write(queue, &constants_buffer, &constants);

        let mut source_row = Vec::with_capacity(render_size.0 as usize * 32);
        for x in 0..render_size.0 {
            let red = if x < render_size.0 / 2 { 0.0f32 } else { 1.0 };
            for value in [red, red * 0.5, 0.25, 1.0, red * 2.0, red * 4.0] {
                source_row.extend_from_slice(&value.to_ne_bytes());
            }
            source_row.extend_from_slice(&5u32.to_ne_bytes());
            source_row.extend_from_slice(&7u32.to_ne_bytes());
        }
        let mut source_bytes = Vec::with_capacity(source_bytes_len as usize);
        for _ in 0..render_size.1 {
            source_bytes.extend_from_slice(&source_row);
        }
        let source = storage(
            device,
            source_bytes_len,
            "1x1 fixed-source accumulator",
            false,
        );
        write(queue, &source, &source_bytes);
        assert_eq!(
            std::mem::size_of::<inox_graphics::AccumulationRecord>(),
            inox_render::UPSCALE_ACCUMULATION_RECORD_BYTES as usize
        );
        let dimensions = inox_render::FrameDimensions::new(1, 1).unwrap();
        let requirements = dimensions.upscale_storage_requirements().unwrap();
        assert!(requirements.partials_per_pixel > 1);
        let destination = storage(device, 32, "1x1 downscale destination", false);
        let scratch_a = storage(
            device,
            requirements.area_scratch_bytes,
            "1x1 area partials A",
            false,
        );
        let scratch_b = storage(
            device,
            requirements.area_scratch_bytes,
            "1x1 area partials B",
            false,
        );
        let area_params = uniform(device, 32, "1x1 area reduction parameters");
        let upscale = pipeline(device, "compute_wavefront_upscale.wgsl");
        let group = upscale_group(
            device,
            &upscale,
            UpscaleGroupBuffers {
                constants: &constants_buffer,
                source: &source,
                destination: &destination,
                scratch_a: &scratch_a,
                scratch_b: &scratch_b,
                params: &area_params,
            },
            "1x1 area downscale bind group",
        );

        write(
            queue,
            &area_params,
            &bytes_u32(&[1, 0, requirements.partials_per_pixel, 0, 0, 1, 0, 0]),
        );
        dispatch(
            device,
            queue,
            &upscale,
            &[&group],
            requirements.partials_per_pixel.div_ceil(8),
            requirements.content_pixel_count.div_ceil(8),
            1,
        );
        let first_stage = read(device, queue, &scratch_a);
        let mut weight_sum = 0.0f32;
        let mut active_partials = 0u32;
        for partial_index in 0..requirements.area_scratch_records as usize {
            let sample_weight = f32_at(&first_stage, partial_index * 8 + 6);
            assert!(
                sample_weight.is_finite() && sample_weight <= 256.0,
                "one partial invocation must cover at most 256 source pixels, got {sample_weight}"
            );
            if sample_weight > 0.0 {
                active_partials += 1;
            }
            weight_sum += sample_weight;
        }
        assert_eq!(
            active_partials,
            (render_size.0 * render_size.1).div_ceil(256)
        );
        assert_eq!(weight_sum, (render_size.0 * render_size.1) as f32);

        let mut partials_per_pixel = requirements.partials_per_pixel;
        let mut input_scratch_index = 0u32;
        while partials_per_pixel > 1 {
            let reduced_partials = partials_per_pixel.div_ceil(256);
            let output_scratch_index = 1 - input_scratch_index;
            write(
                queue,
                &area_params,
                &bytes_u32(&[
                    2,
                    partials_per_pixel,
                    reduced_partials,
                    input_scratch_index,
                    output_scratch_index,
                    1,
                    0,
                    0,
                ]),
            );
            dispatch(
                device,
                queue,
                &upscale,
                &[&group],
                reduced_partials.div_ceil(8),
                requirements.content_pixel_count.div_ceil(8),
                1,
            );
            partials_per_pixel = reduced_partials;
            input_scratch_index = output_scratch_index;
        }
        write(
            queue,
            &area_params,
            &bytes_u32(&[0, 0, 1, input_scratch_index, 0, 1, 0, 0]),
        );
        dispatch(device, queue, &upscale, &[&group], 1, 1, 1);
        let output = read(device, queue, &destination);
        let actual: [f32; 6] = std::array::from_fn(|index| {
            let offset = index * 4;
            f32::from_ne_bytes(output[offset..offset + 4].try_into().unwrap())
        });
        for (actual, expected) in actual.into_iter().zip([0.5, 0.25, 0.25, 1.0, 1.0, 2.0]) {
            assert!(
                (actual - expected).abs() < 0.0001,
                "1x1 area average differs: actual={actual}, expected={expected}"
            );
        }
        assert_eq!(u32_at(&output, 6), 5);
        assert_eq!(u32_at(&output, 7), 7);
    }

    #[test]
    fn headless_production_upscale_uses_staged_params_in_one_frame_submission() {
        let _working_directory =
            WorkingDirectoryGuard::enter(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let context = Arc::new(Context::default());
        inox_render::register_resource_types(context.shared_data(), context.message_hub());
        let Some(render_context) = block_on(RenderContext::create_headless(
            context.shared_data().clone(),
            context.message_hub().clone(),
        )) else {
            eprintln!("SKIPPED: production upscale test requires a native WebGPU adapter");
            return;
        };
        let render_context = Arc::new(render_context);
        render_context
            .try_set_surface_size(1, 1)
            .expect("1x1 output must fit negotiated storage limits");

        let render_size = (1920u32, 1080u32);
        let source_pixel_count = (render_size.0 * render_size.1) as usize;
        let source_bytes =
            source_pixel_count as u64 * std::mem::size_of::<AccumulationRecord>() as u64;
        if source_bytes
            > render_context
                .webgpu
                .device
                .limits()
                .max_storage_buffer_binding_size
            || source_bytes > render_context.webgpu.device.limits().max_buffer_size
        {
            eprintln!("SKIPPED: adapter cannot bind the fixed 1920x1080 accumulation source");
            return;
        }

        let source = render_context
            .global_buffers()
            .vector_with_id::<AccumulationRecord>(WAVEFRONT_FINAL_ACCUMULATOR_ID);
        {
            let mut source = source.write().unwrap();
            source.resize(source_pixel_count, AccumulationRecord::default());
            for (index, pixel) in source.iter_mut().enumerate() {
                let red = if index % (render_size.0 as usize) < render_size.0 as usize / 2 {
                    0.25
                } else {
                    0.75
                };
                pixel.radiance_and_weight = [red, red * 0.5, 0.25, 1.0];
                pixel.first_and_second_moment = [red * 2.0, red * 4.0];
                pixel.history_length = 5;
                pixel.flags = 7;
            }
        }

        let pipeline_resource_path = inox_filesystem::convert_from_local_path(
            &Data::platform_data_folder(),
            &PathBuf::from(COMPUTE_WAVEFRONT_UPSCALE_PIPELINE),
        );
        let pipeline_resource_id =
            generate_uid_from_string(pipeline_resource_path.to_str().unwrap());
        let mut shader = Shader::create_from_data(
            context.shared_data(),
            context.message_hub(),
            generate_random_uid(),
            &ShaderData {
                spirv_code: Vec::new(),
                wgsl_code: production_shader("compute_wavefront_upscale.wgsl"),
            },
        );
        shader.set_path(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../data_raw/shaders/wgsl/compute_wavefront_upscale.wgsl"),
        );
        let shader = context.shared_data().add_resource(
            context.message_hub(),
            generate_random_uid(),
            shader,
        );
        let pipeline = ComputePipeline::from_shader(
            pipeline_resource_path,
            context.shared_data(),
            context.message_hub(),
            shader,
        );
        context
            .shared_data()
            .add_resource(context.message_hub(), pipeline_resource_id, pipeline);

        let mut pass = ComputeWavefrontUpscalePass::create(&context, &render_context);
        assert!(pass.is_active(&render_context));
        pass.init(&render_context);
        {
            let mut source = source.write().unwrap();
            assert!(render_context.update_buffer(&mut *source));
        }

        let surface_texture =
            render_context
                .webgpu
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("production upscale test surface view"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
        let surface_view: TextureView = surface_texture
            .create_view(&wgpu::TextureViewDescriptor::default())
            .into();
        let output = render_context
            .global_buffers()
            .vector_with_id::<AccumulationRecord>(WAVEFRONT_UPSCALED_ACCUMULATOR_ID);
        let output_id = output.read().unwrap().buffer_id();
        let source_id = source.read().unwrap().buffer_id();
        let readback_bytes = 3 * std::mem::size_of::<AccumulationRecord>() as u64;
        let staging = render_context
            .webgpu
            .device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("production upscale single-frame readback"),
                size: readback_bytes,
                mapped_at_creation: false,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            });

        let mut frame = render_context.new_command_buffer();
        pass.update(&render_context, &surface_view, &mut frame);
        {
            let buffers = render_context.buffers();
            let source_buffer = buffers
                .get(&source_id)
                .and_then(|buffer| buffer.gpu_buffer())
                .expect("production upscale pass must bind its source accumulator");
            let output_buffer = buffers
                .get(&output_id)
                .and_then(|buffer| buffer.gpu_buffer())
                .expect("production upscale pass must bind its output accumulator");
            let record_bytes = std::mem::size_of::<AccumulationRecord>() as u64;
            frame
                .encoder
                .copy_buffer_to_buffer(source_buffer, 0, &staging, 0, record_bytes);
            frame.encoder.copy_buffer_to_buffer(
                source_buffer,
                (render_size.0 as u64 / 2) * record_bytes,
                &staging,
                record_bytes,
                record_bytes,
            );
            frame.encoder.copy_buffer_to_buffer(
                output_buffer,
                0,
                &staging,
                record_bytes * 2,
                record_bytes,
            );
        }
        render_context.set_command_buffer(frame);
        render_context.submit_command_buffer();

        let slice = staging.slice(..);
        let mapped = Arc::new(std::sync::Mutex::new(None));
        let mapped_clone = mapped.clone();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            *mapped_clone.lock().unwrap() = Some(result);
        });
        poll(&render_context.webgpu.device);
        assert!(matches!(*mapped.lock().unwrap(), Some(Ok(()))));
        let readback = slice
            .get_mapped_range()
            .expect("single frame readback must be accessible")
            .to_vec();
        staging.unmap();
        assert_eq!(f32_at(&readback, 0), 0.25, "first source pixel upload");
        assert_eq!(f32_at(&readback, 8), 0.75, "source center upload");
        let output = &readback[64..96];
        for (offset, expected) in [0.5f32, 0.25, 0.25, 1.0, 1.0, 2.0].into_iter().enumerate() {
            let byte_offset = offset * std::mem::size_of::<f32>();
            let actual =
                f32::from_ne_bytes(output[byte_offset..byte_offset + 4].try_into().unwrap());
            assert!(
                (actual - expected).abs() < 0.0001,
                "production 1x1 area average component {offset}: actual={actual}, expected={expected}"
            );
        }
        assert_eq!(u32_at(output, 6), 5);
        assert_eq!(u32_at(output, 7), 7);
    }

    #[test]
    fn headless_dispatch_args_follow_gpu_queue_count() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: indirect dispatch test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let header = storage(device, 6 * 4, "dispatch queue header", false);
        let args = storage(device, 3 * 4, "dispatch arguments", false);
        let dispatch_pipeline = pipeline(device, "compute_wavefront_dispatch.wgsl");
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("queue-count dispatch bind group"),
            layout: &dispatch_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: args.as_entire_binding(),
                },
            ],
        });

        for (count, expected_groups) in [(0u32, 0u32), (1, 1), (64, 1), (65, 2)] {
            write(queue, &header, &bytes_u32(&[1, count, 128, 0, 128, 0]));
            write(queue, &args, &bytes_u32(&[0, 0, 0]));
            dispatch(device, queue, &dispatch_pipeline, &[&group], 1, 1, 1);
            let output = read(device, queue, &args);
            let actual = [
                u32::from_ne_bytes(output[0..4].try_into().unwrap()),
                u32::from_ne_bytes(output[4..8].try_into().unwrap()),
                u32::from_ne_bytes(output[8..12].try_into().unwrap()),
            ];
            let expected_yz = if count == 0 { 0 } else { 1 };
            assert_eq!(actual, [expected_groups, expected_yz, expected_yz]);
        }
    }

    fn scene_words() -> Vec<u32> {
        use inox_render::{PackedSceneBuilder, SceneTableKind};
        let mut builder = PackedSceneBuilder::new();
        builder.append_words(SceneTableKind::Indices, &[0, 1, 2], 1);
        builder.append_words(SceneTableKind::VertexPositions, &[0; 3], 1);
        builder.append_words(SceneTableKind::Instances, &[0, 0, 0, 0], 4);
        builder.append_words(SceneTableKind::Transforms, &[0; 16], 16);
        builder.append_words(SceneTableKind::Meshes, &[0; 16], 16);
        builder.append_words(SceneTableKind::Meshlets, &[0; 20], 20);
        builder.append_words(SceneTableKind::Bvh, &[0; 16], 8);
        builder.append_words(SceneTableKind::Materials, &[0; 48], 48);
        builder.append_words(SceneTableKind::Textures, &[0; 4], 4);
        let mut scene = builder.finish();
        let _indices = scene.range(SceneTableKind::Indices).offset_words;
        let vertices = scene.range(SceneTableKind::VertexPositions).offset_words;
        let transforms = scene.range(SceneTableKind::Transforms).offset_words;
        let meshes = scene.range(SceneTableKind::Meshes).offset_words;
        let meshlets = scene.range(SceneTableKind::Meshlets).offset_words;
        let bvh = scene.range(SceneTableKind::Bvh).offset_words;
        let materials = scene.range(SceneTableKind::Materials).offset_words;
        let words = scene.words_mut();
        // Three distinct 10-bit-unorm vertices: origin, +Y, and +X.  The shader
        // expands these from the transform bounding box into a nondegenerate triangle.
        words[vertices as usize..vertices as usize + 3].copy_from_slice(&[
            0,
            1023 << 10,
            1023 << 20,
        ]);
        words[transforms as usize..transforms as usize + 16].copy_from_slice(&[
            0,
            0,
            0,
            1.0f32.to_bits(),
            0,
            0,
            0,
            1.0f32.to_bits(),
            (-1.0f32).to_bits(),
            (-1.0f32).to_bits(),
            (-1.0f32).to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
        ]);
        words[meshes as usize..meshes as usize + 16]
            .copy_from_slice(&[0, 0, 0, 0, 0, 1, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0]);
        words[meshlets as usize..meshlets as usize + 20]
            .copy_from_slice(&[0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut node = [0u32; 16];
        for base in [0usize, 8] {
            node[base] = (-1.0f32).to_bits();
            node[base + 1] = (-1.0f32).to_bits();
            node[base + 2] = (-1.0f32).to_bits();
            node[base + 3] = u32::MAX;
            node[base + 4] = 1.0f32.to_bits();
            node[base + 5] = 1.0f32.to_bits();
            node[base + 6] = 1.0f32.to_bits();
        }
        node[7] = 0;
        node[15] = 0;
        words[bvh as usize..bvh as usize + 16].copy_from_slice(&node);
        words[materials as usize + 20..materials as usize + 23].copy_from_slice(&[
            0.8f32.to_bits(),
            0.4f32.to_bits(),
            0.2f32.to_bits(),
        ]);
        words[materials as usize + 24..materials as usize + 27].copy_from_slice(&[
            0.1f32.to_bits(),
            0.05f32.to_bits(),
            0.02f32.to_bits(),
        ]);
        scene.words().to_vec()
    }

    #[test]
    fn native_pc_shader_path_uses_scalar_texture_bindings() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native PC shader coverage requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let source = production_shader_with_texture_array("compute_wavefront_shade.wgsl", true);
        assert!(!source.contains("binding_array<"));
        for atlas in 1..=8 {
            assert!(source.contains(&format!("var texture_{atlas}_: texture_2d_array<f32>;")));
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native scalar shade coverage"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
        });
        let _ = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("native scalar shade coverage"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
    }

    #[test]
    fn native_low_storage_path_pipelines_compile_with_four_storage_buffers() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native low-storage shader coverage requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        for shader in [
            "compute_wavefront_low_storage_surface.wgsl",
            "compute_wavefront_low_storage_path.wgsl",
        ] {
            let source = production_shader_with_texture_array(shader, true);
            assert!(
                source.matches("var<storage").count() <= 4,
                "{shader} exceeds the four-storage-buffer profile"
            );
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(shader),
                source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
            });
            let _ = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(shader),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
        }
    }

    #[test]
    fn native_low_storage_path_writes_a_finite_sample_record() {
        let Some(gpu) = estimator_gpu(&scene_words()) else {
            eprintln!("SKIPPED: low-storage path dispatch requires a WebGPU adapter");
            return;
        };
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        queue.write_buffer(&gpu.constant, 112, &bytes_f32(&[-0.25, -0.25, 1.0, 1.0]));
        queue.write_buffer(&gpu.constant, 304, &bytes_f32(&[-0.25, -0.25, -1.0, 1.0]));
        queue.write_buffer(&gpu.constant, 404, &8u32.to_ne_bytes());
        queue.write_buffer(&gpu.constant, 424, &(256u32 | (4u32 << 16)).to_ne_bytes());

        let surface = storage(device, 8 * 4, "low-storage surface record", false);
        let gbuffer_world = storage(device, 4 * 4, "low-storage GBuffer world", false);
        let gbuffer_material = storage(device, 4 * 4, "low-storage GBuffer material", false);
        let surface_source = production_shader_with_texture_array(
            "compute_wavefront_low_storage_surface.wgsl",
            true,
        );
        let surface_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("low-storage primary surface"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(surface_source)),
        });
        let surface_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("low-storage primary surface"),
            layout: None,
            module: &surface_module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let surface_group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("low-storage surface scene group"),
            layout: &surface_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let surface_group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("low-storage surface output group"),
            layout: &surface_pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: surface.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gbuffer_world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: gbuffer_material.as_entire_binding(),
                },
            ],
        });
        let mut surface_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("low-storage surface command encoder"),
        });
        {
            let mut pass = surface_encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("low-storage surface compute"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&surface_pipeline);
            pass.set_bind_group(0, &surface_group0, &[]);
            pass.set_bind_group(1, &surface_group1, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        queue.submit(Some(surface_encoder.finish()));
        let surface_result = read(device, queue, &surface);
        let material_result = read(device, queue, &gbuffer_material);
        assert_eq!(u32_at(&surface_result, 7), 1);
        assert_eq!(f32_at(&material_result, 1), 1.0);

        let history = storage(device, 8 * 4, "low-storage history", false);
        write(queue, &history, &bytes_u32(&[0, 0, 0, 0, 0, 0, 0, 1]));
        let final_accumulator = storage(device, 8 * 4, "low-storage final accumulator", false);
        write(queue, &final_accumulator, &bytes_u32(&[0; 8]));

        let source =
            production_shader_with_texture_array("compute_wavefront_low_storage_path.wgsl", true);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("low-storage path dispatch"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("low-storage path dispatch"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("low-storage path scene group"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("low-storage path sample group"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: surface.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: gpu.textures.as_entire_binding(),
                },
            ],
        });
        let group2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("low-storage scalar environment atlas"),
            layout: &pipeline.get_bind_group_layout(2),
            entries: &std::iter::once(wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Sampler(&gpu.sampler),
            })
            .chain((1..=8).map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&gpu.texture_view),
            }))
            .collect::<Vec<_>>(),
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("low-storage path command encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("low-storage path compute"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group0, &[]);
            pass.set_bind_group(1, &group1, &[]);
            pass.set_bind_group(2, &group2, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        queue.submit(Some(encoder.finish()));
        let output = read(device, queue, &final_accumulator);

        assert_eq!(f32_at(&output, 3), 1.0);
        assert!((0..4).all(|component| f32_at(&output, component).is_finite()));
        assert!(f32_at(&output, 0) > 0.0);
    }

    #[test]
    fn surface_pass_maps_render_pixels_to_output_visibility_and_depth() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native surface mapping test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let surface_size = (4u32, 2u32);
        let render_size = (2u32, 1u32);
        let scene_data = scene_words();
        let mut constants = vec![0u8; CONSTANT_BYTES];
        for matrix in 0..5 {
            for diagonal in 0..4 {
                constants[(matrix * 16 + diagonal * 5) * 4..][..4]
                    .copy_from_slice(&1.0f32.to_ne_bytes());
            }
        }
        constants[320..324].copy_from_slice(&(surface_size.0 as f32).to_ne_bytes());
        constants[324..328].copy_from_slice(&(surface_size.1 as f32).to_ne_bytes());
        constants[328..332].copy_from_slice(&(render_size.0 as f32).to_ne_bytes());
        constants[332..336].copy_from_slice(&(render_size.1 as f32).to_ne_bytes());
        constants[352..356].copy_from_slice(&scene_data[32].to_ne_bytes());
        let constant = uniform(device, CONSTANT_BYTES as u64, "scaled surface constants");
        write(queue, &constant, &constants);
        let scene = storage(
            device,
            (scene_data.len() * 4) as u64,
            "scaled surface scene",
            false,
        );
        write(queue, &scene, &bytes_u32(&scene_data));

        let visibility = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scaled surface visibility"),
            size: wgpu::Extent3d {
                width: render_size.0,
                height: render_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &visibility,
                mip_level: 0,
                origin: Default::default(),
                aspect: wgpu::TextureAspect::All,
            },
            &bytes_u32(&vec![256u32; (render_size.0 * render_size.1) as usize]),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(render_size.0 * 4),
                rows_per_image: Some(render_size.1),
            },
            visibility.size(),
        );
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scaled surface depth"),
            size: wgpu::Extent3d {
                width: render_size.0,
                height: render_size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("scaled surface depth encoder"),
        });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scaled surface depth clear"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.create_view(&Default::default()),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.5),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        queue.submit(Some(encoder.finish()));
        poll(device);

        let gbuffer_bytes = (render_size.0 * render_size.1 * 16) as u64;
        let g0 = storage(device, gbuffer_bytes, "scaled surface world", false);
        let g1 = storage(device, gbuffer_bytes, "scaled surface material", false);
        let g2 = storage(device, gbuffer_bytes, "scaled surface auxiliary", false);
        let surface = pipeline(device, "compute_wavefront_surface.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scaled surface constants group"),
            layout: &surface.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scaled surface inputs group"),
            layout: &surface.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &visibility.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &depth.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: g0.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: g1.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: g2.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &surface, &[&group0, &group1], 1, 1, 1);
        let world = read(device, queue, &g0);
        let read_position = |pixel: usize| -> [f32; 3] {
            std::array::from_fn(|component| {
                let offset = pixel * 16 + component * 4;
                f32::from_ne_bytes(world[offset..offset + 4].try_into().unwrap())
            })
        };
        let first = read_position(0);
        let second = read_position(1);
        for (actual, expected) in first.into_iter().zip([-0.5f32, 0.0, 0.5]) {
            assert!(
                (actual - expected).abs() < 0.001,
                "first render pixel: {first:?}"
            );
        }
        for (actual, expected) in second.into_iter().zip([0.5f32, 0.0, 0.5]) {
            assert!(
                (actual - expected).abs() < 0.001,
                "second render pixel: {second:?}"
            );
        }
        assert_eq!(
            u32::from_ne_bytes(world[12..16].try_into().unwrap()),
            0x3c00_3c00,
            "surface pass must preserve the packed -Z normal bits"
        );
    }

    #[test]
    fn surface_pass_rejects_degenerate_triangle_before_spp_progress() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: degenerate surface regression requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        if device.limits().max_storage_buffers_per_shader_stage < 7 {
            eprintln!("SKIPPED: degenerate surface regression requires seven storage buffers");
            return;
        }

        let mut scene_data = scene_words();
        let vertices_offset = scene_data[8] as usize;
        scene_data[vertices_offset..vertices_offset + 3].fill(0);
        let scene = storage(
            device,
            (scene_data.len() * 4) as u64,
            "degenerate surface scene",
            false,
        );
        write(queue, &scene, &bytes_u32(&scene_data));

        let mut constants = vec![0u8; CONSTANT_BYTES];
        for matrix in 0..5 {
            for diagonal in 0..4 {
                constants[(matrix * 16 + diagonal * 5) * 4..][..4]
                    .copy_from_slice(&1.0f32.to_ne_bytes());
            }
        }
        constants[320..336].copy_from_slice(&bytes_f32(&[1.0, 1.0, 1.0, 1.0]));
        constants[352..356].copy_from_slice(&scene_data[32].to_ne_bytes());
        constants[416..420].copy_from_slice(&1u32.to_ne_bytes());
        constants[420..424].copy_from_slice(&1u32.to_ne_bytes());
        constants[424..428].copy_from_slice(&1u32.to_ne_bytes());
        constants[428..432].copy_from_slice(&1u32.to_ne_bytes());
        let constant = uniform(
            device,
            CONSTANT_BYTES as u64,
            "degenerate surface constants",
        );
        write(queue, &constant, &constants);

        let visibility = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("degenerate surface visibility"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &visibility,
                mip_level: 0,
                origin: Default::default(),
                aspect: wgpu::TextureAspect::All,
            },
            &bytes_u32(&[256]),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            visibility.size(),
        );
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("degenerate surface depth"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let mut depth_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("degenerate surface depth encoder"),
        });
        {
            let _pass = depth_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("degenerate surface depth clear"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.create_view(&Default::default()),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.5),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        queue.submit(Some(depth_encoder.finish()));
        poll(device);

        let gbuffer_bytes = 16;
        let g0 = storage(device, gbuffer_bytes, "degenerate surface world", false);
        let g1 = storage(device, gbuffer_bytes, "degenerate surface material", false);
        let g2 = storage(device, gbuffer_bytes, "degenerate surface auxiliary", false);
        let surface = pipeline(device, "compute_wavefront_surface.wgsl");
        let surface0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("degenerate surface constants"),
            layout: &surface.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: scene.as_entire_binding(),
                },
            ],
        });
        let surface1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("degenerate surface inputs"),
            layout: &surface.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &visibility.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &depth.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: g0.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: g1.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: g2.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &surface, &[&surface0, &surface1], 1, 1, 1);
        let world = read(device, queue, &g0);
        let material = read(device, queue, &g1);
        let surface_marker = f32_at(&material, 1);
        let decoded_normal = decode_packed_normal(u32_at(&world, 3));
        let decoded_normal_is_valid = decoded_normal.iter().all(|value| value.is_finite())
            && decoded_normal
                .iter()
                .map(|value| value * value)
                .sum::<f32>()
                > 1.0e-6;

        let ray_header = storage(device, 24, "degenerate primary header", false);
        let rays = storage(device, 64, "degenerate primary rays", false);
        let history = storage(device, 32, "degenerate primary history", false);
        let indirect = storage(device, 32, "degenerate primary indirect", false);
        write(queue, &ray_header, &bytes_u32(&[1, 0, 1, 0, 1, 0]));
        let primary = pipeline(device, "compute_wavefront_primary.wgsl");
        let primary0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("degenerate primary constants"),
            layout: &primary.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: constant.as_entire_binding(),
            }],
        });
        let primary1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("degenerate primary inputs"),
            layout: &primary.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: g0.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: g1.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: rays.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: scene.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &primary, &[&primary0, &primary1], 1, 1, 1);
        let queued_primary_rays = u32_at(&read(device, queue, &ray_header), 1);
        let history_sample_count = u32_at(&read(device, queue, &history), 6);
        let target_spp = 1;

        assert_eq!(
            history_sample_count, 0,
            "invalid geometry must not synthesize history samples"
        );
        assert!(
            surface_marker != 1.0 || queued_primary_rays > 0 || history_sample_count >= target_spp,
            "degenerate surface remained active without SPP progress: marker={surface_marker}, decoded_normal={decoded_normal:?}, decoded_normal_is_valid={decoded_normal_is_valid}, primary_rays={queued_primary_rays}, history_samples={history_sample_count}, target_spp={target_spp}"
        );
        assert_eq!(
            surface_marker, 0.0,
            "degenerate geometry must be excluded from the active-surface mask"
        );
        assert_eq!(
            queued_primary_rays, 0,
            "degenerate geometry must not enqueue a primary ray"
        );
    }

    #[test]
    fn headless_gpu_runs_portable_layout_causal_wavefront_smoke() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: native causal wavefront smoke test requires a WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        if device.limits().max_storage_buffers_per_shader_stage < 6 {
            eprintln!("SKIPPED: causal native wavefront smoke requires six storage buffers for production shade; adapter limit is {} (causal prefix excludes transparency/next-bounce/direct/AO/denoise/upscale; direct/AO are seeded for composite)", device.limits().max_storage_buffers_per_shader_stage);
            return;
        }
        let mut constants = vec![0u8; CONSTANT_BYTES];
        for matrix in 0..5 {
            for diagonal in 0..4 {
                constants[(matrix * 16 + diagonal * 5) * 4..][..4]
                    .copy_from_slice(&1.0f32.to_ne_bytes());
            }
        }
        constants[320..324].copy_from_slice(&(WIDTH as f32).to_ne_bytes());
        constants[324..328].copy_from_slice(&(HEIGHT as f32).to_ne_bytes());
        constants[328..332].copy_from_slice(&(WIDTH as f32).to_ne_bytes());
        constants[332..336].copy_from_slice(&(HEIGHT as f32).to_ne_bytes());
        constants[336..340].copy_from_slice(&1u32.to_ne_bytes());
        // Use texture metadata entry zero so shade must take the sampled environment path.
        constants[412..416].copy_from_slice(&0u32.to_ne_bytes());
        constants[352..356].copy_from_slice(&52u32.to_ne_bytes());
        constants[404..408].copy_from_slice(&8u32.to_ne_bytes());
        constants[408..412].copy_from_slice(&2u32.to_ne_bytes());
        constants[416..420].copy_from_slice(&1u32.to_ne_bytes());
        constants[424..428].copy_from_slice(&(256u32 | (1u32 << 16)).to_ne_bytes());
        constants[428..432].copy_from_slice(&(WIDTH * HEIGHT).to_ne_bytes());
        let constant = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("causal constants"),
            size: CONSTANT_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        write(queue, &constant, &constants);
        let scene_data = scene_words();
        let expected_ranges = [
            (52u32, 3u32, 1u32),
            (55, 3, 1),
            (0, 0, 0),
            (60, 4, 4),
            (64, 16, 16),
            (80, 16, 16),
            (100, 20, 20),
            (120, 16, 8),
            (144, 48, 48),
            (192, 4, 4),
        ];
        for (kind, (offset, count, stride)) in expected_ranges.into_iter().enumerate() {
            let base = 4 + kind * 4;
            assert_eq!(scene_data[base], offset, "scene table {kind} offset");
            assert_eq!(scene_data[base + 1], count, "scene table {kind} count");
            assert_eq!(scene_data[base + 2], stride, "scene table {kind} stride");
        }
        assert_eq!(&scene_data[52..55], &[0, 1, 2]);
        assert_eq!(&scene_data[60..64], &[0, 0, 0, 0]);
        assert_eq!(scene_data[80 + 3], 0, "mesh material index");
        assert_eq!(scene_data[80 + 7], 3, "mesh index count");
        let scene = storage(
            device,
            (scene_data.len() * 4) as u64,
            "packed causal scene",
            false,
        );
        write(queue, &scene, &bytes_u32(&scene_data));
        let visibility = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("causal visibility"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("causal depth"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let vis = vec![256u32; PIXELS];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &visibility,
                mip_level: 0,
                origin: Default::default(),
                aspect: wgpu::TextureAspect::All,
            },
            &bytes_u32(&vis),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: Some(HEIGHT),
            },
            visibility.size(),
        );
        let mut depth_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("causal depth clear"),
        });
        {
            let _pass = depth_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("causal depth clear pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth.create_view(&Default::default()),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.5),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        queue.submit(Some(depth_encoder.finish()));
        poll(device);
        let g0 = storage(
            device,
            (PIXELS * 16) as u64,
            "causal gbuffer position",
            false,
        );
        let g1 = storage(
            device,
            (PIXELS * 16) as u64,
            "causal gbuffer material",
            false,
        );
        let g2 = storage(
            device,
            (PIXELS * 16) as u64,
            "causal gbuffer auxiliary",
            false,
        );
        // Keep the scene's TLAS index coupled to the packed header, not a compile-time offset.
        constants[352..356].copy_from_slice(&scene_data[32].to_ne_bytes());
        write(queue, &constant, &constants);
        let surface = pipeline(device, "compute_wavefront_surface.wgsl");
        let surface0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("surface constants"),
            layout: &surface.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: scene.as_entire_binding(),
                },
            ],
        });
        let surface1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("surface inputs"),
            layout: &surface.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &visibility.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &depth.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: g0.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: g1.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: g2.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &surface, &[&surface0, &surface1], 1, 1, 1);
        let g0_bytes = read(device, queue, &g0);
        let g1_bytes = read(device, queue, &g1);
        let g2_bytes = read(device, queue, &g2);
        let position = [
            f32_at(&g0_bytes, 0),
            f32_at(&g0_bytes, 1),
            f32_at(&g0_bytes, 2),
        ];
        let packed_normal = u32_at(&g0_bytes, 3);
        let material = f32_at(&g1_bytes, 0);
        let decoded_normal = decode_packed_normal(packed_normal);
        let expected_position = [-0.75f32, 0.75, 0.5];
        let position_matches = position
            .iter()
            .zip(expected_position)
            .all(|(actual, expected)| (*actual - expected).abs() < 1.0e-5);
        let normal_matches = decoded_normal
            .iter()
            .zip([0.0f32, 0.0, -1.0])
            .all(|(actual, expected)| (*actual - expected).abs() < 1.0e-3);
        let instance_metadata = f32_at(&g2_bytes, 1) as u32;
        let surface_ok = position.iter().all(|v| v.is_finite())
            && position_matches
            && packed_normal == 0x3c003c00
            && normal_matches
            && material == 0.0
            && instance_metadata == 0;
        stage(
            "surface",
            surface_ok,
            format!(
                "position={position:?} expected={expected_position:?}, packed_normal={packed_normal:#010x}, decoded_normal={decoded_normal:?}, material={material}, instance={instance_metadata}"
            ),
        );
        let ray_header = storage(device, 24, "causal ray header", false);
        let rays = storage(device, (PIXELS * 64) as u64, "causal rays", false);
        let history = storage(
            device,
            (PIXELS * 32) as u64,
            "causal progressive history",
            false,
        );
        let indirect = storage(
            device,
            (PIXELS * 32) as u64,
            "causal indirect scratch",
            false,
        );
        write(queue, &history, &vec![0u8; PIXELS * 32]);
        write(queue, &indirect, &vec![0u8; PIXELS * 32]);
        write(
            queue,
            &ray_header,
            &bytes_u32(&[1, 0, PIXELS as u32, 0, PIXELS as u32, 0]),
        );
        let primary = pipeline(device, "compute_wavefront_primary.wgsl");
        let primary0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("primary constants"),
            layout: &primary.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: constant.as_entire_binding(),
            }],
        });
        let primary1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("primary queues"),
            layout: &primary.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: g0.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: g1.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: rays.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: scene.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &primary, &[&primary0, &primary1], 1, 1, 1);
        let ray_header_bytes = read(device, queue, &ray_header);
        let ray_bytes = read(device, queue, &rays);
        let count = u32_at(&ray_header_bytes, 1);
        let ray_pixel = u32_at(&ray_bytes, 12);
        let ray_depth = u32_at(&ray_bytes, 13);
        let ray_flags = u32_at(&ray_bytes, 14);
        let direction = (4..8).map(|i| f32_at(&ray_bytes, i)).collect::<Vec<_>>();
        let throughput = (8..12).map(|i| f32_at(&ray_bytes, i)).collect::<Vec<_>>();
        stage(
            "primary",
            count > 0
                && count <= PIXELS as u32
                && (0..12).all(|i| f32_at(&ray_bytes, i).is_finite())
                && direction[..3].iter().map(|value| value * value).sum::<f32>() > 1.0e-6
                && throughput.iter().all(|value| *value > 0.0)
                && ray_pixel < PIXELS as u32
                && ray_depth == 1
                && ray_flags == RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            format!(
                "count={count}, pixel={ray_pixel}, depth={ray_depth}, origin=({}, {}, {}), direction={direction:?}, throughput={throughput:?}",
                f32_at(&ray_bytes, 0),
                f32_at(&ray_bytes, 1),
                f32_at(&ray_bytes, 2)
            ),
        );
        let dispatch_args = storage(device, 12, "causal dispatch args", true);
        let dispatch_pipe = pipeline(device, "compute_wavefront_dispatch.wgsl");
        let dispatch_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("primary dispatch"),
            layout: &dispatch_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: dispatch_args.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &dispatch_pipe, &[&dispatch_group], 1, 1, 1);
        let args = read(device, queue, &dispatch_args);
        stage(
            "dispatch",
            u32_at(&args, 0) > 0 && u32_at(&args, 1) == 1,
            format!(
                "args=[{}, {}, {}]",
                u32_at(&args, 0),
                u32_at(&args, 1),
                u32_at(&args, 2)
            ),
        );
        let hit_header = storage(device, 24, "causal hit header", false);
        let hits = storage(device, (PIXELS * 32) as u64, "causal hits", false);
        write(
            queue,
            &hit_header,
            &bytes_u32(&[1, 0, PIXELS as u32, 0, PIXELS as u32, 0]),
        );
        let traversal = pipeline(device, "compute_wavefront_traversal.wgsl");
        let traversal0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("traversal scene"),
            layout: &traversal.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: scene.as_entire_binding(),
                },
            ],
        });
        let traversal1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("traversal queues"),
            layout: &traversal.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: rays.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: hits.as_entire_binding(),
                },
            ],
        });
        dispatch(
            device,
            queue,
            &traversal,
            &[&traversal0, &traversal1],
            u32_at(&args, 0),
            1,
            1,
        );
        let hit_header_bytes = read(device, queue, &hit_header);
        let hit_bytes = read(device, queue, &hits);
        let hit_count = u32_at(&hit_header_bytes, 1);
        let inspected_hits = hit_count.min(PIXELS as u32) as usize;
        let mut valid_hit_or_miss = 0usize;
        for hit_index in 0..inspected_hits {
            let base = hit_index * 8;
            let distance = f32_at(&hit_bytes, base);
            let visibility = u32_at(&hit_bytes, base + 1);
            let barycentric = [f32_at(&hit_bytes, base + 4), f32_at(&hit_bytes, base + 5)];
            let ray_index = u32_at(&hit_bytes, base + 6);
            let flags = u32_at(&hit_bytes, base + 7);
            let finite_record = distance.is_finite()
                && distance > 0.0
                && barycentric.iter().all(|value| value.is_finite())
                && ray_index < count
                && flags <= 1;
            let explicit_miss = visibility == 0 && flags == 0 && distance >= 499.0;
            let valid_hit = visibility != 0 && flags == 1 && distance < 499.0;
            if finite_record && (explicit_miss || valid_hit) {
                valid_hit_or_miss += 1;
            }
        }
        stage(
            "traversal",
            hit_count > 0
                && hit_count <= count
                && u32_at(&hit_header_bytes, 3) == 0
                && valid_hit_or_miss > 0,
            format!(
                "rays={count}, hits={hit_count}, valid_hit_or_miss={valid_hit_or_miss}, overflow={}",
                u32_at(&hit_header_bytes, 3)
            ),
        );
        let hit_args = storage(device, 12, "causal hit dispatch args", true);
        let hit_dispatch_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hit dispatch"),
            layout: &dispatch_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: hit_args.as_entire_binding(),
                },
            ],
        });
        dispatch(
            device,
            queue,
            &dispatch_pipe,
            &[&hit_dispatch_group],
            1,
            1,
            1,
        );
        let hit_args_bytes = read(device, queue, &hit_args);
        stage(
            "hit dispatch",
            hit_count == 0 || u32_at(&hit_args_bytes, 0) > 0,
            format!("hits={hit_count}, args={}", u32_at(&hit_args_bytes, 0)),
        );
        let expected_ray_index = (0..inspected_hits)
            .find(|hit_index| {
                let base = hit_index * 8;
                let distance = f32_at(&hit_bytes, base);
                let visibility = u32_at(&hit_bytes, base + 1);
                let ray_index = u32_at(&hit_bytes, base + 6);
                let flags = u32_at(&hit_bytes, base + 7);
                distance.is_finite()
                    && distance > 0.0
                    && ray_index < count
                    && ((visibility == 0 && flags == 0 && distance >= 499.0)
                        || (visibility != 0 && flags == 1 && distance < 499.0))
            })
            .map(|hit_index| u32_at(&hit_bytes, hit_index * 8 + 6) as usize)
            .expect("traversal must produce a valid hit or miss record");
        let expected_pixel = u32_at(&ray_bytes, expected_ray_index * 16 + 12) as usize;
        let indirect = storage(
            device,
            (PIXELS * 32) as u64,
            "causal indirect accumulator",
            false,
        );
        let shade0_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("causal shade scene layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let shade1_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("causal shade queue layout"),
            entries: &(0..6)
                .map(|binding| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: if binding == 4 {
                            wgpu::BufferBindingType::Storage { read_only: false }
                        } else if binding == 5 {
                            wgpu::BufferBindingType::Uniform
                        } else {
                            wgpu::BufferBindingType::Storage { read_only: true }
                        },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                })
                .collect::<Vec<_>>(),
        });
        let shade2_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("causal shade texture layout"),
            entries: &std::iter::once(wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            })
            .chain((1..9).map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            }))
            .collect::<Vec<_>>(),
        });
        let shade_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("causal shade pipeline layout"),
            bind_group_layouts: &[
                Some(&shade0_layout),
                Some(&shade1_layout),
                Some(&shade2_layout),
            ],
            immediate_size: 0,
        });
        let shade_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compute_wavefront_shade.wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(production_shader(
                "compute_wavefront_shade.wgsl",
            ))),
        });
        let shade = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("compute_wavefront_shade.wgsl"),
            layout: Some(&shade_layout),
            module: &shade_module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let shade0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shade scene"),
            layout: &shade0_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: scene.as_entire_binding(),
                },
            ],
        });
        let textures = uniform(device, 2048 * 16, "causal textures");
        // TextureData { index/layer, min, max, size }: one atlas-0/layer-0 entry
        // covering the complete 1x1 texture.  This forces environment_radiance()
        // through sample_texture() instead of the analytic fallback.
        write(
            queue,
            &textures,
            &bytes_u32(&[0, 0x3c003c00, 0x3c003c00, 0x3c003c00]),
        );
        let shade1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shade queues"),
            layout: &shade1_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: rays.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: hits.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: indirect.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: textures.as_entire_binding(),
                },
            ],
        });
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("causal shade texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: Default::default(),
                aspect: wgpu::TextureAspect::All,
            },
            &[192, 64, 32, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            tex.size(),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let tex_view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let mut tex_entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Sampler(&sampler),
        }];
        for binding in 1..9 {
            tex_entries.push(wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&tex_view),
            });
        }
        let shade2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shade textures"),
            layout: &shade2_layout,
            entries: &tex_entries,
        });
        if hit_count > 0 {
            dispatch(
                device,
                queue,
                &shade,
                &[&shade0, &shade1, &shade2],
                u32_at(&hit_args_bytes, 0),
                1,
                1,
            );
        }
        let indirect_bytes = read(device, queue, &indirect);
        let mut finite_pixels = 0usize;
        let mut nonzero_pixels = 0usize;
        for pixel in 0..PIXELS {
            let values = (0..3)
                .map(|channel| f32_at(&indirect_bytes, pixel * 8 + channel))
                .collect::<Vec<_>>();
            if values.iter().all(|value| value.is_finite()) {
                finite_pixels += 1;
            }
            if values.iter().any(|value| *value > 0.0) {
                nonzero_pixels += 1;
            }
        }
        let expected_indirect = (0..3)
            .map(|channel| f32_at(&indirect_bytes, expected_pixel * 8 + channel))
            .collect::<Vec<_>>();
        let sampled_environment = [192.0 / 255.0, 64.0 / 255.0, 32.0 / 255.0];
        let expected_environment = [
            sampled_environment[0] * 0.8,
            sampled_environment[1] * 0.4,
            sampled_environment[2] * 0.2,
        ];
        let texture_matches = expected_indirect
            .iter()
            .zip(expected_environment)
            .all(|(actual, expected)| (*actual - expected).abs() < 1.0e-3);
        stage(
            "shade",
            finite_pixels == PIXELS
                && nonzero_pixels == PIXELS
                && expected_indirect.iter().all(|value| value.is_finite())
                && texture_matches,
            format!(
                "expected_pixel={expected_pixel}, expected_indirect={expected_indirect:?}, sampled_environment={sampled_environment:?}, finite_pixels={finite_pixels}/{PIXELS}, nonzero_pixels={nonzero_pixels}/{PIXELS}"
            ),
        );
        let direct = storage(
            device,
            (PIXELS * 32) as u64,
            "causal direct accumulator",
            false,
        );
        let direct_seed = (0..PIXELS)
            .flat_map(|_| bytes_f32(&[0.25, 0.125, 0.0625, 1.0, 0.0, 0.0, 0.0, 0.0]))
            .collect::<Vec<_>>();
        write(queue, &direct, &direct_seed);
        let final_acc = storage(
            device,
            (PIXELS * 32) as u64,
            "causal final accumulator",
            false,
        );
        let composite = pipeline(device, "compute_wavefront_composite.wgsl");
        let composite_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("composite"),
            layout: &composite.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_acc.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &composite, &[&composite_group], 1, 1, 1);
        let final_bytes = read(device, queue, &final_acc);
        let mut finite_pixels = 0usize;
        let mut nonzero_pixels = 0usize;
        let mut sum = 0.0f32;
        let mut max_value = 0.0f32;
        for pixel in 0..PIXELS {
            let values = (0..3)
                .map(|channel| f32_at(&final_bytes, pixel * 8 + channel))
                .collect::<Vec<_>>();
            if values.iter().all(|value| value.is_finite()) {
                finite_pixels += 1;
            }
            if values.iter().any(|value| *value > 0.0) {
                nonzero_pixels += 1;
            }
            for value in values {
                sum += value;
                max_value = max_value.max(value);
            }
        }
        let finite_ratio = finite_pixels as f32 / PIXELS as f32;
        let nonzero_ratio = nonzero_pixels as f32 / PIXELS as f32;
        let mean_value = sum / (PIXELS * 3) as f32;
        let expected_seeded = expected_indirect
            .iter()
            .zip([0.25f32, 0.125, 0.0625])
            .map(|(indirect, seed)| indirect + seed)
            .collect::<Vec<_>>();
        let actual_expected = (0..3)
            .map(|channel| f32_at(&final_bytes, expected_pixel * 8 + channel))
            .collect::<Vec<_>>();
        let seeded_values_match = actual_expected
            .iter()
            .zip(&expected_seeded)
            .all(|(actual, expected)| (*actual - *expected).abs() <= 1.0e-4);
        stage(
            "composite",
            finite_ratio == 1.0
                && nonzero_ratio > 0.0
                && seeded_values_match
                && mean_value < 1.0
                // The sampled environment texel plus the seeded direct term can
                // legitimately put one HDR channel just above one.
                && max_value < 1.25,
            format!(
                "finite_ratio={finite_ratio}, nonzero_ratio={nonzero_ratio}, mean={mean_value}, max={max_value}, expected_pixel={expected_pixel}, actual={actual_expected:?}, expected={expected_seeded:?}"
            ),
        );
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("causal finalize output"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let finalize_source = production_shader("finalize.wgsl");
        let finalize_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production finalize"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(finalize_source)),
        });
        let finalize = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("production finalize"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &finalize_module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &finalize_module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let finalize_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("finalize group"),
            layout: &finalize.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_acc.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("finalize encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("production finalize pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &output.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&finalize);
            pass.set_bind_group(0, &finalize_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(Some(encoder.finish()));
        poll(device);
        // Finalize writes the production display target as Rgba8Unorm. Float finiteness and
        // seeded-value correctness were validated from final_acc before this quantization step.
        let output_bytes = read_texture(device, queue, &output, WIDTH, HEIGHT);
        let output_pixels = output_bytes.as_chunks::<4>().0;
        let finite_pixels = output_pixels.len();
        let nonzero_pixels = output_pixels
            .iter()
            .filter(|pixel| pixel[..3].iter().any(|value| *value > 0))
            .count();
        let channel_count = (output_pixels.len() * 3) as f32;
        let sum = output_pixels
            .iter()
            .flat_map(|pixel| pixel[..3].iter())
            .map(|value| *value as f32 / 255.0)
            .sum::<f32>();
        let finite_ratio = finite_pixels as f32 / PIXELS as f32;
        let nonzero_ratio = nonzero_pixels as f32 / PIXELS as f32;
        let mean_value = sum / channel_count;
        let max_value = output_pixels
            .iter()
            .flat_map(|pixel| pixel[..3].iter())
            .map(|value| *value as f32 / 255.0)
            .fold(0.0f32, f32::max);
        stage(
            "finalize quantized output",
            finite_ratio == 1.0
                && nonzero_ratio > 0.0
                && mean_value < 1.0
                // Unorm quantization can clamp an HDR channel to exactly one;
                // the aggregate mean above still rejects an all-white image.
                && max_value <= 1.0,
            format!(
                "finite_ratio={finite_ratio}, nonzero_ratio={nonzero_ratio}, mean={mean_value}, max={max_value}"
            ),
        );
    }

    fn continuation_scene_words() -> Vec<u32> {
        use inox_render::{PackedSceneBuilder, SceneTableKind};

        let mut builder = PackedSceneBuilder::new();
        builder.append_words(SceneTableKind::Indices, &[0, 1, 2, 0, 1, 2], 1);
        builder.append_words(
            SceneTableKind::VertexPositions,
            &[0, 1023 << 20, 1023 << 10, 0, 1023 << 20, 1023 << 10],
            1,
        );
        builder.append_words(SceneTableKind::Instances, &[0, 0, 0, 0, 1, 1, 1, 0], 4);

        let transform = [
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits(),
        ];
        builder.append_words(
            SceneTableKind::Transforms,
            &[transform, transform].concat(),
            16,
        );

        let mut meshes = vec![0u32; 32];
        for mesh_index in 0..2 {
            let base = mesh_index * 16;
            meshes[base] = (mesh_index * 3) as u32;
            meshes[base + 3] = mesh_index as u32;
            meshes[base + 4] = mesh_index as u32;
            meshes[base + 5] = (3 + mesh_index) as u32;
            meshes[base + 6] = (mesh_index * 3) as u32;
            meshes[base + 7] = 3;
        }
        builder.append_words(SceneTableKind::Meshes, &meshes, 16);

        let mut meshlets = vec![0u32; 40];
        for meshlet_index in 0..2 {
            let base = meshlet_index * 20;
            meshlets[base] = meshlet_index as u32;
            meshlets[base + 1] = (meshlet_index * 3) as u32;
            meshlets[base + 2] = 3;
        }
        builder.append_words(SceneTableKind::Meshlets, &meshlets, 20);

        let mut bvh = vec![0u32; 5 * 8];
        for (node_index, reference, minimum, maximum) in [
            (
                0usize,
                u32::MAX,
                [-100.0f32, -100.0, -100.0],
                [100.0f32, 100.0, 100.0],
            ),
            (1, 0, [-100.0, -100.0, -100.0], [100.0, 100.0, 100.0]),
            (2, 1, [-100.0, -100.0, -100.0], [100.0, 100.0, 100.0]),
            (3, 0, [0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            (4, 0, [0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
        ] {
            let base = node_index * 8;
            for axis in 0..3 {
                bvh[base + axis] = minimum[axis].to_bits();
                bvh[base + 4 + axis] = maximum[axis].to_bits();
            }
            bvh[base + 3] = if node_index == 1 { 2 } else { u32::MAX };
            bvh[base + 7] = reference;
        }
        builder.append_words(SceneTableKind::Bvh, &bvh, 8);

        let mut materials = vec![0u32; 96];
        for (material_index, color) in [[0.9f32, 0.1, 0.1], [0.2, 0.6, 0.9]]
            .into_iter()
            .enumerate()
        {
            let base = material_index * 48;
            materials[base + 16] = 1.0f32.to_bits();
            materials[base + 17] = 0.0f32.to_bits();
            materials[base + 18] = 1.001f32.to_bits();
            materials[base + 19] = 0.0f32.to_bits();
            for (channel, value) in color.into_iter().enumerate() {
                materials[base + 20 + channel] = value.to_bits();
            }
        }
        builder.append_words(SceneTableKind::Materials, &materials, 48);
        builder.finish().words().to_vec()
    }

    fn estimator_eight_instance_color_wall_scene_words() -> Vec<u32> {
        use inox_bvh::{create_linearized_bvh, BVHTree, GPUBVHNode, AABB};
        use inox_math::Vector3;
        use inox_render::{GPUInstance, PackedSceneBuilder, SceneTableKind};

        const INSTANCE_COUNT: usize = 8;
        const GREEN_WALL_INSTANCE: usize = 4;
        const RED_WALL_INSTANCE: usize = 7;
        const MESH_FOR_INSTANCE: [usize; INSTANCE_COUNT] = [5, 2, 1, 4, 7, 6, 3, 0];

        let mut builder = PackedSceneBuilder::new();
        let indices = (0..INSTANCE_COUNT)
            .flat_map(|_| [0u32, 1, 2])
            .collect::<Vec<_>>();
        builder.append_words(SceneTableKind::Indices, &indices, 1);

        let vertex_triangle = [0, 1023 << 10, 1023];
        let vertices = (0..INSTANCE_COUNT)
            .flat_map(|_| vertex_triangle)
            .collect::<Vec<_>>();
        builder.append_words(SceneTableKind::VertexPositions, &vertices, 1);

        let instances = MESH_FOR_INSTANCE
            .into_iter()
            .enumerate()
            .map(|(transform_id, mesh_id)| GPUInstance {
                transform_id: transform_id as u32,
                mesh_id: mesh_id as u32,
                meshlet_id: mesh_id as u32,
                command_id: 0,
            })
            .collect::<Vec<_>>();
        builder.append_typed(SceneTableKind::Instances, &instances, 4);

        let mut transforms = vec![0u32; INSTANCE_COUNT * 16];
        for instance_id in 0..INSTANCE_COUNT {
            let base = instance_id * 16;
            let is_color_wall =
                instance_id == GREEN_WALL_INSTANCE || instance_id == RED_WALL_INSTANCE;
            let position: [f32; 3] = if instance_id == GREEN_WALL_INSTANCE {
                [1.0, 0.0, -1.5]
            } else if instance_id == RED_WALL_INSTANCE {
                [-1.0, 0.0, -1.5]
            } else {
                [100.0 + instance_id as f32 * 10.0, 20.0, 20.0]
            };
            let wall_scale: f32 = if is_color_wall { 3.0 } else { 1.0 };
            transforms[base + 3] = 1.0f32.to_bits();
            transforms[base + 4] = position[0].to_bits();
            transforms[base + 5] = position[1].to_bits();
            transforms[base + 6] = position[2].to_bits();
            transforms[base + 7] = 1.0f32.to_bits();
            transforms[base + 8] = 0.0f32.to_bits();
            transforms[base + 9] = 0.0f32.to_bits();
            transforms[base + 10] = 0.0f32.to_bits();
            transforms[base + 11] = wall_scale.to_bits();
            transforms[base + 12] = 0.0f32.to_bits();
            transforms[base + 13] = 1.0f32.to_bits();
            transforms[base + 14] = 1.0f32.to_bits();
            transforms[base + 15] = wall_scale.to_bits();
        }
        builder.append_words(SceneTableKind::Transforms, &transforms, 16);

        let mut meshes = vec![0u32; INSTANCE_COUNT * 16];
        let mut meshlets = vec![0u32; INSTANCE_COUNT * 20];
        for mesh_id in 0..INSTANCE_COUNT {
            let mesh = mesh_id * 16;
            meshes[mesh] = (mesh_id * 3) as u32;
            meshes[mesh + 3] = mesh_id as u32;
            meshes[mesh + 4] = mesh_id as u32;
            meshes[mesh + 5] = mesh_id as u32;
            meshes[mesh + 6] = (mesh_id * 3) as u32;
            meshes[mesh + 7] = 3;

            let meshlet = mesh_id * 20;
            meshlets[meshlet] = mesh_id as u32;
            meshlets[meshlet + 1] = (mesh_id * 3) as u32;
            meshlets[meshlet + 2] = 3;
        }
        builder.append_words(SceneTableKind::Meshes, &meshes, 16);
        builder.append_words(SceneTableKind::Meshlets, &meshlets, 20);

        let mut bvh = vec![
            GPUBVHNode {
                min: [0.0; 3],
                miss: -1,
                max: [0.0, 1.0, 1.0],
                reference: 0,
            };
            INSTANCE_COUNT
        ];
        let tlas_bounds = (0..INSTANCE_COUNT)
            .map(|instance_id| {
                let (minimum, maximum) = if instance_id == GREEN_WALL_INSTANCE {
                    ([1.0, 0.0, -1.5], [1.0, 3.0, 1.5])
                } else if instance_id == RED_WALL_INSTANCE {
                    ([-1.0, 0.0, -1.5], [-1.0, 3.0, 1.5])
                } else {
                    let x = 100.0 + instance_id as f32 * 10.0;
                    ([x, 20.0, 20.0], [x + 1.0, 21.0, 21.0])
                };
                AABB::create(
                    Vector3::new(minimum[0], minimum[1], minimum[2]),
                    Vector3::new(maximum[0], maximum[1], maximum[2]),
                    instance_id as i32,
                )
            })
            .collect::<Vec<_>>();
        let tlas_start = bvh.len() as i32;
        let mut tlas = create_linearized_bvh(&BVHTree::new(&tlas_bounds));
        for node in &mut tlas {
            if node.miss >= 0 {
                node.miss += tlas_start;
            }
        }
        bvh.extend(tlas);
        builder.append_typed(SceneTableKind::Bvh, &bvh, 8);

        let mut materials = vec![0u32; INSTANCE_COUNT * 48];
        for material_id in 0..INSTANCE_COUNT {
            let base = material_id * 48;
            let color: [f32; 3] = match material_id {
                0 => [0.8, 0.1, 0.1],
                7 => [0.1, 0.8, 0.1],
                _ => [0.725, 0.710, 0.680],
            };
            materials[base + 16] = 1.0f32.to_bits();
            materials[base + 17] = 0.0f32.to_bits();
            materials[base + 18] = 1.001f32.to_bits();
            materials[base + 19] = 0.0f32.to_bits();
            for (channel, value) in color.into_iter().enumerate() {
                materials[base + 20 + channel] = value.to_bits();
            }
        }
        builder.append_words(SceneTableKind::Materials, &materials, 48);
        builder.finish().words().to_vec()
    }

    fn hash_u32(mut value: u32) -> u32 {
        value ^= value >> 16;
        value = value.wrapping_mul(0x7feb352d);
        value ^= value >> 15;
        value = value.wrapping_mul(0x846ca68b);
        value ^ (value >> 16)
    }

    fn estimator_scene_with_material(
        mut scene: Vec<u32>,
        material_index: usize,
        base_color: [f32; 3],
        emission: [f32; 3],
        emission_strength: f32,
    ) -> Vec<u32> {
        let material_offset = scene[4 + 8 * 4] as usize;
        let material = material_offset + material_index * 48;
        for (channel, value) in base_color.into_iter().enumerate() {
            scene[material + 20 + channel] = value.to_bits();
        }
        for (channel, value) in emission.into_iter().enumerate() {
            scene[material + 24 + channel] = value.to_bits();
        }
        scene[material + 27] = emission_strength.to_bits();
        scene
    }

    const ESTIMATOR_SYNTHETIC_LIGHT_MARKER: u32 = inox_render::GPULIGHT_SYNTHETIC_EMISSIVE_MARKER;

    fn estimator_scene_with_lights(mut scene: Vec<u32>, lights: &[[u32; 16]]) -> Vec<u32> {
        let light_offset = scene.len();
        for light in lights {
            scene.extend_from_slice(light);
        }
        let light_header = 4 + 10 * 4;
        scene[light_header] = light_offset as u32;
        scene[light_header + 1] = (lights.len() * 16) as u32;
        scene[light_header + 2] = 16;
        scene[2] = scene.len() as u32;
        scene
    }

    fn estimator_scene_with_alias_table(
        mut scene: Vec<u32>,
        alias_records: &[[u32; 4]],
    ) -> Vec<u32> {
        let alias_offset = scene.len();
        scene.extend_from_slice(&[1, alias_records.len() as u32, 0, 0]);
        for record in alias_records {
            scene.extend_from_slice(record);
        }
        let alias_header = 4 + 11 * 4;
        scene[alias_header] = alias_offset as u32;
        scene[alias_header + 1] = (4 + alias_records.len() * 4) as u32;
        scene[alias_header + 2] = 1;
        scene[alias_header + 3] = 0;
        scene[2] = scene.len() as u32;
        scene
    }

    fn estimator_scene_with_alias_overflow(mut scene: Vec<u32>, capacity: usize) -> Vec<u32> {
        let alias_offset = scene.len();
        scene.extend_from_slice(&[1, capacity as u32, 1, 0]);
        for _ in 0..capacity {
            scene.extend_from_slice(&[0, 1.0f32.to_bits(), (1.0 / capacity as f32).to_bits(), 0]);
        }
        let alias_header = 4 + 11 * 4;
        scene[alias_header] = alias_offset as u32;
        scene[alias_header + 1] = (4 + capacity * 4) as u32;
        scene[alias_header + 2] = 1;
        scene[alias_header + 3] = 0;
        scene[2] = scene.len() as u32;
        scene
    }

    fn estimator_light_record(position: [f32; 3], source_instance: Option<u32>) -> [u32; 16] {
        let mut words = [0u32; 16];
        for (axis, value) in position.into_iter().enumerate() {
            words[axis] = value.to_bits();
        }
        words[3] = 2;
        words[7] = 1.0f32.to_bits();
        words[8..11].copy_from_slice(&[1.0f32.to_bits(); 3]);
        words[13] = std::f32::consts::PI.to_bits();
        if let Some(source_instance) = source_instance {
            words[14] = source_instance;
            words[15] = ESTIMATOR_SYNTHETIC_LIGHT_MARKER;
        }
        words
    }

    fn estimator_scene_with_emitter_target_from(
        mut scene: Vec<u32>,
        origin: [f32; 3],
        direction: [f32; 3],
    ) -> Vec<u32> {
        let distance = (3.0 - origin[2]) / direction[2];
        let target_x = origin[0] + direction[0] * distance;
        let target_y = origin[1] + direction[1] * distance;
        let transform_offset = scene[4 + 4 * 4] as usize + 16;
        scene[transform_offset..transform_offset + 4].copy_from_slice(&[
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits(),
        ]);
        scene[transform_offset + 4] = (target_x - 0.25).to_bits();
        scene[transform_offset + 5] = (target_y - 0.25).to_bits();
        scene[transform_offset + 6] = 3.0f32.to_bits();
        scene[transform_offset + 7] = 1.0f32.to_bits();

        let indices_offset = scene[4] as usize;
        scene[indices_offset + 3..indices_offset + 6].copy_from_slice(&[0, 2, 1]);
        let bvh_offset = scene[4 + 7 * 4] as usize;
        for node in 0..3 {
            let base = bvh_offset + node * 8;
            scene[base..base + 3].copy_from_slice(&[(-100.0f32).to_bits(); 3]);
            scene[base + 4..base + 7].copy_from_slice(&[100.0f32.to_bits(); 3]);
        }
        scene
    }

    struct EstimatorGpu {
        context: inox_render::RenderContext,
        scene: wgpu::Buffer,
        constant: wgpu::Buffer,
        diagnostics: wgpu::Buffer,
        textures: wgpu::Buffer,
        texture_view: wgpu::TextureView,
        sampler: wgpu::Sampler,
    }

    fn estimator_gpu(scene_words: &[u32]) -> Option<EstimatorGpu> {
        estimator_gpu_at_frame(scene_words, 1)
    }

    fn estimator_gpu_at_frame(scene_words: &[u32], frame_index: u32) -> Option<EstimatorGpu> {
        let context = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        ))?;
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let scene = storage(
            device,
            (scene_words.len() * 4) as u64,
            "estimator scene",
            false,
        );
        write(queue, &scene, &bytes_u32(scene_words));

        let mut constants = vec![0u8; CONSTANT_BYTES];
        for (offset, value) in [(320, 1.0f32), (324, 1.0), (328, 1.0), (332, 1.0)] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        for (offset, value) in [
            (336, frame_index),
            (404, 2),
            (408, 4),
            (412, 0),
            (416, 1),
            (420, frame_index.wrapping_add(1).max(1)),
            (424, 256 | (1 << 16)),
            (428, 1920 * 1080),
        ] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        let constant = uniform(device, CONSTANT_BYTES as u64, "estimator constants");
        write(queue, &constant, &constants);
        let diagnostics = storage(
            device,
            (WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT * std::mem::size_of::<u32>()) as u64,
            "estimator bounce diagnostics",
            false,
        );
        write(
            queue,
            &diagnostics,
            &vec![0u8; WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT * 4],
        );

        let textures = uniform(device, 2048 * 16, "estimator texture metadata");
        write(
            queue,
            &textures,
            &bytes_u32(&[0, 0x3c003c00, 0x3c003c00, 0x3c003c00]),
        );
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("estimator environment"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Default::default(),
                aspect: wgpu::TextureAspect::All,
            },
            &[192, 64, 32, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            texture.size(),
        );
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        Some(EstimatorGpu {
            context,
            scene,
            constant,
            diagnostics,
            textures,
            texture_view,
            sampler,
        })
    }

    fn ray_record_bytes(ray: RayQueueRecord) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(std::mem::size_of::<RayQueueRecord>());
        bytes.extend(bytes_f32(&ray.origin_and_t_min));
        bytes.extend(bytes_f32(&ray.direction_and_t_max));
        bytes.extend(bytes_f32(&ray.throughput));
        bytes.extend(bytes_u32(&[
            ray.pixel_index,
            ray.bounce,
            ray.flags,
            ray.sample_index,
        ]));
        bytes
    }

    fn hit_record_bytes(hit: HitRecord) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(std::mem::size_of::<HitRecord>());
        bytes.extend_from_slice(&hit.distance.to_ne_bytes());
        bytes.extend(bytes_u32(&[
            hit.visibility_id,
            hit.instance_id,
            hit.primitive_id,
        ]));
        bytes.extend(bytes_f32(&hit.barycentric));
        bytes.extend(bytes_u32(&[hit.ray_index, hit.meshlet_index]));
        bytes
    }

    fn estimator_traverse(gpu: &EstimatorGpu, ray: RayQueueRecord) -> HitRecord {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let ray_queue = storage(device, 64, "estimator traversal ray queue", false);
        write(queue, &ray_queue, &ray_record_bytes(ray));
        let ray_header = storage(device, 24, "estimator traversal ray header", false);
        write(queue, &ray_header, &bytes_u32(&[1, 1, 1, 0, 1, 0]));
        let hit_header = storage(device, 24, "estimator traversal hit header", false);
        write(queue, &hit_header, &bytes_u32(&[1, 0, 1, 0, 1, 0]));
        let hit_queue = storage(device, 32, "estimator traversal hit queue", false);
        let traversal = pipeline(device, "compute_wavefront_traversal.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator traversal scene"),
            layout: &traversal.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator traversal queues"),
            layout: &traversal.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: hit_queue.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &traversal, &[&group0, &group1], 1, 1, 1);
        let header = read(device, queue, &hit_header);
        assert_eq!(
            u32_at(&header, 1),
            1,
            "production traversal must emit a hit for {ray:?}"
        );
        let output = read(device, queue, &hit_queue);
        HitRecord {
            distance: f32_at(&output, 0),
            visibility_id: u32_at(&output, 1),
            instance_id: u32_at(&output, 2),
            primitive_id: u32_at(&output, 3),
            barycentric: [f32_at(&output, 4), f32_at(&output, 5)],
            ray_index: u32_at(&output, 6),
            meshlet_index: u32_at(&output, 7),
        }
    }

    fn estimator_traverse_rays(
        gpu: &EstimatorGpu,
        rays: &[RayQueueRecord],
    ) -> (Vec<HitRecord>, [u32; 6]) {
        assert!(!rays.is_empty());
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let count = rays.len();
        let ray_queue = storage(
            device,
            std::mem::size_of_val(rays) as u64,
            "estimator batch traversal rays",
            false,
        );
        let mut ray_bytes = Vec::with_capacity(std::mem::size_of_val(rays));
        for ray in rays {
            ray_bytes.extend(ray_record_bytes(*ray));
        }
        write(queue, &ray_queue, &ray_bytes);
        let ray_header = storage(device, 24, "estimator batch traversal ray header", false);
        write(
            queue,
            &ray_header,
            &bytes_u32(&[1, count as u32, count as u32, 0, count as u32, 0]),
        );
        let hit_header = storage(device, 24, "estimator batch traversal hit header", false);
        write(
            queue,
            &hit_header,
            &bytes_u32(&[1, 0, count as u32, 0, count as u32, 0]),
        );
        let hit_queue = storage(
            device,
            (count * std::mem::size_of::<HitRecord>()) as u64,
            "estimator batch traversal hits",
            false,
        );
        let traversal = pipeline(device, "compute_wavefront_traversal.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch traversal scene"),
            layout: &traversal.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch traversal queues"),
            layout: &traversal.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: hit_queue.as_entire_binding(),
                },
            ],
        });
        dispatch(
            device,
            queue,
            &traversal,
            &[&group0, &group1],
            count.div_ceil(64) as u32,
            1,
            1,
        );
        let header = read(device, queue, &hit_header);
        let output_count = u32_at(&header, 1) as usize;
        let output = read(device, queue, &hit_queue);
        let hits = (0..output_count)
            .map(|index| {
                let base = index * (std::mem::size_of::<HitRecord>() / 4);
                HitRecord {
                    distance: f32_at(&output, base),
                    visibility_id: u32_at(&output, base + 1),
                    instance_id: u32_at(&output, base + 2),
                    primitive_id: u32_at(&output, base + 3),
                    barycentric: [f32_at(&output, base + 4), f32_at(&output, base + 5)],
                    ray_index: u32_at(&output, base + 6),
                    meshlet_index: u32_at(&output, base + 7),
                }
            })
            .collect();
        (hits, std::array::from_fn(|index| u32_at(&header, index)))
    }

    fn estimator_production_primary_rays_for_surface(
        gpu: &EstimatorGpu,
        world_record: [f32; 4],
        material_id: u32,
        camera_position: [f32; 3],
        ray_count: usize,
    ) -> (Vec<RayQueueRecord>, [u32; 6]) {
        assert!(ray_count > 0);
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        queue.write_buffer(
            &gpu.constant,
            112,
            &bytes_f32(&[
                camera_position[0],
                camera_position[1],
                camera_position[2],
                1.0,
            ]),
        );
        queue.write_buffer(&gpu.constant, 328, &(ray_count as f32).to_ne_bytes());
        queue.write_buffer(&gpu.constant, 332, &1.0f32.to_ne_bytes());
        queue.write_buffer(&gpu.constant, 428, &(ray_count as u32).to_ne_bytes());

        let mut world_bytes = Vec::with_capacity(ray_count * 16);
        let mut material_bytes = Vec::with_capacity(ray_count * 16);
        for _ in 0..ray_count {
            world_bytes.extend(bytes_f32(&world_record));
            material_bytes.extend(bytes_f32(&[material_id as f32, 1.0, 1.0, 0.0]));
        }
        let world = storage(
            device,
            world_bytes.len() as u64,
            "estimator batch primary world",
            false,
        );
        write(queue, &world, &world_bytes);
        let material = storage(
            device,
            material_bytes.len() as u64,
            "estimator batch primary material",
            false,
        );
        write(queue, &material, &material_bytes);
        let ray_header = storage(device, 24, "estimator batch primary header", false);
        write(
            queue,
            &ray_header,
            &bytes_u32(&[1, 0, ray_count as u32, 0, ray_count as u32, 0]),
        );
        let ray_queue = storage(
            device,
            (ray_count * std::mem::size_of::<RayQueueRecord>()) as u64,
            "estimator batch primary rays",
            false,
        );
        let history = storage(
            device,
            (ray_count * 32) as u64,
            "estimator batch primary history",
            false,
        );
        write(queue, &history, &vec![0; ray_count * 32]);
        let indirect = storage(
            device,
            (ray_count * 32) as u64,
            "estimator batch primary indirect",
            false,
        );
        write(queue, &indirect, &vec![0; ray_count * 32]);

        let constant_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator batch primary constants layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let queue_layout_entries = [0u32, 1, 3, 4, 5, 6, 7]
            .into_iter()
            .map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: if binding == 3 || binding == 4 || binding == 7 {
                        wgpu::BufferBindingType::Storage { read_only: false }
                    } else {
                        wgpu::BufferBindingType::Storage { read_only: true }
                    },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            })
            .collect::<Vec<_>>();
        let queue_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator batch primary input layout"),
            entries: &queue_layout_entries,
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("estimator batch primary pipeline layout"),
            bind_group_layouts: &[Some(&constant_layout), Some(&queue_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("estimator batch production primary"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(production_shader(
                "compute_wavefront_primary.wgsl",
            ))),
        });
        let primary = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("estimator batch production primary"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch primary constants"),
            layout: &primary.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gpu.constant.as_entire_binding(),
            }],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch primary inputs"),
            layout: &primary.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: gpu.scene.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(
            device,
            queue,
            &primary,
            &[&group0, &group1],
            ray_count.div_ceil(8) as u32,
            1,
            1,
        );
        let header = read(device, queue, &ray_header);
        let output_count = u32_at(&header, 1) as usize;
        let output = read(device, queue, &ray_queue);
        let rays = (0..output_count)
            .map(|index| {
                let base = index * (std::mem::size_of::<RayQueueRecord>() / 4);
                RayQueueRecord {
                    origin_and_t_min: std::array::from_fn(|channel| {
                        f32_at(&output, base + channel)
                    }),
                    direction_and_t_max: std::array::from_fn(|channel| {
                        f32_at(&output, base + 4 + channel)
                    }),
                    throughput: std::array::from_fn(|channel| f32_at(&output, base + 8 + channel)),
                    pixel_index: u32_at(&output, base + 12),
                    bounce: u32_at(&output, base + 13),
                    flags: u32_at(&output, base + 14),
                    sample_index: u32_at(&output, base + 15),
                }
            })
            .collect();
        (rays, std::array::from_fn(|index| u32_at(&header, index)))
    }

    fn estimator_shade_pipeline(device: &wgpu::Device) -> wgpu::ComputePipeline {
        let scene_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator shade scene layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let queue_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator shade queue layout"),
            entries: &(0..6)
                .map(|binding| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: if binding == 4 {
                            wgpu::BufferBindingType::Storage { read_only: false }
                        } else if binding == 5 {
                            wgpu::BufferBindingType::Uniform
                        } else {
                            wgpu::BufferBindingType::Storage { read_only: true }
                        },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                })
                .collect::<Vec<_>>(),
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator shade texture layout"),
            entries: &std::iter::once(wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            })
            .chain((1..9).map(|binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            }))
            .collect::<Vec<_>>(),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("estimator shade pipeline layout"),
            bind_group_layouts: &[
                Some(&scene_layout),
                Some(&queue_layout),
                Some(&texture_layout),
            ],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production wavefront shade"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(production_shader(
                "compute_wavefront_shade.wgsl",
            ))),
        });
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("production wavefront shade"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        })
    }

    fn estimator_shade_record(gpu: &EstimatorGpu, ray: RayQueueRecord, hit: HitRecord) -> Vec<u8> {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let ray_queue = storage(device, 64, "estimator ray queue", false);
        write(queue, &ray_queue, &ray_record_bytes(ray));
        let ray_header = storage(device, 24, "estimator ray header", false);
        write(queue, &ray_header, &bytes_u32(&[1, 1, 1, 0, 1, 0]));
        let hit_queue = storage(device, 32, "estimator hit queue", false);
        write(queue, &hit_queue, &hit_record_bytes(hit));
        let hit_header = storage(device, 24, "estimator hit header", false);
        write(queue, &hit_header, &bytes_u32(&[1, 1, 1, 0, 1, 0]));
        let indirect = storage(
            device,
            (ray.pixel_index as u64 + 1) * 32,
            "estimator indirect accumulator",
            false,
        );

        let shade = estimator_shade_pipeline(device);
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator shade scene"),
            layout: &shade.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator shade queues"),
            layout: &shade.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: hit_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: indirect.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: gpu.textures.as_entire_binding(),
                },
            ],
        });
        let group2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator shade textures"),
            layout: &shade.get_bind_group_layout(2),
            entries: &std::iter::once(wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Sampler(&gpu.sampler),
            })
            .chain((1..9).map(|binding| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(&gpu.texture_view),
            }))
            .collect::<Vec<_>>(),
        });
        dispatch(device, queue, &shade, &[&group0, &group1, &group2], 1, 1, 1);
        read(device, queue, &indirect)
    }

    fn estimator_shade(gpu: &EstimatorGpu, ray: RayQueueRecord, hit: HitRecord) -> [f32; 3] {
        let output = estimator_shade_record(gpu, ray, hit);
        let pixel_offset = ray.pixel_index as usize * 8;
        std::array::from_fn(|channel| f32_at(&output, pixel_offset + channel))
    }

    struct EstimatorDirectOutput {
        radiance: [f32; 3],
        reservoir_words: [u32; 8],
        ao_words: [u32; 4],
    }

    fn estimator_direct(
        gpu: &EstimatorGpu,
        gbuffer_material_record: [f32; 4],
    ) -> EstimatorDirectOutput {
        estimator_direct_with_reservoir(
            gpu,
            gbuffer_material_record,
            [
                9,
                8,
                7.0f32.to_bits(),
                6.0f32.to_bits(),
                5.0f32.to_bits(),
                4,
                3,
                2.0f32.to_bits(),
            ],
        )
    }

    fn estimator_direct_with_reservoir(
        gpu: &EstimatorGpu,
        gbuffer_material_record: [f32; 4],
        reservoir_seed: [u32; 8],
    ) -> EstimatorDirectOutput {
        estimator_direct_with_surface_and_reservoir(
            gpu,
            [0.0, 0.0, 0.0, axis_normal_packed_word([0.0, 0.0, 1.0])],
            gbuffer_material_record,
            reservoir_seed,
        )
    }

    fn estimator_direct_with_surface_and_reservoir(
        gpu: &EstimatorGpu,
        gbuffer_world_record: [f32; 4],
        gbuffer_material_record: [f32; 4],
        reservoir_seed: [u32; 8],
    ) -> EstimatorDirectOutput {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let world = storage(device, 16, "estimator G-buffer world", false);
        write(queue, &world, &bytes_f32(&gbuffer_world_record));
        let material = storage(device, 16, "estimator G-buffer material", false);
        write(queue, &material, &bytes_f32(&gbuffer_material_record));
        let reservoirs = storage(device, 32, "estimator reservoirs", false);
        write(queue, &reservoirs, &bytes_u32(&reservoir_seed));
        let ao = storage(device, 16, "estimator AO state", false);
        let mut ao_seed = bytes_f32(&[0.0, 0.25]);
        ao_seed.extend(bytes_u32(&[0, 99]));
        write(queue, &ao, &ao_seed);
        let direct = storage(device, 32, "estimator direct accumulator", false);
        write(queue, &direct, &bytes_f32(&[9.0, 8.0, 7.0, 1.0]));
        let direct_pass = pipeline(device, "compute_wavefront_direct_candidates.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator direct scene"),
            layout: &direct_pass.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator direct inputs"),
            layout: &direct_pass.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: reservoirs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ao.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: direct.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &direct_pass, &[&group0, &group1], 1, 1, 1);
        let direct_output = read(device, queue, &direct);
        let reservoir_output = read(device, queue, &reservoirs);
        let ao_output = read(device, queue, &ao);
        EstimatorDirectOutput {
            radiance: std::array::from_fn(|channel| f32_at(&direct_output, channel)),
            reservoir_words: std::array::from_fn(|index| u32_at(&reservoir_output, index)),
            ao_words: std::array::from_fn(|index| u32_at(&ao_output, index)),
        }
    }

    fn estimator_visibility_with_reservoir(
        gpu: &EstimatorGpu,
        reservoir_words: [u32; 8],
        direct_radiance: [f32; 3],
    ) -> [f32; 3] {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let world = storage(device, 16, "estimator direct visibility world", false);
        write(
            queue,
            &world,
            &bytes_f32(&[0.0, 0.0, 0.0, axis_normal_packed_word([0.0, 0.0, 1.0])]),
        );
        let material = storage(device, 16, "estimator direct visibility material", false);
        write(queue, &material, &bytes_f32(&[0.0, 1.0, 1.0, 0.0]));
        let reservoirs = storage(device, 32, "estimator direct visibility reservoir", false);
        write(queue, &reservoirs, &bytes_u32(&reservoir_words));
        let direct = storage(device, 32, "estimator direct visibility accumulator", false);
        write(
            queue,
            &direct,
            &bytes_f32(&[
                direct_radiance[0],
                direct_radiance[1],
                direct_radiance[2],
                1.0,
                0.0,
                0.0,
            ]),
        );
        let ao = storage(device, 16, "estimator direct visibility AO", false);
        let visibility = pipeline(device, "compute_wavefront_visibility.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator direct visibility scene"),
            layout: &visibility.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator direct visibility inputs"),
            layout: &visibility.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: reservoirs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: ao.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &visibility, &[&group0, &group1], 1, 1, 1);
        let output = read(device, queue, &direct);
        std::array::from_fn(|channel| f32_at(&output, channel))
    }

    fn estimator_next_bounce_output(
        gpu: &EstimatorGpu,
        ray: RayQueueRecord,
        hit: HitRecord,
    ) -> (RayQueueRecord, [u32; 6]) {
        let (next_ray, header, _) = estimator_next_bounce_output_with_nee(gpu, ray, hit);
        (next_ray, header)
    }

    fn estimator_next_bounce_output_with_nee(
        gpu: &EstimatorGpu,
        ray: RayQueueRecord,
        hit: HitRecord,
    ) -> (RayQueueRecord, [u32; 6], SecondaryNeeRecord) {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let ray_queue = storage(device, 64, "estimator source ray queue", false);
        write(queue, &ray_queue, &ray_record_bytes(ray));
        let hit_header = storage(device, 24, "estimator source hit header", false);
        write(queue, &hit_header, &bytes_u32(&[1, 1, 1, 0, 1, 0]));
        let hit_queue = storage(device, 32, "estimator source hit queue", false);
        write(queue, &hit_queue, &hit_record_bytes(hit));
        let next_header = storage(device, 24, "estimator next header", false);
        write(queue, &next_header, &bytes_u32(&[1, 0, 1, 0, 0, 0]));
        let next_queue = storage(device, 64, "estimator next queue", false);
        let secondary_nee = storage(
            device,
            (ray.pixel_index as u64 + 1) * std::mem::size_of::<SecondaryNeeRecord>() as u64,
            "estimator secondary NEE record",
            false,
        );
        let next_bounce = pipeline(device, "compute_wavefront_next_bounce.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator next-bounce scene"),
            layout: &next_bounce.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator next-bounce queues"),
            layout: &next_bounce.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: next_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: next_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: secondary_nee.as_entire_binding(),
                },
            ],
        });
        let group2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator next-bounce diagnostics"),
            layout: &next_bounce.get_bind_group_layout(2),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gpu.diagnostics.as_entire_binding(),
            }],
        });
        dispatch(
            device,
            queue,
            &next_bounce,
            &[&group0, &group1, &group2],
            1,
            1,
            1,
        );
        let output = read(device, queue, &next_queue);
        let header = read(device, queue, &next_header);
        let nee_output = read(device, queue, &secondary_nee);
        let record_offset = ray.pixel_index as usize * WAVEFRONT_SECONDARY_NEE_RECORD_STRIDE_WORDS;
        (
            RayQueueRecord {
                origin_and_t_min: std::array::from_fn(|index| f32_at(&output, index)),
                direction_and_t_max: std::array::from_fn(|index| f32_at(&output, 4 + index)),
                throughput: std::array::from_fn(|index| f32_at(&output, 8 + index)),
                pixel_index: u32_at(&output, 12),
                bounce: u32_at(&output, 13),
                flags: u32_at(&output, 14),
                sample_index: u32_at(&output, 15),
            },
            std::array::from_fn(|index| u32_at(&header, index)),
            SecondaryNeeRecord {
                origin: std::array::from_fn(|index| f32_at(&nee_output, record_offset + index)),
                normal_packed: u32_at(&nee_output, record_offset + 3),
                path_throughput: std::array::from_fn(|index| {
                    f32_at(&nee_output, record_offset + 4 + index)
                }),
                frame_token: u32_at(&nee_output, record_offset + 7),
            },
        )
    }

    fn estimator_next_bounce_outputs(
        gpu: &EstimatorGpu,
        rays: &[RayQueueRecord],
        hit: HitRecord,
    ) -> Vec<RayQueueRecord> {
        assert!(!rays.is_empty());
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let count = rays.len();
        let ray_queue = storage(
            device,
            std::mem::size_of_val(rays) as u64,
            "estimator batch source ray queue",
            false,
        );
        let mut ray_bytes = Vec::with_capacity(std::mem::size_of_val(rays));
        for ray in rays {
            ray_bytes.extend(ray_record_bytes(*ray));
        }
        write(queue, &ray_queue, &ray_bytes);

        let hit_header = storage(device, 24, "estimator batch hit header", false);
        write(
            queue,
            &hit_header,
            &bytes_u32(&[1, count as u32, count as u32, 0, count as u32, 0]),
        );
        let hit_queue = storage(
            device,
            (count * std::mem::size_of::<HitRecord>()) as u64,
            "estimator batch hit queue",
            false,
        );
        let mut hit_bytes = Vec::with_capacity(count * std::mem::size_of::<HitRecord>());
        for ray_index in 0..count {
            let mut hit = hit;
            hit.ray_index = ray_index as u32;
            hit_bytes.extend(hit_record_bytes(hit));
        }
        write(queue, &hit_queue, &hit_bytes);

        let next_header = storage(device, 24, "estimator batch next header", false);
        write(
            queue,
            &next_header,
            &bytes_u32(&[1, 0, count as u32, 0, 0, 0]),
        );
        let next_queue = storage(
            device,
            std::mem::size_of_val(rays) as u64,
            "estimator batch next queue",
            false,
        );
        let maximum_pixel = rays.iter().map(|ray| ray.pixel_index).max().unwrap_or(0);
        let secondary_nee = storage(
            device,
            (u64::from(maximum_pixel) + 1) * std::mem::size_of::<SecondaryNeeRecord>() as u64,
            "estimator batch secondary NEE records",
            false,
        );
        let next_bounce = pipeline(device, "compute_wavefront_next_bounce.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch next-bounce scene"),
            layout: &next_bounce.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch next-bounce queues"),
            layout: &next_bounce.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: next_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: next_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: secondary_nee.as_entire_binding(),
                },
            ],
        });
        let group2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator batch next-bounce diagnostics"),
            layout: &next_bounce.get_bind_group_layout(2),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gpu.diagnostics.as_entire_binding(),
            }],
        });
        dispatch(
            device,
            queue,
            &next_bounce,
            &[&group0, &group1, &group2],
            count.div_ceil(64) as u32,
            1,
            1,
        );
        let output = read(device, queue, &next_queue);
        let header = read(device, queue, &next_header);
        let output_count = u32_at(&header, 1) as usize;
        (0..output_count)
            .map(|index| {
                let base = index * (std::mem::size_of::<RayQueueRecord>() / 4);
                RayQueueRecord {
                    origin_and_t_min: std::array::from_fn(|channel| {
                        f32_at(&output, base + channel)
                    }),
                    direction_and_t_max: std::array::from_fn(|channel| {
                        f32_at(&output, base + 4 + channel)
                    }),
                    throughput: std::array::from_fn(|channel| f32_at(&output, base + 8 + channel)),
                    pixel_index: u32_at(&output, base + 12),
                    bounce: u32_at(&output, base + 13),
                    flags: u32_at(&output, base + 14),
                    sample_index: u32_at(&output, base + 15),
                }
            })
            .collect()
    }

    fn estimator_next_bounce(
        gpu: &EstimatorGpu,
        ray: RayQueueRecord,
        hit: HitRecord,
    ) -> RayQueueRecord {
        let (next_ray, header) = estimator_next_bounce_output(gpu, ray, hit);
        assert_eq!(
            header[1], 1,
            "production next-bounce did not emit for ray={ray:?}, hit={hit:?}"
        );
        next_ray
    }

    fn estimator_manual_ray(sample_index: u32) -> RayQueueRecord {
        RayQueueRecord {
            origin_and_t_min: [0.25, 0.25, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: 37,
            bounce: 1,
            flags: 0,
            sample_index,
        }
    }

    fn estimator_production_primary_output(
        gpu: &EstimatorGpu,
        gbuffer_world_record: [f32; 4],
        gbuffer_material_id: u32,
    ) -> (RayQueueRecord, [u32; 6]) {
        estimator_production_primary_output_with_material_record(
            gpu,
            gbuffer_world_record,
            [gbuffer_material_id as f32, 1.0, 1.0, 0.0],
        )
    }

    fn estimator_production_primary_output_with_material_record(
        gpu: &EstimatorGpu,
        gbuffer_world_record: [f32; 4],
        gbuffer_material_record: [f32; 4],
    ) -> (RayQueueRecord, [u32; 6]) {
        let (ray, header, _, _) = estimator_production_primary_output_with_header_state(
            gpu,
            gbuffer_world_record,
            gbuffer_material_record,
            [1, 0, 1, 0, 0, 0],
            None,
        );
        (ray, header)
    }

    fn estimator_production_primary_output_with_header_state(
        gpu: &EstimatorGpu,
        gbuffer_world_record: [f32; 4],
        gbuffer_material_record: [f32; 4],
        initial_header: [u32; 6],
        camera_override: Option<[f32; 3]>,
    ) -> (RayQueueRecord, [u32; 6], Vec<u8>, Vec<u8>) {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let default_camera_z_offset = if gbuffer_world_record[3].to_bits()
            == axis_normal_packed_word([0.0, 0.0, -1.0]).to_bits()
        {
            -2.0
        } else {
            2.0
        };
        let camera_position = camera_override.unwrap_or([
            gbuffer_world_record[0],
            gbuffer_world_record[1],
            gbuffer_world_record[2] + default_camera_z_offset,
        ]);
        queue.write_buffer(
            &gpu.constant,
            112,
            &bytes_f32(&[
                camera_position[0],
                camera_position[1],
                camera_position[2],
                1.0,
            ]),
        );
        let world = storage(device, 16, "estimator primary G-buffer world", false);
        write(queue, &world, &bytes_f32(&gbuffer_world_record));
        let material = storage(device, 16, "estimator primary G-buffer material", false);
        write(queue, &material, &bytes_f32(&gbuffer_material_record));
        let auxiliary = storage(device, 16, "estimator primary G-buffer auxiliary", false);
        write(queue, &auxiliary, &bytes_f32(&[0.0; 4]));
        let ray_header = storage(device, 24, "estimator primary header", false);
        write(queue, &ray_header, &bytes_u32(&initial_header));
        let ray_queue = storage(device, 64, "estimator primary rays", false);
        let history = storage(device, 32, "estimator progressive history", false);
        write(queue, &history, &[0; 32]);
        let indirect = storage(device, 32, "estimator primary indirect scratch", false);
        write(queue, &indirect, &[0; 32]);

        // Keep the complete production input layout available even while a
        // shader revision does not yet statically read material or scene data.
        let constant_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator production primary constants layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let queue_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("estimator production primary input layout"),
            entries: &(0..8)
                .map(|binding| wgpu::BindGroupLayoutEntry {
                    binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: if binding == 3 || binding == 4 || binding == 7 {
                            wgpu::BufferBindingType::Storage { read_only: false }
                        } else {
                            wgpu::BufferBindingType::Storage { read_only: true }
                        },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                })
                .collect::<Vec<_>>(),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("estimator production primary layout"),
            bind_group_layouts: &[Some(&constant_layout), Some(&queue_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production wavefront primary"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Owned(production_shader(
                "compute_wavefront_primary.wgsl",
            ))),
        });
        let primary = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("production wavefront primary"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator production primary constants"),
            layout: &primary.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gpu.constant.as_entire_binding(),
            }],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator production primary G-buffer, scene, and queue"),
            layout: &primary.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: auxiliary.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: ray_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: gpu.scene.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: history.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &primary, &[&group0, &group1], 1, 1, 1);
        let header = read(device, queue, &ray_header);
        let output = read(device, queue, &ray_queue);
        let history_output = read(device, queue, &history);
        let indirect_output = read(device, queue, &indirect);
        (
            RayQueueRecord {
                origin_and_t_min: std::array::from_fn(|index| f32_at(&output, index)),
                direction_and_t_max: std::array::from_fn(|index| f32_at(&output, 4 + index)),
                throughput: std::array::from_fn(|index| f32_at(&output, 8 + index)),
                pixel_index: u32_at(&output, 12),
                bounce: u32_at(&output, 13),
                flags: u32_at(&output, 14),
                sample_index: u32_at(&output, 15),
            },
            std::array::from_fn(|index| u32_at(&header, index)),
            history_output,
            indirect_output,
        )
    }

    fn estimator_temporal_history_after_primary(
        gpu: &EstimatorGpu,
        indirect_output: &[u8],
        history_output: &[u8],
    ) -> Vec<u8> {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let final_accumulator = storage(device, 32, "estimator primary composite", false);
        let direct = storage(device, 32, "estimator primary direct", false);
        let indirect = storage(device, 32, "estimator primary indirect", false);
        let history = storage(device, 32, "estimator primary history", false);
        write(queue, &direct, &[0; 32]);
        write(queue, &indirect, indirect_output);
        write(queue, &history, history_output);

        let composite = pipeline(device, "compute_wavefront_composite.wgsl");
        let composite_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator primary composite bindings"),
            layout: &composite.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &composite, &[&composite_group], 1, 1, 1);

        let temporal = pipeline(device, "compute_wavefront_denoise_temporal.wgsl");
        let temporal_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator primary temporal bindings"),
            layout: &temporal.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: history.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &temporal, &[&temporal_group], 1, 1, 1);
        read(device, queue, &history)
    }

    fn estimator_production_primary_ray(
        gpu: &EstimatorGpu,
        gbuffer_world_record: [f32; 4],
    ) -> RayQueueRecord {
        let (ray, header) = estimator_production_primary_output(gpu, gbuffer_world_record, 0);
        assert_eq!(header[1], 1, "production primary must emit exactly one ray");
        ray
    }

    fn estimator_diffuse_direction(
        pixel: u32,
        frame: u32,
        bounce: u32,
        sample_index: u32,
    ) -> [f32; 3] {
        let seed = hash_u32(pixel ^ frame ^ (bounce * 31) ^ sample_index) ^ 0x51ed270b;
        let random = |seed| ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
        let phi = 2.0 * std::f32::consts::PI * random(seed);
        let radius = random(seed ^ 0x9e3779b9).sqrt();
        let local_x = radius * phi.cos();
        let local_y = radius * phi.sin();
        let local_z = (1.0 - radius * radius).max(0.0).sqrt();
        [-local_y, local_x, local_z]
    }

    fn estimator_diffuse_sample_index(pixel: u32, frame: u32, bounce: u32) -> u32 {
        (0..1024)
            .find(|sample_index| {
                let seed = hash_u32(pixel ^ frame ^ (bounce * 31) ^ sample_index);
                let selector = (hash_u32(seed) & 0x00ff_ffff) as f32;
                let direction = estimator_diffuse_direction(pixel, frame, bounce, *sample_index);
                (selector + 0.5) / 16_777_216.0 > 0.01
                    && direction[2] > 0.6
                    && direction[0].abs() > 0.15
            })
            .expect("the fixture must select the diffuse lobe and clear the first surface")
    }

    fn estimator_rough_specular_sample_index(
        pixel: u32,
        frame: u32,
        bounce: u32,
        specular_probability: f32,
        normal: [f32; 3],
        reflection: [f32; 3],
        require_below_surface: bool,
    ) -> u32 {
        let cross = |a: [f32; 3], b: [f32; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let normalize = |value: [f32; 3]| {
            let length = value
                .iter()
                .map(|component| component * component)
                .sum::<f32>()
                .sqrt();
            value.map(|component| component / length)
        };
        let absolute_normal = normal.map(f32::abs);
        let helper_axis = if absolute_normal[0] <= absolute_normal[1]
            && absolute_normal[0] <= absolute_normal[2]
        {
            [1.0, 0.0, 0.0]
        } else if absolute_normal[1] <= absolute_normal[2] {
            [0.0, 1.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        let tangent = normalize(cross(helper_axis, normal));
        let bitangent = normalize(cross(normal, tangent));
        let random = |seed| ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
        let normal_dot_reflection = normal
            .iter()
            .zip(reflection)
            .map(|(a, b)| *a * b)
            .sum::<f32>();
        let view = normalize([
            2.0 * normal_dot_reflection * normal[0] - reflection[0],
            2.0 * normal_dot_reflection * normal[1] - reflection[1],
            2.0 * normal_dot_reflection * normal[2] - reflection[2],
        ]);

        (0..100_000u32)
            .find(|sample_index| {
                let seed = hash_u32(pixel ^ frame ^ (bounce * 31) ^ *sample_index);
                let selector = random(seed);
                if selector >= specular_probability {
                    return false;
                }
                let sample_seed = seed ^ 0xa511e9b3;
                let phi = 2.0 * std::f32::consts::PI * random(sample_seed);
                let sample_y = random(seed ^ 0x9e3779b9);
                let cos_theta = (1.0 - sample_y).sqrt();
                let sin_theta = (1.0 - cos_theta * cos_theta).sqrt();
                let half_vector = normalize([
                    tangent[0] * (phi.cos() * sin_theta)
                        + bitangent[0] * (phi.sin() * sin_theta)
                        + normal[0] * cos_theta,
                    tangent[1] * (phi.cos() * sin_theta)
                        + bitangent[1] * (phi.sin() * sin_theta)
                        + normal[1] * cos_theta,
                    tangent[2] * (phi.cos() * sin_theta)
                        + bitangent[2] * (phi.sin() * sin_theta)
                        + normal[2] * cos_theta,
                ]);
                let incident = view.map(|component| -component);
                let incident_dot_half = incident
                    .iter()
                    .zip(half_vector)
                    .map(|(a, b)| *a * b)
                    .sum::<f32>();
                let direction = normalize([
                    incident[0] - 2.0 * incident_dot_half * half_vector[0],
                    incident[1] - 2.0 * incident_dot_half * half_vector[1],
                    incident[2] - 2.0 * incident_dot_half * half_vector[2],
                ]);
                let above_surface = normal
                    .iter()
                    .zip(direction)
                    .map(|(a, b)| *a * b)
                    .sum::<f32>()
                    > 0.0;
                above_surface != require_below_surface
            })
            .expect("a deterministic sample must exercise the requested rough-lobe region")
    }

    fn estimator_sample_index_for_selector(
        pixel: u32,
        frame: u32,
        bounce: u32,
        mut select: impl FnMut(f32) -> bool,
    ) -> u32 {
        (0..10_000u32)
            .find(|sample_index| {
                let seed = hash_u32(pixel ^ frame ^ (bounce * 31) ^ *sample_index);
                let selector = ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                select(selector)
            })
            .expect("the deterministic sample set must cover the requested selector range")
    }

    fn estimator_secondary_nee_sample_index(pixel: u32, frame: u32) -> u32 {
        (0..10_000)
            .find(|sample_index| {
                let seed = hash_u32(pixel ^ frame ^ 31 ^ sample_index);
                let selector = (hash_u32(seed) & 0x00ff_ffff) as f32;
                let direction = estimator_diffuse_direction(pixel, frame, 1, *sample_index);
                let light_seed = hash_u32(seed ^ 0x6c8e9cf5);
                let bucket = hash_u32(light_seed) % 2;
                let coin = hash_u32(light_seed ^ 0x9e37_79b9) as f64 / 4_294_967_296.0;
                (selector + 0.5) / 16_777_216.0 > 0.01
                    && direction[2] > 0.6
                    && bucket == 0
                    && coin < 0.5
            })
            .expect("a deterministic sample must select diffuse and alias light zero")
    }

    fn estimator_primary_random01(seed: u32) -> f32 {
        ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0
    }

    fn estimator_primary_ggx_direction(
        frame_index: u32,
        roughness: f32,
        view: [f32; 3],
    ) -> [f32; 3] {
        let seed = hash_u32(frame_index);
        let sample_x = estimator_primary_random01(seed ^ 0xa511e9b3);
        let sample_y = estimator_primary_random01(seed ^ 0x9e3779b9);
        let alpha = roughness * roughness;
        let alpha_squared = alpha * alpha;
        let phi = 2.0 * std::f32::consts::PI * sample_x;
        let cos_theta = ((1.0 - sample_y) / (1.0 + (alpha_squared - 1.0) * sample_y))
            .max(0.0)
            .sqrt();
        let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
        let half_vector = [sin_theta * phi.sin(), -sin_theta * phi.cos(), cos_theta];
        let incident = view.map(|component| -component);
        let incident_dot_half = incident
            .iter()
            .zip(half_vector)
            .map(|(a, b)| a * b)
            .sum::<f32>();
        let reflected = std::array::from_fn(|axis| {
            incident[axis] - 2.0 * incident_dot_half * half_vector[axis]
        });
        let length = reflected
            .iter()
            .map(|component| component * component)
            .sum::<f32>()
            .sqrt();
        reflected.map(|component| component / length)
    }

    fn estimator_primary_diffuse_frame(pixel: u32, sample_count: u32) -> u32 {
        let ior = 1.001f32;
        let eta = (ior - 1.0) / (ior + 1.0);
        let normal_incidence_fresnel = eta * eta;
        (0..1024)
            .find(|frame| {
                let primary_seed = hash_u32(pixel ^ frame ^ (sample_count * 31));
                let primary_selector = estimator_primary_random01(primary_seed);
                let primary_sample_y = estimator_primary_random01(primary_seed ^ 0x9e37_79b9);
                let primary_cosine = (1.0 - primary_sample_y).max(0.0).sqrt();
                let continuation_seed = hash_u32(pixel ^ frame ^ 31 ^ sample_count);
                let continuation_selector = estimator_primary_random01(continuation_seed);
                let continuation_direction =
                    estimator_diffuse_direction(pixel, *frame, 1, sample_count);
                primary_selector > 0.02
                    && primary_cosine > 0.6
                    && continuation_selector > 0.02
                    && continuation_direction[2] > 0.6
                    && continuation_direction[0].abs() > 0.15
                    && primary_selector > normal_incidence_fresnel
            })
            .expect("a deterministic primary frame must select valid diffuse samples")
    }

    fn assert_radiance(actual: [f32; 3], expected: [f32; 3], message: &str) {
        for channel in 0..3 {
            assert!(
                (actual[channel] - expected[channel]).abs() < 1.0e-4,
                "{message}: channel {channel}, actual={actual:?}, expected={expected:?}"
            );
        }
    }

    fn axis_normal_packed_word(normal: [f32; 3]) -> f32 {
        let packed: u32 = match normal {
            [1.0, 0.0, 0.0] => 0x0000_3c00,
            [-1.0, 0.0, 0.0] => 0x0000_bc00,
            [0.0, 1.0, 0.0] => 0x3c00_0000,
            [0.0, -1.0, 0.0] => 0xbc00_0000,
            [0.0, 0.0, 1.0] => 0x0000_0000,
            [0.0, 0.0, -1.0] => 0x3c00_3c00,
            _ => panic!("expected an axis-aligned normal, got {normal:?}"),
        };
        f32::from_bits(packed)
    }

    fn estimator_x_facing_scene_words() -> Vec<u32> {
        let mut scene = continuation_scene_words();
        let vertices_offset = scene[8] as usize;
        scene[vertices_offset..vertices_offset + 3].copy_from_slice(&[0, 1023 << 10, 1023]);
        let transform_offset = scene[4 + 4 * 4] as usize;
        scene[transform_offset + 14] = 1.0f32.to_bits();
        let bvh_offset = scene[4 + 7 * 4] as usize;
        for node in [3usize, 4] {
            let base = bvh_offset + node * 8;
            scene[base..base + 3].copy_from_slice(&[0.0f32.to_bits(); 3]);
            scene[base + 4..base + 7].copy_from_slice(&[
                0.0f32.to_bits(),
                1.0f32.to_bits(),
                1.0f32.to_bits(),
            ]);
        }
        scene
    }

    fn estimator_y_facing_occluder_scene_words() -> Vec<u32> {
        let mut scene = continuation_scene_words();
        let vertices_offset = scene[8] as usize;
        scene[vertices_offset..vertices_offset + 3].copy_from_slice(&[0, 1023 << 20, 1023]);
        let transform_offset = scene[4 + 4 * 4] as usize;
        scene[transform_offset + 5] = 0.5f32.to_bits();
        scene[transform_offset + 13] = 0.0f32.to_bits();
        scene[transform_offset + 14] = 1.0f32.to_bits();
        let bvh_offset = scene[4 + 7 * 4] as usize;
        for node in [3usize, 4] {
            let base = bvh_offset + node * 8;
            scene[base..base + 3].copy_from_slice(&[0.0f32.to_bits(); 3]);
            scene[base + 4..base + 7].copy_from_slice(&[
                1.0f32.to_bits(),
                0.0f32.to_bits(),
                1.0f32.to_bits(),
            ]);
        }
        scene
    }

    fn estimator_wall_at_z_one_scene(wall_color: [f32; 3]) -> Vec<u32> {
        let scene =
            estimator_scene_with_material(continuation_scene_words(), 0, wall_color, [0.0; 3], 0.0);
        let mut scene = estimator_scene_with_material(scene, 1, [1.0; 3], [0.25; 3], 1.0);
        let transform_offset = scene[4 + 4 * 4] as usize;
        scene[transform_offset + 6] = 1.0f32.to_bits();
        scene
    }

    fn estimator_wall_with_surface_material(
        base_color: [f32; 3],
        roughness: f32,
        metallic: f32,
        ior: f32,
        transmission: f32,
    ) -> Vec<u32> {
        let mut scene = estimator_wall_at_z_one_scene(base_color);
        let material = scene[4 + 8 * 4] as usize;
        for (word, value) in [
            (16usize, roughness),
            (17, metallic),
            (18, ior),
            (19, transmission),
        ] {
            scene[material + word] = value.to_bits();
        }
        scene
    }

    fn estimator_ao_visibility(gpu: &EstimatorGpu, world_record: [f32; 4]) -> f32 {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let world = storage(device, 16, "estimator AO G-buffer world", false);
        write(queue, &world, &bytes_f32(&world_record));
        let material = storage(device, 16, "estimator AO G-buffer material", false);
        write(queue, &material, &bytes_f32(&[0.0, 1.0, 1.0, 0.0]));
        let reservoirs = storage(device, 32, "estimator AO reservoirs", false);
        let direct = storage(device, 32, "estimator AO direct accumulator", false);
        let ao = storage(device, 16, "estimator AO state", false);
        let visibility = pipeline(device, "compute_wavefront_visibility.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator AO scene"),
            layout: &visibility.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator AO inputs and output"),
            layout: &visibility.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: reservoirs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: ao.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &visibility, &[&group0, &group1], 1, 1, 1);
        f32_at(&read(device, queue, &ao), 0)
    }

    struct EstimatorVisibilityOutput {
        direct_radiance: [f32; 3],
        ao_words: [u32; 4],
    }

    fn estimator_primary_visibility(
        gpu: &EstimatorGpu,
        world_record: [f32; 4],
        gbuffer_material_record: [f32; 4],
    ) -> EstimatorVisibilityOutput {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let world = storage(device, 16, "estimator primary visibility world", false);
        write(queue, &world, &bytes_f32(&world_record));
        let material = storage(device, 16, "estimator primary visibility material", false);
        write(queue, &material, &bytes_f32(&gbuffer_material_record));
        let reservoirs = storage(device, 32, "estimator primary visibility reservoir", false);
        let direct = storage(device, 32, "estimator primary visibility direct", false);
        write(queue, &direct, &bytes_f32(&[9.0, 8.0, 7.0, 1.0]));
        let ao = storage(device, 16, "estimator primary visibility AO", false);
        let mut ao_seed = bytes_f32(&[0.0, 0.25]);
        ao_seed.extend(bytes_u32(&[0, 99]));
        write(queue, &ao, &ao_seed);
        let visibility = pipeline(device, "compute_wavefront_visibility.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator primary visibility scene"),
            layout: &visibility.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator primary visibility inputs and outputs"),
            layout: &visibility.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: world.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: material.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: reservoirs.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: ao.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &visibility, &[&group0, &group1], 1, 1, 1);
        let direct_output = read(device, queue, &direct);
        let ao_output = read(device, queue, &ao);
        EstimatorVisibilityOutput {
            direct_radiance: std::array::from_fn(|channel| f32_at(&direct_output, channel)),
            ao_words: std::array::from_fn(|index| u32_at(&ao_output, index)),
        }
    }

    struct EstimatorNeeResolveOutput {
        indirect_radiance: [f32; 3],
        frame_token: u32,
        indirect_record: Vec<u8>,
    }

    fn estimator_nee_resolve(
        gpu: &EstimatorGpu,
        ray: RayQueueRecord,
        hit: HitRecord,
        record: SecondaryNeeRecord,
        initial_indirect: Option<[f32; 3]>,
    ) -> EstimatorNeeResolveOutput {
        estimator_nee_resolve_with_dispatch_count(gpu, ray, hit, record, initial_indirect, 2)
    }

    fn estimator_nee_resolve_with_dispatch_count(
        gpu: &EstimatorGpu,
        ray: RayQueueRecord,
        hit: HitRecord,
        record: SecondaryNeeRecord,
        initial_indirect: Option<[f32; 3]>,
        dispatch_count: u32,
    ) -> EstimatorNeeResolveOutput {
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let pixel = ray.pixel_index as usize;
        let ray_queue = storage(device, 64, "estimator NEE resolve ray queue", false);
        write(queue, &ray_queue, &ray_record_bytes(ray));
        let hit_header = storage(device, 24, "estimator NEE resolve hit header", false);
        write(queue, &hit_header, &bytes_u32(&[1, 1, 1, 0, 1, 0]));
        let hit_queue = storage(device, 32, "estimator NEE resolve hit queue", false);
        write(queue, &hit_queue, &hit_record_bytes(hit));
        let dispatch_args = storage(device, 12, "estimator NEE resolve dispatch args", false);
        write(queue, &dispatch_args, &bytes_u32(&[1, 1, 1]));

        let nee_records = storage(
            device,
            ((pixel + 1) * std::mem::size_of::<SecondaryNeeRecord>()) as u64,
            "estimator NEE resolve handoff",
            false,
        );
        let mut nee_bytes = vec![0u8; (pixel + 1) * std::mem::size_of::<SecondaryNeeRecord>()];
        let record_offset = pixel * std::mem::size_of::<SecondaryNeeRecord>();
        let mut record_bytes = bytes_f32(&record.origin);
        record_bytes.extend_from_slice(&record.normal_packed.to_ne_bytes());
        record_bytes.extend(bytes_f32(&record.path_throughput));
        record_bytes.extend_from_slice(&record.frame_token.to_ne_bytes());
        nee_bytes[record_offset..record_offset + record_bytes.len()].copy_from_slice(&record_bytes);
        write(queue, &nee_records, &nee_bytes);

        let indirect = storage(
            device,
            ((pixel + 1) * std::mem::size_of::<AccumulationRecord>()) as u64,
            "estimator NEE resolve indirect accumulator",
            false,
        );
        if let Some(initial) = initial_indirect {
            let mut accumulator = vec![0u8; (pixel + 1) * 32];
            let base = pixel * 32;
            let mut initial_bytes = bytes_f32(&[initial[0], initial[1], initial[2], 1.0, 0.0, 0.0]);
            initial_bytes.extend(bytes_u32(&[1, 1]));
            accumulator[base..base + initial_bytes.len()].copy_from_slice(&initial_bytes);
            write(queue, &indirect, &accumulator);
        }

        let resolver = pipeline(device, "compute_wavefront_nee_resolve.wgsl");
        let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator NEE resolve scene"),
            layout: &resolver.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.scene.as_entire_binding(),
                },
            ],
        });
        let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator NEE resolve queues and outputs"),
            layout: &resolver.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ray_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: hit_header.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hit_queue.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: nee_records.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        let group2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator NEE diagnostics"),
            layout: &resolver.get_bind_group_layout(2),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: gpu.diagnostics.as_entire_binding(),
            }],
        });
        for _ in 0..dispatch_count {
            dispatch(
                device,
                queue,
                &resolver,
                &[&group0, &group1, &group2],
                1,
                1,
                1,
            );
        }
        let indirect_bytes = read(device, queue, &indirect);
        let nee_output = read(device, queue, &nee_records);
        EstimatorNeeResolveOutput {
            indirect_radiance: std::array::from_fn(|channel| {
                f32_at(&indirect_bytes, pixel * 8 + channel)
            }),
            frame_token: u32_at(&nee_output, pixel * 8 + 7),
            indirect_record: indirect_bytes,
        }
    }

    fn estimator_scene_with_shadow_blocker(mut scene: Vec<u32>, z: f32) -> Vec<u32> {
        let transforms_offset = scene[4 + 4 * 4] as usize;
        scene[transforms_offset + 16 + 6] = z.to_bits();
        let indices_offset = scene[4] as usize;
        scene[indices_offset + 3..indices_offset + 6].copy_from_slice(&[0, 2, 1]);
        scene
    }

    #[test]
    fn headless_progressive_history_updates_only_for_sampled_pixels_and_stops_at_target() {
        let scene = continuation_scene_words();
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: progressive history test requires a native WebGPU adapter");
            return;
        };
        gpu.context.webgpu.queue.write_buffer(
            &gpu.constant,
            424,
            &(2u32 | (1u32 << 16)).to_ne_bytes(),
        );

        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let final_accumulator = storage(device, 32, "progressive current sample", false);
        let history = storage(device, 32, "progressive film history", false);
        let direct = storage(device, 32, "progressive direct accumulator", false);
        let indirect = storage(device, 32, "progressive multi-bounce indirect", false);
        let composite = pipeline(device, "compute_wavefront_composite.wgsl");
        let composite_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("progressive composite bindings"),
            layout: &composite.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        let temporal = pipeline(device, "compute_wavefront_denoise_temporal.wgsl");
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("progressive temporal history bindings"),
            layout: &temporal.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: history.as_entire_binding(),
                },
            ],
        });
        let accumulator = |radiance: [f32; 3], sample_marker: f32, count: u32| {
            let mut bytes = bytes_f32(&[
                radiance[0],
                radiance[1],
                radiance[2],
                sample_marker,
                0.2,
                0.1,
            ]);
            bytes.extend(bytes_u32(&[count, 1]));
            bytes
        };

        write(queue, &history, &accumulator([0.2, 0.4, 0.6], 1.0, 1));
        let mut direct_seed = bytes_f32(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        direct_seed.extend(bytes_u32(&[0, 0]));
        write(queue, &direct, &direct_seed);
        write(queue, &indirect, &accumulator([9.0, 9.0, 9.0], 1.0, 0));
        dispatch(device, queue, &composite, &[&composite_group], 1, 1, 1);
        let stale_composite = read(device, queue, &final_accumulator);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&stale_composite, channel)),
            [0.0; 3],
            "a stale indirect frame token must not reach composite radiance",
        );
        assert_eq!(f32_at(&stale_composite, 3), 0.0);
        dispatch(device, queue, &temporal, &[&group], 1, 1, 1);
        let unchanged = read(device, queue, &history);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&unchanged, channel)),
            [0.2, 0.4, 0.6],
            "pixels without a completed primary sample must keep their progressive mean",
        );
        assert_eq!(u32_at(&unchanged, 6), 1);

        write(queue, &history, &accumulator([0.2, 0.4, 0.6], 1.0, 1));
        let bounce_emission = [0.2, 0.1, 0.3];
        let first_bounce_nee = [0.3, 0.2, 0.1];
        let terminal_bounce_nee = [0.5, 0.5, 0.0];
        let full_path_radiance = std::array::from_fn(|channel| {
            bounce_emission[channel] + first_bounce_nee[channel] + terminal_bounce_nee[channel]
        });
        write(queue, &indirect, &accumulator(full_path_radiance, 1.0, 1));
        dispatch(device, queue, &composite, &[&composite_group], 1, 1, 1);
        let composite_sample = read(device, queue, &final_accumulator);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&composite_sample, channel)),
            full_path_radiance,
            "composite must include multiple-bounce emission and NEE additions",
        );
        assert_eq!(f32_at(&composite_sample, 3), 1.0);
        dispatch(device, queue, &temporal, &[&group], 1, 1, 1);
        let accumulated = read(device, queue, &history);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&accumulated, channel)),
            [0.6, 0.6, 0.5],
            "multiple bounce additions must update the progressive mean once",
        );
        assert_eq!(u32_at(&accumulated, 6), 2);

        write(
            queue,
            &final_accumulator,
            &accumulator([0.0, 0.0, 0.0], 1.0, 0),
        );
        dispatch(device, queue, &temporal, &[&group], 1, 1, 1);
        let converged = read(device, queue, &history);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&converged, channel)),
            [0.6, 0.6, 0.5],
            "the film must not advance beyond target SPP",
        );
        assert_eq!(u32_at(&converged, 6), 2);

        write(queue, &history, &accumulator([0.0; 3], 1.0, 0));
        write(queue, &final_accumulator, &accumulator([0.0; 3], 1.0, 0));
        dispatch(device, queue, &temporal, &[&group], 1, 1, 1);
        let zero_radiance_sample = read(device, queue, &history);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&zero_radiance_sample, channel)),
            [0.0; 3],
            "a completed black sample must still contribute to SPP count",
        );
        assert_eq!(u32_at(&zero_radiance_sample, 6), 1);

        let mut stale_history = accumulator([0.9, 0.9, 0.9], 1.0, 3);
        stale_history[28..32].copy_from_slice(&0u32.to_ne_bytes());
        write(queue, &history, &stale_history);
        write(
            queue,
            &final_accumulator,
            &accumulator([0.1, 0.2, 0.3], 1.0, 0),
        );
        dispatch(device, queue, &temporal, &[&group], 1, 1, 1);
        let reset_history = read(device, queue, &history);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&reset_history, channel)),
            [0.1, 0.2, 0.3],
            "a history-epoch mismatch must reset the progressive mean",
        );
        assert_eq!(u32_at(&reset_history, 6), 1);
    }

    #[test]
    fn headless_bilateral_filter_reduces_flat_noise_and_preserves_color_edge() {
        let Some(context) = block_on(RenderContext::create_headless(
            Arc::new(SharedData::default()),
            Arc::new(MessageHub::default()),
        )) else {
            eprintln!("SKIPPED: bilateral filter test requires a native WebGPU adapter");
            return;
        };
        let device = &context.webgpu.device;
        let queue = &context.webgpu.queue;
        let dimensions = (7u32, 5u32);
        let mut constants = vec![0u8; CONSTANT_BYTES];
        for (offset, value) in [
            (320, dimensions.0 as f32),
            (324, dimensions.1 as f32),
            (328, dimensions.0 as f32),
            (332, dimensions.1 as f32),
        ] {
            constants[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
        }
        constants[416..420].copy_from_slice(&1u32.to_ne_bytes());
        constants[420..424].copy_from_slice(&1u32.to_ne_bytes());
        constants[424..428].copy_from_slice(&(256u32 | (1u32 << 16)).to_ne_bytes());
        let constants_buffer = uniform(device, CONSTANT_BYTES as u64, "bilateral constants");
        write(queue, &constants_buffer, &constants);

        let mut history_bytes = Vec::with_capacity((dimensions.0 * dimensions.1 * 32) as usize);
        let mut input_flat_error = 0.0f32;
        let mut flat_count = 0u32;
        for row in 0..dimensions.1 {
            for column in 0..dimensions.0 {
                let base = if column < 3 { 0.25f32 } else { 0.85f32 };
                let noise = if (row + column) % 2 == 0 {
                    -0.12f32
                } else {
                    0.12f32
                };
                let value = base + noise;
                if column < 3 {
                    input_flat_error += (value - base) * (value - base);
                    flat_count += 1;
                }
                history_bytes.extend_from_slice(&bytes_f32(&[
                    value,
                    value,
                    value,
                    1.0,
                    base,
                    base * base + 0.0144,
                ]));
                history_bytes.extend_from_slice(&bytes_u32(&[16, 1]));
            }
        }
        let history = storage(
            device,
            history_bytes.len() as u64,
            "bilateral progressive history",
            false,
        );
        write(queue, &history, &history_bytes);
        let final_accumulator = storage(
            device,
            history_bytes.len() as u64,
            "bilateral filtered output",
            false,
        );
        write(queue, &final_accumulator, &history_bytes);
        let history_before = read(device, queue, &history);

        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bilateral history input layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bilateral filter layout"),
            bind_group_layouts: &[Some(&group_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production bilateral filter"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(production_shader(
                "compute_wavefront_denoise_bilateral.wgsl",
            ))),
        });
        let bilateral = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("production bilateral filter"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bilateral history input"),
            layout: &group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: constants_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: history.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &bilateral, &[&group], 1, 1, 1);
        let output = read(device, queue, &final_accumulator);
        let history_after = read(device, queue, &history);
        assert_eq!(
            history_after, history_before,
            "bilateral must not mutate progressive history"
        );

        let mut output_flat_error = 0.0f32;
        let mut left_edge = 0.0f32;
        let mut right_edge = 0.0f32;
        for row in 0..dimensions.1 {
            for column in 0..dimensions.0 {
                let pixel = (row * dimensions.0 + column) as usize;
                let offset = pixel * 32;
                let red = f32::from_ne_bytes(output[offset..offset + 4].try_into().unwrap());
                assert!(
                    red.is_finite(),
                    "filtered pixel {row},{column} must be finite"
                );
                if column < 3 {
                    output_flat_error += (red - 0.25) * (red - 0.25);
                }
                if row == dimensions.1 / 2 && column == 2 {
                    left_edge = red;
                }
                if row == dimensions.1 / 2 && column == 4 {
                    right_edge = red;
                }
            }
        }
        let input_mse = input_flat_error / flat_count as f32;
        let output_mse = output_flat_error / flat_count as f32;
        assert!(
            output_mse < input_mse * 0.6,
            "flat-region error should fall: input MSE={input_mse}, output MSE={output_mse}"
        );
        assert!(
            right_edge - left_edge > 0.45,
            "bilateral filter should preserve the high-contrast edge: left={left_edge}, right={right_edge}"
        );
    }

    #[test]
    fn headless_primary_rejected_ggx_sample_counts_zero_history() {
        let frame_index = 2;
        let view_length = (2.0f32 * 2.0 + 0.2 * 0.2).sqrt();
        let view = [2.0 / view_length, 0.0, 0.2 / view_length];
        assert!(
            estimator_primary_ggx_direction(frame_index, 0.8, view)[2] < 0.0,
            "the deterministic rough-metal draw must reflect below the +Z surface"
        );
        let scene = estimator_wall_with_surface_material([0.8, 0.4, 0.2], 0.8, 1.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, frame_index) else {
            eprintln!("SKIPPED: rejected GGX primary test requires a native WebGPU adapter");
            return;
        };
        let position = [0.25, 0.25, 0.25];
        let (_, header, history, indirect) = estimator_production_primary_output_with_header_state(
            &gpu,
            [
                position[0],
                position[1],
                position[2],
                axis_normal_packed_word([0.0, 0.0, 1.0]),
            ],
            [0.0, 1.0, 1.0, 0.0],
            [1, 0, 1, 0, 0, 0],
            Some([2.25, 0.25, 0.45]),
        );

        assert_eq!(
            header[1], 0,
            "a rejected below-surface GGX sample queues no ray"
        );
        assert_eq!(
            header[3], 0,
            "a rejected GGX sample does not overflow the queue"
        );
        assert_radiance(
            [
                f32_at(&indirect, 0),
                f32_at(&indirect, 1),
                f32_at(&indirect, 2),
            ],
            [0.0; 3],
            "a rejected GGX sample contributes zero indirect radiance",
        );
        assert_eq!(
            f32_at(&indirect, 3),
            1.0,
            "a valid rejected GGX sample must mark one film sample"
        );
        assert_eq!(u32_at(&indirect, 6), frame_index + 1);
        assert_eq!(u32_at(&indirect, 7), 1);

        let accumulated_history =
            estimator_temporal_history_after_primary(&gpu, &indirect, &history);
        assert_eq!(
            u32_at(&accumulated_history, 6),
            1,
            "the zero-radiance primary attempt advances temporal history exactly once"
        );
    }

    #[test]
    fn headless_primary_finite_zero_throughput_counts_history() {
        let frame_index = 1;
        let scene = estimator_wall_with_surface_material([0.0; 3], 0.0, 1.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, frame_index) else {
            eprintln!("SKIPPED: zero-throughput primary test requires a native WebGPU adapter");
            return;
        };
        let (_, header, history, indirect) = estimator_production_primary_output_with_header_state(
            &gpu,
            [0.25, 0.25, 0.25, axis_normal_packed_word([0.0, 0.0, 1.0])],
            [0.0, 1.0, 1.0, 0.0],
            [1, 0, 1, 0, 0, 0],
            None,
        );

        assert_eq!(
            header[1], 0,
            "finite zero throughput queues no continuation ray"
        );
        assert_eq!(
            header[3], 0,
            "finite zero throughput does not overflow the queue"
        );
        assert_radiance(
            [
                f32_at(&indirect, 0),
                f32_at(&indirect, 1),
                f32_at(&indirect, 2),
            ],
            [0.0; 3],
            "finite zero throughput contributes zero indirect radiance",
        );
        assert_eq!(
            f32_at(&indirect, 3),
            1.0,
            "a valid finite zero-throughput sample must mark film history"
        );
        assert_eq!(u32_at(&indirect, 6), frame_index + 1);
        assert_eq!(u32_at(&indirect, 7), 1);

        let accumulated_history =
            estimator_temporal_history_after_primary(&gpu, &indirect, &history);
        assert_eq!(
            u32_at(&accumulated_history, 6),
            1,
            "the zero-throughput primary attempt advances temporal history exactly once"
        );
    }

    #[test]
    fn headless_primary_sub_epsilon_lobe_counts_zero_history() {
        let metallic = f32::from_bits(1.0f32.to_bits() - 1);
        let frame_index = (0..u32::MAX)
            .find(|frame_index| {
                let seed = hash_u32(*frame_index);
                let selector = estimator_primary_random01(seed);
                let sample_y = estimator_primary_random01(seed ^ 0x9e37_79b9);
                selector > metallic && (1.0 - sample_y).sqrt() / std::f32::consts::PI > 0.0000001
            })
            .expect("a deterministic frame must select the valid sub-epsilon diffuse lobe");
        let seed = hash_u32(frame_index);
        let selector = estimator_primary_random01(seed);
        let diffuse_pdf =
            (1.0 - estimator_primary_random01(seed ^ 0x9e37_79b9)).sqrt() / std::f32::consts::PI;
        assert!(selector > metallic);
        assert!(diffuse_pdf > 0.0000001);
        assert!(1.0 - metallic <= 0.0000001);

        let scene = estimator_wall_with_surface_material([1.0; 3], 1.0, metallic, 1.001, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, frame_index) else {
            eprintln!("SKIPPED: sub-epsilon primary test requires a native WebGPU adapter");
            return;
        };
        let (_, header, history, indirect) = estimator_production_primary_output_with_header_state(
            &gpu,
            [0.25, 0.25, 1.0, axis_normal_packed_word([0.0, 0.0, 1.0])],
            [0.0, 1.0, 1.0, 0.0],
            [1, 0, 1, 0, 0, 0],
            None,
        );

        assert_eq!(header[1], 0, "a rejected valid BSDF draw queues no ray");
        assert_eq!(
            header[3], 0,
            "a rejected BSDF draw does not overflow the queue"
        );
        assert_radiance(
            [
                f32_at(&indirect, 0),
                f32_at(&indirect, 1),
                f32_at(&indirect, 2),
            ],
            [0.0; 3],
            "a rejected primary draw contributes zero indirect radiance",
        );
        assert_eq!(
            f32_at(&indirect, 3),
            1.0,
            "a validated BSDF draw rejected for sub-epsilon lobe probability must mark one film sample"
        );
        assert_eq!(u32_at(&indirect, 6), frame_index + 1);
        assert_eq!(u32_at(&indirect, 7), 1);

        let accumulated_history =
            estimator_temporal_history_after_primary(&gpu, &indirect, &history);
        assert_eq!(
            u32_at(&accumulated_history, 6),
            1,
            "the rejected zero-radiance draw advances temporal history exactly once"
        );
    }

    #[test]
    fn headless_primary_invalid_position_diagnostic_does_not_count_a_sample() {
        let scene = estimator_wall_with_surface_material([0.8, 0.4, 0.2], 0.0, 1.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!(
                "SKIPPED: primary invalid-position diagnostic requires a native WebGPU adapter"
            );
            return;
        };
        gpu.context.webgpu.queue.write_buffer(
            &gpu.constant,
            340,
            &inox_render::CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS.to_ne_bytes(),
        );
        let (_, header, history, indirect) = estimator_production_primary_output_with_header_state(
            &gpu,
            [
                f32::NAN,
                0.25,
                1.0,
                axis_normal_packed_word([0.0, 0.0, 1.0]),
            ],
            [0.0, 1.0, 1.0, 0.0],
            [1, 0, 1, 0, 1, 0],
            Some([0.25, 0.25, 2.0]),
        );

        assert_eq!(header[1], 0, "an invalid position must not enqueue a ray");
        assert_eq!(header[3], 0, "an invalid position is not a queue overflow");
        assert_eq!(
            u32_at(&history, 6),
            0,
            "an invalid position is not a film sample"
        );
        assert_eq!(
            f32_at(&indirect, 3),
            0.0,
            "an invalid position must not mark the scratch record sampled"
        );
        assert_eq!(
            f32_at(&indirect, 4),
            5.0,
            "diagnostics must identify the nonfinite-position primary return"
        );
        assert_eq!(
            u32_at(&indirect, 6),
            2,
            "diagnostic stamp must match this frame"
        );
        assert_eq!(
            u32_at(&indirect, 7),
            1,
            "diagnostic stamp must match the epoch"
        );
        let accumulated_history =
            estimator_temporal_history_after_primary(&gpu, &indirect, &history);
        assert_eq!(
            u32_at(&accumulated_history, 6),
            0,
            "diagnostic-only invalid input must remain uncounted by temporal history"
        );
    }

    #[test]
    fn headless_primary_queue_overflow_does_not_mark_film_sample() {
        let scene = estimator_wall_with_surface_material([0.8, 0.4, 0.2], 0.0, 1.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: primary overflow history test requires a native WebGPU adapter");
            return;
        };
        gpu.context.webgpu.queue.write_buffer(
            &gpu.constant,
            340,
            &inox_render::CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS.to_ne_bytes(),
        );
        let (_, header, history, indirect) = estimator_production_primary_output_with_header_state(
            &gpu,
            [0.25, 0.25, 1.0, axis_normal_packed_word([0.0, 0.0, 1.0])],
            [0.0, 1.0, 1.0, 0.0],
            [1, 1, 1, 0, 1, 0],
            None,
        );
        assert_eq!(
            header[1], 2,
            "the full one-slot queue records the failed append"
        );
        assert_eq!(header[3], 1, "the rejected enqueue marks queue overflow");
        assert_eq!(
            header[5], 1,
            "the rejected enqueue increments dropped records"
        );
        assert_eq!(
            u32_at(&history, 6),
            0,
            "a failed enqueue does not advance film history"
        );
        assert_eq!(
            f32_at(&indirect, 3),
            0.0,
            "a failed enqueue must not mark the indirect record as sampled"
        );
        assert_eq!(
            f32_at(&indirect, 4),
            9.0,
            "overflow diagnostics must not mark an unaccepted sample"
        );
        assert_eq!(u32_at(&indirect, 6), 2);
        assert_eq!(u32_at(&indirect, 7), 1);
        let accumulated_history =
            estimator_temporal_history_after_primary(&gpu, &indirect, &history);
        assert_eq!(
            u32_at(&accumulated_history, 6),
            0,
            "a failed primary enqueue must not advance temporal history"
        );
    }

    #[test]
    fn headless_production_primary_throughput_uses_gbuffer_material() {
        let base_color = [0.2, 0.6, 0.9];
        let emission = [4.0, 2.0, 1.0];
        let scene = estimator_scene_with_material(
            estimator_scene_with_material(continuation_scene_words(), 0, base_color, [0.0; 3], 0.0),
            1,
            [1.0; 3],
            emission,
            0.5,
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };

        let primary_ray = estimator_production_primary_ray(&gpu, [0.25, 0.25, 0.0, 0.0]);
        assert_eq!(primary_ray.bounce, 1);
        assert_eq!(
            primary_ray.flags & RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            "primary direct-coverage flag must be preserved"
        );
        assert_radiance(
            [
                primary_ray.throughput[0],
                primary_ray.throughput[1],
                primary_ray.throughput[2],
            ],
            base_color,
            "production PrimaryPass throughput must equal the G-buffer base color",
        );

        let targeted_scene = estimator_scene_with_emitter_target_from(
            scene,
            [
                primary_ray.origin_and_t_min[0],
                primary_ray.origin_and_t_min[1],
                primary_ray.origin_and_t_min[2],
            ],
            [
                primary_ray.direction_and_t_max[0],
                primary_ray.direction_and_t_max[1],
                primary_ray.direction_and_t_max[2],
            ],
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&targeted_scene),
        );
        let hit = estimator_traverse(&gpu, primary_ray);
        assert_eq!(
            hit.instance_id, 1,
            "production primary ray must hit emitter"
        );
        let indirect = estimator_shade(&gpu, primary_ray, hit);
        assert_radiance(
            indirect,
            [
                base_color[0] * emission[0] * 0.5,
                base_color[1] * emission[1] * 0.5,
                base_color[2] * emission[2] * 0.5,
            ],
            "primary material must weight indirect emitter radiance",
        );
    }

    #[test]
    fn headless_production_primary_samples_metallic_bsdf() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 0.0, 1.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: metallic primary test requires a native WebGPU adapter");
            return;
        };

        let normal = axis_normal_packed_word([0.0, 0.0, 1.0]);
        let (primary_ray, header) =
            estimator_production_primary_output(&gpu, [0.25, 0.25, 1.0, normal], 0);
        assert_eq!(
            header[1], 1,
            "a metallic camera-visible wall must emit a path"
        );
        assert_radiance(
            primary_ray.direction_and_t_max[..3].try_into().unwrap(),
            [0.0, 0.0, 1.0],
            "a smooth metallic primary surface must continue along its mirror direction",
        );
        assert_radiance(
            primary_ray.throughput[..3].try_into().unwrap(),
            base_color,
            "a metallic primary continuation must retain colored BSDF throughput",
        );
    }

    #[test]
    fn headless_production_primary_reservoir_uses_material_bsdf() {
        let base_color = [0.5, 0.4, 0.3];
        let mut scene =
            estimator_scene_with_material(continuation_scene_words(), 0, base_color, [0.0; 3], 0.0);
        scene = estimator_scene_with_material(scene, 1, base_color, [0.0; 3], 0.0);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 1.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 48 + 16] = 0.45f32.to_bits();
        scene[material_offset + 48 + 17] = 1.0f32.to_bits();
        scene =
            estimator_scene_with_lights(scene, &[estimator_light_record([0.0, 0.0, 2.0], None)]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: primary reservoir material test requires a native WebGPU adapter");
            return;
        };

        let diffuse = estimator_direct(&gpu, [0.0, 1.0, 1.0, 0.0]).radiance;
        let metallic = estimator_direct(&gpu, [1.0, 1.0, 1.0, 0.0]).radiance;
        let difference = (0..3)
            .map(|channel| (diffuse[channel] - metallic[channel]).abs())
            .sum::<f32>();
        assert!(
            difference > 1.0e-3,
            "the same sampled light must be evaluated against each packed BSDF; diffuse={diffuse:?}, metallic={metallic:?}"
        );
    }

    #[test]
    fn headless_primary_reservoir_preserves_the_sum_of_equal_light_candidates() {
        let mut scene =
            estimator_scene_with_material(continuation_scene_words(), 0, [1.0; 3], [0.0; 3], 0.0);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 1.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 18] = 1.5f32.to_bits();
        scene[material_offset + 19] = 0.0f32.to_bits();

        let light = estimator_light_record([0.0, 0.0, 2.0], None);
        scene = estimator_scene_with_lights(scene, &[light; 4]);
        scene = estimator_scene_with_alias_table(
            scene,
            &[
                [0, 1.0f32.to_bits(), 0.25f32.to_bits(), 0],
                [1, 1.0f32.to_bits(), 0.25f32.to_bits(), 0],
                [2, 1.0f32.to_bits(), 0.25f32.to_bits(), 0],
                [3, 1.0f32.to_bits(), 0.25f32.to_bits(), 0],
            ],
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: primary reservoir estimator test requires a native WebGPU adapter");
            return;
        };

        let actual = estimator_direct(&gpu, [0.0, 1.0, 1.0, 0.0]).radiance;
        let expected = [0.3087607; 3];
        assert_radiance(
            actual,
            expected,
            "four equal-probability light candidates must retain their summed contribution",
        );
    }

    #[test]
    fn headless_primary_reservoir_orients_geometric_normal_toward_camera() {
        let mut scene =
            estimator_scene_with_material(continuation_scene_words(), 0, [1.0; 3], [0.0; 3], 0.0);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 1.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 18] = 1.5f32.to_bits();
        scene[material_offset + 19] = 0.0f32.to_bits();
        scene =
            estimator_scene_with_lights(scene, &[estimator_light_record([0.0, 0.0, 2.0], None)]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: back-facing G-buffer normal test requires a native WebGPU adapter");
            return;
        };
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 120, &1.0f32.to_ne_bytes());

        let actual = estimator_direct_with_surface_and_reservoir(
            &gpu,
            [0.0, 0.0, 0.0, axis_normal_packed_word([0.0, 0.0, -1.0])],
            [0.0, 1.0, 1.0, 0.0],
            [
                9,
                8,
                7.0f32.to_bits(),
                6.0f32.to_bits(),
                5.0f32.to_bits(),
                4,
                3,
                2.0f32.to_bits(),
            ],
        )
        .radiance;
        assert_radiance(
            actual,
            [0.07719014; 3],
            "a camera-facing interior surface must receive direct light despite its geometric normal winding",
        );
    }

    #[test]
    fn headless_primary_reservoir_temporal_reuse_preserves_aggregate_weight() {
        let mut scene =
            estimator_scene_with_material(continuation_scene_words(), 0, [1.0; 3], [0.0; 3], 0.0);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 1.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 18] = 1.5f32.to_bits();
        scene[material_offset + 19] = 0.0f32.to_bits();
        scene =
            estimator_scene_with_lights(scene, &[estimator_light_record([0.0, 0.0, 2.0], None)]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: temporal reservoir reuse test requires a native WebGPU adapter");
            return;
        };

        let expected: [f32; 3] = [0.07719014; 3];
        let selected_target: f32 = expected[0] + 0.000001;
        let previous_reservoir = [
            0,
            4,
            (selected_target * 4.0).to_bits(),
            1.0f32.to_bits(),
            selected_target.to_bits(),
            1,
            1,
            0.25f32.to_bits(),
        ];
        let actual =
            estimator_direct_with_reservoir(&gpu, [0.0, 1.0, 1.0, 0.0], previous_reservoir);
        assert_radiance(
            actual.radiance,
            expected,
            "temporal reuse must preserve the previous reservoir's aggregate weight",
        );
        assert_eq!(
            actual.reservoir_words[1], 5,
            "temporal reuse must retain four prior candidates and add one fresh candidate",
        );
        let weight_sum = f32::from_bits(actual.reservoir_words[2]);
        assert!(
            (weight_sum - 5.0 * selected_target).abs() <= 1e-6,
            "temporal reuse must preserve aggregate weight: got {weight_sum}, expected {}",
            5.0 * selected_target,
        );
    }

    #[test]
    fn headless_nonemissive_hit_adds_no_heuristic_indirect_energy() {
        let scene = estimator_scene_with_material(
            continuation_scene_words(),
            0,
            [0.2, 0.6, 0.9],
            [0.0; 3],
            0.0,
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            throughput: [0.5, 0.25, 0.75, 1.0],
            bounce: 2,
            ..estimator_manual_ray(0)
        };
        let hit = estimator_traverse(&gpu, ray);
        let actual = estimator_shade(&gpu, ray, hit);
        assert_radiance(actual, [0.0; 3], "non-emissive hits must not invent light");
    }

    #[test]
    fn headless_emissive_hit_adds_throughput_weighted_radiance() {
        let scene = estimator_scene_with_material(
            continuation_scene_words(),
            0,
            [0.2, 0.6, 0.9],
            [4.0, 2.0, 1.0],
            0.5,
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            throughput: [0.5, 0.25, 0.75, 1.0],
            bounce: 2,
            ..estimator_manual_ray(0)
        };
        let hit = estimator_traverse(&gpu, ray);
        let actual = estimator_shade(&gpu, ray, hit);
        assert_radiance(
            actual,
            [1.0, 0.25, 0.375],
            "emission must use path throughput",
        );
    }

    #[test]
    fn headless_indirect_shade_preserves_environment_miss_energy() {
        let scene = continuation_scene_words();
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25, 0.25, 2.0, 0.001],
            direction_and_t_max: [0.0, 1.0, 0.0, 1000.0],
            throughput: [0.5, 1.0, 2.0, 1.0],
            pixel_index: 0,
            bounce: 1,
            flags: 1,
            ..RayQueueRecord::default()
        };
        let miss = estimator_traverse(&gpu, ray);
        assert_eq!(
            miss.visibility_id, 0,
            "production traversal must emit an environment miss"
        );
        let actual = estimator_shade(&gpu, ray, miss);
        assert_radiance(
            actual,
            [192.0 / 255.0 * 0.5, 64.0 / 255.0, 32.0 / 255.0 * 2.0],
            "environment misses must remain throughput-weighted indirect radiance",
        );
    }

    #[test]
    fn headless_secondary_nee_coverage_refreshes_each_continuation() {
        let scene = estimator_scene_with_lights(
            estimator_scene_with_material(
                continuation_scene_words(),
                0,
                [0.8, 0.4, 0.2],
                [0.0; 3],
                0.0,
            ),
            &[estimator_light_record([0.2, 0.7, 1.0], None)],
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: secondary coverage test requires a native WebGPU adapter");
            return;
        };
        let first_ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [1.0; 4],
            pixel_index: 0,
            bounce: 1,
            sample_index: 17,
            ..RayQueueRecord::default()
        };
        let first_hit = estimator_traverse(&gpu, first_ray);
        let (bounce_two, _, record) =
            estimator_next_bounce_output_with_nee(&gpu, first_ray, first_hit);
        assert_eq!(record.frame_token, 1);
        assert_ne!(bounce_two.flags & RAY_FLAG_SECONDARY_NEE_ESTIMATED, 0);

        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 404, &3u32.to_ne_bytes());
        let mut second_ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            pixel_index: 0,
            bounce: 2,
            flags: bounce_two.flags,
            ..first_ray
        };
        second_ray.sample_index = estimator_diffuse_sample_index(0, 0, 2);
        let second_hit = estimator_traverse(&gpu, second_ray);
        let (bounce_three, header, second_record) =
            estimator_next_bounce_output_with_nee(&gpu, second_ray, second_hit);
        assert_eq!(
            header[1], 1,
            "the next BSDF continuation must remain queued"
        );
        assert_eq!(bounce_three.bounce, 3);
        assert_ne!(
            bounce_three.flags & RAY_FLAG_SECONDARY_NEE_ESTIMATED,
            0,
            "a represented continuous continuation remains NEE-covered at later depths"
        );
        assert_eq!(
            second_record.frame_token, 1,
            "each continuous hit must publish its own frame-stamped NEE handoff"
        );
    }

    #[test]
    fn headless_delta_reflection_and_transmission_preserve_represented_emission() {
        fn trace_delta_emitter(transmission: bool) -> Option<[f32; 3]> {
            let mut scene = estimator_scene_with_material(
                continuation_scene_words(),
                0,
                [0.8, 0.4, 0.2],
                [0.0; 3],
                0.0,
            );
            scene = estimator_scene_with_material(scene, 1, [1.0; 3], [4.0, 2.0, 1.0], 0.5);
            let material_offset = scene[4 + 8 * 4] as usize;
            scene[material_offset + 16] = 0.0f32.to_bits();
            scene[material_offset + 17] = (if transmission { 0.0f32 } else { 1.0f32 }).to_bits();
            scene[material_offset + 18] = 1.5f32.to_bits();
            scene[material_offset + 19] = (if transmission { 1.0f32 } else { 0.0f32 }).to_bits();
            if transmission {
                let indices_offset = scene[4] as usize;
                scene[indices_offset..indices_offset + 3].copy_from_slice(&[0, 2, 1]);
            }
            scene = estimator_scene_with_lights(
                scene,
                &[
                    estimator_light_record([0.2, 0.7, 1.0], Some(0)),
                    estimator_light_record([0.2, 0.7, 3.0], Some(1)),
                ],
            );
            let gpu = estimator_gpu_at_frame(&scene, 0)?;
            let ray = RayQueueRecord {
                origin_and_t_min: if transmission {
                    [0.2, 0.7, -2.0, 0.001]
                } else {
                    [0.2, 0.7, 2.0, 0.001]
                },
                direction_and_t_max: if transmission {
                    [0.0, 0.0, 1.0, 100.0]
                } else {
                    [0.0, 0.0, -1.0, 100.0]
                },
                throughput: [1.0; 4],
                pixel_index: 0,
                bounce: 1,
                ..RayQueueRecord::default()
            };
            let hit = estimator_traverse(&gpu, ray);
            assert_eq!(
                hit.instance_id, 0,
                "the delta path must begin on the receiver"
            );
            let sample_index = (0..10_000u32)
                .find(|sample_index| {
                    let seed = hash_u32(ray.pixel_index ^ (ray.bounce * 31) ^ *sample_index);
                    let selector = (hash_u32(seed) & 0x00ff_ffff) as f32 / 16_777_216.0;
                    if transmission {
                        selector > 0.1
                    } else {
                        true
                    }
                })
                .expect("a deterministic delta event sample must exist");
            let ray = RayQueueRecord {
                sample_index,
                ..ray
            };
            let (child, header, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
            assert_eq!(header[1], 1, "delta continuation must remain queued");
            assert_eq!(
                record.frame_token, 0,
                "a delta event has no continuous NEE handoff"
            );
            assert_eq!(child.flags & RAY_FLAG_SECONDARY_NEE_ESTIMATED, 0);
            assert!(child.direction_and_t_max[2] > 0.0);

            let targeted_scene = estimator_scene_with_emitter_target_from(
                scene,
                child.origin_and_t_min[..3].try_into().unwrap(),
                child.direction_and_t_max[..3].try_into().unwrap(),
            );
            write(
                &gpu.context.webgpu.queue,
                &gpu.scene,
                &bytes_u32(&targeted_scene),
            );
            let emitter_hit = estimator_traverse(&gpu, child);
            assert_eq!(
                emitter_hit.instance_id, 1,
                "the delta child must reach its emitter"
            );
            let shaded = estimator_shade(&gpu, child, emitter_hit);
            let expected = [
                child.throughput[0] * 2.0,
                child.throughput[1],
                child.throughput[2] * 0.5,
            ];
            assert_radiance(
                shaded,
                expected,
                if transmission {
                    "delta transmission must preserve represented emitter radiance"
                } else {
                    "delta reflection must preserve represented emitter radiance"
                },
            );
            Some(shaded)
        }

        let Some(reflection) = trace_delta_emitter(false) else {
            eprintln!("SKIPPED: delta emitter test requires a native WebGPU adapter");
            return;
        };
        assert!(reflection.iter().all(|value| *value > 0.0));
        let transmission = trace_delta_emitter(true)
            .expect("native adapter remains available for transmission validation");
        assert!(transmission.iter().all(|value| *value > 0.0));
    }

    #[test]
    fn headless_production_nee_resolves_second_and_terminal_hits() {
        let mut scene = estimator_wall_at_z_one_scene([0.8, 0.4, 0.2]);
        scene =
            estimator_scene_with_lights(scene, &[estimator_light_record([0.2, 0.7, 2.0], None)]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: multi-hit NEE test requires a native WebGPU adapter");
            return;
        };

        let sample_index = (0..10_000u32)
            .find(|sample_index| {
                let seed = hash_u32(37 ^ 31 ^ *sample_index);
                let selector = ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                selector > 0.1 && estimator_diffuse_direction(37, 0, 1, *sample_index)[2] > 0.6
            })
            .expect("the packed wall must have a deterministic diffuse continuation");
        let first_ray = RayQueueRecord {
            sample_index,
            ..estimator_manual_ray(sample_index)
        };
        let first_hit = estimator_traverse(&gpu, first_ray);
        assert_eq!(
            first_hit.instance_id, 0,
            "the first continuation must hit the wall"
        );
        let (second_ray, first_header, first_record) =
            estimator_next_bounce_output_with_nee(&gpu, first_ray, first_hit);
        assert_eq!(
            first_header[1], 1,
            "the first continuation must remain queued"
        );
        assert_eq!(
            first_record.frame_token, 1,
            "the first hit must retain NEE coverage"
        );

        let second_surface_scene = estimator_scene_with_emitter_target_from(
            scene,
            second_ray.origin_and_t_min[..3].try_into().unwrap(),
            second_ray.direction_and_t_max[..3].try_into().unwrap(),
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&second_surface_scene),
        );
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 404, &3u32.to_ne_bytes());
        let second_hit = estimator_traverse(&gpu, second_ray);
        assert_eq!(
            second_hit.instance_id, 1,
            "the second continuation must hit the packed surface"
        );
        let (third_ray, second_header, second_record) =
            estimator_next_bounce_output_with_nee(&gpu, second_ray, second_hit);
        assert_eq!(
            second_header[1], 1,
            "the nonterminal second hit must emit a third ray"
        );
        assert_eq!(third_ray.bounce, 3);
        let second_nee = estimator_nee_resolve(&gpu, second_ray, second_hit, second_record, None);

        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 404, &2u32.to_ne_bytes());
        let (_, terminal_header, terminal_record) =
            estimator_next_bounce_output_with_nee(&gpu, second_ray, second_hit);
        assert_eq!(
            terminal_header[1], 0,
            "a max-depth hit must not enqueue another ray"
        );
        let terminal_nee =
            estimator_nee_resolve(&gpu, second_ray, second_hit, terminal_record, None);
        assert!(
            second_nee
                .indirect_radiance
                .iter()
                .any(|value| *value > 0.0)
                && terminal_nee
                    .indirect_radiance
                    .iter()
                    .any(|value| *value > 0.0),
            "both later and terminal hits must resolve NEE: second={:?}, terminal={:?}",
            second_nee.indirect_radiance,
            terminal_nee.indirect_radiance,
        );
        assert_eq!(
            second_nee.frame_token, 0,
            "the resolver must consume the handoff once"
        );
        assert_eq!(
            terminal_nee.frame_token, 0,
            "terminal NEE must consume the handoff once"
        );
        assert_eq!(
            second_record.frame_token, 1,
            "a later diffuse-capable hit must publish current-frame NEE"
        );
        assert!(
            second_record
                .path_throughput
                .iter()
                .any(|value| *value > 0.0),
            "the second-hit NEE handoff must carry a nonzero BSDF estimate"
        );
        assert_eq!(
            terminal_record.frame_token, 1,
            "a max-depth hit must still publish current-frame NEE"
        );
    }

    #[test]
    fn headless_production_nee_weights_diffuse_and_specular() {
        const SAMPLE_COUNT: u32 = 4;
        const RAY_PIXEL: u32 = 37;
        const FRAME_SERIAL: u32 = 1;
        const LIGHT_POSITIONS: [[f32; 3]; 2] = [[0.2, 0.7, 2.0], [0.8, 0.2, 2.0]];
        let base_color = [0.8, 0.4, 0.2];
        let lights = [
            estimator_light_record(LIGHT_POSITIONS[0], None),
            estimator_light_record(LIGHT_POSITIONS[1], None),
        ];
        let alias_records = [
            [1, 0.5f32.to_bits(), 0.25f32.to_bits(), 0],
            [1, 1.0f32.to_bits(), 0.75f32.to_bits(), 0],
        ];
        let estimate = |roughness: f32, metallic: f32| {
            let mut scene =
                estimator_wall_with_surface_material(base_color, roughness, metallic, 1.5, 0.0);
            scene = estimator_scene_with_lights(scene, &lights);
            scene = estimator_scene_with_alias_table(scene, &alias_records);
            let gpu = estimator_gpu_at_frame(&scene, 0)?;
            gpu.context.webgpu.queue.write_buffer(
                &gpu.constant,
                424,
                &(256u32 | (SAMPLE_COUNT << 16)).to_ne_bytes(),
            );
            let sample_index = if metallic > 0.0 {
                estimator_rough_specular_sample_index(
                    RAY_PIXEL,
                    0,
                    1,
                    0.808,
                    [0.0, 0.0, 1.0],
                    [0.0, 0.0, 1.0],
                    false,
                )
            } else {
                estimator_sample_index_for_selector(RAY_PIXEL, 0, 1, |selector| selector > 0.1)
            };
            let ray = RayQueueRecord {
                pixel_index: RAY_PIXEL,
                sample_index,
                ..estimator_manual_ray(sample_index)
            };
            let hit = estimator_traverse(&gpu, ray);
            assert_eq!(
                hit.instance_id, 0,
                "the NEE sample must hit the packed wall"
            );
            let (_, header, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
            assert_eq!(header[1], 1, "the sampled continuation must remain queued");
            assert_eq!(
                record.frame_token, FRAME_SERIAL,
                "the NEE handoff must be current-frame"
            );
            let actual = estimator_nee_resolve(&gpu, ray, hit, record, None).indirect_radiance;
            Some((record, ray, actual))
        };

        let expected_with_light_pmf = |record: SecondaryNeeRecord,
                                       ray: RayQueueRecord,
                                       roughness: f32,
                                       metallic: f32| {
            let mut expected = [0.0; 3];
            let base_color = [0.8, 0.4, 0.2];
            for nee_sample in 0..SAMPLE_COUNT {
                let seed = hash_u32(
                    ray.pixel_index
                        ^ FRAME_SERIAL
                        ^ nee_sample.wrapping_mul(0x9e37_79b9)
                        ^ 0x6c8e_9cf5,
                );
                let bucket = hash_u32(seed) % 2;
                let coin = hash_u32(seed ^ 0x9e37_79b9) as f32 / 4_294_967_296.0;
                let light_id = if bucket == 0 && coin >= 0.5 {
                    1
                } else {
                    bucket
                };
                let selection_probability = if light_id == 0 { 0.25 } else { 0.75 };
                let to_light = std::array::from_fn::<_, 3, _>(|axis| {
                    LIGHT_POSITIONS[light_id as usize][axis] - record.origin[axis]
                });
                let distance_squared = to_light.iter().map(|value| value * value).sum::<f32>();
                let distance = distance_squared.sqrt();
                let light_direction = to_light.map(|value| value / distance);
                let n_dot_l = light_direction[2].max(0.0);
                let light_evaluation = n_dot_l / distance_squared;
                let half_length = ((1.0 + light_direction[2]).max(0.0) * 0.5).sqrt();
                let alpha = roughness.max(0.045).powi(2);
                let alpha_squared = alpha * alpha;
                let denominator = half_length * half_length * (alpha_squared - 1.0) + 1.0;
                let distribution =
                    alpha_squared / (std::f32::consts::PI * denominator * denominator);
                let direction_pdf = distribution * half_length / (4.0 * half_length);
                let grazing = (1.0 - half_length).powi(5);
                let dielectric_fresnel = 0.04 + 0.96 * grazing;
                let diffuse_weight = (1.0 - metallic) * 0.96;
                let scale = light_evaluation / selection_probability / SAMPLE_COUNT as f32;
                for channel in 0..3 {
                    let metal_fresnel = base_color[channel] + (1.0 - base_color[channel]) * grazing;
                    let fresnel = dielectric_fresnel * (1.0 - metallic) + metal_fresnel * metallic;
                    let diffuse = base_color[channel] * diffuse_weight / std::f32::consts::PI;
                    let specular = if roughness < 0.2 || n_dot_l <= 0.0 {
                        0.0
                    } else {
                        fresnel * direction_pdf / n_dot_l
                    };
                    expected[channel] += ray.throughput[channel] * (diffuse + specular) * scale;
                }
            }
            expected
        };

        let Some((diffuse_record, diffuse_ray, diffuse_estimate)) = estimate(1.0, 0.0) else {
            eprintln!("SKIPPED: diffuse NEE test requires a native WebGPU adapter");
            return;
        };
        assert_radiance(
            diffuse_estimate,
            expected_with_light_pmf(diffuse_record, diffuse_ray, 1.0, 0.0),
            "diffuse NEE must include each light PMF and divide by the configured sample count",
        );
        let (specular_record, specular_ray, specular_estimate) = estimate(0.45, 0.8)
            .expect("native adapter must remain available for rough-specular NEE");
        assert_radiance(
            specular_estimate,
            expected_with_light_pmf(specular_record, specular_ray, 0.45, 0.8),
            "rough-specular NEE must include each light PMF and divide by the configured sample count",
        );
        let material_response_difference = (0..3)
            .map(|channel| (diffuse_estimate[channel] - specular_estimate[channel]).abs())
            .sum::<f32>();
        assert!(
            material_response_difference > 1.0e-3,
            "the same sampled lights must produce distinct diffuse and rough-specular BSDF estimates: diffuse={diffuse_estimate:?}, rough-specular={specular_estimate:?}"
        );
    }

    #[test]
    fn headless_secondary_nee_color_reaches_composited_film_history() {
        fn trace_wall_color(wall_color: [f32; 3]) -> Option<[f32; 3]> {
            let scene = estimator_scene_with_lights(
                estimator_wall_with_surface_material(wall_color, 1.0, 0.0, 1.5, 0.0),
                &[estimator_light_record([0.2, 0.7, 2.0], None)],
            );
            let gpu = estimator_gpu_at_frame(&scene, 0)?;
            let sample_index =
                estimator_sample_index_for_selector(0, 0, 1, |selector| selector > 0.1);
            let ray = RayQueueRecord {
                pixel_index: 0,
                sample_index,
                ..estimator_manual_ray(sample_index)
            };
            let hit = estimator_traverse(&gpu, ray);
            assert_eq!(hit.instance_id, 0, "the path must hit the colored wall");
            let (_, _, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
            assert_eq!(
                record.frame_token, 1,
                "the wall hit must publish its NEE handoff"
            );

            let resolved = estimator_nee_resolve(&gpu, ray, hit, record, None);
            assert_eq!(
                resolved.frame_token, 0,
                "the resolver must consume the NEE handoff"
            );
            assert!(
                f32_at(&resolved.indirect_record, 5) > 0.0,
                "the current-frame indirect record must report resolved NEE luminance"
            );
            assert_eq!(
                f32_at(&resolved.indirect_record, 3),
                1.0,
                "NEE resolve alone must not count a continued ray as shaded"
            );
            let history =
                estimator_temporal_history_after_primary(&gpu, &resolved.indirect_record, &[0; 32]);
            let film_radiance = std::array::from_fn(|channel| f32_at(&history, channel));
            assert_eq!(
                u32_at(&history, 6),
                1,
                "the NEE result must advance film history once"
            );
            assert_radiance(
                film_radiance,
                resolved.indirect_radiance,
                "composite and temporal history must preserve the accumulated NEE color",
            );
            Some(film_radiance)
        }

        let Some(red) = trace_wall_color([0.8, 0.1, 0.1]) else {
            eprintln!("SKIPPED: wall-color film test requires a native WebGPU adapter");
            return;
        };
        let green = trace_wall_color([0.1, 0.8, 0.1])
            .expect("native adapter must remain available for both wall materials");
        assert!(
            red[0] > red[1] * 4.0,
            "red-wall NEE must reach film history: {red:?}"
        );
        assert!(
            green[1] > green[0] * 4.0,
            "green-wall NEE must reach film history: {green:?}"
        );
    }

    #[test]
    fn headless_production_bounce_diagnostics_attribute_hits_and_nee_by_material() {
        let scene = estimator_scene_with_lights(
            estimator_wall_with_surface_material([0.8, 0.4, 0.2], 1.0, 0.0, 1.5, 0.0),
            &[estimator_light_record([0.2, 0.7, 2.0], None)],
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: bounce diagnostics test requires a native WebGPU adapter");
            return;
        };
        gpu.context.webgpu.queue.write_buffer(
            &gpu.constant,
            340,
            &inox_render::CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS.to_ne_bytes(),
        );

        let sample_index = estimator_sample_index_for_selector(0, 0, 1, |selector| selector > 0.1);
        let ray = RayQueueRecord {
            pixel_index: 0,
            sample_index,
            ..estimator_manual_ray(sample_index)
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(hit.instance_id, 0, "the diagnostic path must hit the wall");
        let (_, header, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
        assert_eq!(header[1], 1, "the production continuation must be enqueued");
        let resolved = estimator_nee_resolve(&gpu, ray, hit, record, None);
        assert_eq!(resolved.frame_token, 0, "the NEE handoff must be consumed");

        let diagnostics = read(
            &gpu.context.webgpu.device,
            &gpu.context.webgpu.queue,
            &gpu.diagnostics,
        );
        let diagnostic_words = diagnostics
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_ne_bytes(*word))
            .collect::<Vec<_>>();
        let records = wavefront_bounce_diagnostic_records(&diagnostic_words)
            .expect("diagnostic buffer must match the fixed bounce/material layout");
        let wall = records
            .iter()
            .find(|record| record.bounce == 1 && record.material_id == Some(0))
            .expect("the first-bounce wall bucket must be reported");
        assert_eq!(wall.hits, 1);
        assert_eq!(wall.continued, 1);
        assert_eq!(wall.nee_samples, 1);
        assert_eq!(wall.nee_contributions, 1);
        assert!(wall.nee_max_clipped_luminance > 0.0);
    }

    #[test]
    fn headless_shade_tags_the_first_bounce_hit_material_for_cube_transfer_diagnostics() {
        let scene = estimator_scene_with_material(
            continuation_scene_words(),
            0,
            [0.8, 0.4, 0.2],
            [0.0; 3],
            0.0,
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: first-bounce material tag test requires a native WebGPU adapter");
            return;
        };
        gpu.context.webgpu.queue.write_buffer(
            &gpu.constant,
            340,
            &inox_render::CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS.to_ne_bytes(),
        );
        let ray = RayQueueRecord {
            pixel_index: 0,
            bounce: 1,
            ..estimator_manual_ray(0)
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(hit.instance_id, 0);
        let output = estimator_shade_record(&gpu, ray, hit);
        let material_tag = (f32_at(&output, 3).fract() * 512.0).round() as u32;
        assert_eq!(
            material_tag, 1,
            "first-bounce material zero must be tagged independently from the sample marker"
        );
        let record = AccumulationRecord {
            radiance_and_weight: [
                f32_at(&output, 0),
                f32_at(&output, 1),
                f32_at(&output, 2),
                f32_at(&output, 3),
            ],
            first_and_second_moment: [f32_at(&output, 4), f32_at(&output, 5)],
            history_length: u32_at(&output, 6),
            flags: u32_at(&output, 7),
        };
        let transfer = inox_graphics::passes::pathtracing_common::first_bounce_material_transfer_diagnostics_by_id(
            &[[5.0, 1.0, 0.0, 0.0]],
            &[record],
            1,
        )
        .unwrap();
        assert_eq!(transfer.0, 1);
        assert_eq!(transfer.1.len(), 1);
        assert_eq!(transfer.1[0].source_material_id, 5);
        assert_eq!(transfer.1[0].first_hit_material_id, 0);
    }

    #[test]
    fn headless_secondary_nee_suppresses_other_represented_emitters_only() {
        fn trace_emitter(
            represent_secondary_source: bool,
        ) -> Option<([f32; 3], [f32; 3], f32, f32)> {
            let emission = [4.0, 2.0, 1.0];
            let mut scene = estimator_scene_with_material(
                continuation_scene_words(),
                0,
                [0.8, 0.4, 0.2],
                [0.0; 3],
                0.0,
            );
            scene = estimator_scene_with_material(scene, 1, [1.0; 3], emission, 0.5);
            let primary_source = estimator_light_record([0.2, 0.7, 1.0], Some(0));
            let secondary_source = estimator_light_record([1.0 / 3.0, 2.0 / 3.0, 3.0], Some(1));
            scene = if represent_secondary_source {
                estimator_scene_with_lights(scene, &[primary_source, secondary_source])
            } else {
                estimator_scene_with_lights(scene, &[primary_source])
            };
            if represent_secondary_source {
                scene = estimator_scene_with_alias_table(
                    scene,
                    &[
                        [1, 0.5f32.to_bits(), 0.25f32.to_bits(), 0],
                        [1, 1.0f32.to_bits(), 0.75f32.to_bits(), 0],
                    ],
                );
            }
            let gpu = estimator_gpu_at_frame(&scene, 0)?;
            let first_ray = RayQueueRecord {
                origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
                direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
                throughput: [1.0; 4],
                pixel_index: 0,
                bounce: 1,
                sample_index: estimator_secondary_nee_sample_index(0, 0),
                ..RayQueueRecord::default()
            };
            let first_hit = estimator_traverse(&gpu, first_ray);
            assert_eq!(first_hit.instance_id, 0);
            let (nee_ray, _, _nee_record) =
                estimator_next_bounce_output_with_nee(&gpu, first_ray, first_hit);
            assert_ne!(nee_ray.flags & RAY_FLAG_SECONDARY_NEE_ESTIMATED, 0);
            let targeted_scene = estimator_scene_with_emitter_target_from(
                scene,
                nee_ray.origin_and_t_min[..3].try_into().unwrap(),
                nee_ray.direction_and_t_max[..3].try_into().unwrap(),
            );
            write(
                &gpu.context.webgpu.queue,
                &gpu.scene,
                &bytes_u32(&targeted_scene),
            );
            let emitter_hit = estimator_traverse(&gpu, nee_ray);
            assert_eq!(
                emitter_hit.instance_id, 1,
                "continuation must reach the secondary emitter"
            );
            let output = estimator_shade_record(&gpu, nee_ray, emitter_hit);
            Some((
                nee_ray.throughput[..3].try_into().unwrap(),
                std::array::from_fn(|channel| f32_at(&output, channel)),
                f32_at(&output, 4),
                f32_at(&output, 3),
            ))
        }

        let Some((_, represented, surface_hit_count, nee_covered_marker)) = trace_emitter(true)
        else {
            eprintln!("SKIPPED: secondary emitter partition test requires a native WebGPU adapter");
            return;
        };
        assert_radiance(
            represented,
            [0.0; 3],
            "a different represented synthetic emitter is owned by the NEE partition",
        );
        assert_eq!(
            surface_hit_count, 1.0,
            "one non-miss Shade invocation must count one surface hit"
        );
        assert!(
            nee_covered_marker > 1.0,
            "a non-miss Shade invocation must be counted in the per-frame record"
        );
        let (throughput, unrepresented, unrepresented_hit_count, unrepresented_marker) =
            trace_emitter(false)
                .expect("native adapter must remain available for the unrepresented source case");
        assert_radiance(
            unrepresented,
            [throughput[0] * 2.0, throughput[1], throughput[2] * 0.5],
            "an unrepresented emissive instance must retain its BSDF-hit contribution",
        );
        assert_eq!(
            unrepresented_hit_count, 1.0,
            "an unrepresented emitter hit must count as a Shade surface hit"
        );
        assert!(
            unrepresented_marker > 1.0,
            "an NEE-covered continuation must be counted even when its emitter is unrepresented"
        );
    }

    #[test]
    fn headless_production_nee_keeps_positive_sub_epsilon_alias_pmf() {
        const MATH_EPSILON: f32 = 0.0000001;
        const FRAME_SERIAL: u32 = 1;
        const SMALL_PMF: f32 = MATH_EPSILON * 0.9;
        const CONTROL_PMF: f32 = SMALL_PMF * 2.0;
        let make_scene = |light_pmf: f32| {
            let mut direct_light = estimator_light_record([0.2, 0.7, 2.0], None);
            direct_light[7] = 1.0e-5f32.to_bits();
            estimator_scene_with_alias_table(
                estimator_scene_with_lights(
                    estimator_wall_with_surface_material([0.8, 0.4, 0.2], 1.0, 0.0, 1.5, 0.0),
                    &[direct_light],
                ),
                &[[0, 1.0f32.to_bits(), light_pmf.to_bits(), 0]],
            )
        };
        let small_scene = make_scene(SMALL_PMF);
        let Some(small_gpu) = estimator_gpu_at_frame(&small_scene, FRAME_SERIAL - 1) else {
            eprintln!("SKIPPED: sub-epsilon PMF test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [0.8, 0.4, 0.2, 1.0],
            pixel_index: 0,
            bounce: 1,
            ..RayQueueRecord::default()
        };
        let hit = estimator_traverse(&small_gpu, ray);
        assert_eq!(hit.instance_id, 0);
        let (_, _, record) = estimator_next_bounce_output_with_nee(&small_gpu, ray, hit);
        assert_eq!(record.frame_token, FRAME_SERIAL);
        let small_pmf_estimate =
            estimator_nee_resolve(&small_gpu, ray, hit, record, None).indirect_radiance;

        let control_scene = make_scene(CONTROL_PMF);
        write(
            &small_gpu.context.webgpu.queue,
            &small_gpu.scene,
            &bytes_u32(&control_scene),
        );
        let control_estimate =
            estimator_nee_resolve(&small_gpu, ray, hit, record, None).indirect_radiance;
        assert!(
            small_pmf_estimate
                .iter()
                .all(|value| value.is_finite() && *value > 0.0),
            "positive sub-epsilon PMF must yield finite nonzero radiance: {small_pmf_estimate:?}",
        );
        assert_radiance(
            small_pmf_estimate,
            control_estimate.map(|value| value * (CONTROL_PMF / SMALL_PMF)),
            "the selected sub-epsilon alias light must retain inverse-PMF weighting",
        );
    }

    #[test]
    fn headless_production_nee_handoff_precedes_roulette_termination() {
        let scene = estimator_scene_with_lights(
            estimator_wall_with_surface_material([0.8, 0.4, 0.2], 1.0, 0.0, 1.5, 0.0),
            &[estimator_light_record([0.2, 0.7, 2.0], None)],
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: roulette handoff test requires a native WebGPU adapter");
            return;
        };
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 408, &0u32.to_ne_bytes());
        let sample_index = (0..10_000u32)
            .find(|sample_index| {
                let seed = hash_u32(37 ^ 31 ^ *sample_index);
                let selector = ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                let roulette =
                    ((hash_u32(seed ^ 0x68bc_21eb) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                selector > 0.1 && roulette > 0.05
            })
            .expect("the deterministic sample sequence must eventually terminate by roulette");
        let ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [0.01, 0.01, 0.01, 1.0],
            pixel_index: 37,
            bounce: 1,
            sample_index,
            ..RayQueueRecord::default()
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(hit.instance_id, 0);
        let (_, header, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
        assert_eq!(
            header[1], 0,
            "Russian roulette must terminate this continuation"
        );
        assert_eq!(
            record.frame_token, 1,
            "the hit handoff must be written before roulette"
        );
        assert!(
            estimator_nee_resolve(&gpu, ray, hit, record, None)
                .indirect_radiance
                .iter()
                .any(|value| *value > 0.0),
            "a roulette-terminated hit must still receive its NEE estimate",
        );
    }

    #[test]
    fn headless_production_nee_uses_uniform_overflow_fallback() {
        let alias_capacity = inox_render::PACKED_LIGHT_ALIAS_CAPACITY;
        let mut lights = vec![estimator_light_record([100.0, 100.0, 100.0], None); alias_capacity];
        lights.push(estimator_light_record([0.2, 0.7, 2.0], None));
        let light_count = lights.len() as u32;
        let scene = estimator_scene_with_alias_overflow(
            estimator_scene_with_lights(
                estimator_wall_with_surface_material([0.8, 0.4, 0.2], 1.0, 0.0, 1.5, 0.0),
                &lights,
            ),
            alias_capacity,
        );
        let frame_serial = (1..u32::MAX)
            .find(|serial| {
                let seed = hash_u32(*serial ^ 0x6c8e_9cf5);
                hash_u32(seed) % light_count == light_count - 1
            })
            .expect("uniform fallback must be able to select a light beyond alias capacity");
        let Some(gpu) = estimator_gpu_at_frame(&scene, frame_serial - 1) else {
            eprintln!("SKIPPED: alias-overflow resolver test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [0.5, 0.5, 0.5, 1.0],
            pixel_index: 0,
            bounce: 1,
            ..RayQueueRecord::default()
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(hit.instance_id, 0);
        let (_, _, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
        assert_eq!(record.frame_token, frame_serial);
        let resolved = estimator_nee_resolve(&gpu, ray, hit, record, None);
        assert_eq!(resolved.frame_token, 0);
        assert!(
            resolved.indirect_radiance.iter().any(|value| *value > 10.0),
            "overflow must use uniform fallback across all lights, got {:?}",
            resolved.indirect_radiance,
        );
    }

    #[test]
    fn headless_production_nee_rejects_occlusion_stale_and_consumed_handoffs() {
        let light = estimator_light_record([1.0 / 3.0, 2.0 / 3.0, 0.6], None);
        let occluded_scene = estimator_scene_with_shadow_blocker(
            estimator_scene_with_lights(continuation_scene_words(), &[light]),
            0.5,
        );
        let source_scene = estimator_scene_with_shadow_blocker(
            estimator_scene_with_lights(
                continuation_scene_words(),
                &[estimator_light_record([1.0 / 3.0, 2.0 / 3.0, 0.6], Some(1))],
            ),
            0.5,
        );
        let Some(occluded_gpu) = estimator_gpu_at_frame(&occluded_scene, 0) else {
            eprintln!("SKIPPED: NEE visibility test requires a native WebGPU adapter");
            return;
        };
        let source_gpu = estimator_gpu_at_frame(&source_scene, 0)
            .expect("native adapter must remain available for selected source variant");
        let ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [0.3, 0.2, 0.1, 1.0],
            pixel_index: 0,
            bounce: 1,
            ..RayQueueRecord::default()
        };
        let wall_hit = HitRecord {
            distance: 2.0,
            visibility_id: 0x100,
            instance_id: 0,
            primitive_id: 0,
            barycentric: [0.25, 0.25],
            ray_index: 0,
            meshlet_index: 0,
        };
        let record = SecondaryNeeRecord {
            origin: [0.2, 0.7, 0.0001],
            normal_packed: axis_normal_packed_word([0.0, 0.0, 1.0]) as u32,
            path_throughput: [0.3, 0.2, 0.1],
            frame_token: 1,
        };
        assert_radiance(
            estimator_nee_resolve(&occluded_gpu, ray, wall_hit, record, None).indirect_radiance,
            [0.0; 3],
            "unrelated geometry must occlude a sampled light",
        );
        assert!(
            estimator_nee_resolve(&source_gpu, ray, wall_hit, record, None)
                .indirect_radiance
                .iter()
                .any(|value| *value > 0.0),
            "only the selected synthetic source may be ignored during visibility",
        );

        let lit_scene = estimator_scene_with_lights(
            continuation_scene_words(),
            &[estimator_light_record([0.2, 0.7, 1.0], None)],
        );
        let lit_gpu = estimator_gpu_at_frame(&lit_scene, 0)
            .expect("native adapter must remain available for token checks");
        let hit = estimator_traverse(&lit_gpu, ray);
        let single_dispatch =
            estimator_nee_resolve_with_dispatch_count(&lit_gpu, ray, hit, record, None, 1);
        let repeated_dispatch = estimator_nee_resolve(&lit_gpu, ray, hit, record, None);
        assert_radiance(
            repeated_dispatch.indirect_radiance,
            single_dispatch.indirect_radiance,
            "a consumed current-frame handoff must not contribute on a later dispatch",
        );
        assert_eq!(repeated_dispatch.frame_token, 0);
        let stale = estimator_nee_resolve(
            &lit_gpu,
            ray,
            hit,
            SecondaryNeeRecord {
                frame_token: 2,
                ..record
            },
            None,
        );
        assert_radiance(
            stale.indirect_radiance,
            [0.0; 3],
            "stale tokens must be rejected",
        );
        assert_eq!(stale.frame_token, 2, "stale handoffs are not consumed");
    }

    #[test]
    fn headless_production_nee_occludes_back_face_shadow_blockers() {
        let mut scene = estimator_scene_with_shadow_blocker(
            estimator_scene_with_lights(
                continuation_scene_words(),
                &[estimator_light_record([1.0 / 3.0, 2.0 / 3.0, 0.6], None)],
            ),
            0.5,
        );
        let indices_offset = scene[4] as usize;
        scene[indices_offset + 3..indices_offset + 6].copy_from_slice(&[0, 1, 2]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: back-face NEE occlusion test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [0.3, 0.2, 0.1, 1.0],
            pixel_index: 0,
            bounce: 1,
            ..RayQueueRecord::default()
        };
        let hit = HitRecord {
            distance: 2.0,
            visibility_id: 0x100,
            instance_id: 0,
            primitive_id: 0,
            barycentric: [0.25, 0.25],
            ray_index: 0,
            meshlet_index: 0,
        };
        let handoff = SecondaryNeeRecord {
            origin: [0.2, 0.7, 0.0001],
            normal_packed: axis_normal_packed_word([0.0, 0.0, 1.0]) as u32,
            path_throughput: [0.3, 0.2, 0.1],
            frame_token: 1,
        };
        assert_radiance(
            estimator_nee_resolve(&gpu, ray, hit, handoff, None).indirect_radiance,
            [0.0; 3],
            "a back-facing opaque triangle must still block secondary NEE",
        );
    }

    #[test]
    fn headless_primary_visibility_occludes_back_face_blockers() {
        let mut scene = estimator_scene_with_shadow_blocker(
            estimator_scene_with_lights(
                continuation_scene_words(),
                &[estimator_light_record([1.0 / 3.0, 2.0 / 3.0, 0.6], None)],
            ),
            0.5,
        );
        let indices_offset = scene[4] as usize;
        scene[indices_offset + 3..indices_offset + 6].copy_from_slice(&[0, 1, 2]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: two-sided visibility test requires a native WebGPU adapter");
            return;
        };
        let reservoir = [
            0,
            1,
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1,
            1,
            1.0f32.to_bits(),
        ];
        assert_radiance(
            estimator_visibility_with_reservoir(&gpu, reservoir, [1.0, 0.75, 0.5]),
            [0.0; 3],
            "a back-facing opaque triangle must still block primary direct lighting",
        );
    }

    #[test]
    fn headless_primary_visibility_clears_uncovered_pixel() {
        let scene = estimator_scene_with_lights(
            continuation_scene_words(),
            &[estimator_light_record([0.2, 0.7, 1.0], None)],
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: empty G-buffer visibility test requires a native WebGPU adapter");
            return;
        };
        let world = [0.2, 0.7, 0.0, axis_normal_packed_word([0.0, 0.0, 1.0])];
        let output = estimator_primary_visibility(&gpu, world, [0.0, 0.0, 1.0, 0.0]);
        assert_radiance(
            output.direct_radiance,
            [0.0; 3],
            "an uncovered pixel must clear stale direct radiance",
        );
        assert_eq!(
            output.ao_words,
            [1.0f32.to_bits(), 1.0f32.to_bits(), 1, 0],
            "an uncovered pixel must reset AO to its neutral state",
        );
    }

    #[test]
    fn headless_secondary_nee_record_contains_expected_diffuse_estimate() {
        let mut scene = estimator_scene_with_material(
            continuation_scene_words(),
            0,
            [0.8, 0.4, 0.2],
            [0.0; 3],
            0.0,
        );
        let bvh_offset = scene[4 + 7 * 4] as usize;
        let second_surface = bvh_offset + 2 * 8;
        scene[second_surface] = 10.0f32.to_bits();
        scene[second_surface + 4] = 11.0f32.to_bits();
        scene =
            estimator_scene_with_lights(scene, &[estimator_light_record([0.2, 0.7, 1.0], None)]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 0) else {
            eprintln!("SKIPPED: secondary NEE test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            origin_and_t_min: [0.2, 0.7, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 100.0],
            throughput: [0.5, 0.25, 0.75, 1.0],
            pixel_index: 0,
            bounce: 1,
            sample_index: 17,
            ..RayQueueRecord::default()
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the controlled indirect receiver must be hit"
        );
        let (next_ray, header, record) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
        assert_eq!(header[1], 1, "the BSDF continuation must remain queued");
        assert_eq!(next_ray.bounce, 2);
        assert_eq!(
            next_ray.flags & RAY_FLAG_SECONDARY_NEE_ESTIMATED,
            RAY_FLAG_SECONDARY_NEE_ESTIMATED,
            "the covered diffuse continuation must carry the secondary NEE flag"
        );
        assert_eq!(
            record.normal_packed,
            axis_normal_packed_word([0.0, 0.0, 1.0]) as u32,
            "the handoff must preserve the diffuse hit normal"
        );
        assert_eq!(
            record.frame_token, 1,
            "frame zero must use a nonzero validity token"
        );
        assert_radiance(
            record.path_throughput,
            [0.5, 0.25, 0.75],
            "the handoff must preserve path throughput without baking in a BSDF lobe",
        );
    }

    #[test]
    fn headless_production_composite_does_not_attenuate_direct_light_with_ao() {
        let Some(gpu) = estimator_gpu_at_frame(&continuation_scene_words(), 0) else {
            eprintln!("SKIPPED: composite estimator test requires a native WebGPU adapter");
            return;
        };
        let device = &gpu.context.webgpu.device;
        let queue = &gpu.context.webgpu.queue;
        let final_accumulator = storage(device, 32, "estimator AO composite output", false);
        let direct = storage(device, 32, "estimator AO composite direct", false);
        let mut direct_bytes = bytes_f32(&[1.0, 2.0, 3.0, 1.0, 0.0, 0.0]);
        direct_bytes.extend(bytes_u32(&[0, 0]));
        write(queue, &direct, &direct_bytes);
        let indirect = storage(device, 32, "estimator AO composite indirect", false);
        let mut indirect_bytes = bytes_f32(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        indirect_bytes.extend(bytes_u32(&[1, 1]));
        write(queue, &indirect, &indirect_bytes);

        let composite = pipeline(device, "compute_wavefront_composite.wgsl");
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("estimator direct-light AO composition"),
            layout: &composite.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.constant.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: final_accumulator.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: direct.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: indirect.as_entire_binding(),
                },
            ],
        });
        dispatch(device, queue, &composite, &[&group], 1, 1, 1);
        let output = read(device, queue, &final_accumulator);
        assert_radiance(
            std::array::from_fn(|channel| f32_at(&output, channel)),
            [1.0, 2.0, 3.0],
            "the directly visible NEE estimate already includes shadow visibility; AO must not attenuate it again",
        );
    }

    #[test]
    fn headless_direct_candidates_clear_uncovered_gbuffer_pixel() {
        let scene = estimator_scene_with_material(
            continuation_scene_words(),
            0,
            [0.9, 0.1, 0.1],
            [1.0, 0.5, 0.25],
            2.0,
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: empty G-buffer direct test requires a native WebGPU adapter");
            return;
        };

        let output = estimator_direct(&gpu, [0.0, 0.0, 1.0, 0.0]);
        assert_radiance(
            output.radiance,
            [0.0; 3],
            "an uncovered pixel must clear stale direct radiance and ignore material-zero emission",
        );
        assert_eq!(
            output.reservoir_words, [0; 8],
            "an uncovered pixel must reset its reservoir"
        );
        assert_eq!(
            output.ao_words,
            [1.0f32.to_bits(), 1.0f32.to_bits(), 1, 0],
            "an uncovered pixel must reset AO to its neutral state",
        );
    }

    #[test]
    fn headless_primary_visible_emission_is_owned_by_direct_without_light_table() {
        let emission = [2.0, 1.0, 0.5];
        let scene = estimator_scene_with_material(
            continuation_scene_words(),
            0,
            [0.9, 0.1, 0.1],
            [1.0, 0.5, 0.25],
            2.0,
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };
        let direct = estimator_direct(&gpu, [0.0, 1.0, 1.0, 0.0]);
        assert_radiance(
            direct.radiance,
            emission,
            "direct candidates must own G-buffer emission",
        );
    }

    #[test]
    fn headless_primary_coverage_is_cleared_before_bounce_two() {
        let emitter = [4.0, 2.0, 1.0];
        let mut scene = estimator_scene_with_material(
            estimator_scene_with_material(
                continuation_scene_words(),
                0,
                [0.9, 0.1, 0.1],
                [0.0; 3],
                0.0,
            ),
            1,
            [0.4, 0.2, 0.1],
            emitter,
            0.5,
        );
        scene =
            estimator_scene_with_emitter_target_from(scene, [0.25, 0.25, 0.0001], [0.0, 0.0, 1.0]);
        scene = estimator_scene_with_lights(
            scene,
            &[
                estimator_light_record([100.0, 100.0, 100.0], None),
                estimator_light_record([0.25, 0.25, 3.0], None),
            ],
        );
        let frame_index = estimator_primary_diffuse_frame(0, 0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, frame_index) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };

        let primary_ray = estimator_production_primary_ray(
            &gpu,
            [0.25, 0.25, 0.01, axis_normal_packed_word([0.0, 0.0, -1.0])],
        );
        assert_eq!(primary_ray.bounce, 1);
        let wall_hit = estimator_traverse(&gpu, primary_ray);
        assert_eq!(wall_hit.instance_id, 0, "the first hit must be the wall");
        let bounce_two = estimator_next_bounce(&gpu, primary_ray, wall_hit);
        assert_eq!(bounce_two.bounce, 2);
        assert_eq!(
            bounce_two.flags & RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            0,
            "NextBounce must clear primary direct coverage on its outgoing bounce-2 ray"
        );

        let targeted_scene = estimator_scene_with_emitter_target_from(
            scene,
            [
                bounce_two.origin_and_t_min[0],
                bounce_two.origin_and_t_min[1],
                bounce_two.origin_and_t_min[2],
            ],
            [
                bounce_two.direction_and_t_max[0],
                bounce_two.direction_and_t_max[1],
                bounce_two.direction_and_t_max[2],
            ],
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&targeted_scene),
        );
        let emitter_hit = estimator_traverse(&gpu, bounce_two);
        assert_eq!(emitter_hit.instance_id, 1, "bounce 2 must hit the emitter");
        let indirect = estimator_shade(&gpu, bounce_two, emitter_hit);
        let expected = [
            bounce_two.throughput[0] * emitter[0] * 0.5,
            bounce_two.throughput[1] * emitter[1] * 0.5,
            bounce_two.throughput[2] * emitter[2] * 0.5,
        ];
        assert_radiance(
            indirect,
            expected,
            "a later matching emitter remains an indirect contribution",
        );
    }

    #[test]
    fn headless_production_primary_represented_emitter_is_suppressed() {
        let emitter = [4.0, 2.0, 1.0];
        let mut scene = estimator_scene_with_material(
            continuation_scene_words(),
            1,
            [0.4, 0.2, 0.1],
            emitter,
            0.5,
        );
        scene =
            estimator_scene_with_emitter_target_from(scene, [0.25, 0.25, 0.0001], [0.0, 0.0, 1.0]);
        scene = estimator_scene_with_lights(
            scene,
            &[
                estimator_light_record([100.0, 100.0, 100.0], None),
                estimator_light_record([0.25, 0.25, 3.0], Some(1)),
            ],
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };
        let primary_ray = estimator_production_primary_ray(
            &gpu,
            [0.25, 0.25, 0.0, axis_normal_packed_word([0.0, 0.0, 1.0])],
        );
        let targeted_scene = estimator_scene_with_emitter_target_from(
            scene,
            [
                primary_ray.origin_and_t_min[0],
                primary_ray.origin_and_t_min[1],
                primary_ray.origin_and_t_min[2],
            ],
            [
                primary_ray.direction_and_t_max[0],
                primary_ray.direction_and_t_max[1],
                primary_ray.direction_and_t_max[2],
            ],
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&targeted_scene),
        );
        let emitter_hit = estimator_traverse(&gpu, primary_ray);
        assert_eq!(emitter_hit.instance_id, 1, "bounce 1 must hit the emitter");
        assert_radiance(
            estimator_shade(&gpu, primary_ray, emitter_hit),
            [0.0; 3],
            "a matching synthetic light owns represented first-hit emission",
        );
        assert_eq!(primary_ray.bounce, 1);
        assert_eq!(
            primary_ray.flags & RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            "production PrimaryPass must set direct coverage on its continuation ray"
        );
    }

    #[test]
    fn headless_emissive_instance_without_direct_representative_is_not_suppressed() {
        let emitter = [4.0, 2.0, 1.0];
        let mut scene = estimator_scene_with_material(
            estimator_scene_with_material(
                continuation_scene_words(),
                0,
                [0.9, 0.1, 0.1],
                [0.0; 3],
                0.0,
            ),
            1,
            [0.4, 0.2, 0.1],
            emitter,
            0.5,
        );
        scene =
            estimator_scene_with_emitter_target_from(scene, [0.25, 0.25, 0.0001], [0.0, 0.0, 1.0]);
        scene = estimator_scene_with_lights(
            scene,
            &[estimator_light_record([100.0, 100.0, 100.0], None)],
        );
        let Some(gpu) = estimator_gpu(&scene) else {
            eprintln!("SKIPPED: estimator test requires a native WebGPU adapter");
            return;
        };
        let primary_ray = estimator_production_primary_ray(
            &gpu,
            [0.25, 0.25, 0.0, axis_normal_packed_word([0.0, 0.0, 1.0])],
        );
        assert_eq!(primary_ray.bounce, 1);
        let targeted_scene = estimator_scene_with_emitter_target_from(
            scene,
            [
                primary_ray.origin_and_t_min[0],
                primary_ray.origin_and_t_min[1],
                primary_ray.origin_and_t_min[2],
            ],
            [
                primary_ray.direction_and_t_max[0],
                primary_ray.direction_and_t_max[1],
                primary_ray.direction_and_t_max[2],
            ],
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&targeted_scene),
        );
        let emitter_hit = estimator_traverse(&gpu, primary_ray);
        assert_eq!(emitter_hit.instance_id, 1, "bounce 1 must hit the emitter");
        let indirect = estimator_shade(&gpu, primary_ray, emitter_hit);
        assert_radiance(
            indirect,
            [
                primary_ray.throughput[0] * emitter[0] * 0.5,
                primary_ray.throughput[1] * emitter[1] * 0.5,
                primary_ray.throughput[2] * emitter[2] * 0.5,
            ],
            "an unrepresented first-hit emitter must remain throughput-weighted indirect radiance",
        );
        assert_eq!(
            primary_ray.flags & RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
            "the tested ray must carry production primary direct coverage"
        );
    }

    #[test]
    fn headless_production_primary_rejects_empty_gbuffer_surface() {
        let Some(gpu) = estimator_gpu(&continuation_scene_words()) else {
            eprintln!("SKIPPED: empty G-buffer primary test requires a native WebGPU adapter");
            return;
        };

        let (_, empty_header, empty_history, empty_indirect) =
            estimator_production_primary_output_with_header_state(
                &gpu,
                [0.0; 4],
                [0.0, 0.0, 1.0, 0.0],
                [1, 0, 1, 0, 0, 0],
                None,
            );
        assert_eq!(
            empty_header[1], 0,
            "an uncovered G-buffer pixel must emit no primary ray"
        );
        assert_eq!(
            empty_header[3], 0,
            "an uncovered G-buffer pixel must not overflow the queue"
        );
        assert_eq!(
            empty_header[4], 0,
            "an uncovered G-buffer pixel must not drop records"
        );
        assert_eq!(
            f32_at(&empty_indirect, 3),
            0.0,
            "an uncovered G-buffer pixel must not mark the indirect record as sampled"
        );
        let accumulated_history =
            estimator_temporal_history_after_primary(&gpu, &empty_indirect, &empty_history);
        assert_eq!(
            u32_at(&accumulated_history, 6),
            0,
            "an uncovered G-buffer pixel must not advance temporal history"
        );

        let (_, surface_header) = estimator_production_primary_output_with_material_record(
            &gpu,
            [0.25, 0.25, 0.25, axis_normal_packed_word([0.0, 0.0, 1.0])],
            [0.0, 1.0, 1.0, 0.0],
        );
        assert_eq!(
            surface_header[1], 1,
            "a covered G-buffer surface must still emit one primary ray"
        );
    }

    #[test]
    fn headless_primary_cosine_samples_all_axis_normals_with_finite_unit_rays() {
        let frame_index = 1;
        let sample_count = 0;
        let pixel_index = 0u32;
        let seed = hash_u32(pixel_index ^ frame_index ^ (sample_count * 31));
        let selector = estimator_primary_random01(seed);
        let eta = (1.001f32 - 1.0) / (1.001 + 1.0);
        assert!(
            selector > eta * eta,
            "PrimaryPass selector must choose diffuse"
        );
        let Some(gpu) = estimator_gpu_at_frame(&continuation_scene_words(), frame_index) else {
            eprintln!("SKIPPED: axis-normal primary test requires a native WebGPU adapter");
            return;
        };
        for normal in [
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
        ] {
            let position = [0.25, 0.25, 0.25];
            let camera_position = std::array::from_fn(|axis| position[axis] + normal[axis] * 2.0);
            let (ray, header, _, _) = estimator_production_primary_output_with_header_state(
                &gpu,
                [
                    position[0],
                    position[1],
                    position[2],
                    axis_normal_packed_word(normal),
                ],
                [0.0, 1.0, 1.0, 0.0],
                [1, 0, 1, 0, 0, 0],
                Some(camera_position),
            );
            assert_eq!(header[1], 1, "normal={normal:?}: one primary ray expected");
            assert_eq!(header[2], 1, "normal={normal:?}: queue capacity");
            assert_eq!(header[3], 0, "normal={normal:?}: no queue overflow");
            assert_eq!(header[4], 0, "normal={normal:?}: no dropped records");
            let direction = &ray.direction_and_t_max[..3];
            assert!(
                direction.iter().all(|component| component.is_finite()),
                "normal={normal:?}: primary direction must be finite, got {direction:?}"
            );
            let length = direction
                .iter()
                .map(|component| component * component)
                .sum::<f32>()
                .sqrt();
            assert!(
                (length - 1.0).abs() < 1.0e-4,
                "normal={normal:?}: primary direction must be unit length, got {length}"
            );
            let cosine = direction
                .iter()
                .zip(normal)
                .map(|(a, b)| a * b)
                .sum::<f32>();
            assert!(cosine > 0.0,
                "normal={normal:?}: primary direction must stay in its hemisphere, got {direction:?}");
            assert_eq!(ray.pixel_index, 0, "primary pixel identity");
            assert_eq!(ray.bounce, 1, "primary path depth");
            assert_eq!(ray.sample_index, 0, "first per-pixel sample index");
            assert_eq!(
                ray.flags, RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
                "primary direct coverage flag must be preserved"
            );
        }
    }

    #[test]
    fn headless_production_eight_instance_tlas_traces_both_cornell_color_walls() {
        let scene = estimator_eight_instance_color_wall_scene_words();
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: eight-instance TLAS test requires a native WebGPU adapter");
            return;
        };
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 352, &8u32.to_ne_bytes());

        for (instance_id, meshlet_index, origin, direction, color_channel) in [
            (4, 7, [0.701, 0.25, 0.25], [1.0, 0.0, 0.0], 1usize),
            (7, 0, [-0.711, 0.8, -0.55], [-1.0, 0.0, 0.0], 0usize),
        ] {
            let ray = RayQueueRecord {
                origin_and_t_min: [origin[0], origin[1], origin[2], 0.001],
                direction_and_t_max: [direction[0], direction[1], direction[2], 100.0],
                throughput: [0.725, 0.710, 0.680, 1.0],
                pixel_index: 0,
                bounce: 1,
                flags: 0,
                sample_index: 0,
            };
            let hit = estimator_traverse(&gpu, ray);
            assert_ne!(
                hit.visibility_id, 0,
                "eight-leaf TLAS missed target instance {instance_id}: ray={ray:?}, hit={hit:?}"
            );
            assert_eq!(
                hit.instance_id, instance_id,
                "TLAS selected the wrong Cornell wall: ray={ray:?}, hit={hit:?}"
            );
            assert_eq!(
                hit.meshlet_index, meshlet_index,
                "BLAS selected the wrong wall meshlet: ray={ray:?}, hit={hit:?}"
            );

            let sample_index = (0..1024)
                .find(|sample_index| {
                    estimator_primary_random01(hash_u32(
                        ray.pixel_index ^ 1 ^ (ray.bounce * 31) ^ *sample_index,
                    )) > 0.1
                })
                .expect("a diffuse continuation sample must be available");
            let (next_ray, header) = estimator_next_bounce_output(
                &gpu,
                RayQueueRecord {
                    sample_index,
                    ..ray
                },
                hit,
            );
            assert_eq!(header[1], 1, "wall hit must enqueue its bounce");
            assert_eq!(header[3], 0, "wall bounce must not overflow the queue");
            assert_eq!(header[4], 0, "wall bounce must not drop the path");
            let opposite_channel = 1 - color_channel;
            assert!(
                next_ray.throughput[color_channel] > next_ray.throughput[opposite_channel] * 4.0,
                "wall material must tint the continuation: instance={instance_id}, ray={next_ray:?}"
            );
        }
    }

    #[test]
    fn headless_production_loaded_cornell_wall_probes_reach_mapped_materials() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/cornell_loaded_scene.bin");
        let snapshot = std::fs::read(&fixture)
            .unwrap_or_else(|error| panic!("read packed Cornell scene {fixture:?}: {error}"));
        assert!(snapshot.len() >= 8 && snapshot.len() % 4 == 0);
        let tlas_start = u32::from_le_bytes(snapshot[..4].try_into().unwrap());
        let scene = snapshot[4..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect::<Vec<_>>();
        assert_eq!(scene[2] as usize, scene.len(), "packed scene word count");

        let table = |kind: usize| {
            let header = 4 + kind * 4;
            (
                scene[header] as usize,
                scene[header + 1] as usize,
                scene[header + 2] as usize,
            )
        };
        let (material_offset, material_words, material_stride) = table(8);
        assert_eq!(material_stride, 48);
        let find_material = |dominant: usize, others: [usize; 2]| {
            let matches = (0..material_words / material_stride)
                .filter(|material_id| {
                    let base = material_offset + material_id * material_stride + 20;
                    let color = [0, 1, 2].map(|channel| f32::from_bits(scene[base + channel]));
                    color[dominant] > color[others[0]] * 2.0
                        && color[dominant] > color[others[1]] * 2.0
                })
                .collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "unique Cornell wall material");
            matches[0] as u32
        };
        let green_material = find_material(1, [0, 2]);
        let red_material = find_material(0, [1, 2]);
        let (instance_offset, instance_words, instance_stride) = table(3);
        let (transform_offset, transform_words, transform_stride) = table(4);
        let (mesh_offset, mesh_words, mesh_stride) = table(5);
        let (meshlet_offset, meshlet_words, meshlet_stride) = table(6);
        assert_eq!(instance_stride, 4);
        assert_eq!(transform_stride, 16);
        assert_eq!(mesh_stride, 16);
        assert_eq!(meshlet_stride, 20);
        assert_eq!(
            instance_words / instance_stride,
            8,
            "loaded Cornell fixture must contain exactly eight instances"
        );
        let instance_for_material = |material_id: u32| {
            let matches = (0..instance_words / instance_stride)
                .filter_map(|instance_id| {
                    let base = instance_offset + instance_id * instance_stride;
                    let transform_id = scene[base] as usize;
                    let mesh_id = scene[base + 1] as usize;
                    if transform_id >= transform_words / transform_stride
                        || mesh_id >= mesh_words / mesh_stride
                    {
                        return None;
                    }
                    let mesh = mesh_offset + mesh_id * mesh_stride;
                    (scene[mesh + 3] == material_id).then_some((
                        instance_id as u32,
                        transform_id,
                        mesh_id,
                    ))
                })
                .collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "unique mapped Cornell wall instance");
            matches[0]
        };

        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!(
                "SKIPPED: loaded-scene Cornell traversal test requires a native WebGPU adapter"
            );
            return;
        };
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 352, &tlas_start.to_ne_bytes());

        for (material_id, expected_color_channel) in [(green_material, 1usize), (red_material, 0)] {
            let (instance_id, transform_id, mesh_id) = instance_for_material(material_id);
            let transform = transform_offset + transform_id * transform_stride;
            let minimum_x = f32::from_bits(scene[transform + 8]);
            let maximum_x = f32::from_bits(scene[transform + 12]);
            let wall_x = if minimum_x > 0.0 {
                minimum_x
            } else {
                maximum_x
            };
            let direction_x = wall_x.signum();
            let ray = RayQueueRecord {
                origin_and_t_min: [wall_x - direction_x * 0.2998, 0.3, 0.3, 0.001],
                direction_and_t_max: [direction_x, 0.0, 0.0, 100.0],
                throughput: [1.0, 1.0, 1.0, 1.0],
                pixel_index: 0,
                bounce: 1,
                flags: 0,
                sample_index: 0,
            };
            let hit = estimator_traverse(&gpu, ray);
            assert_ne!(
                hit.visibility_id, 0,
                "loaded TLAS/BLAS missed material {material_id} at x={wall_x}: {hit:?}"
            );
            assert_eq!(
                hit.instance_id, instance_id,
                "loaded TLAS chose the wrong instance for material {material_id}: {hit:?}"
            );
            let meshlet_index = hit.meshlet_index as usize;
            let meshlet_first = scene[mesh_offset + mesh_id * mesh_stride + 4] as usize;
            assert!(meshlet_index >= meshlet_first);
            let hit_meshlet = meshlet_offset + meshlet_index * meshlet_stride;
            assert!(hit_meshlet + meshlet_stride <= meshlet_offset + meshlet_words);
            assert_eq!(
                scene[hit_meshlet], mesh_id as u32,
                "loaded BLAS hit meshlet must belong to the mapped material mesh"
            );
            assert_eq!(
                scene[mesh_offset + mesh_id * mesh_stride + 3],
                material_id,
                "loaded hit mesh must retain its mapped material"
            );
            let triangle_index_count = scene[hit_meshlet + 2] as usize;
            assert!(triangle_index_count >= 3 && triangle_index_count.is_multiple_of(3));
            assert!(
                (hit.primitive_id as usize) < triangle_index_count / 3,
                "loaded hit primitive must be valid in its meshlet: {hit:?}"
            );
            assert_eq!(
                hit.visibility_id & 0xff,
                hit.primitive_id,
                "loaded visibility identity must encode the exact primitive"
            );
            assert_eq!(
                hit.visibility_id >> 8,
                instance_id + 1,
                "loaded visibility identity must encode the exact instance"
            );

            let sample_index = (0..1024u32)
                .find(|sample_index| {
                    let seed = hash_u32(ray.pixel_index ^ 1 ^ (ray.bounce * 31) ^ *sample_index);
                    estimator_primary_random01(seed) > 0.05
                })
                .expect("wall material must admit a diffuse continuation");
            let (next_ray, header) = estimator_next_bounce_output(
                &gpu,
                RayQueueRecord {
                    sample_index,
                    ..ray
                },
                hit,
            );
            assert_eq!(header[1], 1, "loaded wall hit must continue");
            let material_base = material_offset + material_id as usize * material_stride + 20;
            let base_color =
                [0, 1, 2].map(|channel| f32::from_bits(scene[material_base + channel]));
            let opposite = if expected_color_channel == 0 { 1 } else { 0 };
            assert!(
                next_ray.throughput[expected_color_channel]
                    > next_ray.throughput[opposite] * 2.5,
                "loaded wall material must tint its continuation: material={material_id}, base={base_color:?}, ray={next_ray:?}"
            );
        }
    }

    #[test]
    fn headless_loaded_cornell_primary_rays_reach_wall_bounces_and_film() {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/cornell_loaded_scene.bin");
        let snapshot = std::fs::read(&fixture)
            .unwrap_or_else(|error| panic!("read packed Cornell scene {fixture:?}: {error}"));
        let tlas_start = u32::from_le_bytes(snapshot[..4].try_into().unwrap());
        let scene = snapshot[4..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect::<Vec<_>>();
        assert_eq!(scene[2] as usize, scene.len(), "packed scene word count");
        let table = |kind: usize| {
            let header = 4 + kind * 4;
            (
                scene[header] as usize,
                scene[header + 1] as usize,
                scene[header + 2] as usize,
            )
        };
        let (material_offset, material_words, material_stride) = table(8);
        let (instance_offset, instance_words, instance_stride) = table(3);
        assert_eq!(
            instance_words / instance_stride,
            8,
            "loaded Cornell fixture must contain exactly eight instances"
        );
        let (transform_offset, transform_words, transform_stride) = table(4);
        let (mesh_offset, mesh_words, mesh_stride) = table(5);
        let find_material = |dominant: usize, others: [usize; 2]| {
            let matches = (0..material_words / material_stride)
                .filter(|material_id| {
                    let base = material_offset + material_id * material_stride + 20;
                    let color = [0, 1, 2].map(|channel| f32::from_bits(scene[base + channel]));
                    color[dominant] > color[others[0]] * 2.0
                        && color[dominant] > color[others[1]] * 2.0
                })
                .collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "unique Cornell wall material");
            matches[0] as u32
        };
        let green_material = find_material(1, [0, 2]);
        let red_material = find_material(0, [1, 2]);
        let material_for_box_depth = |depth: f32| {
            let matches = (0..instance_words / instance_stride)
                .filter_map(|instance_id| {
                    let instance = instance_offset + instance_id * instance_stride;
                    let transform_id = scene[instance] as usize;
                    let mesh_id = scene[instance + 1] as usize;
                    if transform_id >= transform_words / transform_stride
                        || mesh_id >= mesh_words / mesh_stride
                    {
                        return None;
                    }
                    let transform = transform_offset + transform_id * transform_stride;
                    let extent_z = f32::from_bits(scene[transform + 14])
                        - f32::from_bits(scene[transform + 10]);
                    ((extent_z - depth).abs() < 0.02)
                        .then(|| scene[mesh_offset + mesh_id * mesh_stride + 3])
                })
                .collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "unique Cornell box depth {depth}");
            matches[0]
        };
        let instance_for_material = |material_id: u32| {
            (0..instance_words / instance_stride)
                .find_map(|instance_id| {
                    let instance = instance_offset + instance_id * instance_stride;
                    let mesh_id = scene[instance + 1] as usize;
                    (scene[mesh_offset + mesh_id * mesh_stride + 3] == material_id)
                        .then_some(instance_id as u32)
                })
                .expect("wall material must map to an instance")
        };

        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: loaded Cornell film regression requires a native WebGPU adapter");
            return;
        };
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 352, &tlas_start.to_ne_bytes());

        let mut film_history_by_material =
            std::collections::BTreeMap::<u32, Vec<(f32, Vec<u8>)>>::new();
        for (source_depth, position, normal_word, wall_material, dominant_channel) in [
            (
                0.6f32,
                [0.421_511_74, 0.467_346_64, 0.716_439_7],
                0x0005_b395u32,
                green_material,
                1usize,
            ),
            (
                1.2f32,
                [-0.489_050_7, 0.936_238_4, 0.077_081_04],
                0x0005_33a9u32,
                red_material,
                0usize,
            ),
        ] {
            let source_material = material_for_box_depth(source_depth);
            let wall_instance = instance_for_material(wall_material);
            let color_base = material_offset + wall_material as usize * material_stride + 20;
            let wall_color = [0, 1, 2].map(|channel| f32::from_bits(scene[color_base + channel]));
            let rays = estimator_production_primary_rays_for_surface(
                &gpu,
                [
                    position[0],
                    position[1],
                    position[2],
                    f32::from_bits(normal_word),
                ],
                source_material,
                [position[0], position[1], position[2] + 2.0],
                4096,
            );
            assert!(
                rays.1[1] >= 4096 * 9 / 10,
                "most valid box samples must emit Primary rays"
            );
            let (hits, hit_header) = estimator_traverse_rays(&gpu, &rays.0);
            assert_eq!(
                hit_header[1],
                rays.0.len() as u32,
                "Traversal must return every hit record"
            );
            let wall_hits = hits
                .iter()
                .filter(|hit| hit.visibility_id != 0 && hit.instance_id == wall_instance)
                .count();
            assert!(
                wall_hits > 0,
                "no Primary rays from box material {source_material} reached adjacent wall material {wall_material}; rays={}, first rays={:?}",
                rays.0.len(),
                &rays.0[..4.min(rays.0.len())],
            );

            let mut film_history = vec![0u8; 32];
            let mut film_sample_count = 0;
            for hit in hits
                .iter()
                .filter(|hit| hit.visibility_id != 0 && hit.instance_id == wall_instance)
            {
                let ray = rays.0[hit.ray_index as usize];
                let handoff_hit = HitRecord {
                    ray_index: 0,
                    ..*hit
                };
                let (next_ray, next_header, nee_record) =
                    estimator_next_bounce_output_with_nee(&gpu, ray, handoff_hit);
                if next_header[1] != 1 {
                    continue;
                }
                let opposite = 1 - dominant_channel;
                if next_ray.throughput[dominant_channel] <= next_ray.throughput[opposite] * 2.5 {
                    continue;
                }
                let resolved = estimator_nee_resolve(&gpu, ray, handoff_hit, nee_record, None);
                if resolved.indirect_radiance[dominant_channel]
                    <= resolved.indirect_radiance[opposite] * 2.5
                    || resolved.indirect_radiance[dominant_channel] <= 0.0
                {
                    continue;
                }
                let record_offset = ray.pixel_index as usize * 32;
                film_history = estimator_temporal_history_after_primary(
                    &gpu,
                    &resolved.indirect_record[record_offset..record_offset + 32],
                    &film_history,
                );
                film_sample_count += 1;
                assert_eq!(
                    u32_at(&film_history, 6),
                    film_sample_count,
                    "Temporal history must retain completed samples for receiver material {source_material}"
                );
                if film_sample_count == 3 {
                    break;
                }
            }
            assert_eq!(
                film_sample_count,
                3,
                "Primary→wall NEE color must reach multi-sample history: source_material={source_material}, wall_material={wall_material}, wall_color={wall_color:?}, wall_hits={wall_hits}"
            );
            film_history_by_material
                .entry(source_material)
                .or_default()
                .push((source_depth, film_history));
        }

        for (source_depth, dominant_channel) in [(0.6f32, 1usize), (1.2f32, 0usize)] {
            let source_material = material_for_box_depth(source_depth);
            let history = film_history_by_material
                .get(&source_material)
                .and_then(|histories| {
                    histories
                        .iter()
                        .find(|(depth, _)| *depth == source_depth)
                        .map(|(_, history)| history)
                })
                .unwrap_or_else(|| {
                    panic!("receiver material {source_material} has no completed film history")
                });
            let history_count = u32_at(history, 6);
            let radiance: [f32; 3] = std::array::from_fn(|channel| f32_at(history, channel));
            let opposite = 1 - dominant_channel;
            assert!(
                history_count >= 3,
                "receiver material {source_material} must retain multi-sample history, count={history_count}"
            );
            assert!(
                radiance[dominant_channel] > radiance[opposite] * 2.5,
                "material-keyed receiver film must preserve its wall color: source_material={source_material}, history_count={history_count}, radiance={radiance:?}"
            );
        }
    }

    #[test]
    fn headless_production_primary_top_paths_reach_adjacent_cornell_walls() {
        fn primary_diffuse_direction(
            frame_index: u32,
            position: [f32; 3],
            camera: [f32; 3],
        ) -> Option<[f32; 3]> {
            let seed = hash_u32(frame_index);
            let selector = estimator_primary_random01(seed);
            let view = [
                camera[0] - position[0],
                camera[1] - position[1],
                camera[2] - position[2],
            ];
            let view_length = view.iter().map(|value| value * value).sum::<f32>().sqrt();
            let cosine = (view[1] / view_length).clamp(0.0, 1.0);
            let eta = (1.001f32 - 1.0) / (1.001f32 + 1.0);
            let f0 = eta * eta;
            let fresnel = f0 + (1.0 - f0) * (1.0 - cosine).powi(5);
            if selector <= fresnel {
                return None;
            }

            let sample_x = estimator_primary_random01(seed ^ 0xa511e9b3);
            let sample_y = estimator_primary_random01(seed ^ 0x9e3779b9);
            let radius = sample_y.sqrt();
            let local_x = radius * (2.0 * std::f32::consts::PI * sample_x).cos();
            let local_y = radius * (2.0 * std::f32::consts::PI * sample_x).sin();
            let local_z = (1.0 - sample_y).sqrt();
            Some([local_y, local_z, local_x])
        }

        let scene = estimator_eight_instance_color_wall_scene_words();
        let camera = [0.056594297, 1.48, 6.08];
        let receiver_paths = [
            (6u32, [0.3, 0.6, 0.3], 1.0f32, 4u32, 1usize),
            (5u32, [-0.35, 1.2, -0.55], -1.0f32, 7u32, 0usize),
        ];

        for (source_material, position, wall_x, wall_instance, color_channel) in receiver_paths {
            let frame_index = (0..8192u32)
                .find(|frame| {
                    let Some(direction) = primary_diffuse_direction(*frame, position, camera)
                    else {
                        return false;
                    };
                    let source_origin = [position[0], position[1] + 0.001, position[2]];
                    let distance = (wall_x - source_origin[0]) / direction[0];
                    if distance <= 0.0 || direction[0] * wall_x <= 0.0 {
                        return false;
                    }
                    let hit_y = source_origin[1] + direction[1] * distance;
                    let hit_z = source_origin[2] + direction[2] * distance;
                    (0.0..=3.0).contains(&hit_y)
                        && (-1.5..=1.5).contains(&hit_z)
                        && hit_y + hit_z <= 1.5
                })
                .expect("a deterministic primary sample must reach the adjacent wall");
            let Some(gpu) = estimator_gpu_at_frame(&scene, frame_index) else {
                eprintln!("SKIPPED: primary-to-wall test requires a native WebGPU adapter");
                return;
            };
            gpu.context
                .webgpu
                .queue
                .write_buffer(&gpu.constant, 352, &8u32.to_ne_bytes());
            let (ray, header, _, _) = estimator_production_primary_output_with_header_state(
                &gpu,
                [
                    position[0],
                    position[1],
                    position[2],
                    axis_normal_packed_word([0.0, 1.0, 0.0]),
                ],
                [source_material as f32, 1.0, 1.0, 0.0],
                [1, 0, 1, 0, 0, 0],
                Some(camera),
            );
            assert_eq!(
                header[1], 1,
                "Primary must queue the selected top-surface ray"
            );
            assert!(ray.direction_and_t_max[0] * wall_x > 0.0);
            assert!(ray.direction_and_t_max[1] > 0.0);

            let hit = estimator_traverse(&gpu, ray);
            assert_eq!(
                hit.instance_id, wall_instance,
                "Primary ray from source material {source_material} missed its adjacent wall: ray={ray:?}, hit={hit:?}"
            );
            let incidence_fresnel = {
                let eta = (1.001f32 - 1.0) / (1.001f32 + 1.0);
                let f0 = eta * eta;
                f0 + (1.0 - f0) * (1.0 - ray.direction_and_t_max[0].abs()).powi(5)
            };
            let sample_index = (0..1024u32)
                .find(|sample_index| {
                    estimator_primary_random01(hash_u32(
                        ray.pixel_index ^ frame_index ^ (ray.bounce * 31) ^ *sample_index,
                    )) > incidence_fresnel
                })
                .expect("the wall must yield a diffuse continuation sample");
            let (next_ray, next_header) = estimator_next_bounce_output(
                &gpu,
                RayQueueRecord {
                    sample_index,
                    ..ray
                },
                hit,
            );
            assert_eq!(
                next_header[1], 1,
                "the adjacent wall must enqueue a child path"
            );
            assert_eq!(next_ray.bounce, 2);
            let opposite_channel = 1 - color_channel;
            assert!(
                next_ray.throughput[color_channel] > next_ray.throughput[opposite_channel] * 4.0,
                "wall material must color the primary path from source {source_material}: {next_ray:?}"
            );
        }
    }

    #[test]
    fn headless_next_bounce_samples_x_facing_packed_scene_hit_in_hemisphere() {
        let Some(gpu) = estimator_gpu(&estimator_x_facing_scene_words()) else {
            eprintln!("SKIPPED: X-facing next-bounce test requires a native WebGPU adapter");
            return;
        };
        let ray = RayQueueRecord {
            origin_and_t_min: [2.0, 0.25, 0.25, 0.001],
            direction_and_t_max: [-1.0, 0.0, 0.0, 1000.0],
            throughput: [0.7, 0.8, 0.6, 1.0],
            pixel_index: 0,
            bounce: 1,
            flags: RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED | 0x40,
            sample_index: 62,
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "production traversal must hit the X-facing wall"
        );
        let (next, header) = estimator_next_bounce_output(&gpu, ray, hit);
        assert_eq!(
            header[1], 1,
            "NextBounce must enqueue one X-normal continuation"
        );
        assert_eq!(header[3], 0, "NextBounce must not overflow its queue");
        assert_eq!(header[4], 0, "NextBounce must not drop a continuation");
        let direction = &next.direction_and_t_max[..3];
        assert!(
            direction.iter().all(|component| component.is_finite()),
            "X-facing continuation must be finite: {direction:?}"
        );
        let length = direction
            .iter()
            .map(|component| component * component)
            .sum::<f32>()
            .sqrt();
        assert!(
            (length - 1.0).abs() < 1.0e-4,
            "X-facing continuation must be unit length, got {direction:?}"
        );
        assert!(
            direction[0] > 0.0,
            "X-facing continuation must remain above the +X surface hemisphere: {direction:?}"
        );
        assert!(
            direction[1].abs() > 0.05,
            "X-facing cosine sampling must retain a nonzero lateral Y component: {direction:?}"
        );
        assert_eq!(next.pixel_index, ray.pixel_index);
        assert_eq!(next.bounce, ray.bounce + 1);
        assert_eq!(next.sample_index, ray.sample_index);
        assert_eq!(
            next.flags, 0x40,
            "NextBounce must clear primary coverage and preserve unrelated flags"
        );
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            [0.63, 0.08, 0.06],
            "X-facing diffuse throughput must preserve the hit material",
        );
    }

    #[test]
    fn headless_ao_visibility_detects_occluder_for_x_facing_normal() {
        let Some(gpu) = estimator_gpu_at_frame(&estimator_y_facing_occluder_scene_words(), 256)
        else {
            eprintln!("SKIPPED: X-normal AO test requires a native WebGPU adapter");
            return;
        };
        let visibility = estimator_ao_visibility(
            &gpu,
            [0.25, 0.25, 0.25, axis_normal_packed_word([1.0, 0.0, 0.0])],
        );
        assert!(
            visibility.is_finite() && (0.0..=1.0).contains(&visibility),
            "AO response must be finite and in [0, 1], got {visibility}"
        );
        assert_eq!(
            visibility, 0.0,
            "the deterministic +X AO ray must be blocked by the packed-scene occluder"
        );
    }

    #[test]
    fn headless_production_traversal_accepts_back_face_wall_hits() {
        let mut scene = estimator_wall_at_z_one_scene([0.8, 0.4, 0.2]);
        let indices_offset = scene[4] as usize;
        scene[indices_offset..indices_offset + 3].copy_from_slice(&[0, 2, 1]);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: two-sided traversal test requires a native WebGPU adapter");
            return;
        };

        let hit = estimator_traverse(&gpu, estimator_manual_ray(0));
        assert_ne!(
            hit.visibility_id, 0,
            "opaque Cornell surfaces must remain traceable from either side"
        );
        assert_eq!(hit.instance_id, 0);
    }

    #[test]
    fn headless_production_adjacent_x_walls_transfer_color_to_receiver_paths() {
        fn trace_receiver_to_wall(
            wall_x: f32,
            receiver_x: f32,
            wall_color: [f32; 3],
        ) -> Option<[f32; 3]> {
            let mut scene = estimator_x_facing_scene_words();
            scene = estimator_scene_with_material(scene, 0, wall_color, [0.0; 3], 0.0);
            scene = estimator_scene_with_material(scene, 1, [1.0; 3], [0.25; 3], 1.0);
            let transform_offset = scene[4 + 4 * 4] as usize;
            scene[transform_offset + 4] = wall_x.to_bits();
            let bvh_offset = scene[4 + 7 * 4] as usize;
            let emitter_blas = bvh_offset + 4 * 8;
            scene[emitter_blas..emitter_blas + 3].copy_from_slice(&[0.0f32.to_bits(); 3]);
            scene[emitter_blas + 4..emitter_blas + 7].copy_from_slice(&[
                1.0f32.to_bits(),
                1.0f32.to_bits(),
                0.0f32.to_bits(),
            ]);

            let gpu = estimator_gpu_at_frame(&scene, 1)?;
            let toward_wall = if wall_x > receiver_x { 1.0 } else { -1.0 };
            let ray = RayQueueRecord {
                origin_and_t_min: [receiver_x, 0.25, 0.25, 0.001],
                direction_and_t_max: [toward_wall, 0.0, 0.0, 100.0],
                throughput: [0.725, 0.710, 0.680, 1.0],
                pixel_index: 0,
                bounce: 1,
                flags: 0,
                sample_index: 0,
            };
            let wall_hit = estimator_traverse(&gpu, ray);
            assert_eq!(
                wall_hit.instance_id, 0,
                "receiver path must hit the adjacent X-facing wall: ray={ray:?}, hit={wall_hit:?}"
            );

            let wall_normal = [-toward_wall, 0.0, 0.0];
            let diffuse_direction = |sample_index: u32| {
                let seed = hash_u32(ray.pixel_index ^ 1 ^ (ray.bounce * 31) ^ sample_index);
                let selector = estimator_primary_random01(seed);
                if selector <= 0.1 {
                    return None;
                }
                let random = |value| estimator_primary_random01(value);
                let sample_x = random(seed ^ 0x51ed270b);
                let sample_y = random(seed ^ 0x9e3779b9);
                let phi = 2.0 * std::f32::consts::PI * sample_x;
                let radius = sample_y.sqrt();
                let local = [
                    radius * phi.cos(),
                    radius * phi.sin(),
                    (1.0 - sample_y).sqrt(),
                ];
                let helper_axis = [0.0, 1.0, 0.0];
                let cross = |left: [f32; 3], right: [f32; 3]| {
                    [
                        left[1] * right[2] - left[2] * right[1],
                        left[2] * right[0] - left[0] * right[2],
                        left[0] * right[1] - left[1] * right[0],
                    ]
                };
                let normalize = |value: [f32; 3]| {
                    let length = value
                        .iter()
                        .map(|component| component * component)
                        .sum::<f32>()
                        .sqrt();
                    value.map(|component| component / length)
                };
                let tangent = normalize(cross(helper_axis, wall_normal));
                let bitangent = normalize(cross(wall_normal, tangent));
                let direction: [f32; 3] = std::array::from_fn(|axis| {
                    tangent[axis] * local[0]
                        + bitangent[axis] * local[1]
                        + wall_normal[axis] * local[2]
                });
                Some(direction)
            };
            let sample_index = (0..1024)
                .find(|sample_index| {
                    diffuse_direction(*sample_index).is_some_and(|direction| {
                        direction[2] > 0.5 && direction[0] * toward_wall < 0.0
                    })
                })
                .expect("a diffuse wall bounce must reach the emitter hemisphere");
            let bounced_ray = RayQueueRecord {
                sample_index,
                ..ray
            };
            let (emitter_ray, header) = estimator_next_bounce_output(&gpu, bounced_ray, wall_hit);
            assert_eq!(header[1], 1, "wall bounce must enqueue its continuation");
            assert_eq!(header[3], 0, "wall bounce queue overflow");
            assert_eq!(header[4], 0, "wall bounce dropped its continuation");
            assert!(
                emitter_ray.direction_and_t_max[2] > 0.5,
                "selected diffuse continuation must reach the emitter plane: {emitter_ray:?}"
            );

            let targeted_scene = estimator_scene_with_emitter_target_from(
                scene,
                emitter_ray.origin_and_t_min[..3].try_into().unwrap(),
                emitter_ray.direction_and_t_max[..3].try_into().unwrap(),
            );
            write(
                &gpu.context.webgpu.queue,
                &gpu.scene,
                &bytes_u32(&targeted_scene),
            );
            let emitter_hit = estimator_traverse(&gpu, emitter_ray);
            assert_eq!(
                emitter_hit.instance_id, 1,
                "wall-colored path must reach the emitter: ray={emitter_ray:?}, hit={emitter_hit:?}"
            );
            Some(estimator_shade(&gpu, emitter_ray, emitter_hit))
        }

        let Some(green_wall_to_receiver) = trace_receiver_to_wall(1.0, 0.7, [0.1, 0.8, 0.1]) else {
            eprintln!("SKIPPED: adjacent-wall bounce test requires a native WebGPU adapter");
            return;
        };
        let red_wall_to_receiver = trace_receiver_to_wall(-1.0, -0.7, [0.8, 0.1, 0.1])
            .expect("native adapter must remain available for the left-wall path");

        assert!(
            green_wall_to_receiver[1] > green_wall_to_receiver[0] * 4.0,
            "green right wall must color the nearby receiver path: {green_wall_to_receiver:?}"
        );
        assert!(
            red_wall_to_receiver[0] > red_wall_to_receiver[1] * 4.0,
            "red left wall must color the nearby receiver path: {red_wall_to_receiver:?}"
        );
    }

    #[test]
    fn headless_production_two_bounce_color_bleed_tracks_wall_material() {
        fn trace_color_transfer(wall_color: [f32; 3]) -> Option<[f32; 3]> {
            let scene = estimator_wall_at_z_one_scene(wall_color);
            let gpu = estimator_gpu_at_frame(&scene, 1)?;

            // Probe the production primary direction first, then place its G-buffer
            // origin so traversal reaches the wall triangle's interior.
            let (probe, _) = estimator_production_primary_output(
                &gpu,
                [0.25, 0.25, 2.0, axis_normal_packed_word([0.0, 0.0, -1.0])],
                1,
            );
            let direction = &probe.direction_and_t_max[..3];
            assert!(direction.iter().all(|component| component.is_finite()));
            assert!(
                direction[2] < 0.0,
                "primary ray must travel toward the wall: {direction:?}"
            );
            let hit_distance = (1.0 - probe.origin_and_t_min[2]) / direction[2];
            assert!(hit_distance > 0.0 && hit_distance.is_finite());
            let world = [
                0.25 - direction[0] * hit_distance,
                0.25 - direction[1] * hit_distance,
                2.0,
                axis_normal_packed_word([0.0, 0.0, -1.0]),
            ];
            let (primary, header) = estimator_production_primary_output(&gpu, world, 1);
            assert_eq!(header[1], 1, "PrimaryPass must start the production path");
            assert_eq!(header[3], 0, "PrimaryPass queue overflow");
            assert_eq!(header[4], 0, "PrimaryPass dropped records");
            assert_eq!(primary.bounce, 1);
            assert_eq!(primary.flags, RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED);

            let wall_hit = estimator_traverse(&gpu, primary);
            assert_eq!(
                wall_hit.instance_id, 0,
                "first production traversal must hit the wall"
            );
            let (emitter_ray, next_header) = estimator_next_bounce_output(&gpu, primary, wall_hit);
            assert_eq!(
                next_header[1], 1,
                "NextBounce must produce bounce two at max depth two"
            );
            assert_eq!(next_header[3], 0, "NextBounce queue overflow");
            assert_eq!(next_header[4], 0, "NextBounce dropped records");
            assert_eq!(emitter_ray.bounce, 2);
            assert_eq!(
                emitter_ray.flags & RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED,
                0
            );
            assert_eq!(emitter_ray.pixel_index, primary.pixel_index);
            assert_eq!(emitter_ray.sample_index, primary.sample_index);

            let targeted_scene = estimator_scene_with_emitter_target_from(
                scene,
                emitter_ray.origin_and_t_min[..3].try_into().unwrap(),
                emitter_ray.direction_and_t_max[..3].try_into().unwrap(),
            );
            write(
                &gpu.context.webgpu.queue,
                &gpu.scene,
                &bytes_u32(&targeted_scene),
            );
            let emitter_hit = estimator_traverse(&gpu, emitter_ray);
            assert_eq!(emitter_hit.instance_id, 1,
                "second production traversal must hit the emitter: ray={emitter_ray:?}, hit={emitter_hit:?}");
            Some(estimator_shade(&gpu, emitter_ray, emitter_hit))
        }

        let Some(red) = trace_color_transfer([0.8, 0.1, 0.1]) else {
            eprintln!("SKIPPED: depth-two color-transfer test requires a native WebGPU adapter");
            return;
        };
        let green = trace_color_transfer([0.1, 0.8, 0.1])
            .expect("native adapter is available for both material variants");
        assert!(
            red[0] > red[1] * 4.0,
            "red wall must transfer red to the neutral emitter: {red:?}"
        );
        assert!(
            green[1] > green[0] * 4.0,
            "green wall must transfer green to the neutral emitter: {green:?}"
        );
        assert!(red[0] > green[0] * 4.0 && green[1] > red[1] * 4.0,
            "changing only the wall material must change the transferred channel: red={red:?}, green={green:?}");
    }

    #[test]
    fn headless_production_eight_bounce_color_transfer_uses_fixed_scene() {
        fn trace_color_transfer(wall_color: [f32; 3]) -> Option<([f32; 3], u32)> {
            let mut scene = estimator_wall_at_z_one_scene(wall_color);
            scene = estimator_scene_with_material(scene, 1, [1.0; 3], [0.25; 3], 1.0);

            let transforms = scene[4 + 4 * 4] as usize;
            for (offset, z) in [(0usize, 1.0f32), (16, 1.1)] {
                let base = transforms + offset;
                scene[base + 4] = (-7.5f32).to_bits();
                scene[base + 5] = (-7.5f32).to_bits();
                scene[base + 6] = z.to_bits();
                scene[base + 7] = 15.0f32.to_bits();
                scene[base + 11] = 15.0f32.to_bits();
                scene[base + 15] = 1.0f32.to_bits();
            }
            let indices = scene[4] as usize;
            scene[indices + 3..indices + 6].copy_from_slice(&[0, 2, 1]);
            let bvh = scene[4 + 7 * 4] as usize;
            for node in 0..3 {
                let base = bvh + node * 8;
                scene[base..base + 3].copy_from_slice(&[(-10_000.0f32).to_bits(); 3]);
                scene[base + 4..base + 7].copy_from_slice(&[10_000.0f32.to_bits(); 3]);
            }

            let gpu = estimator_gpu_at_frame(&scene, 1)?;
            gpu.context
                .webgpu
                .queue
                .write_buffer(&gpu.constant, 404, &8u32.to_ne_bytes());
            gpu.context
                .webgpu
                .queue
                .write_buffer(&gpu.constant, 408, &8u32.to_ne_bytes());
            let mut ray = RayQueueRecord {
                origin_and_t_min: [-4.0, -4.0, 1.05, 0.001],
                direction_and_t_max: [0.0, 0.0, -1.0, 1000.0],
                throughput: [1.0; 4],
                pixel_index: 0,
                bounce: 1,
                flags: 0,
                sample_index: 0,
            };

            let mut radiance = [0.0; 3];
            let mut reached_bounce = 0;
            for bounce in 1..=8 {
                assert_eq!(ray.bounce, bounce);
                let hit = estimator_traverse(&gpu, ray);
                let expected_instance = if bounce % 2 == 1 { 0 } else { 1 };
                assert_eq!(
                    hit.instance_id, expected_instance,
                    "fixed corridor hit the wrong instance at bounce {bounce}: ray={ray:?}, hit={hit:?}"
                );
                for (sum, value) in radiance.iter_mut().zip(estimator_shade(&gpu, ray, hit)) {
                    *sum += value;
                }
                reached_bounce = bounce;
                if bounce == 8 {
                    break;
                }
                let sample_index = (0..10_000u32)
                    .find(|sample_index| {
                        let seed = hash_u32(ray.pixel_index ^ 1 ^ (bounce * 31) ^ *sample_index);
                        let selector = ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                        selector > 0.1
                            && estimator_diffuse_direction(
                                ray.pixel_index,
                                1,
                                bounce,
                                *sample_index,
                            )[2] > 0.6
                    })
                    .expect("the fixed corridor must select an inward diffuse ray");
                let ray_for_next = RayQueueRecord {
                    sample_index,
                    ..ray
                };
                let (next_ray, header) = estimator_next_bounce_output(&gpu, ray_for_next, hit);
                assert_eq!(
                    header[1],
                    1,
                    "NextBounce lost path at bounce {bounce}: ray={ray_for_next:?}, hit={hit:?}, header={header:?}"
                );
                assert_eq!(header[3], 0, "NextBounce overflow at bounce {bounce}");
                assert_eq!(header[4], 0, "NextBounce dropped path at bounce {bounce}");
                assert_eq!(next_ray.bounce, bounce + 1);
                ray = next_ray;
            }
            Some((radiance, reached_bounce))
        }

        let Some((red, red_depth)) = trace_color_transfer([0.8, 0.1, 0.1]) else {
            eprintln!("SKIPPED: eight-bounce color test requires a native WebGPU adapter");
            return;
        };
        let (green, green_depth) = trace_color_transfer([0.1, 0.8, 0.1])
            .expect("native adapter is available for both wall materials");
        assert_eq!(
            red_depth, 8,
            "red path must reach the requested maximum depth"
        );
        assert_eq!(
            green_depth, 8,
            "green path must reach the requested maximum depth"
        );
        assert!(
            red[0] > red[1] * 4.0,
            "red wall must color the path: {red:?}"
        );
        assert!(
            green[1] > green[0] * 4.0,
            "green wall must color the path: {green:?}"
        );
    }

    #[test]
    fn headless_production_dielectric_specular_lobe_preserves_fresnel_energy() {
        let mut scene = estimator_wall_at_z_one_scene([0.0; 3]);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 0.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 18] = 1.5f32.to_bits();
        scene[material_offset + 19] = 0.0f32.to_bits();

        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: dielectric Fresnel test requires a native WebGPU adapter");
            return;
        };
        let pixel = 0u32;
        let frame = 1u32;
        let bounce = 1u32;
        let sample_index = (0..10_000u32)
            .find(|sample_index| {
                let seed = hash_u32(pixel ^ frame ^ (bounce * 31) ^ *sample_index);
                let selector = ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                selector < 0.04
            })
            .expect("a deterministic sample must select the dielectric Fresnel lobe");
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25, 0.25, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: pixel,
            bounce,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the dielectric ray must hit the test wall"
        );
        let (next, header) = estimator_next_bounce_output(&gpu, ray, hit);
        assert_eq!(header[1], 1, "the selected specular path must continue");
        assert_eq!(
            &next.direction_and_t_max[..3],
            &[0.0, 0.0, 1.0],
            "normal-incidence reflection must preserve its direction"
        );
        for channel in 0..3 {
            assert!(
                (next.throughput[channel] - 1.0).abs() < 1.0e-3,
                "Fresnel sampling must cancel its selection probability; throughput={:?}",
                &next.throughput[..3]
            );
        }
    }

    #[test]
    fn headless_production_rough_dielectric_specular_lobe_uses_microfacet_fresnel() {
        let mut scene = estimator_wall_at_z_one_scene([0.0; 3]);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 1.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 18] = 1.5f32.to_bits();
        scene[material_offset + 19] = 0.0f32.to_bits();

        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: rough dielectric Fresnel test requires a native WebGPU adapter");
            return;
        };
        let sample_index = estimator_rough_specular_sample_index(
            0,
            1,
            1,
            0.04,
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            false,
        );
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25, 0.25, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: 0,
            bounce: 1,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the rough dielectric ray must hit the test wall"
        );
        let (next, header) = estimator_next_bounce_output(&gpu, ray, hit);
        assert_eq!(
            header[1], 1,
            "the selected rough-specular path must continue"
        );
        let seed = hash_u32(1 ^ 31 ^ sample_index);
        let sample_y = ((hash_u32(seed ^ 0x9e37_79b9) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
        let half_cosine = (1.0 - sample_y).sqrt();
        let microfacet_fresnel = 0.04 + (1.0 - 0.04) * (1.0 - half_cosine).powi(5);
        let expected_weight = microfacet_fresnel / 0.04;
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            [expected_weight; 3],
            "the rough GGX weight must use the sampled view-half-vector Fresnel angle",
        );
    }

    #[test]
    fn headless_production_rough_specular_fallback_preserves_probability_mass() {
        let mut scene = estimator_wall_at_z_one_scene([0.0; 3]);
        let material_offset = scene[4 + 8 * 4] as usize;
        scene[material_offset + 16] = 1.0f32.to_bits();
        scene[material_offset + 17] = 0.0f32.to_bits();
        scene[material_offset + 18] = 1.5f32.to_bits();
        scene[material_offset + 19] = 0.0f32.to_bits();

        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: rough fallback test requires a native WebGPU adapter");
            return;
        };
        let surface_normal = [0.0, 0.0, 1.0];
        let reflection = [0.866_025_4, 0.0, 0.5];
        let sample_index =
            estimator_rough_specular_sample_index(0, 1, 1, 0.07, surface_normal, reflection, true);
        let ray_direction = [0.866_025_4, 0.0, -0.5];
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25 - 2.0 * ray_direction[0], 0.25, 2.0, 0.001],
            direction_and_t_max: [ray_direction[0], ray_direction[1], ray_direction[2], 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: 0,
            bounce: 1,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(hit.instance_id, 0, "the oblique ray must hit the test wall");
        let (_, header) = estimator_next_bounce_output(&gpu, ray, hit);
        assert_eq!(
            header[1], 0,
            "a below-surface GGX reflection sample must be rejected without a continuation"
        );
        assert_eq!(
            header[3], 0,
            "an invalid GGX direction must not overflow the queue"
        );
        assert_eq!(
            header[4], 0,
            "an invalid GGX direction must not drop queue records"
        );
    }

    #[test]
    fn headless_production_specular_mean_accounts_for_ggx_rejection() {
        const SAMPLE_COUNT: u32 = 4096;
        let fresnel = 0.04f32;
        let pixel = 37u32;
        let frame = 1u32;
        let bounce = 1u32;

        for roughness in [0.0, 1.0] {
            let scene = estimator_wall_with_surface_material([0.0; 3], roughness, 0.0, 1.5, 0.0);
            let Some(gpu) = estimator_gpu_at_frame(&scene, frame) else {
                eprintln!("SKIPPED: Fresnel mean test requires a native WebGPU adapter");
                return;
            };
            let rays = (0..SAMPLE_COUNT)
                .map(estimator_manual_ray)
                .collect::<Vec<_>>();
            let hit = estimator_traverse(&gpu, rays[0]);
            assert_eq!(
                hit.instance_id, 0,
                "the dielectric samples must hit the test wall"
            );

            let outputs = estimator_next_bounce_outputs(&gpu, &rays, hit);
            let (expected_count, selected_count, expected_weight_sum) =
                (0..SAMPLE_COUNT).fold((0u32, 0u32, 0.0f32), |mut totals, sample_index| {
                    let seed = hash_u32(pixel ^ frame ^ (bounce * 31) ^ sample_index);
                    let selector = ((hash_u32(seed) & 0x00ff_ffff) as f32 + 0.5) / 16_777_216.0;
                    if selector >= fresnel {
                        return totals;
                    }
                    totals.1 += 1;
                    let weight = if roughness < 0.2 {
                        1.0
                    } else {
                        let sample_y = ((hash_u32(seed ^ 0x9e37_79b9) & 0x00ff_ffff) as f32 + 0.5)
                            / 16_777_216.0;
                        let half_cosine = (1.0 - sample_y).sqrt();
                        let outgoing_cosine = 2.0 * half_cosine * half_cosine - 1.0;
                        if outgoing_cosine <= 0.0 {
                            return totals;
                        }
                        let facet_fresnel = fresnel + (1.0 - fresnel) * (1.0 - half_cosine).powi(5);
                        facet_fresnel / fresnel
                    };
                    totals.0 += 1;
                    totals.2 += weight;
                    totals
                });
            assert_eq!(
                outputs.len(),
                expected_count as usize,
                "roughness={roughness}: production must reject invalid GGX directions"
            );
            if roughness >= 0.2 {
                assert!(
                    expected_count * 3 > selected_count && expected_count * 3 < selected_count * 2,
                    "deterministic rough GGX samples must reject a meaningful subset; accepted={expected_count}, selected={selected_count}"
                );
            }
            let mean_reflected =
                outputs.iter().map(|ray| ray.throughput[0]).sum::<f32>() / SAMPLE_COUNT as f32;
            let expected_mean = expected_weight_sum / SAMPLE_COUNT as f32;
            assert!(
                expected_mean > 0.005,
                "the deterministic reference mean must be nonzero"
            );
            assert!(
                (mean_reflected - expected_mean).abs() < 1.0e-4,
                "roughness={roughness}: sampled GGX Fresnel must match the deterministic reference mean; mean={mean_reflected}, expected={expected_mean}"
            );
        }
    }

    #[test]
    fn headless_production_dielectric_diffuse_lobe_uses_residual_fresnel_weight() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 1.0, 0.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: dielectric diffuse test requires a native WebGPU adapter");
            return;
        };
        let sample_index =
            estimator_sample_index_for_selector(37, 1, 1, |selector| selector > 0.04);
        let ray = estimator_manual_ray(sample_index);
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the diffuse sample must hit the test wall"
        );
        let next = estimator_next_bounce(&gpu, ray, hit);
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            base_color,
            "diffuse BSDF energy must include its residual Fresnel lobe weight",
        );
    }

    #[test]
    fn headless_production_dielectric_transmission_lobe_uses_its_selection_weight() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 1.0, 0.0, 1.5, 1.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: dielectric transmission test requires a native WebGPU adapter");
            return;
        };
        let sample_index =
            estimator_sample_index_for_selector(37, 1, 1, |selector| selector < 0.95);
        let ray = estimator_manual_ray(sample_index);
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the transmission sample must hit the test wall"
        );
        let next = estimator_next_bounce(&gpu, ray, hit);
        let eta_scale = 1.0f32 / (1.5 * 1.5);
        let expected = base_color.map(|channel| channel * eta_scale);
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            expected,
            "transmission BSDF energy must include its Fresnel-weighted selection",
        );
    }

    #[test]
    fn headless_production_metallic_specular_lobe_preserves_base_color() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 0.0, 1.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: metallic specular test requires a native WebGPU adapter");
            return;
        };
        let ray = estimator_manual_ray(0);
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the metallic sample must hit the test wall"
        );
        let next = estimator_next_bounce(&gpu, ray, hit);
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            base_color,
            "metallic specular BSDF must retain its colored Fresnel response",
        );
    }

    #[test]
    fn headless_secondary_nee_handoff_preserves_raw_path_throughput() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_scene_with_lights(
            estimator_wall_with_surface_material(base_color, 1.0, 0.0, 1.5, 0.0),
            &[estimator_light_record([0.0, 2.0, 0.0], None)],
        );
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: weighted secondary NEE test requires a native WebGPU adapter");
            return;
        };
        let sample_index =
            estimator_sample_index_for_selector(37, 1, 1, |selector| selector > 0.04);
        let ray = estimator_manual_ray(sample_index);
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(hit.instance_id, 0, "the NEE sample must hit the test wall");
        let (_, header, nee) = estimator_next_bounce_output_with_nee(&gpu, ray, hit);
        assert_eq!(header[1], 1, "the diffuse continuation must remain queued");
        assert_eq!(nee.frame_token, 2, "the NEE handoff must be current-frame");
        assert_radiance(
            nee.path_throughput,
            [1.0; 3],
            "secondary NEE handoff must preserve raw incoming path throughput",
        );
    }

    #[test]
    fn headless_production_oblique_dielectric_delta_specular_cancels_cosine() {
        let scene = estimator_wall_with_surface_material([0.0; 3], 0.0, 0.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: oblique dielectric test requires a native WebGPU adapter");
            return;
        };
        let direction = [0.866_025_4, 0.0, -0.5];
        let sample_index =
            estimator_sample_index_for_selector(37, 1, 1, |selector| selector < 0.06);
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25 - 2.0 * direction[0], 0.25, 2.0, 0.001],
            direction_and_t_max: [direction[0], direction[1], direction[2], 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: 37,
            bounce: 1,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the oblique dielectric ray must hit the wall"
        );
        let next = estimator_next_bounce(&gpu, ray, hit);
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            [1.0; 3],
            "delta Fresnel reflection must not retain the generic cosine factor",
        );
    }

    #[test]
    fn headless_production_oblique_transmission_cancels_surface_cosine() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 1.0, 0.0, 1.5, 1.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: oblique transmission test requires a native WebGPU adapter");
            return;
        };
        let direction: [f32; 3] = [0.5, 0.0, -0.866_025_4];
        let distance = 1.0 / direction[2].abs();
        let sample_index = estimator_sample_index_for_selector(37, 1, 1, |selector| selector < 0.9);
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25 - distance * direction[0], 0.25, 2.0, 0.001],
            direction_and_t_max: [direction[0], direction[1], direction[2], 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: 37,
            bounce: 1,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, ray);
        assert_eq!(
            hit.instance_id, 0,
            "the oblique transmission ray must hit the wall"
        );
        let next = estimator_next_bounce(&gpu, ray, hit);
        let eta_scale = 1.0f32 / (1.5 * 1.5);
        let expected = base_color.map(|channel| channel * eta_scale);
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            expected,
            "delta transmission must preserve eta scaling without a cosine bias",
        );
    }

    #[test]
    fn headless_production_opaque_dielectric_does_not_take_the_tir_shortcut() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 1.0, 0.0, 1.5, 0.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: opaque TIR test requires a native WebGPU adapter");
            return;
        };
        let direction = [0.866_025_4, 0.0, 0.5];
        let sample_index =
            estimator_sample_index_for_selector(37, 1, 1, |selector| selector > 0.07);
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25 - direction[0], 0.25, 0.5, 0.001],
            direction_and_t_max: [direction[0], direction[1], direction[2], 1000.0],
            throughput: [1.0, 1.0, 1.0, 1.0],
            pixel_index: 37,
            bounce: 1,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, estimator_manual_ray(0));
        assert_eq!(
            hit.instance_id, 0,
            "the test scene must provide a valid wall hit"
        );
        let next = estimator_next_bounce(&gpu, ray, hit);
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            base_color,
            "opaque material must keep its diffuse lobe even when refraction would TIR",
        );
    }

    #[test]
    fn headless_production_mixed_material_tir_is_an_untinted_reflection() {
        let base_color = [0.2, 0.4, 0.8];
        let scene = estimator_wall_with_surface_material(base_color, 1.0, 0.0, 1.5, 0.5);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: mixed-material TIR test requires a native WebGPU adapter");
            return;
        };
        let sample_index = estimator_sample_index_for_selector(37, 1, 1, |selector| {
            selector > 0.1 && selector < 0.4
        });
        let direction = [0.866_025_4, 0.0, 0.5];
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25 - direction[0], 0.25, 0.5, 0.001],
            direction_and_t_max: [direction[0], direction[1], direction[2], 1000.0],
            throughput: [1.0; 4],
            pixel_index: 37,
            bounce: 1,
            flags: 0,
            sample_index,
        };
        let hit = estimator_traverse(&gpu, estimator_manual_ray(0));
        assert_eq!(
            hit.instance_id, 0,
            "the test scene must provide a valid wall hit"
        );
        let (next, header) = estimator_next_bounce_output(&gpu, ray, hit);
        assert_eq!(header[1], 1, "TIR must retain its reflected continuation");
        assert_radiance(
            next.direction_and_t_max[..3].try_into().unwrap(),
            [0.866_025_4, 0.0, -0.5],
            "a TIR transmission selection must map to the reflected event",
        );
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            [1.0; 3],
            "TIR must combine the reflected and transmission probability without material tint",
        );
    }

    #[test]
    fn headless_production_metallic_tir_uses_effective_transmission_probability() {
        let base_color = [0.2, 0.6, 0.9];
        let scene = estimator_wall_with_surface_material(base_color, 0.0, 1.0, 1.5, 1.0);
        let Some(gpu) = estimator_gpu_at_frame(&scene, 1) else {
            eprintln!("SKIPPED: metallic TIR test requires a native WebGPU adapter");
            return;
        };
        let direction = [0.866_025_4, 0.0, 0.5];
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25 - direction[0], 0.25, 0.5, 0.001],
            direction_and_t_max: [direction[0], direction[1], direction[2], 1000.0],
            throughput: [1.0; 4],
            pixel_index: 37,
            bounce: 1,
            flags: 0,
            sample_index: 0,
        };
        let hit = estimator_traverse(&gpu, estimator_manual_ray(0));
        assert_eq!(
            hit.instance_id, 0,
            "the test scene must provide a valid wall hit"
        );
        let (next, header) = estimator_next_bounce_output(&gpu, ray, hit);
        assert_eq!(
            header[1], 1,
            "a fully metallic material still samples its specular lobe"
        );
        let expected = base_color.map(|channel| channel + (1.0 - channel) * 0.5f32.powi(5));
        assert_radiance(
            next.throughput[..3].try_into().unwrap(),
            expected,
            "raw transmission suppressed by metallic must not trigger the TIR shortcut",
        );
    }

    #[test]
    fn headless_next_bounce_uses_previous_hit_surface_state() {
        let _working_directory =
            WorkingDirectoryGuard::enter(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let context = Arc::new(Context::default());
        inox_render::register_resource_types(context.shared_data(), context.message_hub());
        let Some(render_context) = block_on(RenderContext::create_headless(
            context.shared_data().clone(),
            context.message_hub().clone(),
        )) else {
            eprintln!("SKIPPED: continuation test requires a native WebGPU adapter");
            return;
        };
        let render_context = Arc::new(render_context);
        render_context
            .try_set_surface_size(1, 1)
            .expect("1x1 surface must fit negotiated storage limits");

        let scene = continuation_scene_words();
        let scene_data = render_context
            .global_buffers()
            .vector_with_id::<u32>(WAVEFRONT_SCENE_ID);
        *scene_data.write().unwrap() = scene;

        let pixel_index = 37;
        let sample_index = estimator_diffuse_sample_index(pixel_index, 0, 1);
        let ray = RayQueueRecord {
            origin_and_t_min: [0.25, 0.25, 2.0, 0.001],
            direction_and_t_max: [0.0, 0.0, -1.0, 1000.0],
            throughput: [0.7, 0.7, 0.7, 1.0],
            pixel_index,
            bounce: 1,
            flags: 0x5a5b,
            sample_index,
        };
        let ray_queue = render_context
            .global_buffers()
            .vector_with_id::<RayQueueRecord>(WAVEFRONT_PRIMARY_QUEUE_ID);
        *ray_queue.write().unwrap() = vec![ray];

        let hit_queue = render_context
            .global_buffers()
            .vector_with_id::<HitRecord>(WAVEFRONT_HIT_QUEUE_ID);
        *hit_queue.write().unwrap() = vec![HitRecord {
            distance: 2.0,
            visibility_id: 0x200,
            instance_id: 1,
            primitive_id: 0,
            barycentric: [0.25, 0.25],
            ray_index: 0,
            meshlet_index: 1,
        }];
        let hit_header = render_context
            .global_buffers()
            .vector_with_id::<QueueHeader>(WAVEFRONT_HIT_HEADER_ID);
        *hit_header.write().unwrap() = vec![QueueHeader {
            version: WAVEFRONT_QUEUE_VERSION,
            count: 1,
            capacity: 1,
            ..QueueHeader::default()
        }];

        // The first-hit G-buffer is deliberately unrelated to the second hit.
        let gbuffer_offset = pixel_index as usize * 4;
        let world = render_context.global_buffers().vector::<RayPackedData>();
        {
            let mut world = world.write().unwrap();
            world.resize(gbuffer_offset + 4, RayPackedData::default());
            world[gbuffer_offset] = RayPackedData(99.0);
            world[gbuffer_offset + 1] = RayPackedData(98.0);
            world[gbuffer_offset + 2] = RayPackedData(97.0);
            // Numeric u32 conversion in the legacy shader decodes this as a
            // tilted +Y/+Z normal, distinct from the hit meshlet's +Z normal.
            world[gbuffer_offset + 3] = RayPackedData(12_288.0);
        }
        let gbuffer_material = render_context
            .global_buffers()
            .vector::<RadiancePackedData>();
        {
            let mut material = gbuffer_material.write().unwrap();
            material.resize(gbuffer_offset + 4, RadiancePackedData::default());
            material[gbuffer_offset] = RadiancePackedData(0.0);
        }

        // Materialize the source dispatch buffer with INDIRECT usage, as the
        // production dispatch pass does, then seed one indirect workgroup.
        let dispatch_args = render_context
            .global_buffers()
            .vector_with_id::<DispatchArgs>(WAVEFRONT_HIT_DISPATCH_ARGS_ID);
        *dispatch_args.write().unwrap() = vec![DispatchArgs { x: 1, y: 1, z: 1 }];
        let mut dispatch_binding =
            inox_render::BindingData::new(&render_context, "test hit dispatch");
        dispatch_binding.add_buffer(
            &mut *dispatch_args.write().unwrap(),
            Some("Test Hit Dispatch Args"),
            inox_render::BindingInfo {
                group_index: 0,
                binding_index: 0,
                stage: inox_render::ShaderStage::Compute,
                flags: inox_render::BindingFlags::Storage
                    | inox_render::BindingFlags::ReadWrite
                    | inox_render::BindingFlags::Indirect,
                ..Default::default()
            },
        );

        let pipeline_resource_path = inox_filesystem::convert_from_local_path(
            &Data::platform_data_folder(),
            &PathBuf::from(COMPUTE_WAVEFRONT_NEXT_BOUNCE_PIPELINE),
        );
        let pipeline_resource_id =
            generate_uid_from_string(pipeline_resource_path.to_str().unwrap());
        let shader_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../data_raw/shaders/wgsl/compute_wavefront_next_bounce.wgsl");
        let mut shader = Shader::create_from_data(
            context.shared_data(),
            context.message_hub(),
            generate_random_uid(),
            &ShaderData {
                spirv_code: Vec::new(),
                wgsl_code: production_shader("compute_wavefront_next_bounce.wgsl"),
            },
        );
        shader.set_path(&shader_path);
        let shader = context.shared_data().add_resource(
            context.message_hub(),
            generate_random_uid(),
            shader,
        );
        let pipeline = ComputePipeline::from_shader(
            pipeline_resource_path,
            context.shared_data(),
            context.message_hub(),
            shader,
        );
        let pipeline = context.shared_data().add_resource(
            context.message_hub(),
            pipeline_resource_id,
            pipeline,
        );

        let mut pass = ComputeWavefrontNextBouncePass::create_for_queues(
            &context,
            &render_context,
            WavefrontBounceBindingIds {
                source_ray_queue: WAVEFRONT_PRIMARY_QUEUE_ID,
                source_hit_queue: WAVEFRONT_HIT_QUEUE_ID,
                source_hit_header: WAVEFRONT_HIT_HEADER_ID,
                destination_ray_queue: WAVEFRONT_NEXT_QUEUE_ID,
                destination_ray_header: WAVEFRONT_NEXT_HEADER_ID,
                dispatch_args: WAVEFRONT_HIT_DISPATCH_ARGS_ID,
            },
            "HeadlessNextBounceTestPass",
        );
        pass.set_dimensions((1, 1));
        pass.init(&render_context);
        assert!(
            pipeline.get().is_initialized(),
            "production continuation pipeline must initialize: {:?}",
            pipeline.get().last_reload_error()
        );
        assert!(pass.is_active(&render_context));

        let surface_texture =
            render_context
                .webgpu
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("next bounce test surface"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
        let surface_view: TextureView = surface_texture
            .create_view(&wgpu::TextureViewDescriptor::default())
            .into();
        let next_queue_id = render_context
            .global_buffers()
            .vector_with_id::<RayQueueRecord>(WAVEFRONT_NEXT_QUEUE_ID)
            .read()
            .unwrap()
            .buffer_id();
        let next_header_id = render_context
            .global_buffers()
            .vector_with_id::<QueueHeader>(WAVEFRONT_NEXT_HEADER_ID)
            .read()
            .unwrap()
            .buffer_id();
        let ray_bytes = std::mem::size_of::<RayQueueRecord>() as u64;
        let header_bytes = std::mem::size_of::<QueueHeader>() as u64;
        let staging = render_context
            .webgpu
            .device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("next bounce single-submission readback"),
                size: ray_bytes + header_bytes,
                mapped_at_creation: false,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            });

        let mut frame = render_context.new_command_buffer();
        pass.update(&render_context, &surface_view, &mut frame);
        {
            let buffers = render_context.buffers();
            let next_queue_buffer = buffers
                .get(&next_queue_id)
                .and_then(|buffer| buffer.gpu_buffer())
                .expect("production next-bounce pass must bind its output queue");
            let next_header_buffer = buffers
                .get(&next_header_id)
                .and_then(|buffer| buffer.gpu_buffer())
                .expect("production next-bounce pass must bind its output header");
            let ray_bytes = std::mem::size_of::<RayQueueRecord>() as u64;
            frame
                .encoder
                .copy_buffer_to_buffer(next_queue_buffer, 0, &staging, 0, ray_bytes);
            frame.encoder.copy_buffer_to_buffer(
                next_header_buffer,
                0,
                &staging,
                ray_bytes,
                header_bytes,
            );
        }
        render_context.set_command_buffer(frame);
        render_context.submit_command_buffer();

        let slice = staging.slice(..);
        let mapped = Arc::new(std::sync::Mutex::new(None));
        let mapped_clone = mapped.clone();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            *mapped_clone.lock().unwrap() = Some(result);
        });
        poll(&render_context.webgpu.device);
        assert!(matches!(*mapped.lock().unwrap(), Some(Ok(()))));
        let output = slice
            .get_mapped_range()
            .expect("next-bounce single-submission readback must be accessible")
            .to_vec();
        staging.unmap();

        let ray_bytes = std::mem::size_of::<RayQueueRecord>();
        assert_eq!(
            u32_at(&output[ray_bytes..], 1),
            1,
            "one next ray must be queued"
        );
        let next_origin = [f32_at(&output, 0), f32_at(&output, 1), f32_at(&output, 2)];
        for (actual, expected) in next_origin.into_iter().zip([0.25f32, 0.25, 0.0001]) {
            assert!(
                (actual - expected).abs() < 0.00001,
                "next-ray origin must use the previous hit point and oriented epsilon: actual={next_origin:?}"
            );
        }
        let next_direction = [f32_at(&output, 4), f32_at(&output, 5), f32_at(&output, 6)];
        assert!(
            next_direction[2] > 0.0,
            "outgoing direction must lie in the second meshlet's +Z hemisphere: {next_direction:?}"
        );
        let next_throughput = [f32_at(&output, 8), f32_at(&output, 9), f32_at(&output, 10)];
        assert!(next_throughput
            .iter()
            .all(|value| value.is_finite() && *value > 0.0));
        assert!(
            (next_throughput[0] / next_throughput[1] - 1.0 / 3.0).abs() < 0.001
                && (next_throughput[2] / next_throughput[1] - 1.5).abs() < 0.001,
            "throughput must reflect hit material 1, not primary material 0: {next_throughput:?}"
        );
        assert_eq!(u32_at(&output, 12), pixel_index);
        assert_eq!(u32_at(&output, 13), 2, "bounce depth must increment once");
        assert_eq!(
            u32_at(&output, 14),
            ray.flags
                & !(RAY_FLAG_PRIMARY_DIFFUSE_DIRECT_ESTIMATED | RAY_FLAG_SECONDARY_NEE_ESTIMATED),
            "estimator coverage bits must be cleared while unrelated flags survive"
        );
        assert_eq!(
            u32_at(&output, 15),
            sample_index,
            "sample identity must be preserved"
        );
    }

    #[test]
    fn headless_emissive_reservoir_reuse_tracks_transform_and_rejects_layout_remap() {
        let _working_directory =
            WorkingDirectoryGuard::enter(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let context = Arc::new(Context::default());
        inox_render::register_resource_types(context.shared_data(), context.message_hub());
        inox_scene::register_resource_types(context.shared_data(), context.message_hub());
        let Some(render_context) = block_on(RenderContext::create_headless(
            context.shared_data().clone(),
            context.message_hub().clone(),
        )) else {
            eprintln!("SKIPPED: emissive reservoir test requires a native WebGPU adapter");
            return;
        };
        let render_context = Arc::new(render_context);

        let mesh_id = generate_random_uid();
        let mesh = context.shared_data().add_resource(
            context.message_hub(),
            mesh_id,
            Mesh::new(mesh_id, context.shared_data(), context.message_hub()),
        );
        let buffers = render_context.global_buffers();
        buffers.buffer::<GPUMesh>().write().unwrap().push(
            &mesh_id,
            GPUMesh {
                meshlets_offset: 0,
                ..Default::default()
            },
        );
        buffers.buffer::<GPUMeshlet>().write().unwrap().allocate(
            &mesh_id,
            &[GPUMeshlet {
                mesh_index: 0,
                indices_count: 3,
                ..Default::default()
            }],
        );
        let replacement_mesh_id = generate_random_uid();
        let replacement_mesh = context.shared_data().add_resource(
            context.message_hub(),
            replacement_mesh_id,
            Mesh::new(
                replacement_mesh_id,
                context.shared_data(),
                context.message_hub(),
            ),
        );
        let replacement_meshlet_offset = buffers
            .buffer::<GPUMeshlet>()
            .write()
            .unwrap()
            .allocate(
                &replacement_mesh_id,
                &[GPUMeshlet {
                    mesh_index: 1,
                    indices_count: 3,
                    ..Default::default()
                }],
            )
            .1
            .start as u32;
        buffers.buffer::<GPUMesh>().write().unwrap().push(
            &replacement_mesh_id,
            GPUMesh {
                meshlets_offset: replacement_meshlet_offset,
                ..Default::default()
            },
        );

        let mut instances_pass = ComputeInstancesPass::create(&context, &render_context);
        let epoch_before_scene = buffers.constant_data.read().unwrap().history_epoch();
        let create_object = |object_id| {
            let object = Object::new(object_id, context.shared_data(), context.message_hub());
            let object =
                context
                    .shared_data()
                    .add_resource(context.message_hub(), object_id, object);
            object.get_mut().add_component(mesh.clone());
            object
        };
        let first_object_id = generate_random_uid();
        let first_object = create_object(first_object_id);
        context.message_hub().flush();
        instances_pass.init(&render_context);
        assert_eq!(
            buffers
                .vector_with_id::<inox_render::GPUInstance>(inox_render::INSTANCE_DATA_ID)
                .read()
                .unwrap()
                .len(),
            1,
            "the first resource event must create one GPU scene instance"
        );
        let epoch_after_first_instance = buffers.constant_data.read().unwrap().history_epoch();
        assert!(
            epoch_after_first_instance > epoch_before_scene,
            "adding the first scene instance must invalidate temporal history"
        );

        let epoch_before_transform = buffers.constant_data.read().unwrap().history_epoch();
        first_object.get_mut().set_position([2.0, 0.0, 0.0].into());
        context.message_hub().flush();
        instances_pass.init(&render_context);
        let epoch_after_transform = buffers.constant_data.read().unwrap().history_epoch();
        assert_eq!(
            epoch_after_transform, epoch_before_transform,
            "transform-only updates must preserve IDs for temporal re-evaluation"
        );

        let mut replacement_object = Object::new(
            first_object_id,
            context.shared_data(),
            context.message_hub(),
        );
        replacement_object.add_component(replacement_mesh.clone());
        context.shared_data().add_resource(
            context.message_hub(),
            first_object_id,
            replacement_object,
        );
        context.shared_data().flush_resources(context.message_hub());
        context.message_hub().flush();
        instances_pass.init(&render_context);
        let instances =
            buffers.vector_with_id::<inox_render::GPUInstance>(inox_render::INSTANCE_DATA_ID);
        let instances = instances.read().unwrap();
        assert_eq!(
            instances.len(),
            1,
            "replacing an object's mesh must remove its previous GPU instance"
        );
        assert_eq!(
            instances[0].mesh_id, 1,
            "the replacement GPU instance must reference the new mesh"
        );
        assert_eq!(
            instances[0].meshlet_id, replacement_meshlet_offset,
            "the replacement GPU instance must reference the new meshlet"
        );
        drop(instances);
        let epoch_after_remap = buffers.constant_data.read().unwrap().history_epoch();
        assert!(
            epoch_after_remap > epoch_after_transform,
            "replacing a mesh component must invalidate temporal light IDs"
        );

        let initial_lights = [
            estimator_light_record([0.0, 0.0, 1.0], Some(0)),
            estimator_light_record([10.0, 0.0, 1.0], None),
        ];
        let initial_scene = estimator_scene_with_alias_table(
            estimator_scene_with_lights(continuation_scene_words(), &initial_lights),
            &[[0, 1.0f32.to_bits(), 1.0f32.to_bits(), 0]],
        );
        let Some(gpu) = estimator_gpu_at_frame(&initial_scene, 0) else {
            eprintln!("SKIPPED: production reservoir test requires a native WebGPU adapter");
            return;
        };
        gpu.context.webgpu.queue.write_buffer(
            &gpu.constant,
            416,
            &epoch_before_transform.to_ne_bytes(),
        );
        let moved_lights = [
            estimator_light_record([0.0, 0.0, 2.0], Some(0)),
            initial_lights[1],
        ];
        let moved_scene = estimator_scene_with_alias_table(
            estimator_scene_with_lights(continuation_scene_words(), &moved_lights),
            &[[0, 1.0f32.to_bits(), 1.0f32.to_bits(), 0]],
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&moved_scene),
        );
        let previous_reservoir = [
            0,
            1,
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            1,
            epoch_before_transform,
            1.0f32.to_bits(),
        ];
        let transformed =
            estimator_direct_with_reservoir(&gpu, [0.0, 1.0, 1.0, 0.0], previous_reservoir);
        assert_eq!(transformed.reservoir_words[0], 0);
        assert_eq!(
            transformed.reservoir_words[5], 2,
            "stable light ID must reuse its reservoir after transform-only movement"
        );
        let transformed_weight = f32::from_bits(transformed.reservoir_words[4]);
        let ior = 1.001f32;
        let f0 = ((ior - 1.0) / (ior + 1.0)).powi(2);
        let bsdf_red =
            0.9f32 * (1.0 - f0) / std::f32::consts::PI + f0 / (4.0 * std::f32::consts::PI);
        let moved_expected_weight = 0.25 * bsdf_red + 1.0e-6;
        assert!(
            (transformed_weight - moved_expected_weight).abs() < 1.0e-4,
            "DirectCandidates must evaluate the representative at its moved position, expected {moved_expected_weight}, got {transformed_weight}"
        );
        let visible = estimator_visibility_with_reservoir(
            &gpu,
            transformed.reservoir_words,
            transformed.radiance,
        );
        assert!(visible
            .iter()
            .all(|value| value.is_finite() && *value >= 0.0));
        assert!(visible.iter().any(|value| *value > 0.0));

        let remapped_scene = estimator_scene_with_alias_table(
            estimator_scene_with_lights(
                continuation_scene_words(),
                &[
                    estimator_light_record([0.0, 0.0, 3.0], Some(0)),
                    initial_lights[1],
                ],
            ),
            &[[0, 1.0f32.to_bits(), 1.0f32.to_bits(), 0]],
        );
        write(
            &gpu.context.webgpu.queue,
            &gpu.scene,
            &bytes_u32(&remapped_scene),
        );
        gpu.context
            .webgpu
            .queue
            .write_buffer(&gpu.constant, 416, &epoch_after_remap.to_ne_bytes());
        let rejected =
            estimator_direct_with_reservoir(&gpu, [0.0, 1.0, 1.0, 0.0], previous_reservoir);
        assert_eq!(
            rejected.reservoir_words[5], 1,
            "a layout epoch mismatch must reject the stale ID before sampling the current emitter"
        );
        assert_eq!(rejected.reservoir_words[0], 0);
        let current_emitter_weight = f32::from_bits(rejected.reservoir_words[4]);
        let remapped_expected_weight = (1.0 / 9.0) * bsdf_red + 1.0e-6;
        assert!(
            (current_emitter_weight - remapped_expected_weight).abs() < 1.0e-4,
            "the new ID must evaluate the emitter now occupying that slot, expected {remapped_expected_weight}, got {current_emitter_weight}"
        );
        let visible =
            estimator_visibility_with_reservoir(&gpu, rejected.reservoir_words, rejected.radiance);
        assert!(visible
            .iter()
            .all(|value| value.is_finite() && *value >= 0.0));
        assert!(visible.iter().any(|value| *value > 0.0));
    }

    #[test]
    fn headless_instance_lifecycle_rebuilds_and_clears_tlas() {
        let _working_directory =
            WorkingDirectoryGuard::enter(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let context = Arc::new(Context::default());
        inox_render::register_resource_types(context.shared_data(), context.message_hub());
        inox_scene::register_resource_types(context.shared_data(), context.message_hub());
        let Some(render_context) = block_on(RenderContext::create_headless(
            context.shared_data().clone(),
            context.message_hub().clone(),
        )) else {
            eprintln!("SKIPPED: TLAS lifecycle regression requires a native WebGPU adapter");
            return;
        };
        let render_context = Arc::new(render_context);
        let buffers = render_context.global_buffers();
        let mesh_id = generate_random_uid();
        let mesh = context.shared_data().add_resource(
            context.message_hub(),
            mesh_id,
            Mesh::new(mesh_id, context.shared_data(), context.message_hub()),
        );
        buffers.buffer::<GPUMesh>().write().unwrap().push(
            &mesh_id,
            GPUMesh {
                blas_index: 0,
                meshlets_offset: 0,
                ..Default::default()
            },
        );
        buffers.buffer::<GPUMeshlet>().write().unwrap().allocate(
            &mesh_id,
            &[GPUMeshlet {
                mesh_index: 0,
                indices_count: 3,
                ..Default::default()
            }],
        );
        buffers
            .buffer::<inox_bvh::GPUBVHNode>()
            .write()
            .unwrap()
            .allocate(
                &mesh_id,
                &[inox_bvh::GPUBVHNode {
                    min: [-1.0; 3],
                    miss: -1,
                    max: [1.0; 3],
                    reference: 0,
                }],
            );

        let mut instances_pass = ComputeInstancesPass::create(&context, &render_context);
        let tlas_start = || {
            buffers
                .tlas_start_index
                .read()
                .unwrap()
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let tlas_root = || {
            let start = tlas_start() as usize;
            let bvh = buffers.buffer::<inox_bvh::GPUBVHNode>();
            let root = bvh.read().unwrap().data()[start];
            root
        };
        let object_id = generate_random_uid();
        let object = context.shared_data().add_resource(
            context.message_hub(),
            object_id,
            Object::new(object_id, context.shared_data(), context.message_hub()),
        );
        object.get_mut().add_component(mesh.clone());
        context.message_hub().flush();
        instances_pass.init(&render_context);
        context.message_hub().flush();

        let instances =
            buffers.vector_with_id::<inox_render::GPUInstance>(inox_render::INSTANCE_DATA_ID);
        assert_eq!(instances.read().unwrap().len(), 1);
        assert_eq!(tlas_start(), 1, "one scene instance must build a TLAS leaf");
        let root = tlas_root();
        assert_eq!(root.reference, 0);
        assert_eq!(root.min, [-1.0; 3]);
        assert_eq!(root.max, [1.0; 3]);

        let second_object_id = generate_random_uid();
        let second_object = context.shared_data().add_resource(
            context.message_hub(),
            second_object_id,
            Object::new(
                second_object_id,
                context.shared_data(),
                context.message_hub(),
            ),
        );
        second_object.get_mut().set_position([8.0, 0.0, 0.0].into());
        second_object.get_mut().add_component(mesh.clone());
        context.message_hub().flush();
        instances_pass.init(&render_context);

        assert_eq!(instances.read().unwrap().len(), 2);
        let root = tlas_root();
        assert_eq!(
            root.reference, -1,
            "multiple instances need an internal TLAS root"
        );
        assert_eq!(root.min, [-1.0; 3]);
        assert!((root.max[0] - 9.0).abs() < 1.0e-4);

        second_object
            .get_mut()
            .set_position([16.0, 0.0, 0.0].into());
        context.message_hub().flush();
        instances_pass.init(&render_context);
        assert!(
            (tlas_root().max[0] - 17.0).abs() < 1.0e-4,
            "moving an instance must update the TLAS bounds"
        );

        let epoch_before_second_destruction = buffers.constant_data.read().unwrap().history_epoch();
        drop(second_object);
        context.shared_data().flush_resources(context.message_hub());
        assert!(
            !context.shared_data().has::<Object>(&second_object_id),
            "dropping the last second-object handle must emit a destruction event"
        );
        context.message_hub().flush();
        instances_pass.init(&render_context);
        assert_eq!(instances.read().unwrap().len(), 1);
        assert_eq!(tlas_root().reference, 0);
        assert_eq!(tlas_root().max, [1.0; 3]);
        assert!(
            buffers.constant_data.read().unwrap().history_epoch() > epoch_before_second_destruction,
            "destroying an object must invalidate temporal history and stale IDs"
        );

        let epoch_before_empty_scene = buffers.constant_data.read().unwrap().history_epoch();
        drop(object);
        context.shared_data().flush_resources(context.message_hub());
        assert!(
            !context.shared_data().has::<Object>(&object_id),
            "dropping the last object handle must emit a destruction event"
        );
        context.message_hub().flush();
        instances_pass.init(&render_context);

        assert!(
            instances.read().unwrap().is_empty(),
            "destroying the scene object must remove stale GPU instances"
        );
        assert_eq!(
            tlas_start(),
            u32::MAX,
            "an empty scene must invalidate the TLAS root"
        );
        let bvh = buffers.buffer::<inox_bvh::GPUBVHNode>();
        let bvh = bvh.read().unwrap();
        assert_eq!(bvh.item_count(), 1, "only the mesh BLAS remains occupied");
        assert!(
            bvh.indices(&inox_render::TLAS_UID).is_none(),
            "an empty scene must remove the TLAS allocation"
        );
        assert!(
            buffers.constant_data.read().unwrap().history_epoch() > epoch_before_empty_scene,
            "destroying the last object must invalidate temporal history and stale IDs"
        );
    }
}
