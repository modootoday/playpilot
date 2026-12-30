//! Drives a [`RiggedSkeletonPlayer`] with an [`AnimGraph`] and with inverse kinematics.

use pp_base::{EngineError, EngineResult, Quat, Vec3};

use crate::graph::{AnimClipDef, AnimGraph};
use crate::ik::solve_two_bone_ik;
use crate::rig::{Rig, RigSample, RiggedSkeletonPlayer};

impl Rig {
    /// Describes a clip for a state of an [`AnimGraph`], which is then as long as the clip.
    pub fn clip_def(&self, name: &str, looping: bool) -> EngineResult<AnimClipDef> {
        let clip = &self.clips()[self.find_clip(name)?];
        AnimClipDef::new(clip.name.as_str(), clip.duration_sec, looping)
    }

    fn find_clip(&self, name: &str) -> EngineResult<usize> {
        self.clip_index(name)
            .ok_or_else(|| EngineError::NotFound(format!("animation clip '{name}'")))
    }
}

impl RiggedSkeletonPlayer {
    /// Shows what `graph` plays right now, instead of clips started with
    /// [`play`](Self::play).
    ///
    /// Call it after every [`AnimGraph::update`] with the same time step. The clips of the
    /// states are looked up by name, as [`Rig::clip_def`] sets them; if one is missing the pose
    /// stays as it is.
    pub fn follow(&mut self, graph: &AnimGraph, dt_sec: f32) -> EngineResult<()> {
        let mut samples = Vec::new();
        for layer in graph.sample_layers() {
            let clip = self.rig().find_clip(&layer.clip_id)?;
            samples.push(RigSample {
                clip,
                time_sec: layer.normalized_time * self.rig().clips()[clip].duration_sec,
                weight: layer.weight,
            });
        }
        self.show(&samples, dt_sec)
    }

    /// Bends the two bones above the joint `end`, such as an arm or a leg, so that it reaches
    /// `target` in model space. The joint keeps its own rotation.
    ///
    /// The middle joint bends toward `pole`, or stays on its side without one. Returns whether
    /// the target was within reach; otherwise the limb points at it. Like
    /// [`turn_joint`](Self::turn_joint) this lasts until the pose is next updated.
    pub fn reach(&mut self, end: usize, target: Vec3, pole: Option<Vec3>) -> EngineResult<bool> {
        let parent = |joint: usize| {
            let parent = self.rig().joints().get(joint)?.parent;
            parent.map(usize::from)
        };
        let limb = parent(end).and_then(|mid| Some((parent(mid)?, mid)));
        let (root, mid) = limb.ok_or_else(|| {
            EngineError::InvalidArgument(format!("joint {end} has no two bones above it"))
        })?;
        let [a, b, c] = [root, mid, end].map(|joint| self.joint_position(joint));
        // Turning the bend along with the limb keeps a knee from flipping to the other side.
        let pole = pole.unwrap_or_else(|| a + arc(c - a, target - a) * (b - a));
        let solved = solve_two_bone_ik(a, b, c, target, pole);

        let upper = arc(b - a, solved.mid - a);
        self.turn_joint(root, upper)?;
        let b = self.joint_position(mid);
        let lower = arc(self.joint_position(end) - b, solved.end - b);
        self.turn_joint(mid, lower)?;
        self.turn_joint(end, (lower * upper).inverse())?;
        Ok(!solved.clamped)
    }

    pub(crate) fn joint_position(&self, joint: usize) -> Vec3 {
        self.joint_matrices()[joint].w_axis.truncate()
    }
}

