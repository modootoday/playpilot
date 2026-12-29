---
name: agy-parallel-orchestration
description: Use when coordinating multiple parallel subagents or concurrent lanes in PlayPilot.
---

# Parallel orchestration (Tier A / Tier B)

1. Check open PRs and active branches before creating a new lane (max 3 open agent PRs targeting `main`).
2. Default to **Tier A (Integrator wave)**:
   - Assign strictly disjoint file sets to each subagent.
   - Reserve Hot Files (`Cargo.toml`, `Cargo.lock`, `spec.toml`, `AGENTS.md`, `deny.toml`, `[[sot:playpilot/crate-architecture]]`) for the Integrator only.
   - Subagents never run `push`, `pr create`, `rebase`, or `merge`.
3. Integrator reviews every diff, runs `specfold check && specfold guard` and `cargo test --workspace` once on the integrated tree, pushes one branch, and opens one PR.
4. Respect Autonomy Levels `A0`/`A1`/`A2` and never touch foreign branches.
