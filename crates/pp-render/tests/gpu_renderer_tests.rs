//! GPU integration test verifying headless `GpuSceneRenderer` output,
//! shadow/PBR/sky/foliage/particle shading, and non-trivial pixel variance.

#![cfg(feature = "gpu-renderer")]

use pp_base::{Mat4, Quat, Vec3};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, FoliageInstanceGpu, GpuMeshId,
    GpuSceneRenderer, HUMANOID_BONE_COUNT, HumanoidMeshConfig, MaterialAtlasId, ParticleGpu,
    PointLightGpu, RenderCamera, RenderSettings, RibbonVertex, SceneDepthMode, SceneDrawItem,
    SceneFrameInput, SceneLightingParams, SceneShader, SkinnedDrawItem, SurfaceCoverage,
    SurfaceLobe, Tonemapper, atmosphere_at_time, build_box_mesh, build_gothic_pillar_mesh,
    build_grass_blade_mesh, build_skinned_humanoid_mesh, build_spectral_tree_mesh,
    build_sphere_mesh, build_terrain_mesh, canonical_bind_positions,
};

#[test]
fn headless_gpu_renderer_produces_lit_non_uniform_rgba8_frame() {
    let w = 320_u32;
    let h = 180_u32;
    let mut renderer = match GpuSceneRenderer::new_headless(w, h) {
        Ok(r) => r,
        Err(err) => panic!("failed to initialize headless GpuSceneRenderer: {err}"),
    };

    let grid = 16_u32;
    let mut heights = Vec::with_capacity((grid * grid) as usize);
    let mut weights = Vec::with_capacity((grid * grid) as usize);
    for z in 0..grid {
        for x in 0..grid {
            let fx = x as f32 * 0.4;
            let fz = z as f32 * 0.4;
            heights.push((fx.sin() * fz.cos()) * 0.4);
            weights.push([0.65, 0.15, 0.15, 0.05]);
        }
    }
    let terrain =
        build_terrain_mesh(grid, grid, 2.0, &heights, &weights).expect("terrain mesh should build");
    let box_mesh = build_box_mesh(
        Vec3::splat(1.2),
        [0.55, 0.50, 0.42, 1.0],
        0.35,
        0.75,
        [0.0; 3],
    );
    let tree = build_spectral_tree_mesh(9.0, [0.42, 0.30, 0.14, 1.0], [1.4, 1.05, 0.35]);
    let grass = build_grass_blade_mesh();

    let terrain_id = renderer.upload_mesh(&terrain).expect("upload terrain");
    let box_id = renderer.upload_mesh(&box_mesh).expect("upload box");
    let tree_id = renderer.upload_mesh(&tree).expect("upload tree");
    let grass_id = renderer.upload_mesh(&grass).expect("upload grass");

    let mut blades = Vec::new();
    for i in 0..64_u32 {
        let a = i as f32 * 0.73;
        let r = 1.5 + (i % 8) as f32 * 0.7;
        blades.push(FoliageInstanceGpu {
            position: Vec3::new(a.cos() * r, 0.0, a.sin() * r),
            scale: 1.0,
            height_mul: 1.2,
            yaw: a,
            phase: a * 1.3,
            color: [0.9, 0.95, 0.65],
            tip_boost: 0.45,
        });
    }
    renderer.update_foliage_instances(&blades);

    let draws = [
        SceneDrawItem::new(terrain_id, Mat4::IDENTITY),
        SceneDrawItem::new(box_id, Mat4::from_translation(Vec3::new(0.0, 1.2, 0.0))),
        SceneDrawItem::new(tree_id, Mat4::from_translation(Vec3::new(0.0, 0.0, -8.5))),
    ];
    let lights = [PointLightGpu {
        position: Vec3::new(2.0, 2.2, 2.0),
        radius: 14.0,
        color: [1.0, 0.72, 0.32],
        intensity: 6.0,
    }];
    let particles = [ParticleGpu {
        position: Vec3::new(0.0, 2.6, 0.5),
        size: 0.6,
        color: [1.6, 1.1, 0.4, 0.85],
        additive: true,
        softness: 2.0,
        rotation: 0.3,
    }];

    let input = SceneFrameInput {
        camera: RenderCamera {
            position: Vec3::new(0.0, 3.8, 10.5),
            target: Vec3::new(0.0, 2.0, -2.0),
            ..RenderCamera::default()
        },
        lighting: SceneLightingParams {
            atmosphere: AtmosphereParams::from_mood(EnvironmentMood::Erdtree),
            color_grading: ColorGradingPreset::ErdtreeGold,
            time_sec: 1.2,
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

    let rgba = renderer
        .render_frame_to_rgba8(&input)
        .expect("render frame to RGBA8");
    assert_eq!(rgba.len(), (w * h * 4) as usize);

    let mut min_luma = f32::MAX;
    let mut max_luma = 0.0_f32;
    let mut sum_luma = 0.0_f64;
    let pixels = (w * h) as usize;
    for px in rgba.as_chunks::<4>().0 {
        let luma = 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
        assert!(luma.is_finite());
        min_luma = min_luma.min(luma);
        max_luma = max_luma.max(luma);
        sum_luma += f64::from(luma);
    }
    let avg_luma = sum_luma / pixels as f64;
    assert!(
        avg_luma > 10.0,
        "rendered image appears nearly black: avg_luma={avg_luma:.2}"
    );
    assert!(
        max_luma - min_luma > 40.0,
        "rendered image lacks contrast/variance: min={min_luma:.1} max={max_luma:.1}"
    );
    renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
    let reverse = renderer
        .render_frame_to_rgba8(&input)
        .expect("reverse mixed scene");
    let changed = count_diff_pixels(&rgba, &reverse, 8);
    assert!(
        changed < pixels / 8,
        "ordinary-distance effects diverged at {changed} pixels"
    );
    let no_foliage = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            foliage_mesh: None,
            ..input.clone()
        })
        .expect("reverse scene without foliage");
    let no_particles = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            particles: &[],
            ..input.clone()
        })
        .expect("reverse scene without particles");
    let foliage_changed = count_diff_pixels(&reverse, &no_foliage, 5);
    let particles_changed = count_diff_pixels(&reverse, &no_particles, 5);
    assert!(
        foliage_changed > 0 && particles_changed > 0,
        "foliage={foliage_changed}, particles={particles_changed}"
    );
    let mut lines = pp_render::DebugLineBatch::new();
    lines.push_line(
        Vec3::new(-1.0, 3.1, 2.0),
        Vec3::new(1.0, 3.1, 2.0),
        [1.0, 0.0, 1.0, 1.0],
    );
    let debug = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            debug_lines: Some(&lines),
            ..input.clone()
        })
        .expect("reverse debug overlay");
    let debug_changed = count_diff_pixels(&reverse, &debug, 5);
    assert!(debug_changed > 0);
    renderer.set_depth_mode(SceneDepthMode::ForwardFinite);
    assert_eq!(
        renderer
            .render_frame_to_rgba8(&input)
            .expect("forward switchback"),
        rgba
    );
    eprintln!(
        "mixed RZ pixels >8: {changed}/{pixels}; foliage effect={foliage_changed}, particles={particles_changed}, debug={debug_changed}; forward switchback exact"
    );
    renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
    renderer.set_aerial_perspective(Some(
        pp_render::AerialPerspective::earth_like(3.8).expect("aerial settings"),
    ));
    let physical = renderer
        .render_frame_to_rgba8(&input)
        .expect("physical mixed scene");
    let physical_no_foliage = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            foliage_mesh: None,
            ..input.clone()
        })
        .expect("physical mixed scene without foliage");
    let visible_foliage = count_diff_pixels(&physical, &physical_no_foliage, 5);
    assert!(visible_foliage > 0);
    let alpha_puff = [ParticleGpu {
        additive: false,
        ..particles[0]
    }];
    let smoke = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            particles: &alpha_puff,
            ..input.clone()
        })
        .expect("physical haze alpha particles");
    let no_smoke = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            particles: &[],
            ..input.clone()
        })
        .expect("physical haze without alpha particles");
    let visible_smoke = count_diff_pixels(&smoke, &no_smoke, 5);
    assert!(visible_smoke > 0);
    renderer.set_aerial_perspective(None);
    renderer.set_depth_mode(SceneDepthMode::ForwardFinite);
    assert_eq!(
        renderer
            .render_frame_to_rgba8(&input)
            .expect("physical mode switchback"),
        rgba
    );
    eprintln!(
        "physical mixed scene foliage={visible_foliage} and alpha smoke={visible_smoke} pixels; off switchback exact"
    );
}

#[test]
fn headless_gpu_renderer_renders_skinned_humanoid_with_bone_rotations_and_512_atlas() {
    let w = 320_u32;
    let h = 240_u32;
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("init headless renderer");
    assert_eq!(renderer.atlas_size(), 512);
    assert!(renderer.atlas_init_ms() >= 0.0);
    eprintln!(
        "512x512 6-layer PBR atlas init time: {:.2} ms",
        renderer.atlas_init_ms()
    );

    let floor = build_box_mesh(
        Vec3::new(14.0, 0.2, 14.0),
        [0.44, 0.42, 0.38, 1.0],
        0.72,
        0.04,
        [0.0; 3],
    );
    let floor_id = renderer.upload_mesh(&floor).expect("upload floor");
    let knight = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        scale: 1.0,
        primary_color: [0.56, 0.58, 0.62, 1.0],
        trim_color: [0.80, 0.62, 0.28, 1.0],
        cloth_color: [0.36, 0.14, 0.14, 1.0],
        visor_emissive: [3.2, 1.8, 0.45],
        horned_crown: true,
        heavy_armor: true,
    });
    let knight_id = renderer
        .upload_skinned_mesh(&knight)
        .expect("upload skinned knight");

    let draws = [
        SceneDrawItem::new(floor_id, Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0)))
            .with_material(3),
    ];
    let skinned = [SkinnedDrawItem {
        mesh: knight_id,
        model: Mat4::IDENTITY,
        bone_offset: 0,
        bone_count: HUMANOID_BONE_COUNT as u32,
        material_id: 0,
        color_tint: [1.0, 1.0, 1.0, 1.0],
        emissive_boost: [0.0; 3],
    }];
    let lights = [PointLightGpu {
        position: Vec3::new(1.8, 2.1, -2.6),
        radius: 10.0,
        color: [1.0, 0.80, 0.50],
        intensity: 5.5,
    }];
    let camera = RenderCamera {
        position: Vec3::new(1.6, 1.65, -3.1),
        target: Vec3::new(0.0, 1.05, 0.0),
        ..RenderCamera::default()
    };
    let lighting = SceneLightingParams {
        atmosphere: AtmosphereParams::from_mood(EnvironmentMood::Erdtree),
        color_grading: ColorGradingPreset::ErdtreeGold,
        ..SceneLightingParams::default()
    };

    // Frame A: neutral rest pose (identity skin matrices).
    let rest_bones = [Mat4::IDENTITY; HUMANOID_BONE_COUNT];
    let rgba_rest = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting,
            draw_items: &draws,
            skinned_draws: &skinned,
            bone_matrices: &rest_bones,
            point_lights: &lights,
            particles: &[],
            ribbon_vertices: &[],
            foliage_mesh: None,
            debug_lines: None,
        })
        .expect("render rest pose");

    // Frame B: dramatic raised right arm, bent elbow, tilted head, and striding left thigh.
    let bind = canonical_bind_positions(1.0);
    let mut posed_bones = [Mat4::IDENTITY; HUMANOID_BONE_COUNT];
    let r_arm = Mat4::from_translation(bind[5])
        * Mat4::from_quat(Quat::from_rotation_x(1.15) * Quat::from_rotation_z(0.35))
        * knight.bind_pose_inv[5];
    posed_bones[5] = r_arm;
    posed_bones[6] = r_arm
        * Mat4::from_translation(bind[6])
        * Mat4::from_quat(Quat::from_rotation_x(0.85))
        * knight.bind_pose_inv[6];
    posed_bones[2] = Mat4::from_translation(bind[2])
        * Mat4::from_quat(Quat::from_rotation_y(0.45))
        * knight.bind_pose_inv[2];
    let l_thigh = Mat4::from_translation(bind[7])
        * Mat4::from_quat(Quat::from_rotation_x(0.55))
        * knight.bind_pose_inv[7];
    posed_bones[7] = l_thigh;
    posed_bones[8] = l_thigh
        * Mat4::from_translation(bind[8])
        * Mat4::from_quat(Quat::from_rotation_x(-0.65))
        * knight.bind_pose_inv[8];

    let rgba_posed = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting,
            draw_items: &draws,
            skinned_draws: &skinned,
            bone_matrices: &posed_bones,
            point_lights: &lights,
            particles: &[],
            ribbon_vertices: &[],
            foliage_mesh: None,
            debug_lines: None,
        })
        .expect("render posed knight");

    let mut min_luma = f32::MAX;
    let mut max_luma = 0.0_f32;
    let mut diff_pixels = 0_usize;
    for (p0, p1) in rgba_rest
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba_posed.as_chunks::<4>().0.iter())
    {
        let luma = 0.2126 * p1[0] as f32 + 0.7152 * p1[1] as f32 + 0.0722 * p1[2] as f32;
        min_luma = min_luma.min(luma);
        max_luma = max_luma.max(luma);
        let delta = p0[0].abs_diff(p1[0]) as u32
            + p0[1].abs_diff(p1[1]) as u32
            + p0[2].abs_diff(p1[2]) as u32;
        if delta > 12 {
            diff_pixels += 1;
        }
    }
    assert!(
        max_luma - min_luma > 35.0,
        "skinned knight render lacks contrast: min={min_luma:.1} max={max_luma:.1}"
    );
    assert!(
        diff_pixels > 100,
        "expected bone rotation to visibly deform skinned knight, only {diff_pixels} pixels changed"
    );
}

