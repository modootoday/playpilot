use pp_base::{Mat4, Vec4};
use pp_editor::{
    DQuat, DVec3, EditorDockLayout, EditorSession, EngineError, EntityId, FrameStats, GizmoMode,
    GizmoSnap, HotReloadKind, HotReloadMonitor, LocalTransform, Parent, ProfilerHistory,
    RenderGraphInspector, RenderGraphPassView, SCENE_BLUEPRINT_VERSION, SceneBlueprint,
    SceneEntityEntry, TransformCommand, UndoRedoStack, Vec3, World, WorldTransform,
    ray_aabb_intersect, screen_to_world_ray,
};

fn dummy_entity(index: u32) -> EntityId {
    EntityId::new(index, 1)
}

#[test]
fn gizmo_snap_value_and_disabled_mode() {
    assert_eq!(GizmoSnap::snap_value(1.37, 0.25), 1.25);
    assert_eq!(GizmoSnap::snap_value(1.38, 0.25), 1.5);
    assert_eq!(GizmoSnap::snap_value(-0.01, 0.25), 0.0);
    assert_eq!(GizmoSnap::snap_value(2.75, 0.0), 2.75);
    assert_eq!(GizmoSnap::snap_value(2.75, -1.0), 2.75);
    assert!(GizmoSnap::snap_value(f64::NAN, 0.25).is_nan());

    let raw = WorldTransform::new(
        DVec3::new(1.37, 2.61, -0.89),
        DQuat::from_rotation_y(23.0_f64.to_radians()),
        Vec3::new(1.24, 0.87, 2.04),
    );
    let disabled = GizmoSnap::disabled();
    assert_eq!(disabled.apply_snap(GizmoMode::Translate, raw), raw);
    assert_eq!(disabled.apply_snap(GizmoMode::Rotate, raw), raw);
    assert_eq!(disabled.apply_snap(GizmoMode::Scale, raw), raw);
}

#[test]
fn gizmo_apply_snap_translate_rotate_and_scale() {
    let snap = GizmoSnap::new(0.5, 15.0, 0.25);
    let transform = WorldTransform::new(
        DVec3::new(1.2, -1.8, 150_000.3),
        DQuat::from_rotation_y(22.0_f64.to_radians()),
        Vec3::new(1.13, 1.38, 2.62),
    );

    let translated = snap.apply_snap(GizmoMode::Translate, transform);
    assert_eq!(translated.position, DVec3::new(1.0, -2.0, 150_000.5));
    assert_eq!(translated.rotation, transform.rotation);
    assert_eq!(translated.scale, transform.scale);

    let rotated = snap.apply_snap(GizmoMode::Rotate, transform);
    let expected_rot = DQuat::from_rotation_y(15.0_f64.to_radians());
    assert!(rotated.rotation.dot(expected_rot).abs() > 1.0 - 1e-12);
    assert_eq!(rotated.position, transform.position);

    let scaled = snap.apply_snap(GizmoMode::Scale, transform);
    assert_eq!(scaled.scale, Vec3::new(1.25, 1.5, 2.5));
    assert_eq!(scaled.position, transform.position);

    // Gimbal lock (+90° pitch around Y) preserves roll around X when snapping.
    let gimbal_raw = WorldTransform::new(
        DVec3::ZERO,
        DQuat::from_rotation_x(32.0_f64.to_radians())
            * DQuat::from_rotation_y(90.0_f64.to_radians()),
        Vec3::ONE,
    );
    let gimbal_snapped = snap.apply_snap(GizmoMode::Rotate, gimbal_raw);
    let gimbal_expected = DQuat::from_rotation_x(30.0_f64.to_radians())
        * DQuat::from_rotation_y(90.0_f64.to_radians());
    assert!(gimbal_snapped.rotation.dot(gimbal_expected).abs() > 1.0 - 1e-12);
}

