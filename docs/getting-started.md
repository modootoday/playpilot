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

# Offscreen GPU scene renderer test (+1 test)
cargo test -p pp-render --features gpu-renderer

# Windowed input mapping tests (+5 tests)
cargo test -p pp-io --features windowed

# Compile-check the Rapier3D physics adapter in pp-physics
cargo check -p pp-physics --features rapier-backend
```

## Playable 3D Demo: *PlayPilot: Ashen Gate*

Launch the interactive `1280x720` native demo (`wgpu 30.0.1`, `egui` HUD/Studio overlay, procedural `cpal` audio, and Luau boss AI hot reload):

```bash
cargo run -p souls-sandbox --features native-demo --release
```

### Screenshot & Benchmark Commands

Capture offscreen `1280x720` PNG renders for any showcase camera preset (`overview`, `boss`, or `phase2`), or run the 60-frame GPU benchmark:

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

### Verified M9 Receipts (Windows MSVC + RTX 2070 SUPER)

On Windows MSVC (`rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` via `wgpu 30.0.1`, branch `agy/feat/m9-ashen-gate-polish-and-evidence`; see [M9 verification evidence](../.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md)):

- `cargo test --workspace`: `201 passed, 0 failed, 0 ignored` across `54` suites (**`208`** unique tests passing with opt-in hardware features `wgpu-backend`, `gpu-renderer`, and `windowed`).
- `pbr-showcase --headless-smoke` (exit 0): `frames=3 passes=9 barriers=15 aliased_bytes=133511184 saved_bytes=13478400 leaks=0`.
- `souls-sandbox --headless-sim-smoke` (exit 0, deterministic replay):
  `ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0`
- Offscreen `1280x720` `--release` 60-frame benchmark (`--bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, **`13,829`** grass blades): **`avg 6.18 ms/frame` (`161.8 equiv FPS`, `min 4.94 ms`, `p95 7.90 ms`, `max 10.43 ms`)**.

Pending verification / owner `A2` items: interactive live-window playtest confirmation by human owner (OS audio/mouse/window), Linux/macOS CI matrix, `cargo-deny` advisory database check, native C/C++ plug-in DLL swap proof, `v0.1.0` tag, `crates.io` publish, and `public` visibility flip.

## Next Steps

- [Architecture Overview](architecture.md)
- [Sandboxed Luau Scripting](scripting-luau.md)
- [Asset Cooking and Binary Formats](asset-cooking.md)
- [Contributing](contributing.md)
