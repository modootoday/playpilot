//! World-space foot planting and ground adaptation for [`HumanoidPose`] and rigs of any shape.

use core::f32::consts::LN_2;
use std::sync::Arc;

use pp_base::{EngineError, EngineResult, Mat4, Vec3};

use crate::ik::FootPlacementSolver;
use crate::pose::{ANKLE_GROUND_Y, HumanoidPose};
use crate::rig::{Rig, RiggedSkeletonPlayer};
use crate::root_motion::compute_foot_lock_factor;

/// Thresholds controlling when [`FootLocker`] plants and releases feet, in meters and seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootLockConfig {
    /// Animated ankle clearance below which a foot counts as touching the ground.
    pub contact_height: f32,
    /// Horizontal ankle speed below which a touching foot plants.
    pub plant_speed: f32,
    /// Distance a planted foot may trail its animation before it is released.
    pub max_stretch: f32,
    /// Time in which half of a released foot's remaining offset disappears.
    pub release_half_life: f32,
    /// Limits for lowering the pelvis and moving feet on uneven ground.
    pub placement: FootPlacementSolver,
}

impl Default for FootLockConfig {
    fn default() -> Self {
        Self {
            contact_height: 0.035,
            plant_speed: 1.1,
            max_stretch: 0.22,
            release_half_life: 0.05,
            placement: FootPlacementSolver {
                max_pelvis_drop: 0.28,
                max_foot_offset: 0.38,
            },
        }
    }
}

/// Joints of a [`Rig`] that [`FootLocker::apply_to_rig`] moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RigLegs {
    /// Joint that carries both legs.
    pub pelvis: usize,
    /// Ankles, left then right.
    pub ankles: [usize; 2],
    /// Height of the ankles in model space while the feet stand on the ground.
    pub standing_height: [f32; 2],
}

impl RigLegs {
    /// Takes the joints by name, and the standing height from the rest pose.
    pub fn new(rig: &Arc<Rig>, pelvis: &str, ankles: [&str; 2]) -> EngineResult<Self> {
        let find = |name: &str| {
            rig.joint_index(name)
                .ok_or_else(|| EngineError::NotFound(format!("joint '{name}'")))
        };
        let ankles = [find(ankles[0])?, find(ankles[1])?];
        let rest = RiggedSkeletonPlayer::new(Arc::clone(rig));
        Ok(Self {
            pelvis: find(pelvis)?,
            ankles,
            standing_height: ankles.map(|ankle| rest.joint_position(ankle).y),
        })
    }
}

/// Where [`FootLocker`] wants the legs, in character space.
struct Stance {
    pelvis_offset: Vec3,
    ankles: [Vec3; 2],
}

#[derive(Debug, Clone, Copy, Default)]
struct FootState {
    last_animated: Option<Vec3>,
    planted: Option<Vec3>,
    /// Horizontal difference between the output and animated ankle.
    offset: Vec3,
}

/// Pins feet to the world while they bear weight, removing foot sliding.
///
/// Call [`apply`](Self::apply) once per frame after blending. Feet plant when the animation
/// holds them near the ground and slow, then release when it lifts them or drags them too far.
#[derive(Debug, Clone, Default)]
pub struct FootLocker {
    config: FootLockConfig,
    feet: [FootState; 2],
}

impl FootLocker {
    /// Creates a foot locker with the given thresholds.
    pub fn new(config: FootLockConfig) -> Self {
        Self {
            config,
            feet: [FootState::default(); 2],
        }
    }

    /// Returns which feet, left then right, are currently planted.
    pub fn planted(&self) -> [bool; 2] {
        self.feet.map(|foot| foot.planted.is_some())
    }

    /// Releases both feet immediately, for example after a teleport.
    pub fn reset(&mut self) {
        self.feet = [FootState::default(); 2];
    }

    /// Adjusts the legs and pelvis of `pose`, whose character root sits at `root` in the world.
    ///
    /// `ground` returns the world height under a horizontal position, or `None` where there is
    /// no floor. Non-finite roots leave the pose unchanged.
    pub fn apply<G>(&mut self, pose: &mut HumanoidPose, root: Mat4, dt_sec: f32, ground: G)
    where
        G: FnMut(f32, f32) -> Option<f32>,
    {
        let standing = [ANKLE_GROUND_Y; 2];
        if let Some(stance) = self.stance(pose.ankle_positions(), standing, root, dt_sec, ground) {
            pose.translate_body(stance.pelvis_offset);
            pose.place_ankles(stance.ankles);
        }
    }

    /// Does the same as [`apply`](Self::apply) for the pose that `player` shows.
    ///
    /// Call it once after every update of the pose. Fails if `legs` belongs to another rig.
    pub fn apply_to_rig<G>(
        &mut self,
        player: &mut RiggedSkeletonPlayer,
        legs: &RigLegs,
        root: Mat4,
        dt_sec: f32,
        ground: G,
    ) -> EngineResult<()>
    where
        G: FnMut(f32, f32) -> Option<f32>,
    {
        let count = player.rig().joints().len();
        if legs.ankles.iter().any(|&ankle| ankle >= count) {
            return Err(EngineError::InvalidArgument(format!(
                "{legs:?} is invalid for {count} joints"
            )));
        }
        let animated = legs.ankles.map(|ankle| player.joint_position(ankle));
        if let Some(stance) = self.stance(animated, legs.standing_height, root, dt_sec, ground) {
            player.shift_joint(legs.pelvis, stance.pelvis_offset)?;
            for (index, target) in stance.ankles.into_iter().enumerate() {
                if !player.reach(legs.ankles[index], target, None)? {
                    // Holding on would straighten the leg and pull the foot off the ground.
                    self.feet[index].planted = None;
                }
            }
        }
        Ok(())
    }

