//! Safe, bounded host bridge for script logging, events, and ECS transforms.

use std::collections::{HashMap, VecDeque};

use pp_base::{DVec3, EngineError, EngineResult, WorldTransform};
use pp_ecs::{EntityId, LocalTransform, World};

use crate::config::{ScriptId, ScriptValue};

/// Default maximum number of buffered script events before rejecting new ones.
pub const DEFAULT_MAX_EVENTS: usize = 4096;

/// Default maximum number of buffered script log entries before rotating old ones.
pub const DEFAULT_MAX_LOGS: usize = 4096;

/// Default maximum number of buffered entity commands before rejecting new ones.
pub const DEFAULT_MAX_COMMANDS: usize = 4096;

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

/// Deferred ECS transform command emitted by a sandboxed script.
#[derive(Debug, Clone, Copy, PartialEq)]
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
}

/// Bounded bridge collecting script outputs and serving read-only transform snapshots.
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
        }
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

    /// Drains queued entity transform commands and applies them to `world`.
    ///
    /// Commands targeting dead or stale entities are ignored safely. Returns the
    /// number of commands applied to live entities.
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
