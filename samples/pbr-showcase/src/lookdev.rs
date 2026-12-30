//! Comparison sheets that isolate one renderer feature per picture.

use std::path::Path;
use std::time::Instant;

use pp_base::{EngineResult, Mat4, Vec3};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, GpuMeshId, GpuSceneRenderer,
    MaterialAtlasId, MeshData, ParticleGpu, PointLightGpu, RenderCamera, RenderSettings,
    RibbonVertex, SceneDrawItem, SceneFrameInput, SceneLightingParams, SurfaceLobe, Tonemapper,
    atmosphere_at_time, build_box_mesh, build_ruin_arch_mesh, build_sphere_mesh,
    build_terrain_mesh,
};

use crate::gallery::{HEIGHT, WIDTH, save_shot};
use crate::knight::FrameDraws;

/// Lobes in the left-to-right order of the lobe sheet.
const LOBES: [SurfaceLobe; 4] = [
    SurfaceLobe::Standard,
    SurfaceLobe::Subsurface,
    SurfaceLobe::Clearcoat,
    SurfaceLobe::Cloth,
];
/// Solar hours of the sky sheet.
const HOURS: [(f32, &str); 4] = [
    (6.4, "dawn"),
    (12.0, "noon"),
    (17.8, "dusk"),
    (23.0, "night"),
];
const SLASH_SEGMENTS: usize = 40;

/// Camera with the clip range shared by every sheet.
pub(crate) fn camera(position: Vec3, target: Vec3, fov_deg: f32) -> RenderCamera {
    RenderCamera {
        position,
        target,
        fov_y_rad: fov_deg.to_radians(),
        near: 0.1,
        far: 260.0,
        ..RenderCamera::default()
    }
}

/// Neutral grading so a sheet shows shading rather than a color preset.
pub(crate) fn neutral(atmosphere: AtmosphereParams) -> SceneLightingParams {
    SceneLightingParams {
        atmosphere,
        color_grading: ColorGradingPreset::Neutral,
        bloom_threshold: 1.1,
        bloom_intensity: 0.22,
        ..SceneLightingParams::default()
    }
}

/// Wall segments along the sunlit side of the hall.
const HALL_BAYS: usize = 10;

/// Renderer, output folder, and shared floor of all sheets.
pub(crate) struct Lookdev<'a> {
    renderer: GpuSceneRenderer,
    out_dir: &'a Path,
    /// Prefix of every receipt line.
    kind: &'a str,
    floor: SceneDrawItem,
}

impl<'a> Lookdev<'a> {
    pub(crate) fn new(out_dir: &'a Path, kind: &'a str) -> EngineResult<Self> {
        let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
        let slab = build_box_mesh(
            Vec3::new(60.0, 0.2, 60.0),
            [0.20, 0.19, 0.18, 1.0],
            0.62,
            0.0,
            [0.0; 3],
        );
        let floor = SceneDrawItem::new(
            renderer.upload_mesh(&slab)?,
            Mat4::from_translation(Vec3::new(0.0, -0.2, 0.0)),
        )
        .with_material(MaterialAtlasId::FlagstoneBronze as u32);
        Ok(Self {
            renderer,
            out_dir,
            kind,
            floor,
        })
    }

    pub(crate) fn renderer(&mut self) -> &mut GpuSceneRenderer {
        &mut self.renderer
    }

    pub(crate) fn upload(&mut self, mesh: &MeshData) -> EngineResult<GpuMeshId> {
        self.renderer.upload_mesh(mesh)
    }

    /// Draw lists holding only the floor.
    pub(crate) fn frame(&self) -> FrameDraws {
        FrameDraws {
            items: vec![self.floor],
            ..FrameDraws::default()
        }
    }

    fn sphere(
        &mut self,
        color: [f32; 3],
        roughness: f32,
        emissive: [f32; 3],
    ) -> EngineResult<GpuMeshId> {
        let [r, g, b] = color;
        let mesh = build_sphere_mesh(0.6, 48, 72, [r, g, b, 1.0], roughness, 0.0, emissive);
        self.renderer.upload_mesh(&mesh)
    }

