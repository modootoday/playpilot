//! Data-driven headless runtime executing arbitrary PlayPilot projects and `.pppak`
//! bundles using `pp-ecs`, `pp-physics`, and sandboxed `pp-script` Luau VMs.

use std::collections::BTreeMap;
use std::path::Path;

use pp_assets::{AssetKind, PakReader};
use pp_base::{EngineError, EngineResult, fnv1a_64};
use pp_ecs::{GlobalTransform, LocalTransform, Parent, World, propagate_transforms};
use pp_physics::{
    BodyKind, BuiltinPhysicsWorld, ColliderShapeDesc, FIXED_STEP_DT, PhysicsBackend,
    PhysicsBodyDesc,
};
use pp_script::{BudgetKind, LuauRuntime, ScriptBudget, ScriptHealth, ScriptId};
use serde::{Deserialize, Serialize};

use crate::project::StudioProject;
use crate::scene::SceneBlueprint;

const MAX_RUNTIME_TICKS: u32 = 36_000;

/// Execution configuration for [`ProjectRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRunConfig {
    /// Number of deterministic 60 Hz simulation ticks to execute (`1..=36_000`).
    pub ticks: u32,
}

impl Default for ProjectRunConfig {
    fn default() -> Self {
        Self { ticks: 60 }
    }
}

impl ProjectRunConfig {
    /// Validates tick count bounds.
    pub fn validate(&self) -> EngineResult<()> {
        if self.ticks == 0 || self.ticks > MAX_RUNTIME_TICKS {
            return Err(EngineError::InvalidArgument(format!(
                "ticks must be within 1..={MAX_RUNTIME_TICKS}, got {}",
                self.ticks
            )));
        }
        Ok(())
    }
}

/// Deterministic summary emitted by [`ProjectRuntime`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRunReport {
    /// Project slug or scene name.
    pub project_id: String,
    /// Input source kind (`"project_dir"` or `"pppak"`).
    pub source_kind: String,
    /// Total 60 Hz simulation ticks executed.
    pub ticks_executed: u32,
    /// Entities spawned into the ECS [`World`].
    pub entities_spawned: usize,
    /// Scripts loaded into the sandboxed Luau VM.
    pub scripts_loaded: usize,
    /// Scripts still in `Active` health at run completion.
    pub active_scripts: usize,
    /// Scripts quarantined due to repeated runtime faults.
    pub quarantined_scripts: usize,
    /// Cumulative fixed physics substeps executed.
    pub physics_substeps: u32,
    /// Entry count when booted from a `.pppak` bundle (`0` for directory runs).
    pub pak_entries: usize,
    /// Deterministic FNV-1a 64-bit state digest.
    pub state_digest: u64,
    /// `true` when all ticks completed with zero quarantined scripts.
    pub passed: bool,
}

/// Game-agnostic headless runtime executing projects directly from disk or `.pppak`.
pub struct ProjectRuntime;

impl ProjectRuntime {
    /// Opens a disk-backed [`StudioProject`] and runs its blueprint and enabled scripts
    /// headlessly for `config.ticks` fixed 60 Hz ticks.
    pub fn run_project_dir(
        root: impl AsRef<Path>,
        config: &ProjectRunConfig,
    ) -> EngineResult<ProjectRunReport> {
        config.validate()?;
        let project = StudioProject::open(root)?;
        let doc = project.session().document();

        let mut scripts: BTreeMap<String, String> = BTreeMap::new();
        for attachments in doc.scripts.values() {
            for attachment in attachments {
                if attachment.enabled {
                    scripts.insert(attachment.script_id.clone(), attachment.source.clone());
                }
            }
        }

        execute_headless(
            doc.manifest.project_id.clone(),
            "project_dir",
            &doc.blueprint,
            &scripts,
            0,
            config.ticks,
        )
    }

