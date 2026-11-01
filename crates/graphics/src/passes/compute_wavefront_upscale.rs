use std::path::PathBuf;

use inox_core::ContextRc;
use inox_render::{
    AsBinding, BindingData, BindingFlags, BindingInfo, CommandBuffer, ComputePass, ComputePassData,
    ConstantDataRw, FrameDimensions, GPUVector, Pass, RenderContext, RenderContextRc, ShaderStage,
    TextureView, AREA_REDUCTION_CHUNK_SIZE,
};
use inox_resources::{DataTypeResource, Resource};
use inox_uid::generate_random_uid;

use crate::{
    AccumulationRecord, WAVEFRONT_FINAL_ACCUMULATOR_ID, WAVEFRONT_UPSCALED_ACCUMULATOR_ID,
};

pub const COMPUTE_WAVEFRONT_UPSCALE_PIPELINE: &str =
    "pipelines/ComputeWavefrontUpscale.compute_pipeline";
pub const COMPUTE_WAVEFRONT_UPSCALE_NAME: &str = "ComputeWavefrontUpscalePass";

const AREA_MODE_OUTPUT: u32 = 0;
const AREA_MODE_PARTIALS: u32 = 1;
const AREA_MODE_REDUCE: u32 = 2;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct AreaPartial {
    radiance_and_weight: [f32; 4],
    first_and_second_moment: [f32; 2],
    total_weight: f32,
    _padding: u32,
}

inox_render::declare_as_binding!(AreaPartial);

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct AreaReductionParams {
    mode: u32,
    input_partials_per_pixel: u32,
    output_partials_per_pixel: u32,
    input_scratch_index: u32,
    output_scratch_index: u32,
    staged_area_filter: u32,
    _padding: [u32; 2],
}

inox_render::declare_as_binding!(AreaReductionParams);

pub struct ComputeWavefrontUpscalePass {
    compute_pass: Resource<ComputePass>,
    binding_data: BindingData,
    constant_data: ConstantDataRw,
    source: GPUVector<AccumulationRecord>,
    destination: GPUVector<AccumulationRecord>,
    area_scratch: [GPUVector<AreaPartial>; 2],
    area_reduction_params: AreaReductionParams,
    area_reduction_params_staging: GPUVector<AreaReductionParams>,
    render_dimensions: (u32, u32),
    output_dimensions: (u32, u32),
}

unsafe impl Send for ComputeWavefrontUpscalePass {}
unsafe impl Sync for ComputeWavefrontUpscalePass {}

