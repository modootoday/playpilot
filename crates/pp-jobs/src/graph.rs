//! Acyclic dependency-driven job graph executing ready nodes across [`JobSystem`].

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};

use pp_base::{EngineError, EngineResult};

#[cfg(not(target_arch = "wasm32"))]
use crate::scheduler::{JobCounter, JobDispatcher, lock_unpoisoned};
use crate::scheduler::{JobFn, JobPriority, JobSystem};

/// Strongly-typed node handle returned by [`JobGraph::add_node`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobNodeId(usize);

impl JobNodeId {
    /// Returns the dense zero-based node index inside its owning graph.
    #[inline]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// Structural and execution summary produced by [`JobGraph::validate`] and [`JobGraph::execute`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JobGraphStats {
    /// Total number of nodes validated or executed.
    pub nodes_executed: usize,
    /// Total number of deduplicated dependency edges in the graph.
    pub edge_count: usize,
    /// Length in nodes of the longest dependency chain (critical path).
    pub critical_depth: usize,
    /// Number of root nodes with zero incoming dependencies.
    pub root_count: usize,
}

struct GraphNode {
    name: String,
    #[cfg(not(target_arch = "wasm32"))]
    priority: JobPriority,
    task: Option<JobFn>,
    dependents: Vec<usize>,
}

/// Directed acyclic graph (DAG) of jobs with automatic dependency fan-out.
///
/// Cycle validation runs before any task executes. Panicking tasks are contained
/// via `catch_unwind` so downstream dependents are always released without deadlock.
#[derive(Default)]
pub struct JobGraph {
    nodes: Vec<GraphNode>,
    edge_count: usize,
}

impl JobGraph {
    /// Creates an empty job graph.
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a named node with `priority` and returns its [`JobNodeId`].
    pub fn add_node<F>(
        &mut self,
        name: impl Into<String>,
        priority: JobPriority,
        task: F,
    ) -> JobNodeId
    where
        F: FnOnce() + Send + 'static,
    {
        let id = JobNodeId(self.nodes.len());
        #[cfg(target_arch = "wasm32")]
        let _ = priority;
        self.nodes.push(GraphNode {
            name: name.into(),
            #[cfg(not(target_arch = "wasm32"))]
            priority,
            task: Some(Box::new(task)),
            dependents: Vec::new(),
        });
        id
    }

    /// Adds a directed edge requiring `before` to complete before `after` starts.
    ///
    /// Duplicate edges are ignored. Self-dependencies and out-of-range node IDs
    /// return [`EngineError::InvalidArgument`].
    pub fn add_dependency(&mut self, before: JobNodeId, after: JobNodeId) -> EngineResult<()> {
        if before.0 >= self.nodes.len() || after.0 >= self.nodes.len() {
            return Err(EngineError::InvalidArgument(format!(
                "job graph dependency references invalid node ({} -> {}, count {})",
                before.0,
                after.0,
                self.nodes.len()
            )));
        }
        if before == after {
            return Err(EngineError::InvalidArgument(format!(
                "job graph self-dependency on node '{}' ({})",
                self.nodes[before.0].name, before.0
            )));
        }
        if !self.nodes[before.0].dependents.contains(&after.0) {
            self.nodes[before.0].dependents.push(after.0);
            self.edge_count += 1;
        }
        Ok(())
    }

    /// Returns the number of nodes registered in the graph.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the number of deduplicated dependency edges in the graph.
    #[inline]
    pub const fn edge_count(&self) -> usize {
        self.edge_count
    }

    /// Validates that the graph is acyclic and returns structural metrics.
    pub fn validate(&self) -> EngineResult<JobGraphStats> {
        let (stats, _order, _indegrees) = self.validate_with_order()?;
        Ok(stats)
    }

