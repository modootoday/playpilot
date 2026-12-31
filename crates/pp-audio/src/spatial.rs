//! 3D listener basis, equal-power stereo panning, inverse-distance attenuation,
//! and smooth reverb zone blending.

use pp_base::{EngineError, EngineResult, Vec3};

/// Listener position and orientation in right-handed 3D space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioListener {
    /// World-space listener origin.
    pub position: Vec3,
    /// Unit (or non-zero) forward look direction.
    pub forward: Vec3,
    /// Unit (or non-zero) up direction.
    pub up: Vec3,
}

impl Default for AudioListener {
    #[inline]
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            up: Vec3::Y,
        }
    }
}

impl AudioListener {
    /// Constructs a new [`AudioListener`].
    #[inline]
    pub const fn new(position: Vec3, forward: Vec3, up: Vec3) -> Self {
        Self {
            position,
            forward,
            up,
        }
    }

    /// Returns a finite unit vector pointing to the listener's right.
    ///
    /// Falls back cleanly to a canonical perpendicular axis when `forward` or `up`
    /// is degenerate, collinear, or non-finite.
    pub fn right_axis(&self) -> Vec3 {
        let forward = if self.forward.is_finite() && self.forward.length_squared() > 1e-12 {
            self.forward.normalize()
        } else {
            Vec3::NEG_Z
        };
        let up = if self.up.is_finite() && self.up.length_squared() > 1e-12 {
            self.up.normalize()
        } else {
            Vec3::Y
        };

        let right = forward.cross(up);
        if right.is_finite() && right.length_squared() > 1e-12 {
            return right.normalize();
        }

        // Fallback when forward and up are nearly parallel.
        let fallback_up = if forward.y.abs() < 0.99 {
            Vec3::Y
        } else {
            Vec3::Z
        };
        let fallback_right = forward.cross(fallback_up);
        if fallback_right.is_finite() && fallback_right.length_squared() > 1e-12 {
            fallback_right.normalize()
        } else {
            Vec3::X
        }
    }
}

/// Inverse-distance attenuation parameters for a 3D sound emitter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialParams {
    /// Distance beyond which the emitter is completely silenced (`>= ref_distance`).
    pub max_distance: f32,
    /// Reference distance at which attenuation begins (`> 0.0`).
    pub ref_distance: f32,
    /// Roll-off exponent/factor controlling attenuation steepness (`>= 0.0`).
    pub rolloff: f32,
}

impl Default for SpatialParams {
    #[inline]
    fn default() -> Self {
        Self {
            max_distance: 100.0,
            ref_distance: 1.0,
            rolloff: 1.0,
        }
    }
}

impl SpatialParams {
    /// Constructs validated [`SpatialParams`].
    pub fn new(ref_distance: f32, max_distance: f32, rolloff: f32) -> EngineResult<Self> {
        let params = Self {
            max_distance,
            ref_distance,
            rolloff,
        };
        params.validate()?;
        Ok(params)
    }

    /// Validates that distances and roll-off are finite and ordered properly.
    pub fn validate(&self) -> EngineResult<()> {
        if !self.ref_distance.is_finite() || self.ref_distance <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "ref_distance must be finite and > 0, got {}",
                self.ref_distance
            )));
        }
        if !self.max_distance.is_finite() || self.max_distance < self.ref_distance {
            return Err(EngineError::InvalidArgument(format!(
                "max_distance ({}) must be finite and >= ref_distance ({})",
                self.max_distance, self.ref_distance
            )));
        }
        if !self.rolloff.is_finite() || self.rolloff < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "rolloff must be finite and >= 0, got {}",
                self.rolloff
            )));
        }
        Ok(())
    }
}

/// Stereo gains and scalar distance attenuation produced by [`compute_spatial_gains`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialGains {
    /// Left channel multiplier in `[0.0, 1.0]`.
    pub left: f32,
    /// Right channel multiplier in `[0.0, 1.0]`.
    pub right: f32,
    /// Distance attenuation factor in `[0.0, 1.0]`.
    pub distance_gain: f32,
}

