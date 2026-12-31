//! Sandboxed Luau VM wrapper with time budgets, memory limits, quarantine, and hot reload.
//!
//! Concrete `mlua` types remain strictly private to this module so higher-level
//! PlayPilot crates depend only on engine-owned types.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mlua::{
    Error as MluaError, Function, Integer as MluaInteger, Lua, MultiValue, RegistryKey, Table,
    Value as MluaValue, VmState,
};
use pp_base::{DQuat, DVec3, EngineError, EngineResult, Vec3, WorldTransform};
use pp_ecs::{EntityId, World};

use crate::config::{BudgetKind, ScriptBudget, ScriptHealth, ScriptId, ScriptStats, ScriptValue};
use crate::host::{
    AnimTriggerCommand, AudioCueCommand, CameraCommand, EntityCommand, ScriptCameraState,
    ScriptEvent, ScriptHost, ScriptLogEntry, ScriptLogLevel, ScriptRaycastHandler, validate_ray,
};

const NO_DEADLINE: u64 = u64::MAX;
const BUDGET_TIMEOUT_MARKER: &str = "script execution time budget exceeded";

const FORBIDDEN_GLOBALS: &[&str] = &[
    "io",
    "debug",
    "loadfile",
    "dofile",
    "package",
    "require",
    "collectgarbage",
    "load",
    "loadstring",
    "getfenv",
    "setfenv",
];

const SAFE_OS_FIELDS: &[&str] = &["clock", "time", "date", "difftime"];

/// Shared lock-free deadline state polled by the Luau interrupt callback.
struct ExecutionState {
    epoch: Instant,
    deadline_nanos: AtomicU64,
    timed_out: AtomicBool,
}

impl ExecutionState {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            deadline_nanos: AtomicU64::new(NO_DEADLINE),
            timed_out: AtomicBool::new(false),
        }
    }

    #[inline]
    fn elapsed_nanos(&self) -> u64 {
        self.epoch.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }

    #[inline]
    fn is_timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Acquire)
    }

    fn begin_scope(&self, limit: Duration) -> BudgetScope<'_> {
        self.timed_out.store(false, Ordering::Release);
        let limit_ns = limit.as_nanos().min(u64::MAX as u128) as u64;
        let deadline = self.elapsed_nanos().saturating_add(limit_ns);
        self.deadline_nanos.store(deadline, Ordering::Release);
        BudgetScope { state: self }
    }
}

struct BudgetScope<'a> {
    state: &'a ExecutionState,
}

impl Drop for BudgetScope<'_> {
    fn drop(&mut self) {
        self.state
            .deadline_nanos
            .store(NO_DEADLINE, Ordering::Release);
    }
}

struct LoadedScript {
    env: RegistryKey,
    exports: Option<RegistryKey>,
    consecutive_errors: u32,
    total_calls: u64,
    total_errors: u64,
    reloads: u32,
    last_exec_us: u64,
    health: ScriptHealth,
}

/// Sandboxed Luau scripting runtime enforcing per-call time budgets, heap caps,
/// per-script environment isolation, automatic fault quarantine, and hot reload.
pub struct LuauRuntime {
    lua: Lua,
    safe_globals: RegistryKey,
    budget: ScriptBudget,
    exec_state: Arc<ExecutionState>,
    host: Arc<Mutex<ScriptHost>>,
    scripts: BTreeMap<ScriptId, LoadedScript>,
}

impl LuauRuntime {
    /// Creates a new sandboxed Luau runtime governed by `budget`.
    pub fn new(budget: ScriptBudget) -> EngineResult<Self> {
        budget.validate()?;

        let lua = Lua::new();
        strip_unsafe_globals(&lua).map_err(|err| map_mlua_error(err, None))?;
        lua.sandbox(true).map_err(|err| map_mlua_error(err, None))?;

        let globals = lua.globals();
        globals.set_readonly(true);
        let safe_globals = lua
            .create_registry_value(globals)
            .map_err(|err| map_mlua_error(err, None))?;

        let exec_state = Arc::new(ExecutionState::new());
        let interrupt_state = Arc::clone(&exec_state);
        lua.set_interrupt(move |_lua| {
            let deadline = interrupt_state.deadline_nanos.load(Ordering::Acquire);
            if deadline == NO_DEADLINE {
                return Ok(VmState::Continue);
            }
            if interrupt_state.is_timed_out() || interrupt_state.elapsed_nanos() >= deadline {
                interrupt_state.timed_out.store(true, Ordering::Release);
                return Err(MluaError::RuntimeError(BUDGET_TIMEOUT_MARKER.to_owned()));
            }
            Ok(VmState::Continue)
        });

        let _ = lua.gc_collect();
        let baseline_mem = lua.used_memory();
        if baseline_mem > budget.memory_limit_bytes {
            return Err(EngineError::BudgetExceeded(format!(
                "baseline Luau VM memory ({baseline_mem} bytes) exceeds configured limit ({} bytes)",
                budget.memory_limit_bytes
            )));
        }
        let _ = lua
            .set_memory_limit(budget.memory_limit_bytes)
            .map_err(|err| map_mlua_error(err, None))?;

        Ok(Self {
            lua,
            safe_globals,
            budget,
            exec_state,
            host: Arc::new(Mutex::new(ScriptHost::new())),
            scripts: BTreeMap::new(),
        })
    }

    /// Creates a new sandboxed Luau runtime using [`ScriptBudget::default`].
    pub fn with_default_budget() -> EngineResult<Self> {
        Self::new(ScriptBudget::default())
    }

    /// Returns the active budget configuration for this runtime.
    #[inline]
    pub fn budget(&self) -> &ScriptBudget {
        &self.budget
    }

