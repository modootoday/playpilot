# Spec-first commit order

When normative meaning changes, land `.spec/` commits **before** implementation commits.

## Must

1. Commit `.spec/sot/**` / `.spec/adr/**` / `spec.toml` changes first as a dedicated `docs(spec): ...` commit.
2. Land agent-asset updates (`.agents/`, `.claude/`, `AGENTS.md`) separately as `chore(agents): ...`.
3. Land crate code, tools, CI, and samples in subsequent focused commits.

## Must not

- Mix SoT canonization, Rust implementation, and CI workflows in a single commit.
