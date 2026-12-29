# Getting Started

This guide covers building, testing, launching the playable **"PlayPilot: Ashen Gate"** 3D demo, cooking assets, and running the headless validation sandboxes for **PlayPilot Engine** (`0.1.0`, pre-release).

## Prerequisites

- **Rust toolchain:** `stable` with `rustfmt` and `clippy` (pinned in [`rust-toolchain.toml`](../rust-toolchain.toml); verified locally on `rustc 1.99.0` / `cargo 1.99.0`).
- **Windows C++ toolchain (required for `pp-script`):** `mlua` compiles vendored **Luau** (`features = ["luau", "vendored", "send"]`). On Windows, install **Visual Studio 2022 Build Tools** with the **Desktop development with C++** workload (MSVC + Windows SDK).
- **Linux / macOS:** A standard C++17-capable compiler (`gcc`/`g++` or `clang`/`clang++`) is required for vendored Luau.
- **Optional tools:**
  - `cargo-deny` for supply-chain and license auditing against [`deny.toml`](../deny.toml).
  - `specfold` for repository documentation and hygiene checks (`specfold check` / `specfold guard`).

## Workspace Layout

The Cargo workspace contains **17 members** arranged in strict acyclic dependency rings (`0 -> 4`):

```text
playpilot/
├── crates/
│   ├── pp-base/      # Ring 0: math (f64/f32), handles, arenas, RNG, FNV-1a, diagnostics
│   ├── pp-jobs/      # Ring 1: work-stealing job system & async I/O worker pool
│   ├── pp-ecs/       # Ring 1: archetype SoA ECS, parallel queries, transform hierarchy
│   ├── pp-assets/    # Ring 1: AssetId registry, .pppak/.ppfh codecs, LRU budget, streaming
│   ├── pp-rhi/       # Ring 2: GPU RHI trait, C-ABI vtable, null & optional wgpu backends
│   ├── pp-physics/   # Ring 2: physics trait, C-ABI vtable, built-in & optional Rapier3D
│   ├── pp-nav/       # Ring 2: 3D navmesh, A* + SSFA funnel, crowd avoidance, C-ABI vtable
│   ├── pp-anim/      # Ring 2: AnimGraph, root motion, 2-bone/FABRIK IK, secondary motion
│   ├── pp-audio/     # Ring 2: multi-bus spatial DSP mixer, reverb zones, null backend
│   ├── pp-script/    # Ring 2: sandboxed Luau VM, budgets, quarantine, hot reload
│   ├── pp-io/        # Ring 2: action maps, input buffering, haptics, platform HAL
│   ├── pp-render/    # Ring 3: DAG render graph, PBR/CSM/fog/bloom/LUT, shader hot reload
│   ├── pp-world/     # Ring 3: 3-ring streaming, f64 origin, terrain, foliage, saves, traces
│   └── pp-editor/    # Ring 4: editor session, undo/redo, scene blueprints, inspectors
├── tools/
│   └── pp-cook/      # Ring 4: deterministic offline asset cooker CLI
└── samples/
    ├── pbr-showcase/ # Ring 4: render graph, PBR mood & hot-reload smoke sandbox
    └── souls-sandbox/# Ring 4: 14-crate + pp-cook deterministic 60 Hz integration slice
```

See [architecture.md](architecture.md) for dependency edges and backend seam contracts.

## Build and Test

Run all standard checks from the repository root (no window, GPU adapter, or audio hardware required):

```bash
# Formatting and static lints
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Full headless test suite (all 17 workspace members)
cargo test --workspace

# API documentation
cargo doc --workspace --no-deps
```

### Optional Hardware / Middleware Feature Tests

By default, `pp-rhi`, `pp-render`, `pp-io`, and `pp-physics` compile with deterministic pure-Rust headless backends so CI and local tests stay fast and hardware-free. Run the opt-in hardware/window tests explicitly:

```bash
# Live headless wgpu backend lifecycle test (+1 test)
cargo test -p pp-rhi --features wgpu-backend

# Offscreen GPU scene renderer tests (+3 tests)
cargo test -p pp-render --features gpu-renderer

# Windowed input mapping tests (+5 tests)
cargo test -p pp-io --features windowed

# Pure-Rust WASM script fallback tests (+4 tests)
cargo test -p pp-script --no-default-features

# Clippy check for the WebGPU + WASM browser demo target
cargo clippy -p souls-sandbox --target wasm32-unknown-unknown --lib --no-default-features --features web-demo -- -D warnings

# Compile-check the Rapier3D physics adapter in pp-physics
cargo check -p pp-physics --features rapier-backend
```

## Playable 3D Demo: *PlayPilot: Ashen Gate*

Launch the interactive `1280x720` native demo (`wgpu 30.0.1`, `egui` HUD/Studio overlay, procedural `cpal` audio, and Luau boss AI hot reload):

```bash
cargo run -p souls-sandbox --features native-demo --release
```

### Screenshot & Benchmark Commands

Capture offscreen `1280x720` PNG renders for any showcase camera preset (`overview`, `boss`, `phase2`, or `editor`), or run the 60-frame GPU benchmark:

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

