//! Post-processing bloom, ACES filmic tonemapping, and color grading presets.

use pp_base::Vec3;

/// Artistic color grading presets for PlayPilot scenes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ColorGradingPreset {
    /// Balanced filmic baseline with neutral tinting.
    Neutral,
    /// Warm amber highlights and deep olive-brown shadows.
    ErdtreeGold,
    /// Desaturated cold slate look for ash-covered ruins.
    AshenBleak,
    /// High-contrast crimson-stained eclipse grading.
    BloodEclipse,
}

/// Parameters driving the final color-grading and lens-effects pass.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ColorGradingParams {
    /// Contrast pivot multiplier (`1.0` = neutral).
    pub contrast: f32,
    /// Saturation multiplier (`1.0` = neutral, `0.0` = grayscale).
    pub saturation: f32,
    /// Exposure adjustment in photographic stops (`EV`).
    pub exposure: f32,
    /// Radial corner darkening factor (`0.0..=1.0`).
    pub vignette_strength: f32,
    /// Radial RGB chromatic aberration offset strength.
    pub chromatic_aberration: f32,
    /// Multiplicative RGB tint applied in shadow tones.
    pub shadow_tint: Vec3,
    /// Multiplicative RGB tint applied in highlight tones.
    pub highlight_tint: Vec3,
}

/// Returns the tuned [`ColorGradingParams`] for `preset`.
pub const fn color_grading_params(preset: ColorGradingPreset) -> ColorGradingParams {
    match preset {
        ColorGradingPreset::Neutral => ColorGradingParams {
            contrast: 1.0,
            saturation: 1.0,
            exposure: 0.0,
            vignette_strength: 0.12,
            chromatic_aberration: 0.0,
            shadow_tint: Vec3::new(1.0, 1.0, 1.0),
            highlight_tint: Vec3::new(1.0, 1.0, 1.0),
        },
        ColorGradingPreset::ErdtreeGold => ColorGradingParams {
            contrast: 1.12,
            saturation: 1.02,
            exposure: 0.12,
            vignette_strength: 0.24,
            chromatic_aberration: 0.0012,
            shadow_tint: Vec3::new(0.88, 0.90, 0.96),
            highlight_tint: Vec3::new(1.07, 1.00, 0.85),
        },
        ColorGradingPreset::AshenBleak => ColorGradingParams {
            contrast: 1.18,
            saturation: 0.68,
            exposure: -0.15,
            vignette_strength: 0.34,
            chromatic_aberration: 0.0020,
            shadow_tint: Vec3::new(0.88, 0.94, 1.02),
            highlight_tint: Vec3::new(0.96, 0.97, 1.0),
        },
        ColorGradingPreset::BloodEclipse => ColorGradingParams {
            contrast: 1.22,
            saturation: 1.04,
            exposure: -0.32,
            vignette_strength: 0.40,
            chromatic_aberration: 0.0030,
            shadow_tint: Vec3::new(0.90, 0.82, 0.92),
            highlight_tint: Vec3::new(1.10, 0.88, 0.80),
        },
    }
}

/// Configuration for separable HDR bloom extraction and upsampling.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BloomParams {
    /// Whether bloom is enabled for the frame.
    pub enabled: bool,
    /// Linear luminance threshold where bloom begins extracting.
    pub threshold: f32,
    /// Soft knee width around `threshold`.
    pub soft_knee: f32,
    /// Additive bloom composite strength.
    pub intensity: f32,
    /// Number of downsample/upsample pyramid mip levels.
    pub mip_levels: u32,
}

impl BloomParams {
    /// Derives bloom parameters harmonized with `preset`.
    pub const fn from_preset(preset: ColorGradingPreset) -> Self {
        match preset {
            ColorGradingPreset::Neutral => Self {
                enabled: true,
                threshold: 1.0,
                soft_knee: 0.5,
                intensity: 0.20,
                mip_levels: 5,
            },
            ColorGradingPreset::ErdtreeGold => Self {
                enabled: true,
                threshold: 0.85,
                soft_knee: 0.6,
                intensity: 0.34,
                mip_levels: 6,
            },
            ColorGradingPreset::AshenBleak => Self {
                enabled: true,
                threshold: 1.2,
                soft_knee: 0.45,
                intensity: 0.16,
                mip_levels: 5,
            },
            ColorGradingPreset::BloodEclipse => Self {
                enabled: true,
                threshold: 0.75,
                soft_knee: 0.55,
                intensity: 0.38,
                mip_levels: 6,
            },
        }
    }
}

impl Default for BloomParams {
    fn default() -> Self {
        Self::from_preset(ColorGradingPreset::Neutral)
    }
}

/// Evaluates the Narkowicz fitted ACES filmic tonemapping curve for one channel.
///
/// Negative values and `NaN` clamp to `0.0`; positive infinity saturates to `1.0`.
#[inline]
pub fn aces_tonemap_scalar(x: f32) -> f32 {
    if x.is_nan() || x <= 0.0 {
        return 0.0;
    }
    if x.is_infinite() {
        return 1.0;
    }
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    let num = x * (a * x + b);
    let den = x * (c * x + d) + e;
    if !num.is_finite() || !den.is_finite() {
        return 1.0;
    }
    (num / den).clamp(0.0, 1.0)
}

/// Evaluates the ACES filmic tonemapping curve component-wise across linear RGB.
#[inline]
pub fn aces_tonemap(color: Vec3) -> Vec3 {
    Vec3::new(
        aces_tonemap_scalar(color.x),
        aces_tonemap_scalar(color.y),
        aces_tonemap_scalar(color.z),
    )
}
