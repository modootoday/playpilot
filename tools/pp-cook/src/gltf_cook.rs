//! Deterministic in-memory `glTF 2.0` (`.glb`/`.gltf`) and `.png` asset
//! cooking into canonical `PPMH` (`MeshAssetChunk`) and `PPTX`
//! (`TextureAssetChunk`) representations.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

use pp_assets::{
    AnimationClipChunk, AssetId, JointAnimChannel, JointTrackInterpolation, MAX_ANIM_CHANNELS,
    MAX_MESH_INDICES, MAX_MESH_NAME_BYTES, MAX_MESH_VERTICES, MAX_SKELETON_JOINTS,
    MAX_TEX_DIMENSION, MaterialAlphaMode, MaterialAssetChunk, MeshAssetChunk, MeshVertex,
    SkeletonAssetChunk, SkeletonJoint, TextureAssetChunk, TexturePixelFormat, TrackInterpolation,
    generate_rgba8_mipmaps,
};
use pp_base::{DMat4, DQuat, DVec3, EngineError, EngineResult, Vec3};

const MAX_EMBEDDED_BUFFER_BYTES: usize = 256 * 1024 * 1024;
const MAX_DOCUMENT_TEXTURE_BYTES: usize = 512 * 1024 * 1024;
const MAX_DOCUMENT_GEOMETRY_BYTES: usize = 256 * 1024 * 1024;
const MAX_PNG_DECODE_BYTES: usize = (MAX_TEX_DIMENSION as usize) * (MAX_TEX_DIMENSION as usize) * 8;

/// Named cooked texture extracted from a glTF 2.0 material/image entry.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedTextureAsset {
    /// Logical texture name derived from glTF image name or URI stem.
    pub name: String,
    /// Image index inside the source glTF document.
    pub image_index: usize,
    /// Deterministic output path scoped to the source document.
    pub logical_path: String,
    /// Decoded RGBA8 mipmapped texture chunk.
    pub chunk: TextureAssetChunk,
}

/// Complete scene cooked from a `.glb` or `.gltf` file with optional sibling `.bin`/`.png` assets.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedGltfScene {
    /// Source materials in document order, followed by the explicit default material.
    pub materials: Vec<MaterialAssetChunk>,
    /// Original node index, primitive indices in cooked mesh order, optional skin index.
    pub nodes: Vec<CookedNodeBinding>,
    /// Cooked static and skinned triangle mesh primitives (`PPMH` v1).
    pub meshes: Vec<MeshAssetChunk>,
    /// Additional levels in descending detail, indexed by source primitive.
    pub mesh_lods: Vec<Vec<MeshAssetChunk>>,
    /// LOD counts and tangent provenance for each primitive.
    pub mesh_info: Vec<crate::lod::MeshBuildInfo>,
    /// Cooked mipmapped PBR PNG textures (`PPTX` v1).
    pub textures: Vec<CookedTextureAsset>,
    /// Cooked skeletal hierarchies (`PPSK` v1).
    pub skeletons: Vec<SkeletonAssetChunk>,
    /// Cooked TRS animation clips (`PPAN` v2).
    pub animations: Vec<AnimationClipChunk>,
    /// Skeleton index for each animation in document order.
    pub animation_skins: Vec<usize>,
    /// Non-skeletal or morph channels omitted because PPAN cannot represent them.
    pub unsupported_animation_channels: usize,
}

/// Node-level mesh, skin and source-scene world transform from glTF.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedNodeBinding {
    pub node_index: u32,
    pub mesh_indices: Vec<usize>,
    pub skin_index: Option<usize>,
    /// Full column-major affine parent*local matrix (f64).
    pub world_transform: pp_assets::NodeWorldTransform,
}

/// Decodes a `.glb` or self-contained `.gltf` buffer strictly in memory (zero
/// filesystem traversal) and cooks all triangle mesh primitives into
/// [`MeshAssetChunk`]s with normals, tangents, normalized skinning weights,
/// and bounding spheres.
pub fn cook_gltf_bytes(bytes: &[u8], logical_name: &str) -> EngineResult<Vec<MeshAssetChunk>> {
    cook_primitives(bytes, logical_name).map(|(meshes, _)| meshes)
}

pub(crate) fn cook_primitives(
    bytes: &[u8],
    logical_name: &str,
) -> EngineResult<(Vec<MeshAssetChunk>, Vec<bool>)> {
    let gltf = gltf::Gltf::from_slice(bytes).map_err(|err| {
        EngineError::InvalidArgument(format!("failed to parse glTF '{logical_name}': {err}"))
    })?;

    validate_layout(&gltf.document)?;
    let buffers = resolve_in_memory_buffers(&gltf, logical_name)?;
    let (mut meshes, generated) = extract_meshes(&gltf, &buffers, logical_name)?;
    compact_static_primitives(&gltf.document, &mut meshes, &mut [])?;
    Ok((meshes, generated))
}

/// Decodes a `.glb` or `.gltf` file on disk (allowing sandboxed relative sibling `.bin`
/// and `.png` URIs strictly inside the file's parent directory) and extracts meshes,
/// mipmapped PBR PNG textures, skeletons, and TRS animation clips.
pub fn cook_gltf_file(path: &Path) -> EngineResult<CookedGltfScene> {
    cook_gltf_file_with_hash(path).map(|(scene, _)| scene)
}

/// Cooks a scene and fingerprints the exact source and sibling bytes consumed.
/// The versioned, length-framed FNV digest is for incremental builds only.
/// Domain version 6 includes lossless static indexed vertex compaction.
pub fn cook_gltf_file_with_hash(path: &Path) -> EngineResult<(CookedGltfScene, u64)> {
    let logical_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("asset.gltf");
    cook_gltf_file_for_path(path, logical_name)
}