#[test]
fn undo_redo_stack_enforces_cap_and_clears_redo_on_push() {
    let e = dummy_entity(0);
    let make_cmd = |x: f64| {
        TransformCommand::new(
            e,
            WorldTransform::from_position(DVec3::new(x, 0.0, 0.0)),
            WorldTransform::from_position(DVec3::new(x + 1.0, 0.0, 0.0)),
        )
    };

    let mut stack = UndoRedoStack::new(2);
    assert!(!stack.can_undo());
    assert!(!stack.can_redo());

    stack.push(make_cmd(0.0));
    stack.push(make_cmd(1.0));
    stack.push(make_cmd(2.0));
    assert_eq!(stack.undo_len(), 2);

    let undone_first = stack.undo();
    assert_eq!(undone_first.map(|c| c.before.position.x), Some(2.0));
    assert!(stack.can_redo());

    let undone_second = stack.undo();
    assert_eq!(undone_second.map(|c| c.before.position.x), Some(1.0));
    assert_eq!(stack.undo(), None);

    let redone = stack.redo();
    assert_eq!(redone.map(|c| c.after.position.x), Some(2.0));
    assert_eq!(stack.redo_len(), 1);

    // Pushing a new command must clear the redo branch.
    stack.push(make_cmd(10.0));
    assert!(!stack.can_redo());
    assert_eq!(stack.redo_len(), 0);
    assert_eq!(stack.undo_len(), 2);

    // Zero capacity stack drops commands safely.
    let mut zero_cap = UndoRedoStack::new(0);
    zero_cap.push(make_cmd(0.0));
    assert!(!zero_cap.can_undo());
    assert!(!zero_cap.can_redo());
}

#[test]
fn editor_session_apply_undo_redo_updates_ecs_world() {
    let mut world = World::new();
    let entity = world.spawn().unwrap();
    let initial = WorldTransform::from_position(DVec3::new(0.0, 0.0, 0.0));
    let _ = world.insert(entity, LocalTransform(initial)).unwrap();

    let mut session = EditorSession::new();
    session.select(Some(entity));
    session.set_gizmo_mode(GizmoMode::Translate);
    session.set_gizmo_snap(GizmoSnap::new(0.5, 15.0, 0.25));

    let next_raw = WorldTransform::from_position(DVec3::new(10.24, 2.76, -3.1));
    let snapped = session
        .apply_transform(&mut world, entity, next_raw)
        .unwrap();
    assert_eq!(snapped.position, DVec3::new(10.0, 3.0, -3.0));
    assert_eq!(world.get::<LocalTransform>(entity).unwrap().0, snapped);
    assert!(session.can_undo());
    assert!(!session.can_redo());

    let undone = session.undo(&mut world).unwrap();
    assert_eq!(undone, Some(entity));
    assert_eq!(world.get::<LocalTransform>(entity).unwrap().0, initial);
    assert!(session.can_redo());

    let redone = session.redo(&mut world).unwrap();
    assert_eq!(redone, Some(entity));
    assert_eq!(world.get::<LocalTransform>(entity).unwrap().0, snapped);

    // Reject dead entities without mutating history.
    let _ = world.despawn(entity).unwrap();
    assert!(matches!(
        session.undo(&mut world),
        Err(EngineError::NotFound(_))
    ));
    assert!(session.can_undo());
    assert!(matches!(
        session.apply_transform(&mut world, entity, initial),
        Err(EngineError::NotFound(_))
    ));
}

