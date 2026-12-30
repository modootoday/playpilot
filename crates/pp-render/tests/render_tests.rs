//! Integration tests for `pp-render` covering DAG compilation, aliasing,
//! atmosphere/volumetrics, CSM splits, GPU particles, post-processing,
//! transactional shader hot reload, and leak-free execution on `NullRhiBackend`.

use pp_base::{EngineError, Mat4, Vec3, Vec4};
use pp_render::{
    AtmosphereParams, BloomParams, ColorGradingPreset, CsmConfig, EnvironmentMood,
    FrameRenderConfig, GpuParticleConfig, HumanoidMeshConfig, PARTICLE_STATE_STRIDE_BYTES,
    ParticleBufferDesc, PassKind, PassResourceAccess, RenderGraph, ResourceDesc, ResourceStorage,
    ShaderRegistry, VolumetricFogParams, aces_tonemap, aces_tonemap_scalar, build_aaa_frame_graph,
    build_box_mesh, build_cylinder_mesh, build_gothic_pillar_mesh, build_heater_shield_mesh,
    build_ruin_arch_mesh, build_skinned_humanoid_mesh, build_spectral_tree_mesh, build_sphere_mesh,
    build_tapered_blade_mesh, canonical_bind_positions, color_grading_params, compute_csm_splits,
    compute_particle_dispatch, execute, henyey_greenstein, interpolate_mood,
};
use pp_rhi::{
    NullRhiBackend, RhiBarrierKind, RhiBufferDesc, RhiBufferUsage, RhiDevice, RhiShaderStage,
    RhiTextureDesc, RhiTextureFormat, RhiTextureUsage,
};

fn test_color_tex(width: u32, height: u32, format: RhiTextureFormat) -> RhiTextureDesc {
    RhiTextureDesc::new_2d(
        width,
        height,
        1,
        format,
        RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED,
    )
}

#[test]
fn dag_topological_sort_reorders_forward_declared_passes() {
    let mut graph = RenderGraph::new();
    let tex_a = graph
        .create_transient_texture("A", test_color_tex(256, 256, RhiTextureFormat::Rgba16Float))
        .expect("create tex A");
    let tex_b = graph
        .create_transient_texture("B", test_color_tex(256, 256, RhiTextureFormat::Rgba16Float))
        .expect("create tex B");
    let backbuffer = graph
        .import_external(
            ResourceDesc::texture(
                "Backbuffer",
                test_color_tex(256, 256, RhiTextureFormat::Bgra8UnormSrgb),
                ResourceStorage::External,
            )
            .expect("backbuffer desc"),
        )
        .expect("import backbuffer");

    // Declare consumer BEFORE producer to prove Kahn topo sort resolves true order.
    graph
        .add_pass(
            "Present",
            PassKind::Graphics,
            vec![PassResourceAccess::read(tex_b)],
            vec![PassResourceAccess::write(backbuffer)],
        )
        .expect("add Present");
    graph
        .add_pass(
            "Middle",
            PassKind::Compute,
            vec![PassResourceAccess::read(tex_a)],
            vec![PassResourceAccess::write(tex_b)],
        )
        .expect("add Middle");
    graph
        .add_pass(
            "Producer",
            PassKind::Graphics,
            vec![],
            vec![PassResourceAccess::write(tex_a)],
        )
        .expect("add Producer");

    let compiled = graph.compile().expect("compile valid DAG");
    let names: Vec<&str> = compiled.passes.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["Producer", "Middle", "Present"]);
    assert!(compiled.culled_passes.is_empty());
    assert!(
        compiled
            .barriers
            .iter()
            .any(|b| b.kind == RhiBarrierKind::ComputeToGraphics)
    );
}

