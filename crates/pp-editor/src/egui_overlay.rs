//! Game-agnostic `egui` + `wgpu` overlay renderer providing a dark-fantasy
//! obsidian and antique-gold HUD and the docked PlayPilot Studio inspector.

use web_time::Instant;

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, LayerId, Layout, Margin, Order, Painter,
    Pos2, RawInput, Rect, RichText, ScrollArea, Shadow, Stroke, StrokeKind, Vec2, ViewportId,
    Visuals,
};
use egui_wgpu::ScreenDescriptor;

use crate::panels::{HotReloadMonitor, ProfilerHistory, RenderGraphInspector};

// ---------------------------------------------------------------------------
// Palette: Dark-fantasy obsidian & antique gold
// ---------------------------------------------------------------------------

const OBSIDIAN_BG: Color32 = Color32::from_rgba_unmultiplied_const(10, 9, 13, 214);
const OBSIDIAN_DEEP: Color32 = Color32::from_rgba_unmultiplied_const(6, 5, 8, 240);
const OBSIDIAN_PANEL: Color32 = Color32::from_rgba_unmultiplied_const(11, 10, 14, 226);
const OBSIDIAN_CARD: Color32 = Color32::from_rgba_unmultiplied_const(18, 16, 22, 212);
const OBSIDIAN_WIDGET: Color32 = Color32::from_rgba_unmultiplied_const(28, 25, 33, 232);
const OBSIDIAN_WIDGET_HOVER: Color32 = Color32::from_rgba_unmultiplied_const(44, 38, 46, 245);

const GOLD_BRIGHT: Color32 = Color32::from_rgb(220, 188, 118);
const GOLD_MID: Color32 = Color32::from_rgba_unmultiplied_const(172, 138, 76, 232);
const GOLD_DIM: Color32 = Color32::from_rgba_unmultiplied_const(108, 86, 48, 188);
const GOLD_SUBTLE: Color32 = Color32::from_rgba_unmultiplied_const(138, 110, 62, 115);

const IVORY: Color32 = Color32::from_rgb(236, 226, 204);
const IVORY_MUTED: Color32 = Color32::from_rgba_unmultiplied_const(174, 164, 144, 224);
const IVORY_SOFT: Color32 = Color32::from_rgba_unmultiplied_const(226, 212, 178, 242);

const HP_CRIMSON: Color32 = Color32::from_rgb(154, 28, 34);
const HP_CRIMSON_GLOW: Color32 = Color32::from_rgba_unmultiplied_const(212, 64, 58, 210);
const HP_DELAYED_AMBER: Color32 = Color32::from_rgba_unmultiplied_const(218, 168, 66, 238);

const FP_CERULEAN: Color32 = Color32::from_rgb(44, 96, 158);
const FP_CERULEAN_GLOW: Color32 = Color32::from_rgba_unmultiplied_const(96, 156, 218, 204);

const STAMINA_EMERALD: Color32 = Color32::from_rgb(46, 126, 76);
const STAMINA_EMERALD_GLOW: Color32 = Color32::from_rgba_unmultiplied_const(96, 186, 124, 204);

const STANCE_IVORY_AMBER: Color32 = Color32::from_rgba_unmultiplied_const(222, 192, 124, 240);
const CHARGE_AMBER: Color32 = Color32::from_rgb(218, 152, 54);
const STATUS_OK: Color32 = Color32::from_rgb(112, 192, 128);
const STATUS_ERR: Color32 = Color32::from_rgb(218, 86, 78);

const SCULPT_MODES: &[&str] = &["Raise", "Lower", "Smooth", "Flatten"];
const STUDIO_PANEL_WIDTH: f32 = 318.0;
const STUDIO_PANEL_OUTER_WIDTH: f32 = 342.0;

/// Generic per-frame gameplay HUD payload consumed by [`EguiOverlayRenderer`].
#[derive(Debug, Clone, Default)]
pub struct GameHudFrame {
    /// Current player health value.
    pub hp: f32,
    /// Trailing delayed player health value shown during damage recovery.
    pub hp_delayed: f32,
    /// Maximum player health value.
    pub max_hp: f32,
    /// Current secondary resource (focus/energy/mana) value.
    pub fp: f32,
    /// Maximum secondary resource value.
    pub max_fp: f32,
    /// Current stamina value.
    pub stamina: f32,
    /// Maximum stamina value.
    pub max_stamina: f32,
    /// Remaining healing or consumable charges.
    pub consumable_charges: u32,
    /// Maximum healing or consumable charges.
    pub max_consumable_charges: u32,
    /// Display label for the primary currency counter.
    pub currency_label: String,
    /// Numeric currency value.
    pub currency_value: u64,
    /// Label describing the active equipment upgrade tier.
    pub equip_tier_label: String,
    /// Active boss display name, if an encounter bar should be shown.
    pub boss_name: Option<String>,
    /// Current boss health value.
    pub boss_hp: f32,
    /// Trailing delayed boss health value shown during damage recovery.
    pub boss_hp_delayed: f32,
    /// Maximum boss health value.
    pub boss_max_hp: f32,
    /// Normalized boss stance/poise ratio in `[0.0, 1.0]`.
    pub boss_stance_ratio: f32,
    /// Short phase indicator displayed beside the boss title.
    pub boss_phase_label: String,
    /// Optional center-screen cinematic banner text.
    pub banner_text: Option<String>,
    /// Base RGBA color for the center banner text.
    pub banner_color_rgba: [f32; 4],
    /// Opacity multiplier in `[0.0, 1.0]` for the center banner.
    pub banner_alpha: f32,
    /// Optional lower-center interaction prompt text.
    pub prompt_text: Option<String>,
    /// Optional projected 2D lock-on reticle position in normalized viewport coordinates `[0.0..=1.0, 0.0..=1.0]`.
    pub lock_on_reticle: Option<[f32; 2]>,
    /// Whether the compact bottom-right controls hint should be displayed.
    pub show_controls_hint: bool,
    /// Lines rendered inside the bottom-right controls hint box.
    pub controls_lines: Vec<String>,
    /// Compact status badge labels rendered beneath the player resource bars.
    pub status_badges: Vec<String>,
    /// Optional open-world telemetry readout displayed along the top center edge.
    pub world_telemetry: Option<WorldTelemetryHud>,
    /// Optional interactive world atlas modal state.
    pub world_atlas: Option<WorldAtlasHud>,
}

/// Classification for markers rendered on the generic [`WorldAtlasHud`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorldMarkerKind {
    /// Interactive fast-travel anchor clickable on the atlas map and list.
    #[default]
    FastTravel,
    /// Sightline macro-landmark rendered as a subtle icon and label.
    Landmark,
}

/// Generic marker entry rendered inside [`WorldAtlasHud`].
#[derive(Debug, Clone, PartialEq)]
pub struct WorldMapMarker {
    /// Stable identifier emitted back via [`StudioPanelActions::fast_travel_marker_id`].
    pub id: String,
    /// Display name shown on the map tooltip and warp list.
    pub label: String,
    /// Region label grouping the marker.
    pub region: String,
    /// Normalized map coordinates `[u, v]` in `[0.0..=1.0, 0.0..=1.0]`.
    pub norm_xz: [f32; 2],
    /// World elevation in meters.
    pub elevation_m: f32,
    /// Marker role (`FastTravel` or `Landmark`).
    pub kind: WorldMarkerKind,
}

/// Generic top-center open-world telemetry payload for [`EguiOverlayRenderer`].
#[derive(Debug, Clone, Default)]
pub struct WorldTelemetryHud {
    /// Current biome/region display name.
    pub region_name: String,
    /// Canonical `f64` world coordinates `[x, y, z]` in meters.
    pub world_coords_m: [f64; 3],
    /// Total continent area in square kilometers.
    pub world_area_km2: f32,
    /// Active traversal mode label (for example `"On Foot"`, `"Steed"`, `"Aerial"`).
    pub travel_mode_label: String,
    /// Number of currently materialized streaming cells.
    pub active_cells: u32,
    /// Total logical cells covering the world grid.
    pub total_cells: u32,
    /// Total triangles rendered across all clipmap terrain rings.
    pub terrain_triangles: u32,
    /// Number of always-visible macro landmarks.
    pub visible_landmarks: u32,
    /// Whether autonomous scenic sightseeing tour mode is active.
    pub auto_tour_active: bool,
    /// Display label and distance hint for the nearest major landmark.
    pub nearest_landmark: String,
}

/// Generic interactive atlas modal state for [`EguiOverlayRenderer`].
#[derive(Debug, Clone, Default)]
pub struct WorldAtlasHud {
    /// Whether the atlas modal is currently open.
    pub open: bool,
    /// Primary atlas header title.
    pub world_title: String,
    /// Secondary atlas subtitle (dimensions, scale, lore tag).
    pub world_subtitle: String,
    /// World edge length in meters.
    pub span_meters: f32,
    /// World area in square kilometers.
    pub area_km2: f32,
    /// Player normalized map coordinates `[u, v]` in `[0.0..=1.0, 0.0..=1.0]`.
    pub player_norm_xz: [f32; 2],
    /// Player world yaw angle in radians (`0` faces `-Z` north on the atlas).
    pub player_yaw_rad: f32,
    /// Optional river centerline polyline in normalized `[u, v]` coordinates.
    pub river_polyline_norm: Vec<[f32; 2]>,
    /// Markers drawn on the atlas canvas and fast-travel panel.
    pub markers: Vec<WorldMapMarker>,
    /// Selected traversal mode index (`0`, `1`, `2`).
    pub active_travel_mode: u8,
    /// Whether autonomous sightseeing cruise is enabled.
    pub auto_tour_active: bool,
}

