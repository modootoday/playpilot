//! Frame telemetry, profiler plug-in seam, and bounded crash ring buffer.

use std::collections::VecDeque;
use std::fmt::Write as _;

/// Per-frame timing and workload metrics emitted by the engine loop.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FrameStats {
    /// Monotonically increasing frame counter.
    pub frame_index: u64,
    /// Fixed-tick simulation time spent during the frame, in milliseconds.
    pub sim_dt_ms: f32,
    /// Render submission time spent during the frame, in milliseconds.
    pub render_dt_ms: f32,
    /// Total draw calls submitted during the frame.
    pub draw_calls: u32,
    /// Total triangles submitted during the frame.
    pub triangles: u64,
    /// Number of active ECS entities at the end of the frame.
    pub entity_count: u32,
}

/// Sink interface for pluggable frame and scope profilers (for example Tracy).
pub trait ProfilerSink: Send + Sync {
    /// Marks the beginning of a named scope.
    fn begin_span(&self, name: &'static str);

    /// Marks the end of a named scope.
    fn end_span(&self, name: &'static str);

    /// Records frame-level telemetry metrics.
    fn record_frame_stats(&self, _stats: &FrameStats) {}
}

/// Zero-overhead no-op profiler sink used when no external profiler is attached.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopProfiler;

impl ProfilerSink for NoopProfiler {
    #[inline]
    fn begin_span(&self, _name: &'static str) {}

    #[inline]
    fn end_span(&self, _name: &'static str) {}
}

/// RAII scope guard that pairs [`ProfilerSink::begin_span`] with [`ProfilerSink::end_span`].
pub struct ProfilerSpan<'a, S: ProfilerSink + ?Sized> {
    sink: &'a S,
    name: &'static str,
}

impl<'a, S: ProfilerSink + ?Sized> ProfilerSpan<'a, S> {
    /// Opens a profiling span on `sink`.
    #[inline]
    pub fn new(sink: &'a S, name: &'static str) -> Self {
        sink.begin_span(name);
        Self { sink, name }
    }
}

impl<S: ProfilerSink + ?Sized> Drop for ProfilerSpan<'_, S> {
    #[inline]
    fn drop(&mut self) {
        self.sink.end_span(self.name);
    }
}

/// Diagnostic severity level for crash ring buffer records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Informational lifecycle event.
    Info,
    /// Recoverable anomaly or degraded path.
    Warn,
    /// Subsystem error that did not terminate the host process.
    Error,
    /// Unrecoverable fault preceding shutdown or quarantine.
    Fatal,
}

impl Severity {
    /// Returns the lowercase canonical label for JSON serialization and logs.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Fatal => "fatal",
        }
    }
}

/// Single diagnostic breadcrumb recorded in a [`CrashRingBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashEntry {
    /// Timestamp in milliseconds from an engine-defined monotonic clock.
    pub timestamp_ms: u64,
    /// Severity level of the entry.
    pub severity: Severity,
    /// Originating subsystem or crate name.
    pub component: String,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl CrashEntry {
    /// Creates a new diagnostic entry.
    pub fn new(
        timestamp_ms: u64,
        severity: Severity,
        component: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            timestamp_ms,
            severity,
            component: component.into(),
            message: message.into(),
        }
    }

    /// Formats this entry as a compact RFC 8259 JSON object.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        let _ = write!(
            out,
            "{{\"timestamp_ms\":{},\"severity\":\"{}\",\"component\":\"",
            self.timestamp_ms,
            self.severity.as_str()
        );
        push_json_escaped(out, &self.component);
        out.push_str("\",\"message\":\"");
        push_json_escaped(out, &self.message);
        out.push_str("\"}");
    }
}

/// Bounded chronological ring buffer of recent [`CrashEntry`] breadcrumbs.
#[derive(Debug, Clone)]
pub struct CrashRingBuffer {
    entries: VecDeque<CrashEntry>,
    capacity: usize,
}

impl CrashRingBuffer {
    /// Creates a ring buffer retaining at most `capacity` most recent entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Appends an entry, evicting the oldest entry if the buffer is at capacity.
    pub fn push(&mut self, entry: CrashEntry) {
        if self.capacity == 0 {
            return;
        }
        if self.entries.len() == self.capacity {
            let _ = self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Returns the number of entries currently stored.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no entries are stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the maximum number of entries retained before wrapping.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Clears all stored entries.
    #[inline]
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Iterates over stored entries from oldest to newest.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = &CrashEntry> {
        self.entries.iter()
    }

    /// Exports all stored entries as a compact RFC 8259 JSON array.
    pub fn to_json(&self) -> String {
        let mut out = String::from("[");
        for (idx, entry) in self.entries.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            entry.write_json(&mut out);
        }
        out.push(']');
        out
    }
}

fn push_json_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingProfiler {
        events: Mutex<Vec<(&'static str, &'static str)>>,
    }

    impl ProfilerSink for RecordingProfiler {
        fn begin_span(&self, name: &'static str) {
            if let Ok(mut events) = self.events.lock() {
                events.push(("begin", name));
            }
        }

        fn end_span(&self, name: &'static str) {
            if let Ok(mut events) = self.events.lock() {
                events.push(("end", name));
            }
        }
    }

    #[test]
    fn profiler_span_pairs_begin_and_end_and_noop_compiles() {
        let noop = NoopProfiler;
        {
            let _span = ProfilerSpan::new(&noop, "noop_frame");
            noop.record_frame_stats(&FrameStats::default());
        }

        let recorder = RecordingProfiler {
            events: Mutex::new(Vec::new()),
        };
        {
            let _span = ProfilerSpan::new(&recorder, "sim_step");
        }
        let events = recorder.events.lock().unwrap().clone();
        assert_eq!(events, vec![("begin", "sim_step"), ("end", "sim_step")]);
    }

    #[test]
    fn crash_ring_buffer_wraps_chronologically_and_escapes_json() {
        let mut ring = CrashRingBuffer::new(2);
        ring.push(CrashEntry::new(1, Severity::Info, "pp-base", "boot"));
        ring.push(CrashEntry::new(
            2,
            Severity::Warn,
            "pp-assets",
            "bad \"magic\"\nline2\\end\x07",
        ));
        ring.push(CrashEntry::new(3, Severity::Fatal, "pp-script", "oom"));

        assert_eq!(ring.len(), 2);
        assert_eq!(ring.capacity(), 2);
        let timestamps: Vec<u64> = ring.iter().map(|e| e.timestamp_ms).collect();
        assert_eq!(timestamps, vec![2, 3]);

        let json = ring.to_json();
        assert_eq!(
            json,
            "[{\"timestamp_ms\":2,\"severity\":\"warn\",\"component\":\"pp-assets\",\"message\":\"bad \\\"magic\\\"\\nline2\\\\end\\u0007\"},{\"timestamp_ms\":3,\"severity\":\"fatal\",\"component\":\"pp-script\",\"message\":\"oom\"}]"
        );

        ring.clear();
        assert!(ring.is_empty());
        assert_eq!(ring.to_json(), "[]");
    }

    #[test]
    fn zero_capacity_crash_ring_buffer_ignores_entries() {
        let mut ring = CrashRingBuffer::new(0);
        ring.push(CrashEntry::new(1, Severity::Error, "pp-base", "ignored"));
        assert!(ring.is_empty());
        assert_eq!(ring.to_json(), "[]");
    }
}
