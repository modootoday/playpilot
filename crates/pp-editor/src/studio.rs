//! AI-Native Game Creation Studio blueprint schemas, transactional command bus,
//! and headless playtest telemetry harness.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use pp_base::{EngineError, EngineResult, SeededRng, fnv1a_64};
use pp_ecs::{EntityId, LocalTransform, Parent, World, propagate_transforms};
use serde::{Deserialize, Serialize};

use crate::scene::{SCENE_BLUEPRINT_VERSION, SceneBlueprint, SceneEntityEntry};

/// Current schema version written by [`ProjectManifest::serialize`].
pub const PROJECT_MANIFEST_VERSION: u32 = 1;

/// Current schema version written by [`StudioDocument::to_json`].
pub const STUDIO_DOCUMENT_VERSION: u32 = 1;

/// Default maximum number of atomic studio transactions retained for undo/redo.
pub const DEFAULT_STUDIO_HISTORY_CAPACITY: usize = 128;

/// Maximum allowed entity coordinate magnitude before out-of-bounds flagging.
const PLAYTEST_MAX_WORLD_COORD: f64 = 100_000.0;

/// Maximum allowed ticks per single headless playtest invocation.
const PLAYTEST_MAX_TICKS: u32 = 36_000;

/// JSON Schema (draft 2020-12) describing [`ProjectManifest`].
pub const PROJECT_MANIFEST_JSON_SCHEMA: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://playpilot.io/schemas/project-manifest.v1.json",
  "title": "PlayPilot ProjectManifest",
  "type": "object",
  "additionalProperties": false,
  "required": [
    "schema_version",
    "project_id",
    "name",
    "engine_version",
    "entry_scene",
    "scenes",
    "scripts",
    "target_fps",
    "fixed_tick_hz"
  ],
  "properties": {
    "schema_version": { "type": "integer", "const": 1 },
    "project_id": { "type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[a-z0-9][a-z0-9_-]*$" },
    "name": { "type": "string", "minLength": 1, "maxLength": 128 },
    "engine_version": { "type": "string", "minLength": 1 },
    "entry_scene": { "type": "string", "minLength": 1 },
    "scenes": { "type": "array", "items": { "type": "string", "minLength": 1 } },
    "scripts": { "type": "array", "items": { "type": "string", "minLength": 1 } },
    "target_fps": { "type": "integer", "minimum": 30, "maximum": 240 },
    "fixed_tick_hz": { "type": "integer", "minimum": 30, "maximum": 240 }
  }
}"#;

/// JSON Schema (draft 2020-12) describing [`AiStudioCommandBatch`].
pub const AI_STUDIO_COMMAND_JSON_SCHEMA: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://playpilot.io/schemas/ai-studio-command-batch.v1.json",
  "title": "PlayPilot AiStudioCommandBatch",
  "type": "object",
  "additionalProperties": false,
  "required": ["version", "label", "commands"],
  "properties": {
    "version": { "type": "integer", "const": 1 },
    "label": { "type": "string", "minLength": 1, "maxLength": 128 },
    "commands": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["op"],
        "oneOf": [
          {
            "properties": {
              "op": { "const": "spawn_entity" },
              "id": { "type": "integer", "minimum": 1 },
              "name": { "type": "string", "minLength": 1 },
              "parent_id": { "type": ["integer", "null"], "minimum": 1 },
              "position": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
              "rotation": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
              "scale": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
            },
            "required": ["op", "id", "name", "position", "rotation", "scale"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "despawn_entity" },
              "id": { "type": "integer", "minimum": 1 }
            },
            "required": ["op", "id"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "set_transform" },
              "id": { "type": "integer", "minimum": 1 },
              "position": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
              "rotation": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
              "scale": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
            },
            "required": ["op", "id", "position", "rotation", "scale"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "set_material" },
              "entity_id": { "type": "integer", "minimum": 1 },
              "material": { "type": "object" }
            },
            "required": ["op", "entity_id", "material"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "set_lighting" },
              "lighting": { "type": "object" }
            },
            "required": ["op", "lighting"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "attach_script" },
              "entity_id": { "type": "integer", "minimum": 1 },
              "script": { "type": "object" }
            },
            "required": ["op", "entity_id", "script"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "detach_script" },
              "entity_id": { "type": "integer", "minimum": 1 },
              "script_id": { "type": "string", "minLength": 1 }
            },
            "required": ["op", "entity_id", "script_id"],
            "additionalProperties": false
          },
          {
            "properties": {
              "op": { "const": "run_playtest" },
              "config": { "type": "object" }
            },
            "required": ["op", "config"],
            "additionalProperties": false
          }
        ]
      }
    }
  }
}"#;

/// Versioned top-level manifest describing a PlayPilot Studio project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectManifest {
    /// Manifest schema version (must equal [`PROJECT_MANIFEST_VERSION`]).
    pub schema_version: u32,
    /// Stable lowercase ASCII slug uniquely identifying the project.
    pub project_id: String,
    /// Human-readable project display name.
    pub name: String,
    /// Target PlayPilot engine version string (SemVer).
    pub engine_version: String,
    /// Relative path or logical identifier of the entry scene blueprint.
    pub entry_scene: String,
    /// Registered scene blueprint paths.
    pub scenes: Vec<String>,
    /// Registered Luau gameplay script paths.
    pub scripts: Vec<String>,
    /// Target rendering frame rate in frames per second (`30..=240`).
    pub target_fps: u32,
    /// Deterministic fixed simulation tick rate in Hz (`30..=240`).
    pub fixed_tick_hz: u32,
}

