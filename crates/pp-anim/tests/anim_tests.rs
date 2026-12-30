//! Integration and property tests for `pp-anim`.

use pp_anim::{
    AnimClipDef, AnimCondition, AnimEvent, AnimGraph, AnimStateDef, AnimTransition,
    CombatAnimPoseKind, FootPlacementSolver, LookAtConstraint, RootMotionCurve, RootMotionKey,
    RootMotionMotor, SpringBoneChain, SpringBoneConfig, SpringBoneManager, SpringSphereCollider,
    compute_foot_lock_factor, evaluate_humanoid_pose, sample_root_motion_delta, solve_fabrik,
    solve_two_bone_ik,
};
use pp_base::{Quat, Vec3};
use proptest::prelude::*;

fn make_basic_graph() -> AnimGraph {
    let mut graph = AnimGraph::new();

    let idle = AnimStateDef::new("idle", AnimClipDef::new("idle_clip", 1.0, true).unwrap())
        .unwrap()
        .with_events(vec![AnimEvent::new(0.0, "idle_start").unwrap()]);
    let walk = AnimStateDef::new("walk", AnimClipDef::new("walk_clip", 1.0, true).unwrap())
        .unwrap()
        .with_events(vec![
            AnimEvent::new(0.25, "step_l").unwrap(),
            AnimEvent::new(0.75, "step_r").unwrap(),
        ]);
    let attack = AnimStateDef::new(
        "attack",
        AnimClipDef::new("attack_clip", 0.5, false).unwrap(),
    )
    .unwrap()
    .with_events(vec![
        AnimEvent::new(0.0, "atk_start").unwrap(),
        AnimEvent::new(0.5, "atk_hit").unwrap(),
        AnimEvent::new(1.0, "atk_end").unwrap(),
    ]);

    graph.add_state(idle).unwrap();
    graph.add_state(walk).unwrap();
    graph.add_state(attack).unwrap();

    graph
        .add_transition(
            AnimTransition::new("idle", "walk", 0.2)
                .unwrap()
                .with_condition(AnimCondition::FloatGreater {
                    param: "speed".to_owned(),
                    threshold: 0.1,
                }),
        )
        .unwrap();
    graph
        .add_transition(
            AnimTransition::new("walk", "idle", 0.2)
                .unwrap()
                .with_condition(AnimCondition::FloatLess {
                    param: "speed".to_owned(),
                    threshold: 0.05,
                }),
        )
        .unwrap();
    graph
        .add_transition(
            AnimTransition::new("*", "attack", 0.1)
                .unwrap()
                .with_condition(AnimCondition::Trigger("attack".to_owned()))
                .with_priority(10),
        )
        .unwrap();
    graph
        .add_transition(
            AnimTransition::new("attack", "idle", 0.15)
                .unwrap()
                .with_exit_time(0.95)
                .unwrap(),
        )
        .unwrap();

    graph
}

#[test]
fn anim_graph_crossfade_weights_sum_to_one_and_complete() {
    let mut graph = make_basic_graph();
    assert_eq!(graph.current_state(), Some("idle"));

    graph.set_float("speed", 1.0);
    let _ = graph.update(0.05);
    assert_eq!(graph.current_state(), Some("walk"));
    assert!(graph.is_crossfading());

    // Mid-crossfade at t = 0.1 / 0.2 = 0.5.
    let _ = graph.update(0.1);
    let layers = graph.sample_layers();
    assert_eq!(layers.len(), 2);
    let sum: f32 = layers.iter().map(|l| l.weight).sum();
    assert!((sum - 1.0).abs() < 1e-5, "weight sum was {sum}");
    let walk_weight = layers.iter().find(|l| l.state == "walk").unwrap().weight;
    assert!(
        (walk_weight - 0.5).abs() < 1e-4,
        "walk weight {walk_weight}"
    );

    // Chained transition mid-crossfade still normalizes to 1.0.
    graph.fire_trigger("attack");
    let _ = graph.update(0.05);
    assert_eq!(graph.current_state(), Some("attack"));
    assert!(!graph.has_trigger("attack"));
    let _ = graph.update(0.05);
    let chained_sum: f32 = graph.sample_layers().iter().map(|l| l.weight).sum();
    assert!((chained_sum - 1.0).abs() < 1e-5);

    // Finish crossfade.
    let _ = graph.update(0.1);
    assert!(!graph.is_crossfading());
    let final_layers = graph.sample_layers();
    assert_eq!(final_layers.len(), 1);
    assert!((final_layers[0].weight - 1.0).abs() < 1e-5);
}

