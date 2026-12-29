---
name: design-sot
description: Use when drafting or amending a PlayPilot SoT, ADR, or implementation plan before writing code.
---

# Design SoT / ADR

1. Check existing ownership with `specfold find <topic>` so you never create a competing SoT.
2. Create the document in the correct typed folder (`.spec/sot/`, `.spec/adr/`, `.spec/plan/`).
3. Include complete YAML frontmatter (`id`, `title`, `status`, `created`, `updated`, `owners` or `decision_makers`, `tags`, `verify`, `rel`).
4. Keep prose English-only, concise, and free of unverified claims (rule `28`).
5. Cite sibling conventions by reference rather than pasting mega ledgers.
6. Run `specfold check && specfold guard` and land the Spec commit **before** implementation commits (rule `27`).
