use std::path::PathBuf;

use inox_core::ContextRc;
use inox_render::{
    AsBinding, BindingData, BindingFlags, BindingInfo, CommandBuffer, ComputePass, ComputePassData,
    ConstantDataRw, FrameDimensions, GPUBuffer, GPUTexture, GPUVector, Pass, RenderContext,
    RenderContextRc, SamplerType, ShaderStage, TextureView,
};
use inox_resources::{DataTypeResource, Resource, ResourceTrait};
use inox_uid::generate_random_uid;

use crate::{
    AccumulationRecord, WavefrontSurfaceRecord, WAVEFRONT_DENOISE_HISTORY_ID,
    WAVEFRONT_FINAL_ACCUMULATOR_ID, WAVEFRONT_SCENE_ID, WAVEFRONT_SURFACE_RECORDS_ID,
};

pub const COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_PIPELINE: &str =
    "pipelines/ComputeWavefrontLowStoragePath.compute_pipeline";
pub const COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_NAME: &str = "ComputeWavefrontLowStoragePathPass";

pub struct ComputeWavefrontLowStoragePathPass {
    compute_pass: Resource<ComputePass>,
    binding_data: BindingData,
    constant_data: ConstantDataRw,
    scene_data: GPUVector<u32>,
    textures: GPUBuffer<GPUTexture>,
    surface_records: GPUVector<WavefrontSurfaceRecord>,
    history_accumulator: GPUVector<AccumulationRecord>,
    final_accumulator: GPUVector<AccumulationRecord>,
    dimensions: (u32, u32),
    scene_valid: bool,
    initialized: bool,
}

unsafe impl Send for ComputeWavefrontLowStoragePathPass {}
unsafe impl Sync for ComputeWavefrontLowStoragePathPass {}

impl Pass for ComputeWavefrontLowStoragePathPass {
    fn name(&self) -> &str {
        COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_NAME
    }

    fn static_name() -> &'static str {
        COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_NAME
    }

    fn is_active(&self, render_context: &RenderContext) -> bool {
        self.dimensions.0 > 0
            && self.dimensions.1 > 0
            && self.scene_valid
            && self.initialized
            && !render_context.texture_handler().textures_atlas().is_empty()
    }

    fn should_init(&self, _render_context: &RenderContext) -> bool {
        self.dimensions.0 > 0 && self.dimensions.1 > 0 && (!self.scene_valid || !self.initialized)
    }

    fn create(context: &ContextRc, render_context: &RenderContextRc) -> Self {
        let data = ComputePassData {
            name: COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_NAME.to_string(),
            pipelines: vec![PathBuf::from(COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_PIPELINE)],
        };
        Self {
            compute_pass: ComputePass::new_resource(
                context.shared_data(),
                context.message_hub(),
                generate_random_uid(),
                &data,
                None,
            ),
            binding_data: BindingData::new(render_context, COMPUTE_WAVEFRONT_LOW_STORAGE_PATH_NAME),
            constant_data: render_context.global_buffers().constant_data.clone(),
            scene_data: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_SCENE_ID),
            textures: render_context.global_buffers().buffer::<GPUTexture>(),
            surface_records: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_SURFACE_RECORDS_ID),
            history_accumulator: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_DENOISE_HISTORY_ID),
            final_accumulator: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_FINAL_ACCUMULATOR_ID),
            dimensions: (0, 0),
            scene_valid: false,
            initialized: false,
        }
    }

    fn init(&mut self, render_context: &RenderContext) {
        self.scene_valid = false;
        self.initialized = false;
        if self.surface_records.read().unwrap().is_empty()
            || self.history_accumulator.read().unwrap().is_empty()
            || self.final_accumulator.read().unwrap().is_empty()
            || render_context.texture_handler().textures_atlas().is_empty()
        {
            return;
        }
        let packed_scene = render_context.global_buffers().packed_scene_data();
        if let Err(error) = packed_scene.validate() {
            eprintln!("Skipping invalid packed scene upload: {error}");
            return;
        }
        if packed_scene.words().len() <= std::mem::size_of::<inox_render::PackedSceneHeader>() / 4 {
            return;
        }
        {
            let mut scene = self.scene_data.write().unwrap();
            if scene.as_slice() != packed_scene.words() {
                *scene = packed_scene.words().to_vec();
                render_context.mark_as_dirty(scene.buffer_id());
            }
            render_context.update_buffer(&mut *scene);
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
            &mut *self.surface_records.write().unwrap(),
            Some("Low-storage Surface Records"),
            BindingInfo {
                group_index: 1,
                binding_index: 0,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.history_accumulator.write().unwrap(),
            Some("Denoiser History"),
            BindingInfo {
                group_index: 1,
                binding_index: 1,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.final_accumulator.write().unwrap(),
            Some("Final Accumulator"),
            BindingInfo {
                group_index: 1,
                binding_index: 2,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.textures.write().unwrap(),
            Some("Textures"),
            BindingInfo {
                group_index: 1,
                binding_index: 3,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Uniform | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data
            .add_default_sampler(
                BindingInfo {
                    group_index: 2,
                    binding_index: 0,
                    stage: ShaderStage::Compute,
                    ..Default::default()
                },
                SamplerType::Unfiltered,
            )
            .add_material_textures(BindingInfo {
                group_index: 2,
                binding_index: 1,
                stage: ShaderStage::Compute,
                ..Default::default()
            });
        self.compute_pass
            .get_mut()
            .init(render_context, &mut self.binding_data, None);
        self.initialized = self.compute_pass.get().is_initialized();
        self.scene_valid = self.initialized;
    }

    fn resize(&mut self, dimensions: FrameDimensions) {
        self.set_dimensions(dimensions.render_dimensions());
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

impl ComputeWavefrontLowStoragePathPass {
    pub fn set_dimensions(&mut self, dimensions: (u32, u32)) -> &mut Self {
        self.dimensions = dimensions;
        let pixels = (dimensions.0 as usize).saturating_mul(dimensions.1 as usize);
        self.surface_records
            .write()
            .unwrap()
            .resize(pixels, WavefrontSurfaceRecord::default());
        self.history_accumulator
            .write()
            .unwrap()
            .resize(pixels, AccumulationRecord::default());
        self.final_accumulator
            .write()
            .unwrap()
            .resize(pixels, AccumulationRecord::default());
        self
    }
}
