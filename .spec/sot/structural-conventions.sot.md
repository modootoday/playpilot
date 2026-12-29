---
id: sot:playpilot/structural-conventions
title: Structural conventions and Cargo workspace layout
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [structure, srp, cargo, modular, naming, layout]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
    - sot:playpilot/agent-governance
  governs:
    - .agents/rules/15-structural-conventions.md
---

# Structural conventions and Cargo workspace layout

Version 0.1.0. Normative structure, modularity, and Rust layout rules for **PlayPilot**.

## Rule

### 1. Single Responsibility and Modularization

1. Each workspace crate owns **one bounded responsibility** defined in [[sot:playpilot/crate-architecture]].
2. Inner pure logic (math, parsers, binary codecs, scheduling data structures) stays decoupled from OS windowing, GPU drivers, and filesystem I/O whenever practical.
3. Composition roots (`samples/*`, `pp-editor`, `tools/pp-cook`) wire subsystems together; they do not duplicate core engine logic.

### 2. No flat dumps and no artificial fragmentation

4. Do not place unrelated crates directly at repo root or dump dozens of unrelated modules into a single flat `src/*.rs` directory.
5. Group modules by domain context (`src/<context>/`) with concise `lib.rs` public re-exports.
6. Do not create micro-crates or catch-all `util`/`common` buckets solely for one-line helpers; reuse the owning crate.

### 3. Standard Cargo workspace layout

7. Workspace root stays virtual/minimal:
   - `crates/pp-<context>/` — engine library crates.
   - `tools/pp-cook/` — offline asset cooker CLI.
   - `samples/<name>/` — standalone validation sandboxes (game-specific test code lives ONLY here).
8. Tests and fixtures follow Rust conventions:
   - Unit tests beside owning code (`#[cfg(test)]`).
   - Integration tests under `crates/pp-<ctx>/tests/`.
   - Benchmarks under `crates/pp-<ctx>/benches/`.
   - Crate-owned compact fixtures under `crates/pp-<ctx>/testdata/` (never a root-level dump; large raw DCC/art assets are blocked by `spec.toml` guard `binary-asset-quarantine`).
   - External third-party `CC0-1.0` model/rigging/animation repositories under `third_party/<name>/` strictly as pinned `gitlink` submodules (mode `160000`, `shallow = true`), indexed by `third_party/cc0-manifest.toml` and fetched via `scripts/init-cc0-assets.{ps1,sh}`.

### 4. Documentation and public API hygiene

9. All public crates use `rustdoc` comments on public items and `Cargo.toml` workspace lints (`[lints] workspace = true`).
10. `unsafe` code requires a brief `// SAFETY:` comment explaining every invariant and is permitted only at verified FFI/C-ABI, allocator, or GPU zero-copy boundaries (`unsafe_code = "warn"`).

## Why

Predictable Cargo-native structure lowers onboarding friction for external open-source contributors and keeps parallel agent lanes strictly disjoint.

## Verification

Manual:

1. `cargo metadata --no-deps` shows members strictly under `crates/pp-*`, `tools/*`, or `samples/*`.
2. Every `unsafe` block carries an explicit `// SAFETY:` justification.
3. `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
