---
id: evidence:playpilot/20261230224000
title: v0.1.0-rc.2 Integration, C-ABI Plug-In Proofs, Runtime Pipeline, and Release Verification
status: active
created: 2026-12-30T13:38:00Z
updated: 2026-12-30T13:38:00Z
tags: [evidence, release, v0.1.0-rc.2, c-abi, runtime, streaming, pppak, verification]
---

# `v0.1.0-rc.2` Integration, C-ABI Plug-In Proofs, Runtime Pipeline, and Release Verification

## Owner-Approved Scope

- **Merged Pre-RC2 Baseline (`origin/main` = `443cb60`):**
  - Data-driven runtime & AI Studio CLI (`#59`, `#65`, `#67`, `#74`, `#76`): `StudioProject`, JSON/stdio bridge (`STUDIO_BRIDGE_VERSION = 1`), `playpilot` CLI (`new`, `inspect`, `apply`, `stage`, `cook`, `run`, `playtest`, `studio-stdio`, `schemas`), `ProjectRuntime` (ECS + physics/raycasts + `NullAudioBackend` + sandboxed Luau + `CookedScene::from_pak` + `BakedWorldLoader` + headless AAA `RenderGraph` on `NullRhiBackend`), `PPSB v2` `f64` node world-transform validation, and `worlds/` / `*.world-chunks.json` staging + `cook -> run` E2E.
  - Three live C11 dynamic shared-library C-ABI plug-in proofs (`#60`, `#69`, `#71`): `pp-physics`, `pp-rhi`, and `pp-audio` (`--features c-abi-plugin`, canonical C11 headers with `_Static_assert`s, zero-warning reference shared libraries, zero-dep `LoadLibraryW`/`dlopen` loaders; default builds keep `#![forbid(unsafe_code)]`).
  - Cooked `.pppak` pipeline, `PPSB v2` transforms & `.ppworld` baking (`#40`, `#43`, `#47`, `#54`, `#56`, `#61`, `#64`, `#68`, `#73`): `PPMT` v1 / `PPSB` v1 & v2 codecs, `PakSceneBundle`, `PakStreamingResolver`, `BakedWorldLoader`, and `pp-cook` `.world-chunks.json -> .ppworld` baking + verified `extract-world`.
  - GPU streaming cache, node instances, sliced texture uploads & rig playback (`#39`, `#42`, `#45`, `#49`, `#50`, `#52`, `#58`, `#62`, `#63`, `#66`, `#70`, `#72`, `#75`, `#77`): `GpuPakCache` upload-limit/row-sliced uploads (RTX 2070 SUPER 16 MiB sliced `sync` median `37 ms -> 17 ms`, `0` leaks), far-to-near sorted transparency, `PPSB v2` glTF node placement, and `Rig::from_cooked` in `pp-anim`.
  - Stability & WASM/Pages fixes (`#41`, `#44`, `#46`, `#48`, `#51`, `#53`, `#55`, `#57`).
- **Release Prep (`Cargo.toml`, `CHANGELOG.md`, this receipt):**
  - Bumped lockstep `[workspace.package] version` from `0.1.0-rc.1` to `0.1.0-rc.2`.
  - All 17 workspace crates remain `publish = false` (`publish_true = 0`).

## Local Verification (`D:\workspace\@modootoday\pp-agy-core`)

| Gate | Result |
|------|--------|
| `specfold check` | exit `0` (`0 error(s), 62 warning(s)`) |
| `specfold guard` | exit `0` (`0 error(s), 0 warning(s)`) |
| `cargo fmt --all -- --check` | exit `0` |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit `0` |
| `cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings` | exit `0` |
| `cargo clippy -p pp-physics -p pp-rhi -p pp-audio --features pp-physics/c-abi-plugin,pp-rhi/c-abi-plugin,pp-audio/c-abi-plugin --all-targets -- -D warnings` | exit `0` |
| `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings` | exit `0` |
| `cargo build -p pp-cook` | exit `0` |
| `cargo test --workspace` | `376 passed, 0 failed, 1 ignored` (opt-in `PLAYPILOT_WORLD_ACCEPTANCE_PACK`) |
| `cargo test -p pp-script --no-default-features` | `7 passed, 0 failed, 0 ignored` |
| `cargo test -p pp-physics --features c-abi-plugin` | `20 passed, 0 failed, 0 ignored` (C11 `.dll` swap `2/2`, `0.43s`) |
| `cargo test -p pp-rhi --features c-abi-plugin` | `15 passed, 0 failed, 0 ignored` (C11 `.dll` swap `2/2`, `0.31s`) |
| `cargo test -p pp-audio --features c-abi-plugin` | `13 passed, 0 failed, 0 ignored` (C11 `.dll` swap + PCM `2/2`, `0.28s`) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | exit `0` (`0` warnings) |
| `cargo run -p pbr-showcase -- --headless-smoke` | exit `0` (`frames=3`, `passes=9`, `barriers=18`, `aliased_bytes=133511184`, `saved_bytes=13478400`, `hot_reload_ok=1`, `hot_reload_err=1`, `bindings=19`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` | exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_entries=5`, `pak_crc=0x40ce0a8b`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --playtest-telemetry` | exit `0` (`passed=true`, `state_digest=10194958851606152588`, `overlap_pairs=0`, `rhi_leaks=0`, `avg_tick_us=5.26`, `p95_tick_us=5.10`, `max_tick_us=30.90`, `within_budget=true`) |
| `cargo run -p pp-editor --bin playpilot -- schemas` | exit `0` (valid JSON: `command_batch,project_manifest`) |
| Static audit (`crates/pp-*/src`) | `#[allow(` = `0`, `todo!(` = `0`, `unimplemented!(` = `0` |
| Manifest guard | `version = "0.1.0-rc.2"`, `publish_false = 17`, `publish_true = 0` |

## Supply-Chain & CI Gate

- `cargo deny check` (including RustSec advisories, licenses, bans, and sources) is enforced in GitHub Actions `ci / run` on this PR prior to merge and tagging.
- Local machine does not have `cargo-deny` installed.

## Remaining `v1.0.0` GA Gates

- Owner-approved `v0.1.0-rc.2` immutable tag and GitHub Pre-release (`Pre-release = true`) are cut from the exact merged `main` commit with zero delta.
- All 17 workspace crates remain `publish = false`.
- Safari/Firefox WebGPU QA, human interactive audio/pointer-lock playtest, Binaryen `>= 119` `wasm-opt`, Linux/macOS hosted CI matrix, post-soak `v0.1.0` promotion, and Ring `0 -> 4` `crates.io` publication remain gated prior to `v1.0.0`.
