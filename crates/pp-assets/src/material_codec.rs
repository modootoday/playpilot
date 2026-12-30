//! Versioned little-endian material and scene asset binding chunks.
//! Both formats end with a FNV-1a 32-bit checksum of all preceding bytes.
use std::collections::{BTreeMap, BTreeSet};

use pp_base::{EngineError, EngineResult, fnv1a_32};

use crate::{
    AssetId, AssetKind, PakReader, TexturePixelFormat, decode_animation_with_interpolation,
    decode_mesh, decode_skeleton, decode_texture,
};

pub const MATERIAL_MAGIC: [u8; 4] = *b"PPMT";
pub const BINDINGS_MAGIC: [u8; 4] = *b"PPSB";
pub const MATERIAL_VERSION: u32 = 1;
pub const LEGACY_BINDINGS_VERSION: u32 = 1;
pub const BINDINGS_VERSION: u32 = 2;
pub const MAX_ASSET_BINDINGS: usize = 65_536;
pub const MAX_LOD_LEVELS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum MaterialAlphaMode {
    #[default]
    Opaque = 0,
    Mask = 1,
    Blend = 2,
}

/// PBR factors and texture references. Metallic/roughness uses glTF G/B channels;
/// occlusion is an independent R-channel reference (may share the same image).
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialAssetChunk {
    pub base_color_factor: [f32; 4],
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub emissive_factor: [f32; 3],
    pub alpha_mode: MaterialAlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub albedo: Option<AssetId>,
    pub normal: Option<AssetId>,
    pub metallic_roughness: Option<AssetId>,
    pub occlusion: Option<AssetId>,
    pub emissive: Option<AssetId>,
}

impl Default for MaterialAssetChunk {
    fn default() -> Self {
        Self {
            base_color_factor: [1.0; 4],
            metallic_factor: 1.0,
            roughness_factor: 1.0,
            emissive_factor: [0.0; 3],
            alpha_mode: MaterialAlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            albedo: None,
            normal: None,
            metallic_roughness: None,
            occlusion: None,
            emissive: None,
        }
    }
}

impl MaterialAssetChunk {
    pub fn validate(&self) -> EngineResult<()> {
        let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        if !self.base_color_factor.into_iter().all(unit)
            || !self.emissive_factor.into_iter().all(unit)
            || !unit(self.metallic_factor)
            || !unit(self.roughness_factor)
            || !self.alpha_cutoff.is_finite()
            || self.alpha_cutoff < 0.0
            || !self.normal_scale.is_finite()
            || !unit(self.occlusion_strength)
            || [
                self.albedo,
                self.normal,
                self.metallic_roughness,
                self.occlusion,
                self.emissive,
            ]
            .into_iter()
            .flatten()
            .any(|id| id.0 == 0)
        {
            return Err(EngineError::InvalidArgument(
                "invalid material factor".into(),
            ));
        }
        Ok(())
    }

    /// Verify texture kinds and payload checksums in the associated pack.
    pub fn verify_references(&self, pak: &PakReader) -> EngineResult<()> {
        self.verify_with_cache(pak, &mut BTreeMap::new())
    }

