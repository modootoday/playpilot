//! Headless PBR showcase validating PlayPilot's M3 RHI, render graph,
//! atmosphere mood interpolation, transactional shader hot reload, IO seams,
//! and studio editor telemetry view models.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::process::ExitCode;

use pp_assets::AssetId;
use pp_base::{EngineError, EngineResult, FrameStats};
use pp_editor::{
    EditorSession, HotReloadKind, HotReloadMonitor, ProfilerHistory, RenderGraphInspector,
    RenderGraphPassView,
};
use pp_io::{ActionMap, HeadlessPlatformHal, PlatformHal};
use pp_render::{
    AtmosphereParams, BloomParams, ColorGradingPreset, CompiledGraph, EnvironmentMood,
    FrameRenderConfig, ShaderRegistry, VolumetricFogParams, build_aaa_frame_graph,
    interpolate_mood,
};
use pp_rhi::{NullRhiBackend, RhiShaderStage};

const VIEWPORT_WIDTH: u32 = 1920;
const VIEWPORT_HEIGHT: u32 = 1080;
const FRAME_COUNT: u64 = 3;
const PBR_SHADER_ID: &str = "shaders/pbr_showcase.wgsl";

const INITIAL_SHADER_WGSL: &str = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.92, 0.74, 0.42, 1.0);
}
"#;

const UPDATED_SHADER_WGSL: &str = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.96, 0.80, 0.48, 1.0);
}
"#;

/// Summary metrics emitted by a headless showcase smoke run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SmokeSummary {
    frames: u64,
    passes: usize,
    barriers: u32,
    aliased_bytes: u64,
    saved_bytes: u64,
    shader_asset_id: AssetId,
    hot_reload_ok: usize,
    hot_reload_err: usize,
    bindings: usize,
    platform_ready: bool,
    entity_selected: bool,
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

