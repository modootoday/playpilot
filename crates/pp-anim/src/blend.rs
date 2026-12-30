//! Skeletal pose blending and inertialized transitions for [`HumanoidPose`].

use core::f32::consts::LN_2;

use pp_base::{Mat4, Quat, Vec3};

use crate::pose::{HUMANOID_JOINT_COUNT, HumanoidPose};

/// Parent of each joint in [`HumanoidPose::joints`] order; the pelvis has none.
const PARENTS: [Option<usize>; HUMANOID_JOINT_COUNT] = [
    None,
    Some(0),
    Some(1),
    Some(1),
    Some(3),
    Some(1),
    Some(5),
    Some(0),
    Some(7),
    Some(0),
    Some(9),
    Some(6),
    Some(4),
    Some(1),
];

/// Pose expressed as parent-relative joints, so interpolation keeps bone lengths.
#[derive(Debug, Clone, Copy)]
struct LocalPose {
    rotations: [Quat; HUMANOID_JOINT_COUNT],
    translations: [Vec3; HUMANOID_JOINT_COUNT],
    root_offset: Vec3,
    root_pitch: f32,
}

impl LocalPose {
    fn from_pose(pose: &HumanoidPose) -> Self {
        let joints = pose.joints();
        let mut local = Self {
            rotations: [Quat::IDENTITY; HUMANOID_JOINT_COUNT],
            translations: [Vec3::ZERO; HUMANOID_JOINT_COUNT],
            root_offset: pose.root_offset,
            root_pitch: pose.root_pitch,
        };
        for (index, joint) in joints.iter().enumerate() {
            let relative = match PARENTS[index] {
                Some(parent) => joints[parent].inverse() * *joint,
                None => *joint,
            };
            local.rotations[index] = Quat::from_mat4(&relative).normalize();
            local.translations[index] = relative.w_axis.truncate();
        }
        local
    }

    fn to_pose(self) -> HumanoidPose {
        let mut joints = [Mat4::IDENTITY; HUMANOID_JOINT_COUNT];
        for index in 0..HUMANOID_JOINT_COUNT {
            let relative =
                Mat4::from_rotation_translation(self.rotations[index], self.translations[index]);
            joints[index] = match PARENTS[index] {
                Some(parent) => joints[parent] * relative,
                None => relative,
            };
        }
        HumanoidPose::from_joints(joints, self.root_offset, self.root_pitch)
    }

    fn lerp(&self, other: &Self, weight: f32) -> Self {
        Self {
            rotations: core::array::from_fn(|i| {
                self.rotations[i].slerp(other.rotations[i], weight)
            }),
            translations: core::array::from_fn(|i| {
                self.translations[i].lerp(other.translations[i], weight)
            }),
            root_offset: self.root_offset.lerp(other.root_offset, weight),
            root_pitch: self.root_pitch + (other.root_pitch - self.root_pitch) * weight,
        }
    }
}

/// Blends poses by weight, for example from the clips of
/// [`AnimGraph::sample_layers`](crate::AnimGraph::sample_layers).
///
/// Joints interpolate in parent space, so limbs never shrink. Feet follow the blended ankle
/// positions through IK, which keeps them on the ground while the hips change height. Entries
/// with a non-positive or non-finite weight are ignored; returns `None` when none remain.
pub fn blend_poses(poses: &[(HumanoidPose, f32)]) -> Option<HumanoidPose> {
    let mut usable = poses
        .iter()
        .filter(|(pose, weight)| weight.is_finite() && *weight > 0.0 && pose.is_finite());
    let (first, first_weight) = usable.next()?;
    let mut total = *first_weight;
    let mut local = LocalPose::from_pose(first);
    let mut ankles = first.ankle_positions();
    let mut blended = false;
    for (pose, weight) in usable {
        total += *weight;
        let share = *weight / total;
        local = local.lerp(&LocalPose::from_pose(pose), share);
        for (ankle, other) in ankles.iter_mut().zip(pose.ankle_positions()) {
            *ankle = ankle.lerp(other, share);
        }
        blended = true;
    }
    if !blended {
        return Some(*first);
    }
    let mut pose = local.to_pose();
    pose.place_ankles(ankles);
    Some(pose)
}

/// Offset and velocity decaying to zero like a critically damped spring.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DecayingOffset {
    pub(crate) value: Vec3,
    pub(crate) velocity: Vec3,
}

impl DecayingOffset {
    pub(crate) fn advance(&mut self, half_life: f32, dt: f32) {
        let rate = 2.0 * LN_2 / half_life;
        let drive = self.velocity + self.value * rate;
        let decay = (-rate * dt).exp();
        self.value = (self.value + drive * dt) * decay;
        self.velocity = (self.velocity - drive * (rate * dt)) * decay;
    }
}

/// Smooths animation changes by decaying the difference from the previous motion.
///
/// Unlike a crossfade, only the new animation is evaluated after a switch. The momentum of the
/// old one carries over, so an interrupted swing settles instead of snapping or freezing.
#[derive(Debug, Clone)]
pub struct PoseInertializer {
    half_life_sec: f32,
    pending: bool,
    output: Option<LocalPose>,
    joint_velocity: [Vec3; HUMANOID_JOINT_COUNT],
    root_velocity: [Vec3; 2],
    joint_offsets: [DecayingOffset; HUMANOID_JOINT_COUNT],
    /// Pelvis translation and root displacement offsets.
    root_offsets: [DecayingOffset; 2],
}

