//! Full 14-crate + `pp-cook` headless AAA vertical slice orchestrator.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pp_anim::{
    AnimClipDef, AnimCondition, AnimEvent, AnimGraph, AnimStateDef, AnimTransition,
    RootMotionCurve, RootMotionKey, RootMotionMotor, SpringBoneChain, SpringBoneConfig,
    SpringBoneManager, SpringSphereCollider, solve_two_bone_ik,
};
use pp_assets::{AssetId, AssetKind, PakReader, decode_heightfield};
use pp_audio::{
    AudioBackend, AudioBus, AudioListener, NullAudioBackend, ReverbZone, SoundPlayDesc,
    SpatialParams,
};
use pp_base::{
    DQuat, DVec3, EngineError, EngineResult, FrameStats, Quat, SeededRng, Vec3, WorldTransform,
    fnv1a_64,
};
use pp_cook::{
    AssetEntryManifest, BossManifest, CombatManifest, CookConfig, CookManifest,
    HeightfieldManifest, MANIFEST_SCHEMA_VERSION, WorldManifest, cook_directory, verify_pak_file,
};
use pp_ecs::{LocalTransform, Parent, World, propagate_transforms};
use pp_editor::{
    EditorSession, HotReloadKind, HotReloadMonitor, ProfilerHistory, RenderGraphInspector,
    RenderGraphPassView,
};
use pp_io::{ActionMap, HeadlessPlatformHal, InputBuffer, LogicalAction, PlatformHal};
use pp_jobs::JobSystem;
use pp_nav::{NavAgentParams, NavBuildConfig, NavCrowd, build_navmesh_from_triangles};
use pp_physics::{
    BodyKind, BuiltinPhysicsWorld, ColliderShapeDesc, FIXED_STEP_DT, HeightfieldDesc,
    PhysicsBackend, PhysicsBodyDesc, SweptWeaponQuery,
};
use pp_render::{
    AtmosphereParams, BloomParams, ColorGradingPreset, CompiledGraph, EnvironmentMood,
    FrameRenderConfig, ShaderRegistry, VolumetricFogParams, build_aaa_frame_graph,
    interpolate_mood,
};
use pp_rhi::{NullRhiBackend, RhiDevice, RhiShaderStage};
use pp_script::{BudgetKind, LuauRuntime, ScriptBudget, ScriptId, ScriptValue};
use pp_world::{
    AsyncTraceHub, BloodstainPlayer, BloodstainRecorder, FloatingOrigin, FogGate, FoliageSystem,
    GraceSite, HeightmapTerrain, MemorySaveStorage, SaveManager, SaveSlotId, ScatterConfig,
    TerrainBrush, TerrainBrushMode, TerrainConfig, WorldStateManager, WorldStreamer,
    format_message,
};

use crate::camera::{LockOnTarget, SoulsCameraRig};
use crate::combat::{AttackMoveDef, CombatAction, EquipLoadTier, FighterState, resolve_weapon_arc};

/// Fixed simulation tick duration (`1/60` second).
pub const SANDBOX_DT: f32 = FIXED_STEP_DT;

/// Total deterministic ticks executed per sandbox run (10 simulated seconds at 60 Hz).
pub const SANDBOX_TICK_COUNT: u32 = 600;

const HOT_RELOAD_TICK: u32 = 300;
const BOSS_SCRIPT_ID: &str = "scripts/boss_ai.luau";
const ARENA_HF_JSON: &str = "terrain/arena.heightfield.json";
const ARENA_HF_PPFH: &str = "terrain/arena.ppfh";
const BOSS_SHADER_ID: &str = "shaders/souls_arena.wgsl";
const BOSS_FLAG_ID: &str = "boss_ash_titan_defeated";
const GRACE_ID: &str = "grace_ashen_gate";
const FOG_GATE_ID: &str = "fog_ash_titan_arena";

const INITIAL_SHADER_WGSL: &str = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.85, 0.72, 0.45, 1.0);
}
"#;

const UPDATED_SHADER_WGSL: &str = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.95, 0.56, 0.28, 1.0);
}
"#;

const BOSS_AI_V2_LUAU: &str = r#"--!strict
-- PlayPilot Souls Sandbox Boss AI (v2: Aggressive Warden, hot-reloaded mid-run)

local REVISION: number = 2
local phase: number = 2
local last_event: string = "none"
local hold_ticks: number = 0
local last_intent: string = "relentless_flurry"

local function format_state(intent: string, delay: number, react: string): string
	return string.format(
		"rev=%d;style=aggressive;phase=%d;intent=%s;hold_ticks=%d;react=%s",
		REVISION,
		phase,
		intent,
		delay,
		react
	)
end

local function decide(distance: number, hp_ratio: number, event_name: string?): string
	if hp_ratio <= 0.50 then
		phase = 2
	end
	if event_name == "heal" then
		last_event = "heal"
		hold_ticks = 8
		last_intent = "sprint_impale"
		host.emit_event("boss_react", "aggressive_heal_punish")
		return format_state(last_intent, hold_ticks, "heal_punish")
	elseif event_name == "roll" then
		last_event = "roll"
		hold_ticks = 14
		last_intent = "delayed_spin_catch"
		host.emit_event("boss_react", "aggressive_roll_catch")
		return format_state(last_intent, hold_ticks, "roll_catch")
	end
	if distance <= 3.5 then
		last_intent = "relentless_flurry"
		hold_ticks = 12
	else
		last_intent = "gap_close_slam"
		hold_ticks = 10
	end
	return format_state(last_intent, hold_ticks, last_event)
end

local function on_event(event_name: string, _distance: number): string
	last_event = event_name
	hold_ticks = 10
	last_intent = "aggressive_counter"
	return format_state(last_intent, hold_ticks, event_name)
end

local function on_tick(_dt: number): string
	if hold_ticks > 0 then
		hold_ticks -= 1
	end
	return format_state(last_intent, hold_ticks, last_event)
end

local function get_state(): string
	return format_state(last_intent, hold_ticks, last_event)
end

return {
	decide = decide,
	on_event = on_event,
	on_tick = on_tick,
	get_state = get_state,
}
"#;

