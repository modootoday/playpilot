---
id: sot:playpilot/runtime-and-scripting-invariants
title: Runtime precision, determinism, and scripting invariants
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [runtime, precision, determinism, luau, sandbox, assets]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-intent
    - sot:playpilot/crate-architecture
---

# Runtime precision, determinism, and scripting invariants

Version 0.1.0. Normative technical invariants governing coordinates, simulation ticks, asset loading, and **Luau** scripting inside **PlayPilot**.

## Rule

### 1. Spatial precision (`f64` world / `f32` render)

1. Canonical world transforms, streaming chunk origins, and physics broadphase anchors use `f64` coordinates (supporting multi-kilometer open worlds without jitter).
2. GPU vertex/shader transforms operate in `f32` **camera-relative** space computed on CPU before upload.

### 2. Fixed-tick headless simulation

3. Gameplay and physics simulation run on a deterministic fixed timestep (default **60 Hz**), strictly decoupled from variable-rate rendering.
4. Core simulation crates MUST run headlessly (no window, GPU device, or audio hardware required) for automated CI tests and replay verification.
5. Randomness flows through explicit seeded PRNG instances (`snapshot`/`restore` capable) to support deterministic replay and networked rollback/lockstep.

### 3. Luau scripting sandbox and budgets

6. Gameplay, AI behaviors, quest logic, and community mods run in **Luau** (`MIT`, gradual static typing) with hot-reload support.
7. Before executing any untrusted or mod script, `pp-script` MUST strip dangerous OS/filesystem/process/dynamic-library globals and enforce:
   - Per-tick execution budget (target <= `2 ms` tick hook, `10 ms` event hook, `50 ms` init hook; configurable per profile).
   - Memory cap per sandbox VM instance.
   - Automatic fault quarantine after repeated consecutive runtime errors (default `3`), isolating the failing script without crashing the engine host.

### 4. Asset pipeline and streaming budget

8. Runtime loaders read GUID-indexed zero-copy binary packages (`.pppak`) produced offline by `tools/pp-cook`. Raw authoring files (`.psd`, `.blend`, `.fbx`) are never required at runtime.
9. Async asset streaming enforces an explicit LRU VRAM/memory budget with deterministic ref-counted release to avoid context loss or unbounded growth.

## Why

Encoding precision, determinism, sandboxing, and zero-copy streaming as day-one invariants prevents expensive late-stage rewrites when building open worlds and moddable AAA games.

## Verification

Manual and automated (as each crate lands):

1. `pp-world` floating-origin tests verify sub-millimeter precision beyond `100 km`.
2. `pp-script` tests confirm stripped unsafe globals, budget enforcement, and quarantine isolation.
3. Simulation crates pass `cargo test` in headless CI with zero GPU adapter present.
