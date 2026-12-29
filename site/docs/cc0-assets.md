---
title: CC0 Asset Pipeline
description: License-safe CC0-1.0 external model and rigging verification using pinned gitlink submodules.
---
# CC0 Asset Pipeline

PlayPilot validates its glTF cooking, arbitrary-joint skeletal skinning, and PBR shading against verified `CC0-1.0` third-party datasets referenced strictly as pinned `gitlink` submodules (mode `160000`) under `third_party/`. No external binary assets are copied into the engine repository.

## Pinned Submodules

| Submodule | Scope | Purpose |
| --- | --- | --- |
| `third_party/gltf-sample-assets` | Sparse-checkout CC0 allowlist only (`FlightHelmet`, `BoomBox`, `Lantern`, `ToyCar`, `SimpleSkin`, `LICENSES`) | High-resolution PBR material and texture validation |
| `third_party/universal-animation-library` | `CC0-1.0` | 53-joint, 46-clip skeletal animation corpus |
| `third_party/cc0-rigged-characters` | `CC0-1.0` | 22-joint, 10-clip rigged knight validation |

> [!IMPORTANT]
> Non-CC0 models inside mixed upstream repositories are explicitly blocked by `tools/pp-cook/tests/cc0_gitlink_tests.rs` and `third_party/cc0-manifest.toml`.

## Initialize and Run Tests

Use the helper script for your platform to initialize shallow sparse checkouts:

```sh
sh scripts/init-cc0-assets.sh
```

Or on Windows PowerShell:

```sh
pwsh -File scripts/init-cc0-assets.ps1
```

Then run the strict CC0 asset cooking tests:

```sh
PLAYPILOT_REQUIRE_CC0_ASSETS=1 cargo test -p pp-cook --test cc0_gitlink_tests
```

## Binary Codecs

- **`PPSK` v1** -- Versioned skeleton hierarchy, inverse bind matrices, and joint names.
- **`PPAN` v1** -- Versioned animation clips with translation, rotation, and scale channels.
