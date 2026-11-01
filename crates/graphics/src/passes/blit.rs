use std::path::PathBuf;

use inox_render::{
    AsBinding, BindingData, BindingFlags, BindingInfo, CommandBuffer, Pass, RenderContext,
    RenderContextRc, RenderPass, RenderPassBeginData, RenderPassData, RenderTarget, ShaderStage,
    StoreOperation, TextureId, TextureView, NUM_FRAMES_OF_HISTORY,
};

use inox_core::ContextRc;
use inox_resources::{DataTypeResource, Resource, ResourceTrait};
use inox_uid::{generate_random_uid, INVALID_UID};

pub const BLIT_PIPELINE: &str = "pipelines/Blit.render_pipeline";
pub const BLIT_PASS_NAME: &str = "BlitPass";

#[cfg(not(target_arch = "wasm32"))]
fn trace_blit_result(result: &str, completed_target: Option<usize>, source_index: Option<usize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SKIPPED_COUNT: AtomicUsize = AtomicUsize::new(0);
    static DRAWN_COUNT: AtomicUsize = AtomicUsize::new(0);
    let trace_count = if result == "drawn" {
        DRAWN_COUNT.fetch_add(1, Ordering::Relaxed)
    } else {
        SKIPPED_COUNT.fetch_add(1, Ordering::Relaxed)
    };
    let trace_limit = if result == "drawn" { 1 } else { 3 };
    if trace_count < trace_limit {
        eprintln!(
            "INOX_TRACE_RENDER_BLIT result={} completed_target={:?} source_index={:?}",
            result, completed_target, source_index
        );
    }
}

#[cfg(target_arch = "wasm32")]
fn trace_blit_result(
    _result: &str,
    _completed_target: Option<usize>,
    _source_index: Option<usize>,
) {
}

#[doc(hidden)]
pub fn source_index_for_published_target(
    source_textures: &[TextureId; NUM_FRAMES_OF_HISTORY],
    published_target: Option<TextureId>,
) -> Option<usize> {
    let published_target = published_target?;
    source_textures
        .iter()
        .position(|source| *source == published_target)
}

pub struct BlitPass {
    render_pass: Resource<RenderPass>,
    binding_data: BindingData,
    source_textures: [TextureId; NUM_FRAMES_OF_HISTORY],
    output_is_srgb: u32,
}
unsafe impl Send for BlitPass {}
unsafe impl Sync for BlitPass {}

impl Pass for BlitPass {
    fn name(&self) -> &str {
        BLIT_PASS_NAME
    }
    fn static_name() -> &'static str {
        BLIT_PASS_NAME
    }
    fn is_active(&self, _render_context: &RenderContext) -> bool {
        true
    }
    fn create(context: &ContextRc, render_context: &RenderContextRc) -> Self
    where
        Self: Sized,
    {
        inox_profiler::scoped_profile!("blit_pass::create");

        let data = RenderPassData {
            name: BLIT_PASS_NAME.to_string(),
            store_color: StoreOperation::Store,
            store_depth: StoreOperation::Store,
            render_target: RenderTarget::Screen,
            pipeline: PathBuf::from(BLIT_PIPELINE),
            ..Default::default()
        };

        Self {
            render_pass: RenderPass::new_resource(
                context.shared_data(),
                context.message_hub(),
                generate_random_uid(),
                &data,
                None,
            ),
            binding_data: BindingData::new(render_context, BLIT_PASS_NAME),
            source_textures: [INVALID_UID; NUM_FRAMES_OF_HISTORY],
            output_is_srgb: u32::from(
                render_context
                    .webgpu
                    .config
                    .read()
                    .unwrap()
                    .format
                    .has_srgb_suffix(),
            ),
        }
    }
    fn init(&mut self, render_context: &RenderContext) {
        if self.source_textures.iter().any(|v| v.is_nil()) {
            return;
        }

        inox_profiler::scoped_profile!("blit_pass::init");

        let mut pass = self.render_pass.get_mut();

        self.binding_data.add_texture(
            &self.source_textures[0],
            0,
            BindingInfo {
                group_index: 0,
                binding_index: 0,
                stage: ShaderStage::Fragment,
                ..Default::default()
            },
        );
        self.binding_data.add_buffer(
            &mut self.output_is_srgb,
            Some("Blit output encoding"),
            BindingInfo {
                group_index: 0,
                binding_index: 1,
                stage: ShaderStage::Fragment,
                flags: BindingFlags::Uniform | BindingFlags::Read,
                ..Default::default()
            },
        );

        pass.init(render_context, &mut self.binding_data, None, None);
    }
    fn update(
        &mut self,
        render_context: &RenderContext,
        surface_view: &TextureView,
        command_buffer: &mut CommandBuffer,
    ) {
        if self.source_textures.iter().any(|v| v.is_nil()) {
            trace_blit_result("missing_source_history", None, None);
            return;
        }

        inox_profiler::scoped_profile!("blit_pass::update");

        let output_is_srgb = u32::from(
            render_context
                .webgpu
                .config
                .read()
                .unwrap()
                .format
                .has_srgb_suffix(),
        );
        if self.output_is_srgb != output_is_srgb {
            self.output_is_srgb = output_is_srgb;
            self.output_is_srgb.mark_as_dirty(render_context);
        }

        let Some(completed_target) = render_context.completed_frame_target() else {
            trace_blit_result("no_completed_finalize_target", None, None);
            return;
        };
        let completed_texture = render_context.render_target_id(completed_target);
        let Some(source_index) =
            source_index_for_published_target(&self.source_textures, Some(completed_texture))
        else {
            trace_blit_result(
                "completed_target_not_in_history",
                Some(completed_target),
                None,
            );
            return;
        };
        self.binding_data.add_texture(
            &self.source_textures[source_index],
            0,
            BindingInfo {
                group_index: 0,
                binding_index: 0,
                stage: ShaderStage::Fragment,
                ..Default::default()
            },
        );

        let pass = self.render_pass.get();
        let pipeline = pass.pipeline().get();
        if !pipeline.is_initialized() {
            trace_blit_result(
                "pipeline_uninitialized",
                Some(completed_target),
                Some(source_index),
            );
            return;
        }
        let frame_serial = render_context
            .global_buffers()
            .constant_data
            .read()
            .unwrap()
            .frame_serial();
        let buffers = render_context.buffers();
        let render_targets = render_context.texture_handler().render_targets();

        let render_pass_begin_data = RenderPassBeginData {
            render_core_context: &render_context.webgpu,
            buffers: &buffers,
            render_targets: render_targets.as_slice(),
            surface_view,
            command_buffer,
        };
        #[allow(unused_mut)]
        let mut render_pass = pass.begin(&mut self.binding_data, &pipeline, render_pass_begin_data);
        {
            inox_profiler::gpu_scoped_profile!(
                &mut render_pass,
                &render_context.webgpu.device,
                "blit_pass",
            );
            pass.draw(render_context, render_pass, 0..3, 0..1);
            render_context.record_blit_output(completed_target, source_index, frame_serial);
            trace_blit_result("drawn", Some(completed_target), Some(source_index));
        }
    }
}

impl BlitPass {
    pub fn set_sources(&mut self, texture_ids: [&TextureId; NUM_FRAMES_OF_HISTORY]) -> &mut Self {
        texture_ids.iter().enumerate().for_each(|(i, &id)| {
            self.source_textures[i] = *id;
        });
        self
    }
}
