use std::collections::BTreeMap;
use std::f32::consts::PI;

use pp_base::{DQuat, DVec3, EngineError, Vec3, WorldTransform};
use pp_world::{
    AsyncTraceHub, BLOODSTAIN_MAX_FRAMES, BloodstainPlayer, BloodstainRecorder, ChunkCoord,
    ChunkState, EntitySnapshot, FLOOR_MESSAGE_TEMPLATES, FLOOR_MESSAGE_WORDS, FloatingOrigin,
    FogGate, FoliageSystem, GraceSite, HeightmapTerrain, MemorySaveStorage, NearestInteractable,
    SaveManager, SaveSlotId, SaveStorage, ScatterConfig, SnapshotInterpolator, TerrainBrush,
    TerrainBrushMode, TerrainConfig, WorldStateManager, WorldStreamer, apply_delta, diff_state,
    format_message, lerp_angle_shortest, wrap_angle_pi,
};
use proptest::prelude::*;

#[test]
fn streamer_rejects_invalid_radii() {
    assert!(WorldStreamer::new(0.0, 10.0, 20.0, 30.0).is_err());
    assert!(WorldStreamer::new(8.0, -1.0, 20.0, 30.0).is_err());
    assert!(WorldStreamer::new(8.0, 20.0, 10.0, 30.0).is_err());
    assert!(WorldStreamer::new(8.0, 10.0, 30.0, 20.0).is_err());
}

#[test]
fn streamer_three_ring_hysteresis_and_teleport_unload() {
    // Cell size 10 -> chunk (0,0) center is at (5,5).
    let mut streamer = WorldStreamer::new(10.0, 12.0, 25.0, 40.0).expect("valid streamer");

    let t0 = streamer.update(5.0, 5.0);
    assert!(t0.activated.contains(&ChunkCoord::new(0, 0)));
    assert_eq!(streamer.state_of(ChunkCoord::new(0, 0)), ChunkState::Active);
    assert_eq!(streamer.state_of(ChunkCoord::new(2, 0)), ChunkState::Visual);
    assert_eq!(
        streamer.state_of(ChunkCoord::new(5, 0)),
        ChunkState::Unloaded
    );

    // Move chunk (0,0) into visual ring: dist = 20 (between 12 and 25).
    let t1 = streamer.update(25.0, 5.0);
    assert!(t1.downgraded_to_visual.contains(&ChunkCoord::new(0, 0)));
    assert_eq!(streamer.state_of(ChunkCoord::new(0, 0)), ChunkState::Visual);

    // Move chunk (0,0) into hysteresis band: dist = 35 (between visual=25 and unload=40).
    let _ = streamer.update(40.0, 5.0);
    assert_eq!(streamer.state_of(ChunkCoord::new(0, 0)), ChunkState::Visual);

    // Move past unload_radius: dist = 42 > 40.
    let t3 = streamer.update(47.0, 5.0);
    assert!(t3.unloaded.contains(&ChunkCoord::new(0, 0)));
    assert_eq!(
        streamer.state_of(ChunkCoord::new(0, 0)),
        ChunkState::Unloaded
    );

    // Re-enter hysteresis band from unloaded: must NOT reload until <= visual_radius (25).
    let _ = streamer.update(40.0, 5.0);
    assert_eq!(
        streamer.state_of(ChunkCoord::new(0, 0)),
        ChunkState::Unloaded
    );

    // Teleport far away: previously active chunks unload cleanly without downgrade spam.
    let t4 = streamer.update(1000.0, 1000.0);
    assert!(!t4.unloaded.is_empty());
    assert!(t4.downgraded_to_visual.is_empty());
    assert!(streamer.loaded_chunks().all(|(c, _)| c.x > 50 && c.z > 50));
}

#[test]
fn streamer_optional_active_hysteresis_holds_active_ring() {
    let mut streamer = WorldStreamer::new(10.0, 12.0, 30.0, 45.0)
        .expect("valid")
        .with_active_hysteresis(5.0)
        .expect("margin");
    let _ = streamer.update(5.0, 5.0);
    assert_eq!(streamer.state_of(ChunkCoord::new(0, 0)), ChunkState::Active);

    // dist = 15 is > active_radius (12) but <= active_radius + hysteresis (17).
    let _ = streamer.update(20.0, 5.0);
    assert_eq!(streamer.state_of(ChunkCoord::new(0, 0)), ChunkState::Active);

    // dist = 18 > 17 => downgrades to Visual.
    let t = streamer.update(23.0, 5.0);
    assert!(t.downgraded_to_visual.contains(&ChunkCoord::new(0, 0)));
    assert_eq!(streamer.state_of(ChunkCoord::new(0, 0)), ChunkState::Visual);
}