    /// Validates the graph and runs all nodes across `jobs`, respecting every dependency edge.
    ///
    /// Returns [`EngineError::InvalidArgument`] without running any task if a cycle exists.
    pub fn execute(mut self, jobs: &JobSystem) -> EngineResult<JobGraphStats> {
        let (stats, topo_order, indegrees) = self.validate_with_order()?;
        if stats.nodes_executed == 0 {
            return Ok(stats);
        }

        #[cfg(target_arch = "wasm32")]
        {
            let _ = indegrees;
            self.execute_inline(jobs, &topo_order);
            Ok(stats)
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            if jobs.is_inline() {
                let _ = indegrees;
                self.execute_inline(jobs, &topo_order);
                return Ok(stats);
            }

            let mut tasks = Vec::with_capacity(self.nodes.len());
            let mut priorities = Vec::with_capacity(self.nodes.len());
            let mut dependents = Vec::with_capacity(self.nodes.len());
            let mut remaining_deps = Vec::with_capacity(self.nodes.len());
            let mut roots = Vec::with_capacity(stats.root_count);

            for (idx, node) in self.nodes.into_iter().enumerate() {
                tasks.push(Mutex::new(node.task));
                priorities.push(node.priority);
                dependents.push(node.dependents);
                let indeg = indegrees[idx];
                remaining_deps.push(AtomicUsize::new(indeg));
                if indeg == 0 {
                    roots.push(idx);
                }
            }

            let counter = JobCounter::new();
            let state = Arc::new(GraphExecState {
                tasks,
                priorities,
                dependents,
                remaining_deps,
                counter: counter.clone(),
            });
            let dispatcher = jobs.dispatcher();

            for root in roots {
                let node_state = Arc::clone(&state);
                let node_dispatcher = dispatcher.clone();
                let priority = state.priorities[root];
                dispatcher.spawn_with_counter(priority, &counter, move || {
                    execute_graph_node(node_state, node_dispatcher, root);
                });
            }

            jobs.wait(&counter);
            Ok(stats)
        }
    }

    fn execute_inline(&mut self, jobs: &JobSystem, topo_order: &[usize]) {
        for &idx in topo_order {
            if let Some(task) = self.nodes[idx].task.take() {
                let _ = catch_unwind(AssertUnwindSafe(task));
                jobs.record_inline_job();
            }
        }
    }

    fn validate_with_order(&self) -> EngineResult<(JobGraphStats, Vec<usize>, Vec<usize>)> {
        let count = self.nodes.len();
        if count == 0 {
            return Ok((JobGraphStats::default(), Vec::new(), Vec::new()));
        }

        let mut indegrees = vec![0usize; count];
        for node in &self.nodes {
            for &dep in &node.dependents {
                indegrees[dep] += 1;
            }
        }

        let initial_indegrees = indegrees.clone();
        let mut queue = VecDeque::new();
        let mut depth = vec![0usize; count];
        let mut root_count = 0usize;

        for (idx, &deg) in indegrees.iter().enumerate() {
            if deg == 0 {
                queue.push_back(idx);
                depth[idx] = 1;
                root_count += 1;
            }
        }

        let mut order = Vec::with_capacity(count);
        let mut critical_depth = 0usize;

        while let Some(idx) = queue.pop_front() {
            order.push(idx);
            if depth[idx] > critical_depth {
                critical_depth = depth[idx];
            }
            for &next in &self.nodes[idx].dependents {
                let candidate_depth = depth[idx] + 1;
                if candidate_depth > depth[next] {
                    depth[next] = candidate_depth;
                }
                indegrees[next] -= 1;
                if indegrees[next] == 0 {
                    queue.push_back(next);
                }
            }
        }

        if order.len() != count {
            return Err(EngineError::InvalidArgument(
                "job graph contains a dependency cycle".to_owned(),
            ));
        }

        Ok((
            JobGraphStats {
                nodes_executed: count,
                edge_count: self.edge_count,
                critical_depth,
                root_count,
            },
            order,
            initial_indegrees,
        ))
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct GraphExecState {
    tasks: Vec<Mutex<Option<JobFn>>>,
    priorities: Vec<JobPriority>,
    dependents: Vec<Vec<usize>>,
    remaining_deps: Vec<AtomicUsize>,
    counter: JobCounter,
}

#[cfg(not(target_arch = "wasm32"))]
fn execute_graph_node(state: Arc<GraphExecState>, dispatcher: JobDispatcher, node_idx: usize) {
    let task = lock_unpoisoned(&state.tasks[node_idx]).take();
    if let Some(task_fn) = task {
        let _ = catch_unwind(AssertUnwindSafe(task_fn));
    }

    // Spawn newly ready dependents before returning so the shared counter stays non-zero.
    for &next in &state.dependents[node_idx] {
        if state.remaining_deps[next].fetch_sub(1, Ordering::AcqRel) == 1 {
            let next_state = Arc::clone(&state);
            let next_dispatcher = dispatcher.clone();
            let priority = state.priorities[next];
            dispatcher.spawn_with_counter(priority, &state.counter, move || {
                execute_graph_node(next_state, next_dispatcher, next);
            });
        }
    }
}
