//! Data-driven headless runtime executing arbitrary PlayPilot projects and `.pppak`
//! bundles across ECS, physics/raycasts, chunk streaming, cooked scene decoding,
//! spatial audio, sandboxed Luau scripting, and the headless AAA render graph.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::active_terrain::ActiveTerrainColliders;
use pp_assets::{
    AssetId, AssetKind, PakReader, PakSceneBundle, decode_scene_bindings_with_transforms,
    validate_node_world_transform,
};
use pp_audio::{
    AudioBackend, AudioBus, AudioListener, NullAudioBackend, SoundPlayDesc, SpatialParams,
    SpatialSourceDesc,
};
use pp_base::{DVec3, EngineError, EngineResult, Vec3, fnv1a_64};
use pp_ecs::{EntityId, GlobalTransform, LocalTransform, Parent, World, propagate_transforms};
use pp_physics::{
    BodyHandle, BodyKind, BuiltinPhysicsWorld, ColliderShapeDesc, FIXED_STEP_DT, PhysicsBackend,
    PhysicsBodyDesc, to_raw_handle,
};
use pp_render::{CookedScene, FrameRenderConfig, build_aaa_frame_graph};
use pp_rhi::NullRhiBackend;
use pp_script::{
    BudgetKind, CameraCommand, LuauRuntime, ScriptBudget, ScriptCameraState, ScriptHealth,
    ScriptId, ScriptRaycastHandler, ScriptRaycastHit,
};
use pp_world::{BakedWorld, BakedWorldLoader};
use serde::{Deserialize, Serialize};

use crate::project::StudioProject;
use crate::scene::SceneBlueprint;

const MAX_RUNTIME_TICKS: u32 = 36_000;
const MIN_STREAM_BUDGET_BYTES: u64 = 1024;
const DEFAULT_STREAM_BUDGET_BYTES: u64 = 32 * 1024 * 1024;
const DEFAULT_RENDER_FRAMES: u32 = 3;
const MAX_RENDER_FRAMES: u32 = 600;
const DEFAULT_CAMERA_POSITION: [f64; 3] = [0.0, 2.0, 6.0];

const fn default_stream_budget_bytes() -> u64 {
    DEFAULT_STREAM_BUDGET_BYTES
}

const fn default_render_frames() -> u32 {
    DEFAULT_RENDER_FRAMES
}

const fn default_camera_position() -> [f64; 3] {
    DEFAULT_CAMERA_POSITION
}

/// Execution configuration for [`ProjectRuntime`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectRunConfig {
    /// Number of deterministic 60 Hz simulation ticks to execute (`1..=36_000`).
    pub ticks: u32,
    /// Logical residency budget in bytes for `.ppworld` chunk streaming (`>= 1024`).
    #[serde(default = "default_stream_budget_bytes")]
    pub stream_budget_bytes: u64,
    /// Number of headless AAA render-graph frames to execute (`0..=600`).
    #[serde(default = "default_render_frames")]
    pub render_frames: u32,
    /// Initial world-space camera position `[x, y, z]` used by streaming, audio, and scripts.
    #[serde(default = "default_camera_position")]
    pub camera_position: [f64; 3],
}

impl Default for ProjectRunConfig {
    fn default() -> Self {
        Self {
            ticks: 60,
            stream_budget_bytes: DEFAULT_STREAM_BUDGET_BYTES,
            render_frames: DEFAULT_RENDER_FRAMES,
            camera_position: DEFAULT_CAMERA_POSITION,
        }
    }
}

