//! Deterministic directory cooker, `.pppak` verifier, and TOC inspector.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pp_assets::{
    AssetId, AssetKind, PakReader, PakWriter, decode_heightfield, decode_mesh, decode_texture,
    encode_mesh, encode_texture, normalize_logical_path,
};
use pp_base::{EngineError, EngineResult, fnv1a_32};

use crate::gltf_cook::{cook_png_bytes, cook_primitives};
use crate::lod::MeshBuildInfo;
use crate::manifest::{CookManifest, validate_logical_path};

/// Configuration for [`cook_directory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookConfig {
    pub input_dir: PathBuf,
    pub output_path: PathBuf,
    /// When `true`, verifies every asset entry listed inside manifests exists
    /// in the cooked archive.
    pub validate_references: bool,
}

impl CookConfig {
    /// Creates a cooker configuration with default validation settings.
    pub fn new(input_dir: impl Into<PathBuf>, output_path: impl Into<PathBuf>) -> Self {
        Self {
            input_dir: input_dir.into(),
            output_path: output_path.into(),
            validate_references: false,
        }
    }
}

/// Summary returned after a successful deterministic cook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookReport {
    pub entry_count: usize,
    pub output_bytes: u64,
    pub checksum: u32,
    pub heightfields_cooked: usize,
    pub manifests_validated: usize,
    /// Keyed by base mesh path. Level n is stored as stem.lodN.ppmesh.
    pub mesh_info: BTreeMap<String, MeshBuildInfo>,
    /// Generated PNG mip counts, including the base image, by output path.
    pub texture_mip_counts: BTreeMap<String, usize>,
}

/// Summary returned after verifying a `.pppak` container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub entry_count: usize,
    pub total_bytes: u64,
    pub checksum: u32,
    pub heightfields_verified: usize,
}

/// Single TOC row returned by [`inspect_pak_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakInspectionEntry {
    pub id: AssetId,
    pub kind: AssetKind,
    pub path: String,
    pub bytes: u64,
}

