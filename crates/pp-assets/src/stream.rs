//! Priority streaming queue with ref-counted LRU budgeting and a headless
//! hot-reload trait seam.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};

use pp_base::{EngineError, EngineResult};

use crate::budget::LruBudget;
use crate::guid::AssetId;

/// Hot-reload notification emitted by a [`ReloadSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotReloadEvent {
    /// An asset's backing data changed and should be reloaded.
    Modified { id: AssetId, logical_path: String },
    /// An asset's backing data was deleted.
    Removed { id: AssetId, logical_path: String },
}

/// Pluggable seam for asset hot-reload backends (e.g. a future `notify` watcher).
///
/// Headless and shipping builds can use [`NoopReloadSource`] with zero OS
/// watcher dependencies.
pub trait ReloadSource {
    /// Drains any pending hot-reload events since the last poll.
    fn poll_events(&mut self) -> EngineResult<Vec<HotReloadEvent>>;
}

/// Default reload source that never emits events.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopReloadSource;

impl ReloadSource for NoopReloadSource {
    fn poll_events(&mut self) -> EngineResult<Vec<HotReloadEvent>> {
        Ok(Vec::new())
    }
}

/// Summary returned by [`StreamingLoader::step`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StepReport {
    pub loaded: Vec<AssetId>,
    pub evicted: Vec<AssetId>,
    pub failed: Vec<(AssetId, EngineError)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HeapItem {
    priority: i32,
    seq: u64,
    id: AssetId,
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| Reverse(self.seq).cmp(&Reverse(other.seq)))
            .then_with(|| other.id.cmp(&self.id))
    }
}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingEntry {
    seq: u64,
    priority: i32,
    estimated_bytes: u64,
    force_reload: bool,
}

#[derive(Debug, Clone, Copy)]
struct LoadedEntry {
    ref_count: u32,
    generation: u64,
    pending_remove: bool,
}

/// Priority streaming loader integrating request scheduling, ref-counted asset
/// residency, [`LruBudget`] eviction, and [`ReloadSource`] events.
#[derive(Debug)]
pub struct StreamingLoader {
    budget: LruBudget,
    queue: BinaryHeap<HeapItem>,
    pending: HashMap<AssetId, PendingEntry>,
    loaded: HashMap<AssetId, LoadedEntry>,
    next_seq: u64,
}

// The loader stays exclusively borrowed while a fetch is suspended. Removed
// requests fit back in the original queue and map without growing either.
struct PendingBatch<'a> {
    loader: &'a mut StreamingLoader,
    items: Vec<(HeapItem, PendingEntry, Option<EngineResult<u64>>)>,
}

impl Drop for PendingBatch<'_> {
    fn drop(&mut self) {
        for (item, request, _) in self.items.drain(..) {
            self.loader.pending.insert(item.id, request);
            self.loader.queue.push(item);
        }
    }
}

impl StreamingLoader {
    /// Creates a streaming loader constrained by `budget_bytes`.
    pub fn new(budget_bytes: u64) -> Self {
        Self {
            budget: LruBudget::new(budget_bytes),
            queue: BinaryHeap::new(),
            pending: HashMap::new(),
            loaded: HashMap::new(),
            next_seq: 0,
        }
    }

    /// Returns a shared reference to the underlying [`LruBudget`].
    pub fn budget(&self) -> &LruBudget {
        &self.budget
    }

    /// Returns a mutable reference to the underlying [`LruBudget`].
    pub fn budget_mut(&mut self) -> &mut LruBudget {
        &mut self.budget
    }

    /// Number of active (non-cancelled) queued requests.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Number of currently resident assets.
    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// Returns `true` if `id` is currently queued.
    pub fn is_queued(&self, id: AssetId) -> bool {
        self.pending.contains_key(&id)
    }

    /// Returns `true` if `id` is currently loaded.
    pub fn is_loaded(&self, id: AssetId) -> bool {
        self.loaded.contains_key(&id)
    }

