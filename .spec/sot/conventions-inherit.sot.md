---
id: sot:playpilot/conventions-inherit
title: Conventions inherit (self-contained OSS governance map)
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T22:40:00Z
owners: [role:engine-owner]
tags: [conventions, inherit, specfold, reference]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
    - sot:playpilot/language-english-only
---

# Conventions inherit (self-contained OSS governance map)

Version 0.2.0. Normative map summarizing how **PlayPilot** keeps all governance, architecture, and verification rules self-contained inside this public open-source repository.

## Rule

### Self-contained open-source governance

1. PlayPilot keeps concise, domain-scoped SoTs under `.spec/sot/` rather than bloated monolithic ledgers.
2. All tracked docs, rules, and CI workflows MUST remain self-contained so external contributors can understand, build, and verify PlayPilot using files inside this repository alone.

### Governance map

| Concern | PlayPilot owning file |
|---------|-----------------------|
| Specfold discipline, English-only, AGENTS router, `agy/*` PR workflow | [[sot:playpilot/agent-governance]], [[sot:playpilot/agy-automated-development]] |
| Specfold 0.7.2 mechanical guards & `.claude/` `copy_of` sync | `spec.toml` |
| Deterministic 60Hz sim separation & script sandbox discipline | [[sot:playpilot/runtime-and-scripting-invariants]] |
| Public GitHub Actions CI (`ubuntu-latest`, `ci / run`, timeout guard) | `.github/workflows/ci.yml` |
| Open-source dual license & supply-chain `deny.toml` | [[sot:playpilot/public-surface]] |
| Rust structural conventions (bottom-up, SRP, no flat dumps) | [[sot:playpilot/structural-conventions]] |

## Why

Self-contained governance keeps onboarding straightforward for external open-source contributors and avoids leaking private workspace details into public history.

## Verification

Manual:

1. External contributors can understand and run every PlayPilot rule/check using files inside this repository alone.
2. No external private repository paths or local machine directories appear in tracked documents.
