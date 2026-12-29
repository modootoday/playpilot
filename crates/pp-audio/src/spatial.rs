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
    if !listener.position.is_finite()
        || !source_pos.is_finite()
        || !params.ref_distance.is_finite()
        || !params.max_distance.is_finite()
        || !params.rolloff.is_finite()
        || params.ref_distance <= 0.0
    {
        return SpatialGains::SILENT;
    }

    let ref_d = params.ref_distance;
    let max_d = params.max_distance.max(ref_d);
    let rolloff = params.rolloff.max(0.0);

    let offset = source_pos - listener.position;
    let distance = offset.length();
    if !distance.is_finite() || distance >= max_d {
        return SpatialGains::SILENT;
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

    SpatialGains {
        left: (pan_left * distance_gain).clamp(0.0, 1.0),
        right: (pan_right * distance_gain).clamp(0.0, 1.0),
        distance_gain,
    }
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
