//! Asynchronous multiplayer trace primitives: snapshot interpolation with shortest-angle
//! yaw wrap, keyed state deltas, 5-second bloodstain recorder/player, English floor messages,
//! and an in-memory trace hub.

use std::collections::{BTreeMap, VecDeque};
use std::f32::consts::{PI, TAU};

use pp_base::{DVec3, EngineError, EngineResult};
use serde::{Deserialize, Serialize};

use crate::state::dvec3_serde;

/// Canonical bloodstain sampling rate in hertz.
pub const BLOODSTAIN_SAMPLE_HZ: f64 = 15.0;
/// Canonical bloodstain rolling capture window in seconds.
pub const BLOODSTAIN_WINDOW_SECS: f64 = 5.0;
/// Maximum frames retained for a 5-second @ 15 Hz bloodstain recording.
pub const BLOODSTAIN_MAX_FRAMES: usize = 75;

/// English floor message templates containing a single `{word}` placeholder.
pub const FLOOR_MESSAGE_TEMPLATES: &[&str] = &[
    "{word} ahead",
    "Try {word}",
    "Be wary of {word}",
    "Praise the {word}!",
    "Time for {word}",
    "{word} required ahead",
];

/// English floor message vocabulary entries.
pub const FLOOR_MESSAGE_WORDS: &[&str] = &[
    "ambush",
    "treasure",
    "grace",
    "cliff",
    "boss",
    "shortcut",
    "item",
    "hidden path",
    "fire",
    "patience",
];

/// Wraps an angle in radians into `[-PI, PI]`.
#[inline]
pub fn wrap_angle_pi(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    (angle + PI).rem_euclid(TAU) - PI
}

/// Interpolates between two yaw angles in radians along the shortest arc.
#[inline]
pub fn lerp_angle_shortest(a: f32, b: f32, t: f32) -> f32 {
    let diff = wrap_angle_pi(b - a);
    wrap_angle_pi(a + diff * t)
}

/// Quantized/networked entity transform sample.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EntitySnapshot {
    pub id: u64,
    #[serde(with = "dvec3_serde")]
    pub position: DVec3,
    pub yaw: f32,
}

/// Timestamped batch of entity snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotFrame {
    pub time: f64,
    pub entities: BTreeMap<u64, EntitySnapshot>,
}

/// Buffered snapshot interpolator using linear `f64` position and shortest-angle yaw wrap.
#[derive(Debug, Clone)]
pub struct SnapshotInterpolator {
    buffer: VecDeque<SnapshotFrame>,
    max_frames: usize,
    interpolation_delay: f64,
}