/// Shortest rotation from one direction to another; none if either has no length.
pub(crate) fn arc(from: Vec3, to: Vec3) -> Quat {
    match (from.try_normalize(), to.try_normalize()) {
        (Some(from), Some(to)) => Quat::from_rotation_arc(from, to),
        _ => Quat::IDENTITY,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pp_base::Mat4;

    use super::*;
    use crate::graph::{AnimStateDef, AnimTransition};
    use crate::rig::{JointPose, RigChannel, RigClip, RigJoint, RigSample};

    /// A hip, knee, foot, and toe hanging down, with one clip for each angle of the hip.
    fn leg(angles: &[(&str, f32)]) -> RiggedSkeletonPlayer {
        let joint = |parent, translation| RigJoint {
            name: String::new(),
            parent,
            rest: JointPose {
                translation,
                ..JointPose::IDENTITY
            },
            inverse_bind: Mat4::IDENTITY,
        };
        let joints = vec![
            joint(None, Vec3::Y),
            joint(Some(0), Vec3::new(0.0, -0.5, 0.05)),
            joint(Some(1), Vec3::new(0.0, -0.5, -0.05)),
            joint(Some(2), Vec3::new(0.0, 0.0, 0.2)),
        ];
        let clip = |&(name, angle): &(&str, f32)| RigClip {
            name: name.into(),
            duration_sec: 1.0,
            channels: vec![RigChannel {
                rotations: vec![(0.0, Quat::from_rotation_z(angle))],
                ..RigChannel::default()
            }],
        };
        let rig = Rig::new(joints, angles.iter().map(clip).collect()).expect("rig");
        RiggedSkeletonPlayer::new(Arc::new(rig))
    }

    fn hip_angle(player: &RiggedSkeletonPlayer) -> f32 {
        player.pose()[0].rotation.to_scaled_axis().z
    }

    #[test]
    fn a_graph_crossfades_the_clips_of_a_rig() {
        let mut player = leg(&[("Idle", 0.0), ("Kick", 1.0)]);
        let rig = Arc::clone(player.rig());
        let mut graph = AnimGraph::new();
        for name in ["idle", "kick"] {
            let clip = rig.clip_def(name, true).expect("clip");
            graph
                .add_state(AnimStateDef::new(name, clip).expect("state"))
                .expect("add");
        }
        graph
            .add_transition(AnimTransition::new("idle", "kick", 0.4).expect("transition"))
            .expect("add");
        let mut angles = Vec::new();
        for _ in 0..12 {
            graph.update(0.05);
            player.follow(&graph, 0.05).expect("clips");
            angles.push(hip_angle(&player));
        }
        assert!(angles.is_sorted(), "{angles:?}");
        assert!((angles[4] - 0.5).abs() < 1e-3, "half way: {angles:?}");
        assert!((angles[11] - 1.0).abs() < 1e-4, "{angles:?}");

        let mut other = leg(&[("Idle", 0.5)]);
        assert!(other.follow(&graph, 0.05).is_err(), "no such clip");
        assert_eq!(hip_angle(&other), 0.0);
        assert!(rig.clip_def("Jump", true).is_err());
    }

    #[test]
    fn samples_blend_by_their_share() {
        let mut player = leg(&[("Idle", 0.0), ("Kick", 1.0)]);
        let sample = |clip, weight| RigSample {
            clip,
            time_sec: 0.5,
            weight,
        };
        let blend = [sample(0, 1.0), sample(1, 3.0), sample(1, 0.0)];
        player.show(&blend, 0.1).expect("clips");
        assert!((hip_angle(&player) - 0.75).abs() < 1e-5);
        assert!(player.show(&[sample(2, 1.0)], 0.1).is_err());
        assert!(player.show(&[sample(0, f32::NAN)], 0.1).is_err());
        player.show(&[], 0.1).expect("rest pose");
        assert_eq!(hip_angle(&player), 0.0);
    }

    #[test]
    fn a_shifted_joint_takes_along_what_is_below_it() {
        let mut player = leg(&[]);
        let before = player.joint_matrices().to_vec();
        player.shift_joint(1, Vec3::X).expect("knee");
        for (joint, before) in before.iter().enumerate() {
            let moved = player.joint_position(joint) - before.w_axis.truncate();
            let expected = if joint == 0 { Vec3::ZERO } else { Vec3::X };
            assert!((moved - expected).length() < 1e-6, "{joint}: {moved}");
        }
        assert!(player.shift_joint(1, Vec3::NAN).is_err());
        assert!(player.shift_joint(4, Vec3::X).is_err());
        assert!(player.turn_joint(4, Quat::IDENTITY).is_err());
    }

    #[test]
    fn a_foot_reaches_its_target_and_stays_level() {
        let mut player = leg(&[("Idle", 0.0)]);
        player.play(0, Default::default()).expect("clip");
        player.advance(0.1);
        let posed = player.joint_matrices().to_vec();
        let target = Vec3::new(0.1, 0.3, 0.1);
        assert!(player.reach(2, target, None).expect("leg"));
        let at = |player: &RiggedSkeletonPlayer, joint| player.joint_position(joint);
        assert!((at(&player, 2) - target).length() < 1e-5);
        let half_way = (Vec3::Y + target) * 0.5;
        assert!(
            at(&player, 1).z > half_way.z + 0.1,
            "the knee keeps bending forward"
        );
        let toe = at(&player, 3) - at(&player, 2);
        assert!((toe - Vec3::Z * 0.2).length() < 1e-5, "{toe}");
        assert_eq!(player.skin_matrices(), player.joint_matrices());

        // The next update starts from the clip again.
        player.advance(0.0);
        assert_eq!(player.joint_matrices(), posed);

        assert!(!player.reach(2, Vec3::NEG_Y * 9.0, None).expect("leg"));
        assert!((at(&player, 2) - Vec3::Y).length() < 1.01);
        player.advance(0.0);
        assert!(!player.reach(2, Vec3::NAN, None).expect("leg"));
        assert_eq!(player.joint_matrices(), posed);
        assert!(
            player.reach(1, target, None).is_err(),
            "only one bone above"
        );
        assert!(player.reach(9, target, None).is_err());
    }
}
