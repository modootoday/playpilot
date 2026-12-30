//! Deterministic directory cooker, `.pppak` verifier, and TOC inspector.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pp_assets::{
    AnimationAssetBinding, AnimationClipWithInterpolation, AssetId, AssetKind,
    JointTrackInterpolation, MeshAssetBinding, PakReader, PakWriter, SceneAssetBindings,
    SceneNodeBinding, decode_animation_with_interpolation, decode_heightfield, decode_material,
    decode_mesh, decode_scene_bindings, decode_skeleton, decode_texture, encode_animation,
    encode_animation_with_interpolation, encode_material, encode_mesh,
    encode_scene_bindings_with_transforms, encode_skeleton, encode_texture, normalize_logical_path,
};
use pp_base::{EngineError, EngineResult, fnv1a_32};

use crate::gltf_cook::{cook_gltf_file_for_path, cook_png_bytes};
use crate::lod::MeshBuildInfo;
use crate::manifest::{CookManifest, validate_logical_path};

const MAX_SOURCE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PROJECT_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_PROJECT_ENTRIES: usize = 65_536;

fn validate_project_path(path: &str) -> EngineResult<()> {
    let bad_segment = |segment: &str| {
        let stem = segment
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        segment.is_empty()
            || segment == "."
            || segment.ends_with([' ', '.'])
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            )
            || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
    };
    if validate_logical_path(path)? != path
        || path.len() > u16::MAX as usize
        || path.contains(':')
        || path.chars().any(char::is_control)
        || path.split('/').any(bad_segment)
    {
        return Err(EngineError::InvalidArgument(
            "invalid portable project path".into(),
        ));
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: u64) -> EngineResult<Vec<u8>> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(EngineError::OutOfCapacity(format!(
            "input is not a bounded regular file: {}",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(meta.len() as usize)
        .map_err(|_| EngineError::OutOfCapacity("input allocation failed".into()))?;
    bytes.resize(meta.len() as usize, 0);
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(EngineError::Io("input grew while reading".into()));
    }
    Ok(bytes)
}

/// Validate the editor's v1 wire contract without introducing an editor crate
/// dependency. The editor remains the schema owner; preserve the source bytes.
fn validate_blueprint(bytes: &[u8]) -> EngineResult<()> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Entity {
        id: u64,
        #[serde(rename = "name")]
        _name: String,
        parent_id: Option<u64>,
        position: [f64; 3],
        rotation: [f64; 4],
        scale: [f32; 3],
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        version: u32,
        #[serde(rename = "name")]
        _name: String,
        entities: Vec<Entity>,
    }
    let scene: Envelope = serde_json::from_slice(bytes)
        .map_err(|e| EngineError::InvalidArgument(format!("invalid scene blueprint: {e}")))?;
    let invalid = || {
        EngineError::InvalidArgument(
            "invalid scene blueprint version, transform or hierarchy".into(),
        )
    };
    if scene.version != 1 || scene.entities.len() > MAX_PROJECT_ENTRIES {
        return Err(invalid());
    }
    let mut indices = BTreeMap::new();
    for (index, entity) in scene.entities.iter().enumerate() {
        let rotation_norm: f64 = entity.rotation.iter().map(|v| v * v).sum();
        if indices.insert(entity.id, index).is_some()
            || !entity.position.iter().all(|v| v.is_finite())
            || !entity.scale.iter().all(|v| v.is_finite())
            || !rotation_norm.is_finite()
            || rotation_norm <= 0.0
        {
            return Err(invalid());
        }
    }
    let parents = scene
        .entities
        .iter()
        .map(|entity| {
            entity
                .parent_id
                .map(|id| indices.get(&id).copied().ok_or_else(invalid))
                .transpose()
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let mut state = vec![0u8; parents.len()];
    for start in 0..parents.len() {
        let mut cursor = Some(start);
        let mut chain = Vec::new();
        while let Some(index) = cursor {
            match state[index] {
                2 => break,
                1 => return Err(invalid()),
                _ => {
                    state[index] = 1;
                    chain.push(index);
                    cursor = parents[index];
                }
            }
        }
        for index in chain {
            state[index] = 2;
        }
    }
    Ok(())
}
/// Author paths are resolved to cooked paths; glTF refers to the complete binding
/// table, never implicitly to the first primitive.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorldChunksSource {
    version: u32,
    cell_size: f64,
    chunks: Vec<WorldChunkSource>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorldChunkSource {
    coord: [i32; 2],
    #[serde(default)]
    terrain: Option<WorldTerrainSource>,
    #[serde(default)]
    visual_assets: Vec<String>,
    #[serde(default)]
    active_assets: Vec<String>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorldTerrainSource {
    heightfield: String,
    sample_spacing: f32,
}
fn world_ref(path: &str, source_paths: &BTreeSet<String>) -> EngineResult<AssetId> {
    validate_project_path(path)?;
    let cooked = if has_extension_ci(path, "gltf") || has_extension_ci(path, "glb") {
        format!("{path}.ppbindings")
    } else if path.to_ascii_lowercase().ends_with(".heightfield.json") {
        heightfield_output_path(path)
    } else if has_extension_ci(path, "png") {
        format!("{}.pptex", strip_extension(path))
    } else {
        path.to_owned()
    };
    if cooked != path && !source_paths.contains(path) {
        return Err(EngineError::NotFound(format!(
            "missing author asset '{path}'; use explicit cooked path for pre-cooked assets"
        )));
    }
    Ok(AssetId::from_path(&cooked))
}
fn bake_world_chunks(bytes: &[u8], source_paths: &BTreeSet<String>) -> EngineResult<Vec<u8>> {
    use pp_assets::baked_world::{
        BakedTerrain, BakedWorldChunk, BakedWorldData, MAX_TABLE_BYTES, MAX_WORLD_ASSET_REFS,
        MAX_WORLD_CHUNKS,
    };
    if bytes.len() > MAX_TABLE_BYTES {
        return Err(EngineError::OutOfCapacity(
            "world source exceeds 16 MiB".into(),
        ));
    }
    let source: WorldChunksSource = serde_json::from_slice(bytes)
        .map_err(|e| EngineError::InvalidArgument(format!("invalid world chunks source: {e}")))?;
    if source.chunks.len() > MAX_WORLD_CHUNKS {
        return Err(EngineError::OutOfCapacity("too many world chunks".into()));
    }
    let mut refs = 0usize;
    let mut chunks = Vec::new();
    for chunk in source.chunks {
        refs = refs
            .checked_add(
                chunk.visual_assets.len()
                    + chunk.active_assets.len()
                    + usize::from(chunk.terrain.is_some()),
            )
            .filter(|n| *n <= MAX_WORLD_ASSET_REFS)
            .ok_or_else(|| EngineError::OutOfCapacity("too many world references".into()))?;
        let terrain = chunk
            .terrain
            .map(|t| -> EngineResult<BakedTerrain> {
                Ok(BakedTerrain {
                    heightfield: world_ref(&t.heightfield, source_paths)?,
                    sample_spacing: t.sample_spacing,
                })
            })
            .transpose()?;
        let ids = |paths: Vec<String>| -> EngineResult<Vec<AssetId>> {
            paths.iter().map(|p| world_ref(p, source_paths)).collect()
        };
        chunks.push(BakedWorldChunk {
            coord: chunk.coord,
            terrain,
            visual_assets: ids(chunk.visual_assets)?,
            active_assets: ids(chunk.active_assets)?,
        });
    }
    let mut world = BakedWorldData {
        version: source.version,
        cell_size: source.cell_size,
        chunks,
    };
    world.canonicalize();
    let bytes = serde_json::to_vec(&world)
        .map_err(|e| EngineError::InvalidArgument(format!("world encode: {e}")))?;
    if bytes.len() > MAX_TABLE_BYTES {
        return Err(EngineError::OutOfCapacity(
            "world table exceeds 16 MiB".into(),
        ));
    }
    Ok(bytes)
}
fn verify_world_tables(reader: &PakReader) -> EngineResult<()> {
    use pp_assets::baked_world::{
        BakedWorldData, MAX_TABLE_BYTES, MAX_WORLD_ASSET_REFS, validate_terrain_footprint,
    };
    use pp_assets::{CookedAsset, PakSceneBundle};
    let tables: Vec<_> = reader
        .list_entries()
        .into_iter()
        .filter(|e| has_extension_ci(&e.name, "ppworld"))
        .collect();
    if tables.is_empty() {
        return Ok(());
    }
    let bundle = PakSceneBundle::from_reader(reader.clone())?;
    bundle.verify_bindings()?;
    let mut decoded = BTreeSet::new();
    let mut terrain_dims = BTreeMap::new();
    let mut closures = BTreeMap::new();
    let mut cached = 0usize;
    for entry in tables {
        if entry.kind != AssetKind::Raw || entry.len > MAX_TABLE_BYTES as u64 {
            return Err(EngineError::InvalidArgument(
                "invalid baked world table kind/size".into(),
            ));
        }
        let world: BakedWorldData = serde_json::from_slice(reader.read_bytes(entry.id)?)
            .map_err(|e| EngineError::InvalidArgument(format!("invalid baked world: {e}")))?;
        world.validate(&bundle)?;
        let mut expanded = 0usize;
        for chunk in &world.chunks {
            let mut ids = BTreeSet::new();
            for root in chunk
                .visual_assets
                .iter()
                .chain(&chunk.active_assets)
                .copied()
                .chain(chunk.terrain.iter().map(|t| t.heightfield))
            {
                if let std::collections::btree_map::Entry::Vacant(e) = closures.entry(root) {
                    let closure = bundle.dependency_closure(&[root])?;
                    cached = cached
                        .checked_add(closure.len())
                        .filter(|n| *n <= MAX_WORLD_ASSET_REFS)
                        .ok_or_else(|| {
                            EngineError::OutOfCapacity(
                                "world dependency cache exceeds limit".into(),
                            )
                        })?;
                    e.insert(closure);
                }
                ids.extend(closures[&root].iter().copied());
                if ids.len() > MAX_WORLD_ASSET_REFS {
                    return Err(EngineError::OutOfCapacity(
                        "chunk dependency closure exceeds limit".into(),
                    ));
                }
            }
            expanded = expanded
                .checked_add(ids.len())
                .filter(|n| *n <= MAX_WORLD_ASSET_REFS)
                .ok_or_else(|| {
                    EngineError::OutOfCapacity("world dependency closure exceeds limit".into())
                })?;
            for id in ids {
                if decoded.insert(id)
                    && let CookedAsset::Heightfield(h) = bundle.decode(id)?
                {
                    terrain_dims.insert(id, (h.width, h.depth));
                }
            }
            if let Some(t) = &chunk.terrain {
                let (width, depth) = terrain_dims[&t.heightfield];
                validate_terrain_footprint(width, depth, t.sample_spacing, world.cell_size)?;
            }
        }
    }
    Ok(())
}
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
    if fs::symlink_metadata(&config.input_dir)?
        .file_type()
        .is_symlink()
    {
        return Err(EngineError::InvalidArgument("symlink project root".into()));
    }
    let canonical_root = config.input_dir.canonicalize()?;
    let mut source_files: BTreeMap<String, PathBuf> = BTreeMap::new();
    collect_files(
        &canonical_root,
        &canonical_root,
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
    let mut input_total = 0u64;
    let mut output_total = 32u64;

    let source_paths: BTreeSet<String> = source_files.keys().cloned().collect();
    for (logical_path, fs_path) in source_files {
        let raw_bytes = read_bounded(
            &fs_path,
            MAX_SOURCE_BYTES.min(MAX_PROJECT_BYTES - input_total),
        )?;
        input_total += raw_bytes.len() as u64;
        let produced: Vec<(String, AssetKind, Vec<u8>)> = if logical_path == "scene.blueprint.json"
        {
            validate_blueprint(&raw_bytes)?;
            vec![(logical_path, AssetKind::Scene, raw_bytes)]
        } else if logical_path
            .to_ascii_lowercase()
            .ends_with(".world-chunks.json")
        {
            let prefix = &logical_path[..logical_path.len() - ".world-chunks.json".len()];
            vec![(
                format!("{prefix}.ppworld"),
                AssetKind::Raw,
                bake_world_chunks(&raw_bytes, &source_paths)?,
            )]
        } else if has_extension_ci(&logical_path, "json") {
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
            let (scene, _) = cook_gltf_file_for_path(&fs_path, &logical_path)?;
            if scene.unsupported_animation_channels != 0 {
                return Err(EngineError::InvalidArgument(format!(
                    "{logical_path}: {} unsupported non-skeletal/morph channels",
                    scene.unsupported_animation_channels
                )));
            }
            let stem = strip_extension(&logical_path);
            let single = scene.meshes.len() == 1;
            let mut out = Vec::new();
            let mut bindings = SceneAssetBindings::default();
            let material_path = |i: usize| format!("{logical_path}.material{i}.ppmat");
            for (idx, material) in scene.materials.iter().enumerate() {
                out.push((
                    material_path(idx),
                    AssetKind::Material,
                    encode_material(material)?,
                ));
            }
            for texture in &scene.textures {
                texture_mip_counts.insert(texture.logical_path.clone(), texture.chunk.mips.len());
                out.push((
                    texture.logical_path.clone(),
                    AssetKind::Texture,
                    encode_texture(&texture.chunk)?,
                ));
            }
            for (idx, ((chunk, levels), info)) in scene
                .meshes
                .iter()
                .zip(&scene.mesh_lods)
                .zip(&scene.mesh_info)
                .enumerate()
            {
                let out_path = if single {
                    format!("{stem}.ppmesh")
                } else {
                    format!("{stem}_{idx}.ppmesh")
                };
                let mut lods = Vec::new();
                mesh_info.insert(out_path.clone(), info.clone());
                for (i, level) in levels.iter().enumerate() {
                    let path = format!("{}.lod{}.ppmesh", strip_extension(&out_path), i + 1);
                    lods.push(AssetId::from_path(&path));
                    out.push((path, AssetKind::Mesh, encode_mesh(level)?));
                }
                bindings.meshes.push(MeshAssetBinding {
                    mesh: AssetId::from_path(&out_path),
                    material: AssetId::from_path(&material_path(chunk.material_index as usize)),
                    lods,
                });
                out.push((out_path, AssetKind::Mesh, encode_mesh(chunk)?));
            }
            for (idx, skeleton) in scene.skeletons.iter().enumerate() {
                let path = format!("{logical_path}.skin{idx}.ppsk");
                bindings.skeletons.push(AssetId::from_path(&path));
                out.push((path, AssetKind::Skeleton, encode_skeleton(skeleton)?));
            }
            for node in &scene.nodes {
                bindings.nodes.push(SceneNodeBinding {
                    node_index: node.node_index,
                    meshes: node
                        .mesh_indices
                        .iter()
                        .map(|&i| bindings.meshes[i].mesh)
                        .collect(),
                    skeleton: node.skin_index.map(|i| bindings.skeletons[i]),
                });
            }
            for (idx, (clip, &skin)) in scene
                .animations
                .iter()
                .zip(&scene.animation_skins)
                .enumerate()
            {
                let path = format!("{logical_path}.clip{idx}.ppan");
                bindings.animations.push(AnimationAssetBinding {
                    clip: AssetId::from_path(&path),
                    skeleton: bindings.skeletons[skin],
                });
                let modes = &scene.animation_interpolation[idx];
                let bytes = if modes
                    .iter()
                    .any(|m| *m != JointTrackInterpolation::default())
                {
                    encode_animation_with_interpolation(&AnimationClipWithInterpolation {
                        clip: clip.clone(),
                        interpolation: modes.clone(),
                    })?
                } else {
                    encode_animation(clip)?
                };
                out.push((path, AssetKind::Animation, bytes));
            }
            out.push((
                format!("{logical_path}.ppbindings"),
                AssetKind::Scene,
                encode_scene_bindings_with_transforms(
                    &bindings,
                    &scene
                        .nodes
                        .iter()
                        .map(|node| (node.node_index, node.world_transform))
                        .collect(),
                )?,
            ));
            out
        } else if has_extension_ci(&logical_path, "ppmat") {
            decode_material(&raw_bytes)?;
            vec![(logical_path, AssetKind::Material, raw_bytes)]
        } else if has_extension_ci(&logical_path, "ppbindings") {
            decode_scene_bindings(&raw_bytes)?;
            vec![(logical_path, AssetKind::Scene, raw_bytes)]
        } else if has_extension_ci(&logical_path, "ppsk") {
            decode_skeleton(&raw_bytes)?;
            vec![(logical_path, AssetKind::Skeleton, raw_bytes)]
        } else if has_extension_ci(&logical_path, "ppan") {
            decode_animation_with_interpolation(&raw_bytes)?;
            vec![(logical_path, AssetKind::Animation, raw_bytes)]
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

            validate_project_path(&cooked_path)?;
            if writer.entry_count() >= MAX_PROJECT_ENTRIES {
                return Err(EngineError::OutOfCapacity(
                    "cooked project entry limit".into(),
                ));
            }
            output_total = output_total
                .checked_add(cooked_bytes.len() as u64 + cooked_path.len() as u64 + 40)
                .filter(|&n| n <= MAX_PROJECT_BYTES)
                .ok_or_else(|| EngineError::OutOfCapacity("cooked project exceeds 1 GiB".into()))?;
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
    let reader = PakReader::from_bytes(Arc::from(writer.finish()?))?;
    verify_entries(&reader)?;
    let pak_bytes = reader.as_bytes();
    let output_bytes = pak_bytes.len() as u64;
    let checksum = fnv1a_32(pak_bytes);

    write_file_atomic(&config.output_path, pak_bytes)?;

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
    let bytes = read_bounded(path, MAX_PROJECT_BYTES)?;
    let total_bytes = bytes.len() as u64;
    let checksum = fnv1a_32(&bytes);
    let reader = PakReader::from_bytes(Arc::from(bytes))?;

    let heightfields_verified = verify_entries(&reader)?;
    Ok(VerifyReport {
        entry_count: reader.entry_count(),
        total_bytes,
        checksum,
        heightfields_verified,
    })
}

fn verify_entries(reader: &PakReader) -> EngineResult<usize> {
    let mut heightfields_verified = 0usize;
    for entry in reader.list_entries() {
        validate_project_path(&entry.name)?;
        let payload = reader.read_bytes(entry.id)?;
        if entry.kind == AssetKind::Material {
            decode_material(payload)?.verify_references(reader)?;
        } else if entry.kind == AssetKind::Scene && has_extension_ci(&entry.name, "ppbindings") {
            decode_scene_bindings(payload)?.verify_references(reader)?;
        } else if entry.kind == AssetKind::Skeleton {
            decode_skeleton(payload)?;
        } else if entry.kind == AssetKind::Animation {
            decode_animation_with_interpolation(payload)?;
        } else if entry.name == "scene.blueprint.json" {
            validate_blueprint(payload)?;
        }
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

    verify_world_tables(reader)?;
    Ok(heightfields_verified)
}

/// Extracts exactly one verified baked world table from a pack.
pub fn extract_world_file(input: &Path, logical_path: &str, output: &Path) -> EngineResult<()> {
    validate_project_path(logical_path)?;
    if !has_extension_ci(logical_path, "ppworld")
        || !output
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ppworld"))
    {
        return Err(EngineError::InvalidArgument(
            "expected .ppworld paths".into(),
        ));
    }
    let reader = PakReader::from_bytes(Arc::from(read_bounded(input, MAX_PROJECT_BYTES)?))?;
    verify_entries(&reader)?;
    let id = AssetId::from_path(logical_path);
    let entry = reader
        .entry(id)
        .filter(|e| e.name == logical_path && e.kind == AssetKind::Raw)
        .ok_or_else(|| EngineError::NotFound(format!("world table '{logical_path}' not found")))?;
    if input.canonicalize().ok() == output.canonicalize().ok() {
        return Err(EngineError::InvalidArgument(
            "cannot replace input pack".into(),
        ));
    }
    write_file_new_atomic(output, reader.read_bytes(entry.id)?)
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
    if current
        .strip_prefix(root)
        .map_err(|_| EngineError::InvalidArgument("project path outside root".into()))?
        .components()
        .count()
        > 128
    {
        return Err(EngineError::OutOfCapacity(
            "project directory nesting limit".into(),
        ));
    }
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
        if !path.canonicalize()?.starts_with(root) {
            return Err(EngineError::InvalidArgument(
                "input path escapes project root".into(),
            ));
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
            validate_project_path(&normalized)?;
            if out.len() >= MAX_PROJECT_ENTRIES {
                return Err(EngineError::OutOfCapacity(
                    "project source entry limit".into(),
                ));
            }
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

static NEXT_OUTPUT: AtomicU64 = AtomicU64::new(0);

/// Create a private sibling temporary file, never follow an existing link.
fn stage_output(output_path: &Path, bytes: &[u8]) -> EngineResult<PathBuf> {
    let parent = output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    for _ in 0..64 {
        let id = NEXT_OUTPUT.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".pp-cook-{}-{id}.tmp", std::process::id()));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        };
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = result {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        return Ok(tmp);
    }
    Err(EngineError::Io("unable to stage unique output file".into()))
}

fn write_file_atomic(output_path: &Path, bytes: &[u8]) -> EngineResult<()> {
    let tmp = stage_output(output_path, bytes)?;
    if let Err(err) = fs::rename(&tmp, output_path) {
        let _ = fs::remove_file(&tmp);
        return Err(EngineError::Io(err.to_string()));
    }
    Ok(())
}

/// Extraction is intentionally create-only, including on platforms where rename
/// would overwrite. A hard link publishes the already-synced sibling atomically.
fn write_file_new_atomic(output_path: &Path, bytes: &[u8]) -> EngineResult<()> {
    let tmp = stage_output(output_path, bytes)?;
    let result = fs::hard_link(&tmp, output_path);
    let _ = fs::remove_file(&tmp);
    result.map_err(EngineError::from)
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
        Some("scene" | "ppscene" | "ppbindings") => AssetKind::Scene,
        Some("luau" | "lua") => AssetKind::Script,
        Some("wav" | "ogg" | "flac") => AssetKind::Audio,
        _ => AssetKind::Raw,
    }
}
