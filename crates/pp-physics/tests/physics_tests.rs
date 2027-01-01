//! Integration and property-based tests for `pp-physics`.

use core::mem::{align_of, size_of};

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};
use pp_physics::{
    BodyKind, BuiltinPhysicsWorld, CharacterMoveDesc, CharacterMoveResult, ColliderShapeDesc,
    FIXED_STEP_DT, HeightfieldDesc, MAX_SUBSTEPS_PER_CALL, PHYSICS_C_ABI_VERSION, PhysicsBackend,
    PhysicsBackendKind, PhysicsBodyDesc, PhysicsBodyPose, PhysicsCAbiVTable, PhysicsHandleCounts,
    PhysicsRawHandle, PhysicsStatus, RaycastHit, SweepHit, SweptWeaponQuery, from_raw_handle,
    invalid_raw_handle, to_raw_handle,
};
use proptest::prelude::*;

#[test]
fn c_abi_layouts_and_vtable_header_match_contract() {
    assert_eq!(size_of::<PhysicsBackendKind>(), 4);
    assert_eq!(size_of::<PhysicsStatus>(), 4);
    assert_eq!(size_of::<BodyKind>(), 4);
    assert_eq!(size_of::<PhysicsRawHandle>(), 8);
    assert_eq!(size_of::<ColliderShapeDesc>(), 24);
    assert_eq!(size_of::<PhysicsBodyDesc>(), 104);
    assert_eq!(align_of::<PhysicsBodyDesc>(), 8);
    assert_eq!(size_of::<PhysicsBodyPose>(), 56);
    assert_eq!(align_of::<PhysicsBodyPose>(), 8);
    assert_eq!(size_of::<HeightfieldDesc>(), 48);
    assert_eq!(align_of::<HeightfieldDesc>(), 8);
    assert_eq!(size_of::<CharacterMoveDesc>(), 32);
    assert_eq!(align_of::<CharacterMoveDesc>(), 4);
    assert_eq!(size_of::<CharacterMoveResult>(), 48);
    assert_eq!(align_of::<CharacterMoveResult>(), 8);
    assert_eq!(size_of::<RaycastHit>(), 56);
    assert_eq!(align_of::<RaycastHit>(), 8);
    assert_eq!(size_of::<SweepHit>(), 56);
    assert_eq!(align_of::<SweepHit>(), 8);
    assert_eq!(size_of::<PhysicsHandleCounts>(), 16);

    let mut vtable = PhysicsCAbiVTable::empty();
    assert!(vtable.is_header_valid());
    assert_eq!(vtable.abi_version, PHYSICS_C_ABI_VERSION);
    assert_eq!(vtable.struct_size as usize, size_of::<PhysicsCAbiVTable>());
    vtable.abi_version += 1;
    assert!(!vtable.is_header_valid());

    assert!(invalid_raw_handle().is_invalid());
    assert!(PhysicsStatus::Ok.is_ok());
    assert!(!PhysicsStatus::InvalidHandle.is_ok());
    assert!(matches!(
        PhysicsStatus::InvalidHandle.into_result("missing"),
        Err(EngineError::NotFound(_))
    ));
}

#[test]
fn body_lifecycle_and_double_destroy_are_checked() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    assert_eq!(world.backend_kind(), PhysicsBackendKind::Null);
    assert_eq!(world.body_count(), 0);
    assert!(world.live_handle_counts().is_empty());

    let desc = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(0.0, 5.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    );
    let h1 = world.create_body(&desc)?;
    assert_eq!(world.body_count(), 1);
    let counts = world.live_handle_counts();
    assert_eq!(counts.bodies, 1);
    assert_eq!(counts.colliders, 1);

    let raw = to_raw_handle(h1);
    assert!(!raw.is_invalid());
    let roundtrip = from_raw_handle(raw);
    assert_eq!(h1, roundtrip);

    // Dynamic body rejects kinematic target calls.
    assert!(matches!(
        world.set_kinematic_target(h1, DVec3::ZERO, Quat::IDENTITY),
        Err(EngineError::InvalidArgument(_))
    ));

    world.destroy_body(h1)?;
    assert_eq!(world.body_count(), 0);
    assert!(world.live_handle_counts().is_empty());

    // Double destroy and stale pose lookup must fail cleanly.
    assert!(matches!(
        world.destroy_body(h1),
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        world.get_body_pose(h1),
        Err(EngineError::NotFound(_))
    ));

    // Reusing the slot generates a new generation; old handle remains stale.
    let h2 = world.create_body(&desc)?;
    assert_ne!(h1, h2);
    assert!(matches!(
        world.get_body_pose(h1),
        Err(EngineError::NotFound(_))
    ));
    assert!(world.get_body_pose(h2).is_ok());
    world.destroy_body(h2)?;
    assert!(world.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn invalid_descriptors_and_queries_are_rejected() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();

    let mut bad = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(f64::NAN, 0.0, 0.0),
        ColliderShapeDesc::sphere(1.0),
    );
    assert!(world.create_body(&bad).is_err());

    bad.position = [0.0, 0.0, 0.0];
    bad.mass = 0.0;
    assert!(world.create_body(&bad).is_err());

    bad.mass = 1.0;
    bad.restitution = 1.5;
    assert!(world.create_body(&bad).is_err());

    bad.restitution = 0.2;
    bad.shape = ColliderShapeDesc::sphere(0.0);
    assert!(world.create_body(&bad).is_err());

    assert!(world.step(-0.01).is_err());
    assert!(world.step(f32::INFINITY).is_err());
    assert!(world.raycast(DVec3::ZERO, Vec3::ZERO, 10.0).is_err());
    assert!(world.raycast(DVec3::ZERO, Vec3::X, 0.0).is_err());
    assert!(
        world
            .sweep_capsule(DVec3::ZERO, DVec3::X, -0.1, 0.5, None)
            .is_err()
    );
    assert!(SweptWeaponQuery::new(0.0, 8).is_err());
    assert!(SweptWeaponQuery::new(0.2, 0).is_err());
    Ok(())
}

#[test]
fn fixed_60hz_accumulator_and_spiral_clamp() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    // Half a tick executes 0 sub-steps.
    assert_eq!(world.step(FIXED_STEP_DT * 0.5)?, 0);
    // Another half tick completes 1 full tick.
    assert_eq!(world.step(FIXED_STEP_DT * 0.5)?, 1);
    assert_eq!(world.total_steps(), 1);
    // A massive frame spike clamps sub-steps to MAX_SUBSTEPS_PER_CALL.
    assert_eq!(world.step(2.0)?, MAX_SUBSTEPS_PER_CALL);
    assert_eq!(world.total_steps(), 1 + MAX_SUBSTEPS_PER_CALL as u64);
    Ok(())
}

