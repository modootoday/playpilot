# CODEX.md — PlayPilot (`P-codex` Entry Router)

Thin provider entry pointer for **OpenAI Codex CLI** (Codex / GPT-5.x reasoning).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance and [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation & merge-gate contract.

- **Permanent role (`P-codex`):** **3D Geometry, Procedural World, Navigation, Binary Asset Codecs, Offline Cooker, 3D Graphics, Shading, Atmosphere, Animation Lookdev & Visual Showcase** (consolidated with former `P-claude` lane per owner directive 2026-12-30).
- **Branch & merge authority:** Branch `codex/<lane>/<slug>` off fresh `origin/main`, open PR with green `ci / run` (native + `wasm32`). **Never push to `main` and never self-merge** — leave `main` squash-merge to the **Antigravity Integrator (`P-agy`)** or owner.
- **Exclusive crate ownership (excluding `Cargo.toml`):**
  - `crates/pp-assets/**`
  - `crates/pp-world/**`
  - `crates/pp-nav/**` (excluding `crates/pp-nav/src/abi.rs`)
  - `tools/pp-cook/**`
  - `crates/pp-render/**` (transferred from `P-claude`)
  - `crates/pp-anim/**` (transferred from `P-claude`)
  - `samples/pbr-showcase/**` (transferred from `P-claude`)
  - `site/assets/css/**`, `site/_sass/**` (transferred from `P-claude`)
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** All `P-agy` crates (`pp-base`, `pp-jobs`, `pp-ecs`, `pp-rhi`, `pp-physics`, `pp-audio`, `pp-script`, `pp-io`, `pp-editor`, `samples/souls-sandbox`), `crates/pp-nav/src/abi.rs`, all `Cargo.toml` manifests, `spec.toml`, `.spec/`, `.agents/`, `.claude/`, `.github/`, `scripts/`. Request a handoff from the owning provider instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `cargo fmt --all -- --check && cargo clippy -p pp-assets -p pp-world -p pp-nav -p pp-cook -p pp-render -p pp-anim -p pbr-showcase --all-targets -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings && cargo test -p pp-assets -p pp-world -p pp-nav -p pp-cook -p pp-render -p pp-anim -p pbr-showcase`.
