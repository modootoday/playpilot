//! Versioned little-endian material and scene asset binding chunks.
//! Both formats end with a FNV-1a 32-bit checksum of all preceding bytes.
use std::collections::BTreeSet;

use pp_base::{EngineError, EngineResult, fnv1a_32};

use crate::{AssetId, AssetKind, PakReader};

pub const MATERIAL_MAGIC: [u8; 4] = *b"PPMT";
pub const BINDINGS_MAGIC: [u8; 4] = *b"PPSB";
pub const MATERIAL_VERSION: u32 = 1;
pub const BINDINGS_VERSION: u32 = 1;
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
        {
            return Err(EngineError::InvalidArgument(
                "invalid material factor".into(),
            ));
        }
        Ok(())
    }

    /// Verify texture kinds and payload checksums in the associated pack.
    pub fn verify_references(&self, pak: &PakReader) -> EngineResult<()> {
        for id in [
            self.albedo,
            self.normal,
            self.metallic_roughness,
            self.occlusion,
            self.emissive,
        ]
        .into_iter()
        .flatten()
        {
            verify_ref(pak, id, AssetKind::Texture)?;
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

impl SceneAssetBindings {
    pub fn validate(&self) -> EngineResult<()> {
        let mesh_ids: BTreeSet<_> = self.meshes.iter().map(|m| m.mesh).collect();
        let skeleton_ids: BTreeSet<_> = self.skeletons.iter().copied().collect();
        let mut all_meshes = mesh_ids.clone();
        let mut nodes = BTreeSet::new();
        let mut clips = BTreeSet::new();
        if mesh_ids.len() != self.meshes.len()
            || skeleton_ids.len() != self.skeletons.len()
            || [
                self.meshes.len(),
                self.nodes.len(),
                self.skeletons.len(),
                self.animations.len(),
            ]
            .into_iter()
            .any(|n| n > MAX_ASSET_BINDINGS)
        {
            return Err(invalid_binding());
        }
        for mesh in &self.meshes {
            if mesh.lods.len() > MAX_LOD_LEVELS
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
            if !clips.insert(anim.clip) || !skeleton_ids.contains(&anim.skeleton) {
                return Err(invalid_binding());
            }
        }
        Ok(())
    }

    pub fn verify_references(&self, pak: &PakReader) -> EngineResult<()> {
        self.validate()?;
        for mesh in &self.meshes {
            verify_ref(pak, mesh.mesh, AssetKind::Mesh)?;
            verify_ref(pak, mesh.material, AssetKind::Material)?;
            for &lod in &mesh.lods {
                verify_ref(pak, lod, AssetKind::Mesh)?;
            }
        }
        for &id in &self.skeletons {
            verify_ref(pak, id, AssetKind::Skeleton)?;
        }
        for anim in &self.animations {
            verify_ref(pak, anim.clip, AssetKind::Animation)?;
        }
        Ok(())
    }
}

fn invalid_binding() -> EngineError {
    EngineError::InvalidArgument("invalid scene asset binding".into())
}

fn verify_ref(pak: &PakReader, id: AssetId, kind: AssetKind) -> EngineResult<()> {
    let entry = pak
        .entry(id)
        .ok_or_else(|| EngineError::CorruptData(format!("missing asset reference {id}")))?;
    if entry.kind != kind {
        return Err(EngineError::CorruptData(format!(
            "wrong asset kind for {id}: expected {kind}"
        )));
    }
    pak.read_bytes(id)?;
    Ok(())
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

pub fn encode_scene_bindings(bindings: &SceneAssetBindings) -> EngineResult<Vec<u8>> {
    bindings.validate()?;
    let mut out = begin(BINDINGS_MAGIC, BINDINGS_VERSION);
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

pub fn decode_scene_bindings(bytes: &[u8]) -> EngineResult<SceneAssetBindings> {
    let mut d = Decoder::new(bytes, BINDINGS_MAGIC, BINDINGS_VERSION)?;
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
    let nn = d.count(MAX_ASSET_BINDINGS, 9)?;
    let nodes = (0..nn)
        .map(|_| {
            Ok(SceneNodeBinding {
                node_index: d.u32()?,
                skeleton: d.optional()?,
                meshes: d.ids(MAX_ASSET_BINDINGS)?,
            })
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
    Ok(result)
}
