//! Integration tests for `pp-cook` library and CLI binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use pp_assets::{
    AssetId, AssetKind, PakReader, PakWriter, TexturePixelFormat, decode_heightfield, decode_mesh,
    decode_texture,
};
use pp_base::EngineError;
use pp_cook::{
    CookConfig, CookManifest, cook_directory, cook_gltf_bytes, cook_png_bytes, inspect_pak_file,
    validate_logical_path, verify_pak_file,
};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("pp_cook_test_{label}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(full, bytes).expect("write fixture file");
}

fn populate_sample_project(root: &Path) {
    let world_json = r#"{
  "schema": "world",
  "schema_version": 1,
  "world_id": "greybox-arena",
  "title": "Greybox Arena",
  "cell_size_meters": 64.0,
  "assets": [
    { "path": "scripts/ai.luau", "kind": "script", "tags": ["ai"] },
    { "path": "terrain/main.ppfh", "kind": "heightfield" },
    { "path": "data/table.bin", "kind": "raw" }
  ]
}"#;
    let combat_json = r#"{
  "schema": "combat",
  "schema_version": 1,
  "profile_id": "core-melee",
  "tick_rate_hz": 60,
  "assets": [
    { "path": "scripts/ai.luau", "kind": "script" }
  ]
}"#;
    let boss_json = r#"{
  "schema": "boss",
  "schema_version": 1,
  "boss_id": "iron-sentinel",
  "display_name": "Iron Sentinel",
  "phase_count": 2,
  "assets": []
}"#;
    let heightfield_json = r#"{
  "schema": "heightfield",
  "schema_version": 1,
  "width": 3,
  "depth": 2,
  "cell_size_meters": 2.0,
  "heights": [0.0, 1.5, 3.0, -1.0, 2.25, 4.5]
}"#;
    let script_luau = b"local function on_tick(dt: number): number\n  return dt * 2.0\nend\n";
    let raw_blob = b"\x00\x01\x02PLAYPILOT-RAW\xff";

    write_file(root, "manifests/world.json", world_json.as_bytes());
    write_file(root, "manifests/combat.json", combat_json.as_bytes());
    write_file(root, "manifests/boss.json", boss_json.as_bytes());
    write_file(
        root,
        "terrain/main.heightfield.json",
        heightfield_json.as_bytes(),
    );
    write_file(root, "scripts/ai.luau", script_luau);
    write_file(root, "data/table.bin", raw_blob);
}

#[test]
fn cook_is_byte_identical_across_repeated_runs() {
    let dir = TempDir::new("determinism");
    let src = dir.path().join("src");
    populate_sample_project(&src);

    let out_a = dir.path().join("out_a.pppak");
    let out_b = dir.path().join("out_b.pppak");

    let report_a = cook_directory(&CookConfig::new(&src, &out_a)).expect("cook a");
    let report_b = cook_directory(&CookConfig::new(&src, &out_b)).expect("cook b");

    assert_eq!(report_a, report_b);
    let bytes_a = fs::read(&out_a).expect("read a");
    let bytes_b = fs::read(&out_b).expect("read b");
    assert_eq!(bytes_a, bytes_b);
}

#[test]
fn full_round_trip_manifest_heightfield_script_and_raw() {
    let dir = TempDir::new("roundtrip");
    let src = dir.path().join("src");
    populate_sample_project(&src);
    let pak_path = dir.path().join("bundle.pppak");

    let mut cfg = CookConfig::new(&src, &pak_path);
    cfg.validate_references = true;
    let cook_report = cook_directory(&cfg).expect("cook");

    assert_eq!(cook_report.entry_count, 6);
    assert_eq!(cook_report.manifests_validated, 4);
    assert_eq!(cook_report.heightfields_cooked, 1);

    let verify_report = verify_pak_file(&pak_path).expect("verify");
    assert_eq!(verify_report.entry_count, 6);
    assert_eq!(verify_report.heightfields_verified, 1);
    assert_eq!(verify_report.checksum, cook_report.checksum);
    assert_eq!(verify_report.total_bytes, cook_report.output_bytes);

    let reader = PakReader::open_file(&pak_path).expect("open pak");

    let hf_id = AssetId::from_path("terrain/main.ppfh");
    let hf_bytes = reader.read_bytes(hf_id).expect("read heightfield");
    let hf_chunk = decode_heightfield(hf_bytes).expect("decode heightfield");
    assert_eq!(hf_chunk.width, 3);
    assert_eq!(hf_chunk.depth, 2);
    assert_eq!(hf_chunk.heights, vec![0.0, 1.5, 3.0, -1.0, 2.25, 4.5]);
    assert_eq!(
        reader.entry(hf_id).expect("hf entry").kind,
        AssetKind::Heightfield
    );

    let script_id = AssetId::from_path("scripts/ai.luau");
    let script_bytes = reader.read_bytes(script_id).expect("read script");
    assert_eq!(
        script_bytes,
        b"local function on_tick(dt: number): number\n  return dt * 2.0\nend\n"
    );
    assert_eq!(
        reader.entry(script_id).expect("script entry").kind,
        AssetKind::Script
    );

    let raw_id = AssetId::from_path("data/table.bin");
    assert_eq!(
        reader.read_bytes(raw_id).expect("read raw"),
        b"\x00\x01\x02PLAYPILOT-RAW\xff"
    );
    assert_eq!(
        reader.entry(raw_id).expect("raw entry").kind,
        AssetKind::Raw
    );

    let world_id = AssetId::from_path("manifests/world.json");
    let world_bytes = reader.read_bytes(world_id).expect("read world manifest");
    assert!(matches!(
        CookManifest::parse_json(world_bytes).expect("parse world"),
        CookManifest::World(_)
    ));
    assert_eq!(
        reader.entry(world_id).expect("world entry").kind,
        AssetKind::Manifest
    );

    let entries = inspect_pak_file(&pak_path).expect("inspect");
    assert_eq!(entries.len(), 6);
}

#[test]
fn corruption_detection_rejects_flipped_byte_and_corrupt_ppfh() {
    let dir = TempDir::new("corrupt");
    let src = dir.path().join("src");
    populate_sample_project(&src);
    let pak_path = dir.path().join("valid.pppak");
    cook_directory(&CookConfig::new(&src, &pak_path)).expect("cook");

    let valid_bytes = fs::read(&pak_path).expect("read valid");
    let bad_path = dir.path().join("bad.pppak");
    for offset in [0usize, 10, valid_bytes.len() / 2, valid_bytes.len() - 1] {
        let mut flipped = valid_bytes.clone();
        flipped[offset] ^= 0x01;
        fs::write(&bad_path, &flipped).expect("write corrupt");
        let err = verify_pak_file(&bad_path).expect_err("must reject flipped byte");
        assert!(
            matches!(err, EngineError::CorruptData(_)),
            "expected CorruptData for offset {offset}, got {err:?}"
        );
    }

    // Valid .pppak checksum wrapping an invalid .ppfh payload must also fail.
    let mut writer = PakWriter::new();
    let id = AssetId::from_path("terrain/broken.ppfh");
    writer
        .add_entry(
            id,
            AssetKind::Heightfield,
            "terrain/broken.ppfh",
            b"NOT-A-VALID-PPHF".to_vec(),
        )
        .expect("add broken hf");
    let forged_path = dir.path().join("forged.pppak");
    writer.write_to_file(&forged_path).expect("write forged");
    let err = verify_pak_file(&forged_path).expect_err("must reject corrupt ppfh");
    assert!(matches!(err, EngineError::CorruptData(_)));
}

