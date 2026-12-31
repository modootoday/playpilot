---
toc: false
title: PlayPilot Engine
description: Clean-room, open-source native AAA 3D game engine in Rust with swappable C-ABI seams, Luau scripting, and an in-browser WebGPU demo and 3D Studio editor.
sections:
  - {c: features, name: highlights, cols: 2}
  - {c: tabs, name: quickstart}
  - {c: cta, name: launch}
---
# PlayPilot Engine

A clean-room, open-source (`MIT OR Apache-2.0`) native 3D game engine built in Rust (`0.1.0-rc.3`). Explore **The Ashen Reach** — a Seoul-scale (`604 km²`) dark-fantasy open world powered by a 9-ring concentric Geo-Clipmap and `f64` floating origin — alongside the **Ashen Gate** vertical slice and live **3D Studio Editor** directly in your browser using hardware WebGPU and WASM SIMD128.

[Play WebGPU Demo](demo/index.md) [Open 3D Studio Editor](editor/index.md) [Read Architecture](docs/architecture.md) [GitHub](https://github.com/modootoday/playpilot)

## Engine Highlights

- **Strict Ring 0 to 4 Architecture** -- 14 acyclic engine crates plus offline asset cooker `pp-cook`, zero backend leakage across trait boundaries, and zero unsafe code across default workspace builds (with opt-in C-ABI FFI isolated strictly to `plugin.rs`).
- **Native and WebGPU Rendering** -- Automatic render graph with depth prepass, half-resolution SSAO, triplanar PBR rock strata, crepuscular shafts, HDR bloom, `GpuPakCache` sliced uploads, and WGSL shader hot reload running on both desktop GPUs and Chromium WebGPU.
- **Live 3D Studio & `playpilot` CLI** -- Embedded `egui` viewport editor plus the standalone `playpilot` CLI (`new`, `inspect`, `apply`, `stage`, `cook`, `run [--windowed|--render-screenshot]`, `edit`, `playtest`, `studio-stdio`, `schemas`).
- **Proven C11 Plug-Ins & Sandboxed Luau** -- Live C11 dynamic shared-library swap proofs across **all 5/5 seams** (`pp-physics`, `pp-rhi`, `pp-audio`, `pp-io`, and `pp-nav`) alongside a budgeted Luau VM (`wasm_vm` parity) and a pinned `CC0-1.0` `gitlink` asset pipeline (`PPMT`, `PPSB v2`, `PPSK` v1, `PPAN` v2 with `LINEAR` & `STEP`, `.ppworld`).

## Quick Start

### Browser WebGPU

Open the [WebGPU Live Demo](demo/index.md) to play **Ashen Gate** immediately, or launch the [3D Studio Editor](editor/index.md) directly inside your browser with zero installation.

### Native Desktop

```sh
cargo run --release -p souls-sandbox --features native-demo -- --live
```

### Build WASM Locally

```sh
pwsh -File samples/souls-sandbox/web/build-wasm.ps1 -SkipOptimize
```

## Launch in Browser

[Play Ashen Gate Demo](demo/index.md) [Open 3D Studio Editor](editor/index.md) [Getting Started Guide](docs/getting-started.md)
