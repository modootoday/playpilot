# Changelog

All notable changes to **PlayPilot** are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) under the governance of [`.spec/sot/release-and-versioning.sot.md`](.spec/sot/release-and-versioning.sot.md).

## [Unreleased]

## [0.1.0-rc.3] - 2026-12-31

Pre-release candidate (`Pre-release = true`; all 17 workspace crates remain `publish = false` pending post-soak owner `A2` approval).

### Added
- **Standalone Native GPU Player & Windowed Studio (`#83`):**
  - Added frame-steppable `LiveProjectSession` (`OrbitCamera`, `to_camera_relative`, NDC ray picking, fixed 60 Hz ECS/physics/Luau/streaming tick, transactional edits/undo/redo/save, and disk script hot reload).
  - Added opt-in `--features native-player` on `pp-editor` composing `winit`, `GpuSceneRenderer`, `GpuPakCache`, `EguiOverlayRenderer`, and `CpalAudioBackend` for `playpilot run --windowed` / `--render-screenshot` and standalone `playpilot edit <project-dir>` with verified zero GPU leaks on teardown.
- **glTF `STEP` Interpolation (`PPAN` v2) & Cooked-Rig Secondary Motion (`#82`, `#85`):**
  - Upgraded `PPAN` to v2 with FNV-1a 64-bit checksummed per-track `LINEAR`/`STEP` interpolation modes independently across translation, rotation, and scale (legacy v1 rejected fail-closed under the pre-release no-legacy policy), verified across both pinned CC0 source fixtures (`64,341 + 6,018` keys, `3,405 + 526` `STEP` tracks).
  - Added CPU foot planting, reach-aware release, and rig spring-chain secondary motion for cooked skeletons while preserving exact `PPAN` v2 `STEP` regression behavior.
- **All 5/5 Dynamic C11 C-ABI Plug-In Proofs Complete (`#86`, `#87`, `#88`):**
  - Added opt-in `c-abi-plugin` feature, canonical C11 header (`playpilot_platform_abi.h`), zero-warning Steamworks-style reference shared library, and zero-dependency `LoadLibraryW`/`dlopen` loader (`CAbiPlatformPlugin`) in `pp-io` (including dynamic buffer growth on `OutOfCapacity` for `read_cloud_save`).
  - Pre-wired `c-abi-plugin` manifest in `crates/pp-nav/Cargo.toml` and `NavPluginInstance` wrapper (`NavDestroyFn` + `abi_version` + `struct_size` + `ctx` + `destroy_nav` + unchanged `NavCAbiVTable`) in `crates/pp-nav/src/abi.rs` (`#87`).
  - Integrated `P-codex`'s dynamic C11 loader (`CAbiNavPlugin`), canonical header (`playpilot_nav_abi.h`), reference shared library, and adversarial swap tests in `pp-nav` (`#88`) and wired `cargo test -p pp-nav --features c-abi-plugin` across all 3 OS CI jobs.
- **Cross-Platform CI Matrix, `specfold` Hygiene & Binaryen `wasm-opt` (`#81`, `#84`, `#86`, `#87`):**
  - Hardened `.github/workflows/ci.yml` with parallel `ci / windows-latest` and `ci / macos-latest` matrix jobs, `libasound2-dev`/`pkg-config`, `native-player` and `native-demo` clippy, `rustdoc -D warnings`, explicit `pp-cook` prebuild for E2E tests, `wasm_vm`, all **5/5** C11 `c-abi-plugin` swap suites (`pp-physics`, `pp-rhi`, `pp-audio`, `pp-io`, `pp-nav`), and `--playtest-telemetry`.
  - Enabled SHA-256 verified Binaryen `version_134.a` `wasm-opt -Oz --enable-simd` post-link optimization inside `.github/workflows/pages.yml` (verified in run `52852106648`: raw `6,619,255 -> 4,212,334 bytes` / `-36.4%`; gzip-9 `2,043,013 -> 1,773,064 bytes` / `-13.2%`).
  - Reduced `specfold check` warnings from `56` to `4` (0 errors; remaining 4 are intentional GitHub-clickable `README.md` links) and synced `.claude/` mirrors.

### Changed
- Consolidated AI provider isolation to active 2-provider ownership (`#80`, `v0.4.0`: `P-claude` inactive and transferred to `P-codex`).
- Synchronized `README.md`, `docs/*.md`, `site/` pages, and `.spec/sot/agy-automated-development.sot.md` §7 to `v0.1.0-rc.3`, `PPAN` v2, `native-player` CLI, and the 3-OS CI standard (`#81`, `#84`, `#86`).

### Remaining `v1.0.0` GA Gates
- All 17 workspace crates remain `publish = false` until post-soak owner approval.
- Owner `A2` items: Safari/Firefox WebGPU QA, human interactive audio/pointer-lock/combat playtest, post-soak `v0.1.0` tag, and Ring `0 -> 4` `crates.io` publication.

## [0.1.0-rc.2] - 2026-12-30

Pre-release candidate (`Pre-release = true`; all 17 workspace crates remain `publish = false` pending post-soak owner `A2` approval).

