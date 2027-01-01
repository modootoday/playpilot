//! Atmospheric lighting moods, volumetric fog parameters, and phase math.

use pp_base::{EngineError, EngineResult, Vec3, Vec4};

/// Canonical PlayPilot sky and atmosphere presets.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum EnvironmentMood {
    /// Cool violet twilight with warm low sun.
    Twilight,
    /// Soft golden-rose early morning scatter.
    Dawn,
    /// Crisp high-angle daylight.
    Noon,
    /// Crimson eclipse with heavy atmospheric haze.
    Bloodmoon,
    /// Deep subterranean darkness with faint blue rim scatter.
    Abyss,
    /// Luminous amber-gold canopy illumination.
    Erdtree,
}

/// Physically inspired atmosphere and directional sunlight settings.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AtmosphereParams {
    /// RGB sky radiance at the zenith.
    pub zenith_color: Vec3,
    /// RGB sky radiance near the horizon.
    pub horizon_color: Vec3,
    /// RGB bounce color below the horizon plane.
    pub ground_color: Vec3,
    /// Unit vector pointing toward the primary directional light source.
    pub sun_direction: Vec3,
    /// Linear RGB color of the primary directional light.
    pub sun_color: Vec3,
    /// Illuminance multiplier for the primary directional light.
    pub sun_intensity: f32,
    /// Linear RGB distant fog scattering color.
    pub fog_color: Vec3,
    /// Exponential fog extinction density.
    pub fog_density: f32,
    /// Distance in meters where fog begins accumulating.
    pub fog_start: f32,
    /// Distance in meters where fog reaches maximum thickness.
    pub fog_end: f32,
    /// Global ambient irradiance multiplier.
    pub ambient_intensity: f32,
}

impl AtmosphereParams {
    /// Returns the canonical atmosphere settings for `mood`.
    pub fn from_mood(mood: EnvironmentMood) -> Self {
        match mood {
            EnvironmentMood::Twilight => Self {
                zenith_color: Vec3::new(0.05, 0.07, 0.19),
                horizon_color: Vec3::new(0.38, 0.25, 0.34),
                ground_color: Vec3::new(0.04, 0.04, 0.06),
                sun_direction: Vec3::new(0.45, 0.22, -0.86).normalize(),
                sun_color: Vec3::new(1.0, 0.62, 0.38),
                sun_intensity: 2.2,
                fog_color: Vec3::new(0.24, 0.20, 0.30),
                fog_density: 0.0085,
                fog_start: 18.0,
                fog_end: 260.0,
                ambient_intensity: 0.32,
            },
            EnvironmentMood::Dawn => Self {
                zenith_color: Vec3::new(0.14, 0.26, 0.56),
                horizon_color: Vec3::new(0.95, 0.64, 0.48),
                ground_color: Vec3::new(0.10, 0.09, 0.08),
                sun_direction: Vec3::new(-0.72, 0.20, -0.66).normalize(),
                sun_color: Vec3::new(1.0, 0.78, 0.56),
                sun_intensity: 3.4,
                fog_color: Vec3::new(0.76, 0.58, 0.50),
                fog_density: 0.006,
                fog_start: 24.0,
                fog_end: 320.0,
                ambient_intensity: 0.45,
            },
            EnvironmentMood::Noon => Self {
                zenith_color: Vec3::new(0.12, 0.38, 0.88),
                horizon_color: Vec3::new(0.62, 0.78, 0.96),
                ground_color: Vec3::new(0.22, 0.20, 0.17),
                sun_direction: Vec3::new(0.24, 0.90, -0.36).normalize(),
                sun_color: Vec3::new(1.0, 0.97, 0.92),
                sun_intensity: 5.0,
                fog_color: Vec3::new(0.68, 0.78, 0.90),
                fog_density: 0.0025,
                fog_start: 40.0,
                fog_end: 450.0,
                ambient_intensity: 0.60,
            },
            EnvironmentMood::Bloodmoon => Self {
                zenith_color: Vec3::new(0.08, 0.01, 0.02),
                horizon_color: Vec3::new(0.48, 0.07, 0.06),
                ground_color: Vec3::new(0.05, 0.01, 0.01),
                sun_direction: Vec3::new(-0.32, 0.35, -0.88).normalize(),
                sun_color: Vec3::new(1.0, 0.20, 0.14),
                sun_intensity: 2.8,
                fog_color: Vec3::new(0.32, 0.05, 0.05),
                fog_density: 0.014,
                fog_start: 10.0,
                fog_end: 190.0,
                ambient_intensity: 0.22,
            },
            EnvironmentMood::Abyss => Self {
                zenith_color: Vec3::new(0.008, 0.012, 0.028),
                horizon_color: Vec3::new(0.025, 0.042, 0.078),
                ground_color: Vec3::new(0.005, 0.006, 0.010),
                sun_direction: Vec3::new(0.15, 0.72, -0.68).normalize(),
                sun_color: Vec3::new(0.32, 0.48, 0.85),
                sun_intensity: 0.95,
                fog_color: Vec3::new(0.018, 0.028, 0.052),
                fog_density: 0.022,
                fog_start: 6.0,
                fog_end: 120.0,
                ambient_intensity: 0.10,
            },
            EnvironmentMood::Erdtree => Self {
                zenith_color: Vec3::new(0.16, 0.20, 0.32),
                horizon_color: Vec3::new(0.92, 0.70, 0.30),
                ground_color: Vec3::new(0.14, 0.10, 0.05),
                sun_direction: Vec3::new(0.55, 0.58, -0.60).normalize(),
                sun_color: Vec3::new(1.0, 0.86, 0.44),
                sun_intensity: 4.2,
                fog_color: Vec3::new(0.76, 0.58, 0.28),
                fog_density: 0.0072,
                fog_start: 20.0,
                fog_end: 300.0,
                ambient_intensity: 0.50,
            },
        }
    }

