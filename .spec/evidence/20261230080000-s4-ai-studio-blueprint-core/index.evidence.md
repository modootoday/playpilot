---
id: evidence:playpilot/20261230080000
title: S4 AI-Native Studio Command Bus, Blueprints, and Playtest Telemetry
status: active
created: 2026-12-30T00:43:00Z
updated: 2026-12-30T00:43:00Z
tags: [evidence, s4, pp-editor, souls-sandbox, ai-studio, blueprints, telemetry]
---

# S4 AI-Native Studio Command Bus, Blueprints, and Playtest Telemetry

## Scope

1. **`crates/pp-editor/src/studio.rs` & `lib.rs`:**
   - Added `PROJECT_MANIFEST_VERSION = 1`, `STUDIO_DOCUMENT_VERSION = 1`, `DEFAULT_STUDIO_HISTORY_CAPACITY = 128`, and embedded draft 2020-12 JSON schemas (`PROJECT_MANIFEST_JSON_SCHEMA`, `AI_STUDIO_COMMAND_JSON_SCHEMA`).
   - Added validated `ProjectManifest`, `StudioMaterialSpec`, `StudioLightingSpec`, `StudioScriptAttachment`, `StudioPlaytestConfig`, `PlaytestBalanceMetrics`, `PlaytestCollisionMetrics`, `PlaytestPerfMetrics`, and `StudioPlaytestReport`.
   - Added tagged `AiStudioCommand` bus (`spawn_entity`, `despawn_entity`, `set_transform`, `set_material`, `set_lighting`, `attach_script`, `detach_script`, `run_playtest`), `AiStudioCommandBatch`, `AiStudioBatchReceipt`, `StudioDocument`, bounded `StudioTransactionHistory`, and `AiStudioSession` with atomic clone-based rollback, parent-with-live-child despawn rejection, undo/redo, ECS sync, and `wasm32`-safe deterministic headless playtest evaluation.
2. **`crates/pp-editor/tests/studio_tests.rs`:** Added 4 integration tests covering manifest/schema validation, full JSON command batch execution, atomic rollback preserving document and history state, `StudioDocument` JSON round-trip, ECS sync, and overlap/empty-scene/disabled-script diagnostics.
3. **`samples/souls-sandbox/src/{sim,lib,main}.rs` & `tests/sandbox_tests.rs`:**
   - Added `run_playtest_telemetry_harness()` exercising `AiStudioSession`, undo/redo round-trip, atomic rollback rejection, headless playtest evaluation, and merged Souls combat/leak diagnostics without modifying `run_headless_sandbox()` (`digest=0x8d7bc50f71b5858c` unchanged).
   - Added `--playtest-telemetry` CLI flag emitting compact JSON `StudioPlaytestReport` (exit `0` when `passed`).
   - Added `playtest_telemetry_harness_returns_valid_json_diagnostics` integration test.

## Pre-Push Verification Gate (`D:\workspace\@modootoday\pp-agy-core`)

- `specfold check`: exit `0` (`0` errors, `61` pre-existing warnings).
- `specfold guard`: exit `0` (`0` errors, `0` warnings).
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0`.
- `cargo test --workspace`: `272 passed, 0 failed, 0 ignored` (including 4 new `studio_tests` and 1 new `sandbox_tests`).
- `cargo test -p pp-script --no-default-features`: `5 passed, 0 failed, 0 ignored`.
- `cargo run -p pbr-showcase -- --headless-smoke`: exit `0` (`leaks=0`).
- `cargo run -p souls-sandbox -- --headless-sim-smoke`: exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_entries=5`, `pak_crc=0x40ce0a8b`, `parries=1`, `stance_breaks=2`, `guard_counters=1`, `ripostes=1`, `roll_evades=1`, `swept_hits=2`, `hot_reload=true`, `phase2=true`, `grace_rest=1`, `perm_flag=true`, `save_ok=true`, `bloodstain_frames=75`, `render_frames=3`, `leaks=0`).
- `cargo run -p souls-sandbox -- --playtest-telemetry`: exit `0` (`passed=true`, `state_digest=10194958851606152588`, `entity_count=4`, `script_count=1`, `overlap_pairs=0`, `out_of_bounds_entities=0`, `rhi_leaks=0`, `avg_tick_us=28.83`, `p95_tick_us=61.50`, `estimated_fps=34683.08`, `within_budget=true`).

## Notes

- Zero new external Cargo dependencies added.
- `#![forbid(unsafe_code)]`, zero `unwrap()`/`expect()`/`todo!()`/`unimplemented!()`, zero `#[allow(...)]`, and `wasm32` compilation compatibility preserved.
