//! Comprehensive unit, property-based, hierarchy, and 100k-entity tests for `pp-ecs`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use pp_ecs::{
    CommandBuffer, DQuat, DVec3, EngineError, EntityId, GlobalTransform, LocalTransform, Parent,
    Vec3, World, WorldTransform, propagate_transforms,
};
use proptest::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Position {
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Velocity {
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Label(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Health(i32);

#[test]
fn spawn_despawn_and_aba_handle_reuse() {
    let mut world = World::new();
    assert!(world.is_empty());

    let e1 = world.spawn().unwrap();
    assert!(world.is_alive(e1));
    assert_eq!(world.len(), 1);
    world.insert(e1, Health(100)).unwrap();
    assert_eq!(world.get::<Health>(e1), Some(&Health(100)));

    assert!(world.despawn(e1).unwrap());
    assert!(!world.is_alive(e1));
    assert!(world.is_empty());
    assert_eq!(world.get::<Health>(e1), None);
    assert_eq!(world.get_mut::<Health>(e1), None);
    assert!(!world.has::<Health>(e1));
    assert!(!world.despawn(e1).unwrap());
    assert!(matches!(
        world.insert(e1, Health(50)),
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        world.remove::<Health>(e1),
        Err(EngineError::NotFound(_))
    ));

    let e2 = world.spawn().unwrap();
    assert_eq!(e1.index(), e2.index());
    assert_ne!(e1.generation(), e2.generation());
    assert!(!world.is_alive(e1));
    assert!(world.is_alive(e2));
    assert_eq!(world.get::<Health>(e1), None);
    assert_eq!(world.get::<Health>(e2), None);
    assert_eq!(world.entity_meta(e2).unwrap().generation(), e2.generation());
}

#[test]
fn archetype_migration_preserves_components_and_ticks() {
    let mut world = World::new();
    let e1 = world.spawn().unwrap();
    let e2 = world.spawn().unwrap();
    let e3 = world.spawn().unwrap();

    world
        .insert(
            e1,
            Position {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
        )
        .unwrap();
    world
        .insert(
            e2,
            Position {
                x: 4.0,
                y: 5.0,
                z: 6.0,
            },
        )
        .unwrap();
    world
        .insert(
            e3,
            Position {
                x: 7.0,
                y: 8.0,
                z: 9.0,
            },
        )
        .unwrap();

    let added_tick = world.current_tick();
    assert_eq!(
        world.component_ticks::<Position>(e1),
        Some((added_tick, added_tick))
    );

    world.advance_tick();
    // Migrating e1 (row 0) swaps e3 into row 0; e3 must remain intact and queryable.
    assert_eq!(
        world
            .insert(
                e1,
                Velocity {
                    x: 10.0,
                    y: 0.0,
                    z: 0.0
                }
            )
            .unwrap(),
        None
    );
    assert_eq!(
        world.get::<Position>(e1),
        Some(&Position {
            x: 1.0,
            y: 2.0,
            z: 3.0
        })
    );
    assert_eq!(
        world.get::<Position>(e2),
        Some(&Position {
            x: 4.0,
            y: 5.0,
            z: 6.0
        })
    );
    assert_eq!(
        world.get::<Position>(e3),
        Some(&Position {
            x: 7.0,
            y: 8.0,
            z: 9.0
        })
    );
    assert_eq!(
        world.component_ticks::<Position>(e1),
        Some((added_tick, added_tick))
    );
    assert_eq!(world.component_ticks::<Velocity>(e1), Some((2, 2)));

    let arch_count_after_add = world.archetype_count();
    world.advance_tick();
    let removed = world.remove::<Velocity>(e1).unwrap();
    assert_eq!(
        removed,
        Some(Velocity {
            x: 10.0,
            y: 0.0,
            z: 0.0
        })
    );
    assert!(!world.has::<Velocity>(e1));
    assert_eq!(
        world.get::<Position>(e1),
        Some(&Position {
            x: 1.0,
            y: 2.0,
            z: 3.0
        })
    );
    assert_eq!(world.archetype_count(), arch_count_after_add);

    // Replacing an existing component keeps added_tick and bumps changed_tick.
    let old = world
        .insert(
            e1,
            Position {
                x: 11.0,
                y: 12.0,
                z: 13.0,
            },
        )
        .unwrap();
    assert_eq!(
        old,
        Some(Position {
            x: 1.0,
            y: 2.0,
            z: 3.0
        })
    );
    assert_eq!(world.component_ticks::<Position>(e1), Some((added_tick, 3)));

    let all: HashSet<EntityId> = world.iter_entities().collect();
    assert_eq!(all, HashSet::from([e1, e2, e3]));
}

#[test]
fn change_ticks_and_pair_queries() {
    let mut world = World::new();
    let e1 = world.spawn().unwrap();
    let e2 = world.spawn().unwrap();

    world
        .insert(
            e1,
            Position {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
        )
        .unwrap();
    world
        .insert(
            e1,
            Velocity {
                x: 2.0,
                y: 3.0,
                z: 4.0,
            },
        )
        .unwrap();
    world
        .insert(
            e2,
            Position {
                x: 5.0,
                y: 0.0,
                z: 0.0,
            },
        )
        .unwrap();

    world.advance_tick();
    if let Some(p) = world.get_mut::<Position>(e2) {
        p.y = 9.0;
    }
    assert_eq!(world.component_ticks::<Position>(e1), Some((1, 1)));
    assert_eq!(world.component_ticks::<Position>(e2), Some((1, 2)));

    let pairs: Vec<_> = world.query_pair::<Position, Velocity>().collect();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].0, e1);

    // Same-type mutable pair query must fail safely.
    let err = world.query_pair_mut::<Position, Position>().err();
    assert!(matches!(err, Some(EngineError::InvalidArgument(_))));

    world.advance_tick();
    for (_, pos, vel) in world.query_pair_mut::<Position, Velocity>().unwrap() {
        pos.x += vel.x;
        pos.y += vel.y;
        pos.z += vel.z;
    }
    assert_eq!(
        world.get::<Position>(e1),
        Some(&Position {
            x: 3.0,
            y: 3.0,
            z: 4.0
        })
    );
    assert_eq!(world.component_ticks::<Position>(e1), Some((1, 3)));
    assert_eq!(world.component_ticks::<Velocity>(e1), Some((1, 3)));
    // e2 did not match the pair query, so its changed_tick stays 2.
    assert_eq!(world.component_ticks::<Position>(e2), Some((1, 2)));

    world.advance_tick();
    for (_, pos) in world.query_mut::<Position>() {
        pos.z += 1.0;
    }
    assert_eq!(world.component_ticks::<Position>(e1), Some((1, 4)));
    assert_eq!(world.component_ticks::<Position>(e2), Some((1, 4)));
}

#[test]
fn command_buffer_applies_deferred_structural_changes() {
    let mut world = World::new();
    let existing = world.spawn().unwrap();
    world.insert(existing, Health(10)).unwrap();

    let dead = world.spawn().unwrap();
    world.despawn(dead).unwrap();

    let mut cmd = CommandBuffer::new();
    assert!(cmd.is_empty());

    let tok_a = cmd.spawn();
    cmd.insert_spawned(tok_a, Label("hero".to_owned()));
    cmd.insert_spawned(tok_a, Health(200));

    let tok_b = cmd.spawn();
    cmd.insert_spawned(tok_b, Label("npc".to_owned()));

    cmd.insert(existing, Label("prop".to_owned()));
    cmd.remove::<Health>(existing);

    // Dead entity commands must be skipped cleanly.
    cmd.insert(dead, Health(999));
    cmd.remove::<Health>(dead);
    cmd.despawn(dead);

    assert_eq!(cmd.len(), 10);
    let spawned = cmd.flush(&mut world).unwrap();
    assert!(cmd.is_empty());
    assert_eq!(spawned.len(), 2);

    assert_eq!(
        world.get::<Label>(spawned[0]),
        Some(&Label("hero".to_owned()))
    );
    assert_eq!(world.get::<Health>(spawned[0]), Some(&Health(200)));
    assert_eq!(
        world.get::<Label>(spawned[1]),
        Some(&Label("npc".to_owned()))
    );
    assert_eq!(
        world.get::<Label>(existing),
        Some(&Label("prop".to_owned()))
    );
    assert_eq!(world.get::<Health>(existing), None);
    assert!(!world.is_alive(dead));

    let mut discard = CommandBuffer::new();
    let _ = discard.spawn();
    discard.clear();
    assert!(discard.is_empty());
    assert!(discard.flush(&mut world).unwrap().is_empty());
}

#[test]
fn hierarchy_propagates_f64_beyond_100km() {
    let mut world = World::new();
    let root = world.spawn().unwrap();
    let child = world.spawn().unwrap();
    let grandchild = world.spawn().unwrap();

    let far_origin = DVec3::new(150_000.0, 2_500.0, -320_000.0);
    let root_tf = WorldTransform::new(
        far_origin,
        DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2),
        Vec3::splat(2.0),
    );
    let child_tf = WorldTransform::new(DVec3::new(1.5, 0.0005, -0.25), DQuat::IDENTITY, Vec3::ONE);
    let grandchild_tf = WorldTransform::from_position(DVec3::new(0.0, 0.0, 0.00025));

    world.insert(root, LocalTransform::new(root_tf)).unwrap();
    world.insert(child, Parent(root)).unwrap();
    world.insert(child, LocalTransform::new(child_tf)).unwrap();
    world.insert(grandchild, Parent(child)).unwrap();
    world
        .insert(grandchild, LocalTransform::new(grandchild_tf))
        .unwrap();

    let updated = propagate_transforms(&mut world).unwrap();
    assert_eq!(updated, 3);

    let expected_child = root_tf.compose_child(&child_tf);
    let expected_grandchild = expected_child.compose_child(&grandchild_tf);

    let actual_root = world.get::<GlobalTransform>(root).unwrap().0;
    let actual_child = world.get::<GlobalTransform>(child).unwrap().0;
    let actual_grandchild = world.get::<GlobalTransform>(grandchild).unwrap().0;

    assert!((actual_root.position - root_tf.position).length() < 1e-12);
    assert!((actual_child.position - expected_child.position).length() < 1e-9);
    assert!((actual_grandchild.position - expected_grandchild.position).length() < 1e-9);

    // Ensure sub-millimeter offset relative to the far origin survived untouched.
    let delta = actual_grandchild.position - actual_child.position;
    assert!((delta.length() - 0.0005).abs() < 1e-9);
}

#[test]
fn hierarchy_detects_cycles_without_mutating_world() {
    // Self-cycle.
    {
        let mut world = World::new();
        let a = world.spawn().unwrap();
        let sentinel = WorldTransform::from_position(DVec3::new(42.0, 0.0, 0.0));
        world.insert(a, Parent(a)).unwrap();
        world
            .insert(a, LocalTransform::new(WorldTransform::IDENTITY))
            .unwrap();
        world.insert(a, GlobalTransform::new(sentinel)).unwrap();

        let err = propagate_transforms(&mut world);
        assert!(matches!(err, Err(EngineError::InvalidArgument(_))));
        assert_eq!(world.get::<GlobalTransform>(a).unwrap().0, sentinel);
    }

    // 3-cycle with a non-cycle child tail.
    {
        let mut world = World::new();
        let a = world.spawn().unwrap();
        let b = world.spawn().unwrap();
        let c = world.spawn().unwrap();
        let d = world.spawn().unwrap();
        let sentinel = WorldTransform::from_position(DVec3::new(7.0, 8.0, 9.0));

        for e in [a, b, c, d] {
            world
                .insert(e, LocalTransform::new(WorldTransform::IDENTITY))
                .unwrap();
            world.insert(e, GlobalTransform::new(sentinel)).unwrap();
        }
        world.insert(a, Parent(b)).unwrap();
        world.insert(b, Parent(c)).unwrap();
        world.insert(c, Parent(a)).unwrap();
        world.insert(d, Parent(a)).unwrap();

        let err = propagate_transforms(&mut world);
        assert!(matches!(err, Err(EngineError::InvalidArgument(_))));
        for e in [a, b, c, d] {
            assert_eq!(world.get::<GlobalTransform>(e).unwrap().0, sentinel);
        }
    }
}

#[test]
fn hierarchy_handles_stale_parent_and_deep_chain() {
    // Stale parent handle whose slot is reused by a new entity must NOT parent to the new entity.
    let mut world = World::new();
    let old_parent = world.spawn().unwrap();
    let child = world.spawn().unwrap();
    world.insert(child, Parent(old_parent)).unwrap();
    world
        .insert(
            child,
            LocalTransform::new(WorldTransform::from_position(DVec3::new(1.0, 2.0, 3.0))),
        )
        .unwrap();
    world.despawn(old_parent).unwrap();

    let unrelated = world.spawn().unwrap();
    assert_eq!(unrelated.index(), old_parent.index());
    world
        .insert(
            unrelated,
            LocalTransform::new(WorldTransform::from_position(DVec3::new(999.0, 0.0, 0.0))),
        )
        .unwrap();

    propagate_transforms(&mut world).unwrap();
    assert_eq!(
        world.get::<GlobalTransform>(child).unwrap().0.position,
        DVec3::new(1.0, 2.0, 3.0)
    );

    // Deep chain (5,000 nodes) verifies iterative traversal avoids stack overflow.
    let mut deep = World::new();
    let mut prev: Option<EntityId> = None;
    let depth = 5_000usize;
    for _ in 0..depth {
        let e = deep.spawn().unwrap();
        deep.insert(
            e,
            LocalTransform::new(WorldTransform::from_position(DVec3::new(1.0, 0.0, 0.0))),
        )
        .unwrap();
        if let Some(p) = prev {
            deep.insert(e, Parent(p)).unwrap();
        }
        prev = Some(e);
    }
    let updated = propagate_transforms(&mut deep).unwrap();
    assert_eq!(updated, depth);
    let leaf = prev.unwrap();
    assert!((deep.get::<GlobalTransform>(leaf).unwrap().0.position.x - depth as f64).abs() < 1e-9);
}

#[derive(Debug, Clone)]
enum ModelOp {
    Spawn,
    Despawn(usize),
    InsertHealth(usize, i32),
    RemoveHealth(usize),
    InsertLabel(usize, u16),
    RemoveLabel(usize),
    AdvanceTick,
}

#[derive(Debug, Default)]
struct ModelEntity {
    health: Option<i32>,
    label: Option<String>,
}

fn model_op_strategy() -> impl Strategy<Value = ModelOp> {
    prop_oneof![
        3 => Just(ModelOp::Spawn),
        2 => (0usize..32).prop_map(ModelOp::Despawn),
        3 => (0usize..32, any::<i32>()).prop_map(|(i, v)| ModelOp::InsertHealth(i, v)),
        2 => (0usize..32).prop_map(ModelOp::RemoveHealth),
        3 => (0usize..32, any::<u16>()).prop_map(|(i, v)| ModelOp::InsertLabel(i, v)),
        2 => (0usize..32).prop_map(ModelOp::RemoveLabel),
        1 => Just(ModelOp::AdvanceTick),
    ]
}

proptest! {
    #[test]
    fn world_matches_reference_model(ops in prop::collection::vec(model_op_strategy(), 1..250)) {
        let mut world = World::new();
        let mut model: HashMap<EntityId, ModelEntity> = HashMap::new();
        let mut history: Vec<EntityId> = Vec::new();

        for op in ops {
            match op {
                ModelOp::Spawn => {
                    let e = world.spawn().unwrap();
                    prop_assert!(!model.contains_key(&e));
                    model.insert(e, ModelEntity::default());
                    history.push(e);
                }
                ModelOp::Despawn(idx) if !history.is_empty() => {
                    let e = history[idx % history.len()];
                    let expected = model.remove(&e).is_some();
                    prop_assert_eq!(world.despawn(e).unwrap(), expected);
                }
                ModelOp::InsertHealth(idx, value) if !history.is_empty() => {
                    let e = history[idx % history.len()];
                    match model.get_mut(&e) {
                        Some(entry) => {
                            let old = entry.health.replace(value).map(Health);
                            prop_assert_eq!(world.insert(e, Health(value)).unwrap(), old);
                        }
                        None => {
                            prop_assert!(matches!(
                                world.insert(e, Health(value)),
                                Err(EngineError::NotFound(_))
                            ));
                        }
                    }
                }
                ModelOp::RemoveHealth(idx) if !history.is_empty() => {
                    let e = history[idx % history.len()];
                    match model.get_mut(&e) {
                        Some(entry) => {
                            let old = entry.health.take().map(Health);
                            prop_assert_eq!(world.remove::<Health>(e).unwrap(), old);
                        }
                        None => {
                            prop_assert!(matches!(
                                world.remove::<Health>(e),
                                Err(EngineError::NotFound(_))
                            ));
                        }
                    }
                }
                ModelOp::InsertLabel(idx, value) if !history.is_empty() => {
                    let e = history[idx % history.len()];
                    let text = format!("lbl-{value}");
                    match model.get_mut(&e) {
                        Some(entry) => {
                            let old = entry.label.replace(text.clone()).map(Label);
                            prop_assert_eq!(world.insert(e, Label(text)).unwrap(), old);
                        }
                        None => {
                            prop_assert!(matches!(
                                world.insert(e, Label(text)),
                                Err(EngineError::NotFound(_))
                            ));
                        }
                    }
                }
                ModelOp::RemoveLabel(idx) if !history.is_empty() => {
                    let e = history[idx % history.len()];
                    match model.get_mut(&e) {
                        Some(entry) => {
                            let old = entry.label.take().map(Label);
                            prop_assert_eq!(world.remove::<Label>(e).unwrap(), old);
                        }
                        None => {
                            prop_assert!(matches!(
                                world.remove::<Label>(e),
                                Err(EngineError::NotFound(_))
                            ));
                        }
                    }
                }
                ModelOp::AdvanceTick => {
                    let before = world.current_tick();
                    prop_assert_eq!(world.advance_tick(), before.wrapping_add(1));
                }
                _ => {}
            }

            prop_assert_eq!(world.len(), model.len());
            prop_assert_eq!(world.is_empty(), model.is_empty());

            // Verify query_pair agrees with the reference model.
            let expected_pairs: HashSet<EntityId> = model
                .iter()
                .filter(|(_, m)| m.health.is_some() && m.label.is_some())
                .map(|(&e, _)| e)
                .collect();
            let actual_pairs: HashSet<EntityId> = world
                .query_pair::<Health, Label>()
                .map(|(e, _, _)| e)
                .collect();
            prop_assert_eq!(actual_pairs, expected_pairs);
        }

        for &e in &history {
            match model.get(&e) {
                Some(entry) => {
                    prop_assert!(world.is_alive(e));
                    let expected_health = entry.health.map(Health);
                    let expected_label = entry.label.clone().map(Label);
                    prop_assert_eq!(world.get::<Health>(e), expected_health.as_ref());
                    prop_assert_eq!(world.get::<Label>(e), expected_label.as_ref());
                }
                None => {
                    prop_assert!(!world.is_alive(e));
                    prop_assert_eq!(world.get::<Health>(e), None);
                    prop_assert_eq!(world.get::<Label>(e), None);
                }
            }
        }
    }
}

#[test]
fn benchmark_100k_entities_headless_step() {
    const COUNT: usize = 100_000;
    let total_start = Instant::now();
    let mut world = World::new();

    let spawn_start = Instant::now();
    let mut roots = Vec::with_capacity(COUNT / 2);
    for i in 0..COUNT {
        let e = world.spawn().unwrap();
        let x = i as f64;
        world
            .insert(
                e,
                LocalTransform::new(WorldTransform::from_position(DVec3::new(x, 1.0, 2.0))),
            )
            .unwrap();
        world
            .insert(e, GlobalTransform::new(WorldTransform::IDENTITY))
            .unwrap();
        if i % 2 == 0 {
            roots.push(e);
        } else {
            let parent = roots[i / 2];
            world.insert(e, Parent(parent)).unwrap();
        }
    }
    let spawn_elapsed = spawn_start.elapsed();

    let query_start = Instant::now();
    let mut sum_x = 0.0_f64;
    let mut visited = 0usize;
    for (_, local, _) in world.query_pair::<LocalTransform, GlobalTransform>() {
        sum_x += local.0.position.x;
        visited += 1;
    }
    let query_elapsed = query_start.elapsed();
    assert_eq!(visited, COUNT);
    assert!(sum_x > 0.0);

    let prop_start = Instant::now();
    let updated = propagate_transforms(&mut world).unwrap();
    let prop_elapsed = prop_start.elapsed();
    assert_eq!(updated, COUNT);

    // Spot check a child entity: root (i=100) + child (i=101).
    let sample_child = world
        .query::<Parent>()
        .find(|(_, p)| p.0 == roots[50])
        .map(|(e, _)| e)
        .unwrap();
    let expected_x = 100.0 + 101.0;
    assert!(
        (world
            .get::<GlobalTransform>(sample_child)
            .unwrap()
            .0
            .position
            .x
            - expected_x)
            .abs()
            < 1e-9
    );

    println!(
        "100k ECS step: spawn={spawn_elapsed:?}, query_pair={query_elapsed:?}, propagate={prop_elapsed:?}, total={:?}",
        total_start.elapsed()
    );
}

#[test]
fn direct_and_batch_spawn_avoid_migrations_and_reject_duplicates() {
    let mut world = World::new();
    let e_single = world.spawn_with(Health(10)).unwrap();
    assert_eq!(world.get::<Health>(e_single), Some(&Health(10)));
    assert_eq!(world.archetype_count(), 2);

    assert!(matches!(
        world.spawn_pair(Health(1), Health(2)),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        world.spawn_triple(
            Health(1),
            Velocity {
                x: 0.0,
                y: 0.0,
                z: 0.0
            },
            Health(2)
        ),
        Err(EngineError::InvalidArgument(_))
    ));

    let e_pair = world
        .spawn_pair(
            Position {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            Velocity {
                x: 4.0,
                y: 5.0,
                z: 6.0,
            },
        )
        .unwrap();
    assert!(world.has::<Position>(e_pair));
    assert!(world.has::<Velocity>(e_pair));
    assert_eq!(world.archetype_count(), 3);

    let batch_pair = world
        .spawn_batch_pair((0..50).map(|i| {
            (
                Position {
                    x: i as f64,
                    y: 0.0,
                    z: 0.0,
                },
                Velocity {
                    x: 1.0,
                    y: 0.0,
                    z: 0.0,
                },
            )
        }))
        .unwrap();
    assert_eq!(batch_pair.len(), 50);
    // Batch pair reuses the existing (Position, Velocity) archetype.
    assert_eq!(world.archetype_count(), 3);

    let e_triple = world
        .spawn_triple(
            Position {
                x: 9.0,
                y: 0.0,
                z: 0.0,
            },
            Velocity {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            Health(77),
        )
        .unwrap();
    let batch_triple = world
        .spawn_batch_triple((0..25).map(|i| {
            (
                Position {
                    x: i as f64,
                    y: 1.0,
                    z: 0.0,
                },
                Velocity {
                    x: 0.5,
                    y: 0.5,
                    z: 0.0,
                },
                Health(i),
            )
        }))
        .unwrap();
    assert_eq!(batch_triple.len(), 25);
    assert_eq!(world.get::<Health>(e_triple), Some(&Health(77)));
    assert_eq!(world.archetype_count(), 4);
}

#[test]
fn triple_changed_without_and_chunk_queries_work() {
    let mut world = World::new();
    let triples = world
        .spawn_batch_triple((0..4).map(|i| {
            (
                Position {
                    x: i as f64,
                    y: 0.0,
                    z: 0.0,
                },
                Velocity {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                },
                Health(10 + i),
            )
        }))
        .unwrap();
    let _pairs = world
        .spawn_batch_pair((0..3).map(|i| {
            (
                Position {
                    x: 100.0 + i as f64,
                    y: 0.0,
                    z: 0.0,
                },
                Velocity {
                    x: 2.0,
                    y: 0.0,
                    z: 0.0,
                },
            )
        }))
        .unwrap();

    // query_without skips the archetype carrying Health.
    let no_health: Vec<_> = world.query_without::<Position, Health>().collect();
    assert_eq!(no_health.len(), 3);

    // query_triple & query_triple_mut reject duplicate types.
    assert!(matches!(
        world.query_triple_mut::<Position, Velocity, Position>(),
        Err(EngineError::InvalidArgument(_))
    ));
    assert_eq!(
        world.query_triple::<Position, Velocity, Health>().count(),
        4
    );

    let initial_tick = world.current_tick();
    world.advance_tick();
    for (_, pos, vel, hp) in world
        .query_triple_mut::<Position, Velocity, Health>()
        .unwrap()
    {
        pos.x += vel.x;
        hp.0 += 5;
    }
    assert_eq!(world.query_changed::<Position>(initial_tick).count(), 4);
    assert_eq!(world.query_changed::<Health>(initial_tick).count(), 4);
    assert_eq!(world.get::<Health>(triples[0]), Some(&Health(15)));

    let mut chunk_pair_count = 0usize;
    world.for_each_chunk_pair::<Position, Velocity>(|entities, positions, velocities| {
        assert_eq!(entities.len(), positions.len());
        assert_eq!(entities.len(), velocities.len());
        chunk_pair_count += entities.len();
    });
    assert_eq!(chunk_pair_count, 7);

    world
        .for_each_chunk_pair_mut::<Position, Velocity>(|_e, positions, velocities| {
            for (p, v) in positions.iter_mut().zip(velocities.iter()) {
                p.y += v.y;
            }
        })
        .unwrap();
    assert!((world.get::<Position>(triples[0]).unwrap().y - 2.0).abs() < 1e-12);

    let mut chunk_triple_sum = 0i32;
    world.for_each_chunk_triple::<Position, Velocity, Health>(|_e, _p, _v, hps| {
        chunk_triple_sum += hps.iter().map(|h| h.0).sum::<i32>();
    });
    assert_eq!(chunk_triple_sum, 15 + 16 + 17 + 18);

    world
        .for_each_chunk_triple_mut::<Position, Velocity, Health>(|_e, _p, _v, hps| {
            for hp in hps.iter_mut() {
                hp.0 += 1;
            }
        })
        .unwrap();
    assert_eq!(world.get::<Health>(triples[0]), Some(&Health(16)));
}