    pub(crate) fn shoot(
        &mut self,
        file: &str,
        details: &str,
        input: &SceneFrameInput,
    ) -> EngineResult<()> {
        let start = Instant::now();
        let rgba = self.renderer.render_frame_to_rgba8(input)?;
        save_shot(&self.out_dir.join(file), &rgba, start, self.kind, details)
    }

    /// One row lit from the front and one from behind, one column per lobe.
    fn lobes(&mut self) -> EngineResult<()> {
        let skin = self.sphere([0.42, 0.11, 0.07], 0.42, [0.0; 3])?;
        for (file, sun) in [
            ("lobes_front_lit.png", Vec3::new(0.45, 0.60, 0.66)),
            ("lobes_back_lit.png", Vec3::new(0.55, 0.45, -0.70)),
        ] {
            let mut draws = vec![self.floor];
            draws.extend(LOBES.iter().enumerate().map(|(slot, lobe)| {
                let x = (slot as f32 - 1.5) * 1.5;
                SceneDrawItem::new(skin, Mat4::from_translation(Vec3::new(x, 0.6, 0.0)))
                    .with_lobe(*lobe)
            }));
            let atmosphere = AtmosphereParams {
                sun_direction: sun.normalize(),
                sun_intensity: 3.0,
                ..AtmosphereParams::from_mood(EnvironmentMood::Twilight)
            };
            self.shoot(
                file,
                "lobes=standard,subsurface,clearcoat,cloth",
                &SceneFrameInput {
                    camera: camera(Vec3::new(0.0, 1.3, 6.4), Vec3::new(0.0, 0.6, 0.0), 32.0),
                    lighting: neutral(atmosphere),
                    draw_items: &draws,
                    ..SceneFrameInput::default()
                },
            )?;
        }
        Ok(())
    }

    /// Moss ground climbing through a slope into a vertical cliff without UV seams.
    fn triplanar(&mut self) -> EngineResult<()> {
        let cliff = self.renderer.upload_mesh(&build_cliff()?)?;
        let draws = [SceneDrawItem::new(cliff, Mat4::IDENTITY)
            .with_material(MaterialAtlasId::MossEarth as u32)];
        self.shoot(
            "triplanar_cliff.png",
            "material=MossEarth splat=SlateCliff",
            &SceneFrameInput {
                camera: camera(Vec3::new(-7.0, 4.2, 13.0), Vec3::new(1.0, 3.2, -4.0), 46.0),
                lighting: neutral(atmosphere_at_time(9.5)),
                draw_items: &draws,
                ..SceneFrameInput::default()
            },
        )
    }

    /// Alpha-blended smoke between colored lamps, plus an HDR sword slash, at night.
    fn effects(&mut self) -> EngineResult<()> {
        let lamp = |x, color| PointLightGpu {
            position: Vec3::new(x, 1.1, 0.4),
            radius: 5.0,
            color,
            intensity: 9.0,
        };
        let lights = [lamp(-3.0, [1.0, 0.30, 0.12]), lamp(3.0, [0.15, 0.45, 1.0])];
        let smoke: Vec<_> = (0..90)
            .map(|i| {
                let t = i as f32 / 89.0;
                let swirl = i as f32 * 2.399;
                ParticleGpu {
                    position: Vec3::new(
                        (t - 0.5) * 7.4 + swirl.cos() * 0.35,
                        0.7 + 0.5 * swirl.sin() + 0.4 * (t * 9.0).sin(),
                        -0.6 + 0.4 * (swirl * 1.7).cos(),
                    ),
                    size: 0.85,
                    color: [0.55, 0.55, 0.58, 0.10],
                    additive: false,
                    softness: 1.4,
                    rotation: swirl,
                }
            })
            .collect();
        let slash = build_slash();
        let draws = [self.floor];
        self.shoot(
            "smoke_and_slash.png",
            &format!("particles={} ribbon_vertices={}", smoke.len(), slash.len()),
            &SceneFrameInput {
                camera: camera(Vec3::new(0.0, 1.9, 7.4), Vec3::new(0.0, 1.1, 0.0), 40.0),
                lighting: SceneLightingParams {
                    bloom_intensity: 0.34,
                    ..neutral(atmosphere_at_time(23.0))
                },
                draw_items: &draws,
                point_lights: &lights,
                particles: &smoke,
                ribbon_vertices: &slash,
                ..SceneFrameInput::default()
            },
        )
    }