#[test]
fn schema_validation_rejects_invalid_manifests_and_dimensions() {
    let dir = TempDir::new("schema");

    // 1. Mismatched heightfield sample count.
    let bad_hf = dir.path().join("bad_hf");
    write_file(
        &bad_hf,
        "terrain.heightfield.json",
        br#"{
  "schema": "heightfield",
  "schema_version": 1,
  "width": 2,
  "depth": 2,
  "heights": [1.0, 2.0]
}"#,
    );
    let err = cook_directory(&CookConfig::new(&bad_hf, dir.path().join("out1.pppak")))
        .expect_err("must reject mismatched heightfield");
    assert!(matches!(err, EngineError::InvalidArgument(_)));

    // 2. Unsupported schema version.
    let bad_ver = dir.path().join("bad_ver");
    write_file(
        &bad_ver,
        "world.json",
        br#"{
  "schema": "world",
  "schema_version": 99,
  "world_id": "test",
  "title": "Test"
}"#,
    );
    let err = cook_directory(&CookConfig::new(&bad_ver, dir.path().join("out2.pppak")))
        .expect_err("must reject bad schema_version");
    assert!(matches!(err, EngineError::InvalidArgument(_)));

    // 3. Unknown field rejected by deny_unknown_fields.
    let bad_field = dir.path().join("bad_field");
    write_file(
        &bad_field,
        "boss.json",
        br#"{
  "schema": "boss",
  "schema_version": 1,
  "boss_id": "b1",
  "display_name": "Boss",
  "phase_count": 1,
  "unexpected": true
}"#,
    );
    let err = cook_directory(&CookConfig::new(&bad_field, dir.path().join("out3.pppak")))
        .expect_err("must reject unknown field");
    assert!(matches!(err, EngineError::InvalidArgument(_)));

    // 4. Missing referenced asset when validate_references is enabled.
    let missing_ref = dir.path().join("missing_ref");
    write_file(
        &missing_ref,
        "world.json",
        br#"{
  "schema": "world",
  "schema_version": 1,
  "world_id": "w1",
  "title": "World",
  "assets": [{ "path": "meshes/missing.glb", "kind": "mesh" }]
}"#,
    );
    let mut cfg = CookConfig::new(&missing_ref, dir.path().join("out4.pppak"));
    cfg.validate_references = true;
    let err = cook_directory(&cfg).expect_err("must reject missing ref");
    assert!(matches!(err, EngineError::NotFound(_)));

    // 5. Path traversal and absolute paths rejected.
    assert!(validate_logical_path("../escape.bin").is_err());
    assert!(validate_logical_path("/abs/path.bin").is_err());
    assert!(validate_logical_path("C:\\windows\\sys.bin").is_err());
    assert_eq!(
        validate_logical_path("./scripts\\ai.luau").expect("valid path"),
        "scripts/ai.luau"
    );
}

#[test]
fn cook_rejects_symlinks_and_junctions_in_input_directory() {
    let dir = TempDir::new("symlink_reject");
    let src = dir.path().join("src");
    let outside = dir.path().join("outside");
    write_file(&src, "ok.txt", b"safe");
    write_file(&outside, "secret.txt", b"outside-root");

    let link_path = src.join("escape_link");
    #[cfg(windows)]
    let created = {
        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                link_path.to_str().expect("utf8"),
                outside.to_str().expect("utf8"),
            ])
            .status()
            .expect("invoke mklink /J");
        status.success()
    };
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&outside, &link_path).is_ok();
    #[cfg(not(any(windows, unix)))]
    let created = false;

    assert!(
        created,
        "expected test symlink/junction creation to succeed"
    );

    let err = cook_directory(&CookConfig::new(&src, dir.path().join("out.pppak")))
        .expect_err("cook_directory must reject symlinks/junctions");
    assert!(
        matches!(err, EngineError::InvalidArgument(_)),
        "expected InvalidArgument, got {err:?}"
    );
}

#[test]
fn cli_smoke_test_cook_verify_inspect() {
    let dir = TempDir::new("cli");
    let src = dir.path().join("src");
    populate_sample_project(&src);
    let pak_path = dir.path().join("cli_out.pppak");
    let exe = env!("CARGO_BIN_EXE_pp-cook");

    let cook_out = Command::new(exe)
        .args([
            "cook",
            "--input",
            src.to_str().expect("utf8"),
            "--output",
            pak_path.to_str().expect("utf8"),
            "--validate-refs",
        ])
        .output()
        .expect("run pp-cook cook");
    assert!(
        cook_out.status.success(),
        "cook failed: stderr={}",
        String::from_utf8_lossy(&cook_out.stderr)
    );
    assert!(String::from_utf8_lossy(&cook_out.stdout).contains("cooked 6 entries"));

    let verify_out = Command::new(exe)
        .args(["verify", "--input", pak_path.to_str().expect("utf8")])
        .output()
        .expect("run pp-cook verify");
    assert!(
        verify_out.status.success(),
        "verify failed: stderr={}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    assert!(String::from_utf8_lossy(&verify_out.stdout).contains("heightfields=1"));

    let inspect_out = Command::new(exe)
        .args(["inspect", "--input", pak_path.to_str().expect("utf8")])
        .output()
        .expect("run pp-cook inspect");
    assert!(
        inspect_out.status.success(),
        "inspect failed: stderr={}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&inspect_out.stdout);
    assert!(stdout.contains("terrain/main.ppfh"));
    assert!(stdout.contains("scripts/ai.luau"));
    assert!(stdout.contains("total: 6 entries"));

    let bad_out = Command::new(exe)
        .args(["bogus"])
        .output()
        .expect("run pp-cook bogus");
    assert!(!bad_out.status.success());
    assert!(String::from_utf8_lossy(&bad_out.stderr).contains("pp-cook error:"));
}

fn push_f32s(buf: &mut Vec<u8>, vals: &[f32]) {
    for &v in vals {
        buf.extend_from_slice(&v.to_le_bytes());
    }
}

fn build_test_skinned_glb_and_bin() -> (Vec<u8>, Vec<u8>) {
    let mut bin = Vec::new();

    // 0: POSITION (3 x vec3 f32 = 36 bytes)
    let pos_off = bin.len();
    push_f32s(&mut bin, &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    let pos_len = bin.len() - pos_off;

    // 1: NORMAL (3 x vec3 f32 = 36 bytes)
    let norm_off = bin.len();
    push_f32s(&mut bin, &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    let norm_len = bin.len() - norm_off;

    // 2: TEXCOORD_0 (3 x vec2 f32 = 24 bytes)
    let uv_off = bin.len();
    push_f32s(&mut bin, &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    let uv_len = bin.len() - uv_off;

    // 3: JOINTS_0 (3 x u16x4 = 24 bytes)
    let joints_off = bin.len();
    for j in [[0u16, 1, 0, 0], [1, 2, 0, 0], [2, 3, 0, 0]] {
        for val in j {
            bin.extend_from_slice(&val.to_le_bytes());
        }
    }
    let joints_len = bin.len() - joints_off;

    // 4: WEIGHTS_0 (3 x vec4 f32 = 48 bytes, intentionally unnormalized)
    let weights_off = bin.len();
    push_f32s(
        &mut bin,
        &[
            3.0, 1.0, 0.0, 0.0, // sums to 4.0 -> 0.75, 0.25
            1.0, 1.0, 0.0, 0.0, // sums to 2.0 -> 0.50, 0.50
            2.0, 6.0, 0.0, 0.0, // sums to 8.0 -> 0.25, 0.75
        ],
    );
    let weights_len = bin.len() - weights_off;

    // 5: indices (3 x u16 = 6 bytes, padded to 4-byte boundary)
    let idx_off = bin.len();
    for idx in [0u16, 1, 2] {
        bin.extend_from_slice(&idx.to_le_bytes());
    }
    let idx_len = bin.len() - idx_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let json = serde_json::json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962 },
            { "buffer": 0, "byteOffset": norm_off, "byteLength": norm_len, "target": 34962 },
            { "buffer": 0, "byteOffset": uv_off, "byteLength": uv_len, "target": 34962 },
            { "buffer": 0, "byteOffset": joints_off, "byteLength": joints_len, "target": 34962 },
            { "buffer": 0, "byteOffset": weights_off, "byteLength": weights_len, "target": 34962 },
            { "buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963 }
        ],
        "accessors": [
            {
                "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
            },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" },
            { "bufferView": 3, "componentType": 5123, "count": 3, "type": "VEC4" },
            { "bufferView": 4, "componentType": 5126, "count": 3, "type": "VEC4" },
            { "bufferView": 5, "componentType": 5123, "count": 3, "type": "SCALAR" }
        ],
        "meshes": [{
            "name": "armored_tri",
            "primitives": [{
                "attributes": {
                    "POSITION": 0,
                    "NORMAL": 1,
                    "TEXCOORD_0": 2,
                    "JOINTS_0": 3,
                    "WEIGHTS_0": 4
                },
                "indices": 5,
                "material": 0
            }]
        }],
        "materials": [{ "name": "steel" }]
    });

    let mut json_bytes = serde_json::to_vec(&json).expect("serialize gltf json");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total_len);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total_len as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F534Au32.to_le_bytes()); // "JSON"
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E4942u32.to_le_bytes()); // "BIN\0"
    glb.extend_from_slice(&bin);
    (glb, bin)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn encode_test_png(width: u32, height: u32, color_type: png::ColorType, data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, width, height);
        encoder.set_color(color_type);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(data).expect("png data");
    }
    buf
}

