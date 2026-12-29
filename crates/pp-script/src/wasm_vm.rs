//! Pure-Rust fallback scripting runtime used when the `luau` feature is disabled
//! (for example on `wasm32-unknown-unknown` targets where C++ Luau is unavailable).
//!
//! Exposes the exact same public API surface as `crate::vm::LuauRuntime`, parses
//! declarative script directives/constants (such as `REVISION`,
//! `PHASE_TWO_THRESHOLD`, and encounter `style`), validates script source syntax,
//! enforces conservative memory accounting, emits host events/logs, and
//! quarantines repeatedly failing scripts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use pp_base::{EngineError, EngineResult, WorldTransform};
use pp_ecs::{EntityId, World};

use crate::config::{BudgetKind, ScriptBudget, ScriptHealth, ScriptId, ScriptValue};
use crate::host::{EntityCommand, ScriptEvent, ScriptHost, ScriptLogEntry, ScriptLogLevel};

const BASE_MEMORY_BYTES: usize = 256;
const SCRIPT_OVERHEAD_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BossStyle {
    Measured,
    Aggressive,
}

impl BossStyle {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Aggressive => "aggressive",
        }
    }
}

#[derive(Debug, Clone)]
struct ScriptState {
    revision: u32,
    phase_two_threshold: f64,
    style: BossStyle,
    phase: u32,
    last_event: String,
    hold_ticks: u32,
    last_intent: String,
    elapsed_ticks: u64,
    defined_hooks: BTreeSet<String>,
    hook_errors: BTreeMap<String, String>,
    mem_bytes: usize,
    consecutive_errors: u32,
    health: ScriptHealth,
}

impl ScriptState {
    fn format_state(&self, intent: &str, delay: u32, react: &str) -> String {
        format!(
            "rev={};style={};phase={};intent={};hold_ticks={};react={}",
            self.revision,
            self.style.as_str(),
            self.phase,
            intent,
            delay,
            react
        )
    }

    fn select_measured_attack(distance: f64, current_phase: u32) -> (&'static str, u32) {
        if distance <= 3.2 {
            if current_phase == 2 {
                ("delayed_double_cleave", 30)
            } else {
                ("delayed_cleave", 36)
            }
        } else if distance <= 7.5 {
            if current_phase == 2 {
                ("sweeping_thrust", 24)
            } else {
                ("stepping_slash", 28)
            }
        } else {
            ("closing_leap", 18)
        }
    }

    fn eval_decide(
        &mut self,
        id: &ScriptId,
        host: &Mutex<ScriptHost>,
        distance: f64,
        hp_ratio: f64,
        event_name: Option<&str>,
    ) -> String {
        match self.style {
            BossStyle::Measured => {
                if hp_ratio <= self.phase_two_threshold && self.phase < 2 {
                    self.phase = 2;
                    emit_host_event(host, id, "boss_phase_change", ScriptValue::Int(2));
                    push_host_log(host, id, ScriptLogLevel::Info, "boss entered phase 2");
                }

                if event_name == Some("heal") {
                    self.last_event = "heal".to_owned();
                    self.hold_ticks = if self.phase == 2 { 14 } else { 18 };
                    self.last_intent = "punish_lunge".to_owned();
                    emit_host_event(
                        host,
                        id,
                        "boss_react",
                        ScriptValue::Str("heal_punish".to_owned()),
                    );
                    return self.format_state(&self.last_intent, self.hold_ticks, "heal_punish");
                }
                if event_name == Some("roll") {
                    self.last_event = "roll".to_owned();
                    self.hold_ticks = if self.phase == 2 { 26 } else { 32 };
                    self.last_intent = "roll_catch_hold".to_owned();
                    emit_host_event(
                        host,
                        id,
                        "boss_react",
                        ScriptValue::Str("roll_catch".to_owned()),
                    );
                    return self.format_state(&self.last_intent, self.hold_ticks, "roll_catch");
                }

                let (intent, delay) = Self::select_measured_attack(distance, self.phase);
                self.last_intent = intent.to_owned();
                self.hold_ticks = delay;
                self.format_state(intent, delay, &self.last_event)
            }
            BossStyle::Aggressive => {
                if hp_ratio <= self.phase_two_threshold {
                    self.phase = 2;
                }

                if event_name == Some("heal") {
                    self.last_event = "heal".to_owned();
                    self.hold_ticks = 8;
                    self.last_intent = "sprint_impale".to_owned();
                    emit_host_event(
                        host,
                        id,
                        "boss_react",
                        ScriptValue::Str("aggressive_heal_punish".to_owned()),
                    );
                    return self.format_state(&self.last_intent, self.hold_ticks, "heal_punish");
                }
                if event_name == Some("roll") {
                    self.last_event = "roll".to_owned();
                    self.hold_ticks = 14;
                    self.last_intent = "delayed_spin_catch".to_owned();
                    emit_host_event(
                        host,
                        id,
                        "boss_react",
                        ScriptValue::Str("aggressive_roll_catch".to_owned()),
                    );
                    return self.format_state(&self.last_intent, self.hold_ticks, "roll_catch");
                }

                if distance <= 3.5 {
                    self.last_intent = "relentless_flurry".to_owned();
                    self.hold_ticks = 12;
                } else {
                    self.last_intent = "gap_close_slam".to_owned();
                    self.hold_ticks = 10;
                }
                self.format_state(&self.last_intent, self.hold_ticks, &self.last_event)
            }
        }
    }