#[test]
fn scene_blueprint_json_round_trip_preserves_f64_precision_beyond_100km() {
    let mut world = World::new();
    let root = world.spawn().unwrap();
    let child = world.spawn().unwrap();

    let root_transform = WorldTransform::new(
        DVec3::new(152_345.123_456_789, 1_250.987_654_321, -240_987.654_321_987),
        DQuat::from_rotation_y(0.712_345_678_901_234),
        Vec3::new(1.5, 2.25, 0.75),
    );
    let child_transform = WorldTransform::new(
        DVec3::new(0.000_125, -0.000_5, 1.000_000_125),
        DQuat::from_rotation_x(-0.333_333_333_333),
        Vec3::ONE,
    );

    let _ = world.insert(root, LocalTransform(root_transform)).unwrap();
    let _ = world
        .insert(child, LocalTransform(child_transform))
        .unwrap();
    let _ = world.insert(child, Parent(root)).unwrap();

    let mut session = EditorSession::new();
    session.set_entity_name(root, "LandmarkRoot");
    session.set_entity_name(child, "BeaconChild");

    let blueprint = session.export_blueprint(&world);
    assert_eq!(blueprint.version, SCENE_BLUEPRINT_VERSION);
    assert_eq!(blueprint.entities.len(), 2);

    let json = blueprint.serialize().unwrap();
    let restored = SceneBlueprint::deserialize(&json).unwrap();
    assert_eq!(restored.version, blueprint.version);
    assert_eq!(restored.name, blueprint.name);
    assert_eq!(restored.entities.len(), blueprint.entities.len());
    for (got, expected) in restored.entities.iter().zip(blueprint.entities.iter()) {
        assert_eq!(got.id, expected.id);
        assert_eq!(got.name, expected.name);
        assert_eq!(got.parent_id, expected.parent_id);
        assert_eq!(got.scale, expected.scale);
        assert!((got.to_transform().position - expected.to_transform().position).length() < 1e-12);
        assert!((got.to_transform().rotation - expected.to_transform().rotation).length() < 1e-15);
    }

    let mut imported_world = World::new();
    let mut import_session = EditorSession::new();
    let spawned = import_session
        .import_blueprint(&mut imported_world, &restored)
        .unwrap();
    assert_eq!(spawned.len(), 2);

    let imp_root = spawned[0];
    let imp_child = spawned[1];
    assert_eq!(import_session.entity_name(imp_root), Some("LandmarkRoot"));
    assert_eq!(import_session.entity_name(imp_child), Some("BeaconChild"));
    assert_eq!(
        imported_world.get::<Parent>(imp_child),
        Some(&Parent(imp_root))
    );

    let restored_root = imported_world.get::<LocalTransform>(imp_root).unwrap().0;
    let restored_child = imported_world.get::<LocalTransform>(imp_child).unwrap().0;

    // Exact sub-nanometer f64 preservation past 100km.
    assert!((restored_root.position - root_transform.position).length() < 1e-12);
    assert!((restored_root.rotation - root_transform.rotation).length() < 1e-15);
    assert_eq!(restored_root.scale, root_transform.scale);
    assert!((restored_child.position - child_transform.position).length() < 1e-15);
}

#[test]
fn scene_blueprint_rejects_invalid_version_duplicates_and_cycles() {
    let mut bad_version = SceneBlueprint::new("BadVersion");
    bad_version.version = SCENE_BLUEPRINT_VERSION + 1;
    assert!(matches!(
        bad_version.validate(),
        Err(EngineError::CorruptData(_))
    ));

    let mut duplicate = SceneBlueprint::new("DuplicateIds");
    duplicate.entities.push(SceneEntityEntry::from_transform(
        1,
        "A",
        WorldTransform::IDENTITY,
    ));
    duplicate.entities.push(SceneEntityEntry::from_transform(
        1,
        "B",
        WorldTransform::IDENTITY,
    ));
    assert!(matches!(
        duplicate.validate(),
        Err(EngineError::CorruptData(_))
    ));

    let mut cycle = SceneBlueprint::new("Cycle");
    cycle.entities.push(
        SceneEntityEntry::from_transform(1, "A", WorldTransform::IDENTITY).with_parent(Some(2)),
    );
    cycle.entities.push(
        SceneEntityEntry::from_transform(2, "B", WorldTransform::IDENTITY).with_parent(Some(1)),
    );
    assert!(matches!(
        cycle.validate(),
        Err(EngineError::InvalidArgument(_))
    ));

    // Unknown fields must be rejected on both SceneBlueprint and SceneEntityEntry.
    let bad_bp_json = r#"{"version":1,"name":"X","entities":[],"extra":true}"#;
    assert!(matches!(
        SceneBlueprint::deserialize(bad_bp_json),
        Err(EngineError::CorruptData(_))
    ));
    let bad_entity_json = r#"{"version":1,"name":"X","entities":[{"id":1,"name":"A","parent_id":null,"position":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"bogus":42}]}"#;
    assert!(matches!(
        SceneBlueprint::deserialize(bad_entity_json),
        Err(EngineError::CorruptData(_))
    ));
}