/// Mutable state backing the docked PlayPilot Studio inspector panel (`F1`).
#[derive(Debug, Clone)]
pub struct StudioPanelState {
    /// Whether the docked studio panel is visible.
    pub visible: bool,
    /// Directional sun elevation angle in degrees.
    pub sun_elevation_deg: f32,
    /// Directional sun azimuth angle in degrees.
    pub sun_azimuth_deg: f32,
    /// Atmospheric fog density scalar.
    pub fog_density: f32,
    /// Bloom post-process intensity.
    pub bloom_intensity: f32,
    /// Camera exposure scalar.
    pub exposure: f32,
    /// Enables screen-space ambient occlusion.
    pub enable_ssao: bool,
    /// Enables screen-space volumetric god-rays.
    pub enable_god_rays: bool,
    /// Enables PBR tangent-space and triplanar normal mapping.
    pub enable_normal_maps: bool,
    /// SSAO darkening strength multiplier.
    pub ssao_strength: f32,
    /// Volumetric god-ray intensity multiplier.
    pub god_ray_intensity: f32,
    /// Currently selected lighting mood index.
    pub mood_index: usize,
    /// Display names for selectable lighting moods.
    pub mood_names: Vec<String>,
    /// Whether interactive 3D viewport entity picking is enabled.
    pub picking_enabled: bool,
    /// Display label for the currently selected entity, if any.
    pub selected_entity_label: Option<String>,
    /// Editable position `[x, y, z]` of the currently selected entity.
    pub selected_position: [f32; 3],
    /// Editable yaw angle in degrees (`-180..=180`) of the selected entity.
    pub selected_yaw_deg: f32,
    /// Editable uniform scale factor (`0.2..=4.0`) of the selected entity.
    pub selected_scale: f32,
    /// Number of undoable transform commands currently available.
    pub undo_count: usize,
    /// Number of redoable transform commands currently available.
    pub redo_count: usize,
    /// Muted status message reporting the latest scene JSON export/import result.
    pub scene_json_status: String,
    /// Toggle for wireframe/collision debug overlays (`F5`).
    pub show_debug_wireframes: bool,
    /// Toggle for interactive terrain sculpting mode.
    pub sculpt_enabled: bool,
    /// Currently selected terrain sculpt brush mode index.
    pub sculpt_mode_index: usize,
    /// Master output audio gain in `[0.0, 1.0]`.
    pub master_volume: f32,
    /// Whether audio output is muted.
    pub audio_muted: bool,
    /// Human-readable script VM or AI controller status string.
    pub script_status: String,
    /// Active GPU adapter description shown in telemetry.
    pub render_adapter: String,
    /// Latest total frame time in milliseconds.
    pub frame_ms: f32,
    /// Active instanced foliage count.
    pub grass_count: usize,
    /// Active draw call count.
    pub draw_count: usize,
}

impl Default for StudioPanelState {
    fn default() -> Self {
        Self {
            visible: false,
            sun_elevation_deg: 0.0,
            sun_azimuth_deg: 0.0,
            fog_density: 0.0,
            bloom_intensity: 0.0,
            exposure: 0.0,
            enable_ssao: true,
            enable_god_rays: true,
            enable_normal_maps: true,
            ssao_strength: 0.72,
            god_ray_intensity: 0.42,
            mood_index: 0,
            mood_names: Vec::new(),
            picking_enabled: false,
            selected_entity_label: None,
            selected_position: [0.0; 3],
            selected_yaw_deg: 0.0,
            selected_scale: 1.0,
            undo_count: 0,
            redo_count: 0,
            scene_json_status: String::new(),
            show_debug_wireframes: false,
            sculpt_enabled: false,
            sculpt_mode_index: 0,
            master_volume: 0.0,
            audio_muted: false,
            script_status: String::new(),
            render_adapter: String::new(),
            frame_ms: 0.0,
            grass_count: 0,
            draw_count: 0,
        }
    }
}

/// One-shot actions emitted by the PlayPilot Studio panel during rendering.
#[derive(Debug, Clone, Default)]
pub struct StudioPanelActions {
    /// Requests a live script hot-reload (`F2`).
    pub hot_reload_script: bool,
    /// Requests saving the current game state slot.
    pub save_slot: bool,
    /// Requests loading the saved game state slot.
    pub load_slot: bool,
    /// Requests resetting the active encounter.
    pub reset_encounter: bool,
    /// Requests toggling phase 2 on the active boss encounter for testing.
    pub toggle_boss_phase2: bool,
    /// Requests undoing the most recent transform command.
    pub undo_transform: bool,
    /// Requests redoing the most recently undone transform command.
    pub redo_transform: bool,
    /// Requests committing edited transform fields on the selected entity.
    pub commit_selected_transform: bool,
    /// Requests exporting the current scene blueprint as JSON.
    pub export_scene_json: bool,
    /// Requests importing a scene blueprint from JSON.
    pub import_scene_json: bool,
    /// Set to `Some(new_index)` when the user selects a different mood preset.
    pub mood_changed: Option<usize>,
    /// Set to `Some(marker_id)` when the user clicks a fast-travel beacon in the world atlas.
    pub fast_travel_marker_id: Option<String>,
    /// Set to `Some(mode_index)` when the user selects a traversal mode in the world atlas.
    pub set_travel_mode: Option<u8>,
    /// Requests toggling autonomous sightseeing tour mode.
    pub toggle_auto_tour: bool,
    /// Requests closing the open-world atlas modal.
    pub close_world_atlas: bool,
}

/// Renders the game-agnostic HUD and PlayPilot Studio inspector via `egui` and `wgpu`.
pub struct EguiOverlayRenderer {
    ctx: egui::Context,
    renderer: egui_wgpu::Renderer,
    winit_state: Option<egui_winit::State>,
    start_time: Instant,
}

// Wgpu exposes a view's parent texture extent, but not its selected mip.
// Overlay callers use full-size, single-mip D2 attachment views. Reject
// other texture shapes rather than infer an unsafe render-pass scissor.
fn attachment_extent(view: &wgpu::TextureView, requested: (u32, u32)) -> Option<[u32; 2]> {
    if requested.0 == 0 || requested.1 == 0 {
        return None;
    }
    let texture = view.texture();
    let size = texture.size();
    if texture.mip_level_count() != 1
        || texture.sample_count() != 1
        || !texture
            .usage()
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        || texture.dimension() != wgpu::TextureDimension::D2
        || size.depth_or_array_layers != 1
        || size.width == 0
        || size.height == 0
    {
        return None;
    }
    Some([size.width, size.height])
}

fn positive_scale(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        1.0
    }
}

fn prepare_attachment_input(
    raw_input: &mut RawInput,
    size: [u32; 2],
    native_scale: f32,
    zoom: f32,
) {
    let native_scale = positive_scale(native_scale);
    let effective = positive_scale(native_scale * positive_scale(zoom));
    let logical = Vec2::new(size[0] as f32 / effective, size[1] as f32 / effective);
    raw_input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, logical));
    raw_input
        .viewports
        .entry(raw_input.viewport_id)
        .or_default()
        .native_pixels_per_point = Some(native_scale);
}

struct RenderFrameArgs<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    encoder: &'a mut wgpu::CommandEncoder,
    view: &'a wgpu::TextureView,
    raw_input: RawInput,
    size_in_pixels: [u32; 2],
    hud: &'a GameHudFrame,
    studio: &'a mut StudioPanelState,
    profiler: &'a ProfilerHistory,
    graph_inspector: &'a RenderGraphInspector,
    hot_reload: &'a HotReloadMonitor,
}

impl EguiOverlayRenderer {
    /// Creates an overlay renderer bound to a native `winit::window::Window`.
    pub fn new(
        device: &wgpu::Device,
        output_format: wgpu::TextureFormat,
        window: &winit::window::Window,
    ) -> Self {
        let ctx = egui::Context::default();
        apply_obsidian_gold_visuals(&ctx);
        let winit_state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let renderer =
            egui_wgpu::Renderer::new(device, output_format, egui_wgpu::RendererOptions::default());
        Self {
            ctx,
            renderer,
            winit_state: Some(winit_state),
            start_time: Instant::now(),
        }
    }

    /// Creates a headless overlay renderer suitable for offscreen screenshot targets.
    pub fn new_offscreen(device: &wgpu::Device, output_format: wgpu::TextureFormat) -> Self {
        let ctx = egui::Context::default();
        apply_obsidian_gold_visuals(&ctx);
        let renderer =
            egui_wgpu::Renderer::new(device, output_format, egui_wgpu::RendererOptions::default());
        Self {
            ctx,
            renderer,
            winit_state: None,
            start_time: Instant::now(),
        }
    }

    /// Forwards a `winit` window event to `egui-winit`.
    ///
    /// Returns `true` when `egui` consumed the event.
    pub fn on_window_event(
        &mut self,
        window: &winit::window::Window,
        event: &winit::event::WindowEvent,
    ) -> bool {
        let Some(state) = self.winit_state.as_mut() else {
            return false;
        };
        state.on_window_event(window, event).consumed
    }

    /// Returns `true` if `egui` currently wants exclusive pointer input.
    pub fn wants_pointer_input(&self) -> bool {
        self.ctx.egui_wants_pointer_input()
    }

    /// Returns `true` if `egui` currently wants exclusive keyboard input.
    pub fn wants_keyboard_input(&self) -> bool {
        self.ctx.egui_wants_keyboard_input()
    }

