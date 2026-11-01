use std::{borrow::Cow, path::PathBuf, sync::Arc, time::Duration};

use futures::executor::block_on;
use inox_binarizer::ShaderCompiler;
use inox_core::Context;
use inox_graphics::passes::blit::source_index_for_published_target;
use inox_platform::PLATFORM_TYPE_WEB;
use inox_render::RenderContext;
use inox_uid::generate_random_uid;

const OUTPUT_SIZE: (u32, u32) = (16, 9);
const MARKER_PIXELS: [(u32, u32); 3] = [(2, 1), (8, 4), (13, 7)];

fn production_blit_shader() -> String {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data_raw/shaders/wgsl/blit.wgsl");
    let source = std::fs::read_to_string(&path).expect("read production blit shader");
    ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::preprocess_wgsl_source(&path, source)
        .expect("preprocess production blit shader includes")
}

fn read_texture_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Vec<u8> {
    let row_bytes = OUTPUT_SIZE.0 * 4;
    let padded_row_bytes = (row_bytes + 255) & !255;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("blit pixel sampling readback"),
        size: u64::from(padded_row_bytes * OUTPUT_SIZE.1),
        mapped_at_creation: false,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("blit pixel sampling readback encoder"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row_bytes),
                rows_per_image: Some(OUTPUT_SIZE.1),
            },
        },
        wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("blit pixel readback completes");
    let slice = staging.slice(..);
    let result = Arc::new(std::sync::Mutex::new(None));
    let callback = result.clone();
    slice.map_async(wgpu::MapMode::Read, move |status| {
        *callback.lock().unwrap() = Some(status);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("blit pixel readback mapping completes");
    assert!(matches!(*result.lock().unwrap(), Some(Ok(()))));
    let mapped = slice.get_mapped_range().expect("mapped blit output");
    let mut output = Vec::with_capacity((row_bytes * OUTPUT_SIZE.1) as usize);
    for row in 0..OUTPUT_SIZE.1 as usize {
        let start = row * padded_row_bytes as usize;
        output.extend_from_slice(&mapped[start..start + row_bytes as usize]);
    }
    drop(mapped);
    staging.unmap();
    output
}

#[test]
fn production_blit_keeps_isolated_texels_at_their_source_pixels() {
    let context = Arc::new(Context::default());
    inox_render::register_resource_types(context.shared_data(), context.message_hub());
    let Some(render_context) = block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    )) else {
        eprintln!("SKIPPED: native blit pixel test requires a WebGPU adapter");
        return;
    };
    let render_context = Arc::new(render_context);
    let device = &render_context.webgpu.device;
    let queue = &render_context.webgpu.queue;
    let source_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("blit single-pixel source"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let stale_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("stale Blit history source"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut source_pixels = vec![0u8; (OUTPUT_SIZE.0 * OUTPUT_SIZE.1 * 4) as usize];
    for pixel in source_pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    let marker_indices = MARKER_PIXELS.map(|(x, y)| (y * OUTPUT_SIZE.0 + x) as usize);
    for marker_index in marker_indices {
        let marker_offset = marker_index * 4;
        source_pixels[marker_offset..marker_offset + 4].copy_from_slice(&[255, 255, 255, 255]);
    }
    let source_history = [generate_random_uid(), generate_random_uid()];
    let published_target = source_history[1];
    let selected_source_index =
        source_index_for_published_target(&source_history, Some(published_target))
            .expect("Blit selects the current Finalize target from source history");
    assert_eq!(selected_source_index, 1);

    let mut stale_source_pixels = vec![0u8; (OUTPUT_SIZE.0 * OUTPUT_SIZE.1 * 4) as usize];
    for pixel in stale_source_pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    for marker_index in marker_indices {
        let marker_offset = marker_index * 4;
        stale_source_pixels[marker_offset..marker_offset + 4].copy_from_slice(&[0, 255, 0, 255]);
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &stale_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &stale_source_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(OUTPUT_SIZE.0 * 4),
            rows_per_image: Some(OUTPUT_SIZE.1),
        },
        wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
    );
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &source_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &source_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(OUTPUT_SIZE.0 * 4),
            rows_per_image: Some(OUTPUT_SIZE.1),
        },
        wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
    );
    let uploaded_source = read_texture_rgba(device, queue, &source_texture);
    for (&marker_pixel, &marker_index) in MARKER_PIXELS.iter().zip(marker_indices.iter()) {
        assert_eq!(
            uploaded_source[marker_index * 4],
            255,
            "source marker at pixel {marker_pixel:?} uploaded"
        );
    }

    let output_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("blit single-pixel output"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let output_view = output_texture.create_view(&Default::default());
    let stale_source_view = stale_texture.create_view(&Default::default());
    let source_view = source_texture.create_view(&Default::default());
    let source_views = [stale_source_view, source_view];
    let selected_source_view = &source_views[selected_source_index];
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production blit pixel shader"),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(production_blit_shader())),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("production blit pixel pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let output_is_srgb_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("production blit output encoding"),
        size: std::mem::size_of::<u32>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&output_is_srgb_buffer, 0, &0u32.to_ne_bytes());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("production blit pixel source"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(selected_source_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output_is_srgb_buffer.as_entire_binding(),
            },
        ],
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("production blit pixel encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("production blit pixel pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("production blit render completes");
    let output = read_texture_rgba(device, queue, &output_texture);
    for (&marker_pixel, &marker_index) in MARKER_PIXELS.iter().zip(marker_indices.iter()) {
        let marker = &output[marker_index * 4..marker_index * 4 + 4];
        assert!(
            marker[..3]
                .iter()
                .all(|channel| *channel > 0 && *channel < 255)
                && marker[3] == 255,
            "production Blit must preserve the isolated marker as nonwhite RGB at {marker_pixel:?}, got {marker:?}"
        );
    }
    for (index, pixel) in output.as_chunks::<4>().0.iter().enumerate() {
        if !marker_indices.contains(&index) {
            assert_eq!(pixel[0], 0, "pixel footprint expanded at index {index}");
        }
    }
    let nonblack_pixel_count = output
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] > 0)
        .count();
    assert_eq!(
        nonblack_pixel_count,
        marker_indices.len(),
        "production Blit must preserve exactly the three isolated markers in a nonwhite image"
    );
}

