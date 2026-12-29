# PlayPilot Engine

Clean-room, open-source-oriented native 3D game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage:** <https://playpilot.io>
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under [`MIT`](LICENSE-MIT) or [`Apache-2.0`](LICENSE-APACHE) (see [`LICENSE`](LICENSE))
- **Status:** Pre-1.0 (`0.1.0`) — all 14 engine crates, `tools/pp-cook`, both validation sandboxes, the live `wgpu` renderer, and the playable **"PlayPilot: Ashen Gate"** 3D demo (native **and** WebGPU + WASM SIMD128 browser target) are implemented (`205` default + `wasm_vm` tests passing across `59` suites; **`212`** unique tests with opt-in native hardware features). See [M10 WebGPU/WASM evidence](.spec/evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md), [M9 GPU demo & benchmark evidence](.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md), and [M6 headless evidence](.spec/evidence/20261229231000-m6-engine-verification/index.evidence.md). Cross-browser Safari/Firefox WebGPU QA, human owner interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt` pass, Linux/macOS CI matrix, `cargo-deny` advisory DB check, native C/C++ DLL swap proof, `v0.1.0` tag, and `public` visibility flip remain pending (`A2`).

## Architecture Overview

1. **Zero-Copy Data & Packaging:** GUID-indexed `.pppak` (`PPAK` v1) asset packs cooked offline by `tools/pp-cook` with `.ppfh` (`PPHF` v1) heightfield chunks.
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
cargo run -p souls-sandbox --features native-demo --release -- --bench-frames 60 --shot boss
```

### Controls

| Key / Input | Action |
|-------------|--------|
| `WASD` | Move |
| `Shift` | Sprint |
| `Space` | Dodge roll |
| `LMB` | Light attack |
| `RMB` / `Shift+LMB` | Heavy attack |
| `V` / `Ctrl` | Guard / Block |
| `C` | Parry |
| `R` | Heal (flask) |
| `Q` / `MMB` | Target lock-on |
| `E` | Interact (Grace / Fog Gate) |
| `F1` | Toggle Studio Overlay |
| `F2` | Hot-reload Luau boss AI script |
| `F3` | Cycle atmosphere mood |
| `F5` | Toggle debug visualization |
| `F6` / `F9` | Save / Load |
| `H` | Toggle controls hint |
| `Tab` / `Esc` | Toggle cursor grab / Close overlay or exit |

## WebGPU + WASM (Browser)

Build the optimized SIMD128 `wasm32-unknown-unknown` bundle (`[profile.wasm-release]`, `wasm-bindgen 0.2.130`) and serve it locally — **zero COOP/COEP headers required**:

```powershell
.\samples\souls-sandbox\web\build-wasm.ps1
python -m http.server 8088 --bind 127.0.0.1 --directory samples\souls-sandbox\web
```

Open `http://127.0.0.1:8088/` in a WebGPU-capable browser (Chrome/Edge 113+, Safari 26+, or Firefox Nightly with `dom.webgpu.enabled = true`).

- **Bundle size (zero `.wasm` committed to git):** `souls_sandbox_bg.wasm` is `6,041,384 bytes` (`5.76 MiB`) raw / **`1,847,910 bytes` (`1.76 MiB`) gzip-9**; `souls_sandbox.js` is `103,799 bytes`.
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

- **Verified (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` + Chromium WebView WebGPU):**
  - `cargo test --workspace` + `pp-script --no-default-features`: `205 passed, 0 failed, 0 ignored` (`59` suites), or **`212`** unique tests with opt-in native hardware features (`pp-rhi --features wgpu-backend` +1, `pp-render --features gpu-renderer` +1, `pp-io --features windowed` +5).
  - WebGPU + WASM SIMD128 browser demo (`1.76 MiB` gzip-9, zero COOP/COEP headers): live 3D *PlayPilot: Ashen Gate* verified in Chromium WebView (`1280x800`, `0` console errors, `0` failed network requests). See [M10 WebGPU/WASM verification evidence](.spec/evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md).
  - Offscreen `1280x720` `--release` 60-frame native benchmark (`--bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, **`13,829`** grass blades): **`avg 6.18 ms/frame` (`161.8 equiv FPS`, `min 4.94 ms`, `p95 7.90 ms`, `max 10.43 ms`)**. See [M9 verification evidence](.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md).
  - Deterministic headless simulation digests, `.pppak`/`.ppfh` round-trips, and recursive SPDX audit (`392` packages with `--all-features`, `0` disallowed).
- **Pending / owner `A2` sign-off:** Cross-browser Safari/Firefox WebGPU QA, human owner interactive browser/native playtest confirmation (audio unlock, pointer lock, combat feel, swapchain pacing), Binaryen `>= 119` `wasm-opt` pass, Linux/macOS hosted CI matrix, `cargo-deny` advisory database check, native C/C++ plug-in DLL swap proof, `v0.1.0` tag, `crates.io` publish, and repository visibility flip (`private` -> `public`).

## Documentation & Community

- [Getting Started](docs/getting-started.md)
- [Architecture Overview](docs/architecture.md)
- [Sandboxed Luau Scripting](docs/scripting-luau.md)
- [Asset Cooking & Binary Formats](docs/asset-cooking.md)
- [Contributing Guide](docs/contributing.md)
- Community files: [`CONTRIBUTING.md`](CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), [`SECURITY.md`](SECURITY.md)
- Agent & maintainer governance router: [`AGENTS.md`](AGENTS.md)