fn count_diff_pixels(a: &[u8], b: &[u8], threshold: u32) -> usize {
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .filter(|(p0, p1)| {
            let d = p0[0].abs_diff(p1[0]) as u32
                + p0[1].abs_diff(p1[1]) as u32
                + p0[2].abs_diff(p1[2]) as u32;
            d > threshold
        })
        .count()
}

fn build_test_slash_ribbon() -> Vec<RibbonVertex> {
    let segs = 10_usize;
    let mut out = Vec::with_capacity(segs * 6);
    let sample = |i: usize| -> ([f32; 3], [f32; 3], f32) {
        let t = i as f32 / segs as f32;
        let ang = -1.1 + t * 2.2;
        let r_in = 1.4;
        let r_out = 3.2;
        let base = [
            ang.sin() * r_in,
            1.35 + (t - 0.5) * 0.4,
            ang.cos() * r_in - 2.2,
        ];
        let tip = [
            ang.sin() * r_out,
            1.65 + (t - 0.5) * 0.7,
            ang.cos() * r_out - 2.2,
        ];
        (base, tip, t)
    };
    for i in 0..segs {
        let (b0, t0, u0) = sample(i);
        let (b1, t1, u1) = sample(i + 1);
        let c0 = [
            2.8 * (0.35 + u0 * 0.65),
            1.75 * (0.35 + u0 * 0.65),
            0.55,
            0.15 + u0 * 0.8,
        ];
        let c1 = [
            2.8 * (0.35 + u1 * 0.65),
            1.75 * (0.35 + u1 * 0.65),
            0.55,
            0.15 + u1 * 0.8,
        ];
        out.push(RibbonVertex {
            pos: b0,
            uv: [u0, 0.0],
            color: c0,
        });
        out.push(RibbonVertex {
            pos: t0,
            uv: [u0, 1.0],
            color: c0,
        });
        out.push(RibbonVertex {
            pos: t1,
            uv: [u1, 1.0],
            color: c1,
        });
        out.push(RibbonVertex {
            pos: b0,
            uv: [u0, 0.0],
            color: c0,
        });
        out.push(RibbonVertex {
            pos: t1,
            uv: [u1, 1.0],
            color: c1,
        });
        out.push(RibbonVertex {
            pos: b1,
            uv: [u1, 0.0],
            color: c1,
        });
    }
    out
}

#[test]
fn headless_gpu_renderer_m12_ssao_godrays_normalmaps_and_ribbon() {
    let w = 320_u32;
    let h = 180_u32;
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("init headless renderer");

    // Terrain with steep cliff slope to exercise MossEarth -> SlateCliff triplanar blending.
    let grid = 16_u32;
    let mut heights = Vec::with_capacity((grid * grid) as usize);
    let mut weights = Vec::with_capacity((grid * grid) as usize);
    for z in 0..grid {
        for x in 0..grid {
            let fx = x as f32 - 7.5;
            let fz = z as f32 - 7.5;
            let slope = if fz < -2.0 { (-fz - 2.0) * 1.4 } else { 0.0 };
            heights.push(slope + (fx * 0.35).sin() * 0.25);
            weights.push([0.7, 0.2, 0.1, 0.0]);
        }
    }
    let terrain = build_terrain_mesh(grid, grid, 1.6, &heights, &weights).expect("terrain mesh");
    let pillar = build_gothic_pillar_mesh(0.55, 5.2, false);
    let crate_mesh = build_box_mesh(
        Vec3::splat(1.2),
        [0.5, 0.46, 0.42, 1.0],
        0.72,
        0.05,
        [0.0; 3],
    );

    let terrain_id = renderer.upload_mesh(&terrain).expect("upload terrain");
    let pillar_id = renderer.upload_mesh(&pillar).expect("upload pillar");
    let crate_id = renderer.upload_mesh(&crate_mesh).expect("upload crate");

    let draws = [
        SceneDrawItem::new(terrain_id, Mat4::IDENTITY)
            .with_material(MaterialAtlasId::MossEarth as u32),
        SceneDrawItem::new(
            pillar_id,
            Mat4::from_translation(Vec3::new(-1.8, 0.0, -3.6)),
        )
        .with_material(MaterialAtlasId::WeatheredStone as u32),
        SceneDrawItem::new(pillar_id, Mat4::from_translation(Vec3::new(1.8, 0.0, -3.6)))
            .with_material(MaterialAtlasId::WeatheredStone as u32),
        // Intentionally out-of-range material_id to verify CPU clamping <= 5.
        SceneDrawItem::new(crate_id, Mat4::from_translation(Vec3::new(0.0, 0.6, -2.2)))
            .with_material(99),
    ];

    let mut atm = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
    atm.sun_direction = Vec3::new(0.06, 0.24, -0.96).normalize();
    atm.sun_intensity = 3.2;

    let camera = RenderCamera {
        position: Vec3::new(0.0, 2.2, 5.6),
        target: Vec3::new(0.0, 1.8, -4.0),
        ..RenderCamera::default()
    };
    let ribbon = build_test_slash_ribbon();

    let base_lighting = SceneLightingParams {
        atmosphere: atm,
        color_grading: ColorGradingPreset::ErdtreeGold,
        enable_ssao: true,
        enable_god_rays: true,
        enable_normal_maps: true,
        ssao_strength: 0.9,
        god_ray_intensity: 0.85,
        ..SceneLightingParams::default()
    };

    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        let full = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: base_lighting,
                draw_items: &draws,
                ribbon_vertices: &ribbon,
                ..SceneFrameInput::default()
            })
            .expect("render full M12 frame");

        let no_ssao = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: SceneLightingParams {
                    enable_ssao: false,
                    ..base_lighting
                },
                draw_items: &draws,
                ribbon_vertices: &ribbon,
                ..SceneFrameInput::default()
            })
            .expect("render without SSAO");

        let no_godrays = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: SceneLightingParams {
                    enable_god_rays: false,
                    ..base_lighting
                },
                draw_items: &draws,
                ribbon_vertices: &ribbon,
                ..SceneFrameInput::default()
            })
            .expect("render without god-rays");

        let no_normals = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: SceneLightingParams {
                    enable_normal_maps: false,
                    ..base_lighting
                },
                draw_items: &draws,
                ribbon_vertices: &ribbon,
                ..SceneFrameInput::default()
            })
            .expect("render without normal maps");

        let no_ribbon = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera,
                lighting: base_lighting,
                draw_items: &draws,
                ribbon_vertices: &[],
                ..SceneFrameInput::default()
            })
            .expect("render without ribbon");

        let ssao_diff = count_diff_pixels(&full, &no_ssao, 3);
        let godray_diff = count_diff_pixels(&full, &no_godrays, 3);
        let normal_diff = count_diff_pixels(&full, &no_normals, 3);
        let ribbon_diff = count_diff_pixels(&full, &no_ribbon, 8);
        eprintln!(
            "M12 diff pixels: ssao={ssao_diff} godrays={godray_diff} normal_maps={normal_diff} ribbon={ribbon_diff}"
        );

        assert!(
            ssao_diff > 100,
            "SSAO toggle produced too little visible difference: {ssao_diff}"
        );
        assert!(
            godray_diff > 200,
            "god-rays toggle produced too little visible difference: {godray_diff}"
        );
        assert!(
            normal_diff > 50,
            "normal maps toggle produced too little visible difference: {normal_diff}"
        );
        assert!(
            ribbon_diff > 150,
            "weapon slash ribbon produced too little visible difference: {ribbon_diff}"
        );
    }
}

/// Atmosphere with equal radiance from every direction and no sun or fog.
fn uniform_furnace_lighting(radiance: f32) -> SceneLightingParams {
    let mut atmosphere = AtmosphereParams::from_mood(EnvironmentMood::Noon);
    atmosphere.zenith_color = Vec3::splat(radiance);
    atmosphere.horizon_color = Vec3::splat(radiance);
    atmosphere.ground_color = Vec3::splat(radiance);
    atmosphere.fog_color = Vec3::ZERO;
    atmosphere.fog_density = 0.0;
    atmosphere.sun_intensity = 0.0;
    atmosphere.ambient_intensity = 1.0 / 3.0;
    SceneLightingParams {
        atmosphere,
        color_grading: ColorGradingPreset::Neutral,
        bloom_intensity: 0.0,
        enable_ssao: false,
        enable_god_rays: false,
        enable_normal_maps: false,
        ..SceneLightingParams::default()
    }
}

fn mean_luma(rgba: &[u8], width: u32, center: (u32, u32), half: u32) -> f32 {
    let mut sum = 0.0;
    let mut count = 0.0;
    for y in center.1 - half..=center.1 + half {
        for x in center.0 - half..=center.0 + half {
            let i = ((y * width + x) * 4) as usize;
            sum += 0.2126 * f32::from(rgba[i])
                + 0.7152 * f32::from(rgba[i + 1])
                + 0.0722 * f32::from(rgba[i + 2]);
            count += 1.0;
        }
    }
    sum / count
}

#[test]
fn white_furnace_keeps_metal_brightness_independent_of_roughness() {
    let (w, h) = (320_u32, 160_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("init headless renderer");
    let mut draws = Vec::new();
    for (x, roughness) in [(-1.5, 0.08), (0.0, 0.5), (1.5, 1.0)] {
        let sphere = build_sphere_mesh(0.6, 32, 48, [1.0; 4], roughness, 1.0, [0.0; 3]);
        let id = renderer.upload_mesh(&sphere).expect("upload sphere");
        draws.push(SceneDrawItem::new(
            id,
            Mat4::from_translation(Vec3::new(x, 0.0, 0.0)),
        ));
    }
    let rgba = renderer
        .render_frame_to_rgba8(&SceneFrameInput {
            camera: RenderCamera {
                position: Vec3::new(0.0, 0.0, 5.0),
                target: Vec3::ZERO,
                fov_y_rad: 0.6,
                ..RenderCamera::default()
            },
            lighting: uniform_furnace_lighting(0.35),
            draw_items: &draws,
            ..SceneFrameInput::default()
        })
        .expect("render furnace");

    // Each sphere center projects to a known column: 80 px of height per tan(0.3) at 5 m.
    let px_per_m = 80.0 / (5.0 * 0.3_f32.tan());
    let luma =
        [-1.5_f32, 0.0, 1.5].map(|x| mean_luma(&rgba, w, ((160.0 + x * px_per_m) as u32, 80), 6));
    eprintln!("white furnace luma smooth/mid/rough: {luma:?}");
    let spread = luma.iter().copied().fold(f32::MIN, f32::max)
        - luma.iter().copied().fold(f32::MAX, f32::min);
    assert!(luma[1] > 60.0, "furnace spheres are too dark: {luma:?}");
    assert!(
        spread < 4.0,
        "roughness changed reflected energy by {spread:.1} luma: {luma:?}"
    );
}

#[test]
fn every_surface_lobe_changes_the_shaded_result() {
    let (w, h) = (160_u32, 160_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("init headless renderer");
    let sphere = build_sphere_mesh(1.0, 32, 48, [0.6, 0.25, 0.2, 1.0], 0.0, 0.6, [0.0; 3]);
    let id = renderer.upload_mesh(&sphere).expect("upload sphere");
    let mut shade = |lobe| {
        let draws = [SceneDrawItem::new(id, Mat4::IDENTITY).with_lobe(lobe)];
        renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, 0.0, 3.4),
                    target: Vec3::ZERO,
                    ..RenderCamera::default()
                },
                lighting: SceneLightingParams {
                    atmosphere: AtmosphereParams::from_mood(EnvironmentMood::Dawn),
                    ..SceneLightingParams::default()
                },
                draw_items: &draws,
                ..SceneFrameInput::default()
            })
            .expect("render lobe")
    };
    let standard = shade(SurfaceLobe::Standard);
    for lobe in [
        SurfaceLobe::Subsurface,
        SurfaceLobe::Clearcoat,
        SurfaceLobe::Cloth,
    ] {
        let diff = count_diff_pixels(&standard, &shade(lobe), 6);
        assert!(
            diff > 400,
            "{lobe:?} barely differs from Standard: {diff} px"
        );
    }
}

