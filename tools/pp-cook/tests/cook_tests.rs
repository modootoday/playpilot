//! Integration tests for `pp-cook` library and CLI binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use pp_assets::{AssetId, AssetKind, PakReader, PakWriter, decode_heightfield};
use pp_base::EngineError;
use pp_cook::{
    CookConfig, CookManifest, cook_directory, inspect_pak_file, validate_logical_path,
    verify_pak_file,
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
