---
title: Release Policy
description: Semantic Versioning 2.0.0, pre-release maturity channels, and General Availability promotion rules for PlayPilot.
---
# Release Policy

PlayPilot adheres strictly to **Semantic Versioning 2.0.0** (`MAJOR.MINOR.PATCH[-PRERELEASE]`) for all engine releases, public crates, binary pack formats, and C-ABI contracts.

## Pre-Release vs General Availability

| Stage | Version Pattern | Stability Guarantee |
| --- | --- | --- |
| Early Development | `0.y.z` | APIs may evolve between minor releases; breaking changes bump `y`. |
| Alpha | `X.Y.Z-alpha.N` | Feature integration and architecture exploration. |
| Beta | `X.Y.Z-beta.N` | Feature-complete candidate undergoing cross-platform and GPU hardening. |
| Release Candidate | `X.Y.Z-rc.N` | Code-frozen candidate awaiting final verification and sign-off. |
| General Availability | `1.0.0` and above | Strict SemVer backwards compatibility across `MINOR` and `PATCH` updates. |

## Promotion Requirements

1. Zero unresolved CI failures across formatting, lints, tests, governance guards, and `cargo-deny`.
2. Updated evidence receipts covering desktop native and WebGPU browser builds.
3. Explicit maintainer sign-off before tagging any public release or changing crate publishability.

For the full canonical specification, see `.spec/sot/release-and-versioning.sot.md` in the repository.
