//! Clip playback for skeletons of any shape, such as rigs cooked from glTF files.

use std::sync::Arc;

use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3};

use crate::blend::{DecayingOffset, rotation_between};

/// Most clips blended at once; starting another crossfade drops the oldest.
const MAX_LAYERS: usize = 8;

/// Parent-relative placement of one joint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JointPose {
    /// Offset from the parent joint.
    pub translation: Vec3,
    /// Rotation relative to the parent joint.
    pub rotation: Quat,
    /// Scale relative to the parent joint.
    pub scale: Vec3,
}

impl JointPose {
    /// Placement that coincides with the parent joint.
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    /// Returns the placement as a matrix.
    pub fn to_mat4(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }

    fn is_finite(&self) -> bool {
        self.translation.is_finite() && self.rotation.is_finite() && self.scale.is_finite()
    }

    fn lerp(self, other: Self, weight: f32) -> Self {
        Self {
            translation: self.translation.lerp(other.translation, weight),
            rotation: self.rotation.slerp(other.rotation, weight),
            scale: self.scale.lerp(other.scale, weight),
        }
    }

    /// Translation, scaled-axis rotation, and scale that lead from `self` to `other`.
    fn offset_to(self, other: Self) -> [Vec3; 3] {
        [
            other.translation - self.translation,
            rotation_between(self.rotation, other.rotation),
            other.scale - self.scale,
        ]
    }

    fn with_offset(self, [translation, rotation, scale]: [Vec3; 3]) -> Self {
        Self {
            translation: self.translation + translation,
            rotation: (Quat::from_scaled_axis(rotation) * self.rotation).normalize(),
            scale: self.scale + scale,
        }
    }
}

/// One joint of a [`Rig`].
#[derive(Debug, Clone, PartialEq)]
pub struct RigJoint {
    /// Name for lookups; may be empty.
    pub name: String,
    /// Index of the parent joint, `None` for a root. Parents may come after their children.
    pub parent: Option<u16>,
    /// Placement while no clip moves the joint.
    pub rest: JointPose,
    /// Takes mesh space to the space of the joint in the bind pose.
    pub inverse_bind: Mat4,
}

/// Keyframes of one joint as pairs of seconds and value, in ascending order.
///
/// A property without keys keeps the rest pose.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RigChannel {
    /// Index of the animated joint.
    pub joint: u16,
    /// Independent translation, rotation, and scale interpolation.
    pub interpolation: pp_assets::JointTrackInterpolation,
    /// Translation keys.
    pub translations: Vec<(f32, Vec3)>,
    /// Rotation keys.
    pub rotations: Vec<(f32, Quat)>,
    /// Scale keys.
    pub scales: Vec<(f32, Vec3)>,
}

/// Animation clip of a [`Rig`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RigClip {
    /// Name for lookups; may be empty.
    pub name: String,
    /// Length in seconds.
    pub duration_sec: f32,
    /// Animated joints.
    pub channels: Vec<RigChannel>,
}

/// Validated skeleton and its clips, shared by every character that uses them.
#[derive(Debug, Clone, PartialEq)]
pub struct Rig {
    joints: Vec<RigJoint>,
    clips: Vec<RigClip>,
    /// Joint indices with every parent before its children.
    order: Vec<u16>,
}

impl Rig {
    /// Checks and stores a skeleton with its clips.
    ///
    /// Fails on parents or channels outside the skeleton, parent cycles, non-finite values,
    /// and keys out of order. Rotations are normalized.
    pub fn new(mut joints: Vec<RigJoint>, mut clips: Vec<RigClip>) -> EngineResult<Self> {
        for (index, joint) in joints.iter_mut().enumerate() {
            if !joint.rest.is_finite() || !joint.inverse_bind.is_finite() {
                return Err(invalid(format!("joint {index} has a non-finite transform")));
            }
            joint.rest.rotation = unit(joint.rest.rotation);
        }
        let order = parent_first(&joints)?;
        for clip in &mut clips {
            let name = &clip.name;
            if !clip.duration_sec.is_finite() || clip.duration_sec < 0.0 {
                return Err(invalid(format!("clip '{name}' has an invalid duration")));
            }
            for channel in &mut clip.channels {
                let joint = channel.joint;
                if usize::from(joint) >= joints.len() {
                    return Err(invalid(format!(
                        "clip '{name}' animates missing joint {joint}"
                    )));
                }
                let valid = keys_are_valid(&channel.translations, Vec3::is_finite)
                    && keys_are_valid(&channel.rotations, Quat::is_finite)
                    && keys_are_valid(&channel.scales, Vec3::is_finite);
                let step_valid = [
                    (
                        channel.interpolation.translation,
                        step_times_valid(&channel.translations),
                    ),
                    (
                        channel.interpolation.rotation,
                        step_times_valid(&channel.rotations),
                    ),
                    (
                        channel.interpolation.scale,
                        step_times_valid(&channel.scales),
                    ),
                ]
                .into_iter()
                .all(|(mode, valid)| mode != pp_assets::TrackInterpolation::Step || valid);
                if !valid || !step_valid {
                    return Err(invalid(format!(
                        "clip '{name}' has bad keys for joint {joint}"
                    )));
                }
                for (_, rotation) in &mut channel.rotations {
                    *rotation = unit(*rotation);
                }
            }
        }
        Ok(Self {
            joints,
            clips,
            order,
        })
    }

    /// Joints in the order of the skin matrices.
    pub fn joints(&self) -> &[RigJoint] {
        &self.joints
    }

    /// Clips in the order given to [`Rig::new`].
    pub fn clips(&self) -> &[RigClip] {
        &self.clips
    }

    /// Finds a joint by its exact name.
    pub fn joint_index(&self, name: &str) -> Option<usize> {
        self.joints.iter().position(|joint| joint.name == name)
    }

    /// Finds a clip by name, ignoring ASCII case.
    pub fn clip_index(&self, name: &str) -> Option<usize> {
        let mut clips = self.clips.iter();
        clips.position(|clip| clip.name.eq_ignore_ascii_case(name))
    }
}

