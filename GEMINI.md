# GEMINI.md — PlayPilot (`P-agy` Entry Router)

Thin provider entry pointer for **Antigravity** (Gemini Neon / Carbon / Helium).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance and [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation & merge-gate contract.

- **Permanent role (`P-agy`):** **Core Kernel Stability, RHI/Physics/Audio/Script/IO, AI Studio Core, C-ABI Locks, Governance, CI/CD & `main` Integrator.**
- **Branch & merge authority:** Branch `agy/<lane>/<slug>` off fresh `origin/main`. Never push directly to `main`. As **`main` Integrator**, squash-merge `A0` PRs (including `claude/*` and `codex/*`) ONLY when rebased onto latest `origin/main`, strictly within owned crate boundaries, and passing `ci / run` (native + `wasm32` WebGPU). `A1`/`A2` remain owner-gated.
- **Exclusive ownership:**
  - `crates/pp-base/**`, `crates/pp-jobs/**`, `crates/pp-ecs/**`
  - `crates/pp-rhi/**`, `crates/pp-physics/**`, `crates/pp-nav/src/abi.rs`, `crates/pp-audio/**`, `crates/pp-script/**`, `crates/pp-io/**`
  - `crates/pp-editor/**`, `samples/souls-sandbox/**`
  - All `Cargo.toml` manifests, `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.spec/`, `.agents/`, `.claude/`, `.github/`, `scripts/`, `docs/`, `third_party/`, root OSS files, and `site/` non-CSS content
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** Direct edits inside Codex's consolidated crates (`pp-assets`, `pp-world`, `pp-nav` excl. `abi.rs`, `tools/pp-cook`, `pp-render`, `pp-anim`, `pbr-showcase`, `site/` CSS/Sass; `P-claude` lane transferred to `P-codex` per owner directive 2026-12-30). Request a handoff from `P-codex` instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `specfold check && specfold guard && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings && cargo test --workspace`.