impl Pass for ComputeWavefrontUpscalePass {
    fn name(&self) -> &str {
        COMPUTE_WAVEFRONT_UPSCALE_NAME
    }
    fn static_name() -> &'static str {
        COMPUTE_WAVEFRONT_UPSCALE_NAME
    }
    fn is_active(&self, _render_context: &RenderContext) -> bool {
        self.render_dimensions.0 > 0
            && self.render_dimensions.1 > 0
            && self.output_dimensions.0 > 0
            && self.output_dimensions.1 > 0
            && !self.source.read().unwrap().is_empty()
            && !self.destination.read().unwrap().is_empty()
            && self
                .area_scratch
                .iter()
                .all(|scratch| !scratch.read().unwrap().is_empty())
    }
    fn create(context: &ContextRc, render_context: &RenderContextRc) -> Self {
        let data = ComputePassData {
            name: COMPUTE_WAVEFRONT_UPSCALE_NAME.to_string(),
            pipelines: vec![PathBuf::from(COMPUTE_WAVEFRONT_UPSCALE_PIPELINE)],
        };
        let mut pass = Self {
            compute_pass: ComputePass::new_resource(
                context.shared_data(),
                context.message_hub(),
                generate_random_uid(),
                &data,
                None,
            ),
            binding_data: BindingData::new(render_context, COMPUTE_WAVEFRONT_UPSCALE_NAME),
            constant_data: render_context.global_buffers().constant_data.clone(),
            source: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_FINAL_ACCUMULATOR_ID),
            destination: render_context
                .global_buffers()
                .vector_with_id(WAVEFRONT_UPSCALED_ACCUMULATOR_ID),
            area_scratch: [
                render_context
                    .global_buffers()
                    .vector_with_id(generate_random_uid()),
                render_context
                    .global_buffers()
                    .vector_with_id(generate_random_uid()),
            ],
            area_reduction_params: AreaReductionParams::default(),
            area_reduction_params_staging: render_context
                .global_buffers()
                .vector_with_id(generate_random_uid()),
            render_dimensions: (0, 0),
            output_dimensions: (0, 0),
        };
        pass.set_dimensions(render_context.frame_dimensions());
        pass
    }
    fn init(&mut self, render_context: &RenderContext) {
        if !self.is_active(render_context) {
            return;
        }
        let parameter_count = max_area_reduction_parameter_count();
        {
            let mut parameters = self.area_reduction_params_staging.write().unwrap();
            parameters.resize(parameter_count, AreaReductionParams::default());
            render_context.update_buffer(&mut *parameters);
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
            &mut *self.source.write().unwrap(),
            Some("Final Accumulator"),
            BindingInfo {
                group_index: 0,
                binding_index: 1,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut *self.destination.write().unwrap(),
            Some("Upscaled Accumulator"),
            BindingInfo {
                group_index: 0,
                binding_index: 2,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                ..Default::default()
            },
        );
        for (index, scratch) in self.area_scratch.iter().enumerate() {
            self.binding_data.add_buffer(
                &mut *scratch.write().unwrap(),
                Some(if index == 0 {
                    "Upscale Area Scratch A"
                } else {
                    "Upscale Area Scratch B"
                }),
                BindingInfo {
                    group_index: 0,
                    binding_index: 3 + index,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                    ..Default::default()
                },
            );
        }
        self.binding_data.add_buffer(
            &mut self.area_reduction_params,
            Some("Upscale Area Reduction Parameters"),
            BindingInfo {
                group_index: 0,
                binding_index: 5,
                stage: ShaderStage::Compute,
                flags: BindingFlags::Uniform | BindingFlags::Read,
                ..Default::default()
            },
        );
        self.compute_pass
            .get_mut()
            .init(render_context, &mut self.binding_data, None);
    }
    fn resize(&mut self, dimensions: FrameDimensions) {
        self.set_dimensions(dimensions);
    }

    fn update(
        &mut self,
        render_context: &RenderContext,
        _surface_view: &TextureView,
        command_buffer: &mut CommandBuffer,
    ) {
        if self.destination.read().unwrap().is_empty() {
            return;
        }

        let dimensions = render_context.frame_dimensions();
        let requirements = dimensions
            .upscale_storage_requirements()
            .expect("validated frame dimensions must have representable upscale storage");
        let content_pixel_count = requirements.content_pixel_count;
        let mut final_scratch_index = 0;
        let staged_area_filter = requirements.partials_per_pixel > 0;
        let mut dispatches = Vec::with_capacity(max_area_reduction_parameter_count());

        if staged_area_filter {
            dispatches.push((
                AreaReductionParams {
                    mode: AREA_MODE_PARTIALS,
                    output_partials_per_pixel: requirements.partials_per_pixel,
                    output_scratch_index: 0,
                    staged_area_filter: 1,
                    ..Default::default()
                },
                [
                    requirements.partials_per_pixel.div_ceil(8),
                    content_pixel_count.div_ceil(8),
                    1,
                ],
            ));

            let mut input_partials = requirements.partials_per_pixel;
            let mut input_scratch_index = 0;
            while input_partials > 1 {
                let output_partials = input_partials.div_ceil(AREA_REDUCTION_CHUNK_SIZE);
                let output_scratch_index = 1 - input_scratch_index;
                dispatches.push((
                    AreaReductionParams {
                        mode: AREA_MODE_REDUCE,
                        input_partials_per_pixel: input_partials,
                        output_partials_per_pixel: output_partials,
                        input_scratch_index,
                        output_scratch_index,
                        staged_area_filter: 1,
                        ..Default::default()
                    },
                    [
                        output_partials.div_ceil(8),
                        content_pixel_count.div_ceil(8),
                        1,
                    ],
                ));
                input_partials = output_partials;
                input_scratch_index = output_scratch_index;
            }
            final_scratch_index = input_scratch_index;
        }

        dispatches.push((
            AreaReductionParams {
                mode: AREA_MODE_OUTPUT,
                input_scratch_index: final_scratch_index,
                output_partials_per_pixel: 1,
                staged_area_filter: u32::from(staged_area_filter),
                ..Default::default()
            },
            [
                self.output_dimensions.0.div_ceil(8),
                self.output_dimensions.1.div_ceil(8),
                1,
            ],
        ));

        let parameters = dispatches
            .iter()
            .map(|(params, _)| *params)
            .collect::<Vec<_>>();
        {
            let mut parameter_staging = self.area_reduction_params_staging.write().unwrap();
            parameter_staging[..parameters.len()].copy_from_slice(&parameters);
            render_context.update_buffer(&mut *parameter_staging);
        }

        for (dispatch_index, (_, workgroups)) in dispatches.iter().enumerate() {
            self.copy_area_reduction_params(render_context, command_buffer, dispatch_index);
            self.compute_pass.get().dispatch(
                render_context,
                &mut self.binding_data,
                command_buffer,
                workgroups[0],
                workgroups[1],
                workgroups[2],
            );
        }
    }
}

