//! Generic pure-Rust fallback scripting runtime used when the `luau` feature
//! is disabled (for example on `wasm32-unknown-unknown` targets where C++ Luau
//! is unavailable).
//!
//! Exposes the exact same public API surface as `crate::vm::LuauRuntime` with
//! zero game-specific logic: validates script syntax balance, tracks defined
//! hook names, enforces conservative memory accounting, manages `ScriptHost`
//! events/logs/commands, supports transactional hot reload, and quarantines
//! repeatedly failing scripts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use pp_base::{EngineError, EngineResult, WorldTransform};
use pp_ecs::{EntityId, World};

use crate::config::{BudgetKind, ScriptBudget, ScriptHealth, ScriptId, ScriptStats, ScriptValue};
use crate::host::{
    AnimTriggerCommand, AudioCueCommand, CameraCommand, EntityCommand, ScriptCameraState,
    ScriptEvent, ScriptHost, ScriptLogEntry, ScriptLogLevel, ScriptRaycastHandler,
};

const BASE_MEMORY_BYTES: usize = 256;
const SCRIPT_OVERHEAD_BYTES: usize = 512;

#[derive(Debug, Clone)]
struct ScriptRecord {
    source_len: usize,
    revision: u32,
    elapsed_ticks: u64,
    defined_hooks: BTreeSet<String>,
    hook_errors: BTreeMap<String, String>,
    mem_bytes: usize,
    consecutive_errors: u32,
    total_calls: u64,
    total_errors: u64,
    reloads: u32,
    health: ScriptHealth,
}

impl ScriptRecord {
    fn from_source(source: &str) -> EngineResult<Self> {
        let trimmed = source.trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidArgument(
                "script source must not be empty".to_owned(),
            ));
        }
        validate_balance(source)?;
        let revision = parse_revision(source).unwrap_or(1);
        let (defined_hooks, hook_errors) = scan_hooks(source);
        let mem_bytes = SCRIPT_OVERHEAD_BYTES.saturating_add(source.len());
        Ok(Self {
            source_len: source.len(),
            revision,
            elapsed_ticks: 0,
            defined_hooks,
            hook_errors,
            mem_bytes,
            consecutive_errors: 0,
            total_calls: 0,
            total_errors: 0,
            reloads: 0,
            health: ScriptHealth::Active,
        })
    }
}

/// Pure-Rust generic scripting runtime matching `crate::vm::LuauRuntime`
/// when compiled without the `luau` feature.
pub struct LuauRuntime {
    budget: ScriptBudget,
    host: Arc<Mutex<ScriptHost>>,
    scripts: BTreeMap<ScriptId, ScriptRecord>,
}

impl LuauRuntime {
    /// Creates a new pure-Rust scripting runtime governed by `budget`.
    pub fn new(budget: ScriptBudget) -> EngineResult<Self> {
        budget.validate()?;
        if BASE_MEMORY_BYTES > budget.memory_limit_bytes {
            return Err(EngineError::BudgetExceeded(format!(
                "baseline scripting VM memory ({BASE_MEMORY_BYTES} bytes) exceeds configured limit ({} bytes)",
                budget.memory_limit_bytes
            )));
        }
        Ok(Self {
            budget,
            host: Arc::new(Mutex::new(ScriptHost::new())),
            scripts: BTreeMap::new(),
        })
    }

    /// Creates a new pure-Rust scripting runtime using [`ScriptBudget::default`].
    pub fn with_default_budget() -> EngineResult<Self> {
        Self::new(ScriptBudget::default())
    }

    /// Returns the active budget configuration for this runtime.
    #[inline]
    pub fn budget(&self) -> &ScriptBudget {
        &self.budget
    }

    /// Returns the conservatively estimated memory usage of this runtime, in bytes.
    #[inline]
    pub fn used_memory_bytes(&self) -> usize {
        let scripts_mem = self
            .scripts
            .values()
            .fold(0usize, |acc, s| acc.saturating_add(s.mem_bytes));
        BASE_MEMORY_BYTES.saturating_add(scripts_mem)
    }

    /// Returns the number of currently loaded scripts.
    #[inline]
    pub fn script_count(&self) -> usize {
        self.scripts.len()
    }

    /// Returns the health state for `id`, if loaded.
    pub fn health(&self, id: &ScriptId) -> Option<&ScriptHealth> {
        self.scripts.get(id).map(|s| &s.health)
    }

    /// Returns all currently loaded script identifiers in sorted order.
    pub fn script_ids(&self) -> Vec<ScriptId> {
        self.scripts.keys().cloned().collect()
    }

