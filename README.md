# PlayPilot Engine

Clean-room, open-source-oriented native 3D game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage & Live WebGPU Portal:** <https://modootoday.github.io/playpilot/> ([Live WebGPU Demo](https://modootoday.github.io/playpilot/demo/) | [In-Browser 3D Studio Editor](https://modootoday.github.io/playpilot/editor/))
- **Domain:** <https://playpilot.io>
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under [`MIT`](LICENSE-MIT) or [`Apache-2.0`](LICENSE-APACHE) (see [`LICENSE`](LICENSE))
- **Status:** Pre-1.0 (`0.1.0`, SemVer 2.0.0) — all 14 engine crates, `tools/pp-cook` (including glTF 2.0 `.glb`/`.gltf`, `.png`, `PPSK`/`PPAN` skeletal skinning & animation), pinned `CC0-1.0` `gitlink` asset verification, both validation sandboxes, the live `wgpu` PBR renderer (6-layer `512x512` atlas, arbitrary-joint GPU skinning, half-res SSAO, twilight volumetric clouds, crepuscular god-rays, HDR weapon slash ribbons), the playable **"PlayPilot: Ashen Gate"** 3-zone 3D demo (native **and** WebGPU + WASM SIMD128 browser target), and the GitHub Pages portal (`modootoday/jekyll-theme-modootoday`) with live embedded Demo and 3D Studio Editor are implemented with **0 Windows MSVC warnings**. See [M15 CC0 gitlink evidence](.spec/evidence/20261230030000-m15-cc0-gitlink-verification/index.evidence.md), [M14 Phase 3 evidence](.spec/evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md), [M10 WebGPU/WASM evidence](.spec/evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md), [M9 GPU demo evidence](.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md), and [M6 headless evidence](.spec/evidence/20261229231000-m6-engine-verification/index.evidence.md). Cross-browser Safari/Firefox WebGPU QA, human owner interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt` pass, Linux/macOS CI matrix, native C/C++ DLL dynamic loading proof, and `v0.1.0` / `1.0.0` tagging remain pending (`A2`).

## Architecture Overview

1. **Zero-Copy Data & Packaging:** GUID-indexed `.pppak` (`PPAK` v1) asset packs cooked offline by `tools/pp-cook` with `.ppfh` (`PPHF` v1) heightfields, `.ppmesh` (`PPMH` v1) meshes, `.pptex` (`PPTX` v1) mipmapped textures, and glTF 2.0 (`.glb`/`.gltf` + `.png`) import.
2. **Swappable Low-Level Seams:**
   - Graphics (`pp-rhi`): `NullRhiBackend` default for headless tests; optional `wgpu-backend` (`wgpu 30.0.1`), C-ABI vtable ready for native Vulkan 1.3 / DX12 Ultimate.
   - Physics (`pp-physics`): Deterministic `BuiltinPhysicsWorld` default; optional `rapier-backend` (`Rapier3D 0.22.0`), C-ABI vtable ready for `Jolt Physics`.
   - Navigation (`pp-nav`): Multi-layer 3D NavMesh, A* + SSFA funnel & crowd avoidance; C-ABI vtable ready for `Recast/Detour`.
   - Audio (`pp-audio`) & Platform (`pp-io`): Multi-bus spatial DSP mixer (`NullAudioBackend`) and platform HAL (`HeadlessPlatformHal`).
3. **Engine Core Runtime:** `pp-base`, `pp-jobs`, `pp-ecs`, `pp-assets`, `pp-anim`, `pp-render`, `pp-world` (`f64` world coordinates with `f32` camera-relative rendering, deterministic 60 Hz headless simulation).
4. **Scripting & Modding:** Sandboxed **Luau** VM (`pp-script`) with gradual static typing, `2 ms` tick budget, `16 MiB` heap cap, 3-error quarantine, and transactional hot reload.
5. **Tooling & Sandboxes:** Editor state/inspector models (`pp-editor`), offline asset cooker (`tools/pp-cook`), and isolated validation sandboxes (`samples/`).

## Workspace Layout

```text
playpilot/
├── crates/
│   ├── pp-base/      # [implemented — headless host tests] Math, generational handles, arenas, RNG, FNV-1a, diagnostics
│   ├── pp-jobs/      # [implemented — headless host tests] Work-stealing job system & I/O pool
│   ├── pp-ecs/       # [implemented — headless host tests] Archetype ECS & parallel scheduler
│   ├── pp-assets/    # [implemented — headless host tests] AssetId registry, .pppak/.ppfh codecs, LRU budget & streaming
│   ├── pp-rhi/       # [implemented — headless host tests] Low-level GPU RHI, C-ABI vtable & optional wgpu backend
│   ├── pp-render/    # [implemented — headless host tests] Render Graph (DAG), PBR, CSM, volumetrics, bloom/LUT & hot reload
│   ├── pp-physics/   # [implemented — headless host tests] Physics C-ABI seam, built-in 60 Hz world & optional Rapier3D
│   ├── pp-nav/       # [implemented — headless host tests] 3D NavMesh, SSFA funnel, crowd avoidance & C-ABI seam
│   ├── pp-anim/      # [implemented — headless host tests] AnimGraph, Root Motion, 2-Bone/FABRIK IK & secondary motion
│   ├── pp-world/     # [implemented — headless host tests] 3-ring streaming, f64 origin, terrain, foliage, saves & traces
│   ├── pp-audio/     # [implemented — headless host tests] Multi-bus spatial DSP mixer, reverb zones & null backend
│   ├── pp-script/    # [implemented — headless host tests] Sandboxed Luau VM, budgets, quarantine & hot reload
│   ├── pp-io/        # [implemented — headless host tests] Input action maps, buffering, haptics & platform HAL
│   └── pp-editor/    # [implemented — headless host tests] Editor session, undo/redo, blueprints & inspectors
├── tools/
│   └── pp-cook/      # [implemented — headless host tests] Offline deterministic asset cooker (.pppak/.ppfh)
└── samples/
    ├── pbr-showcase/ # [implemented — headless host tests] Render graph, PBR & hot-reload smoke sandbox
    └── souls-sandbox/# [implemented — headless host tests] 14-crate + pp-cook deterministic 60 Hz integration sandbox
