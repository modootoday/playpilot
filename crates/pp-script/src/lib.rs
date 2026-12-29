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
    DEFAULT_MEMORY_LIMIT_BYTES, DEFAULT_TICK_BUDGET_MS, ScriptBudget, ScriptHealth, ScriptId,
    ScriptValue,
};
pub use host::{
    DEFAULT_MAX_COMMANDS, DEFAULT_MAX_EVENTS, DEFAULT_MAX_LOGS, EntityCommand, ScriptEvent,
    ScriptHost, ScriptLogEntry, ScriptLogLevel,
};
#[cfg(feature = "luau")]
pub use vm::LuauRuntime;
#[cfg(not(feature = "luau"))]
pub use wasm_vm::LuauRuntime;
