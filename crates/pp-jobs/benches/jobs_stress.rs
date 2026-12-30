//! Release stress benchmark for `pp-jobs` work-stealing, `parallel_for`, and `JobGraph`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use pp_jobs::{JobCounter, JobGraph, JobPriority, JobSystem, parallel_for};

fn main() {
    const WORKERS: usize = 4;
    const JOB_COUNT: usize = 100_000;
    const PARALLEL_LEN: usize = 250_000;
    const DAG_LAYERS: usize = 10;
    const DAG_WIDTH: usize = 100;

    let jobs = Arc::new(JobSystem::new(WORKERS).expect("scheduler should initialize"));

    // 1. 100k fine-grained jobs
    jobs.reset_metrics();
    let counter = JobCounter::new();
    let completed = Arc::new(AtomicUsize::new(0));
    let t0 = Instant::now();
    for i in 0..JOB_COUNT {
        let priority = JobPriority::ALL[i % JobPriority::COUNT];
        let acc = Arc::clone(&completed);
        jobs.spawn_with_counter(priority, &counter, move || {
            acc.fetch_add(1, Ordering::Relaxed);
        });
    }
    jobs.wait(&counter);
    let elapsed_100k = t0.elapsed();
    let metrics_100k = jobs.metrics();
    let throughput_100k = (JOB_COUNT as f64) / elapsed_100k.as_secs_f64();
    assert_eq!(completed.load(Ordering::Relaxed), JOB_COUNT);

    // 2. parallel_for over 250k elements
    jobs.reset_metrics();
    let partial_sum = Arc::new(AtomicUsize::new(0));
    let t1 = Instant::now();
    let sum_ref = Arc::clone(&partial_sum);
    parallel_for(&jobs, PARALLEL_LEN, 0, move |range| {
        let mut local = 0usize;
        for idx in range {
            local = local.wrapping_add(idx);
        }
        sum_ref.fetch_add(local, Ordering::Relaxed);
    });
    let elapsed_par = t1.elapsed();
    let metrics_par = jobs.metrics();

    // 3. 1,000-node 10-layer JobGraph
    jobs.reset_metrics();
    let mut graph = JobGraph::new();
    let node_acc = Arc::new(AtomicUsize::new(0));
    let mut ids = Vec::with_capacity(DAG_LAYERS * DAG_WIDTH);
    for layer in 0..DAG_LAYERS {
        for col in 0..DAG_WIDTH {
            let acc = Arc::clone(&node_acc);
            let id = graph.add_node(format!("L{layer}-C{col}"), JobPriority::Normal, move || {
                acc.fetch_add(1, Ordering::Relaxed);
            });
            ids.push(id);
            if layer > 0 {
                let p0 = (layer - 1) * DAG_WIDTH + col;
                let p1 = (layer - 1) * DAG_WIDTH + ((col + 1) % DAG_WIDTH);
                let _ = graph.add_dependency(ids[p0], id);
                let _ = graph.add_dependency(ids[p1], id);
            }
        }
    }
    let t2 = Instant::now();
    let stats = graph.execute(&jobs).expect("dag should execute");
    let elapsed_dag = t2.elapsed();
    let metrics_dag = jobs.metrics();
    assert_eq!(node_acc.load(Ordering::Relaxed), DAG_LAYERS * DAG_WIDTH);

    println!(
        "pp-jobs bench (workers={WORKERS}):\n\
         - 100k_jobs: {:.2} ms ({:.0} jobs/s, executed={}, steals={})\n\
         - parallel_for_250k: {:.2} ms (executed={}, steals={}, sum={})\n\
         - job_graph_1000: {:.2} ms (nodes={}, edges={}, depth={}, executed={}, steals={})",
        elapsed_100k.as_secs_f64() * 1000.0,
        throughput_100k,
        metrics_100k.jobs_executed,
        metrics_100k.steals,
        elapsed_par.as_secs_f64() * 1000.0,
        metrics_par.jobs_executed,
        metrics_par.steals,
        partial_sum.load(Ordering::Relaxed),
        elapsed_dag.as_secs_f64() * 1000.0,
        stats.nodes_executed,
        stats.edge_count,
        stats.critical_depth,
        metrics_dag.jobs_executed,
        metrics_dag.steals
    );
}