#[test]
fn heightfield_ground_snap_and_bounce() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    let hf_desc = HeightfieldDesc::new(DVec3::new(-10.0, 2.0, -10.0), 5, 5, 5.0, 5.0);
    let heights = vec![0.0_f32; 25];
    let hf = world.add_heightfield(&hf_desc, &heights)?;
    assert_eq!(world.live_handle_counts().heightfields, 1);

    let mut ball = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(0.0, 5.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    );
    ball.restitution = 0.25;
    let body = world.create_body(&ball)?;

    for _ in 0..180 {
        let _ = world.step(FIXED_STEP_DT)?;
    }

    let pose = world.get_body_pose(body)?;
    // Resting sphere center sits at heightfield Y (2.0) + radius (0.5).
    assert!((pose.position[1] - 2.5).abs() < 0.05);
    assert!(pose.is_grounded());

    // Raycast straight down hits the heightfield at y = 2.0.
    let hit = world.raycast(DVec3::new(3.0, 10.0, 3.0), Vec3::NEG_Y, 20.0)?;
    let Some(hit) = hit else {
        panic!("expected heightfield ray hit");
    };
    assert!(hit.body.is_invalid());
    assert!((hit.distance - 8.0).abs() < 0.05);
    assert!(hit.normal[1] > 0.99);

    world.destroy_body(body)?;
    world.remove_heightfield(hf)?;
    assert!(world.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn kinematic_character_controller_handles_slope_step_and_wall() -> EngineResult<()> {
    // 1. Flat ground + low step-up ledge + tall wall.
    let mut world = BuiltinPhysicsWorld::new();
    let hf_desc = HeightfieldDesc::new(DVec3::new(-10.0, 0.0, -10.0), 5, 5, 5.0, 5.0);
    let hf = world.add_heightfield(&hf_desc, &[0.0_f32; 25])?;

    let low_step = PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(1.5, 0.15, 0.0),
        ColliderShapeDesc::cuboid(Vec3::new(0.6, 0.15, 1.5)),
    );
    let wall = PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(-1.5, 1.5, 0.0),
        ColliderShapeDesc::cuboid(Vec3::new(0.4, 1.5, 2.0)),
    );
    let step_h = world.create_body(&low_step)?;
    let wall_h = world.create_body(&wall)?;

    let char_h = world.create_character(DVec3::new(0.0, 0.9, 0.0), 0.5, 0.4)?;

    // Walk onto low step (top = 0.30 <= step_height 0.45).
    let mut move_right = CharacterMoveDesc::new(Vec3::new(1.2, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT);
    move_right.step_height = 0.45;
    let res_step = world.move_character(char_h, &move_right)?;
    assert!(res_step.is_grounded());
    assert!(res_step.position[1] >= 1.15);

    // Move back to center and push into tall wall on -X.
    let move_back = CharacterMoveDesc::new(Vec3::new(-1.2, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT);
    let _ = world.move_character(char_h, &move_back)?;
    let move_wall = CharacterMoveDesc::new(Vec3::new(-2.0, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT);
    let res_wall = world.move_character(char_h, &move_wall)?;
    assert!(res_wall.is_hit_wall());
    assert!(res_wall.position[0] > -1.0);

    world.destroy_character(char_h)?;
    world.destroy_body(step_h)?;
    world.destroy_body(wall_h)?;
    world.remove_heightfield(hf)?;
    assert!(world.live_handle_counts().is_empty());

    // 2. Steep cliff terrain clamps uphill climb when slope > max_slope_deg.
    let mut cliff_world = BuiltinPhysicsWorld::new();
    let cliff_desc = HeightfieldDesc::new(DVec3::new(0.0, 0.0, 0.0), 2, 3, 1.0, 4.0);
    // Rise 5 m over 1 m run -> ~78.7 degree slope.
    let heights = vec![0.0_f32, 5.0, 10.0, 0.0, 5.0, 10.0];
    let cliff_hf = cliff_world.add_heightfield(&cliff_desc, &heights)?;
    let climber = cliff_world.create_character(DVec3::new(0.1, 0.9, 2.0), 0.5, 0.4)?;
    let mut climb_move = CharacterMoveDesc::new(Vec3::new(0.8, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT);
    climb_move.max_slope_deg = 45.0;
    let climb_res = cliff_world.move_character(climber, &climb_move)?;
    assert!(climb_res.is_hit_wall());
    assert!((climb_res.position[0] - 0.1).abs() < 1.0e-5);
    assert!(climb_res.slope_deg > 45.0);

    cliff_world.destroy_character(climber)?;
    cliff_world.remove_heightfield(cliff_hf)?;
    assert!(cliff_world.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn character_grounded_requires_terminal_support_after_step_exit() -> EngineResult<()> {
    fn run(dx: f32, with_wall: bool) -> EngineResult<CharacterMoveResult> {
        let mut world = BuiltinPhysicsWorld::new();
        let base = world.create_body(&PhysicsBodyDesc::new(
            BodyKind::Static,
            DVec3::new(-1.5, -0.25, 0.0),
            ColliderShapeDesc::cuboid(Vec3::new(1.5, 0.25, 2.0)),
        ))?;
        let step = world.create_body(&PhysicsBodyDesc::new(
            BodyKind::Static,
            DVec3::new(1.0, 0.15, 0.0),
            ColliderShapeDesc::cuboid(Vec3::new(0.5, 0.15, 2.0)),
        ))?;
        let wall = if with_wall {
            Some(world.create_body(&PhysicsBodyDesc::new(
                BodyKind::Static,
                DVec3::new(3.0, 1.5, 0.0),
                ColliderShapeDesc::cuboid(Vec3::new(0.25, 1.5, 2.0)),
            ))?)
        } else {
            None
        };
        let character = world.create_character(DVec3::new(-1.2, 0.9, 0.0), 0.5, 0.4)?;
        let mut movement = CharacterMoveDesc::new(Vec3::new(dx, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT);
        movement.step_height = 0.45;
        let result = world.move_character(character, &movement)?;
        world.destroy_character(character)?;
        world.destroy_body(step)?;
        world.destroy_body(base)?;
        if let Some(wall) = wall {
            world.destroy_body(wall)?;
        }
        assert!(world.live_handle_counts().is_empty());
        Ok(result)
    }

    let prefix = run(2.2, false)?;
    let exit = run(4.5, false)?;
    eprintln!("finite step prefix={prefix:?}; terminal exit={exit:?}");
    assert!(prefix.position[0] > 0.5 && prefix.position[0] < 1.5);
    assert!((prefix.position[1] - 1.2).abs() < 1.0e-5);
    assert!(prefix.is_grounded());
    // No heightfield or other body exists, and the terminal capsule footprint
    // is strictly beyond both finite support slabs.
    assert!(exit.position[0] > 1.9);
    assert!((exit.applied_displacement[0] - 4.5).abs() < 1.0e-5);
    assert!(
        !exit.is_grounded(),
        "departed step must not report terminal support"
    );
    let side = run(4.5, true)?;
    eprintln!("terminal wall after departed step={side:?}");
    assert!(side.position[0] > 1.9 && side.position[0] < 2.75);
    assert!(side.is_hit_wall());
    assert!(!side.is_grounded());
    assert!((side.position[1] - 1.2).abs() < 1.0e-5);
    Ok(())
}

#[test]
fn character_terminal_support_preserves_solid_body_contacts_and_ignores_sensors() -> EngineResult<()>
{
    for kind in [BodyKind::Static, BodyKind::Kinematic, BodyKind::Dynamic] {
        for sensor in [false, true] {
            let mut world = BuiltinPhysicsWorld::new();
            let mut platform = PhysicsBodyDesc::new(
                kind,
                DVec3::new(0.0, -0.25, 0.0),
                ColliderShapeDesc::cuboid(Vec3::new(1.5, 0.25, 2.0)),
            );
            platform.is_sensor = u8::from(sensor);
            let body = world.create_body(&platform)?;
            let character = world.create_character(DVec3::new(0.0, 1.05, 0.0), 0.5, 0.4)?;
            let mut down =
                CharacterMoveDesc::new(Vec3::new(0.0, -0.2, 0.0), 0.5, 0.4, FIXED_STEP_DT);
            down.step_height = 0.45;
            let landing = world.move_character(character, &down)?;
            eprintln!("terminal solid support {kind:?} sensor={sensor}: {landing:?}");
            assert_eq!(landing.is_grounded(), !sensor);
            assert!(!landing.is_hit_wall());
            assert!((landing.position[1] - if sensor { 0.85 } else { 0.9 }).abs() < 1.0e-5);
            assert_eq!(landing.reserved, [0; 6]);
            world.destroy_character(character)?;
            world.destroy_body(body)?;
            assert!(world.live_handle_counts().is_empty());
        }
    }
    Ok(())
}

#[test]
fn terminal_support_does_not_survive_dynamic_platform_departure() -> EngineResult<()> {
    fn run(dx: f32) -> EngineResult<CharacterMoveResult> {
        let mut world = BuiltinPhysicsWorld::new();
        let platform = world.create_body(&PhysicsBodyDesc::new(
            BodyKind::Dynamic,
            DVec3::new(0.0, -0.25, 0.0),
            ColliderShapeDesc::cuboid(Vec3::new(1.5, 0.25, 2.0)),
        ))?;
        let character = world.create_character(DVec3::new(-1.0, 0.91, 0.0), 0.5, 0.4)?;
        let mut movement =
            CharacterMoveDesc::new(Vec3::new(dx, -0.3, 0.0), 0.5, 0.4, FIXED_STEP_DT);
        movement.step_height = 0.45;
        let result = world.move_character(character, &movement)?;
        world.destroy_character(character)?;
        world.destroy_body(platform)?;
        world.assert_no_leaks()?;
        Ok(result)
    }
    let prefix = run(1.0)?;
    let exit = run(3.5)?;
    eprintln!("dynamic platform prefix={prefix:?}; exit={exit:?}");
    assert!(prefix.is_grounded());
    assert!((prefix.position[1] - 0.9).abs() < 1.0e-5);
    assert!(exit.position[0] > 1.9);
    assert!((exit.position[1] - 0.9).abs() < 1.0e-5);
    assert!(!exit.is_grounded() && !exit.is_hit_wall());
    Ok(())
}

#[test]
fn terminal_support_preserves_walkable_slope_and_rejects_unsupported_pose() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    let hf = world.add_heightfield(
        &HeightfieldDesc::new(DVec3::ZERO, 2, 2, 4.0, 4.0),
        &[0.0, 2.0, 0.0, 2.0],
    )?;
    let ch = world.create_character(DVec3::new(1.5, 1.65, 2.0), 0.5, 0.4)?;
    let mut movement = CharacterMoveDesc::new(Vec3::new(0.2, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT);
    movement.max_slope_deg = 45.0;
    let result = world.move_character(ch, &movement)?;
    eprintln!("walkable slope support={result:?}");
    assert!(result.is_grounded() && !result.is_hit_wall());
    assert!((result.slope_deg - 0.5_f32.atan().to_degrees()).abs() < 1.0e-3);
    assert!(result.position[1] - 0.9 >= result.position[0] * 0.5 - 1.0e-6);
    world.set_character_position(ch, DVec3::new(5.0, 3.0, 2.0))?;
    let none = world.move_character(
        ch,
        &CharacterMoveDesc::new(Vec3::ZERO, 0.5, 0.4, FIXED_STEP_DT),
    )?;
    assert!(!none.is_grounded() && !none.is_hit_wall());
    assert_eq!(none.position, [5.0, 3.0, 2.0]);
    world.destroy_character(ch)?;
    world.remove_heightfield(hf)?;
    world.assert_no_leaks()?;
    Ok(())
}

#[test]
fn raycast_and_kinematic_target_update_work() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();

    let cap_desc = PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(0.0, 1.0, 5.0),
        ColliderShapeDesc::capsule(0.6, 0.35),
    );
    let cap = world.create_body(&cap_desc)?;

    let rot = Quat::from_rotation_y(core::f32::consts::FRAC_PI_4);
    let mut box_desc = PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(4.0, 1.0, 0.0),
        ColliderShapeDesc::cuboid(Vec3::new(0.5, 1.0, 0.5)),
    );
    box_desc.rotation = [rot.x, rot.y, rot.z, rot.w];
    let cube = world.create_body(&box_desc)?;

    let hit_cap = world.raycast(DVec3::new(0.0, 1.0, 0.0), Vec3::Z, 10.0)?;
    let Some(hit_cap) = hit_cap else {
        panic!("expected capsule ray hit");
    };
    assert_eq!(from_raw_handle(hit_cap.body), cap);
    assert!((hit_cap.distance - 4.65).abs() < 0.02);

    // Move kinematic capsule out of the ray path.
    world.set_kinematic_target(cap, DVec3::new(0.0, 1.0, 8.0), Quat::IDENTITY)?;
    let _ = world.step(FIXED_STEP_DT)?;
    let pose = world.get_body_pose(cap)?;
    assert!((pose.position[2] - 8.0).abs() < 1.0e-5);
    assert!(pose.linear_velocity[2] > 100.0);

    let miss = world.raycast(DVec3::new(0.0, 1.0, 0.0), Vec3::Z, 6.0)?;
    assert!(miss.is_none());

    let hit_cube = world.raycast(DVec3::new(0.0, 1.0, 0.0), Vec3::X, 10.0)?;
    let Some(hit_cube) = hit_cube else {
        panic!("expected rotated box ray hit");
    };
    assert_eq!(from_raw_handle(hit_cube.body), cube);
    // Corner of 0.5 half-extent box rotated 45 deg extends to sqrt(0.5) ~= 0.7071.
    let expected_dist = 4.0 - 0.5_f32 * core::f32::consts::SQRT_2;
    assert!((hit_cube.distance - expected_dist).abs() < 0.02);

    world.destroy_body(cap)?;
    world.destroy_body(cube)?;
    assert!(world.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn swept_weapon_query_prevents_tunneling_and_deduplicates_hits() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    let player = world.create_body(&PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(0.0, 1.0, 0.0),
        ColliderShapeDesc::capsule(0.6, 0.35),
    ))?;
    // Thin enemy capsule sitting directly inside the swept arc at +Z.
    let enemy = world.create_body(&PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(0.0, 1.0, 1.6),
        ColliderShapeDesc::capsule(0.6, 0.12),
    ))?;

    let mut query = SweptWeaponQuery::new(0.08, 12)?;

    // Wide horizontal swing from -X/+Z through +Z to +X/+Z across the enemy.
    let prev_base = DVec3::new(-0.2, 1.1, 0.5);
    let prev_tip = DVec3::new(-2.0, 1.1, 1.6);
    let curr_base = DVec3::new(0.2, 1.1, 0.5);
    let curr_tip = DVec3::new(2.0, 1.1, 1.6);

    let hits_first = query.sweep_blade_arc(
        &world,
        prev_base,
        prev_tip,
        curr_base,
        curr_tip,
        Some(player),
    )?;
    assert_eq!(hits_first.len(), 1);
    assert_eq!(from_raw_handle(hits_first[0].body), enemy);
    assert!(query.already_hit(enemy));
    assert!(!query.already_hit(player));
    assert_eq!(query.hit_count(), 1);

    // Repeating the swing without reset_swing yields zero duplicate hits.
    let hits_repeat = query.sweep_blade_arc(
        &world,
        prev_base,
        prev_tip,
        curr_base,
        curr_tip,
        Some(player),
    )?;
    assert!(hits_repeat.is_empty());

    // After reset_swing, a new swing hits the enemy once again.
    query.reset_swing();
    assert_eq!(query.hit_count(), 0);
    let hits_next = query.sweep_blade_arc(
        &world,
        prev_base,
        prev_tip,
        curr_base,
        curr_tip,
        Some(player),
    )?;
    assert_eq!(hits_next.len(), 1);
    assert_eq!(from_raw_handle(hits_next[0].body), enemy);

    world.destroy_body(player)?;
    world.destroy_body(enemy)?;
    assert!(world.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn dynamic_collision_and_sensor_behavior() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    let mut a_desc = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(-1.0, 0.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    );
    a_desc.use_gravity = 0;
    a_desc.linear_velocity = [2.0, 0.0, 0.0];
    a_desc.restitution = 0.8;

    let mut b_desc = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(1.0, 0.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    );
    b_desc.use_gravity = 0;
    b_desc.linear_velocity = [-2.0, 0.0, 0.0];
    b_desc.restitution = 0.8;

    let mut sensor_desc = PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(0.0, 0.0, 0.0),
        ColliderShapeDesc::sphere(1.0),
    );
    sensor_desc.is_sensor = 1;

    let a = world.create_body(&a_desc)?;
    let b = world.create_body(&b_desc)?;
    let sensor = world.create_body(&sensor_desc)?;

    for _ in 0..60 {
        let _ = world.step(FIXED_STEP_DT)?;
    }

    let pose_a = world.get_body_pose(a)?;
    let pose_b = world.get_body_pose(b)?;
    // After bouncing off each other (ignoring the sensor), velocities reverse.
    assert!(pose_a.linear_velocity[0] < 0.0);
    assert!(pose_b.linear_velocity[0] > 0.0);

    world.destroy_body(a)?;
    world.destroy_body(b)?;
    world.destroy_body(sensor)?;
    assert!(world.live_handle_counts().is_empty());
    Ok(())
}

proptest! {
    #[test]
    fn two_worlds_stay_bit_identical_under_fixed_60hz_steps(
        positions in prop::collection::vec((-10.0f64..10.0, 2.0f64..15.0, -10.0f64..10.0), 1..8),
        velocities in prop::collection::vec((-5.0f32..5.0, -5.0f32..5.0, -5.0f32..5.0), 1..8),
        ticks in 1usize..90,
    ) {
        let mut world_a = BuiltinPhysicsWorld::new();
        let mut world_b = BuiltinPhysicsWorld::new();

        let hf_desc = HeightfieldDesc::new(DVec3::new(-20.0, 0.0, -20.0), 5, 5, 10.0, 10.0);
        let heights = vec![0.0_f32; 25];
        let _ = world_a.add_heightfield(&hf_desc, &heights);
        let _ = world_b.add_heightfield(&hf_desc, &heights);

        let count = positions.len().min(velocities.len());
        let mut handles_a = Vec::with_capacity(count);
        let mut handles_b = Vec::with_capacity(count);

        for i in 0..count {
            let mut desc = PhysicsBodyDesc::new(
                BodyKind::Dynamic,
                DVec3::new(positions[i].0, positions[i].1, positions[i].2),
                ColliderShapeDesc::sphere(0.45),
            );
            desc.linear_velocity = [velocities[i].0, velocities[i].1, velocities[i].2];
            desc.restitution = 0.3;
            let Ok(ha) = world_a.create_body(&desc) else {
                prop_assert!(false, "world_a create_body failed");
                unreachable!();
            };
            let Ok(hb) = world_b.create_body(&desc) else {
                prop_assert!(false, "world_b create_body failed");
                unreachable!();
            };
            handles_a.push(ha);
            handles_b.push(hb);
        }

        for _ in 0..ticks {
            let sa = world_a.step(FIXED_STEP_DT);
            let sb = world_b.step(FIXED_STEP_DT);
            prop_assert_eq!(sa, sb);
        }

        for (ha, hb) in handles_a.into_iter().zip(handles_b.into_iter()) {
            let Ok(pa) = world_a.get_body_pose(ha) else {
                prop_assert!(false, "world_a get_body_pose failed");
                unreachable!();
            };
            let Ok(pb) = world_b.get_body_pose(hb) else {
                prop_assert!(false, "world_b get_body_pose failed");
                unreachable!();
            };
            for k in 0..3 {
                prop_assert_eq!(pa.position[k].to_bits(), pb.position[k].to_bits());
                prop_assert_eq!(
                    pa.linear_velocity[k].to_bits(),
                    pb.linear_velocity[k].to_bits()
                );
            }
            for k in 0..4 {
                prop_assert_eq!(pa.rotation[k].to_bits(), pb.rotation[k].to_bits());
            }
            prop_assert_eq!(pa.grounded, pb.grounded);
        }
    }

    #[test]
    fn random_lifecycle_tears_down_with_zero_leaks(
        ops in prop::collection::vec(0u8..4, 1..64),
    ) {
        let mut world = BuiltinPhysicsWorld::new();
        let mut bodies = Vec::new();
        let mut chars = Vec::new();
        let mut hfs = Vec::new();

        for op in ops {
            match op {
                0 => {
                    let desc = PhysicsBodyDesc::new(
                        BodyKind::Dynamic,
                        DVec3::new(0.0, 2.0, 0.0),
                        ColliderShapeDesc::sphere(0.5),
                    );
                    if let Ok(h) = world.create_body(&desc) {
                        bodies.push(h);
                    }
                }
                1 => {
                    if let Ok(c) = world.create_character(DVec3::new(0.0, 1.0, 0.0), 0.5, 0.3) {
                        chars.push(c);
                    }
                }
                2 => {
                    let desc = HeightfieldDesc::new(DVec3::ZERO, 2, 2, 2.0, 2.0);
                    if let Ok(h) = world.add_heightfield(&desc, &[0.0, 0.0, 0.0, 0.0]) {
                        hfs.push(h);
                    }
                }
                _ => {
                    if let Some(h) = bodies.pop() {
                        let _ = world.destroy_body(h);
                    } else if let Some(c) = chars.pop() {
                        let _ = world.destroy_character(c);
                    } else if let Some(hf) = hfs.pop() {
                        let _ = world.remove_heightfield(hf);
                    }
                }
            }
        }

        for h in bodies {
            prop_assert!(world.destroy_body(h).is_ok());
        }
        for c in chars {
            prop_assert!(world.destroy_character(c).is_ok());
        }
        for hf in hfs {
            prop_assert!(world.remove_heightfield(hf).is_ok());
        }
        prop_assert_eq!(world.body_count(), 0);
        prop_assert!(world.live_handle_counts().is_empty());
    }
}

#[test]
fn move_character_blocks_fast_vertical_drop_and_long_horizontal_dash() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();

    // Thin floor slab at y = 0.0 (thickness 0.1m, top surface at y = 0.05).
    let floor_desc = PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(0.0, 0.0, 0.0),
        ColliderShapeDesc::cuboid(Vec3::new(10.0, 0.05, 10.0)),
    );
    let _floor = world.create_body(&floor_desc)?;

    // Thin vertical wall at x = 2.0 (thickness 0.1m, front face at x = 1.95).
    let wall_desc = PhysicsBodyDesc::new(
        BodyKind::Static,
        DVec3::new(2.0, 2.0, 0.0),
        ColliderShapeDesc::cuboid(Vec3::new(0.05, 4.0, 10.0)),
    );
    let _wall = world.create_body(&wall_desc)?;

    // Fast vertical drop must land on top of the thin floor without tunneling.
    let drop_char = world.create_character(DVec3::new(0.0, 5.0, 0.0), 0.5, 0.4)?;
    let drop_res = world.move_character(
        drop_char,
        &CharacterMoveDesc::new(Vec3::new(0.0, -20.0, 0.0), 0.5, 0.4, FIXED_STEP_DT),
    )?;
    assert_eq!(drop_res.grounded, 1);
    let foot_y = drop_res.position[1] - 0.9;
    assert!(
        foot_y >= 0.05 - 1e-3,
        "character tunneled through thin floor slab: foot_y={foot_y}"
    );

    // Large horizontal dash (> 64 * 0.5 * radius = 12.8m) must stop before thin wall.
    let dash_char = world.create_character(DVec3::new(-5.0, 1.0, 0.0), 0.5, 0.4)?;
    let dash_res = world.move_character(
        dash_char,
        &CharacterMoveDesc::new(Vec3::new(25.0, 0.0, 0.0), 0.5, 0.4, FIXED_STEP_DT),
    )?;
    assert_eq!(dash_res.hit_wall, 1);
    assert!(
        dash_res.position[0] < 1.95,
        "character tunneled through thin wall: x={}",
        dash_res.position[0]
    );
    Ok(())
}