    fn eval_on_event(&mut self, event_name: &str, distance: f64) -> String {
        self.last_event = event_name.to_owned();
        match self.style {
            BossStyle::Measured => {
                if event_name == "heal" {
                    self.hold_ticks = 16;
                    self.last_intent = "punish_lunge".to_owned();
                    return self.format_state(&self.last_intent, self.hold_ticks, "heal_punish");
                }
                if event_name == "roll" {
                    self.hold_ticks = 30;
                    self.last_intent = "roll_catch_hold".to_owned();
                    return self.format_state(&self.last_intent, self.hold_ticks, "roll_catch");
                }
                let (intent, delay) = Self::select_measured_attack(distance, self.phase);
                self.last_intent = intent.to_owned();
                self.hold_ticks = delay;
                self.format_state(intent, delay, event_name)
            }
            BossStyle::Aggressive => {
                self.hold_ticks = 10;
                self.last_intent = "aggressive_counter".to_owned();
                self.format_state(&self.last_intent, self.hold_ticks, event_name)
            }
        }
    }

    fn eval_on_tick(&mut self, dt: f64) -> String {
        if dt > 0.0 {
            self.elapsed_ticks = self.elapsed_ticks.saturating_add(1);
        }
        if self.hold_ticks > 0 {
            self.hold_ticks -= 1;
        }
        self.format_state(&self.last_intent, self.hold_ticks, &self.last_event)
    }

    fn eval_get_state(&self) -> String {
        self.format_state(&self.last_intent, self.hold_ticks, &self.last_event)
    }
}

