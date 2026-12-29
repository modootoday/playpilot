//! Root motion curves, loop-safe delta extraction, yaw-rotated character motor
//! with ground/obstacle callbacks, and foot-locking factor calculation.

use pp_base::{EngineError, EngineResult, Quat, Vec3};

/// A single translation key along a normalized clip timeline `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RootMotionKey {
    /// Normalized clip time in `[0.0, 1.0]`.
    pub normalized_time: f32,
    /// Cumulative local-space root translation at `normalized_time`.
    pub translation: Vec3,
}

impl RootMotionKey {
    /// Creates a new root motion keyframe.
    pub const fn new(normalized_time: f32, translation: Vec3) -> Self {
        Self {
            normalized_time,
            translation,
        }
    }
}

/// Piecewise-linear root motion translation curve over normalized time `[0.0, 1.0]`.
#[derive(Debug, Clone, PartialEq)]
pub struct RootMotionCurve {
    keys: Vec<RootMotionKey>,
}

impl RootMotionCurve {
    /// Builds a validated curve from keyframes, sorting them by `normalized_time`.
    pub fn new(mut keys: Vec<RootMotionKey>) -> EngineResult<Self> {
        if keys.is_empty() {
            return Err(EngineError::InvalidArgument(
                "root motion curve requires at least one keyframe".to_owned(),
            ));
        }
        for key in &keys {
            if !key.normalized_time.is_finite() || !(0.0..=1.0).contains(&key.normalized_time) {
                return Err(EngineError::InvalidArgument(format!(
                    "root motion key time must be in [0.0, 1.0], got {}",
                    key.normalized_time
                )));
            }
            if !key.translation.is_finite() {
                return Err(EngineError::InvalidArgument(
                    "root motion key translation must be finite".to_owned(),
                ));
            }
        }
        keys.sort_by(|a, b| a.normalized_time.total_cmp(&b.normalized_time));
        Ok(Self { keys })
    }

    /// Returns the sorted keyframes.
    pub fn keys(&self) -> &[RootMotionKey] {
        &self.keys
    }

    /// Samples the cumulative local translation at `normalized_time` (clamped to `[0.0, 1.0]`).
    pub fn sample(&self, normalized_time: f32) -> Vec3 {
        let t = if normalized_time.is_finite() {
            normalized_time.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let first = self.keys[0];
        if t <= first.normalized_time {
            return first.translation;
        }
        let last = self.keys[self.keys.len() - 1];
        if t >= last.normalized_time {
            return last.translation;
        }
        for window in self.keys.windows(2) {
            let a = window[0];
            let b = window[1];
            if t >= a.normalized_time && t <= b.normalized_time {
                let span = b.normalized_time - a.normalized_time;
                if span <= 1e-6 {
                    return b.translation;
                }
                let alpha = (t - a.normalized_time) / span;
                return a.translation.lerp(b.translation, alpha);
            }
        }
        last.translation
    }

    /// Total displacement across one full cycle `[0.0, 1.0]`.
    pub fn cycle_displacement(&self) -> Vec3 {
        self.sample(1.0) - self.sample(0.0)
    }
}

/// Computes the local-space root motion delta between `prev_norm_t` and `curr_norm_t`.
///
/// When `looping` is `true`, both unwrapped progression (e.g. `0.9 -> 1.1` or `0.8 -> 2.3`)
/// and wrapped progression (e.g. `0.9 -> 0.1`) are handled seamlessly across loop boundaries.
pub fn sample_root_motion_delta(
    curve: &RootMotionCurve,
    prev_norm_t: f32,
    curr_norm_t: f32,
    looping: bool,
) -> Vec3 {
    if !prev_norm_t.is_finite() || !curr_norm_t.is_finite() {
        return Vec3::ZERO;
    }

    if !looping {
        return curve.sample(curr_norm_t) - curve.sample(prev_norm_t);
    }

    let prev_wrap = prev_norm_t.rem_euclid(1.0);
    if curr_norm_t >= prev_norm_t {
        let span = curr_norm_t - prev_norm_t;
        let unwrapped_end = prev_wrap + span;
        let full_cycles = unwrapped_end.floor();
        let end_wrap = unwrapped_end.rem_euclid(1.0);
        let cycle = curve.cycle_displacement();
        cycle * full_cycles + (curve.sample(end_wrap) - curve.sample(prev_wrap))
    } else {
        // Wrapped across the loop boundary (e.g. prev = 0.9, curr = 0.1).
        let curr_wrap = curr_norm_t.rem_euclid(1.0);
        (curve.sample(1.0) - curve.sample(prev_wrap))
            + (curve.sample(curr_wrap) - curve.sample(0.0))
    }
}

/// Computes a smooth foot-lock factor in `[0.0, 1.0]` from foot speed.
///
/// Returns `1.0` when the foot is planted (`speed <= lock_speed_threshold`),
/// `0.0` when moving freely (`speed >= unlock_speed_threshold`), and a smoothstep
/// blend in between.
pub fn compute_foot_lock_factor(
    foot_speed: f32,
    lock_speed_threshold: f32,
    unlock_speed_threshold: f32,
) -> f32 {
    if !foot_speed.is_finite()
        || !lock_speed_threshold.is_finite()
        || !unlock_speed_threshold.is_finite()
    {
        return 0.0;
    }
    let speed = foot_speed.abs();
    let lo = lock_speed_threshold.max(0.0);
    let hi = unlock_speed_threshold.max(lo);
    if speed <= lo {
        return 1.0;
    }
    if speed >= hi || (hi - lo) <= 1e-6 {
        return 0.0;
    }
    let t = ((speed - lo) / (hi - lo)).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    1.0 - smooth
}

/// Character locomotion motor driven by extracted root-motion deltas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RootMotionMotor {
    /// Current world-space position.
    pub position: Vec3,
    /// Current facing yaw angle in radians around `+Y`.
    pub facing_yaw: f32,
}

