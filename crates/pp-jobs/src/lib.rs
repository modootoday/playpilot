//! Work-stealing job scheduler and parallel execution helpers for PlayPilot.

#![forbid(unsafe_code)]

pub mod parallel;
pub mod scheduler;

pub use parallel::{JobScope, parallel_for, scoped};
pub use scheduler::{JobCounter, JobPriority, JobSystem};
