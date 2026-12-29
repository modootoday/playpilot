---
title: AI Provider Isolation
description: Permanent role separation and file ownership boundaries for Claude, Codex, and Antigravity.
---
# AI Provider Isolation

PlayPilot permanently isolates responsibilities and file ownership across three AI providers so each model family operates strictly inside its strongest domain.

## Provider Matrix

| Provider | Branch Prefix | Permanent R&R | Entry Pointer |
| --- | --- | --- | --- |
| **Claude** (`P-claude`) | `claude/` | 3D graphics, WGSL shaders, PBR lighting/atmosphere/post, animation lookdev, `egui` Studio visual UX, showcase scenes, site styling | `CLAUDE.md` |
| **Codex** (`P-codex`) | `codex/` | 3D geometry, RHI backends, DAG render graph compiler, binary asset codecs (`PPHF`/`PPMH`/`PPSK`/`PPAN`/`PPTX`), `tools/pp-cook`, terrain/foliage/streaming, NavMesh/SSFA/crowd algorithms, adversarial tests | `CODEX.md` |
| **Antigravity** (`P-agy`) | `agy/` | Core kernel (`pp-base`, `pp-jobs`, `pp-ecs`), C-ABI contracts, physics/audio/script/IO, simulation state, Cargo manifests, Specfold governance, CI/Pages/WASM pipelines, release gates | `GEMINI.md` |

## Cross-Boundary Handoff

Providers must not modify files owned by another provider. When a cross-boundary change is needed, stop and hand off to the owning provider with the target path, contract change, and verification command. Owner-authorized cross-boundary edits require `Provider-Override: approved-by-owner` (Level `A1`).

For the full canonical contract, see `.spec/sot/ai-provider-isolation.sot.md` in the repository.
