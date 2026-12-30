---
id: sot:playpilot/ai-provider-isolation
title: Permanent 3-provider AI role isolation, crate ownership, and merge gate
status: active
created: 2026-12-30T00:00:00Z
updated: 2026-12-30T14:26:00Z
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

Version 0.4.0. Normative isolation contract assigning **strictly disjoint, crate-level responsibilities, file ownership, and merge authority** across **Codex** (`P-codex`) and **Antigravity** (`P-agy`) in `modootoday/playpilot`. Per owner directive (2026-12-30), **Claude (`P-claude`)** is inactive and its former crate lane has been transferred to **Codex (`P-codex`)**.

## Rule

### 1. Provider isolation model (crate-level ownership)

Each active AI provider owns whole crates and cohesive domains matched to its responsibilities, eliminating shared `lib.rs` bottlenecks across providers:

| Provider | ID | Branch prefix | Status & model focus | Permanent R&R | Merge authority |
|----------|----|---------------|----------------------|---------------|-----------------|
| **Claude** | `P-claude` | `claude/` | **Inactive / Transferred to `P-codex`** | Former lane (`pp-render`, `pp-anim`, `pbr-showcase`, `site/` CSS/Sass) transferred to `P-codex` per owner directive; prefix reserved for history/reactivation | None while inactive |
| **Codex** | `P-codex` | `codex/` | Active — OpenAI Codex / GPT-5.x reasoning | **3D Geometry, Procedural World, Navigation, Binary Asset Codecs, Offline Cooker, 3D Graphics, Shading, Atmosphere, Animation Lookdev & Visual Showcase** (`pp-assets`, `pp-world`, `pp-nav` excl. `abi.rs`, `tools/pp-cook`, `pp-render`, `pp-anim`, `pbr-showcase`, `site/` CSS/Sass) | PR + green `ci / run` only (**never self-merges**) |
| **Antigravity** | `P-agy` | `agy/` | Active — Gemini Neon / Carbon / Helium | **Core Kernel Stability, RHI/Physics/Audio/Script/IO, AI Studio Core, C-ABI Locks, Governance, CI/CD & `main` Integrator** (`pp-base`, `pp-jobs`, `pp-ecs`, `pp-rhi`, `pp-physics`, `pp-nav/src/abi.rs`, `pp-audio`, `pp-script`, `pp-io`, `pp-editor`, `souls-sandbox`, manifests, `.spec/`, `.agents/`, `.claude/`, `.github/`, `scripts/`, `docs/`, `site/` content) | Integrator squash-merge on `A0` after green `ci / run` + up-to-date `main`; `A1`/`A2` owner-gated |

### 2. Exclusive path boundaries

1. **`claude` (`P-claude`, inactive / transferred to `P-codex`):**
   - No active exclusive paths while transferred. Do not edit files under `claude/` without explicit owner reactivation.
2. **`codex` (`P-codex`):**
   - `crates/pp-assets/**` (excluding `Cargo.toml`)
   - `crates/pp-world/**` (excluding `Cargo.toml`)
   - `crates/pp-nav/**` (excluding `Cargo.toml` and `crates/pp-nav/src/abi.rs`)
   - `tools/pp-cook/**` (excluding `Cargo.toml`)
   - `crates/pp-render/**` (excluding `Cargo.toml`; transferred from `P-claude`)
   - `crates/pp-anim/**` (excluding `Cargo.toml`; transferred from `P-claude`)
   - `samples/pbr-showcase/**` (excluding `Cargo.toml`; transferred from `P-claude`)
   - `site/assets/css/**`, `site/_sass/**` (transferred from `P-claude`)
3. **`antigravity` (`P-agy`):**
   - `crates/pp-base/**`, `crates/pp-jobs/**`, `crates/pp-ecs/**`
   - `crates/pp-rhi/**`, `crates/pp-physics/**`, `crates/pp-nav/src/abi.rs`, `crates/pp-audio/**`, `crates/pp-script/**`, `crates/pp-io/**`
   - `crates/pp-editor/**`, `samples/souls-sandbox/**`
   - All `Cargo.toml` manifests (`Cargo.toml`, `crates/*/Cargo.toml`, `tools/*/Cargo.toml`, `samples/*/Cargo.toml`), `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.gitignore`, `.gitmodules`, `.gitattributes`, `.spec/**`, `.agents/**`, `.claude/**`, `.github/**`, `AGENTS.md`, `CLAUDE.md`, `CODEX.md`, `GEMINI.md`, `scripts/**`, `docs/**`, `third_party/**`, root OSS files, and `site/` non-styling content.

### 3. Separation of merge authority (Integrator Gate)

1. **No direct pushes to `main`:** Enforced by GitHub ruleset `main-history` (`30811006`, `bypass_actors: []`, `squash` only, `required_linear_history`, `strict_required_status_checks_policy: true`, required check `"ci / run"`).
2. **Codex MUST NOT merge any PR into `main`** (likewise historical `claude/*` PRs). Non-integrator providers branch `<provider>/<lane>/<slug>`, pass local checks, open a PR with `Provider: codex`, verify `ci / run` (native + `wasm32` WebGPU) is `SUCCESS`, and leave merge execution to the Integrator Gate.
3. **Antigravity (`P-agy`) acts as the `main` Integrator for Level `A0` PRs** only after verifying:
   - modified paths respect the author provider's exclusive crate boundary (or carry `Provider-Override: approved-by-owner`),
   - branch is rebased onto latest `origin/main` (`strict_required_status_checks_policy: true`),
   - required check `ci / run` (including `specfold`, `fmt`, native + `wasm32` `clippy`, tests, `cargo-deny`, headless smokes) is `SUCCESS`, and
   - no open regression or private-leak defect exists.
4. **Level `A1` PRs** (governance SoTs, rules, workflows, Cargo deps, MSRV, `Provider-Override: approved-by-owner`) require metrics in the PR body and owner review; **Level `A2` actions** (rulesets, secrets, visibility flips, SemVer tags, `crates.io` publish, deleting foreign branches) require explicit owner sign-off.

### 4. Forbidden cross-boundary mutations and handoff protocol

1. A provider MUST NOT edit files owned by another provider.
2. When a task requires a cross-boundary contract change (for example, Claude needs a new dependency in `Cargo.toml` or a new `pp-editor` UI hook, or Codex needs a new C-ABI field in `pp-nav/src/abi.rs`), the requesting provider stops before editing the foreign file and posts a concise handoff summary naming:
   - target provider (`claude`, `codex`, or `antigravity`),
   - target path(s) and minimal trait/struct/ABI/dependency contract needed, and
   - verification command expected from the owning provider.
3. Owner-authorized cross-boundary integration edits require the explicit PR body or commit trailer:
   - `Provider-Override: approved-by-owner` (Level `A1`, documented justification required).

## Why

Whole-crate ownership removes single-file `lib.rs` contention between visual lookdev, procedural/codec engineering, and core systems stability. Separating PR authoring from `main` squash-merging under strict GitHub branch protection prevents merge races and unverified regressions during autonomous multi-provider goal execution.

## Verification

Manual:

1. Every PR uses its provider branch prefix (`claude/`, `codex/`, `agy/`), modifies only owned paths unless `Provider-Override: approved-by-owner` is present, and passes `ci / run` (native + `wasm32` WebGPU).
2. GitHub ruleset `30811006` (`main-history`) reports `enforcement: active`, `bypass_actors: []`, `strict_required_status_checks_policy: true`, and required check `"ci / run"`.
3. `specfold check` and `specfold guard` exit 0.
