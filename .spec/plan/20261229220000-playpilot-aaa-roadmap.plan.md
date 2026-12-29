---
id: plan:playpilot/20261229220000
title: PlayPilot AAA Engine Roadmap (M0-M14)
status: active
created: 2026-12-29T12:55:00Z
updated: 2026-12-29T17:48:00Z
tags: [roadmap, aaa, milestones, governance, ci, architecture]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-intent
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - adr:playpilot/20261229213500
---

# PlayPilot AAA Engine Roadmap (M0-M14)

Active execution plan for taking **PlayPilot** from its `0.1.0` scaffold (`pp-base`) to a clean-room, native AAA-oriented, open-source (`MIT OR Apache-2.0`) 3D engine release candidate.

## Cross-Cutting Quality Standards

Every milestone (M0-M6) enforces these non-negotiable gates before closing:

1. **Zero-Bug:** `cargo test --workspace` exits 0 headlessly with deterministic seeds; regressions require a failing-first reproduction test; zero unhandled panics on malformed inputs or script faults.
2. **Zero-Legacy:** No dead compatibility shims, no commented-out paths, no deprecated internal APIs retained across milestones, and no raw DCC authoring assets committed.
3. **Zero-Fragmentation and Zero-Duplication:** Strict single responsibility per crate along Ring `0 -> 4`; no micro-crates or catch-all utility buckets; shared math, handles, and codecs live exclusively in owning inner crates.
4. **Spec-First:** Workspace membership, ring boundaries, public API contracts, and runtime invariants are updated in `.spec/sot/` or `.spec/adr/` before implementing code in `crates/`.
5. **C-ABI and Trait Seam Isolation:** Concrete backends (`wgpu`, `Rapier3D`, `Jolt`, `Recast/Detour`, `kira`, `Steamworks`, `mlua`) never leak through public APIs of higher-ring crates outside feature-gated adapter modules. Every `unsafe` block carries a `// SAFETY:` justification.
6. **Headless CI Verification:** Core simulation, ECS, assets, scripting, physics, navigation, and animation crates build and execute `cargo test` in headless CI without requiring a window, GPU adapter, or audio device.
7. **Supply-Chain and Governance Hygiene:** `specfold check` (0 errors), `specfold guard` (0 errors, 0 warnings), `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo deny check` (when dependencies are added and tool is installed) all exit 0. Tracked files and commits stay 100% English-only with LF endings.

## Current Status (M0-M10 Merged, M11-M14 Complete Pending `ci / run` on PR #15 / PR #16)

