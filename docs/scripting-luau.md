# Sandboxed Luau Scripting (`pp-script`)

PlayPilot embeds **Luau** (via `mlua` `0.12.3` with `features = ["luau", "vendored", "send"]`) for gameplay hooks, AI behaviors, quest logic, and user mods. When compiled with `--no-default-features` (including on `wasm32-unknown-unknown`), `pp-script` switches cleanly to a pure-Rust `wasm_vm` runtime implementing the **exact same `LuauRuntime` and `host` API contract**. All concrete `mlua` types remain strictly private to `crates/pp-script/src/vm.rs`; higher-ring crates interact only with `LuauRuntime`, `ScriptBudget`, `ScriptValue`, `ScriptHealth`, `ScriptStats`, and `ScriptHost`.

## Sandbox Guarantees

Before running any script, `LuauRuntime::new` strips unsafe globals, enables Luau sandbox mode, locks the global table read-only, and isolates each script inside its own environment table:

- **Removed globals (`FORBIDDEN_GLOBALS`):** `io`, `debug`, `loadfile`, `dofile`, `package`, `require`, `collectgarbage`, `load`, `loadstring`, `getfenv`, `setfenv`.
- **Restricted `os` table (`SAFE_OS_FIELDS`):** Replaced with a read-only subset containing only `clock`, `time`, `date`, and `difftime`. Process execution, filesystem access, exit calls, and environment inspection are unavailable.
- **Read-only host bridge:** Each script receives a frozen `host` table bound to its `ScriptId`, accompanied by canonical `--!strict` type definitions exported via `pp_script::PLAYPILOT_HOST_TYPES_LUAU`.
- **Input validation:** Transform, spawn, raycast, audio, animation, flag, and camera commands validate finite numeric inputs and safely ignore stale/dead ECS entity handles when applied to `pp_ecs::World`.

## Execution Budgets, Stats & Memory Caps

Default limits are defined in `crates/pp-script/src/config.rs` (`ScriptBudget::default()`). Headless CI and replay harnesses can opt into `ScriptBudget::headless_ci()` to avoid spurious OS scheduling flakes under heavy parallel test load while keeping infinite-loop and memory caps active:

| Budget | Constant | Default | Applies To |
|--------|----------|---------|------------|
| Tick hook | `DEFAULT_TICK_BUDGET_MS` | `2.0 ms` | `on_tick(dt)` calls via `tick_all` or `BudgetKind::Tick` |
| Event hook | `DEFAULT_EVENT_BUDGET_MS` | `10.0 ms` | Explicit hook/event calls under `BudgetKind::Event` |
| Init / reload | `DEFAULT_INIT_BUDGET_MS` | `50.0 ms` | Script compilation, top-level chunk, and `reload_script` |
| VM heap cap | `DEFAULT_MEMORY_LIMIT_BYTES` | `16 MiB` (`16 * 1024 * 1024` bytes) | Total Luau VM heap allocation |
| Quarantine threshold | `DEFAULT_MAX_CONSECUTIVE_ERRORS` | `3` | Consecutive failures before automatic quarantine |

Time budgets are enforced by a lock-free atomic deadline polled from the Luau interrupt callback. Exceeding a time or memory budget triggers garbage collection and returns `EngineError::BudgetExceeded` (or the mapped error) without crashing the host. Per-script call counts, error counts, reload counts, health, and last execution microseconds are exposed through `ScriptStats`.

## Fault Quarantine

Each registered script tracks a `ScriptHealth` state (`Active` or `Quarantined { errors, last_error }`):

- Runtime errors, time budget aborts, and memory limit violations increment `consecutive_errors`.
- A successful call resets `consecutive_errors` back to `0`.
- Reaching `max_consecutive_errors` (default `3`) transitions the script to `Quarantined`.
- `tick_all` skips quarantined scripts without affecting healthy sibling scripts, and direct `call_hook` calls return `EngineError::BudgetExceeded` until the script is fixed and reloaded.
- Missing optional hooks return `EngineError::NotFound` without counting toward quarantine.

## Transactional Hot Reload

`LuauRuntime::reload_script(&mut self, id, new_source)`:

1. Compiles and executes `new_source` inside a **fresh** environment table under `BudgetKind::Init`.
2. If compilation or top-level initialization fails (syntax error, runtime fault, or init timeout), the previous loaded script stays intact and active.
3. Only after success does the runtime swap the new entry in, release the old registry keys, run GC, reset `consecutive_errors`, increment `reloads`, and restore a previously quarantined script to `Active`.

## Host API Surface (`PLAYPILOT_HOST_TYPES_LUAU`)

