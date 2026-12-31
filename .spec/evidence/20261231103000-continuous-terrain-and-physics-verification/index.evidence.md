---
id: evidence:playpilot/20261231103000
title: Continuous C2 terrain blending and anti-sink physics verification receipt
status: active
created: 2026-12-31T10:30:00Z
updated: 2026-12-31T10:30:00Z
owners: [role:engine-owner]
tags: [evidence, open-world, terrain, physics, anti-sink, clipmap, souls-sandbox, webgpu]
verify: manual
rel:
  depends_on:
    - sot:playpilot/seoul-scale-open-world
---

# Continuous C2 terrain blending and anti-sink physics verification receipt

Verification receipt for Sections 2b and 2c of [[sot:playpilot/seoul-scale-open-world]] (v0.2.0) on branch `agy/feat/continuous-terrain-and-physics` (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` via `wgpu 30.0.1`, plus `wasm32-unknown-unknown --no-default-features --features web-demo`).

## Summary of Changes Verified

- **`crates/pp-physics` (`abi.rs` unchanged, `PHYSICS_C_ABI_VERSION = 1`):**
  - Added default-implemented `PhysicsBackend::set_character_position`.
  - Upgraded `HeightfieldEntry::sample_height_and_normal` to exact triangle-plane interpolation matching canonical quad diagonals `(i00, i01, i11)` / `(i00, i11, i10)`.
  - Added 5-point capsule footprint support (`sample_capsule_support`) and unconditional anti-sink depenetration (`highest_terrain_at_footprint`) with oblique cliff contour sliding in `BuiltinPhysicsWorld::move_character`.
  - Added Rapier axis-parity `move_character` configuration (`up: y_axis`, `offset: 0.02`, `slide: true`, `snap_to_ground`) plus post-move vertical raycast anti-sink guard.
- **`samples/souls-sandbox/src/open_world.rs`:**
  - Quintic `smootherstep_f64`, `smin_f64`, `smax_f64`, `smooth_terrace_f64`, and domain-warped 7-biome partition-of-unity weights driving both geomorphology and PBR palettes.
  - Three meandering tributary gorges, six continental road splines connecting all nine Sites of Grace and three Great Rift Viaducts, and soft upper peak smoothing (`smin_f64(h.max(-25.5), 915.0, 48.0)`).
  - Exact `inner_hole_offset` alignment between adjacent Geo-Clipmap rings, outer 4-cell CDLOD perimeter morphing toward coarse-edge midpoints, corrected outward-facing winding on all four perimeter skirts, and `sample_clipmap_ring0_triangle_y`.
  - Ecotone probabilistic prop selection with roadbed (`> 0.25`) and steep-cliff (`normal.y < 0.72`) exclusion.
- **`samples/souls-sandbox/src/game/{systems,world_builder,combat_live}.rs`:**
  - Rolling `65 x 65` (`128 m x 128 m` at `2 m` spacing) Ring-0-aligned streaming physics heightfield collider and static box colliders for all three Great Rift Viaduct decks.
  - Real `move_character` integration with gravity, Ring-0 triangle anti-sink floor clamping, canonical `FootLocker` grounding, `respawn_at_grace` state/collider resynchronization, and terrain-safe `setup_world_vista_shot` camera altitude clamping.

## Exact Measurements

### 1. Headless Open-World Tour Smoke (`--world-tour-smoke`)

```text
souls-sandbox world-tour-smoke ok: area_km2=603.98 span_m=24576 regions=7/7 graces=9/9 tour_dist_km=134.62 elev_min=-24.6 elev_max=836.3 max_cells=49 max_props=197 clipmap_tris=35712 max_origin_err_m=343.47 digest=0x0838e0abfb0fbbc7
```

### 2. Preserved Sanctuary Regression & Telemetry Smokes

```text
pbr-showcase headless smoke ok: frames=3 passes=9 barriers=18 aliased_bytes=133511184 saved_bytes=13478400 shader_asset=101523478771238069322182629389072692382 hot_reload_ok=1 hot_reload_err=1 bindings=19 platform_ready=true entity_selected=false leaks=0
souls-sandbox headless-sim-smoke ok: ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0
{"schema_version":1,"passed":true,"state_digest":10194958851606152588,"balance":{"entity_count":4,"script_count":1,"enabled_script_count":1,"material_count":1,"has_lighting_override":true,"parries":1,"stance_breaks":2,"guard_counters":1,"ripostes":1,"roll_evades":1,"swept_hits":2,"hot_reload_verified":true,"warnings":[]},"collision":{"overlap_pairs":0,"max_penetration":0.0,"out_of_bounds_entities":0,"rhi_leaks":0},"perf":{"ticks_executed":120,"avg_tick_us":5.090833333333324,"p95_tick_us":5.0,"max_tick_us":28.099999999999998,"estimated_fps":196431.49451628778,"budget_fps":60.0,"within_budget":true}}
```

### 3. Real-GPU Offscreen Benchmark & Visual Verification (`1280x720`, `--release`, RTX 2070 SUPER / Vulkan)

```text
souls-sandbox screenshot ok: shot=world_vista path=.../scratch/world_vista_v3.png size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 render_ms=24.09 total_ms=1338.00 luma_min=9.1 luma_avg=127.3 luma_max=254.7
souls-sandbox screenshot ok: shot=world_atlas path=.../scratch/world_atlas_v3.png size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 render_ms=25.65 total_ms=1337.51 luma_min=5.4 luma_avg=59.8 luma_max=226.5
souls-sandbox bench ok: shot=world_vista frames=60 size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 min_ms=4.76 avg_ms=5.26 p95_ms=6.05 max_ms=6.84 equiv_fps=190.0
```

- Visual inspection (`world_vista_v3.png`, `world_atlas_v3.png`, `overview_v2.png`) confirmed:
  - `world_vista_v3.png` (`Elev 433m`, `Tris 35k`, `Cells 49/36,864`, `Landmarks 10`): clean elevated sightline overlooking the Ashen Rift River, Great Rift Viaduct, smooth 7-biome terrain transitions, Crownspire Obsidian Citadel ridge, and Radiant World Tree; zero floating props, zero sky cracks, zero clipmap seam lines.
  - `world_atlas_v3.png`: crisp frame-1 `THE ASHEN REACH` modal with non-overlapping labels, river curve, 9 Sites of Grace, and traversal controls.
  - `overview_v2.png`: knight standing cleanly grounded on Ashen Gate Sanctuary paving stones.

### 4. Static & Automated Test Gates

- `specfold check`: `0 error(s), 5 warning(s)` (pre-existing `README.md` L6 link-syntax warnings only).
- `specfold guard`: `0 error(s), 0 warning(s)`.
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
- `cargo clippy -p pp-physics --all-features --all-targets -- -D warnings`: exit `0`.
- `cargo clippy -p pp-editor --features egui-overlay --all-targets -- -D warnings`: exit `0`.
- `cargo clippy -p souls-sandbox --features native-demo --all-targets -- -D warnings`: exit `0`.
- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0`.
- `cargo test --workspace`: `398` passed, `0` failed, `1` ignored (exit `0`).
- `cargo test -p pp-physics --features "rapier-backend c-abi-plugin"`: `16/16` `physics_tests`, `5/5` `c_abi_conformance`, `2/2` `c_abi_dynamic_plugin` (exit `0`).