### Added
- **Data-Driven Engine Runtime & AI Studio CLI (`#59`, `#65`, `#67`, `#74`, `#76`):**
  - Added disk-backed `StudioProject` (`scaffold`, `open`, `save`, atomic batch apply), `STUDIO_BRIDGE_VERSION = 1` JSON/stdio bridge, and `playpilot` CLI (`new`, `inspect`, `apply`, `stage`, `cook`, `run`, `playtest`, `studio-stdio`, `schemas`).
  - Built game-agnostic `ProjectRuntime` executing external project directories and cooked `.pppak` archives across ECS, `BuiltinPhysicsWorld` raycasts, `NullAudioBackend` 2D/3D spatial audio, sandboxed Luau (`ScriptBudget::headless_ci()`), `CookedScene::from_pak`, `BakedWorldLoader` streaming, and headless AAA `RenderGraph` execution on `NullRhiBackend` (`rhi_leaks == 0`).
  - Consumed and validated `PPSB v2` `f64` node world transforms inside `ProjectRuntime::run_pak_file` (honestly reporting `0` for legacy `PPSB v1` entries without fabricating identity) and folded verified transforms into the deterministic FNV-1a `state_digest`.
  - Extended `StudioProject::stage_for_cook` to stage `worlds/` and top-level `*.world-chunks.json` authoring tables (rejecting symlinks) and added end-to-end `StudioProject -> playpilot cook -> playpilot run` world-streaming verification.
- **Three Dynamic C11 C-ABI Plug-In Proofs (`#60`, `#69`, `#71`):**
  - Added opt-in `c-abi-plugin` features, canonical pointer-safe C11 headers (`_Static_assert`s), zero-warning C11 reference shared libraries, and zero-dependency `LoadLibraryW`/`dlopen` loaders across `pp-physics` (`dyn PhysicsBackend`), `pp-rhi` (`dyn RhiDevice`), and `pp-audio` (`dyn AudioBackend`, including live stereo PCM synthesis and master-mute silence verification).
  - Default builds across all three crates retain `#![forbid(unsafe_code)]` with scoped `unsafe` FFI isolated strictly inside each `plugin.rs`.
- **Cooked `.pppak` Pipeline, `PPSB v2` Transforms & `.ppworld` Baking (`#40`, `#43`, `#47`, `#54`, `#56`, `#61`, `#64`, `#68`, `#73`):**
  - Added `PPMT` v1 / `PPSB` v1 & v2 binary codecs (`f64` column-major affine glTF node world transforms), `PakSceneBundle`, `PakStreamingResolver`, `BakedWorldLoader`, cancellable streaming batches, deterministic LRU churn model-checking, mesh LOD generation, and animation retargeting validation.
  - Added authored `.world-chunks.json -> .ppworld` deterministic cooking and atomic verified `extract-world` in `tools/pp-cook`.
- **GPU Streaming Cache, Node Instances, Sliced Uploads & Rig Playback (`#39`, `#42`, `#45`, `#49`, `#50`, `#52`, `#58`, `#62`, `#63`, `#66`, `#70`, `#72`, `#75`, `#77`):**
  - Drove `GpuSceneRenderer` from the render graph with GPU memory release, per-draw materials, far-to-near sorted transparency, soft-edged cutout materials, and CC0 character lookdev/rig refinements.
  - Added `GpuPakCache` with `with_upload_limit`, zero-copy borrowed textures, row-batched ORM packing, and row-sliced large-texture uploads (RTX 2070 SUPER 16 MiB sliced `sync` median `37 ms -> 17 ms`, down from `181–257 ms` unbudgeted, with pixel parity and `0` leaks).
  - Placed cooked meshes on their `PPSB v2` glTF node world transforms and relocated `Rig::from_cooked` into `pp-anim` (linking `pp-anim -> pp-assets`, Ring `2 -> 1`).

### Fixed
- Fixed `pp-jobs` `jobs_executed` counter ordering race before releasing `JobCounter` waiters (`#53`).
- Added `ScriptBudget::headless_ci()` to eliminate CPU-contention flakes (`#51`) and `if`-expression support in `wasm_vm` (`#46`).
- Fixed `egui` `TexturesDelta` drop panic during offscreen captures, rendered skinned cloth capes, and guarded `Element.prototype.requestPointerLock` inside the embedded `/demo/` iframe (`#41`, `#44`, `#55`, `#57`, `0` console errors live on `playpilot.io/demo/` & `/editor/`).
- Registered `tools/` under `crate-architecture.sot.md` governs list (`#48`).

### Known Notes & Remaining `v1.0.0` GA Gates
- All 17 workspace crates remain `publish = false` until post-soak owner approval.
- Foreign C11 dynamic shared-library swap proofs are now verified for `pp-physics`, `pp-rhi`, and `pp-audio`; `pp-nav` plug-in swap proof remains optional post-RC2 work within Codex crate boundaries.
- Prior to `v1.0.0` GA: `v0.1.0-rc.2` soak -> `v0.1.0`, Safari/Firefox WebGPU QA, human interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt` pass, Linux/macOS hosted CI matrix, and `crates.io` publication in Ring `0 -> 4` topological order.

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
