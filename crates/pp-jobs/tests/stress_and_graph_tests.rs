//! High-contention work-stealing stress and `JobGraph` DAG correctness tests.

#![cfg(not(target_arch = "wasm32"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use pp_base::EngineError;
use pp_jobs::{JobCounter, JobGraph, JobPriority, JobSystem};

#[test]
fn stress_100k_jobs_across_4_workers() {
    const TOTAL_JOBS: usize = 100_000;
    let jobs = JobSystem::new(4).expect("scheduler should initialize");
    jobs.reset_metrics();

    let completed = Arc::new(AtomicUsize::new(0));
    let counter = JobCounter::new();
    for i in 0..TOTAL_JOBS {
        let priority = JobPriority::ALL[i % JobPriority::COUNT];
        let acc = Arc::clone(&completed);
        jobs.spawn_with_counter(priority, &counter, move || {
            acc.fetch_add(1, Ordering::Relaxed);
        });
    }

    jobs.wait(&counter);
    assert!(counter.is_done());
    assert_eq!(completed.load(Ordering::Relaxed), TOTAL_JOBS);
    let metrics = jobs.metrics();
    assert!(metrics.jobs_executed >= TOTAL_JOBS as u64);
    assert_eq!(metrics.worker_count, 4);
}

#[test]
fn work_stealing_activates_under_skewed_burst() {
    const BURST: usize = 4_000;
    let jobs = Arc::new(JobSystem::new(4).expect("scheduler should initialize"));
    jobs.reset_metrics();

    let done = Arc::new(AtomicUsize::new(0));
    let child_counter = JobCounter::new();
    let jobs_inner = Arc::clone(&jobs);
    let done_inner = Arc::clone(&done);
    let children_inner = child_counter.clone();

    let root = jobs.spawn(move || {
        for _ in 0..BURST {
            let acc = Arc::clone(&done_inner);
            jobs_inner.spawn_with_counter(JobPriority::Normal, &children_inner, move || {
                // Small CPU spin encourages idle peers to steal from the burst worker.
                let mut x = 0u64;
                for k in 0..64u64 {
                    x = x.wrapping_add(k.wrapping_mul(31));
                }
                std::hint::black_box(x);
                acc.fetch_add(1, Ordering::Relaxed);
            });
        }
        jobs_inner.wait(&children_inner);
    });

    jobs.wait(&root);
    assert_eq!(done.load(Ordering::Relaxed), BURST);
    let metrics = jobs.metrics();
    assert!(
        metrics.steals > 0,
        "expected work stealing under single-worker burst, metrics={metrics:?}"
    );
}

#[test]
fn job_graph_1000_node_layered_dag_preserves_order() {
    const LAYERS: usize = 10;
    const WIDTH: usize = 100;
    const TOTAL: usize = LAYERS * WIDTH;

    let jobs = JobSystem::new(4).expect("scheduler should initialize");
    let mut graph = JobGraph::new();
    let clock = Arc::new(AtomicUsize::new(1));
    let completed_at: Arc<Vec<AtomicUsize>> =
        Arc::new((0..TOTAL).map(|_| AtomicUsize::new(0)).collect());
    let mut ids = Vec::with_capacity(TOTAL);
    let mut edges = Vec::new();

    for layer in 0..LAYERS {
        for col in 0..WIDTH {
            let idx = layer * WIDTH + col;
            let clk = Arc::clone(&clock);
            let ts = Arc::clone(&completed_at);
            let priority = JobPriority::ALL[layer % JobPriority::COUNT];
            let id = graph.add_node(format!("n-{layer}-{col}"), priority, move || {
                let stamp = clk.fetch_add(1, Ordering::AcqRel);
                ts[idx].store(stamp, Ordering::Release);
            });
            ids.push(id);
            if layer > 0 {
                let prev_a = (layer - 1) * WIDTH + col;
                let prev_b = (layer - 1) * WIDTH + ((col + 1) % WIDTH);
                graph.add_dependency(ids[prev_a], id).unwrap();
                graph.add_dependency(ids[prev_b], id).unwrap();
                edges.push((prev_a, idx));
                edges.push((prev_b, idx));
            }
        }
    }

    // Adding a duplicate edge must not inflate edge_count.
    let before_dup = graph.edge_count();
    graph.add_dependency(ids[0], ids[WIDTH]).unwrap();
    assert_eq!(graph.edge_count(), before_dup);

    let stats = graph.execute(&jobs).unwrap();
    assert_eq!(stats.nodes_executed, TOTAL);
    assert_eq!(stats.root_count, WIDTH);
    assert_eq!(stats.critical_depth, LAYERS);
    assert_eq!(stats.edge_count, edges.len());

    for (before, after) in edges {
        let t_before = completed_at[before].load(Ordering::Acquire);
        let t_after = completed_at[after].load(Ordering::Acquire);
        assert!(t_before > 0 && t_after > 0);
        assert!(
            t_before < t_after,
            "edge {before}->{after} violated order: {t_before} >= {t_after}"
        );
    }
}

