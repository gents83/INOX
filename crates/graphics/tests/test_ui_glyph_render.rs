use std::{
    any::Any,
    borrow::Cow,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use futures::executor::block_on;
use inox_binarizer::ShaderCompiler;
use inox_core::{Context, System};
use inox_messenger::Listener;
use inox_platform::{WindowEvent, PLATFORM_TYPE_WEB};
use inox_render::{ConstantData, GPUTexture, Pass, RenderContext, Texture, TextureView};
use inox_ui::{Color32, UIEvent, UIInstance, UIPass, UISystem, UIVertex, UIWidget, UIWidgetData};
use wgpu::util::DeviceExt;

const OUTPUT_SIZE: (u32, u32) = (128, 64);
const MAX_NUM_TEXTURES: usize = 2048;
const UI_ATLAS_TEXTURE_BINDINGS: u32 = 8;
static TEST_LOCK: Mutex<()> = Mutex::new(());

struct WorkingDirectoryGuard(PathBuf);

impl WorkingDirectoryGuard {
    fn enter(path: &PathBuf) -> Self {
        let original = std::env::current_dir().expect("read test working directory");
        std::env::set_current_dir(path).expect("set project root for production asset loading");
        Self(original)
    }
}

impl Drop for WorkingDirectoryGuard {
    fn drop(&mut self) {
        std::env::set_current_dir(&self.0).expect("restore test working directory");
    }
}

#[derive(Clone)]
struct LabelData;

impl UIWidgetData for LabelData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn as_boxed(&self) -> Box<dyn UIWidgetData> {
        Box::new(self.clone())
    }
}

fn production_ui_shader() -> String {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data_raw/shaders/wgsl/ui.wgsl");
    let source = std::fs::read_to_string(&path).expect("read production UI shader");
    ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::preprocess_wgsl_source(&path, source)
        .expect("preprocess production UI shader includes")
}

fn create_buffer(
    device: &wgpu::Device,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
    label: &str,
) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage,
    })
}

fn read_texture_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let row_bytes = width * 4;
    let padded_row_bytes = (row_bytes + 255) & !255;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("UI glyph readback"),
        size: u64::from(padded_row_bytes * height),
        mapped_at_creation: false,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("UI glyph readback encoder"),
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
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("UI glyph readback submission completes");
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
        .expect("UI glyph readback mapping completes");
    assert!(matches!(*result.lock().unwrap(), Some(Ok(()))));
    let mapped = slice.get_mapped_range().expect("mapped UI output");
    let mut output = Vec::with_capacity((row_bytes * height) as usize);
    for row in 0..height as usize {
        let start = row * padded_row_bytes as usize;
        output.extend_from_slice(&mapped[start..start + row_bytes as usize]);
    }
    drop(mapped);
    staging.unmap();
    output
}

fn process_resource_loads(context: &Context) {
    let shared_data = context.shared_data().clone();
    let message_hub = context.message_hub().clone();
    for _ in 0..4 {
        message_hub.flush();
        let load_shared_data = shared_data.clone();
        let load_message_hub = message_hub.clone();
        shared_data.handle_events(
            move |load_fn: Box<dyn inox_resources::DeserializeFunction>| {
                load_fn(&load_shared_data, &load_message_hub);
            },
        );
        shared_data.flush_resources(&message_hub);
    }
    message_hub.flush();
}

fn dark_pixel_bounds(pixels: &[u8], width: u32) -> Option<(u32, u32, u32, u32)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel[0] < 240 || pixel[1] < 240 || pixel[2] < 240 {
            let x = index as u32 % width;
            let y = index as u32 / width;
            bounds = Some(match bounds {
                Some((min_x, min_y, max_x, max_y)) => {
                    (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
                }
                None => (x, y, x, y),
            });
        }
    }
    bounds
}