impl SnapshotInterpolator {
    /// Creates an interpolator with the given playout delay and frame capacity.
    pub fn new(interpolation_delay: f64, max_frames: usize) -> EngineResult<Self> {
        if !interpolation_delay.is_finite() || interpolation_delay < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "interpolation_delay must be finite and non-negative, got {interpolation_delay}"
            )));
        }
        if max_frames == 0 {
            return Err(EngineError::InvalidArgument(
                "max_frames must be greater than zero".to_owned(),
            ));
        }
        let mut buffer = VecDeque::new();
        buffer
            .try_reserve_exact(max_frames)
            .map_err(|_| EngineError::OutOfCapacity("snapshot capacity overflow".into()))?;
        Ok(Self {
            buffer,
            max_frames,
            interpolation_delay,
        })
    }

    /// Pushes a timestamped snapshot frame, preserving chronological order.
    pub fn push(&mut self, time: f64, entities: impl IntoIterator<Item = EntitySnapshot>) {
        if !time.is_finite() {
            return;
        }
        let mut map = BTreeMap::new();
        for snap in entities {
            // Reject the entire frame so a malformed update cannot replace a valid one.
            if !snap.position.is_finite() || !snap.yaw.is_finite() {
                return;
            }
            map.insert(snap.id, snap);
        }
        let frame = SnapshotFrame {
            time,
            entities: map,
        };

        if let Some(pos) = self
            .buffer
            .iter()
            .position(|f| (f.time - time).abs() <= 1e-12)
        {
            self.buffer[pos] = frame;
            return;
        }

        let mut insert_idx = self
            .buffer
            .iter()
            .position(|f| f.time > time)
            .unwrap_or(self.buffer.len());
        if self.buffer.len() == self.max_frames {
            if insert_idx == 0 {
                return;
            }
            self.buffer.pop_front();
            insert_idx -= 1;
        }
        self.buffer.insert(insert_idx, frame);
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Interpolates a single entity's snapshot at `render_time - interpolation_delay`.
    pub fn sample_entity(&self, entity_id: u64, render_time: f64) -> Option<EntitySnapshot> {
        if self.buffer.is_empty() || !render_time.is_finite() {
            return None;
        }
        let target_time = render_time - self.interpolation_delay;

        let mut before: Option<(f64, EntitySnapshot)> = None;
        let mut after: Option<(f64, EntitySnapshot)> = None;

        for frame in &self.buffer {
            let Some(&snap) = frame.entities.get(&entity_id) else {
                continue;
            };
            if frame.time <= target_time {
                before = Some((frame.time, snap));
            } else {
                after = Some((frame.time, snap));
                break;
            }
        }

        match (before, after) {
            (Some((t0, s0)), Some((t1, s1))) => {
                let span = t1 - t0;
                let t = if span > 1e-12 {
                    ((target_time - t0) / span).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                Some(EntitySnapshot {
                    id: entity_id,
                    position: s0.position.lerp(s1.position, t),
                    yaw: lerp_angle_shortest(s0.yaw, s1.yaw, t as f32),
                })
            }
            (Some((_, s0)), None) => Some(s0),
            (None, Some((_, s1))) => Some(s1),
            (None, None) => None,
        }
    }

    /// Interpolates all entities present in the buffer at `render_time`.
    pub fn sample_all(&self, render_time: f64) -> Vec<EntitySnapshot> {
        let mut ids = std::collections::BTreeSet::new();
        for frame in &self.buffer {
            ids.extend(frame.entities.keys().copied());
        }
        ids.into_iter()
            .filter_map(|id| self.sample_entity(id, render_time))
            .collect()
    }
}

/// Compact keyed delta between two string state maps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateDelta {
    pub set: BTreeMap<String, String>,
    pub removed: Vec<String>,
}

impl StateDelta {
    /// Returns `true` when there are no added, modified, or removed entries.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.set.is_empty() && self.removed.is_empty()
    }
}

/// Computes the minimal delta transforming `prev` into `next`.
pub fn diff_state(prev: &BTreeMap<String, String>, next: &BTreeMap<String, String>) -> StateDelta {
    let mut set = BTreeMap::new();
    let mut removed = Vec::new();

    for (key, value) in next {
        if prev.get(key) != Some(value) {
            set.insert(key.clone(), value.clone());
        }
    }
    for key in prev.keys() {
        if !next.contains_key(key) {
            removed.push(key.clone());
        }
    }

    StateDelta { set, removed }
}

/// Applies a [`StateDelta`] in-place to `state`.
pub fn apply_delta(state: &mut BTreeMap<String, String>, delta: &StateDelta) {
    for key in &delta.removed {
        state.remove(key);
    }
    for (key, value) in &delta.set {
        state.insert(key.clone(), value.clone());
    }
}

/// Single recorded frame inside a player death bloodstain trace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BloodstainFrame {
    pub time: f64,
    #[serde(with = "dvec3_serde")]
    pub position: DVec3,
    pub yaw: f32,
    pub action: String,
}

/// Completed bloodstain phantom replay sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BloodstainTrace {
    pub id: u64,
    pub author: String,
    pub frames: Vec<BloodstainFrame>,
}

impl BloodstainTrace {
    /// Returns the final recorded position where the phantom died.
    pub fn death_position(&self) -> Option<DVec3> {
        self.frames.last().map(|f| f.position)
    }