    /// The same saturated emitters through both display transforms.
    fn tonemappers(&mut self) -> EngineResult<()> {
        let mut draws = vec![self.floor];
        let hues = [
            [1.0, 0.05, 0.03],
            [1.0, 0.45, 0.03],
            [0.05, 1.0, 0.10],
            [0.03, 0.12, 1.0],
            [0.80, 0.05, 1.0],
        ];
        for (row, exposure) in [(0, 0.6), (1, 3.0), (2, 12.0)] {
            for (column, hue) in hues.iter().enumerate() {
                let id = self.sphere([0.02; 3], 0.9, hue.map(|channel| channel * exposure))?;
                let at = Vec3::new((column as f32 - 2.0) * 1.4, 0.6 + row as f32 * 1.3, 0.0);
                draws.push(SceneDrawItem::new(id, Mat4::from_translation(at)));
            }
        }
        for (file, tonemapper) in [
            ("tonemap_aces.png", Tonemapper::Aces),
            ("tonemap_agx.png", Tonemapper::AgX),
        ] {
            self.renderer.set_settings(RenderSettings {
                tonemapper,
                ..RenderSettings::default()
            });
            self.shoot(
                file,
                &format!("tonemapper={tonemapper:?} emissive=0.6,3,12"),
                &SceneFrameInput {
                    camera: camera(Vec3::new(0.0, 2.0, 8.4), Vec3::new(0.0, 1.9, 0.0), 36.0),
                    lighting: neutral(atmosphere_at_time(17.8)),
                    draw_items: &draws,
                    ..SceneFrameInput::default()
                },
            )?;
        }
        self.renderer.set_settings(RenderSettings::default());
        Ok(())
    }

    /// One arch under the physical sky at four hours.
    fn hours(&mut self) -> EngineResult<()> {
        let arch = self
            .renderer
            .upload_mesh(&build_ruin_arch_mesh(8.4, 9.6, 0.92))?;
        let draws = [self.floor, SceneDrawItem::new(arch, Mat4::IDENTITY)];
        for (hour, name) in HOURS {
            let atmosphere = atmosphere_at_time(hour);
            // Face the key light so sun shafts and the moon stay in view.
            let toward = atmosphere.sun_direction * Vec3::new(1.0, 0.0, 1.0);
            let ahead = (toward + Vec3::new(0.0, 0.0, -0.35)).normalize_or(Vec3::NEG_Z);
            self.shoot(
                &format!("sky_{name}.png"),
                &format!("hour={hour}"),
                &SceneFrameInput {
                    camera: camera(
                        ahead * -17.0 + Vec3::new(0.0, 2.2, 0.0),
                        ahead * 10.0 + Vec3::new(0.0, 6.0, 0.0),
                        52.0,
                    ),
                    lighting: neutral(atmosphere),
                    draw_items: &draws,
                    ..SceneFrameInput::default()
                },
            )?;
        }
        Ok(())
    }

    /// Sun falling through the gaps of a roofed hall, without and with sun shafts.
    fn sun_shafts(&mut self) -> EngineResult<()> {
        let mut draws = vec![self.floor];
        let mut block = |half_extents: Vec3, at: Vec3| -> EngineResult<()> {
            let stone = build_box_mesh(half_extents, [0.40, 0.37, 0.34, 1.0], 0.9, 0.0, [0.0; 3]);
            let mesh = self.renderer.upload_mesh(&stone)?;
            draws.push(
                SceneDrawItem::new(mesh, Mat4::from_translation(at))
                    .with_material(MaterialAtlasId::WeatheredStone as u32),
            );
            Ok(())
        };
        for bay in 0..HALL_BAYS {
            let z = 6.0 - 4.0 * bay as f32;
            block(Vec3::new(0.3, 3.5, 1.3), Vec3::new(4.5, 3.5, z))?;
        }
        block(Vec3::new(0.3, 3.5, 24.0), Vec3::new(-4.5, 3.5, -10.0))?;
        block(Vec3::new(5.0, 0.3, 24.0), Vec3::new(0.0, 7.3, -10.0))?;
        block(Vec3::new(5.0, 3.5, 0.3), Vec3::new(0.0, 3.5, -30.0))?;
        let atmosphere = AtmosphereParams {
            sun_direction: Vec3::new(0.66, 0.42, -0.62).normalize(),
            sun_intensity: 7.0,
            ambient_intensity: 0.12,
            fog_density: 0.020,
            ..AtmosphereParams::from_mood(EnvironmentMood::Twilight)
        };
        for (name, enable_god_rays) in [("off", false), ("on", true)] {
            self.shoot(
                &format!("god_rays_{name}.png"),
                &format!("bays={HALL_BAYS} god_rays={enable_god_rays}"),
                &SceneFrameInput {
                    camera: camera(Vec3::new(-2.6, 1.8, 7.0), Vec3::new(1.2, 2.9, -8.0), 58.0),
                    lighting: SceneLightingParams {
                        enable_god_rays,
                        ..neutral(atmosphere)
                    },
                    draw_items: &draws,
                    ..SceneFrameInput::default()
                },
            )?;
        }
        Ok(())
    }
}