/// Walks `config.input_dir`, validates manifests, cooks heightfields into
/// `.ppfh`, packs all entries deterministically into `.pppak`, and writes the
/// output file atomically.
pub fn cook_directory(config: &CookConfig) -> EngineResult<CookReport> {
    if !config.input_dir.exists() {
        return Err(EngineError::NotFound(format!(
            "input directory not found: {}",
            config.input_dir.display()
        )));
    }
    if !config.input_dir.is_dir() {
        return Err(EngineError::InvalidArgument(format!(
            "input path is not a directory: {}",
            config.input_dir.display()
        )));
    }

    let output_canonical = config.output_path.canonicalize().ok();
    let mut source_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    collect_files(
        &config.input_dir,
        &config.input_dir,
        output_canonical.as_deref(),
        &mut source_files,
    )?;

    let mut writer = PakWriter::new();
    let mut cooked_paths: BTreeSet<String> = BTreeSet::new();
    let mut referenced_paths: Vec<(String, String)> = Vec::new();
    let mut heightfields_cooked = 0usize;
    let mut manifests_validated = 0usize;
    let mut mesh_info = BTreeMap::new();
    let mut texture_mip_counts = BTreeMap::new();

    for (logical_path, fs_path) in source_files {
        let raw_bytes = fs::read(&fs_path)?;
        let produced: Vec<(String, AssetKind, Vec<u8>)> = if has_extension_ci(&logical_path, "json")
        {
            let manifest = CookManifest::parse_json(&raw_bytes)
                .map_err(|err| EngineError::InvalidArgument(format!("{logical_path}: {err}")))?;
            manifests_validated += 1;
            for entry in manifest.referenced_assets() {
                let target = validate_logical_path(&entry.path)?;
                referenced_paths.push((logical_path.clone(), target));
            }
            match manifest {
                CookManifest::Heightfield(hf) => {
                    let encoded = hf.cook_ppfh()?;
                    heightfields_cooked += 1;
                    vec![(
                        heightfield_output_path(&logical_path),
                        AssetKind::Heightfield,
                        encoded,
                    )]
                }
                CookManifest::World(_) | CookManifest::Combat(_) | CookManifest::Boss(_) => {
                    vec![(logical_path, AssetKind::Manifest, raw_bytes)]
                }
            }
        } else if has_extension_ci(&logical_path, "ppfh") {
            decode_heightfield(&raw_bytes)
                .map_err(|err| EngineError::CorruptData(format!("{logical_path}: {err}")))?;
            heightfields_cooked += 1;
            vec![(logical_path, AssetKind::Heightfield, raw_bytes)]
        } else if has_extension_ci(&logical_path, "glb") || has_extension_ci(&logical_path, "gltf")
        {
            let (chunks, generated) = cook_primitives(&raw_bytes, &logical_path)?;
            let stem = strip_extension(&logical_path);
            let single = chunks.len() == 1;
            let mut out = Vec::with_capacity(chunks.len());
            for (idx, (chunk, tangents)) in chunks.into_iter().zip(generated).enumerate() {
                let encoded = encode_mesh(&chunk)?;
                let out_path = if single {
                    format!("{stem}.ppmesh")
                } else {
                    format!("{stem}_{idx}.ppmesh")
                };
                let (info, levels) = MeshBuildInfo::build(&chunk, tangents)?;
                mesh_info.insert(out_path.clone(), info);
                for (i, level) in levels.iter().enumerate() {
                    let path = format!("{}.lod{}.ppmesh", strip_extension(&out_path), i + 1);
                    out.push((path, AssetKind::Mesh, encode_mesh(level)?));
                }
                out.push((out_path, AssetKind::Mesh, encoded));
            }
            out
        } else if has_extension_ci(&logical_path, "ppmesh") {
            decode_mesh(&raw_bytes)
                .map_err(|err| EngineError::CorruptData(format!("{logical_path}: {err}")))?;
            vec![(logical_path, AssetKind::Mesh, raw_bytes)]
        } else if has_extension_ci(&logical_path, "png") {
            let srgb = infer_png_srgb(&logical_path);
            let tex = cook_png_bytes(&raw_bytes, srgb)?;
            let encoded = encode_texture(&tex)?;
            let stem = strip_extension(&logical_path);
            let path = format!("{stem}.pptex");
            texture_mip_counts.insert(path.clone(), tex.mips.len());
            vec![(path, AssetKind::Texture, encoded)]
        } else if has_extension_ci(&logical_path, "pptex") {
            decode_texture(&raw_bytes)
                .map_err(|err| EngineError::CorruptData(format!("{logical_path}: {err}")))?;
            vec![(logical_path, AssetKind::Texture, raw_bytes)]
        } else {
            let kind = infer_asset_kind(&logical_path);
            vec![(logical_path, kind, raw_bytes)]
        };

        for (cooked_path, kind, cooked_bytes) in produced {
            if !cooked_paths.insert(cooked_path.clone()) {
                return Err(EngineError::InvalidArgument(format!(
                    "duplicate cooked logical path: '{cooked_path}'"
                )));
            }

            let id = AssetId::from_path(&cooked_path);
            writer.add_entry(id, kind, cooked_path, cooked_bytes)?;
        }
    }

    if config.validate_references {
        for (source_manifest, target_path) in referenced_paths {
            let alt_cooked = if has_extension_ci(&target_path, "json") {
                Some(heightfield_output_path(&target_path))
            } else if has_extension_ci(&target_path, "glb")
                || has_extension_ci(&target_path, "gltf")
            {
                Some(format!("{}.ppmesh", strip_extension(&target_path)))
            } else if has_extension_ci(&target_path, "png") {
                Some(format!("{}.pptex", strip_extension(&target_path)))
            } else {
                None
            };
            let alt_indexed_mesh = if has_extension_ci(&target_path, "glb")
                || has_extension_ci(&target_path, "gltf")
            {
                Some(format!("{}_0.ppmesh", strip_extension(&target_path)))
            } else {
                None
            };
            let found = cooked_paths.contains(&target_path)
                || alt_cooked.is_some_and(|p| cooked_paths.contains(&p))
                || alt_indexed_mesh.is_some_and(|p| cooked_paths.contains(&p));
            if !found {
                return Err(EngineError::NotFound(format!(
                    "manifest '{source_manifest}' references missing asset '{target_path}'"
                )));
            }
        }
    }

    let entry_count = writer.entry_count();
    let pak_bytes = writer.finish()?;
    let output_bytes = pak_bytes.len() as u64;
    let checksum = fnv1a_32(&pak_bytes);

    write_file_atomic(&config.output_path, &pak_bytes)?;

    Ok(CookReport {
        entry_count,
        output_bytes,
        checksum,
        heightfields_cooked,
        manifests_validated,
        mesh_info,
        texture_mip_counts,
    })
}

/// Opens a `.pppak` archive via [`PakReader`], verifies every entry checksum,
/// and validates every `.ppfh` heightfield chunk via [`decode_heightfield`].
pub fn verify_pak_file(path: &Path) -> EngineResult<VerifyReport> {
    let bytes = fs::read(path)?;
    let total_bytes = bytes.len() as u64;
    let checksum = fnv1a_32(&bytes);
    let reader = PakReader::from_bytes(Arc::from(bytes))?;

    let mut heightfields_verified = 0usize;
    for entry in reader.list_entries() {
        let payload = reader.read_bytes(entry.id)?;
        if entry.kind == AssetKind::Heightfield || has_extension_ci(&entry.name, "ppfh") {
            decode_heightfield(payload).map_err(|err| {
                EngineError::CorruptData(format!("heightfield '{}': {err}", entry.name))
            })?;
            heightfields_verified += 1;
        } else if has_extension_ci(&entry.name, "ppmesh") {
            decode_mesh(payload)
                .map_err(|err| EngineError::CorruptData(format!("mesh '{}': {err}", entry.name)))?;
        } else if has_extension_ci(&entry.name, "pptex") {
            decode_texture(payload).map_err(|err| {
                EngineError::CorruptData(format!("texture '{}': {err}", entry.name))
            })?;
        }
    }

    Ok(VerifyReport {
        entry_count: reader.entry_count(),
        total_bytes,
        checksum,
        heightfields_verified,
    })
}

