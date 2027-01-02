//! Live window runner (`PlayPilot: Ashen Gate`) for native desktop and browser
//! WebGPU + WASM, plus native offscreen screenshot/benchmark exporters.

pub mod cape;
pub mod combat_live;
mod grass_patch;
pub mod renderer_bridge;
pub mod systems;
#[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
pub mod web_storage;
pub mod world_builder;

/// Long-distance vista uses reversed depth and physical aerial perspective.
/// Use the canonical camera height before render-origin rebasing.
fn configure_vista_rendering(
    renderer: &mut pp_render::GpuSceneRenderer,
    state: &combat_live::AshenGameState,
) -> pp_base::EngineResult<()> {
    renderer.set_procedural_material_origin(state.render_origin)?;
    let weight = state.aerial_blend_weight();
    let aerial = if weight > 0.0 {
        Some(
            pp_render::AerialPerspective::earth_like(state.camera_world_pos.y)?
                .with_blend_weight(weight)?,
        )
    } else {
        None
    };
    renderer.set_depth_mode(if state.open_world_vista_mode {
        pp_render::SceneDepthMode::ReverseInfinite
    } else {
        pp_render::SceneDepthMode::ForwardFinite
    });
    renderer.set_aerial_perspective(aerial);
    Ok(())
}

/// Publish every pending clipmap dependency as one GPU transaction. On
/// failure retain the dirty set; callers must skip rendering and retry.
fn upload_clipmap_batch(
    state: &mut combat_live::AshenGameState,
    renderer: &mut pp_render::GpuSceneRenderer,
    assets: &world_builder::AshenWorldAssets,
) -> pp_base::EngineResult<()> {
    if state.clipmap.grass_cover() != state.vista_grass_cover {
        state.refresh_clipmap([state.camera_world_pos.x, state.camera_world_pos.z], true)?;
    }
    let mut replacements = Vec::with_capacity(state.dirty_clipmap_rings.len());
    for &level in &state.dirty_clipmap_rings {
        let mesh = state.clipmap.mesh(level).ok_or_else(|| {
            pp_base::EngineError::Internal("missing committed clipmap mesh".into())
        })?;
        let id = assets
            .clipmap_ring_meshes
            .get(level)
            .copied()
            .ok_or_else(|| pp_base::EngineError::Internal("missing clipmap mesh handle".into()))?;
        replacements.push((id, mesh));
    }
    renderer.replace_mesh_batch(&replacements)?;
    state.dirty_clipmap_rings.clear();
    Ok(())
}

#[derive(Debug, Default)]
pub(super) struct GrassSelection {
    view: Option<pp_render::FoliageCullView>,
    selected: Vec<pp_render::FoliageInstanceGpu>,
    pub(super) reference: bool,
    considered: usize,
    excluded: usize,
    tests: usize,
    elapsed_us: u64,
}
fn same_grass_rows(
    a: &[pp_render::FoliageInstanceGpu],
    b: &[pp_render::FoliageInstanceGpu],
) -> bool {
    let bits = |r: &pp_render::FoliageInstanceGpu| {
        [
            r.position.x,
            r.position.y,
            r.position.z,
            r.scale,
            r.height_mul,
            r.yaw,
            r.phase,
            r.color[0],
            r.color[1],
            r.color[2],
            r.tip_boost,
        ]
        .map(f32::to_bits)
    };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| bits(a) == bits(b))
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
impl GrassSelection {
    fn summary(&self) -> (usize, usize, usize, usize, u64) {
        (
            self.considered,
            self.selected.len(),
            self.excluded,
            self.tests,
            self.elapsed_us,
        )
    }
}

/// The authored disk extends at most 72 m from the canonical origin.
/// A rolling 16 m / radius-four cell window extends at most 80 m per axis.
/// Keep the authored pool in a conservative local overlap guard: window
/// diagonal, existing 95 m camera shadow range, and 8 m deformation margin.
/// Distant representation and arbitrary long-range shadows are separate policies.
fn sanctuary_grass_near(camera: pp_base::DVec3) -> bool {
    camera.is_finite()
        && camera.x.hypot(camera.z) <= 72.0 + 80.0 * std::f64::consts::SQRT_2 + 95.0 + 8.0
}

/// Publish only after the committed terrain GPU batch has succeeded. Slot
/// zero retains the authored pool; the rolling vista layer owns a separate
/// explicit supplemental row slot. The returned count measures queue writes.
fn refresh_vista_grass_inner(
    state: &mut combat_live::AshenGameState,
    renderer: &mut pp_render::GpuSceneRenderer,
    assets: &world_builder::AshenWorldAssets,
    settle: bool,
    medium: bool,
) -> pp_base::EngineResult<usize> {
    debug_assert!(state.dirty_clipmap_rings.is_empty());
    if !state.render_origin.is_finite() {
        return Err(pp_base::EngineError::InvalidArgument(
            "nonfinite foliage origin".into(),
        ));
    }
    renderer.set_foliage_shadows(true);
    let sanctuary_visible = sanctuary_grass_near(state.camera_world_pos);
    let sanctuary_bytes =
        if sanctuary_visible && state.sanctuary_grass_origin != state.render_origin {
            let mut rows = assets.sanctuary_grass.clone();
            for row in &mut rows {
                row.position = (row.position.as_dvec3() - state.render_origin).as_vec3();
                if !row.position.is_finite() {
                    return Err(pp_base::EngineError::InvalidArgument(
                        "nonfinite authored foliage projection".into(),
                    ));
                }
            }
            renderer.update_foliage_instances(&rows);
            state.sanctuary_grass_origin = state.render_origin;
            rows.len() * 48
        } else {
            0
        };
    state.sanctuary_grass_visible = sanctuary_visible;
    if !state.vista_grass_blades {
        if let Some(id) = state.vista_grass_batch {
            renderer.update_foliage_batch(id, &[])?;
        }
        state.vista_grass_uploaded = false;
        state.vista_grass_upload_dirty = true;
        let reference = state.vista_grass_selection.reference;
        state.vista_grass_selection = GrassSelection {
            reference,
            ..Default::default()
        };
        return Ok(sanctuary_bytes);
    }
    let local = |x: f32, z: f32| state.terrain.height_at(x, z);
    let camera = [state.camera_world_pos.x, state.camera_world_pos.z];
    let changed = if medium {
        let changed = state.vista_grass.update_with_medium(
            camera,
            state.render_origin,
            &state.clipmap,
            Some(&local),
            settle,
        );
        state.medium_grass_dirty |= changed;
        changed
    } else {
        state.vista_grass.update(
            camera,
            state.render_origin,
            &state.clipmap,
            Some(&local),
            settle,
        )
    };
    let source = if medium {
        state.vista_grass.owned_near_rows()
    } else {
        state.vista_grass.rows()
    };
    let view = if state.vista_grass_selection.reference {
        pp_render::FoliageCullView::default()
    } else {
        renderer.foliage_batch_cull_view(
            assets.vista_grass_mesh,
            renderer_bridge::scene_camera(state),
            false,
        )
    };
    let selection = &mut state.vista_grass_selection;
    selection.considered = source.len();
    selection.tests = 0;
    selection.elapsed_us = 0;
    if changed
        || !state.vista_grass_uploaded
        || state.vista_grass_upload_dirty
        || selection.view != Some(view)
    {
        let started = web_time::Instant::now();
        let rows: Vec<_> = source
            .iter()
            .map(|row| pp_render::FoliageInstanceGpu {
                position: row.position,
                scale: row.scale,
                height_mul: row.height_mul,
                yaw: row.yaw,
                phase: row.phase,
                color: row.color,
                tip_boost: row.tip_boost,
            })
            .filter(|row| view.may_be_visible(row))
            .collect();
        let write = !same_grass_rows(&rows, &selection.selected)
            || !state.vista_grass_uploaded
            || state.vista_grass_upload_dirty;
        // On a checked upload error callers skip the frame; retain dirty
        // state so a retry re-publishes even if the field has not changed.
        state.vista_grass_upload_dirty = true;
        let bytes = if write {
            if state.vista_grass_batch.is_none() && !rows.is_empty() {
                state.vista_grass_batch = Some(renderer.create_foliage_batch()?);
            }
            if let Some(id) = state.vista_grass_batch {
                renderer.update_foliage_batch(id, &rows)?.written_bytes
            } else {
                0
            }
        } else {
            0
        };
        selection.tests = selection.considered;
        selection.excluded = selection.considered - rows.len();
        selection.view = Some(view);
        selection.elapsed_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        selection.selected = rows;
        state.vista_grass_uploaded = true;
        state.vista_grass_upload_dirty = false;
        return Ok(sanctuary_bytes + bytes);
    }
    Ok(sanctuary_bytes)
}

/// Historical isolated near-layer diagnostic; live and named screenshot paths
/// explicitly publish both bounded tiers.
#[cfg(test)]
fn refresh_vista_grass(
    state: &mut combat_live::AshenGameState,
    renderer: &mut pp_render::GpuSceneRenderer,
    assets: &world_builder::AshenWorldAssets,
    settle: bool,
) -> pp_base::EngineResult<usize> {
    refresh_vista_grass_inner(state, renderer, assets, settle, false)
}

fn refresh_world_grass(
    state: &mut combat_live::AshenGameState,
    renderer: &mut pp_render::GpuSceneRenderer,
    assets: &world_builder::AshenWorldAssets,
    settle: bool,
) -> pp_base::EngineResult<usize> {
    let near_bytes = refresh_vista_grass_inner(state, renderer, assets, settle, true)?;
    if !state.vista_grass_blades {
        if let Some(id) = state.medium_grass_batch {
            renderer.update_foliage_batch(id, &[])?;
        }
        state.medium_grass_selection = GrassSelection::default();
        state.medium_grass_dirty = true;
        return Ok(near_bytes);
    }
    let view = if state.vista_grass_selection.reference {
        pp_render::FoliageCullView::default()
    } else {
        renderer.foliage_batch_cull_view(
            assets.vista_grass_mesh,
            renderer_bridge::scene_camera(state),
            false,
        )
    };
    let selection = &mut state.medium_grass_selection;
    selection.considered = state.vista_grass.medium_rows().len();
    selection.tests = 0;
    selection.elapsed_us = 0;
    if state.medium_grass_dirty || selection.view != Some(view) {
        let started = web_time::Instant::now();
        let rows: Vec<_> = state
            .vista_grass
            .medium_rows()
            .iter()
            .map(|row| pp_render::FoliageInstanceGpu {
                position: row.position,
                scale: row.scale,
                height_mul: row.height_mul,
                yaw: row.yaw,
                phase: row.phase,
                color: row.color,
                tip_boost: row.tip_boost,
            })
            .filter(|row| view.may_be_visible(row))
            .collect();
        state.medium_grass_dirty = true;
        if state.medium_grass_batch.is_none() && !rows.is_empty() {
            state.medium_grass_batch = Some(renderer.create_foliage_batch()?);
        }
        let bytes = if let Some(id) = state.medium_grass_batch {
            renderer.update_foliage_batch(id, &rows)?.written_bytes
        } else {
            0
        };
        selection.tests = selection.considered;
        selection.excluded = selection.considered - rows.len();
        selection.elapsed_us = started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
        selection.view = Some(view);
        selection.selected = rows;
        state.medium_grass_dirty = false;
        return Ok(near_bytes + bytes);
    }
    Ok(near_bytes)
}

/// Production-only optional layer follows the checked mandatory old tiers.
fn refresh_grass_with_patch(
    state: &mut combat_live::AshenGameState,
    renderer: &mut pp_render::GpuSceneRenderer,
    assets: &world_builder::AshenWorldAssets,
    settle: bool,
) -> pp_base::EngineResult<usize> {
    let mandatory = refresh_world_grass(state, renderer, assets, settle)?;
    Ok(mandatory + grass_patch::GrassPatch::refresh(state, renderer, settle))
}

fn live_foliage_batches(
    state: &combat_live::AshenGameState,
    assets: &world_builder::AshenWorldAssets,
) -> Vec<pp_render::FoliageBatchDraw> {
    let mut batches = world_foliage_batches(state, assets);
    batches.extend(state.grass_patch.draw(state));
    batches
}

fn medium_foliage_batch(
    state: &combat_live::AshenGameState,
    assets: &world_builder::AshenWorldAssets,
) -> Option<pp_render::FoliageBatchDraw> {
    if !state.vista_grass_blades
        || state.medium_grass_dirty
        || state.medium_grass_selection.selected.is_empty()
    {
        return None;
    }
    state
        .medium_grass_batch
        .map(|batch| pp_render::FoliageBatchDraw {
            batch,
            mesh: assets.vista_grass_mesh,
            casts_shadows: false,
        })
}

fn world_foliage_batches(
    state: &combat_live::AshenGameState,
    assets: &world_builder::AshenWorldAssets,
) -> Vec<pp_render::FoliageBatchDraw> {
    [
        foliage_batch(state, assets),
        medium_foliage_batch(state, assets),
    ]
    .into_iter()
    .flatten()
    .collect()
}
fn foliage_mesh(
    state: &combat_live::AshenGameState,
    assets: &world_builder::AshenWorldAssets,
) -> Option<pp_render::GpuMeshId> {
    state.sanctuary_grass_visible.then_some(assets.grass_mesh)
}

fn foliage_batch(
    state: &combat_live::AshenGameState,
    assets: &world_builder::AshenWorldAssets,
) -> Option<pp_render::FoliageBatchDraw> {
    if !state.vista_grass_blades || state.vista_grass_selection.selected.is_empty() {
        return None;
    }
    state
        .vista_grass_batch
        .map(|batch| pp_render::FoliageBatchDraw {
            batch,
            mesh: assets.vista_grass_mesh,
            casts_shadows: false,
        })
}
#[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
mod native_runner {
    use std::sync::{Arc, mpsc};

    use pp_base::{EngineError, EngineResult};
    use pp_editor::EguiOverlayRenderer;
    use pp_io::WindowInputState;
    use pp_render::{GpuSceneRenderer, SceneFrameInput};
    use web_time::Instant;
    use winit::application::ApplicationHandler;
    use winit::dpi::LogicalSize;
    use winit::event::{DeviceEvent, DeviceId, ElementState, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::keyboard::{KeyCode, PhysicalKey};
    use winit::window::{CursorGrabMode, Window, WindowId};

    use super::combat_live::{AshenGameState, LiveFrameInput};
    use super::renderer_bridge::build_scene_frame;
    use super::systems::WeaponKind;
    use super::world_builder::{
        AshenWorldAssets, build_and_upload_world, build_ashen_terrain, rebuild_terrain_mesh,
    };

    /// Preset camera/encounter compositions for `--render-screenshot`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DemoShot {
        /// Elevated southern spawn cliff overlooking Site of Grace, causeway arches, and Golden World Tree.
        Overview,
        /// Inside Pale Gate Cathedral mid-`DelayedWindup` overhead cleave against Ashen Warden.
        Boss,
        /// Blazing Phase 2 Kindled eruption with ember storm and golden banner.
        Phase2,
        /// Live `F1` PlayPilot Studio Panel open with selected pillar cyan-gold AABB & `F5` NavMesh.
        Editor,
        /// Panoramic Seoul-scale (`604 km^2`) open-world vista over the Ashen Rift River.
        WorldVista,
        /// Open-world vista with the interactive `[M]` World Atlas modal displayed.
        WorldAtlas,
    }

    impl DemoShot {
        /// Parses a CLI shot name (`overview`, `boss`, `phase2`, `editor`, `world_vista`, `world_atlas`).
        pub fn parse(name: &str) -> EngineResult<Self> {
            match name {
                "overview" => Ok(Self::Overview),
                "boss" => Ok(Self::Boss),
                "phase2" => Ok(Self::Phase2),
                "editor" => Ok(Self::Editor),
                "world_vista" => Ok(Self::WorldVista),
                "world_atlas" => Ok(Self::WorldAtlas),
                other => Err(EngineError::InvalidArgument(format!(
                    "unsupported shot '{other}' (expected overview, boss, phase2, editor, world_vista, or world_atlas)"
                ))),
            }
        }