impl PoseInertializer {
    /// Creates an inertializer whose offsets halve about every `half_life_sec` seconds.
    pub fn new(half_life_sec: f32) -> Self {
        Self {
            half_life_sec: if half_life_sec.is_finite() {
                half_life_sec.max(1e-3)
            } else {
                0.1
            },
            pending: false,
            output: None,
            joint_velocity: [Vec3::ZERO; HUMANOID_JOINT_COUNT],
            root_velocity: [Vec3::ZERO; 2],
            joint_offsets: [DecayingOffset::default(); HUMANOID_JOINT_COUNT],
            root_offsets: [DecayingOffset::default(); 2],
        }
    }

    /// Announces that the next [`update`](Self::update) target comes from another animation.
    pub fn begin_transition(&mut self) {
        self.pending = true;
    }

    /// Forgets all motion history, for example after a teleport.
    pub fn reset(&mut self) {
        *self = Self::new(self.half_life_sec);
    }

    /// Returns `target` plus whatever remains of earlier transitions.
    pub fn update(&mut self, target: &HumanoidPose, dt_sec: f32) -> HumanoidPose {
        if !target.is_finite() {
            return self.output.map_or(*target, LocalPose::to_pose);
        }
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.0, 0.1)
        } else {
            0.0
        };
        let goal = LocalPose::from_pose(target);
        let Some(previous) = self.output else {
            self.output = Some(goal);
            self.pending = false;
            return *target;
        };

        if self.pending {
            self.pending = false;
            for i in 0..HUMANOID_JOINT_COUNT {
                self.joint_offsets[i] = DecayingOffset {
                    value: rotation_between(goal.rotations[i], previous.rotations[i]),
                    velocity: self.joint_velocity[i],
                };
            }
            self.root_offsets = [
                DecayingOffset {
                    value: previous.translations[0] - goal.translations[0],
                    velocity: self.root_velocity[0],
                },
                DecayingOffset {
                    value: previous.root_offset - goal.root_offset,
                    velocity: self.root_velocity[1],
                },
            ];
        }

        let mut out = goal;
        for (rotation, offset) in out.rotations.iter_mut().zip(&mut self.joint_offsets) {
            offset.advance(self.half_life_sec, dt);
            *rotation = (Quat::from_scaled_axis(offset.value) * *rotation).normalize();
        }
        for offset in &mut self.root_offsets {
            offset.advance(self.half_life_sec, dt);
        }
        out.translations[0] += self.root_offsets[0].value;
        out.root_offset += self.root_offsets[1].value;

        if dt > 0.0 {
            self.joint_velocity = core::array::from_fn(|i| {
                rotation_between(previous.rotations[i], out.rotations[i]) / dt
            });
            self.root_velocity = [
                (out.translations[0] - previous.translations[0]) / dt,
                (out.root_offset - previous.root_offset) / dt,
            ];
        }
        self.output = Some(out);
        out.to_pose()
    }
}

/// Scaled-axis rotation taking `from` to `to` along the shorter arc.
pub(crate) fn rotation_between(from: Quat, to: Quat) -> Vec3 {
    let delta = to * from.inverse();
    let shortest = if delta.w < 0.0 { -delta } else { delta };
    shortest.to_scaled_axis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pose::{CombatAnimPoseKind, evaluate_humanoid_pose};

    fn pose(kind: CombatAnimPoseKind, t: f32) -> HumanoidPose {
        evaluate_humanoid_pose(kind, t, 3.0, 0.0, [0.0; 2])
    }

    fn largest_joint_step(a: &HumanoidPose, b: &HumanoidPose) -> f32 {
        a.joints()
            .iter()
            .zip(b.joints())
            .map(|(x, y)| (x.w_axis - y.w_axis).truncate().length())
            .fold(0.0, f32::max)
    }

    #[test]
    fn local_round_trip_reproduces_every_pose() {
        for kind in CombatAnimPoseKind::ALL {
            let source = pose(kind, 0.4);
            let restored = LocalPose::from_pose(&source).to_pose();
            assert!(largest_joint_step(&source, &restored) < 1e-4, "{kind:?}");
        }
    }

    #[test]
    fn blending_preserves_limb_lengths_and_grounded_feet() {
        let idle = pose(CombatAnimPoseKind::Idle, 0.0);
        let cleave = pose(CombatAnimPoseKind::HeavyCleave, 0.72);
        let Some(mixed) = blend_poses(&[(idle, 0.5), (cleave, 0.5)]) else {
            panic!("two weighted poses must blend");
        };
        let joints = mixed.joints();
        let gap = |a: usize, b: usize| (joints[a].w_axis - joints[b].w_axis).truncate().length();
        assert!((gap(7, 8) - 0.45).abs() < 1e-3);
        assert!((gap(3, 4) - 0.30).abs() < 1e-3);
        for ankle in mixed.ankle_positions() {
            assert!(
                (ankle.y - 0.04).abs() < 0.03,
                "ankle left the ground: {ankle}"
            );
        }
        assert!(blend_poses(&[(idle, 0.0), (cleave, f32::NAN)]).is_none());
    }

    #[test]
    fn inertialized_transition_has_no_pop_and_converges() {
        let dt = 1.0 / 60.0;
        let mut smoother = PoseInertializer::new(0.08);
        smoother.update(&pose(CombatAnimPoseKind::HeavyCleave, 0.60), dt);
        let mut last = smoother.update(&pose(CombatAnimPoseKind::HeavyCleave, 0.62), dt);
        let target = pose(CombatAnimPoseKind::ShieldRaise, 1.0);
        let raw_jump = largest_joint_step(&last, &target);
        smoother.begin_transition();
        for frame in 0..90 {
            let next = smoother.update(&target, dt);
            let step = largest_joint_step(&last, &next);
            assert!(step < raw_jump * 0.35, "pop of {step} m at frame {frame}");
            last = next;
        }
        assert!(largest_joint_step(&last, &target) < 1e-3);
    }
}
