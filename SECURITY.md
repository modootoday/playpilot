# Security Policy

## Reporting a Vulnerability

Please report security vulnerabilities **privately** via GitHub Security Advisories:

https://github.com/modootoday/playpilot/security/advisories/new

Do **not** open a public issue for security reports.

Include reproduction steps and affected commit/crate information. Do **not** include real secrets, private keys, or unredacted credentials.

## Supported Versions

| Release Line | Branch | Support Status |
|--------------|--------|----------------|
| `0.x` (pre-1.0) | `main` | Active development (security fixes land on `main`) |

## Sandbox and Supply-Chain Scope

PlayPilot pays particular attention to:

- Luau scripting sandbox escapes (`pp-script`)
- Memory safety or UB inside `unsafe` / C-ABI seams (`pp-rhi`, `pp-physics`, `pp-nav`, `pp-io`)
- Crafted binary asset packs (`.pppak` / `.ppfh`) causing DoS or memory corruption
- Supply-chain advisories enforced via `deny.toml`
