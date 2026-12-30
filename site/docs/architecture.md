---
title: Architecture
description: Acyclic Ring 0 to 4 workspace crate graph and swappable C-ABI subsystem boundaries in PlayPilot.
---
# Architecture

PlayPilot enforces strict acyclic Ring `0 -> 4` dependencies across 14 engine crates, an offline asset cooker (`pp-cook`), and two integration samples. Every core subsystem enforces `#![forbid(unsafe_code)]` in default builds; opt-in `--features c-abi-plugin` loaders isolate scoped FFI strictly inside `plugin.rs`.

## Crate Rings

| Ring | Crates | Responsibility |
| --- | --- | --- |
| Ring 0 | `pp-base` | Math (`f64` world / `f32` local), generational handles, arenas, deterministic PRNG, profiler seams |
| Ring 1 | `pp-jobs`, `pp-ecs`, `pp-assets` | Work-stealing scheduler, DAG `JobGraph`, SoA archetype ECS, `.pppak` / `.ppfh` / `PPMT` / `PPSB v2` / `PPSK` v1 / `PPAN` v2 (`LINEAR` & `STEP`) / `.ppworld` codecs, LRU streaming |
| Ring 2 | `pp-rhi`, `pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`, `pp-script`, `pp-io` | Swappable C-ABI seams, cooked rig graphs & limb IK (`pp-anim -> pp-assets`), spatial audio DSP, sandboxed Luau VM (`wasm_vm` parity), windowing and input action maps |
| Ring 3 | `pp-render`, `pp-world` | Automatic render graph, PBR, SSAO, `GpuPakCache` sliced uploads, world streaming, floating origin, CDLOD terrain |
| Ring 4 | `pp-editor`, `tools/pp-cook`, `samples/pbr-showcase`, `samples/souls-sandbox` | `StudioProject`, `ProjectRuntime`, `playpilot` CLI (`--features native-player` windowed player & `playpilot edit`), embedded `egui` studio, offline glTF and pack cooker, PBR benchmark harness, full Souls-like vertical slice |

## Swappable C-ABI Seams

Five engine subsystems expose backend-agnostic descriptors and locked `#[repr(C)]` C-ABI vtable contracts so alternative implementations can be swapped without modifying callers:

- **`pp-rhi`** (`RHI_C_ABI_VERSION = 1`) -- GPU device and render pass seam (default null, optional `wgpu-backend`, **proven C11 dynamic shared-library loader** under `--features c-abi-plugin`).
- **`pp-physics`** (`PHYSICS_C_ABI_VERSION = 1`) -- Kinematic controller, colliders, and swept queries (default built-in, optional `rapier-backend`, **proven C11 dynamic shared-library loader** under `--features c-abi-plugin`).
- **`pp-audio`** (`AUDIO_C_ABI_VERSION = 1`) -- Multi-bus spatial DSP mixer (default null, `cpal` / Web Audio, **proven C11 dynamic shared-library loader with stereo PCM synthesis** under `--features c-abi-plugin`).
- **`pp-nav`** (`NAV_C_ABI_VERSION = 1`) -- Multi-layer 3D NavMesh builder, A* with funnel smoothing, and crowd steering (**proven C11 dynamic shared-library loader** under `--features c-abi-plugin`).
- **`pp-io`** (`PLATFORM_C_ABI_VERSION = 1`) -- Action maps, haptics, and platform HAL (**proven C11 dynamic shared-library loader** under `--features c-abi-plugin`).

## Zero-Legacy Invariants

- Single owner per concept across math, handles, codecs, uniforms, and error types.
- No runtime `unwrap()` / `expect()` / `todo!()` / `unimplemented!()` outside tests.
- Zero copyleft dependencies verified continuously by `cargo-deny`.