impl ProjectRunConfig {
    /// Validates tick count, streaming budget, render-frame count, and camera coordinates.
    pub fn validate(&self) -> EngineResult<()> {
        if self.ticks == 0 || self.ticks > MAX_RUNTIME_TICKS {
            return Err(EngineError::InvalidArgument(format!(
                "ticks must be within 1..={MAX_RUNTIME_TICKS}, got {}",
                self.ticks
            )));
        }
        if self.stream_budget_bytes < MIN_STREAM_BUDGET_BYTES {
            return Err(EngineError::InvalidArgument(format!(
                "stream_budget_bytes must be >= {MIN_STREAM_BUDGET_BYTES}, got {}",
                self.stream_budget_bytes
            )));
        }
        if self.render_frames > MAX_RENDER_FRAMES {
            return Err(EngineError::InvalidArgument(format!(
                "render_frames must be within 0..={MAX_RENDER_FRAMES}, got {}",
                self.render_frames
            )));
        }
        if !self.camera_position.iter().all(|v| v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "camera_position coordinates must be finite".to_owned(),
            ));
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
    /// Number of `.ppbindings` scenes decoded via [`CookedScene::from_pak`].
    pub cooked_scenes_decoded: usize,
    /// Total mesh parts decoded across cooked scenes.
    pub cooked_parts_decoded: usize,
    /// Total materials decoded across cooked scenes.
    pub cooked_materials_decoded: usize,
    /// Total skeletal rigs decoded across cooked scenes.
    pub cooked_rigs_decoded: usize,
    /// Total mesh node instances across cooked `.ppbindings` entries.
    pub cooked_node_instances: usize,
    /// Mesh node instances carrying a validated `PPSB v2` `f64` world transform.
    pub cooked_world_transforms_verified: usize,
    /// Number of `.ppworld` baked chunks resident at run completion.
    pub world_chunks_loaded: usize,
    /// Number of streamed assets resident inside the `.ppworld` resolver.
    pub streamed_assets_resident: usize,
    /// Logical streamed bytes currently occupied inside the `.ppworld` resolver.
    pub stream_used_bytes: u64,
    /// Audio cues played through [`NullAudioBackend`].
    pub audio_cues_played: usize,
    /// Animation triggers emitted by Luau scripts.
    pub anim_triggers_emitted: usize,
    /// Camera commands applied from Luau scripts.
    pub camera_commands_applied: usize,
    /// Distinct world flags mutated by Luau scripts.
    pub world_flags_set: usize,
    /// Total physics raycasts served to Luau scripts.
    pub raycasts_served: u64,
    /// Number of headless AAA render-graph frames executed.
    pub render_frames_executed: u32,
    /// Live RHI resource leaks remaining after render-graph execution.
    pub rhi_leaks: u64,
    /// Deterministic FNV-1a 64-bit state digest.
    pub state_digest: u64,
    /// `true` when all ticks completed with zero quarantined scripts and zero RHI leaks.
    pub passed: bool,
}

#[derive(Default, Clone)]
struct CookedStats {
    scenes: usize,
    parts: usize,
    materials: usize,
    rigs: usize,
    node_instances: usize,
    world_transforms_verified: usize,
    node_transforms_digest: Vec<(u128, u32, [f64; 16])>,
}

fn has_extension_ci(name: &str, expected: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(expected))
}

/// Game-agnostic headless runtime executing projects directly from disk or `.pppak`.
pub struct ProjectRuntime;