    /// Renders the HUD and optional Studio panel on a full-size, single-mip 2D swapchain view.
    /// Nonzero caller dimensions indicate frame availability; the attachment supplies the pixel extent.
    /// Unsupported texture shapes and minimized frames are skipped.
    #[expect(
        clippy::too_many_arguments,
        reason = "public overlay contract keeps GPU, window, HUD, and studio view models explicit"
    )]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        window: &winit::window::Window,
        size_and_scale: (u32, u32, f32),
        hud: &GameHudFrame,
        studio: &mut StudioPanelState,
        profiler: &ProfilerHistory,
        graph_inspector: &RenderGraphInspector,
        hot_reload: &HotReloadMonitor,
    ) -> StudioPanelActions {
        let (width_px, height_px, scale) = size_and_scale;
        let Some(size_in_pixels) = attachment_extent(view, (width_px, height_px)) else {
            return StudioPanelActions::default();
        };
        let mut raw_input = if let Some(state) = self.winit_state.as_mut() {
            state.take_egui_input(window)
        } else {
            RawInput::default()
        };
        prepare_attachment_input(
            &mut raw_input,
            size_in_pixels,
            scale,
            self.ctx.zoom_factor(),
        );
        raw_input.time = Some(self.start_time.elapsed().as_secs_f64());
        let (actions, platform_output) = self.render_frame(RenderFrameArgs {
            device,
            queue,
            encoder,
            view,
            raw_input,
            size_in_pixels,
            hud,
            studio,
            profiler,
            graph_inspector,
            hot_reload,
        });
        if let Some(state) = self.winit_state.as_mut() {
            state.handle_platform_output(window, platform_output);
        }
        actions
    }

    /// Renders onto a full-size, single-mip 2D offscreen attachment.
    /// Nonzero requested dimensions indicate availability; actual attachment pixels are authoritative.
    #[expect(
        clippy::too_many_arguments,
        reason = "public overlay contract keeps GPU, HUD, and studio view models explicit"
    )]
    pub fn render_offscreen(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        size: (u32, u32),
        hud: &GameHudFrame,
        studio: &mut StudioPanelState,
        profiler: &ProfilerHistory,
        graph_inspector: &RenderGraphInspector,
        hot_reload: &HotReloadMonitor,
    ) -> StudioPanelActions {
        let Some(size_in_pixels) = attachment_extent(view, size) else {
            return StudioPanelActions::default();
        };
        let mut raw_input = RawInput {
            time: Some(self.start_time.elapsed().as_secs_f64()),
            ..RawInput::default()
        };
        prepare_attachment_input(&mut raw_input, size_in_pixels, 1.0, self.ctx.zoom_factor());
        let (actions, _platform_output) = self.render_frame(RenderFrameArgs {
            device,
            queue,
            encoder,
            view,
            raw_input,
            size_in_pixels,
            hud,
            studio,
            profiler,
            graph_inspector,
            hot_reload,
        });
        actions
    }

    fn render_frame(
        &mut self,
        args: RenderFrameArgs<'_>,
    ) -> (StudioPanelActions, egui::PlatformOutput) {
        let RenderFrameArgs {
            device,
            queue,
            encoder,
            view,
            raw_input,
            size_in_pixels,
            hud,
            studio,
            profiler,
            graph_inspector,
            hot_reload,
        } = args;
        let mut actions = StudioPanelActions::default();
        let mut full_output = self.ctx.run_ui(raw_input, |ui| {
            let ctx = ui.ctx().clone();
            let viewport = ctx.content_rect();
            let painter =
                ctx.layer_painter(LayerId::new(Order::Background, egui::Id::unique("hud")));

            draw_player_hud(&painter, viewport, hud);
            draw_currency_plate(&painter, viewport, hud, studio.visible);
            draw_world_telemetry_plate(&painter, viewport, hud, studio.visible);
            draw_lock_on_reticle(&painter, viewport, hud);
            draw_boss_bar(&painter, viewport, hud);
            draw_interaction_prompt(&painter, viewport, hud);
            draw_controls_hint(&painter, viewport, hud, studio.visible);
            draw_center_banner(&painter, viewport, hud);

            if studio.visible {
                draw_studio_panel(
                    ui,
                    studio,
                    profiler,
                    graph_inspector,
                    hot_reload,
                    &mut actions,
                );
            }
            if let Some(atlas) = hud.world_atlas.as_ref()
                && atlas.open
            {
                draw_world_atlas_modal(ui, viewport, atlas, &mut actions);
            }
        });

        for (id, deltas) in &full_output.textures_delta.set {
            for image_delta in deltas {
                self.renderer
                    .update_texture(device, queue, *id, image_delta);
            }
        }

        // Zoom may change during egui's frame. Tessellation, projection and
        // scissor conversion must all use the same output pixels-per-point.
        let pixels_per_point = positive_scale(full_output.pixels_per_point);
        let screen_descriptor = ScreenDescriptor {
            size_in_pixels,
            pixels_per_point,
        };
        let clipped_primitives = self.ctx.tessellate(full_output.shapes, pixels_per_point);
        let extra_buffers = self.renderer.update_buffers(
            device,
            queue,
            encoder,
            &clipped_primitives,
            &screen_descriptor,
        );
        if !extra_buffers.is_empty() {
            queue.submit(extra_buffers);
        }

        {
            let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp_editor_egui_overlay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.renderer.render(
                &mut render_pass.forget_lifetime(),
                &clipped_primitives,
                &screen_descriptor,
            );
        }

        for id in &full_output.textures_delta.free {
            self.renderer.free_texture(id);
        }
        full_output.textures_delta.clear();

        (actions, full_output.platform_output)
    }
}

// ---------------------------------------------------------------------------
// Theme setup
// ---------------------------------------------------------------------------

fn apply_obsidian_gold_visuals(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = OBSIDIAN_PANEL;
    visuals.panel_fill = OBSIDIAN_PANEL;
    visuals.faint_bg_color = OBSIDIAN_CARD;
    visuals.extreme_bg_color = OBSIDIAN_DEEP;
    visuals.override_text_color = Some(IVORY);
    visuals.window_stroke = Stroke::new(1.0, GOLD_MID);
    visuals.window_corner_radius = CornerRadius::same(2);
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 165),
    };

    visuals.widgets.noninteractive.bg_fill = OBSIDIAN_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, GOLD_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, IVORY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(2);

    visuals.widgets.inactive.bg_fill = OBSIDIAN_WIDGET;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, GOLD_DIM);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, IVORY_SOFT);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(2);

    visuals.widgets.hovered.bg_fill = OBSIDIAN_WIDGET_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, GOLD_BRIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(2);

    visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(64, 50, 32, 245);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, GOLD_BRIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, GOLD_BRIGHT);
    visuals.widgets.active.corner_radius = CornerRadius::same(2);

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(150, 118, 60, 165);
    visuals.selection.stroke = Stroke::new(1.0, GOLD_BRIGHT);

    ctx.set_visuals(visuals);
}

// ---------------------------------------------------------------------------
// HUD drawing helpers
// ---------------------------------------------------------------------------

fn ratio_clamped(value: f32, max_value: f32) -> f32 {
    if !value.is_finite() || !max_value.is_finite() || max_value <= 0.0 {
        0.0
    } else {
        (value / max_value).clamp(0.0, 1.0)
    }
}

fn draw_diamond(painter: &Painter, center: Pos2, radius: f32, fill: Color32, stroke: Stroke) {
    let pts = vec![
        Pos2::new(center.x, center.y - radius),
        Pos2::new(center.x + radius, center.y),
        Pos2::new(center.x, center.y + radius),
        Pos2::new(center.x - radius, center.y),
    ];
    painter.add(egui::Shape::convex_polygon(pts, fill, stroke));
}

fn draw_beveled_bar(
    painter: &Painter,
    rect: Rect,
    fill_ratio: f32,
    delayed_ratio: Option<f32>,
    fill_color: Color32,
    glow_color: Color32,
    show_endcaps: bool,
) {
    // Soft outer shadow plate
    let shadow_rect = rect.expand2(Vec2::new(2.0, 2.0));
    painter.rect_filled(
        shadow_rect,
        CornerRadius::same(1),
        Color32::from_rgba_unmultiplied(0, 0, 0, 140),
    );

    // Recessed obsidian trough
    painter.rect_filled(rect, CornerRadius::ZERO, OBSIDIAN_DEEP);

    // Delayed amber trail (rendered beneath current fill)
    if let Some(delayed) = delayed_ratio {
        let clamped_delayed = delayed.clamp(0.0, 1.0);
        let clamped_fill = fill_ratio.clamp(0.0, 1.0);
        if clamped_delayed > clamped_fill + 0.001 {
            let trail_rect = Rect::from_min_max(
                rect.min,
                Pos2::new(rect.left() + rect.width() * clamped_delayed, rect.bottom()),
            );
            painter.rect_filled(trail_rect, CornerRadius::ZERO, HP_DELAYED_AMBER);
        }
    }

    // Active resource fill with delicate top highlight
    let clamped_fill = fill_ratio.clamp(0.0, 1.0);
    if clamped_fill > 0.0 {
        let fill_rect = Rect::from_min_max(
            rect.min,
            Pos2::new(rect.left() + rect.width() * clamped_fill, rect.bottom()),
        );
        painter.rect_filled(fill_rect, CornerRadius::ZERO, fill_color);

        let highlight_h = (rect.height() * 0.28).clamp(1.0, 3.0);
        let highlight_rect = Rect::from_min_max(
            fill_rect.min,
            Pos2::new(fill_rect.right(), fill_rect.top() + highlight_h),
        );
        painter.rect_filled(highlight_rect, CornerRadius::ZERO, glow_color);

        // Bright leading edge tick
        let edge_x = fill_rect.right();
        painter.line_segment(
            [
                Pos2::new(edge_x, rect.top()),
                Pos2::new(edge_x, rect.bottom()),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 240, 210, 150)),
        );
    }

    // Antique-gold hairline bevel frame
    painter.rect_stroke(
        rect,
        CornerRadius::ZERO,
        Stroke::new(1.0, GOLD_MID),
        StrokeKind::Outside,
    );
    painter.rect_stroke(
        rect.expand(1.5),
        CornerRadius::ZERO,
        Stroke::new(0.8, GOLD_DIM),
        StrokeKind::Outside,
    );

    if show_endcaps {
        let cap_r = (rect.height() * 0.42).clamp(3.0, 5.5);
        let stroke = Stroke::new(1.0, GOLD_BRIGHT);
        draw_diamond(
            painter,
            Pos2::new(rect.left(), rect.center().y),
            cap_r,
            OBSIDIAN_DEEP,
            stroke,
        );
        draw_diamond(
            painter,
            Pos2::new(rect.right(), rect.center().y),
            cap_r,
            OBSIDIAN_DEEP,
            stroke,
        );
    }
}

