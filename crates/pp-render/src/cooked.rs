//! Cooked `.pppak` scenes, decoded and laid out for upload without touching a GPU.
//!
//! [`CookedScene::from_pak`] does the slow part and may run on any thread. The scene renderer
//! then only copies the result with `GpuSceneRenderer::upload_cooked_scene`.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::sync::Arc;

use pp_assets::{
    AnimationClipChunk, AssetId, AssetKind, MaterialAlphaMode, MaterialAssetChunk, MeshAssetChunk,
    PakReader, SceneAssetBindingsWithTransforms, SkeletonAssetChunk, TextureAssetChunk,
    TexturePixelFormat, decode_animation, decode_material, decode_mesh,
    decode_scene_bindings_with_transforms, decode_skeleton, decode_texture,
};
use pp_base::{EngineError, EngineResult, Mat4};

use crate::mesh::{MeshData, PbrVertex};
use crate::skinning::{HUMANOID_BONE_COUNT, SkinnedMeshData, SkinnedVertex};

/// Opacity from which cutout shaders treat a surface as solid.
const SOLID_ALPHA: f32 = 0.5;

/// How a surface covers what is behind it, by the alpha of its base color map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceCoverage {
    /// Opaque and one-sided; alpha is ignored.
    #[default]
    Solid,
    /// Two-sided and fading out where alpha is below one half, as for hair, lashes, and leaves.
    Cutout,
    /// See-through, drawn after everything solid from far to near. Casts no shadow.
    Blended {
        /// Whether back faces show too, behind the front faces.
        two_sided: bool,
    },
}

/// Decoded texture that is shared, or borrowed from whoever keeps it in memory.
#[derive(Debug, Clone, PartialEq)]
pub enum CookedMap<'a> {
    /// Kept alive by this map.
    Shared(Arc<TextureAssetChunk>),
    /// Kept alive by its owner, such as a streaming resolver.
    Borrowed(&'a TextureAssetChunk),
}

impl Deref for CookedMap<'_> {
    type Target = TextureAssetChunk;

    fn deref(&self) -> &TextureAssetChunk {
        match self {
            Self::Shared(texture) => texture,
            Self::Borrowed(texture) => texture,
        }
    }
}

impl From<Arc<TextureAssetChunk>> for CookedMap<'_> {
    fn from(texture: Arc<TextureAssetChunk>) -> Self {
        Self::Shared(texture)
    }
}

impl<'a> From<&'a TextureAssetChunk> for CookedMap<'a> {
    fn from(texture: &'a TextureAssetChunk) -> Self {
        Self::Borrowed(texture)
    }
}

impl CookedMap<'_> {
    fn into_owned(self) -> TextureAssetChunk {
        match self {
            Self::Shared(texture) => Arc::unwrap_or_clone(texture),
            Self::Borrowed(texture) => texture.clone(),
        }
    }
}

/// Texture maps of a cooked material in the layout that the shaders sample.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedTextures<'a> {
    /// Base color. Alpha holds the opacity after the factor and cutoff of the material.
    pub base_color: Option<CookedMap<'a>>,
    /// Tangent-space normals.
    pub normal: Option<CookedMap<'a>>,
    /// Occlusion, roughness, and metallic in the red, green, and blue channels.
    pub occlusion_roughness_metallic: Option<CookedMap<'a>>,
    /// Emitted light.
    pub emissive: Option<CookedMap<'a>>,
    /// How the surface covers what is behind it.
    pub coverage: SurfaceCoverage,
}