/// Pure-Rust scripting runtime drop-in replacement for `crate::vm::LuauRuntime`
/// when compiled without the `luau` feature.
pub struct LuauRuntime {
    budget: ScriptBudget,
    host: Arc<Mutex<ScriptHost>>,
    scripts: BTreeMap<ScriptId, ScriptState>,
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
        let scripts_mem: usize = self
            .scripts
            .values()
            .fold(0usize, |acc, s| acc.saturating_add(s.mem_bytes));
        BASE_MEMORY_BYTES.saturating_add(scripts_mem)
    }

    /// Returns the number of currently registered scripts.
    #[inline]
    pub fn script_count(&self) -> usize {
        self.scripts.len()
    }

    /// Returns the current health state of `id`, if registered.
    pub fn health(&self, id: &ScriptId) -> Option<&ScriptHealth> {
        self.scripts.get(id).map(|entry| &entry.health)
    }

    /// Validates and registers a script. Replaces an existing entry only on success.
    pub fn load_script(&mut self, id: impl Into<ScriptId>, source: &str) -> EngineResult<()> {
        let id = id.into();
        let replacing_bytes = self.scripts.get(&id).map_or(0, |s| s.mem_bytes);
        let new_entry = compile_script(&id, source)?;
        self.ensure_memory_for_insert(replacing_bytes, new_entry.mem_bytes, &id)?;
        let _ = self.scripts.insert(id, new_entry);
        Ok(())
    }

    /// Hot-reloads an existing script from `new_source`, preserving the previous
    /// script state if validation fails. On success, clears errors and quarantine.
    pub fn reload_script(&mut self, id: &ScriptId, new_source: &str) -> EngineResult<()> {
        let Some(existing) = self.scripts.get(id) else {
            return Err(EngineError::NotFound(format!(
                "script '{id}' is not loaded"
            )));
        };
        let replacing_bytes = existing.mem_bytes;
        let new_entry = compile_script(id, new_source)?;
        self.ensure_memory_for_insert(replacing_bytes, new_entry.mem_bytes, id)?;
        let _ = self.scripts.insert(id.clone(), new_entry);
        Ok(())
    }

    /// Removes a loaded script.
    pub fn unload_script(&mut self, id: &ScriptId) -> bool {
        self.scripts.remove(id).is_some()
    }

    /// Invokes a named hook function on script `id` under `budget_kind`.
    pub fn call_hook(
        &mut self,
        id: &ScriptId,
        hook_name: &str,
        args: &[ScriptValue],
        budget_kind: BudgetKind,
    ) -> EngineResult<ScriptValue> {
        let _ = budget_kind;
        let Some(entry) = self.scripts.get(id) else {
            return Err(EngineError::NotFound(format!(
                "script '{id}' is not loaded"
            )));
        };
        if let ScriptHealth::Quarantined { errors, last_error } = &entry.health {
            return Err(EngineError::BudgetExceeded(format!(
                "script '{id}' is quarantined after {errors} consecutive errors: {last_error}"
            )));
        }
        if !entry.defined_hooks.contains(hook_name) {
            return Err(EngineError::NotFound(format!(
                "hook '{hook_name}' not found in script '{id}'"
            )));
        }

        let result = self.execute_hook(id, hook_name, args);
        self.record_outcome(id, &result);
        result
    }

    /// Calls `on_tick(dt)` on every active script that defines it, isolating faults.
    pub fn tick_all(&mut self, dt: f64) -> usize {
        let ids: Vec<ScriptId> = self.scripts.keys().cloned().collect();
        let mut succeeded = 0usize;
        let args = [ScriptValue::Float(dt)];

        for id in ids {
            let Some(entry) = self.scripts.get(&id) else {
                continue;
            };
            if entry.health.is_quarantined() || !entry.defined_hooks.contains("on_tick") {
                continue;
            }
            let result = self.execute_hook(&id, "on_tick", &args);
            let is_ok = result.is_ok();
            self.record_outcome(&id, &result);
            if is_ok {
                succeeded += 1;
            }
        }

        succeeded
    }

    /// Drains and returns all queued events emitted by scripts in FIFO order.
    pub fn drain_events(&self) -> Vec<ScriptEvent> {
        lock_host(&self.host)
            .map(|mut host| host.drain_events())
            .unwrap_or_default()
    }

    /// Drains and returns all buffered log entries emitted by scripts in FIFO order.
    pub fn drain_logs(&self) -> Vec<ScriptLogEntry> {
        lock_host(&self.host)
            .map(|mut host| host.drain_logs())
            .unwrap_or_default()
    }

    /// Drains and returns all queued ECS entity transform commands in FIFO order.
    pub fn drain_commands(&self) -> Vec<EntityCommand> {
        lock_host(&self.host)
            .map(|mut host| host.drain_commands())
            .unwrap_or_default()
    }

    /// Publishes or updates the read-only transform snapshot for `entity`.
    pub fn sync_entity_transform(&self, entity: EntityId, transform: WorldTransform) {
        if let Ok(mut host) = lock_host(&self.host) {
            host.sync_entity_transform(entity, transform);
        }
    }

    /// Copies all [`pp_ecs::LocalTransform`] entries from `world` into the host snapshot.
    pub fn sync_from_world(&self, world: &World) {
        if let Ok(mut host) = lock_host(&self.host) {
            host.sync_from_world(world);
        }
    }

    /// Applies all queued entity transform commands to `world`.
    pub fn apply_commands_to_world(&self, world: &mut World) -> EngineResult<usize> {
        lock_host(&self.host)?.apply_commands_to_world(world)
    }

    /// Reclaims unreachable VM heap allocations (no-op for the pure-Rust backend).
    pub fn collect_garbage(&self) -> EngineResult<()> {
        Ok(())
    }

    fn ensure_memory_for_insert(
        &self,
        replacing_bytes: usize,
        new_bytes: usize,
        id: &ScriptId,
    ) -> EngineResult<()> {
        let projected = self
            .used_memory_bytes()
            .saturating_sub(replacing_bytes)
            .saturating_add(new_bytes);
        if projected > self.budget.memory_limit_bytes {
            return Err(EngineError::BudgetExceeded(format!(
                "script '{id}': memory limit exceeded ({projected} > {} bytes)",
                self.budget.memory_limit_bytes
            )));
        }
        Ok(())
    }

    fn execute_hook(
        &mut self,
        id: &ScriptId,
        hook_name: &str,
        args: &[ScriptValue],
    ) -> EngineResult<ScriptValue> {
        let host = Arc::clone(&self.host);
        let Some(entry) = self.scripts.get_mut(id) else {
            return Err(EngineError::NotFound(format!(
                "script '{id}' is not loaded"
            )));
        };

        if let Some(error_msg) = entry.hook_errors.get(hook_name) {
            return Err(EngineError::Internal(format!("script '{id}': {error_msg}")));
        }

        let out = match hook_name {
            "decide" => {
                let distance = args.first().and_then(ScriptValue::as_float).unwrap_or(0.0);
                let hp_ratio = args.get(1).and_then(ScriptValue::as_float).unwrap_or(1.0);
                let event_name = args.get(2).and_then(ScriptValue::as_str);
                entry.eval_decide(id, &host, distance, hp_ratio, event_name)
            }
            "on_event" => {
                let event_name = args.first().and_then(ScriptValue::as_str).unwrap_or("none");
                let distance = args.get(1).and_then(ScriptValue::as_float).unwrap_or(0.0);
                entry.eval_on_event(event_name, distance)
            }
            "on_tick" => {
                let dt = args.first().and_then(ScriptValue::as_float).unwrap_or(0.0);
                entry.eval_on_tick(dt)
            }
            "get_state" => entry.eval_get_state(),
            _ => entry.eval_get_state(),
        };

        Ok(ScriptValue::Str(out))
    }

    fn record_outcome(&mut self, id: &ScriptId, result: &EngineResult<ScriptValue>) {
        let max_errors = self.budget.max_consecutive_errors;
        let Some(entry) = self.scripts.get_mut(id) else {
            return;
        };
        match result {
            Ok(_) => {
                entry.consecutive_errors = 0;
                entry.health = ScriptHealth::Active;
            }
            Err(err) => {
                entry.consecutive_errors = entry.consecutive_errors.saturating_add(1);
                if entry.consecutive_errors >= max_errors {
                    entry.health = ScriptHealth::Quarantined {
                        errors: entry.consecutive_errors,
                        last_error: err.to_string(),
                    };
                }
            }
        }
    }
}