/// Per-joint weights for one explicit clip override, bound to a shared rig.
///
/// Joint order matches [Rig::joints]. A mask belongs to the exact shared
/// rig instance, not merely a skeleton of the same length.
#[derive(Debug, Clone)]
pub struct RigJointMask {
    rig: Arc<Rig>,
    weights: Vec<f32>,
}

impl RigJointMask {
    /// Checks one finite weight in [0, 1] per joint.
    pub fn new(rig: Arc<Rig>, weights: Vec<f32>) -> EngineResult<Self> {
        if weights.len() != rig.joints.len()
            || weights
                .iter()
                .any(|w| !w.is_finite() || !(0.0..=1.0).contains(w))
        {
            return Err(invalid(
                "mask needs one finite [0, 1] weight per rig joint".into(),
            ));
        }
        Ok(Self { rig, weights })
    }

    /// Weights in joint order; descendants do not inherit selection automatically.
    pub fn weights(&self) -> &[f32] {
        &self.weights
    }
}

/// A negative or non-finite time step counts as zero.
fn valid_step(dt_sec: f32) -> f32 {
    if dt_sec.is_finite() {
        dt_sec.max(0.0)
    } else {
        0.0
    }
}

fn no_joint(joint: usize) -> impl Fn() -> EngineError {
    move || invalid(format!("the rig has no joint {joint}"))
}

fn invalid(message: String) -> EngineError {
    EngineError::InvalidArgument(message)
}

/// Normalizes a rotation, treating a degenerate one as no rotation.
fn unit(rotation: Quat) -> Quat {
    if rotation.length_squared() > 1e-12 {
        rotation.normalize()
    } else {
        Quat::IDENTITY
    }
}

fn step_times_valid<T>(keys: &[(f32, T)]) -> bool {
    !keys.is_empty() && keys.windows(2).all(|keys| keys[0].0 < keys[1].0)
}
fn keys_are_valid<T: Copy>(keys: &[(f32, T)], is_finite: impl Fn(T) -> bool) -> bool {
    keys.iter()
        .all(|(time, value)| time.is_finite() && is_finite(*value))
        && keys.is_sorted_by(|a, b| a.0 <= b.0)
}

/// Orders joints from the roots outward, without recursion so that deep rigs are safe.
fn parent_first(joints: &[RigJoint]) -> EngineResult<Vec<u16>> {
    let count = u16::try_from(joints.len())
        .map_err(|_| invalid(format!("{} joints exceed the limit", joints.len())))?;
    let mut children = vec![Vec::new(); joints.len()];
    let mut order = Vec::with_capacity(joints.len());
    for (index, joint) in (0..count).zip(joints) {
        match joint.parent {
            None => order.push(index),
            Some(parent) => children
                .get_mut(usize::from(parent))
                .ok_or_else(|| invalid(format!("joint {index} has missing parent {parent}")))?
                .push(index),
        }
    }
    let mut next = 0;
    while next < order.len() {
        order.append(&mut children[usize::from(order[next])]);
        next += 1;
    }
    if order.len() < joints.len() {
        return Err(invalid("joint parents form a cycle".into()));
    }
    Ok(order)
}

/// Interpolates between the keys around `time` and holds the outer ones.
fn sample<T: Copy>(
    keys: &[(f32, T)],
    time: f32,
    mode: pp_assets::TrackInterpolation,
    mix: impl Fn(T, T, f32) -> T,
) -> Option<T> {
    if mode == pp_assets::TrackInterpolation::Step {
        let index = keys
            .partition_point(|(key, _)| *key <= time)
            .saturating_sub(1);
        return keys.get(index).map(|key| key.1);
    }
    let after = keys.partition_point(|(key, _)| *key < time);
    let next = keys.get(after).or(keys.last())?;
    let previous = &keys[after.saturating_sub(1)];
    let span = next.0 - previous.0;
    Some(if span > 1e-8 {
        mix(previous.1, next.1, ((time - previous.0) / span).min(1.0))
    } else {
        next.1
    })
}

/// How a newly played clip takes over from the current motion.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum RigTransition {
    /// Shows the new clip at once.
    #[default]
    Cut,
    /// Blends from the old motion, which keeps playing, over the given time.
    Crossfade {
        /// Length of the blend in seconds.
        duration_sec: f32,
    },
    /// Plays only the new clip and lets the difference to the old motion fade with its momentum.
    Inertialize {
        /// Time after which about half of the difference is left.
        half_life_sec: f32,
    },
}

/// How [`RiggedSkeletonPlayer::play`] runs a clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RigPlayback {
    /// Whether the clip starts over at its end instead of holding the last pose.
    pub looping: bool,
    /// Playback rate; negative values play backward.
    pub speed: f32,
    /// Clip time to start from, in seconds.
    pub start_sec: f32,
    /// Change from the current motion.
    pub transition: RigTransition,
}

impl Default for RigPlayback {
    /// Loops at normal speed from the start, with a hard cut.
    fn default() -> Self {
        Self {
            looping: true,
            speed: 1.0,
            start_sec: 0.0,
            transition: RigTransition::Cut,
        }
    }
}

/// Moment of a clip and its share in a blend, for [`RiggedSkeletonPlayer::show`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RigSample {
    /// Index into [`Rig::clips`].
    pub clip: usize,
    /// Clip time in seconds.
    pub time_sec: f32,
    /// Share relative to the other samples.
    pub weight: f32,
}

/// One playing clip.
#[derive(Debug, Clone)]
struct Layer {
    clip: usize,
    time: f32,
    looping: bool,
    speed: f32,
    fade_elapsed: f32,
    fade_duration: f32,
}

impl Layer {
    fn advance(&mut self, duration: f32, dt: f32) {
        let time = self.time + self.speed * dt;
        self.time = if !self.looping {
            time.clamp(0.0, duration)
        } else if duration > 1e-6 {
            time.rem_euclid(duration)
        } else {
            0.0
        };
        self.fade_elapsed += dt;
    }

    /// Share of this clip over the ones below it.
    fn weight(&self) -> f32 {
        if self.fade_elapsed >= self.fade_duration {
            return 1.0;
        }
        let t = self.fade_elapsed / self.fade_duration;
        t * t * (3.0 - 2.0 * t)
    }
}

/// What the next [`RiggedSkeletonPlayer::advance`] does about a clip change.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    None,
    Cut,
    Inertialize,
}

