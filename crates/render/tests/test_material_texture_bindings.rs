#![cfg(target_os = "windows")]

use std::sync::Arc;

use futures::executor::block_on;
use inox_core::Context;
use inox_render::{
    platform::required_gpu_features, BindingData, BindingInfo, RenderContext, SamplerType,
    ShaderStage, TextureFormat,
};
use inox_uid::generate_random_uid;

fn pc_scalar_texture_shader() -> String {
    let mut source = String::from("@group(2) @binding(0) var default_sampler: sampler;\n");
    for binding in 1..=8 {
        source.push_str(&format!(
            "@group(2) @binding({binding}) var texture_{binding}: texture_2d_array<f32>;\n"
        ));
    }
    source.push_str(
        "@compute @workgroup_size(1)\nfn main() {\n    let uv = vec2<f32>(0.5, 0.5);\n    let color = ",
    );
    for binding in 1..=8 {
        if binding > 1 {
            source.push_str(" + ");
        }
        source.push_str(&format!(
            "textureSampleLevel(texture_{binding}, default_sampler, uv, 0, 0.0)"
        ));
    }
    source.push_str(";\n    if (color.x < 0.0) { return; }\n}\n");
    source
}

#[test]
fn windows_baseline_binding_data_matches_pc_scalar_texture_bindings() {
    assert!(
        !required_gpu_features().contains(wgpu::Features::TEXTURE_BINDING_ARRAY),
        "the Windows baseline profile must use scalar texture bindings"
    );

    let context = Context::default();
    let Some(render_context) = block_on(RenderContext::create_headless(
        context.shared_data().clone(),
        context.message_hub().clone(),
    )) else {
        eprintln!("SKIPPED: runtime texture binding test requires a native WebGPU adapter");
        return;
    };
    let render_context = Arc::new(render_context);

    let device = &render_context.webgpu.device;
    let mut upload_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("PC scalar texture binding test upload"),
    });
    let texture_id = generate_random_uid();
    render_context.texture_handler().add_image_to_texture_atlas(
        device,
        &mut upload_encoder,
        &texture_id,
        (1, 1, TextureFormat::R8Unorm, false),
        &[255],
    );
    render_context
        .webgpu
        .queue
        .submit(Some(upload_encoder.finish()));

    let mut binding_data = BindingData::new(&render_context, "PC scalar texture bindings");
    binding_data
        .add_default_sampler(
            BindingInfo {
                group_index: 2,
                binding_index: 0,
                stage: ShaderStage::Compute,
                ..Default::default()
            },
            SamplerType::Default,
        )
        .add_material_textures(BindingInfo {
            group_index: 2,
            binding_index: 1,
            stage: ShaderStage::Compute,
            ..Default::default()
        });

    let layout_error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    binding_data.set_bind_group_layout();
    binding_data.set_bind_groups();
    assert_eq!(binding_data.bind_group_layouts().len(), 3);
    assert_eq!(binding_data.bind_groups().len(), 3);
    assert!(
        block_on(layout_error_scope.pop()).is_none(),
        "BindingData must create group 2 with one sampler and eight scalar atlas resources"
    );

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("PC scalar atlas binding layout check"),
        source: wgpu::ShaderSource::Wgsl(pc_scalar_texture_shader().into()),
    });
    let bind_group_layouts: Vec<_> = binding_data.bind_group_layouts().iter().map(Some).collect();
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("PC scalar atlas binding layout check"),
        bind_group_layouts: &bind_group_layouts,
        immediate_size: 0,
    });
    let pipeline = render_context
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("PC scalar atlas binding layout check"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        })
        .expect("runtime group 2 bindings must match the PC scalar shader bindings 0–8");

    let execution_error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("PC scalar texture binding test encoder"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("PC scalar texture binding test pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        for (group_index, bind_group) in binding_data.bind_groups().iter().enumerate() {
            pass.set_bind_group(group_index as u32, bind_group, &[]);
        }
        pass.dispatch_workgroups(1, 1, 1);
    }
    render_context.webgpu.queue.submit(Some(encoder.finish()));
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .expect("PC scalar texture binding test submission must complete");
    assert!(
        block_on(execution_error_scope.pop()).is_none(),
        "the created group 2 resources must bind to scalar texture bindings 1–8"
    );
}