impl RootMotionMotor {
    /// Creates a motor at `position` oriented to `facing_yaw` radians.
    pub fn new(position: Vec3, facing_yaw: f32) -> Self {
        Self {
            position: if position.is_finite() {
                position
            } else {
                Vec3::ZERO
            },
            facing_yaw: if facing_yaw.is_finite() {
                facing_yaw
            } else {
                0.0
            },
        }
    }

    /// Updates facing yaw in radians. Non-finite values are ignored.
    pub fn set_facing_yaw(&mut self, yaw: f32) {
        if yaw.is_finite() {
            self.facing_yaw = yaw;
        }
    }

    /// Rotates `local_delta` by `facing_yaw`, resolves obstacles, projects to
    /// ground height, updates `self.position`, and returns the applied world delta.
    pub fn apply_local_delta<G, O>(
        &mut self,
        local_delta: Vec3,
        mut ground_height: G,
        mut resolve_obstacle: O,
    ) -> Vec3
    where
        G: FnMut(f32, f32) -> Option<f32>,
        O: FnMut(Vec3, Vec3) -> Vec3,
    {
        if !local_delta.is_finite() {
            return Vec3::ZERO;
        }
        let rot = Quat::from_rotation_y(self.facing_yaw);
        let world_delta = rot * local_delta;
        let candidate = self.position + world_delta;
        let mut resolved = resolve_obstacle(self.position, candidate);
        if !resolved.is_finite() {
            return Vec3::ZERO;
        }
        if let Some(y) = ground_height(resolved.x, resolved.z)
            && y.is_finite()
        {
            resolved.y = y;
        }
        let applied = resolved - self.position;
        self.position = resolved;
        applied
    }

    /// Convenience helper that samples a [`RootMotionCurve`] and applies it via
    /// [`Self::apply_local_delta`].
    pub fn apply_curve_step<G, O>(
        &mut self,
        curve: &RootMotionCurve,
        prev_norm_t: f32,
        curr_norm_t: f32,
        looping: bool,
        ground_height: G,
        resolve_obstacle: O,
    ) -> Vec3
    where
        G: FnMut(f32, f32) -> Option<f32>,
        O: FnMut(Vec3, Vec3) -> Vec3,
    {
        let local_delta = sample_root_motion_delta(curve, prev_norm_t, curr_norm_t, looping);
        self.apply_local_delta(local_delta, ground_height, resolve_obstacle)
    }
}