#[test]
fn dag_rejects_two_pass_and_self_cycles() {
    let mut graph = RenderGraph::new();
    let r1 = graph
        .create_transient_texture("R1", test_color_tex(64, 64, RhiTextureFormat::Rgba8Unorm))
        .expect("r1");
    let r2 = graph
        .create_transient_texture("R2", test_color_tex(64, 64, RhiTextureFormat::Rgba8Unorm))
        .expect("r2");

    graph
        .add_pass(
            "PassA",
            PassKind::Graphics,
            vec![PassResourceAccess::read(r1)],
            vec![PassResourceAccess::write(r2)],
        )
        .expect("pass A");
    graph
        .add_pass(
            "PassB",
            PassKind::Graphics,
            vec![PassResourceAccess::read(r2)],
            vec![PassResourceAccess::write(r1)],
        )
        .expect("pass B");

    let err = graph.compile().expect_err("cycle must fail compilation");
    assert!(matches!(err, EngineError::InvalidArgument(_)));

    let mut self_cycle = RenderGraph::new();
    let r = self_cycle
        .create_transient_buffer("SelfBuf", RhiBufferDesc::new(256, RhiBufferUsage::STORAGE))
        .expect("self buf");
    self_cycle
        .add_pass(
            "SelfPass",
            PassKind::Compute,
            vec![PassResourceAccess::read(r)],
            vec![PassResourceAccess::write(r)],
        )
        .expect("self pass");
    let self_err = self_cycle
        .compile()
        .expect_err("self-cycle must fail compilation");
    assert!(matches!(self_err, EngineError::InvalidArgument(_)));
}

#[test]
fn dag_culls_dead_passes_unreachable_from_sinks() {
    let mut graph = RenderGraph::new();
    let live_tmp = graph
        .create_transient_texture(
            "LiveTmp",
            test_color_tex(128, 128, RhiTextureFormat::Rgba8Unorm),
        )
        .expect("live tmp");
    let dead_a = graph
        .create_transient_texture(
            "DeadA",
            test_color_tex(512, 512, RhiTextureFormat::Rgba16Float),
        )
        .expect("dead A");
    let dead_b = graph
        .create_transient_texture(
            "DeadB",
            test_color_tex(512, 512, RhiTextureFormat::Rgba16Float),
        )
        .expect("dead B");
    let sink = graph
        .import_external(
            ResourceDesc::texture(
                "Sink",
                test_color_tex(128, 128, RhiTextureFormat::Bgra8UnormSrgb),
                ResourceStorage::External,
            )
            .expect("sink desc"),
        )
        .expect("sink");

    graph
        .add_pass(
            "LiveProducer",
            PassKind::Graphics,
            vec![],
            vec![PassResourceAccess::write(live_tmp)],
        )
        .expect("live producer");
    graph
        .add_pass(
            "DeadProducer",
            PassKind::Graphics,
            vec![],
            vec![PassResourceAccess::write(dead_a)],
        )
        .expect("dead producer");
    graph
        .add_pass(
            "DeadConsumer",
            PassKind::Compute,
            vec![PassResourceAccess::read(dead_a)],
            vec![PassResourceAccess::write(dead_b)],
        )
        .expect("dead consumer");
    graph
        .add_pass(
            "FinalPresent",
            PassKind::Graphics,
            vec![PassResourceAccess::read(live_tmp)],
            vec![PassResourceAccess::write(sink)],
        )
        .expect("final present");

    let compiled = graph.compile().expect("compile graph");
    let live_names: Vec<&str> = compiled.passes.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(live_names, vec!["LiveProducer", "FinalPresent"]);
    assert_eq!(compiled.culled_passes, vec!["DeadProducer", "DeadConsumer"]);
    assert!(compiled.lifetime_of(dead_a).is_none());
    assert!(compiled.lifetime_of(dead_b).is_none());
}