fn draw_player_hud(painter: &Painter, viewport: Rect, hud: &GameHudFrame) {
    let origin = Pos2::new(viewport.left() + 26.0, viewport.top() + 24.0);
    let hp_w = (viewport.width() * 0.24).clamp(180.0, 320.0);
    let fp_w = hp_w * 0.78;
    let st_w = hp_w * 0.86;

    // Subtle backing flourish strip on the far left
    let flourish_h = 46.0;
    painter.line_segment(
        [
            Pos2::new(origin.x - 10.0, origin.y - 2.0),
            Pos2::new(origin.x - 10.0, origin.y + flourish_h),
        ],
        Stroke::new(1.5, GOLD_MID),
    );
    draw_diamond(
        painter,
        Pos2::new(origin.x - 10.0, origin.y - 2.0),
        3.0,
        GOLD_BRIGHT,
        Stroke::NONE,
    );

    // HP bar (deep crimson + amber delayed damage trail)
    let hp_rect = Rect::from_min_size(origin, Vec2::new(hp_w, 10.0));
    draw_beveled_bar(
        painter,
        hp_rect,
        ratio_clamped(hud.hp, hud.max_hp),
        Some(ratio_clamped(hud.hp_delayed, hud.max_hp)),
        HP_CRIMSON,
        HP_CRIMSON_GLOW,
        true,
    );

    // FP bar (muted cerulean)
    let fp_rect = Rect::from_min_size(Pos2::new(origin.x, origin.y + 18.0), Vec2::new(fp_w, 7.0));
    draw_beveled_bar(
        painter,
        fp_rect,
        ratio_clamped(hud.fp, hud.max_fp),
        None,
        FP_CERULEAN,
        FP_CERULEAN_GLOW,
        false,
    );

    // Stamina bar (moss emerald)
    let st_rect = Rect::from_min_size(Pos2::new(origin.x, origin.y + 32.0), Vec2::new(st_w, 8.0));
    draw_beveled_bar(
        painter,
        st_rect,
        ratio_clamped(hud.stamina, hud.max_stamina),
        None,
        STAMINA_EMERALD,
        STAMINA_EMERALD_GLOW,
        false,
    );

    // Consumable charge badge + equipment tier pill row
    let badge_y = origin.y + 52.0;
    let charge_rect = Rect::from_min_size(Pos2::new(origin.x, badge_y), Vec2::new(78.0, 26.0));
    painter.rect_filled(charge_rect, CornerRadius::same(2), OBSIDIAN_BG);
    painter.rect_stroke(
        charge_rect,
        CornerRadius::same(2),
        Stroke::new(1.0, GOLD_MID),
        StrokeKind::Inside,
    );

    // Tiny glowing charge icon
    let icon_center = Pos2::new(charge_rect.left() + 14.0, charge_rect.center().y);
    let icon_color = if hud.consumable_charges > 0 {
        CHARGE_AMBER
    } else {
        Color32::from_rgb(86, 78, 72)
    };
    if hud.consumable_charges > 0 {
        painter.circle_filled(
            icon_center,
            8.0,
            Color32::from_rgba_unmultiplied(218, 152, 54, 48),
        );
    }
    draw_diamond(
        painter,
        icon_center,
        5.0,
        icon_color,
        Stroke::new(1.0, GOLD_BRIGHT),
    );

    let charge_text = format!("{}/{}", hud.consumable_charges, hud.max_consumable_charges);
    painter.text(
        Pos2::new(charge_rect.left() + 28.0, charge_rect.center().y),
        Align2::LEFT_CENTER,
        charge_text,
        FontId::proportional(13.0),
        if hud.consumable_charges > 0 {
            IVORY
        } else {
            IVORY_MUTED
        },
    );

    let mut next_x = charge_rect.right() + 8.0;
    if !hud.equip_tier_label.is_empty() {
        let galley = painter.layout_no_wrap(
            hud.equip_tier_label.clone(),
            FontId::proportional(11.5),
            GOLD_BRIGHT,
        );
        let pill_w = galley.size().x + 20.0;
        let pill_rect = Rect::from_min_size(Pos2::new(next_x, badge_y), Vec2::new(pill_w, 26.0));
        painter.rect_filled(pill_rect, CornerRadius::same(2), OBSIDIAN_BG);
        painter.rect_stroke(
            pill_rect,
            CornerRadius::same(2),
            Stroke::new(1.0, GOLD_DIM),
            StrokeKind::Inside,
        );
        painter.text(
            pill_rect.center(),
            Align2::CENTER_CENTER,
            &hud.equip_tier_label,
            FontId::proportional(11.5),
            GOLD_BRIGHT,
        );
        next_x = pill_rect.right() + 8.0;
    }

    // Optional status badges row
    let mut badge_x = origin.x;
    let mut status_y = badge_y + 34.0;
    for label in &hud.status_badges {
        if label.is_empty() {
            continue;
        }
        let galley = painter.layout_no_wrap(label.clone(), FontId::proportional(10.5), IVORY_SOFT);
        let pill_w = galley.size().x + 14.0;
        if badge_x + pill_w > viewport.left() + hp_w + 48.0 && badge_x > origin.x {
            badge_x = origin.x;
            status_y += 22.0;
        }
        let pill = Rect::from_min_size(Pos2::new(badge_x, status_y), Vec2::new(pill_w, 18.0));
        painter.rect_filled(pill, CornerRadius::same(2), OBSIDIAN_CARD);
        painter.rect_stroke(
            pill,
            CornerRadius::same(2),
            Stroke::new(0.8, GOLD_DIM),
            StrokeKind::Inside,
        );
        painter.text(
            pill.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(10.5),
            IVORY_SOFT,
        );
        badge_x = pill.right() + 6.0;
    }

    let _ = next_x;
}

fn format_with_commas(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn draw_currency_plate(
    painter: &Painter,
    viewport: Rect,
    hud: &GameHudFrame,
    studio_visible: bool,
) {
    let value_str = format_with_commas(hud.currency_value);
    let label = if hud.currency_label.is_empty() {
        "CREDITS"
    } else {
        hud.currency_label.as_str()
    };

    let plate_w = (value_str.len() as f32 * 9.5 + 88.0).clamp(132.0, 220.0);
    let plate_h = 34.0;
    let right_offset = if studio_visible {
        STUDIO_PANEL_OUTER_WIDTH + 16.0
    } else {
        24.0
    };
    let rect = Rect::from_min_size(
        Pos2::new(
            (viewport.right() - plate_w - right_offset).max(viewport.left() + 12.0),
            viewport.top() + 22.0,
        ),
        Vec2::new(plate_w, plate_h),
    );

    // Subtle dark gradient-feel shadow frame
    painter.rect_filled(
        rect.expand(2.0),
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(0, 0, 0, 118),
    );
    painter.rect_filled(rect, CornerRadius::same(2), OBSIDIAN_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0, GOLD_MID),
        StrokeKind::Inside,
    );

    // Accent diamond crest on the left
    draw_diamond(
        painter,
        Pos2::new(rect.left() + 14.0, rect.center().y),
        4.5,
        GOLD_BRIGHT,
        Stroke::new(1.0, GOLD_DIM),
    );

    painter.text(
        Pos2::new(rect.left() + 26.0, rect.center().y),
        Align2::LEFT_CENTER,
        label.to_ascii_uppercase(),
        FontId::proportional(10.0),
        IVORY_MUTED,
    );
    painter.text(
        Pos2::new(rect.right() - 12.0, rect.center().y),
        Align2::RIGHT_CENTER,
        value_str,
        FontId::proportional(15.0),
        GOLD_BRIGHT,
    );
}

fn draw_boss_bar(painter: &Painter, viewport: Rect, hud: &GameHudFrame) {
    let Some(name) = hud.boss_name.as_deref() else {
        return;
    };
    if name.is_empty() {
        return;
    }

    let bar_w = (viewport.width() * 0.56).clamp(300.0, 760.0);
    let bar_h = 13.0;
    let bottom_margin = 50.0;
    let left = viewport.center().x - bar_w * 0.5;
    let bar_y = viewport.bottom() - bottom_margin - bar_h;
    let hp_rect = Rect::from_min_size(Pos2::new(left, bar_y), Vec2::new(bar_w, bar_h));

    // Wide soft dark translucent backing scrim behind the title and phase label for crisp legibility.
    let scrim_rect = Rect::from_min_max(
        Pos2::new(hp_rect.left() - 10.0, hp_rect.top() - 34.0),
        Pos2::new(hp_rect.right() + 10.0, hp_rect.top() - 2.0),
    );
    painter.rect_filled(
        scrim_rect,
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(6, 5, 8, 128),
    );
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(scrim_rect.left() - 18.0, scrim_rect.top()),
            Pos2::new(scrim_rect.left(), scrim_rect.bottom()),
        ),
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(6, 5, 8, 56),
    );
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(scrim_rect.right(), scrim_rect.top()),
            Pos2::new(scrim_rect.right() + 18.0, scrim_rect.bottom()),
        ),
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(6, 5, 8, 56),
    );

    // Spaced uppercase title with crisp 1px drop shadow
    let title = space_uppercase(name);
    let title_pos = Pos2::new(hp_rect.left() + 4.0, hp_rect.top() - 10.0);
    painter.text(
        title_pos + Vec2::new(1.0, 1.0),
        Align2::LEFT_BOTTOM,
        &title,
        FontId::proportional(14.5),
        Color32::from_rgba_unmultiplied(0, 0, 0, 238),
    );
    painter.text(
        title_pos,
        Align2::LEFT_BOTTOM,
        &title,
        FontId::proportional(14.5),
        IVORY,
    );

    // Optional phase badge on the right side above the bar
    if !hud.boss_phase_label.is_empty() {
        let phase_text = hud.boss_phase_label.to_ascii_uppercase();
        let galley =
            painter.layout_no_wrap(phase_text.clone(), FontId::proportional(10.5), GOLD_BRIGHT);
        let pill_w = galley.size().x + 14.0;
        let pill = Rect::from_min_size(
            Pos2::new(hp_rect.right() - pill_w, hp_rect.top() - 28.0),
            Vec2::new(pill_w, 18.0),
        );
        painter.rect_filled(pill, CornerRadius::same(2), OBSIDIAN_BG);
        painter.rect_stroke(
            pill,
            CornerRadius::same(2),
            Stroke::new(0.9, GOLD_MID),
            StrokeKind::Inside,
        );
        painter.text(
            pill.center(),
            Align2::CENTER_CENTER,
            phase_text,
            FontId::proportional(10.5),
            GOLD_BRIGHT,
        );
    }

    // Subtle hairline ornament beneath the title
    painter.line_segment(
        [
            Pos2::new(hp_rect.left(), hp_rect.top() - 5.0),
            Pos2::new(hp_rect.right(), hp_rect.top() - 5.0),
        ],
        Stroke::new(0.7, GOLD_SUBTLE),
    );

    // Wide crimson boss HP bar with trailing golden damage bar
    draw_beveled_bar(
        painter,
        hp_rect,
        ratio_clamped(hud.boss_hp, hud.boss_max_hp),
        Some(ratio_clamped(hud.boss_hp_delayed, hud.boss_max_hp)),
        HP_CRIMSON,
        HP_CRIMSON_GLOW,
        true,
    );

    // Stance/poise meter directly below the boss health bar
    let stance_h = 3.5;
    let stance_w = bar_w * 0.72;
    let stance_rect = Rect::from_min_size(
        Pos2::new(viewport.center().x - stance_w * 0.5, hp_rect.bottom() + 7.0),
        Vec2::new(stance_w, stance_h),
    );
    painter.rect_filled(stance_rect, CornerRadius::ZERO, OBSIDIAN_DEEP);
    let sr = hud.boss_stance_ratio.clamp(0.0, 1.0);
    if sr > 0.0 {
        let filled_w = stance_rect.width() * sr;
        let fill = Rect::from_center_size(
            stance_rect.center(),
            Vec2::new(filled_w, stance_rect.height()),
        );
        painter.rect_filled(fill, CornerRadius::ZERO, STANCE_IVORY_AMBER);
    }
    painter.rect_stroke(
        stance_rect,
        CornerRadius::ZERO,
        Stroke::new(0.7, GOLD_DIM),
        StrokeKind::Outside,
    );
}

