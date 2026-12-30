# Changelog

All notable changes to **PlayPilot** are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) under the governance of [`.spec/sot/release-and-versioning.sot.md`](.spec/sot/release-and-versioning.sot.md).

## [Unreleased]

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
- **Cross-Provider Integration (`pp-assets`, `pp-cook`, `pp-world`):**
  - Bounded streaming churn and hardened codec allocations in `pp-assets` (`#26`).
  - Bounded glTF file reads and hashed source dependencies in `tools/pp-cook` (`#28`).
  - Baked thermal erosion and bounded streaming/replay buffers in `pp-world` (`#32`).
  - Added continuous terrain LOD quadtree patch selection with shared edge morphs (`cdlod_patches`) in `pp-world` (`#34`).
- **Live WebGPU Portal (`playpilot.io`):**
  - Configured custom domain `playpilot.io` with root baseurl (`#29`) and verified automated `pages.yml` deployments serving `/`, `/demo/`, and `/editor/` with WebGPU + WASM SIMD128.
- **Evidence & Release Governance:**
  - Recorded reproducible evidence receipts for S1–S6 under `.spec/evidence/`.
  - Codified permanent 3-provider isolation, auto-merge, branch pruning, and isolated worktree governance (`#25`).

### Fixed
- Resolved a 1-ULP `serde_json` `f64` round-trip test mismatch on Linux CI in `studio_tests` and `sandbox_tests` by comparing timing/penetration floats with relative tolerance while asserting exact equality on deterministic fields (`#33`).

### Pending Level `A2` Sign-Off Before `v0.1.0` / `v1.0.0`
- Annotated `v0.1.0` Git tag and GitHub Release creation.
- Flipping `publish = false` to `publish = true` and `crates.io` publication in topological Ring `0 -> 4` order.
- Cross-browser Safari/Firefox WebGPU QA, human interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt` pass, Linux/macOS hosted CI matrix, `cargo deny check advisories` database audit, and foreign C/C++ DLL plug-in swap proof (required prior to `v1.0.0` GA).

## [0.1.0] - Unreleased (Pre-Release Candidate Target)

Workspace crates are locked at `version = "0.1.0"` (`publish = false`) under `MIT OR Apache-2.0`.
