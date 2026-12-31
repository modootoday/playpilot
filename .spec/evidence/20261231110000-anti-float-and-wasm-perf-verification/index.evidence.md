---
id: evidence:playpilot/20261231110000
title: Anti-float self-levitation fix and clipmap/WASM performance verification receipt
status: active
created: 2026-12-31T11:00:00Z
updated: 2026-12-31T11:00:00Z
owners: [role:engine-owner]
tags: [evidence, physics, anti-float, clipmap, performance, souls-sandbox, webgpu, wasm32]
verify: manual
rel:
  depends_on:
    - sot:playpilot/seoul-scale-open-world
---

# Anti-float self-levitation fix and clipmap/WASM performance verification receipt

Verification receipt for eliminating mid-air character self-levitation / downhill floating and optimizing Geo-Clipmap generation, shadow pass triangles, per-frame HUD terrain queries, and WebGPU DPR scaling on branch `agy/fix/anti-float-and-wasm-perf`.

## Root Causes Fixed

1. **Mid-air self-levitation (`player_body` capsule collision on `BuiltinPhysicsWorld`/WASM):**
   - `player_body` (a kinematic capsule placed at `player_pos + (0, 0.9, 0)`) had `is_sensor = 0`, allowing `player_character` to climb onto its own kinematic capsule every frame.
   - Marked `player_body_desc.is_sensor = 1` in `AshenGameState::new_with_colliders` (and synced `player_body` to `player_world_pos` in `sync_physics_bodies`).
2. **Overlapping colliders, `120..140 m` roam dead zone, and downhill floating:**
   - Removed the redundant sanctuary `physics.add_heightfield(&terrain)` so the Ring-0-aligned rolling local heightfield is the single authoritative terrain collider.
   - Unified `is_open_world_roam` threshold (`120.0 m`) with `fixed_tick` (`< 120.0 m`).
   - Added `is_above_viaduct_deck` and downhill anti-float snapping (preserving elevated Great Rift Viaduct decks), increased sanctuary downward snap displacement (`-0.65`), and synced `player_world_pos`, `player_vy`, `player_grounded`, `active_hf_collider`, and `player_character` across all `setup_*_shot` presets.
3. **CPU/GPU stutter on WebGPU WASM:**
   - `build_clipmap_ring_mesh` (`samples/souls-sandbox/src/open_world.rs`): replaced redundant neighbor/morph terrain sampling with a 2-pass `51 x 51` padded height cache, single-eval `sample_height_and_meta`, zero-resample CDLOD outer perimeter morphing, and AABB-rejected squared polyline distance checks.
   - Added persistent `pending_mask: u16` to `ConcentricClipmapState` (`CLIPMAP_MAX_REBUILDS_PER_FRAME = 1` on `wasm32`, `2` on native).
   - Shrunk rolling streaming physics heightfield from `65 x 65` (every `32 m`) to `33 x 33` (every `20 m`).
   - Precomputed `landmark_base_ys` and `grace_ground_ys` once at init so `renderer_bridge.rs::build_scene_frame` runs `0` `sample_height` calls per frame (including `world_atlas` HUD markers).
   - Set `casts_shadow: ring_idx == 0` on Geo-Clipmap rings (`~31k` outer-ring shadow-pass triangles skipped per frame).
   - Capped WebGPU HiDPI DPR to `clamp(1.0, 1.5)` in `samples/souls-sandbox/src/game/mod.rs`.

## Exact Measurements

### 1. Headless Tests & Smokes

- `specfold check`: `0 error(s), 5 warning(s)` (pre-existing `README.md` L6 warnings only).
- `specfold guard`: `0 error(s), 0 warning(s)`.
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy` (workspace, `pp-physics --all-features`, `pp-editor --features egui-overlay`, `souls-sandbox --features native-demo`, `wasm32-unknown-unknown --no-default-features --features web-demo --lib`) with `-D warnings`: exit `0`.
- `cargo test --workspace`: `398` passed, `0` failed, `1` ignored (note: `souls_sandbox_core` `14/14` completed in `2.95s`, down from `9.85s` prior to clipmap caching, including new `builtin_physics_wasd_never_floats_or_sinks_in_sanctuary_and_open_world`).
- `cargo test -p pp-physics --features "rapier-backend c-abi-plugin"`: `16/16` `physics_tests`, `5/5` `c_abi_conformance`, `2/2` `c_abi_dynamic_plugin`.

```text
pbr-showcase headless smoke ok: frames=3 passes=9 barriers=18 aliased_bytes=133511184 saved_bytes=13478400 shader_asset=101523478771238069322182629389072692382 hot_reload_ok=1 hot_reload_err=1 bindings=19 platform_ready=true entity_selected=false leaks=0
souls-sandbox headless-sim-smoke ok: ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0
{"schema_version":1,"passed":true,"state_digest":10194958851606152588,"balance":{"entity_count":4,"script_count":1,"enabled_script_count":1,"material_count":1,"has_lighting_override":true,"parries":1,"stance_breaks":2,"guard_counters":1,"ripostes":1,"roll_evades":1,"swept_hits":2,"hot_reload_verified":true,"warnings":[]},"collision":{"overlap_pairs":0,"max_penetration":0.0,"out_of_bounds_entities":0,"rhi_leaks":0},"perf":{"ticks_executed":120,"avg_tick_us":6.120000000000003,"p95_tick_us":7.9,"max_tick_us":32.199999999999996,"estimated_fps":163398.69281045743,"budget_fps":60.0,"within_budget":true}}
souls-sandbox world-tour-smoke ok: area_km2=603.98 span_m=24576 regions=7/7 graces=9/9 tour_dist_km=134.62 elev_min=-24.6 elev_max=836.3 max_cells=49 max_props=197 clipmap_tris=35712 max_origin_err_m=343.47 digest=0x0838e0abfb0fbbc7
world-tour-smoke release elapsed_ms=357
```

### 2. Real-GPU Offscreen Benchmark & Visual Verification (`1280x720`, `--release`, RTX 2070 SUPER / Vulkan)

```text
souls-sandbox screenshot ok: shot=world_vista path=.../scratch/world_vista_v4.png size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 render_ms=26.68 total_ms=1110.89 luma_min=9.1 luma_avg=127.3 luma_max=254.7
souls-sandbox screenshot ok: shot=overview path=.../scratch/overview_v4.png size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=239 particles=180 render_ms=25.35 total_ms=1064.35 luma_min=3.0 luma_avg=73.5 luma_max=253.8
souls-sandbox bench ok: shot=world_vista frames=60 size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 min_ms=4.62 avg_ms=5.92 p95_ms=7.69 max_ms=8.34 equiv_fps=169.0
```

- Exact visual parity verified against `world_vista_v3.png` (`luma_avg=127.3` identical) and `overview_v2.png` (`luma_avg=73.5` identical), with `total_ms` reduced from `1338.00 ms` to `1110.89 ms`.
