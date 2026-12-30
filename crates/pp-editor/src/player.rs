//! Standalone native GPU player (`playpilot run --windowed` / `--render-screenshot`)
//! and standalone windowed Studio editor (`playpilot edit <project_dir>`).
//!
//! Compiled strictly behind `--features native-player` so default workspace tests
//! and `wasm32-unknown-unknown` builds remain completely free of desktop GPU and
//! audio hardware requirements.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pp_assets::ResolverReport;
use pp_audio::{CpalAudioBackend, ProceduralSfxKind};
use pp_base::{DVec3, EngineError, EngineResult, FrameStats, Mat4, Vec3};
use pp_physics::FIXED_STEP_DT;
use pp_render::{
    AtmosphereParams, DebugLineBatch, EnvironmentMood, GpuCookedScene, GpuMeshId, GpuPakCache,
    GpuResourceUsage, GpuSceneRenderer, PbrMaterial, RenderCamera, SceneDrawItem, SceneFrameInput,
    SceneLightingParams, build_box_mesh,
};
use serde::{Deserialize, Serialize};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::egui_overlay::{EguiOverlayRenderer, GameHudFrame, StudioPanelState};
use crate::live_session::{LiveAudioCue, LiveLightingState, LiveProjectSession};
use crate::panels::{HotReloadKind, HotReloadMonitor, ProfilerHistory, RenderGraphInspector};
use crate::runtime::ProjectRunConfig;

const DEFAULT_WINDOW_WIDTH: u32 = 1280;
const DEFAULT_WINDOW_HEIGHT: u32 = 720;
const MIN_SCREENSHOT_DIM: u32 = 64;
const MAX_SCREENSHOT_DIM: u32 = 4096;
const STREAM_UPLOAD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FRAME_DELTA_SEC: f32 = 0.1;

/// Execution mode for the standalone native GPU player/editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    /// Clean runtime view (`playpilot run --windowed`); `F1` still toggles Studio overlay.
    Play,
    /// Full Studio authoring view (`playpilot edit <project_dir>`); panel and picking start active.
    Edit,
}

impl WindowMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Edit => "edit",
        }
    }
}

/// Deterministic summary emitted by [`render_project_screenshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuRenderReceipt {
    /// Project slug or scene name.
    pub project_id: String,
    /// Input source kind (`"project_dir"` or `"pppak"`).
    pub source_kind: String,
    /// Window mode (`"play"` or `"edit"`).
    pub mode: String,
    /// GPU adapter description reported by `wgpu`.
    pub adapter: String,
    /// Graphics API backend name (Vulkan / DX12 / Metal).
    pub backend: String,
    /// Rendered image width in pixels.
    pub width: u32,
    /// Rendered image height in pixels.
    pub height: u32,
    /// Fixed 60 Hz ticks stepped before capture.
    pub ticks_executed: u32,
    /// Total static draw items submitted on the captured frame.
    pub draw_calls: usize,
    /// Number of `.ppbindings` cooked scenes uploaded to GPU.
    pub cooked_scenes_uploaded: usize,
    /// Number of `.ppworld` chunks resident at capture time.
    pub streamed_chunks_loaded: usize,
    /// Live GPU mesh leaks remaining after full teardown.
    pub gpu_leaks_meshes: usize,
    /// Live GPU texture-set leaks remaining after full teardown.
    pub gpu_leaks_textures: usize,
    /// Live GPU bytes remaining after full teardown.
    pub gpu_leaks_bytes: u64,
    /// Output PNG file path written on disk.
    pub output_png: String,
}

/// GPU-side resources owned for a live [`LiveProjectSession`].
struct GpuProjectScene {
    ground_mesh: GpuMeshId,
    entity_box_mesh: GpuMeshId,
    cooked_scenes: Vec<GpuCookedScene>,
    pak_cache: GpuPakCache,
}