fn run_headless_smoke() -> EngineResult<SmokeSummary> {
    let mut rhi = NullRhiBackend::new();
    let mut shader_registry = ShaderRegistry::new();
    let action_map = ActionMap::defaults();
    let platform = HeadlessPlatformHal::new();
    let editor_session = EditorSession::new();
    let mut profiler = ProfilerHistory::default();
    let mut inspector = RenderGraphInspector::new();
    let mut hot_reload_monitor = HotReloadMonitor::default();

    let platform_status = platform.status();
    if platform_status.initialized != 1 {
        return Err(EngineError::Internal(
            "headless platform HAL failed to initialize".into(),
        ));
    }

    let color_grading = ColorGradingPreset::ErdtreeGold;
    let config = FrameRenderConfig {
        width: VIEWPORT_WIDTH,
        height: VIEWPORT_HEIGHT,
        mood: EnvironmentMood::Twilight,
        color_grading,
        bloom: BloomParams::from_preset(color_grading),
        volumetrics: VolumetricFogParams::from_mood(EnvironmentMood::Twilight),
        ..FrameRenderConfig::default()
    };
    let compiled = build_aaa_frame_graph(&config)?;

    let twilight = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
    let bloodmoon = AtmosphereParams::from_mood(EnvironmentMood::Bloodmoon);

    let denom = FRAME_COUNT.saturating_sub(1).max(1) as f32;
    for frame_index in 0..FRAME_COUNT {
        let t = frame_index as f32 / denom;
        let mood_sample = interpolate_mood(&twilight, &bloodmoon, t);
        if !mood_sample.sun_direction.is_finite() || !mood_sample.fog_density.is_finite() {
            return Err(EngineError::Internal(
                "interpolated atmosphere mood produced non-finite values".into(),
            ));
        }

        let exec_stats = compiled.execute(&mut rhi)?;
        let draw_calls = u32::try_from(exec_stats.commands_submitted).unwrap_or(u32::MAX);
        profiler.push(FrameStats {
            frame_index,
            sim_dt_ms: 1.5,
            render_dt_ms: 2.5,
            draw_calls,
            triangles: 120_000,
            entity_count: 64,
        });
        inspector.update(frame_index, build_pass_views(&compiled));
    }

    let shader_asset_id =
        shader_registry.register(PBR_SHADER_ID, INITIAL_SHADER_WGSL, RhiShaderStage::FRAGMENT)?;
    let _initial_handle = shader_registry.compile(PBR_SHADER_ID, &mut rhi)?;

    match shader_registry.hot_reload(PBR_SHADER_ID, UPDATED_SHADER_WGSL, &mut rhi) {
        Ok(true) => {
            hot_reload_monitor.record_success(PBR_SHADER_ID, HotReloadKind::Shader, 100);
        }
        Ok(false) => {
            return Err(EngineError::Internal(
                "expected valid shader hot reload to update module".into(),
            ));
        }
        Err(err) => {
            hot_reload_monitor.record_error(
                PBR_SHADER_ID,
                HotReloadKind::Shader,
                100,
                err.to_string(),
            );
            return Err(err);
        }
    }

    let active_after_valid = shader_registry
        .get_handle(PBR_SHADER_ID)
        .ok_or_else(|| EngineError::Internal("shader handle missing after valid reload".into()))?;

    match shader_registry.hot_reload(PBR_SHADER_ID, "", &mut rhi) {
        Ok(_) => {
            return Err(EngineError::Internal(
                "expected empty shader hot reload to fail".into(),
            ));
        }
        Err(err) => {
            hot_reload_monitor.record_error(
                PBR_SHADER_ID,
                HotReloadKind::Shader,
                200,
                err.to_string(),
            );
        }
    }

    let active_after_failed = shader_registry
        .get_handle(PBR_SHADER_ID)
        .ok_or_else(|| EngineError::Internal("shader handle missing after failed reload".into()))?;
    if active_after_failed != active_after_valid {
        return Err(EngineError::Internal(
            "failed shader hot reload did not preserve the active shader handle".into(),
        ));
    }

    let _destroyed = shader_registry.destroy_all(&mut rhi)?;
    rhi.assert_no_leaks()?;

    Ok(SmokeSummary {
        frames: u64::try_from(profiler.len()).unwrap_or(0),
        passes: inspector.passes().len(),
        barriers: inspector.total_barriers(),
        aliased_bytes: inspector.total_aliased_bytes(),
        saved_bytes: inspector.aliasing_savings_bytes(),
        shader_asset_id,
        hot_reload_ok: hot_reload_monitor.success_count(),
        hot_reload_err: hot_reload_monitor.error_count(),
        bindings: action_map.actions().count(),
        platform_ready: platform_status.initialized == 1,
        entity_selected: editor_session.selected().is_some(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShowcaseMode {
    HeadlessSmoke,
    #[cfg(feature = "native-demo")]
    RenderScreenshot(String),
    #[cfg(feature = "native-demo")]
    RenderCc0Test(String),
}

fn parse_mode(args: impl IntoIterator<Item = String>) -> EngineResult<ShowcaseMode> {
    let args: Vec<String> = args.into_iter().collect();
    let mut mode = ShowcaseMode::HeadlessSmoke;
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--headless-smoke" => {
                mode = ShowcaseMode::HeadlessSmoke;
            }
            #[cfg(feature = "native-demo")]
            "--render-screenshot" => {
                i += 1;
                let path = args.get(i).ok_or_else(|| {
                    EngineError::InvalidArgument(
                        "--render-screenshot requires an output PNG path".into(),
                    )
                })?;
                mode = ShowcaseMode::RenderScreenshot(path.clone());
            }
            #[cfg(feature = "native-demo")]
            "--render-cc0-test" => {
                i += 1;
                let dir = args.get(i).ok_or_else(|| {
                    EngineError::InvalidArgument(
                        "--render-cc0-test requires an output directory path".into(),
                    )
                })?;
                mode = ShowcaseMode::RenderCc0Test(dir.clone());
            }
            other => {
                return Err(EngineError::InvalidArgument(format!(
                    "unsupported argument '{other}' (expected --headless-smoke, --render-screenshot <path>, or --render-cc0-test <dir>)"
                )));
            }
        }
        i += 1;
    }
    Ok(mode)
}

#[cfg(feature = "native-demo")]
fn run_render_screenshot(output_path: &str) -> EngineResult<()> {
    use pp_base::{Mat4, Quat, Vec3};
    use pp_render::{
        FoliageInstanceGpu, GpuSceneRenderer, ParticleGpu, PointLightGpu, RenderCamera,
        SceneDrawItem, SceneFrameInput, SceneLightingParams, build_box_mesh,
        build_gothic_pillar_mesh, build_grass_blade_mesh, build_ruin_arch_mesh,
        build_spectral_tree_mesh, build_sphere_mesh, build_terrain_mesh,
    };

    let width = 1280_u32;
    let height = 720_u32;
    let start = std::time::Instant::now();
    let mut renderer = GpuSceneRenderer::new_headless(width, height)?;

    // Rolling 65x65 dark-fantasy highland terrain with 4-biome weights.
    let grid = 65_u32;
    let cell = 1.6_f32;
    let mut heights = Vec::with_capacity((grid * grid) as usize);
    let mut weights = Vec::with_capacity((grid * grid) as usize);
    let half = (grid - 1) as f32 * 0.5 * cell;
    let terrain_h = |wx: f32, wz: f32| -> f32 {
        let dist = (wx * wx + wz * wz).sqrt();
        let arena_flat = ((dist - 10.5) / 10.0).clamp(0.0, 1.0);
        let hills = ((wx * 0.075).sin() * (wz * 0.068).cos() * 2.4
            + (wx * 0.14 + wz * 0.11).sin() * 0.85
            + (dist * 0.09).clamp(0.0, 1.0) * 1.4)
            * arena_flat;
        let ridge = if wz < -18.0 {
            ((-wz - 18.0) * 0.24).min(7.5)
        } else {
            0.0
        };
        hills + ridge
    };

    for z in 0..grid {
        for x in 0..grid {
            let wx = x as f32 * cell - half;
            let wz = z as f32 * cell - half;
            let h = terrain_h(wx, wz);
            heights.push(h);
            let path = (1.0 - (wx.abs() / 3.8).clamp(0.0, 1.0)).max(0.0);
            let snow = ((h - 4.2) / 4.0).clamp(0.0, 1.0);
            let rock = ((h - 1.5) / 3.5).clamp(0.0, 0.75) * (1.0 - snow * 0.6);
            let meadow = (1.0 - path * 0.8 - rock * 0.5 - snow * 0.8).max(0.05);
            weights.push([meadow, path, rock, snow]);
        }
    }

    let terrain = build_terrain_mesh(grid, grid, cell, &heights, &weights)?;
    let arch = build_ruin_arch_mesh(8.4, 9.6, 0.92);
    let pillar_tall = build_gothic_pillar_mesh(0.56, 6.2, false);
    let pillar_broken = build_gothic_pillar_mesh(0.54, 5.4, true);
    let plinth = build_box_mesh(
        Vec3::new(0.62, 0.55, 0.62),
        [0.36, 0.34, 0.31, 1.0],
        0.80,
        0.06,
        [0.0; 3],
    );
    let tree = build_spectral_tree_mesh(16.5, [0.38, 0.26, 0.11, 1.0], [1.15, 0.78, 0.22]);
    let grass = build_grass_blade_mesh();
    let lantern_core = build_sphere_mesh(
        0.28,
        10,
        14,
        [1.0, 0.82, 0.35, 1.0],
        0.25,
        0.1,
        [5.5, 3.6, 1.1],
    );

    // 5 metallic/roughness PBR showcase spheres.
    let sphere_specs: [(f32, f32, [f32; 4]); 5] = [
        (0.10, 1.00, [0.95, 0.78, 0.36, 1.0]), // polished gold
        (0.26, 0.95, [0.76, 0.78, 0.82, 1.0]), // brushed steel
        (0.45, 0.85, [0.72, 0.44, 0.28, 1.0]), // weathered bronze
        (0.58, 0.12, [0.42, 0.16, 0.14, 1.0]), // dark crimson lacquered stone
        (0.88, 0.04, [0.26, 0.28, 0.31, 1.0]), // matte slate
    ];
    let mut sphere_ids = Vec::with_capacity(sphere_specs.len());
    for (rough, metal, col) in sphere_specs {
        let sm = build_sphere_mesh(0.64, 18, 28, col, rough, metal, [0.0; 3]);
        sphere_ids.push(renderer.upload_mesh(&sm)?);
    }

    let terrain_id = renderer.upload_mesh(&terrain)?;
    let arch_id = renderer.upload_mesh(&arch)?;
    let pillar_tall_id = renderer.upload_mesh(&pillar_tall)?;
    let pillar_broken_id = renderer.upload_mesh(&pillar_broken)?;
    let plinth_id = renderer.upload_mesh(&plinth)?;
    let tree_id = renderer.upload_mesh(&tree)?;
    let grass_id = renderer.upload_mesh(&grass)?;
    let lantern_id = renderer.upload_mesh(&lantern_core)?;

    let mut draws = vec![
        SceneDrawItem::new(terrain_id, Mat4::IDENTITY),
        // Twin gothic ruin arches framing the luminous horizon tree.
        SceneDrawItem::new(
            arch_id,
            Mat4::from_translation(Vec3::new(0.0, terrain_h(0.0, -9.5) - 0.15, -9.5)),
        ),
        SceneDrawItem::new(
            arch_id,
            Mat4::from_scale_rotation_translation(
                Vec3::splat(1.18),
                Quat::from_rotation_y(0.14),
                Vec3::new(0.0, terrain_h(0.0, -21.0) - 0.35, -21.0),
            ),
        ),
        // Monumental glowing spectral tree beyond the arches.
        SceneDrawItem::new(
            tree_id,
            Mat4::from_translation(Vec3::new(4.2, terrain_h(4.2, -31.0) - 0.5, -31.0)),
        ),
        // Glowing golden grace lantern pedestal in the midground.
        SceneDrawItem::new(
            plinth_id,
            Mat4::from_scale_rotation_translation(
                Vec3::new(0.55, 0.85, 0.55),
                Quat::IDENTITY,
                Vec3::new(0.0, 0.42, -3.5),
            ),
        ),
        SceneDrawItem::new(
            lantern_id,
            Mat4::from_translation(Vec3::new(0.0, 1.38, -3.5)),
        ),
    ];

    let pillar_positions = [
        (-8.2_f32, -5.0_f32, true),
        (8.6_f32, -4.5_f32, false),
        (-10.5_f32, -14.5_f32, false),
        (10.8_f32, -13.5_f32, true),
        (-6.2_f32, 3.2_f32, true),
        (7.0_f32, 2.8_f32, true),
    ];
    for (px, pz, broken) in pillar_positions {
        let py = terrain_h(px, pz) - 0.12;
        draws.push(SceneDrawItem::new(
            if broken {
                pillar_broken_id
            } else {
                pillar_tall_id
            },
            Mat4::from_translation(Vec3::new(px, py, pz)),
        ));
    }

    // 5 PBR spheres on carved plinths sweeping across the foreground arc.
    for (i, sid) in sphere_ids.iter().copied().enumerate() {
        let t = i as f32 - 2.0;
        let sx = t * 2.15;
        let sz = 1.8 - t.abs() * 0.45;
        let sy = terrain_h(sx, sz);
        draws.push(SceneDrawItem::new(
            plinth_id,
            Mat4::from_translation(Vec3::new(sx, sy + 0.50, sz)),
        ));
        draws.push(SceneDrawItem::new(
            sid,
            Mat4::from_translation(Vec3::new(sx, sy + 1.68, sz)),
        ));
    }

    // 2,500 wind-swept curved grass blades surrounding the path & ruins.
    let mut blades = Vec::with_capacity(2_500);
    let mut seed = 0x51C3_A719_u32;
    let mut next_f = || -> f32 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / ((1_u32 << 24) as f32)
    };
    for _ in 0..2_500 {
        let r = 2.6 + next_f().sqrt() * 24.0;
        let ang = next_f() * std::f32::consts::TAU;
        let gx = ang.cos() * r;
        let gz = ang.sin() * r - 5.5;
        if gx.abs() < 1.35 && gz > -6.0 && gz < 5.0 {
            continue;
        }
        let gy = terrain_h(gx, gz) - 0.04;
        let warm = next_f();
        blades.push(FoliageInstanceGpu {
            position: Vec3::new(gx, gy, gz),
            scale: 0.72 + next_f() * 0.55,
            height_mul: 0.75 + next_f() * 1.15,
            yaw: next_f() * std::f32::consts::TAU,
            phase: next_f() * std::f32::consts::TAU,
            color: [0.78 + warm * 0.35, 0.80 + warm * 0.22, 0.45 + warm * 0.12],
            tip_boost: 0.55 + warm * 0.35,
        });
    }
    renderer.update_foliage_instances(&blades);

    // Floating golden embers and motes rising near the lantern and arches.
    let mut particles = Vec::with_capacity(96);
    for i in 0..96_u32 {
        let f = i as f32;
        let angle = f * 2.39996;
        let rad = 0.5 + (f / 96.0) * 14.0;
        let px = angle.cos() * rad;
        let pz = angle.sin() * rad - 8.0;
        let py = 0.8 + next_f() * 8.5;
        particles.push(ParticleGpu {
            position: Vec3::new(px, py, pz),
            size: 0.06 + next_f() * 0.18,
            color: [2.8, 1.85, 0.65, 0.78],
            additive: true,
            softness: 2.2,
            rotation: next_f() * std::f32::consts::TAU,
        });
    }

    let lights = [
        PointLightGpu {
            position: Vec3::new(0.0, 1.65, -3.5),
            radius: 18.0,
            color: [1.0, 0.74, 0.28],
            intensity: 14.0,
        },
        PointLightGpu {
            position: Vec3::new(2.2, 13.0, -31.0),
            radius: 52.0,
            color: [1.0, 0.82, 0.36],
            intensity: 28.0,
        },
    ];

    let mut atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
    atm.sun_direction = Vec3::new(-0.76, 0.36, 0.54).normalize();
    atm.sun_intensity = 3.4;
    atm.ambient_intensity = 0.44;

    let frame = SceneFrameInput {
        camera: RenderCamera {
            position: Vec3::new(3.8, 3.6, 11.2),
            target: Vec3::new(0.3, 3.1, -12.0),
            up: Vec3::Y,
            fov_y_rad: 50.0_f32.to_radians(),
            near: 0.2,
            far: 450.0,
        },
        lighting: SceneLightingParams {
            atmosphere: atm,
            color_grading: ColorGradingPreset::ErdtreeGold,
            bloom_threshold: 0.82,
            bloom_intensity: 0.42,
            height_fog_falloff: 0.065,
            time_sec: 2.4,
            interactors: [[0.0; 4]; 4],
            interactor_count: 0,
            ..SceneLightingParams::default()
        },
        draw_items: &draws,
        skinned_draws: &[],
        bone_matrices: &[],
        point_lights: &lights,
        particles: &particles,
        ribbon_vertices: &[],
        foliage_mesh: Some(grass_id),
        debug_lines: None,
    };

    let render_start = std::time::Instant::now();
    let rgba = renderer.render_frame_to_rgba8(&frame)?;
    let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    let total_ms = start.elapsed().as_secs_f64() * 1000.0;

    GpuSceneRenderer::save_rgba8_png(output_path, width, height, &rgba)?;

    let mut min_l = 255.0_f32;
    let mut max_l = 0.0_f32;
    let mut sum_l = 0.0_f64;
    let count = (width * height) as usize;
    for px in rgba.as_chunks::<4>().0 {
        let l = 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
        min_l = min_l.min(l);
        max_l = max_l.max(l);
        sum_l += f64::from(l);
    }
    let avg_l = sum_l / count as f64;
    println!(
        "pbr-showcase screenshot ok: path={output_path} size={width}x{height} adapter=\"{}\" backend={} blades={} draws={} render_ms={render_ms:.2} total_ms={total_ms:.2} luma_min={min_l:.1} luma_avg={avg_l:.1} luma_max={max_l:.1}",
        renderer.adapter_name(),
        renderer.backend_name(),
        blades.len(),
        draws.len(),
    );
    Ok(())
}