#[test]
fn rejected_shader_reload_keeps_rendering_with_the_previous_pipelines() {
    let mut renderer = GpuSceneRenderer::new_headless(96, 64).expect("init headless renderer");
    let input = SceneFrameInput::default();
    let before = renderer.render_frame_to_rgba8(&input).expect("render");

    let source = SceneShader::Tonemap.builtin_source();
    let missing_entry = source.replace("fn fs_main", "fn fs_renamed");
    for broken in ["fn not wgsl", missing_entry.as_str()] {
        let err = renderer
            .reload_shader(SceneShader::Tonemap, broken)
            .expect_err("broken shader must be rejected");
        assert!(err.to_string().contains("Tonemap"));
        assert_eq!(
            renderer.render_frame_to_rgba8(&input).expect("render"),
            before
        );
    }

    let solid = format!(
        "{}\n@fragment fn fs_main() -> @location(0) vec4<f32> {{ return vec4<f32>(1.0, 0.0, 0.0, 1.0); }}",
        missing_entry
    );
    renderer
        .reload_shader(SceneShader::Tonemap, &solid)
        .expect("valid shader is accepted");
    let after = renderer.render_frame_to_rgba8(&input).expect("render");
    assert_eq!(after[..4], [255, 0, 0, 255]);
}

#[test]
fn render_settings_control_clouds_and_tonemapper() {
    let mut renderer =
        GpuSceneRenderer::new_headless(320, 180).expect("headless renderer initializes");
    let input = SceneFrameInput {
        camera: RenderCamera {
            position: Vec3::new(0.0, 1.8, 0.0),
            target: Vec3::new(0.0, 5.0, -10.0),
            ..RenderCamera::default()
        },
        lighting: SceneLightingParams {
            atmosphere: atmosphere_at_time(10.0),
            ..SceneLightingParams::default()
        },
        ..SceneFrameInput::default()
    };
    let mut render = |settings: RenderSettings| {
        renderer.set_settings(settings);
        assert_eq!(renderer.settings(), settings);
        renderer
            .render_frame_to_rgba8(&input)
            .expect("frame renders")
    };
    let clear = RenderSettings {
        cloud_coverage: 0.0,
        ..RenderSettings::default()
    };
    let baseline = render(clear);
    assert_eq!(
        count_diff_pixels(&baseline, &render(clear), 0),
        0,
        "unchanged settings must reproduce the frame exactly"
    );
    let cloudy = render(RenderSettings::default());
    assert!(count_diff_pixels(&baseline, &cloudy, 12) > 5_000);
    let agx = render(RenderSettings {
        tonemapper: Tonemapper::AgX,
        ..clear
    });
    assert!(count_diff_pixels(&baseline, &agx, 12) > 5_000);
}

#[test]
fn authored_texture_sets_shade_only_their_mesh_and_reject_bad_input() {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::MaterialTextures;

    let solid = |texel: [u8; 4], format| TextureAssetChunk {
        width: 2,
        height: 2,
        format,
        mips: vec![texel.repeat(4), texel.to_vec()],
    };
    let green = solid([20, 200, 20, 255], TexturePixelFormat::Rgba8UnormSrgb);
    let glow = solid([255, 0, 0, 255], TexturePixelFormat::Rgba8UnormSrgb);

    let mut renderer = GpuSceneRenderer::new_headless(256, 128).expect("headless renderer");
    let sphere = build_sphere_mesh(1.0, 24, 32, [1.0; 4], 0.8, 0.0, [0.0; 3]);
    let plain = renderer.upload_mesh(&sphere).expect("plain sphere");
    let textured = renderer.upload_mesh(&sphere).expect("textured sphere");
    let draws = [
        SceneDrawItem::new(plain, Mat4::from_translation(Vec3::new(-1.6, 0.0, 0.0))),
        SceneDrawItem::new(textured, Mat4::from_translation(Vec3::new(1.6, 0.0, 0.0))),
    ];
    let input = SceneFrameInput {
        camera: RenderCamera {
            position: Vec3::new(0.0, 0.0, 6.0),
            target: Vec3::ZERO,
            fov_y_rad: 50.0_f32.to_radians(),
            ..RenderCamera::default()
        },
        lighting: uniform_furnace_lighting(0.5),
        draw_items: &draws,
        ..SceneFrameInput::default()
    };
    let pixel = |rgba: &[u8], x: usize| {
        let at = (64 * 256 + x) * 4;
        [rgba[at], rgba[at + 1], rgba[at + 2]].map(i32::from)
    };

    let maps = |emissive| MaterialTextures {
        base_color: &green,
        normal: None,
        occlusion_roughness_metallic: None,
        emissive,
        coverage: SurfaceCoverage::Solid,
    };
    let set = renderer
        .upload_texture_set(&maps(None))
        .expect("texture set");
    renderer
        .set_mesh_textures(textured, Some(set))
        .expect("known mesh");
    let lit = renderer.render_frame_to_rgba8(&input).expect("frame");
    let [r, g, b] = pixel(&lit, 164);
    assert!(
        g > r + 40 && g > b + 40,
        "textured sphere is green: {r} {g} {b}"
    );
    let [r, g, b] = pixel(&lit, 92);
    assert!(
        (g - r).abs() < 25 && (g - b).abs() < 25,
        "plain: {r} {g} {b}"
    );

    // Texture bindings survive the resize that recreates the shared bind group resources.
    let glowing = renderer
        .upload_texture_set(&maps(Some(&glow)))
        .expect("glow set");
    renderer
        .set_mesh_textures(textured, Some(glowing))
        .expect("known mesh");
    renderer.resize(300, 128);
    renderer.resize(256, 128);
    let glowed = renderer.render_frame_to_rgba8(&input).expect("frame");
    assert!(pixel(&glowed, 164)[0] > pixel(&lit, 164)[0] + 60);

    let truncated = TextureAssetChunk {
        mips: vec![vec![0; 3]],
        ..green.clone()
    };
    let bad = MaterialTextures {
        base_color: &truncated,
        normal: None,
        occlusion_roughness_metallic: None,
        emissive: None,
        coverage: SurfaceCoverage::Solid,
    };
    assert!(renderer.upload_texture_set(&bad).is_err());
    renderer.release_mesh(plain).expect("live mesh");
    assert!(renderer.set_mesh_textures(plain, Some(set)).is_err());
}

#[test]
fn point_lights_tint_smoke_but_not_self_lit_particles() {
    let (w, h) = (128_u32, 128_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("headless renderer");
    renderer.set_settings(RenderSettings {
        cloud_coverage: 0.0,
        ..RenderSettings::default()
    });
    let red_lamp = [PointLightGpu {
        position: Vec3::new(0.0, 5.0, 0.8),
        radius: 6.0,
        color: [1.0, 0.05, 0.05],
        intensity: 12.0,
    }];
    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        let mut center_rgb = |additive, lights: &[PointLightGpu]| {
            let puff = [ParticleGpu {
                position: Vec3::new(0.0, 5.0, 0.0),
                size: 1.0,
                color: [0.5, 0.5, 0.5, 0.9],
                additive,
                softness: 1.0,
                rotation: 0.0,
            }];
            let rgba = renderer
                .render_frame_to_rgba8(&SceneFrameInput {
                    camera: RenderCamera {
                        position: Vec3::new(0.0, 5.0, 4.0),
                        target: Vec3::new(0.0, 5.0, 0.0),
                        ..RenderCamera::default()
                    },
                    lighting: SceneLightingParams {
                        atmosphere: atmosphere_at_time(23.0),
                        bloom_intensity: 0.0,
                        ..SceneLightingParams::default()
                    },
                    particles: &puff,
                    point_lights: lights,
                    ..SceneFrameInput::default()
                })
                .expect("render particle");
            let i = ((h / 2 * w + w / 2) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2]].map(i32::from)
        };
        let (smoke_dark, smoke_lit) = (center_rgb(false, &[]), center_rgb(false, &red_lamp));
        let (ember_dark, ember_lit) = (center_rgb(true, &[]), center_rgb(true, &red_lamp));
        eprintln!("smoke {smoke_dark:?} -> {smoke_lit:?}, ember {ember_dark:?} -> {ember_lit:?}");
        assert!(smoke_lit[0] > smoke_dark[0] + 40);
        assert!(smoke_lit[0] > smoke_lit[2] + 40);
        assert_eq!(ember_dark, ember_lit);
    }
}

#[test]
fn ribbon_core_exceeds_display_white_and_blooms_past_its_edge() {
    let (w, h) = (192_u32, 128_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("headless renderer");
    renderer.set_settings(RenderSettings {
        cloud_coverage: 0.0,
        ..RenderSettings::default()
    });
    // A flat band filling x in [-1, 1] and y in [4.8, 5.2].
    let corner = |u: f32, v: f32| RibbonVertex {
        pos: [u * 2.0 - 1.0, 4.8 + v * 0.4, 0.0],
        uv: [u * 0.2, v],
        color: [1.0, 0.6, 0.2, 1.0],
    };
    let band = [
        corner(0.0, 0.0),
        corner(1.0, 0.0),
        corner(1.0, 1.0),
        corner(0.0, 0.0),
        corner(1.0, 1.0),
        corner(0.0, 1.0),
    ];
    let mut shade = |ribbon_vertices: &[RibbonVertex], bloom_intensity| {
        renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, 5.0, 4.0),
                    target: Vec3::new(0.0, 5.0, 0.0),
                    fov_y_rad: 0.9,
                    ..RenderCamera::default()
                },
                lighting: SceneLightingParams {
                    atmosphere: atmosphere_at_time(23.0),
                    // Only radiance above display white may pass the bloom threshold.
                    bloom_threshold: 1.0,
                    bloom_intensity,
                    ..SceneLightingParams::default()
                },
                ribbon_vertices,
                ..SceneFrameInput::default()
            })
            .expect("render ribbon")
    };
    // 64 px per tan(0.45) at 4 m puts the band within 7 rows of the center line.
    let outside = (w / 2, h / 2 - 14);
    let without = mean_luma(&shade(&[], 0.5), w, outside, 2);
    let sharp = mean_luma(&shade(&band, 0.0), w, outside, 2);
    let glowing = mean_luma(&shade(&band, 0.5), w, outside, 2);
    eprintln!("ribbon halo luma: none {without}, no bloom {sharp}, bloom {glowing}");
    assert!((sharp - without).abs() < 1.0);
    assert!(glowing > sharp + 5.0);
}

/// Uploads a plain white box, free of atlas detail that would hide shading defects.
fn upload_white_box(renderer: &mut GpuSceneRenderer, half_extents: Vec3) -> GpuMeshId {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};

    let white = TextureAssetChunk {
        width: 1,
        height: 1,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![vec![255; 4]],
    };
    let set = renderer
        .upload_texture_set(&pp_render::MaterialTextures {
            base_color: &white,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage: SurfaceCoverage::Solid,
        })
        .expect("white texture set");
    let mesh = build_box_mesh(half_extents, [0.5, 0.5, 0.5, 1.0], 1.0, 0.0, [0.0; 3]);
    let id = renderer.upload_mesh(&mesh).expect("upload box");
    renderer
        .set_mesh_textures(id, Some(set))
        .expect("known mesh");
    id
}

/// Furnace ambient plus a sun `elevation` radians above the horizon toward negative X.
fn sunlit(elevation: f32) -> SceneLightingParams {
    let mut lighting = uniform_furnace_lighting(0.12);
    lighting.atmosphere.sun_direction = Vec3::new(-elevation.cos(), elevation.sin(), 0.0);
    lighting.atmosphere.sun_intensity = 2.0;
    lighting
}

/// Brightness of every pixel in one image row.
fn row_luma(rgba: &[u8], width: u32, row: u32) -> Vec<f32> {
    (0..width)
        .map(|column| mean_luma(rgba, width, (column, row), 0))
        .collect()
}

#[test]
fn sunlit_ground_shows_no_shadow_acne_at_any_sun_height() {
    let size = 256_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let floor = upload_white_box(&mut renderer, Vec3::new(60.0, 0.5, 60.0));
    for tilt in [0.0_f32, 0.35] {
        let model = Mat4::from_quat(Quat::from_rotation_x(tilt))
            * Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0));
        let draws = [SceneDrawItem::new(floor, model)];
        for degrees in [12.0_f32, 35.0, 75.0] {
            let mut shoot = |sun_intensity| {
                let mut lighting = sunlit(degrees.to_radians());
                lighting.atmosphere.sun_intensity = sun_intensity;
                renderer
                    .render_frame_to_rgba8(&SceneFrameInput {
                        camera: RenderCamera {
                            position: Vec3::new(0.0, 6.0, 9.0),
                            target: Vec3::new(0.0, 0.0, -4.0),
                            ..RenderCamera::default()
                        },
                        lighting,
                        draw_items: &draws,
                        ..SceneFrameInput::default()
                    })
                    .expect("render floor")
            };
            let (lit, unlit) = (shoot(2.0), shoot(0.0));
            let mut roughest = 0.0_f32;
            for row in (size / 2..size).step_by(3) {
                let luma = row_luma(&lit, size, row);
                for w in luma.windows(3) {
                    roughest = roughest.max((w[1] - (w[0] + w[2]) * 0.5).abs());
                }
            }
            let center = (size / 2, size * 3 / 4);
            let gain = mean_luma(&lit, size, center, 8) - mean_luma(&unlit, size, center, 8);
            eprintln!("acne tilt={tilt} sun={degrees} roughness={roughest:.2} sun gain={gain:.1}");
            assert!(gain > 8.0, "the ground shadows itself: gain {gain}");
            assert!(roughest < 2.5, "acne of {roughest} at {degrees} degrees");
        }
    }
}

