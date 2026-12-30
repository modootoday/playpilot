//! GPU side of a streamed pack: what the resolver holds in memory is mirrored on the GPU.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pp_assets::{
    AssetId, AssetKind, CookedAsset, MaterialAssetChunk, PakStreamingResolver, ResolverReport,
    SelectedMesh, TextureAssetChunk,
};
use pp_base::{EngineError, EngineResult, Mat4};

use super::types::{
    GpuMeshId, GpuSkinnedMeshId, GpuTextureSetId, PbrMaterial, SceneDrawItem, SkinnedDrawItem,
};
use super::{GpuMesh, GpuSceneRenderer};
use crate::cooked::{CookedMap, CookedTextures, texture_key};

#[derive(Debug, Clone, Copy)]
enum CachedMesh {
    Static(GpuMeshId),
    Skinned(GpuSkinnedMeshId),
}

/// Maps shared by all cached materials that differ only in their factors.
#[derive(Debug)]
struct CachedMaps {
    /// Material without the factors that its maps do not depend on.
    key: MaterialAssetChunk,
    /// `None` for a plain material without maps.
    set: Option<GpuTextureSetId>,
    users: BTreeSet<AssetId>,
    /// Texels that are still to be written. Until then nothing may show the maps.
    unwritten: Option<Unwritten>,
}

/// Maps of a texture set that is only partly uploaded.
#[derive(Debug)]
struct Unwritten {
    /// In the order of [`CookedTextures::maps`].
    sources: [Option<MapSource>; 4],
    /// Bytes that are done, counted over all maps.
    written: u64,
}

#[derive(Debug)]
enum MapSource {
    /// A texture as the resolver holds it.
    Resident(AssetId),
    /// A texture made from others, kept until it is uploaded.
    Baked(Arc<TextureAssetChunk>),
}

/// Texel bytes that one call uploads at least if any are left, so that tiny limits still end.
const MIN_SLICE: u64 = 1 << 20;

/// Uploaded meshes and materials of a pack that a [`PakStreamingResolver`] streams.
///
/// Call [`sync`](Self::sync) with every report of the resolver, install
/// [`materials`](Self::materials), and then build the draws of the frame. Meshes and materials
/// stay on the GPU for as long as the resolver keeps them, and the textures of a material,
/// resident.
///
/// By default one call uploads everything that is ready. With an
/// [`upload_limit`](Self::with_upload_limit) the work spreads over several calls instead.
#[derive(Debug, Default)]
#[must_use = "dropping a cache does not free its GPU memory; clear it instead"]
pub struct GpuPakCache {
    meshes: BTreeMap<AssetId, CachedMesh>,
    maps: Vec<CachedMaps>,
    /// Row of every uploaded material in `materials`.
    rows: BTreeMap<AssetId, u32>,
    materials: Vec<PbrMaterial>,
    /// Loaded meshes and materials that still miss something they depend on.
    waiting: BTreeSet<AssetId>,
    upload_limit: Option<u64>,
    deferred: usize,
}

impl GpuPakCache {
    /// Creates a cache that starts no further upload in a [`sync`](Self::sync) once it has
    /// uploaded `bytes`.
    ///
    /// Textures are uploaded in slices that keep to the limit, at least 1 MiB in each call. A
    /// mesh is always uploaded as a whole.
    pub fn with_upload_limit(bytes: u64) -> Self {
        Self {
            upload_limit: Some(bytes),
            ..Self::default()
        }
    }

    /// Number of meshes and materials that the last [`sync`](Self::sync) put off because of the
    /// upload limit. While there are any, call it every frame, with an empty report if the
    /// resolver has none. Assets that miss something the resolver evicted do not count.
    pub fn deferred_count(&self) -> usize {
        self.deferred
    }

