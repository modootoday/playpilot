# Spec classification

Owning SoT: [[sot:playpilot/agent-governance]].

## Buckets

- **`.spec/sot|adr|plan|research|evidence/`** — tracked, public product brain. Scrub secrets before writing.
- **`.agents/`** (mirrored to `.claude/`) — tracked rules, skills, and role agents. Not a dump for raw logs or SoT ledgers.
- **`README.md`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, `docs/`** — human-readable public docs.
- **`.spec.local`** — gitignored machine-private scratch. Never commit or promote without owner approval.
- **Specfold trash folder** — gitignored Specfold delete backups under `.specfold`.