/// Compact deterministic summary emitted by [`run_headless_sandbox`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxReport {
    pub ticks_executed: u32,
    pub state_digest: u64,
    pub pak_entries: usize,
    pub pak_checksum: u32,
    pub heightfield_verified: bool,
    pub jobs_completed: usize,
    pub ecs_entities: usize,
    pub active_chunks: usize,
    pub visual_chunks: usize,
    pub foliage_instances: usize,
    pub floating_origin_rebased: bool,
    pub terrain_sculpt_undone: bool,
    pub parry_count: u32,
    pub stance_breaks: u32,
    pub guard_counters: u32,
    pub ripostes: u32,
    pub roll_evades: u32,
    pub swept_hits: usize,
    pub camera_giant_framing: bool,
    pub camera_lock_switches: u32,
    pub script_phase_two_seen: bool,
    pub hot_reload_verified: bool,
    pub grace_rested_count: u32,
    pub permanent_flag_preserved: bool,
    pub fog_gate_cleared: bool,
    pub save_roundtrip_ok: bool,
    pub save_checksum: u32,
    pub bloodstain_frames: usize,
    pub bloodstain_replayed: bool,
    pub floor_message: String,
    pub nav_agents: usize,
    pub anim_events_fired: usize,
    pub render_frames: usize,
    pub render_passes: usize,
    pub hot_reload_ok: usize,
    pub rhi_leaks: usize,
    pub final_player_hp: i64,
    pub final_boss_hp: i64,
    pub final_boss_intent: String,
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(label: &str) -> EngineResult<Self> {
        let mut path = std::env::temp_dir();
        let pid = std::process::id();
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        path.push(format!("playpilot-souls-sandbox-{label}-{pid}-{seq}"));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn build_pass_views(compiled: &CompiledGraph) -> Vec<RenderGraphPassView> {
    let pass_count = compiled.passes.len();
    let mut barrier_counts = vec![0u32; pass_count];
    for barrier in &compiled.barriers {
        if let Some(count) = barrier_counts.get_mut(barrier.before_pass) {
            *count = count.saturating_add(1);
        }
    }

    let mut transient_bytes = vec![0u64; pass_count];
    let mut slot_bounds: BTreeMap<usize, (usize, u64)> = BTreeMap::new();
    for assignment in &compiled.aliasing {
        if let Some(bytes) = transient_bytes.get_mut(assignment.first_use) {
            *bytes = bytes.saturating_add(assignment.size_bytes);
        }
        slot_bounds
            .entry(assignment.slot_index)
            .and_modify(|(first_use, max_size)| {
                if assignment.first_use < *first_use {
                    *first_use = assignment.first_use;
                }
                if assignment.size_bytes > *max_size {
                    *max_size = assignment.size_bytes;
                }
            })
            .or_insert((assignment.first_use, assignment.size_bytes));
    }

    let mut aliased_bytes = vec![0u64; pass_count];
    for (first_use, slot_size) in slot_bounds.into_values() {
        if let Some(bytes) = aliased_bytes.get_mut(first_use) {
            *bytes = bytes.saturating_add(slot_size);
        }
    }

    compiled
        .passes
        .iter()
        .map(|pass| {
            let idx = pass.exec_index;
            RenderGraphPassView::new(
                pass.name.clone(),
                barrier_counts.get(idx).copied().unwrap_or(0),
                transient_bytes.get(idx).copied().unwrap_or(0),
                aliased_bytes.get(idx).copied().unwrap_or(0),
            )
        })
        .collect()
}

fn cook_and_load_assets(terrain: &HeightmapTerrain) -> EngineResult<(PakReader, usize, u32, bool)> {
    let temp = TempDirGuard::create("cook")?;
    let input_dir = temp.path().join("src_assets");
    let pak_path = temp.path().join("souls_sandbox.pppak");
    fs::create_dir_all(input_dir.join("manifests"))?;
    fs::create_dir_all(input_dir.join("terrain"))?;
    fs::create_dir_all(input_dir.join("scripts"))?;

    let world_manifest = CookManifest::World(WorldManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        world_id: "ashen_citadel".to_owned(),
        title: "Ashen Citadel Vertical Slice".to_owned(),
        cell_size_meters: Some(64.0),
        assets: vec![
            AssetEntryManifest {
                path: ARENA_HF_JSON.to_owned(),
                kind: AssetKind::Heightfield,
                tags: vec!["arena".to_owned()],
            },
            AssetEntryManifest {
                path: BOSS_SCRIPT_ID.to_owned(),
                kind: AssetKind::Script,
                tags: vec!["boss".to_owned(), "ai".to_owned()],
            },
        ],
    });
    let boss_manifest = CookManifest::Boss(BossManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        boss_id: "ash_titan".to_owned(),
        display_name: "Ash Titan, Warden of Embers".to_owned(),
        phase_count: 2,
        assets: vec![AssetEntryManifest {
            path: BOSS_SCRIPT_ID.to_owned(),
            kind: AssetKind::Script,
            tags: vec!["phase1".to_owned(), "phase2".to_owned()],
        }],
    });
    let combat_manifest = CookManifest::Combat(CombatManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        profile_id: "souls_60hz".to_owned(),
        tick_rate_hz: Some(60),
        assets: Vec::new(),
    });
    let hf_manifest = CookManifest::Heightfield(HeightfieldManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        width: terrain.width(),
        depth: terrain.depth(),
        cell_size_meters: Some(terrain.cell_size()),
        heights: terrain.heights().to_vec(),
    });

    let write_json = |rel: &str, manifest: &CookManifest| -> EngineResult<()> {
        let bytes = serde_json::to_vec_pretty(manifest).map_err(|err| {
            EngineError::Internal(format!("failed to serialize manifest {rel}: {err}"))
        })?;
        fs::write(input_dir.join(rel), bytes)?;
        Ok(())
    };

    write_json("manifests/world.json", &world_manifest)?;
    write_json("manifests/boss.json", &boss_manifest)?;
    write_json("manifests/combat.json", &combat_manifest)?;
    write_json(ARENA_HF_JSON, &hf_manifest)?;

    let boss_script_src = include_str!("../scripts/boss_ai.luau");
    fs::write(input_dir.join(BOSS_SCRIPT_ID), boss_script_src.as_bytes())?;

    let mut cook_cfg = CookConfig::new(&input_dir, &pak_path);
    cook_cfg.validate_references = true;
    let cook_report = cook_directory(&cook_cfg)?;
    let verify_report = verify_pak_file(&pak_path)?;
    if cook_report.checksum != verify_report.checksum {
        return Err(EngineError::CorruptData(
            "cook and verify .pppak checksums differ".to_owned(),
        ));
    }

    let reader = PakReader::open_file(&pak_path)?;
    let hf_id = AssetId::from_path(ARENA_HF_PPFH);
    let hf_bytes = reader.read_bytes(hf_id)?;
    let decoded = decode_heightfield(hf_bytes)?;
    let hf_ok = decoded.width == terrain.width()
        && decoded.depth == terrain.depth()
        && decoded.heights.len() == terrain.heights().len();
    if !hf_ok {
        return Err(EngineError::CorruptData(
            "decoded .ppfh heightfield dimensions do not match terrain".to_owned(),
        ));
    }

    Ok((
        reader,
        verify_report.entry_count,
        verify_report.checksum,
        hf_ok,
    ))
}

