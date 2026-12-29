---
id: sot:playpilot/release-and-versioning
title: SemVer 2.0.0, Pre-Release, and GA release governance
status: active
created: 2026-12-29T22:14:00Z
updated: 2026-12-29T22:14:00Z
owners: [role:engine-owner]
tags: [semver, release, prerelease, ga, versioning, abi, msrv, governance]
verify: manual
rel:
  depends_on:
    - sot:playpilot/public-surface
    - sot:playpilot/agy-automated-development
    - sot:playpilot/crate-architecture
  governs:
    - Cargo.toml
    - rust-toolchain.toml
    - deny.toml
---

# SemVer 2.0.0, Pre-Release, and GA release governance

Version 1.0.0. Normative versioning, pre-release, General Availability (GA), compatibility, and release-execution policy for **PlayPilot**.

## Rule

### 1. Strict SemVer 2.0.0 and single lockstep version

1. All public workspace crates (`crates/pp-*` and `tools/pp-cook`) MUST follow **Semantic Versioning 2.0.0** (`MAJOR.MINOR.PATCH[-PRERELEASE]`) in lockstep via `[workspace.package] version` in root [`Cargo.toml`](../../Cargo.toml).
2. Git release tags MUST use immutable annotated tags formatted as `vMAJOR.MINOR.PATCH[-PRERELEASE]` (for example `v0.1.0-alpha.1`, `v0.1.0-rc.1`, `v0.1.0`, `v1.0.0`). Published tags MUST NEVER be moved, force-pushed, or deleted.
3. Pre-release identifiers MUST use dot-separated ASCII alphanumerics with strict SemVer precedence:
   `0.1.0-alpha.1 < 0.1.0-alpha.2 < 0.1.0-beta.1 < 0.1.0-rc.1 < 0.1.0 < 1.0.0-alpha.1 < 1.0.0-beta.1 < 1.0.0-rc.1 < 1.0.0`.
4. Build metadata (`+build`) MUST NOT be used to express precedence or published to `crates.io` (Cargo/crates.io strips build metadata during resolution).
5. Specfold SoT body lines (`Version x.y.z`) track **document revisions only** and remain strictly separate from Cargo crate versions and Git release tags (rule `26-sot-version-vs-release`).

### 2. Pre-1.0 Track (`0.y.z`)

6. **`0.0.x`** — internal bootstrap only; MUST NOT be published to `crates.io` or promoted as a user-facing release.
7. **`0.y.0` (minor bump)** — used for milestone releases and any breaking public Rust API, C-ABI vtable, binary asset format, or MSRV change prior to `1.0.0`. Release notes MUST include a **Breaking Changes** section with migration guidance and link the owning SoT or ADR.
8. **`0.y.z` (patch bump)** — strictly backwards-compatible bug fixes, security fixes, documentation updates, or performance improvements with zero breaking public API, C-ABI, format, or MSRV changes.

### 3. Pre-Release Channels (`-alpha.N`, `-beta.N`, `-rc.N`)

| Channel | Pattern | Scope & Freeze Policy | GitHub Release Flag |
|---------|---------|-----------------------|---------------------|
| **Alpha** | `X.Y.Z-alpha.N` | Early milestone preview; public API, C-ABI, and binary formats MAY change. | `Pre-release = true` |
| **Beta** | `X.Y.Z-beta.N` | Feature freeze; API/ABI changes require an ADR and explicit owner sign-off. Focus on bug fixes, performance, and cross-platform QA. | `Pre-release = true` |
| **Release Candidate** | `X.Y.Z-rc.N` | Code-complete candidate; zero new features. ONLY blocker bug fixes, security patches, or doc corrections (each incrementing `-rc.(N+1)`). Full green CI, zero warnings, clean SPDX/`cargo-deny`, and deterministic smoke receipts are required. | `Pre-release = true` |

9. **Strict RC-to-GA promotion:** A GA release (`X.Y.Z`) MUST be promoted from a soak-verified `X.Y.Z-rc.N` commit with zero unverified code delta. Any code change after `-rc.N` requires cutting `-rc.(N+1)` first.

### 4. General Availability (GA) Track (`1.0.0+`)

