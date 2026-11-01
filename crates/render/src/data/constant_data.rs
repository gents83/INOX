use std::sync::{Arc, RwLock};

use inox_math::{matrix4_to_array, Mat4Ops, MatBase, Matrix4, VecBase, Vector2};
use inox_uid::Uid;

use crate::{
    declare_as_binding, AsBinding, PresentationRect, RenderContext, DEFAULT_FOV, DEFAULT_HEIGHT,
    DEFAULT_WIDTH, ENV_MAP_UID, LUT_PBR_CHARLIE_UID, LUT_PBR_GGX_UID,
};

pub const CONSTANT_DATA_FLAGS_NONE: u32 = 0;
pub const CONSTANT_DATA_FLAGS_USE_IBL: u32 = 1;
pub const CONSTANT_DATA_FLAGS_DISPLAY_MESHLETS: u32 = 1 << 1;
pub const CONSTANT_DATA_FLAGS_DISPLAY_MESHLETS_LOD_LEVEL: u32 = 1 << 2;
pub const CONSTANT_DATA_FLAGS_DISPLAY_RADIANCE_BUFFER: u32 = 1 << 3;
pub const CONSTANT_DATA_FLAGS_DISPLAY_DEPTH_BUFFER: u32 = 1 << 4;
pub const CONSTANT_DATA_FLAGS_DISPLAY_PATHTRACE: u32 = 1 << 5;
pub const CONSTANT_DATA_FLAGS_DISPLAY_NORMALS: u32 = 1 << 6;
pub const CONSTANT_DATA_FLAGS_DISPLAY_TANGENT: u32 = 1 << 7;
pub const CONSTANT_DATA_FLAGS_DISPLAY_BITANGENT: u32 = 1 << 8;
pub const CONSTANT_DATA_FLAGS_DISPLAY_BASE_COLOR: u32 = 1 << 9;
pub const CONSTANT_DATA_FLAGS_DISPLAY_METALLIC: u32 = 1 << 10;
pub const CONSTANT_DATA_FLAGS_DISPLAY_ROUGHNESS: u32 = 1 << 11;
pub const CONSTANT_DATA_FLAGS_DISPLAY_UV_0: u32 = 1 << 12;
pub const CONSTANT_DATA_FLAGS_DISPLAY_UV_1: u32 = 1 << 13;
pub const CONSTANT_DATA_FLAGS_DISPLAY_UV_2: u32 = 1 << 14;
pub const CONSTANT_DATA_FLAGS_DISPLAY_UV_3: u32 = 1 << 15;
pub const CONSTANT_DATA_FLAGS_WAVEFRONT_DIAGNOSTICS: u32 = 1 << 16;

pub const DENOISER_NONE: u32 = 0;
pub const DENOISER_TEMPORAL_VARIANCE: u32 = 1;
pub const DENOISER_BILATERAL: u32 = 2;
pub const UPSCALER_NATIVE: u32 = 0;
pub const UPSCALER_TEMPORAL: u32 = 1;
pub const UPSCALER_SPATIAL: u32 = 2;
pub const MIN_TARGET_SPP: u32 = 1;
pub const MAX_TARGET_SPP: u32 = 256;
pub const DEFAULT_TARGET_SPP: u32 = MAX_TARGET_SPP;
pub const MIN_SECONDARY_NEE_SAMPLES: u32 = 1;
pub const MAX_SECONDARY_NEE_SAMPLES: u32 = 4;
pub const DEFAULT_SECONDARY_NEE_SAMPLES: u32 = MIN_SECONDARY_NEE_SAMPLES;
pub const MAX_PRIMARY_RAYS_PER_FRAME: u32 = DEFAULT_WIDTH * DEFAULT_HEIGHT;
const SAMPLING_SETTINGS_TARGET_SPP_MASK: u32 = 0x0000_ffff;
const SAMPLING_SETTINGS_NEE_SAMPLES_SHIFT: u32 = 16;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConstantData {
    view: [[f32; 4]; 4],
    inv_view: [[f32; 4]; 4],
    proj: [[f32; 4]; 4],
    view_proj: [[f32; 4]; 4],
    inverse_view_proj: [[f32; 4]; 4],
    screen_size: [f32; 2],
    render_size: [f32; 2],
    frame_index: u32,
    flags: u32,
    debug_uv_coords: [f32; 2],
    tlas_starting_index: u32,
    num_bounces: u32,
    lut_pbr_charlie_texture_index: u32,
    lut_pbr_ggx_texture_index: u32,
    env_map_texture_index: u32,
    num_lights: u32,
    forced_lod_level: i32,
    camera_near: f32,
    camera_far: f32,
    camera_fov: f32,
    denoiser_mode: u32,
    upscaler_mode: u32,
    max_transparency_layers: u32,
    max_path_depth: u32,
    min_roulette_depth: u32,
    environment_texture_index: u32,
    history_epoch: u32,
    frame_serial: u32,
    sampling_settings: u32,
    max_rays_per_frame: u32,
    presentation_rect: [u32; 4],
}

