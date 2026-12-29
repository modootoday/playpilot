---
id: sot:playpilot/language-english-only
title: Language policy — English-only tracked text
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [language, english, hangul-ban, conventions, public]
verify: manual
rel:
  depends_on: []
  governs:
    - .agents/rules/05-english-only.md
---

# Language policy — English-only tracked text

Version 0.1.0. Normative language rule for **PlayPilot**: all authored tracked text in this repository MUST be **English only**.

**Chat with the owner (standing preference):** Agents MUST communicate with the owner in **Korean** in chat replies, briefings, questions, and summaries. Korean MUST NOT land in tracked repository files or commit/PR prose.

## Rule

### Scope (MUST be English)

1. Specfold documents under `.spec/` (SoTs, ADRs, plans, research, evidence summaries).
2. `AGENTS.md`, `CLAUDE.md`, `.agents/**`, and `.claude/**`.
3. Public documentation (`README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `docs/`).
4. Rust source comments, rustdoc, error messages, and workflow labels.
5. Commit messages and Pull Request titles/bodies.

### Allowed exceptions

6. Proper nouns and locked identifiers (`PlayPilot`, `Luau`, `modootoday`, crate/binary names).
7. Intentional multilingual **test fixtures** (e.g., localization unit tests), immutable third-party quotations, and standard Unicode punctuation/math symbols.
8. Local scratch notes under gitignored `.spec.local/` are outside tracked scope.

### Enforcement

9. `spec.toml` guard `hangul-ban` scans tracked docs, agent assets, specs, Rust source, and commit messages for Hangul characters (`[\u1100-\u11ff\u3130-\u318f\uac00-\ud7af]`).

## Why

An open-source engine intended for global contributors requires a single canonical language across code, specs, and commit history to avoid translation drift and review friction.

## Verification

Manual and automated:

1. `specfold guard` reports zero `hangul-ban` findings.
2. Spot-checks on PR titles, bodies, and commit messages confirm English-only prose.