/// Reads and returns the deterministic TOC summary for a `.pppak` archive.
pub fn inspect_pak_file(path: &Path) -> EngineResult<Vec<PakInspectionEntry>> {
    let reader = PakReader::open_file(path)?;
    Ok(reader
        .list_entries()
        .into_iter()
        .map(|entry| PakInspectionEntry {
            id: entry.id,
            kind: entry.kind,
            path: entry.name.clone(),
            bytes: entry.len,
        })
        .collect())
}

fn collect_files(
    root: &Path,
    current: &Path,
    skip_canonical: Option<&Path>,
    out: &mut BTreeMap<String, PathBuf>,
) -> EngineResult<()> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for item in fs::read_dir(current)? {
        entries.push(item?.path());
    }
    entries.sort();

    for path in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(EngineError::InvalidArgument(format!(
                "symlinks are not allowed in cook input directory: {}",
                path.display()
            )));
        }
        if meta.is_dir() {
            collect_files(root, &path, skip_canonical, out)?;
        } else if meta.is_file() {
            if let Some(skip) = skip_canonical
                && let Ok(canon) = path.canonicalize()
                && canon == skip
            {
                continue;
            }
            let rel = path.strip_prefix(root).map_err(|err| {
                EngineError::Internal(format!("failed to strip input root prefix: {err}"))
            })?;
            let rel_str = rel.to_str().ok_or_else(|| {
                EngineError::InvalidArgument(format!(
                    "source path is not valid UTF-8: {}",
                    rel.display()
                ))
            })?;
            let normalized = normalize_logical_path(rel_str);
            if out.contains_key(&normalized) {
                return Err(EngineError::InvalidArgument(format!(
                    "duplicate normalized source path: '{normalized}'"
                )));
            }
            out.insert(normalized, path);
        }
    }
    Ok(())
}

fn write_file_atomic(output_path: &Path, bytes: &[u8]) -> EngineResult<()> {
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.pppak");
    let tmp_name = format!(".{file_name}.{}.tmp", std::process::id());
    let tmp_path = match output_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    let write_result = (|| -> EngineResult<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, output_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(EngineError::Io(err.to_string()));
    }

    Ok(())
}

fn has_extension_ci(path: &str, ext: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn heightfield_output_path(logical_path: &str) -> String {
    let lower = logical_path.to_ascii_lowercase();
    if lower.ends_with(".heightfield.json") {
        let prefix_len = logical_path.len() - ".heightfield.json".len();
        format!("{}.ppfh", &logical_path[..prefix_len])
    } else if lower.ends_with(".json") {
        let prefix_len = logical_path.len() - ".json".len();
        format!("{}.ppfh", &logical_path[..prefix_len])
    } else {
        format!("{logical_path}.ppfh")
    }
}

fn strip_extension(logical_path: &str) -> &str {
    match logical_path.rfind('.') {
        Some(dot) => {
            let last_slash = logical_path.rfind('/').unwrap_or(0);
            if dot > last_slash {
                &logical_path[..dot]
            } else {
                logical_path
            }
        }
        None => logical_path,
    }
}

fn infer_png_srgb(logical_path: &str) -> bool {
    let file_name = logical_path
        .rsplit('/')
        .next()
        .unwrap_or(logical_path)
        .to_ascii_lowercase();
    for linear_token in [
        "normal", "nrm", "rough", "metal", "orm", "ao", "height", "disp", "mask",
    ] {
        if file_name.contains(linear_token) {
            return false;
        }
    }
    true
}

fn infer_asset_kind(logical_path: &str) -> AssetKind {
    let ext = Path::new(logical_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("gltf" | "glb" | "obj" | "ppms" | "ppmesh") => AssetKind::Mesh,
        Some("png" | "jpg" | "jpeg" | "ktx2" | "dds" | "pptex") => AssetKind::Texture,
        Some("wgsl" | "hlsl" | "glsl" | "spv") => AssetKind::Shader,
        Some("ppfh") => AssetKind::Heightfield,
        Some("scene" | "ppscene") => AssetKind::Scene,
        Some("luau" | "lua") => AssetKind::Script,
        Some("wav" | "ogg" | "flac") => AssetKind::Audio,
        _ => AssetKind::Raw,
    }
}
