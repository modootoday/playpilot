---
id: sot:playpilot/crate-architecture
title: Crate architecture, dependency rings, and C-ABI seams
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T14:05:00Z
owners: [role:engine-owner]
tags: [architecture, crates, rings, c-abi, rhi, modularity]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
    - sot:playpilot/product-intent
    - sot:playpilot/structural-conventions
  governs:
    - Cargo.toml
    - crates/
    - tools/
---

# Crate architecture, dependency rings, and C-ABI seams

Version 0.1.0. Normative crate map, acyclic dependency rings, and swappable backend boundaries for **PlayPilot**.

## Rule

### 1. Acyclic dependency rings (Inner -> Outer)

A crate in Ring `N` MAY depend only on crates in Rings `<= N - 1` (plus explicitly documented same-ring trait interfaces). Cycles are forbidden.

| Ring | Crate | Status | Responsibility |
|------|-------|--------|----------------|
| **0** | `pp-base` | Implemented (host tests; 0.1.0 pre-release) | Math (`f64`/`f32`), generational handles, arenas, ring buffers, profiler seam, crash diagnostics |
| **1** | `pp-jobs` | Implemented (host tests; 0.1.0 pre-release) | Multi-threaded work-stealing job system, dependency counters, async I/O worker pool |
| **1** | `pp-ecs` | Implemented (host tests; 0.1.0 pre-release) | Cache-friendly archetype ECS (SoA storage), parallel query scheduler, transform hierarchy, change detection |
| **1** | `pp-assets` | Implemented (host tests; 0.1.0 pre-release) | GUID registry, zero-copy `.pppak` reader, async streaming loader, LRU VRAM budgeter, file-watch hot reload |
| **2** | `pp-rhi` | Implemented (headless tests; 0.1.0 pre-release) | Low-level GPU abstraction (device, queues, bindless tables, compute, staging). Default backend: `wgpu` |
| **2** | `pp-physics` | Implemented (headless tests; 0.1.0 pre-release) | Physics & swept-shape query seam. Default backend: `Rapier3D`; swappable to `Jolt` via C-ABI |
| **2** | `pp-nav` | Implemented (headless tests; 0.1.0 pre-release) | Multi-layer 3D NavMesh, A* + funnel, crowd avoidance seam. Swappable to `Recast/Detour` via C-ABI |
| **2** | `pp-anim` | Implemented (headless tests; 0.1.0 pre-release) | Skeletal AnimGraph, Root Motion extraction, 2-Bone/FABRIK IK, Verlet cloth/hair, ragdoll blend |
| **2** | `pp-audio` | Implemented (headless tests; 0.1.0 pre-release) | Dedicated-thread spatial DSP mixer (multi-bus, HRTF, reverb zones, dynamic stems) |
| **2** | `pp-script` | Implemented (host tests; 0.1.0 pre-release) | Sandboxed **Luau** VM with gradual static typing, tick budgets, fault quarantine, and hot reload |
| **2** | `pp-io` | Implemented (headless tests; 0.1.0 pre-release) | Windowing, input action maps/rebinding/haptics/glyphs, networking, Steamworks/platform HAL |
| **3** | `pp-render` | Implemented (headless tests; 0.1.0 pre-release) | Automatic Render Graph (DAG), PBR (Forward+/Deferred), CSM, volumetrics, GPU compute particles, bloom/LUT |
| **3** | `pp-world` | Implemented (headless tests; 0.1.0 pre-release) | 3-ring world partition streaming, `f64` floating origin, CDLOD terrain, GPU foliage, persistent flags/saves |
| **4** | `pp-editor` | Implemented (headless tests; 0.1.0 pre-release) | Native docking studio editor (hierarchy, gizmos, terrain/foliage brushes, hitbox & render-graph debuggers) |
| **4** | `tools/pp-cook` | Implemented (host tests; 0.1.0 pre-release) | Offline Asset Cooker CLI (`glTF`/textures/manifests -> `.pppak`, KTX2/BC7, Meshopt/Meshlets, baked NavMesh) |
| **4** | `samples/*` | `pbr-showcase`, `souls-sandbox` Implemented (headless tests; 0.1.0 pre-release) | Standalone validation sandboxes (`pbr-showcase`, `souls-sandbox`) — never imported by engine crates |

