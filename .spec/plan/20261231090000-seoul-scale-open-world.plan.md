---
id: plan:playpilot/20261231090000
title: Seoul-scale open world ("The Ashen Reach") implementation plan
status: active
created: 2026-12-31T09:00:00Z
updated: 2026-12-31T09:00:00Z
tags: [open-world, clipmap, streaming, souls-sandbox, world-tour]
verify: manual
rel:
  depends_on:
    - sot:playpilot/seoul-scale-open-world
    - sot:playpilot/runtime-and-scripting-invariants
    - sot:playpilot/crate-architecture
---

# Seoul-scale open world ("The Ashen Reach") implementation plan

Execution plan implementing [[sot:playpilot/seoul-scale-open-world]] inside `samples/souls-sandbox` and generic open-world HUD widgets in `crates/pp-editor`, while keeping `P-codex` crates untouched.

## Milestones

### W1 — Canonical World Field & Region Atlas (`samples/souls-sandbox/src/open_world.rs`)

- Implement deterministic `O(1)` `f64` `SeoulScaleWorldField` spanning `24,576 m x 24,576 m` (`603.98 km^2`) with pure `splitmix64` hash noise, ridged mountain chains (`Crownspire Highlands` `+836 m`, `Duskcrag Caldera` `+632 m`), meandering **Ashen Rift River** (`-24 m` bed / `-18 m` water), **Sunken Isle** island rise, and smooth blending to the handcrafted `(0, 0)` Ashen Gate sanctuary (`r <= 92 m` exact, `92..160 m` blend).
- Define 7 `RegionId` biomes, 9 `GraceWaypoint` fast-travel anchors, and 10 `MacroLandmarkDef` sightline megastructures.
- Add deterministic `run_world_tour_smoke()` verifying area, regions, graces, height finiteness, bounded streaming, floating-origin delta, and cross-run digest stability.

### W2 — 9-Ring Concentric Geo-Clipmap & `f64` Floating Origin

- Implement `ConcentricClipmapState` (`9` rings, `N = 48`, `step_k = 2..512 m`, `2 * step_k` grid snapping, 1-cell inner overlap with `-0.03 * step_k` bias, outer downward seam skirts, amortized `<= 2` dirty ring rebuilds per normal frame).
- Bridge canonical `DVec3` simulation coordinates through a `512 m`-snapped `render_origin: DVec3` before `f32` GPU submission.
- Upload clipmap ring meshes, tiled Ashen Rift River ribbon mesh, Site of Grace beacon pillars, and macro-landmark meshes via `GpuSceneRenderer`.

### W3 — Bounded Cell Streaming & Macro Sightlines

- Implement `CellPropStreamer` over `192 x 192 = 36,864` logical `128 m` cells, keeping only `7 x 7 = 49` active cells (`<= 220` deterministic biome props, zero churn within a cell, excluding sanctuary core and deep river).
- Render all 10 macro-sightline megastructures and 9 Grace beacons across `far = 18_000.0` with atmospheric perspective fog tuned for multi-kilometer readability.

### W4 — World Tour Traversal, Generic `pp-editor` Atlas HUD & WebGPU Delivery

- Add generic `WorldTelemetryHud`, `WorldAtlasHud`, `WorldMapMarker`, and `WorldMarkerKind` to `crates/pp-editor/src/egui_overlay.rs` (zero game-specific names in engine crates).
- Wire traversal controls across native and `wasm32` web runners: `M` (World Atlas & click-to-warp), `X` (On Foot / Spectral Steed / Aerial Tour), `T` (Auto-Tour spline), `G` (next Site of Grace), `Space`/`V` (vertical flight).
- Verify `--world-tour-smoke`, preserved `--headless-sim-smoke` digest (`0x8d7bc50f71b5858c`), `--playtest-telemetry`, 3-OS CI, offscreen RTX 2070 SUPER screenshots (`world_vista`, `world_atlas`, `overview`), `wasm32` WebGPU build, and live GitHub Pages deployment.

### W5 — Optional `P-codex` Engine-Layer Extraction Handoff

- Hand off reusable Ring-2/Ring-3 upgrades to `P-codex`:
  - `crates/pp-world`: promote generic `AnalyticalHeightField` trait and reusable `GeoClipmap` ring builder.
  - `crates/pp-render`: optional reversed-Z infinite projection for ultra-far vistas, physically based Rayleigh/Mie horizon haze, and GPU-instanced static prop batches.