#[test]
fn cook_glb_and_png_into_pppak_is_deterministic_and_round_trips() {
    let dir = TempDir::new("gltf_png_cook");
    let src = dir.path().join("src");

    let (glb_bytes, raw_bin) = build_test_skinned_glb_and_bin();
    write_file(&src, "models/knight.glb", &glb_bytes);

    // Embedded base64 glTF without explicit normals (exercises auto-normals + tangents).
    let pos_only_len = 36usize;
    let b64_uri = format!(
        "data:application/octet-stream;base64,{}",
        encode_base64(&raw_bin[..pos_only_len])
    );
    let embedded_gltf = serde_json::json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "uri": b64_uri, "byteLength": pos_only_len }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": pos_only_len, "target": 34962 }
        ],
        "accessors": [
            {
                "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0]
            }
        ],
        "meshes": [{
            "name": "embedded_tri",
            "primitives": [{ "attributes": { "POSITION": 0 } }]
        }]
    });
    write_file(
        &src,
        "models/embedded.gltf",
        &serde_json::to_vec(&embedded_gltf).expect("serialize embedded gltf"),
    );

    // 4x4 RGBA albedo PNG (sRGB) and 2x2 RGB normal PNG (linear).
    let mut albedo_px = Vec::with_capacity(4 * 4 * 4);
    for y in 0..4u8 {
        for x in 0..4u8 {
            albedo_px.extend_from_slice(&[x * 60, y * 60, 180, 255]);
        }
    }
    let albedo_png = encode_test_png(4, 4, png::ColorType::Rgba, &albedo_px);
    write_file(&src, "textures/stone_albedo.png", &albedo_png);

    let normal_px = [128u8, 128, 255].repeat(4);
    let normal_png = encode_test_png(2, 2, png::ColorType::Rgb, &normal_px);
    write_file(&src, "textures/stone_normal.png", &normal_png);

    // Cook twice and assert exact byte-identical determinism.
    let out_a = dir.path().join("a.pppak");
    let out_b = dir.path().join("b.pppak");
    let report_a = cook_directory(&CookConfig::new(&src, &out_a)).expect("cook a");
    let report_b = cook_directory(&CookConfig::new(&src, &out_b)).expect("cook b");
    assert_eq!(report_a, report_b);
    assert_eq!(report_a.entry_count, 9);
    assert_eq!(
        report_a.texture_mip_counts["textures/stone_albedo.pptex"],
        3
    );
    assert_eq!(
        report_a.texture_mip_counts["textures/stone_normal.pptex"],
        2
    );
    assert_eq!(
        fs::read(&out_a).expect("read a"),
        fs::read(&out_b).expect("read b")
    );

    verify_pak_file(&out_a).expect("verify pak");

    let reader = PakReader::open_file(&out_a).expect("open pak");

    // Verify skinned .glb -> .ppmesh.
    let knight_id = AssetId::from_path("models/knight.ppmesh");
    assert_eq!(
        reader.entry(knight_id).expect("knight entry").kind,
        AssetKind::Mesh
    );
    let knight =
        decode_mesh(reader.read_bytes(knight_id).expect("read knight")).expect("decode knight");
    assert_eq!(knight.name, "armored_tri");
    assert!(knight.skinned);
    assert_eq!(knight.vertices.len(), 3);
    assert_eq!(knight.indices, vec![0, 1, 2]);
    assert_eq!(knight.vertices[0].joints, [0, 1, 0, 0]);
    assert!((knight.vertices[0].weights[0] - 0.75).abs() < 1e-6);
    assert!((knight.vertices[0].weights[1] - 0.25).abs() < 1e-6);
    for v in &knight.vertices {
        let wsum: f32 = v.weights.iter().sum();
        assert!((wsum - 1.0).abs() < 1e-5, "weights not normalized: {wsum}");
        let t_len = (v.tangent[0] * v.tangent[0]
            + v.tangent[1] * v.tangent[1]
            + v.tangent[2] * v.tangent[2])
            .sqrt();
        assert!(
            (t_len - 1.0).abs() < 1e-5,
            "tangent not unit length: {t_len}"
        );
        let ndt =
            v.normal[0] * v.tangent[0] + v.normal[1] * v.tangent[1] + v.normal[2] * v.tangent[2];
        assert!(ndt.abs() < 1e-5, "tangent not orthogonal to normal: {ndt}");
        assert!(v.tangent[3] == 1.0 || v.tangent[3] == -1.0);
    }
    assert!((knight.bounds_center[0] - 0.5).abs() < 1e-5);
    assert!((knight.bounds_center[1] - 0.5).abs() < 1e-5);
    assert!((knight.bounds_radius - (0.5f32 * 0.5 + 0.5 * 0.5).sqrt()).abs() < 1e-5);

    // Verify embedded base64 .gltf -> .ppmesh (unskinned, auto-computed normals).
    let emb_id = AssetId::from_path("models/embedded.ppmesh");
    let emb = decode_mesh(reader.read_bytes(emb_id).expect("read emb")).expect("decode emb");
    assert_eq!(emb.name, "embedded_tri");
    assert!(!emb.skinned);
    assert!((emb.vertices[0].normal[2] - 1.0).abs() < 1e-5);
    assert_eq!(emb.vertices[0].color, [1.0, 1.0, 1.0, 1.0]);

    // Verify PNG -> .pptex (sRGB albedo + linear normal).
    let albedo_id = AssetId::from_path("textures/stone_albedo.pptex");
    assert_eq!(
        reader.entry(albedo_id).expect("albedo entry").kind,
        AssetKind::Texture
    );
    let albedo =
        decode_texture(reader.read_bytes(albedo_id).expect("read albedo")).expect("decode albedo");
    assert_eq!(albedo.width, 4);
    assert_eq!(albedo.height, 4);
    assert_eq!(albedo.format, TexturePixelFormat::Rgba8UnormSrgb);
    assert_eq!(albedo.mips.len(), 3); // 4x4, 2x2, 1x1
    assert_eq!(albedo.mips[0], albedo_px);
    assert_eq!(albedo.mips[2].len(), 4);

    let normal_id = AssetId::from_path("textures/stone_normal.pptex");
    let normal =
        decode_texture(reader.read_bytes(normal_id).expect("read normal")).expect("decode normal");
    assert_eq!(normal.format, TexturePixelFormat::Rgba8Unorm);
    assert_eq!(normal.mips.len(), 2); // 2x2, 1x1
    assert_eq!(normal.mips[1], vec![128, 128, 255, 255]);
}

#[test]
fn cook_png_expands_grayscale_and_grayscale_alpha_and_rejects_external_gltf_uri() {
    let gray = encode_test_png(2, 1, png::ColorType::Grayscale, &[50, 150]);
    let tex_gray = cook_png_bytes(&gray, false).expect("cook gray png");
    assert_eq!(tex_gray.mips[0], vec![50, 50, 50, 255, 150, 150, 150, 255]);
    assert_eq!(tex_gray.mips[1], vec![100, 100, 100, 255]);

    let gray_a = encode_test_png(1, 2, png::ColorType::GrayscaleAlpha, &[80, 120, 160, 240]);
    let tex_ga = cook_png_bytes(&gray_a, true).expect("cook gray+alpha png");
    assert_eq!(tex_ga.format, TexturePixelFormat::Rgba8UnormSrgb);
    assert_eq!(tex_ga.mips[0], vec![80, 80, 80, 120, 160, 160, 160, 240]);
    assert_eq!(tex_ga.mips[1], vec![120, 120, 120, 180]);

    let external_gltf = serde_json::json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "uri": "../secret.bin", "byteLength": 12 }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 12 }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 1, "type": "VEC3" }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }]
    });
    let err = cook_gltf_bytes(
        &serde_json::to_vec(&external_gltf).expect("json"),
        "evil.gltf",
    )
    .expect_err("must reject external URI");
    assert!(matches!(err, EngineError::InvalidArgument(_)));
}