impl SpatialGains {
    /// Silent spatial gain tuple.
    pub const SILENT: Self = Self {
        left: 0.0,
        right: 0.0,
        distance_gain: 0.0,
    };
}

/// Computes equal-power stereo panning and clamped inverse-distance attenuation
/// for a sound source at `source_pos` relative to `listener`.
///
/// Non-finite inputs return [`SpatialGains::SILENT`].
pub fn compute_spatial_gains(
    listener: &AudioListener,
    source_pos: Vec3,
    params: &SpatialParams,
) -> SpatialGains {
    let (pan_left, pan_right, distance_gain) =
        spatial_pan_and_distance(listener, source_pos, params);
    SpatialGains {
        left: (pan_left * distance_gain).clamp(0.0, 1.0),
        right: (pan_right * distance_gain).clamp(0.0, 1.0),
        distance_gain,
    }
}

// Unattenuated stereo amplitudes and independent distance gain. Keeping the
// pan factors before attenuation avoids reconstructing a pan coordinate from
// squared channel gains (which are power shares, not a geometric pan).
pub(crate) fn spatial_pan_and_distance(
    listener: &AudioListener,
    source_pos: Vec3,
    params: &SpatialParams,
) -> (f32, f32, f32) {
    if !listener.position.is_finite()
        || !source_pos.is_finite()
        || !params.ref_distance.is_finite()
        || !params.max_distance.is_finite()
        || !params.rolloff.is_finite()
        || params.ref_distance <= 0.0
    {
        return (0.0, 0.0, 0.0);
    }

    let ref_d = params.ref_distance;
    let max_d = params.max_distance.max(ref_d);
    let rolloff = params.rolloff.max(0.0);

    let offset = source_pos - listener.position;
    let distance = offset.length();
    if !distance.is_finite() || distance >= max_d {
        return (0.0, 0.0, 0.0);
    }

    let clamped_d = distance.max(ref_d);
    let denom = ref_d + rolloff * (clamped_d - ref_d);
    let distance_gain = if denom.is_finite() && denom > 0.0 {
        (ref_d / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let pan = if distance <= 1e-6 {
        0.0
    } else {
        let dir = offset / distance;
        dir.dot(listener.right_axis()).clamp(-1.0, 1.0)
    };

    // Equal-power law: angle in [0, pi/2] keeps pan_left^2 + pan_right^2 == 1.0.
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    let (pan_right, pan_left) = angle.sin_cos();
    (pan_left, pan_right, distance_gain)
}

/// Spherical environmental reverb zone with smooth radial falloff.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReverbZone {
    /// World-space center of the reverb volume.
    pub center: Vec3,
    /// Outer radius where the reverb influence smoothly fades to zero (`> 0.0`).
    pub radius: f32,
    /// Peak wet mix ratio at the center of the zone (`0.0..=1.0`).
    pub wet_mix: f32,
    /// Reverb tail decay time in seconds (`>= 0.0`).
    pub decay_sec: f32,
}

impl ReverbZone {
    /// Constructs a validated [`ReverbZone`].
    pub fn new(center: Vec3, radius: f32, wet_mix: f32, decay_sec: f32) -> EngineResult<Self> {
        let zone = Self {
            center,
            radius,
            wet_mix,
            decay_sec,
        };
        zone.validate()?;
        Ok(zone)
    }

    /// Validates that all zone parameters are finite and within documented ranges.
    pub fn validate(&self) -> EngineResult<()> {
        if !self.center.is_finite() {
            return Err(EngineError::InvalidArgument(
                "reverb zone center must be finite".to_owned(),
            ));
        }
        if !self.radius.is_finite() || self.radius <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "reverb zone radius must be finite and > 0, got {}",
                self.radius
            )));
        }
        if !self.wet_mix.is_finite() || !(0.0..=1.0).contains(&self.wet_mix) {
            return Err(EngineError::InvalidArgument(format!(
                "reverb zone wet_mix must be in [0.0, 1.0], got {}",
                self.wet_mix
            )));
        }
        if !self.decay_sec.is_finite() || self.decay_sec < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "reverb zone decay_sec must be finite and >= 0, got {}",
                self.decay_sec
            )));
        }
        Ok(())
    }
}