/// Terrain rising from flat ground to a near-vertical wall.
fn build_cliff() -> EngineResult<MeshData> {
    let grid = 65_u32;
    let cell = 0.4_f32;
    let half = (grid - 1) as f32 * 0.5 * cell;
    let mut heights = Vec::with_capacity((grid * grid) as usize);
    for z in 0..grid {
        for x in 0..grid {
            let wx = x as f32 * cell - half;
            let wz = z as f32 * cell - half;
            let edge = -3.0 + (wx * 0.45).sin() * 1.6 + (wx * 1.3).sin() * 0.35;
            let wall = ((edge - wz) / 2.2).clamp(0.0, 1.0);
            let ground = (wx * 0.5).sin() * (wz * 0.4).cos() * 0.25;
            heights.push(ground + wall * wall * (3.0 - 2.0 * wall) * 7.0);
        }
    }
    let weights = vec![[1.0, 0.0, 0.0, 0.0]; heights.len()];
    build_terrain_mesh(grid, grid, cell, &heights, &weights)
}

/// Triangle list of a sword arc whose fresh edge glows above display white.
fn build_slash() -> Vec<RibbonVertex> {
    let edge = |u: f32, v: f32| {
        let angle = 0.25 + u * 2.6;
        let reach = 1.25 + v * 0.75;
        let fade = 1.0 - u;
        RibbonVertex {
            pos: [angle.cos() * reach, 1.2 + angle.sin() * reach * 0.8, 0.9],
            uv: [u, v],
            color: [3.0 * fade, 1.7 * fade, 0.6 * fade, 0.9 * fade],
        }
    };
    (0..SLASH_SEGMENTS)
        .flat_map(|segment| {
            let from = segment as f32 / SLASH_SEGMENTS as f32;
            let to = (segment + 1) as f32 / SLASH_SEGMENTS as f32;
            [
                (from, 0.0),
                (from, 1.0),
                (to, 1.0),
                (from, 0.0),
                (to, 1.0),
                (to, 0.0),
            ]
        })
        .map(|(u, v)| edge(u, v))
        .collect()
}

/// Renders every comparison sheet into `out_dir`.
pub(crate) fn render_lookdev(out_dir: &str) -> EngineResult<()> {
    let mut lookdev = Lookdev::new(Path::new(out_dir), "lookdev")?;
    lookdev.lobes()?;
    lookdev.triplanar()?;
    lookdev.effects()?;
    lookdev.tonemappers()?;
    lookdev.hours()?;
    lookdev.sun_shafts()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_is_a_closed_triangle_list_hotter_than_display_white() {
        let slash = build_slash();
        assert_eq!(slash.len(), SLASH_SEGMENTS * 6);
        assert!(slash.iter().any(|vertex| vertex.color[0] > 1.0));
    }

    #[test]
    fn cliff_spans_flat_ground_and_a_steep_wall() {
        let cliff = build_cliff().expect("cliff mesh builds");
        let up = |vertex: &pp_render::PbrVertex| vertex.normal[1];
        assert!(cliff.vertices.iter().any(|vertex| up(vertex) > 0.95));
        assert!(cliff.vertices.iter().any(|vertex| up(vertex) < 0.35));
    }
}