    /// Returns runtime diagnostics for `id`, if loaded.
    pub fn script_stats(&self, id: &ScriptId) -> Option<ScriptStats> {
        self.scripts.get(id).map(|s| ScriptStats {
            health: s.health.clone(),
            total_calls: s.total_calls,
            total_errors: s.total_errors,
            reloads: s.reloads,
            last_exec_us: 0,
        })
    }

    /// Validates and registers a script under `id`.
    pub fn load_script(&mut self, id: impl Into<ScriptId>, source: &str) -> EngineResult<()> {
        let id = id.into();
        let record = ScriptRecord::from_source(source)?;
        let current_without_id = self
            .used_memory_bytes()
            .saturating_sub(self.scripts.get(&id).map_or(0, |s| s.mem_bytes));
        let next_total = current_without_id.saturating_add(record.mem_bytes);
        if next_total > self.budget.memory_limit_bytes {
            return Err(EngineError::BudgetExceeded(format!(
                "script '{}' requires {next_total} bytes (limit {} bytes)",
                id.as_str(),
                self.budget.memory_limit_bytes
            )));
        }
        self.scripts.insert(id, record);
        Ok(())
    }

    /// Atomically validates and replaces an existing script, preserving the prior
    /// version if validation fails.
    pub fn reload_script(&mut self, id: &ScriptId, new_source: &str) -> EngineResult<()> {
        let previous =
            self.scripts.get(id).cloned().ok_or_else(|| {
                EngineError::NotFound(format!("script '{}' not loaded", id.as_str()))
            })?;
        let mut record = ScriptRecord::from_source(new_source)?;
        record.reloads = previous.reloads.saturating_add(1);
        let next_total = self
            .used_memory_bytes()
            .saturating_sub(previous.mem_bytes)
            .saturating_add(record.mem_bytes);
        if next_total > self.budget.memory_limit_bytes {
            return Err(EngineError::BudgetExceeded(format!(
                "reloading script '{}' requires {next_total} bytes (limit {} bytes)",
                id.as_str(),
                self.budget.memory_limit_bytes
            )));
        }
        self.scripts.insert(id.clone(), record);
        Ok(())
    }

    /// Removes script `id` if present, returning `true` if a script was unloaded.
    pub fn unload_script(&mut self, id: &ScriptId) -> bool {
        self.scripts.remove(id).is_some()
    }

    /// Calls a named hook on script `id` using generic runtime state reporting.
    pub fn call_hook(
        &mut self,
        id: &ScriptId,
        hook: &str,
        args: &[ScriptValue],
        _budget_kind: BudgetKind,
    ) -> EngineResult<ScriptValue> {
        let max_errors = self.budget.max_consecutive_errors;
        let record = self
            .scripts
            .get_mut(id)
            .ok_or_else(|| EngineError::NotFound(format!("script '{}' not loaded", id.as_str())))?;

        if let ScriptHealth::Quarantined { errors, last_error } = &record.health {
            return Err(EngineError::BudgetExceeded(format!(
                "script '{}' is quarantined after {errors} errors: {last_error}",
                id.as_str()
            )));
        }

        if !record.defined_hooks.contains(hook) {
            return Err(EngineError::NotFound(format!(
                "hook '{hook}' not found in script '{}'",
                id.as_str()
            )));
        }

        if let Some(err_msg) = record.hook_errors.get(hook).cloned() {
            record.total_calls = record.total_calls.saturating_add(1);
            record.total_errors = record.total_errors.saturating_add(1);
            record.consecutive_errors = record.consecutive_errors.saturating_add(1);
            if record.consecutive_errors >= max_errors {
                record.health = ScriptHealth::Quarantined {
                    errors: record.consecutive_errors,
                    last_error: err_msg.clone(),
                };
            }
            lock_unpoisoned(&self.host).push_log(ScriptLogEntry {
                source: id.clone(),
                level: ScriptLogLevel::Error,
                message: err_msg.clone(),
            });
            return Err(EngineError::InvalidArgument(err_msg));
        }

        record.total_calls = record.total_calls.saturating_add(1);
        record.consecutive_errors = 0;
        if hook == "on_tick"
            && let Some(ScriptValue::Float(dt)) = args.first()
            && dt.is_finite()
            && *dt > 0.0
        {
            record.elapsed_ticks = record.elapsed_ticks.saturating_add(1);
        }

        Ok(ScriptValue::Str(format!(
            "script={};rev={};hook={};ticks={};bytes={}",
            id.as_str(),
            record.revision,
            hook,
            record.elapsed_ticks,
            record.source_len
        )))
    }