Build the optimized SIMD128 `wasm32-unknown-unknown` bundle (`[profile.wasm-release]`, `wasm-bindgen 0.2.130`) and serve it locally from PowerShell — **zero COOP/COEP headers required**:

```powershell
.\samples\souls-sandbox\web\build-wasm.ps1 -SkipOptimize
python -m http.server 8088 --bind 127.0.0.1 --directory samples\souls-sandbox\web
```

Open `http://127.0.0.1:8088/` in Chrome/Edge 113+, Safari 26+, or Firefox Nightly (`dom.webgpu.enabled = true`).

- **Bundle size (zero `.wasm` committed to git):** `souls_sandbox_bg.wasm` is `6,339,087 bytes` (`6.05 MiB`) raw / **`1,940,206 bytes` (`1.85 MiB`) gzip-9**; `souls_sandbox.js` is `106,286 bytes` (`17,332 bytes` gzip-9).
- **Zero COOP/COEP headers:** `pp-jobs` runs inline on `wasm32` and `pp-audio` schedules lookahead stereo PCM through Web Audio `AudioBufferSourceNode`, avoiding `SharedArrayBuffer` and `AudioWorklet`.
- **Optimizer note:** Binaryen `wasm-opt 117` crashes on Rust 1.99 SIMD128 (`Precompute.cpp:838`). `build-wasm.ps1` gracefully retains the fat-LTO LLVM `wasm-release` output and recommends Binaryen `>= 119` for the post-link pass.
- **Zero Windows MSVC warnings:** The library target is named `souls_sandbox_core` (`samples/souls-sandbox/Cargo.toml`) while keeping `[[bin]] name = "souls-sandbox"` and `--out-name souls_sandbox` for web output, eliminating PDB filename collisions.

## Asset Cooking CLI (`pp-cook`)

Build or invoke the offline cooker directly via Cargo:

```bash
cargo run -p pp-cook -- cook --input <source-dir> --output <bundle.pppak> --validate-refs
cargo run -p pp-cook -- verify --input <bundle.pppak>
cargo run -p pp-cook -- inspect --input <bundle.pppak>
```

See [asset-cooking.md](asset-cooking.md) for binary format layouts, manifest schemas, and integrity guarantees.

## Headless Smoke Sandboxes

Both sample binaries run headlessly and verify resource teardown with zero RHI leaks:

```bash
# Render graph, shader hot-reload, IO action map, and editor inspector smoke test
cargo run -p pbr-showcase -- --headless-smoke

# Full 14-crate + pp-cook deterministic 60 Hz integration run (executed twice and digest-compared)
cargo run -p souls-sandbox -- --headless-sim-smoke
```

### Phase 3 M14 Receipts (Windows MSVC, RTX 2070 SUPER & WebGPU/WASM)

On Windows MSVC (`rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` via `wgpu 30.0.1`, plus Chromium WebView WebGPU on `wasm32-unknown-unknown`; see [M14 Phase 3 evidence](../.spec/evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md), [M10 WebGPU/WASM evidence](../.spec/evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md), and [M9 verification evidence](../.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md)):

- `cargo build --workspace`: `0` warnings (including `0` MSVC PDB collision warnings).
- `cargo test --workspace` + `pp-script --no-default-features`: **`228 passed, 0 failed, 0 ignored`** (`224` default + `4` `wasm_vm`), or **`237` unique tests passing** with opt-in hardware/window suites (`wgpu-backend` +1, `gpu-renderer` +3, `windowed` +5).
- `pbr-showcase --headless-smoke` (exit 0): `leaks=0`.
- `souls-sandbox --headless-sim-smoke` (exit 0, deterministic replay):
  `ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0`
- Offscreen `1280x720` `--release` 60-frame native benchmark (`--bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, **`13,829`** grass blades, 10-pass graph): **`avg 5.53 ms/frame` (`180.9 equiv FPS`, `min 4.96 ms`, `p95 6.31 ms`, `max 6.53 ms`)**.
- Optimized WASM SIMD128 bundle (`souls_sandbox_bg.wasm`): `6,339,087 bytes` (`6.05 MiB`) raw / **`1,940,206 bytes` (`1.85 MiB`) gzip-9**; `souls_sandbox.js` `106,286 bytes` (live Chromium WebView `1280x800`, `0` console errors, `0` failed network requests, `F1` Studio docked with zero overlap).

Pending verification / owner `A2` items: cross-browser Safari/Firefox WebGPU QA, human owner interactive browser/native playtest confirmation (audio unlock, pointer lock, combat feel, swapchain pacing), Binaryen `>= 119` `wasm-opt` pass, Linux/macOS CI matrix, `cargo-deny` advisory database check, native C/C++ plug-in DLL swap proof, `v0.1.0` tag, `crates.io` publish, and `public` visibility flip.

## Next Steps

- [Architecture Overview](architecture.md)
- [Sandboxed Luau Scripting](scripting-luau.md)
- [Asset Cooking and Binary Formats](asset-cooking.md)
- [Contributing](contributing.md)
