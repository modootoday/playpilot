//! Animated gothic ruins vista lit by a spectral tree, with CC0 hero assets when available.

use std::f32::consts::TAU;
use std::time::Instant;

use pp_anim::{CombatAnimPoseKind, HumanoidPose, evaluate_humanoid_pose, gait_cycles_per_second};
use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, FoliageInstanceGpu, GpuMeshId,
    GpuSceneRenderer, MaterialAtlasId, MeshData, ParticleGpu, PointLightGpu, RenderCamera,
    SceneDrawItem, SceneFrameInput, SceneLightingParams, SurfaceLobe, build_box_mesh,
    build_gothic_pillar_mesh, build_grass_blade_mesh, build_ruin_arch_mesh,
    build_spectral_tree_mesh, build_sphere_mesh, build_terrain_mesh,
};

use crate::assets::{Character, Helmet, MANNEQUIN, Placement, third_party};
use crate::gallery::LumaStats;
use crate::knight::{FrameDraws, Knight, KnightMeshes, STEP_SEC, Stance};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
/// Scene time of the still screenshot in seconds.
const STILL_TIME: f32 = 2.4;
const GRASS_BLADES: usize = 26_000;
const EMBERS: u32 = 140;
/// Index of the crimson sphere finished with a clear coat.
const LACQUERED_SPHERE: usize = 3;
/// Index of the sphere wrapped in woven cloth.
const WOVEN_SPHERE: usize = 4;
/// Frames rendered before measuring, letting pipelines and caches settle.
const WARMUP_FRAMES: u32 = 10;

/// Small deterministic generator for scattering props.
struct Lcg(u32);

impl Lcg {
    /// Returns the next value in `[0, 1)`.
    fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1_u32 << 24) as f32
    }
}

/// Terrain height: a flat arena circle rising into rolling hills and a far ridge.
fn terrain_h(wx: f32, wz: f32) -> f32 {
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
}

/// Rolling 65x65 dark-fantasy highland with four biome weights.
fn build_ruins_terrain() -> EngineResult<MeshData> {
    let grid = 65_u32;
    let cell = 1.6_f32;
    let mut heights = Vec::with_capacity((grid * grid) as usize);
    let mut weights = Vec::with_capacity((grid * grid) as usize);
    let half = (grid - 1) as f32 * 0.5 * cell;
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

    build_terrain_mesh(grid, grid, cell, &heights, &weights)
}