impl GpuProjectScene {
    fn new(renderer: &mut GpuSceneRenderer, session: &LiveProjectSession) -> EngineResult<Self> {
        let ground_mesh = renderer.upload_mesh(&build_box_mesh(
            Vec3::new(40.0, 0.1, 40.0),
            [0.24, 0.25, 0.28, 1.0],
            0.92,
            0.04,
            [0.0; 3],
        ))?;
        let entity_box_mesh = renderer.upload_mesh(&build_box_mesh(
            Vec3::new(0.5, 0.5, 0.5),
            [0.82, 0.78, 0.70, 1.0],
            0.55,
            0.12,
            [0.0; 3],
        ))?;

        let mut cooked_scenes = Vec::with_capacity(session.cooked_scenes().len());
        for scene in session.cooked_scenes() {
            cooked_scenes.push(renderer.upload_cooked_scene(scene)?);
        }

        Ok(Self {
            ground_mesh,
            entity_box_mesh,
            cooked_scenes,
            pak_cache: GpuPakCache::with_upload_limit(STREAM_UPLOAD_LIMIT_BYTES),
        })
    }

    fn sync_streamed(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
        report: Option<&ResolverReport>,
    ) -> EngineResult<()> {
        let Some(loader) = session.world_loader() else {
            return Ok(());
        };
        let empty_report = ResolverReport::default();
        let active_report = report.unwrap_or(&empty_report);
        if report.is_some() || self.pak_cache.deferred_count() > 0 {
            self.pak_cache
                .sync(renderer, loader.resolver(), active_report)?;
        }
        Ok(())
    }

    fn build_draws_and_materials(
        &self,
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
        show_debug: bool,
    ) -> EngineResult<(Vec<SceneDrawItem>, DebugLineBatch)> {
        let mut materials: Vec<PbrMaterial> = Vec::with_capacity(16);
        // [0] subtle slate ground plane.
        materials.push(PbrMaterial {
            base_color: [0.22, 0.23, 0.26],
            metallic: 0.04,
            roughness: 0.92,
            emissive: [0.0; 3],
            normal_scale: 1.0,
            textures: None,
        });
        // [1] default ivory entity proxy.
        materials.push(PbrMaterial {
            base_color: [0.78, 0.72, 0.62],
            metallic: 0.12,
            roughness: 0.52,
            emissive: [0.0; 3],
            normal_scale: 1.0,
            textures: None,
        });

        let mut entity_mat_rows: BTreeMap<u64, u32> = BTreeMap::new();
        for (&ent_id, spec) in session.materials() {
            let row = materials.len() as u32;
            materials.push(PbrMaterial {
                base_color: [spec.base_color[0], spec.base_color[1], spec.base_color[2]],
                metallic: spec.metallic,
                roughness: spec.roughness,
                emissive: spec.emissive,
                normal_scale: 1.0,
                textures: None,
            });
            entity_mat_rows.insert(ent_id, row);
        }

        let mut cooked_offsets = Vec::with_capacity(self.cooked_scenes.len());
        for scene in &self.cooked_scenes {
            let offset = materials.len() as u32;
            materials.extend_from_slice(&scene.materials);
            cooked_offsets.push(offset);
        }
        if !self.pak_cache.materials().is_empty() {
            materials.extend_from_slice(self.pak_cache.materials());
        }
        renderer.set_materials(&materials)?;

        let cam = session.camera();
        let mut draws: Vec<SceneDrawItem> = Vec::with_capacity(32);
        let mut debug = DebugLineBatch::new();

        // Ground slab anchored at world (0, -0.1, 0) in camera-relative coordinates.
        let ground_rel = cam.to_relative(DVec3::new(0.0, -0.1, 0.0));
        draws.push(
            SceneDrawItem::new(self.ground_mesh, Mat4::from_translation(ground_rel))
                .with_pbr_material(0),
        );

        let selected = session.selected_entity_id();
        for (id, _, transform) in session.blueprint_entities_world() {
            let rel_pos = cam.to_relative(transform.position);
            let rot = transform.rotation.as_quat();
            let scale = transform.scale;
            let model = Mat4::from_scale_rotation_translation(scale, rot, rel_pos);
            let mat_row = entity_mat_rows.get(&id).copied().unwrap_or(1);
            draws.push(SceneDrawItem::new(self.entity_box_mesh, model).with_pbr_material(mat_row));

            let is_selected = selected == Some(id);
            if show_debug || is_selected {
                let half = scale * 0.55;
                let color = if is_selected {
                    [0.95, 0.78, 0.34, 1.0]
                } else {
                    [0.42, 0.78, 0.54, 0.9]
                };
                debug.push_aabb(rel_pos - half, rel_pos + half, color);
            }
        }

        // Uploaded `.ppbindings` cooked scenes positioned in camera-relative space.
        let scene_model = Mat4::from_translation(cam.to_relative(DVec3::ZERO));
        for (scene, first_mat) in self.cooked_scenes.iter().zip(cooked_offsets) {
            draws.extend(scene.static_draws(scene_model, first_mat, 0));
        }

        Ok((draws, debug))
    }