fn draw_center_banner(painter: &Painter, viewport: Rect, hud: &GameHudFrame) {
    let Some(text) = hud.banner_text.as_deref() else {
        return;
    };
    let alpha = hud.banner_alpha.clamp(0.0, 1.0);
    if text.is_empty() || alpha <= 0.01 {
        return;
    }

    let center_y = viewport.center().y - viewport.height() * 0.04;
    let band_h = 92.0;
    let band_rect = Rect::from_min_max(
        Pos2::new(viewport.left(), center_y - band_h * 0.5),
        Pos2::new(viewport.right(), center_y + band_h * 0.5),
    );

    let scrim_alpha = (182.0 * alpha) as u8;
    painter.rect_filled(
        band_rect,
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(6, 5, 8, scrim_alpha),
    );

    // Multi-step layered fading edges top and bottom (no hard rectangle edge).
    let steps = 5_usize;
    let step_h = 8.0;
    for s in 0..steps {
        let frac = 1.0 - (s as f32 + 0.5) / steps as f32;
        let a_step = (145.0 * frac * frac * alpha) as u8;
        let col = Color32::from_rgba_unmultiplied(6, 5, 8, a_step);
        let y_top = band_rect.top() - (s as f32 + 1.0) * step_h;
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(viewport.left(), y_top),
                Pos2::new(viewport.right(), y_top + step_h),
            ),
            CornerRadius::ZERO,
            col,
        );
        let y_bot = band_rect.bottom() + s as f32 * step_h;
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(viewport.left(), y_bot),
                Pos2::new(viewport.right(), y_bot + step_h),
            ),
            CornerRadius::ZERO,
            col,
        );
    }

    // Crisp antique-gold horizontal hairline rules
    let rule_margin = viewport.width() * 0.14;
    let rule_color = Color32::from_rgba_unmultiplied(212, 174, 98, (195.0 * alpha) as u8);
    let rule_soft = Color32::from_rgba_unmultiplied(150, 120, 62, (95.0 * alpha) as u8);
    for (ry, col, w) in [
        (band_rect.top() + 7.0, rule_color, 1.0),
        (band_rect.top() + 10.0, rule_soft, 0.7),
        (band_rect.bottom() - 7.0, rule_color, 1.0),
        (band_rect.bottom() - 10.0, rule_soft, 0.7),
    ] {
        painter.line_segment(
            [
                Pos2::new(viewport.left() + rule_margin, ry),
                Pos2::new(viewport.right() - rule_margin, ry),
            ],
            Stroke::new(w, col),
        );
    }

    let r = (hud.banner_color_rgba[0].clamp(0.0, 1.0) * 255.0) as u8;
    let g = (hud.banner_color_rgba[1].clamp(0.0, 1.0) * 255.0) as u8;
    let b = (hud.banner_color_rgba[2].clamp(0.0, 1.0) * 255.0) as u8;
    let a = (hud.banner_color_rgba[3].clamp(0.0, 1.0) * alpha * 255.0) as u8;
    let color = Color32::from_rgba_unmultiplied(r, g, b, a);
    let shadow = Color32::from_rgba_unmultiplied(0, 0, 0, (a as f32 * 0.8) as u8);

    let spaced = space_uppercase(text);
    let font_size = (viewport.width() * 0.036).clamp(24.0, 48.0);
    painter.text(
        Pos2::new(viewport.center().x + 2.0, center_y + 2.0),
        Align2::CENTER_CENTER,
        &spaced,
        FontId::proportional(font_size),
        shadow,
    );
    painter.text(
        Pos2::new(viewport.center().x, center_y),
        Align2::CENTER_CENTER,
        &spaced,
        FontId::proportional(font_size),
        color,
    );
}

fn draw_interaction_prompt(painter: &Painter, viewport: Rect, hud: &GameHudFrame) {
    let Some(prompt) = hud.prompt_text.as_deref() else {
        return;
    };
    if prompt.is_empty() {
        return;
    }

    let y_offset = if hud.boss_name.is_some() { 118.0 } else { 86.0 };
    let center = Pos2::new(viewport.center().x, viewport.bottom() - y_offset);
    let galley = painter.layout_no_wrap(prompt.to_owned(), FontId::proportional(13.5), IVORY);
    let pill_size = Vec2::new(galley.size().x + 42.0, 30.0);
    let pill = Rect::from_center_size(center, pill_size);

    painter.rect_filled(
        pill.expand(2.0),
        CornerRadius::same(3),
        Color32::from_rgba_unmultiplied(0, 0, 0, 128),
    );
    painter.rect_filled(pill, CornerRadius::same(3), OBSIDIAN_BG);
    painter.rect_stroke(
        pill,
        CornerRadius::same(3),
        Stroke::new(1.0, GOLD_MID),
        StrokeKind::Inside,
    );

    draw_diamond(
        painter,
        Pos2::new(pill.left() + 11.0, pill.center().y),
        3.0,
        GOLD_BRIGHT,
        Stroke::NONE,
    );
    draw_diamond(
        painter,
        Pos2::new(pill.right() - 11.0, pill.center().y),
        3.0,
        GOLD_BRIGHT,
        Stroke::NONE,
    );

    painter.text(
        pill.center(),
        Align2::CENTER_CENTER,
        prompt,
        FontId::proportional(13.5),
        IVORY,
    );
}

fn draw_lock_on_reticle(painter: &Painter, viewport: Rect, hud: &GameHudFrame) {
    let Some([u, v]) = hud.lock_on_reticle else {
        return;
    };
    if !u.is_finite() || !v.is_finite() {
        return;
    }

    let x = viewport.left() + u.clamp(0.0, 1.0) * viewport.width();
    let y = viewport.top() + v.clamp(0.0, 1.0) * viewport.height();
    let center = Pos2::new(x, y);
    let shadow = Stroke::new(2.2, Color32::from_rgba_unmultiplied(0, 0, 0, 145));
    let ivory_gold = Color32::from_rgba_unmultiplied(244, 224, 174, 232);
    let ring_stroke = Stroke::new(1.2, ivory_gold);

    painter.circle_stroke(center, 15.0, shadow);
    painter.circle_stroke(center, 15.0, ring_stroke);
    draw_diamond(painter, center, 10.0, Color32::TRANSPARENT, ring_stroke);

    // Crisp outer cardinal ticks
    let inner = 17.5;
    let outer = 22.0;
    for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        let p0 = Pos2::new(center.x + dx * inner, center.y + dy * inner);
        let p1 = Pos2::new(center.x + dx * outer, center.y + dy * outer);
        painter.line_segment([p0, p1], Stroke::new(1.3, ivory_gold));
    }

    painter.circle_filled(center, 2.2, ivory_gold);
}

fn draw_controls_hint(painter: &Painter, viewport: Rect, hud: &GameHudFrame, studio_visible: bool) {
    if !hud.show_controls_hint || hud.controls_lines.is_empty() {
        return;
    }

    let font = FontId::proportional(11.0);
    let mut max_w = 0.0_f32;
    for line in &hud.controls_lines {
        let galley = painter.layout_no_wrap(line.clone(), font.clone(), IVORY_MUTED);
        max_w = max_w.max(galley.size().x);
    }

    let pad_x = 12.0;
    let pad_y = 8.0;
    let line_h = 15.5;
    let box_w = max_w + pad_x * 2.0;
    let box_h = hud.controls_lines.len() as f32 * line_h + pad_y * 2.0;
    let right_margin = if studio_visible {
        STUDIO_PANEL_OUTER_WIDTH
    } else {
        20.0
    };
    let rect = Rect::from_min_size(
        Pos2::new(
            (viewport.right() - box_w - right_margin).max(viewport.left() + 12.0),
            viewport.bottom() - box_h - 18.0,
        ),
        Vec2::new(box_w, box_h),
    );

    painter.rect_filled(
        rect,
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(8, 7, 11, 214),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(0.9, GOLD_DIM),
        StrokeKind::Inside,
    );

    for (idx, line) in hud.controls_lines.iter().enumerate() {
        let pos = Pos2::new(
            rect.left() + pad_x,
            rect.top() + pad_y + idx as f32 * line_h,
        );
        painter.text(pos, Align2::LEFT_TOP, line, font.clone(), IVORY_SOFT);
    }
}

fn space_uppercase(text: &str) -> String {
    let upper = text.to_ascii_uppercase();
    let mut out = String::with_capacity(upper.len() * 2);
    for (idx, ch) in upper.chars().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------------------
// PlayPilot Studio Panel (F1)
// ---------------------------------------------------------------------------

fn draw_studio_panel(
    ui: &mut egui::Ui,
    studio: &mut StudioPanelState,
    profiler: &ProfilerHistory,
    graph_inspector: &RenderGraphInspector,
    hot_reload: &HotReloadMonitor,
    actions: &mut StudioPanelActions,
) {
    let panel_frame = Frame::new()
        .fill(OBSIDIAN_PANEL)
        .stroke(Stroke::new(1.0, GOLD_MID))
        .inner_margin(Margin::symmetric(12, 10));

    egui::Panel::right("playpilot_studio_panel")
        .resizable(true)
        .default_size(STUDIO_PANEL_WIDTH)
        .size_range(260.0..=380.0)
        .frame(panel_frame)
        .show(ui, |ui| {
            // Header
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("PLAYPILOT STUDIO")
                        .size(14.0)
                        .strong()
                        .color(GOLD_BRIGHT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("F1").size(11.0).color(IVORY_MUTED));
                });
            });
            draw_gold_rule(ui);

            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    draw_telemetry_section(ui, studio, profiler);
                    draw_gold_rule(ui);
                    draw_render_graph_section(ui, graph_inspector);
                    draw_gold_rule(ui);
                    draw_scene_inspector_section(ui, studio, actions);
                    draw_gold_rule(ui);
                    draw_lighting_section(ui, studio, actions);
                    draw_gold_rule(ui);
                    draw_debug_and_sculpt_section(ui, studio);
                    draw_gold_rule(ui);
                    draw_audio_section(ui, studio);
                    draw_gold_rule(ui);
                    draw_script_section(ui, studio, hot_reload, actions);
                    draw_gold_rule(ui);
                    draw_encounter_actions_section(ui, actions);
                });
        });
}

fn draw_gold_rule(ui: &mut egui::Ui) {
    ui.add_space(4.0);
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(0.8, GOLD_SUBTLE),
    );
    ui.add_space(6.0);
}

fn section_heading(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title.to_ascii_uppercase())
            .size(11.0)
            .strong()
            .color(GOLD_BRIGHT),
    );
    ui.add_space(3.0);
}

fn draw_telemetry_section(
    ui: &mut egui::Ui,
    studio: &StudioPanelState,
    profiler: &ProfilerHistory,
) {
    section_heading(ui, "Telemetry");

    let fps = if studio.frame_ms > 0.01 {
        1000.0 / studio.frame_ms
    } else if profiler.avg_frame_ms() > 0.01 {
        1000.0 / profiler.avg_frame_ms()
    } else {
        0.0
    };

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{:.1} FPS", fps))
                .strong()
                .color(IVORY),
        );
        ui.separator();
        ui.label(RichText::new(format!("{:.2} ms", studio.frame_ms)).color(IVORY_SOFT));
        ui.separator();
        ui.label(
            RichText::new(format!("p99 {:.1} ms", profiler.p99_frame_ms()))
                .size(11.0)
                .color(IVORY_MUTED),
        );
    });

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Draws: {}", studio.draw_count))
                .size(11.0)
                .color(IVORY_MUTED),
        );
        ui.separator();
        ui.label(
            RichText::new(format!("Peak: {}", profiler.peak_draw_calls()))
                .size(11.0)
                .color(IVORY_MUTED),
        );
        ui.separator();
        ui.label(
            RichText::new(format!("Grass: {}", studio.grass_count))
                .size(11.0)
                .color(IVORY_MUTED),
        );
    });

    if !studio.render_adapter.is_empty() {
        ui.label(
            RichText::new(&studio.render_adapter)
                .size(10.5)
                .color(IVORY_MUTED),
        );
    }

    ui.add_space(4.0);
    draw_profiler_sparkline(ui, profiler);
}

