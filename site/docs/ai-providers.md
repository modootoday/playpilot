---
title: AI Provider Isolation
description: Permanent crate-level role separation, main branch protection, CI gates, and merge authority across Codex and Antigravity.
---
# AI Provider Isolation

PlayPilot permanently isolates whole-crate ownership and merge authority across two active AI providers (`v0.4.0`, with the former `P-claude` lane transferred to `P-codex`) under strict GitHub `main` protection (`main-history` ruleset: squash-only PRs, linear history, up-to-date base required, and mandatory `ci / run` covering native, C-ABI, `wasm_vm`, `rustdoc`, and `wasm32` WebGPU checks).

## Provider Matrix

| Provider | Branch Prefix | Exclusive Crates (excl. `Cargo.toml`) | Merge Authority | Entry Pointer |
| --- | --- | --- | --- | --- |
| **Codex** (`P-codex`) | `codex/` | `pp-assets`, `pp-world`, `pp-nav` (excl. `abi.rs`), `tools/pp-cook`, `pp-render`, `pp-anim`, `samples/pbr-showcase`, `site/assets/css/**`, `site/_sass/**` | PR + green `ci / run` only (never self-merges) | `CODEX.md` |
| **Antigravity** (`P-agy`) | `agy/` | `pp-base`, `pp-jobs`, `pp-ecs`, `pp-rhi`, `pp-physics`, `pp-nav/src/abi.rs`, `pp-audio`, `pp-script`, `pp-io`, `pp-editor`, `samples/souls-sandbox`, manifests, governance, CI/Pages/docs, `site/` non-CSS | Integrator squash-merge on `A0` after green `ci / run`; `A1`/`A2` owner-gated | `GEMINI.md` |

`P-claude` (`claude/`) is **inactive**; its former crate and CSS ownership was transferred to `P-codex`.

## Cross-Boundary Handoff

Providers must not modify crates owned by another provider. When a cross-boundary change is needed, stop and hand off to the owning provider with the target path, contract change, and verification command. Owner-authorized cross-boundary edits require `Provider-Override: approved-by-owner` (Level `A1`).

For the full canonical contract, see `.spec/sot/ai-provider-isolation.sot.md` and `.spec/sot/agy-automated-development.sot.md` in the repository.