#[test]
fn profiler_history_computes_avg_p99_and_peak_draw_calls() {
    let mut history = ProfilerHistory::new(100);
    assert!(history.is_empty());
    assert_eq!(history.avg_frame_ms(), 0.0);
    assert_eq!(history.p99_frame_ms(), 0.0);
    assert_eq!(history.peak_draw_calls(), 0);

    for i in 1u64..=100 {
        history.push(FrameStats {
            frame_index: i,
            sim_dt_ms: i as f32 * 0.5,
            render_dt_ms: i as f32 * 0.5,
            draw_calls: (i as u32) * 10,
            triangles: i * 1000,
            entity_count: 50,
        });
    }

    assert_eq!(history.len(), 100);
    assert!((history.avg_frame_ms() - 50.5).abs() < 1e-4);
    assert!((history.p99_frame_ms() - 99.0).abs() < 1e-4);
    assert_eq!(history.peak_draw_calls(), 1000);

    // Pushing sample 101 evicts sample 1 (1.0 ms) and retains 2..=101.
    history.push(FrameStats {
        frame_index: 101,
        sim_dt_ms: 100.0,
        render_dt_ms: 100.0,
        draw_calls: 2500,
        triangles: 500_000,
        entity_count: 64,
    });
    assert_eq!(history.len(), 100);
    assert_eq!(history.peak_draw_calls(), 2500);
    assert!((history.p99_frame_ms() - 100.0).abs() < 1e-4);
    assert_eq!(history.latest().map(|s| s.frame_index), Some(101));
}

#[test]
fn render_graph_inspector_aggregates_barriers_and_aliasing_savings() {
    let mut inspector = RenderGraphInspector::new();
    inspector.update(
        42,
        vec![
            RenderGraphPassView::new("ShadowDepth", 2, 16 * 1024 * 1024, 16 * 1024 * 1024),
            RenderGraphPassView::new("GBuffer", 4, 32 * 1024 * 1024, 16 * 1024 * 1024),
            RenderGraphPassView::new("PostProcess", 3, 8 * 1024 * 1024, 4 * 1024 * 1024),
        ],
    );

    assert_eq!(inspector.frame_index(), 42);
    assert_eq!(inspector.passes().len(), 3);
    assert_eq!(inspector.total_barriers(), 9);
    assert_eq!(inspector.total_transient_bytes(), 56 * 1024 * 1024);
    assert_eq!(inspector.total_aliased_bytes(), 36 * 1024 * 1024);
    assert_eq!(inspector.aliasing_savings_bytes(), 20 * 1024 * 1024);
}

#[test]
fn hot_reload_monitor_and_dock_layout_defaults() {
    let mut monitor = HotReloadMonitor::new(2);
    monitor.record_success("shaders/pbr.wgsl", HotReloadKind::Shader, 10);
    monitor.record_error(
        "scripts/ai.luau",
        HotReloadKind::Script,
        20,
        "syntax error at line 4",
    );
    monitor.record_success("scripts/ai.luau", HotReloadKind::Script, 30);

    assert_eq!(monitor.len(), 2);
    assert_eq!(monitor.success_count(), 1);
    assert_eq!(monitor.error_count(), 1);
    let timestamps: Vec<u64> = monitor.entries().map(|e| e.timestamp_ms).collect();
    assert_eq!(timestamps, vec![20, 30]);
    assert!(monitor.latest().is_some_and(|e| e.succeeded));

    let layout = EditorDockLayout::default();
    assert!(layout.hierarchy);
    assert!(layout.inspector);
    assert!(layout.viewport);
    assert!(layout.profiler);
    assert!(layout.render_graph);
    assert!(layout.hot_reload);
    assert!(!layout.hitbox_debug);
    assert!(EditorDockLayout::all_visible().hitbox_debug);
    assert!(!EditorDockLayout::minimal().profiler);
}

#[test]
fn ray_aabb_intersect_handles_hits_misses_parallel_inside_and_behind() {
    let min = Vec3::new(-1.0, -1.0, -1.0);
    let max = Vec3::new(1.0, 1.0, 1.0);

    // Hit center straight along -Z.
    let t_center = ray_aabb_intersect(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, min, max);
    assert!(t_center.is_some_and(|t| (t - 4.0).abs() < 1e-5));

    // Miss completely.
    assert_eq!(
        ray_aabb_intersect(Vec3::new(3.0, 0.0, 5.0), Vec3::NEG_Z, min, max),
        None
    );

    // Parallel ray inside X/Y slab hits Z face.
    let t_parallel_hit = ray_aabb_intersect(
        Vec3::new(0.5, -0.5, 4.0),
        Vec3::new(0.0, 0.0, -1.0),
        min,
        max,
    );
    assert!(t_parallel_hit.is_some_and(|t| (t - 3.0).abs() < 1e-5));

    // Parallel ray outside X slab misses.
    assert_eq!(
        ray_aabb_intersect(
            Vec3::new(1.5, 0.0, 4.0),
            Vec3::new(0.0, 0.0, -1.0),
            min,
            max
        ),
        None
    );

    // Ray origin strictly inside the box returns Some(0.0).
    assert_eq!(
        ray_aabb_intersect(Vec3::new(0.25, -0.1, 0.0), Vec3::X, min, max),
        Some(0.0)
    );

    // Ray pointing away from a box behind the camera returns None.
    assert_eq!(
        ray_aabb_intersect(Vec3::new(0.0, 0.0, 5.0), Vec3::Z, min, max),
        None
    );

    // Inverted bounds, zero direction, and non-finite inputs return None.
    assert_eq!(
        ray_aabb_intersect(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, max, min),
        None
    );
    assert_eq!(ray_aabb_intersect(Vec3::ZERO, Vec3::ZERO, min, max), None);
    assert_eq!(
        ray_aabb_intersect(Vec3::splat(f32::NAN), Vec3::NEG_Z, min, max),
        None
    );
    assert_eq!(
        ray_aabb_intersect(Vec3::ZERO, Vec3::splat(f32::INFINITY), min, max),
        None
    );
}

