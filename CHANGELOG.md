# Changelog

All notable changes to **PlayPilot** are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) under the governance of [`.spec/sot/release-and-versioning.sot.md`](.spec/sot/release-and-versioning.sot.md).

## [Unreleased]

## [0.1.0-rc.1] - 2026-12-30

Pre-release candidate (`Pre-release = true`; workspace crates remain `publish = false` pending post-soak owner `A2` approval).

### Added
- **S1 — Kernel, Job Graph & ECS Scale (`#27`):**
  - Hardened `pp-base` generational handles (`Handle::{NULL,is_null,to_raw,from_raw}`, `SlotMap` churn/disjoint APIs), `FrameArena` high-water-mark/marker APIs, `Pool` introspection, and `SeededRng` jump/fork/snapshot serialization.
  - Added non-blocking `try_lock()` work-stealing `JobSystem` with `JobMetrics` and Kahn-validated `JobGraph` DAG execution (`#![forbid(unsafe_code)]`, native + `wasm32`) in `pp-jobs`.
  - Scaled `pp-ecs` archetype storage with batch triple spawns, chunked mut queries, `query_changed`/`query_without`, and archetype-direct `propagate_transforms` verified at 100k–250k entities.
- **S2 — Versioned C-ABI Plug-In Seams & Core Systems (`#30`):**
  - Locked and validated C-ABI vtables in `pp-rhi` (`RhiLeakReport`, lifetime allocation tracking), `pp-physics` (`PhysicsLeakReport`, deterministic replay), `pp-nav/src/abi.rs` (descriptor/param validation), `pp-audio` (`AUDIO_C_ABI_VERSION`, Doppler/occlusion/one-pole stereo DSP on native + Web Audio), and `pp-io` (`PLATFORM_C_ABI_VERSION`, swap/exclusive rebinding, `HapticMixer`).
- **S3 — Sandboxed Luau Gameplay Runtime (`#31`):**
  - Added `ScriptStats`, `PLAYPILOT_HOST_TYPES_LUAU` (`--!strict`), bounded world flags (`DEFAULT_MAX_WORLD_FLAGS = 4096`), entity spawn/despawn, lock-safe raycasts, anim triggers, audio cues, and camera command bridges with exact API parity between native Luau VM and `wasm_vm`.
- **S4 — AI-Native Game Creation Studio Core (`#33`):**
  - Added `crates/pp-editor/src/studio.rs` with draft 2020-12 JSON schemas (`PROJECT_MANIFEST_JSON_SCHEMA`, `AI_STUDIO_COMMAND_JSON_SCHEMA`), `ProjectManifest`, `StudioDocument`, tagged `AiStudioCommand` bus, bounded `StudioTransactionHistory`, atomic clone-based rollback, undo/redo, ECS sync, and `wasm32`-safe headless playtest evaluation.
  - Added `run_playtest_telemetry_harness()` and `--playtest-telemetry` CLI output in `samples/souls-sandbox` without changing deterministic `run_headless_sandbox()` digest (`0x8d7bc50f71b5858c`).
- **Cross-Provider Integration (`pp-assets`, `pp-cook`, `pp-world`, `pp-nav`, `pp-render`, `pp-anim`, `pbr-showcase`, `site/`):**
  - Bounded streaming churn and hardened codec allocations in `pp-assets` (`#26`).
  - Bounded glTF file reads and hashed source dependencies in `tools/pp-cook` (`#28`).
  - Baked thermal erosion and bounded streaming/replay buffers in `pp-world` (`#32`).
  - Added continuous terrain LOD quadtree patch selection with shared edge morphs (`cdlod_patches`) in `pp-world` (`#34`).
  - Added obstacle carving and reciprocal layered crowd velocity constraints in `pp-nav` (`#36`).
  - Upgraded `pp-render` (multi-scatter GGX, fitted CSM, ground-truth style AO, shared WGSL modules, memory-aware render graph scheduling, volumetric clouds, bloom pyramid, LUT grading, FXAA, per-mesh texture sets), `pp-anim` (`PoseInertializer`, `FootLocker`, stance/swing gait, parent-space blending, gusting cloth), `samples/pbr-showcase`, and twilight CSS in `site/assets/css/playpilot.css` (`#37`).
- **Supply-Chain & Release Governance:**
  - Enabled full `cargo deny check` (including RustSec `advisories` alongside `licenses`, `bans`, `sources`) in `.github/workflows/ci.yml`.
  - Bumped lockstep `[workspace.package] version` to `0.1.0-rc.1` (`publish = false` across all 17 crates).
  - Configured custom domain `playpilot.io` (`#29`) and verified live WebGPU + WASM deployments (`pages.yml`).
  - Recorded reproducible evidence receipts for S1–S6 and `v0.1.0-rc.1` under `.spec/evidence/`.

### Changed
- Boxed `DemoPhysics::Builtin(Box<BuiltinPhysicsWorld>)` in `samples/souls-sandbox/src/game/systems.rs` to satisfy `clippy::large_enum_variant` under `--features native-demo`.
- Added `pp-anim` workspace dependency to `samples/pbr-showcase/Cargo.toml`.

### Fixed
- Resolved a 1-ULP `serde_json` `f64` round-trip test mismatch on Linux CI in `studio_tests` and `sandbox_tests` (`#33`).
- Renamed procedural cloud noise layer seeds in `crates/pp-render/src/cloud_noise.rs` to clear CodeQL false-positive alerts (`#37`).

### Known Notes & Remaining `v1.0.0` GA Gates
- All 17 workspace crates remain `publish = false` until post-soak owner approval.
- Live WebGPU visual check on `https://playpilot.io/editor/` confirmed 60.0 FPS rendering with `0` console errors; note that player damage hit-flash emissive intensity interacts strongly with the new bloom pyramid and may warrant tuning in a follow-up `pp-render`/gameplay polish pass.
- Prior to `v1.0.0` GA: Safari/Firefox WebGPU QA, human owner interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt` pass, Linux/macOS hosted CI matrix, foreign C/C++ DLL plug-in swap proof, and `crates.io` publication in Ring `0 -> 4` topological order.
