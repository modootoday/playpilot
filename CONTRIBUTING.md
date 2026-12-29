# Contributing to PlayPilot

Thank you for your interest in contributing to **PlayPilot** (`playpilot.io`).

## Licensing

PlayPilot is dual-licensed under **MIT OR Apache-2.0**. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion is licensed under the same dual license without additional terms or conditions.

## Development Workflow

1. Create a fresh branch from `main` following `agy/<lane>/<slug>` (or a descriptive feature branch for external contributors).
2. Keep tracked files, comments, docs, and commit messages in **English** using Conventional Commits (`feat(scope): summary`, `fix(scope): summary`, etc.).
3. Before opening a Pull Request, run:
   ```bash
   specfold check
   specfold guard
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
4. Never commit secrets, `.env` files, large raw DCC/art binaries, or copyleft (GPL/AGPL) dependencies.
5. For architecture and governance rules, start at [`AGENTS.md`](AGENTS.md).

## Security Reports

Please do not open public issues for security vulnerabilities. See [`SECURITY.md`](SECURITY.md).