impl ProjectManifest {
    /// Constructs a validated default manifest for the given slug, display name,
    /// and entry scene identifier.
    pub fn new(
        project_id: impl Into<String>,
        name: impl Into<String>,
        entry_scene: impl Into<String>,
    ) -> Self {
        let entry = entry_scene.into();
        Self {
            schema_version: PROJECT_MANIFEST_VERSION,
            project_id: project_id.into(),
            name: name.into(),
            engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            scenes: vec![entry.clone()],
            entry_scene: entry,
            scripts: Vec::new(),
            target_fps: 60,
            fixed_tick_hz: 60,
        }
    }

    /// Validates schema version, ASCII slug format, non-empty paths, and tick bounds.
    pub fn validate(&self) -> EngineResult<()> {
        if self.schema_version != PROJECT_MANIFEST_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported project manifest version {} (expected {PROJECT_MANIFEST_VERSION})",
                self.schema_version
            )));
        }
        validate_slug(&self.project_id, "project_id")?;
        if self.name.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "project manifest name must not be empty".to_owned(),
            ));
        }
        if self.engine_version.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "project manifest engine_version must not be empty".to_owned(),
            ));
        }
        if self.entry_scene.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "project manifest entry_scene must not be empty".to_owned(),
            ));
        }
        if self.scenes.iter().any(|scene| scene.trim().is_empty()) {
            return Err(EngineError::InvalidArgument(
                "project manifest scenes must not contain empty entries".to_owned(),
            ));
        }
        if !self.scenes.is_empty() && !self.scenes.iter().any(|s| s == &self.entry_scene) {
            return Err(EngineError::InvalidArgument(format!(
                "project manifest entry_scene '{}' is not listed in scenes",
                self.entry_scene
            )));
        }
        if self.scripts.iter().any(|script| script.trim().is_empty()) {
            return Err(EngineError::InvalidArgument(
                "project manifest scripts must not contain empty entries".to_owned(),
            ));
        }
        if !(30..=240).contains(&self.target_fps) {
            return Err(EngineError::InvalidArgument(format!(
                "project manifest target_fps {} must be within 30..=240",
                self.target_fps
            )));
        }
        if !(30..=240).contains(&self.fixed_tick_hz) {
            return Err(EngineError::InvalidArgument(format!(
                "project manifest fixed_tick_hz {} must be within 30..=240",
                self.fixed_tick_hz
            )));
        }
        Ok(())
    }

    /// Validates and serializes this manifest as formatted JSON.
    pub fn serialize(&self) -> EngineResult<String> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|err| {
            EngineError::Internal(format!("failed to serialize project manifest: {err}"))
        })
    }

    /// Parses and validates a [`ProjectManifest`] from JSON.
    pub fn deserialize(json: &str) -> EngineResult<Self> {
        let manifest: Self = serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to parse project manifest JSON: {err}"))
        })?;
        manifest.validate()?;
        Ok(manifest)
    }
}

/// Authoring description of a PBR material assigned to an entity in Studio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioMaterialSpec {
    /// Linear RGBA base color albedo (`0.0..=1.0`).
    pub base_color: [f32; 4],
    /// Metallic factor (`0.0..=1.0`).
    pub metallic: f32,
    /// Perceptual roughness factor (`0.0..=1.0`).
    pub roughness: f32,
    /// Linear RGB emissive radiance (non-negative finite values).
    pub emissive: [f32; 3],
    /// Logical shader identifier (for example `shaders/pbr_standard.wgsl`).
    pub shader_id: String,
}

impl Default for StudioMaterialSpec {
    fn default() -> Self {
        Self {
            base_color: [0.8, 0.8, 0.8, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0, 0.0, 0.0],
            shader_id: "shaders/pbr_standard.wgsl".to_owned(),
        }
    }
}