#[test]
fn deterministic_fixed_ticks_character_accessors_and_leak_report() -> EngineResult<()> {
    let mut world_a = BuiltinPhysicsWorld::new();
    let mut world_b = BuiltinPhysicsWorld::new();

    let body_desc = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(0.0, 10.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    );
    let ba = world_a.create_body(&body_desc)?;
    let bb = world_b.create_body(&body_desc)?;
    assert_eq!(world_a.step_fixed_ticks(120)?, 120);
    assert_eq!(world_b.step_fixed_ticks(120)?, 120);
    assert_eq!(world_a.total_steps(), 120);
    assert_eq!(world_a.get_body_pose(ba)?, world_b.get_body_pose(bb)?);

    let ch = world_a.create_character(DVec3::new(1.0, 2.0, 3.0), 0.5, 0.35)?;
    assert_eq!(world_a.character_position(ch)?, DVec3::new(1.0, 2.0, 3.0));
    world_a.set_character_position(ch, DVec3::new(4.0, 5.0, 6.0))?;
    assert_eq!(world_a.character_position(ch)?, DVec3::new(4.0, 5.0, 6.0));
    assert!(matches!(
        world_a.set_character_position(ch, DVec3::new(f64::NAN, 0.0, 0.0)),
        Err(EngineError::InvalidArgument(_))
    ));

    world_a.destroy_character(ch)?;
    world_a.destroy_body(ba)?;
    // Double-destroy increments invalid_handle_errors cleanly.
    assert!(matches!(
        world_a.destroy_body(ba),
        Err(EngineError::NotFound(_))
    ));
    let report = world_a.leak_report();
    assert!(report.is_clean());
    assert_eq!(report.allocations, 2);
    assert_eq!(report.deallocations, 2);
    assert_eq!(report.invalid_handle_errors, 1);
    world_a.assert_no_leaks()?;
    Ok(())
}

