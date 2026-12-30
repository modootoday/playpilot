# PlayPilot Engine

Clean-room, open-source-oriented native 3D game engine built in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

- **Homepage & Live WebGPU Portal:** <https://playpilot.io/> ([Live WebGPU Demo](https://playpilot.io/demo/) | [In-Browser 3D Studio Editor](https://playpilot.io/editor/))
- **Repository:** <https://github.com/modootoday/playpilot>
- **License:** Dual-licensed under [`MIT`](LICENSE-MIT) or [`Apache-2.0`](LICENSE-APACHE) (see [`LICENSE`](LICENSE))
- **Status:** Release Candidate (`0.1.0-rc.3`, SemVer 2.0.0, `PUBLIC` repository, `publish = false`) — all 14 engine crates, `tools/pp-cook` (glTF 2.0 `.glb`/`.gltf`, `.png`, `PPSK` v1 / `PPAN` v2 skeletal skinning with `LINEAR` & `STEP` interpolation, `PPMT` v1 / `PPSB` v1 & v2 node transforms, and authored `.world-chunks.json -> .ppworld` baking + `extract-world`), pinned `CC0-1.0` `gitlink` asset verification, **all 5/5 live C11 dynamic shared-library plug-in proofs** (`--features c-abi-plugin` on `pp-physics`, `pp-rhi`, `pp-audio`, `pp-io`, and `pp-nav`), the data-driven `playpilot` CLI (`ProjectRuntime` headless + opt-in `--features native-player` windowed GPU player & standalone `playpilot edit` Studio GUI), the upgraded `wgpu` PBR renderer (multi-scatter GGX, volumetric clouds, bloom pyramid, LUT grading, FXAA, `GpuPakCache` row-sliced uploads), `pp-anim` rig graphs, limb IK, foot planting & spring chains, obstacle-carving layered `pp-nav` crowds, the playable **"PlayPilot: Ashen Gate"** 3-zone 3D demo (native **and** WebGPU + WASM SIMD128 browser target optimized via Binaryen `version_134.a` `wasm-opt -Oz`: `4.02 MiB` raw / `1.69 MiB` gzip-9), and the live GitHub Pages portal (`https://playpilot.io/`, `/demo/`, `/editor/`) are implemented with **0 warnings** (`clippy -D warnings` incl. `native-player`, `native-demo`, and `wasm32` + `rustdoc -D warnings`). See [v0.1.0-rc.3 verification evidence](.spec/evidence/20261231072000-v0-1-0-rc3-release-verification/index.evidence.md), [v0.1.0-rc.2 verification evidence](.spec/evidence/20261230224000-v0-1-0-rc2-release-verification/index.evidence.md), [v0.1.0-rc.1 verification evidence](.spec/evidence/20261230100000-v0-1-0-rc1-release-verification/index.evidence.md), and [CHANGELOG.md](CHANGELOG.md).

## Architecture Overview

1. **Zero-Copy Data & Packaging:** GUID-indexed `.pppak` (`PPAK` v1) asset packs cooked offline by `tools/pp-cook` with `.ppfh` (`PPHF` v1) heightfields, `.ppmesh` (`PPMH` v1) meshes, `.pptex` (`PPTX` v1) mipmapped textures, `.ppmat` (`PPMT` v1) materials, `.ppbindings` (`PPSB` v1 & v2 with `f64` column-major glTF node world transforms), `PPSK`/`PPAN` skeletal rigs & clips, `.ppworld` baked streaming chunk tables, and glTF 2.0 (`.glb`/`.gltf` + `.png`) import.
2. **Swappable Low-Level Seams:**
   - Graphics (`pp-rhi`): `NullRhiBackend` default for headless tests; optional `wgpu-backend` (`wgpu 30.0.1`), plus opt-in `c-abi-plugin` dynamic C11 shared-library loader (`RHI_C_ABI_VERSION = 1`).
   - Physics (`pp-physics`): Deterministic `BuiltinPhysicsWorld` default; optional `rapier-backend` (`Rapier3D 0.22.0`), plus opt-in `c-abi-plugin` dynamic C11 shared-library loader (`PHYSICS_C_ABI_VERSION = 1`).
   - Audio (`pp-audio`): Multi-bus spatial DSP mixer (`NullAudioBackend`, `cpal`, Web Audio), plus opt-in `c-abi-plugin` dynamic C11 shared-library loader (`AUDIO_C_ABI_VERSION = 1`).
   - Navigation (`pp-nav`): Multi-layer 3D NavMesh, A* + SSFA funnel & crowd avoidance, plus opt-in `c-abi-plugin` dynamic C11 shared-library loader (`NavPluginInstance` / `NAV_C_ABI_VERSION = 1`).
   - Platform (`pp-io`): Action maps, input buffering, haptics, and platform HAL (`HeadlessPlatformHal`, optional `windowed`), plus opt-in `c-abi-plugin` dynamic C11 shared-library loader (`PLATFORM_C_ABI_VERSION = 1`).