10. **Mandatory GA entry gate (before tagging `v1.0.0`):**
    - Zero open Severity High or Critical bugs or security advisories (`cargo deny check` green).
    - Frozen, documented public Rust APIs across Rings `0 -> 4` with zero leaked backend types outside feature-gated adapter modules.
    - Frozen C-ABI vtable contracts with at least one verified foreign C/C++ dynamic library swap proof.
    - Versioned, stable binary format specifications (`PPAK`, `PPHF`, `PPMH`, `PPTX`) with round-trip and corruption-detection tests.
    - Green CI matrix across Windows, Linux, and macOS plus WebGPU/WASM browser build verification.
    - Complete user documentation, `CHANGELOG.md` entry (Keep a Changelog format), and reproducible `.spec/evidence/` receipt.
    - At least one soak-verified `1.0.0-rc.N` release candidate with owner sign-off.
11. **Post-GA compatibility guarantees:**
    - **`MAJOR` (`X.0.0`):** breaking public Rust API, C-ABI vtable layout/removal, incompatible binary format change, or unsupported MSRV break. Requires a migration guide and at least one preceding `MINOR` deprecation cycle where feasible.
    - **`MINOR` (`X.Y.0`):** strictly backwards-compatible features, additive C-ABI fields/hooks behind explicit ABI version checks, or new deprecations.
    - **`PATCH` (`X.Y.Z`):** strictly backwards-compatible bug fixes, security fixes, or internal optimizations.
12. **Security, support, and `yank` policy:** Security vulnerabilities follow private coordinated disclosure via [`SECURITY.md`](../../SECURITY.md) (GitHub Security Advisories). Only actively broken, corrupt, or security-compromised crate versions MAY be yanked (`cargo yank`); yanking MUST NEVER delete Git tags or rewrite history.

### 5. Binary Formats, C-ABI, and MSRV Compatibility

13. **Binary formats (`PPAK`, `PPHF`, `PPMH`, `PPTX`):** Every binary header MUST carry an explicit magic tag and numeric format version. Incompatible layout changes MUST bump the format version and either migrate via `tools/pp-cook` or return a typed error without panicking.
14. **C-ABI vtables:** Every C-ABI boundary (`pp-rhi`, `pp-physics`, `pp-nav`) MUST expose an explicit `*_ABI_VERSION` constant and keep `#[repr(C)]` layout/alignment tests. Removing, reordering, or altering existing slots requires a `MAJOR` bump post-1.0 (or `MINOR` bump pre-1.0) and an ADR.
15. **MSRV (`rust-toolchain.toml` / `rust-version`):** Pre-1.0 MSRV bumps require a `0.y.0` minor bump. Post-1.0 MSRV bumps require a `MAJOR` bump unless an ADR authorizes a documented `MINOR` bump with rationale and notice in `CHANGELOG.md`.

### 6. Release Execution Gate (Level `A2`)

16. All of the following actions are **Level `A2`** and require explicit repository owner approval before execution:
    - Creating or pushing any `v*` Git release tag.
    - Creating or publishing a GitHub Release (`Pre-release` or `GA`).
    - Flipping `publish = false` to `publish = true` in workspace `Cargo.toml` manifests.
    - Publishing crates to `crates.io` (MUST proceed in strict Ring `0 -> 4` topological order) or calling `cargo yank`.
    - Changing repository visibility, branch rulesets, or CI runner secrets/variables.
17. Every release MUST be cut from a clean, green `main` or `release/X.Y` branch with verified `specfold check`, `specfold guard`, `cargo fmt`, `cargo clippy -D warnings`, `cargo test`, `cargo deny check`, Keep a Changelog release notes, and a committed `.spec/evidence/` receipt.

## Why

An open-source engine intended for external games and third-party C-ABI plug-ins cannot rely on ad-hoc version bumps or unverified tags. Enforcing SemVer 2.0.0, explicit pre-release freeze gates, and Level `A2` release control keeps upgrades predictable, prevents broken artifacts, and protects contributor trust.

## Verification

1. Root `Cargo.toml` `[workspace.package] version` matches SemVer 2.0.0 and stays aligned across public crates.
2. `.agents/rules/85-semver-and-release-policy.md` and `.claude/rules/85-semver-and-release-policy.md` are byte-identical and cross-link `[[sot:playpilot/release-and-versioning]]`.
3. `specfold check` exits 0 and `specfold guard` exits 0 (`0` errors, `0` warnings).
