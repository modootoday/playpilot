//! Canonical skeletal rig (`PPSK` v1) and animation clip (`PPAN` v1) binary codecs,
//! plus deterministic TRS keyframe evaluation into skinning matrices.
//!
//! All multi-byte fields are little-endian and protected by a trailing FNV-1a 64-bit checksum.

use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3, fnv1a_64};

/// File magic for `.ppskel` skeleton chunks.
pub const SKELETON_MAGIC: [u8; 4] = *b"PPSK";
/// Current `.ppskel` format version.
pub const SKELETON_VERSION: u32 = 1;
/// File magic for `.ppanim` animation clip chunks.
pub const ANIM_MAGIC: [u8; 4] = *b"PPAN";
/// Current `.ppanim` format version.
pub const ANIM_VERSION: u32 = 1;
/// Explicit per-track interpolation format; legacy writer remains v1.
pub const ANIM_INTERPOLATION_VERSION: u32 = 2;
/// Trailing FNV-1a 64-bit checksum size in bytes.
pub const RIG_CHECKSUM_SIZE: usize = 8;
/// Maximum allowed joints per skeleton chunk.
pub const MAX_SKELETON_JOINTS: usize = 2048;
/// Maximum allowed animation channels per clip chunk.
pub const MAX_ANIM_CHANNELS: usize = 4096;
/// Maximum allowed keyframes per animation channel.
pub const MAX_ANIM_KEYFRAMES: usize = 100_000;
/// Maximum allowed UTF-8 byte length for rig/joint/clip names.
pub const MAX_RIG_NAME_BYTES: usize = 4096;
/// Sentinel parent index indicating a root joint.
pub const NO_PARENT_JOINT: u16 = u16::MAX;

/// Single joint in a skeletal hierarchy with rest-pose TRS and inverse bind matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct SkeletonJoint {
    /// Human-readable joint name (empty allowed).
    pub name: String,
    /// Optional parent joint index (`< joints.len()`).
    pub parent: Option<u16>,
    /// Rest-pose local translation `[x, y, z]`.
    pub local_translation: [f32; 3],
    /// Rest-pose local rotation quaternion `[x, y, z, w]`.
    pub local_rotation: [f32; 4],
    /// Rest-pose local scale `[sx, sy, sz]`.
    pub local_scale: [f32; 3],
    /// Column-major inverse bind matrix transforming mesh-space into joint-local space.
    pub inverse_bind_matrix: [f32; 16],
}

impl Default for SkeletonJoint {
    fn default() -> Self {
        Self {
            name: String::new(),
            parent: None,
            local_translation: [0.0, 0.0, 0.0],
            local_rotation: [0.0, 0.0, 0.0, 1.0],
            local_scale: [1.0, 1.0, 1.0],
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
        }
    }
}

/// Decoded skeleton asset chunk (`PPSK` v1).
#[derive(Debug, Clone, PartialEq)]
pub struct SkeletonAssetChunk {
    /// Logical skeleton name.
    pub name: String,
    /// Ordered joint array.
    pub joints: Vec<SkeletonJoint>,
}

/// Single keyframed TRS channel targeting one joint index.
#[derive(Debug, Clone, PartialEq)]
pub struct JointAnimChannel {
    /// Target joint index in the matching [`SkeletonAssetChunk`].
    pub joint_index: u16,
    /// Strictly non-decreasing keyframe timestamps in seconds (`>= 0.0`).
    pub translation_times: Vec<f32>,
    /// Translation values matching `translation_times`.
    pub translations: Vec<[f32; 3]>,
    /// Strictly non-decreasing rotation timestamps in seconds (`>= 0.0`).
    pub rotation_times: Vec<f32>,
    /// Unit quaternion values `[x, y, z, w]` matching `rotation_times`.
    pub rotations: Vec<[f32; 4]>,
    /// Strictly non-decreasing scale timestamps in seconds (`>= 0.0`).
    pub scale_times: Vec<f32>,
    /// Scale values `[sx, sy, sz]` matching `scale_times`.
    pub scales: Vec<[f32; 3]>,
}

/// Decoded animation clip asset chunk (`PPAN` v1).
#[derive(Debug, Clone, PartialEq)]
pub struct AnimationClipChunk {
    /// Logical clip name.
    pub name: String,
    /// Total clip duration in seconds (`>= 0.0`).
    pub duration_sec: f32,
    /// Animated joint channels.
    pub channels: Vec<JointAnimChannel>,
}

