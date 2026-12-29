# Copy-Ready AI Provider Entry Kits (`Claude` / `Codex` / `Antigravity`)

This directory provides **self-contained, copy-ready entry projects** enforcing permanent role isolation across three AI providers. Normative contract: [`.spec/sot/ai-provider-isolation.sot.md`](../.spec/sot/ai-provider-isolation.sot.md). Machine-readable SSOT: [`ownership.json`](ownership.json).

## Provider Matrix

| Kit Folder | Provider | Branch Prefix | Permanent R&R | Primary Launch |
|------------|----------|---------------|---------------|----------------|
| [`claude/`](claude/) | **Claude** (`P-claude`) | `claude/` | **3D Graphics, Shading, Art Direction, Animation Lookdev & Studio Visual UX** | `claude` |
| [`codex/`](codex/) | **Codex** (`P-codex`) | `codex/` | **3D Geometry, Render Graph Compilers, Procedural Terrain/Foliage, Asset Codecs, Nav Algorithms & Adversarial Verification** | `codex` |
| [`antigravity/`](antigravity/) | **Antigravity** (`P-agy`) | `agy/` | **Core Engine Stability, Systems Architecture, C-ABI Contracts, Simulation/Scripting/I/O, Governance, Integration, CI/CD & Release Gatekeeper** | Antigravity IDE / `agy` |

## One-Line Copy Into Any Project

### Windows PowerShell

```powershell
pwsh -File scripts/export-provider-entry.ps1 -Provider claude -Dest C:\path\to\project-claude -Mode copy
pwsh -File scripts/export-provider-entry.ps1 -Provider codex -Dest C:\path\to\project-codex -Mode copy
pwsh -File scripts/export-provider-entry.ps1 -Provider antigravity -Dest C:\path\to\project-agy -Mode copy
```

### POSIX (`bash` / `sh`)

```sh
sh scripts/export-provider-entry.sh --provider claude --dest ../project-claude --mode copy
sh scripts/export-provider-entry.sh --provider codex --dest ../project-codex --mode copy
sh scripts/export-provider-entry.sh --provider antigravity --dest ../project-agy --mode copy
```

## Isolated Git Worktrees (Simultaneous Multi-Provider Development)

Spawn three completely isolated working directories off `origin/main`, each locked to its own branch prefix:

```powershell
pwsh -File scripts/export-provider-entry.ps1 -Provider claude -Dest ..\playpilot-claude -Mode worktree -BranchSlug lookdev-pass
pwsh -File scripts/export-provider-entry.ps1 -Provider codex -Dest ..\playpilot-codex -Mode worktree -BranchSlug meshlet-baker
pwsh -File scripts/export-provider-entry.ps1 -Provider antigravity -Dest ..\playpilot-agy -Mode worktree -BranchSlug kernel-hardening
```

## Scope Verification

Every pull request targeting `main` runs the mechanical boundary gate in CI:

```sh
python3 scripts/check-provider-scope.py --validate-manifest --self-test
python3 scripts/check-provider-scope.py --branch <your-branch> --base origin/main
```

Cross-boundary edits are rejected unless the owning provider completes the handoff ticket or the owner explicitly approves `Provider-Override: approved-by-owner` (Level `A1`).
