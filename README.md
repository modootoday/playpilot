# PlayPilot Engine

Clean-room native AAA game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage:** <https://playpilot.io>
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under `MIT OR Apache-2.0`

## Architecture (5-Layer Polyglot Design)

1. **Layer 1 — Zero-Copy Binary & Data Contracts:** Engine-agnostic GUID registries, `.pppak` asset packs, heightfield chunks, KTX2/BC7 textures, Meshopt/Meshlet geometry, SPIR-V / DXIL / WGSL shaders.
2. **Layer 2 — Swappable Low-Level Subsystems (Trait / C-ABI Seams):**
   - `pp-rhi` & `pp-render`: Auto Render Graph (DAG), starting with `wgpu` backend and replaceable by native Vulkan 1.3 / DX12 Ultimate.
   - `pp-physics`: Native physics seam (`Rapier3D` → `Jolt Physics` C++ MIT).
   - `pp-nav`: Multi-layer 3D NavMesh & Crowd seam (native → `Recast/Detour` C++ Zlib).
   - `pp-anim`: Skeletal AnimGraph, Root Motion, 2-Bone/FABRIK IK, Verlet cloth/hair.
   - `pp-audio`: Dedicated-thread spatial DSP mixer.
   - Platform HAL: Steamworks C-ABI and future console SDK adapters.
3. **Layer 3 — Engine Core Runtime:** `pp-base`, `pp-jobs` (work-stealing), `pp-ecs` (archetype SoA), `pp-assets` (async streaming + LRU VRAM budget), `pp-world` (`f64` floating origin + 3-ring partition + CDLOD terrain + foliage).
4. **Layer 4 — Studio Tooling & Offline Pipeline:** `tools/pp-cook` CLI asset cooker and `pp-editor` native docking editor.
5. **Layer 5 — Gameplay & Modding:** `pp-script` (Luau VM with gradual static typing and hot reload).

## Planned Workspace Layout

```text
playpilot/
├── crates/
│   ├── pp-base/      # Math, generational handles, arenas, profiler seam
│   ├── pp-jobs/      # Work-stealing job system & I/O pool
│   ├── pp-ecs/       # Archetype ECS & parallel scheduler
│   ├── pp-assets/    # GUID registry, async streaming & hot reload
│   ├── pp-rhi/       # Low-level GPU abstraction (wgpu -> Vulkan 1.3 / DX12U)
│   ├── pp-render/    # Render Graph (DAG), PBR, CSM, volumetrics, GPU particles
│   ├── pp-physics/   # Physics C-ABI seam
│   ├── pp-nav/       # 3D NavMesh & crowd avoidance seam
│   ├── pp-anim/      # AnimGraph, Root Motion, IK & secondary motion
│   ├── pp-world/     # Streaming partition, f64 origin, terrain, foliage, saves
│   ├── pp-audio/     # Spatial audio mixer & dynamic music
│   ├── pp-script/    # Luau scripting VM & sandbox
│   ├── pp-io/        # Input action maps, networking & platform HAL
│   └── pp-editor/    # Native docking editor & debuggers
├── tools/
│   └── pp-cook/      # Offline asset cooker (.pppak)
└── samples/
    ├── pbr-showcase/ # Render graph & PBR validation sandbox
    └── souls-sandbox/# Action combat & open-world integration sandbox
```

## Quickstart

```bash
cargo test
```