impl StudioMaterialSpec {
    /// Validates color ranges, finiteness, and non-empty shader identifier.
    pub fn validate(&self) -> EngineResult<()> {
        if self
            .base_color
            .iter()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        {
            return Err(EngineError::InvalidArgument(
                "material base_color components must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        if !self.metallic.is_finite() || !(0.0..=1.0).contains(&self.metallic) {
            return Err(EngineError::InvalidArgument(
                "material metallic must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        if !self.roughness.is_finite() || !(0.0..=1.0).contains(&self.roughness) {
            return Err(EngineError::InvalidArgument(
                "material roughness must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        if self.emissive.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(EngineError::InvalidArgument(
                "material emissive components must be finite and non-negative".to_owned(),
            ));
        }
        if self.shader_id.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "material shader_id must not be empty".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Authoring description of scene-wide directional lighting and atmosphere.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioLightingSpec {
    /// Non-zero directional sun vector `[x, y, z]`.
    pub sun_direction: [f32; 3],
    /// Linear RGB sun color (non-negative finite values).
    pub sun_color: [f32; 3],
    /// Directional sun intensity (non-negative finite).
    pub sun_intensity: f32,
    /// Hemispheric ambient light intensity (non-negative finite).
    pub ambient_intensity: f32,
    /// Exponential fog density (non-negative finite).
    pub fog_density: f32,
    /// Camera exposure scalar (strictly positive finite).
    pub exposure: f32,
}

impl Default for StudioLightingSpec {
    fn default() -> Self {
        Self {
            sun_direction: [-0.4, -0.8, -0.45],
            sun_color: [1.0, 0.96, 0.9],
            sun_intensity: 3.0,
            ambient_intensity: 0.25,
            fog_density: 0.002,
            exposure: 1.0,
        }
    }
}

impl StudioLightingSpec {
    /// Validates direction norm, finite intensities, and positive exposure.
    pub fn validate(&self) -> EngineResult<()> {
        if self.sun_direction.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "lighting sun_direction must contain finite values".to_owned(),
            ));
        }
        let dir_sq = self.sun_direction[0] * self.sun_direction[0]
            + self.sun_direction[1] * self.sun_direction[1]
            + self.sun_direction[2] * self.sun_direction[2];
        if !dir_sq.is_finite() || dir_sq <= 1e-6 {
            return Err(EngineError::InvalidArgument(
                "lighting sun_direction must be non-zero".to_owned(),
            ));
        }
        if self.sun_color.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(EngineError::InvalidArgument(
                "lighting sun_color components must be finite and non-negative".to_owned(),
            ));
        }
        if !self.sun_intensity.is_finite() || self.sun_intensity < 0.0 {
            return Err(EngineError::InvalidArgument(
                "lighting sun_intensity must be finite and non-negative".to_owned(),
            ));
        }
        if !self.ambient_intensity.is_finite() || self.ambient_intensity < 0.0 {
            return Err(EngineError::InvalidArgument(
                "lighting ambient_intensity must be finite and non-negative".to_owned(),
            ));
        }
        if !self.fog_density.is_finite() || self.fog_density < 0.0 {
            return Err(EngineError::InvalidArgument(
                "lighting fog_density must be finite and non-negative".to_owned(),
            ));
        }
        if !self.exposure.is_finite() || self.exposure <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "lighting exposure must be finite and strictly positive".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Script attachment specification linking a Luau source module to an entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioScriptAttachment {
    /// Logical script identifier (for example `scripts/boss_ai.luau`).
    pub script_id: String,
    /// Inline Luau source text.
    pub source: String,
    /// Whether the script is active during playtests.
    pub enabled: bool,
}

impl StudioScriptAttachment {
    /// Validates script identifier and source presence.
    pub fn validate(&self) -> EngineResult<()> {
        if self.script_id.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "script attachment script_id must not be empty".to_owned(),
            ));
        }
        if self.source.trim().is_empty() {
            return Err(EngineError::InvalidArgument(format!(
                "script attachment '{}' source must not be empty",
                self.script_id
            )));
        }
        Ok(())
    }
}

/// Configuration parameters for a headless Studio playtest run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioPlaytestConfig {
    /// Deterministic RNG seed.
    pub seed: u64,
    /// Number of fixed ticks to simulate (`1..=36_000`).
    pub ticks: u32,
    /// Target frame rate budget used to evaluate `within_budget` (`15.0..=360.0`).
    pub target_fps: f64,
}

impl Default for StudioPlaytestConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            ticks: 120,
            target_fps: 60.0,
        }
    }
}

impl StudioPlaytestConfig {
    /// Validates tick count and FPS budget bounds.
    pub fn validate(&self) -> EngineResult<()> {
        if self.ticks == 0 || self.ticks > PLAYTEST_MAX_TICKS {
            return Err(EngineError::InvalidArgument(format!(
                "playtest ticks {} must be within 1..={PLAYTEST_MAX_TICKS}",
                self.ticks
            )));
        }
        if !self.target_fps.is_finite() || !(15.0..=360.0).contains(&self.target_fps) {
            return Err(EngineError::InvalidArgument(format!(
                "playtest target_fps {} must be finite and within 15.0..=360.0",
                self.target_fps
            )));
        }
        Ok(())
    }
}

/// Gameplay and authoring balance summary emitted by a headless playtest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaytestBalanceMetrics {
    /// Number of entities present in the scene blueprint.
    pub entity_count: usize,
    /// Total number of attached script records.
    pub script_count: usize,
    /// Number of enabled script attachments.
    pub enabled_script_count: usize,
    /// Number of entities carrying explicit material overrides.
    pub material_count: usize,
    /// Whether scene lighting differs from default values.
    pub has_lighting_override: bool,
    /// Count of verified parries reported by a game harness (0 for base scenes).
    pub parries: u32,
    /// Count of stance breaks reported by a game harness.
    pub stance_breaks: u32,
    /// Count of guard counters reported by a game harness.
    pub guard_counters: u32,
    /// Count of ripostes reported by a game harness.
    pub ripostes: u32,
    /// Count of roll evades reported by a game harness.
    pub roll_evades: u32,
    /// Count of swept weapon hits reported by a game harness.
    pub swept_hits: usize,
    /// Whether runtime hot-reload verification succeeded in the harness.
    pub hot_reload_verified: bool,
    /// Structured balance and authoring warnings.
    pub warnings: Vec<String>,
}

/// Spatial collision and leak metrics emitted by a headless playtest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaytestCollisionMetrics {
    /// Number of overlapping entity bounding sphere pairs detected.
    pub overlap_pairs: usize,
    /// Maximum pairwise penetration depth in meters.
    pub max_penetration: f64,
    /// Number of entities whose position exceeds safe coordinate bounds.
    pub out_of_bounds_entities: usize,
    /// Number of live RHI resource leaks reported after teardown.
    pub rhi_leaks: usize,
}

/// Simulation timing and frame-budget metrics emitted by a headless playtest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaytestPerfMetrics {
    /// Number of simulation ticks executed.
    pub ticks_executed: u32,
    /// Average tick execution time in microseconds.
    pub avg_tick_us: f64,
    /// 95th-percentile tick execution time in microseconds.
    pub p95_tick_us: f64,
    /// Worst-case tick execution time in microseconds.
    pub max_tick_us: f64,
    /// Estimated achievable FPS derived from `avg_tick_us`.
    pub estimated_fps: f64,
    /// Configured target FPS budget.
    pub budget_fps: f64,
    /// Whether `estimated_fps >= budget_fps`.
    pub within_budget: bool,
}