#[test]
fn verify_rejects_corrupt_ppmesh_and_pptex_inside_valid_pak() {
    let dir = TempDir::new("corrupt_media");

    let mut mesh_pak = PakWriter::new();
    mesh_pak
        .add_entry(
            AssetId::from_path("models/bad.ppmesh"),
            AssetKind::Mesh,
            "models/bad.ppmesh",
            b"NOT-A-VALID-PPMH".to_vec(),
        )
        .expect("add bad ppmesh");
    let mesh_pak_path = dir.path().join("bad_mesh.pppak");
    mesh_pak.write_to_file(&mesh_pak_path).expect("write");
    assert!(matches!(
        verify_pak_file(&mesh_pak_path),
        Err(EngineError::CorruptData(_))
    ));

    let mut tex_pak = PakWriter::new();
    tex_pak
        .add_entry(
            AssetId::from_path("textures/bad.pptex"),
            AssetKind::Texture,
            "textures/bad.pptex",
            b"NOT-A-VALID-PPTX".to_vec(),
        )
        .expect("add bad pptex");
    let tex_pak_path = dir.path().join("bad_tex.pppak");
    tex_pak.write_to_file(&tex_pak_path).expect("write");
    assert!(matches!(
        verify_pak_file(&tex_pak_path),
        Err(EngineError::CorruptData(_))
    ));
}