#[test]
fn triangle_plane_heightfield_and_unconditional_anti_sink_recovery() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    // 2x2 cell (`[0..4] x [0..4]`) with saddle heights h00=0, h10=2, h01=0, h11=6.
    // Diagonal `(00, 01, 11)` vs `(00, 11, 10)`:
    // - At `(x=1, z=3)` (`tx=0.25, tz=0.75`, `tx <= tz`): y = 0 + 0*0.75 + 6*0.25 = 1.50
    // - At `(x=3, z=1)` (`tx=0.75, tz=0.25`, `tx > tz`):  y = 0 + 2*0.75 + 4*0.25 = 2.50
    let desc = HeightfieldDesc::new(DVec3::ZERO, 2, 2, 4.0, 4.0);
    let heights = [0.0_f32, 2.0, 0.0, 6.0];
    let hf = world.add_heightfield(&desc, &heights)?;

    // Start character buried 3.0 m beneath the surface; move_character MUST recover cleanly.
    let buried = world.create_character(DVec3::new(1.0, -2.1, 3.0), 0.5, 0.4)?;
    let res = world.move_character(
        buried,
        &CharacterMoveDesc::new(Vec3::ZERO, 0.5, 0.4, FIXED_STEP_DT),
    )?;
    let foot_y = res.position[1] - 0.9;
    assert!(
        foot_y >= 1.50 - 1.0e-3,
        "character stayed buried below triangle plane (expected >= 1.50, got {foot_y})"
    );

    // Move across the quad diagonal into the `(00, 11, 10)` triangle via trait method teleport.
    PhysicsBackend::set_character_position(&mut world, buried, DVec3::new(3.0, -1.0, 1.0))?;
    let res_b = world.move_character(
        buried,
        &CharacterMoveDesc::new(Vec3::ZERO, 0.5, 0.4, FIXED_STEP_DT),
    )?;
    let foot_b = res_b.position[1] - 0.9;
    assert!(
        foot_b >= 2.50 - 1.0e-3,
        "character stayed buried below second triangle (expected >= 2.50, got {foot_b})"
    );

    world.destroy_character(buried)?;
    world.remove_heightfield(hf)?;
    world.assert_no_leaks()?;
    Ok(())
}

