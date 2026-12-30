//! Studio renders of the pinned CC0 assets: FlightHelmet, rigged knight, and the full cast.

use std::path::Path;
use std::time::Instant;

use pp_base::{EngineResult, Mat4, Vec3};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, GpuMeshId, GpuSceneRenderer,
    MaterialAtlasId, PointLightGpu, RenderCamera, RenderSettings, SceneDrawItem, SceneFrameInput,
    SceneLightingParams, SkinnedDrawItem, build_box_mesh, build_cylinder_mesh,
};

use crate::assets::{Character, Helmet, Placement};

/// Width of every gallery render in pixels.
pub(crate) const WIDTH: u32 = 1280;
/// Height of every gallery render in pixels.
pub(crate) const HEIGHT: u32 = 720;
/// Top of the round display plinth.
const PLINTH_TOP: f32 = 0.42;
const KNIGHT: &str = "blocky_03_knight";
/// Every rigged character with the clip and phase that shows it best.
const CAST: [(&str, &str, f32); 8] = [
    ("blocky_08_robot", "dance", 0.30),
    ("blocky_09_zombie", "walk", 0.25),
    ("blocky_01_hero", "run", 0.10),
    (KNIGHT, "punch", 0.45),
    ("blocky_05_wizard", "cheer", 0.35),
    ("blocky_06_pirate", "jump", 0.40),
    ("blocky_07_astronaut", "wave", 0.45),
    ("blocky_19_princess", "idle", 0.50),
];
/// Frames of the run cycle filmstrip.
const CYCLE_FRAMES: usize = 7;

/// Neutral stage shared by all gallery shots.
struct Studio {
    floor: GpuMeshId,
    plinth: GpuMeshId,
    lighting: SceneLightingParams,
    lights: [PointLightGpu; 3],
}

impl Studio {
    fn new(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
        let floor = build_box_mesh(
            Vec3::new(40.0, 0.2, 40.0),
            [0.20, 0.19, 0.18, 1.0],
            0.62,
            0.0,
            [0.0; 3],
        );
        let plinth = build_cylinder_mesh(
            1.12,
            1.05,
            PLINTH_TOP,
            64,
            [0.30, 0.28, 0.25, 1.0],
            [0.60, 0.0],
            [0.0; 3],
        );
        let light = |x, y, z, radius, color, intensity| PointLightGpu {
            position: Vec3::new(x, y, z),
            radius,
            color,
            intensity,
        };
        Ok(Self {
            floor: renderer.upload_mesh(&floor)?,
            plinth: renderer.upload_mesh(&plinth)?,
            lighting: SceneLightingParams {
                atmosphere: AtmosphereParams {
                    sun_direction: Vec3::new(-0.80, 0.55, 0.42).normalize(),
                    sun_intensity: 3.2,
                    fog_density: 0.010,
                    ..AtmosphereParams::from_mood(EnvironmentMood::Twilight)
                },
                color_grading: ColorGradingPreset::Neutral,
                bloom_threshold: 1.1,
                bloom_intensity: 0.22,
                time_sec: 1.0,
                ..SceneLightingParams::default()
            },
            // Warm key, cool fill, and a rim from behind to separate silhouettes.
            lights: [
                light(3.2, 3.8, 3.6, 16.0, [1.0, 0.88, 0.70], 9.0),
                light(-3.8, 2.5, 2.0, 14.0, [0.55, 0.70, 1.0], 6.0),
                light(-1.6, 3.4, -3.4, 12.0, [1.0, 0.78, 0.52], 13.0),
            ],
        })
    }

    fn floor(&self) -> SceneDrawItem {
        SceneDrawItem::new(
            self.floor,
            Mat4::from_translation(Vec3::new(0.0, -0.2, 0.0)),
        )
        .with_material(MaterialAtlasId::FlagstoneBronze as u32)
    }

    fn plinth(&self) -> SceneDrawItem {
        SceneDrawItem::new(
            self.plinth,
            Mat4::from_translation(Vec3::new(0.0, PLINTH_TOP * 0.5, 0.0)),
        )
    }
}

/// One gallery picture.
struct Shot<'a> {
    file: &'a str,
    eye: Vec3,
    target: Vec3,
    fov_deg: f32,
    draws: &'a [SceneDrawItem],
    skinned: &'a [SkinnedDrawItem],
    bones: &'a [Mat4],
}

impl Shot<'_> {
    fn render(
        &self,
        renderer: &mut GpuSceneRenderer,
        studio: &Studio,
        out_dir: &Path,
        details: &str,
    ) -> EngineResult<()> {
        let start = Instant::now();
        let rgba = renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera: RenderCamera {
                position: self.eye,
                target: self.target,
                fov_y_rad: self.fov_deg.to_radians(),
                near: 0.1,
                far: 160.0,
                ..RenderCamera::default()
            },
            lighting: studio.lighting,
            draw_items: self.draws,
            skinned_draws: self.skinned,
            bone_matrices: self.bones,
            point_lights: &studio.lights,
            ..SceneFrameInput::default()
        })?;
        save_shot(&out_dir.join(self.file), &rgba, start, "cc0", details)
    }
}

/// Writes one finished picture and prints its receipt line.
pub(crate) fn save_shot(
    path: &Path,
    rgba: &[u8],
    start: Instant,
    kind: &str,
    details: &str,
) -> EngineResult<()> {
    let render_ms = start.elapsed().as_secs_f64() * 1000.0;
    GpuSceneRenderer::save_rgba8_png(path, WIDTH, HEIGHT, rgba)?;
    let luma = LumaStats::of(rgba);
    println!(
        "{kind} render ok: path={} {details} render_ms={render_ms:.2} {luma}",
        path.display()
    );
    Ok(())
}