fn render_blit_with_output_format(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source_view: &wgpu::TextureView,
    output_format: wgpu::TextureFormat,
    output_is_srgb: u32,
) -> Vec<u8> {
    let output_is_srgb_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Blit output encoding flag"),
        size: std::mem::size_of::<u32>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&output_is_srgb_buffer, 0, &output_is_srgb.to_ne_bytes());

    let output_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Blit format calibration output"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: output_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let output_view = output_texture.create_view(&Default::default());
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production Blit calibration shader"),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(production_blit_shader())),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("production Blit calibration pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: output_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("production Blit calibration bindings"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(source_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output_is_srgb_buffer.as_entire_binding(),
            },
        ],
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Blit format calibration encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Blit format calibration pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("Blit format calibration render completes");
    read_texture_rgba(device, queue, &output_texture)
}

#[test]
fn production_blit_encodes_midtones_once_for_srgb_and_linear_surfaces() {
    let context = Arc::new(Context::default());
    inox_render::register_resource_types(context.shared_data(), context.message_hub());
    let Some(render_context) = block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    )) else {
        eprintln!("SKIPPED: Blit color calibration test requires a native WebGPU adapter");
        return;
    };
    let device = &render_context.webgpu.device;
    let queue = &render_context.webgpu.queue;
    let source_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Blit 18 percent gray source"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let source_pixels = [46, 46, 46, 255].repeat((OUTPUT_SIZE.0 * OUTPUT_SIZE.1) as usize);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &source_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &source_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(OUTPUT_SIZE.0 * 4),
            rows_per_image: Some(OUTPUT_SIZE.1),
        },
        wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
    );
    let source_view = source_texture.create_view(&Default::default());
    let srgb_output = render_blit_with_output_format(
        device,
        queue,
        &source_view,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        1,
    );
    let linear_output = render_blit_with_output_format(
        device,
        queue,
        &source_view,
        wgpu::TextureFormat::Rgba8Unorm,
        0,
    );
    let center_pixel = ((OUTPUT_SIZE.1 / 2 * OUTPUT_SIZE.0 + OUTPUT_SIZE.0 / 2) * 4) as usize;
    let srgb_value = i16::from(srgb_output[center_pixel]);
    let linear_value = i16::from(linear_output[center_pixel]);
    assert!(
        (srgb_value - linear_value).abs() <= 2,
        "sRGB and linear output paths should encode once, got {srgb_value} and {linear_value}"
    );
    assert!(
        (srgb_value - 92).abs() <= 4,
        "18 percent gray should map to about 92/255 after one encoding, got {srgb_value}"
    );
}

