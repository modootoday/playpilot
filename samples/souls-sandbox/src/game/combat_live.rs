//! Live 60 Hz Souls combat simulation, Luau-driven boss AI with `F2` hot-reload,
//! Verlet capes, dynamic particles, procedural audio, Grace/Fog Gate/Bloodstain state,
//! and live terrain sculpting.

use core::f32::consts::{PI, TAU};
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

use pp_anim::{
    CombatAnimPoseKind, FootLocker, HumanoidPose, PoseInertializer, evaluate_humanoid_pose,
    gait_cycles_per_second,
};
use pp_audio::ProceduralSfxKind;
use pp_base::{DVec3, EngineResult, FrameStats, Mat4, Quat, SeededRng, Vec3};
use pp_editor::{
    HotReloadKind, HotReloadMonitor, ProfilerHistory, RenderGraphInspector, RenderGraphPassView,
    StudioPanelActions, StudioPanelState,
};
use pp_nav::AgentHandle;
use pp_physics::{
    BodyHandle, BodyKind, CharacterHandle, CharacterMoveDesc, ColliderShapeDesc, FIXED_STEP_DT,
    PhysicsBodyDesc, SweptWeaponQuery,
};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, ParticleGpu, interpolate_mood,
};
use pp_script::{BudgetKind, LuauRuntime, ScriptBudget, ScriptId, ScriptValue};
#[cfg(not(target_arch = "wasm32"))]
use pp_world::MemorySaveStorage;
use pp_world::{
    BloodstainPlayer, BloodstainRecorder, BloodstainTrace, FogGate, GraceSite, HeightmapTerrain,
    SaveManager, SaveSlotId, TerrainBrush, TerrainBrushMode, WorldStateManager,
};

use crate::game::cape::{SimulatedCape, character_root};

#[cfg(target_arch = "wasm32")]
type ActiveSaveStorage = crate::game::web_storage::WebLocalStorage;
#[cfg(not(target_arch = "wasm32"))]
type ActiveSaveStorage = MemorySaveStorage;

/// Platform-abstracted procedural audio backend for native CPAL and browser Web Audio.
pub enum DemoAudio {
    /// Native OS audio output via `cpal`.
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
    Native(pp_audio::CpalAudioBackend),
    /// Browser Web Audio API output unlocked on first user gesture.
    #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
    Web(Box<pp_audio::WebAudioBackend>),
    /// Silent fallback used by offscreen screenshots and benchmarks.
    None,
}

impl DemoAudio {
    /// Creates an enabled audio backend for the active platform.
    pub fn new_enabled() -> Self {
        #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
        {
            Self::Native(pp_audio::CpalAudioBackend::new())
        }
        #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
        {
            Self::Web(Box::new(pp_audio::WebAudioBackend::new()))
        }
        #[cfg(not(any(
            all(not(target_arch = "wasm32"), feature = "native-demo"),
            all(target_arch = "wasm32", feature = "web-demo")
        )))]
        {
            Self::None
        }
    }

    /// Unlocks the browser `AudioContext` (after a user gesture) and schedules lookahead PCM.
    pub fn unlock_and_pump(&mut self) {
        #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
        if let Self::Web(backend) = self {
            backend.unlock();
            backend.pump();
        }
    }

    /// Schedules queued lookahead audio chunks when active.
    pub fn pump(&mut self) {
        #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
        if let Self::Web(backend) = self {
            backend.pump();
        }
    }

    /// Triggers a procedural sound effect.
    pub fn trigger_sfx(&mut self, kind: ProceduralSfxKind, gain: f32, pan: f32) {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Native(b) => b.trigger_sfx(kind, gain, pan),
            #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
            Self::Web(b) => b.trigger_sfx(kind, gain, pan),
            Self::None => {
                let _ = (kind, gain, pan);
            }
        }
    }

    /// Updates dynamic combat music tension in `[0.0, 1.0]`.
    pub fn set_tension(&mut self, tension: f32) {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Native(b) => b.set_tension(tension),
            #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
            Self::Web(b) => b.set_tension(tension),
            Self::None => {
                let _ = tension;
            }
        }
    }

    /// Sets master output volume in `[0.0, 1.0]`.
    pub fn set_master_volume(&mut self, vol: f32) {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Native(b) => b.set_master_volume(vol),
            #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
            Self::Web(b) => b.set_master_volume(vol),
            Self::None => {
                let _ = vol;
            }
        }
    }

    /// Mutes or unmutes audio output.
    pub fn set_muted(&mut self, muted: bool) {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Native(b) => b.set_muted(muted),
            #[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
            Self::Web(b) => b.set_muted(muted),
            Self::None => {
                let _ = muted;
            }
        }
    }
}

use crate::camera::{LockOnTarget, SoulsCameraRig};
use crate::combat::{AttackMoveDef, CombatAction, CombatHitOutcome, EquipLoadTier, FighterState};
use crate::game::systems::{DemoPhysics, SceneEditorState, WeaponKind, WorldNav};
use crate::game::world_builder::{
    ARENA_CENTER, ARENA_RADIUS, BOSS_SCALE, CAPTAIN_SCALE, CAPTAIN_SPAWN_POS, EditablePropTemplate,
    FLOOR_MESSAGE_POS, FOG_GATE_POS, GOLDEN_CHEST_POS, GRACE_POS, PillarObstacle, SPAWN_POS,
    StaticBoxCollider, causeway_center_x, yaw_facing,
};
use crate::open_world::{
    CLIPMAP_BASE_STEP_M, CLIPMAP_MAX_REBUILDS_PER_FRAME, CellPropStreamer, DistantForest,
    ForestStand, GRACE_WAYPOINTS, LandmarkKind, MACRO_LANDMARKS, RIVER_WATER_LEVEL_M, RegionId,
    SampleClipmap, SeoulScaleWorldField, TravelMode, VistaGrass, WORLD_HALF_SPAN_M,
    sample_auto_tour_spline, sample_unloaded_ground_y, snap_render_origin,
};

pub const GRACE_ID: &str = "grace_ashen_gate";
pub const FOG_GATE_ID: &str = "fog_pale_gate";
pub const BOSS_FLAG_ID: &str = "boss_ash_titan_defeated";
const BOSS_SCRIPT_ID: &str = "scripts/boss_ai.luau";
const BOSS_LOCK_ID: u64 = 1;
const SENTINEL_LOCK_BASE: u64 = 100;
const CAPTAIN_LOCK_ID: u64 = 200;

/// Available atmosphere moods cycled by `F3` or Studio panel.
pub const MOOD_LIST: [(EnvironmentMood, &str, ColorGradingPreset); 5] = [
    (
        EnvironmentMood::Twilight,
        "Twilight",
        ColorGradingPreset::ErdtreeGold,
    ),
    (
        EnvironmentMood::Erdtree,
        "Golden Canopy",
        ColorGradingPreset::ErdtreeGold,
    ),
    (
        EnvironmentMood::Dawn,
        "Ashen Dawn",
        ColorGradingPreset::Neutral,
    ),
    (
        EnvironmentMood::Bloodmoon,
        "Bloodmoon",
        ColorGradingPreset::BloodEclipse,
    ),
    (
        EnvironmentMood::Abyss,
        "Abyssal Night",
        ColorGradingPreset::AshenBleak,
    ),
];

/// Input commands sampled once per frame for the live combat simulation.
#[derive(Debug, Clone, Default)]
pub struct LiveFrameInput {
    pub move_x: f32,
    pub move_z: f32,
    pub sprint: bool,
    pub roll_pressed: bool,
    pub light_attack_pressed: bool,
    pub heavy_attack_pressed: bool,
    pub skill_pressed: bool,
    pub swap_weapon_slot: Option<WeaponKind>,
    pub undo_pressed: bool,
    pub redo_pressed: bool,
    pub block_held: bool,
    pub parry_pressed: bool,
    pub heal_pressed: bool,
    pub interact_pressed: bool,
    pub lock_on_pressed: bool,
    pub hot_reload_pressed: bool,
    pub cycle_mood_pressed: bool,
    pub toggle_debug_pressed: bool,
    pub save_pressed: bool,
    pub load_pressed: bool,
    pub mouse_dx: f32,
    pub mouse_dy: f32,
    pub lmb_held: bool,
    pub toggle_atlas_pressed: bool,
    pub cycle_travel_mode_pressed: bool,
    pub toggle_auto_tour_pressed: bool,
    pub cycle_grace_pressed: bool,
    pub ascend_held: bool,
    pub descend_held: bool,
}

/// Maximum rolling samples retained per live weapon slash ribbon trail.
pub const WEAPON_TRAIL_CAPACITY: usize = 12;

/// One `(blade_base_world, blade_tip_world)` sample in a rolling weapon slash ribbon.
#[derive(Debug, Clone, Copy)]
pub struct WeaponTrailSample {
    pub base_world: Vec3,
    pub tip_world: Vec3,
    pub age: f32,
}

/// Rolling 12-tick trail of world-space blade segments emitting curved HDR slash ribbons.
#[derive(Debug, Clone)]
pub struct WeaponRibbonTrail {
    pub samples: Vec<WeaponTrailSample>,
    pub core_color: [f32; 4],
    pub tail_color: [f32; 4],
    pub max_age: f32,
}

impl WeaponRibbonTrail {
    /// Creates an empty trail with bright leading-edge `core_color` fading to `tail_color`.
    pub fn new(core_color: [f32; 4], tail_color: [f32; 4], max_age: f32) -> Self {
        Self {
            samples: Vec::with_capacity(WEAPON_TRAIL_CAPACITY),
            core_color,
            tail_color,
            max_age: max_age.max(0.05),
        }
    }

    /// Removes all stored blade samples.
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Appends a fresh `(blade_base_world, blade_tip_world)` sample, capping length at 12.
    pub fn push(&mut self, base_world: Vec3, tip_world: Vec3) {
        if self.samples.len() >= WEAPON_TRAIL_CAPACITY {
            self.samples.remove(0);
        }
        self.samples.push(WeaponTrailSample {
            base_world,
            tip_world,
            age: 0.0,
        });
    }

    /// Ages stored samples and prunes expired tail segments.
    pub fn tick(&mut self, dt: f32) {
        for s in &mut self.samples {
            s.age += dt;
        }
        let max_age = self.max_age;
        self.samples.retain(|s| s.age < max_age);
    }
}

/// Visual slash arc ribbon spawned during melee attacks.
#[derive(Debug, Clone, Copy)]
pub struct SlashArcVfx {
    pub origin: Vec3,
    pub yaw: f32,
    pub scale: f32,
    pub tilt: f32,
    pub tint: [f32; 4],
    pub emissive: [f32; 3],
    pub age: f32,
    pub duration: f32,
}

/// Expanding radial shockwave ring on Phase 2 roar / slam impacts.
#[derive(Debug, Clone, Copy)]
pub struct ShockwaveVfx {
    pub center: Vec3,
    pub radius: f32,
    pub max_radius: f32,
    pub age: f32,
    pub duration: f32,
    pub emissive: [f32; 3],
}

/// Lightweight billboard particle simulation entry.
#[derive(Debug, Clone, Copy)]
pub struct SimParticle {
    pub pos: Vec3,
    pub vel: Vec3,
    pub size: f32,
    pub color: [f32; 4],
    pub additive: bool,
    pub softness: f32,
    pub rotation: f32,
    pub spin: f32,
    pub age: f32,
    pub life: f32,
    pub gravity: f32,
}

/// Active player death bloodstain sitting in the world.
#[derive(Debug, Clone)]
pub struct DroppedBloodstain {
    pub position: Vec3,
    pub runes: u64,
    pub trace: BloodstainTrace,
}

/// Active banner overlay displayed center screen.
#[derive(Debug, Clone)]
pub struct ActiveBanner {
    pub text: String,
    pub color_rgba: [f32; 4],
    pub age: f32,
    pub duration: f32,
}

/// Runtime state for one patrolling Hollow Sentinel knight or the Pale Bridge Captain.
pub struct SentinelState {
    pub lock_id: u64,
    pub display_name: &'static str,
    pub is_captain: bool,
    pub scale: f32,
    pub runes_reward: u64,
    pub position: Vec3,
    pub spawn_pos: Vec3,
    pub patrol_a: Vec3,
    pub patrol_b: Vec3,
    pub patrol_to_b: bool,
    pub yaw: f32,
    pub speed: f32,
    pub fighter: FighterState,
    pub body: BodyHandle,
    pub nav_agent: Option<AgentHandle>,
    pub nav_repath_timer: f32,
    pub active_path: Vec<Vec3>,
    pub cape: SimulatedCape,
    pub pose_kind: CombatAnimPoseKind,
    pub pose_t: f32,
    pub alive: bool,
    pub death_timer: f32,
    pub attack_cooldown: f32,
    pub hit_applied_this_swing: bool,
    pub flash_timer: f32,
}

/// Runtime state for the towering boss Ashen Warden of the Pale Gate.
pub struct BossState {
    pub position: Vec3,
    pub spawn_pos: Vec3,
    pub yaw: f32,
    pub speed: f32,
    pub fighter: FighterState,
    pub body: BodyHandle,
    pub cape: SimulatedCape,
    pub pose_kind: CombatAnimPoseKind,
    pub pose_t: f32,
    pub prev_pose_kind: CombatAnimPoseKind,
    pub inertializer: PoseInertializer,
    pub foot_locker: FootLocker,
    pub cached_pose: Option<HumanoidPose>,
    pub engaged: bool,
    pub phase: u32,
    pub defeated: bool,
    pub death_timer: f32,
    pub phase2_roar_timer: f32,
    pub blade_ignited: bool,
    pub blade_glow: f32,
    pub ai_intent: String,
    pub ai_hold_ticks: u32,
    pub ai_revision: u32,
    pub ai_state_line: String,
    pub attack_cooldown: f32,
    pub current_move: Option<AttackMoveDef>,
    pub move_elapsed_ticks: u32,
    pub hit_applied_this_swing: bool,
    pub pending_event: Option<String>,
    pub flash_timer: f32,
    pub hp_delayed: f32,
    pub hp_delay_timer: f32,
    pub swing_id: u32,
    pub weapon_trail: WeaponRibbonTrail,
}

/// Complete live game simulation orchestrating combat, AI, audio, particles, and persistence.
pub struct AshenGameState {
    pub terrain: HeightmapTerrain,
    pub obstacles: Vec<PillarObstacle>,
    pub parapet_colliders: Vec<StaticBoxCollider>,
    pub physics: DemoPhysics,
    pub nav: WorldNav,
    pub player_character: Option<CharacterHandle>,
    pub active_hf_collider: Option<pp_physics::ColliderHandle>,
    pub active_hf_center_xz: [f64; 2],
    pub player_vy: f32,
    pub player_grounded: bool,
    pub fog_gate_collider: Option<BodyHandle>,
    pub editor: SceneEditorState,
    pub world_state: WorldStateManager,
    pub save_manager: SaveManager<ActiveSaveStorage>,
    pub luau: LuauRuntime,
    pub script_id: ScriptId,
    #[cfg(not(target_arch = "wasm32"))]
    pub script_path: PathBuf,
    #[cfg(target_arch = "wasm32")]
    pub script_toggle_v2: bool,
    pub script_status: String,
    pub audio: DemoAudio,
    pub rng: SeededRng,

    pub camera_rig: SoulsCameraRig,
    pub camera_pos: Vec3,
    pub camera_target: Vec3,
    pub fov_y_rad: f32,

    pub player_pos: Vec3,
    pub player_yaw: f32,
    pub player_speed: f32,
    pub player_fighter: FighterState,
    pub player_body: BodyHandle,
    pub player_cape: SimulatedCape,
    pub player_pose_kind: CombatAnimPoseKind,
    pub player_pose_t: f32,
    pub player_prev_pose_kind: CombatAnimPoseKind,
    pub player_inertializer: PoseInertializer,
    pub player_foot_locker: FootLocker,
    pub player_cached_pose: Option<HumanoidPose>,
    pub player_hp_delayed: f32,
    pub player_hp_delay_timer: f32,
    pub player_fp: f32,
    pub player_max_fp: f32,
    pub player_flash_timer: f32,
    pub player_roll_dir: Vec3,
    pub player_hit_applied_this_swing: bool,
    pub player_sweep: SweptWeaponQuery,
    pub player_dead: bool,
    pub respawn_timer: f32,
    pub heal_timer: f32,
    pub rest_timer: f32,
    pub footstep_timer: f32,

    pub flasks: u32,
    pub max_flasks: u32,
    pub runes: u64,
    pub equipped_weapon: WeaponKind,
    pub chest_opened: bool,
    pub chest_lid_open_t: f32,
    pub message_read: bool,
    pub riposte_zoom_timer: f32,
    pub fog_gate_active: bool,
    pub fog_gate_traversed: bool,

    pub sentinels: Vec<SentinelState>,
    pub boss: BossState,

    pub bloodstain_recorder: BloodstainRecorder,
    pub bloodstain: Option<DroppedBloodstain>,
    pub ghost_player: Option<BloodstainPlayer>,
    pub ghost_pos: Option<Vec3>,
    pub ghost_yaw: f32,
    pub ghost_pose_kind: CombatAnimPoseKind,

    pub particles: Vec<SimParticle>,
    pub slash_arcs: Vec<SlashArcVfx>,
    pub shockwaves: Vec<ShockwaveVfx>,
    pub player_trail: WeaponRibbonTrail,
    pub debug_sweep_samples: Vec<(Vec3, Vec3)>,

    pub banner: Option<ActiveBanner>,
    pub prompt_text: Option<String>,
    pub show_controls_hint: bool,
    pub show_debug_wireframes: bool,

    pub hitstop_ticks: u32,
    pub shake_intensity: f32,
    pub shake_dir: Vec3,
    pub sim_time: f64,
    pub accumulator: f32,
    pub frame_index: u64,
    pub terrain_dirty: bool,

    pub current_atm: AtmosphereParams,
    pub target_mood_idx: usize,
    pub active_grading: ColorGradingPreset,
    pub bloom_intensity: f32,
    pub exposure: f32,

    pub studio: StudioPanelState,
    pub profiler: ProfilerHistory,
    pub graph_inspector: RenderGraphInspector,
    pub hot_reload: HotReloadMonitor,

    // Extra visual-only overrides for static showcase shots.
    pub forced_banner_alpha: Option<f32>,
    pub hide_boss_bar_override: bool,
    pub phase2_sky_blend: f32,
    pub pending_status_badges: Vec<String>,

    // Seoul-scale open-world (`603.98 km^2`) canonical `f64` state & streaming
    pub player_world_pos: DVec3,
    pub camera_world_pos: DVec3,
    pub camera_world_target: DVec3,
    pub render_origin: DVec3,
    pub clipmap: SampleClipmap,
    pub dirty_clipmap_rings: Vec<usize>,
    clipmap_force_refresh: bool,
    pub prop_streamer: CellPropStreamer,
    pub distant_forest: DistantForest,
    pub(super) forest_stand: ForestStand,
    pub(super) forest_stand_enabled: bool,
    pub vista_grass: VistaGrass,
    pub vista_grass_cover: bool,
    pub vista_grass_blades: bool,
    pub vista_grass_uploaded: bool,
    pub(super) vista_grass_batch: Option<pp_render::GpuFoliageBatchId>,
    pub(super) medium_grass_batch: Option<pp_render::GpuFoliageBatchId>,
    pub(super) medium_grass_selection: super::GrassSelection,
    pub(super) medium_grass_dirty: bool,
    pub(super) grass_patch: super::grass_patch::GrassPatch,
    pub(super) sanctuary_grass_origin: DVec3,
    pub(super) sanctuary_grass_visible: bool,
    pub vista_grass_upload_dirty: bool,
    pub(super) vista_grass_selection: super::GrassSelection,
    pub travel_mode: TravelMode,
    pub auto_tour_active: bool,
    pub auto_tour_t: f64,
    pub world_atlas_open: bool,
    pub current_region: RegionId,
    pub discovered_regions: [bool; RegionId::COUNT],
    pub grace_index: usize,
    pub open_world_vista_mode: bool,
    pub hide_player_mesh: bool,
    pub landmark_base_ys: [f64; MACRO_LANDMARKS.len()],
    pub grace_ground_ys: [f64; GRACE_WAYPOINTS.len()],
}

impl AshenGameState {
    /// Initializes the live game state anchored on `terrain` and `obstacles`.
    pub fn new(
        terrain: HeightmapTerrain,
        obstacles: Vec<PillarObstacle>,
        with_audio: bool,
        grass_count: usize,
    ) -> EngineResult<Self> {
        Self::new_with_colliders(terrain, obstacles, Vec::new(), with_audio, grass_count)
    }

    /// Initializes the live game state including bridge parapet colliders registered in `DemoPhysics`.
    pub fn new_with_colliders(
        terrain: HeightmapTerrain,
        obstacles: Vec<PillarObstacle>,
        parapet_colliders: Vec<StaticBoxCollider>,
        with_audio: bool,
        grass_count: usize,
    ) -> EngineResult<Self> {
        let mut physics = DemoPhysics::new_for_platform();
        for obs in &obstacles {
            let py = terrain.height_at(obs.x, obs.z);
            let _ = physics.add_static_cylinder(Vec3::new(obs.x, py, obs.z), obs.radius, 12.0);
        }
        for pc in &parapet_colliders {
            let _ = physics.add_static_box(pc.center, pc.half_extents, pc.yaw);
        }
        // Register solid bridge deck colliders for all three Great Rift Viaducts (`y_top ~= +42.5`).
        for lm in &MACRO_LANDMARKS {
            if lm.kind == LandmarkKind::GreatViaduct {
                let deck_center = Vec3::new(lm.xz[0] as f32, 38.0, lm.xz[1] as f32);
                let _ =
                    physics.add_static_box(deck_center, Vec3::new(11.0, 4.5, 280.0), lm.yaw_rad);
            }
        }
        let fg_y = terrain.height_at(FOG_GATE_POS.x, FOG_GATE_POS.z);
        let fog_gate_collider = physics
            .add_static_box(
                Vec3::new(FOG_GATE_POS.x, fg_y + 5.5, FOG_GATE_POS.z),
                Vec3::new(4.7, 5.5, 0.35),
                0.0,
            )
            .ok();

        let mut nav = WorldNav::bake_three_zones(&terrain, &obstacles)?;
        let rng = SeededRng::new(0xA54E_6A7E_2026);

        let spawn_y = terrain.height_at(SPAWN_POS.x, SPAWN_POS.z);
        let player_pos = Vec3::new(SPAWN_POS.x, spawn_y, SPAWN_POS.z);
        let mut player_body_desc = PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            player_pos.as_dvec3() + DVec3::new(0.0, 0.9, 0.0),
            ColliderShapeDesc::capsule(0.55, 0.36),
        );
        // Mark player body as sensor so the character controller never stands on its own capsule.
        player_body_desc.is_sensor = 1;
        let player_body = physics.create_body(&player_body_desc)?;
        let player_character = physics
            .create_character(
                player_pos.as_dvec3() + DVec3::new(0.0, 0.9, 0.0),
                0.52,
                0.38,
            )
            .ok();

