//! World-space foot planting and ground adaptation for [`HumanoidPose`] and rigs of any shape.

use core::f32::consts::LN_2;
use std::sync::Arc;

use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3};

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

/// Ground at one sampled world XZ position. Height is independent of normal validity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootGroundContact {
    pub height: f32,
    /// World-space up-facing surface normal, if known.
    pub normal: Option<Vec3>,
}

/// Rig-bound authored sole reference normals for surface-aware ankle alignment.
///
/// Axes are local plane normals, not an assumption about an imported joint's +Y.
/// Max tilt bounds the correction angle, not the accepted terrain slope.
#[derive(Debug, Clone)]
pub struct RigFootSurface {
    rig: Arc<Rig>,
    legs: RigLegs,
    local_sole_normals: [Vec3; 2],
    max_tilt_rad: f32,
}

impl RigFootSurface {
    /// Validates two separate leg chains below their common pelvis, the explicit
    /// local sole normals, and a finite correction limit from 0 to 90 degrees.
    pub fn new(
        rig: Arc<Rig>,
        legs: RigLegs,
        local_sole_normals: [Vec3; 2],
        max_tilt_deg: f32,
    ) -> EngineResult<Self> {
        let invalid =
            || EngineError::InvalidArgument("invalid rig foot surface configuration".into());
        let parent = |joint: usize| rig.joints().get(joint)?.parent.map(usize::from);
        let below = |mut joint: usize, ancestor: usize| {
            while let Some(p) = parent(joint) {
                if p == ancestor {
                    return true;
                }
                joint = p;
            }
            false
        };
        let roots = legs.ankles.map(|ankle| parent(ankle).and_then(parent));
        let [Some(left), Some(right)] = roots else {
            return Err(invalid());
        };
        if legs.pelvis >= rig.joints().len()
            || left == right
            || below(left, right)
            || below(right, left)
            || !below(left, legs.pelvis)
            || !below(right, legs.pelvis)
            || legs.ankles[0] == legs.ankles[1]
            || !legs.standing_height.iter().all(|v| v.is_finite())
            || !max_tilt_deg.is_finite()
            || !(0.0..=90.0).contains(&max_tilt_deg)
        {
            return Err(invalid());
        }
        let [Some(left_normal), Some(right_normal)] =
            local_sole_normals.map(|axis| axis.try_normalize())
        else {
            return Err(invalid());
        };
        Ok(Self {
            rig,
            legs,
            local_sole_normals: [left_normal, right_normal],
            max_tilt_rad: max_tilt_deg.to_radians(),
        })
    }
}

/// The shared height solver lifts in character +Y, so surface-aware calls support
/// only proper, upright affine similarity transforms (yaw and positive uniform scale), within the checked floating-point tolerance.
fn upright_root(root: Mat4) -> bool {
    if !root.is_finite()
        || root.x_axis.w != 0.0
        || root.y_axis.w != 0.0
        || root.z_axis.w != 0.0
        || root.w_axis.w != 1.0
    {
        return false;
    }
    let [x, y, z] = [
        root.x_axis.truncate(),
        root.y_axis.truncate(),
        root.z_axis.truncate(),
    ];
    let scale = y.length();
    if !scale.is_finite() || scale < 1.0e-4 {
        return false;
    }
    let [x, y, z] = [x / scale, y / scale, z / scale];
    let eps = 1.0e-4;
    (x.length_squared() - 1.0).abs() <= eps
        && (z.length_squared() - 1.0).abs() <= eps
        && (y - Vec3::Y).length() <= eps
        && x.dot(y).abs() <= eps
        && x.dot(z).abs() <= eps
        && y.dot(z).abs() <= eps
        && (x.cross(y).dot(z) - 1.0).abs() <= eps
        && root.determinant().is_finite()
        && root.determinant() > 0.0
        && root.inverse().is_finite()
}

/// Applies the inverse transpose to a local plane normal, not the position transform.
fn model_sole_normal(matrix: Mat4, local: Vec3) -> Option<Vec3> {
    let determinant = matrix.determinant();
    if !matrix.is_finite() || !determinant.is_finite() || determinant == 0.0 {
        return None;
    }
    transpose_linear(matrix.inverse(), local).try_normalize()
}

