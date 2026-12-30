//! Configuration, identifiers, value types, and health state for scripts.

use std::fmt;
use std::time::Duration;

use pp_base::{EngineError, EngineResult};

/// Default per-script execution budget for `on_tick` calls, in milliseconds.
pub const DEFAULT_TICK_BUDGET_MS: f64 = 2.0;

/// Default per-script execution budget for event hook calls, in milliseconds.
pub const DEFAULT_EVENT_BUDGET_MS: f64 = 10.0;

/// Default per-script execution budget for initialization and hot reload, in milliseconds.
pub const DEFAULT_INIT_BUDGET_MS: f64 = 50.0;

/// Relaxed per-script execution budget for `on_tick` calls in headless CI/replay runs,
/// absorbing OS thread-preemption spikes on loaded debug hosts while still aborting runaway loops.
pub const HEADLESS_CI_TICK_BUDGET_MS: f64 = 50.0;

/// Relaxed per-script execution budget for event hook calls in headless CI/replay runs.
pub const HEADLESS_CI_EVENT_BUDGET_MS: f64 = 100.0;

/// Relaxed per-script execution budget for initialization and hot reload in headless CI/replay runs.
pub const HEADLESS_CI_INIT_BUDGET_MS: f64 = 250.0;

/// Default heap memory cap enforced across the scripting VM (16 MiB).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;

/// Default number of consecutive failures before a script is quarantined.
pub const DEFAULT_MAX_CONSECUTIVE_ERRORS: u32 = 3;

/// Selects which execution-time limit applies to a script invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetKind {
    /// Script compilation, top-level execution, and initialization.
    Init,
    /// Per-frame tick hook execution.
    Tick,
    /// Event or explicit gameplay hook execution.
    Event,
}

/// Time, memory, and fault-isolation budgets enforced by a scripting runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptBudget {
    /// Maximum wall-clock duration for a single tick invocation, in milliseconds.
    pub tick_budget_ms: f64,
    /// Maximum wall-clock duration for a single event hook invocation, in milliseconds.
    pub event_budget_ms: f64,
    /// Maximum wall-clock duration for script loading or reload initialization, in milliseconds.
    pub init_budget_ms: f64,
    /// Maximum heap memory the scripting VM may allocate, in bytes.
    pub memory_limit_bytes: usize,
    /// Consecutive runtime errors required before auto-quarantining a script.
    pub max_consecutive_errors: u32,
}

impl Default for ScriptBudget {
    fn default() -> Self {
        Self {
            tick_budget_ms: DEFAULT_TICK_BUDGET_MS,
            event_budget_ms: DEFAULT_EVENT_BUDGET_MS,
            init_budget_ms: DEFAULT_INIT_BUDGET_MS,
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            max_consecutive_errors: DEFAULT_MAX_CONSECUTIVE_ERRORS,
        }
    }
}

impl ScriptBudget {
    /// Returns a relaxed execution-time profile for headless CI and replay harnesses.
    ///
    /// Interactive gameplay keeps [`ScriptBudget::default`] (`2 ms` tick budget); headless
    /// test runners use this profile so transient OS scheduling preemptions under heavy
    /// parallel test load do not trigger spurious `BudgetExceeded` failures, while infinite
    /// loops and memory abuse still abort cleanly.
    pub fn headless_ci() -> Self {
        Self {
            tick_budget_ms: HEADLESS_CI_TICK_BUDGET_MS,
            event_budget_ms: HEADLESS_CI_EVENT_BUDGET_MS,
            init_budget_ms: HEADLESS_CI_INIT_BUDGET_MS,
            memory_limit_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
            max_consecutive_errors: DEFAULT_MAX_CONSECUTIVE_ERRORS,
        }
    }