    /// Invokes `on_tick(dt)` on every active script that defines it.
    pub fn tick_all(&mut self, dt: f64) -> usize {
        let ids: Vec<ScriptId> = self.scripts.keys().cloned().collect();
        let mut count = 0usize;
        for id in ids {
            let can_tick = self.scripts.get(&id).is_some_and(|s| {
                matches!(s.health, ScriptHealth::Active) && s.defined_hooks.contains("on_tick")
            });
            if can_tick
                && self
                    .call_hook(&id, "on_tick", &[ScriptValue::Float(dt)], BudgetKind::Tick)
                    .is_ok()
            {
                count = count.saturating_add(1);
            }
        }
        count
    }

    /// Drains queued script host events.
    pub fn drain_events(&self) -> Vec<ScriptEvent> {
        lock_unpoisoned(&self.host).drain_events()
    }

    /// Drains queued script log entries.
    pub fn drain_logs(&self) -> Vec<ScriptLogEntry> {
        lock_unpoisoned(&self.host).drain_logs()
    }

    /// Drains queued entity mutation commands.
    pub fn drain_commands(&self) -> Vec<EntityCommand> {
        lock_unpoisoned(&self.host).drain_commands()
    }

    /// Mirrors an entity transform snapshot into the host bridge.
    pub fn sync_entity_transform(&self, entity: EntityId, transform: WorldTransform) {
        lock_unpoisoned(&self.host).sync_entity_transform(entity, transform);
    }

    /// Mirrors all entity transforms from `world` into the host bridge.
    pub fn sync_from_world(&self, world: &World) {
        lock_unpoisoned(&self.host).sync_from_world(world);
    }

    /// Applies queued entity mutation commands to `world`.
    pub fn apply_commands_to_world(&self, world: &mut World) -> EngineResult<usize> {
        lock_unpoisoned(&self.host).apply_commands_to_world(world)
    }

    /// Installs or clears the physics raycast callback for API parity with `vm`.
    pub fn set_raycast_handler(&self, handler: Option<ScriptRaycastHandler>) {
        lock_unpoisoned(&self.host).set_raycast_handler(handler);
    }

    /// Sets a boolean world flag from host code without emitting a script mutation.
    pub fn set_world_flag(&self, key: impl Into<String>, value: bool) -> EngineResult<()> {
        lock_unpoisoned(&self.host).set_world_flag(key, value, false)
    }

    /// Reads a boolean world flag (`false` when unset).
    pub fn get_world_flag(&self, key: &str) -> bool {
        lock_unpoisoned(&self.host).get_world_flag(key)
    }

    /// Drains script-originated `(flag, value)` mutations in FIFO order.
    pub fn drain_flag_mutations(&self) -> Vec<(String, bool)> {
        lock_unpoisoned(&self.host).drain_flag_mutations()
    }

    /// Drains queued animation trigger commands in FIFO order.
    pub fn drain_anim_triggers(&self) -> Vec<AnimTriggerCommand> {
        lock_unpoisoned(&self.host).drain_anim_triggers()
    }

    /// Drains queued audio cue commands in FIFO order.
    pub fn drain_audio_cues(&self) -> Vec<AudioCueCommand> {
        lock_unpoisoned(&self.host).drain_audio_cues()
    }

    /// Updates the read-only camera snapshot exposed to scripts.
    pub fn set_camera_state(&self, state: ScriptCameraState) {
        lock_unpoisoned(&self.host).set_camera_state(state);
    }

    /// Returns the current read-only camera snapshot.
    pub fn camera_state(&self) -> ScriptCameraState {
        lock_unpoisoned(&self.host).camera_state()
    }

    /// Drains queued camera directives in FIFO order.
    pub fn drain_camera_commands(&self) -> Vec<CameraCommand> {
        lock_unpoisoned(&self.host).drain_camera_commands()
    }