    /// Frees what the resolver evicted and uploads what it loaded.
    ///
    /// A material waits for its textures and a skinned mesh for its skeletons. Everything is
    /// attempted even if one asset fails; the first error is returned and that asset is not
    /// tried again until it is loaded anew.
    pub fn sync(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        resolver: &PakStreamingResolver,
        report: &ResolverReport,
    ) -> EngineResult<()> {
        let mut result = self.evict(renderer, resolver);
        self.waiting.extend(&report.loaded);
        self.deferred = 0;
        let mut bytes = 0;
        for index in 0..self.maps.len() {
            match self.write_maps(renderer, resolver, index, bytes) {
                Ok(size) => bytes += size,
                Err(error) => result = result.and(Err(error)),
            }
        }
        for id in std::mem::take(&mut self.waiting) {
            if self.upload_limit.is_some_and(|limit| bytes >= limit) && bytes > 0 {
                self.waiting.insert(id);
                self.deferred += 1;
                continue;
            }
            let uploaded = match resolver.asset(id) {
                Some(CookedAsset::Mesh(_)) if !self.meshes.contains_key(&id) => {
                    self.upload_mesh(renderer, resolver, id)
                }
                Some(CookedAsset::Material(material)) if !self.has_material(id) => {
                    self.upload_material(renderer, resolver, id, material, bytes)
                }
                _ => Ok(Some(0)),
            };
            match uploaded {
                Ok(Some(size)) => bytes += size,
                Ok(None) => {
                    self.waiting.insert(id);
                }
                Err(error) => result = result.and(Err(error)),
            }
        }
        let unwritten = self.maps.iter().filter(|maps| maps.unwritten.is_some());
        self.deferred += unwritten.map(|maps| maps.users.len()).sum::<usize>();
        self.list_materials(resolver);
        result
    }

    /// Frees everything. The cache can be filled again afterwards.
    pub fn clear(&mut self, renderer: &mut GpuSceneRenderer) -> EngineResult<()> {
        let mut result = Ok(());
        for (_, mesh) in std::mem::take(&mut self.meshes) {
            result = result.and(release_mesh(renderer, mesh));
        }
        for set in std::mem::take(&mut self.maps)
            .into_iter()
            .filter_map(|maps| maps.set)
        {
            result = result.and(renderer.release_texture_set(set));
        }
        *self = Self {
            upload_limit: self.upload_limit,
            ..Self::default()
        };
        result
    }

    /// Uploaded materials, for [`GpuSceneRenderer::set_materials`]. Their order may change with
    /// every [`sync`](Self::sync).
    pub fn materials(&self) -> &[PbrMaterial] {
        &self.materials
    }

    /// Draws a rigid mesh, or returns `None` while it or its material is not uploaded.
    ///
    /// `first_material` is the position of [`materials`](Self::materials) in the list of the
    /// renderer.
    pub fn static_draw(
        &self,
        selected: SelectedMesh,
        model: Mat4,
        first_material: u32,
    ) -> Option<SceneDrawItem> {
        let CachedMesh::Static(mesh) = *self.meshes.get(&selected.mesh)? else {
            return None;
        };
        let row = first_material.checked_add(*self.rows.get(&selected.material)?)?;
        Some(SceneDrawItem::new(mesh, model).with_pbr_material(row))
    }

    /// Draws a skinned mesh with the `bone_count` skin matrices that start at `bone_offset` of
    /// the frame, or returns `None` while it or its material is not uploaded.
    pub fn skinned_draw(
        &self,
        selected: SelectedMesh,
        model: Mat4,
        (bone_offset, bone_count): (u32, u32),
        first_material: u32,
    ) -> Option<SkinnedDrawItem> {
        let CachedMesh::Skinned(mesh) = *self.meshes.get(&selected.mesh)? else {
            return None;
        };
        let row = first_material.checked_add(*self.rows.get(&selected.material)?)?;
        let mut draw = SkinnedDrawItem::new(mesh, model).with_pbr_material(row);
        draw.bone_offset = bone_offset;
        draw.bone_count = bone_count;
        Some(draw)
    }

