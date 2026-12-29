---
id: sot:playpilot/agent-governance
title: Agent governance and Specfold classification
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [agents, governance, specfold, classification, honesty]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
    - sot:playpilot/language-english-only
    - sot:playpilot/conventions-inherit
  governs:
    - AGENTS.md
    - CLAUDE.md
    - .agents/
    - .claude/
    - spec.toml
---

# Agent governance and Specfold classification

Version 0.1.0. Normative process canon for how AI agents and human maintainers use `AGENTS.md`, `.agents/`, `.claude/`, and `.spec/` in **PlayPilot**.

## Rule

### AGENTS.md is a router, not a second SoT

1. Root `AGENTS.md` MUST stay compact (<= 12 KiB, enforced by `spec.toml` guard `ai-entry-size`): mission, hard constraints, progressive-disclosure table, Done means, and ambiguity rule.
2. Normative intent lives in `.spec/sot/` and `.spec/adr/`. When `AGENTS.md` and an owning SoT disagree, the owning SoT wins.
3. `.agents/` is the sole editable source for rules, skills, and role agents; `.claude/{rules,skills,agents}` MUST remain an exact mirror (`copy_of` in `spec.toml`).

### Directory classification map

| Bucket | Path | Tracked? | Purpose |
|--------|------|----------|---------|
| **SoT** | `.spec/sot/*.sot.md` | Yes (public) | Normative MUST/MAY contracts |
| **ADR** | `.spec/adr/*.adr.md` | Yes (public) | Accepted architectural decisions |
| **Plan** | `.spec/plan/*.plan.md` | Yes (public) | Scoped executable implementation plans |
| **Research** | `.spec/research/*.research.md` | Yes (public) | Technical surveys and references |
| **Evidence** | `.spec/evidence/<id>/` | Yes (scrubbed) | Non-secret benchmark and verification receipts |
| **Agent assets** | `.agents/` (mirrored to `.claude/`) | Yes (public) | Numbered rules, skills, role perspectives |
| **Human docs** | `README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `docs/` | Yes (public) | Contributor and user-facing guides |
| **Local scratch** | `.spec.local/` | **Never** | Private drafts, dumps, machine notes |
| **Trash** | `.specfold/trash/` | **Never** | Specfold delete backups |

Note on Specfold rule `S3`: every file directly under `.spec/` MUST live inside a recognized document type directory (`sot/`, `adr/`, `plan/`, `research/`, `evidence/`). Do not place loose `README.md` or untyped notes directly at `.spec/`.

### SoT Version vs Cargo release

4. A body line `Version x.y.z` inside a SoT tracks **document normative revisions only**, NOT the Cargo workspace / git tag release (`Cargo.toml` `workspace.package.version`).
5. Bump SoT `Version` only when normative MUST/MAY meaning changes (`+0.0.1` additive clarification, `+0.1.0` superseding change). Use frontmatter `updated:` for typo fixes, links, or status updates.

### Spec-first commit order and honesty

6. When normative meaning changes, land `.spec/` commits **before** implementation commits. One concern per commit.
7. **Evidence honesty:** Never label `Design`, `Stub`, or `Partial` work as `Claimed`, `Verified`, or `PASS`. Always report exact commands run and distinguish host checks from platform/GPU/clean-room receipts.

### Specfold loop

8. Before changing governed files: run `specfold context <path>`. Before completing a docs/spec/governance slice: run `specfold check` and `specfold guard`.

## Why

Clear separation of public brain (`.spec/`), agent process (`.agents/`), human docs (`docs/`), and local scratch (`.spec.local/`) prevents secret leaks, competing SoTs, and unverified status claims.

## Verification

1. `specfold check` exits 0 with zero errors.
2. `specfold guard` exits 0 with zero errors.
3. `.claude/` directories match `.agents/` (`specfold assets` clean).