3. **Engine Core Runtime:** `pp-base`, `pp-jobs`, `pp-ecs`, `pp-assets`, `pp-anim`, `pp-render`, `pp-world` (`f64` world coordinates with `f32` camera-relative rendering, deterministic 60 Hz headless simulation).
4. **Scripting & Modding:** Sandboxed **Luau** VM (`pp-script`) with gradual static typing (`PLAYPILOT_HOST_TYPES_LUAU`), `2 ms` tick budget (`ScriptBudget::headless_ci()` for CI), `16 MiB` heap cap, 3-error quarantine, transactional hot reload, and pure-Rust `wasm_vm` parity (`--no-default-features`).
5. **Tooling & Sandboxes:** Disk-backed `StudioProject`, `playpilot` CLI & headless `ProjectRuntime` (`pp-editor`), offline asset cooker (`tools/pp-cook`), and isolated validation sandboxes (`samples/`).

## Workspace Layout

```text
playpilot/
├── crates/
│   ├── pp-base/      # [implemented — headless host tests] Math, generational handles, arenas, RNG, FNV-1a, diagnostics
│   ├── pp-jobs/      # [implemented — headless host tests] Work-stealing job system, DAG JobGraph & I/O pool
│   ├── pp-ecs/       # [implemented — headless host tests] Archetype ECS & parallel scheduler
│   ├── pp-assets/    # [implemented — headless host tests] AssetId registry, .pppak/.ppfh/PPMT/PPSB/PPSK/PPAN/.ppworld codecs, LRU streaming
│   ├── pp-rhi/       # [implemented — C11 DLL & wgpu tests] Low-level GPU RHI, C-ABI loader & optional wgpu backend
│   ├── pp-render/    # [implemented — headless & GPU tests] Render Graph (DAG), PBR, CSM, volumetrics, bloom/LUT, GpuPakCache & hot reload
│   ├── pp-physics/   # [implemented — C11 DLL tests] Physics C-ABI loader, built-in 60 Hz world & optional Rapier3D
│   ├── pp-nav/       # [implemented — headless host tests] 3D NavMesh, SSFA funnel, crowd avoidance & C-ABI vtable
│   ├── pp-anim/      # [implemented — headless host tests] AnimGraph, Root Motion, 2-Bone/FABRIK IK, rig graphs & secondary motion
│   ├── pp-world/     # [implemented — headless host tests] 3-ring streaming, f64 origin, CDLOD terrain, foliage, saves & traces
│   ├── pp-audio/     # [implemented — C11 DLL tests] Multi-bus spatial DSP mixer, reverb zones & C-ABI loader
│   ├── pp-script/    # [implemented — Luau & wasm_vm tests] Sandboxed Luau VM, budgets, quarantine & hot reload
│   ├── pp-io/        # [implemented — headless & windowed tests] Input action maps, buffering, haptics & platform HAL vtable
│   └── pp-editor/    # [implemented — CLI & E2E tests] StudioProject, AI Studio command bus, ProjectRuntime & playpilot CLI
├── tools/
│   └── pp-cook/      # [implemented — headless host tests] Offline deterministic asset cooker (.pppak/.ppfh/.ppworld)
└── samples/
    ├── pbr-showcase/ # [implemented — headless & GPU smoke] Render graph, PBR, cooked rig & hot-reload smoke sandbox
    └── souls-sandbox/# [implemented — 60 Hz & WebGPU demo] 14-crate + pp-cook deterministic integration sandbox
```