fn build_arena_navmesh() -> EngineResult<pp_nav::NavMesh3D> {
    let half = 30.0_f32;
    let positions = [
        Vec3::new(-half, 0.0, -half),
        Vec3::new(half, 0.0, -half),
        Vec3::new(half, 0.0, half),
        Vec3::new(-half, 0.0, half),
    ];
    let indices = [0u32, 2, 1, 0, 3, 2];
    build_navmesh_from_triangles(&positions, &indices, NavBuildConfig::default())
}

fn build_anim_graph() -> EngineResult<AnimGraph> {
    let mut graph = AnimGraph::new();
    let idle = AnimStateDef::new("idle", AnimClipDef::new("clip_idle", 1.2, true)?)?;
    let attack = AnimStateDef::new("attack", AnimClipDef::new("clip_attack", 0.6, false)?)?
        .with_events(vec![
            AnimEvent::new(0.25, "swing_start")?,
            AnimEvent::new(0.55, "hit_active")?,
            AnimEvent::new(0.90, "recover")?,
        ]);
    let stagger = AnimStateDef::new("stagger", AnimClipDef::new("clip_stagger", 0.8, false)?)?;
    graph.add_state(idle)?;
    graph.add_state(attack)?;
    graph.add_state(stagger)?;

    graph.add_transition(
        AnimTransition::new("idle", "attack", 0.1)?
            .with_condition(AnimCondition::Trigger("attack".to_owned())),
    )?;
    graph.add_transition(AnimTransition::new("attack", "idle", 0.15)?.with_exit_time(0.95)?)?;
    graph.add_transition(
        AnimTransition::new("*", "stagger", 0.05)?
            .with_condition(AnimCondition::Trigger("stance_break".to_owned())),
    )?;
    graph.add_transition(AnimTransition::new("stagger", "idle", 0.2)?.with_exit_time(0.95)?)?;
    Ok(graph)
}

fn update_digest_u64(acc: &mut u64, value: u64) {
    let mut buf = [0u8; 16];
    buf[0..8].copy_from_slice(&acc.to_le_bytes());
    buf[8..16].copy_from_slice(&value.to_le_bytes());
    *acc = fnv1a_64(&buf);
}

fn update_digest_bytes(acc: &mut u64, bytes: &[u8]) {
    update_digest_u64(acc, fnv1a_64(bytes));
}

