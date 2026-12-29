---
id: sot:playpilot/ai-provider-isolation
title: Permanent 3-provider AI role isolation and ownership boundaries
status: active
created: 2026-12-30T00:00:00Z
updated: 2026-12-30T00:00:00Z
owners: [role:engine-owner]
tags: [governance, ai-providers, claude, codex, antigravity, isolation, ownership]
verify: manual
rel:
  depends_on:
    - sot:playpilot/agent-governance
    - sot:playpilot/agy-automated-development
    - sot:playpilot/crate-architecture
    - sot:playpilot/structural-conventions
  governs:
    - providers/
    - scripts/check-provider-scope.py
    - scripts/export-provider-entry.ps1
    - scripts/export-provider-entry.sh
    - .agents/rules/97-ai-provider-isolation.md
    - .claude/rules/97-ai-provider-isolation.md
    - CLAUDE.md
    - CODEX.md
    - GEMINI.md
---

# Permanent 3-provider AI role isolation and ownership boundaries

Version 0.1.0. Normative isolation contract assigning **disjoint, non-overlapping responsibilities and file ownership** across **Claude**, **Codex**, and **Antigravity** in `modootoday/playpilot`.

## Rule

### 1. Three-provider isolation model

Each AI provider holds a permanent capability lane matched to its strongest model characteristics. Every tracked file in the repository belongs to **exactly one** provider in `providers/ownership.json`.

| Provider | ID | Branch prefix | Model focus | Permanent R&R |
|----------|----|---------------|-------------|---------------|
| **Claude** | `P-claude` | `claude/` | Claude Opus / Sonnet | **3D Graphics, Shading, Art Direction, Animation Lookdev & Studio Visual UX** (WGSL shaders, PBR atmosphere/CSM/post/particles/skinning/textures, procedural pose/IK/spring-bone lookdev, `egui` Studio visual layout, showcase scenes, site styling) |
| **Codex** | `P-codex` | `codex/` | OpenAI Codex / GPT-5.x reasoning | **3D Geometry, Render Graph Compilers, Procedural Terrain/Foliage, Asset Codecs, Nav Algorithms & Verification** (`wgpu`/`null` RHI backends, DAG render graph compiler, mesh/pipeline/registry logic, `.ppfh`/`PPMH`/`PPSK`/`PPAN`/`PPTX` codecs, `pp-cook` glTF pipeline, terrain/foliage/streaming, NavMesh/SSFA/crowd algorithms, adversarial tests) |
| **Antigravity** | `P-agy` | `agy/` | Gemini Neon / Carbon / Helium | **Core Engine Stability, Systems Architecture, C-ABI Contracts, Simulation/Scripting/I/O, Governance, Integration, CI/CD & Release Gatekeeper** (Rings 0-1 kernel, C-ABI headers/vtables, physics/audio/script/IO, ECS/world state/netcode, gameplay loop, Cargo manifests, Specfold SoTs, agent rules, provider kits, CI/Pages/WASM infra, release gates) |

### 2. Exclusive path boundaries (SSOT: `providers/ownership.json`)

The machine-readable manifest `providers/ownership.json` is the **Single Source of Truth** for glob ownership. High-level summary:

1. **`claude` (`P-claude`):**
   - `crates/pp-render/src/shaders/**`
   - `crates/pp-render/src/{atmosphere,csm,gpu_renderer,particles,post,skinning,textures}.rs`
   - `crates/pp-anim/src/{pose,ik,spring_bone}.rs`
   - `crates/pp-editor/src/{egui_overlay,panels}.rs`
   - `samples/pbr-showcase/**`
   - `samples/souls-sandbox/src/game/{renderer_bridge,world_builder}.rs`
   - `site/assets/css/**`, `site/_sass/**`
