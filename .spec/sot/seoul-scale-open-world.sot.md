---
id: sot:playpilot/seoul-scale-open-world
title: Seoul-scale dark-fantasy open world ("The Ashen Reach") canon and procedural rendering invariants
status: active
created: 2026-12-31T09:00:00Z
updated: 2026-12-31T10:20:00Z
owners: [role:engine-owner]
tags: [open-world, procedural, clipmap, streaming, floating-origin, souls-sandbox]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-intent
    - sot:playpilot/runtime-and-scripting-invariants
    - sot:playpilot/crate-architecture
---

# Seoul-scale dark-fantasy open world ("The Ashen Reach") canon and procedural rendering invariants

Version 0.2.0. Canonical world design and computational optimization contract for PlayPilot's playable open-world vertical slice inside `samples/souls-sandbox` (*PlayPilot: Ashen Gate* -> *The Ashen Reach*).

All names, lore, landmarks, and geography are 100% clean-room original PlayPilot creations inspired by dark-fantasy verticality, macro-sightline composition, and seamless exploration.

## Rule

### 1. World footprint and macro-geography

1. **Footprint:** `24,576 m x 24,576 m = 603.98 km^2` (`X, Z` in `[-12,288.0, +12,288.0]` in `f64`), matching the real-world land footprint of Seoul (~605 km^2).
2. **Elevation envelope:** `-24.0 m` (Ashen Rift Riverbed) to `+836.0 m` (Crownspire Ridge summit), with river water plane at `-18.0 m`.
3. **Seven interconnected regions and nine Sites of Grace:**

| Region | Anchor Grace | World `(X, Z)` meters | Signature macro-sightline & biome |
| --- | --- | --- | --- |
| Ashen Gate Sanctuary | Ashen Gate Overlook | `(0, +21.8)` | Handcrafted starting plateau, Shattered Causeway, Pale Gate Cathedral, and Ashen Warden boss seamlessly blended into the continental plateau. |
| Crownspire Highlands | Crownspire Terrace | `(-640, -7,420)` | Northern granite massif rising to `+836 m`, crowned by the `280 m` Obsidian Sky-Citadel. |
| Crownspire Highlands | Northern Watchtower | `(+4,800, -8,200)` | Northeastern alpine sentinel tower overlooking the radiant eastern valley. |
| The Sunken Isle | Great Rift Viaduct | `(+220, +2,400)` | Central colossal viaduct spanning the `1.1 km`-wide meandering Ashen Rift River. |
| The Sunken Isle | Sunken Isle Crossing | `(-3,200, +2,150)` | Misty mid-river island anchored by the `185 m` Sunken Isle Belltower. |
| Verdant Canopy Spire | Canopy Root Shrine | `(+7,200, -1,600)` | Eastern amber highlands beneath the `720 m` Colossal Radiant World Tree visible across the entire `604 km^2` span. |
| Mire of Weeping Bells | Weeping Belfry Causeway | `(-8,100, +680)` | Western flooded estuary with submerged stone causeways and tilted cathedral belfries. |
| Cindersteppe Citadel | Cindersteppe Bastion | `(+6,200, +6,600)` | Southeastern obsidian terraces anchored by the `555 m` Gilded Spire of Cinders. |
| Duskcrag Caldera | Duskcrag Rim | `(-2,100, +8,400)` | Southern volcanic basalt ridge rising to `+632 m` with northern panorama across the river to Crownspire Ridge. |

### 2. Computational optimization invariants

4. **Zero-allocation `O(1)` analytical world field:** Terrain elevation, slope, river carving, and biome shading MUST be evaluated deterministically on demand in `f64` from pure coordinate math (`0 bytes` stored for unvisited terrain, avoiding ~2.4 GiB for a naive `2 m` grid over `604 km^2`).
5. **Handcrafted sanctuary continuity:** Within radius `92 m` of `(0, 0)`, the analytical field delegates to the sculpted Ashen Gate sanctuary heightfield so existing boss combat, navigation, and live `F1` terrain sculpting remain exact. Between `92 m` and `160 m`, a `smoothstep` skirt blends cleanly into the continental plateau.
6. **Camera-snapped concentric Geo-Clipmap:** Render the continent through `9` nested rings (`N = 48`, cell spacings `2, 4, 8, 16, 32, 64, 128, 256, 512 m`, covering >`24 km` horizon). Each ring snaps its `f64` anchor to `2 * step_k` to eliminate vertex swimming, centers its `24 x 24` inner hole on ring `k-1`'s exact `inner_hole_offset`, morphs outer transition vertices (`20..24` cells) smoothly onto ring `k+1`'s exact coarse grid edges (eliminating artificial vertical drop biases and T-junction cracks), and caps amortized mesh rebuilds at `<= 3` dirty rings per normal frame (immediate full rebuild on initial load or fast-travel warp). Total terrain geometry remains constant `O(1)` (~`34k-42k` triangles, `< 2.5 MiB` vertex/index memory) regardless of world area.
7. **Strict `f64` floating-origin render bridge:** Simulation positions stay canonical `DVec3`. Before GPU upload, all world positions subtract a `512 m`-snapped `render_origin: DVec3` so `f32` vertex transforms remain within `<= 370 m` of origin (`< 0.05 mm` precision anywhere across `±12.3 km`).
8. **Bounded `O(1)` cell prop streaming and macro sightlines:** Logical streaming grid is `192 x 192 = 36,864` cells (`128 m` each). Only the active `7 x 7 = 49` cell window around the camera materializes deterministic cell-hashed props (strictly capped at `<= 220` active props). Ten macro-sightline megastructures and nine Site of Grace beacon pillars remain visible at long range (`RenderCamera.far = 18_000.0`).
9. **Seamless World Tour traversal and fast-travel:** Playable on both native desktop (`native-demo`) and browser WebGPU/WASM (`web-demo`) with three traversal speeds (`On Foot` `4.2-6.6 m/s`, `Spectral Steed` `32-55 m/s`, `Aerial Tour` `140-360 m/s`), a closed-loop `Auto-Tour` sightseeing spline across all seven regions, and an interactive `World Atlas` (`M`) enabling click-to-warp fast-travel across all nine Sites of Grace.

