---
id: evidence:playpilot/20261230100000
title: v0.1.0-rc.1 Integration, Handoffs, CI Advisories, and Live WebGPU Verification
status: active
created: 2026-12-30T01:56:00Z
updated: 2026-12-30T01:56:00Z
tags: [evidence, release, v0.1.0-rc.1, integration, webgpu, pages, handoff, cargo-deny]
---

# `v0.1.0-rc.1` Integration, Handoffs, CI Advisories, and Live WebGPU Verification

## Owner-Approved Scope

- **Integration:**
  - Codex PR `#36` (`d7ada31`): `feat(pp-nav): carve obstacles and constrain layered crowd velocities` (strictly `crates/pp-nav/src/{crowd,mesh,path}.rs` and `tests/nav_tests.rs`; `CodeQL`, `ci / run`, `Analyze ruby/rust/actions`, `arks / policy-gate`, `arks / lease-guard` all green).
  - Claude PR `#37` (`816dd05`): `feat(render): raise shading, atmosphere, animation, and showcase` (strictly `pp-render`, `pp-anim`, `pbr-showcase`, `site/assets/css/playpilot.css`; CodeQL false positives cleared by Claude's `2894ada`; `CodeQL`, `ci / run`, `Analyze ruby/rust/actions`, `arks / policy-gate`, `arks / lease-guard` all green).
- **`P-agy` Handoffs & Release Prep:**
  - `samples/souls-sandbox/src/game/systems.rs`: boxed `DemoPhysics::Builtin(Box<BuiltinPhysicsWorld>)` clearing `clippy::large_enum_variant` under `--features native-demo`.
  - `samples/pbr-showcase/Cargo.toml`: added `pp-anim` workspace dependency.
  - `.github/workflows/ci.yml`: upgraded `cargo deny check licenses bans sources` to `cargo deny check` (enables RustSec `advisories` check).
  - `Cargo.toml`: bumped lockstep `[workspace.package] version` to `0.1.0-rc.1` (all 17 crates keep `publish = false` per owner decision).

## Local Verification (`D:\workspace\@modootoday\pp-agy-core`)

| Gate | Result |
|------|--------|
| `cargo fmt --all -- --check` | exit `0` |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit `0` |
| `cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings` | exit `0` |
| `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings` | exit `0` |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | exit `0` (`0` warnings) |
| `cargo test --workspace` | `312 passed, 0 failed, 0 ignored` |
| `cargo test -p pp-script --no-default-features` | `5 passed, 0 failed, 0 ignored` |
| `cargo run -p pbr-showcase -- --headless-smoke` | exit `0` (`frames=3`, `passes=9`, `barriers=18`, `aliased_bytes=133511184`, `saved_bytes=13478400`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` | exit `0` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_entries=5`, `pak_crc=0x40ce0a8b`, `leaks=0`) |
| `cargo run -p souls-sandbox -- --playtest-telemetry` | exit `0` (`passed=true`, `state_digest=10194958851606152588`, `overlap_pairs=0`, `rhi_leaks=0`, `avg_tick_us=5.51`, `p95_tick_us=5.40`, `max_tick_us=33.20`, `within_budget=true`) |

## Live GitHub Pages Verification (Post-PR `#37`, `pages.yml` Run `52657920698` `success`)

Verified via host-observed browser session (visited origin: `https://playpilot.io`, blocked origins: `none`, screenshot inspected):

1. **`https://playpilot.io/`** — HTTP `200`, sunset-gold hero card and twilight CSS rendered cleanly, `0` console errors, `0` failed requests (`17` total).
2. **`https://playpilot.io/demo/`** — HTTP `200`, `souls_sandbox.js` & `souls_sandbox_bg.wasm` `200`, WebGPU + WASM initialized (`919x624` canvas) with volumetric twilight clouds, bloom, triplanar rock strata, grass blades, and FXAA, `0` console errors, `0` failed requests (`38` cumulative).
3. **`https://playpilot.io/editor/`** — HTTP `200`, WebGPU + WASM initialized to `60.0 FPS` (`16.67 ms`, `p99 16.7 ms`, `Draws: 123`, `Grass: 6500`), docked `PLAYPILOT STUDIO` egui panel listing 10 render graph passes / 12 barriers and `Blueprint ready (24 entities)`, `0` console errors, `0` failed requests (`50` cumulative).
   - Visual polish note: during combat hit-flash on `/editor/`, the player mesh emissive highlight blooms intensely under the new bloom pyramid; candidate for follow-up lookdev tuning before `v1.0.0`.

## Remaining `v1.0.0` GA Gates

- Owner-approved `v0.1.0-rc.1` tag and GitHub Pre-release are executed after this PR passes CI (including `cargo deny check` advisories) and merges into `main`.
- `publish = false` remains unchanged across all 17 crates.
- Safari/Firefox WebGPU QA, human interactive playtest, Binaryen `>= 119` `wasm-opt`, Linux/macOS CI matrix, and foreign C/C++ DLL swap proof remain required prior to `v1.0.0`.
