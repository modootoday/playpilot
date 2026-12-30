---
name: specfold-ops
description: Use when running Specfold commands (context, find, new, check, guard, assets, sync) in PlayPilot.
---

# Specfold operations

1. Inspect governing documents before edits:
   ```bash
   specfold context <path>
   ```
2. Validate the document graph and agent assets:
   ```bash
   specfold check
   ```
3. Enforce mechanical guards (size caps, Hangul ban, secrets, LF endings, binary quarantine):
   ```bash
   specfold guard
   ```
4. Keep `.claude/` mirrored from `.agents/` (never edit `.claude/` directly):
   ```bash
   specfold sync assets --write
   ```
5. Remember rule `S3`: every file directly under `.spec/` belongs inside a recognized type directory (`sot`, `adr`, `plan`, `research`, or `evidence`).