    /// Packs the zenith color and ambient intensity into a GPU-friendly `Vec4`.
    #[inline]
    pub const fn zenith_and_ambient(&self) -> Vec4 {
        Vec4::new(
            self.zenith_color.x,
            self.zenith_color.y,
            self.zenith_color.z,
            self.ambient_intensity,
        )
    }
}

impl Default for AtmosphereParams {
    fn default() -> Self {
        Self::from_mood(EnvironmentMood::Twilight)
    }
}

/// Optional Earth-like lower-atmosphere aerial perspective for camera-space surfaces.
///
/// Rayleigh and Mie reference coefficients are shared with the spherical clear-sky
/// model. Density multipliers are dimensionless, not the artistic fog density.
/// The view transfer uses a flat exponential atmosphere and path-averaged
/// single scattering with constant effective key/sky radiance; it does not
/// integrate spherical ozone, weather volumes or multiple scattering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AerialPerspective {
    camera_altitude_m: f64,
    rayleigh_density: f32,
    aerosol_density: f32,
    blend_weight: f32,
}

impl AerialPerspective {
    /// Reference altitude is absolute sea-level camera height, before render-origin rebasing.
    /// Accepts finite heights within ±1,000 km and density multipliers in 0..=64.
    /// Below sea level the model uses sea-level density. Zero multipliers disable that species.
    pub fn new(
        camera_altitude_m: f64,
        rayleigh_density: f32,
        aerosol_density: f32,
    ) -> EngineResult<Self> {
        if !camera_altitude_m.is_finite()
            || camera_altitude_m.abs() > 1_000_000.0
            || !rayleigh_density.is_finite()
            || !(0.0..=64.0).contains(&rayleigh_density)
            || !aerosol_density.is_finite()
            || !(0.0..=64.0).contains(&aerosol_density)
        {
            return Err(EngineError::InvalidArgument(
                "invalid aerial perspective altitude or density".into(),
            ));
        }
        Ok(Self {
            camera_altitude_m,
            rayleigh_density,
            aerosol_density,
            blend_weight: 1.0,
        })
    }

    /// Earth-like reference concentrations at the specified absolute camera altitude.
    pub fn earth_like(camera_altitude_m: f64) -> EngineResult<Self> {
        Self::new(camera_altitude_m, 1.0, 1.0)
    }

    /// Blend complete artistic and physical view-transfer outputs in linear
    /// HDR. Existing constructors retain exactly the full physical endpoint.
    /// Zero retains the artistic endpoint; nonfinite/out-of-range values fail.
    pub fn with_blend_weight(mut self, weight: f32) -> EngineResult<Self> {
        if !weight.is_finite() || !(0.0..=1.0).contains(&weight) {
            return Err(EngineError::InvalidArgument(
                "invalid aerial blend weight".into(),
            ));
        }
        self.blend_weight = weight;
        Ok(self)
    }

    pub const fn blend_weight(self) -> f32 {
        self.blend_weight
    }
    /// Absolute camera altitude in meters, independent of the renderer's local origin.
    pub const fn camera_altitude_m(self) -> f64 {
        self.camera_altitude_m
    }

    /// Dimensionless Rayleigh and aerosol density multipliers.
    pub const fn density_scales(self) -> [f32; 2] {
        [self.rayleigh_density, self.aerosol_density]
    }
}

