//! Safe, bounded host bridge for script logging, events, and ECS transforms.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;

use pp_base::{DVec3, EngineError, EngineResult, Vec3, WorldTransform};
use pp_ecs::{EntityId, LocalTransform, World};

use crate::config::{ScriptId, ScriptValue};

/// Default maximum number of buffered script events before rejecting new ones.
pub const DEFAULT_MAX_EVENTS: usize = 4096;

/// Default maximum number of buffered script log entries before rotating old ones.
pub const DEFAULT_MAX_LOGS: usize = 4096;

/// Default maximum number of buffered entity commands before rejecting new ones.
pub const DEFAULT_MAX_COMMANDS: usize = 4096;

/// Default maximum number of persistent boolean world flags exposed to scripts.
pub const DEFAULT_MAX_WORLD_FLAGS: usize = 4096;

/// Default maximum number of buffered animation trigger commands.
pub const DEFAULT_MAX_ANIM_TRIGGERS: usize = 4096;

/// Default maximum number of buffered audio cue commands.
pub const DEFAULT_MAX_AUDIO_CUES: usize = 4096;

/// Default maximum number of buffered camera commands.
pub const DEFAULT_MAX_CAMERA_COMMANDS: usize = 1024;

/// Maximum byte length allowed for world flag, animation trigger, or audio cue keys.
const MAX_BRIDGE_KEY_LEN: usize = 128;

/// Severity level attached to a script log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScriptLogLevel {
    /// Fine-grained diagnostic message.
    Debug,
    /// Informational message.
    Info,
    /// Non-fatal warning message.
    Warn,
    /// Error message emitted by script code.
    Error,
}

impl ScriptLogLevel {
    /// Parses a level name case-insensitively.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" | "err" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Log entry captured from a sandboxed script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptLogEntry {
    /// Script that emitted this entry.
    pub source: ScriptId,
    /// Severity level of the entry.
    pub level: ScriptLogLevel,
    /// Log message text.
    pub message: String,
}

/// Event emitted by a sandboxed script for consumption by host systems.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptEvent {
    /// Script that emitted this event.
    pub source: ScriptId,
    /// Logical event name.
    pub name: String,
    /// Optional event payload value.
    pub payload: ScriptValue,
}

/// Deferred ECS entity command emitted by a sandboxed script.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityCommand {
    /// Replaces an entity's local-space translation.
    SetPosition {
        /// Target entity handle.
        entity: EntityId,
        /// New double-precision local position.
        position: DVec3,
    },
    /// Adds a delta vector to an entity's local-space translation.
    Translate {
        /// Target entity handle.
        entity: EntityId,
        /// Translation offset in double precision.
        delta: DVec3,
    },
    /// Replaces an entity's full local-space transform.
    SetTransform {
        /// Target entity handle.
        entity: EntityId,
        /// New local transform.
        transform: WorldTransform,
    },
    /// Spawns a new entity initialized with a local transform at `position`.
    Spawn {
        /// Host-defined spawn tag or archetype label.
        tag: String,
        /// Initial double-precision world position.
        position: DVec3,
    },
    /// Despawns an existing entity if still alive.
    Despawn {
        /// Target entity handle.
        entity: EntityId,
    },
}

/// Raycast hit returned to sandboxed scripts from the host physics callback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptRaycastHit {
    /// Packed `EntityId::to_raw()` handle of the hit entity (or `0` for terrain).
    pub hit_entity_raw: u64,
    /// Distance along the normalized ray to the impact point.
    pub distance: f32,
    /// Double-precision world-space impact position.
    pub point: DVec3,
    /// Outward surface normal at the impact point.
    pub normal: Vec3,
}

type RaycastFn = dyn Fn(DVec3, Vec3, f32) -> Option<ScriptRaycastHit> + Send + Sync;

/// Thread-safe physics raycast adapter registered by the host application.
#[derive(Clone)]
pub struct ScriptRaycastHandler(Arc<RaycastFn>);

