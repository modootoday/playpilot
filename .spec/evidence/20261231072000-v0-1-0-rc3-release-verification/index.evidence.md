---
id: evidence:playpilot/20261231072000
title: v0.1.0-rc.3 Standalone Player, PPAN v2, 4/5 C-ABI Plug-Ins, CI Matrix, and Release Verification
status: active
created: 2026-12-30T22:18:00Z
updated: 2026-12-30T22:18:00Z
tags: [evidence, release, v0.1.0-rc.3, c-abi, native-player, ppan-v2, wasm-opt, verification]
---

# `v0.1.0-rc.3` Integration, `pp-nav` ABI Pre-Wiring, `wasm-opt`, and Release Verification

## Scope (`origin/main` `d183d57` + RC3 Prep)

- **Merged Pre-RC3 Baseline (`#80`–`#86`):**
  - Consolidated 2-provider governance (`#80`, `v0.4.0`: `P-claude` inactive and transferred to `P-codex`).
  - Hardened cross-platform CI matrix (`#81`, `#86`): `ci / run` (Ubuntu), `ci / windows-latest`, and `ci / macos-latest` covering `libasound2-dev`, `native-player` and `native-demo` clippy, `rustdoc -D warnings`, explicit `pp-cook` prebuild, `wasm_vm`, all 4 C11 `c-abi-plugin` swap suites, full `cargo deny check`, and headless smokes.
  - `PPAN` v2 glTF `LINEAR` + `STEP` interpolation (`#82`) and cooked-rig foot planting + spring-chain secondary motion (`#85`).
  - `LiveProjectSession` and opt-in `--features native-player` windowed GPU player (`playpilot run --windowed` / `--render-screenshot`) and standalone Studio GUI (`playpilot edit <project-dir>`) (`#83`).
  - 4th live C11 dynamic shared-library C-ABI plug-in proof in `pp-io` (`#86`) and `specfold check` warning reduction from `56` to `4` (`0` errors, `.claude/` synced).
  - Public documentation, SoT, and GitHub Pages portal sync (`#81`, `#84`, `#86`).
- **RC3 Prep (This Change):**
  - Bumped lockstep `[workspace.package] version` from `0.1.0-rc.2` to `0.1.0-rc.3`; all 17 crates remain `publish = false` (`publish_true = 0`).
  - Pre-wired `crates/pp-nav/Cargo.toml` (`c-abi-plugin = []`) and `NavPluginInstance` (`NavDestroyFn` + unchanged `NavCAbiVTable` layout) in `crates/pp-nav/src/abi.rs` for `P-codex`'s final 5th C11 dynamic loader.
  - Enabled SHA-256 verified Binaryen `version_134.a` (`wasm-opt -Oz --enable-simd`) in `.github/workflows/pages.yml` with raw/gzip-9 size reporting.

## Local Verification (`D:\workspace\@modootoday\pp-agy-core`)

| Gate | Result |
|------|--------|
| `specfold check` | exit `0` (`0 error(s), 4 warning(s)` — README clickable links only) |
| `specfold guard` | exit `0` (`0 error(s), 0 warning(s)`) |
| `cargo fmt --all -- --check` | exit `0` |
| `cargo build -p pp-cook` | exit `0` |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit `0` |
| `cargo clippy -p pp-io --all-targets --features c-abi-plugin -- -D warnings` | exit `0` |
| `cargo clippy -p pp-nav --all-targets --features c-abi-plugin -- -D warnings` | exit `0` |
| `cargo clippy -p pp-editor --all-targets --features native-player -- -D warnings` | exit `0` |
| `cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings` | exit `0` |
| `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings` | exit `0` |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | exit `0` (`0` warnings) |
| `cargo test --workspace` | `389 passed, 0 failed, 1 ignored` (opt-in `PLAYPILOT_WORLD_ACCEPTANCE_PACK`) |
| `cargo test -p pp-script --no-default-features` | `7 passed, 0 failed, 0 ignored` |
| `cargo test -p pp-physics --features c-abi-plugin` | `20 passed, 0 failed, 0 ignored` (C11 `.dll` swap `2/2`) |
| `cargo test -p pp-rhi --features c-abi-plugin` | `15 passed, 0 failed, 0 ignored` (C11 `.dll` swap `2/2`) |
| `cargo test -p pp-audio --features c-abi-plugin` | `13 passed, 0 failed, 0 ignored` (C11 `.dll` swap + PCM `2/2`) |
| `cargo test -p pp-io --features c-abi-plugin` | `14 passed, 0 failed, 0 ignored` (C11 `.dll` swap + 1.5 KiB cloud save `2/2`) |
| `cargo test -p pp-editor --features native-player` | `27 passed, 0 failed, 0 ignored` (live GPU PNG renders, `0` leaks) |
| `cargo run -p pbr-showcase -- --headless-smoke` | exit `0` (`frames=3`, `passes=9`, `barriers=18`, `aliased_bytes=133511184`, `saved_bytes=13478400`, `hot_reload_ok=1`, `hot_reload_err=1`, `bindings=19`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` | exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_entries=5`, `pak_crc=0x40ce0a8b`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --playtest-telemetry` | exit `0` (`passed=true`, `state_digest=10194958851606152588`, `overlap_pairs=0`, `rhi_leaks=0`, `avg_tick_us=5.91`, `p95_tick_us=5.60`, `max_tick_us=34.50`, `within_budget=true`) |
| `cargo run -p pp-editor --bin playpilot -- schemas` | exit `0` (valid JSON: `command_batch`, `project_manifest`) |
| Manifest guard | `version = "0.1.0-rc.3"`, `publish_false = 17`, `publish_true = 0` |

## Supply-Chain & CI Gate

- `cargo deny check` (advisories, licenses, bans, sources) is enforced in GitHub Actions `ci / run` across PRs alongside `ci / windows-latest` and `ci / macos-latest`.
- Post-merge `pages.yml` executes Binaryen `version_134.a` (`wasm-opt -Oz --enable-simd`) and deploys `https://playpilot.io/`.

## Remaining `A2` / `v1.0.0` GA Gates

- Level `A2` owner approval is required before cutting the immutable `v0.1.0-rc.3` Git tag / GitHub Pre-release, promoting `v0.1.0`, or changing `publish = false -> true`.
- Optional 5th C-ABI dynamic loader: `pp-nav` (`P-codex`, manifest and `NavPluginInstance` pre-wired).
- Cross-browser Safari/Firefox WebGPU QA and human owner interactive audio/pointer-lock/combat playtest remain open prior to `v1.0.0`.
