# SemVer 2.0.0 and Release Policy

Owning SoT: [[sot:playpilot/release-and-versioning]]. See also rule `26-sot-version-vs-release`.

## Must

- Follow strict **SemVer 2.0.0** (`MAJOR.MINOR.PATCH[-PRERELEASE]`) in lockstep via root `Cargo.toml` `[workspace.package] version`.
- Use immutable annotated tags `vMAJOR.MINOR.PATCH[-PRERELEASE]`; never move, force-push, or delete published tags.
- Use pre-release channels strictly in order: `-alpha.N` (preview), `-beta.N` (feature freeze; ADR + owner sign-off for API/ABI changes), `-rc.N` (code-complete; blocker/security/doc fixes only).
- Promote GA `X.Y.Z` only from a soak-verified `X.Y.Z-rc.N` commit with zero unverified code delta.
- Mark `-alpha.N`, `-beta.N`, and `-rc.N` GitHub Releases as `Pre-release = true`.
- Gate `1.0.0` GA on zero High/Critical bugs or advisories, frozen Rust API and C-ABI vtables (with C/C++ DLL swap proof), versioned `PPAK`/`PPHF`/`PPMH`/`PPTX` formats, green multi-platform + WebGPU/WASM CI, complete docs + `CHANGELOG.md`, and committed `.spec/evidence/` receipt.
- Treat `v*` tags, GitHub Releases, `publish = false -> true`, `crates.io` publication (Ring `0 -> 4` order), `cargo yank`, rulesets, and visibility flips as **Level `A2`** owner-approved actions.

## Must not

- Publish `0.0.x` bootstrap builds or `+build` metadata to `crates.io`.
- Introduce breaking Rust API, C-ABI slot, binary format, or MSRV changes in a `PATCH` release.
- Confuse Specfold SoT body `Version x.y.z` (doc revision) with Cargo release versions.
- Cut releases from dirty branches, unverified commits, or red CI.