Every script environment exposes a read-only `host` table backed by bounded queues (`DEFAULT_MAX_EVENTS = 4096`, `DEFAULT_MAX_LOGS = 4096`, `DEFAULT_MAX_COMMANDS = 4096`, `DEFAULT_MAX_WORLD_FLAGS = 4096`):

| Function | Signature | Behavior |
|----------|-----------|----------|
| `host.log` | `log(level, message)` or `log(message)` | Buffers a `ScriptLogEntry` (`debug`, `info`, `warn`, `error`; defaults to `info`). |
| `host.emit_event` | `emit_event(name, payload)` | Buffers a `ScriptEvent` with a scalar `ScriptValue` payload (`nil`, `bool`, `int`, `float`, `string`). |
| `host.get_entity_transform` | `get_entity_transform(index, generation)` | Returns `{ px, py, pz, rx, ry, rz, rw, sx, sy, sz }` from the read-only snapshot, or `nil`. |
| `host.entity_exists` | `entity_exists(index, generation)` | Returns `true` when the handle exists in the current world snapshot. |
| `host.set_entity_position` | `set_entity_position(index, generation, x, y, z)` | Queues `EntityCommand::SetPosition` (finite `f64` coords required). |
| `host.translate_entity` | `translate_entity(index, generation, dx, dy, dz)` | Queues `EntityCommand::Translate` (finite `f64` delta required). |
| `host.set_entity_transform` | `set_entity_transform(index, generation, px, py, pz, rx, ry, rz, rw, sx, sy, sz)` | Queues `EntityCommand::SetTransform` (finite position, rotation, scale required). |
| `host.spawn_entity` | `spawn_entity(tag, x, y, z)` | Queues `EntityCommand::Spawn` at finite `f64` coordinates. |
| `host.despawn_entity` | `despawn_entity(index, generation)` | Queues `EntityCommand::Despawn` for a live entity handle. |
| `host.raycast` | `raycast(ox, oy, oz, dx, dy, dz, max_distance)` | Queries the lock-safe `ScriptRaycastHandler`; returns `{ entity_raw, distance, px, py, pz, nx, ny, nz }` or `nil`. |
| `host.trigger_anim` | `trigger_anim(index, generation, trigger, blend_sec?)` | Buffers an `AnimTriggerCommand` for the animation runtime. |
| `host.play_audio` | `play_audio(cue_id, gain?, pitch?)` | Buffers a 2D `AudioCueCommand`. |
| `host.play_audio_3d` | `play_audio_3d(cue_id, x, y, z, gain?, pitch?)` | Buffers a spatial 3D `AudioCueCommand`. |
| `host.get_flag` / `host.set_flag` | `get_flag(key) -> boolean`, `set_flag(key, value)` | Reads/writes bounded persistent world flags. |
| `host.get_camera` | `get_camera()` | Returns `{ px, py, pz, fx, fy, fz, fov_deg }` from `ScriptCameraState`. |
| `host.camera_shake` | `camera_shake(intensity, duration_sec)` | Buffers a camera shake command. |
| `host.camera_set_fov` | `camera_set_fov(fov_deg)` | Buffers a camera FOV change command. |
| `host.camera_focus` | `camera_focus(x, y, z, blend_sec)` | Buffers a camera focus target command. |

## Minimal Example

A gradual-typed Luau script (`--!strict`) returning hook functions:

```luau
--!strict
local ticks: number = 0

local function on_tick(dt: number): string
	ticks += 1
	if ticks == 1 then
		host.log("info", "actor script initialized")
		host.emit_event("actor_ready", ticks)
		host.set_flag("intro_seen", true)
	end
	return string.format("ticks=%d;dt=%.4f", ticks, dt)
end

local function nudge(index: number, generation: number, dx: number): ()
	host.translate_entity(index, generation, dx, 0, 0)
end

return {
	on_tick = on_tick,
	nudge = nudge,
}
```

Driving the runtime from Rust:

```rust
use pp_ecs::World;
use pp_script::{BudgetKind, LuauRuntime, ScriptId, ScriptValue};

let mut world = World::new();
let mut runtime = LuauRuntime::with_default_budget()?;
let id = ScriptId::new("actors/demo.luau");

runtime.load_script(id.clone(), include_str!("demo.luau"))?;
runtime.sync_from_world(&world);

let _ok_count = runtime.tick_all(1.0 / 60.0);
let _result = runtime.call_hook(
    &id,
    "nudge",
    &[ScriptValue::Int(0), ScriptValue::Int(0), ScriptValue::Float(1.5)],
    BudgetKind::Event,
)?;

let _applied = runtime.apply_commands_to_world(&mut world)?;
let _events = runtime.drain_events();
let _logs = runtime.drain_logs();
```

For a full encounter-brain example using hot reload, see [`samples/souls-sandbox/scripts/boss_ai.luau`](../samples/souls-sandbox/scripts/boss_ai.luau).