/// Executes the complete 600-tick (10 s @ 60 Hz) headless Souls vertical slice.
pub fn run_headless_sandbox() -> EngineResult<SandboxReport> {
    let mut rng = SeededRng::new(0x504C_4159_5049_4C4F);

    // 1. Job system check (deterministic parallel preparation jobs).
    let jobs = JobSystem::new(2)?;
    let job_done = Arc::new(AtomicUsize::new(0));
    let mut counters = Vec::with_capacity(4);
    for _ in 0..4 {
        let done = Arc::clone(&job_done);
        counters.push(jobs.spawn(move || {
            let _ = done.fetch_add(1, Ordering::Relaxed);
        }));
    }
    for c in counters {
        c.wait();
    }
    let jobs_completed = job_done.load(Ordering::Acquire);

    // 2. Terrain generation + offline cook -> verify -> PakReader load.
    let mut terrain = HeightmapTerrain::generate(TerrainConfig {
        width: 17,
        depth: 17,
        cell_size: 4.0,
        seed: 0xA54E_0001,
        base_height: 0.0,
        amplitude: 6.0,
        frequency: 0.05,
        octaves: 3,
        ridge_weight: 0.30,
        flat_center_radius: 14.0,
        flat_blend_radius: 26.0,
    })?;
    let (pak, pak_entries, pak_checksum, heightfield_verified) = cook_and_load_assets(&terrain)?;

    // 3. ECS world with player, weapon child, boss, and grace site entities.
    let mut ecs = World::new();
    let player_ent = ecs.spawn()?;
    let sword_ent = ecs.spawn()?;
    let boss_ent = ecs.spawn()?;
    let grace_ent = ecs.spawn()?;
    let _ = ecs.insert(
        player_ent,
        LocalTransform(WorldTransform::new(
            DVec3::new(0.0, 0.0, 0.0),
            DQuat::IDENTITY,
            Vec3::ONE,
        )),
    )?;
    let _ = ecs.insert(sword_ent, Parent(player_ent))?;
    let _ = ecs.insert(
        sword_ent,
        LocalTransform(WorldTransform::new(
            DVec3::new(0.45, 1.1, 0.8),
            DQuat::IDENTITY,
            Vec3::ONE,
        )),
    )?;
    let _ = ecs.insert(
        boss_ent,
        LocalTransform(WorldTransform::new(
            DVec3::new(0.0, 0.0, 5.0),
            DQuat::IDENTITY,
            Vec3::ONE,
        )),
    )?;
    let _ = ecs.insert(
        grace_ent,
        LocalTransform(WorldTransform::new(
            DVec3::new(-6.0, 0.0, -4.0),
            DQuat::IDENTITY,
            Vec3::ONE,
        )),
    )?;
    propagate_transforms(&mut ecs)?;

    // 4. RHI, render graph, shader registry, and editor view models.
    let mut rhi = NullRhiBackend::new();
    let mut shader_registry = ShaderRegistry::new();
    let _ = shader_registry.register(
        BOSS_SHADER_ID,
        INITIAL_SHADER_WGSL,
        RhiShaderStage::FRAGMENT,
    )?;
    let _ = shader_registry.compile(BOSS_SHADER_ID, &mut rhi)?;

    let color_grading = ColorGradingPreset::ErdtreeGold;
    let render_cfg = FrameRenderConfig {
        width: 1280,
        height: 720,
        mood: EnvironmentMood::Twilight,
        color_grading,
        bloom: BloomParams::from_preset(color_grading),
        volumetrics: VolumetricFogParams::from_mood(EnvironmentMood::Twilight),
        ..FrameRenderConfig::default()
    };
    let compiled_graph = build_aaa_frame_graph(&render_cfg)?;
    let twilight = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
    let bloodmoon = AtmosphereParams::from_mood(EnvironmentMood::Bloodmoon);

    let editor_session = EditorSession::new();
    let mut profiler = ProfilerHistory::default();
    let mut inspector = RenderGraphInspector::new();
    let mut hot_reload_monitor = HotReloadMonitor::default();
    let _ = editor_session.selected();

    // 5. Physics world with heightfield, player/boss bodies, and arena wall for spring-arm.
    let mut physics = BuiltinPhysicsWorld::new();
    let (min_x, _, min_z, _) = terrain.world_bounds();
    let hf_desc = HeightfieldDesc::new(
        DVec3::new(min_x as f64, 0.0, min_z as f64),
        terrain.depth(),
        terrain.width(),
        terrain.cell_size(),
        terrain.cell_size(),
    );
    let _hf_collider = physics.add_heightfield(&hf_desc, terrain.heights())?;
    let player_body = physics.create_body(&PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(0.0, 1.0, 0.0),
        ColliderShapeDesc::capsule(0.55, 0.35),
    ))?;
    let boss_body = physics.create_body(&PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(0.0, 2.2, 5.0),
        ColliderShapeDesc::capsule(1.5, 0.85),
    ))?;
    let _wall_body = physics.create_body(&PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(0.0, 2.5, -10.0),
        ColliderShapeDesc::cuboid(Vec3::new(8.0, 3.0, 0.5)),
    ))?;
    let mut weapon_sweep = SweptWeaponQuery::new(0.45, 6)?;

    // 6. NavMesh + Crowd.
    let navmesh = build_arena_navmesh()?;
    let mut crowd = NavCrowd::new();
    let boss_agent = crowd.add_agent(Vec3::new(0.0, 0.0, 5.0), NavAgentParams::default())?;
    let add_agent = crowd.add_agent(Vec3::new(8.0, 0.0, 4.0), NavAgentParams::default())?;
    crowd.set_target(boss_agent, Vec3::new(0.0, 0.0, 2.6), &navmesh)?;
    crowd.set_target(add_agent, Vec3::new(2.0, 0.0, 2.5), &navmesh)?;

    // 7. Animation graph, root motion motor, and cape spring-bone simulation.
    let mut anim_graph = build_anim_graph()?;
    let root_curve = RootMotionCurve::new(vec![
        RootMotionKey::new(0.0, Vec3::ZERO),
        RootMotionKey::new(0.5, Vec3::new(0.0, 0.0, 0.6)),
        RootMotionKey::new(1.0, Vec3::new(0.0, 0.0, 1.1)),
    ])?;
    let mut root_motor = RootMotionMotor::new(Vec3::ZERO, 0.0);
    let mut spring_bones = SpringBoneManager::new();
    spring_bones.add_collider(SpringSphereCollider::new(Vec3::new(0.0, 1.0, 0.0), 0.35)?);
    spring_bones.add_chain(SpringBoneChain::new(
        vec![
            Vec3::new(0.0, 1.6, -0.2),
            Vec3::new(0.0, 1.25, -0.35),
            Vec3::new(0.0, 0.9, -0.45),
        ],
        SpringBoneConfig::default(),
    )?);

    // 8. Audio backend with reverb zone and 3D boss voice.
    let mut audio = NullAudioBackend::new();
    audio.set_reverb_zones(vec![ReverbZone {
        center: Vec3::ZERO,
        radius: 30.0,
        wet_mix: 0.35,
        decay_sec: 1.8,
    }])?;
    let boss_voice = audio.play(&SoundPlayDesc::new_3d(
        101,
        AudioBus::Sfx,
        0.75,
        Vec3::new(0.0, 2.0, 5.0),
        SpatialParams::new(2.0, 40.0, 1.0)?,
    ))?;

    // 9. Sandboxed Luau runtime loading `scripts/boss_ai.luau` directly from `.pppak`.
    // Interactive gameplay (`combat_live.rs`) retains `ScriptBudget::default()` (2.0 ms tick);
    // headless CI/replay uses `headless_ci()` to avoid OS-preemption flakes under load.
    let mut luau = LuauRuntime::new(ScriptBudget::headless_ci())?;
    let boss_script_id = ScriptId::new(BOSS_SCRIPT_ID);
    let script_bytes = pak.read_bytes(AssetId::from_path(BOSS_SCRIPT_ID))?;
    let script_source = std::str::from_utf8(script_bytes)
        .map_err(|err| EngineError::CorruptData(format!("boss script UTF-8 error: {err}")))?;
    luau.load_script(boss_script_id.clone(), script_source)?;

    // 10. IO action map, input buffer, and headless platform HAL.
    let action_map = ActionMap::defaults();
    let _binding_count = action_map.actions().count();
    let mut input_buffer = InputBuffer::new(0.2)?;
    let platform = HeadlessPlatformHal::new();
    if platform.status().initialized != 1 {
        return Err(EngineError::Internal(
            "headless platform HAL failed to initialize".to_owned(),
        ));
    }

    // 11. World partition streaming, floating origin, foliage, state/saves, async traces.
    let mut streamer = WorldStreamer::new(64.0, 128.0, 256.0, 320.0)?;
    let mut floating_origin = FloatingOrigin::new(1000.0)?;
    let mut foliage = FoliageSystem::scatter(&terrain, ScatterConfig::default())?;
    foliage.set_wind([0.8, 0.6], 0.45);

    let mut world_state = WorldStateManager::new();
    world_state.register_grace(GraceSite {
        id: GRACE_ID.to_owned(),
        name: "Ashen Gate".to_owned(),
        position: DVec3::new(-6.0, 0.0, -4.0),
        discovered: true,
        rested_count: 0,
    });
    world_state.register_fog_gate(FogGate {
        id: FOG_GATE_ID.to_owned(),
        boss_flag_id: BOSS_FLAG_ID.to_owned(),
        position: DVec3::new(0.0, 0.0, -12.0),
        yaw: 0.0,
        width: 6.0,
        active: false,
    });
    let _ = world_state.engage_fog_gate(FOG_GATE_ID)?;

    let mut save_mgr = SaveManager::new(MemorySaveStorage::new());
    let mut bloodstain_rec = BloodstainRecorder::new();
    let mut bloodstain_player: Option<BloodstainPlayer> = None;
    let mut trace_hub = AsyncTraceHub::new();
    let msg_id = trace_hub.add_message("tarnished", DVec3::new(-1.0, 0.0, -2.0), 2, 4)?;
    let floor_message = trace_hub
        .get_message(msg_id)
        .map(|m| format_message(m, "en"))
        .transpose()?
        .unwrap_or_default();

    // 12. Combat actors & camera rig.
    let mut player = FighterState::new(1200.0, 140.0, 60.0, 100.0, EquipLoadTier::Medium);
    let mut boss = FighterState::new(2600.0, 220.0, 110.0, 120.0, EquipLoadTier::Heavy);
    let mut camera = SoulsCameraRig::default();

    let mut swept_hits = 0usize;
    let mut anim_events_fired = 0usize;
    let mut render_frames = 0usize;
    let mut script_phase_two_seen = false;
    let mut hot_reload_verified = false;
    let mut intent_before_reload = String::new();
    let mut final_boss_intent = String::new();
    let mut floating_origin_rebased = false;
    let mut terrain_sculpt_undone = false;
    let mut save_roundtrip_ok = false;
    let mut save_checksum = 0u32;
    let mut bloodstain_frames = 0usize;
    let mut bloodstain_replayed = false;
    let mut camera_giant_framing = false;

    let mut player_pos = DVec3::new(0.0, 0.0, 0.0);
    let mut boss_pos = DVec3::new(0.0, 0.0, 5.0);

    for tick in 0..SANDBOX_TICK_COUNT {
        let sim_time = (tick as f64) * (SANDBOX_DT as f64);

        // Input buffer choreography.
        match tick {
            20 => input_buffer.push(LogicalAction::LockOn),
            45 => input_buffer.push(LogicalAction::Dodge),
            95 => input_buffer.push(LogicalAction::Heal),
            140 => input_buffer.push(LogicalAction::Parry),
            210 => input_buffer.push(LogicalAction::AttackHeavy),
            260 => input_buffer.push(LogicalAction::AttackLight),
            _ => {}
        }
        input_buffer.tick(SANDBOX_DT);

        if input_buffer.consume(&LogicalAction::LockOn) {
            let targets = [
                LockOnTarget {
                    id: 1,
                    position: boss_pos,
                    height_m: 6.2,
                },
                LockOnTarget {
                    id: 2,
                    position: DVec3::new(8.0, 0.0, 4.0),
                    height_m: 2.0,
                },
            ];
            let _ = camera.acquire_lock_on(player_pos, &targets, 25.0);
            let _ = camera.switch_lock_on(&targets);
            let _ = camera.switch_lock_on(&targets);
        }
        if input_buffer.consume(&LogicalAction::Dodge) {
            let _ = player.start_roll();
            let _ = luau.call_hook(
                &boss_script_id,
                "on_event",
                &[ScriptValue::Str("roll".to_owned()), ScriptValue::Float(3.5)],
                BudgetKind::Event,
            )?;
        }
        if input_buffer.consume(&LogicalAction::Heal) {
            player.hp = (player.hp + 150.0).min(player.max_hp);
            let _ = luau.call_hook(
                &boss_script_id,
                "on_event",
                &[ScriptValue::Str("heal".to_owned()), ScriptValue::Float(4.2)],
                BudgetKind::Event,
            )?;
        }
        if input_buffer.consume(&LogicalAction::Parry) {
            let _ = player.start_parry();
        }
        if input_buffer.consume(&LogicalAction::AttackHeavy) {
            let _ = player.start_attack(AttackMoveDef::HEAVY_CLEAVE, CombatAction::HeavyAttack);
            anim_graph.fire_trigger("attack");
        }
        if input_buffer.consume(&LogicalAction::AttackLight) {
            let _ = player.start_attack(AttackMoveDef::LIGHT_SLASH, CombatAction::LightAttack);
            anim_graph.fire_trigger("attack");
        }

        // Scripted combat choreography proving i-frame dodge, parry -> riposte, guard-counter, and Phase 2.
        if tick == 49 {
            let _ = player.resolve_incoming_hit(&mut boss, AttackMoveDef::LIGHT_SLASH, &mut rng);
        }
        if tick == 145 {
            let outcome =
                player.resolve_incoming_hit(&mut boss, AttackMoveDef::LIGHT_SLASH, &mut rng);
            if matches!(outcome, crate::combat::CombatHitOutcome::Parried { .. }) {
                anim_graph.fire_trigger("stance_break");
            }
        }
        if tick == 155 {
            let _ = player.perform_riposte(&mut boss, &mut rng);
        }
        if tick == 180 {
            player.start_guard();
            let _ = player.resolve_incoming_hit(&mut boss, AttackMoveDef::LIGHT_SLASH, &mut rng);
        }
        if tick == 185 {
            let _ = player.try_guard_counter();
        }
        if tick == 195 {
            let _ = boss.resolve_incoming_hit(&mut player, AttackMoveDef::GUARD_COUNTER, &mut rng);
        }
        if tick == 228 || tick == 268 {
            weapon_sweep.reset_swing();
            let prev_base = player_pos + DVec3::new(-0.8, 1.5, 1.2);
            let prev_tip = player_pos + DVec3::new(-0.8, 1.5, 4.8);
            let curr_base = player_pos + DVec3::new(0.8, 1.5, 1.2);
            let curr_tip = player_pos + DVec3::new(0.8, 1.5, 5.2);
            let hits = resolve_weapon_arc(
                &mut weapon_sweep,
                &physics,
                prev_base,
                prev_tip,
                curr_base,
                curr_tip,
                Some(player_body),
            )?;
            swept_hits = swept_hits.saturating_add(hits.len());
            let _ = boss.resolve_incoming_hit(&mut player, AttackMoveDef::HEAVY_CLEAVE, &mut rng);
            let _ = boss.resolve_incoming_hit(&mut player, AttackMoveDef::HEAVY_CLEAVE, &mut rng);
            let _ = boss.resolve_incoming_hit(&mut player, AttackMoveDef::HEAVY_CLEAVE, &mut rng);
        }

        // Advance fighters & Luau boss brain.
        player.tick(SANDBOX_DT);
        boss.tick(SANDBOX_DT);
        let dist = player_pos.distance(boss_pos);
        if tick % 30 == 0 || tick == HOT_RELOAD_TICK - 1 || tick == HOT_RELOAD_TICK + 1 {
            let decision = luau.call_hook(
                &boss_script_id,
                "decide",
                &[
                    ScriptValue::Float(dist),
                    ScriptValue::Float(f64::from(boss.hp_ratio())),
                    ScriptValue::Nil,
                ],
                BudgetKind::Tick,
            )?;
            if let Some(intent) = decision.as_str() {
                if intent.contains("phase=2") {
                    script_phase_two_seen = true;
                }
                final_boss_intent = intent.to_owned();
                if tick == HOT_RELOAD_TICK - 1 {
                    intent_before_reload = intent.to_owned();
                }
                if tick == HOT_RELOAD_TICK + 1
                    && !intent_before_reload.is_empty()
                    && intent != intent_before_reload
                    && intent.contains("rev=2")
                {
                    hot_reload_verified = true;
                }
            }
        }
        let _ = luau.tick_all(f64::from(SANDBOX_DT));
        let _ = luau.drain_events();
        let _ = luau.drain_logs();

        // Mid-run hot reload of BOTH Luau boss brain and WGSL shader!
        if tick == HOT_RELOAD_TICK {
            luau.reload_script(&boss_script_id, BOSS_AI_V2_LUAU)?;
            hot_reload_monitor.record_success(BOSS_SCRIPT_ID, HotReloadKind::Script, tick as u64);
            let reloaded =
                shader_registry.hot_reload(BOSS_SHADER_ID, UPDATED_SHADER_WGSL, &mut rhi)?;
            if reloaded {
                hot_reload_monitor.record_success(
                    BOSS_SHADER_ID,
                    HotReloadKind::Shader,
                    tick as u64,
                );
            }
        }

        // Bloodstain rolling capture (15 Hz over 5s window) -> finalize on tick 330 -> replay.
        let action_label = if tick == 330 { "death" } else { "combat" };
        let _ = bloodstain_rec.record(sim_time, player_pos, camera.yaw, action_label);
        if tick == 330 {
            let trace = bloodstain_rec.finalize_trace(1, "ashen_knight");
            bloodstain_frames = trace.frames.len();
            let _ = trace_hub.add_bloodstain(trace.clone());
            bloodstain_player = Some(BloodstainPlayer::new(trace));
        }
        if let Some(bp) = &mut bloodstain_player
            && bp.advance(f64::from(SANDBOX_DT)).is_some()
        {
            bloodstain_replayed = true;
        }

        // Boss defeat flag, Fog Gate clear, Grace rest preserving permanent flags.
        if tick == 400 {
            let cleared = world_state.clear_boss(BOSS_FLAG_ID);
            let _ = cleared;
            let rest = world_state.rest_at_grace(GRACE_ID)?;
            if rest.respawn_enemies && world_state.has_flag(BOSS_FLAG_ID) {
                player.restore_at_grace();
            }
        }

        // SaveManager FNV-1a checksum round-trip.
        if tick == 410 {
            let saved_meta =
                save_mgr.save_world(SaveSlotId::Slot1, "arena_clear", 1000, &world_state)?;
            let (loaded_meta, loaded_state) = save_mgr.load_world(SaveSlotId::Slot1)?;
            save_checksum = loaded_meta.checksum;
            save_roundtrip_ok = loaded_meta.checksum == saved_meta.checksum
                && loaded_state.has_flag(BOSS_FLAG_ID)
                && loaded_state.active_grace().is_some();
        }

        // FloatingOrigin rebase past 250 km threshold with sub-mm precision check.
        if tick == 420 {
            let far_local = DVec3::new(250_000.0, 12.0, -50_000.0);
            if let Some(shift) = floating_origin.maybe_rebase(far_local) {
                let rebased_local = far_local - shift;
                let world_reconstructed = floating_origin.to_world(rebased_local);
                let err = world_reconstructed.distance(far_local);
                floating_origin_rebased = err < 1.0e-3;
            }
        }

        // Terrain sculpting brush + exact undo verification.
        if tick == 430 {
            let before_h = terrain.height_at(0.0, 0.0);
            let modified = terrain.apply_brush(
                0.0,
                0.0,
                TerrainBrush {
                    mode: TerrainBrushMode::Raise,
                    radius: 8.0,
                    strength: 2.5,
                    target_height: 0.0,
                },
            );
            let after_h = terrain.height_at(0.0, 0.0);
            let undone = terrain.undo_brush();
            let restored_h = terrain.height_at(0.0, 0.0);
            terrain_sculpt_undone = modified > 0
                && after_h > before_h
                && undone
                && (restored_h - before_h).abs() < 1e-4;
        }

        // Gentle deterministic player orbit & world streaming.
        let phase_angle = (tick as f32) * 0.01;
        player_pos = DVec3::new(
            (phase_angle.sin() * 1.5) as f64,
            0.0,
            (phase_angle.cos() * 0.5) as f64,
        );
        boss_pos = DVec3::new(0.0, 0.0, 5.0 - ((tick.min(180) as f64) * 0.008));

        let _ = streamer.update(player_pos.x, player_pos.z);
        foliage.step_wind(SANDBOX_DT);
        foliage.update_interactor(player_pos.as_vec3(), 2.5);

        physics.set_kinematic_target(player_body, player_pos + DVec3::Y, Quat::IDENTITY)?;
        physics.set_kinematic_target(
            boss_body,
            boss_pos + DVec3::new(0.0, 2.2, 0.0),
            Quat::IDENTITY,
        )?;
        let _ = physics.step(SANDBOX_DT)?;

        crowd.update(SANDBOX_DT, &navmesh)?;

        let fired = anim_graph.update(SANDBOX_DT);
        anim_events_fired = anim_events_fired.saturating_add(fired.len());
        let prev_t = (tick as f32 / 60.0).rem_euclid(1.0);
        let curr_t = ((tick + 1) as f32 / 60.0).rem_euclid(1.0);
        let _ = root_motor.apply_curve_step(
            &root_curve,
            prev_t,
            curr_t,
            true,
            |x, z| Some(terrain.height_at(x, z)),
            |_from, to| to,
        );
        let ik = solve_two_bone_ik(
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.5, 0.1),
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(
                0.1,
                terrain.height_at(player_pos.x as f32, player_pos.z as f32),
                0.2,
            ),
            Vec3::Z,
        );
        let _ = ik.end;
        spring_bones.update_all(player_pos.as_vec3(), Quat::IDENTITY, SANDBOX_DT);

        audio.set_listener(AudioListener::new(
            player_pos.as_vec3() + Vec3::new(0.0, 1.6, 0.0),
            Vec3::Z,
            Vec3::Y,
        ));
        audio.set_voice_position(boss_voice, boss_pos.as_vec3() + Vec3::new(0.0, 2.0, 0.0))?;
        audio.set_music_tension(1.0 - boss.hp_ratio() * 0.4)?;
        audio.tick(SANDBOX_DT)?;

        let targets = [
            LockOnTarget {
                id: 1,
                position: boss_pos,
                height_m: 6.2,
            },
            LockOnTarget {
                id: 2,
                position: DVec3::new(8.0, 0.0, 4.0),
                height_m: 2.0,
            },
        ];
        let cam_out = camera.update(player_pos, &targets, &physics, SANDBOX_DT)?;
        if cam_out.giant_boss_framing {
            camera_giant_framing = true;
        }

        if let Some(local) = ecs.get_mut::<LocalTransform>(player_ent) {
            local.0.position = player_pos;
        }
        if let Some(local) = ecs.get_mut::<LocalTransform>(boss_ent) {
            local.0.position = boss_pos;
        }
        propagate_transforms(&mut ecs)?;

        // Execute 3 canonical AAA render graph frames across the run.
        if tick == 0 || tick == HOT_RELOAD_TICK || tick == SANDBOX_TICK_COUNT - 1 {
            let t = (tick as f32) / (SANDBOX_TICK_COUNT.saturating_sub(1).max(1) as f32);
            let _mood = interpolate_mood(&twilight, &bloodmoon, t);
            let exec_stats = compiled_graph.execute(&mut rhi)?;
            render_frames += 1;
            profiler.push(FrameStats {
                frame_index: render_frames as u64 - 1,
                sim_dt_ms: 2.0,
                render_dt_ms: 4.0,
                draw_calls: u32::try_from(exec_stats.commands_submitted).unwrap_or(u32::MAX),
                triangles: 250_000,
                entity_count: ecs.len() as u32,
            });
            inspector.update(render_frames as u64 - 1, build_pass_views(&compiled_graph));
        }
    }

    // Teardown RHI shader handles and assert zero leaks.
    let _destroyed = shader_registry.destroy_all(&mut rhi)?;
    rhi.assert_no_leaks()?;
    let counts = rhi.live_resource_counts();
    let rhi_leaks = usize::try_from(counts.total()).unwrap_or(usize::MAX);

    let permanent_flag_preserved = world_state.has_flag(BOSS_FLAG_ID);
    let fog_gate_cleared = world_state.fog_gate(FOG_GATE_ID).is_some_and(|g| !g.active);
    let grace_rested_count = world_state.grace(GRACE_ID).map_or(0, |g| g.rested_count);

    let final_player_hp = player.hp.round() as i64;
    let final_boss_hp = boss.hp.round() as i64;

    // Deterministic FNV-1a final state digest across all subsystems.
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    update_digest_u64(&mut digest, SANDBOX_TICK_COUNT as u64);
    update_digest_u64(&mut digest, pak_entries as u64);
    update_digest_u64(&mut digest, pak_checksum as u64);
    update_digest_u64(&mut digest, jobs_completed as u64);
    update_digest_u64(&mut digest, ecs.len() as u64);
    update_digest_u64(&mut digest, streamer.active_count() as u64);
    update_digest_u64(&mut digest, streamer.visual_count() as u64);
    update_digest_u64(&mut digest, foliage.len() as u64);
    update_digest_u64(&mut digest, u64::from(floating_origin_rebased));
    update_digest_u64(&mut digest, u64::from(terrain_sculpt_undone));
    update_digest_u64(&mut digest, player.parry_success_count as u64);
    update_digest_u64(&mut digest, boss.stance_break_count as u64);
    update_digest_u64(&mut digest, player.guard_counter_count as u64);
    update_digest_u64(&mut digest, player.riposte_count as u64);
    update_digest_u64(&mut digest, player.roll_evade_count as u64);
    update_digest_u64(&mut digest, swept_hits as u64);
    update_digest_u64(&mut digest, u64::from(camera_giant_framing));
    update_digest_u64(&mut digest, camera.switch_count as u64);
    update_digest_u64(&mut digest, u64::from(script_phase_two_seen));
    update_digest_u64(&mut digest, u64::from(hot_reload_verified));
    update_digest_u64(&mut digest, grace_rested_count as u64);
    update_digest_u64(&mut digest, u64::from(permanent_flag_preserved));
    update_digest_u64(&mut digest, u64::from(fog_gate_cleared));
    update_digest_u64(&mut digest, u64::from(save_roundtrip_ok));
    update_digest_u64(&mut digest, save_checksum as u64);
    update_digest_u64(&mut digest, bloodstain_frames as u64);
    update_digest_u64(&mut digest, u64::from(bloodstain_replayed));
    update_digest_bytes(&mut digest, floor_message.as_bytes());
    update_digest_u64(&mut digest, crowd.len() as u64);
    update_digest_u64(&mut digest, anim_events_fired as u64);
    update_digest_u64(&mut digest, render_frames as u64);
    update_digest_u64(&mut digest, inspector.passes().len() as u64);
    update_digest_u64(&mut digest, hot_reload_monitor.success_count() as u64);
    update_digest_u64(&mut digest, rhi_leaks as u64);
    update_digest_u64(&mut digest, final_player_hp as u64);
    update_digest_u64(&mut digest, final_boss_hp as u64);
    update_digest_bytes(&mut digest, final_boss_intent.as_bytes());

    Ok(SandboxReport {
        ticks_executed: SANDBOX_TICK_COUNT,
        state_digest: digest,
        pak_entries,
        pak_checksum,
        heightfield_verified,
        jobs_completed,
        ecs_entities: ecs.len(),
        active_chunks: streamer.active_count(),
        visual_chunks: streamer.visual_count(),
        foliage_instances: foliage.len(),
        floating_origin_rebased,
        terrain_sculpt_undone,
        parry_count: player.parry_success_count,
        stance_breaks: boss.stance_break_count,
        guard_counters: player.guard_counter_count,
        ripostes: player.riposte_count,
        roll_evades: player.roll_evade_count,
        swept_hits,
        camera_giant_framing,
        camera_lock_switches: camera.switch_count,
        script_phase_two_seen,
        hot_reload_verified,
        grace_rested_count,
        permanent_flag_preserved,
        fog_gate_cleared,
        save_roundtrip_ok,
        save_checksum,
        bloodstain_frames,
        bloodstain_replayed,
        floor_message,
        nav_agents: crowd.len(),
        anim_events_fired,
        render_frames,
        render_passes: inspector.passes().len(),
        hot_reload_ok: hot_reload_monitor.success_count(),
        rhi_leaks,
        final_player_hp,
        final_boss_hp,
        final_boss_intent,
    })
}

