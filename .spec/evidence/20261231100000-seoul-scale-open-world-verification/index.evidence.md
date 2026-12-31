---
id: evidence:playpilot/20261231100000
title: Seoul-scale open world ("The Ashen Reach") verification receipt
status: active
created: 2026-12-31T10:00:00Z
updated: 2026-12-31T10:00:00Z
owners: [role:engine-owner]
tags: [evidence, open-world, clipmap, streaming, floating-origin, souls-sandbox, webgpu]
verify: manual
rel:
  depends_on:
    - sot:playpilot/seoul-scale-open-world
    - plan:playpilot/20261231090000
---

# Seoul-scale open world ("The Ashen Reach") verification receipt

Verification receipt for implementing [[sot:playpilot/seoul-scale-open-world]] on branch `agy/feat/seoul-scale-open-world` (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` via `wgpu 30.0.1`, plus `wasm32-unknown-unknown --no-default-features --features web-demo`).

## Exact Measurements

### 1. Headless Open-World Tour Smoke (`--world-tour-smoke`)

```text
souls-sandbox world-tour-smoke ok: area_km2=603.98 span_m=24576 regions=7/7 graces=9/9 tour_dist_km=134.76 elev_min=-24.6 elev_max=920.0 max_cells=49 max_props=197 clipmap_tris=37184 max_origin_err_m=343.47 digest=0xa6fc70299eb9dc66
```

- Footprint: `24,576 m x 24,576 m = 603.98 km^2` (~Seoul land footprint).
- Regions visited: `7/7`; Sites of Grace checked: `9/9`; total deterministic spline tour distance: `134.76 km`.
- Elevation envelope: `-24.6 m` (Ashen Rift Riverbed) to `920.0 m` (Crownspire Ridge peak).
- Bounded streaming: `max_cells=49` (`7x7` out of `36,864` logical `128 m` cells), `max_props=197` (cap `220`).
- Constant Geo-Clipmap geometry: `clipmap_tris=37,184` across all `9` camera-snapped nested rings (`step = 2..512 m`).
- Floating-origin precision bound: `max_origin_err_m=343.47 m` (below `370 m` bound across `+-12.3 km`).
- Determinism: identical FNV-1a digest `0xa6fc70299eb9dc66` across consecutive runs.

### 2. Preserved Sanctuary Regression Smokes

```text
pbr-showcase headless smoke ok: frames=3 passes=9 barriers=18 aliased_bytes=133511184 saved_bytes=13478400 ... leaks=0
souls-sandbox headless-sim-smoke ok: ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0
{"schema_version":1,"passed":true,"state_digest":10194958851606152588,"collision":{"overlap_pairs":0,"max_penetration":0.0,"out_of_bounds_entities":0,"rhi_leaks":0},"perf":{"ticks_executed":120,"avg_tick_us":5.859166666666668,"p95_tick_us":8.5,"max_tick_us":29.9,"budget_fps":60.0,"within_budget":true}}
```

### 3. Real-GPU Offscreen Benchmark & Visual Screenshots (`1280x720`, `--release`, RTX 2070 SUPER / Vulkan)

```text
souls-sandbox bench ok: shot=world_vista frames=60 size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 min_ms=4.70 avg_ms=5.56 p95_ms=6.85 max_ms=7.21 equiv_fps=179.8
souls-sandbox screenshot ok: shot=world_vista size=1280x720 render_ms=24.40 luma_min=7.7 luma_avg=116.3 luma_max=254.4
souls-sandbox screenshot ok: shot=world_atlas size=1280x720 render_ms=29.20 luma_min=5.7 luma_avg=55.6 luma_max=226.5
souls-sandbox screenshot ok: shot=overview size=1280x720 render_ms=25.95 luma_min=3.0 luma_avg=73.4 luma_max=253.8
```

- Visual inspection confirmed:
  - `world_vista`: dramatic twilight sky, reflective Ashen Rift River beneath the Great Rift Viaduct, snow-dusted Crownspire Ridge + Obsidian Citadel, `720 m` Colossal Radiant World Tree on eastern horizon, foreground streamed ruins/arches, zero clipmap cracks, crisp top-center telemetry plate.
  - `world_atlas`: obsidian-and-antique-gold `THE ASHEN REACH` modal rendered synchronously on frame 1 via `ui.scope_builder`, displaying the river polyline, 9 clickable Sites of Grace, scale bar, traversal mode toggles, and warp directory.
  - `overview`: preserved Ashen Gate Sanctuary framing with `Tris 37k`, `Cells 49/36,864`, and `Landmarks 10`.

### 4. Static & Automated Test Gates

- `specfold check`: `0 error(s), 5 warning(s)` (pre-existing `README.md` L6 link-syntax warnings only).
- `specfold guard`: `0 error(s), 0 warning(s)`.
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
- `cargo clippy -p pp-editor --features egui-overlay --all-targets -- -D warnings`: exit `0`.
- `cargo clippy -p souls-sandbox --features native-demo --all-targets -- -D warnings`: exit `0`.
- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0`.
- `cargo test --workspace`: exit `0` (includes 4 new `open_world` unit tests and 6 `sandbox_tests`).