    fn release(mut self, renderer: &mut GpuSceneRenderer) -> EngineResult<GpuResourceUsage> {
        let mut result = renderer.release_mesh(self.ground_mesh);
        result = result.and(renderer.release_mesh(self.entity_box_mesh));
        for scene in self.cooked_scenes {
            result = result.and(renderer.release_cooked_scene(scene));
        }
        result = result.and(self.pak_cache.clear(renderer));
        result?;
        Ok(renderer.resource_usage())
    }
}

fn build_render_camera(session: &LiveProjectSession) -> RenderCamera {
    let cam = session.camera();
    RenderCamera {
        position: Vec3::ZERO,
        target: cam.forward(),
        up: Vec3::Y,
        fov_y_rad: cam.fov_deg.clamp(15.0, 110.0).to_radians(),
        near: cam.near,
        far: cam.far,
    }
}

fn build_lighting_params(state: LiveLightingState, time_sec: f32) -> SceneLightingParams {
    let mut atmosphere = AtmosphereParams::from_mood(EnvironmentMood::Dawn);
    atmosphere.sun_direction = state.sun_direction();
    atmosphere.fog_density = state.fog_density.max(0.0);
    SceneLightingParams {
        atmosphere,
        bloom_intensity: state.bloom_intensity.max(0.0),
        time_sec,
        enable_ssao: state.enable_ssao,
        enable_god_rays: state.enable_god_rays,
        enable_normal_maps: state.enable_normal_maps,
        ssao_strength: state.ssao_strength.clamp(0.0, 2.0),
        god_ray_intensity: state.god_ray_intensity.clamp(0.0, 2.0),
        ..SceneLightingParams::default()
    }
}

fn sync_panel_from_session(
    studio: &mut StudioPanelState,
    session: &LiveProjectSession,
    renderer: &GpuSceneRenderer,
    frame_ms: f32,
    draw_count: usize,
) {
    let light = session.lighting();
    studio.sun_elevation_deg = light.sun_elevation_deg;
    studio.sun_azimuth_deg = light.sun_azimuth_deg;
    studio.fog_density = light.fog_density;
    studio.bloom_intensity = light.bloom_intensity;
    studio.exposure = light.exposure;
    studio.enable_ssao = light.enable_ssao;
    studio.enable_god_rays = light.enable_god_rays;
    studio.enable_normal_maps = light.enable_normal_maps;
    studio.ssao_strength = light.ssao_strength;
    studio.god_ray_intensity = light.god_ray_intensity;

    let (undo_count, redo_count) = session.history_counts();
    studio.undo_count = undo_count;
    studio.redo_count = redo_count;
    studio.script_status = session.script_status_summary();
    studio.render_adapter = format!("{} ({})", renderer.adapter_name(), renderer.backend_name());
    studio.frame_ms = frame_ms;
    studio.draw_count = draw_count;

    if let Some((label, pos, yaw, scale)) = session.selected_entity_ui_fields() {
        studio.selected_entity_label = Some(label);
        studio.selected_position = pos;
        studio.selected_yaw_deg = yaw;
        studio.selected_scale = scale;
    } else {
        studio.selected_entity_label = None;
    }
}

