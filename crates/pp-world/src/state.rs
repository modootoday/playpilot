//! Persistent world state (permanent flags, Grace sites, Fog Gates) and versioned,
//! FNV-1a checksummed save slots with schema migration hooks.

use std::collections::{BTreeMap, BTreeSet};

use pp_base::{DVec3, EngineError, EngineResult, fnv1a_32};
use serde::{Deserialize, Serialize};

/// Current canonical schema version for serialized world saves.
pub const CURRENT_SAVE_SCHEMA_VERSION: u32 = 1;

pub(crate) mod dvec3_serde {
    use pp_base::DVec3;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(value: &DVec3, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        [value.x, value.y, value.z].serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<DVec3, D::Error>
    where
        D: Deserializer<'de>,
    {
        let arr = <[f64; 3]>::deserialize(deserializer)?;
        Ok(DVec3::new(arr[0], arr[1], arr[2]))
    }
}

/// Rest checkpoint site preserving permanent world progress on rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraceSite {
    pub id: String,
    pub name: String,
    #[serde(with = "dvec3_serde")]
    pub position: DVec3,
    pub discovered: bool,
    pub rested_count: u32,
}

/// Boss arena fog gate linked to a permanent defeat flag.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FogGate {
    pub id: String,
    pub boss_flag_id: String,
    #[serde(with = "dvec3_serde")]
    pub position: DVec3,
    pub yaw: f32,
    pub width: f32,
    pub active: bool,
}

/// Outcome returned when resting at a [`GraceSite`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestOutcome {
    pub grace_id: String,
    pub active_grace_id: String,
    pub respawn_enemies: bool,
    pub rested_count: u32,
}

/// Tracks permanent world flags, Grace sites, and Fog Gates with JSON persistence.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldStateManager {
    flags: BTreeSet<String>,
    graces: BTreeMap<String, GraceSite>,
    fog_gates: BTreeMap<String, FogGate>,
    active_grace_id: Option<String>,
}

impl WorldStateManager {
    /// Creates an empty world state manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a Grace site.
    pub fn register_grace(&mut self, site: GraceSite) {
        self.graces.insert(site.id.clone(), site);
    }

    /// Looks up a Grace site by identifier.
    pub fn grace(&self, id: &str) -> Option<&GraceSite> {
        self.graces.get(id)
    }

    /// Iterates over all registered Grace sites in deterministic ID order.
    pub fn graces(&self) -> impl Iterator<Item = &GraceSite> {
        self.graces.values()
    }

    /// Marks a Grace site as discovered. Returns `true` if it was newly discovered.
    pub fn discover_grace(&mut self, id: &str) -> EngineResult<bool> {
        let site = self
            .graces
            .get_mut(id)
            .ok_or_else(|| EngineError::NotFound(format!("grace site '{id}'")))?;
        if site.discovered {
            return Ok(false);
        }
        site.discovered = true;
        Ok(true)
    }

    /// Rests at a Grace site: discovers if needed, increments rest count, updates active respawn
    /// point, keeps permanent event/boss/door flags intact, and signals enemy respawn.
    pub fn rest_at_grace(&mut self, id: &str) -> EngineResult<RestOutcome> {
        let site = self
            .graces
            .get_mut(id)
            .ok_or_else(|| EngineError::NotFound(format!("grace site '{id}'")))?;
        site.discovered = true;
        site.rested_count = site.rested_count.saturating_add(1);
        let rested_count = site.rested_count;
        self.active_grace_id = Some(id.to_owned());
        Ok(RestOutcome {
            grace_id: id.to_owned(),
            active_grace_id: id.to_owned(),
            respawn_enemies: true,
            rested_count,
        })
    }

    /// Returns the currently active respawn Grace site, if any.
    pub fn active_grace(&self) -> Option<&GraceSite> {
        self.active_grace_id
            .as_deref()
            .and_then(|id| self.graces.get(id))
    }