### 2. Swappable backend seams (Trait + C-ABI)

Higher-level crates MUST program against PlayPilot traits/handles, never leaking backend types publicly:

| Subsystem | Seam crate | Initial backend | Future AAA plug-in backend |
|-----------|------------|-----------------|----------------------------|
| Graphics / GPU | `pp-rhi` | `wgpu` (DX12 / Vulkan / Metal) | Native Vulkan 1.3 (`ash`) / DX12 Ultimate |
| Physics | `pp-physics` | `Rapier3D` (Apache-2.0) | `Jolt Physics` (C++ MIT via C-ABI) |
| Navigation | `pp-nav` | Pure-Rust 3D NavMesh + Crowd | `Recast/Detour` (C++ Zlib via C-ABI) |
| Audio | `pp-audio` | Pure-Rust synth + `cpal` | Native platform DSP / middleware C-ABI |
| Platform / Store | `pp-io` | Headless / `winit` desktop | `Steamworks` C-ABI / console HAL |

### 3. Opt-in hardware feature flags (default headless preserved)

Default `cargo test --workspace` MUST remain strictly headless with zero window, GPU adapter, or audio device requirements. Live hardware and UI integrations are gated behind opt-in Cargo features while keeping Ring `0 -> 4` strictly acyclic (`pp-render` never depends on `pp-world`; samples bridge Ring 3 crates):

| Crate | Feature | Enables |
|-------|---------|---------|
| `pp-rhi` | `wgpu-backend` | Live `WgpuRhiBackend` (`wgpu` + `pollster`, zero `wgpu` leakage in `RhiDevice`) |
| `pp-rhi` | `c-abi-plugin` | Dynamic OS shared-library loader (`CAbiRhiPlugin`) implementing `RhiDevice` over `RhiCAbiVTable` (scoped `unsafe` FFI isolated to `plugin.rs` with `// SAFETY:` comments; default build stays `#![forbid(unsafe_code)]`) |
| `pp-physics` | `rapier-backend` | Optional `Rapier3D` backend behind `PhysicsBackend` |
| `pp-physics` | `c-abi-plugin` | Dynamic OS shared-library loader (`CAbiPhysicsPlugin`) implementing `PhysicsBackend` over `PhysicsCAbiVTable` (scoped `unsafe` FFI isolated to `plugin.rs` with `// SAFETY:` comments; default build stays `#![forbid(unsafe_code)]`) |
| `pp-nav` | `c-abi-plugin` | Dynamic OS shared-library loader (`CAbiNavPlugin`) implementing `NavBackend` over `NavPluginInstance` / `NavCAbiVTable` (scoped `unsafe` FFI isolated to `plugin.rs` with `// SAFETY:` comments; default build stays `#![forbid(unsafe_code)]`) |
| `pp-render` | `gpu-renderer` | Live `GpuSceneRenderer` (`wgpu` HDR forward PBR, 2-cascade PCF shadows, sky, foliage, particles, bloom + ACES, PNG export) |
| `pp-audio` | `native-audio` | Dedicated OS output stream via `cpal` driving `ProceduralSynth` + `AudioMixer` |
| `pp-audio` | `c-abi-plugin` | Dynamic OS shared-library loader (`CAbiAudioPlugin`) implementing `AudioBackend` over `AudioCAbiVTable` (scoped `unsafe` FFI isolated to `plugin.rs` with `// SAFETY:` comments; default build stays `#![forbid(unsafe_code)]`) |
| `pp-io` | `c-abi-plugin` | Dynamic OS shared-library loader (`CAbiPlatformPlugin`) implementing `PlatformHal` over `PlatformCAbiVTable` (scoped `unsafe` FFI isolated to `plugin.rs` with `// SAFETY:` comments; default build stays `#![forbid(unsafe_code)]`) |
| `pp-io` | `windowed` | `winit` keyboard/mouse adapters feeding `ActionMap` / `InputBuffer` |
| `pp-editor` | `egui-overlay` | Live `egui` + `egui-winit` + `egui-wgpu` generic HUD and studio overlay |
| `pp-editor` | `native-player` | Live windowed `winit` + `GpuSceneRenderer` + `GpuPakCache` + `CpalAudioBackend` + `EguiOverlayRenderer` playback for `playpilot run --windowed` / `--render-screenshot` and standalone `playpilot edit <project_dir>` |
| `samples/*` | `native-demo` | Interactive windowed demo + `--render-screenshot` offscreen GPU capture |