/// Rec. 709 luma range of an 8-bit frame.
pub(crate) struct LumaStats {
    min: f32,
    avg: f64,
    max: f32,
}

impl LumaStats {
    /// Measures packed RGBA8 pixels.
    pub(crate) fn of(rgba: &[u8]) -> Self {
        let pixels = rgba.as_chunks::<4>().0;
        let mut stats = Self {
            min: 255.0,
            avg: 0.0,
            max: 0.0,
        };
        for px in pixels {
            let [r, g, b] = [px[0], px[1], px[2]].map(f32::from);
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            stats.min = stats.min.min(luma);
            stats.max = stats.max.max(luma);
            stats.avg += f64::from(luma);
        }
        stats.avg /= pixels.len().max(1) as f64;
        stats
    }
}

impl std::fmt::Display for LumaStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "luma_min={:.1} luma_avg={:.1} luma_max={:.1}",
            self.min, self.avg, self.max
        )
    }
}

/// Renders every gallery shot into `out_dir`.
pub(crate) fn render_gallery(out_dir: &str) -> EngineResult<()> {
    let out_dir = Path::new(out_dir);
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    renderer.set_settings(RenderSettings {
        cloud_coverage: 0.30,
        ..RenderSettings::default()
    });
    let studio = Studio::new(&mut renderer)?;

    let helmet = Helmet::load(&mut renderer)?;
    let mut draws = vec![studio.floor(), studio.plinth()];
    draws.extend(helmet.draws(Vec3::new(0.0, PLINTH_TOP, 0.0), 0.42, 1.9));
    Shot {
        file: "m15_cc0_flight_helmet.png",
        eye: Vec3::new(0.0, 1.75, 3.9),
        target: Vec3::new(0.0, 1.30, 0.0),
        fov_deg: 36.0,
        draws: &draws,
        skinned: &[],
        bones: &[],
    }
    .render(
        &mut renderer,
        &studio,
        out_dir,
        &format!(
            "asset=FlightHelmet tris={} textures={}",
            helmet.triangles, helmet.textures
        ),
    )?;

    let cast = CAST
        .iter()
        .map(|(stem, clip, phase)| {
            Ok((Character::load(&mut renderer, stem)?, *stem, *clip, *phase))
        })
        .collect::<EngineResult<Vec<_>>>()?;

    let mut bones = Vec::new();
    let mut lineup = Vec::new();
    let mut triangles = 0;
    for (slot, (character, _, clip, phase)) in cast.iter().enumerate() {
        let x = (slot as f32 - (cast.len() - 1) as f32 * 0.5) * 1.36;
        let placement = Placement {
            // A shallow arc keeps the outer characters facing the camera.
            base: Vec3::new(x, 0.0, x * x * 0.045 - 0.6),
            yaw: -x * 0.07,
            height: 1.75,
        };
        let time = character.clip_duration(clip)? * phase;
        lineup.push(character.pose(clip, time, placement, &mut bones)?);
        triangles += character.triangles;
    }
    Shot {
        file: "cc0_character_cast.png",
        eye: Vec3::new(0.0, 2.0, 10.7),
        target: Vec3::new(0.0, 1.0, 0.0),
        fov_deg: 34.0,
        draws: &[studio.floor()],
        skinned: &lineup,
        bones: &bones,
    }
    .render(
        &mut renderer,
        &studio,
        out_dir,
        &format!("asset=cast characters={} tris={triangles}", cast.len()),
    )?;

    if let Some((knight, ..)) = cast.iter().find(|(_, stem, ..)| *stem == KNIGHT) {
        let mut bones = Vec::new();
        let hero = Placement {
            base: Vec3::new(0.0, PLINTH_TOP, 0.0),
            yaw: 0.32,
            height: 1.9,
        };
        let draw = knight.pose("wave", 0.35, hero, &mut bones)?;
        Shot {
            file: "m15_cc0_rigged_knight.png",
            eye: Vec3::new(0.0, 1.8, 4.3),
            target: Vec3::new(0.0, 1.30, 0.0),
            fov_deg: 36.0,
            draws: &[studio.floor(), studio.plinth()],
            skinned: &[draw],
            bones: &bones,
        }
        .render(
            &mut renderer,
            &studio,
            out_dir,
            &format!(
                "asset={KNIGHT} clip=wave joints={} tris={}",
                knight.joints(),
                knight.triangles
            ),
        )?;

        let period = knight.clip_duration("run")?;
        let mut bones = Vec::new();
        let mut strip = Vec::with_capacity(CYCLE_FRAMES);
        for frame in 0..CYCLE_FRAMES {
            let placement = Placement {
                base: Vec3::new((frame as f32 - 3.0) * 1.42, 0.0, 0.0),
                yaw: 1.15,
                height: 1.75,
            };
            let time = period * frame as f32 / CYCLE_FRAMES as f32;
            strip.push(knight.pose("run", time, placement, &mut bones)?);
        }
        Shot {
            file: "cc0_knight_run_cycle.png",
            eye: Vec3::new(0.0, 1.7, 9.2),
            target: Vec3::new(0.0, 0.95, 0.0),
            fov_deg: 34.0,
            draws: &[studio.floor()],
            skinned: &strip,
            bones: &bones,
        }
        .render(
            &mut renderer,
            &studio,
            out_dir,
            &format!("asset={KNIGHT} clip=run frames={CYCLE_FRAMES}"),
        )?;
    }
    Ok(())
}