```

## Playable Native 3D Demo: *PlayPilot: Ashen Gate*

Launch the live `1280x720` native demo (`wgpu 30.0.1` + `egui` HUD/Studio overlay + `cpal` procedural audio + Luau boss AI hot reload):

```bash
cargo run -p souls-sandbox --features native-demo --release
```

Capture offscreen showcase PNGs or run the 60-frame GPU benchmark:

```bash
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot overview.png --shot overview
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot boss.png --shot boss
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot phase2.png --shot phase2
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot editor.png --shot editor
cargo run -p souls-sandbox --features native-demo --release -- --bench-frames 60 --shot boss
```

### Controls

| Key / Input | Action |
|-------------|--------|
| `WASD` | Move |
| `Shift` | Sprint |
| `Space` | Dodge roll |
| `1` / `2` / `3` | Swap weapon (`Longsword & Shield` / `Colossal Ash Greatsword` / `Twin Curved Daggers`) |
| `LMB` | Light attack / Critical Riposte (on stance-broken foe) |
| `RMB` / `Shift+LMB` | Heavy attack |
| `F` | Weapon FP Skill |
| `V` / `Ctrl` | Guard / Block |
| `C` | Parry |
| `R` | Heal (flask — `3` base, `5` after Golden Seed chest) |
| `Q` / `MMB` | Target lock-on |
| `E` | Interact (Site of Grace / Chest / Fog Gate) |
| `F1` | Toggle PlayPilot Studio (3D picking, transform inspector, Undo/Redo, JSON blueprint, SSAO/God-Rays) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo Studio scene edits |
| `F2` | Hot-reload Luau boss AI script |
| `F3` | Cycle atmosphere mood |
| `F5` | Toggle NavMesh / hitbox debug visualization |
| `F6` / `F9` | Save / Load |
| `H` | Toggle controls hint |
| `Tab` / `Esc` | Toggle cursor grab / Close overlay or exit |

## WebGPU + WASM (Browser)

Build the optimized SIMD128 `wasm32-unknown-unknown` bundle (`[profile.wasm-release]`, `wasm-bindgen 0.2.130`) and serve it locally — **zero COOP/COEP headers required**:

```powershell
.\samples\souls-sandbox\web\build-wasm.ps1 -SkipOptimize
python -m http.server 8088 --bind 127.0.0.1 --directory samples\souls-sandbox\web
```

Open `http://127.0.0.1:8088/` in a WebGPU-capable browser (Chrome/Edge 113+, Safari 26+, or Firefox Nightly with `dom.webgpu.enabled = true`).

