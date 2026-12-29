---
id: evidence:playpilot/20261230030000
title: M15 CC0-1.0 External Gitlink PBR and Rigging Verification Evidence
status: active
created: 2026-12-29T23:00:00Z
updated: 2026-12-29T23:00:00Z
owners: [playpilot]
tags: [evidence, m15, cc0, gitlink, submodule, gltf, pbr, rigging, skinning, vulkan]
rel:
  depends_on:
    - plan:playpilot/20261229220000
    - evidence:playpilot/20261230020000
    - sot:playpilot/public-surface
    - sot:playpilot/structural-conventions
    - sot:playpilot/crate-architecture
---

# M15 CC0-1.0 External Gitlink PBR and Rigging Verification Evidence

Verification receipt recorded on branch `agy/feat/m15-cc0-gitlink-rigging-tests` on a **Windows MSVC host** (`rustc 1.99.0` / `cargo 1.99.0`) and **NVIDIA GeForce RTX 2070 SUPER** (`Vulkan` via `wgpu 30.0.1`).

> **Scope honesty:** All external third-party 3D models, PBR maps, rigs, and animations live strictly outside PlayPilot's Git blob history via pinned `gitlink` submodules (mode `160000`, `shallow = true`). Real-GPU renders use PlayPilot's `GpuSceneRenderer` with vertex-sampled cooked `BaseColor` PNG mip0 colors (dedicated per-material GPU texture binding for arbitrary imported glTF materials remains future work).

## 1. Pinned `CC0-1.0` External `gitlink` Submodules (`mode 160000`)

| Submodule Path | Upstream URL | Pinned Commit SHA | License Policy |
|----------------|--------------|-------------------|----------------|
| `third_party/gltf-sample-assets` | `https://github.com/KhronosGroup/glTF-Sample-Assets.git` | `6927e3f720516e33929f0361d564a2c075f4b3d2` | Mixed upstream repo; strict sparse-checkout + manifest allowlist (`FlightHelmet`, `BoomBox`, `Lantern`, `ToyCar`, `SimpleSkin`, `LICENSES`) |
| `third_party/universal-animation-library` | `https://github.com/J-Ponzo/gltf-universal-animation-library.git` | `e24c23cf2a1323488a3faa226ea7ea21f644b73e` | `CC0-1.0` (`LICENSE`) |
| `third_party/cc0-rigged-characters` | `https://github.com/Vuena/free-low-poly-characters-cc0.git` | `2c7dcbfcbbc7ebd977e2713c8effc4a635acd363` | `CC0-1.0` (`LICENSE`) |

- Verified `git ls-files --stage third_party/` contains **ONLY mode `160000` gitlinks** plus the tracked text manifest `third_party/cc0-manifest.toml` (zero raw binary blobs committed).
- Fetch helper scripts: `scripts/init-cc0-assets.ps1` and `scripts/init-cc0-assets.sh` (LF).
- Explicit non-CC0 blocklist enforced in `cc0_gitlink_tests.rs`: `DamagedHelmet`, `Sponza`, `BrainStem`, `Models/Fox`, `RiggedFigure`, `RiggedSimple`, `RecursiveSkeletons`.

## 2. Cooked Real CC0 Asset Suite (`cc0_gitlink_tests.rs`)

Executed with `PLAYPILOT_REQUIRE_CC0_ASSETS=1 cargo test -p pp-cook --test cc0_gitlink_tests` (**2 passed, 0 failed** in `21.25s`):

| Asset ID | File | Meshes | Images | Joints | Animations | Formats |
|----------|------|--------|--------|--------|------------|---------|
| `flight-helmet` | `FlightHelmet.gltf` | `6` | `15` (external PNG) | `0` | `0` | `PPMH`/`PPTX` |
| `boom-box` | `BoomBox.glb` | `1` | embedded PNG | `0` | `0` | `PPMH`/`PPTX` |
| `lantern` | `Lantern.glb` | `3` | embedded PNG | `0` | `0` | `PPMH`/`PPTX` |
| `toy-car` | `ToyCar.glb` | `3` | embedded PNG | `0` | `0` | `PPMH`/`PPTX` |
| `simple-skin` | `SimpleSkin.gltf` | `1` | `0` | `2` | `1` | `PPMH`/`PPSK`/`PPAN` |
| `universal-animation-library` | `AnimationLibrary_Godot_Standard.gltf` | `1` | `0` | `53` | `46` | `PPMH`/`PPSK`/`PPAN` |
| `blocky-knight` | `blocky_03_knight.glb` | `1` | embedded PNG | `22` | `10` | `PPMH`/`PPTX`/`PPSK`/`PPAN` |

All 7 assets passed upstream CC0 license proof checks, sandboxed URI loading, finite attribute validation, normalized skin weight checks, `PPSK`/`PPAN` codec round-trips, finite `evaluate_skin_matrices` evaluation at `t = 0.0, 0.25, 0.5`, and byte-identical deterministic `.pppak` builds across repeated runs.

## 3. Codecs and GPU Skinning Upgrades

- **`pp-assets` (`crates/pp-assets/src/rig_codec.rs`, `guid.rs`):** Added `PPSK` v1 (`SkeletonAssetChunk`), `PPAN` v1 (`AnimationClipChunk`), `evaluate_skin_matrices`, `AssetKind::{Skeleton, Animation}`, and `proptest` / single-bit-flip corruption tests (`40` unit tests passing, `0` warnings).
- **`tools/pp-cook` (`src/gltf_cook.rs`, `src/lib.rs`):** Added `CookedGltfScene`, `CookedTextureAsset`, and `cook_gltf_file(path: &Path)` with sandboxed relative sibling `.bin`/`.png` URI resolution (rejects `..`, absolute paths, escapes), embedded GLB PNG decoding, skin extraction, and animation clip extraction.
- **`pp-render` (`src/skinning.rs`, `src/gpu_renderer.rs`):** Generalized `SkinnedMeshData::is_valid_for_bone_count` and `GpuSceneRenderer::upload_skinned_mesh_with_bones` so real imported glTF rigs with arbitrary joint counts (e.g. `22` or `53` joints) upload cleanly to GPU vertex skinning without being clamped to the procedural 14-bone rig.

## 4. Real-GPU Renders (RTX 2070 SUPER / Vulkan, `1280x720`, `--release`)

Executed via `cargo run -p pbr-showcase --features native-demo --release -- --render-cc0-test <scratch_dir>`:

| Asset | Output PNG (scratch, untracked) | Geometry / Rig Stats | Render Time | Luminance (`min / avg / max`) |
|-------|---------------------------------|----------------------|-------------|-------------------------------|
| `FlightHelmet` (CC0 2K PBR) | `m15_cc0_flight_helmet.png` | `6` meshes, `55,392` verts, `94,722` tris, `15` PNG textures | `8.53 ms` | `0.0 / 129.1 / 247.7` |
| `blocky_03_knight` (CC0 rigged) | `m15_cc0_rigged_knight.png` | `3,532` verts, `3,792` tris, `22` joints, `10` anims (`clip=wave`, `t=0.35s`) | `3.19 ms` | `0.0 / 139.5 / 217.4` |

Both renders were visually inspected and confirmed free of degenerate geometry, inverted winding, or NaN artifacts. Zero new external Cargo dependencies were added (all 7 CC0 assets use pure PNG textures).