fn test_look_at_rh(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
    let f = (target - eye).normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

fn test_perspective_rh_zo(fov_y_rad: f32, aspect: f32, z_near: f32, z_far: f32) -> Mat4 {
    let (sin_f, cos_f) = (0.5 * fov_y_rad).sin_cos();
    let h = cos_f / sin_f;
    let w = h / aspect;
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}

#[test]
fn screen_to_world_ray_round_trips_perspective_and_guards_invalid_inputs() {
    let eye = Vec3::new(2.0, 3.0, 10.0);
    let target = Vec3::new(0.0, 1.0, 0.0);
    let view = test_look_at_rh(eye, target, Vec3::Y);
    let proj = test_perspective_rh_zo(60.0_f32.to_radians(), 16.0 / 9.0, 0.5, 100.0);
    let view_proj = proj * view;
    let inv_view_proj = view_proj.inverse();

    // Center pixel aims directly toward target from the near plane.
    let (origin, dir) = screen_to_world_ray([0.5, 0.5], inv_view_proj).unwrap();
    let expected_dir = (target - eye).normalize();
    assert!((dir.length() - 1.0).abs() < 1e-5);
    assert!(dir.dot(expected_dir) > 1.0 - 1e-5);
    assert!((origin - (eye + expected_dir * 0.5)).length() < 1e-4);

    // Arbitrary world point projects to UV whose unprojected ray passes right through it.
    let world_pt = Vec3::new(-1.5, 2.25, 1.5);
    let clip = view_proj * world_pt.extend(1.0);
    let ndc = clip.truncate() / clip.w;
    let uv = [(ndc.x + 1.0) * 0.5, (1.0 - ndc.y) * 0.5];
    let (pt_origin, pt_dir) = screen_to_world_ray(uv, inv_view_proj).unwrap();
    let to_pt = (world_pt - pt_origin).normalize();
    assert!(pt_dir.dot(to_pt) > 1.0 - 1e-5);

    // Verify top-left origin convention: u < 0.5 is left, v < 0.5 is up.
    let (_, top_left_dir) = screen_to_world_ray([0.1, 0.1], inv_view_proj).unwrap();
    let (_, bottom_right_dir) = screen_to_world_ray([0.9, 0.9], inv_view_proj).unwrap();
    assert!(top_left_dir.y > bottom_right_dir.y);

    // Round-trip into ray_aabb_intersect hits a box centered at world_pt.
    let box_min = world_pt - Vec3::splat(0.25);
    let box_max = world_pt + Vec3::splat(0.25);
    assert!(ray_aabb_intersect(pt_origin, pt_dir, box_min, box_max).is_some());

    // Guards against degenerate zero matrix, NaN UV, and zero-length direction.
    assert_eq!(screen_to_world_ray([0.5, 0.5], Mat4::ZERO), None);
    assert_eq!(screen_to_world_ray([f32::NAN, 0.5], inv_view_proj), None);
    assert_eq!(
        screen_to_world_ray([0.5, 0.5], Mat4::from_scale(Vec3::new(1.0, 1.0, 0.0))),
        None
    );
    let near_only = Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::ZERO, Vec4::W);
    assert_eq!(screen_to_world_ray([0.5, 0.5], near_only), None);
}
