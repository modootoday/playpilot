---
title: Architecture
description: Acyclic Ring 0 to 4 workspace crate graph and swappable C-ABI subsystem boundaries in PlayPilot.
---
# Architecture

PlayPilot enforces strict acyclic Ring `0 -> 4` dependencies across 14 engine crates, an offline asset cooker (`pp-cook`), and two integration samples. Every core subsystem uses `#![forbid(unsafe_code)]` outside explicitly isolated C-ABI signature modules.

## Crate Rings

| Ring | Crates | Responsibility |
| --- | --- | --- |
| Ring 0 | `pp-base` | Math (`f64` world / `f32` local), generational handles, arenas, deterministic PRNG, profiler seams |
| Ring 1 | `pp-jobs`, `pp-ecs`, `pp-assets` | Work-stealing scheduler, SoA archetype ECS, `.pppak` / `.ppfh` / `PPSK` / `PPAN` codecs, LRU streaming |
| Ring 2 | `pp-rhi`, `pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`, `pp-script`, `pp-io` | Swappable C-ABI seams, spatial audio DSP, sandboxed Luau VM, windowing and input action maps |
| Ring 3 | `pp-render`, `pp-world`, `pp-editor` | Automatic render graph, PBR, SSAO, world streaming, floating origin, embedded `egui` studio |
| Ring 4 | `tools/pp-cook`, `samples/pbr-showcase`, `samples/souls-sandbox` | Offline glTF and pack cooker, PBR benchmark harness, full Souls-like vertical slice |

## Swappable C-ABI Seams

Three engine subsystems expose pure backend-agnostic descriptors and C-ABI contracts so alternative implementations can be swapped without modifying callers:

- **`pp-rhi`** -- Backend-neutral GPU device and render pass descriptors (default `wgpu` backend plus headless null backend for CI).
- **`pp-physics`** -- Kinematic controller, colliders, and swept queries (`Rapier` backend plus built-in fallback).
- **`pp-nav`** -- Multi-layer 3D NavMesh builder, A* with funnel smoothing, and crowd steering ready for external navigation backends.

## Zero-Legacy Invariants

- Single owner per concept across math, handles, codecs, uniforms, and error types.
- No runtime `unwrap()` / `expect()` / `todo!()` / `unimplemented!()` outside tests.
- Zero copyleft dependencies verified continuously by `cargo-deny`.