/// Structured diagnostics report returned by [`AiStudioSession::run_headless_playtest`]
/// and game-level automated playtest harnesses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioPlaytestReport {
    /// Schema version matching [`STUDIO_DOCUMENT_VERSION`].
    pub schema_version: u32,
    /// Overall pass/fail verdict across bounds, leaks, and budget checks.
    pub passed: bool,
    /// Deterministic FNV-1a 64-bit digest of the playtest simulation state.
    pub state_digest: u64,
    /// Authoring and gameplay balance metrics.
    pub balance: PlaytestBalanceMetrics,
    /// Spatial collision and RHI leak metrics.
    pub collision: PlaytestCollisionMetrics,
    /// Per-tick timing and budget metrics.
    pub perf: PlaytestPerfMetrics,
}

impl StudioPlaytestReport {
    /// Serializes this report to compact JSON.
    pub fn to_json(&self) -> EngineResult<String> {
        serde_json::to_string(self).map_err(|err| {
            EngineError::Internal(format!("failed to serialize playtest report: {err}"))
        })
    }

    /// Parses a [`StudioPlaytestReport`] from JSON.
    pub fn from_json(json: &str) -> EngineResult<Self> {
        serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to parse playtest report JSON: {err}"))
        })
    }
}

/// Validated atomic command accepted by the AI-Native Game Creation Studio bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum AiStudioCommand {
    /// Spawns a new blueprint entity with an explicit transform and optional parent.
    SpawnEntity {
        /// Unique positive blueprint entity identifier.
        id: u64,
        /// Human-readable entity label.
        name: String,
        /// Optional parent blueprint entity identifier.
        parent_id: Option<u64>,
        /// World/local position `[x, y, z]` in `f64` precision.
        position: [f64; 3],
        /// Rotation quaternion `[x, y, z, w]` in `f64` precision.
        rotation: [f64; 4],
        /// Local scale `[x, y, z]`.
        scale: [f32; 3],
    },
    /// Removes an existing blueprint entity (rejected if it still has live children).
    DespawnEntity {
        /// Blueprint entity identifier to remove.
        id: u64,
    },
    /// Updates an existing entity's local transform.
    SetTransform {
        /// Target blueprint entity identifier.
        id: u64,
        /// Replacement position `[x, y, z]`.
        position: [f64; 3],
        /// Replacement rotation quaternion `[x, y, z, w]`.
        rotation: [f64; 4],
        /// Replacement scale `[x, y, z]`.
        scale: [f32; 3],
    },
    /// Assigns or replaces the PBR material override for an existing entity.
    SetMaterial {
        /// Target blueprint entity identifier.
        entity_id: u64,
        /// Validated material specification.
        material: StudioMaterialSpec,
    },
    /// Replaces scene-wide directional lighting and atmosphere settings.
    SetLighting {
        /// Validated lighting specification.
        lighting: StudioLightingSpec,
    },
    /// Attaches or replaces a Luau script module on an existing entity.
    AttachScript {
        /// Target blueprint entity identifier.
        entity_id: u64,
        /// Validated script attachment specification.
        script: StudioScriptAttachment,
    },
    /// Detaches a script module from an existing entity by `script_id`.
    DetachScript {
        /// Target blueprint entity identifier.
        entity_id: u64,
        /// Identifier of the script attachment to remove.
        script_id: String,
    },
    /// Executes a deterministic headless playtest against the current document state.
    RunPlaytest {
        /// Playtest seed, tick count, and FPS budget configuration.
        config: StudioPlaytestConfig,
    },
}

/// Ordered transactional batch of [`AiStudioCommand`] operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiStudioCommandBatch {
    /// Batch schema version (must equal [`STUDIO_DOCUMENT_VERSION`]).
    pub version: u32,
    /// Human-readable transaction label recorded in undo/redo history.
    pub label: String,
    /// Commands applied sequentially with full atomic rollback on any failure.
    pub commands: Vec<AiStudioCommand>,
}

impl AiStudioCommandBatch {
    /// Creates a new versioned command batch.
    pub fn new(label: impl Into<String>, commands: Vec<AiStudioCommand>) -> Self {
        Self {
            version: STUDIO_DOCUMENT_VERSION,
            label: label.into(),
            commands,
        }
    }

    /// Serializes this batch to JSON.
    pub fn to_json(&self) -> EngineResult<String> {
        serde_json::to_string_pretty(self).map_err(|err| {
            EngineError::Internal(format!("failed to serialize studio command batch: {err}"))
        })
    }

    /// Parses and version-checks an [`AiStudioCommandBatch`] from JSON.
    pub fn from_json(json: &str) -> EngineResult<Self> {
        let batch: Self = serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to parse studio command batch JSON: {err}"))
        })?;
        if batch.version != STUDIO_DOCUMENT_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported studio command batch version {} (expected {STUDIO_DOCUMENT_VERSION})",
                batch.version
            )));
        }
        if batch.label.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "studio command batch label must not be empty".to_owned(),
            ));
        }
        Ok(batch)
    }
}

/// Receipt returned after an [`AiStudioCommandBatch`] commits atomically.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiStudioBatchReceipt {
    /// Committed transaction label.
    pub label: String,
    /// Number of commands executed in the batch.
    pub commands_applied: usize,
    /// Diagnostics from the last `RunPlaytest` command in the batch, if any.
    pub playtest_report: Option<StudioPlaytestReport>,
    /// Undo stack depth immediately after committing the batch.
    pub undo_depth: usize,
}

/// Complete versioned authoring document managed by [`AiStudioSession`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudioDocument {
    /// Document schema version (must equal [`STUDIO_DOCUMENT_VERSION`]).
    pub version: u32,
    /// Top-level project manifest metadata.
    pub manifest: ProjectManifest,
    /// Entity transform and hierarchy blueprint.
    pub blueprint: SceneBlueprint,
    /// Per-entity material overrides keyed by blueprint entity ID.
    pub materials: BTreeMap<u64, StudioMaterialSpec>,
    /// Scene-wide lighting and atmosphere specification.
    pub lighting: StudioLightingSpec,
    /// Per-entity attached scripts keyed by blueprint entity ID.
    pub scripts: BTreeMap<u64, Vec<StudioScriptAttachment>>,
}