## `playpilot` Project & AI Studio CLI

Create, inspect, mutate, stage, cook, run, and drive projects over stdio JSON from `pp-editor`:

```bash
cargo run -p pp-editor --bin playpilot -- new ./my-game --id my-game --name "My Game"
cargo run -p pp-editor --bin playpilot -- inspect ./my-game
cargo run -p pp-editor --bin playpilot -- apply ./my-game ./batch.json
cargo run -p pp-editor --bin playpilot -- stage ./my-game --output ./staging
cargo run -p pp-editor --bin playpilot -- cook ./my-game --output ./my-game.pppak
cargo run -p pp-editor --bin playpilot -- run ./my-game.pppak --ticks 60 --stream-budget-mb 64 --render-frames 2 --camera 0,2,6
cargo run -p pp-editor --features native-player --bin playpilot -- run ./my-game.pppak --windowed
cargo run -p pp-editor --features native-player --bin playpilot -- run ./my-game.pppak --render-screenshot preview.png --width 640 --height 360
cargo run -p pp-editor --features native-player --bin playpilot -- edit ./my-game
cargo run -p pp-editor --bin playpilot -- playtest ./my-game --seed 1 --ticks 60 --target-fps 60
cargo run -p pp-editor --bin playpilot -- studio-stdio ./my-game
cargo run -p pp-editor --bin playpilot -- schemas
```

Default `playpilot run` executes headlessly (`NullRhiBackend` + `NullAudioBackend` + `BuiltinPhysicsWorld` + `CookedScene` + `BakedWorldLoader` + sandboxed Luau). Building `pp-editor` with `--features native-player` enables live windowed GPU/audio playback (`playpilot run --windowed`), offscreen GPU PNG captures (`--render-screenshot`), and the standalone Studio GUI (`playpilot edit <project-dir>`).

## Playable Native 3D Demo: *PlayPilot: Ashen Gate*

Launch the live `1280x720` native demo (`wgpu 30.0.1` + `egui` HUD/Studio overlay + `cpal` procedural audio + Luau boss AI hot reload):

```bash
cargo run -p souls-sandbox --features native-demo --release
```

Capture offscreen showcase PNGs or run the 60-frame GPU benchmark:

```bash
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot overview.png --shot overview
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot boss.png --shot boss
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot phase2.png --shot phase2
cargo run -p souls-sandbox --features native-demo --release -- --render-screenshot editor.png --shot editor
cargo run -p souls-sandbox --features native-demo --release -- --bench-frames 60 --shot boss
```

### Controls

| Key / Input | Action |
|-------------|--------|
| `WASD` | Move |
| `Shift` | Sprint |
| `Space` | Dodge roll |
| `1` / `2` / `3` | Swap weapon (`Longsword & Shield` / `Colossal Ash Greatsword` / `Twin Curved Daggers`) |
| `LMB` | Light attack / Critical Riposte (on stance-broken foe) |
| `RMB` / `Shift+LMB` | Heavy attack |
| `F` | Weapon FP Skill |
| `V` / `Ctrl` | Guard / Block |
| `C` | Parry |
| `R` | Heal (flask — `3` base, `5` after Golden Seed chest) |
| `Q` / `MMB` | Target lock-on |
| `E` | Interact (Site of Grace / Chest / Fog Gate) |
| `F1` | Toggle PlayPilot Studio (3D picking, transform inspector, Undo/Redo, JSON blueprint, SSAO/God-Rays) |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo Studio scene edits |
| `F2` | Hot-reload Luau boss AI script |
| `F3` | Cycle atmosphere mood |
| `F5` | Toggle NavMesh / hitbox debug visualization |
| `F6` / `F9` | Save / Load |
| `H` | Toggle controls hint |
| `Tab` / `Esc` | Toggle cursor grab / Close overlay or exit |