        /// Canonical label for logging.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Overview => "overview",
                Self::Boss => "boss",
                Self::Phase2 => "phase2",
                Self::Editor => "editor",
                Self::WorldVista => "world_vista",
                Self::WorldAtlas => "world_atlas",
            }
        }
    }

    /// Renders a real-GPU 1280x720 screenshot with the dark-fantasy `egui` HUD composed on top.
    pub fn render_demo_screenshot(path: &str, shot: DemoShot) -> EngineResult<()> {
        let width = 1280_u32;
        let height = 720_u32;
        let t_start = Instant::now();

        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let mut overlay =
            EguiOverlayRenderer::new_offscreen(renderer.device(), renderer.surface_format());

        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.studio.render_adapter = renderer.adapter_name().to_owned();

        match shot {
            DemoShot::Overview => state.setup_overview_shot(),
            DemoShot::Boss => state.setup_boss_shot(),
            DemoShot::Phase2 => state.setup_phase2_shot(),
            DemoShot::Editor => state.setup_editor_shot(),
            DemoShot::WorldVista => state.setup_world_vista_shot(),
            DemoShot::WorldAtlas => state.setup_world_atlas_shot(),
        }
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(state.open_world_vista_mode);
        super::configure_vista_rendering(&mut renderer, &state)?;
        let forest_started = Instant::now();
        state.refresh_distant_forest(true);
        let forest_refresh_ms = forest_started.elapsed().as_secs_f64() * 1000.0;
        let grass_started = Instant::now();
        let grass_upload =
            super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, true)?;
        let grass_refresh_ms = grass_started.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "vista grass {:?}, upload={}B refresh={:.2}ms tuft triangles={} selection={:?}",
            state.vista_grass.receipt(),
            grass_upload,
            grass_refresh_ms,
            assets.vista_grass_triangles,
            (
                state.vista_grass_selection.summary(),
                state.vista_grass.medium_receipt(),
                state.medium_grass_selection.summary()
            )
        );

        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let draw_count = built.draw_items.len() + built.skinned_draws.len();
        state.studio.draw_count = draw_count;

        let scene_input = SceneFrameInput {
            camera: built.camera,
            lighting: built.lighting,
            draw_items: &built.draw_items,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: super::foliage_mesh(&state, &assets),
            debug_lines: built.debug_lines.as_ref(),
        };

        let render_start = Instant::now();
        let scene_rgba = renderer.render_frame_to_rgba8_with_foliage_batches(
            &scene_input,
            super::live_foliage_batches(&state, &assets).as_slice(),
        )?;
        eprintln!(
            "native foliage receipt: {:?}",
            renderer.foliage_frame_receipt()
        );
        let composed_rgba = compose_egui_overlay(
            &renderer,
            &mut overlay,
            width,
            height,
            &scene_rgba,
            &built.hud,
            &mut state,
        )?;
        let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
        let total_ms = t_start.elapsed().as_secs_f64() * 1000.0;

        GpuSceneRenderer::save_rgba8_png(path, width, height, &composed_rgba)?;

        let mut min_l = 255.0_f32;
        let mut max_l = 0.0_f32;
        let mut sum_l = 0.0_f64;
        let pixel_count = (width * height) as usize;
        for px in composed_rgba.as_chunks::<4>().0 {
            let l = 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
            min_l = min_l.min(l);
            max_l = max_l.max(l);
            sum_l += f64::from(l);
        }
        let avg_l = sum_l / pixel_count as f64;
        println!(
            "souls-sandbox screenshot ok: shot={} path={path} size={width}x{height} adapter=\"{}\" backend={} blades={} submitted_draw_items={} particles={} render_ms={render_ms:.2} total_ms={total_ms:.2} luma_min={min_l:.1} luma_avg={avg_l:.1} luma_max={max_l:.1}",
            shot.as_str(),
            renderer.adapter_name(),
            renderer.backend_name(),
            assets.grass_count,
            draw_count,
            built.particles.len(),
        );
        println!(
            "souls-sandbox static receipt: {:?}",
            renderer.static_frame_receipt()
        );
        if state.open_world_vista_mode {
            let receipt = state.distant_forest.receipt();
            println!(
                "souls-sandbox forest refresh_ms={forest_refresh_ms:.2} submitted: {:?}; medium_proxy_tris={} far_proxy_tris={} submitted_proxy_tris={}",
                receipt,
                assets.forest_medium_triangles,
                assets.forest_far_triangles,
                receipt.medium_instances * assets.forest_medium_triangles
                    + receipt.far_instances * assets.forest_far_triangles
            );
        }
        Ok(())
    }

    /// Runs a headless 1280x720 real-GPU benchmark (`3` warmup frames + `frames` timed frames)
    /// with the `egui` HUD composed, printing frame-time percentiles and scene counters.
    pub fn run_bench_frames(frames: u32, shot: DemoShot) -> EngineResult<()> {
        let bench_count = frames.max(1);
        let width = 1280_u32;
        let height = 720_u32;

        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let mut overlay =
            EguiOverlayRenderer::new_offscreen(renderer.device(), renderer.surface_format());

        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.studio.render_adapter = renderer.adapter_name().to_owned();

        match shot {
            DemoShot::Overview => state.setup_overview_shot(),
            DemoShot::Boss => state.setup_boss_shot(),
            DemoShot::Phase2 => state.setup_phase2_shot(),
            DemoShot::Editor => state.setup_editor_shot(),
            DemoShot::WorldVista => state.setup_world_vista_shot(),
            DemoShot::WorldAtlas => state.setup_world_atlas_shot(),
        }
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(state.open_world_vista_mode);
        super::configure_vista_rendering(&mut renderer, &state)?;
        let forest_started = Instant::now();
        state.refresh_distant_forest(true);
        let forest_refresh_ms = forest_started.elapsed().as_secs_f64() * 1000.0;
        let grass_started = Instant::now();
        let grass_upload =
            super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, true)?;
        let grass_refresh_ms = grass_started.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "vista grass {:?}, upload={}B refresh={:.2}ms tuft triangles={} selection={:?}",
            state.vista_grass.receipt(),
            grass_upload,
            grass_refresh_ms,
            assets.vista_grass_triangles,
            (
                state.vista_grass_selection.summary(),
                state.vista_grass.medium_receipt(),
                state.medium_grass_selection.summary()
            )
        );

        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let draw_count = built.draw_items.len() + built.skinned_draws.len();
        let particle_count = built.particles.len();
        state.studio.draw_count = draw_count;

        let scene_input = SceneFrameInput {
            camera: built.camera,
            lighting: built.lighting,
            draw_items: &built.draw_items,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: super::foliage_mesh(&state, &assets),
            debug_lines: built.debug_lines.as_ref(),
        };

        for _ in 0..3 {
            let scene_rgba = renderer.render_frame_to_rgba8_with_foliage_batches(
                &scene_input,
                super::live_foliage_batches(&state, &assets).as_slice(),
            )?;
            let _ = compose_egui_overlay(
                &renderer,
                &mut overlay,
                width,
                height,
                &scene_rgba,
                &built.hud,
                &mut state,
            )?;
        }

        let mut samples_ms = Vec::with_capacity(bench_count as usize);
        for _ in 0..bench_count {
            let t0 = Instant::now();
            let scene_rgba = renderer.render_frame_to_rgba8_with_foliage_batches(
                &scene_input,
                super::live_foliage_batches(&state, &assets).as_slice(),
            )?;
            let _ = compose_egui_overlay(
                &renderer,
                &mut overlay,
                width,
                height,
                &scene_rgba,
                &built.hud,
                &mut state,
            )?;
            samples_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        samples_ms.sort_by(|a, b| a.total_cmp(b));
        let min_ms = samples_ms[0];
        let max_ms = samples_ms[samples_ms.len() - 1];
        let sum_ms: f64 = samples_ms.iter().sum();
        let avg_ms = sum_ms / samples_ms.len() as f64;
        let p95_idx = ((samples_ms.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(samples_ms.len() - 1);
        let p95_ms = samples_ms[p95_idx];
        let equiv_fps = if avg_ms > 0.0001 {
            1000.0 / avg_ms
        } else {
            0.0
        };

        println!(
            "souls-sandbox bench ok: shot={} frames={} size={width}x{height} adapter=\"{}\" backend={} blades={} submitted_draw_items={} particles={} min_ms={min_ms:.2} avg_ms={avg_ms:.2} p95_ms={p95_ms:.2} max_ms={max_ms:.2} equiv_fps={equiv_fps:.1}",
            shot.as_str(),
            bench_count,
            renderer.adapter_name(),
            renderer.backend_name(),
            assets.grass_count,
            draw_count,
            particle_count,
        );
        println!(
            "souls-sandbox static receipt: {:?}",
            renderer.static_frame_receipt()
        );
        if state.open_world_vista_mode {
            let receipt = state.distant_forest.receipt();
            println!(
                "souls-sandbox forest refresh_ms={forest_refresh_ms:.2} submitted: {:?}; medium_proxy_tris={} far_proxy_tris={} submitted_proxy_tris={}",
                receipt,
                assets.forest_medium_triangles,
                assets.forest_far_triangles,
                receipt.medium_instances * assets.forest_medium_triangles
                    + receipt.far_instances * assets.forest_far_triangles
            );
        }
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn world_vista_static_batching_preserves_pixels_and_streamed_handles() -> EngineResult<()> {
        let width = 1280;
        let height = 720;
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.setup_world_vista_shot();
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        let make_input =
            |built: &super::renderer_bridge::BuiltSceneFrame| (built.camera, built.lighting);
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let (camera, lighting) = make_input(&built);
        let input = SceneFrameInput {
            camera,
            lighting,
            draw_items: &built.draw_items,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: None,
            debug_lines: built.debug_lines.as_ref(),
        };
        let baseline = renderer.render_frame_to_rgba8(&input)?;
        let before = renderer.static_frame_receipt();
        let usage = renderer.resource_usage();
        renderer.set_static_batching(true);
        let optimized = renderer.render_frame_to_rgba8(&input)?;
        let after = renderer.static_frame_receipt();
        let different = baseline
            .as_chunks::<4>()
            .0
            .iter()
            .zip(optimized.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        eprintln!(
            "world vista {}x{}: baseline={before:?}, optimized={after:?}, changed pixels={different}",
            width, height
        );
        assert_eq!(different, 0);
        assert!(after.scene.solid_draws < before.scene.solid_draws);
        assert_eq!(renderer.resource_usage(), usage);

        // Exercise the actual sample cell streamer across a cell boundary;
        // meshes stay shared even while the population changes.
        let coordinates = |props: &[crate::open_world::StreamedProp]| {
            props
                .iter()
                .map(|p| (p.world_pos.x.to_bits(), p.world_pos.z.to_bits()))
                .collect::<std::collections::BTreeSet<_>>()
        };
        let old = coordinates(state.prop_streamer.props());
        let x = state.camera_world_pos.x + crate::open_world::CELL_SIZE_M;
        let z = state.camera_world_pos.z;
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        state.prop_streamer.update(x, z, Some(&local));
        let new = coordinates(state.prop_streamer.props());
        assert!(old.difference(&new).next().is_some());
        assert!(new.difference(&old).next().is_some());
        assert!(state.prop_streamer.active_cell_count() <= 49);
        assert!(state.prop_streamer.props().len() <= 220);
        let entered = new.difference(&old).count();
        let left = old.difference(&new).count();
        let moved = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let input = SceneFrameInput {
            camera: moved.camera,
            lighting: moved.lighting,
            draw_items: &moved.draw_items,
            skinned_draws: &moved.skinned_draws,
            bone_matrices: &moved.bone_matrices,
            ribbon_vertices: &moved.ribbon_vertices,
            point_lights: &moved.point_lights,
            particles: &moved.particles,
            debug_lines: moved.debug_lines.as_ref(),
            foliage_mesh: None,
        };
        renderer.render_frame_to_rgba8(&input)?;
        assert_eq!(renderer.resource_usage(), usage);
        eprintln!(
            "world vista streamed cell: entered={entered} left={left} receipt={:?}",
            renderer.static_frame_receipt()
        );
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn forest_population_actual_foot_mode_ownership_control() -> EngineResult<()> {
        use pp_base::{DVec3, Vec3};
        let (width, height) = (320, 180);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let x = -119.7;
        let pos = DVec3::new(x, state.sample_world_height_f64(x, 0.) + 0.02, 0.);
        state.player_world_pos = pos;
        state.player_pos = pos.as_vec3();
        state.player_grounded = true;
        state.player_vy = 0.;
        if let Some(ch) = state.player_character {
            state
                .physics
                .set_character_position(ch, pos + DVec3::Y * 0.9)?;
        }
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        type StandCapture = (Vec<(u64, u64)>, Vec<crate::open_world::StandRoot>);
        let capture = |state: &mut AshenGameState,
                       renderer: &mut GpuSceneRenderer,
                       label: &str|
         -> EngineResult<StandCapture> {
            super::upload_clipmap_batch(state, renderer, &assets)?;
            super::configure_vista_rendering(renderer, state)?;
            super::refresh_world_grass(state, renderer, &assets, false)?;
            state.refresh_forest_stand(label == "inside" || label == "reenabled");
            let stand = state.forest_stand.roots().to_vec();
            let stand_receipt = state.forest_stand.receipt();
            renderer.set_static_batching(state.open_world_vista_mode);
            let built = build_scene_frame(state, &assets, width as f32 / height as f32);
            let near: Vec<_> = state
                .prop_streamer
                .props()
                .iter()
                .filter(|p| matches!(p.kind, crate::open_world::StreamPropKind::SpectralTree))
                .map(|p| (p.world_pos.x.to_bits(), p.world_pos.z.to_bits()))
                .collect();
            assert_eq!(built.stand_draw_range.len(), stand.len());
            eprintln!(
                "forest actual Foot {label} stand rows={} receipt={stand_receipt:?}",
                stand.len()
            );
            let near_rows = built
                .draw_items
                .iter()
                .filter(|item| item.mesh == assets.prop_tree_mesh)
                .count();
            let far_rows = built.forest_draw_range.len();
            let image = renderer.render_frame_to_rgba8_with_foliage_batches(
                &SceneFrameInput {
                    camera: built.camera,
                    lighting: built.lighting,
                    draw_items: &built.draw_items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    ribbon_vertices: &built.ribbon_vertices,
                    point_lights: &built.point_lights,
                    particles: &built.particles,
                    foliage_mesh: super::foliage_mesh(state, &assets),
                    debug_lines: built.debug_lines.as_ref(),
                },
                super::foliage_batch(state, &assets).as_slice(),
            )?;
            eprintln!(
                "forest actual Foot {label} player={:?} eye={:?} vista={} near_roots={} near_draw_items={near_rows} old_distant_rows={far_rows} actual static={:?} image_bytes={}",
                state.player_world_pos,
                state.camera_world_pos,
                state.open_world_vista_mode,
                near.len(),
                renderer.static_frame_receipt(),
                image.len()
            );
            assert_eq!(near_rows, near.len());
            assert_eq!(
                far_rows,
                if state.open_world_vista_mode {
                    state.distant_forest.proxies().len()
                } else {
                    0
                }
            );
            Ok((near, stand))
        };
        assert!(!state.open_world_vista_mode);
        let inside = capture(&mut state, &mut renderer, "inside")?;
        assert!(!inside.1.is_empty());
        for (dir, want, label) in [(-1., true, "outside"), (1., false, "return")] {
            let before = state.player_world_pos;
            let mut crossed = false;
            for _ in 0..24 {
                let fwd = if state.open_world_vista_mode {
                    Vec3::new(state.camera_rig.yaw.sin(), 0., state.camera_rig.yaw.cos())
                } else {
                    let d = state.camera_target - state.camera_pos;
                    Vec3::new(d.x, 0., d.z).normalize_or_zero()
                };
                let right = Vec3::new(-fwd.z, 0., fwd.x);
                let wish = Vec3::new(dir, 0., 0.);
                state.update_frame(
                    1. / 60.,
                    &LiveFrameInput {
                        move_x: wish.dot(right),
                        move_z: wish.dot(fwd),
                        ..Default::default()
                    },
                    16.67,
                );
                if state.open_world_vista_mode == want {
                    crossed = true;
                    break;
                }
            }
            assert!(crossed && (state.player_world_pos.x - before.x) * f64::from(dir) > 0.01);
            let roots = capture(&mut state, &mut renderer, label)?;
            assert_eq!(
                roots.0, inside.0,
                "same old cell membership across actual vista mode, no near root identity change"
            );
            let identity = |roots: &[crate::open_world::StandRoot]| {
                roots
                    .iter()
                    .map(|p| {
                        (
                            p.key,
                            p.world_pos.x.to_bits(),
                            p.world_pos.z.to_bits(),
                            p.scale.to_bits(),
                            p.yaw_rad.to_bits(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                identity(&roots.1),
                identity(&inside.1),
                "same independent stand identities across actual F/T/F"
            );
        }
        let saved = state.forest_stand.roots().to_vec();
        let usage = renderer.resource_usage();
        // Actual failed GPU publication: reject invalid pending ring, hide only
        // projected stand rows, retain canonical cells, then ack a valid ring.
        state.dirty_clipmap_rings.push(usize::MAX);
        assert!(super::upload_clipmap_batch(&mut state, &mut renderer, &assets).is_err());
        state.refresh_forest_stand(false);
        assert!(state.forest_stand.roots().is_empty());
        let suspended = state.forest_stand.receipt();
        assert_eq!(suspended.cells, 625);
        assert!(
            build_scene_frame(&state, &assets, width as f32 / height as f32)
                .stand_draw_range
                .is_empty()
        );
        state.dirty_clipmap_rings.retain(|i| *i != usize::MAX);
        state.dirty_clipmap_rings.push(0);
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        state.refresh_forest_stand(false);
        assert_eq!(state.forest_stand.roots(), saved);
        let resumed = state.forest_stand.receipt();
        assert_eq!(resumed.filled, 0);
        assert!(resumed.projected > 0);
        state.forest_stand_enabled = false;
        let disabled = capture(&mut state, &mut renderer, "disabled")?;
        assert_eq!(disabled.0, inside.0);
        assert!(disabled.1.is_empty());
        assert_eq!(state.forest_stand.receipt().cells, 0);
        state.forest_stand_enabled = true;
        let reenabled = capture(&mut state, &mut renderer, "reenabled")?;
        assert_eq!(reenabled.1, saved);
        assert_eq!(renderer.resource_usage(), usage);
        eprintln!(
            "forest actual mode GPU failure/ack suspended={suspended:?} resumed={resumed:?}, optout clears and re-enable exact roots, shared GPU mesh usage unchanged"
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn forest_population_actual_normal_origin_and_cell_crossing() -> EngineResult<()> {
        use pp_base::{DVec3, Vec3};
        use std::collections::BTreeMap;
        let (width, height) = (320, 180);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let (x, z) = (8447.7, -1664.);
        let pos = DVec3::new(x, state.sample_world_height_f64(x, z) + 0.02, z);
        state.player_world_pos = pos;
        state.player_pos = pos.as_vec3();
        state.player_grounded = true;
        state.player_vy = 0.;
        if let Some(ch) = state.player_character {
            state
                .physics
                .set_character_position(ch, pos + DVec3::Y * 0.9)?;
        }
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        assert!(state.open_world_vista_mode);
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        state.refresh_forest_stand(true);
        let before = state.forest_stand.roots().to_vec();
        assert!(!before.is_empty());
        let identity = |p: &crate::open_world::StandRoot| {
            (
                p.world_pos.x.to_bits(),
                p.world_pos.z.to_bits(),
                p.scale.to_bits(),
                p.yaw_rad.to_bits(),
            )
        };
        let before_keys: BTreeMap<_, _> = before.iter().map(|p| (p.key, identity(p))).collect();
        let origin0 = state.render_origin;
        let revision0 = state.clipmap.surface_revision();
        let mut rebases = 0;
        let mut prior_origin = origin0;
        let mut filled_peak = 0;
        let mut selected_min = before.len();
        let mut field_peak = 0;
        let mut old_peak = 0;
        let mut projected_peak = 0;
        let render = |state: &mut AshenGameState,
                      renderer: &mut GpuSceneRenderer,
                      label: &str|
         -> EngineResult<()> {
            super::configure_vista_rendering(renderer, state)?;
            super::refresh_world_grass(state, renderer, &assets, false)?;
            renderer.set_static_batching(true);
            let built = build_scene_frame(state, &assets, width as f32 / height as f32);
            assert_eq!(
                built.stand_draw_range.len(),
                state.forest_stand.roots().len()
            );
            for (root, item) in state
                .forest_stand
                .roots()
                .iter()
                .zip(&built.draw_items[built.stand_draw_range.clone()])
            {
                let actual =
                    item.model.transform_point3(Vec3::ZERO).as_dvec3() + state.render_origin;
                assert!(actual.distance(root.world_pos) < 0.0001);
            }
            let input = SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: super::foliage_mesh(state, &assets),
                debug_lines: built.debug_lines.as_ref(),
            };
            renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(state, &assets).as_slice(),
            )?;
            eprintln!(
                "stand normal {label} player={:?} eye={:?} origin={:?} rev={} receipt={:?}, actual static={:?}",
                state.player_world_pos,
                state.camera_world_pos,
                state.render_origin,
                state.clipmap.surface_revision(),
                state.forest_stand.receipt(),
                renderer.static_frame_receipt()
            );
            Ok(())
        };
        render(&mut state, &mut renderer, "initial")?;
        for (dir, label) in [(1., "forward"), (-1., "return")] {
            let start = state.player_world_pos;
            for i in 0..20 {
                let fwd = Vec3::new(state.camera_rig.yaw.sin(), 0., state.camera_rig.yaw.cos());
                let right = Vec3::new(-fwd.z, 0., fwd.x);
                let wish = Vec3::new(dir, 0., 0.);
                state.update_frame(
                    1. / 60.,
                    &LiveFrameInput {
                        move_x: wish.dot(right),
                        move_z: wish.dot(fwd),
                        ..Default::default()
                    },
                    16.67,
                );
                super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
                state.refresh_forest_stand(false);
                let r = state.forest_stand.receipt();
                assert!(
                    r.filled <= 8
                        && r.cells <= 625
                        && r.neighbor_proposals <= 64
                        && r.field_probes <= 8
                );
                filled_peak = filled_peak.max(r.filled);
                field_peak = field_peak.max(r.field_probes);
                old_peak = old_peak.max(r.old_parent_probes);
                projected_peak = projected_peak.max(r.projected);
                selected_min = selected_min.min(r.rows);
                assert!(
                    r.rows > 0,
                    "normal movement must not discard the whole eligible stand"
                );
                for p in state.forest_stand.roots() {
                    if let Some(old) = before_keys.get(&p.key) {
                        assert_eq!(identity(p), *old);
                    }
                }
                let rebase = state.render_origin != prior_origin;
                if rebase {
                    rebases += 1;
                    prior_origin = state.render_origin;
                }
                if rebase || i == 19 {
                    render(&mut state, &mut renderer, label)?;
                }
            }
            assert!((state.player_world_pos.x - start.x) * f64::from(dir) > 0.1);
        }
        assert!(
            rebases >= 2
                && state.render_origin == origin0
                && state.clipmap.surface_revision() != revision0
                && filled_peak > 0
        );
        eprintln!(
            "stand actual normal 40 Foot frames rebases={rebases}, filled_peak={filled_peak}, field_peak={field_peak}, old_parent_peak={old_peak}, projection_peak={projected_peak}, selected_min={selected_min}, original={}",
            before.len()
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn forest_population_actual_native_red() -> EngineResult<()> {
        use crate::open_world::{SeoulScaleWorldField as Field, StreamPropKind};
        use pp_base::{DVec3, Mat4, Quat, Vec3};
        use pp_render::{SceneDrawItem, TreeProxyDetail, build_spectral_tree_proxy_mesh};
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let diagnostic_mesh = build_spectral_tree_proxy_mesh(
            14.,
            [0.24, 0.18, 0.10, 1.],
            [0.72, 0.50, 0.18],
            TreeProxyDetail::Medium,
        );
        // Actual mesh crown triangles: both builders use the explicit 0.62
        // leaf roughness and 0.78 bark roughness; no guessed crown spheres.
        let crowns = |mesh: &pp_render::MeshData| {
            mesh.indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter_map(|inds| {
                    let vs = inds.map(|i| mesh.vertices[i as usize]);
                    vs.iter()
                        .all(|v| v.uv_rough_metal[2].to_bits() == 0.62_f32.to_bits())
                        .then(|| vs.map(|v| DVec3::from_array(v.pos.map(f64::from))))
                })
                .collect::<Vec<_>>()
        };
        let detailed_mesh =
            pp_render::build_spectral_tree_mesh(14., [0.24, 0.18, 0.10, 1.], [0.72, 0.50, 0.18]);
        let far_mesh = pp_render::build_spectral_tree_proxy_mesh(
            14.,
            [0.24, 0.18, 0.10, 1.],
            [0.72, 0.50, 0.18],
            TreeProxyDetail::Far,
        );
        let actual_ordinary = pp_render::build_ordinary_tree_proxy_mesh(
            14.,
            [0.15, 0.105, 0.065, 1.],
            [0.19, 0.29, 0.10, 1.],
            [0.19, 0.29, 0.10, 1.],
            TreeProxyDetail::Medium,
        );
        assert_eq!(actual_ordinary.indices.len(), 600);
        let mut old_ordinary = diagnostic_mesh.clone();
        for v in &mut old_ordinary.vertices {
            v.color = if v.uv_rough_metal[2].to_bits() == 0.62_f32.to_bits() {
                [0.19, 0.29, 0.10, 1.]
            } else {
                [0.15, 0.105, 0.065, 1.]
            };
            v.emissive = [0.; 3];
        }
        let old_handle = renderer.upload_mesh(&old_ordinary)?;
        renderer.set_mesh_textures(old_handle, Some(assets.ordinary_forest_textures))?;
        let crown_sets = [
            crowns(&detailed_mesh),
            crowns(&diagnostic_mesh),
            crowns(&far_mesh),
            crowns(&actual_ordinary),
        ];
        assert!(crown_sets.iter().all(|c| !c.is_empty()));
        // Crown triangle rasterization at two independent world-grid resolutions.
        // Clip to the declared ROI; neighboring submitted roots in a 40m halo
        // contribute to the mask. No terrain, shadows, or RGB classification.
        let raster = |items: &[(Mat4, usize)], origin: DVec3, lo: [f64; 2], spacing: f64| {
            let n = (384. / spacing) as usize;
            let mut bits = vec![false; n * n];
            let cross = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
                (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
            };
            for (m, k) in items {
                for tri in &crown_sets[*k] {
                    let v = tri.map(|p| {
                        let p = m.transform_point3(p.as_vec3()).as_dvec3() + origin;
                        [(p.x - lo[0]) / spacing, (p.z - lo[1]) / spacing]
                    });
                    let area = cross(v[0], v[1], v[2]);
                    if area.abs() < 1e-12 {
                        continue;
                    }
                    let min_x = v
                        .iter()
                        .map(|p| p[0])
                        .fold(f64::INFINITY, f64::min)
                        .floor()
                        .max(0.) as usize;
                    let max_x = v
                        .iter()
                        .map(|p| p[0])
                        .fold(f64::NEG_INFINITY, f64::max)
                        .ceil()
                        .min(n as f64)
                        .max(0.) as usize;
                    let min_z = v
                        .iter()
                        .map(|p| p[1])
                        .fold(f64::INFINITY, f64::min)
                        .floor()
                        .max(0.) as usize;
                    let max_z = v
                        .iter()
                        .map(|p| p[1])
                        .fold(f64::NEG_INFINITY, f64::max)
                        .ceil()
                        .min(n as f64)
                        .max(0.) as usize;
                    for iz in min_z..max_z {
                        for ix in min_x..max_x {
                            let p = [ix as f64 + 0.5, iz as f64 + 0.5];
                            let e = [
                                cross(v[0], v[1], p),
                                cross(v[1], v[2], p),
                                cross(v[2], v[0], p),
                            ];
                            if e.iter().all(|q| *q >= 0.) || e.iter().all(|q| *q <= 0.) {
                                bits[iz * n + ix] = true;
                            }
                        }
                    }
                }
            }
            let count = bits.iter().filter(|v| **v).count();
            (count, n * n)
        };
        // Independent equal-solid-angle upper hemisphere intersection, actual
        // triangles with a conservative per-root local AABB broadphase. Results
        // are geometry-only, within declared halo, not perspective occupancy.
        let bounds = crown_sets.each_ref().map(|tris| {
            let mut lo = DVec3::splat(f64::INFINITY);
            let mut hi = DVec3::splat(f64::NEG_INFINITY);
            for t in tris {
                for p in t {
                    lo = lo.min(*p);
                    hi = hi.max(*p);
                }
            }
            (lo, hi)
        });
        let eye_closure = |items: &[(Mat4, usize)], eye: Vec3, bands: usize, azimuths: usize| {
            let inverse: Vec<_> = items
                .iter()
                .map(|(m, k)| {
                    let inv = m.inverse();
                    (inv, inv.transform_point3(eye).as_dvec3(), *k)
                })
                .collect();
            let mut hits = 0usize;
            let mut broad_tests = 0usize;
            let mut tri_tests = 0usize;
            for iy in 0..bands {
                let y = (iy as f64 + 0.5) / bands as f64;
                let r = (1. - y * y).sqrt();
                for ia in 0..azimuths {
                    let theta = (ia as f64 + 0.5) * std::f64::consts::TAU / azimuths as f64;
                    let d = Vec3::new((r * theta.cos()) as f32, y as f32, (r * theta.sin()) as f32);
                    let hit = inverse.iter().any(|(inv, o, k)| {
                        broad_tests += 1;
                        let d = inv.transform_vector3(d).as_dvec3();
                        let (lo, hi) = bounds[*k];
                        let mut near = 0f64;
                        let mut far = f64::INFINITY;
                        for axis in 0..3 {
                            if d[axis].abs() < 1e-15 {
                                if o[axis] < lo[axis] || o[axis] > hi[axis] {
                                    return false;
                                }
                            } else {
                                let a = (lo[axis] - o[axis]) / d[axis];
                                let b = (hi[axis] - o[axis]) / d[axis];
                                near = near.max(a.min(b));
                                far = far.min(a.max(b));
                                if far < near {
                                    return false;
                                }
                            }
                        }
                        crown_sets[*k].iter().any(|[a, b, c]| {
                            tri_tests += 1;
                            let e1 = *b - *a;
                            let e2 = *c - *a;
                            let p = d.cross(e2);
                            let det = e1.dot(p);
                            if det.abs() < 1e-14 {
                                return false;
                            }
                            let t = *o - *a;
                            let u = t.dot(p) / det;
                            if !(0.0..=1.0).contains(&u) {
                                return false;
                            }
                            let q = t.cross(e1);
                            let v = d.dot(q) / det;
                            v >= 0. && u + v <= 1. && e2.dot(q) / det > 1e-8
                        })
                    });
                    hits += usize::from(hit);
                }
            }
            (hits, bands * azimuths, broad_tests, tri_tests)
        };
        eprintln!(
            "forest geometry crown triangles detailed/spectral-medium/far/ordinary-medium={:?}",
            crown_sets.each_ref().map(Vec::len)
        );
        let mut a_production_seam = [0usize; 2];
        let mut population = Vec::new();
        for (label, center, step) in [
            ("C", [384., -384.], 32),
            ("A", [8576., -1664.], 16),
            ("B", [8448., 1920.], 32),
        ] {
            let x = center[0];
            let z = center[1];
            let pos = DVec3::new(x, state.sample_world_height_f64(x, z) + 0.02, z);
            state.render_origin = crate::open_world::snap_render_origin(pos).unwrap();
            state.player_world_pos = pos;
            state.player_pos = (pos - state.render_origin).as_vec3();
            state.player_grounded = true;
            state.player_vy = 0.;
            if let Some(ch) = state.player_character {
                state
                    .physics
                    .set_character_position(ch, pos + DVec3::Y * 0.9)?;
            }
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            let before = state.player_world_pos;
            for _ in 0..8 {
                state.update_frame(
                    1. / 60.,
                    &LiveFrameInput {
                        move_z: 1.,
                        ..Default::default()
                    },
                    16.67,
                );
            }
            eprintln!(
                "forest {label} actual local Foot motion before={before:?} after={:?} vista={} (fixture placed, not route from spawn)",
                state.player_world_pos, state.open_world_vista_mode
            );
            state.refresh_clipmap(center, true)?;
            let ground = state.clipmap.surface_height_at(x, z).unwrap();
            let eye = DVec3::new(x, ground + 1.6, z);
            let target = eye + DVec3::Z * 20.;
            state.camera_world_pos = eye;
            state.camera_world_target = target;
            state.camera_pos = (eye - state.render_origin).as_vec3();
            state.camera_target = (target - state.render_origin).as_vec3();
            let local = |x: f32, z: f32| state.terrain.height_at(x, z);
            state.prop_streamer.update(x, z, Some(&local));
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            super::configure_vista_rendering(&mut renderer, &state)?;
            super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
            state.refresh_distant_forest(true);
            let scene = build_scene_frame(&state, &assets, width as f32 / height as f32);
            let local = |x: f32, z: f32| state.terrain.height_at(x, z);
            let lo = [x - 128., z - 128.];
            let hi = [x + 256., z + 256.];
            let inside = |x: f64, z: f64| x >= lo[0] && x < hi[0] && z >= lo[1] && z < hi[1];
            let seam = |v: f64| v.rem_euclid(128.).min(128. - v.rem_euclid(128.)) < 10.24;
            let old: Vec<_> = state
                .prop_streamer
                .props()
                .iter()
                .filter(|p| {
                    matches!(p.kind, StreamPropKind::SpectralTree)
                        && inside(p.world_pos.x, p.world_pos.z)
                })
                .collect();
            let old_seam = [
                old.iter().filter(|p| seam(p.world_pos.x)).count(),
                old.iter().filter(|p| seam(p.world_pos.z)).count(),
            ];
            if label == "A" {
                assert_eq!(old_seam, [0, 0], "historical legacy root support unchanged");
            }
            let mut reference = Vec::new();
            let mut reference_roots = Vec::new();
            let mut rejected = [0usize; 4];
            // Independent test-only planted reference, never the production sampler.
            for iz in 0..384 / step {
                for ix in 0..384 / step {
                    let dx = lo[0] + f64::from(ix * step) + 3. + f64::from((ix * 13 + iz * 7) % 9);
                    let dz = lo[1] + f64::from(iz * step) + 3. + f64::from((ix * 5 + iz * 11) % 9);
                    let s = Field::sample_surface(dx, dz, 2.5, Some(&local));
                    let w = Field::sample_biome_weights(dx, dz);
                    if label == "C" && (ix + 2 * iz) % 4 != 0 {
                        rejected[0] += 1;
                        continue;
                    }
                    if label != "C" && w[3] < 0.5 {
                        rejected[0] += 1;
                        continue;
                    }
                    if Field::sample_road_factor(dx, dz) > 0.25
                        || s.height < -15.5
                        || s.normal.y < 0.72
                    {
                        rejected[1] += 1;
                        continue;
                    }
                    if state
                        .prop_streamer
                        .props()
                        .iter()
                        .any(|p| (p.world_pos.x - dx).hypot(p.world_pos.z - dz) < 5.)
                    {
                        rejected[2] += 1;
                        continue;
                    }
                    let Some(h) = state.clipmap.surface_height_at(dx, dz) else {
                        rejected[3] += 1;
                        continue;
                    };
                    let p = DVec3::new(dx, h, dz);
                    let scale = 1.1 + ((ix * 19 + iz * 13) % 11) as f32 * 0.055;
                    let yaw = ((ix * 17 + iz * 31) % 360) as f32 * std::f32::consts::PI / 180.;
                    reference_roots.push(p);
                    reference.push(SceneDrawItem {
                        mesh: assets.forest_medium_mesh,
                        model: Mat4::from_scale_rotation_translation(
                            Vec3::splat(scale),
                            Quat::from_rotation_y(yaw),
                            (p - state.render_origin).as_vec3(),
                        ),
                        tint: [0.9, 0.85, 0.65, 1.],
                        emissive_override: None,
                        casts_shadow: false,
                        material_id: pp_render::MaterialAtlasId::WeatheredStone as u32,
                    });
                }
            }
            let ref_seam = [
                reference_roots.iter().filter(|p| seam(p.x)).count(),
                reference_roots.iter().filter(|p| seam(p.z)).count(),
            ];
            assert_eq!(
                scene.stand_draw_range.len(),
                state.forest_stand.roots().len()
            );
            let actual_roots: Vec<_> = state
                .forest_stand
                .roots()
                .iter()
                .filter(|p| inside(p.world_pos.x, p.world_pos.z))
                .collect();
            let production_seam = [
                actual_roots.iter().filter(|p| seam(p.world_pos.x)).count(),
                actual_roots.iter().filter(|p| seam(p.world_pos.z)).count(),
            ];
            if label == "A" {
                a_production_seam = production_seam;
            }
            population.push((label, actual_roots.len()));
            let mut old_items = scene.draw_items[..scene.stand_draw_range.start].to_vec();
            old_items.extend_from_slice(&scene.draw_items[scene.stand_draw_range.end..]);
            let geometry_old: Vec<_> = old_items
                .iter()
                .filter_map(|item| {
                    let k = if item.mesh == assets.prop_tree_mesh {
                        0
                    } else if item.mesh == assets.forest_medium_mesh {
                        1
                    } else if item.mesh == assets.forest_far_mesh {
                        2
                    } else {
                        return None;
                    };
                    let p =
                        item.model.transform_point3(Vec3::ZERO).as_dvec3() + state.render_origin;
                    (p.x >= lo[0] - 40.
                        && p.x < hi[0] + 40.
                        && p.z >= lo[1] - 40.
                        && p.z < hi[1] + 40.)
                        .then_some((item.model, k))
                })
                .collect();
            let mut geometry_combined = geometry_old.clone();
            geometry_combined.extend(reference.iter().map(|item| (item.model, 1)));
            let start = std::time::Instant::now();
            let old_cover = [
                raster(&geometry_old, state.render_origin, lo, 1.),
                raster(&geometry_old, state.render_origin, lo, 0.5),
            ];
            let new_cover = [
                raster(&geometry_combined, state.render_origin, lo, 1.),
                raster(&geometry_combined, state.render_origin, lo, 0.5),
            ];
            let old_eye = [
                eye_closure(&geometry_old, (eye - state.render_origin).as_vec3(), 16, 64),
                eye_closure(
                    &geometry_old,
                    (eye - state.render_origin).as_vec3(),
                    32,
                    128,
                ),
            ];
            let new_eye = [
                eye_closure(
                    &geometry_combined,
                    (eye - state.render_origin).as_vec3(),
                    16,
                    64,
                ),
                eye_closure(
                    &geometry_combined,
                    (eye - state.render_origin).as_vec3(),
                    32,
                    128,
                ),
            ];
            eprintln!(
                "forest {label} geometry-only bounded halo40m: old_items={} reference_items={} projected_crown_union old={old_cover:?} combined={new_cover:?} eye_ray_closure old={old_eye:?} combined={new_eye:?} CPU diagnostic ms={}",
                geometry_old.len(),
                reference.len(),
                start.elapsed().as_millis()
            );
            assert!(
                new_cover[0].0 >= old_cover[0].0
                    && new_cover[1].0 >= old_cover[1].0
                    && new_eye[0].0 >= old_eye[0].0
                    && new_eye[1].0 >= old_eye[1].0
            );
            if label == "A" {
                assert!(
                    new_cover[0].0 > old_cover[0].0
                        && new_cover[1].0 > old_cover[1].0
                        && new_eye[0].0 > old_eye[0].0
                        && new_eye[1].0 > old_eye[1].0,
                    "actual geometry reference must increase both independent measures"
                );
            }
            let mut geometry_production = geometry_old.clone();
            geometry_production.extend(
                scene.draw_items[scene.stand_draw_range.clone()]
                    .iter()
                    .map(|item| (item.model, 1)),
            );
            let old_shape_cover = [
                raster(&geometry_production, state.render_origin, lo, 1.),
                raster(&geometry_production, state.render_origin, lo, 0.5),
            ];
            let old_shape_eye = [
                eye_closure(
                    &geometry_production,
                    (eye - state.render_origin).as_vec3(),
                    16,
                    64,
                ),
                eye_closure(
                    &geometry_production,
                    (eye - state.render_origin).as_vec3(),
                    32,
                    128,
                ),
            ];
            for item in &mut geometry_production[geometry_old.len()..] {
                item.1 = 3;
            }
            eprintln!(
                "Isolated old shape {label} former exact committed production cover={old_shape_cover:?} eye={old_shape_eye:?}"
            );
            let prod_cover = [
                raster(&geometry_production, state.render_origin, lo, 1.),
                raster(&geometry_production, state.render_origin, lo, 0.5),
            ];
            let prod_eye = [
                eye_closure(
                    &geometry_production,
                    (eye - state.render_origin).as_vec3(),
                    16,
                    64,
                ),
                eye_closure(
                    &geometry_production,
                    (eye - state.render_origin).as_vec3(),
                    32,
                    128,
                ),
            ];
            let ratios = |samples: [(usize, usize); 2]| samples.map(|(n, d)| n as f64 / d as f64);
            let old_cover_ratio = ratios(old_cover);
            let prod_cover_ratio = ratios(prod_cover);
            let old_eye_ratio = ratios(old_eye.map(|(n, d, _, _)| (n, d)));
            let prod_eye_ratio = ratios(prod_eye.map(|(n, d, _, _)| (n, d)));
            eprintln!(
                "forest {label} REAL production roots={} ROI={} seam={production_seam:?}, projected crown union={prod_cover:?}, upper hemisphere closure={prod_eye:?}",
                state.forest_stand.roots().len(),
                actual_roots.len()
            );
            if label == "A" {
                for (old, new) in [
                    (old_cover_ratio, prod_cover_ratio),
                    (old_eye_ratio, prod_eye_ratio),
                    (old_cover_ratio, ratios(old_shape_cover)),
                    (
                        old_eye_ratio,
                        ratios(old_shape_eye.map(|(n, d, _, _)| (n, d))),
                    ),
                ] {
                    let discretization = (old[0] - old[1]).abs() + (new[0] - new[1]).abs();
                    assert!(
                        new[0] - old[0] > discretization && new[1] - old[1] > discretization,
                        "production coverage gain must exceed combined resolution variation: {old:?} -> {new:?}"
                    );
                }
            }
            let mut combined = old_items.clone();
            combined.extend_from_slice(&reference);
            let render = |renderer: &mut GpuSceneRenderer, items: &[SceneDrawItem]| {
                renderer.render_frame_to_rgba8_with_foliage_batches(
                    &SceneFrameInput {
                        camera: scene.camera,
                        lighting: scene.lighting,
                        draw_items: items,
                        skinned_draws: &scene.skinned_draws,
                        bone_matrices: &scene.bone_matrices,
                        ribbon_vertices: &scene.ribbon_vertices,
                        point_lights: &scene.point_lights,
                        particles: &scene.particles,
                        foliage_mesh: super::foliage_mesh(&state, &assets),
                        debug_lines: scene.debug_lines.as_ref(),
                    },
                    super::foliage_batch(&state, &assets).as_slice(),
                )
            };
            let baseline = render(&mut renderer, &old_items)?;
            let baseline_receipt = renderer.static_frame_receipt();
            let positive = render(&mut renderer, &combined)?;
            let positive_receipt = renderer.static_frame_receipt();
            let production = render(&mut renderer, &scene.draw_items)?;
            let production_receipt = renderer.static_frame_receipt();
            let mut old_shape_items = scene.draw_items.clone();
            for i in &mut old_shape_items[scene.stand_draw_range.clone()] {
                i.mesh = old_handle;
            }
            let old_shape_pixels = render(&mut renderer, &old_shape_items)?;
            assert_eq!(renderer.static_frame_receipt(), production_receipt);
            assert_eq!(
                old_shape_pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(production.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count(),
                match label {
                    "A" => 76475,
                    "C" => 16340,
                    "B" => 0,
                    _ => unreachable!(),
                }
            );
            // Preserve the original unbatched native image paths; explicitly
            // exercise the existing optimized live static-row publication too.
            renderer.set_static_batching(true);
            renderer.set_static_preparation_optimized(true);
            assert_eq!(render(&mut renderer, &scene.draw_items)?, production);
            assert_eq!(render(&mut renderer, &scene.draw_items)?, production);
            assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
            renderer.set_static_batching(false);
            assert_eq!(render(&mut renderer, &old_items)?, baseline);
            let prod_changed = baseline
                .as_chunks::<4>()
                .0
                .iter()
                .zip(production.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count();
            eprintln!(
                "forest {label} REAL production changed pixels={prod_changed}, submitted triangles={} receipt={production_receipt:?}",
                state.forest_stand.roots().len() * actual_ordinary.indices.len() / 3
            );
            if label == "A" {
                assert!(prod_changed > 0);
            }
            let changed = baseline
                .as_chunks::<4>()
                .0
                .iter()
                .zip(positive.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count();
            let nearest = reference_roots
                .iter()
                .map(|p| (p.x - x).hypot(p.z - z))
                .fold(f64::INFINITY, f64::min);
            eprintln!(
                "forest {label} eye={eye:?} old actual ROI trees={} seam={old_seam:?}, independent reference rows={} seam={ref_seam:?} rejected={rejected:?} closest_root={nearest} actual changed_pixels={changed} diagnostic triangle count={} old={baseline_receipt:?} positive={positive_receipt:?}",
                old.len(),
                reference.len(),
                reference.len() * diagnostic_mesh.indices.len() / 3
            );
            if let Ok(path) = std::env::var("PLAYPILOT_FOREST_RED_DIR") {
                for (kind, image) in [
                    ("old", &baseline),
                    ("reference", &positive),
                    ("production", &production),
                ] {
                    GpuSceneRenderer::save_rgba8_png(
                        std::path::Path::new(&path).join(format!("{label}-{kind}.png")),
                        width,
                        height,
                        image,
                    )?;
                }
            }
            if label == "A" {
                assert!(
                    ref_seam.iter().all(|n| *n > 0) && changed > 0,
                    "positive actual forest stand prerequisite"
                );
            }
        }
        assert!(
            a_production_seam.iter().all(|n| *n > 0),
            "eligible Verdant boundaries lack admitted current rooted trees on both seams: {a_production_seam:?}"
        );
        assert!(
            population[0].1 < population[1].1 && population[2].1 < population[1].1,
            "C meadow and wet B must remain sparser than Verdant A: {population:?}"
        );
        renderer.release_mesh(old_handle)?;
        Ok(())
    }
    #[test]
    fn ordinary_forest_irregular_crown_shape_redistribution_diagnostic() -> EngineResult<()> {
        use pp_base::{DVec3, Mat4, Quat, Vec3};
        use pp_render::{
            MeshData, PbrVertex, SceneDrawItem, TreeProxyDetail, build_cylinder_mesh,
            build_ordinary_tree_proxy_mesh,
        };
        use std::f32::consts::TAU;
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let bark = [0.15, 0.105, 0.065, 1.];
        let foliage = [0.19, 0.29, 0.10, 1.];
        let actual_data =
            build_ordinary_tree_proxy_mesh(14., bark, foliage, foliage, TreeProxyDetail::Medium);
        // Reconstruct only the historical isolated comparison from the unchanged
        // spectral proxy, applying the previously verified ordinary palette.
        let mut diagnostic_mesh =
            pp_render::build_spectral_tree_proxy_mesh(14., bark, [0.; 3], TreeProxyDetail::Medium);
        for v in &mut diagnostic_mesh.vertices {
            v.color = if v.uv_rough_metal[2].to_bits() == 0.62_f32.to_bits() {
                foliage
            } else {
                bark
            };
            v.emissive = [0.; 3];
        }
        let h = 14.;
        let build_candidate = |redistribute: bool| {
            let mut candidate = MeshData::new();
            let trunk = build_cylinder_mesh(
                h * 0.043,
                h * 0.016,
                h * 0.62,
                6,
                bark,
                [0.78, 0.04],
                [0.; 3],
            );
            candidate.append_transformed(
                &trunk,
                Mat4::from_translation(Vec3::Y * h * 0.29),
                None,
                None,
            );
            let trunk_triangles = candidate.indices.len() / 3;
            // Two actual connected tapered woody branches start within the trunk
            // and end within the deliberately asymmetric upper clumps.
            for (start, end) in [
                (Vec3::new(0., 0.43, 0.), Vec3::new(-0.20, 0.71, -0.04)),
                (Vec3::new(0., 0.38, 0.), Vec3::new(0.20, 0.64, 0.07)),
            ] {
                let a = start * h;
                let b = end * h;
                let axis = b - a;
                let branch = build_cylinder_mesh(
                    h * 0.022,
                    h * 0.008,
                    axis.length(),
                    4,
                    bark,
                    [0.78, 0.04],
                    [0.; 3],
                );
                candidate.append_transformed(
                    &branch,
                    Mat4::from_rotation_translation(
                        Quat::from_rotation_arc(Vec3::Y, axis.normalize()),
                        (a + b) * 0.5,
                    ),
                    None,
                    None,
                );
            }
            let woody_triangles = candidate.indices.len() / 3;
            // Deliberately unequal clump heights, offsets, ring phases and radii.
            // Fixed deterministic profile, no per-root shape data.
            let clumps = if redistribute {
                [
                    (Vec3::new(-0.02, 0.79, 0.015), Vec3::new(0.23, 0.20, 0.225)),
                    (
                        Vec3::new(-0.20, 0.63, 0.035),
                        Vec3::new(0.185, 0.165, 0.185),
                    ),
                    (Vec3::new(0.20, 0.66, -0.025), Vec3::new(0.185, 0.18, 0.18)),
                    (Vec3::new(0.025, 0.63, 0.205), Vec3::new(0.18, 0.16, 0.15)),
                    (Vec3::new(-0.065, 0.68, -0.20), Vec3::new(0.18, 0.17, 0.155)),
                    (Vec3::new(0.13, 0.81, -0.08), Vec3::new(0.15, 0.16, 0.14)),
                ]
            } else {
                [
                    (Vec3::new(-0.04, 0.79, 0.03), Vec3::new(0.22, 0.17, 0.19)),
                    (Vec3::new(-0.20, 0.71, -0.04), Vec3::new(0.17, 0.15, 0.16)),
                    (Vec3::new(0.20, 0.64, 0.07), Vec3::new(0.17, 0.14, 0.17)),
                    (Vec3::new(0.05, 0.67, 0.19), Vec3::new(0.16, 0.13, 0.16)),
                    (Vec3::new(-0.03, 0.74, -0.18), Vec3::new(0.17, 0.15, 0.17)),
                    (Vec3::new(0.14, 0.86, -0.09), Vec3::new(0.13, 0.11, 0.12)),
                ]
            };
            for (k, (center, radii)) in clumps.into_iter().enumerate() {
                let center = center * h;
                let radii = radii * h;
                let base = candidate.vertices.len() as u32;
                let vertex = |q: Vec3, uv: [f32; 2]| {
                    let position = center + q * radii;
                    let normal = (q / radii).normalize();
                    PbrVertex::new(
                        position.to_array(),
                        normal.to_array(),
                        foliage,
                        [uv[0], uv[1], 0.62, 0.],
                        [0.; 3],
                        1.,
                    )
                };
                candidate.vertices.push(vertex(Vec3::NEG_Y, [0.5, 0.]));
                for ring in 0..2 {
                    let y = if ring == 0 { -0.36 } else { 0.42 };
                    for j in 0..=6 {
                        let j0 = j % 6;
                        let angle = j0 as f32 * TAU / 6. + k as f32 * 0.37 + ring as f32 * 0.21;
                        let radial = if redistribute {
                            [0.99, 0.90, 0.98, 0.93, 1., 0.89]
                        } else {
                            [0.94, 0.79, 0.96, 0.86, 1., 0.82]
                        }[(j0 + k + ring * 2) % 6];
                        let q = Vec3::new(angle.cos() * radial, y, angle.sin() * radial);
                        candidate
                            .vertices
                            .push(vertex(q, [j as f32 / 6., (y + 1.) / 2.]));
                    }
                }
                candidate.vertices.push(vertex(Vec3::Y, [0.5, 1.]));
                let mut face = |i: u32, j: u32, k: u32| {
                    let mut idx = [base + i, base + j, base + k];
                    let v = idx.map(|i| Vec3::from_array(candidate.vertices[i as usize].pos));
                    let n = (v[1] - v[0]).cross(v[2] - v[0]);
                    assert!(n.length_squared() > 1e-8);
                    if n.dot((v[0] + v[1] + v[2]) / 3. - center) < 0. {
                        idx.swap(1, 2);
                    }
                    candidate.indices.extend(idx);
                };
                for j in 0..6u32 {
                    face(0, 1 + j, 2 + j);
                    face(1 + j, 8 + j, 2 + j);
                    face(2 + j, 8 + j, 9 + j);
                    face(15, 9 + j, 8 + j);
                }
            }
            assert_eq!(trunk_triangles, 24);
            assert_eq!(woody_triangles, 56);
            assert_eq!(candidate.indices.len() / 3, 200);
            (candidate, woody_triangles)
        };
        let (v1, _) = build_candidate(false);
        let (candidate, woody_triangles) = build_candidate(true);
        assert_eq!(actual_data.vertices, candidate.vertices);
        assert_eq!(actual_data.indices, candidate.indices);
        let all_bounds = |mesh: &MeshData| {
            mesh.vertices.iter().fold(
                (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
                |(lo, hi), v| {
                    let p = Vec3::from_array(v.pos);
                    (lo.min(p), hi.max(p))
                },
            )
        };
        let old_bounds = all_bounds(&diagnostic_mesh);
        let new_bounds = all_bounds(&candidate);
        // Candidate may redistribute inside the old measured envelope, not grow it.
        assert!(new_bounds.0.cmpge(old_bounds.0 - Vec3::splat(1e-5)).all());
        assert!(new_bounds.1.cmple(old_bounds.1 + Vec3::splat(1e-5)).all());
        assert_eq!(v1.vertices.len(), candidate.vertices.len());
        assert_eq!(v1.indices.len(), candidate.indices.len());
        for v in &candidate.vertices {
            let n = Vec3::from_array(v.normal);
            assert!(
                Vec3::from_array(v.pos).is_finite()
                    && n.is_finite()
                    && (n.length() - 1.).abs() < 1e-5
            );
            assert!(v.uv_rough_metal.iter().all(|x| x.is_finite()));
            assert_eq!(v.emissive, [0.; 3]);
        }
        for inds in candidate.indices.as_chunks::<3>().0 {
            let vs = inds.map(|i| candidate.vertices[i as usize]);
            let p = vs.map(|v| Vec3::from_array(v.pos));
            let n = (p[1] - p[0]).cross(p[2] - p[0]);
            assert!(n.length_squared() > 1e-8);
            let normals = vs.map(|v| Vec3::from_array(v.normal));
            assert!(n.dot(normals[0] + normals[1] + normals[2]) > 0.);
        }
        let usage = renderer.resource_usage();
        let candidate_handle = renderer.upload_mesh(&candidate)?;
        renderer.set_mesh_textures(candidate_handle, Some(assets.ordinary_forest_textures))?;
        let old_handle = renderer.upload_mesh(&diagnostic_mesh)?;
        renderer.set_mesh_textures(old_handle, Some(assets.ordinary_forest_textures))?;
        let extra = renderer.resource_usage();
        assert_eq!(extra.meshes, usage.meshes + 2);
        assert_eq!(extra.texture_sets, usage.texture_sets);
        eprintln!(
            "crown shape actual old vertices={} triangles={} bounds={old_bounds:?}; new vertices={} triangles={} woody={woody_triangles} bounds={new_bounds:?} tracked mesh added={}",
            diagnostic_mesh.vertices.len(),
            diagnostic_mesh.indices.len() / 3,
            candidate.vertices.len(),
            candidate.indices.len() / 3,
            extra.mesh_bytes
                - usage.mesh_bytes
                - (diagnostic_mesh.vertices.len() * std::mem::size_of::<PbrVertex>()
                    + diagnostic_mesh.indices.len() * std::mem::size_of::<u32>())
                    as u64
        );
        let crowns = |mesh: &pp_render::MeshData| {
            mesh.indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter_map(|inds| {
                    let vs = inds.map(|i| mesh.vertices[i as usize]);
                    vs.iter()
                        .all(|v| v.uv_rough_metal[2].to_bits() == 0.62_f32.to_bits())
                        .then(|| vs.map(|v| DVec3::from_array(v.pos.map(f64::from))))
                })
                .collect::<Vec<_>>()
        };
        let detailed_mesh =
            pp_render::build_spectral_tree_mesh(14., [0.24, 0.18, 0.10, 1.], [0.72, 0.50, 0.18]);
        let far_mesh = pp_render::build_spectral_tree_proxy_mesh(
            14.,
            [0.24, 0.18, 0.10, 1.],
            [0.72, 0.50, 0.18],
            TreeProxyDetail::Far,
        );
        let crown_sets = [
            crowns(&detailed_mesh),
            crowns(&diagnostic_mesh),
            crowns(&far_mesh),
            crowns(&candidate),
            crowns(&v1),
        ];
        assert!(crown_sets.iter().all(|c| !c.is_empty()));
        // Crown triangle rasterization at two independent world-grid resolutions.
        // Clip to the declared ROI; neighboring submitted roots in a 40m halo
        // contribute to the mask. No terrain, shadows, or RGB classification.
        let raster = |items: &[(Mat4, usize)], origin: DVec3, lo: [f64; 2], spacing: f64| {
            let n = (384. / spacing) as usize;
            let mut bits = vec![false; n * n];
            let cross = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
                (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
            };
            for (m, k) in items {
                for tri in &crown_sets[*k] {
                    let v = tri.map(|p| {
                        let p = m.transform_point3(p.as_vec3()).as_dvec3() + origin;
                        [(p.x - lo[0]) / spacing, (p.z - lo[1]) / spacing]
                    });
                    let area = cross(v[0], v[1], v[2]);
                    if area.abs() < 1e-12 {
                        continue;
                    }
                    let min_x = v
                        .iter()
                        .map(|p| p[0])
                        .fold(f64::INFINITY, f64::min)
                        .floor()
                        .max(0.) as usize;
                    let max_x = v
                        .iter()
                        .map(|p| p[0])
                        .fold(f64::NEG_INFINITY, f64::max)
                        .ceil()
                        .min(n as f64)
                        .max(0.) as usize;
                    let min_z = v
                        .iter()
                        .map(|p| p[1])
                        .fold(f64::INFINITY, f64::min)
                        .floor()
                        .max(0.) as usize;
                    let max_z = v
                        .iter()
                        .map(|p| p[1])
                        .fold(f64::NEG_INFINITY, f64::max)
                        .ceil()
                        .min(n as f64)
                        .max(0.) as usize;
                    for iz in min_z..max_z {
                        for ix in min_x..max_x {
                            let p = [ix as f64 + 0.5, iz as f64 + 0.5];
                            let e = [
                                cross(v[0], v[1], p),
                                cross(v[1], v[2], p),
                                cross(v[2], v[0], p),
                            ];
                            if e.iter().all(|q| *q >= 0.) || e.iter().all(|q| *q <= 0.) {
                                bits[iz * n + ix] = true;
                            }
                        }
                    }
                }
            }
            let count = bits.iter().filter(|v| **v).count();
            (count, n * n)
        };
        // Independent equal-solid-angle upper hemisphere intersection, actual
        // triangles with a conservative per-root local AABB broadphase. Results
        // are geometry-only, within declared halo, not perspective occupancy.
        let bounds = crown_sets.each_ref().map(|tris| {
            let mut lo = DVec3::splat(f64::INFINITY);
            let mut hi = DVec3::splat(f64::NEG_INFINITY);
            for t in tris {
                for p in t {
                    lo = lo.min(*p);
                    hi = hi.max(*p);
                }
            }
            (lo, hi)
        });
        let eye_closure = |items: &[(Mat4, usize)], eye: Vec3, bands: usize, azimuths: usize| {
            let inverse: Vec<_> = items
                .iter()
                .map(|(m, k)| {
                    let inv = m.inverse();
                    (inv, inv.transform_point3(eye).as_dvec3(), *k)
                })
                .collect();
            let mut hits = 0usize;
            let mut broad_tests = 0usize;
            let mut tri_tests = 0usize;
            for iy in 0..bands {
                let y = (iy as f64 + 0.5) / bands as f64;
                let r = (1. - y * y).sqrt();
                for ia in 0..azimuths {
                    let theta = (ia as f64 + 0.5) * std::f64::consts::TAU / azimuths as f64;
                    let d = Vec3::new((r * theta.cos()) as f32, y as f32, (r * theta.sin()) as f32);
                    let hit = inverse.iter().any(|(inv, o, k)| {
                        broad_tests += 1;
                        let d = inv.transform_vector3(d).as_dvec3();
                        let (lo, hi) = bounds[*k];
                        let mut near = 0f64;
                        let mut far = f64::INFINITY;
                        for axis in 0..3 {
                            if d[axis].abs() < 1e-15 {
                                if o[axis] < lo[axis] || o[axis] > hi[axis] {
                                    return false;
                                }
                            } else {
                                let a = (lo[axis] - o[axis]) / d[axis];
                                let b = (hi[axis] - o[axis]) / d[axis];
                                near = near.max(a.min(b));
                                far = far.min(a.max(b));
                                if far < near {
                                    return false;
                                }
                            }
                        }
                        crown_sets[*k].iter().any(|[a, b, c]| {
                            tri_tests += 1;
                            let e1 = *b - *a;
                            let e2 = *c - *a;
                            let p = d.cross(e2);
                            let det = e1.dot(p);
                            if det.abs() < 1e-14 {
                                return false;
                            }
                            let t = *o - *a;
                            let u = t.dot(p) / det;
                            if !(0.0..=1.0).contains(&u) {
                                return false;
                            }
                            let q = t.cross(e1);
                            let v = d.dot(q) / det;
                            v >= 0. && u + v <= 1. && e2.dot(q) / det > 1e-8
                        })
                    });
                    hits += usize::from(hit);
                }
            }
            (hits, bands * azimuths, broad_tests, tri_tests)
        };
        // Same fixed historic A/C/B shots, followed by the first eligible
        // dry-edge fixture from a predeclared signed offset sequence.
        let bx = 8448.;
        let bz = 1920.;
        let dry = [-192., -128., -64., 64., 128., 192.]
            .into_iter()
            .map(|dx| [bx + dx, bz])
            .collect::<Vec<_>>();
        let mut views = vec![
            ("C", [384., -384.]),
            ("A", [8576., -1664.]),
            ("B", [8448., 1920.]),
        ];
        views.extend(dry.into_iter().map(|center| ("D", center)));
        let mut dry_selected = false;
        let mut populations = Vec::new();
        for (label, center) in views {
            if label == "D" && dry_selected {
                break;
            }
            let x = center[0];
            let z = center[1];
            let h = state.sample_world_height_f64(x, z);
            if label == "D" && h <= -15.5 {
                eprintln!("dry preflight {center:?} analytic height={h} reject wet");
                continue;
            }
            let pos = DVec3::new(x, h + 0.02, z);
            state.render_origin = crate::open_world::snap_render_origin(pos).unwrap();
            state.player_world_pos = pos;
            state.player_pos = (pos - state.render_origin).as_vec3();
            state.player_grounded = true;
            state.player_vy = 0.;
            if let Some(ch) = state.player_character {
                state
                    .physics
                    .set_character_position(ch, pos + DVec3::Y * 0.9)?;
            }
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            let before = state.player_world_pos;
            for _ in 0..8 {
                state.update_frame(
                    1. / 60.,
                    &LiveFrameInput {
                        move_z: 1.,
                        ..Default::default()
                    },
                    16.67,
                );
            }
            eprintln!(
                "forest {label} actual local Foot motion before={before:?} after={:?} vista={} (fixture placed, not route from spawn)",
                state.player_world_pos, state.open_world_vista_mode
            );
            state.refresh_clipmap(center, true)?;
            let ground = state.clipmap.surface_height_at(x, z).unwrap();
            let eye = DVec3::new(x, ground + 1.6, z);
            let target = eye + DVec3::Z * 20.;
            state.camera_world_pos = eye;
            state.camera_world_target = target;
            state.camera_pos = (eye - state.render_origin).as_vec3();
            state.camera_target = (target - state.render_origin).as_vec3();
            let local = |x: f32, z: f32| state.terrain.height_at(x, z);
            state.prop_streamer.update(x, z, Some(&local));
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            super::configure_vista_rendering(&mut renderer, &state)?;
            super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
            state.refresh_distant_forest(true);
            // Predeclared dry offsets and cardinal headings; choose first
            // visible old stand contribution before rendering any candidate.
            if label == "D" {
                if !ground.is_finite() || ground <= -15.5 {
                    eprintln!("dry preflight {center:?} committed height={ground} reject wet");
                    continue;
                }
                let mut chosen = None;
                for (yaw, dir) in [
                    ("N", DVec3::Z),
                    ("E", DVec3::X),
                    ("S", DVec3::NEG_Z),
                    ("W", DVec3::NEG_X),
                ] {
                    state.camera_world_target = eye + dir * 20.;
                    state.camera_target =
                        (state.camera_world_target - state.render_origin).as_vec3();
                    super::configure_vista_rendering(&mut renderer, &state)?;
                    super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
                    let probe = build_scene_frame(&state, &assets, width as f32 / height as f32);
                    let pr = probe.stand_draw_range.clone();
                    let mut off = probe.draw_items[..pr.start].to_vec();
                    off.extend_from_slice(&probe.draw_items[pr.end..]);
                    let capture = |renderer: &mut GpuSceneRenderer, draws: &[SceneDrawItem]| {
                        renderer.render_frame_to_rgba8_with_foliage_batches(
                            &SceneFrameInput {
                                camera: probe.camera,
                                lighting: probe.lighting,
                                draw_items: draws,
                                skinned_draws: &probe.skinned_draws,
                                bone_matrices: &probe.bone_matrices,
                                ribbon_vertices: &probe.ribbon_vertices,
                                point_lights: &probe.point_lights,
                                particles: &probe.particles,
                                foliage_mesh: super::foliage_mesh(&state, &assets),
                                debug_lines: probe.debug_lines.as_ref(),
                            },
                            super::foliage_batch(&state, &assets).as_slice(),
                        )
                    };
                    let mut old_items = probe.draw_items.clone();
                    for item in &mut old_items[pr.clone()] {
                        item.mesh = old_handle;
                    }
                    let old = capture(&mut renderer, &old_items)?;
                    let off = capture(&mut renderer, &off)?;
                    let delta = old
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(off.as_chunks::<4>().0)
                        .filter(|(a, b)| a != b)
                        .count();
                    eprintln!(
                        "dry preflight {center:?} yaw={yaw} committed={ground} actual roots={} old/off pixels={delta}",
                        pr.len()
                    );
                    if delta > 0 && !pr.is_empty() {
                        chosen = Some(yaw);
                        break;
                    }
                }
                if chosen.is_none() {
                    continue;
                }
                dry_selected = true;
                eprintln!(
                    "dry selected first qualifying {center:?} yaw={chosen:?} before candidate capture"
                );
            }
            let scene = build_scene_frame(&state, &assets, width as f32 / height as f32);
            let lo = [x - 128., z - 128.];
            let hi = [x + 256., z + 256.];
            let range = scene.stand_draw_range.clone();
            let roots = state.forest_stand.roots().to_vec();
            assert_eq!(range.len(), roots.len());
            assert!(
                scene.draw_items[range.clone()]
                    .iter()
                    .all(|i| i.mesh == assets.ordinary_forest_mesh && !i.casts_shadow)
            );
            populations.push((label, roots.len()));
            let geometry_old: Vec<_> = scene
                .draw_items
                .iter()
                .filter_map(|item| {
                    let k = if item.mesh == assets.prop_tree_mesh {
                        0
                    } else if item.mesh == assets.forest_medium_mesh
                        || item.mesh == assets.ordinary_forest_mesh
                    {
                        1
                    } else if item.mesh == assets.forest_far_mesh {
                        2
                    } else {
                        return None;
                    };
                    let p =
                        item.model.transform_point3(Vec3::ZERO).as_dvec3() + state.render_origin;
                    (p.x >= lo[0] - 40.
                        && p.x < hi[0] + 40.
                        && p.z >= lo[1] - 40.
                        && p.z < hi[1] + 40.)
                        .then_some((item.model, k))
                })
                .collect();
            let mut geometry_new = geometry_old.clone();
            // Derive exact candidate owners by rebuilding from same ordered full
            // draw items, changing only their crown-mesh index in this oracle.
            geometry_new.clear();
            for (index, item) in scene.draw_items.iter().enumerate() {
                let k = if range.contains(&index) {
                    3
                } else if item.mesh == assets.prop_tree_mesh {
                    0
                } else if item.mesh == assets.forest_medium_mesh {
                    1
                } else if item.mesh == assets.forest_far_mesh {
                    2
                } else {
                    continue;
                };
                let p = item.model.transform_point3(Vec3::ZERO).as_dvec3() + state.render_origin;
                if p.x >= lo[0] - 40.
                    && p.x < hi[0] + 40.
                    && p.z >= lo[1] - 40.
                    && p.z < hi[1] + 40.
                {
                    geometry_new.push((item.model, k));
                }
            }
            assert_eq!(geometry_new.len(), geometry_old.len());
            for (a, b) in geometry_old.iter().zip(&geometry_new) {
                assert_eq!(a.0, b.0);
            }
            let old_cover = [
                raster(&geometry_old, state.render_origin, lo, 1.),
                raster(&geometry_old, state.render_origin, lo, 0.5),
            ];
            let new_cover = [
                raster(&geometry_new, state.render_origin, lo, 1.),
                raster(&geometry_new, state.render_origin, lo, 0.5),
            ];
            let local_eye = (eye - state.render_origin).as_vec3();
            let old_eye = [
                eye_closure(&geometry_old, local_eye, 16, 64),
                eye_closure(&geometry_old, local_eye, 32, 128),
            ];
            let new_eye = [
                eye_closure(&geometry_new, local_eye, 16, 64),
                eye_closure(&geometry_new, local_eye, 32, 128),
            ];
            let v1_halo: Vec<_> = geometry_new
                .iter()
                .map(|(m, k)| (*m, if *k == 3 { 4 } else { *k }))
                .collect();
            let v1_cover = [
                raster(&v1_halo, state.render_origin, lo, 1.),
                raster(&v1_halo, state.render_origin, lo, 0.5),
            ];
            let v1_eye = [
                eye_closure(&v1_halo, local_eye, 16, 64),
                eye_closure(&v1_halo, local_eye, 32, 128),
            ];
            let mut full_old = geometry_old.clone();
            let mut full_new = geometry_new.clone();
            let mut full_v1 = v1_halo.clone();
            for item in &scene.draw_items[range.clone()] {
                let p = item.model.transform_point3(Vec3::ZERO).as_dvec3() + state.render_origin;
                if !(p.x >= lo[0] - 40.
                    && p.x < hi[0] + 40.
                    && p.z >= lo[1] - 40.
                    && p.z < hi[1] + 40.)
                {
                    full_old.push((item.model, 1));
                    full_new.push((item.model, 3));
                    full_v1.push((item.model, 4));
                }
            }
            let full_eye = |g: &[(Mat4, usize)]| {
                [
                    eye_closure(g, local_eye, 16, 64),
                    eye_closure(g, local_eye, 32, 128),
                ]
            };
            eprintln!(
                "crown shape {label} same-halo V1 ground={v1_cover:?} eye={v1_eye:?}; historical full-root eye old={:?} V1={:?} V2={:?}",
                full_eye(&full_old),
                full_eye(&full_v1),
                full_eye(&full_new)
            );
            let mut items = scene.draw_items.clone();
            for item in &mut items[range.clone()] {
                item.mesh = candidate_handle;
            }
            for (a, b) in items.iter().zip(&scene.draw_items) {
                assert_eq!(SceneDrawItem { mesh: b.mesh, ..*a }, *b);
            }
            let render = |renderer: &mut GpuSceneRenderer, items: &[SceneDrawItem]| {
                renderer.render_frame_to_rgba8_with_foliage_batches(
                    &SceneFrameInput {
                        camera: scene.camera,
                        lighting: scene.lighting,
                        draw_items: items,
                        skinned_draws: &scene.skinned_draws,
                        bone_matrices: &scene.bone_matrices,
                        ribbon_vertices: &scene.ribbon_vertices,
                        point_lights: &scene.point_lights,
                        particles: &scene.particles,
                        foliage_mesh: super::foliage_mesh(&state, &assets),
                        debug_lines: scene.debug_lines.as_ref(),
                    },
                    super::foliage_batch(&state, &assets).as_slice(),
                )
            };
            renderer.set_static_batching(false);
            let mut old_items = scene.draw_items.clone();
            for item in &mut old_items[range.clone()] {
                item.mesh = old_handle;
            }
            let old = render(&mut renderer, &old_items)?;
            let old_receipt = renderer.static_frame_receipt();
            let candidate_pixels = render(&mut renderer, &items)?;
            let new_receipt = renderer.static_frame_receipt();
            assert_eq!(render(&mut renderer, &scene.draw_items)?, candidate_pixels);
            assert_eq!(renderer.static_frame_receipt(), new_receipt);
            assert_eq!(old_receipt.shadows, new_receipt.shadows);
            renderer.set_static_batching(true);
            renderer.set_static_preparation_optimized(true);
            assert_eq!(render(&mut renderer, &items)?, candidate_pixels);
            assert_eq!(render(&mut renderer, &items)?, candidate_pixels);
            assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
            renderer.set_static_batching(false);
            let mut off = scene.draw_items[..range.start].to_vec();
            off.extend_from_slice(&scene.draw_items[range.end..]);
            let off_pixels = render(&mut renderer, &off)?;
            let changed = |a: &[u8], b: &[u8]| {
                a.as_chunks::<4>()
                    .0
                    .iter()
                    .zip(b.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count()
            };
            let diffs = [
                changed(&old, &candidate_pixels),
                changed(&old, &off_pixels),
                changed(&candidate_pixels, &off_pixels),
            ];
            eprintln!(
                "crown shape {label} roots={} ground old={old_cover:?} new={new_cover:?} eye old={old_eye:?} new={new_eye:?} changed old/new,old/off,new/off={diffs:?} old receipt={old_receipt:?} new receipt={new_receipt:?}",
                roots.len()
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_CROWN_SHAPE_DIR") {
                for (tag, pixels) in [
                    ("old", &old),
                    ("new", &candidate_pixels),
                    ("off", &off_pixels),
                ] {
                    GpuSceneRenderer::save_rgba8_png(
                        std::path::PathBuf::from(&dir).join(format!("{label}-{tag}.png")),
                        width,
                        height,
                        pixels,
                    )?;
                }
            }
            assert_eq!(state.forest_stand.roots(), roots);
            state.forest_stand_enabled = false;
            let disabled = build_scene_frame(&state, &assets, width as f32 / height as f32);
            assert!(disabled.stand_draw_range.is_empty());
            assert_eq!(disabled.draw_items, off);
            state.forest_stand_enabled = true;
            assert_eq!(
                build_scene_frame(&state, &assets, width as f32 / height as f32).draw_items,
                scene.draw_items
            );
            assert_eq!(state.forest_stand.roots(), roots);
            if label == "A" || label == "C" {
                assert!(diffs.iter().all(|n| *n > 0));
            }
        }
        assert_eq!(&populations[..3], &[("C", 22), ("A", 266), ("B", 116)]);
        eprintln!("crown shape dry qualifying view selected={dry_selected}");
        renderer.release_mesh(old_handle)?;
        renderer.release_mesh(candidate_handle)?;
        assert_eq!(renderer.resource_usage(), usage);
        Ok(())
    }

    #[test]
    fn ordinary_forest_stand_material_actual_red() -> EngineResult<()> {
        use pp_assets::{TextureAssetChunk, TexturePixelFormat};
        use pp_base::DVec3;
        use pp_render::{
            SceneDrawItem, TreeProxyDetail, build_ordinary_tree_proxy_mesh,
            build_spectral_tree_proxy_mesh,
        };
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let mut assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let spectral = build_spectral_tree_proxy_mesh(
            14.,
            [0.24, 0.18, 0.10, 1.],
            [0.72, 0.50, 0.18],
            TreeProxyDetail::Medium,
        );
        let mut ordinary = spectral.clone();
        let mut semantic_counts = [0; 2];
        for v in &mut ordinary.vertices {
            if v.uv_rough_metal[2].to_bits() == 0.62_f32.to_bits() {
                semantic_counts[0] += 1;
                v.color = [0.19, 0.29, 0.10, 1.];
            } else {
                assert_eq!(v.uv_rough_metal[2].to_bits(), 0.78_f32.to_bits());
                semantic_counts[1] += 1;
                v.color = [0.15, 0.105, 0.065, 1.];
            }
            v.emissive = [0.; 3];
        }
        assert!(semantic_counts.iter().all(|n| *n > 0));
        assert_eq!(spectral.indices, ordinary.indices);
        assert_eq!(spectral.indices.len() / 3, 204);
        for (a, b) in spectral.vertices.iter().zip(&ordinary.vertices) {
            assert_eq!(a.pos.map(f32::to_bits), b.pos.map(f32::to_bits));
            assert_eq!(a.normal.map(f32::to_bits), b.normal.map(f32::to_bits));
            assert_eq!(
                a.uv_rough_metal.map(f32::to_bits),
                b.uv_rough_metal.map(f32::to_bits)
            );
            assert_eq!(a.ao.to_bits(), b.ao.to_bits());
            assert_eq!(a.color[3].to_bits(), b.color[3].to_bits());
        }
        assert!(spectral.vertices.iter().any(|v| v.emissive != [0.; 3]));
        assert!(ordinary.vertices.iter().all(|v| v.emissive == [0.; 3]));
        let actual_data = build_ordinary_tree_proxy_mesh(
            14.,
            [0.15, 0.105, 0.065, 1.],
            [0.19, 0.29, 0.10, 1.],
            [0.19, 0.29, 0.10, 1.],
            TreeProxyDetail::Medium,
        );
        assert_eq!(actual_data.indices.len(), 600);
        assert_eq!(actual_data.vertices.len(), 236);
        assert!(actual_data.vertices.iter().all(|v| v.emissive == [0.; 3]));
        let new_usage = renderer.resource_usage();
        eprintln!("Actual V2 ordinary singleton {new_usage:?}");
        assert_eq!(new_usage.mesh_bytes, 24_448_032);
        assert_eq!(new_usage.skinned_meshes, 8);
        assert_eq!(new_usage.meshes, 55);
        assert_eq!(new_usage.texture_sets, 1);
        assert_eq!(new_usage.texture_bytes, 16);
        let invalid_map = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255; 3]],
        };
        assert!(
            super::world_builder::upload_ordinary_forest_material(
                &mut renderer,
                &actual_data,
                &invalid_map
            )
            .is_err()
        );
        assert_eq!(renderer.resource_usage(), new_usage);
        let mut invalid_mesh = actual_data.clone();
        invalid_mesh.indices[0] = u32::MAX;
        assert!(
            super::world_builder::upload_ordinary_forest_material(
                &mut renderer,
                &invalid_mesh,
                &invalid_map
            )
            .is_err()
        );
        assert_eq!(renderer.resource_usage(), new_usage);
        renderer.release_mesh(assets.ordinary_forest_mesh)?;
        let released = renderer.resource_usage();
        eprintln!(
            "Actual V2 mesh released {released:?}, mesh delta={}",
            new_usage.mesh_bytes - released.mesh_bytes
        );
        assert_eq!(new_usage.mesh_bytes - released.mesh_bytes, 19392);
        // Independently reconstruct the original ordinary palette on the
        // unchanged spectral geometry for the isolated material comparison.
        let mut isolated_data = build_spectral_tree_proxy_mesh(
            14.,
            [0.15, 0.105, 0.065, 1.],
            [0.; 3],
            TreeProxyDetail::Medium,
        );
        for v in &mut isolated_data.vertices {
            v.color = if v.uv_rough_metal[2].to_bits() == 0.62_f32.to_bits() {
                [0.19, 0.29, 0.10, 1.]
            } else {
                [0.15, 0.105, 0.065, 1.]
            };
            v.emissive = [0.; 3];
        }
        let old_mesh = renderer.upload_mesh(&isolated_data)?;
        renderer.set_mesh_textures(old_mesh, Some(assets.ordinary_forest_textures))?;
        assets.ordinary_forest_mesh = old_mesh;
        let actual_data = isolated_data;
        assert_eq!(actual_data.indices, ordinary.indices);
        assert_eq!(actual_data.vertices, ordinary.vertices);
        let usage0 = renderer.resource_usage();
        assert_eq!(usage0.meshes, 55);
        assert_eq!(usage0.texture_sets, 1);
        assert_eq!(usage0.mesh_bytes, 24_461_328);
        assert_eq!(usage0.texture_bytes, 16);
        let invalid_map = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255; 3]],
        };
        assert!(
            super::world_builder::upload_ordinary_forest_material(
                &mut renderer,
                &actual_data,
                &invalid_map
            )
            .is_err()
        );
        assert_eq!(renderer.resource_usage(), usage0);
        let mut invalid_mesh = actual_data.clone();
        invalid_mesh.indices[0] = u32::MAX;
        assert!(
            super::world_builder::upload_ordinary_forest_material(
                &mut renderer,
                &invalid_mesh,
                &invalid_map
            )
            .is_err()
        );
        assert_eq!(renderer.resource_usage(), usage0);
        eprintln!(
            "ordinary stand isolated old singleton {usage0:?}, actual invalid texture after mesh rollback and invalid mesh no allocations exact"
        );
        let live_handle = renderer.upload_mesh(&build_ordinary_tree_proxy_mesh(
            14.,
            [0.15, 0.105, 0.065, 1.],
            [0.19, 0.29, 0.10, 1.],
            [0.19, 0.29, 0.10, 1.],
            TreeProxyDetail::Medium,
        ))?;
        renderer.set_mesh_textures(live_handle, Some(assets.ordinary_forest_textures))?;
        assets.ordinary_forest_mesh = live_handle;
        let texture_mesh = renderer.upload_mesh(&spectral)?;
        let palette_mesh = renderer.upload_mesh(&ordinary)?;
        let both_mesh = renderer.upload_mesh(&ordinary)?;
        let neutral = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255; 4]],
        };
        let authored = renderer.upload_texture_set(&pp_render::MaterialTextures {
            base_color: &neutral,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: pp_render::SurfaceCoverage::Solid,
        })?;
        renderer.set_mesh_textures(texture_mesh, Some(authored))?;
        renderer.set_mesh_textures(both_mesh, Some(authored))?;
        let usage1 = renderer.resource_usage();
        assert_eq!(usage1.meshes, usage0.meshes + 4);
        assert_eq!(usage1.texture_sets, usage0.texture_sets + 1);
        eprintln!(
            "ordinary stand diagnostic resources {usage0:?} -> {usage1:?}; semantic crown/bark vertices={semantic_counts:?}, indices={}",
            spectral.indices.len()
        );
        let mut verified_actual_material = false;
        let mut populations = Vec::new();
        for (label, center) in [
            ("C", [384., -384.]),
            ("A", [8576., -1664.]),
            ("B", [8448., 1920.]),
        ] {
            let [x, z] = center;
            let pos = DVec3::new(x, state.sample_world_height_f64(x, z) + 0.02, z);
            state.render_origin = crate::open_world::snap_render_origin(pos).unwrap();
            state.player_world_pos = pos;
            state.player_pos = (pos - state.render_origin).as_vec3();
            state.player_grounded = true;
            state.player_vy = 0.;
            if let Some(ch) = state.player_character {
                state
                    .physics
                    .set_character_position(ch, pos + DVec3::Y * 0.9)?;
            }
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            for _ in 0..8 {
                state.update_frame(
                    1. / 60.,
                    &LiveFrameInput {
                        move_z: 1.,
                        ..Default::default()
                    },
                    16.67,
                );
            }
            state.refresh_clipmap(center, true)?;
            let eye = DVec3::new(x, state.clipmap.surface_height_at(x, z).unwrap() + 1.6, z);
            let target = eye + DVec3::Z * 20.;
            state.camera_world_pos = eye;
            state.camera_world_target = target;
            state.camera_pos = (eye - state.render_origin).as_vec3();
            state.camera_target = (target - state.render_origin).as_vec3();
            let local = |x: f32, z: f32| state.terrain.height_at(x, z);
            state.prop_streamer.update(x, z, Some(&local));
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            super::configure_vista_rendering(&mut renderer, &state)?;
            super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
            state.refresh_distant_forest(true);
            let scene = build_scene_frame(&state, &assets, width as f32 / height as f32);
            let range = scene.stand_draw_range.clone();
            assert_eq!(range.len(), state.forest_stand.roots().len());
            populations.push(range.len());
            let stand = &scene.draw_items[range.clone()];
            assert!(stand.iter().all(|row| !row.casts_shadow));
            let actual_distinct = stand.iter().all(|row| {
                row.mesh == assets.ordinary_forest_mesh
                    && row.material_id == pp_render::MaterialAtlasId::WeatheredStone as u32
            });
            assert_ne!(assets.ordinary_forest_mesh, assets.forest_medium_mesh);
            assert_ne!(assets.ordinary_forest_mesh, assets.forest_far_mesh);
            assert_ne!(assets.ordinary_forest_mesh, assets.prop_tree_mesh);
            assert_ne!(assets.ordinary_forest_mesh, assets.macro_world_tree_mesh);
            assert!(actual_distinct);
            verified_actual_material |= label == "A" && actual_distinct;
            assert!(
                scene.draw_items[..range.start]
                    .iter()
                    .chain(&scene.draw_items[range.end..])
                    .all(|row| row.mesh != assets.ordinary_forest_mesh)
            );
            let render = |renderer: &mut GpuSceneRenderer, items: &[SceneDrawItem]| {
                renderer.render_frame_to_rgba8_with_foliage_batches(
                    &SceneFrameInput {
                        camera: scene.camera,
                        lighting: scene.lighting,
                        draw_items: items,
                        skinned_draws: &scene.skinned_draws,
                        bone_matrices: &scene.bone_matrices,
                        ribbon_vertices: &scene.ribbon_vertices,
                        point_lights: &scene.point_lights,
                        particles: &scene.particles,
                        foliage_mesh: super::foliage_mesh(&state, &assets),
                        debug_lines: scene.debug_lines.as_ref(),
                    },
                    super::foliage_batch(&state, &assets).as_slice(),
                )
            };
            let mut off = scene.draw_items[..range.start].to_vec();
            off.extend_from_slice(&scene.draw_items[range.end..]);
            let old_off = render(&mut renderer, &off)?;
            let production = render(&mut renderer, &scene.draw_items)?;
            let production_receipt = renderer.static_frame_receipt();
            let mut isolated_old = scene.draw_items.clone();
            for row in &mut isolated_old[range.clone()] {
                row.mesh = old_mesh;
            }
            let old_shape_pixels = render(&mut renderer, &isolated_old)?;
            assert_eq!(renderer.static_frame_receipt(), production_receipt);
            let delta = production
                .as_chunks::<4>()
                .0
                .iter()
                .zip(old_shape_pixels.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                delta,
                match label {
                    "A" => 76475,
                    "C" => 16340,
                    "B" => 0,
                    _ => unreachable!(),
                }
            );
            eprintln!(
                "Ordinary stand {label} live V2 vs isolated old shape changed={delta}; exact scene receipt {production_receipt:?}"
            );
            renderer.set_static_batching(true);
            renderer.set_static_preparation_optimized(true);
            assert_eq!(render(&mut renderer, &scene.draw_items)?, production);
            assert_eq!(render(&mut renderer, &scene.draw_items)?, production);
            assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
            renderer.set_static_batching(false);
            if let Some(dir) = std::env::var_os("PLAYPILOT_ORDINARY_FOREST_RED_DIR") {
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(dir).join(format!("{label}-production.png")),
                    width,
                    height,
                    &production,
                )?;
            }
            let mut images = Vec::new();
            for (name, mesh) in [
                ("old", Some(assets.forest_medium_mesh)),
                ("texture", Some(texture_mesh)),
                ("palette", Some(palette_mesh)),
                ("both", Some(both_mesh)),
            ] {
                let mut items = scene.draw_items.clone();
                if let Some(mesh) = mesh {
                    for item in &mut items[range.clone()] {
                        item.mesh = mesh;
                    }
                }
                assert_eq!(&items[..range.start], &scene.draw_items[..range.start]);
                assert_eq!(&items[range.end..], &scene.draw_items[range.end..]);
                for (actual, expected) in items[range.clone()].iter().zip(stand) {
                    assert_eq!(
                        SceneDrawItem {
                            mesh: expected.mesh,
                            ..*actual
                        },
                        *expected
                    );
                }
                let image = render(&mut renderer, &items)?;
                assert_eq!(
                    renderer.static_frame_receipt().depth,
                    production_receipt.depth
                );
                assert_eq!(
                    renderer.static_frame_receipt().scene,
                    production_receipt.scene
                );
                assert_eq!(
                    renderer.static_frame_receipt().shadows,
                    production_receipt.shadows
                );
                assert_eq!(
                    renderer.static_frame_receipt().uploaded_bytes,
                    production_receipt.uploaded_bytes
                );
                eprintln!(
                    "ordinary stand {label}-{name} roots={} scene={:?} preparation={:?}",
                    range.len(),
                    renderer.static_frame_receipt(),
                    renderer.static_preparation_receipt()
                );
                if let Some(dir) = std::env::var_os("PLAYPILOT_ORDINARY_FOREST_RED_DIR") {
                    GpuSceneRenderer::save_rgba8_png(
                        std::path::PathBuf::from(dir).join(format!("{label}-{name}.png")),
                        width,
                        height,
                        &image,
                    )?;
                }
                images.push(image);
            }
            assert_eq!(
                old_shape_pixels, images[3],
                "isolated old topology must match the independent combined palette+texture reference"
            );
            assert_eq!(render(&mut renderer, &off)?, old_off);
            let original_roots = state.forest_stand.roots().to_vec();
            state.forest_stand_enabled = false;
            let disabled = build_scene_frame(&state, &assets, width as f32 / height as f32);
            assert!(disabled.stand_draw_range.is_empty());
            assert_eq!(disabled.draw_items, off);
            assert_eq!(renderer.resource_usage(), usage1);
            state.forest_stand_enabled = true;
            assert_eq!(state.forest_stand.roots(), original_roots);
            assert_eq!(
                build_scene_frame(&state, &assets, width as f32 / height as f32).draw_items,
                scene.draw_items
            );
            let changed = |a: &[u8], b: &[u8]| {
                a.as_chunks::<4>()
                    .0
                    .iter()
                    .zip(b.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count()
            };
            let n = [
                changed(&images[0], &old_off),
                changed(&images[0], &images[1]),
                changed(&images[0], &images[2]),
                changed(&images[0], &images[3]),
            ];
            eprintln!(
                "ordinary stand {label} exact root count={}, distinct production={actual_distinct}, eye={eye:?}, changed old/off, texture, palette, both={n:?}",
                range.len()
            );
            if label == "A" || label == "C" {
                assert!(
                    n.iter().all(|v| *v > 0),
                    "positive actual material variant control"
                );
            }
            if label == "B" {
                assert_eq!(n, [0; 4], "wet-center control exact");
            }
            if let Some(dir) = std::env::var_os("PLAYPILOT_ORDINARY_FOREST_RED_DIR") {
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(dir).join(format!("{label}-off.png")),
                    width,
                    height,
                    &old_off,
                )?;
            }
        }
        assert_eq!(populations, [22, 266, 116]);
        renderer.set_mesh_textures(texture_mesh, None)?;
        renderer.set_mesh_textures(both_mesh, None)?;
        for mesh in [texture_mesh, palette_mesh, both_mesh] {
            renderer.release_mesh(mesh)?;
        }
        renderer.release_texture_set(authored)?;
        renderer.release_mesh(live_handle)?;
        assert_eq!(renderer.resource_usage(), usage0);
        assert!(verified_actual_material);
        renderer.release_mesh(old_mesh)?;
        renderer.release_texture_set(assets.ordinary_forest_textures)?;
        let final_usage = renderer.resource_usage();
        assert_eq!(final_usage.meshes, usage0.meshes - 1);
        assert_eq!(final_usage.mesh_bytes, usage0.mesh_bytes - 32_688);
        assert_eq!(final_usage.texture_sets, usage0.texture_sets - 1);
        assert_eq!(final_usage.texture_bytes, usage0.texture_bytes - 16);
        assert_eq!(final_usage.skinned_meshes, usage0.skinned_meshes);
        eprintln!(
            "ordinary stand isolated old material release exact {usage0:?} -> {final_usage:?}; optimized repeat zero-write; opt-out retains singleton"
        );
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn world_vista_distant_forest_changes_far_pixels_with_bounded_draws() -> EngineResult<()> {
        let (width, height) = (1280, 720);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.setup_world_vista_shot();
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(state.open_world_vista_mode);
        super::configure_vista_rendering(&mut renderer, &state)?;
        state.refresh_distant_forest(true);
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let range = built.forest_draw_range.clone();
        assert_eq!(range.len(), state.distant_forest.proxies().len());
        let mut baseline_items = built.draw_items[..range.start].to_vec();
        baseline_items.extend_from_slice(&built.draw_items[range.end..]);
        let render = |renderer: &mut GpuSceneRenderer, draw_items: &[pp_render::SceneDrawItem]| {
            renderer.render_frame_to_rgba8(&SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: None,
                debug_lines: built.debug_lines.as_ref(),
            })
        };
        let baseline = render(&mut renderer, &baseline_items)?;
        let before = renderer.static_frame_receipt();
        renderer.set_static_preparation_optimized(false);
        let full_reference = render(&mut renderer, &built.draw_items)?;
        let reference_counts = renderer.static_frame_receipt();
        let reference_prep = renderer.static_preparation_receipt();
        renderer.set_static_preparation_optimized(true);
        let full = render(&mut renderer, &built.draw_items)?;
        let after = renderer.static_frame_receipt();
        assert_eq!(full_reference, full);
        assert_eq!(reference_counts, after);
        assert_eq!(
            renderer.static_preparation_receipt().written_bytes,
            after.uploaded_bytes
        );
        assert_eq!(render(&mut renderer, &built.draw_items)?, full);
        let optimized_prep = renderer.static_preparation_receipt();
        assert_eq!(optimized_prep.written_bytes, 0);
        assert_eq!(optimized_prep.write_calls, 0);
        assert_eq!(optimized_prep.draw_affine_tests, 0);
        assert!(reference_prep.draw_affine_tests > 0);
        eprintln!(
            "forest static prep reference={reference_prep:?}, unchanged optimized={optimized_prep:?}, exact pixels and draw counts"
        );
        let changed = |image: &[u8]| {
            baseline
                .as_chunks::<4>()
                .0
                .iter()
                .zip(image.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        assert!(changed(&full) > 0);
        assert!(after.scene.solid_draws <= before.scene.solid_draws + 2);
        assert!(after.depth.solid_draws <= before.depth.solid_draws + 2);
        eprintln!(
            "forest A/B baseline={before:?}, full={after:?}, changed pixels={}",
            changed(&full)
        );
        for mesh in [assets.forest_medium_mesh, assets.forest_far_mesh] {
            let mut items = baseline_items.clone();
            items.extend(
                built.draw_items[range.clone()]
                    .iter()
                    .filter(|item| item.mesh == mesh)
                    .copied(),
            );
            let image = render(&mut renderer, &items)?;
            let receipt = renderer.static_frame_receipt();
            let label = if mesh == assets.forest_medium_mesh {
                "medium"
            } else {
                "far"
            };
            eprintln!(
                "forest {label} only: submitted={} visible={} pixels={}",
                items.len() - baseline_items.len(),
                receipt
                    .scene
                    .solid_instances
                    .saturating_sub(before.scene.solid_instances),
                changed(&image)
            );
        }
        for threshold in [2_000.0, 5_000.0, 10_000.0] {
            let mut items = baseline_items.clone();
            for (proxy, item) in state
                .distant_forest
                .proxies()
                .iter()
                .zip(&built.draw_items[range.clone()])
            {
                let delta = proxy.world_pos - state.camera_world_pos;
                if delta.x.hypot(delta.z) >= threshold {
                    items.push(*item);
                }
            }
            let image = render(&mut renderer, &items)?;
            let receipt = renderer.static_frame_receipt();
            eprintln!(
                "forest beyond {threshold}m: submitted={} visible solid delta={} changed pixels={} draw delta={} upload delta={}",
                items.len() - baseline_items.len(),
                receipt
                    .scene
                    .solid_instances
                    .saturating_sub(before.scene.solid_instances),
                changed(&image),
                receipt
                    .scene
                    .solid_draws
                    .saturating_sub(before.scene.solid_draws),
                receipt.uploaded_bytes.saturating_sub(before.uploaded_bytes)
            );
            if threshold <= 5_000.0 {
                assert!(changed(&image) > 0);
                assert!(receipt.scene.solid_instances > before.scene.solid_instances);
            }
        }
        // Three same-scene conditions in counterbalanced blocks. Warm each mode
        // once then measure its second readback; toggling invalidates cache by design.
        let mut timings = [Vec::new(), Vec::new(), Vec::new()];
        let mut prep = [Vec::new(), Vec::new(), Vec::new()];
        for i in 0..6 {
            for offset in 0..3 {
                let kind = (i + offset) % 3;
                renderer.set_static_preparation_optimized(kind != 1);
                let items = if kind == 0 {
                    &baseline_items
                } else {
                    &built.draw_items
                };
                let _ = render(&mut renderer, items)?;
                let start = std::time::Instant::now();
                let image = render(&mut renderer, items)?;
                timings[kind].push(start.elapsed().as_secs_f64() * 1000.0);
                let receipt = renderer.static_preparation_receipt();
                prep[kind].push(receipt);
                assert_eq!(&image, if kind == 0 { &baseline } else { &full });
                assert_eq!(
                    receipt.written_bytes,
                    if kind == 1 { after.uploaded_bytes } else { 0 }
                );
            }
        }
        for (kind, label) in ["forest off", "forest reference on", "forest optimized on"]
            .iter()
            .enumerate()
        {
            let values = &mut timings[kind];
            values.sort_by(f64::total_cmp);
            let median_us = |map: fn(&pp_render::StaticPreparationReceipt) -> u64| {
                let mut v: Vec<_> = prep[kind].iter().map(map).collect();
                v.sort_unstable();
                (v[2] + v[3]) / 2
            };
            eprintln!(
                "{label}: 6 warmed readbacks median={:.2}ms max={:.2}ms; median CPU packing={}us upload={}us encode={}us, actual writes={}B calls={}, affine packing={} draw={}",
                (values[2] + values[3]) * 0.5,
                values[5],
                median_us(|r| r.packing_us),
                median_us(|r| r.upload_us),
                median_us(|r| r.encode_us),
                prep[kind][0].written_bytes,
                prep[kind][0].write_calls,
                prep[kind][0].packing_affine_tests,
                prep[kind][0].draw_affine_tests
            );
        }
        // Rebase all models and camera together, then translate camera locally.
        // Compare optimized and reference under the actual changed packed rows.
        let offset = pp_base::Vec3::new(512.0, 0.0, -256.0);
        let shifted: Vec<_> = built
            .draw_items
            .iter()
            .map(|item| {
                let mut item = *item;
                item.model = pp_base::Mat4::from_translation(-offset) * item.model;
                item
            })
            .collect();
        let camera = pp_render::RenderCamera {
            position: built.camera.position - offset + pp_base::Vec3::X * 5.0,
            target: built.camera.target - offset,
            ..built.camera
        };
        let moved = SceneFrameInput {
            camera,
            lighting: built.lighting,
            draw_items: &shifted,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: None,
            debug_lines: built.debug_lines.as_ref(),
        };
        renderer.set_static_preparation_optimized(true);
        let optimized_moved = renderer.render_frame_to_rgba8(&moved)?;
        let moved_counts = renderer.static_frame_receipt();
        let moved_prep = renderer.static_preparation_receipt();
        assert!(moved_prep.written_bytes > 0);
        renderer.set_static_preparation_optimized(false);
        assert_eq!(renderer.render_frame_to_rgba8(&moved)?, optimized_moved);
        assert_eq!(renderer.static_frame_receipt(), moved_counts);
        eprintln!("forest moved/rebase exact reference: {moved_prep:?}");

        // Shift the desired catalogue away, then return to this exact camera
        // and near window with only the normal single-update child budget.
        // Compare the former whole-tile omission policy to the actual
        // readiness-gated parent rows without changing any root transforms.
        let mut distant_near = crate::open_world::CellPropStreamer::new();
        distant_near.update(8192.0, -8192.0, None);
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        state.distant_forest.update(
            [8192.0, -8192.0],
            &distant_near,
            &state.clipmap,
            Some(&local),
            true,
        );
        state.refresh_distant_forest(false);
        let transient = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let forest_range = transient.forest_draw_range.clone();
        let mut old_items = transient.draw_items[..forest_range.start].to_vec();
        let mut restored = Vec::new();
        for (proxy, item) in state
            .distant_forest
            .proxies()
            .iter()
            .zip(&transient.draw_items[forest_range.clone()])
        {
            if state.distant_forest.omitted_by_previous_near_rule(proxy) {
                restored.push(*proxy);
            } else {
                old_items.push(*item);
            }
        }
        old_items.extend_from_slice(&transient.draw_items[forest_range.end..]);
        assert!(!restored.is_empty());
        let transient_render = |renderer: &mut GpuSceneRenderer,
                                camera: pp_render::RenderCamera,
                                items: &[pp_render::SceneDrawItem]| {
            renderer.render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: transient.lighting,
                draw_items: items,
                skinned_draws: &transient.skinned_draws,
                bone_matrices: &transient.bone_matrices,
                ribbon_vertices: &transient.ribbon_vertices,
                point_lights: &transient.point_lights,
                particles: &transient.particles,
                foliage_mesh: None,
                debug_lines: transient.debug_lines.as_ref(),
            })
        };
        // Also inspect a fixed diagnostic view of a representative in the
        // real transient cut. The normal aerial view may occlude some roots.
        let selected = restored[0];
        let position = (selected.world_pos - state.render_origin).as_vec3();
        let low_camera = pp_render::RenderCamera {
            position: position + pp_base::Vec3::new(0.0, 15.0, 60.0),
            target: position + pp_base::Vec3::Y * 6.0,
            ..transient.camera
        };
        let mut changes = 0;
        for (label, camera) in [("vista", transient.camera), ("diagnostic", low_camera)] {
            renderer.set_static_preparation_optimized(true);
            let old_image = transient_render(&mut renderer, camera, &old_items)?;
            let old_receipt = renderer.static_frame_receipt();
            let new_image = transient_render(&mut renderer, camera, &transient.draw_items)?;
            let new_receipt = renderer.static_frame_receipt();
            let actual_writes = renderer.static_preparation_receipt();
            assert_eq!(
                transient_render(&mut renderer, camera, &transient.draw_items)?,
                new_image
            );
            assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
            renderer.set_static_preparation_optimized(false);
            assert_eq!(
                transient_render(&mut renderer, camera, &transient.draw_items)?,
                new_image
            );
            assert_eq!(renderer.static_frame_receipt(), new_receipt);
            let delta = old_image
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new_image.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count();
            changes += delta;
            eprintln!(
                "forest coverage {label}: restored={} pixel delta={delta}, old={old_receipt:?} new={new_receipt:?}, actual writes={actual_writes:?}",
                restored.len()
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_FOREST_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                for (variant, image) in [("old", &old_image), ("new", &new_image)] {
                    GpuSceneRenderer::save_rgba8_png(
                        dir.join(format!("forest-coverage-{label}-{variant}.png")),
                        width,
                        height,
                        image,
                    )?;
                }
            }
        }
        assert!(changes > 0);
        state.refresh_distant_forest(true);
        assert!(
            !state
                .distant_forest
                .proxies()
                .iter()
                .any(|p| state.distant_forest.omitted_by_previous_near_rule(p))
        );
        let settled = build_scene_frame(&state, &assets, width as f32 / height as f32);
        assert_eq!(settled.draw_items.len(), built.draw_items.len());
        assert_eq!(render(&mut renderer, &settled.draw_items)?, full);
        eprintln!(
            "forest coverage settled original exact {} pixels",
            width * height
        );
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn vista_terrain_material_remains_anchored_across_real_render_origin_changes()
    -> EngineResult<()> {
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.setup_world_vista_shot();
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(true);
        renderer.set_settings(pp_render::RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..renderer.settings()
        });
        let shader = pp_render::SceneShader::PbrScene.builtin_source();
        let end = "return vec4<f32>(max(color, vec3<f32>(0.0)), in.color.a);";
        let anchored = shader.replace(end, "return vec4<f32>(albedo, 1.0);");
        let legacy = anchored.replace("in.world_pos + frame.material_origin.xyz", "in.world_pos");
        assert_ne!(legacy, anchored);
        assert_eq!(shader.matches(end).count(), 1);
        let shift = pp_base::DVec3::new(512.0, 0.0, -512.0);
        let mut outcomes = Vec::new();
        for label in ["vista", "crownspire-road"] {
            if label != "vista" {
                let [x, z] = crate::open_world::GRACE_WAYPOINTS[1].xz;
                let road = crate::open_world::SeoulScaleWorldField::sample_road_factor(x, z);
                assert!(road > 0.95);
                let ground = state.sample_world_height_f64(x, z);
                let eye = pp_base::DVec3::new(x - 8.0, ground + 14.0, z + 20.0);
                let target = pp_base::DVec3::new(x, ground, z);
                state.camera_world_pos = eye;
                state.camera_world_target = target;
                state.render_origin =
                    crate::open_world::snap_render_origin(eye).ok_or_else(|| {
                        pp_base::EngineError::InvalidArgument("invalid road fixture origin".into())
                    })?;
                state.camera_pos = state.to_render_space(eye);
                state.camera_target = state.to_render_space(target);
                state.refresh_clipmap([eye.x, eye.z], true)?;
                super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
                eprintln!(
                    "terrain road fixture xz=({x},{z}), canonical CPU road factor={road}, committed geometry unchanged during rebase"
                );
            }
            let base_origin = state.render_origin;
            let revision = state.clipmap.surface_revision();
            let terrain_tris = state.clipmap.total_triangles();
            let capture = |r: &mut GpuSceneRenderer,
                           state: &mut AshenGameState,
                           origin: pp_base::DVec3,
                           empty: bool|
             -> EngineResult<Vec<u8>> {
                state.render_origin = origin;
                state.camera_pos = state.to_render_space(state.camera_world_pos);
                state.camera_target = state.to_render_space(state.camera_world_target);
                super::configure_vista_rendering(r, state)?;
                let built = build_scene_frame(state, &assets, width as f32 / height as f32);
                let mut items: Vec<_> = built
                    .draw_items
                    .iter()
                    .copied()
                    .filter(|item| assets.clipmap_ring_meshes.contains(&item.mesh))
                    .collect();
                if empty {
                    items.clear();
                }
                for item in &mut items {
                    item.casts_shadow = false;
                }
                let mut lighting = pp_render::SceneLightingParams {
                    enable_ssao: false,
                    enable_god_rays: false,
                    bloom_intensity: 0.0,
                    time_sec: 1.25,
                    ..built.lighting
                };
                lighting.atmosphere.sun_intensity = 0.0;
                r.render_frame_to_rgba8(&SceneFrameInput {
                    camera: built.camera,
                    lighting,
                    draw_items: &items,
                    ..Default::default()
                })
            };
            renderer.reload_shader(pp_render::SceneShader::PbrScene, &legacy)?;
            let old_a = capture(&mut renderer, &mut state, base_origin, false)?;
            let old_b = capture(&mut renderer, &mut state, base_origin + shift, false)?;
            renderer.reload_shader(pp_render::SceneShader::PbrScene, &anchored)?;
            let new_a = capture(&mut renderer, &mut state, base_origin, false)?;
            let new_b = capture(&mut renderer, &mut state, base_origin + shift, false)?;
            let rendered = renderer.static_frame_receipt();
            let prep = renderer.static_preparation_receipt();
            assert_eq!(
                capture(&mut renderer, &mut state, base_origin + shift, false)?,
                new_b
            );
            assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
            let sky_a = capture(&mut renderer, &mut state, base_origin, true)?;
            let sky_b = capture(&mut renderer, &mut state, base_origin + shift, true)?;
            let mask: Vec<_> = new_a
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new_b.as_chunks::<4>().0)
                .zip(sky_a.as_chunks::<4>().0)
                .zip(sky_b.as_chunks::<4>().0)
                .map(|(((a, b), sa), sb)| a != sa && b != sb)
                .collect();
            let compare = |a: &[u8], b: &[u8]| {
                let mut count = 0;
                let mut changed = 0;
                let mut sum = 0u64;
                let mut max = 0;
                for ((a, b), &mask) in a
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(b.as_chunks::<4>().0)
                    .zip(&mask)
                {
                    if mask {
                        count += 1;
                        changed += usize::from(a != b);
                        for c in 0..3 {
                            let d = a[c].abs_diff(b[c]);
                            sum += u64::from(d);
                            max = max.max(d);
                        }
                    }
                }
                (count, changed, max, sum as f64 / (count * 3) as f64)
            };
            let before = compare(&old_a, &old_b);
            let after = compare(&new_a, &new_b);
            eprintln!(
                "sample terrain origin {label}: common/changed/max/mean RGB8 old={before:?}, anchored={after:?}; static={rendered:?}, actual changed rows={prep:?}, tris={terrain_tris}"
            );
            // Record both view outcomes before enforcing the original
            // assertion for both, so a failure cannot hide the other evidence.
            outcomes.push((label, before, after));
            assert_eq!(state.clipmap.surface_revision(), revision);
            assert_eq!(state.clipmap.total_triangles(), terrain_tris);
            if let Some(dir) = std::env::var_os("PLAYPILOT_TERRAIN_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                for (variant, image) in [
                    ("local-before", &old_a),
                    ("local-shifted", &old_b),
                    ("anchored-before", &new_a),
                    ("anchored-shifted", &new_b),
                ] {
                    GpuSceneRenderer::save_rgba8_png(
                        dir.join(format!("terrain-{label}-{variant}.png")),
                        width,
                        height,
                        image,
                    )?;
                }
            }
            state.render_origin = base_origin;
            state.camera_pos = state.to_render_space(state.camera_world_pos);
            state.camera_target = state.to_render_space(state.camera_world_target);
        }
        renderer.reload_shader(pp_render::SceneShader::PbrScene, shader)?;
        for (label, before, after) in outcomes {
            match label {
                "vista" => {
                    // Actual minified aerial legacy and anchored reads both
                    // had mean 1.104e-5 RGB8. This view is a strict absolute
                    // non-regression check, not a claimed defect reproduction.
                    assert!(before.0 > 1000 && before.0 == after.0);
                    assert!(after.3 < 0.001, "minified aerial RGB8 mean: {after:?}");
                }
                "crownspire-road" => {
                    // Retain the original resolved-view failure/recovery
                    // requirement unchanged.
                    assert!(
                        before.0 > 1000 && before.3 > 0.5 && after.3 < before.3 * 0.1,
                        "resolved sample origin assertion failed: before={before:?}, after={after:?}"
                    );
                }
                _ => panic!("unknown material origin diagnostic view: {label}"),
            }
        }
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn live_foot_boundary_preserves_ground_atmospheric_contrast() -> EngineResult<()> {
        use pp_base::{DVec3, Mat4, Quat, Vec3};
        use pp_render::{MeshData, PbrVertex, RenderCamera, SceneDrawItem, SceneLightingParams};
        let (width, height) = (97, 65);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        renderer.set_settings(pp_render::RenderSettings {
            cloud_coverage: 0.,
            antialiasing: false,
            ..renderer.settings()
        });
        let terrain = build_ashen_terrain()?;
        let mut state = AshenGameState::new(terrain, Vec::new(), false, 0)?;
        let vertex = |x, y| {
            PbrVertex::new(
                [x, y, 0.],
                [0., 0., 1.],
                [0., 0., 0., 1.],
                [0., 0., 1., 0.],
                [0.; 3],
                1.,
            )
        };
        let mut plane = MeshData::new();
        plane.push_quad(
            vertex(-1., -1.),
            vertex(1., -1.),
            vertex(1., 1.),
            vertex(-1., 1.),
        );
        let mesh = renderer.upload_mesh(&plane)?;
        let mut contrasts = Vec::new();
        let mut images = Vec::new();
        let mut fixed_eye_y = None;
        for x in [119.9_f64, 120.1, 119.9] {
            let ground = state.sample_world_height_f64(x, 0.);
            let pos = DVec3::new(x, ground + 0.02, 0.);
            state.player_world_pos = pos;
            state.player_pos = pos.as_vec3();
            state.player_grounded = true;
            state.player_vy = 0.;
            if let Some(ch) = state.player_character {
                state
                    .physics
                    .set_character_position(ch, pos + DVec3::new(0., 0.9, 0.))?;
            }
            // Exercise actual live frame branch, not a direct mode setter.
            // Zero elapsed time isolates the instantaneous transition from
            // later intentional mood interpolation, motion and camera shake.
            state.update_frame(0., &LiveFrameInput::default(), 0.);
            assert_eq!(state.open_world_vista_mode, x >= 120.);
            let actual_eye = state.camera_world_pos;
            let y = *fixed_eye_y.get_or_insert(actual_eye.y);
            eprintln!(
                "actual live Foot x={x} player={:?}, ground={ground}, eye={actual_eye:?}, target={:?}, vista={}, fog density={} start={} end={}, origin={:?}",
                state.player_world_pos,
                state.camera_world_target,
                state.open_world_vista_mode,
                state.current_atm.fog_density,
                state.current_atm.fog_start,
                state.current_atm.fog_end,
                state.render_origin
            );
            // Same translated camera/geometry/light fixture at every
            // boundary pose; only real configure_vista_rendering is invoked.
            // Constant falloff intentionally isolates the binary fog model.
            state.camera_world_pos = DVec3::new(x, y, 0.);
            state.camera_world_target = DVec3::new(x, y, -1.);
            super::configure_vista_rendering(&mut renderer, &state)?;
            eprintln!(
                "actual configured aerial={:?}, depth={:?}, fixed diagnostic eye height={y}",
                renderer.aerial_perspective(),
                renderer.depth_mode()
            );
            let camera = RenderCamera {
                position: state.to_render_space(state.camera_world_pos),
                target: state.to_render_space(state.camera_world_target),
                near: 0.25,
                far: 18_500.,
                ..Default::default()
            };
            let mut lighting = SceneLightingParams {
                atmosphere: state.current_atm,
                color_grading: pp_render::ColorGradingPreset::Neutral,
                bloom_intensity: 0.,
                enable_ssao: false,
                enable_god_rays: false,
                height_fog_falloff: 0.062,
                ..Default::default()
            };
            lighting.atmosphere.sun_intensity = 0.;
            lighting.atmosphere.ambient_intensity = 0.;
            let distance = 160_f32;
            let item = |side: f32, e: f32| {
                let mut d = SceneDrawItem::new(
                    mesh,
                    Mat4::from_scale_rotation_translation(
                        Vec3::new(distance * 0.08, distance * 0.20, 1.),
                        Quat::IDENTITY,
                        camera.position + Vec3::new(side * distance * 0.08, 0., -distance),
                    ),
                );
                d.emissive_override = Some([e; 3]);
                d.casts_shadow = false;
                d
            };
            let items = [item(-1., 0.), item(1., 1.)];
            let image = renderer.render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting,
                draw_items: &items,
                ..Default::default()
            })?;
            let pixel = |x: u32, y: u32| {
                let i = ((y * width + x) * 4) as usize;
                [image[i], image[i + 1], image[i + 2]]
            };
            // Interior of both equal-distance emissive quads, excluding
            // silhouette edges; contrast isolates actual atmospheric transfer.
            let left = pixel(44, 32);
            let right = pixel(52, 32);
            let contrast = (0..3)
                .map(|c| i32::from(right[c]) - i32::from(left[c]))
                .sum::<i32>() as f64
                / 3.;
            contrasts.push(contrast);
            eprintln!(
                "actual controlled native RGB8 at {distance}m: left={left:?} right={right:?} mean contrast={contrast}"
            );
            images.push(image);
        }
        if let Some(dir) = std::env::var_os("PLAYPILOT_FOG_BOUNDARY_EVIDENCE_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
            for (name, image) in ["inside", "outside", "return"].into_iter().zip(&images) {
                GpuSceneRenderer::save_rgba8_png(
                    dir.join(format!("{name}.png")),
                    width,
                    height,
                    image,
                )?;
            }
        }
        assert!(
            contrasts[0] > 5. && contrasts[1] > 5.,
            "positive emissive fixture {contrasts:?}"
        );
        assert!(
            (contrasts[0] - contrasts[2]).abs() <= 1.,
            "return contrast {contrasts:?}"
        );
        assert!(
            (contrasts[0] - contrasts[1]).abs() <= 2.,
            "ground fog discontinuity across 0.2m Foot boundary {contrasts:?}"
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn ground_atmosphere_live_mood_and_canonical_clearance_controls() -> EngineResult<()> {
        use crate::open_world::TravelMode;
        use pp_base::DVec3;
        let terrain = build_ashen_terrain()?;
        let mut state = AshenGameState::new(terrain, Vec::new(), false, 0)?;
        let original = state.current_atm;
        for (mode, x) in [
            (TravelMode::Foot, 700.),
            (TravelMode::SpectralSteed, 710.),
            (TravelMode::Foot, 119.9),
        ] {
            state.travel_mode = mode;
            let ground = state.sample_world_height_f64(x, 0.);
            let pos = DVec3::new(x, ground + 0.02, 0.);
            state.player_world_pos = pos;
            state.player_pos = pos.as_vec3();
            state.player_grounded = true;
            state.player_vy = 0.;
            if let Some(ch) = state.player_character {
                state
                    .physics
                    .set_character_position(ch, pos + DVec3::new(0., 0.9, 0.))?;
            }
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            let weight = state.aerial_blend_weight();
            let eye = state.camera_world_pos;
            let agl = eye.y - state.sample_world_height_f64(eye.x, eye.z);
            assert_eq!(weight, 0.);
            assert_eq!(state.current_atm.fog_density, original.fog_density);
            assert_eq!(state.current_atm.fog_start, original.fog_start);
            assert_eq!(state.current_atm.fog_end, original.fog_end);
            eprintln!(
                "actual live {mode:?} dt>0 x={x} eye={eye:?} AGL={agl}, weight={weight} origin={:?}, fog={}/{}/{}",
                state.render_origin,
                state.current_atm.fog_density,
                state.current_atm.fog_start,
                state.current_atm.fog_end
            );
            if x > 600.0 {
                let prev = state.player_world_pos;
                state.update_frame(
                    1.0 / 60.0,
                    &LiveFrameInput {
                        move_z: 1.0,
                        ..Default::default()
                    },
                    16.67,
                );
                let delta = state.player_world_pos - prev;
                assert!(delta.x.hypot(delta.z) > 0.01);
                assert_eq!(state.aerial_blend_weight(), 0.);
                assert_eq!(state.current_atm.fog_density, original.fog_density);
                assert_eq!(state.current_atm.fog_start, original.fog_start);
                assert_eq!(state.current_atm.fog_end, original.fog_end);
                eprintln!(
                    "actual live moving {mode:?}, horizontal displacement={}, low mood unchanged",
                    delta.x.hypot(delta.z)
                );
            }
        }
        for (x, z) in [(120., 0.), (700., -900.), (-1250., 4100.)] {
            let ground = state.sample_world_height_f64(x, z);
            let mut last = 0.;
            for (height, expected) in [
                (0., 0.),
                (20., 0.),
                (45., 106.0 / 1024.0),
                (70., 0.5),
                (95., 918.0 / 1024.0),
                (120., 1.),
                (140., 1.),
            ] {
                state.camera_world_pos = DVec3::new(x, ground + height, z);
                let w = state.aerial_blend_weight();
                assert!((w - expected).abs() < 1e-6 && w >= last);
                state.render_origin = DVec3::new(512., 0., -512.);
                assert_eq!(state.aerial_blend_weight(), w);
                last = w;
            }
        }
        state.setup_world_vista_shot();
        let eye = state.camera_world_pos;
        let agl = eye.y - state.sample_world_height_f64(eye.x, eye.z);
        assert!(agl >= 140.);
        assert_eq!(state.aerial_blend_weight(), 1.);
        eprintln!("actual named vista eye={eye:?}, AGL={agl}, physical endpoint weight1");
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn world_vista_river_uses_animated_opaque_water_without_geometry_changes() -> EngineResult<()> {
        let (width, height) = (1280, 720);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.setup_world_vista_shot();
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        renderer.set_static_batching(true);
        renderer.set_settings(pp_render::RenderSettings {
            cloud_coverage: 0.0,
            antialiasing: false,
            ..renderer.settings()
        });
        state.refresh_distant_forest(true);
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let new_mesh = super::world_builder::build_ashen_river_mesh();
        assert_eq!(
            (new_mesh.vertices.len(), new_mesh.indices.len() / 3),
            (258, 256)
        );
        // Reconstruct only the previous material attributes on the exact
        // existing ribbon. No production legacy mode or geometry path.
        let mut old_mesh = new_mesh.clone();
        for (i, v) in old_mesh.vertices.iter_mut().enumerate() {
            v.uv_rough_metal = [
                ((i / 2) as f64 / 128.0) as f32 * 24.0,
                (i % 2) as f32,
                0.09,
                0.62,
            ];
            v.emissive = [0.01, 0.025, 0.05];
        }
        assert_eq!(new_mesh.indices, old_mesh.indices);
        assert!(
            new_mesh
                .vertices
                .iter()
                .zip(&old_mesh.vertices)
                .all(|(a, b)| a.pos == b.pos && a.normal == b.normal)
        );
        assert!(
            new_mesh
                .vertices
                .iter()
                .all(|v| v.uv_rough_metal[..2] == [v.pos[0], v.pos[2]])
        );
        let mut old_items = built.draw_items.clone();
        let old_river = old_items
            .iter_mut()
            .find(|item| item.mesh == assets.river_water_mesh)
            .ok_or_else(|| pp_base::EngineError::Internal("river draw missing".into()))?;
        old_river.emissive_override = Some([0.015, 0.032, 0.065]);
        old_river.material_id = pp_render::MaterialAtlasId::WeatheredStone as u32;
        assert!(!old_river.casts_shadow);
        let without: Vec<_> = built
            .draw_items
            .iter()
            .copied()
            .filter(|item| item.mesh != assets.river_water_mesh)
            .collect();
        let lighting = pp_render::SceneLightingParams {
            time_sec: 1.25,
            bloom_intensity: 0.0,
            enable_god_rays: false,
            ..built.lighting
        };
        let later = pp_render::SceneLightingParams {
            time_sec: 3.75,
            ..lighting
        };
        let render =
            |r: &mut GpuSceneRenderer, camera, lighting, items: &[pp_render::SceneDrawItem]| {
                r.render_frame_to_rgba8(&SceneFrameInput {
                    camera,
                    lighting,
                    draw_items: items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    point_lights: &built.point_lights,
                    ..Default::default()
                })
            };
        let bank_x = -1250.0;
        let bank_z = crate::open_world::SeoulScaleWorldField::river_center_z(bank_x);
        let water_y = crate::open_world::RIVER_WATER_LEVEL_M;
        let bank_camera = pp_render::RenderCamera {
            position: (pp_base::DVec3::new(bank_x, water_y + 10.0, bank_z + 70.0)
                - state.render_origin)
                .as_vec3(),
            target: (pp_base::DVec3::new(bank_x + 80.0, water_y, bank_z) - state.render_origin)
                .as_vec3(),
            ..built.camera
        };
        let usage = renderer.resource_usage();
        for (label, camera) in [("vista", built.camera), ("bank", bank_camera)] {
            renderer.set_aerial_perspective(Some(pp_render::AerialPerspective::earth_like(
                state.render_origin.y + f64::from(camera.position.y),
            )?));
            let baseline = render(&mut renderer, camera, lighting, &without)?;
            let baseline_later = render(&mut renderer, camera, later, &without)?;
            let nonwater_time_delta = baseline
                .as_chunks::<4>()
                .0
                .iter()
                .zip(baseline_later.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count();
            renderer.replace_mesh(assets.river_water_mesh, &old_mesh)?;
            renderer.set_static_surface_mode(
                assets.river_water_mesh,
                pp_render::StaticSurfaceMode::Pbr,
            )?;
            let old_start = std::time::Instant::now();
            let original = render(&mut renderer, camera, lighting, &old_items)?;
            let old_ms = old_start.elapsed().as_secs_f64() * 1000.0;
            let before = renderer.static_frame_receipt();
            renderer.replace_mesh(assets.river_water_mesh, &new_mesh)?;
            renderer.set_static_surface_mode(
                assets.river_water_mesh,
                pp_render::StaticSurfaceMode::OpaqueWater,
            )?;
            let new_start = std::time::Instant::now();
            let new_image = render(&mut renderer, camera, lighting, &built.draw_items)?;
            let new_ms = new_start.elapsed().as_secs_f64() * 1000.0;
            let after = renderer.static_frame_receipt();
            let prep = renderer.static_preparation_receipt();
            assert_eq!(before, after);
            assert_eq!(renderer.resource_usage(), usage);
            assert_eq!(
                new_image,
                render(&mut renderer, camera, lighting, &built.draw_items)?
            );
            assert_eq!(renderer.static_preparation_receipt().written_bytes, 0);
            let next = render(&mut renderer, camera, later, &built.draw_items)?;
            let mut roi = 0;
            let mut shade_delta = 0;
            let mut time_delta = 0;
            for (((base, old), new), later) in baseline
                .as_chunks::<4>()
                .0
                .iter()
                .zip(original.as_chunks::<4>().0)
                .zip(new_image.as_chunks::<4>().0)
                .zip(next.as_chunks::<4>().0)
            {
                if base != old || base != new {
                    roi += 1;
                    shade_delta += usize::from(old != new);
                    time_delta += usize::from(new != later);
                }
            }
            assert!(roi > 0 && shade_delta > 0);
            eprintln!(
                "river {label}: old/new material delta={shade_delta}px, approximate no-river ROI={roi}px, later phase delta in ROI={time_delta}px, no-river time control delta={nonwater_time_delta}px, actual pass receipt={after:?}, queue writes={prep:?}, single old/new readback {old_ms:.2}/{new_ms:.2}ms"
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_WATER_EVIDENCE_DIR") {
                let dir = std::path::PathBuf::from(dir);
                for (variant, image) in [
                    ("no-river", &baseline),
                    ("legacy", &original),
                    ("water", &new_image),
                    ("later", &next),
                ] {
                    GpuSceneRenderer::save_rgba8_png(
                        dir.join(format!("river-{label}-{variant}.png")),
                        width,
                        height,
                        image,
                    )?;
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn grass_transition_native_four_way() -> EngineResult<()> {
        let (width, height) = (320, 180);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.open_world_vista_mode = true;
        state.hide_player_mesh = true;
        state.vista_grass_selection.reference = true;
        let h = state.sample_world_height_f64(-120., 0.);
        let target_h = state.sample_world_height_f64(-130., 0.);
        let eye = pp_base::DVec3::new(-120., h + 2.0, 0.);
        let target = pp_base::DVec3::new(-130., target_h - 1.0, 0.);
        state.camera_world_pos = eye;
        state.camera_world_target = target;
        state.camera_pos = (eye - state.render_origin).as_vec3();
        state.camera_target = (target - state.render_origin).as_vec3();
        state.refresh_clipmap([eye.x, eye.z], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        eprintln!(
            "actual transition native eye={eye:?} target={target:?} origin={:?}",
            state.render_origin
        );
        let mut images = Vec::new();
        for (blades, cover) in [(false, false), (true, false), (false, true), (true, true)] {
            state.vista_grass_blades = blades;
            state.vista_grass_cover = cover;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            let upload = super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
            let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
            let input = SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: None, // Isolate the vista layer as in the original four-way control.
                debug_lines: built.debug_lines.as_ref(),
            };
            let image = renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let receipt = renderer.foliage_frame_receipt();
            eprintln!(
                "actual transition native blades={blades} cover={cover} rows={} upload={upload} {receipt:?}",
                state.vista_grass.rows().len()
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_TRANSITION_IMAGES") {
                let path =
                    std::path::PathBuf::from(dir).join(format!("transition-{blades}-{cover}.png"));
                GpuSceneRenderer::save_rgba8_png(&path, width, height, &image)?;
            }
            images.push(image);
        }
        let changed = |i: usize, j: usize| {
            images[i]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(images[j].as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        eprintln!(
            "actual transition native pixels total={} blades={} cover={} both={} blades-with-cover={}",
            width * height,
            changed(0, 1),
            changed(0, 2),
            changed(0, 3),
            changed(2, 3)
        );
        assert!(changed(0, 1) > 0 && changed(0, 2) > 0 && changed(0, 3) > 0 && changed(2, 3) > 0);
        Ok(())
    }
    #[test]
    fn grass_patch_root_nested_population_actual_preflight() -> EngineResult<()> {
        use crate::open_world::SeoulScaleWorldField;
        use pp_base::{DVec3, Vec3};
        use pp_render::{MeshData, PbrVertex};
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.open_world_vista_mode = true;
        state.hide_player_mesh = true;
        state.vista_grass_selection.reference = true;
        state.medium_grass_selection.reference = true;
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        let mut chosen = None;
        for x in (-240..=-160).rev().step_by(4) {
            for z in -24..=24 {
                let (x, z) = (f64::from(x), f64::from(z));
                let s = SeoulScaleWorldField::sample_surface(x, z, 1., Some(&local));
                let (_, w, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, Some(&local));
                let density =
                    crate::open_world::test_grass_cover_density(x, z, s.height, s.normal, w, road);
                if s.normal.y > 0.97
                    && road < 0.05
                    && density > 0.18
                    && chosen.is_none_or(|(_, _, d)| density > d)
                {
                    chosen = Some((x, z, density));
                }
            }
        }
        let (x, z, density) = chosen.expect("actual eligible meadow");
        let root = DVec3::new(x, state.sample_world_height_f64(x, z), z);
        let eye = root + DVec3::new(0., 1.6, 2.);
        let target = root + DVec3::new(0., 0.1, -5.);
        state.camera_world_pos = eye;
        state.camera_world_target = target;
        state.camera_pos = (eye - state.render_origin).as_vec3();
        state.camera_target = (target - state.render_origin).as_vec3();
        state.refresh_clipmap([eye.x, eye.z], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
        let near = state.vista_grass.rows().to_vec();
        let selected = state.vista_grass_selection.selected.clone();
        let medium = state.medium_grass_selection.selected.clone();
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        let surface = SeoulScaleWorldField::sample_surface(x, z, 1., Some(&local));
        let (_, w, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, Some(&local));
        let cover =
            |xx, zz, h, n, r| crate::open_world::test_grass_cover_density(xx, zz, h, n, w, r);
        assert_eq!(
            [
                cover(x, z, -18., surface.normal, road),
                cover(x, z, 500., surface.normal, road),
                cover(x, z, surface.height, Vec3::X, road),
                cover(x, z, surface.height, surface.normal, 1.),
                cover(0., 0., surface.height, surface.normal, road)
            ],
            [0.; 5]
        );
        for (label, px, pz) in [
            ("path", 140., 1200.),
            ("wet", 8448., 1920.),
            ("core", 0., 0.),
        ] {
            let surf = SeoulScaleWorldField::sample_surface(px, pz, 1., Some(&local));
            let (_, weights, road) =
                SeoulScaleWorldField::sample_height_and_meta(px, pz, Some(&local));
            let d = crate::open_world::test_grass_cover_density(
                px,
                pz,
                surf.height,
                surf.normal,
                weights,
                road,
            );
            eprintln!(
                "patch actual hard mask preflight {label} ({px},{pz}) h={} road={road} density={d}",
                surf.height
            );
            assert_eq!(d, 0.);
            match label {
                "path" => assert!(road >= 0.25),
                "wet" => assert!(surf.height <= crate::open_world::RIVER_WATER_LEVEL_M + 2.5),
                _ => {}
            }
        }
        let geo = |s: &AshenGameState| {
            (0..9)
                .map(|level| {
                    let m = s.clipmap.mesh(level).unwrap();
                    (
                        m.indices.clone(),
                        m.vertices
                            .iter()
                            .map(|v| (v.pos.map(f32::to_bits), v.normal.map(f32::to_bits)))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let terrain_geo = geo(&state);
        let old = pp_render::build_grass_tuft_mesh();
        let mut short = MeshData::new();
        for (yaw, h, width, lean, curl) in [
            (0.37_f32, 0.26, 0.025, 0.08, 0.01),
            (1.49, 0.34, 0.031, 0.10, -0.02),
            (2.68, 0.41, 0.028, 0.09, 0.015),
            (3.83, 0.29, 0.024, 0.075, -0.01),
            (5.16, 0.36, 0.029, 0.1, 0.02),
        ] {
            let (sin, cos) = yaw.sin_cos();
            let rotate = |v: Vec3| Vec3::new(v.x * cos - v.z * sin, v.y, v.x * sin + v.z * cos);
            let v = |t: f32, side: f32| {
                let p = rotate(Vec3::new(
                    curl * t * t + side * width * (1. - t * t),
                    h * t,
                    lean * t * t,
                ));
                let c = [0.17 + 0.12 * t, 0.22 + 0.10 * t, 0.10 + 0.04 * t, 1.];
                PbrVertex::new(
                    p.to_array(),
                    rotate(Vec3::new(side * 0.25, -lean * t / h, 1.))
                        .normalize()
                        .to_array(),
                    c,
                    [side * 0.5 + 0.5, h * t, 0.68, 0.],
                    [0.; 3],
                    0.65 + 0.35 * t,
                )
            };
            short.push_quad(v(0., -1.), v(0., 1.), v(0.55, 1.), v(0.55, -1.));
            short.push_tri(v(0.55, -1.), v(0.55, 1.), v(1., 0.));
        }
        let usage0 = renderer.resource_usage();
        let short_id = renderer.upload_mesh(&short)?;
        let patch_batch = renderer.create_foliage_batch()?;
        let usage1 = renderer.resource_usage();
        eprintln!(
            "microclump same-root eye={eye:?} target={target:?} density={density} near={} medium={} row bytes={} added mesh resources {usage0:?}->{usage1:?}",
            selected.len(),
            medium.len(),
            (selected.len() + medium.len()) * 48
        );
        let changed = |a: &[u8], b: &[u8]| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        let mut previous_keys = Vec::new();
        for view in 0..2 {
            if view == 1 {
                let eye2 = eye + DVec3::new(0.6, 0.7, 0.4);
                state.camera_world_pos = eye2;
                state.camera_pos = (eye2 - state.render_origin).as_vec3();
            }
            // A camera move may legitimately re-anchor the ring; freeze only
            // the actual acknowledged geometry/rows for this camera.
            state.vista_grass_cover = false;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
            let camera_geo = geo(&state);
            let camera_anchors: Vec<_> = state.clipmap.rings().iter().map(|r| r.anchor).collect();
            let camera_near = state.vista_grass.rows().to_vec();
            let camera_medium = state.vista_grass.medium_rows().to_vec();
            let current_selected = state.vista_grass_selection.selected.clone();
            let current_medium = state.medium_grass_selection.selected.clone();
            if view == 0 {
                assert!(camera_geo == terrain_geo, "first original camera geometry");
                assert!(camera_near == near);
                assert!(super::same_grass_rows(&current_selected, &selected));
                assert!(super::same_grass_rows(&current_medium, &medium));
            }
            let keys =
                |rows: &[crate::open_world::VistaGrassRow]| -> std::collections::BTreeSet<_> {
                    rows.iter()
                        .map(|r| {
                            (
                                r.position.x.to_bits(),
                                r.position.z.to_bits(),
                                r.yaw.to_bits(),
                                r.scale.to_bits(),
                            )
                        })
                        .collect()
                };
            let old_keys = keys(&near);
            let current_keys = keys(&camera_near);
            eprintln!(
                "microclump camera {view} actual near roots {} common initial XZ/yaw/scale={} medium={} anchors={camera_anchors:?}",
                current_keys.len(),
                old_keys.intersection(&current_keys).count(),
                current_medium.len()
            );
            let selected = current_selected;
            let medium = current_medium;
            // Test-only fixed bounded population, exact signed cell/stratum
            // identity and nested checkerboard 8/16 subsets. No runtime cache.
            let center = [
                (state.camera_world_pos.x / 4.).floor() as i32,
                (state.camera_world_pos.z / 4.).floor() as i32,
            ];
            let mix = |mut x: u64| {
                x = x.wrapping_add(0x9e3779b97f4a7c15);
                x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
                x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
                x ^ (x >> 31)
            };
            let mut patch16 = Vec::new();
            let mut patch8 = Vec::new();
            let mut patch_keys = Vec::new();
            let mut rejected = [0usize; 4];
            let mut tested = 0;
            let local = |x: f32, z: f32| state.terrain.height_at(x, z);
            let revision = state.clipmap.surface_revision();
            for cz in center[1] - 3..=center[1] + 3 {
                for cx in center[0] - 3..=center[0] + 3 {
                    for iz in 0..4 {
                        for ix in 0..4 {
                            tested += 1;
                            let slot = iz * 4 + ix;
                            let seed = mix((cx as u64).wrapping_mul(0x9e3779b97f4a7c15)
                                ^ (cz as u64).wrapping_mul(0xd6e8feb86659fd93)
                                ^ (slot as u64).wrapping_mul(0xa0761d6478bd642f)
                                ^ 0x7061746368);
                            let rand = |i| ((mix(seed ^ i) >> 11) as f64) / (1u64 << 53) as f64;
                            let x = cx as f64 * 4. + ix as f64 + 0.2 + 0.6 * rand(1);
                            let z = cz as f64 * 4. + iz as f64 + 0.2 + 0.6 * rand(2);
                            let surf = SeoulScaleWorldField::sample_surface(x, z, 1., Some(&local));
                            let (_, weights, road) =
                                SeoulScaleWorldField::sample_height_and_meta(x, z, Some(&local));
                            let d = crate::open_world::test_grass_cover_density(
                                x,
                                z,
                                surf.height,
                                surf.normal,
                                weights,
                                road,
                            );
                            if d <= 0. || rand(3) >= d {
                                rejected[0] += 1;
                                continue;
                            }
                            match state
                                .vista_grass
                                .test_patch_old_clearance(x, z, 0.18, revision)
                            {
                                None => {
                                    rejected[1] += 1;
                                    continue;
                                }
                                Some(false) => {
                                    rejected[2] += 1;
                                    continue;
                                }
                                Some(true) => {}
                            }
                            let Some(y) = state.clipmap.surface_height_at(x, z) else {
                                rejected[3] += 1;
                                continue;
                            };
                            if !y.is_finite() || y <= crate::open_world::RIVER_WATER_LEVEL_M + 2.5 {
                                rejected[3] += 1;
                                continue;
                            }
                            assert!(d > 0. && road < 0.25 && x.hypot(z) > 92.);
                            let p = (DVec3::new(x, y, z) - state.render_origin).as_vec3();
                            let row = pp_render::FoliageInstanceGpu {
                                position: p,
                                scale: (0.75 + 0.35 * rand(4)) as f32,
                                height_mul: (0.65 + 0.25 * rand(5)) as f32,
                                yaw: (rand(6) * std::f64::consts::TAU) as f32,
                                phase: (rand(7) * std::f64::consts::TAU) as f32,
                                color: [
                                    0.19 + 0.04 * rand(8) as f32,
                                    0.25 + 0.05 * rand(9) as f32,
                                    0.08 + 0.03 * rand(10) as f32,
                                ],
                                tip_boost: 0.35,
                            };
                            patch_keys.push((cx, cz, slot));
                            patch16.push(row);
                            if (ix + iz) % 2 == 0 {
                                patch8.push(row);
                            }
                        }
                    }
                }
            }
            assert_eq!(tested, 49 * 16);
            assert_eq!(
                patch_keys
                    .iter()
                    .copied()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len(),
                patch16.len()
            );
            assert!(patch8.iter().all(|p| patch16.contains(p)));
            assert!(patch8.len() <= 392 && patch16.len() <= 784);
            assert_eq!(rejected.iter().sum::<usize>() + patch16.len(), tested);
            eprintln!(
                "patch diagnostic view{view} fixed cells49 candidates={tested} subset8={} subset16={} rejected density/unready/old-clearance/unsupported={rejected:?}, old near={} medium={}",
                patch8.len(),
                patch16.len(),
                selected.len(),
                medium.len()
            );
            if view == 0 {
                previous_keys = patch_keys.clone();
            } else {
                eprintln!(
                    "patch common stable keys across cameras={} / {}",
                    patch_keys
                        .iter()
                        .filter(|k| previous_keys.contains(k))
                        .count(),
                    previous_keys.len()
                );
            }
            let mut images: Vec<Vec<u8>> = Vec::new();
            for (label, profile, old_rows, patch) in [
                ("off", false, false, 0),
                ("material", true, false, 0),
                ("geometry", false, true, 0),
                ("both", true, true, 0),
                ("patch8-off", false, true, 8),
                ("patch8-on", true, true, 8),
                ("patch16-off", false, true, 16),
                ("patch16-on", true, true, 16),
                ("patch-only", true, false, 16),
                ("near-only", true, true, 0),
            ] {
                state.vista_grass_cover = profile;
                super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
                let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
                assert!(geo(&state) == camera_geo);
                assert!(
                    state
                        .clipmap
                        .rings()
                        .iter()
                        .map(|r| r.anchor)
                        .eq(camera_anchors.iter().copied())
                );
                assert!(state.vista_grass.rows() == camera_near);
                assert!(state.vista_grass.medium_rows() == camera_medium);
                assert!(super::same_grass_rows(
                    &state.vista_grass_selection.selected,
                    &selected
                ));
                assert!(super::same_grass_rows(
                    &state.medium_grass_selection.selected,
                    &medium
                ));
                let input = SceneFrameInput {
                    camera: built.camera,
                    lighting: built.lighting,
                    draw_items: &built.draw_items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    ribbon_vertices: &built.ribbon_vertices,
                    point_lights: &built.point_lights,
                    particles: &built.particles,
                    foliage_mesh: None,
                    debug_lines: built.debug_lines.as_ref(),
                };
                let mut batches = Vec::new();
                if old_rows {
                    batches.extend(super::foliage_batch(&state, &assets));
                    if label != "near-only" {
                        batches.extend(super::medium_foliage_batch(&state, &assets));
                    }
                }
                let patch_rows = if patch == 8 {
                    patch8.as_slice()
                } else if patch == 16 {
                    patch16.as_slice()
                } else {
                    &[]
                };
                let update = renderer.update_foliage_batch(patch_batch, patch_rows)?;
                if !patch_rows.is_empty() {
                    batches.push(pp_render::FoliageBatchDraw {
                        batch: patch_batch,
                        mesh: short_id,
                        casts_shadows: false,
                    });
                }
                assert_eq!(
                    renderer
                        .update_foliage_batch(patch_batch, patch_rows)?
                        .written_bytes,
                    0
                );
                let img = renderer.render_frame_to_rgba8_with_foliage_batches(&input, &batches)?;
                let receipts = renderer.foliage_frame_receipt();
                assert_eq!(
                    receipts.scene_instances,
                    patch_rows.len()
                        + if old_rows {
                            selected.len()
                                + if label == "near-only" {
                                    0
                                } else {
                                    medium.len()
                                }
                        } else {
                            0
                        }
                );
                assert_eq!(receipts.shadow_draws, 0);
                eprintln!("patch view{view} {label}: rows update={update:?} render={receipts:?}");
                if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_PATCH_RED_DIR") {
                    GpuSceneRenderer::save_rgba8_png(
                        std::path::PathBuf::from(dir).join(format!("{view}-{label}.png")),
                        width,
                        height,
                        &img,
                    )?;
                }
                if label == "patch16-on" {
                    super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, true)?;
                    let (keys, rows, cells, _, pending) = state.grass_patch.control();
                    assert_eq!(keys.len(), rows.len());
                    assert_eq!(patch_keys.len(), patch16.len());
                    assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
                    let mut reference: Vec<_> = patch_keys
                        .iter()
                        .copied()
                        .zip(patch16.iter().copied())
                        .collect();
                    reference.sort_by_key(|(key, _)| *key);
                    let reference_keys: Vec<_> = reference.iter().map(|(key, _)| *key).collect();
                    let reference_rows: Vec<_> =
                        reference.into_iter().map(|(_, row)| row).collect();
                    assert_eq!(keys, reference_keys);
                    assert!(super::same_grass_rows(rows, &reference_rows));
                    assert_eq!((cells, pending), (49, 0));
                    let actual = renderer.render_frame_to_rgba8_with_foliage_batches(
                        &input,
                        &super::live_foliage_batches(&state, &assets),
                    )?;
                    assert_eq!(
                        actual, img,
                        "production short patch exactly matches independent full-16 mesh/roots"
                    );
                    assert_eq!(renderer.foliage_frame_receipt(), receipts);
                    if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_PATCH_PRODUCTION_DIR") {
                        GpuSceneRenderer::save_rgba8_png(
                            std::path::PathBuf::from(&dir)
                                .join(format!("meadow-{view}-production.png")),
                            width,
                            height,
                            &actual,
                        )?;
                        GpuSceneRenderer::save_rgba8_png(
                            std::path::PathBuf::from(dir).join(format!("meadow-{view}-old.png")),
                            width,
                            height,
                            &images[3],
                        )?;
                    }
                    eprintln!(
                        "actual production meadow view{view}: {} full roots, {} changed pixels, exact independent 16-strata control",
                        rows.len(),
                        changed(&images[3], &actual)
                    );
                }
                images.push(img);
            }
            let counts = [
                changed(&images[2], &images[4]),
                changed(&images[3], &images[5]),
                changed(&images[2], &images[6]),
                changed(&images[3], &images[7]),
                changed(&images[1], &images[8]),
            ];
            eprintln!(
                "patch view{view} native changed 8off/8on/16off/16on/patch-only={counts:?}; extra tris8={} 16={}, logical row bytes8={} 16={}",
                patch8.len() * 15,
                patch16.len() * 15,
                patch8.len() * 48,
                patch16.len() * 48
            );
            // Fixed full-frame projection and fixed 16m x 16m ground
            // lattice, predeclared independently of output differences.
            // Undeformed geometric proxies only: no GPU depth/wind/occlusion.
            let camera = build_scene_frame(&state, &assets, width as f32 / height as f32).camera;
            let vp = camera
                .proj_matrix_for_depth(width as f32 / height as f32, renderer.depth_mode())
                * camera.view_matrix();
            let cross = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
                (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
            };
            let raster = |hits: &mut [u16], w: usize, h: usize, p: [[f32; 2]; 3]| {
                if p.iter().flatten().any(|v| !v.is_finite())
                    || cross(p[0], p[1], p[2]).abs() <= f32::EPSILON
                {
                    return;
                }
                let minx = p
                    .iter()
                    .map(|p| p[0])
                    .fold(f32::INFINITY, f32::min)
                    .floor()
                    .max(0.);
                let maxx = p
                    .iter()
                    .map(|p| p[0])
                    .fold(f32::NEG_INFINITY, f32::max)
                    .ceil()
                    .min((w - 1) as f32);
                let miny = p
                    .iter()
                    .map(|p| p[1])
                    .fold(f32::INFINITY, f32::min)
                    .floor()
                    .max(0.);
                let maxy = p
                    .iter()
                    .map(|p| p[1])
                    .fold(f32::NEG_INFINITY, f32::max)
                    .ceil()
                    .min((h - 1) as f32);
                if minx > maxx || miny > maxy {
                    return;
                }
                for y in miny as usize..=maxy as usize {
                    for x in minx as usize..=maxx as usize {
                        let q = [x as f32 + 0.5, y as f32 + 0.5];
                        let c = [
                            cross(p[0], p[1], q),
                            cross(p[1], p[2], q),
                            cross(p[2], p[0], q),
                        ];
                        if c.iter().all(|v| *v >= 0.) || c.iter().all(|v| *v <= 0.) {
                            let h = &mut hits[y * w + x];
                            *h = h.saturating_add(1);
                        }
                    }
                }
            };
            let grid = 320usize;
            let spacing = 0.05;
            let x0 = state.camera_world_pos.x - 8.;
            let z0 = state.camera_world_pos.z - 8.;
            let masks = |mesh: &MeshData, rows: &[pp_render::FoliageInstanceGpu]| {
                let mut screen = vec![0u16; (width * height) as usize];
                let mut ground = vec![0u16; grid * grid];
                let plane = |p: pp_base::Vec4, i: usize| match i {
                    0 => p.w + p.x,
                    1 => p.w - p.x,
                    2 => p.w + p.y,
                    3 => p.w - p.y,
                    4 => p.z,
                    _ => p.w - p.z,
                };
                for row in rows {
                    let (sn, cs) = row.yaw.sin_cos();
                    for ids in mesh.indices.as_chunks::<3>().0 {
                        let positions = ids.map(|i| {
                            let p = Vec3::from_array(mesh.vertices[i as usize].pos);
                            let p = Vec3::new(p.x, p.y * row.height_mul.max(0.1), p.z)
                                * row.scale.max(0.05);
                            row.position + Vec3::new(p.x * cs - p.z * sn, p.y, p.x * sn + p.z * cs)
                        });
                        let world = positions.map(|p| p.as_dvec3() + state.render_origin);
                        raster(
                            &mut ground,
                            grid,
                            grid,
                            world.map(|p| {
                                [((p.x - x0) / spacing) as f32, ((p.z - z0) / spacing) as f32]
                            }),
                        );
                        let mut poly = positions.map(|p| vp * p.extend(1.)).to_vec();
                        for k in 0..6 {
                            if poly.is_empty() {
                                break;
                            }
                            let mut clipped = Vec::with_capacity(9);
                            let mut prev = *poly.last().unwrap();
                            let mut dprev = plane(prev, k);
                            for &cur in &poly {
                                let dcur = plane(cur, k);
                                if (dprev >= 0.) != (dcur >= 0.) {
                                    clipped.push(prev.lerp(cur, dprev / (dprev - dcur)));
                                }
                                if dcur >= 0. {
                                    clipped.push(cur);
                                }
                                prev = cur;
                                dprev = dcur;
                            }
                            poly = clipped;
                        }
                        if poly.len() < 3 || poly.iter().any(|p| !p.is_finite() || p.w <= 0.) {
                            continue;
                        }
                        let project = |p: pp_base::Vec4| {
                            [
                                (p.x / p.w * 0.5 + 0.5) * width as f32,
                                (0.5 - p.y / p.w * 0.5) * height as f32,
                            ]
                        };
                        for i in 1..poly.len() - 1 {
                            raster(
                                &mut screen,
                                width as usize,
                                height as usize,
                                [project(poly[0]), project(poly[i]), project(poly[i + 1])],
                            );
                        }
                    }
                }
                (screen, ground)
            };
            let (a, ag) = masks(&old, &selected);
            let count = |a: &[u16], b: &[u16]| {
                let old = a.iter().filter(|n| **n > 0).count();
                let patch = b.iter().filter(|n| **n > 0).count();
                let union = a.iter().zip(b).filter(|(a, b)| **a > 0 || **b > 0).count();
                (old, patch, union, union - old, old + patch - union)
            };
            for (label, rows) in [(8, &patch8), (16, &patch16)] {
                let (b, bg) = masks(&short, rows);
                let mut support_a = ag.clone();
                let mut support_b = bg.clone();
                let mut grounds = 0;
                for i in 0..grid * grid {
                    let xx = x0 + (i % grid) as f64 * spacing + 0.5 * spacing;
                    let zz = z0 + (i / grid) as f64 * spacing + 0.5 * spacing;
                    if state.clipmap.surface_height_at(xx, zz).is_some() {
                        grounds += 1;
                    } else {
                        support_a[i] = 0;
                        support_b[i] = 0;
                    }
                }
                eprintln!(
                    "patch view{view} subset{label} fixed full-frame undeformed old/patch/union/exclusive/overlap={:?}/230400; fixed committed-ground XZ={:?}/{grounds} of102400, no wind/depth/occlusion or carpet claim",
                    count(&a, &b),
                    count(&support_a, &support_b)
                );
            }
        }
        state.grass_patch.release(&mut renderer)?;
        renderer.release_foliage_batch(patch_batch)?;
        renderer.release_mesh(short_id)?;
        assert_eq!(renderer.resource_usage(), usage0);
        Ok(())
    }
    #[test]
    fn grass_patch_root_actual_lifecycle_preflight() -> EngineResult<()> {
        use crate::open_world::SeoulScaleWorldField;
        use pp_base::{DVec3, Vec3};
        use pp_render::{FoliageBatchDraw, FoliageInstanceGpu, MeshData, PbrVertex};
        use std::collections::{BTreeMap, BTreeSet};
        type Cell = (i32, i32);
        type Key = (i32, i32, i32);
        #[derive(Clone, Copy, Debug, PartialEq)]
        struct Canonical {
            key: Key,
            x: f64,
            z: f64,
            scale: f32,
            height: f32,
            yaw: f32,
            phase: f32,
            color: [f32; 3],
        }
        #[derive(Default)]
        struct PatchReference {
            cells: BTreeMap<Cell, Vec<Canonical>>,
            rows: Vec<FoliageInstanceGpu>,
            keys: Vec<Key>,
            visible: bool,
            last_origin: Option<DVec3>,
            last_revision: Option<u64>,
        }
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let mut short = MeshData::new();
        for (yaw, h, width, lean, curl) in [
            (0.37_f32, 0.26, 0.025, 0.08, 0.01),
            (1.49, 0.34, 0.031, 0.10, -0.02),
            (2.68, 0.41, 0.028, 0.09, 0.015),
            (3.83, 0.29, 0.024, 0.075, -0.01),
            (5.16, 0.36, 0.029, 0.1, 0.02),
        ] {
            let (sin, cos) = yaw.sin_cos();
            let rotate = |v: Vec3| Vec3::new(v.x * cos - v.z * sin, v.y, v.x * sin + v.z * cos);
            let v = |t: f32, side: f32| {
                let p = rotate(Vec3::new(
                    curl * t * t + side * width * (1. - t * t),
                    h * t,
                    lean * t * t,
                ));
                let c = [0.17 + 0.12 * t, 0.22 + 0.10 * t, 0.10 + 0.04 * t, 1.];
                PbrVertex::new(
                    p.to_array(),
                    rotate(Vec3::new(side * 0.25, -lean * t / h, 1.))
                        .normalize()
                        .to_array(),
                    c,
                    [side * 0.5 + 0.5, h * t, 0.68, 0.],
                    [0.; 3],
                    0.65 + 0.35 * t,
                )
            };
            short.push_quad(v(0., -1.), v(0., 1.), v(0.55, 1.), v(0.55, -1.));
            short.push_tri(v(0.55, -1.), v(0.55, 1.), v(1., 0.));
        }
        let resource0 = renderer.resource_usage();
        let short_id = renderer.upload_mesh(&short)?;
        let batch = renderer.create_foliage_batch()?;
        let mut patch = PatchReference::default();
        let cell_of = |p: DVec3, spacing: f64| {
            (
                (p.x / spacing).floor() as i32,
                (p.z / spacing).floor() as i32,
            )
        };
        let mix = |mut x: u64| {
            x = x.wrapping_add(0x9e3779b97f4a7c15);
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
            x ^ (x >> 31)
        };
        let place = |s: &mut AshenGameState, x: f64, z: f64| -> EngineResult<()> {
            let p = DVec3::new(x, s.sample_world_height_f64(x, z) + 0.02, z);
            s.render_origin = crate::open_world::snap_render_origin(p).unwrap();
            s.player_world_pos = p;
            s.player_pos = (p - s.render_origin).as_vec3();
            s.player_grounded = true;
            s.player_vy = 0.;
            if let Some(ch) = s.player_character {
                s.physics.set_character_position(ch, p + DVec3::Y * 0.9)?;
            }
            Ok(())
        };
        place(&mut state, -155.7, -24.4)?;
        let mut max_proposals = 0usize;
        let mut saw_unavailable = false;
        let mut saw_empty_ready = false;
        let mut saw_rows = false;
        let mut max_rows = 0usize;
        let mut publish = |s: &mut AshenGameState,
                           r: &mut GpuSceneRenderer,
                           p: &mut PatchReference,
                           label: &str,
                           snapshot: bool|
         -> EngineResult<(usize, usize)> {
            // Existing real normal-budget production acknowledgement and refresh.
            super::upload_clipmap_batch(s, r, &assets)?;
            super::configure_vista_rendering(r, s)?;
            let old_written = super::refresh_world_grass(s, r, &assets, false)?;
            let n = s.vista_grass.receipt();
            let m = s.vista_grass.medium_receipt();
            assert!(n.cells <= 81 && n.filled_cells <= 8 && n.field_evaluations <= 8 * 128 * 5);
            assert!(m.cells <= 625 && m.filled_cells <= 8 && m.field_evaluations <= 8 * 128 * 5);
            let old_near = s.vista_grass.rows().to_vec();
            let old_medium = s.vista_grass.medium_rows().to_vec();
            let old_selected = s.vista_grass_selection.selected.clone();
            let old_selected_medium = s.medium_grass_selection.selected.clone();
            let center = cell_of(s.camera_world_pos, 4.);
            let target = (center.0 - 3..=center.0 + 3)
                .flat_map(|cx| (center.1 - 3..=center.1 + 3).map(move |cz| (cx, cz)))
                .collect::<BTreeSet<_>>();
            assert_eq!(target.len(), 49);
            p.cells.retain(|key, _| target.contains(key));
            let mut missing = target
                .iter()
                .filter(|key| !p.cells.contains_key(key))
                .copied()
                .collect::<Vec<_>>();
            missing.sort_by_key(|&(x, z)| ((x - center.0).abs() + (z - center.1).abs(), x, z));
            let local = |x: f32, z: f32| s.terrain.height_at(x, z);
            let mut evaluations = 0usize;
            for (cx, cz) in missing.into_iter().take(8) {
                let mut roots = Vec::new();
                for iz in 0..4 {
                    for ix in 0..4 {
                        evaluations += 1;
                        let slot = iz * 4 + ix;
                        let seed = mix((cx as u64).wrapping_mul(0x9e3779b97f4a7c15)
                            ^ (cz as u64).wrapping_mul(0xd6e8feb86659fd93)
                            ^ (slot as u64).wrapping_mul(0xa0761d6478bd642f)
                            ^ 0x7061746368);
                        let rand = |i| ((mix(seed ^ i) >> 11) as f64) / (1u64 << 53) as f64;
                        let x = cx as f64 * 4. + ix as f64 + 0.2 + 0.6 * rand(1);
                        let z = cz as f64 * 4. + iz as f64 + 0.2 + 0.6 * rand(2);
                        let surf = SeoulScaleWorldField::sample_surface(x, z, 1., Some(&local));
                        let (_, weights, road) =
                            SeoulScaleWorldField::sample_height_and_meta(x, z, Some(&local));
                        let d = crate::open_world::test_grass_cover_density(
                            x,
                            z,
                            surf.height,
                            surf.normal,
                            weights,
                            road,
                        );
                        if d <= 0. || rand(3) >= d {
                            continue;
                        }
                        assert!(road < 0.25 && x.hypot(z) > 92.);
                        roots.push(Canonical {
                            key: (cx, cz, slot),
                            x,
                            z,
                            scale: (0.75 + 0.35 * rand(4)) as f32,
                            height: (0.65 + 0.25 * rand(5)) as f32,
                            yaw: (rand(6) * std::f64::consts::TAU) as f32,
                            phase: (rand(7) * std::f64::consts::TAU) as f32,
                            color: [
                                0.19 + 0.04 * rand(8) as f32,
                                0.25 + 0.05 * rand(9) as f32,
                                0.08 + 0.03 * rand(10) as f32,
                            ],
                        });
                    }
                }
                p.cells.insert((cx, cz), roots);
            }
            assert!(p.cells.len() <= 49 && evaluations <= 128);
            max_proposals = max_proposals.max(evaluations);
            let rev = s.clipmap.surface_revision();
            let mut pending = target.len() - p.cells.len();
            let mut empty_ready = 0usize;
            let mut ready = 0usize;
            let mut unavailable_roots = 0usize;
            let mut keys = Vec::new();
            let mut rows = Vec::new();
            let mut nested8 = 0usize;
            if s.vista_grass_blades {
                for (&(cx, cz), roots) in &p.cells {
                    let mx = cx as f64 * 4. + 2.;
                    let mz = cz as f64 * 4. + 2.;
                    // Readiness is independent of whether density accepts any candidate.
                    if s.vista_grass
                        .test_patch_old_clearance(mx, mz, 0., rev)
                        .is_none()
                        || s.clipmap.surface_height_at(mx, mz).is_none()
                    {
                        pending += 1;
                        continue;
                    }
                    let mut cell_rows = 0;
                    let mut unknown = false;
                    for root in roots {
                        match s
                            .vista_grass
                            .test_patch_old_clearance(root.x, root.z, 0.18, rev)
                        {
                            None => {
                                unavailable_roots += 1;
                                unknown = true;
                                continue;
                            }
                            Some(false) => continue,
                            Some(true) => {}
                        }
                        let Some(y) = s.clipmap.surface_height_at(root.x, root.z) else {
                            unavailable_roots += 1;
                            unknown = true;
                            continue;
                        };
                        if !y.is_finite() || y <= crate::open_world::RIVER_WATER_LEVEL_M + 2.5 {
                            continue;
                        }
                        let p = (DVec3::new(root.x, y, root.z) - s.render_origin).as_vec3();
                        assert!(p.is_finite());
                        keys.push(root.key);
                        rows.push(FoliageInstanceGpu {
                            position: p,
                            scale: root.scale,
                            height_mul: root.height,
                            yaw: root.yaw,
                            phase: root.phase,
                            color: root.color,
                            tip_boost: 0.35,
                        });
                        cell_rows += 1;
                        if (root.key.2 / 4 + root.key.2 % 4) % 2 == 0 {
                            nested8 += 1;
                        }
                    }
                    if unknown {
                        pending += 1;
                    } else if cell_rows == 0 {
                        empty_ready += 1;
                    } else {
                        ready += 1;
                    }
                }
                assert_eq!(pending + empty_ready + ready, 49);
            }
            assert!(rows.len() <= 784 && nested8 <= 392);
            assert_eq!(
                keys.iter().copied().collect::<BTreeSet<_>>().len(),
                keys.len()
            );
            saw_unavailable |= pending > 0;
            saw_empty_ready |= empty_ready > 0;
            saw_rows |= !rows.is_empty();
            max_rows = max_rows.max(rows.len());
            let upload = r.update_foliage_batch(batch, &rows)?;
            let actual_bytes = super::grass_patch::GrassPatch::refresh(s, r, false);
            let (actual_keys, actual_rows, actual_cells, actual_proposals, actual_pending) =
                s.grass_patch.control();
            assert!(actual_cells <= 49 && actual_proposals <= 128);
            if s.vista_grass_blades {
                assert_eq!(actual_keys, keys.as_slice());
                assert!(super::same_grass_rows(actual_rows, &rows));
                assert_eq!(actual_pending, pending);
                assert_eq!(actual_proposals, evaluations);
            } else {
                assert!(s.grass_patch.draw(s).is_none());
            }
            if label == "yaw-repeat" || label == "unknown-parent-settled" || label == "off-repeat" {
                assert_eq!(actual_bytes, 0);
            }
            p.rows = rows;
            p.keys = keys;
            p.visible = !p.rows.is_empty();
            p.last_origin = Some(s.render_origin);
            p.last_revision = Some(rev);
            assert!(s.vista_grass.rows() == old_near && s.vista_grass.medium_rows() == old_medium);
            assert!(super::same_grass_rows(
                &s.vista_grass_selection.selected,
                &old_selected
            ));
            assert!(super::same_grass_rows(
                &s.medium_grass_selection.selected,
                &old_selected_medium
            ));
            assert_eq!(s.vista_grass.receipt(), n);
            assert_eq!(s.vista_grass.medium_receipt(), m);
            if snapshot {
                let built = build_scene_frame(s, &assets, width as f32 / height as f32);
                let input = SceneFrameInput {
                    camera: built.camera,
                    lighting: built.lighting,
                    draw_items: &built.draw_items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    ribbon_vertices: &built.ribbon_vertices,
                    point_lights: &built.point_lights,
                    particles: &built.particles,
                    foliage_mesh: super::foliage_mesh(s, &assets),
                    debug_lines: built.debug_lines.as_ref(),
                };
                let batches = super::world_foliage_batches(s, &assets);
                let old =
                    r.render_frame_to_rgba8_with_foliage_batches(&input, batches.as_slice())?;
                let old_receipt = r.foliage_frame_receipt();
                let mut more = batches.to_vec();
                if p.visible {
                    more.push(FoliageBatchDraw {
                        batch,
                        mesh: short_id,
                        casts_shadows: false,
                    });
                }
                let new = r.render_frame_to_rgba8_with_foliage_batches(&input, &more)?;
                let new_receipt = r.foliage_frame_receipt();
                let actual = r.render_frame_to_rgba8_with_foliage_batches(
                    &input,
                    &super::live_foliage_batches(s, &assets),
                )?;
                assert_eq!(
                    actual, new,
                    "conservative production cull preserves independent full-reference pixels"
                );
                assert_eq!(
                    r.foliage_frame_receipt().shadow_instances,
                    new_receipt.shadow_instances
                );
                eprintln!(
                    "actual production patch {label} rows={} selected={} bytes={actual_bytes}",
                    p.rows.len(),
                    r.foliage_frame_receipt().scene_instances - old_receipt.scene_instances
                );
                assert_eq!(
                    new_receipt.scene_instances,
                    old_receipt.scene_instances + p.rows.len()
                );
                assert_eq!(new_receipt.shadow_instances, old_receipt.shadow_instances);
                let px = old
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(new.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count();
                eprintln!(
                    "patch reference {label} eye={:?} origin={:?} rev={rev} center={center:?} cells={} pending={pending} ready={ready} empty={empty_ready} unavailable_roots={unavailable_roots} rows={} nested8={nested8} eval={evaluations} old near={n:?} medium={m:?} old_write={old_written} patch_write={upload:?} pixels={px}",
                    s.camera_world_pos,
                    s.render_origin,
                    p.cells.len(),
                    p.rows.len()
                );
                assert_eq!(
                    r.render_frame_to_rgba8_with_foliage_batches(&input, batches.as_slice())?,
                    old
                );
            }
            Ok((evaluations, upload.written_bytes))
        };
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(&mut state, &mut renderer, &mut patch, "cold", true)?;
        for i in 0..90 {
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            let (e, _) = publish(&mut state, &mut renderer, &mut patch, "normal-fill", false)?;
            if i > 10
                && e == 0
                && state.vista_grass.receipt().filled_cells == 0
                && state.vista_grass.medium_receipt().filled_cells == 0
            {
                break;
            }
        }
        assert_eq!(patch.cells.len(), 49);
        assert!(!patch.rows.is_empty());
        let steady = publish(&mut state, &mut renderer, &mut patch, "steady", true)?;
        assert_eq!(steady, (0, 0));
        // Actual missing-parent control at a frozen committed eye. Predeclare
        // two dry poses whose aligned 4m window spans three parents per axis.
        let previous_eye = state.camera_world_pos;
        let previous_target = state.camera_world_target;
        let mut chosen = None;
        for [x, z] in [[-152., -24.], [-168., -24.]] {
            let ground = state.sample_world_height_f64(x, z);
            if !ground.is_finite() || ground <= crate::open_world::RIVER_WATER_LEVEL_M + 2.5 {
                continue;
            }
            state.camera_world_pos = DVec3::new(x, ground + 1.6, z);
            state.camera_world_target = state.camera_world_pos + DVec3::NEG_Z * 7.;
            state.camera_pos = state.to_render_space(state.camera_world_pos);
            state.camera_target = state.to_render_space(state.camera_world_target);
            state.refresh_clipmap([x, z], true)?;
            for _ in 0..90 {
                if publish(
                    &mut state,
                    &mut renderer,
                    &mut patch,
                    "unknown-parent-preflight",
                    false,
                )? == (0, 0)
                    && state.vista_grass.receipt().filled_cells == 0
                    && state.vista_grass.medium_receipt().filled_cells == 0
                {
                    break;
                }
            }
            let fine = cell_of(state.camera_world_pos, 4.);
            let center = cell_of(state.camera_world_pos, 16.);
            let parents = (fine.0 - 3..=fine.0 + 3)
                .flat_map(|cx| {
                    (fine.1 - 3..=fine.1 + 3).map(move |cz| (cx.div_euclid(4), cz.div_euclid(4)))
                })
                .collect::<BTreeSet<_>>();
            let last = [center.0 + 1, center.1 + 1];
            if parents.len() != 9 {
                eprintln!(
                    "unknown-parent preflight {x},{z}: only {} parents",
                    parents.len()
                );
                continue;
            }
            let found = patch
                .cells
                .values()
                .flatten()
                .find(|root| {
                    patch.keys.contains(&root.key)
                        && ((root.x - 0.18) / 16.).floor() as i32 <= last[0]
                        && ((root.x + 0.18) / 16.).floor() as i32 >= last[0]
                        && ((root.z - 0.18) / 16.).floor() as i32 <= last[1]
                        && ((root.z + 0.18) / 16.).floor() as i32 >= last[1]
                })
                .copied();
            eprintln!(
                "unknown-parent preflight {x},{z} parents={parents:?} last={last:?}, accepted key={:?}",
                found.map(|r| r.key)
            );
            if let Some(root) = found {
                chosen = Some((root, last));
                break;
            }
        }
        if let Some((root, last)) = chosen {
            let rev = state.clipmap.surface_revision();
            let eye = state.camera_world_pos;
            let origin = state.render_origin;
            let old_rows = state.vista_grass.rows().to_vec();
            let old_medium = state.vista_grass.medium_rows().to_vec();
            let old_keys = patch.keys.clone();
            let old_patch_rows = patch.rows.clone();
            let original = patch.rows[patch.keys.iter().position(|k| *k == root.key).unwrap()];
            assert!(state.vista_grass.test_patch_parent_ready(last, rev));
            assert_eq!(
                state
                    .vista_grass
                    .test_patch_old_clearance(root.x, root.z, 0.18, rev),
                Some(true)
            );
            eprintln!(
                "actual previously accepted patch key {:?} XZ={:?} parent={last:?} nested8={} row={original:?}",
                root.key,
                [root.x, root.z],
                (root.key.2 / 4 + root.key.2 % 4) % 2 == 0
            );
            state.vista_grass.invalidate();
            let first = publish(
                &mut state,
                &mut renderer,
                &mut patch,
                "unknown-parent-first8",
                true,
            )?;
            assert_eq!(state.camera_world_pos, eye);
            assert_eq!(state.render_origin, origin);
            assert_eq!(state.clipmap.surface_revision(), rev);
            assert_eq!(state.vista_grass.receipt().filled_cells, 8);
            assert_eq!(first.0, 0);
            assert!(!state.vista_grass.test_patch_parent_ready(last, rev));
            assert_eq!(
                state
                    .vista_grass
                    .test_patch_old_clearance(root.x, root.z, 0.18, rev),
                None
            );
            assert!(!patch.keys.contains(&root.key));
            eprintln!(
                "actual old parent unavailable after first8, same eligible key absent, patch upload={first:?}; no optional field regeneration"
            );
            let mut restored = false;
            for _ in 0..90 {
                let receipt = publish(
                    &mut state,
                    &mut renderer,
                    &mut patch,
                    "unknown-parent-normal-retry",
                    false,
                )?;
                assert_eq!(state.camera_world_pos, eye);
                assert_eq!(state.render_origin, origin);
                assert_eq!(state.clipmap.surface_revision(), rev);
                assert_eq!(receipt.0, 0);
                if let Some(i) = patch.keys.iter().position(|k| *k == root.key) {
                    assert!(state.vista_grass.test_patch_parent_ready(last, rev));
                    assert_eq!(
                        state
                            .vista_grass
                            .test_patch_old_clearance(root.x, root.z, 0.18, rev),
                        Some(true)
                    );
                    assert!(super::same_grass_rows(&patch.rows[i..i + 1], &[original]));
                    assert_eq!(patch.keys.iter().filter(|k| **k == root.key).count(), 1);
                    if !restored {
                        eprintln!(
                            "actual same formerly unavailable key restored exact row and once, upload={receipt:?}"
                        );
                        restored = true;
                    }
                }
                if restored
                    && receipt == (0, 0)
                    && state.vista_grass.receipt().filled_cells == 0
                    && state.vista_grass.medium_receipt().filled_cells == 0
                {
                    break;
                }
            }
            assert!(restored);
            assert_eq!(state.vista_grass.rows(), old_rows);
            assert_eq!(state.vista_grass.medium_rows(), old_medium);
            assert_eq!(patch.keys, old_keys);
            assert!(super::same_grass_rows(&patch.rows, &old_patch_rows));
            assert_eq!(
                publish(
                    &mut state,
                    &mut renderer,
                    &mut patch,
                    "unknown-parent-settled",
                    true
                )?,
                (0, 0)
            );
        } else {
            eprintln!(
                "actual unknown-parent control unavailable: no eligible previously accepted key in preregistered parents"
            );
        }
        // Restore original boundary-motion fixture after the isolated fixed-eye test.
        state.camera_world_pos = previous_eye;
        state.camera_world_target = previous_target;
        state.camera_pos = state.to_render_space(previous_eye);
        state.camera_target = state.to_render_space(previous_target);
        state.refresh_clipmap([previous_eye.x, previous_eye.z], true)?;
        for _ in 0..90 {
            if publish(
                &mut state,
                &mut renderer,
                &mut patch,
                "restore-motion-pose",
                false,
            )? == (0, 0)
                && state.vista_grass.receipt().filled_cells == 0
                && state.vista_grass.medium_receipt().filled_cells == 0
            {
                break;
            }
        }
        let start4 = cell_of(state.camera_world_pos, 4.);
        let start16 = cell_of(state.camera_world_pos, 16.);
        let mut crossed4 = false;
        let mut crossed16 = false;
        for _ in 0..180 {
            let fwd = Vec3::new(state.camera_rig.yaw.sin(), 0., state.camera_rig.yaw.cos());
            let right = Vec3::new(-fwd.z, 0., fwd.x);
            let wish = Vec3::NEG_X;
            state.update_frame(
                1. / 60.,
                &LiveFrameInput {
                    move_x: wish.dot(right),
                    move_z: wish.dot(fwd),
                    ..Default::default()
                },
                16.67,
            );
            let c4 = cell_of(state.camera_world_pos, 4.) != start4;
            let c16 = cell_of(state.camera_world_pos, 16.) != start16;
            let snapshot = (c4 && !crossed4) || (c16 && !crossed16);
            publish(
                &mut state,
                &mut renderer,
                &mut patch,
                "actual-boundary",
                snapshot,
            )?;
            crossed4 |= c4;
            crossed16 |= c16;
            if crossed4 && crossed16 {
                break;
            }
        }
        assert!(crossed4 && crossed16);
        for _ in 0..90 {
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            if publish(&mut state, &mut renderer, &mut patch, "edge-fill", false)? == (0, 0)
                && state.vista_grass.receipt().filled_cells == 0
                && state.vista_grass.medium_receipt().filled_cells == 0
            {
                break;
            }
        }
        state.update_frame(
            1. / 60.,
            &LiveFrameInput {
                mouse_dx: 110.,
                ..Default::default()
            },
            16.67,
        );
        publish(
            &mut state,
            &mut renderer,
            &mut patch,
            "stationary-yaw",
            true,
        )?;
        for _ in 0..16 {
            publish(&mut state, &mut renderer, &mut patch, "yaw-fill", false)?;
        }
        assert_eq!(
            publish(&mut state, &mut renderer, &mut patch, "yaw-repeat", false)?,
            (0, 0)
        );
        let saved_keys = patch.keys.clone();
        let saved_rows = patch.rows.clone();
        let saved_origin = state.render_origin;
        state.render_origin = saved_origin + DVec3::new(512., 0., -512.);
        state.camera_pos = state.to_render_space(state.camera_world_pos);
        state.camera_target = state.to_render_space(state.camera_world_target);
        publish(&mut state, &mut renderer, &mut patch, "forced-origin", true)?;
        assert_eq!(patch.keys, saved_keys);
        for (old, new) in saved_rows.iter().zip(&patch.rows) {
            assert!(
                ((old.position.as_dvec3() + saved_origin)
                    - (new.position.as_dvec3() + state.render_origin))
                    .length()
                    < 0.001
            );
        }
        state.render_origin = saved_origin;
        state.camera_pos = state.to_render_space(state.camera_world_pos);
        state.camera_target = state.to_render_space(state.camera_world_target);
        publish(&mut state, &mut renderer, &mut patch, "origin-return", true)?;
        assert_eq!(patch.keys, saved_keys);
        assert!(super::same_grass_rows(&patch.rows, &saved_rows));
        // Actual renderer invalid mesh transaction, then actual missing pending
        // ring acknowledgement failure. No optional refresh/draw while dirty.
        let mut invalid = short.clone();
        invalid.indices[0] = u32::MAX;
        let usage = renderer.resource_usage();
        assert!(
            renderer
                .replace_mesh_batch(&[(assets.clipmap_ring_meshes[0], &invalid)])
                .is_err()
        );
        assert_eq!(renderer.resource_usage(), usage);
        let old_near = state.vista_grass.rows().to_vec();
        state.dirty_clipmap_rings.push(usize::MAX);
        assert!(super::upload_clipmap_batch(&mut state, &mut renderer, &assets).is_err());
        assert!(state.grass_patch.draw(&state).is_none());
        patch.visible = false;
        patch.last_origin = None;
        patch.last_revision = None;
        assert!(!state.dirty_clipmap_rings.is_empty() && !patch.visible);
        assert_eq!(patch.keys, saved_keys);
        assert!(state.vista_grass.rows() == old_near);
        eprintln!(
            "patch reference failed terrain acknowledgement retains canonical cache, suppress descriptor, no refresh/upload/frame"
        );
        state.dirty_clipmap_rings.retain(|i| *i != usize::MAX);
        state.dirty_clipmap_rings.push(0);
        publish(&mut state, &mut renderer, &mut patch, "ack-retry", true)?;
        assert_eq!(patch.keys, saved_keys);
        assert!(super::same_grass_rows(&patch.rows, &saved_rows));
        let saved_player = state.player_world_pos;
        assert!(state.teleport_to_grace("grace_crownspire"));
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(&mut state, &mut renderer, &mut patch, "far-teleport", true)?;
        let far_cell = cell_of(state.camera_world_pos, 4.);
        assert!(
            patch
                .keys
                .iter()
                .all(|(x, z, _)| (*x - far_cell.0).abs() <= 3 && (*z - far_cell.1).abs() <= 3)
        );
        place(&mut state, saved_player.x, saved_player.z)?;
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(
            &mut state,
            &mut renderer,
            &mut patch,
            "fixture-return",
            true,
        )?;
        for _ in 0..90 {
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            if publish(&mut state, &mut renderer, &mut patch, "return-fill", false)? == (0, 0)
                && state.vista_grass.receipt().filled_cells == 0
                && state.vista_grass.medium_receipt().filled_cells == 0
            {
                break;
            }
        }
        publish(&mut state, &mut renderer, &mut patch, "return-steady", true)?;
        let common = patch.keys.iter().filter(|k| saved_keys.contains(k)).count();
        eprintln!(
            "patch reference returned camera common canonical keys {common}/{} previous={} (fixture return, not exact saved camera pose)",
            patch.keys.len(),
            saved_keys.len()
        );
        state.vista_grass_blades = false;
        publish(&mut state, &mut renderer, &mut patch, "explicit-off", true)?;
        assert!(!patch.visible && patch.rows.is_empty());
        assert_eq!(
            publish(&mut state, &mut renderer, &mut patch, "off-repeat", false)?.1,
            0
        );
        drop(publish);
        assert!(saw_unavailable && saw_rows);
        eprintln!(
            "patch reference actual bounded max proposals={max_proposals} max rows={max_rows} empty-ready observed={saw_empty_ready}; no production patch cache"
        );
        state.grass_patch.release(&mut renderer)?;
        renderer.release_foliage_batch(batch)?;
        renderer.release_mesh(short_id)?;
        assert_eq!(renderer.resource_usage(), resource0);
        Ok(())
    }

    #[test]
    fn grass_patch_root_production_actual_parent_and_draw() -> EngineResult<()> {
        use pp_base::DVec3;
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        state.open_world_vista_mode = true;
        state.vista_grass_selection.reference = true;
        state.camera_world_pos = DVec3::new(
            -152.,
            state.sample_world_height_f64(-152., -24.) + 1.5,
            -24.,
        );
        state.camera_world_target = state.camera_world_pos + DVec3::new(0., -1.5, -7.);
        state.camera_pos = state.to_render_space(state.camera_world_pos);
        state.camera_target = state.to_render_space(state.camera_world_target);
        state.refresh_clipmap([-152., -24.], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
        let baseline = renderer.resource_usage();
        let old_near = state.vista_grass.rows().to_vec();
        let old_medium = state.vista_grass.medium_rows().to_vec();
        super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, true)?;
        let (keys, rows, cells, _, pending) = state.grass_patch.control();
        assert_eq!(cells, 49);
        assert_eq!(pending, 0);
        let key = (-36, -4, 4);
        let row = rows[keys
            .iter()
            .position(|k| *k == key)
            .expect("fixed eligible key")];
        assert_eq!(rows.len(), 417);
        let all_keys = keys.to_vec();
        let all_rows = rows.to_vec();
        assert_eq!(state.vista_grass.rows(), old_near);
        assert_eq!(state.vista_grass.medium_rows(), old_medium);
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let input = SceneFrameInput {
            camera: built.camera,
            lighting: built.lighting,
            draw_items: &built.draw_items,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: super::foliage_mesh(&state, &assets),
            debug_lines: built.debug_lines.as_ref(),
        };
        let old = renderer.render_frame_to_rgba8_with_foliage_batches(
            &input,
            &super::world_foliage_batches(&state, &assets),
        )?;
        let prior = renderer.foliage_frame_receipt();
        let image = renderer.render_frame_to_rgba8_with_foliage_batches(
            &input,
            &super::live_foliage_batches(&state, &assets),
        )?;
        let after = renderer.foliage_frame_receipt();
        let changed = old
            .as_chunks::<4>()
            .0
            .iter()
            .zip(image.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 0);
        assert_eq!(
            after.scene_instances,
            prior.scene_instances + all_rows.len()
        );
        assert_eq!(after.shadow_instances, prior.shadow_instances);
        if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_PATCH_PRODUCTION_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, bytes) in [("fixed-old.png", old), ("fixed-production.png", image)] {
                GpuSceneRenderer::save_rgba8_png(dir.join(name), width, height, &bytes)?;
            }
        }
        eprintln!(
            "actual production patch fixed rows={} changed={changed} old={prior:?} new={after:?}",
            all_rows.len()
        );
        state.vista_grass.invalidate();
        super::refresh_world_grass(&mut state, &mut renderer, &assets, false)?;
        let first_write = super::grass_patch::GrassPatch::refresh(&mut state, &mut renderer, false);
        assert_eq!(first_write, 19_200);
        let rev = state.clipmap.surface_revision();
        assert!(!state.vista_grass.test_patch_parent_ready([-9, -1], rev));
        let (keys, rows, _, eval, pending) = state.grass_patch.control();
        assert_eq!(rows.len(), 400);
        assert!(!keys.contains(&key));
        assert_eq!(eval, 0);
        assert!(pending > 0);
        let mut restored_write = None;
        for _ in 0..90 {
            super::refresh_world_grass(&mut state, &mut renderer, &assets, false)?;
            let write = super::grass_patch::GrassPatch::refresh(&mut state, &mut renderer, false);
            if restored_write.is_none() && state.grass_patch.control().0.contains(&key) {
                restored_write = Some(write);
            }
            if state.vista_grass.receipt().filled_cells == 0
                && state.vista_grass.medium_receipt().filled_cells == 0
            {
                break;
            }
        }
        assert_eq!(restored_write, Some(20_016));
        eprintln!(
            "actual production unknown parent first8=400/19200B -> restored417/20016B, exact key once, no optional proposals"
        );
        let (keys, rows, _, eval, pending) = state.grass_patch.control();
        assert_eq!(eval, 0);
        assert_eq!(pending, 0);
        assert_eq!(keys, all_keys);
        assert!(super::same_grass_rows(rows, &all_rows));
        assert!(super::same_grass_rows(
            &rows[keys.iter().position(|k| *k == key).unwrap()..][..1],
            &[row]
        ));
        assert_eq!(state.vista_grass.rows(), old_near);
        assert_eq!(state.vista_grass.medium_rows(), old_medium);
        assert_eq!(
            super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, false)?,
            0
        );
        // A failed optional slot does not invalidate old mandatory geometry.
        state.grass_patch.inject_released_batch(&mut renderer)?;
        super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, false)?;
        assert!(state.grass_patch.draw(&state).is_none());
        assert!(!super::world_foliage_batches(&state, &assets).is_empty());
        super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, false)?;
        assert!(state.grass_patch.draw(&state).is_some());
        state.dirty_clipmap_rings.push(usize::MAX);
        assert!(super::upload_clipmap_batch(&mut state, &mut renderer, &assets).is_err());
        assert!(state.grass_patch.draw(&state).is_none());
        state.dirty_clipmap_rings.clear();
        state.vista_grass_blades = false;
        super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, false)?;
        assert!(state.grass_patch.draw(&state).is_none());
        assert_eq!(renderer.resource_usage(), baseline);
        state.vista_grass_blades = true;
        super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, false)?;
        let (keys, rows, _, proposals, pending) = state.grass_patch.control();
        assert_eq!(keys, all_keys);
        assert!(super::same_grass_rows(rows, &all_rows));
        assert_eq!((proposals, pending), (0, 0));
        assert!(state.grass_patch.draw(&state).is_some());
        assert_eq!(
            super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, false)?,
            0
        );
        state.grass_patch.release(&mut renderer)?;
        assert_eq!(renderer.resource_usage(), baseline);
        eprintln!(
            "actual explicit off/re-enable exact canonical rows, zero proposals and steady writes, release exact"
        );
        state.camera_world_pos = DVec3::new(0., state.sample_world_height_f64(0., 0.) + 1.5, 0.);
        state.camera_world_target = state.camera_world_pos + DVec3::new(0., -1., -7.);
        state.camera_pos = state.to_render_space(state.camera_world_pos);
        state.camera_target = state.to_render_space(state.camera_world_target);
        state.refresh_clipmap([0., 0.], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::refresh_grass_with_patch(&mut state, &mut renderer, &assets, true)?;
        assert!(state.grass_patch.control().0.is_empty());
        assert!(state.grass_patch.draw(&state).is_none());
        assert_eq!(renderer.resource_usage(), baseline);
        eprintln!("actual protected sanctuary patch empty; no new mesh/batch");
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn biome_meadow_ground_actual_material_response() -> EngineResult<()> {
        use crate::open_world::SeoulScaleWorldField;
        use pp_assets::{TextureAssetChunk, TexturePixelFormat};
        use pp_base::DVec3;
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.open_world_vista_mode = true;
        state.hide_player_mesh = true;
        state.vista_grass_selection.reference = true;
        state.medium_grass_selection.reference = true;
        // Measured candidate selection uses the existing production cover mask;
        // the recorded camera is deterministic and unchanged for all readbacks.
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        let mut chosen = None;
        for x in (-240..=-160).rev().step_by(4) {
            for z in -24..=24 {
                let x = f64::from(x);
                let z = f64::from(z);
                let s = SeoulScaleWorldField::sample_surface(x, z, 1., Some(&local));
                let (_, w, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, Some(&local));
                let density =
                    crate::open_world::test_grass_cover_density(x, z, s.height, s.normal, w, road);
                if s.normal.y > 0.97
                    && road < 0.05
                    && density > 0.18
                    && chosen.is_none_or(|(_, _, d)| density > d)
                {
                    chosen = Some((x, z, density));
                }
            }
        }
        let (x, z, density) = chosen.expect("actual eligible dry meadow camera");
        let root = DVec3::new(x, state.sample_world_height_f64(x, z), z);
        let eye = root + DVec3::new(0., 1.6, 2.);
        let target = root + DVec3::new(0., 0.1, -5.);
        state.camera_world_pos = eye;
        state.camera_world_target = target;
        state.camera_pos = (eye - state.render_origin).as_vec3();
        state.camera_target = (target - state.render_origin).as_vec3();
        state.refresh_clipmap([eye.x, eye.z], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
        let near = state.vista_grass.rows().to_vec();
        let selected_near = state.vista_grass_selection.selected.clone();
        let selected_medium = state.medium_grass_selection.selected.clone();
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        let s = SeoulScaleWorldField::sample_surface(x, z, 1., Some(&local));
        let (_, w, road) = SeoulScaleWorldField::sample_height_and_meta(x, z, Some(&local));
        let mask =
            |xx, zz, h, n, r| crate::open_world::test_grass_cover_density(xx, zz, h, n, w, r);
        let wet = mask(x, z, -18., s.normal, road);
        let snow = mask(x, z, 500., s.normal, road);
        let rock = mask(x, z, s.height, pp_base::Vec3::X, road);
        let path = mask(x, z, s.height, s.normal, 1.);
        let core = mask(0., 0., s.height, s.normal, road);
        assert_eq!([wet, snow, rock, path, core], [0.; 5]);
        eprintln!(
            "meadow actual eye={eye:?} target={target:?} density={density} biome={w:?} h={} n={:?} road={road} controls wet/snow/rock/road/core={:?}; near={} selected={} medium={}",
            s.height,
            s.normal,
            [wet, snow, rock, path, core],
            near.len(),
            selected_near.len(),
            selected_medium.len()
        );
        // Verify terrain topology and world-space geometry are independent of
        // the cover flag. This is a bitwise geometry comparison, not image color.
        let geometry = |state: &AshenGameState| {
            (0..9)
                .map(|level| {
                    let mesh = state.clipmap.mesh(level).expect("committed mesh");
                    (
                        mesh.indices.clone(),
                        mesh.vertices
                            .iter()
                            .map(|v| (v.pos.map(f32::to_bits), v.normal.map(f32::to_bits)))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let geometry_before = geometry(&state);
        let mut sampled_ground = None;
        let mut images = Vec::new();
        for (label, cover, blades) in [
            ("off", false, false),
            ("material", true, false),
            ("geometry", false, true),
            ("both", true, true),
        ] {
            state.vista_grass_cover = cover;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
            assert_eq!(geometry(&state), geometry_before);
            assert_eq!(
                built
                    .draw_items
                    .iter()
                    .take(9)
                    .map(|d| d.mesh)
                    .collect::<Vec<_>>(),
                assets.clipmap_ring_meshes.to_vec()
            );
            assert!(
                built
                    .draw_items
                    .iter()
                    .take(9)
                    .all(|d| d.material_id == pp_render::MaterialAtlasId::MossEarth as u32)
            );
            if sampled_ground.is_none() {
                // Independently intersect camera rays with actual committed
                // triangle positions, not analytical terrain or screen color.
                let cam = built.camera;
                let inverse =
                    (cam.proj_matrix(width as f32 / height as f32) * cam.view_matrix()).inverse();
                let ring = &state.clipmap.rings()[0];
                let mesh = state.clipmap.mesh(0).expect("ring0");
                let offset = ring.anchor - state.render_origin;
                let origin = cam.position.as_dvec3();
                let mut count = 0;
                let mut min_dist = f64::INFINITY;
                let mut max_dist = 0.0_f64;
                let mut min_cover = f64::INFINITY;
                let mut max_cover = 0.0_f64;
                for yy in (280..340).step_by(9) {
                    for xx in (180..460).step_by(31) {
                        let ndc = pp_base::Vec4::new(
                            (xx as f32 + 0.5) * 2. / width as f32 - 1.,
                            1. - (yy as f32 + 0.5) * 2. / height as f32,
                            0.5,
                            1.,
                        );
                        let q = inverse * ndc;
                        let ray = ((q.truncate() / q.w).as_dvec3() - origin).normalize();
                        let mut best = f64::INFINITY;
                        for tri in mesh.indices.as_chunks::<3>().0 {
                            let p = |i| {
                                DVec3::from_array(mesh.vertices[i as usize].pos.map(f64::from))
                                    + offset
                            };
                            let aa = p(tri[0]);
                            let e1 = p(tri[1]) - aa;
                            let e2 = p(tri[2]) - aa;
                            let h = ray.cross(e2);
                            let det = e1.dot(h);
                            if det.abs() < 1e-12 {
                                continue;
                            }
                            let v = origin - aa;
                            let u = v.dot(h) / det;
                            let q = v.cross(e1);
                            let w = ray.dot(q) / det;
                            let t = e2.dot(q) / det;
                            if u >= 0. && w >= 0. && u + w <= 1. && t > 0. {
                                best = best.min(t);
                            }
                        }
                        assert!(
                            best.is_finite(),
                            "ROI sample must hit actual ring0 geometry"
                        );
                        let hit = origin + ray * best + state.render_origin;
                        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
                        let surf =
                            SeoulScaleWorldField::sample_surface(hit.x, hit.z, 1., Some(&local));
                        let (_, w, road) = SeoulScaleWorldField::sample_height_and_meta(
                            hit.x,
                            hit.z,
                            Some(&local),
                        );
                        let cover = crate::open_world::test_grass_cover_density(
                            hit.x,
                            hit.z,
                            surf.height,
                            surf.normal,
                            w,
                            road,
                        );
                        min_dist = min_dist.min(best);
                        max_dist = max_dist.max(best);
                        min_cover = min_cover.min(cover);
                        max_cover = max_cover.max(cover);
                        count += 1;
                    }
                }
                assert!(min_cover > 0.18);
                sampled_ground = Some((count, min_dist, max_dist, min_cover, max_cover));
                eprintln!(
                    "meadow independently sampled ring0 ground ROI {sampled_ground:?}; all nine original MossEarth bindings and terrain geometry exact"
                );
            }
            let input = SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: None,
                debug_lines: built.debug_lines.as_ref(),
            };
            let mut batches = Vec::new();
            if blades {
                batches.extend(super::foliage_batch(&state, &assets));
                batches.extend(super::medium_foliage_batch(&state, &assets));
            }
            let img = renderer.render_frame_to_rgba8_with_foliage_batches(&input, &batches)?;
            eprintln!(
                "meadow {label} foliage={:?} static={:?} preparation={:?} usage={:?} terrain_tris={} root_row_bytes={}",
                renderer.foliage_frame_receipt(),
                renderer.static_frame_receipt(),
                renderer.static_preparation_receipt(),
                renderer.resource_usage(),
                state.clipmap.total_triangles(),
                (selected_near.len() + selected_medium.len()) * 48
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_BIOME_EVIDENCE_DIR") {
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(dir).join(format!("{label}.png")),
                    width,
                    height,
                    &img,
                )?;
            }
            images.push(img);
        }
        assert_eq!(state.vista_grass.rows(), near);
        assert!(super::same_grass_rows(
            &state.vista_grass_selection.selected,
            &selected_near
        ));
        assert!(super::same_grass_rows(
            &state.medium_grass_selection.selected,
            &selected_medium
        ));
        // Diagnostic-only alternate authored surface: narrow crossed leaf
        // marks in a small repeatable one-meter tile, not proposed production
        // shading and not a population change. Preserve the ring geometry.
        let side = 128_u32;
        let mut rgba = Vec::with_capacity((side * side * 4) as usize);
        for py in 0..side {
            for px in 0..side {
                let u = px as f64 / f64::from(side);
                let v = py as f64 / f64::from(side);
                let mut leaf = 0.0_f64;
                for iy in 0..8 {
                    for ix in 0..8 {
                        let k = (ix + 8 * iy) as f64;
                        let cx = (ix as f64 + 0.5 + 0.26 * (k * 11.1).sin()) / 8.;
                        let cz = (iy as f64 + 0.5 + 0.26 * (k * 17.3).cos()) / 8.;
                        let dx = u - cx;
                        let dz = v - cz;
                        let (sn, cs) = (k * 2.399963).sin_cos();
                        let a = dx * cs + dz * sn;
                        let b = -dx * sn + dz * cs;
                        let q = (a / 0.083).powi(2) + (b / 0.016).powi(2);
                        leaf = leaf.max((1. - q).clamp(0., 1.));
                    }
                }
                let base = [105., 91., 53.];
                let blade = [138., 169., 77.];
                rgba.extend((0..3).map(|i| (base[i] + (blade[i] - base[i]) * leaf).round() as u8));
                rgba.push(255);
            }
        }
        let texture = TextureAssetChunk {
            width: side,
            height: side,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![rgba],
        };
        let set = renderer.upload_texture_set(&pp_render::MaterialTextures {
            base_color: &texture,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: pp_render::SurfaceCoverage::Solid,
        })?;
        let original = state.clipmap.mesh(0).expect("committed ring0").clone();
        let mut mesh = original.clone();
        let anchor = state.clipmap.rings()[0].anchor;
        for v in &mut mesh.vertices {
            v.uv_rough_metal[0] = (anchor.x + f64::from(v.pos[0])) as f32;
            v.uv_rough_metal[1] = (anchor.z + f64::from(v.pos[2])) as f32;
            v.color = [0.68, 0.68, 0.68, 1.];
        }
        let ring_id = assets.clipmap_ring_meshes[0];
        for id in assets.clipmap_ring_meshes {
            renderer.set_static_biome_ground(id, false)?;
        }
        renderer.replace_mesh_batch(&[(ring_id, &mesh)])?;
        renderer.set_mesh_textures(ring_id, Some(set))?;
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let img = renderer.render_frame_to_rgba8_with_foliage_batches(
            &SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: None,
                debug_lines: built.debug_lines.as_ref(),
            },
            &[],
        )?;
        if let Some(dir) = std::env::var_os("PLAYPILOT_BIOME_EVIDENCE_DIR") {
            GpuSceneRenderer::save_rgba8_png(
                std::path::PathBuf::from(dir).join("diagnostic.png"),
                width,
                height,
                &img,
            )?;
        }
        renderer.set_mesh_textures(ring_id, None)?;
        renderer.replace_mesh_batch(&[(ring_id, &original)])?;
        for id in assets.clipmap_ring_meshes {
            renderer.set_static_biome_ground(id, true)?;
        }
        renderer.release_texture_set(set)?;
        // Fixed lower-center terrain ROI. Measure local luminance structure in
        // the difference from the same no-cover frame, not green pixel count.
        let detail = |a: &[u8], b: &[u8]| {
            let mut sum = 0_u64;
            let mut count = 0_u64;
            for yy in 280..340_usize {
                for xx in 180..460_usize {
                    let i = (yy * width as usize + xx) * 4;
                    let j = i + 4;
                    for c in 0..3 {
                        let v = i32::from(a[i + c]) - i32::from(b[i + c]);
                        let u = i32::from(a[j + c]) - i32::from(b[j + c]);
                        sum += u64::from((v - u).unsigned_abs());
                        count += 1;
                    }
                }
            }
            sum as f64 / count as f64
        };
        let old = detail(&images[1], &images[0]);
        let diagnostic = detail(&img, &images[0]);
        eprintln!(
            "meadow actual fixed ROI x180..459 y280..339 adjacent RGB difference structure material={old:.6} diagnostic={diagnostic:.6}"
        );
        assert!(diagnostic > 0.5, "diagnostic positive structure");
        assert!(
            old >= diagnostic * 0.5,
            "eligible meadow material lacks independent short-leaf surface structure: {old} versus diagnostic {diagnostic}"
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn grass_medium_actual_original_tuft_distance() -> EngineResult<()> {
        use pp_base::DVec3;
        let (width, height) = (1280, 720);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.open_world_vista_mode = true;
        state.hide_player_mesh = true;
        state.vista_grass_selection.reference = true;
        let eye = DVec3::new(-120., state.sample_world_height_f64(-120., 0.) + 8., 0.);
        let target = DVec3::new(-250., state.sample_world_height_f64(-250., 0.), 0.);
        state.camera_world_pos = eye;
        state.camera_world_target = target;
        state.camera_pos = (eye - state.render_origin).as_vec3();
        state.camera_target = (target - state.render_origin).as_vec3();
        state.refresh_clipmap([eye.x, eye.z], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        super::refresh_world_grass(&mut state, &mut renderer, &assets, true)?;
        let near_rows = state.vista_grass.rows().to_vec();
        assert!(!near_rows.is_empty());
        assert_eq!(state.vista_grass.owned_near_rows(), near_rows);
        let center = [(eye.x / 16.).floor() as i32, (eye.z / 16.).floor() as i32];
        // Diagnostic-only unmodified canonical generator, original-scale rows.
        let mut canonical = crate::open_world::VistaGrass::default();
        let local = |x: f32, z: f32| state.terrain.height_at(x, z);
        canonical.update(
            [-248., 0.],
            state.render_origin,
            &state.clipmap,
            Some(&local),
            true,
        );
        let mut per_cell = std::collections::BTreeMap::<[i32; 2], usize>::new();
        let mut rows = Vec::new();
        for row in canonical.rows() {
            let world = row.position.as_dvec3() + state.render_origin;
            let cell = [
                (world.x / 16.).floor() as i32,
                (world.z / 16.).floor() as i32,
            ];
            let distance = (world.x - eye.x).hypot(world.z - eye.z);
            if cell.iter().zip(center).all(|(c, n)| (*c - n).abs() <= 4)
                || !(96. ..=180.).contains(&distance)
            {
                continue;
            }
            let count = per_cell.entry(cell).or_default();
            if *count == 2 {
                continue;
            }
            *count += 1;
            rows.push(pp_render::FoliageInstanceGpu {
                position: row.position,
                scale: row.scale,
                height_mul: row.height_mul,
                yaw: row.yaw,
                phase: row.phase,
                color: row.color,
                tip_boost: row.tip_boost,
            });
        }
        assert!(!rows.is_empty());
        let reference = renderer.create_foliage_batch()?;
        let upload = renderer.update_foliage_batch(reference, &rows)?;
        let diagnostic = pp_render::FoliageBatchDraw {
            batch: reference,
            mesh: assets.vista_grass_mesh,
            casts_shadows: false,
        };
        let mut images = Vec::new();
        let mut actual = None;
        for (label, cover, near, medium) in [
            ("no-cover", false, false, false),
            ("cover", true, false, false),
            ("old", true, true, false),
            ("medium-reference", true, false, true),
            ("combined-reference", true, true, true),
            ("medium-actual", true, false, false),
            ("combined-actual", true, true, false),
        ] {
            state.vista_grass_cover = cover;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
            let input = SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: None,
                debug_lines: built.debug_lines.as_ref(),
            };
            let mut batches = Vec::new();
            if near {
                batches.extend(super::foliage_batch(&state, &assets));
            }
            if label == "medium-actual" || label == "combined-actual" {
                batches.extend(super::medium_foliage_batch(&state, &assets));
            }
            if medium {
                batches.push(diagnostic);
            }
            let image = renderer.render_frame_to_rgba8_with_foliage_batches(&input, &batches)?;
            let receipt = renderer.foliage_frame_receipt();
            eprintln!("medium actual {label}: {receipt:?}");
            if label == "combined-actual" {
                actual = Some(receipt);
            }
            if let Some(dir) = std::env::var_os("PLAYPILOT_MEDIUM_GRASS_EVIDENCE_DIR") {
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(dir).join(format!("{label}.png")),
                    width,
                    height,
                    &image,
                )?;
            }
            images.push(image);
        }
        assert_eq!(state.vista_grass.rows(), near_rows);
        let changed = |a: usize, b: usize| {
            images[a]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(images[b].as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        let medium_pixels = changed(1, 3);
        let combined_pixels = changed(2, 4);
        eprintln!(
            "medium actual eye={eye:?} target={target:?} center={center:?} near={} independent medium cells={} rows={} upload={} cover={} near={} medium={} combined={}",
            near_rows.len(),
            per_cell.len(),
            rows.len(),
            upload.written_bytes,
            changed(0, 1),
            changed(1, 2),
            medium_pixels,
            combined_pixels
        );
        assert!(
            medium_pixels > 0 && combined_pixels > 0 && changed(0, 1) > 0,
            "visible positive medium prerequisite"
        );
        let mut bbox = [width, height, 0, 0];
        for (i, (a, b)) in images[1]
            .as_chunks::<4>()
            .0
            .iter()
            .zip(images[3].as_chunks::<4>().0)
            .enumerate()
        {
            if a != b {
                let x = i as u32 % width;
                let y = i as u32 / width;
                bbox[0] = bbox[0].min(x);
                bbox[1] = bbox[1].min(y);
                bbox[2] = bbox[2].max(x);
                bbox[3] = bbox[3].max(y);
            }
        }
        let roi = |a: usize, b: usize| {
            images[a]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(images[b].as_chunks::<4>().0)
                .enumerate()
                .filter(|(i, (a, b))| {
                    let x = *i as u32 % width;
                    let y = *i as u32 / width;
                    x >= bbox[0] && x <= bbox[2] && y >= bbox[1] && y <= bbox[3] && a != b
                })
                .count()
        };
        eprintln!(
            "medium actual production {:?} rows={} bbox={bbox:?} isolated={} combined={} roi={}/{}",
            state.vista_grass.medium_receipt(),
            state.medium_grass_selection.selected.len(),
            changed(1, 5),
            changed(2, 6),
            roi(1, 5),
            roi(2, 6)
        );
        assert!(roi(1, 5) > 0 && roi(2, 6) > 0);
        let actual = actual.unwrap();
        assert!(
            actual.scene_draws >= 2 && actual.scene_instances > near_rows.len(),
            "actual medium geometry absent: {actual:?}"
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn grass_medium_native_normal_motion_culling_and_lifecycle() -> EngineResult<()> {
        use pp_base::{DVec3, Vec3};
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let x = -119.7;
        let pos = DVec3::new(x, state.sample_world_height_f64(x, 0.) + 0.02, 0.);
        state.player_world_pos = pos;
        state.player_pos = pos.as_vec3();
        state.player_grounded = true;
        state.player_vy = 0.;
        if let Some(ch) = state.player_character {
            state
                .physics
                .set_character_position(ch, pos + DVec3::new(0., 0.9, 0.))?;
        }
        let publish = |state: &mut AshenGameState,
                       renderer: &mut GpuSceneRenderer,
                       label: &str,
                       snapshot: bool|
         -> EngineResult<usize> {
            super::upload_clipmap_batch(state, renderer, &assets)?;
            renderer.set_static_batching(state.open_world_vista_mode);
            super::configure_vista_rendering(renderer, state)?;
            let bytes = super::refresh_world_grass(state, renderer, &assets, false)?;
            let n = state.vista_grass.receipt();
            let m = state.vista_grass.medium_receipt();
            assert!(n.cells <= 81 && n.filled_cells <= 8 && n.field_evaluations <= 8 * 128 * 5);
            assert!(
                m.cells <= 625
                    && m.filled_cells <= 8
                    && m.field_evaluations <= 8 * 128 * 5
                    && m.rows <= 1250
            );
            let ns = state.vista_grass_selection.selected.len();
            let ms = state.medium_grass_selection.selected.len();
            let usage = renderer.foliage_batch_usage();
            assert!(usage.rows <= 81 * 128 + 1250);
            if snapshot {
                let built = build_scene_frame(state, &assets, width as f32 / height as f32);
                let input = SceneFrameInput {
                    camera: built.camera,
                    lighting: built.lighting,
                    draw_items: &built.draw_items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    ribbon_vertices: &built.ribbon_vertices,
                    point_lights: &built.point_lights,
                    particles: &built.particles,
                    foliage_mesh: super::foliage_mesh(state, &assets),
                    debug_lines: built.debug_lines.as_ref(),
                };
                renderer.render_frame_to_rgba8_with_foliage_batches(
                    &input,
                    super::world_foliage_batches(state, &assets).as_slice(),
                )?;
                let actual = renderer.foliage_frame_receipt();
                let authored =
                    usize::from(input.foliage_mesh.is_some()) * assets.sanctuary_grass.len();
                assert_eq!(actual.scene_instances, authored + ns + ms);
                assert_eq!(actual.shadow_instances, authored * 2);
                eprintln!(
                    "medium actual live {label} eye={:?} player={:?} mode={} near={n:?} medium={m:?} selected={ns}/{ms} write={bytes} usage={usage:?} frame={actual:?}",
                    state.camera_world_pos, state.player_world_pos, state.open_world_vista_mode
                );
            }
            Ok(bytes)
        };
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        assert!(!state.open_world_vista_mode);
        publish(&mut state, &mut renderer, "cold", true)?;
        for (label, dir, target_vista) in [
            ("out", -1., true),
            ("back", 1., false),
            ("out-again", -1., true),
        ] {
            let before = state.player_world_pos;
            let mut crossed = false;
            for _ in 0..24 {
                let fwd = if state.open_world_vista_mode {
                    Vec3::new(state.camera_rig.yaw.sin(), 0., state.camera_rig.yaw.cos())
                } else {
                    let d = state.camera_target - state.camera_pos;
                    Vec3::new(d.x, 0., d.z).normalize_or_zero()
                };
                let right = Vec3::new(-fwd.z, 0., fwd.x);
                let wish = Vec3::new(dir, 0., 0.);
                state.update_frame(
                    1. / 60.,
                    &LiveFrameInput {
                        move_x: wish.dot(right),
                        move_z: wish.dot(fwd),
                        ..Default::default()
                    },
                    16.67,
                );
                let hit = state.open_world_vista_mode == target_vista;
                publish(&mut state, &mut renderer, label, hit)?;
                if hit {
                    crossed = true;
                    break;
                }
            }
            assert!(crossed && (state.player_world_pos.x - before.x) * f64::from(dir) > 0.01);
        }
        // Ordinary eight-cell fills only, no force-settle for the live proof.
        for i in 0..90 {
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            publish(&mut state, &mut renderer, "normal-fill", i == 0)?;
            if state.vista_grass.medium_receipt().filled_cells == 0
                && state.vista_grass.receipt().filled_cells == 0
            {
                break;
            }
        }
        assert_eq!(state.vista_grass.receipt().cells, 81);
        assert!(state.vista_grass.medium_receipt().cells >= 544);
        assert_eq!(state.vista_grass.medium_receipt().fallback_cells, 0);
        assert_eq!(publish(&mut state, &mut renderer, "settled", true)?, 0);
        let near_id = state.vista_grass_batch.expect("near batch");
        let medium_id = state.medium_grass_batch.expect("medium batch");
        assert_ne!(near_id, medium_id);
        // Full versus conservatively culled actual world geometry.
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let input = SceneFrameInput {
            camera: built.camera,
            lighting: built.lighting,
            draw_items: &built.draw_items,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: super::foliage_mesh(&state, &assets),
            debug_lines: built.debug_lines.as_ref(),
        };
        let culled = renderer.render_frame_to_rgba8_with_foliage_batches(
            &input,
            super::world_foliage_batches(&state, &assets).as_slice(),
        )?;
        let culled_count = renderer.foliage_frame_receipt().scene_instances;
        state.vista_grass_selection.reference = true;
        state.medium_grass_dirty = true;
        super::refresh_world_grass(&mut state, &mut renderer, &assets, false)?;
        let full = renderer.render_frame_to_rgba8_with_foliage_batches(
            &input,
            super::world_foliage_batches(&state, &assets).as_slice(),
        )?;
        let full_count = renderer.foliage_frame_receipt().scene_instances;
        assert_eq!(culled, full);
        assert!(full_count > culled_count);
        eprintln!(
            "medium actual full versus cull exact {} pixels rows {full_count}->{culled_count}",
            width * height
        );
        state.vista_grass_selection.reference = false;
        super::refresh_world_grass(&mut state, &mut renderer, &assets, false)?;
        state.update_frame(
            1. / 60.,
            &LiveFrameInput {
                mouse_dx: 110.,
                ..Default::default()
            },
            16.67,
        );
        publish(&mut state, &mut renderer, "stationary-yaw", true)?;
        assert_eq!(state.vista_grass.receipt().field_evaluations, 0);
        assert_eq!(state.vista_grass.medium_receipt().field_evaluations, 0);
        assert_eq!(publish(&mut state, &mut renderer, "yaw-repeat", false)?, 0);
        let origin = state.render_origin;
        state.render_origin = origin + DVec3::new(512., 0., -512.);
        state.camera_pos = state.to_render_space(state.camera_world_pos);
        state.camera_target = state.to_render_space(state.camera_world_target);
        assert!(
            publish(&mut state, &mut renderer, "rebase", true)?
                >= assets.sanctuary_grass.len() * 48
        );
        assert_eq!(state.vista_grass.medium_receipt().field_evaluations, 0);
        assert_eq!(
            publish(&mut state, &mut renderer, "rebase-repeat", false)?,
            0
        );
        state.render_origin = origin;
        state.camera_pos = state.to_render_space(state.camera_world_pos);
        state.camera_target = state.to_render_space(state.camera_world_target);
        publish(&mut state, &mut renderer, "rebase-return", true)?;
        // Actual stale supplemental handle rejects; no frame is submitted.
        renderer.release_foliage_batch(medium_id)?;
        state.medium_grass_dirty = true;
        assert!(super::refresh_world_grass(&mut state, &mut renderer, &assets, false).is_err());
        assert!(state.medium_grass_dirty);
        state.medium_grass_batch = Some(renderer.create_foliage_batch()?);
        assert!(publish(&mut state, &mut renderer, "retry", true)? > 0);
        assert!(!state.medium_grass_dirty);
        assert!(renderer.foliage_batch_usage().rows > 0);
        state.vista_grass_blades = false;
        publish(&mut state, &mut renderer, "nonempty-explicit-off", true)?;
        assert_eq!(renderer.foliage_batch_usage().rows, 0);
        assert!(super::world_foliage_batches(&state, &assets).is_empty());
        assert_eq!(
            publish(&mut state, &mut renderer, "nonempty-off-repeat", false)?,
            0
        );
        state.vista_grass_blades = true;
        assert!(publish(&mut state, &mut renderer, "reenable", true)? > 0);

        // Actual continuous camera-relative Foot input to cross a rolling
        // cell edge. The pure fixture separately covers exact diagonal handoff.
        let cell_of = |p: DVec3| [(p.x / 16.).floor() as i32, (p.z / 16.).floor() as i32];
        let start = cell_of(state.camera_world_pos);
        let mut crossed = false;
        for _ in 0..180 {
            let fwd = Vec3::new(state.camera_rig.yaw.sin(), 0., state.camera_rig.yaw.cos());
            let right = Vec3::new(-fwd.z, 0., fwd.x);
            let wish = Vec3::new(-1., 0., 0.);
            state.update_frame(
                1. / 60.,
                &LiveFrameInput {
                    move_x: wish.dot(right),
                    move_z: wish.dot(fwd),
                    ..Default::default()
                },
                16.67,
            );
            let hit = cell_of(state.camera_world_pos) != start;
            publish(&mut state, &mut renderer, "actual-cell-edge", hit)?;
            if hit {
                crossed = true;
                break;
            }
        }
        assert!(crossed);
        assert!(state.vista_grass.medium_receipt().fallback_cells > 0);
        publish(&mut state, &mut renderer, "actual-cell-next", true)?;
        assert!(state.teleport_to_grace("grace_crownspire"));
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(&mut state, &mut renderer, "far-teleport", true)?;
        assert!(!state.sanctuary_grass_visible);
        assert!(state.teleport_to_grace("grace_ashen_gate"));
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(&mut state, &mut renderer, "sanctuary-return", true)?;
        assert!(state.sanctuary_grass_visible);
        state.vista_grass_blades = false;
        publish(&mut state, &mut renderer, "explicit-off", true)?;
        assert!(super::world_foliage_batches(&state, &assets).is_empty());
        assert_eq!(renderer.foliage_batch_usage().rows, 0);
        assert_eq!(publish(&mut state, &mut renderer, "off-repeat", false)?, 0);
        renderer.release_foliage_batch(near_id)?;
        renderer.release_foliage_batch(state.medium_grass_batch.take().unwrap())?;
        state.vista_grass_batch = None;
        assert_eq!(renderer.foliage_batch_usage(), Default::default());
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn grass_coexistence_actual_foot_boundary_keeps_both_layers() -> EngineResult<()> {
        use pp_base::DVec3;
        let (width, height) = (640, 360);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        state.vista_grass_selection.reference = true;
        let eye = DVec3::new(82., state.sample_world_height_f64(82., 0.) + 45., 0.);
        let target = DVec3::new(80., state.sample_world_height_f64(80., -12.) + 0.5, -12.);
        assert!(
            assets
                .sanctuary_grass
                .iter()
                .all(|row| f64::from(row.position.x).hypot(f64::from(row.position.z)) <= 92.)
        );
        let mut results = Vec::new();
        let mut isolated_sanctuary = None;
        for (label, x, expected, blades) in [
            ("inside", 119.9, false, true),
            ("outside", 120.1, true, true),
            ("outside-optout", 120.1, true, false),
            ("return", 119.9, false, true),
        ] {
            let pos = DVec3::new(x, state.sample_world_height_f64(x, 0.) + 0.02, 0.);
            state.player_world_pos = pos;
            state.player_pos = pos.as_vec3();
            state.player_grounded = true;
            state.player_vy = 0.;
            if let Some(ch) = state.player_character {
                state
                    .physics
                    .set_character_position(ch, pos + DVec3::new(0., 0.9, 0.))?;
            }
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            assert_eq!(state.open_world_vista_mode, expected);
            assert!(state.clipmap.grass_cover());
            let actual_eye = state.camera_world_pos;
            // Freeze one diagnostic camera, looking inward across the actual
            // overlapping exterior root window and authored sanctuary pool.
            state.camera_world_pos = eye;
            state.camera_world_target = target;
            state.camera_pos = state.to_render_space(eye);
            state.camera_target = state.to_render_space(target);
            state.vista_grass_blades = blades;
            state.refresh_clipmap([eye.x, eye.z], true)?;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            super::configure_vista_rendering(&mut renderer, &state)?;
            let upload = super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
            let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
            let input = SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: super::foliage_mesh(&state, &assets),
                debug_lines: built.debug_lines.as_ref(),
            };
            let image = renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let receipt = renderer.foliage_frame_receipt();
            let none = renderer.render_frame_to_rgba8(&SceneFrameInput {
                foliage_mesh: None,
                ..input.clone()
            })?;
            let sanctuary_image = renderer.render_frame_to_rgba8(&input)?;
            let sanctuary_receipt = renderer.foliage_frame_receipt();
            let vista_image = renderer.render_frame_to_rgba8_with_foliage_batches(
                &SceneFrameInput {
                    foliage_mesh: None,
                    ..input.clone()
                },
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let vista_receipt = renderer.foliage_frame_receipt();
            let mask = |a: &[u8], b: &[u8]| {
                a.as_chunks::<4>()
                    .0
                    .iter()
                    .zip(b.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count()
            };
            let sanctuary_pixels = mask(&sanctuary_image, &none);
            let vista_pixels = mask(&vista_image, &none);
            let layout = renderer.foliage_batch_usage();
            eprintln!(
                "actual isolation {label}: sanctuary={sanctuary_receipt:?} pixels={sanctuary_pixels}, vista={vista_receipt:?} pixels={vista_pixels}, combined increment vs sanctuary={} vs vista={}, supplemental={layout:?}",
                mask(&image, &sanctuary_image),
                mask(&image, &vista_image)
            );
            if label == "inside" {
                isolated_sanctuary = Some((sanctuary_receipt, sanctuary_pixels));
            }
            assert!(sanctuary_pixels > 0);
            if blades {
                assert!(
                    vista_pixels > 0
                        && mask(&image, &sanctuary_image) > 0
                        && mask(&image, &vista_image) > 0
                );
                assert_eq!(receipt.scene_draws, 2);
                assert_eq!(
                    receipt.scene_instances,
                    assets.sanctuary_grass.len() + state.vista_grass.rows().len()
                );
            } else {
                assert_eq!(image, sanctuary_image);
                assert_eq!(vista_image, none);
            }
            assert_eq!(vista_receipt.shadow_draws, 0);
            let pixels = image
                .as_chunks::<4>()
                .0
                .iter()
                .zip(none.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count();
            assert!(state.vista_grass.rows().len() <= 81 * 128);
            assert!(state.vista_grass.rows().iter().all(|row| {
                let p = row.position.as_dvec3() + state.render_origin;
                p.x.hypot(p.z) > 92.
            }));
            eprintln!(
                "actual sample coexistence {label}: actual player={:?}, actual eye={actual_eye:?}, diagnostic fixed eye={eye:?} target={target:?}, mode={expected}, origin={:?}, cover={}, rows={}/{}, mesh={:?}, receipt={receipt:?}, upload={upload}, pixel mask={pixels}",
                state.player_world_pos,
                state.render_origin,
                state.clipmap.grass_cover(),
                assets.sanctuary_grass.len(),
                state.vista_grass.rows().len(),
                input.foliage_mesh
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_SAMPLE_FOLIAGE_COEXISTENCE_DIR") {
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(&dir).join(format!("{label}.png")),
                    width,
                    height,
                    &image,
                )?;
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(&dir).join(format!("{label}-sanctuary.png")),
                    width,
                    height,
                    &sanctuary_image,
                )?;
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(&dir).join(format!("{label}-vista.png")),
                    width,
                    height,
                    &vista_image,
                )?;
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(dir).join(format!("{label}-none.png")),
                    width,
                    height,
                    &none,
                )?;
            }
            results.push((receipt, pixels));
        }
        let sanctuary = assets.sanctuary_grass.len();
        assert!(
            results[0].1 > 0 && results[1].1 > 0,
            "actual visible old controlled layers {results:?}"
        );
        let (isolated, isolated_pixels) = isolated_sanctuary.expect("inside isolated sanctuary");
        assert!(isolated_pixels > 0);
        assert_eq!(isolated.scene_instances, sanctuary);
        assert_eq!(isolated.shadow_instances, sanctuary * 2);
        assert!(
            results[1].0.scene_draws == 2
                && results[1].0.scene_instances > sanctuary
                && results[1].0.shadow_draws == 2
                && results[1].0.shadow_instances == sanctuary * 2
                && results[2].0.scene_instances == sanctuary
                && results[2].0.shadow_instances == sanctuary * 2,
            "actual Foot transition must keep authored sanctuary and supplemental vista layers together, with vista-only opt-out; observed {results:?}"
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn grass_coexistence_normal_budget_foot_motion_and_lifecycle() -> EngineResult<()> {
        use pp_base::{DVec3, Vec3};
        let (width, height) = (320, 180);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.hide_player_mesh = true;
        let canonical = assets.sanctuary_grass.clone();
        let x = -119.7;
        let pos = DVec3::new(x, state.sample_world_height_f64(x, 0.) + 0.02, 0.);
        state.player_world_pos = pos;
        state.player_pos = pos.as_vec3();
        state.player_grounded = true;
        state.player_vy = 0.;
        if let Some(ch) = state.player_character {
            state
                .physics
                .set_character_position(ch, pos + DVec3::new(0., 0.9, 0.))?;
        }
        let publish = |state: &mut AshenGameState,
                       renderer: &mut GpuSceneRenderer,
                       label: &str,
                       snapshot: bool|
         -> EngineResult<usize> {
            super::upload_clipmap_batch(state, renderer, &assets)?;
            renderer.set_static_batching(state.open_world_vista_mode);
            super::configure_vista_rendering(renderer, state)?;
            let bytes = super::refresh_vista_grass(state, renderer, &assets, false)?;
            let receipt = state.vista_grass.receipt();
            assert!(
                receipt.cells <= 81
                    && receipt.filled_cells <= 8
                    && receipt.field_evaluations <= 8 * 128 * 5
            );
            assert!(state.vista_grass.rows().iter().all(|row| {
                let p = row.position.as_dvec3() + state.render_origin;
                p.x.hypot(p.z) > 92.
                    && (state.clipmap.surface_height_at(p.x, p.z).unwrap() - p.y).abs() < 0.003
            }));
            let count = state.vista_grass_selection.selected.len();
            if snapshot {
                let built = build_scene_frame(state, &assets, width as f32 / height as f32);
                let input = SceneFrameInput {
                    camera: built.camera,
                    lighting: built.lighting,
                    draw_items: &built.draw_items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    ribbon_vertices: &built.ribbon_vertices,
                    point_lights: &built.point_lights,
                    particles: &built.particles,
                    foliage_mesh: super::foliage_mesh(state, &assets),
                    debug_lines: built.debug_lines.as_ref(),
                };
                let both = renderer.render_frame_to_rgba8_with_foliage_batches(
                    &input,
                    super::foliage_batch(state, &assets).as_slice(),
                )?;
                let actual = renderer.foliage_frame_receipt();
                let authored = usize::from(input.foliage_mesh.is_some()) * canonical.len();
                assert_eq!(actual.scene_instances, authored + count);
                assert_eq!(actual.shadow_instances, authored * 2);
                let none = renderer.render_frame_to_rgba8(&SceneFrameInput {
                    foliage_mesh: None,
                    ..input.clone()
                })?;
                let pixels = both
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(none.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count();
                eprintln!(
                    "actual normal-budget {label}: player={:?} eye={:?} origin={:?} vista={} cache={receipt:?} selected={count} bytes={bytes} render={actual:?} foliage_changed_pixels={pixels}",
                    state.player_world_pos,
                    state.camera_world_pos,
                    state.render_origin,
                    state.open_world_vista_mode
                );
            } else {
                eprintln!(
                    "actual normal-budget {label}: player={:?} eye={:?} vista={} cache={receipt:?} selected={count} bytes={bytes}",
                    state.player_world_pos, state.camera_world_pos, state.open_world_vista_mode
                );
            }
            Ok(bytes)
        };
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        assert!(!state.open_world_vista_mode);
        publish(&mut state, &mut renderer, "cold-first", true)?;
        for (label, dir, target_vista) in [
            ("out", -1., true),
            ("back", 1., false),
            ("out-again", -1., true),
        ] {
            let before = state.player_world_pos;
            let mut crossed = false;
            for i in 0..24 {
                // Convert an intended signed world-X direction into the live
                // camera-relative input convention on each side of the mode.
                let fwd = if state.open_world_vista_mode {
                    Vec3::new(state.camera_rig.yaw.sin(), 0., state.camera_rig.yaw.cos())
                } else {
                    let d = state.camera_target - state.camera_pos;
                    Vec3::new(d.x, 0., d.z).normalize_or_zero()
                };
                let right = Vec3::new(-fwd.z, 0., fwd.x);
                let wish = Vec3::new(dir, 0., 0.);
                let input = LiveFrameInput {
                    move_x: wish.dot(right),
                    move_z: wish.dot(fwd),
                    ..Default::default()
                };
                state.update_frame(1. / 60., &input, 16.67);
                let hit = state.open_world_vista_mode == target_vista;
                publish(
                    &mut state,
                    &mut renderer,
                    &format!("{label}-{i}"),
                    hit || i == 0,
                )?;
                assert!(state.sanctuary_grass_visible);
                if hit {
                    crossed = true;
                    break;
                }
            }
            assert!(
                crossed && (state.player_world_pos.x - before.x) * f64::from(dir) > 0.01,
                "actual movement failed {label}"
            );
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            publish(&mut state, &mut renderer, &format!("{label}-next"), true)?;
        }
        for i in 0..12 {
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            publish(&mut state, &mut renderer, &format!("settle-{i}"), i == 11)?;
        }
        assert_eq!(state.vista_grass.receipt().cells, 81);
        let id = state.vista_grass_batch.expect("visible vista row slot");
        assert_eq!(state.vista_grass.receipt().field_evaluations, 0);
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );
        state.update_frame(
            1. / 60.,
            &LiveFrameInput {
                mouse_dx: 110.,
                ..Default::default()
            },
            16.67,
        );
        publish(&mut state, &mut renderer, "stationary-yaw", true)?;
        assert_eq!(state.vista_grass.receipt().field_evaluations, 0);
        assert_eq!(state.vista_grass_batch, Some(id));
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );

        // Forced origin translation at the same canonical camera, not a new
        // player teleport or a claim that the entire lit frame is rebase exact.
        let world_eye = state.camera_world_pos;
        let world_target = state.camera_world_target;
        let original_origin = state.render_origin;
        let new_origin = original_origin + DVec3::new(512., 0., -512.);
        state.render_origin = new_origin;
        state.camera_pos = state.to_render_space(world_eye);
        state.camera_target = state.to_render_space(world_target);
        let bytes = publish(&mut state, &mut renderer, "forced-rebase", true)?;
        assert!(bytes >= canonical.len() * 48);
        assert_eq!(state.sanctuary_grass_origin, new_origin);
        assert_eq!(state.vista_grass_batch, Some(id));
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );
        state.render_origin = original_origin;
        state.camera_pos = state.to_render_space(world_eye);
        state.camera_target = state.to_render_space(world_target);
        assert!(
            publish(&mut state, &mut renderer, "forced-rebase-return", true)?
                >= canonical.len() * 48
        );
        assert_eq!(state.sanctuary_grass_origin, original_origin);
        assert!(super::same_grass_rows(&canonical, &assets.sanctuary_grass));
        assert!(state.teleport_to_grace("grace_crownspire"));
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(&mut state, &mut renderer, "far-teleport-first", true)?;
        assert!(!state.sanctuary_grass_visible);
        assert_eq!(state.vista_grass_batch, Some(id));
        assert!(state.teleport_to_grace("grace_ashen_gate"));
        state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
        publish(&mut state, &mut renderer, "sanctuary-teleport-first", true)?;
        assert!(state.sanctuary_grass_visible);
        assert_eq!(state.vista_grass_batch, Some(id));
        state.vista_grass_blades = false;
        publish(&mut state, &mut renderer, "explicit-off", true)?;
        assert!(super::foliage_batch(&state, &assets).is_none());
        assert_eq!(renderer.foliage_batch_usage().rows, 0);
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );
        renderer.release_foliage_batch(id)?;
        state.vista_grass_batch = None;
        assert_eq!(renderer.foliage_batch_usage(), Default::default());
        assert!(super::same_grass_rows(&canonical, &assets.sanctuary_grass));
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn grass_transition_actual_foot_axial_and_diagonal() -> EngineResult<()> {
        use pp_base::DVec3;
        for (label, poses) in [
            ("axial", [(119.9, 0.), (120.1, 0.), (119.9, 0.)]),
            ("diagonal", [(119.9, 119.9), (120.1, 120.1), (119.9, 119.9)]),
        ] {
            let terrain = build_ashen_terrain()?;
            let mut state = AshenGameState::new(terrain, Vec::new(), false, 0)?;
            for ((x, z), expected) in poses.into_iter().zip([false, true, false]) {
                let ground = state.sample_world_height_f64(x, z);
                let pos = DVec3::new(x, ground + 0.02, z);
                state.player_world_pos = pos;
                state.player_pos = pos.as_vec3();
                state.player_grounded = true;
                state.player_vy = 0.;
                if let Some(ch) = state.player_character {
                    state
                        .physics
                        .set_character_position(ch, pos + DVec3::new(0., 0.9, 0.))?;
                }
                // Place identical Foot fixtures on each side and let the real
                // live frame select mode and refresh material (not a mode setter).
                state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
                eprintln!(
                    "actual Foot grass {label} requested_pos={pos:?} actual_pos={:?} camera={:?} target={:?} vista={} requested={} committed={} origin={:?} revision={}",
                    state.player_world_pos,
                    state.camera_world_pos,
                    state.camera_world_target,
                    state.open_world_vista_mode,
                    state.vista_grass_cover,
                    state.clipmap.grass_cover(),
                    state.render_origin,
                    state.clipmap.surface_revision()
                );
                assert_eq!(state.open_world_vista_mode, expected);
                assert!(state.vista_grass_cover && state.clipmap.grass_cover());
            }
            state.vista_grass_cover = false;
            state.update_frame(1. / 60., &LiveFrameInput::default(), 16.67);
            assert!(!state.clipmap.grass_cover());
        }
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn grass_transition_cover_flag_survives_live_vista_switch() -> EngineResult<()> {
        let terrain = build_ashen_terrain()?;
        let mut state = AshenGameState::new(terrain, Vec::new(), false, 0)?;
        let mut observed = Vec::new();
        for (mode, x) in [(false, 119.9), (true, 120.1), (false, 119.9)] {
            state.open_world_vista_mode = mode;
            state.refresh_clipmap([x, 0.], true)?;
            observed.push(state.clipmap.grass_cover());
            eprintln!(
                "actual sample committed material cover at x={x}, vista={mode}, requested={}, cover={}, revision={}",
                state.vista_grass_cover,
                state.clipmap.grass_cover(),
                state.clipmap.surface_revision()
            );
        }
        state.vista_grass_cover = false;
        state.refresh_clipmap([120.1, 0.], true)?;
        assert!(
            !state.clipmap.grass_cover(),
            "explicit cover off remains supported"
        );
        assert_eq!(
            observed,
            [true, true, true],
            "enabled material cover must not switch at locomotion boundary"
        );
        Ok(())
    }
    #[cfg(test)]
    #[test]
    fn vista_grass_four_way_readback_and_sanctuary_restore() -> EngineResult<()> {
        let (width, height) = (960, 540);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let mut assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        let authored_hash = |rows: &[pp_render::FoliageInstanceGpu]| {
            let mut hash = 0xcbf29ce484222325_u64;
            for row in rows {
                for value in [
                    row.position.x,
                    row.position.y,
                    row.position.z,
                    row.scale.max(0.05),
                    row.yaw,
                    row.height_mul.max(0.1),
                    row.phase,
                    1.0,
                    row.color[0],
                    row.color[1],
                    row.color[2],
                    row.tip_boost,
                ] {
                    for byte in value.to_bits().to_le_bytes() {
                        hash ^= u64::from(byte);
                        hash = hash.wrapping_mul(0x100000001b3);
                    }
                }
            }
            hash
        };
        let original_authored = authored_hash(&assets.sanctuary_grass);
        state.setup_world_vista_shot();
        state.vista_grass_selection.reference = true;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(true);
        super::configure_vista_rendering(&mut renderer, &state)?;
        state.refresh_distant_forest(true);
        let upload = super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
        assert_eq!(upload, state.vista_grass.rows().len() * 48);
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );
        // Reject a duplicate handle on the forced cover toggle before any
        // replacement is published. The prior GPU frame and foliage rows remain
        // exact, and a subsequent valid retry clears the pending batch.
        let old_built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let old_input = SceneFrameInput {
            camera: old_built.camera,
            lighting: old_built.lighting,
            draw_items: &old_built.draw_items,
            skinned_draws: &old_built.skinned_draws,
            bone_matrices: &old_built.bone_matrices,
            ribbon_vertices: &old_built.ribbon_vertices,
            point_lights: &old_built.point_lights,
            particles: &old_built.particles,
            foliage_mesh: super::foliage_mesh(&state, &assets),
            debug_lines: old_built.debug_lines.as_ref(),
        };
        let old_image = renderer.render_frame_to_rgba8_with_foliage_batches(
            &old_input,
            super::foliage_batch(&state, &assets).as_slice(),
        )?;
        let old_rows = state.vista_grass.rows().to_vec();
        let resources = renderer.resource_usage();
        let valid_handle = assets.clipmap_ring_meshes[1];
        assets.clipmap_ring_meshes[1] = assets.clipmap_ring_meshes[0];
        state.vista_grass_cover = false;
        assert!(super::upload_clipmap_batch(&mut state, &mut renderer, &assets).is_err());
        assert_eq!(state.dirty_clipmap_rings.len(), 9);
        assert_eq!(state.vista_grass.rows(), old_rows);
        assert_eq!(renderer.resource_usage(), resources);
        assert_eq!(
            renderer.render_frame_to_rgba8_with_foliage_batches(
                &old_input,
                super::foliage_batch(&state, &assets).as_slice()
            )?,
            old_image
        );
        assets.clipmap_ring_meshes[1] = valid_handle;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        assert!(state.dirty_clipmap_rings.is_empty());
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
        assert_eq!(state.vista_grass.rows(), old_rows);
        eprintln!(
            "grass cover invalid batch rollback: old native pixels/rows/resources exact; retry published"
        );
        let root = state
            .vista_grass
            .rows()
            .first()
            .ok_or_else(|| EngineError::Internal("no vista grass roots".into()))?
            .position
            .as_dvec3()
            + state.render_origin;
        let high = (state.camera_world_pos, state.camera_world_target);
        let low = (
            root + pp_base::DVec3::new(0.0, 1.6, 2.0),
            root + pp_base::DVec3::new(0.0, 0.35, -6.0),
        );
        let changed = |a: &[u8], b: &[u8]| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        for (label, (eye, target)) in [("aerial", high), ("ground", low)] {
            state.camera_world_pos = eye;
            state.camera_world_target = target;
            state.camera_pos = (eye - state.render_origin).as_vec3();
            state.camera_target = (target - state.render_origin).as_vec3();
            state.refresh_clipmap([eye.x, eye.z], true)?;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            super::configure_vista_rendering(&mut renderer, &state)?;
            let mut images = Vec::new();
            for (blades, cover) in [(false, false), (true, false), (false, true), (true, true)] {
                state.vista_grass_blades = blades;
                state.vista_grass_cover = cover;
                let prep_start = Instant::now();
                super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
                let upload = super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
                let grass = state.vista_grass.receipt();
                assert_eq!(
                    super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
                    0
                );
                let prep_ms = prep_start.elapsed().as_secs_f64() * 1000.0;
                let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
                let input = SceneFrameInput {
                    camera: built.camera,
                    lighting: built.lighting,
                    draw_items: &built.draw_items,
                    skinned_draws: &built.skinned_draws,
                    bone_matrices: &built.bone_matrices,
                    ribbon_vertices: &built.ribbon_vertices,
                    point_lights: &built.point_lights,
                    particles: &built.particles,
                    foliage_mesh: super::foliage_mesh(&state, &assets),
                    debug_lines: built.debug_lines.as_ref(),
                };
                let _ = renderer.render_frame_to_rgba8_with_foliage_batches(
                    &input,
                    super::foliage_batch(&state, &assets).as_slice(),
                )?;
                let start = Instant::now();
                let image = renderer.render_frame_to_rgba8_with_foliage_batches(
                    &input,
                    super::foliage_batch(&state, &assets).as_slice(),
                )?;
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                let receipt = renderer.foliage_frame_receipt();
                assert_eq!(receipt.shadow_draws, 0);
                assert_eq!(
                    receipt.scene_draws,
                    usize::from(blades && !state.vista_grass.rows().is_empty())
                );
                assert_eq!(
                    receipt.scene_instances,
                    if blades {
                        state.vista_grass.rows().len()
                    } else {
                        0
                    }
                );
                eprintln!(
                    "grass {label} blades={blades} cover={cover}: {receipt:?} {grass:?} tris={} upload={upload}B capacity={}B prep={prep_ms:.2}ms warmed readback={ms:.2}ms",
                    receipt.scene_instances * assets.vista_grass_triangles,
                    renderer.foliage_buffer_capacity_bytes()
                );
                if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_EVIDENCE_DIR") {
                    let path = std::path::PathBuf::from(dir)
                        .join(format!("vista-grass-{label}-{blades}-{cover}.png"));
                    GpuSceneRenderer::save_rgba8_png(&path, width, height, &image)?;
                }
                images.push(image);
            }
            let blade_pixels = changed(&images[0], &images[1]);
            let cover_pixels = changed(&images[0], &images[2]);
            let combined = changed(&images[0], &images[3]);
            eprintln!(
                "grass {label}: blades-only changed={blade_pixels} cover-only changed={cover_pixels} both={combined}; blades with cover={}",
                changed(&images[2], &images[3])
            );
            assert!(cover_pixels > 0 && combined > 0);
            if label == "ground" {
                assert!(blade_pixels > 0 && changed(&images[2], &images[3]) > 0);
            }
        }
        // A mode flip at the distant test camera is not a physical sanctuary return.
        state.open_world_vista_mode = false;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        assert!(state.clipmap.grass_cover());
        // Move to the authored sanctuary before checking the original mesh and pool.
        let eye = pp_base::DVec3::new(0., state.sample_world_height_f64(0., 8.) + 2., 8.);
        let target = pp_base::DVec3::new(0., state.sample_world_height_f64(0., 0.) + 0.5, 0.);
        state.render_origin = pp_base::DVec3::ZERO;
        state.camera_world_pos = eye;
        state.camera_world_target = target;
        state.camera_pos = eye.as_vec3();
        state.camera_target = target.as_vec3();
        state.refresh_clipmap([eye.x, eye.z], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::configure_vista_rendering(&mut renderer, &state)?;
        assert!(state.clipmap.grass_cover());
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0 // Persistent authored slot: no redundant 663,792-byte restore.
        );
        assert_eq!(
            super::foliage_mesh(&state, &assets),
            Some(assets.grass_mesh)
        );
        assert!(state.vista_grass.rows().is_empty());
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );
        let built = build_scene_frame(&state, &assets, width as f32 / height as f32);
        let input = SceneFrameInput {
            camera: built.camera,
            lighting: built.lighting,
            draw_items: &built.draw_items,
            skinned_draws: &built.skinned_draws,
            bone_matrices: &built.bone_matrices,
            ribbon_vertices: &built.ribbon_vertices,
            point_lights: &built.point_lights,
            particles: &built.particles,
            foliage_mesh: Some(assets.grass_mesh),
            debug_lines: built.debug_lines.as_ref(),
        };
        let restored = renderer.render_frame_to_rgba8(&input)?;
        let receipt = renderer.foliage_frame_receipt();
        assert_eq!(receipt.scene_instances, assets.sanctuary_grass.len());
        assert_eq!(receipt.shadow_draws, 2);
        renderer.update_foliage_instances(&assets.sanctuary_grass);
        assert_eq!(
            renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice()
            )?,
            restored
        );
        assert_eq!(authored_hash(&assets.sanctuary_grass), original_authored);
        eprintln!("sanctuary exact restored rows={:?}", receipt);
        state.vista_grass_cover = false;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        assert!(!state.clipmap.grass_cover());
        assert_eq!(
            super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
            0
        );
        assert_eq!(
            super::foliage_mesh(&state, &assets),
            Some(assets.grass_mesh)
        );
        state.vista_grass_blades = false;
        let disabled = super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
        assert_eq!(disabled, 0);
        assert_eq!(renderer.foliage_batch_usage().rows, 0);
        assert!(super::foliage_batch(&state, &assets).is_none());
        assert_eq!(
            super::foliage_mesh(&state, &assets),
            Some(assets.grass_mesh)
        );
        let stationary = super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
        assert_eq!(stationary, 0);
        eprintln!(
            "historical explicit cover+vista off retained authored, clear={disabled}B stationary={stationary}B usage={:?}",
            renderer.foliage_batch_usage()
        );
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn vista_grass_frustum_keeps_every_rendered_pixel() -> EngineResult<()> {
        let (width, height) = (960, 540);
        let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.setup_world_vista_shot();
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(true);
        super::configure_vista_rendering(&mut renderer, &state)?;
        state.refresh_distant_forest(true);
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
        let root = state
            .vista_grass
            .rows()
            .first()
            .ok_or_else(|| EngineError::Internal("empty vista grass fixture".into()))?
            .position
            .as_dvec3()
            + state.render_origin;
        let high = (state.camera_world_pos, state.camera_world_target);
        let low = (
            root + pp_base::DVec3::new(0.0, 1.6, 2.0),
            root + pp_base::DVec3::new(0.0, 0.35, -6.0),
        );
        let cases = [
            ("high", high, 56.0, (width, height), false, false),
            ("low", low, 56.0, (width, height), false, false),
            ("narrow", low, 30.0, (640, 360), false, false),
            (
                "wide",
                (low.0, root + pp_base::DVec3::new(8.0, 0.5, 0.0)),
                95.0,
                (641, 479),
                false,
                false,
            ),
            (
                "near",
                (
                    root + pp_base::DVec3::new(0.0, 0.2, 0.05),
                    root + pp_base::DVec3::new(0.0, 0.25, -5.0),
                ),
                75.0,
                (640, 360),
                false,
                false,
            ),
            ("rebased-forward", low, 50.0, (640, 360), true, true),
        ];
        for (i, (label, (eye, target), fov, (w, h), rebase, forward)) in
            cases.into_iter().enumerate()
        {
            state.camera_world_pos = eye;
            state.camera_world_target = target;
            state.fov_y_rad = f32::to_radians(fov);
            if rebase {
                state.render_origin += pp_base::DVec3::new(512.0, 0.0, -512.0);
            }
            state.camera_pos = (eye - state.render_origin).as_vec3();
            state.camera_target = (target - state.render_origin).as_vec3();
            state.refresh_clipmap([eye.x, eye.z], true)?;
            super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
            renderer.resize(w, h);
            super::configure_vista_rendering(&mut renderer, &state)?;
            if forward {
                renderer.set_depth_mode(pp_render::SceneDepthMode::ForwardFinite);
            }
            state.vista_grass_selection.reference = true;
            let ref_upload = super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
            let all_rows = state.vista_grass.rows().to_vec();
            let mut built = build_scene_frame(&state, &assets, w as f32 / h as f32);
            built.lighting.time_sec = i as f32 * 13.7;
            // Four overlapping dynamic interactors, with nontrivial phases.
            let source = (root - state.render_origin).as_vec3();
            built.lighting.interactor_count = 4;
            for (idx, interactor) in built.lighting.interactors.iter_mut().enumerate() {
                *interactor = [
                    source.x + (idx as f32 - 1.5) * 0.3,
                    source.y,
                    source.z + 0.5,
                    2.8,
                ];
            }
            let input = SceneFrameInput {
                camera: built.camera,
                lighting: built.lighting,
                draw_items: &built.draw_items,
                skinned_draws: &built.skinned_draws,
                bone_matrices: &built.bone_matrices,
                ribbon_vertices: &built.ribbon_vertices,
                point_lights: &built.point_lights,
                particles: &built.particles,
                foliage_mesh: super::foliage_mesh(&state, &assets),
                debug_lines: built.debug_lines.as_ref(),
            };
            let _ = renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let start = Instant::now();
            let reference = renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let ref_ms = start.elapsed().as_secs_f64() * 1000.0;
            let reference_receipt = renderer.foliage_frame_receipt();
            assert_eq!(reference_receipt.scene_instances, all_rows.len());
            state.vista_grass_selection.reference = false;
            let upload = super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
            let counts = state.vista_grass_selection.summary();
            assert_eq!(state.vista_grass.rows(), all_rows);
            let _ = renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let start = Instant::now();
            let filtered = renderer.render_frame_to_rgba8_with_foliage_batches(
                &input,
                super::foliage_batch(&state, &assets).as_slice(),
            )?;
            let filtered_ms = start.elapsed().as_secs_f64() * 1000.0;
            let receipt = renderer.foliage_frame_receipt();
            assert_eq!(
                reference, filtered,
                "{label}: conservative foliage changed visible pixels"
            );
            assert_eq!(receipt.scene_instances, counts.1);
            assert_eq!(receipt.shadow_draws, 0);
            assert_eq!(receipt.scene_draws, usize::from(counts.1 > 0));
            assert_eq!(
                super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?,
                0
            );
            assert_eq!(state.vista_grass_selection.tests, 0);
            if label == "high" {
                assert_eq!(
                    counts.1, 0,
                    "high rows remain potentially visible; need diagnose rather than assume subpixel"
                );
            }
            if label == "low" {
                assert!(counts.1 > 0 && counts.1 < counts.0);
            }
            eprintln!(
                "grass frustum {label} considered={} selected={} excluded={} tests={} CPU={}us upload={ref_upload}->{upload}B submitted tris {}->{} commands {}->{}; exact {} pixels; warmed readback {ref_ms:.2}->{filtered_ms:.2}ms; steady tests/writes=0",
                counts.0,
                counts.1,
                counts.2,
                counts.3,
                counts.4,
                counts.0 * assets.vista_grass_triangles,
                counts.1 * assets.vista_grass_triangles,
                reference_receipt.scene_draws,
                receipt.scene_draws,
                w * h
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_EVIDENCE_DIR") {
                GpuSceneRenderer::save_rgba8_png(
                    std::path::PathBuf::from(dir).join(format!("vista-grass-frustum-{label}.png")),
                    w,
                    h,
                    &filtered,
                )?;
            }
        }
        // A custom foliage program's displacement is unknown, and users
        // retaining shadows must not lose off-camera casters.
        let custom = format!(
            "{}\n// independent edited shader",
            pp_render::SceneShader::Foliage.builtin_source()
        );
        renderer.reload_shader(pp_render::SceneShader::Foliage, &custom)?;
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
        assert_eq!(
            state.vista_grass_selection.selected.len(),
            state.vista_grass.rows().len()
        );
        renderer.reload_shader(
            pp_render::SceneShader::Foliage,
            pp_render::SceneShader::Foliage.builtin_source(),
        )?;
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
        assert!(state.vista_grass_selection.excluded > 0);
        let camera = super::renderer_bridge::scene_camera(&state);
        renderer.set_foliage_shadows(true);
        let view = renderer.foliage_cull_view(assets.vista_grass_mesh, camera);
        assert_eq!(view, pp_render::FoliageCullView::default());
        state.vista_grass_blades = false;
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
        assert_eq!(state.vista_grass_selection.summary(), (0, 0, 0, 0, 0));
        assert!(super::foliage_mesh(&state, &assets).is_none());
        state.vista_grass_blades = true;
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, false)?;
        assert!(state.vista_grass_selection.excluded > 0);
        eprintln!("grass shader reload/shadow fail-open and disable/re-enable selection verified");
        Ok(())
    }

    #[cfg(test)]
    #[test]
    fn vista_meadow_shape_quality_at_equal_root_population() -> EngineResult<()> {
        let (w, h) = (960_u32, 540_u32);
        let mut renderer = GpuSceneRenderer::new_headless(w, h)?;
        let terrain = build_ashen_terrain()?;
        let assets = build_and_upload_world(&mut renderer, &terrain)?;
        let mut state = AshenGameState::new_with_colliders(
            terrain,
            assets.obstacles.clone(),
            assets.parapet_colliders.clone(),
            false,
            assets.grass_count,
        )?;
        state.populate_editor_props(&assets.editable_templates)?;
        state.setup_world_vista_shot();
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        renderer.set_static_batching(true);
        super::configure_vista_rendering(&mut renderer, &state)?;
        state.refresh_distant_forest(true);
        state.vista_grass_selection.reference = true;
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
        let root = state
            .vista_grass
            .rows()
            .first()
            .ok_or_else(|| EngineError::Internal("empty meadow".into()))?
            .position
            .as_dvec3()
            + state.render_origin;
        state.camera_world_pos = root + pp_base::DVec3::new(0.0, 1.6, 2.0);
        state.camera_world_target = root + pp_base::DVec3::new(0.0, 0.35, -6.0);
        state.camera_pos = (state.camera_world_pos - state.render_origin).as_vec3();
        state.camera_target = (state.camera_world_target - state.render_origin).as_vec3();
        state.refresh_clipmap([state.camera_world_pos.x, state.camera_world_pos.z], true)?;
        super::upload_clipmap_batch(&mut state, &mut renderer, &assets)?;
        super::refresh_vista_grass(&mut state, &mut renderer, &assets, true)?;
        let rows = state.vista_grass.rows().to_vec();
        let blade = pp_render::build_grass_blade_mesh();
        let mut old = pp_render::MeshData::new();
        for i in 0..3 {
            old.append_transformed(
                &blade,
                pp_base::Mat4::from_rotation_y(i as f32 * core::f32::consts::TAU / 3.0)
                    * pp_base::Mat4::from_scale(pp_base::Vec3::new(2.0, 1.0, 1.0)),
                None,
                None,
            );
        }
        let usage = renderer.resource_usage();
        let old_handle = renderer.upload_mesh(&old)?;
        let with_old = renderer.resource_usage();
        let candidate = pp_render::build_grass_tuft_mesh();
        let candidate_handle = renderer.upload_mesh(&candidate)?;
        let with_both = renderer.resource_usage();
        let old_bytes = with_old.mesh_bytes - usage.mesh_bytes;
        let new_bytes = with_both.mesh_bytes - with_old.mesh_bytes;
        renderer.release_mesh(candidate_handle)?;
        assert_eq!(renderer.resource_usage(), with_old);
        assert!(new_bytes < old_bytes);
        assert_eq!(old.indices.len() / 3, 36);
        assert_eq!(assets.vista_grass_triangles, 30);
        eprintln!(
            "meadow actual tracked shared mesh buffers old/new {old_bytes}/{new_bytes}B, one production tuft allocation; diagnostic second mesh released"
        );
        for azimuth in [0.0_f64, -60.0, 60.0] {
            let (s, c) = azimuth.to_radians().sin_cos();
            state.camera_world_pos = root + pp_base::DVec3::new(s * 2.0, 1.6, c * 2.0);
            state.camera_world_target = root + pp_base::DVec3::new(-s * 6.0, 0.35, -c * 6.0);
            state.camera_pos = (state.camera_world_pos - state.render_origin).as_vec3();
            state.camera_target = (state.camera_world_target - state.render_origin).as_vec3();
            super::configure_vista_rendering(&mut renderer, &state)?;
            let built = build_scene_frame(&state, &assets, w as f32 / h as f32);
            let render = |renderer: &mut GpuSceneRenderer, mesh: Option<pp_render::GpuMeshId>| {
                let draw = mesh.map(|mesh| pp_render::FoliageBatchDraw {
                    batch: state.vista_grass_batch.expect("meadow row slot"),
                    mesh,
                    casts_shadows: false,
                });
                renderer.render_frame_to_rgba8_with_foliage_batches(
                    &SceneFrameInput {
                        camera: built.camera,
                        lighting: built.lighting,
                        draw_items: &built.draw_items,
                        skinned_draws: &built.skinned_draws,
                        bone_matrices: &built.bone_matrices,
                        ribbon_vertices: &built.ribbon_vertices,
                        point_lights: &built.point_lights,
                        particles: &built.particles,
                        foliage_mesh: None,
                        debug_lines: built.debug_lines.as_ref(),
                    },
                    draw.as_slice(),
                )
            };
            let cover = render(&mut renderer, None)?;
            let _ = render(&mut renderer, Some(old_handle))?;
            let started = Instant::now();
            let before = render(&mut renderer, Some(old_handle))?;
            let old_read_ms = started.elapsed().as_secs_f64() * 1000.0;
            let old_receipt = renderer.foliage_frame_receipt();
            let _ = render(&mut renderer, Some(assets.vista_grass_mesh))?;
            let started = Instant::now();
            let after = render(&mut renderer, Some(assets.vista_grass_mesh))?;
            let new_read_ms = started.elapsed().as_secs_f64() * 1000.0;
            let new_receipt = renderer.foliage_frame_receipt();
            assert_eq!(old_receipt, new_receipt);
            assert_eq!(new_receipt.scene_instances, rows.len());
            assert_eq!(new_receipt.scene_draws, 1);
            assert_eq!(new_receipt.shadow_draws, 0);
            assert_eq!(state.vista_grass.rows(), rows);
            let mask = |image: &[u8]| {
                cover
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(image.as_chunks::<4>().0)
                    .map(|(a, b)| a != b)
                    .collect::<Vec<_>>()
            };
            let a = mask(&before);
            let b = mask(&after);
            // Define fixed near/mid world-space distance bands by intersecting
            // view rays with the horizontal plane through the chosen root.
            // This is a diagnostic ROI proxy, not recovered per-pixel depth.
            let inv = (built
                .camera
                .proj_matrix_for_depth(w as f32 / h as f32, renderer.depth_mode())
                * built.camera.view_matrix())
            .inverse();
            let eye = built.camera.position;
            let plane_y = (root - state.render_origin).y as f32;
            let mut totals = [[0_usize; 7]; 2];
            let mut tile_a = std::collections::BTreeSet::new();
            let mut tile_b = std::collections::BTreeSet::new();
            for y in 0..h {
                for x in 0..w {
                    let q = inv
                        * pp_base::Vec4::new(
                            2.0 * (x as f32 + 0.5) / w as f32 - 1.0,
                            1.0 - 2.0 * (y as f32 + 0.5) / h as f32,
                            1.0,
                            1.0,
                        );
                    let ray = q.truncate() / q.w - eye;
                    if ray.y >= -1e-6 {
                        continue;
                    }
                    let t = (plane_y - eye.y) / ray.y;
                    if !t.is_finite() || t <= 0.0 {
                        continue;
                    }
                    let horizontal = (ray.x * t).hypot(ray.z * t);
                    let band = if horizontal <= 6.0 {
                        0
                    } else if horizontal <= 25.0 {
                        1
                    } else {
                        continue;
                    };
                    let idx = (y * w + x) as usize;
                    let stats = &mut totals[band];
                    stats[0] += 1;
                    stats[1] += usize::from(a[idx]);
                    stats[2] += usize::from(b[idx]);
                    stats[3] += usize::from(a[idx] && b[idx]);
                    stats[4] += usize::from(a[idx] || b[idx]);
                    if x + 1 < w {
                        stats[5] += usize::from(a[idx] != a[idx + 1]);
                        stats[6] += usize::from(b[idx] != b[idx + 1]);
                    }
                    if a[idx] {
                        tile_a.insert((band, x / 16, y / 16));
                    }
                    if b[idx] {
                        tile_b.insert((band, x / 16, y / 16));
                    }
                }
            }
            eprintln!(
                "meadow azimuth {azimuth:+.0}: near/mid [ROI, old-mask, new-mask, intersection, union, old-xedge, new-xedge]={totals:?}; occupied 16px tiles old/new={}/{}; all rows={} draw1 triangles {}->{} logical bytes={} unchanged",
                tile_a.len(),
                tile_b.len(),
                rows.len(),
                rows.len() * 36,
                rows.len() * 30,
                rows.len() * 48
            );
            // Chosen shape keeps the approximate ROI coverage near parity;
            // this fixture gate is not a world-wide density/quality guarantee.
            assert!(totals.iter().all(|r| r[1] > 0 && r[2] * 10 >= r[1] * 9));
            assert!(tile_b.len() * 100 >= tile_a.len() * 95);
            assert_ne!(before, after);
            eprintln!(
                "meadow azimuth {azimuth:+.0}: single warmed readback old/new {old_read_ms:.2}/{new_read_ms:.2}ms (not GPU time)"
            );
            if let Some(dir) = std::env::var_os("PLAYPILOT_GRASS_EVIDENCE_DIR") {
                let path = std::path::PathBuf::from(dir);
                for (name, image) in [("cover", &cover), ("old", &before), ("new", &after)] {
                    GpuSceneRenderer::save_rgba8_png(
                        path.join(format!("meadow-{azimuth:+.0}-{name}.png")),
                        w,
                        h,
                        image,
                    )?;
                }
            }
        }
        renderer.release_mesh(old_handle)?;
        assert_eq!(renderer.resource_usage(), usage);
        Ok(())
    }

    fn compose_egui_overlay(
        renderer: &GpuSceneRenderer,
        overlay: &mut EguiOverlayRenderer,
        width: u32,
        height: u32,
        scene_rgba: &[u8],
        hud: &pp_editor::GameHudFrame,
        state: &mut AshenGameState,
    ) -> EngineResult<Vec<u8>> {
        let device = renderer.device();
        let queue = renderer.queue();
        let format = renderer.surface_format();

        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ashen-compose-target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            scene_rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ashen-compose-encoder"),
        });
        let _ = overlay.render_offscreen(
            device,
            queue,
            &mut encoder,
            &view,
            (width, height),
            hud,
            &mut state.studio,
            &state.profiler,
            &state.graph_inspector,
            &state.hot_reload,
        );

        let unpadded_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let readback_size = u64::from(padded_row) * u64::from(height);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ashen-compose-readback"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .map_err(|_| EngineError::Internal("overlay readback channel closed".into()))?
            .map_err(|err| EngineError::Internal(format!("overlay readback map failed: {err}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|err| EngineError::Internal(format!("overlay readback view failed: {err}")))?;
        let mut out = Vec::with_capacity((unpadded_row * height) as usize);
        for row in 0..height as usize {
            let start = row * padded_row as usize;
            out.extend_from_slice(&mapped[start..start + unpadded_row as usize]);
        }
        drop(mapped);
        readback.unmap();
        Ok(out)
    }

    /// Launches the live interactive 1280x720 window titled `"PlayPilot: Ashen Gate"`.
    pub fn run_live_demo() -> EngineResult<()> {
        let event_loop = EventLoop::new()
            .map_err(|err| EngineError::Internal(format!("failed to create event loop: {err}")))?;
        let mut app = AshenApp::default();
        event_loop
            .run_app(&mut app)
            .map_err(|err| EngineError::Internal(format!("event loop exited with error: {err}")))?;
        if let Some(err) = app.fatal_error {
            return Err(err);
        }
        Ok(())
    }

    struct LiveRuntime {
        window: Arc<Window>,
        renderer: GpuSceneRenderer,
        overlay: EguiOverlayRenderer,
        assets: AshenWorldAssets,
        state: AshenGameState,
        input_state: WindowInputState,
        pending_edges: LiveFrameInput,
        last_cursor_px: [f32; 2],
        last_frame: Instant,
        avg_frame_ms: f32,
    }

    #[derive(Default)]
    struct AshenApp {
        runtime: Option<LiveRuntime>,
        fatal_error: Option<EngineError>,
    }

    impl AshenApp {
        fn set_cursor_grabbed(window: &Window, grabbed: bool) {
            if grabbed {
                let locked = window.set_cursor_grab(CursorGrabMode::Locked);
                if locked.is_err() {
                    let _ = window.set_cursor_grab(CursorGrabMode::Confined);
                }
                window.set_cursor_visible(false);
            } else {
                let _ = window.set_cursor_grab(CursorGrabMode::None);
                window.set_cursor_visible(true);
            }
        }
    }

    impl ApplicationHandler for AshenApp {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.runtime.is_some() {
                return;
            }
            let attrs = Window::default_attributes()
                .with_title("PlayPilot: Ashen Gate")
                .with_inner_size(LogicalSize::new(1280.0_f64, 720.0_f64));
            let window = match event_loop.create_window(attrs) {
                Ok(w) => Arc::new(w),
                Err(err) => {
                    self.fatal_error = Some(EngineError::Internal(format!(
                        "failed to create demo window: {err}"
                    )));
                    event_loop.exit();
                    return;
                }
            };
            let size = window.inner_size();
            let width = size.width.max(1);
            let height = size.height.max(1);

            let mut renderer =
                match GpuSceneRenderer::new_for_window(Arc::clone(&window), width, height) {
                    Ok(r) => r,
                    Err(err) => {
                        self.fatal_error = Some(err);
                        event_loop.exit();
                        return;
                    }
                };
            let overlay =
                EguiOverlayRenderer::new(renderer.device(), renderer.surface_format(), &window);
            let terrain = match build_ashen_terrain() {
                Ok(t) => t,
                Err(err) => {
                    self.fatal_error = Some(err);
                    event_loop.exit();
                    return;
                }
            };
            let assets = match build_and_upload_world(&mut renderer, &terrain) {
                Ok(a) => a,
                Err(err) => {
                    self.fatal_error = Some(err);
                    event_loop.exit();
                    return;
                }
            };
            let mut state = match AshenGameState::new_with_colliders(
                terrain,
                assets.obstacles.clone(),
                assets.parapet_colliders.clone(),
                true,
                assets.grass_count,
            ) {
                Ok(s) => s,
                Err(err) => {
                    self.fatal_error = Some(err);
                    event_loop.exit();
                    return;
                }
            };
            if let Err(err) = state.populate_editor_props(&assets.editable_templates) {
                self.fatal_error = Some(err);
                event_loop.exit();
                return;
            }
            state.studio.render_adapter = renderer.adapter_name().to_owned();
            state.setup_overview_shot();
            state.hide_boss_bar_override = false;
            state.prompt_text = None;
            state.particles.clear();
            state.camera_rig.yaw = core::f32::consts::PI;
            state.camera_rig.pitch = -0.14;
            state.camera_rig.desired_distance = 5.4;
            state.camera_rig.current_distance = 5.4;

            let mut input_state = WindowInputState::new();
            input_state.cursor_grabbed = true;
            Self::set_cursor_grabbed(&window, true);

            self.runtime = Some(LiveRuntime {
                window,
                renderer,
                overlay,
                assets,
                state,
                input_state,
                pending_edges: LiveFrameInput::default(),
                last_cursor_px: [640.0, 360.0],
                last_frame: Instant::now(),
                avg_frame_ms: 16.6,
            });
        }

        fn device_event(
            &mut self,
            _event_loop: &ActiveEventLoop,
            _id: DeviceId,
            event: DeviceEvent,
        ) {
            let Some(rt) = &mut self.runtime else {
                return;
            };
            if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
                && rt.input_state.cursor_grabbed
                && !rt.state.studio.visible
            {
                rt.input_state.on_mouse_motion(dx, dy);
            }
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            _window_id: WindowId,
            event: WindowEvent,
        ) {
            let Some(rt) = &mut self.runtime else {
                return;
            };
            let consumed = rt.overlay.on_window_event(&rt.window, &event);
            match event {
                WindowEvent::CloseRequested => {
                    event_loop.exit();
                }
                WindowEvent::Resized(new_size) => {
                    rt.renderer
                        .resize(new_size.width.max(1), new_size.height.max(1));
                }
                WindowEvent::CursorMoved { position, .. } => {
                    rt.last_cursor_px = [position.x as f32, position.y as f32];
                }
                WindowEvent::KeyboardInput { event: key_ev, .. } => {
                    let pressed = key_ev.state == ElementState::Pressed;
                    if let PhysicalKey::Code(code) = key_ev.physical_key {
                        if pressed && !key_ev.repeat {
                            let ctrl_down = rt.input_state.is_key_down("LCTRL")
                                || rt.input_state.is_key_down("RCTRL");
                            match code {
                                KeyCode::Escape => {
                                    if rt.state.world_atlas_open {
                                        rt.state.world_atlas_open = false;
                                        rt.input_state.cursor_grabbed = true;
                                        Self::set_cursor_grabbed(&rt.window, true);
                                    } else if rt.state.studio.visible {
                                        rt.state.studio.visible = false;
                                        rt.input_state.cursor_grabbed = true;
                                        Self::set_cursor_grabbed(&rt.window, true);
                                    } else {
                                        event_loop.exit();
                                    }
                                    return;
                                }
                                KeyCode::Tab => {
                                    let next_grab = !rt.input_state.cursor_grabbed;
                                    rt.input_state.cursor_grabbed = next_grab;
                                    Self::set_cursor_grabbed(&rt.window, next_grab);
                                }
                                KeyCode::F1 => {
                                    let show = !rt.state.studio.visible;
                                    rt.state.studio.visible = show;
                                    rt.input_state.cursor_grabbed = !show;
                                    Self::set_cursor_grabbed(&rt.window, !show);
                                }
                                KeyCode::F2 => rt.pending_edges.hot_reload_pressed = true,
                                KeyCode::F3 => rt.pending_edges.cycle_mood_pressed = true,
                                KeyCode::F5 => rt.pending_edges.toggle_debug_pressed = true,
                                KeyCode::F6 => rt.pending_edges.save_pressed = true,
                                KeyCode::F9 => rt.pending_edges.load_pressed = true,
                                KeyCode::KeyH => {
                                    rt.state.show_controls_hint = !rt.state.show_controls_hint;
                                }
                                KeyCode::Digit1 => {
                                    rt.pending_edges.swap_weapon_slot =
                                        Some(WeaponKind::LongswordShield);
                                }
                                KeyCode::Digit2 => {
                                    rt.pending_edges.swap_weapon_slot =
                                        Some(WeaponKind::ColossalGreatsword);
                                }
                                KeyCode::Digit3 => {
                                    rt.pending_edges.swap_weapon_slot =
                                        Some(WeaponKind::TwinDaggers);
                                }
                                KeyCode::KeyF => rt.pending_edges.skill_pressed = true,
                                KeyCode::KeyZ if ctrl_down => {
                                    rt.pending_edges.undo_pressed = true;
                                }
                                KeyCode::KeyY if ctrl_down => {
                                    rt.pending_edges.redo_pressed = true;
                                }
                                KeyCode::Space => rt.pending_edges.roll_pressed = true,
                                KeyCode::KeyC => rt.pending_edges.parry_pressed = true,
                                KeyCode::KeyR => rt.pending_edges.heal_pressed = true,
                                KeyCode::KeyE => rt.pending_edges.interact_pressed = true,
                                KeyCode::KeyQ => rt.pending_edges.lock_on_pressed = true,
                                KeyCode::KeyM => {
                                    let open = !rt.state.world_atlas_open;
                                    rt.state.world_atlas_open = open;
                                    rt.input_state.cursor_grabbed = !open;
                                    Self::set_cursor_grabbed(&rt.window, !open);
                                }
                                KeyCode::KeyX => rt.pending_edges.cycle_travel_mode_pressed = true,
                                KeyCode::KeyT => rt.pending_edges.toggle_auto_tour_pressed = true,
                                KeyCode::KeyG => rt.pending_edges.cycle_grace_pressed = true,
                                _ => {}
                            }
                        }
                        if !consumed || !pressed {
                            rt.input_state.on_key_event(code, pressed);
                        }
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    let pressed = state == ElementState::Pressed;
                    if !consumed || !pressed {
                        rt.input_state.on_mouse_button(button, pressed);
                    }
                    if !consumed && pressed {
                        match button {
                            winit::event::MouseButton::Left => {
                                if rt.state.studio.visible && rt.state.studio.picking_enabled {
                                    let (w, h) = rt.renderer.size();
                                    let u =
                                        (rt.last_cursor_px[0] / w.max(1) as f32).clamp(0.0, 1.0);
                                    let v =
                                        (rt.last_cursor_px[1] / h.max(1) as f32).clamp(0.0, 1.0);
                                    rt.state
                                        .pick_editor_entity([u, v], w as f32 / h.max(1) as f32);
                                } else if rt.input_state.is_key_down("LSHIFT")
                                    || rt.input_state.is_key_down("RSHIFT")
                                {
                                    rt.pending_edges.heavy_attack_pressed = true;
                                } else {
                                    rt.pending_edges.light_attack_pressed = true;
                                }
                            }
                            winit::event::MouseButton::Right => {
                                rt.pending_edges.heavy_attack_pressed = true;
                            }
                            winit::event::MouseButton::Middle => {
                                rt.pending_edges.lock_on_pressed = true;
                            }
                            _ => {}
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    // Retry any previously failed GPU batch before advancing simulation.
                    if let Err(err) =
                        super::upload_clipmap_batch(&mut rt.state, &mut rt.renderer, &rt.assets)
                    {
                        eprintln!("clipmap upload retry failed: {err}");
                        rt.window.request_redraw();
                        return;
                    }
                    let now = Instant::now();
                    let dt = now
                        .duration_since(rt.last_frame)
                        .as_secs_f32()
                        .clamp(0.0, 0.1);
                    rt.last_frame = now;
                    let frame_ms = (dt * 1000.0).clamp(0.1, 100.0);
                    rt.avg_frame_ms = rt.avg_frame_ms * 0.90 + frame_ms * 0.10;

                    let mut frame_input = std::mem::take(&mut rt.pending_edges);
                    let fwd = f32::from(
                        rt.input_state.is_key_down("W") || rt.input_state.is_key_down("UP"),
                    ) - f32::from(
                        rt.input_state.is_key_down("S") || rt.input_state.is_key_down("DOWN"),
                    );
                    let right = f32::from(
                        rt.input_state.is_key_down("D") || rt.input_state.is_key_down("RIGHT"),
                    ) - f32::from(
                        rt.input_state.is_key_down("A") || rt.input_state.is_key_down("LEFT"),
                    );
                    frame_input.move_x = right;
                    frame_input.move_z = fwd;
                    frame_input.sprint = rt.input_state.is_key_down("LSHIFT")
                        || rt.input_state.is_key_down("RSHIFT");
                    frame_input.block_held = rt.input_state.is_key_down("V")
                        || rt.input_state.is_key_down("LCTRL")
                        || rt.input_state.is_key_down("RCTRL");
                    frame_input.ascend_held = rt.input_state.is_key_down("SPACE");
                    frame_input.descend_held = rt.input_state.is_key_down("V")
                        || rt.input_state.is_key_down("LCTRL")
                        || rt.input_state.is_key_down("RCTRL");
                    frame_input.lmb_held = rt.input_state.is_key_down("MouseLeft");
                    let [mdx, mdy] = rt.input_state.take_mouse_delta();
                    frame_input.mouse_dx = mdx;
                    frame_input.mouse_dy = mdy;

                    rt.state.update_frame(dt, &frame_input, rt.avg_frame_ms);

                    if rt.state.terrain_dirty {
                        if let Ok(mesh) = rebuild_terrain_mesh(&rt.state.terrain) {
                            let _ = rt.renderer.replace_mesh(rt.assets.terrain_mesh, &mesh);
                        }
                        rt.state.terrain_dirty = false;
                    }
                    if let Err(err) =
                        super::upload_clipmap_batch(&mut rt.state, &mut rt.renderer, &rt.assets)
                    {
                        eprintln!("clipmap upload failed; retaining pending batch: {err}");
                        rt.window.request_redraw();
                        return;
                    }

                    rt.state.refresh_distant_forest(false);
                    let (w, h) = rt.renderer.size();
                    let scale = rt.window.scale_factor() as f32;
                    let built =
                        build_scene_frame(&rt.state, &rt.assets, w as f32 / h.max(1) as f32);
                    rt.state.studio.draw_count = built.draw_items.len() + built.skinned_draws.len();

                    rt.renderer
                        .set_static_batching(rt.state.open_world_vista_mode);
                    if let Err(err) = super::configure_vista_rendering(&mut rt.renderer, &rt.state)
                    {
                        eprintln!("vista atmosphere configuration failed: {err}");
                        rt.window.request_redraw();
                        return;
                    }
                    if let Err(err) = super::refresh_grass_with_patch(
                        &mut rt.state,
                        &mut rt.renderer,
                        &rt.assets,
                        false,
                    ) {
                        eprintln!("foliage publication failed: {err}");
                        rt.window.request_redraw();
                        return;
                    }
                    let supplemental = super::live_foliage_batches(&rt.state, &rt.assets);
                    let scene_input = SceneFrameInput {
                        camera: built.camera,
                        lighting: built.lighting,
                        draw_items: &built.draw_items,
                        skinned_draws: &built.skinned_draws,
                        bone_matrices: &built.bone_matrices,
                        ribbon_vertices: &built.ribbon_vertices,
                        point_lights: &built.point_lights,
                        particles: &built.particles,
                        foliage_mesh: super::foliage_mesh(&rt.state, &rt.assets),
                        debug_lines: built.debug_lines.as_ref(),
                    };

                    let overlay = &mut rt.overlay;
                    let window = &rt.window;
                    let state = &mut rt.state;
                    let hud = &built.hud;
                    let mut actions = pp_editor::StudioPanelActions::default();
                    let render_res = rt.renderer.render_frame_to_surface_with_foliage_batches(
                        &scene_input,
                        supplemental.as_slice(),
                        |device, queue, encoder, view| {
                            actions = overlay.render(
                                device,
                                queue,
                                encoder,
                                view,
                                window,
                                (w, h, scale),
                                hud,
                                &mut state.studio,
                                &state.profiler,
                                &state.graph_inspector,
                                &state.hot_reload,
                            );
                        },
                    );
                    if let Err(err) = render_res {
                        eprintln!("render error: {err}");
                    }
                    let was_atlas_open = rt.state.world_atlas_open;
                    rt.state.apply_studio_actions(&actions);
                    if was_atlas_open && !rt.state.world_atlas_open && !rt.state.studio.visible {
                        rt.input_state.cursor_grabbed = true;
                        Self::set_cursor_grabbed(&rt.window, true);
                    }
                }
                _ => {}
            }
        }

        fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
            if let Some(rt) = &self.runtime {
                rt.window.request_redraw();
            }
        }
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
pub use native_runner::{DemoShot, render_demo_screenshot, run_bench_frames, run_live_demo};

#[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
mod web_runner {
    use std::sync::Arc;

    use pp_base::EngineResult;
    use pp_editor::EguiOverlayRenderer;
    use pp_io::WindowInputState;
    use pp_render::{GpuSceneRenderer, SceneFrameInput};
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::wasm_bindgen;
    use web_time::Instant;
    use winit::application::ApplicationHandler;
    use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
    use winit::keyboard::{KeyCode, PhysicalKey};
    use winit::platform::web::{EventLoopExtWebSys, WindowAttributesExtWebSys};
    use winit::window::{CursorGrabMode, Window, WindowId};

    use super::combat_live::{AshenGameState, LiveFrameInput};
    use super::renderer_bridge::build_scene_frame;
    use super::systems::WeaponKind;
    use super::world_builder::{
        AshenWorldAssets, build_and_upload_world, build_ashen_terrain, rebuild_terrain_mesh,
    };

    enum WebEvent {
        RendererReady(EngineResult<GpuSceneRenderer>),
    }

    fn web_launch_editor_mode() -> bool {
        web_sys::window()
            .and_then(|win| win.location().search().ok())
            .is_some_and(|search| {
                search
                    .trim_start_matches('?')
                    .split('&')
                    .any(|pair| pair == "mode=editor")
            })
    }

    struct WebRuntime {
        window: Arc<Window>,
        renderer: GpuSceneRenderer,
        overlay: EguiOverlayRenderer,
        assets: AshenWorldAssets,
        state: AshenGameState,
        input_state: WindowInputState,
        pending_edges: LiveFrameInput,
        last_cursor_px: [f32; 2],
        last_frame: Instant,
        avg_frame_ms: f32,
        audio_unlocked: bool,
    }

    struct WebAshenApp {
        proxy: EventLoopProxy<WebEvent>,
        window: Option<Arc<Window>>,
        runtime: Option<WebRuntime>,
        init_started: bool,
    }

    impl WebAshenApp {
        fn new(proxy: EventLoopProxy<WebEvent>) -> Self {
            Self {
                proxy,
                window: None,
                runtime: None,
                init_started: false,
            }
        }

        fn set_cursor_grabbed(window: &Window, grabbed: bool) {
            if grabbed {
                let locked = window.set_cursor_grab(CursorGrabMode::Locked);
                if locked.is_err() {
                    let _ = window.set_cursor_grab(CursorGrabMode::Confined);
                }
                window.set_cursor_visible(false);
            } else {
                let _ = window.set_cursor_grab(CursorGrabMode::None);
                window.set_cursor_visible(true);
            }
        }
    }

    impl ApplicationHandler<WebEvent> for WebAshenApp {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.init_started {
                return;
            }
            self.init_started = true;
            set_status("Acquiring WebGPU canvas...", false);

            let Some(web_win) = web_sys::window() else {
                set_status("Browser window object is unavailable.", true);
                return;
            };
            let Some(doc) = web_win.document() else {
                set_status("Browser document object is unavailable.", true);
                return;
            };
            let canvas = doc
                .get_element_by_id("playpilot-canvas")
                .and_then(|el| el.dyn_into::<web_sys::HtmlCanvasElement>().ok());
            let Some(canvas) = canvas else {
                set_status("Missing <canvas id=\"playpilot-canvas\"> element.", true);
                return;
            };

            let dpr = web_win.device_pixel_ratio().clamp(1.0, 1.5);
            let css_w = web_win
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(1280.0)
                .max(1.0);
            let css_h = web_win
                .inner_height()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(720.0)
                .max(1.0);
            let width = (css_w * dpr).round().max(1.0) as u32;
            let height = (css_h * dpr).round().max(1.0) as u32;
            canvas.set_width(width);
            canvas.set_height(height);

            let attrs = Window::default_attributes()
                .with_title("PlayPilot: Ashen Gate")
                .with_canvas(Some(canvas));
            let window = match event_loop.create_window(attrs) {
                Ok(w) => Arc::new(w),
                Err(err) => {
                    set_status(&format!("Failed to attach winit window: {err}"), true);
                    return;
                }
            };
            self.window = Some(Arc::clone(&window));

            set_status("Initializing WebGPU adapter and device...", false);
            let proxy = self.proxy.clone();
            let init_window = Arc::clone(&window);
            wasm_bindgen_futures::spawn_local(async move {
                let res = GpuSceneRenderer::new_for_window_async(init_window, width, height).await;
                let _ = proxy.send_event(WebEvent::RendererReady(res));
            });
        }

        fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: WebEvent) {
            let WebEvent::RendererReady(result) = event;
            let Some(window) = self.window.as_ref().map(Arc::clone) else {
                set_status("Window lost during WebGPU initialization.", true);
                return;
            };
            let mut renderer = match result {
                Ok(r) => r,
                Err(err) => {
                    set_status(
                        &format!(
                            "WebGPU initialization failed: {err}. Please use a WebGPU-capable browser (Chrome/Edge 113+, Safari 26+, or Firefox Nightly with dom.webgpu.enabled)."
                        ),
                        true,
                    );
                    return;
                }
            };
            renderer.device().on_uncaptured_error(Arc::new(|err| {
                web_sys::console::error_1(&format!("WebGPU uncaptured error: {err}").into());
            }));

            set_status("Building Ashen Highlands scene...", false);
            let overlay =
                EguiOverlayRenderer::new(renderer.device(), renderer.surface_format(), &window);
            let terrain = match build_ashen_terrain() {
                Ok(t) => t,
                Err(err) => {
                    set_status(&format!("Terrain generation failed: {err}"), true);
                    return;
                }
            };
            let assets = match build_and_upload_world(&mut renderer, &terrain) {
                Ok(a) => a,
                Err(err) => {
                    set_status(&format!("World asset upload failed: {err}"), true);
                    return;
                }
            };
            let mut state = match AshenGameState::new_with_colliders(
                terrain,
                assets.obstacles.clone(),
                assets.parapet_colliders.clone(),
                true,
                assets.grass_count,
            ) {
                Ok(s) => s,
                Err(err) => {
                    set_status(&format!("Game simulation init failed: {err}"), true);
                    return;
                }
            };
            if let Err(err) = state.populate_editor_props(&assets.editable_templates) {
                set_status(&format!("Editor props init failed: {err}"), true);
                return;
            }
            state.studio.render_adapter = renderer.adapter_name().to_owned();
            if web_launch_editor_mode() {
                state.setup_editor_shot();
                state.particles.clear();
            } else {
                state.setup_overview_shot();
                state.hide_boss_bar_override = false;
                state.prompt_text = None;
                state.particles.clear();
                state.camera_rig.yaw = core::f32::consts::PI;
                state.camera_rig.pitch = -0.14;
                state.camera_rig.desired_distance = 5.4;
                state.camera_rig.current_distance = 5.4;
            }

            let input_state = WindowInputState::new();
            set_status("Ready", false);
            hide_loading_overlay();

            self.runtime = Some(WebRuntime {
                window: Arc::clone(&window),
                renderer,
                overlay,
                assets,
                state,
                input_state,
                pending_edges: LiveFrameInput::default(),
                last_cursor_px: [640.0, 360.0],
                last_frame: Instant::now(),
                avg_frame_ms: 16.6,
                audio_unlocked: false,
            });
            window.request_redraw();
        }

        fn device_event(
            &mut self,
            _event_loop: &ActiveEventLoop,
            _id: DeviceId,
            event: DeviceEvent,
        ) {
            let Some(rt) = &mut self.runtime else {
                return;
            };
            if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
                && rt.input_state.cursor_grabbed
                && !rt.state.studio.visible
            {
                rt.input_state.on_mouse_motion(dx, dy);
            }
        }

        fn window_event(
            &mut self,
            _event_loop: &ActiveEventLoop,
            _window_id: WindowId,
            event: WindowEvent,
        ) {
            let Some(rt) = &mut self.runtime else {
                return;
            };
            let consumed = rt.overlay.on_window_event(&rt.window, &event);
            match event {
                WindowEvent::Resized(new_size) => {
                    rt.renderer
                        .resize(new_size.width.max(1), new_size.height.max(1));
                }
                WindowEvent::CursorMoved { position, .. } => {
                    rt.last_cursor_px = [position.x as f32, position.y as f32];
                }
                WindowEvent::KeyboardInput { event: key_ev, .. } => {
                    let pressed = key_ev.state == ElementState::Pressed;
                    if let PhysicalKey::Code(code) = key_ev.physical_key {
                        if pressed && !key_ev.repeat {
                            if !rt.audio_unlocked {
                                rt.state.audio.unlock_and_pump();
                                rt.audio_unlocked = true;
                            }
                            let ctrl_down = rt.input_state.is_key_down("LCTRL")
                                || rt.input_state.is_key_down("RCTRL");
                            match code {
                                KeyCode::Escape => {
                                    if rt.state.world_atlas_open {
                                        rt.state.world_atlas_open = false;
                                    } else if rt.state.studio.visible {
                                        rt.state.studio.visible = false;
                                    } else {
                                        rt.input_state.cursor_grabbed = false;
                                        Self::set_cursor_grabbed(&rt.window, false);
                                    }
                                    return;
                                }
                                KeyCode::Tab => {
                                    let next_grab = !rt.input_state.cursor_grabbed;
                                    rt.input_state.cursor_grabbed = next_grab;
                                    Self::set_cursor_grabbed(&rt.window, next_grab);
                                }
                                KeyCode::F1 => {
                                    let show = !rt.state.studio.visible;
                                    rt.state.studio.visible = show;
                                    rt.input_state.cursor_grabbed = !show;
                                    Self::set_cursor_grabbed(&rt.window, !show);
                                }
                                KeyCode::F2 => rt.pending_edges.hot_reload_pressed = true,
                                KeyCode::F3 => rt.pending_edges.cycle_mood_pressed = true,
                                KeyCode::F5 => rt.pending_edges.toggle_debug_pressed = true,
                                KeyCode::F6 => rt.pending_edges.save_pressed = true,
                                KeyCode::F9 => rt.pending_edges.load_pressed = true,
                                KeyCode::KeyH => {
                                    rt.state.show_controls_hint = !rt.state.show_controls_hint;
                                }
                                KeyCode::Digit1 => {
                                    rt.pending_edges.swap_weapon_slot =
                                        Some(WeaponKind::LongswordShield);
                                }
                                KeyCode::Digit2 => {
                                    rt.pending_edges.swap_weapon_slot =
                                        Some(WeaponKind::ColossalGreatsword);
                                }
                                KeyCode::Digit3 => {
                                    rt.pending_edges.swap_weapon_slot =
                                        Some(WeaponKind::TwinDaggers);
                                }
                                KeyCode::KeyF => rt.pending_edges.skill_pressed = true,
                                KeyCode::KeyZ if ctrl_down => {
                                    rt.pending_edges.undo_pressed = true;
                                }
                                KeyCode::KeyY if ctrl_down => {
                                    rt.pending_edges.redo_pressed = true;
                                }
                                KeyCode::Space => rt.pending_edges.roll_pressed = true,
                                KeyCode::KeyC => rt.pending_edges.parry_pressed = true,
                                KeyCode::KeyR => rt.pending_edges.heal_pressed = true,
                                KeyCode::KeyE => rt.pending_edges.interact_pressed = true,
                                KeyCode::KeyQ => rt.pending_edges.lock_on_pressed = true,
                                KeyCode::KeyM => {
                                    let open = !rt.state.world_atlas_open;
                                    rt.state.world_atlas_open = open;
                                    rt.input_state.cursor_grabbed = !open;
                                    Self::set_cursor_grabbed(&rt.window, !open);
                                }
                                KeyCode::KeyX => rt.pending_edges.cycle_travel_mode_pressed = true,
                                KeyCode::KeyT => rt.pending_edges.toggle_auto_tour_pressed = true,
                                KeyCode::KeyG => rt.pending_edges.cycle_grace_pressed = true,
                                _ => {}
                            }
                        }
                        if !consumed || !pressed {
                            rt.input_state.on_key_event(code, pressed);
                        }
                    }
                }
                WindowEvent::MouseInput { state, button, .. } => {
                    let pressed = state == ElementState::Pressed;
                    if pressed && !rt.audio_unlocked {
                        rt.state.audio.unlock_and_pump();
                        rt.audio_unlocked = true;
                    }
                    if pressed
                        && !consumed
                        && !rt.state.studio.visible
                        && !rt.input_state.cursor_grabbed
                    {
                        rt.input_state.cursor_grabbed = true;
                        Self::set_cursor_grabbed(&rt.window, true);
                    }
                    if !consumed || !pressed {
                        rt.input_state.on_mouse_button(button, pressed);
                    }
                    if !consumed && pressed {
                        match button {
                            MouseButton::Left => {
                                if rt.state.studio.visible && rt.state.studio.picking_enabled {
                                    let (w, h) = rt.renderer.size();
                                    let u =
                                        (rt.last_cursor_px[0] / w.max(1) as f32).clamp(0.0, 1.0);
                                    let v =
                                        (rt.last_cursor_px[1] / h.max(1) as f32).clamp(0.0, 1.0);
                                    rt.state
                                        .pick_editor_entity([u, v], w as f32 / h.max(1) as f32);
                                } else if rt.input_state.is_key_down("LSHIFT")
                                    || rt.input_state.is_key_down("RSHIFT")
                                {
                                    rt.pending_edges.heavy_attack_pressed = true;
                                } else {
                                    rt.pending_edges.light_attack_pressed = true;
                                }
                            }
                            MouseButton::Right => {
                                rt.pending_edges.heavy_attack_pressed = true;
                            }
                            MouseButton::Middle => {
                                rt.pending_edges.lock_on_pressed = true;
                            }
                            _ => {}
                        }
                    }
                }
                WindowEvent::RedrawRequested => {
                    // Retry any previously failed GPU batch before advancing simulation.
                    if let Err(err) =
                        super::upload_clipmap_batch(&mut rt.state, &mut rt.renderer, &rt.assets)
                    {
                        eprintln!("clipmap upload retry failed: {err}");
                        rt.window.request_redraw();
                        return;
                    }
                    let now = Instant::now();
                    let dt = now
                        .duration_since(rt.last_frame)
                        .as_secs_f32()
                        .clamp(0.0, 0.1);
                    rt.last_frame = now;
                    let frame_ms = (dt * 1000.0).clamp(0.1, 100.0);
                    rt.avg_frame_ms = rt.avg_frame_ms * 0.90 + frame_ms * 0.10;

                    if rt.audio_unlocked {
                        rt.state.audio.pump();
                    }

                    let mut frame_input = std::mem::take(&mut rt.pending_edges);
                    let fwd = f32::from(
                        rt.input_state.is_key_down("W") || rt.input_state.is_key_down("UP"),
                    ) - f32::from(
                        rt.input_state.is_key_down("S") || rt.input_state.is_key_down("DOWN"),
                    );
                    let right = f32::from(
                        rt.input_state.is_key_down("D") || rt.input_state.is_key_down("RIGHT"),
                    ) - f32::from(
                        rt.input_state.is_key_down("A") || rt.input_state.is_key_down("LEFT"),
                    );
                    frame_input.move_x = right;
                    frame_input.move_z = fwd;
                    frame_input.sprint = rt.input_state.is_key_down("LSHIFT")
                        || rt.input_state.is_key_down("RSHIFT");
                    frame_input.block_held = rt.input_state.is_key_down("V")
                        || rt.input_state.is_key_down("LCTRL")
                        || rt.input_state.is_key_down("RCTRL");
                    frame_input.ascend_held = rt.input_state.is_key_down("SPACE");
                    frame_input.descend_held = rt.input_state.is_key_down("V")
                        || rt.input_state.is_key_down("LCTRL")
                        || rt.input_state.is_key_down("RCTRL");
                    frame_input.lmb_held = rt.input_state.is_key_down("MouseLeft");
                    let [mdx, mdy] = rt.input_state.take_mouse_delta();
                    frame_input.mouse_dx = mdx;
                    frame_input.mouse_dy = mdy;

                    rt.state.update_frame(dt, &frame_input, rt.avg_frame_ms);

                    if rt.state.terrain_dirty {
                        if let Ok(mesh) = rebuild_terrain_mesh(&rt.state.terrain) {
                            let _ = rt.renderer.replace_mesh(rt.assets.terrain_mesh, &mesh);
                        }
                        rt.state.terrain_dirty = false;
                    }
                    if let Err(err) =
                        super::upload_clipmap_batch(&mut rt.state, &mut rt.renderer, &rt.assets)
                    {
                        eprintln!("clipmap upload failed; retaining pending batch: {err}");
                        rt.window.request_redraw();
                        return;
                    }

                    rt.state.refresh_distant_forest(false);
                    let (w, h) = rt.renderer.size();
                    let scale = rt.window.scale_factor() as f32;
                    let built =
                        build_scene_frame(&rt.state, &rt.assets, w as f32 / h.max(1) as f32);
                    rt.state.studio.draw_count = built.draw_items.len() + built.skinned_draws.len();

                    rt.renderer
                        .set_static_batching(rt.state.open_world_vista_mode);
                    if let Err(err) = super::configure_vista_rendering(&mut rt.renderer, &rt.state)
                    {
                        eprintln!("vista atmosphere configuration failed: {err}");
                        rt.window.request_redraw();
                        return;
                    }
                    if let Err(err) = super::refresh_grass_with_patch(
                        &mut rt.state,
                        &mut rt.renderer,
                        &rt.assets,
                        false,
                    ) {
                        eprintln!("foliage publication failed: {err}");
                        rt.window.request_redraw();
                        return;
                    }
                    let supplemental = super::live_foliage_batches(&rt.state, &rt.assets);
                    let scene_input = SceneFrameInput {
                        camera: built.camera,
                        lighting: built.lighting,
                        draw_items: &built.draw_items,
                        skinned_draws: &built.skinned_draws,
                        bone_matrices: &built.bone_matrices,
                        ribbon_vertices: &built.ribbon_vertices,
                        point_lights: &built.point_lights,
                        particles: &built.particles,
                        foliage_mesh: super::foliage_mesh(&rt.state, &rt.assets),
                        debug_lines: built.debug_lines.as_ref(),
                    };

                    let overlay = &mut rt.overlay;
                    let window = &rt.window;
                    let state = &mut rt.state;
                    let hud = &built.hud;
                    let mut actions = pp_editor::StudioPanelActions::default();
                    if let Err(err) = rt.renderer.render_frame_to_surface_with_foliage_batches(
                        &scene_input,
                        supplemental.as_slice(),
                        |device, queue, encoder, view| {
                            actions = overlay.render(
                                device,
                                queue,
                                encoder,
                                view,
                                window,
                                (w, h, scale),
                                hud,
                                &mut state.studio,
                                &state.profiler,
                                &state.graph_inspector,
                                &state.hot_reload,
                            );
                        },
                    ) {
                        set_status(&format!("Render error: {err}"), true);
                    }
                    let was_atlas_open = rt.state.world_atlas_open;
                    rt.state.apply_studio_actions(&actions);
                    if was_atlas_open && !rt.state.world_atlas_open && !rt.state.studio.visible {
                        rt.input_state.cursor_grabbed = true;
                        Self::set_cursor_grabbed(&rt.window, true);
                    }
                    rt.window.request_redraw();
                }
                _ => {}
            }
        }
    }

    fn set_status(message: &str, is_error: bool) {
        let Some(win) = web_sys::window() else {
            return;
        };
        let Some(doc) = win.document() else {
            return;
        };
        if let Some(el) = doc.get_element_by_id("status") {
            el.set_text_content(Some(message));
            let _ = el.set_attribute("data-state", if is_error { "error" } else { "info" });
        }
        if is_error {
            if let Some(overlay) = doc.get_element_by_id("loading-overlay") {
                let _ = overlay.set_attribute("class", "overlay visible");
            }
            if let Some(banner) = doc.get_element_by_id("error-banner") {
                let _ = banner.set_attribute("class", "error-banner visible");
            }
            if let Some(spinner) = doc.get_element_by_id("spinner") {
                let _ = spinner.set_attribute("class", "spinner hidden");
            }
        }
    }

    fn hide_loading_overlay() {
        let Some(win) = web_sys::window() else {
            return;
        };
        let Some(doc) = win.document() else {
            return;
        };
        if let Some(overlay) = doc.get_element_by_id("loading-overlay") {
            let _ = overlay.set_attribute("class", "overlay hidden");
        }
    }

    /// WASM entry point attaching *PlayPilot: Ashen Gate* to `#playpilot-canvas`.
    #[wasm_bindgen(start)]
    pub fn start_web_demo() {
        console_error_panic_hook::set_once();
        let event_loop = match EventLoop::<WebEvent>::with_user_event().build() {
            Ok(el) => el,
            Err(err) => {
                set_status(
                    &format!("Failed to initialize browser event loop: {err}"),
                    true,
                );
                return;
            }
        };
        let proxy = event_loop.create_proxy();
        let app = WebAshenApp::new(proxy);
        event_loop.spawn_app(app);
    }
}

#[cfg(all(target_arch = "wasm32", feature = "web-demo"))]
pub use web_runner::start_web_demo;