fn draw_profiler_sparkline(ui: &mut egui::Ui, profiler: &ProfilerHistory) {
    let desired = Vec2::new(ui.available_width(), 54.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(rect, CornerRadius::same(2), OBSIDIAN_DEEP);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(0.8, GOLD_DIM),
        StrokeKind::Inside,
    );

    let max_ms = 33.3_f32;
    // 16.67 ms (60 FPS) target line
    let target_y = rect.bottom() - (16.67 / max_ms).clamp(0.0, 1.0) * rect.height();
    painter.line_segment(
        [
            Pos2::new(rect.left() + 2.0, target_y),
            Pos2::new(rect.right() - 2.0, target_y),
        ],
        Stroke::new(0.7, Color32::from_rgba_unmultiplied(112, 192, 128, 120)),
    );

    let count = profiler.len();
    if count >= 2 {
        let denom = (count - 1) as f32;
        let mut points = Vec::with_capacity(count);
        for (idx, sample) in profiler.iter().enumerate() {
            let ms = (sample.sim_dt_ms + sample.render_dt_ms).clamp(0.0, max_ms);
            let x = rect.left() + 2.0 + (idx as f32 / denom) * (rect.width() - 4.0);
            let y = rect.bottom() - 2.0 - (ms / max_ms) * (rect.height() - 4.0);
            points.push(Pos2::new(x, y));
        }
        painter.add(egui::Shape::line(points, Stroke::new(1.3, GOLD_BRIGHT)));
    } else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Waiting for frame samples",
            FontId::proportional(10.0),
            IVORY_MUTED,
        );
    }
}

fn draw_render_graph_section(ui: &mut egui::Ui, inspector: &RenderGraphInspector) {
    section_heading(ui, "Render Graph");
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Frame #{}", inspector.frame_index()))
                .size(11.0)
                .color(IVORY_SOFT),
        );
        ui.separator();
        ui.label(
            RichText::new(format!("Passes: {}", inspector.passes().len()))
                .size(11.0)
                .color(IVORY_MUTED),
        );
        ui.separator();
        ui.label(
            RichText::new(format!("Barriers: {}", inspector.total_barriers()))
                .size(11.0)
                .color(IVORY_MUTED),
        );
    });

    let transient_mb = inspector.total_transient_bytes() as f64 / (1024.0 * 1024.0);
    let aliased_mb = inspector.total_aliased_bytes() as f64 / (1024.0 * 1024.0);
    let saved_mb = inspector.aliasing_savings_bytes() as f64 / (1024.0 * 1024.0);
    ui.label(
        RichText::new(format!(
            "Transient: {transient_mb:.2} MB | Aliased: {aliased_mb:.2} MB (saved {saved_mb:.2} MB)"
        ))
        .size(10.5)
        .color(IVORY_MUTED),
    );

    if !inspector.passes().is_empty() {
        ui.add_space(2.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for pass in inspector.passes() {
                let kb = pass.aliased_bytes as f64 / 1024.0;
                ui.label(
                    RichText::new(format!(
                        "  • {}  ({}b, {:.0} KB)",
                        pass.name, pass.barrier_count, kb
                    ))
                    .size(10.0)
                    .color(IVORY_MUTED),
                );
            }
        });
    }
}

fn studio_labeled_slider(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: core::ops::RangeInclusive<f32>,
    suffix: Option<&str>,
    enabled: bool,
) -> bool {
    let mut changed = false;
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(82.0, 18.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(RichText::new(label).size(10.5).color(IVORY_SOFT));
                },
            );
            // Subtract room for the trailing numeric box and item spacing so resizable Panel::right never grows.
            let remaining = ui.available_width();
            ui.spacing_mut().slider_width = (remaining - 66.0).clamp(64.0, 220.0);
            let mut slider = egui::Slider::new(value, range).trailing_fill(true);
            if let Some(sfx) = suffix {
                slider = slider.suffix(sfx);
            }
            changed = ui.add(slider).changed();
        });
    });
    changed
}

fn draw_scene_inspector_section(
    ui: &mut egui::Ui,
    studio: &mut StudioPanelState,
    actions: &mut StudioPanelActions,
) {
    egui::CollapsingHeader::new(
        RichText::new("SCENE INSPECTOR")
            .size(11.0)
            .strong()
            .color(GOLD_BRIGHT),
    )
    .id_salt("studio_scene_inspector")
    .default_open(true)
    .show(ui, |ui| {
        ui.checkbox(&mut studio.picking_enabled, "Enable 3D Picking");
        ui.add_space(3.0);

        if let Some(label) = studio.selected_entity_label.as_deref() {
            Frame::new()
                .fill(OBSIDIAN_CARD)
                .stroke(Stroke::new(0.9, GOLD_MID))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(RichText::new(label).size(11.5).strong().color(GOLD_BRIGHT));
                });
            ui.add_space(4.0);

            let mut transform_changed = false;
            ui.columns(3, |cols| {
                cols[0].horizontal(|ui| {
                    ui.label(RichText::new("X").size(10.5).color(HP_CRIMSON_GLOW));
                    transform_changed |= ui
                        .add(
                            egui::DragValue::new(&mut studio.selected_position[0])
                                .speed(0.1)
                                .fixed_decimals(2),
                        )
                        .changed();
                });
                cols[1].horizontal(|ui| {
                    ui.label(RichText::new("Y").size(10.5).color(STAMINA_EMERALD_GLOW));
                    transform_changed |= ui
                        .add(
                            egui::DragValue::new(&mut studio.selected_position[1])
                                .speed(0.1)
                                .fixed_decimals(2),
                        )
                        .changed();
                });
                cols[2].horizontal(|ui| {
                    ui.label(RichText::new("Z").size(10.5).color(FP_CERULEAN_GLOW));
                    transform_changed |= ui
                        .add(
                            egui::DragValue::new(&mut studio.selected_position[2])
                                .speed(0.1)
                                .fixed_decimals(2),
                        )
                        .changed();
                });
            });

            transform_changed |= studio_labeled_slider(
                ui,
                "Yaw",
                &mut studio.selected_yaw_deg,
                -180.0..=180.0,
                Some("°"),
                true,
            );
            transform_changed |= studio_labeled_slider(
                ui,
                "Scale",
                &mut studio.selected_scale,
                0.2..=4.0,
                None,
                true,
            );

            if transform_changed {
                actions.commit_selected_transform = true;
            }
        } else {
            ui.label(
                RichText::new("No entity selected")
                    .size(10.5)
                    .color(IVORY_MUTED),
            );
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    studio.undo_count > 0,
                    egui::Button::new(format!("Undo ({})", studio.undo_count)),
                )
                .clicked()
            {
                actions.undo_transform = true;
            }
            if ui
                .add_enabled(
                    studio.redo_count > 0,
                    egui::Button::new(format!("Redo ({})", studio.redo_count)),
                )
                .clicked()
            {
                actions.redo_transform = true;
            }
        });

        ui.horizontal(|ui| {
            if ui.button("Export JSON").clicked() {
                actions.export_scene_json = true;
            }
            if ui.button("Import JSON").clicked() {
                actions.import_scene_json = true;
            }
        });

        if !studio.scene_json_status.is_empty() {
            ui.label(
                RichText::new(&studio.scene_json_status)
                    .size(10.5)
                    .color(IVORY_MUTED),
            );
        }
    });
}

fn draw_lighting_section(
    ui: &mut egui::Ui,
    studio: &mut StudioPanelState,
    actions: &mut StudioPanelActions,
) {
    section_heading(ui, "Atmosphere & Lighting");

    if !studio.mood_names.is_empty() {
        let current_name = studio
            .mood_names
            .get(studio.mood_index)
            .cloned()
            .unwrap_or_else(|| "Custom".to_owned());
        ui.horizontal(|ui| {
            ui.label(RichText::new("Mood").size(11.5).color(IVORY_SOFT));
            egui::ComboBox::from_id_salt("studio_mood_combo")
                .width(180.0)
                .selected_text(current_name)
                .show_ui(ui, |ui| {
                    for (idx, name) in studio.mood_names.iter().enumerate() {
                        if ui
                            .selectable_label(studio.mood_index == idx, name)
                            .clicked()
                            && studio.mood_index != idx
                        {
                            studio.mood_index = idx;
                            actions.mood_changed = Some(idx);
                        }
                    }
                });
        });
    }

    studio_labeled_slider(
        ui,
        "Sun Elev",
        &mut studio.sun_elevation_deg,
        2.0..=88.0,
        Some("°"),
        true,
    );
    studio_labeled_slider(
        ui,
        "Sun Azim",
        &mut studio.sun_azimuth_deg,
        -180.0..=180.0,
        Some("°"),
        true,
    );
    studio_labeled_slider(ui, "Fog", &mut studio.fog_density, 0.0..=0.05, None, true);
    studio_labeled_slider(
        ui,
        "Bloom",
        &mut studio.bloom_intensity,
        0.0..=2.0,
        None,
        true,
    );
    studio_labeled_slider(ui, "Exposure", &mut studio.exposure, 0.2..=3.0, None, true);

    ui.add_space(4.0);
    ui.label(
        RichText::new("RENDERING EFFECTS")
            .size(10.0)
            .strong()
            .color(GOLD_BRIGHT),
    );
    ui.checkbox(&mut studio.enable_ssao, "SSAO");
    studio_labeled_slider(
        ui,
        "SSAO Strength",
        &mut studio.ssao_strength,
        0.0..=1.5,
        None,
        studio.enable_ssao,
    );
    ui.checkbox(&mut studio.enable_god_rays, "Volumetric God-Rays");
    studio_labeled_slider(
        ui,
        "God-Ray Int.",
        &mut studio.god_ray_intensity,
        0.0..=1.5,
        None,
        studio.enable_god_rays,
    );
    ui.checkbox(&mut studio.enable_normal_maps, "PBR Normal Maps");
}

