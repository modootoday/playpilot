# Rust conventions

Follow idiomatic Rust and the workspace lint configuration in `Cargo.toml`, `rustfmt.toml`, and `clippy.toml`.

## Must

- Keep `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean.
- Document public items with concise rustdoc comments.
- Justify every `unsafe` block with an explicit `// SAFETY:` comment explaining the upheld invariants.
- Prefer explicit typed errors (`Result<T, E>`) over `unwrap()`/`expect()` on runtime paths.
- Keep unit tests adjacent to owning code (`#[cfg(test)]`) and integration tests under `crates/*/tests/`.
