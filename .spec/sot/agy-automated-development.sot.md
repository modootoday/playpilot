---
id: sot:playpilot/agy-automated-development
title: Automated and parallel agent development governance
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-30T14:26:00Z
owners: [role:engine-owner]
tags: [agy, claude, codex, parallel, branches, pull-requests, autonomy, ci, main-protection]
verify: manual
rel:
  depends_on:
    - sot:playpilot/agent-governance
    - sot:playpilot/ai-provider-isolation
    - sot:playpilot/language-english-only
    - sot:playpilot/public-surface
  governs:
    - .agents/rules/96-agy-parallel-governance.md
    - .github/PULL_REQUEST_TEMPLATE.md
    - .github/workflows/ci.yml
---

# Automated and parallel agent development governance

Version 0.4.0. Normative workflow for branch lifecycle, `main` protection, auto-merge & branch cleanup, provider crate lanes, Pull Requests, CI gates, and autonomy levels in `modootoday/playpilot`.

## Rule

### 1. Branch taxonomy and zero-orphan invariant

1. Every task branch follows: `<provider>/<lane>/<slug>` where:
   - `<provider>` is one of: `agy` (Antigravity), `claude` (Claude), or `codex` (Codex) — see [[sot:playpilot/ai-provider-isolation]] for permanent crate ownership and merge authority.
   - `<lane>` is one of: `feat`, `fix`, `refactor`, `docs`, `test`, `verify`, `gov`, `int`, `revert`.
   - `<slug>` is lowercase ASCII kebab-case (3–48 chars).
2. **1:1 Branch-to-PR binding:** One branch maps to one Pull Request. Delete branches on merge.
3. **Zero-orphan rule:** Pushing a `<provider>/*` branch MUST be followed in the same turn by opening a Draft or Ready PR.
4. **Push scope:** Agents push only their own `<provider>/<lane>/<slug>` branch — never `main`, release tags, or foreign branches.
5. **Linear history:** Rebase onto `origin/main` using `--force-with-lease=<branch>:<expected-sha>`. Never use plain `--force`.

### 2. `main` branch protection and merge authority (GitHub ruleset `30811006`)

The live repository ruleset **`main-history`** (`id: 30811006`, `enforcement: active`, `bypass_actors: []`) enforces:

1. **No deletion** and **no force-push** (`non_fast_forward`) on `~DEFAULT_BRANCH` (`main`).
2. **Linear history** (`required_linear_history`) with **squash-only merges** via Pull Request (`allowed_merge_methods: ["squash"]`).
3. **Required status check:** `"ci / run"` (GitHub Actions, `integration_id: 15368`) with **`strict_required_status_checks_policy: true`** (branch MUST be up to date with `main` before merging).
4. **Zero bypass actors:** No agent or human actor bypasses PR or CI checks.
5. **Merge separation:** `claude/*` and `codex/*` PRs are never self-merged; only the **Antigravity Integrator (`P-agy`)** enables auto-merge / squash-merges green `A0` PRs, while `A1`/`A2` remain owner-gated (see [[sot:playpilot/ai-provider-isolation]]).
6. **Auto-merge & mandatory branch cleanup:**
   - Repository merge settings enforce `allow_auto_merge=true`, `delete_branch_on_merge=true`, `allow_squash_merge=true`, and `allow_merge_commit=false`.
   - For eligible `A0` PRs under the Integrator Gate, enable auto-merge immediately (`gh pr merge <PR> --auto --squash --delete-branch`) so GitHub squash-merges and deletes the remote branch automatically as soon as `ci / run` passes on an up-to-date base.
   - Local cleanup is mandatory after every merge: configure `git config fetch.prune true`, run `git fetch --prune origin`, and delete the merged local `<provider>/*` branch (`git branch -D <branch>`).
   - When multiple AI providers run concurrently on the same machine, each provider MUST use its own isolated `git worktree` directory instead of sharing one checkout.

### 3. Provider lanes and hot-file locks

At most **3 open agent PRs** targeting `main` may exist concurrently (one active wave per provider lane). Two open PRs MUST NOT modify the same crate or Hot File simultaneously.

| Provider Lane | Owned scope (excluding `Cargo.toml` manifests) |
|---------------|------------------------------------------------|
| **`P-claude`** (`claude/`) | **Inactive / Transferred to `P-codex`** (historical/reserved prefix) |
| **`P-codex`** (`codex/`) | `crates/pp-assets/**`, `crates/pp-world/**`, `crates/pp-nav/**` (excl. `src/abi.rs`), `tools/pp-cook/**`, `crates/pp-render/**`, `crates/pp-anim/**`, `samples/pbr-showcase/**`, `site/assets/css/**`, `site/_sass/**` |
| **`P-agy`** (`agy/`) | `crates/pp-base/**`, `crates/pp-jobs/**`, `crates/pp-ecs/**`, `crates/pp-rhi/**`, `crates/pp-physics/**`, `crates/pp-nav/src/abi.rs`, `crates/pp-audio/**`, `crates/pp-script/**`, `crates/pp-io/**`, `crates/pp-editor/**`, `samples/souls-sandbox/**`, governance, manifests, CI/Pages/docs |