impl<'a> CookedTextures<'a> {
    /// Collects the maps of `material`, whose textures `load` decodes.
    ///
    /// Returns `None` for an opaque one-sided material without textures.
    pub fn of(
        material: &MaterialAssetChunk,
        mut load: impl FnMut(AssetId) -> EngineResult<CookedMap<'a>>,
    ) -> EngineResult<Option<Self>> {
        material.validate()?;
        let mut map = |id: Option<AssetId>, format| {
            let Some(id) = id else { return Ok(None) };
            let texture = load(id)?;
            if texture.format != format {
                return Err(EngineError::CorruptData(format!(
                    "texture {id} has the wrong color encoding"
                )));
            }
            validate_mips(&texture)?;
            Ok(Some(texture))
        };
        let color = TexturePixelFormat::Rgba8UnormSrgb;
        let linear = TexturePixelFormat::Rgba8Unorm;
        let occlusion = map(material.occlusion, linear)?;
        // Sharing the texture lets it be used as it is instead of being joined with itself.
        let metallic_roughness = if material.metallic_roughness == material.occlusion {
            occlusion.clone()
        } else {
            map(material.metallic_roughness, linear)?
        };
        let coverage = match material.alpha_mode {
            MaterialAlphaMode::Blend => SurfaceCoverage::Blended {
                two_sided: material.double_sided,
            },
            MaterialAlphaMode::Opaque if !material.double_sided => SurfaceCoverage::Solid,
            MaterialAlphaMode::Opaque | MaterialAlphaMode::Mask => SurfaceCoverage::Cutout,
        };
        let mut base_color = map(material.albedo, color)?;
        if coverage != SurfaceCoverage::Solid {
            base_color = bake_opacity(material, base_color);
        }
        let textures = Self {
            base_color,
            normal: map(material.normal, linear)?,
            occlusion_roughness_metallic: pack_orm(
                occlusion,
                metallic_roughness,
                material.occlusion_strength,
            ),
            emissive: map(material.emissive, color)?,
            coverage,
        };
        let has_maps = textures.maps().iter().any(Option::is_some);
        Ok(has_maps.then_some(textures))
    }

    /// Base color, normal, occlusion-roughness-metallic, and emissive map.
    pub(crate) fn maps(&self) -> [Option<&TextureAssetChunk>; 4] {
        [
            &self.base_color,
            &self.normal,
            &self.occlusion_roughness_metallic,
            &self.emissive,
        ]
        .map(|map| map.as_deref())
    }
}

fn mip_size(texture: &TextureAssetChunk, level: usize) -> (usize, usize) {
    let size = |full: u32| (full as usize >> level).max(1);
    (size(texture.width), size(texture.height))
}

/// Makes sure that every level has all of its texels.
fn validate_mips(texture: &TextureAssetChunk) -> EngineResult<()> {
    let complete = (0..).zip(&texture.mips).all(|(level, texels)| {
        let (width, height) = mip_size(texture, level);
        texels.len() == width * height * 4
    });
    if texture.width == 0 || texture.height == 0 || texture.mips.is_empty() || !complete {
        return Err(EngineError::CorruptData("incomplete texture mips".into()));
    }
    Ok(())
}

/// Rescales alpha so that the cutoff of the material lands on [`SOLID_ALPHA`].
fn bake_opacity<'a>(
    material: &MaterialAssetChunk,
    base_color: Option<CookedMap<'a>>,
) -> Option<CookedMap<'a>> {
    let opacity = material.base_color_factor[3];
    let scale = match material.alpha_mode {
        MaterialAlphaMode::Opaque => None,
        MaterialAlphaMode::Mask if material.alpha_cutoff <= 0.0 => None,
        MaterialAlphaMode::Mask => Some(opacity * SOLID_ALPHA / material.alpha_cutoff),
        MaterialAlphaMode::Blend => Some(opacity),
    };
    if scale == Some(1.0) && base_color.is_some() {
        return base_color;
    }
    let mut baked = base_color.map_or_else(
        || TextureAssetChunk {
            width: 1,
            height: 1,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255; 4]],
        },
        CookedMap::into_owned,
    );
    for texels in &mut baked.mips {
        for [.., alpha] in texels.as_chunks_mut::<4>().0 {
            *alpha = scale.map_or(255, |scale| (f32::from(*alpha) * scale).round() as u8);
        }
    }
    Some(CookedMap::from(Arc::new(baked)))
}

/// Joins the separate occlusion and metallic-roughness maps of glTF into one.
fn pack_orm<'a>(
    occlusion: Option<CookedMap<'a>>,
    metallic_roughness: Option<CookedMap<'a>>,
    strength: f32,
) -> Option<CookedMap<'a>> {
    if let (Some(a), Some(b)) = (&occlusion, &metallic_roughness)
        && std::ptr::eq::<TextureAssetChunk>(&**a, &**b)
        && strength == 1.0
    {
        return occlusion;
    }
    let area = |map: &&CookedMap<'_>| u64::from(map.width) * u64::from(map.height);
    let largest = occlusion
        .iter()
        .chain(&metallic_roughness)
        .max_by_key(area)?;
    let shade: [u8; 256] = std::array::from_fn(|value| {
        let shade = 255.0 - value as f32;
        (255.0 - shade * strength).round() as u8
    });
    let mips = (0..largest.mips.len()).map(|level| {
        let size = mip_size(largest, level);
        let mut texels = vec![255; size.0 * size.1 * 4];
        copy_texels(occlusion.as_deref(), size, &mut texels, |to, from| {
            to[0] = shade[usize::from(from[0])];
        });
        copy_texels(
            metallic_roughness.as_deref(),
            size,
            &mut texels,
            |to, from| {
                to[1] = from[1];
                to[2] = from[2];
            },
        );
        texels
    });
    let mips = mips.collect();
    Some(CookedMap::from(Arc::new(TextureAssetChunk {
        width: largest.width,
        height: largest.height,
        format: TexturePixelFormat::Rgba8Unorm,
        mips,
    })))
}

