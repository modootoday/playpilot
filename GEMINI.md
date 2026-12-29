# GEMINI.md — PlayPilot (`P-agy` Entry Router)

Thin provider entry pointer for **Antigravity** (Gemini Neon / Carbon / Helium).

Read [`AGENTS.md`](AGENTS.md) for cross-tool governance and [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md) for the binding isolation contract.

- **Permanent role (`P-agy`):** **Core Engine Stability, Systems Architecture, C-ABI Contracts, Simulation/Scripting/I/O, Governance, Integration, CI/CD & Release Gatekeeper.**
- **Branch prefix:** `agy/<lane>/<slug>` (never push `main`, `claude/*`, or `codex/*`).
- **Exclusive ownership:**
  - Core kernel & systems (`pp-base`, `pp-jobs`, `pp-ecs`, `pp-physics`, `pp-audio`, `pp-script`, `pp-io`)
  - C-ABI contracts (`abi.rs`, `device.rs`, `handles.rs`, `lib.rs`), `pp-assets` registry/streaming, `pp-anim` graph/root-motion, `pp-world` state/netcode, `pp-editor` scene/gizmo, `souls-sandbox` core loop, Luau scripts & web runtime
  - All `Cargo.toml` manifests, `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.spec/`, `.agents/`, `.claude/`, `.github/`, `scripts/`, `docs/`, `third_party/cc0-manifest.toml`, root OSS files, and `site/` non-styling content
- **Strictly forbidden without `Provider-Override: approved-by-owner` (Level `A1`):** Direct edits inside Claude's shader/lookdev/UI lane or Codex's geometry/compiler/codec/cooker lane. Request a handoff from the owning provider instead.
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `specfold check && specfold guard && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`.
