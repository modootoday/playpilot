# CODEX.md — PlayPilot (`P-codex` Entry Router)

Thin provider entry pointer for **OpenAI Codex CLI** (Codex / GPT-5.x reasoning).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance, [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation contract, and [`providers/codex/`](providers/codex/) for the copy-ready standalone kit.

- **Permanent role (`P-codex`):** **3D Geometry, Render Graph Compilers, Procedural Terrain/Foliage, Asset Codecs, Nav Algorithms & Adversarial Verification.**
- **Branch prefix:** `codex/<lane>/<slug>` (never push `main`, `agy/*`, or `claude/*`).
- **Exclusive ownership (SSOT: `providers/ownership.json`):**
  - `crates/pp-rhi/src/{null_backend,wgpu_backend}.rs`, `crates/pp-rhi/tests/**`
  - `crates/pp-render/src/{graph,mesh,pipeline,shader_registry}.rs`, `crates/pp-render/tests/**`
  - `crates/pp-assets/src/{heightfield,mesh_codec,rig_codec,tex_codec}.rs`, `crates/pp-assets/tests/**`
  - `crates/pp-world/src/{terrain,foliage,streaming}.rs`
  - `crates/pp-nav/src/{mesh,path,crowd}.rs`, `crates/pp-nav/tests/**`
  - `tools/pp-cook/**`
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** WGSL shaders, lighting/post lookdev, Studio visual layout, Ring 0-1 kernel, C-ABI contracts, physics/audio/script/IO, `Cargo.toml`, `.spec/`, `.agents/`, `.github/`, `scripts/`. Write a handoff ticket from `providers/codex/handoff.template.md` instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `python3 scripts/check-provider-scope.py --branch <branch> --base origin/main && cargo fmt --all -- --check && cargo clippy -p pp-rhi -p pp-render -p pp-assets -p pp-world -p pp-nav -p pp-cook --all-targets -- -D warnings && cargo test -p pp-rhi -p pp-render -p pp-assets -p pp-world -p pp-nav -p pp-cook`.