#[test]
fn floating_origin_sub_millimeter_precision_at_250km() {
    let mut origin = FloatingOrigin::new(500.0).expect("valid origin");
    let mut local_player = DVec3::ZERO;
    let world_target = DVec3::new(250_000.25, 1_234.5, -249_999.75);

    // Walk toward 250 km in 600 m steps, rebasing cleanly each time.
    let total_steps = 420;
    let step_delta = DVec3::new(250_000.0, 1_234.0, -250_000.0) / total_steps as f64;
    let mut rebases = 0usize;
    for _ in 0..total_steps {
        local_player += step_delta;
        if let Some(shift) = origin.maybe_rebase(local_player) {
            local_player -= shift;
            rebases += 1;
        }
    }
    assert!(rebases > 0);
    assert!(
        (origin.to_world(local_player) - DVec3::new(250_000.0, 1_234.0, -250_000.0)).length()
            < 1e-6
    );

    let rel_f32 = origin.to_camera_relative_f32(world_target);
    let expected = origin.to_local(world_target).as_vec3();
    let err_m = (rel_f32 - expected).length();
    assert!(
        err_m < 1e-4,
        "camera-relative error {err_m} m exceeded 0.1 mm"
    );

    let transform = WorldTransform::new(world_target, DQuat::IDENTITY, Vec3::ONE);
    let mat = origin.to_camera_relative_matrix(&transform);
    assert!((mat.transform_point3(Vec3::ZERO) - expected).length() < 1e-4);
}

#[test]
fn terrain_is_deterministic_with_smooth_center_ramp() {
    let cfg = TerrainConfig {
        width: 49,
        depth: 49,
        cell_size: 2.0,
        seed: 4242,
        base_height: 3.0,
        amplitude: 14.0,
        frequency: 0.04,
        octaves: 4,
        ridge_weight: 0.4,
        flat_center_radius: 10.0,
        flat_blend_radius: 24.0,
    };
    let a = HeightmapTerrain::generate(cfg).expect("gen a");
    let b = HeightmapTerrain::generate(cfg).expect("gen b");
    assert_eq!(a.heights(), b.heights());

    // Inside flat_center_radius heights stay exactly base_height.
    assert!((a.height_at(0.0, 0.0) - 3.0).abs() < 1e-5);
    assert!((a.height_at(6.0, 0.0) - 3.0).abs() < 1e-5);
    // Mid-ramp transitions smoothly and outside area varies.
    let outer_diff = (a.height_at(38.0, 32.0) - 3.0).abs()
        + (a.height_at(-36.0, 28.0) - 3.0).abs()
        + (a.height_at(30.0, -34.0) - 3.0).abs();
    assert!(outer_diff > 0.5);

    // Inverted blend radius (flat_blend_radius < flat_center_radius) must not divide by zero / NaN.
    let edge_cfg = TerrainConfig {
        flat_center_radius: 12.0,
        flat_blend_radius: 4.0,
        ..cfg
    };
    let edge = HeightmapTerrain::generate(edge_cfg).expect("edge gen");
    assert!(edge.heights().iter().all(|h| h.is_finite()));

    let normal = a.normal_at(0.0, 0.0);
    assert!((normal - Vec3::Y).length() < 1e-4);

    let weights = a.biome_weights_at(16.0, 12.0);
    assert!((weights.sum() - 1.0).abs() < 1e-4);
}