#[test]
fn gltf_fingerprint_follows_sibling_content_across_relocations() {
    use pp_cook::gltf_cook::cook_gltf_file_with_hash;
    let dir = TempDir::new("fingerprint");
    let (_, mut bin) = build_test_skinned_glb_and_bin();
    bin.truncate(36);
    let doc = serde_json::json!({
        "asset":{"version":"2.0"},
        "buffers":[{"uri":"my%20mesh.bin","byteLength":36}],
        "bufferViews":[{"buffer":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3",
            "min":[0,0,0],"max":[1,1,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]
    });
    let cook = |folder: &str, data: &[u8]| {
        let root = dir.path().join(folder);
        write_file(&root, "my mesh.bin", data);
        write_file(&root, "tri.gltf", doc.to_string().as_bytes());
        cook_gltf_file_with_hash(&root.join("tri.gltf")).expect("cook fixture")
    };
    let original = cook("first", &bin);
    assert_eq!(original, cook("second", &bin));
    bin[..4].copy_from_slice(&0.25_f32.to_le_bytes());
    let changed = cook("second", &bin);
    assert_ne!(original.0, changed.0);
    assert_ne!(original.1, changed.1);
}

#[test]
fn grid_lods_match_pack_and_repeat_exactly() {
    let dir = TempDir::new("grid_lods");
    let src = dir.path().join("src");
    let mut bin = Vec::new();
    for z in 0..9 {
        for x in 0..9 {
            for f in [x as f32, 0., z as f32] {
                bin.extend(f.to_le_bytes());
            }
        }
    }
    for z in 0..8u32 {
        for x in 0..8 {
            let a = z * 9 + x;
            for i in [a, a + 9, a + 10, a, a + 10, a + 1] {
                bin.extend(i.to_le_bytes());
            }
        }
    }
    let doc = serde_json::json!({
    "asset":{"version":"2.0"},
    "buffers":[{"byteLength":bin.len(),"uri":format!("data:application/octet-stream;base64,{}",encode_base64(&bin))}],
    "bufferViews":[{"buffer":0,"byteLength":972},{"buffer":0,"byteOffset":972,"byteLength":1536}],
    "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":81,"min":[0,0,0],"max":[8,0,8]},
    {"bufferView":1,"componentType":5125,"type":"SCALAR","count":384}],
    "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}]
    });
    write_file(&src, "grid.gltf", doc.to_string().as_bytes());
    let out = dir.path().join("grid.pppak");
    let other = dir.path().join("repeat.pppak");
    let report = cook_directory(&CookConfig::new(&src, &out)).unwrap();
    assert_eq!(
        report,
        cook_directory(&CookConfig::new(&src, &other)).unwrap()
    );
    assert_eq!(std::fs::read(&out).unwrap(), std::fs::read(other).unwrap());
    verify_pak_file(&out).unwrap();
    let reader = PakReader::open_file(&out).unwrap();
    let info = &report.mesh_info["grid.ppmesh"];
    assert!(info.generated_tangents);
    let counts = &info.triangles_per_level;
    assert_eq!(counts[0], 128);
    assert!(counts.len() > 1 && counts.windows(2).all(|w| w[0] > w[1]));
    assert_eq!(report.entry_count, counts.len() + 2);
    let bindings = pp_assets::decode_scene_bindings(
        reader
            .read_bytes(AssetId::from_path("grid.gltf.ppbindings"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(bindings.meshes[0].mesh, AssetId::from_path("grid.ppmesh"));
    assert_eq!(bindings.meshes[0].lods.len(), counts.len() - 1);
    for (i, id) in bindings.meshes[0].lods.iter().enumerate() {
        assert_eq!(
            *id,
            AssetId::from_path(&format!("grid.lod{}.ppmesh", i + 1))
        );
    }
    for (n, count) in counts.iter().enumerate() {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!(".lod{n}")
        };
        let id = AssetId::from_path(&format!("grid{suffix}.ppmesh"));
        assert_eq!(
            decode_mesh(reader.read_bytes(id).unwrap())
                .unwrap()
                .indices
                .len(),
            3 * count
        );
    }
}

#[test]
fn external_project_preserves_material_texture_skin_clip_and_scene_bindings() {
    use pp_assets::{
        MaterialAlphaMode, decode_animation, decode_material, decode_scene_bindings,
        decode_skeleton,
    };
    let dir = TempDir::new("external_project");
    let (glb, mut bin) = build_test_skinned_glb_and_bin();
    let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let mut doc: serde_json::Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
    let time_offset = bin.len();
    push_f32s(&mut bin, &[0.0, 1.0]);
    let translation_offset = bin.len();
    push_f32s(&mut bin, &[0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    doc["buffers"] = serde_json::json!([{"byteLength":bin.len(),"uri":"model.bin"}]);
    let views = doc["bufferViews"].as_array_mut().unwrap();
    views.push(serde_json::json!({"buffer":0,"byteOffset":time_offset,"byteLength":8}));
    views.push(serde_json::json!({"buffer":0,"byteOffset":translation_offset,"byteLength":24}));
    let accessors = doc["accessors"].as_array_mut().unwrap();
    accessors.push(serde_json::json!({"bufferView":6,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}));
    accessors
        .push(serde_json::json!({"bufferView":7,"componentType":5126,"count":2,"type":"VEC3"}));
    doc["nodes"] = serde_json::json!([{"children":[1]},{"children":[2]},{"children":[3]},{},{"mesh":0,"skin":0}]);
    doc["skins"] = serde_json::json!([{"joints":[0,1,2,3],"skeleton":0}]);
    doc["animations"] = serde_json::json!([{"name":"move","samplers":[{"input":6,"output":7,"interpolation":"LINEAR"}],"channels":[{"sampler":0,"target":{"node":0,"path":"translation"}}]}]);
    // A valid project can instantiate one cooked mesh/skin many times.
    for _ in 1..1024 {
        doc["nodes"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"mesh":0,"skin":0}));
    }
    doc["nodes"][4]["translation"] = serde_json::json!([250000.0, 1.0, 2.0]);
    doc["nodes"][5]["translation"] = serde_json::json!([3.0, 4.0, 5.0]);
    let roots: Vec<_> = std::iter::once(0).chain(4..1028).collect();
    doc["scenes"] = serde_json::json!([{"nodes":roots}]);
    doc["scene"] = serde_json::json!(0);
    doc["images"] =
        serde_json::json!([{"name":"same","uri":"shared.png"},{"name":"same","uri":"ao.png"}]);
    doc["textures"] = serde_json::json!([{"source":0},{"source":1}]);
    doc["materials"] = serde_json::json!([{
      "name":"paint","pbrMetallicRoughness":{"baseColorFactor":[0.2,0.4,0.6,0.8],"metallicFactor":0.25,"roughnessFactor":0.75,
      "baseColorTexture":{"index":0},"metallicRoughnessTexture":{"index":0}},
      "normalTexture":{"index":0,"scale":0.6}, "occlusionTexture":{"index":1,"strength":0.4},
      "emissiveFactor":[0.1,0.2,0.3],"emissiveTexture":{"index":0},"alphaMode":"MASK","alphaCutoff":0.3,"doubleSided":true
    }]);
    let mut default_primitive = doc["meshes"][0]["primitives"][0].clone();
    default_primitive
        .as_object_mut()
        .unwrap()
        .remove("material");
    doc["meshes"][0]["primitives"]
        .as_array_mut()
        .unwrap()
        .push(default_primitive);

    let blueprint = br#"{"version":1,"name":"External","entities":[{"id":1,"name":"Root","parent_id":null,"position":[250000.001,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}]}"#;
    let png = encode_test_png(2, 2, png::ColorType::Rgba, &[128, 64, 32, 255].repeat(4));
    let json = serde_json::to_vec(&doc).unwrap();
    let files: [(&str, &[u8]); 6] = [
        ("assets/model.gltf", &json),
        ("assets/model.bin", &bin),
        ("assets/shared.png", &png),
        ("assets/ao.png", &png),
        ("scene.blueprint.json", blueprint),
        ("scripts/player.luau", b"return 42"),
    ];
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    for &(name, bytes) in &files {
        write_file(&first, name, bytes);
    }
    for &(name, bytes) in files.iter().rev() {
        write_file(&second, name, bytes);
    }
    let a = dir.path().join("a.pppak");
    let b = dir.path().join("b.pppak");
    assert_eq!(
        cook_directory(&CookConfig::new(&first, &a)).unwrap(),
        cook_directory(&CookConfig::new(&second, &b)).unwrap()
    );
    assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
    verify_pak_file(&a).unwrap();
    let pak = PakReader::open_file(&a).unwrap();
    let id = AssetId::from_path;
    assert_eq!(
        pak.read_bytes(id("scene.blueprint.json")).unwrap(),
        blueprint
    );
    assert_eq!(
        pak.entry(id("scene.blueprint.json")).unwrap().kind,
        AssetKind::Scene
    );
    assert_eq!(
        pak.entry(id("scripts/player.luau")).unwrap().kind,
        AssetKind::Script
    );
    assert_eq!(
        pak.read_bytes(id("scripts/player.luau")).unwrap(),
        b"return 42"
    );
    let metadata =
        decode_scene_bindings(pak.read_bytes(id("assets/model.gltf.ppbindings")).unwrap()).unwrap();
    assert_eq!(metadata.meshes.len(), 2);
    assert_eq!(metadata.meshes[0].mesh, id("assets/model_0.ppmesh"));
    assert_ne!(metadata.meshes[0].material, metadata.meshes[1].material);
    let material = decode_material(pak.read_bytes(metadata.meshes[0].material).unwrap()).unwrap();
    assert_eq!(material.base_color_factor, [0.2, 0.4, 0.6, 0.8]);
    assert_eq!(
        (material.metallic_factor, material.roughness_factor),
        (0.25, 0.75)
    );
    assert_eq!(material.alpha_mode, MaterialAlphaMode::Mask);
    assert_eq!(material.alpha_cutoff, 0.3);
    assert!(material.double_sided);
    assert_eq!(material.emissive_factor, [0.1, 0.2, 0.3]);
    assert_eq!(
        (material.normal_scale, material.occlusion_strength),
        (0.6, 0.4)
    );
    assert_eq!(material.albedo, material.emissive);
    assert_eq!(material.normal, material.metallic_roughness);
    assert_ne!(material.albedo, material.normal);
    assert_ne!(material.occlusion, material.metallic_roughness);
    for (texture, format) in [
        (material.albedo, TexturePixelFormat::Rgba8UnormSrgb),
        (material.normal, TexturePixelFormat::Rgba8Unorm),
        (material.occlusion, TexturePixelFormat::Rgba8Unorm),
    ] {
        let texture = decode_texture(pak.read_bytes(texture.unwrap()).unwrap()).unwrap();
        assert_eq!(texture.format, format);
        assert_eq!(texture.mips.len(), 2);
    }
    assert_eq!(
        decode_material(pak.read_bytes(metadata.meshes[1].material).unwrap()).unwrap(),
        pp_assets::MaterialAssetChunk::default()
    );
    let transformed = pp_assets::decode_scene_bindings_with_transforms(
        pak.read_bytes(id("assets/model.gltf.ppbindings")).unwrap(),
    )
    .unwrap();
    assert_eq!(transformed.bindings, metadata);
    assert_eq!(
        &transformed.node_world_transform(4).unwrap()[12..15],
        &[250000.0, 1.0, 2.0]
    );
    assert_eq!(
        &transformed.node_world_transform(5).unwrap()[12..15],
        &[3.0, 4.0, 5.0]
    );
    assert_eq!(transformed.node_instances().count(), 1024);
    assert_eq!(metadata.nodes.len(), 1024);
    for (index, node) in metadata.nodes.iter().enumerate() {
        assert_eq!(node.node_index, index as u32 + 4);
        assert_eq!(
            node.meshes,
            metadata.meshes.iter().map(|m| m.mesh).collect::<Vec<_>>()
        );
        assert_eq!(node.skeleton, Some(metadata.skeletons[0]));
    }
    assert_eq!(metadata.animations[0].skeleton, metadata.skeletons[0]);
    assert_eq!(
        decode_skeleton(pak.read_bytes(metadata.skeletons[0]).unwrap())
            .unwrap()
            .joints
            .len(),
        4
    );
    let clip = decode_animation(pak.read_bytes(metadata.animations[0].clip).unwrap()).unwrap();
    assert_eq!(
        clip.channels[0].translations,
        vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
    );
    // Constant STEP has exactly the same interpolation as LINEAR, including
    // two-key snapped poses. The strict directory must accept it.
    doc["animations"][0]["samplers"][0]["interpolation"] = serde_json::json!("STEP");
    write_file(
        &second,
        "assets/model.gltf",
        &serde_json::to_vec(&doc).unwrap(),
    );
    let mut constant_bin = bin.clone();
    constant_bin[translation_offset + 12..translation_offset + 24].fill(0);
    write_file(&second, "assets/model.bin", &constant_bin);
    let exact = pp_cook::cook_gltf_file(&second.join("assets/model.gltf")).unwrap();
    assert_eq!(
        exact.animations[0].channels[0].interpolation.translation,
        pp_assets::TrackInterpolation::Step
    );
    assert_eq!(
        exact.animations[0].channels[0].translations,
        vec![[0.0; 3]; 2]
    );
    cook_directory(&CookConfig::new(&second, dir.path().join("constant.pppak"))).unwrap();

    // A varying STEP track retains its exact interpolation in memory and on disk.
    write_file(&second, "assets/model.bin", &bin);
    let stepped = pp_cook::cook_gltf_file(&second.join("assets/model.gltf")).unwrap();
    assert_eq!(
        stepped.animations[0].channels[0].interpolation.translation,
        pp_assets::TrackInterpolation::Step
    );
    assert_eq!(
        stepped.animations[0].channels[0].translations,
        clip.channels[0].translations
    );
    let accepted = dir.path().join("step.pppak");
    cook_directory(&CookConfig::new(&second, &accepted)).unwrap();
    let reader = PakReader::open_file(&accepted).unwrap();
    let bytes = reader
        .read_bytes(AssetId::from_path("assets/model.gltf.clip0.ppan"))
        .unwrap();
    assert!(
        matches!(pp_assets::decode_animation(bytes), Ok(exact) if exact.channels[0].interpolation.translation == pp_assets::TrackInterpolation::Step)
    );
    let rejected = dir.path().join("rejected.pppak");
    // An animated node shared by two different skin tables must not be
    // silently bound to whichever skin happened to appear first.
    doc["animations"][0]["samplers"][0]["interpolation"] = serde_json::json!("LINEAR");
    doc["skins"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"joints":[0,1,2,3],"skeleton":0}));
    write_file(
        &second,
        "assets/model.gltf",
        &serde_json::to_vec(&doc).unwrap(),
    );
    assert!(cook_directory(&CookConfig::new(&second, &rejected)).is_err());
    assert!(!rejected.exists());
}

