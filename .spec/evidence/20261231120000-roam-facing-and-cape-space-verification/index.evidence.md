---
id: evidence:playpilot/20261231120000
title: Open-world yaw facing unification and character-local cape space verification receipt
status: active
created: 2026-12-31T12:00:00Z
updated: 2026-12-31T12:00:00Z
owners: [role:engine-owner]
tags: [evidence, cape, animation, yaw, open-world, floating-origin, souls-sandbox, webgpu]
verify: manual
rel:
  depends_on:
    - sot:playpilot/seoul-scale-open-world
---

# Open-world yaw facing unification and character-local cape space verification receipt

Verification receipt for eliminating 180-degree reversed character facing past `120 m` and cape detachment across open-world roaming and `512 m` floating-origin shifts on branch `agy/fix/roam-facing-and-cape-space`.

## Root Causes Fixed

1. **180-degree reversed facing past `120 m` (`samples/souls-sandbox/src/game/combat_live.rs`):**
   - `is_open_world_roam` and `auto_tour_active` computed `player_yaw` using `(+dx).atan2(+dz)` (`+Z`-forward), whereas PlayPilot's humanoid mesh, `yaw_facing`, and `WorldAtlasHud` use local `-Z`-forward (`(-dx).atan2(-dz)`).
   - `teleport_to_grace` copied `wp.yaw_rad` (`camera_rig.yaw` convention) directly into `player_yaw`, and `setup_world_vista_shot` hardcoded `PI - 0.36`.
   - Unified all `player_yaw` assignments to `yaw_facing(Vec3::ZERO, dir)`.
2. **Cape detachment (`samples/souls-sandbox/src/game/{cape,combat_live,renderer_bridge}.rs`):**
   - `SimulatedCape` previously simulated in world space (`player_pos`), while `player_pos` stopped updating past `120 m`, `renderer_bridge.rs` hid `player_cape` outside `near_sanctuary`, and `fixed_tick` stepped the cape before open-world roam finalized `player_world_pos` / `render_origin`.
   - Refactored `SimulatedCape` to simulate strictly in character-local space (`character_root(Vec3::ZERO, yaw, scale, &pose)`), taking explicit `character_velocity: Vec3` for relative headwind drag (removing the unused `ground_y` parameter from `step` with zero `#[allow(...)]`).
   - Moved `player_cape.step(...)` to the end of `update_frame` after final `player_world_pos` / `player_yaw` / `pose` updates, removed the `120 m` `player_pos` freeze and `near_sanctuary` cape cull, and computed cape bone transforms in matching character-local space in `push_character`.
   - Added `SimulatedCape::collar_max_drift` and switched foliage interactors / debug player capsule wireframes in `renderer_bridge.rs` to render-relative `(state.player_world_pos - origin).as_vec3()`.

## Exact Measurements

- `specfold check`: `0 error(s), 5 warning(s)` (pre-existing `README.md` L6 warnings only).
- `specfold guard`: `0 error(s), 0 warning(s)`.
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy` (workspace, `pp-physics --all-features`, `pp-editor --features egui-overlay`, `souls-sandbox --features native-demo`, `wasm32-unknown-unknown --no-default-features --features web-demo --lib`) with `-D warnings`: exit `0`.
- `cargo test --workspace`: `398` passed, `0` failed, `1` ignored (includes new `open_world_roam_faces_movement_direction_and_keeps_cape_attached` testing crossing `120 m` & `512 m` origin shifts plus 4-way movement at `grace_crownspire`, `grace_duskcrag`, and `grace_canopy_root` with collar drift `< 0.02 m` and `facing.dot(wish) > 0.98`, plus updated `cape.rs` velocity-drag assertion).
- `cargo test -p pp-physics --features "rapier-backend c-abi-plugin"`: `16/16` `physics_tests`, `5/5` `c_abi_conformance`, `2/2` `c_abi_dynamic_plugin`.

```text
pbr-showcase headless smoke ok: frames=3 passes=9 barriers=18 aliased_bytes=133511184 saved_bytes=13478400 shader_asset=101523478771238069322182629389072692382 hot_reload_ok=1 hot_reload_err=1 bindings=19 platform_ready=true entity_selected=false leaks=0
souls-sandbox headless-sim-smoke ok: ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0
{"schema_version":1,"passed":true,"state_digest":10194958851606152588,"balance":{"entity_count":4,"script_count":1,"enabled_script_count":1,"material_count":1,"has_lighting_override":true,"parries":1,"stance_breaks":2,"guard_counters":1,"ripostes":1,"roll_evades":1,"swept_hits":2,"hot_reload_verified":true,"warnings":[]},"collision":{"overlap_pairs":0,"max_penetration":0.0,"out_of_bounds_entities":0,"rhi_leaks":0},"perf":{"ticks_executed":120,"avg_tick_us":7.3599999999999985,"p95_tick_us":10.4,"max_tick_us":51.5,"estimated_fps":135869.56521739133,"budget_fps":60.0,"within_budget":true}}
souls-sandbox world-tour-smoke ok: area_km2=603.98 span_m=24576 regions=7/7 graces=9/9 tour_dist_km=134.62 elev_min=-24.6 elev_max=836.3 max_cells=49 max_props=197 clipmap_tris=35712 max_origin_err_m=343.47 digest=0x0838e0abfb0fbbc7
souls-sandbox screenshot ok: shot=overview path=.../scratch/overview_v5.png size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=239 particles=180 luma_min=3.0 luma_avg=73.5 luma_max=253.8
souls-sandbox screenshot ok: shot=world_vista path=.../scratch/world_vista_v5.png size=1280x720 adapter="NVIDIA GeForce RTX 2070 SUPER" backend=Vulkan blades=13829 draws=197 particles=0 luma_min=9.1 luma_avg=127.3 luma_max=254.7
```

- Visual inspection confirmed `overview_v5.png` renders the knight's red pleated cape cleanly attached at the shoulder collar with natural folds, and `world_vista_v5.png` preserves exact visual parity (`luma_avg=127.3`).