    /// Permanently sets a world event flag (e.g. boss defeated, shortcut unlocked).
    pub fn set_flag(&mut self, flag_id: impl Into<String>) {
        self.flags.insert(flag_id.into());
    }

    /// Returns `true` if the permanent event flag has been set.
    #[inline]
    pub fn has_flag(&self, flag_id: &str) -> bool {
        self.flags.contains(flag_id)
    }

    /// Iterates over all permanent event flags in deterministic sorted order.
    pub fn flags(&self) -> impl Iterator<Item = &str> {
        self.flags.iter().map(String::as_str)
    }

    /// Registers or replaces a Fog Gate.
    pub fn register_fog_gate(&mut self, gate: FogGate) {
        self.fog_gates.insert(gate.id.clone(), gate);
    }

    /// Looks up a Fog Gate by identifier.
    pub fn fog_gate(&self, id: &str) -> Option<&FogGate> {
        self.fog_gates.get(id)
    }

    /// Iterates over all registered Fog Gates in deterministic ID order.
    pub fn fog_gates(&self) -> impl Iterator<Item = &FogGate> {
        self.fog_gates.values()
    }

    /// Activates a Fog Gate lock unless its linked boss flag is already permanently cleared.
    pub fn engage_fog_gate(&mut self, id: &str) -> EngineResult<bool> {
        let boss_flag = self
            .fog_gates
            .get(id)
            .ok_or_else(|| EngineError::NotFound(format!("fog gate '{id}'")))?
            .boss_flag_id
            .clone();
        let defeated = self.flags.contains(&boss_flag);
        let gate = self
            .fog_gates
            .get_mut(id)
            .ok_or_else(|| EngineError::NotFound(format!("fog gate '{id}'")))?;
        if defeated {
            gate.active = false;
            return Ok(false);
        }
        gate.active = true;
        Ok(true)
    }

    /// Marks a boss flag permanently set and clears all Fog Gates tied to it.
    pub fn clear_boss(&mut self, boss_flag_id: &str) -> usize {
        self.flags.insert(boss_flag_id.to_owned());
        let mut cleared = 0;
        for gate in self.fog_gates.values_mut() {
            if gate.boss_flag_id == boss_flag_id && gate.active {
                gate.active = false;
                cleared += 1;
            }
        }
        cleared
    }

    /// Serializes the world state to deterministic JSON.
    pub fn serialize(&self) -> EngineResult<String> {
        serde_json::to_string(self)
            .map_err(|err| EngineError::Internal(format!("failed to serialize world state: {err}")))
    }

    /// Deserializes a world state from JSON.
    pub fn deserialize(json: &str) -> EngineResult<Self> {
        serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to deserialize world state: {err}"))
        })
    }
}

/// Logical save slot identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SaveSlotId {
    Auto,
    Slot1,
    Slot2,
    Slot3,
}

impl SaveSlotId {
    /// Stable string key for persistence backends.
    #[inline]
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Slot1 => "slot_1",
            Self::Slot2 => "slot_2",
            Self::Slot3 => "slot_3",
        }
    }
}

/// Lightweight metadata header stored alongside each save envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSlotMeta {
    pub slot: SaveSlotId,
    pub schema_version: u32,
    pub timestamp_secs: u64,
    pub label: String,
    pub checksum: u32,
}

/// Integrity-checked persistence envelope wrapping a JSON payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveEnvelope {
    pub schema_version: u32,
    pub meta: SaveSlotMeta,
    pub payload_json: String,
    pub checksum: u32,
}

/// Computes the canonical FNV-1a 32-bit checksum for a save envelope body.
pub fn compute_save_checksum(schema_version: u32, payload_json: &str) -> u32 {
    let mut bytes = Vec::with_capacity(4 + payload_json.len());
    bytes.extend_from_slice(&schema_version.to_le_bytes());
    bytes.extend_from_slice(payload_json.as_bytes());
    fnv1a_32(&bytes)
}