/// Calls `copy` with every texel of a `size` image and the one of `map` under it, read from
/// the smallest level that is not coarser.
fn copy_texels(
    map: Option<&TextureAssetChunk>,
    size: (usize, usize),
    image: &mut [u8],
    copy: impl Fn(&mut [u8; 4], &[u8; 4]),
) {
    let Some(map) = map else { return };
    let fine_enough = |level: &usize| {
        let (width, height) = mip_size(map, *level);
        width >= size.0 && height >= size.1
    };
    let level = (0..map.mips.len()).rev().find(fine_enough).unwrap_or(0);
    let (width, height) = mip_size(map, level);
    let source = map.mips[level].as_chunks::<4>().0;
    let rows = image.as_chunks_mut::<4>().0.chunks_exact_mut(size.0);
    for (y, row) in rows.enumerate() {
        let from = &source[y * height / size.1 * width..][..width];
        if width == size.0 {
            for (to, from) in row.iter_mut().zip(from) {
                copy(to, from);
            }
        } else {
            for (x, to) in row.iter_mut().enumerate() {
                copy(to, &from[x * width / size.0]);
            }
        }
    }
}

/// Converts a cooked mesh whose surface comes from a material alone.
impl From<&MeshAssetChunk> for MeshData {
    fn from(chunk: &MeshAssetChunk) -> Self {
        let vertices = chunk.vertices.iter().map(|v| {
            let surface = [v.uv[0], v.uv[1], 1.0, 1.0];
            PbrVertex::new(v.pos, v.normal, v.color, surface, [0.0; 3], 1.0)
        });
        Self {
            vertices: vertices.collect(),
            indices: chunk.indices.clone(),
        }
    }
}

/// Converts a cooked skinned mesh whose surface comes from a material alone.
///
/// The bind pose is left at identity, because skeletons of any shape carry their own.
impl From<&MeshAssetChunk> for SkinnedMeshData {
    fn from(chunk: &MeshAssetChunk) -> Self {
        let vertices = chunk.vertices.iter().map(|v| SkinnedVertex {
            pos: v.pos,
            normal: v.normal,
            tangent: v.tangent,
            uv: v.uv,
            color: v.color,
            rough_metal_mat_ao: [1.0, 1.0, 0.0, 1.0],
            emissive: [0.0; 3],
            joints: v.joints.map(u32::from),
            weights: v.weights,
        });
        Self {
            vertices: vertices.collect(),
            indices: chunk.indices.clone(),
            bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
        }
    }
}

/// Material of a [`CookedScene`].
#[derive(Debug, Clone, PartialEq)]
pub struct CookedMaterial {
    /// Factors and alpha handling.
    pub chunk: MaterialAssetChunk,
    /// Index into [`CookedScene::textures`].
    pub textures: Option<usize>,
}

/// Mesh of a [`CookedScene`] with everything needed to draw it.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedPart {
    /// Detail levels, the finest first and never empty.
    pub levels: Vec<MeshAssetChunk>,
    /// Index into [`CookedScene::materials`].
    pub material: usize,
    /// Index into [`CookedScene::rigs`] for skinned meshes.
    pub rig: Option<usize>,
    /// Where to draw a rigid mesh in the space of the scene, once for each entry. Joints place
    /// skinned meshes instead.
    pub nodes: Vec<Mat4>,
}

/// Returns where the nodes of a scene place the rigid mesh `mesh`.
///
/// Packs cooked before nodes had transforms place every mesh once, at the origin.
pub fn mesh_nodes(bindings: &SceneAssetBindingsWithTransforms, mesh: AssetId) -> Vec<Mat4> {
    if bindings.node_world_transforms.is_none() {
        return vec![Mat4::IDENTITY];
    }
    bindings
        .node_instances()
        .filter(|node| node.binding.meshes.contains(&mesh))
        .filter_map(|node| node.world_transform)
        .map(|world| Mat4::from_cols_array(&world.map(|value| value as f32)))
        .collect()
}

