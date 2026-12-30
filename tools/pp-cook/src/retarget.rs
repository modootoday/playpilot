//! Checked joint bindings and name-based retargeting for compatible rigs.
use pp_assets::{AnimationClipChunk, SkeletonAssetChunk, validate_animation, validate_skeleton};
use pp_base::{EngineError, EngineResult};

fn invalid(message: &str) -> EngineError {
    EngineError::InvalidArgument(message.into())
}

/// Checks the clip against its actual joint table before pose evaluation.
pub fn validate_clip_binding(
    rig: &SkeletonAssetChunk,
    clip: &AnimationClipChunk,
) -> EngineResult<()> {
    validate_skeleton(rig)?;
    validate_animation(clip)?;
    let mut seen = [false; pp_assets::MAX_SKELETON_JOINTS];
    for ch in &clip.channels {
        let i = usize::from(ch.joint_index);
        if i >= rig.joints.len() || seen[i] {
            return Err(invalid("missing or duplicate animation joint"));
        }
        seen[i] = true;
        let tracks = [&ch.translation_times, &ch.rotation_times, &ch.scale_times];
        if tracks.iter().all(|times| times.is_empty()) {
            return Err(invalid("empty joint animation"));
        }
        for times in tracks {
            if times.windows(2).any(|w| w[0] >= w[1])
                || times.last().is_some_and(|&t| t > clip.duration_sec)
            {
                return Err(invalid("invalid keyframe order or duration"));
            }
        }
        for q in &ch.rotations {
            let norm = q.iter().map(|v| v * v).sum::<f32>();
            if (norm - 1.0).abs() > 0.002 {
                return Err(invalid("invalid keyframe quaternion"));
            }
        }
    }
    Ok(())
}

fn names(rig: &SkeletonAssetChunk) -> EngineResult<std::collections::BTreeMap<&str, u16>> {
    let mut indices = std::collections::BTreeMap::new();
    for (i, joint) in rig.joints.iter().enumerate() {
        let name = joint.name.as_str();
        if name.trim().is_empty() || indices.insert(name, i as u16).is_some() {
            return Err(invalid("retargeting requires unique nonempty joint names"));
        }
    }
    Ok(indices)
}

/// Rebinds a clip to a reordered rig with matching named local coordinate frames.
/// Additional target joints are allowed. Different bind poses require a separate
/// pose conversion and are rejected rather than reinterpreting absolute TRS keys.
pub fn retarget_clip(
    source: &SkeletonAssetChunk,
    target: &SkeletonAssetChunk,
    mut clip: AnimationClipChunk,
) -> EngineResult<AnimationClipChunk> {
    validate_clip_binding(source, &clip)?;
    validate_skeleton(target)?;
    let from = names(source)?;
    let to = names(target)?;
    let mut mapping = [0u16; pp_assets::MAX_SKELETON_JOINTS];
    for (name, i) in from {
        let &j = to.get(name).ok_or_else(|| {
            EngineError::InvalidArgument(format!("missing target joint '{name}'"))
        })?;
        mapping[usize::from(i)] = j;
    }
    for (i, src) in source.joints.iter().enumerate() {
        let dst = &target.joints[usize::from(mapping[i])];
        let same_rotation = src.local_rotation == dst.local_rotation
            || src.local_rotation == dst.local_rotation.map(|v| -v);
        if src.parent.map(|p| mapping[usize::from(p)]) != dst.parent
            || !same_rotation
            || src.local_scale != dst.local_scale
            || src.local_translation != dst.local_translation
        {
            return Err(EngineError::InvalidArgument(format!(
                "incompatible parent or bind pose for '{}'",
                src.name
            )));
        }
    }
    for ch in &mut clip.channels {
        ch.joint_index = mapping[usize::from(ch.joint_index)];
    }
    clip.channels.sort_unstable_by_key(|ch| ch.joint_index);
    Ok(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_assets::{JointAnimChannel, SkeletonJoint};

    fn rig() -> SkeletonAssetChunk {
        SkeletonAssetChunk {
            name: "fixture".into(),
            joints: vec![
                SkeletonJoint {
                    name: "root".into(),
                    ..Default::default()
                },
                SkeletonJoint {
                    name: "hand".into(),
                    parent: Some(0),
                    ..Default::default()
                },
            ],
        }
    }

    fn clip() -> AnimationClipChunk {
        AnimationClipChunk {
            name: "reach".into(),
            duration_sec: 1.0,
            channels: vec![JointAnimChannel {
                joint_index: 1,
                interpolation: pp_assets::JointTrackInterpolation::default(),
                translation_times: vec![0.0, 1.0],
                translations: vec![[0.0; 3], [1.0; 3]],
                rotation_times: vec![],
                rotations: vec![],
                scale_times: vec![],
                scales: vec![],
            }],
        }
    }

    #[test]
    fn remaps_by_name_instead_of_position() -> EngineResult<()> {
        let mut target = rig();
        target.joints.swap(0, 1);
        target.joints[0].parent = Some(1);
        let mut stepped = clip();
        stepped.channels[0].interpolation.translation = pp_assets::TrackInterpolation::Step;
        let output = retarget_clip(&rig(), &target, stepped)?;
        assert_eq!(
            output.channels[0].interpolation.translation,
            pp_assets::TrackInterpolation::Step
        );
        assert_eq!(output.channels[0].joint_index, 0);
        assert_eq!(
            output.channels[0].translations,
            clip().channels[0].translations
        );
        Ok(())
    }

    #[test]
    fn rejects_missing_ambiguous_or_incompatible_targets() {
        let mut target = rig();
        target.joints[1].name = "root".into();
        assert!(retarget_clip(&rig(), &target, clip()).is_err());
        target.joints[1].name = "elbow".into();
        assert!(retarget_clip(&rig(), &target, clip()).is_err());
        target = rig();
        target.joints[1].parent = None;
        assert!(retarget_clip(&rig(), &target, clip()).is_err());
        target = rig();
        target.joints[1].local_rotation = [1.0, 0.0, 0.0, 0.0];
        assert!(retarget_clip(&rig(), &target, clip()).is_err());
    }

    #[test]
    fn rejects_bad_indices_duplicate_channels_and_invalid_keys() {
        let mut bad = clip();
        bad.channels[0].joint_index = 2;
        assert!(validate_clip_binding(&rig(), &bad).is_err());
        bad = clip();
        bad.channels.push(bad.channels[0].clone());
        assert!(validate_clip_binding(&rig(), &bad).is_err());
        bad = clip();
        bad.duration_sec = 0.1;
        assert!(validate_clip_binding(&rig(), &bad).is_err());
        bad = clip();
        bad.channels[0].rotation_times.push(0.0);
        bad.channels[0].rotations.push([0.0; 4]);
        assert!(validate_clip_binding(&rig(), &bad).is_err());
    }
}
