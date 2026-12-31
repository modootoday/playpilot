# Parallel agent, main protection, and PR governance

Owning SoTs: [[sot:playpilot/agy-automated-development]], [[sot:playpilot/ai-provider-isolation]].

## Must

- Use fresh task-scoped branches `<provider>/<lane>/<slug>` (`agy|claude|codex` / `feat|fix|refactor|docs|test|verify|gov|int|revert`).
- Respect permanent crate-level provider boundaries (rule `97-ai-provider-isolation`) and Hot-File Locks (all `Cargo.toml`, `Cargo.lock`, `spec.toml`, `AGENTS.md`, `deny.toml`, `[[sot:playpilot/crate-architecture]]`, `**/abi.rs`).
- Zero-orphan invariant: open a Draft or Ready PR in the same turn as pushing a `<provider>/*` branch.
- Cap open agent PRs targeting `main` at **3** (one wave per provider lane).
- Satisfy GitHub ruleset `main-history` (`30811006`): PR + squash-only merge, linear history, rebased onto latest `origin/main` (`strict_required_status_checks_policy: true`), and green required check `ci / run` (native + `wasm32` WebGPU clippy).
- Respect Integrator merge gate: **Codex (`P-codex`, sole active owner & `A0` `main` Integrator as of 2026-12-31)** enables auto-merge (`gh pr merge <PR> --auto --squash --delete-branch`) on verified `A0` PRs; `A1`/`A2` require owner approval. Reactivated `claude/*` or `agy/*` lanes follow [[sot:playpilot/ai-provider-isolation]].
- Mandatory branch cleanup: rely on `delete_branch_on_merge=true` on GitHub, keep `git config fetch.prune true`, run `git fetch --prune origin` and delete merged local `<provider>/*` branches immediately after merge, and isolate concurrent providers in separate `git worktree` directories.
- Include `Summary`, `Parallel Lease` (with `Provider`), `Verification`, and `Class` (`A0`/`A1`/`A2`) in every PR body.

## Must not

- Push `main`, tags, or another provider's branch.
- Merge with failing/missing `ci / run` or stale base behind `origin/main`.
- Execute Level `A2` actions (rulesets, secrets, visibility flips, releases, deleting foreign branches) without explicit owner approval.
