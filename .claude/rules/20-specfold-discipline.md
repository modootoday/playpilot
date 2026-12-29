# Specfold discipline

Treat `.spec/` as the single normative Source of Truth. Never rely on chat-only folklore for lasting rules.

## Workflow

1. Before editing governed files: run `specfold context <path>`.
2. Keep every file directly under `.spec/` inside a recognized type directory (`sot/`, `adr/`, `plan/`, `research/`, `evidence/`). Do not place loose `README.md` at `.spec/`.
3. Update existing owning documents instead of creating competing duplicates.
4. After edits: run `specfold check` and `specfold guard`.
