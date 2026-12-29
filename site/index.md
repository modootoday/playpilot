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

A clean-room, open-source (`MIT OR Apache-2.0`) native 3D game engine built in Rust. Explore the **Ashen Gate** Souls-like vertical slice and the live **3D Studio Editor** directly in your browser using hardware WebGPU and WASM SIMD128.

[Play WebGPU Demo](demo/index.md) [Open 3D Studio Editor](editor/index.md) [Read Architecture](docs/architecture.md) [GitHub](https://github.com/modootoday/playpilot)

## Engine Highlights

- **Strict Ring 0 to 4 Architecture** -- 14 acyclic engine crates plus offline asset cooker `pp-cook`, zero backend leakage across trait boundaries, and zero unsafe code across workspace crates.
- **Native and WebGPU Rendering** -- Automatic render graph with depth prepass, half-resolution SSAO, triplanar PBR rock strata, crepuscular shafts, HDR bloom, and WGSL shader hot reload running on both desktop GPUs and Chromium WebGPU.
- **Live 3D Studio Editor** -- Embedded `egui` viewport editor featuring 3D raycast picking, transform inspector, undo/redo command history, JSON blueprint export, render graph inspection, and frame telemetry.
- **Sandboxed Luau and CC0 Assets** -- Budgeted Luau scripting VM with fault quarantine alongside a pinned `CC0-1.0` `gitlink` asset pipeline (`PPSK`/`PPAN` skeletal skinning and animation codecs).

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
