---
id: evidence:playpilot/20261230090000
title: S5 Cross-Provider Integration, WebGPU/WASM SIMD128, and Live GitHub Pages Verification
status: active
created: 2026-12-30T01:09:00Z
updated: 2026-12-30T01:09:00Z
tags: [evidence, s5, integration, webgpu, wasm, simd128, pages, playpilot-io]
---

# S5 Cross-Provider Integration, WebGPU/WASM SIMD128, and Live GitHub Pages Verification

## Cross-Provider Integration (`origin/main` = `680fef5`)

All merged PRs respected strict crate ownership boundaries, rebased onto latest `origin/main`, and passed `ci / run`, `CodeQL`, `Analyze (ruby/rust/actions)`, `arks / policy-gate`, and `arks / lease-guard`:

- `#26` (`ec89b22`): Codex — `fix(pp-assets): bound streaming churn and harden codec allocations`
- `#27` (`aa89063`): Antigravity — `feat(s1): harden kernel handles/rng, add JobGraph, and scale 100k+ ECS`
- `#28` (`f1d650a`): Codex — `fix(pp-cook): bound glTF file reads and hash source dependencies`
- `#29` (`3df7316`): `feat(pages): configure playpilot.io custom domain and root baseurl`
- `#30` (`4d34d34`): Antigravity — `feat(s2): lock C-ABI vtables and harden RHI, physics, audio, and IO`
- `#31` (`9d27986`): Antigravity — `feat(s3): expand typed Luau gameplay bindings and native/wasm_vm parity`
- `#32` (`2da5e6d`): Codex — `feat(pp-world): bake erosion and bound streaming and replay buffers`
- `#34` (`86b3950`): Codex — `feat(pp-world): select continuous terrain LOD with shared edge morphs`
- `#33` (`680fef5`): Antigravity — `feat(s4): build AI Studio command bus, blueprints, and playtest telemetry`

Note: Codex PR `#34` left an optional handoff note for `P-agy` to bridge `HeightmapTerrain::cdlod_patches` into `samples/souls-sandbox` rendering in a follow-up slice.

## Local `wasm32-unknown-unknown` SIMD128 Release Build

Command (inside `D:\workspace\@modootoday\pp-agy-core`):

```sh
RUSTFLAGS="-C target-feature=+simd128" cargo build --profile wasm-release --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib
```

- Exit code: `0` (`5m 18s`, `0` warnings).
- Artifact (`target/wasm32-unknown-unknown/wasm-release/souls_sandbox_core.wasm`, pre-bindgen, gitignored):
  - Raw: `7,393,140` bytes (`7.05 MiB`)
  - Gzip-9: `2,199,123` bytes (`2.1 MiB`)
- Zero `.wasm`, `.png`, or `pkg/` artifacts committed to Git.

## GitHub Pages Workflow (`pages.yml`)

- Run `52645262163` (`main`, push): `completed` / `success`
- Run `52647159709` (`main`, push): `completed` / `success`
- Run `52650368782` (`main`, push, post-PR `#34` `86b3950`): `completed` / `success`
- Run `52651615369` (`main`, push, post-PR `#33` `680fef5`): `completed` / `success`

## Live Browser Verification (`https://playpilot.io/`)

Verified via host-observed browser session (visited origin: `https://playpilot.io`, blocked origins: `none`, screenshot inspected):

1. **`https://playpilot.io/`** — HTTP `200`, title `PlayPilot Engine`, dark landing page and navigation rendered cleanly, `0` console errors, `0` failed requests (`17` total).
2. **`https://playpilot.io/demo/`** — HTTP `200`, title `WebGPU Live Demo · PlayPilot Engine`, embedded iframe fetched `souls_sandbox.js` (`200`) and `souls_sandbox_bg.wasm` (`200`), WebGPU + WASM initialized on `910x608` canvas rendering Ashen Gate 3D scene and HUD, `0` console errors, `0` failed requests (`37` cumulative).
3. **`https://playpilot.io/editor/`** — HTTP `200`, title `3D Studio Editor · PlayPilot Engine`, WebGPU + WASM initialized on `910x608` canvas with debug grid/wireframes and docked right-hand `PLAYPILOT STUDIO` (`F1`) egui panel (`TELEMETRY`, 10-pass `RENDER GRAPH`, `SCENE INSPECTOR` with `Undo`/`Redo`/`Export JSON`/`Import JSON`), `0` console errors, `0` failed requests (`50` cumulative).

Note: `console.warn` counts are not separately exposed by the webview harness; cross-browser Safari/Firefox WebGPU QA and human interactive audio/pointer-lock playtesting remain pending owner review.