## WebGPU + WASM (Browser)

Build the optimized SIMD128 `wasm32-unknown-unknown` bundle (`[profile.wasm-release]`, `wasm-bindgen 0.2.130`) and serve it locally — **zero COOP/COEP headers required**:

```powershell
.\samples\souls-sandbox\web\build-wasm.ps1 -SkipOptimize
python -m http.server 8088 --bind 127.0.0.1 --directory samples\souls-sandbox\web
```

Open `http://127.0.0.1:8088/` in a WebGPU-capable browser (Chrome/Edge 113+, Safari 26+, or Firefox Nightly with `dom.webgpu.enabled = true`).

- **Bundle size (zero `.wasm` committed to git):** After Binaryen `version_134.a` `wasm-opt -Oz --enable-simd` in `pages.yml` (`52852106648`), `souls_sandbox_bg.wasm` shrinks from `6,619,255 bytes` (`6.31 MiB`) raw / `2,043,013 bytes` gzip-9 to **`4,212,334 bytes` (`4.02 MiB`) raw / `1,773,064 bytes` (`1.69 MiB`) gzip-9**; `souls_sandbox.js` is `~105 KiB`.
- **Single-threaded web runtime:** `pp-jobs` runs inline and `pp-audio` schedules lookahead stereo PCM via Web Audio `AudioBufferSourceNode`, so neither `SharedArrayBuffer` nor `AudioWorklet` (nor COOP/COEP isolation headers) is required.
- **Post-link optimization note:** GitHub Pages CI (`.github/workflows/pages.yml`) runs SHA-256 verified Binaryen `version_134.a` (`wasm-opt -Oz --enable-simd`); locally, Binaryen `wasm-opt 117` crashes on Rust 1.99 SIMD128 (`Precompute.cpp:838`), so `build-wasm.ps1` retains the fat-LTO LLVM `wasm-release` output unless Binaryen `>= 119` is installed.

## Quickstart (Verification & Headless Smoke)

```bash
specfold check
specfold guard
cargo fmt --all -- --check
cargo build -p pp-cook
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings
cargo clippy --target wasm32-unknown-unknown -p souls-sandbox --no-default-features --features web-demo --lib -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo test --workspace
cargo test -p pp-script --no-default-features
cargo test -p pp-physics --features c-abi-plugin
cargo test -p pp-rhi --features c-abi-plugin
cargo test -p pp-audio --features c-abi-plugin
cargo test -p pp-io --features c-abi-plugin
cargo test -p pp-nav --features c-abi-plugin
cargo run -p pbr-showcase -- --headless-smoke
cargo run -p souls-sandbox -- --headless-sim-smoke
cargo run -p souls-sandbox -- --playtest-telemetry
```

## Current Scope & Verification Notes