/// Skeleton of a [`CookedScene`] with its clips.
#[derive(Debug, Clone, PartialEq)]
pub struct CookedSceneRig {
    /// Joints in the order that the vertices refer to.
    pub skeleton: SkeletonAssetChunk,
    /// Clips that move this skeleton.
    pub clips: Vec<AnimationClipChunk>,
}

/// Every asset that one `.ppbindings` entry links, resolved and decoded.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CookedScene {
    /// Meshes. One that several skeletons move appears once for each.
    pub parts: Vec<CookedPart>,
    /// Materials without duplicates.
    pub materials: Vec<CookedMaterial>,
    /// Texture sets, shared by materials that differ only in their factors.
    pub textures: Vec<CookedTextures<'static>>,
    /// Skeletons with their clips.
    pub rigs: Vec<CookedSceneRig>,
}

/// Reads an asset after checking what kind the pack says it is.
fn read(pak: &PakReader, id: AssetId, kind: AssetKind) -> EngineResult<&[u8]> {
    match pak.entry(id) {
        Some(entry) if entry.kind == kind => pak.read_bytes(id),
        Some(entry) => Err(EngineError::CorruptData(format!(
            "'{}' is not a {kind}",
            entry.name
        ))),
        None => Err(EngineError::NotFound(format!("pack has no {kind} {id}"))),
    }
}

/// The part of a material that decides how its textures are prepared.
pub(crate) fn texture_key(material: &MaterialAssetChunk) -> MaterialAssetChunk {
    let [.., alpha] = material.base_color_factor;
    MaterialAssetChunk {
        base_color_factor: [1.0, 1.0, 1.0, alpha],
        metallic_factor: 1.0,
        roughness_factor: 1.0,
        emissive_factor: [0.0; 3],
        normal_scale: 1.0,
        ..material.clone()
    }
}

impl CookedScene {
    /// Decodes the scene behind the `.ppbindings` entry `bindings` of a pack.
    pub fn from_pak(pak: &PakReader, bindings: AssetId) -> EngineResult<Self> {
        let placed = decode_scene_bindings_with_transforms(read(pak, bindings, AssetKind::Scene)?)?;
        let bindings = &placed.bindings;
        bindings.validate()?;
        let mut scene = Self::default();

        let mut rig_of = BTreeMap::new();
        for &id in &bindings.skeletons {
            rig_of.insert(id, scene.rigs.len());
            scene.rigs.push(CookedSceneRig {
                skeleton: decode_skeleton(read(pak, id, AssetKind::Skeleton)?)?,
                clips: Vec::new(),
            });
        }
        for binding in &bindings.animations {
            let clip = decode_animation(read(pak, binding.clip, AssetKind::Animation)?)?;
            // Validation made sure that every skeleton is listed.
            if let Some(&rig) = rig_of.get(&binding.skeleton) {
                scene.rigs[rig].clips.push(clip);
            }
        }

        let mut users = BTreeMap::<_, BTreeSet<_>>::new();
        for node in &bindings.nodes {
            let rig = node.skeleton.and_then(|id| rig_of.get(&id).copied());
            for &mesh in &node.meshes {
                users.entry(mesh).or_default().extend(rig);
            }
        }

        let mut material_of = BTreeMap::new();
        let mut texture_keys = Vec::new();
        let mut decoded = BTreeMap::new();
        for binding in &bindings.meshes {
            let material = match material_of.get(&binding.material) {
                Some(&index) => index,
                None => {
                    let index = scene.materials.len();
                    let bytes = read(pak, binding.material, AssetKind::Material)?;
                    let material = decode_material(bytes)?;
                    scene.add_material(pak, material, &mut texture_keys, &mut decoded)?;
                    material_of.insert(binding.material, index);
                    index
                }
            };
            let ids = std::iter::once(&binding.mesh).chain(&binding.lods);
            let levels = ids
                .map(|&id| decode_mesh(read(pak, id, AssetKind::Mesh)?))
                .collect::<EngineResult<Vec<_>>>()?;
            let skinned = levels[0].skinned;
            if levels.iter().any(|level| level.skinned != skinned) {
                return Err(EngineError::CorruptData(
                    "detail levels disagree about skinning".into(),
                ));
            }
            let mut add = |levels, rig, nodes| {
                scene.parts.push(CookedPart {
                    levels,
                    material,
                    rig,
                    nodes,
                });
            };
            if !skinned {
                add(levels, None, mesh_nodes(&placed, binding.mesh));
                continue;
            }
            let rigs = users.get(&binding.mesh).filter(|rigs| !rigs.is_empty());
            let rigs = rigs
                .ok_or_else(|| EngineError::CorruptData("a skinned mesh has no skeleton".into()))?;
            for &rig in rigs {
                add(levels.clone(), Some(rig), Vec::new());
            }
        }
        Ok(scene)
    }

