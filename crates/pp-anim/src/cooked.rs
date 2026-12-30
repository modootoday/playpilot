//! Conversion of cooked skeletons and clips into rigs.

use pp_assets::{AnimationClipChunk, SkeletonAssetChunk};
use pp_base::{EngineResult, Mat4, Quat, Vec3};

use crate::rig::{JointPose, Rig, RigChannel, RigClip, RigJoint};

/// Pairs key times with their converted values.
fn keys<const N: usize, T>(
    times: &[f32],
    values: &[[f32; N]],
    convert: fn([f32; N]) -> T,
) -> Vec<(f32, T)> {
    let values = values.iter().map(|value| convert(*value));
    times.iter().copied().zip(values).collect()
}

impl Rig {
    /// Prepares a cooked skeleton and the clips that move it for playback.
    pub fn from_cooked<'a>(
        skeleton: &SkeletonAssetChunk,
        clips: impl IntoIterator<Item = &'a AnimationClipChunk>,
    ) -> EngineResult<Self> {
        let joints = skeleton.joints.iter().map(|joint| RigJoint {
            name: joint.name.clone(),
            parent: joint.parent,
            rest: JointPose {
                translation: Vec3::from_array(joint.local_translation),
                rotation: Quat::from_array(joint.local_rotation),
                scale: Vec3::from_array(joint.local_scale),
            },
            inverse_bind: Mat4::from_cols_array(&joint.inverse_bind_matrix),
        });
        let clips = clips.into_iter().map(|clip| {
            let channels = clip.channels.iter().map(|channel| RigChannel {
                joint: channel.joint_index,
                translations: keys(
                    &channel.translation_times,
                    &channel.translations,
                    Vec3::from_array,
                ),
                rotations: keys(
                    &channel.rotation_times,
                    &channel.rotations,
                    Quat::from_array,
                ),
                scales: keys(&channel.scale_times, &channel.scales, Vec3::from_array),
            });
            RigClip {
                name: clip.name.clone(),
                duration_sec: clip.duration_sec,
                channels: channels.collect(),
            }
        });
        Self::new(joints.collect(), clips.collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pp_assets::{JointAnimChannel, SkeletonJoint};

    use super::*;
    use crate::{RigPlayback, RiggedSkeletonPlayer};

    fn joint(name: &str, parent: Option<u16>, height: f32) -> SkeletonJoint {
        SkeletonJoint {
            name: name.into(),
            parent,
            local_translation: [0.0, height, 0.0],
            local_rotation: [0.0, 0.0, 0.0, 1.0],
            local_scale: [1.0; 3],
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
        }
    }

    fn lift(joint_index: u16) -> AnimationClipChunk {
        AnimationClipChunk {
            name: "lift".into(),
            duration_sec: 2.0,
            channels: vec![JointAnimChannel {
                joint_index,
                translation_times: vec![0.0, 2.0],
                translations: vec![[0.0, 1.0, 0.0], [0.0, 3.0, 0.0]],
                rotation_times: Vec::new(),
                rotations: Vec::new(),
                scale_times: Vec::new(),
                scales: Vec::new(),
            }],
        }
    }

    #[test]
    fn a_cooked_clip_moves_the_joints_of_its_skeleton() {
        let skeleton = SkeletonAssetChunk {
            name: "arm".into(),
            joints: vec![joint("root", None, 1.0), joint("tip", Some(0), 1.0)],
        };
        let rig = Rig::from_cooked(&skeleton, [&lift(1)]).expect("valid rig");
        let mut player = RiggedSkeletonPlayer::new(Arc::new(rig));
        player.play(0, RigPlayback::default()).expect("known clip");
        player.advance(1.0);
        let tip = player.skin_matrices()[1].transform_point3(Vec3::ZERO);
        // The root adds one and the clip is halfway between one and three.
        assert!((tip - Vec3::new(0.0, 3.0, 0.0)).length() < 1e-4, "{tip}");
        assert!(Rig::from_cooked(&skeleton, [&lift(2)]).is_err());
    }
}
