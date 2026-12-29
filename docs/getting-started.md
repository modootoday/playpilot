# Getting Started

This guide covers building, testing, cooking assets, and running the headless validation sandboxes for **PlayPilot Engine** (`0.1.0`, pre-release).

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

### Optional Hardware/Middleware Backend Checks

By default, `pp-rhi` and `pp-physics` compile with deterministic pure-Rust headless backends so CI and local tests stay fast and hardware-free. You can compile-check the optional backends explicitly:

```bash
# Compile-check the wgpu GPU backend in pp-rhi
cargo check -p pp-rhi --features wgpu-backend

# Compile-check the Rapier3D physics adapter in pp-physics
cargo check -p pp-physics --features rapier-backend
```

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

### Verified M6 Receipts (Headless Host)

On Windows MSVC (`rustc 1.99.0`, M6 hardening branch `agy/feat/m6-hardening-and-oss-docs`):

- `cargo test --workspace`: `197 passed, 0 failed, 0 ignored` across `51` test suites (headless host; no windowed GPU or hardware audio device).
- `pbr-showcase --headless-smoke` (exit 0):
  `pbr-showcase headless smoke ok: frames=3 passes=9 barriers=15 aliased_bytes=133511184 saved_bytes=13478400 shader_asset=101523478771238069322182629389072692382 hot_reload_ok=1 hot_reload_err=1 bindings=19 platform_ready=true entity_selected=false leaks=0`
- `souls-sandbox --headless-sim-smoke` (exit 0, two independent runs match bit-for-bit):
  `souls-sandbox headless-sim-smoke ok: ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0`

No frame-rate or GPU/audio hardware benchmark numbers are claimed yet; live windowed GPU rendering and hardware audio output validation remain pending release sign-off.

## Next Steps

- [Architecture Overview](architecture.md)
- [Sandboxed Luau Scripting](scripting-luau.md)
- [Asset Cooking and Binary Formats](asset-cooking.md)
- [Contributing](contributing.md)
