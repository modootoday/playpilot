//! Lets joints of a rig, such as hair, tails, and straps, swing behind the animation.

use std::sync::Arc;

use pp_base::{EngineError, EngineResult, Mat4, Quat};

use crate::rig::{Rig, RiggedSkeletonPlayer};
use crate::rig_control::arc;
use crate::spring_bone::{SpringBoneChain, SpringBoneConfig, SpringSphereCollider};

/// A run of joints that swings from the joint above it.
///
/// At rest the joints keep the shape of the rest pose; what clips do to them only shows as
/// twist. The last joint turns along with the one before it.
#[derive(Debug, Clone)]
pub struct RigSpring {
    /// Joint that carries the chain, if it does not start at a root.
    anchor: Option<usize>,
    joints: Vec<usize>,
    chain: SpringBoneChain,
    started: bool,
}

impl RigSpring {
    /// Makes the joints from `first` down to `last` swing, for characters drawn at `scale`.
    ///
    /// Fails unless `last` is below `first` and every joint is away from the one above it.
    pub fn new(
        rig: &Arc<Rig>,
        first: usize,
        last: usize,
        scale: f32,
        config: SpringBoneConfig,
    ) -> EngineResult<Self> {
        let parent = |joint: usize| {
            let joint = rig.joints().get(joint)?;
            joint.parent.map(usize::from)
        };
        let mut joints = vec![last];
        let mut top = last;
        while top != first {
            top = parent(top).ok_or_else(|| {
                EngineError::InvalidArgument(format!("joint {last} is not below joint {first}"))
            })?;
            joints.push(top);
        }
        joints.reverse();
        let anchor = parent(first);
        let rest = RiggedSkeletonPlayer::new(Arc::clone(rig));
        if joints.iter().any(|&joint| joint >= rig.joints().len()) {
            return Err(EngineError::InvalidArgument(format!(
                "the rig has no joint {first}"
            )));
        }
        let upright = anchor_rotation(&rest, anchor).inverse();
        let origin = rest.joint_position(first);
        let nodes = joints
            .iter()
            .map(|&joint| upright * (rest.joint_position(joint) - origin) * scale);
        Ok(Self {
            anchor,
            chain: SpringBoneChain::new(nodes.collect(), config)?,
            joints,
            started: false,
        })
    }

    /// Settings of the simulation, for example to change the wind.
    pub fn config_mut(&mut self) -> &mut SpringBoneConfig {
        self.chain.config_mut()
    }

    /// Starts over from the shape at rest with the next [`apply`](Self::apply).
    pub fn reset(&mut self) {
        self.started = false;
    }

    /// Moves the chain on by `dt_sec` and turns the joints of `player` to match it.
    ///
    /// Call it once after every update of the pose. `root` places the character in the world,
    /// where gravity, wind, and `colliders` apply. A non-finite one leaves the pose as it is.
    pub fn apply(
        &mut self,
        player: &mut RiggedSkeletonPlayer,
        root: Mat4,
        dt_sec: f32,
        colliders: &[SpringSphereCollider],
    ) -> EngineResult<()> {
        let count = player.rig().joints().len();
        if let Some(joint) = self.joints.iter().find(|&&joint| joint >= count) {
            return Err(EngineError::InvalidArgument(format!(
                "the rig has no joint {joint}"
            )));
        }
        if !root.is_finite() {
            return Ok(());
        }
        let (_, facing, _) = root.to_scale_rotation_translation();
        let position = root.transform_point3(player.joint_position(self.joints[0]));
        let rotation = facing * anchor_rotation(player, self.anchor);
        if !std::mem::replace(&mut self.started, true) {
            self.chain.reset(position, rotation);
        }
        self.chain.update(position, rotation, dt_sec, colliders);

        let to_model = facing.inverse();
        for (bone, nodes) in self
            .joints
            .windows(2)
            .zip(self.chain.positions().windows(2))
        {
            let animated = player.joint_position(bone[1]) - player.joint_position(bone[0]);
            let simulated = to_model * (nodes[1] - nodes[0]);
            player.turn_joint(bone[0], arc(animated, simulated))?;
        }
        Ok(())
    }
}

/// Rotation of a joint in model space.
fn anchor_rotation(player: &RiggedSkeletonPlayer, anchor: Option<usize>) -> Quat {
    anchor.map_or(Quat::IDENTITY, |joint| {
        let (_, rotation, _) = player.joint_matrices()[joint].to_scale_rotation_translation();
        rotation
    })
}

#[cfg(test)]
mod tests {
    use pp_base::Vec3;

    use super::*;
    use crate::rig::{JointPose, RigJoint};

    const DT: f32 = 1.0 / 60.0;

    /// A head with a braid of three joints hanging behind it.
    fn braid() -> Arc<Rig> {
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
            joint(None, Vec3::Y * 1.6),
            joint(Some(0), Vec3::new(0.0, 0.0, 0.1)),
            joint(Some(1), Vec3::NEG_Y * 0.2),
            joint(Some(2), Vec3::NEG_Y * 0.2),
        ];
        Arc::new(Rig::new(joints, Vec::new()).expect("rig"))
    }

    #[test]
    fn joints_trail_a_moving_character_and_settle_again() {
        let rig = braid();
        for scale in [1.0, 2.0] {
            let mut spring =
                RigSpring::new(&rig, 1, 3, scale, SpringBoneConfig::default()).expect("braid");
            let mut player = RiggedSkeletonPlayer::new(Arc::clone(&rig));
            let rest = player.joint_position(3);
            // The character turns around and runs, so the braid has to trail in its own space.
            let mut place = Vec3::ZERO;
            let mut trail = 0.0_f32;
            for frame in 0..400 {
                if frame < 60 {
                    place.x += 5.0 * DT;
                }
                let root = Mat4::from_scale_rotation_translation(
                    Vec3::splat(scale),
                    Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    place,
                );
                player.advance(DT);
                spring.apply(&mut player, root, DT, &[]).expect("apply");
                let tip = player.joint_position(3);
                if frame == 30 {
                    // World +x is model +z after the quarter turn.
                    trail = tip.z - rest.z;
                }
                let bone = tip - player.joint_position(2);
                assert!(
                    (bone.length() - 0.2).abs() < 1e-4,
                    "bones keep their length"
                );
            }
            assert!(trail < -0.05, "scale {scale}: the tip trails by {trail}");
            let off = (player.joint_position(3) - rest).length();
            assert!(off < 0.02, "scale {scale}: settles {off} away");
        }
    }

    #[test]
    fn broken_chains_and_places_are_harmless() {
        let rig = braid();
        let config = SpringBoneConfig::default();
        for (first, last) in [(3, 1), (1, 1), (1, 9), (9, 9)] {
            let spring = RigSpring::new(&rig, first, last, 1.0, config);
            assert!(spring.is_err(), "{first} to {last}");
        }
        assert!(RigSpring::new(&rig, 1, 3, f32::NAN, config).is_err());
        let mut spring = RigSpring::new(&rig, 0, 3, 1.0, config).expect("from the root");
        let mut player = RiggedSkeletonPlayer::new(rig);
        let before = player.joint_matrices().to_vec();
        let nowhere = Mat4::from_translation(Vec3::NAN);
        spring.apply(&mut player, nowhere, DT, &[]).expect("skip");
        assert_eq!(player.joint_matrices(), before);
        let empty = Arc::new(Rig::new(Vec::new(), Vec::new()).expect("rig"));
        let mut other = RiggedSkeletonPlayer::new(empty);
        assert!(spring.apply(&mut other, Mat4::IDENTITY, DT, &[]).is_err());
    }
}