    /// Total duration of the trace in seconds.
    pub fn duration(&self) -> f64 {
        match (self.frames.first(), self.frames.last()) {
            (Some(first), Some(last)) => (last.time - first.time).max(0.0),
            _ => 0.0,
        }
    }
}

/// Rolling ring-buffer recorder capturing the trailing 5 seconds @ 15 Hz before death.
#[derive(Debug, Clone)]
pub struct BloodstainRecorder {
    frames: VecDeque<BloodstainFrame>,
    window_secs: f64,
    sample_interval: f64,
    max_frames: usize,
    last_sample_time: Option<f64>,
}

impl Default for BloodstainRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl BloodstainRecorder {
    /// Creates a recorder configured for the canonical 5-second @ 15 Hz window.
    pub fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(BLOODSTAIN_MAX_FRAMES),
            window_secs: BLOODSTAIN_WINDOW_SECS,
            sample_interval: 1.0 / BLOODSTAIN_SAMPLE_HZ,
            max_frames: BLOODSTAIN_MAX_FRAMES,
            last_sample_time: None,
        }
    }

    /// Creates a recorder with custom rolling window length and sample frequency.
    pub fn with_config(window_secs: f64, sample_hz: f64) -> EngineResult<Self> {
        if !window_secs.is_finite() || window_secs <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "bloodstain window_secs must be finite and positive, got {window_secs}"
            )));
        }
        if !sample_hz.is_finite() || sample_hz <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "bloodstain sample_hz must be finite and positive, got {sample_hz}"
            )));
        }
        let max_frames = (window_secs * sample_hz).ceil().max(1.0) as usize;
        if !(1.0 / sample_hz).is_finite() {
            return Err(EngineError::InvalidArgument(
                "trace sample interval overflow".into(),
            ));
        }
        let mut frames = VecDeque::new();
        frames
            .try_reserve_exact(max_frames)
            .map_err(|_| EngineError::OutOfCapacity("trace capacity overflow".into()))?;
        Ok(Self {
            frames,
            window_secs,
            sample_interval: 1.0 / sample_hz,
            max_frames,
            last_sample_time: None,
        })
    }

    /// Records a frame if at least one sampling interval has elapsed since the previous capture.
    ///
    /// Returns `true` when the frame was accepted into the rolling buffer.
    pub fn record(
        &mut self,
        time: f64,
        position: DVec3,
        yaw: f32,
        action: impl Into<String>,
    ) -> bool {
        if !time.is_finite() || !position.is_finite() || !yaw.is_finite() {
            return false;
        }
        if let Some(last) = self.last_sample_time
            && time + 1e-9 < last + self.sample_interval
        {
            return false;
        }

        self.last_sample_time = Some(time);
        if self.frames.len() == self.max_frames {
            self.frames.pop_front();
        }
        self.frames.push_back(BloodstainFrame {
            time,
            position,
            yaw: wrap_angle_pi(yaw),
            action: action.into(),
        });

        let cutoff = time - self.window_secs;
        while let Some(front) = self.frames.front() {
            if front.time < cutoff - 1e-9 {
                self.frames.pop_front();
            } else {
                break;
            }
        }
        true
    }

    /// Exports the captured rolling window into a normalized [`BloodstainTrace`] starting at `t = 0`.
    pub fn finalize_trace(&self, id: u64, author: impl Into<String>) -> BloodstainTrace {
        let base_time = self.frames.front().map(|f| f.time).unwrap_or(0.0);
        let frames = self
            .frames
            .iter()
            .map(|f| BloodstainFrame {
                time: (f.time - base_time).max(0.0),
                position: f.position,
                yaw: f.yaw,
                action: f.action.clone(),
            })
            .collect();
        BloodstainTrace {
            id,
            author: author.into(),
            frames,
        }
    }

    #[inline]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Clears all buffered frames and resets the sampling clock.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.last_sample_time = None;
    }
}

