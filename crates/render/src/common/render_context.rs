use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, RwLock, RwLockReadGuard, RwLockWriteGuard,
    },
};

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::AtomicBool;

#[cfg(not(target_arch = "wasm32"))]
use futures::executor::block_on;

use inox_core::ContextRc;
use inox_messenger::MessageHubRc;
use inox_platform::Handle;
use inox_resources::{Resource, ResourceTrait, SharedDataRc};

use crate::{
    platform::{negotiate_gpu_requirements_with_class, setup_env, RenderCapabilities},
    AsBinding, BindingDataBuffer, BindingDataBufferRc, BufferId, BufferRef, ComputePipeline,
    FrameDimensions, FrameResizeError, GlobalBuffers, Material, Pass, RenderPass, RenderPipeline,
    RenderTargetResolution, Texture, TextureFormat, TextureHandler, TextureHandlerRc, TextureId,
    TextureUsage, DEFAULT_HEIGHT, DEFAULT_WIDTH,
};

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(message: &str);
}

#[cfg(target_arch = "wasm32")]
fn signal_browser_smoke_value(name: &str, value: &str) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let key = wasm_bindgen::JsValue::from_str(&format!("__inox_smoke_{name}"));
    let value = wasm_bindgen::JsValue::from_str(value);
    let _ = js_sys::Reflect::set(window.as_ref(), &key, &value);
}

#[cfg(target_arch = "wasm32")]
fn signal_browser_smoke(name: &str) {
    signal_browser_smoke_value(name, "true");
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn report_browser_smoke_failure(stage: &str, error: &str) {
    let detail = format!("{stage}: {error}");
    signal_browser_smoke_value("error", &detail);
    console_error(&detail);
}

#[cfg(not(target_arch = "wasm32"))]
pub fn signal_browser_smoke_marker(_name: &str, _value: &str) {}

#[cfg(target_arch = "wasm32")]
pub fn signal_browser_smoke_marker(name: &str, value: &str) {
    signal_browser_smoke_value(name, value);
}

const USE_FORCED_VULKAN: bool = false;
const USE_FORCED_DX12: bool = false;

#[derive(PartialEq, Eq, Copy, Clone)]
pub enum RendererState {
    Preparing,
    Prepared,
    Drawing,
    Submitted,
    Rendered,
}

pub struct CommandBuffer {
    pub encoder: wgpu::CommandEncoder,
}

pub struct WebGpuContext {
    pub instance: wgpu::Instance,
    pub surface: Option<wgpu::Surface<'static>>,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub config: RwLock<wgpu::SurfaceConfiguration>,
}

pub type WebGpuContextRc = Arc<WebGpuContext>;

impl WebGpuContext {
    pub fn new_command_buffer(&self) -> CommandBuffer {
        inox_profiler::scoped_profile!("render_context::new_command_buffer");
        CommandBuffer {
            encoder: self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("Command Encoder"),
                }),
        }
    }
    pub fn submit(&self, command_buffer: CommandBuffer) {
        inox_profiler::scoped_profile!("render_context::submit");
        let command_buffer = command_buffer.encoder.finish();
        self.queue.submit(std::iter::once(command_buffer));
        #[cfg(target_arch = "wasm32")]
        signal_browser_smoke("submit");
    }
    pub fn configure(&self) {
        inox_profiler::scoped_profile!("render_context::configure");
        if let Some(surface) = self.surface.as_ref() {
            surface.configure(&self.device, &self.config.read().unwrap());
        }
    }
}

struct SurfaceData {
    surface_texture: wgpu::SurfaceTexture,
    surface_view: crate::TextureView,
}

pub struct RenderContext {
    pub webgpu: WebGpuContextRc,
    global_buffers: GlobalBuffers,
    binding_data_buffer: BindingDataBufferRc,
    texture_handler: TextureHandlerRc,
    shared_data: SharedDataRc,
    message_hub: MessageHubRc,
    command_buffer: RwLock<Option<CommandBuffer>>,
    surface: RwLock<Option<SurfaceData>>,
    render_targets: RwLock<Vec<Resource<Texture>>>,
    mip_chain_targets: RwLock<HashSet<TextureId>>,
    render_extent_targets: RwLock<HashSet<TextureId>>,
    frame_dimensions: RwLock<FrameDimensions>,
    binding_generation: AtomicU64,
    completed_frame_target: AtomicUsize,
    state: RwLock<RendererState>,
    passes: RwLock<Vec<(Box<dyn Pass>, bool)>>,
    post_submit_callbacks: RwLock<Vec<PostSubmitCallback>>,
    #[cfg(not(target_arch = "wasm32"))]
    blit_output: RwLock<Option<(usize, usize, u32)>>,
    #[cfg(not(target_arch = "wasm32"))]
    surface_readback_pending: AtomicBool,
    #[cfg(not(target_arch = "wasm32"))]
    surface_readback_ready: AtomicBool,
    capabilities: RenderCapabilities,
}

pub type RenderContextRc = Arc<RenderContext>;
type PostSubmitCallback = Arc<dyn Fn(&RenderContext) + Send + Sync>;

fn validate_frame_storage_requirements(
    dimensions: FrameDimensions,
    capabilities: &RenderCapabilities,
) -> Result<(), FrameResizeError> {
    let requirements = dimensions
        .upscale_storage_requirements()
        .map_err(FrameResizeError::InvalidDimensions)?;
    for (resource, requested_bytes) in [
        ("upscaled accumulator", requirements.output_bytes),
        (
            "upscale area-reduction scratch buffer",
            requirements.area_scratch_bytes,
        ),
    ] {
        if requested_bytes > capabilities.max_storage_buffer_binding_size
            || requested_bytes > capabilities.max_buffer_size
        {
            return Err(FrameResizeError::StorageBufferLimitExceeded {
                surface_width: dimensions.surface.width,
                surface_height: dimensions.surface.height,
                resource,
                requested_bytes,
                max_storage_buffer_binding_size: capabilities.max_storage_buffer_binding_size,
                max_buffer_size: capabilities.max_buffer_size,
            });
        }
    }
    Ok(())
}

pub(crate) fn select_present_mode(
    supported_modes: &[wgpu::PresentMode],
    vsync_requested: bool,
) -> wgpu::PresentMode {
    let preferred_modes = if vsync_requested {
        [wgpu::PresentMode::AutoVsync, wgpu::PresentMode::Fifo]
    } else {
        [wgpu::PresentMode::Immediate, wgpu::PresentMode::AutoNoVsync]
    };

    preferred_modes
        .into_iter()
        .find(|mode| supported_modes.contains(mode))
        .or_else(|| supported_modes.first().copied())
        .unwrap_or(wgpu::PresentMode::Fifo)
}