/// The supplied logical path scopes all generated references to the project root.
pub(crate) fn cook_gltf_file_for_path(
    path: &Path,
    logical_name: &str,
) -> EngineResult<(CookedGltfScene, u64)> {
    let raw_bytes = read_input(path)?;
    let mut digest = append_input(
        pp_base::fnv1a_64(b"pp-cook/gltf/6"),
        logical_name.as_bytes(),
    );
    digest = append_input(digest, &raw_bytes);
    let base_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canon_base = fs::canonicalize(base_dir).map_err(|err| {
        EngineError::Io(format!(
            "failed to canonicalize glTF dir '{}': {err}",
            base_dir.display()
        ))
    })?;

    let gltf = gltf::Gltf::from_slice(&raw_bytes).map_err(|err| {
        EngineError::InvalidArgument(format!("failed to parse glTF '{logical_name}': {err}"))
    })?;

    validate_layout(&gltf.document)?;
    let world_transforms = node_world_transforms(&gltf.document)?;
    let buffers = resolve_sandboxed_buffers(&gltf, &canon_base, logical_name, &mut digest)?;
    let (mut meshes, generated) = extract_meshes(&gltf, &buffers, logical_name)?;
    let mut mesh_lods = Vec::new();
    let mut mesh_info = Vec::new();
    for (mesh, tangents) in meshes.iter().zip(generated) {
        let (info, levels) = crate::lod::MeshBuildInfo::build(mesh, tangents)?;
        mesh_info.push(info);
        mesh_lods.push(levels);
    }
    // Keep the original vertices and ordinal ties for the existing simplifier.
    // Compact only completed, validated outputs.
    compact_static_primitives(&gltf.document, &mut meshes, &mut mesh_lods)?;
    let textures = extract_png_textures(&gltf, &buffers, &canon_base, logical_name, &mut digest)?;
    let materials = extract_materials(&gltf, logical_name)?;
    let mut offset = 0;
    let mesh_ranges: Vec<_> = gltf
        .document
        .meshes()
        .map(|mesh| {
            let start = offset;
            offset += mesh.primitives().len();
            start..offset
        })
        .collect();
    let nodes = gltf
        .document
        .nodes()
        .filter_map(|node| node.mesh().map(|mesh| (node, mesh)))
        .map(|(node, mesh)| {
            Ok(CookedNodeBinding {
                node_index: u32::try_from(node.index())
                    .map_err(|_| EngineError::OutOfCapacity("node index overflow".into()))?,
                mesh_indices: mesh_ranges[mesh.index()].clone().collect(),
                skin_index: node.skin().map(|skin| skin.index()),
                world_transform: world_transforms[node.index()],
            })
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let (skeletons, node_to_joint) = extract_skeletons(&gltf, &buffers, logical_name)?;
    let ExtractedAnimations {
        clips: animations,
        skins: animation_skins,

        unsupported_channels: unsupported_animation_channels,
    } = extract_animations(&gltf, &buffers, &node_to_joint, &skeletons, logical_name)?;

    Ok((
        CookedGltfScene {
            materials,
            nodes,
            meshes,
            mesh_lods,
            mesh_info,
            textures,
            skeletons,
            animations,

            animation_skins,
            unsupported_animation_channels,
        },
        digest,
    ))
}

// Source metadata, not inferred PPMH output alone, authorizes compaction.
// Any skin-bearing instance excludes the entire source mesh, even if its
// primitive lacks the first skin attribute set recognized by the cooker.
fn compact_static_primitives(
    doc: &gltf::Document,
    meshes: &mut [MeshAssetChunk],
    levels: &mut [Vec<MeshAssetChunk>],
) -> EngineResult<()> {
    let skinned_meshes: HashSet<_> = doc
        .nodes()
        .filter_map(|node| {
            node.skin()?;
            node.mesh().map(|mesh| mesh.index())
        })
        .collect();
    let mut index = 0;
    for mesh in doc.meshes() {
        for primitive in mesh.primitives() {
            let eligible = primitive.indices().is_some()
                && primitive.morph_targets().len() == 0
                && !skinned_meshes.contains(&mesh.index())
                && !primitive.attributes().any(|(semantic, _)| {
                    matches!(
                        semantic,
                        gltf::Semantic::Joints(_) | gltf::Semantic::Weights(_)
                    )
                });
            if eligible {
                compact_unused_vertices(&mut meshes[index])?;
                if let Some(chain) = levels.get_mut(index) {
                    for level in chain {
                        compact_unused_vertices(level)?;
                    }
                }
            }
            index += 1;
        }
    }
    Ok(())
}

// Mirror the renderer's static mesh bounds and opaque-vertex predicate.
// This is a conservative eligibility guard, not a new stored bound. Skip
// compaction rather than changing a renderer-visible metadata bit, including
// ties between signed zero extents or nonfinite computed bounds.
fn static_render_signature<'a>(
    vertices: impl Iterator<Item = &'a MeshVertex> + Clone,
) -> Option<([u32; 10], bool)> {
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for v in vertices.clone() {
        let p = Vec3::from_array(v.pos);
        lo = lo.min(p);
        hi = hi.max(p);
    }
    if lo.x > hi.x {
        return None;
    }
    let center = (lo + hi) * 0.5;
    let radius_sq = vertices.clone().fold(0.0_f32, |acc, v| {
        acc.max((Vec3::from_array(v.pos) - center).length_squared())
    });
    let radius = radius_sq.sqrt();
    let values = [
        center.x, center.y, center.z, radius, lo.x, lo.y, lo.z, hi.x, hi.y, hi.z,
    ];
    if values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some((
        values.map(f32::to_bits),
        vertices.clone().all(|v| v.color[3] == 1.0),
    ))
}

// Stable source-ordinal removal, not welding or triangle reordering. All
// source attributes and indices have already been validated by extraction;
// the existing LOD builder has consumed the original inputs on disk.
fn compact_unused_vertices(mesh: &mut MeshAssetChunk) -> EngineResult<()> {
    if mesh.skinned || mesh.indices.is_empty() || mesh.vertices.is_empty() {
        return Ok(());
    }
    const UNUSED: u32 = u32::MAX;
    let mut remap = Vec::new();
    // A successful build must have the same output regardless of memory
    // pressure; do not silently emit a different fingerprint-equivalent pack.
    remap.try_reserve_exact(mesh.vertices.len()).map_err(|_| {
        EngineError::OutOfCapacity("static compaction scratch allocation failed".into())
    })?;
    remap.resize(mesh.vertices.len(), UNUSED);
    for &i in &mesh.indices {
        let Some(entry) = remap.get_mut(i as usize) else {
            return Ok(());
        };
        *entry = 0;
    }
    let mut next = 0;
    for slot in &mut remap {
        if *slot != UNUSED {
            *slot = next;
            next += 1;
        }
    }
    if next as usize == mesh.vertices.len() {
        return Ok(());
    }
    let original = static_render_signature(mesh.vertices.iter());
    let retained = static_render_signature(
        mesh.vertices
            .iter()
            .zip(&remap)
            .filter_map(|(v, &slot)| (slot != UNUSED).then_some(v)),
    );
    if original.is_none() || original != retained {
        return Ok(());
    }
    let mut old_index = 0;
    mesh.vertices.retain(|_| {
        let keep = remap[old_index] != UNUSED;
        old_index += 1;
        keep
    });
    for index in &mut mesh.indices {
        *index = remap[*index as usize];
    }
    Ok(())
}

// All document mesh nodes preserve the existing source-order instance policy.
// Ancestors without meshes still participate in the hierarchy. No recursion:
// malformed duplicate parent links, cycles and oversized forests fail closed.
fn node_world_transforms(doc: &gltf::Document) -> EngineResult<Vec<pp_assets::NodeWorldTransform>> {
    let count = doc.nodes().len();
    if count > pp_assets::material_codec::MAX_ASSET_BINDINGS {
        return Err(EngineError::OutOfCapacity(
            "glTF node count exceeds binding limit".into(),
        ));
    }
    let mut parents = vec![None; count];
    let mut children = vec![Vec::new(); count];
    let mut local = Vec::with_capacity(count);
    for node in doc.nodes() {
        let index = node.index();
        let matrix = match node.transform() {
            gltf::scene::Transform::Matrix { matrix } => {
                let values = std::array::from_fn(|i| f64::from(matrix[i / 4][i % 4]));
                DMat4::from_cols_array(&values)
            }
            gltf::scene::Transform::Decomposed {
                translation,
                rotation,
                scale,
            } => {
                let q = DQuat::from_array(rotation.map(f64::from));
                let norm = q.length_squared();
                let translation = DVec3::from_array(translation.map(f64::from));
                let scale = DVec3::from_array(scale.map(f64::from));
                if !translation.is_finite()
                    || !scale.is_finite()
                    || !norm.is_finite()
                    || (norm - 1.0).abs() > 1e-3
                {
                    return Err(EngineError::InvalidArgument("invalid glTF node TRS".into()));
                }
                DMat4::from_scale_rotation_translation(scale, q.normalize(), translation)
            }
        };
        pp_assets::validate_node_world_transform(&matrix.to_cols_array())?;
        local.push(matrix);
        for child in node.children() {
            let child = child.index();
            if parents
                .get_mut(child)
                .ok_or_else(|| EngineError::InvalidArgument("invalid glTF child index".into()))?
                .replace(index)
                .is_some()
            {
                return Err(EngineError::InvalidArgument(
                    "glTF node has duplicate or multiple parents".into(),
                ));
            }
            children[index].push(child);
        }
    }
    let mut queue: VecDeque<_> = parents
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.is_none().then_some(i))
        .collect();
    let mut world = vec![DMat4::IDENTITY; count];
    let mut visited = 0usize;
    while let Some(index) = queue.pop_front() {
        let matrix = if let Some(parent) = parents[index] {
            world[parent] * local[index]
        } else {
            local[index]
        };
        pp_assets::validate_node_world_transform(&matrix.to_cols_array())?;
        world[index] = matrix;
        visited += 1;
        queue.extend(children[index].iter().copied());
    }
    if visited != count {
        return Err(EngineError::InvalidArgument(
            "glTF node hierarchy contains a cycle".into(),
        ));
    }
    Ok(world.into_iter().map(|m| m.to_cols_array()).collect())
}
// Validate declarations before resolving sibling files or constructing typed readers.
fn validate_layout(doc: &gltf::Document) -> EngineResult<()> {
    let over = || {
        EngineError::OutOfCapacity(
            "glTF document exceeds aggregate buffer or geometry limit".into(),
        )
    };
    let total = doc
        .buffers()
        .try_fold(0usize, |sum, b| sum.checked_add(b.length()))
        .ok_or_else(over)?;
    if total > MAX_EMBEDDED_BUFFER_BYTES {
        return Err(over());
    }
    let mut geometry = 0usize;
    for primitive in doc.meshes().flat_map(|m| m.primitives()) {
        let vertices = primitive
            .get(&gltf::Semantic::Positions)
            .map_or(0, |a| a.count());
        let indices = primitive.indices().map_or(vertices, |a| a.count());
        let bytes = vertices
            .checked_mul(std::mem::size_of::<MeshVertex>())
            .and_then(|n| indices.checked_mul(4).and_then(|i| n.checked_add(i)))
            .ok_or_else(over)?;
        geometry = geometry.checked_add(bytes).ok_or_else(over)?;
        if geometry > MAX_DOCUMENT_GEOMETRY_BYTES {
            return Err(over());
        }
    }
    for view in doc.views() {
        if view
            .offset()
            .checked_add(view.length())
            .is_none_or(|end| end > view.buffer().length())
        {
            return Err(EngineError::InvalidArgument(format!(
                "buffer view {} exceeds its buffer",
                view.index()
            )));
        }
    }
    for accessor in doc.accessors() {
        let count = accessor.count();
        let size = accessor.size();
        if count == 0 {
            return Err(EngineError::InvalidArgument("empty glTF accessor".into()));
        }
        if let Some(view) = accessor.view() {
            check_span(view, accessor.offset(), count, size)?;
        }
        if let Some(sparse) = accessor.sparse() {
            let n = sparse.count();
            if n == 0 || n > count {
                return Err(EngineError::InvalidArgument(
                    "invalid sparse accessor count".into(),
                ));
            }
            let indices = sparse.indices();
            check_span(
                indices.view(),
                indices.offset(),
                n,
                indices.index_type().size(),
            )?;
            let values = sparse.values();
            check_span(values.view(), values.offset(), n, size)?;
        }
    }
    for primitive in doc.meshes().flat_map(|mesh| mesh.primitives()) {
        if primitive
            .attributes()
            .any(|(_, attr)| attr.count() > MAX_MESH_VERTICES)
            || primitive
                .indices()
                .is_some_and(|indices| indices.count() > MAX_MESH_INDICES)
        {
            return Err(EngineError::OutOfCapacity(
                "mesh accessor exceeds element limit".into(),
            ));
        }
    }
    for sampler in doc.animations().flat_map(|anim| anim.samplers()) {
        let keys = sampler.input().count();
        if keys > pp_assets::MAX_ANIM_KEYFRAMES {
            return Err(EngineError::OutOfCapacity(
                "animation exceeds keyframe limit".into(),
            ));
        }
    }
    Ok(())
}

