# Getting Started

This guide covers building, testing, using the `playpilot` CLI, launching the playable **"PlayPilot: Ashen Gate"** 3D demo, cooking assets, and running the headless validation sandboxes for **PlayPilot Engine** (`0.1.0-rc.3`, pre-release).

## Prerequisites

- **Rust toolchain:** `stable` with `rustfmt` and `clippy` (pinned in [`rust-toolchain.toml`](../rust-toolchain.toml); verified locally on `rustc 1.99.0` / `cargo 1.99.0`).
- **Windows C++ toolchain (required for `pp-script`):** `mlua` compiles vendored **Luau** (`features = ["luau", "vendored", "send"]`). On Windows, install **Visual Studio 2022 Build Tools** with the **Desktop development with C++** workload (MSVC + Windows SDK).
- **Linux / macOS:** A standard C++17-capable compiler (`gcc`/`g++` or `clang`/`clang++`) is required for vendored Luau. On Linux, install `libasound2-dev` and `pkg-config` when building `--features native-demo`.
- **Optional tools:**
  - A C11 compiler (`cc`, `gcc`, or `clang`) for opt-in `c-abi-plugin` dynamic shared-library tests.
  - `cargo-deny` for supply-chain and license auditing against [`deny.toml`](../deny.toml).
  - `specfold` for repository documentation and hygiene checks (`specfold check` / `specfold guard`).

## Workspace Layout

The Cargo workspace contains **17 members** arranged in strict acyclic dependency rings (`0 -> 4`):

```text
playpilot/
├── crates/
│   ├── pp-base/      # Ring 0: math (f64/f32), handles, arenas, RNG, FNV-1a, diagnostics
│   ├── pp-jobs/      # Ring 1: work-stealing job system, DAG JobGraph & async I/O pool
│   ├── pp-ecs/       # Ring 1: archetype SoA ECS, parallel queries, transform hierarchy
│   ├── pp-assets/    # Ring 1: AssetId registry, .pppak/.ppfh/PPMT/PPSB/PPSK/PPAN/.ppworld codecs, LRU streaming
│   ├── pp-rhi/       # Ring 2: GPU RHI trait, C-ABI loader/vtable, null & optional wgpu backends
│   ├── pp-physics/   # Ring 2: physics trait, C-ABI loader/vtable, built-in & optional Rapier3D
│   ├── pp-nav/       # Ring 2: 3D navmesh, A* + SSFA funnel, crowd avoidance, C-ABI vtable
│   ├── pp-anim/      # Ring 2: AnimGraph, root motion, 2-bone/FABRIK IK, cooked rig graphs & secondary motion
│   ├── pp-audio/     # Ring 2: multi-bus spatial DSP mixer, reverb zones, C-ABI loader/vtable, null backend
│   ├── pp-script/    # Ring 2: sandboxed Luau VM, budgets, quarantine, hot reload, wasm_vm
│   ├── pp-io/        # Ring 2: action maps, input buffering, haptics, platform HAL C-ABI vtable
│   ├── pp-render/    # Ring 3: DAG render graph, PBR/CSM/fog/bloom/LUT, GpuPakCache, shader hot reload
│   ├── pp-world/     # Ring 3: 3-ring streaming, f64 origin, CDLOD terrain, foliage, saves, traces
│   └── pp-editor/    # Ring 4: StudioProject, AI Studio command bus, ProjectRuntime, playpilot CLI & inspectors
├── tools/
│   └── pp-cook/      # Ring 4: deterministic offline asset cooker CLI (.pppak/.ppfh/.ppworld)
└── samples/
    ├── pbr-showcase/ # Ring 4: render graph, PBR mood, cooked rig & hot-reload smoke sandbox
    └── souls-sandbox/# Ring 4: 14-crate + pp-cook deterministic 60 Hz integration slice
```

See [architecture.md](architecture.md) for dependency edges and backend seam contracts.

## Build and Test

Run all standard checks from the repository root (no window, GPU adapter, or audio hardware required):

```bash
# Formatting, static lints, and API docs
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps

# Pre-build pp-cook so pp-editor's cook -> run E2E tests execute
cargo build -p pp-cook

# Full headless test suite (all 17 workspace members)
cargo test --workspace
```

### Optional Hardware, `wasm_vm` & C-ABI Plug-In Feature Tests

By default, `pp-rhi`, `pp-render`, `pp-io`, `pp-audio`, and `pp-physics` compile with deterministic pure-Rust headless backends (`#![forbid(unsafe_code)]`) so CI and local tests stay fast and hardware-free. Run the opt-in suites explicitly:

