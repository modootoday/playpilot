---
id: evidence:playpilot/20261229235000
title: M9 GPU Demo, PlayPilot Ashen Gate, and Benchmark Verification Evidence
status: active
created: 2026-12-29T15:30:00Z
updated: 2026-12-29T15:30:00Z
owners: [playpilot]
tags: [evidence, m7, m8, m9, verification, gpu, wgpu, vulkan, benchmark, license]
rel:
  depends_on:
    - plan:playpilot/20261229220000
    - evidence:playpilot/20261229231000
    - sot:playpilot/crate-architecture
    - sot:playpilot/runtime-and-scripting-invariants
    - adr:playpilot/20261229213500
---

# M9 GPU Demo, PlayPilot Ashen Gate, and Benchmark Verification Evidence

Verification receipt recorded on branch `agy/feat/m9-ashen-gate-polish-and-evidence` on a **Windows MSVC host** (`rustc 1.99.0` / `cargo 1.99.0`) equipped with an **NVIDIA GeForce RTX 2070 SUPER** (`Vulkan` backend via `wgpu 30.0.1`).

> **Scope honesty:** GPU renders and the 60-frame benchmark below were captured **offscreen at `1280x720` (`--release`)** on a single Windows MSVC host with an NVIDIA GeForce RTX 2070 SUPER (`Vulkan`). Headless unit/integration/smoke suites ran without a window or audio device. The following remain **pending and unverified**: human owner interactive live-window playtest confirmation (OS audio, mouse grab, and swapchain pacing), Linux/macOS CI matrix execution (hosted Actions budget blocked), local/CI `cargo-deny` advisory database verification, native C/C++ plug-in DLL swap proof across C-ABI vtables, and Level A2 release actions (`v0.1.0` tag, `crates.io` publish, branch protection locks, and `private` -> `public` visibility flip).

## 1. Phase 2 Delivery Timeline