fn check_span(
    view: gltf::buffer::View<'_>,
    offset: usize,
    count: usize,
    size: usize,
) -> EngineResult<()> {
    let stride = view.stride().unwrap_or(size);
    let end = count
        .checked_sub(1)
        .and_then(|n| n.checked_mul(stride))
        .and_then(|n| n.checked_add(size))
        .and_then(|n| n.checked_add(offset));
    if stride < size || end.is_none_or(|end| end > view.length()) {
        return Err(EngineError::InvalidArgument(format!(
            "invalid accessor span in view {}",
            view.index()
        )));
    }
    Ok(())
}

fn extract_meshes(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
    logical_name: &str,
) -> EngineResult<(Vec<MeshAssetChunk>, Vec<bool>)> {
    let mut generated = Vec::new();
    let mesh_count = gltf.document.meshes().len();
    let base_stem = logical_stem(logical_name);
    let mut chunks = Vec::new();

    for mesh in gltf.document.meshes() {
        let prim_count = mesh.primitives().len();
        let mesh_base_name = match mesh.name().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => name.to_owned(),
            None if mesh_count > 1 => format!("{base_stem}_{}", mesh.index()),
            None => base_stem.clone(),
        };

        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                return Err(EngineError::InvalidArgument(format!(
                    "glTF '{logical_name}' mesh '{}' primitive {} uses unsupported mode {:?} (expected Triangles)",
                    mesh_base_name,
                    primitive.index(),
                    primitive.mode()
                )));
            }

            let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' mesh '{}' primitive {} is missing POSITION attribute",
                        mesh_base_name,
                        primitive.index()
                    ))
                })?
                .collect();

            if positions.len() > MAX_MESH_VERTICES {
                return Err(EngineError::OutOfCapacity(format!(
                    "glTF '{logical_name}' vertex count {} exceeds maximum {MAX_MESH_VERTICES}",
                    positions.len()
                )));
            }
            for (vi, pos) in positions.iter().enumerate() {
                ensure_finite_slice("POSITION", logical_name, vi, &pos[..])?;
            }

            let vertex_count = positions.len();
            let indices: Vec<u32> = match reader.read_indices() {
                Some(iter) => iter.into_u32().collect(),
                None => (0..vertex_count)
                    .map(|i| {
                        u32::try_from(i).map_err(|_| {
                            EngineError::OutOfCapacity(format!(
                                "glTF '{logical_name}' vertex index overflows u32"
                            ))
                        })
                    })
                    .collect::<EngineResult<Vec<u32>>>()?,
            };

            if indices.len() > MAX_MESH_INDICES {
                return Err(EngineError::OutOfCapacity(format!(
                    "glTF '{logical_name}' index count {} exceeds maximum {MAX_MESH_INDICES}",
                    indices.len()
                )));
            }
            if !indices.len().is_multiple_of(3) {
                return Err(EngineError::InvalidArgument(format!(
                    "glTF '{logical_name}' mesh '{}' primitive {} index count {} is not a multiple of 3",
                    mesh_base_name,
                    primitive.index(),
                    indices.len()
                )));
            }
            for (ii, &idx) in indices.iter().enumerate() {
                if (idx as usize) >= vertex_count {
                    return Err(EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' index[{ii}] = {idx} out of bounds for {vertex_count} vertices"
                    )));
                }
            }

            let normals = match reader.read_normals() {
                Some(iter) => {
                    let raw: Vec<[f32; 3]> = iter.collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' NORMAL count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    let mut out = Vec::with_capacity(vertex_count);
                    for (vi, n) in raw.into_iter().enumerate() {
                        ensure_finite_slice("NORMAL", logical_name, vi, &n[..])?;
                        out.push(normalize_or_fallback(n, [0.0, 1.0, 0.0]));
                    }
                    out
                }
                None => compute_vertex_normals(&positions, &indices),
            };

            let uvs = match reader.read_tex_coords(0) {
                Some(iter) => {
                    let raw: Vec<[f32; 2]> = iter.into_f32().collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' TEXCOORD_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    for (vi, uv) in raw.iter().enumerate() {
                        ensure_finite_slice("TEXCOORD_0", logical_name, vi, &uv[..])?;
                    }
                    raw
                }
                None => vec![[0.0, 0.0]; vertex_count],
            };

            let colors = match reader.read_colors(0) {
                Some(iter) => {
                    let raw: Vec<[f32; 4]> = iter.into_rgba_f32().collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' COLOR_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    for (vi, col) in raw.iter().enumerate() {
                        ensure_finite_slice("COLOR_0", logical_name, vi, &col[..])?;
                    }
                    raw
                }
                None => vec![[1.0, 1.0, 1.0, 1.0]; vertex_count],
            };

            let supplied = reader.read_tangents();
            generated.push(supplied.is_none());
            let tangents = match supplied {
                Some(iter) => {
                    let raw: Vec<[f32; 4]> = iter.collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' TANGENT count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    let mut out = Vec::with_capacity(vertex_count);
                    for (vi, t) in raw.into_iter().enumerate() {
                        ensure_finite_slice("TANGENT", logical_name, vi, &t[..])?;
                        let ortho = orthogonalize_tangent(normals[vi], [t[0], t[1], t[2]]);
                        let w = if t[3] < 0.0 { -1.0 } else { 1.0 };
                        out.push([ortho[0], ortho[1], ortho[2], w]);
                    }
                    out
                }
                None => compute_tangents(&positions, &normals, &uvs, &indices),
            };

            let joints_opt = reader
                .read_joints(0)
                .map(|iter| iter.into_u16().collect::<Vec<[u16; 4]>>());
            let weights_opt = reader
                .read_weights(0)
                .map(|iter| iter.into_f32().collect::<Vec<[f32; 4]>>());

            let skinned = joints_opt.is_some() || weights_opt.is_some();

            let joints = match joints_opt {
                Some(raw) => {
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' JOINTS_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    raw
                }
                None => vec![[0u16; 4]; vertex_count],
            };

            let weights = match weights_opt {
                Some(raw) => {
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' WEIGHTS_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    let mut out = Vec::with_capacity(vertex_count);
                    for (vi, w) in raw.into_iter().enumerate() {
                        out.push(normalize_weights(logical_name, vi, w)?);
                    }
                    out
                }
                None => vec![[0.0f32; 4]; vertex_count],
            };

            let mut vertices = Vec::with_capacity(vertex_count);
            for i in 0..vertex_count {
                vertices.push(MeshVertex {
                    pos: positions[i],
                    normal: normals[i],
                    tangent: tangents[i],
                    uv: uvs[i],
                    color: colors[i],
                    joints: joints[i],
                    weights: weights[i],
                });
            }

            let (bounds_center, bounds_radius) = compute_bounding_sphere(&positions);
            let raw_name = if prim_count > 1 {
                format!("{mesh_base_name}_p{}", primitive.index())
            } else {
                mesh_base_name.clone()
            };
            let name = truncate_utf8(&raw_name, MAX_MESH_NAME_BYTES);
            let material_index = u32::try_from(
                primitive
                    .material()
                    .index()
                    .unwrap_or(gltf.document.materials().len()),
            )
            .map_err(|_| EngineError::OutOfCapacity("material index overflow".into()))?;

            chunks.push(MeshAssetChunk {
                name,
                vertices,
                indices,
                material_index,
                bounds_center,
                bounds_radius,
                skinned,
            });
        }
    }

    if chunks.is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' contains no mesh primitives"
        )));
    }

    Ok((chunks, generated))
}