pub(crate) fn surface_usage_for_readback(
    supported_usages: wgpu::TextureUsages,
    readback_requested: bool,
) -> wgpu::TextureUsages {
    let mut usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
    if readback_requested && supported_usages.contains(wgpu::TextureUsages::COPY_SRC) {
        usage |= wgpu::TextureUsages::COPY_SRC;
    }
    usage
}

pub(crate) fn surface_readback_due(
    completed_target: Option<usize>,
    frame_serial: u32,
    sample_target_reached: bool,
    blit_output: Option<(usize, usize, u32)>,
) -> bool {
    let Some(completed_target) = completed_target else {
        return false;
    };
    sample_target_reached
        && blit_output.is_some_and(|(blit_target, _source_index, blit_frame)| {
            blit_target == completed_target && blit_frame == frame_serial
        })
}

pub(crate) fn decode_surface_pixel(format: wgpu::TextureFormat, pixel: [u8; 4]) -> Option<[u8; 3]> {
    match format {
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => {
            Some([pixel[0], pixel[1], pixel[2]])
        }
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
            Some([pixel[2], pixel[1], pixel[0]])
        }
        _ => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn trace_surface_acquisition(result: &str) {
    static TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
    let frame = TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
    if frame < 3 {
        eprintln!(
            "INOX_TRACE_SURFACE_ACQUIRE attempt={} result={result}",
            frame + 1
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn trace_surface_presented(presented: bool) {
    static TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
    let frame = TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
    if frame < 3 {
        eprintln!(
            "INOX_TRACE_SURFACE_PRESENT attempt={} result={}",
            frame + 1,
            if presented {
                "presented"
            } else {
                "no_acquired_texture"
            }
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct SurfaceReadbackStats {
    width: u32,
    height: u32,
    mean_rgb: [f64; 3],
    near_white_fraction: f64,
    nonuniform: bool,
}

impl RenderContext {
    fn create_surface(instance: &wgpu::Instance, handle: Handle) -> wgpu::Surface<'static> {
        instance.create_surface(handle).unwrap()
    }

    pub fn state(&self) -> RendererState {
        *self.state.read().unwrap()
    }

    /// Clear the completed Finalize target for the frame currently being encoded.
    pub fn reset_completed_frame_target(&self) {
        self.completed_frame_target
            .store(usize::MAX, Ordering::Release);
    }

    /// Publish the render-context target completed by Finalize for this submission.
    pub fn publish_completed_frame_target(&self, target: usize) {
        self.completed_frame_target.store(target, Ordering::Release);
    }

    /// Return the target published by Finalize for the current submission, if any.
    pub fn completed_frame_target(&self) -> Option<usize> {
        match self.completed_frame_target.load(Ordering::Acquire) {
            usize::MAX => None,
            target => Some(target),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn record_blit_output(
        &self,
        completed_target: usize,
        source_index: usize,
        frame_serial: u32,
    ) {
        if self.surface_readback_pending.load(Ordering::Acquire) {
            *self.blit_output.write().unwrap() =
                Some((completed_target, source_index, frame_serial));
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[doc(hidden)]
    pub fn record_blit_output(
        &self,
        _completed_target: usize,
        _source_index: usize,
        _frame_serial: u32,
    ) {
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn mark_surface_readback_ready(&self) {
        self.surface_readback_ready.store(true, Ordering::Release);
    }

    pub fn change_state(&self, render_state: RendererState) -> &Self {
        *self.state.write().unwrap() = render_state;
        self
    }

    pub fn binding_data_buffer(&self) -> &BindingDataBufferRc {
        &self.binding_data_buffer
    }

    pub fn global_buffers(&self) -> &GlobalBuffers {
        &self.global_buffers
    }

    pub fn texture_handler(&self) -> &TextureHandlerRc {
        &self.texture_handler
    }

    pub fn capabilities(&self) -> &RenderCapabilities {
        &self.capabilities
    }

    pub fn new_command_buffer(&self) -> CommandBuffer {
        self.webgpu.new_command_buffer()
    }

    pub fn create_compute_pipeline(
        &self,
        descriptor: &wgpu::ComputePipelineDescriptor<'_>,
    ) -> Result<wgpu::ComputePipeline, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let error_scope = self
            .webgpu
            .device
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = self.webgpu.device.create_compute_pipeline(descriptor);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(error) = block_on(error_scope.pop()) {
            return Err(error.to_string());
        }
        Ok(pipeline)
    }

    pub fn create_render_pipeline(
        &self,
        descriptor: &wgpu::RenderPipelineDescriptor<'_>,
    ) -> Result<wgpu::RenderPipeline, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let error_scope = self
            .webgpu
            .device
            .push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = self.webgpu.device.create_render_pipeline(descriptor);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(error) = block_on(error_scope.pop()) {
            return Err(error.to_string());
        }
        Ok(pipeline)
    }

    pub fn mark_as_dirty(&self, buffer_id: BufferId) {
        self.binding_data_buffer.mark_buffer_as_changed(buffer_id);
    }

    /// Upload a CPU-side storage-buffer update immediately during pass encoding.
    /// This is required for queue headers reset after binding initialization.
    pub fn update_buffer<T>(&self, data: &mut T) -> bool
    where
        T: AsBinding,
    {
        self.binding_data_buffer.update_buffer(data, self)
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn log_adapters(instance: &wgpu::Instance, backends: &wgpu::Backends) {
        use wgpu::Adapter;

        let all_adapters = instance.enumerate_adapters(*backends).await;
        let mut available_adapters: Vec<Adapter> = Vec::new();
        for a in all_adapters {
            if !available_adapters
                .iter()
                .any(|ad| ad.get_info().name == a.get_info().name)
            {
                available_adapters.push(a);
            }
        }
        inox_log::debug_log!("Available adapters:");
        available_adapters.into_iter().for_each(|a| {
            inox_log::debug_log!("{}", a.get_info().name);
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn default_error_handler(err: wgpu::Error) {
        println!("Handling wgpu errors as fatal by default");
        panic!("wgpu error: {err}\n");
    }

    #[cfg(target_arch = "wasm32")]
    fn default_error_handler(err: wgpu::Error) {
        let detail = format!("wgpu error: {err}");
        signal_browser_smoke_value("device_failure", &detail);
        report_browser_smoke_failure("uncaptured GPU error", &detail);
    }

    pub async fn create_render_context(
        handle: Handle,
        context: &ContextRc,
    ) -> Result<Self, String> {
        inox_profiler::scoped_profile!("render_context::create_render_context");

        setup_env();

        let (instance, surface, adapter, device, queue, capabilities) = {
            let backends = if USE_FORCED_VULKAN {
                wgpu::Backends::VULKAN
            } else if USE_FORCED_DX12 {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::all()
            };
            #[allow(unused_assignments, unused_mut)]
            let mut flags = wgpu::InstanceFlags::empty();
            #[cfg(not(target_arch = "wasm32"))]
            #[cfg(debug_assertions)]
            {
                flags = wgpu::InstanceFlags::debugging();
            }
            let instance_descriptor = wgpu::InstanceDescriptor {
                backends,
                flags,
                backend_options: wgpu::BackendOptions::from_env_or_default(),
                memory_budget_thresholds: Default::default(),
                display: None,
            };
            #[cfg(target_arch = "wasm32")]
            let instance =
                wgpu::util::new_instance_with_webgpu_detection(instance_descriptor).await;
            #[cfg(not(target_arch = "wasm32"))]
            let instance = wgpu::Instance::new(instance_descriptor);
            #[cfg(target_arch = "wasm32")]
            signal_browser_smoke("instance_ready");
            let surface = Self::create_surface(&instance, handle.clone());

            #[cfg(not(target_arch = "wasm32"))]
            Self::log_adapters(&instance, &backends).await;

            #[cfg(target_arch = "wasm32")]
            signal_browser_smoke("adapter_requested");
            let adapter =
                wgpu::util::initialize_adapter_from_env_or_default(&instance, Some(&surface))
                    .await
                    .map_err(|error| {
                        let detail = format!("no suitable GPU adapter found: {error}");
                        #[cfg(target_arch = "wasm32")]
                        report_browser_smoke_failure("adapter request failed", &detail);
                        detail
                    })?;
            #[cfg(target_arch = "wasm32")]
            signal_browser_smoke("adapter_ready");
            let discrete_adapter = adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu;
            let requirements = negotiate_gpu_requirements_with_class(
                adapter.features(),
                &adapter.limits(),
                discrete_adapter,
            )
            .map_err(|error| {
                format!("GPU adapter does not meet renderer requirements: {error:?}")
            })?;
            #[cfg(target_arch = "wasm32")]
            signal_browser_smoke("device_requested");
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: None,
                    required_features: requirements.required_features,
                    required_limits: requirements.required_limits,
                    memory_hints: wgpu::MemoryHints::Performance,
                    trace: wgpu::Trace::Off,
                    experimental_features: wgpu::ExperimentalFeatures::default(),
                    default_queue: wgpu::QueueDescriptor::default(),
                })
                .await
                .map_err(|error| {
                    let detail = format!("GPU device request failed: {error}");
                    #[cfg(target_arch = "wasm32")]
                    {
                        signal_browser_smoke_value("device_failure", &detail);
                        report_browser_smoke_failure("device request failed", &detail);
                    }
                    detail
                })?;

            #[cfg(target_arch = "wasm32")]
            {
                signal_browser_smoke("device_ready");
                // Keep the legacy marker while consumers migrate to the staged
                // initialization markers above.
                signal_browser_smoke("device");
            }
            device.on_uncaptured_error(Arc::new(Self::default_error_handler));
            (
                instance,
                Some(surface),
                adapter,
                device,
                queue,
                requirements.capabilities,
            )
        };

        inox_log::debug_log!("Using {:?}", adapter.get_info());
        let default_dimensions = FrameDimensions::new(DEFAULT_WIDTH, DEFAULT_HEIGHT)
            .map_err(|error| format!("default surface dimensions are invalid: {error:?}"))?;
        validate_frame_storage_requirements(default_dimensions, &capabilities)
            .map_err(|error| format!("default surface extent is unsupported: {error}"))?;

        let surface_capabilities = surface.as_ref().unwrap().get_capabilities(&adapter);
        if !surface_capabilities
            .usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        {
            return Err("surface does not support render-attachment usage".to_string());
        }
        #[cfg(not(target_arch = "wasm32"))]
        let surface_readback_requested =
            inox_commands::CommandParser::from_command_line().has("native_cornell_smoke");
        #[cfg(target_arch = "wasm32")]
        let surface_readback_requested = false;
        let surface_usage =
            surface_usage_for_readback(surface_capabilities.usages, surface_readback_requested);
        #[cfg(not(target_arch = "wasm32"))]
        let surface_copy_src_enabled = surface_usage.contains(wgpu::TextureUsages::COPY_SRC);
        #[cfg(not(target_arch = "wasm32"))]
        {
            eprintln!(
                "INOX_NATIVE_SURFACE_CAPABILITIES supported_usage={:?} requested_usage={:?} copy_src_supported={} readback_requested={}",
                surface_capabilities.usages,
                surface_usage,
                surface_capabilities.usages.contains(wgpu::TextureUsages::COPY_SRC),
                surface_readback_requested,
            );
            if surface_readback_requested && !surface_copy_src_enabled {
                eprintln!(
                    "INOX_NATIVE_SURFACE_READBACK_UNAVAILABLE reason=copy_src_unsupported supported_usage={:?}",
                    surface_capabilities.usages,
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        inox_log::debug_log!(
            "INOX_SURFACE_CAPABILITIES supported_usage={:?} requested_usage={:?}",
            surface_capabilities.usages,
            surface_usage,
        );
        let format = surface_capabilities
            .formats
            .iter()
            .copied()
            .find(|format| {
                matches!(
                    *format,
                    wgpu::TextureFormat::Rgba8UnormSrgb | wgpu::TextureFormat::Bgra8UnormSrgb
                )
            })
            .or_else(|| surface_capabilities.formats.first().copied())
            .ok_or_else(|| "surface exposes no supported formats".to_string())?;
        let vsync_requested = inox_commands::CommandParser::from_command_line().has("vsync");
        let present_mode =
            select_present_mode(&surface_capabilities.present_modes, vsync_requested);
        inox_log::debug_log!(
            "INOX_PRESENT_MODE requested_vsync={} selected={:?}",
            vsync_requested,
            present_mode
        );
        let alpha_mode = if surface_capabilities
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::Auto)
        {
            wgpu::CompositeAlphaMode::Auto
        } else {
            *surface_capabilities
                .alpha_modes
                .first()
                .unwrap_or(&wgpu::CompositeAlphaMode::Opaque)
        };

        inox_log::debug_log!("Format {:?}", format);

        let config = wgpu::SurfaceConfiguration {
            usage: surface_usage,
            format,
            view_formats: vec![format],
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            present_mode,
            alpha_mode,
            color_space: wgpu::SurfaceColorSpace::Auto,
            desired_maximum_frame_latency: 2,
        };

        //debug_log!("Surface format: {:?}", config.format);
        surface.as_ref().unwrap().configure(&device, &config);
        let _ = surface.as_ref().unwrap().get_current_texture();
        #[cfg(not(target_arch = "wasm32"))]
        inox_log::debug_log!("INOX_NATIVE_VIEWER_STARTUP_OK format={:?}", format);
        let webgpu = WebGpuContext {
            instance,
            surface,
            adapter,
            device,
            queue,
            config: RwLock::new(config),
        };

        Ok(RenderContext {
            texture_handler: Arc::new(TextureHandler::create(&webgpu.device)),
            shared_data: context.shared_data().clone(),
            message_hub: context.message_hub().clone(),
            state: RwLock::new(RendererState::Submitted),
            webgpu: Arc::new(webgpu),
            binding_data_buffer: Arc::new(BindingDataBuffer::default()),
            global_buffers: GlobalBuffers::default(),
            command_buffer: RwLock::new(None),
            surface: RwLock::new(None),
            render_targets: RwLock::new(Vec::new()),
            mip_chain_targets: RwLock::new(HashSet::new()),
            render_extent_targets: RwLock::new(HashSet::new()),
            frame_dimensions: RwLock::new(
                FrameDimensions::new(DEFAULT_WIDTH, DEFAULT_HEIGHT)
                    .expect("default frame dimensions are valid"),
            ),
            binding_generation: AtomicU64::new(0),
            completed_frame_target: AtomicUsize::new(usize::MAX),
            passes: RwLock::new(Vec::new()),
            post_submit_callbacks: RwLock::new(Vec::new()),
            #[cfg(not(target_arch = "wasm32"))]
            blit_output: RwLock::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            surface_readback_pending: AtomicBool::new(
                surface_readback_requested && surface_copy_src_enabled,
            ),
            #[cfg(not(target_arch = "wasm32"))]
            surface_readback_ready: AtomicBool::new(false),
            capabilities,
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub async fn create_headless(
        shared_data: SharedDataRc,
        message_hub: MessageHubRc,
    ) -> Option<Self> {
        setup_env();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            flags: wgpu::InstanceFlags::empty(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            memory_budget_thresholds: Default::default(),
            display: None,
        });
        let adapter = wgpu::util::initialize_adapter_from_env_or_default(&instance, None)
            .await
            .ok()?;
        let discrete_adapter = adapter.get_info().device_type == wgpu::DeviceType::DiscreteGpu;
        let requirements = negotiate_gpu_requirements_with_class(
            adapter.features(),
            &adapter.limits(),
            discrete_adapter,
        )
        .ok()?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Reload Test Device"),
                required_features: requirements.required_features,
                required_limits: requirements.required_limits,
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
                experimental_features: wgpu::ExperimentalFeatures::default(),
                default_queue: wgpu::QueueDescriptor::default(),
            })
            .await
            .ok()?;
        device.on_uncaptured_error(Arc::new(Self::default_error_handler));
        let format = wgpu::TextureFormat::Bgra8UnormSrgb;
        let webgpu = WebGpuContext {
            instance,
            surface: None,
            adapter,
            device,
            queue,
            config: RwLock::new(wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                view_formats: vec![format],
                width: DEFAULT_WIDTH,
                height: DEFAULT_HEIGHT,
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                color_space: wgpu::SurfaceColorSpace::Auto,
                desired_maximum_frame_latency: 2,
            }),
        };
        let capabilities = RenderCapabilities::from_adapter_with_class(
            &webgpu.adapter.limits(),
            webgpu.adapter.features(),
            discrete_adapter,
        );
        validate_frame_storage_requirements(
            FrameDimensions::new(DEFAULT_WIDTH, DEFAULT_HEIGHT).ok()?,
            &capabilities,
        )
        .ok()?;
        Some(Self {
            texture_handler: Arc::new(TextureHandler::create(&webgpu.device)),
            shared_data,
            message_hub,
            state: RwLock::new(RendererState::Submitted),
            webgpu: Arc::new(webgpu),
            binding_data_buffer: Arc::new(BindingDataBuffer::default()),
            global_buffers: GlobalBuffers::default(),
            command_buffer: RwLock::new(None),
            surface: RwLock::new(None),
            render_targets: RwLock::new(Vec::new()),
            mip_chain_targets: RwLock::new(HashSet::new()),
            render_extent_targets: RwLock::new(HashSet::new()),
            frame_dimensions: RwLock::new(
                FrameDimensions::new(DEFAULT_WIDTH, DEFAULT_HEIGHT)
                    .expect("default frame dimensions are valid"),
            ),
            binding_generation: AtomicU64::new(0),
            completed_frame_target: AtomicUsize::new(usize::MAX),
            passes: RwLock::new(Vec::new()),
            post_submit_callbacks: RwLock::new(Vec::new()),
            #[cfg(not(target_arch = "wasm32"))]
            blit_output: RwLock::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            surface_readback_pending: AtomicBool::new(false),
            #[cfg(not(target_arch = "wasm32"))]
            surface_readback_ready: AtomicBool::new(false),
            capabilities,
        })
    }

    /// Legacy render-extent accessor. Prefer the explicitly named methods below.
    pub fn resolution(&self) -> (u32, u32) {
        self.render_resolution()
    }

    pub fn surface_resolution(&self) -> (u32, u32) {
        let surface = self.frame_dimensions().surface;
        (surface.width, surface.height)
    }

    pub fn render_resolution(&self) -> (u32, u32) {
        self.frame_dimensions().render_dimensions()
    }

    pub fn frame_dimensions(&self) -> FrameDimensions {
        *self.frame_dimensions.read().unwrap()
    }

    pub(crate) fn binding_generation(&self) -> u64 {
        self.binding_generation.load(Ordering::Acquire)
    }

    fn invalidate_bindings(&self) {
        self.binding_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn buffers(&self) -> RwLockReadGuard<'_, HashMap<BufferId, BufferRef>> {
        self.binding_data_buffer.buffers.read().unwrap()
    }

    pub fn buffers_mut(&self) -> RwLockWriteGuard<'_, HashMap<BufferId, BufferRef>> {
        self.binding_data_buffer.buffers.write().unwrap()
    }

    /// Read a CPU-readable GPU buffer after its submission has completed.
    ///
    /// Queue diagnostics use this explicit readback path instead of treating
    /// the CPU mirror of a GPU-written header as authoritative. Pinned
    /// WebGPU/WASM has no synchronous poll completion path, so this API is
    /// intentionally native-only.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_buffer_as<T>(&self, buffer_id: BufferId) -> Option<Vec<T>>
    where
        T: Sized + Clone,
    {
        self.buffers()
            .get(&buffer_id)
            .and_then(|buffer| buffer.read_from_gpu_via_staging_as::<T>(&self.webgpu))
    }

    /// Read one Rgba32Float render target after GPU submission. This is native-only and intended
    /// for bounded opt-in image correctness smoke modes, not normal production frames.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_render_target_rgba32f(&self, index: usize) -> Option<(u32, u32, Vec<f32>)> {
        let id = self.render_target_id(index);
        self.texture_handler
            .read_render_target_rgba32f(&id, &self.webgpu)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_render_target_r32uint(&self, index: usize) -> Option<(u32, u32, Vec<u32>)> {
        let id = self.render_target_id(index);
        self.texture_handler
            .read_render_target_r32uint(&id, &self.webgpu)
    }

    fn update_image(&self, encoder: &mut wgpu::CommandEncoder, texture: &Resource<Texture>) {
        let texture_id = texture.id();
        let texture_blocks = texture.get_mut().blocks_to_update();
        for block in texture_blocks {
            self.texture_handler.update_texture_atlas(
                &self.webgpu.device,
                encoder,
                texture_id,
                &block,
            );
        }
    }

    fn add_image(&self, encoder: &mut wgpu::CommandEncoder, texture: &Resource<Texture>) -> usize {
        let texture_id = texture.id();
        let width = texture.get().width();
        let height = texture.get().height();
        let format = texture.get().format();
        let is_lut = texture.get().is_LUT();
        let mut blocks_to_update = texture.get_mut().blocks_to_update();
        let image_data = blocks_to_update.remove(0);
        let info = self.texture_handler.add_image_to_texture_atlas(
            &self.webgpu.device,
            encoder,
            texture_id,
            (width, height, format, is_lut),
            &image_data.data,
        );
        for block in blocks_to_update {
            self.texture_handler.update_texture_atlas(
                &self.webgpu.device,
                encoder,
                texture_id,
                &block,
            );
        }
        info.texture_index() as _
    }

    fn add_render_target(&self, texture: &Resource<Texture>) -> usize {
        let texture_id = texture.id();
        let width = texture.get().width();
        let height = texture.get().height();
        let format = texture.get().format();
        let usage = texture.get().usage();
        let sample_count = texture.get().sample_count();
        let mips_count = texture.get().mips_count();
        let index = self.texture_handler.add_render_target(
            &self.webgpu.device,
            texture_id,
            (width, height, sample_count, mips_count),
            format,
            usage,
        );
        index as _
    }

    pub fn on_texture_changed(&self, texture_id: &TextureId, encoder: &mut wgpu::CommandEncoder) {
        inox_profiler::scoped_profile!("render_context::on_texture_changed");
        if let Some(texture) = self.shared_data.get_resource::<Texture>(texture_id) {
            if !texture.get().is_initialized()
                && texture.get().width() > 0
                && texture.get().height() > 0
            {
                if texture.get().usage().contains(TextureUsage::RenderTarget)
                    || texture.get().usage().contains(TextureUsage::StorageBinding)
                {
                    let uniform_index = self.add_render_target(&texture);
                    texture.get_mut().set_texture_index(uniform_index);
                } else if self.texture_handler.texture_info(texture_id).is_none() {
                    self.add_image(encoder, &texture);
                    if let Some(texture_info) = self.texture_handler.texture_info(texture_id) {
                        let uniform_index = self.global_buffers.add_texture(
                            self,
                            texture_id,
                            &texture_info,
                            texture.get().LUT_id(),
                        );
                        texture
                            .get_mut()
                            .set_texture_index(uniform_index)
                            .set_texture_size(texture_info.width(), texture_info.height());
                        //Need to update all materials that use this texture
                        self.shared_data
                            .for_each_resource_mut(|_, m: &mut Material| {
                                if m.has_texture_id(texture_id) {
                                    m.mark_as_dirty();
                                }
                            });
                    }
                } else {
                    //updating an existing texture
                    self.update_image(encoder, &texture);
                }
            }
        }
    }

    pub fn set_command_buffer(&self, command_buffer: CommandBuffer) {
        *self.command_buffer.write().unwrap() = Some(command_buffer);
    }

    /// Register work that runs after the frame command buffer is submitted.
    ///
    /// Callbacks may perform explicit staging readback; those reads must wait
    /// for the submission themselves before inspecting GPU-written data.
    pub fn add_post_submit_callback<F>(&self, callback: F)
    where
        F: Fn(&RenderContext) + Send + Sync + 'static,
    {
        self.post_submit_callbacks
            .write()
            .unwrap()
            .push(Arc::new(callback));
    }

    pub fn submit_command_buffer(&self) {
        inox_profiler::scoped_profile!("renderer::submit_command_buffer");
        #[allow(unused_mut)]
        if let Some(mut command_buffer) = self.command_buffer.write().unwrap().take() {
            {
                inox_profiler::gpu_profiler_pre_submit!(&mut command_buffer.encoder);
                self.webgpu.submit(command_buffer);
            }
            let callbacks = self
                .post_submit_callbacks
                .read()
                .unwrap()
                .iter()
                .cloned()
                .collect::<Vec<_>>();
            for callback in callbacks {
                callback(self);
            }
        }
    }

    pub fn obtain_surface_texture(&self) -> bool {
        let screen_texture = {
            inox_profiler::scoped_profile!("wgpu::get_current_texture");

            self.webgpu
                .surface
                .as_ref()
                .map(wgpu::Surface::get_current_texture)
        };
        let Some(screen_texture) = screen_texture else {
            #[cfg(not(target_arch = "wasm32"))]
            trace_surface_acquisition("surface_unavailable");
            return false;
        };
        match screen_texture {
            wgpu::CurrentSurfaceTexture::Success(surface_texture)
            | wgpu::CurrentSurfaceTexture::Suboptimal(surface_texture) => {
                let surface_width = surface_texture.texture.width();
                let surface_height = surface_texture.texture.height();
                let expected = self.frame_dimensions();
                if (surface_width, surface_height)
                    != (expected.surface.width, expected.surface.height)
                {
                    // WM_SIZE and swapchain reconfiguration can arrive in
                    // different turns. Never encode a frame whose storage
                    // extent differs from the actual surface texture: that
                    // presents a partially covered frame with stretched rows.
                    drop(surface_texture);
                    #[cfg(not(target_arch = "wasm32"))]
                    trace_surface_acquisition("extent_mismatch");
                    if let Err(error) = self.try_set_surface_size(surface_width, surface_height) {
                        inox_log::debug_log!("Rejected acquired surface extent: {}", error);
                    }
                    return false;
                }
                let surface_view = surface_texture
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut surface = self.surface.write().unwrap();
                *surface = Some(SurfaceData {
                    surface_view: surface_view.into(),
                    surface_texture,
                });
                #[cfg(not(target_arch = "wasm32"))]
                trace_surface_acquisition("acquired");
                true
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                #[cfg(not(target_arch = "wasm32"))]
                trace_surface_acquisition("timeout_or_occluded");
                false
            }
            wgpu::CurrentSurfaceTexture::Outdated
            | wgpu::CurrentSurfaceTexture::Lost
            | wgpu::CurrentSurfaceTexture::Validation => {
                #[cfg(not(target_arch = "wasm32"))]
                trace_surface_acquisition("reconfigure_required");
                self.recreate();
                false
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_surface_before_present(
        &self,
        texture: &wgpu::Texture,
        completed_target: usize,
        source_index: usize,
        frame_serial: u32,
    ) -> bool {
        match Self::read_surface_rgba8(&self.webgpu, texture) {
            Ok(stats) => {
                eprintln!(
                    "INOX_NATIVE_SURFACE_READBACK frame_serial={} completed_target={} source_index={} width={} height={} format={:?} finite=true nonuniform={} near_white_fraction={:.4} mean_rgb={:.4}/{:.4}/{:.4}",
                    frame_serial,
                    completed_target,
                    source_index,
                    stats.width,
                    stats.height,
                    texture.format(),
                    stats.nonuniform,
                    stats.near_white_fraction,
                    stats.mean_rgb[0],
                    stats.mean_rgb[1],
                    stats.mean_rgb[2],
                );
                assert!(
                    stats.nonuniform,
                    "native surface readback was uniform; the production Blit did not produce a varied frame"
                );
                assert!(
                    stats.near_white_fraction < 0.99,
                    "native surface readback was nearly all white; the production Blit output is not visible"
                );
                true
            }
            Err(error) => {
                eprintln!("INOX_NATIVE_SURFACE_READBACK_UNAVAILABLE reason={error}");
                false
            }
        }
    }

    pub fn present(&self) -> bool {
        inox_profiler::scoped_profile!("renderer::present");
        let Some(surface_data) = self.surface.write().unwrap().take() else {
            #[cfg(not(target_arch = "wasm32"))]
            trace_surface_presented(false);
            return false;
        };

        #[cfg(not(target_arch = "wasm32"))]
        let mut surface_readback = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let completed_target = self.completed_frame_target();
            let frame_serial = self
                .global_buffers
                .constant_data
                .read()
                .unwrap()
                .frame_serial();
            let sample_target_reached = self.surface_readback_ready.load(Ordering::Acquire);
            let blit_output = *self.blit_output.read().unwrap();
            if surface_readback_due(
                completed_target,
                frame_serial,
                sample_target_reached,
                blit_output,
            ) && self.surface_readback_pending.swap(false, Ordering::AcqRel)
            {
                if let Some((completed_target, source_index, blit_frame_serial)) = blit_output {
                    let readback_verified = self.read_surface_before_present(
                        &surface_data.surface_texture.texture,
                        completed_target,
                        source_index,
                        blit_frame_serial,
                    );
                    surface_readback = Some((blit_frame_serial, readback_verified));
                }
            }
        }

        self.webgpu.queue.present(surface_data.surface_texture);
        inox_profiler::gpu_profiler_post_present!(&self.webgpu.queue);
        #[cfg(not(target_arch = "wasm32"))]
        {
            trace_surface_presented(true);
            if let Some((frame_serial, readback_verified)) = surface_readback {
                eprintln!(
                    "INOX_NATIVE_SURFACE_PRESENTED frame_serial={} readback_verified={}",
                    frame_serial, readback_verified
                );
            }
        }
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn read_surface_rgba8(
        context: &WebGpuContext,
        texture: &wgpu::Texture,
    ) -> Result<SurfaceReadbackStats, String> {
        let width = texture.width();
        let height = texture.height();
        if width == 0 || height == 0 {
            return Err(format!("surface texture has zero extent {width}x{height}"));
        }
        let format = texture.format();
        if decode_surface_pixel(format, [0; 4]).is_none() {
            return Err(format!(
                "surface format {format:?} is not supported by the RGBA8 readback"
            ));
        }

        let row_bytes = width
            .checked_mul(4)
            .ok_or_else(|| "surface row byte count overflowed".to_string())?;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row_bytes = row_bytes
            .checked_add(alignment - 1)
            .ok_or_else(|| "surface padded row byte count overflowed".to_string())?
            & !(alignment - 1);
        let staging_size = u64::from(padded_row_bytes)
            .checked_mul(u64::from(height))
            .ok_or_else(|| "surface staging size overflowed".to_string())?;
        let staging = context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Native surface presentation readback"),
            size: staging_size,
            mapped_at_creation: false,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        });
        let mut encoder = context
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Native surface presentation readback encoder"),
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
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        context.queue.submit(std::iter::once(encoder.finish()));

        let slice = staging.slice(..);
        let map_result = Arc::new(std::sync::Mutex::new(None));
        let map_result_callback = map_result.clone();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            if let Ok(mut result_slot) = map_result_callback.lock() {
                *result_slot = Some(result);
            }
        });
        context
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .map_err(|error| format!("surface readback timed out: {error}"))?;
        match map_result
            .lock()
            .map_err(|_| "surface readback map result lock was poisoned".to_string())?
            .take()
        {
            Some(Ok(())) => {}
            Some(Err(error)) => return Err(format!("surface staging map failed: {error}")),
            None => return Err("surface staging map callback did not complete".to_string()),
        }

        let pixel_count = u64::from(width) * u64::from(height);
        let mut channel_sums = [0u64; 3];
        let mut near_white_pixels = 0u64;
        let mut first_pixel = None;
        let mut nonuniform = false;
        {
            let mapped = slice
                .get_mapped_range()
                .map_err(|error| format!("surface staging map range failed: {error}"))?;
            for row in mapped
                .chunks_exact(padded_row_bytes as usize)
                .take(height as usize)
            {
                for pixel in row[..row_bytes as usize].as_chunks::<4>().0 {
                    let rgb =
                        decode_surface_pixel(format, [pixel[0], pixel[1], pixel[2], pixel[3]])
                            .expect("surface format was validated before readback");
                    if let Some(first_pixel) = first_pixel {
                        nonuniform |= first_pixel != rgb;
                    } else {
                        first_pixel = Some(rgb);
                    }
                    for channel in 0..3 {
                        channel_sums[channel] += u64::from(rgb[channel]);
                    }
                    if rgb.iter().all(|channel| *channel >= 250) {
                        near_white_pixels += 1;
                    }
                }
            }
        }
        staging.unmap();

        let pixel_count = pixel_count as f64;
        Ok(SurfaceReadbackStats {
            width,
            height,
            mean_rgb: channel_sums.map(|sum| sum as f64 / pixel_count / 255.0),
            near_white_fraction: near_white_pixels as f64 / pixel_count,
            nonuniform,
        })
    }

    pub fn set_surface_size(&self, width: u32, height: u32) {
        if let Err(error) = self.try_set_surface_size(width, height) {
            inox_log::debug_log!("Rejected surface resize: {}", error);
        }
    }

    /// Validate and atomically propagate a surface resize.
    pub fn try_set_surface_size(&self, width: u32, height: u32) -> Result<(), FrameResizeError> {
        let current_dimensions = self.frame_dimensions();
        let dimensions =
            FrameDimensions::new(width, height).map_err(FrameResizeError::InvalidDimensions)?;
        self.set_frame_dimensions_with_previous(current_dimensions, dimensions)
    }

    /// Atomically propagates dimensions to the surface, targets, passes, and GPU resources.
    pub fn set_frame_dimensions(&self, dimensions: FrameDimensions) {
        if let Err(error) = self.try_set_frame_dimensions(dimensions) {
            inox_log::debug_log!("Rejected frame dimensions: {}", error);
        }
    }

    /// Validate and atomically propagate frame dimensions.
    pub fn try_set_frame_dimensions(
        &self,
        dimensions: FrameDimensions,
    ) -> Result<(), FrameResizeError> {
        let previous_dimensions = self.frame_dimensions();
        let dimensions = FrameDimensions::new(dimensions.surface.width, dimensions.surface.height)
            .map_err(FrameResizeError::InvalidDimensions)?;
        self.set_frame_dimensions_with_previous(previous_dimensions, dimensions)
    }

    fn set_frame_dimensions_with_previous(
        &self,
        previous_dimensions: FrameDimensions,
        dimensions: FrameDimensions,
    ) -> Result<(), FrameResizeError> {
        validate_frame_storage_requirements(dimensions, &self.capabilities)?;
        let dimensions_changed = previous_dimensions != dimensions;
        {
            let mut config = self.webgpu.config.write().unwrap();
            config.width = dimensions.surface.width;
            config.height = dimensions.surface.height;
        }
        *self.frame_dimensions.write().unwrap() = dimensions;
        let mut constant_data = self.global_buffers.constant_data.write().unwrap();
        constant_data
            .set_screen_size(self, dimensions.surface.width, dimensions.surface.height)
            .set_render_size(self, dimensions.render.width, dimensions.render.height)
            .set_presentation_rect(self, dimensions.presentation_rect);
        if dimensions_changed {
            constant_data.invalidate_history(self);
        }
        drop(constant_data);

        {
            let render_extent_targets = self.render_extent_targets.read().unwrap();
            let mip_chain_targets = self.mip_chain_targets.read().unwrap();
            let mut targets = self.render_targets.write().unwrap();
            for target in targets.iter_mut() {
                let id = *target.id();
                let uses_render_extent = render_extent_targets.contains(&id);
                let extent = if uses_render_extent {
                    dimensions.render
                } else {
                    dimensions.surface
                };
                let mip_count = if mip_chain_targets.contains(&id) {
                    if uses_render_extent {
                        dimensions.render_hiz_mip_count()
                    } else {
                        dimensions.hiz_mip_count()
                    }
                } else {
                    1
                };
                target
                    .get_mut()
                    .set_texture_size(extent.width, extent.height)
                    .set_mips_count(mip_count);
                self.texture_handler.resize_render_target(
                    &self.webgpu.device,
                    &id,
                    extent.width,
                    extent.height,
                    mip_count,
                );
            }
        }
        self.invalidate_bindings();
        {
            let mut passes = self.passes.write().unwrap();
            for (pass, _) in passes.iter_mut() {
                pass.resize(dimensions);
            }
        }
        inox_log::debug_log!(
            "Frame dimensions: surface={}x{} render={}x{} dispatch={}x{}",
            dimensions.surface.width,
            dimensions.surface.height,
            dimensions.render.width,
            dimensions.render.height,
            dimensions.dispatch[0],
            dimensions.dispatch[1],
        );
        #[cfg(not(target_arch = "wasm32"))]
        eprintln!(
            "INOX_NATIVE_WAVEFRONT_DIMENSIONS_OK surface={}x{} render={}x{} dispatch={}x{}",
            dimensions.surface.width,
            dimensions.surface.height,
            dimensions.render.width,
            dimensions.render.height,
            dimensions.dispatch[0],
            dimensions.dispatch[1],
        );
        #[cfg(target_arch = "wasm32")]
        signal_browser_smoke_value(
            "dimensions",
            &format!(
                "surface={}x{};render={}x{};dispatch={}x{}",
                dimensions.surface.width,
                dimensions.surface.height,
                dimensions.render.width,
                dimensions.render.height,
                dimensions.dispatch[0],
                dimensions.dispatch[1],
            ),
        );
        self.recreate();
        Ok(())
    }

    pub fn recreate(&self) {
        inox_profiler::scoped_profile!("renderer::recreate");
        self.webgpu.configure();

        self.shared_data
            .for_each_resource_mut(|_id, pipeline: &mut RenderPipeline| {
                pipeline.invalidate();
            });
        self.shared_data
            .for_each_resource_mut(|_id, pipeline: &mut ComputePipeline| {
                pipeline.invalidate();
            });
        self.shared_data
            .for_each_resource_mut(|_id, render_pass: &mut RenderPass| {
                render_pass.invalidate();
            });
    }

    pub fn create_render_target(
        &self,
        texture_data: (u32, u32, u32, u32, u32),
        format: TextureFormat,
        usage: TextureUsage,
    ) -> usize {
        self.create_render_target_with_mip_policy(
            texture_data,
            format,
            usage,
            texture_data.4 > 1,
            RenderTargetResolution::Surface,
        )
    }

    /// Create a target at the selected frame extent and preserve its resize role.
    pub fn create_render_target_with_resolution(
        &self,
        texture_data: (u32, u32, u32, u32, u32),
        format: TextureFormat,
        usage: TextureUsage,
        resolution: RenderTargetResolution,
    ) -> usize {
        let mip_chain = texture_data.4 > 1;
        let texture_data = self.target_data_for_resolution(texture_data, resolution, mip_chain);
        self.create_render_target_with_mip_policy(
            texture_data,
            format,
            usage,
            mip_chain,
            resolution,
        )
    }

    /// Create a target whose mip chain is recomputed on every frame resize.
    pub fn create_mip_chain_render_target(
        &self,
        texture_data: (u32, u32, u32, u32, u32),
        format: TextureFormat,
        usage: TextureUsage,
    ) -> usize {
        self.create_render_target_with_mip_policy(
            texture_data,
            format,
            usage,
            true,
            RenderTargetResolution::Surface,
        )
    }

    pub fn create_mip_chain_render_target_with_resolution(
        &self,
        texture_data: (u32, u32, u32, u32, u32),
        format: TextureFormat,
        usage: TextureUsage,
        resolution: RenderTargetResolution,
    ) -> usize {
        let texture_data = self.target_data_for_resolution(texture_data, resolution, true);
        self.create_render_target_with_mip_policy(texture_data, format, usage, true, resolution)
    }

    fn target_data_for_resolution(
        &self,
        mut texture_data: (u32, u32, u32, u32, u32),
        resolution: RenderTargetResolution,
        mip_chain: bool,
    ) -> (u32, u32, u32, u32, u32) {
        let dimensions = self.frame_dimensions();
        let extent = dimensions.extent_for_resolution(resolution);
        texture_data.0 = extent.width;
        texture_data.1 = extent.height;
        if mip_chain {
            texture_data.4 = match resolution {
                RenderTargetResolution::Surface => dimensions.hiz_mip_count(),
                RenderTargetResolution::Render => dimensions.render_hiz_mip_count(),
            };
        }
        texture_data
    }

    fn create_render_target_with_mip_policy(
        &self,
        texture_data: (u32, u32, u32, u32, u32),
        format: TextureFormat,
        usage: TextureUsage,
        mip_chain: bool,
        resolution: RenderTargetResolution,
    ) -> usize {
        let texture = Texture::create_from_format(
            &self.shared_data,
            &self.message_hub,
            texture_data,
            format,
            usage,
        );
        let texture_id = *texture.id();
        if mip_chain {
            self.mip_chain_targets.write().unwrap().insert(texture_id);
        }
        if resolution == RenderTargetResolution::Render {
            self.render_extent_targets
                .write()
                .unwrap()
                .insert(texture_id);
        }
        let mut render_targets = self.render_targets.write().unwrap();
        render_targets.push(texture);
        render_targets.len() - 1
    }
    pub fn num_render_targets(&self) -> usize {
        let render_targets = self.render_targets.read().unwrap();
        render_targets.len()
    }
    pub fn render_target(&self, index: usize) -> Resource<Texture> {
        let render_targets = self.render_targets.read().unwrap();
        render_targets[index].clone()
    }
    pub fn render_target_id(&self, index: usize) -> TextureId {
        let render_targets = self.render_targets.read().unwrap();
        *render_targets[index].id()
    }
    pub fn num_passes(&self) -> usize {
        self.passes.read().unwrap().len()
    }
    pub fn pass_name(&self, index: usize) -> String {
        if let Some(v) = self.passes.read().unwrap().get(index) {
            return v.0.name().to_string();
        }
        String::default()
    }
    pub fn is_pass_enabled(&self, index: usize) -> bool {
        if let Some(v) = self.passes.read().unwrap().get(index) {
            return v.1;
        }
        false
    }
    pub fn set_pass_enabled(&self, index: usize, is_enabled: bool) {
        if let Some(v) = self.passes.write().unwrap().get_mut(index) {
            if v.1 != is_enabled {
                v.1 = is_enabled;
                self.recreate();
            }
        }
    }
    pub fn passes(&self) -> RwLockReadGuard<'_, Vec<(Box<dyn Pass>, bool)>> {
        self.passes.read().unwrap()
    }

    pub fn add_pass(&self, pass: impl Pass, is_enabled: bool) -> &Self {
        self.passes
            .write()
            .unwrap()
            .push((Box::new(pass), is_enabled));
        self
    }

    pub fn update_passes(&self, mut command_buffer: CommandBuffer) {
        inox_profiler::scoped_profile!("renderer::update_passes");
        self.reset_completed_frame_target();

        // Pass initialization and encoding may re-enter RenderContext. Do not
        // hold the pass-list lock while invoking user/pass code or resource
        // creation can deadlock against this list.
        let mut passes = {
            let mut stored_passes = self.passes.write().unwrap();
            std::mem::take(&mut *stored_passes)
        };

        for (pass, is_enabled) in passes.iter_mut() {
            if *is_enabled {
                if pass.should_init(self) {
                    pass.init(self);
                }
                pass.reset(self);
            }
        }
        if let Some(surface) = self.surface.read().unwrap().as_ref() {
            for (pass, is_enabled) in passes.iter_mut() {
                if *is_enabled && pass.is_active(self) {
                    pass.update(self, &surface.surface_view, &mut command_buffer);
                }
            }
        }

        self.passes.write().unwrap().extend(passes);
        self.binding_data_buffer().clear_buffers_changed();
        self.set_command_buffer(command_buffer);
    }
}