/// Blended reverb parameters sampled at a world-space point.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ReverbSample {
    /// Combined wet mix ratio in `[0.0, 1.0]`.
    pub wet_mix: f32,
    /// Wet-weighted decay time in seconds (`>= 0.0`).
    pub decay_sec: f32,
}

/// Samples and smoothly blends all active [`ReverbZone`]s affecting `pos`.
///
/// Each zone contributes a smoothstep falloff weight (`1.0` at center, `0.0` at radius).
/// Multiple overlapping zones combine dry ratios multiplicatively so the final wet
/// mix remains strictly bounded in `[0.0, 1.0]`, while `decay_sec` is weighted by
/// each zone's effective wet contribution.
pub fn sample_reverb_mix(pos: Vec3, zones: &[ReverbZone]) -> ReverbSample {
    if !pos.is_finite() {
        return ReverbSample::default();
    }

    let mut remaining_dry = 1.0_f32;
    let mut weighted_decay = 0.0_f32;
    let mut total_wet_weight = 0.0_f32;

    for zone in zones {
        if !zone.center.is_finite()
            || !zone.radius.is_finite()
            || zone.radius <= 0.0
            || !zone.wet_mix.is_finite()
            || !zone.decay_sec.is_finite()
        {
            continue;
        }

        let dist = pos.distance(zone.center);
        if !dist.is_finite() || dist >= zone.radius {
            continue;
        }

        let t = (1.0 - (dist / zone.radius)).clamp(0.0, 1.0);
        // Smoothstep gives zero slope at both zone center and outer boundary.
        let falloff = t * t * (3.0 - 2.0 * t);
        let zone_wet = (falloff * zone.wet_mix.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        if zone_wet <= 0.0 {
            continue;
        }

        remaining_dry *= 1.0 - zone_wet;
        weighted_decay += zone_wet * zone.decay_sec.max(0.0);
        total_wet_weight += zone_wet;
    }

    if total_wet_weight <= 0.0 {
        return ReverbSample::default();
    }

    ReverbSample {
        wet_mix: (1.0 - remaining_dry).clamp(0.0, 1.0),
        decay_sec: (weighted_decay / total_wet_weight).max(0.0),
    }
}

/// Approximate speed of sound in dry air at 20 °C (meters per second).
pub const SPEED_OF_SOUND_MPS: f32 = 343.0;

/// Computes a clamped Doppler pitch multiplier in `[0.5, 2.0]` for a moving
/// source relative to a moving listener.
///
/// Returns `1.0` when `doppler_factor == 0.0`, positions coincide, or any input
/// is non-finite.
pub fn compute_doppler_ratio(
    listener_pos: Vec3,
    listener_vel: Vec3,
    source_pos: Vec3,
    source_vel: Vec3,
    doppler_factor: f32,
) -> f32 {
    if !listener_pos.is_finite()
        || !listener_vel.is_finite()
        || !source_pos.is_finite()
        || !source_vel.is_finite()
        || !doppler_factor.is_finite()
        || doppler_factor <= 0.0
    {
        return 1.0;
    }

    let delta = source_pos - listener_pos;
    let dist = delta.length();
    if !dist.is_finite() || dist <= 1.0e-5 {
        return 1.0;
    }
    let dir = delta / dist;
    // Positive when moving toward the other object.
    let listener_toward = listener_vel.dot(dir) * doppler_factor;
    let source_away = source_vel.dot(dir) * doppler_factor;
    let c = SPEED_OF_SOUND_MPS;
    let num = (c + listener_toward).max(1.0);
    let den = (c + source_away).max(1.0);
    let ratio = num / den;
    if ratio.is_finite() {
        ratio.clamp(0.5, 2.0)
    } else {
        1.0
    }
}

/// Occlusion and distance-based air absorption parameters controlling LPF cutoff.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioOcclusionParams {
    /// Obstruction factor in `[0.0, 1.0]` (`0.0` = clear line of sight, `1.0` = occluded).
    pub occlusion: f32,
    /// Air absorption strength in `[0.0, 1.0]` (`0.0` = none, `1.0` = strong).
    pub air_absorption: f32,
}