#[test]
fn dag_transient_aliasing_reuses_disjoint_slots_and_saves_memory() {
    let mut graph = RenderGraph::new();
    let tex_desc = test_color_tex(512, 512, RhiTextureFormat::Rgba16Float); // 2 MiB each
    let r0 = graph.create_transient_texture("R0", tex_desc).expect("r0");
    let r1 = graph.create_transient_texture("R1", tex_desc).expect("r1");
    let r2 = graph.create_transient_texture("R2", tex_desc).expect("r2");
    let r3 = graph.create_transient_texture("R3", tex_desc).expect("r3");
    let out = graph
        .import_external(
            ResourceDesc::texture(
                "Out",
                test_color_tex(512, 512, RhiTextureFormat::Bgra8UnormSrgb),
                ResourceStorage::External,
            )
            .expect("out desc"),
        )
        .expect("out");

    graph
        .add_pass(
            "P0",
            PassKind::Graphics,
            vec![],
            vec![PassResourceAccess::write(r0)],
        )
        .expect("p0");
    graph
        .add_pass(
            "P1",
            PassKind::Compute,
            vec![PassResourceAccess::read(r0)],
            vec![PassResourceAccess::write(r1)],
        )
        .expect("p1");
    graph
        .add_pass(
            "P2",
            PassKind::Compute,
            vec![PassResourceAccess::read(r1)],
            vec![PassResourceAccess::write(r2)],
        )
        .expect("p2");
    graph
        .add_pass(
            "P3",
            PassKind::Compute,
            vec![PassResourceAccess::read(r2)],
            vec![PassResourceAccess::write(r3)],
        )
        .expect("p3");
    graph
        .add_pass(
            "Present",
            PassKind::Graphics,
            vec![PassResourceAccess::read(r3)],
            vec![PassResourceAccess::write(out)],
        )
        .expect("present");

    let compiled = graph.compile().expect("compile chain");
    let stats = compiled.aliasing_stats;
    let one_tex_bytes = 512u64 * 512 * 8;
    assert_eq!(stats.unaliased_bytes, one_tex_bytes * 4);
    // Adjacent passes overlap at their handoff, so 4 sequential 2 MiB textures need only 2 slots.
    assert_eq!(stats.physical_slot_count, 2);
    assert_eq!(stats.peak_aliased_bytes, one_tex_bytes * 2);
    assert_eq!(stats.savings_bytes, one_tex_bytes * 2);
    assert!((stats.savings_ratio - 0.5).abs() < 1e-6);

    let slot_r0 = compiled.aliasing_of(r0).expect("r0 slot").slot_index;
    let slot_r2 = compiled.aliasing_of(r2).expect("r2 slot").slot_index;
    assert_eq!(slot_r0, slot_r2);
}

#[test]
fn henyey_greenstein_is_normalized_and_handles_extreme_anisotropy() {
    // Log-spaced bins clustered near both poles resolve the sharp Dirac-like peak
    // at |g| = 0.999 without assuming the closed-form antiderivative.
    let bins_per_half = 4096usize;
    let eps = 1e-9_f64;
    let ratio = 1.0_f64 / eps;

    for g in [-0.95_f32, -0.5, 0.0, 0.45, 0.85, 0.999, 1.0, -1.0] {
        let mut integral = 0.0_f64;
        // Integrate mu in [0, 1] by stepping delta = 1 - mu logarithmically in [eps, 1].
        let mut prev_d = 0.0_f64;
        for i in 1..=bins_per_half {
            let d = eps * ratio.powf((i as f64) / (bins_per_half as f64));
            let d_mid = 0.5 * (prev_d + d);
            let width = d - prev_d;
            let mu_pos = 1.0 - d_mid;
            let mu_neg = -1.0 + d_mid;
            let v_pos = henyey_greenstein(mu_pos as f32, g);
            let v_neg = henyey_greenstein(mu_neg as f32, g);
            assert!(v_pos.is_finite() && v_pos >= 0.0);
            assert!(v_neg.is_finite() && v_neg >= 0.0);
            integral += ((v_pos as f64) + (v_neg as f64)) * width;
            prev_d = d;
        }
        let sphere_integral = integral * 2.0 * std::f64::consts::PI;
        assert!(
            (sphere_integral - 1.0).abs() < 0.02,
            "g={g} integral drifted: {sphere_integral}"
        );
    }

    // Isotropic value equals 1 / (4*pi).
    let iso = henyey_greenstein(0.25, 0.0);
    let expected = 1.0 / (4.0 * core::f32::consts::PI);
    assert!((iso - expected).abs() < 1e-6);

    // Non-finite inputs safely fall back to isotropic scattering.
    assert!((henyey_greenstein(f32::NAN, 0.5) - expected).abs() < 1e-6);
    assert!((henyey_greenstein(0.5, f32::INFINITY) - expected).abs() < 1e-6);

    // Mood interpolation endpoints and midpoint.
    let dawn = AtmosphereParams::from_mood(EnvironmentMood::Dawn);
    let abyss = AtmosphereParams::from_mood(EnvironmentMood::Abyss);
    let fog_erdtree = VolumetricFogParams::from_mood(EnvironmentMood::Erdtree);
    assert!(fog_erdtree.enabled && fog_erdtree.step_count > 0);
    let mid = interpolate_mood(&dawn, &abyss, 0.5);
    assert!((mid.sun_direction.length() - 1.0).abs() < 1e-5);
    assert!(mid.fog_density > dawn.fog_density && mid.fog_density < abyss.fog_density);
    assert_eq!(
        interpolate_mood(&dawn, &abyss, -2.0).fog_density,
        dawn.fog_density
    );
    assert_eq!(
        interpolate_mood(&dawn, &abyss, 2.0).fog_density,
        abyss.fog_density
    );
}