#[test]
fn project_rejects_invalid_blueprint_and_dangling_material() {
    let dir = TempDir::new("invalid_project");
    let root = dir.path().join("project");
    write_file(
        &root,
        "scene.blueprint.json",
        br#"{"version":2,"name":"bad","entities":[]}"#,
    );
    let output = dir.path().join("bad.pppak");
    assert!(cook_directory(&CookConfig::new(&root, &output)).is_err());
    assert!(!output.exists());
    for bad in [
        br#"{"version":1,"name":"bad","entities":[{}]}"#.as_slice(),
        br#"{"version":1,"name":"bad","entities":[{"id":1,"name":"x","parent_id":2,"position":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}]}"#,
        br#"{"version":1,"name":"bad","entities":[{"id":1,"name":"x","parent_id":1,"position":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}]}"#,
        br#"{"version":1,"name":"bad","entities":[{"id":1,"name":"x","parent_id":null,"position":[0,0,0],"rotation":[0,0,0,0],"scale":[1,1,1]}]}"#,
    ] {
        write_file(&root,"scene.blueprint.json",bad);
        assert!(cook_directory(&CookConfig::new(&root,&output)).is_err());
        assert!(!output.exists());
    }
    write_file(
        &root,
        "scene.blueprint.json",
        br#"{"version":1,"name":"ok","entities":[]}"#,
    );
    let material = pp_assets::MaterialAssetChunk {
        albedo: Some(AssetId::from_path("assets/missing.pptex")),
        ..Default::default()
    };
    write_file(
        &root,
        "assets/material.ppmat",
        &pp_assets::encode_material(&material).unwrap(),
    );
    assert!(cook_directory(&CookConfig::new(&root, &output)).is_err());
    assert!(!output.exists());
}

#[test]
fn cli_bakes_world_chunks_resolves_paths_and_extracts_canonical_table() {
    let a = TempDir::new("world_source_a");
    let b = TempDir::new("world_source_b");
    let out = TempDir::new("world_output");
    let (glb, _) = build_test_skinned_glb_and_bin();
    let mut source = serde_json::json!({
        "version":1, "cell_size":10.0, "chunks":[
            {"coord":[25000,-25000],"terrain":{"heightfield":"terrain/ground.heightfield.json","sample_spacing":5.0},
             "visual_assets":["scene/actor.glb","scripts/shared.luau"],"active_assets":["scripts/a.luau"]},
            {"coord":[25001,-25000],"terrain":{"heightfield":"terrain/ground.heightfield.json","sample_spacing":5.0},
             "visual_assets":["scripts/shared.luau","scene/actor.glb"],"active_assets":["scripts/b.luau"]}
        ]
    });
    let populate = |root: &Path, source: &serde_json::Value| {
        write_file(root, "scene/actor.glb", &glb);
        write_file(root, "terrain/ground.heightfield.json", br#"{"schema":"heightfield","schema_version":1,"width":3,"depth":3,"cell_size_meters":5.0,"heights":[0,1,2,3,4,5,6,7,8]}"#);
        for name in ["shared", "a", "b"] {
            write_file(root, &format!("scripts/{name}.luau"), b"return 1");
        }
        write_file(
            root,
            "map.world-chunks.json",
            &serde_json::to_vec(source).unwrap(),
        );
    };
    populate(a.path(), &source);
    source["chunks"].as_array_mut().unwrap().reverse();
    for chunk in source["chunks"].as_array_mut().unwrap() {
        chunk["visual_assets"].as_array_mut().unwrap().reverse();
    }
    populate(b.path(), &source);
    let exe = env!("CARGO_BIN_EXE_pp-cook");
    let pack_a = out.path().join("a.pppak");
    let pack_b = out.path().join("b.pppak");
    let cook = |root: &Path, pack: &Path| {
        Command::new(exe)
            .arg("cook")
            .arg("--input")
            .arg(root)
            .arg("--output")
            .arg(pack)
            .output()
            .unwrap()
    };
    for (root, pack) in [(a.path(), &pack_a), (b.path(), &pack_b)] {
        let r = cook(root, pack);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }
    assert_eq!(fs::read(&pack_a).unwrap(), fs::read(&pack_b).unwrap());
    let reader = PakReader::open_file(&pack_a).unwrap();
    let id = AssetId::from_path("map.ppworld");
    let bytes = reader.read_bytes(id).unwrap();
    let world: pp_assets::baked_world::BakedWorldData = serde_json::from_slice(bytes).unwrap();
    assert_eq!(world.chunks[0].coord, [25000, -25000]);
    assert!(
        world.chunks[0]
            .visual_assets
            .contains(&AssetId::from_path("scene/actor.glb.ppbindings"))
    );
    assert_eq!(
        world.chunks[0].terrain.as_ref().unwrap().heightfield,
        AssetId::from_path("terrain/ground.ppfh")
    );
    assert!(!reader.contains(AssetId::from_path("map.world-chunks.json")));
    let extracted = out.path().join("map.ppworld");
    let r = Command::new(exe)
        .arg("extract-world")
        .arg("--input")
        .arg(&pack_a)
        .args(["--path", "map.ppworld", "--output"])
        .arg(&extracted)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(fs::read(&extracted).unwrap(), bytes);
    assert!(
        Command::new(exe)
            .arg("verify")
            .arg("--input")
            .arg(&pack_a)
            .status()
            .unwrap()
            .success()
    );
    // Optional handoff for the separately invoked pp-world runtime acceptance test.
    if let Some(path) = std::env::var_os("PLAYPILOT_WORLD_ACCEPTANCE_PACK") {
        fs::copy(&pack_a, path).unwrap();
    }
    let original = source.clone();
    for bad in [
        serde_json::json!({"coord":[0,0],"visual_assets":["../escape"]}),
        serde_json::json!({"coord":[0,0],"visual_assets":["missing.luau"]}),
        serde_json::json!({"coord":[0,0],"active_assets":["scene/actor.glb","scene/actor.glb.ppbindings"]}),
        serde_json::json!({"coord":[0,0],"terrain":{"heightfield":"scripts/a.luau","sample_spacing":5.0}}),
        serde_json::json!({"coord":[0,0],"terrain":{"heightfield":"terrain/ground.heightfield.json","sample_spacing":2.0}}),
        serde_json::json!({"coord":[0,0],"unknown":true}),
        serde_json::json!({"coord":[25000,-25000]}),
    ] {
        source = original.clone();
        source["chunks"].as_array_mut().unwrap().push(bad);
        populate(b.path(), &source);
        let invalid = out.path().join("invalid.pppak");
        let r = cook(b.path(), &invalid);
        assert!(!r.status.success(), "accepted invalid {source}");
        assert!(!invalid.exists());
    }
    // A missing source alias must not accidentally resolve a pre-cooked name.
    let ghost = reader
        .read_bytes(AssetId::from_path("scene/actor.glb.ppbindings"))
        .unwrap();
    write_file(b.path(), "scene/ghost.glb.ppbindings", ghost);
    source = original.clone();
    source["chunks"][0]["visual_assets"] = serde_json::json!(["scene/ghost.glb"]);
    populate(b.path(), &source);
    let invalid = out.path().join("invalid.pppak");
    assert!(!cook(b.path(), &invalid).status.success());
    assert!(!invalid.exists());

    populate(b.path(), &original);
    write_file(b.path(), "map.ppworld", bytes);
    assert!(!cook(b.path(), &invalid).status.success());
    assert!(!invalid.exists());

    let forged = out.path().join("forged.pppak");
    let mut writer = PakWriter::new();
    writer.add_entry(AssetId::from_path("bad.ppworld"), AssetKind::Raw, "bad.ppworld", br#"{"version":1,"cell_size":10,"chunks":[{"coord":[0,0],"active_assets":["00000000000000000000000000000000"]}]}"#.to_vec()).unwrap();
    writer.write_to_file(&forged).unwrap();
    assert!(verify_pak_file(&forged).is_err());
    let original_extraction = fs::read(&extracted).unwrap();
    let r = Command::new(exe)
        .arg("extract-world")
        .arg("--input")
        .arg(&pack_a)
        .args(["--path", "map.ppworld", "--output"])
        .arg(&extracted)
        .output()
        .unwrap();
    assert!(!r.status.success());
    assert_eq!(fs::read(&extracted).unwrap(), original_extraction);
}

fn sparse_indexed_fixture(root: &Path, compact: bool) -> Vec<u32> {
    let used = [0usize, 31, 600, 1023];
    let count = if compact { used.len() } else { 1024 };
    let corners = [
        [-1.0f32, 0.0, -1.0],
        [1.0, 0.0, -1.0],
        [1.0, 0.0, 1.0],
        [-1.0, 0.0, 1.0],
    ];
    let mut positions = vec![[0.125f32, -0.0, 0.25]; count];
    let mut uvs = vec![[0.25f32, 0.75]; count];
    let mut colors = vec![[0.25f32, 0.75, 0.5, 1.0]; count];
    let ordinals = if compact { [0, 1, 2, 3] } else { used };
    for (i, &ordinal) in ordinals.iter().enumerate() {
        positions[ordinal] = corners[i];
        uvs[ordinal] = [[-0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]][i];
        colors[ordinal] = [
            [0.9, 0.2, 0.1, 1.0],
            [0.1, 0.7, 0.3, 1.0],
            [0.3, 0.2, 0.9, 1.0],
            [0.9, 0.9, 0.1, 1.0],
        ][i];
    }
    let indices: Vec<u32> = [0, 2, 1, 0, 3, 2].map(|i| ordinals[i] as u32).to_vec();
    let mut bin = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut append = |bytes: Vec<u8>, component: u32, count: usize, ty: &str| {
        let offset = bin.len();
        views.push(serde_json::json!({"buffer":0,"byteOffset":offset,"byteLength":bytes.len()}));
        bin.extend(bytes);
        accessors.push(serde_json::json!({"bufferView":views.len()-1,"componentType":component,"count":count,"type":ty}));
    };
    append(
        positions
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect(),
        5126,
        count,
        "VEC3",
    );
    append(
        uvs.into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect(),
        5126,
        count,
        "VEC2",
    );
    append(
        colors
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect(),
        5126,
        count,
        "VEC4",
    );
    append(
        indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
        5125,
        indices.len(),
        "SCALAR",
    );
    accessors[0]["min"] = serde_json::json!([-1.0, 0.0, -1.0]);
    accessors[0]["max"] = serde_json::json!([1.0, 0.0, 1.0]);
    let json = serde_json::json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
        "nodes":[{"mesh":0},{"mesh":0,"translation":[2.5,0.0,0.0],"scale":[-1.0,1.0,1.0]}],
        "meshes":[{"name":"SparseQuad","primitives":[{"attributes":{"POSITION":0,"TEXCOORD_0":1,"COLOR_0":2},"indices":3,"mode":4}]}],
        "buffers":[{"uri":"mesh.bin","byteLength":bin.len()}],"bufferViews":views,"accessors":accessors
    });
    write_file(root, "mesh.bin", &bin);
    write_file(root, "mesh.gltf", &serde_json::to_vec(&json).unwrap());
    indices
}

