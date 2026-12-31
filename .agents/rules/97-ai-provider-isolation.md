# AI provider role isolation & merge gate

Owning SoT: [[sot:playpilot/ai-provider-isolation]].

## Must

- Operate inside the active provider ownership contract:
  - **Claude (`claude/*`):** **Inactive / Transferred to `P-codex`** (do not edit without explicit owner reactivation).
  - **Antigravity (`agy/*`):** **Inactive / Transferred to `P-codex`** (do not edit without explicit owner reactivation).
  - **Codex (`codex/*`):** **Sole active full-repository owner & `A0` `main` Integrator** — owns all `crates/pp-*` (incl. `crates/pp-nav/src/abi.rs`), `tools/pp-cook/**`, `samples/**`, all `Cargo.toml` manifests, governance, `.spec/**`, `.agents/**`, `.claude/**`, `.github/**`, `scripts/**`, `docs/**`, `third_party/**`, root OSS files, and `site/**`.
- Respect `main` protection and merge gates: **Codex (`P-codex`)** branches `codex/<lane>/<slug>`, opens PRs, verifies green `ci / run` on an up-to-date base, and squash-merges **`A0`** PRs only; **`A1`** requires metrics + owner review and **`A2`** requires explicit owner sign-off.
- If the owner reactivates `P-claude` or `P-agy`, amend [[sot:playpilot/ai-provider-isolation]] (Level `A1`) first to re-establish disjoint crate boundaries and handoff isolation.

## Must not

- Push directly to `main`, bypass `ci / run`, or merge a branch not up to date with `main`.
- Execute Level `A2` actions (rulesets, secrets, visibility flips, SemVer tags, `crates.io` publish, deleting foreign branches) without explicit owner sign-off.
- Use another provider's branch prefix (`claude/*`, `codex/*`, `agy/*`).
- Cross another active provider's boundary (when multiple providers are active) without `Provider-Override: approved-by-owner` (Level `A1`).