- **Bundle size (zero `.wasm` committed to git):** `souls_sandbox_bg.wasm` is `6,339,087 bytes` (`6.05 MiB`) raw / **`1,940,206 bytes` (`1.85 MiB`) gzip-9**; `souls_sandbox.js` is `106,286 bytes` (`17,332 bytes` gzip-9).
- **Single-threaded web runtime:** `pp-jobs` runs inline and `pp-audio` schedules lookahead stereo PCM via Web Audio `AudioBufferSourceNode`, so neither `SharedArrayBuffer` nor `AudioWorklet` (nor COOP/COEP isolation headers) is required.
- **Post-link optimization note:** Binaryen `wasm-opt 117` crashes on Rust 1.99 SIMD128 (`Precompute.cpp:838`); `build-wasm.ps1` gracefully retains the fat-LTO LLVM `wasm-release` output and recommends Binaryen `>= 119` for the post-link pass.

## Quickstart (Verification & Headless Smoke)

```bash
specfold check
specfold guard
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --workspace --no-deps
cargo run -p pbr-showcase -- --headless-smoke
cargo run -p souls-sandbox -- --headless-sim-smoke
```

## Current Scope & Verification Notes

- **Observed (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` + Chromium WebView WebGPU):**
  - `cargo build --workspace`: **0 warnings** (zero MSVC PDB collision warnings after renaming lib `souls_sandbox_core`).
  - `cargo test --workspace` + `pp-script --no-default-features`: **`228 passed, 0 failed, 0 ignored`** (`224` default + `4` `wasm_vm`), or **`237` unique tests passing** with opt-in hardware/window suites (`wgpu-backend` +1, `gpu-renderer` +3, `windowed` +5).
  - WebGPU + WASM SIMD128 browser demo (`1.85 MiB` gzip-9, zero COOP/COEP headers): live 3D *PlayPilot: Ashen Gate* and docked `F1` Studio overlay running in Chromium WebView (`1280x800`, `0` console errors, `0` failed network requests) after WGSL `textureSampleGrad` uniformity fix. See [M14 Phase 3 evidence](.spec/evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md).
  - Offscreen `1280x720` `--release` 60-frame native benchmark (`--bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, **`13,829`** grass blades, 10-pass graph incl. SSAO/clouds/god-rays/skinning): **`avg 5.53 ms/frame` (`180.9 equiv FPS`, `min 4.96 ms`, `p95 6.31 ms`, `max 6.53 ms`)**.
  - Deterministic headless simulation digests, `.pppak`/`.ppfh`/`.ppmesh`/`.pptex` + glTF 2.0 round-trips, pure-safe C-ABI plug-in conformance tests (`pp-physics`, `pp-nav`, `pp-rhi`), and recursive SPDX audit (`398` packages with `--all-features`, `0` disallowed).
- **Pending / owner `A2` sign-off:** Cross-browser Safari/Firefox WebGPU QA, human owner interactive browser/native playtest confirmation (audio unlock, pointer lock, combat feel, swapchain pacing), Binaryen `>= 119` `wasm-opt` pass, Linux/macOS hosted CI matrix, `cargo-deny` advisory database check, native C/C++ plug-in DLL swap proof, `v0.1.0` tag, `crates.io` publish, and repository visibility flip (`private` -> `public`).

## Documentation & Community

- [Live WebGPU Portal (GitHub Pages)](https://modootoday.github.io/playpilot/)
- [Live WebGPU Demo](https://modootoday.github.io/playpilot/demo/)
- [In-Browser 3D Studio Editor](https://modootoday.github.io/playpilot/editor/)
- [Getting Started](docs/getting-started.md)
- [Architecture Overview](docs/architecture.md)
- [Sandboxed Luau Scripting](docs/scripting-luau.md)
- [Asset Cooking & Binary Formats](docs/asset-cooking.md)
- [Contributing Guide](docs/contributing.md)
- Community files: [`CONTRIBUTING.md`](CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), [`SECURITY.md`](SECURITY.md)
- Release & SemVer policy: [`.spec/sot/release-and-versioning.sot.md`](.spec/sot/release-and-versioning.sot.md)
- Permanent 3-provider AI isolation (`Claude` / `Codex` / `Antigravity`): [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) & copy-ready kits in [`providers/`](providers/README.md)
- Agent & maintainer governance router: [`AGENTS.md`](AGENTS.md)

## CC0-1.0 Third-Party Asset Verification

High-resolution PBR and rigged skeletal test assets are linked strictly as pinned `gitlink` submodules (mode `160000`) under `third_party/` (zero raw third-party binaries committed to this repository).

```bash
sh scripts/init-cc0-assets.sh
PLAYPILOT_REQUIRE_CC0_ASSETS=1 cargo test -p pp-cook --test cc0_gitlink_tests
```

On Windows PowerShell:

```powershell
pwsh -File scripts/init-cc0-assets.ps1
$env:PLAYPILOT_REQUIRE_CC0_ASSETS="1"; cargo test -p pp-cook --test cc0_gitlink_tests
```