```bash
# Live headless wgpu backend lifecycle test
cargo test -p pp-rhi --features wgpu-backend

# Offscreen GPU scene renderer tests
cargo test -p pp-render --features gpu-renderer

# Windowed input mapping tests
cargo test -p pp-io --features windowed

# Pure-Rust WASM script fallback tests (wasm_vm)
cargo test -p pp-script --no-default-features

# Dynamic C11 shared-library C-ABI swap proofs (requires cc/gcc/clang in PATH)
cargo test -p pp-physics --features c-abi-plugin
cargo test -p pp-rhi --features c-abi-plugin
cargo test -p pp-audio --features c-abi-plugin
cargo test -p pp-io --features c-abi-plugin
cargo test -p pp-nav --features c-abi-plugin

# Clippy checks for native-demo and WebGPU + WASM browser demo target
cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings
cargo clippy -p souls-sandbox --target wasm32-unknown-unknown --lib --no-default-features --features web-demo -- -D warnings

# Compile-check the Rapier3D physics adapter in pp-physics
cargo check -p pp-physics --features rapier-backend
```

## `playpilot` CLI (Project, Cook, Run & AI Studio Bridge)

Use the `playpilot` binary inside `pp-editor` to scaffold, inspect, edit, stage, cook, run, and bridge game projects over JSON/stdio:

```bash
cargo run -p pp-editor --bin playpilot -- new ./my-game --id my-game --name "My Game"
cargo run -p pp-editor --bin playpilot -- inspect ./my-game
cargo run -p pp-editor --bin playpilot -- apply ./my-game ./batch.json
cargo run -p pp-editor --bin playpilot -- stage ./my-game --output ./staging
cargo run -p pp-editor --bin playpilot -- cook ./my-game --output ./my-game.pppak
cargo run -p pp-editor --bin playpilot -- run ./my-game.pppak --ticks 60 --stream-budget-mb 64 --render-frames 2 --camera 0,2,6
cargo run -p pp-editor --features native-player --bin playpilot -- run ./my-game.pppak --windowed
cargo run -p pp-editor --features native-player --bin playpilot -- run ./my-game.pppak --render-screenshot preview.png --width 640 --height 360
cargo run -p pp-editor --features native-player --bin playpilot -- edit ./my-game
cargo run -p pp-editor --bin playpilot -- playtest ./my-game --seed 1 --ticks 60 --target-fps 60
cargo run -p pp-editor --bin playpilot -- studio-stdio ./my-game
cargo run -p pp-editor --bin playpilot -- schemas
```

Default `playpilot run` executes headlessly (`ProjectRuntime` with `NullRhiBackend`, `NullAudioBackend`, `BuiltinPhysicsWorld`, `CookedScene`, `BakedWorldLoader`, and sandboxed Luau). Enabling `--features native-player` on `pp-editor` activates live windowed GPU/audio playback (`playpilot run --windowed`), offscreen GPU PNG captures (`--render-screenshot`), and the standalone Studio GUI (`playpilot edit <project-dir>`).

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

- **Bundle size (zero `.wasm` committed to git):** After Binaryen `version_134.a` `wasm-opt -Oz --enable-simd` in `pages.yml` (`52852106648`), `souls_sandbox_bg.wasm` is **`4,212,334 bytes` (`4.02 MiB`) raw / `1,773,064 bytes` (`1.69 MiB`) gzip-9** (down from `6,619,255 B` raw / `2,043,013 B` gzip-9).
- **Zero COOP/COEP headers:** `pp-jobs` runs inline on `wasm32` and `pp-audio` schedules lookahead stereo PCM through Web Audio `AudioBufferSourceNode`, avoiding `SharedArrayBuffer` and `AudioWorklet`.
- **Optimizer note:** Binaryen `wasm-opt 117` crashes on Rust 1.99 SIMD128 (`Precompute.cpp:838`). `build-wasm.ps1` gracefully retains the fat-LTO LLVM `wasm-release` output and recommends Binaryen `>= 119` for the post-link pass.
- **Zero Windows MSVC warnings:** The library target is named `souls_sandbox_core` (`samples/souls-sandbox/Cargo.toml`) while keeping `[[bin]] name = "souls-sandbox"` and `--out-name souls_sandbox` for web output, eliminating PDB filename collisions.

## Asset Cooking CLI (`pp-cook`)

Build or invoke the offline cooker directly via Cargo:

```bash
cargo run -p pp-cook -- cook --input <source-dir> --output <bundle.pppak> --validate-refs
cargo run -p pp-cook -- verify --input <bundle.pppak>
cargo run -p pp-cook -- inspect --input <bundle.pppak>
cargo run -p pp-cook -- extract-world --input <bundle.pppak> --path <world.ppworld> --output <world.json>
```

See [asset-cooking.md](asset-cooking.md) for binary format layouts, manifest schemas, and integrity guarantees.

## Headless Smoke Sandboxes

Both sample binaries run headlessly and verify resource teardown with zero RHI leaks:

```bash
# Render graph, shader hot-reload, IO action map, and editor inspector smoke test
cargo run -p pbr-showcase -- --headless-smoke

# Full 14-crate + pp-cook deterministic 60 Hz integration run (executed twice and digest-compared)
cargo run -p souls-sandbox -- --headless-sim-smoke

# Automated playtest balance, collision & tick-budget telemetry harness
cargo run -p souls-sandbox -- --playtest-telemetry
```

### `v0.1.0-rc.3` Verification Receipts

On Windows MSVC (`rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` via `wgpu 30.0.1`, plus Chromium WebView WebGPU on `wasm32-unknown-unknown`; see [v0.1.0-rc.3 verification evidence](../.spec/evidence/20261231072000-v0-1-0-rc3-release-verification/index.evidence.md), [v0.1.0-rc.2 evidence](../.spec/evidence/20261230224000-v0-1-0-rc2-release-verification/index.evidence.md), and [v0.1.0-rc.1 evidence](../.spec/evidence/20261230100000-v0-1-0-rc1-release-verification/index.evidence.md)):

- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings`, `wasm32-unknown-unknown` WebGPU `clippy -D warnings`, and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`: **`0` warnings**.
- `cargo test --workspace`: **`389 passed, 0 failed, 1 ignored`** (opt-in `PLAYPILOT_WORLD_ACCEPTANCE_PACK`) at `v0.1.0-rc.3` (up from `376` at RC2 tag `a394f3e`), plus:
  - `cargo test -p pp-editor --features native-player`: **`27 passed, 0 failed, 0 ignored`** (live GPU PNG renders with `0` leaks)
  - `cargo test -p pp-script --no-default-features`: **`7 passed, 0 failed, 0 ignored`**
  - `cargo test -p pp-physics --features c-abi-plugin`: **`20 passed, 0 failed, 0 ignored`** (C11 `.dll`/`.so` dynamic swap `2/2`)
  - `cargo test -p pp-rhi --features c-abi-plugin`: **`15 passed, 0 failed, 0 ignored`** (C11 `.dll`/`.so` dynamic swap `2/2`)
  - `cargo test -p pp-audio --features c-abi-plugin`: **`13 passed, 0 failed, 0 ignored`** (C11 `.dll`/`.so` dynamic swap + PCM `2/2`)
  - `cargo test -p pp-io --features c-abi-plugin`: **`14 passed, 0 failed, 0 ignored`** (C11 `.dll`/`.so` dynamic swap + 1.5 KiB cloud save `2/2`)
  - `cargo test -p pp-nav --features c-abi-plugin`: **`24 passed, 0 failed, 0 ignored`** (C11 `.dll`/`.so` dynamic & adversarial swap `4/4`)
- `pbr-showcase --headless-smoke` (exit 0): `frames=3`, `passes=9`, `barriers=18`, `leaks=0`.
- `souls-sandbox --headless-sim-smoke` (exit 0, deterministic replay): `ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_entries=5`, `pak_crc=0x40ce0a8b`, `leaks=0`.
- `souls-sandbox --playtest-telemetry` (exit 0): `passed=true`, `overlap_pairs=0`, `rhi_leaks=0`, `avg_tick_us=5.91`, `p95_tick_us=5.60`, `within_budget=true`.
- `GpuPakCache` sliced upload benchmark (RTX 2070 SUPER, 16 MiB texture budget): `sync` median **`37 ms -> 17 ms`** (down from `181–257 ms` unbudgeted) with pixel parity and `0` leaks.
- Optimized WASM SIMD128 bundle (`souls_sandbox_bg.wasm`, Binaryen `version_134.a` `wasm-opt -Oz` in `pages.yml` run `52852106648`): **`4,212,334 bytes` (`4.02 MiB`) raw / `1,773,064 bytes` (`1.69 MiB`) gzip-9** (down from `6,619,255 B` / `2,043,013 B`); live Chromium WebView at `https://playpilot.io/` (`0` console errors, `0` failed requests, `F1` Studio docked with zero overlap).
- Supply chain & CI: `.github/workflows/ci.yml` runs `cargo deny check`, `specfold check/guard`, all 5/5 `c-abi-plugin` suites, `wasm_vm`, `native-player`/`native-demo` clippy, `rustdoc -D warnings`, prebuilt `pp-cook` E2E tests, and Ubuntu/Windows/macOS CI checks.

Pending owner `A2` items: cross-browser Safari/Firefox WebGPU QA, human owner interactive browser/native playtest confirmation (audio unlock, pointer lock, combat feel, hit-flash bloom tuning), `v0.1.0` tag, and Ring `0 -> 4` `crates.io` publish (`publish = false` -> `true`).

## Next Steps

- [Architecture Overview](architecture.md)
- [Sandboxed Luau Scripting](scripting-luau.md)
- [Asset Cooking and Binary Formats](asset-cooking.md)
- [Contributing](contributing.md)
