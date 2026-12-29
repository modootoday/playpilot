//! Engine-owned headless inspector view models for studio UI binding.
//!
//! These structs intentionally carry no GPU, windowing, or `egui` dependencies
//! so they can be updated by the engine loop and verified in headless CI.

use std::collections::VecDeque;

use pp_base::FrameStats;
use serde::{Deserialize, Serialize};

/// Default frame sample count retained by [`ProfilerHistory`] (4 seconds at 60 Hz).
pub const DEFAULT_PROFILER_CAPACITY: usize = 240;

/// Default event count retained by [`HotReloadMonitor`].
pub const DEFAULT_HOT_RELOAD_CAPACITY: usize = 64;

/// Bounded ring buffer of [`FrameStats`] telemetry snapshots with summary metrics.
#[derive(Debug, Clone)]
pub struct ProfilerHistory {
    samples: VecDeque<FrameStats>,
    capacity: usize,
}

impl ProfilerHistory {
    /// Creates a new profiler history retaining at most `capacity` frames.
    pub fn new(capacity: usize) -> Self {
        Self {
            samples: VecDeque::with_capacity(capacity.min(DEFAULT_PROFILER_CAPACITY)),
            capacity,
        }
    }

    /// Appends a frame sample, evicting the oldest sample when at capacity.
    pub fn push(&mut self, stats: FrameStats) {
        if self.capacity == 0 {
            return;
        }
        if self.samples.len() == self.capacity {
            let _ = self.samples.pop_front();
        }
        self.samples.push_back(stats);
    }

    /// Returns the most recently pushed sample, if any.
    #[inline]
    pub fn latest(&self) -> Option<&FrameStats> {
        self.samples.back()
    }

    /// Iterates over stored frame samples from oldest to newest.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &FrameStats> {
        self.samples.iter()
    }

    /// Returns the number of stored frame samples.
    #[inline]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Returns `true` if no frame samples are stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Returns the maximum number of frame samples retained.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Clears all stored frame samples.
    #[inline]
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Computes the arithmetic mean total frame time (`sim_dt_ms + render_dt_ms`)
    /// in milliseconds across all stored samples.
    ///
    /// Returns `0.0` when the history is empty.
    pub fn avg_frame_ms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = self
            .samples
            .iter()
            .map(|s| f64::from(s.sim_dt_ms + s.render_dt_ms))
            .sum();
        (sum / self.samples.len() as f64) as f32
    }

    /// Computes the nearest-rank 99th percentile total frame time
    /// (`sim_dt_ms + render_dt_ms`) in milliseconds across all stored samples.
    ///
    /// Returns `0.0` when the history is empty.
    pub fn p99_frame_ms(&self) -> f32 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let mut times: Vec<f32> = self
            .samples
            .iter()
            .map(|s| s.sim_dt_ms + s.render_dt_ms)
            .collect();
        times.sort_by(f32::total_cmp);
        let rank = (times.len() * 99)
            .div_ceil(100)
            .saturating_sub(1)
            .min(times.len() - 1);
        times[rank]
    }

    /// Returns the peak `draw_calls` count observed across stored samples.
    ///
    /// Returns `0` when the history is empty.
    pub fn peak_draw_calls(&self) -> u32 {
        self.samples.iter().map(|s| s.draw_calls).max().unwrap_or(0)
    }
}

impl Default for ProfilerHistory {
    #[inline]
    fn default() -> Self {
        Self::new(DEFAULT_PROFILER_CAPACITY)
    }
}

/// Snapshot view model describing a single compiled render-graph pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderGraphPassView {
    /// Human-readable pass name.
    pub name: String,
    /// Number of synchronization barriers inserted for this pass.
    pub barrier_count: u32,
    /// Logical transient resource bytes required by this pass.
    pub transient_bytes: u64,
    /// Physical aliased memory bytes occupied by this pass after lifetime aliasing.
    pub aliased_bytes: u64,
}

