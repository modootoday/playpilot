//! Release benchmark measuring `pp-ecs` at 100k and 250k entities.

use std::hint::black_box;
use std::time::Instant;

use pp_ecs::{
    DVec3, GlobalTransform, LocalTransform, Parent, World, WorldTransform, propagate_transforms,
};

#[derive(Debug, Clone, Copy)]
struct Pos {
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Debug, Clone, Copy)]
struct Vel {
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Debug, Clone, Copy)]
struct Mass(f32);

fn run_scale_bench(count: usize) {
    let mut world = World::new();

    let t_spawn = Instant::now();
    let entities = world
        .spawn_batch_triple((0..count).map(|i| {
            let v = i as f64;
            (
                Pos {
                    x: v,
                    y: 1.0,
                    z: 2.0,
                },
                Vel {
                    x: 0.5,
                    y: -0.25,
                    z: 0.1,
                },
                Mass(1.0 + (i % 7) as f32),
            )
        }))
        .expect("batch spawn should succeed");
    let spawn_ms = t_spawn.elapsed().as_secs_f64() * 1000.0;

    let t_qpair = Instant::now();
    let mut acc_pair = 0.0_f64;
    for (_e, p, v) in world.query_pair::<Pos, Vel>() {
        acc_pair += p.x + v.x;
    }
    let qpair_ms = t_qpair.elapsed().as_secs_f64() * 1000.0;
    black_box(acc_pair);

    let t_qtriple = Instant::now();
    let mut acc_triple = 0.0_f64;
    for (_e, p, v, m) in world.query_triple::<Pos, Vel, Mass>() {
        acc_triple += p.x + v.y + f64::from(m.0);
    }
    let qtriple_ms = t_qtriple.elapsed().as_secs_f64() * 1000.0;
    black_box(acc_triple);

    let t_chunk = Instant::now();
    world
        .for_each_chunk_pair_mut::<Pos, Vel>(|_e, positions, velocities| {
            for (p, v) in positions.iter_mut().zip(velocities.iter()) {
                p.x += v.x;
                p.y += v.y;
                p.z += v.z;
            }
        })
        .expect("chunk pair mut should succeed");
    let chunk_ms = t_chunk.elapsed().as_secs_f64() * 1000.0;

    let base_tick = world.current_tick();
    world.advance_tick();
    let mut expected_dirty = 0usize;
    for i in (0..count).step_by(100) {
        if let Some(p) = world.get_mut::<Pos>(entities[i]) {
            p.x += 10.0;
            expected_dirty += 1;
        }
    }

    let t_changed = Instant::now();
    let dirty_seen = world.query_changed::<Pos>(base_tick).count();
    let changed_ms = t_changed.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(dirty_seen, expected_dirty);

    println!(
        "pp-ecs scale ({count} entities): spawn_batch_triple={spawn_ms:.2} ms, query_pair={qpair_ms:.2} ms, query_triple={qtriple_ms:.2} ms, for_each_chunk_pair_mut={chunk_ms:.2} ms, query_changed_1pct={changed_ms:.2} ms (dirty={dirty_seen})"
    );
}

fn run_hierarchy_bench(count: usize) {
    let mut world = World::new();
    let mut roots = Vec::with_capacity(count / 2);
    for i in 0..count {
        let local = LocalTransform::new(WorldTransform::from_position(DVec3::new(
            i as f64, 1.0, 2.0,
        )));
        let global = GlobalTransform::new(WorldTransform::IDENTITY);
        if i % 2 == 0 {
            let e = world.spawn_pair(local, global).expect("spawn root");
            roots.push(e);
        } else {
            let parent = Parent(roots[i / 2]);
            let _ = world
                .spawn_triple(local, global, parent)
                .expect("spawn child");
        }
    }

    let t0 = Instant::now();
    let updated = propagate_transforms(&mut world).expect("propagate should succeed");
    let prop_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(updated, count);
    println!(
        "pp-ecs hierarchy ({count} entities, 50% roots / 50% children): propagate_transforms={prop_ms:.2} ms"
    );
}

fn main() {
    run_scale_bench(100_000);
    run_scale_bench(250_000);
    run_hierarchy_bench(100_000);
}