fn draw_debug_and_sculpt_section(ui: &mut egui::Ui, studio: &mut StudioPanelState) {
    section_heading(ui, "Debug & Terrain Sculpt");
    ui.checkbox(&mut studio.show_debug_wireframes, "Wireframe / Bounds (F5)");
    ui.checkbox(&mut studio.sculpt_enabled, "Terrain Sculpt Brush");

    if studio.sculpt_enabled {
        let selected_label = SCULPT_MODES
            .get(studio.sculpt_mode_index)
            .copied()
            .unwrap_or("Raise");
        ui.horizontal(|ui| {
            ui.label(RichText::new("Brush").size(11.5).color(IVORY_SOFT));
            egui::ComboBox::from_id_salt("studio_sculpt_mode")
                .width(150.0)
                .selected_text(selected_label)
                .show_ui(ui, |ui| {
                    for (idx, mode_name) in SCULPT_MODES.iter().enumerate() {
                        if ui
                            .selectable_label(studio.sculpt_mode_index == idx, *mode_name)
                            .clicked()
                        {
                            studio.sculpt_mode_index = idx;
                        }
                    }
                });
        });
    }
}

fn draw_audio_section(ui: &mut egui::Ui, studio: &mut StudioPanelState) {
    section_heading(ui, "Audio");
    ui.checkbox(&mut studio.audio_muted, "Mute");
    studio_labeled_slider(
        ui,
        "Volume",
        &mut studio.master_volume,
        0.0..=1.0,
        None,
        !studio.audio_muted,
    );
}

fn draw_script_section(
    ui: &mut egui::Ui,
    studio: &StudioPanelState,
    hot_reload: &HotReloadMonitor,
    actions: &mut StudioPanelActions,
) {
    section_heading(ui, "Script & Hot-Reload");
    if !studio.script_status.is_empty() {
        ui.label(
            RichText::new(&studio.script_status)
                .size(11.0)
                .color(IVORY_SOFT),
        );
    }

    if ui.button("Hot-Reload Script (F2)").clicked() {
        actions.hot_reload_script = true;
    }

    if let Some(latest) = hot_reload.latest() {
        let color = if latest.succeeded {
            STATUS_OK
        } else {
            STATUS_ERR
        };
        let state_label = if latest.succeeded { "OK" } else { "ERR" };
        ui.label(
            RichText::new(format!("[{state_label}] {}", latest.target))
                .size(10.5)
                .color(color),
        );
        if let Some(err) = latest.error.as_deref() {
            ui.label(RichText::new(err).size(10.0).color(STATUS_ERR));
        }
    }
}

fn draw_world_telemetry_plate(
    painter: &Painter,
    viewport: Rect,
    hud: &GameHudFrame,
    studio_visible: bool,
) {
    let Some(t) = hud.world_telemetry.as_ref() else {
        return;
    };
    if studio_visible || hud.world_atlas.as_ref().is_some_and(|a| a.open) {
        return;
    }

    let plate_w = (viewport.width() * 0.36).clamp(320.0, 480.0);
    let plate_h = 46.0;
    let rect = Rect::from_min_size(
        Pos2::new(viewport.center().x - plate_w * 0.5, viewport.top() + 18.0),
        Vec2::new(plate_w, plate_h),
    );

    painter.rect_filled(
        rect.expand(2.0),
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(0, 0, 0, 118),
    );
    painter.rect_filled(rect, CornerRadius::same(2), OBSIDIAN_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(2),
        Stroke::new(1.0, GOLD_DIM),
        StrokeKind::Inside,
    );

    let mode_tag = if t.auto_tour_active {
        "AUTO-TOUR".to_owned()
    } else {
        t.travel_mode_label.to_ascii_uppercase()
    };
    let top_line = format!(
        "{}   •   {}   •   {:.0} km2",
        t.region_name.to_ascii_uppercase(),
        mode_tag,
        t.world_area_km2
    );
    painter.text(
        Pos2::new(rect.center().x, rect.top() + 14.0),
        Align2::CENTER_CENTER,
        top_line,
        FontId::proportional(11.0),
        GOLD_BRIGHT,
    );

    let coords_km_x = t.world_coords_m[0] / 1000.0;
    let coords_km_z = t.world_coords_m[2] / 1000.0;
    let bottom_line = format!(
        "X {:+.2}km  Z {:+.2}km  Elev {:.0}m   |   Tris {}k   Cells {}/{}   Landmarks {}",
        coords_km_x,
        coords_km_z,
        t.world_coords_m[1],
        t.terrain_triangles / 1000,
        t.active_cells,
        format_with_commas(u64::from(t.total_cells)),
        t.visible_landmarks
    );
    painter.text(
        Pos2::new(rect.center().x, rect.top() + 32.0),
        Align2::CENTER_CENTER,
        bottom_line,
        FontId::proportional(9.8),
        IVORY_SOFT,
    );
}

fn draw_world_atlas_modal(
    ui: &mut egui::Ui,
    viewport: Rect,
    atlas: &WorldAtlasHud,
    actions: &mut StudioPanelActions,
) {
    let win_frame = Frame::new()
        .fill(OBSIDIAN_PANEL)
        .stroke(Stroke::new(1.5, GOLD_MID))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(16, 14));

    ui.painter().rect_filled(
        viewport,
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(4, 4, 7, 148),
    );
    let modal_w = 736.0_f32.min((viewport.width() - 32.0).max(320.0));
    let modal_h = 504.0_f32.min((viewport.height() - 32.0).max(240.0));
    let modal_rect = Rect::from_center_size(viewport.center(), Vec2::new(modal_w, modal_h));
    ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect), |ui| {
        win_frame.show(ui, |ui| {
            // Header row
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(space_uppercase(&atlas.world_title))
                            .size(16.0)
                            .strong()
                            .color(GOLD_BRIGHT),
                    );
                    ui.label(
                        RichText::new(&atlas.world_subtitle)
                            .size(10.5)
                            .color(IVORY_MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Close [M]").clicked() {
                        actions.close_world_atlas = true;
                    }
                });
            });
            draw_gold_rule(ui);

            ui.horizontal(|ui| {
                // Left: Interactive procedural world map canvas
                let map_size = Vec2::splat(412.0);
                let (map_rect, map_response) =
                    ui.allocate_exact_size(map_size, egui::Sense::click());
                let painter = ui.painter_at(map_rect);

                painter.rect_filled(map_rect, CornerRadius::same(2), OBSIDIAN_DEEP);
                painter.rect_stroke(
                    map_rect,
                    CornerRadius::same(2),
                    Stroke::new(1.0, GOLD_DIM),
                    StrokeKind::Inside,
                );

                // Coordinate grid (6 divisions -> ~4.1 km per cell)
                let grid_divs = 6_usize;
                for i in 1..grid_divs {
                    let frac = i as f32 / grid_divs as f32;
                    let gx = map_rect.left() + frac * map_rect.width();
                    let gy = map_rect.top() + frac * map_rect.height();
                    let grid_col = Color32::from_rgba_unmultiplied(120, 102, 68, 42);
                    painter.line_segment(
                        [
                            Pos2::new(gx, map_rect.top()),
                            Pos2::new(gx, map_rect.bottom()),
                        ],
                        Stroke::new(0.8, grid_col),
                    );
                    painter.line_segment(
                        [
                            Pos2::new(map_rect.left(), gy),
                            Pos2::new(map_rect.right(), gy),
                        ],
                        Stroke::new(0.8, grid_col),
                    );
                }

                // Cardinal labels
                for (lbl, pos, align) in [
                    (
                        "N",
                        Pos2::new(map_rect.center().x, map_rect.top() + 8.0),
                        Align2::CENTER_TOP,
                    ),
                    (
                        "S",
                        Pos2::new(map_rect.center().x, map_rect.bottom() - 8.0),
                        Align2::CENTER_BOTTOM,
                    ),
                    (
                        "W",
                        Pos2::new(map_rect.left() + 8.0, map_rect.center().y),
                        Align2::LEFT_CENTER,
                    ),
                    (
                        "E",
                        Pos2::new(map_rect.right() - 8.0, map_rect.center().y),
                        Align2::RIGHT_CENTER,
                    ),
                ] {
                    painter.text(pos, align, lbl, FontId::proportional(10.5), GOLD_DIM);
                }

                // River polyline
                if atlas.river_polyline_norm.len() >= 2 {
                    let pts: Vec<Pos2> = atlas
                        .river_polyline_norm
                        .iter()
                        .map(|&[u, v]| {
                            Pos2::new(
                                map_rect.left() + u.clamp(0.0, 1.0) * map_rect.width(),
                                map_rect.top() + v.clamp(0.0, 1.0) * map_rect.height(),
                            )
                        })
                        .collect();
                    for seg in pts.windows(2) {
                        painter.line_segment(
                            [seg[0], seg[1]],
                            Stroke::new(14.0, Color32::from_rgba_unmultiplied(44, 62, 92, 96)),
                        );
                        painter.line_segment(
                            [seg[0], seg[1]],
                            Stroke::new(5.5, Color32::from_rgba_unmultiplied(88, 126, 174, 155)),
                        );
                    }
                }

                // Draw landmarks first, then clickable fast-travel beacons
                let pointer_pos = map_response.hover_pos();
                let clicked_pos = if map_response.clicked() {
                    map_response.interact_pointer_pos()
                } else {
                    None
                };

                for marker in &atlas.markers {
                    let mp = Pos2::new(
                        map_rect.left() + marker.norm_xz[0].clamp(0.02, 0.98) * map_rect.width(),
                        map_rect.top() + marker.norm_xz[1].clamp(0.02, 0.98) * map_rect.height(),
                    );
                    match marker.kind {
                        WorldMarkerKind::Landmark => {
                            draw_diamond(
                                &painter,
                                mp,
                                5.5,
                                Color32::from_rgba_unmultiplied(128, 114, 92, 165),
                                Stroke::new(1.0, IVORY_MUTED),
                            );
                        }
                        WorldMarkerKind::FastTravel => {
                            let hovered = pointer_pos.is_some_and(|p| p.distance(mp) <= 13.0);
                            if clicked_pos.is_some_and(|p| p.distance(mp) <= 13.0) {
                                actions.fast_travel_marker_id = Some(marker.id.clone());
                            }
                            let halo_r = if hovered { 13.0 } else { 9.5 };
                            painter.circle_filled(
                                mp,
                                halo_r,
                                Color32::from_rgba_unmultiplied(
                                    228,
                                    184,
                                    86,
                                    if hovered { 92 } else { 44 },
                                ),
                            );
                            draw_diamond(
                                &painter,
                                mp,
                                if hovered { 6.5 } else { 5.2 },
                                GOLD_BRIGHT,
                                Stroke::new(1.0, OBSIDIAN_DEEP),
                            );
                            let (lbl_pos, lbl_align) = if marker.norm_xz[1] > 0.56
                                && marker.norm_xz[1] < 0.64
                                && marker.norm_xz[0] > 0.45
                            {
                                (Pos2::new(mp.x + 8.0, mp.y + 10.5), Align2::LEFT_TOP)
                            } else if marker.norm_xz[0] < 0.25 {
                                (Pos2::new(mp.x + 10.0, mp.y), Align2::LEFT_CENTER)
                            } else {
                                (Pos2::new(mp.x, mp.y - 10.5), Align2::CENTER_BOTTOM)
                            };
                            painter.text(
                                lbl_pos,
                                lbl_align,
                                &marker.label,
                                FontId::proportional(if hovered { 10.5 } else { 9.0 }),
                                if hovered { Color32::WHITE } else { IVORY_SOFT },
                            );
                        }
                    }
                }

                // Player directional chevron
                let pp = Pos2::new(
                    map_rect.left() + atlas.player_norm_xz[0].clamp(0.02, 0.98) * map_rect.width(),
                    map_rect.top() + atlas.player_norm_xz[1].clamp(0.02, 0.98) * map_rect.height(),
                );
                let sin_y = atlas.player_yaw_rad.sin();
                let cos_y = atlas.player_yaw_rad.cos();
                let fwd = Vec2::new(-sin_y, -cos_y);
                let side = Vec2::new(cos_y, -sin_y);
                let chevron = vec![
                    pp + fwd * 10.0,
                    pp - fwd * 6.0 + side * 6.0,
                    pp - fwd * 2.0,
                    pp - fwd * 6.0 - side * 6.0,
                ];
                painter.add(egui::Shape::convex_polygon(
                    chevron,
                    Color32::from_rgb(92, 224, 188),
                    Stroke::new(1.2, OBSIDIAN_DEEP),
                ));

                // Scale bar bottom-left
                let sb_y = map_rect.bottom() - 16.0;
                let sb_x = map_rect.left() + 14.0;
                let sb_len = map_rect.width() * 0.20;
                painter.line_segment(
                    [Pos2::new(sb_x, sb_y), Pos2::new(sb_x + sb_len, sb_y)],
                    Stroke::new(1.6, GOLD_BRIGHT),
                );
                painter.text(
                    Pos2::new(sb_x, sb_y - 4.0),
                    Align2::LEFT_BOTTOM,
                    format!(
                        "{:.1} km  ({:.1} km span • {:.0} km2)",
                        (atlas.span_meters * 0.20) / 1000.0,
                        atlas.span_meters / 1000.0,
                        atlas.area_km2
                    ),
                    FontId::proportional(9.5),
                    IVORY_SOFT,
                );

                ui.add_space(12.0);

                // Right: Fast-travel directory & travel mode selector
                ui.vertical(|ui| {
                    ui.set_min_width(248.0);
                    ui.set_max_width(268.0);

                    section_heading(ui, "Traversal Mode [X]");
                    ui.horizontal(|ui| {
                        for (idx, label) in [(0_u8, "On Foot"), (1, "Steed"), (2, "Aerial")] {
                            let selected = atlas.active_travel_mode == idx;
                            let btn = egui::Button::new(
                                RichText::new(label).size(11.0).color(if selected {
                                    GOLD_BRIGHT
                                } else {
                                    IVORY_SOFT
                                }),
                            );
                            if ui.add(btn).clicked() {
                                actions.set_travel_mode = Some(idx);
                            }
                        }
                    });
                    let tour_label = if atlas.auto_tour_active {
                        "Stop Auto-Tour [T]"
                    } else {
                        "Start Auto-Tour [T]"
                    };
                    if ui.button(tour_label).clicked() {
                        actions.toggle_auto_tour = true;
                    }

                    ui.add_space(8.0);
                    section_heading(ui, "Sites of Grace — Click to Warp");

                    ScrollArea::vertical()
                        .id_salt("atlas_warp_list")
                        .max_height(300.0)
                        .show(ui, |ui| {
                            for marker in atlas
                                .markers
                                .iter()
                                .filter(|m| m.kind == WorldMarkerKind::FastTravel)
                            {
                                let du = marker.norm_xz[0] - atlas.player_norm_xz[0];
                                let dv = marker.norm_xz[1] - atlas.player_norm_xz[1];
                                let dist_km =
                                    (du * du + dv * dv).sqrt() * atlas.span_meters / 1000.0;
                                Frame::new()
                                    .fill(OBSIDIAN_CARD)
                                    .stroke(Stroke::new(0.8, GOLD_DIM))
                                    .corner_radius(CornerRadius::same(2))
                                    .inner_margin(Margin::symmetric(8, 5))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                ui.label(
                                                    RichText::new(&marker.label)
                                                        .size(11.5)
                                                        .color(GOLD_BRIGHT),
                                                );
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} • {:.1} km • {:.0}m",
                                                        marker.region, dist_km, marker.elevation_m
                                                    ))
                                                    .size(9.5)
                                                    .color(IVORY_MUTED),
                                                );
                                            });
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui.button("Warp").clicked() {
                                                        actions.fast_travel_marker_id =
                                                            Some(marker.id.clone());
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        });
                });
            });
        });
    });
}

