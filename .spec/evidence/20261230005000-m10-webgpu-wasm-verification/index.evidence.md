---
id: evidence:playpilot/20261230005000
title: M10 WebGPU and WASM Browser Verification Evidence
status: active
created: 2026-12-29T16:00:00Z
updated: 2026-12-29T16:00:00Z
owners: [playpilot]
tags: [evidence, m10, verification, webgpu, wasm, simd128, browser, license]
rel:
  depends_on:
    - plan:playpilot/20261229220000
    - evidence:playpilot/20261229235000
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - adr:playpilot/20261229213500
---

# M10 WebGPU and WASM Browser Verification Evidence

Verification receipt recorded on branch `agy/feat/m10-webgpu-wasm-target` on a **Windows MSVC host** (`rustc 1.99.0` / `cargo 1.99.0`) targeting `wasm32-unknown-unknown` with **WebAssembly SIMD128** (`RUSTFLAGS="-C target-feature=+simd128"`) and the live **Chromium WebView** WebGPU runtime.

> **Scope honesty:** Live browser rendering was verified locally in a **single Chromium WebView** session over `http://127.0.0.1:8088/` on a Windows MSVC host (server stopped after verification). Native headless unit/integration/smoke suites ran without a window or audio device. The following remain **pending and unverified**: cross-browser Safari and Firefox WebGPU QA, human owner interactive browser playtest (audio unlock, pointer lock, combat feel, and live frame pacing), Binaryen `>= 119` `wasm-opt` post-link pass, Linux/macOS CI matrix execution, native C/C++ plug-in DLL swap proof across C-ABI vtables, `cargo-deny` advisory database verification, and Level A2 release actions (`v0.1.0` tag, `crates.io` publish, branch protection locks, and `private` -> `public` visibility flip).

## 1. Platform and Toolchain

| Item | Value |
|------|-------|
| Host / Compiler | Windows MSVC, `rustc 1.99.0` / `cargo 1.99.0` |
| WASM Target | `wasm32-unknown-unknown` |
| SIMD Flags | `RUSTFLAGS="-C target-feature=+simd128"` |
| Cargo Profile | `[profile.wasm-release]` (`opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "debuginfo"`) |
| Bindings CLI | `wasm-bindgen 0.2.130` (cached under `%LOCALAPPDATA%\.wasm-pack`, matching `Cargo.toml` / `Cargo.lock`) |
| Build Script | [`samples/souls-sandbox/web/build-wasm.ps1`](../../../samples/souls-sandbox/web/build-wasm.ps1) |
| Browser Host | [`samples/souls-sandbox/web/index.html`](../../../samples/souls-sandbox/web/index.html) (zero external CDNs, zero COOP/COEP headers required) |

## 2. Optimized WASM Bundle Sizes

Generated locally under `samples/souls-sandbox/web/pkg/` (ignored by [`.gitignore`](../../../.gitignore); **zero `.wasm` binaries committed to git**):

| Artifact | Raw Size | Gzip-9 Size |
|----------|----------|-------------|
| `souls_sandbox_bg.wasm` | `6,052,198 bytes` (`5.77 MiB`) | `1,850,652 bytes` (`1.76 MiB`) |
| `souls_sandbox.js` | `103,799 bytes` | — |

- **Post-link optimizer disclosure:** Binaryen `wasm-opt 117` crashed on Rust 1.99 SIMD128 output (`Precompute.cpp:838`). `build-wasm.ps1` catches the non-zero exit code, removes the temporary file, gracefully retains the fat-LTO LLVM `wasm-release` output, and advises upgrading to **Binaryen >= 119** for the post-link `-O3 --enable-simd` pass.
- **Zero COOP/COEP requirement:** `pp-jobs` runs inline on `wasm32` (no `SharedArrayBuffer` / worker threads) and `pp-audio` uses a lookahead Web Audio API `AudioBufferSourceNode` scheduler (no external `AudioWorklet` script), so any static HTTP server can serve the bundle without cross-origin isolation headers.

## 3. Live Browser Verification (Chromium WebView)

Served locally via `python -m http.server 8088 --bind 127.0.0.1 --directory samples\souls-sandbox\web`, opened at `http://127.0.0.1:8088/`, then stopped:

| Check | Result |
|-------|--------|
| Canvas mount & render | Live 3D *PlayPilot: Ashen Gate* rendered on `#playpilot-canvas` (`1280x800`) |
| Status & fallback UI | `#error-banner` hidden; `#status` cleared after initialization |
| Console errors | `0` console errors |
| Network requests | `0` failed requests (`GET /`, `/pkg/souls_sandbox.js`, and `/pkg/souls_sandbox_bg.wasm` all HTTP `200`) |
| Visual simulation check | Armored knight, patrolling Hollow Sentinel engaging, crimson hit-spark particles, delayed amber HP trail, glowing Site of Grace, iron braziers, stone arches, Golden World Tree, HUD (`3/3`, `Medium Load`, `RUNES 1,250`, controls hint) |

## 4. Verification Command Matrix

| Command / Gate | Exit Code | Exact Result |
|----------------|-----------|--------------|
| `cargo clippy -p souls-sandbox --target wasm32-unknown-unknown --lib --no-default-features --features web-demo -- -D warnings` | `0` | Zero warnings |
| `cargo clippy --workspace --all-targets -- -D warnings` | `0` | Zero warnings |
| `cargo test --workspace` + `cargo test -p pp-script --no-default-features` | `0` | **`205 passed, 0 failed, 0 ignored`** (`59` suites; **`212` unique tests** including opt-in native hardware suites: `wgpu-backend` +1, `gpu-renderer` +1, `windowed` +5) |
| `cargo run -p pbr-showcase -- --headless-smoke` | `0` | Exit `0` (`leaks=0`) |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` | `0` | Exit `0` (`digest=0x8d7bc50f71b5858c`, `leaks=0`) |

- **Windows MSVC build warning disclosure:** Compiling `souls-sandbox` emits a harmless Windows MSVC Cargo warning about a `souls_sandbox.pdb` filename collision between the `cdylib`/`rlib` library targets and the `bin` target sharing the same crate name. The build exits `0` with no functional impact.

## 5. Recursive SPDX License Audit (`--all-features`)

Audited via `cargo metadata --format-version 1 --locked --all-features` against [`deny.toml`](../../../deny.toml):

| Total Packages | Workspace (`MIT OR Apache-2.0`) | External | Disallowed | Missing License | Non-`crates.io` Sources | External Wildcards |
|----------------|---------------------------------|----------|------------|-----------------|-------------------------|--------------------|
| **`392`** | `17` | `375` | `0` | `0` | `0` | `0` |

- **Dependency delta from M9 (`391` -> `392`):** Only new dependency added is `console_error_panic_hook 0.1.7` (permissive `MIT/Apache-2.0`).
- **Tooling caveat:** `cargo-deny` is not installed locally; RustSec advisory and yanked-crate checks via `cargo deny check` remain pending local install or CI runner enablement.

## 6. Pending External and Owner-Only (`Level A2`) Items

The following items remain **unverified or pending** and must not be claimed as complete:

1. **Cross-browser WebGPU QA:** Test the served bundle in Safari 26+ (macOS/iOS) and Firefox Nightly (`dom.webgpu.enabled = true`) in addition to Chromium.
2. **Human interactive playtest (browser and native):** Verify audio unlock on user gesture, pointer lock capture/release, combat responsiveness, and live swapchain/display frame pacing.
3. **Binaryen `>= 119` post-link `wasm-opt` pass:** Re-run `build-wasm.ps1` with Binaryen `>= 119` to measure additional post-link SIMD128 size reduction beyond LLVM fat-LTO.
4. **Linux / macOS CI matrix:** Hosted GitHub Actions jobs remain blocked by the organization Actions budget (`CI_RUNNER_LABEL` is owner-controlled `A2`).
5. **Native C/C++ plug-in DLL swap proof:** Dynamic loading of a compiled C/C++ backend across `pp-rhi` / `pp-physics` / `pp-nav` C-ABI vtables has not yet been executed (carried forward from [M9 evidence](../20261229235000-m9-gpu-demo-verification/index.evidence.md)).
6. **`cargo-deny` advisory database verification:** Run `cargo deny check` once `cargo-deny` is installed locally or CI runners are enabled.
7. **Level A2 release actions:** Creating/pushing the `v0.1.0` tag, publishing crates to `crates.io`, locking branch protection/rulesets, and flipping repository visibility from `private` to `public` require explicit repository owner approval.
