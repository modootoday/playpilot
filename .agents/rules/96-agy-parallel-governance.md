# Parallel agent and PR governance

Owning SoTs: [[sot:playpilot/agy-automated-development]], [[sot:playpilot/ai-provider-isolation]].

## Must

- Use fresh task-scoped branches `<provider>/<lane>/<slug>` (`agy|claude|codex` / `feat|fix|refactor|docs|test|verify|gov|int|revert`).
- Respect permanent provider file boundaries (`providers/ownership.json` and rule `97-ai-provider-isolation`).
- Zero-orphan invariant: open a Draft or Ready PR in the same turn as pushing a `<provider>/*` branch.
- Cap open agent PRs targeting `main` at **3**. Keep Ownership Lanes (`L-core`, `L-render`, `L-sim`, `L-world`, `L-script`, `L-tools`, `L-gov`) and Hot Files (`Cargo.toml`, `Cargo.lock`, `spec.toml`, `AGENTS.md`, `deny.toml`, `[[sot:playpilot/crate-architecture]]`) disjoint across concurrent PRs.
- Prefer Tier A (one Integrator wave with disjoint subagents) over competing open PRs.
- Include `Summary`, `Parallel Lease` (with `Provider`), `Verification`, and `Class` (`A0`/`A1`/`A2`) in every PR body.
- Run `specfold check`, `specfold guard`, `python3 scripts/check-provider-scope.py --branch <branch> --base origin/main`, and scoped Rust checks before pushing.

## Must not

- Push `main`, tags, or another session's branch.
- Execute Level `A2` actions (rulesets, secrets, visibility flips, releases, deleting foreign branches) without explicit owner approval.