#[test]
fn cli_compacts_unused_static_indexed_vertices_losslessly() {
    let sparse = TempDir::new("sparse_indexed");
    let compact = TempDir::new("fully_referenced");
    let out = TempDir::new("sparse_output");
    let original = sparse_indexed_fixture(sparse.path(), false);
    sparse_indexed_fixture(compact.path(), true);
    let exe = env!("CARGO_BIN_EXE_pp-cook");
    let cook = |root: &Path, dest: &Path| {
        let result = Command::new(exe)
            .args(["cook", "--input"])
            .arg(root)
            .arg("--output")
            .arg(dest)
            .arg("--validate-refs")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            Command::new(exe)
                .args(["verify", "--input"])
                .arg(dest)
                .status()
                .unwrap()
                .success()
        );
    };
    let a = out.path().join("sparse.pppak");
    let b = out.path().join("reference.pppak");
    cook(sparse.path(), &a);
    cook(compact.path(), &b);
    let id = AssetId::from_path("mesh.ppmesh");
    let pa = PakReader::open_file(&a).unwrap();
    let pb = PakReader::open_file(&b).unwrap();
    let ba = pa.read_bytes(id).unwrap();
    let bb = pb.read_bytes(id).unwrap();
    let ma = decode_mesh(ba).unwrap();
    let mb = decode_mesh(bb).unwrap();
    assert_eq!(ma.indices.len(), original.len());
    // Compare every expanded corner's complete encoded vertex through independent
    // fully referenced source. Equality of the full resulting mesh is required
    // below once the original source's dead ordinals have been removed.
    for (&ia, &ib) in ma.indices.iter().zip(&mb.indices) {
        let a_start = pp_assets::mesh_codec::MESH_HEADER_SIZE
            + ma.name.len()
            + ia as usize * pp_assets::mesh_codec::MESH_VERTEX_STRIDE;
        let b_start = pp_assets::mesh_codec::MESH_HEADER_SIZE
            + mb.name.len()
            + ib as usize * pp_assets::mesh_codec::MESH_VERTEX_STRIDE;
        let stride = pp_assets::mesh_codec::MESH_VERTEX_STRIDE;
        assert_eq!(
            &ba[a_start..a_start + stride],
            &bb[b_start..b_start + stride]
        );
    }
    println!(
        "sparse static CLI vertices={} reference={} index_count={} mesh_payload={} reference_payload={} pack={} reference_pack={}",
        ma.vertices.len(),
        mb.vertices.len(),
        ma.indices.len(),
        ba.len(),
        bb.len(),
        fs::metadata(&a).unwrap().len(),
        fs::metadata(&b).unwrap().len()
    );
    if let Some(dir) = std::env::var_os("PLAYPILOT_COMPACTION_EVIDENCE_DIR") {
        let dir = PathBuf::from(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::copy(&a, dir.join("sparse.pppak")).unwrap();
        fs::copy(&b, dir.join("reference.pppak")).unwrap();
    }
    assert_eq!(ma.vertices.len(), 4);
    assert_eq!(ba, bb);
    if let Some(old_path) = std::env::var_os("PLAYPILOT_COMPACTION_ORIGINAL_PACK") {
        let old = PakReader::open_file(Path::new(&old_path)).unwrap();
        let old_mesh = old.read_bytes(id).unwrap();
        let decoded = decode_mesh(old_mesh).unwrap();
        assert_eq!(decoded.vertices.len(), 1024);
        assert_eq!(decoded.indices, original);
        assert_eq!(old.entry_count(), pa.entry_count());
        for entry in old.list_entries() {
            let new = pa.entry(entry.id).unwrap();
            assert_eq!((&entry.name, entry.kind), (&new.name, new.kind));
            if entry.id != id {
                assert_eq!(
                    old.read_bytes(entry.id).unwrap(),
                    pa.read_bytes(entry.id).unwrap()
                );
            }
        }
        assert_eq!(&old_mesh[..36], &ba[..36]);
        for (&a, &b) in decoded.indices.iter().zip(&ma.indices) {
            let stride = pp_assets::mesh_codec::MESH_VERTEX_STRIDE;
            let header = pp_assets::mesh_codec::MESH_HEADER_SIZE + ma.name.len();
            let a = header + a as usize * stride;
            let b = header + b as usize * stride;
            assert_eq!(&old_mesh[a..a + stride], &ba[b..b + stride]);
        }
        let logical = |path: &Path| {
            let bundle = pp_assets::PakSceneBundle::open_file(path).unwrap();
            bundle.verify_bindings().unwrap();
            let mut resolver = pp_assets::PakStreamingResolver::new(bundle, 1024 * 1024);
            let graph = resolver
                .bundle()
                .dependency_closure(&[AssetId::from_path("mesh.gltf.ppbindings")])
                .unwrap();
            let report = resolver.transition_pins(&[], &graph).unwrap();
            assert!(report.failed.is_empty());
            assert_eq!(resolver.ref_count(id), 1);
            resolver.used_bytes()
        };
        let old_logical = logical(Path::new(&old_path));
        let new_logical = logical(&a);
        assert_eq!(old_logical - new_logical, 1020 * 88);
        println!(
            "actual typed binding dependency resolver logical bytes {old_logical}→{new_logical}"
        );
        let original_size = fs::metadata(old_path).unwrap().len();
        let recooked_size = fs::metadata(&a).unwrap().len();
        assert_eq!(original_size - recooked_size, 1020 * 88);
        println!(
            "same sparse source original→recook pack {original_size}→{recooked_size}, all nonmesh entries exact, original expanded corner bits exact"
        );
    }
    let repeat = out.path().join("repeat.pppak");
    let relocated = TempDir::new("sparse_relocated");
    sparse_indexed_fixture(relocated.path(), false);
    cook(relocated.path(), &repeat);
    assert_eq!(fs::read(&a).unwrap(), fs::read(&repeat).unwrap());
    let (sa, ha) =
        pp_cook::gltf_cook::cook_gltf_file_with_hash(&sparse.path().join("mesh.gltf")).unwrap();
    let (sr, hr) =
        pp_cook::gltf_cook::cook_gltf_file_with_hash(&relocated.path().join("mesh.gltf")).unwrap();
    assert_eq!((sa, ha), (sr, hr));
    println!("same sparse source recook/relocation bytes and fingerprint exact: {ha:#018x}");
}

