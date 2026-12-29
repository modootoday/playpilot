# CLAUDE.md — PlayPilot (`P-claude` Entry Router)

Thin provider entry pointer for **Claude Code** (Claude Opus / Sonnet).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance, [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation contract, and [`providers/claude/`](providers/claude/) for the copy-ready standalone kit.

- **Permanent role (`P-claude`):** **3D Graphics, Shading, Art Direction, Animation Lookdev & Studio Visual UX.**
- **Branch prefix:** `claude/<lane>/<slug>` (never push `main`, `agy/*`, or `codex/*`).
- **Exclusive ownership (SSOT: `providers/ownership.json`):**
  - `crates/pp-render/src/shaders/**`
  - `crates/pp-render/src/{atmosphere,csm,gpu_renderer,particles,post,skinning,textures}.rs`
  - `crates/pp-anim/src/{pose,ik,spring_bone}.rs`
  - `crates/pp-editor/src/{egui_overlay,panels}.rs`
  - `samples/pbr-showcase/**`, `samples/souls-sandbox/src/game/{renderer_bridge,world_builder}.rs`
  - `site/assets/css/**`, `site/_sass/**`
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** Ring 0-1 kernel, C-ABI seams, physics/audio/script/IO, `pp-cook`, codecs, `Cargo.toml`, `.spec/`, `.agents/`, `.github/`, `scripts/`. Write a handoff ticket from `providers/claude/handoff.template.md` instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `python3 scripts/check-provider-scope.py --branch <branch> --base origin/main && cargo fmt --all -- --check && cargo clippy -p pp-render -p pp-anim -p pp-editor --all-targets -- -D warnings && cargo test -p pp-render -p pp-anim -p pp-editor`.
