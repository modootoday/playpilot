---
id: adr:playpilot/20261229213500
title: Adopt Rust core with swappable C-ABI seams and Luau scripting
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
decision_makers: [role:engine-owner]
tags: [architecture, rust, luau, c-abi, rhi, pppak]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-intent
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
---

# Adopt Rust core with swappable C-ABI seams and Luau scripting

## Context

**PlayPilot** targets long-term AAA-scale 3D capability (streaming open worlds, deterministic 60 Hz simulation, 120 FPS native rendering, community modding, and zero vendor lock-in) as a future open-source engine (`MIT OR Apache-2.0`).

Key failure modes of naive single-stack choices:
- Browser/Electron runtimes impose GC jitter, single-threaded simulation bottlenecks, and ~2–4 GB tab VRAM ceilings.
- Coupling the renderer directly to `wgpu` caps access to future native Mesh Shaders, giant bindless descriptor heaps, async compute, and hardware ray tracing.
- Pure dynamic Lua degrades in maintainability across large multi-author gameplay codebases.
- Loading raw `.gltf`/`.png`/`.json` directly at runtime causes streaming stutter and VRAM bloat.

## Decision

1. **Core runtime language:** Build engine runtime crates (`pp-*`) in **Rust** (stable MSVC/LLVM toolchain, Cargo workspace) for compile-time data-race safety and zero-GC frame pacing.
2. **Swappable low-level backends:** Isolate GPU (`pp-rhi`), physics (`pp-physics`), navigation (`pp-nav`), audio (`pp-audio`), and platform services (`pp-io`) behind trait and C-ABI seams so initial pure-Rust/`wgpu` implementations can be swapped to native **Vulkan 1.3 / DX12 Ultimate**, **Jolt Physics** (C++ MIT), or **Recast/Detour** (C++ Zlib) without rewriting higher layers.
3. **Gameplay scripting:** Embed **Luau** (MIT, gradual static typing, sandboxed VM, fast hot reload) in `pp-script` for gameplay, AI behaviors, UI logic, and modding.
4. **Offline asset pipeline:** Ship `tools/pp-cook` to compile authoring assets into GUID-indexed zero-copy `.pppak` packages with compressed GPU textures and pre-baked spatial/navigation data.
5. **Engine-First isolation:** Keep all game-specific logic out of `crates/pp-*` and place validation games exclusively under `samples/`.

## Consequences

- **Positive:** Fast, safe parallel development with Rust; clear path to native AAA middleware and graphics APIs; open-source permissive license stack; hot-reloadable typed scripting.
- **Trade-offs:** Maintaining clean trait/C-ABI seams requires disciplined upfront interface design and slightly more boilerplate when adding low-level features. Console SDK ports still require future C-ABI HAL adapters.

## Verification

1. [[sot:playpilot/crate-architecture]] enforces Ring `0 -> 4` acyclic dependencies.
2. `deny.toml` enforces permissive-only dependencies (`MIT OR Apache-2.0` compatible).
