//! Post-processing bloom, ACES and AgX tonemapping, and color grading lookup tables.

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

/// Display transform mapping scene-linear HDR to displayable color.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Tonemapper {
    /// Fitted ACES RRT and sRGB ODT: punchy contrast with highlights rolling to white.
    #[default]
    Aces,
    /// AgX base look: gentler contrast that keeps saturated lights from skewing hue.
    AgX,
}

fn mul_rows(rows: [Vec3; 3], v: Vec3) -> Vec3 {
    Vec3::new(rows[0].dot(v), rows[1].dot(v), rows[2].dot(v))
}

/// Applies `mapper` to a scene-linear color, returning display-linear RGB in `[0, 1]`.
pub fn tonemap(color: Vec3, mapper: Tonemapper) -> Vec3 {
    let color = if color.is_finite() {
        color.max(Vec3::ZERO)
    } else {
        Vec3::ZERO
    };
    let mapped = match mapper {
        Tonemapper::Aces => {
            // The fit expects exposure about 1.8 times above display-referred middle grey.
            let v = mul_rows(
                [
                    Vec3::new(0.59719, 0.35458, 0.04823),
                    Vec3::new(0.07600, 0.90834, 0.01566),
                    Vec3::new(0.02840, 0.13383, 0.83777),
                ],
                color * 1.8,
            );
            let num = v * (v + 0.024_578_6) - 0.000_090_537;
            let den = v * (v * 0.983_729 + 0.432_951) + 0.238_081;
            mul_rows(
                [
                    Vec3::new(1.60475, -0.53108, -0.07367),
                    Vec3::new(-0.10208, 1.10813, -0.00605),
                    Vec3::new(-0.00327, -0.07276, 1.07602),
                ],
                num / den,
            )
        }
        Tonemapper::AgX => {
            let inset = mul_rows(
                [
                    Vec3::new(0.842_479, 0.078_434, 0.079_224),
                    Vec3::new(0.042_328, 0.878_469, 0.079_166),
                    Vec3::new(0.042_376, 0.078_434, 0.879_143),
                ],
                color,
            );
            let curve = |v: f32| {
                let x = ((v.max(1e-10).log2() + 12.473_93) / 16.5).clamp(0.0, 1.0);
                let x2 = x * x;
                let x4 = x2 * x2;
                15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x
                    + 0.4298 * x2
                    + 0.1191 * x
                    - 0.002_32
            };
            let encoded = mul_rows(
                [
                    Vec3::new(1.196_879, -0.098_021, -0.099_030),
                    Vec3::new(-0.052_897, 1.151_903, -0.098_961),
                    Vec3::new(-0.052_972, -0.098_043, 1.151_074),
                ],
                Vec3::new(curve(inset.x), curve(inset.y), curve(inset.z)),
            );
            encoded.max(Vec3::ZERO).powf(2.2)
        }
    };
    mapped.clamp(Vec3::ZERO, Vec3::ONE)
}

/// Edge length of the lookup table returned by [`build_color_lut`].
pub const COLOR_LUT_SIZE: u32 = 32;
/// Lowest scene luminance exponent covered by the lookup table shaper.
pub const COLOR_LUT_MIN_EV: f32 = -10.0;
/// Highest scene luminance exponent covered by the lookup table shaper.
pub const COLOR_LUT_MAX_EV: f32 = 6.0;

const LUMA: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);

/// Exposes, tonemaps, and grades one scene-linear color into display-linear RGB.
pub fn grade_color(color: Vec3, params: &ColorGradingParams, mapper: Tonemapper) -> Vec3 {
    let mapped = tonemap(color * params.exposure.exp2(), mapper);
    let blend = ((mapped.dot(LUMA) - 0.18) / 0.67).clamp(0.0, 1.0);
    let blend = blend * blend * (3.0 - 2.0 * blend);
    let tinted = mapped * params.shadow_tint.lerp(params.highlight_tint, blend);
    // Power contrast around middle grey deepens shadows without clipping them to black.
    let contrast = 1.0 + (params.contrast - 1.0) * 0.65;
    let contrasted = ((tinted / 0.18).powf(contrast) * 0.18).min(Vec3::ONE);
    Vec3::splat(contrasted.dot(LUMA))
        .lerp(contrasted, params.saturation)
        .clamp(Vec3::ZERO, Vec3::ONE)
}