    /// Returns the active reference count for `id` (`0` if unloaded or unpinned).
    pub fn ref_count(&self, id: AssetId) -> u32 {
        self.loaded.get(&id).map_or(0, |e| e.ref_count)
    }

    /// Returns the load generation counter for `id`, incremented on each reload.
    pub fn generation(&self, id: AssetId) -> Option<u64> {
        self.loaded.get(&id).map(|e| e.generation)
    }

    /// Enqueues an asset load request. Higher `priority` executes first; equal
    /// priorities execute in FIFO enqueue order.
    ///
    /// If `id` is already loaded, it is touched in the LRU cache and not
    /// re-queued. If `id` is already queued, its priority and byte estimate are
    /// updated.
    pub fn enqueue(&mut self, id: AssetId, priority: i32, estimated_bytes: u64) {
        if self.loaded.contains_key(&id) {
            self.budget.touch(id);
            return;
        }
        self.enqueue_internal(id, priority, estimated_bytes, false);
    }

    fn enqueue_internal(
        &mut self,
        id: AssetId,
        priority: i32,
        estimated_bytes: u64,
        force_reload: bool,
    ) {
        let (seq, merged_force_reload) = if let Some(existing) = self.pending.get(&id) {
            let merged_force_reload = existing.force_reload || force_reload;
            if existing.priority == priority
                && existing.estimated_bytes == estimated_bytes
                && existing.force_reload == merged_force_reload
            {
                return;
            }
            (existing.seq, merged_force_reload)
        } else {
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            (seq, force_reload)
        };

        self.pending.insert(
            id,
            PendingEntry {
                seq,
                priority,
                estimated_bytes,
                force_reload: merged_force_reload,
            },
        );
        self.queue.push(HeapItem { priority, seq, id });
        self.compact_queue();
    }

    fn compact_queue(&mut self) {
        // Rebuild from live requests to discard duplicate priorities as well as cancellations.
        if self.queue.len() > self.pending.len().saturating_mul(2).saturating_add(64) {
            self.queue = self
                .pending
                .iter()
                .map(|(&id, p)| HeapItem {
                    priority: p.priority,
                    seq: p.seq,
                    id,
                })
                .collect();
        }
    }

    /// Cancels a pending load request. Returns `true` if `id` was queued.
    pub fn cancel(&mut self, id: AssetId) -> bool {
        let removed = self.pending.remove(&id).is_some();
        self.compact_queue();
        removed
    }

    /// Executes up to `max_count` pending load requests using `fetcher`.
    ///
    /// `fetcher` returns the actual loaded byte size of the asset on success.
    /// After processing the batch, unreferenced assets are evicted via the
    /// [`LruBudget`] until `used_bytes <= budget_bytes` or only pinned assets
    /// remain.
    pub fn step<F>(&mut self, max_count: usize, mut fetcher: F) -> StepReport
    where
        F: FnMut(AssetId) -> EngineResult<u64>,
    {
        let mut report = StepReport::default();
        for _ in 0..max_count {
            let Some((item, _)) = self.take_request() else {
                break;
            };
            self.finish_request(item.id, fetcher(item.id), &mut report);
        }
        self.compact_queue();
        report.evicted = self.evict_to_budget();
        report
    }

