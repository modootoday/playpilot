# Asset Cooking and Binary Formats

PlayPilot separates offline authoring inputs from runtime loading. The `tools/pp-cook` CLI turns directories of assets, glTF 2.0 scenes, and canonical JSON manifests into deterministic, checksum-verified `.pppak` containers and typed binary chunks using codecs shared with `pp-assets` and `pp-base`.

## `pp-cook` CLI

### Commands

```bash
# Cook a directory tree into a deterministic .pppak archive
cargo run -p pp-cook -- cook --input <dir> --output <file.pppak> [--validate-refs]

# Verify header magic, TOC ordering, combined checksum, per-entry checksums, and chunk payloads
cargo run -p pp-cook -- verify --input <file.pppak>

# List archive entries (AssetId, kind, normalized logical path, payload byte length)
cargo run -p pp-cook -- inspect --input <file.pppak>

# Atomically extract and verify a baked .ppworld chunk table to JSON
cargo run -p pp-cook -- extract-world --input <file.pppak> --path <world.ppworld> --output <out.json>

# Print usage
cargo run -p pp-cook -- --help
```

- `--validate-refs` checks that every asset reference declared inside `"world"`, `"combat"`, or `"boss"` JSON manifests resolves to a cooked entry in the output archive.
- Output files are written atomically via a temporary sibling file (`sync_all` + `rename`) so interrupted cooks never leave a truncated `.pppak` or JSON file.
- If `--output` lives inside `--input`, the cooker skips its own canonical output path while walking files.

### Input Safety & Determinism Rules

- **Symlink rejection:** Directory traversal inspects `fs::symlink_metadata` and fails immediately with `EngineError::InvalidArgument` if any symlink is encountered inside `--input`.
- **Path normalization & traversal defense:** Backslashes normalize to `/`, duplicate slashes and leading `./` prefixes are collapsed, and manifests reject empty paths, absolute paths, drive-letter prefixes, and `..` segments.
- **Deterministic sorting:** Source files are collected into a `BTreeMap` keyed by normalized logical path, and `PakWriter` stores entries in a `BTreeMap` keyed by `AssetId`. Repeated cooks of identical inputs produce byte-identical `.pppak` output regardless of filesystem directory order.
- **Asset identification:** Each normalized logical path maps deterministically to a 128-bit `AssetId` derived from dual domain-separated 64-bit FNV-1a hashes (`pp_assets::AssetId::from_path`).

### Supported Authoring Inputs & Manifests

JSON manifests are parsed strictly (`#[serde(deny_unknown_fields)]`, `schema_version = 1`) and tagged by `"schema"`:

| Input | Output Entry Kind | Behavior |
|-------|-------------------|----------|
| `"schema": "heightfield"` | `AssetKind::Heightfield` | Validates grid dimensions, finite `f32` samples, and optional positive `cell_size_meters`; cooks directly into a `.ppfh` (`PPHF` v1) binary chunk. |
| `"schema": "world"` | `AssetKind::Manifest` | Validates schema version and asset references; packed verbatim. |
| `"schema": "combat"` | `AssetKind::Manifest` | Validates schema version and asset references; packed verbatim. |
| `"schema": "boss"` | `AssetKind::Manifest` | Validates schema version, identifiers, `phase_count >= 1`, and asset references; packed verbatim. |
| `*.world-chunks.json` | `.ppworld` (`BAKED_WORLD_VERSION = 1`) | Validates cell size, chunk coordinates, optional heightfield terrain, and visual/active asset references; bakes deterministically into a `.ppworld` streaming table for `pp_world::BakedWorldLoader` (`extract-world` inspects it atomically). |

Other files are classified by extension (`gltf`/`glb`/`obj`/`ppms` -> `mesh`, `png`/`jpg`/`jpeg`/`ktx2`/`dds`/`pptex` -> `texture`, `wgsl`/`hlsl`/`glsl`/`spv` -> `shader`, `ppfh` -> `heightfield`, `scene`/`ppscene` -> `scene`, `luau`/`lua` -> `script`, `wav`/`ogg`/`flac` -> `audio`, else `raw`).

## Cooked Binary Chunk Formats Summary

All binary codecs in `crates/pp-assets/src/` are **little-endian** and terminate with a trailing FNV-1a checksum (`32-bit` for `PPAK`/`PPHF`/`PPMH`/`PPTX`/`PPMT`/`PPSB`; `64-bit` for `PPSK`/`PPAN`):