#[test]
fn csm_splits_are_monotonic_bounded_and_texel_snapped() {
    let config = CsmConfig {
        cascades: 4,
        near: 0.1,
        max_far: 240.0,
        split_lambda: 0.75,
        shadow_map_size: 2048,
    };
    let eye = Vec3::new(12.3, 4.7, -8.2);
    let f = Vec3::new(0.2, -0.1, -0.97).normalize();
    let s = f.cross(Vec3::Y).normalize();
    let u = s.cross(f);
    let cam_view_inv = Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
    .inverse();
    let sun_dir = Vec3::new(0.4, 0.8, -0.45);

    let splits = compute_csm_splits(
        &config,
        60.0_f32.to_radians(),
        16.0 / 9.0,
        cam_view_inv,
        sun_dir,
    )
    .expect("compute CSM splits");

    assert_eq!(splits.len(), 4);
    assert!((splits[0].near - config.near).abs() < 1e-5);
    assert!((splits[3].far - config.max_far).abs() < 1e-4);

    for i in 0..splits.len() {
        let s = splits[i];
        assert!(s.near < s.far);
        assert!(s.ortho_extents.world_units_per_texel > 0.0);
        assert!(s.light_view.is_finite());
        assert!(s.light_proj.is_finite());
        assert!(s.ortho_extents.max.x > s.ortho_extents.min.x);
        assert!(s.ortho_extents.max.y > s.ortho_extents.min.y);
        assert!(s.ortho_extents.max.z > s.ortho_extents.min.z);

        // Verify light-space center is snapped to texel increments.
        let center_x = 0.5 * (s.ortho_extents.min.x + s.ortho_extents.max.x);
        let center_y = 0.5 * (s.ortho_extents.min.y + s.ortho_extents.max.y);
        let tx = s.ortho_extents.world_units_per_texel;
        let rem_x = ((center_x / tx) - (center_x / tx).round()).abs();
        let rem_y = ((center_y / tx) - (center_y / tx).round()).abs();
        assert!(rem_x < 1e-3, "cascade {i} X not texel snapped: {rem_x}");
        assert!(rem_y < 1e-3, "cascade {i} Y not texel snapped: {rem_y}");

        if i > 0 {
            assert!((s.near - splits[i - 1].far).abs() < 1e-5);
            assert!(
                s.ortho_extents.world_units_per_texel
                    >= splits[i - 1].ortho_extents.world_units_per_texel
            );
        }
    }

    // Invalid config rejected (including finite near/max_far whose ratio overflows).
    let bad = CsmConfig {
        cascades: 0,
        ..config
    };
    assert!(compute_csm_splits(&bad, 1.0, 1.5, Mat4::IDENTITY, Vec3::Y).is_err());
    let overflow_ratio = CsmConfig {
        near: 1.0e-38,
        max_far: 1.0e10,
        ..config
    };
    assert!(compute_csm_splits(&overflow_ratio, 1.0, 1.5, Mat4::IDENTITY, Vec3::Y).is_err());
}