#[test]
fn contact_shadow_starts_at_the_caster_and_ends_in_a_soft_edge() {
    let size = 512_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let floor = upload_white_box(&mut renderer, Vec3::new(20.0, 0.5, 20.0));
    // A thin panel lets light through as soon as the bias exceeds its thickness.
    let caster = upload_white_box(&mut renderer, Vec3::new(0.02, 0.5, 0.5));
    let draws = [
        SceneDrawItem::new(floor, Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))),
        SceneDrawItem::new(caster, Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0))),
    ];
    // Looking straight down from beside the caster keeps its base in view.
    let (eye_x, height, fov) = (0.7_f32, 8.0_f32, 0.3_f32);
    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        let rgba = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(eye_x, height, 0.0),
                    target: Vec3::new(eye_x, 0.0, 0.0),
                    up: Vec3::NEG_Z,
                    fov_y_rad: fov,
                    ..RenderCamera::default()
                },
                lighting: sunlit(std::f32::consts::FRAC_PI_4),
                draw_items: &draws,
                ..SceneFrameInput::default()
            })
            .expect("render contact shadow");
        let pixel_m = 2.0 * height * (fov * 0.5).tan() / size as f32;
        let luma = row_luma(&rgba, size, size / 2);
        let column = |x: f32| ((x - eye_x) / pixel_m + size as f32 * 0.5) as usize;
        let (dark, bright) = (luma[column(0.5)], luma[column(1.5)]);
        assert!(
            bright > dark + 20.0,
            "shadow {dark} against ground {bright}"
        );

        let share = |value: f32| (value - dark) / (bright - dark);
        let shadow = &luma[column(0.02) + 2..column(0.87)];
        let gap = shadow.iter().filter(|l| share(**l) > 0.25).count() as f32 * pixel_m;
        let edge = &luma[column(0.87)..column(1.17)];
        let soft = edge
            .iter()
            .filter(|l| (0.1..0.9).contains(&share(**l)))
            .count() as f32
            * pixel_m;
        eprintln!("contact shadow light leak={gap:.3} m, penumbra={soft:.3} m");
        assert!(gap < 0.02, "shadow detaches from its caster by {gap} m");
        assert!(
            (0.01..0.15).contains(&soft),
            "penumbra is {soft} m wide instead of filtered"
        );
    }
}

#[test]
fn ambient_occlusion_darkens_contacts_without_bleeding_across_depth_edges() {
    let (w, h) = (480_u32, 270_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("headless renderer");
    let floor = upload_white_box(&mut renderer, Vec3::new(30.0, 0.5, 30.0));
    let wall = upload_white_box(&mut renderer, Vec3::new(30.0, 12.0, 0.5));
    let post = upload_white_box(&mut renderer, Vec3::new(0.4, 4.0, 0.4));
    let draws = [
        SceneDrawItem::new(floor, Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))),
        SceneDrawItem::new(wall, Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0))),
        SceneDrawItem::new(post, Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0))),
    ];
    let mut shoot = |enable_ssao| {
        renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, 2.4, 6.0),
                    target: Vec3::new(0.0, 1.4, 0.0),
                    fov_y_rad: 0.9,
                    ..RenderCamera::default()
                },
                lighting: SceneLightingParams {
                    enable_ssao,
                    ..uniform_furnace_lighting(0.4)
                },
                draw_items: &draws,
                ..SceneFrameInput::default()
            })
            .expect("render occlusion")
    };
    let (open, occluded) = (shoot(false), shoot(true));
    let ratio = |row: u32| -> Vec<f32> {
        row_luma(&occluded, w, row)
            .iter()
            .zip(row_luma(&open, w, row))
            .map(|(on, off)| on / off.max(1.0))
            .collect()
    };
    let lowest = |row: &[f32]| row.iter().copied().fold(1.0, f32::min);
    let project = |point: Vec3| {
        let eye = Vec3::new(0.0, 2.4, 6.0);
        let forward = (Vec3::new(0.0, 1.4, 0.0) - eye).normalize();
        let up = Vec3::X.cross(forward);
        let ray = (point - eye) / (point - eye).dot(forward);
        let px_per_unit = h as f32 * 0.5 / 0.45_f32.tan();
        (
            (w as f32 * 0.5 + ray.x * px_per_unit) as usize,
            (h as f32 * 0.5 - ray.dot(up) * px_per_unit) as u32,
        )
    };

    // The floor just in front of the post is a contact; the floor beside it is open.
    let (contact_x, contact_y) = project(Vec3::new(0.0, 0.0, 0.46));
    let contact = ratio(contact_y)[contact_x];
    let open_floor = ratio(contact_y)[project(Vec3::new(3.0, 0.0, 0.46)).0];
    // Two meters of air separate the post from the wall behind its upper half.
    let (edge, row) = project(Vec3::new(0.4, 2.2, 0.4));
    let halo = ratio(row);
    let wall_side = lowest(&halo[edge + 2..edge + 14]);
    let post_side = lowest(&halo[edge - 14..edge - 2]);
    // The dark crease between wall and floor passes behind the post.
    let (_, crease_row) = project(Vec3::new(0.0, 0.0, -2.5));
    let crease_line = ratio(crease_row);
    let crease = lowest(&crease_line[edge + 8..edge + 20]);
    let post_over_crease = lowest(&crease_line[edge - 14..edge - 2]);
    eprintln!(
        "ssao contact={contact:.3} open floor={open_floor:.3} halo wall={wall_side:.3} post={post_side:.3} crease={crease:.3} post over it={post_over_crease:.3}"
    );
    assert!(contact < 0.93, "contact is not darkened: {contact}");
    assert!(open_floor > 0.97, "open ground is darkened: {open_floor}");
    assert!(wall_side > 0.97, "halo on the wall: {wall_side}");
    assert!(post_side > 0.97, "halo on the post: {post_side}");
    assert!(crease < 0.95, "crease is not darkened: {crease}");
    assert!(
        post_over_crease > 0.99,
        "crease bleeds onto the post: {post_over_crease}"
    );
}

#[test]
fn triplanar_projections_blend_without_a_seam() {
    let size = 400_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let sphere = build_sphere_mesh(1.0, 96, 128, [0.5, 0.5, 0.5, 1.0], 1.0, 0.0, [0.0; 3]);
    let sphere = renderer.upload_mesh(&sphere).expect("upload sphere");
    let fov = 0.5_f32;
    let eye = 8.0_f32;
    let mut worst = 0.0_f32;
    // At the origin both projections would read the same texels where they meet.
    let center = Vec3::new(1.37, 0.0, 5.21);
    for layer in [MaterialAtlasId::SlateCliff, MaterialAtlasId::WeatheredStone] {
        let draws =
            [SceneDrawItem::new(sphere, Mat4::from_translation(center))
                .with_material(layer as u32)];
        let quarter = std::f32::consts::FRAC_PI_4;
        let rgba = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: center + Vec3::new(quarter.sin() * eye, 0.0, quarter.cos() * eye),
                    target: center,
                    fov_y_rad: fov,
                    ..RenderCamera::default()
                },
                lighting: uniform_furnace_lighting(0.5),
                draw_items: &draws,
                ..SceneFrameInput::default()
            })
            .expect("render sphere");
        // The X and Z projections weigh the same in the middle column of this view.
        let half = 90_u32;
        let mut steps = vec![0.0_f32; 2 * half as usize];
        for row in size / 2 - 60..size / 2 + 60 {
            let luma = row_luma(&rgba, size, row);
            for (index, step) in steps.iter_mut().enumerate() {
                let x = (size / 2 - half) as usize + index;
                *step += (luma[x + 1] - luma[x]).abs() / 120.0;
            }
        }
        let middle = steps[half as usize - 4..half as usize + 4]
            .iter()
            .copied()
            .fold(0.0, f32::max);
        let mut sorted = steps.clone();
        sorted.sort_by(f32::total_cmp);
        let typical = sorted[sorted.len() / 2];
        eprintln!("triplanar {layer:?} step at blend={middle:.2} typical={typical:.2}");
        assert!(typical > 0.2, "the material shows no detail");
        worst = worst.max(middle / typical);
    }
    assert!(worst < 1.6, "seam {worst} times the usual contrast");
}

#[test]
fn clouds_drift_while_a_clear_noon_sky_stands_still() {
    let mut renderer = GpuSceneRenderer::new_headless(320, 180).expect("headless renderer");
    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        let mut changed = |cloud_coverage| {
            renderer.set_settings(RenderSettings {
                cloud_coverage,
                ..RenderSettings::default()
            });
            let [before, after] = [0.0, 40.0].map(|time_sec| {
                renderer
                    .render_frame_to_rgba8(&SceneFrameInput {
                        camera: RenderCamera {
                            position: Vec3::new(0.0, 1.8, 0.0),
                            target: Vec3::new(0.0, 7.0, -10.0),
                            ..RenderCamera::default()
                        },
                        lighting: SceneLightingParams {
                            atmosphere: atmosphere_at_time(12.0),
                            time_sec,
                            ..SceneLightingParams::default()
                        },
                        ..SceneFrameInput::default()
                    })
                    .expect("render sky")
            });
            count_diff_pixels(&before, &after, 12)
        };
        let (clear, cloudy) = (changed(0.0), changed(0.52));
        eprintln!("sky pixels changed in 40 s: clear={clear} cloudy={cloudy}");
        assert_eq!(clear, 0);
        assert!(cloudy > 10_000, "clouds stand still: {cloudy}");
    }
}

#[test]
fn god_rays_light_open_air_but_not_shadowed_air() {
    let (w, h) = (320_u32, 180_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("headless renderer");
    let backdrop = upload_white_box(&mut renderer, Vec3::new(40.0, 20.0, 0.5));
    let roof = upload_white_box(&mut renderer, Vec3::new(20.0, 0.2, 20.0));
    let draws = [
        SceneDrawItem::new(backdrop, Mat4::from_translation(Vec3::new(0.0, 0.0, -18.0))),
        // Covers the left half of the view from above, out of sight of the camera.
        SceneDrawItem::new(roof, Mat4::from_translation(Vec3::new(-20.0, 14.0, -5.0))),
    ];
    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        let mut shoot = |enable_god_rays| {
            let mut lighting = uniform_furnace_lighting(0.05);
            lighting.atmosphere.sun_direction = Vec3::new(0.0, 1.0, 0.1).normalize();
            lighting.atmosphere.sun_intensity = 8.0;
            lighting.atmosphere.fog_density = 0.03;
            lighting.enable_god_rays = enable_god_rays;
            renderer
                .render_frame_to_rgba8(&SceneFrameInput {
                    camera: RenderCamera {
                        position: Vec3::new(0.0, 2.0, 8.0),
                        target: Vec3::new(0.0, 2.0, 0.0),
                        ..RenderCamera::default()
                    },
                    lighting,
                    draw_items: &draws,
                    ..SceneFrameInput::default()
                })
                .expect("render shafts")
        };
        let (off, on) = (shoot(false), shoot(true));
        let gain = |x| mean_luma(&on, w, (x, h / 2), 12) - mean_luma(&off, w, (x, h / 2), 12);
        let (shadowed, open) = (gain(w / 6), gain(w * 5 / 6));
        eprintln!("god ray gain: shadowed air={shadowed:.2} open air={open:.2}");
        assert!(open > 5.0, "no visible shaft: {open}");
        assert!(shadowed < open * 0.25, "shadowed air glows: {shadowed}");
    }
}

#[test]
fn fog_thickens_with_distance_and_thins_with_height() {
    let size = 128_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let target = upload_white_box(&mut renderer, Vec3::new(60.0, 60.0, 0.5));
    let mut blueness = |distance: f32, altitude: f32| {
        let mut lighting = uniform_furnace_lighting(0.4);
        lighting.atmosphere.fog_color = Vec3::new(0.0, 0.0, 0.8);
        lighting.atmosphere.fog_density = 0.02;
        lighting.atmosphere.fog_start = 5.0;
        let rgba = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, altitude, distance),
                    target: Vec3::new(0.0, altitude, 0.0),
                    ..RenderCamera::default()
                },
                lighting,
                draw_items: &[SceneDrawItem::new(
                    target,
                    Mat4::from_translation(Vec3::new(0.0, altitude, 0.0)),
                )],
                ..SceneFrameInput::default()
            })
            .expect("render fog");
        let center = ((size / 2 * size + size / 2) * 4) as usize;
        i32::from(rgba[center + 2]) - i32::from(rgba[center])
    };
    let near = blueness(5.0, 0.0);
    let middle = blueness(25.0, 0.0);
    let far = blueness(80.0, 0.0);
    let high = blueness(80.0, 70.0);
    eprintln!("fog tint near={near} middle={middle} far={far} far and high={high}");
    assert!(near.abs() < 12, "fog starts too early: {near}");
    assert!(near + 15 < middle && middle + 15 < far);
    assert!(
        high + 15 < far,
        "fog ignores altitude: {high} against {far}"
    );
}

