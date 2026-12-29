//! Versioned double-precision scene blueprints and ECS editor session state.

use std::collections::{HashMap, HashSet};

use pp_base::{DQuat, DVec3, EngineError, EngineResult, Vec3, WorldTransform};
use pp_ecs::{EntityId, LocalTransform, Parent, World};
use serde::{Deserialize, Serialize};

use crate::gizmo::{
    DEFAULT_HISTORY_CAPACITY, GizmoMode, GizmoSnap, TransformCommand, UndoRedoStack,
};

/// Current schema version written by [`SceneBlueprint::serialize`].
pub const SCENE_BLUEPRINT_VERSION: u32 = 1;

const STATE_UNVISITED: u8 = 0;
const STATE_VISITING: u8 = 1;
const STATE_VISITED: u8 = 2;

/// Serialized representation of a single entity transform and optional hierarchy link.
///
/// Positions and rotation quaternions are stored in full IEEE 754 `f64` precision
/// so multi-hundred-kilometer worlds round-trip without precision loss.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneEntityEntry {
    /// Blueprint-local entity identifier.
    pub id: u64,
    /// Human-readable editor label.
    pub name: String,
    /// Optional blueprint-local identifier of the entity's parent.
    pub parent_id: Option<u64>,
    /// Double-precision local position `[x, y, z]`.
    pub position: [f64; 3],
    /// Double-precision local rotation quaternion `[x, y, z, w]`.
    pub rotation: [f64; 4],
    /// Single-precision local scale `[x, y, z]`.
    pub scale: [f32; 3],
}

impl SceneEntityEntry {
    /// Constructs an entry from an identifier, label, and [`WorldTransform`].
    pub fn from_transform(id: u64, name: impl Into<String>, transform: WorldTransform) -> Self {
        Self {
            id,
            name: name.into(),
            parent_id: None,
            position: [
                transform.position.x,
                transform.position.y,
                transform.position.z,
            ],
            rotation: [
                transform.rotation.x,
                transform.rotation.y,
                transform.rotation.z,
                transform.rotation.w,
            ],
            scale: [transform.scale.x, transform.scale.y, transform.scale.z],
        }
    }

    /// Assigns an optional parent blueprint entity identifier.
    #[inline]
    pub const fn with_parent(mut self, parent_id: Option<u64>) -> Self {
        self.parent_id = parent_id;
        self
    }

    /// Converts the stored arrays back into a [`WorldTransform`].
    #[inline]
    pub fn to_transform(&self) -> WorldTransform {
        WorldTransform::new(
            DVec3::new(self.position[0], self.position[1], self.position[2]),
            DQuat::from_xyzw(
                self.rotation[0],
                self.rotation[1],
                self.rotation[2],
                self.rotation[3],
            ),
            Vec3::new(self.scale[0], self.scale[1], self.scale[2]),
        )
    }

    /// Validates that all numeric transform fields are finite and the rotation
    /// quaternion is non-degenerate.
    pub fn validate(&self) -> EngineResult<()> {
        validate_transform(self.to_transform())
    }
}

/// Versioned, JSON-serializable snapshot of a scene's entity hierarchy and transforms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneBlueprint {
    /// Blueprint schema version (must equal [`SCENE_BLUEPRINT_VERSION`]).
    pub version: u32,
    /// Human-readable scene name.
    pub name: String,
    /// Ordered list of serialized scene entities.
    pub entities: Vec<SceneEntityEntry>,
}

impl SceneBlueprint {
    /// Creates an empty blueprint using [`SCENE_BLUEPRINT_VERSION`].
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            version: SCENE_BLUEPRINT_VERSION,
            name: name.into(),
            entities: Vec::new(),
        }
    }

    /// Validates structural integrity, transform finiteness, parent references,
    /// and acyclicity.
    pub fn validate(&self) -> EngineResult<()> {
        if self.version != SCENE_BLUEPRINT_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported scene blueprint version {} (expected {SCENE_BLUEPRINT_VERSION})",
                self.version
            )));
        }

        let mut id_to_index: HashMap<u64, usize> = HashMap::with_capacity(self.entities.len());
        let mut seen = HashSet::with_capacity(self.entities.len());
        for (idx, entry) in self.entities.iter().enumerate() {
            if !seen.insert(entry.id) {
                return Err(EngineError::CorruptData(format!(
                    "duplicate scene blueprint entity id {}",
                    entry.id
                )));
            }
            entry.validate()?;
            id_to_index.insert(entry.id, idx);
        }

        for entry in &self.entities {
            if let Some(parent_id) = entry.parent_id {
                if parent_id == entry.id {
                    return Err(EngineError::InvalidArgument(format!(
                        "scene blueprint entity {} cannot be its own parent",
                        entry.id
                    )));
                }
                if !id_to_index.contains_key(&parent_id) {
                    return Err(EngineError::CorruptData(format!(
                        "scene blueprint entity {} references missing parent {}",
                        entry.id, parent_id
                    )));
                }
            }
        }

        let mut state = vec![STATE_UNVISITED; self.entities.len()];
        for start in 0..self.entities.len() {
            if state[start] == STATE_VISITED {
                continue;
            }
            let mut cursor = Some(start);
            let mut visited_chain = Vec::new();
            while let Some(idx) = cursor {
                match state[idx] {
                    STATE_VISITED => break,
                    STATE_VISITING => {
                        return Err(EngineError::InvalidArgument(format!(
                            "scene blueprint hierarchy cycle detected at entity {}",
                            self.entities[idx].id
                        )));
                    }
                    _ => {
                        state[idx] = STATE_VISITING;
                        visited_chain.push(idx);
                        cursor = self.entities[idx]
                            .parent_id
                            .and_then(|pid| id_to_index.get(&pid).copied());
                    }
                }
            }
            for idx in visited_chain {
                state[idx] = STATE_VISITED;
            }
        }

        Ok(())
    }

    /// Validates and serializes this blueprint into formatted RFC 8259 JSON.
    pub fn serialize(&self) -> EngineResult<String> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|err| {
            EngineError::Internal(format!("failed to serialize scene blueprint: {err}"))
        })
    }

    /// Parses and validates a [`SceneBlueprint`] from JSON.
    pub fn deserialize(json: &str) -> EngineResult<Self> {
        let blueprint: Self = serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to parse scene blueprint JSON: {err}"))
        })?;
        blueprint.validate()?;
        Ok(blueprint)
    }
}