    fn verify_with_cache(
        &self,
        pak: &PakReader,
        cache: &mut BTreeMap<AssetId, TexturePixelFormat>,
    ) -> EngineResult<()> {
        self.validate()?;
        for (id, expected_format) in [
            (self.albedo, TexturePixelFormat::Rgba8UnormSrgb),
            (self.emissive, TexturePixelFormat::Rgba8UnormSrgb),
            (self.normal, TexturePixelFormat::Rgba8Unorm),
            (self.metallic_roughness, TexturePixelFormat::Rgba8Unorm),
            (self.occlusion, TexturePixelFormat::Rgba8Unorm),
        ] {
            if let Some(id) = id {
                let format = if let Some(&format) = cache.get(&id) {
                    format
                } else {
                    let format = decode_texture(verify_ref(pak, id, AssetKind::Texture)?)?.format;
                    cache.insert(id, format);
                    format
                };
                if format != expected_format {
                    return Err(EngineError::CorruptData(format!(
                        "incorrect texture color encoding for {id}"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshAssetBinding {
    pub mesh: AssetId,
    pub material: AssetId,
    /// Additional mesh levels, ordered from higher to lower detail.
    pub lods: Vec<AssetId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneNodeBinding {
    /// Original glTF node index.
    pub node_index: u32,
    pub meshes: Vec<AssetId>,
    pub skeleton: Option<AssetId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimationAssetBinding {
    pub clip: AssetId,
    pub skeleton: AssetId,
}

/// Game-agnostic asset links for one cooked source. Runtime instantiation is a separate consumer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SceneAssetBindings {
    pub meshes: Vec<MeshAssetBinding>,
    pub nodes: Vec<SceneNodeBinding>,
    pub skeletons: Vec<AssetId>,
    pub animations: Vec<AnimationAssetBinding>,
}

/// Column-major affine source-scene world matrix (parent * local), with
/// double-precision world coordinates. Translation is at indices 12..=14.
/// No decomposition is performed: nonuniform/negative scale and shear survive.
pub type NodeWorldTransform = [f64; 16];

/// Transform-bearing view of a mesh node. None explicitly means legacy PPSB
/// v1 did not store a transform; it is not evidence of an identity transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneNodeInstance<'a> {
    pub binding: &'a SceneNodeBinding,
    pub world_transform: Option<&'a NodeWorldTransform>,
}

/// PPSB v1/v2 decoded data with explicit transform availability.
/// The legacy binding struct remains unchanged for existing consumers.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneAssetBindingsWithTransforms {
    pub bindings: SceneAssetBindings,
    pub node_world_transforms: Option<BTreeMap<u32, NodeWorldTransform>>,
}

impl SceneAssetBindingsWithTransforms {
    pub fn node_world_transform(&self, node_index: u32) -> Option<&NodeWorldTransform> {
        self.node_world_transforms.as_ref()?.get(&node_index)
    }
    pub fn node_instances(&self) -> impl Iterator<Item = SceneNodeInstance<'_>> {
        self.bindings.nodes.iter().map(|binding| SceneNodeInstance {
            binding,
            world_transform: self.node_world_transform(binding.node_index),
        })
    }
}

/// Reject nonfinite or projective transforms. Singular affine matrices (zero
/// scale) are representable; consumers requiring an inverse must validate it.
pub fn validate_node_world_transform(matrix: &NodeWorldTransform) -> EngineResult<()> {
    if !matrix.iter().all(|v| v.is_finite())
        || matrix[3] != 0.0
        || matrix[7] != 0.0
        || matrix[11] != 0.0
        || matrix[15] != 1.0
    {
        return Err(EngineError::InvalidArgument(
            "invalid affine node world transform".into(),
        ));
    }
    Ok(())
}

impl SceneAssetBindings {
    pub fn validate(&self) -> EngineResult<()> {
        if [
            self.meshes.len(),
            self.nodes.len(),
            self.skeletons.len(),
            self.animations.len(),
        ]
        .into_iter()
        .any(|n| n > MAX_ASSET_BINDINGS)
            || self
                .nodes
                .iter()
                .try_fold(0usize, |sum, n| sum.checked_add(n.meshes.len()))
                .is_none_or(|sum| sum > MAX_ASSET_BINDINGS)
        {
            return Err(invalid_binding());
        }
        let mesh_ids: BTreeSet<_> = self.meshes.iter().map(|m| m.mesh).collect();
        let skeleton_ids: BTreeSet<_> = self.skeletons.iter().copied().collect();
        let mut all_meshes = mesh_ids.clone();
        let mut nodes = BTreeSet::new();
        let mut clips = BTreeSet::new();
        if mesh_ids.len() != self.meshes.len()
            || skeleton_ids.len() != self.skeletons.len()
            || mesh_ids.contains(&AssetId(0))
            || skeleton_ids.contains(&AssetId(0))
        {
            return Err(invalid_binding());
        }
        for mesh in &self.meshes {
            if mesh.material.0 == 0
                || mesh.lods.contains(&AssetId(0))
                || mesh.lods.len() > MAX_LOD_LEVELS
                || mesh.lods.iter().any(|id| !all_meshes.insert(*id))
            {
                return Err(invalid_binding());
            }
        }
        for node in &self.nodes {
            if !nodes.insert(node.node_index)
                || node.meshes.len() > MAX_ASSET_BINDINGS
                || node.meshes.iter().any(|id| !mesh_ids.contains(id))
                || node.skeleton.is_some_and(|id| !skeleton_ids.contains(&id))
            {
                return Err(invalid_binding());
            }
        }
        for anim in &self.animations {
            if anim.clip.0 == 0
                || !clips.insert(anim.clip)
                || !skeleton_ids.contains(&anim.skeleton)
            {
                return Err(invalid_binding());
            }
        }
        Ok(())
    }

    pub fn verify_references(&self, pak: &PakReader) -> EngineResult<()> {
        self.validate()?;
        // Retain only lightweight summaries after decoding each referenced asset once.
        let mut mesh_joint_counts = BTreeMap::new();
        let mut materials = BTreeSet::new();
        let mut textures = BTreeMap::new();
        let required_joints = |mesh: &crate::MeshAssetChunk| {
            mesh.vertices
                .iter()
                .flat_map(|v| v.joints.into_iter().zip(v.weights))
                .filter(|&(_, w)| w > 0.0)
                .map(|(j, _)| usize::from(j) + 1)
                .max()
                .unwrap_or(0)
        };
        for mesh in &self.meshes {
            let base = decode_mesh(verify_ref(pak, mesh.mesh, AssetKind::Mesh)?)?;
            if materials.insert(mesh.material) {
                decode_material(verify_ref(pak, mesh.material, AssetKind::Material)?)?
                    .verify_with_cache(pak, &mut textures)?;
            }
            let mut previous_indices = base.indices.len();
            let mut joint_count = required_joints(&base);
            for &lod in &mesh.lods {
                let lod = decode_mesh(verify_ref(pak, lod, AssetKind::Mesh)?)?;
                if lod.material_index != base.material_index
                    || lod.skinned != base.skinned
                    || lod.indices.len() >= previous_indices
                {
                    return Err(EngineError::CorruptData(
                        "inconsistent mesh LOD chain".into(),
                    ));
                }
                previous_indices = lod.indices.len();
                joint_count = joint_count.max(required_joints(&lod));
            }
            mesh_joint_counts.insert(mesh.mesh, base.skinned.then_some(joint_count));
        }
        let mut skeleton_counts = BTreeMap::new();
        for &id in &self.skeletons {
            let rig = decode_skeleton(verify_ref(pak, id, AssetKind::Skeleton)?)?;
            skeleton_counts.insert(id, rig.joints.len());
        }
        for anim in &self.animations {
            let clip = decode_animation_with_interpolation(verify_ref(
                pak,
                anim.clip,
                AssetKind::Animation,
            )?)?
            .clip;
            let count = skeleton_counts[&anim.skeleton];
            if clip
                .channels
                .iter()
                .any(|c| usize::from(c.joint_index) >= count)
            {
                return Err(EngineError::CorruptData(
                    "clip targets missing skeleton joint".into(),
                ));
            }
        }
        for node in &self.nodes {
            let joint_count = node.skeleton.map(|id| skeleton_counts[&id]);
            for &id in &node.meshes {
                if let Some(required) = mesh_joint_counts[&id]
                    && joint_count.is_none_or(|count| count < required)
                {
                    return Err(EngineError::CorruptData(
                        "skinned node has missing or incompatible skeleton".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn invalid_binding() -> EngineError {
    EngineError::InvalidArgument("invalid scene asset binding".into())
}

fn verify_ref(pak: &PakReader, id: AssetId, kind: AssetKind) -> EngineResult<&[u8]> {
    let entry = pak
        .entry(id)
        .ok_or_else(|| EngineError::CorruptData(format!("missing asset reference {id}")))?;
    if entry.kind != kind {
        return Err(EngineError::CorruptData(format!(
            "wrong asset kind for {id}: expected {kind}"
        )));
    }
    pak.read_bytes(id)
}

fn begin(magic: [u8; 4], version: u32) -> Vec<u8> {
    let mut out = magic.to_vec();
    out.extend(version.to_le_bytes());
    out
}

fn finish(mut out: Vec<u8>) -> Vec<u8> {
    out.extend(fnv1a_32(&out).to_le_bytes());
    out
}

fn put_id(out: &mut Vec<u8>, id: AssetId) {
    out.extend(id.to_le_bytes());
}
fn put_option(out: &mut Vec<u8>, id: Option<AssetId>) {
    out.push(u8::from(id.is_some()));
    if let Some(id) = id {
        put_id(out, id);
    }
}
fn put_count(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u32).to_le_bytes());
}

struct Decoder<'a>(&'a [u8]);
impl<'a> Decoder<'a> {
    fn new(bytes: &'a [u8], magic: [u8; 4], version: u32) -> EngineResult<Self> {
        if bytes.len() < 12 || bytes[..4] != magic || bytes[4..8] != version.to_le_bytes() {
            return Err(corrupt());
        }
        let (data, sum) = bytes.split_at(bytes.len() - 4);
        if sum != fnv1a_32(data).to_le_bytes() {
            return Err(corrupt());
        }
        Ok(Self(&data[8..]))
    }
    fn take<const N: usize>(&mut self) -> EngineResult<[u8; N]> {
        let (value, rest) = self.0.split_at_checked(N).ok_or_else(corrupt)?;
        self.0 = rest;
        value.try_into().map_err(|_| corrupt())
    }
    fn u32(&mut self) -> EngineResult<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn f64(&mut self) -> EngineResult<f64> {
        Ok(f64::from_le_bytes(self.take()?))
    }
    fn f32(&mut self) -> EngineResult<f32> {
        Ok(f32::from_le_bytes(self.take()?))
    }
    fn id(&mut self) -> EngineResult<AssetId> {
        Ok(AssetId::from_le_bytes(self.take()?))
    }
    fn flag(&mut self) -> EngineResult<bool> {
        match self.take::<1>()?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(corrupt()),
        }
    }
    fn optional(&mut self) -> EngineResult<Option<AssetId>> {
        if self.flag()? {
            Ok(Some(self.id()?))
        } else {
            Ok(None)
        }
    }
    fn count(&mut self, max: usize, minimum_bytes: usize) -> EngineResult<usize> {
        let n = self.u32()? as usize;
        if n > max || n > self.0.len() / minimum_bytes {
            return Err(corrupt());
        }
        Ok(n)
    }
    fn ids(&mut self, max: usize) -> EngineResult<Vec<AssetId>> {
        let n = self.count(max, 16)?;
        (0..n).map(|_| self.id()).collect()
    }
    fn done(self) -> EngineResult<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(corrupt())
        }
    }
}

fn corrupt() -> EngineError {
    EngineError::CorruptData("invalid material or scene binding chunk".into())
}

pub fn encode_material(material: &MaterialAssetChunk) -> EngineResult<Vec<u8>> {
    material.validate()?;
    let mut out = begin(MATERIAL_MAGIC, MATERIAL_VERSION);
    for v in material
        .base_color_factor
        .into_iter()
        .chain([material.metallic_factor, material.roughness_factor])
        .chain(material.emissive_factor)
        .chain([
            material.alpha_cutoff,
            material.normal_scale,
            material.occlusion_strength,
        ])
    {
        out.extend(v.to_le_bytes());
    }
    out.push(material.alpha_mode as u8);
    out.push(u8::from(material.double_sided));
    for id in [
        material.albedo,
        material.normal,
        material.metallic_roughness,
        material.occlusion,
        material.emissive,
    ] {
        put_option(&mut out, id);
    }
    Ok(finish(out))
}

pub fn decode_material(bytes: &[u8]) -> EngineResult<MaterialAssetChunk> {
    let mut d = Decoder::new(bytes, MATERIAL_MAGIC, MATERIAL_VERSION)?;
    let material = MaterialAssetChunk {
        base_color_factor: [d.f32()?, d.f32()?, d.f32()?, d.f32()?],
        metallic_factor: d.f32()?,
        roughness_factor: d.f32()?,
        emissive_factor: [d.f32()?, d.f32()?, d.f32()?],
        alpha_cutoff: d.f32()?,
        normal_scale: d.f32()?,
        occlusion_strength: d.f32()?,
        alpha_mode: match d.take::<1>()?[0] {
            0 => MaterialAlphaMode::Opaque,
            1 => MaterialAlphaMode::Mask,
            2 => MaterialAlphaMode::Blend,
            _ => return Err(corrupt()),
        },
        double_sided: d.flag()?,
        albedo: d.optional()?,
        normal: d.optional()?,
        metallic_roughness: d.optional()?,
        occlusion: d.optional()?,
        emissive: d.optional()?,
    };
    d.done()?;
    material.validate().map_err(|_| corrupt())?;
    Ok(material)
}

/// Legacy writer: emits PPSB v1 without transforms for existing callers.
pub fn encode_scene_bindings(bindings: &SceneAssetBindings) -> EngineResult<Vec<u8>> {
    encode_bindings(bindings, None)
}

/// Canonical PPSB v2 writer: requires one finite affine matrix per mesh node.
/// The matrix is written inline directly after that node's mesh ID list.
pub fn encode_scene_bindings_with_transforms(
    bindings: &SceneAssetBindings,
    transforms: &BTreeMap<u32, NodeWorldTransform>,
) -> EngineResult<Vec<u8>> {
    encode_bindings(bindings, Some(transforms))
}

fn encode_bindings(
    bindings: &SceneAssetBindings,
    transforms: Option<&BTreeMap<u32, NodeWorldTransform>>,
) -> EngineResult<Vec<u8>> {
    bindings.validate()?;
    if let Some(transforms) = transforms {
        if transforms.len() != bindings.nodes.len() {
            return Err(invalid_binding());
        }
        for node in &bindings.nodes {
            validate_node_world_transform(
                transforms
                    .get(&node.node_index)
                    .ok_or_else(invalid_binding)?,
            )?;
        }
    }
    let mut out = begin(
        BINDINGS_MAGIC,
        if transforms.is_some() {
            BINDINGS_VERSION
        } else {
            LEGACY_BINDINGS_VERSION
        },
    );
    put_count(&mut out, bindings.meshes.len());
    for m in &bindings.meshes {
        put_id(&mut out, m.mesh);
        put_id(&mut out, m.material);
        put_count(&mut out, m.lods.len());
        for &id in &m.lods {
            put_id(&mut out, id);
        }
    }
    put_count(&mut out, bindings.nodes.len());
    for n in &bindings.nodes {
        out.extend(n.node_index.to_le_bytes());
        put_option(&mut out, n.skeleton);
        put_count(&mut out, n.meshes.len());
        for &id in &n.meshes {
            put_id(&mut out, id);
        }
        if let Some(transforms) = transforms {
            for value in transforms[&n.node_index] {
                out.extend(value.to_le_bytes());
            }
        }
    }
    put_count(&mut out, bindings.skeletons.len());
    for &id in &bindings.skeletons {
        put_id(&mut out, id);
    }
    put_count(&mut out, bindings.animations.len());
    for a in &bindings.animations {
        put_id(&mut out, a.clip);
        put_id(&mut out, a.skeleton);
    }
    Ok(finish(out))
}

/// Legacy projection: accepts either PPSB version and validates all stored
/// transforms before returning the original mesh/node/rig/clip binding shape.
/// Call decode_scene_bindings_with_transforms to consume the node matrices.
pub fn decode_scene_bindings(bytes: &[u8]) -> EngineResult<SceneAssetBindings> {
    Ok(decode_scene_bindings_with_transforms(bytes)?.bindings)
}

pub fn decode_scene_bindings_with_transforms(
    bytes: &[u8],
) -> EngineResult<SceneAssetBindingsWithTransforms> {
    let version = u32::from_le_bytes(
        bytes
            .get(4..8)
            .ok_or_else(corrupt)?
            .try_into()
            .map_err(|_| corrupt())?,
    );
    if !matches!(version, LEGACY_BINDINGS_VERSION | BINDINGS_VERSION) {
        return Err(corrupt());
    }
    let mut d = Decoder::new(bytes, BINDINGS_MAGIC, version)?;
    let mut transforms = (version == BINDINGS_VERSION).then(BTreeMap::new);
    let nm = d.count(MAX_ASSET_BINDINGS, 36)?;
    let meshes = (0..nm)
        .map(|_| {
            Ok(MeshAssetBinding {
                mesh: d.id()?,
                material: d.id()?,
                lods: d.ids(MAX_LOD_LEVELS)?,
            })
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let nn = d.count(
        MAX_ASSET_BINDINGS,
        if transforms.is_some() { 9 + 16 * 8 } else { 9 },
    )?;
    let nodes = (0..nn)
        .map(|_| {
            let node = SceneNodeBinding {
                node_index: d.u32()?,
                skeleton: d.optional()?,
                meshes: d.ids(MAX_ASSET_BINDINGS)?,
            };
            if let Some(world) = &mut transforms {
                let mut matrix = [0.0; 16];
                for value in &mut matrix {
                    *value = d.f64()?;
                }
                validate_node_world_transform(&matrix).map_err(|_| corrupt())?;
                if world.insert(node.node_index, matrix).is_some() {
                    return Err(corrupt());
                }
            }
            Ok(node)
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let skeletons = d.ids(MAX_ASSET_BINDINGS)?;
    let na = d.count(MAX_ASSET_BINDINGS, 32)?;
    let animations = (0..na)
        .map(|_| {
            Ok(AnimationAssetBinding {
                clip: d.id()?,
                skeleton: d.id()?,
            })
        })
        .collect::<EngineResult<Vec<_>>>()?;
    d.done()?;
    let result = SceneAssetBindings {
        meshes,
        nodes,
        skeletons,
        animations,
    };
    result.validate().map_err(|_| corrupt())?;
    Ok(SceneAssetBindingsWithTransforms {
        bindings: result,
        node_world_transforms: transforms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PakWriter, TextureAssetChunk, encode_texture};
    use std::sync::Arc;

    fn rehash(bytes: &mut [u8]) {
        let n = bytes.len() - 4;
        let hash = fnv1a_32(&bytes[..n]);
        bytes[n..].copy_from_slice(&hash.to_le_bytes());
    }

    #[test]
    fn material_round_trips_all_alpha_modes_and_rejects_corruption() {
        for alpha_mode in [
            MaterialAlphaMode::Opaque,
            MaterialAlphaMode::Mask,
            MaterialAlphaMode::Blend,
        ] {
            let value = MaterialAssetChunk {
                alpha_mode,
                albedo: Some(AssetId(1)),
                normal: Some(AssetId(2)),
                double_sided: true,
                ..Default::default()
            };
            let bytes = encode_material(&value).unwrap();
            assert_eq!(decode_material(&bytes).unwrap(), value);
            for end in 0..bytes.len() {
                assert!(decode_material(&bytes[..end]).is_err());
            }
            let mut corrupt_bytes = bytes.clone();
            corrupt_bytes[10] ^= 1;
            assert!(decode_material(&corrupt_bytes).is_err());
            let mut invalid = bytes.clone();
            invalid[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
            rehash(&mut invalid);
            assert!(decode_material(&invalid).is_err());
            let mut invalid = bytes.clone();
            invalid[56] = 3;
            rehash(&mut invalid);
            assert!(decode_material(&invalid).is_err());
            let mut invalid = bytes.clone();
            invalid[4..8].copy_from_slice(&2u32.to_le_bytes());
            rehash(&mut invalid);
            assert!(decode_material(&invalid).is_err());
        }
        assert!(
            encode_material(&MaterialAssetChunk {
                albedo: Some(AssetId(0)),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn binding_codec_rejects_bad_counts_references_and_checksum() {
        let mut bindings = SceneAssetBindings {
            meshes: vec![MeshAssetBinding {
                mesh: AssetId(1),
                material: AssetId(2),
                lods: vec![AssetId(3)],
            }],
            nodes: vec![SceneNodeBinding {
                node_index: 0,
                meshes: vec![AssetId(1)],
                skeleton: Some(AssetId(4)),
            }],
            skeletons: vec![AssetId(4)],
            animations: vec![AnimationAssetBinding {
                clip: AssetId(5),
                skeleton: AssetId(4),
            }],
        };
        let bytes = encode_scene_bindings(&bindings).unwrap();
        assert_eq!(decode_scene_bindings(&bytes).unwrap(), bindings);
        for end in 0..bytes.len() {
            assert!(decode_scene_bindings(&bytes[..end]).is_err());
        }
        let mut invalid = bytes.clone();
        invalid[8] ^= 1;
        assert!(decode_scene_bindings(&invalid).is_err());
        let mut invalid = bytes.clone();
        invalid[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        rehash(&mut invalid);
        assert!(decode_scene_bindings(&invalid).is_err());
        let mut invalid = bytes.clone();
        invalid[12..28].fill(0);
        rehash(&mut invalid);
        assert!(decode_scene_bindings(&invalid).is_err());
        bindings.nodes[0].skeleton = Some(AssetId(6));
        assert!(encode_scene_bindings(&bindings).is_err());
        bindings.nodes[0].skeleton = Some(AssetId(4));
        bindings.meshes[0].lods.push(AssetId(1));
        assert!(encode_scene_bindings(&bindings).is_err());
    }

    #[test]
    fn material_references_require_actual_typed_texture_and_color_encoding() {
        let id = AssetId(1);
        let mat = MaterialAssetChunk {
            albedo: Some(id),
            ..Default::default()
        };
        let pack = |kind, bytes| {
            let mut w = PakWriter::new();
            w.add_entry(id, kind, "arbitrary.bin", bytes).unwrap();
            PakReader::from_bytes(Arc::from(w.finish().unwrap())).unwrap()
        };
        assert!(
            mat.verify_references(&pack(AssetKind::Texture, vec![0; 16]))
                .is_err()
        );
        let texture = TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8Unorm,
            mips: vec![vec![0, 0, 0, 255]],
        };
        let linear = encode_texture(&texture).unwrap();
        assert!(
            mat.verify_references(&pack(AssetKind::Texture, linear))
                .is_err()
        );
        let srgb = encode_texture(&TextureAssetChunk {
            format: TexturePixelFormat::Rgba8UnormSrgb,
            ..texture
        })
        .unwrap();
        assert!(
            mat.verify_references(&pack(AssetKind::Raw, srgb.clone()))
                .is_err()
        );
        assert!(
            mat.verify_references(&pack(AssetKind::Texture, srgb))
                .is_ok()
        );
    }
    #[test]
    fn ppsb_v2_inline_world_matrices_and_legacy_unavailable_round_trip() {
        let bindings = SceneAssetBindings {
            meshes: vec![MeshAssetBinding {
                mesh: AssetId(1),
                material: AssetId(2),
                lods: vec![],
            }],
            nodes: vec![SceneNodeBinding {
                node_index: 7,
                meshes: vec![AssetId(1)],
                skeleton: None,
            }],
            ..Default::default()
        };
        // Independent v1 golden wire record: no matrix bytes, trailing FNV.
        let mut golden = b"PPSB".to_vec();
        golden.extend(1u32.to_le_bytes());
        golden.extend(1u32.to_le_bytes());
        golden.extend(1u128.to_le_bytes());
        golden.extend(2u128.to_le_bytes());
        golden.extend(0u32.to_le_bytes());
        golden.extend(1u32.to_le_bytes());
        golden.extend(7u32.to_le_bytes());
        golden.push(0);
        golden.extend(1u32.to_le_bytes());
        golden.extend(1u128.to_le_bytes());
        golden.extend(0u32.to_le_bytes());
        golden.extend(0u32.to_le_bytes());
        golden.extend(fnv1a_32(&golden).to_le_bytes());
        assert_eq!(encode_scene_bindings(&bindings).unwrap(), golden);
        let legacy = decode_scene_bindings_with_transforms(&golden).unwrap();
        assert_eq!(legacy.bindings, bindings);
        assert_eq!(legacy.node_world_transforms, None);
        assert_eq!(
            legacy.node_instances().next().unwrap().world_transform,
            None
        );
        let matrix = [
            0., 2., 0., 0., -3., 1., 0., 0., 0., 0., -4., 0., 250000.001, 26., 14., 1.,
        ];
        let transforms = BTreeMap::from([(7, matrix)]);
        let encoded = encode_scene_bindings_with_transforms(&bindings, &transforms).unwrap();
        assert_eq!(&encoded[4..8], &2u32.to_le_bytes());
        assert_eq!(decode_scene_bindings(&encoded).unwrap(), bindings);
        let decoded = decode_scene_bindings_with_transforms(&encoded).unwrap();
        assert_eq!(decoded.node_world_transform(7), Some(&matrix));
        assert_eq!(
            decoded.node_instances().next().unwrap().world_transform,
            Some(&matrix)
        );
        assert_eq!(encoded.len(), golden.len() + 128);
        assert!(encode_scene_bindings_with_transforms(&bindings, &BTreeMap::new()).is_err());
        assert!(
            encode_scene_bindings_with_transforms(&bindings, &BTreeMap::from([(8, matrix)]))
                .is_err()
        );
        for (index, value) in [(0, f64::NAN), (12, f64::INFINITY), (3, 0.5), (15, 0.0)] {
            let mut invalid = matrix;
            invalid[index] = value;
            assert!(
                encode_scene_bindings_with_transforms(&bindings, &BTreeMap::from([(7, invalid)]))
                    .is_err()
            );
            // Independent byte corruption and reseal: matrix starts at v2 byte 77.
            let mut corrupted = encoded.clone();
            corrupted[77 + index * 8..77 + (index + 1) * 8].copy_from_slice(&value.to_le_bytes());
            rehash(&mut corrupted);
            assert!(decode_scene_bindings(&corrupted).is_err());
        }
        let mut corrupted = encoded.clone();
        corrupted[77] ^= 1;
        assert!(decode_scene_bindings_with_transforms(&corrupted).is_err());
        let mut version = encoded.clone();
        version[4..8].copy_from_slice(&3u32.to_le_bytes());
        rehash(&mut version);
        assert!(decode_scene_bindings(&version).is_err());
        for n in 0..encoded.len() {
            assert!(decode_scene_bindings_with_transforms(&encoded[..n]).is_err());
        }
        // C2 bundle keeps the legacy projection while exposing the new transform reader.
        for (bytes, expected) in [(golden, None), (encoded, Some(matrix))] {
            let mut writer = PakWriter::new();
            writer
                .add_entry(AssetId(1), AssetKind::Mesh, "mesh.ppmesh", vec![])
                .unwrap();
            writer
                .add_entry(AssetId(2), AssetKind::Material, "mat.ppmat", vec![])
                .unwrap();
            writer
                .add_entry(AssetId(3), AssetKind::Scene, "model.ppbindings", bytes)
                .unwrap();
            let bundle =
                crate::PakSceneBundle::from_bytes(Arc::from(writer.finish().unwrap())).unwrap();
            assert_eq!(bundle.bindings().next().unwrap().1, &bindings);
            assert_eq!(
                bundle
                    .bindings_with_transforms(AssetId(3))
                    .unwrap()
                    .node_world_transform(7)
                    .copied(),
                expected
            );
        }
    }
}
