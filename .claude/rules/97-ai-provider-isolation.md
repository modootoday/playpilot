# Permanent 3-provider AI role isolation

Owning SoT: [[sot:playpilot/ai-provider-isolation]].
Machine-readable SSOT: `providers/ownership.json`.

## Must

- Operate strictly inside your provider's exclusive file ownership boundary:
  - **Claude (`claude/`):** 3D graphics, WGSL shaders, PBR lighting/post/particles/skinning/textures, pose/IK/spring-bone lookdev, `egui` Studio visual UX, `samples/pbr-showcase/`, visual bridges, and site CSS/Sass.
  - **Codex (`codex/`):** 3D geometry, RHI backends, DAG render graph compiler, mesh/pipeline/registry, `.ppfh`/`PPMH`/`PPSK`/`PPAN`/`PPTX` codecs, `tools/pp-cook/`, terrain/foliage/streaming, NavMesh/SSFA/crowd algorithms, and adversarial tests.
  - **Antigravity (`agy/`):** Core kernel (`pp-base`/`pp-jobs`/`pp-ecs`), C-ABI contracts, physics/audio/script/IO, simulation state, editor scene/gizmo logic, Cargo manifests, `.spec/`, `.agents/`, `.claude/`, `.github/`, `providers/`, `scripts/`, `docs/`, `site/` content, CI/Pages/WASM infra, and release gates.
- Verify scope before pushing: `python3 scripts/check-provider-scope.py --branch <branch> --base origin/main`.
- When needing a change outside your boundary, write a handoff ticket using your provider kit's `handoff.template.md`.

## Must not

- Edit another provider's owned files without an explicit owner-approved `Provider-Override: approved-by-owner` trailer (Level `A1`).
- Use another provider's branch prefix (`claude/`, `codex/`, `agy/`).