fn transpose_linear(matrix: Mat4, vector: Vec3) -> Vec3 {
    Vec3::new(
        matrix.x_axis.truncate().dot(vector),
        matrix.y_axis.truncate().dot(vector),
        matrix.z_axis.truncate().dot(vector),
    )
}

/// Where [`FootLocker`] wants the legs, in character space.
struct Stance {
    pelvis_offset: Vec3,
    ankles: [Vec3; 2],
    normals: [Option<Vec3>; 2],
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
    pub fn apply<G>(&mut self, pose: &mut HumanoidPose, root: Mat4, dt_sec: f32, mut ground: G)
    where
        G: FnMut(f32, f32) -> Option<f32>,
    {
        let standing = [ANKLE_GROUND_Y; 2];
        if let Some(stance) = self.stance(
            pose.ankle_positions(),
            standing,
            root,
            dt_sec,
            false,
            |x, z| {
                ground(x, z).map(|height| FootGroundContact {
                    height,
                    normal: None,
                })
            },
        ) {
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
        mut ground: G,
    ) -> EngineResult<()>
    where
        G: FnMut(f32, f32) -> Option<f32>,
    {
        self.apply_rig_contacts(player, legs, root, dt_sec, None, |x, z| {
            ground(x, z).map(|height| FootGroundContact {
                height,
                normal: None,
            })
        })
    }

    /// Height locking plus optional surface orientation, using the same stance and reach solver.
    ///
    /// Call after base/masked evaluation and before secondary motion. Root must be
    /// an upright, proper affine similarity with positive uniform scale; the shared
    /// height solver lifts along world +Y. Invalid rig binding/root is rejected
    /// before stance mutation. Valid height without an up-facing finite normal
    /// keeps height-only behavior. Missing/invalid height releases that plant and
    /// uses the existing fallback height for this frame, without aligning.
    /// Only planted, reachable ankles receive a bounded normal swing about their
    /// current pivot; this aligns reference normals, not contact of every mesh vertex.
    pub fn apply_to_rig_surface<G>(
        &mut self,
        player: &mut RiggedSkeletonPlayer,
        surface: &RigFootSurface,
        root: Mat4,
        dt_sec: f32,
        ground: G,
    ) -> EngineResult<()>
    where
        G: FnMut(f32, f32) -> Option<FootGroundContact>,
    {
        if !Arc::ptr_eq(player.rig(), &surface.rig) || !upright_root(root) {
            return Err(EngineError::InvalidArgument(
                "surface foot lock needs the same rig and an upright proper uniform root".into(),
            ));
        }
        if !surface
            .legs
            .ankles
            .iter()
            .zip(surface.local_sole_normals)
            .all(|(&ankle, normal)| {
                model_sole_normal(player.joint_matrices()[ankle], normal).is_some()
            })
        {
            return Err(EngineError::InvalidArgument(
                "invalid current ankle normal transform".into(),
            ));
        }
        self.apply_rig_contacts(player, &surface.legs, root, dt_sec, Some(surface), ground)
    }

    fn apply_rig_contacts<G>(
        &mut self,
        player: &mut RiggedSkeletonPlayer,
        legs: &RigLegs,
        root: Mat4,
        dt_sec: f32,
        surface: Option<&RigFootSurface>,
        ground: G,
    ) -> EngineResult<()>
    where
        G: FnMut(f32, f32) -> Option<FootGroundContact>,
    {
        let count = player.rig().joints().len();
        if legs.ankles.iter().any(|&ankle| ankle >= count) {
            return Err(EngineError::InvalidArgument(format!(
                "{legs:?} is invalid for {count} joints"
            )));
        }
        let animated = legs.ankles.map(|ankle| player.joint_position(ankle));
        if let Some(stance) = self.stance(
            animated,
            legs.standing_height,
            root,
            dt_sec,
            surface.is_some(),
            ground,
        ) {
            player.shift_joint(legs.pelvis, stance.pelvis_offset)?;
            let mut reachable = [false; 2];
            for (index, target) in stance.ankles.into_iter().enumerate() {
                reachable[index] = player.reach(legs.ankles[index], target, None)?;
                if !reachable[index] {
                    // Holding on would straighten the leg and pull the foot off the ground.
                    self.feet[index].planted = None;
                }
            }
            if let Some(surface) = surface
                && surface.max_tilt_rad > 0.0
            {
                for (index, ankle) in legs.ankles.into_iter().enumerate() {
                    if !reachable[index] || self.feet[index].planted.is_none() {
                        continue;
                    }
                    let Some(world_normal) = stance.normals[index] else {
                        continue;
                    };
                    // For a proper uniform root, transpose of its linear part is the
                    // world-to-model normal map up to scale.
                    let Some(target) = transpose_linear(root, world_normal).try_normalize() else {
                        continue;
                    };
                    let Some(current) = model_sole_normal(
                        player.joint_matrices()[ankle],
                        surface.local_sole_normals[index],
                    ) else {
                        continue;
                    };
                    let angle = current.cross(target).length().atan2(current.dot(target));
                    if angle <= 1.0e-4 {
                        continue;
                    }
                    let swing = Quat::from_rotation_arc(current, target);
                    let rotation = if angle <= surface.max_tilt_rad {
                        swing
                    } else {
                        Quat::IDENTITY
                            .slerp(swing, surface.max_tilt_rad / angle)
                            .normalize()
                    };
                    player.turn_joint(ankle, rotation)?;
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
        require_support: bool,
        mut ground: G,
    ) -> Option<Stance>
    where
        G: FnMut(f32, f32) -> Option<FootGroundContact>,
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
        let mut normals = [None; 2];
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
            if let Some(contact) = ground(output.x, output.z).filter(|c| c.height.is_finite()) {
                heights[index] = contact.height;
                normals[index] = contact
                    .normal
                    .and_then(Vec3::try_normalize)
                    .filter(|n| n.y > 0.0);
            } else if require_support {
                foot.planted = None;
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
            normals,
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

    fn slope_fixture() -> EngineResult<Arc<Rig>> {
        use crate::rig::{JointPose, RigJoint};
        use pp_base::Quat;
        let joint = |name: &str, parent, translation, rotation| RigJoint {
            name: name.into(),
            parent,
            rest: JointPose {
                translation,
                rotation,
                ..JointPose::IDENTITY
            },
            inverse_bind: Mat4::IDENTITY,
        };
        let ankle_rotation = Quat::from_rotation_x(0.4);
        Ok(Arc::new(Rig::new(
            vec![
                joint("pelvis", None, Vec3::Y, Quat::IDENTITY),
                joint(
                    "left_thigh",
                    Some(0),
                    Vec3::new(-0.28, -0.05, 0.0),
                    Quat::IDENTITY,
                ),
                joint(
                    "left_knee",
                    Some(1),
                    Vec3::new(0.0, -0.45, 0.12),
                    Quat::IDENTITY,
                ),
                joint(
                    "left_ankle",
                    Some(2),
                    Vec3::new(0.0, -0.45, -0.12),
                    ankle_rotation,
                ),
                joint(
                    "left_toe",
                    Some(3),
                    Vec3::new(0.0, 0.0, 0.18),
                    Quat::IDENTITY,
                ),
                joint(
                    "right_thigh",
                    Some(0),
                    Vec3::new(0.28, -0.05, 0.0),
                    Quat::IDENTITY,
                ),
                joint(
                    "right_knee",
                    Some(5),
                    Vec3::new(0.0, -0.45, 0.12),
                    Quat::IDENTITY,
                ),
                joint(
                    "right_ankle",
                    Some(6),
                    Vec3::new(0.0, -0.45, -0.12),
                    ankle_rotation,
                ),
                joint(
                    "right_toe",
                    Some(7),
                    Vec3::new(0.0, 0.0, 0.18),
                    Quat::IDENTITY,
                ),
            ],
            vec![],
        )?))
    }

    #[test]
    fn rig_ankle_reference_normal_aligns_with_plane() -> EngineResult<()> {
        let rig = slope_fixture()?;
        let legs = RigLegs::new(&rig, "pelvis", ["left_ankle", "right_ankle"])?;
        let sole = Quat::from_rotation_x(-0.4) * Vec3::Y;
        let surface = RigFootSurface::new(Arc::clone(&rig), legs, [sole; 2], 60.0)?;
        let mut eligible_count = 0;
        for degrees in [0.0_f32, 15.0, -15.0, 35.0, -35.0] {
            for (yaw, scale) in [(0.0, 1.0), (0.7, 0.7), (-0.6, 2.0)] {
                let root = if yaw == 0.0 && scale == 1.0 {
                    Mat4::IDENTITY
                } else {
                    Mat4::from_scale_rotation_translation(
                        Vec3::splat(scale),
                        Quat::from_rotation_y(yaw),
                        Vec3::new(1.0, 3.0, -2.0),
                    )
                };
                let slope = degrees.to_radians().tan();
                let normal = Vec3::new(-slope, 1.0, 0.0).normalize();
                let height = |x: f32| root.w_axis.y + slope * (x - root.w_axis.x);
                let mut base = RiggedSkeletonPlayer::new(Arc::clone(&rig));
                let mut player = base.clone();
                let mut old = FootLocker::default();
                let mut locker = FootLocker::default();
                let mut old_queries = Vec::new();
                let mut new_queries = Vec::new();
                for _ in 0..3 {
                    base.advance(0.0);
                    player.advance(0.0);
                    old.apply_to_rig(&mut base, &legs, root, 1.0 / 60.0, |x, z| {
                        old_queries.push([x, z]);
                        Some(height(x))
                    })?;
                    locker.apply_to_rig_surface(
                        &mut player,
                        &surface,
                        root,
                        1.0 / 60.0,
                        |x, z| {
                            new_queries.push([x, z]);
                            Some(FootGroundContact {
                                height: height(x),
                                normal: Some(normal),
                            })
                        },
                    )?;
                }
                assert_eq!(old_queries, new_queries);
                assert_eq!(old_queries.len(), 6);
                assert_eq!(old.planted(), [true, true]);
                assert_eq!(locker.planted(), [true, true]);
                assert_eq!(base.pose(), player.pose());
                for index in [0, 1, 2, 5, 6] {
                    assert_eq!(base.joint_matrices()[index], player.joint_matrices()[index]);
                }
                for (i, ankle) in legs.ankles.into_iter().enumerate() {
                    let before = (root * base.joint_matrices()[ankle])
                        .transform_vector3(sole)
                        .normalize();
                    let after = (root * player.joint_matrices()[ankle])
                        .transform_vector3(sole)
                        .normalize();
                    let error =
                        |v: Vec3| v.cross(normal).length().atan2(v.dot(normal)).to_degrees();
                    let pivot_error = base
                        .joint_position(ankle)
                        .distance(player.joint_position(ankle));
                    assert!(pivot_error < 1.0e-5);
                    eprintln!(
                        "plane={degrees} yaw={yaw} scale={scale} ankle={ankle} planted={} before={:.6} after={:.6} pivot_error={pivot_error:.9}",
                        locker.planted()[i],
                        error(before),
                        error(after)
                    );
                    if locker.planted()[i] {
                        eligible_count += 1;
                        assert!(
                            error(after) < 0.5,
                            "planted ankle reference normal mismatch {}",
                            error(after)
                        );
                    } else {
                        assert_eq!(base.joint_matrices()[ankle], player.joint_matrices()[ankle]);
                    }
                }
                if degrees == 0.0 {
                    assert_eq!(base.skin_matrices(), player.skin_matrices());
                }
            }
        }
        assert_eq!(eligible_count, 30);
        eprintln!("eligible aligned ankles={eligible_count}");
        Ok(())
    }

    #[test]
    fn sole_normal_uses_inverse_transpose_for_nonuniform_bone() -> EngineResult<()> {
        let tangent = Vec3::new(1.0, 2.0, -1.0).normalize();
        let bitangent = tangent.cross(Vec3::Z).normalize();
        let local = tangent.cross(bitangent).normalize();
        let bone = Mat4::from_scale_rotation_translation(
            Vec3::new(0.5, 2.0, 1.7),
            Quat::from_rotation_y(0.75) * Quat::from_rotation_x(-0.4),
            Vec3::new(2.0, -5.0, 1.0),
        );
        let oracle = bone
            .transform_vector3(tangent)
            .cross(bone.transform_vector3(bitangent))
            .normalize();
        let actual = model_sole_normal(bone, local)
            .ok_or_else(|| EngineError::InvalidArgument("nonuniform bone normal".into()))?;
        let error = actual
            .cross(oracle)
            .length()
            .atan2(actual.dot(oracle))
            .to_degrees();
        assert!(error < 1.0e-3);
        let wrong = bone.transform_vector3(local).normalize();
        assert!(wrong.cross(oracle).length() > 0.1);
        eprintln!("nonuniform bone inverse transpose angle error={error:.9} degrees");
        Ok(())
    }

    #[test]
    fn surface_alignment_skips_airborne_and_unreachable_ankles() -> EngineResult<()> {
        let rig = slope_fixture()?;
        let legs = RigLegs::new(&rig, "pelvis", ["left_ankle", "right_ankle"])?;
        let sole = Quat::from_rotation_x(-0.4) * Vec3::Y;
        let surface = RigFootSurface::new(Arc::clone(&rig), legs, [sole; 2], 60.0)?;
        let normal = Vec3::new(-0.25, 1.0, 0.0).normalize();
        let mut old = FootLocker::default();
        let mut new = FootLocker::default();
        let mut before = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        let mut after = before.clone();
        for _ in 0..3 {
            before.advance(0.0);
            after.advance(0.0);
            old.apply_to_rig(&mut before, &legs, Mat4::IDENTITY, 1.0 / 60.0, |_, _| {
                Some(0.0)
            })?;
            new.apply_to_rig_surface(&mut after, &surface, Mat4::IDENTITY, 1.0 / 60.0, |_, _| {
                Some(FootGroundContact {
                    height: 0.0,
                    normal: Some(normal),
                })
            })?;
        }
        assert_eq!(new.planted(), [true, true]);
        before.advance(0.0);
        after.advance(0.0);
        before.shift_joint(legs.ankles[0], Vec3::Y * 0.2)?;
        after.shift_joint(legs.ankles[0], Vec3::Y * 0.2)?;
        old.apply_to_rig(&mut before, &legs, Mat4::IDENTITY, 1.0 / 60.0, |_, _| {
            Some(0.0)
        })?;
        new.apply_to_rig_surface(&mut after, &surface, Mat4::IDENTITY, 1.0 / 60.0, |_, _| {
            Some(FootGroundContact {
                height: 0.0,
                normal: Some(normal),
            })
        })?;
        assert!(!new.planted()[0]);
        assert_eq!(
            before.joint_matrices()[legs.ankles[0]],
            after.joint_matrices()[legs.ankles[0]]
        );
        // With no pelvis drop available, the lower contact lies beyond reach.
        let config = FootLockConfig {
            placement: FootPlacementSolver {
                max_pelvis_drop: 0.0,
                max_foot_offset: 0.38,
            },
            ..Default::default()
        };
        let mut old = FootLocker::new(config);
        let mut new = FootLocker::new(config);
        let mut before = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        let mut after = before.clone();
        for _ in 0..3 {
            before.advance(0.0);
            after.advance(0.0);
            let height = |x: f32| if x < 0.0 { -0.35 } else { 0.0 };
            old.apply_to_rig(&mut before, &legs, Mat4::IDENTITY, 1.0 / 60.0, |x, _| {
                Some(height(x))
            })?;
            new.apply_to_rig_surface(&mut after, &surface, Mat4::IDENTITY, 1.0 / 60.0, |x, _| {
                Some(FootGroundContact {
                    height: height(x),
                    normal: Some(normal),
                })
            })?;
        }
        assert!(!new.planted()[0]);
        assert_eq!(old.planted(), new.planted());
        assert_eq!(
            before.joint_matrices()[legs.ankles[0]],
            after.joint_matrices()[legs.ankles[0]]
        );
        eprintln!("airborne and unreachable left ankle orientation unchanged");
        Ok(())
    }

    #[test]
    fn surface_foot_policy_bounds_corrections_and_rejects_invalid_frames() -> EngineResult<()> {
        let rig = slope_fixture()?;
        let legs = RigLegs::new(&rig, "pelvis", ["left_ankle", "right_ankle"])?;
        let sole = Quat::from_rotation_x(-0.4) * Vec3::Y;
        assert!(RigFootSurface::new(Arc::clone(&rig), legs, [Vec3::ZERO, sole], 45.0).is_err());
        assert!(RigFootSurface::new(Arc::clone(&rig), legs, [sole; 2], f32::NAN).is_err());
        let surface = RigFootSurface::new(Arc::clone(&rig), legs, [sole; 2], 5.0)?;
        let zero = RigFootSurface::new(Arc::clone(&rig), legs, [sole; 2], 0.0)?;
        let foreign = RigFootSurface::new(Arc::new((*rig).clone()), legs, [sole; 2], 45.0)?;
        let slope = 15.0_f32.to_radians().tan();
        let normal = Vec3::new(-slope, 1.0, 0.0).normalize();
        let ground = |x: f32, _: f32| {
            Some(FootGroundContact {
                height: slope * x,
                normal: Some(normal),
            })
        };
        let mut player = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        let mut locker = FootLocker::default();
        for _ in 0..3 {
            player.advance(0.0);
            locker.apply_to_rig_surface(
                &mut player,
                &surface,
                Mat4::IDENTITY,
                1.0 / 60.0,
                ground,
            )?;
        }
        assert_eq!(locker.planted(), [true, true]);
        for ankle in legs.ankles {
            let axis = player.joint_matrices()[ankle]
                .transform_vector3(sole)
                .normalize();
            let error = axis
                .cross(normal)
                .length()
                .atan2(axis.dot(normal))
                .to_degrees();
            assert!((error - 10.0).abs() < 0.1);
        }
        let prior = player.skin_matrices().to_vec();
        let plants = locker.planted();
        let mut queries = 0;
        for root in [
            Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0)),
            Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)),
            Mat4::from_scale(Vec3::ZERO),
            Mat4::from_rotation_x(0.1),
            Mat4::from_cols(
                Vec3::X.extend(0.0),
                Vec3::new(0.1, 1.0, 0.0).extend(0.0),
                Vec3::Z.extend(0.0),
                pp_base::Vec4::W,
            ),
            Mat4::from_cols(
                Vec3::X.extend(0.1),
                Vec3::Y.extend(0.0),
                Vec3::Z.extend(0.0),
                pp_base::Vec4::W,
            ),
        ] {
            assert!(
                locker
                    .apply_to_rig_surface(&mut player, &surface, root, 1.0 / 60.0, |_, _| {
                        queries += 1;
                        None
                    })
                    .is_err()
            );
        }
        assert!(
            locker
                .apply_to_rig_surface(&mut player, &foreign, Mat4::IDENTITY, 1.0 / 60.0, |_, _| {
                    queries += 1;
                    None
                })
                .is_err()
        );
        assert_eq!(queries, 0);
        assert_eq!(locker.planted(), plants);
        assert_eq!(player.skin_matrices(), prior);

        // Valid height with absent/invalid orientation or zero limit is precisely
        // the old height-only result. Missing height releases the surface plant.
        for (surface, maybe_normal) in [
            (&surface, None),
            (&surface, Some(Vec3::ZERO)),
            (&surface, Some(-Vec3::Y)),
            (&surface, Some(Vec3::splat(f32::NAN))),
            (&zero, Some(normal)),
        ] {
            let mut old = FootLocker::default();
            let mut new = FootLocker::default();
            let mut before = RiggedSkeletonPlayer::new(Arc::clone(&rig));
            let mut after = before.clone();
            for _ in 0..3 {
                before.advance(0.0);
                after.advance(0.0);
                old.apply_to_rig(&mut before, &legs, Mat4::IDENTITY, 1.0 / 60.0, |x, _| {
                    Some(slope * x)
                })?;
                new.apply_to_rig_surface(
                    &mut after,
                    surface,
                    Mat4::IDENTITY,
                    1.0 / 60.0,
                    |x, _| {
                        Some(FootGroundContact {
                            height: slope * x,
                            normal: maybe_normal,
                        })
                    },
                )?;
            }
            assert_eq!(before.skin_matrices(), after.skin_matrices());
            assert_eq!(old.planted(), new.planted());
        }
        player.advance(0.0);
        locker.apply_to_rig_surface(
            &mut player,
            &surface,
            Mat4::IDENTITY,
            1.0 / 60.0,
            |_, _| None,
        )?;
        assert_eq!(locker.planted(), [false, false]);
        Ok(())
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