fn main() -> ExitCode {
    let mode = match parse_mode(std::env::args()) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("pbr-showcase error: {err}");
            return ExitCode::FAILURE;
        }
    };

    match mode {
        ShowcaseMode::HeadlessSmoke => match run_headless_smoke() {
            Ok(summary) => {
                println!(
                    "pbr-showcase headless smoke ok: frames={} passes={} barriers={} aliased_bytes={} saved_bytes={} shader_asset={} hot_reload_ok={} hot_reload_err={} bindings={} platform_ready={} entity_selected={} leaks=0",
                    summary.frames,
                    summary.passes,
                    summary.barriers,
                    summary.aliased_bytes,
                    summary.saved_bytes,
                    summary.shader_asset_id.0,
                    summary.hot_reload_ok,
                    summary.hot_reload_err,
                    summary.bindings,
                    summary.platform_ready,
                    summary.entity_selected,
                );
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("pbr-showcase error: {err}");
                ExitCode::FAILURE
            }
        },
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderScreenshot(path) => match run_render_screenshot(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("pbr-showcase error: {err}");
                ExitCode::FAILURE
            }
        },
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderCc0Test(dir) => match run_render_cc0_test(&dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("pbr-showcase error: {err}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(feature = "native-demo")]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = f32::from(v) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(feature = "native-demo")]
fn sample_cooked_tex_rgba(tex: &pp_assets::TextureAssetChunk, uv: [f32; 2]) -> [f32; 4] {
    let Some(mip0) = tex.mips.first() else {
        return [0.75, 0.75, 0.75, 1.0];
    };
    let w = tex.width.max(1) as usize;
    let h = tex.height.max(1) as usize;
    let u = uv[0].rem_euclid(1.0);
    let v = uv[1].rem_euclid(1.0);
    let x = ((u * (w - 1) as f32).round() as usize).min(w - 1);
    let y = ((v * (h - 1) as f32).round() as usize).min(h - 1);
    let off = (y * w + x) * 4;
    if off + 4 > mip0.len() {
        return [0.75, 0.75, 0.75, 1.0];
    }
    [
        srgb_u8_to_linear(mip0[off]),
        srgb_u8_to_linear(mip0[off + 1]),
        srgb_u8_to_linear(mip0[off + 2]),
        f32::from(mip0[off + 3]) / 255.0,
    ]
}

#[cfg(feature = "native-demo")]
fn compute_group_bounds(meshes: &[pp_assets::MeshAssetChunk]) -> (pp_base::Vec3, f32) {
    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    for m in meshes {
        for v in &m.vertices {
            for c in 0..3 {
                min_p[c] = min_p[c].min(v.pos[c]);
                max_p[c] = max_p[c].max(v.pos[c]);
            }
        }
    }
    if !min_p[0].is_finite() {
        return (pp_base::Vec3::ZERO, 1.0);
    }
    let center = pp_base::Vec3::new(
        (min_p[0] + max_p[0]) * 0.5,
        (min_p[1] + max_p[1]) * 0.5,
        (min_p[2] + max_p[2]) * 0.5,
    );
    let max_dim = (max_p[0] - min_p[0])
        .max(max_p[1] - min_p[1])
        .max(max_p[2] - min_p[2])
        .max(1e-4);
    (center, max_dim)
}

#[cfg(feature = "native-demo")]
fn luma_stats(rgba: &[u8]) -> (f32, f64, f32) {
    let mut min_l = 255.0_f32;
    let mut max_l = 0.0_f32;
    let mut sum_l = 0.0_f64;
    let chunks = rgba.as_chunks::<4>().0;
    for px in chunks {
        let l = 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
        min_l = min_l.min(l);
        max_l = max_l.max(l);
        sum_l += f64::from(l);
    }
    (min_l, sum_l / chunks.len().max(1) as f64, max_l)
}

#[cfg(feature = "native-demo")]
fn run_render_cc0_test(out_dir: &str) -> EngineResult<()> {
    use std::path::Path;

    use pp_assets::evaluate_skin_matrices;
    use pp_base::{Mat4, Quat, Vec3};
    use pp_cook::cook_gltf_file;
    use pp_render::{
        GpuSceneRenderer, MeshData, PbrVertex, PointLightGpu, RenderCamera, SceneDrawItem,
        SceneFrameInput, SceneLightingParams, SkinnedDrawItem, SkinnedMeshData, SkinnedVertex,
        build_box_mesh,
    };

    let width = 1280_u32;
    let height = 720_u32;
    let out_path = Path::new(out_dir);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| EngineError::Internal("failed to locate workspace root".into()))?;

    let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
    let floor_id = renderer.upload_mesh(&build_box_mesh(
        Vec3::new(12.0, 0.2, 12.0),
        [0.14, 0.14, 0.16, 1.0],
        0.78,
        0.10,
        [0.0; 3],
    ))?;
    let ped_id = renderer.upload_mesh(&build_box_mesh(
        Vec3::new(1.1, 0.24, 1.1),
        [0.24, 0.22, 0.20, 1.0],
        0.52,
        0.18,
        [0.0; 3],
    ))?;
    let key_lights = [
        PointLightGpu {
            position: Vec3::new(3.2, 3.8, 3.6),
            radius: 18.0,
            color: [1.0, 0.90, 0.72],
            intensity: 14.0,
        },
        PointLightGpu {
            position: Vec3::new(-3.8, 2.5, 2.0),
            radius: 16.0,
            color: [0.58, 0.72, 1.0],
            intensity: 8.5,
        },
    ];
    let atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
    let lighting = SceneLightingParams {
        atmosphere: AtmosphereParams {
            sun_direction: Vec3::new(0.45, 0.62, 0.64).normalize(),
            sun_intensity: 3.1,
            fog_density: 0.004,
            ..atm
        },
        color_grading: ColorGradingPreset::ErdtreeGold,
        bloom_threshold: 0.95,
        bloom_intensity: 0.24,
        time_sec: 1.0,
        ..SceneLightingParams::default()
    };

    // 1. Render cooked CC0 FlightHelmet (2K PBR multi-mesh, external PNGs).
    let helmet_path =
        root.join("third_party/gltf-sample-assets/Models/FlightHelmet/glTF/FlightHelmet.gltf");
    let helmet_scene = cook_gltf_file(&helmet_path)?;
    let (h_center, h_dim) = compute_group_bounds(&helmet_scene.meshes);
    let h_scale = 2.0 / h_dim;
    let h_model = Mat4::from_translation(Vec3::new(0.0, 0.48 + 1.02, 0.0))
        * Mat4::from_rotation_y(0.42)
        * Mat4::from_scale(Vec3::splat(h_scale))
        * Mat4::from_translation(-h_center);

    let helmet_tints: [([f32; 4], f32, f32); 6] = [
        ([0.46, 0.28, 0.16, 1.0], 0.58, 0.05),
        ([0.62, 0.52, 0.34, 1.0], 0.28, 0.78),
        ([0.24, 0.26, 0.28, 1.0], 0.36, 0.85),
        ([0.14, 0.15, 0.16, 1.0], 0.62, 0.04),
        ([0.52, 0.38, 0.24, 1.0], 0.48, 0.10),
        ([0.22, 0.28, 0.32, 1.0], 0.14, 0.25),
    ];
    let mut h_draws = vec![
        SceneDrawItem::new(floor_id, Mat4::from_translation(Vec3::new(0.0, -0.2, 0.0))),
        SceneDrawItem::new(ped_id, Mat4::from_translation(Vec3::new(0.0, 0.24, 0.0))),
    ];
    let mut h_verts_total = 0_usize;
    let mut h_tris_total = 0_usize;
    for (idx, chunk) in helmet_scene.meshes.iter().enumerate() {
        let base_tex = helmet_scene
            .textures
            .iter()
            .find(|t| {
                t.chunk.format == pp_assets::TexturePixelFormat::Rgba8UnormSrgb
                    && t.name.to_ascii_lowercase().contains(match idx {
                        0 => "glass",
                        1 => "leather",
                        2 => "lenses",
                        3 => "metal",
                        4 => "rubber",
                        _ => "basecolor",
                    })
            })
            .map(|t| &t.chunk);
        let (fallback, rough, metal) = helmet_tints[idx % helmet_tints.len()];
        let vertices: Vec<PbrVertex> = chunk
            .vertices
            .iter()
            .map(|v| {
                let color = base_tex
                    .map(|tex| sample_cooked_tex_rgba(tex, v.uv))
                    .unwrap_or(fallback);
                PbrVertex::new(
                    v.pos,
                    v.normal,
                    color,
                    [v.uv[0], v.uv[1], rough, metal],
                    [0.0; 3],
                    1.0,
                )
            })
            .collect();
        h_verts_total += vertices.len();
        h_tris_total += chunk.indices.len() / 3;
        let gpu_id = renderer.upload_mesh(&MeshData {
            vertices,
            indices: chunk.indices.clone(),
        })?;
        h_draws.push(SceneDrawItem::new(gpu_id, h_model).with_material(0));
    }

    let h_frame = SceneFrameInput {
        camera: RenderCamera {
            position: Vec3::new(0.0, 1.85, 3.65),
            target: Vec3::new(0.0, 1.42, 0.0),
            up: Vec3::Y,
            fov_y_rad: 42.0_f32.to_radians(),
            near: 0.1,
            far: 120.0,
        },
        lighting,
        draw_items: &h_draws,
        skinned_draws: &[],
        bone_matrices: &[],
        point_lights: &key_lights,
        particles: &[],
        ribbon_vertices: &[],
        foliage_mesh: None,
        debug_lines: None,
    };
    let t0 = std::time::Instant::now();
    let h_rgba = renderer.render_frame_to_rgba8(&h_frame)?;
    let h_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let h_out = out_path.join("m15_cc0_flight_helmet.png");
    GpuSceneRenderer::save_rgba8_png(&h_out, width, height, &h_rgba)?;
    let (h_min, h_avg, h_max) = luma_stats(&h_rgba);
    println!(
        "cc0 render ok: asset=FlightHelmet path={} meshes={} verts={h_verts_total} tris={h_tris_total} textures={} render_ms={h_ms:.2} luma_min={h_min:.1} luma_avg={h_avg:.1} luma_max={h_max:.1}",
        h_out.display(),
        helmet_scene.meshes.len(),
        helmet_scene.textures.len(),
    );

    // 2. Render cooked CC0 rigged blocky_03_knight.glb with live evaluated glTF skin matrices.
    let knight_path = root.join("third_party/cc0-rigged-characters/GLB/blocky_03_knight.glb");
    let knight_scene = cook_gltf_file(&knight_path)?;
    let skel = knight_scene
        .skeletons
        .first()
        .ok_or_else(|| EngineError::Internal("blocky_03_knight missing skeleton".into()))?;
    let clip = knight_scene
        .animations
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("wave"))
        .or_else(|| knight_scene.animations.first());
    let bone_mats = evaluate_skin_matrices(skel, clip, 0.35)?;

    let (k_center, k_dim) = compute_group_bounds(&knight_scene.meshes);
    let k_scale = 2.1 / k_dim;
    let k_model = Mat4::from_translation(Vec3::new(0.0, 0.48 + 1.05, 0.0))
        * Mat4::from_quat(Quat::from_rotation_y(0.32))
        * Mat4::from_scale(Vec3::splat(k_scale))
        * Mat4::from_translation(-k_center);

    let k_chunk = &knight_scene.meshes[0];
    let k_tex = knight_scene
        .textures
        .iter()
        .find(|t| t.chunk.format == pp_assets::TexturePixelFormat::Rgba8UnormSrgb)
        .map(|t| &t.chunk);
    let k_vertices: Vec<SkinnedVertex> = k_chunk
        .vertices
        .iter()
        .map(|v| {
            let color = k_tex
                .map(|tex| {
                    let s = sample_cooked_tex_rgba(tex, v.uv);
                    let l = 0.2126 * s[0] + 0.7152 * s[1] + 0.0722 * s[2];
                    if l < 0.03 { [0.58, 0.62, 0.70, 1.0] } else { s }
                })
                .unwrap_or([0.62, 0.66, 0.74, 1.0]);
            SkinnedVertex {
                pos: v.pos,
                normal: v.normal,
                tangent: v.tangent,
                uv: v.uv,
                color,
                rough_metal_mat_ao: [0.46, 0.22, 0.0, 1.0],
                emissive: [0.0; 3],
                joints: [
                    u32::from(v.joints[0]),
                    u32::from(v.joints[1]),
                    u32::from(v.joints[2]),
                    u32::from(v.joints[3]),
                ],
                weights: v.weights,
            }
        })
        .collect();
    let mut bind_pose_inv = [Mat4::IDENTITY; pp_render::HUMANOID_BONE_COUNT];
    for (slot, joint) in bind_pose_inv.iter_mut().zip(skel.joints.iter()) {
        *slot = Mat4::from_cols_array(&joint.inverse_bind_matrix);
    }
    let k_mesh_id = renderer.upload_skinned_mesh_with_bones(
        &SkinnedMeshData {
            vertices: k_vertices,
            indices: k_chunk.indices.clone(),
            bind_pose_inv,
        },
        bone_mats.len(),
    )?;
    let mut k_draw = SkinnedDrawItem::new(k_mesh_id, k_model);
    k_draw.bone_offset = 0;
    k_draw.bone_count = bone_mats.len() as u32;

    let k_draws = vec![
        SceneDrawItem::new(floor_id, Mat4::from_translation(Vec3::new(0.0, -0.2, 0.0))),
        SceneDrawItem::new(ped_id, Mat4::from_translation(Vec3::new(0.0, 0.24, 0.0))),
    ];
    let k_frame = SceneFrameInput {
        camera: RenderCamera {
            position: Vec3::new(0.0, 2.0, 4.1),
            target: Vec3::new(0.0, 1.48, 0.0),
            up: Vec3::Y,
            fov_y_rad: 42.0_f32.to_radians(),
            near: 0.1,
            far: 120.0,
        },
        lighting,
        draw_items: &k_draws,
        skinned_draws: &[k_draw],
        bone_matrices: &bone_mats,
        point_lights: &key_lights,
        particles: &[],
        ribbon_vertices: &[],
        foliage_mesh: None,
        debug_lines: None,
    };
    let t1 = std::time::Instant::now();
    let k_rgba = renderer.render_frame_to_rgba8(&k_frame)?;
    let k_ms = t1.elapsed().as_secs_f64() * 1000.0;
    let k_out = out_path.join("m15_cc0_rigged_knight.png");
    GpuSceneRenderer::save_rgba8_png(&k_out, width, height, &k_rgba)?;
    let (k_min, k_avg, k_max) = luma_stats(&k_rgba);
    println!(
        "cc0 render ok: asset=blocky_03_knight path={} verts={} tris={} joints={} anims={} clip={} render_ms={k_ms:.2} luma_min={k_min:.1} luma_avg={k_avg:.1} luma_max={k_max:.1}",
        k_out.display(),
        k_chunk.vertices.len(),
        k_chunk.indices.len() / 3,
        skel.joints.len(),
        knight_scene.animations.len(),
        clip.map(|c| c.name.as_str()).unwrap_or("none"),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_smoke_succeeds_without_leaks() -> EngineResult<()> {
        let summary = run_headless_smoke()?;
        assert_eq!(summary.frames, FRAME_COUNT);
        assert!(summary.passes >= 9);
        assert!(summary.barriers > 0);
        assert!(summary.aliased_bytes > 0);
        assert!(summary.saved_bytes > 0);
        assert_eq!(summary.hot_reload_ok, 1);
        assert_eq!(summary.hot_reload_err, 1);
        assert!(summary.platform_ready);
        Ok(())
    }
}