/// Validates that a transform has finite components and a non-zero finite rotation.
fn validate_transform(transform: WorldTransform) -> EngineResult<()> {
    if !transform.position.is_finite() {
        return Err(EngineError::InvalidArgument(
            "transform position contains non-finite values".to_owned(),
        ));
    }
    let rot_len_sq = transform.rotation.length_squared();
    if !transform.rotation.is_finite() || !rot_len_sq.is_finite() || rot_len_sq <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "transform rotation must be finite and non-zero".to_owned(),
        ));
    }
    if !transform.scale.is_finite() {
        return Err(EngineError::InvalidArgument(
            "transform scale contains non-finite values".to_owned(),
        ));
    }
    Ok(())
}

/// Stateful headless editor session driving selection, gizmo editing,
/// undo/redo history, and scene blueprint import/export over an ECS [`World`].
#[derive(Debug, Clone)]
pub struct EditorSession {
    selected: Option<EntityId>,
    gizmo_mode: GizmoMode,
    gizmo_snap: GizmoSnap,
    history: UndoRedoStack,
    entity_names: HashMap<EntityId, String>,
}

impl EditorSession {
    /// Creates a new editor session using [`DEFAULT_HISTORY_CAPACITY`].
    #[inline]
    pub fn new() -> Self {
        Self::with_history_capacity(DEFAULT_HISTORY_CAPACITY)
    }

    /// Creates a new editor session with a custom undo history capacity.
    pub fn with_history_capacity(capacity: usize) -> Self {
        Self {
            selected: None,
            gizmo_mode: GizmoMode::default(),
            gizmo_snap: GizmoSnap::default(),
            history: UndoRedoStack::new(capacity),
            entity_names: HashMap::new(),
        }
    }

    /// Updates the currently selected entity.
    #[inline]
    pub fn select(&mut self, entity: Option<EntityId>) {
        self.selected = entity;
    }

    /// Returns the currently selected entity, if any.
    #[inline]
    pub const fn selected(&self) -> Option<EntityId> {
        self.selected
    }

    /// Returns the active gizmo mode.
    #[inline]
    pub const fn gizmo_mode(&self) -> GizmoMode {
        self.gizmo_mode
    }

    /// Sets the active gizmo mode.
    #[inline]
    pub fn set_gizmo_mode(&mut self, mode: GizmoMode) {
        self.gizmo_mode = mode;
    }

    /// Returns a copy of the active gizmo snap configuration.
    #[inline]
    pub const fn gizmo_snap(&self) -> GizmoSnap {
        self.gizmo_snap
    }

    /// Returns a mutable reference to the active gizmo snap configuration.
    #[inline]
    pub fn gizmo_snap_mut(&mut self) -> &mut GizmoSnap {
        &mut self.gizmo_snap
    }

    /// Replaces the active gizmo snap configuration.
    #[inline]
    pub fn set_gizmo_snap(&mut self, snap: GizmoSnap) {
        self.gizmo_snap = snap;
    }

    /// Returns a shared reference to the session's undo/redo history stack.
    #[inline]
    pub const fn history(&self) -> &UndoRedoStack {
        &self.history
    }

    /// Returns `true` if there is a transform command to undo.
    #[inline]
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Returns `true` if there is a transform command to redo.
    #[inline]
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Associates a human-readable editor label with `entity`.
    pub fn set_entity_name(&mut self, entity: EntityId, name: impl Into<String>) {
        self.entity_names.insert(entity, name.into());
    }

    /// Returns the stored editor label for `entity`, if assigned.
    #[inline]
    pub fn entity_name(&self, entity: EntityId) -> Option<&str> {
        self.entity_names.get(&entity).map(String::as_str)
    }

