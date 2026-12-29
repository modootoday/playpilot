# CLAUDE.md — PlayPilot

Thin compatibility pointer for Claude-compatible tools.

Read [`AGENTS.md`](AGENTS.md) for always-on rules and progressive disclosure into `.spec/sot/`.

- **Sole editable agent asset source:** `.agents/{rules,skills,agents}/` (mirrored to `.claude/` via `specfold` `copy_of`).
- **Tracked language:** English only (rule `05-english-only`). Chat with the owner in Korean.
- **Pre-push gate:** `specfold check && specfold guard && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`.