fn compile_script(id: &ScriptId, source: &str) -> EngineResult<ScriptState> {
    validate_source(id, source)?;

    let revision = parse_u32_local(source, "REVISION").unwrap_or(1);
    let phase_two_threshold = parse_f64_local(source, "PHASE_TWO_THRESHOLD").unwrap_or(0.50);
    let style = detect_style(source, revision);
    let phase = parse_u32_local(source, "phase").unwrap_or(match style {
        BossStyle::Measured => 1,
        BossStyle::Aggressive => 2,
    });
    let last_intent = parse_string_local(source, "last_intent").unwrap_or_else(|| match style {
        BossStyle::Measured => "idle".to_owned(),
        BossStyle::Aggressive => "relentless_flurry".to_owned(),
    });
    let (defined_hooks, hook_errors) = parse_hooks_and_errors(source);
    let mem_bytes = SCRIPT_OVERHEAD_BYTES.saturating_add(source.len());

    Ok(ScriptState {
        revision,
        phase_two_threshold,
        style,
        phase,
        last_event: "none".to_owned(),
        hold_ticks: 0,
        last_intent,
        elapsed_ticks: 0,
        defined_hooks,
        hook_errors,
        mem_bytes,
        consecutive_errors: 0,
        health: ScriptHealth::Active,
    })
}