/// Decodes an 8-bit PNG (RGB, RGBA, Grayscale, GrayscaleAlpha, or Indexed via
/// expansion) into RGBA8 and generates its complete 2x2 box-filter mipmap chain.
pub fn cook_png_bytes(bytes: &[u8], srgb: bool) -> EngineResult<TextureAssetChunk> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|err| EngineError::InvalidArgument(format!("failed to read PNG header: {err}")))?;

    let info = reader.info();
    let width = info.width;
    let height = info.height;
    if width == 0 || height == 0 || width > MAX_TEX_DIMENSION || height > MAX_TEX_DIMENSION {
        return Err(EngineError::InvalidArgument(format!(
            "PNG dimensions {width}x{height} out of valid range 1..={MAX_TEX_DIMENSION}"
        )));
    }

    let out_buf_size = reader.output_buffer_size().ok_or_else(|| {
        EngineError::OutOfCapacity("PNG output buffer size overflows usize".to_owned())
    })?;
    if out_buf_size > MAX_PNG_DECODE_BYTES {
        return Err(EngineError::OutOfCapacity(format!(
            "PNG decoded buffer size {out_buf_size} exceeds maximum {MAX_PNG_DECODE_BYTES}"
        )));
    }

    let mut raw = vec![0u8; out_buf_size];
    let output_info = reader.next_frame(&mut raw).map_err(|err| {
        EngineError::InvalidArgument(format!("failed to decode PNG frame: {err}"))
    })?;

    if output_info.bit_depth != png::BitDepth::Eight {
        return Err(EngineError::InvalidArgument(format!(
            "unsupported PNG bit depth {:?} (expected 8-bit)",
            output_info.bit_depth
        )));
    }

    let data = &raw[..output_info.buffer_size()];
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| EngineError::OutOfCapacity("PNG pixel count overflow".to_owned()))?;
    let rgba_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| EngineError::OutOfCapacity("PNG RGBA8 buffer size overflow".to_owned()))?;

    let rgba = match output_info.color_type {
        png::ColorType::Rgba => {
            if data.len() != rgba_len {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG RGBA payload size mismatch: expected {rgba_len}, got {}",
                    data.len()
                )));
            }
            data.to_vec()
        }
        png::ColorType::Rgb => {
            let expected = pixel_count
                .checked_mul(3)
                .ok_or_else(|| EngineError::OutOfCapacity("PNG RGB size overflow".to_owned()))?;
            if data.len() != expected {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG RGB payload size mismatch: expected {expected}, got {}",
                    data.len()
                )));
            }
            let mut out = Vec::with_capacity(rgba_len);
            for px in data.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if data.len() != pixel_count {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG Grayscale payload size mismatch: expected {pixel_count}, got {}",
                    data.len()
                )));
            }
            let mut out = Vec::with_capacity(rgba_len);
            for &g in data {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let expected = pixel_count.checked_mul(2).ok_or_else(|| {
                EngineError::OutOfCapacity("PNG GrayscaleAlpha size overflow".to_owned())
            })?;
            if data.len() != expected {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG GrayscaleAlpha payload size mismatch: expected {expected}, got {}",
                    data.len()
                )));
            }
            let mut out = Vec::with_capacity(rgba_len);
            for px in data.as_chunks::<2>().0 {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(EngineError::InvalidArgument(
                "PNG indexed color was not expanded to RGB/RGBA".to_owned(),
            ));
        }
    };

    let mips = generate_rgba8_mipmaps(width, height, &rgba)?;
    let format = if srgb {
        TexturePixelFormat::Rgba8UnormSrgb
    } else {
        TexturePixelFormat::Rgba8Unorm
    };

    Ok(TextureAssetChunk {
        width,
        height,
        format,
        mips,
    })
}

fn resolve_in_memory_buffers(gltf: &gltf::Gltf, logical_name: &str) -> EngineResult<Vec<Vec<u8>>> {
    let mut resolved = Vec::with_capacity(gltf.document.buffers().len());
    let mut remaining = MAX_EMBEDDED_BUFFER_BYTES;
    for buffer in gltf.document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => {
                let blob = gltf.blob.as_ref().ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' buffer {} references GLB binary chunk, but no BIN chunk is present",
                        buffer.index()
                    ))
                })?;
                if blob.len() > remaining {
                    return Err(EngineError::OutOfCapacity(format!(
                        "glTF '{logical_name}' BIN chunk exceeds maximum {MAX_EMBEDDED_BUFFER_BYTES} bytes"
                    )));
                }
                blob.clone()
            }
            gltf::buffer::Source::Uri(uri) => {
                decode_data_uri_base64(uri, logical_name, buffer.index(), remaining)?
            }
        };

        if data.len() < buffer.length() {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' buffer {} length {} is smaller than declared {}",
                buffer.index(),
                data.len(),
                buffer.length()
            )));
        }
        remaining = remaining.checked_sub(data.len()).ok_or_else(|| {
            EngineError::OutOfCapacity("aggregate glTF buffer size exceeded".into())
        })?;
        resolved.push(data);
    }
    Ok(resolved)
}

fn decode_data_uri_base64(
    uri: &str,
    logical_name: &str,
    buffer_index: usize,
    limit: usize,
) -> EngineResult<Vec<u8>> {
    let rest = uri.strip_prefix("data:").ok_or_else(|| {
        EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' buffer {buffer_index} uses unsupported external URI '{uri}' (only GLB BIN or embedded data:...;base64,... URIs are allowed)"
        ))
    })?;
    let (_, encoded) = rest.split_once(";base64,").ok_or_else(|| {
        EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' buffer {buffer_index} data URI must use ';base64,' encoding"
        ))
    })?;

    decode_base64_strict(encoded, limit).map_err(|msg| {
        EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' buffer {buffer_index} invalid base64 payload: {msg}"
        ))
    })
}

fn decode_base64_strict(input: &str, limit: usize) -> Result<Vec<u8>, String> {
    let symbols = || {
        input
            .bytes()
            .filter(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    };
    let len = symbols().count();
    if len == 0 {
        return Ok(Vec::new());
    }
    if !len.is_multiple_of(4) {
        return Err(format!("base64 length {} is not a multiple of 4", len));
    }

    let max_out = (len / 4)
        .checked_mul(3)
        .ok_or_else(|| "base64 output size overflow".to_owned())?;
    if max_out > limit {
        return Err(format!(
            "base64 decoded size {max_out} exceeds remaining limit {limit} bytes"
        ));
    }

    let mut out = Vec::new();
    out.try_reserve_exact(max_out)
        .map_err(|_| "base64 allocation failed".to_owned())?;
    let num_chunks = len / 4;
    let mut iter = symbols();
    for ci in 0..num_chunks {
        let mut chunk = [0; 4];
        for byte in &mut chunk {
            *byte = iter.next().ok_or("short base64 group")?;
        }
        let is_last = ci + 1 == num_chunks;
        let pad_count = chunk.iter().rev().take_while(|&&b| b == b'=').count();
        if pad_count > 2 || (pad_count > 0 && !is_last) {
            return Err("invalid base64 padding".to_owned());
        }

        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        let c = if chunk[2] == b'=' {
            0
        } else {
            b64_val(chunk[2])?
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            b64_val(chunk[3])?
        };

        if (chunk[2] == b'=' && chunk[3] != b'=')
            || (pad_count == 2 && b & 15 != 0)
            || (pad_count == 1 && c & 3 != 0)
        {
            return Err("noncanonical base64 padding".into());
        }
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        other => Err(format!("unexpected base64 byte 0x{other:02x}")),
    }
}

fn ensure_finite_slice(
    attr: &str,
    logical_name: &str,
    vertex_idx: usize,
    vals: &[f32],
) -> EngineResult<()> {
    for (c, &v) in vals.iter().enumerate() {
        if !v.is_finite() {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' {attr}[{vertex_idx}][{c}] is not finite: {v}"
            )));
        }
    }
    Ok(())
}

fn normalize_weights(logical_name: &str, vertex_idx: usize, w: [f32; 4]) -> EngineResult<[f32; 4]> {
    let mut sum = 0.0f32;
    for (c, &val) in w.iter().enumerate() {
        if !val.is_finite() || val < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' WEIGHTS_0[{vertex_idx}][{c}] must be finite and >= 0.0, got {val}"
            )));
        }
        sum += val;
    }
    if sum > 1e-8 {
        let inv = 1.0 / sum;
        Ok([w[0] * inv, w[1] * inv, w[2] * inv, w[3] * inv])
    } else {
        Ok([0.0, 0.0, 0.0, 0.0])
    }
}

fn compute_vertex_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![[0.0f32; 3]; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let e1 = sub3(positions[i1], positions[i0]);
        let e2 = sub3(positions[i2], positions[i0]);
        let n = cross3(e1, e2);
        for idx in [i0, i1, i2] {
            acc[idx] = add3(acc[idx], n);
        }
    }
    acc.into_iter()
        .map(|n| normalize_or_fallback(n, [0.0, 1.0, 0.0]))
        .collect()
}