    /// No-op garbage collection hook for API parity with the Luau runtime.
    pub fn collect_garbage(&self) -> EngineResult<()> {
        Ok(())
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn parse_revision(source: &str) -> Option<u32> {
    for line in source.lines() {
        let code = strip_line_comment(line).trim();
        if code.contains("REVISION")
            && let Some((_, rhs)) = code.split_once('=')
        {
            let digits: String = rhs
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(rev) = digits.parse::<u32>() {
                return Some(rev);
            }
        }
    }
    None
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if !in_single && !in_double && b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn validate_balance(source: &str) -> EngineResult<()> {
    let mut parens = 0i32;
    let mut braces = 0i32;
    let mut brackets = 0i32;
    let mut block_depth = 0i32;

    for raw_line in source.lines() {
        let line = strip_line_comment(raw_line);
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut cleaned = String::with_capacity(line.len());

        for ch in line.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && (in_single || in_double) {
                escaped = true;
                continue;
            }
            if ch == '\'' && !in_double {
                in_single = !in_single;
                cleaned.push(' ');
                continue;
            }
            if ch == '"' && !in_single {
                in_double = !in_double;
                cleaned.push(' ');
                continue;
            }
            if in_single || in_double {
                continue;
            }
            match ch {
                '(' => parens += 1,
                ')' => parens -= 1,
                '{' => braces += 1,
                '}' => braces -= 1,
                '[' => brackets += 1,
                ']' => brackets -= 1,
                _ => {}
            }
            if parens < 0 || braces < 0 || brackets < 0 {
                return Err(EngineError::InvalidArgument(
                    "unbalanced delimiter in script source".to_owned(),
                ));
            }
            cleaned.push(ch);
        }

        if in_single || in_double {
            return Err(EngineError::InvalidArgument(
                "unterminated string literal in script source".to_owned(),
            ));
        }

        let tokens = tokenize_balance_line(&cleaned);

        let mut is_expr_if = false;
        for (idx, tok) in tokens.iter().enumerate() {
            match *tok {
                "function" => block_depth += 1,
                "do" | "repeat" => block_depth += 1,
                "if" => {
                    let prev = idx.checked_sub(1).and_then(|p| tokens.get(p)).copied();
                    if matches!(
                        prev,
                        Some("=" | "return" | "(" | "," | "{" | "[" | "and" | "or" | "not")
                    ) {
                        is_expr_if = true;
                    } else {
                        block_depth += 1;
                    }
                }
                "then" if is_expr_if => {
                    is_expr_if = false;
                }
                "end" | "until" => {
                    block_depth -= 1;
                    if block_depth < 0 {
                        return Err(EngineError::InvalidArgument(
                            "unexpected block terminator in script source".to_owned(),
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    if parens != 0 || braces != 0 || brackets != 0 || block_depth != 0 {
        return Err(EngineError::InvalidArgument(
            "unbalanced delimiters or block keywords in script source".to_owned(),
        ));
    }
    Ok(())
}

/// Tokenizes a comment- and string-stripped Luau line while preserving
/// punctuation and operators so `if`-expressions (`= if`, `(if`, `return if`)
/// can be distinguished from block `if` statements.
fn tokenize_balance_line(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0_usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(&line[start..i]);
            continue;
        }
        if i + 1 < bytes.len() {
            let two = &line[i..i + 2];
            if matches!(two, "==" | "~=" | "<=" | ">=" | "..") {
                tokens.push(two);
                i += 2;
                continue;
            }
        }
        let ch = &line[i..i + 1];
        if matches!(
            ch,
            "=" | "("
                | ")"
                | ","
                | "{"
                | "}"
                | "["
                | "]"
                | ";"
                | "+"
                | "-"
                | "*"
                | "/"
                | "%"
                | "^"
                | "<"
                | ">"
                | ":"
        ) {
            tokens.push(ch);
        }
        i += 1;
    }
    tokens
}

fn scan_hooks(source: &str) -> (BTreeSet<String>, BTreeMap<String, String>) {
    let mut hooks = BTreeSet::new();
    let mut errors = BTreeMap::new();
    let mut current_hook: Option<String> = None;

    for raw_line in source.lines() {
        let line = strip_line_comment(raw_line).trim();
        let after_fn = line
            .strip_prefix("local function ")
            .or_else(|| line.strip_prefix("function "));
        if let Some(rest) = after_fn {
            let name: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                hooks.insert(name.clone());
                current_hook = Some(name);
            }
            continue;
        }
        if let Some(hook_name) = &current_hook
            && let Some(pos) = line.find("error(")
        {
            let tail = &line[pos + 6..];
            let msg = extract_quoted(tail).unwrap_or_else(|| "script runtime error".to_owned());
            errors.entry(hook_name.clone()).or_insert(msg);
        }
        if line == "end" {
            current_hook = None;
        }
    }
    (hooks, errors)
}

fn extract_quoted(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let quote = trimmed.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &trimmed[1..];
    let end = rest.find(quote)?;
    Some(rest[..end].to_owned())
}