/// Interpolating playback cursor for a [`BloodstainTrace`].
#[derive(Debug, Clone)]
pub struct BloodstainPlayer {
    trace: BloodstainTrace,
    elapsed: f64,
    looping: bool,
}

impl BloodstainPlayer {
    /// Creates a player starting at `t = 0`.
    pub fn new(trace: BloodstainTrace) -> Self {
        Self {
            trace,
            elapsed: 0.0,
            looping: false,
        }
    }

    /// Enables or disables automatic replay looping.
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// Rewinds playback to the beginning.
    pub fn reset(&mut self) {
        self.elapsed = 0.0;
    }

    /// Returns `true` when non-looping playback has reached the end of the trace.
    pub fn is_finished(&self) -> bool {
        !self.looping && self.elapsed >= self.trace.duration()
    }

    /// Advances playback by `dt` seconds and returns the interpolated frame.
    pub fn advance(&mut self, dt: f64) -> Option<BloodstainFrame> {
        if dt.is_finite() && dt > 0.0 {
            let duration = self.trace.duration();
            self.elapsed += dt;
            if self.looping && duration > 0.0 {
                self.elapsed %= duration;
            } else if self.elapsed > duration {
                self.elapsed = duration;
            }
        }
        self.sample_at(self.elapsed)
    }

    /// Samples an interpolated frame at `elapsed` seconds relative to the first frame.
    pub fn sample_at(&self, elapsed: f64) -> Option<BloodstainFrame> {
        let first = self.trace.frames.first()?;
        if self.trace.frames.len() == 1 {
            return Some(first.clone());
        }
        let target_time = first.time + elapsed.max(0.0);
        let last = self.trace.frames.last()?;
        if target_time >= last.time {
            return Some(last.clone());
        }

        for pair in self.trace.frames.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            if target_time >= a.time && target_time <= b.time {
                let span = b.time - a.time;
                let t = if span > 1e-12 {
                    ((target_time - a.time) / span).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return Some(BloodstainFrame {
                    time: target_time,
                    position: a.position.lerp(b.position, t),
                    yaw: lerp_angle_shortest(a.yaw, b.yaw, t as f32),
                    action: a.action.clone(),
                });
            }
        }
        Some(last.clone())
    }
}

/// Asynchronous player floor message composed from template and vocabulary indices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FloorMessage {
    pub id: u64,
    pub author: String,
    #[serde(with = "dvec3_serde")]
    pub position: DVec3,
    pub template_index: usize,
    pub word_index: usize,
    pub appraisals: i64,
}

/// Formats a [`FloorMessage`] into localized display text.
///
/// Currently supports English locales (`"en"`, `"en-US"`, `"en-GB"`, etc.).
pub fn format_message(msg: &FloorMessage, locale: &str) -> EngineResult<String> {
    let norm = locale.trim().to_ascii_lowercase();
    if norm != "en" && !norm.starts_with("en-") && !norm.starts_with("en_") {
        return Err(EngineError::InvalidArgument(format!(
            "unsupported floor message locale '{locale}'"
        )));
    }
    let template = FLOOR_MESSAGE_TEMPLATES
        .get(msg.template_index)
        .ok_or_else(|| {
            EngineError::InvalidArgument(format!(
                "invalid floor message template index {}",
                msg.template_index
            ))
        })?;
    let word = FLOOR_MESSAGE_WORDS.get(msg.word_index).ok_or_else(|| {
        EngineError::InvalidArgument(format!(
            "invalid floor message word index {}",
            msg.word_index
        ))
    })?;
    Ok(template.replace("{word}", word))
}

/// Nearest interactable async trace entry within range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NearestInteractable {
    Bloodstain { id: u64, distance: f64 },
    Message { id: u64, distance: f64 },
}

/// In-memory hub storing asynchronous bloodstains and floor messages.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AsyncTraceHub {
    bloodstains: BTreeMap<u64, BloodstainTrace>,
    messages: BTreeMap<u64, FloorMessage>,
    next_id: u64,
}