impl RenderGraphPassView {
    /// Creates a new render-graph pass snapshot entry.
    pub fn new(
        name: impl Into<String>,
        barrier_count: u32,
        transient_bytes: u64,
        aliased_bytes: u64,
    ) -> Self {
        Self {
            name: name.into(),
            barrier_count,
            transient_bytes,
            aliased_bytes,
        }
    }
}

/// Inspector view model holding the latest render-graph DAG snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RenderGraphInspector {
    frame_index: u64,
    passes: Vec<RenderGraphPassView>,
}

impl RenderGraphInspector {
    /// Creates an empty render-graph inspector snapshot.
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the stored snapshot with passes compiled for `frame_index`.
    pub fn update(&mut self, frame_index: u64, passes: Vec<RenderGraphPassView>) {
        self.frame_index = frame_index;
        self.passes = passes;
    }

    /// Clears all stored pass entries and resets the frame index to zero.
    pub fn clear(&mut self) {
        self.frame_index = 0;
        self.passes.clear();
    }

    /// Returns the frame index associated with the current snapshot.
    #[inline]
    pub const fn frame_index(&self) -> u64 {
        self.frame_index
    }

    /// Returns the pass entries in execution order.
    #[inline]
    pub fn passes(&self) -> &[RenderGraphPassView] {
        &self.passes
    }

    /// Returns the total barrier count across all passes in the snapshot.
    pub fn total_barriers(&self) -> u32 {
        self.passes
            .iter()
            .fold(0u32, |acc, pass| acc.saturating_add(pass.barrier_count))
    }

    /// Returns the total logical transient bytes across all passes.
    pub fn total_transient_bytes(&self) -> u64 {
        self.passes
            .iter()
            .fold(0u64, |acc, pass| acc.saturating_add(pass.transient_bytes))
    }

    /// Returns the total physical aliased bytes across all passes.
    pub fn total_aliased_bytes(&self) -> u64 {
        self.passes
            .iter()
            .fold(0u64, |acc, pass| acc.saturating_add(pass.aliased_bytes))
    }

    /// Returns bytes saved by transient resource aliasing (`transient - aliased`).
    pub fn aliasing_savings_bytes(&self) -> u64 {
        self.total_transient_bytes()
            .saturating_sub(self.total_aliased_bytes())
    }
}

/// Asset category tracked by [`HotReloadMonitor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HotReloadKind {
    /// Compiled shader or pipeline module.
    Shader,
    /// Embedded Luau gameplay or editor script.
    Script,
    /// General cooked or raw content asset.
    Asset,
}

/// Status record emitted when a hot-reload attempt completes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotReloadStatusEntry {
    /// Logical asset path or identifier that was reloaded.
    pub target: String,
    /// Category of the reloaded resource.
    pub kind: HotReloadKind,
    /// Monotonic engine timestamp in milliseconds.
    pub timestamp_ms: u64,
    /// `true` if the reload succeeded and swapped cleanly.
    pub succeeded: bool,
    /// Diagnostic error text when `succeeded` is `false`.
    pub error: Option<String>,
}

impl HotReloadStatusEntry {
    /// Creates a successful hot-reload status entry.
    pub fn success(target: impl Into<String>, kind: HotReloadKind, timestamp_ms: u64) -> Self {
        Self {
            target: target.into(),
            kind,
            timestamp_ms,
            succeeded: true,
            error: None,
        }
    }

    /// Creates a failed hot-reload status entry carrying an error diagnostic.
    pub fn failure(
        target: impl Into<String>,
        kind: HotReloadKind,
        timestamp_ms: u64,
        error: impl Into<String>,
    ) -> Self {
        Self {
            target: target.into(),
            kind,
            timestamp_ms,
            succeeded: false,
            error: Some(error.into()),
        }
    }
}