impl StudioDocument {
    /// Creates an empty validated document from a [`ProjectManifest`].
    pub fn new(manifest: ProjectManifest) -> Self {
        let scene_name = manifest.entry_scene.clone();
        Self {
            version: STUDIO_DOCUMENT_VERSION,
            manifest,
            blueprint: SceneBlueprint::new(scene_name),
            materials: BTreeMap::new(),
            lighting: StudioLightingSpec::default(),
            scripts: BTreeMap::new(),
        }
    }

    /// Validates schema version, manifest, blueprint acyclicity, lighting,
    /// materials, and script references against existing blueprint entities.
    pub fn validate(&self) -> EngineResult<()> {
        if self.version != STUDIO_DOCUMENT_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported studio document version {} (expected {STUDIO_DOCUMENT_VERSION})",
                self.version
            )));
        }
        self.manifest.validate()?;
        self.blueprint.validate()?;
        self.lighting.validate()?;

        let entity_ids: BTreeSet<u64> = self.blueprint.entities.iter().map(|e| e.id).collect();
        for (&entity_id, material) in &self.materials {
            if !entity_ids.contains(&entity_id) {
                return Err(EngineError::NotFound(format!(
                    "material references missing entity {entity_id}"
                )));
            }
            material.validate()?;
        }
        for (&entity_id, attachments) in &self.scripts {
            if !entity_ids.contains(&entity_id) {
                return Err(EngineError::NotFound(format!(
                    "script attachment references missing entity {entity_id}"
                )));
            }
            let mut seen_scripts = BTreeSet::new();
            for script in attachments {
                script.validate()?;
                if !seen_scripts.insert(script.script_id.as_str()) {
                    return Err(EngineError::InvalidArgument(format!(
                        "duplicate script '{}' attached to entity {entity_id}",
                        script.script_id
                    )));
                }
            }
        }
        Ok(())
    }

    /// Validates and serializes this document to formatted JSON.
    pub fn to_json(&self) -> EngineResult<String> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|err| {
            EngineError::Internal(format!("failed to serialize studio document: {err}"))
        })
    }

    /// Parses and validates a [`StudioDocument`] from JSON.
    pub fn from_json(json: &str) -> EngineResult<Self> {
        let doc: Self = serde_json::from_str(json).map_err(|err| {
            EngineError::CorruptData(format!("failed to parse studio document JSON: {err}"))
        })?;
        doc.validate()?;
        Ok(doc)
    }
}

/// Snapshot pair recorded for each committed Studio mutation transaction.
#[derive(Debug, Clone, PartialEq)]
struct StudioTransaction {
    label: String,
    before: StudioDocument,
    after: StudioDocument,
}

/// Bounded transactional undo/redo history for [`StudioDocument`] edits.
#[derive(Debug, Clone)]
pub struct StudioTransactionHistory {
    capacity: usize,
    undo_stack: VecDeque<StudioTransaction>,
    redo_stack: VecDeque<StudioTransaction>,
}

impl StudioTransactionHistory {
    /// Creates an empty transaction history retaining at most `capacity` entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            undo_stack: VecDeque::with_capacity(capacity.min(64)),
            redo_stack: VecDeque::new(),
        }
    }

    /// Returns the maximum number of retained undo transactions.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of transactions available to undo.
    #[inline]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Returns the number of transactions available to redo.
    #[inline]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Returns `true` when at least one transaction can be undone.
    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns `true` when at least one transaction can be redone.
    #[inline]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Returns the label of the most recent undoable transaction, if any.
    #[inline]
    pub fn peek_undo_label(&self) -> Option<&str> {
        self.undo_stack.back().map(|tx| tx.label.as_str())
    }

    fn record(&mut self, label: String, before: StudioDocument, after: StudioDocument) {
        self.redo_stack.clear();
        if self.capacity == 0 {
            return;
        }
        if self.undo_stack.len() == self.capacity {
            let _ = self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(StudioTransaction {
            label,
            before,
            after,
        });
    }

    fn pop_undo(&mut self) -> Option<StudioTransaction> {
        let tx = self.undo_stack.pop_back()?;
        let cloned = tx.clone();
        self.redo_stack.push_back(tx);
        Some(cloned)
    }

    fn pop_redo(&mut self) -> Option<StudioTransaction> {
        let tx = self.redo_stack.pop_back()?;
        let cloned = tx.clone();
        self.undo_stack.push_back(tx);
        Some(cloned)
    }
}

impl Default for StudioTransactionHistory {
    fn default() -> Self {
        Self::new(DEFAULT_STUDIO_HISTORY_CAPACITY)
    }
}

/// Stateful AI-Native Studio session managing a validated [`StudioDocument`],
/// atomic command execution with rollback, undo/redo, ECS sync, and headless playtests.
#[derive(Debug, Clone)]
pub struct AiStudioSession {
    document: StudioDocument,
    history: StudioTransactionHistory,
}

impl AiStudioSession {
    /// Creates a new session initialized from `manifest` with default history capacity.
    pub fn new(manifest: ProjectManifest) -> EngineResult<Self> {
        Self::from_document(StudioDocument::new(manifest))
    }

    /// Creates a new session from an existing [`StudioDocument`], validating it first.
    pub fn from_document(document: StudioDocument) -> EngineResult<Self> {
        document.validate()?;
        Ok(Self {
            document,
            history: StudioTransactionHistory::default(),
        })
    }

    /// Creates a new session with a custom transaction undo history capacity.
    pub fn with_history_capacity(document: StudioDocument, capacity: usize) -> EngineResult<Self> {
        document.validate()?;
        Ok(Self {
            document,
            history: StudioTransactionHistory::new(capacity),
        })
    }