/// Pluggable backend storage for serialized save envelopes.
pub trait SaveStorage {
    fn write(&mut self, slot: SaveSlotId, bytes: &[u8]) -> EngineResult<()>;
    fn read(&self, slot: SaveSlotId) -> EngineResult<Option<Vec<u8>>>;
    fn delete(&mut self, slot: SaveSlotId) -> EngineResult<bool>;
    fn list(&self) -> Vec<SaveSlotId>;
}

/// In-memory [`SaveStorage`] backend suitable for tests, headless sims, and sandboxes.
#[derive(Debug, Clone, Default)]
pub struct MemorySaveStorage {
    entries: BTreeMap<SaveSlotId, Vec<u8>>,
}

impl MemorySaveStorage {
    /// Creates an empty in-memory save store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Mutably accesses raw stored bytes for a slot (useful for corruption testing).
    pub fn raw_bytes_mut(&mut self, slot: SaveSlotId) -> Option<&mut Vec<u8>> {
        self.entries.get_mut(&slot)
    }
}

impl SaveStorage for MemorySaveStorage {
    fn write(&mut self, slot: SaveSlotId, bytes: &[u8]) -> EngineResult<()> {
        self.entries.insert(slot, bytes.to_vec());
        Ok(())
    }

    fn read(&self, slot: SaveSlotId) -> EngineResult<Option<Vec<u8>>> {
        Ok(self.entries.get(&slot).cloned())
    }

    fn delete(&mut self, slot: SaveSlotId) -> EngineResult<bool> {
        Ok(self.entries.remove(&slot).is_some())
    }

    fn list(&self) -> Vec<SaveSlotId> {
        self.entries.keys().copied().collect()
    }
}

/// Function migrating a JSON save payload from version `v` to `v + 1`.
pub type MigrationFn = fn(&str) -> EngineResult<String>;

/// Manages versioned, checksummed saves and sequential schema migrations over a [`SaveStorage`].
#[derive(Debug)]
pub struct SaveManager<S: SaveStorage> {
    storage: S,
    schema_version: u32,
    migrations: BTreeMap<u32, MigrationFn>,
}

impl<S: SaveStorage> SaveManager<S> {
    /// Creates a save manager targeting [`CURRENT_SAVE_SCHEMA_VERSION`].
    pub fn new(storage: S) -> Self {
        Self::with_schema_version(storage, CURRENT_SAVE_SCHEMA_VERSION)
    }

    /// Creates a save manager targeting an explicit schema version.
    pub fn with_schema_version(storage: S, schema_version: u32) -> Self {
        Self {
            storage,
            schema_version,
            migrations: BTreeMap::new(),
        }
    }

    /// Registers a migration hook upgrading payload JSON from `from_version` to `from_version + 1`.
    pub fn register_migration(&mut self, from_version: u32, migrate: MigrationFn) {
        self.migrations.insert(from_version, migrate);
    }

    /// Target schema version used for writes and migration endpoints.
    #[inline]
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Borrows the underlying storage backend.
    #[inline]
    pub const fn storage(&self) -> &S {
        &self.storage
    }

    /// Mutably borrows the underlying storage backend.
    #[inline]
    pub const fn storage_mut(&mut self) -> &mut S {
        &mut self.storage
    }

    /// Saves a [`WorldStateManager`] snapshot into `slot`.
    pub fn save_world(
        &mut self,
        slot: SaveSlotId,
        label: impl Into<String>,
        timestamp_secs: u64,
        state: &WorldStateManager,
    ) -> EngineResult<SaveSlotMeta> {
        let payload = state.serialize()?;
        self.save_raw(slot, label, timestamp_secs, &payload)
    }

    /// Loads and integrity-checks a [`WorldStateManager`] from `slot`, migrating if needed.
    pub fn load_world(&self, slot: SaveSlotId) -> EngineResult<(SaveSlotMeta, WorldStateManager)> {
        let (meta, payload) = self.load_raw(slot)?;
        let state = WorldStateManager::deserialize(&payload)?;
        Ok((meta, state))
    }

