//! Data-parallel loops and scoped fork-join execution helpers.

#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;
#[cfg(target_arch = "wasm32")]
use std::marker::PhantomData;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Condvar, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;

use crate::scheduler::{JobCounter, JobPriority, JobSystem};
#[cfg(not(target_arch = "wasm32"))]
use crate::scheduler::{lock_unpoisoned, wait_unpoisoned};

/// Splits the index range `0..len` into contiguous chunks of size `chunk_size`
/// and runs `f` across `jobs`.
///
/// Falls back to inline execution on the calling thread when `jobs.is_inline()`,
/// when `len == 0`, or when the entire range fits within a single chunk.
/// Passing `chunk_size == 0` selects a balanced chunk size automatically based
/// on `jobs.worker_count()`.
pub fn parallel_for<F>(jobs: &JobSystem, len: usize, chunk_size: usize, f: F)
where
    F: Fn(Range<usize>) + Send + Sync + 'static,
{
    if len == 0 {
        return;
    }

    let worker_count = jobs.worker_count().max(1);
    let effective_chunk = if chunk_size == 0 {
        len.div_ceil(worker_count).max(1)
    } else {
        chunk_size
    };

    if jobs.is_inline() || len <= effective_chunk {
        f(0..len);
        return;
    }

    let shared_fn = Arc::new(f);
    let counter = JobCounter::new();
    let chunk_count = len.div_ceil(effective_chunk);
    let tasks = (0..chunk_count).map(|chunk_idx| {
        let start = chunk_idx * effective_chunk;
        let end = start.saturating_add(effective_chunk).min(len);
        let task_fn = Arc::clone(&shared_fn);
        move || task_fn(start..end)
    });

    jobs.spawn_batch(JobPriority::Normal, &counter, tasks);
    jobs.wait(&counter);
}

#[cfg(not(target_arch = "wasm32"))]
type ScopedTask<'env> = Box<dyn FnOnce() + Send + 'env>;

#[cfg(not(target_arch = "wasm32"))]
struct ScopeState<'env> {
    tasks: VecDeque<ScopedTask<'env>>,
    spawned_workers: usize,
    closed: bool,
}

#[cfg(not(target_arch = "wasm32"))]
struct ScopeQueue<'env> {
    state: Mutex<ScopeState<'env>>,
    cvar: Condvar,
    max_workers: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct CloseGuard<'env> {
    queue: Arc<ScopeQueue<'env>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for CloseGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock_unpoisoned(&self.queue.state);
        state.closed = true;
        self.queue.cvar.notify_all();
    }
}

enum ScopeMode<'scope, 'env> {
    Inline {
        #[cfg(target_arch = "wasm32")]
        _marker: PhantomData<(&'scope (), &'env ())>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Pooled {
        thread_scope: &'scope thread::Scope<'scope, 'env>,
        queue: Arc<ScopeQueue<'env>>,
    },
}

/// Execution handle passed to [`scoped`] closures, allowing tasks to borrow
/// non-`'static` stack data while bounding concurrency to `jobs.worker_count()`.
pub struct JobScope<'scope, 'env> {
    mode: ScopeMode<'scope, 'env>,
}

impl<'scope, 'env> JobScope<'scope, 'env> {
    /// Returns `true` when spawned tasks execute inline on the calling thread.
    #[inline]
    pub fn is_inline(&self) -> bool {
        matches!(self.mode, ScopeMode::Inline { .. })
    }

