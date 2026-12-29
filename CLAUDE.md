# CLAUDE.md — PlayPilot (`P-claude` Entry Router)

Thin provider entry pointer for **Claude Code** (Claude Opus / Sonnet).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance and [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation & merge-gate contract.

- **Permanent role (`P-claude`):** **3D Graphics, Shading, Atmosphere, Animation Lookdev & Visual Showcase.**
- **Branch & merge authority:** Branch `claude/<lane>/<slug>` off fresh `origin/main`, open PR with green `ci / run` (native + `wasm32`). **Never push to `main` and never self-merge** — leave `main` squash-merge to the **Antigravity Integrator (`P-agy`)** or owner.
- **Exclusive crate ownership (excluding `Cargo.toml`):**
  - `crates/pp-render/**`
  - `crates/pp-anim/**`
  - `samples/pbr-showcase/**`
  - `site/assets/css/**`, `site/_sass/**`
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** All other crates (`pp-base`, `pp-jobs`, `pp-ecs`, `pp-assets`, `pp-rhi`, `pp-physics`, `pp-nav`, `pp-audio`, `pp-script`, `pp-io`, `pp-world`, `pp-editor`, `tools/pp-cook`, `samples/souls-sandbox`), all `Cargo.toml` manifests, `spec.toml`, `.spec/`, `.agents/`, `.github/`, `scripts/`. Request a handoff from the owning provider instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `cargo fmt --all -- --check && cargo clippy -p pp-render -p pp-anim -p pbr-showcase --all-targets -- -D warnings && cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings && cargo test -p pp-render -p pp-anim -p pbr-showcase`.