#[test]
fn terrain_brush_modes_undo_redo_and_ppfh_round_trip() {
    let flat = vec![5.0_f32; 33 * 33];
    let mut terrain = HeightmapTerrain::from_heights(33, 33, 1.0, flat).expect("flat terrain");
    let before = terrain.heights().to_vec();

    let raised = terrain.apply_brush(
        0.0,
        0.0,
        TerrainBrush {
            mode: TerrainBrushMode::Raise,
            radius: 4.0,
            strength: 3.0,
            target_height: 0.0,
        },
    );
    assert!(raised > 0);
    let peak_after_raise = terrain.height_at(0.0, 0.0);
    assert!(peak_after_raise > 7.5);

    let smoothed = terrain.apply_brush(
        0.0,
        0.0,
        TerrainBrush {
            mode: TerrainBrushMode::Smooth,
            radius: 4.0,
            strength: 0.8,
            target_height: 0.0,
        },
    );
    assert!(smoothed > 0);
    assert!(terrain.height_at(0.0, 0.0) < peak_after_raise);

    let lowered = terrain.apply_brush(
        6.0,
        6.0,
        TerrainBrush {
            mode: TerrainBrushMode::Lower,
            radius: 3.0,
            strength: 2.0,
            target_height: 0.0,
        },
    );
    assert!(lowered > 0);
    assert!(terrain.height_at(6.0, 6.0) < 5.0);

    let flattened = terrain.apply_brush(
        0.0,
        0.0,
        TerrainBrush {
            mode: TerrainBrushMode::Flatten,
            radius: 5.0,
            strength: 1.0,
            target_height: 10.0,
        },
    );
    assert!(flattened > 0);
    assert!((terrain.height_at(0.0, 0.0) - 10.0).abs() < 1e-4);

    assert_eq!(terrain.undo_depth(), 4);
    assert!(terrain.undo_brush());
    assert!(terrain.redo_brush());
    assert!((terrain.height_at(0.0, 0.0) - 10.0).abs() < 1e-4);

    while terrain.undo_brush() {}
    assert_eq!(terrain.heights(), before.as_slice());

    // Re-apply all 4 strokes via redo, then round-trip through .ppfh codec.
    while terrain.redo_brush() {}
    let bytes = terrain.to_ppfh().expect("encode ppfh");
    let decoded = HeightmapTerrain::from_ppfh(&bytes, 1.0).expect("decode ppfh");
    assert_eq!(decoded.width(), terrain.width());
    assert_eq!(decoded.depth(), terrain.depth());
    assert_eq!(decoded.heights(), terrain.heights());

    let mut corrupt = bytes;
    corrupt[16] ^= 0x40;
    assert!(matches!(
        HeightmapTerrain::from_ppfh(&corrupt, 1.0),
        Err(EngineError::CorruptData(_))
    ));
}

#[test]
fn foliage_respects_radius_slope_wind_and_interactor_bend() {
    let terrain = HeightmapTerrain::generate(TerrainConfig {
        width: 41,
        depth: 41,
        cell_size: 2.0,
        seed: 7,
        base_height: 0.0,
        amplitude: 20.0,
        frequency: 0.05,
        octaves: 3,
        ridge_weight: 0.3,
        flat_center_radius: 12.0,
        flat_blend_radius: 22.0,
    })
    .expect("terrain");

    let cfg = ScatterConfig {
        seed: 99,
        count: 120,
        min_radius: 5.0,
        max_radius: 28.0,
        max_slope: 0.25,
        min_scale: 0.8,
        max_scale: 1.2,
        center: [0.0, 0.0],
    };
    let mut foliage_a = FoliageSystem::scatter(&terrain, cfg).expect("scatter a");
    let foliage_b = FoliageSystem::scatter(&terrain, cfg).expect("scatter b");
    assert_eq!(foliage_a.instances(), foliage_b.instances());
    assert!(!foliage_a.is_empty());

    for inst in foliage_a.instances() {
        let dist = (inst.x * inst.x + inst.z * inst.z).sqrt();
        assert!((5.0..=28.0).contains(&dist));
        assert!(terrain.slope_at(inst.x, inst.z) <= 0.25 + 1e-5);
        assert!((inst.y - terrain.height_at(inst.x, inst.z)).abs() < 1e-4);
    }

    foliage_a.set_wind([0.0, 2.0], 0.4);
    foliage_a.step_wind(0.5);
    assert!(foliage_a.instances().iter().all(|i| i.bend_amount > 0.0));
    assert!((foliage_a.wind_dir()[1] - 1.0).abs() < 1e-5);

    // Interactor placed right on top of the first instance bends it strongly outward.
    let target = foliage_a.instances()[0];
    foliage_a.set_wind([1.0, 0.0], 0.0);
    foliage_a.update_interactor(Vec3::new(target.x + 0.25, target.y, target.z), 3.0);
    let bent = foliage_a.instances()[0];
    assert!(bent.bend_amount > 0.7);
    assert!(bent.bend_dir[0] < -0.9);

    let count_before = foliage_a.len();
    let added = foliage_a.paint_patch(
        &terrain,
        pp_world::PaintPatchConfig {
            center_x: 0.0,
            center_z: 0.0,
            radius: 3.0,
            count: 10,
            max_slope: 0.5,
            seed: 123,
        },
    );
    assert_eq!(added, 10);
    assert_eq!(foliage_a.len(), count_before + 10);

    let removed = foliage_a.remove_in_radius(0.0, 0.0, 3.1);
    assert!(removed >= 10);
}

