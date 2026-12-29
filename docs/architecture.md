# Architecture Overview

PlayPilot is a clean-room, modular 3D engine structured around five conceptual layers, strict acyclic dependency rings (`0 -> 4`), swappable trait and C-ABI seams, double-precision world coordinates, and a deterministic 60 Hz headless simulation core.

## Five-Layer Architecture

1. **Zero-Copy Data & Packaging:** Offline-cooked, GUID-indexed `.pppak` (`PPAK` v1) asset packs and `.ppfh` (`PPHF` v1) heightfield chunks created by `tools/pp-cook` and read directly via `pp-assets` without runtime authoring-tool dependencies.
2. **Swappable Low-Level Seams:** Backend-agnostic Rust traits and `#[repr(C)]` C-ABI vtable contracts isolate graphics (`pp-rhi`), physics (`pp-physics`), navigation (`pp-nav`), audio (`pp-audio`), and platform/windowing (`pp-io`).
3. **Engine Core Runtime:** Foundational math and arenas (`pp-base`), job scheduling (`pp-jobs`), archetype ECS (`pp-ecs`), animation (`pp-anim`), DAG render graph (`pp-render`), and open-world streaming (`pp-world`).
4. **Scripting & Modding:** Sandboxed **Luau** virtual machine (`pp-script`) enforcing stripped globals, time/memory budgets, automatic fault quarantine, and transactional hot reload.
5. **Tooling & Validation Sandboxes:** Editor state/inspector models (`pp-editor`), offline asset cooker (`tools/pp-cook`), and isolated validation binaries (`samples/pbr-showcase`, `samples/souls-sandbox`) that compose engine crates without ever being imported by them.

## Acyclic Dependency Graph (Ring `0 -> 4`)

Every workspace crate depends only on crates in strictly inner rings (no cycles):

```mermaid
flowchart LR
    subgraph R0["Ring 0"]
        base["pp-base"]
    end

    subgraph R1["Ring 1"]
        jobs["pp-jobs"]
        ecs["pp-ecs"]
        assets["pp-assets"]
    end

    subgraph R2["Ring 2 (Seams & Scripting)"]
        rhi["pp-rhi"]
        physics["pp-physics"]
        nav["pp-nav"]
        anim["pp-anim"]
        audio["pp-audio"]
        io["pp-io"]
        script["pp-script"]
    end

    subgraph R3["Ring 3"]
        render["pp-render"]
        world["pp-world"]
    end

    subgraph R4["Ring 4 (Tooling & Samples)"]
        editor["pp-editor"]
        cook["pp-cook"]
        pbr["pbr-showcase"]
        souls["souls-sandbox"]
    end

    jobs --> base
    ecs --> base
    assets --> base

    rhi --> base
    physics --> base
    nav --> base
    anim --> base
    audio --> base
    io --> base
    script --> base
    script --> ecs

    render --> base
    render --> assets
    render --> rhi
    world --> base
    world --> assets

    editor --> base
    editor --> ecs
    cook --> base
    cook --> assets

    pbr --> base
    pbr --> assets
    pbr --> rhi
    pbr --> render
    pbr --> io
    pbr --> editor

    souls --> base
    souls --> jobs
    souls --> ecs
    souls --> assets
    souls --> rhi
    souls --> physics
    souls --> nav
    souls --> anim
    souls --> audio
    souls --> script
    souls --> io
    souls --> render
    souls --> world
    souls --> editor
    souls --> cook
```

All 14 engine crates, `tools/pp-cook`, and both sample binaries enforce `#![forbid(unsafe_code)]`.

## Swappable Backend Seams (Trait + C-ABI)

Higher-ring crates program strictly against PlayPilot traits, opaque generational handles, and `#[repr(C)]` descriptors. Concrete third-party backend types (`wgpu`, `rapier3d`, `mlua`) never leak through public APIs.

| Subsystem | Crate | Rust Trait | C-ABI Contract | Default Headless Backend | Optional / Planned Plug-In |
|-----------|-------|------------|----------------|--------------------------|----------------------------|
| Graphics / GPU | `pp-rhi` | `RhiDevice` | `RhiCAbiVTable` (`RHI_C_ABI_VERSION = 1`) | `NullRhiBackend` | `wgpu-backend` (`wgpu 30.0.1`); future Vulkan 1.3 / DX12 |
| Physics | `pp-physics` | `PhysicsBackend` | `PhysicsCAbiVTable` (`PHYSICS_C_ABI_VERSION = 1`) | `BuiltinPhysicsWorld` | `rapier-backend` (`rapier3d 0.22.0`); future Jolt Physics |
| Navigation | `pp-nav` | `NavBackend` | `NavCAbiVTable` (`NAV_C_ABI_VERSION = 1`) | `NavMesh3D` + `NavCrowd` | Future Recast/Detour via C-ABI |
| Audio | `pp-audio` | `AudioBackend` | Trait seam (`AudioMixer`, `SoftLimiter`) | `NullAudioBackend` | Future platform DSP / middleware |
| Platform / IO | `pp-io` | `PlatformHal` | Trait seam + `PlatformStatus` | `HeadlessPlatformHal` | Future desktop/Steamworks HAL |

C-ABI descriptors use explicit `#[repr(u32)]` enums, `u8` booleans (`0`/`1`), and explicit layout/padding fields so foreign C/C++ plugins share deterministic binary layouts across toolchains.

## Spatial Precision (`f64` World / `f32` Camera-Relative)

Large open worlds lose sub-millimeter precision when entity coordinates are stored directly in `f32`. PlayPilot enforces a strict boundary:

- **Canonical simulation space (`f64`):** `DVec3`, `DQuat`, `DMat4`, and `WorldTransform` in `pp-base` store world positions, ECS transform hierarchies, physics broadphase anchors, and `pp-world` streaming chunk origins in double precision.
- **Floating origin (`pp-world::FloatingOrigin`):** Shifts the local origin anchor whenever camera/player displacement exceeds a configured threshold, keeping local coordinates small and accurate beyond `100 km`.
- **Render submission (`f32` camera-relative):** `pp_base::to_camera_relative` subtracts the `f64` camera origin on CPU before narrowing offsets to `f32` for GPU vertex buffers and shaders.

## Fixed 60 Hz Deterministic Simulation

- Simulation ticks run at a fixed step (`60 Hz`, decoupled from variable-rate rendering).
- Randomness flows exclusively through explicit `pp_base::SeededRng` instances with `snapshot`/`restore` support rather than thread-local ambient state.
- Binary containers, asset IDs, save checksums, and simulation digests use deterministic FNV-1a hashes (`pp_base::fnv1a_32`, `pp_base::fnv1a_64`).
- Core crates run completely headlessly without a window, GPU device, or audio hardware. `samples/souls-sandbox` verifies this end-to-end by executing 600 ticks twice and asserting bit-identical final state digests (`0x8d7bc50f71b5858c`).

## Scope & Current Verification State

- **Implemented & verified:** All 14 engine crates, `pp-cook`, `pbr-showcase`, and `souls-sandbox` build and pass headless host tests on Windows MSVC.
- **Pending release verification:** Windowed GPU rendering via `wgpu-backend`, hardware audio device output, Linux/macOS CI runner verification, and native C/C++ plug-in binaries implementing the C-ABI vtables.