impl ScriptRaycastHandler {
    /// Wraps a raycast closure receiving `(origin, normalized_direction, max_distance)`.
    pub fn new(
        f: impl Fn(DVec3, Vec3, f32) -> Option<ScriptRaycastHit> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(f))
    }

    /// Invokes the underlying raycast callback.
    #[inline]
    pub fn call(
        &self,
        origin: DVec3,
        direction: Vec3,
        max_distance: f32,
    ) -> Option<ScriptRaycastHit> {
        (self.0)(origin, direction, max_distance)
    }
}

impl fmt::Debug for ScriptRaycastHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ScriptRaycastHandler(..)")
    }
}

/// Deferred animation trigger emitted by a sandboxed script.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimTriggerCommand {
    /// Script that requested the animation trigger.
    pub source: ScriptId,
    /// Target entity handle.
    pub entity: EntityId,
    /// Trigger or state-machine event name.
    pub trigger: String,
    /// Cross-fade duration in seconds (`>= 0.0`).
    pub blend_sec: f32,
}

/// Deferred spatial or non-spatial audio cue emitted by a sandboxed script.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioCueCommand {
    /// Script that requested the audio cue.
    pub source: ScriptId,
    /// Logical audio cue identifier.
    pub cue_id: String,
    /// Optional double-precision 3D emitter position (`None` for 2D/UI cues).
    pub position: Option<DVec3>,
    /// Linear playback gain (`>= 0.0`).
    pub gain: f32,
    /// Playback pitch ratio (`> 0.0`).
    pub pitch: f32,
}

/// Read-only camera snapshot exposed to sandboxed scripts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptCameraState {
    /// World-space camera origin in double precision.
    pub position: DVec3,
    /// Camera forward direction vector.
    pub forward: Vec3,
    /// Vertical field of view in degrees.
    pub fov_deg: f32,
}

impl Default for ScriptCameraState {
    #[inline]
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            forward: Vec3::NEG_Z,
            fov_deg: 60.0,
        }
    }
}

/// Deferred camera directive emitted by a sandboxed script.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CameraCommand {
    /// Applies a decaying camera shake impulse.
    Shake {
        /// Normalized shake amplitude (`>= 0.0`).
        intensity: f32,
        /// Duration of the shake impulse in seconds (`>= 0.0`).
        duration_sec: f32,
    },
    /// Updates the camera vertical field of view in degrees (`10.0..=150.0`).
    SetFov {
        /// Target vertical field of view in degrees.
        fov_deg: f32,
    },
    /// Requests blending the camera toward a world-space focus point.
    FocusTarget {
        /// Double-precision focus target position.
        position: DVec3,
        /// Blend duration in seconds (`>= 0.0`).
        blend_sec: f32,
    },
}

/// Bounded bridge collecting script outputs and serving read-only snapshots.
#[derive(Debug, Clone)]
pub struct ScriptHost {
    events: VecDeque<ScriptEvent>,
    max_events: usize,
    logs: VecDeque<ScriptLogEntry>,
    max_logs: usize,
    dropped_logs: u64,
    commands: VecDeque<EntityCommand>,
    max_commands: usize,
    transforms: HashMap<EntityId, WorldTransform>,
    raycast_handler: Option<ScriptRaycastHandler>,
    world_flags: BTreeMap<String, bool>,
    flag_mutations: VecDeque<(String, bool)>,
    anim_triggers: VecDeque<AnimTriggerCommand>,
    audio_cues: VecDeque<AudioCueCommand>,
    camera_state: ScriptCameraState,
    camera_commands: VecDeque<CameraCommand>,
}

/// Native initializer savepoint. Only gameplay effects can change during this
/// synchronous invocation; diagnostics and read-only queries are not rolled back.
#[cfg(feature = "luau")]
pub(crate) struct InitEffectSavepoint {
    events_len: usize,
    commands_len: usize,
    anim_triggers_len: usize,
    audio_cues_len: usize,
    camera_commands_len: usize,
    world_flags: BTreeMap<String, bool>,
    flag_mutations: VecDeque<(String, bool)>,
}