#[test]
fn managed_egui_label_produces_visible_glyph_pixels_with_production_shader() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let context = Arc::new(Context::default());
    inox_render::register_resource_types(context.shared_data(), context.message_hub());
    let render_context = block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    ))
    .expect("headless WebGPU adapter required for managed-glyph test");
    let device = &render_context.webgpu.device;
    let queue = &render_context.webgpu.queue;

    let mut ui_system = UISystem::new(&context);
    ui_system.init();
    let label_runs = Arc::new(AtomicUsize::new(0));
    let label_runs_in_widget = label_runs.clone();
    let _label = UIWidget::register(
        context.shared_data(),
        context.message_hub(),
        LabelData,
        move |_, ui| {
            label_runs_in_widget.fetch_add(1, Ordering::Relaxed);
            ui.colored_label(Color32::BLACK, "Glyph test");
            false
        },
    );
    let ui_listener = Listener::new(context.message_hub());
    ui_listener.register::<UIEvent>();

    let mut draw_data = None;
    let mut readiness_trace = String::new();
    for frame in 0..8 {
        context
            .message_hub()
            .send_event(WindowEvent::SizeChanged(OUTPUT_SIZE.0, OUTPUT_SIZE.1));
        context.message_hub().flush();
        ui_system.run();
        context.message_hub().flush();
        ui_listener.process_messages(|event: &UIEvent| {
            if let UIEvent::DrawData(vertices, indices, instances) = event {
                draw_data = Some((vertices.clone(), indices.clone(), instances.clone()));
            }
        });
        if draw_data
            .as_ref()
            .is_some_and(|(vertices, indices, instances)| {
                !vertices.is_empty() && !indices.is_empty() && !instances.is_empty()
            })
        {
            break;
        }
        draw_data = None;

        let mut pending_textures = Vec::new();
        let mut texture_states = Vec::new();
        context
            .shared_data()
            .for_each_resource(|resource, texture: &Texture| {
                texture_states.push((resource.id().to_string(), texture.texture_index()));
                if texture.texture_index() < 0 {
                    pending_textures.push(*resource.id());
                }
            });
        readiness_trace = format!(
            "frame={frame}, widgets={}, widget_runs={}, pending={pending_textures:?}, textures={texture_states:?}",
            context.shared_data().num_resources::<UIWidget>(),
            label_runs.load(Ordering::Relaxed),
        );
        if !pending_textures.is_empty() {
            let mut upload_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("managed font atlas upload"),
                });
            for texture_id in &pending_textures {
                render_context.on_texture_changed(texture_id, &mut upload_encoder);
            }
            queue.submit(Some(upload_encoder.finish()));
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_secs(10)),
                })
                .expect("managed font atlas upload completes");
        }
    }
    let (vertices, indices, instances) =
        draw_data.unwrap_or_else(|| panic!("UI did not publish label mesh: {readiness_trace}"));
    let font_texture = context
        .shared_data()
        .match_resource(|texture: &Texture| texture.texture_index() >= 0)
        .expect("UI label must retain a ready managed font texture");
    assert!(!vertices.is_empty(), "label must produce glyph vertices");
    assert!(!indices.is_empty(), "label must produce glyph indices");
    assert!(
        !instances.is_empty(),
        "label must produce a textured draw instance"
    );
    assert!(
        instances
            .iter()
            .any(|instance| instance.texture_index == font_texture.get().texture_index() as u32),
        "label instance must reference the uploaded managed font texture"
    );

    let shader_source = production_ui_shader();
    let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production egui UI shader"),
        source: wgpu::ShaderSource::Wgsl(Cow::Owned(shader_source)),
    });
    let vertex_attributes = [
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 0,
            shader_location: 0,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 8,
            shader_location: 1,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 16,
            shader_location: 2,
        },
    ];
    let instance_attributes = [
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 0,
            shader_location: 3,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 4,
            shader_location: 4,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 8,
            shader_location: 5,
        },
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32,
            offset: 12,
            shader_location: 6,
        },
    ];
    let vertex_layouts = [
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<UIVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &vertex_attributes,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<UIInstance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &instance_attributes,
        }),
    ];
    let color_targets = [Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        blend: Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("production UI glyph pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader_module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &vertex_layouts,
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader_module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &color_targets,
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

    let mut constant_bytes = vec![0u8; std::mem::size_of::<ConstantData>()];
    constant_bytes[320..324].copy_from_slice(&(OUTPUT_SIZE.0 as f32).to_ne_bytes());
    constant_bytes[324..328].copy_from_slice(&(OUTPUT_SIZE.1 as f32).to_ne_bytes());
    constant_bytes[328..332].copy_from_slice(&(OUTPUT_SIZE.0 as f32).to_ne_bytes());
    constant_bytes[332..336].copy_from_slice(&(OUTPUT_SIZE.1 as f32).to_ne_bytes());
    let constant_buffer = create_buffer(
        device,
        &constant_bytes,
        wgpu::BufferUsages::UNIFORM,
        "UI glyph constants",
    );
    let custom_buffer = create_buffer(
        device,
        &[
            1.0f32.to_ne_bytes(),
            0.0f32.to_ne_bytes(),
            0.0f32.to_ne_bytes(),
            0.0f32.to_ne_bytes(),
        ]
        .concat(),
        wgpu::BufferUsages::UNIFORM,
        "UI glyph scale",
    );
    let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("UI glyph group 0"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: constant_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: custom_buffer.as_entire_binding(),
            },
        ],
    });

    let texture_buffer = render_context.global_buffers().buffer::<GPUTexture>();
    let records = texture_buffer.read().unwrap();
    let mut texture_bytes = vec![0u8; MAX_NUM_TEXTURES * std::mem::size_of::<GPUTexture>()];
    for (index, record) in records.data().iter().enumerate() {
        let offset = index * std::mem::size_of::<GPUTexture>();
        texture_bytes[offset..offset + 4]
            .copy_from_slice(&record.texture_and_layer_index.to_ne_bytes());
        texture_bytes[offset + 4..offset + 8].copy_from_slice(&record.min.to_ne_bytes());
        texture_bytes[offset + 8..offset + 12].copy_from_slice(&record.max.to_ne_bytes());
        texture_bytes[offset + 12..offset + 16].copy_from_slice(&record.size.to_ne_bytes());
    }
    let textures_buffer = create_buffer(
        device,
        &texture_bytes,
        wgpu::BufferUsages::UNIFORM,
        "UI glyph texture table",
    );
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("UI glyph group 1"),
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: textures_buffer.as_entire_binding(),
        }],
    });
    let atlases = render_context.texture_handler().textures_atlas();
    let atlas = atlases
        .first()
        .expect("font upload creates a texture atlas");
    let atlas_view = atlas.texture_view(0).as_ref();
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    let mut group2_entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: wgpu::BindingResource::Sampler(&sampler),
    }];
    for binding in 1..=UI_ATLAS_TEXTURE_BINDINGS {
        group2_entries.push(wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(atlas_view),
        });
    }
    let group2 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("UI glyph atlas group"),
        layout: &pipeline.get_bind_group_layout(2),
        entries: &group2_entries,
    });

    let mut vertex_bytes = Vec::with_capacity(vertices.len() * std::mem::size_of::<UIVertex>());
    for vertex in &vertices {
        for component in vertex.position.into_iter().chain(vertex.uv) {
            vertex_bytes.extend_from_slice(&component.to_ne_bytes());
        }
        vertex_bytes.extend_from_slice(&vertex.color.to_ne_bytes());
    }
    let mut instance_bytes =
        Vec::with_capacity(instances.len() * std::mem::size_of::<UIInstance>());
    for instance in &instances {
        for value in [
            instance.index_start,
            instance.index_count,
            instance.vertex_start,
            instance.texture_index,
        ] {
            instance_bytes.extend_from_slice(&value.to_ne_bytes());
        }
    }
    let index_bytes = indices
        .iter()
        .flat_map(|index| index.to_ne_bytes())
        .collect::<Vec<_>>();
    let vertex_buffer = create_buffer(
        device,
        &vertex_bytes,
        wgpu::BufferUsages::VERTEX,
        "UI glyph vertices",
    );
    let instance_buffer = create_buffer(
        device,
        &instance_bytes,
        wgpu::BufferUsages::VERTEX,
        "UI glyph instances",
    );
    let index_buffer = create_buffer(
        device,
        &index_bytes,
        wgpu::BufferUsages::INDEX,
        "UI glyph indices",
    );
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("UI glyph output"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let output_view = output.create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("UI glyph render encoder"),
    });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("UI glyph render pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group0, &[]);
        pass.set_bind_group(1, &group1, &[]);
        pass.set_bind_group(2, &group2, &[]);
        pass.set_vertex_buffer(0, vertex_buffer.slice(..));
        pass.set_vertex_buffer(1, instance_buffer.slice(..));
        pass.set_index_buffer(index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        for (index, instance) in instances.iter().enumerate() {
            pass.draw_indexed(
                instance.index_start..instance.index_start + instance.index_count,
                instance.vertex_start as i32,
                index as u32..index as u32 + 1,
            );
        }
    }
    queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("UI glyph rendering completes");
    let pixels = read_texture_rgba(device, queue, &output, OUTPUT_SIZE.0, OUTPUT_SIZE.1);
    let dark_pixels = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] < 240 || pixel[1] < 240 || pixel[2] < 240)
        .count();
    assert!(
        dark_pixels > 8,
        "expected visible glyph coverage, got {dark_pixels} pixels"
    );
}