- **Observed on `v0.1.0-rc.3` (Windows MSVC `rustc 1.99.0`, GitHub Actions Ubuntu/Windows/macOS CI, live Chromium WebView WebGPU on `https://playpilot.io/`):**
  - `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p pp-io --all-targets --features c-abi-plugin -- -D warnings`, `cargo clippy -p pp-nav --all-targets --features c-abi-plugin -- -D warnings`, `cargo clippy -p pp-editor --all-targets --features native-player -- -D warnings`, `cargo clippy -p souls-sandbox --all-targets --features native-demo -- -D warnings`, `wasm32-unknown-unknown` WebGPU `clippy -D warnings`, and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`: **0 warnings**.
  - `cargo test --workspace`: **`389 passed, 0 failed, 1 ignored`** (opt-in `PLAYPILOT_WORLD_ACCEPTANCE_PACK`), plus `cargo test -p pp-editor --features native-player` (**`27 passed, 0 failed`**, live GPU PNG renders with `0` leaks), `cargo test -p pp-script --no-default-features` (**`7 passed, 0 failed`**), `cargo test -p pp-physics --features c-abi-plugin` (C11 `.dll`/`.so` dynamic swap `2/2`, `20 passed`), `cargo test -p pp-rhi --features c-abi-plugin` (C11 `.dll`/`.so` dynamic swap `2/2`, `15 passed`), `cargo test -p pp-audio --features c-abi-plugin` (C11 `.dll`/`.so` dynamic swap + PCM `2/2`, `13 passed`), `cargo test -p pp-io --features c-abi-plugin` (C11 `.dll`/`.so` dynamic swap + 1.5 KiB cloud save `2/2`, `14 passed`), and `cargo test -p pp-nav --features c-abi-plugin` (C11 `.dll`/`.so` dynamic & adversarial swap `4/4`, `24 passed`).
  - Headless smoke checks: `pbr-showcase --headless-smoke` (`frames=3`, `passes=9`, `barriers=18`, `leaks=0`), `souls-sandbox --headless-sim-smoke` (`ticks=600`, `digest=0x8d7bc50f71b5858c`, `pak_crc=0x40ce0a8b`, `leaks=0`), and `souls-sandbox --playtest-telemetry` (`passed=true`, `overlap_pairs=0`, `rhi_leaks=0`, `avg_tick_us=5.91`, `within_budget=true`).
  - Supply-chain & static hygiene: `.github/workflows/ci.yml` executes full `cargo deny check` (`advisories`, `licenses`, `bans`, `sources`), `c-abi-plugin` C11 dynamic swap suites, `wasm_vm`, `native-player` & `native-demo` clippy, `rustdoc -D warnings`, prebuilt `pp-cook` E2E tests, and Ubuntu/Windows/macOS CI checks; `17/17` crates locked to `0.1.0-rc.3` (`publish = false`).
  - Live GitHub Pages portal (`https://playpilot.io/`, `/demo/`, `/editor/`): verified HTTP `200`, `0` console errors, `0` failed requests, rendering at `60.0 FPS` (`16.67 ms`) with volumetric clouds, bloom, FXAA, and docked `PLAYPILOT STUDIO` egui panel.
- **Pending / owner `A2` sign-off:**
  - `v1.0.0` GA prerequisites: cross-browser Safari/Firefox WebGPU QA, human owner interactive browser/native playtest confirmation (audio unlock, pointer lock, combat feel, hit-flash bloom tuning), post-soak `v0.1.0` tag, and Ring `0 -> 4` `crates.io` publish (`publish = false` -> `true`).

## Documentation & Community

- [Live WebGPU Portal (GitHub Pages)](https://playpilot.io/)
- [Live WebGPU Demo](https://playpilot.io/demo/)
- [In-Browser 3D Studio Editor](https://playpilot.io/editor/)
- [Getting Started](docs/getting-started.md)
- [Architecture Overview](docs/architecture.md)
- [Sandboxed Luau Scripting](docs/scripting-luau.md)
- [Asset Cooking & Binary Formats](docs/asset-cooking.md)
- [Contributing Guide](docs/contributing.md)
- Community files: [`CONTRIBUTING.md`](CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), [`SECURITY.md`](SECURITY.md)
- Release & SemVer policy: [`.spec/sot/release-and-versioning.sot.md`](.spec/sot/release-and-versioning.sot.md)
- Permanent 2-provider AI isolation (`Codex` / `Antigravity`, `v0.4.0`, `Claude` lane transferred to `Codex`): [`.spec/sot/ai-provider-isolation.sot.md`](.spec/sot/ai-provider-isolation.sot.md)
- Agent & maintainer governance router: [`AGENTS.md`](AGENTS.md)

## CC0-1.0 Third-Party Asset Verification

High-resolution PBR and rigged skeletal test assets are linked strictly as pinned `gitlink` submodules (mode `160000`) under `third_party/` (zero raw third-party binaries committed to this repository).

```bash
sh scripts/init-cc0-assets.sh
PLAYPILOT_REQUIRE_CC0_ASSETS=1 cargo test -p pp-cook --test cc0_gitlink_tests
```

On Windows PowerShell:

```powershell
pwsh -File scripts/init-cc0-assets.ps1
$env:PLAYPILOT_REQUIRE_CC0_ASSETS="1"; cargo test -p pp-cook --test cc0_gitlink_tests
```
