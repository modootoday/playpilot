//! Multi-threaded work-stealing job scheduler with priority queues and atomic counters.

#[cfg(not(target_arch = "wasm32"))]
use std::cell::Cell;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(target_arch = "wasm32")]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Condvar, Mutex, MutexGuard};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};

use pp_base::{EngineError, EngineResult};

/// Maximum worker thread count accepted by [`JobSystem::new`].
const MAX_WORKERS: usize = 1024;

/// Global monotonic identifier generator so nested worker context checks match
/// only the owning [`JobSystem`] instance.
#[cfg(not(target_arch = "wasm32"))]
static NEXT_SYSTEM_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// `(system_id, worker_index)` when executing on a [`JobSystem`] worker thread.
    static CURRENT_WORKER: Cell<Option<(u64, usize)>> = const { Cell::new(None) };
}

pub(crate) type JobFn = Box<dyn FnOnce() + Send + 'static>;

/// Runtime execution and contention metrics captured by a [`JobSystem`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JobMetrics {
    /// Total number of jobs executed since creation or the last [`JobSystem::reset_metrics`].
    pub jobs_executed: u64,
    /// Total number of jobs successfully stolen from peer worker queues.
    pub steals: u64,
    /// Number of background worker threads configured for the scheduler.
    pub worker_count: usize,
}

/// Scheduling priority ordered from highest (`Critical`) to lowest (`BackgroundIo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum JobPriority {
    /// Frame-critical work drained ahead of all lower-priority queues.
    Critical = 0,
    /// Standard simulation, animation, and rendering tasks.
    #[default]
    Normal = 1,
    /// Low-priority asynchronous asset loading, cooking, or I/O tasks.
    BackgroundIo = 2,
}

impl JobPriority {
    /// Total number of priority levels.
    pub const COUNT: usize = 3;

    /// All priority levels ordered from highest to lowest.
    pub const ALL: [Self; Self::COUNT] = [Self::Critical, Self::Normal, Self::BackgroundIo];

    /// Zero-based queue index corresponding to this priority level.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Thread-safe atomic dependency counter used to await one or more scheduled jobs.
#[derive(Debug, Clone)]
pub struct JobCounter {
    inner: Arc<CounterInner>,
}

#[derive(Debug)]
struct CounterInner {
    remaining: AtomicUsize,
    #[cfg(not(target_arch = "wasm32"))]
    mutex: Mutex<()>,
    #[cfg(not(target_arch = "wasm32"))]
    cvar: Condvar,
}

impl Default for JobCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl JobCounter {
    /// Creates a new counter initialized with zero pending jobs.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CounterInner {
                remaining: AtomicUsize::new(0),
                #[cfg(not(target_arch = "wasm32"))]
                mutex: Mutex::new(()),
                #[cfg(not(target_arch = "wasm32"))]
                cvar: Condvar::new(),
            }),
        }
    }

    /// Returns the number of unfinished jobs tracked by this counter.
    #[inline]
    pub fn pending(&self) -> usize {
        self.inner.remaining.load(Ordering::Acquire)
    }

    /// Returns `true` when all jobs tracked by this counter have completed or been released.
    #[inline]
    pub fn is_done(&self) -> bool {
        self.pending() == 0
    }

    /// Blocks the calling thread until [`Self::pending`] reaches zero.
    ///
    /// When called from a worker thread belonging to a [`JobSystem`], prefer
    /// [`JobSystem::wait`] so the worker can execute queued jobs while waiting.
    /// On `wasm32`, this never blocks the browser main thread and returns immediately.
    pub fn wait(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.inner.remaining.load(Ordering::Acquire) == 0 {
                return;
            }
            let mut guard = lock_unpoisoned(&self.inner.mutex);
            while self.inner.remaining.load(Ordering::Acquire) != 0 {
                guard = wait_unpoisoned(&self.inner.cvar, guard);
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = self.inner.remaining.load(Ordering::Acquire);
        }
    }

    pub(crate) fn add(&self, count: usize) {
        if count > 0 {
            self.inner.remaining.fetch_add(count, Ordering::AcqRel);
        }
    }

    pub(crate) fn decrement(&self) {
        let prev = self.inner.remaining.fetch_sub(1, Ordering::AcqRel);
        #[cfg(not(target_arch = "wasm32"))]
        if prev == 1 {
            // Lock briefly so a waiter that observed remaining > 0 cannot miss notify_all.
            let _guard = lock_unpoisoned(&self.inner.mutex);
            self.inner.cvar.notify_all();
        }
        #[cfg(target_arch = "wasm32")]
        let _ = prev;
    }
}