    /// Adds a material, preparing its textures unless an earlier one has the same.
    fn add_material(
        &mut self,
        pak: &PakReader,
        chunk: MaterialAssetChunk,
        keys: &mut Vec<(MaterialAssetChunk, Option<usize>)>,
        decoded: &mut BTreeMap<AssetId, Arc<TextureAssetChunk>>,
    ) -> EngineResult<()> {
        let key = texture_key(&chunk);
        let known = keys.iter().find(|(other, _)| *other == key);
        let textures = match known {
            Some((_, textures)) => *textures,
            None => {
                let textures = CookedTextures::of(&chunk, |id| {
                    if let Some(texture) = decoded.get(&id) {
                        return Ok(CookedMap::from(Arc::clone(texture)));
                    }
                    let bytes = read(pak, id, AssetKind::Texture)?;
                    let texture = Arc::new(decode_texture(bytes)?);
                    decoded.insert(id, Arc::clone(&texture));
                    Ok(CookedMap::from(texture))
                })?;
                let index = textures.map(|textures| {
                    self.textures.push(textures);
                    self.textures.len() - 1
                });
                keys.push((key, index));
                index
            }
        };
        self.materials.push(CookedMaterial { chunk, textures });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_assets::{
        MeshAssetBinding, MeshVertex, PakWriter, SceneAssetBindings, SceneNodeBinding,
        SkeletonJoint, encode_material, encode_mesh, encode_scene_bindings, encode_skeleton,
        encode_texture,
    };

    fn image(format: TexturePixelFormat, size: u32, texel: [u8; 4]) -> TextureAssetChunk {
        let mips = (0..=size.ilog2()).map(|level| texel.repeat(((size >> level) as usize).pow(2)));
        TextureAssetChunk {
            width: size,
            height: size,
            format,
            mips: mips.collect(),
        }
    }

    const COLOR: TexturePixelFormat = TexturePixelFormat::Rgba8UnormSrgb;
    const LINEAR: TexturePixelFormat = TexturePixelFormat::Rgba8Unorm;

    /// Maps of `material` with textures looked up by their raw id.
    fn maps_of<'a>(
        material: &MaterialAssetChunk,
        images: &'a [TextureAssetChunk],
    ) -> EngineResult<Option<CookedTextures<'a>>> {
        CookedTextures::of(material, |id| {
            Ok(CookedMap::from(&images[id.0 as usize - 1]))
        })
    }

    fn first_texel(map: &Option<CookedMap<'_>>) -> [u8; 4] {
        map.as_ref().expect("map").mips[0].as_chunks::<4>().0[0]
    }

    #[test]
    fn occlusion_and_metallic_roughness_join_at_any_size() {
        let occlusion = image(LINEAR, 2, [100, 1, 2, 3]);
        let metallic_roughness = image(LINEAR, 8, [9, 60, 70, 80]);
        let material = MaterialAssetChunk {
            metallic_roughness: Some(AssetId(2)),
            ..MaterialAssetChunk::default()
        };
        let images = [occlusion, metallic_roughness];
        let maps = maps_of(&material, &images).expect("maps").expect("some");
        // glTF gives the red channel no meaning without an occlusion map.
        let orm = &maps.occlusion_roughness_metallic;
        assert_eq!(first_texel(orm), [255, 60, 70, 255]);

        let material = MaterialAssetChunk {
            occlusion: Some(AssetId(1)),
            occlusion_strength: 0.5,
            ..material
        };
        let maps = maps_of(&material, &images).expect("maps").expect("some");
        let orm = maps.occlusion_roughness_metallic.as_ref().expect("map");
        assert_eq!((orm.width, orm.mips.len()), (8, 4));
        for mip in &orm.mips {
            assert!(
                mip.as_chunks::<4>()
                    .0
                    .iter()
                    .all(|t| *t == [178, 60, 70, 255])
            );
        }
    }

    #[test]
    fn a_shared_occlusion_map_is_used_as_it_is() {
        let shared = Arc::new(image(LINEAR, 4, [1, 2, 3, 4]));
        let material = MaterialAssetChunk {
            occlusion: Some(AssetId(1)),
            metallic_roughness: Some(AssetId(1)),
            ..MaterialAssetChunk::default()
        };
        // A loader that copies must not turn it into two maps either.
        let mut loads = 0;
        let maps = CookedTextures::of(&material, |_| {
            loads += 1;
            Ok(CookedMap::from(Arc::new(TextureAssetChunk::clone(&shared))))
        });
        let maps = maps.expect("maps").expect("some");
        assert_eq!(
            (maps.occlusion_roughness_metallic, loads),
            (Some(CookedMap::from(shared)), 1)
        );
    }

    #[test]
    fn opacity_moves_the_cutoff_to_the_shader_threshold() {
        let images = [image(COLOR, 1, [10, 20, 30, 100])];
        let alpha = |alpha_mode, factor, alpha_cutoff, double_sided| {
            let material = MaterialAssetChunk {
                base_color_factor: [1.0, 1.0, 1.0, factor],
                alpha_mode,
                alpha_cutoff,
                double_sided,
                albedo: Some(AssetId(1)),
                ..MaterialAssetChunk::default()
            };
            let maps = maps_of(&material, &images).expect("maps").expect("some");
            (maps.coverage, first_texel(&maps.base_color)[3])
        };
        use MaterialAlphaMode::{Blend, Mask, Opaque};
        use SurfaceCoverage::{Blended, Cutout, Solid};
        // An alpha of 100 of 255 is about 0.39.
        assert_eq!(alpha(Opaque, 1.0, 0.5, false), (Solid, 100));
        assert_eq!(alpha(Opaque, 1.0, 0.5, true), (Cutout, 255));
        assert_eq!(alpha(Mask, 1.0, 0.5, false), (Cutout, 100));
        assert_eq!(alpha(Mask, 1.0, 0.25, false), (Cutout, 200));
        assert_eq!(alpha(Mask, 0.5, 0.25, false), (Cutout, 100));
        assert_eq!(alpha(Mask, 1.0, 0.0, false), (Cutout, 255));
        for two_sided in [false, true] {
            let expected = (Blended { two_sided }, 50);
            assert_eq!(alpha(Blend, 0.5, 0.9, two_sided), expected);
        }
    }

    #[test]
    fn plain_materials_need_no_maps_and_wrong_encodings_fail() {
        let plain = MaterialAssetChunk::default();
        assert_eq!(maps_of(&plain, &[]).expect("valid"), None);
        let wrong = MaterialAssetChunk {
            normal: Some(AssetId(1)),
            ..plain.clone()
        };
        assert!(maps_of(&wrong, &[image(COLOR, 1, [0; 4])]).is_err());
        let mut short = image(LINEAR, 2, [0; 4]);
        short.mips[1].pop();
        assert!(maps_of(&wrong, &[short]).is_err());
    }

    fn triangle(skinned: bool) -> MeshAssetChunk {
        let corner = |x, y| MeshVertex {
            pos: [x, y, 0.0],
            normal: [0.0, 0.0, 1.0],
            weights: if skinned {
                [1.0, 0.0, 0.0, 0.0]
            } else {
                [0.0; 4]
            },
            ..MeshVertex::default()
        };
        MeshAssetChunk {
            name: "triangle".into(),
            vertices: vec![corner(0.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0)],
            indices: vec![0, 1, 2],
            material_index: 0,
            bounds_center: [0.0; 3],
            bounds_radius: 2.0,
            skinned,
        }
    }

    /// Pack with a static mesh, a mesh on two skeletons, and two materials with one texture.
    fn pack(node_skeletons: [Option<AssetId>; 2]) -> PakReader {
        let id = |n| AssetId(n);
        let materials = [[1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]].map(|base_color_factor| {
            encode_material(&MaterialAssetChunk {
                base_color_factor,
                albedo: Some(id(30)),
                ..MaterialAssetChunk::default()
            })
            .expect("material")
        });
        let skeleton = encode_skeleton(&SkeletonAssetChunk {
            name: "rig".into(),
            joints: vec![SkeletonJoint {
                name: "root".into(),
                parent: None,
                local_translation: [0.0; 3],
                local_rotation: [0.0, 0.0, 0.0, 1.0],
                local_scale: [1.0; 3],
                inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
            }],
        })
        .expect("skeleton");
        let mesh = |mesh, material| MeshAssetBinding {
            mesh: id(mesh),
            material: id(material),
            lods: Vec::new(),
        };
        let node = |node_index, mesh, skeleton| SceneNodeBinding {
            node_index,
            meshes: vec![id(mesh)],
            skeleton,
        };
        let bindings = encode_scene_bindings(&SceneAssetBindings {
            meshes: vec![mesh(10, 20), mesh(11, 21)],
            nodes: vec![
                node(0, 10, None),
                node(1, 11, node_skeletons[0]),
                node(2, 11, node_skeletons[1]),
            ],
            skeletons: vec![id(40), id(41)],
            animations: Vec::new(),
        })
        .expect("bindings");
        let [red, green] = materials;
        let texture = encode_texture(&image(COLOR, 2, [255; 4])).expect("texture");
        let mut writer = PakWriter::new();
        for (n, kind, bytes) in [
            (1, AssetKind::Scene, bindings),
            (
                10,
                AssetKind::Mesh,
                encode_mesh(&triangle(false)).expect("mesh"),
            ),
            (
                11,
                AssetKind::Mesh,
                encode_mesh(&triangle(true)).expect("mesh"),
            ),
            (20, AssetKind::Material, red),
            (21, AssetKind::Material, green),
            (30, AssetKind::Texture, texture),
            (40, AssetKind::Skeleton, skeleton.clone()),
            (41, AssetKind::Skeleton, skeleton),
        ] {
            writer
                .add_entry(id(n), kind, format!("asset{n}"), bytes)
                .expect("unique entry");
        }
        PakReader::from_bytes(writer.finish().expect("pack").into()).expect("readable pack")
    }

    #[test]
    fn a_pack_resolves_into_parts_materials_and_shared_textures() {
        let pak = pack([Some(AssetId(41)), Some(AssetId(40))]);
        let scene = CookedScene::from_pak(&pak, AssetId(1)).expect("scene");
        let links: Vec<_> = scene.parts.iter().map(|p| (p.material, p.rig)).collect();
        assert_eq!(links, [(0, None), (1, Some(0)), (1, Some(1))]);
        assert_eq!(scene.textures.len(), 1, "equal textures are shared");
        let sets: Vec<_> = scene.materials.iter().map(|m| m.textures).collect();
        assert_eq!(sets, [Some(0), Some(0)]);
        assert!(MeshData::from(&scene.parts[0].levels[0]).is_valid());
        let skinned = SkinnedMeshData::from(&scene.parts[1].levels[0]);
        assert!(skinned.is_valid_for_bone_count(1));
    }

    #[test]
    fn nodes_place_a_mesh_as_often_as_they_use_it() {
        let mesh = AssetId(10);
        let node = |node_index| SceneNodeBinding {
            node_index,
            meshes: vec![mesh],
            skeleton: None,
        };
        let shift = |x| Mat4::from_translation(pp_base::Vec3::new(x, 0.0, 0.0));
        let world = |x| shift(x).to_cols_array().map(f64::from);
        let mut placed = SceneAssetBindingsWithTransforms {
            bindings: SceneAssetBindings {
                nodes: vec![node(3), node(5)],
                ..SceneAssetBindings::default()
            },
            node_world_transforms: Some([(3, world(1.0)), (5, world(-2.0))].into()),
        };
        assert_eq!(mesh_nodes(&placed, mesh), [shift(1.0), shift(-2.0)]);
        assert!(mesh_nodes(&placed, AssetId(11)).is_empty());
        placed.node_world_transforms = None;
        assert_eq!(mesh_nodes(&placed, mesh), [Mat4::IDENTITY]);
    }

    #[test]
    fn broken_packs_are_errors() {
        let pak = pack([None, None]);
        let error = CookedScene::from_pak(&pak, AssetId(1)).expect_err("no skeleton");
        assert!(matches!(error, EngineError::CorruptData(_)), "{error}");
        // A mesh is not a scene, and nothing has id 99.
        assert!(CookedScene::from_pak(&pak, AssetId(10)).is_err());
        assert!(CookedScene::from_pak(&pak, AssetId(99)).is_err());
    }
}