/// Uploads the ruins, plinths, and material spheres and returns their placements.
fn place_props(renderer: &mut GpuSceneRenderer) -> EngineResult<Vec<SceneDrawItem>> {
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
    let tree = build_spectral_tree_mesh(10.5, [0.38, 0.26, 0.11, 1.0], [1.15, 0.78, 0.22]);
    let lantern_core = build_sphere_mesh(
        0.28,
        24,
        32,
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
        (0.40, 0.00, [0.36, 0.05, 0.04, 1.0]), // crimson lacquer
        (0.85, 0.00, [0.10, 0.17, 0.32, 1.0]), // indigo wool
    ];
    let mut sphere_ids = Vec::with_capacity(sphere_specs.len());
    for (rough, metal, col) in sphere_specs {
        let sm = build_sphere_mesh(0.64, 48, 72, col, rough, metal, [0.0; 3]);
        sphere_ids.push(renderer.upload_mesh(&sm)?);
    }

    let terrain_id = renderer.upload_mesh(&build_ruins_terrain()?)?;
    let arch_id = renderer.upload_mesh(&arch)?;
    let pillar_tall_id = renderer.upload_mesh(&pillar_tall)?;
    let pillar_broken_id = renderer.upload_mesh(&pillar_broken)?;
    let plinth_id = renderer.upload_mesh(&plinth)?;
    let tree_id = renderer.upload_mesh(&tree)?;
    let lantern_id = renderer.upload_mesh(&lantern_core)?;

    let mut draws = vec![
        SceneDrawItem::new(terrain_id, Mat4::IDENTITY)
            .with_material(MaterialAtlasId::MossEarth as u32),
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
        // Monumental glowing spectral tree, framed by the arches.
        SceneDrawItem::new(
            tree_id,
            Mat4::from_translation(Vec3::new(-3.4, terrain_h(-3.4, -31.0) - 0.2, -31.0)),
        )
        .with_material(MaterialAtlasId::MossEarth as u32),
        // Glowing golden grace lantern pedestal in the midground.
        SceneDrawItem::new(
            plinth_id,
            Mat4::from_scale_rotation_translation(
                Vec3::new(0.55, 0.85, 0.55),
                Quat::IDENTITY,
                Vec3::new(0.0, 0.42, -3.5),
            ),
        ),
        // Foreground plinth presenting the FlightHelmet.
        SceneDrawItem::new(
            plinth_id,
            Mat4::from_translation(HELMET_BASE - Vec3::new(0.0, 0.55, 0.0)),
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
        (9.6_f32, 0.6_f32, true),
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
        let model = Mat4::from_translation(Vec3::new(sx, sy + 1.68, sz));
        draws.push(match i {
            LACQUERED_SPHERE => SceneDrawItem::new(sid, model).with_lobe(SurfaceLobe::Clearcoat),
            WOVEN_SPHERE => {
                SceneDrawItem::new(sid, model).with_material(MaterialAtlasId::WovenCloth as u32)
            }
            _ => SceneDrawItem::new(sid, model),
        });
    }
    Ok(draws)
}

/// Scatters curved blades around the path and ruins.
fn scatter_grass() -> Vec<FoliageInstanceGpu> {
    let mut blades = Vec::with_capacity(GRASS_BLADES);
    let mut rng = Lcg(0x51C3_A719);
    let mut next_f = || rng.next_f32();
    for _ in 0..GRASS_BLADES {
        let r = 2.6 + next_f().sqrt() * 24.0;
        let ang = next_f() * std::f32::consts::TAU;
        let gx = ang.cos() * r;
        let gz = ang.sin() * r - 5.5;
        if gx.abs() < 1.35 && gz > -6.0 && gz < 5.0 {
            continue;
        }
        // Trampled ground around the exhibits keeps them in plain view.
        let trampled = (-6.0..9.0).contains(&gx) && (0.0..13.0).contains(&gz);
        if trampled && next_f() < 0.72 {
            continue;
        }
        let growth = if trampled { 0.32 } else { 1.0 };
        let gy = terrain_h(gx, gz) - 0.04;
        let warm = next_f();
        blades.push(FoliageInstanceGpu {
            position: Vec3::new(gx, gy, gz),
            scale: 0.72 + next_f() * 0.55,
            height_mul: (0.75 + next_f() * 1.15) * growth,
            yaw: next_f() * std::f32::consts::TAU,
            phase: next_f() * std::f32::consts::TAU,
            color: [0.56 + warm * 0.42, 0.78 + warm * 0.20, 0.36 + warm * 0.12],
            tip_boost: 0.55 + warm * 0.35,
        });
    }
    blades
}

/// Golden embers drifting upward around the lantern and arches.
fn embers(time_sec: f32) -> Vec<ParticleGpu> {
    let mut rng = Lcg(0x2F6E_2B1D);
    (0..EMBERS)
        .map(|i| {
            let share = i as f32 / EMBERS as f32;
            let angle = i as f32 * 2.399_96;
            let radius = 0.5 + share * 14.0;
            let (start, speed, phase) = (rng.next_f32(), rng.next_f32(), rng.next_f32() * TAU);
            let life = (start + time_sec * (0.035 + speed * 0.05)).fract();
            let sway = (time_sec * 0.8 + phase).sin() * 0.35;
            // Fading at both ends of the climb hides the wrap back to the ground.
            let glow = (life * std::f32::consts::PI).sin();
            ParticleGpu {
                position: Vec3::new(
                    angle.cos() * radius + sway,
                    0.4 + life * 8.5,
                    angle.sin() * radius - 8.0 + sway * 0.6,
                ),
                size: 0.018 + rng.next_f32() * 0.05,
                color: [5.6, 3.2, 0.9, 0.85 * glow],
                additive: true,
                softness: 2.2,
                rotation: phase,
            }
        })
        .collect()
}

/// Rigged guard walking or standing in the ruins.
struct Guard {
    clip: &'static str,
    /// Clip offset in seconds, so equal clips do not move in lockstep.
    offset: f32,
    placement: Placement,
}

/// The CC0 models staged inside the ruins.
struct Cast {
    swordsman: Character,
    guards: Vec<Guard>,
}

impl Cast {
    /// Loads the cast, or returns `None` when the asset submodules are not checked out.
    fn load(
        renderer: &mut GpuSceneRenderer,
        draws: &mut Vec<SceneDrawItem>,
    ) -> EngineResult<Option<Self>> {
        if !third_party(MANNEQUIN)?.is_file()
            || !third_party("gltf-sample-assets/Models/FlightHelmet/glTF")?.is_dir()
        {
            eprintln!("pbr-showcase: third_party assets missing, rendering without CC0 models");
            return Ok(None);
        }
        let helmet = Helmet::load(renderer)?;
        draws.extend(helmet.draws(HELMET_BASE, 0.10, 1.35));
        let guard = |clip, offset, x: f32, z: f32, yaw| Guard {
            clip,
            offset,
            placement: Placement {
                base: Vec3::new(x, terrain_h(x, z) - 0.02, z),
                yaw,
                height: 1.85,
            },
        };
        Ok(Some(Self {
            swordsman: Character::load_swordsman(renderer)?,
            guards: vec![
                guard("Sword_Idle", 0.0, 6.5, 4.4, -0.40),
                guard("Idle_Loop", 0.7, 1.2, -4.6, 0.30),
            ],
        }))
    }

    fn draw(&self, time_sec: f32, frame: &mut FrameDraws) -> EngineResult<()> {
        for guard in &self.guards {
            let time = time_sec + guard.offset;
            self.swordsman
                .draw(guard.clip, time, guard.placement, frame)?;
        }
        Ok(())
    }
}

/// Center and radius of the circle the sentinel walks.
const PATROL_CENTER: Vec3 = Vec3::new(-0.7, 0.0, 6.0);
const PATROL_RADIUS: f32 = 1.7;
const PATROL_SPEED: f32 = 1.25;

/// Procedural knight on patrol, simulated in fixed steps.
struct Sentinel {
    meshes: KnightMeshes,
    knight: Knight,
    steps: u32,
}

impl Sentinel {
    fn new(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
        let (pose, stance) = Self::target(0);
        Ok(Self {
            meshes: KnightMeshes::upload(renderer)?,
            knight: Knight::new(pose, stance, Vec3::new(2.4, 0.0, -1.0), true)?,
            steps: 0,
        })
    }

    /// Animation and stance of the patrol after `steps` simulation steps.
    fn target(steps: u32) -> (HumanoidPose, Stance) {
        let time = steps as f32 * STEP_SEC;
        let angle = time * PATROL_SPEED / PATROL_RADIUS - 3.97;
        let (sin, cos) = angle.sin_cos();
        let ground = PATROL_CENTER + Vec3::new(cos, 0.0, sin) * PATROL_RADIUS;
        let kind = CombatAnimPoseKind::Walk;
        let phase = (time * gait_cycles_per_second(kind, PATROL_SPEED)).fract();
        (
            evaluate_humanoid_pose(kind, phase, PATROL_SPEED, 0.0, [0.0; 2]),
            Stance {
                position: ground.with_y(terrain_h(ground.x, ground.z)),
                yaw: std::f32::consts::PI - angle,
            },
        )
    }

    /// Catches up with `time_sec` and draws the knight.
    fn draw(&mut self, time_sec: f32, frame: &mut FrameDraws) {
        while (self.steps + 1) as f32 * STEP_SEC <= time_sec {
            self.steps += 1;
            let (pose, stance) = Self::target(self.steps);
            self.knight.step(&pose, stance, terrain_h);
        }
        self.meshes.draw(&self.knight, Vec3::ZERO, frame);
    }
}

/// Top of the foreground plinth that carries the helmet.
const HELMET_BASE: Vec3 = Vec3::new(4.7, 1.05, 6.2);

/// Everything needed to render the vista at any time.
struct Ruins {
    draws: Vec<SceneDrawItem>,
    lights: [PointLightGpu; 2],
    lighting: SceneLightingParams,
    grass: GpuMeshId,
    blades: usize,
    cast: Option<Cast>,
    sentinel: Sentinel,
}

impl Ruins {
    fn new(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
        let mut draws = place_props(renderer)?;
        let cast = Cast::load(renderer, &mut draws)?;
        let grass = renderer.upload_mesh(&build_grass_blade_mesh())?;
        let blades = scatter_grass();
        renderer.update_foliage_instances(&blades);
        Ok(Self {
            draws,
            lights: [
                PointLightGpu {
                    position: Vec3::new(0.0, 1.65, -3.5),
                    radius: 18.0,
                    color: [1.0, 0.74, 0.28],
                    intensity: 14.0,
                },
                PointLightGpu {
                    position: Vec3::new(-3.0, 9.0, -28.0),
                    radius: 52.0,
                    color: [1.0, 0.82, 0.36],
                    intensity: 28.0,
                },
            ],
            lighting: SceneLightingParams {
                atmosphere: AtmosphereParams {
                    sun_direction: Vec3::new(-0.76, 0.36, 0.54).normalize(),
                    sun_intensity: 3.4,
                    ambient_intensity: 0.44,
                    ..AtmosphereParams::from_mood(EnvironmentMood::Twilight)
                },
                color_grading: ColorGradingPreset::ErdtreeGold,
                bloom_threshold: 0.82,
                bloom_intensity: 0.42,
                height_fog_falloff: 0.065,
                ..SceneLightingParams::default()
            },
            grass,
            blades: blades.len(),
            cast,
            sentinel: Sentinel::new(renderer)?,
        })
    }

    fn render(&mut self, renderer: &mut GpuSceneRenderer, time_sec: f32) -> EngineResult<Vec<u8>> {
        let mut frame = FrameDraws {
            items: self.draws.clone(),
            ..FrameDraws::default()
        };
        if let Some(cast) = &self.cast {
            cast.draw(time_sec, &mut frame)?;
        }
        self.sentinel.draw(time_sec, &mut frame);
        // A slow dolly keeps parallax alive without leaving the composed view.
        let drift = (time_sec - STILL_TIME) * 0.25;
        renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera: RenderCamera {
                position: Vec3::new(3.8 + drift.sin() * 0.8, 3.0, 11.2),
                target: Vec3::new(0.3, 1.7, -12.0),
                up: Vec3::Y,
                fov_y_rad: 50.0_f32.to_radians(),
                near: 0.2,
                far: 450.0,
            },
            lighting: SceneLightingParams {
                time_sec,
                ..self.lighting
            },
            draw_items: &frame.items,
            skinned_draws: &frame.skinned,
            bone_matrices: &frame.bones,
            point_lights: &self.lights,
            particles: &embers(time_sec),
            foliage_mesh: Some(self.grass),
            ..SceneFrameInput::default()
        })
    }
}