    /// Writes a checksummed envelope carrying arbitrary JSON payload text.
    pub fn save_raw(
        &mut self,
        slot: SaveSlotId,
        label: impl Into<String>,
        timestamp_secs: u64,
        payload_json: &str,
    ) -> EngineResult<SaveSlotMeta> {
        let checksum = compute_save_checksum(self.schema_version, payload_json);
        let meta = SaveSlotMeta {
            slot,
            schema_version: self.schema_version,
            timestamp_secs,
            label: label.into(),
            checksum,
        };
        let envelope = SaveEnvelope {
            schema_version: self.schema_version,
            meta: meta.clone(),
            payload_json: payload_json.to_owned(),
            checksum,
        };
        let encoded = serde_json::to_vec(&envelope).map_err(|err| {
            EngineError::Internal(format!("failed to encode save envelope: {err}"))
        })?;
        self.storage.write(slot, &encoded)?;
        Ok(meta)
    }

    /// Reads, verifies checksum, and migrates a raw save payload to `self.schema_version`.
    pub fn load_raw(&self, slot: SaveSlotId) -> EngineResult<(SaveSlotMeta, String)> {
        let bytes = self
            .storage
            .read(slot)?
            .ok_or_else(|| EngineError::NotFound(format!("save slot '{}'", slot.as_key())))?;
        let envelope: SaveEnvelope = serde_json::from_slice(&bytes).map_err(|err| {
            EngineError::CorruptData(format!("corrupt save envelope JSON: {err}"))
        })?;

        let computed = compute_save_checksum(envelope.schema_version, &envelope.payload_json);
        if computed != envelope.checksum {
            return Err(EngineError::CorruptData(format!(
                "save checksum mismatch for slot '{}': stored {:#010x}, computed {computed:#010x}",
                slot.as_key(),
                envelope.checksum
            )));
        }
        if !meta_matches_envelope(slot, &envelope) {
            return Err(EngineError::CorruptData(format!(
                "save metadata mismatch for slot '{}'",
                slot.as_key()
            )));
        }

        if envelope.schema_version > self.schema_version {
            return Err(EngineError::CorruptData(format!(
                "unsupported future save schema version {} (current {})",
                envelope.schema_version, self.schema_version
            )));
        }

        let mut version = envelope.schema_version;
        let mut payload = envelope.payload_json;
        while version < self.schema_version {
            let migrate = self.migrations.get(&version).ok_or_else(|| {
                EngineError::CorruptData(format!(
                    "missing save migration hook from schema version {version} to {}",
                    version + 1
                ))
            })?;
            payload = migrate(&payload)?;
            version += 1;
        }

        let mut meta = envelope.meta;
        meta.schema_version = version;
        Ok((meta, payload))
    }

    /// Deletes a save slot from storage.
    pub fn delete_slot(&mut self, slot: SaveSlotId) -> EngineResult<bool> {
        self.storage.delete(slot)
    }

    /// Lists all occupied save slot IDs in deterministic order.
    pub fn list_slots(&self) -> Vec<SaveSlotId> {
        self.storage.list()
    }

    /// Returns metadata for all valid, uncorrupted slots currently stored.
    pub fn list_meta(&self) -> Vec<SaveSlotMeta> {
        let mut out = Vec::new();
        for slot in self.storage.list() {
            if let Ok(Some(bytes)) = self.storage.read(slot)
                && let Ok(env) = serde_json::from_slice::<SaveEnvelope>(&bytes)
                && compute_save_checksum(env.schema_version, &env.payload_json) == env.checksum
                && meta_matches_envelope(slot, &env)
            {
                out.push(env.meta);
            }
        }
        out
    }
}

#[inline]
fn meta_matches_envelope(slot: SaveSlotId, env: &SaveEnvelope) -> bool {
    env.meta.checksum == env.checksum
        && env.meta.schema_version == env.schema_version
        && env.meta.slot == slot
}
