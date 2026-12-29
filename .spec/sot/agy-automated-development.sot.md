---
id: sot:playpilot/agy-automated-development
title: Automated and parallel agent development governance
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-30T00:00:00Z
owners: [role:engine-owner]
tags: [agy, parallel, branches, pull-requests, autonomy, ci]
verify: manual
rel:
  depends_on:
    - sot:playpilot/agent-governance
    - sot:playpilot/language-english-only
    - sot:playpilot/public-surface
  governs:
    - .agents/rules/96-agy-parallel-governance.md
    - .github/PULL_REQUEST_TEMPLATE.md
    - .github/workflows/ci.yml
---

# Automated and parallel agent development governance

Version 0.2.0. Normative workflow for branch lifecycle, parallel lanes, Pull Requests, and autonomy levels in `modootoday/playpilot`.

## Rule

### 1. Branch taxonomy and zero-orphan invariant

1. Every task branch follows: `<provider>/<lane>/<slug>` where:
   - `<provider>` is one of: `agy` (Antigravity), `claude` (Claude), or `codex` (Codex) — see [[sot:playpilot/ai-provider-isolation]] for permanent file ownership boundaries.
   - `<lane>` is one of: `feat`, `fix`, `refactor`, `docs`, `test`, `verify`, `gov`, `int`, `revert`.
   - `<slug>` is lowercase ASCII kebab-case (3–48 chars).
2. **1:1 Branch-to-PR binding:** One branch maps to one Pull Request. Delete branches on merge.
3. **Zero-orphan rule:** Pushing a `<provider>/*` branch MUST be followed in the same turn by opening a Draft or Ready PR.
4. **Push scope:** Agents push only their own `<provider>/<lane>/<slug>` branch — never `main`, release tags, or foreign branches.
5. **Linear history:** Rebase onto `origin/main` using `--force-with-lease=<branch>:<expected-sha>`. Never use plain `--force`.

### 2. Ownership lanes and hot-file locks

At most **3 open agent PRs** targeting `main` may exist concurrently. Two open PRs MUST NOT claim the same Ownership Lane or modify the same Hot File simultaneously.

| Lane ID | Path scope |
|---------|------------|
| `L-core` | `crates/pp-base/`, `crates/pp-jobs/`, `crates/pp-ecs/`, `crates/pp-assets/` |
| `L-render` | `crates/pp-rhi/`, `crates/pp-render/` |
| `L-sim` | `crates/pp-physics/`, `crates/pp-nav/`, `crates/pp-anim/`, `crates/pp-audio/` |
| `L-world` | `crates/pp-world/` |
| `L-script` | `crates/pp-script/`, `crates/pp-io/` |
| `L-tools` | `crates/pp-editor/`, `tools/pp-cook/`, `samples/` |
| `L-gov` | `.spec/`, `.agents/`, `.claude/`, `AGENTS.md`, `CLAUDE.md`, `docs/`, `.github/`, root OSS files |

**Hot-File Lock List (Integrator-serialized):** `Cargo.toml`, `Cargo.lock`, `spec.toml`, `AGENTS.md`, `deny.toml`, `.spec/sot/crate-architecture.sot.md`.

### 3. Two-tier parallelism

- **Tier A (default — Integrator wave):** One session dispatches subagents on strictly disjoint files, reviews diffs, reconciles hot files, runs the pre-push gate once, pushes one branch, and opens one PR. Subagents never push or merge.
- **Tier B (cross-session concurrent lanes):** Allowed only when open PRs < 3, Ownership Lanes are disjoint, and Hot Files do not collide.

### 4. Autonomy levels

| Level | Process | Examples |
|-------|---------|----------|
| **A0 Auto** | Open PR, pass required CI | Crate implementations, unit tests, samples, docs, patch/minor bumps |
| **A1 Measured** | Apply `needs-human`, record verification metrics in PR body | `.github/workflows/**`, `.agents/rules/**`, governance SoTs, `AGENTS.md`, `LICENSE*`, `SECURITY.md`, new external deps / MSRV bumps |
| **A2 Owner** | Stop before mutating; propose plan/patch in Korean chat or `needs-owner` issue | Repository rulesets/settings, secrets, visibility flips (private -> public), tags/releases/publishing, deleting foreign branches |

### 5. Local pre-push gate

Before pushing any `agy/*` branch:

1. `specfold check` and `specfold guard` exit 0.
2. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` exit 0 (when Cargo/Rust files change).
3. Zero Hangul characters, zero secrets, Conventional Commit subjects (<= 72 chars), zero merge commits in topic branch.

### 6. CI runner standard

GitHub Actions workflows use `runs-on: ${{ vars.CI runner configuration || 'ubuntu-latest' }}` and `timeout-minutes: 10` per job, triggering on `pull_request: branches: [main]` and `workflow_dispatch` (no duplicate `push: [main]` runs).

## Why

Disciplined branching, bounded lanes, and explicit autonomy levels allow multiple AI agents and human contributors to ship continuously without clobbering shared files or leaking unreviewed changes.

## Verification

Manual:

1. Every remote `agy/*` branch has a corresponding PR.
2. PR body contains `Summary`, `Parallel Lease`, `Verification`, and `Class` sections.
3. `.github/workflows/ci.yml` matches the dynamic runner and timeout rules.