#[test]
fn managed_egui_label_renders_through_production_ui_pass() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let project_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let _working_directory = WorkingDirectoryGuard::enter(&project_root);
    let context = Arc::new(Context::default());
    inox_render::register_resource_types(context.shared_data(), context.message_hub());
    let render_context = Arc::new(
        block_on(RenderContext::create_headless(
            context.shared_data().clone(),
            context.message_hub().clone(),
        ))
        .expect("headless WebGPU adapter required for UIPass test"),
    );
    render_context.set_surface_size(OUTPUT_SIZE.0, OUTPUT_SIZE.1);
    let device = &render_context.webgpu.device;
    let queue = &render_context.webgpu.queue;
    render_context
        .global_buffers()
        .buffer::<GPUTexture>()
        .write()
        .unwrap()
        .prealloc::<MAX_NUM_TEXTURES>();

    let mut ui_system = UISystem::new(&context);
    ui_system.init();
    let mut ui_pass = UIPass::create(&context, &render_context);
    process_resource_loads(&context);
    let _label = UIWidget::register(
        context.shared_data(),
        context.message_hub(),
        LabelData,
        |_, ui| {
            ui.colored_label(Color32::BLACK, "Glyph test");
            false
        },
    );
    let ui_listener = Listener::new(context.message_hub());
    ui_listener.register::<UIEvent>();
    let mut glyph_mesh_ready = false;

    for _ in 0..8 {
        context
            .message_hub()
            .send_event(WindowEvent::SizeChanged(OUTPUT_SIZE.0, OUTPUT_SIZE.1));
        context.message_hub().flush();
        ui_system.run();
        context.message_hub().flush();
        ui_listener.process_messages(|event: &UIEvent| {
            if let UIEvent::DrawData(vertices, indices, instances) = event {
                glyph_mesh_ready =
                    !vertices.is_empty() && !indices.is_empty() && !instances.is_empty();
            }
        });
        ui_pass.init(&render_context);

        let mut pending_textures = Vec::new();
        context
            .shared_data()
            .for_each_resource(|resource, texture: &Texture| {
                if texture.texture_index() < 0 {
                    pending_textures.push(*resource.id());
                }
            });
        if !pending_textures.is_empty() {
            let mut upload_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("UIPass managed font upload"),
                });
            for texture_id in &pending_textures {
                render_context.on_texture_changed(texture_id, &mut upload_encoder);
            }
            queue.submit(Some(upload_encoder.finish()));
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_secs(10)),
                })
                .expect("UIPass managed font upload completes");
        }
        if glyph_mesh_ready {
            break;
        }
    }
    assert!(
        glyph_mesh_ready,
        "UISystem must provide glyph meshes to UIPass"
    );

    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("UIPass glyph output"),
        size: wgpu::Extent3d {
            width: OUTPUT_SIZE.0,
            height: OUTPUT_SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let output_wgpu_view = output.create_view(&Default::default());
    let mut clear_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("UIPass glyph output clear"),
    });
    {
        let _clear_pass = clear_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("UIPass glyph output clear pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &output_wgpu_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    queue.submit(Some(clear_encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("UIPass output clear completes");
    let output_view: TextureView = output_wgpu_view.into();
    let mut command_buffer = render_context.webgpu.new_command_buffer();
    ui_pass.init(&render_context);
    ui_pass.update(&render_context, &output_view, &mut command_buffer);
    render_context.webgpu.submit(command_buffer);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("UIPass glyph rendering completes");

    let pixels = read_texture_rgba(device, queue, &output, OUTPUT_SIZE.0, OUTPUT_SIZE.1);
    let dark_pixels = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] < 240 || pixel[1] < 240 || pixel[2] < 240)
        .count();
    let bounds = dark_pixel_bounds(&pixels, OUTPUT_SIZE.0)
        .expect("UIPass must leave visible glyph pixels in the output");
    assert!(
        dark_pixels > 8,
        "expected glyph coverage through UIPass, got {dark_pixels} pixels"
    );
    assert!(
        bounds.2 - bounds.0 > 10 && bounds.3 - bounds.1 > 5,
        "glyph bounds too small: {bounds:?}"
    );
    assert!(
        bounds.2 < OUTPUT_SIZE.0 / 2 && bounds.3 < OUTPUT_SIZE.1 / 2,
        "glyph pixels escaped the expected label region: {bounds:?}"
    );
}