#[test]
fn fxaa_subpixel_taps_interpolate_between_adjacent_texels() {
    let context = Arc::new(Context::default());
    inox_render::register_resource_types(context.shared_data(), context.message_hub());
    let Some(render_context) = block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    )) else {
        eprintln!("SKIPPED: native FXAA sampling test requires a WebGPU adapter");
        return;
    };
    let device = &render_context.webgpu.device;
    let queue = &render_context.webgpu.queue;
    let source_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("FXAA midpoint source"),
        size: wgpu::Extent3d {
            width: 8,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut source_pixels = Vec::with_capacity(8 * 16);
    for x in 0..8 {
        let red: f32 = match x {
            0 => 64.0 / 255.0,
            3 => 1.0,
            7 => 191.0 / 255.0,
            _ => 0.0,
        };
        for component in [red, 0.0, 0.0, 1.0] {
            source_pixels.extend_from_slice(&component.to_ne_bytes());
        }
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &source_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &source_pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8 * 16),
            rows_per_image: Some(1),
        },
        wgpu::Extent3d {
            width: 8,
            height: 1,
            depth_or_array_layers: 1,
        },
    );

    let shader_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data_raw/shaders/wgsl/blit.wgsl");
    let shader_source = r#"
#import "postfx_utils.inc"
@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> result: array<vec4<f32>>;

@compute @workgroup_size(1)
fn main() {
    let dimensions = vec2<f32>(8.0, 1.0);
    result[0] = vec4<f32>(
        fxaa_sample(source_texture, vec2<f32>(3.0, 0.5), dimensions),
        1.0,
    );
    result[1] = vec4<f32>(
        fxaa_sample(source_texture, vec2<f32>(-0.5, 0.5), dimensions),
        1.0,
    );
    result[2] = vec4<f32>(
        fxaa_sample(source_texture, vec2<f32>(8.5, 0.5), dimensions),
        1.0,
    );
}
"#;
    let shader_source = ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::preprocess_wgsl_source(
        &shader_path,
        shader_source.to_string(),
    )
    .expect("preprocess the production FXAA sampling helper");
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production FXAA midpoint shader"),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(shader_source)),
    });
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("production FXAA midpoint pipeline"),
        layout: None,
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let pipeline_error = block_on(error_scope.pop());
    assert!(
        pipeline_error.is_none(),
        "FXAA pipeline must support non-filterable float textures: {pipeline_error:?}"
    );
    let source_view = source_texture.create_view(&Default::default());
    let result_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("FXAA midpoint result"),
        size: 48,
        mapped_at_creation: false,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    });
    let bind_group_error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("FXAA midpoint group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&source_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: result_buffer.as_entire_binding(),
            },
        ],
    });
    let bind_group_error = block_on(bind_group_error_scope.pop());
    assert!(
        bind_group_error.is_none(),
        "FXAA bind group must accept non-filterable float textures: {bind_group_error:?}"
    );
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("FXAA midpoint readback"),
        size: 48,
        mapped_at_creation: false,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("FXAA midpoint encoder"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("FXAA midpoint pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&result_buffer, 0, &readback, 0, 48);
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("FXAA midpoint dispatch completes");
    let slice = readback.slice(..);
    let mapped_status = Arc::new(std::sync::Mutex::new(None));
    let callback = mapped_status.clone();
    slice.map_async(wgpu::MapMode::Read, move |status| {
        *callback.lock().unwrap() = Some(status);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("FXAA midpoint readback mapping completes");
    assert!(matches!(*mapped_status.lock().unwrap(), Some(Ok(()))));
    let mapped = slice
        .get_mapped_range()
        .expect("mapped FXAA midpoint result");
    let midpoint = f32::from_ne_bytes(mapped[0..4].try_into().unwrap());
    let left_edge = f32::from_ne_bytes(mapped[16..20].try_into().unwrap());
    let right_edge = f32::from_ne_bytes(mapped[32..36].try_into().unwrap());
    drop(mapped);
    readback.unmap();

    assert!(
        (midpoint - 0.5).abs() < 0.01,
        "midpoint sample was {midpoint}"
    );
    assert!(
        (left_edge - 64.0 / 255.0).abs() < 0.01,
        "left edge wrapped to another texel: {left_edge}"
    );
    assert!(
        (right_edge - 191.0 / 255.0).abs() < 0.01,
        "right edge wrapped to another texel: {right_edge}"
    );
}