    /// Applies `next` (snapped using the active gizmo mode and snap settings)
    /// to `entity`'s [`LocalTransform`] in `world` and records an undo command.
    ///
    /// Returns the snapped transform actually written to `world`.
    pub fn apply_transform(
        &mut self,
        world: &mut World,
        entity: EntityId,
        next: WorldTransform,
    ) -> EngineResult<WorldTransform> {
        if !world.is_alive(entity) {
            return Err(EngineError::NotFound(format!(
                "cannot transform dead entity {entity:?}"
            )));
        }
        validate_transform(next)?;
        let before = world
            .get::<LocalTransform>(entity)
            .map_or(WorldTransform::IDENTITY, |t| t.0);
        let snapped = self.gizmo_snap.apply_snap(self.gizmo_mode, next);
        validate_transform(snapped)?;

        let _ = world.insert(entity, LocalTransform(snapped))?;
        if snapped != before {
            self.history
                .push(TransformCommand::new(entity, before, snapped));
        }
        Ok(snapped)
    }

    /// Reverts the most recent transform command against `world`.
    ///
    /// Leaves the command on the undo stack if its target entity is no longer
    /// alive and returns [`EngineError::NotFound`].
    pub fn undo(&mut self, world: &mut World) -> EngineResult<Option<EntityId>> {
        let Some(command) = self.history.peek_undo().copied() else {
            return Ok(None);
        };
        if !world.is_alive(command.entity) {
            return Err(EngineError::NotFound(format!(
                "cannot undo transform on dead entity {:?}",
                command.entity
            )));
        }
        let _ = world.insert(command.entity, LocalTransform(command.before))?;
        let _ = self.history.undo();
        Ok(Some(command.entity))
    }

    /// Reapplies the most recently undone transform command against `world`.
    ///
    /// Leaves the command on the redo stack if its target entity is no longer
    /// alive and returns [`EngineError::NotFound`].
    pub fn redo(&mut self, world: &mut World) -> EngineResult<Option<EntityId>> {
        let Some(command) = self.history.peek_redo().copied() else {
            return Ok(None);
        };
        if !world.is_alive(command.entity) {
            return Err(EngineError::NotFound(format!(
                "cannot redo transform on dead entity {:?}",
                command.entity
            )));
        }
        let _ = world.insert(command.entity, LocalTransform(command.after))?;
        let _ = self.history.redo();
        Ok(Some(command.entity))
    }

    /// Exports all entities carrying [`LocalTransform`] in `world` into a
    /// deterministic [`SceneBlueprint`].
    pub fn export_blueprint(&self, world: &World) -> SceneBlueprint {
        let mut records: Vec<(EntityId, WorldTransform, Option<EntityId>)> = world
            .query::<LocalTransform>()
            .map(|(entity, local)| {
                let parent = world.get::<Parent>(entity).map(|p| p.0);
                (entity, local.0, parent)
            })
            .collect();
        records.sort_by_key(|(entity, _, _)| (entity.index(), entity.generation()));

        let mut entity_to_id: HashMap<EntityId, u64> = HashMap::with_capacity(records.len());
        for (idx, (entity, _, _)) in records.iter().enumerate() {
            entity_to_id.insert(*entity, (idx as u64) + 1);
        }

        let mut blueprint = SceneBlueprint::new("Untitled");
        blueprint.entities.reserve(records.len());
        for (entity, transform, parent) in records {
            let id = entity_to_id.get(&entity).copied().unwrap_or(0);
            let name = self
                .entity_names
                .get(&entity)
                .cloned()
                .unwrap_or_else(|| format!("Entity_{id}"));
            let parent_id = parent.and_then(|p| entity_to_id.get(&p).copied());
            blueprint
                .entities
                .push(SceneEntityEntry::from_transform(id, name, transform).with_parent(parent_id));
        }

        blueprint
    }

    /// Validates `blueprint` and spawns its entities, transforms, and parent
    /// links into `world`.
    ///
    /// Returns the spawned [`EntityId`] handles in blueprint entry order.
    pub fn import_blueprint(
        &mut self,
        world: &mut World,
        blueprint: &SceneBlueprint,
    ) -> EngineResult<Vec<EntityId>> {
        blueprint.validate()?;

        let mut id_to_entity: HashMap<u64, EntityId> =
            HashMap::with_capacity(blueprint.entities.len());
        let mut spawned: Vec<EntityId> = Vec::with_capacity(blueprint.entities.len());

        for entry in &blueprint.entities {
            let entity = world.spawn()?;
            let _ = world.insert(entity, LocalTransform(entry.to_transform()))?;
            id_to_entity.insert(entry.id, entity);
            self.entity_names.insert(entity, entry.name.clone());
            spawned.push(entity);
        }

        for (entry, &entity) in blueprint.entities.iter().zip(spawned.iter()) {
            if let Some(parent_id) = entry.parent_id
                && let Some(&parent_entity) = id_to_entity.get(&parent_id)
            {
                let _ = world.insert(entity, Parent(parent_entity))?;
            }
        }

        Ok(spawned)
    }
}

impl Default for EditorSession {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}
