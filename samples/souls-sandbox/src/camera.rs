//! Third-person Souls camera rig with orbit, pitch clamp, shoulder offset,
//! Spring-Arm physics collision raycast, lock-on acquire/switch, and giant-boss framing.

use std::f32::consts::FRAC_PI_2;

use pp_base::{DVec3, EngineResult, Vec3};
use pp_physics::PhysicsBackend;

/// Candidate target for lock-on acquisition and switching.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LockOnTarget {
    pub id: u64,
    pub position: DVec3,
    /// Target height in meters; values >= 4.0 trigger giant-boss framing adjustments.
    pub height_m: f32,
}

/// Computed camera transform snapshot emitted each simulation tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraFrameOutput {
    pub eye_position: DVec3,
    pub look_target: DVec3,
    pub distance: f32,
    pub collided: bool,
    pub giant_boss_framing: bool,
    pub locked_target_id: Option<u64>,
}

/// Third-person orbit camera rig tuned for Souls-style melee combat.
#[derive(Debug, Clone)]
pub struct SoulsCameraRig {
    pub yaw: f32,
    pub pitch: f32,
    pub min_pitch: f32,
    pub max_pitch: f32,
    pub shoulder_offset: Vec3,
    pub desired_distance: f32,
    pub current_distance: f32,
    pub min_distance: f32,
    pub spring_padding: f32,
    pub locked_target_id: Option<u64>,
    pub collision_count: u32,
    pub switch_count: u32,
}

impl Default for SoulsCameraRig {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: -0.22,
            min_pitch: -1.10,
            max_pitch: 0.90,
            shoulder_offset: Vec3::new(0.55, 1.65, 0.0),
            desired_distance: 4.5,
            current_distance: 4.5,
            min_distance: 1.0,
            spring_padding: 0.25,
            locked_target_id: None,
            collision_count: 0,
            switch_count: 0,
        }
    }
}

impl SoulsCameraRig {
    /// Applies yaw/pitch orbit deltas with safe clamping.
    pub fn orbit(&mut self, delta_yaw: f32, delta_pitch: f32) {
        if delta_yaw.is_finite() {
            self.yaw = (self.yaw + delta_yaw).rem_euclid(std::f32::consts::TAU);
        }
        if delta_pitch.is_finite() {
            self.pitch = (self.pitch + delta_pitch).clamp(self.min_pitch, self.max_pitch);
        }
    }

    /// Acquires the nearest lock-on candidate within `max_distance`.
    pub fn acquire_lock_on(
        &mut self,
        player_pos: DVec3,
        candidates: &[LockOnTarget],
        max_distance: f64,
    ) -> Option<u64> {
        let mut best: Option<(u64, f64)> = None;
        for target in candidates {
            let dist = target.position.distance(player_pos);
            if dist <= max_distance && best.is_none_or(|(_, d)| dist < d) {
                best = Some((target.id, dist));
            }
        }
        self.locked_target_id = best.map(|(id, _)| id);
        self.locked_target_id
    }

    /// Cycles target lock-on to the next valid candidate in deterministic ID order.
    pub fn switch_lock_on(&mut self, candidates: &[LockOnTarget]) -> Option<u64> {
        if candidates.is_empty() {
            self.locked_target_id = None;
            return None;
        }
        let mut ids: Vec<u64> = candidates.iter().map(|t| t.id).collect();
        ids.sort_unstable();

        let next = match self.locked_target_id {
            Some(curr) => {
                let idx = ids.iter().position(|&id| id == curr).unwrap_or(0);
                ids[(idx + 1) % ids.len()]
            }
            None => ids[0],
        };
        if self.locked_target_id != Some(next) {
            self.switch_count = self.switch_count.saturating_add(1);
        }
        self.locked_target_id = Some(next);
        Some(next)
    }

    /// Clears the active lock-on target.
    pub fn clear_lock_on(&mut self) {
        self.locked_target_id = None;
    }

    /// Updates framing and resolves spring-arm collision against `physics`.
    pub fn update(
        &mut self,
        player_pos: DVec3,
        candidates: &[LockOnTarget],
        physics: &dyn PhysicsBackend,
        dt_sec: f32,
    ) -> EngineResult<CameraFrameOutput> {
        let locked = self
            .locked_target_id
            .and_then(|id| candidates.iter().copied().find(|t| t.id == id));

        let mut giant_boss_framing = false;
        let mut target_distance = self.desired_distance;
        let pivot = player_pos + self.shoulder_offset.as_dvec3();

        let look_target = if let Some(target) = locked {
            let to_target = (target.position - pivot).as_vec3();
            let horiz = (to_target.x * to_target.x + to_target.z * to_target.z).sqrt();
            if horiz > 1.0e-4 {
                self.yaw = to_target.x.atan2(to_target.z);
            }
            let pitch_bias = if target.height_m >= 4.0 {
                giant_boss_framing = true;
                target_distance = self.desired_distance + (target.height_m - 3.0).clamp(0.0, 4.5);
                0.18
            } else {
                0.0
            };
            let raw_pitch = (to_target.y / horiz.max(1.0e-4)).atan() + pitch_bias;
            let max_p = if giant_boss_framing {
                (self.max_pitch + 0.25).min(FRAC_PI_2 - 0.1)
            } else {
                self.max_pitch
            };
            self.pitch = raw_pitch.clamp(self.min_pitch, max_p);
            pivot.lerp(
                target.position + DVec3::new(0.0, (target.height_m * 0.55) as f64, 0.0),
                0.5,
            )
        } else {
            let fwd = self.forward_dir();
            pivot + fwd.as_dvec3() * 6.0
        };

        let back_dir = -self.forward_dir();
        let mut resolved_distance = target_distance;
        let mut collided = false;
        if let Some(hit) = physics.raycast(pivot, back_dir, target_distance)? {
            let safe_dist = (hit.distance - self.spring_padding).max(self.min_distance);
            if safe_dist < resolved_distance {
                resolved_distance = safe_dist;
                collided = true;
                self.collision_count = self.collision_count.saturating_add(1);
            }
        }

        let alpha = (1.0 - (-12.0 * dt_sec.max(0.0)).exp()).clamp(0.0, 1.0);
        self.current_distance += (resolved_distance - self.current_distance) * alpha;
        if collided {
            self.current_distance = resolved_distance;
        }
        let eye_position = pivot + back_dir.as_dvec3() * self.current_distance as f64;

        Ok(CameraFrameOutput {
            eye_position,
            look_target,
            distance: self.current_distance,
            collided,
            giant_boss_framing,
            locked_target_id: locked.map(|t| t.id),
        })
    }

    fn forward_dir(&self) -> Vec3 {
        let (sin_p, cos_p) = self.pitch.sin_cos();
        let (sin_y, cos_y) = self.yaw.sin_cos();
        Vec3::new(sin_y * cos_p, sin_p, cos_y * cos_p).normalize_or(Vec3::Z)
    }
}