| Format | Magic | Version | Module | Purpose |
|--------|-------|---------|--------|---------|
| `.pppak` | `PPAK` | `1` | `pak.rs` | GUID-indexed archive container (32-byte header, sorted TOC, zero-copy payload slices). |
| `.ppfh` | `PPHF` | `1` | `heightfield.rs` | Row-major finite `f32` terrain heightfield chunks (16-byte header). |
| `.ppmesh` | `PPMH` | `1` | `mesh_codec.rs` | Indexed triangle mesh geometry (`MeshVertex`, bounds, skin flag; 44-byte header). |
| `.pptex` | `PPTX` | `1` | `tex_codec.rs` | Mipmapped texture payloads (`TexturePixelFormat`; 24-byte header). |
| `.ppmat` | `PPMT` | `1` | `material_codec.rs` | PBR factors, alpha mode/cutoff, double-sided flag, and texture `AssetId` references. |
| `.ppbindings` | `PPSB` | `1` / `2` | `material_codec.rs` | Scene mesh/material/skeleton/animation bindings. `PPSB` v2 adds exact `f64` column-major affine glTF node world transforms (`NodeWorldTransform`). |
| Skeleton | `PPSK` | `1` | `rig_codec.rs` | Joint hierarchy, inverse bind matrices, and rest poses for skinned meshes (trailing FNV-1a 64-bit checksum). |
| Animation | `PPAN` | `2` | `rig_codec.rs` | Skeletal keyframe clips with per-track `LINEAR`/`STEP` interpolation modes independently for translation, rotation, and scale (trailing FNV-1a 64-bit checksum; legacy `PPAN` v1 rejected under no-legacy policy). Consumed by `pp-anim::Rig::from_cooked`. |
| World Table | JSON (`BAKED_WORLD_VERSION`) | `1` | `baked_world.rs` | Authored `.world-chunks.json` baked to `.ppworld` cell/chunk streaming tables consumed by `BakedWorldLoader`. |

## `.pppak` Binary Format (`PPAK` v1)

Defined in `crates/pp-assets/src/pak.rs`. All multi-byte integers are **little-endian**.

### Layout

1. **Header (32 bytes, `PAK_HEADER_SIZE`):**

   | Offset | Size | Field | Description |
   |--------|------|-------|-------------|
   | `0` | 4 | `magic` | ASCII `b"PPAK"` (`PAK_MAGIC`) |
   | `4` | 4 | `version` | `u32` format version (`1`, `PAK_VERSION`) |
   | `8` | 4 | `entry_count` | `u32` number of entries in the TOC |
   | `12` | 8 | `toc_offset` | `u64` byte offset where TOC starts |
   | `20` | 8 | `toc_length` | `u64` total byte length of the TOC |
   | `28` | 4 | `checksum` | `u32` FNV-1a checksum of header `[0..28]` extended with all TOC bytes |

2. **Payload Region (`[32..toc_offset]`):** Concatenated raw/cooked entry payloads in ascending `AssetId` order.
3. **TOC Region (`[toc_offset..toc_offset + toc_length]`):** Entries strictly sorted by ascending `AssetId`. Each entry consists of a 40-byte fixed prefix followed by UTF-8 name bytes:

   | Field | Type | Notes |
   |-------|------|-------|
   | `id` | `[u8; 16]` | Little-endian `u128` `AssetId` |
   | `kind` | `u8` | `AssetKind` tag |
   | `flags` | `u8` | Reserved; must be `0` in version `1` |
   | `name_len` | `u16` | Byte length of `name` (`<= 65535`) |
   | `data_offset` | `u64` | Payload start offset within the file |
   | `data_len` | `u64` | Payload byte length |
   | `data_checksum` | `u32` | FNV-1a 32-bit checksum of the entry payload bytes |
   | `name` | `[u8; name_len]` | UTF-8 normalized logical path |

### Reader Validation (`PakReader`)

`PakReader::from_bytes` rejects malformed inputs with `EngineError::CorruptData` (zero panics):

- Buffer smaller than 32 bytes, wrong magic, or unsupported version.
- Checked arithmetic overflow on TOC/entry bounds or entry counts exceeding TOC byte length.
- Combined header `[0..28]` + TOC FNV-1a checksum mismatch.
- Non-monotonic/duplicate `AssetId` ordering, unknown `AssetKind` tag, non-zero `flags`, invalid UTF-8 names, or trailing unconsumed TOC bytes.
- Payload ranges falling outside `[32..toc_offset)` or overlapping each other.

`PakReader::read_bytes(id)` returns a zero-copy slice into the backing `Arc<[u8]>` after verifying the entry's 32-bit FNV-1a payload checksum.

## `.ppfh` Binary Format (`PPHF` v1)

Defined in `crates/pp-assets/src/heightfield.rs` and reused directly by both `tools/pp-cook` and `crates/pp-world`. All multi-byte values are **little-endian**.

| Offset | Size | Field | Description |
|--------|------|-------|-------------|
| `0` | 4 | `magic` | ASCII `b"PPHF"` (`HEIGHTFIELD_MAGIC`) |
| `4` | 4 | `version` | `u32` format version (`1`, `HEIGHTFIELD_VERSION`) |
| `8` | 4 | `width` | `u32` grid width (must be `> 0`) |
| `12` | 4 | `depth` | `u32` grid depth (must be `> 0`) |
| `16` | `width * depth * 4` | `heights` | Row-major finite `f32` height samples (`z * width + x`) |
| `end - 4` | 4 | `checksum` | `u32` FNV-1a checksum over `[0..end - 4]` |

Both `encode_heightfield` and `decode_heightfield` reject zero dimensions, overflowing sample counts, length mismatches, non-finite (`NaN`/`Inf`) samples, wrong magic/version, and FNV-1a checksum mismatches.