| Milestone | Commit / PR | Summary |
|-----------|-------------|---------|
| M6 | `2e01032` (PR #8) | C-ABI conformance suites (`pp-rhi`, `pp-physics`, `pp-nav`), hardening fixes, OSS docs, and headless receipt (see [M6 evidence](../20261229231000-m6-engine-verification/index.evidence.md)). |
| M7 | `beb9340` (PR #9) | Live `WgpuRhiBackend`, `ProceduralSynth` / `cpal` audio, 14-segment `evaluate_humanoid_pose`, and `GpuSceneRenderer` with 7 WGSL shaders (`debug_lines.wgsl`, `foliage.wgsl`, `particles.wgsl`, `pbr_scene.wgsl`, `post_bloom_aces.wgsl`, `shadow.wgsl`, `sky.wgsl`). |
| M8 | `3797de1` (PR #10) | `pp-io` `windowed` input backend, `pp-editor` `egui-overlay` HUD/Studio panel, and playable *PlayPilot: Ashen Gate* native 3D demo in `samples/souls-sandbox`. |
| M9 | `agy/feat/m9-ashen-gate-polish-and-evidence` (pending PR #11 merge) | Art-direction and shader polish, 60-frame offscreen RTX 2070 SUPER benchmark receipt, updated docs, and recursive SPDX audit. |

## 2. Verification Command Matrix (Windows MSVC + RTX 2070 SUPER)

| Command / Gate | Exit Code | Exact Result |
|----------------|-----------|--------------|
| `cargo test --workspace` | `0` | **`201 passed, 0 failed, 0 ignored`** (`54` suites) |
| Opt-in `pp-rhi --features wgpu-backend` | `0` | `+1` (`wgpu_backend_tests`) |
| Opt-in `pp-render --features gpu-renderer` | `0` | `+1` (`gpu_renderer_tests`) |
| Opt-in `pp-io --features windowed` | `0` | `+5` (`window_input_tests`) |
| **Combined unique test total** | `0` | **`208 unique tests passing`** |
| `cargo doc --workspace --no-deps` | `0` | Exit `0` across all `17` workspace crates |
| `cargo clippy --workspace --all-targets -- -D warnings` | `0` | Zero warnings |
| `cargo clippy --workspace --all-features -- -D warnings` | `0` | Zero warnings |
| `cargo run -p pbr-showcase -- --headless-smoke` | `0` | `frames=3 passes=9 barriers=15 aliased_bytes=133511184 saved_bytes=13478400 leaks=0` |
| `cargo run -p souls-sandbox -- --headless-sim-smoke` | `0` | `ticks=600 digest=0x8d7bc50f71b5858c pak_entries=5 pak_crc=0x40ce0a8b parries=1 stance_breaks=2 guard_counters=1 ripostes=1 roll_evades=1 swept_hits=2 hot_reload=true phase2=true grace_rest=1 perm_flag=true save_ok=true bloodstain_frames=75 render_frames=3 leaks=0` |

## 3. RTX 2070 SUPER Offscreen Renders and 60-Frame Benchmark (`1280x720`, `--release`)

Executed via `souls-sandbox --features native-demo --release` using `wgpu 30.0.1` (`Vulkan` backend) on **NVIDIA GeForce RTX 2070 SUPER**:

### 3.1 Showcase Preset Captures

```bash
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot <path.png> --shot overview|boss|phase2
```

| Shot Output | Blades | Draws | Particles | `render_ms` | `luma_avg` |
|-------------|--------|-------|-----------|-------------|------------|
| `m9_overview.png` | `13829` | `145` | `180` | `13.56` | `67.8` |
| `m9_boss.png` | `13829` | `146` | `148` | `12.50` | `90.0` |
| `m9_phase2.png` | `13829` | `147` | `270` | `13.98` | `62.7` |

### 3.2 60-Frame Offscreen Benchmark (`--bench-frames 60 --shot boss`)

```bash
cargo run -p souls-sandbox --features native-demo --release -- --bench-frames 60 --shot boss
```

Executed with **3 warmup frames + 60 timed frames** including `egui` HUD composition on `boss` preset (`1280x720`, `13,829` grass blades):

| Metric | Value |
|--------|-------|
| `min_ms` | `4.94` |
| `avg_ms` | `6.18` |
| `p95_ms` | `7.90` |
| `max_ms` | `10.43` |
| `equiv_fps` | `161.8` |

> **Measurement caveat:** `equiv_fps` is computed as `1000.0 / avg_ms` from offscreen `1280x720` GPU render + CPU readback + `egui` HUD composition on a static camera preset. Live interactive windowed frame pacing will vary with VSync, display refresh rate, OS compositor overhead, and dynamic camera/combat activity.

## 4. Recursive SPDX License Audit (`--all-features`)

Audited via `cargo metadata --format-version 1 --locked --all-features` against [`deny.toml`](../../../deny.toml) (including `OFL-1.1` and `Ubuntu-font-1.0` added for bundled `egui` font assets):

| Total Packages | Workspace (`MIT OR Apache-2.0`) | External | Disallowed | Missing License | Non-`crates.io` Sources | External Wildcards |
|----------------|---------------------------------|----------|------------|-----------------|-------------------------|--------------------|
| **`391`** | `17` | `374` | `0` | `0` | `0` | `0` |

- **Dual/tri-licensed edge disclosures:** `r-efi 7.2.0` and `self_cell 1.3.0` carry multi-license expressions that satisfy `deny.toml` permissively via their allowed license branches.
- **Tooling caveat:** `cargo-deny` is not installed locally; RustSec advisory and yanked-crate checks via `cargo deny check` remain pending local install or CI runner enablement.

## 5. Pending External and Owner-Only (`Level A2`) Items

The following items remain **unverified or pending** and must not be claimed as complete:

1. **Interactive live-window playtest (human owner):** Launch `cargo run -p souls-sandbox --features native-demo --release` on desktop hardware to confirm OS audio output, mouse capture/look, combat responsiveness, and swapchain pacing.
2. **Linux / macOS CI matrix:** Hosted GitHub Actions jobs remain blocked by the organization Actions budget (public `ubuntu-latest` workflow `ci / run`).
3. **Native C/C++ plug-in DLL swap proof:** Dynamic loading of a compiled C/C++ backend across `pp-rhi` / `pp-physics` / `pp-nav` C-ABI vtables has not yet been executed.
4. **`cargo-deny` advisory database verification:** Run `cargo deny check` once `cargo-deny` is installed locally or CI runners are enabled.
5. **Level A2 release actions:** Creating/pushing the `v0.1.0` tag, publishing crates to `crates.io`, locking branch protection/rulesets, and flipping repository visibility from `private` to `public` require explicit repository owner approval.
