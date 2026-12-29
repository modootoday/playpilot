# PlayPilot Engine

Clean-room, open-source-oriented native 3D game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage:** <https://playpilot.io>
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under [`MIT`](LICENSE-MIT) or [`Apache-2.0`](LICENSE-APACHE) (see [`LICENSE`](LICENSE))
- **Status:** Pre-1.0 (`0.1.0`) — all 14 engine crates, `tools/pp-cook`, both validation sandboxes, the live `wgpu` renderer, and the playable **"PlayPilot: Ashen Gate"** 3D demo are implemented (`201` default tests passing across `54` suites; **`208`** unique tests with opt-in hardware features). See [M9 GPU demo & benchmark evidence](.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md) and [M6 headless evidence](.spec/evidence/20261229231000-m6-engine-verification/index.evidence.md). Human owner interactive live-window playtest, Linux/macOS CI matrix, `cargo-deny` advisory DB check, native C/C++ DLL swap proof, `v0.1.0` tag, and `public` visibility flip remain pending (`A2`).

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

- **Verified (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan`):**
  - `cargo test --workspace`: `201 passed, 0 failed, 0 ignored` (`54` suites), or **`208`** unique tests with opt-in hardware features (`pp-rhi --features wgpu-backend` +1, `pp-render --features gpu-renderer` +1, `pp-io --features windowed` +5).
  - Offscreen `1280x720` `--release` 60-frame benchmark (`--bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, **`13,829`** grass blades): **`avg 6.18 ms/frame` (`161.8 equiv FPS`, `min 4.94 ms`, `p95 7.90 ms`, `max 10.43 ms`)**. See [M9 verification evidence](.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md).
  - Deterministic headless simulation digests, `.pppak`/`.ppfh` round-trips, and recursive SPDX audit (`391` packages with `--all-features`, `0` disallowed).
- **Pending / owner `A2` sign-off:** Human owner interactive live-window playtest confirmation (OS audio/mouse/window), Linux/macOS hosted CI matrix, `cargo-deny` advisory database check, native C/C++ plug-in DLL swap proof, `v0.1.0` tag, `crates.io` publish, and repository visibility flip (`private` -> `public`).

## Documentation & Community

- [Getting Started](docs/getting-started.md)
- [Architecture Overview](docs/architecture.md)
- [Sandboxed Luau Scripting](docs/scripting-luau.md)
- [Asset Cooking & Binary Formats](docs/asset-cooking.md)
- [Contributing Guide](docs/contributing.md)
- Community files: [`CONTRIBUTING.md`](CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), [`SECURITY.md`](SECURITY.md)
- Agent & maintainer governance router: [`AGENTS.md`](AGENTS.md)
