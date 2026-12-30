# AI provider role isolation & merge gate

Owning SoT: [[sot:playpilot/ai-provider-isolation]].

## Must

- Operate strictly inside your provider's exclusive **crate-level** ownership boundary:
  - **Claude (`claude/*`):** **Inactive / Transferred to `P-codex`** (do not edit without explicit owner reactivation).
  - **Codex (`codex/*`):** `crates/pp-assets/**`, `crates/pp-world/**`, `crates/pp-nav/**` (excl. `crates/pp-nav/src/abi.rs`), `tools/pp-cook/**`, `crates/pp-render/**`, `crates/pp-anim/**`, `samples/pbr-showcase/**`, `site/assets/css/**`, `site/_sass/**` (excl. `Cargo.toml`).
  - **Antigravity (`agy/*`):** `crates/pp-base/**`, `crates/pp-jobs/**`, `crates/pp-ecs/**`, `crates/pp-rhi/**`, `crates/pp-physics/**`, `crates/pp-nav/src/abi.rs`, `crates/pp-audio/**`, `crates/pp-script/**`, `crates/pp-io/**`, `crates/pp-editor/**`, `samples/souls-sandbox/**`, all `Cargo.toml` manifests, governance, CI/Pages/docs, and `main` Integrator.
- Respect merge separation: **Codex opens PRs and verifies green `ci / run`, never self-merges into `main`.** Only **Antigravity (`P-agy` Integrator)** squash-merges `A0` PRs; `A1`/`A2` are owner-gated.
- When needing a change outside your boundary, stop and request a handoff from the owning provider naming the target path, contract, and verification command.

## Must not

- Push directly to `main`, bypass `ci / run`, or merge a branch not up to date with `main`.
- Edit another provider's owned files without an explicit owner-approved `Provider-Override: approved-by-owner` trailer (Level `A1`).
- Use another provider's branch prefix (`claude/*`, `codex/*`, `agy/*`).
