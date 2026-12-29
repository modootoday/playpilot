---
id: sot:playpilot/ai-provider-isolation
title: Permanent 3-provider AI role isolation and ownership boundaries
status: active
created: 2026-12-30T00:00:00Z
updated: 2026-12-30T00:30:00Z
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
    - .agents/rules/97-ai-provider-isolation.md
    - .claude/rules/97-ai-provider-isolation.md
    - CLAUDE.md
    - CODEX.md
    - GEMINI.md
---

# Permanent 3-provider AI role isolation and ownership boundaries

Version 0.2.0. Normative isolation contract assigning **disjoint, non-overlapping responsibilities and file ownership** across **Claude**, **Codex**, and **Antigravity** in `modootoday/playpilot`.

## Rule

### 1. Three-provider isolation model

Each AI provider holds a permanent capability lane matched to its strongest model characteristics:

| Provider | ID | Branch prefix | Model focus | Permanent R&R |
|----------|----|---------------|-------------|---------------|
| **Claude** | `P-claude` | `claude/` | Claude Opus / Sonnet | **3D Graphics, Shading, Art Direction, Animation Lookdev & Studio Visual UX** (WGSL shaders, PBR atmosphere/CSM/post/particles/skinning/textures, procedural pose/IK/spring-bone lookdev, `egui` Studio visual layout, showcase scenes, site styling) |
| **Codex** | `P-codex` | `codex/` | OpenAI Codex / GPT-5.x reasoning | **3D Geometry, Render Graph Compilers, Procedural Terrain/Foliage, Asset Codecs, Nav Algorithms & Verification** (`wgpu`/`null` RHI backends, DAG render graph compiler, mesh/pipeline/registry logic, `.ppfh`/`PPMH`/`PPSK`/`PPAN`/`PPTX` codecs, `pp-cook` glTF pipeline, terrain/foliage/streaming, NavMesh/SSFA/crowd algorithms, adversarial tests) |
| **Antigravity** | `P-agy` | `agy/` | Gemini Neon / Carbon / Helium | **Core Engine Stability, Systems Architecture, C-ABI Contracts, Simulation/Scripting/I/O, Governance, Integration, CI/CD & Release Gatekeeper** (Rings 0-1 kernel, C-ABI headers/vtables, physics/audio/script/IO, ECS/world state/netcode, gameplay loop, Cargo manifests, Specfold SoTs, agent rules, CI/Pages/WASM infra, release gates) |

### 2. Exclusive path boundaries

1. **`claude` (`P-claude`):**
   - `crates/pp-render/src/shaders/**`
   - `crates/pp-render/src/{atmosphere,csm,gpu_renderer,particles,post,skinning,textures}.rs`
   - `crates/pp-anim/src/{pose,ik,spring_bone}.rs`
   - `crates/pp-editor/src/{egui_overlay,panels}.rs`
   - `samples/pbr-showcase/src/**`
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
   - `crates/pp-base/**`, `crates/pp-jobs/**`, `crates/pp-ecs/**`, `crates/pp-physics/**`, `crates/pp-audio/**`, `crates/pp-script/**`, `crates/pp-io/**`
   - C-ABI seams and crate roots (`abi.rs`, `device.rs`, `handles.rs`, `lib.rs`), `pp-assets` registry/streaming/budget, `pp-anim` graph/root-motion/tests, `pp-world` state/netcode/tests, `pp-editor` scene/gizmo/tests, `souls-sandbox` core loop, Luau scripts & web runtime
   - All `Cargo.toml` manifests, `spec.toml`, `deny.toml`, `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`, `.spec/**`, `.agents/**`, `.claude/**`, `.github/**`, `scripts/**`, `docs/**`, `third_party/cc0-manifest.toml`, root OSS files, entry routers (`AGENTS.md`, `CLAUDE.md`, `CODEX.md`, `GEMINI.md`), and `site/` non-styling content.

### 3. Forbidden cross-boundary mutations and handoff protocol

1. A provider MUST NOT edit files owned by another provider.
2. When a task requires a cross-boundary contract change (for example, Claude needs a new uniform field exported from `pp-render/src/lib.rs`, or Codex needs a new dependency in `Cargo.toml`), the requesting provider stops before editing the foreign file and posts a concise handoff summary naming:
   - target provider (`claude`, `codex`, or `antigravity`),
   - target path(s) and minimal trait/struct/ABI contract needed, and
   - verification command expected from the owning provider.
3. Emergency or owner-authorized cross-boundary integration edits require the explicit PR body or commit trailer:
   - `Provider-Override: approved-by-owner` (Level `A1`, documented justification required).

## Why

Permanent isolation prevents conflicting edits across visual lookdev, algorithmic 3D geometry/compilers, and core engine stability while matching each model family to its strongest capability.

## Verification

Manual:

1. Pull requests use their provider branch prefix (`claude/`, `codex/`, `agy/`) and modify only paths owned by that provider unless `Provider-Override: approved-by-owner` is recorded.
2. `specfold check` and `specfold guard` exit 0.
