# Contributing Guide

Thank you for contributing to **PlayPilot Engine**. For the short top-level summary, see [`CONTRIBUTING.md`](../CONTRIBUTING.md).

## Licensing & Contributions

PlayPilot is dual-licensed under **`MIT OR Apache-2.0`** (see [`LICENSE`](../LICENSE), [`LICENSE-MIT`](../LICENSE-MIT), and [`LICENSE-APACHE`](../LICENSE-APACHE)).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this repository is dual-licensed under `MIT OR Apache-2.0`, without any additional terms or conditions.

## Branch & Pull Request Workflow

1. Create a branch from up-to-date `main` (automated repository lanes use `agy/<lane>/<slug>` or `codex/<lane>/<slug>`; external contributors may use any descriptive branch name).
2. Keep all tracked files, docs, comments, and commit messages in **English** with Unix **LF** line endings (enforced via `.gitattributes` and automated checks).
3. Use [Conventional Commits](https://www.conventionalcommits.org/) with concise headers (`<= 72` characters), for example:
   - `feat(pp-render): add shadow cascade clamping`
   - `fix(pp-assets): reject truncated TOC entries`
   - `docs: clarify Luau reload guarantees`
4. Keep changes minimal, scoped to a single owning crate or concern, and respect the acyclic Ring `0 -> 4` dependency rules described in [architecture.md](architecture.md).
5. When changing workspace membership or public crate contracts, update the corresponding specification document before changing code.

## Required Local Checks

Before opening or updating a pull request, run:

```bash
specfold check
specfold guard
cargo fmt --all -- --check
cargo build -p pp-cook
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

When modifying optional backends, scripting, or C-ABI plug-in seams, also verify their feature tests:

```bash
cargo check -p pp-rhi --features wgpu-backend
cargo check -p pp-physics --features rapier-backend
cargo test -p pp-script --no-default-features
cargo test -p pp-physics --features c-abi-plugin
cargo test -p pp-rhi --features c-abi-plugin
cargo test -p pp-audio --features c-abi-plugin
```

## License & Supply-Chain Firewall (`deny.toml`)

All dependencies are governed by [`deny.toml`](../deny.toml) (`cargo-deny` v2 policy):

- **Allowed sources:** `crates.io` only (`unknown-registry = "deny"`, `unknown-git = "deny"`).
- **Wildcard versions:** Denied (`wildcards = "deny"`).
- **Permissive licenses only:** `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT`, `0BSD`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Unicode-3.0`, `Zlib`, `Unlicense`, `CC0-1.0`, `BSL-1.0`, and `CDLA-Permissive-2.0`. Copyleft licenses (`GPL`, `LGPL`, `AGPL`) are disallowed.
- If `cargo-deny` is installed locally, run `cargo deny check` whenever `Cargo.toml` or `Cargo.lock` changes.

## Security & Secrets

- Never commit secrets, tokens, `.env` files, private keys, or large raw art/DCC binaries (`.psd`, `.blend`, `.fbx`, `.ma`, `.mb`, `.mp4`, `.mov`, `.webm`, `.wav`, `.flac`).
- **Do not open public issues for security vulnerabilities.** Report them privately following [`SECURITY.md`](../SECURITY.md) via GitHub Security Advisories:
  <https://github.com/modootoday/playpilot/security/advisories/new>
