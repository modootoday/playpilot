---
id: evidence:playpilot/20261230070000
title: S3 Sandboxed Luau Gameplay Runtime Verification
status: active
created: 2026-12-30T00:18:00Z
updated: 2026-12-30T00:18:00Z
tags: [evidence, s3, pp-script, luau, wasm-vm, sandbox, hot-reload]
---

# S3 Sandboxed Luau Gameplay Runtime Verification

## Scope

1. **`crates/pp-script/src/config.rs`:** Added `ScriptStats` (`health`, `total_calls`, `total_errors`, `reloads`, `last_exec_us`) and canonical `--!strict` Luau type definitions constant `PLAYPILOT_HOST_TYPES_LUAU`.
2. **`crates/pp-script/src/host.rs`:** Added `EntityCommand::{Spawn, Despawn}`, `ScriptRaycastHit`, lock-safe `ScriptRaycastHandler`, `AnimTriggerCommand`, `AudioCueCommand`, `ScriptCameraState`, `CameraCommand`, bounded world flag storage (`DEFAULT_MAX_WORLD_FLAGS = 4096`), and queue caps/validation across all gameplay bridges.
3. **`crates/pp-script/src/vm.rs`:** Wired full typed Luau `host.*` bindings (`entity_exists`, `spawn_entity`, `despawn_entity`, `raycast` with mutex released before callback invocation, `trigger_anim`, `play_audio`, `play_audio_3d`, `get_flag`, `set_flag`, `get_camera`, `camera_shake`, `camera_set_fov`, `camera_focus`), per-script `ScriptStats` tracking, and hot-reload revision/recovery counters.
4. **`crates/pp-script/src/wasm_vm.rs` & `lib.rs`:** Mirrored exact public API parity (`script_ids`, `script_stats`, `set_raycast_handler`, `set_world_flag`, `get_world_flag`, `drain_flag_mutations`, `drain_anim_triggers`, `drain_audio_cues`, `set_camera_state`, `camera_state`, `drain_camera_commands`) and re-exported all new types and constants.
5. **Tests:** Expanded `tests/script_tests.rs` (full `--!strict` gameplay bindings round-trip, invalid parameter rejection, `Spawn`/`Despawn` world sync, stats/reload recovery) and `tests/wasm_vm_tests.rs` (API parity, memory cap rejection, quarantine + reload recovery).

## Pre-Push Verification Gate (`D:\workspace\@modootoday\pp-agy-core`)

- `specfold check`: exit `0` (`0` errors).
- `specfold guard`: exit `0` (`0` errors, `0` warnings).
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0`.
- `cargo test --workspace`: `261 passed, 0 failed, 0 ignored` (+1 new native Luau suite test).
- `cargo test -p pp-script --no-default-features`: `5 passed, 0 failed, 0 ignored` (+1 new `wasm_vm` parity test).
- `cargo run -p pbr-showcase -- --headless-smoke`: exit `0` (`leaks=0`).
- `cargo run -p souls-sandbox -- --headless-sim-smoke`: exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_crc=0x40ce0a8b`, `leaks=0`).

## Notes

- Zero new external Cargo dependencies added (`pp-script` stays Ring 2 depending only on `pp-base`, `pp-ecs`, and optional `mlua`).
- `#![forbid(unsafe_code)]` preserved across native and `wasm_vm` targets.