### 2b. Continuous terrain and biome transition invariants

10. **Partition-of-unity organic biome blending:** Domain-warped continuous weights `w_i(x, z)` in `[0, 1]` with `sum(w_i) = 1.0` MUST drive BOTH elevation geomorphology and PBR surface palettes (`albedo`, `roughness`, `ao`) across all seven regions, eliminating straight-line biome seams anywhere on the `603.98 km^2` continent.
11. **`C^2` quintic transitions and smooth extrema:** Use quintic `smootherstep` (`6t^5 - 15t^4 + 10t^3`) and polynomial `smin`/`smax` (no hard clamped summit plateaus) across mountain massifs, riverbanks, and the `(0, 0)` sanctuary rim blend (`92..240 m`).
12. **Hydrological valley connectivity:** Three meandering smooth-min tributary valleys connect northern, eastern, and southern highlands directly into the central Ashen Rift River.
13. **Continental road spline grading:** An analytical curved causeway network connects all nine Sites of Grace and the three Great Rift Viaducts, moderating micro-roughness along roadbeds, blending weathered stone/earth road surface color, and excluding streamed props from road corridors and steep cliffs.
14. **Ecotone prop blending:** `CellPropStreamer` samples `sample_biome_weights` probabilistically so flora and ruins interleave organically across transition zones.

### 2c. Character physics and anti-sink ground-contact invariants

15. **Exact triangle-plane heightfield interpolation:** `pp-physics` heightfield queries MUST interpolate the exact rendered quad diagonal `(i00, i01, i11)` / `(i00, i11, i10)` so physics contact matches rendered terrain triangles identically.
16. **Multi-point capsule footprint support and unconditional anti-sink depenetration:** Both `BuiltinPhysicsWorld` and `RapierPhysicsBackend` MUST expose `PhysicsBackend::set_character_position` (keeping `PHYSICS_C_ABI_VERSION = 1` unchanged), sample capsule footprint support against uphill slopes, slide smoothly along oblique unwalkable cliff contours, and unconditionally depenetrate characters found below terrain or solid colliders.
17. **Rolling local streaming collider and bridge decks:** `souls-sandbox` streams a `65 x 65` (`128 m x 128 m` at `2 m` spacing) Ring-0-aligned local heightfield collider around the player alongside static box colliders for all three Great Rift Viaduct decks.
18. **Canonical `FootLocker` grounding:** `FootLocker` MUST sample the canonical open-world rendered ground surface (never the finite `256 m` sanctuary heightmap), reset during `SpectralSteed`, `AerialTour`, `Auto-Tour`, `DodgeRoll`, `Dead`, and teleports, and clamp vertical IK offsets to `[-0.22, +0.22] m`.

### 3. Engine-first separation and provider boundaries

19. **`pp-editor` stays game-agnostic:** HUD widgets for open-world telemetry and atlas maps MUST accept generic structs (`WorldTelemetryHud`, `WorldAtlasHud`, `WorldMapMarker`) with zero hardcoded PlayPilot lore or region names.
20. **Sample containment and extraction path:** World canon and procedural clipmap implementation ship first in `samples/souls-sandbox` (`P-agy` owned). Extraction of reusable analytical terrain/clipmap traits into `pp-world` and long-range reversed-Z/Rayleigh sky/instanced-prop enhancements into `pp-render` are tracked as a separate `P-codex` handoff.
21. **Regression invariance:** Existing `--headless-sim-smoke` deterministic digest (`0x8d7bc50f71b5858c`) and `--playtest-telemetry` MUST remain unchanged. Open-world guarantees are verified separately by `--world-tour-smoke`.

## Why

A naive heightmap for a `604 km^2` world at `2 m` spacing requires `~151 million` vertices (`~2.4 GiB` height data alone) and overwhelms browser WebGPU memory. Analytical `O(1)` generation, camera-snapped concentric clipmap rings, floating-origin `f64 -> f32` shifting, and bounded `7 x 7` cell streaming deliver continuous Seoul-scale horizons at constant memory and triangle budget across both desktop GPUs and WebGPU/WASM.

## Verification

1. `souls-sandbox --world-tour-smoke` confirms `area_km2=603.98`, `span_m=24576`, `regions=7/7`, `graces=9/9`, finite elevation span `> 750 m`, `max_cells <= 49`, `max_props <= 220`, floating-origin delta `<= 370 m`, and identical FNV-1a digest across two consecutive runs.
2. `souls-sandbox --headless-sim-smoke` preserves exact deterministic digest `0x8d7bc50f71b5858c` (`leaks=0`).
3. Native `--release` offscreen GPU screenshots (`--shot world_vista`, `--shot world_atlas`, `--shot overview`) visually verify distant sightlines, river valley framing, zero clipmap cracks, and legible World Atlas UI.
4. `wasm32-unknown-unknown --no-default-features --features web-demo` compiles cleanly and deploys via GitHub Pages.