#[test]
fn oblique_cliff_slides_along_contour_without_sinking() -> EngineResult<()> {
    let mut world = BuiltinPhysicsWorld::new();
    // Steep rise along +X (5 m per 1 m cell = ~78.7 deg slope), flat along Z.
    let desc = HeightfieldDesc::new(DVec3::ZERO, 3, 3, 1.0, 2.0);
    let heights = [0.0_f32, 5.0, 10.0, 0.0, 5.0, 10.0, 0.0, 5.0, 10.0];
    let hf = world.add_heightfield(&desc, &heights)?;
    let ch = world.create_character(DVec3::new(0.15, 0.9, 1.0), 0.5, 0.4)?;

    let mut mv = CharacterMoveDesc::new(Vec3::new(0.8, 0.0, 0.6), 0.5, 0.4, FIXED_STEP_DT);
    mv.max_slope_deg = 45.0;
    let res = world.move_character(ch, &mv)?;
    assert!(res.is_hit_wall());
    assert!(
        res.position[2] > 1.05,
        "expected oblique push to slide along Z contour, got z={}",
        res.position[2]
    );
    assert!(res.position[1] >= 0.9 - 1.0e-3);

    world.destroy_character(ch)?;
    world.remove_heightfield(hf)?;
    Ok(())
}