    fn has_material(&self, id: AssetId) -> bool {
        self.maps.iter().any(|maps| maps.users.contains(&id))
    }

    /// Compares with the resolver instead of trusting reports, so that a lost one cannot leak.
    fn evict(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        resolver: &PakStreamingResolver,
    ) -> EngineResult<()> {
        let mut result = Ok(());
        let resident = |id: &AssetId| resolver.asset(*id).is_some();
        self.meshes.retain(|id, mesh| {
            let keep = resident(id);
            if !keep {
                result = std::mem::replace(&mut result, Ok(())).and(release_mesh(renderer, *mesh));
            }
            keep
        });
        for maps in &mut self.maps {
            if textures_of(&maps.key).all(|id| resident(&id)) {
                maps.users.retain(resident);
            } else {
                // The materials come back together with their textures.
                self.waiting.append(&mut maps.users);
            }
        }
        for maps in self.maps.extract_if(.., |maps| maps.users.is_empty()) {
            if let Some(set) = maps.set {
                result = result.and(renderer.release_texture_set(set));
            }
        }
        result
    }

    /// Returns the uploaded bytes, or `None` if something that the mesh needs is missing.
    fn upload_mesh(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        resolver: &PakStreamingResolver,
        id: AssetId,
    ) -> EngineResult<Option<u64>> {
        let Some(CookedAsset::Mesh(mesh)) = resolver.asset(id) else {
            return Ok(None);
        };
        let uploaded = if mesh.skinned {
            let bundle = resolver.bundle();
            let mut joints = None;
            for id in bundle.dependency_closure(&[id])? {
                if bundle
                    .entry(id)
                    .is_none_or(|entry| entry.kind != AssetKind::Skeleton)
                {
                    continue;
                }
                let Some(CookedAsset::Skeleton(skeleton)) = resolver.asset(id) else {
                    return Ok(None);
                };
                let count = skeleton.joints.len();
                joints = Some(joints.map_or(count, |least: usize| least.min(count)));
            }
            let joints = joints
                .ok_or_else(|| EngineError::CorruptData(format!("mesh {id} has no skeleton")))?;
            CachedMesh::Skinned(renderer.upload_cooked_skinned_mesh(mesh, joints)?)
        } else {
            CachedMesh::Static(renderer.upload_cooked_mesh(mesh)?)
        };
        self.meshes.insert(id, uploaded);
        let mesh = match uploaded {
            CachedMesh::Static(id) => renderer.meshes.get(id.0),
            CachedMesh::Skinned(id) => renderer.skinned_meshes.get(id.0),
        };
        Ok(Some(mesh.map_or(0, GpuMesh::bytes)))
    }

    /// Returns the uploaded bytes, or `None` if a texture of the material is missing.
    ///
    /// Before that, `done` bytes were uploaded in this call.
    fn upload_material(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        resolver: &PakStreamingResolver,
        id: AssetId,
        material: &MaterialAssetChunk,
        done: u64,
    ) -> EngineResult<Option<u64>> {
        let key = texture_key(material);
        if let Some(maps) = self.maps.iter_mut().find(|maps| maps.key == key) {
            maps.users.insert(id);
            return Ok(Some(0));
        }
        if textures_of(material).any(|id| resolver.asset(id).is_none()) {
            return Ok(None);
        }
        let textures = CookedTextures::of(material, |id| match resolver.asset(id) {
            Some(CookedAsset::Texture(texture)) => Ok(CookedMap::from(texture)),
            _ => Err(EngineError::CorruptData(format!("{id} is not a texture"))),
        })?;
        let (set, unwritten) = match textures {
            Some(textures) => {
                let set = renderer.allocate_cooked_textures(&textures)?;
                let ids = [
                    material.albedo,
                    material.normal,
                    material.metallic_roughness.or(material.occlusion),
                    material.emissive,
                ];
                (Some(set), Some(Unwritten::new(textures, ids)))
            }
            None => (None, None),
        };
        self.maps.push(CachedMaps {
            key,
            set,
            users: BTreeSet::from([id]),
            unwritten,
        });
        let last = self.maps.len() - 1;
        self.write_maps(renderer, resolver, last, done).map(Some)
    }

