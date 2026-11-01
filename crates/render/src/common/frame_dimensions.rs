//! Authoritative dimensions for one rendered frame.

const WORKGROUP_SIZE: u32 = 8;
const RENDER_SOURCE_WIDTH: u32 = 1920;
const RENDER_SOURCE_HEIGHT: u32 = 1080;
pub const AREA_REDUCTION_CHUNK_SIZE: u32 = 256;
pub const UPSCALE_ACCUMULATION_RECORD_BYTES: u64 = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extent2d {
    pub width: u32,
    pub height: u32,
}

impl Extent2d {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn pixel_count(self) -> Result<u32, FrameDimensionsError> {
        self.width
            .checked_mul(self.height)
            .ok_or(FrameDimensionsError::PixelCountOverflow {
                width: self.width,
                height: self.height,
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDimensionsError {
    PixelCountOverflow { width: u32, height: u32 },
    DispatchOverflow { width: u32, height: u32 },
    StorageSizeOverflow { width: u32, height: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpscaleStorageRequirements {
    pub output_bytes: u64,
    pub area_scratch_bytes: u64,
    pub area_scratch_records: u64,
    pub partials_per_pixel: u32,
    pub content_pixel_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameResizeError {
    InvalidDimensions(FrameDimensionsError),
    StorageBufferLimitExceeded {
        surface_width: u32,
        surface_height: u32,
        resource: &'static str,
        requested_bytes: u64,
        max_storage_buffer_binding_size: u64,
        max_buffer_size: u64,
    },
}

impl std::fmt::Display for FrameResizeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDimensions(error) => {
                write!(formatter, "invalid frame dimensions: {error:?}")
            }
            Self::StorageBufferLimitExceeded {
                surface_width,
                surface_height,
                resource,
                requested_bytes,
                max_storage_buffer_binding_size,
                max_buffer_size,
            } => write!(
                formatter,
                "unsupported surface extent {surface_width}x{surface_height}: {resource} requires {requested_bytes} bytes, exceeding at least one negotiated limit (max_storage_buffer_binding_size={max_storage_buffer_binding_size}, max_buffer_size={max_buffer_size})"
            ),
        }
    }
}

impl std::error::Error for FrameResizeError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderTargetResolution {
    Surface,
    Render,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentationRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameDimensions {
    pub surface: Extent2d,
    pub render: Extent2d,
    pub presentation_rect: PresentationRect,
    /// Number of pixels between rows in output/surface storage buffers.
    pub storage_stride: u32,
    /// Number of pixels between rows in fixed render/source buffers.
    pub render_stride: u32,
    /// Workgroup counts for the render extent, not pixel counts.
    pub dispatch: [u32; 2],
}

impl FrameDimensions {
    pub fn new(width: u32, height: u32) -> Result<Self, FrameDimensionsError> {
        let surface = Extent2d::new(width.max(1), height.max(1));
        let render = Extent2d::new(RENDER_SOURCE_WIDTH, RENDER_SOURCE_HEIGHT);
        let presentation_rect = contain_fit_rect(render, surface);
        surface.pixel_count()?;
        render.pixel_count()?;
        let dispatch = [
            dispatch_for(render.width, render.height)?,
            dispatch_for(render.height, render.width)?,
        ];
        Ok(Self {
            surface,
            render,
            presentation_rect,
            storage_stride: surface.width,
            render_stride: render.width,
            dispatch,
        })
    }

    pub const fn render_dimensions(self) -> (u32, u32) {
        (self.render.width, self.render.height)
    }

    pub const fn extent_for_resolution(self, resolution: RenderTargetResolution) -> Extent2d {
        match resolution {
            RenderTargetResolution::Surface => self.surface,
            RenderTargetResolution::Render => self.render,
        }
    }

    /// Number of mip levels required to cover the output extent.
    pub fn hiz_mip_count(self) -> u32 {
        Self::mip_count_for_extent(self.surface)
    }

    /// Number of mip levels required to cover the render extent.
    pub fn render_hiz_mip_count(self) -> u32 {
        Self::mip_count_for_extent(self.render)
    }

    fn mip_count_for_extent(extent: Extent2d) -> u32 {
        let mut largest = extent.width.max(extent.height);
        let mut count = 1;
        while largest > 1 {
            largest /= 2;
            count += 1;
        }
        count
    }

    pub fn storage_pixel_count(self) -> Result<u32, FrameDimensionsError> {
        self.storage_stride.checked_mul(self.surface.height).ok_or(
            FrameDimensionsError::PixelCountOverflow {
                width: self.storage_stride,
                height: self.surface.height,
            },
        )
    }

    pub fn upscale_storage_requirements(
        self,
    ) -> Result<UpscaleStorageRequirements, FrameDimensionsError> {
        let output_pixels = self.storage_pixel_count()?;
        let output_bytes = u64::from(output_pixels)
            .checked_mul(UPSCALE_ACCUMULATION_RECORD_BYTES)
            .ok_or(FrameDimensionsError::StorageSizeOverflow {
                width: self.surface.width,
                height: self.surface.height,
            })?;
        let rect = self.presentation_rect;
        if rect.width == 0 || rect.height == 0 {
            return Err(FrameDimensionsError::StorageSizeOverflow {
                width: self.surface.width,
                height: self.surface.height,
            });
        }

        let is_downscale = rect.width < self.render.width || rect.height < self.render.height;
        let max_footprint_width = self.render.width.div_ceil(rect.width).saturating_add(1);
        let max_footprint_height = self.render.height.div_ceil(rect.height).saturating_add(1);
        let max_footprint_pixels = u64::from(max_footprint_width)
            .checked_mul(u64::from(max_footprint_height))
            .ok_or(FrameDimensionsError::StorageSizeOverflow {
                width: self.surface.width,
                height: self.surface.height,
            })?;
        let partials_per_pixel =
            if is_downscale && max_footprint_pixels > u64::from(AREA_REDUCTION_CHUNK_SIZE) {
                max_footprint_pixels.div_ceil(u64::from(AREA_REDUCTION_CHUNK_SIZE)) as u32
            } else {
                0
            };
        let content_pixel_count = rect.width.checked_mul(rect.height).ok_or(
            FrameDimensionsError::StorageSizeOverflow {
                width: rect.width,
                height: rect.height,
            },
        )?;
        let area_scratch_records = if partials_per_pixel == 0 {
            1
        } else {
            u64::from(content_pixel_count)
                .checked_mul(u64::from(partials_per_pixel))
                .ok_or(FrameDimensionsError::StorageSizeOverflow {
                    width: rect.width,
                    height: rect.height,
                })?
        };
        let area_scratch_bytes = area_scratch_records
            .checked_mul(UPSCALE_ACCUMULATION_RECORD_BYTES)
            .ok_or(FrameDimensionsError::StorageSizeOverflow {
                width: rect.width,
                height: rect.height,
            })?;

        Ok(UpscaleStorageRequirements {
            output_bytes,
            area_scratch_bytes,
            area_scratch_records,
            partials_per_pixel,
            content_pixel_count,
        })
    }

    pub fn render_pixel_count(self) -> Result<u32, FrameDimensionsError> {
        self.render.pixel_count()
    }
}

fn contain_fit_rect(render: Extent2d, surface: Extent2d) -> PresentationRect {
    let render_width = u64::from(render.width);
    let render_height = u64::from(render.height);
    let surface_width = u64::from(surface.width);
    let surface_height = u64::from(surface.height);
    let (width, height) = if surface_width * render_height <= surface_height * render_width {
        (
            surface.width,
            (surface_width * render_height / render_width).max(1) as u32,
        )
    } else {
        (
            (surface_height * render_width / render_height).max(1) as u32,
            surface.height,
        )
    };
    PresentationRect {
        x: (surface.width - width) / 2,
        y: (surface.height - height) / 2,
        width,
        height,
    }
}

fn dispatch_for(width: u32, height: u32) -> Result<u32, FrameDimensionsError> {
    width
        .checked_add(WORKGROUP_SIZE - 1)
        .map(|value| value / WORKGROUP_SIZE)
        .ok_or(FrameDimensionsError::DispatchOverflow { width, height })
}