fn compute_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Vec<[f32; 4]> {
    let vcount = positions.len();
    let mut tan1 = vec![[0.0f32; 3]; vcount];
    let mut tan2 = vec![[0.0f32; 3]; vcount];

    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let p0 = positions[i0];
        let p1 = positions[i1];
        let p2 = positions[i2];
        let uv0 = uvs[i0];
        let uv1 = uvs[i1];
        let uv2 = uvs[i2];

        let e1 = sub3(p1, p0);
        let e2 = sub3(p2, p0);
        let du1 = uv1[0] - uv0[0];
        let dv1 = uv1[1] - uv0[1];
        let du2 = uv2[0] - uv0[0];
        let dv2 = uv2[1] - uv0[1];

        let denom = du1 * dv2 - du2 * dv1;
        if denom.abs() <= 1e-8 || !denom.is_finite() {
            continue;
        }
        let r = 1.0 / denom;
        let sdir = [
            (e1[0] * dv2 - e2[0] * dv1) * r,
            (e1[1] * dv2 - e2[1] * dv1) * r,
            (e1[2] * dv2 - e2[2] * dv1) * r,
        ];
        let tdir = [
            (e2[0] * du1 - e1[0] * du2) * r,
            (e2[1] * du1 - e1[1] * du2) * r,
            (e2[2] * du1 - e1[2] * du2) * r,
        ];
        if sdir.iter().chain(&tdir).all(|v| v.is_finite()) {
            for idx in [i0, i1, i2] {
                tan1[idx] = add3(tan1[idx], sdir);
                tan2[idx] = add3(tan2[idx], tdir);
            }
        }
    }

    let mut tangents = Vec::with_capacity(vcount);
    for i in 0..vcount {
        let n = normals[i];
        let t = orthogonalize_tangent(n, tan1[i]);
        let handedness = if dot3(cross3(n, t), tan2[i]) < 0.0 {
            -1.0
        } else {
            1.0
        };
        tangents.push([t[0], t[1], t[2], handedness]);
    }
    tangents
}

fn orthogonalize_tangent(n: [f32; 3], t: [f32; 3]) -> [f32; 3] {
    let ndt = dot3(n, t);
    let ortho = [t[0] - n[0] * ndt, t[1] - n[1] * ndt, t[2] - n[2] * ndt];
    let len_sq = dot3(ortho, ortho);
    if len_sq > 1e-12 && len_sq.is_finite() {
        let inv = 1.0 / len_sq.sqrt();
        [ortho[0] * inv, ortho[1] * inv, ortho[2] * inv]
    } else {
        // Fallback arbitrary tangent guaranteed orthogonal to n.
        let axis = if n[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        normalize_or_fallback(cross3(axis, n), [1.0, 0.0, 0.0])
    }
}

fn compute_bounding_sphere(positions: &[[f32; 3]]) -> ([f32; 3], f32) {
    let Some(&first) = positions.first() else {
        return ([0.0, 0.0, 0.0], 0.0);
    };
    let mut min_p = first;
    let mut max_p = first;
    for &p in positions {
        for c in 0..3 {
            min_p[c] = min_p[c].min(p[c]);
            max_p[c] = max_p[c].max(p[c]);
        }
    }
    let center = [
        (min_p[0] + max_p[0]) * 0.5,
        (min_p[1] + max_p[1]) * 0.5,
        (min_p[2] + max_p[2]) * 0.5,
    ];
    let mut radius_sq = 0.0f32;
    for &p in positions {
        let d = sub3(p, center);
        radius_sq = radius_sq.max(dot3(d, d));
    }
    (center, radius_sq.sqrt())
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize_or_fallback(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if len_sq > 1e-12 && len_sq.is_finite() {
        let inv = 1.0 / len_sq.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

fn logical_stem(logical_name: &str) -> String {
    let file_part = logical_name.rsplit('/').next().unwrap_or(logical_name);
    match file_part.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => file_part.to_owned(),
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn append_input(hash: u64, data: &[u8]) -> u64 {
    use pp_base::hash::fnv1a_64_extend;
    fnv1a_64_extend(
        fnv1a_64_extend(hash, &(data.len() as u64).to_le_bytes()),
        data,
    )
}

fn read_input(path: &Path) -> EngineResult<Vec<u8>> {
    read_input_limit(path, MAX_EMBEDDED_BUFFER_BYTES)
}

fn read_input_limit(path: &Path, limit: usize) -> EngineResult<Vec<u8>> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(EngineError::InvalidArgument("symlink glTF input".into()));
    }
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(EngineError::InvalidArgument(
            "expected regular glTF input".into(),
        ));
    }
    if meta.len() > limit as u64 {
        return Err(EngineError::OutOfCapacity(
            "aggregate glTF input limit exceeded".into(),
        ));
    }
    read_exact_input(file, meta.len())
}

fn read_exact_input(mut reader: impl Read, len: u64) -> EngineResult<Vec<u8>> {
    if len > MAX_EMBEDDED_BUFFER_BYTES as u64 {
        return Err(EngineError::OutOfCapacity(
            "glTF input exceeds 256 MiB".into(),
        ));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(len as usize)
        .map_err(|_| EngineError::OutOfCapacity("glTF input allocation failed".into()))?;
    data.resize(len as usize, 0);
    reader.read_exact(&mut data)?;
    if reader.read(&mut [0])? != 0 {
        return Err(EngineError::Io("glTF input grew during read".into()));
    }
    Ok(data)
}

fn ambiguous_segment(segment: &str) -> bool {
    if segment == "." {
        return false;
    }
    let stem = segment
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    segment.is_empty()
        || segment.ends_with([' ', '.'])
        || matches!(
            stem.as_str(),
            "NUL" | "AUX" | "PRN" | "CON" | "CONIN$" | "CONOUT$"
        )
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2"
                        | "3"
                        | "4"
                        | "5"
                        | "6"
                        | "7"
                        | "8"
                        | "9"
                        | "\u{b9}"
                        | "\u{b2}"
                        | "\u{b3}"
                )
            })
}

fn resolve_sandboxed_child(
    canon_base: &Path,
    uri: &str,
    logical_name: &str,
) -> EngineResult<PathBuf> {
    let decoded = percent_decode_utf8(uri).map_err(|msg| {
        EngineError::InvalidArgument(format!("glTF '{logical_name}' invalid URI '{uri}': {msg}"))
    })?;
    if uri.contains(['?', '#'])
        || decoded.contains(['\\', ':'])
        || decoded.chars().any(char::is_control)
        || decoded.split('/').any(ambiguous_segment)
        || decoded.split('/').all(|s| s == ".")
    {
        return Err(EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' rejects non-relative URI '{uri}'"
        )));
    }
    let rel = Path::new(&decoded);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' rejects escaping URI '{uri}'"
        )));
    }
    let mut candidate = canon_base.to_path_buf();
    for component in rel.components() {
        candidate.push(component.as_os_str());
        if fs::symlink_metadata(&candidate)?.file_type().is_symlink() {
            return Err(EngineError::InvalidArgument(
                "symlink glTF sibling URI".into(),
            ));
        }
    }
    let canon = fs::canonicalize(&candidate).map_err(|err| {
        EngineError::Io(format!(
            "glTF '{logical_name}' missing referenced file '{uri}': {err}"
        ))
    })?;
    if !canon.starts_with(canon_base) {
        return Err(EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' URI '{uri}' escapes source directory"
        )));
    }
    Ok(canon)
}

fn percent_decode_utf8(input: &str) -> Result<String, String> {
    let raw = input.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0_usize;
    while i < raw.len() {
        if raw[i] == b'%' {
            if i + 2 >= raw.len() {
                return Err("truncated percent escape".into());
            }
            let hi = hex_nibble(raw[i + 1])?;
            let lo = hex_nibble(raw[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 after percent decode".into())
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex digit '{b}'")),
    }
}

fn resolve_sandboxed_buffers(
    gltf: &gltf::Gltf,
    canon_base: &Path,
    logical_name: &str,
    digest: &mut u64,
) -> EngineResult<Vec<Vec<u8>>> {
    let mut resolved = Vec::with_capacity(gltf.document.buffers().len());
    let mut remaining = MAX_EMBEDDED_BUFFER_BYTES;
    for buffer in gltf.document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => {
                let blob = gltf.blob.as_ref().ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' buffer {} missing BIN chunk",
                        buffer.index()
                    ))
                })?;
                if blob.len() > remaining {
                    return Err(EngineError::OutOfCapacity(format!(
                        "glTF '{logical_name}' BIN chunk exceeds {MAX_EMBEDDED_BUFFER_BYTES} bytes"
                    )));
                }
                blob.clone()
            }
            gltf::buffer::Source::Uri(uri) if uri.starts_with("data:") => {
                decode_data_uri_base64(uri, logical_name, buffer.index(), remaining)?
            }
            gltf::buffer::Source::Uri(uri) => {
                let file_path = resolve_sandboxed_child(canon_base, uri, logical_name)?;
                let data = read_input_limit(&file_path, remaining)?;
                *digest = append_input(*digest, &data);
                data
            }
        };
        if data.len() < buffer.length() {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' buffer {} length {} < declared {}",
                buffer.index(),
                data.len(),
                buffer.length()
            )));
        }
        remaining = remaining.checked_sub(data.len()).ok_or_else(|| {
            EngineError::OutOfCapacity("aggregate glTF buffer size exceeded".into())
        })?;
        resolved.push(data);
    }
    Ok(resolved)
}

