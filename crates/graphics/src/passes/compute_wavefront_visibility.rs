use std::path::PathBuf;

use inox_core::ContextRc;
use inox_render::{
    BindingData, BindingFlags, BindingInfo, CommandBuffer, ComputePass, ComputePassData,
    ConstantDataRw, GPUVector, Pass, RenderContext, RenderContextRc, ShaderStage, TextureView,
};
use inox_resources::{DataTypeResource, Resource};
use inox_uid::generate_random_uid;

use crate::{
    wavefront_auxiliary_bindings, AccumulationRecord, AoRecord, RadiancePackedData, RayPackedData,
    ReservoirRecord, WAVEFRONT_DIRECT_ACCUMULATOR_ID, WAVEFRONT_RESERVOIR_ID, WAVEFRONT_SCENE_ID,
};

pub const COMPUTE_WAVEFRONT_VISIBILITY_PIPELINE: &str =
    "pipelines/ComputeWavefrontVisibility.compute_pipeline";
pub const COMPUTE_WAVEFRONT_VISIBILITY_NAME: &str = "ComputeWavefrontVisibilityPass";

pub struct ComputeWavefrontVisibilityPass {
    compute_pass: Resource<ComputePass>,
    binding_data: BindingData,
    constant_data: ConstantDataRw,
    scene_data: GPUVector<u32>,
    gbuffer_world: GPUVector<RayPackedData>,
    gbuffer_material: GPUVector<RadiancePackedData>,
    reservoirs: GPUVector<ReservoirRecord>,
    direct_accumulator: GPUVector<AccumulationRecord>,
    ao_state: GPUVector<AoRecord>,
    dimensions: (u32, u32),
}

unsafe impl Send for ComputeWavefrontVisibilityPass {}
unsafe impl Sync for ComputeWavefrontVisibilityPass {}

impl Pass for ComputeWavefrontVisibilityPass {
    fn name(&self) -> &str {
        COMPUTE_WAVEFRONT_VISIBILITY_NAME
    }
    fn static_name() -> &'static str {
        COMPUTE_WAVEFRONT_VISIBILITY_NAME
    }
    fn is_active(&self, _render_context: &RenderContext) -> bool {
        !self.scene_data.read().unwrap().is_empty()
            && !self.gbuffer_world.read().unwrap().is_empty()
            && !self.gbuffer_material.read().unwrap().is_empty()
            && !self.reservoirs.read().unwrap().is_empty()
            && !self.direct_accumulator.read().unwrap().is_empty()
            && !self.ao_state.read().unwrap().is_empty()
    }
    fn create(context: &ContextRc, render_context: &RenderContextRc) -> Self {
        let data = ComputePassData {
            name: COMPUTE_WAVEFRONT_VISIBILITY_NAME.to_string(),
            pipelines: vec![PathBuf::from(COMPUTE_WAVEFRONT_VISIBILITY_PIPELINE)],
        };
        Self {
            compute_pass: ComputePass::new_resource(
                context.shared_data(),
                context.message_hub(),
                generate_random_uid(),
                &data,
                None,
            ),
            binding_data: BindingData::new(render_context, COMPUTE_WAVEFRONT_VISIBILITY_NAME),
            constant_data: render_context.global_buffers().constant_data.clone(),
            scene_data: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_SCENE_ID),
            gbuffer_world: render_context.global_buffers().vector::<RayPackedData>(),
            gbuffer_material: render_context
                .global_buffers()
                .vector::<RadiancePackedData>(),
            reservoirs: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_RESERVOIR_ID),
            direct_accumulator: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_DIRECT_ACCUMULATOR_ID),
            ao_state: render_context
                .global_buffers()
                .vector_with_id(wavefront_auxiliary_bindings().ao_state),
            dimensions: (0, 0),
        }
    }
    fn init(&mut self, render_context: &RenderContext) {
        if !self.is_active(render_context)
            || self.gbuffer_world.read().unwrap().is_empty()
            || self.gbuffer_material.read().unwrap().is_empty()
        {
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
            &mut *self.gbuffer_world.write().unwrap(),
            Some("GBuffer World"),
            BindingInfo {
                group_index: 1,
                binding_index: 0,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.gbuffer_material.write().unwrap(),
            Some("GBuffer Material"),
            BindingInfo {
                group_index: 1,
                binding_index: 1,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.reservoirs.write().unwrap(),
            Some("Direct Reservoirs"),
            BindingInfo {
                group_index: 1,
                binding_index: 2,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.direct_accumulator.write().unwrap(),
            Some("Direct Accumulator"),
            BindingInfo {
                group_index: 1,
                binding_index: 3,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.ao_state.write().unwrap(),
            Some("AO State"),
            BindingInfo {
                group_index: 1,
                binding_index: 4,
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
        self.set_dimensions(dimensions.render_dimensions());
    }

    fn update(
        &mut self,
        render_context: &RenderContext,
        _surface_view: &TextureView,
        command_buffer: &mut CommandBuffer,
    ) {
        if self.reservoirs.read().unwrap().is_empty() {
            return;
        }
        self.compute_pass.get().dispatch(
            render_context,
            &mut self.binding_data,
            command_buffer,
            self.dimensions.0.div_ceil(8),
            self.dimensions.1.div_ceil(8),
            1,
        );
    }
}
impl ComputeWavefrontVisibilityPass {
    pub fn set_dimensions(&mut self, dimensions: (u32, u32)) -> &mut Self {
        self.dimensions = dimensions;
        self
    }
}