- **Workspace:** 17 members implemented (`14` engine crates + `tools/pp-cook` + `samples/pbr-showcase` + `samples/souls-sandbox`), all enforcing `#![forbid(unsafe_code)]` with **0 Windows MSVC warnings** (`[lib] name = "souls_sandbox_core"`).
- **Phase 3 M14 receipt (Windows MSVC `rustc 1.99.0`, RTX 2070 SUPER / `Vulkan` + `wasm32-unknown-unknown` SIMD128 + Chromium WebView WebGPU, stacked PR #15 / PR #16, see [`.spec/evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md`](../evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md)):**
  - RTX 2070 SUPER `1280x720` `--release` 60-frame benchmark (`--bench-frames 60 --shot boss`): `min_ms=4.96 avg_ms=5.53 p95_ms=6.31 max_ms=6.53 equiv_fps=180.9` (`blades=13829 draws=122 particles=148`).
  - Optimized `[profile.wasm-release]` SIMD128 bundle (`wasm-bindgen 0.2.130`, zero `.wasm` committed to git): `souls_sandbox_bg.wasm` `6,339,087 bytes` (`6.05 MiB`) raw / `1,940,206 bytes` (`1.85 MiB`) gzip-9; `souls_sandbox.js` `106,286 bytes` raw / `17,332 bytes` gzip-9.
  - Live Chromium WebView at `http://127.0.0.1:8088/?v=m14fix3`: `1280x800` live 3D *PlayPilot: Ashen Gate* after `textureSampleGrad` Tint uniformity fix + bounded `egui::Panel::right` slider width (`F1` `PLAYPILOT STUDIO` cleanly docked with zero overlap), `0` console errors, `0` failed HTTP requests.
  - `cargo test --workspace` + `pp-script --no-default-features`: **`228 passed, 0 failed, 0 ignored`** (`224` default + `4` `wasm_vm`); with opt-in hardware/window suites (`wgpu-backend` +1, `gpu-renderer` +3, `windowed` +5) -> **`237` unique tests passing**.
  - `pbr-showcase --headless-smoke`: exit `0` (`leaks=0`); `souls-sandbox --headless-sim-smoke`: exit `0` (`digest=0x8d7bc50f71b5858c`, `leaks=0`).
  - Recursive SPDX license audit (`--all-features` vs `deny.toml`): `398` packages (`17` ws + `381` ext), `0` disallowed, `0` missing, `0` non-`crates.io`, `0` external wildcards.
- **Earlier M10 receipt (see [`.spec/evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md`](../evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md)):** `205` default + `wasm_vm` (`212` unique) tests, `6,041,384 B` raw / `1,847,910 B` gzip-9 WASM.
- **Verified M9 receipt (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan` via `wgpu 30.0.1`, PR #11 `44c1e1c`, see [`.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md`](../evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md)):**
  - Offscreen `1280x720` `--release` 60-frame benchmark (`--bench-frames 60 --shot boss`, 3 warmup + 60 timed frames w/ `egui` HUD, `13,829` grass blades): `min_ms=4.94 avg_ms=6.18 p95_ms=7.90 max_ms=10.43 equiv_fps=161.8`.
  - Earlier M6 headless receipt preserved at [`.spec/evidence/20261229231000-m6-engine-verification/index.evidence.md`](../evidence/20261229231000-m6-engine-verification/index.evidence.md).
- **Pending release items:** Cross-browser Safari/Firefox WebGPU QA, human owner interactive browser/native playtest (audio unlock, pointer lock, combat feel, swapchain pacing), Binaryen `>= 119` `wasm-opt` pass, Linux/macOS CI matrix execution, `cargo-deny` advisory DB check, native C/C++ plug-in DLL swap proof, and Level A2 release actions (`v0.1.0` tag, `crates.io` publish, and `public` visibility flip).
- **CI runner status:** Hosted GitHub Actions jobs remain blocked by the organization Actions budget (public `ubuntu-latest` workflow `ci / run`). Local pre-push gates remain mandatory until hosted or self-hosted runners are enabled by the owner.

## Milestones

### M0 — Governance Lock and Master Roadmap [DONE]

- **Evidence:** PR #1 (`745ec24`) and PR #2 (`ff867a5`) merged to `main`; Specfold 0.7.2 active with dual license (`MIT OR Apache-2.0`), 8 mechanical guards, and master roadmap canonized. Level A2 settings untouched.

- **Scope:** Lane `L-gov` (`spec.toml`, `.spec/`, `.agents/`, `.claude/`, root OSS files, `.github/`).
- **Deliverables:**
  - PR #1 merged cleanly to `main` with passing `arks / policy-gate` and `arks / lease-guard`.
  - Master roadmap plan canonized under `.spec/plan/20261229220000-playpilot-aaa-roadmap.plan.md`.
  - Baseline check recorded for `cargo-deny` availability in local environment.
- **Exit Gates:**
  - `specfold check` exits 0 (0 errors) and `specfold guard` exits 0 (0 errors, 0 warnings).
  - PR #1 and PR #2 squash-merged to `main` with zero orphan `agy/*` branches.
  - Zero Hangul characters and zero secrets in repository history.
  - Level A2 items (visibility, rulesets, releases) remain owner-controlled.

### M1 — Core Kernel and Data Spine (Rings 0-1) [DONE]

- **Evidence:** PR #3 (`abd1bf6`) merged `pp-base`, `pp-jobs`, `pp-ecs`, and `pp-assets` (`.pppak` `PPAK` v1 + `.ppfh` `PPHF` v1 codecs, FNV-1a checksums, LRU budget, async streaming) with headless host and property tests.

- **Scope:** Lane `L-core` (`pp-base`, `pp-jobs`, `pp-ecs`, `pp-assets`).
- **Deliverables:**
  - **`pp-base`:** `f64`/`f32` math primitives, generational handles, bump/pool arenas, lock-free ring buffers, seeded deterministic PRNG with `snapshot`/`restore`, profiler seam, crash diagnostics.
  - **`pp-jobs`:** Multi-threaded work-stealing scheduler with atomic dependency counters, scoped parallel-for, and async I/O worker pool.
  - **`pp-ecs`:** Cache-friendly archetype SoA storage, parallel query scheduler respecting read/write component borrows, transform hierarchy (`f64` world transforms), and tick-based change detection.
  - **`pp-assets`:** GUID registry, zero-copy `.pppak` binary reader with strict bounds checks, async streaming loader, explicit LRU VRAM/memory budgeter, ref-counted release, and hot-reload hook.
- **Exit Gates:**
  - Spec-first updates merged in `crate-architecture.sot.md` before `Cargo.toml` membership changes.
  - `cargo tree` shows zero cycles and strict Ring `0 -> 1` dependency direction.
  - Property/fuzz-style bounds tests confirm malformed `.pppak` headers return typed errors with zero panics.
  - Deterministic PRNG replay, generational ABA rejection, work-stealing stress tests, and LRU budget eviction tests all exit 0 headlessly.
  - Zero duplicate math/handle/allocator implementations across Ring 0-1 crates.

### M2 — Swappable Backend Seams & Offline Cooker (`pp-script`, `pp-cook`) [DONE — core/script/cook; seams delivered across M3-M4]

- **Evidence:** PR #4 (`0a56e55`) merged sandboxed Luau VM (`pp-script`: stripped globals, `2 ms` tick / `10 ms` event / `50 ms` init budgets, `16 MiB` heap cap, 3-error quarantine, transactional hot reload) and deterministic offline cooker (`tools/pp-cook`). Remaining Ring 2 seams completed in PR #5 and PR #6 below.

- **Scope:** Lanes `L-render` (`pp-rhi`), `L-sim` (`pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`), `L-script` (`pp-script`, `pp-io`).
- **Deliverables:**
  - **`pp-rhi`:** Backend-agnostic GPU trait/handle layer (device, queues, bindless descriptor tables, compute, staging buffers) with default `wgpu` backend and headless null/mock adapter for CI.
  - **`pp-physics`:** Rigid body, collider, and swept-shape query seam backed by `Rapier3D`, plus documented C-ABI adapter contract for future `Jolt Physics` plug-in.
  - **`pp-nav`:** Multi-layer 3D NavMesh, A* + funnel pathing, and crowd avoidance seam with documented C-ABI contract for future `Recast/Detour` plug-in.
  - **`pp-anim`:** Skeletal AnimGraph, Root Motion extraction, 2-Bone/FABRIK IK, Verlet cloth/hair solver, and ragdoll blend seam.
  - **`pp-audio`:** Dedicated-thread spatial DSP mixer seam (multi-bus, HRTF interface, reverb zones, dynamic stems) with silent headless backend for CI.
  - **`pp-script`:** Sandboxed **Luau** VM (`mlua`/MIT) with gradual static typing, stripped OS/filesystem/process/dylib globals, per-hook tick budgets (`2 ms` tick, `10 ms` event, `50 ms` init defaults), VM memory cap, hot reload, and automatic fault quarantine after 3 consecutive errors.
  - **`pp-io`:** Windowing abstraction, action-map input with rebinding/haptics/glyphs, networking transport trait, and platform/store HAL with C-ABI seam (default headless/desktop no-op).
- **Exit Gates:**
  - Every Ring 2 crate exposes trait/handle APIs with zero leaked concrete backend types outside feature-gated adapter modules.
  - C-ABI seam header/layout tests validate struct size, alignment, error-code propagation, and ownership transfer on every C-ABI boundary.
  - `pp-script` automated tests confirm unsafe globals are unreachable, tick/memory limits trigger deterministically, and fault quarantine isolates crashing scripts without crashing the host.
  - Headless 60 Hz fixed-tick integration test steps `pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`, and `pp-script` through `pp-jobs` + `pp-ecs` with zero GPU/audio hardware and reproducible state hash.
  - `cargo deny check` exits 0 with permissive-only dependencies (`MIT OR Apache-2.0` compatible).

### M3 — RHI, IO, Render Graph, Editor & PBR Showcase [DONE — headless]

- **Evidence:** PR #5 (`6fd91eb`, audited at `a68c1bd`) merged `pp-rhi` (`NullRhiBackend` + optional `wgpu-backend`), `pp-io`, `pp-render` (DAG compiler with WAR edges, aliasing, barriers, CSM, fog, bloom/LUT, shader hot reload), `pp-editor`, and `samples/pbr-showcase` (`131 passed, 0 failed, 0 ignored`; `pbr-showcase --headless-smoke` exit 0 with `leaks=0`). Windowed GPU verification remains pending.

- **Scope:** Lanes `L-render` (`pp-render`), `L-world` (`pp-world`).
- **Deliverables:**
  - **`pp-render`:** Automatic DAG Render Graph (resource lifetime aliasing, barrier scheduling, transient pool), `f32` camera-relative transform upload, PBR Forward+/Deferred pipeline, cascaded shadow maps (CSM), volumetric fog/lighting, GPU compute particles, bloom and color-grading LUT passes.
  - **`pp-world`:** 3-ring world partition streaming, `f64` floating origin rebasing, CDLOD terrain height/mesh streaming, GPU-instanced foliage, persistent world flags and versioned save/load codecs.
- **Exit Gates:**
  - Floating-origin unit tests prove sub-millimeter precision beyond `100 km` from world origin without `f32` camera-relative jitter.
  - Render Graph DAG compiler tests prove cycle rejection, dead-pass culling, barrier ordering, and transient resource reuse headlessly without requiring a live GPU.
  - Streaming soak test loads/unloads cells across 3 rings with bounded VRAM/memory budget and zero handle leaks.
  - Zero duplicate rendering or spatial logic shared across `pp-render` and `pp-world`.

### M4 — Simulation, Navigation, Animation & Audio Seams [DONE — headless]

- **Evidence:** PR #6 (`08dc1b3`) merged `pp-physics` (`BuiltinPhysicsWorld` + optional `rapier-backend`, C-ABI vtable), `pp-nav` (`NavMesh3D`, A* + SSFA funnel, `NavCrowd`, C-ABI vtable), `pp-anim` (AnimGraph, Root Motion, 2-Bone/FABRIK IK, secondary motion), and `pp-audio` (multi-bus spatial DSP mixer, reverb zones, `NullAudioBackend`). Hardware audio validation remains pending.

- **Scope:** Lane `L-tools` (`tools/pp-cook`, `crates/pp-editor`).
- **Deliverables:**
  - **`tools/pp-cook`:** Deterministic CLI asset cooker converting authoring inputs (`glTF`, textures, manifests) into GUID-indexed zero-copy `.pppak` packages with compressed GPU textures (KTX2/BC7), optimized meshes/meshlets, and pre-baked NavMesh chunks.
  - **`crates/pp-editor`:** Native docking studio editor providing entity hierarchy, transform gizmos, terrain/foliage brushes, hitbox debugger, Render Graph DAG inspector, profiler overlay, and Luau script hot-reload panel.
- **Exit Gates:**
  - Round-trip test cooks fixture assets with `pp-cook`, loads the resulting `.pppak` through `pp-assets`, and confirms byte-identical deterministic cook output across repeated runs.
  - Editor builds cleanly without duplicating core simulation, asset-cooking, or rendering code (composition root only).
  - Editor headless state/command tests (undo/redo, selection, prefab serialization) exit 0 in CI.
  - Zero raw DCC binaries committed; fixture data stays compact under crate-owned `testdata/`.

### M5 — Open-World Runtime & 14-Crate Validation Sandbox [DONE — headless]

- **Evidence:** PR #7 (`eba1830`, audited at `953dd07`) merged `pp-world` (3-ring streaming with hysteresis, `FloatingOrigin` `f64`, terrain sculpt undo/redo reusing `pp-assets` `.ppfh`, foliage, Grace/FogGate state, FNV-1a save slots, bloodstain/message traces) and `samples/souls-sandbox` (14 engine crates + `pp-cook`, `600` ticks @ 60 Hz, Luau hot reload, bit-identical digest `0x8d7bc50f71b5858c`, `leaks=0`, `188 passed, 0 failed, 0 ignored` across 48 suites).

- **Scope:** Lane `L-tools` (`samples/pbr-showcase`, `samples/souls-sandbox`).
- **Deliverables:**
  - **`samples/pbr-showcase`:** Isolated material, lighting, CSM, volumetric, bloom, and LUT showcase exercising `pp-rhi` + `pp-render` + `pp-cook` output.
  - **`samples/souls-sandbox`:** Isolated 3rd-person action RPG combat sandbox exercising `pp-ecs`, `pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`, `pp-script` (Luau AI/combat hooks), `pp-world` streaming, and deterministic 60 Hz replay.
- **Exit Gates:**
  - Zero game-specific logic (currency, waves, fixed character lore, combat state machines) exists anywhere under `crates/pp-*`.
  - No crate in Rings 0-4 depends on `samples/*`.
  - Both samples run headless smoke tests in CI using null/mock RHI & audio backends with deterministic replay hash checks.
  - All performance observations committed to public docs include reproducible hardware, commit SHA, scene, and benchmark command receipts (zero unbacked FPS or parity claims).

### M6 — Hardening, C-ABI Conformance, Docs & Release Gate (Level A2) [DONE — headless; Level A2 release actions pending]

- **Evidence:** PR #8 (`2e01032`) merged C-ABI conformance suites, hardening fixes, OSS docs, and M6 evidence receipt (see [[evidence:playpilot/20261229231000]]).
  - Human-facing English documentation added under `docs/` (`getting-started.md`, `architecture.md`, `scripting-luau.md`, `asset-cooking.md`, `contributing.md`); `README.md` updated to reflect implemented headless-verified crates and honest pending scope.
  - C-ABI conformance suites (`pp-rhi`, `pp-physics`, `pp-nav` — 9 new tests), 5 verifier polish fixes (`pp-nav`, `pp-io`, `pp-render`, `pp-editor`), and `cargo metadata` license audit (96 default / 228 `--all-features`, 0 SPDX failures) verified cleanly (`197 passed, 0 failed, 0 ignored` across 51 suites).
  - Evidence recorded in [`.spec/evidence/20261229231000-m6-engine-verification/index.evidence.md`](../evidence/20261229231000-m6-engine-verification/index.evidence.md).
- **Remaining before release sign-off:**
  - Cross-platform Linux/macOS CI matrix receipts (blocked until owner enables CI runners).
  - Live windowed GPU (`wgpu-backend`) and hardware audio verification.
  - Native C/C++ plug-in binary swap proof against the C-ABI vtables.
  - Owner **Level A2** actions: branch protection/ruleset lock, CI runner configuration, `v0.1.0` tag, crate publication, and `private` -> `public` visibility flip.

- **Scope:** Whole workspace + `docs/` + release packaging.
- **Deliverables:**
  - Complete API rustdoc coverage across all public crates, architecture guide, contributor onboarding guide, and security/threat-model review (`SECURITY.md`).
  - Documented and tested swap proof of at least one optional C-ABI middleware backend behind its existing trait seam without modifying Ring 3-4 crates.
  - Cross-platform build/test matrix receipt (Windows MSVC + Linux GCC/Clang; macOS Metal where hardware is available).
  - Reproducible release artifact manifest, SBOM, and clean-room IP/license audit (`LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE`, `deny.toml`).
- **Exit Gates:**
  - Zero known Severity High/Critical bugs or security advisories open; `cargo deny check` and `specfold guard` exit 0.
  - Zero legacy code paths, zero dead feature flags, zero compiler or Clippy warnings (`-D warnings`).
  - Full workspace `cargo test --workspace` exits 0 headlessly; sample replay hashes match across clean runs.
  - **Level A2 Owner Gate:** Repository visibility change (private -> public), branch protection/ruleset lock, CI runner configuration, semantic version tag (`v0.1.0` / `v1.0.0`), and crate publication are executed **only** after explicit repository owner approval.

## Phase 2 Milestones (M7-M9: Live Native GPU, Audio, Overlay & Playable AAA Demo)

### M7 — Live GPU Renderer, `WgpuRhiBackend`, Humanoid Pose & Procedural Spatial Audio [DONE]

- **Evidence:** PR #9 (`beb9340`) merged live `WgpuRhiBackend`, `ProceduralSynth` / `cpal` audio, 14-segment `evaluate_humanoid_pose`, and `GpuSceneRenderer` with 7 WGSL shaders (`debug_lines.wgsl`, `foliage.wgsl`, `particles.wgsl`, `pbr_scene.wgsl`, `post_bloom_aces.wgsl`, `shadow.wgsl`, `sky.wgsl`). See [[evidence:playpilot/20261229235000]].
- **Scope:** `pp-rhi` (`wgpu-backend`), `pp-audio` (`synth` + `native-audio`), `pp-anim` (`pose`), `pp-render` (`mesh` + WGSL shaders + `gpu-renderer`), `samples/pbr-showcase` (`native-demo` `--render-screenshot`).
- **Exit Gates:**
  - Zero `unsafe` (`#![forbid(unsafe_code)]` preserved across all 17 crates).
  - `WgpuRhiBackend::new_headless()` passes buffer/texture/shader lifecycle tests (`wgpu_backend_tests`, +1).
  - `GpuSceneRenderer` passes opt-in GPU test (`gpu_renderer_tests`, +1).
  - `ProceduralSynth` produces bounded finite stereo PCM for all SFX kinds and tension ramp `0.0 -> 1.0`.
  - `evaluate_humanoid_pose` produces valid finite 14-segment transforms with IK grounding and clear windup/active/recovery arcs.
  - Recursive SPDX audit passes `deny.toml` (`391` packages with `--all-features`, `0` disallowed).

### M8 — Playable AAA Demo: *PlayPilot: Ashen Gate* [DONE]

- **Evidence:** PR #10 (`3797de1`) merged `pp-io` `windowed` (`window_input_tests`, +5), `pp-editor` `egui-overlay`, and the playable *PlayPilot: Ashen Gate* native 3D demo in `samples/souls-sandbox` (`native-demo`). See [[evidence:playpilot/20261229235000]].
- **Scope:** `pp-io` (`windowed`), `pp-editor` (`egui-overlay`), `samples/souls-sandbox` (`native-demo` interactive 1280x720 game + `--render-screenshot --shot overview|boss|phase2`).
- **Exit Gates:**
  - Existing `--headless-sim-smoke` remains deterministic and bit-identical (`digest=0x8d7bc50f71b5858c`, `pak_crc=0x40ce0a8b`, `leaks=0`).
  - Live world features Site of Grace, gothic ruins, `13,829` wind/interactor grass blades, Golden World Tree, patrolling sentinels, Fog Gate, multi-phase delayed-attack boss driven by hot-reloadable Luau (`F2`), bloodstain replay, and dark-fantasy HUD + `F1` Studio Overlay.
  - Offscreen RTX 2070 SUPER screenshots (`overview`, `boss`, `phase2`) rendered at `1280x720` via Vulkan (`wgpu 30.0.1`).

### M9 — Art-Direction Polish, GPU Benchmark Receipt & Docs Closeout [DONE]

- **Evidence:** PR #11 (`44c1e1c`); full receipt recorded in [`.spec/evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md`](../evidence/20261229235000-m9-gpu-demo-verification/index.evidence.md).
- **Verified metrics (Windows MSVC `rustc 1.99.0`, NVIDIA GeForce RTX 2070 SUPER / `Vulkan`):**
  - Default `cargo test --workspace`: `201 passed, 0 failed, 0 ignored` (54 suites); opt-in hardware tests (`wgpu-backend` +1, `gpu-renderer` +1, `windowed` +5) -> **`208` unique tests passing**.
  - `cargo doc --workspace --no-deps`, `cargo clippy --workspace --all-targets -- -D warnings`, and `--all-features -- -D warnings`: all exit `0`.
  - Offscreen `1280x720` `--release` renders: `m9_overview.png` (`blades=13829 draws=145 particles=180 render_ms=13.56 luma_avg=67.8`), `m9_boss.png` (`blades=13829 draws=146 particles=148 render_ms=12.50 luma_avg=90.0`), `m9_phase2.png` (`blades=13829 draws=147 particles=270 render_ms=13.98 luma_avg=62.7`).
  - `--bench-frames 60 --shot boss` (3 warmup + 60 timed frames w/ `egui` HUD): `min_ms=4.94 avg_ms=6.18 p95_ms=7.90 max_ms=10.43 equiv_fps=161.8`.
  - Recursive SPDX license audit (`cargo metadata --format-version 1 --locked --all-features` vs `deny.toml`): `391` packages (`17` ws + `374` ext), `0` disallowed, `0` missing, `0` non-`crates.io`, `0` external wildcards (`cargo-deny` advisory DB check pending local install/CI).
- **Pending items:** Human owner interactive live-window playtest confirmation, Linux/macOS CI matrix, native C/C++ plug-in DLL swap proof, and Level A2 release actions (`v0.1.0` tag, `crates.io` publish, `Public` visibility flip).

### M10 — Optimized WebGPU + WASM Target (`wasm32-unknown-unknown`) & Browser Demo [DONE]

- **Evidence:** PR #12 (`32a7d72`); full receipt recorded in [`.spec/evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md`](../evidence/20261230005000-m10-webgpu-wasm-verification/index.evidence.md).
- **Scope:** `[profile.wasm-release]` + SIMD128, `pp-jobs` inline WASM fallback, `pp-assets` in-memory WASM guard, `pp-script` pure-Rust `wasm_vm` fallback (`--no-default-features`), `pp-audio` `web-audio` Web Audio API scheduler, `pp-rhi`/`pp-render` `webgpu` + async `<canvas>` startup, `pp-editor` `egui-overlay-web` (`web-time`), `samples/souls-sandbox` `web-demo` (`cdylib`, `localStorage` saves, 6,500-blade web preset, `web/index.html`, `web/build-wasm.ps1`).
- **Verified metrics (Windows MSVC `rustc 1.99.0`, `wasm32-unknown-unknown` SIMD128, `wasm-bindgen 0.2.130`, Chromium WebView WebGPU):**
  - Bundle sizes (zero `.wasm` committed to git): `souls_sandbox_bg.wasm` `6,041,384 bytes` (`5.76 MiB`) raw / `1,847,910 bytes` (`1.76 MiB`) gzip-9; `souls_sandbox.js` `103,799 bytes`. Binaryen `wasm-opt 117` crashed on Rust 1.99 SIMD128 (`Precompute.cpp:838`), so `build-wasm.ps1` gracefully retains fat-LTO LLVM `wasm-release` output and suggests Binaryen `>= 119`.
  - Live browser check (`http://127.0.0.1:8088/`, then stopped): live 3D *PlayPilot: Ashen Gate* on `#playpilot-canvas` (`1280x800`), `#error-banner` hidden, `#status` cleared after init, `0` console errors, `0` failed network requests (`GET /`, `/pkg/souls_sandbox.js`, `/pkg/souls_sandbox_bg.wasm` all HTTP `200`), zero COOP/COEP headers required.
  - `cargo clippy -p souls-sandbox --target wasm32-unknown-unknown --lib --no-default-features --features web-demo -- -D warnings` and `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
  - `cargo test --workspace` + `pp-script --no-default-features`: `205 passed, 0 failed, 0 ignored` (59 suites; **`212`** unique tests with opt-in native hardware suites).
  - `pbr-showcase --headless-smoke`: exit `0` (`leaks=0`); `souls-sandbox --headless-sim-smoke`: exit `0` (`digest=0x8d7bc50f71b5858c`, `leaks=0`).
  - Recursive SPDX license audit (`--all-features` vs `deny.toml`): `392` packages (`17` ws + `375` ext), `0` disallowed, `0` missing, `0` non-`crates.io`, `0` external wildcards (only new dep: `console_error_panic_hook 0.1.7`).
- **Pending items:** Cross-browser Safari/Firefox WebGPU QA, human interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt` pass, Linux/macOS CI matrix, `cargo-deny` advisory DB check, native C/C++ plug-in DLL swap proof, and Level A2 actions (`v0.1.0` tag, `crates.io` publish, `Public` flip).

## Phase 3 Milestones (M11-M14: AAA Pipeline, Fidelity, Deep Gameplay, 3D Editor & WASM Sync)

### M11 — Real Asset Pipeline (`PPMH`/`PPTX`, glTF 2.0 Cooker, 512x512 PBR Atlas & GPU Skinning) [DONE — PR #15 awaiting `ci / run`]

- **Evidence:** PR #15 (`8965a93`); summary in [[evidence:playpilot/20261230020000]].
- **Scope:** `pp-assets` (`mesh_codec`, `tex_codec`, `generate_rgba8_mipmaps`), `tools/pp-cook` (`gltf 1.4.1` `.glb`/`.gltf` & `.png` cooking), `pp-render` (6-layer `512x512` tileable PBR texture arrays, `SkinnedMeshData`, `build_skinned_humanoid_mesh`, `vs_skinned` + bone storage buffer).
- **Exit Gates:** Round-trip & corruption tests on `PPMH`/`PPTX` (`pp-assets` 36/36); deterministic `.glb` + `.png` -> `.pppak` cook test (`pp-cook` 9/9); GPU-skinned + textured render test & `pbr-showcase` screenshot; zero SPDX violations (`398` pkgs).

### M12 — Next-Gen Rendering Fidelity (Triplanar Normal Maps, SSAO, Volumetric God-Rays & Slash Ribbons) [DONE — PR #16 awaiting `ci / run`]

- **Evidence:** PR #16 (`c86375d`); summary in [[evidence:playpilot/20261230020000]].
- **Scope:** `pp-render` (world-space triplanar rock strata, depth prepass -> half-res SSAO + bilateral blur, animated twilight clouds + crepuscular god-rays, curved HDR weapon slash ribbons), `pp-editor` (generic toggle/sliders), `samples/souls-sandbox` (GPU-skinned knights/boss, textured world, live slash ribbons).
- **Exit Gates:** Visual inspection of `m12_{overview,boss,phase2}.png`; RTX 2070 SUPER `1280x720` `--release` 60-frame avg `5.63 ms/frame` (`177.7 equiv FPS`).

### M13 — Deep Gameplay, Real `Rapier3D` + `NavMesh3D`, 3-Zone Open World & `F1` 3D Scene Editor [DONE — PR #16 awaiting `ci / run`]

- **Evidence:** PR #16 (`13b5d76`); summary in [[evidence:playpilot/20261230020000]].
- **Scope:** `pp-editor` (`screen_to_world_ray`, `ray_aabb_intersect`, inspector transform/undo/redo/blueprint UI), `samples/souls-sandbox` (`RapierPhysicsBackend`, `NavMesh3D`/`NavCrowd` routing, 3-zone world w/ *Pale Bridge Captain* & Golden Seed chest, 3 swappable weapons `[1]/[2]/[3]`, FP skills `[F]`, critical riposte, live `F1` 3D picking & `Ctrl+Z`/`Y` undo/redo, `--shot editor`).
- **Exit Gates:** Visual inspection of `m13_{overview,boss,phase2,editor}.png`; bit-identical `--headless-sim-smoke`; RTX 2070 SUPER 60-frame avg `5.68 ms/frame` (`176.1 equiv FPS`).

### M14 — C-ABI Plug-In Proof, Zero-Warning MSVC, Full WebGPU/WASM Sync & Evidence Closeout [DONE — PR #16 awaiting `ci / run`]

- **Evidence:** [`.spec/evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md`](../evidence/20261230020000-m14-phase3-aaa-verification/index.evidence.md).
- **Scope:** Rename lib `souls_sandbox_core` (zero MSVC PDB collision warnings), pure-safe `extern "C"` vtable plug-in conformance tests (`pp-physics`, `pp-nav`), visual/UI/WGSL polish (including `textureSampleGrad` Tint uniformity fix and bounded `egui::Panel::right` slider width), full M11-M13 sync to `wasm32-unknown-unknown` WebGPU + live Chromium check, evidence bundle & docs update.
- **Exit Gates:** 0 Cargo/compiler warnings on Windows MSVC; RTX 2070 SUPER 60-frame avg `5.53 ms/frame` (`180.9 equiv FPS`); live Chromium WebGPU render (`0` console errors, `0` failed requests, `F1` Studio docked with zero overlap).

## Phase 4 Milestones (M15-M16: CC0 `gitlink` Assets & GitHub Pages WebGPU Portal)

### M15 — CC0 Ultra-High-Res PBR & Rigging `gitlink` Pipeline [DONE]

- **Evidence:** [`.spec/evidence/20261230030000-m15-cc0-gitlink-verification/index.evidence.md`](../evidence/20261230030000-m15-cc0-gitlink-verification/index.evidence.md).
- **Scope:** `third_party/` pinned `CC0-1.0` Git submodules (`gitlink` mode `160000`), `third_party/cc0-manifest.toml`, `scripts/init-cc0-assets.{ps1,sh}`, `pp-assets` (`PPSK` v1 skeleton + `PPAN` v1 animation codecs + `evaluate_skin_matrices`), `tools/pp-cook` (`cook_gltf_file` sandboxed external URIs, embedded GLB images, skins, animations, `cc0_gitlink_tests.rs`), `pp-render` (arbitrary-bone `upload_skinned_mesh_with_bones`), `samples/pbr-showcase` (`--render-cc0-test` RTX 2070 SUPER proof).
- **Exit Gates:** Only mode `160000` gitlinks under `third_party/`; strict CC0 allowlist blocking non-CC0 assets; deterministic cook & finite bone evaluation across all 7 CC0 targets (`21.25s`); visually inspected `FlightHelmet` (`94,722` tris, `8.53 ms`) and 22-joint animated `blocky_03_knight.glb` (`3.19 ms`) renders.

### M16 — GitHub Pages (`jekyll-theme-modootoday`) Live WebGPU Demo & Editor [DONE]

- **Evidence:** [`.spec/evidence/20261230040000-m16-github-pages-webgpu-verification/index.evidence.md`](../evidence/20261230040000-m16-github-pages-webgpu-verification/index.evidence.md).
- **Scope:** `?mode=editor` URL query launch mode in `samples/souls-sandbox` (`web_runner`), `site/` built with `modootoday/jekyll-theme-modootoday` (`~> 2.16`, `preset: studio`, pure GFM Markdown pages, embedded WebGPU Demo & 3D Studio Editor iframe views, standalone `site/demo/player.html`), `.github/workflows/pages.yml` (`build-wasm` -> `build-pages` w/ `modootoday-check` -> `deploy-pages`), GitHub Pages enabled (`build_type: workflow`).
- **Exit Gates:** Live Chromium WebGPU verification of `?mode=demo` and `?mode=editor` (`0` console errors, `0` failed requests, `PLAYPILOT STUDIO` auto-opens cleanly); `specfold check/guard`, `cargo fmt`, `clippy` (host + `wasm32`), and `cargo test --workspace` green; live Pages deploy verified on `https://modootoday.github.io/playpilot/`.

## Milestone Dependency Flow

- `M0` -> `M1` -> `M2` -> `M3` -> `M4` -> `M5` -> `M6` -> `M7` -> `M8` -> `M9` -> `M10` -> `M11` -> `M12` -> `M13` -> `M14` -> `M15` -> `M16`.
- Tier B parallel lanes may overlap strictly across disjoint Ownership Lanes inside a milestone (for example `L-render`, `L-sim`, and `L-script` during `M2`) while keeping open PRs <= 3 and serializing Hot Files through the Integrator.

## Verification

Manual:

1. `specfold check` exits 0 (0 errors) and `specfold guard` exits 0 (0 errors, 0 warnings).
2. `git log` / PR history confirms Spec-first ordering and English-only LF formatting.
3. Each milestone PR records exact command outputs and leaves planned items clearly separated from implemented crates in `README.md` and `crate-architecture.sot.md`.
