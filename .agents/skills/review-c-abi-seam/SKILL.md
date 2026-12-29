---
name: review-c-abi-seam
description: Use when designing or auditing swappable middleware or graphics backend boundaries (RHI, physics, nav, audio, platform HAL).
---

# Review C-ABI / backend seam

1. Confirm higher-level crates depend only on PlayPilot traits, plain POD descriptors, and generational handles.
2. Confirm concrete backend types (`wgpu`, `ash`, `rapier3d`, `Jolt`, `Recast`, `mlua`, `steamworks`) never appear in the seam crate's public API outside feature-gated internal adapters.
3. Verify every `extern "C"` boundary specifies:
   - Explicit ownership/lifetime and allocator responsibility.
   - Stable `#[repr(C)]` layouts with fixed-width integer types.
   - Error return codes (never unwind across FFI).
   - `// SAFETY:` comments documenting pointer validity, alignment, and thread safety.
4. Confirm a headless or null backend path exists where CI testing requires it.
