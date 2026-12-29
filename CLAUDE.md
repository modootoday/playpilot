# CLAUDE.md — PlayPilot (`P-claude` Entry Router)

Thin provider entry pointer for **Claude Code** (Claude Opus / Sonnet).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance and [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation contract.

- **Permanent role (`P-claude`):** **3D Graphics, Shading, Art Direction, Animation Lookdev & Studio Visual UX.**
- **Branch prefix:** `claude/<lane>/<slug>` (never push `main`, `agy/*`, or `codex/*`).
- **Exclusive ownership:**
  - `crates/pp-render/src/shaders/**`
  - `crates/pp-render/src/{atmosphere,csm,gpu_renderer,particles,post,skinning,textures}.rs`
  - `crates/pp-anim/src/{pose,ik,spring_bone}.rs`
  - `crates/pp-editor/src/{egui_overlay,panels}.rs`
  - `samples/pbr-showcase/src/**`, `samples/souls-sandbox/src/game/{renderer_bridge,world_builder}.rs`
  - `site/assets/css/**`, `site/_sass/**`
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** Ring 0-1 kernel, C-ABI seams, physics/audio/script/IO, `pp-cook`, codecs, `Cargo.toml`, `.spec/`, `.agents/`, `.github/`, `scripts/`. Request a handoff from the owning provider instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `cargo fmt --all -- --check && cargo clippy -p pp-render -p pp-anim -p pp-editor -p pbr-showcase --all-targets -- -D warnings && cargo test -p pp-render -p pp-anim -p pp-editor -p pbr-showcase`.