#[cfg(feature = "rapier-backend")]
#[test]
fn rapier_heightfield_axis_parity_and_anti_sink() -> EngineResult<()> {
    let mut rapier = pp_physics::RapierPhysicsBackend::new();
    let mut builtin = BuiltinPhysicsWorld::new();
    // Linear slope purely along +X (`h(row=z, col=x) = col * 2.0`).
    let desc = HeightfieldDesc::new(DVec3::ZERO, 5, 5, 2.0, 2.0);
    let mut heights = Vec::with_capacity(25);
    for _r in 0..5 {
        for c in 0..5 {
            heights.push(c as f32 * 2.0);
        }
    }
    let _rhf = rapier.add_heightfield(&desc, &heights)?;
    let _bhf = builtin.add_heightfield(&desc, &heights)?;

    // Check raycast at `(x=6.0, z=2.0)` -> expected ground y = 6.0 in BOTH backends!
    let r_hit = rapier.raycast(DVec3::new(6.0, 20.0, 2.0), Vec3::NEG_Y, 40.0)?;
    let b_hit = builtin.raycast(DVec3::new(6.0, 20.0, 2.0), Vec3::NEG_Y, 40.0)?;
    let (Some(rh), Some(bh)) = (r_hit, b_hit) else {
        panic!("expected heightfield ray hit in both backends: rapier={r_hit:?} builtin={b_hit:?}");
    };
    assert!(
        (rh.point[1] - bh.point[1]).abs() < 0.05,
        "Rapier/Builtin heightfield axis mismatch at (6,2): rapier_y={} builtin_y={}",
        rh.point[1],
        bh.point[1]
    );

    // Embedded character must recover onto surface in Rapier too.
    let ch = rapier.create_character(DVec3::new(4.0, 1.0, 4.0), 0.5, 0.4)?;
    let res = rapier.move_character(
        ch,
        &CharacterMoveDesc::new(Vec3::ZERO, 0.5, 0.4, FIXED_STEP_DT),
    )?;
    assert!(
        res.position[1] - 0.9 >= 3.95,
        "rapier character stayed embedded: foot_y={}",
        res.position[1] - 0.9
    );
    Ok(())
}

/// Actual neutral utility-box fixed-step control. Corner interval projections
/// independently establish separation; both poses are observed before any
/// assertion can hide a second fixture's result.
#[test]
fn oriented_utility_boxes_do_not_resolve_separated_bounds() -> EngineResult<()> {
    use pp_base::DQuat;
    let angle = std::f32::consts::FRAC_PI_4;
    let yaw = Quat::from_rotation_y(angle);
    let cross =
        Quat::from_rotation_z(angle) * Quat::from_rotation_y(angle) * Quat::from_rotation_x(angle);
    let promoted = |q: [f32; 4]| {
        DQuat::from_xyzw(
            f64::from(q[0]),
            f64::from(q[1]),
            f64::from(q[2]),
            f64::from(q[3]),
        )
        .normalize()
    };
    let short = promoted(yaw.normalize().to_array()) * DVec3::Z;
    let cases = [
        (
            "parallel-short-gap",
            Vec3::new(2., 0.5, 0.2),
            yaw,
            yaw,
            short * 0.6,
            false,
        ),
        (
            "cross-axis-gap",
            Vec3::new(2., 0.4, 0.3),
            Quat::IDENTITY,
            cross,
            DVec3::new(-1.5, -0.5, -1.75),
            false,
        ),
        (
            "aligned-touch",
            Vec3::new(2., 0.5, 0.25),
            Quat::IDENTITY,
            Quat::IDENTITY,
            DVec3::new(0., 0., 0.5),
            false,
        ),
        (
            "aligned-positive",
            Vec3::new(2., 0.5, 0.25),
            Quat::IDENTITY,
            Quat::IDENTITY,
            DVec3::new(0., 0., 0.375),
            false,
        ),
        (
            "sensor-positive",
            Vec3::new(2., 0.5, 0.25),
            Quat::IDENTITY,
            Quat::IDENTITY,
            DVec3::new(0., 0., 0.375),
            true,
        ),
    ];
    let mut results = Vec::new();
    for (name, half, qa, qb, delta, sensor) in cases {
        let mut world = BuiltinPhysicsWorld::with_gravity(Vec3::ZERO)?;
        let origin = DVec3::new(0., 10., 0.);
        let mut a = PhysicsBodyDesc::new(BodyKind::Static, origin, ColliderShapeDesc::cuboid(half));
        a.rotation = qa.to_array();
        a.is_sensor = u8::from(sensor);
        let mut b = PhysicsBodyDesc::new(
            BodyKind::Dynamic,
            origin + delta,
            ColliderShapeDesc::cuboid(half),
        );
        b.rotation = qb.to_array();
        b.use_gravity = 0;
        b.linear_damping = 0.;
        let ha = world.create_body(&a)?;
        let hb = world.create_body(&b)?;
        let before_a = world.get_body_pose(ha)?;
        let before_b = world.get_body_pose(hb)?;
        let qa = promoted(before_a.rotation);
        let qb = promoted(before_b.rotation);
        let axes = [DVec3::X, DVec3::Y, DVec3::Z];
        let aa = axes.map(|axis| qa * axis);
        let bb = axes.map(|axis| qb * axis);
        let delta = before_b.position_dvec3() - before_a.position_dvec3();
        let corners = |q: DQuat, center: DVec3| {
            std::array::from_fn::<_, 8, _>(|i| {
                let p = DVec3::new(
                    f64::from(half.x) * if i & 1 == 0 { -1. } else { 1. },
                    f64::from(half.y) * if i & 2 == 0 { -1. } else { 1. },
                    f64::from(half.z) * if i & 4 == 0 { -1. } else { 1. },
                );
                center + q * p
            })
        };
        let ac = corners(qa, DVec3::ZERO);
        let bc = corners(qb, delta);
        let gap = |axis: DVec3| {
            let interval = |corners: &[DVec3; 8]| {
                corners
                    .iter()
                    .map(|p| p.dot(axis))
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                        (lo.min(p), hi.max(p))
                    })
            };
            let (al, ah) = interval(&ac);
            let (bl, bh) = interval(&bc);
            (bl - ah).max(al - bh)
        };
        let face = [
            gap(aa[0]),
            gap(aa[1]),
            gap(aa[2]),
            gap(bb[0]),
            gap(bb[1]),
            gap(bb[2]),
        ];
        let cross_gap = if name == "cross-axis-gap" {
            gap(aa[0].cross(bb[0]).normalize())
        } else {
            0.
        };
        assert_eq!(world.step(FIXED_STEP_DT)?, 1);
        let after_a = world.get_body_pose(ha)?;
        let after_b = world.get_body_pose(hb)?;
        eprintln!(
            "actual utility boxes {name}: faces={face:?} cross={cross_gap:.12} before A={before_a:?} B={before_b:?} after A={after_a:?} B={after_b:?} correction={:?}",
            after_b.position_dvec3() - before_b.position_dvec3()
        );
        world.destroy_body(ha)?;
        world.destroy_body(hb)?;
        assert!(world.live_handle_counts().is_empty());
        results.push((name, face, cross_gap, before_a, before_b, after_a, after_b));
    }
    let (_, face, _, _, _, _, _) = results[0];
    assert!((face[2] - 0.2).abs() < 1e-6);
    let (_, face, cross_gap, _, _, _, _) = results[1];
    assert!(face.iter().all(|v| *v < 0.0));
    assert!((cross_gap - 0.473837530939).abs() < 1e-6);
    for (name, _, _, a, b, aa, bb) in &results {
        assert_eq!(a, aa, "static utility pose {name}");
        assert_eq!(bb.linear_velocity, [0.; 3]);
        assert_eq!(bb.rotation, b.rotation);
        if *name == "aligned-positive" {
            assert_eq!(
                bb.position_dvec3() - b.position_dvec3(),
                DVec3::new(0., 0., 0.125)
            );
            assert_eq!(bb.grounded, 0);
        } else if *name == "aligned-touch" || *name == "sensor-positive" {
            assert_eq!(b, bb, "existing positive/touch control {name}");
        }
    }
    // Both separated fixtures must have no correction, velocity or grounded
    // change, despite overlapping enclosing world bounds.
    for (name, _, _, _, b, _, bb) in &results[..2] {
        assert_eq!(
            b, bb,
            "separated oriented utility boxes must not contact: {name}"
        );
    }
    Ok(())
}

