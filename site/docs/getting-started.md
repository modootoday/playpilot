---
title: Getting Started
description: Build and run PlayPilot natively on desktop, run the test suite and C-ABI plugin proofs, use the playpilot CLI, and compile the WebGPU WASM browser build.
---
# Getting Started

PlayPilot (`0.1.0-rc.3`) targets desktop GPUs via `wgpu` (DirectX 12, Vulkan, Metal) and modern browsers via WebGPU + WebAssembly SIMD128.

## Prerequisites

- Rust stable toolchain (with `rustfmt` and `clippy`)
- C11 compiler (`cc`/`gcc`/`clang`) for opt-in `c-abi-plugin` dynamic swap proofs
- On Linux: `libasound2-dev` and `pkg-config` for `--features native-demo`
- For WebGPU builds: `wasm32-unknown-unknown` target and `wasm-bindgen-cli` (`0.2.130`)
- For CC0 asset tests: Git with partial clone and sparse-checkout support

## Build and Test the Workspace

```sh
cargo fmt --all -- --check
cargo build -p pp-cook
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p pp-script --no-default-features
cargo test -p pp-physics --features c-abi-plugin
cargo test -p pp-rhi --features c-abi-plugin
cargo test -p pp-audio --features c-abi-plugin
cargo test -p pp-io --features c-abi-plugin
cargo test -p pp-nav --features c-abi-plugin
```

## Use the `playpilot` CLI

```sh
cargo run -p pp-editor --bin playpilot -- new ./my-game --id my-game --name "My Game"
cargo run -p pp-editor --bin playpilot -- cook ./my-game --output ./my-game.pppak
cargo run -p pp-editor --bin playpilot -- run ./my-game.pppak --ticks 60
cargo run -p pp-editor --features native-player --bin playpilot -- run ./my-game.pppak --windowed
cargo run -p pp-editor --features native-player --bin playpilot -- edit ./my-game
cargo run -p pp-editor --bin playpilot -- schemas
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