impl AsyncTraceHub {
    /// Creates an empty trace hub.
    pub fn new() -> Self {
        Self {
            bloodstains: BTreeMap::new(),
            messages: BTreeMap::new(),
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Inserts a bloodstain trace (assigning a unique hub ID) and returns its ID.
    pub fn add_bloodstain(&mut self, mut trace: BloodstainTrace) -> u64 {
        let id = self.alloc_id();
        trace.id = id;
        self.bloodstains.insert(id, trace);
        id
    }

    pub fn get_bloodstain(&self, id: u64) -> Option<&BloodstainTrace> {
        self.bloodstains.get(&id)
    }

    pub fn bloodstains(&self) -> impl Iterator<Item = &BloodstainTrace> {
        self.bloodstains.values()
    }

    /// Creates and stores a validated floor message, returning its hub ID.
    pub fn add_message(
        &mut self,
        author: impl Into<String>,
        position: DVec3,
        template_index: usize,
        word_index: usize,
    ) -> EngineResult<u64> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "floor message position must be finite".to_owned(),
            ));
        }
        if template_index >= FLOOR_MESSAGE_TEMPLATES.len() {
            return Err(EngineError::InvalidArgument(format!(
                "invalid floor message template index {template_index}"
            )));
        }
        if word_index >= FLOOR_MESSAGE_WORDS.len() {
            return Err(EngineError::InvalidArgument(format!(
                "invalid floor message word index {word_index}"
            )));
        }
        let id = self.alloc_id();
        self.messages.insert(
            id,
            FloorMessage {
                id,
                author: author.into(),
                position,
                template_index,
                word_index,
                appraisals: 0,
            },
        );
        Ok(id)
    }

    pub fn get_message(&self, id: u64) -> Option<&FloorMessage> {
        self.messages.get(&id)
    }

    pub fn messages(&self) -> impl Iterator<Item = &FloorMessage> {
        self.messages.values()
    }

    /// Adjusts a message's appraisal score using saturating arithmetic.
    pub fn appraise(&mut self, message_id: u64, delta: i64) -> EngineResult<i64> {
        let msg = self
            .messages
            .get_mut(&message_id)
            .ok_or_else(|| EngineError::NotFound(format!("floor message {message_id}")))?;
        msg.appraisals = msg.appraisals.saturating_add(delta);
        Ok(msg.appraisals)
    }

    /// Finds the closest bloodstain or floor message within `max_distance` of `position`.
    pub fn find_nearest_interactable(
        &self,
        position: DVec3,
        max_distance: f64,
    ) -> Option<NearestInteractable> {
        if !position.is_finite() || !max_distance.is_finite() || max_distance < 0.0 {
            return None;
        }
        let mut best: Option<(f64, NearestInteractable)> = None;

        for trace in self.bloodstains.values() {
            let Some(pos) = trace.death_position() else {
                continue;
            };
            let dist = pos.distance(position);
            if dist <= max_distance && best.is_none_or(|(b, _)| dist < b) {
                best = Some((
                    dist,
                    NearestInteractable::Bloodstain {
                        id: trace.id,
                        distance: dist,
                    },
                ));
            }
        }

        for msg in self.messages.values() {
            let dist = msg.position.distance(position);
            if dist <= max_distance && best.is_none_or(|(b, _)| dist < b) {
                best = Some((
                    dist,
                    NearestInteractable::Message {
                        id: msg.id,
                        distance: dist,
                    },
                ));
            }
        }

        best.map(|(_, item)| item)
    }

    /// Serializes the hub to JSON.
    pub fn serialize(&self) -> EngineResult<String> {
        serde_json::to_string(self).map_err(|err| {
            EngineError::Internal(format!("failed to serialize async trace hub: {err}"))
        })
    }

    /// Deserializes a hub from JSON.
    pub fn deserialize(json: &str) -> EngineResult<Self> {
        serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to deserialize async trace hub: {err}"))
        })
    }
}