impl Default for ConstantData {
    fn default() -> Self {
        Self {
            view: Matrix4::default_identity().into(),
            inv_view: Matrix4::default_identity().into(),
            proj: Matrix4::default_identity().into(),
            view_proj: Matrix4::default_identity().into(),
            inverse_view_proj: Matrix4::default_identity().into(),
            screen_size: [DEFAULT_WIDTH as _, DEFAULT_HEIGHT as _],
            render_size: [DEFAULT_WIDTH as _, DEFAULT_HEIGHT as _],
            frame_index: 0,
            flags: 0,
            debug_uv_coords: [0.; 2],
            tlas_starting_index: 0,
            num_bounces: 2,
            lut_pbr_charlie_texture_index: 0,
            lut_pbr_ggx_texture_index: 0,
            env_map_texture_index: 0,
            num_lights: 0,
            forced_lod_level: -1,
            camera_near: 0.,
            camera_far: 0.,
            camera_fov: DEFAULT_FOV,
            denoiser_mode: DENOISER_TEMPORAL_VARIANCE,
            upscaler_mode: UPSCALER_NATIVE,
            max_transparency_layers: 4,
            max_path_depth: 2,
            min_roulette_depth: 2,
            environment_texture_index: u32::MAX,
            history_epoch: 1,
            frame_serial: 0,
            sampling_settings: DEFAULT_TARGET_SPP
                | (DEFAULT_SECONDARY_NEE_SAMPLES << SAMPLING_SETTINGS_NEE_SAMPLES_SHIFT),
            max_rays_per_frame: MAX_PRIMARY_RAYS_PER_FRAME,
            presentation_rect: [0, 0, DEFAULT_WIDTH, DEFAULT_HEIGHT],
        }
    }
}
declare_as_binding!(ConstantData);

pub type ConstantDataRw = Arc<RwLock<ConstantData>>;