#[test]
fn world_state_grace_fog_gate_and_permanent_flags() {
    let mut state = WorldStateManager::new();
    state.register_grace(GraceSite {
        id: "grace_start".to_owned(),
        name: "Sanctuary Hearth".to_owned(),
        position: DVec3::new(10.0, 2.0, -4.0),
        discovered: false,
        rested_count: 0,
    });
    state.register_fog_gate(FogGate {
        id: "gate_citadel".to_owned(),
        boss_flag_id: "boss_iron_warden".to_owned(),
        position: DVec3::new(50.0, 0.0, 0.0),
        yaw: 1.57,
        width: 6.0,
        active: false,
    });

    assert!(state.discover_grace("grace_start").expect("discover"));
    assert!(!state.discover_grace("grace_start").expect("re-discover"));
    assert!(state.engage_fog_gate("gate_citadel").expect("engage"));
    assert!(state.fog_gate("gate_citadel").expect("gate").active);

    state.set_flag("door_shortcut_east");
    let cleared = state.clear_boss("boss_iron_warden");
    assert_eq!(cleared, 1);
    assert!(!state.fog_gate("gate_citadel").expect("gate").active);

    // Boss gate cannot re-lock after boss is permanently defeated.
    assert!(!state.engage_fog_gate("gate_citadel").expect("re-engage"));

    let rest = state.rest_at_grace("grace_start").expect("rest");
    assert!(rest.respawn_enemies);
    assert_eq!(rest.rested_count, 1);
    assert!(state.has_flag("boss_iron_warden"));
    assert!(state.has_flag("door_shortcut_east"));

    let json = state.serialize().expect("serialize");
    let restored = WorldStateManager::deserialize(&json).expect("deserialize");
    assert_eq!(restored, state);
}

