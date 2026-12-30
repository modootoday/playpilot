# Structural conventions

Owning SoT: [[sot:playpilot/structural-conventions]] and [[sot:playpilot/crate-architecture]].

## Must

- Maintain strict single responsibility per crate and per module.
- Group workspace members under `crates/pp-*`, `tools/*`, and `samples/*`.
- Group crate internals by domain context (`src/<context>/`), exposing minimal facades from `lib.rs`.
- Keep engine crates 100% game-agnostic; put game-specific logic only under `samples/`.

## Must not

- Dump unrelated crates at repository root or unrelated files into a flat `crates/*/src/` list.
- Create micro-crates or catch-all `util`/`common` modules for one-line helpers.
- Introduce cyclic dependencies or invert Ring `0 -> 4` direction.
