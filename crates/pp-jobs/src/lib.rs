//! Work-stealing job scheduler and parallel execution helpers for PlayPilot.

#![forbid(unsafe_code)]

pub mod graph;
pub mod parallel;
pub mod scheduler;

pub use graph::{JobGraph, JobGraphStats, JobNodeId};
pub use parallel::{JobScope, parallel_for, scoped};
pub use scheduler::{JobCounter, JobMetrics, JobPriority, JobSystem};
