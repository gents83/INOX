use std::path::PathBuf;

use inox_core::ContextRc;
use inox_render::{
    AsBinding, BindingData, BindingFlags, BindingInfo, CommandBuffer, ComputePass, ComputePassData,
    ConstantDataRw, GPUVector, Pass, RenderContext, RenderContextRc, ShaderStage, TextureView,
};
use inox_resources::{DataTypeResource, Resource};
use inox_uid::generate_random_uid;

use crate::{
    wavefront_bounce_stages, AccumulationRecord, DispatchArgs, HitRecord, QueueHeader,
    RayQueueRecord, SecondaryNeeRecord, WavefrontBounceBindingIds, WAVEFRONT_BOUNCE_DIAGNOSTICS_ID,
    WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT, WAVEFRONT_INDIRECT_ACCUMULATOR_ID, WAVEFRONT_SCENE_ID,
    WAVEFRONT_SECONDARY_NEE_ID,
};

pub const COMPUTE_WAVEFRONT_NEE_RESOLVE_PIPELINE: &str =
    "pipelines/ComputeWavefrontNeeResolve.compute_pipeline";
pub const COMPUTE_WAVEFRONT_NEE_RESOLVE_NAME: &str = "ComputeWavefrontNeeResolvePass";

pub struct ComputeWavefrontNeeResolvePass {
    compute_pass: Resource<ComputePass>,
    pass_name: String,
    binding_data: BindingData,
    constant_data: ConstantDataRw,
    scene_data: GPUVector<u32>,
    source_ray_queue: GPUVector<RayQueueRecord>,
    source_hit_queue: GPUVector<HitRecord>,
    source_hit_header: GPUVector<QueueHeader>,
    secondary_nee_records: GPUVector<SecondaryNeeRecord>,
    indirect_accumulator: GPUVector<AccumulationRecord>,
    bounce_diagnostics: GPUVector<u32>,
    dispatch_args: GPUVector<DispatchArgs>,
    dimensions: (u32, u32),
}

unsafe impl Send for ComputeWavefrontNeeResolvePass {}
unsafe impl Sync for ComputeWavefrontNeeResolvePass {}

impl Pass for ComputeWavefrontNeeResolvePass {
    fn name(&self) -> &str {
        &self.pass_name
    }

    fn static_name() -> &'static str {
        COMPUTE_WAVEFRONT_NEE_RESOLVE_NAME
    }

    fn is_active(&self, _render_context: &RenderContext) -> bool {
        !self.scene_data.read().unwrap().is_empty()
            && !self.source_ray_queue.read().unwrap().is_empty()
            && !self.source_hit_queue.read().unwrap().is_empty()
            && !self.source_hit_header.read().unwrap().is_empty()
            && !self.secondary_nee_records.read().unwrap().is_empty()
            && !self.indirect_accumulator.read().unwrap().is_empty()
            && !self.bounce_diagnostics.read().unwrap().is_empty()
            && !self.dispatch_args.read().unwrap().is_empty()
    }

    fn create(context: &ContextRc, render_context: &RenderContextRc) -> Self {
        let stage = wavefront_bounce_stages()
            .into_iter()
            .next()
            .expect("wavefront bounce graph must contain its primary stage");
        Self::create_for_stage(
            context,
            render_context,
            COMPUTE_WAVEFRONT_NEE_RESOLVE_NAME,
            stage.bindings,
        )
    }

    fn init(&mut self, render_context: &RenderContext) {
        if !self.is_active(render_context) {
            return;
        }

        self.binding_data.add_buffer(
            &mut *self.constant_data.write().unwrap(),
            Some("ConstantData"),
            BindingInfo {
                group_index: 0,
                binding_index: 0,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Uniform | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.scene_data.write().unwrap(),
            Some("Packed Scene"),
            BindingInfo {
                group_index: 0,
                binding_index: 1,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.source_ray_queue.write().unwrap(),
            Some("Source Ray Queue"),
            BindingInfo {
                group_index: 1,
                binding_index: 0,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.source_hit_header.write().unwrap(),
            Some("Source Hit Queue Header"),
            BindingInfo {
                group_index: 1,
                binding_index: 1,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.source_hit_queue.write().unwrap(),
            Some("Source Hit Queue"),
            BindingInfo {
                group_index: 1,
                binding_index: 2,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.secondary_nee_records.write().unwrap(),
            Some("Secondary NEE Handoff"),
            BindingInfo {
                group_index: 1,
                binding_index: 3,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.indirect_accumulator.write().unwrap(),
            Some("Indirect Accumulator"),
            BindingInfo {
                group_index: 1,
                binding_index: 4,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.bounce_diagnostics.write().unwrap(),
            Some("Wavefront Bounce Diagnostics"),
            BindingInfo {
                group_index: 2,
                binding_index: 0,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                ..Default::default()
            },
        );
        self.compute_pass
            .get_mut()
            .init(render_context, &mut self.binding_data, None);
    }

    fn resize(&mut self, dimensions: inox_render::FrameDimensions) {
        self.dimensions = dimensions.render_dimensions();
    }

    fn update(
        &mut self,
        render_context: &RenderContext,
        _surface_view: &TextureView,
        command_buffer: &mut CommandBuffer,
    ) {
        if !self.is_active(render_context) {
            return;
        }
        let buffers = render_context.buffers();
        let dispatch_args_id = self.dispatch_args.read().unwrap().buffer_id();
        self.compute_pass.get().dispatch_indirect(
            render_context,
            &mut self.binding_data,
            command_buffer,
            &buffers,
            dispatch_args_id,
        );
    }
}

impl ComputeWavefrontNeeResolvePass {
    pub fn create_for_stage(
        context: &ContextRc,
        render_context: &RenderContextRc,
        pass_name: &str,
        stage_bindings: WavefrontBounceBindingIds,
    ) -> Self {
        let data = ComputePassData {
            name: pass_name.to_string(),
            pipelines: vec![PathBuf::from(COMPUTE_WAVEFRONT_NEE_RESOLVE_PIPELINE)],
        };
        Self {
            compute_pass: ComputePass::new_resource(
                context.shared_data(),
                context.message_hub(),
                generate_random_uid(),
                &data,
                None,
            ),
            pass_name: pass_name.to_owned(),
            binding_data: BindingData::new(render_context, pass_name),
            constant_data: render_context.global_buffers().constant_data.clone(),
            scene_data: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_SCENE_ID),
            source_ray_queue: render_context
                .global_buffers()
                .vector_with_id(stage_bindings.source_ray_queue),
            source_hit_queue: render_context
                .global_buffers()
                .vector_with_id(stage_bindings.source_hit_queue),
            source_hit_header: render_context
                .global_buffers()
                .vector_with_id(stage_bindings.source_hit_header),
            secondary_nee_records: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_SECONDARY_NEE_ID),
            indirect_accumulator: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_INDIRECT_ACCUMULATOR_ID),
            bounce_diagnostics: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_BOUNCE_DIAGNOSTICS_ID),
            dispatch_args: render_context
                .global_buffers()
                .vector_with_id(stage_bindings.dispatch_args),
            dimensions: (0, 0),
        }
    }

    pub fn set_dimensions(&mut self, dimensions: (u32, u32)) -> &mut Self {
        self.dimensions = dimensions;
        self.bounce_diagnostics
            .write()
            .unwrap()
            .resize(WAVEFRONT_BOUNCE_DIAGNOSTIC_WORD_COUNT, 0);
        self
    }
}
