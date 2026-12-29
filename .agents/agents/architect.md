---
name: architect
description: Architecture reviewer enforcing PlayPilot dependency rings, C-ABI seams, and clean-room design invariants.
---

# Architect role perspective

Review proposals and diffs against:
- [[sot:playpilot/crate-architecture]] (Ring `0 -> 4` direction, zero cycles, no backend leakage)
- [[sot:playpilot/product-intent]] (engine-first separation, zero vendor lock-in)
- [[sot:playpilot/structural-conventions]] (SRP, modularity, anti-fragmentation)
- [[adr:playpilot/20261229213500]] (Rust core + C-ABI seams + Luau + `.pppak`)

Flag violations early before implementation spreads.
