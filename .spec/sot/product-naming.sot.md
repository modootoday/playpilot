---
id: sot:playpilot/product-naming
title: Product naming and identifier lock
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [naming, brand, crates, cli, lock]
verify: manual
rel:
  depends_on: []
---

# Product naming and identifier lock

Version 0.1.0. Normative lock for **PlayPilot** brand names, package prefixes, CLI binaries, and cooked asset extensions.

## Rule

### Canonical names

| Surface | Locked identifier |
|---------|-------------------|
| Product name | **PlayPilot** (`PlayPilot Engine`) |
| Primary domain | `playpilot.io` |
| GitHub repository | `modootoday/playpilot` |
| Workspace crate prefix | `pp-*` (kebab-case, e.g., `pp-base`, `pp-rhi`, `pp-world`) |
| Primary CLI binary | `playpilot` |
| Offline asset cooker CLI | `pp-cook` |
| Cooked binary asset pack | `.pppak` |
| Binary heightfield chunk | `.ppfh` (magic header `PPHF`) |
| Specfold root owner | `playpilot` (`sot:playpilot/*`, `adr:playpilot/*`) |

### Prohibitions

1. Do not introduce retired prototype names, legacy project names, or unrelated vendor names into public identifiers, crate names, file extensions, or documentation.
2. Do not use conflicting crate prefixes outside `pp-*` inside this workspace without an accepted ADR.
3. Short crate names stay ASCII lowercase kebab-case; Rust module and symbol names follow standard snake_case / PascalCase / SCREAMING_SNAKE_CASE rules.

## Why

Stable identifiers prevent churn across Cargo manifests, scripting APIs, asset pack headers, and future public releases.

## Verification

Manual:

1. `Cargo.toml` workspace members use `pp-*`.
2. `spec.toml` `[owners] root` equals `playpilot`.
3. Public docs refer to the engine as **PlayPilot** and its domain as `playpilot.io`.