impl ComputeWavefrontUpscalePass {
    fn copy_area_reduction_params(
        &self,
        render_context: &RenderContext,
        command_buffer: &mut CommandBuffer,
        parameter_index: usize,
    ) {
        let parameter_staging = self.area_reduction_params_staging.read().unwrap();
        let buffers = render_context.buffers();
        let staging_buffer = buffers
            .get(&parameter_staging.buffer_id())
            .and_then(|buffer| buffer.gpu_buffer())
            .expect("area-reduction parameter staging must be uploaded before dispatch");
        let parameter_buffer = buffers
            .get(&self.area_reduction_params.buffer_id())
            .and_then(|buffer| buffer.gpu_buffer())
            .expect("area-reduction uniform buffer must be bound before dispatch");
        let parameter_size = std::mem::size_of::<AreaReductionParams>() as u64;
        command_buffer.encoder.copy_buffer_to_buffer(
            staging_buffer,
            parameter_index as u64 * parameter_size,
            parameter_buffer,
            0,
            parameter_size,
        );
    }

    pub fn set_dimensions(&mut self, dimensions: FrameDimensions) -> &mut Self {
        self.render_dimensions = dimensions.render_dimensions();
        self.output_dimensions = (dimensions.surface.width, dimensions.surface.height);
        let requirements = dimensions
            .upscale_storage_requirements()
            .expect("surface dimensions must fit checked upscale-storage arithmetic");
        let output_pixels = dimensions
            .storage_pixel_count()
            .expect("surface pixel count must fit checked arithmetic")
            as usize;
        let scratch_records = usize::try_from(requirements.area_scratch_records)
            .expect("upscale area scratch size must fit addressable memory");
        let mut dirty_buffers = Vec::with_capacity(3);

        {
            let mut destination = self.destination.write().unwrap();
            if destination.len() != output_pixels {
                destination.resize(output_pixels, AccumulationRecord::default());
                dirty_buffers.push(destination.buffer_id());
            }
        }
        for scratch in &self.area_scratch {
            let mut scratch = scratch.write().unwrap();
            if scratch.len() != scratch_records {
                scratch.resize(scratch_records, AreaPartial::default());
                dirty_buffers.push(scratch.buffer_id());
            }
        }
        for buffer_id in dirty_buffers {
            self.binding_data.mark_buffer_as_dirty(buffer_id);
        }
        self
    }
}

fn max_area_reduction_parameter_count() -> usize {
    let requirements = FrameDimensions::new(1, 1)
        .expect("1x1 frame dimensions must be valid")
        .upscale_storage_requirements()
        .expect("fixed source upscale storage must fit checked arithmetic");
    let mut partials = requirements.partials_per_pixel;
    let mut parameter_count = 2;
    while partials > 1 {
        partials = partials.div_ceil(AREA_REDUCTION_CHUNK_SIZE);
        parameter_count += 1;
    }
    parameter_count
}