fn dispatch_audio_cues(
    audio: &CpalAudioBackend,
    session: &LiveProjectSession,
    cues: &[LiveAudioCue],
) {
    if !audio.is_active() || cues.is_empty() {
        return;
    }
    let cam = session.camera();
    let eye = cam.eye_position();
    let right = cam.right();
    for cue in cues {
        let lower = cue.cue_id.to_ascii_lowercase();
        let kind = if lower.contains("parry") {
            ProceduralSfxKind::ParryChime
        } else if lower.contains("heal") || lower.contains("chime") {
            ProceduralSfxKind::HealChime
        } else if lower.contains("hit") || lower.contains("impact") {
            ProceduralSfxKind::HitImpact
        } else if lower.contains("step") || lower.contains("foot") {
            ProceduralSfxKind::Footstep
        } else if lower.contains("heavy") || lower.contains("swing") {
            ProceduralSfxKind::HeavySwing
        } else if lower.contains("block") || lower.contains("shield") {
            ProceduralSfxKind::ShieldBlock
        } else if lower.contains("roar") || lower.contains("boss") {
            ProceduralSfxKind::BossRoar
        } else if lower.contains("slash") || lower.contains("attack") {
            ProceduralSfxKind::LightSlash
        } else if lower.contains("dodge") || lower.contains("roll") {
            ProceduralSfxKind::DodgeRustle
        } else {
            ProceduralSfxKind::BeaconHum
        };

        let (gain, pan) = if let Some(pos) = cue.position {
            let delta = DVec3::new(pos[0], pos[1], pos[2]) - eye;
            let dist = delta.length().max(1.0);
            let atten = (1.0 / (1.0 + dist * 0.08)) as f32;
            let pan_val = if dist > 1e-4 {
                (delta / dist).as_vec3().dot(right).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            ((cue.gain * atten).clamp(0.0, 1.0), pan_val)
        } else {
            (cue.gain.clamp(0.0, 1.0), 0.0)
        };
        audio.trigger_sfx(kind, gain, pan);
    }
}

/// Renders a project directory or cooked `.pppak` bundle offscreen to a PNG file and
/// verifies zero GPU resource leaks on teardown.
pub fn render_project_screenshot(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    out_png: impl AsRef<Path>,
    width: u32,
    height: u32,
) -> EngineResult<GpuRenderReceipt> {
    config.validate()?;
    if !(MIN_SCREENSHOT_DIM..=MAX_SCREENSHOT_DIM).contains(&width)
        || !(MIN_SCREENSHOT_DIM..=MAX_SCREENSHOT_DIM).contains(&height)
    {
        return Err(EngineError::InvalidArgument(format!(
            "screenshot dimensions must be within {MIN_SCREENSHOT_DIM}..={MAX_SCREENSHOT_DIM}, got {width}x{height}"
        )));
    }

    let mut session = LiveProjectSession::open_path(target.as_ref(), config)?;
    if mode == WindowMode::Edit && !session.is_editable() {
        return Err(EngineError::InvalidArgument(
            "edit mode requires a StudioProject directory, not a read-only .pppak".to_owned(),
        ));
    }

    let mut last_report: Option<ResolverReport> = None;
    let mut streamed_chunks = 0usize;
    for _ in 0..config.ticks {
        let tick = session.step_fixed_tick()?;
        if tick.resolver_report.is_some() {
            last_report = tick.resolver_report;
        }
        streamed_chunks = tick.world_chunks_loaded;
    }

    let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
    let adapter = renderer.adapter_name().to_owned();
    let backend = renderer.backend_name().to_owned();

    let mut gpu_scene = GpuProjectScene::new(&mut renderer, &session)?;
    let cooked_scenes_uploaded = gpu_scene.cooked_scenes.len();
    gpu_scene.sync_streamed(&mut renderer, &session, last_report.as_ref())?;

    let show_debug = matches!(mode, WindowMode::Edit);
    let (draws, debug_lines) =
        gpu_scene.build_draws_and_materials(&mut renderer, &session, show_debug)?;
    let draw_calls = draws.len();
    let frame_input = SceneFrameInput {
        camera: build_render_camera(&session),
        lighting: build_lighting_params(session.lighting(), config.ticks as f32 * FIXED_STEP_DT),
        draw_items: &draws,
        debug_lines: (!debug_lines.vertices.is_empty()).then_some(&debug_lines),
        ..SceneFrameInput::default()
    };

    let rgba = renderer.render_frame_to_rgba8(&frame_input)?;
    let out_path = out_png.as_ref();
    GpuSceneRenderer::save_rgba8_png(out_path, width, height, &rgba)?;

    let leaks = gpu_scene.release(&mut renderer)?;

    Ok(GpuRenderReceipt {
        project_id: session.project_id().to_owned(),
        source_kind: session.source_kind().to_owned(),
        mode: mode.as_str().to_owned(),
        adapter,
        backend,
        width,
        height,
        ticks_executed: config.ticks,
        draw_calls,
        cooked_scenes_uploaded,
        streamed_chunks_loaded: streamed_chunks,
        gpu_leaks_meshes: leaks.meshes + leaks.skinned_meshes,
        gpu_leaks_textures: leaks.texture_sets,
        gpu_leaks_bytes: leaks.mesh_bytes + leaks.texture_bytes,
        output_png: out_path.to_string_lossy().into_owned(),
    })
}

/// Launches the interactive windowed GPU player (`WindowMode::Play`) or standalone
/// PlayPilot Studio editor (`WindowMode::Edit`).
pub fn run_windowed_player(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
) -> EngineResult<()> {
    config.validate()?;
    let session = LiveProjectSession::open_path(target.as_ref(), config)?;
    if mode == WindowMode::Edit && !session.is_editable() {
        return Err(EngineError::InvalidArgument(
            "playpilot edit requires a StudioProject directory".to_owned(),
        ));
    }

    let event_loop = EventLoop::new()
        .map_err(|err| EngineError::Internal(format!("failed to create event loop: {err}")))?;

    let mut app = NativePlayerApp {
        session,
        mode,
        window: None,
        renderer: None,
        overlay: None,
        gpu_scene: None,
        audio: CpalAudioBackend::new(),
        studio: StudioPanelState {
            visible: matches!(mode, WindowMode::Edit),
            picking_enabled: matches!(mode, WindowMode::Edit),
            show_debug_wireframes: matches!(mode, WindowMode::Edit),
            master_volume: 0.75,
            ..StudioPanelState::default()
        },
        profiler: ProfilerHistory::new(120),
        graph_inspector: RenderGraphInspector::new(),
        hot_reload: HotReloadMonitor::new(32),
        start_time: Instant::now(),
        last_frame: Instant::now(),
        sim_accumulator: 0.0,
        frame_index: 0,
        rmb_down: false,
        last_cursor: None,
        modifiers: ModifiersState::empty(),
        pressed_keys: Vec::new(),
        pending_error: None,
        title_path: target.as_ref().to_path_buf(),
    };

    let run_res = event_loop.run_app(&mut app);
    app.teardown();
    if let Some(err) = app.pending_error.take() {
        return Err(err);
    }
    run_res.map_err(|err| EngineError::Internal(format!("window event loop error: {err}")))
}

struct NativePlayerApp {
    session: LiveProjectSession,
    mode: WindowMode,
    window: Option<Arc<Window>>,
    renderer: Option<GpuSceneRenderer>,
    overlay: Option<EguiOverlayRenderer>,
    gpu_scene: Option<GpuProjectScene>,
    audio: CpalAudioBackend,
    studio: StudioPanelState,
    profiler: ProfilerHistory,
    graph_inspector: RenderGraphInspector,
    hot_reload: HotReloadMonitor,
    start_time: Instant,
    last_frame: Instant,
    sim_accumulator: f32,
    frame_index: u64,
    rmb_down: bool,
    last_cursor: Option<(f64, f64)>,
    modifiers: ModifiersState,
    pressed_keys: Vec<KeyCode>,
    pending_error: Option<EngineError>,
    title_path: PathBuf,
}

impl NativePlayerApp {
    fn teardown(&mut self) {
        if let (Some(scene), Some(renderer)) = (self.gpu_scene.take(), self.renderer.as_mut()) {
            let _ = scene.release(renderer);
        }
        self.overlay = None;
        self.renderer = None;
        self.window = None;
    }

    fn key_held(&self, key: KeyCode) -> bool {
        self.pressed_keys.contains(&key)
    }

    fn set_key(&mut self, key: KeyCode, pressed: bool) {
        if pressed {
            if !self.pressed_keys.contains(&key) {
                self.pressed_keys.push(key);
            }
        } else {
            self.pressed_keys.retain(|k| *k != key);
        }
    }

    fn update_camera_movement(&mut self, dt: f32) {
        let speed = 8.0 * f64::from(dt);
        let mut right = 0.0;
        let mut forward = 0.0;
        let mut up = 0.0;
        if self.key_held(KeyCode::KeyD) {
            right += speed;
        }
        if self.key_held(KeyCode::KeyA) {
            right -= speed;
        }
        if self.key_held(KeyCode::KeyW) {
            forward += speed;
        }
        if self.key_held(KeyCode::KeyS) {
            forward -= speed;
        }
        if self.key_held(KeyCode::KeyE) {
            up += speed;
        }
        if self.key_held(KeyCode::KeyQ) {
            up -= speed;
        }
        if right != 0.0 || forward != 0.0 || up != 0.0 {
            self.session.camera_mut().pan_local(right, forward, up);
        }
    }

    fn handle_pick_click(&mut self) {
        if !self.studio.picking_enabled {
            return;
        }
        let (Some(cursor), Some(window)) = (self.last_cursor, self.window.as_ref()) else {
            return;
        };
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let ndc_x = (cursor.0 / f64::from(size.width)) as f32 * 2.0 - 1.0;
        let ndc_y = 1.0 - (cursor.1 / f64::from(size.height)) as f32 * 2.0;
        let aspect = size.width as f32 / size.height as f32;
        if let Some(hit) = self.session.pick_entity(ndc_x, ndc_y, aspect) {
            self.session.select_entity(Some(hit));
            self.studio.scene_json_status = format!("Selected entity #{hit}");
        }
    }

    fn reload_scripts(&mut self) {
        let now_ms = self.start_time.elapsed().as_millis() as u64;
        match self.session.reload_scripts_from_disk() {
            Ok(count) => {
                self.hot_reload.record_success(
                    format!("{count} script(s)"),
                    HotReloadKind::Script,
                    now_ms,
                );
                self.studio.scene_json_status = format!("Reloaded {count} script(s) from disk");
            }
            Err(err) => {
                let msg = err.to_string();
                self.hot_reload
                    .record_error("scripts", HotReloadKind::Script, now_ms, msg.clone());
                self.studio.scene_json_status = format!("Script reload error: {msg}");
            }
        }
    }

    fn save_project_status(&mut self) {
        match self.session.save_project() {
            Ok(()) => {
                self.studio.scene_json_status = "Project saved to disk".to_owned();
            }
            Err(err) => {
                self.studio.scene_json_status = format!("Save failed: {err}");
            }
        }
    }

    fn render_and_step(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let raw_dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let dt = raw_dt.clamp(0.0, MAX_FRAME_DELTA_SEC);

        self.audio.set_master_volume(self.studio.master_volume);
        self.audio.set_muted(self.studio.audio_muted);
        self.update_camera_movement(dt);

        self.sim_accumulator = (self.sim_accumulator + dt).min(MAX_FRAME_DELTA_SEC * 2.0);
        let sim_start = Instant::now();
        let mut last_report: Option<ResolverReport> = None;
        while self.sim_accumulator >= FIXED_STEP_DT {
            match self.session.step_fixed_tick() {
                Ok(out) => {
                    dispatch_audio_cues(&self.audio, &self.session, &out.audio_cues);
                    if out.resolver_report.is_some() {
                        last_report = out.resolver_report;
                    }
                }
                Err(err) => {
                    self.pending_error = Some(err);
                    event_loop.exit();
                    return;
                }
            }
            self.sim_accumulator -= FIXED_STEP_DT;
        }
        let sim_dt_ms = sim_start.elapsed().as_secs_f32() * 1000.0;

        let (Some(window), Some(renderer), Some(overlay), Some(gpu_scene)) = (
            self.window.as_ref(),
            self.renderer.as_mut(),
            self.overlay.as_mut(),
            self.gpu_scene.as_mut(),
        ) else {
            return;
        };

        if let Err(err) = gpu_scene.sync_streamed(renderer, &self.session, last_report.as_ref()) {
            self.studio.scene_json_status = format!("Stream sync error: {err}");
        }

        let render_start = Instant::now();
        let (draws, debug_lines) = match gpu_scene.build_draws_and_materials(
            renderer,
            &self.session,
            self.studio.show_debug_wireframes,
        ) {
            Ok(pair) => pair,
            Err(err) => {
                self.pending_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        let draw_count = draws.len();
        let elapsed_sec = self.start_time.elapsed().as_secs_f32();
        let frame_input = SceneFrameInput {
            camera: build_render_camera(&self.session),
            lighting: build_lighting_params(self.session.lighting(), elapsed_sec),
            draw_items: &draws,
            debug_lines: (!debug_lines.vertices.is_empty()).then_some(&debug_lines),
            ..SceneFrameInput::default()
        };

        let hud = GameHudFrame {
            show_controls_hint: true,
            controls_lines: if matches!(self.mode, WindowMode::Edit) {
                vec![
                    "RMB Drag: Orbit | Wheel: Zoom | WASD/QE: Pan".to_owned(),
                    "LMB: Pick | F1: Studio | F2: Reload | F5: Bounds".to_owned(),
                    "N: Spawn | Ctrl+Z/Y: Undo/Redo | Ctrl+S: Save".to_owned(),
                ]
            } else {
                vec![
                    "RMB Drag: Orbit | Wheel: Zoom | WASD/QE: Pan".to_owned(),
                    "F1: Studio | F5: Bounds | Esc: Exit".to_owned(),
                ]
            },
            status_badges: vec![format!(
                "{} [{}]",
                self.session.project_id(),
                self.mode.as_str()
            )],
            ..GameHudFrame::default()
        };

        let size_px = window.inner_size();
        let scale = window.scale_factor() as f32;
        let studio = &mut self.studio;
        let profiler = &self.profiler;
        let graph_inspector = &self.graph_inspector;
        let hot_reload = &self.hot_reload;
        let mut actions = Default::default();

        if let Err(err) =
            renderer.render_frame_to_surface(&frame_input, |device, queue, enc, view| {
                actions = overlay.render(
                    device,
                    queue,
                    enc,
                    view,
                    window,
                    (size_px.width, size_px.height, scale),
                    &hud,
                    studio,
                    profiler,
                    graph_inspector,
                    hot_reload,
                );
            })
        {
            self.pending_error = Some(err);
            event_loop.exit();
            return;
        }

        // Propagate Studio UI lighting edits back into session state.
        self.session.set_lighting(LiveLightingState {
            sun_elevation_deg: self.studio.sun_elevation_deg,
            sun_azimuth_deg: self.studio.sun_azimuth_deg,
            fog_density: self.studio.fog_density,
            bloom_intensity: self.studio.bloom_intensity,
            exposure: self.studio.exposure,
            enable_ssao: self.studio.enable_ssao,
            enable_god_rays: self.studio.enable_god_rays,
            enable_normal_maps: self.studio.enable_normal_maps,
            ssao_strength: self.studio.ssao_strength,
            god_ray_intensity: self.studio.god_ray_intensity,
        });

        if actions.hot_reload_script {
            self.reload_scripts();
        }
        if actions.undo_transform {
            match self.session.undo() {
                Ok(Some(label)) => self.studio.scene_json_status = format!("Undid '{label}'"),
                Ok(None) => {}
                Err(err) => self.studio.scene_json_status = format!("Undo failed: {err}"),
            }
        }
        if actions.redo_transform {
            match self.session.redo() {
                Ok(Some(label)) => self.studio.scene_json_status = format!("Redid '{label}'"),
                Ok(None) => {}
                Err(err) => self.studio.scene_json_status = format!("Redo failed: {err}"),
            }
        }
        if actions.commit_selected_transform {
            let p = self.studio.selected_position;
            match self.session.commit_selected_transform(
                [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])],
                self.studio.selected_yaw_deg,
                self.studio.selected_scale.max(0.05),
            ) {
                Ok(()) => self.studio.scene_json_status = "Committed transform".to_owned(),
                Err(err) => self.studio.scene_json_status = format!("Transform failed: {err}"),
            }
        }
        if actions.save_slot || actions.export_scene_json {
            self.save_project_status();
        }

        let render_dt_ms = render_start.elapsed().as_secs_f32() * 1000.0;
        let frame_ms = (sim_dt_ms + render_dt_ms).max(0.01);
        self.frame_index = self.frame_index.saturating_add(1);
        self.profiler.push(FrameStats {
            frame_index: self.frame_index,
            sim_dt_ms,
            render_dt_ms,
            draw_calls: draw_count as u32,
            triangles: 0,
            entity_count: self.session.blueprint().entities.len() as u32,
        });

        if let Some(renderer_ref) = self.renderer.as_ref() {
            sync_panel_from_session(
                &mut self.studio,
                &self.session,
                renderer_ref,
                frame_ms,
                draw_count,
            );
        }
        if let Some(window_ref) = self.window.as_ref() {
            window_ref.request_redraw();
        }
    }
}

impl ApplicationHandler for NativePlayerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let title = match self.mode {
            WindowMode::Play => format!(
                "PlayPilot Player - {} ({})",
                self.session.project_id(),
                self.title_path.display()
            ),
            WindowMode::Edit => format!(
                "PlayPilot Studio - {} ({})",
                self.session.project_id(),
                self.title_path.display()
            ),
        };
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(
                f64::from(DEFAULT_WINDOW_WIDTH),
                f64::from(DEFAULT_WINDOW_HEIGHT),
            ));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.pending_error = Some(EngineError::Internal(format!(
                    "failed to create window: {err}"
                )));
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let mut renderer = match GpuSceneRenderer::new_for_window(
            Arc::clone(&window),
            size.width.max(1),
            size.height.max(1),
        ) {
            Ok(r) => r,
            Err(err) => {
                self.pending_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        let overlay =
            EguiOverlayRenderer::new(renderer.device(), renderer.surface_format(), &window);
        let gpu_scene = match GpuProjectScene::new(&mut renderer, &self.session) {
            Ok(s) => s,
            Err(err) => {
                self.pending_error = Some(err);
                event_loop.exit();
                return;
            }
        };

        sync_panel_from_session(&mut self.studio, &self.session, &renderer, 0.0, 0);
        window.request_redraw();
        self.window = Some(window);
        self.renderer = Some(renderer);
        self.overlay = Some(overlay);
        self.gpu_scene = Some(gpu_scene);
        self.last_frame = Instant::now();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let mut consumed = false;
        if let (Some(overlay), Some(window)) = (self.overlay.as_mut(), self.window.as_ref()) {
            consumed = overlay.on_window_event(window, &event);
        }

        match event {
            WindowEvent::CloseRequested => {
                self.teardown();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = self.renderer.as_mut()
                    && size.width > 0
                    && size.height > 0
                {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.rmb_down
                    && !consumed
                    && let Some((px, py)) = self.last_cursor
                {
                    let dx = position.x - px;
                    let dy = position.y - py;
                    self.session.camera_mut().orbit(-dx * 0.006, dy * 0.006);
                }
                self.last_cursor = Some((position.x, position.y));
            }
            WindowEvent::MouseWheel { delta, .. } if !consumed => {
                let scroll = match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                    MouseScrollDelta::PixelDelta(p) => p.y * 0.02,
                };
                self.session.camera_mut().zoom((-scroll * 0.12).exp());
            }
            WindowEvent::MouseInput { state, button, .. } if !consumed => match button {
                MouseButton::Right => {
                    self.rmb_down = state == ElementState::Pressed;
                }
                MouseButton::Left if state == ElementState::Pressed => {
                    self.handle_pick_click();
                }
                _ => {}
            },
            WindowEvent::KeyboardInput { event: key_ev, .. } => {
                if let PhysicalKey::Code(code) = key_ev.physical_key {
                    let pressed = key_ev.state == ElementState::Pressed;
                    self.set_key(code, pressed);
                    if pressed && !key_ev.repeat && !consumed {
                        let ctrl = self.modifiers.control_key() || self.modifiers.super_key();
                        match code {
                            KeyCode::Escape => {
                                self.teardown();
                                event_loop.exit();
                            }
                            KeyCode::F1 => {
                                self.studio.visible = !self.studio.visible;
                            }
                            KeyCode::F2 => {
                                self.reload_scripts();
                            }
                            KeyCode::F5 => {
                                self.studio.show_debug_wireframes =
                                    !self.studio.show_debug_wireframes;
                            }
                            KeyCode::KeyN if matches!(self.mode, WindowMode::Edit) => {
                                match self.session.spawn_entity_in_front_of_camera() {
                                    Ok(id) => {
                                        self.studio.scene_json_status =
                                            format!("Spawned entity #{id}");
                                    }
                                    Err(err) => {
                                        self.studio.scene_json_status =
                                            format!("Spawn failed: {err}");
                                    }
                                }
                            }
                            KeyCode::KeyZ if ctrl && matches!(self.mode, WindowMode::Edit) => {
                                let _ = self.session.undo();
                            }
                            KeyCode::KeyY if ctrl && matches!(self.mode, WindowMode::Edit) => {
                                let _ = self.session.redo();
                            }
                            KeyCode::KeyS if ctrl && matches!(self.mode, WindowMode::Edit) => {
                                self.save_project_status();
                            }
                            _ => {}
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_and_step(event_loop);
            }
            _ => {}
        }
    }
}