#[test]
fn oriented_utility_box_overlap_preserves_linear_mass_response() -> EngineResult<()> {
    use pp_base::DQuat;
    let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4);
    let [x, y, z, w] = q.normalize().to_array().map(f64::from);
    let short = DQuat::from_xyzw(x, y, z, w).normalize() * DVec3::Z;
    let half = Vec3::new(2., 0.5, 0.2);
    let origin = DVec3::new(100_000., 15., -100_000.);
    let support = f64::from(half.z) * 2.;
    let mut actual = Vec::new();
    for reversed in [false, true] {
        let mut world = BuiltinPhysicsWorld::with_gravity(Vec3::ZERO)?;
        let mut a = PhysicsBodyDesc::new(BodyKind::Static, origin, ColliderShapeDesc::cuboid(half));
        let mut b = PhysicsBodyDesc::new(
            BodyKind::Dynamic,
            origin + short * 0.3,
            ColliderShapeDesc::cuboid(half),
        );
        a.rotation = q.to_array();
        b.rotation = q.to_array();
        b.use_gravity = 0;
        b.linear_damping = 0.;
        let (ha, hb) = if reversed {
            let hb = world.create_body(&b)?;
            let ha = world.create_body(&a)?;
            (ha, hb)
        } else {
            (world.create_body(&a)?, world.create_body(&b)?)
        };
        let before_a = world.get_body_pose(ha)?;
        let before_b = world.get_body_pose(hb)?;
        assert_eq!(world.step(FIXED_STEP_DT)?, 1);
        let after_a = world.get_body_pose(ha)?;
        let after_b = world.get_body_pose(hb)?;
        let correction = after_b.position_dvec3() - before_b.position_dvec3();
        assert_eq!(after_a, before_a);
        assert_eq!(after_b.linear_velocity, [0.; 3]);
        assert_eq!(after_b.rotation, before_b.rotation);
        assert_eq!(after_b.grounded, 0);
        assert!((correction - short * (support - 0.3)).length() < 1e-6);
        eprintln!(
            "actual rotated utility overlap reversed={reversed} correction={correction:?} norm={:.12}",
            correction.length()
        );
        actual.push((after_a, after_b));
        world.destroy_body(ha)?;
        world.destroy_body(hb)?;
        assert!(world.live_handle_counts().is_empty());
    }
    assert_eq!(actual[0], actual[1]);

    // Positive moving equal-orientation boxes, different masses, existing
    // single linear impulse and inverse-mass position correction only.
    let mut world = BuiltinPhysicsWorld::with_gravity(Vec3::ZERO)?;
    let mut a = PhysicsBodyDesc::new(BodyKind::Dynamic, origin, ColliderShapeDesc::cuboid(half));
    let mut b = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        origin + short * 0.3,
        ColliderShapeDesc::cuboid(half),
    );
    a.rotation = q.to_array();
    b.rotation = q.to_array();
    a.mass = 1.;
    b.mass = 3.;
    a.linear_velocity = (short * 0.25).as_vec3().to_array();
    b.linear_velocity = (short * -0.5).as_vec3().to_array();
    for desc in [&mut a, &mut b] {
        desc.use_gravity = 0;
        desc.linear_damping = 0.;
        desc.friction = 0.;
        desc.restitution = 0.;
    }
    let ha = world.create_body(&a)?;
    let hb = world.create_body(&b)?;
    let before_a = world.get_body_pose(ha)?;
    let before_b = world.get_body_pose(hb)?;
    let va = Vec3::from_array(before_a.linear_velocity).as_dvec3();
    let vb = Vec3::from_array(before_b.linear_velocity).as_dvec3();
    let dt = 1. / 60.;
    let integrated_a = before_a.position_dvec3() + va * dt;
    let integrated_b = before_b.position_dvec3() + vb * dt;
    let depth = support - (integrated_b - integrated_a).dot(short);
    assert_eq!(world.step(FIXED_STEP_DT)?, 1);
    let aa = world.get_body_pose(ha)?;
    let bb = world.get_body_pose(hb)?;
    let ca = aa.position_dvec3() - integrated_a;
    let cb = bb.position_dvec3() - integrated_b;
    let final_a = Vec3::from_array(aa.linear_velocity).as_dvec3();
    let final_b = Vec3::from_array(bb.linear_velocity).as_dvec3();
    let momentum = va + vb * 3.;
    let final_momentum = final_a + final_b * 3.;
    assert!((ca + short * depth * 0.75).length() < 1e-6);
    assert!((cb - short * depth * 0.25).length() < 1e-6);
    assert!((final_momentum - momentum).length() < 1e-6);
    assert!((final_a - final_b).length() < 1e-6);
    assert_eq!(aa.rotation, before_a.rotation);
    assert_eq!(bb.rotation, before_b.rotation);
    assert_eq!(aa.grounded, 0);
    assert_eq!(bb.grounded, 0);
    eprintln!(
        "actual moving utility boxes depth={depth:.12} mass-weighted correction A={ca:?} B={cb:?} shared velocities={final_a:?}/{final_b:?} momentum error={:.12}",
        (final_momentum - momentum).length()
    );
    world.destroy_body(ha)?;
    world.destroy_body(hb)?;
    assert!(world.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn oriented_utility_box_repeat_and_descriptor_controls() -> EngineResult<()> {
    let mut hashes = Vec::new();
    for _ in 0..2 {
        let mut world = BuiltinPhysicsWorld::with_gravity(Vec3::ZERO)?;
        let half = Vec3::new(1.5, 0.4, 0.25);
        let q = Quat::from_rotation_y(0.7);
        for rotation in [[0.; 4], [f32::NAN, 0., 0., 1.]] {
            let mut invalid = PhysicsBodyDesc::new(
                BodyKind::Dynamic,
                DVec3::ZERO,
                ColliderShapeDesc::cuboid(half),
            );
            invalid.rotation = rotation;
            assert!(world.create_body(&invalid).is_err());
        }
        for h in [
            Vec3::new(0., 0.4, 0.25),
            Vec3::new(-1., 0.4, 0.25),
            Vec3::new(f32::INFINITY, 0.4, 0.25),
        ] {
            let invalid =
                PhysicsBodyDesc::new(BodyKind::Dynamic, DVec3::ZERO, ColliderShapeDesc::cuboid(h));
            assert!(world.create_body(&invalid).is_err());
        }
        assert!(world.live_handle_counts().is_empty());
        let mut a = PhysicsBodyDesc::new(
            BodyKind::Dynamic,
            DVec3::new(0., 10., 0.),
            ColliderShapeDesc::cuboid(half),
        );
        let mut b = PhysicsBodyDesc::new(
            BodyKind::Dynamic,
            DVec3::new(0.2, 10., 0.25),
            ColliderShapeDesc::cuboid(half),
        );
        a.rotation = q.to_array();
        b.rotation = Quat::from_rotation_y(0.9).to_array();
        a.linear_velocity = [0.2, 0., 0.1];
        b.linear_velocity = [-0.5, 0., -0.2];
        a.mass = 1.5;
        b.mass = 2.5;
        let ha = world.create_body(&a)?;
        let hb = world.create_body(&b)?;
        let mut hash = 0xcbf29ce484222325_u64;
        let mut feed = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        for _ in 0..60 {
            assert_eq!(world.step(FIXED_STEP_DT)?, 1);
            for handle in [ha, hb] {
                let pose = world.get_body_pose(handle)?;
                assert!(pose.position.iter().all(|v| v.is_finite()));
                assert!(pose.linear_velocity.iter().all(|v| v.is_finite()));
                for v in pose.position {
                    feed(&v.to_bits().to_le_bytes());
                }
                for v in pose.rotation.into_iter().chain(pose.linear_velocity) {
                    feed(&v.to_bits().to_le_bytes());
                }
                feed(&[pose.grounded]);
            }
        }
        hashes.push(hash);
        world.destroy_body(ha)?;
        world.destroy_body(hb)?;
        assert!(world.live_handle_counts().is_empty());
    }
    assert_eq!(hashes[0], hashes[1]);
    eprintln!(
        "actual repeated oriented utility-box fixed-step raw pose FNV={:016x} (2 worlds, 60 ticks, 2 bodies; same backend/build only)",
        hashes[0]
    );
    Ok(())
}

#[test]
fn oriented_utility_fractional_aligned_boundary_uses_exact_promoted_extents() -> EngineResult<()> {
    let ha = Vec3::new(0.1, 1., 1.);
    let hb = Vec3::new(0.2, 1., 1.);
    // Explicit intervals [-ha.x,+ha.x] and [d-hb.x,d+hb.x].
    // The authored values are f32; their exact f64 promotion is the reference.
    let exact = f64::from(ha.x) + f64::from(hb.x);
    let rounded = f64::from(ha.x + hb.x);
    assert!(rounded > exact);
    let mut rows = Vec::new();
    for (name, d) in [
        ("fractional-gap", 0.300000008_f64),
        ("fractional-touch", exact),
        ("fractional-positive", exact - 2_f64.powi(-28)),
        ("rounded-far-gap", rounded + 2_f64.powi(-28)),
    ] {
        let mut world = BuiltinPhysicsWorld::with_gravity(Vec3::ZERO)?;
        let a = PhysicsBodyDesc::new(
            BodyKind::Static,
            DVec3::new(0., 10., 0.),
            ColliderShapeDesc::cuboid(ha),
        );
        let mut b = PhysicsBodyDesc::new(
            BodyKind::Dynamic,
            DVec3::new(d, 10., 0.),
            ColliderShapeDesc::cuboid(hb),
        );
        b.use_gravity = 0;
        b.linear_damping = 0.;
        let ha = world.create_body(&a)?;
        let hb = world.create_body(&b)?;
        let before_a = world.get_body_pose(ha)?;
        let before_b = world.get_body_pose(hb)?;
        assert_eq!(world.step(FIXED_STEP_DT)?, 1);
        let after_a = world.get_body_pose(ha)?;
        let after_b = world.get_body_pose(hb)?;
        let gap = (d - f64::from(0.2_f32)) - f64::from(0.1_f32);
        eprintln!(
            "actual fractional aligned {name}: exact_sum={exact:.17} rounded_sum={rounded:.17} interval_gap={gap:.17} old_rounded_depth={:.17} before={before_b:?} after={after_b:?} correction={:.17}",
            rounded - d,
            after_b.position[0] - before_b.position[0]
        );
        assert_eq!(before_a, after_a);
        assert_eq!(before_b.rotation, after_b.rotation);
        assert_eq!(before_b.linear_velocity, after_b.linear_velocity);
        assert_eq!(before_b.grounded, after_b.grounded);
        rows.push((name, gap, before_b, after_b));
        world.destroy_body(ha)?;
        world.destroy_body(hb)?;
        assert!(world.live_handle_counts().is_empty());
    }
    assert!(rows[0].1 > 0. && rows[0].1 < rounded - exact);
    assert_eq!(rows[1].1, 0.);
    assert!(rows[2].1 < 0.);
    for (name, gap, before, after) in rows {
        if gap >= 0. {
            assert_eq!(
                before, after,
                "exact aligned interval has no penetration: {name}"
            );
        } else {
            let expected = f64::from((-gap) as f32);
            assert_eq!(after.position[0], before.position[0] + expected);
            assert_eq!(after.position[1..], before.position[1..]);
        }
    }
    Ok(())
}
