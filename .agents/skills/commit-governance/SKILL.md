---
name: commit-governance
description: Use when preparing commits, branches, or Pull Requests in PlayPilot.
---

# Commit and PR governance

1. Confirm you are on a fresh task branch `agy/<lane>/<slug>` (never `main`).
2. Split commits cleanly by concern (Spec-first order, rule `27`):
   - `docs(spec): ...` for `.spec/` and `spec.toml`
   - `chore(agents): ...` for `AGENTS.md`, `CLAUDE.md`, `.agents/`, `.claude/`
   - `chore(oss): ...` or `feat(<crate>): ...` for code, OSS files, and CI
3. Keep subjects English Conventional Commits, <= 72 chars, with zero Hangul and zero WIP markers.
4. Run the local pre-push gate: `specfold check && specfold guard` plus scoped Cargo checks.
5. Push your branch and open a PR in the same turn with `Summary`, `Parallel Lease`, `Verification`, and `Class` (`A0`/`A1`/`A2`).
