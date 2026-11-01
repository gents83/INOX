use inox_core::{
    implement_unique_system_uid, ContextRc, JobHandlerRw, JobHandlerTrait, JobPriority, Phases,
    System, SystemUID,
};
use inox_messenger::Listener;
use inox_resources::{
    ConfigBase, ConfigEvent, Handle, OnCreateData, SerializableResource, SharedDataRc,
};
use inox_serialize::{read_from_file, SerializationType};

use crate::{
    RenderContextRc, RendererState, Texture, ENV_MAP_UID, LUT_PBR_CHARLIE_UID, LUT_PBR_GGX_UID,
};

use super::config::Config;

pub const RENDERING_PHASE: &str = "RENDERING_PHASE";

pub struct RenderingSystem {
    config: Config,
    listener: Listener,
    shared_data: SharedDataRc,
    render_context: RenderContextRc,
    job_handler: JobHandlerRw,
    pbr_lut_charlie: Handle<Texture>,
    pbr_lut_ggx: Handle<Texture>,
    env_map: Handle<Texture>,
}

impl RenderingSystem {
    pub fn new(render_context: &RenderContextRc, context: &ContextRc) -> Self {
        let listener = Listener::new(context.message_hub());
        Self {
            render_context: render_context.clone(),
            config: Config::default(),
            shared_data: context.shared_data().clone(),
            listener,
            job_handler: context.job_handler().clone(),
            pbr_lut_charlie: None,
            pbr_lut_ggx: None,
            env_map: None,
        }
    }
}

unsafe impl Send for RenderingSystem {}
unsafe impl Sync for RenderingSystem {}

implement_unique_system_uid!(RenderingSystem);

impl System for RenderingSystem {
    fn read_config(&mut self, plugin_name: &str) {
        self.listener.register::<ConfigEvent<Config>>();
        let message_hub = self.listener.message_hub().clone();
        let filename = self.config.get_filename().to_string();
        read_from_file(
            self.config.get_filepath(plugin_name).as_path(),
            SerializationType::Json,
            Box::new(move |data: Config| {
                message_hub.send_event(ConfigEvent::Loaded(filename.clone(), data));
            }),
        );
    }
    fn should_run_when_not_focused(&self) -> bool {
        false
    }
    fn init(&mut self) {
        self.listener.register::<ConfigEvent<Config>>();
    }

    fn run(&mut self) -> bool {
        self.listener
            .process_messages(|e: &ConfigEvent<Config>| match e {
                ConfigEvent::Loaded(filename, config) => {
                    inox_profiler::scoped_profile!("Processing ConfigEvent");
                    if filename == self.config.get_filename() {
                        self.config = config.clone();

                        self.pbr_lut_charlie = Some(Texture::request_load(
                            &self.shared_data,
                            self.listener.message_hub(),
                            &config.lut_pbr_charlie,
                            OnCreateData::create(|t: &mut Texture| {
                                t.mark_as_LUT(&LUT_PBR_CHARLIE_UID);
                            }),
                        ));
                        self.pbr_lut_ggx = Some(Texture::request_load(
                            &self.shared_data,
                            self.listener.message_hub(),
                            &config.lut_pbr_ggx,
                            OnCreateData::create(|t: &mut Texture| {
                                t.mark_as_LUT(&LUT_PBR_GGX_UID);
                            }),
                        ));
                        self.env_map = Some(Texture::request_load(
                            &self.shared_data,
                            self.listener.message_hub(),
                            &config.env_map,
                            OnCreateData::create(|t: &mut Texture| {
                                t.mark_as_LUT(&ENV_MAP_UID);
                            }),
                        ));
                    }
                }
            });

        let state = self.render_context.state();
        if state != RendererState::Prepared {
            return true;
        }

        self.render_context.change_state(RendererState::Drawing);

        let render_context = self.render_context.clone();
        if let Err(error) = self.job_handler.add_phase_job(
            Phases::EndFrame,
            &Self::system_id(),
            "Render Draw",
            JobPriority::High,
            &[],
            move || {
                render_context.submit_command_buffer();
                render_context.change_state(RendererState::Submitted);
                if render_context.present() {
                    static TRACE_COUNT: std::sync::atomic::AtomicUsize =
                        std::sync::atomic::AtomicUsize::new(0);
                    let presented_frame =
                        TRACE_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if presented_frame < 3 {
                        eprintln!("INOX_TRACE_RENDER_PRESENTED frame={}", presented_frame + 1);
                    }
                } else {
                    static SKIPPED_TRACE_COUNT: std::sync::atomic::AtomicUsize =
                        std::sync::atomic::AtomicUsize::new(0);
                    let skipped_frame =
                        SKIPPED_TRACE_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if skipped_frame < 3 {
                        eprintln!(
                            "INOX_TRACE_RENDER_NOT_PRESENTED frame={} reason=no_acquired_surface",
                            skipped_frame + 1
                        );
                    }
                }
            },
        ) {
            eprintln!("could not schedule render submission: {error}");
            return false;
        }
        true
    }

    fn uninit(&mut self) {
        self.listener.unregister::<ConfigEvent<Config>>();
    }
}