/// Runs the AI Studio command/blueprint verification plus the deterministic
/// headless Souls sandbox and returns a merged [`pp_editor::StudioPlaytestReport`].
///
/// Leaves [`run_headless_sandbox`] and its `state_digest` completely untouched.
pub fn run_playtest_telemetry_harness() -> EngineResult<pp_editor::StudioPlaytestReport> {
    use pp_editor::{
        AiStudioCommand, AiStudioCommandBatch, AiStudioSession, ProjectManifest,
        StudioLightingSpec, StudioMaterialSpec, StudioPlaytestConfig, StudioScriptAttachment,
    };

    let manifest = ProjectManifest::new("souls-sandbox", "PlayPilot Souls Sandbox", "scenes/arena");
    let mut session = AiStudioSession::new(manifest)?;

    let batch = AiStudioCommandBatch::new(
        "souls_arena_setup",
        vec![
            AiStudioCommand::SpawnEntity {
                id: 1,
                name: "Player".to_owned(),
                parent_id: None,
                position: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            AiStudioCommand::SpawnEntity {
                id: 2,
                name: "Sword".to_owned(),
                parent_id: Some(1),
                position: [0.6, 1.0, 0.2],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            AiStudioCommand::SpawnEntity {
                id: 3,
                name: "Boss".to_owned(),
                parent_id: None,
                position: [0.0, 0.0, 12.0],
                rotation: [0.0, 1.0, 0.0, 0.0],
                scale: [2.5, 2.5, 2.5],
            },
            AiStudioCommand::SpawnEntity {
                id: 4,
                name: "GraceSite".to_owned(),
                parent_id: None,
                position: [-8.0, 0.0, -6.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.2, 1.2, 1.2],
            },
            AiStudioCommand::SetMaterial {
                entity_id: 3,
                material: StudioMaterialSpec {
                    base_color: [0.22, 0.14, 0.12, 1.0],
                    metallic: 0.75,
                    roughness: 0.35,
                    emissive: [0.9, 0.32, 0.08],
                    shader_id: BOSS_SHADER_ID.to_owned(),
                },
            },
            AiStudioCommand::SetLighting {
                lighting: StudioLightingSpec {
                    sun_direction: [-0.35, -0.82, -0.45],
                    sun_color: [1.0, 0.9, 0.76],
                    sun_intensity: 3.6,
                    ambient_intensity: 0.22,
                    fog_density: 0.004,
                    exposure: 1.05,
                },
            },
            AiStudioCommand::AttachScript {
                entity_id: 3,
                script: StudioScriptAttachment {
                    script_id: BOSS_SCRIPT_ID.to_owned(),
                    source: BOSS_AI_V2_LUAU.to_owned(),
                    enabled: true,
                },
            },
        ],
    );
    let _ = session.execute_batch(&batch)?;

    // Verify undo/redo preserves the committed authoring state.
    let before_undo = session.document().clone();
    let _ = session
        .undo()
        .ok_or_else(|| EngineError::Internal("expected undoable studio setup batch".to_owned()))?;
    let _ = session
        .redo()
        .ok_or_else(|| EngineError::Internal("expected redoable studio setup batch".to_owned()))?;
    if session.document() != &before_undo {
        return Err(EngineError::Internal(
            "studio undo/redo roundtrip mutated document state".to_owned(),
        ));
    }

    // Verify atomic rollback rejects deleting a parent with a live child.
    let invalid_batch = AiStudioCommandBatch::new(
        "reject_parent_delete",
        vec![AiStudioCommand::DespawnEntity { id: 1 }],
    );
    if session.execute_batch(&invalid_batch).is_ok() {
        return Err(EngineError::Internal(
            "studio command bus failed to reject parent despawn with live child".to_owned(),
        ));
    }

    let sandbox = run_headless_sandbox()?;
    let mut report = session.run_headless_playtest(&StudioPlaytestConfig {
        seed: 0x504C_4159_5049_4C4F,
        ticks: 120,
        target_fps: 60.0,
    })?;

    report.state_digest = sandbox.state_digest;
    report.balance.parries = sandbox.parry_count;
    report.balance.stance_breaks = sandbox.stance_breaks;
    report.balance.guard_counters = sandbox.guard_counters;
    report.balance.ripostes = sandbox.ripostes;
    report.balance.roll_evades = sandbox.roll_evades;
    report.balance.swept_hits = sandbox.swept_hits;
    report.balance.hot_reload_verified = sandbox.hot_reload_verified;
    report.collision.rhi_leaks = sandbox.rhi_leaks;
    report.passed = report.passed && sandbox.rhi_leaks == 0 && sandbox.hot_reload_verified;

    Ok(report)
}
