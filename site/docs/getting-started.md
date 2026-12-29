---
title: Getting Started
description: Build and run PlayPilot natively on desktop, run the test suite, and compile the WebGPU WASM browser build.
---
# Getting Started

PlayPilot targets desktop GPUs via `wgpu` (DirectX 12, Vulkan, Metal) and modern browsers via WebGPU + WebAssembly SIMD128.

## Prerequisites

- Rust stable toolchain (with `rustfmt` and `clippy`)
- For WebGPU builds: `wasm32-unknown-unknown` target and `wasm-bindgen-cli` (`0.2.130`)
- For CC0 asset tests: Git with partial clone and sparse-checkout support

## Build and Test the Workspace

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Run Native Samples

Launch the PBR showcase or the live Ashen Gate desktop build:

```sh
cargo run --release -p pbr-showcase
cargo run --release -p souls-sandbox --features native-demo -- --live
```

## Build the WebGPU Browser Bundle

Add the WASM target and build the optimized SIMD128 package:

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
```

On Windows PowerShell:

```sh
pwsh -File samples/souls-sandbox/web/build-wasm.ps1 -SkipOptimize
```

Serve `samples/souls-sandbox/web/` over HTTP (for example with Python's `http.server`) and open `index.html` in a WebGPU-capable browser.
