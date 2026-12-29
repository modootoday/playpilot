---
id: evidence:playpilot/20261229231000
title: M6 Engine Hardening, C-ABI Conformance, and Verification Evidence
status: active
created: 2026-12-29T14:15:00Z
updated: 2026-12-29T14:15:00Z
owners: [playpilot]
tags: [evidence, m6, verification, c-abi, license, headless]
rel:
  depends_on:
    - plan:playpilot/20261229220000
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - adr:playpilot/20261229213500
---

# M6 Engine Hardening, C-ABI Conformance, and Verification Evidence

Verification receipt recorded on branch `agy/feat/m6-hardening-and-oss-docs` (base commit `eba1830`, PR #7 merge of M5) on a **headless Windows MSVC host** (`rustc 1.99.0 (b940084d7 2026-09-28)`, `cargo 1.99.0 (5f94df478 2026-08-27)`).

> **Scope honesty:** All build, test, doc, feature-check, and smoke results below ran **headlessly on a single Windows MSVC host** using `NullRhiBackend`, `NullAudioBackend`, `BuiltinPhysicsWorld`, and `HeadlessPlatformHal`. No live windowed GPU rendering, hardware audio output, Linux/macOS CI execution, native C/C++ dynamic library swap, FPS measurement, or benchmark claim is made by this document.

## 1. Workspace Members (17 Total)

All 17 workspace members declare `#![forbid(unsafe_code)]` at their crate root (`src/lib.rs` and/or `src/main.rs`) and use dual licensing `MIT OR Apache-2.0`.

| # | Package | Path | Role |
|---|---------|------|------|
| 1 | `pp-base` | `crates/pp-base` | Math (`f64`/`f32`), generational handles, arenas, RNG, FNV-1a, diagnostics |
| 2 | `pp-jobs` | `crates/pp-jobs` | Work-stealing job system and async I/O pool |
| 3 | `pp-ecs` | `crates/pp-ecs` | Archetype ECS and parallel scheduler |
| 4 | `pp-assets` | `crates/pp-assets` | `AssetId` registry, `.pppak` (`PPAK` v1) and `.ppfh` (`PPHF` v1) codecs, LRU budget, streaming |
| 5 | `pp-rhi` | `crates/pp-rhi` | Low-level GPU RHI, `RhiCAbiVTable`, `NullRhiBackend`, optional `wgpu-backend` |
| 6 | `pp-physics` | `crates/pp-physics` | Physics `PhysicsCAbiVTable`, `BuiltinPhysicsWorld`, optional `rapier-backend` |
| 7 | `pp-nav` | `crates/pp-nav` | 3D NavMesh, A* + SSFA funnel, `NavCrowd`, `NavCAbiVTable` |
| 8 | `pp-anim` | `crates/pp-anim` | AnimGraph, Root Motion, 2-Bone/FABRIK IK, secondary spring bones |
| 9 | `pp-audio` | `crates/pp-audio` | Multi-bus spatial DSP mixer, reverb zones, `NullAudioBackend` |
| 10 | `pp-script` | `crates/pp-script` | Sandboxed Luau VM (`2 ms` tick / `16 MiB` heap / 3-error quarantine / hot reload) |
| 11 | `pp-io` | `crates/pp-io` | Input action maps, buffering, haptics, `HeadlessPlatformHal` |
| 12 | `pp-render` | `crates/pp-render` | DAG Render Graph, PBR, CSM, volumetrics, bloom/LUT, shader hot reload |
| 13 | `pp-world` | `crates/pp-world` | 3-ring streaming, `f64` floating origin, terrain sculpt/undo, foliage, saves, async traces |
| 14 | `pp-editor` | `crates/pp-editor` | Editor session, undo/redo, scene blueprints, inspectors, hot-reload monitor |
| 15 | `pp-cook` | `tools/pp-cook` | Offline deterministic asset cooker (`.pppak` / `.ppfh`) |
| 16 | `pbr-showcase` | `samples/pbr-showcase` | Headless render graph, PBR, shader hot-reload, IO, and editor smoke sandbox |
| 17 | `souls-sandbox` | `samples/souls-sandbox` | Full 14-crate + `pp-cook` deterministic 60 Hz integration sandbox |

## 2. Verification Command Matrix (Headless Windows MSVC)

All commands executed from `D:\workspace\@modootoday\playpilot` on the integrated M6 tree.

| Command | Exit Code | Exact Summary / Output |
|---------|-----------|------------------------|
| `cargo fmt --all -- --check` | `0` | Formatting clean across all 17 workspace members. |
| `cargo clippy --workspace --all-targets -- -D warnings` | `0` | Zero warnings across all workspace targets. |
| `cargo test --workspace` | `0` | **`197 passed; 0 failed; 0 ignored`** across **`51` suites** (unit, integration, property, conformance, and doctest suites). |
| `cargo doc --workspace --no-deps` | `0` | Generated rustdoc for `pbr_showcase` and all 16 sibling workspace crates with zero errors. |
| `cargo check -p pp-rhi --features wgpu-backend` | `0` | Optional `wgpu-backend` (`wgpu 30.0.1`) compiles cleanly (adapter execution not tested on GPU hardware). |
| `cargo check -p pp-physics --features rapier-backend` | `0` | Optional `rapier-backend` (`rapier3d 0.22.0`) compiles cleanly. |
| `cargo run -p pbr-showcase -- --headless-smoke` | `0` | `pbr-showcase headless smoke ok: frames=3 passes=9 barriers=15 aliased_bytes=133511184 saved_bytes=13478400 shader_asset=101523478771238069322182629389072692382 hot_reload_ok=1 hot_reload_err=1 bindings=19 platform_ready=true entity_selected=false leaks=0` |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` (run 1) | `0` | `souls-sandbox headless-sim-smoke ok: ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0` |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` (run 2) | `0` | Identical output line to run 1 (`digest=0x8d7bc50f71b5858c`, `pak_crc=0x40ce0a8b`, `leaks=0`). Bit-identical across independent runs. |

### Non-Zero Test Suite Breakdown

| Suite | Passed |
|-------|--------|
| `pbr-showcase` (`src/main.rs`) | 1 |
| `pp-anim` (`tests/anim_tests.rs`) | 11 |
| `pp-assets` (`src/lib.rs`) | 26 |
| `pp-audio` (`tests/audio_tests.rs`) | 6 |
| `pp-base` (`src/lib.rs`) | 28 |
| `pp-cook` (`tests/cook_tests.rs`) | 6 |
| `pp-ecs` (`tests/ecs_tests.rs`) | 9 |
| `pp-editor` (`tests/editor_tests.rs`) | 9 |
| `pp-io` (`tests/io_tests.rs`) | 8 |
| `pp-jobs` (`src/lib.rs`) | 16 |
| `pp-nav` (`tests/c_abi_conformance.rs`) | 3 |
| `pp-nav` (`tests/nav_tests.rs`) | 8 |
| `pp-physics` (`tests/c_abi_conformance.rs`) | 3 |
| `pp-physics` (`tests/physics_tests.rs`) | 12 |
| `pp-render` (`tests/render_tests.rs`) | 11 |
| `pp-rhi` (`tests/c_abi_conformance.rs`) | 3 |
| `pp-rhi` (`tests/rhi_tests.rs`) | 8 |
| `pp-script` (`tests/script_tests.rs`) | 9 |
| `pp-world` (`tests/world_tests.rs`) | 15 |
| `souls-sandbox` (`tests/sandbox_tests.rs`) | 5 |
| **Total** (plus 31 zero-test lib/doctest suites = 51 total) | **197** |

## 3. C-ABI Conformance Suites and Polish Fixes

Added 3 dedicated C-ABI conformance test suites (`#![forbid(unsafe_code)]`, 9 new tests total):

- **`crates/pp-rhi/tests/c_abi_conformance.rs` (3 tests):**
  - `rhi_repr_c_descriptors_have_zero_implicit_padding`
  - `rhi_vtable_header_alignment_and_rejection_invariants`
  - `rhi_backends_are_swappable_via_trait_object`
- **`crates/pp-physics/tests/c_abi_conformance.rs` (3 tests):**
  - `physics_repr_c_descriptors_have_zero_implicit_padding`
  - `physics_vtable_header_alignment_and_rejection_invariants`
  - `physics_backends_are_swappable_via_trait_object`
- **`crates/pp-nav/tests/c_abi_conformance.rs` (3 tests):**
  - `nav_repr_c_descriptors_have_zero_implicit_padding`
  - `nav_vtable_header_alignment_and_unsafe_extern_c_signature_match`
  - `nav_backends_are_swappable_via_trait_object`

Note: These tests verify struct layout, zero implicit padding, header/version/alignment invariants, signature safety (`unsafe extern "C" fn`), and Rust trait-object backend swappability. They do **not** replace loading a compiled native C/C++ shared library (`.dll`/`.so`) across the C-ABI boundary.

Targeted hardening fixes included alongside the conformance suites:

- `crates/pp-nav/src/abi.rs`: aligned `NavPolyCountFn`, `NavFindNearestPolyFn`, `NavSampleHeightFn`, and `NavFindPathFn` to `unsafe extern "C" fn(...)` matching `pp-rhi` and `pp-physics`.
- `crates/pp-io/src/platform.rs`: tightened `validate_cloud_slot` to reject `:` and `.` in addition to path separators (`/` and `\`).
- `crates/pp-render/src/csm.rs`: validated `config.max_far / config.near` for finiteness.
- `crates/pp-render/src/post.rs`: updated `aces_tonemap_scalar` so `+inf` (and overflowing finite ratios) return `1.0` instead of `0.0`, while keeping `NaN`, `-inf`, and negative inputs at `0.0`.
- `crates/pp-editor/src/scene.rs`: added `#[serde(deny_unknown_fields)]` on `SceneEntityEntry` and `SceneBlueprint`.

## 4. Static Safety, Hygiene, and Encoding Audit

- `#![forbid(unsafe_code)]`: present in **17 / 17** workspace crate roots (`missing = []`).
- `unsafe { ... }` blocks across all workspace `.rs` files: **`0`**.
- `unsafe fn` / `unsafe impl` / `unsafe trait` definitions across all workspace `.rs` files: **`0`**.
- `unsafe extern "C" fn` type signatures (FFI ABI contracts only, no unsafe bodies): **`30`** across `crates/pp-nav/src/abi.rs` (4), `crates/pp-physics/src/abi.rs` (12), and `crates/pp-rhi/src/abi.rs` (14).
- `#[allow(...)]` / `#![allow(...)]` attributes across all workspace `.rs` files: **`0`**.
- Hangul characters across tracked files: **`0`**.
- CRLF line endings across M6 changed/added files: **`0`** (all LF).
- `specfold guard`: `0 error(s), 0 warning(s)` across all 8 guards (`ai-entry-size`, `ai-doc-size`, `hangul-ban`, `secrets-and-credentials`, `secret-file-patterns`, `local-tier`, `lf-line-endings`, `binary-asset-quarantine`).
- Note: On Windows with `core.autocrlf = true`, pre-existing `.agents/`, `.claude/`, and `.gitattributes` working-tree copies contain CRLF from checkout while committed git blobs pass `lf-line-endings` cleanly.

## 5. License and Supply-Chain Audit (`cargo metadata`)

Audited via `cargo metadata --format-version 1 --locked` against the permissive allowlist in `deny.toml` (`Apache-2.0`, `MIT`, `BSD-*`, `ISC`, `Unicode-3.0`, `Zlib`, `0BSD`, `Unlicense`, `CC0-1.0`, `BSL-1.0`, `CDLA-Permissive-2.0`).

| Graph | Total Packages | Workspace | External | Missing License | Non-crates.io Source | External Wildcard Versions | SPDX Policy Failures |
|-------|----------------|-----------|----------|-----------------|----------------------|----------------------------|----------------------|
| Default | **96** | 17 | 79 | 0 | 0 | 0 | 0 |
| `--all-features` | **228** | 17 | 211 | 0 | 0 | 0 | 0 |

- **Workspace license check:** All 17 workspace crates declare `MIT OR Apache-2.0`.
- **Dual-licensed edge note:** `r-efi 7.2.0` carries `MIT OR Apache-2.0 OR LGPL-2.1-or-later`; it satisfies `deny.toml` permissively via the `MIT` or `Apache-2.0` branches (no copyleft election required).
- **Tooling caveat:** `cargo-deny` is **not installed** in the local Windows environment (`CARGO_DENY=NOT_INSTALLED`). This audit was performed directly from `cargo metadata --format-version 1 --locked`; advisory/yanked database checks via `cargo deny check` must be executed once `cargo-deny` is available or CI runners are enabled.

## 6. Pending External and Owner-Only (`Level A2`) Items

The following items remain **unverified or pending** and must not be claimed as complete:

1. **GitHub Actions hosted CI budget / `CI_RUNNER_LABEL`:** Hosted runner jobs remain blocked by the organization Actions budget; `CI_RUNNER_LABEL` is owner-controlled (`A2`). Cross-platform Linux/macOS CI matrix receipts are pending.
2. **Real GPU / windowed rendering hardware receipt:** Windowed presentation and `wgpu-backend` adapter execution on live GPU hardware have not been executed.
3. **Hardware audio device receipt:** Real audio output device playback and latency validation have not been executed (`NullAudioBackend` only).
4. **Native C/C++ plug-in swap receipt:** Dynamic loading of a compiled C/C++ backend (`Vulkan`/`DX12`, `Jolt`, `Recast/Detour`) across the C-ABI vtables has not yet been executed.
5. **Release tag and visibility flip (`Level A2`):** Creating/pushing the `v0.1.0` tag, branch protection/ruleset locks, crate publication, and flipping repository visibility from `private` to `public` require explicit repository owner action.
6. **Local `cargo-deny` advisory check:** Install `cargo-deny` or enable CI runners to execute full RustSec advisory and yanked-crate verification.