#[test]
fn particle_dispatch_and_color_grading_presets_are_valid() {
    assert_eq!(compute_particle_dispatch(0, 64), 0);
    assert_eq!(compute_particle_dispatch(100, 0), 0);
    assert_eq!(compute_particle_dispatch(1, 64), 1);
    assert_eq!(compute_particle_dispatch(64, 64), 1);
    assert_eq!(compute_particle_dispatch(65, 64), 2);

    let pcfg = GpuParticleConfig {
        capacity: 1024,
        ..GpuParticleConfig::default()
    };
    let descs = ParticleBufferDesc::from_config(&pcfg).expect("particle buffer descs");
    assert_eq!(
        descs.state_buffer.size_bytes,
        1024 * PARTICLE_STATE_STRIDE_BYTES
    );
    assert!(
        descs
            .indirect_draw_args
            .usage
            .contains(RhiBufferUsage::INDIRECT)
    );
    assert!(descs.total_bytes() > descs.state_buffer.size_bytes);

    let neutral = color_grading_params(ColorGradingPreset::Neutral);
    let gold = color_grading_params(ColorGradingPreset::ErdtreeGold);
    let bleak = color_grading_params(ColorGradingPreset::AshenBleak);
    let blood = color_grading_params(ColorGradingPreset::BloodEclipse);

    assert!((neutral.contrast - 1.0).abs() < 1e-6);
    assert!(gold.highlight_tint.x > gold.highlight_tint.z);
    assert!(bleak.saturation < neutral.saturation);
    assert!(blood.contrast > neutral.contrast);
    assert!(BloomParams::from_preset(ColorGradingPreset::ErdtreeGold).mip_levels >= 5);

    assert_eq!(aces_tonemap_scalar(-1.0), 0.0);
    assert_eq!(aces_tonemap_scalar(f32::NEG_INFINITY), 0.0);
    assert_eq!(aces_tonemap_scalar(f32::NAN), 0.0);
    assert_eq!(aces_tonemap_scalar(f32::INFINITY), 1.0);
    assert_eq!(aces_tonemap_scalar(1.0e25), 1.0);
    let mapped = aces_tonemap(Vec3::new(0.0, 1.0, 100.0));
    assert!(mapped.x == 0.0 && mapped.y > 0.7 && mapped.z > mapped.y && mapped.z <= 1.0);
}

#[test]
fn shader_registry_hot_reload_is_transactional_and_leak_free() {
    let mut backend = NullRhiBackend::new();
    let mut registry = ShaderRegistry::new();

    let id = "shaders/pbr_main.wgsl";
    let v1 = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4(1.0); }";
    let v2 =
        "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4(0.5, 0.2, 0.1, 1.0); }";

    registry
        .register(id, v1, RhiShaderStage::FRAGMENT)
        .expect("register v1");
    let handle_v1 = registry.compile(id, &mut backend).expect("compile v1");
    assert_eq!(registry.live_count(), 1);
    assert_eq!(backend.live_resource_counts().shaders, 1);

    // Identical source is a no-op reload.
    assert!(
        !registry
            .hot_reload(id, v1, &mut backend)
            .expect("no-op reload")
    );
    assert_eq!(registry.get_handle(id), Some(handle_v1));
    assert_eq!(registry.get_info(id).expect("info").revision, 1);

    // Failed reload (empty WGSL rejected by RHI) MUST preserve v1 handle and revision.
    let fail = registry.hot_reload(id, "", &mut backend);
    assert!(fail.is_err());
    assert_eq!(registry.get_handle(id), Some(handle_v1));
    assert_eq!(registry.get_info(id).expect("info").revision, 1);
    assert_eq!(backend.live_resource_counts().shaders, 1);

    // Successful reload compiles v2 before destroying v1, keeping live count == 1.
    assert!(
        registry
            .hot_reload(id, v2, &mut backend)
            .expect("reload v2")
    );
    let handle_v2 = registry.get_handle(id).expect("v2 handle");
    assert_ne!(handle_v1, handle_v2);
    assert_eq!(registry.get_info(id).expect("info").revision, 2);
    assert_eq!(backend.live_resource_counts().shaders, 1);

    let destroyed = registry.destroy_all(&mut backend).expect("destroy all");
    assert_eq!(destroyed, 1);
    assert_eq!(registry.live_count(), 0);
    backend
        .assert_no_leaks()
        .expect("zero leaked shader handles");
}