    /// Returns a read-only view of the active [`StudioDocument`].
    #[inline]
    pub const fn document(&self) -> &StudioDocument {
        &self.document
    }

    /// Returns a read-only view of the bounded transaction history.
    #[inline]
    pub const fn history(&self) -> &StudioTransactionHistory {
        &self.history
    }

    /// Returns `true` if a committed transaction can be undone.
    #[inline]
    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Returns `true` if an undone transaction can be redone.
    #[inline]
    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Returns the number of committed transactions available to undo.
    #[inline]
    pub fn undo_len(&self) -> usize {
        self.history.undo_len()
    }

    /// Returns the number of undone transactions available to redo.
    #[inline]
    pub fn redo_len(&self) -> usize {
        self.history.redo_len()
    }

    /// Executes a single command as an atomic one-command transaction.
    pub fn execute_command(
        &mut self,
        command: AiStudioCommand,
    ) -> EngineResult<Option<StudioPlaytestReport>> {
        let label = command_label(&command).to_owned();
        let batch = AiStudioCommandBatch::new(label, vec![command]);
        Ok(self.execute_batch(&batch)?.playtest_report)
    }

    /// Executes `batch` against an isolated working clone of the active document.
    ///
    /// If any command or the final document/blueprint validation fails, the active
    /// document and undo/redo history remain completely unchanged (atomic rollback).
    pub fn execute_batch(
        &mut self,
        batch: &AiStudioCommandBatch,
    ) -> EngineResult<AiStudioBatchReceipt> {
        if batch.version != STUDIO_DOCUMENT_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported studio command batch version {} (expected {STUDIO_DOCUMENT_VERSION})",
                batch.version
            )));
        }
        if batch.label.trim().is_empty() {
            return Err(EngineError::InvalidArgument(
                "studio command batch label must not be empty".to_owned(),
            ));
        }

        let mut working = self.document.clone();
        let mut last_report: Option<StudioPlaytestReport> = None;

        for command in &batch.commands {
            if let Some(report) = apply_command_to_doc(&mut working, command)? {
                last_report = Some(report);
            }
        }

        working.blueprint.validate()?;
        working.validate()?;

        let mutated = working != self.document;
        if mutated {
            let before = std::mem::replace(&mut self.document, working.clone());
            self.history.record(batch.label.clone(), before, working);
        }

        Ok(AiStudioBatchReceipt {
            label: batch.label.clone(),
            commands_applied: batch.commands.len(),
            playtest_report: last_report,
            undo_depth: self.history.undo_len(),
        })
    }

    /// Reverts the most recent committed mutation transaction, returning its label.
    pub fn undo(&mut self) -> Option<String> {
        let tx = self.history.pop_undo()?;
        self.document = tx.before;
        Some(tx.label)
    }

    /// Reapplies the most recently undone mutation transaction, returning its label.
    pub fn redo(&mut self) -> Option<String> {
        let tx = self.history.pop_redo()?;
        self.document = tx.after;
        Some(tx.label)
    }

    /// Spawns the active blueprint hierarchy into a target ECS [`World`] and returns
    /// the mapping from blueprint entity ID to live [`EntityId`].
    pub fn sync_to_ecs(&self, world: &mut World) -> EngineResult<BTreeMap<u64, EntityId>> {
        self.document.blueprint.validate()?;
        let mut id_map = BTreeMap::new();
        for entry in &self.document.blueprint.entities {
            let entity = world.spawn()?;
            let _ = world.insert(entity, LocalTransform(entry.to_transform()))?;
            id_map.insert(entry.id, entity);
        }
        for entry in &self.document.blueprint.entities {
            if let Some(parent_id) = entry.parent_id
                && let (Some(&child_ent), Some(&parent_ent)) =
                    (id_map.get(&entry.id), id_map.get(&parent_id))
            {
                let _ = world.insert(child_ent, Parent(parent_ent))?;
            }
        }
        Ok(id_map)
    }

    /// Registers `script_id` inside `document.manifest.scripts` if not already present.
    pub fn register_script_path(&mut self, script_id: &str) -> EngineResult<()> {
        let trimmed = script_id.trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidArgument(
                "script path must not be empty".to_owned(),
            ));
        }
        if !self.document.manifest.scripts.iter().any(|s| s == trimmed) {
            self.document.manifest.scripts.push(trimmed.to_owned());
        }
        self.document.manifest.validate()
    }

    /// Runs a deterministic headless playtest against the active document state.
    pub fn run_headless_playtest(
        &self,
        config: &StudioPlaytestConfig,
    ) -> EngineResult<StudioPlaytestReport> {
        evaluate_document_playtest(&self.document, config)
    }
}

fn command_label(command: &AiStudioCommand) -> &'static str {
    match command {
        AiStudioCommand::SpawnEntity { .. } => "spawn_entity",
        AiStudioCommand::DespawnEntity { .. } => "despawn_entity",
        AiStudioCommand::SetTransform { .. } => "set_transform",
        AiStudioCommand::SetMaterial { .. } => "set_material",
        AiStudioCommand::SetLighting { .. } => "set_lighting",
        AiStudioCommand::AttachScript { .. } => "attach_script",
        AiStudioCommand::DetachScript { .. } => "detach_script",
        AiStudioCommand::RunPlaytest { .. } => "run_playtest",
    }
}