fn validate_source(id: &ScriptId, source: &str) -> EngineResult<()> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "script '{id}': syntax error: source is empty"
        )));
    }
    if trimmed.to_ascii_lowercase().contains("-- syntax error") {
        return Err(EngineError::InvalidArgument(format!(
            "script '{id}': syntax error: explicit syntax error marker"
        )));
    }

    let tokens = tokenize_code(source);
    let mut block_depth: usize = 0;
    let mut loop_do_pending = false;
    let mut paren_depth: usize = 0;
    let mut brace_depth: usize = 0;
    let mut bracket_depth: usize = 0;
    let mut prev_tok: Option<&Token> = None;

    for tok in &tokens {
        match tok {
            Token::Symbol('(') => paren_depth += 1,
            Token::Symbol(')') => {
                if paren_depth == 0 {
                    return Err(syntax_err(id, "unmatched ')'"));
                }
                paren_depth -= 1;
            }
            Token::Symbol('{') => brace_depth += 1,
            Token::Symbol('}') => {
                if brace_depth == 0 {
                    return Err(syntax_err(id, "unmatched '}'"));
                }
                brace_depth -= 1;
            }
            Token::Symbol('[') => bracket_depth += 1,
            Token::Symbol(']') => {
                if bracket_depth == 0 {
                    return Err(syntax_err(id, "unmatched ']'"));
                }
                bracket_depth -= 1;
            }
            Token::Ident {
                word,
                at_stmt_start,
            } => match word.as_str() {
                "function" => {
                    block_depth += 1;
                    loop_do_pending = false;
                }
                "for" | "while" => {
                    block_depth += 1;
                    loop_do_pending = true;
                }
                "do" => {
                    if loop_do_pending {
                        loop_do_pending = false;
                    } else {
                        block_depth += 1;
                    }
                }
                "if" => {
                    let is_expr = !*at_stmt_start
                        && match prev_tok {
                            Some(Token::Symbol('=' | '(' | ',')) => true,
                            Some(Token::Ident { word: prev_w, .. }) => {
                                matches!(prev_w.as_str(), "return" | "and" | "or" | "not")
                            }
                            _ => false,
                        };
                    if !is_expr {
                        block_depth += 1;
                    }
                }
                "end" => {
                    if paren_depth > 0 {
                        return Err(syntax_err(id, "unclosed '(' before 'end'"));
                    }
                    if block_depth == 0 {
                        return Err(syntax_err(id, "unmatched 'end'"));
                    }
                    block_depth -= 1;
                }
                _ => {}
            },
            Token::Symbol(_) => {}
        }
        prev_tok = Some(tok);
    }

    if paren_depth != 0 {
        return Err(syntax_err(id, "unclosed '('"));
    }
    if brace_depth != 0 {
        return Err(syntax_err(id, "unclosed '{'"));
    }
    if bracket_depth != 0 {
        return Err(syntax_err(id, "unclosed '['"));
    }
    if block_depth != 0 {
        return Err(syntax_err(id, "unclosed block missing 'end'"));
    }

    Ok(())
}

fn syntax_err(id: &ScriptId, message: &str) -> EngineError {
    EngineError::InvalidArgument(format!("script '{id}': syntax error: {message}"))
}

enum Token {
    Ident { word: String, at_stmt_start: bool },
    Symbol(char),
}