#[test]
fn aaa_frame_graph_compiles_aliases_and_executes_without_leaks() {
    let config = FrameRenderConfig::default();
    let compiled = build_aaa_frame_graph(&config).expect("compile AAA frame graph");

    let names: Vec<&str> = compiled.passes.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "ShadowCSM",
            "DepthPrepass",
            "GBufferPBR",
            "VolumetricFog",
            "ParticleCompute",
            "LightingComposite",
            "Bloom",
            "ColorGradingACES",
            "Present",
        ]
    );
    assert!(compiled.culled_passes.is_empty());
    assert!(
        compiled.aliasing_stats.savings_bytes > 0,
        "expected transient memory aliasing savings in AAA DAG"
    );
    assert!(compiled.aliasing_stats.peak_aliased_bytes < compiled.aliasing_stats.unaliased_bytes);

    let mut backend = NullRhiBackend::new();
    let stats = execute(&compiled, &mut backend).expect("execute AAA frame graph");
    assert_eq!(stats.passes_executed, 9);
    assert_eq!(stats.passes_culled, 0);
    // Every hazard is recorded, while each pass submits at most its distinct barrier commands.
    assert!(compiled.barriers.len() >= 8);
    assert!(stats.barriers_emitted > 0 && stats.barriers_emitted <= compiled.barriers.len());

    // No pool can be smaller than the bytes alive at the busiest pass.
    let busiest = (0..compiled.passes.len())
        .map(|pass| {
            compiled
                .aliasing
                .iter()
                .filter(|a| a.first_use <= pass && pass <= a.last_use)
                .map(|a| a.size_bytes)
                .sum::<u64>()
        })
        .max()
        .expect("passes");
    eprintln!(
        "AAA graph: unaliased={} pool={} busiest_pass={busiest} hazards={} barrier_commands={}",
        stats.unaliased_bytes,
        stats.peak_aliased_bytes,
        compiled.barriers.len(),
        stats.barriers_emitted
    );
    assert!(stats.peak_aliased_bytes >= busiest);
    assert!(stats.peak_aliased_bytes as f64 <= busiest as f64 * 1.05);
    assert!(stats.commands_submitted > 0);
    assert!(stats.transient_textures_created > 0);
    assert!(stats.transient_buffers_created == 2);
    assert_eq!(backend.submission_count(), 1);
    backend
        .assert_no_leaks()
        .expect("zero leaked GPU allocations");
}