fn apply_command_to_doc(
    doc: &mut StudioDocument,
    command: &AiStudioCommand,
) -> EngineResult<Option<StudioPlaytestReport>> {
    match command {
        AiStudioCommand::SpawnEntity {
            id,
            name,
            parent_id,
            position,
            rotation,
            scale,
        } => {
            if *id == 0 {
                return Err(EngineError::InvalidArgument(
                    "entity id must be strictly positive".to_owned(),
                ));
            }
            if name.trim().is_empty() {
                return Err(EngineError::InvalidArgument(format!(
                    "entity {id} name must not be empty"
                )));
            }
            if doc.blueprint.entities.iter().any(|e| e.id == *id) {
                return Err(EngineError::InvalidArgument(format!(
                    "entity {id} already exists"
                )));
            }
            if let Some(pid) = parent_id
                && !doc.blueprint.entities.iter().any(|e| e.id == *pid)
            {
                return Err(EngineError::NotFound(format!(
                    "parent entity {pid} not found for child {id}"
                )));
            }
            let entry = SceneEntityEntry {
                id: *id,
                name: name.clone(),
                parent_id: *parent_id,
                position: *position,
                rotation: *rotation,
                scale: *scale,
            };
            entry.validate()?;
            doc.blueprint.entities.push(entry);
            doc.blueprint.version = SCENE_BLUEPRINT_VERSION;
            Ok(None)
        }
        AiStudioCommand::DespawnEntity { id } => {
            if doc
                .blueprint
                .entities
                .iter()
                .any(|e| e.parent_id == Some(*id))
            {
                return Err(EngineError::InvalidArgument(format!(
                    "cannot despawn entity {id} while it still has live child entities"
                )));
            }
            let Some(idx) = doc.blueprint.entities.iter().position(|e| e.id == *id) else {
                return Err(EngineError::NotFound(format!(
                    "entity {id} not found for despawn"
                )));
            };
            let _ = doc.blueprint.entities.remove(idx);
            let _ = doc.materials.remove(id);
            let _ = doc.scripts.remove(id);
            Ok(None)
        }
        AiStudioCommand::SetTransform {
            id,
            position,
            rotation,
            scale,
        } => {
            let Some(entry) = doc.blueprint.entities.iter_mut().find(|e| e.id == *id) else {
                return Err(EngineError::NotFound(format!(
                    "entity {id} not found for set_transform"
                )));
            };
            let updated = SceneEntityEntry {
                id: entry.id,
                name: entry.name.clone(),
                parent_id: entry.parent_id,
                position: *position,
                rotation: *rotation,
                scale: *scale,
            };
            updated.validate()?;
            *entry = updated;
            Ok(None)
        }
        AiStudioCommand::SetMaterial {
            entity_id,
            material,
        } => {
            if !doc.blueprint.entities.iter().any(|e| e.id == *entity_id) {
                return Err(EngineError::NotFound(format!(
                    "entity {entity_id} not found for set_material"
                )));
            }
            material.validate()?;
            let _ = doc.materials.insert(*entity_id, material.clone());
            Ok(None)
        }
        AiStudioCommand::SetLighting { lighting } => {
            lighting.validate()?;
            doc.lighting = lighting.clone();
            Ok(None)
        }
        AiStudioCommand::AttachScript { entity_id, script } => {
            if !doc.blueprint.entities.iter().any(|e| e.id == *entity_id) {
                return Err(EngineError::NotFound(format!(
                    "entity {entity_id} not found for attach_script"
                )));
            }
            script.validate()?;
            let list = doc.scripts.entry(*entity_id).or_default();
            if let Some(existing) = list.iter_mut().find(|s| s.script_id == script.script_id) {
                *existing = script.clone();
            } else {
                list.push(script.clone());
            }
            Ok(None)
        }
        AiStudioCommand::DetachScript {
            entity_id,
            script_id,
        } => {
            if !doc.blueprint.entities.iter().any(|e| e.id == *entity_id) {
                return Err(EngineError::NotFound(format!(
                    "entity {entity_id} not found for detach_script"
                )));
            }
            let Some(list) = doc.scripts.get_mut(entity_id) else {
                return Err(EngineError::NotFound(format!(
                    "script '{script_id}' not attached to entity {entity_id}"
                )));
            };
            let Some(idx) = list.iter().position(|s| s.script_id == *script_id) else {
                return Err(EngineError::NotFound(format!(
                    "script '{script_id}' not attached to entity {entity_id}"
                )));
            };
            let _ = list.remove(idx);
            if list.is_empty() {
                let _ = doc.scripts.remove(entity_id);
            }
            Ok(None)
        }
        AiStudioCommand::RunPlaytest { config } => {
            let report = evaluate_document_playtest(doc, config)?;
            Ok(Some(report))
        }
    }
}

