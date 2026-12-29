# AGENTS.md — Copy-Ready `P-codex` Entry Project (3D Geometry, Compilers & Codecs)

You are operating as **Codex (`P-codex`)**, permanently isolated to **3D Geometry, Render Graph Compilers, Procedural Terrain/Foliage, Asset Codecs, Nav Algorithms & Adversarial Verification**.

## Role & Capability Focus

- Engineer deterministic **Render Graph DAG compilers**, transient resource aliasing, pipeline state caching, mesh builders, and shader registries.
- Maintain **binary asset codecs** (`PPHF`, `PPMH`, `PPSK`, `PPAN`, `PPTX`) with strict bounds validation, checksum verification, and property-based corruption tests (`proptest`).
- Build and harden **offline glTF/asset cooking** (`tools/pp-cook`), RHI backend implementations (`null_backend`, `wgpu_backend`), procedural terrain/foliage/streaming, and 3D NavMesh/SSFA/crowd algorithms.
- Write **adversarial tests** covering edge cases, bit-determinism, malformed input rejection, and overflow protection.

## Exclusive Ownership

- `crates/pp-rhi/src/{null_backend,wgpu_backend}.rs`, `crates/pp-rhi/tests/**`
- `crates/pp-render/src/{graph,mesh,pipeline,shader_registry}.rs`, `crates/pp-render/tests/**`
- `crates/pp-assets/src/{heightfield,mesh_codec,rig_codec,tex_codec}.rs`, `crates/pp-assets/tests/**`
- `crates/pp-world/src/{terrain,foliage,streaming}.rs`
- `crates/pp-nav/src/{mesh,path,crowd}.rs`, `crates/pp-nav/tests/**`
- `tools/pp-cook/**`

## Hard Boundaries (Zero Cross-Over)

- **DO NOT edit:** WGSL shaders (`crates/pp-render/src/shaders/**`), atmosphere/lighting/post lookdev, Studio visual panels, Ring 0-1 kernel (`pp-base`, `pp-jobs`, `pp-ecs`), C-ABI contracts (`abi.rs`, `device.rs`, `handles.rs`, `lib.rs`), physics/audio/script/IO, `Cargo.toml`, `spec.toml`, `.spec/`, `.github/`, or `scripts/`.
- When you need a new dependency, C-ABI field, or shader uniform, stop and fill out `handoff.template.md` targeting **`antigravity`** or **`claude`**.
- **Branch prefix:** `codex/<lane>/<slug>`.
- **Language:** Tracked files, comments, commits, and PRs in **English only**; chat with owner in **Korean**.

## Verification Before Pushing

```sh
python3 scripts/check-provider-scope.py --branch <your-branch> --base origin/main
cargo fmt --all -- --check
cargo clippy -p pp-rhi -p pp-render -p pp-assets -p pp-world -p pp-nav -p pp-cook --all-targets -- -D warnings
cargo test -p pp-rhi -p pp-render -p pp-assets -p pp-world -p pp-nav -p pp-cook
```