#[test]
fn dag_preserves_write_after_read_ordering_across_mutators() {
    let mut graph = RenderGraph::new();
    let tex_r = graph
        .create_transient_texture("R", test_color_tex(64, 64, RhiTextureFormat::Rgba16Float))
        .expect("create R");
    let tex_x = graph
        .create_transient_texture("X", test_color_tex(64, 64, RhiTextureFormat::Rgba16Float))
        .expect("create X");
    let sink1 = graph
        .import_external(
            ResourceDesc::texture(
                "Sink1",
                test_color_tex(64, 64, RhiTextureFormat::Bgra8UnormSrgb),
                ResourceStorage::External,
            )
            .expect("sink1 desc"),
        )
        .expect("import sink1");
    let sink2 = graph
        .import_external(
            ResourceDesc::texture(
                "Sink2",
                test_color_tex(64, 64, RhiTextureFormat::Bgra8UnormSrgb),
                ResourceStorage::External,
            )
            .expect("sink2 desc"),
        )
        .expect("import sink2");

    // Pass 0 writes R, Pass 1 reads R and X, Pass 2 overwrites R, Pass 3 writes X.
    // Without a WAR edge (1 -> 2), Kahn would schedule Pass 2 before Pass 1.
    graph
        .add_pass(
            "WriteR0",
            PassKind::Graphics,
            vec![],
            vec![PassResourceAccess::write(tex_r)],
        )
        .expect("add WriteR0");
    graph
        .add_pass(
            "ReadRAndX",
            PassKind::Graphics,
            vec![
                PassResourceAccess::read(tex_r),
                PassResourceAccess::read(tex_x),
            ],
            vec![PassResourceAccess::write(sink1)],
        )
        .expect("add ReadRAndX");
    graph
        .add_pass(
            "OverwriteR",
            PassKind::Graphics,
            vec![],
            vec![
                PassResourceAccess::write(tex_r),
                PassResourceAccess::write(sink2),
            ],
        )
        .expect("add OverwriteR");
    graph
        .add_pass(
            "WriteX",
            PassKind::Graphics,
            vec![],
            vec![PassResourceAccess::write(tex_x)],
        )
        .expect("add WriteX");

    let compiled = graph.compile().expect("compile WAR DAG");
    let pos = |name: &str| {
        compiled
            .passes
            .iter()
            .position(|p| p.name == name)
            .expect("pass present")
    };
    assert!(pos("WriteR0") < pos("ReadRAndX"));
    assert!(pos("WriteX") < pos("ReadRAndX"));
    assert!(
        pos("ReadRAndX") < pos("OverwriteR"),
        "WAR violation: OverwriteR ran before ReadRAndX ({:?})",
        compiled
            .passes
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn dag_rejects_conflicting_read_write_access_modes_in_same_pass() {
    type AccessCtor = fn(pp_render::GraphResourceId) -> PassResourceAccess;
    let cases: [(AccessCtor, AccessCtor); 3] = [
        (PassResourceAccess::read, PassResourceAccess::write),
        (PassResourceAccess::read_write, PassResourceAccess::read),
        (PassResourceAccess::read_write, PassResourceAccess::write),
    ];
    for (first, second) in cases {
        let mut graph = RenderGraph::new();
        let tex_r = graph
            .create_transient_texture("R", test_color_tex(64, 64, RhiTextureFormat::Rgba16Float))
            .expect("create R");
        let sink = graph
            .import_external(
                ResourceDesc::texture(
                    "Sink",
                    test_color_tex(64, 64, RhiTextureFormat::Bgra8UnormSrgb),
                    ResourceStorage::External,
                )
                .expect("sink desc"),
            )
            .expect("import sink");

        graph
            .add_pass(
                "Conflict",
                PassKind::Compute,
                vec![first(tex_r)],
                vec![second(tex_r), PassResourceAccess::write(sink)],
            )
            .expect("add conflict pass");

        let err = graph
            .compile()
            .expect_err("conflicting access modes must fail");
        assert!(matches!(err, EngineError::InvalidArgument(_)));
    }
}

/// Counts triangles whose winding faces away from the normals of their corners.
fn inside_out_triangles(indices: &[u32], corner: impl Fn(u32) -> ([f32; 3], [f32; 3])) -> usize {
    indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|triangle| {
            let [a, b, c] = triangle.map(|index| {
                let (position, normal) = corner(index);
                (Vec3::from_array(position), Vec3::from_array(normal))
            });
            (b.0 - a.0).cross(c.0 - a.0).dot(a.1 + b.1 + c.1) < -1e-7
        })
        .count()
}

#[test]
fn solid_meshes_wind_every_triangle_along_its_normals() {
    let (gray, dark) = ([0.5, 0.5, 0.5, 1.0], [0.0; 3]);
    let solids = [
        ("box", build_box_mesh(Vec3::ONE, gray, 0.5, 0.0, dark)),
        (
            "blade",
            build_tapered_blade_mesh(1.0, 0.07, 0.02, gray, dark),
        ),
        (
            "shield",
            build_heater_shield_mesh(0.5, 0.7, 0.06, gray, gray),
        ),
        (
            "cylinder",
            build_cylinder_mesh(0.5, 0.3, 2.0, 12, gray, [0.5, 0.0], dark),
        ),
        (
            "sphere",
            build_sphere_mesh(1.0, 8, 12, gray, 0.5, 0.0, dark),
        ),
        ("pillar", build_gothic_pillar_mesh(0.5, 4.0, true)),
        ("arch", build_ruin_arch_mesh(3.0, 4.0, 0.6)),
    ];
    for (name, mesh) in solids {
        let flipped = inside_out_triangles(&mesh.indices, |index| {
            let vertex = &mesh.vertices[index as usize];
            (vertex.pos, vertex.normal)
        });
        assert_eq!(flipped, 0, "{name} of {} triangles", mesh.indices.len() / 3);
    }
}

#[test]
fn humanoid_armor_faces_outward() {
    let mesh = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        horned_crown: true,
        heavy_armor: true,
        ..HumanoidMeshConfig::default()
    });
    // The mantle hangs from the cape anchor and is drawn from both sides.
    let cape_anchor = 13;
    let armor: Vec<u32> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|t| mesh.vertices[t[2] as usize].joints[1] != cape_anchor)
        .flatten()
        .copied()
        .collect();
    let flipped = inside_out_triangles(&armor, |index| {
        let vertex = &mesh.vertices[index as usize];
        (vertex.pos, vertex.normal)
    });
    assert_eq!(flipped, 0, "of {} triangles", armor.len() / 3);
}