fn extract_png_textures(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
    canon_base: &Path,
    logical_name: &str,
    digest: &mut u64,
) -> EngineResult<Vec<CookedTextureAsset>> {
    let mut srgb_images = HashSet::new();
    let mut linear_images = HashSet::new();
    for mat in gltf.document.materials() {
        if let Some(info) = mat.pbr_metallic_roughness().base_color_texture() {
            srgb_images.insert(info.texture().source().index());
        }
        if let Some(info) = mat.normal_texture() {
            linear_images.insert(info.texture().source().index());
        }
        if let Some(info) = mat.occlusion_texture() {
            linear_images.insert(info.texture().source().index());
        }
        if let Some(info) = mat.pbr_metallic_roughness().metallic_roughness_texture() {
            linear_images.insert(info.texture().source().index());
        }
        if let Some(info) = mat.emissive_texture() {
            srgb_images.insert(info.texture().source().index());
        }
    }

    let mut textures = Vec::new();
    let mut remaining_texture_bytes = MAX_DOCUMENT_TEXTURE_BYTES;
    for image in gltf.document.images() {
        let img_idx = image.index();
        let (bytes, fallback_name) = match image.source() {
            gltf::image::Source::View { view, mime_type } => {
                if mime_type != "image/png" {
                    return Err(EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' image {img_idx} uses unsupported MIME type '{mime_type}' (expected image/png)"
                    )));
                }
                let buf = buffers.get(view.buffer().index()).ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' image {img_idx} references missing buffer"
                    ))
                })?;
                let start = view.offset();
                let end = start.checked_add(view.length()).ok_or_else(|| {
                    EngineError::InvalidArgument("image bufferView offset overflow".into())
                })?;
                let slice = buf.get(start..end).ok_or_else(|| {
                    EngineError::InvalidArgument("image bufferView out of bounds".into())
                })?;
                (slice.to_vec(), format!("image_{img_idx}"))
            }
            gltf::image::Source::Uri { uri, .. } if uri.starts_with("data:") => {
                let b =
                    decode_data_uri_base64(uri, logical_name, img_idx, MAX_EMBEDDED_BUFFER_BYTES)?;
                (b, format!("image_{img_idx}"))
            }
            gltf::image::Source::Uri { uri, .. } => {
                let file_path = resolve_sandboxed_child(canon_base, uri, logical_name)?;
                let b = read_input(&file_path)?;
                *digest = append_input(*digest, &b);
                (b, logical_stem(uri))
            }
        };

        let name = image
            .name()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or(fallback_name);
        let srgb = srgb_images.contains(&img_idx);
        let linear = linear_images.contains(&img_idx) || !srgb;
        for (use_variant, color) in [(linear, false), (srgb, true)] {
            if use_variant {
                // Inspect dimensions before allocating decoded pixels or mip chains. Twice the
                // RGBA8 base byte count bounds a full mip chain even for one-dimensional images.
                let reader = png::Decoder::new(Cursor::new(&bytes))
                    .read_info()
                    .map_err(|e| EngineError::InvalidArgument(format!("invalid PNG: {e}")))?;
                let info = reader.info();
                let budget = (info.width as usize)
                    .checked_mul(info.height as usize)
                    .and_then(|n| n.checked_mul(8))
                    .filter(|&n| n <= remaining_texture_bytes)
                    .ok_or_else(|| {
                        EngineError::OutOfCapacity(
                            "aggregate decoded texture limit exceeded".into(),
                        )
                    })?;
                remaining_texture_bytes -= budget;
                textures.push(CookedTextureAsset {
                    name: truncate_utf8(&name, MAX_MESH_NAME_BYTES),
                    image_index: img_idx,
                    logical_path: texture_output_path(logical_name, img_idx, color),
                    chunk: cook_png_bytes(&bytes, color)?,
                });
            }
        }
    }
    Ok(textures)
}

fn texture_output_path(logical_name: &str, image: usize, srgb: bool) -> String {
    let color = if srgb { "srgb" } else { "linear" };
    format!("{logical_name}.image{image}.{color}.pptex")
}

fn texture_reference(
    logical_name: &str,
    texture: gltf::Texture<'_>,
    tex_coord: u32,
    srgb: bool,
) -> EngineResult<AssetId> {
    if tex_coord != 0 {
        return Err(EngineError::InvalidArgument(
            "material requires unsupported TEXCOORD set (only TEXCOORD_0 is cooked)".into(),
        ));
    }
    Ok(AssetId::from_path(&texture_output_path(
        logical_name,
        texture.source().index(),
        srgb,
    )))
}

fn extract_materials(
    gltf: &gltf::Gltf,
    logical_name: &str,
) -> EngineResult<Vec<MaterialAssetChunk>> {
    let mut materials = Vec::new();
    for mat in gltf.document.materials() {
        let pbr = mat.pbr_metallic_roughness();
        let normal = mat.normal_texture();
        let occlusion = mat.occlusion_texture();
        let material = MaterialAssetChunk {
            base_color_factor: pbr.base_color_factor(),
            metallic_factor: pbr.metallic_factor(),
            roughness_factor: pbr.roughness_factor(),
            emissive_factor: mat.emissive_factor(),
            alpha_mode: match mat.alpha_mode() {
                gltf::material::AlphaMode::Opaque => MaterialAlphaMode::Opaque,
                gltf::material::AlphaMode::Mask => MaterialAlphaMode::Mask,
                gltf::material::AlphaMode::Blend => MaterialAlphaMode::Blend,
            },
            alpha_cutoff: mat.alpha_cutoff().unwrap_or(0.5),
            double_sided: mat.double_sided(),
            normal_scale: normal.as_ref().map_or(1.0, |n| n.scale()),
            occlusion_strength: occlusion.as_ref().map_or(1.0, |o| o.strength()),
            albedo: pbr
                .base_color_texture()
                .map(|t| texture_reference(logical_name, t.texture(), t.tex_coord(), true))
                .transpose()?,
            normal: normal
                .map(|t| texture_reference(logical_name, t.texture(), t.tex_coord(), false))
                .transpose()?,
            metallic_roughness: pbr
                .metallic_roughness_texture()
                .map(|t| texture_reference(logical_name, t.texture(), t.tex_coord(), false))
                .transpose()?,
            occlusion: occlusion
                .map(|t| texture_reference(logical_name, t.texture(), t.tex_coord(), false))
                .transpose()?,
            emissive: mat
                .emissive_texture()
                .map(|t| texture_reference(logical_name, t.texture(), t.tex_coord(), true))
                .transpose()?,
        };
        material.validate()?;
        materials.push(material);
    }
    materials.push(MaterialAssetChunk::default());
    Ok(materials)
}

type NodeJointMap = HashMap<usize, Vec<(usize, u16)>>;