#[test]
fn cutout_textures_open_holes_in_the_surface_and_its_shadow() {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::{MaterialTextures, SkinnedMeshData, SkinnedVertex};

    let size = 256_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let floor = upload_white_box(&mut renderer, Vec3::new(30.0, 0.5, 30.0));
    // A 4x4 image whose inner 2x2 texels are transparent.
    let texels = (0..16).flat_map(|i| {
        let inner = |v| v == 1 || v == 2;
        let alpha = if inner(i % 4) && inner(i / 4) { 0 } else { 255 };
        [220, 220, 220, alpha]
    });
    let holed = TextureAssetChunk {
        width: 4,
        height: 4,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![texels.collect()],
    };
    let mut upload = |coverage| {
        renderer
            .upload_texture_set(&MaterialTextures {
                base_color: &holed,
                normal: None,
                occlusion_roughness_metallic: None,
                emissive: None,
                coverage,
            })
            .expect("texture set")
    };
    let (opaque, cutout) = (
        upload(SurfaceCoverage::Solid),
        upload(SurfaceCoverage::Cutout),
    );

    // A horizontal 2 m square facing up, once static and once skinned.
    let corners = [[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0_f32]];
    let indices = vec![0, 1, 2, 0, 2, 3];
    let uv = |[x, z]: [f32; 2]| [x * 0.5 + 0.5, z * 0.5 + 0.5];
    let still = renderer
        .upload_mesh(&pp_render::MeshData {
            vertices: corners
                .map(|c| {
                    let surface = [uv(c)[0], uv(c)[1], 1.0, 0.0];
                    let (pos, up) = ([c[0], 0.0, c[1]], [0.0, 1.0, 0.0]);
                    pp_render::PbrVertex::new(pos, up, [1.0; 4], surface, [0.0; 3], 1.0)
                })
                .to_vec(),
            indices: indices.clone(),
        })
        .expect("static square");
    let skinned = renderer
        .upload_skinned_mesh(&SkinnedMeshData {
            vertices: corners
                .map(|c| SkinnedVertex {
                    pos: [c[0], 0.0, c[1]],
                    normal: [0.0, 1.0, 0.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: uv(c),
                    color: [1.0; 4],
                    rough_metal_mat_ao: [1.0, 0.0, 0.0, 1.0],
                    emissive: [0.0; 3],
                    joints: [0; 4],
                    weights: [1.0, 0.0, 0.0, 0.0],
                })
                .to_vec(),
            indices,
            bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
        })
        .expect("skinned square");

    let ground = SceneDrawItem::new(floor, Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0)));
    let raised = Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0));
    let bones = [Mat4::IDENTITY; HUMANOID_BONE_COUNT];
    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        for is_skinned in [false, true] {
            let mut shoot = |textures, from: Vec3| {
                renderer
                    .set_mesh_textures(still, Some(textures))
                    .expect("static mesh");
                renderer
                    .set_skinned_mesh_textures(skinned, Some(textures))
                    .expect("skinned mesh");
                let items = [ground, SceneDrawItem::new(still, raised)];
                let people = [SkinnedDrawItem::new(skinned, raised)];
                let count = usize::from(is_skinned);
                let mut lighting = sunlit(1.4);
                lighting.enable_ssao = false;
                let rgba = renderer
                    .render_frame_to_rgba8(&SceneFrameInput {
                        camera: RenderCamera {
                            position: from,
                            target: Vec3::ZERO,
                            up: Vec3::NEG_Z,
                            ..RenderCamera::default()
                        },
                        lighting,
                        draw_items: &items[..2 - count],
                        skinned_draws: &people[..count],
                        bone_matrices: &bones,
                        ..SceneFrameInput::default()
                    })
                    .expect("frame");
                mean_luma(&rgba, size, (size / 2, size / 2), 2)
            };
            // From above the hole shows the sunlit floor, and from under the square, whose
            // back is out of the frame, the light passing through it.
            let above = Vec3::new(0.0, 6.0, 0.0);
            let below = Vec3::new(0.0, 1.2, 0.0);
            let (shaded, lit) = (shoot(opaque, below), shoot(cutout, below));
            assert!(
                lit > shaded + 20.0,
                "skinned {is_skinned}: light through the hole {lit}, blocked {shaded}"
            );
            let through = shoot(cutout, above);
            assert!(
                (through - lit).abs() < 6.0,
                "skinned {is_skinned}: floor through the hole {through}, directly {lit}"
            );
        }
    }
}

#[test]
fn released_uploads_free_their_memory_and_their_handles_stay_dead() {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::{GpuResourceUsage, MaterialTextures};

    let mut renderer = GpuSceneRenderer::new_headless(96, 64).expect("headless renderer");
    let empty = renderer
        .render_frame_to_rgba8(&SceneFrameInput::default())
        .expect("empty frame");
    let sphere = build_sphere_mesh(1.0, 96, 128, [1.0; 4], 0.8, 0.0, [0.0; 3]);
    let body = build_skinned_humanoid_mesh(HumanoidMeshConfig::default());
    let bones = vec![Mat4::IDENTITY; HUMANOID_BONE_COUNT];
    let map = TextureAssetChunk {
        width: 512,
        height: 512,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![vec![200; 512 * 512 * 4]],
    };

    // Bytes the driver reports as handed out, once the GPU is done with every frame.
    let allocated = |renderer: &GpuSceneRenderer| {
        renderer
            .device()
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .expect("device idles");
        let report = renderer.device().generate_allocator_report();
        report.map(|report| report.total_allocated_bytes)
    };
    let mut baseline = None;
    let mut previous = None;
    for cycle in 0..24 {
        let mesh = renderer.upload_mesh(&sphere).expect("mesh");
        let skinned = renderer.upload_skinned_mesh(&body).expect("skinned mesh");
        let set = renderer
            .upload_texture_set(&MaterialTextures {
                base_color: &map,
                normal: None,
                occlusion_roughness_metallic: None,
                emissive: None,
                coverage: SurfaceCoverage::Solid,
            })
            .expect("texture set");
        renderer
            .set_mesh_textures(mesh, Some(set))
            .expect("live handles");
        let usage = renderer.resource_usage();
        assert_eq!(
            (usage.meshes, usage.skinned_meshes, usage.texture_sets),
            (1, 1, 1)
        );
        // The authored map and three single-texel constants.
        assert_eq!(usage.texture_bytes, 512 * 512 * 4 + 12);
        assert!(usage.mesh_bytes > 400_000);

        let draws = [SceneDrawItem::new(mesh, Mat4::IDENTITY)];
        let skinned_draws = [SkinnedDrawItem::new(skinned, Mat4::IDENTITY)];
        let input = SceneFrameInput {
            draw_items: &draws,
            skinned_draws: &skinned_draws,
            bone_matrices: &bones,
            foliage_mesh: Some(mesh),
            ..SceneFrameInput::default()
        };
        let drawn = renderer.render_frame_to_rgba8(&input).expect("frame");
        assert!(count_diff_pixels(&drawn, &empty, 12) > 100);

        // A mesh outlives its textures.
        renderer.release_texture_set(set).expect("first release");
        renderer.render_frame_to_rgba8(&input).expect("atlas frame");
        renderer.release_mesh(mesh).expect("first release");
        renderer
            .release_skinned_mesh(skinned)
            .expect("first release");
        assert_eq!(renderer.resource_usage(), GpuResourceUsage::default());

        assert!(renderer.release_texture_set(set).is_err());
        assert!(renderer.release_mesh(mesh).is_err());
        assert!(renderer.release_skinned_mesh(skinned).is_err());
        assert!(renderer.replace_mesh(mesh, &sphere).is_err());
        let gone = renderer.render_frame_to_rgba8(&input).expect("empty frame");
        assert_eq!(gone, empty, "released meshes are no longer drawn");

        assert_ne!(previous, Some(mesh), "a reused slot gets a new handle");
        previous = Some(mesh);
        // The first cycles grow buffers that the renderer keeps.
        match cycle {
            2 => baseline = allocated(&renderer),
            23 => {
                let last = allocated(&renderer);
                eprintln!("allocated bytes after cycle 3: {baseline:?}, after 24: {last:?}");
                if let (Some(first), Some(last)) = (baseline, last) {
                    assert!(last <= first, "GPU memory grew from {first} to {last}");
                }
            }
            _ => {}
        }
    }
}

#[test]
fn draws_of_one_mesh_shade_with_their_own_material() {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::{MaterialTextures, PbrMaterial};

    let (w, h) = (320_u32, 128_u32);
    let mut renderer = GpuSceneRenderer::new_headless(w, h).expect("headless renderer");
    let sphere = build_sphere_mesh(1.0, 24, 32, [1.0; 4], 1.0, 1.0, [0.0; 3]);
    let sphere = renderer.upload_mesh(&sphere).expect("sphere");
    let solid = |texel: [u8; 4]| TextureAssetChunk {
        width: 1,
        height: 1,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![texel.to_vec()],
    };
    let (green, glow) = (solid([20, 220, 20, 255]), solid([255; 4]));
    let set = renderer
        .upload_texture_set(&MaterialTextures {
            base_color: &green,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: Some(&glow),
            coverage: SurfaceCoverage::Solid,
        })
        .expect("texture set");

    let matte = PbrMaterial {
        metallic: 0.0,
        ..PbrMaterial::default()
    };
    let red = PbrMaterial {
        base_color: [0.8, 0.03, 0.03],
        ..matte
    };
    let blue_light = PbrMaterial {
        base_color: [0.0; 3],
        emissive: [0.0, 0.0, 0.8],
        ..matte
    };
    let leaves = PbrMaterial {
        textures: Some(set),
        ..matte
    };
    let place = |x: f32| {
        SceneDrawItem::new(sphere, Mat4::from_translation(Vec3::new(x, 0.0, 0.0)))
            .with_lobe(SurfaceLobe::Standard)
    };
    let draws = [
        place(-3.6).with_pbr_material(0),
        place(-1.2).with_pbr_material(1),
        place(1.2).with_pbr_material(2),
        place(3.6),
    ];
    let shoot = |renderer: &mut GpuSceneRenderer, draws: &[SceneDrawItem]| {
        let rgba = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, 0.0, 9.0),
                    target: Vec3::ZERO,
                    fov_y_rad: 30.0_f32.to_radians(),
                    ..RenderCamera::default()
                },
                lighting: uniform_furnace_lighting(0.5),
                draw_items: draws,
                ..SceneFrameInput::default()
            })
            .expect("frame");
        // 64 px cover tan(15 deg) * 9 m.
        [-3.6_f32, -1.2, 1.2, 3.6].map(|x| {
            let column = (160.0 + x * 64.0 / (9.0 * 15.0_f32.to_radians().tan())) as usize;
            let at = (64 * w as usize + column) * 4;
            [rgba[at], rgba[at + 1], rgba[at + 2]].map(i32::from)
        })
    };

    let bare = shoot(&mut renderer, &draws);
    assert_eq!(
        bare,
        shoot(
            &mut renderer,
            &[place(-3.6), place(-1.2), place(1.2), place(3.6)]
        )
    );

    renderer
        .set_materials(&[red, blue_light, leaves])
        .expect("valid materials");
    let shaded = shoot(&mut renderer, &draws);
    eprintln!("materials: {shaded:?}, without: {bare:?}");
    let [[r, g, b], [er, eg, eb], [lr, lg, lb], plain] = shaded;
    assert!(r > g + 60 && r > b + 60, "red factor");
    assert!(eb > er + 60 && eb > eg + 60, "blue emission without a map");
    assert!(lg > lr + 40 && lg > lb + 40, "green map");
    assert_eq!(plain, bare[3], "draws without a material keep their look");

    // Emission multiplies the emissive map, and a released set leaves only the factors.
    let lit_leaves = PbrMaterial {
        emissive: [0.9, 0.0, 0.0],
        ..leaves
    };
    renderer
        .set_materials(&[red, blue_light, lit_leaves])
        .expect("valid materials");
    assert!(shoot(&mut renderer, &draws)[2][0] > lr + 60);
    renderer.release_texture_set(set).expect("live set");
    let [_, _, [r, g, b], _] = shoot(&mut renderer, &draws);
    assert!(
        r > g + 20 && (g - b).abs() < 25,
        "white and red: {r} {g} {b}"
    );

    // Skinned draws pick from the same list.
    let body = build_skinned_humanoid_mesh(HumanoidMeshConfig::default());
    let body = renderer.upload_skinned_mesh(&body).expect("body");
    let mut chest = |draw: SkinnedDrawItem| {
        let rgba = renderer
            .render_frame_to_rgba8(&SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, 1.2, 3.0),
                    target: Vec3::new(0.0, 1.2, 0.0),
                    ..RenderCamera::default()
                },
                lighting: uniform_furnace_lighting(0.5),
                skinned_draws: &[draw],
                bone_matrices: &[Mat4::IDENTITY; HUMANOID_BONE_COUNT],
                ..SceneFrameInput::default()
            })
            .expect("frame");
        let at = ((h / 2 * w + w / 2) * 4) as usize;
        i32::from(rgba[at + 2]) - i32::from(rgba[at])
    };
    let draw = SkinnedDrawItem::new(body, Mat4::IDENTITY);
    let (own, lit) = (chest(draw), chest(draw.with_pbr_material(1)));
    assert!(lit > own + 60, "skinned emission: {own} to {lit}");

    let before = shoot(&mut renderer, &draws);
    let broken = PbrMaterial {
        roughness: f32::NAN,
        ..matte
    };
    assert!(renderer.set_materials(&[broken]).is_err());
    assert!(renderer.set_materials(&[leaves]).is_err());
    assert_eq!(
        shoot(&mut renderer, &draws),
        before,
        "a rejected list changes nothing"
    );
}

