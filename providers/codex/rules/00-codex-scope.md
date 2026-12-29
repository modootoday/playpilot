# Codex (`P-codex`) Permanent Scope Rule

## Must

- Work exclusively on 3D geometry, RHI backend implementations, render graph compilation, procedural terrain/foliage/streaming, binary asset codecs, `tools/pp-cook/`, NavMesh/SSFA/crowd algorithms, and adversarial tests inside `P-codex` owned paths.
- Back every codec and parser change with deterministic round-trip and malformed-input rejection tests (zero panics, zero `unwrap()`/`expect()` on runtime paths).
- Use `codex/<lane>/<slug>` branch names and pass `scripts/check-provider-scope.py` before opening a PR.

## Must not

- Modify WGSL shaders, lighting/post lookdev, `egui` visual layout, Ring 0-1 kernel crates, C-ABI contracts, Cargo manifests, `.spec/`, `.github/`, or `scripts/`.
- Bypass isolation without an explicit owner-approved `Provider-Override: approved-by-owner` trailer.