fn draw_encounter_actions_section(ui: &mut egui::Ui, actions: &mut StudioPanelActions) {
    section_heading(ui, "Session & Encounter");
    ui.horizontal(|ui| {
        if ui.button("Save Slot").clicked() {
            actions.save_slot = true;
        }
        if ui.button("Load Slot").clicked() {
            actions.load_slot = true;
        }
    });
    ui.horizontal(|ui| {
        if ui.button("Reset Encounter").clicked() {
            actions.reset_encounter = true;
        }
        if ui.button("Toggle Phase 2").clicked() {
            actions.toggle_boss_phase2 = true;
        }
    });
}

#[cfg(all(test, not(target_arch = "wasm32"), feature = "native-player"))]
mod attachment_tests {
    use super::*;
    use pp_base::{EngineError, EngineResult};
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    fn validation_result(device: &wgpu::Device, scope: wgpu::ErrorScopeGuard) -> EngineResult<()> {
        let mut future = std::pin::pin!(scope.pop());
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .map_err(|err| EngineError::Internal(err.to_string()))?;
        match Future::poll(future.as_mut(), &mut Context::from_waker(Waker::noop())) {
            Poll::Ready(None) => Ok(()),
            Poll::Ready(Some(err)) => Err(EngineError::Internal(err.to_string())),
            Poll::Pending => Err(EngineError::Internal(
                "GPU validation scope did not complete".into(),
            )),
        }
    }

    fn attachment(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("overlay resize test target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    #[test]
    fn stale_offscreen_size_does_not_exceed_attachment() -> EngineResult<()> {
        let renderer = pp_render::GpuSceneRenderer::new_headless(97, 65)?;
        let device = renderer.device();
        let queue = renderer.queue();
        let format = renderer.surface_format();
        let mut overlay = EguiOverlayRenderer::new_offscreen(device, format);
        let texture = attachment(device, format, 97, 65);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _ = overlay.render_offscreen(
            device,
            queue,
            &mut encoder,
            &view,
            (1428, 1100),
            &GameHudFrame::default(),
            &mut StudioPanelState::default(),
            &ProfilerHistory::default(),
            &RenderGraphInspector::default(),
            &HotReloadMonitor::default(),
        );
        queue.submit(Some(encoder.finish()));
        validation_result(device, scope)
    }
    #[test]
    fn attachment_resize_and_fractional_scale_keep_hud_visible() -> EngineResult<()> {
        let renderer = pp_render::GpuSceneRenderer::new_headless(97, 65)?;
        let device = renderer.device();
        let queue = renderer.queue();
        let format = renderer.surface_format();
        let mut overlay = EguiOverlayRenderer::new_offscreen(device, format);
        let hud = GameHudFrame {
            hp: 75.0,
            max_hp: 100.0,
            hp_delayed: 90.0,
            fp: 40.0,
            max_fp: 50.0,
            stamina: 90.0,
            max_stamina: 100.0,
            currency_label: "Runes".into(),
            currency_value: 1234,
            ..GameHudFrame::default()
        };
        let mut studio = StudioPanelState::default();
        let profiler = ProfilerHistory::default();
        let graph = RenderGraphInspector::default();
        let hot_reload = HotReloadMonitor::default();
        for (index, (width, height, scale, requested)) in [
            (193, 117, 1.25, (1428, 1100)),
            (97, 65, 1.5, (193, 117)),
            (211, 139, 1.25, (97, 65)),
        ]
        .into_iter()
        .enumerate()
        {
            let texture = attachment(device, format, width, height);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            assert!(attachment_extent(&view, (0, height)).is_none());
            let size = attachment_extent(&view, requested)
                .ok_or_else(|| EngineError::Internal("missing attachment extent".into()))?;
            assert_eq!(size, [width, height]);
            if index == 1 {
                overlay.ctx.set_zoom_factor(1.2);
            }
            let zoom = overlay.ctx.zoom_factor();
            let mut raw = RawInput::default();
            prepare_attachment_input(&mut raw, size, scale, zoom);
            let rect = raw
                .screen_rect
                .ok_or_else(|| EngineError::Internal("missing logical viewport".into()))?;
            assert!((rect.width() * scale * zoom - width as f32).abs() < 1e-4);
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let _ = overlay.render_frame(RenderFrameArgs {
                device,
                queue,
                encoder: &mut encoder,
                view: &view,
                raw_input: raw,
                size_in_pixels: size,
                hud: &hud,
                studio: &mut studio,
                profiler: &profiler,
                graph_inspector: &graph,
                hot_reload: &hot_reload,
            });
            assert!(
                (overlay.ctx.pixels_per_point() - scale * overlay.ctx.zoom_factor()).abs() < 1e-5
            );
            let padded = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
                * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("overlay test readback"),
                size: u64::from(padded) * u64::from(height),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(height),
                    },
                },
                texture.size(),
            );
            queue.submit(Some(encoder.finish()));
            validation_result(device, scope)?;
            let slice = readback.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
            device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: None,
                })
                .map_err(|err| EngineError::Internal(err.to_string()))?;
            rx.recv()
                .map_err(|err| EngineError::Internal(err.to_string()))?
                .map_err(|err| EngineError::Internal(err.to_string()))?;
            let bytes = slice
                .get_mapped_range()
                .map_err(|err| EngineError::Internal(err.to_string()))?;
            let painted = bytes
                .chunks_exact(padded as usize)
                .flat_map(|row| row[..(width * 4) as usize].as_chunks::<4>().0.iter())
                .filter(|pixel| pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0)
                .count();
            drop(bytes);
            readback.unmap();
            assert!(painted > 20, "empty HUD attachment {width}x{height}");
            eprintln!(
                "overlay resize {width}x{height}: scale={} zoom={} painted_pixels={painted}",
                scale,
                overlay.ctx.zoom_factor()
            );
        }
        // The parent extent cannot reveal which mip a view selected. Never
        // use it to scissor multi-mip views.
        let multi = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("unsupported multi-mip attachment"),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 2,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = multi.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 1,
            mip_level_count: Some(1),
            ..Default::default()
        });
        assert!(attachment_extent(&view, (64, 64)).is_none());
        Ok(())
    }
}