/// Interpolation for one glTF-compatible TRS track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TrackInterpolation {
    #[default]
    Linear,
    Step,
}
impl TrackInterpolation {
    fn tag(self) -> u8 {
        match self {
            Self::Linear => 0,
            Self::Step => 1,
        }
    }
    fn from_tag(tag: u8) -> EngineResult<Self> {
        match tag {
            0 => Ok(Self::Linear),
            1 => Ok(Self::Step),
            _ => Err(EngineError::CorruptData(
                "invalid PPAN interpolation tag".into(),
            )),
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JointTrackInterpolation {
    pub translation: TrackInterpolation,
    pub rotation: TrackInterpolation,
    pub scale: TrackInterpolation,
}
/// Exact clip metadata; modes are aligned to the legacy channel array.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimationClipWithInterpolation {
    pub clip: AnimationClipChunk,
    pub interpolation: Vec<JointTrackInterpolation>,
}
impl AnimationClipWithInterpolation {
    pub fn validate(&self) -> EngineResult<()> {
        validate_animation(&self.clip)?;
        if self.interpolation.len() != self.clip.channels.len() {
            return Err(EngineError::InvalidArgument(
                "animation interpolation count mismatch".into(),
            ));
        }
        for (ch, modes) in self.clip.channels.iter().zip(&self.interpolation) {
            for (times, mode) in [
                (&ch.translation_times, modes.translation),
                (&ch.rotation_times, modes.rotation),
                (&ch.scale_times, modes.scale),
            ] {
                if mode == TrackInterpolation::Step
                    && (times.is_empty() || times.windows(2).any(|t| t[0] >= t[1]))
                {
                    return Err(EngineError::InvalidArgument(
                        "STEP track needs nonempty strictly increasing keys".into(),
                    ));
                }
            }
        }
        Ok(())
    }
    pub fn has_step(&self) -> bool {
        self.interpolation
            .iter()
            .any(|m| *m != JointTrackInterpolation::default())
    }
    /// A legacy linear consumer can represent constant/single-key STEP tracks,
    /// but must refuse varying ones rather than silently blending them.
    pub fn requires_step_playback(&self) -> bool {
        self.clip
            .channels
            .iter()
            .zip(&self.interpolation)
            .any(|(ch, m)| {
                (m.translation == TrackInterpolation::Step
                    && ch.translations.windows(2).any(|v| v[0] != v[1]))
                    || (m.rotation == TrackInterpolation::Step
                        && ch.rotations.windows(2).any(|v| v[0] != v[1]))
                    || (m.scale == TrackInterpolation::Step
                        && ch.scales.windows(2).any(|v| v[0] != v[1]))
            })
    }
}
/// Validates skeleton hierarchy bounds, finiteness, and acyclicity.
pub fn validate_skeleton(chunk: &SkeletonAssetChunk) -> EngineResult<()> {
    joint_order(chunk).map(drop)
}

// Validate and retain a parent-first ordering so deep rigs never consume call stack.
fn joint_order(chunk: &SkeletonAssetChunk) -> EngineResult<Vec<usize>> {
    if chunk.name.len() > MAX_RIG_NAME_BYTES {
        return Err(EngineError::InvalidArgument(format!(
            "skeleton name length {} exceeds maximum {MAX_RIG_NAME_BYTES}",
            chunk.name.len()
        )));
    }
    if chunk.joints.len() > MAX_SKELETON_JOINTS {
        return Err(EngineError::OutOfCapacity(format!(
            "skeleton joint count {} exceeds maximum {MAX_SKELETON_JOINTS}",
            chunk.joints.len()
        )));
    }
    let count = chunk.joints.len();
    for (idx, j) in chunk.joints.iter().enumerate() {
        if j.name.len() > MAX_RIG_NAME_BYTES {
            return Err(EngineError::InvalidArgument(format!(
                "joint {idx} name length {} exceeds maximum {MAX_RIG_NAME_BYTES}",
                j.name.len()
            )));
        }
        if let Some(p) = j.parent {
            let pi = p as usize;
            if pi >= count || pi == idx {
                return Err(EngineError::InvalidArgument(format!(
                    "joint {idx} has invalid parent index {p} for {count} joints"
                )));
            }
        }
        ensure_finite("local_translation", idx, &j.local_translation)?;
        ensure_finite("local_rotation", idx, &j.local_rotation)?;
        ensure_finite("local_scale", idx, &j.local_scale)?;
        ensure_finite("inverse_bind_matrix", idx, &j.inverse_bind_matrix)?;
    }

    // Cycle detection across parent pointers (0 = unvisited, 1 = visiting, 2 = done).
    let mut state = [0_u8; MAX_SKELETON_JOINTS];
    let mut order = crate::codec_buffer(count)?;
    for start in 0..count {
        if state[start] != 0 {
            continue;
        }
        let mut cur = Some(start);
        let begin = order.len();
        while let Some(node) = cur {
            if state[node] == 1 {
                return Err(EngineError::InvalidArgument(format!(
                    "skeleton '{}' contains a parent cycle at joint {node}",
                    chunk.name
                )));
            }
            if state[node] == 2 {
                break;
            }
            state[node] = 1;
            order.push(node);
            cur = chunk.joints[node].parent.map(usize::from);
        }
        order[begin..].reverse();
        for &node in &order[begin..] {
            state[node] = 2;
        }
    }
    Ok(order)
}

/// Validates animation clip metadata, timestamps, and finiteness.
pub fn validate_animation(chunk: &AnimationClipChunk) -> EngineResult<()> {
    if chunk.name.len() > MAX_RIG_NAME_BYTES {
        return Err(EngineError::InvalidArgument(format!(
            "animation name length {} exceeds maximum {MAX_RIG_NAME_BYTES}",
            chunk.name.len()
        )));
    }
    if !chunk.duration_sec.is_finite() || chunk.duration_sec < 0.0 {
        return Err(EngineError::InvalidArgument(format!(
            "animation '{}' duration {} must be finite and >= 0.0",
            chunk.name, chunk.duration_sec
        )));
    }
    if chunk.channels.len() > MAX_ANIM_CHANNELS {
        return Err(EngineError::OutOfCapacity(format!(
            "animation channel count {} exceeds maximum {MAX_ANIM_CHANNELS}",
            chunk.channels.len()
        )));
    }
    for (ci, ch) in chunk.channels.iter().enumerate() {
        validate_track(ci, "translation", &ch.translation_times, &ch.translations)?;
        validate_track(ci, "rotation", &ch.rotation_times, &ch.rotations)?;
        validate_track(ci, "scale", &ch.scale_times, &ch.scales)?;
    }
    Ok(())
}

/// Encodes a [`SkeletonAssetChunk`] into canonical little-endian `PPSK` v1 bytes.
pub fn encode_skeleton(chunk: &SkeletonAssetChunk) -> EngineResult<Vec<u8>> {
    validate_skeleton(chunk)?;
    // Header, length-prefixed names, parent indices, 26 floats per joint and checksum.
    let size = 24
        + chunk.name.len()
        + chunk
            .joints
            .iter()
            .map(|j| 110 + j.name.len())
            .sum::<usize>();
    let mut out = crate::codec_buffer(size)?;
    out.extend_from_slice(&SKELETON_MAGIC);
    out.extend_from_slice(&SKELETON_VERSION.to_le_bytes());
    write_str(&mut out, &chunk.name)?;
    let joint_count = u32::try_from(chunk.joints.len())
        .map_err(|_| EngineError::OutOfCapacity("joint count overflow".into()))?;
    out.extend_from_slice(&joint_count.to_le_bytes());
    for j in &chunk.joints {
        write_str(&mut out, &j.name)?;
        let parent_raw = j.parent.unwrap_or(NO_PARENT_JOINT);
        out.extend_from_slice(&parent_raw.to_le_bytes());
        write_f32s(&mut out, &j.local_translation);
        write_f32s(&mut out, &j.local_rotation);
        write_f32s(&mut out, &j.local_scale);
        write_f32s(&mut out, &j.inverse_bind_matrix);
    }
    let crc = fnv1a_64(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// Decodes and validates a `PPSK` v1 skeleton chunk.
pub fn decode_skeleton(bytes: &[u8]) -> EngineResult<SkeletonAssetChunk> {
    if bytes.len() < 4 + 4 + 4 + 4 + RIG_CHECKSUM_SIZE {
        return Err(EngineError::InvalidArgument(
            "skeleton chunk is truncated".into(),
        ));
    }
    let payload_end = bytes.len() - RIG_CHECKSUM_SIZE;
    let payload = &bytes[..payload_end];
    let expected_crc = read_u64(bytes, payload_end)?;
    let actual_crc = fnv1a_64(payload);
    if expected_crc != actual_crc {
        return Err(EngineError::CorruptData(format!(
            "skeleton checksum mismatch: expected 0x{expected_crc:016x}, got 0x{actual_crc:016x}"
        )));
    }
    if payload[0..4] != SKELETON_MAGIC {
        return Err(EngineError::InvalidArgument(
            "invalid skeleton magic".into(),
        ));
    }
    let version = read_u32(payload, 4)?;
    if version != SKELETON_VERSION {
        return Err(EngineError::InvalidArgument(format!(
            "unsupported skeleton version {version}"
        )));
    }
    let mut cur = 8_usize;
    let name = read_str(payload, &mut cur)?;
    let joint_count = read_u32_cursor(payload, &mut cur)? as usize;
    if joint_count > MAX_SKELETON_JOINTS {
        return Err(EngineError::OutOfCapacity(format!(
            "skeleton joint count {joint_count} exceeds maximum {MAX_SKELETON_JOINTS}"
        )));
    }
    let mut joints = crate::codec_buffer(joint_count)?;
    for _ in 0..joint_count {
        let jname = read_str(payload, &mut cur)?;
        let parent_raw = read_u16_cursor(payload, &mut cur)?;
        let parent = if parent_raw == NO_PARENT_JOINT {
            None
        } else {
            Some(parent_raw)
        };
        let local_translation = read_f32_arr::<3>(payload, &mut cur)?;
        let local_rotation = read_f32_arr::<4>(payload, &mut cur)?;
        let local_scale = read_f32_arr::<3>(payload, &mut cur)?;
        let inverse_bind_matrix = read_f32_arr::<16>(payload, &mut cur)?;
        joints.push(SkeletonJoint {
            name: jname,
            parent,
            local_translation,
            local_rotation,
            local_scale,
            inverse_bind_matrix,
        });
    }
    if cur != payload.len() {
        return Err(EngineError::CorruptData(
            "skeleton chunk has unexpected trailing bytes".into(),
        ));
    }
    let chunk = SkeletonAssetChunk { name, joints };
    validate_skeleton(&chunk)?;
    Ok(chunk)
}

/// Encodes an [`AnimationClipChunk`] into canonical little-endian `PPAN` v1 bytes.
pub fn encode_animation(chunk: &AnimationClipChunk) -> EngineResult<Vec<u8>> {
    encode_animation_internal(chunk, None)
}

/// Emits v2 with explicit three interpolation bytes immediately after each joint index.
pub fn encode_animation_with_interpolation(
    chunk: &AnimationClipWithInterpolation,
) -> EngineResult<Vec<u8>> {
    chunk.validate()?;
    encode_animation_internal(&chunk.clip, Some(&chunk.interpolation))
}
fn encode_animation_internal(
    chunk: &AnimationClipChunk,
    modes: Option<&[JointTrackInterpolation]>,
) -> EngineResult<Vec<u8>> {
    validate_animation(chunk)?;
    // Each channel has a u16 joint, three counts and time/value tuples.
    let size = chunk
        .channels
        .iter()
        .try_fold(28 + chunk.name.len(), |size, ch| {
            let bytes = 14
                + if modes.is_some() { 3 } else { 0 }
                + 16 * ch.translation_times.len()
                + 20 * ch.rotation_times.len()
                + 16 * ch.scale_times.len();
            size.checked_add(bytes)
                .ok_or_else(|| EngineError::OutOfCapacity("animation size overflow".into()))
        })?;
    let mut out = crate::codec_buffer(size)?;
    out.extend_from_slice(&ANIM_MAGIC);
    out.extend_from_slice(
        &if modes.is_some() {
            ANIM_INTERPOLATION_VERSION
        } else {
            ANIM_VERSION
        }
        .to_le_bytes(),
    );
    write_str(&mut out, &chunk.name)?;
    out.extend_from_slice(&chunk.duration_sec.to_le_bytes());
    let ch_count = u32::try_from(chunk.channels.len())
        .map_err(|_| EngineError::OutOfCapacity("channel count overflow".into()))?;
    out.extend_from_slice(&ch_count.to_le_bytes());
    for (i, ch) in chunk.channels.iter().enumerate() {
        out.extend_from_slice(&ch.joint_index.to_le_bytes());
        if let Some(modes) = modes {
            let m = modes[i];
            out.extend_from_slice(&[m.translation.tag(), m.rotation.tag(), m.scale.tag()]);
        }
        write_track(&mut out, &ch.translation_times, &ch.translations)?;
        write_track(&mut out, &ch.rotation_times, &ch.rotations)?;
        write_track(&mut out, &ch.scale_times, &ch.scales)?;
    }
    let crc = fnv1a_64(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(out)
}

/// Decodes and validates a `PPAN` v1 animation clip chunk.
pub fn decode_animation(bytes: &[u8]) -> EngineResult<AnimationClipChunk> {
    let decoded = decode_animation_with_interpolation(bytes)?;
    if decoded.requires_step_playback() {
        return Err(EngineError::InvalidArgument(
            "PPAN STEP playback requires interpolation-aware consumer".into(),
        ));
    }
    Ok(decoded.clip)
}
/// Reads v1 implicit Linear and v2 explicit interpolation modes.
pub fn decode_animation_with_interpolation(
    bytes: &[u8],
) -> EngineResult<AnimationClipWithInterpolation> {
    if bytes.len() < 4 + 4 + 4 + 4 + 4 + RIG_CHECKSUM_SIZE {
        return Err(EngineError::InvalidArgument(
            "animation chunk is truncated".into(),
        ));
    }
    let payload_end = bytes.len() - RIG_CHECKSUM_SIZE;
    let payload = &bytes[..payload_end];
    let expected_crc = read_u64(bytes, payload_end)?;
    let actual_crc = fnv1a_64(payload);
    if expected_crc != actual_crc {
        return Err(EngineError::CorruptData(format!(
            "animation checksum mismatch: expected 0x{expected_crc:016x}, got 0x{actual_crc:016x}"
        )));
    }
    if payload[0..4] != ANIM_MAGIC {
        return Err(EngineError::InvalidArgument(
            "invalid animation magic".into(),
        ));
    }
    let version = read_u32(payload, 4)?;
    if version != ANIM_VERSION && version != ANIM_INTERPOLATION_VERSION {
        return Err(EngineError::InvalidArgument(format!(
            "unsupported animation version {version}"
        )));
    }
    let mut cur = 8_usize;
    let name = read_str(payload, &mut cur)?;
    let duration_sec = read_f32_cursor(payload, &mut cur)?;
    let ch_count = read_u32_cursor(payload, &mut cur)? as usize;
    if ch_count > MAX_ANIM_CHANNELS {
        return Err(EngineError::OutOfCapacity(format!(
            "animation channel count {ch_count} exceeds maximum {MAX_ANIM_CHANNELS}"
        )));
    }
    let mut channels = crate::codec_buffer(ch_count)?;
    let mut interpolation = crate::codec_buffer(ch_count)?;
    for _ in 0..ch_count {
        let joint_index = read_u16_cursor(payload, &mut cur)?;
        let mode = if version == ANIM_INTERPOLATION_VERSION {
            let raw = payload
                .get(cur..cur + 3)
                .ok_or_else(|| EngineError::CorruptData("truncated PPAN interpolation".into()))?;
            cur += 3;
            JointTrackInterpolation {
                translation: TrackInterpolation::from_tag(raw[0])?,
                rotation: TrackInterpolation::from_tag(raw[1])?,
                scale: TrackInterpolation::from_tag(raw[2])?,
            }
        } else {
            JointTrackInterpolation::default()
        };
        interpolation.push(mode);
        let (translation_times, translations) = read_track::<3>(payload, &mut cur)?;
        let (rotation_times, rotations) = read_track::<4>(payload, &mut cur)?;
        let (scale_times, scales) = read_track::<3>(payload, &mut cur)?;
        channels.push(JointAnimChannel {
            joint_index,
            translation_times,
            translations,
            rotation_times,
            rotations,
            scale_times,
            scales,
        });
    }
    if cur != payload.len() {
        return Err(EngineError::CorruptData(
            "animation chunk has unexpected trailing bytes".into(),
        ));
    }
    let chunk = AnimationClipChunk {
        name,
        duration_sec,
        channels,
    };
    let decoded = AnimationClipWithInterpolation {
        clip: chunk,
        interpolation,
    };
    decoded.validate()?;
    Ok(decoded)
}

/// Evaluates `skeleton` (optionally sampled from `clip` at `time_sec`, wrapped to
/// `clip.duration_sec`) into mesh-space skinning matrices (`global * inverse_bind`).
pub fn evaluate_skin_matrices(
    skeleton: &SkeletonAssetChunk,
    clip: Option<&AnimationClipChunk>,
    time_sec: f32,
) -> EngineResult<Vec<Mat4>> {
    evaluate_skin_matrices_internal(skeleton, clip, None, time_sec)
}
/// Same looping time policy as the legacy evaluator, with exact track modes.
/// The clip duration wraps to zero; incorrect joint bindings are rejected.
pub fn evaluate_skin_matrices_with_interpolation(
    skeleton: &SkeletonAssetChunk,
    clip: &AnimationClipWithInterpolation,
    time_sec: f32,
) -> EngineResult<Vec<Mat4>> {
    clip.validate()?;
    if clip
        .clip
        .channels
        .iter()
        .any(|ch| usize::from(ch.joint_index) >= skeleton.joints.len())
    {
        return Err(EngineError::InvalidArgument(
            "animation joint not present in skeleton".into(),
        ));
    }
    evaluate_skin_matrices_internal(
        skeleton,
        Some(&clip.clip),
        Some(&clip.interpolation),
        time_sec,
    )
}
fn evaluate_skin_matrices_internal(
    skeleton: &SkeletonAssetChunk,
    clip: Option<&AnimationClipChunk>,
    modes: Option<&[JointTrackInterpolation]>,
    time_sec: f32,
) -> EngineResult<Vec<Mat4>> {
    let order = joint_order(skeleton)?;
    let count = skeleton.joints.len();
    let mut pose = crate::codec_buffer(count)?;
    for joint in &skeleton.joints {
        pose.push((
            Vec3::from_array(joint.local_scale),
            safe_quat(joint.local_rotation),
            Vec3::from_array(joint.local_translation),
        ));
    }

    if let Some(c) = clip {
        validate_animation(c)?;
        let t = if c.duration_sec > 1e-6 && time_sec.is_finite() {
            time_sec.rem_euclid(c.duration_sec)
        } else {
            0.0
        };
        for (idx, ch) in c.channels.iter().enumerate() {
            let mode = modes.map_or(JointTrackInterpolation::default(), |m| m[idx]);
            let ji = ch.joint_index as usize;
            if ji >= count {
                continue;
            }
            if !ch.translation_times.is_empty() {
                pose[ji].2 = Vec3::from_array(sample_vec(
                    &ch.translation_times,
                    &ch.translations,
                    t,
                    mode.translation,
                ));
            }
            if !ch.rotation_times.is_empty() {
                pose[ji].1 = sample_quat(&ch.rotation_times, &ch.rotations, t, mode.rotation);
            }
            if !ch.scale_times.is_empty() {
                pose[ji].0 =
                    Vec3::from_array(sample_vec(&ch.scale_times, &ch.scales, t, mode.scale));
            }
        }
    }

    let mut matrices = crate::codec_buffer(count)?;
    matrices.resize(count, Mat4::IDENTITY);
    for i in order {
        let (scale, rotation, translation) = pose[i];
        let local = Mat4::from_scale_rotation_translation(scale, rotation, translation);
        matrices[i] = match skeleton.joints[i].parent {
            Some(parent) => matrices[usize::from(parent)] * local,
            None => local,
        };
    }
    // Preserve global transforms until all descendants have been evaluated.
    for (matrix, joint) in matrices.iter_mut().zip(&skeleton.joints) {
        *matrix *= Mat4::from_cols_array(&joint.inverse_bind_matrix);
        if !matrix.is_finite() {
            return Err(EngineError::InvalidArgument(
                "non-finite composed skin transform".into(),
            ));
        }
    }
    Ok(matrices)
}

fn safe_quat(q: [f32; 4]) -> Quat {
    let raw = Quat::from_xyzw(q[0], q[1], q[2], q[3]);
    let len_sq = raw.length_squared();
    if len_sq.is_finite() && len_sq > 1e-12 {
        raw * (1.0 / len_sq.sqrt())
    } else {
        Quat::IDENTITY
    }
}

fn sample_vec<const N: usize>(
    times: &[f32],
    values: &[[f32; N]],
    t: f32,
    mode: TrackInterpolation,
) -> [f32; N] {
    if mode == TrackInterpolation::Step {
        return values[times.partition_point(|&key| key <= t).saturating_sub(1)];
    }
    if times.len() == 1 || t <= times[0] {
        return values[0];
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return values[last];
    }
    let hi = times.partition_point(|&tk| tk < t).clamp(1, last);
    let lo = hi - 1;
    let span = (times[hi] - times[lo]).max(1e-8);
    let alpha = ((t - times[lo]) / span).clamp(0.0, 1.0);
    let mut out = [0.0_f32; N];
    for c in 0..N {
        out[c] = values[lo][c] + (values[hi][c] - values[lo][c]) * alpha;
    }
    out
}

fn sample_quat(times: &[f32], values: &[[f32; 4]], t: f32, mode: TrackInterpolation) -> Quat {
    if mode == TrackInterpolation::Step {
        return safe_quat(values[times.partition_point(|&key| key <= t).saturating_sub(1)]);
    }
    if times.len() == 1 || t <= times[0] {
        return safe_quat(values[0]);
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return safe_quat(values[last]);
    }
    let hi = times.partition_point(|&tk| tk < t).clamp(1, last);
    let lo = hi - 1;
    let span = (times[hi] - times[lo]).max(1e-8);
    let alpha = ((t - times[lo]) / span).clamp(0.0, 1.0);
    let q0 = safe_quat(values[lo]);
    let mut q1 = safe_quat(values[hi]);
    if q0.dot(q1) < 0.0 {
        q1 = -q1;
    }
    q0.slerp(q1, alpha)
}

fn ensure_finite(field: &str, idx: usize, vals: &[f32]) -> EngineResult<()> {
    if vals.iter().any(|v| !v.is_finite()) {
        return Err(EngineError::InvalidArgument(format!(
            "joint {idx} field '{field}' contains non-finite value"
        )));
    }
    Ok(())
}

fn validate_track<const N: usize>(
    ci: usize,
    label: &str,
    times: &[f32],
    values: &[[f32; N]],
) -> EngineResult<()> {
    if times.len() != values.len() {
        return Err(EngineError::InvalidArgument(format!(
            "channel {ci} {label} timestamps ({}) != values ({})",
            times.len(),
            values.len()
        )));
    }
    if times.len() > MAX_ANIM_KEYFRAMES {
        return Err(EngineError::OutOfCapacity(format!(
            "channel {ci} {label} keyframe count {} exceeds maximum {MAX_ANIM_KEYFRAMES}",
            times.len()
        )));
    }
    let mut prev = -1.0_f32;
    for (k, (&tk, v)) in times.iter().zip(values.iter()).enumerate() {
        if !tk.is_finite() || tk < 0.0 || tk < prev {
            return Err(EngineError::InvalidArgument(format!(
                "channel {ci} {label} timestamp[{k}] = {tk} must be finite, >= 0.0, and non-decreasing"
            )));
        }
        if v.iter().any(|c| !c.is_finite()) {
            return Err(EngineError::InvalidArgument(format!(
                "channel {ci} {label} value[{k}] contains non-finite component"
            )));
        }
        prev = tk;
    }
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str) -> EngineResult<()> {
    let b = s.as_bytes();
    let len = u32::try_from(b.len())
        .map_err(|_| EngineError::OutOfCapacity("string length overflow".into()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

fn write_f32s(out: &mut Vec<u8>, vals: &[f32]) {
    for v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn write_track<const N: usize>(
    out: &mut Vec<u8>,
    times: &[f32],
    values: &[[f32; N]],
) -> EngineResult<()> {
    let count = u32::try_from(times.len())
        .map_err(|_| EngineError::OutOfCapacity("keyframe count overflow".into()))?;
    out.extend_from_slice(&count.to_le_bytes());
    write_f32s(out, times);
    for v in values {
        write_f32s(out, v);
    }
    Ok(())
}

fn read_u16_cursor(bytes: &[u8], cur: &mut usize) -> EngineResult<u16> {
    let end = cur
        .checked_add(2)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading u16".into()))?;
    let val = u16::from_le_bytes([bytes[*cur], bytes[*cur + 1]]);
    *cur = end;
    Ok(val)
}

fn read_u32(bytes: &[u8], off: usize) -> EngineResult<u32> {
    let end = off
        .checked_add(4)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading u32".into()))?;
    let s = &bytes[off..end];
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u32_cursor(bytes: &[u8], cur: &mut usize) -> EngineResult<u32> {
    let v = read_u32(bytes, *cur)?;
    *cur += 4;
    Ok(v)
}

fn read_u64(bytes: &[u8], off: usize) -> EngineResult<u64> {
    let end = off
        .checked_add(8)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading u64".into()))?;
    let mut arr = [0_u8; 8];
    arr.copy_from_slice(&bytes[off..end]);
    Ok(u64::from_le_bytes(arr))
}

fn read_f32_cursor(bytes: &[u8], cur: &mut usize) -> EngineResult<f32> {
    let v = f32::from_bits(read_u32_cursor(bytes, cur)?);
    if !v.is_finite() {
        return Err(EngineError::CorruptData(
            "non-finite f32 in rig chunk".into(),
        ));
    }
    Ok(v)
}

fn read_f32_arr<const N: usize>(bytes: &[u8], cur: &mut usize) -> EngineResult<[f32; N]> {
    let mut arr = [0.0_f32; N];
    for slot in &mut arr {
        *slot = read_f32_cursor(bytes, cur)?;
    }
    Ok(arr)
}

fn read_str(bytes: &[u8], cur: &mut usize) -> EngineResult<String> {
    let len = read_u32_cursor(bytes, cur)? as usize;
    if len > MAX_RIG_NAME_BYTES {
        return Err(EngineError::OutOfCapacity(format!(
            "string length {len} exceeds maximum {MAX_RIG_NAME_BYTES}"
        )));
    }
    let end = cur
        .checked_add(len)
        .filter(|&e| e <= bytes.len())
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading string".into()))?;
    let s = std::str::from_utf8(&bytes[*cur..end])
        .map_err(|_| EngineError::CorruptData("invalid UTF-8 in rig chunk".into()))?
        .to_owned();
    *cur = end;
    Ok(s)
}

fn read_track<const N: usize>(
    bytes: &[u8],
    cur: &mut usize,
) -> EngineResult<(Vec<f32>, Vec<[f32; N]>)> {
    let count = read_u32_cursor(bytes, cur)? as usize;
    if count > MAX_ANIM_KEYFRAMES {
        return Err(EngineError::OutOfCapacity(format!(
            "keyframe count {count} exceeds maximum {MAX_ANIM_KEYFRAMES}"
        )));
    }
    if count * (N + 1) * 4 > bytes.len().saturating_sub(*cur) {
        return Err(EngineError::CorruptData("truncated animation track".into()));
    }
    let mut times = crate::codec_buffer(count)?;
    for _ in 0..count {
        times.push(read_f32_cursor(bytes, cur)?);
    }
    let mut values = crate::codec_buffer(count)?;
    for _ in 0..count {
        values.push(read_f32_arr::<N>(bytes, cur)?);
    }
    Ok((times, values))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn skinning_rejects_finite_inputs_that_overflow_during_composition() {
        let mut skeleton = sample_skeleton();
        for joint in &mut skeleton.joints {
            joint.local_scale = [f32::MAX; 3];
        }
        assert!(evaluate_skin_matrices(&skeleton, None, 0.0).is_err());
    }

    #[test]
    fn deepest_reverse_order_rig_replays_without_recursion() -> EngineResult<()> {
        let skeleton = SkeletonAssetChunk {
            name: "chain".into(),
            joints: (0..MAX_SKELETON_JOINTS)
                .map(|i| SkeletonJoint {
                    parent: (i + 1 < MAX_SKELETON_JOINTS).then_some((i + 1) as u16),
                    local_translation: [1.0, 0.0, 0.0],
                    ..Default::default()
                })
                .collect(),
        };
        let bytes = encode_skeleton(&skeleton)?;
        let decoded = decode_skeleton(&bytes)?;
        let matrices = evaluate_skin_matrices(&decoded, None, 0.0)?;
        assert_eq!(matrices[0].w_axis.x, MAX_SKELETON_JOINTS as f32);
        assert_eq!(matrices, evaluate_skin_matrices(&skeleton, None, 0.0)?);
        Ok(())
    }

    fn sample_skeleton() -> SkeletonAssetChunk {
        SkeletonAssetChunk {
            name: "hero_rig".into(),
            joints: vec![
                SkeletonJoint {
                    name: "root".into(),
                    parent: None,
                    local_translation: [0.0, 1.0, 0.0],
                    local_rotation: [0.0, 0.0, 0.0, 1.0],
                    local_scale: [1.0, 1.0, 1.0],
                    inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -1.0, 0.0))
                        .to_cols_array(),
                },
                SkeletonJoint {
                    name: "arm".into(),
                    parent: Some(0),
                    local_translation: [0.5, 0.25, 0.0],
                    local_rotation: [0.0, 0.0, 0.0, 1.0],
                    local_scale: [1.0, 1.0, 1.0],
                    inverse_bind_matrix: Mat4::from_translation(Vec3::new(-0.5, -1.25, 0.0))
                        .to_cols_array(),
                },
            ],
        }
    }

    fn sample_clip() -> AnimationClipChunk {
        let q90 = Quat::from_rotation_z(core::f32::consts::FRAC_PI_2);
        AnimationClipChunk {
            name: "wave".into(),
            duration_sec: 1.0,
            channels: vec![JointAnimChannel {
                joint_index: 1,
                translation_times: vec![0.0, 1.0],
                translations: vec![[0.5, 0.25, 0.0], [0.5, 0.75, 0.0]],
                rotation_times: vec![0.0, 1.0],
                rotations: vec![[0.0, 0.0, 0.0, 1.0], [q90.x, q90.y, q90.z, q90.w]],
                scale_times: vec![],
                scales: vec![],
            }],
        }
    }

    #[test]
    fn skeleton_and_animation_round_trip_and_detect_bit_flips() {
        let skel = sample_skeleton();
        let bytes = encode_skeleton(&skel).expect("encode skeleton");
        assert_eq!(decode_skeleton(&bytes).expect("decode skeleton"), skel);
        for i in 0..bytes.len() {
            let mut corrupted = bytes.clone();
            corrupted[i] ^= 0x01;
            assert!(decode_skeleton(&corrupted).is_err(), "byte {i} accepted");
        }

        let clip = sample_clip();
        let abytes = encode_animation(&clip).expect("encode anim");
        assert_eq!(decode_animation(&abytes).expect("decode anim"), clip);
        for i in 0..abytes.len() {
            let mut corrupted = abytes.clone();
            corrupted[i] ^= 0x01;
            assert!(decode_animation(&corrupted).is_err(), "byte {i} accepted");
        }
    }

    #[test]
    fn skeleton_rejects_cycles_and_out_of_range_parents() {
        let mut cyc = sample_skeleton();
        cyc.joints[0].parent = Some(1);
        assert!(encode_skeleton(&cyc).is_err());

        let mut bad_p = sample_skeleton();
        bad_p.joints[1].parent = Some(99);
        assert!(encode_skeleton(&bad_p).is_err());
    }

    #[test]
    fn evaluate_skin_matrices_produces_identity_at_rest_and_finite_pose_in_motion() {
        let skel = sample_skeleton();
        let rest = evaluate_skin_matrices(&skel, None, 0.0).expect("rest pose");
        assert_eq!(rest.len(), 2);
        for m in &rest {
            let diff: f32 = m
                .to_cols_array()
                .iter()
                .zip(Mat4::IDENTITY.to_cols_array().iter())
                .map(|(a, b)| (a - b).abs())
                .sum();
            assert!(diff < 1e-4, "rest skin matrix drifted: {diff}");
        }

        let clip = sample_clip();
        let mid = evaluate_skin_matrices(&skel, Some(&clip), 0.5).expect("mid pose");
        assert!(mid.iter().all(|m| m.is_finite()));
        assert!(
            (mid[1] - Mat4::IDENTITY)
                .to_cols_array()
                .iter()
                .any(|v| v.abs() > 0.1)
        );
    }

    proptest! {
        #[test]
        fn animation_replays_and_rejects_corruption(
            value in -1000.0f32..1000.0, index in 0usize..4096, bit in 0u8..8
        ) {
            let mut clip = sample_clip();
            clip.channels[0].translations[0][0] = value;
            let mut bytes = encode_animation(&clip).expect("encode");
            let decoded = decode_animation(&bytes).expect("decode");
            prop_assert_eq!(encode_animation(&decoded).expect("replay"), &bytes[..]);
            let at = index % bytes.len();
            bytes[at] ^= 1 << bit;
            prop_assert!(decode_animation(&bytes).is_err());

            // Exercise the parser past the checksum with a validly sealed short body.
            let len = index % (bytes.len() - RIG_CHECKSUM_SIZE);
            bytes.truncate(len);
            let checksum = fnv1a_64(&bytes);
            bytes.extend_from_slice(&checksum.to_le_bytes());
            let _ = decode_animation(&bytes);
        }

        #[test]
        fn proptest_skeleton_round_trip(ty in -100.0f32..100.0f32, sx in 0.1f32..5.0f32) {
            let mut skel = sample_skeleton();
            skel.joints[0].local_translation[1] = ty;
            skel.joints[1].local_scale[0] = sx;
            let bytes = encode_skeleton(&skel).expect("encode");
            let decoded = decode_skeleton(&bytes).expect("decode");
            prop_assert_eq!(decoded, skel);
        }
    }

    #[test]
    fn ppan_v2_step_tracks_hold_and_switch_exactly() -> EngineResult<()> {
        let rig = SkeletonAssetChunk {
            name: "rig".into(),
            joints: vec![SkeletonJoint::default()],
        };
        let clip = AnimationClipChunk {
            name: "mix".into(),
            duration_sec: 2.0,
            channels: vec![JointAnimChannel {
                joint_index: 0,
                translation_times: vec![0., 1.],
                translations: vec![[0., 0., 0.], [4., 0., 0.]],
                rotation_times: vec![0., 1.],
                rotations: vec![[0., 0., 0., 1.], [0., 0., 1., 0.]],
                scale_times: vec![0., 1.],
                scales: vec![[1.; 3], [3.; 3]],
            }],
        };
        // Independent legacy wire fixture from its documented field sequence.
        let mut v1 = b"PPAN".to_vec();
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.extend_from_slice(&3u32.to_le_bytes());
        v1.extend_from_slice(b"mix");
        v1.extend_from_slice(&2f32.to_le_bytes());
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.extend_from_slice(&0u16.to_le_bytes());
        for track in [
            vec![0., 1., 0., 0., 0., 4., 0., 0.],
            vec![0., 1., 0., 0., 0., 1., 0., 0., 1., 0.],
            vec![0., 1., 1., 1., 1., 3., 3., 3.],
        ] {
            v1.extend_from_slice(&2u32.to_le_bytes());
            for value in track {
                v1.extend_from_slice(&f32::to_le_bytes(value));
            }
        }
        v1.extend_from_slice(&fnv1a_64(&v1).to_le_bytes());
        assert_eq!(encode_animation(&clip)?, v1);
        let linear = decode_animation_with_interpolation(&v1)?;
        assert_eq!(linear.clip, clip);
        assert!(!linear.has_step());
        let exact = AnimationClipWithInterpolation {
            clip,
            interpolation: vec![JointTrackInterpolation {
                translation: TrackInterpolation::Step,
                rotation: TrackInterpolation::Step,
                scale: TrackInterpolation::Linear,
            }],
        };
        let bytes = encode_animation_with_interpolation(&exact)?;
        assert_eq!(bytes.len(), v1.len() + 3);
        assert_eq!(decode_animation_with_interpolation(&bytes)?, exact);
        assert!(decode_animation(&bytes).is_err());
        for t in [0., 0.5, 0.9999] {
            let m = evaluate_skin_matrices_with_interpolation(&rig, &exact, t)?[0];
            let expected = Mat4::from_scale_rotation_translation(
                Vec3::splat(1. + 2. * t),
                Quat::IDENTITY,
                Vec3::ZERO,
            );
            assert!(
                (m - expected)
                    .to_cols_array()
                    .iter()
                    .all(|v| v.abs() < 1e-5)
            );
        }
        let expected = Mat4::from_scale_rotation_translation(
            Vec3::splat(3.),
            Quat::from_xyzw(0., 0., 1., 0.),
            Vec3::new(4., 0., 0.),
        );
        for t in [1., 1.5] {
            let m = evaluate_skin_matrices_with_interpolation(&rig, &exact, t)?[0];
            assert!(
                (m - expected)
                    .to_cols_array()
                    .iter()
                    .all(|v| v.abs() < 1e-5)
            );
        }
        let mut stepped_scale = exact.clone();
        stepped_scale.interpolation[0].scale = TrackInterpolation::Step;
        assert_eq!(
            evaluate_skin_matrices_with_interpolation(&rig, &stepped_scale, 0.5)?[0],
            Mat4::IDENTITY
        );
        let mut bad = bytes.clone();
        let tag = 8 + 4 + 3 + 4 + 4 + 2;
        bad[tag] = 7;
        assert!(decode_animation_with_interpolation(&bad).is_err());
        let end = bad.len() - RIG_CHECKSUM_SIZE;
        let checksum = fnv1a_64(&bad[..end]);
        bad[end..].copy_from_slice(&checksum.to_le_bytes());
        assert!(decode_animation_with_interpolation(&bad).is_err());
        let mut bad_binding = exact.clone();
        bad_binding.clip.channels[0].joint_index = 1;
        assert!(evaluate_skin_matrices_with_interpolation(&rig, &bad_binding, 0.5).is_err());
        let mut invalid = exact;
        invalid.clip.channels[0].translation_times[1] = 0.;
        assert!(encode_animation_with_interpolation(&invalid).is_err());
        Ok(())
    }
}