#[test]
fn anim_graph_events_fire_once_per_loop_crossing_and_respect_exit_time() {
    let mut graph = make_basic_graph();
    // Initial start event fires once on first tick.
    let e0 = graph.update(0.1);
    assert_eq!(e0, vec!["idle_start"]);
    assert!(graph.update(0.1).is_empty());

    // Switch to walk and step through multiple loops in small steps.
    graph.set_float("speed", 1.0);
    let _ = graph.update(0.05);
    assert_eq!(graph.current_state(), Some("walk"));

    let mut events = Vec::new();
    for _ in 0..25 {
        events.extend(graph.update(0.1));
    }
    // 2.5 seconds of 1.0s loop: step_l at 0.25, 1.25, 2.25 (3); step_r at 0.75, 1.75 (2).
    assert_eq!(
        events,
        vec!["step_l", "step_r", "step_l", "step_r", "step_l"]
    );

    // Large dt spanning 2 full loops fires exact chronological sequence.
    let mut loop_graph = AnimGraph::new();
    let walk = AnimStateDef::new("walk", AnimClipDef::new("walk", 1.0, true).unwrap())
        .unwrap()
        .with_events(vec![
            AnimEvent::new(0.25, "l").unwrap(),
            AnimEvent::new(0.75, "r").unwrap(),
        ]);
    loop_graph.add_state(walk).unwrap();
    let burst = loop_graph.update(2.0);
    assert_eq!(burst, vec!["l", "r", "l", "r"]);

    // Non-looping clip fires terminal event once and transitions out at exit_time.
    graph.fire_trigger("attack");
    let _ = graph.update(0.01);
    assert_eq!(graph.current_state(), Some("attack"));
    assert_eq!(graph.update(0.2), vec!["atk_start"]); // t = 0.4
    assert_eq!(graph.current_state(), Some("attack")); // exit_time 0.95 not reached
    assert_eq!(graph.update(0.2), vec!["atk_hit"]); // t = 0.8
    assert_eq!(graph.current_state(), Some("attack"));
    assert_eq!(graph.update(0.2), vec!["atk_end"]); // t = 1.0 -> transitions to idle
    assert_eq!(graph.current_state(), Some("idle"));

    // Layer weights clamp cleanly to [0, 1].
    graph.set_layer_weight("upper_body", 1.5).unwrap();
    assert_eq!(graph.layer_weight("upper_body"), 1.0);
    graph.set_layer_weight("upper_body", -0.2).unwrap();
    assert_eq!(graph.layer_weight("upper_body"), 0.0);
}

#[test]
fn anim_graph_non_looping_end_event_never_double_fires() {
    let mut graph = AnimGraph::new();
    let once = AnimStateDef::new("die", AnimClipDef::new("die", 1.0, false).unwrap())
        .unwrap()
        .with_events(vec![
            AnimEvent::new(0.0, "start").unwrap(),
            AnimEvent::new(1.0, "end").unwrap(),
        ]);
    graph.add_state(once).unwrap();

    assert_eq!(graph.update(0.5), vec!["start"]);
    assert_eq!(graph.update(0.5), vec!["end"]);
    assert!(graph.update(0.5).is_empty());
    assert!(graph.update(1.0).is_empty());
}