/// Scratch for an opt-in override. Staged data is never published on error.
#[derive(Debug, Clone)]
struct OverrideScratch {
    staged: Vec<JointPose>,
    applied: Vec<JointPose>,
    seen: Vec<[bool; 3]>,
    joints: Vec<Mat4>,
    skins: Vec<Mat4>,
}

impl OverrideScratch {
    fn new(count: usize) -> Self {
        Self {
            staged: vec![JointPose::IDENTITY; count],
            applied: vec![JointPose::IDENTITY; count],
            seen: vec![[false; 3]; count],
            joints: vec![Mat4::IDENTITY; count],
            skins: vec![Mat4::IDENTITY; count],
        }
    }

    fn stage_base(&mut self, base: &[JointPose]) {
        self.staged.copy_from_slice(base);
        self.seen.fill([false; 3]);
    }

    fn compose(&mut self, rig: &Rig) -> EngineResult<()> {
        for &index in &rig.order {
            let index = usize::from(index);
            let joint = &rig.joints[index];
            let pose = self.staged[index];
            if !valid_override_pose(pose) {
                return Err(invalid(format!("override produced invalid joint {index}")));
            }
            let local = pose.to_mat4();
            let model = match joint.parent {
                Some(parent) => self.joints[usize::from(parent)] * local,
                None => local,
            };
            let skin = model * joint.inverse_bind;
            if !model.is_finite() || !skin.is_finite() {
                return Err(invalid(format!(
                    "override matrices overflow at joint {index}"
                )));
            }
            self.joints[index] = model;
            self.skins[index] = skin;
        }
        Ok(())
    }
}

fn valid_override_rotation(rotation: Quat) -> bool {
    rotation.is_finite() && (rotation.length_squared() - 1.0).abs() <= 1.0e-4
}

fn valid_override_pose(pose: JointPose) -> bool {
    pose.is_finite() && valid_override_rotation(pose.rotation)
}

/// Plays the clips of a [`Rig`] and keeps its joint and skin matrices.
///
/// Results depend only on the calls made, and advancing allocates nothing.
#[derive(Debug, Clone)]
pub struct RiggedSkeletonPlayer {
    rig: Arc<Rig>,
    /// Oldest clip first; empty shows the rest pose.
    layers: Vec<Layer>,
    change: Change,
    half_life_sec: f32,
    pose: Vec<JointPose>,
    /// Pose of the clips before inertialization.
    goal: Vec<JointPose>,
    /// Pose of a single clip while it is blended in.
    sampled: Vec<JointPose>,
    /// Change of `pose` per second, as in [`JointPose::offset_to`].
    velocity: Vec<[Vec3; 3]>,
    offsets: Vec<[DecayingOffset; 3]>,
    joint_matrices: Vec<Mat4>,
    skin_matrices: Vec<Mat4>,
    /// Marks the joints below one that is adjusted.
    below: Vec<bool>,
    override_scratch: Option<OverrideScratch>,
    override_active: bool,
}

impl RiggedSkeletonPlayer {
    /// Creates a player showing the rest pose.
    pub fn new(rig: Arc<Rig>) -> Self {
        let rest: Vec<JointPose> = rig.joints.iter().map(|joint| joint.rest).collect();
        let count = rest.len();
        let mut player = Self {
            rig,
            layers: Vec::new(),
            change: Change::None,
            half_life_sec: 0.1,
            goal: rest.clone(),
            sampled: Vec::with_capacity(count),
            pose: rest,
            velocity: vec![[Vec3::ZERO; 3]; count],
            offsets: vec![[DecayingOffset::default(); 3]; count],
            joint_matrices: vec![Mat4::IDENTITY; count],
            skin_matrices: vec![Mat4::IDENTITY; count],
            below: vec![false; count],
            override_scratch: None,
            override_active: false,
        };
        player.compose();
        player
    }

    /// Starts a clip by its index in [`Rig::clips`], restarting it if it already plays.
    ///
    /// The matrices change with the next [`advance`](Self::advance), which may use a step of zero.
    pub fn play(&mut self, clip: usize, playback: RigPlayback) -> EngineResult<()> {
        let count = self.rig.clips.len();
        if clip >= count {
            return Err(invalid(format!("clip {clip} is not one of {count}")));
        }
        if !playback.speed.is_finite() || !playback.start_sec.is_finite() {
            return Err(invalid("clip speed and start must be finite".into()));
        }
        let mut fade_duration = 0.0;
        match playback.transition {
            RigTransition::Cut => {
                self.layers.clear();
                self.change = Change::Cut;
            }
            RigTransition::Crossfade { duration_sec } => {
                if !duration_sec.is_finite() || duration_sec < 0.0 {
                    return Err(invalid("crossfade needs a finite duration".into()));
                }
                if self.layers.len() == MAX_LAYERS {
                    self.layers.remove(0);
                }
                fade_duration = duration_sec;
            }
            RigTransition::Inertialize { half_life_sec } => {
                if !half_life_sec.is_finite() {
                    return Err(invalid("inertialization needs a finite half-life".into()));
                }
                self.half_life_sec = half_life_sec.max(1e-3);
                self.layers.clear();
                self.change = Change::Inertialize;
            }
        }
        self.layers.push(Layer {
            clip,
            time: playback.start_sec,
            looping: playback.looping,
            speed: playback.speed,
            fade_elapsed: 0.0,
            fade_duration,
        });
        Ok(())
    }

    /// Moves every playing clip by `dt_sec` and updates the pose and matrices.
    ///
    /// A negative or non-finite step counts as zero.
    pub fn advance(&mut self, dt_sec: f32) {
        let dt = valid_step(dt_sec);
        for layer in &mut self.layers {
            layer.advance(self.rig.clips[layer.clip].duration_sec, dt);
        }
        if let Some(opaque) = self.layers.iter().rposition(|layer| layer.weight() >= 1.0) {
            self.layers.drain(..opaque);
        }
        self.sample_layers();
        self.apply_offsets(dt);
        self.compose();
    }