fn encode_srgb(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Bakes tonemapping and grading into a `COLOR_LUT_SIZE`³ table of `Rgb10a2Unorm` texels.
///
/// Axes are red, green, blue in log2 space between [`COLOR_LUT_MIN_EV`] and
/// [`COLOR_LUT_MAX_EV`]. Texels hold sRGB-encoded display color.
pub fn build_color_lut(params: &ColorGradingParams, mapper: Tonemapper) -> Vec<u32> {
    let span = COLOR_LUT_MAX_EV - COLOR_LUT_MIN_EV;
    let scene =
        |index: u32| (COLOR_LUT_MIN_EV + span * index as f32 / (COLOR_LUT_SIZE - 1) as f32).exp2();
    let quantize = |v: f32| (encode_srgb(v) * 1023.0 + 0.5) as u32;
    let mut texels =
        Vec::with_capacity((COLOR_LUT_SIZE * COLOR_LUT_SIZE * COLOR_LUT_SIZE) as usize);
    for b in 0..COLOR_LUT_SIZE {
        for g in 0..COLOR_LUT_SIZE {
            for r in 0..COLOR_LUT_SIZE {
                let graded = grade_color(Vec3::new(scene(r), scene(g), scene(b)), params, mapper);
                texels.push(
                    quantize(graded.x)
                        | quantize(graded.y) << 10
                        | quantize(graded.z) << 20
                        | 3 << 30,
                );
            }
        }
    }
    texels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tonemappers_are_monotonic_bounded_and_neutral_on_grey() {
        for mapper in [Tonemapper::Aces, Tonemapper::AgX] {
            let mut previous = -1.0;
            for ev in -20..=16 {
                let out = tonemap(Vec3::splat((ev as f32 * 0.5).exp2()), mapper);
                assert!(out.x >= previous - 1e-4, "{mapper:?} not monotonic at {ev}");
                assert!((out.x - out.y).abs() < 0.01 && (out.y - out.z).abs() < 0.01);
                previous = out.x;
            }
            assert!(previous > 0.9, "{mapper:?} never reaches white: {previous}");
            assert!(tonemap(Vec3::splat(f32::NAN), mapper).is_finite());
        }
    }

    #[test]
    fn agx_keeps_bright_blue_from_clipping_a_single_channel() {
        let agx = tonemap(Vec3::new(0.2, 0.4, 12.0), Tonemapper::AgX);
        assert!(
            agx.x > 0.2 && agx.y > 0.2,
            "blue light must desaturate: {agx}"
        );
    }

    #[test]
    fn color_lut_matches_direct_grading_at_grid_points() {
        let params = color_grading_params(ColorGradingPreset::ErdtreeGold);
        let lut = build_color_lut(&params, Tonemapper::Aces);
        let n = COLOR_LUT_SIZE;
        assert_eq!(lut.len(), (n * n * n) as usize);
        let (r, g, b) = (20_u32, 17_u32, 12_u32);
        let texel = lut[(b * n * n + g * n + r) as usize];
        let scene = |i: u32| (-10.0 + 16.0 * i as f32 / 31.0).exp2();
        let direct = grade_color(
            Vec3::new(scene(r), scene(g), scene(b)),
            &params,
            Tonemapper::Aces,
        );
        for (shift, expected) in [(0, direct.x), (10, direct.y), (20, direct.z)] {
            let stored = ((texel >> shift) & 1023) as f32 / 1023.0;
            assert!((stored - encode_srgb(expected)).abs() < 1e-3);
        }
    }
}
