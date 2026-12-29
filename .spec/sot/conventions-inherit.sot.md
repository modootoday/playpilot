---
id: sot:playpilot/conventions-inherit
title: Conventions inherit (sibling reference map)
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [conventions, inherit, specfold, reference]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
    - sot:playpilot/language-english-only
---

# Conventions inherit (sibling reference map)

Version 0.1.0. Normative pointer map declaring which governance and engineering practices **PlayPilot** adopts from sibling ModooToday repositories — by reference, without copying mega ledgers.

## Rule

### Cite, do not fork

1. PlayPilot MUST keep its own thin domain SoTs under `.spec/sot/` rather than duplicating sibling governance ledgers wholesale.
2. Because PlayPilot will become a **public open-source** repository, tracked docs MUST remain self-contained for external contributors while maintainers may consult sibling workspaces locally.

### Reference map

| Concern | Sibling reference | PlayPilot owning SoT |
|---------|-------------------|----------------------|
| Specfold discipline, English-only, AGENTS router, `agy/*` PR workflow | `modootoday/arks` (`AGENTS.md`, `.spec/sot/agent-governance.sot.md`, `.spec/sot/agy-automated-development.sot.md`) | [[sot:playpilot/agent-governance]], [[sot:playpilot/agy-automated-development]] |
| Specfold 0.7.2 mechanical guards & `.claude/` `copy_of` sync | `modootoday/steam.ws.root` (`spec.toml`) | `spec.toml` |
| Deterministic 60Hz sim separation & script sandbox discipline | `modootoday/steam.ws.root` (`.spec/sot/engine-and-runtime-governance.sot.md`) | [[sot:playpilot/runtime-and-scripting-invariants]] |
| Zero-cost dynamic CI runner label & timeout guard | `modootoday/x.ws.github` (`rules/AGENTS.md`) | `.github/workflows/ci.yml` |
| Open-source dual license & supply-chain `deny.toml` | `modootoday/arks` (`LICENSE*`, `deny.toml`) | [[sot:playpilot/public-surface]] |
| Rust structural conventions (bottom-up, SRP, no flat dumps) | `humanymous` (`.agents/rules/10-rust-conventions.md`, `.spec/sot/structural-development.sot.md`) | [[sot:playpilot/structural-conventions]] |

## Why

Pointing to proven org patterns keeps governance consistent across ModooToday repositories while ensuring PlayPilot stands cleanly on its own as a public OSS project.

## Verification

Manual:

1. No mega convention ledger is pasted from sibling repositories into `.spec/sot/`.
2. External contributors can understand and run every PlayPilot rule/check using files inside this repository alone.
