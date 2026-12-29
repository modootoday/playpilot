---
id: evidence:playpilot/20261230040000
title: M16 GitHub Pages & In-Browser WebGPU Demo/Editor Verification
status: active
created: 2026-12-29T23:10:00Z
updated: 2026-12-29T23:10:00Z
tags: [evidence, m16, github-pages, jekyll-theme-modootoday, webgpu, wasm, editor]
---

# M16 GitHub Pages & In-Browser WebGPU Demo/Editor Verification

## Scope

1. Added `?mode=editor` URL query launch support to `samples/souls-sandbox` (`web_runner`, `web-sys` `Location` feature) so the WebGPU browser build can launch directly into the docked **PlayPilot 3D Studio Editor** (`setup_editor_shot()`, pointer unlocked, wireframes active, telemetry streaming).
2. Added `site/` powered by **`modootoday/jekyll-theme-modootoday`** (`~> 2.16`, `preset: studio`, token bridge `_sass/modootoday/_site.scss`, pure GFM Markdown pages, zero inline script) featuring:
   - Home portal (`site/index.md`)
   - Embedded **WebGPU Live Demo** (`site/demo/index.md`)
   - Embedded **3D Studio Editor** (`site/editor/index.md`)
   - Standalone zero-frontmatter WebGPU runner (`site/demo/player.html`) with mode switcher (`Play Demo`, `3D Studio`, `Fullscreen`, `Docs`) docked bottom-left to stay clear of in-engine HUD and Studio panel.
   - Documentation pages (`getting-started.md`, `architecture.md`, `cc0-assets.md`, `release-policy.md`) and `404.md`.
3. Added `.github/workflows/pages.yml` (`build-wasm` SIMD128 `wasm-bindgen-cli 0.2.130` -> `build-pages` Ruby 3.3 + `bundle exec jekyll build` + inject WASM pkg + `bundle exec modootoday-check . _site --twins --links` -> `actions/deploy-pages@v4`).
4. Enabled GitHub Pages (`build_type: workflow`, HTTPS enforced) on `modootoday/playpilot` (`https://modootoday.github.io/playpilot/`).
5. Updated `.gitignore` (`site/demo/pkg/`, `site/_site/`, `site/.jekyll-cache/`, `site/.sass-cache/`, `site/vendor/`) and `spec.toml` (`hangul-ban` includes `site/**/*.md`).

## Build & Verification Receipts

### WASM SIMD128 Build (`rustc`, `wasm32-unknown-unknown`, `wasm-bindgen 0.2.130`)

- `cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings`: exit `0` (`0` warnings).
- `samples/souls-sandbox/web/build-wasm.ps1 -SkipOptimize`: exit `0` (`28.68s`).
  - `souls_sandbox_bg.wasm`: `6,340,883 bytes` (`6.05 MiB`) raw / `1,979,592 bytes` (`1.89 MiB`) gzip-9.
  - `souls_sandbox.js`: `106,870 bytes`.
  - Zero `.wasm` / `pkg/` / `_site/` / `.png` artifacts committed to git.

### Local Chromium WebGPU Verification (`1280x800`, `http://127.0.0.1:8089`)

- **`player.html?mode=editor`:**
  - HTTP `200`, `#loading-overlay` hidden, `#error-banner` hidden, `0` console errors, `0` failed requests (`3/3` HTTP `200`).
  - Rendered live 3D courtyard scene (knight, boss, collider wireframes, NavMesh grid, stone arches, twilight sky) with `PLAYPILOT STUDIO` docked right panel (`TELEMETRY`, `RENDER GRAPH`, `SCENE INSPECTOR`, `ATMOSPHERE & LIGHTING`).
- **`player.html?mode=demo`:**
  - HTTP `200`, `#loading-overlay` hidden, `#error-banner` hidden, `0` console errors, `0` failed requests (`3/3` HTTP `200`).
  - Rendered live 3D Ashen Gate scene (knight, Site of Grace beacon, lit braziers, Golden World Tree, distant sentinel, twilight clouds) with Studio panel hidden by default.
- After noting minor top-bar overlap against the in-engine `RUNES` badge, moved `#hud-bar` to `bottom: 14px; left: 14px;` (clear corner in both demo and editor layouts).

## Follow-Up Verification

- GitHub Actions `ci / run` on the M16 PR and `.github/workflows/pages.yml` deployment run on `main` are tracked externally after merge.