    /// Uploads as much of the maps at `index` as the limit allows after `done` bytes, and
    /// returns the number of bytes.
    fn write_maps(
        &mut self,
        renderer: &GpuSceneRenderer,
        resolver: &PakStreamingResolver,
        index: usize,
        done: u64,
    ) -> EngineResult<u64> {
        let maps = &mut self.maps[index];
        let Some(unwritten) = &mut maps.unwritten else {
            return Ok(0);
        };
        let limit = match self.upload_limit {
            None => u64::MAX,
            Some(limit) if done == 0 => limit.max(MIN_SLICE),
            Some(limit) => limit.saturating_sub(done),
        };
        let set = maps.set.and_then(|id| renderer.texture_sets.get(id.0));
        let set = set.ok_or_else(|| EngineError::Internal("texture set was released".into()))?;
        let mut chunks = [None; 4];
        for (chunk, source) in chunks.iter_mut().zip(&unwritten.sources) {
            *chunk = match source {
                None => None,
                Some(MapSource::Baked(texture)) => Some(&**texture),
                Some(MapSource::Resident(id)) => match resolver.asset(*id) {
                    Some(CookedAsset::Texture(texture)) => Some(texture),
                    _ => return Err(EngineError::Internal(format!("texture {id} is gone"))),
                },
            };
        }
        let size = set
            .maps
            .write(&renderer.queue, chunks, unwritten.written, limit);
        unwritten.written += size;
        let total = chunks.iter().flatten().flat_map(|chunk| &chunk.mips);
        if unwritten.written >= total.map(|texels| texels.len() as u64).sum() {
            maps.unwritten = None;
        }
        Ok(size)
    }

    fn list_materials(&mut self, resolver: &PakStreamingResolver) {
        self.rows.clear();
        self.materials.clear();
        for maps in self.maps.iter().filter(|maps| maps.unwritten.is_none()) {
            for &id in &maps.users {
                if let Some(CookedAsset::Material(material)) = resolver.asset(id) {
                    self.rows.insert(id, self.materials.len() as u32);
                    self.materials
                        .push(PbrMaterial::from_cooked(material, maps.set));
                }
            }
        }
    }
}

impl Unwritten {
    /// Remembers where the maps of `textures` come from: baked ones are kept, while borrowed
    /// ones are found again by the `ids` of the material.
    fn new(textures: CookedTextures<'_>, ids: [Option<AssetId>; 4]) -> Self {
        let maps = [
            textures.base_color,
            textures.normal,
            textures.occlusion_roughness_metallic,
            textures.emissive,
        ];
        let mut ids = ids.into_iter();
        let sources = maps.map(|map| {
            let id = ids.next().flatten();
            match map? {
                CookedMap::Shared(texture) => Some(MapSource::Baked(texture)),
                CookedMap::Borrowed(_) => id.map(MapSource::Resident),
            }
        });
        Self {
            sources,
            written: 0,
        }
    }
}

fn release_mesh(renderer: &mut GpuSceneRenderer, mesh: CachedMesh) -> EngineResult<()> {
    match mesh {
        CachedMesh::Static(id) => renderer.release_mesh(id),
        CachedMesh::Skinned(id) => renderer.release_skinned_mesh(id),
    }
}

fn textures_of(material: &MaterialAssetChunk) -> impl Iterator<Item = AssetId> {
    [
        material.albedo,
        material.normal,
        material.metallic_roughness,
        material.occlusion,
        material.emissive,
    ]
    .into_iter()
    .flatten()
}