/// Bounded chronological feed of shader, script, and asset hot-reload outcomes.
#[derive(Debug, Clone)]
pub struct HotReloadMonitor {
    entries: VecDeque<HotReloadStatusEntry>,
    capacity: usize,
}

impl HotReloadMonitor {
    /// Creates a new monitor retaining at most `capacity` recent entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity.min(DEFAULT_HOT_RELOAD_CAPACITY)),
            capacity,
        }
    }

    /// Records a completed reload entry, evicting the oldest if at capacity.
    pub fn push(&mut self, entry: HotReloadStatusEntry) {
        if self.capacity == 0 {
            return;
        }
        if self.entries.len() == self.capacity {
            let _ = self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Convenience helper recording a successful hot-reload event.
    pub fn record_success(
        &mut self,
        target: impl Into<String>,
        kind: HotReloadKind,
        timestamp_ms: u64,
    ) {
        self.push(HotReloadStatusEntry::success(target, kind, timestamp_ms));
    }

    /// Convenience helper recording a failed hot-reload event.
    pub fn record_error(
        &mut self,
        target: impl Into<String>,
        kind: HotReloadKind,
        timestamp_ms: u64,
        error: impl Into<String>,
    ) {
        self.push(HotReloadStatusEntry::failure(
            target,
            kind,
            timestamp_ms,
            error,
        ));
    }

    /// Iterates over stored entries from oldest to newest.
    #[inline]
    pub fn entries(&self) -> impl Iterator<Item = &HotReloadStatusEntry> {
        self.entries.iter()
    }

    /// Returns the most recent reload status entry, if any.
    #[inline]
    pub fn latest(&self) -> Option<&HotReloadStatusEntry> {
        self.entries.back()
    }

    /// Returns the number of stored entries.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no reload entries are stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the maximum number of entries retained.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Counts successful reload entries currently retained.
    pub fn success_count(&self) -> usize {
        self.entries.iter().filter(|e| e.succeeded).count()
    }

    /// Counts failed reload entries currently retained.
    pub fn error_count(&self) -> usize {
        self.entries.iter().filter(|e| !e.succeeded).count()
    }

    /// Clears all stored reload status entries.
    #[inline]
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl Default for HotReloadMonitor {
    #[inline]
    fn default() -> Self {
        Self::new(DEFAULT_HOT_RELOAD_CAPACITY)
    }
}

/// Panel visibility flags describing the native studio editor dock layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorDockLayout {
    /// Scene entity hierarchy tree panel.
    pub hierarchy: bool,
    /// Selected entity component inspector panel.
    pub inspector: bool,
    /// Main 3D/2D viewport panel.
    pub viewport: bool,
    /// Frame timing and workload profiler panel.
    pub profiler: bool,
    /// Render-graph DAG and transient memory aliasing inspector panel.
    pub render_graph: bool,
    /// Shader and script hot-reload status monitor panel.
    pub hot_reload: bool,
    /// Physics and gameplay hitbox debug overlay toggle.
    pub hitbox_debug: bool,
}

impl EditorDockLayout {
    /// Returns a layout with every studio panel and debug overlay visible.
    #[inline]
    pub const fn all_visible() -> Self {
        Self {
            hierarchy: true,
            inspector: true,
            viewport: true,
            profiler: true,
            render_graph: true,
            hot_reload: true,
            hitbox_debug: true,
        }
    }

    /// Returns a minimal authoring layout showing only hierarchy, inspector, and viewport.
    #[inline]
    pub const fn minimal() -> Self {
        Self {
            hierarchy: true,
            inspector: true,
            viewport: true,
            profiler: false,
            render_graph: false,
            hot_reload: false,
            hitbox_debug: false,
        }
    }
}

impl Default for EditorDockLayout {
    #[inline]
    fn default() -> Self {
        Self {
            hierarchy: true,
            inspector: true,
            viewport: true,
            profiler: true,
            render_graph: true,
            hot_reload: true,
            hitbox_debug: false,
        }
    }
}
