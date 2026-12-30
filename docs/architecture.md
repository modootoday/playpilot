# Architecture Overview

PlayPilot is a clean-room, modular 3D engine structured around five conceptual layers, strict acyclic dependency rings (`0 -> 4`), swappable trait and C-ABI seams, double-precision world coordinates, and a deterministic 60 Hz headless simulation core.

## Five-Layer Architecture

1. **Zero-Copy Data & Packaging:** Offline-cooked, GUID-indexed `.pppak` (`PPAK` v1) asset packs containing `.ppfh` (`PPHF` v1) heightfields, `.ppmesh` (`PPMH` v1) meshes, `.pptex` (`PPTX` v1) textures, `.ppmat` (`PPMT` v1) materials, `.ppbindings` (`PPSB` v1 & v2) scene bindings, `PPSK`/`PPAN` skeletal rigs & clips, and `.ppworld` baked streaming chunk tables created by `tools/pp-cook` and read directly via `pp-assets`.
2. **Swappable Low-Level Seams:** Backend-agnostic Rust traits and `#[repr(C)]` C-ABI vtable contracts isolate graphics (`pp-rhi`), physics (`pp-physics`), navigation (`pp-nav`), audio (`pp-audio`), and platform/windowing (`pp-io`).
3. **Engine Core Runtime:** Foundational math and arenas (`pp-base`), job scheduling (`pp-jobs`), archetype ECS (`pp-ecs`), animation (`pp-anim`), DAG render graph (`pp-render`), and open-world streaming (`pp-world`).
4. **Scripting & Modding:** Sandboxed **Luau** virtual machine (`pp-script`) with pure-Rust `wasm_vm` parity, stripped globals, time/memory budgets, automatic fault quarantine, and transactional hot reload.
5. **Tooling & Validation Sandboxes:** Disk-backed `StudioProject`, `ProjectRuntime`, `playpilot` CLI, and editor/inspector models (`pp-editor`), offline asset cooker (`tools/pp-cook`), and isolated validation binaries (`samples/pbr-showcase`, `samples/souls-sandbox`) that compose engine crates without ever being imported by them.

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
    anim --> assets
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

All 14 engine crates, `tools/pp-cook`, and both sample binaries enforce `#![forbid(unsafe_code)]` in default builds. When the opt-in `--features c-abi-plugin` flag is enabled on `pp-rhi`, `pp-physics`, `pp-audio`, or `pp-io`, scoped `unsafe` FFI code is isolated strictly inside each crate's `src/plugin.rs` behind `#![expect(unsafe_code)]`.

## Swappable Backend Seams (Trait + C-ABI)

Higher-ring crates program strictly against PlayPilot traits, opaque generational handles, and `#[repr(C)]` descriptors. Concrete third-party backend types (`wgpu`, `rapier3d`, `mlua`) never leak through public APIs.

| Subsystem | Crate | Rust Trait | C-ABI Contract | Default Headless Backend | Optional / Proven Plug-In |
|-----------|-------|------------|----------------|--------------------------|---------------------------|
| Graphics / GPU | `pp-rhi` | `RhiDevice` | `RhiCAbiVTable` (`RHI_C_ABI_VERSION = 1`) | `NullRhiBackend` | `wgpu-backend` (`wgpu 30.0.1`); **`c-abi-plugin` C11 dynamic loader proven** (Vulkan 1.3 / DX12 ready) |
| Physics | `pp-physics` | `PhysicsBackend` | `PhysicsCAbiVTable` (`PHYSICS_C_ABI_VERSION = 1`) | `BuiltinPhysicsWorld` | `rapier-backend` (`rapier3d 0.22.0`); **`c-abi-plugin` C11 dynamic loader proven** (Jolt ready) |
| Audio | `pp-audio` | `AudioBackend` | `AudioCAbiVTable` (`AUDIO_C_ABI_VERSION = 1`) | `NullAudioBackend` | `cpal` / Web Audio; **`c-abi-plugin` C11 dynamic loader + stereo PCM proven** |
| Navigation | `pp-nav` | `NavBackend` | `NavCAbiVTable` (`NAV_C_ABI_VERSION = 1`) | `NavMesh3D` + `NavCrowd` | C-ABI vtable locked; dynamic loader optional (Recast/Detour ready) |
| Platform / IO | `pp-io` | `PlatformHal` | `PlatformCAbiVTable` (`PLATFORM_C_ABI_VERSION = 1`) | `HeadlessPlatformHal` | `windowed` feature; **`c-abi-plugin` C11 dynamic loader proven** (Steamworks ready) |

C-ABI descriptors use explicit `#[repr(u32)]` enums, `u8` booleans (`0`/`1`), and explicit layout/padding fields (`_Static_assert`-checked in canonical C11 headers) so foreign C/C++ plugins share deterministic binary layouts across toolchains.

## Spatial Precision (`f64` World / `f32` Camera-Relative)

Large open worlds lose sub-millimeter precision when entity coordinates are stored directly in `f32`. PlayPilot enforces a strict boundary:

- **Canonical simulation space (`f64`):** `DVec3`, `DQuat`, `DMat4`, and `WorldTransform` in `pp-base` store world positions, ECS transform hierarchies, physics broadphase anchors, `PPSB v2` node transforms, and `pp-world` streaming chunk origins in double precision.
- **Floating origin (`pp-world::FloatingOrigin`):** Shifts the local origin anchor whenever camera/player displacement exceeds a configured threshold, keeping local coordinates small and accurate beyond `100 km`.
- **Render submission (`f32` camera-relative):** `pp_base::to_camera_relative` subtracts the `f64` camera origin on CPU before narrowing offsets to `f32` for GPU vertex buffers and shaders.

## Fixed 60 Hz Deterministic Simulation

- Simulation ticks run at a fixed step (`60 Hz`, decoupled from variable-rate rendering).
- Randomness flows exclusively through explicit `pp_base::SeededRng` instances with `snapshot`/`restore` support rather than thread-local ambient state.
- Binary containers, asset IDs, save checksums, and simulation digests use deterministic FNV-1a hashes (`pp_base::fnv1a_32`, `pp_base::fnv1a_64`).
- Core crates run completely headlessly without a window, GPU device, or audio hardware. `samples/souls-sandbox` verifies this end-to-end by executing 600 ticks twice and asserting bit-identical final state digests (`0x8d7bc50f71b5858c`).

## Scope & Current Verification State (`v0.1.0-rc.3`)

- **Implemented & verified:** All 14 engine crates, `pp-cook`, `pbr-showcase`, `souls-sandbox`, `playpilot` CLI (`ProjectRuntime` headless pipeline + opt-in `--features native-player` windowed GPU player and standalone `playpilot edit` Studio GUI), `PPAN` v2 (`LINEAR` & `STEP` keyframe interpolation), cooked-rig foot planting & spring chains, `wgpu-backend`, `gpu-renderer`, `GpuPakCache` sliced uploads, `cpal`/Web Audio output, live Chromium WebGPU deployment (`https://playpilot.io/` with Binaryen `version_134.a` `wasm-opt` in `pages.yml`), and C11 dynamic shared-library plug-in swap proofs for `pp-rhi`, `pp-physics`, `pp-audio`, and `pp-io` (`pp-nav` `c-abi-plugin` manifest & `NavPluginInstance` pre-wired).
- **Follow-up / pending GA gates:** optional C11 dynamic loader for `pp-nav` (`P-codex`), Safari/Firefox WebGPU QA, human interactive audio/pointer-lock playtest, and Ring `0 -> 4` `crates.io` publication (`publish = false`).
