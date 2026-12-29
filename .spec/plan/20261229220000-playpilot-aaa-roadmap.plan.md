---
id: plan:playpilot/20261229220000
title: PlayPilot AAA Engine Roadmap (M0-M6)
status: active
created: 2026-12-29T12:55:00Z
updated: 2026-12-29T12:55:00Z
tags: [roadmap, aaa, milestones, governance, ci, architecture]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-intent
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - adr:playpilot/20261229213500
---

# PlayPilot AAA Engine Roadmap (M0-M6)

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

## Current Baseline

- **Scaffold version:** `0.1.0` (Ring 0 `pp-base` implemented; Rings 1-4 planned).
- **Governance:** Specfold 0.7.2 active with 10 SoTs, 1 ADR, 8 mechanical guards, dual licensing (`MIT OR Apache-2.0`), and `.agents/` mirrored to `.claude/`.
- **CI runner status:** Hosted GitHub Actions jobs are currently blocked by the organization Actions budget (`CI runner configuration=ubuntu-latest` is A2 owner-controlled and must not be mutated by agents). Local pre-push gates remain mandatory until hosted or self-hosted runners are enabled by the owner.

## Milestones

### M0 — Governance Lock and Master Roadmap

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

### M1 — Core Kernel and Data Spine (Rings 0-1)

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

### M2 — Swappable Backend Seams (Ring 2)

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

### M3 — Render Graph and Streaming World (Ring 3)

- **Scope:** Lanes `L-render` (`pp-render`), `L-world` (`pp-world`).
- **Deliverables:**
  - **`pp-render`:** Automatic DAG Render Graph (resource lifetime aliasing, barrier scheduling, transient pool), `f32` camera-relative transform upload, PBR Forward+/Deferred pipeline, cascaded shadow maps (CSM), volumetric fog/lighting, GPU compute particles, bloom and color-grading LUT passes.
  - **`pp-world`:** 3-ring world partition streaming, `f64` floating origin rebasing, CDLOD terrain height/mesh streaming, GPU-instanced foliage, persistent world flags and versioned save/load codecs.
- **Exit Gates:**
  - Floating-origin unit tests prove sub-millimeter precision beyond `100 km` from world origin without `f32` camera-relative jitter.
  - Render Graph DAG compiler tests prove cycle rejection, dead-pass culling, barrier ordering, and transient resource reuse headlessly without requiring a live GPU.
  - Streaming soak test loads/unloads cells across 3 rings with bounded VRAM/memory budget and zero handle leaks.
  - Zero duplicate rendering or spatial logic shared across `pp-render` and `pp-world`.

### M4 — Offline Asset Cooker and Studio Editor (Ring 4 Tooling)

- **Scope:** Lane `L-tools` (`tools/pp-cook`, `crates/pp-editor`).
- **Deliverables:**
  - **`tools/pp-cook`:** Deterministic CLI asset cooker converting authoring inputs (`glTF`, textures, manifests) into GUID-indexed zero-copy `.pppak` packages with compressed GPU textures (KTX2/BC7), optimized meshes/meshlets, and pre-baked NavMesh chunks.
  - **`crates/pp-editor`:** Native docking studio editor providing entity hierarchy, transform gizmos, terrain/foliage brushes, hitbox debugger, Render Graph DAG inspector, profiler overlay, and Luau script hot-reload panel.
- **Exit Gates:**
  - Round-trip test cooks fixture assets with `pp-cook`, loads the resulting `.pppak` through `pp-assets`, and confirms byte-identical deterministic cook output across repeated runs.
  - Editor builds cleanly without duplicating core simulation, asset-cooking, or rendering code (composition root only).
  - Editor headless state/command tests (undo/redo, selection, prefab serialization) exit 0 in CI.
  - Zero raw DCC binaries committed; fixture data stays compact under crate-owned `testdata/`.

### M5 — Clean-Room Validation Sandboxes (Ring 4 Samples)

- **Scope:** Lane `L-tools` (`samples/pbr-showcase`, `samples/souls-sandbox`).
- **Deliverables:**
  - **`samples/pbr-showcase`:** Isolated material, lighting, CSM, volumetric, bloom, and LUT showcase exercising `pp-rhi` + `pp-render` + `pp-cook` output.
  - **`samples/souls-sandbox`:** Isolated 3rd-person action RPG combat sandbox exercising `pp-ecs`, `pp-physics`, `pp-nav`, `pp-anim`, `pp-audio`, `pp-script` (Luau AI/combat hooks), `pp-world` streaming, and deterministic 60 Hz replay.
- **Exit Gates:**
  - Zero game-specific logic (currency, waves, fixed character lore, combat state machines) exists anywhere under `crates/pp-*`.
  - No crate in Rings 0-4 depends on `samples/*`.
  - Both samples run headless smoke tests in CI using null/mock RHI & audio backends with deterministic replay hash checks.
  - All performance observations committed to public docs include reproducible hardware, commit SHA, scene, and benchmark command receipts (zero unbacked FPS or parity claims).

### M6 — Hardening, C-ABI Swap Proof, and Open-Source Release Gate (Level A2)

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

## Milestone Dependency Flow

- `M0` (Governance Lock) -> `M1` (Rings 0-1 Spine) -> `M2` (Ring 2 Seams) -> `M3` (Ring 3 Render & World) -> `M4` (Cooker & Editor) -> `M5` (Validation Sandboxes) -> `M6` (Hardening & A2 Release Gate).
- Tier B parallel lanes may overlap strictly across disjoint Ownership Lanes inside a milestone (for example `L-render`, `L-sim`, and `L-script` during `M2`) while keeping open PRs <= 3 and serializing Hot Files through the Integrator.

## Verification

Manual:

1. `specfold check` exits 0 (0 errors) and `specfold guard` exits 0 (0 errors, 0 warnings).
2. `git log` / PR history confirms Spec-first ordering and English-only LF formatting.
3. Each milestone PR records exact command outputs and leaves planned items clearly separated from implemented crates in `README.md` and `crate-architecture.sot.md`.
