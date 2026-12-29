# Headless simulation and clean verification

Owning SoT: [[sot:playpilot/runtime-and-scripting-invariants]].

## Must

- Keep core simulation crates runnable in headless CI with zero GPU adapter, window, or audio device.
- Enforce deterministic fixed-timestep updates (default 60 Hz) and explicit seeded PRNG state.
- Separate rendering/platform tests from headless unit/integration tests using Cargo features or dedicated integration targets.
- Never skip, weaken, or silence failing tests to achieve green CI.