    /// Shows a blend of clips whose times and weights are decided elsewhere, and stops those
    /// started with [`play`](Self::play).
    ///
    /// `dt_sec` is the time since the last pose. Samples without a positive weight are left
    /// out, and without any the rest pose is shown.
    pub fn show(&mut self, samples: &[RigSample], dt_sec: f32) -> EngineResult<()> {
        let count = self.rig.clips.len();
        for sample in samples {
            if sample.clip >= count || !sample.time_sec.is_finite() || !sample.weight.is_finite() {
                return Err(invalid(format!("{sample:?} is invalid for {count} clips")));
            }
        }
        self.layers.clear();
        self.start_goal();
        let mut total = 0.0;
        for sample in samples.iter().filter(|sample| sample.weight > 0.0) {
            total += sample.weight;
            self.blend_clip(sample.clip, sample.time_sec, sample.weight / total);
        }
        self.apply_offsets(valid_step(dt_sec));
        self.compose();
        Ok(())
    }

    /// Applies one explicit masked clip override after base evaluation and before
    /// model-space IK, foot locking, or secondary motion.
    ///
    /// The clip time is sampled with the existing hold/STEP/LINEAR rules. The
    /// independent alpha and joint weights are multiplied, not renormalized
    /// against the base. Missing properties preserve the base; if channels
    /// overlap, the last channel containing that property wins. Each property
    /// is blended once, from the current base pose, never from a prior override.
    ///
    /// Changes only effective locals and display matrices. Base pose, temporal
    /// history, and clip clocks remain untouched. Call again after each base
    /// advance/show. A zero/no-contribution call clears a previous override;
    /// applying after matrix-only constraints intentionally recomposes them away.
    /// Invalid requests or nonfinite staged output leave published state intact.
    pub fn override_masked(
        &mut self,
        clip: usize,
        time_sec: f32,
        mask: &RigJointMask,
        alpha: f32,
    ) -> EngineResult<()> {
        if !Arc::ptr_eq(&self.rig, &mask.rig) {
            return Err(invalid("joint mask belongs to another rig".into()));
        }
        let clip = self
            .rig
            .clips
            .get(clip)
            .ok_or_else(|| invalid("override clip is outside rig".into()))?;
        if !time_sec.is_finite() || !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err(invalid(
                "override needs finite time and alpha in [0, 1]".into(),
            ));
        }
        if !self.pose.iter().copied().all(valid_override_pose) {
            return Err(invalid("override base pose is invalid".into()));
        }
        if alpha == 0.0 || mask.weights.iter().all(|&w| w == 0.0) {
            return self.clear_masked_override();
        }

