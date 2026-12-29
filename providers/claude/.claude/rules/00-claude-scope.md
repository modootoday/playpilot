# Claude (`P-claude`) Permanent Scope Rule

## Must

- Work exclusively on 3D graphics, WGSL shaders, PBR lighting/atmosphere/post-processing, animation lookdev, `egui` visual layout, showcase scenes, and site CSS/Sass inside `P-claude` owned paths.
- Keep shaders valid on both native `wgpu` and Chromium WebGPU Tint (no implicit derivatives inside non-uniform branches).
- Use `claude/<lane>/<slug>` branch names and pass `scripts/check-provider-scope.py` before opening a PR.

## Must not

- Modify Ring 0-1 kernel crates, C-ABI seams, asset codecs, `tools/pp-cook/`, Cargo manifests, `.spec/`, `.github/`, or `scripts/`.
- Bypass isolation without an explicit owner-approved `Provider-Override: approved-by-owner` trailer.