#[test]
fn root_motion_loop_wrap_and_motor_yaw_ground_obstacle() {
    // Unsorted input keys should still sort properly.
    let curve = RootMotionCurve::new(vec![
        RootMotionKey::new(1.0, Vec3::new(0.0, 0.0, 4.0)),
        RootMotionKey::new(0.0, Vec3::ZERO),
        RootMotionKey::new(0.5, Vec3::new(0.0, 0.0, 2.0)),
    ])
    .unwrap();

    // Non-looping clamped.
    let d_lin = sample_root_motion_delta(&curve, 0.25, 0.75, false);
    assert!((d_lin - Vec3::new(0.0, 0.0, 2.0)).length() < 1e-5);

    // Looping wrapped (0.9 -> 0.1 == 0.2 cycle).
    let d_wrap = sample_root_motion_delta(&curve, 0.9, 0.1, true);
    assert!((d_wrap - Vec3::new(0.0, 0.0, 0.8)).length() < 1e-5);

    // Looping unwrapped across single boundary (0.9 -> 1.1).
    let d_unwrap = sample_root_motion_delta(&curve, 0.9, 1.1, true);
    assert!((d_unwrap - Vec3::new(0.0, 0.0, 0.8)).length() < 1e-5);

    // Looping across multiple cycles (0.8 -> 2.3 == 1.5 cycles).
    let d_multi = sample_root_motion_delta(&curve, 0.8, 2.3, true);
    assert!((d_multi - Vec3::new(0.0, 0.0, 6.0)).length() < 1e-5);

    // Motor rotates local +Z by +90 deg yaw around +Y => world +X.
    let mut motor = RootMotionMotor::new(Vec3::ZERO, std::f32::consts::FRAC_PI_2);
    let applied = motor.apply_curve_step(
        &curve,
        0.0,
        0.5,
        true,
        |x, _z| Some(x * 0.5),
        |_curr, cand| Vec3::new(cand.x.min(1.5), cand.y, cand.z),
    );
    assert!((motor.position.x - 1.5).abs() < 1e-5);
    assert!((motor.position.y - 0.75).abs() < 1e-5);
    assert!(motor.position.z.abs() < 1e-5);
    assert!((applied - motor.position).length() < 1e-5);

    // Foot lock factor.
    assert!((compute_foot_lock_factor(0.0, 0.1, 0.5) - 1.0).abs() < 1e-5);
    assert!((compute_foot_lock_factor(0.6, 0.1, 0.5) - 0.0).abs() < 1e-5);
    let mid_lock = compute_foot_lock_factor(0.3, 0.1, 0.5);
    assert!((mid_lock - 0.5).abs() < 1e-5);
}

