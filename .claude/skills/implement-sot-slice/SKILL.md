---
name: implement-sot-slice
description: Use when implementing an accepted PlayPilot SoT slice in Rust crates, tools, or samples.
---

# Implement SoT slice

1. Read the owning SoT and run `specfold context <target-path>`.
2. Follow bottom-up ring order (`Ring 0 -> 4`, rule `70`) and verify no backend types leak past seam crates.
3. Keep engine crates game-agnostic; place validation demos inside `samples/`.
4. Write unit tests beside modules (`#[cfg(test)]`) and keep simulation tests headless-capable.
5. Justify every `unsafe` block with `// SAFETY:`.
6. Verify with:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