    /// Fetches a batch asynchronously and commits it in priority/FIFO order.
    ///
    /// Only one fetch is in flight at a time. Dropping the future before the
    /// final commit restores the batch to the queue, including completed reads.
    /// External fetch side effects cannot be rolled back. Fetchers should allow retries.
    pub async fn step_async<F, Fut>(
        &mut self,
        max_count: usize,
        mut fetcher: F,
    ) -> EngineResult<StepReport>
    where
        F: FnMut(AssetId) -> Fut,
        Fut: std::future::Future<Output = EngineResult<u64>>,
    {
        let count = max_count.min(self.pending.len());
        let mut batch = PendingBatch {
            loader: self,
            items: Vec::new(),
        };
        batch
            .items
            .try_reserve_exact(count)
            .map_err(|_| EngineError::OutOfCapacity("stream batch allocation failed".into()))?;
        while batch.items.len() < count {
            let Some((item, request)) = batch.loader.take_request() else {
                break;
            };
            batch.items.push((item, request, None));
            let result = fetcher(item.id).await;
            if let Some((_, _, staged)) = batch.items.last_mut() {
                *staged = Some(result);
            }
        }
        let mut report = StepReport::default();
        for (item, _, result) in batch.items.drain(..) {
            if let Some(outcome) = result {
                batch.loader.finish_request(item.id, outcome, &mut report);
            }
        }
        batch.loader.compact_queue();
        report.evicted = batch.loader.evict_to_budget();
        Ok(report)
    }

    fn take_request(&mut self) -> Option<(HeapItem, PendingEntry)> {
        loop {
            let item = self.queue.pop()?;
            let Some(&pending) = self.pending.get(&item.id) else {
                continue; // cancelled lazily
            };
            if pending.seq != item.seq || pending.priority != item.priority {
                continue; // stale entry superseded by priority update
            }
            self.pending.remove(&item.id);

            if !pending.force_reload && self.loaded.contains_key(&item.id) {
                self.budget.touch(item.id);
                continue;
            }

            return Some((item, pending));
        }
    }

    fn finish_request(&mut self, id: AssetId, result: EngineResult<u64>, report: &mut StepReport) {
        match result {
            Ok(actual_bytes) => {
                self.budget.register(id, actual_bytes);
                let entry = self.loaded.entry(id).or_insert(LoadedEntry {
                    ref_count: 0,
                    generation: 0,
                    pending_remove: false,
                });
                entry.generation = entry.generation.saturating_add(1);
                entry.pending_remove = false;
                report.loaded.push(id);
            }
            Err(err) => {
                report.failed.push((id, err));
            }
        }
    }

    // Used only by the immutable pack resolver after transactional preflight.
    pub(crate) fn insert_resident(&mut self, id: AssetId, bytes: u64) {
        self.cancel(id);
        self.finish_request(id, Ok(bytes), &mut StepReport::default());
    }
    /// Acquires a pin on a loaded asset, preventing LRU eviction until released.
    pub fn acquire(&mut self, id: AssetId) -> EngineResult<u32> {
        let entry = self
            .loaded
            .get_mut(&id)
            .ok_or_else(|| EngineError::NotFound(format!("asset {id} is not loaded")))?;
        let next = entry.ref_count.checked_add(1).ok_or_else(|| {
            EngineError::OutOfCapacity(format!("ref count overflow for asset {id}"))
        })?;
        entry.ref_count = next;
        self.budget.touch(id);
        Ok(next)
    }

    /// Releases a pin on a loaded asset.
    ///
    /// If the asset was marked removed by a hot-reload event and its reference
    /// count reaches zero, it is immediately evicted from residency and budget.
    pub fn release(&mut self, id: AssetId) -> EngineResult<u32> {
        let (next, should_remove) = {
            let entry = self
                .loaded
                .get_mut(&id)
                .ok_or_else(|| EngineError::NotFound(format!("asset {id} is not loaded")))?;
            if entry.ref_count == 0 {
                return Err(EngineError::InvalidArgument(format!(
                    "ref count underflow for asset {id}"
                )));
            }
            entry.ref_count -= 1;
            (
                entry.ref_count,
                entry.ref_count == 0 && entry.pending_remove,
            )
        };

        if should_remove {
            self.loaded.remove(&id);
            self.budget.remove(id);
        } else {
            self.budget.touch(id);
        }
        Ok(next)
    }