    /// Returns current heap memory usage of the underlying VM, in bytes.
    #[inline]
    pub fn used_memory_bytes(&self) -> usize {
        self.lua.used_memory()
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

    /// Returns all currently loaded script identifiers in sorted order.
    pub fn script_ids(&self) -> Vec<ScriptId> {
        self.scripts.keys().cloned().collect()
    }

    /// Returns runtime diagnostics for `id`, if loaded.
    pub fn script_stats(&self, id: &ScriptId) -> Option<ScriptStats> {
        self.scripts.get(id).map(|entry| ScriptStats {
            health: entry.health.clone(),
            total_calls: entry.total_calls,
            total_errors: entry.total_errors,
            reloads: entry.reloads,
            last_exec_us: entry.last_exec_us,
        })
    }

    /// Compiles and registers a script inside its own isolated sandbox environment.
    ///
    /// Executes the script's top-level chunk under [`BudgetKind::Init`]. If a script
    /// with the same `id` already exists, it is replaced only if the new source
    /// compiles and initializes cleanly. Failed top-level initialization also
    /// restores pending gameplay effects; diagnostic logs and query activity remain.
    pub fn load_script(&mut self, id: impl Into<ScriptId>, source: &str) -> EngineResult<()> {
        let id = id.into();
        let new_entry = self.compile_and_init(&id, source)?;
        if let Some(old_entry) = self.scripts.insert(id, new_entry) {
            self.release_script_keys(old_entry);
            let _ = self.lua.gc_collect();
        }
        Ok(())
    }

    /// Hot-reloads an existing script from `new_source`.
    ///
    /// Compilation and top-level initialization run inside a fresh environment table
    /// before swapping, so a broken reload preserves the previous entry. On success,
    /// consecutive error counts are reset and quarantined scripts become active again.
    /// Failed initialization restores this runtime's pending gameplay effects, not
    /// external query activity or diagnostics. This is per script, not a batch or hook transaction.
    pub fn reload_script(&mut self, id: &ScriptId, new_source: &str) -> EngineResult<()> {
        let Some(prev_reloads) = self.scripts.get(id).map(|entry| entry.reloads) else {
            return Err(EngineError::NotFound(format!(
                "script '{id}' is not loaded"
            )));
        };
        let mut new_entry = self.compile_and_init(id, new_source)?;
        new_entry.reloads = prev_reloads.saturating_add(1);
        if let Some(old_entry) = self.scripts.insert(id.clone(), new_entry) {
            self.release_script_keys(old_entry);
            let _ = self.lua.gc_collect();
        }
        Ok(())
    }

    /// Removes a loaded script and collects any unreachable VM allocations.
    pub fn unload_script(&mut self, id: &ScriptId) -> bool {
        let Some(old_entry) = self.scripts.remove(id) else {
            return false;
        };
        self.release_script_keys(old_entry);
        let _ = self.lua.gc_collect();
        true
    }

    /// Invokes a named hook function on script `id` under `budget_kind`.
    ///
    /// Missing hook functions return [`EngineError::NotFound`] without counting
    /// toward the script's consecutive error quarantine counter. Runtime failures
    /// (including time and memory budget aborts) increment the counter and
    /// quarantine the script once `max_consecutive_errors` is reached.
    pub fn call_hook(
        &mut self,
        id: &ScriptId,
        hook_name: &str,
        args: &[ScriptValue],
        budget_kind: BudgetKind,
    ) -> EngineResult<ScriptValue> {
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

        let hook_fn = match self.resolve_hook(entry, hook_name) {
            Ok(Some(func)) => func,
            Ok(None) => {
                return Err(EngineError::NotFound(format!(
                    "hook '{hook_name}' not found in script '{id}'"
                )));
            }
            Err(err) => {
                let failure: EngineResult<ScriptValue> = Err(err);
                self.record_outcome(id, &failure, 0);
                return failure;
            }
        };

        let started = Instant::now();
        let result = self.execute_function(id, hook_fn, args, budget_kind);
        let exec_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        self.record_outcome(id, &result, exec_us);
        result
    }

    /// Calls `on_tick(dt)` on every active script that defines it, isolating faults.
    ///
    /// Quarantined scripts are skipped without affecting healthy sibling scripts.
    /// Returns the number of scripts whose `on_tick` executed successfully.
    pub fn tick_all(&mut self, dt: f64) -> usize {
        let ids: Vec<ScriptId> = self.scripts.keys().cloned().collect();
        let mut succeeded = 0usize;
        let args = [ScriptValue::Float(dt)];

        for id in ids {
            let Some(entry) = self.scripts.get(&id) else {
                continue;
            };
            if entry.health.is_quarantined() {
                continue;
            }
            let hook_fn = match self.resolve_hook(entry, "on_tick") {
                Ok(Some(func)) => func,
                Ok(None) => continue,
                Err(err) => {
                    let failure: EngineResult<ScriptValue> = Err(err);
                    self.record_outcome(&id, &failure, 0);
                    continue;
                }
            };

            let started = Instant::now();
            let result = self.execute_function(&id, hook_fn, &args, BudgetKind::Tick);
            let exec_us = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
            let is_ok = result.is_ok();
            self.record_outcome(&id, &result, exec_us);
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

    /// Applies all queued entity commands to `world`.
    pub fn apply_commands_to_world(&self, world: &mut World) -> EngineResult<usize> {
        lock_host(&self.host)?.apply_commands_to_world(world)
    }

    /// Installs or clears the physics raycast callback used by `host.raycast`.
    pub fn set_raycast_handler(&self, handler: Option<ScriptRaycastHandler>) {
        if let Ok(mut host) = lock_host(&self.host) {
            host.set_raycast_handler(handler);
        }
    }

    /// Sets a boolean world flag from host code without emitting a script mutation.
    pub fn set_world_flag(&self, key: impl Into<String>, value: bool) -> EngineResult<()> {
        lock_host(&self.host)?.set_world_flag(key, value, false)
    }

    /// Reads a boolean world flag (`false` when unset).
    pub fn get_world_flag(&self, key: &str) -> bool {
        lock_host(&self.host)
            .map(|host| host.get_world_flag(key))
            .unwrap_or(false)
    }

    /// Drains script-originated `(flag, value)` mutations in FIFO order.
    pub fn drain_flag_mutations(&self) -> Vec<(String, bool)> {
        lock_host(&self.host)
            .map(|mut host| host.drain_flag_mutations())
            .unwrap_or_default()
    }

    /// Drains queued animation trigger commands in FIFO order.
    pub fn drain_anim_triggers(&self) -> Vec<AnimTriggerCommand> {
        lock_host(&self.host)
            .map(|mut host| host.drain_anim_triggers())
            .unwrap_or_default()
    }

    /// Drains queued audio cue commands in FIFO order.
    pub fn drain_audio_cues(&self) -> Vec<AudioCueCommand> {
        lock_host(&self.host)
            .map(|mut host| host.drain_audio_cues())
            .unwrap_or_default()
    }

    /// Updates the read-only camera snapshot exposed to scripts.
    pub fn set_camera_state(&self, state: ScriptCameraState) {
        if let Ok(mut host) = lock_host(&self.host) {
            host.set_camera_state(state);
        }
    }

    /// Returns the current read-only camera snapshot.
    pub fn camera_state(&self) -> ScriptCameraState {
        lock_host(&self.host)
            .map(|host| host.camera_state())
            .unwrap_or_default()
    }

    /// Drains queued camera directives in FIFO order.
    pub fn drain_camera_commands(&self) -> Vec<CameraCommand> {
        lock_host(&self.host)
            .map(|mut host| host.drain_camera_commands())
            .unwrap_or_default()
    }

    /// Reclaims unreachable VM heap allocations via the host GC interface.
    pub fn collect_garbage(&self) -> EngineResult<()> {
        self.lua
            .gc_collect()
            .map_err(|err| map_mlua_error(err, None))
    }

    fn compile_and_init(&self, id: &ScriptId, source: &str) -> EngineResult<LoadedScript> {
        // The public load/reload methods require exclusive runtime access. Release
        // the host lock before evaluation: installed Lua callbacks acquire it.
        let savepoint = lock_host(&self.host)?.init_effect_savepoint();
        match self.compile_and_init_inner(id, source) {
            Ok(entry) => Ok(entry),
            Err(err) => {
                lock_host(&self.host)?.rollback_init_effects(savepoint);
                // A failed registry insertion can leave a dropped candidate key
                // awaiting expiration. Reclaim it without touching active keys.
                self.lua.expire_registry_values();
                let _ = self.lua.gc_collect();
                Err(err)
            }
        }
    }

    fn compile_and_init_inner(&self, id: &ScriptId, source: &str) -> EngineResult<LoadedScript> {
        let env = self
            .create_script_env(id)
            .map_err(|err| self.finish_script_error(id, err, BudgetKind::Init))?;

        let limit = self.budget.duration_for(BudgetKind::Init);
        let init_result = {
            let _scope = self.exec_state.begin_scope(limit);
            self.lua
                .load(source)
                .set_name(format!("@{id}"))
                .set_environment(env.clone())
                .eval::<MluaValue>()
        };

        let value = match init_result {
            Ok(value) => {
                if self.exec_state.is_timed_out() {
                    let _ = self.lua.gc_collect();
                    return Err(EngineError::BudgetExceeded(format!(
                        "script '{id}' exceeded Init budget ({:.2} ms)",
                        self.budget.init_budget_ms
                    )));
                }
                value
            }
            Err(err) => {
                return Err(self.finish_script_error(id, err, BudgetKind::Init));
            }
        };

        let exports = match value {
            MluaValue::Table(table) => Some(
                self.lua
                    .create_registry_value(table)
                    .map_err(|err| map_mlua_error(err, Some(id)))?,
            ),
            _ => None,
        };

        let env_key = self
            .lua
            .create_registry_value(env)
            .map_err(|err| map_mlua_error(err, Some(id)))?;

        Ok(LoadedScript {
            env: env_key,
            exports,
            consecutive_errors: 0,
            total_calls: 0,
            total_errors: 0,
            reloads: 0,
            last_exec_us: 0,
            health: ScriptHealth::Active,
        })
    }

    fn create_script_env(&self, id: &ScriptId) -> mlua::Result<Table> {
        let safe_globals: Table = self.lua.registry_value(&self.safe_globals)?;
        let env = self.lua.create_table()?;
        let meta = self.lua.create_table()?;
        meta.set("__index", safe_globals)?;
        meta.set("__metatable", "sandboxed")?;
        meta.set_readonly(true);
        let _ = env.set_metatable(Some(meta));

        // Isolate `_G` to the script's own environment so globals cannot leak across scripts.
        env.set("_G", env.clone())?;

        // Attach host bridge helpers bound to this script's identity.
        self.install_host_api(&env, id)?;
        Ok(env)
    }

    fn install_host_api(&self, env: &Table, id: &ScriptId) -> mlua::Result<()> {
        let host_table = self.lua.create_table()?;

        // log(level, message) or log(message)
        {
            let host = Arc::clone(&self.host);
            let source = id.clone();
            let log_fn =
                self.lua
                    .create_function(move |_, (first, second): (String, Option<String>)| {
                        let (level, message) = match second {
                            Some(msg) => (
                                ScriptLogLevel::parse(&first).unwrap_or(ScriptLogLevel::Info),
                                msg,
                            ),
                            None => (ScriptLogLevel::Info, first),
                        };
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard.push_log(ScriptLogEntry {
                            source: source.clone(),
                            level,
                            message,
                        });
                        Ok(())
                    })?;
            host_table.set("log", log_fn)?;
        }

        // emit_event(name, payload?)
        {
            let host = Arc::clone(&self.host);
            let source = id.clone();
            let emit_fn =
                self.lua
                    .create_function(move |_, (name, raw_payload): (String, MluaValue)| {
                        let payload = mlua_to_script_value(&raw_payload)?;
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard
                            .push_event(ScriptEvent {
                                source: source.clone(),
                                name,
                                payload,
                            })
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        Ok(())
                    })?;
            host_table.set("emit_event", emit_fn)?;
        }

        // get_entity_transform(index, generation) -> table | nil
        {
            let host = Arc::clone(&self.host);
            let get_fn =
                self.lua
                    .create_function(move |lua, (index, generation): (u32, u32)| {
                        let entity = EntityId::new(index, generation);
                        let guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        let Some(transform) = guard.get_entity_transform(entity) else {
                            return Ok(MluaValue::Nil);
                        };
                        drop(guard);

                        let tbl = lua.create_table()?;
                        tbl.set("px", transform.position.x)?;
                        tbl.set("py", transform.position.y)?;
                        tbl.set("pz", transform.position.z)?;
                        tbl.set("rx", transform.rotation.x)?;
                        tbl.set("ry", transform.rotation.y)?;
                        tbl.set("rz", transform.rotation.z)?;
                        tbl.set("rw", transform.rotation.w)?;
                        tbl.set("sx", f64::from(transform.scale.x))?;
                        tbl.set("sy", f64::from(transform.scale.y))?;
                        tbl.set("sz", f64::from(transform.scale.z))?;
                        Ok(MluaValue::Table(tbl))
                    })?;
            host_table.set("get_entity_transform", get_fn)?;
        }

        // set_entity_position(index, generation, x, y, z)
        {
            let host = Arc::clone(&self.host);
            let set_pos_fn = self.lua.create_function(
                move |_, (index, generation, x, y, z): (u32, u32, f64, f64, f64)| {
                    ensure_finite_vec3(x, y, z, "set_entity_position")?;
                    let entity = EntityId::new(index, generation);
                    let mut guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard
                        .push_command(EntityCommand::SetPosition {
                            entity,
                            position: DVec3::new(x, y, z),
                        })
                        .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                    Ok(())
                },
            )?;
            host_table.set("set_entity_position", set_pos_fn)?;
        }

        // translate_entity(index, generation, dx, dy, dz)
        {
            let host = Arc::clone(&self.host);
            let translate_fn = self.lua.create_function(
                move |_, (index, generation, dx, dy, dz): (u32, u32, f64, f64, f64)| {
                    ensure_finite_vec3(dx, dy, dz, "translate_entity")?;
                    let entity = EntityId::new(index, generation);
                    let mut guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard
                        .push_command(EntityCommand::Translate {
                            entity,
                            delta: DVec3::new(dx, dy, dz),
                        })
                        .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                    Ok(())
                },
            )?;
            host_table.set("translate_entity", translate_fn)?;
        }

        // set_entity_transform(index, generation, px, py, pz, rx, ry, rz, rw, sx, sy, sz)
        {
            let host = Arc::clone(&self.host);
            let set_tx_fn = self.lua.create_function(
                move |_,
                      (index, generation, px, py, pz, rx, ry, rz, rw, sx, sy, sz): (
                    u32,
                    u32,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                    f64,
                )| {
                    ensure_finite_vec3(px, py, pz, "set_entity_transform position")?;
                    ensure_finite_vec3(sx, sy, sz, "set_entity_transform scale")?;
                    if !rx.is_finite() || !ry.is_finite() || !rz.is_finite() || !rw.is_finite() {
                        return Err(MluaError::RuntimeError(
                            "set_entity_transform rotation must be finite".to_owned(),
                        ));
                    }
                    let entity = EntityId::new(index, generation);
                    let transform = WorldTransform::new(
                        DVec3::new(px, py, pz),
                        DQuat::from_xyzw(rx, ry, rz, rw),
                        Vec3::new(sx as f32, sy as f32, sz as f32),
                    );
                    let mut guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard
                        .push_command(EntityCommand::SetTransform { entity, transform })
                        .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                    Ok(())
                },
            )?;
            host_table.set("set_entity_transform", set_tx_fn)?;
        }

        // entity_exists(index, generation) -> boolean
        {
            let host = Arc::clone(&self.host);
            let exists_fn =
                self.lua
                    .create_function(move |_, (index, generation): (u32, u32)| {
                        let entity = EntityId::new(index, generation);
                        let guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        Ok(guard.entity_exists(entity))
                    })?;
            host_table.set("entity_exists", exists_fn)?;
        }

        // spawn_entity(tag, x, y, z)
        {
            let host = Arc::clone(&self.host);
            let spawn_fn =
                self.lua
                    .create_function(move |_, (tag, x, y, z): (String, f64, f64, f64)| {
                        ensure_finite_vec3(x, y, z, "spawn_entity")?;
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard
                            .push_command(EntityCommand::Spawn {
                                tag,
                                position: DVec3::new(x, y, z),
                            })
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        Ok(())
                    })?;
            host_table.set("spawn_entity", spawn_fn)?;
        }

        // despawn_entity(index, generation)
        {
            let host = Arc::clone(&self.host);
            let despawn_fn =
                self.lua
                    .create_function(move |_, (index, generation): (u32, u32)| {
                        let entity = EntityId::new(index, generation);
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard
                            .push_command(EntityCommand::Despawn { entity })
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        Ok(())
                    })?;
            host_table.set("despawn_entity", despawn_fn)?;
        }

        // raycast(ox, oy, oz, dx, dy, dz, max_distance) -> table | nil
        {
            let host = Arc::clone(&self.host);
            let ray_fn =
                self.lua.create_function(
                    move |lua,
                          (ox, oy, oz, dx, dy, dz, max_dist): (
                        f64,
                        f64,
                        f64,
                        f64,
                        f64,
                        f64,
                        f64,
                    )| {
                        let origin = DVec3::new(ox, oy, oz);
                        let dir_raw = Vec3::new(dx as f32, dy as f32, dz as f32);
                        let norm_dir = validate_ray(origin, dir_raw, max_dist as f32)
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        let handler = {
                            let guard = host.lock().map_err(|_| {
                                MluaError::RuntimeError("script host lock poisoned".to_owned())
                            })?;
                            guard.raycast_handler()
                        };
                        let Some(hit) =
                            handler.and_then(|cb| cb.call(origin, norm_dir, max_dist as f32))
                        else {
                            return Ok(MluaValue::Nil);
                        };
                        let tbl = lua.create_table()?;
                        tbl.set("entity_raw", hit.hit_entity_raw)?;
                        tbl.set("distance", f64::from(hit.distance))?;
                        tbl.set("px", hit.point.x)?;
                        tbl.set("py", hit.point.y)?;
                        tbl.set("pz", hit.point.z)?;
                        tbl.set("nx", f64::from(hit.normal.x))?;
                        tbl.set("ny", f64::from(hit.normal.y))?;
                        tbl.set("nz", f64::from(hit.normal.z))?;
                        Ok(MluaValue::Table(tbl))
                    },
                )?;
            host_table.set("raycast", ray_fn)?;
        }

        // trigger_anim(index, generation, trigger, blend_sec?)
        {
            let host = Arc::clone(&self.host);
            let source = id.clone();
            let anim_fn =
                self.lua.create_function(
                    move |_,
                          (index, generation, trigger, blend_sec): (
                        u32,
                        u32,
                        String,
                        Option<f64>,
                    )| {
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard
                            .push_anim_trigger(AnimTriggerCommand {
                                source: source.clone(),
                                entity: EntityId::new(index, generation),
                                trigger,
                                blend_sec: blend_sec.unwrap_or(0.15) as f32,
                            })
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        Ok(())
                    },
                )?;
            host_table.set("trigger_anim", anim_fn)?;
        }

        // play_audio(cue_id, gain?, pitch?)
        {
            let host = Arc::clone(&self.host);
            let source = id.clone();
            let audio_fn = self.lua.create_function(
                move |_, (cue_id, gain, pitch): (String, Option<f64>, Option<f64>)| {
                    let mut guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard
                        .push_audio_cue(AudioCueCommand {
                            source: source.clone(),
                            cue_id,
                            position: None,
                            gain: gain.unwrap_or(1.0) as f32,
                            pitch: pitch.unwrap_or(1.0) as f32,
                        })
                        .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                    Ok(())
                },
            )?;
            host_table.set("play_audio", audio_fn)?;
        }

        // play_audio_3d(cue_id, x, y, z, gain?, pitch?)
        {
            let host = Arc::clone(&self.host);
            let source = id.clone();
            let audio3d_fn = self.lua.create_function(
                move |_,
                      (cue_id, x, y, z, gain, pitch): (
                    String,
                    f64,
                    f64,
                    f64,
                    Option<f64>,
                    Option<f64>,
                )| {
                    ensure_finite_vec3(x, y, z, "play_audio_3d")?;
                    let mut guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard
                        .push_audio_cue(AudioCueCommand {
                            source: source.clone(),
                            cue_id,
                            position: Some(DVec3::new(x, y, z)),
                            gain: gain.unwrap_or(1.0) as f32,
                            pitch: pitch.unwrap_or(1.0) as f32,
                        })
                        .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                    Ok(())
                },
            )?;
            host_table.set("play_audio_3d", audio3d_fn)?;
        }

        // get_flag(key) -> boolean
        {
            let host = Arc::clone(&self.host);
            let get_flag_fn = self.lua.create_function(move |_, key: String| {
                let guard = host
                    .lock()
                    .map_err(|_| MluaError::RuntimeError("script host lock poisoned".to_owned()))?;
                Ok(guard.get_world_flag(&key))
            })?;
            host_table.set("get_flag", get_flag_fn)?;
        }

        // set_flag(key, value)
        {
            let host = Arc::clone(&self.host);
            let set_flag_fn =
                self.lua
                    .create_function(move |_, (key, value): (String, bool)| {
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard
                            .set_world_flag(key, value, true)
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        Ok(())
                    })?;
            host_table.set("set_flag", set_flag_fn)?;
        }

        // get_camera() -> { px, py, pz, fx, fy, fz, fov_deg }
        {
            let host = Arc::clone(&self.host);
            let get_cam_fn = self.lua.create_function(move |lua, ()| {
                let cam = {
                    let guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard.camera_state()
                };
                let tbl = lua.create_table()?;
                tbl.set("px", cam.position.x)?;
                tbl.set("py", cam.position.y)?;
                tbl.set("pz", cam.position.z)?;
                tbl.set("fx", f64::from(cam.forward.x))?;
                tbl.set("fy", f64::from(cam.forward.y))?;
                tbl.set("fz", f64::from(cam.forward.z))?;
                tbl.set("fov_deg", f64::from(cam.fov_deg))?;
                Ok(tbl)
            })?;
            host_table.set("get_camera", get_cam_fn)?;
        }

        // camera_shake(intensity, duration_sec)
        {
            let host = Arc::clone(&self.host);
            let shake_fn =
                self.lua
                    .create_function(move |_, (intensity, duration_sec): (f64, f64)| {
                        let mut guard = host.lock().map_err(|_| {
                            MluaError::RuntimeError("script host lock poisoned".to_owned())
                        })?;
                        guard
                            .push_camera_command(CameraCommand::Shake {
                                intensity: intensity as f32,
                                duration_sec: duration_sec as f32,
                            })
                            .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                        Ok(())
                    })?;
            host_table.set("camera_shake", shake_fn)?;
        }

        // camera_set_fov(fov_deg)
        {
            let host = Arc::clone(&self.host);
            let fov_fn = self.lua.create_function(move |_, fov_deg: f64| {
                let mut guard = host
                    .lock()
                    .map_err(|_| MluaError::RuntimeError("script host lock poisoned".to_owned()))?;
                guard
                    .push_camera_command(CameraCommand::SetFov {
                        fov_deg: fov_deg as f32,
                    })
                    .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                Ok(())
            })?;
            host_table.set("camera_set_fov", fov_fn)?;
        }

        // camera_focus(x, y, z, blend_sec)
        {
            let host = Arc::clone(&self.host);
            let focus_fn = self.lua.create_function(
                move |_, (x, y, z, blend_sec): (f64, f64, f64, f64)| {
                    ensure_finite_vec3(x, y, z, "camera_focus")?;
                    let mut guard = host.lock().map_err(|_| {
                        MluaError::RuntimeError("script host lock poisoned".to_owned())
                    })?;
                    guard
                        .push_camera_command(CameraCommand::FocusTarget {
                            position: DVec3::new(x, y, z),
                            blend_sec: blend_sec as f32,
                        })
                        .map_err(|err| MluaError::RuntimeError(err.to_string()))?;
                    Ok(())
                },
            )?;
            host_table.set("camera_focus", focus_fn)?;
        }

        host_table.set_readonly(true);
        env.set("host", host_table)?;
        Ok(())
    }

    fn resolve_hook(
        &self,
        entry: &LoadedScript,
        hook_name: &str,
    ) -> EngineResult<Option<Function>> {
        if let Some(exports_key) = &entry.exports {
            let exports: Table = self
                .lua
                .registry_value(exports_key)
                .map_err(|err| map_mlua_error(err, None))?;
            if let MluaValue::Function(func) = exports
                .raw_get::<MluaValue>(hook_name)
                .map_err(|err| map_mlua_error(err, None))?
            {
                return Ok(Some(func));
            }
        }

        let env: Table = self
            .lua
            .registry_value(&entry.env)
            .map_err(|err| map_mlua_error(err, None))?;
        match env
            .raw_get::<MluaValue>(hook_name)
            .map_err(|err| map_mlua_error(err, None))?
        {
            MluaValue::Function(func) => Ok(Some(func)),
            _ => Ok(None),
        }
    }

    fn execute_function(
        &self,
        id: &ScriptId,
        func: Function,
        args: &[ScriptValue],
        budget_kind: BudgetKind,
    ) -> EngineResult<ScriptValue> {
        let mut mv = MultiValue::with_capacity(args.len());
        for arg in args {
            let lua_val = script_value_to_mlua(&self.lua, arg)
                .map_err(|err| self.finish_script_error(id, err, budget_kind))?;
            mv.push_back(lua_val);
        }

        let limit = self.budget.duration_for(budget_kind);
        let call_result = {
            let _scope = self.exec_state.begin_scope(limit);
            func.call::<MluaValue>(mv)
        };

        match call_result {
            Ok(value) => {
                if self.exec_state.is_timed_out() {
                    let _ = self.lua.gc_collect();
                    return Err(EngineError::BudgetExceeded(format!(
                        "script '{id}' exceeded {budget_kind:?} budget ({:.2} ms)",
                        budget_ms(&self.budget, budget_kind)
                    )));
                }
                mlua_to_script_value(&value).map_err(|err| map_mlua_error(err, Some(id)))
            }
            Err(err) => Err(self.finish_script_error(id, err, budget_kind)),
        }
    }

    fn finish_script_error(
        &self,
        id: &ScriptId,
        err: MluaError,
        budget_kind: BudgetKind,
    ) -> EngineError {
        let timed_out = self.exec_state.is_timed_out();
        let is_memory = matches!(err, MluaError::MemoryError(_));
        if timed_out || is_memory {
            let _ = self.lua.gc_collect();
        }
        if timed_out {
            return EngineError::BudgetExceeded(format!(
                "script '{id}' exceeded {budget_kind:?} budget ({:.2} ms)",
                budget_ms(&self.budget, budget_kind)
            ));
        }
        map_mlua_error(err, Some(id))
    }

    fn record_outcome(&mut self, id: &ScriptId, result: &EngineResult<ScriptValue>, exec_us: u64) {
        let max_errors = self.budget.max_consecutive_errors;
        let Some(entry) = self.scripts.get_mut(id) else {
            return;
        };
        entry.total_calls = entry.total_calls.saturating_add(1);
        entry.last_exec_us = exec_us;
        match result {
            Ok(_) => {
                entry.consecutive_errors = 0;
                entry.health = ScriptHealth::Active;
            }
            Err(err) => {
                entry.total_errors = entry.total_errors.saturating_add(1);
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

    fn release_script_keys(&self, entry: LoadedScript) {
        let _ = self.lua.remove_registry_value(entry.env);
        if let Some(exports) = entry.exports {
            let _ = self.lua.remove_registry_value(exports);
        }
    }
}

fn strip_unsafe_globals(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    for name in FORBIDDEN_GLOBALS {
        globals.set(*name, MluaValue::Nil)?;
    }

    // Replace `os` with a minimal read-only time-query subset (no execute/exit/fs/env).
    if let MluaValue::Table(os_table) = globals.get::<MluaValue>("os")? {
        let safe_os = lua.create_table()?;
        for field in SAFE_OS_FIELDS {
            let value: MluaValue = os_table.get(*field)?;
            if !matches!(value, MluaValue::Nil) {
                safe_os.set(*field, value)?;
            }
        }
        safe_os.set_readonly(true);
        globals.set("os", safe_os)?;
    }

    Ok(())
}

fn script_value_to_mlua(lua: &Lua, value: &ScriptValue) -> mlua::Result<MluaValue> {
    match value {
        ScriptValue::Nil => Ok(MluaValue::Nil),
        ScriptValue::Bool(b) => Ok(MluaValue::Boolean(*b)),
        ScriptValue::Int(i) => match MluaInteger::try_from(*i) {
            Ok(narrow) => Ok(MluaValue::Integer(narrow)),
            Err(_) => Ok(MluaValue::Number(*i as f64)),
        },
        ScriptValue::Float(f) => Ok(MluaValue::Number(*f)),
        ScriptValue::Str(s) => Ok(MluaValue::String(lua.create_string(s)?)),
    }
}

fn mlua_to_script_value(value: &MluaValue) -> mlua::Result<ScriptValue> {
    match value {
        MluaValue::Nil => Ok(ScriptValue::Nil),
        MluaValue::Boolean(b) => Ok(ScriptValue::Bool(*b)),
        MluaValue::Integer(i) => Ok(ScriptValue::Int(*i)),
        MluaValue::Number(f) => Ok(ScriptValue::Float(*f)),
        MluaValue::String(s) => Ok(ScriptValue::Str(s.to_str()?.to_owned())),
        other => Err(MluaError::RuntimeError(format!(
            "unsupported script return/payload value type: {}",
            other.type_name()
        ))),
    }
}

fn ensure_finite_vec3(x: f64, y: f64, z: f64, context: &str) -> mlua::Result<()> {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return Err(MluaError::RuntimeError(format!(
            "{context} components must be finite numbers"
        )));
    }
    Ok(())
}

#[inline]
fn budget_ms(budget: &ScriptBudget, kind: BudgetKind) -> f64 {
    match kind {
        BudgetKind::Init => budget.init_budget_ms,
        BudgetKind::Tick => budget.tick_budget_ms,
        BudgetKind::Event => budget.event_budget_ms,
    }
}

fn map_mlua_error(err: MluaError, script_id: Option<&ScriptId>) -> EngineError {
    let prefix = match script_id {
        Some(id) => format!("script '{id}': "),
        None => String::new(),
    };
    match err {
        MluaError::MemoryError(msg) => {
            EngineError::BudgetExceeded(format!("{prefix}memory limit exceeded: {msg}"))
        }
        MluaError::SyntaxError { message, .. } => {
            EngineError::InvalidArgument(format!("{prefix}syntax error: {message}"))
        }
        other => EngineError::Internal(format!("{prefix}{other}")),
    }
}

fn lock_host(host: &Mutex<ScriptHost>) -> EngineResult<MutexGuard<'_, ScriptHost>> {
    host.lock()
        .map_err(|_| EngineError::Internal("script host lock poisoned".to_owned()))
}

#[cfg(test)]
mod init_effect_tests {
    use super::*;
    use crate::host::DEFAULT_MAX_WORLD_FLAGS;

    fn assert_pending_effects_equal(vm: &LuauRuntime, expected: &ScriptHost) {
        let mut actual = lock_host(&vm.host).expect("host").clone();
        let mut expected = expected.clone();
        assert_eq!(actual.world_flags(), expected.world_flags());
        assert_eq!(
            actual.drain_flag_mutations(),
            expected.drain_flag_mutations()
        );
        assert_eq!(actual.drain_events(), expected.drain_events());
        assert_eq!(actual.drain_commands(), expected.drain_commands());
        assert_eq!(actual.drain_anim_triggers(), expected.drain_anim_triggers());
        assert_eq!(actual.drain_audio_cues(), expected.drain_audio_cues());
        assert_eq!(
            actual.drain_camera_commands(),
            expected.drain_camera_commands()
        );
    }

    const CANDIDATE_EFFECTS: &str = r#"
host.set_flag("existing", false)
host.set_flag("previous_false", true)
host.set_flag("new", true)
host.set_flag("new", false)
assert(host.get_flag("existing") == false)
assert(host.get_flag("new") == false)
host.emit_event("candidate", 1)
host.spawn_entity("candidate_prop", 1, 2, 3)
host.trigger_anim(0, 1, "candidate", 0.1)
host.play_audio("candidate")
host.camera_set_fov(90)
host.log("warn", "candidate diagnostic")
host.raycast(0, 2, 0, 0, -1, 0, 5)
"#;

    #[test]
    fn failed_init_preserves_pending_effects_and_fifo_eviction() -> EngineResult<()> {
        let mut vm = LuauRuntime::new(ScriptBudget::headless_ci())?;
        *lock_host(&vm.host)? = ScriptHost::with_limits(16, 2, 16);
        let old = ScriptId::new("old");
        let sibling = ScriptId::new("sibling");
        vm.load_script(
            old.clone(),
            r#"
host.set_flag("existing", true)
host.set_flag("previous_false", false)
host.emit_event("old", 3)
host.spawn_entity("old_prop", 0, 0, 0)
host.trigger_anim(0, 1, "old", 0.1)
host.play_audio("old")
host.camera_set_fov(50)
host.log("info", "old diagnostic")
function ping() return "old" end
"#,
        )?;
        vm.load_script(
            sibling.clone(),
            r#"
host.emit_event("sibling", 4)
host.spawn_entity("sibling_prop", 2, 0, 0)
host.trigger_anim(0, 1, "sibling", 0.1)
host.play_audio("sibling")
host.camera_set_fov(60)
host.log("info", "sibling diagnostic")
function ping() return "sibling" end
"#,
        )?;
        {
            let mut host = lock_host(&vm.host)?;
            for i in 0..DEFAULT_MAX_WORLD_FLAGS {
                host.set_world_flag("fifo", i % 2 == 0, true)?;
            }
        }
        let queries = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&queries);
        vm.set_raycast_handler(Some(ScriptRaycastHandler::new(move |_, _, _| {
            counter.fetch_add(1, Ordering::Relaxed);
            None
        })));
        let before = lock_host(&vm.host)?.clone();
        let old_stats = vm.script_stats(&old);
        let sibling_stats = vm.script_stats(&sibling);
        let mut drained = before.clone();
        let fifo = drained.drain_flag_mutations();
        assert_eq!(fifo.len(), DEFAULT_MAX_WORLD_FLAGS);
        assert_eq!(fifo[0], ("fifo".to_owned(), true));
        assert!(before.world_flags().contains_key("previous_false"));
        assert!(!before.world_flags().contains_key("new"));
        let bad = format!("{CANDIDATE_EFFECTS}\nerror('failed initializer')");
        let failed = vm.reload_script(&old, &bad).expect_err("failed reload");
        assert!(failed.to_string().contains("failed initializer"));
        assert_pending_effects_equal(&vm, &before);
        assert_eq!(vm.script_stats(&old), old_stats);
        assert_eq!(vm.script_stats(&sibling), sibling_stats);
        assert_eq!(queries.load(Ordering::Relaxed), 1);
        assert!(vm.load_script(old.clone(), &bad).is_err());
        assert_pending_effects_equal(&vm, &before);
        assert_eq!(vm.script_stats(&old), old_stats);
        let fresh = ScriptId::new("fresh");
        assert!(vm.load_script(fresh.clone(), &bad).is_err());
        assert!(vm.script_stats(&fresh).is_none());
        assert_eq!(vm.script_count(), 2);
        assert_pending_effects_equal(&vm, &before);
        assert!(vm.reload_script(&old, "function broken( end").is_err());
        assert_pending_effects_equal(&vm, &before);
        assert_eq!(queries.load(Ordering::Relaxed), 3);
        {
            let mut host = lock_host(&vm.host)?;
            assert_eq!(host.dropped_logs(), 3);
            let logs = host.drain_logs();
            assert_eq!(logs.len(), 2);
            assert!(
                logs.iter()
                    .all(|entry| entry.message == "candidate diagnostic")
            );
        }
        assert_eq!(
            vm.call_hook(&old, "ping", &[], BudgetKind::Event)?.as_str(),
            Some("old")
        );
        assert_eq!(
            vm.call_hook(&sibling, "ping", &[], BudgetKind::Event)?
                .as_str(),
            Some("sibling")
        );

        // The same effects on success commit once, including exact FIFO eviction.
        vm.reload_script(
            &old,
            &format!("{CANDIDATE_EFFECTS}\nfunction ping() return 'new' end"),
        )?;
        let flag_mutations = vm.drain_flag_mutations();
        let expected_fifo = fifo[4..]
            .iter()
            .cloned()
            .chain([
                ("existing".to_owned(), false),
                ("previous_false".to_owned(), true),
                ("new".to_owned(), true),
                ("new".to_owned(), false),
            ])
            .collect::<Vec<_>>();
        assert_eq!(flag_mutations, expected_fifo);
        assert_eq!(
            vm.drain_events()
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>(),
            ["old", "sibling", "candidate"]
        );
        assert_eq!(vm.drain_commands().len(), 3);
        assert_eq!(
            vm.drain_anim_triggers()
                .iter()
                .map(|v| v.trigger.as_str())
                .collect::<Vec<_>>(),
            ["old", "sibling", "candidate"]
        );
        assert_eq!(
            vm.drain_audio_cues()
                .iter()
                .map(|v| v.cue_id.as_str())
                .collect::<Vec<_>>(),
            ["old", "sibling", "candidate"]
        );
        assert_eq!(
            vm.drain_camera_commands(),
            [
                CameraCommand::SetFov { fov_deg: 50.0 },
                CameraCommand::SetFov { fov_deg: 60.0 },
                CameraCommand::SetFov { fov_deg: 90.0 }
            ]
        );
        assert_eq!(vm.script_stats(&old).unwrap().reloads, 1);
        assert_eq!(
            vm.call_hook(&old, "ping", &[], BudgetKind::Event)?.as_str(),
            Some("new")
        );
        assert_eq!(queries.load(Ordering::Relaxed), 4);
        println!(
            "4096 FIFO exact after 3 failed initializers; 5 append-only queues preserved; 3 diagnostic drops; healthy old+sibling; success commits 4 mutations with expected eviction and 5 effects"
        );
        Ok(())
    }

    #[test]
    fn init_budget_and_queue_failures_restore_pending_effects() -> EngineResult<()> {
        let budget = ScriptBudget {
            init_budget_ms: 100.0,
            memory_limit_bytes: 1024 * 1024,
            ..ScriptBudget::headless_ci()
        };
        let mut vm = LuauRuntime::new(budget)?;
        *lock_host(&vm.host)? = ScriptHost::with_limits(1, 0, 1);
        let id = ScriptId::new("old");
        vm.load_script(
            id.clone(),
            "host.emit_event('old', 1); function ping() return 'old' end",
        )?;
        let before = lock_host(&vm.host)?.clone();
        let stats = vm.script_stats(&id);
        let cases = [
            (
                "capacity",
                "host.set_flag('failed', true); host.log('capacity'); host.emit_event('over', 2)",
            ),
            (
                "timeout",
                "host.set_flag('failed', true); host.play_audio('timeout'); host.log('timeout'); while true do end",
            ),
            (
                "memory",
                "host.set_flag('failed', true); host.play_audio('memory'); host.log('memory'); local data = {}; local chunk = string.rep('a', 4096); for i=1,2000 do data[i] = chunk .. tostring(i) end",
            ),
        ];
        for (label, code) in cases {
            let err = vm
                .reload_script(&id, code)
                .expect_err("initializer must fail");
            println!("initializer {label}: {err}");
            if label == "capacity" {
                assert!(err.to_string().contains("queue reached limit"));
            } else {
                assert!(matches!(err, EngineError::BudgetExceeded(_)));
                if label == "memory" {
                    assert!(err.to_string().contains("memory limit exceeded"));
                } else {
                    assert!(err.to_string().contains("Init budget"));
                }
            }
            assert_pending_effects_equal(&vm, &before);
            assert_eq!(vm.script_stats(&id), stats);
            assert!(vm.used_memory_bytes() <= 1024 * 1024);
        }
        assert_eq!(lock_host(&vm.host)?.dropped_logs(), 3);
        assert_eq!(
            vm.call_hook(&id, "ping", &[], BudgetKind::Event)?.as_str(),
            Some("old")
        );
        vm.reload_script(
            &id,
            "host.set_flag('success', true); function ping() return 'new' end",
        )?;
        assert_eq!(vm.drain_flag_mutations(), [("success".to_owned(), true)]);
        assert_eq!(vm.drain_events()[0].name, "old");
        assert_eq!(
            vm.call_hook(&id, "ping", &[], BudgetKind::Event)?.as_str(),
            Some("new")
        );
        println!(
            "queue capacity, real init timeout, actual memory cap rollback; zero-cap diagnostics dropped=3; old and valid replacement execute"
        );
        Ok(())
    }
}