#[test]
fn two_bone_ik_reach_clamping_and_degenerate_inputs() {
    let root = Vec3::ZERO;
    let mid = Vec3::new(0.0, 1.0, 0.0);
    let end = Vec3::new(0.0, 2.0, 0.0);

    // Beyond max reach (2.0).
    let far = solve_two_bone_ik(root, mid, end, Vec3::new(5.0, 0.0, 0.0), Vec3::Z);
    assert!(far.clamped);
    assert!((far.end - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-5);
    assert!((far.mid - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5);
    assert!(far.mid.is_finite() && far.end.is_finite());

    // Equal bone lengths, target directly on root (min reach = 0).
    let zero_dist = solve_two_bone_ik(root, mid, end, root, Vec3::Z);
    assert!(zero_dist.end.is_finite() && zero_dist.mid.is_finite());
    assert!((zero_dist.end - root).length() < 1e-5);
    assert!(((zero_dist.mid - root).length() - 1.0).abs() < 1e-5);
    assert!(((zero_dist.end - zero_dist.mid).length() - 1.0).abs() < 1e-5);

    // Reachable target with pole vector guiding elbow along +Z.
    let target = Vec3::new(1.2, 0.0, 0.0);
    let hit = solve_two_bone_ik(root, mid, end, target, Vec3::new(0.6, 0.0, 5.0));
    assert!(!hit.clamped);
    assert!((hit.end - target).length() < 1e-4);
    assert!(((hit.mid - root).length() - 1.0).abs() < 1e-4);
    assert!(((hit.end - hit.mid).length() - 1.0).abs() < 1e-4);
    assert!(hit.mid.z > 0.5);
}

proptest! {
    #[test]
    fn two_bone_ik_preserves_lengths_and_is_nan_free(
        len_a in 0.2_f32..3.0_f32,
        len_b in 0.2_f32..3.0_f32,
        tx in -5.0_f32..5.0_f32,
        ty in -5.0_f32..5.0_f32,
        tz in -5.0_f32..5.0_f32,
        px in -3.0_f32..3.0_f32,
        py in -3.0_f32..3.0_f32,
        pz in -3.0_f32..3.0_f32,
    ) {
        let root = Vec3::new(0.5, -0.25, 1.0);
        let mid = root + Vec3::new(len_a, 0.0, 0.0);
        let end = mid + Vec3::new(0.0, len_b, 0.0);
        let target = Vec3::new(tx, ty, tz);
        let pole = Vec3::new(px, py, pz);

        let res = solve_two_bone_ik(root, mid, end, target, pole);
        prop_assert!(res.root.is_finite() && res.mid.is_finite() && res.end.is_finite());

        let got_a = (res.mid - res.root).length();
        let got_b = (res.end - res.mid).length();
        prop_assert!((got_a - len_a).abs() < 1e-3, "len_a drift: {got_a} vs {len_a}");
        prop_assert!((got_b - len_b).abs() < 1e-3, "len_b drift: {got_b} vs {len_b}");

        let dist = (target - root).length();
        let min_r = (len_a - len_b).abs();
        let max_r = len_a + len_b;
        if dist >= min_r + 1e-3 && dist <= max_r - 1e-3 {
            prop_assert!((res.end - target).length() < 1e-3);
        } else {
            let end_dist = (res.end - root).length();
            prop_assert!(end_dist >= min_r - 1e-3 && end_dist <= max_r + 1e-3);
        }
    }
}

#[test]
fn fabrik_preserves_segment_lengths_and_converges() {
    let mut points = vec![
        Vec3::ZERO,
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, 2.5, 0.0),
        Vec3::new(0.0, 3.25, 0.0),
    ];
    let lengths: Vec<f32> = points.windows(2).map(|w| (w[1] - w[0]).length()).collect();

    let target = Vec3::new(1.5, 1.2, -0.8);
    let reached = solve_fabrik(&mut points, target, 32, 1e-4);
    assert!(reached);
    assert!((points[0] - Vec3::ZERO).length() < 1e-5);
    assert!((points[points.len() - 1] - target).length() < 1e-4);
    for (i, w) in points.windows(2).enumerate() {
        let len = (w[1] - w[0]).length();
        assert!(
            (len - lengths[i]).abs() < 1e-4,
            "segment {i}: {len} vs {}",
            lengths[i]
        );
    }

    // Unreachable target stretches cleanly preserving exact segment lengths.
    let far_target = Vec3::new(10.0, 0.0, 0.0);
    let reached_far = solve_fabrik(&mut points, far_target, 16, 1e-4);
    assert!(!reached_far);
    for (i, w) in points.windows(2).enumerate() {
        let len = (w[1] - w[0]).length();
        assert!((len - lengths[i]).abs() < 1e-4);
    }
    assert!((points[points.len() - 1] - Vec3::new(3.25, 0.0, 0.0)).length() < 1e-4);
}

#[test]
fn look_at_constraint_clamps_yaw_pitch_and_smooths() {
    let max_yaw = 45.0_f32.to_radians();
    let max_pitch = 30.0_f32.to_radians();
    let mut look = LookAtConstraint::new(max_yaw, max_pitch, 10.0).unwrap();
    let fwd = Vec3::NEG_Z;

    // Extreme target far to the right and straight up -> clamped smoothly.
    let q_step = look.update(fwd, Vec3::new(1.0, 1.0, 0.5), 0.05);
    assert!(look.current_yaw().abs() > 0.0 && look.current_yaw() <= max_yaw + 1e-5);
    assert!(look.current_pitch().abs() > 0.0 && look.current_pitch() <= max_pitch + 1e-5);
    assert!(q_step.is_finite());

    for _ in 0..40 {
        look.update(fwd, Vec3::new(1.0, 1.0, 0.5), 0.1);
    }
    assert!((look.current_yaw() - max_yaw).abs() < 1e-4);
    assert!((look.current_pitch() - max_pitch).abs() < 1e-4);

    // Within bounds target aligns accurately with target direction.
    look.reset();
    let in_bounds = Vec3::new(0.25, 0.2, -1.0).normalize();
    let mut q_final = Quat::IDENTITY;
    for _ in 0..40 {
        q_final = look.update(fwd, in_bounds, 0.1);
    }
    let aimed = q_final * fwd;
    assert!(
        (aimed - in_bounds).length() < 1e-3,
        "aimed {aimed:?} vs {in_bounds:?}"
    );
}

#[test]
fn foot_placement_solver_adjusts_pelvis_and_feet() {
    let solver = FootPlacementSolver::new(0.4, 0.35).unwrap();
    let res = solver.solve(1.0, 0.75, 1.0);
    assert!((res.pelvis_offset_y - (-0.25)).abs() < 1e-5);
    assert!((res.left_foot_offset_y - 0.25).abs() < 1e-5);
    assert!(res.right_foot_offset_y.abs() < 1e-5);

    // Clamps deep drop.
    let deep = solver.solve(1.0, 0.2, 1.0);
    assert!((deep.pelvis_offset_y - (-0.4)).abs() < 1e-5);
    assert!(deep.left_foot_offset_y <= 0.35 + 1e-5);
}

#[test]
fn spring_bone_inertia_gravity_bend_clamp_and_sphere_collision() {
    let rest = vec![
        Vec3::new(0.0, 2.0, 0.0),
        Vec3::new(0.0, 1.5, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
    ];
    let config = SpringBoneConfig {
        stiffness: 20.0,
        damping: 0.2,
        gravity: Vec3::new(0.0, -9.81, 0.0),
        wind: Vec3::new(12.0, 0.0, 0.0),
        max_bend_angle_rad: 35.0_f32.to_radians(),
        point_radius: 0.05,
        substeps: 4,
    };
    let mut chain = SpringBoneChain::new(rest.clone(), config).unwrap();

    // Gravity + wind deflect nodes in +X while clamping max bend angle.
    for _ in 0..30 {
        chain.update(rest[0], Quat::IDENTITY, 1.0 / 60.0, &[]);
    }
    let deflected = chain.positions()[1];
    assert!(
        deflected.x > 0.05,
        "expected wind deflection, got {deflected:?}"
    );
    let seg_dir = (deflected - chain.positions()[0]).normalize();
    let cos_angle = seg_dir.dot(Vec3::NEG_Y);
    assert!(
        cos_angle >= 35.0_f32.to_radians().cos() - 1e-3,
        "bend angle exceeded clamp: cos={cos_angle}"
    );

    // Rapid root translation produces trailing inertia lag.
    chain.reset(Vec3::ZERO, Quat::IDENTITY);
    chain.update(Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY, 1.0 / 60.0, &[]);
    assert!(
        chain.positions()[1].x < chain.positions()[0].x,
        "expected trailing lag behind +X root motion"
    );

    // Sphere collider push-out keeps nodes strictly outside collider + point_radius.
    let collider = SpringSphereCollider::new(Vec3::new(0.0, -0.5, 0.0), 0.35).unwrap();
    let mut manager = SpringBoneManager::new();
    let idx = manager.add_chain(
        SpringBoneChain::new(
            vec![
                Vec3::ZERO,
                Vec3::new(0.0, -0.5, 0.0),
                Vec3::new(0.0, -1.0, 0.0),
            ],
            SpringBoneConfig {
                stiffness: 40.0,
                damping: 0.15,
                gravity: Vec3::new(0.0, -9.81, 0.0),
                wind: Vec3::ZERO,
                max_bend_angle_rad: std::f32::consts::FRAC_PI_2,
                point_radius: 0.05,
                substeps: 4,
            },
        )
        .unwrap(),
    );
    manager.add_collider(collider);
    for _ in 0..20 {
        manager.update_all(Vec3::ZERO, Quat::IDENTITY, 1.0 / 60.0);
    }
    let pushed = manager.get(idx).unwrap().positions()[1];
    let dist = (pushed - collider.center).length();
    assert!(
        dist >= collider.radius + 0.05 - 1e-4,
        "node penetrated sphere: dist={dist}"
    );
    assert!(pushed.is_finite());

    // Reset restores rest pose exactly.
    manager.reset_all(Vec3::new(2.0, 3.0, 4.0), Quat::IDENTITY);
    let reset_pos = manager.get(idx).unwrap().positions();
    assert!((reset_pos[0] - Vec3::new(2.0, 3.0, 4.0)).length() < 1e-5);
    assert!((reset_pos[1] - Vec3::new(2.0, 2.5, 4.0)).length() < 1e-5);
}

#[test]
fn spring_bone_clamps_dt_spikes_and_sanitizes_nan_config() {
    let rest = vec![
        Vec3::new(0.0, 2.0, 0.0),
        Vec3::new(0.0, 1.5, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
    ];
    let mut chain = SpringBoneChain::new(rest.clone(), SpringBoneConfig::default()).unwrap();

    // Large and extreme finite dt spikes must stay finite and unpoisoned.
    chain.update(rest[0], Quat::IDENTITY, 5.0, &[]);
    assert!(chain.positions().iter().all(|p| p.is_finite()));
    chain.update(rest[0], Quat::IDENTITY, 1.0e20, &[]);
    assert!(chain.positions().iter().all(|p| p.is_finite()));

    // Subsequent normal ticks continue smoothly with exact segment lengths.
    for _ in 0..10 {
        chain.update(rest[0], Quat::IDENTITY, 1.0 / 60.0, &[]);
        assert!(chain.positions().iter().all(|p| p.is_finite()));
        for window in chain.positions().windows(2) {
            let len = (window[1] - window[0]).length();
            assert!((len - 0.5).abs() < 1e-3, "segment drift after spike: {len}");
        }
    }

    // Mutated NaN/Inf config scalars must not poison node positions.
    let cfg = chain.config_mut();
    cfg.damping = f32::NAN;
    cfg.stiffness = f32::INFINITY;
    cfg.max_bend_angle_rad = f32::NAN;
    cfg.point_radius = f32::NAN;
    chain.update(rest[0], Quat::IDENTITY, 1.0 / 60.0, &[]);
    assert!(chain.positions().iter().all(|p| p.is_finite()));
}

#[test]
fn humanoid_pose_all_kinds_finite_including_non_finite_inputs() {
    use pp_anim::{CombatAnimPoseKind, evaluate_humanoid_pose};

    let sample_times = [0.0, 0.25, 0.5, 0.75, 0.99, 1.0];
    for kind in CombatAnimPoseKind::ALL {
        for t in sample_times {
            let pose = evaluate_humanoid_pose(kind, t, 3.2, 0.15, [0.04, -0.05]);
            assert!(pose.is_finite(), "non-finite pose for {kind:?} at t={t}");
        }
        // NaN/Inf stress check.
        let bad = evaluate_humanoid_pose(
            kind,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            [f32::NAN, f32::INFINITY],
        );
        assert!(
            bad.is_finite(),
            "non-finite pose for {kind:?} with NaN/Inf inputs"
        );
    }
}

#[test]
fn humanoid_pose_weapon_arcs_and_dodge_roll_rotation() {
    use pp_anim::{CombatAnimPoseKind, evaluate_humanoid_pose};

    // DelayedWindup: raised high overhead during hold, slams sharply lower at release.
    let wind_hold =
        evaluate_humanoid_pose(CombatAnimPoseKind::DelayedWindup, 0.55, 0.0, 0.0, [0.0; 2]);
    let wind_slam =
        evaluate_humanoid_pose(CombatAnimPoseKind::DelayedWindup, 0.92, 0.0, 0.0, [0.0; 2]);
    let tip_hold = wind_hold
        .weapon_socket
        .transform_point3(Vec3::new(0.0, 1.2, 0.0));
    let tip_slam = wind_slam
        .weapon_socket
        .transform_point3(Vec3::new(0.0, 1.2, 0.0));
    assert!(
        tip_hold.y > tip_slam.y + 0.8,
        "expected DelayedWindup overhead drop: hold_y={} slam_y={}",
        tip_hold.y,
        tip_slam.y
    );

    // LightSlash sweeps clearly across lateral X axis.
    let ls_wind = evaluate_humanoid_pose(CombatAnimPoseKind::LightSlash, 0.28, 0.0, 0.0, [0.0; 2]);
    let ls_end = evaluate_humanoid_pose(CombatAnimPoseKind::LightSlash, 0.62, 0.0, 0.0, [0.0; 2]);
    let ls_dist = (ls_wind.weapon_socket.transform_point3(Vec3::Y)
        - ls_end.weapon_socket.transform_point3(Vec3::Y))
    .length();
    assert!(
        ls_dist > 0.7,
        "expected strong LightSlash arc, got {ls_dist}"
    );

    // HeavyCleave sweeps vertically from raised coil into low slam.
    let hc_wind = evaluate_humanoid_pose(CombatAnimPoseKind::HeavyCleave, 0.45, 0.0, 0.0, [0.0; 2]);
    let hc_end = evaluate_humanoid_pose(CombatAnimPoseKind::HeavyCleave, 0.72, 0.0, 0.0, [0.0; 2]);
    let hc_dist = (hc_wind.weapon_socket.transform_point3(Vec3::Y)
        - hc_end.weapon_socket.transform_point3(Vec3::Y))
    .length();
    assert!(
        hc_dist > 0.9,
        "expected strong HeavyCleave arc, got {hc_dist}"
    );

    // DodgeRoll completes a full ~360 deg pitch rotation.
    let r0 = evaluate_humanoid_pose(CombatAnimPoseKind::DodgeRoll, 0.0, 4.0, 0.0, [0.0; 2]);
    let r_mid = evaluate_humanoid_pose(CombatAnimPoseKind::DodgeRoll, 0.5, 4.0, 0.0, [0.0; 2]);
    let r_end = evaluate_humanoid_pose(CombatAnimPoseKind::DodgeRoll, 1.0, 4.0, 0.0, [0.0; 2]);
    assert!((r0.root_pitch).abs() < 1e-4);
    assert!((r_mid.root_pitch - (-std::f32::consts::PI)).abs() < 0.05);
    assert!((r_end.root_pitch - (-std::f32::consts::TAU)).abs() < 0.05);

    // KneelRest kneels lower than Idle; Dead lies near the ground.
    let idle = evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2]);
    let rest = evaluate_humanoid_pose(CombatAnimPoseKind::KneelRest, 0.0, 0.0, 0.0, [0.0; 2]);
    let dead = evaluate_humanoid_pose(CombatAnimPoseKind::Dead, 1.0, 0.0, 0.0, [0.0; 2]);
    assert!(rest.pelvis.w_axis.y < idle.pelvis.w_axis.y - 0.30);
    assert!(dead.pelvis.w_axis.y < rest.pelvis.w_axis.y - 0.25);
}

#[test]
fn fabrik_bends_a_straight_chain_toward_a_nearer_target() {
    let mut points: Vec<Vec3> = (0..4).map(|i| Vec3::new(0.0, i as f32, 0.0)).collect();
    let target = Vec3::new(0.0, 2.0, 0.0);
    assert!(solve_fabrik(&mut points, target, 64, 1e-3));
    assert!(points[1].x.abs() + points[1].z.abs() > 0.2, "{points:?}");
}

#[test]
fn walk_gait_keeps_stance_feet_flat_and_loops_seamlessly() {
    use pp_anim::{CombatAnimPoseKind, evaluate_humanoid_pose, gait_cycles_per_second};
    let ankles = |kind, t| evaluate_humanoid_pose(kind, t, 2.5, 0.0, [0.0; 2]).ankle_positions();
    for kind in [CombatAnimPoseKind::Walk, CombatAnimPoseKind::Sprint] {
        for (start, end) in ankles(kind, 0.0).into_iter().zip(ankles(kind, 0.9999)) {
            assert!((start - end).length() < 0.01, "{kind:?} loop seam");
        }
        for step in 0..100 {
            let a = ankles(kind, step as f32 * 0.01);
            let b = ankles(kind, step as f32 * 0.01 + 0.005);
            for (p, q) in a.into_iter().zip(b) {
                assert!((p - q).length() < 0.06, "{kind:?} foot pops at {step}");
            }
        }
    }
    let rate = gait_cycles_per_second(CombatAnimPoseKind::Walk, 2.5);
    let travel =
        ankles(CombatAnimPoseKind::Walk, 0.6)[0] - ankles(CombatAnimPoseKind::Walk, 0.5)[0];
    assert!(
        (travel.z * rate / 0.1 - 2.5).abs() < 0.05,
        "stance speed must match the ground"
    );
    // The left foot lands at a quarter cycle and carries weight for most of the next half.
    for step in 30..80 {
        let left = ankles(CombatAnimPoseKind::Walk, step as f32 * 0.01)[0];
        assert!(left.y < 0.055, "stance foot lifted to {} at {step}", left.y);
    }
}

#[test]
fn spring_chain_streams_behind_a_moving_root_and_survives_teleports() {
    let rest: Vec<Vec3> = (0..5)
        .map(|i| Vec3::new(0.0, 1.4 - 0.2 * i as f32, 0.0))
        .collect();
    let mut chain = SpringBoneChain::new(rest, SpringBoneConfig::default()).unwrap();
    let mut root = Vec3::new(0.0, 1.4, 0.0);
    for _ in 0..60 {
        root.z -= 5.0 / 60.0;
        chain.update(root, Quat::IDENTITY, 1.0 / 60.0, &[]);
    }
    let trailing = chain.positions()[4].z - root.z;
    assert!(trailing > 0.1, "cape must stream behind, got {trailing}");
    root += Vec3::new(80.0, 0.0, 0.0);
    chain.update(root, Quat::IDENTITY, 1.0 / 60.0, &[]);
    assert!((chain.positions()[4] - root).length() < 0.9);
}

#[test]
fn legs_face_forward_and_knees_never_bend_backward() {
    for kind in CombatAnimPoseKind::ALL {
        // The roll and the fall turn the whole body, so "forward" is not a fixed axis there.
        if matches!(
            kind,
            CombatAnimPoseKind::DodgeRoll | CombatAnimPoseKind::Dead
        ) {
            continue;
        }
        for step in 0..=20 {
            let raw = evaluate_humanoid_pose(kind, step as f32 / 20.0, 1.5, 0.0, [0.0; 2]);
            let mut placed = raw;
            placed.place_ankles(raw.ankle_positions());
            for pose in [raw, placed] {
                let ankles = pose.ankle_positions();
                for (thigh, shin, ankle) in [
                    (pose.left_thigh, pose.left_shin, ankles[0]),
                    (pose.right_thigh, pose.right_shin, ankles[1]),
                ] {
                    let hip = thigh.w_axis.truncate();
                    let leg = (ankle - hip).normalize();
                    let knee = shin.w_axis.truncate() - hip;
                    let bend = knee - leg * knee.dot(leg);
                    let front = -thigh.z_axis.truncate();
                    assert!(
                        bend.dot(front) > -1e-3,
                        "{kind:?} step {step} bends backward: {bend}"
                    );
                    assert!(
                        front.z < 0.1 || front.y > 0.5,
                        "{kind:?} step {step} thigh faces {front}"
                    );
                }
            }
        }
    }
}

#[test]
fn shield_stands_upright_and_turns_its_face_to_the_guard() {
    let outward = |kind, phase| {
        let socket = evaluate_humanoid_pose(kind, phase, 1.5, 0.0, [0.0; 2]).shield_socket;
        let up = socket.y_axis.truncate().y;
        assert!(up > 0.8, "{kind:?} at {phase} tips the shield over: {up}");
        -socket.z_axis.truncate()
    };
    for step in 0..=10 {
        let phase = step as f32 / 10.0;
        for kind in [CombatAnimPoseKind::Idle, CombatAnimPoseKind::Walk] {
            let face = outward(kind, phase);
            assert!(
                face.x < -0.4 && face.z < -0.3,
                "{kind:?} at {phase}: {face}"
            );
        }
    }
    let guard = outward(CombatAnimPoseKind::ShieldRaise, 1.0);
    assert!(guard.z < -0.9, "a raised shield faces the enemy: {guard}");
}
