---
id: sot:playpilot/product-intent
title: PlayPilot engine product intent and scope
status: active
created: 2026-12-29T12:35:00Z
updated: 2026-12-29T12:35:00Z
owners: [role:engine-owner]
tags: [intent, scope, clean-room, open-source, aaa]
verify: manual
rel:
  depends_on:
    - sot:playpilot/product-naming
---

# PlayPilot engine product intent and scope

Version 0.1.0. Normative product intent for **PlayPilot**.

## Rule

### Mission

1. **PlayPilot** is a clean-room, open-source (`MIT OR Apache-2.0`), native AAA-oriented 3D game engine written in **Rust** with swappable **C-ABI** middleware seams and **Luau** gameplay scripting.
2. **Engine-First separation:** Engine crates MUST remain completely game-agnostic. Validation lives in isolated `samples/` sandboxes (`pbr-showcase`, `souls-sandbox`), never hard-coded inside `crates/pp-*`.
3. **Zero vendor lock-in:** Core architecture, binary formats, and runtime APIs MUST NOT depend on proprietary game engines, closed-source SDKs, or copyleft (GPL/AGPL) dependencies.
4. **Long-term headroom:** Design every core subsystem from day one for:
   - `f64` world-space precision with `f32` camera-relative rendering.
   - Multi-threaded work-stealing execution with zero GC pauses in simulation.
   - Offline-cooked zero-copy binary packs (`.pppak`) and async VRAM-budgeted streaming.
   - Swappable low-level backends (`RHI`, physics, navigation, audio, platform HAL).

### Non-goals

- Shipping a single hard-coded game title inside the engine workspace.
- Guaranteeing web/Electron parity inside core native engine crates (optional web targets remain a secondary backend concern behind `pp-rhi`).
- Claiming production AAA readiness, console certification, or benchmark superiority without reproducible receipts.

### Release honesty

- Current repository status is **pre-1.0 scaffold (`0.1.0`)**. Only implemented and tested crates may be described as working; planned crates remain marked **planned / design**.

## Why

An engine built cleanly from first principles avoids dead ends when scaling from small prototypes to streaming open worlds, multi-core rendering, and community modding.

## Verification

Manual:

1. No game-specific progression logic (currency, waves, fixed character lore) exists under `crates/pp-*`.
2. `deny.toml` enforces permissive-only licenses.
3. Public docs accurately separate implemented crates from planned architecture.