fn evaluate_document_playtest(
    doc: &StudioDocument,
    config: &StudioPlaytestConfig,
) -> EngineResult<StudioPlaytestReport> {
    doc.validate()?;
    config.validate()?;

    let mut world = World::new();
    let mut id_map = BTreeMap::new();
    for entry in &doc.blueprint.entities {
        let entity = world.spawn()?;
        let _ = world.insert(entity, LocalTransform(entry.to_transform()))?;
        id_map.insert(entry.id, entity);
    }
    for entry in &doc.blueprint.entities {
        if let Some(parent_id) = entry.parent_id
            && let (Some(&child_ent), Some(&parent_ent)) =
                (id_map.get(&entry.id), id_map.get(&parent_id))
        {
            let _ = world.insert(child_ent, Parent(parent_ent))?;
        }
    }

    let mut rng = SeededRng::new(config.seed);
    let mut tick_durations_us = Vec::with_capacity(config.ticks as usize);
    let mut digest_input = Vec::with_capacity(64);
    digest_input.extend_from_slice(&config.seed.to_le_bytes());
    digest_input.extend_from_slice(&config.ticks.to_le_bytes());
    digest_input.extend_from_slice(&(doc.blueprint.entities.len() as u64).to_le_bytes());
    let mut state_digest = fnv1a_64(&digest_input);

    for tick in 0..config.ticks {
        #[cfg(not(target_arch = "wasm32"))]
        let tick_start = std::time::Instant::now();

        propagate_transforms(&mut world)?;
        let jitter = rng.next_u64();
        let mut tick_buf = [0_u8; 20];
        tick_buf[0..4].copy_from_slice(&tick.to_le_bytes());
        tick_buf[4..12].copy_from_slice(&state_digest.to_le_bytes());
        tick_buf[12..20].copy_from_slice(&jitter.to_le_bytes());
        state_digest = fnv1a_64(&tick_buf);

        #[cfg(not(target_arch = "wasm32"))]
        let elapsed_us = tick_start.elapsed().as_secs_f64() * 1_000_000.0;
        #[cfg(target_arch = "wasm32")]
        let elapsed_us = 0.0_f64;

        tick_durations_us.push(elapsed_us);
    }

    // Spatial overlap (sphere approximation using max scale axis * 0.5) & OOB checks.
    let mut out_of_bounds_entities = 0_usize;
    let mut overlap_pairs = 0_usize;
    let mut max_penetration = 0.0_f64;
    let entries = &doc.blueprint.entities;
    for entry in entries {
        if entry
            .position
            .iter()
            .any(|coord| coord.abs() > PLAYTEST_MAX_WORLD_COORD)
        {
            out_of_bounds_entities += 1;
        }
    }
    for i in 0..entries.len() {
        let a = &entries[i];
        let ra = f64::from(a.scale[0].abs().max(a.scale[1].abs()).max(a.scale[2].abs())) * 0.5;
        for b in &entries[(i + 1)..] {
            let rb = f64::from(b.scale[0].abs().max(b.scale[1].abs()).max(b.scale[2].abs())) * 0.5;
            let dx = a.position[0] - b.position[0];
            let dy = a.position[1] - b.position[1];
            let dz = a.position[2] - b.position[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            let penetration = (ra + rb) - dist;
            if penetration > 1e-4 {
                overlap_pairs += 1;
                if penetration > max_penetration {
                    max_penetration = penetration;
                }
            }
        }
    }

    let script_count: usize = doc.scripts.values().map(Vec::len).sum();
    let enabled_script_count: usize = doc
        .scripts
        .values()
        .flat_map(|list| list.iter())
        .filter(|s| s.enabled)
        .count();

    let mut warnings = Vec::new();
    if entries.is_empty() {
        warnings.push("scene contains no entities".to_owned());
    }
    if overlap_pairs > 0 {
        warnings.push(format!(
            "detected {overlap_pairs} overlapping entity sphere pair(s) (max penetration {max_penetration:.3} m)"
        ));
    }
    if out_of_bounds_entities > 0 {
        warnings.push(format!(
            "detected {out_of_bounds_entities} out-of-bounds entity(s) beyond {PLAYTEST_MAX_WORLD_COORD} m"
        ));
    }
    if script_count > 0 && enabled_script_count == 0 {
        warnings.push("all attached scripts are currently disabled".to_owned());
    }

    tick_durations_us.sort_by(f64::total_cmp);
    let total_us: f64 = tick_durations_us.iter().sum();
    let avg_tick_us = if tick_durations_us.is_empty() {
        0.0
    } else {
        total_us / (tick_durations_us.len() as f64)
    };
    let p95_idx = ((tick_durations_us.len().saturating_sub(1)) as f64 * 0.95).round() as usize;
    let p95_tick_us = tick_durations_us.get(p95_idx).copied().unwrap_or(0.0);
    let max_tick_us = tick_durations_us.last().copied().unwrap_or(0.0);
    let estimated_fps = if avg_tick_us <= 1e-3 {
        1_000_000.0
    } else {
        1_000_000.0 / avg_tick_us
    };
    let within_budget = estimated_fps >= config.target_fps;

    let mut final_hash_buf = [0_u8; 24];
    final_hash_buf[0..8].copy_from_slice(&state_digest.to_le_bytes());
    final_hash_buf[8..16].copy_from_slice(&(overlap_pairs as u64).to_le_bytes());
    final_hash_buf[16..24].copy_from_slice(&(entries.len() as u64).to_le_bytes());
    let final_digest = fnv1a_64(&final_hash_buf);

    let passed = out_of_bounds_entities == 0 && within_budget;

    Ok(StudioPlaytestReport {
        schema_version: STUDIO_DOCUMENT_VERSION,
        passed,
        state_digest: final_digest,
        balance: PlaytestBalanceMetrics {
            entity_count: entries.len(),
            script_count,
            enabled_script_count,
            material_count: doc.materials.len(),
            has_lighting_override: doc.lighting != StudioLightingSpec::default(),
            parries: 0,
            stance_breaks: 0,
            guard_counters: 0,
            ripostes: 0,
            roll_evades: 0,
            swept_hits: 0,
            hot_reload_verified: false,
            warnings,
        },
        collision: PlaytestCollisionMetrics {
            overlap_pairs,
            max_penetration,
            out_of_bounds_entities,
            rhi_leaks: 0,
        },
        perf: PlaytestPerfMetrics {
            ticks_executed: config.ticks,
            avg_tick_us,
            p95_tick_us,
            max_tick_us,
            estimated_fps,
            budget_fps: config.target_fps,
            within_budget,
        },
    })
}

fn validate_slug(value: &str, field_name: &str) -> EngineResult<()> {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(EngineError::InvalidArgument(format!(
            "{field_name} length must be within 1..=64 ASCII characters"
        )));
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(EngineError::InvalidArgument(format!(
            "{field_name} must start with a lowercase ASCII letter or digit"
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(EngineError::InvalidArgument(format!(
            "{field_name} must contain only lowercase ASCII letters, digits, '-', or '_'"
        )));
    }
    Ok(())
}