impl Default for ScriptHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptHost {
    /// Creates a new host bridge with default queue bounds.
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_EVENTS, DEFAULT_MAX_LOGS, DEFAULT_MAX_COMMANDS)
    }

    /// Creates a new host bridge with explicit buffer capacities.
    pub fn with_limits(max_events: usize, max_logs: usize, max_commands: usize) -> Self {
        Self {
            events: VecDeque::new(),
            max_events,
            logs: VecDeque::new(),
            max_logs,
            dropped_logs: 0,
            commands: VecDeque::new(),
            max_commands,
            transforms: HashMap::new(),
            raycast_handler: None,
            world_flags: BTreeMap::new(),
            flag_mutations: VecDeque::new(),
            anim_triggers: VecDeque::new(),
            audio_cues: VecDeque::new(),
            camera_state: ScriptCameraState::default(),
            camera_commands: VecDeque::new(),
        }
    }

    /// Captures pending gameplay effects before a single native initializer.
    /// Append/reject queues need only lengths. The bounded flag map and mutation
    /// FIFO need their exact previous contents because writes can overwrite keys
    /// and evict oldest mutations. No world snapshots or diagnostic logs are copied.
    #[cfg(feature = "luau")]
    pub(crate) fn init_effect_savepoint(&self) -> InitEffectSavepoint {
        InitEffectSavepoint {
            events_len: self.events.len(),
            commands_len: self.commands.len(),
            anim_triggers_len: self.anim_triggers.len(),
            audio_cues_len: self.audio_cues.len(),
            camera_commands_len: self.camera_commands.len(),
            world_flags: self.world_flags.clone(),
            flag_mutations: self.flag_mutations.clone(),
        }
    }

    /// Restores exactly the gameplay effects preceding a failed initializer.
    #[cfg(feature = "luau")]
    pub(crate) fn rollback_init_effects(&mut self, savepoint: InitEffectSavepoint) {
        self.events.truncate(savepoint.events_len);
        self.commands.truncate(savepoint.commands_len);
        self.anim_triggers.truncate(savepoint.anim_triggers_len);
        self.audio_cues.truncate(savepoint.audio_cues_len);
        self.camera_commands.truncate(savepoint.camera_commands_len);
        self.world_flags = savepoint.world_flags;
        self.flag_mutations = savepoint.flag_mutations;
    }

    /// Enqueues an event emitted by a script, rejecting it if the queue is full.
    pub fn push_event(&mut self, event: ScriptEvent) -> EngineResult<()> {
        if self.events.len() >= self.max_events {
            return Err(EngineError::OutOfCapacity(format!(
                "script event queue reached limit of {}",
                self.max_events
            )));
        }
        self.events.push_back(event);
        Ok(())
    }

    /// Buffers a log entry, evicting the oldest entry if the ring cap is reached.
    pub fn push_log(&mut self, entry: ScriptLogEntry) {
        if self.max_logs == 0 {
            self.dropped_logs = self.dropped_logs.saturating_add(1);
            return;
        }
        if self.logs.len() >= self.max_logs {
            let _ = self.logs.pop_front();
            self.dropped_logs = self.dropped_logs.saturating_add(1);
        }
        self.logs.push_back(entry);
    }

    /// Enqueues a deferred entity transform command, rejecting it if the queue is full.
    pub fn push_command(&mut self, command: EntityCommand) -> EngineResult<()> {
        if self.commands.len() >= self.max_commands {
            return Err(EngineError::OutOfCapacity(format!(
                "script entity command queue reached limit of {}",
                self.max_commands
            )));
        }
        self.commands.push_back(command);
        Ok(())
    }

    /// Returns the total number of oldest log entries evicted due to capacity limits.
    #[inline]
    pub const fn dropped_logs(&self) -> u64 {
        self.dropped_logs
    }

    /// Drains and returns all queued script events in FIFO order.
    pub fn drain_events(&mut self) -> Vec<ScriptEvent> {
        self.events.drain(..).collect()
    }

    /// Drains and returns all buffered script log entries in FIFO order.
    pub fn drain_logs(&mut self) -> Vec<ScriptLogEntry> {
        self.logs.drain(..).collect()
    }

    /// Drains and returns all queued entity commands in FIFO order.
    pub fn drain_commands(&mut self) -> Vec<EntityCommand> {
        self.commands.drain(..).collect()
    }

    /// Publishes or updates the read-only transform snapshot for `entity`.
    pub fn sync_entity_transform(&mut self, entity: EntityId, transform: WorldTransform) {
        self.transforms.insert(entity, transform);
    }

    /// Removes `entity` from the read-only transform snapshot.
    pub fn remove_entity_transform(&mut self, entity: EntityId) -> Option<WorldTransform> {
        self.transforms.remove(&entity)
    }

    /// Clears all cached entity transform snapshots.
    pub fn clear_entity_transforms(&mut self) {
        self.transforms.clear();
    }

    /// Returns the cached read-only transform snapshot for `entity`, if present.
    #[inline]
    pub fn get_entity_transform(&self, entity: EntityId) -> Option<WorldTransform> {
        self.transforms.get(&entity).copied()
    }

    /// Replaces the read-only transform snapshot with all [`LocalTransform`] entries in `world`.
    pub fn sync_from_world(&mut self, world: &World) {
        self.transforms.clear();
        for (entity, local) in world.query::<LocalTransform>() {
            self.transforms.insert(entity, local.0);
        }
    }

    /// Returns `true` if `entity` is currently present in the host snapshot.
    #[inline]
    pub fn entity_exists(&self, entity: EntityId) -> bool {
        self.transforms.contains_key(&entity)
    }

    /// Installs or clears the physics raycast callback used by scripts.
    pub fn set_raycast_handler(&mut self, handler: Option<ScriptRaycastHandler>) {
        self.raycast_handler = handler;
    }

    /// Clones the currently installed raycast handler so callers can drop locks before invoking it.
    #[inline]
    pub fn raycast_handler(&self) -> Option<ScriptRaycastHandler> {
        self.raycast_handler.clone()
    }

    /// Validates ray parameters and dispatches through the installed raycast handler.
    pub fn raycast(
        &self,
        origin: DVec3,
        direction: Vec3,
        max_distance: f32,
    ) -> EngineResult<Option<ScriptRaycastHit>> {
        let dir = validate_ray(origin, direction, max_distance)?;
        Ok(self
            .raycast_handler
            .as_ref()
            .and_then(|handler| handler.call(origin, dir, max_distance)))
    }

    /// Sets a boolean world flag, optionally recording the change in the mutation queue.
    pub fn set_world_flag(
        &mut self,
        key: impl Into<String>,
        value: bool,
        record_mutation: bool,
    ) -> EngineResult<()> {
        let key = validate_bridge_key(key.into(), "world flag")?;
        if !self.world_flags.contains_key(&key) && self.world_flags.len() >= DEFAULT_MAX_WORLD_FLAGS
        {
            return Err(EngineError::OutOfCapacity(format!(
                "world flag table reached limit of {DEFAULT_MAX_WORLD_FLAGS}"
            )));
        }
        self.world_flags.insert(key.clone(), value);
        if record_mutation {
            if self.flag_mutations.len() >= DEFAULT_MAX_WORLD_FLAGS {
                let _ = self.flag_mutations.pop_front();
            }
            self.flag_mutations.push_back((key, value));
        }
        Ok(())
    }

    /// Reads a boolean world flag, returning `false` when unset.
    #[inline]
    pub fn get_world_flag(&self, key: &str) -> bool {
        self.world_flags.get(key).copied().unwrap_or(false)
    }

    /// Returns a read-only view of all currently stored world flags.
    #[inline]
    pub fn world_flags(&self) -> &BTreeMap<String, bool> {
        &self.world_flags
    }

    /// Drains all script-originated `(flag, value)` mutations in FIFO order.
    pub fn drain_flag_mutations(&mut self) -> Vec<(String, bool)> {
        self.flag_mutations.drain(..).collect()
    }

    /// Enqueues a validated animation trigger command.
    pub fn push_anim_trigger(&mut self, cmd: AnimTriggerCommand) -> EngineResult<()> {
        let _ = validate_bridge_key(cmd.trigger.clone(), "anim trigger")?;
        if !cmd.blend_sec.is_finite() || cmd.blend_sec < 0.0 {
            return Err(EngineError::InvalidArgument(
                "anim trigger blend_sec must be finite and >= 0".to_owned(),
            ));
        }
        if self.anim_triggers.len() >= DEFAULT_MAX_ANIM_TRIGGERS {
            return Err(EngineError::OutOfCapacity(format!(
                "anim trigger queue reached limit of {DEFAULT_MAX_ANIM_TRIGGERS}"
            )));
        }
        self.anim_triggers.push_back(cmd);
        Ok(())
    }

    /// Drains queued animation trigger commands in FIFO order.
    pub fn drain_anim_triggers(&mut self) -> Vec<AnimTriggerCommand> {
        self.anim_triggers.drain(..).collect()
    }

    /// Enqueues a validated audio cue command.
    pub fn push_audio_cue(&mut self, cmd: AudioCueCommand) -> EngineResult<()> {
        let _ = validate_bridge_key(cmd.cue_id.clone(), "audio cue_id")?;
        if !cmd.gain.is_finite() || cmd.gain < 0.0 {
            return Err(EngineError::InvalidArgument(
                "audio cue gain must be finite and >= 0".to_owned(),
            ));
        }
        if !cmd.pitch.is_finite() || cmd.pitch <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "audio cue pitch must be finite and > 0".to_owned(),
            ));
        }
        if let Some(pos) = cmd.position
            && !pos.is_finite()
        {
            return Err(EngineError::InvalidArgument(
                "audio cue position must be finite".to_owned(),
            ));
        }
        if self.audio_cues.len() >= DEFAULT_MAX_AUDIO_CUES {
            return Err(EngineError::OutOfCapacity(format!(
                "audio cue queue reached limit of {DEFAULT_MAX_AUDIO_CUES}"
            )));
        }
        self.audio_cues.push_back(cmd);
        Ok(())
    }

    /// Drains queued audio cue commands in FIFO order.
    pub fn drain_audio_cues(&mut self) -> Vec<AudioCueCommand> {
        self.audio_cues.drain(..).collect()
    }

    /// Updates the read-only camera snapshot exposed to scripts.
    #[inline]
    pub fn set_camera_state(&mut self, state: ScriptCameraState) {
        self.camera_state = state;
    }

    /// Returns the current read-only camera snapshot.
    #[inline]
    pub const fn camera_state(&self) -> ScriptCameraState {
        self.camera_state
    }

    /// Enqueues a validated camera directive.
    pub fn push_camera_command(&mut self, cmd: CameraCommand) -> EngineResult<()> {
        match cmd {
            CameraCommand::Shake {
                intensity,
                duration_sec,
            } => {
                if !intensity.is_finite()
                    || intensity < 0.0
                    || !duration_sec.is_finite()
                    || duration_sec < 0.0
                {
                    return Err(EngineError::InvalidArgument(
                        "camera shake intensity and duration_sec must be finite and >= 0"
                            .to_owned(),
                    ));
                }
            }
            CameraCommand::SetFov { fov_deg } => {
                if !fov_deg.is_finite() || !(10.0..=150.0).contains(&fov_deg) {
                    return Err(EngineError::InvalidArgument(
                        "camera fov_deg must be finite and within [10.0, 150.0]".to_owned(),
                    ));
                }
            }
            CameraCommand::FocusTarget {
                position,
                blend_sec,
            } => {
                if !position.is_finite() || !blend_sec.is_finite() || blend_sec < 0.0 {
                    return Err(EngineError::InvalidArgument(
                        "camera focus position must be finite and blend_sec >= 0".to_owned(),
                    ));
                }
            }
        }
        if self.camera_commands.len() >= DEFAULT_MAX_CAMERA_COMMANDS {
            return Err(EngineError::OutOfCapacity(format!(
                "camera command queue reached limit of {DEFAULT_MAX_CAMERA_COMMANDS}"
            )));
        }
        self.camera_commands.push_back(cmd);
        Ok(())
    }

    /// Drains queued camera directives in FIFO order.
    pub fn drain_camera_commands(&mut self) -> Vec<CameraCommand> {
        self.camera_commands.drain(..).collect()
    }

    /// Drains queued entity commands and applies them to `world`.
    ///
    /// Commands targeting dead or stale entities are ignored safely. Returns the
    /// number of commands applied.
    pub fn apply_commands_to_world(&mut self, world: &mut World) -> EngineResult<usize> {
        let mut applied = 0usize;
        while let Some(command) = self.commands.pop_front() {
            let (entity, next_transform) = match command {
                EntityCommand::SetPosition { entity, position } => {
                    if !world.is_alive(entity) {
                        self.transforms.remove(&entity);
                        continue;
                    }
                    let mut transform = world
                        .get::<LocalTransform>(entity)
                        .map(|t| t.0)
                        .unwrap_or(WorldTransform::IDENTITY);
                    transform.position = position;
                    (entity, transform)
                }
                EntityCommand::Translate { entity, delta } => {
                    if !world.is_alive(entity) {
                        self.transforms.remove(&entity);
                        continue;
                    }
                    let mut transform = world
                        .get::<LocalTransform>(entity)
                        .map(|t| t.0)
                        .unwrap_or(WorldTransform::IDENTITY);
                    transform.position += delta;
                    (entity, transform)
                }
                EntityCommand::SetTransform { entity, transform } => {
                    if !world.is_alive(entity) {
                        self.transforms.remove(&entity);
                        continue;
                    }
                    (entity, transform)
                }
                EntityCommand::Spawn { tag: _, position } => {
                    let spawned = world.spawn()?;
                    let transform = WorldTransform::from_position(position);
                    let _ = world.insert(spawned, LocalTransform(transform))?;
                    self.transforms.insert(spawned, transform);
                    applied += 1;
                    continue;
                }
                EntityCommand::Despawn { entity } => {
                    if world.is_alive(entity) {
                        let _ = world.despawn(entity)?;
                        self.transforms.remove(&entity);
                        applied += 1;
                    } else {
                        self.transforms.remove(&entity);
                    }
                    continue;
                }
            };

            if let Some(existing) = world.get_mut::<LocalTransform>(entity) {
                existing.0 = next_transform;
            } else {
                let _ = world.insert(entity, LocalTransform(next_transform))?;
            }
            self.transforms.insert(entity, next_transform);
            applied += 1;
        }
        Ok(applied)
    }
}

pub(crate) fn validate_ray(
    origin: DVec3,
    direction: Vec3,
    max_distance: f32,
) -> EngineResult<Vec3> {
    if !origin.is_finite() {
        return Err(EngineError::InvalidArgument(
            "raycast origin must be finite".to_owned(),
        ));
    }
    if !direction.is_finite() {
        return Err(EngineError::InvalidArgument(
            "raycast direction must be finite".to_owned(),
        ));
    }
    let len = direction.length();
    if !len.is_finite() || len <= 1.0e-6 {
        return Err(EngineError::InvalidArgument(
            "raycast direction must be non-zero".to_owned(),
        ));
    }
    if !max_distance.is_finite() || max_distance <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "raycast max_distance must be finite and > 0".to_owned(),
        ));
    }
    Ok(direction / len)
}

fn validate_bridge_key(raw: String, label: &str) -> EngineResult<String> {
    if raw.is_empty() || raw.len() > MAX_BRIDGE_KEY_LEN || raw.chars().any(char::is_control) {
        return Err(EngineError::InvalidArgument(format!(
            "{label} must be 1..={MAX_BRIDGE_KEY_LEN} non-control characters"
        )));
    }
    Ok(raw)
}
