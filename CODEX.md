# CODEX.md — PlayPilot (`P-codex` Entry Router)

Thin provider entry pointer for **OpenAI Codex CLI** (Codex / GPT-5.x reasoning).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance and [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding ownership & merge-gate contract.

- **Permanent role (`P-codex`):** **Sole Active Full-Repository Owner & `A0` `main` Integrator** (consolidated with former `P-claude` lane on 2026-12-30 and former `P-agy` lane on 2026-12-31 per explicit owner directives).
- **Branch & merge authority:** Always branch `codex/<lane>/<slug>` off fresh `origin/main` (never push directly to `main`). As **`A0` `main` Integrator**, squash-merge `A0` PRs ONLY when rebased onto latest `origin/main` (`strict_required_status_checks_policy: true`) and passing **`ci / run`** (native + `wasm32` WebGPU). **`A1`** (governance, CI, deps, MSRV, overrides) requires metrics + owner review; **`A2`** (rulesets, secrets, visibility flips, SemVer tags, `crates.io` publish, deleting foreign branches) requires explicit owner sign-off.
- **Full repository ownership:**
  - All engine crates: `crates/pp-base/**`, `crates/pp-jobs/**`, `crates/pp-ecs/**`, `crates/pp-rhi/**`, `crates/pp-physics/**`, `crates/pp-nav/**` (incl. `src/abi.rs`), `crates/pp-audio/**`, `crates/pp-script/**`, `crates/pp-io/**`, `crates/pp-assets/**`, `crates/pp-world/**`, `crates/pp-render/**`, `crates/pp-anim/**`, `crates/pp-editor/**`
  - Tools & samples: `tools/pp-cook/**`, `samples/pbr-showcase/**`, `samples/souls-sandbox/**`
  - Manifests, governance & site: all `Cargo.toml`, `Cargo.lock`, `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.spec/**`, `.agents/**`, `.claude/**`, `.github/**`, `AGENTS.md`, `CLAUDE.md`, `CODEX.md`, `GEMINI.md`, `scripts/**`, `docs/**`, `third_party/**`, root OSS files, and all `site/**`
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `specfold check && specfold guard && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings && cargo test --workspace && cargo run -p pbr-showcase -- --headless-smoke && cargo run -p souls-sandbox -- --headless-sim-smoke`.