/// Configuration for froxel/raymarched volumetric fog scattering.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct VolumetricFogParams {
    /// Whether volumetric scattering is active.
    pub enabled: bool,
    /// Participating media extinction density.
    pub density: f32,
    /// Henyey-Greenstein anisotropy factor in `(-1, 1)`.
    pub scattering_anisotropy: f32,
    /// Exponential vertical falloff rate above world zero.
    pub height_falloff: f32,
    /// Maximum raymarch distance in meters.
    pub max_distance: f32,
    /// Number of depth integration slices or raymarch steps.
    pub step_count: u32,
    /// Single-scattering RGB albedo of the participating medium.
    pub albedo: Vec3,
}

impl VolumetricFogParams {
    /// Derives tuned volumetric fog parameters matching `mood`.
    pub fn from_mood(mood: EnvironmentMood) -> Self {
        let base = AtmosphereParams::from_mood(mood);
        let anisotropy = match mood {
            EnvironmentMood::Twilight | EnvironmentMood::Dawn | EnvironmentMood::Erdtree => 0.62,
            EnvironmentMood::Noon => 0.45,
            EnvironmentMood::Bloodmoon => 0.72,
            EnvironmentMood::Abyss => 0.35,
        };
        let height_falloff = match mood {
            EnvironmentMood::Abyss => 0.04,
            EnvironmentMood::Bloodmoon => 0.07,
            EnvironmentMood::Noon => 0.14,
            _ => 0.09,
        };
        Self {
            enabled: true,
            density: base.fog_density,
            scattering_anisotropy: anisotropy,
            height_falloff,
            max_distance: base.fog_end,
            step_count: 64,
            albedo: base.fog_color,
        }
    }
}

impl Default for VolumetricFogParams {
    fn default() -> Self {
        Self::from_mood(EnvironmentMood::Twilight)
    }
}

/// Evaluates the normalized Henyey-Greenstein phase function.
///
/// The anisotropy parameter `g` is clamped to `[-0.999, 0.999]` to avoid the
/// Dirac singularity as `|g| -> 1.0`, and `cos_theta` is clamped to `[-1, 1]`.
/// Non-finite inputs safely fall back to isotropic scattering (`1 / (4 * pi)`).
#[inline]
pub fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    if !cos_theta.is_finite() || !g.is_finite() {
        return 1.0 / (4.0 * core::f32::consts::PI);
    }
    let mu = f64::from(cos_theta.clamp(-1.0, 1.0));
    let cg = f64::from(g.clamp(-0.999, 0.999));
    // Cancellation-free sum of non-negative terms for both forward and backward peaks.
    let denom = if cg >= 0.0 {
        let one_minus_g = 1.0 - cg;
        one_minus_g * one_minus_g + 2.0 * cg * (1.0 - mu)
    } else {
        let one_plus_g = 1.0 + cg;
        one_plus_g * one_plus_g - 2.0 * cg * (1.0 + mu)
    };
    let numer = 1.0 - cg * cg;
    (numer / (4.0 * core::f64::consts::PI * denom * denom.sqrt())) as f32
}

/// Linearly interpolates between two [`AtmosphereParams`] snapshots.
///
/// `t` is clamped to `[0.0, 1.0]`. The interpolated sun direction is safely
/// renormalized with a deterministic fallback when opposing directions cancel.
pub fn interpolate_mood(a: &AtmosphereParams, b: &AtmosphereParams, t: f32) -> AtmosphereParams {
    let s = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let blended_sun = a.sun_direction.lerp(b.sun_direction, s);
    let sun_len_sq = blended_sun.length_squared();
    let sun_direction = if sun_len_sq > 1e-8 && sun_len_sq.is_finite() {
        blended_sun / sun_len_sq.sqrt()
    } else {
        let fallback_len_sq = a.sun_direction.length_squared();
        if fallback_len_sq > 1e-8 && fallback_len_sq.is_finite() {
            a.sun_direction / fallback_len_sq.sqrt()
        } else {
            Vec3::Y
        }
    };

    AtmosphereParams {
        zenith_color: a.zenith_color.lerp(b.zenith_color, s),
        horizon_color: a.horizon_color.lerp(b.horizon_color, s),
        ground_color: a.ground_color.lerp(b.ground_color, s),
        sun_direction,
        sun_color: a.sun_color.lerp(b.sun_color, s),
        sun_intensity: a.sun_intensity + (b.sun_intensity - a.sun_intensity) * s,
        fog_color: a.fog_color.lerp(b.fog_color, s),
        fog_density: a.fog_density + (b.fog_density - a.fog_density) * s,
        fog_start: a.fog_start + (b.fog_start - a.fog_start) * s,
        fog_end: a.fog_end + (b.fog_end - a.fog_end) * s,
        ambient_intensity: a.ambient_intensity + (b.ambient_intensity - a.ambient_intensity) * s,
    }
}