    /// Evicts unreferenced assets until `used_bytes <= budget_bytes` or only
    /// pinned assets remain.
    pub fn evict_to_budget(&mut self) -> Vec<AssetId> {
        let loaded = &self.loaded;
        let evicted = self
            .budget
            .evict_to_budget_with(|id| loaded.get(&id).is_some_and(|e| e.ref_count == 0));
        for &id in &evicted {
            self.loaded.remove(&id);
        }
        evicted
    }

    /// Polls `source` for hot-reload events and updates streaming state.
    ///
    /// Modified loaded assets are scheduled for forced reload (preserving active
    /// reference counts and bumping `generation` once reloaded). Removed assets
    /// are cancelled if queued, evicted immediately if unreferenced, or marked
    /// for removal upon final [`Self::release`].
    pub fn apply_hot_reload(
        &mut self,
        source: &mut dyn ReloadSource,
    ) -> EngineResult<Vec<HotReloadEvent>> {
        let events = source.poll_events()?;
        for event in &events {
            match event {
                HotReloadEvent::Modified { id, .. } => {
                    if let Some(entry) = self.loaded.get_mut(id) {
                        entry.pending_remove = false;
                        let estimate = self.budget.size_of(*id).unwrap_or(0);
                        self.enqueue_internal(*id, i32::MAX, estimate, true);
                    } else if let Some(&pending) = self.pending.get(id) {
                        self.enqueue_internal(*id, pending.priority, pending.estimated_bytes, true);
                    }
                }
                HotReloadEvent::Removed { id, .. } => {
                    self.cancel(*id);
                    if let Some(entry) = self.loaded.get_mut(id) {
                        if entry.ref_count == 0 {
                            self.loaded.remove(id);
                            self.budget.remove(*id);
                        } else {
                            entry.pending_remove = true;
                        }
                    }
                }
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct MockReloadSource {
        events: VecDeque<Vec<HotReloadEvent>>,
    }

    impl ReloadSource for MockReloadSource {
        fn poll_events(&mut self) -> EngineResult<Vec<HotReloadEvent>> {
            Ok(self.events.pop_front().unwrap_or_default())
        }
    }

    #[test]
    fn step_orders_by_priority_then_fifo_and_respects_cancel() {
        let mut loader = StreamingLoader::new(1024);
        let low = AssetId(1);
        let high_a = AssetId(2);
        let high_b = AssetId(3);
        let cancelled = AssetId(4);

        loader.enqueue(low, 1, 100);
        loader.enqueue(high_a, 10, 100);
        loader.enqueue(cancelled, 20, 100);
        loader.enqueue(high_b, 10, 100);
        assert!(loader.cancel(cancelled));
        assert!(!loader.cancel(cancelled));
        assert_eq!(loader.pending_count(), 3);

        let report = loader.step(2, |_| Ok(100));
        assert_eq!(report.loaded, vec![high_a, high_b]);
        assert!(report.failed.is_empty());
        assert_eq!(loader.pending_count(), 1);
        assert_eq!(loader.loaded_count(), 2);

        let report2 = loader.step(5, |_| Ok(100));
        assert_eq!(report2.loaded, vec![low]);
        assert_eq!(loader.pending_count(), 0);
        assert_eq!(loader.loaded_count(), 3);
    }

    #[test]
    fn priority_update_promotes_queued_asset() {
        let mut loader = StreamingLoader::new(1024);
        let a = AssetId(1);
        let b = AssetId(2);

        loader.enqueue(a, 1, 100);
        loader.enqueue(b, 5, 100);
        loader.enqueue(a, 100, 100);

        let report = loader.step(1, |_| Ok(100));
        assert_eq!(report.loaded, vec![a]);
    }

    #[test]
    fn acquire_and_release_pin_assets_against_lru_eviction() {
        let mut loader = StreamingLoader::new(200);
        let a = AssetId(1);
        let b = AssetId(2);
        let c = AssetId(3);

        loader.enqueue(a, 10, 100);
        loader.enqueue(b, 5, 100);
        let _ = loader.step(2, |_| Ok(100));

        assert_eq!(loader.acquire(a).expect("acquire a"), 1);
        assert_eq!(loader.ref_count(a), 1);

        loader.enqueue(c, 1, 100);
        let report = loader.step(1, |_| Ok(100));
        // Even though `a` is older, it is pinned, so `b` must be evicted.
        assert_eq!(report.evicted, vec![b]);
        assert!(loader.is_loaded(a));
        assert!(loader.is_loaded(c));
        assert!(!loader.is_loaded(b));

        assert_eq!(loader.release(a).expect("release a"), 0);
        assert!(loader.release(a).is_err());
    }

    #[test]
    fn hot_reload_reloads_modified_and_defers_removed_while_pinned() {
        let mut loader = StreamingLoader::new(1024);
        let tex = AssetId::from_path("tex/hero.png");
        let audio = AssetId::from_path("audio/boom.wav");

        loader.enqueue(tex, 1, 100);
        loader.enqueue(audio, 1, 50);
        let _ = loader.step(2, |id| Ok(if id == tex { 100 } else { 50 }));
        assert_eq!(loader.generation(tex), Some(1));
        assert_eq!(loader.acquire(tex).expect("pin tex"), 1);
        assert_eq!(loader.acquire(audio).expect("pin audio"), 1);

        let mut source = MockReloadSource {
            events: VecDeque::from([vec![
                HotReloadEvent::Modified {
                    id: tex,
                    logical_path: "tex/hero.png".to_owned(),
                },
                HotReloadEvent::Removed {
                    id: audio,
                    logical_path: "audio/boom.wav".to_owned(),
                },
            ]]),
        };

        let events = loader.apply_hot_reload(&mut source).expect("poll");
        assert_eq!(events.len(), 2);
        assert!(loader.is_queued(tex));
        assert!(loader.is_loaded(audio)); // still pinned

        let report = loader.step(1, |_| Ok(150));
        assert_eq!(report.loaded, vec![tex]);
        assert_eq!(loader.generation(tex), Some(2));
        assert_eq!(loader.ref_count(tex), 1);
        assert_eq!(loader.budget().size_of(tex), Some(150));

        // Releasing final ref on removed asset evicts it immediately.
        assert_eq!(loader.release(audio).expect("release audio"), 0);
        assert!(!loader.is_loaded(audio));
        assert_eq!(loader.budget().size_of(audio), None);

        let mut noop = NoopReloadSource;
        assert!(loader.apply_hot_reload(&mut noop).expect("noop").is_empty());
    }

    #[test]
    fn enqueue_update_preserves_pending_force_reload_flag() {
        let mut loader = StreamingLoader::new(1024);
        let tex = AssetId::from_path("tex/reloaded.png");

        // Enqueue an asset that is not yet loaded, then mark it Modified via hot reload.
        loader.enqueue(tex, 1, 64);
        let mut source = MockReloadSource {
            events: VecDeque::from([vec![HotReloadEvent::Modified {
                id: tex,
                logical_path: "tex/reloaded.png".to_owned(),
            }]]),
        };
        let _ = loader.apply_hot_reload(&mut source).expect("poll");
        assert!(loader.pending.get(&tex).expect("pending").force_reload);

        // Reprioritizing the pending entry via `enqueue` must preserve `force_reload`.
        loader.enqueue(tex, 10, 128);
        let pending = loader.pending.get(&tex).expect("pending after update");
        assert!(pending.force_reload);
        assert_eq!(pending.priority, 10);
        assert_eq!(pending.estimated_bytes, 128);

        let report = loader.step(1, |_| Ok(128));
        assert_eq!(report.loaded, vec![tex]);
        assert_eq!(loader.generation(tex), Some(1));
        assert_eq!(loader.budget().size_of(tex), Some(128));
    }

    #[test]
    fn pending_churn_is_bounded_and_preserves_fifo() {
        let mut loader = StreamingLoader::new(2);
        for i in 0..10_000 {
            loader.enqueue(AssetId(1), i, 1);
            loader.enqueue(AssetId(2), i, 1);
            loader.enqueue(AssetId(3), i, 1);
            assert!(loader.cancel(AssetId(3)));
            assert!(loader.queue.len() <= 72);
        }
        assert_eq!(loader.step(3, |_| Ok(1)).loaded, [AssetId(1), AssetId(2)]);
        for i in 3..4096 {
            loader.enqueue(AssetId(i), 0, 1);
            assert_eq!(loader.step(1, |_| Ok(1)).evicted, [AssetId(i - 2)]);
            assert_eq!(loader.budget().used_bytes(), 2);
        }
    }
    #[test]
    fn cancelled_reload_preserves_generation_pins_and_priority() -> EngineResult<()> {
        use std::task::{Context, Waker};
        let mut loader = StreamingLoader::new(8);
        let id = AssetId(1);
        loader.enqueue(id, 1, 8);
        loader.step(1, |_| Ok(8));
        loader.acquire(id)?;
        loader.enqueue(AssetId(2), 10, 8);
        let mut source = MockReloadSource {
            events: VecDeque::from([vec![HotReloadEvent::Modified {
                id,
                logical_path: "fixture".into(),
            }]]),
        };
        loader.apply_hot_reload(&mut source)?;
        {
            let mut task = std::pin::pin!(loader.step_async(usize::MAX, |key| async move {
                if key != id {
                    std::future::pending::<()>().await;
                }
                Ok(4)
            }));
            assert!(
                task.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(loader.budget().size_of(id), Some(8));
        assert_eq!(loader.generation(id), Some(1));
        assert_eq!(loader.ref_count(id), 1);
        assert_eq!(loader.pending_count(), 2);
        let report = loader.step(2, |_| Ok(6));
        assert_eq!(report.loaded, [id, AssetId(2)]);
        assert_eq!(report.evicted, [AssetId(2)]);
        assert_eq!(loader.generation(id), Some(2));
        assert_eq!(loader.release(id)?, 0);
        Ok(())
    }

    #[test]
    fn cancelled_async_batch_retries_in_original_order() {
        use std::task::{Context, Poll, Waker};
        let mut loader = StreamingLoader::new(4);
        for i in 1..=3 {
            loader.enqueue(AssetId(i), 1, 1);
        }
        {
            let mut task = std::pin::pin!(loader.step_async(3, |id| async move {
                if id == AssetId(2) {
                    std::future::pending::<()>().await;
                }
                Ok(1)
            }));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(matches!(task.as_mut().poll(&mut cx), Poll::Pending));
        }
        assert_eq!(loader.pending_count(), 3);
        assert_eq!(loader.loaded_count(), 0);
        assert_eq!(loader.budget().used_bytes(), 0);
        assert_eq!(
            loader.step(3, |_| Ok(1)).loaded,
            [AssetId(1), AssetId(2), AssetId(3)]
        );
    }

    #[test]
    fn repeated_cancelled_batches_preserve_pins_budget_and_replay() -> EngineResult<()> {
        use std::task::{Context, Poll, Waker};
        let pinned = AssetId(0);
        let mut expected = StreamingLoader::new(24);
        let mut actual = StreamingLoader::new(24);
        for loader in [&mut expected, &mut actual] {
            loader.enqueue(pinned, 0, 8);
            loader.step(1, |_| Ok(8));
            loader.acquire(pinned)?;
        }
        let fetch = |id: AssetId| {
            if id.0.is_multiple_of(17) {
                Err(EngineError::Io("fixture".into()))
            } else {
                Ok(1 + (id.0 % 7) as u64)
            }
        };
        for tick in 0..512u128 {
            let ids = std::array::from_fn::<_, 4, _>(|i| AssetId(4 * tick + i as u128 + 1));
            for loader in [&mut expected, &mut actual] {
                for (index, id) in ids.into_iter().enumerate() {
                    loader.enqueue(id, (index % 2) as i32, 4);
                    loader.enqueue(id, 2, 4);
                    loader.enqueue(id, 1, 4);
                }
            }
            let before = actual.budget().used_bytes();
            let before_loaded = actual.loaded_count();
            // Cancel after a different number of completed reads on each tick.
            let mut calls = 0;
            {
                let mut task = std::pin::pin!(actual.step_async(4, |id| {
                    let suspend = calls == (tick % 4) as usize;
                    calls += 1;
                    async move {
                        if suspend {
                            std::future::pending::<()>().await;
                        }
                        fetch(id)
                    }
                }));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(matches!(task.as_mut().poll(&mut cx), Poll::Pending));
            }
            assert_eq!(calls, (tick % 4) as usize + 1);
            assert_eq!(actual.pending_count(), 4);
            assert_eq!(actual.loaded_count(), before_loaded);
            assert_eq!(actual.budget().used_bytes(), before);
            assert_eq!(actual.ref_count(pinned), 1);
            assert_eq!(actual.generation(pinned), Some(1));
            assert!(actual.queue.len() <= actual.pending_count() * 2 + 64);
            let expected_report = expected.step(4, fetch);
            let actual_report = {
                let mut task =
                    std::pin::pin!(actual.step_async(4, |id| std::future::ready(fetch(id))));
                let mut cx = Context::from_waker(Waker::noop());
                let Poll::Ready(report) = task.as_mut().poll(&mut cx) else {
                    return Err(EngineError::Io("ready batch did not finish".into()));
                };
                report?
            };
            assert_eq!(actual_report, expected_report);
            assert_eq!(actual.pending_count(), 0);
            assert_eq!(actual.loaded_count(), expected.loaded_count());
            assert_eq!(actual.budget().used_bytes(), expected.budget().used_bytes());
            assert!(actual.budget().used_bytes() <= 24);
            assert_eq!(actual.budget().size_of(pinned), Some(8));
        }
        assert_eq!(actual.release(pinned)?, 0);
        Ok(())
    }

    #[test]
    fn async_soak_matches_sync_failure_and_eviction_replay() -> EngineResult<()> {
        use std::task::{Context, Poll, Waker};
        let mut sync = StreamingLoader::new(64);
        let mut asynchronous = StreamingLoader::new(64);
        let fetch = |id: AssetId| {
            if id.0.is_multiple_of(17) {
                Err(EngineError::Io("fixture".into()))
            } else {
                Ok(1 + (id.0 % 7) as u64)
            }
        };
        for tick in 0..4096u128 {
            for i in 0..4 {
                let id = AssetId(4 * tick + i);
                for loader in [&mut sync, &mut asynchronous] {
                    loader.enqueue(id, (i % 2) as i32, 4);
                }
            }
            let expected = sync.step(4, fetch);
            let actual = {
                let mut task = std::pin::pin!(asynchronous.step_async(4, |id| {
                    let mut ready = false;
                    std::future::poll_fn(move |cx| {
                        if ready {
                            return Poll::Ready(fetch(id));
                        }
                        ready = true;
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    })
                }));
                let mut cx = Context::from_waker(Waker::noop());
                for _ in 0..4 {
                    assert!(task.as_mut().poll(&mut cx).is_pending());
                }
                let Poll::Ready(report) = task.as_mut().poll(&mut cx) else {
                    return Err(EngineError::Io("batch failed to finish".into()));
                };
                report?
            };
            assert_eq!(actual, expected);
            assert_eq!(
                asynchronous.budget().used_bytes(),
                sync.budget().used_bytes()
            );
            assert!(asynchronous.budget().used_bytes() <= 64);
            assert!(asynchronous.loaded_count() <= 64);
            assert_eq!(asynchronous.pending_count(), 0);
        }
        Ok(())
    }
}