### 4. Opt-in WebGPU and WASM feature flags (`wasm32-unknown-unknown`)

The workspace supports compiling PlayPilot to pure `wasm32-unknown-unknown` with WebGPU, SIMD128, and zero C++ dependencies via opt-in features while keeping Ring `0 -> 4` acyclic and native defaults untouched:

| Crate | Feature | Enables |
|-------|---------|---------|
| `pp-script` | `luau` (default) | Native vendored Luau VM (`mlua`); disabling yields pure-Rust `wasm_vm` runtime with identical public API |
| `pp-rhi` | `webgpu` | WebGPU backend compilation (`wgpu/webgpu`, `fragile-send-sync-non-atomic-wasm`, no `pollster` blocking) |
| `pp-render` | `webgpu` | Async `GpuSceneRenderer::new_for_window_async` targeting browser WebGPU `<canvas>` surfaces |
| `pp-audio` | `web-audio` | Lookahead stereo Web Audio API buffer scheduler driven by `ProceduralSynth` (no COOP/COEP required) |
| `pp-editor` | `egui-overlay-web` | Browser-safe `egui-wgpu` overlay (`web-time::Instant`, `fragile-send-sync-non-atomic-wasm`) |
| `samples/souls-sandbox` | `headless-cook` (default) / `web-demo` | Default enables `pp-cook` + `pp-script/luau`; `web-demo` builds browser *Ashen Gate* (`cdylib`) |

### 5. Phase 3 binary asset codecs & rendering extensions

- **`pp-assets` (`PPMH` v1 `.ppmesh` & `PPTX` v1 `.pptex`):** Versioned, FNV-1a checksum-verified binary codecs for static/skinned meshes (positions, normals, tangents, UVs, colors, `joints[4]`, `weights[4]`) and mipmapped RGBA8 textures (`Rgba8Unorm`/`Rgba8UnormSrgb`), enforcing strict dimension/element caps against OOM panics. Shared `generate_rgba8_mipmaps` is the Single Owner for CPU box-filter mipmap chains.
- **`tools/pp-cook` (glTF 2.0 & PNG ingestion):** Cooks `.glb`/`.gltf` into `.ppmesh` and `.png` into `.pptex` deterministically inside `.pppak` containers.
- **`pp-render` (PBR atlas, GPU skinning & next-gen passes):** Seamless 6-layer `512x512` mipmapped procedural PBR texture arrays (Albedo, Tangent Normal, ORM), GPU skeletal skinning (`vs_skinned` + bone storage buffer), world-space triplanar rock blending, half-res Depth-buffer SSAO + bilateral blur, volumetric twilight clouds & crepuscular god-rays, and curved HDR weapon slash ribbons.

### 6. Membership changes

Adding, removing, or renaming a workspace crate MUST update this SoT first (Spec-first commit order) before editing root `Cargo.toml`.

## Why

Strict rings guarantee fast incremental builds, headless testability, and zero backend lock-in as PlayPilot grows toward AAA scale.

## Verification

Manual:

1. `cargo tree` exhibits zero cyclic dependencies and respects Ring `0 -> 4` direction.
2. Public APIs of `pp-render`, `pp-world`, and `pp-editor` do not expose raw `wgpu`, `rapier3d`, or `mlua` concrete backend internals outside feature-gated adapters.