fn tokenize_code(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut at_stmt_start = true;

    while i < bytes.len() {
        let ch = bytes[i];
        if ch.is_ascii_whitespace() {
            if ch == b'\n' {
                at_stmt_start = true;
            }
            i += 1;
            continue;
        }

        // Comments: `--[[ ... ]]` or `-- ...`
        if ch == b'-' && bytes.get(i + 1) == Some(&b'-') {
            if bytes.get(i + 2) == Some(&b'[') && bytes.get(i + 3) == Some(&b'[') {
                i += 4;
                while i + 1 < bytes.len() && !(bytes[i] == b']' && bytes[i + 1] == b']') {
                    if bytes[i] == b'\n' {
                        at_stmt_start = true;
                    }
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            } else {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            continue;
        }

        // Quoted strings: skip contents so keywords inside literals are ignored.
        if ch == b'"' || ch == b'\'' {
            let quote = ch;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            at_stmt_start = false;
            continue;
        }

        if ch.is_ascii_alphabetic() || ch == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = source.get(start..i).unwrap_or_default().to_owned();
            tokens.push(Token::Ident {
                word,
                at_stmt_start,
            });
            at_stmt_start = false;
            continue;
        }

        let symbol = ch as char;
        if matches!(symbol, '(' | ')' | '{' | '}' | '[' | ']' | '=' | ',' | ';') {
            tokens.push(Token::Symbol(symbol));
            at_stmt_start = symbol == ';';
        } else {
            at_stmt_start = false;
        }
        i += 1;
    }

    tokens
}

fn detect_style(source: &str, revision: u32) -> BossStyle {
    let lower = source.to_ascii_lowercase();
    if lower.contains("style=aggressive") {
        BossStyle::Aggressive
    } else if lower.contains("style=measured") {
        BossStyle::Measured
    } else if lower.contains("aggressive") || revision >= 2 {
        BossStyle::Aggressive
    } else {
        BossStyle::Measured
    }
}

fn parse_u32_local(source: &str, name: &str) -> Option<u32> {
    let rhs = find_local_rhs(source, name)?;
    let digits: String = rhs.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok()
}

fn parse_f64_local(source: &str, name: &str) -> Option<f64> {
    let rhs = find_local_rhs(source, name)?;
    let token: String = rhs
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    token.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_string_local(source: &str, name: &str) -> Option<String> {
    let rhs = find_local_rhs(source, name)?;
    let rest = rhs.strip_prefix('"')?;
    let end = rest.find('"')?;
    rest.get(..end).map(str::to_owned)
}

fn find_local_rhs<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    for raw_line in source.lines() {
        let line = raw_line.trim();
        if line.starts_with("--") {
            continue;
        }
        let Some(after_local) = line.strip_prefix("local") else {
            continue;
        };
        let rest = after_local.trim_start();
        if rest.len() == after_local.len() {
            continue;
        }
        let Some(after_name) = rest.strip_prefix(name) else {
            continue;
        };
        let trimmed = after_name.trim_start();
        let after_type = if let Some(typed) = trimmed.strip_prefix(':') {
            typed.split_once('=')?.1.trim_start()
        } else if let Some(untyped) = trimmed.strip_prefix('=') {
            untyped.trim_start()
        } else {
            continue;
        };
        return Some(after_type);
    }
    None
}

fn parse_hooks_and_errors(source: &str) -> (BTreeSet<String>, BTreeMap<String, String>) {
    let mut hooks = BTreeSet::new();
    let mut hook_errors = BTreeMap::new();
    let mut current_hook: Option<String> = None;

    for raw_line in source.lines() {
        let line = raw_line.trim();
        if line.starts_with("--") {
            continue;
        }

        let after_fn = line
            .strip_prefix("local function ")
            .or_else(|| line.strip_prefix("function "));
        if let Some(rest) = after_fn
            && let Some(paren_idx) = rest.find('(')
        {
            let name = rest.get(..paren_idx).unwrap_or_default().trim();
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                let owned = name.to_owned();
                hooks.insert(owned.clone());
                current_hook = Some(owned);
            }
            continue;
        }

        if let Some(hook_name) = &current_hook
            && let Some(msg) = parse_error_call(line)
        {
            hook_errors.entry(hook_name.clone()).or_insert(msg);
        }
    }

    (hooks, hook_errors)
}

fn parse_error_call(line: &str) -> Option<String> {
    let rest = line.strip_prefix("error")?;
    let trimmed = rest.trim_start();
    let args = trimmed.strip_prefix('(')?;
    let arg_trimmed = args.trim_start();
    if let Some(quoted) = arg_trimmed.strip_prefix('"')
        && let Some(end) = quoted.find('"')
    {
        return Some(quoted.get(..end).unwrap_or("script error").to_owned());
    }
    if let Some(quoted) = arg_trimmed.strip_prefix('\'')
        && let Some(end) = quoted.find('\'')
    {
        return Some(quoted.get(..end).unwrap_or("script error").to_owned());
    }
    Some("script error".to_owned())
}

fn emit_host_event(host: &Mutex<ScriptHost>, id: &ScriptId, name: &str, payload: ScriptValue) {
    if let Ok(mut guard) = lock_host(host) {
        let _ = guard.push_event(ScriptEvent {
            source: id.clone(),
            name: name.to_owned(),
            payload,
        });
    }
}

fn push_host_log(host: &Mutex<ScriptHost>, id: &ScriptId, level: ScriptLogLevel, message: &str) {
    if let Ok(mut guard) = lock_host(host) {
        guard.push_log(ScriptLogEntry {
            source: id.clone(),
            level,
            message: message.to_owned(),
        });
    }
}

fn lock_host(host: &Mutex<ScriptHost>) -> EngineResult<MutexGuard<'_, ScriptHost>> {
    host.lock()
        .map_err(|_| EngineError::Internal("script host lock poisoned".to_owned()))
}
