use inox_bitmask::bitmask;
use inox_serialize::{Deserialize, Serialize, SerializeFile};

use crate::print_field_size;

#[bitmask]
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(crate = "inox_serialize")]
pub enum LightType {
    None = 0,
    Directional = 1,
    Point = 1 << 1,
    Spot = 1 << 2,
}

/// Marker stored in GPULight padding for packed synthetic emissive representatives.
pub const GPULIGHT_SYNTHETIC_EMISSIVE_MARKER: u32 = 0x5746_454d;

#[repr(C)]
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy)]
#[serde(crate = "inox_serialize")]
pub struct GPULight {
    pub position: [f32; 3],
    pub light_type: u32,
    pub direction: [f32; 3],
    pub intensity: f32,
    pub color: [f32; 3],
    pub range: f32,
    pub inner_cone_angle: f32,
    pub outer_cone_angle: f32,
    pub _padding1: f32,
    pub _padding2: f32,
}

impl SerializeFile for GPULight {
    fn extension() -> &'static str {
        "light"
    }
}

impl Default for GPULight {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            light_type: LightType::None.into(),
            direction: [0.; 3],
            intensity: 1.,
            color: [1.; 3],
            range: 0.,
            inner_cone_angle: 0.,
            outer_cone_angle: core::f32::consts::PI / 4.,
            _padding1: 0.,
            _padding2: 0.,
        }
    }
}

impl GPULight {
    /// Tags a packed synthetic emitter with its source scene-instance index.
    pub fn set_synthetic_emissive_source_instance(&mut self, instance_id: u32) {
        self._padding1 = f32::from_bits(instance_id);
        self._padding2 = f32::from_bits(GPULIGHT_SYNTHETIC_EMISSIVE_MARKER);
    }

    /// Returns the source instance for a synthetic emissive representative.
    pub fn synthetic_emissive_source_instance(&self) -> Option<u32> {
        (self._padding2.to_bits() == GPULIGHT_SYNTHETIC_EMISSIVE_MARKER)
            .then(|| self._padding1.to_bits())
    }

    /// Clears metadata from an ordinary punctual light before scene packing.
    pub fn clear_synthetic_emissive_source_instance(&mut self) {
        self._padding1 = 0.0;
        self._padding2 = 0.0;
    }

    /// Returns the finite, non-negative importance used by packed light sampling.
    pub fn sampling_power(&self) -> f32 {
        let color_luminance =
            self.color[0] * 0.2126 + self.color[1] * 0.7152 + self.color[2] * 0.0722;
        let power = self.intensity * color_luminance;
        if power.is_finite() && power > 0.0 {
            power
        } else {
            0.0
        }
    }

    #[allow(deref_nullptr)]
    pub fn debug_size(alignment_size: usize) {
        let total_size = std::mem::size_of::<Self>();
        println!("LightData info: Total size [{total_size}]");

        let mut s = 0;
        print_field_size!(s, position, [f32; 3], 1);
        print_field_size!(s, light_type, u32, 1);
        print_field_size!(s, color, [f32; 4], 1);
        print_field_size!(s, intensity, f32, 1);
        print_field_size!(s, range, f32, 1);
        print_field_size!(s, inner_cone_angle, f32, 1);
        print_field_size!(s, outer_cone_angle, f32, 1);

        println!(
            "Alignment result: {} -> {}",
            if s == total_size && s % alignment_size == 0 {
                "OK"
            } else {
                "TO ALIGN"
            },
            (s as f32 / alignment_size as f32).ceil() as usize * alignment_size
        );
    }
}