    /// Validates that all time budgets are positive and finite and limits are non-zero.
    pub fn validate(&self) -> EngineResult<()> {
        for (name, ms) in [
            ("tick_budget_ms", self.tick_budget_ms),
            ("event_budget_ms", self.event_budget_ms),
            ("init_budget_ms", self.init_budget_ms),
        ] {
            if !ms.is_finite() || ms <= 0.0 {
                return Err(EngineError::InvalidArgument(format!(
                    "{name} must be a positive finite number, got {ms}"
                )));
            }
        }
        if self.memory_limit_bytes == 0 {
            return Err(EngineError::InvalidArgument(
                "memory_limit_bytes must be greater than zero".to_owned(),
            ));
        }
        if self.max_consecutive_errors == 0 {
            return Err(EngineError::InvalidArgument(
                "max_consecutive_errors must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns the configured duration limit for `kind`.
    #[inline]
    pub fn duration_for(&self, kind: BudgetKind) -> Duration {
        let ms = match kind {
            BudgetKind::Init => self.init_budget_ms,
            BudgetKind::Tick => self.tick_budget_ms,
            BudgetKind::Event => self.event_budget_ms,
        };
        if ms.is_finite() && ms > 0.0 {
            Duration::from_secs_f64(ms / 1000.0)
        } else {
            Duration::ZERO
        }
    }
}

/// Logical identifier for a registered script module.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScriptId(String);

impl ScriptId {
    /// Creates a new script identifier.
    #[inline]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the identifier as a string slice.
    #[inline]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ScriptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for ScriptId {
    #[inline]
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ScriptId {
    #[inline]
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for ScriptId {
    #[inline]
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<ScriptId> for String {
    #[inline]
    fn from(value: ScriptId) -> Self {
        value.0
    }
}

/// Engine-owned plain value exchanged across the scripting boundary.
///
/// Decouples host code from any concrete scripting VM value representation.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptValue {
    /// Absence of a value.
    Nil,
    /// Boolean truth value.
    Bool(bool),
    /// Signed 64-bit integer value.
    Int(i64),
    /// IEEE-754 double-precision floating-point value.
    Float(f64),
    /// UTF-8 string value.
    Str(String),
}

impl ScriptValue {
    /// Returns `true` if this value is [`ScriptValue::Nil`].
    #[inline]
    pub const fn is_nil(&self) -> bool {
        matches!(self, Self::Nil)
    }

    /// Returns the contained boolean if this is [`ScriptValue::Bool`].
    #[inline]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns the contained integer if this is [`ScriptValue::Int`].
    #[inline]
    pub const fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns this value as an `f64` when it is [`ScriptValue::Float`] or [`ScriptValue::Int`].
    #[inline]
    pub fn as_float(&self) -> Option<f64> {
        match self {
            Self::Float(value) => Some(*value),
            Self::Int(value) => Some(*value as f64),
            _ => None,
        }
    }

    /// Returns the contained string slice if this is [`ScriptValue::Str`].
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value.as_str()),
            _ => None,
        }
    }
}

impl From<bool> for ScriptValue {
    #[inline]
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for ScriptValue {
    #[inline]
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<f64> for ScriptValue {
    #[inline]
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<String> for ScriptValue {
    #[inline]
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl From<&str> for ScriptValue {
    #[inline]
    fn from(value: &str) -> Self {
        Self::Str(value.to_owned())
    }
}

/// Runtime health status tracked per loaded script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptHealth {
    /// Script is eligible to run normally.
    Active,
    /// Script was isolated after reaching the consecutive-error threshold.
    Quarantined {
        /// Number of consecutive errors observed when quarantined.
        errors: u32,
        /// Diagnostic description of the error that triggered quarantine.
        last_error: String,
    },
}

impl ScriptHealth {
    /// Returns `true` when the script is active.
    #[inline]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active)
    }

    /// Returns `true` when the script is quarantined.
    #[inline]
    pub const fn is_quarantined(&self) -> bool {
        matches!(self, Self::Quarantined { .. })
    }
}

/// Per-script runtime execution and hot-reload diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptStats {
    /// Current health state (`Active` or `Quarantined`).
    pub health: ScriptHealth,
    /// Total number of hook invocations attempted on this script.
    pub total_calls: u64,
    /// Total number of hook invocations that returned an error.
    pub total_errors: u64,
    /// Number of successful hot reloads applied since initial load.
    pub reloads: u32,
    /// Wall-clock duration of the most recent hook call in microseconds.
    pub last_exec_us: u64,
}

/// Canonical `--!strict` Luau type definitions describing PlayPilot's `host` API table.
pub const PLAYPILOT_HOST_TYPES_LUAU: &str = r#"--!strict
export type EntityTransform = {
    px: number,
    py: number,
    pz: number,
    rx: number,
    ry: number,
    rz: number,
    rw: number,
    sx: number,
    sy: number,
    sz: number,
}

export type RaycastHit = {
    entity_raw: number,
    distance: number,
    px: number,
    py: number,
    pz: number,
    nx: number,
    ny: number,
    nz: number,
}

export type CameraState = {
    px: number,
    py: number,
    pz: number,
    fx: number,
    fy: number,
    fz: number,
    fov_deg: number,
}

export type PlayPilotHost = {
    log: ((message: string) -> ()) & ((level: string, message: string) -> ()),
    emit_event: (name: string, payload: any?) -> (),
    get_entity_transform: (index: number, generation: number) -> EntityTransform?,
    entity_exists: (index: number, generation: number) -> boolean,
    set_entity_position: (index: number, generation: number, x: number, y: number, z: number) -> (),
    translate_entity: (index: number, generation: number, dx: number, dy: number, dz: number) -> (),
    set_entity_transform: (
        index: number,
        generation: number,
        px: number,
        py: number,
        pz: number,
        rx: number,
        ry: number,
        rz: number,
        rw: number,
        sx: number,
        sy: number,
        sz: number
    ) -> (),
    spawn_entity: (tag: string, x: number, y: number, z: number) -> (),
    despawn_entity: (index: number, generation: number) -> (),
    raycast: (
        ox: number,
        oy: number,
        oz: number,
        dx: number,
        dy: number,
        dz: number,
        max_distance: number
    ) -> RaycastHit?,
    trigger_anim: (index: number, generation: number, trigger: string, blend_sec: number?) -> (),
    play_audio: (cue_id: string, gain: number?, pitch: number?) -> (),
    play_audio_3d: (
        cue_id: string,
        x: number,
        y: number,
        z: number,
        gain: number?,
        pitch: number?
    ) -> (),
    get_flag: (key: string) -> boolean,
    set_flag: (key: string, value: boolean) -> (),
    get_camera: () -> CameraState,
    camera_shake: (intensity: number, duration_sec: number) -> (),
    camera_set_fov: (fov_deg: number) -> (),
    camera_focus: (x: number, y: number, z: number, blend_sec: number) -> (),
}
"#;
