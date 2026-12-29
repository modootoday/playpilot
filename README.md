# PlayPilot Engine

Clean-room, open-source-oriented native 3D game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage:** <https://playpilot.io>
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under [`MIT`](LICENSE-MIT) or [`Apache-2.0`](LICENSE-APACHE) (see [`LICENSE`](LICENSE))
- **Status:** Pre-1.0 (`0.1.0`) — all 14 engine crates, `tools/pp-cook`, and both validation sandboxes are implemented and verified with **headless host tests** (`197` passed across `51` suites, zero RHI leaks; see [M6 verification evidence](.spec/evidence/20261229231000-m6-engine-verification/index.evidence.md)). Windowed GPU rendering, hardware audio output, the `v0.1.0` tag, and public visibility flip remain pending owner sign-off (`A2`).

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

## Quickstart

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

- **Verified:** Headless host builds, unit/integration/property tests, deterministic replay digests, and `.pppak`/`.ppfh` round-trips on Windows MSVC.
- **Not yet verified / pending owner `A2` sign-off:** Windowed GPU rendering, hardware audio output, hosted cross-platform CI runs, `v0.1.0` git tag, and repository visibility flip (`private` -> `public`). No frame-rate or GPU benchmark figures are claimed yet.

## Documentation & Community

- [Getting Started](docs/getting-started.md)
- [Architecture Overview](docs/architecture.md)
- [Sandboxed Luau Scripting](docs/scripting-luau.md)
- [Asset Cooking & Binary Formats](docs/asset-cooking.md)
- [Contributing Guide](docs/contributing.md)
- Community files: [`CONTRIBUTING.md`](CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), [`SECURITY.md`](SECURITY.md)
- Agent & maintainer governance router: [`AGENTS.md`](AGENTS.md)