impl Default for AudioOcclusionParams {
    #[inline]
    fn default() -> Self {
        Self {
            occlusion: 0.0,
            air_absorption: 0.35,
        }
    }
}

impl AudioOcclusionParams {
    /// Creates validated [`AudioOcclusionParams`].
    pub fn new(occlusion: f32, air_absorption: f32) -> EngineResult<Self> {
        let params = Self {
            occlusion,
            air_absorption,
        };
        params.validate()?;
        Ok(params)
    }

    /// Validates that both parameters are finite and in `[0.0, 1.0]`.
    pub fn validate(&self) -> EngineResult<()> {
        if !self.occlusion.is_finite() || !(0.0..=1.0).contains(&self.occlusion) {
            return Err(EngineError::InvalidArgument(
                "occlusion must be finite and within [0.0, 1.0]".to_owned(),
            ));
        }
        if !self.air_absorption.is_finite() || !(0.0..=1.0).contains(&self.air_absorption) {
            return Err(EngineError::InvalidArgument(
                "air_absorption must be finite and within [0.0, 1.0]".to_owned(),
            ));
        }
        Ok(())
    }

    /// Computes a low-pass cutoff frequency in `[400.0, 18000.0]` Hz.
    pub fn cutoff_hz(&self, distance: f32, max_distance: f32) -> f32 {
        let d_norm = if distance.is_finite() && max_distance.is_finite() && max_distance > 0.0 {
            (distance / max_distance).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let occ = if self.occlusion.is_finite() {
            self.occlusion.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let air = if self.air_absorption.is_finite() {
            self.air_absorption.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let attenuation = (occ * 0.8 + d_norm * air * 0.7).clamp(0.0, 1.0);
        // Logarithmic interpolation feels perceptually linear across frequency octaves.
        const MIN_HZ: f32 = 400.0;
        const MAX_HZ: f32 = 18_000.0;
        let ratio = MIN_HZ / MAX_HZ;
        (MAX_HZ * ratio.powf(attenuation)).clamp(MIN_HZ, MAX_HZ)
    }
}

/// Stateful stereo one-pole low-pass filter for spatial occlusion and air absorption.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpatialDspState {
    lp_left: f32,
    lp_right: f32,
}

impl SpatialDspState {
    /// Creates a zero-initialized filter state.
    #[inline]
    pub const fn new() -> Self {
        Self {
            lp_left: 0.0,
            lp_right: 0.0,
        }
    }

    /// Clears filter history to silence.
    #[inline]
    pub fn reset(&mut self) {
        self.lp_left = 0.0;
        self.lp_right = 0.0;
    }

    /// Filters a stereo sample frame at `cutoff_hz` and `sample_rate`.
    ///
    /// Non-finite inputs are sanitized to `0.0` so filter state never poisons.
    pub fn process_stereo(
        &mut self,
        left: f32,
        right: f32,
        cutoff_hz: f32,
        sample_rate: f32,
    ) -> (f32, f32) {
        let in_l = if left.is_finite() { left } else { 0.0 };
        let in_r = if right.is_finite() { right } else { 0.0 };
        if !cutoff_hz.is_finite() || !sample_rate.is_finite() || sample_rate <= 0.0 {
            self.lp_left = in_l;
            self.lp_right = in_r;
            return (in_l, in_r);
        }
        let clamped_hz = cutoff_hz.clamp(20.0, sample_rate * 0.45);
        let alpha =
            (1.0 - (-core::f32::consts::TAU * clamped_hz / sample_rate).exp()).clamp(0.0, 1.0);
        self.lp_left += alpha * (in_l - self.lp_left);
        self.lp_right += alpha * (in_r - self.lp_right);
        (self.lp_left, self.lp_right)
    }
}
