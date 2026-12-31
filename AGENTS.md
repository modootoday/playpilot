# AGENTS.md — PlayPilot

Cross-tool always-on instructions. Keep this file **compact** — normative detail lives in `.spec/sot/`.
This file is a **router**, not a second Source of Truth.

## Mission

Build **PlayPilot** (`playpilot.io`) — a clean-room, open-source (`MIT OR Apache-2.0`), native AAA-oriented 3D game engine in **Rust** with swappable **C-ABI** middleware seams and **Luau** scripting.

**Engine-First:** Engine crates (`crates/pp-*`) stay game-agnostic. Validation games live exclusively under `samples/`.

## Hard constraints

1. **English only / Hangul ban** — all tracked text (`.spec/`, `AGENTS.md`, `CLAUDE.md`, `.agents/`, `.claude/`, `docs/`, `README.md`, comments, commits, PRs) is English only. **Chat with the owner MUST be in Korean.** Owning SoT: [[sot:playpilot/language-english-only]]; rule `05-english-only`.
2. **Naming lock** — `PlayPilot`, `playpilot.io`, crate prefix `pp-*`, CLI `playpilot`, cooker `pp-cook`, packs `.pppak`. Owning SoT: [[sot:playpilot/product-naming]].
3. **Acyclic rings & C-ABI seams** — Ring `0 -> 4` strictly enforced; never leak backend internals (`wgpu`, `rapier3d`, `mlua`) past seam crates. Owning SoT: [[sot:playpilot/crate-architecture]]; ADR [[adr:playpilot/20261229213500]].
4. **Precision & determinism** — `f64` world coordinates / `f32` camera-relative render, headless 60 Hz fixed-tick sim, sandboxed Luau with tick budgets and fault quarantine. Owning SoT: [[sot:playpilot/runtime-and-scripting-invariants]].
5. **Public surface & license** — `MIT OR Apache-2.0` dual license; permissive-only `deny.toml` (zero GPL/AGPL); zero secrets or machine-private `.spec.local` commits; human vs agent vocabulary split. Owning SoT: [[sot:playpilot/public-surface]].
6. **Spec-first & SemVer release order** — land `.spec/` meaning changes before code; one concern per commit; SoT `Version` != Cargo SemVer 2.0.0 release (`0.y.z`, `-alpha`/`-beta`/`-rc`, `1.0.0+` GA; Level `A2` tags/publish). Owning SoT: [[sot:playpilot/release-and-versioning]]; rules `26`, `27`, `85`, `91`.
7. **Evidence honesty** — never label `Design`, `Stub`, or `Partial` work as `Claimed`, `Verified`, or `PASS`. Report exact commands and numeric output. Rule `28`.
8. **Branch, `main` protection & PR workflow** — push only `<provider>/<lane>/<slug>` (`agy`, `claude`, or `codex`), never `main`; ruleset `30811006` enforces squash-only PRs, up-to-date rebase (`strict`), and green `ci / run` (native + `wasm32`). Max 3 open PRs. Owning SoT: [[sot:playpilot/agy-automated-development]]; rule `96`.
9. **Specfold asset sync** — `.agents/` is the sole editable source; `.claude/{rules,skills,agents}` mirrors `.agents/` (`copy_of` in `spec.toml`).
10. **Specfold loop** — before governed edits run `specfold context <path>`; before finishing run `specfold check` and `specfold guard`.
11. **Provider ownership & merge gate** — **Codex** (`P-codex`, `codex/*`) is the **sole active full-repository owner and `A0` `main` Integrator**; **Claude** (`P-claude`, 2026-12-30) and **Antigravity** (`P-agy`, 2026-12-31) are inactive/transferred. All `A0` merges require PR + up-to-date `main` + green `ci / run`; `A1` requires owner review and `A2` requires explicit owner sign-off. Owning SoT: [[sot:playpilot/ai-provider-isolation]]; rule `97`.

## Progressive disclosure

| If you are working on... | Read next |
|--------------------------|-----------|
| Product naming & identifiers | [[sot:playpilot/product-naming]] |
| Engine intent & non-goals | [[sot:playpilot/product-intent]] |
| Language policy (English tracked / Korean chat) | [[sot:playpilot/language-english-only]] + rule `05-english-only` |
| Sibling reference map | [[sot:playpilot/conventions-inherit]] |
| Agent governance & classification map | [[sot:playpilot/agent-governance]] + rule `25-spec-classification` |
| Structural / Cargo layout & `unsafe` policy | [[sot:playpilot/structural-conventions]] + rule `15-structural-conventions` |
| Crate rings & C-ABI seams | [[sot:playpilot/crate-architecture]] + ADR [[adr:playpilot/20261229213500]] |
| `f64` coords, 60 Hz sim, Luau sandbox, `.pppak` | [[sot:playpilot/runtime-and-scripting-invariants]] |
| Public OSS surface, license, `deny.toml` | [[sot:playpilot/public-surface]] + rule `80-public-surface` |
| SemVer, Pre-Release & GA release policy | [[sot:playpilot/release-and-versioning]] + rule `85-semver-and-release-policy` |
| Branching, lanes, PR lease, A0/A1/A2, CI | [[sot:playpilot/agy-automated-development]] + rule `96-agy-parallel-governance` |
| Provider ownership (`P-codex` sole active) | [[sot:playpilot/ai-provider-isolation]] + rule `97-ai-provider-isolation` |
| Role perspectives | `.agents/agents/` (`architect`, `rhi-render`, `core-sim`, `script-tools`, `verifier`) |

## Done means

| Scope | Gate |
|-------|------|
| Spec / docs / governance | `specfold check` exit 0, `specfold guard` exit 0, zero Hangul, valid links |
| Rust implementation | Owning SoT accepted; bottom-up order (rule `70`); `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` exit 0 |
| PR delivery | Fresh `codex/<lane>/<slug>` branch, clean Conventional Commits, PR body with `Summary`, `Parallel Lease`, `Verification`, and `Class` |

## Skills & agents

Canon lives under `.agents/skills/`, `.agents/rules/`, and `.agents/agents/` (mirrored to `.claude/`).
Start with skill `specfold-ops` for Specfold operations and `agy-parallel-orchestration` for multi-agent waves.

## Ambiguity

If requirements conflict, an owning SoT is missing, or a change crosses into Level `A2` (rulesets, secrets, visibility flip, releases): **stop and ask** the owner in Korean (rule `40-ambiguity-ask`).