impl ConstantData {
    pub fn tlas_starting_index(&self) -> u32 {
        self.tlas_starting_index
    }
    pub fn add_flag(&mut self, render_context: &RenderContext, flag: u32) -> &mut Self {
        if self.flags & flag == 0 {
            self.flags |= flag;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn toggle_flag(&mut self, render_context: &RenderContext, flag: u32) -> &mut Self {
        self.flags ^= flag;
        self.mark_as_dirty(render_context);
        self
    }
    pub fn remove_flag(&mut self, render_context: &RenderContext, flag: u32) -> &mut Self {
        if self.flags & flag == flag {
            self.flags &= !flag;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn set_flags(&mut self, render_context: &RenderContext, flags: u32) -> &mut Self {
        self.flags = flags;
        self.mark_as_dirty(render_context);
        self
    }
    pub fn set_frame_index(
        &mut self,
        render_context: &RenderContext,
        frame_index: u32,
    ) -> &mut Self {
        if self.frame_index != frame_index {
            self.frame_index = frame_index;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn frame_index(&self) -> u32 {
        self.frame_index
    }

    /// Advance the temporal-history epoch whenever scene or camera inputs
    /// change.  Accumulator flags store the epoch, so the GPU can invalidate
    /// history without a CPU readback or a full buffer clear.
    pub fn invalidate_history(&mut self, render_context: &RenderContext) -> &mut Self {
        self.history_epoch = self.history_epoch.wrapping_add(1).max(1);
        self.frame_index = 0;
        self.mark_as_dirty(render_context);
        self
    }
    pub fn history_epoch(&self) -> u32 {
        self.history_epoch
    }
    pub fn frame_serial(&self) -> u32 {
        self.frame_serial
    }
    pub fn target_spp(&self) -> u32 {
        (self.sampling_settings & SAMPLING_SETTINGS_TARGET_SPP_MASK)
            .clamp(MIN_TARGET_SPP, MAX_TARGET_SPP)
    }
    pub fn set_target_spp(&mut self, render_context: &RenderContext, target: u32) -> &mut Self {
        let target = target.clamp(MIN_TARGET_SPP, MAX_TARGET_SPP);
        let settings = (self.sampling_settings & !SAMPLING_SETTINGS_TARGET_SPP_MASK) | target;
        if self.sampling_settings != settings {
            self.sampling_settings = settings;
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn secondary_nee_samples(&self) -> u32 {
        ((self.sampling_settings >> SAMPLING_SETTINGS_NEE_SAMPLES_SHIFT) & 0xffff)
            .clamp(MIN_SECONDARY_NEE_SAMPLES, MAX_SECONDARY_NEE_SAMPLES)
    }
    pub fn set_secondary_nee_samples(
        &mut self,
        render_context: &RenderContext,
        samples: u32,
    ) -> &mut Self {
        let samples = samples.clamp(MIN_SECONDARY_NEE_SAMPLES, MAX_SECONDARY_NEE_SAMPLES);
        let settings = (self.sampling_settings & SAMPLING_SETTINGS_TARGET_SPP_MASK)
            | (samples << SAMPLING_SETTINGS_NEE_SAMPLES_SHIFT);
        if self.sampling_settings != settings {
            self.sampling_settings = settings;
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn max_rays_per_frame(&self) -> u32 {
        self.max_rays_per_frame
    }
    pub fn set_max_rays_per_frame(
        &mut self,
        render_context: &RenderContext,
        rays: u32,
    ) -> &mut Self {
        let rays = rays.clamp(1, MAX_PRIMARY_RAYS_PER_FRAME);
        if self.max_rays_per_frame != rays {
            self.max_rays_per_frame = rays;
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn set_num_bounces(&mut self, render_context: &RenderContext, n: u32) -> &mut Self {
        let n = n.min(8);
        if self.num_bounces != n || self.max_path_depth != n {
            self.num_bounces = n;
            self.max_path_depth = n;
            self.min_roulette_depth = self.min_roulette_depth.min(n.saturating_sub(1));
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn num_bounces(&self) -> u32 {
        self.num_bounces
    }
    pub fn set_num_lights(&mut self, render_context: &RenderContext, n: u32) -> &mut Self {
        if self.num_lights != n {
            self.num_lights = n;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn num_lights(&self) -> u32 {
        self.num_lights
    }
    pub fn set_forced_lod_level(&mut self, render_context: &RenderContext, n: i32) -> &mut Self {
        if self.forced_lod_level != n {
            self.forced_lod_level = n;
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn forced_lod_level(&self) -> i32 {
        self.forced_lod_level
    }
    pub fn set_denoiser_mode(&mut self, render_context: &RenderContext, mode: u32) -> &mut Self {
        if self.denoiser_mode != mode {
            self.denoiser_mode = mode;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn denoiser_mode(&self) -> u32 {
        self.denoiser_mode
    }
    pub fn set_upscaler_mode(&mut self, render_context: &RenderContext, mode: u32) -> &mut Self {
        if self.upscaler_mode != mode {
            self.upscaler_mode = mode;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn upscaler_mode(&self) -> u32 {
        self.upscaler_mode
    }
    pub fn set_presentation_rect(
        &mut self,
        render_context: &RenderContext,
        rect: PresentationRect,
    ) -> &mut Self {
        let rect = [rect.x, rect.y, rect.width, rect.height];
        if self.presentation_rect != rect {
            self.presentation_rect = rect;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn presentation_rect(&self) -> PresentationRect {
        PresentationRect {
            x: self.presentation_rect[0],
            y: self.presentation_rect[1],
            width: self.presentation_rect[2],
            height: self.presentation_rect[3],
        }
    }
    pub fn set_max_transparency_layers(
        &mut self,
        render_context: &RenderContext,
        layers: u32,
    ) -> &mut Self {
        let layers = layers.clamp(1, 16);
        if self.max_transparency_layers != layers {
            self.max_transparency_layers = layers;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn max_transparency_layers(&self) -> u32 {
        self.max_transparency_layers
    }
    pub fn set_max_path_depth(&mut self, render_context: &RenderContext, depth: u32) -> &mut Self {
        let depth = depth.min(8);
        let roulette_depth = self.min_roulette_depth.min(depth.saturating_sub(1));
        if self.max_path_depth != depth
            || self.num_bounces != depth
            || self.min_roulette_depth != roulette_depth
        {
            self.max_path_depth = depth;
            self.num_bounces = depth;
            self.min_roulette_depth = roulette_depth;
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn max_path_depth(&self) -> u32 {
        self.max_path_depth
    }
    pub fn set_min_roulette_depth(
        &mut self,
        render_context: &RenderContext,
        depth: u32,
    ) -> &mut Self {
        let depth = depth.min(self.max_path_depth.saturating_sub(1));
        if self.min_roulette_depth != depth {
            self.min_roulette_depth = depth;
            self.invalidate_history(render_context);
        }
        self
    }
    pub fn min_roulette_depth(&self) -> u32 {
        self.min_roulette_depth
    }
    pub fn set_environment_texture_index(
        &mut self,
        render_context: &RenderContext,
        index: u32,
    ) -> &mut Self {
        if self.environment_texture_index != index {
            self.environment_texture_index = index;
            self.env_map_texture_index = index;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn environment_texture_index(&self) -> u32 {
        self.environment_texture_index
    }
    #[allow(non_snake_case)]
    pub fn set_LUT(
        &mut self,
        render_context: &RenderContext,
        lut_id: &Uid,
        texture_index: u32,
    ) -> &mut Self {
        if *lut_id == LUT_PBR_CHARLIE_UID {
            self.lut_pbr_charlie_texture_index = texture_index;
            self.mark_as_dirty(render_context);
        } else if *lut_id == LUT_PBR_GGX_UID {
            self.lut_pbr_ggx_texture_index = texture_index;
            self.mark_as_dirty(render_context);
        } else if *lut_id == ENV_MAP_UID {
            self.env_map_texture_index = texture_index;
            self.environment_texture_index = texture_index;
            self.mark_as_dirty(render_context);
        }
        self
    }
    pub fn update(
        &mut self,
        render_context: &RenderContext,
        view_proj_near_far_fov: (Matrix4, Matrix4, f32, f32, f32),
        screen_size_and_debug_coords: (Vector2, Vector2),
        render_size: Vector2,
        tlas_starting_index: u32,
    ) -> bool {
        let v = matrix4_to_array(view_proj_near_far_fov.0);
        let p = matrix4_to_array(view_proj_near_far_fov.1);
        let render_size: [f32; 2] = render_size.into();
        let history_changed = self.view != v
            || self.proj != p
            || self.screen_size[0] != screen_size_and_debug_coords.0.x
            || self.screen_size[1] != screen_size_and_debug_coords.0.y
            || self.render_size != render_size;
        if history_changed {
            self.frame_index = 0;
        }
        self.view = v;
        self.inv_view = matrix4_to_array(view_proj_near_far_fov.0.inverse());
        self.proj = p;
        self.camera_near = view_proj_near_far_fov.2;
        self.camera_far = view_proj_near_far_fov.3;
        self.camera_fov = view_proj_near_far_fov.4;
        self.view_proj = matrix4_to_array(view_proj_near_far_fov.1 * view_proj_near_far_fov.0);
        self.inverse_view_proj =
            matrix4_to_array((view_proj_near_far_fov.1 * view_proj_near_far_fov.0).inverse());
        self.screen_size = screen_size_and_debug_coords.0.into();
        self.render_size = render_size;
        self.debug_uv_coords = (screen_size_and_debug_coords
            .1
            .div(screen_size_and_debug_coords.0))
        .into();
        self.tlas_starting_index = tlas_starting_index;
        self.frame_serial = self.frame_serial.wrapping_add(1).max(1);
        if self.flags & CONSTANT_DATA_FLAGS_DISPLAY_PATHTRACE == 0 {
            self.frame_index += 1;
        }
        if history_changed {
            self.invalidate_history(render_context);
        } else {
            self.mark_as_dirty(render_context);
        }
        true
    }
    pub fn set_screen_size(
        &mut self,
        render_context: &RenderContext,
        width: u32,
        height: u32,
    ) -> &mut Self {
        let screen_size = [width as f32, height as f32];
        if self.screen_size != screen_size {
            self.screen_size = screen_size;
            self.invalidate_history(render_context);
        }
        self
    }

    pub fn set_render_size(
        &mut self,
        render_context: &RenderContext,
        width: u32,
        height: u32,
    ) -> &mut Self {
        let render_size = [width as f32, height as f32];
        if self.render_size != render_size {
            self.render_size = render_size;
            self.mark_as_dirty(render_context);
        }
        self
    }

    pub fn screen_size(&self) -> [f32; 2] {
        self.screen_size
    }

    pub fn render_size(&self) -> [f32; 2] {
        self.render_size
    }

    pub fn view(&self) -> [[f32; 4]; 4] {
        self.view
    }
    pub fn proj(&self) -> [[f32; 4]; 4] {
        self.proj
    }
    pub fn inverse_view_proj(&self) -> [[f32; 4]; 4] {
        self.inverse_view_proj
    }
}
