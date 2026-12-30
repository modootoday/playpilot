---
id: evidence:playpilot/20261230060000
title: S2 Production C-ABI Plug-In Seams & Core Systems Verification
status: active
created: 2026-12-30T00:05:00Z
updated: 2026-12-30T00:05:00Z
tags: [evidence, s2, c-abi, pp-rhi, pp-physics, pp-nav, pp-audio, pp-io]
---

# S2 Production C-ABI Plug-In Seams & Core Systems Verification

## Scope

1. **`pp-rhi`:** Added `RhiLeakReport`, `RhiCAbiVTable::{is_complete, validate}`, and lifetime allocation/deallocation/peak-byte/invalid-handle tracking on both `NullRhiBackend` and `WgpuRhiBackend` (`wgpu-backend` + `webgpu`). Added zero-padding check for `RhiLeakReport`, 14-slot `extern "C" fn` registration conformance test, and a 200-resource leak/double-destroy stress test.
2. **`pp-physics`:** Added `PhysicsLeakReport`, `PhysicsCAbiVTable::{is_complete, validate}`, and `BuiltinPhysicsWorld::{leak_report, assert_no_leaks, step_fixed_ticks, character_position, set_character_position}` with allocation/deallocation/invalid-handle counters. Added zero-padding check, 12-slot `validate()` test, and 120-tick deterministic replay + leak test.
3. **`pp-nav/src/abi.rs` (exclusive `P-agy` ABI file only):** Added `NavStatus::{is_ok, into_result}`, `NavPolyDesc::validate`, `NavAgentParams::validate`, `NavCAbiVTable::validate`, and inline validation tests without touching any Codex-owned `pp-nav` implementation file or changing `NavCAbiVTable` layout.
4. **`pp-audio`:** Added `src/abi.rs` (`AUDIO_C_ABI_VERSION`, `AudioBackendKind`, `AudioStatus`, `AudioVoiceParamsC`, `AudioCAbiVTable`), `SPEED_OF_SOUND_MPS`, `compute_doppler_ratio`, `AudioOcclusionParams`, `SpatialDspState` (one-pole stereo LPF), and `trigger_spatial_sfx` on both `ProceduralSynth` and `WebAudioBackend`. Added `tests/c_abi_conformance.rs` and spatial DSP tests.
5. **`pp-io`:** Added `src/abi.rs` (`PLATFORM_C_ABI_VERSION`, `PlatformCAbiStatus`, `PlatformCAbiVTable`), `ActionMap::{rebind_swap, rebind_exclusive}`, and bounded multi-pulse `HapticMixer` (`MAX_CONCURRENT_HAPTIC_PULSES = 16`, master intensity scaling, shortest-remaining eviction). Added `tests/c_abi_conformance.rs`, conflict-free rebind tests, and haptic mixer tests.

## Pre-Push Verification Gate (`D:\workspace\@modootoday\pp-agy-core`)

- `specfold check`: exit `0` (`0` errors).
- `specfold guard`: exit `0` (`0` errors, `0` warnings).
- `cargo fmt --all -- --check`: exit `0`.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit `0`.
- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0`.
- `cargo test --workspace`: `260 passed, 0 failed, 0 ignored` (+15 new tests over S1 baseline `245`).
- `cargo test -p pp-script --no-default-features`: `4 passed, 0 failed, 0 ignored`.
- `cargo run -p pbr-showcase -- --headless-smoke`: exit `0` (`leaks=0`).
- `cargo run -p souls-sandbox -- --headless-sim-smoke`: exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_crc=0x40ce0a8b`, `leaks=0`).

## Notes

- Zero new external Cargo dependencies added.
- `#![forbid(unsafe_code)]` preserved across every modified crate and test target.
- Zero foreign-owned files touched (`pp-render`, `pp-anim`, `pbr-showcase`, `pp-assets`, `pp-world`, `pp-nav` excl. `src/abi.rs`, `tools/pp-cook`, `site/` CSS untouched).