impl ProjectRuntime {
    /// Opens a disk-backed [`StudioProject`] and runs its blueprint and enabled scripts
    /// headlessly across physics, audio, Luau, and the null RHI render graph.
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
            HeadlessRunInput {
                project_id: doc.manifest.project_id.clone(),
                source_kind: "project_dir",
                blueprint: &doc.blueprint,
                scripts: &scripts,
                pak_entries: 0,
                cooked_stats: CookedStats::default(),
                config,
            },
            None,
        )
    }

    /// Opens a cooked `.pppak` archive via [`PakReader`], decodes any JSON `Scene`
    /// blueprint, `.ppbindings` cooked scenes, `.ppworld` baked chunk table, and
    /// `Script` entries, and executes them headlessly for `config.ticks` fixed 60 Hz ticks.
    pub fn run_pak_file(
        pak_path: impl AsRef<Path>,
        config: &ProjectRunConfig,
    ) -> EngineResult<ProjectRunReport> {
        config.validate()?;
        let path_ref = pak_path.as_ref();
        let reader = PakReader::open_file(path_ref)?;
        let pak_entries = reader.entry_count();

        let mut scene_bytes: Option<&[u8]> = None;
        let mut binding_ids: Vec<AssetId> = Vec::new();
        let mut world_id: Option<AssetId> = None;
        let mut scripts: BTreeMap<String, String> = BTreeMap::new();

        for entry in reader.list_entries() {
            match entry.kind {
                AssetKind::Scene if has_extension_ci(&entry.name, "ppbindings") => {
                    binding_ids.push(entry.id);
                }
                AssetKind::Scene if scene_bytes.is_none() => {
                    scene_bytes = Some(reader.read_bytes(entry.id)?);
                }
                AssetKind::Raw
                    if world_id.is_none() && has_extension_ci(&entry.name, "ppworld") =>
                {
                    world_id = Some(entry.id);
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

        let blueprint = if let Some(scene_raw) = scene_bytes {
            let scene_str = std::str::from_utf8(scene_raw).map_err(|err| {
                EngineError::CorruptData(format!("scene blueprint is not valid UTF-8: {err}"))
            })?;
            SceneBlueprint::deserialize(scene_str)?
        } else if !binding_ids.is_empty() || world_id.is_some() {
            let fallback_name = path_ref
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("cooked_bundle");
            SceneBlueprint::new(fallback_name)
        } else {
            return Err(EngineError::NotFound(
                "pppak bundle contains no Scene blueprint entry".to_owned(),
            ));
        };

        let mut cooked_stats = CookedStats::default();
        for binding_id in binding_ids {
            let scene = CookedScene::from_pak(&reader, binding_id)?;
            cooked_stats.scenes = cooked_stats.scenes.saturating_add(1);
            cooked_stats.parts = cooked_stats.parts.saturating_add(scene.parts.len());
            cooked_stats.materials = cooked_stats.materials.saturating_add(scene.materials.len());
            cooked_stats.rigs = cooked_stats.rigs.saturating_add(scene.rigs.len());

            let with_transforms =
                decode_scene_bindings_with_transforms(reader.read_bytes(binding_id)?)?;
            for instance in with_transforms.node_instances() {
                cooked_stats.node_instances = cooked_stats.node_instances.saturating_add(1);
                if let Some(matrix) = instance.world_transform {
                    validate_node_world_transform(matrix)?;
                    cooked_stats.world_transforms_verified =
                        cooked_stats.world_transforms_verified.saturating_add(1);
                    cooked_stats.node_transforms_digest.push((
                        binding_id.0,
                        instance.binding.node_index,
                        *matrix,
                    ));
                }
            }
        }
        cooked_stats
            .node_transforms_digest
            .sort_by_key(|(bid, node_idx, _)| (*bid, *node_idx));

        let world_loader = if let Some(id) = world_id {
            let bundle = PakSceneBundle::from_reader(reader)?;
            let baked_world = BakedWorld::from_pack(&bundle, id)?;
            let cell_size = baked_world.cell_size;
            let active_radius = cell_size * 1.5;
            let visual_radius = cell_size * 3.0;
            let unload_radius = cell_size * 4.5;
            Some(BakedWorldLoader::new(
                baked_world,
                bundle,
                config.stream_budget_bytes,
                active_radius,
                visual_radius,
                unload_radius,
            )?)
        } else {
            None
        };

        execute_headless(
            HeadlessRunInput {
                project_id: blueprint.name.clone(),
                source_kind: "pppak",
                blueprint: &blueprint,
                scripts: &scripts,
                pak_entries,
                cooked_stats,
                config,
            },
            world_loader,
        )
    }
}

struct HeadlessRunInput<'a> {
    project_id: String,
    source_kind: &'a str,
    blueprint: &'a SceneBlueprint,
    scripts: &'a BTreeMap<String, String>,
    pak_entries: usize,
    cooked_stats: CookedStats,
    config: &'a ProjectRunConfig,
}

fn execute_headless(
    input: HeadlessRunInput<'_>,
    mut world_loader: Option<BakedWorldLoader>,
) -> EngineResult<ProjectRunReport> {
    let HeadlessRunInput {
        project_id,
        source_kind,
        blueprint,
        scripts,
        pak_entries,
        cooked_stats,
        config,
    } = input;
    blueprint.validate()?;

    let mut world = World::new();
    let mut physics_inner = BuiltinPhysicsWorld::new();
    let mut id_map: BTreeMap<u64, EntityId> = BTreeMap::new();
    let mut entity_to_body: Vec<(EntityId, BodyHandle)> =
        Vec::with_capacity(blueprint.entities.len());
    let mut body_to_entity_map: BTreeMap<(u32, u32), u64> = BTreeMap::new();

    for entry in &blueprint.entities {
        let entity = world.spawn()?;
        let transform = entry.to_transform();
        let _ = world.insert(entity, LocalTransform(transform))?;
        let desc = PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            transform.position,
            ColliderShapeDesc::sphere(0.5),
        );
        let body = physics_inner.create_body(&desc)?;
        let raw_body = to_raw_handle(body);
        body_to_entity_map.insert((raw_body.index, raw_body.generation), entity.to_raw());
        entity_to_body.push((entity, body));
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

    let physics = Arc::new(Mutex::new(physics_inner));
    let body_to_entity = Arc::new(Mutex::new(body_to_entity_map));
    let raycasts_served = Arc::new(AtomicU64::new(0));

    let mut luau = LuauRuntime::new(ScriptBudget::headless_ci())?;
    {
        let physics_ref = Arc::clone(&physics);
        let map_ref = Arc::clone(&body_to_entity);
        let count_ref = Arc::clone(&raycasts_served);
        luau.set_raycast_handler(Some(ScriptRaycastHandler::new(
            move |origin, direction, max_distance| {
                count_ref.fetch_add(1, Ordering::Relaxed);
                let hit = physics_ref
                    .lock()
                    .ok()?
                    .raycast(origin, direction, max_distance)
                    .ok()
                    .flatten()?;
                let hit_entity_raw = map_ref
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&(hit.body.index, hit.body.generation)).copied())
                    .unwrap_or(0);
                Some(ScriptRaycastHit {
                    hit_entity_raw,
                    distance: hit.distance,
                    point: DVec3::new(hit.point[0], hit.point[1], hit.point[2]),
                    normal: Vec3::new(hit.normal[0], hit.normal[1], hit.normal[2]),
                })
            },
        )));
    }

    let mut camera_state = ScriptCameraState {
        position: DVec3::new(
            config.camera_position[0],
            config.camera_position[1],
            config.camera_position[2],
        ),
        forward: Vec3::NEG_Z,
        fov_deg: 60.0,
    };
    luau.set_camera_state(camera_state);

    let mut audio = NullAudioBackend::new();
    let mut world_flags: BTreeMap<String, bool> = BTreeMap::new();
    let mut audio_cues_played = 0usize;
    let mut anim_triggers_emitted = 0usize;
    let mut camera_commands_applied = 0usize;
    let mut last_stream_xz: Option<[f64; 2]> = None;
    let mut active_terrain = ActiveTerrainColliders::default();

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
    for _ in 0..config.ticks {
        if let Some(loader) = world_loader.as_mut() {
            let cam_xz = [camera_state.position.x, camera_state.position.z];
            let needs_update = last_stream_xz.is_none_or(|prev| {
                (prev[0] - cam_xz[0]).abs() > 1e-6 || (prev[1] - cam_xz[1]).abs() > 1e-6
            });
            if needs_update {
                loader.update(cam_xz[0], cam_xz[1])?;
                {
                    let mut physics = physics
                        .lock()
                        .map_err(|_| EngineError::Internal("physics mutex poisoned".into()))?;
                    active_terrain.reconcile(&mut *physics, loader)?;
                }
                last_stream_xz = Some(cam_xz);
            }
        }

        luau.sync_from_world(&world);
        let _ = luau.tick_all(f64::from(FIXED_STEP_DT));
        let _ = luau.apply_commands_to_world(&mut world)?;
        let _ = propagate_transforms(&mut world)?;

        {
            let mut guard = physics
                .lock()
                .map_err(|_| EngineError::Internal("physics mutex poisoned".to_owned()))?;
            for &(ent, body) in &entity_to_body {
                if let Some(global) = world.get::<GlobalTransform>(ent) {
                    let t = global.0;
                    guard.set_kinematic_target(body, t.position, t.rotation.as_quat())?;
                }
            }
            physics_substeps = physics_substeps.saturating_add(guard.step(FIXED_STEP_DT)?);
        }

        let audio_cues = luau.drain_audio_cues();
        if !audio_cues.is_empty() {
            audio.set_listener(AudioListener::new(
                camera_state.position.as_vec3(),
                camera_state.forward,
                Vec3::Y,
            ));
            for cue in audio_cues {
                let spatial = cue.position.map(|p| SpatialSourceDesc {
                    position: p.as_vec3(),
                    params: SpatialParams::default(),
                });
                let desc = SoundPlayDesc {
                    asset_id: fnv1a_64(cue.cue_id.as_bytes()),
                    bus: AudioBus::Sfx,
                    gain: cue.gain,
                    looping: false,
                    duration_sec: Some(0.25),
                    spatial,
                };
                let _ = audio.play(&desc)?;
                audio_cues_played = audio_cues_played.saturating_add(1);
            }
        }
        audio.tick(FIXED_STEP_DT)?;

        anim_triggers_emitted =
            anim_triggers_emitted.saturating_add(luau.drain_anim_triggers().len());

        for (key, value) in luau.drain_flag_mutations() {
            world_flags.insert(key, value);
        }

        let camera_cmds = luau.drain_camera_commands();
        if !camera_cmds.is_empty() {
            for cmd in camera_cmds {
                match cmd {
                    CameraCommand::SetFov { fov_deg } => {
                        camera_state.fov_deg = fov_deg;
                    }
                    CameraCommand::FocusTarget { position, .. } => {
                        let delta = (position - camera_state.position).as_vec3();
                        if delta.is_finite() && delta.length_squared() > 1e-12 {
                            camera_state.forward = delta.normalize();
                        }
                    }
                    CameraCommand::Shake { .. } => {}
                }
                camera_commands_applied = camera_commands_applied.saturating_add(1);
            }
            luau.set_camera_state(camera_state);
        }
    }

    // Release closure borrows on `physics` and `body_to_entity` cleanly before shutdown.
    luau.set_raycast_handler(None);
    {
        let mut physics = physics
            .lock()
            .map_err(|_| EngineError::Internal("physics mutex poisoned".into()))?;
        active_terrain.clear(&mut *physics)?;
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

    let body_count = physics
        .lock()
        .map_err(|_| EngineError::Internal("physics mutex poisoned".to_owned()))?
        .body_count();
    let final_raycasts = raycasts_served.load(Ordering::Relaxed);

    let (world_chunks_loaded, streamed_assets_resident, stream_used_bytes) =
        if let Some(loader) = world_loader.as_ref() {
            let chunks = loader.resident_chunks().count();
            let resolver = loader.resolver();
            (chunks, resolver.resident_count(), resolver.used_bytes())
        } else {
            (0, 0, 0)
        };

    let mut rhi_leaks = 0u64;
    if config.render_frames > 0 {
        let compiled = build_aaa_frame_graph(&FrameRenderConfig::default())?;
        let mut rhi = NullRhiBackend::new();
        for _ in 0..config.render_frames {
            let _ = compiled.execute(&mut rhi)?;
        }
        let leak_report = rhi.leak_report();
        rhi_leaks = leak_report.counts.total();
    }

    let mut digest_bytes = Vec::with_capacity(128 + id_map.len() * 88);
    digest_bytes.extend_from_slice(&config.ticks.to_le_bytes());
    digest_bytes.extend_from_slice(&(id_map.len() as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(script_ids.len() as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(body_count as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(cooked_stats.scenes as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(cooked_stats.node_instances as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(cooked_stats.world_transforms_verified as u64).to_le_bytes());
    for (bid, node_idx, matrix) in &cooked_stats.node_transforms_digest {
        digest_bytes.extend_from_slice(&bid.to_le_bytes());
        digest_bytes.extend_from_slice(&node_idx.to_le_bytes());
        for value in matrix {
            digest_bytes.extend_from_slice(&value.to_bits().to_le_bytes());
        }
    }
    digest_bytes.extend_from_slice(&(world_chunks_loaded as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(audio_cues_played as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(anim_triggers_emitted as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&(camera_commands_applied as u64).to_le_bytes());
    digest_bytes.extend_from_slice(&final_raycasts.to_le_bytes());
    digest_bytes.extend_from_slice(&camera_state.fov_deg.to_bits().to_le_bytes());
    for v in [
        camera_state.forward.x,
        camera_state.forward.y,
        camera_state.forward.z,
    ] {
        digest_bytes.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    for (flag, value) in &world_flags {
        digest_bytes.extend_from_slice(flag.as_bytes());
        digest_bytes.push(u8::from(*value));
    }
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
    let passed = quarantined_scripts == 0 && rhi_leaks == 0;

    Ok(ProjectRunReport {
        project_id,
        source_kind: source_kind.to_owned(),
        ticks_executed: config.ticks,
        entities_spawned: id_map.len(),
        scripts_loaded: script_ids.len(),
        active_scripts,
        quarantined_scripts,
        physics_substeps,
        pak_entries,
        cooked_scenes_decoded: cooked_stats.scenes,
        cooked_parts_decoded: cooked_stats.parts,
        cooked_materials_decoded: cooked_stats.materials,
        cooked_rigs_decoded: cooked_stats.rigs,
        cooked_node_instances: cooked_stats.node_instances,
        cooked_world_transforms_verified: cooked_stats.world_transforms_verified,
        world_chunks_loaded,
        streamed_assets_resident,
        stream_used_bytes,
        audio_cues_played,
        anim_triggers_emitted,
        camera_commands_applied,
        world_flags_set: world_flags.len(),
        raycasts_served: final_raycasts,
        render_frames_executed: config.render_frames,
        rhi_leaks,
        state_digest,
        passed,
    })
}
