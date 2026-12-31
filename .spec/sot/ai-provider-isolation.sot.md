---
id: sot:playpilot/ai-provider-isolation
title: Permanent 3-provider AI role isolation, crate ownership, and merge gate
status: active
created: 2026-12-30T00:00:00Z
updated: 2026-12-31T03:30:00Z
owners: [role:engine-owner]
tags: [governance, ai-providers, claude, codex, antigravity, isolation, ownership, merge-gate]
verify: manual
rel:
  depends_on:
    - sot:playpilot/agent-governance
    - sot:playpilot/agy-automated-development
    - sot:playpilot/crate-architecture
    - sot:playpilot/structural-conventions
  governs:
    - .agents/rules/97-ai-provider-isolation.md
    - .claude/rules/97-ai-provider-isolation.md
    - CLAUDE.md
    - CODEX.md
    - GEMINI.md
---

# Permanent 3-provider AI role isolation, crate ownership, and merge gate

Version 0.5.0. Normative isolation and ownership contract for `modootoday/playpilot`. Per explicit owner directives, **Claude (`P-claude`, 2026-12-30)** and **Antigravity (`P-agy`, 2026-12-31)** are inactive and their lanes have been transferred in full to **Codex (`P-codex`)**, making **`P-codex` the sole active full-repository owner and `A0` `main` Integrator**.

## Rule

### 1. Provider ownership model

| Provider | ID | Branch prefix | Status & model focus | Permanent R&R | Merge authority |
|----------|----|---------------|----------------------|---------------|-----------------|
| **Claude** | `P-claude` | `claude/` | **Inactive / Transferred to `P-codex`** | Former lane (`pp-render`, `pp-anim`, `pbr-showcase`, `site/` CSS/Sass) transferred to `P-codex` (2026-12-30); prefix reserved for history/reactivation | None while inactive |
| **Antigravity** | `P-agy` | `agy/` | **Inactive / Transferred to `P-codex`** | Former lane (`pp-base`, `pp-jobs`, `pp-ecs`, `pp-rhi`, `pp-physics`, `pp-nav/src/abi.rs`, `pp-audio`, `pp-script`, `pp-io`, `pp-editor`, `souls-sandbox`, manifests, `.spec/`, `.agents/`, `.claude/`, `.github/`, `scripts/`, `docs/`, `site/` content, and `main` Integrator) transferred to `P-codex` (2026-12-31); prefix reserved for history/reactivation | None while inactive |
| **Codex** | `P-codex` | `codex/` | **Active — Sole Full-Repository Owner** (OpenAI Codex / GPT-5.x reasoning) | **Full repository:** all `crates/pp-*`, `tools/pp-cook`, `samples/*`, all `Cargo.toml` manifests, `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.spec/`, `.agents/`, `.claude/`, `.github/`, `scripts/`, `docs/`, `third_party/`, root OSS files, `site/`, and **`A0` `main` Integrator** | Integrator squash-merge on `A0` after green `ci / run` + up-to-date `main`; `A1`/`A2` owner-gated |

### 2. Exclusive path boundaries

1. **`claude` (`P-claude`, inactive / transferred to `P-codex`):**
   - No active exclusive paths while transferred. Do not edit files under `claude/` without explicit owner reactivation.
2. **`antigravity` (`P-agy`, inactive / transferred to `P-codex`):**
   - No active exclusive paths while transferred. Do not edit files under `agy/` without explicit owner reactivation.
3. **`codex` (`P-codex`, sole active full-repository owner):**
   - `crates/**` (including `crates/pp-nav/src/abi.rs`)
   - `tools/**` (`tools/pp-cook/**`)
   - `samples/**` (`samples/pbr-showcase/**`, `samples/souls-sandbox/**`)
   - All `Cargo.toml` manifests, `Cargo.lock`, `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.gitignore`, `.gitmodules`, `.gitattributes`
   - `.spec/**`, `.agents/**`, `.claude/**`, `.github/**`, `AGENTS.md`, `CLAUDE.md`, `CODEX.md`, `GEMINI.md`, `scripts/**`, `docs/**`, `third_party/**`, root OSS files, and all `site/**` (content + CSS/Sass).

### 3. `main` protection and Integrator Gate

1. **No direct pushes to `main`:** Enforced by GitHub ruleset `main-history` (`30811006`, `bypass_actors: []`, `squash` only, `required_linear_history`, `strict_required_status_checks_policy: true`, required check `"ci / run"`).
2. **PR-only delivery:** Even as sole active owner, **Codex (`P-codex`)** always branches `codex/<lane>/<slug>` off fresh `origin/main`, passes local gates, and opens a PR with `Provider: codex`.
3. **Codex (`P-codex`) acts as the `main` Integrator for Level `A0` PRs** only after verifying:
   - branch is rebased onto latest `origin/main` (`strict_required_status_checks_policy: true`),
   - required check `ci / run` (including `specfold`, `fmt`, native + `wasm32` `clippy`, tests, `cargo-deny`, headless smokes) is `SUCCESS`,
   - if integrating any reactivated `claude/*` or `agy/*` PR, modified paths respect that provider's assigned boundary (or carry `Provider-Override: approved-by-owner`), and
   - no open regression or private-leak defect exists.
4. **Level `A1` PRs** (governance SoTs, rules, workflows, Cargo deps, MSRV, `Provider-Override: approved-by-owner`) require metrics in the PR body and **owner review**; **Level `A2` actions** (rulesets, secrets, visibility flips, SemVer tags, `crates.io` publish, deleting foreign branches) require **explicit owner sign-off**.

### 4. Reactivation and handoff protocol

1. If the owner reactivates `P-claude` or `P-agy`, update this SoT first (Level `A1`) to carve out strictly disjoint crate boundaries and restore handoff isolation before parallel edits begin.
2. Owner-authorized cross-boundary edits between reactivated providers require the explicit PR body or commit trailer:
   - `Provider-Override: approved-by-owner` (Level `A1`, documented justification required).

## Why

Consolidating sole repository ownership and `A0` `main` integration onto **Codex (`P-codex`)** matches the owner's explicit directive (2026-12-31) to run end-to-end PlayPilot development from one active lane while preserving every safety gate: PR-only squash merges, strict linear history, green `ci / run`, `A1` owner review, and `A2` owner sign-off.

## Verification

Manual:

1. Every PR uses its provider branch prefix (`codex/`, or `claude/`/`agy/` if reactivated) and passes `ci / run` (native + `wasm32` WebGPU).
2. GitHub ruleset `30811006` (`main-history`) reports `enforcement: active`, `bypass_actors: []`, `strict_required_status_checks_policy: true`, and required check `"ci / run"`.
3. `specfold check` and `specfold guard` exit 0.
