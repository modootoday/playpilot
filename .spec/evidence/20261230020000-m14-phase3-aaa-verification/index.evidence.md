---
id: evidence:playpilot/20261230020000
title: M14 Phase 3 AAA Pipeline, Rendering, Editor, C-ABI and WebGPU Verification Evidence
status: active
created: 2026-12-29T17:48:00Z
updated: 2026-12-29T17:48:00Z
owners: [playpilot]
tags: [evidence, m11, m12, m13, m14, verification, gltf, ssao, godrays, skinning, editor, cabi, webgpu, wasm, license]
rel:
  depends_on:
    - plan:playpilot/20261229220000
    - evidence:playpilot/20261230005000
    - evidence:playpilot/20261229235000
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - adr:playpilot/20261229213500
---

# M14 Phase 3 Verification Evidence (M11-M14)

Verification receipt recorded on branch `agy/feat/m12-nextgen-rendering-ssao-godrays` (stacked on M11 branch `agy/feat/m11-assets-gltf-textures-skinning`, PR #15 / PR #16) on a **Windows MSVC host** (`rustc 1.99.0` / `cargo 1.99.0`), **NVIDIA GeForce RTX 2070 SUPER** (`Vulkan` via `wgpu 30.0.1`), and **Chromium WebView WebGPU** targeting `wasm32-unknown-unknown` with **WebAssembly SIMD128**.

> **Scope honesty:** Native GPU renders and benchmarks ran offscreen at `1280x720` (`--release`) on a single RTX 2070 SUPER (`Vulkan`). Live browser WebGPU rendering ran in a single Chromium WebView session over `http://127.0.0.1:8088/` (server stopped after capture). The following remain **pending and unverified**: cross-browser Safari and Firefox WebGPU QA, human owner interactive browser/native playtest (audio unlock, pointer lock, combat feel, live swapchain pacing), Binaryen `>= 119` `wasm-opt` pass, Linux/macOS CI matrix execution, native C/C++ DLL dynamic loading beyond pure-safe Rust vtable/trait conformance tests, `cargo-deny` advisory database verification, and Level A2 release actions (`v0.1.0` tag, `crates.io` publish, branch ruleset changes, and `private` -> `public` visibility flip).

## 1. Phase 3 Implementation Summary (M11-M14)

- **M11 — Asset Pipeline & GPU Skinning (`PR #15`, `8965a93`):**
  - `pp-assets`: `PPMH` v1 mesh codec (`mesh_codec.rs`), `PPTX` v1 texture codec (`tex_codec.rs`), and deterministic `generate_rgba8_mipmaps` (`36` tests).
  - `tools/pp-cook`: `gltf = "=1.4.1"` (`default-features = false`, `utils`, `names`, `base64`) + `png` offline cooker compiling `.glb`/embedded `.gltf` and `.png` sources into deterministic `.pppak` packs (`9` tests).
  - `pp-render`: 6-layer seamless `512x512` mipmapped PBR texture atlas (`textures.rs`), 14-bone GPU-skinned humanoid rig (`skinning.rs`), and `vs_skinned` with bone matrix storage buffer (`gpu-renderer` `19` tests across M12/M14).
- **M12 — Next-Gen Rendering Fidelity (`PR #16`, `c86375d`):**
  - `depth_prepass.wgsl`, half-res 12-tap `ssao.wgsl` + 5x5 depth-aware bilateral `ssao_blur.wgsl`, world-space triplanar `MossEarth`/`SlateCliff` strata and Gram-Schmidt TBN normal mapping (`pbr_scene.wgsl`), 2-layer animated volumetric twilight clouds (`sky.wgsl`), half-res 16-tap crepuscular `godrays.wgsl` + `godrays_composite.wgsl`, and curved HDR weapon slash ribbons (`ribbon.wgsl`).
  - `pp-editor`: `F1` Studio controls (`enable_ssao`, `enable_god_rays`, `enable_normal_maps`, `ssao_strength`, `god_ray_intensity`).
  - `samples/souls-sandbox`: GPU-skinned armored knight, patrolling Hollow Sentinels, towering Ashen Warden, full `MaterialAtlasId` assignments, and rolling 12-tick weapon slash ribbons.
- **M13 — Deep Gameplay, `Rapier3D` + `NavMesh3D`, 3-Zone World & `F1` 3D Editor (`13b5d76`):**
  - `pp-editor`: `gizmo.rs` (`screen_to_world_ray`, `ray_aabb_intersect`) and `SCENE INSPECTOR` (3D picking toggle, `Pos X/Y/Z`, `Yaw`, `Scale`, `Undo`/`Redo`, `Export JSON`/`Import JSON`).
  - `samples/souls-sandbox`: `DemoPhysics` (`RapierPhysicsBackend` on `native-demo`, `BuiltinPhysicsWorld` fallback on `web-demo`), `WorldNav` (`NavMesh3D` + `NavCrowd` steering + `F5` wireframe debug lines), 3-zone open world (*Overlook Shrine*, *Shattered Causeway* w/ *Pale Bridge Captain* mini-boss + Golden Seed Chest `3 -> 5` flasks / `+3,500` Runes, *Pale Gate Cathedral* w/ Fog Gate & Ashen Warden), 3 swappable weapons (`[1]` Longsword & Shield, `[2]` Colossal Ash Greatsword, `[3]` Twin Curved Daggers), `[F]` FP skills, Critical Riposte (3x dmg, 6-frame hit-stop, FOV pulse), and 24 editable `SceneBlueprint` props (`--shot editor`).
- **M14 — Zero-Warning MSVC, Pure-Safe C-ABI Plug-In Tests, Visual/UI Polish & WebGPU Sync:**
  - Renamed `[lib] name = "souls_sandbox_core"` in `samples/souls-sandbox/Cargo.toml` (keeping `[[bin]] name = "souls-sandbox"` and `--out-name souls_sandbox` for web output), eliminating Windows MSVC PDB collision warnings (**0 Cargo/compiler warnings** across all 17 workspace members).
  - Pure-safe (`#![forbid(unsafe_code)]`) C-ABI plug-in conformance tests in `crates/pp-physics/tests/c_abi_conformance.rs` (all 12 `PhysicsCAbiVTable` slots + descriptor round-trips + `create_body -> step -> raycast -> destroy_body` lifecycle) and `crates/pp-nav/tests/c_abi_conformance.rs` (`NavCAbiVTable` + `poly_count -> find_nearest_poly -> sample_height -> find_path`).
  - Visual & UI polish: shifted `RUNES` currency plate left of `PLAYPILOT STUDIO` panel, added `studio_labeled_slider` with bounded width so resizable `egui::Panel::right` remains stably docked across live multi-frame runs, updated `RenderGraphInspector` to list all 10 live passes (`Passes: 10 | Barriers: 12`), guarded 4 `normalize(mix(...))` blends in `pbr_scene.wgsl`, damped metallic oxide ambient/specular washout with warm gold grazing rim, and replaced `select(..., x / len, len > eps)` with `x / max(len, eps)` in `ssao`/`godrays`/`depth_prepass.wgsl`.
  - **WebGPU/Tint WGSL uniformity fix:** hoisted `dpdx`/`dpdy` into uniform control flow in `pbr_scene.wgsl` and replaced all 12 `textureSample(...)` calls inside non-uniform fragment branches with `textureSampleGrad(...)` (fixes silent Chromium Tint pipeline rejection / black canvas). Attached `device.on_uncaptured_error` console error reporting in `samples/souls-sandbox/src/game/mod.rs` (`web_runner`).

## 2. Native GPU Receipts (RTX 2070 SUPER / Vulkan, `1280x720`, `--release`)

- **60-frame benchmark (`cargo run -p souls-sandbox --features native-demo --release -- --bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, after `textureSampleGrad` fix):**
  - `min_ms=4.96 avg_ms=5.53 p95_ms=6.31 max_ms=6.53 equiv_fps=180.9` (`blades=13829 draws=122 particles=148`).
- **Offscreen `1280x720` captures (local scratch directory, zero PNGs committed to git):**
  - `m14_boss.png` (post-`textureSampleGrad` fix): `render_ms=13.33 luma_avg=97.3 luma_max=253.5`.
  - `m14_phase2.png`: `render_ms=14.26 luma_avg=67.8 luma_max=228.7`.
  - `m14_editor.png` (post-slider-width fix): `render_ms=22.58 luma_avg=94.4 luma_max=252.3` (`Passes: 10 | Barriers: 12`, `Transient: 72.66 MB | Aliased: 65.38 MB (saved 7.27 MB)`).
- **Headless deterministic simulation smoke (`cargo run -p souls-sandbox -- --headless-sim-smoke`):**
  - `ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0`.

## 3. WebGPU + WASM SIMD128 Bundle & Live Chromium Receipt

Built via `.\samples\souls-sandbox\web\build-wasm.ps1 -SkipOptimize` (`[profile.wasm-release]`, `RUSTFLAGS="-C target-feature=+simd128"`, `wasm-bindgen 0.2.130`, zero `.wasm` committed to git):

| Artifact | Raw Size | Gzip-9 Size (Python) |
|----------|----------|----------------------|
| `souls_sandbox_bg.wasm` | `6,339,087 bytes` (`6.05 MiB`) | `1,940,206 bytes` (`1.85 MiB`) |
| `souls_sandbox.js` | `106,286 bytes` (`0.10 MiB`) | `17,332 bytes` (`0.02 MiB`) |

- Note: PowerShell `.NET GZipStream` reported `1,976,640 bytes` (`1.89 MiB`) for `souls_sandbox_bg.wasm`.
- **Live Chromium WebView (`http://127.0.0.1:8088/?v=m14fix3`, `1280x800`, server stopped after check):**
  - `#playpilot-canvas` rendered live 3D *PlayPilot: Ashen Gate* (ashlar arches, twilight volumetric clouds, Golden World Tree, glowing Site of Grace, braziers, patrolling Hollow Sentinel with hit-flash & sparks, triplanar mossy cliff terrain, 6,500 grass blades).
  - `#status` and `#error-banner` hidden; **`0` console errors** (zero `WebGPU uncaptured error:` messages, zero WGSL validation errors); **`0` failed HTTP requests** (`GET /?v=m14fix3`, `/pkg/souls_sandbox.js`, `/pkg/souls_sandbox_bg.wasm` all HTTP `200`).
  - Pressing `F1` opened `PLAYPILOT STUDIO` stably docked on the right edge (~300px) across multi-frame rendering (`37.7 FPS`, `26.49 ms`, `p99 33.3 ms`, `Draws: 121`, `Grass: 6500`, `Passes: 10 | Barriers: 12`) with **zero overlap** against `RUNES 1,250`, HP/FP/Stamina bars, weapon/physics badge (`[1] Longsword & Shield`, `PHYS: Builtin`), or bottom controls hint.
- **Optimizer disclosure:** Binaryen `wasm-opt 117` still crashes on Rust 1.99 SIMD128 (`Precompute.cpp:838`); `build-wasm.ps1` retains the fat-LTO LLVM `wasm-release` output pending Binaryen `>= 119`.

## 4. Verification Matrix & SPDX License Audit

Exact workspace verification results are recorded below (updated after running the final matrix):

- `cargo build --workspace`: `0` warnings (including `0` MSVC PDB collision warnings).
- `cargo clippy --workspace --all-targets -- -D warnings`: `0` warnings.
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`: `0` warnings.
- `cargo clippy -p souls-sandbox --target wasm32-unknown-unknown --lib --no-default-features --features web-demo -- -D warnings`: `0` warnings.
- `cargo test --workspace`: **`224 passed, 0 failed, 0 ignored`** (`55` result suites).
- `cargo test -p pp-script --no-default-features`: **`+4`** (`wasm_vm_tests`) -> **`228`** default + `wasm_vm`.
- Opt-in hardware/window suites: `pp-rhi --features wgpu-backend` (`+1` `wgpu_backend_tests`, `12` total in suite), `pp-render --features gpu-renderer` (`+3` `gpu_renderer_tests`, `19` total in suite), `pp-io --features windowed` (`+5` `window_input_tests`, `13` total in suite) -> **`237` unique tests passing (`0` failed, `0` ignored)**.
- `cargo doc --workspace --no-deps`: exit `0`.
- `specfold check`: `0` error(s), `40` warning(s) (pre-existing A3 rule-path warnings); `specfold guard`: `0` error(s), `0` warning(s).
- `cargo fmt --all -- --check`: exit `0`.
- Recursive SPDX audit (`cargo metadata --format-version 1 --locked --all-features` vs `deny.toml`): **`398` packages** (`17` ws + `381` ext), **`0` disallowed**, **`0` missing**, **`0` non-`crates.io`**, **`0` external wildcards** (new in Phase 3: `gltf 1.4.1` and transitive crates, all permissive).

## 5. Pending External and Owner-Only (`Level A2`) Items

1. **Foreign PR #13 (`ci/datalab-jit-onboarding`) & `ci / run` ruleset:** `main` branch protection requires `ci / run`; PR #15 (M11) and PR #16 (M12-M14) remain open awaiting org CI runner onboarding and green `ci / run` (hosted Actions budget exhausted). Agents do not touch PR #13 or use `--admin`.
2. **Cross-browser WebGPU QA & human playtest:** Safari 26+ and Firefox Nightly (`dom.webgpu.enabled = true`) QA plus interactive audio unlock, pointer lock, combat feel, and swapchain pacing checks.
3. **Binaryen `>= 119` `wasm-opt` pass & `cargo-deny` advisory DB check:** Local installs pending.
4. **Native C/C++ plug-in DLL dynamic swap proof:** Current C-ABI tests run safely inside `#![forbid(unsafe_code)]`; dynamic loading of a foreign C/C++ DLL remains unexecuted.
5. **Linux/macOS CI matrix** and **Level A2 release actions** (`v0.1.0` tag, `crates.io` publish, `private` -> `public` visibility flip — deferred per owner direction).
