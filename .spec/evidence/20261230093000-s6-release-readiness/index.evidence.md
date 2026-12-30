---
id: evidence:playpilot/20261230093000
title: S6 Pre-Release (v0.1.0) and GA (1.0.0) Readiness Audit
status: active
created: 2026-12-30T01:09:00Z
updated: 2026-12-30T01:09:00Z
tags: [evidence, s6, release-readiness, semver, rustdoc, spdx, audit, a2-stop]
---

# S6 Pre-Release (`v0.1.0`) and GA (`1.0.0`) Readiness Audit

## Target Commit

- Branch audited: `main` at `680fef5e592ca7ca1b42bb5e37dbbebd98a5120e` (`D:\workspace\@modootoday\pp-agy-core`, Windows MSVC `rustc 1.99.0`).

## Automated Quality & Verification Results

| Gate | Result |
|------|--------|
| `specfold check` | exit `0` (`0` errors, `61` pre-existing A3 path-name warnings) |
| `specfold guard` | exit `0` (`0` errors, `0` warnings across all 8 guards) |
| `cargo fmt --all -- --check` | exit `0` |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit `0` |
| `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings` | exit `0` |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | exit `0` (`0` warnings across all `17` workspace members) |
| `cargo test --workspace` (`680fef5`) | `283 passed, 0 failed, 0 ignored` |
| `cargo test -p pp-script --no-default-features` (`680fef5`) | `5 passed, 0 failed, 0 ignored` |
| `cargo run -p pbr-showcase -- --headless-smoke` | exit `0` (`frames=3`, `passes=9`, `barriers=15`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` | exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_entries=5`, `pak_crc=0x40ce0a8b`, `parries=1`, `stance_breaks=2`, `guard_counters=1`, `ripostes=1`, `roll_evades=1`, `swept_hits=2`, `hot_reload=true`, `phase2=true`, `grace_rest=1`, `perm_flag=true`, `save_ok=true`, `bloodstain_frames=75`, `render_frames=3`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --playtest-telemetry` | exit `0` (`passed=true`, `state_digest=10194958851606152588`, `entity_count=4`, `script_count=1`, `overlap_pairs=0`, `out_of_bounds_entities=0`, `rhi_leaks=0`, `avg_tick_us=5.11`, `p95_tick_us=5.00`, `max_tick_us=28.70`, `within_budget=true`) |

## Static Zero-Bug / Zero-Legacy & SemVer Lockstep Audit

Scanned `109` `.rs` source files under `crates/*/src/**`, `tools/*/src/**`, `samples/*/src/**` and `17` member `Cargo.toml` manifests:

- Missing `#![forbid(unsafe_code)]` in crate roots: **`0`**
- `unwrap(` outside `#[cfg(...test...)]`: **`0`**
- `expect(` outside `#[cfg(...test...)]`: **`0`** (`99` strictly inside test blocks)
- `todo!(` / `unimplemented!(`: **`0`** / **`0`**
- `#[allow(` / `#![allow(`: **`0`**
- `unsafe` outside `abi.rs`: **`0`** (`45` `unsafe extern "C" fn` signatures strictly in `pp-audio`, `pp-io`, `pp-nav`, `pp-physics`, `pp-rhi` `abi.rs`)
- Manifests using `version.workspace = true` (`0.1.0`): **`17 / 17`**
- Manifests with `publish = true`: **`0 / 17`** (all `publish = false`, compliant with Level `A2`)

## License & Supply-Chain Audit

- Local environment: `cargo-deny` binary is not installed; `cargo metadata --format-version 1` SPDX check across `115` resolved packages against `deny.toml` allowlist returned `0` disallowed and `0` missing licenses.
- GitHub Actions `ci / run` (run `52650439610` on PR `#33`): `cargo deny check licenses bans sources` -> **`bans ok, licenses ok, sources ok`**.
- Note: `cargo deny check advisories` (RustSec advisory database scan) is NOT currently invoked by `ci / run` and remains open for release/owner verification.

## Level `A2` Owner Sign-Off Items (Not Executed by Agent)

1. Tagging immutable annotated release `v0.1.0` (or `v0.1.0-rc.1`) and creating GitHub Release.
2. Flipping `publish = false` -> `publish = true` and publishing crates to `crates.io` in Ring `0 -> 4` topological order.
3. Optional GA (`v1.0.0`) prerequisites per `.spec/sot/release-and-versioning.sot.md`:
   - `cargo deny check advisories` database check
   - Linux/macOS hosted CI matrix
   - Foreign C/C++ DLL dynamic plug-in swap proof across `pp-rhi`/`pp-physics`/`pp-nav`
   - Cross-browser Safari/Firefox WebGPU QA & human interactive audio/pointer-lock playtest
   - Binaryen `>= 119` post-link `wasm-opt` pass