#[test]
fn save_manager_checksum_corruption_and_migrations() {
    let mut manager = SaveManager::new(MemorySaveStorage::new());
    let mut world = WorldStateManager::new();
    world.set_flag("boss_slain");

    let meta = manager
        .save_world(SaveSlotId::Slot1, "Chapter 1", 1_700_000_000, &world)
        .expect("save");
    assert_eq!(meta.slot, SaveSlotId::Slot1);
    assert_eq!(manager.list_slots(), vec![SaveSlotId::Slot1]);
    assert_eq!(manager.list_meta().len(), 1);

    let (loaded_meta, loaded_world) = manager.load_world(SaveSlotId::Slot1).expect("load");
    assert_eq!(loaded_meta.checksum, meta.checksum);
    assert!(loaded_world.has_flag("boss_slain"));

    // Corrupt a single payload byte and verify checksum rejection.
    let mut bad_storage = MemorySaveStorage::new();
    let original = manager
        .storage()
        .read(SaveSlotId::Slot1)
        .expect("read")
        .expect("present");
    bad_storage
        .write(SaveSlotId::Slot2, &original)
        .expect("write");
    let tampered_bytes = bad_storage.raw_bytes_mut(SaveSlotId::Slot2).expect("raw");
    let tampered_str = String::from_utf8(tampered_bytes.clone())
        .expect("utf8")
        .replace("boss_slain", "boss_alive");
    *tampered_bytes = tampered_str.into_bytes();

    let bad_manager = SaveManager::new(bad_storage);
    assert!(matches!(
        bad_manager.load_world(SaveSlotId::Slot2),
        Err(EngineError::CorruptData(_))
    ));
    assert!(bad_manager.list_meta().is_empty());

    // Tampered envelope metadata (checksum, schema_version, or wrong slot) must be rejected.
    let original_env: pp_world::SaveEnvelope =
        serde_json::from_slice(&original).expect("decode env");
    let mut bad_meta_storage = MemorySaveStorage::new();

    let mut wrong_checksum_env = original_env.clone();
    wrong_checksum_env.meta.checksum = wrong_checksum_env.meta.checksum.wrapping_add(1);
    bad_meta_storage
        .write(
            SaveSlotId::Slot1,
            &serde_json::to_vec(&wrong_checksum_env).expect("encode"),
        )
        .expect("write");

    let mut wrong_version_env = original_env.clone();
    wrong_version_env.meta.schema_version += 1;
    bad_meta_storage
        .write(
            SaveSlotId::Slot2,
            &serde_json::to_vec(&wrong_version_env).expect("encode"),
        )
        .expect("write");

    // Stored under Slot3 while meta.slot claims Slot1.
    bad_meta_storage
        .write(SaveSlotId::Slot3, &original)
        .expect("write");

    let bad_meta_mgr = SaveManager::new(bad_meta_storage);
    assert!(bad_meta_mgr.list_meta().is_empty());
    assert!(matches!(
        bad_meta_mgr.load_raw(SaveSlotId::Slot1),
        Err(EngineError::CorruptData(_))
    ));
    assert!(matches!(
        bad_meta_mgr.load_raw(SaveSlotId::Slot2),
        Err(EngineError::CorruptData(_))
    ));
    assert!(matches!(
        bad_meta_mgr.load_raw(SaveSlotId::Slot3),
        Err(EngineError::CorruptData(_))
    ));

    // Schema migration chain: v1 -> v2 -> v3.
    let mut v1_mgr = SaveManager::with_schema_version(MemorySaveStorage::new(), 1);
    v1_mgr
        .save_raw(SaveSlotId::Auto, "Old Save", 100, r#"{"gold":5}"#)
        .expect("save v1");
    let v1_bytes = v1_mgr
        .storage()
        .read(SaveSlotId::Auto)
        .expect("read")
        .expect("present");

    let mut v3_storage = MemorySaveStorage::new();
    v3_storage.write(SaveSlotId::Auto, &v1_bytes).expect("seed");
    let mut v3_mgr = SaveManager::with_schema_version(v3_storage, 3);

    // Without migration hooks, loading fails.
    assert!(matches!(
        v3_mgr.load_raw(SaveSlotId::Auto),
        Err(EngineError::CorruptData(_))
    ));

    fn migrate_1_to_2(payload: &str) -> pp_base::EngineResult<String> {
        let mut val: serde_json::Value =
            serde_json::from_str(payload).map_err(|e| EngineError::CorruptData(e.to_string()))?;
        val["schema_tag"] = serde_json::json!("v2");
        Ok(val.to_string())
    }
    fn migrate_2_to_3(payload: &str) -> pp_base::EngineResult<String> {
        let mut val: serde_json::Value =
            serde_json::from_str(payload).map_err(|e| EngineError::CorruptData(e.to_string()))?;
        val["schema_tag"] = serde_json::json!("v3");
        val["migrated"] = serde_json::json!(true);
        Ok(val.to_string())
    }

    v3_mgr.register_migration(1, migrate_1_to_2);
    v3_mgr.register_migration(2, migrate_2_to_3);
    let (migrated_meta, migrated_payload) = v3_mgr.load_raw(SaveSlotId::Auto).expect("migrate");
    assert_eq!(migrated_meta.schema_version, 3);
    assert!(migrated_payload.contains(r#""migrated":true"#));
    assert!(v3_mgr.delete_slot(SaveSlotId::Auto).expect("delete"));
    assert!(v3_mgr.list_slots().is_empty());
}

#[test]
fn snapshot_interpolator_wraps_yaw_across_pi_boundary() {
    let mut interp = SnapshotInterpolator::new(0.1, 16).expect("valid");
    interp.push(
        0.0,
        [EntitySnapshot {
            id: 7,
            position: DVec3::new(0.0, 0.0, 0.0),
            yaw: PI - 0.1,
        }],
    );
    interp.push(
        1.0,
        [EntitySnapshot {
            id: 7,
            position: DVec3::new(10.0, 2.0, -4.0),
            yaw: -PI + 0.1,
        }],
    );

    // render_time = 0.6 with delay 0.1 => target_time = 0.5
    let sampled = interp.sample_entity(7, 0.6).expect("sample");
    assert!((sampled.position - DVec3::new(5.0, 1.0, -2.0)).length() < 1e-6);
    // Midpoint along shortest arc between +(PI-0.1) and -(PI-0.1) sits at ±PI.
    assert!((sampled.yaw.abs() - PI).abs() < 1e-4);
    assert_eq!(interp.sample_all(0.6).len(), 1);
}

#[test]
fn bloodstain_recorder_caps_to_5s_and_player_replays_smoothly() {
    let mut recorder = BloodstainRecorder::new();
    // Feed 10 seconds at 30 Hz (300 inputs); recorder should downsample to 15 Hz and retain last 5s.
    let mut accepted = 0usize;
    for i in 0..=300 {
        let t = i as f64 / 30.0;
        let yaw = if t < 5.0 { PI - 0.1 } else { -PI + 0.1 };
        let action = if i % 2 == 0 { "run" } else { "roll" };
        if recorder.record(t, DVec3::new(t, 0.0, 0.0), yaw, action) {
            accepted += 1;
        }
    }
    assert!(accepted >= BLOODSTAIN_MAX_FRAMES);
    assert!(recorder.frame_count() <= BLOODSTAIN_MAX_FRAMES);

    let trace = recorder.finalize_trace(1, "Wanderer");
    assert!(trace.duration() <= 5.0 + 1e-6);
    assert!(trace.death_position().expect("death").x >= 9.9);

    let mut player = BloodstainPlayer::new(trace);
    let mid = player.sample_at(0.5).expect("mid");
    assert!(mid.position.x > 5.0);
    player.set_looping(true);
    let looped = player.advance(10.0).expect("looped");
    assert!(looped.position.x.is_finite());
}

#[test]
fn async_trace_hub_messages_appraisals_and_nearest_lookup() {
    let mut hub = AsyncTraceHub::new();
    let msg_id = hub
        .add_message("Knight", DVec3::new(2.0, 0.0, 0.0), 0, 1)
        .expect("add message");
    let msg = hub.get_message(msg_id).expect("get msg");
    let text = format_message(msg, "en").expect("format en");
    assert_eq!(
        text,
        FLOOR_MESSAGE_TEMPLATES[0].replace("{word}", FLOOR_MESSAGE_WORDS[1])
    );
    assert!(format_message(msg, "fr").is_err());

    assert_eq!(hub.appraise(msg_id, 3).expect("appraise"), 3);
    assert_eq!(hub.appraise(msg_id, -1).expect("appraise"), 2);

    let mut recorder = BloodstainRecorder::new();
    recorder.record(0.0, DVec3::new(1.0, 0.0, 0.0), 0.0, "hit");
    let stain_id = hub.add_bloodstain(recorder.finalize_trace(0, "Fallen"));

    match hub.find_nearest_interactable(DVec3::new(1.1, 0.0, 0.0), 2.0) {
        Some(NearestInteractable::Bloodstain { id, distance }) => {
            assert_eq!(id, stain_id);
            assert!(distance < 0.2);
        }
        other => panic!("expected bloodstain nearest, got {other:?}"),
    }

    match hub.find_nearest_interactable(DVec3::new(2.1, 0.0, 0.0), 0.5) {
        Some(NearestInteractable::Message { id, .. }) => assert_eq!(id, msg_id),
        other => panic!("expected message nearest, got {other:?}"),
    }

    let json = hub.serialize().expect("serialize");
    let restored = AsyncTraceHub::deserialize(&json).expect("deserialize");
    assert_eq!(restored.get_message(msg_id).expect("msg").appraisals, 2);
}

proptest! {
    #[test]
    fn state_delta_round_trips_arbitrary_maps(
        prev in prop::collection::btree_map("[a-z]{1,6}", "[a-z0-9]{0,8}", 0..20),
        next in prop::collection::btree_map("[a-z]{1,6}", "[a-z0-9]{0,8}", 0..20),
    ) {
        let delta = diff_state(&prev, &next);
        let mut working: BTreeMap<String, String> = prev.clone();
        apply_delta(&mut working, &delta);
        prop_assert_eq!(working, next);
    }

    #[test]
    fn shortest_angle_lerp_stays_in_pi_bounds(
        a in -10.0_f32..10.0_f32,
        b in -10.0_f32..10.0_f32,
        t in 0.0_f32..=1.0_f32,
    ) {
        let out = lerp_angle_shortest(a, b, t);
        prop_assert!((-PI - 1e-5..=PI + 1e-5).contains(&out));
        let start_err = wrap_angle_pi(lerp_angle_shortest(a, b, 0.0) - a).abs();
        let end_err = wrap_angle_pi(lerp_angle_shortest(a, b, 1.0) - b).abs();
        prop_assert!(start_err < 1e-4);
        prop_assert!(end_err < 1e-4);
    }

    #[test]
    fn floating_origin_round_trip_beyond_100km(
        wx in -500_000.0_f64..500_000.0_f64,
        wy in -50_000.0_f64..50_000.0_f64,
        wz in -500_000.0_f64..500_000.0_f64,
        ox in -2.0_f64..2.0_f64,
        oy in -2.0_f64..2.0_f64,
        oz in -2.0_f64..2.0_f64,
    ) {
        let anchor = DVec3::new(wx, wy, wz);
        let target = anchor + DVec3::new(ox, oy, oz);
        let origin = FloatingOrigin::with_origin(anchor, 100.0).expect("origin");
        let local = origin.to_camera_relative_f32(target);
        let err = (local.as_dvec3() - DVec3::new(ox, oy, oz)).length();
        prop_assert!(err < 1e-4, "error {err} exceeded 0.1 mm");
    }
}

#[test]
fn rejects_unbounded_generation_and_origin_overflow() {
    assert!(WorldStreamer::new(f64::MIN_POSITIVE, 0.0, 10.0, 20.0).is_err());
    let mut anchor = FloatingOrigin::with_origin(DVec3::splat(f64::MAX), 1.0).expect("finite");
    assert!(anchor.maybe_rebase(DVec3::splat(f64::MAX)).is_none());
    assert!(anchor.origin().is_finite());
    for config in [
        TerrainConfig {
            width: u32::MAX,
            depth: u32::MAX,
            ..Default::default()
        },
        TerrainConfig {
            octaves: u32::MAX,
            ..Default::default()
        },
        TerrainConfig {
            frequency: f32::MAX,
            ..Default::default()
        },
    ] {
        assert!(HeightmapTerrain::generate(config).is_err());
    }
}

#[test]
fn streaming_replays_three_rings_at_continental_distances() {
    let mut a = WorldStreamer::new(32.0, 48.0, 96.0, 128.0).expect("rings");
    let mut b = a.clone();
    let mut anchor = FloatingOrigin::new(512.0).expect("anchor");
    let mut seen = [false; 4];
    for tick in 0..4096 {
        let p = DVec3::new(1_000_000.0 + 13.0 * tick as f64, 3.0, -900_000.0);
        anchor.maybe_rebase(anchor.to_local(p));
        let relative = anchor.to_camera_relative_f32(p + DVec3::splat(0.0005));
        assert!(
            (anchor.to_world(relative.as_dvec3()) - p - DVec3::splat(0.0005)).length() < 0.00005
        );
        let delta = a.update(p.x, p.z);
        assert_eq!(delta, b.update(p.x, p.z));
        for (flag, batch) in seen.iter_mut().zip([
            delta.activated,
            delta.visual_loaded,
            delta.downgraded_to_visual,
            delta.unloaded,
        ]) {
            *flag |= !batch.is_empty();
            assert!(batch.windows(2).all(|pair| pair[0] < pair[1]));
        }
        assert!(a.loaded_count() <= 81);
        assert_eq!(a.loaded_count(), a.active_count() + a.visual_count());
    }
    assert!(seen.into_iter().all(|v| v));
}

#[test]
fn masks_thin_without_relocating_survivors() {
    let terrain = HeightmapTerrain::from_heights(101, 101, 1.0, vec![0.0; 10201]).expect("grid");
    let config = ScatterConfig::default();
    let all = FoliageSystem::scatter(&terrain, config).expect("full");
    let half =
        FoliageSystem::scatter_masked(&terrain, config, |x, _| if x < 0.0 { 0 } else { 255 })
            .expect("mask");
    assert_eq!(
        half.instances(),
        all.instances()
            .iter()
            .copied()
            .filter(|p| p.x >= 0.0)
            .collect::<Vec<_>>()
    );
    let thin = || FoliageSystem::scatter_masked(&terrain, config, |_, _| 64).expect("thin");
    let first = thin();
    assert_eq!(first.instances(), thin().instances());
    assert!(!first.is_empty() && first.len() < all.len());
    assert!(
        FoliageSystem::scatter(
            &terrain,
            ScatterConfig {
                count: usize::MAX,
                ..config
            }
        )
        .is_err()
    );
}

proptest! {
    #[test]
    fn thermal_bake_replays_and_conserves_mass(samples in prop::collection::vec(-100i16..100,25), rounds in 1..10u32) {
        let heights: Vec<_> = samples.into_iter().map(f32::from).collect();
        let source = HeightmapTerrain::from_heights(5,5,1.0,heights).expect("valid");
        let bake = || source.eroded(rounds,0.5).expect("erode");
        let baked = bake();
        let mass = |t: &HeightmapTerrain| t.heights().iter().map(|&x|f64::from(x)).sum::<f64>();
        prop_assert!((mass(&source)-mass(&baked)).abs()<0.001);
        prop_assert_eq!(baked.to_ppfh().expect("bytes"),bake().to_ppfh().expect("replay"));
    }
}

#[test]
fn erosion_and_brush_refresh_splat_weights() {
    let mut heights = vec![0.0; 25];
    heights[12] = 8.0;
    let mut terrain = HeightmapTerrain::from_heights(5, 5, 1.0, heights).expect("valid");
    let baked = terrain.eroded(1, 0.0).expect("bake");
    assert_eq!(baked.heights()[12], 4.0);
    assert_eq!(baked.heights()[11], 1.0);
    assert!(terrain.eroded(1, f32::NAN).is_err());
    let before = terrain.biome_weights_at(0.0, 0.0);
    assert_eq!(
        terrain.apply_brush(
            0.0,
            0.0,
            TerrainBrush {
                mode: TerrainBrushMode::Lower,
                radius: 0.5,
                strength: 8.0,
                target_height: 0.0
            }
        ),
        1
    );
    let after = terrain.biome_weights_at(0.0, 0.0);
    assert_ne!(before, after);
    assert!(terrain.undo_brush());
    assert_eq!(terrain.biome_weights_at(0.0, 0.0), before);
    assert!(terrain.redo_brush());
    assert_eq!(terrain.biome_weights_at(0.0, 0.0), after);
}

#[test]
fn frame_limits_reject_overflow_and_poisoned_replacements() {
    assert!(SnapshotInterpolator::new(0.0, usize::MAX).is_err());
    assert!(BloodstainRecorder::with_config(f64::MAX, 10.0).is_err());
    let mut frames = SnapshotInterpolator::new(0.0, 2).expect("bounded");
    let snap = EntitySnapshot {
        id: 1,
        position: DVec3::ONE,
        yaw: 0.0,
    };
    frames.push(1.0, [snap]);
    frames.push(2.0, [snap]);
    frames.push(
        1.0,
        [EntitySnapshot {
            yaw: f32::NAN,
            ..snap
        }],
    );
    frames.push(
        0.0,
        [EntitySnapshot {
            position: DVec3::ZERO,
            ..snap
        }],
    );
    assert_eq!(frames.sample_entity(1, 0.0), Some(snap));
    assert_eq!(frames.len(), 2);
}

#[test]
fn corrupt_save_is_isolated_from_other_slots() {
    let mut saves = SaveManager::new(MemorySaveStorage::new());
    let slots = [
        SaveSlotId::Auto,
        SaveSlotId::Slot1,
        SaveSlotId::Slot2,
        SaveSlotId::Slot3,
    ];
    for (i, slot) in slots.into_iter().enumerate() {
        saves
            .save_raw(slot, "fixture", 0, &i.to_string())
            .expect("save");
    }
    let bytes = saves
        .storage_mut()
        .raw_bytes_mut(SaveSlotId::Slot2)
        .expect("slot");
    let at = bytes.len() / 2;
    bytes[at] = 0;
    assert_eq!(saves.list_meta().len(), 3);
    for (i, slot) in slots.into_iter().enumerate() {
        if slot == SaveSlotId::Slot2 {
            assert!(saves.load_raw(slot).is_err());
        } else {
            assert_eq!(saves.load_raw(slot).expect("intact").1, i.to_string());
        }
    }
}