        let boss_spawn = Vec3::new(
            ARENA_CENTER.x,
            terrain.height_at(ARENA_CENTER.x, -26.5),
            -26.5,
        );
        let boss_body = physics.create_body(&PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            boss_spawn.as_dvec3() + DVec3::new(0.0, 1.8, 0.0),
            ColliderShapeDesc::capsule(1.15, 0.78),
        ))?;

        // Two patrolling Hollow Sentinels + Mini-Boss Pale Bridge Captain guarding Zone 2 Golden Seed Chest!
        let s0_z = 14.5_f32;
        let s0_x = causeway_center_x(s0_z);
        let s0_pos = Vec3::new(s0_x, terrain.height_at(s0_x, s0_z), s0_z);
        let s0_body = physics.create_body(&PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            s0_pos.as_dvec3() + DVec3::new(0.0, 0.9, 0.0),
            ColliderShapeDesc::capsule(0.55, 0.42),
        ))?;
        let s0_agent = nav.add_enemy_agent(s0_pos, 0.46, 1.85, 2.75).ok();

        let s1_z = 7.4_f32;
        let s1_x = causeway_center_x(s1_z) + 1.0;
        let s1_pos = Vec3::new(s1_x, terrain.height_at(s1_x, s1_z), s1_z);
        let s1_body = physics.create_body(&PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            s1_pos.as_dvec3() + DVec3::new(0.0, 0.9, 0.0),
            ColliderShapeDesc::capsule(0.55, 0.42),
        ))?;
        let s1_agent = nav.add_enemy_agent(s1_pos, 0.46, 1.85, 2.75).ok();

        let cap_pos = Vec3::new(
            CAPTAIN_SPAWN_POS.x,
            terrain.height_at(CAPTAIN_SPAWN_POS.x, CAPTAIN_SPAWN_POS.z),
            CAPTAIN_SPAWN_POS.z,
        );
        let cap_body = physics.create_body(&PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            cap_pos.as_dvec3() + DVec3::new(0.0, 1.25, 0.0),
            ColliderShapeDesc::capsule(0.75, 0.56),
        ))?;
        let cap_agent = nav.add_enemy_agent(cap_pos, 0.58, 2.45, 3.05).ok();

        let sentinels = vec![
            SentinelState {
                lock_id: SENTINEL_LOCK_BASE,
                display_name: "Hollow Sentinel",
                is_captain: false,
                scale: 1.02,
                runes_reward: 450,
                position: s0_pos,
                spawn_pos: s0_pos,
                patrol_a: Vec3::new(s0_x - 2.6, s0_pos.y, s0_z + 1.4),
                patrol_b: Vec3::new(s0_x + 2.8, s0_pos.y, s0_z - 1.6),
                patrol_to_b: true,
                yaw: PI,
                speed: 0.0,
                fighter: FighterState::new(340.0, 90.0, 35.0, 75.0, EquipLoadTier::Heavy),
                body: s0_body,
                nav_agent: s0_agent,
                nav_repath_timer: 0.0,
                active_path: Vec::new(),
                cape: {
                    let idle =
                        evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
                    let root = character_root(Vec3::ZERO, PI, 1.0, &idle);
                    SimulatedCape::new(&idle, root, PI, 1.0, Vec3::new(1.2, 0.2, 0.6))?
                },
                pose_kind: CombatAnimPoseKind::Idle,
                pose_t: 0.0,
                alive: true,
                death_timer: 0.0,
                attack_cooldown: 1.2,
                hit_applied_this_swing: false,
                flash_timer: 0.0,
            },
            SentinelState {
                lock_id: SENTINEL_LOCK_BASE + 1,
                display_name: "Hollow Sentinel",
                is_captain: false,
                scale: 1.02,
                runes_reward: 450,
                position: s1_pos,
                spawn_pos: s1_pos,
                patrol_a: Vec3::new(causeway_center_x(s1_z) - 2.8, s1_pos.y, s1_z),
                patrol_b: Vec3::new(causeway_center_x(s1_z) + 2.8, s1_pos.y, s1_z - 1.2),
                patrol_to_b: false,
                yaw: PI * 0.9,
                speed: 0.0,
                fighter: FighterState::new(380.0, 95.0, 40.0, 80.0, EquipLoadTier::Heavy),
                body: s1_body,
                nav_agent: s1_agent,
                nav_repath_timer: 0.0,
                active_path: Vec::new(),
                cape: {
                    let idle =
                        evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
                    let root = character_root(Vec3::ZERO, PI * 0.9, 1.02, &idle);
                    SimulatedCape::new(&idle, root, PI * 0.9, 1.02, Vec3::new(1.2, 0.2, 0.6))?
                },
                pose_kind: CombatAnimPoseKind::Idle,
                pose_t: 0.0,
                alive: true,
                death_timer: 0.0,
                attack_cooldown: 1.4,
                hit_applied_this_swing: false,
                flash_timer: 0.0,
            },
            SentinelState {
                lock_id: CAPTAIN_LOCK_ID,
                display_name: "PALE BRIDGE CAPTAIN",
                is_captain: true,
                scale: CAPTAIN_SCALE,
                runes_reward: 2_000,
                position: cap_pos,
                spawn_pos: cap_pos,
                patrol_a: Vec3::new(cap_pos.x - 1.8, cap_pos.y, cap_pos.z + 1.0),
                patrol_b: Vec3::new(cap_pos.x + 2.0, cap_pos.y, cap_pos.z - 0.6),
                patrol_to_b: true,
                yaw: 0.0,
                speed: 0.0,
                fighter: FighterState::new(920.0, 140.0, 62.0, 100.0, EquipLoadTier::Heavy),
                body: cap_body,
                nav_agent: cap_agent,
                nav_repath_timer: 0.0,
                active_path: Vec::new(),
                cape: {
                    let idle =
                        evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
                    let root = character_root(Vec3::ZERO, 0.0, CAPTAIN_SCALE, &idle);
                    SimulatedCape::new(&idle, root, 0.0, CAPTAIN_SCALE, Vec3::new(1.4, 0.2, 0.8))?
                },
                pose_kind: CombatAnimPoseKind::Idle,
                pose_t: 0.0,
                alive: true,
                death_timer: 0.0,
                attack_cooldown: 1.0,
                hit_applied_this_swing: false,
                flash_timer: 0.0,
            },
        ];

        // World state manager: Site of Grace + Pale Gate Fog Gate.
        let mut world_state = WorldStateManager::new();
        world_state.register_grace(GraceSite {
            id: GRACE_ID.into(),
            name: "Ashen Gate Overlook".into(),
            position: GRACE_POS.as_dvec3(),
            discovered: true,
            rested_count: 0,
        });
        world_state.register_fog_gate(FogGate {
            id: FOG_GATE_ID.into(),
            boss_flag_id: BOSS_FLAG_ID.into(),
            position: FOG_GATE_POS.as_dvec3(),
            yaw: 0.0,
            width: 9.4,
            active: true,
        });
        let _ = world_state.rest_at_grace(GRACE_ID);

        // Luau sandboxed boss AI (disk hot-reload on native, embedded v1<->v2 toggle on wasm32).
        let mut luau = LuauRuntime::new(ScriptBudget::default())?;
        let script_id = ScriptId::from(BOSS_SCRIPT_ID);
        #[cfg(not(target_arch = "wasm32"))]
        let script_path = resolve_boss_script_path();
        #[cfg(not(target_arch = "wasm32"))]
        let initial_src =
            fs::read_to_string(&script_path).unwrap_or_else(|_| FALLBACK_BOSS_AI.to_owned());
        #[cfg(target_arch = "wasm32")]
        let initial_src = BOSS_AI_V1_SRC.to_owned();
        let mut hot_reload = HotReloadMonitor::default();
        let mut loaded_ok = false;
        let script_status = match luau.load_script(script_id.clone(), &initial_src) {
            Ok(()) => {
                loaded_ok = true;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    format!("Loaded {}", script_path.display())
                }
                #[cfg(target_arch = "wasm32")]
                {
                    "Loaded embedded boss_ai.luau (v1 measured)".to_owned()
                }
            }
            Err(err) => {
                let _ = luau.load_script(script_id.clone(), FALLBACK_BOSS_AI);
                hot_reload.record_error(BOSS_SCRIPT_ID, HotReloadKind::Script, 0, format!("{err}"));
                format!("Fallback AI ({err})")
            }
        };
        if loaded_ok {
            hot_reload.record_success(BOSS_SCRIPT_ID, HotReloadKind::Script, 0);
        }

        let mut audio = if with_audio {
            let mut backend = DemoAudio::new_enabled();
            backend.set_master_volume(0.65);
            backend.set_tension(0.12);
            backend
        } else {
            DemoAudio::None
        };
        audio.set_muted(false);

        let camera_rig = SoulsCameraRig {
            yaw: PI, // looking north (-Z)
            pitch: -0.14,
            desired_distance: 5.4,
            current_distance: 5.4,
            ..Default::default()
        };

        let mut initial_atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
        initial_atm.sun_direction = Vec3::new(-0.56, 0.30, -0.77).normalize();
        initial_atm.sun_intensity = 3.2;
        initial_atm.ambient_intensity = 0.42;

        let studio = StudioPanelState {
            visible: false,
            sun_elevation_deg: 17.5,
            sun_azimuth_deg: -36.0,
            fog_density: initial_atm.fog_density,
            bloom_intensity: 0.36,
            exposure: 0.0,
            enable_ssao: true,
            enable_god_rays: true,
            enable_normal_maps: true,
            ssao_strength: 0.72,
            god_ray_intensity: 0.42,
            mood_index: 0,
            mood_names: MOOD_LIST.iter().map(|(_, n, _)| (*n).to_owned()).collect(),
            master_volume: 0.65,
            script_status: script_status.clone(),
            grass_count,
            ..Default::default()
        };

        let mut graph_inspector = RenderGraphInspector::new();
        graph_inspector.update(
            0,
            vec![
                RenderGraphPassView::new("Depth Prepass", 1, 3_686_400, 3_686_400),
                RenderGraphPassView::new("CSM Shadows (2048x2)", 1, 33_554_432, 33_554_432),
                RenderGraphPassView::new("Half-Res SSAO + Blur", 2, 1_843_200, 921_600),
                RenderGraphPassView::new("Sky + Clouds", 1, 7_372_800, 7_372_800),
                RenderGraphPassView::new("HDR Forward PBR", 2, 14_745_600, 14_745_600),
                RenderGraphPassView::new("Wind Foliage + Particles", 1, 4_194_304, 2_097_152),
                RenderGraphPassView::new("Volumetric God-Rays", 1, 1_843_200, 921_600),
                RenderGraphPassView::new("Weapon Slash Ribbons", 1, 524_288, 524_288),
                RenderGraphPassView::new("Bloom + ACES Tonemap", 1, 7_372_800, 3_686_400),
                RenderGraphPassView::new("egui Studio & HUD", 1, 1_048_576, 1_048_576),
            ],
        );

        let boss_hp_max = 2_400.0_f32;
        let boss = BossState {
            position: boss_spawn,
            spawn_pos: boss_spawn,
            yaw: PI,
            speed: 0.0,
            fighter: FighterState::new(boss_hp_max, 220.0, 95.0, 160.0, EquipLoadTier::Heavy),
            body: boss_body,
            cape: {
                let idle =
                    evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
                let root = character_root(Vec3::ZERO, PI, BOSS_SCALE, &idle);
                SimulatedCape::new(&idle, root, PI, BOSS_SCALE, Vec3::new(1.8, 0.2, 1.0))?
            },
            pose_kind: CombatAnimPoseKind::Idle,
            pose_t: 0.0,
            prev_pose_kind: CombatAnimPoseKind::Idle,
            inertializer: PoseInertializer::new(0.08),
            foot_locker: FootLocker::default(),
            cached_pose: None,
            engaged: false,
            phase: 1,
            defeated: false,
            death_timer: 0.0,
            phase2_roar_timer: 0.0,
            blade_ignited: false,
            blade_glow: 0.0,
            ai_intent: "idle".into(),
            ai_hold_ticks: 0,
            ai_revision: 1,
            ai_state_line: "rev=1;phase=1;intent=idle".into(),
            attack_cooldown: 0.8,
            current_move: None,
            move_elapsed_ticks: 0,
            hit_applied_this_swing: false,
            pending_event: None,
            flash_timer: 0.0,
            hp_delayed: boss_hp_max,
            hp_delay_timer: 0.0,
            swing_id: 0,
            weapon_trail: WeaponRibbonTrail::new(
                [5.5, 4.4, 2.2, 0.96],
                [2.8, 0.55, 0.14, 0.0],
                0.28,
            ),
        };

        let player_hp_max = 650.0_f32;
        let mut state = Self {
            terrain,
            obstacles,
            parapet_colliders,
            physics,
            nav,
            player_character,
            active_hf_collider: None,
            active_hf_center_xz: [0.0, 0.0],
            player_vy: 0.0,
            player_grounded: true,
            fog_gate_collider,
            editor: SceneEditorState::new(),
            world_state,
            save_manager: SaveManager::new(ActiveSaveStorage::default()),
            luau,
            script_id,
            #[cfg(not(target_arch = "wasm32"))]
            script_path,
            #[cfg(target_arch = "wasm32")]
            script_toggle_v2: false,
            script_status,
            audio,
            rng,
            camera_rig,
            camera_pos: player_pos + Vec3::new(0.0, 2.8, 5.2),
            camera_target: player_pos + Vec3::new(0.0, 1.5, -6.0),
            fov_y_rad: 52.0_f32.to_radians(),
            player_pos,
            player_yaw: 0.0,
            player_speed: 0.0,
            player_fighter: FighterState::new(
                player_hp_max,
                140.0,
                42.0,
                100.0,
                EquipLoadTier::Medium,
            ),
            player_body,
            player_cape: {
                let idle =
                    evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
                let root = character_root(Vec3::ZERO, 0.0, 1.0, &idle);
                SimulatedCape::new(&idle, root, 0.0, 1.0, Vec3::new(1.4, 0.2, 0.8))?
            },
            player_pose_kind: CombatAnimPoseKind::Idle,
            player_pose_t: 0.0,
            player_prev_pose_kind: CombatAnimPoseKind::Idle,
            player_inertializer: PoseInertializer::new(0.08),
            player_foot_locker: FootLocker::default(),
            player_cached_pose: None,
            player_hp_delayed: player_hp_max,
            player_hp_delay_timer: 0.0,
            player_fp: 120.0,
            player_max_fp: 120.0,
            player_flash_timer: 0.0,
            player_roll_dir: Vec3::NEG_Z,
            player_hit_applied_this_swing: false,
            player_sweep: SweptWeaponQuery::new(0.45, 6)?,
            player_dead: false,
            respawn_timer: 0.0,
            heal_timer: 0.0,
            rest_timer: 0.0,
            footstep_timer: 0.0,
            flasks: 3,
            max_flasks: 3,
            runes: 1_250,
            equipped_weapon: WeaponKind::LongswordShield,
            chest_opened: false,
            chest_lid_open_t: 0.0,
            message_read: false,
            riposte_zoom_timer: 0.0,
            fog_gate_active: true,
            fog_gate_traversed: false,
            sentinels,
            boss,
            bloodstain_recorder: BloodstainRecorder::new(),
            bloodstain: None,
            ghost_player: None,
            ghost_pos: None,
            ghost_yaw: 0.0,
            ghost_pose_kind: CombatAnimPoseKind::Idle,
            particles: Vec::with_capacity(512),
            slash_arcs: Vec::with_capacity(16),
            shockwaves: Vec::with_capacity(8),
            player_trail: WeaponRibbonTrail::new(
                [5.2, 4.5, 2.6, 0.95],
                [2.6, 0.72, 0.18, 0.0],
                0.24,
            ),
            debug_sweep_samples: Vec::with_capacity(24),
            banner: None,
            prompt_text: None,
            show_controls_hint: true,
            show_debug_wireframes: false,
            hitstop_ticks: 0,
            shake_intensity: 0.0,
            shake_dir: Vec3::ZERO,
            sim_time: 0.0,
            accumulator: 0.0,
            frame_index: 0,
            terrain_dirty: false,
            current_atm: initial_atm,
            target_mood_idx: 0,
            active_grading: ColorGradingPreset::ErdtreeGold,
            bloom_intensity: 0.36,
            exposure: 0.0,
            studio,
            profiler: ProfilerHistory::default(),
            graph_inspector,
            hot_reload,
            forced_banner_alpha: None,
            hide_boss_bar_override: false,
            phase2_sky_blend: 0.0,
            pending_status_badges: Vec::new(),
            player_world_pos: player_pos.as_dvec3(),
            camera_world_pos: (player_pos + Vec3::new(0.0, 2.8, 5.2)).as_dvec3(),
            camera_world_target: (player_pos + Vec3::new(0.0, 1.5, -6.0)).as_dvec3(),
            render_origin: DVec3::ZERO,
            clipmap: SampleClipmap::new()?,
            dirty_clipmap_rings: Vec::new(),
            clipmap_force_refresh: false,
            prop_streamer: CellPropStreamer::new(),
            distant_forest: DistantForest::default(),
            forest_stand: ForestStand::default(),
            forest_stand_enabled: true,
            vista_grass: VistaGrass::default(),
            vista_grass_cover: true,
            vista_grass_blades: true,
            vista_grass_uploaded: false,
            vista_grass_batch: None,
            medium_grass_batch: None,
            medium_grass_selection: super::GrassSelection::default(),
            medium_grass_dirty: true,
            grass_patch: super::grass_patch::GrassPatch::default(),
            sanctuary_grass_origin: DVec3::ZERO,
            sanctuary_grass_visible: true,
            vista_grass_upload_dirty: false,
            vista_grass_selection: super::GrassSelection::default(),
            travel_mode: TravelMode::Foot,
            auto_tour_active: false,
            auto_tour_t: 0.0,
            world_atlas_open: false,
            current_region: RegionId::AshenGateSanctuary,
            discovered_regions: [true, false, false, false, false, false, false],
            grace_index: 0,
            open_world_vista_mode: false,
            hide_player_mesh: false,
            landmark_base_ys: [0.0; MACRO_LANDMARKS.len()],
            grace_ground_ys: [0.0; GRACE_WAYPOINTS.len()],
        };
        state.refresh_clipmap([f64::from(player_pos.x), f64::from(player_pos.z)], true)?;
        state.rebuild_local_physics_heightfield(f64::from(player_pos.x), f64::from(player_pos.z));
        let sanctuary_fn = |x: f32, z: f32| state.terrain.height_at(x, z);
        for (slot, lm) in state
            .landmark_base_ys
            .iter_mut()
            .zip(MACRO_LANDMARKS.iter())
        {
            *slot = match lm.kind {
                LandmarkKind::GreatViaduct => -18.0,
                _ => SeoulScaleWorldField::sample_height(lm.xz[0], lm.xz[1], Some(&sanctuary_fn)),
            };
        }
        for (slot, wp) in state.grace_ground_ys.iter_mut().zip(GRACE_WAYPOINTS.iter()) {
            *slot = SeoulScaleWorldField::sample_height(wp.xz[0], wp.xz[1], Some(&sanctuary_fn));
        }
        state.prop_streamer.update(
            f64::from(player_pos.x),
            f64::from(player_pos.z),
            Some(&sanctuary_fn),
        );
        state.seed_ambient_embers();
        state.sync_physics_bodies();
        Ok(state)
    }

    /// Evaluates canonical open-world height at `(wx, wz)`, seamlessly delegating
    /// to the handcrafted Ashen Gate sanctuary heightfield inside `r <= 92 m`.
    #[inline]
    pub fn sample_world_height_f64(&self, wx: f64, wz: f64) -> f64 {
        let local_fn = |x: f32, z: f32| self.terrain.height_at(x, z);
        SeoulScaleWorldField::sample_height(wx, wz, Some(&local_fn))
    }

    /// View transfer is controlled by canonical camera clearance, not the
    /// locomotion/streaming mode or distance from spawn. Between 20 and
    /// 120 metres above the analytical terrain, transition smoothly from
    /// authored near-ground mood fog to the existing physical vista.
    pub fn aerial_blend_weight(&self) -> f32 {
        let eye = self.camera_world_pos;
        if !eye.is_finite() {
            return 0.0;
        }
        let clearance = eye.y - self.sample_world_height_f64(eye.x, eye.z);
        if !clearance.is_finite() {
            return 0.0;
        }
        let t = ((clearance - 20.0) / 100.0).clamp(0.0, 1.0);
        (t * t * t * (t * (t * 6.0 - 15.0) + 10.0)) as f32
    }
    /// Refresh engine geometry and sample materials, retaining pending GPU
    /// dependencies until the renderer acknowledges the entire batch.
    /// Rendering-only distant forest cache; no new colliders/gameplay state.
    pub fn refresh_distant_forest(&mut self, settle: bool) {
        if self.open_world_vista_mode {
            let cam = [self.camera_world_pos.x, self.camera_world_pos.z];
            let local = |x: f32, z: f32| self.terrain.height_at(x, z);
            self.distant_forest.update(
                cam,
                &self.prop_streamer,
                &self.clipmap,
                Some(&local),
                settle,
            );
        }
        self.refresh_forest_stand(settle);
    }

    pub(super) fn refresh_forest_stand(&mut self, settle: bool) {
        if !self.forest_stand_enabled {
            self.forest_stand.invalidate();
            return;
        }
        if !self.dirty_clipmap_rings.is_empty() {
            self.forest_stand.suspend_projection();
            return;
        }
        let local = |x: f32, z: f32| self.terrain.height_at(x, z);
        self.forest_stand.update(
            [self.camera_world_pos.x, self.camera_world_pos.z],
            &self.prop_streamer,
            &self.clipmap,
            Some(&local),
            settle,
        );
    }

    pub(super) fn refresh_clipmap(&mut self, camera: [f64; 2], force: bool) -> EngineResult<()> {
        if self.terrain_dirty {
            self.distant_forest.invalidate();
            self.forest_stand.invalidate();
            self.vista_grass.invalidate();
            self.vista_grass_upload_dirty = true;
            self.medium_grass_dirty = true;
            self.grass_patch.invalidate();
        }
        let local_fn = |x: f32, z: f32| self.terrain.height_at(x, z);
        let force = force || self.clipmap_force_refresh;
        let changed = match self.clipmap.refresh_with_cover(
            camera,
            CLIPMAP_MAX_REBUILDS_PER_FRAME,
            force,
            Some(&local_fn),
            self.vista_grass_cover,
        ) {
            Ok(changed) => {
                self.clipmap_force_refresh = false;
                changed
            }
            Err(err) => {
                self.clipmap_force_refresh = true;
                return Err(err);
            }
        };
        for index in changed {
            if !self.dirty_clipmap_rings.contains(&index) {
                self.dirty_clipmap_rings.push(index);
            }
        }
        Ok(())
    }

    /// Exact rendered Ring-0 triangle surface, with analytical lattice
    /// fallback only outside the committed solid center.
    pub fn sample_rendered_ground_y(&self, wx: f64, wz: f64) -> f64 {
        self.clipmap.rendered_ground_y(wx, wz).unwrap_or_else(|| {
            let local_fn = |x: f32, z: f32| self.terrain.height_at(x, z);
            sample_unloaded_ground_y(wx, wz, Some(&local_fn))
        })
    }
    /// Streams a `33 x 33` (`64 m x 64 m` @ `2 m` spacing) Ring-0-aligned local
    /// heightfield collider around `(cx, cz)` across the `604 km^2` continent.
    pub fn rebuild_local_physics_heightfield(&mut self, cx: f64, cz: f64) {
        const DIM: u32 = 33;
        let step = CLIPMAP_BASE_STEP_M;
        let snapped_x = (cx / step).round() * step;
        let snapped_z = (cz / step).round() * step;
        let half_span = ((DIM - 1) as f64) * 0.5 * step;
        let origin_x = snapped_x - half_span;
        let origin_z = snapped_z - half_span;
        let mut heights = Vec::with_capacity((DIM * DIM) as usize);
        for rz in 0..DIM {
            let wz = origin_z + f64::from(rz) * step;
            for cx_i in 0..DIM {
                let wx = origin_x + f64::from(cx_i) * step;
                heights.push(self.sample_rendered_ground_y(wx, wz) as f32);
            }
        }
        if let Some(old_hf) = self.active_hf_collider.take() {
            let _ = self.physics.remove_heightfield(old_hf);
        }
        if let Ok(new_hf) = self.physics.add_local_heightfield(
            DVec3::new(origin_x, 0.0, origin_z),
            DIM,
            DIM,
            step as f32,
            &heights,
        ) {
            self.active_hf_collider = Some(new_hf);
            self.active_hf_center_xz = [snapped_x, snapped_z];
        }
    }

    /// Converts a canonical `f64` world point into `f32` render space relative to `render_origin`.
    #[inline]
    pub fn to_render_space(&self, p: DVec3) -> Vec3 {
        (p - self.render_origin).as_vec3()
    }

    /// Instantly warps the player to a Site of Grace across the `604 km^2` continent.
    pub fn teleport_to_grace(&mut self, id: &str) -> bool {
        let Some((idx, wp)) = GRACE_WAYPOINTS.iter().enumerate().find(|(_, w)| w.id == id) else {
            return false;
        };
        self.grace_index = idx;
        self.auto_tour_active = false;
        self.world_atlas_open = false;
        self.open_world_vista_mode = false;
        self.hide_player_mesh = false;
        self.hide_boss_bar_override = idx != 0;

        let ground_y = self
            .sample_world_height_f64(wp.xz[0], wp.xz[1])
            .max(RIVER_WATER_LEVEL_M + 2.0);
        let dest = if self.travel_mode == TravelMode::AerialTour {
            DVec3::new(wp.xz[0], ground_y + 95.0, wp.xz[1])
        } else {
            DVec3::new(wp.xz[0], ground_y, wp.xz[1])
        };
        self.player_world_pos = dest;
        self.player_pos = dest.as_vec3();
        self.camera_rig.yaw = wp.yaw_rad;
        self.player_yaw = yaw_facing(
            Vec3::ZERO,
            Vec3::new(wp.yaw_rad.sin(), 0.0, wp.yaw_rad.cos()),
        );
        self.camera_rig.pitch = if self.travel_mode == TravelMode::AerialTour {
            -0.20
        } else {
            -0.14
        };
        self.camera_rig.clear_lock_on();
        if let Some(origin) = snap_render_origin(dest) {
            self.render_origin = origin;
        }
        if let Err(err) = self.refresh_clipmap([dest.x, dest.z], true) {
            eprintln!("clipmap warp refresh failed: {err}");
        }
        self.rebuild_local_physics_heightfield(dest.x, dest.z);
        let exact_tri_y = self
            .sample_rendered_ground_y(dest.x, dest.z)
            .max(RIVER_WATER_LEVEL_M + 1.0);
        let grounded_dest = if self.travel_mode == TravelMode::AerialTour {
            DVec3::new(dest.x, exact_tri_y + 95.0, dest.z)
        } else {
            DVec3::new(dest.x, exact_tri_y + 0.02, dest.z)
        };
        self.player_world_pos = grounded_dest;
        self.player_pos = grounded_dest.as_vec3();
        self.player_vy = 0.0;
        self.player_grounded = self.travel_mode != TravelMode::AerialTour;
        if let Some(ch) = self.player_character {
            let _ = self
                .physics
                .set_character_position(ch, grounded_dest + DVec3::new(0.0, 0.9, 0.0));
        }
        let local_fn = |x: f32, z: f32| self.terrain.height_at(x, z);
        self.prop_streamer.update(dest.x, dest.z, Some(&local_fn));

        // Keep boss disengaged when traveling away from sanctuary.
        if idx != 0 {
            self.boss.engaged = false;
            self.phase2_sky_blend = 0.0;
        }
        // Reset cape cleanly on teleport in character-local space so cloth never streaks.
        let p_pose = self.eval_player_pose();
        let p_root = character_root(Vec3::ZERO, self.player_yaw, 1.0, &p_pose);
        self.player_cape.reset(&p_pose, p_root, self.player_yaw);

        // Update region & show discovery banner.
        self.current_region = wp.region;
        self.discovered_regions[wp.region.index()] = true;
        self.set_mood(wp.region.default_mood_index());
        self.audio
            .trigger_sfx(ProceduralSfxKind::BeaconHum, 0.72, 0.0);
        self.banner = Some(ActiveBanner {
            text: wp.name.to_uppercase(),
            color_rgba: [1.0, 0.86, 0.46, 1.0],
            age: 0.0,
            duration: 2.6,
        });
        self.sync_camera_world_from_rig();
        true
    }

    fn sync_camera_world_from_rig(&mut self) {
        let dist = match self.travel_mode {
            TravelMode::Foot => f64::from(self.camera_rig.current_distance),
            TravelMode::SpectralSteed => 9.5,
            TravelMode::AerialTour => 16.0,
        };
        let (sin_p, cos_p) = self.camera_rig.pitch.sin_cos();
        let (sin_y, cos_y) = self.camera_rig.yaw.sin_cos();
        let fwd = DVec3::new(
            f64::from(sin_y * cos_p),
            f64::from(sin_p),
            f64::from(cos_y * cos_p),
        );
        let pivot = self.player_world_pos + DVec3::new(0.0, 1.85, 0.0);
        let mut eye = pivot - fwd * dist;
        let ground = self.sample_world_height_f64(eye.x, eye.z);
        if eye.y < ground + 1.2 {
            eye.y = ground + 1.2;
        }
        self.camera_world_pos = eye;
        self.camera_world_target = pivot + fwd * 8.0;
        self.camera_pos = self.to_render_space(self.camera_world_pos);
        self.camera_target = self.to_render_space(self.camera_world_target);
    }

    /// Configures a sweeping panoramic vista screenshot over the `604 km^2` continent
    /// showing the Ashen Rift River, Great Rift Viaduct, Sunken Isle, Radiant World Tree,
    /// and snow-dusted Crownspire Highlands (`+836 m`) across `15+ km`.
    pub fn setup_world_vista_shot(&mut self) {
        self.travel_mode = TravelMode::AerialTour;
        self.open_world_vista_mode = true;
        self.hide_player_mesh = true;
        self.hide_boss_bar_override = true;
        self.show_controls_hint = true;
        self.world_atlas_open = false;
        self.boss.engaged = false;
        self.prompt_text = None;

        // Elevated vantage overlooking the Ashen Rift River, Great Rift Viaduct,
        // Crownspire Obsidian Citadel (`+836 m` peak), and 720m Colossal Radiant World Tree!
        let eye_xz = [-1_250.0, 4_100.0];
        let target_xz = [1_150.0, -1_800.0];
        let eye_ground = self.sample_world_height_f64(eye_xz[0], eye_xz[1]);
        let target_ground = self.sample_world_height_f64(target_xz[0], target_xz[1]);
        // Keep vantage cleanly above the southern ridge and foreground slopes.
        let near_peak = (1..=6)
            .map(|i| {
                let t = f64::from(i) / 16.0;
                let px = eye_xz[0] + (target_xz[0] - eye_xz[0]) * t;
                let pz = eye_xz[1] + (target_xz[1] - eye_xz[1]) * t;
                self.sample_world_height_f64(px, pz)
            })
            .fold(eye_ground, f64::max);
        let eye = DVec3::new(eye_xz[0], (near_peak + 140.0).max(265.0), eye_xz[1]);
        let target = DVec3::new(
            target_xz[0],
            (target_ground + 25.0).max(120.0),
            target_xz[1],
        );
        self.player_world_pos = eye;
        self.player_pos = eye.as_vec3();
        self.player_yaw = yaw_facing(Vec3::ZERO, (target - eye).as_vec3());
        self.camera_world_pos = eye;
        self.camera_world_target = target;
        if let Some(origin) = snap_render_origin(eye) {
            self.render_origin = origin;
        }
        self.camera_pos = self.to_render_space(eye);
        self.camera_target = self.to_render_space(target);
        self.fov_y_rad = 56.0_f32.to_radians();
        self.current_region = SeoulScaleWorldField::region_at(eye.x, eye.z);
        if let Err(err) = self.refresh_clipmap([eye.x, eye.z], true) {
            eprintln!("clipmap vista refresh failed: {err}");
        }
        let local_fn = |x: f32, z: f32| self.terrain.height_at(x, z);
        self.prop_streamer.update(eye.x, eye.z, Some(&local_fn));

        let mut atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
        atm.sun_direction = Vec3::new(0.68, 0.24, -0.69).normalize();
        atm.sun_color = Vec3::new(1.0, 0.68, 0.36);
        atm.sun_intensity = 2.05;
        atm.fog_color = Vec3::new(0.18, 0.16, 0.26);
        atm.fog_density = 0.000062;
        atm.fog_start = 600.0;
        atm.fog_end = 18_500.0;
        atm.ambient_intensity = 0.36;
        self.current_atm = atm;
        self.active_grading = ColorGradingPreset::ErdtreeGold;
        self.bloom_intensity = 0.14;
        self.particles.clear();
    }

    /// Configures the panoramic vista with the interactive `604 km^2` `[M]` World Atlas modal open.
    pub fn setup_world_atlas_shot(&mut self) {
        self.setup_world_vista_shot();
        self.world_atlas_open = true;
        self.show_controls_hint = false;
    }

    /// Configures the breathtaking spawn-cliff vista screenshot (`overview`).
    pub fn setup_overview_shot(&mut self) {
        // Frame Site of Grace clearly ahead/right of the knight as an iconic golden beacon!
        self.player_pos = Vec3::new(-1.85, self.terrain.height_at(-1.85, 24.4), 24.4);
        self.player_yaw = yaw_facing(self.player_pos, Vec3::new(0.0, 0.0, -24.0));
        self.player_pose_kind = CombatAnimPoseKind::Idle;
        self.player_pose_t = 0.22;
        self.reset_anim_state();
        let p_pose = self.eval_player_pose();
        let p_root = character_root(Vec3::ZERO, self.player_yaw, 1.0, &p_pose);
        let p_wind = Vec3::new(1.0, -0.4, 1.6);
        self.player_cape.reset(&p_pose, p_root, self.player_yaw);
        for _ in 0..32 {
            self.player_cape.step(
                &p_pose,
                p_root,
                self.player_yaw,
                p_wind,
                Vec3::ZERO,
                FIXED_STEP_DT,
            );
        }
        self.hide_boss_bar_override = true;
        self.boss.engaged = false;
        self.set_fog_gate_sealed(false); // Keep the unobstructed vista and physics doorway in sync.
        self.prompt_text = Some("[E] Rest at Site of Grace".into());
        self.show_controls_hint = true;

        // Rich atmospheric twilight lighting — warm low key sun, deep moody shadows, controlled bloom!
        let mut atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
        atm.sun_direction = Vec3::new(-0.48, 0.44, -0.76).normalize();
        atm.sun_color = Vec3::new(1.0, 0.70, 0.40);
        atm.sun_intensity = 2.85;
        atm.fog_density = 0.0038;
        atm.fog_color = Vec3::new(0.20, 0.18, 0.28);
        atm.ambient_intensity = 0.44;
        self.current_atm = atm;
        self.active_grading = ColorGradingPreset::ErdtreeGold;
        self.bloom_intensity = 0.22;

        // High cinematic vista framing Knight left, glowing Site of Grace center-right, arches & twisted Golden World Tree!
        self.camera_pos = Vec3::new(-3.0, self.player_pos.y + 3.45, 32.0);
        self.camera_target = Vec3::new(0.4, 5.2, -32.0);
        self.player_world_pos = self.player_pos.as_dvec3();
        self.player_vy = 0.0;
        self.player_grounded = true;
        self.rebuild_local_physics_heightfield(self.player_world_pos.x, self.player_world_pos.z);
        if let Some(ch) = self.player_character {
            let _ = self
                .physics
                .set_character_position(ch, self.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
        }
        self.camera_world_pos = self.camera_pos.as_dvec3();
        self.camera_world_target = self.camera_target.as_dvec3();
        self.render_origin = DVec3::ZERO;
        self.open_world_vista_mode = false;
        self.hide_player_mesh = false;
        self.fov_y_rad = 56.0_f32.to_radians();
        self.sim_time = 3.2;

        // Subtle rising golden grace motes around Site of Grace.
        for i in 0..48 {
            let f = i as f32 / 48.0;
            let a = f * 23.0;
            let r = 0.10 + (i % 7) as f32 * 0.13;
            let gy = self.terrain.height_at(GRACE_POS.x, GRACE_POS.z);
            self.particles.push(SimParticle {
                pos: Vec3::new(
                    GRACE_POS.x + a.cos() * r,
                    gy + 0.55 + f * 3.8,
                    GRACE_POS.z + a.sin() * r,
                ),
                vel: Vec3::new(0.0, 0.8, 0.0),
                size: 0.04 + (i % 4) as f32 * 0.02,
                color: [2.8, 1.85, 0.48, 0.82],
                additive: true,
                softness: 2.1,
                rotation: a,
                spin: 0.5,
                age: 0.0,
                life: 4.0,
                gravity: 0.0,
            });
        }
        self.spawn_brazier_fire_particles(&[
            (-3.6, 23.0),
            (3.6, 23.0),
            (causeway_center_x(13.5) - 3.6, 13.5),
            (causeway_center_x(13.5) + 3.6, 13.5),
            (causeway_center_x(4.5) - 3.8, 4.5),
            (causeway_center_x(4.5) + 3.8, 4.5),
        ]);
        self.sync_physics_bodies();
    }

    /// Configures the Pale Gate Cathedral Phase 1 boss battle screenshot (`boss`).
    pub fn setup_boss_shot(&mut self) {
        self.fog_gate_active = true;
        self.fog_gate_traversed = true;
        self.boss.engaged = true;
        self.boss.phase = 1;
        self.boss.blade_ignited = false;
        self.boss.blade_glow = 0.55;
        self.boss.position = Vec3::new(0.8, 0.0, -25.0);
        self.player_pos = Vec3::new(-2.8, 0.0, -16.8);
        self.player_yaw = yaw_facing(self.player_pos, self.boss.position);
        self.boss.yaw = yaw_facing(self.boss.position, self.player_pos);

        self.player_fighter.hp = 510.0;
        self.player_hp_delayed = 595.0;
        self.player_fighter.stamina = 98.0;
        self.player_fp = 104.0;
        self.boss.fighter.hp = 1_820.0;
        self.boss.hp_delayed = 2_140.0;
        self.boss.fighter.stance = 76.0;
        self.boss.pose_kind = CombatAnimPoseKind::DelayedWindup;
        self.boss.pose_t = 0.42; // Dramatic overhead hold silhouette!
        self.boss.ai_intent = "delayed_cleave".into();
        self.player_pose_kind = CombatAnimPoseKind::ShieldRaise;
        self.player_pose_t = 0.65;
        self.reset_anim_state();
        self.hide_boss_bar_override = false;
        self.show_controls_hint = false;

        self.camera_rig.locked_target_id = Some(BOSS_LOCK_ID);
        // Clean 3/4 framing showing Knight left-foreground, towering Ashen Warden center-right, FULL World Tree above arch!
        self.camera_pos = Vec3::new(-5.2, 2.55, -10.8);
        self.camera_target = Vec3::new(1.2, 3.3, -25.8);
        self.player_world_pos = self.player_pos.as_dvec3();
        self.player_vy = 0.0;
        self.player_grounded = true;
        self.rebuild_local_physics_heightfield(self.player_world_pos.x, self.player_world_pos.z);
        if let Some(ch) = self.player_character {
            let _ = self
                .physics
                .set_character_position(ch, self.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
        }
        self.camera_world_pos = self.camera_pos.as_dvec3();
        self.camera_world_target = self.camera_target.as_dvec3();
        self.render_origin = DVec3::ZERO;
        self.open_world_vista_mode = false;
        self.hide_player_mesh = false;
        self.fov_y_rad = 58.0_f32.to_radians();

        let mut atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
        atm.sun_direction = Vec3::new(0.62, 0.34, -0.71).normalize();
        atm.sun_color = Vec3::new(1.0, 0.68, 0.38);
        atm.sun_intensity = 2.6;
        atm.ambient_intensity = 0.34;
        atm.fog_density = 0.0046;
        atm.fog_color = Vec3::new(0.18, 0.16, 0.25);
        self.current_atm = atm;
        self.active_grading = ColorGradingPreset::ErdtreeGold;
        self.bloom_intensity = 0.22;
        self.sim_time = 6.8;

        let p_pose = self.eval_player_pose();
        let b_pose = self.eval_boss_pose();
        let p_root = character_root(Vec3::ZERO, self.player_yaw, 1.0, &p_pose);
        let b_root = character_root(Vec3::ZERO, self.boss.yaw, BOSS_SCALE, &b_pose);
        let p_wind = Vec3::new(0.6, -0.5, 1.4);
        let b_wind = Vec3::new(0.6, -0.5, -1.5);
        self.player_cape.reset(&p_pose, p_root, self.player_yaw);
        self.boss.cape.reset(&b_pose, b_root, self.boss.yaw);
        for _ in 0..32 {
            self.boss.cape.step(
                &b_pose,
                b_root,
                self.boss.yaw,
                b_wind,
                Vec3::ZERO,
                FIXED_STEP_DT,
            );
            self.player_cape.step(
                &p_pose,
                p_root,
                self.player_yaw,
                p_wind,
                Vec3::ZERO,
                FIXED_STEP_DT,
            );
        }

        // Crisp golden telegraph sparks & faint sweeping trail around the boss overhead greatsword.
        self.boss.weapon_trail =
            WeaponRibbonTrail::new([5.4, 4.1, 1.9, 0.68], [2.4, 0.56, 0.12, 0.0], 0.34);
        let b_pose = self.eval_boss_pose();
        let b_root_mat = Mat4::from_scale_rotation_translation(
            Vec3::splat(BOSS_SCALE),
            Quat::from_rotation_y(self.boss.yaw),
            self.boss.position + b_pose.root_offset * BOSS_SCALE,
        );
        let weapon_mat = b_root_mat * b_pose.weapon_socket;
        let blade_base_live = weapon_mat.transform_point3(Vec3::new(0.0, 0.24, 0.0));
        let blade_tip_live = weapon_mat.transform_point3(Vec3::new(0.0, 2.00, 0.0));
        let right_dir = Quat::from_rotation_y(self.boss.yaw) * Vec3::X;
        let fwd_dir = Quat::from_rotation_y(self.boss.yaw) * Vec3::NEG_Z;
        for i in 0..WEAPON_TRAIL_CAPACITY {
            let f = i as f32 / (WEAPON_TRAIL_CAPACITY - 1) as f32;
            let sweep = 1.0 - f;
            let ang = sweep * 1.45;
            let radial = right_dir * (ang.sin() * 2.8) - fwd_dir * ((1.0 - ang.cos()) * 1.8)
                + Vec3::new(0.0, -sweep * 1.65 + (sweep * PI).sin() * 0.45, 0.0);
            self.boss.weapon_trail.samples.push(WeaponTrailSample {
                base_world: blade_base_live + radial * 0.42,
                tip_world: blade_tip_live + radial * 1.15,
                age: sweep * 0.26,
            });
        }
        for i in 0..32 {
            let f = i as f32 / 32.0;
            let a = f * 19.0;
            let r = 0.30 + (i % 6) as f32 * 0.22;
            self.particles.push(SimParticle {
                pos: self.boss.position + Vec3::new(a.cos() * r, 4.4 + f * 2.8, a.sin() * r),
                vel: Vec3::ZERO,
                size: 0.06 + (i % 4) as f32 * 0.03,
                color: [3.8, 2.1, 0.48, 0.85],
                additive: true,
                softness: 2.0,
                rotation: a,
                spin: 0.8,
                age: 0.0,
                life: 2.0,
                gravity: 0.0,
            });
        }
        self.spawn_brazier_fire_particles(&[
            (-13.5, ARENA_CENTER.z + 11.5),
            (13.5, ARENA_CENTER.z + 11.5),
            (-13.5, ARENA_CENTER.z - 11.5),
            (13.5, ARENA_CENTER.z - 11.5),
        ]);
        self.sync_physics_bodies();
    }

    /// Configures the dramatic Phase 2 Kindled battle screenshot (`phase2`).
    pub fn setup_phase2_shot(&mut self) {
        self.setup_boss_shot();
        self.boss.phase = 2;
        self.boss.blade_ignited = true;
        self.boss.blade_glow = 0.92;
        self.boss.position = Vec3::new(0.6, 0.0, -25.2);
        self.boss.fighter.hp = 1_040.0;
        self.boss.hp_delayed = 1_420.0;
        self.boss.fighter.stance = 42.0;
        self.boss.pose_kind = CombatAnimPoseKind::Phase2Roar;
        self.boss.pose_t = 0.72;
        self.boss.ai_intent = "kindled_eruption".into();
        self.player_pos = Vec3::new(-3.2, 0.0, -15.8);
        self.player_yaw = yaw_facing(self.player_pos, self.boss.position);
        self.boss.yaw = yaw_facing(self.boss.position, self.player_pos);
        self.player_pose_kind = CombatAnimPoseKind::ShieldRaise;
        self.player_pose_t = 0.80;
        self.reset_anim_state();
        // Re-anchor both capes cleanly in local space after repositioning for Phase 2 shot.
        let p_pose = self.eval_player_pose();
        let b_pose = self.eval_boss_pose();
        let p_root = character_root(Vec3::ZERO, self.player_yaw, 1.0, &p_pose);
        let b_root = character_root(Vec3::ZERO, self.boss.yaw, BOSS_SCALE, &b_pose);
        let p_wind = Vec3::new(0.8, -0.45, 1.4);
        let b_wind = Vec3::new(0.9, -0.45, -1.7);
        self.player_cape.reset(&p_pose, p_root, self.player_yaw);
        self.boss.cape.reset(&b_pose, b_root, self.boss.yaw);
        for _ in 0..32 {
            self.boss.cape.step(
                &b_pose,
                b_root,
                self.boss.yaw,
                b_wind,
                Vec3::ZERO,
                FIXED_STEP_DT,
            );
            self.player_cape.step(
                &p_pose,
                p_root,
                self.player_yaw,
                p_wind,
                Vec3::ZERO,
                FIXED_STEP_DT,
            );
        }
        self.player_fighter.hp = 392.0;
        self.player_hp_delayed = 510.0;
        self.player_fighter.stamina = 68.0;
        self.flasks = 2;

        // Moody golden-crimson storm sky with dark ash floor contrast (no yellow blowout!).
        let blood = AtmosphereParams::from_mood(EnvironmentMood::Bloodmoon);
        let erd = AtmosphereParams::from_mood(EnvironmentMood::Erdtree);
        let mut atm = interpolate_mood(&blood, &erd, 0.36);
        atm.sun_intensity = 2.15;
        atm.ambient_intensity = 0.35;
        atm.fog_density = 0.0052;
        self.current_atm = atm;
        self.active_grading = ColorGradingPreset::BloodEclipse;
        self.phase2_sky_blend = 1.0;
        self.bloom_intensity = 0.24;

        self.camera_pos = Vec3::new(4.8, 2.6, -10.2);
        self.camera_target = Vec3::new(0.4, 3.6, -26.0);
        self.player_world_pos = self.player_pos.as_dvec3();
        self.player_vy = 0.0;
        self.player_grounded = true;
        self.rebuild_local_physics_heightfield(self.player_world_pos.x, self.player_world_pos.z);
        if let Some(ch) = self.player_character {
            let _ = self
                .physics
                .set_character_position(ch, self.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
        }
        self.camera_world_pos = self.camera_pos.as_dvec3();
        self.camera_world_target = self.camera_target.as_dvec3();
        self.render_origin = DVec3::ZERO;
        self.fov_y_rad = 60.0_f32.to_radians();

        self.banner = Some(ActiveBanner {
            text: "ASHEN WARDEN, KINDLED".into(),
            color_rgba: [1.0, 0.82, 0.42, 1.0],
            age: 0.9,
            duration: 3.4,
        });
        self.forced_banner_alpha = Some(0.94);

        // Restrained glowing amber shockwave ring (dramatic without washing out floor stone!).
        self.shockwaves.push(ShockwaveVfx {
            center: self.boss.position,
            radius: 6.2,
            max_radius: 12.0,
            age: 0.35,
            duration: 0.85,
            emissive: [2.1, 0.88, 0.16],
        });
        // Dramatic curved golden-amber weapon slash ribbon sweeping wide across the open arena!
        let b_pose = self.eval_boss_pose();
        let b_root_mat = Mat4::from_scale_rotation_translation(
            Vec3::splat(BOSS_SCALE),
            Quat::from_rotation_y(self.boss.yaw),
            self.boss.position + b_pose.root_offset * BOSS_SCALE,
        );
        let weapon_mat = b_root_mat * b_pose.weapon_socket;
        self.boss.weapon_trail =
            WeaponRibbonTrail::new([7.2, 5.4, 2.4, 0.98], [3.2, 0.45, 0.12, 0.0], 0.38);
        let boss_rot = Quat::from_rotation_y(self.boss.yaw);
        let center_arc = self.boss.position + Vec3::new(0.0, 2.15, 0.0);
        let blade_tip_live = weapon_mat.transform_point3(Vec3::new(0.0, 2.02, 0.0));
        let blade_base_live = weapon_mat.transform_point3(Vec3::new(0.0, 0.24, 0.0));
        for i in 0..WEAPON_TRAIL_CAPACITY {
            let f = i as f32 / (WEAPON_TRAIL_CAPACITY - 1) as f32;
            let ang = -2.45 + f * 3.10;
            let dir_local = Vec3::new(
                ang.sin() * 1.25,
                -0.25 + f * 0.72 + (ang * 0.85).cos() * 0.28,
                -ang.cos() * 0.85,
            );
            let dir_w = (boss_rot * dir_local).normalize_or(Vec3::X);
            let blend_to_tip = f.powf(3.0);
            let sample_base = (center_arc + dir_w * 2.05).lerp(blade_base_live, blend_to_tip);
            let sample_tip = (center_arc + dir_w * 5.65).lerp(blade_tip_live, blend_to_tip);
            self.boss.weapon_trail.samples.push(WeaponTrailSample {
                base_world: sample_base,
                tip_world: sample_tip,
                age: (1.0 - f) * 0.26,
            });
        }
        for i in 0..26 {
            let t = i as f32 / 25.0;
            let local = Vec3::new(
                ((i * 11) % 7) as f32 * 0.015 - 0.045,
                0.28 + t * 1.65,
                ((i * 13) % 7) as f32 * 0.015 - 0.045,
            );
            let wp = weapon_mat.transform_point3(local);
            let hot = i % 2 == 0;
            self.particles.push(SimParticle {
                pos: wp,
                vel: Vec3::new(0.0, 0.9, 0.0),
                size: 0.11 + (1.0 - t) * 0.09,
                color: if hot {
                    [3.8, 1.95, 0.35, 0.88]
                } else {
                    [2.6, 0.85, 0.14, 0.72]
                },
                additive: true,
                softness: 1.8,
                rotation: t * 9.0,
                spin: 1.4,
                age: 0.0,
                life: 1.2,
                gravity: 0.0,
            });
        }
        for i in 0..96 {
            let f = i as f32 / 96.0;
            let a = f * 41.0;
            let r = 0.8 + (i % 13) as f32 * 0.92;
            let h = 0.35 + ((i * 17) % 19) as f32 * 0.42;
            let hot = i % 3 == 0;
            self.particles.push(SimParticle {
                pos: self.boss.position + Vec3::new(a.cos() * r, h, a.sin() * r),
                vel: Vec3::ZERO,
                size: 0.07 + (i % 5) as f32 * 0.045,
                color: if hot {
                    [3.4, 1.65, 0.32, 0.84]
                } else {
                    [2.4, 0.78, 0.16, 0.68]
                },
                additive: true,
                softness: 1.9,
                rotation: a,
                spin: 1.2,
                age: 0.0,
                life: 3.0,
                gravity: 0.0,
            });
        }
        self.sync_physics_bodies();
    }

    /// Registers editable world props into `SceneEditorState` with real `pp_ecs::EntityId`s.
    pub fn populate_editor_props(
        &mut self,
        templates: &[EditablePropTemplate],
    ) -> EngineResult<()> {
        self.editor = SceneEditorState::new();
        for tpl in templates {
            let _ = self.editor.register_prop(tpl)?;
        }
        self.editor.json_status = format!("Blueprint ready ({} entities)", self.editor.props.len());
        self.editor.sync_to_studio(&mut self.studio);
        Ok(())
    }

    /// Equips one of the 3 swappable weapons (`[1]` / `[2]` / `[3]`), updating
    /// `EquipLoadTier`, ribbon trail palette, and status banner.
    pub fn swap_weapon(&mut self, next: WeaponKind) {
        if self.equipped_weapon == next {
            return;
        }
        self.equipped_weapon = next;
        self.player_fighter.equip_load = next.equip_load_tier();
        let (core, tail) = next.ribbon_colors();
        self.player_trail = WeaponRibbonTrail::new(core, tail, 0.28);
        self.audio
            .trigger_sfx(ProceduralSfxKind::ShieldBlock, 0.42, 0.0);
        self.banner = Some(ActiveBanner {
            text: next.display_name().to_uppercase(),
            color_rgba: [0.95, 0.84, 0.50, 1.0],
            age: 0.0,
            duration: 1.35,
        });
    }

    /// Picks the nearest editable scene prop under normalized viewport UV `[0..1, 0..1]`.
    pub fn pick_editor_entity(&mut self, screen_uv: [f32; 2], aspect: f32) -> bool {
        let cam = pp_render::RenderCamera {
            position: self.camera_pos,
            target: self.camera_target,
            up: Vec3::Y,
            fov_y_rad: self.fov_y_rad,
            near: 0.2,
            far: 450.0,
        };
        let vp = cam.proj_matrix(aspect) * cam.view_matrix();
        let inv_vp = vp.inverse();
        let hit = self.editor.pick_at_screen_uv(screen_uv, inv_vp).is_some();
        self.editor.sync_to_studio(&mut self.studio);
        hit
    }

    /// Enables or removes the real physics collider blocking the Fog Gate doorway.
    pub fn set_fog_gate_sealed(&mut self, sealed: bool) {
        self.fog_gate_active = sealed;
        if sealed {
            if self.fog_gate_collider.is_none() {
                let fg_y = self.terrain.height_at(FOG_GATE_POS.x, FOG_GATE_POS.z);
                self.fog_gate_collider = self
                    .physics
                    .add_static_box(
                        Vec3::new(FOG_GATE_POS.x, fg_y + 5.5, FOG_GATE_POS.z),
                        Vec3::new(4.7, 5.5, 0.35),
                        0.0,
                    )
                    .ok();
            }
        } else if let Some(handle) = self.fog_gate_collider.take() {
            let _ = self.physics.destroy_body(handle);
        }
    }

    /// Configures the `F1` 3D Scene Editor showcase screenshot (`--shot editor`).
    pub fn setup_editor_shot(&mut self) {
        self.setup_boss_shot();
        self.show_controls_hint = false;
        self.hide_boss_bar_override = true;
        self.show_debug_wireframes = true;
        self.studio.show_debug_wireframes = true;
        self.studio.visible = true;
        self.studio.picking_enabled = true;
        self.camera_rig.clear_lock_on();
        self.prompt_text = None;

        // Seed realistic profiler samples so Studio telemetry looks alive.
        self.studio.frame_ms = 5.68;
        for i in 0..48_u64 {
            let wave = (i as f32 * 0.45).sin() * 0.45;
            self.profiler.push(FrameStats {
                frame_index: i + 1,
                sim_dt_ms: 0.82 + wave * 0.12,
                render_dt_ms: 4.86 + wave,
                draw_calls: 122,
                triangles: 94_000,
                entity_count: self.editor.props.len() as u32 + 5,
            });
        }

        // Frame clearly so the highlighted tall pillar sits open in the viewport left of the docked panel!
        self.camera_pos = Vec3::new(-9.6, 5.2, -3.5);
        self.camera_target = Vec3::new(4.5, 3.6, -24.0);
        self.player_world_pos = self.player_pos.as_dvec3();
        self.player_vy = 0.0;
        self.player_grounded = true;
        self.rebuild_local_physics_heightfield(self.player_world_pos.x, self.player_world_pos.z);
        if let Some(ch) = self.player_character {
            let _ = self
                .physics
                .set_character_position(ch, self.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
        }
        self.camera_world_pos = self.camera_pos.as_dvec3();
        self.camera_world_target = self.camera_target.as_dvec3();
        self.render_origin = DVec3::ZERO;
        self.open_world_vista_mode = false;
        self.hide_player_mesh = false;
        self.fov_y_rad = 58.0_f32.to_radians();

        // Populate realistic active NavMesh enemy path preview line for amber F5 wireframe!
        let player_preview = self.player_pos;
        for s in &mut self.sentinels {
            if s.alive {
                s.active_path = self.nav.find_path(s.position, player_preview);
                if s.active_path.len() < 2 {
                    s.active_path = vec![s.position, s.patrol_b];
                }
            }
        }

        // Select tall CathedralPillar_05 (+10.8, -42.7) standing clearly visible in the open viewport!
        let pick_idx = self
            .editor
            .props
            .iter()
            .position(|p| p.label == "CathedralPillar_05")
            .or_else(|| {
                self.editor
                    .props
                    .iter()
                    .position(|p| p.label.starts_with("CathedralPillar_"))
            })
            .or_else(|| (!self.editor.props.is_empty()).then_some(0));
        if let Some(idx) = pick_idx {
            self.editor.selected_index = Some(idx);
            let before = self.editor.props[idx].to_world_transform();
            let mut after = before;
            after.scale = Vec3::splat(1.0);
            self.editor
                .undo_stack
                .push(pp_editor::TransformCommand::new(
                    self.editor.props[idx].entity_id,
                    before,
                    after,
                ));
        }
        self.editor.json_status = format!("Blueprint ready ({} entities)", self.editor.props.len());
        self.editor.sync_to_studio(&mut self.studio);
    }

    /// Evaluates the player humanoid pose for rendering.
    pub fn eval_player_pose(&self) -> HumanoidPose {
        self.player_cached_pose.unwrap_or_else(|| {
            evaluate_humanoid_pose(
                self.player_pose_kind,
                self.player_pose_t,
                self.player_speed,
                0.0,
                [0.0, 0.0],
            )
        })
    }

    /// Evaluates the boss humanoid pose for rendering.
    pub fn eval_boss_pose(&self) -> HumanoidPose {
        self.boss.cached_pose.unwrap_or_else(|| {
            evaluate_humanoid_pose(
                self.boss.pose_kind,
                self.boss.pose_t,
                self.boss.speed,
                0.0,
                [0.0, 0.0],
            )
        })
    }

    /// Clears cached poses and resets inertializers and foot lockers (for teleports/presets).
    fn reset_anim_state(&mut self) {
        self.player_prev_pose_kind = self.player_pose_kind;
        self.player_inertializer.reset();
        self.player_foot_locker.reset();
        self.player_cached_pose = None;
        self.boss.prev_pose_kind = self.boss.pose_kind;
        self.boss.inertializer.reset();
        self.boss.foot_locker.reset();
        self.boss.cached_pose = None;
    }

    /// Advances `PoseInertializer` and `FootLocker` for the player and boss.
    fn update_character_poses(&mut self, dt: f32) {
        // Player pose transition inertialization + terrain foot locking.
        if self.player_pose_kind != self.player_prev_pose_kind {
            self.player_inertializer.begin_transition();
            self.player_prev_pose_kind = self.player_pose_kind;
        }
        let raw_player = evaluate_humanoid_pose(
            self.player_pose_kind,
            self.player_pose_t,
            self.player_speed,
            0.0,
            [0.0, 0.0],
        );
        let mut player_pose = self.player_inertializer.update(&raw_player, dt);
        if self.travel_mode != TravelMode::Foot
            || self.auto_tour_active
            || matches!(
                self.player_pose_kind,
                CombatAnimPoseKind::DodgeRoll | CombatAnimPoseKind::Dead
            )
        {
            self.player_foot_locker.reset();
        } else {
            let p_root = Mat4::from_rotation_translation(
                Quat::from_rotation_y(self.player_yaw),
                self.player_world_pos.as_vec3(),
            );
            let local_terrain = &self.terrain;
            let clipmap = &self.clipmap;
            let base_y = self.player_world_pos.y as f32;
            self.player_foot_locker
                .apply(&mut player_pose, p_root, dt, |x, z| {
                    let local_fn = |lx: f32, lz: f32| local_terrain.height_at(lx, lz);
                    let wx = f64::from(x);
                    let wz = f64::from(z);
                    let gy = clipmap
                        .rendered_ground_y(wx, wz)
                        .unwrap_or_else(|| sample_unloaded_ground_y(wx, wz, Some(&local_fn)))
                        as f32;
                    Some(gy.clamp(base_y - 0.22, base_y + 0.22))
                });
        }
        self.player_cached_pose = Some(player_pose);

        // Boss pose transition inertialization + terrain foot locking.
        if self.boss.pose_kind != self.boss.prev_pose_kind {
            self.boss.inertializer.begin_transition();
            self.boss.prev_pose_kind = self.boss.pose_kind;
        }
        let raw_boss = evaluate_humanoid_pose(
            self.boss.pose_kind,
            self.boss.pose_t,
            self.boss.speed / BOSS_SCALE,
            0.0,
            [0.0, 0.0],
        );
        let mut boss_pose = self.boss.inertializer.update(&raw_boss, dt);
        if self.boss.defeated || self.boss.pose_kind == CombatAnimPoseKind::Dead {
            self.boss.foot_locker.reset();
        } else {
            let b_root = Mat4::from_scale_rotation_translation(
                Vec3::splat(BOSS_SCALE),
                Quat::from_rotation_y(self.boss.yaw),
                self.boss.position,
            );
            let terrain = &self.terrain;
            self.boss
                .foot_locker
                .apply(&mut boss_pose, b_root, dt, |x, z| {
                    Some(terrain.height_at(x, z))
                });
        }
        self.boss.cached_pose = Some(boss_pose);
    }

    /// Applies Studio Panel actions emitted by `EguiOverlayRenderer`.
    pub fn apply_studio_actions(&mut self, actions: &StudioPanelActions) {
        if actions.hot_reload_script {
            self.hot_reload_boss_script();
        }
        if actions.save_slot {
            self.save_game();
        }
        if actions.load_slot {
            self.load_game();
        }
        if actions.reset_encounter {
            self.reset_encounter();
        }
        if actions.toggle_boss_phase2 {
            if self.boss.phase < 2 && !self.boss.defeated {
                self.boss.fighter.hp = (self.boss.fighter.max_hp * 0.48).min(self.boss.fighter.hp);
                self.trigger_boss_phase2();
            } else {
                self.boss.phase = 1;
                self.boss.blade_ignited = false;
                self.boss.blade_glow = 0.0;
                self.phase2_sky_blend = 0.0;
                self.audio.set_tension(0.45);
            }
        }
        if let Some(idx) = actions.mood_changed {
            self.set_mood(idx);
        }
        if actions.undo_transform {
            self.editor.undo();
            self.editor.sync_to_studio(&mut self.studio);
        }
        if actions.redo_transform {
            self.editor.redo();
            self.editor.sync_to_studio(&mut self.studio);
        }
        if actions.commit_selected_transform {
            self.editor.commit_selected_transform(
                self.studio.selected_position,
                self.studio.selected_yaw_deg,
                self.studio.selected_scale,
            );
            self.editor.sync_to_studio(&mut self.studio);
        }
        if actions.export_scene_json {
            self.editor.export_blueprint_json();
            self.editor.sync_to_studio(&mut self.studio);
        }
        if actions.import_scene_json {
            self.editor.import_blueprint_json();
            self.editor.sync_to_studio(&mut self.studio);
        }
        if let Some(marker_id) = actions.fast_travel_marker_id.as_deref() {
            let _ = self.teleport_to_grace(marker_id);
        }
        if let Some(mode_idx) = actions.set_travel_mode {
            self.travel_mode = TravelMode::from_index(mode_idx);
            self.auto_tour_active = false;
            self.open_world_vista_mode = self.travel_mode != TravelMode::Foot;
            self.hide_player_mesh = false;
        }
        if actions.toggle_auto_tour {
            self.auto_tour_active = !self.auto_tour_active;
            if self.auto_tour_active {
                self.travel_mode = TravelMode::AerialTour;
                self.open_world_vista_mode = true;
                self.world_atlas_open = false;
                self.hide_player_mesh = true;
            } else {
                self.hide_player_mesh = false;
            }
        }
        if actions.close_world_atlas {
            self.world_atlas_open = false;
        }
        self.show_debug_wireframes = self.studio.show_debug_wireframes;
        self.bloom_intensity = self.studio.bloom_intensity;
        self.exposure = self.studio.exposure;
        self.audio.set_master_volume(self.studio.master_volume);
        self.audio.set_muted(self.studio.audio_muted);
    }

    /// Main frame update: runs fixed 60 Hz simulation accumulator and updates camera/VFX.
    pub fn update_frame(&mut self, raw_dt: f32, input: &LiveFrameInput, frame_ms: f32) {
        let dt = if raw_dt.is_finite() {
            raw_dt.clamp(0.0, 0.1)
        } else {
            FIXED_STEP_DT
        };
        self.frame_index = self.frame_index.saturating_add(1);
        self.studio.frame_ms = frame_ms;
        self.profiler.push(FrameStats {
            frame_index: self.frame_index,
            sim_dt_ms: (dt * 1000.0 * 0.35).max(0.1),
            render_dt_ms: (frame_ms - dt * 1000.0 * 0.35).max(0.1),
            draw_calls: 64,
            triangles: 82_000,
            entity_count: 4 + self.sentinels.len() as u32,
        });

        // One-shot hotkeys.
        if input.hot_reload_pressed {
            self.hot_reload_boss_script();
        }
        if input.cycle_mood_pressed {
            let next = (self.target_mood_idx + 1) % MOOD_LIST.len();
            self.set_mood(next);
            self.studio.mood_index = next;
        }
        if input.toggle_debug_pressed {
            self.show_debug_wireframes = !self.show_debug_wireframes;
            self.studio.show_debug_wireframes = self.show_debug_wireframes;
        }
        if input.save_pressed {
            self.save_game();
        }
        if input.load_pressed {
            self.load_game();
        }
        if let Some(weapon) = input.swap_weapon_slot {
            self.swap_weapon(weapon);
        }
        if input.undo_pressed {
            self.editor.undo();
            self.editor.sync_to_studio(&mut self.studio);
        }
        if input.redo_pressed {
            self.editor.redo();
            self.editor.sync_to_studio(&mut self.studio);
        }
        if input.toggle_atlas_pressed {
            self.world_atlas_open = !self.world_atlas_open;
        }
        if input.cycle_travel_mode_pressed {
            self.travel_mode = self.travel_mode.next();
            self.auto_tour_active = false;
            self.hide_player_mesh = false;
            self.open_world_vista_mode = self.travel_mode != TravelMode::Foot;
            if self.travel_mode == TravelMode::AerialTour {
                let g =
                    self.sample_world_height_f64(self.player_world_pos.x, self.player_world_pos.z);
                if self.player_world_pos.y < g + 24.0 {
                    self.player_world_pos.y = g + 48.0;
                }
            } else {
                let g =
                    self.sample_world_height_f64(self.player_world_pos.x, self.player_world_pos.z);
                self.player_world_pos.y = g.max(RIVER_WATER_LEVEL_M + 1.0);
                self.player_pos = self.player_world_pos.as_vec3();
            }
            self.banner = Some(ActiveBanner {
                text: self.travel_mode.label().to_uppercase(),
                color_rgba: [1.0, 0.86, 0.46, 1.0],
                age: 0.0,
                duration: 1.25,
            });
        }
        if input.toggle_auto_tour_pressed {
            self.auto_tour_active = !self.auto_tour_active;
            if self.auto_tour_active {
                self.travel_mode = TravelMode::AerialTour;
                self.open_world_vista_mode = true;
                self.hide_player_mesh = true;
                self.banner = Some(ActiveBanner {
                    text: "AUTO-TOUR: THE ASHEN REACH".into(),
                    color_rgba: [1.0, 0.86, 0.46, 1.0],
                    age: 0.0,
                    duration: 2.0,
                });
            } else {
                self.hide_player_mesh = false;
            }
        }
        if input.cycle_grace_pressed {
            let next_idx = (self.grace_index + 1) % GRACE_WAYPOINTS.len();
            let id = GRACE_WAYPOINTS[next_idx].id;
            let _ = self.teleport_to_grace(id);
        }
        if self.riposte_zoom_timer > 0.0 {
            self.riposte_zoom_timer = (self.riposte_zoom_timer - dt).max(0.0);
            let pulse = (self.riposte_zoom_timer / 0.55).clamp(0.0, 1.0);
            let target_fov = (52.0 - 9.5 * (pulse * PI).sin().max(0.0)).to_radians();
            self.fov_y_rad = target_fov;
        }
        if self.chest_opened && self.chest_lid_open_t < 1.0 {
            self.chest_lid_open_t = (self.chest_lid_open_t + dt * 2.2).min(1.0);
        }

        // Camera orbit when unlocked and cursor grabbed (or mouse moved).
        let lock_candidates = self.build_lock_on_candidates();
        if input.lock_on_pressed {
            if self.camera_rig.locked_target_id.is_some() {
                self.camera_rig.clear_lock_on();
            } else {
                self.camera_rig
                    .acquire_lock_on(self.player_pos.as_dvec3(), &lock_candidates, 28.0);
            }
        }
        if self.camera_rig.locked_target_id.is_none() {
            let sens = 0.0026;
            self.camera_rig
                .orbit(-input.mouse_dx * sens, -input.mouse_dy * sens);
        }

        // Live terrain sculpting when F1 Studio Panel enables sculpt mode.
        if self.studio.sculpt_enabled && input.lmb_held {
            let fwd = self.camera_forward_xz();
            let brush_pt = self.player_pos + fwd * 4.2;
            let mode = match self.studio.sculpt_mode_index {
                1 => TerrainBrushMode::Lower,
                2 => TerrainBrushMode::Smooth,
                3 => TerrainBrushMode::Flatten,
                _ => TerrainBrushMode::Raise,
            };
            let modified = self.terrain.apply_brush(
                brush_pt.x,
                brush_pt.z,
                TerrainBrush {
                    mode,
                    radius: 5.5,
                    strength: 0.42 * dt * 10.0,
                    target_height: self.player_pos.y,
                },
            );
            if modified > 0 {
                self.terrain_dirty = true;
            }
        }

        // Fixed 60 Hz simulation accumulator.
        let prev_player_world_pos = self.player_world_pos;
        self.accumulator += dt;
        let mut steps = 0_u32;
        let mut first_step = true;
        while self.accumulator >= FIXED_STEP_DT && steps < 4 {
            self.fixed_tick(input, first_step);
            self.accumulator -= FIXED_STEP_DT;
            steps += 1;
            first_step = false;
        }
        // Discard excessive backlog after slow frames so simulation catches up smoothly.
        self.accumulator = self.accumulator.min(FIXED_STEP_DT * 2.0);

        // Smooth camera spring-arm update with subtle hit-shake (or open-world `f64` tour camera).
        let is_open_world_roam = self.auto_tour_active
            || self.travel_mode != TravelMode::Foot
            || self.player_world_pos.x.abs() >= 120.0
            || self.player_world_pos.z.abs() >= 120.0;

        if self.auto_tour_active {
            // Cancel Auto-Tour cleanly if player presses directional controls.
            if input.move_x.abs() > 0.1 || input.move_z.abs() > 0.1 {
                self.auto_tour_active = false;
                self.hide_player_mesh = false;
            } else {
                self.auto_tour_t = (self.auto_tour_t + f64::from(dt) * 0.0085).rem_euclid(1.0);
                let (eye, target) = sample_auto_tour_spline(self.auto_tour_t);
                self.player_world_pos = eye;
                self.camera_world_pos = eye;
                self.camera_world_target = target;
                let dir = target - eye;
                self.player_yaw = yaw_facing(Vec3::ZERO, dir.as_vec3());
                if let Some(origin) = snap_render_origin(eye) {
                    self.render_origin = origin;
                }
                self.camera_pos = self.to_render_space(eye);
                self.camera_target = self.to_render_space(target);
            }
        } else if is_open_world_roam {
            let fwd_input = f64::from(input.move_z);
            let right_input = f64::from(input.move_x);
            let (sin_y, cos_y) = f64::from(self.camera_rig.yaw).sin_cos();
            let fwd_xz = DVec3::new(sin_y, 0.0, cos_y);
            let right_xz = DVec3::new(-cos_y, 0.0, sin_y);
            let wish = fwd_xz * fwd_input + right_xz * right_input;
            let spd = if input.sprint {
                self.travel_mode.sprint_speed_mps()
            } else {
                self.travel_mode.base_speed_mps()
            };
            if wish.length_squared() > 1e-6 {
                let dir = wish.normalize();
                let horiz = dir * (spd * f64::from(dt));
                let edge = WORLD_HALF_SPAN_M - 160.0;
                if self.travel_mode == TravelMode::AerialTour {
                    self.player_world_pos += horiz;
                } else if let Some(ch) = self.player_character {
                    self.player_vy = (self.player_vy - 28.0 * dt).max(-45.0);
                    let desc = CharacterMoveDesc {
                        displacement: [horiz.x as f32, self.player_vy * dt, horiz.z as f32],
                        half_height: 0.52,
                        radius: 0.38,
                        max_slope_deg: 56.0,
                        step_height: 0.85,
                        dt,
                    };
                    if let Ok(res) = self.physics.move_character(ch, &desc) {
                        self.player_world_pos =
                            DVec3::new(res.position[0], res.position[1] - 0.9, res.position[2]);
                        self.player_grounded = res.is_grounded();
                        if self.player_grounded {
                            self.player_vy = 0.0;
                        }
                    } else {
                        self.player_world_pos += horiz;
                    }
                } else {
                    self.player_world_pos += horiz;
                }
                self.player_world_pos.x = self.player_world_pos.x.clamp(-edge, edge);
                self.player_world_pos.z = self.player_world_pos.z.clamp(-edge, edge);
                self.player_yaw = yaw_facing(Vec3::ZERO, dir.as_vec3());
                self.player_speed = spd as f32;
                self.player_pose_kind = CombatAnimPoseKind::Sprint;
                self.player_pose_t = (self.player_pose_t + dt * 2.2).rem_euclid(1.0);
            } else {
                self.player_speed = 0.0;
                self.player_pose_kind = CombatAnimPoseKind::Idle;
                if self.travel_mode != TravelMode::AerialTour
                    && let Some(ch) = self.player_character
                {
                    self.player_vy = (self.player_vy - 28.0 * dt).max(-45.0);
                    let desc = CharacterMoveDesc {
                        displacement: [0.0, self.player_vy * dt, 0.0],
                        half_height: 0.52,
                        radius: 0.38,
                        max_slope_deg: 56.0,
                        step_height: 0.85,
                        dt,
                    };
                    if let Ok(res) = self.physics.move_character(ch, &desc) {
                        self.player_world_pos =
                            DVec3::new(res.position[0], res.position[1] - 0.9, res.position[2]);
                        self.player_grounded = res.is_grounded();
                        if self.player_grounded {
                            self.player_vy = 0.0;
                        }
                    }
                }
            }
            let edge = WORLD_HALF_SPAN_M - 160.0;
            self.player_world_pos.x = self.player_world_pos.x.clamp(-edge, edge);
            self.player_world_pos.z = self.player_world_pos.z.clamp(-edge, edge);
            // Stream rolling 33x33 physics heightfield whenever player moves >= 20 m from center.
            if (self.player_world_pos.x - self.active_hf_center_xz[0])
                .hypot(self.player_world_pos.z - self.active_hf_center_xz[1])
                >= 20.0
            {
                self.rebuild_local_physics_heightfield(
                    self.player_world_pos.x,
                    self.player_world_pos.z,
                );
            }
            let ground_y =
                self.sample_rendered_ground_y(self.player_world_pos.x, self.player_world_pos.z);
            if self.travel_mode == TravelMode::AerialTour {
                let vert = (f64::from(u8::from(input.ascend_held))
                    - f64::from(u8::from(input.descend_held)))
                    * spd
                    * 0.55;
                self.player_world_pos.y =
                    (self.player_world_pos.y + vert * f64::from(dt)).clamp(ground_y + 3.0, 1_400.0);
            } else {
                // Ironclad rendered-triangle anti-sink + downhill anti-float snap
                // (preserves elevated Great Rift Viaduct decks).
                let min_floor = ground_y.max(RIVER_WATER_LEVEL_M + 0.6) + 0.02;
                let on_viaduct = Self::is_above_viaduct_deck(
                    self.player_world_pos.x,
                    self.player_world_pos.z,
                    self.player_world_pos.y,
                );
                let snap_down = !on_viaduct
                    && self.player_world_pos.y > min_floor
                    && (self.player_world_pos.y - min_floor <= 1.8 || self.player_grounded);
                if self.player_world_pos.y < min_floor || snap_down {
                    self.player_world_pos.y = min_floor;
                    self.player_vy = 0.0;
                    self.player_grounded = true;
                }
                if let Some(ch) = self.player_character {
                    let _ = self.physics.set_character_position(
                        ch,
                        self.player_world_pos + DVec3::new(0.0, 0.9, 0.0),
                    );
                }
            }
            self.player_pos = self.player_world_pos.as_vec3();
            if let Some(origin) = snap_render_origin(self.player_world_pos) {
                self.render_origin = origin;
            }
            self.sync_camera_world_from_rig();
            self.open_world_vista_mode = true;
        } else {
            let lock_candidates = self.build_lock_on_candidates();
            if let Ok(cam_out) = self.camera_rig.update(
                self.player_pos.as_dvec3(),
                &lock_candidates,
                self.physics.as_backend(),
                dt,
            ) {
                let shake_offset = if self.shake_intensity > 0.001 {
                    let s = (self.sim_time as f32 * 58.0).sin() * self.shake_intensity;
                    let c = (self.sim_time as f32 * 73.0).cos() * self.shake_intensity * 0.65;
                    self.shake_dir * s + Vec3::Y * c
                } else {
                    Vec3::ZERO
                };
                let min_cam_y = self
                    .terrain
                    .height_at(cam_out.eye_position.x as f32, cam_out.eye_position.z as f32)
                    + 0.85;
                let mut eye = cam_out.eye_position.as_vec3() + shake_offset;
                eye.y = eye.y.max(min_cam_y);
                let grace_flame = Vec3::new(
                    GRACE_POS.x,
                    self.terrain.height_at(GRACE_POS.x, GRACE_POS.z) + 1.1,
                    GRACE_POS.z,
                );
                let from_flame = eye - grace_flame;
                let flame_clear_radius = 1.45_f32;
                if from_flame.length() < flame_clear_radius {
                    let horiz = Vec3::new(from_flame.x, 0.0, from_flame.z);
                    let push_dir = if horiz.length_squared() > 1e-4 {
                        horiz.normalize()
                    } else {
                        Vec3::Z
                    };
                    eye.x = grace_flame.x + push_dir.x * flame_clear_radius;
                    eye.z = grace_flame.z + push_dir.z * flame_clear_radius;
                    eye.y = eye.y.max(self.terrain.height_at(eye.x, eye.z) + 0.85);
                }
                self.player_world_pos = self.player_pos.as_dvec3();
                self.render_origin = DVec3::ZERO;
                self.camera_world_pos = eye.as_dvec3();
                self.camera_world_target =
                    (cam_out.look_target.as_vec3() + shake_offset * 0.35).as_dvec3();
                self.camera_pos = eye;
                self.camera_target = cam_out.look_target.as_vec3() + shake_offset * 0.35;
                self.open_world_vista_mode = false;
            }
        }
        self.shake_intensity = (self.shake_intensity - dt * 2.2).max(0.0);

        // Atomic engine clipmap dependency groups (at most three normal rebuilds).
        let cam_xz = [self.camera_world_pos.x, self.camera_world_pos.z];
        let previous_anchor = self.clipmap.rings().first().map(|ring| ring.anchor);
        let force_refresh = self.terrain_dirty || self.clipmap_force_refresh;
        match self.refresh_clipmap(cam_xz, force_refresh) {
            Ok(()) => {
                // Align the rolling collider to the newly committed solid center.
                if force_refresh
                    || previous_anchor != self.clipmap.rings().first().map(|ring| ring.anchor)
                {
                    self.rebuild_local_physics_heightfield(
                        self.player_world_pos.x,
                        self.player_world_pos.z,
                    );
                }
            }
            Err(err) => eprintln!("clipmap refresh failed; retaining committed geometry: {err}"),
        }
        let local_fn = |x: f32, z: f32| self.terrain.height_at(x, z);
        self.prop_streamer
            .update(cam_xz[0], cam_xz[1], Some(&local_fn));

        // Region discovery banner when crossing continental realm boundaries.
        let next_region =
            SeoulScaleWorldField::region_at(self.player_world_pos.x, self.player_world_pos.z);
        if next_region != self.current_region {
            self.current_region = next_region;
            self.discovered_regions[next_region.index()] = true;
            self.banner = Some(ActiveBanner {
                text: next_region.display_name().to_uppercase(),
                color_rgba: [1.0, 0.86, 0.46, 1.0],
                age: 0.0,
                duration: 2.5,
            });
        }

        // Smoothly interpolate sky/fog mood.
        let (target_mood, _, target_grading) =
            MOOD_LIST[self.target_mood_idx.min(MOOD_LIST.len() - 1)];
        let base_atm = AtmosphereParams::from_mood(target_mood);
        let elev = self.studio.sun_elevation_deg.to_radians();
        let azim = self.studio.sun_azimuth_deg.to_radians();
        let mut desired = base_atm;
        desired.sun_direction = Vec3::new(
            azim.sin() * elev.cos(),
            elev.sin().max(0.08),
            -azim.cos() * elev.cos(),
        )
        .normalize();
        desired.fog_density = self.studio.fog_density;
        if self.phase2_sky_blend > 0.01 {
            let storm = AtmosphereParams::from_mood(EnvironmentMood::Bloodmoon);
            let erd = AtmosphereParams::from_mood(EnvironmentMood::Erdtree);
            let kindled = interpolate_mood(&storm, &erd, 0.36);
            desired = interpolate_mood(&desired, &kindled, self.phase2_sky_blend * 0.72);
            desired.sun_intensity = 3.6;
            self.active_grading = ColorGradingPreset::BloodEclipse;
        } else {
            self.active_grading = target_grading;
        }
        let aerial_weight = self.aerial_blend_weight();
        if aerial_weight >= 1.0 {
            desired.fog_start = 420.0;
            desired.fog_end = 18_500.0;
            desired.fog_density = 0.00010;
        } else if aerial_weight > 0.0 {
            desired.fog_start += (420.0 - desired.fog_start) * aerial_weight;
            desired.fog_end += (18_500.0 - desired.fog_end) * aerial_weight;
            desired.fog_density += (0.00010 - desired.fog_density) * aerial_weight;
        }
        self.current_atm =
            interpolate_mood(&self.current_atm, &desired, (dt * 2.2).clamp(0.0, 1.0));

        // Step the player's cloth cape in character-local space AFTER final position/yaw/pose
        // updates so open-world roaming and floating-origin shifts never lag or detach the cloth.
        if !self.player_dead && !self.auto_tour_active && dt > 1e-6 {
            let wind_base = Vec3::new(
                (self.sim_time as f32 * 0.85).sin() * 2.8 + 1.6,
                0.25,
                (self.sim_time as f32 * 1.1).cos() * 1.4,
            );
            let player_vel =
                ((self.player_world_pos - prev_player_world_pos) / f64::from(dt)).as_vec3();
            let p_pose = self.eval_player_pose();
            let p_root = character_root(Vec3::ZERO, self.player_yaw, 1.0, &p_pose);
            self.player_cape
                .step(&p_pose, p_root, self.player_yaw, wind_base, player_vel, dt);
        }
    }

    fn fixed_tick(&mut self, input: &LiveFrameInput, consume_edge: bool) {
        let dt = FIXED_STEP_DT;
        self.sim_time += f64::from(dt);

        // Hit-stop freeze frames for crisp Souls impact weight!
        if self.hitstop_ticks > 0 {
            self.hitstop_ticks -= 1;
            self.update_particles_and_vfx(dt * 0.15);
            return;
        }

        // Advance banner timer.
        if let Some(banner) = &mut self.banner {
            banner.age += dt;
            if banner.age >= banner.duration {
                self.banner = None;
            }
        }

        // Delayed trailing health bars (hold 0.45s then smoothly drain).
        self.update_delayed_bar_player(dt);
        self.update_delayed_bar_boss(dt);

        // Ambient ember emission around Site of Grace & active bloodstain.
        self.emit_ambient_motes();

        // Update death respawn sequence.
        if self.player_dead {
            self.respawn_timer -= dt;
            self.player_pose_kind = CombatAnimPoseKind::Dead;
            self.player_pose_t = (self.player_pose_t + dt * 0.7).min(1.0);
            if self.respawn_timer <= 0.0 {
                self.respawn_at_grace();
            }
            self.update_character_poses(dt);
            self.update_particles_and_vfx(dt);
            return;
        }

        // Handle player controls & state machine (sanctuary combat only while on foot near `(0, 0)`).
        if self.travel_mode == TravelMode::Foot
            && !self.auto_tour_active
            && self.player_world_pos.x.abs() < 120.0
            && self.player_world_pos.z.abs() < 120.0
        {
            self.tick_player(input, consume_edge, dt);
        }

        // Check Fog Gate entry into Pale Gate Cathedral boss arena!
        if self.player_pos.z < FOG_GATE_POS.z - 2.6 && !self.boss.defeated && !self.boss.engaged {
            self.boss.engaged = true;
            self.fog_gate_traversed = true;
            self.fog_gate_active = true;
            self.audio
                .trigger_sfx(ProceduralSfxKind::FogTraverse, 0.75, 0.0);
            self.audio.set_tension(0.58);
            self.banner = Some(ActiveBanner {
                text: "ASHEN WARDEN OF THE PALE GATE".into(),
                color_rgba: [0.94, 0.80, 0.48, 1.0],
                age: 0.0,
                duration: 2.8,
            });
        }

        // Tick Hollow Sentinels (+ Pale Bridge Captain) with NavMesh3D + NavCrowd & Boss AI.
        self.tick_sentinels(dt);
        self.tick_boss(dt);
        self.nav.update(dt);

        // Tick Bloodstain recorder & optional phantom ghost replay.
        let action_label = format!("{:?}", self.player_pose_kind);
        self.bloodstain_recorder.record(
            self.sim_time,
            self.player_pos.as_dvec3(),
            self.player_yaw,
            action_label,
        );
        if let Some(gp) = &mut self.ghost_player {
            if let Some(frame) = gp.advance(f64::from(dt)) {
                self.ghost_pos = Some(frame.position.as_vec3());
                self.ghost_yaw = frame.yaw;
                self.ghost_pose_kind = if frame.action.contains("Roll") {
                    CombatAnimPoseKind::DodgeRoll
                } else if frame.action.contains("Slash") || frame.action.contains("Cleave") {
                    CombatAnimPoseKind::LightSlash
                } else {
                    CombatAnimPoseKind::Walk
                };
            }
            if gp.is_finished() {
                self.ghost_player = None;
                self.ghost_pos = None;
            }
        }

        // Update NPC simulated pleated cloth capes in character-local space.
        let wind_base = Vec3::new(
            (self.sim_time as f32 * 0.85).sin() * 2.8 + 1.6,
            0.25,
            (self.sim_time as f32 * 1.1).cos() * 1.4,
        );

        if !self.boss.defeated {
            let b_pose = self.eval_boss_pose();
            let b_root = character_root(Vec3::ZERO, self.boss.yaw, BOSS_SCALE, &b_pose);
            let b_vel = Quat::from_rotation_y(self.boss.yaw) * Vec3::NEG_Z * self.boss.speed;
            self.boss
                .cape
                .step(&b_pose, b_root, self.boss.yaw, wind_base * 1.5, b_vel, dt);
        }
        for s in &mut self.sentinels {
            if s.alive {
                let s_pose = evaluate_humanoid_pose(s.pose_kind, s.pose_t, s.speed, 0.0, [0.0; 2]);
                let s_root = character_root(Vec3::ZERO, s.yaw, s.scale, &s_pose);
                let s_vel = Quat::from_rotation_y(s.yaw) * Vec3::NEG_Z * s.speed;
                s.cape
                    .step(&s_pose, s_root, s.yaw, wind_base * 0.9, s_vel, dt);
            }
        }

        self.sync_physics_bodies();
        self.update_character_poses(dt);
        self.update_particles_and_vfx(dt);
        self.update_context_prompt();
        self.update_status_badges();
        let _ = self.physics.step(dt);
        // Passive FP regeneration when calm.
        self.player_fp = (self.player_fp + 2.2 * dt).min(self.player_max_fp);
    }

    fn tick_player(&mut self, input: &LiveFrameInput, consume_edge: bool, dt: f32) {
        self.player_fighter.tick(dt);
        self.player_flash_timer = (self.player_flash_timer - dt).max(0.0);
        self.heal_timer = (self.heal_timer - dt).max(0.0);
        self.rest_timer = (self.rest_timer - dt).max(0.0);

        // Input-driven actions (only when not sculpting).
        if consume_edge && !self.studio.sculpt_enabled {
            if input.interact_pressed && self.try_interact() {
                return;
            }
            if input.heal_pressed
                && self.flasks > 0
                && self.player_fighter.action == CombatAction::Idle
            {
                self.flasks -= 1;
                let heal = self.player_fighter.max_hp * 0.55;
                self.player_fighter.hp =
                    (self.player_fighter.hp + heal).min(self.player_fighter.max_hp);
                self.heal_timer = 0.72;
                self.player_pose_kind = CombatAnimPoseKind::Heal;
                self.player_pose_t = 0.0;
                if self.boss.engaged {
                    self.boss.pending_event = Some("heal".into());
                }
                self.audio
                    .trigger_sfx(ProceduralSfxKind::HealChime, 0.72, 0.0);
                self.spawn_burst(
                    self.player_pos + Vec3::new(0.0, 1.1, 0.0),
                    24,
                    [4.2, 2.8, 0.85, 0.90],
                    2.6,
                    0.09,
                );
            } else if input.roll_pressed && self.player_fighter.start_roll() {
                let wish = self.compute_wish_dir(input);
                self.player_roll_dir = if wish.length_squared() > 0.01 {
                    wish
                } else {
                    Quat::from_rotation_y(self.player_yaw) * Vec3::NEG_Z
                };
                self.player_yaw = yaw_facing(Vec3::ZERO, self.player_roll_dir);
                self.player_pose_kind = CombatAnimPoseKind::DodgeRoll;
                self.player_pose_t = 0.0;
                if self.boss.engaged {
                    self.boss.pending_event = Some("roll".into());
                }
                self.audio
                    .trigger_sfx(ProceduralSfxKind::DodgeRustle, 0.55, 0.0);
                self.spawn_dust_puff(self.player_pos, 10);
            } else if input.parry_pressed && self.player_fighter.start_parry() {
                self.player_pose_kind = CombatAnimPoseKind::Parry;
                self.player_pose_t = 0.0;
                self.audio
                    .trigger_sfx(ProceduralSfxKind::ShieldBlock, 0.45, -0.2);
            } else if input.skill_pressed && self.player_fighter.action == CombatAction::Idle {
                let fp_cost = self.equipped_weapon.skill_fp_cost();
                let skill_mv = self.equipped_weapon.skill_move();
                if self.player_fp >= fp_cost
                    && self
                        .player_fighter
                        .start_attack(skill_mv, CombatAction::HeavyAttack)
                {
                    self.player_fp = (self.player_fp - fp_cost).max(0.0);
                    self.player_hit_applied_this_swing = false;
                    self.player_sweep.reset_swing();
                    self.player_pose_kind = match self.equipped_weapon {
                        WeaponKind::LongswordShield => CombatAnimPoseKind::HeavyCleave,
                        WeaponKind::ColossalGreatsword => CombatAnimPoseKind::DelayedWindup,
                        WeaponKind::TwinDaggers => CombatAnimPoseKind::Riposte,
                    };
                    self.player_pose_t = 0.0;
                    let fwd = Quat::from_rotation_y(self.player_yaw) * Vec3::NEG_Z;
                    match self.equipped_weapon {
                        WeaponKind::LongswordShield => {
                            self.audio
                                .trigger_sfx(ProceduralSfxKind::HeavySwing, 0.78, 0.0);
                            self.spawn_slash_arc(
                                self.player_pos,
                                self.player_yaw,
                                1.95,
                                0.12,
                                [6.8, 4.8, 1.4],
                            );
                            self.shockwaves.push(ShockwaveVfx {
                                center: self.player_pos + fwd * 1.4,
                                radius: 0.6,
                                max_radius: 5.5,
                                age: 0.0,
                                duration: 0.52,
                                emissive: [5.4, 3.8, 0.9],
                            });
                            self.spawn_burst(
                                self.player_pos + fwd * 1.2 + Vec3::new(0.0, 1.2, 0.0),
                                28,
                                [6.2, 4.4, 1.2, 0.95],
                                5.5,
                                0.10,
                            );
                        }
                        WeaponKind::ColossalGreatsword => {
                            self.audio
                                .trigger_sfx(ProceduralSfxKind::StaggerBoom, 0.92, 0.0);
                            self.shake_intensity = 0.30;
                            self.shake_dir = Vec3::Y;
                            self.shockwaves.push(ShockwaveVfx {
                                center: self.player_pos + fwd * 1.5,
                                radius: 0.8,
                                max_radius: 7.5,
                                age: 0.0,
                                duration: 0.65,
                                emissive: [6.8, 2.4, 0.4],
                            });
                            self.spawn_burst(
                                self.player_pos + fwd * 1.5 + Vec3::new(0.0, 0.5, 0.0),
                                42,
                                [6.8, 2.6, 0.48, 0.96],
                                7.2,
                                0.13,
                            );
                        }
                        WeaponKind::TwinDaggers => {
                            self.player_pos += fwd * 2.1;
                            self.audio
                                .trigger_sfx(ProceduralSfxKind::LightSlash, 0.85, 0.0);
                            self.spawn_slash_arc(
                                self.player_pos,
                                self.player_yaw,
                                1.45,
                                -0.35,
                                [6.0, 2.0, 3.2],
                            );
                            self.spawn_burst(
                                self.player_pos + Vec3::new(0.0, 1.15, 0.0),
                                32,
                                [6.2, 2.2, 2.8, 0.92],
                                6.2,
                                0.09,
                            );
                        }
                    }
                    self.banner = Some(ActiveBanner {
                        text: self.equipped_weapon.skill_name().to_uppercase(),
                        color_rgba: [1.0, 0.86, 0.48, 1.0],
                        age: 0.0,
                        duration: 1.1,
                    });
                }
            } else if input.heavy_attack_pressed && self.player_fighter.action == CombatAction::Idle
            {
                let mv = self.equipped_weapon.heavy_move();
                if self
                    .player_fighter
                    .start_attack(mv, CombatAction::HeavyAttack)
                {
                    self.player_hit_applied_this_swing = false;
                    self.player_sweep.reset_swing();
                    self.player_pose_kind = CombatAnimPoseKind::HeavyCleave;
                    self.player_pose_t = 0.0;
                    self.audio
                        .trigger_sfx(ProceduralSfxKind::HeavySwing, 0.68, 0.0);
                    self.spawn_slash_arc(
                        self.player_pos,
                        self.player_yaw,
                        if self.equipped_weapon == WeaponKind::ColossalGreatsword {
                            1.75
                        } else {
                            1.35
                        },
                        0.55,
                        [4.8, 2.8, 0.75],
                    );
                }
            } else if input.light_attack_pressed {
                // Critical Riposte directly on [LMB] near stance-broken boss or Pale Bridge Captain!
                if self.try_critical_riposte() {
                    return;
                }
                if self.player_fighter.try_guard_counter() {
                    self.player_hit_applied_this_swing = false;
                    self.player_sweep.reset_swing();
                    self.player_pose_kind = CombatAnimPoseKind::GuardCounter;
                    self.player_pose_t = 0.0;
                    self.audio
                        .trigger_sfx(ProceduralSfxKind::HeavySwing, 0.72, 0.0);
                    self.spawn_slash_arc(
                        self.player_pos,
                        self.player_yaw,
                        1.25,
                        0.25,
                        [5.4, 3.6, 1.1],
                    );
                } else if self.player_fighter.action == CombatAction::Idle
                    && self
                        .player_fighter
                        .start_attack(self.equipped_weapon.light_move(), CombatAction::LightAttack)
                {
                    self.player_hit_applied_this_swing = false;
                    self.player_sweep.reset_swing();
                    self.player_pose_kind = CombatAnimPoseKind::LightSlash;
                    self.player_pose_t = 0.0;
                    self.audio
                        .trigger_sfx(ProceduralSfxKind::LightSlash, 0.60, 0.0);
                    self.spawn_slash_arc(
                        self.player_pos,
                        self.player_yaw,
                        if self.equipped_weapon == WeaponKind::ColossalGreatsword {
                            1.50
                        } else if self.equipped_weapon == WeaponKind::TwinDaggers {
                            0.85
                        } else {
                            1.05
                        },
                        0.30,
                        [4.2, 3.1, 1.4],
                    );
                }
            }
        }

        // Guard hold while Idle/Guard.
        if input.block_held
            && matches!(
                self.player_fighter.action,
                CombatAction::Idle | CombatAction::Guard
            )
        {
            if self.player_fighter.action == CombatAction::Idle {
                self.player_fighter.start_guard();
            } else {
                self.player_fighter.action_duration =
                    self.player_fighter.action_tick.saturating_add(10);
            }
        } else if !input.block_held && self.player_fighter.action == CombatAction::Guard {
            self.player_fighter.action = CombatAction::Idle;
        }

        // Movement & animation progression.
        match self.player_fighter.action {
            CombatAction::DodgeRoll => {
                let speed = 8.4;
                self.player_pos += self.player_roll_dir * (speed * dt);
                self.player_speed = speed;
                self.player_pose_kind = CombatAnimPoseKind::DodgeRoll;
                self.player_pose_t = (self.player_fighter.action_tick as f32
                    / self.player_fighter.action_duration.max(1) as f32)
                    .clamp(0.0, 1.0);
            }
            CombatAction::LightAttack | CombatAction::HeavyAttack | CombatAction::GuardCounter => {
                self.player_speed = 0.0;
                self.player_pose_t = (self.player_fighter.action_tick as f32
                    / self.player_fighter.action_duration.max(1) as f32)
                    .clamp(0.0, 1.0);
                // Record live 12-tick weapon ribbon trail during swings using active weapon dimensions!
                let p_pose = self.eval_player_pose();
                let (b0, b1) = self.equipped_weapon.blade_segment();
                let (base_w, tip_w) = compute_weapon_segment_world(
                    self.player_pos,
                    self.player_yaw,
                    1.0,
                    &p_pose,
                    b0,
                    b1,
                );
                self.player_trail.push(base_w, tip_w);
                // Slight forward lunge during active frames.
                if let Some(mv) = self.player_fighter.active_move
                    && mv.is_active_at(self.player_fighter.action_tick)
                {
                    let fwd = Quat::from_rotation_y(self.player_yaw) * Vec3::NEG_Z;
                    self.player_pos += fwd * (1.8 * dt);
                    if !self.player_hit_applied_this_swing {
                        self.resolve_player_melee_hits(mv);
                    }
                }
            }
            CombatAction::Parry => {
                self.player_speed = 0.0;
                self.player_pose_kind = CombatAnimPoseKind::Parry;
                self.player_pose_t = (self.player_fighter.action_tick as f32
                    / self.player_fighter.action_duration.max(1) as f32)
                    .clamp(0.0, 1.0);
            }
            CombatAction::Guard => {
                self.move_player_locomotion(input, 2.2, dt);
                self.player_pose_kind = CombatAnimPoseKind::ShieldRaise;
                self.player_pose_t = (self.player_pose_t + dt * 2.0).min(1.0);
            }
            CombatAction::Riposte => {
                self.player_speed = 0.0;
                self.player_pose_kind = CombatAnimPoseKind::Riposte;
                self.player_pose_t = (self.player_fighter.action_tick as f32
                    / self.player_fighter.action_duration.max(1) as f32)
                    .clamp(0.0, 1.0);
            }
            CombatAction::Staggered | CombatAction::StanceBroken => {
                self.player_speed = 0.0;
                self.player_pose_kind = CombatAnimPoseKind::Staggered;
                self.player_pose_t = (self.player_pose_t + dt * 1.4).rem_euclid(1.0);
            }
            CombatAction::Idle => {
                if self.rest_timer > 0.0 {
                    self.player_speed = 0.0;
                    self.player_pose_kind = CombatAnimPoseKind::KneelRest;
                    self.player_pose_t = (self.player_pose_t + dt * 0.45).rem_euclid(1.0);
                } else if self.heal_timer > 0.0 {
                    self.player_speed = 0.0;
                    self.player_pose_kind = CombatAnimPoseKind::Heal;
                    self.player_pose_t = (1.0 - self.heal_timer / 0.72).clamp(0.0, 1.0);
                } else {
                    let sprinting = input.sprint && self.player_fighter.stamina > 8.0;
                    let max_spd = if sprinting { 6.6 } else { 4.2 };
                    let moved = self.move_player_locomotion(input, max_spd, dt);
                    if moved {
                        if sprinting {
                            self.player_fighter.stamina =
                                (self.player_fighter.stamina - 16.0 * dt).max(0.0);
                            self.player_pose_kind = CombatAnimPoseKind::Sprint;
                            let cps = gait_cycles_per_second(CombatAnimPoseKind::Sprint, max_spd);
                            self.player_pose_t = (self.player_pose_t + dt * cps).rem_euclid(1.0);
                        } else {
                            self.player_pose_kind = CombatAnimPoseKind::Walk;
                            let cps = gait_cycles_per_second(CombatAnimPoseKind::Walk, max_spd);
                            self.player_pose_t = (self.player_pose_t + dt * cps).rem_euclid(1.0);
                        }
                        self.footstep_timer -= dt;
                        if self.footstep_timer <= 0.0 {
                            self.footstep_timer = if sprinting { 0.28 } else { 0.42 };
                            self.audio
                                .trigger_sfx(ProceduralSfxKind::Footstep, 0.22, 0.0);
                        }
                    } else {
                        self.player_pose_kind = CombatAnimPoseKind::Idle;
                        self.player_pose_t = (self.player_pose_t + dt * 0.35).rem_euclid(1.0);
                    }
                }
            }
        }

        // Clamp inside world bounds & resolve pillar collision + terrain ground snap.
        self.player_pos = self.resolve_movement_bounds(self.player_pos, 0.55, true);
    }

    fn move_player_locomotion(&mut self, input: &LiveFrameInput, speed: f32, dt: f32) -> bool {
        let wish = self.compute_wish_dir(input);
        if wish.length_squared() < 1e-4 {
            self.player_speed = 0.0;
            if let Some(lock_id) = self.camera_rig.locked_target_id
                && let Some(target_pos) = self.lookup_target_pos(lock_id)
            {
                self.player_yaw = yaw_facing(self.player_pos, target_pos);
            }
            return false;
        }
        self.player_pos += wish * (speed * dt);
        self.player_speed = speed;
        if let Some(lock_id) = self.camera_rig.locked_target_id {
            if let Some(target_pos) = self.lookup_target_pos(lock_id) {
                self.player_yaw = yaw_facing(self.player_pos, target_pos);
            }
        } else {
            self.player_yaw = yaw_facing(Vec3::ZERO, wish);
        }
        true
    }

    fn compute_wish_dir(&self, input: &LiveFrameInput) -> Vec3 {
        let fwd = self.camera_forward_xz();
        let right = Vec3::new(-fwd.z, 0.0, fwd.x);
        let raw = fwd * input.move_z + right * input.move_x;
        if raw.length_squared() > 1e-4 {
            raw.normalize()
        } else {
            Vec3::ZERO
        }
    }

    fn camera_forward_xz(&self) -> Vec3 {
        let d = self.camera_target - self.camera_pos;
        let xz = Vec3::new(d.x, 0.0, d.z);
        if xz.length_squared() > 1e-4 {
            xz.normalize()
        } else {
            Vec3::NEG_Z
        }
    }

    fn resolve_player_melee_hits(&mut self, mv: AttackMoveDef) {
        let fwd = Quat::from_rotation_y(self.player_yaw) * Vec3::NEG_Z;
        let right = Quat::from_rotation_y(self.player_yaw) * Vec3::X;
        let base = self.player_pos + Vec3::new(0.0, 1.25, 0.0);
        let prev_tip = base + (fwd * 1.9 - right * 1.15);
        let curr_tip = base + (fwd * 2.1 + right * 1.15);
        self.debug_sweep_samples.push((prev_tip, curr_tip));
        if self.debug_sweep_samples.len() > 16 {
            self.debug_sweep_samples.remove(0);
        }

        // Sweep blade arc via DemoPhysics (Rapier3D on native, Builtin fallback on web)!
        let _hits = self.physics.sweep_weapon(
            &mut self.player_sweep,
            base.as_dvec3(),
            prev_tip.as_dvec3(),
            base.as_dvec3(),
            curr_tip.as_dvec3(),
            Some(self.player_body),
        );

        // Check Boss hit.
        if !self.boss.defeated && self.boss.engaged {
            let dist = self.player_pos.distance(self.boss.position);
            if dist <= 3.75 {
                let outcome = self.boss.fighter.resolve_incoming_hit(
                    &mut self.player_fighter,
                    mv,
                    &mut self.rng,
                );
                self.player_hit_applied_this_swing = true;
                self.on_enemy_hit_boss(outcome);
                return;
            }
        }

        // Check Hollow Sentinel & Pale Bridge Captain hits.
        let mut killed_info: Option<(usize, u64, bool)> = None;
        let mut sentinel_hit: Option<(Vec3, bool)> = None;
        for (idx, s) in self.sentinels.iter_mut().enumerate() {
            if !s.alive {
                continue;
            }
            let reach = if s.is_captain { 3.15 } else { 2.65 };
            if self.player_pos.distance(s.position) <= reach {
                let outcome =
                    s.fighter
                        .resolve_incoming_hit(&mut self.player_fighter, mv, &mut self.rng);
                self.player_hit_applied_this_swing = true;
                s.flash_timer = 0.14;
                let stance_broken = matches!(
                    outcome,
                    CombatHitOutcome::Hit {
                        stance_broken: true,
                        ..
                    }
                );
                sentinel_hit = Some((
                    s.position + Vec3::new(0.0, 1.25 * s.scale, 0.0),
                    stance_broken,
                ));
                if s.fighter.hp <= 0.0 {
                    s.alive = false;
                    s.pose_kind = CombatAnimPoseKind::Dead;
                    s.pose_t = 0.0;
                    killed_info = Some((idx, s.runes_reward, s.is_captain));
                }
                break;
            }
        }
        if let Some((hit_pos, stance_broken)) = sentinel_hit {
            self.audio
                .trigger_sfx(ProceduralSfxKind::HitImpact, 0.72, 0.0);
            if stance_broken {
                self.audio
                    .trigger_sfx(ProceduralSfxKind::StaggerBoom, 0.85, 0.0);
            }
            self.hitstop_ticks = if stance_broken { 4 } else { 2 };
            self.shake_intensity = 0.14;
            self.shake_dir = fwd;
            self.spawn_burst(hit_pos, 16, [4.5, 2.2, 0.55, 0.90], 4.2, 0.08);
        }
        if let Some((idx, reward, is_captain)) = killed_info {
            self.runes = self.runes.saturating_add(reward);
            let lock_id = self.sentinels[idx].lock_id;
            if self
                .camera_rig
                .locked_target_id
                .is_some_and(|id| id == lock_id)
            {
                self.camera_rig.clear_lock_on();
            }
            if is_captain {
                self.banner = Some(ActiveBanner {
                    text: "CAPTAIN FELLED".into(),
                    color_rgba: [1.0, 0.84, 0.44, 1.0],
                    age: 0.0,
                    duration: 3.0,
                });
            }
        }
    }

    fn on_enemy_hit_boss(&mut self, outcome: CombatHitOutcome) {
        self.boss.flash_timer = 0.14;
        self.boss.hp_delay_timer = 0.45;
        let hit_pos = self.boss.position + Vec3::new(0.0, 1.9, 0.0);
        if let CombatHitOutcome::Hit { stance_broken, .. } = outcome {
            self.spawn_burst(hit_pos, 22, [5.0, 2.5, 0.65, 0.92], 5.0, 0.10);
            self.hitstop_ticks = if stance_broken { 5 } else { 3 };
            self.shake_intensity = if stance_broken { 0.28 } else { 0.16 };
            self.shake_dir = (self.boss.position - self.player_pos).normalize_or(Vec3::NEG_Z);
            self.audio.trigger_sfx(
                if stance_broken {
                    ProceduralSfxKind::StaggerBoom
                } else {
                    ProceduralSfxKind::HitImpact
                },
                0.85,
                0.0,
            );
            if stance_broken {
                self.boss.pose_kind = CombatAnimPoseKind::Staggered;
                self.boss.current_move = None;
            }
        }

        if self.boss.fighter.hp <= 0.0 && !self.boss.defeated {
            self.boss.defeated = true;
            self.boss.pose_kind = CombatAnimPoseKind::Dead;
            self.boss.pose_t = 0.0;
            self.set_fog_gate_sealed(false);
            self.world_state.clear_boss(BOSS_FLAG_ID);
            self.runes = self.runes.saturating_add(18_000);
            self.camera_rig.clear_lock_on();
            self.phase2_sky_blend = 0.0;
            self.audio
                .trigger_sfx(ProceduralSfxKind::StaggerBoom, 1.0, 0.0);
            self.audio.set_tension(0.08);
            self.banner = Some(ActiveBanner {
                text: "DEMIGOD FELLED".into(),
                color_rgba: [1.0, 0.84, 0.42, 1.0],
                age: 0.0,
                duration: 4.5,
            });
            self.shockwaves.push(ShockwaveVfx {
                center: self.boss.position,
                radius: 1.0,
                max_radius: 18.0,
                age: 0.0,
                duration: 1.4,
                emissive: [6.0, 4.2, 1.2],
            });
        } else if self.boss.fighter.hp_ratio() <= 0.50 && self.boss.phase < 2 {
            self.trigger_boss_phase2();
        }
    }

    fn tick_sentinels(&mut self, dt: f32) {
        let mut incoming_hit: Option<(AttackMoveDef, Vec3)> = None;
        for s in &mut self.sentinels {
            s.flash_timer = (s.flash_timer - dt).max(0.0);
            if !s.alive {
                s.death_timer += dt;
                s.pose_t = (s.pose_t + dt * 0.8).min(1.0);
                s.active_path.clear();
                continue;
            }
            s.fighter.tick(dt);
            s.attack_cooldown = (s.attack_cooldown - dt).max(0.0);
            s.nav_repath_timer = (s.nav_repath_timer - dt).max(0.0);

            let dist = s.position.distance(self.player_pos);
            let melee_range = if s.is_captain { 2.95 } else { 2.25 };
            let aggro_range = if s.is_captain { 13.5 } else { 9.5 };
            if s.fighter.action == CombatAction::StanceBroken {
                s.speed = 0.0;
                s.pose_kind = CombatAnimPoseKind::Staggered;
                s.pose_t = (s.pose_t + dt * 1.4).rem_euclid(1.0);
                continue;
            }
            if let Some(mv) = s.fighter.active_move {
                s.speed = 0.0;
                s.pose_t = (s.fighter.action_tick as f32 / s.fighter.action_duration.max(1) as f32)
                    .clamp(0.0, 1.0);
                if mv.is_active_at(s.fighter.action_tick)
                    && !s.hit_applied_this_swing
                    && dist <= melee_range + 0.5
                {
                    s.hit_applied_this_swing = true;
                    incoming_hit = Some((mv, s.position));
                }
                continue;
            }

            if dist < aggro_range && self.player_pos.z > FOG_GATE_POS.z - 1.0 {
                // Chase player using NavMesh3D::find_path + NavCrowd steering (direct fallback off-mesh).
                s.yaw = yaw_facing(s.position, self.player_pos);
                if dist > melee_range {
                    if s.nav_repath_timer <= 0.0 {
                        s.nav_repath_timer = 0.25;
                        if let Some(agent_h) = s.nav_agent
                            && self.nav.set_goal(agent_h, self.player_pos)
                        {
                            s.active_path = self.nav.remaining_path(agent_h);
                        } else {
                            s.active_path = self.nav.find_path(s.position, self.player_pos);
                        }
                    }
                    let chase_spd = if s.is_captain { 3.0 } else { 2.6 };
                    let steer_target = s.active_path.first().copied().unwrap_or(self.player_pos);
                    let to_wp = Vec3::new(
                        steer_target.x - s.position.x,
                        0.0,
                        steer_target.z - s.position.z,
                    );
                    if to_wp.length() < 0.65 && s.active_path.len() > 1 {
                        s.active_path.remove(0);
                    }
                    let dir = if to_wp.length_squared() > 1e-4 {
                        to_wp.normalize()
                    } else {
                        (self.player_pos - s.position).normalize_or(Vec3::Z)
                    };
                    s.position += Vec3::new(dir.x, 0.0, dir.z) * (chase_spd * dt);
                    s.position.y = self.terrain.height_at(s.position.x, s.position.z);
                    s.speed = chase_spd;
                    s.pose_kind = CombatAnimPoseKind::Walk;
                    let cps = gait_cycles_per_second(CombatAnimPoseKind::Walk, chase_spd / s.scale);
                    s.pose_t = (s.pose_t + dt * cps).rem_euclid(1.0);
                } else if s.attack_cooldown <= 0.0 {
                    let mv = if s.is_captain {
                        AttackMoveDef::HEAVY_CLEAVE
                    } else {
                        AttackMoveDef::LIGHT_SLASH
                    };
                    if s.fighter.start_attack(mv, CombatAction::LightAttack) {
                        s.attack_cooldown = if s.is_captain { 1.75 } else { 1.95 };
                        s.hit_applied_this_swing = false;
                        s.pose_kind = if s.is_captain {
                            CombatAnimPoseKind::HeavyCleave
                        } else {
                            CombatAnimPoseKind::LightSlash
                        };
                        s.pose_t = 0.0;
                    }
                } else {
                    s.speed = 0.0;
                    s.pose_kind = CombatAnimPoseKind::Idle;
                    s.pose_t = (s.pose_t + dt * 0.4).rem_euclid(1.0);
                }
            } else {
                // Calm causeway patrol via NavMesh3D pathfinding.
                let target = if s.patrol_to_b {
                    s.patrol_b
                } else {
                    s.patrol_a
                };
                if s.nav_repath_timer <= 0.0 {
                    s.nav_repath_timer = 0.65;
                    if let Some(agent_h) = s.nav_agent
                        && self.nav.set_goal(agent_h, target)
                    {
                        s.active_path = self.nav.remaining_path(agent_h);
                    } else {
                        s.active_path = self.nav.find_path(s.position, target);
                    }
                }
                let to = target - s.position;
                let flat = Vec3::new(to.x, 0.0, to.z);
                if flat.length() < 0.5 {
                    s.patrol_to_b = !s.patrol_to_b;
                    s.nav_repath_timer = 0.0;
                } else {
                    let wp = s.active_path.first().copied().unwrap_or(target);
                    let to_wp = Vec3::new(wp.x - s.position.x, 0.0, wp.z - s.position.z);
                    let dir = if to_wp.length_squared() > 1e-4 {
                        to_wp.normalize()
                    } else {
                        flat.normalize()
                    };
                    s.position += dir * (1.25 * dt);
                    s.position.y = self.terrain.height_at(s.position.x, s.position.z);
                    s.yaw = yaw_facing(Vec3::ZERO, dir);
                    s.speed = 1.25;
                    s.pose_kind = CombatAnimPoseKind::Walk;
                    let cps = gait_cycles_per_second(CombatAnimPoseKind::Walk, 1.25 / s.scale);
                    s.pose_t = (s.pose_t + dt * cps).rem_euclid(1.0);
                }
            }
        }
        if let Some((mv, src_pos)) = incoming_hit {
            self.apply_enemy_hit_to_player(mv, src_pos, false);
        }
    }

    fn tick_boss(&mut self, dt: f32) {
        self.boss.flash_timer = (self.boss.flash_timer - dt).max(0.0);
        if self.boss.defeated {
            self.boss.death_timer += dt;
            self.boss.pose_t = (self.boss.pose_t + dt * 0.55).min(1.0);
            self.boss.blade_glow = (self.boss.blade_glow - dt * 0.8).max(0.0);
            return;
        }
        self.boss.fighter.tick(dt);
        self.boss.attack_cooldown = (self.boss.attack_cooldown - dt).max(0.0);

        if self.boss.phase2_roar_timer > 0.0 {
            self.boss.phase2_roar_timer -= dt;
            self.boss.pose_kind = CombatAnimPoseKind::Phase2Roar;
            self.boss.pose_t = (1.0 - self.boss.phase2_roar_timer / 1.8).clamp(0.0, 1.0);
            self.boss.blade_glow = (self.boss.blade_glow + dt * 1.4).min(1.0);
            self.phase2_sky_blend = (self.phase2_sky_blend + dt * 0.9).min(1.0);
            return;
        }

        if !self.boss.engaged {
            self.boss.pose_kind = CombatAnimPoseKind::Idle;
            self.boss.pose_t = (self.boss.pose_t + dt * 0.25).rem_euclid(1.0);
            return;
        }

        // Advance Luau script on_tick.
        let _ = self.luau.tick_all(f64::from(dt));

        // Stance-broken window open for player riposte!
        if self.boss.fighter.action == CombatAction::StanceBroken {
            self.boss.speed = 0.0;
            self.boss.pose_kind = CombatAnimPoseKind::Staggered;
            self.boss.pose_t = (self.boss.pose_t + dt * 1.1).rem_euclid(1.0);
            return;
        }

        let dist = self.boss.position.distance(self.player_pos);
        if let Some(mv) = self.boss.current_move {
            self.boss.move_elapsed_ticks = self.boss.move_elapsed_ticks.saturating_add(1);
            let total = mv.total_ticks().max(1);
            self.boss.pose_t = (self.boss.move_elapsed_ticks as f32 / total as f32).clamp(0.0, 1.0);

            // Capture boss weapon blade trail during late windup and active swing.
            if self.boss.move_elapsed_ticks + 4 >= mv.startup_ticks
                && self.boss.move_elapsed_ticks <= mv.startup_ticks + mv.active_ticks + 6
            {
                let b_pose = self.eval_boss_pose();
                let (base_w, tip_w) = compute_weapon_segment_world(
                    self.boss.position,
                    self.boss.yaw,
                    BOSS_SCALE,
                    &b_pose,
                    0.18,
                    2.00,
                );
                self.boss.weapon_trail.push(base_w, tip_w);
            }

            // Subtle tracking during early windup only (fair Souls telegraph!).
            if self.boss.move_elapsed_ticks < mv.startup_ticks / 2 {
                self.boss.yaw = yaw_facing(self.boss.position, self.player_pos);
            }
            // Telegraph sparks during DelayedWindup hold!
            if self.boss.pose_kind == CombatAnimPoseKind::DelayedWindup
                && self.boss.move_elapsed_ticks < mv.startup_ticks
            {
                self.boss.blade_glow = (self.boss.blade_glow + dt * 2.4).min(1.0);
                if self.boss.move_elapsed_ticks.is_multiple_of(3) {
                    self.spawn_burst(
                        self.boss.position + Vec3::new(0.0, 4.4, 0.0),
                        2,
                        [5.0, 2.8, 0.65, 0.90],
                        1.8,
                        0.08,
                    );
                }
            }
            if mv.is_active_at(self.boss.move_elapsed_ticks) && !self.boss.hit_applied_this_swing {
                // Closing leap lunges forward into player range.
                let fwd = Quat::from_rotation_y(self.boss.yaw) * Vec3::NEG_Z;
                self.boss.position += fwd * (4.6 * dt);
                self.boss.position = self.resolve_movement_bounds(self.boss.position, 1.2, false);
                if dist <= 4.35 {
                    self.boss.hit_applied_this_swing = true;
                    let src = self.boss.position;
                    self.apply_enemy_hit_to_player(mv, src, true);
                    self.spawn_slash_arc(
                        self.boss.position + Vec3::new(0.0, 1.4, 0.0),
                        self.boss.yaw,
                        2.15,
                        0.45,
                        if self.boss.blade_ignited {
                            [6.5, 3.0, 0.48]
                        } else {
                            [4.4, 3.0, 1.3]
                        },
                    );
                }
            }
            if self.boss.move_elapsed_ticks >= total {
                self.boss.current_move = None;
                self.boss.move_elapsed_ticks = 0;
                self.boss.attack_cooldown = if self.boss.phase == 2 { 0.85 } else { 1.35 };
            }
            return;
        }

        // Decay blade glow back toward baseline (stays bright in Phase 2!).
        let baseline_glow = if self.boss.blade_ignited { 1.0 } else { 0.0 };
        self.boss.blade_glow += (baseline_glow - self.boss.blade_glow) * (dt * 3.0).clamp(0.0, 1.0);

        // Query Luau boss AI for next tactical decision!
        let ev_arg = self
            .boss
            .pending_event
            .take()
            .map(ScriptValue::Str)
            .unwrap_or(ScriptValue::Nil);
        if self.boss.attack_cooldown <= 0.0 && (dist <= 9.5 || !matches!(ev_arg, ScriptValue::Nil))
        {
            #[cfg(feature = "headless-cook")]
            {
                if let Ok(ScriptValue::Str(resp)) = self.luau.call_hook(
                    &self.script_id,
                    "decide",
                    &[
                        ScriptValue::Float(f64::from(dist)),
                        ScriptValue::Float(f64::from(self.boss.fighter.hp_ratio())),
                        ev_arg,
                    ],
                    BudgetKind::Event,
                ) {
                    self.boss.ai_state_line = resp.clone();
                    self.boss.ai_intent = parse_kv(&resp, "intent")
                        .unwrap_or("delayed_cleave")
                        .to_owned();
                    self.boss.ai_hold_ticks = parse_kv(&resp, "hold_ticks")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(36);
                    self.boss.ai_revision = parse_kv(&resp, "rev")
                        .and_then(|s| s.parse::<u32>().ok())
                        .unwrap_or(1);
                    self.studio.script_status = self.boss.ai_state_line.clone();
                }

                // Drain any Luau boss_phase_change event.
                for ev in self.luau.drain_events() {
                    if ev.name == "boss_phase_change" && self.boss.phase < 2 {
                        self.trigger_boss_phase2();
                        return;
                    }
                }
            }
            #[cfg(not(feature = "headless-cook"))]
            {
                let ev_name = match &ev_arg {
                    ScriptValue::Str(s) => Some(s.as_str()),
                    _ => None,
                };
                let (resp, intent, hold_ticks, rev, enter_p2) = eval_web_boss_decision(
                    dist,
                    self.boss.fighter.hp_ratio(),
                    ev_name,
                    self.boss.phase,
                    self.script_toggle_v2,
                );
                let _ = self.luau.call_hook(
                    &self.script_id,
                    "decide",
                    &[
                        ScriptValue::Float(f64::from(dist)),
                        ScriptValue::Float(f64::from(self.boss.fighter.hp_ratio())),
                        ev_arg,
                    ],
                    BudgetKind::Event,
                );
                self.boss.ai_state_line = resp.clone();
                self.boss.ai_intent = intent.to_owned();
                self.boss.ai_hold_ticks = hold_ticks;
                self.boss.ai_revision = rev;
                self.studio.script_status = resp;
                if enter_p2 && self.boss.phase < 2 {
                    self.trigger_boss_phase2();
                    return;
                }
            }

            let startup = self.boss.ai_hold_ticks.clamp(16, 48);
            let is_heavy = self.boss.ai_intent.contains("cleave")
                || self.boss.ai_intent.contains("catch")
                || self.boss.ai_intent.contains("slam");
            let move_def = AttackMoveDef {
                name: "boss_strike",
                startup_ticks: startup,
                active_ticks: 8,
                recovery_ticks: if self.boss.phase == 2 { 22 } else { 30 },
                stamina_cost: 0.0,
                base_damage: if is_heavy { 165.0 } else { 115.0 },
                poise_damage: if is_heavy { 45.0 } else { 28.0 },
                stance_damage: 30.0,
                parryable: true,
            };
            self.boss.current_move = Some(move_def);
            self.boss.move_elapsed_ticks = 0;
            self.boss.hit_applied_this_swing = false;
            self.boss.swing_id = self.boss.swing_id.saturating_add(1);
            self.boss.pose_kind = if is_heavy {
                CombatAnimPoseKind::DelayedWindup
            } else {
                CombatAnimPoseKind::HeavyCleave
            };
            self.boss.pose_t = 0.0;
            self.audio
                .trigger_sfx(ProceduralSfxKind::HeavySwing, 0.72, 0.0);
            return;
        }

        // Advance smoothly toward the player when outside strike range.
        self.boss.yaw = yaw_facing(self.boss.position, self.player_pos);
        if dist > 3.6 {
            let speed = if self.boss.phase == 2 { 4.2 } else { 2.9 };
            let dir = (self.player_pos - self.boss.position).normalize_or(Vec3::Z);
            self.boss.position += Vec3::new(dir.x, 0.0, dir.z) * (speed * dt);
            self.boss.position = self.resolve_movement_bounds(self.boss.position, 1.2, false);
            self.boss.speed = speed;
            self.boss.pose_kind = CombatAnimPoseKind::Walk;
            let cps = gait_cycles_per_second(CombatAnimPoseKind::Walk, speed / BOSS_SCALE);
            self.boss.pose_t = (self.boss.pose_t + dt * cps).rem_euclid(1.0);
        } else {
            self.boss.speed = 0.0;
            self.boss.pose_kind = CombatAnimPoseKind::Idle;
            self.boss.pose_t = (self.boss.pose_t + dt * 0.35).rem_euclid(1.0);
        }
    }

    fn apply_enemy_hit_to_player(&mut self, mv: AttackMoveDef, src_pos: Vec3, from_boss: bool) {
        let mut dummy = FighterState::new(100.0, 100.0, 100.0, 100.0, EquipLoadTier::Heavy);
        let outcome = self
            .player_fighter
            .resolve_incoming_hit(&mut dummy, mv, &mut self.rng);
        match outcome {
            CombatHitOutcome::EvadedByIFrames => {
                // Crisp near-miss whoosh.
            }
            CombatHitOutcome::Parried { .. } => {
                if from_boss {
                    self.boss.fighter.force_stance_break();
                    self.boss.current_move = None;
                    self.boss.pose_kind = CombatAnimPoseKind::Staggered;
                }
                self.hitstop_ticks = 6;
                self.shake_intensity = 0.30;
                self.shake_dir = (src_pos - self.player_pos).normalize_or(Vec3::NEG_Z);
                self.audio
                    .trigger_sfx(ProceduralSfxKind::ParryChime, 0.95, 0.0);
                self.audio
                    .trigger_sfx(ProceduralSfxKind::StaggerBoom, 0.85, 0.0);
                self.spawn_burst(
                    self.player_pos + Vec3::new(0.0, 1.3, 0.0),
                    34,
                    [6.5, 4.8, 1.4, 1.0],
                    6.5,
                    0.09,
                );
            }
            CombatHitOutcome::Guarded { guard_broken, .. } => {
                self.hitstop_ticks = 3;
                self.shake_intensity = if guard_broken { 0.25 } else { 0.12 };
                self.shake_dir = (self.player_pos - src_pos).normalize_or(Vec3::Z);
                self.player_hp_delay_timer = 0.45;
                self.audio
                    .trigger_sfx(ProceduralSfxKind::ShieldBlock, 0.88, 0.0);
                self.spawn_burst(
                    self.player_pos + Vec3::new(0.0, 1.25, 0.0),
                    14,
                    [4.8, 3.2, 1.1, 0.90],
                    4.0,
                    0.06,
                );
            }
            CombatHitOutcome::Hit { .. } | CombatHitOutcome::Riposte { .. } => {
                self.hitstop_ticks = 3;
                self.shake_intensity = 0.24;
                self.shake_dir = (self.player_pos - src_pos).normalize_or(Vec3::Z);
                self.player_flash_timer = 0.22;
                self.player_hp_delay_timer = 0.45;
                self.audio
                    .trigger_sfx(ProceduralSfxKind::HitImpact, 0.90, 0.0);
                self.spawn_burst(
                    self.player_pos + Vec3::new(0.0, 1.2, 0.0),
                    20,
                    [3.8, 0.35, 0.25, 0.92],
                    4.5,
                    0.09,
                );
                if self.player_fighter.hp <= 0.0 && !self.player_dead {
                    self.trigger_player_death();
                }
            }
        }
    }

    fn trigger_boss_phase2(&mut self) {
        self.boss.phase = 2;
        self.boss.blade_ignited = true;
        self.boss.blade_glow = 1.0;
        self.boss.phase2_roar_timer = 1.8;
        self.boss.current_move = None;
        self.boss.pose_kind = CombatAnimPoseKind::Phase2Roar;
        self.boss.pose_t = 0.0;
        self.shake_intensity = 0.38;
        self.shake_dir = Vec3::Y;
        self.audio
            .trigger_sfx(ProceduralSfxKind::BossRoar, 1.0, 0.0);
        self.audio.set_tension(1.0);
        self.banner = Some(ActiveBanner {
            text: "ASHEN WARDEN, KINDLED".into(),
            color_rgba: [1.0, 0.80, 0.36, 1.0],
            age: 0.0,
            duration: 3.4,
        });
        self.shockwaves.push(ShockwaveVfx {
            center: self.boss.position,
            radius: 1.0,
            max_radius: 14.0,
            age: 0.0,
            duration: 0.95,
            emissive: [6.8, 3.0, 0.48],
        });
        self.spawn_burst(
            self.boss.position + Vec3::new(0.0, 2.2, 0.0),
            64,
            [5.8, 2.8, 0.55, 0.95],
            9.0,
            0.14,
        );
    }

    fn trigger_player_death(&mut self) {
        self.player_dead = true;
        self.respawn_timer = 2.8;
        self.player_pose_kind = CombatAnimPoseKind::Dead;
        self.player_pose_t = 0.0;
        self.camera_rig.clear_lock_on();

        let trace = self
            .bloodstain_recorder
            .finalize_trace(self.frame_index, "Tarnished");
        self.bloodstain = Some(DroppedBloodstain {
            position: self.player_pos,
            runes: self.runes,
            trace,
        });
        self.runes = 0;

        self.banner = Some(ActiveBanner {
            text: "YOU DIED".into(),
            color_rgba: [0.82, 0.14, 0.14, 1.0],
            age: 0.0,
            duration: 2.8,
        });
        self.audio
            .trigger_sfx(ProceduralSfxKind::StaggerBoom, 0.95, 0.0);
        self.audio.set_tension(0.05);
    }

    fn respawn_at_grace(&mut self) {
        self.player_dead = false;
        self.fog_gate_traversed = false;
        self.set_fog_gate_sealed(!self.boss.defeated);
        let gy = self.terrain.height_at(SPAWN_POS.x, SPAWN_POS.z);
        self.player_pos = Vec3::new(SPAWN_POS.x, gy, SPAWN_POS.z);
        self.player_world_pos = self.player_pos.as_dvec3();
        self.player_vy = 0.0;
        self.player_grounded = true;
        self.rebuild_local_physics_heightfield(self.player_world_pos.x, self.player_world_pos.z);
        if let Some(ch) = self.player_character {
            let _ = self
                .physics
                .set_character_position(ch, self.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
        }
        self.player_yaw = 0.0;
        self.player_speed = 0.0;
        self.player_flash_timer = 0.0;
        self.player_pose_kind = CombatAnimPoseKind::Idle;
        self.player_pose_t = 0.0;
        self.camera_rig.clear_lock_on();
        self.camera_rig.yaw = PI;
        self.camera_rig.pitch = -0.14;
        self.camera_rig.current_distance = self.camera_rig.desired_distance;
        self.player_fighter.restore_at_grace();
        self.player_hp_delayed = self.player_fighter.max_hp;
        self.flasks = self.max_flasks;
        self.boss.engaged = false;
        self.boss.position = self.boss.spawn_pos;
        if !self.boss.defeated {
            self.boss.fighter.restore_at_grace();
            self.boss.hp_delayed = self.boss.fighter.max_hp;
            self.boss.phase = 1;
            self.boss.blade_ignited = false;
            self.boss.blade_glow = 0.0;
            self.boss.current_move = None;
            self.boss.pose_kind = CombatAnimPoseKind::Idle;
            self.boss.pose_t = 0.0;
            self.phase2_sky_blend = 0.0;
        }
        self.reset_anim_state();
        let p_pose = self.eval_player_pose();
        let p_root = character_root(Vec3::ZERO, self.player_yaw, 1.0, &p_pose);
        self.player_cape.reset(&p_pose, p_root, self.player_yaw);
        if !self.boss.defeated {
            let b_pose = self.eval_boss_pose();
            let b_root = character_root(Vec3::ZERO, self.boss.yaw, BOSS_SCALE, &b_pose);
            self.boss.cape.reset(&b_pose, b_root, self.boss.yaw);
        }
        self.respawn_sentinels();
        self.bloodstain_recorder.clear();
        self.audio.set_tension(0.12);
    }

    fn respawn_sentinels(&mut self) {
        let idle = evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
        for s in &mut self.sentinels {
            s.alive = true;
            s.position = s.spawn_pos;
            s.fighter.restore_at_grace();
            s.pose_kind = CombatAnimPoseKind::Idle;
            s.pose_t = 0.0;
            s.death_timer = 0.0;
            let s_root = character_root(Vec3::ZERO, s.yaw, s.scale, &idle);
            s.cape.reset(&idle, s_root, s.yaw);
        }
    }

    /// Attempts a 3x-damage Critical Riposte (`[LMB]` or `[E]`) near a stance-broken
    /// Ashen Warden or Pale Bridge Captain.
    fn try_critical_riposte(&mut self) -> bool {
        let base_crit = self.equipped_weapon.light_move().base_damage * 3.0;
        // 1. Stance-broken Ashen Warden boss.
        if !self.boss.defeated
            && self.boss.fighter.is_stance_broken()
            && self.player_pos.distance(self.boss.position) <= 4.4
        {
            self.player_fighter.action = CombatAction::Riposte;
            self.player_fighter.action_tick = 0;
            self.player_fighter.action_duration = 28;
            self.player_pose_kind = CombatAnimPoseKind::Riposte;
            self.player_pose_t = 0.0;
            self.player_yaw = yaw_facing(self.player_pos, self.boss.position);
            self.boss.fighter.hp = (self.boss.fighter.hp - base_crit).max(0.0);
            self.boss.fighter.stance = self.boss.fighter.max_stance;
            self.boss.fighter.action = CombatAction::Idle;
            self.hitstop_ticks = 6;
            self.riposte_zoom_timer = 0.55;
            self.shake_intensity = 0.36;
            self.shake_dir = (self.boss.position - self.player_pos).normalize_or(Vec3::NEG_Z);
            self.spawn_burst(
                self.boss.position + Vec3::new(0.0, 2.1, 0.0),
                48,
                [6.8, 5.2, 1.4, 1.0],
                7.6,
                0.12,
            );
            self.audio
                .trigger_sfx(ProceduralSfxKind::ParryChime, 1.0, 0.0);
            self.audio
                .trigger_sfx(ProceduralSfxKind::StaggerBoom, 0.95, 0.0);
            self.banner = Some(ActiveBanner {
                text: "CRITICAL RIPOSTE".into(),
                color_rgba: [1.0, 0.88, 0.42, 1.0],
                age: 0.0,
                duration: 1.8,
            });
            self.on_enemy_hit_boss(CombatHitOutcome::Riposte { damage: base_crit });
            return true;
        }
        // 2. Stance-broken Pale Bridge Captain mini-boss.
        let mut cap_riposte: Option<(usize, Vec3, bool, u64)> = None;
        for (idx, s) in self.sentinels.iter_mut().enumerate() {
            if s.alive
                && s.is_captain
                && s.fighter.is_stance_broken()
                && self.player_pos.distance(s.position) <= 3.6
            {
                s.fighter.hp = (s.fighter.hp - base_crit).max(0.0);
                s.fighter.stance = s.fighter.max_stance;
                s.fighter.action = CombatAction::Idle;
                s.flash_timer = 0.24;
                let died = s.fighter.hp <= 0.0;
                if died {
                    s.alive = false;
                    s.pose_kind = CombatAnimPoseKind::Dead;
                    s.pose_t = 0.0;
                }
                cap_riposte = Some((idx, s.position, died, s.runes_reward));
                break;
            }
        }
        if let Some((_idx, pos, died, reward)) = cap_riposte {
            self.player_fighter.action = CombatAction::Riposte;
            self.player_fighter.action_tick = 0;
            self.player_fighter.action_duration = 28;
            self.player_pose_kind = CombatAnimPoseKind::Riposte;
            self.player_pose_t = 0.0;
            self.player_yaw = yaw_facing(self.player_pos, pos);
            self.hitstop_ticks = 6;
            self.riposte_zoom_timer = 0.55;
            self.shake_intensity = 0.32;
            self.shake_dir = (pos - self.player_pos).normalize_or(Vec3::NEG_Z);
            self.spawn_burst(
                pos + Vec3::new(0.0, 1.6, 0.0),
                44,
                [6.8, 5.2, 1.4, 1.0],
                7.2,
                0.11,
            );
            self.audio
                .trigger_sfx(ProceduralSfxKind::ParryChime, 1.0, 0.0);
            self.audio
                .trigger_sfx(ProceduralSfxKind::StaggerBoom, 0.90, 0.0);
            self.banner = Some(ActiveBanner {
                text: if died {
                    "CAPTAIN FELLED".into()
                } else {
                    "CRITICAL RIPOSTE".into()
                },
                color_rgba: [1.0, 0.88, 0.42, 1.0],
                age: 0.0,
                duration: 2.0,
            });
            if died {
                self.runes = self.runes.saturating_add(reward);
            }
            return true;
        }
        false
    }

    fn try_interact(&mut self) -> bool {
        // 1. Riposte stance-broken boss or Pale Bridge Captain!
        if self.try_critical_riposte() {
            return true;
        }
        // 2. Zone 1 Floor Message Rune!
        if self.player_pos.distance(FLOOR_MESSAGE_POS) <= 2.6 {
            self.message_read = true;
            self.audio
                .trigger_sfx(ProceduralSfxKind::BeaconHum, 0.50, 0.0);
            self.banner = Some(ActiveBanner {
                text: "Try parry, then critical strike — Ahead, Golden Seed".into(),
                color_rgba: [1.0, 0.90, 0.62, 1.0],
                age: 0.0,
                duration: 3.8,
            });
            return true;
        }
        // 3. Zone 2 Golden Seed Chest!
        if !self.chest_opened && self.player_pos.distance(GOLDEN_CHEST_POS) <= 3.0 {
            self.chest_opened = true;
            self.max_flasks = 5;
            self.flasks = 5;
            self.runes = self.runes.saturating_add(3_500);
            self.audio
                .trigger_sfx(ProceduralSfxKind::HealChime, 0.95, 0.0);
            self.banner = Some(ActiveBanner {
                text: "GOLDEN SEED ACQUIRED".into(),
                color_rgba: [1.0, 0.88, 0.36, 1.0],
                age: 0.0,
                duration: 3.6,
            });
            let cy = self
                .terrain
                .height_at(GOLDEN_CHEST_POS.x, GOLDEN_CHEST_POS.z);
            self.spawn_burst(
                Vec3::new(GOLDEN_CHEST_POS.x, cy + 0.95, GOLDEN_CHEST_POS.z),
                48,
                [6.5, 4.8, 1.2, 0.98],
                5.4,
                0.11,
            );
            return true;
        }
        // 4. Site of Grace rest.
        if self.player_pos.distance(GRACE_POS) <= 3.2 {
            let _ = self.world_state.rest_at_grace(GRACE_ID);
            self.player_fighter.restore_at_grace();
            self.player_hp_delayed = self.player_fighter.max_hp;
            self.flasks = self.max_flasks;
            self.rest_timer = 1.6;
            self.respawn_sentinels();
            self.audio
                .trigger_sfx(ProceduralSfxKind::BeaconHum, 0.85, 0.0);
            self.banner = Some(ActiveBanner {
                text: "GRACE DISCOVERED".into(),
                color_rgba: [1.0, 0.84, 0.44, 1.0],
                age: 0.0,
                duration: 2.4,
            });
            self.spawn_burst(
                GRACE_POS
                    + Vec3::new(
                        0.0,
                        self.terrain.height_at(GRACE_POS.x, GRACE_POS.z) + 1.0,
                        0.0,
                    ),
                32,
                [5.0, 3.4, 0.9, 0.95],
                3.2,
                0.10,
            );
            return true;
        }
        // 3. Traverse Golden Fog Gate into cathedral.
        if self.fog_gate_active
            && !self.fog_gate_traversed
            && self.player_pos.distance(FOG_GATE_POS) <= 4.6
        {
            self.player_pos.z = FOG_GATE_POS.z - 3.2;
            self.player_pos.y = self.terrain.height_at(self.player_pos.x, self.player_pos.z);
            self.fog_gate_traversed = true;
            self.audio
                .trigger_sfx(ProceduralSfxKind::FogTraverse, 0.80, 0.0);
            return true;
        }
        // 4. Touch Bloodstain ghost replay + retrieve lost Runes!
        if let Some(bs) = self.bloodstain.take() {
            if self.player_pos.distance(bs.position) <= 2.8 {
                self.runes = self.runes.saturating_add(bs.runes);
                let mut gp = BloodstainPlayer::new(bs.trace);
                gp.set_looping(false);
                self.ghost_player = Some(gp);
                self.audio
                    .trigger_sfx(ProceduralSfxKind::HealChime, 0.55, 0.0);
                self.banner = Some(ActiveBanner {
                    text: "RUNES RETRIEVED".into(),
                    color_rgba: [1.0, 0.82, 0.42, 1.0],
                    age: 0.0,
                    duration: 2.0,
                });
                return true;
            }
            self.bloodstain = Some(bs);
        }
        false
    }

    pub fn hot_reload_boss_script(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        let (src, label) = {
            let s = fs::read_to_string(&self.script_path)
                .unwrap_or_else(|_| FALLBACK_BOSS_AI.to_owned());
            (s, format!("Reloaded OK @ frame {}", self.frame_index))
        };
        #[cfg(target_arch = "wasm32")]
        let (src, label) = {
            self.script_toggle_v2 = !self.script_toggle_v2;
            if self.script_toggle_v2 {
                (
                    BOSS_AI_V2_SRC.to_owned(),
                    format!("Reloaded v2 (aggressive) @ frame {}", self.frame_index),
                )
            } else {
                (
                    BOSS_AI_V1_SRC.to_owned(),
                    format!("Reloaded v1 (measured) @ frame {}", self.frame_index),
                )
            }
        };
        match self.luau.reload_script(&self.script_id, &src) {
            Ok(()) => {
                self.hot_reload.record_success(
                    BOSS_SCRIPT_ID,
                    HotReloadKind::Script,
                    self.frame_index,
                );
                self.script_status = label;
                self.studio.script_status = self.script_status.clone();
            }
            Err(err) => {
                self.hot_reload.record_error(
                    BOSS_SCRIPT_ID,
                    HotReloadKind::Script,
                    self.frame_index,
                    err.to_string(),
                );
                self.script_status = format!("Reload error: {err}");
                self.studio.script_status = self.script_status.clone();
            }
        }
    }

    fn set_mood(&mut self, idx: usize) {
        self.target_mood_idx = idx % MOOD_LIST.len();
        self.studio.mood_index = self.target_mood_idx;
        let (mood, _, grading) = MOOD_LIST[self.target_mood_idx];
        let atm = AtmosphereParams::from_mood(mood);
        self.studio.fog_density = atm.fog_density;
        self.active_grading = grading;
    }

    fn save_game(&mut self) {
        let Ok(world_json) = self.world_state.serialize() else {
            return;
        };
        let payload = serde_json::json!({
            "world_json": world_json,
            "player_pos": self.player_pos.to_array(),
            "player_hp": self.player_fighter.hp,
            "flasks": self.flasks,
            "max_flasks": self.max_flasks,
            "chest_opened": self.chest_opened,
            "runes": self.runes,
            "boss_hp": self.boss.fighter.hp,
            "boss_phase": self.boss.phase,
            "boss_defeated": self.boss.defeated,
        });
        if let Ok(json) = serde_json::to_string(&payload)
            && self
                .save_manager
                .save_raw(SaveSlotId::Slot1, "Ashen Gate", self.frame_index, &json)
                .is_ok()
        {
            self.banner = Some(ActiveBanner {
                text: "PROGRESS SAVED".into(),
                color_rgba: [0.88, 0.78, 0.52, 1.0],
                age: 0.0,
                duration: 1.5,
            });
        }
    }

    fn load_game(&mut self) {
        let Ok((_meta, payload_json)) = self.save_manager.load_raw(SaveSlotId::Slot1) else {
            return;
        };
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&payload_json) else {
            return;
        };
        if let Some(ws_str) = payload.get("world_json").and_then(|v| v.as_str())
            && let Ok(ws) = WorldStateManager::deserialize(ws_str)
        {
            self.world_state = ws;
        }
        if let Some(arr) = payload.get("player_pos").and_then(|v| v.as_array())
            && arr.len() == 3
        {
            let x = arr[0].as_f64().unwrap_or(f64::from(SPAWN_POS.x)) as f32;
            let y = arr[1].as_f64().unwrap_or(f64::from(self.player_pos.y)) as f32;
            let z = arr[2].as_f64().unwrap_or(f64::from(SPAWN_POS.z)) as f32;
            self.player_pos = Vec3::new(x, y, z);
        }
        if let Some(hp) = payload.get("player_hp").and_then(|v| v.as_f64()) {
            self.player_fighter.hp = (hp as f32).clamp(1.0, self.player_fighter.max_hp);
            self.player_hp_delayed = self.player_fighter.hp;
        }
        if let Some(fl) = payload.get("flasks").and_then(|v| v.as_u64()) {
            self.flasks = fl as u32;
        }
        if let Some(mfl) = payload.get("max_flasks").and_then(|v| v.as_u64()) {
            self.max_flasks = (mfl as u32).max(3);
        }
        if let Some(opened) = payload.get("chest_opened").and_then(|v| v.as_bool()) {
            self.chest_opened = opened;
            self.chest_lid_open_t = if opened { 1.0 } else { 0.0 };
        }
        if let Some(rn) = payload.get("runes").and_then(|v| v.as_u64()) {
            self.runes = rn;
        }
        if let Some(bhp) = payload.get("boss_hp").and_then(|v| v.as_f64()) {
            self.boss.fighter.hp = (bhp as f32).clamp(0.0, self.boss.fighter.max_hp);
            self.boss.hp_delayed = self.boss.fighter.hp;
        }
        if let Some(bp) = payload.get("boss_phase").and_then(|v| v.as_u64()) {
            self.boss.phase = bp as u32;
            self.boss.blade_ignited = self.boss.phase >= 2;
        }
        if let Some(bd) = payload.get("boss_defeated").and_then(|v| v.as_bool()) {
            self.boss.defeated = bd;
            self.fog_gate_active = !bd;
        }
        self.banner = Some(ActiveBanner {
            text: "SAVE RESTORED".into(),
            color_rgba: [0.88, 0.78, 0.52, 1.0],
            age: 0.0,
            duration: 1.5,
        });
    }

    fn reset_encounter(&mut self) {
        self.boss.defeated = false;
        self.boss.engaged = false;
        self.boss.phase = 1;
        self.boss.blade_ignited = false;
        self.boss.blade_glow = 0.0;
        self.boss.fighter.restore_at_grace();
        self.boss.hp_delayed = self.boss.fighter.max_hp;
        self.set_fog_gate_sealed(true);
        self.fog_gate_traversed = false;
        self.phase2_sky_blend = 0.0;
        self.respawn_at_grace();
    }

    fn resolve_movement_bounds(&mut self, mut pos: Vec3, radius: f32, is_player: bool) -> Vec3 {
        // Keep arena fight bounded inside cathedral walls once engaged.
        if (is_player && self.fog_gate_traversed && !self.boss.defeated) || !is_player {
            let rel = Vec3::new(pos.x - ARENA_CENTER.x, 0.0, pos.z - ARENA_CENTER.z);
            let max_r = ARENA_RADIUS - 1.6;
            if rel.length() > max_r {
                let clamped = rel.normalize() * max_r;
                pos.x = ARENA_CENTER.x + clamped.x;
                pos.z = ARENA_CENTER.z + clamped.z;
            }
        } else if is_player {
            // Outside active boss fight, allow seamless walking across the entire 604 km^2 world!
            let edge = (WORLD_HALF_SPAN_M - 160.0) as f32;
            pos.x = pos.x.clamp(-edge, edge);
            pos.z = pos.z.clamp(-edge, edge);
        }
        // Drive player through real physics character controller with anti-sink recovery.
        if is_player && let Some(ch) = self.player_character {
            let delta = pos - self.player_pos;
            if delta.length_squared() > 1e-8 && delta.is_finite() {
                let desc = CharacterMoveDesc {
                    displacement: [delta.x, -0.65, delta.z],
                    half_height: 0.52,
                    radius: 0.38,
                    max_slope_deg: 52.0,
                    step_height: 0.55,
                    dt: FIXED_STEP_DT,
                };
                if let Ok(res) = self.physics.move_character(ch, &desc) {
                    pos.x = res.position[0] as f32;
                    pos.y = (res.position[1] - 0.9) as f32;
                    pos.z = res.position[2] as f32;
                    self.player_grounded = res.is_grounded();
                }
            }
        }
        for obs in &self.obstacles {
            let dx = pos.x - obs.x;
            let dz = pos.z - obs.z;
            let min_d = obs.radius + radius;
            let dist_sq = dx * dx + dz * dz;
            if dist_sq < min_d * min_d && dist_sq > 1e-6 {
                let dist = dist_sq.sqrt();
                pos.x = obs.x + dx / dist * min_d;
                pos.z = obs.z + dz / dist * min_d;
            }
        }
        // Respect sealed Fog Gate box when not yet traversed.
        if is_player
            && self.fog_gate_active
            && !self.fog_gate_traversed
            && pos.z < FOG_GATE_POS.z + 0.9
            && pos.x.abs() < 4.8
        {
            pos.z = FOG_GATE_POS.z + 0.9;
        }
        // Guarantee character stands cleanly on the exact rendered Ring-0 triangle surface
        // (zero sinking and zero downhill floating inside the sanctuary).
        let tri_y = self.sample_rendered_ground_y(f64::from(pos.x), f64::from(pos.z)) as f32;
        if is_player {
            pos.y = tri_y + 0.02;
            self.player_vy = 0.0;
            self.player_grounded = true;
        } else if pos.y < tri_y {
            pos.y = tri_y;
        }
        if is_player {
            self.player_world_pos = pos.as_dvec3();
            if let Some(ch) = self.player_character {
                let _ = self
                    .physics
                    .set_character_position(ch, self.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
            }
        }
        pos
    }

    fn build_lock_on_candidates(&self) -> Vec<LockOnTarget> {
        let mut out = Vec::new();
        if !self.boss.defeated && self.boss.engaged {
            out.push(LockOnTarget {
                id: BOSS_LOCK_ID,
                position: self.boss.position.as_dvec3(),
                height_m: 4.2,
            });
        }
        for s in &self.sentinels {
            if s.alive {
                out.push(LockOnTarget {
                    id: s.lock_id,
                    position: s.position.as_dvec3(),
                    height_m: 1.9,
                });
            }
        }
        out
    }

    fn lookup_target_pos(&self, lock_id: u64) -> Option<Vec3> {
        if lock_id == BOSS_LOCK_ID && !self.boss.defeated {
            return Some(self.boss.position);
        }
        self.sentinels
            .iter()
            .find(|s| s.alive && s.lock_id == lock_id)
            .map(|s| s.position)
    }

    /// Returns `true` when `(wx, y, wz)` lies on or immediately above one of the
    /// three Great Rift Viaduct decks (`y_top ~= 42.5 m`).
    fn is_above_viaduct_deck(wx: f64, wz: f64, y: f64) -> bool {
        if !(34.0..=46.0).contains(&y) {
            return false;
        }
        for lm in &MACRO_LANDMARKS {
            if lm.kind != LandmarkKind::GreatViaduct {
                continue;
            }
            let dx = wx - lm.xz[0];
            let dz = wz - lm.xz[1];
            let (sin_y, cos_y) = f64::from(lm.yaw_rad).sin_cos();
            let lx = dx * cos_y - dz * sin_y;
            let lz = dx * sin_y + dz * cos_y;
            if lx.abs() <= 12.0 && lz.abs() <= 282.0 {
                return true;
            }
        }
        false
    }

    fn sync_physics_bodies(&mut self) {
        let _ = self.physics.set_kinematic_target(
            self.player_body,
            self.player_world_pos + DVec3::new(0.0, 0.9, 0.0),
            Quat::from_rotation_y(self.player_yaw),
        );
        let _ = self.physics.set_kinematic_target(
            self.boss.body,
            self.boss.position.as_dvec3() + DVec3::new(0.0, 1.8, 0.0),
            Quat::from_rotation_y(self.boss.yaw),
        );
        for s in &self.sentinels {
            let _ = self.physics.set_kinematic_target(
                s.body,
                s.position.as_dvec3() + DVec3::new(0.0, 0.9, 0.0),
                Quat::from_rotation_y(s.yaw),
            );
        }
    }

    fn update_delayed_bar_player(&mut self, dt: f32) {
        if self.player_hp_delayed > self.player_fighter.hp {
            if self.player_hp_delay_timer > 0.0 {
                self.player_hp_delay_timer -= dt;
            } else {
                self.player_hp_delayed =
                    (self.player_hp_delayed - 180.0 * dt).max(self.player_fighter.hp);
            }
        } else {
            self.player_hp_delayed = self.player_fighter.hp;
        }
    }

    fn update_delayed_bar_boss(&mut self, dt: f32) {
        if self.boss.hp_delayed > self.boss.fighter.hp {
            if self.boss.hp_delay_timer > 0.0 {
                self.boss.hp_delay_timer -= dt;
            } else {
                self.boss.hp_delayed =
                    (self.boss.hp_delayed - 420.0 * dt).max(self.boss.fighter.hp);
            }
        } else {
            self.boss.hp_delayed = self.boss.fighter.hp;
        }
    }

    fn update_context_prompt(&mut self) {
        let captain_riposte_ready = self.sentinels.iter().any(|s| {
            s.alive
                && s.is_captain
                && s.fighter.is_stance_broken()
                && self.player_pos.distance(s.position) <= 3.6
        });
        if (!self.boss.defeated
            && self.boss.fighter.is_stance_broken()
            && self.player_pos.distance(self.boss.position) <= 4.4)
            || captain_riposte_ready
        {
            self.prompt_text = Some("[LMB] Critical Riposte".into());
        } else if self.player_pos.distance(FLOOR_MESSAGE_POS) <= 2.6 {
            self.prompt_text = Some("[E] Read Message".into());
        } else if !self.chest_opened && self.player_pos.distance(GOLDEN_CHEST_POS) <= 3.0 {
            self.prompt_text = Some("[E] Open Golden Seed Chest".into());
        } else if self.player_pos.distance(GRACE_POS) <= 3.2 {
            self.prompt_text = Some("[E] Rest at Site of Grace".into());
        } else if self.fog_gate_active
            && !self.fog_gate_traversed
            && self.player_pos.distance(FOG_GATE_POS) <= 4.6
        {
            self.prompt_text = Some("[E] Traverse the Mist".into());
        } else if let Some(bs) = &self.bloodstain {
            if self.player_pos.distance(bs.position) <= 2.8 {
                self.prompt_text = Some(format!("[E] Recover {} Runes", bs.runes));
            } else {
                self.prompt_text = None;
            }
        } else {
            self.prompt_text = None;
        }
    }

    fn update_status_badges(&mut self) {
        self.pending_status_badges.clear();
        self.pending_status_badges
            .push(self.equipped_weapon.short_label().to_owned());
        self.pending_status_badges
            .push(format!("PHYS: {}", self.physics.backend_label()));
        if self.player_fighter.is_invulnerable() {
            self.pending_status_badges.push("I-FRAMES".into());
        }
        if self.player_fighter.is_parry_active() {
            self.pending_status_badges.push("PARRY".into());
        }
        if self.player_fighter.guard_counter_window_ticks > 0 {
            self.pending_status_badges.push("GUARD COUNTER".into());
        }
        if self.boss.phase == 2 && !self.boss.defeated {
            self.pending_status_badges.push("KINDLED".into());
        }
    }

    fn seed_ambient_embers(&mut self) {
        for i in 0..84 {
            let f = i as f32 / 84.0;
            let x = (self.rng.next_f32() - 0.5) * 44.0;
            let z = 26.0 - f * 62.0;
            let y = self.terrain.height_at(x, z) + 0.6 + self.rng.next_f32() * 9.5;
            self.particles.push(SimParticle {
                pos: Vec3::new(x, y, z),
                vel: Vec3::new(0.25, 0.35 + self.rng.next_f32() * 0.45, -0.15),
                size: 0.045 + self.rng.next_f32() * 0.09,
                color: [3.2, 1.95, 0.58, 0.72],
                additive: true,
                softness: 2.2,
                rotation: self.rng.next_f32() * TAU,
                spin: 0.4,
                age: self.rng.next_f32() * 4.0,
                life: 5.5 + self.rng.next_f32() * 3.0,
                gravity: 0.0,
            });
        }
    }

    fn spawn_brazier_fire_particles(&mut self, spots: &[(f32, f32)]) {
        for &(bx, bz) in spots {
            let by = self.terrain.height_at(bx, bz);
            for i in 0..8_usize {
                let f = i as f32 / 8.0;
                let a = f * 17.0 + bx * 0.7;
                let r = 0.06 + (1.0 - f) * 0.14;
                let hot = i < 3;
                self.particles.push(SimParticle {
                    pos: Vec3::new(bx + a.cos() * r, by + 1.58 + f * 0.92, bz + a.sin() * r),
                    vel: Vec3::new(0.0, 0.85, 0.0),
                    size: if hot {
                        0.16 - f * 0.06
                    } else {
                        0.08 + (1.0 - f) * 0.05
                    },
                    color: if hot {
                        [3.8, 1.85, 0.35, 0.85]
                    } else {
                        [2.4, 0.82, 0.14, 0.65]
                    },
                    additive: true,
                    softness: 1.9,
                    rotation: a,
                    spin: 0.9,
                    age: 0.0,
                    life: 1.4,
                    gravity: 0.0,
                });
            }
        }
    }

    fn emit_ambient_motes(&mut self) {
        if self.particles.len() > 260 {
            return;
        }
        if self.rng.next_f32() < 0.35 {
            let gy = self.terrain.height_at(GRACE_POS.x, GRACE_POS.z);
            self.particles.push(SimParticle {
                pos: Vec3::new(
                    GRACE_POS.x + (self.rng.next_f32() - 0.5) * 0.9,
                    gy + 0.65,
                    GRACE_POS.z + (self.rng.next_f32() - 0.5) * 0.9,
                ),
                vel: Vec3::new(
                    (self.rng.next_f32() - 0.5) * 0.35,
                    0.95 + self.rng.next_f32() * 0.6,
                    (self.rng.next_f32() - 0.5) * 0.35,
                ),
                size: 0.05 + self.rng.next_f32() * 0.04,
                color: [4.2, 2.7, 0.75, 0.85],
                additive: true,
                softness: 2.1,
                rotation: self.rng.next_f32() * TAU,
                spin: 0.6,
                age: 0.0,
                life: 2.4,
                gravity: 0.0,
            });
        }
        if self.boss.blade_ignited && !self.boss.defeated && self.rng.next_f32() < 0.75 {
            self.particles.push(SimParticle {
                pos: self.boss.position
                    + Vec3::new(
                        (self.rng.next_f32() - 0.5) * 4.5,
                        0.4 + self.rng.next_f32() * 3.8,
                        (self.rng.next_f32() - 0.5) * 4.5,
                    ),
                vel: Vec3::new(
                    (self.rng.next_f32() - 0.5) * 1.1,
                    1.8 + self.rng.next_f32() * 1.6,
                    (self.rng.next_f32() - 0.5) * 1.1,
                ),
                size: 0.08 + self.rng.next_f32() * 0.07,
                color: [5.2, 2.4, 0.48, 0.88],
                additive: true,
                softness: 1.9,
                rotation: self.rng.next_f32() * TAU,
                spin: 1.4,
                age: 0.0,
                life: 1.6,
                gravity: 0.0,
            });
        }
    }

    fn spawn_burst(&mut self, center: Vec3, count: usize, color: [f32; 4], speed: f32, size: f32) {
        for _ in 0..count {
            let dir = Vec3::new(
                self.rng.next_f32() * 2.0 - 1.0,
                self.rng.next_f32() * 1.4 - 0.1,
                self.rng.next_f32() * 2.0 - 1.0,
            )
            .normalize_or(Vec3::Y);
            let spd = speed * (0.35 + self.rng.next_f32() * 0.85);
            self.particles.push(SimParticle {
                pos: center,
                vel: dir * spd,
                size: size * (0.7 + self.rng.next_f32() * 0.7),
                color,
                additive: true,
                softness: 1.8,
                rotation: self.rng.next_f32() * TAU,
                spin: (self.rng.next_f32() - 0.5) * 4.0,
                age: 0.0,
                life: 0.45 + self.rng.next_f32() * 0.55,
                gravity: -4.2,
            });
        }
    }

    fn spawn_dust_puff(&mut self, origin: Vec3, count: usize) {
        for _ in 0..count {
            self.particles.push(SimParticle {
                pos: origin
                    + Vec3::new(
                        (self.rng.next_f32() - 0.5) * 0.6,
                        0.18,
                        (self.rng.next_f32() - 0.5) * 0.6,
                    ),
                vel: Vec3::new(
                    (self.rng.next_f32() - 0.5) * 1.4,
                    0.5 + self.rng.next_f32() * 0.6,
                    (self.rng.next_f32() - 0.5) * 1.4,
                ),
                size: 0.24 + self.rng.next_f32() * 0.18,
                color: [0.42, 0.38, 0.32, 0.38],
                additive: false,
                softness: 1.3,
                rotation: self.rng.next_f32() * TAU,
                spin: 0.4,
                age: 0.0,
                life: 0.65,
                gravity: -0.6,
            });
        }
    }

    fn spawn_slash_arc(
        &mut self,
        origin: Vec3,
        yaw: f32,
        scale: f32,
        tilt: f32,
        emissive: [f32; 3],
    ) {
        self.slash_arcs.push(SlashArcVfx {
            origin: origin + Vec3::new(0.0, 1.15, 0.0),
            yaw,
            scale,
            tilt,
            tint: [1.0, 0.88, 0.48, 0.90],
            emissive,
            age: 0.0,
            duration: 0.24,
        });
    }

    fn update_particles_and_vfx(&mut self, dt: f32) {
        for p in &mut self.particles {
            p.age += dt;
            p.vel.y += p.gravity * dt;
            p.pos += p.vel * dt;
            p.rotation += p.spin * dt;
        }
        self.particles.retain(|p| p.age < p.life);
        for arc in &mut self.slash_arcs {
            arc.age += dt;
        }
        self.slash_arcs.retain(|a| a.age < a.duration);
        for sw in &mut self.shockwaves {
            sw.age += dt;
            let t = (sw.age / sw.duration.max(0.01)).clamp(0.0, 1.0);
            sw.radius = sw.max_radius * (1.0 - (1.0 - t) * (1.0 - t));
        }
        self.shockwaves.retain(|s| s.age < s.duration);
        self.player_trail.tick(dt);
        self.boss.weapon_trail.tick(dt);
    }

    /// Exports current live particles into GPU billboard descriptors.
    pub fn gpu_particles(&self) -> Vec<ParticleGpu> {
        self.particles
            .iter()
            .map(|p| {
                let life_t = (p.age / p.life.max(0.01)).clamp(0.0, 1.0);
                let fade = (1.0 - life_t) * (life_t * 6.0).min(1.0);
                ParticleGpu {
                    position: p.pos,
                    size: p.size * (1.0 + life_t * 0.25),
                    color: [p.color[0], p.color[1], p.color[2], p.color[3] * fade],
                    additive: p.additive,
                    softness: p.softness,
                    rotation: p.rotation,
                }
            })
            .collect()
    }
}

fn compute_weapon_segment_world(
    world_pos: Vec3,
    yaw: f32,
    scale: f32,
    pose: &HumanoidPose,
    blade_base_y: f32,
    blade_tip_y: f32,
) -> (Vec3, Vec3) {
    let root = Mat4::from_scale_rotation_translation(
        Vec3::splat(scale),
        Quat::from_rotation_y(yaw),
        world_pos + pose.root_offset * scale,
    );
    let weapon_mat = root * pose.weapon_socket;
    (
        weapon_mat.transform_point3(Vec3::new(0.0, blade_base_y, 0.0)),
        weapon_mat.transform_point3(Vec3::new(0.0, blade_tip_y, 0.0)),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve_boss_script_path() -> PathBuf {
    let direct = PathBuf::from("samples/souls-sandbox/scripts/boss_ai.luau");
    if direct.exists() {
        return direct;
    }
    let rel = PathBuf::from("scripts/boss_ai.luau");
    if rel.exists() {
        return rel;
    }
    direct
}

#[cfg(target_arch = "wasm32")]
const BOSS_AI_V1_SRC: &str = include_str!("../../scripts/boss_ai.luau");

#[cfg(target_arch = "wasm32")]
const BOSS_AI_V2_SRC: &str = r#"--!strict
-- PlayPilot Souls Sandbox Boss AI (v2: Aggressive Warden)
local REVISION: number = 2
local PHASE_TWO_THRESHOLD: number = 0.60

local phase: number = 1
local last_event: string = "none"
local hold_ticks: number = 0
local last_intent: string = "idle"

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
	if hp_ratio <= PHASE_TWO_THRESHOLD and phase < 2 then
		phase = 2
		host.emit_event("boss_phase_change", 2)
		host.log("info", "boss entered phase 2 (aggressive)")
	end
	if event_name == "heal" then
		last_event = "heal"
		hold_ticks = 12
		last_intent = "punish_lunge"
		return format_state(last_intent, hold_ticks, "heal_punish")
	elseif event_name == "roll" then
		last_event = "roll"
		hold_ticks = 20
		last_intent = "roll_catch_hold"
		return format_state(last_intent, hold_ticks, "roll_catch")
	end
	if distance <= 3.5 then
		last_intent = "delayed_double_cleave"
		hold_ticks = 22
	elseif distance <= 7.8 then
		last_intent = "sweeping_thrust"
		hold_ticks = 18
	else
		last_intent = "closing_leap"
		hold_ticks = 14
	end
	return format_state(last_intent, hold_ticks, last_event)
end

return { decide = decide }
"#;

#[cfg(not(feature = "headless-cook"))]
fn eval_web_boss_decision(
    dist: f32,
    hp_ratio: f32,
    event_name: Option<&str>,
    current_phase: u32,
    aggressive_v2: bool,
) -> (String, &'static str, u32, u32, bool) {
    let rev = if aggressive_v2 { 2 } else { 1 };
    let style = if aggressive_v2 {
        "aggressive"
    } else {
        "measured"
    };
    let enter_p2 = hp_ratio <= 0.50 && current_phase < 2;
    let phase = if aggressive_v2 || hp_ratio <= 0.50 {
        2
    } else {
        current_phase
    };
    let (intent, hold_ticks, react) = if aggressive_v2 {
        match event_name {
            Some("heal") => ("sprint_impale", 8, "heal_punish"),
            Some("roll") => ("delayed_spin_catch", 14, "roll_catch"),
            _ if dist <= 3.5 => ("relentless_flurry", 12, "none"),
            _ => ("gap_close_slam", 10, "none"),
        }
    } else {
        match event_name {
            Some("heal") => (
                "punish_lunge",
                if phase == 2 { 14 } else { 18 },
                "heal_punish",
            ),
            Some("roll") => (
                "roll_catch_hold",
                if phase == 2 { 26 } else { 32 },
                "roll_catch",
            ),
            _ if dist <= 3.2 && phase == 2 => ("delayed_double_cleave", 30, "none"),
            _ if dist <= 3.2 => ("delayed_cleave", 36, "none"),
            _ if dist <= 7.5 && phase == 2 => ("sweeping_thrust", 24, "none"),
            _ if dist <= 7.5 => ("stepping_slash", 28, "none"),
            _ => ("closing_leap", 18, "none"),
        }
    };
    let line = format!(
        "rev={rev};style={style};phase={phase};intent={intent};hold_ticks={hold_ticks};react={react}"
    );
    (line, intent, hold_ticks, rev, enter_p2)
}

#[cfg(feature = "headless-cook")]
fn parse_kv<'a>(state: &'a str, key: &str) -> Option<&'a str> {
    for part in state.split(';') {
        if let Some((k, v)) = part.split_once('=')
            && k == key
        {
            return Some(v);
        }
    }
    None
}

const FALLBACK_BOSS_AI: &str = r#"--!strict
local function decide(distance: number, hp_ratio: number, event_name: string?): string
    if hp_ratio <= 0.5 then
        host.emit_event("boss_phase_change", 2)
    end
    if distance <= 3.5 then
        return "rev=1;phase=1;intent=delayed_cleave;hold_ticks=34"
    end
    return "rev=1;phase=1;intent=stepping_slash;hold_ticks=26"
end
return { decide = decide }
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use pp_world::TerrainConfig;

    fn make_headless_state() -> EngineResult<AshenGameState> {
        let terrain = HeightmapTerrain::generate(TerrainConfig {
            width: 33,
            depth: 33,
            cell_size: 4.0,
            seed: 42,
            base_height: 0.0,
            amplitude: 2.0,
            frequency: 0.04,
            octaves: 2,
            ridge_weight: 0.2,
            flat_center_radius: 28.0,
            flat_blend_radius: 40.0,
        })?;
        AshenGameState::new(terrain, Vec::new(), false, 0)
    }

    #[test]
    fn respawn_at_grace_resets_camera_and_avoids_flame() -> EngineResult<()> {
        let mut state = make_headless_state()?;
        state.setup_editor_shot();
        assert!(state.fog_gate_traversed);
        // Simulate arbitrary lock-on camera yaw pointing across the grace site.
        state.camera_rig.yaw = 0.0;
        state.camera_rig.pitch = 0.05;
        state.player_dead = true;
        state.respawn_timer = 0.01;
        let idle = LiveFrameInput::default();
        for _ in 0..60 {
            state.update_frame(FIXED_STEP_DT, &idle, 16.67);
        }
        assert!(!state.player_dead);
        assert!(!state.fog_gate_traversed);
        assert!(state.camera_rig.locked_target_id.is_none());
        assert!((state.camera_rig.yaw - PI).abs() < 1e-4);
        assert_eq!(state.player_flash_timer, 0.0);
        assert!(
            (state.player_pos.x - SPAWN_POS.x).abs() < 1.0
                && (state.player_pos.z - SPAWN_POS.z).abs() < 1.0,
            "player {} drifted away from spawn {} after respawn",
            state.player_pos,
            SPAWN_POS
        );
        assert!(
            state.camera_pos.distance(FOG_GATE_POS) > 10.0,
            "camera {} remained near fog gate {} after respawn",
            state.camera_pos,
            FOG_GATE_POS
        );

        let grace_flame = Vec3::new(
            GRACE_POS.x,
            state.terrain.height_at(GRACE_POS.x, GRACE_POS.z) + 1.1,
            GRACE_POS.z,
        );
        assert!(
            state.camera_pos.distance(grace_flame) >= 1.4,
            "camera {} landed inside grace flame {}",
            state.camera_pos,
            grace_flame
        );
        Ok(())
    }

    #[test]
    fn anim_inertializer_foot_locker_and_gait_stay_finite() -> EngineResult<()> {
        let mut state = make_headless_state()?;
        let sequence = [
            (CombatAnimPoseKind::Idle, 0.0_f32),
            (CombatAnimPoseKind::Walk, 4.2),
            (CombatAnimPoseKind::Sprint, 6.6),
            (CombatAnimPoseKind::LightSlash, 0.0),
            (CombatAnimPoseKind::Idle, 0.0),
        ];
        for (kind, speed) in sequence {
            state.player_pose_kind = kind;
            state.player_speed = speed;
            let cps = gait_cycles_per_second(kind, speed);
            assert!(cps.is_finite() && cps >= 0.0);
            if matches!(kind, CombatAnimPoseKind::Walk | CombatAnimPoseKind::Sprint) {
                assert!(cps > 0.0);
            }
            for _ in 0..6 {
                state.player_pose_t =
                    (state.player_pose_t + FIXED_STEP_DT * cps.max(0.5)).rem_euclid(1.0);
                state.update_character_poses(FIXED_STEP_DT);
                let pose = state.eval_player_pose();
                assert!(pose.is_finite(), "non-finite pose for {kind:?}");
            }
        }
        assert!(state.eval_player_pose().is_finite());
        Ok(())
    }

    #[test]
    fn open_world_player_never_sinks_across_all_graces_and_slopes() -> EngineResult<()> {
        let mut state = make_headless_state()?;
        for wp in &GRACE_WAYPOINTS {
            assert!(state.teleport_to_grace(wp.id));
            let mode_input = LiveFrameInput {
                move_z: 1.0,
                sprint: true,
                ..Default::default()
            };
            for mode in [TravelMode::Foot, TravelMode::SpectralSteed] {
                state.travel_mode = mode;
                for _ in 0..30 {
                    state.update_frame(FIXED_STEP_DT, &mode_input, 16.67);
                    let tri_y = state.sample_rendered_ground_y(
                        state.player_world_pos.x,
                        state.player_world_pos.z,
                    );
                    let min_y = tri_y.max(RIVER_WATER_LEVEL_M + 0.6);
                    assert!(
                        state.player_world_pos.y >= min_y - 0.02,
                        "player sank at grace {} mode {:?}: y={} < ground={}",
                        wp.id,
                        mode,
                        state.player_world_pos.y,
                        min_y
                    );
                    assert!(state.eval_player_pose().is_finite());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn builtin_physics_wasd_never_floats_or_sinks_in_sanctuary_and_open_world() -> EngineResult<()>
    {
        let mut state = make_headless_state()?;
        // Mirror the WASM web-demo `BuiltinPhysicsWorld` backend and register matching colliders.
        let mut builtin = DemoPhysics::new_builtin();
        for obs in &state.obstacles {
            let py = state.terrain.height_at(obs.x, obs.z);
            let _ = builtin.add_static_cylinder(Vec3::new(obs.x, py, obs.z), obs.radius, 12.0);
        }
        for pc in &state.parapet_colliders {
            let _ = builtin.add_static_box(pc.center, pc.half_extents, pc.yaw);
        }
        for lm in &MACRO_LANDMARKS {
            if lm.kind == LandmarkKind::GreatViaduct {
                let deck_center = Vec3::new(lm.xz[0] as f32, 38.0, lm.xz[1] as f32);
                let _ =
                    builtin.add_static_box(deck_center, Vec3::new(11.0, 4.5, 280.0), lm.yaw_rad);
            }
        }
        let mut player_body_desc = PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            state.player_world_pos + DVec3::new(0.0, 0.9, 0.0),
            ColliderShapeDesc::capsule(0.55, 0.36),
        );
        player_body_desc.is_sensor = 1;
        state.player_body = builtin.create_body(&player_body_desc)?;
        state.boss.body = builtin.create_body(&PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            state.boss.position.as_dvec3() + DVec3::new(0.0, 1.8, 0.0),
            ColliderShapeDesc::capsule(1.15, 0.78),
        ))?;
        for s in &mut state.sentinels {
            s.body = builtin.create_body(&PhysicsBodyDesc::new(
                BodyKind::Kinematic,
                s.position.as_dvec3() + DVec3::new(0.0, 0.9, 0.0),
                ColliderShapeDesc::capsule(0.55, 0.42),
            ))?;
        }
        state.player_character = builtin
            .create_character(
                state.player_world_pos + DVec3::new(0.0, 0.9, 0.0),
                0.52,
                0.38,
            )
            .ok();
        state.fog_gate_collider = None;
        state.active_hf_collider = None;
        state.physics = builtin;

        state.setup_overview_shot();
        let walk = LiveFrameInput {
            move_z: 1.0,
            sprint: true,
            ..Default::default()
        };
        for tick in 0..120 {
            state.update_frame(FIXED_STEP_DT, &walk, 16.67);
            let gy =
                state.sample_rendered_ground_y(state.player_world_pos.x, state.player_world_pos.z);
            let min_y = gy.max(RIVER_WATER_LEVEL_M + 0.6);
            assert!(
                state.player_world_pos.y >= min_y - 0.03
                    && state.player_world_pos.y <= min_y + 0.25,
                "sanctuary tick {tick}: y={} out of [{}, {}]",
                state.player_world_pos.y,
                min_y - 0.03,
                min_y + 0.25
            );
        }

        // Test walking & riding across all 9 Sites of Grace under BuiltinPhysicsWorld.
        for wp in &GRACE_WAYPOINTS {
            assert!(state.teleport_to_grace(wp.id));
            for mode in [TravelMode::Foot, TravelMode::SpectralSteed] {
                state.travel_mode = mode;
                for tick in 0..45 {
                    state.update_frame(FIXED_STEP_DT, &walk, 16.67);
                    let gy = state.sample_rendered_ground_y(
                        state.player_world_pos.x,
                        state.player_world_pos.z,
                    );
                    let min_y = gy.max(RIVER_WATER_LEVEL_M + 0.6);
                    if AshenGameState::is_above_viaduct_deck(
                        state.player_world_pos.x,
                        state.player_world_pos.z,
                        state.player_world_pos.y,
                    ) {
                        continue;
                    }
                    assert!(
                        state.player_world_pos.y >= min_y - 0.03
                            && state.player_world_pos.y <= min_y + 0.25,
                        "grace {} mode {mode:?} tick {tick}: y={} out of [{}, {}]",
                        wp.id,
                        state.player_world_pos.y,
                        min_y - 0.03,
                        min_y + 0.25
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn overview_opens_physical_gate_without_disabling_normal_gate_sealing() -> EngineResult<()> {
        let mut state = make_headless_state()?;
        assert!(state.fog_gate_active);
        assert!(state.fog_gate_collider.is_some());
        state.setup_overview_shot();
        assert!(!state.fog_gate_active);
        assert!(state.fog_gate_collider.is_none());
        state.set_fog_gate_sealed(true);
        assert!(state.fog_gate_active);
        assert!(state.fog_gate_collider.is_some());
        Ok(())
    }

    #[test]
    fn open_world_roam_faces_movement_direction_and_keeps_cape_attached() -> EngineResult<()> {
        let mut state = make_headless_state()?;
        // 1. Walk/ride straight down the bridge past both 120 m roam boundary and 512 m origin-shift grid.
        state.setup_overview_shot();
        state.travel_mode = TravelMode::SpectralSteed;
        state.camera_rig.yaw = PI; // looking north (-Z)
        let start_y = state.sample_rendered_ground_y(0.0, 24.4);
        state.player_world_pos = DVec3::new(0.0, start_y + 0.02, 24.4);
        state.player_pos = state.player_world_pos.as_vec3();
        state.player_yaw = yaw_facing(Vec3::ZERO, Vec3::NEG_Z);
        if let Some(ch) = state.player_character {
            let _ = state
                .physics
                .set_character_position(ch, state.player_world_pos + DVec3::new(0.0, 0.9, 0.0));
        }
        let pose0 = state.eval_player_pose();
        let root0 = character_root(Vec3::ZERO, state.player_yaw, 1.0, &pose0);
        state.player_cape.reset(&pose0, root0, state.player_yaw);

        let expected_north = Vec3::NEG_Z;
        for tick in 0..780 {
            let walk_fwd = LiveFrameInput {
                move_z: 1.0,
                sprint: true,
                ..Default::default()
            };
            state.update_frame(FIXED_STEP_DT, &walk_fwd, 16.67);
            let facing = Quat::from_rotation_y(state.player_yaw) * Vec3::NEG_Z;
            assert!(
                facing.dot(expected_north) > 0.98,
                "tick {tick}: facing {facing:?} reversed from wish {expected_north:?} at {:?}",
                state.player_world_pos
            );
            let pose = state.eval_player_pose();
            let local_root = character_root(Vec3::ZERO, state.player_yaw, 1.0, &pose);
            let drift = state.player_cape.collar_max_drift(&pose, local_root);
            assert!(
                drift < 0.02,
                "tick {tick}: cape collar detached (drift={drift:.4}) at {:?}",
                state.player_world_pos
            );
            let bones = state.player_cape.bones(pose.root_offset, 0.06);
            assert!(bones.iter().all(|m| m.is_finite()));
        }
        assert!(
            state.player_world_pos.z < -550.0,
            "expected test to cross 512 m origin shift, ended at {:?}",
            state.player_world_pos
        );

        // 2. Teleport to distant Sites of Grace and test all 4 cardinal directions.
        for grace_id in ["grace_crownspire", "grace_duskcrag", "grace_canopy_root"] {
            assert!(state.teleport_to_grace(grace_id));
            let cam_fwd = Vec3::new(state.camera_rig.yaw.sin(), 0.0, state.camera_rig.yaw.cos());
            let initial_facing = Quat::from_rotation_y(state.player_yaw) * Vec3::NEG_Z;
            assert!(
                initial_facing.dot(cam_fwd) > 0.98,
                "grace {grace_id}: initial facing {initial_facing:?} != cam_fwd {cam_fwd:?}"
            );
            let cam_right = Vec3::new(-state.camera_rig.yaw.cos(), 0.0, state.camera_rig.yaw.sin());
            for mode in [TravelMode::Foot, TravelMode::SpectralSteed] {
                state.travel_mode = mode;
                for (mx, mz) in [(0.0, 1.0), (0.0, -1.0), (1.0, 0.0), (-1.0, 0.0)] {
                    let wish = (cam_fwd * mz + cam_right * mx).normalize();
                    let input = LiveFrameInput {
                        move_x: mx,
                        move_z: mz,
                        sprint: true,
                        ..Default::default()
                    };
                    state.update_frame(FIXED_STEP_DT, &input, 16.67);
                    let facing = Quat::from_rotation_y(state.player_yaw) * Vec3::NEG_Z;
                    assert!(
                        facing.dot(wish) > 0.98,
                        "grace {grace_id} mode {mode:?} input ({mx},{mz}): facing {facing:?} != wish {wish:?}"
                    );
                    let pose = state.eval_player_pose();
                    let local_root = character_root(Vec3::ZERO, state.player_yaw, 1.0, &pose);
                    let drift = state.player_cape.collar_max_drift(&pose, local_root);
                    assert!(
                        drift < 0.02,
                        "grace {grace_id} mode {mode:?}: cape collar drift {drift:.4}"
                    );
                }
            }
        }
        Ok(())
    }
}
