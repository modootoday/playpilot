//! Studio renders of the pinned CC0 assets: FlightHelmet, rigged knight, and the full cast.

use std::path::Path;
use std::time::Instant;

use pp_anim::{
    FootGroundContact, FootLocker, RigFootSurface, RigJointMask, RigLegs, RigPlayback,
    RigTransition,
};
use pp_base::{EngineError, EngineResult, Mat4, Vec3};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, GpuMeshId, GpuSceneRenderer,
    MaterialAtlasId, MeshData, PbrVertex, PointLightGpu, RenderCamera, RenderSettings,
    SceneDrawItem, SceneFrameInput, SceneLightingParams, SkinnedDrawItem, build_box_mesh,
    build_cylinder_mesh,
};

use crate::assets::{Character, Helmet, Placement};
use crate::knight::FrameDraws;
use crate::ruins::FrameTimes;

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
pub(crate) struct Studio {
    floor: GpuMeshId,
    plinth: GpuMeshId,
    lighting: SceneLightingParams,
    lights: [PointLightGpu; 3],
}

impl Studio {
    pub(crate) fn new(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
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

    pub(crate) fn floor(&self) -> SceneDrawItem {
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
pub(crate) struct Shot<'a> {
    file: &'a str,
    eye: Vec3,
    target: Vec3,
    fov_deg: f32,
    draws: &'a [SceneDrawItem],
    skinned: &'a [SkinnedDrawItem],
    bones: &'a [Mat4],
}

impl Shot<'_> {
    pub(crate) fn input<'a>(&'a self, studio: &'a Studio) -> SceneFrameInput<'a> {
        SceneFrameInput {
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
        }
    }

    fn render(
        &self,
        renderer: &mut GpuSceneRenderer,
        studio: &Studio,
        out_dir: &Path,
        details: &str,
    ) -> EngineResult<()> {
        let start = Instant::now();
        let rgba = renderer.render_frame_to_rgba8(&self.input(studio))?;
        save_shot(&out_dir.join(self.file), &rgba, start, "cc0", details)
    }
}

/// Lines up evenly spaced moments of the first `part` of `clip`, seen from the side.
fn filmstrip(
    studio: &Studio,
    character: &Character,
    clip: &str,
    part: f32,
    spacing: f32,
) -> EngineResult<FrameDraws> {
    let mut frame = FrameDraws {
        items: vec![studio.floor()],
        ..FrameDraws::default()
    };
    let length = character.clip_duration(clip)? * part;
    for index in 0..CYCLE_FRAMES {
        let from_middle = index as f32 - (CYCLE_FRAMES - 1) as f32 * 0.5;
        let placement = Placement {
            base: Vec3::new(from_middle * spacing, 0.0, 0.0),
            yaw: 1.15,
            height: 1.75,
        };
        let time = length * index as f32 / CYCLE_FRAMES as f32;
        character.draw(clip, time, placement, &mut frame)?;
    }
    Ok(frame)
}

impl FrameDraws {
    /// Frames this content for `file`.
    pub(crate) fn view<'a>(
        &'a self,
        file: &'a str,
        eye: Vec3,
        target: Vec3,
        fov_deg: f32,
    ) -> Shot<'a> {
        Shot {
            file,
            eye,
            target,
            fov_deg,
            draws: &self.items,
            skinned: &self.skinned,
            bones: &self.bones,
        }
    }

    /// Frames a filmstrip on the studio floor.
    fn shot<'a>(&'a self, file: &'a str) -> Shot<'a> {
        let (eye, target) = (Vec3::new(0.0, 1.7, 9.2), Vec3::new(0.0, 0.95, 0.0));
        self.view(file, eye, target, 34.0)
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

/// Renders the textured human at `model` into `out_dir` and times it while its
/// clips change through blended transitions.
pub(crate) fn render_character(model: &str, out_dir: &str) -> EngineResult<()> {
    const TIMED_FRAMES: u32 = 240;
    let out_dir = Path::new(out_dir);
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    let mut studio = Studio::new(&mut renderer)?;
    // Skin needs a gentler key than steel and stone.
    studio.lighting.atmosphere.sun_intensity = 2.2;
    let person = Character::load_person(&mut renderer, Path::new(model))?;
    let details = format!("joints={} tris={}", person.joints(), person.triangles);
    let stand = |yaw| Placement {
        base: Vec3::ZERO,
        yaw,
        height: 1.80,
    };
    let pose = |clip, time, yaw| -> EngineResult<FrameDraws> {
        let mut frame = FrameDraws {
            items: vec![studio.floor()],
            ..FrameDraws::default()
        };
        person.draw(clip, time, stand(yaw), &mut frame)?;
        Ok(frame)
    };
    for (file, yaw, eye, target, fov_deg) in [
        (
            "character_face.png",
            0.35,
            Vec3::new(0.0, 1.52, 1.35),
            Vec3::new(0.0, 1.56, 0.0),
            17.0,
        ),
        (
            "character_body.png",
            0.45,
            Vec3::new(0.0, 1.3, 4.6),
            Vec3::new(0.0, 0.92, 0.0),
            26.0,
        ),
    ] {
        let frame = pose("Idle_Loop", 0.6, yaw)?;
        frame
            .view(file, eye, target, fov_deg)
            .render(&mut renderer, &studio, out_dir, &details)?;
    }
    let strip = filmstrip(&studio, &person, "Walk_Loop", 1.0, 1.42)?;
    strip
        .shot("character_walk.png")
        .render(&mut renderer, &studio, out_dir, &details)?;

    let mut player = person.player();
    let transitions = [
        ("Idle_Loop", RigTransition::Cut),
        ("Walk_Loop", RigTransition::Crossfade { duration_sec: 0.25 }),
        (
            "Jog_Fwd_Loop",
            RigTransition::Inertialize {
                half_life_sec: 0.08,
            },
        ),
        ("Idle_Loop", RigTransition::Crossfade { duration_sec: 0.4 }),
    ];
    let mut times_ms = Vec::with_capacity(TIMED_FRAMES as usize);
    for index in 0..TIMED_FRAMES + 30 {
        let start = Instant::now();
        if index % 60 == 0 {
            let (clip, transition) = transitions[index as usize / 60 % transitions.len()];
            let playback = RigPlayback {
                transition,
                ..RigPlayback::default()
            };
            player.play(person.clip(clip)?, playback)?;
        }
        player.advance(1.0 / 60.0);
        let mut frame = FrameDraws {
            items: vec![studio.floor()],
            ..FrameDraws::default()
        };
        person.draw_pose(&player, stand(0.35), &mut frame);
        let (eye, target) = (Vec3::new(0.0, 1.5, 2.4), Vec3::new(0.0, 1.2, 0.0));
        renderer.render_frame_to_rgba8(&frame.view("", eye, target, 30.0).input(&studio))?;
        if index >= 30 {
            times_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    if let Some(stats) = FrameTimes::of(&mut times_ms) {
        println!("character frames ok: frames={TIMED_FRAMES} size={WIDTH}x{HEIGHT} {stats}");
    }
    Ok(())
}

/// Renders a neutral upper-body override on the existing pinned CC0 character.
/// The default gallery and all existing playback paths are unchanged.
pub(crate) fn render_masked_animation(out_dir: &str) -> EngineResult<()> {
    let out_dir = Path::new(out_dir);
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    let studio = Studio::new(&mut renderer)?;
    let person = Character::load(&mut renderer, "blocky_01_hero")?;
    let mut layered = person.player();
    let mut baseline = person.player();
    let rig = layered.rig().clone();
    // Explicit sample-only policy: neck/head and both shoulder subtrees.
    // Keep hips, spine ancestors and the independent leg chains untouched.
    let names = [
        "mixamorig:Neck",
        "mixamorig:Head",
        "mixamorig:LeftShoulder",
        "mixamorig:LeftArm",
        "mixamorig:LeftForeArm",
        "mixamorig:LeftHand",
        "mixamorig:RightShoulder",
        "mixamorig:RightArm",
        "mixamorig:RightForeArm",
        "mixamorig:RightHand",
    ];
    let mut weights = vec![0.0; rig.joints().len()];
    for name in names {
        let i = rig
            .joint_index(name)
            .ok_or_else(|| EngineError::InvalidArgument(format!("gallery rig missing {name}")))?;
        weights[i] = 1.0;
    }
    let mask = RigJointMask::new(rig, weights)?;
    let idle = person.clip("idle")?;
    let placement = Placement {
        base: Vec3::ZERO,
        yaw: 0.35,
        height: 1.8,
    };
    let mut pairs = 0;
    let mut unchanged_checks = 0;
    let mut upper_matrix_changes = 0;
    for index in 0..120 {
        if index == 0 || index == 60 {
            let clip = person.clip(if index == 0 { "walk" } else { "run" })?;
            let playback = RigPlayback {
                transition: if index == 0 {
                    RigTransition::Cut
                } else {
                    RigTransition::Inertialize {
                        half_life_sec: 0.08,
                    }
                },
                ..RigPlayback::default()
            };
            baseline.play(clip, playback)?;
            layered.play(clip, playback)?;
        }
        baseline.advance(1.0 / 60.0);
        layered.advance(1.0 / 60.0);
        if baseline.pose() != layered.pose()
            || baseline.skin_matrices() != layered.skin_matrices()
            || baseline.current() != layered.current()
        {
            return Err(EngineError::InvalidArgument(
                "override changed base playback".into(),
            ));
        }
        layered.override_masked(idle, 0.35, &mask, 0.75)?;
        for (i, &weight) in mask.weights().iter().enumerate() {
            if weight == 0.0 {
                if layered.effective_pose()[i] != baseline.pose()[i]
                    || layered.joint_matrices()[i] != baseline.joint_matrices()[i]
                    || layered.skin_matrices()[i] != baseline.skin_matrices()[i]
                {
                    return Err(EngineError::InvalidArgument(format!(
                        "unselected gallery joint {i} changed"
                    )));
                }
                unchanged_checks += 1;
            } else if layered.skin_matrices()[i] != baseline.skin_matrices()[i] {
                upper_matrix_changes += 1;
            }
        }

        if index == 30 || index == 90 {
            let phase = if index == 30 { "walk" } else { "run" };
            let mut draw = |player: &pp_anim::RiggedSkeletonPlayer| -> EngineResult<Vec<u8>> {
                let mut frame = FrameDraws {
                    items: vec![studio.floor()],
                    ..Default::default()
                };
                person.draw_pose(player, placement, &mut frame);
                let shot = frame.view(
                    "",
                    Vec3::new(0.0, 1.3, 4.6),
                    Vec3::new(0.0, 0.92, 0.0),
                    26.0,
                );
                renderer.render_frame_to_rgba8(&shot.input(&studio))
            };
            let start = Instant::now();
            let before = draw(&baseline)?;
            let before_ms = start.elapsed().as_secs_f64() * 1000.0;
            let start = Instant::now();
            let after = draw(&layered)?;
            let after_ms = start.elapsed().as_secs_f64() * 1000.0;
            let mut upper = 0;
            let mut lower = 0;
            for (i, (a, b)) in before
                .as_chunks::<4>()
                .0
                .iter()
                .zip(after.as_chunks::<4>().0)
                .enumerate()
            {
                if a != b {
                    if i < (WIDTH * HEIGHT / 2) as usize {
                        upper += 1;
                    } else {
                        lower += 1;
                    }
                }
            }
            if upper == 0 {
                return Err(EngineError::InvalidArgument(
                    "masked gallery upper image did not change".into(),
                ));
            }
            layered.clear_masked_override()?;
            let replay = draw(&layered)?;
            if replay != before {
                return Err(EngineError::InvalidArgument(
                    "cleared gallery override did not restore reference image".into(),
                ));
            }
            let details = format!(
                "asset=blocky_01_hero phase={phase} joints={} tris={} masked_joints={} alpha=0.75 upper_half_changed={upper} lower_half_changed={lower} cleared_exact=true",
                person.joints(),
                person.triangles,
                names.len()
            );
            GpuSceneRenderer::save_rgba8_png(
                out_dir.join(format!("masked_{phase}_base.png")),
                WIDTH,
                HEIGHT,
                &before,
            )?;
            GpuSceneRenderer::save_rgba8_png(
                out_dir.join(format!("masked_{phase}_override.png")),
                WIDTH,
                HEIGHT,
                &after,
            )?;
            println!(
                "masked render ok: {details} base_readback_ms={before_ms:.2} override_readback_ms={after_ms:.2}"
            );
            pairs += 1;
        }
    }
    println!(
        "masked animation: frames=120 pairs={pairs} unselected_local_model_skin_exact={unchanged_checks} selected_skin_changes={upper_matrix_changes} base_clocks_unchanged=true"
    );
    Ok(())
}

/// Neutral posed feet on an analytic plane rendered with exactly the same
/// geometry and normal as the surface callback. This is a reference-axis
/// demonstration, not a model of the authored sole mesh's contact patches.
pub(crate) fn render_slope_feet(out_dir: &str) -> EngineResult<()> {
    let out_dir = Path::new(out_dir);
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    let studio = Studio::new(&mut renderer)?;
    let person = Character::load(&mut renderer, "blocky_01_hero")?;
    let rest = person.player();
    let rig = rest.rig().clone();
    let legs = RigLegs::new(
        &rig,
        "mixamorig:Hips",
        ["mixamorig:LeftFoot", "mixamorig:RightFoot"],
    )?;
    // Calibrate a local reference plane normal from neutral rest-model +Y.
    let sole_normals = legs.ankles.map(|ankle| {
        let m = rest.joint_matrices()[ankle];
        Vec3::new(m.x_axis.y, m.y_axis.y, m.z_axis.y).normalize_or_zero()
    });
    let surface = RigFootSurface::new(rig.clone(), legs, sole_normals, 60.0)?;
    let placement = Placement {
        base: Vec3::ZERO,
        yaw: 0.35,
        height: 1.8,
    };
    let root = person.placement_transform(placement);
    let origin = root.w_axis.truncate();
    let mut eligible_total = 0;
    for (label, degrees) in [("flat", 0.0_f32), ("rise", 15.0), ("fall", -35.0)] {
        let slope = degrees.to_radians().tan();
        let height = |x: f32| origin.y + slope * (x - origin.x);
        let normal = Vec3::new(-slope, 1.0, 0.0).normalize();
        let mut plane = MeshData::new();
        let vertex = |x: f32, z: f32| {
            PbrVertex::new(
                [x, height(x), z],
                normal.to_array(),
                [0.27, 0.28, 0.30, 1.0],
                [x, z, 0.76, 0.0],
                [0.0; 3],
                1.0,
            )
        };
        plane.push_quad(
            vertex(-4.0, -4.0),
            vertex(-4.0, 4.0),
            vertex(4.0, 4.0),
            vertex(4.0, -4.0),
        );
        let floor = renderer.upload_mesh(&plane)?;
        let mut before = person.player();
        let mut after = person.player();
        let mut old = FootLocker::default();
        let mut locker = FootLocker::default();
        let mut sampled = [0, 0];
        let on_plane = |x: f32, z: f32| (-4.0..=4.0).contains(&x) && (-4.0..=4.0).contains(&z);
        for _ in 0..3 {
            before.advance(0.0);
            after.advance(0.0);
            old.apply_to_rig(&mut before, &legs, root, 1.0 / 60.0, |x, z| {
                sampled[0] += 1;
                on_plane(x, z).then(|| height(x))
            })?;
            locker.apply_to_rig_surface(&mut after, &surface, root, 1.0 / 60.0, |x, z| {
                sampled[1] += 1;
                on_plane(x, z).then(|| FootGroundContact {
                    height: height(x),
                    normal: Some(normal),
                })
            })?;
        }
        if old.planted() != [true, true]
            || locker.planted() != [true, true]
            || sampled != [6, 6]
            || before.pose() != after.pose()
        {
            return Err(EngineError::InvalidArgument(
                "slope gallery changed base or stance".into(),
            ));
        }
        let mut comparisons = 0;
        for (i, joint) in rig.joints().iter().enumerate() {
            let mut affected = legs.ankles.contains(&i);
            let mut parent = joint.parent;
            while let Some(p) = parent {
                affected |= legs.ankles.contains(&usize::from(p));
                parent = rig.joints()[usize::from(p)].parent;
            }
            if !affected {
                if before.skin_matrices()[i] != after.skin_matrices()[i]
                    || before.joint_matrices()[i] != after.joint_matrices()[i]
                {
                    return Err(EngineError::InvalidArgument(format!(
                        "slope gallery unexpected joint {i} change"
                    )));
                }
                comparisons += 1;
            }
        }
        for (i, ankle) in legs.ankles.into_iter().enumerate() {
            let angle = |player: &pp_anim::RiggedSkeletonPlayer| {
                let world = root * player.joint_matrices()[ankle];
                let m = world.inverse();
                let n = Vec3::new(
                    m.x_axis.truncate().dot(sole_normals[i]),
                    m.y_axis.truncate().dot(sole_normals[i]),
                    m.z_axis.truncate().dot(sole_normals[i]),
                )
                .normalize();
                n.cross(normal).length().atan2(n.dot(normal)).to_degrees()
            };
            let a = (root * before.joint_matrices()[ankle]).w_axis.truncate();
            let b = (root * after.joint_matrices()[ankle]).w_axis.truncate();
            let drift = a.distance(b);
            let planted = locker.planted()[i];
            let old_error = angle(&before);
            let new_error = angle(&after);
            if drift > 1.0e-5 || (planted && new_error > 0.5) {
                return Err(EngineError::InvalidArgument(format!(
                    "slope gallery ankle {ankle} error {new_error} drift {drift}"
                )));
            }
            if planted {
                eligible_total += 1;
            }
            println!(
                "slope feet {label}: ankle={ankle} planted={planted} reference_angle_before={old_error:.6} after={new_error:.6} pivot_drift_m={drift:.9}"
            );
        }
        let mut draw = |player: &pp_anim::RiggedSkeletonPlayer| -> EngineResult<Vec<u8>> {
            let mut frame = FrameDraws {
                items: vec![SceneDrawItem::new(floor, Mat4::IDENTITY)],
                ..Default::default()
            };
            person.draw_pose(player, placement, &mut frame);
            let shot = frame.view(
                "",
                Vec3::new(0.0, 0.65, 2.5),
                Vec3::new(0.0, 0.40, 0.0),
                24.0,
            );
            renderer.render_frame_to_rgba8(&shot.input(&studio))
        };
        let base = draw(&before)?;
        let aligned = draw(&after)?;
        let changed = base
            .as_chunks::<4>()
            .0
            .iter()
            .zip(aligned.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        if (degrees == 0.0 && changed != 0) || (degrees != 0.0 && changed == 0) {
            return Err(EngineError::InvalidArgument(
                "slope gallery expected exact flat control and a visible nonflat change".into(),
            ));
        }
        GpuSceneRenderer::save_rgba8_png(
            out_dir.join(format!("slope_{label}_height.png")),
            WIDTH,
            HEIGHT,
            &base,
        )?;
        GpuSceneRenderer::save_rgba8_png(
            out_dir.join(format!("slope_{label}_surface.png")),
            WIDTH,
            HEIGHT,
            &aligned,
        )?;
        println!(
            "slope render {label}: degrees={degrees} joints={} tris={} sampled={sampled:?} unaffected_joints_exact={comparisons} changed_pixels={changed}",
            person.joints(),
            person.triangles
        );
        renderer.release_mesh(floor)?;
    }
    if eligible_total != 6 {
        return Err(EngineError::InvalidArgument(
            "slope gallery had too few eligible feet".into(),
        ));
    }
    println!(
        "surface feet gallery eligible={eligible_total} neutral rest poses; no sole mesh intersection assertion"
    );
    Ok(())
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

    let mut frame = FrameDraws {
        items: vec![studio.floor()],
        ..FrameDraws::default()
    };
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
        character.draw(clip, time, placement, &mut frame)?;
        triangles += character.triangles;
    }
    frame
        .view(
            "cc0_character_cast.png",
            Vec3::new(0.0, 2.0, 10.7),
            Vec3::new(0.0, 1.0, 0.0),
            34.0,
        )
        .render(
            &mut renderer,
            &studio,
            out_dir,
            &format!("asset=cast characters={} tris={triangles}", cast.len()),
        )?;

    if let Some((knight, ..)) = cast.iter().find(|(_, stem, ..)| *stem == KNIGHT) {
        let mut frame = FrameDraws {
            items: vec![studio.floor(), studio.plinth()],
            ..FrameDraws::default()
        };
        let hero = Placement {
            base: Vec3::new(0.0, PLINTH_TOP, 0.0),
            yaw: 0.32,
            height: 1.9,
        };
        knight.draw("wave", 0.35, hero, &mut frame)?;
        frame
            .view(
                "m15_cc0_rigged_knight.png",
                Vec3::new(0.0, 1.8, 4.3),
                Vec3::new(0.0, 1.30, 0.0),
                36.0,
            )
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

        let strip = filmstrip(&studio, knight, "run", 1.0, 1.42)?;
        strip.shot("cc0_knight_run_cycle.png").render(
            &mut renderer,
            &studio,
            out_dir,
            &format!("asset={KNIGHT} clip=run frames={CYCLE_FRAMES}"),
        )?;
    }

    let swordsman = Character::load_swordsman(&mut renderer)?;
    let asset = format!(
        "asset=universal-animation-library joints={} tris={}",
        swordsman.joints(),
        swordsman.triangles
    );
    let mut frame = FrameDraws {
        items: vec![studio.floor(), studio.plinth()],
        ..FrameDraws::default()
    };
    let hero = Placement {
        base: Vec3::new(0.0, PLINTH_TOP, 0.0),
        yaw: 0.45,
        height: 1.85,
    };
    swordsman.draw("Sword_Idle", 0.4, hero, &mut frame)?;
    for (file, eye, target, fov_deg) in [
        (
            "cc0_swordsman.png",
            Vec3::new(0.0, 1.8, 4.3),
            Vec3::new(0.0, 1.35, 0.0),
            36.0,
        ),
        (
            "cc0_swordsman_closeup.png",
            Vec3::new(0.55, 1.95, 2.1),
            Vec3::new(0.05, 1.72, 0.0),
            30.0,
        ),
    ] {
        frame.view(file, eye, target, fov_deg).render(
            &mut renderer,
            &studio,
            out_dir,
            &format!("{asset} clip=Sword_Idle"),
        )?;
    }
    for (clip, part, file) in [
        ("Sword_Attack", 0.8, "cc0_swordsman_attack.png"),
        ("Sprint_Loop", 1.0, "cc0_swordsman_sprint.png"),
    ] {
        let strip = filmstrip(&studio, &swordsman, clip, part, 1.42)?;
        strip.shot(file).render(
            &mut renderer,
            &studio,
            out_dir,
            &format!("{asset} clip={clip} frames={CYCLE_FRAMES}"),
        )?;
    }
    Ok(())
}
