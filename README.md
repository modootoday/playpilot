# PlayPilot Engine

Clean-room, open-source-oriented native 3D game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage:** <https://playpilot.io>
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under [`MIT`](LICENSE-MIT) or [`Apache-2.0`](LICENSE-APACHE) (see [`LICENSE`](LICENSE))
- **Status:** Pre-1.0 scaffold (`0.1.0`) — only `pp-base` is currently scaffolded; remaining crates below are planned.

## Architecture Overview

1. **Zero-Copy Data & Packaging:** GUID-indexed `.pppak` asset packs cooked offline by `tools/pp-cook` with `.ppfh` heightfield chunks and compressed GPU textures.
2. **Swappable Low-Level Seams:**
   - Graphics (`pp-rhi`): `wgpu` default backend, designed to support native Vulkan 1.3 / DX12 Ultimate.
   - Physics (`pp-physics`): `Rapier3D` default backend, swappable to `Jolt Physics` via C-ABI.
   - Navigation (`pp-nav`): Multi-layer 3D NavMesh & Crowd, swappable to `Recast/Detour` via C-ABI.
   - Audio (`pp-audio`) & Platform (`pp-io`): Dedicated spatial DSP mixer and platform HAL.
3. **Engine Core Runtime:** `pp-base`, `pp-jobs`, `pp-ecs`, `pp-assets`, `pp-anim`, `pp-render`, `pp-world` (`f64` world coordinates with `f32` camera-relative rendering, deterministic 60 Hz headless simulation).
4. **Scripting & Modding:** Sandboxed **Luau** VM (`pp-script`) with gradual static typing, tick budgets, fault quarantine, and hot reload.
5. **Tooling & Sandboxes:** Native docking editor (`pp-editor`) and isolated validation sandboxes (`samples/`).

## Planned Workspace Layout

```text
playpilot/
├── crates/
│   ├── pp-base/      # [scaffolded] Math, generational handles, arenas, diagnostics
│   ├── pp-jobs/      # [planned] Work-stealing job system & I/O pool
│   ├── pp-ecs/       # [planned] Archetype ECS & parallel scheduler
│   ├── pp-assets/    # [planned] GUID registry, async streaming & hot reload
│   ├── pp-rhi/       # [planned] Low-level GPU abstraction
│   ├── pp-render/    # [planned] Render Graph (DAG), PBR, CSM, volumetrics, GPU particles
│   ├── pp-physics/   # [planned] Physics C-ABI seam
│   ├── pp-nav/       # [planned] 3D NavMesh & crowd avoidance seam
│   ├── pp-anim/      # [planned] AnimGraph, Root Motion, IK & secondary motion
│   ├── pp-world/     # [planned] Streaming partition, f64 origin, terrain, foliage, saves
│   ├── pp-audio/     # [planned] Spatial audio mixer & dynamic music
│   ├── pp-script/    # [planned] Sandboxed Luau VM & hot reload
│   ├── pp-io/        # [planned] Input action maps, networking & platform HAL
│   └── pp-editor/    # [planned] Native docking editor & debuggers
├── tools/
│   └── pp-cook/      # [planned] Offline asset cooker (.pppak)
└── samples/
    ├── pbr-showcase/ # [planned] Render graph & PBR validation sandbox
    └── souls-sandbox/# [planned] Action combat & open-world integration sandbox
```

## Quickstart

```bash
specfold check
specfold guard
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Documentation & Community

- Contributing guidelines: [`CONTRIBUTING.md`](CONTRIBUTING.md)
- Code of conduct: [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)
- Security policy: [`SECURITY.md`](SECURITY.md)
- Agent & maintainer governance router: [`AGENTS.md`](AGENTS.md)