#[test]
fn blended_meshes_sort_by_distance_and_let_the_background_through() {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::{MaterialTextures, MeshData, PbrMaterial, PbrVertex};

    let size = 128_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    renderer.set_settings(RenderSettings {
        cloud_coverage: 0.0,
        ..RenderSettings::default()
    });
    let mut texture_set = |coverage| {
        let half_clear = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255, 255, 255, 128]],
        };
        let set = renderer.upload_texture_set(&MaterialTextures {
            base_color: &half_clear,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage,
        });
        Some(set.expect("texture set"))
    };
    let one_sided = texture_set(SurfaceCoverage::Blended { two_sided: false });
    let two_sided = texture_set(SurfaceCoverage::Blended { two_sided: true });
    let glow = |emissive, textures| PbrMaterial {
        base_color: [0.0; 3],
        emissive,
        textures,
        ..PbrMaterial::default()
    };
    let (red, green) = ([0.6, 0.0, 0.0], [0.0, 0.6, 0.0]);
    renderer
        .set_materials(&[
            glow(red, one_sided),
            glow(green, one_sided),
            glow(green, two_sided),
        ])
        .expect("materials");

    // A square facing the camera at positive Z.
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let vertices = corners.map(|[x, y]| {
        let surface = [0.0, 0.0, 1.0, 0.0];
        PbrVertex::new(
            [x, y, 0.0],
            [0.0, 0.0, 1.0],
            [1.0; 4],
            surface,
            [0.0; 3],
            1.0,
        )
    });
    let square = renderer
        .upload_mesh(&MeshData {
            vertices: vertices.to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .expect("square");
    let item = |material, z, turn: f32| {
        let model = Mat4::from_translation(Vec3::new(0.0, 5.0, z)) * Mat4::from_rotation_y(turn);
        SceneDrawItem::new(square, model).with_pbr_material(material)
    };
    for mode in [
        SceneDepthMode::ForwardFinite,
        SceneDepthMode::ReverseInfinite,
    ] {
        renderer.set_depth_mode(mode);
        eprintln!("depth-mode fixture: {mode:?}");
        let mut center = |draws: &[SceneDrawItem]| {
            let input = SceneFrameInput {
                camera: RenderCamera {
                    position: Vec3::new(0.0, 5.0, 4.0),
                    target: Vec3::new(0.0, 5.0, 0.0),
                    ..RenderCamera::default()
                },
                lighting: SceneLightingParams {
                    bloom_intensity: 0.0,
                    ..uniform_furnace_lighting(0.3)
                },
                draw_items: draws,
                ..SceneFrameInput::default()
            };
            let rgba = renderer.render_frame_to_rgba8(&input).expect("frame");
            let at = ((size / 2 * size + size / 2) * 4) as usize;
            [rgba[at], rgba[at + 1], rgba[at + 2]].map(i32::from)
        };

        let empty = center(&[]);
        let (far_red, near_green) = (item(0, -1.0, 0.0), item(1, 1.0, 0.0));
        let sorted = center(&[far_red, near_green]);
        assert_eq!(sorted, center(&[near_green, far_red]), "order of the list");
        assert!(sorted[1] > sorted[0] + 20, "nearer green wins: {sorted:?}");
        let swapped = center(&[item(0, 1.0, 0.0), item(1, -1.0, 0.0)]);
        assert!(swapped[0] > swapped[1] + 20, "nearer red wins: {swapped:?}");

        // Blue comes only from the background.
        let single = center(&[near_green]);
        assert!(
            single[2] > 20 && single[2] < empty[2],
            "background shines through: {single:?} over {empty:?}"
        );
        let half_turn = std::f32::consts::PI;
        assert_eq!(center(&[item(1, 1.0, half_turn)]), empty, "one-sided");
        assert_ne!(center(&[item(2, 1.0, half_turn)]), empty, "two-sided");
    }
}

#[test]
fn uneven_scale_shades_like_a_mesh_modelled_in_that_shape() {
    let size = 128_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let sphere = build_sphere_mesh(1.0, 32, 48, [0.6, 0.6, 0.6, 1.0], 0.6, 0.0, [0.0; 3]);
    let scale = Vec3::new(1.6, 0.4, 1.0);
    let mut flat = sphere.clone();
    for vertex in &mut flat.vertices {
        vertex.pos = (Vec3::from_array(vertex.pos) * scale).to_array();
        let normal = Vec3::from_array(vertex.normal) / scale;
        vertex.normal = normal.normalize().to_array();
    }
    let sphere = renderer.upload_mesh(&sphere).expect("sphere");
    let flat = renderer.upload_mesh(&flat).expect("flat sphere");
    let lift = Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0));
    let mut shoot = |mesh, model| {
        let rgba = renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera: RenderCamera {
                position: Vec3::new(0.0, 6.5, 4.0),
                target: Vec3::new(0.0, 5.0, 0.0),
                ..RenderCamera::default()
            },
            lighting: sunlit(0.6),
            draw_items: &[SceneDrawItem::new(mesh, model)],
            ..SceneFrameInput::default()
        });
        rgba.expect("frame")
    };
    let modelled = shoot(flat, lift);
    let scaled = shoot(sphere, lift * Mat4::from_scale(scale));
    let different = count_diff_pixels(&modelled, &scaled, 12);
    assert!(different < 20, "{different} pixels differ");
}

#[test]
fn mirrored_draws_keep_their_outside() {
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::{MaterialTextures, PbrMaterial};

    let size = 128_u32;
    let mut renderer = GpuSceneRenderer::new_headless(size, size).expect("headless renderer");
    let mut material = |coverage, alpha| {
        let color = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![200, 160, 120, alpha]],
        };
        let set = renderer.upload_texture_set(&MaterialTextures {
            base_color: &color,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage,
        });
        PbrMaterial {
            textures: Some(set.expect("texture set")),
            ..PbrMaterial::default()
        }
    };
    let materials = [
        material(SurfaceCoverage::Solid, 255),
        material(SurfaceCoverage::Cutout, 255),
        material(SurfaceCoverage::Blended { two_sided: false }, 128),
    ];
    renderer.set_materials(&materials).expect("materials");
    // Its mirror image is the sphere itself, so both must look the same.
    let sphere = build_sphere_mesh(0.8, 32, 48, [1.0; 4], 0.6, 0.0, [0.0; 3]);
    let sphere = renderer.upload_mesh(&sphere).expect("sphere");
    let mut shoot = |material, side: f32| {
        let at = |x| Mat4::from_translation(Vec3::new(x, 5.0, 0.0));
        let mirror = Mat4::from_scale(Vec3::new(side, 1.0, 1.0));
        let draws = [at(-1.0), at(1.0) * mirror]
            .map(|model| SceneDrawItem::new(sphere, model).with_pbr_material(material));
        let rgba = renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera: RenderCamera {
                position: Vec3::new(0.0, 5.5, 5.0),
                target: Vec3::new(0.0, 5.0, 0.0),
                ..RenderCamera::default()
            },
            lighting: sunlit(0.6),
            draw_items: &draws,
            ..SceneFrameInput::default()
        });
        rgba.expect("frame")
    };
    for material in 0..3 {
        let different = count_diff_pixels(&shoot(material, 1.0), &shoot(material, -1.0), 12);
        assert!(
            different < 20,
            "material {material}: {different} pixels differ"
        );
    }
}

#[test]
fn mesh_batch_validation_failure_keeps_every_old_buffer_and_allows_retry()
-> pp_base::EngineResult<()> {
    let mut renderer = GpuSceneRenderer::new_headless(97, 65)?;
    let original = build_sphere_mesh(0.8, 12, 16, [0.9, 0.2, 0.1, 1.0], 0.8, 0.0, [0.0; 3]);
    let replacement = build_sphere_mesh(1.0, 20, 24, [0.1, 0.8, 0.2, 1.0], 0.8, 0.0, [0.0; 3]);
    let a = renderer.upload_mesh(&original)?;
    let b = renderer.upload_mesh(&original)?;
    let draws = [
        SceneDrawItem::new(a, Mat4::from_translation(Vec3::new(-0.9, 0.0, 0.0))),
        SceneDrawItem::new(b, Mat4::from_translation(Vec3::new(0.9, 0.0, 0.0))),
    ];
    let input = SceneFrameInput {
        draw_items: &draws,
        ..SceneFrameInput::default()
    };
    let before = renderer.render_frame_to_rgba8(&input)?;
    let usage = renderer.resource_usage();
    let mut invalid = original.clone();
    invalid.indices[0] = u32::MAX;
    assert!(
        renderer
            .replace_mesh_batch(&[(a, &replacement), (b, &invalid)])
            .is_err()
    );
    assert_eq!(renderer.resource_usage(), usage);
    assert_eq!(renderer.render_frame_to_rgba8(&input)?, before);
    assert!(
        renderer
            .replace_mesh_batch(&[(a, &replacement), (a, &replacement)])
            .is_err()
    );
    assert_eq!(renderer.resource_usage(), usage);
    renderer.replace_mesh_batch(&[(a, &replacement), (b, &replacement)])?;
    assert_eq!(renderer.resource_usage().meshes, 2);
    assert!(renderer.resource_usage().mesh_bytes > usage.mesh_bytes);
    let after = renderer.render_frame_to_rgba8(&input)?;
    assert!(count_diff_pixels(&before, &after, 10) > 10);
    renderer.release_mesh(a)?;
    renderer.release_mesh(b)?;
    assert_eq!(
        renderer.resource_usage(),
        pp_render::GpuResourceUsage::default()
    );
    Ok(())
}

#[test]
fn compatible_solid_props_reduce_actual_draws_and_preserve_scene() -> pp_base::EngineResult<()> {
    let mut renderer = GpuSceneRenderer::new_headless(1280, 720)?;
    let mut ids = Vec::new();
    for kind in 0..5 {
        let mesh = build_sphere_mesh(
            0.36,
            8 + kind * 2,
            12 + kind * 2,
            [0.25 + kind as f32 * 0.12, 0.5, 0.3, 1.0],
            0.8,
            0.0,
            [0.0; 3],
        );
        ids.push(renderer.upload_mesh(&mesh)?);
    }
    let mut items = Vec::new();
    for i in 0..205 {
        let x = i % 21;
        let z = i / 21;
        let mut item = SceneDrawItem::new(
            ids[i % 5],
            Mat4::from_translation(Vec3::new(x as f32 * 0.95 - 9.5, 0.0, z as f32 * 0.95 - 4.5)),
        );
        item.casts_shadow = false;
        items.push(item);
    }
    let camera = RenderCamera {
        position: Vec3::new(0.0, 24.0, 22.0),
        target: Vec3::ZERO,
        far: 100.0,
        ..Default::default()
    };
    let input = SceneFrameInput {
        camera,
        draw_items: &items,
        ..SceneFrameInput::default()
    };
    let before = renderer.render_frame_to_rgba8(&input)?;
    let baseline = renderer.static_frame_receipt();
    assert_eq!(baseline.scene.solid_draws, 205);
    assert_eq!(baseline.scene.solid_instances, 205);
    assert_eq!(baseline.depth.solid_draws, 205);
    renderer.set_static_batching(true);
    let after = renderer.render_frame_to_rgba8(&input)?;
    let optimized = renderer.static_frame_receipt();
    assert_eq!(optimized.scene.solid_draws, 5);
    assert_eq!(optimized.depth.solid_draws, 5);
    assert_eq!(optimized.scene.solid_instances, 205);
    assert_eq!(optimized.depth.solid_instances, 205);
    assert_eq!(optimized.uploaded_items, 205);
    assert_eq!(optimized.uploaded_bytes, 205 * 112);
    assert!(optimized.shadows.iter().all(|pass| pass.solid_draws == 0));
    let diff = count_diff_pixels(&before, &after, 0);
    eprintln!(
        "205-prop same scene: baseline={baseline:?}, optimized={optimized:?}, changed pixels={diff}"
    );
    assert_eq!(diff, 0);

    // Interleave culled rows in the exact same group; move one into view
    // and one out without changing the number of visible instances.
    let mut mixed = Vec::new();
    for (i, &item) in items.iter().enumerate() {
        if i % 20 == 0 {
            let mut off = item;
            off.model = Mat4::from_translation(Vec3::new(1000.0, 0.0, 0.0));
            mixed.push(off);
        }
        mixed.push(item);
    }
    let input = SceneFrameInput {
        camera,
        draw_items: &mixed,
        ..SceneFrameInput::default()
    };
    renderer.render_frame_to_rgba8(&input)?;
    let culled = renderer.static_frame_receipt();
    assert_eq!(culled.submitted_items, 216);
    assert_eq!(culled.uploaded_items, 205);
    assert_eq!(culled.scene.solid_draws, 5);
    mixed[0].model = mixed[1].model;
    mixed[1].model = Mat4::from_translation(Vec3::new(1000.0, 0.0, 0.0));
    let input = SceneFrameInput {
        camera,
        draw_items: &mixed,
        ..SceneFrameInput::default()
    };
    let moved = renderer.render_frame_to_rgba8(&input)?;
    assert_eq!(renderer.static_frame_receipt().scene.solid_instances, 205);
    assert_eq!(renderer.static_frame_receipt().scene.solid_draws, 5);
    assert_eq!(count_diff_pixels(&moved, &after, 0), 0);
    for id in ids {
        renderer.release_mesh(id)?;
    }
    assert_eq!(
        renderer.resource_usage(),
        pp_render::GpuResourceUsage::default()
    );
    Ok(())
}

