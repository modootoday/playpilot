---
title: AI Provider Isolation
description: Permanent role separation and copy-ready entry kits for Claude, Codex, and Antigravity.
---
# AI Provider Isolation

PlayPilot permanently isolates responsibilities and file ownership across three AI providers using a single machine-readable manifest (`providers/ownership.json`) enforced mechanically in CI.

## Provider Matrix

| Provider | Branch Prefix | Permanent R&R | Entry Kit |
| --- | --- | --- | --- |
| **Claude** (`P-claude`) | `claude/` | 3D graphics, WGSL shaders, PBR lighting/atmosphere/post, animation lookdev, `egui` Studio visual UX, showcase scenes, site styling | `providers/claude/` |
| **Codex** (`P-codex`) | `codex/` | 3D geometry, RHI backends, DAG render graph compiler, binary asset codecs (`PPHF`/`PPMH`/`PPSK`/`PPAN`/`PPTX`), `tools/pp-cook`, terrain/foliage/streaming, NavMesh/SSFA/crowd algorithms, adversarial tests | `providers/codex/` |
| **Antigravity** (`P-agy`) | `agy/` | Core kernel (`pp-base`, `pp-jobs`, `pp-ecs`), C-ABI contracts, physics/audio/script/IO, simulation state, Cargo manifests, Specfold governance, CI/Pages/WASM pipelines, release gates | `providers/antigravity/` |

## Export or Spawn Isolated Worktrees

Copy any standalone entry kit into another project or create an isolated Git worktree bound to the provider's branch prefix:

```sh
sh scripts/export-provider-entry.sh --provider claude --dest ../project-claude --mode copy
sh scripts/export-provider-entry.sh --provider codex --dest ../project-codex --mode copy
sh scripts/export-provider-entry.sh --provider antigravity --dest ../project-agy --mode copy
```

On Windows PowerShell:

```powershell
pwsh -File scripts/export-provider-entry.ps1 -Provider claude -Dest ..\playpilot-claude -Mode worktree -BranchSlug lookdev-pass
```

## Mechanical Enforcement

Every pull request validates zero overlaps, zero unowned files, and strict provider scope:

```sh
python3 scripts/check-provider-scope.py --validate-manifest --self-test
python3 scripts/check-provider-scope.py --branch <your-branch> --base origin/main
```

Cross-boundary edits require a handoff ticket (`handoff.template.md`) or an explicit owner-approved `Provider-Override: approved-by-owner` trailer.
