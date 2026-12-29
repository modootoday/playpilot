//! GPU integration test verifying headless `GpuSceneRenderer` output,
//! shadow/PBR/sky/foliage/particle shading, and non-trivial pixel variance.

#![cfg(feature = "gpu-renderer")]

use pp_base::{Mat4, Quat, Vec3};
use pp_render::{
    AtmosphereParams, ColorGradingPreset, EnvironmentMood, FoliageInstanceGpu, GpuSceneRenderer,
    HUMANOID_BONE_COUNT, HumanoidMeshConfig, ParticleGpu, PointLightGpu, RenderCamera,
    SceneDrawItem, SceneFrameInput, SceneLightingParams, SkinnedDrawItem, build_box_mesh,
    build_grass_blade_mesh, build_skinned_humanoid_mesh, build_spectral_tree_mesh,
    build_terrain_mesh, canonical_bind_positions,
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
