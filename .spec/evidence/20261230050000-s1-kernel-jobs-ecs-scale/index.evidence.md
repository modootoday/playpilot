---
id: evidence:playpilot/20261230050000
title: S1 Kernel, Job Graph & 100k+ ECS Scale Verification
status: active
created: 2026-12-30T00:00:00Z
updated: 2026-12-30T00:00:00Z
tags: [evidence, s1, pp-base, pp-jobs, pp-ecs, benchmarks, work-stealing, job-graph]
---

# S1 Kernel, Job Graph & 100k+ ECS Scale Verification

## Scope

1. **`pp-base` (hardening & deterministic RNG):**
   - `Handle<T>`: added `NULL`, `is_null`, `to_raw`, and `from_raw`.
   - `SlotMap<T>`: added `retired_count`, `slot_len`, `reserve`, `get_disjoint_mut`, `retain`, and `drain`, plus 100k-entry churn ABA safety test.
   - `FrameArena<T>`: added `high_water_mark`, `reset_high_water_mark`, `marker`, `truncate`, `alloc_default`, `alloc_from_iter`, and `shrink_to`.
   - `Pool<T>`: added `retired_count`, `total_slots`, `is_active`, and `reserve_idle`.
   - `SeededRng` / `RngSnapshot`: added `to_le_bytes`, `from_le_bytes`, `digest`, Xoshiro256** `jump`, `fork_stream`, `next_bool`, `gen_range_f32`, `gen_range_f64`, and `shuffle`.
2. **`pp-jobs` (low-contention stealing & DAG scheduler):**
   - Upgraded `SharedState::try_steal` to non-blocking `try_lock()` with per-worker rotating start cursors.
   - Added `JobMetrics` (`jobs_executed`, `steals`, `worker_count`), `JobSystem::metrics`, and `JobSystem::reset_metrics` (native + `wasm32`).
   - Added `JobGraph`, `JobNodeId`, and `JobGraphStats` with Kahn cycle validation before execution, critical-path computation, `catch_unwind` containment, and lock-free dependent fan-out via internal `JobDispatcher`.
   - Added `tests/stress_and_graph_tests.rs` and `benches/jobs_stress.rs`.
3. **`pp-ecs` (100k+ scale & direct archetype access):**
   - `Archetype`: added `reserve`, `QueryTripleMutParts`, `query_triple_mut_parts`, and internal typed batch push helpers.
   - `World`: O(1) `slot_upper_bound`, zero-migration `spawn_with`/`spawn_pair`/`spawn_triple`/`spawn_batch_pair`/`spawn_batch_triple`, `query_triple`/`query_triple_mut`, `query_changed`, `query_without`, and `for_each_chunk_{pair,triple}[_mut]`.
   - `propagate_transforms`: switched to archetype-direct scanning and in-place column updates while preserving cycle-before-mutation checks and stale parent rejection.
   - Added `benches/ecs_100k.rs`.

## Release Benchmarks (Windows MSVC `rustc 1.99.0`)

- `cargo bench -p pp-ecs --bench ecs_100k`:
  - `100,000` entities: `spawn_batch_triple=6.44 ms`, `query_pair=1.10 ms`, `query_triple=0.87 ms`, `for_each_chunk_pair_mut=1.07 ms`, `query_changed_1pct=0.24 ms (dirty=1000)`.
  - `250,000` entities: `spawn_batch_triple=24.66 ms`, `query_pair=1.88 ms`, `query_triple=4.33 ms`, `for_each_chunk_pair_mut=2.79 ms`, `query_changed_1pct=0.29 ms (dirty=2500)`.
  - Hierarchy (`100,000` entities, 50% roots / 50% children): `propagate_transforms=34.31 ms`.
- `cargo bench -p pp-jobs --bench jobs_stress` (`workers=4`):
  - `100k_jobs`: `68.25 ms` (`1,465,292 jobs/s`, `executed=100000`, `steals=0`).
  - `parallel_for_250k`: `0.05 ms` (`executed=4`, `steals=0`, `sum=31249875000`).
  - `job_graph_1000`: `0.62 ms` (`nodes=1000`, `edges=1800`, `depth=10`, `executed=1000`, `steals=20`).

## Pre-Push Verification Gate (`D:\workspace\@modootoday\pp-agy-core`)

- `specfold check`: exit `0` (`0` errors).
- `specfold guard`: exit `0` (`0` errors, `0` warnings).
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0`.
- `cargo test --workspace`: `245 passed, 0 failed, 0 ignored`.
- `cargo test -p pp-script --no-default-features`: `4 passed, 0 failed, 0 ignored`.
- `cargo run -p pbr-showcase -- --headless-smoke`: exit `0` (`leaks=0`).
- `cargo run -p souls-sandbox -- --headless-sim-smoke`: exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_crc=0x40ce0a8b`, `leaks=0`).

## Notes

- Host benchmarks were executed in `--release` on Windows MSVC (`rustc 1.99.0`); Linux/macOS CI verification executes via `ci / run` on the Pull Request.
- Zero new external Cargo dependencies added. `#![forbid(unsafe_code)]` preserved across `pp-base`, `pp-jobs`, and `pp-ecs`.