/// RAII guard guaranteeing a [`JobCounter`] is decremented even if a job panics
/// or is dropped unstarted during shutdown.
struct CounterGuard {
    counter: Option<JobCounter>,
}

impl CounterGuard {
    fn new(counter: JobCounter) -> Self {
        Self {
            counter: Some(counter),
        }
    }
}

impl Drop for CounterGuard {
    fn drop(&mut self) {
        if let Some(counter) = self.counter.take() {
            counter.decrement();
        }
    }
}

struct QueuedJob {
    task: JobFn,
    _guard: CounterGuard,
}

impl QueuedJob {
    fn new<F>(task: F, counter: JobCounter) -> Self
    where
        F: FnOnce() + Send + 'static,
    {
        Self {
            task: Box::new(task),
            _guard: CounterGuard::new(counter),
        }
    }

    fn execute(self) {
        let Self { task, _guard } = self;
        let _ = catch_unwind(AssertUnwindSafe(task));
        // `_guard` drops here, releasing any waiters even if `task` unwound.
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct PriorityQueues {
    buckets: [VecDeque<QueuedJob>; JobPriority::COUNT],
}

#[cfg(not(target_arch = "wasm32"))]
impl PriorityQueues {
    fn new() -> Self {
        Self {
            buckets: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
        }
    }

    fn push_back(&mut self, priority: JobPriority, job: QueuedJob) {
        self.buckets[priority.index()].push_back(job);
    }

    fn pop_front_at(&mut self, priority: JobPriority) -> Option<QueuedJob> {
        self.buckets[priority.index()].pop_front()
    }

    fn pop_back_at(&mut self, priority: JobPriority) -> Option<QueuedJob> {
        self.buckets[priority.index()].pop_back()
    }

    fn pop_highest(&mut self) -> Option<QueuedJob> {
        for priority in JobPriority::ALL {
            if let Some(job) = self.pop_front_at(priority) {
                return Some(job);
            }
        }
        None
    }

    fn drain_into(&mut self, out: &mut Vec<QueuedJob>) {
        for bucket in &mut self.buckets {
            out.extend(bucket.drain(..));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct GlobalState {
    queues: PriorityQueues,
    shutdown: bool,
}

#[cfg(not(target_arch = "wasm32"))]
struct SharedState {
    system_id: u64,
    global: Mutex<GlobalState>,
    cvar: Condvar,
    locals: Vec<Mutex<PriorityQueues>>,
    steal_cursors: Vec<AtomicUsize>,
    /// Exact count of jobs currently residing across all global and local queues.
    /// Updated only while holding the corresponding queue mutex so it never underflows.
    available_jobs: AtomicUsize,
    sleeping_workers: AtomicUsize,
    shutting_down: AtomicBool,
    jobs_executed: AtomicU64,
    steals: AtomicU64,
}

#[cfg(not(target_arch = "wasm32"))]
impl SharedState {
    fn new(system_id: u64, worker_count: usize) -> Self {
        let locals = (0..worker_count)
            .map(|_| Mutex::new(PriorityQueues::new()))
            .collect();
        let steal_cursors = (0..worker_count).map(|_| AtomicUsize::new(0)).collect();
        Self {
            system_id,
            global: Mutex::new(GlobalState {
                queues: PriorityQueues::new(),
                shutdown: false,
            }),
            cvar: Condvar::new(),
            locals,
            steal_cursors,
            available_jobs: AtomicUsize::new(0),
            sleeping_workers: AtomicUsize::new(0),
            shutting_down: AtomicBool::new(false),
            jobs_executed: AtomicU64::new(0),
            steals: AtomicU64::new(0),
        }
    }

    fn push_global(&self, priority: JobPriority, job: QueuedJob) {
        let mut state = lock_unpoisoned(&self.global);
        if state.shutdown {
            // Drop job and its guard immediately so attached counters never hang.
            drop(state);
            drop(job);
            return;
        }
        state.queues.push_back(priority, job);
        self.available_jobs.fetch_add(1, Ordering::SeqCst);
        self.cvar.notify_one();
    }

    fn push_global_batch(&self, priority: JobPriority, jobs: Vec<QueuedJob>) {
        if jobs.is_empty() {
            return;
        }
        let count = jobs.len();
        let mut state = lock_unpoisoned(&self.global);
        if state.shutdown {
            drop(state);
            drop(jobs);
            return;
        }
        for job in jobs {
            state.queues.push_back(priority, job);
        }
        self.available_jobs.fetch_add(count, Ordering::SeqCst);
        if count == 1 {
            self.cvar.notify_one();
        } else {
            self.cvar.notify_all();
        }
    }

    fn push_local(&self, worker_id: usize, priority: JobPriority, job: QueuedJob) {
        {
            let mut local = lock_unpoisoned(&self.locals[worker_id]);
            if self.shutting_down.load(Ordering::Acquire) {
                drop(local);
                drop(job);
                return;
            }
            local.push_back(priority, job);
            self.available_jobs.fetch_add(1, Ordering::SeqCst);
        }
        if self.sleeping_workers.load(Ordering::SeqCst) > 0 {
            let _guard = lock_unpoisoned(&self.global);
            self.cvar.notify_one();
        }
    }

    fn try_pop_local(&self, worker_id: usize, priority: JobPriority) -> Option<QueuedJob> {
        let mut local = lock_unpoisoned(&self.locals[worker_id]);
        let job = local.pop_front_at(priority);
        if job.is_some() {
            self.available_jobs.fetch_sub(1, Ordering::SeqCst);
        }
        job
    }

    fn try_pop_global(&self, priority: JobPriority) -> Option<QueuedJob> {
        let mut state = lock_unpoisoned(&self.global);
        let job = state.queues.pop_front_at(priority);
        if job.is_some() {
            self.available_jobs.fetch_sub(1, Ordering::SeqCst);
        }
        job
    }

    fn try_steal(&self, worker_id: usize, priority: JobPriority) -> Option<QueuedJob> {
        let count = self.locals.len();
        if count <= 1 {
            return None;
        }
        let start = self.steal_cursors[worker_id].load(Ordering::Relaxed);
        for step in 0..count {
            let victim = (start + step) % count;
            if victim == worker_id {
                continue;
            }
            // Non-blocking lock skips contended victims immediately to reduce cross-core stalls.
            let Ok(mut local) = self.locals[victim].try_lock() else {
                continue;
            };
            let job = local.pop_back_at(priority);
            if job.is_some() {
                self.available_jobs.fetch_sub(1, Ordering::SeqCst);
                self.steals.fetch_add(1, Ordering::Relaxed);
                self.steal_cursors[worker_id].store((victim + 1) % count, Ordering::Relaxed);
                return job;
            }
        }
        None
    }

    /// Searches local, global, and peer queues strictly by priority order.
    fn next_job(&self, worker_id: usize) -> Option<QueuedJob> {
        for priority in JobPriority::ALL {
            if let Some(job) = self.try_pop_local(worker_id, priority) {
                return Some(job);
            }
            if let Some(job) = self.try_pop_global(priority) {
                return Some(job);
            }
            if let Some(job) = self.try_steal(worker_id, priority) {
                return Some(job);
            }
        }
        None
    }

    fn clear_all_queues(&self) {
        let mut to_drop: Vec<QueuedJob> = Vec::new();
        {
            let mut state = lock_unpoisoned(&self.global);
            state.queues.drain_into(&mut to_drop);
        }
        for local_mutex in &self.locals {
            let mut local = lock_unpoisoned(local_mutex);
            local.drain_into(&mut to_drop);
        }
        let dropped_count = to_drop.len();
        if dropped_count > 0 {
            self.available_jobs
                .fetch_sub(dropped_count, Ordering::SeqCst);
        }
        drop(to_drop);
    }
}

/// Multi-threaded work-stealing job scheduler with priority queues.
///
/// Passing `worker_count == 0` creates an inline single-threaded scheduler that
/// runs submitted jobs immediately on the calling thread.
///
/// Dropping `JobSystem` signals shutdown, waits for currently executing jobs to
/// complete, joins all worker threads cleanly, and drops any unstarted queued
/// jobs so attached [`JobCounter`] instances are always released.
pub struct JobSystem {
    #[cfg(not(target_arch = "wasm32"))]
    shared: Arc<SharedState>,
    #[cfg(not(target_arch = "wasm32"))]
    workers: Vec<JoinHandle<()>>,
    #[cfg(target_arch = "wasm32")]
    inline_jobs_executed: AtomicU64,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(crate) struct JobDispatcher {
    shared: Arc<SharedState>,
}

#[cfg(not(target_arch = "wasm32"))]
impl JobDispatcher {
    pub(crate) fn spawn_with_counter<F>(&self, priority: JobPriority, counter: &JobCounter, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        counter.add(1);
        let job = QueuedJob::new(f, counter.clone());
        let current_worker = CURRENT_WORKER.with(|slot| match slot.get() {
            Some((id, worker_id)) if id == self.shared.system_id => Some(worker_id),
            _ => None,
        });
        if let Some(worker_id) = current_worker {
            self.shared.push_local(worker_id, priority, job);
        } else {
            self.shared.push_global(priority, job);
        }
    }
}

impl JobSystem {
    /// Creates a new job system with `worker_count` background worker threads.
    ///
    /// A `worker_count` of `0` enables inline execution on the caller thread.
    /// On `wasm32`, this always initializes inline mode without spawning threads.
    pub fn new(worker_count: usize) -> EngineResult<Self> {
        if worker_count > MAX_WORKERS {
            return Err(EngineError::InvalidArgument(format!(
                "worker_count {worker_count} exceeds maximum {MAX_WORKERS}"
            )));
        }

        #[cfg(target_arch = "wasm32")]
        {
            Ok(Self {
                inline_jobs_executed: AtomicU64::new(0),
            })
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let system_id = NEXT_SYSTEM_ID.fetch_add(1, Ordering::Relaxed);
            let shared = Arc::new(SharedState::new(system_id, worker_count));
            let mut workers = Vec::with_capacity(worker_count);

            for worker_id in 0..worker_count {
                let worker_shared = Arc::clone(&shared);
                let spawn_result = thread::Builder::new()
                    .name(format!("pp-worker-{worker_id}"))
                    .spawn(move || worker_loop(worker_shared, worker_id));

                match spawn_result {
                    Ok(handle) => workers.push(handle),
                    Err(error) => {
                        // Shut down and join any workers already spawned before returning.
                        shutdown_and_join(&shared, &mut workers);
                        return Err(EngineError::Internal(format!(
                            "failed to spawn worker thread {worker_id}: {error}"
                        )));
                    }
                }
            }

            Ok(Self { shared, workers })
        }
    }

    /// Returns the number of background worker threads owned by this scheduler.
    #[inline]
    pub fn worker_count(&self) -> usize {
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.workers.len()
        }
    }

    /// Returns `true` when this scheduler executes all work inline on the caller thread.
    #[inline]
    pub fn is_inline(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            true
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.workers.is_empty()
        }
    }

    /// Returns a snapshot of execution and work-stealing metrics for this scheduler.
    #[inline]
    pub fn metrics(&self) -> JobMetrics {
        #[cfg(target_arch = "wasm32")]
        {
            JobMetrics {
                jobs_executed: self.inline_jobs_executed.load(Ordering::Relaxed),
                steals: 0,
                worker_count: 0,
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            JobMetrics {
                jobs_executed: self.shared.jobs_executed.load(Ordering::Relaxed),
                steals: self.shared.steals.load(Ordering::Relaxed),
                worker_count: self.workers.len(),
            }
        }
    }

    /// Resets accumulated execution and steal counters to zero.
    #[inline]
    pub fn reset_metrics(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.inline_jobs_executed.store(0, Ordering::Relaxed);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.shared.jobs_executed.store(0, Ordering::Relaxed);
            self.shared.steals.store(0, Ordering::Relaxed);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn dispatcher(&self) -> JobDispatcher {
        JobDispatcher {
            shared: Arc::clone(&self.shared),
        }
    }

    #[inline]
    pub(crate) fn record_inline_job(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.inline_jobs_executed.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.shared.jobs_executed.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Schedules a job with [`JobPriority::Normal`] and returns its completion counter.
    pub fn spawn<F>(&self, f: F) -> JobCounter
    where
        F: FnOnce() + Send + 'static,
    {
        self.spawn_with_priority(JobPriority::Normal, f)
    }

    /// Schedules a job with the given `priority` and returns its completion counter.
    pub fn spawn_with_priority<F>(&self, priority: JobPriority, f: F) -> JobCounter
    where
        F: FnOnce() + Send + 'static,
    {
        let counter = JobCounter::new();
        self.spawn_with_counter(priority, &counter, f);
        counter
    }

    /// Schedules a job with the given `priority`, incrementing `counter` until completion.
    pub fn spawn_with_counter<F>(&self, priority: JobPriority, counter: &JobCounter, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        counter.add(1);
        let job = QueuedJob::new(f, counter.clone());

        #[cfg(target_arch = "wasm32")]
        {
            let _ = priority;
            job.execute();
            self.inline_jobs_executed.fetch_add(1, Ordering::Relaxed);
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.is_inline() {
                job.execute();
                self.shared.jobs_executed.fetch_add(1, Ordering::Relaxed);
                return;
            }

            if let Some(worker_id) = self.current_worker_id() {
                self.shared.push_local(worker_id, priority, job);
            } else {
                self.shared.push_global(priority, job);
            }
        }
    }

    /// Schedules a batch of jobs with the given `priority`, attaching all to `counter`.
    pub(crate) fn spawn_batch<I, F>(&self, priority: JobPriority, counter: &JobCounter, tasks: I)
    where
        I: IntoIterator<Item = F>,
        F: FnOnce() + Send + 'static,
    {
        let iter = tasks.into_iter();

        #[cfg(target_arch = "wasm32")]
        {
            let _ = priority;
            for task in iter {
                counter.add(1);
                QueuedJob::new(task, counter.clone()).execute();
                self.inline_jobs_executed.fetch_add(1, Ordering::Relaxed);
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.is_inline() {
                for task in iter {
                    counter.add(1);
                    QueuedJob::new(task, counter.clone()).execute();
                    self.shared.jobs_executed.fetch_add(1, Ordering::Relaxed);
                }
                return;
            }

            let mut queued: Vec<QueuedJob> = Vec::new();
            for task in iter {
                queued.push(QueuedJob::new(task, counter.clone()));
            }
            if queued.is_empty() {
                return;
            }
            counter.add(queued.len());
            self.shared.push_global_batch(priority, queued);
        }
    }

    /// Waits until `counter` reaches zero.
    ///
    /// If called from a worker thread owned by this [`JobSystem`], the worker
    /// cooperatively executes queued jobs while waiting to prevent deadlock.
    pub fn wait(&self, counter: &JobCounter) {
        if counter.is_done() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(worker_id) = self.current_worker_id() {
            while !counter.is_done() {
                if self.shared.shutting_down.load(Ordering::Acquire) {
                    counter.wait();
                    return;
                }
                if let Some(job) = self.shared.next_job(worker_id) {
                    job.execute();
                    self.shared.jobs_executed.fetch_add(1, Ordering::Relaxed);
                } else {
                    thread::yield_now();
                }
            }
            return;
        }
        counter.wait();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn current_worker_id(&self) -> Option<usize> {
        CURRENT_WORKER.with(|slot| match slot.get() {
            Some((id, worker_id)) if id == self.shared.system_id => Some(worker_id),
            _ => None,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for JobSystem {
    fn drop(&mut self) {
        shutdown_and_join(&self.shared, &mut self.workers);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn shutdown_and_join(shared: &SharedState, workers: &mut Vec<JoinHandle<()>>) {
    shared.shutting_down.store(true, Ordering::Release);
    {
        let mut state = lock_unpoisoned(&shared.global);
        state.shutdown = true;
        shared.cvar.notify_all();
    }
    // Drain queued jobs before joining workers so a worker waiting on a queued
    // child job cannot deadlock against `handle.join()`.
    shared.clear_all_queues();
    for handle in workers.drain(..) {
        let _ = handle.join();
    }
    shared.clear_all_queues();
}

#[cfg(not(target_arch = "wasm32"))]
fn worker_loop(shared: Arc<SharedState>, worker_id: usize) {
    CURRENT_WORKER.with(|slot| slot.set(Some((shared.system_id, worker_id))));

    loop {
        if shared.shutting_down.load(Ordering::Acquire) {
            break;
        }

        if let Some(job) = shared.next_job(worker_id) {
            job.execute();
            shared.jobs_executed.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        let mut guard = lock_unpoisoned(&shared.global);
        shared.sleeping_workers.fetch_add(1, Ordering::SeqCst);

        loop {
            if guard.shutdown {
                shared.sleeping_workers.fetch_sub(1, Ordering::SeqCst);
                CURRENT_WORKER.with(|slot| slot.set(None));
                return;
            }

            if let Some(job) = guard.queues.pop_highest() {
                shared.available_jobs.fetch_sub(1, Ordering::SeqCst);
                shared.sleeping_workers.fetch_sub(1, Ordering::SeqCst);
                drop(guard);
                job.execute();
                shared.jobs_executed.fetch_add(1, Ordering::Relaxed);
                break;
            }

            if shared.available_jobs.load(Ordering::SeqCst) > 0 {
                // Work exists in another worker's local queue; retry the steal pass.
                shared.sleeping_workers.fetch_sub(1, Ordering::SeqCst);
                break;
            }

            guard = wait_unpoisoned(&shared.cvar, guard);
        }
    }

    CURRENT_WORKER.with(|slot| slot.set(None));
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn wait_unpoisoned<'a, T>(
    cvar: &Condvar,
    guard: MutexGuard<'a, T>,
) -> MutexGuard<'a, T> {
    match cvar.wait(guard) {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn invalid_worker_count_returns_engine_error() {
        let err = JobSystem::new(usize::MAX).err();
        assert!(matches!(err, Some(EngineError::InvalidArgument(_))));
    }

    #[test]
    fn zero_workers_runs_inline_immediately() {
        let jobs = JobSystem::new(0).expect("inline scheduler should initialize");
        assert!(jobs.is_inline());
        assert_eq!(jobs.worker_count(), 0);

        let caller_thread = thread::current().id();
        let ran_on = Arc::new(Mutex::new(None));
        let ran_on_clone = Arc::clone(&ran_on);

        let counter = jobs.spawn(move || {
            *lock_unpoisoned(&ran_on_clone) = Some(thread::current().id());
        });

        assert!(counter.is_done());
        assert_eq!(counter.pending(), 0);
        assert_eq!(*lock_unpoisoned(&ran_on), Some(caller_thread));
    }

    #[test]
    fn priority_ordering_drains_critical_then_normal_then_background() {
        let jobs = JobSystem::new(1).expect("single-worker scheduler should initialize");
        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let (started_tx, started_rx) = mpsc::channel::<()>();

        // Occupy the lone worker until all prioritized jobs are queued.
        let gate_counter = jobs.spawn_with_priority(JobPriority::Critical, move || {
            let _ = started_tx.send(());
            let _ = gate_rx.recv();
        });
        started_rx.recv().expect("gate job should start");

        let order = Arc::new(Mutex::new(Vec::new()));
        let fan_in = JobCounter::new();

        for (priority, label) in [
            (JobPriority::BackgroundIo, "bg-1"),
            (JobPriority::Normal, "norm-1"),
            (JobPriority::BackgroundIo, "bg-2"),
            (JobPriority::Critical, "crit-1"),
            (JobPriority::Normal, "norm-2"),
            (JobPriority::Critical, "crit-2"),
        ] {
            let order_clone = Arc::clone(&order);
            jobs.spawn_with_counter(priority, &fan_in, move || {
                lock_unpoisoned(&order_clone).push(label);
            });
        }

        gate_tx.send(()).expect("gate should release");
        gate_counter.wait();
        fan_in.wait();

        let recorded = lock_unpoisoned(&order).clone();
        assert_eq!(
            recorded,
            vec!["crit-1", "crit-2", "norm-1", "norm-2", "bg-1", "bg-2"]
        );
    }

    #[test]
    fn counter_fan_in_and_fan_out() {
        let jobs = Arc::new(JobSystem::new(4).expect("scheduler should initialize"));
        let total = Arc::new(AtomicUsize::new(0));
        let fan_in = JobCounter::new();
        let fan_out = JobCounter::new();

        for _ in 0..8usize {
            let jobs_clone = Arc::clone(&jobs);
            let total_clone = Arc::clone(&total);
            let child_counter = fan_in.clone();
            jobs.spawn_with_counter(JobPriority::Normal, &fan_out, move || {
                for _ in 0..25usize {
                    let acc = Arc::clone(&total_clone);
                    jobs_clone.spawn_with_counter(JobPriority::Normal, &child_counter, move || {
                        acc.fetch_add(1, Ordering::Relaxed);
                    });
                }
            });
        }

        // Wait for all fan-out parents first so every child has been added to `fan_in`.
        jobs.wait(&fan_out);
        assert!(fan_out.is_done());
        assert_eq!(fan_out.pending(), 0);

        jobs.wait(&fan_in);
        assert!(fan_in.is_done());
        assert_eq!(fan_in.pending(), 0);
        assert_eq!(total.load(Ordering::Relaxed), 200);
    }

    #[test]
    fn nested_wait_on_single_worker_does_not_deadlock() {
        let jobs = Arc::new(JobSystem::new(1).expect("scheduler should initialize"));
        let jobs_clone = Arc::clone(&jobs);
        let value = Arc::new(AtomicUsize::new(0));
        let value_clone = Arc::clone(&value);

        let outer = jobs.spawn(move || {
            let inner_val = Arc::clone(&value_clone);
            let inner = jobs_clone.spawn(move || {
                inner_val.store(42, Ordering::Release);
            });
            jobs_clone.wait(&inner);
            value_clone.fetch_add(1, Ordering::AcqRel);
        });

        jobs.wait(&outer);
        assert_eq!(value.load(Ordering::Acquire), 43);
    }

    #[test]
    fn stress_ten_thousand_jobs_deadlock_free() {
        let jobs = JobSystem::new(4).expect("scheduler should initialize");
        let completed = Arc::new(AtomicUsize::new(0));
        let counter = JobCounter::new();
        let total_jobs = 10_000usize;

        for idx in 0..total_jobs {
            let priority = JobPriority::ALL[idx % JobPriority::COUNT];
            let acc = Arc::clone(&completed);
            jobs.spawn_with_counter(priority, &counter, move || {
                acc.fetch_add(1, Ordering::Relaxed);
            });
        }

        jobs.wait(&counter);
        assert!(counter.is_done());
        assert_eq!(counter.pending(), 0);
        assert_eq!(completed.load(Ordering::Relaxed), total_jobs);
    }

    #[test]
    fn drop_under_pending_work_joins_cleanly_and_releases_counters() {
        let jobs = JobSystem::new(2).expect("scheduler should initialize");
        let counter = JobCounter::new();
        let started = Arc::new(AtomicUsize::new(0));
        let (first_tx, first_rx) = mpsc::channel::<()>();

        for idx in 0..200 {
            let counter_started = Arc::clone(&started);
            let tx = if idx == 0 {
                Some(first_tx.clone())
            } else {
                None
            };
            jobs.spawn_with_counter(JobPriority::Normal, &counter, move || {
                counter_started.fetch_add(1, Ordering::Relaxed);
                if let Some(sender) = tx {
                    let _ = sender.send(());
                }
                thread::sleep(Duration::from_millis(1));
            });
        }
        drop(first_tx);

        // Ensure at least one worker is actively executing while jobs remain queued.
        first_rx.recv().expect("first job should start");

        drop(jobs);
        // Any unstarted jobs were dropped with their CounterGuard, so wait cannot hang.
        counter.wait();
        assert!(counter.is_done());
        assert!(started.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn panicking_job_does_not_kill_worker_or_stick_counter() {
        let jobs = JobSystem::new(1).expect("scheduler should initialize");

        let panic_counter = jobs.spawn(|| {
            panic!("intentional test panic");
        });
        panic_counter.wait();
        assert!(panic_counter.is_done());

        let recovered = Arc::new(AtomicBool::new(false));
        let recovered_clone = Arc::clone(&recovered);
        let follow_up = jobs.spawn(move || {
            recovered_clone.store(true, Ordering::Release);
        });
        follow_up.wait();
        assert!(recovered.load(Ordering::Acquire));
    }

    #[test]
    fn shutdown_unblocks_worker_waiting_on_queued_child_job() {
        let system_id = NEXT_SYSTEM_ID.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(SharedState::new(system_id, 1));
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let worker_shared = Arc::clone(&shared);
        let worker_handle = thread::Builder::new()
            .name("pp-worker-shutdown-test".to_owned())
            .spawn(move || worker_loop(worker_shared, 0))
            .expect("worker thread should spawn");
        let mut workers = vec![worker_handle];

        let child_counter = JobCounter::new();
        let child_counter_in_parent = child_counter.clone();
        let parent_counter = JobCounter::new();
        parent_counter.add(1);
        let shared_in_parent = Arc::clone(&shared);

        shared.push_global(
            JobPriority::Normal,
            QueuedJob::new(
                move || {
                    // Enqueue a child job that would only run if queues were not cleared.
                    child_counter_in_parent.add(1);
                    shared_in_parent.push_local(
                        0,
                        JobPriority::Normal,
                        QueuedJob::new(|| {}, child_counter_in_parent.clone()),
                    );
                    let _ = started_tx.send(());
                    let _ = proceed_rx.recv();
                    // Simulate JobSystem::wait observing shutting_down == true and waiting.
                    child_counter_in_parent.wait();
                    let _ = done_tx.send(());
                },
                parent_counter.clone(),
            ),
        );

        started_rx.recv().expect("parent job should start");
        let (joined_tx, joined_rx) = mpsc::channel::<()>();
        let shared_for_shutdown = Arc::clone(&shared);
        let shutdown_thread = thread::spawn(move || {
            // Release parent into child_counter.wait() right as shutdown begins.
            let _ = proceed_tx.send(());
            shutdown_and_join(&shared_for_shutdown, &mut workers);
            let _ = joined_tx.send(());
        });

        joined_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shutdown_and_join must not deadlock on worker waiting for queued child");
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker wait should unblock when child is cleared");
        shutdown_thread.join().expect("shutdown thread panicked");
        assert!(child_counter.is_done());
        assert!(parent_counter.is_done());
        assert_eq!(shared.available_jobs.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn work_stealing_executes_jobs_spawned_from_workers() {
        let jobs = Arc::new(JobSystem::new(4).expect("scheduler should initialize"));
        let completed = Arc::new(AtomicUsize::new(0));
        let child_counter = JobCounter::new();

        let jobs_in_worker = Arc::clone(&jobs);
        let children = child_counter.clone();
        let acc = Arc::clone(&completed);
        let root = jobs.spawn(move || {
            for _ in 0..500 {
                let acc_inner = Arc::clone(&acc);
                jobs_in_worker.spawn_with_counter(JobPriority::Normal, &children, move || {
                    acc_inner.fetch_add(1, Ordering::Relaxed);
                });
            }
            jobs_in_worker.wait(&children);
        });

        jobs.wait(&root);
        assert!(child_counter.is_done());
        assert_eq!(completed.load(Ordering::Relaxed), 500);
    }
}