    /// Schedules a task that may borrow stack references outliving the [`scoped`] call.
    pub fn spawn<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'env,
    {
        match &self.mode {
            ScopeMode::Inline { .. } => {
                let _ = catch_unwind(AssertUnwindSafe(f));
            }
            #[cfg(not(target_arch = "wasm32"))]
            ScopeMode::Pooled {
                thread_scope,
                queue,
            } => {
                let should_spawn_worker = {
                    let mut state = lock_unpoisoned(&queue.state);
                    state.tasks.push_back(Box::new(f));
                    let spawn_worker = state.spawned_workers < queue.max_workers;
                    if spawn_worker {
                        state.spawned_workers += 1;
                    }
                    queue.cvar.notify_one();
                    spawn_worker
                };

                if should_spawn_worker {
                    let worker_queue = Arc::clone(queue);
                    thread_scope.spawn(move || drain_scope_queue(&worker_queue));
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn drain_scope_queue(queue: &ScopeQueue<'_>) {
    loop {
        let next_task = {
            let mut state = lock_unpoisoned(&queue.state);
            loop {
                if let Some(task) = state.tasks.pop_front() {
                    break Some(task);
                }
                if state.closed {
                    break None;
                }
                state = wait_unpoisoned(&queue.cvar, state);
            }
        };

        match next_task {
            Some(task) => {
                let _ = catch_unwind(AssertUnwindSafe(task));
            }
            None => return,
        }
    }
}

/// Runs `f` with a [`JobScope`] whose tasks may borrow non-`'static` local state.
///
/// All tasks spawned on the scope complete before `scoped` returns. When
/// `jobs.is_inline()` is `true`, tasks execute immediately on the caller thread.
/// Otherwise, up to `jobs.worker_count()` scoped worker threads are lazily
/// spawned and joined via [`std::thread::scope`].
pub fn scoped<'env, F, R>(jobs: &JobSystem, f: F) -> R
where
    F: for<'scope> FnOnce(&JobScope<'scope, 'env>) -> R,
{
    if jobs.is_inline() {
        let scope = JobScope {
            mode: ScopeMode::Inline {
                #[cfg(target_arch = "wasm32")]
                _marker: PhantomData,
            },
        };
        return f(&scope);
    }

    #[cfg(target_arch = "wasm32")]
    {
        let scope = JobScope {
            mode: ScopeMode::Inline {
                _marker: PhantomData,
            },
        };
        f(&scope)
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let queue = Arc::new(ScopeQueue {
            state: Mutex::new(ScopeState {
                tasks: VecDeque::new(),
                spawned_workers: 0,
                closed: false,
            }),
            cvar: Condvar::new(),
            max_workers: jobs.worker_count(),
        });

        thread::scope(|thread_scope| {
            let _close_guard = CloseGuard {
                queue: Arc::clone(&queue),
            };
            let scope = JobScope {
                mode: ScopeMode::Pooled {
                    thread_scope,
                    queue: Arc::clone(&queue),
                },
            };
            let output = f(&scope);
            {
                let mut state = lock_unpoisoned(&queue.state);
                state.closed = true;
                queue.cvar.notify_all();
            }
            drain_scope_queue(&queue);
            output
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn parallel_for_empty_is_noop() {
        let jobs = JobSystem::new(4).expect("scheduler should initialize");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = Arc::clone(&calls);

        parallel_for(&jobs, 0, 16, move |_| {
            calls_clone.fetch_add(1, Ordering::Relaxed);
        });

        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn parallel_for_exact_partition_coverage() {
        let jobs = JobSystem::new(4).expect("scheduler should initialize");
        for (len, chunk_size) in [(1000, 64), (13, 5), (17, 1), (5, 100), (257, 0), (1, 1)] {
            let hits: Arc<Vec<AtomicUsize>> =
                Arc::new((0..len).map(|_| AtomicUsize::new(0)).collect());
            let hits_clone = Arc::clone(&hits);

            parallel_for(&jobs, len, chunk_size, move |range| {
                for idx in range {
                    hits_clone[idx].fetch_add(1, Ordering::Relaxed);
                }
            });

            for (idx, hit) in hits.iter().enumerate() {
                assert_eq!(
                    hit.load(Ordering::Relaxed),
                    1,
                    "len={len}, chunk_size={chunk_size}, idx={idx}"
                );
            }
        }
    }

    #[test]
    fn parallel_for_single_threaded_inline_fallback() {
        let jobs = JobSystem::new(0).expect("inline scheduler should initialize");
        let caller = thread::current().id();
        let hits: Arc<Vec<AtomicUsize>> = Arc::new((0..128).map(|_| AtomicUsize::new(0)).collect());
        let hits_clone = Arc::clone(&hits);
        let thread_ok = Arc::new(AtomicUsize::new(0));
        let thread_ok_clone = Arc::clone(&thread_ok);

        parallel_for(&jobs, 128, 16, move |range| {
            if thread::current().id() == caller {
                thread_ok_clone.fetch_add(1, Ordering::Relaxed);
            }
            for idx in range {
                hits_clone[idx].fetch_add(1, Ordering::Relaxed);
            }
        });

        assert_eq!(thread_ok.load(Ordering::Relaxed), 1);
        for hit in hits.iter() {
            assert_eq!(hit.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn parallel_for_nested_inside_worker_no_deadlock() {
        let jobs = Arc::new(JobSystem::new(1).expect("scheduler should initialize"));
        let jobs_in_worker = Arc::clone(&jobs);
        let sum = Arc::new(AtomicUsize::new(0));
        let sum_clone = Arc::clone(&sum);

        let outer = jobs.spawn(move || {
            let inner_sum = Arc::clone(&sum_clone);
            parallel_for(&jobs_in_worker, 50, 7, move |range| {
                for idx in range {
                    inner_sum.fetch_add(idx, Ordering::Relaxed);
                }
            });
        });

        jobs.wait(&outer);
        let expected = (0..50usize).sum::<usize>();
        assert_eq!(sum.load(Ordering::Relaxed), expected);
    }

    #[test]
    fn scoped_borrows_stack_locals_and_completes_all_tasks() {
        let jobs = JobSystem::new(4).expect("scheduler should initialize");
        let data: Vec<usize> = (1..=100).collect();
        let total = AtomicUsize::new(0);

        let returned = scoped(&jobs, |scope| {
            assert!(!scope.is_inline());
            for chunk in data.chunks(10) {
                let total_ref = &total;
                scope.spawn(move || {
                    let partial: usize = chunk.iter().sum();
                    total_ref.fetch_add(partial, Ordering::Relaxed);
                });
            }
            "done"
        });

        assert_eq!(returned, "done");
        assert_eq!(total.load(Ordering::Relaxed), 5050);
    }

    #[test]
    fn scoped_inline_fallback_runs_on_caller_thread() {
        let jobs = JobSystem::new(0).expect("inline scheduler should initialize");
        let caller = thread::current().id();
        let total = AtomicUsize::new(0);

        let returned = scoped(&jobs, |scope| {
            assert!(scope.is_inline());
            for value in 1..=5usize {
                let total_ref = &total;
                scope.spawn(move || {
                    assert_eq!(thread::current().id(), caller);
                    total_ref.fetch_add(value, Ordering::Relaxed);
                });
            }
            99usize
        });

        assert_eq!(returned, 99);
        assert_eq!(total.load(Ordering::Relaxed), 15);
    }
}