fn extract_skeletons(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
    logical_name: &str,
) -> EngineResult<(Vec<SkeletonAssetChunk>, NodeJointMap)> {
    let mut node_parent: HashMap<usize, usize> = HashMap::new();
    for node in gltf.document.nodes() {
        for child in node.children() {
            node_parent.insert(child.index(), node.index());
        }
    }

    let mut skeletons = Vec::new();
    let mut node_to_joint = NodeJointMap::new();

    for skin in gltf.document.skins() {
        let skin_idx = skin.index();
        let joint_nodes: Vec<gltf::Node<'_>> = skin.joints().collect();
        if joint_nodes.len() > MAX_SKELETON_JOINTS {
            return Err(EngineError::OutOfCapacity(format!(
                "glTF '{logical_name}' skin {skin_idx} has {} joints (> {MAX_SKELETON_JOINTS})",
                joint_nodes.len()
            )));
        }

        let mut local_map: HashMap<usize, u16> = HashMap::with_capacity(joint_nodes.len());
        for (ji, node) in joint_nodes.iter().enumerate() {
            let ji_u16 = u16::try_from(ji)
                .map_err(|_| EngineError::OutOfCapacity("joint index overflow u16".into()))?;
            if local_map.insert(node.index(), ji_u16).is_some() {
                return Err(EngineError::InvalidArgument("duplicate skin joint".into()));
            }
            node_to_joint
                .entry(node.index())
                .or_default()
                .push((skin_idx, ji_u16));
        }

        let reader = skin.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
        let ibms: Vec<[f32; 16]> = match reader.read_inverse_bind_matrices() {
            Some(iter) => iter
                .take(joint_nodes.len())
                .map(|m| {
                    let mut cols = [0.0_f32; 16];
                    for c in 0..4 {
                        cols[c * 4..c * 4 + 4].copy_from_slice(&m[c]);
                    }
                    cols
                })
                .collect(),
            None => vec![
                [
                    1.0, 0.0, 0.0, 0.0, // col 0
                    0.0, 1.0, 0.0, 0.0, // col 1
                    0.0, 0.0, 1.0, 0.0, // col 2
                    0.0, 0.0, 0.0, 1.0, // col 3
                ];
                joint_nodes.len()
            ],
        };
        if ibms.len() < joint_nodes.len() {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' skin {skin_idx} inverseBindMatrices ({}) < joints ({})",
                ibms.len(),
                joint_nodes.len()
            )));
        }

        let mut joints = Vec::with_capacity(joint_nodes.len());
        for (ji, node) in joint_nodes.iter().enumerate() {
            let (t, r, s) = node.transform().decomposed();
            let parent = node_parent
                .get(&node.index())
                .and_then(|pn| local_map.get(pn).copied());
            let name = node
                .name()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("joint_{ji}"));
            joints.push(SkeletonJoint {
                name: truncate_utf8(&name, MAX_MESH_NAME_BYTES),
                parent,
                local_translation: t,
                local_rotation: r,
                local_scale: s,
                inverse_bind_matrix: ibms[ji],
            });
        }

        let skin_name = skin
            .name()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}_skin_{skin_idx}", logical_stem(logical_name)));
        let skeleton = SkeletonAssetChunk {
            name: truncate_utf8(&skin_name, MAX_MESH_NAME_BYTES),
            joints,
        };
        pp_assets::validate_skeleton(&skeleton)?;
        skeletons.push(skeleton);
    }

    Ok((skeletons, node_to_joint))
}

struct ExtractedAnimations {
    clips: Vec<AnimationClipChunk>,
    skins: Vec<usize>,

    unsupported_channels: usize,
}