2. **`codex` (`P-codex`):**
   - `crates/pp-rhi/src/{null_backend,wgpu_backend}.rs`, `crates/pp-rhi/tests/**`
   - `crates/pp-render/src/{graph,mesh,pipeline,shader_registry}.rs`, `crates/pp-render/tests/**`
   - `crates/pp-assets/src/{heightfield,mesh_codec,rig_codec,tex_codec}.rs`, `crates/pp-assets/tests/**`
   - `crates/pp-world/src/{terrain,foliage,streaming}.rs`
   - `crates/pp-nav/src/{mesh,path,crowd}.rs`, `crates/pp-nav/tests/**`
   - `tools/pp-cook/**`
3. **`antigravity` (`P-agy`):**
   - Core kernel, systems, C-ABI seams (`abi.rs`, `device.rs`, `handles.rs`, `lib.rs`), physics, audio, script, IO, simulation state, editor scene/gizmo logic, `souls-sandbox` core loop & web runtime, all `Cargo.toml` manifests, `.spec/**`, `.agents/**`, `.claude/**`, `.github/**`, `providers/**`, `scripts/**`, `docs/**`, `third_party/**`, root OSS files, entry routers (`AGENTS.md`, `CLAUDE.md`, `CODEX.md`, `GEMINI.md`), and `site/` non-styling content.

### 3. Forbidden cross-boundary mutations and handoff protocol

1. A provider MUST NOT edit files owned by another provider.
2. When a task requires a cross-boundary contract change (for example, Claude needs a new uniform field exported from `pp-render/src/lib.rs`, or Codex needs a new crate dependency in `Cargo.toml`), the requesting provider:
   - stops before touching the foreign path,
   - records a handoff ticket using its kit's `handoff.template.md` specifying the exact struct/trait/ABI contract, rationale, and verification command, and
   - assigns the change to the owning provider.
3. Emergency or owner-authorized cross-boundary integration edits require the explicit PR body or commit trailer:
   - `Provider-Override: approved-by-owner` (Level `A1`, documented justification required).

### 4. Mechanical enforcement

1. `scripts/check-provider-scope.py --validate-manifest --self-test` verifies that:
   - every git-tracked file (excluding `third_party/*` gitlink submodules) matches **exact count 1** provider (zero overlaps, zero unowned files), and
   - built-in positive/negative authorization assertions pass.
2. On every pull request, `.github/workflows/ci.yml` executes `scripts/check-provider-scope.py --branch "$PR_HEAD_REF" --base "origin/$PR_BASE_REF" --allow-override --override-env PR_BODY` and fails closed when a provider branch modifies foreign files without an explicit override trailer.

### 5. Copy-ready entry projects

Each provider maintains a standalone, copy-ready entry directory under `providers/`:

- `providers/claude/` (`CLAUDE.md`, `AGENTS.md`, `.claude/settings.json`, `.claude/rules/00-claude-scope.md`, `handoff.template.md`)
- `providers/codex/` (`AGENTS.md`, `CODEX.md`, `.codex/config.toml`, `rules/00-codex-scope.md`, `handoff.template.md`)
- `providers/antigravity/` (`AGENTS.md`, `GEMINI.md`, `.agents/rules/00-antigravity-scope.md`, `handoff.template.md`)

Use `scripts/export-provider-entry.ps1` (Windows) or `scripts/export-provider-entry.sh` (POSIX) to copy a kit into another repository or spawn an isolated `git worktree` bound to the provider's branch prefix.

## Why

Permanent isolation prevents conflicting edits across visual lookdev, algorithmic 3D geometry/compilers, and core engine stability. Matching each model family to its strongest capability while enforcing disjoint paths mechanically in CI keeps parallel multi-provider development safe, predictable, and reviewable.

## Verification

1. `python3 scripts/check-provider-scope.py --validate-manifest --self-test` exits 0 (`0` overlaps, `0` unowned files).
2. `ci / run` executes the `Provider isolation check` step on every PR targeting `main`.
3. `scripts/export-provider-entry.{ps1,sh}` copies each kit cleanly without touching foreign paths.