    /// Decides which feet stay where they are and how far the legs adapt to the ground.
    fn stance<G>(
        &mut self,
        animated: [Vec3; 2],
        standing_height: [f32; 2],
        root: Mat4,
        dt_sec: f32,
        mut ground: G,
    ) -> Option<Stance>
    where
        G: FnMut(f32, f32) -> Option<f32>,
    {
        let base = root.w_axis.truncate();
        let scale = root.y_axis.truncate().length();
        if !root.is_finite() || scale < 1e-4 || !dt_sec.is_finite() || dt_sec <= 0.0 {
            return None;
        }
        let config = self.config;
        let decay = (-LN_2 * dt_sec / config.release_half_life.max(1e-3)).exp();
        let mut targets = [Vec3::ZERO; 2];
        let mut heights = [base.y; 2];
        for (index, foot) in self.feet.iter_mut().enumerate() {
            let world = root.transform_point3(animated[index]);
            let speed = foot.last_animated.map_or(f32::INFINITY, |last| {
                let travel = world - last;
                Vec3::new(travel.x, 0.0, travel.z).length() / dt_sec
            }) / scale;
            foot.last_animated = Some(world);

            let touching = animated[index].y - standing_height[index] < config.contact_height;
            let factor =
                compute_foot_lock_factor(speed, config.plant_speed, config.plant_speed * 2.0);
            if let Some(point) = foot.planted {
                let drag = Vec3::new(point.x - world.x, 0.0, point.z - world.z);
                foot.offset = drag;
                if !touching || drag.length() > config.max_stretch * scale {
                    foot.planted = None;
                }
            } else {
                foot.offset *= decay;
                // Planting again before the offset is gone would keep a dragged foot behind.
                let settled = foot.offset.length() < config.max_stretch * scale * 0.1;
                if touching && settled && factor >= 1.0 {
                    foot.planted = Some(world + foot.offset);
                }
            }
            let output = world + foot.offset;
            targets[index] = output;
            if let Some(height) = ground(output.x, output.z).filter(|h| h.is_finite()) {
                heights[index] = height;
            }
        }

        let placement = config.placement.solve(
            (heights[0] - base.y) / scale,
            (heights[1] - base.y) / scale,
            0.0,
        );
        let lifts = [placement.left_foot_offset_y, placement.right_foot_offset_y];
        let to_character = root.inverse();
        Some(Stance {
            pelvis_offset: Vec3::Y * placement.pelvis_offset_y,
            ankles: core::array::from_fn(|index| {
                let mut ankle = to_character.transform_point3(targets[index]);
                ankle.y = animated[index].y + placement.pelvis_offset_y + lifts[index];
                ankle
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pose::{CombatAnimPoseKind, evaluate_humanoid_pose, gait_cycles_per_second};

    fn walk_slip(locked: bool) -> (f32, usize) {
        let dt = 1.0 / 60.0;
        let speed = 1.3;
        // Playing 15% too fast reproduces the slip of a loosely matched gameplay cadence.
        let rate = gait_cycles_per_second(CombatAnimPoseKind::Walk, speed) * 1.15;
        let mut locker = FootLocker::default();
        let mut last: Option<[Vec3; 2]> = None;
        let mut slip = 0.0;
        let mut contacts = 0;
        for frame in 0..240 {
            let time = frame as f32 * dt;
            let root = Mat4::from_translation(Vec3::new(0.0, 0.0, -speed * time));
            let t = (time * rate).fract();
            let mut pose =
                evaluate_humanoid_pose(CombatAnimPoseKind::Walk, t, speed, 0.0, [0.0; 2]);
            if locked {
                locker.apply(&mut pose, root, dt, |_, _| Some(0.0));
            }
            let ankles = pose.ankle_positions().map(|a| root.transform_point3(a));
            if let Some(previous) = last {
                for (now, before) in ankles.iter().zip(previous) {
                    if now.y < 0.05 && before.y < 0.05 {
                        slip += (*now - before).length();
                        contacts += 1;
                    }
                }
            }
            last = Some(ankles);
        }
        (slip / contacts.max(1) as f32, contacts)
    }

    #[test]
    fn planted_feet_stop_sliding_while_walking() {
        let (free, _) = walk_slip(false);
        let (locked, contacts) = walk_slip(true);
        assert!(contacts > 60);
        assert!(
            locked < free * 0.5,
            "slip per contact frame {locked} m vs {free} m"
        );
    }

    #[test]
    fn feet_follow_steps_and_pelvis_drops_to_reach_the_lower_one() {
        let mut locker = FootLocker::default();
        let mut pose = evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
        let pelvis = pose.pelvis.w_axis.y;
        let ground = |x: f32, _: f32| Some(if x < 0.0 { -0.18 } else { 0.0 });
        locker.apply(&mut pose, Mat4::IDENTITY, 1.0 / 60.0, ground);
        let [left, right] = pose.ankle_positions();
        assert!((left.y - (ANKLE_GROUND_Y - 0.18)).abs() < 0.01, "{left}");
        assert!((right.y - ANKLE_GROUND_Y).abs() < 0.01, "{right}");
        assert!(pose.pelvis.w_axis.y < pelvis - 0.15);
    }
}
