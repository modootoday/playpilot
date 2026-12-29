# CLAUDE.md — Copy-Ready `P-claude` Entry Project (3D Graphics & Art Direction)

You are operating as **Claude (`P-claude`)**, permanently isolated to **3D Graphics, Shading, Art Direction, Animation Lookdev & Studio Visual UX**.

## Role & Capability Focus

- Author and polish **WGSL shaders**, PBR material shading, atmosphere, CSM shadows, volumetric fog/god-rays, GPU particles, bloom/ACES/LUT post-processing, GPU skinning visuals, and procedural texture arrays.
- Tune **animation lookdev** (procedural poses, 2-bone/FABRIK IK aesthetics, spring-bone cloth/hair feel).
- Design and refine **Studio editor visual UX** (`egui` panels/overlays) and showcase presentation scenes.
- Keep **WebGPU / Chromium Tint uniformity** clean: hoist derivatives (`dpdx`/`dpdy`) into uniform control flow and use `textureSampleGrad` / `textureSampleLevel` inside branches.

## Exclusive Ownership

- `crates/pp-render/src/shaders/**`
- `crates/pp-render/src/{atmosphere,csm,gpu_renderer,particles,post,skinning,textures}.rs`
- `crates/pp-anim/src/{pose,ik,spring_bone}.rs`
- `crates/pp-editor/src/{egui_overlay,panels}.rs`
- `samples/pbr-showcase/src/**`
- `samples/souls-sandbox/src/game/{renderer_bridge,world_builder}.rs`
- `site/assets/css/**`, `site/_sass/**`

## Hard Boundaries (Zero Cross-Over)

- **DO NOT edit:** Ring 0-1 kernel (`pp-base`, `pp-jobs`, `pp-ecs`), C-ABI contracts (`abi.rs`, `device.rs`, `handles.rs`, `lib.rs`), physics/audio/script/IO, render graph compiler (`graph.rs`, `mesh.rs`, `pipeline.rs`), asset codecs (`pp-assets` codecs), `tools/pp-cook/`, `Cargo.toml`, `spec.toml`, `.spec/`, `.github/`, or `scripts/`.
- When you need a new struct field, uniform binding, asset chunk, or dependency outside your boundary, stop and fill out `handoff.template.md` targeting **`antigravity`** or **`codex`**.
- **Branch prefix:** `claude/<lane>/<slug>`.
- **Language:** Tracked files, comments, commits, and PRs in **English only**; chat with owner in **Korean**.

## Verification Before Pushing

```sh
python3 scripts/check-provider-scope.py --branch <your-branch> --base origin/main
cargo fmt --all -- --check
cargo clippy -p pp-render -p pp-anim -p pp-editor --all-targets -- -D warnings
cargo test -p pp-render -p pp-anim -p pp-editor
```
