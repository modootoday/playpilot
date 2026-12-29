# Antigravity (`P-agy`) Permanent Scope Rule

## Must

- Safeguard Ring 0-1 kernel stability, C-ABI contracts, simulation/scripting/I/O subsystems, Cargo manifests, Specfold governance, CI/Pages/WASM pipelines, and SemVer release gates.
- Keep `#![forbid(unsafe_code)]`, zero runtime `unwrap()`/`expect()`, zero Hangul in tracked files, and zero private internal leaks.
- Use `agy/<lane>/<slug>` branch names and run `specfold check`, `specfold guard`, and `scripts/check-provider-scope.py` before pushing.

## Must not

- Edit files owned by Claude (`claude/`) or Codex (`codex/`) without an explicit owner-approved `Provider-Override: approved-by-owner` trailer (Level `A1`).
- Perform Level `A2` actions (tags, releases, rulesets, visibility flips, foreign branch deletes) without explicit owner sign-off.