    /// Opens a cooked `.pppak` archive via [`PakReader`], decodes its `Scene` blueprint and
    /// all `Script` entries, and executes them headlessly for `config.ticks` fixed 60 Hz ticks.
    pub fn run_pak_file(
        pak_path: impl AsRef<Path>,
        config: &ProjectRunConfig,
    ) -> EngineResult<ProjectRunReport> {
        config.validate()?;
        let reader = PakReader::open_file(pak_path)?;
        let pak_entries = reader.entry_count();

        let mut scene_bytes: Option<&[u8]> = None;
        let mut scripts: BTreeMap<String, String> = BTreeMap::new();
        for entry in reader.list_entries() {
            match entry.kind {
                AssetKind::Scene if scene_bytes.is_none() => {
                    scene_bytes = Some(reader.read_bytes(entry.id)?);
                }
                AssetKind::Script => {
                    let bytes = reader.read_bytes(entry.id)?;
                    let src = std::str::from_utf8(bytes).map_err(|err| {
                        EngineError::CorruptData(format!(
                            "script asset {} is not valid UTF-8: {err}",
                            entry.id
                        ))
                    })?;
                    scripts.insert(entry.id.to_string(), src.to_owned());
                }
                _ => {}
            }
        }

        let scene_raw = scene_bytes.ok_or_else(|| {
            EngineError::NotFound("pppak bundle contains no Scene blueprint entry".to_owned())
        })?;
        let scene_str = std::str::from_utf8(scene_raw).map_err(|err| {
            EngineError::CorruptData(format!("scene blueprint is not valid UTF-8: {err}"))
        })?;
        let blueprint = SceneBlueprint::deserialize(scene_str)?;

        execute_headless(
            blueprint.name.clone(),
            "pppak",
            &blueprint,
            &scripts,
            pak_entries,
            config.ticks,
        )
    }
}

fn execute_headless(
    project_id: String,
    source_kind: &str,
    blueprint: &SceneBlueprint,
    scripts: &BTreeMap<String, String>,
    pak_entries: usize,
    ticks: u32,
) -> EngineResult<ProjectRunReport> {
    blueprint.validate()?;

    let mut world = World::new();
    let mut physics = BuiltinPhysicsWorld::new();
    let mut id_map = BTreeMap::new();

    for entry in &blueprint.entities {
        let entity = world.spawn()?;
        let transform = entry.to_transform();
        let _ = world.insert(entity, LocalTransform(transform))?;
        let desc = PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            transform.position,
            ColliderShapeDesc::sphere(0.5),
        );
        let _ = physics.create_body(&desc)?;
        id_map.insert(entry.id, entity);
    }
    for entry in &blueprint.entities {
        if let Some(parent_id) = entry.parent_id
            && let (Some(&child_ent), Some(&parent_ent)) =
                (id_map.get(&entry.id), id_map.get(&parent_id))
        {
            let _ = world.insert(child_ent, Parent(parent_ent))?;
        }
    }

    let mut luau = LuauRuntime::new(ScriptBudget::headless_ci())?;
    let mut script_ids = Vec::with_capacity(scripts.len());
    for (name, source) in scripts {
        let id = ScriptId::new(name.clone());
        luau.load_script(id.clone(), source)?;
        if let Err(err) = luau.call_hook(&id, "on_init", &[], BudgetKind::Init)
            && !matches!(err, EngineError::NotFound(_))
        {
            return Err(err);
        }
        script_ids.push(id);
    }

    let mut physics_substeps = 0u32;
    for _ in 0..ticks {
        let _ = luau.tick_all(f64::from(FIXED_STEP_DT));
        let _ = luau.apply_commands_to_world(&mut world)?;
        let _ = propagate_transforms(&mut world)?;
        physics_substeps = physics_substeps.saturating_add(physics.step(FIXED_STEP_DT)?);
    }

    let mut active_scripts = 0usize;
    let mut quarantined_scripts = 0usize;
    for id in &script_ids {
        if let Some(stats) = luau.script_stats(id) {
            match stats.health {
                ScriptHealth::Active => active_scripts = active_scripts.saturating_add(1),
                ScriptHealth::Quarantined { .. } => {
                    quarantined_scripts = quarantined_scripts.saturating_add(1);
                }
            }
        }
    }

    let mut digest_bytes = Vec::with_capacity(32 + id_map.len() * 68);
    digest_bytes.extend_from_slice(&ticks.to_le_bytes());
    digest_bytes.extend_from_slice(&(id_map.len() as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(script_ids.len() as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(physics.body_count() as u64).to_le_bytes());
    for (&bp_id, &ent) in &id_map {
        digest_bytes.extend_from_slice(&bp_id.to_le_bytes());
        if let Some(global) = world.get::<GlobalTransform>(ent) {
            let t = global.0;
            for v in [t.position.x, t.position.y, t.position.z] {
                digest_bytes.extend_from_slice(&v.to_le_bytes());
            }
            for v in [t.rotation.x, t.rotation.y, t.rotation.z, t.rotation.w] {
                digest_bytes.extend_from_slice(&v.to_le_bytes());
            }
            for v in [t.scale.x, t.scale.y, t.scale.z] {
                digest_bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    let state_digest = fnv1a_64(&digest_bytes);
    let passed = quarantined_scripts == 0;

    Ok(ProjectRunReport {
        project_id,
        source_kind: source_kind.to_owned(),
        ticks_executed: ticks,
        entities_spawned: id_map.len(),
        scripts_loaded: script_ids.len(),
        active_scripts,
        quarantined_scripts,
        physics_substeps,
        pak_entries,
        state_digest,
        passed,
    })
}