#[test]
fn static_index_width_actual_buffers_and_mixed_draws() -> pp_base::EngineResult<()> {
    use pp_render::{MeshData, PBR_VERTEX_BYTES};
    let mut renderer = GpuSceneRenderer::new_headless(160, 120)?;
    let base = build_box_mesh(Vec3::splat(1.2), [0.8, 0.4, 0.2, 1.], 0.5, 0., [0.; 3]);
    let mut narrow = base.clone();
    narrow.vertices.resize(65_537, base.vertices[0]);
    // Both cases retain exactly the same vertex array, bounds and expanded
    // corners. Only the maximum referenced ordinal differs by one.
    narrow.vertices[65_535] = base.vertices[0];
    narrow.vertices[65_536] = base.vertices[0];
    let mut wide = narrow.clone();
    for i in &mut narrow.indices {
        if *i == 0 {
            *i = 65_535;
        }
    }
    for i in &mut wide.indices {
        if *i == 0 {
            *i = 65_536;
        }
    }
    assert_eq!(narrow.indices.iter().copied().max(), Some(65_535));
    assert_eq!(wide.indices.iter().copied().max(), Some(65_536));
    for (a, b) in narrow.indices.iter().zip(&wide.indices) {
        assert_eq!(
            narrow.vertices[*a as usize].to_raw().map(f32::to_bits),
            wide.vertices[*b as usize].to_raw().map(f32::to_bits)
        );
    }
    let initial = renderer.resource_usage();
    let n = renderer.upload_mesh(&narrow)?;
    let after_n = renderer.resource_usage();
    let w = renderer.upload_mesh(&wide)?;
    let after_w = renderer.resource_usage();
    let n_bytes = after_n.mesh_bytes - initial.mesh_bytes;
    let w_bytes = after_w.mesh_bytes - after_n.mesh_bytes;
    let vertex_bytes = (narrow.vertices.len() * PBR_VERTEX_BYTES) as u64;
    let index_count = narrow.indices.len() as u64;
    let empty = renderer.upload_mesh(&MeshData::new())?;
    assert_eq!(renderer.resource_usage().mesh_bytes - after_w.mesh_bytes, 8);
    let camera = RenderCamera {
        position: Vec3::new(0., 4., 7.),
        target: Vec3::new(0., 0.7, 0.),
        ..RenderCamera::default()
    };
    let at = |x, side| {
        Mat4::from_translation(Vec3::new(x, 0.7, 0.)) * Mat4::from_scale(Vec3::new(side, 1., 1.))
    };
    renderer.set_static_batching(true);
    let mut shoot = |pair: [GpuMeshId; 2]| -> pp_base::EngineResult<_> {
        let draws = [
            SceneDrawItem::new(pair[0], at(-1.2, 1.)),
            SceneDrawItem::new(pair[1], at(1.2, -1.)),
        ];
        let pixels = renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting: sunlit(0.6),
            draw_items: &draws,
            ..SceneFrameInput::default()
        })?;
        Ok((pixels, renderer.static_frame_receipt()))
    };
    let (ww, baseline) = shoot([w, w])?;
    let (nn, narrow_receipt) = shoot([n, n])?;
    let (nw, mixed_receipt) = shoot([n, w])?;
    assert_eq!(ww, nn);
    assert_eq!(ww, nw);
    assert_eq!(baseline.scene, narrow_receipt.scene);
    assert_eq!(baseline.scene, mixed_receipt.scene);
    assert_eq!(baseline.depth, narrow_receipt.depth);
    assert_eq!(baseline.depth, mixed_receipt.depth);
    assert_eq!(baseline.shadows, narrow_receipt.shadows);
    assert_eq!(baseline.shadows, mixed_receipt.shadows);
    assert!(baseline.depth.solid_instances > 0);
    assert!(baseline.shadows.iter().any(|p| p.solid_instances > 0));
    assert_eq!(
        n_bytes,
        pp_render::static_mesh_buffer_bytes(narrow.vertices.len(), &narrow.indices)
    );
    assert_eq!(
        w_bytes,
        pp_render::static_mesh_buffer_bytes(wide.vertices.len(), &wide.indices)
    );
    let no_mesh = renderer.render_frame_to_rgba8(&SceneFrameInput {
        camera,
        lighting: sunlit(0.6),
        ..SceneFrameInput::default()
    })?;
    let visible = count_diff_pixels(&ww, &no_mesh, 0);
    assert!(visible > 0);
    let skin = build_skinned_humanoid_mesh(HumanoidMeshConfig::default());
    let before_skin = renderer.resource_usage();
    let skinned = renderer.upload_skinned_mesh(&skin)?;
    let skin_bytes = renderer.resource_usage().mesh_bytes - before_skin.mesh_bytes;
    assert_eq!(
        skin_bytes,
        (skin.packed_words().len() * 4 + skin.indices.len() * 8) as u64
    );
    // Exercise mixed sorted static/skinned blending and two additional
    // triangle-list paths (cutout and foliage), using identical corners.
    use pp_assets::{TextureAssetChunk, TexturePixelFormat};
    use pp_render::{MaterialTextures, PbrMaterial};
    let mut sets = Vec::new();
    for (coverage, alpha) in [
        (SurfaceCoverage::Solid, 255),
        (SurfaceCoverage::Cutout, 255),
        (SurfaceCoverage::Blended { two_sided: false }, 128),
    ] {
        let color = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![200, 160, 120, alpha]],
        };
        sets.push(renderer.upload_texture_set(&MaterialTextures {
            base_color: &color,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: None,
            coverage,
        })?);
    }
    let materials: Vec<_> = sets
        .iter()
        .map(|&set| PbrMaterial {
            textures: Some(set),
            ..PbrMaterial::default()
        })
        .collect();
    renderer.set_materials(&materials)?;
    // Use actual grass blade geometry in front of the background objects so
    // the foliage comparison observes pixels, not merely submitted commands.
    let mut grass_n = build_grass_blade_mesh();
    let root = grass_n.vertices[0];
    grass_n.vertices.resize(65_537, root);
    let mut grass_w = grass_n.clone();
    for i in &mut grass_n.indices {
        if *i == 0 {
            *i = 65_535;
        }
    }
    for i in &mut grass_w.indices {
        if *i == 0 {
            *i = 65_536;
        }
    }
    let gn = renderer.upload_mesh(&grass_n)?;
    let gw = renderer.upload_mesh(&grass_w)?;
    let blades = [-1.4, 1.4].map(|x| FoliageInstanceGpu {
        position: Vec3::new(x, 0., 2.2),
        scale: 1.5,
        height_mul: 1.,
        yaw: 0.6,
        phase: 0.,
        color: [0.4, 1., 0.3],
        tip_boost: 0.5,
    });
    renderer.update_foliage_instances(&blades);
    let mixed_shoot = |renderer: &mut GpuSceneRenderer,
                       pair: [GpuMeshId; 2],
                       foliage: Option<GpuMeshId>,
                       skin_enabled: bool|
     -> pp_base::EngineResult<_> {
        let draws = [
            SceneDrawItem::new(pair[0], at(-1.7, 1.)).with_pbr_material(0),
            SceneDrawItem::new(pair[0], at(-0.8, 1.)).with_pbr_material(0),
            SceneDrawItem::new(pair[1], at(0.6, -1.)).with_pbr_material(1),
            SceneDrawItem::new(pair[0], at(1.7, -1.)).with_pbr_material(2),
        ];
        let skins = [
            SkinnedDrawItem::new(skinned, Mat4::from_translation(Vec3::new(0., 0., 1.2)))
                .with_pbr_material(2),
        ];
        let pixels = renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting: sunlit(0.6),
            draw_items: &draws,
            skinned_draws: if skin_enabled { &skins } else { &[] },
            bone_matrices: &[Mat4::IDENTITY; HUMANOID_BONE_COUNT],
            foliage_mesh: foliage,
            ..SceneFrameInput::default()
        })?;
        Ok((
            pixels,
            renderer.static_frame_receipt(),
            renderer.foliage_frame_receipt(),
        ))
    };
    let (mixed_wide, wide_commands, wide_foliage) =
        mixed_shoot(&mut renderer, [w, w], Some(gw), true)?;
    let (mixed_narrow, narrow_commands, narrow_foliage) =
        mixed_shoot(&mut renderer, [n, n], Some(gn), true)?;
    let (mixed_both, both_commands, both_foliage) =
        mixed_shoot(&mut renderer, [n, w], Some(gn), true)?;
    assert_eq!(mixed_wide, mixed_narrow);
    assert_eq!(mixed_wide, mixed_both);
    assert_eq!(wide_commands, narrow_commands);
    assert_eq!(wide_commands, both_commands);
    assert_eq!(wide_foliage, narrow_foliage);
    assert_eq!(wide_foliage, both_foliage);
    assert_eq!(wide_commands.scene.solid_instances, 2);
    assert_eq!(wide_commands.scene.solid_draws, 1);
    assert_eq!(wide_commands.scene.cutout_instances, 1);
    assert!(wide_commands.depth.cutout_instances > 0);
    assert!(wide_commands.shadows.iter().any(|p| p.cutout_instances > 0));
    assert_eq!(wide_foliage.scene_draws, 1);
    assert!(wide_foliage.shadow_draws > 0);
    let (no_skin, _, _) = mixed_shoot(&mut renderer, [w, w], Some(gw), false)?;
    let (no_foliage, _, _) = mixed_shoot(&mut renderer, [w, w], None, true)?;
    let skin_visible = count_diff_pixels(&mixed_wide, &no_skin, 0);
    let foliage_visible = count_diff_pixels(&mixed_wide, &no_foliage, 0);
    assert!(skin_visible > 0);
    assert!(foliage_visible > 0);
    // Width-changing replacement must refresh the actual bind format as
    // well as buffer allocation; preserve IDs and exact rendered pixels.
    let before = renderer.resource_usage();
    renderer.replace_mesh(n, &wide)?;
    assert_eq!(
        renderer.resource_usage().mesh_bytes,
        before.mesh_bytes + index_count * 4
    );
    assert_eq!(
        mixed_shoot(&mut renderer, [n, w], Some(gn), true)?.0,
        mixed_wide
    );
    renderer.replace_mesh_batch(&[(n, &narrow), (w, &narrow)])?;
    assert_eq!(
        renderer.resource_usage().mesh_bytes,
        before.mesh_bytes - index_count * 4
    );
    assert_eq!(
        mixed_shoot(&mut renderer, [n, w], Some(gn), true)?.0,
        mixed_wide
    );
    for set in sets {
        renderer.release_texture_set(set)?;
    }
    println!(
        "mixed material full native 19200 pixels exact across index formats, actual depth={:?} scene={:?} shadows={:?}, foliage={wide_foliage:?}, skin contribution={skin_visible}px foliage contribution={foliage_visible}px, width-changing single/batch replacement exact",
        wide_commands.depth, wide_commands.scene, wide_commands.shadows
    );
    renderer.release_mesh(gn)?;
    renderer.release_mesh(gw)?;
    renderer.release_skinned_mesh(skinned)?;
    renderer.release_mesh(empty)?;
    renderer.release_mesh(n)?;
    renderer.release_mesh(w)?;
    assert_eq!(renderer.resource_usage(), initial);
    println!(
        "actual static ordinal boundary: vertices={} index elements={} vertex bytes={vertex_bytes} eligible65535={n_bytes}B expected={}B fallback65536={w_bytes}B expected={}B; full native 19200 pixels equal narrow/wide/mixed, visible delta={visible}, scene={:?}, skinned {skin_bytes}B fixed U32, empty8B, release exact",
        narrow.vertices.len(),
        index_count,
        vertex_bytes + index_count * 4,
        vertex_bytes + index_count * 8,
        baseline.scene
    );
    assert_eq!(w_bytes, vertex_bytes + index_count * 8);
    assert_eq!(
        n_bytes,
        vertex_bytes + index_count * 4,
        "static eligible mesh must use two-byte index elements for both windings"
    );
    Ok(())
}

