# Evidence honesty

Never fabricate, exaggerate, or infer verification status.

## Rules

- `Design`, `Planned`, `Stub`, and `Partial` MUST NOT be written as `Claimed`, `Verified`, `Production-Ready`, or `PASS`.
- Always report the exact commands executed and their numeric outcomes.
- Clearly distinguish host-only unit test runs from GPU/platform/benchmark receipts.
- Never claim FPS superiority or AAA parity without reproducible evidence stored in `.spec/evidence/`.