fn extract_animations(
    gltf: &gltf::Gltf,
    buffers: &[Vec<u8>],
    node_to_joint: &NodeJointMap,
    skeletons: &[SkeletonAssetChunk],
    logical_name: &str,
) -> EngineResult<ExtractedAnimations> {
    let mut skins = Vec::new();
    let mut clips = Vec::new();
    let mut unsupported_channels = 0usize;

    for anim in gltf.document.animations() {
        let mut by_joint: BTreeMap<u16, JointAnimChannel> = BTreeMap::new();

        let mut duration_sec = 0.0_f32;
        let mut target_skin = None;

        for channel in anim.channels() {
            if channel.target().property() == gltf::animation::Property::MorphTargetWeights {
                unsupported_channels += 1;
                continue;
            }
            let interpolation = channel.sampler().interpolation();
            if interpolation == gltf::animation::Interpolation::CubicSpline {
                return Err(EngineError::InvalidArgument(
                    "cubic spline animation not representable by PPAN".into(),
                ));
            }
            let step = interpolation == gltf::animation::Interpolation::Step;
            let target_node = channel.target().node().index();
            let Some(candidates) = node_to_joint.get(&target_node) else {
                unsupported_channels += 1;
                continue;
            };
            let [(skin_idx, joint_idx)] = candidates.as_slice() else {
                return Err(EngineError::InvalidArgument(
                    "animated joint belongs to multiple skin tables".into(),
                ));
            };
            let (skin_idx, joint_idx) = (*skin_idx, *joint_idx);
            if target_skin
                .replace(skin_idx)
                .is_some_and(|prev| prev != skin_idx)
            {
                return Err(EngineError::InvalidArgument(
                    "clip spans incompatible skin joint tables".into(),
                ));
            }
            let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
            let malformed = || {
                EngineError::InvalidArgument(format!(
                    "glTF '{logical_name}' invalid or duplicate TRS track on node {target_node}"
                ))
            };
            let inputs = reader.read_inputs().ok_or_else(malformed)?;
            let times: Vec<f32> = inputs.collect();
            if times.is_empty() || channel.sampler().output().count() != times.len() {
                return Err(malformed());
            }
            if let Some(&last_t) = times.last() {
                duration_sec = duration_sec.max(last_t);
            }

            let entry = by_joint
                .entry(joint_idx)
                .or_insert_with(|| JointAnimChannel {
                    joint_index: joint_idx,
                    interpolation: JointTrackInterpolation::default(),
                    translation_times: Vec::new(),
                    translations: Vec::new(),
                    rotation_times: Vec::new(),
                    rotations: Vec::new(),
                    scale_times: Vec::new(),
                    scales: Vec::new(),
                });

            let modes = &mut entry.interpolation;
            let mode = if step {
                TrackInterpolation::Step
            } else {
                TrackInterpolation::Linear
            };
            use gltf::animation::util::ReadOutputs;
            match reader.read_outputs().ok_or_else(malformed)? {
                ReadOutputs::Translations(iter) if entry.translation_times.is_empty() => {
                    modes.translation = mode;
                    entry.translation_times = times;
                    entry.translations = iter.collect();
                }
                ReadOutputs::Rotations(iter) if entry.rotation_times.is_empty() => {
                    modes.rotation = mode;
                    entry.rotation_times = times;
                    entry.rotations = iter.into_f32().collect();
                }
                ReadOutputs::Scales(iter) if entry.scale_times.is_empty() => {
                    modes.scale = mode;
                    entry.scale_times = times;
                    entry.scales = iter.collect();
                }
                _ => return Err(malformed()),
            }
        }

        if by_joint.is_empty() {
            continue;
        }
        if by_joint.len() > MAX_ANIM_CHANNELS {
            return Err(EngineError::OutOfCapacity(format!(
                "glTF '{logical_name}' animation '{}' has {} channels (> {MAX_ANIM_CHANNELS})",
                anim.name().unwrap_or("unnamed"),
                by_joint.len()
            )));
        }
        let name = anim
            .name()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}_anim_{}", logical_stem(logical_name), anim.index()));
        let clip = AnimationClipChunk {
            name: truncate_utf8(&name, MAX_MESH_NAME_BYTES),
            duration_sec,
            channels: by_joint.into_values().collect(),
        };
        let skin = target_skin
            .ok_or_else(|| EngineError::InvalidArgument("animation without skin".into()))?;
        let rig = skeletons
            .get(skin)
            .ok_or_else(|| EngineError::InvalidArgument("missing animation skin".into()))?;
        crate::validate_clip_binding(rig, &clip)?;
        skins.push(skin);
        clips.push(clip);
    }
    Ok(ExtractedAnimations {
        clips,
        skins,
        unsupported_channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_interior_padding_and_unused_base64_bits() {
        for bad in ["AA=A", "AB==", "AAB=", "AA==AAAA"] {
            assert!(
                decode_base64_strict(bad, MAX_EMBEDDED_BUFFER_BYTES).is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            decode_base64_strict(" AA==\n", MAX_EMBEDDED_BUFFER_BYTES).ok(),
            Some(vec![0])
        );
        assert_eq!(
            decode_base64_strict("AAE=", MAX_EMBEDDED_BUFFER_BYTES).ok(),
            Some(vec![0, 1])
        );
    }

    #[test]
    fn rejects_bad_layout_before_decoding_mesh_data() {
        for (offset, count) in [(0, 0), (1, 3), (0, MAX_MESH_VERTICES + 1), (usize::MAX, 1)] {
            let doc = serde_json::json!({
                "asset":{"version":"2.0"},
                "buffers":[{"uri":"bad.bin","byteLength":36}],
                "bufferViews":[{"buffer":0,"byteLength":36}],
                "accessors":[{"bufferView":0,"byteOffset":offset,"componentType":5126,
                    "count":count,"type":"VEC3","min":[0,0,0],"max":[1,1,1]}],
                "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]
            });
            let err =
                cook_gltf_bytes(doc.to_string().as_bytes(), "test").expect_err("invalid layout");
            assert!(!err.to_string().contains("unsupported external URI"));
        }
    }

    #[test]
    fn ambiguous_paths_are_rejected_before_io() {
        for uri in [
            "",
            ".",
            "a//b",
            "a/%2e%2e/b",
            "%2froot",
            "a%5cb",
            "a%00",
            "c%3ax",
            "a?x",
            "a#b",
            "dir./a",
            "a%20",
            "NUL.png",
            "com1.bin",
        ] {
            assert!(
                matches!(
                    resolve_sandboxed_child(Path::new("missing"), uri, "test"),
                    Err(EngineError::InvalidArgument(_))
                ),
                "{uri}"
            );
        }
        assert_eq!(
            percent_decode_utf8("my%20file.bin").as_deref(),
            Ok("my file.bin")
        );
    }

    #[test]
    fn dependency_hash_frames_input_boundaries() {
        let hash = |a: &[u8], b: &[u8]| append_input(append_input(0, a), b);
        assert_ne!(hash(b"a", b"bc"), hash(b"ab", b"c"));
        assert_ne!(hash(b"a", b"bc"), hash(b"a", b"bd"));
    }

    #[test]
    fn file_budget_rejects_growth_and_truncation() {
        assert_eq!(read_exact_input(&b"abc"[..], 3).ok(), Some(b"abc".to_vec()));
        assert!(read_exact_input(&b"abcd"[..], 3).is_err());
        assert!(read_exact_input(&b"ab"[..], 3).is_err());
        assert!(read_exact_input(&b""[..], u64::MAX).is_err());
    }
    #[test]
    fn node_forest_accumulates_trs_and_matrix_without_decomposition() {
        let json = serde_json::json!({
            "asset":{"version":"2.0"},
            "nodes":[
                {"translation":[1,2,3],"children":[1]},
                {"matrix":[1,0,0,0,0.5,1,0,0,0,0,1,0,2,0,1,1]},
                {"translation":[10,20,30],"rotation":[0,0,0.70710677,0.70710677],"scale":[2,3,-4],"children":[0]},
                {"translation":[250000.0,0.0,0.0]}
            ]
        });
        let gltf = gltf::Gltf::from_slice(json.to_string().as_bytes()).unwrap();
        let world = node_world_transforms(&gltf.document).unwrap();
        let approx = |a: f64, b: f64| (a - b).abs() < 1e-6;
        let expected = [
            0., 2., 0., 0., -3., 1., 0., 0., 0., 0., -4., 0., 4., 26., 14., 1.,
        ];
        assert!(world[1].iter().zip(expected).all(|(&a, b)| approx(a, b)));
        assert!(
            world[0][12..15]
                .iter()
                .zip([4., 22., 18.])
                .all(|(&a, b)| approx(a, b))
        );
        assert_eq!(world[3][12], 250000.);
    }

    #[test]
    fn node_forest_rejects_bad_hierarchy_nonaffine_and_overflow() {
        let invalid = |nodes: serde_json::Value| {
            let json = serde_json::json!({"asset":{"version":"2.0"},"nodes":nodes});
            gltf::Gltf::from_slice(json.to_string().as_bytes())
                .map_err(|_| EngineError::InvalidArgument("invalid glTF fixture".into()))
                .and_then(|doc| node_world_transforms(&doc.document))
                .is_err()
        };
        assert!(invalid(
            serde_json::json!([{"children":[1]},{"children":[0]}])
        ));
        assert!(invalid(
            serde_json::json!([{"children":[2]},{"children":[2]},{}])
        ));
        assert!(invalid(serde_json::json!([{"children":[1,1]},{}])));
        assert!(invalid(
            serde_json::json!([{"matrix":[1,0,0,1,0,1,0,0,0,0,1,0,0,0,0,1]}])
        ));
        assert!(invalid(serde_json::json!([{"rotation":[0,0,0,0]}])));
        let mut nodes = Vec::new();
        for i in 0..12 {
            let mut n = serde_json::json!({"scale":[1e38,1e38,1e38]});
            if i < 11 {
                n["children"] = serde_json::json!([i + 1]);
            }
            nodes.push(n);
        }
        assert!(invalid(serde_json::Value::Array(nodes)));
    }

    #[test]
    fn compact_static_grid_keeps_original_generated_lod_geometry_bits() {
        use pp_assets::encode_mesh;
        let mut bin = Vec::new();
        let mut positions = Vec::new();
        for z in 0..9 {
            for x in 0..9 {
                positions.push([x as f32, 0.0, z as f32]);
                positions.push([4.25, 0.0, 3.75]); // unused interior ordinal
            }
        }
        for p in &positions {
            for f in p {
                bin.extend(f.to_le_bytes());
            }
        }
        let offset = bin.len();
        let mut indices = Vec::new();
        for z in 0..8u32 {
            for x in 0..8u32 {
                let a = (z * 9 + x) * 2;
                indices.extend([a, a + 18, a + 20, a, a + 20, a + 2]);
            }
        }
        for i in &indices {
            bin.extend(i.to_le_bytes());
        }
        let doc = serde_json::json!({
            "asset":{"version":"2.0"},"buffers":[{"uri":"grid.bin","byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteLength":offset},{"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}],
            "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":positions.len(),"min":[0,0,0],"max":[8,0,8]},
            {"bufferView":1,"componentType":5125,"type":"SCALAR","count":indices.len()}],
            "meshes":[{"name":"Grid","primitives":[{"attributes":{"POSITION":0},"indices":1}]}]
        });
        let json = serde_json::to_vec(&doc).unwrap();
        let parsed = gltf::Gltf::from_slice(&json).unwrap();
        // Original source extraction plus original LOD builder, with no
        // compaction, is the exact independent pre-change output oracle.
        let (old, generated) =
            extract_meshes(&parsed, std::slice::from_ref(&bin), "grid.gltf").unwrap();
        let (info, old_levels) = crate::lod::MeshBuildInfo::build(&old[0], generated[0]).unwrap();
        assert!(old_levels.len() > 1);
        let root =
            std::env::temp_dir().join(format!("pp-cook-compaction-grid-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("grid.gltf"), json).unwrap();
        fs::write(root.join("grid.bin"), bin).unwrap();
        let result = cook_gltf_file(&root.join("grid.gltf")).unwrap();
        assert_eq!(result.mesh_info[0], info);
        assert_eq!(old[0].vertices.len(), 162);
        assert_eq!(result.meshes[0].vertices.len(), 81);
        let old_bytes = encode_mesh(&old[0]).unwrap();
        let new_bytes = encode_mesh(&result.meshes[0]).unwrap();
        let stride = pp_assets::mesh_codec::MESH_VERTEX_STRIDE;
        let header = pp_assets::mesh_codec::MESH_HEADER_SIZE + old[0].name.len();
        for (&a, &b) in old[0].indices.iter().zip(&result.meshes[0].indices) {
            let a = header + a as usize * stride;
            let b = header + b as usize * stride;
            assert_eq!(&old_bytes[a..a + stride], &new_bytes[b..b + stride]);
        }
        assert_eq!(&old_bytes[..36], &new_bytes[..36]);
        assert_eq!(result.mesh_lods[0].len(), old_levels.len());
        for (before, after) in old_levels.iter().zip(&result.mesh_lods[0]) {
            assert_eq!(encode_mesh(before).unwrap(), encode_mesh(after).unwrap());
        }
        println!(
            "generated grid: base162→81 vertices, {} corners bit exact, LOD triangle counts {:?}, all {} lower level full payloads identical",
            indices.len(),
            info.triangles_per_level,
            old_levels.len()
        );
        // Remove only the two known test-owned generated files (no recursion).
        fs::remove_file(root.join("grid.gltf")).unwrap();
        fs::remove_file(root.join("grid.bin")).unwrap();
        fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn compact_static_vertices_keep_seams_signed_bits_and_metadata() {
        let v = |pos, uv| MeshVertex {
            pos,
            uv,
            ..MeshVertex::default()
        };
        let original = MeshAssetChunk {
            name: "seams".into(),
            vertices: vec![
                v([-1.0, 0.0, -1.0], [-0.0, 0.0]),
                v([0.0, 0.0, 0.0], [0.25, 0.25]),
                v([1.0, 0.0, -1.0], [1.0, 0.0]),
                v([-1.0, 0.0, -1.0], [0.5, -0.0]), // coincident but different UV
                v([1.0, 0.0, 1.0], [1.0, 1.0]),
            ],
            indices: vec![3, 4, 2, 0, 2, 4],
            material_index: 7,
            bounds_center: [0.0, -0.0, 0.0],
            bounds_radius: 2.0,
            skinned: false,
        };
        let mut compact = original.clone();
        compact_unused_vertices(&mut compact).unwrap();
        assert_eq!(compact.indices, [2, 3, 1, 0, 1, 3]);
        assert_eq!(compact.vertices.len(), 4);
        assert_eq!(compact.vertices[0].uv[0].to_bits(), (-0.0f32).to_bits());
        assert_eq!(compact.vertices[2].uv[1].to_bits(), (-0.0f32).to_bits());
        assert_eq!(compact.bounds_center[1].to_bits(), (-0.0f32).to_bits());
        assert_eq!(compact.material_index, 7);
        let encoded = pp_assets::encode_mesh(&compact).unwrap();
        compact_unused_vertices(&mut compact).unwrap();
        assert_eq!(pp_assets::encode_mesh(&compact).unwrap(), encoded);
        for mode in 0..4 {
            let mut skip = original.clone();
            match mode {
                0 => skip.vertices[1].pos[0] = 10.0,
                1 => skip.vertices[1].color[3] = 0.5,
                2 => skip.skinned = true,
                _ => skip.indices.clear(),
            }
            let before = pp_assets::encode_mesh(&skip).unwrap();
            compact_unused_vertices(&mut skip).unwrap();
            assert_eq!(pp_assets::encode_mesh(&skip).unwrap(), before);
        }
    }
}