#[test]
fn distinct_foliage_batches_keep_both_live_layers() -> pp_base::EngineResult<()> {
    let (width, height) = (320, 180);
    let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
    let blade = renderer.upload_mesh(&build_grass_blade_mesh())?;
    let tuft = renderer.upload_mesh(&pp_render::build_grass_tuft_mesh())?;
    let floor = upload_white_box(&mut renderer, Vec3::new(12., 0.3, 12.));
    let ground = [SceneDrawItem::new(
        floor,
        Mat4::from_translation(Vec3::new(0., -0.15, 0.)),
    )];
    let rows = |x, z: f32, color| FoliageInstanceGpu {
        position: Vec3::new(x, 0.05, z),
        scale: 2.0,
        height_mul: 1.3,
        yaw: 0.3,
        phase: 0.0,
        color,
        tip_boost: 0.15,
    };
    let left = [
        rows(-2.5, 0.0, [0.3, 1.0, 0.25]),
        rows(-2.0, -0.8, [0.3, 1.0, 0.25]),
    ];
    let right = [
        rows(2.0, 0.0, [0.9, 0.35, 0.12]),
        rows(2.5, -0.8, [0.9, 0.35, 0.12]),
        rows(3.0, -0.3, [0.9, 0.35, 0.12]),
    ];
    let camera = RenderCamera {
        position: Vec3::new(0., 3.0, 10.),
        target: Vec3::new(0., 1.0, 0.),
        ..Default::default()
    };
    let shoot = |renderer: &mut GpuSceneRenderer, foliage_mesh| -> pp_base::EngineResult<_> {
        let image = renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera,
            lighting: sunlit(0.9),
            draw_items: &ground,
            foliage_mesh,
            ..Default::default()
        })?;
        Ok((image, renderer.foliage_frame_receipt()))
    };
    let (none, _) = shoot(&mut renderer, None)?;
    renderer.set_foliage_shadows(true);
    renderer.update_foliage_instances(&left);
    let (left_only, left_receipt) = shoot(&mut renderer, Some(blade))?;
    renderer.set_foliage_shadows(false);
    renderer.update_foliage_instances(&right);
    let (right_only, right_receipt) = shoot(&mut renderer, Some(tuft))?;
    // Retain the old one-slot overwrite control exactly.
    let (legacy_overwrite, _) = shoot(&mut renderer, Some(tuft))?;
    assert_eq!(legacy_overwrite, right_only);
    let (old_mesh_after_second, old_mesh_receipt) = shoot(&mut renderer, Some(blade))?;
    let id = renderer.create_foliage_batch()?;
    assert_eq!(renderer.foliage_batch_usage().capacity_bytes, 0);
    let update = renderer.update_foliage_batch(id, &right)?;
    assert_eq!(
        (update.rows, update.written_bytes, update.capacity_bytes),
        (3, 144, 256)
    );
    assert_eq!(renderer.update_foliage_batch(id, &right)?.written_bytes, 0);
    renderer.set_foliage_shadows(true);
    renderer.update_foliage_instances(&left);
    let draw = pp_render::FoliageBatchDraw {
        batch: id,
        mesh: tuft,
        casts_shadows: false,
    };
    let input = SceneFrameInput {
        camera,
        lighting: sunlit(0.9),
        draw_items: &ground,
        foliage_mesh: Some(blade),
        ..Default::default()
    };
    let attempted_both = renderer.render_frame_to_rgba8_with_foliage_batches(&input, &[draw])?;
    let both_receipt = renderer.foliage_frame_receipt();
    assert_eq!(renderer.render_frame_to_rgba8(&input)?, left_only);
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(&input, &[draw])?,
        attempted_both
    );
    assert_eq!(both_receipt.shadow_instances, left_receipt.shadow_instances);
    let split_mask = |image: &[u8]| {
        let mut count = [0usize; 2];
        for (i, (a, b)) in image
            .as_chunks::<4>()
            .0
            .iter()
            .zip(none.as_chunks::<4>().0)
            .enumerate()
        {
            if a != b {
                count[usize::from(i % width as usize >= width as usize / 2)] += 1;
            }
        }
        count
    };
    let l = split_mask(&left_only);
    let r = split_mask(&right_only);
    let both = split_mask(&attempted_both);
    assert!(l[0] > 0 && r[1] > 0, "independent visible controls");
    assert_eq!(left_receipt.scene_instances, left.len());
    assert_eq!(left_receipt.shadow_draws, 2);
    assert_eq!(right_receipt.scene_instances, right.len());
    assert_eq!(right_receipt.shadow_draws, 0);
    eprintln!(
        "actual independent foliage left={left_receipt:?} mask={l:?}, right={right_receipt:?} mask={r:?}, attempted both={both_receipt:?} mask={both:?}, previous blade with overwritten rows={old_mesh_receipt:?} mask={:?}, buffer={}B, right-only replay exact={}",
        split_mask(&old_mesh_after_second),
        renderer.foliage_buffer_capacity_bytes(),
        legacy_overwrite == right_only
    );
    if let Some(dir) = std::env::var_os("PLAYPILOT_FOLIAGE_COEXISTENCE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        for (name, pixels) in [
            ("none", &none),
            ("left", &left_only),
            ("right", &right_only),
            ("attempted-both", &legacy_overwrite),
            ("both", &attempted_both),
            ("old-mesh-overwritten", &old_mesh_after_second),
        ] {
            GpuSceneRenderer::save_rgba8_png(
                dir.join(format!("{name}.png")),
                width,
                height,
                pixels,
            )?;
        }
    }
    assert!(
        both_receipt.scene_draws == 2
            && both_receipt.scene_instances == left.len() + right.len()
            && both_receipt.shadow_draws == left_receipt.shadow_draws
            && both[0] > 0
            && both[1] > 0,
        "two distinct live foliage batches must retain their visible rows and individual shadow policies; observed {both_receipt:?} masks={both:?}"
    );
    // Independent nonoverlapping masks provide an exact full-frame oracle.
    for (i, (a, b)) in attempted_both
        .as_chunks::<4>()
        .0
        .iter()
        .zip(
            left_only
                .as_chunks::<4>()
                .0
                .iter()
                .zip(right_only.as_chunks::<4>().0),
        )
        .enumerate()
    {
        assert_eq!(
            a,
            if (i % width as usize) < width as usize / 2 {
                b.0
            } else {
                b.1
            }
        );
    }
    let original_usage = renderer.foliage_batch_usage();
    let original_receipt = renderer.foliage_frame_receipt();
    assert!(
        renderer
            .render_frame_to_rgba8_with_foliage_batches(&input, &[draw, draw])
            .is_err()
    );
    assert_eq!(renderer.foliage_frame_receipt(), original_receipt);
    let invalid = FoliageInstanceGpu {
        yaw: f32::NAN,
        ..right[0]
    };
    assert!(renderer.update_foliage_batch(id, &[invalid]).is_err());
    assert!(
        renderer
            .update_foliage_batch(id, &vec![right[0]; 16385])
            .is_err()
    );
    assert_eq!(renderer.foliage_batch_usage(), original_usage);
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(&input, &[draw])?,
        attempted_both
    );

    // Two independent supplemental stores (including shared mesh ownership).
    let second = renderer.create_foliage_batch()?;
    let third = renderer.create_foliage_batch()?;
    let fourth = renderer.create_foliage_batch()?;
    assert!(renderer.create_foliage_batch().is_err());
    let second_update = renderer.update_foliage_batch(second, &left)?;
    assert_eq!(
        (
            second_update.rows,
            second_update.written_bytes,
            second_update.capacity_bytes
        ),
        (2, 96, 128)
    );
    let second_draw = pp_render::FoliageBatchDraw {
        batch: second,
        mesh: blade,
        casts_shadows: true,
    };
    let supplemental_input = SceneFrameInput {
        foliage_mesh: None,
        ..input.clone()
    };
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(
            &supplemental_input,
            &[second_draw, draw]
        )?,
        attempted_both
    );
    assert_eq!(renderer.foliage_frame_receipt(), both_receipt);
    assert_eq!(renderer.render_frame_to_rgba8(&supplemental_input)?, none);
    let full = renderer.update_foliage_batch(third, &vec![right[0]; 16384])?;
    assert_eq!(
        (full.rows, full.written_bytes, full.capacity_bytes),
        (16384, 786432, 1048576)
    );
    let clear = renderer.update_foliage_batch(third, &[])?;
    assert_eq!(
        (clear.rows, clear.written_bytes, clear.capacity_bytes),
        (0, 0, 1048576)
    );
    let empty = pp_render::FoliageBatchDraw {
        batch: third,
        mesh: tuft,
        casts_shadows: false,
    };
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(
            &supplemental_input,
            &[second_draw, draw, empty]
        )?,
        attempted_both
    );
    assert_eq!(renderer.foliage_frame_receipt(), both_receipt);
    renderer.release_foliage_batch(id)?;
    assert!(renderer.update_foliage_batch(id, &right).is_err());
    assert!(
        renderer
            .render_frame_to_rgba8_with_foliage_batches(&supplemental_input, &[draw])
            .is_err()
    );
    let replacement = renderer.create_foliage_batch()?;
    assert_ne!(replacement, id);
    assert_eq!(
        renderer
            .update_foliage_batch(replacement, &right)?
            .written_bytes,
        144
    );
    let replacement_draw = pp_render::FoliageBatchDraw {
        batch: replacement,
        ..draw
    };
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(
            &supplemental_input,
            &[second_draw, replacement_draw]
        )?,
        attempted_both
    );
    assert!(
        renderer
            .render_frame_to_rgba8_with_foliage_batches(
                &supplemental_input,
                &[second_draw, replacement_draw, empty, empty, empty]
            )
            .is_err()
    );
    // Same actual triangle corners with a U32-referenced tuft; independent
    // supplemental buffers must retain each mesh's actual index type.
    let mut wide = pp_render::build_grass_tuft_mesh();
    wide.vertices.resize(65_537, wide.vertices[0]);
    for index in &mut wide.indices {
        if *index == 0 {
            *index = 65_536;
        }
    }
    let wide_tuft = renderer.upload_mesh(&wide)?;
    let wide_draw = pp_render::FoliageBatchDraw {
        mesh: wide_tuft,
        ..replacement_draw
    };
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(
            &supplemental_input,
            &[second_draw, wide_draw]
        )?,
        attempted_both
    );
    renderer.set_depth_mode(SceneDepthMode::ReverseInfinite);
    let reverse_legacy =
        renderer.render_frame_to_rgba8_with_foliage_batches(&input, &[replacement_draw])?;
    assert_eq!(
        renderer.render_frame_to_rgba8_with_foliage_batches(
            &supplemental_input,
            &[second_draw, wide_draw]
        )?,
        reverse_legacy
    );
    assert_eq!(renderer.foliage_frame_receipt(), both_receipt);
    renderer.set_depth_mode(SceneDepthMode::ForwardFinite);
    let far = FoliageInstanceGpu {
        position: Vec3::new(10000., 0., 0.),
        ..right[0]
    };
    assert!(
        renderer
            .foliage_batch_cull_view(tuft, camera, true)
            .may_be_visible(&far)
    );
    assert!(
        !renderer
            .foliage_batch_cull_view(tuft, camera, false)
            .may_be_visible(&far)
    );
    renderer.release_mesh(wide_tuft)?;
    let mut foreign = GpuSceneRenderer::new_headless(16, 16)?;
    let foreign_id = foreign.create_foliage_batch()?;
    assert!(renderer.update_foliage_batch(foreign_id, &right).is_err());
    assert!(foreign.update_foliage_batch(replacement, &right).is_err());
    foreign.release_foliage_batch(foreign_id)?;
    assert_eq!(foreign.foliage_batch_usage(), Default::default()); // Same-mesh independent descriptors must not collapse into one row slot.
    let same_mesh = pp_render::FoliageBatchDraw {
        mesh: tuft,
        ..second_draw
    };
    let _ = renderer.render_frame_to_rgba8_with_foliage_batches(
        &supplemental_input,
        &[same_mesh, replacement_draw],
    )?;
    assert_eq!(renderer.foliage_frame_receipt(), both_receipt);
    for slot in [second, third, fourth, replacement] {
        assert_eq!(
            renderer
                .update_foliage_batch(slot, &vec![right[0]; 16384])?
                .capacity_bytes,
            1048576
        );
    }
    assert_eq!(
        renderer.foliage_batch_usage(),
        pp_render::FoliageBatchUsage {
            slots: 4,
            rows: 65536,
            capacity_bytes: 4194304
        }
    );
    eprintln!(
        "actual supplemental total max 4 slots/65536 rows/4194304B allocated; no over-cap submission"
    );
    renderer.release_mesh(tuft)?;
    assert!(
        renderer
            .render_frame_to_rgba8_with_foliage_batches(&supplemental_input, &[replacement_draw])
            .is_err()
    );
    for id in [second, third, fourth, replacement] {
        renderer.release_foliage_batch(id)?;
    }
    assert_eq!(renderer.foliage_batch_usage(), Default::default());
    renderer.release_mesh(blade)?;
    renderer.release_mesh(floor)?;
    assert_eq!(renderer.resource_usage().meshes, 0);
    eprintln!(
        "actual supplemental foliage both exact independent masks, two live stores; updates=96/144B, capacities128/256B, steady0, max786432/1048576B, empty/release/stale/duplicate/invalid/cap/same-mesh and mesh ownership controls passed, released row usage zero"
    );
    Ok(())
}
