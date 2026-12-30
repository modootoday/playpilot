//! Sandboxed Luau scripting VM with execution budgets, memory limits,
//! fault quarantine, and hot reload for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod config;
pub mod host;
#[cfg(feature = "luau")]
pub mod vm;
#[cfg(not(feature = "luau"))]
pub mod wasm_vm;

pub use config::{
    BudgetKind, DEFAULT_EVENT_BUDGET_MS, DEFAULT_INIT_BUDGET_MS, DEFAULT_MAX_CONSECUTIVE_ERRORS,
    DEFAULT_MEMORY_LIMIT_BYTES, DEFAULT_TICK_BUDGET_MS, HEADLESS_CI_EVENT_BUDGET_MS,
    HEADLESS_CI_INIT_BUDGET_MS, HEADLESS_CI_TICK_BUDGET_MS, PLAYPILOT_HOST_TYPES_LUAU,
    ScriptBudget, ScriptHealth, ScriptId, ScriptStats, ScriptValue,
};
pub use host::{
    AnimTriggerCommand, AudioCueCommand, CameraCommand, DEFAULT_MAX_ANIM_TRIGGERS,
    DEFAULT_MAX_AUDIO_CUES, DEFAULT_MAX_CAMERA_COMMANDS, DEFAULT_MAX_COMMANDS, DEFAULT_MAX_EVENTS,
    DEFAULT_MAX_LOGS, DEFAULT_MAX_WORLD_FLAGS, EntityCommand, ScriptCameraState, ScriptEvent,
    ScriptHost, ScriptLogEntry, ScriptLogLevel, ScriptRaycastHandler, ScriptRaycastHit,
};
#[cfg(feature = "luau")]
pub use vm::LuauRuntime;
#[cfg(not(feature = "luau"))]
pub use wasm_vm::LuauRuntime;