/// Renders one still of the ruins to `output_path`.
pub(crate) fn render_screenshot(output_path: &str) -> EngineResult<()> {
    let start = Instant::now();
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    let mut ruins = Ruins::new(&mut renderer)?;
    let render_start = Instant::now();
    let rgba = ruins.render(&mut renderer, STILL_TIME)?;
    let render_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    let total_ms = start.elapsed().as_secs_f64() * 1000.0;
    GpuSceneRenderer::save_rgba8_png(output_path, WIDTH, HEIGHT, &rgba)?;
    println!(
        "pbr-showcase screenshot ok: path={output_path} size={WIDTH}x{HEIGHT} adapter=\"{}\" backend={} blades={} draws={} render_ms={render_ms:.2} total_ms={total_ms:.2} {}",
        renderer.adapter_name(),
        renderer.backend_name(),
        ruins.blades,
        ruins.draws.len(),
        LumaStats::of(&rgba),
    );
    Ok(())
}

/// Renders the animated ruins `count` times and reports frame times including GPU readback.
pub(crate) fn bench_frames(count: u32) -> EngineResult<()> {
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    let mut ruins = Ruins::new(&mut renderer)?;
    let mut times_ms = Vec::with_capacity(count as usize);
    for frame in 0..WARMUP_FRAMES.saturating_add(count) {
        let start = Instant::now();
        ruins.render(&mut renderer, STILL_TIME + frame as f32 / 60.0)?;
        if frame >= WARMUP_FRAMES {
            times_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let stats = FrameTimes::of(&mut times_ms)
        .ok_or_else(|| EngineError::InvalidArgument("benchmark needs at least one frame".into()))?;
    println!(
        "pbr-showcase bench ok: frames={count} size={WIDTH}x{HEIGHT} adapter=\"{}\" backend={} blades={} {stats}",
        renderer.adapter_name(),
        renderer.backend_name(),
        ruins.blades,
    );
    Ok(())
}

/// Summary of measured frame times in milliseconds.
#[derive(Debug, PartialEq)]
pub(crate) struct FrameTimes {
    avg: f64,
    min: f64,
    p95: f64,
    max: f64,
}

impl FrameTimes {
    /// Sorts and summarizes the samples, or returns `None` without any.
    pub(crate) fn of(times_ms: &mut [f64]) -> Option<Self> {
        times_ms.sort_by(f64::total_cmp);
        let rank = (times_ms.len() * 95).div_ceil(100).saturating_sub(1);
        Some(Self {
            avg: times_ms.iter().sum::<f64>() / times_ms.len() as f64,
            min: *times_ms.first()?,
            p95: *times_ms.get(rank)?,
            max: *times_ms.last()?,
        })
    }
}

impl std::fmt::Display for FrameTimes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "avg_ms={:.2} min_ms={:.2} p95_ms={:.2} max_ms={:.2} avg_fps={:.1}",
            self.avg,
            self.min,
            self.p95,
            self.max,
            1000.0 / self.avg.max(1e-6)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_times_use_the_nearest_rank_percentile() {
        let mut times: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        let expected = FrameTimes {
            avg: 50.5,
            min: 1.0,
            p95: 95.0,
            max: 100.0,
        };
        assert_eq!(FrameTimes::of(&mut times), Some(expected));
        assert_eq!(FrameTimes::of(&mut []), None);
    }

    #[test]
    fn sentinel_faces_along_its_patrol() {
        for steps in [0, 90, 400] {
            let (_, now) = Sentinel::target(steps);
            let (_, next) = Sentinel::target(steps + 1);
            let walked = (next.position - now.position).with_y(0.0) / STEP_SEC;
            assert!((walked.length() - PATROL_SPEED).abs() < 0.02);
            assert!(walked.normalize().dot(now.forward()) > 0.99);
        }
    }

    #[test]
    fn embers_stay_finite_and_above_the_ground() {
        for step in 0..20 {
            for ember in embers(step as f32 * 7.3) {
                assert!(ember.position.is_finite() && ember.position.y >= 0.4);
                assert!((0.0..=1.0).contains(&ember.color[3]));
            }
        }
    }
}