        let scratch = self
            .override_scratch
            .get_or_insert_with(|| OverrideScratch::new(self.pose.len()));
        scratch.stage_base(&self.pose);
        let mut contributed = false;
        // Reverse scan resolves last nonempty properties before sampling them.
        for channel in clip.channels.iter().rev() {
            let i = usize::from(channel.joint);
            let weight = alpha * mask.weights[i];
            if weight == 0.0 {
                continue;
            }
            let pose = &mut scratch.staged[i];
            let seen = &mut scratch.seen[i];
            if !seen[0]
                && let Some(value) = sample(
                    &channel.translations,
                    time_sec,
                    channel.interpolation.translation,
                    Vec3::lerp,
                )
            {
                if !value.is_finite() {
                    return Err(invalid("override translation sample is nonfinite".into()));
                }
                pose.translation = if weight == 1.0 {
                    value
                } else {
                    pose.translation.lerp(value, weight)
                };
                seen[0] = true;
                contributed = true;
            }
            if !seen[1]
                && let Some(value) = sample(
                    &channel.rotations,
                    time_sec,
                    channel.interpolation.rotation,
                    |a, b, share| {
                        if valid_override_rotation(a)
                            && valid_override_rotation(b)
                            && share.is_finite()
                        {
                            a.slerp(b, share)
                        } else {
                            Quat::from_xyzw(f32::NAN, 0.0, 0.0, 0.0)
                        }
                    },
                )
            {
                if !valid_override_rotation(value) {
                    return Err(invalid("override rotation sample is invalid".into()));
                }
                pose.rotation = if weight == 1.0 {
                    value
                } else {
                    pose.rotation.slerp(value, weight).normalize()
                };
                seen[1] = true;
                contributed = true;
            }
            if !seen[2]
                && let Some(value) = sample(
                    &channel.scales,
                    time_sec,
                    channel.interpolation.scale,
                    Vec3::lerp,
                )
            {
                if !value.is_finite() {
                    return Err(invalid("override scale sample is nonfinite".into()));
                }
                pose.scale = if weight == 1.0 {
                    value
                } else {
                    pose.scale.lerp(value, weight)
                };
                seen[2] = true;
                contributed = true;
            }
        }
        if !contributed && !self.override_active {
            return self.clear_masked_override();
        }
        scratch.compose(&self.rig)?;
        std::mem::swap(&mut self.joint_matrices, &mut scratch.joints);
        std::mem::swap(&mut self.skin_matrices, &mut scratch.skins);
        std::mem::swap(&mut scratch.applied, &mut scratch.staged);
        self.override_active = contributed;
        Ok(())
    }

    /// Removes a previously applied override, restoring the current base matrices.
    /// Before any override, this is a no-op (including existing matrix-only edits).
    pub fn clear_masked_override(&mut self) -> EngineResult<()> {
        if !self.override_active {
            if !self.pose.iter().copied().all(valid_override_pose)
                || !self.joint_matrices.iter().all(Mat4::is_finite)
                || !self.skin_matrices.iter().all(Mat4::is_finite)
            {
                return Err(invalid("override base matrices are invalid".into()));
            }
            return Ok(());
        }
        let scratch = self
            .override_scratch
            .get_or_insert_with(|| OverrideScratch::new(self.pose.len()));
        scratch.stage_base(&self.pose);
        scratch.compose(&self.rig)?;
        std::mem::swap(&mut self.joint_matrices, &mut scratch.joints);
        std::mem::swap(&mut self.skin_matrices, &mut scratch.skins);
        self.override_active = false;
        Ok(())
    }

    /// Parent-local pose after the optional override, before matrix-only constraints.
    /// Unlike this accessor, [Self::pose] always exposes the temporal base pose.
    pub fn effective_pose(&self) -> &[JointPose] {
        if self.override_active
            && let Some(scratch) = &self.override_scratch
        {
            &scratch.applied
        } else {
            &self.pose
        }
    }

    /// Turns a joint and everything below it around its origin, by a rotation in model space.
    ///
    /// This changes the matrices on top of the clips, not [`pose`](Self::pose), and lasts until
    /// the pose is next updated.
    pub fn turn_joint(&mut self, joint: usize, rotation: Quat) -> EngineResult<()> {
        let matrix = self.joint_matrices.get(joint).ok_or_else(no_joint(joint))?;
        let origin = matrix.w_axis.truncate();
        let turn = Mat4::from_translation(origin)
            * Mat4::from_quat(unit(rotation))
            * Mat4::from_translation(-origin);
        self.move_below(joint, turn)
    }

    /// Moves a joint and everything below it by `offset` in model space, such as the pelvis of
    /// a character on a slope. Lasts as long as [`turn_joint`](Self::turn_joint).
    pub fn shift_joint(&mut self, joint: usize, offset: Vec3) -> EngineResult<()> {
        self.move_below(joint, Mat4::from_translation(offset))
    }

    fn move_below(&mut self, joint: usize, change: Mat4) -> EngineResult<()> {
        if joint >= self.rig.joints.len() {
            return Err(no_joint(joint)());
        }
        if !change.is_finite() {
            return Err(invalid(format!("joint {joint} cannot move by {change}")));
        }
        for &index in &self.rig.order {
            let index = usize::from(index);
            let RigJoint {
                parent,
                inverse_bind,
                ..
            } = self.rig.joints[index];
            self.below[index] =
                index == joint || parent.is_some_and(|parent| self.below[usize::from(parent)]);
            if self.below[index] {
                self.joint_matrices[index] = change * self.joint_matrices[index];
                self.skin_matrices[index] = self.joint_matrices[index] * inverse_bind;
            }
        }
        Ok(())
    }

    /// Writes the blend of all playing clips into `goal`.
    fn sample_layers(&mut self) {
        self.start_goal();
        for index in 0..self.layers.len() {
            let layer = &self.layers[index];
            self.blend_clip(layer.clip, layer.time, layer.weight());
        }
    }

    fn start_goal(&mut self) {
        self.goal.clear();
        let rest = self.rig.joints.iter().map(|joint| joint.rest);
        self.goal.extend(rest);
    }

    /// Moves `goal` toward a clip at `time` by the share `weight`.
    fn blend_clip(&mut self, clip: usize, time: f32, weight: f32) {
        // Joints that a clip leaves alone blend toward the rest pose.
        self.sampled.clear();
        let rest = self.rig.joints.iter().map(|joint| joint.rest);
        self.sampled.extend(rest);
        for channel in &self.rig.clips[clip].channels {
            let joint = &mut self.sampled[usize::from(channel.joint)];
            if let Some(value) = sample(
                &channel.translations,
                time,
                channel.interpolation.translation,
                Vec3::lerp,
            ) {
                joint.translation = value;
            }
            if let Some(value) = sample(
                &channel.rotations,
                time,
                channel.interpolation.rotation,
                Quat::slerp,
            ) {
                joint.rotation = value;
            }
            if let Some(value) = sample(
                &channel.scales,
                time,
                channel.interpolation.scale,
                Vec3::lerp,
            ) {
                joint.scale = value;
            }
        }
        for (goal, sampled) in self.goal.iter_mut().zip(&self.sampled) {
            *goal = if weight < 1.0 {
                goal.lerp(*sampled, weight)
            } else {
                *sampled
            };
        }
    }

    /// Turns `goal` into the new pose by adding what is left of inertialized changes.
    fn apply_offsets(&mut self, dt: f32) {
        let change = std::mem::replace(&mut self.change, Change::None);
        let joints = self.pose.iter_mut().zip(&self.goal);
        let motion = self.velocity.iter_mut().zip(&mut self.offsets);
        for ((pose, goal), (velocity, offsets)) in joints.zip(motion) {
            let previous = *pose;
            match change {
                Change::None => {}
                Change::Cut => *offsets = [DecayingOffset::default(); 3],
                Change::Inertialize => {
                    let difference = goal.offset_to(previous);
                    *offsets = std::array::from_fn(|i| DecayingOffset {
                        value: difference[i],
                        velocity: velocity[i],
                    });
                }
            }
            for offset in offsets.iter_mut() {
                offset.advance(self.half_life_sec, dt);
            }
            *pose = goal.with_offset(offsets.map(|offset| offset.value));
            if change == Change::Cut {
                // A cut is not motion that a later transition should carry on.
                *velocity = [Vec3::ZERO; 3];
            } else if dt > 0.0 {
                *velocity = previous.offset_to(*pose).map(|change| change / dt);
            }
        }
    }

    /// Derives the matrices of the current pose.
    fn compose(&mut self) {
        self.override_active = false;
        for &index in &self.rig.order {
            let index = usize::from(index);
            let joint = &self.rig.joints[index];
            let local = self.pose[index].to_mat4();
            let global = match joint.parent {
                Some(parent) => self.joint_matrices[usize::from(parent)] * local,
                None => local,
            };
            self.joint_matrices[index] = global;
            self.skin_matrices[index] = global * joint.inverse_bind;
        }
    }

    /// The skeleton and clips being played.
    pub fn rig(&self) -> &Arc<Rig> {
        &self.rig
    }

    /// Parent-relative joint placements.
    pub fn pose(&self) -> &[JointPose] {
        &self.pose
    }

    /// Joint space to model space, for attaching items.
    pub fn joint_matrices(&self) -> &[Mat4] {
        &self.joint_matrices
    }

    /// Bind-pose mesh space to posed model space, for GPU skinning.
    pub fn skin_matrices(&self) -> &[Mat4] {
        &self.skin_matrices
    }

    /// Index and time in seconds of the clip played last.
    pub fn current(&self) -> Option<(usize, f32)> {
        self.layers.last().map(|layer| (layer.clip, layer.time))
    }

    /// Whether the clip played last has reached its end and does not loop.
    pub fn is_finished(&self) -> bool {
        self.layers.last().is_some_and(|layer| {
            let end = self.rig.clips[layer.clip].duration_sec;
            !layer.looping
                && ((layer.speed > 0.0 && layer.time >= end)
                    || (layer.speed < 0.0 && layer.time <= 0.0))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn joint(name: &str, parent: Option<u16>, translation: Vec3) -> RigJoint {
        RigJoint {
            name: name.into(),
            parent,
            rest: JointPose {
                translation,
                ..JointPose::IDENTITY
            },
            inverse_bind: Mat4::IDENTITY,
        }
    }

    /// Clip turning joint 0 about Z from `from` to `to` radians in one second.
    fn swing(name: &str, from: f32, to: f32) -> RigClip {
        RigClip {
            name: name.into(),
            duration_sec: 1.0,
            channels: vec![RigChannel {
                joint: 0,
                interpolation: pp_assets::JointTrackInterpolation::default(),
                rotations: vec![
                    (0.0, Quat::from_rotation_z(from)),
                    (1.0, Quat::from_rotation_z(to)),
                ],
                ..RigChannel::default()
            }],
        }
    }

    /// Three-joint chain stored tip first, one unit per bone.
    fn chain() -> Arc<Rig> {
        let joints = vec![
            joint("elbow", Some(2), Vec3::X),
            joint("tip", Some(0), Vec3::X),
            joint("root", None, Vec3::ZERO),
        ];
        let clips = vec![swing("Rise", 0.0, 1.0), swing("High", 1.4, 1.4)];
        Arc::new(Rig::new(joints, clips).expect("valid rig"))
    }

    fn tip(player: &RiggedSkeletonPlayer) -> Vec3 {
        player.joint_matrices()[1].w_axis.truncate()
    }

    fn start(player: &mut RiggedSkeletonPlayer, clip: &str, playback: RigPlayback) {
        let clip = player.rig().clip_index(clip).expect("known clip");
        player.play(clip, playback).expect("valid playback");
    }

    #[test]
    fn plays_joints_stored_in_any_order() {
        let mut player = RiggedSkeletonPlayer::new(chain());
        assert!((tip(&player) - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-6);
        start(&mut player, "rise", RigPlayback::default());
        player.advance(0.5);
        let expected = Vec3::new(1.0 + 0.5_f32.cos(), 0.5_f32.sin(), 0.0);
        assert!((tip(&player) - expected).length() < 1e-5);
        player.advance(1.0);
        assert_eq!(player.rig().joint_index("tip"), Some(1));
        assert!((tip(&player) - expected).length() < 1e-5, "clip loops");
    }

    #[test]
    fn one_shot_clips_hold_their_last_pose_in_both_directions() {
        let mut player = RiggedSkeletonPlayer::new(chain());
        let once = RigPlayback {
            looping: false,
            ..RigPlayback::default()
        };
        start(&mut player, "Rise", once);
        player.advance(0.9);
        assert!(!player.is_finished());
        player.advance(0.9);
        assert!(player.is_finished());
        assert_eq!(player.current(), Some((0, 1.0)));
        let backward = RigPlayback {
            speed: -2.0,
            start_sec: 1.0,
            ..once
        };
        start(&mut player, "Rise", backward);
        player.advance(0.6);
        assert!(player.is_finished());
        assert_eq!(player.current(), Some((0, 0.0)));
    }

    /// Largest tip movement in one frame over a second after switching from Rise to High.
    fn largest_step(transition: RigTransition) -> (f32, RiggedSkeletonPlayer) {
        let mut player = RiggedSkeletonPlayer::new(chain());
        start(&mut player, "Rise", RigPlayback::default());
        for _ in 0..12 {
            player.advance(DT);
        }
        let playback = RigPlayback {
            transition,
            ..RigPlayback::default()
        };
        start(&mut player, "High", playback);
        let mut largest = 0.0_f32;
        for _ in 0..60 {
            let before = tip(&player);
            player.advance(DT);
            largest = largest.max((tip(&player) - before).length());
        }
        (largest, player)
    }

    #[test]
    fn transitions_move_smoothly_and_arrive() {
        let (cut, reference) = largest_step(RigTransition::Cut);
        assert!(cut > 1.0);
        for transition in [
            RigTransition::Crossfade { duration_sec: 0.3 },
            RigTransition::Inertialize {
                half_life_sec: 0.05,
            },
        ] {
            let (step, player) = largest_step(transition);
            assert!(step < cut * 0.25, "{transition:?} jumps by {step}");
            assert!((tip(&player) - tip(&reference)).length() < 1e-3);
            assert_eq!(player.layers.len(), 1, "finished blends are dropped");
        }
    }

    #[test]
    fn interrupted_transitions_stay_continuous_and_bounded() {
        let mut player = RiggedSkeletonPlayer::new(chain());
        for round in 0..40 {
            let transition = if round % 3 == 0 {
                RigTransition::Inertialize { half_life_sec: 0.1 }
            } else {
                RigTransition::Crossfade { duration_sec: 0.8 }
            };
            let playback = RigPlayback {
                transition,
                ..RigPlayback::default()
            };
            start(&mut player, ["Rise", "High"][round % 2], playback);
            for _ in 0..3 {
                let before = tip(&player);
                player.advance(DT);
                let step = (tip(&player) - before).length();
                assert!(step < 0.35, "round {round} jumps by {step}");
            }
            assert!(player.layers.len() <= MAX_LAYERS);
        }
        assert!(player.skin_matrices().iter().all(Mat4::is_finite));
    }

    #[test]
    fn a_cut_leaves_no_momentum() {
        let mut player = RiggedSkeletonPlayer::new(chain());
        start(&mut player, "High", RigPlayback::default());
        player.advance(DT);
        let playback = RigPlayback {
            transition: RigTransition::Inertialize { half_life_sec: 0.2 },
            ..RigPlayback::default()
        };
        start(&mut player, "High", playback);
        let before = tip(&player);
        for _ in 0..30 {
            player.advance(DT);
            assert!((tip(&player) - before).length() < 1e-4);
        }
    }

    #[test]
    fn masked_override_samples_each_present_property_once_and_keeps_base() -> EngineResult<()> {
        let joints = vec![
            joint("hand", Some(2), Vec3::X),
            joint("leg", Some(3), -Vec3::Y),
            joint("torso", Some(3), Vec3::Y),
            joint("root", None, Vec3::ZERO),
        ];
        let base_rotation = Quat::from_rotation_x(0.7);
        let overlay_rotation = Quat::from_rotation_z(1.2);
        let base = RigClip {
            name: "base".into(),
            duration_sec: 1.0,
            channels: vec![
                RigChannel {
                    joint: 3,
                    rotations: vec![(0.0, Quat::from_rotation_y(0.9))],
                    ..Default::default()
                },
                RigChannel {
                    joint: 2,
                    translations: vec![(0.0, Vec3::new(2.0, 3.0, 4.0))],
                    rotations: vec![(0.0, base_rotation)],
                    scales: vec![(0.0, Vec3::splat(2.0))],
                    ..Default::default()
                },
            ],
        };
        let overlay = RigClip {
            name: "overlay".into(),
            duration_sec: 1.0,
            channels: vec![
                RigChannel {
                    joint: 2,
                    translations: vec![(0.0, Vec3::splat(99.0))],
                    rotations: vec![(0.0, overlay_rotation)],
                    ..Default::default()
                },
                RigChannel {
                    joint: 2,
                    interpolation: pp_assets::JointTrackInterpolation {
                        translation: pp_assets::TrackInterpolation::Step,
                        ..Default::default()
                    },
                    translations: vec![
                        (0.0, Vec3::new(6.0, 7.0, 8.0)),
                        (1.0, Vec3::new(10.0, 11.0, 12.0)),
                    ],
                    ..Default::default()
                },
                RigChannel {
                    joint: 0,
                    scales: vec![(0.0, Vec3::splat(3.0))],
                    ..Default::default()
                },
                RigChannel {
                    joint: 1,
                    translations: vec![(0.0, Vec3::splat(42.0))],
                    ..Default::default()
                },
            ],
        };
        let mut sign_overlay = overlay.clone();
        sign_overlay.channels[0].rotations[0].1 = -overlay_rotation;
        let empty = RigClip {
            name: "empty".into(),
            duration_sec: 1.0,
            ..Default::default()
        };
        let overflow = RigClip {
            name: "overflow".into(),
            duration_sec: 1.0,
            channels: vec![RigChannel {
                joint: 0,
                scales: vec![(0.0, Vec3::splat(f32::MAX))],
                ..Default::default()
            }],
        };
        let rig = Arc::new(Rig::new(
            joints,
            vec![base, overlay, sign_overlay, empty, overflow],
        )?);
        let mask = RigJointMask::new(Arc::clone(&rig), vec![1.0, 0.0, 0.5, 0.0])?;
        let full = RigJointMask::new(Arc::clone(&rig), vec![1.0, 0.0, 1.0, 0.0])?;
        let mut p = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        p.show(
            &[RigSample {
                clip: 0,
                time_sec: 0.0,
                weight: 1.0,
            }],
            0.0,
        )?;
        let base = p.pose().to_vec();
        let base_model = p.joint_matrices().to_vec();
        let base_skin = p.skin_matrices().to_vec();
        p.override_masked(1, 0.5, &mask, 0.5)?;
        let effective = p.effective_pose().to_vec();
        assert_eq!(p.pose(), base);
        assert_eq!(effective[2].translation, Vec3::new(3.0, 4.0, 5.0));
        assert_eq!(effective[2].scale, base[2].scale);
        assert_eq!(effective[0].rotation, base[0].rotation);
        assert_eq!(effective[0].translation, base[0].translation);
        assert_eq!(effective[0].scale, Vec3::splat(2.0));
        let expected = base[2]
            .rotation
            .slerp(rig.clips()[1].channels[0].rotations[0].1, 0.25);
        assert!(effective[2].rotation.dot(expected).abs() > 0.99999);
        let expected_model = base_model[3] * effective[2].to_mat4();
        assert_eq!(p.joint_matrices()[2], expected_model);
        assert_eq!(
            p.joint_matrices()[0],
            expected_model * effective[0].to_mat4()
        );
        for i in [1, 3] {
            assert_eq!(effective[i], base[i]);
            assert_eq!(p.joint_matrices()[i], base_model[i]);
            assert_eq!(p.skin_matrices()[i], base_skin[i]);
        }
        let displayed = p.skin_matrices().to_vec();
        p.override_masked(1, 0.5, &mask, 0.5)?;
        assert_eq!(p.skin_matrices(), displayed);
        p.override_masked(2, 0.5, &mask, 0.5)?;
        assert!(
            p.effective_pose()[2]
                .rotation
                .dot(effective[2].rotation)
                .abs()
                > 0.99999
        );

        // Reject a foreign equal rig, bad arguments and a finite-input matrix overflow
        // without mutating the previously displayed pose, matrices or base state.
        let foreign = RigJointMask::new(Arc::new((*rig).clone()), vec![1.0; 4])?;
        assert!(RigJointMask::new(Arc::clone(&rig), vec![1.0; 3]).is_err());
        assert!(RigJointMask::new(Arc::clone(&rig), vec![f32::NAN; 4]).is_err());
        let pose_before = p.effective_pose().to_vec();
        let skin_before = p.skin_matrices().to_vec();
        let model_before = p.joint_matrices().to_vec();
        for (clip, time, mask, alpha) in [
            (1, 0.5, &foreign, 0.0),
            (9, 0.0, &full, 0.0),
            (1, f32::NAN, &full, 0.0),
            (1, 0.0, &full, 1.1),
            (4, 0.0, &full, 1.0),
        ] {
            assert!(p.override_masked(clip, time, mask, alpha).is_err());
            assert_eq!(p.effective_pose(), pose_before);
            assert_eq!(p.skin_matrices(), skin_before);
            assert_eq!(p.joint_matrices(), model_before);
            assert_eq!(p.pose(), base);
        }
        p.override_masked(1, 1.0, &full, 1.0)?;
        assert_eq!(
            p.effective_pose()[2].translation,
            Vec3::new(10.0, 11.0, 12.0)
        );
        assert_eq!(
            p.effective_pose()[2].rotation,
            rig.clips()[1].channels[0].rotations[0].1
        );
        p.override_masked(1, 0.5, &full, 1.0)?;
        assert_eq!(p.effective_pose()[2].translation, Vec3::new(6.0, 7.0, 8.0));
        p.override_masked(3, 0.0, &full, 1.0)?;
        assert_eq!(p.effective_pose(), base);
        assert_eq!(p.skin_matrices(), base_skin);
        p.override_masked(1, 0.5, &full, 1.0)?;
        p.override_masked(1, 0.5, &full, 0.0)?;
        assert_eq!(p.joint_matrices(), base_model);
        assert_eq!(p.skin_matrices(), base_skin);
        p.override_masked(1, 0.5, &full, 0.5)?;
        let mut clone = p.clone();
        clone.clear_masked_override()?;
        assert_eq!(clone.skin_matrices(), base_skin);
        assert_ne!(p.skin_matrices(), base_skin);
        p.clear_masked_override()?;
        assert_eq!(p.effective_pose(), base);
        assert_eq!(p.skin_matrices(), base_skin);
        Ok(())
    }

    #[test]
    fn masked_override_rotation_endpoints_and_invalid_samples() -> EngineResult<()> {
        let turn = Quat::from_rotation_y(std::f32::consts::PI - 1.0e-4);
        let clip = |name: &str, value: Quat| RigClip {
            name: name.into(),
            duration_sec: 1.0,
            channels: vec![RigChannel {
                joint: 0,
                rotations: vec![(0.0, value), (1.0, value)],
                ..Default::default()
            }],
        };
        let rig = Arc::new(Rig::new(
            vec![joint("root", None, Vec3::ZERO)],
            vec![
                clip("positive", turn),
                clip("negative", -turn),
                clip("invalid", Quat::from_xyzw(f32::MAX, f32::MAX, 0.0, 0.0)),
            ],
        )?);
        let mut p = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        let mask = RigJointMask::new(Arc::clone(&rig), vec![1.0])?;
        let zero = RigJointMask::new(Arc::clone(&rig), vec![-0.0])?;
        let base = p.skin_matrices().to_vec();
        p.override_masked(0, 0.0, &mask, 0.0)?;
        assert_eq!(p.skin_matrices(), base);
        p.override_masked(0, 0.0, &mask, 0.5)?;
        let q = p.effective_pose()[0].rotation;
        assert!((q.length_squared() - 1.0).abs() < 1.0e-5);
        let expected = Quat::from_rotation_y((std::f32::consts::PI - 1.0e-4) * 0.5);
        assert!(q.dot(expected).abs() > 0.99999);
        p.override_masked(1, 0.0, &mask, 0.5)?;
        assert!(p.effective_pose()[0].rotation.dot(q).abs() > 0.99999);
        p.override_masked(0, 0.0, &mask, 1.0)?;
        assert_eq!(
            p.effective_pose()[0].rotation,
            rig.clips()[0].channels[0].rotations[0].1
        );
        let previous = p.skin_matrices().to_vec();
        assert!(p.override_masked(2, 0.5, &mask, 0.5).is_err());
        assert_eq!(p.skin_matrices(), previous);
        p.override_masked(0, 0.0, &zero, 1.0)?;
        assert_eq!(p.skin_matrices(), base);
        Ok(())
    }

    #[test]
    fn masked_override_does_not_feed_temporal_or_matrix_only_history() -> EngineResult<()> {
        let rig = chain();
        let mask = RigJointMask::new(Arc::clone(&rig), vec![1.0, 0.0, 0.0])?;
        let mut base = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        let mut layered = base.clone();
        for i in 0..180 {
            if i % 30 == 0 {
                let mode = match i % 90 {
                    0 => RigTransition::Cut,
                    30 => RigTransition::Crossfade { duration_sec: 0.25 },
                    _ => RigTransition::Inertialize {
                        half_life_sec: 0.08,
                    },
                };
                let pb = RigPlayback {
                    transition: mode,
                    ..Default::default()
                };
                let clip = (i / 30) % 2;
                base.play(clip, pb)?;
                layered.play(clip, pb)?;
            }
            base.advance(DT);
            layered.advance(DT);
            assert_eq!(layered.pose(), base.pose());
            assert_eq!(layered.skin_matrices(), base.skin_matrices());
            assert_eq!(layered.current(), base.current());
            layered.override_masked(1, 0.0, &mask, 0.6)?;
            assert_eq!(layered.pose(), base.pose());
            assert_eq!(layered.goal, base.goal);
            assert_eq!(layered.velocity, base.velocity);
            for (left, right) in layered.offsets.iter().zip(&base.offsets) {
                for (left, right) in left.iter().zip(right) {
                    assert_eq!(left.value, right.value);
                    assert_eq!(left.velocity, right.velocity);
                }
            }
            let before = layered.joint_matrices()[1];
            layered.shift_joint(1, Vec3::Y * 0.1)?;
            assert_ne!(layered.joint_matrices()[1], before);
            layered.clear_masked_override()?;
            assert_eq!(layered.skin_matrices(), base.skin_matrices());
        }
        Ok(())
    }

    #[test]
    fn broken_rigs_and_requests_are_rejected() {
        let rig = |parents: [Option<u16>; 2], clip: RigClip| {
            let joints = parents.map(|parent| joint("j", parent, Vec3::X));
            Rig::new(joints.into(), vec![clip])
        };
        let good = swing("a", 0.0, 1.0);
        assert!(rig([None, Some(0)], good.clone()).is_ok());
        assert!(rig([Some(1), Some(0)], good.clone()).is_err(), "cycle");
        assert!(rig([None, Some(7)], good.clone()).is_err(), "parent");
        let mut missing_joint = good.clone();
        missing_joint.channels[0].joint = 2;
        assert!(rig([None, None], missing_joint).is_err());
        let mut unordered = good.clone();
        unordered.channels[0].rotations.reverse();
        assert!(rig([None, None], unordered).is_err());
        let mut endless = good;
        endless.duration_sec = f32::INFINITY;
        assert!(rig([None, None], endless).is_err());

        let mut player = RiggedSkeletonPlayer::new(chain());
        assert!(player.play(9, RigPlayback::default()).is_err());
        let playback = RigPlayback {
            speed: f32::NAN,
            ..RigPlayback::default()
        };
        assert!(player.play(0, playback).is_err());
        player.advance(f32::NAN);
        assert_eq!(player.current(), None);
    }
}