#[test]
fn job_graph_rejects_cycles_without_executing_nodes() {
    let jobs = JobSystem::new(2).expect("scheduler should initialize");

    // Self-loop rejected immediately at add_dependency.
    let mut self_graph = JobGraph::new();
    let a = self_graph.add_node("self", JobPriority::Normal, || {});
    assert!(matches!(
        self_graph.add_dependency(a, a),
        Err(EngineError::InvalidArgument(_))
    ));

    // 2-cycle rejected at validate/execute without running tasks.
    let ran = Arc::new(AtomicBool::new(false));
    let mut two_cycle = JobGraph::new();
    let r1 = Arc::clone(&ran);
    let r2 = Arc::clone(&ran);
    let n0 = two_cycle.add_node("n0", JobPriority::Normal, move || {
        r1.store(true, Ordering::Release);
    });
    let n1 = two_cycle.add_node("n1", JobPriority::Normal, move || {
        r2.store(true, Ordering::Release);
    });
    two_cycle.add_dependency(n0, n1).unwrap();
    two_cycle.add_dependency(n1, n0).unwrap();
    assert!(matches!(
        two_cycle.execute(&jobs),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(!ran.load(Ordering::Acquire));

    // 5-cycle rejected at execute without running tasks.
    let mut five_cycle = JobGraph::new();
    let nodes: Vec<_> = (0..5)
        .map(|i| {
            let flag = Arc::clone(&ran);
            five_cycle.add_node(format!("c{i}"), JobPriority::Normal, move || {
                flag.store(true, Ordering::Release);
            })
        })
        .collect();
    for i in 0..5 {
        five_cycle
            .add_dependency(nodes[i], nodes[(i + 1) % 5])
            .unwrap();
    }
    assert!(matches!(
        five_cycle.execute(&jobs),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(!ran.load(Ordering::Acquire));
}

#[test]
fn job_graph_releases_dependents_when_upstream_panics() {
    let jobs = JobSystem::new(2).expect("scheduler should initialize");
    let mut graph = JobGraph::new();
    let downstream_ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&downstream_ran);

    let root = graph.add_node("panicker", JobPriority::Critical, || {
        panic!("intentional graph node panic");
    });
    let child = graph.add_node("downstream", JobPriority::Normal, move || {
        flag.store(true, Ordering::Release);
    });
    graph.add_dependency(root, child).unwrap();

    let stats = graph.execute(&jobs).unwrap();
    assert_eq!(stats.nodes_executed, 2);
    assert!(downstream_ran.load(Ordering::Acquire));
}

#[test]
fn counter_wait_always_observes_executed_count() {
    const ROUNDS: u64 = 500;
    let jobs = JobSystem::new(4).expect("scheduler should initialize");
    jobs.reset_metrics();

    for round in 1..=ROUNDS {
        let counter = JobCounter::new();
        jobs.spawn_with_counter(JobPriority::Critical, &counter, || {});
        jobs.wait(&counter);
        let metrics = jobs.metrics();
        assert_eq!(
            metrics.jobs_executed, round,
            "wait() returned before jobs_executed reached {round}"
        );
    }
}