**Hot-File Lock List (`P-agy` serialized):** `Cargo.toml`, `crates/*/Cargo.toml`, `tools/*/Cargo.toml`, `samples/*/Cargo.toml`, `Cargo.lock`, `spec.toml`, `AGENTS.md`, `deny.toml`, `.spec/sot/crate-architecture.sot.md`, and all `**/abi.rs`.

### 4. Two-tier parallelism

- **Tier A (default — Integrator wave):** One session dispatches subagents on strictly disjoint files, reviews diffs, reconciles hot files, runs the pre-push gate once, pushes one branch, and opens one PR. Subagents never push or merge.
- **Tier B (cross-provider concurrent lanes):** `claude/`, `codex/`, and `agy/` run concurrently only while open PRs <= 3 and crate ownership / Hot Files remain strictly disjoint.

### 5. Autonomy levels

| Level | Process | Examples |
|-------|---------|----------|
| **A0 Auto** | Open PR, pass required `ci / run`, Integrator squash-merge | Scoped crate implementations, unit tests, samples, docs |
| **A1 Measured** | Apply `needs-human`, record verification metrics in PR body, owner review | `.github/workflows/**`, `.agents/rules/**`, governance SoTs, `AGENTS.md`, `LICENSE*`, `SECURITY.md`, new external deps / MSRV bumps, `Provider-Override: approved-by-owner` |
| **A2 Owner** | Stop before mutating; propose plan/patch in Korean chat or `needs-owner` issue | Repository rulesets/settings, secrets, visibility flips, tags/releases/publishing, deleting foreign branches |

### 6. Local pre-push gate

Before pushing any `<provider>/*` branch:

1. `specfold check` and `specfold guard` exit 0 (when specs/docs/rules change).
2. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` (or scoped owned crates + full workspace before merge) exit 0.
3. `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings` exits 0 when engine/render/sample crates change.
4. Zero Hangul characters, zero secrets, Conventional Commit subjects (<= 72 chars), zero merge commits in topic branch.

### 7. Public CI standard (`.github/workflows/ci.yml`)

1. Public CI runs job **`ci / run`** on `runs-on: ubuntu-latest` with `timeout-minutes: 25` alongside a parallel **`cross-platform`** matrix job (`ci / windows-latest`, `ci / macos-latest`, `timeout-minutes: 25`).
2. Triggers on `pull_request: branches: [main]` and `workflow_dispatch:` (no duplicate `push: branches: [main]` trigger; `pages.yml` deploys `main`).
3. Mandatory steps inside `ci / run`: `libasound2-dev` + `pkg-config`, `specfold check`, `specfold guard`, `cargo fmt --all -- --check`, native `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p pp-editor --all-targets --features native-player -- -D warnings`, `cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings`, `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, explicit `cargo build -p pp-cook`, `cargo test --workspace`, `cargo test -p pp-script --no-default-features`, five C11 `c-abi-plugin` swap suites (`pp-physics`, `pp-rhi`, `pp-audio`, `pp-io`, `pp-nav`), full `cargo deny check`, and headless smoke checks (`pbr-showcase`, `souls-sandbox`, `--playtest-telemetry`).
4. Mandatory steps inside `cross-platform` (`windows-latest`, `macos-latest`): explicit `cargo build -p pp-cook`, `cargo test --workspace`, `cargo test -p pp-script --no-default-features`, five C11 `c-abi-plugin` swap suites (`pp-physics`, `pp-rhi`, `pp-audio`, `pp-io`, `pp-nav`), and headless smokes (`pbr-showcase`, `souls-sandbox`).

## Why

Explicit `main` branch protection, strict up-to-date CI checks (covering both native and WebGPU WASM targets), crate-level provider ownership, and a single Integrator merge gate keep parallel autonomous development fast without collisions, broken browser builds, or unverified merges.

## Verification

Manual:

1. Every remote `<provider>/*` branch maps 1:1 to a PR targeting `main`.
2. Every PR body contains `Summary`, `Parallel Lease` (with `Provider`), `Verification`, and `Class` sections.
3. GitHub ruleset `30811006` matches Section 2 (`strict_required_status_checks_policy: true`, `bypass_actors: []`, required check `"ci / run"`).
4. `.github/workflows/ci.yml` matches Section 7 (`ubuntu-latest`, `timeout-minutes: 25`, PR-only + `workflow_dispatch` triggers, native/`native-player`/`native-demo`/`wasm32` clippy, `rustdoc`, `pp-cook` E2E, `wasm_vm`, 5x `c-abi-plugin`, full `cargo deny check`, and `windows-latest`/`macos-latest` matrix).