#[test]
fn static_compaction_source_eligibility_and_invalid_unused_accessors() {
    use pp_cook::gltf_cook::cook_gltf_file;
    let src = TempDir::new("compaction_controls");
    sparse_indexed_fixture(src.path(), false);
    let path = src.path().join("mesh.gltf");
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let bytes = fs::read(src.path().join("mesh.bin")).unwrap();
    let cook = |doc: &serde_json::Value, binary: &[u8]| {
        write_file(src.path(), "mesh.gltf", &serde_json::to_vec(doc).unwrap());
        write_file(src.path(), "mesh.bin", binary);
        cook_gltf_file(&path)
    };
    let base = cook(&doc, &bytes).unwrap();
    assert_eq!(base.meshes[0].vertices.len(), 4);
    let mut embedded = doc.clone();
    embedded["buffers"][0]["uri"] = serde_json::json!(format!(
        "data:application/octet-stream;base64,{}",
        encode_base64(&bytes)
    ));
    let memory = cook_gltf_bytes(embedded.to_string().as_bytes(), "mesh.gltf").unwrap();
    assert_eq!(
        pp_assets::encode_mesh(&memory[0]).unwrap(),
        pp_assets::encode_mesh(&base.meshes[0]).unwrap()
    );
    // Unused position outlier and unused translucent vertex each change a
    // renderer-visible aggregate, so the whole original payload is retained.
    let mut outlier = bytes.clone();
    outlier[12..16].copy_from_slice(&8.0f32.to_le_bytes());
    let out = cook(&doc, &outlier).unwrap();
    assert_eq!(out.meshes[0].vertices.len(), 1024);
    assert_eq!(out.meshes[0].indices, [0, 600, 31, 0, 1023, 600]);
    let mut alpha = bytes.clone();
    let alpha_offset = 1024 * (12 + 8) + 16 + 12;
    alpha[alpha_offset..alpha_offset + 4].copy_from_slice(&0.5f32.to_le_bytes());
    let translucent = cook(&doc, &alpha).unwrap();
    assert_eq!(translucent.meshes[0].vertices.len(), 1024);
    assert_eq!(translucent.meshes[0].vertices[1].color[3], 0.5);
    let mut morph = doc.clone();
    morph["meshes"][0]["primitives"][0]["targets"] = serde_json::json!([{"POSITION":0}]);
    assert_eq!(cook(&morph, &bytes).unwrap().meshes[0].vertices.len(), 1024);
    let mut skin_node = doc.clone();
    skin_node["nodes"][0]["skin"] = serde_json::json!(0);
    skin_node["skins"] = serde_json::json!([{"joints":[2]}]);
    skin_node["nodes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({}));
    assert_eq!(
        cook(&skin_node, &bytes).unwrap().meshes[0].vertices.len(),
        1024
    );
    let mut unindexed = doc.clone();
    unindexed["meshes"][0]["primitives"][0]
        .as_object_mut()
        .unwrap()
        .remove("indices");
    for accessor in unindexed["accessors"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .take(3)
    {
        accessor["count"] = serde_json::json!(1023);
    }
    assert_eq!(
        cook(&unindexed, &bytes).unwrap().meshes[0].vertices.len(),
        1023
    );
    // Explicit authored normal/tangent attributes are preserved too, and
    // validation still sees the unused rows before any optimization.
    let mut authored = doc.clone();
    let mut authored_bytes = bytes.clone();
    let mut add_attr = |name: &str, ty: &str, component: u32, rows: Vec<u8>| {
        let views = authored["bufferViews"].as_array_mut().unwrap();
        let offset = authored_bytes.len();
        views.push(serde_json::json!({"buffer":0,"byteOffset":offset,"byteLength":rows.len()}));
        let view = views.len() - 1;
        authored_bytes.extend(rows);
        let accs = authored["accessors"].as_array_mut().unwrap();
        accs.push(
            serde_json::json!({"bufferView":view,"componentType":component,"count":1024,"type":ty}),
        );
        let index = accs.len() - 1;
        authored["meshes"][0]["primitives"][0]["attributes"][name] = serde_json::json!(index);
        authored["buffers"][0]["byteLength"] = serde_json::json!(authored_bytes.len());
        offset
    };
    let normals = add_attr(
        "NORMAL",
        "VEC3",
        5126,
        [0.0f32, 1.0, 0.0]
            .repeat(1024)
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect(),
    );
    let tangents = add_attr(
        "TANGENT",
        "VEC4",
        5126,
        [1.0f32, 0.0, 0.0, -1.0]
            .repeat(1024)
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect(),
    );
    // Skin attributes are an exclusion even without a skin-bearing node.
    let joints = add_attr("JOINTS_0", "VEC4", 5123, vec![0; 1024 * 8]);
    add_attr(
        "WEIGHTS_0",
        "VEC4",
        5126,
        [1.0f32, 0.0, 0.0, 0.0]
            .repeat(1024)
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect(),
    );
    let skin = cook(&authored, &authored_bytes).unwrap();
    assert!(skin.meshes[0].skinned);
    assert_eq!(skin.meshes[0].vertices.len(), 1024);
    let attributes = authored["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap();
    attributes.remove("JOINTS_0");
    attributes.remove("WEIGHTS_0");
    let authored_mesh = cook(&authored, &authored_bytes).unwrap();
    assert_eq!(authored_mesh.meshes[0].vertices.len(), 4);
    assert!(!authored_mesh.mesh_info[0].generated_tangents);
    assert!(
        authored_mesh.meshes[0]
            .vertices
            .iter()
            .all(|v| v.tangent[3] == -1.0)
    );
    for offset in [normals + 12, tangents + 16] {
        let mut invalid = authored_bytes.clone();
        invalid[offset..offset + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(cook(&authored, &invalid).is_err());
    }
    assert!(joints > tangents);
    println!(
        "unindexed 1023 retained; authored normal/tangent eligible, skinned 1024 retained; two unused authored normal/tangent NaNs rejected"
    );
    // Every original accessor row remains validated before removal.
    for offset in [12, 1024 * 12 + 8, alpha_offset] {
        let mut invalid = bytes.clone();
        invalid[offset..offset + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(cook(&doc, &invalid).is_err(), "unused offset {offset}");
        let mut malformed = embedded.clone();
        malformed["buffers"][0]["uri"] = serde_json::json!(format!(
            "data:application/octet-stream;base64,{}",
            encode_base64(&invalid)
        ));
        assert!(cook_gltf_bytes(malformed.to_string().as_bytes(), "mesh.gltf").is_err());
    }
    println!(
        "source eligibility: indexed disk/in-memory exact, outlier/alpha/morph/skin-node skipped, all 3 malformed unused attributes rejected in both paths"
    );
}