#[test]
fn weapon_hand_closes_around_the_grip() {
    let mesh = build_skinned_humanoid_mesh(HumanoidMeshConfig::default());
    let socket = canonical_bind_positions(1.0)[11];
    let mut sides = [0_usize; 4];
    for vertex in mesh.vertices.iter().filter(|v| v.joints[0] == 11) {
        assert_eq!(vertex.weights[0], 1.0, "the fist must stay rigid");
        let local = Vec3::from_array(vertex.pos) - socket;
        let around = local.with_y(0.0).length();
        assert!(around < 0.075, "{local} strays from the grip");
        // Fingers wrap the 2.4 cm grip instead of cutting through its axis.
        if around > 0.024 {
            sides[usize::from(local.x > 0.0) * 2 + usize::from(local.z > 0.0)] += 1;
        }
    }
    assert!(sides.iter().all(|&count| count > 100), "{sides:?}");
}

#[test]
fn spectral_tree_is_repeatable_and_stays_in_its_budget() {
    let build = || build_spectral_tree_mesh(16.0, [0.4, 0.3, 0.1, 1.0], [1.0, 0.8, 0.2]);
    let tree = build();
    assert!(tree.is_valid());
    assert_eq!(tree, build());
    let triangles = tree.indices.len() / 3;
    assert!((15_000..35_000).contains(&triangles), "{triangles}");
    let (low, high) = tree.compute_bounds().unwrap_or_default();
    assert!((13.0..19.0).contains(&high.y), "crown at {high}");
    assert!((-2.0..0.0).contains(&low.y), "roots at {low}");
    // Leaves glow on every side of the trunk.
    let mut sides = [0_usize; 4];
    for vertex in tree.vertices.iter().filter(|v| v.pos[1] > 8.0) {
        sides[usize::from(vertex.pos[0] > 0.0) * 2 + usize::from(vertex.pos[2] > 0.0)] += 1;
    }
    assert!(sides.iter().all(|&count| count > 3_000), "{sides:?}");
}
