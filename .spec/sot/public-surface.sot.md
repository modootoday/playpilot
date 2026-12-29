---
id: sot:playpilot/public-surface
title: Public surface, OSS license, and supply-chain policy
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [public, oss, license, security, supply-chain, honesty]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
    - sot:playpilot/language-english-only
    - sot:playpilot/agent-governance
  governs:
    - README.md
    - CONTRIBUTING.md
    - SECURITY.md
    - CODE_OF_CONDUCT.md
    - LICENSE
    - LICENSE-MIT
    - LICENSE-APACHE
    - deny.toml
---

# Public surface, OSS license, and supply-chain policy

Version 0.1.0. Normative rules for **PlayPilot**'s public open-source surface, dual licensing, security reporting, and dependency hygiene.

## Rule

### 1. Human-readable vs Agent-governance lanes

| Lane | Paths | Audience | Tone |
|------|-------|----------|------|
| **Human-readable** | `README.md`, `docs/`, `LICENSE*`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, crate docs | External users & contributors | Plain, accurate engineering prose; zero internal process folklore |
| **Agent-governance** | `AGENTS.md`, `CLAUDE.md`, `.agents/`, `.claude/`, `.spec/` | Maintainers & coding agents | Precise IDs, contracts, dependency rings, verification rules |

### 2. License and contributor grant

1. Root SPDX license is **`MIT OR Apache-2.0`**, matching `Cargo.toml` `workspace.package.license`.
2. Root carries `LICENSE` (selector), `LICENSE-MIT`, and `LICENSE-APACHE`.
3. Contributions submitted to PlayPilot are accepted under the same dual license (`CONTRIBUTING.md`).

### 3. Supply-chain firewall (`deny.toml`)

4. Every dependency in the Cargo graph MUST use a permissive open-source license listed in `deny.toml`. GPL, LGPL, AGPL, and proprietary/non-commercial crates are denied.
5. Wildcard version requirements (`*`) and unknown git/registry sources are denied.
6. `cargo deny check` runs in CI once dependencies are present and on every dependency bump.

### 4. Secrets, privacy, and claim honesty

7. Never commit secrets, API keys, private certificates, signing material, `.env*` files, or `.spec.local/` scratch.
8. Security vulnerabilities are reported privately via GitHub Security Advisories (`SECURITY.md`), never in public issues.
9. Public copy MUST NOT advertise unverified frame-rate claims, AAA parity, or comparisons against third-party engines without reproducible, committed benchmark receipts.

### 5. External third-party CC0 test assets (`gitlink`)

10. External third-party 3D model, texture, rigging, and animation test repositories MUST be referenced strictly as **pinned Git submodules (`gitlink`, mode `160000`, `shallow = true`)** under `third_party/<name>`. Raw binary assets from third-party repositories MUST NEVER be copied or committed directly into PlayPilot's Git history.
11. Every external test asset consumed by automated tests or samples MUST be listed in `third_party/cc0-manifest.toml` with verified `license = "CC0-1.0"` and upstream license proof. Mixed-license repositories (such as `KhronosGroup/glTF-Sample-Assets`) MUST enforce a strict sparse-checkout and manifest allowlist rejecting non-CC0 assets (`DamagedHelmet`, `Sponza`, `BrainStem`, `Fox`, etc.).

## Why

PlayPilot is designed to become public open source. Enforcing license purity, secret hygiene, and honest communication from commit one keeps the git history safe to publish at any moment.

## Verification

1. `specfold guard` passes `secrets-and-credentials`, `secret-file-patterns`, `local-tier`, and `hangul-ban`.
2. `LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, and `deny.toml` match `MIT OR Apache-2.0`.
3. `README.md` accurately marks implemented vs planned crates.
