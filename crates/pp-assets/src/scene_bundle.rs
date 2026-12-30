//! Game-agnostic, lazy typed access to immutable cooked packs and bounded residency.
//! Pack bytes remain owned by PakReader; the logical residency budget covers decoded
//! payload working sets, not the backing archive or measured GPU allocation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use pp_base::{EngineError, EngineResult};

use crate::{
    AnimationClipChunk, AnimationClipWithInterpolation, AssetId, AssetKind, HeightfieldChunk,
    MaterialAssetChunk, MeshAssetBinding, MeshAssetChunk, PakEntry, PakReader, SceneAssetBindings,
    SkeletonAssetChunk, StreamingLoader, TextureAssetChunk, decode_animation_with_interpolation,
    decode_heightfield, decode_material, decode_mesh, decode_scene_bindings, decode_skeleton,
    decode_texture,
};

/// Immutable typed bundle. Only binding tables are decoded during construction.
#[derive(Debug)]
pub struct PakSceneBundle {
    pak: PakReader,
    bindings: BTreeMap<AssetId, SceneAssetBindings>,
    base_meshes: BTreeMap<AssetId, (AssetId, usize)>,
    mesh_sources: BTreeMap<AssetId, (AssetId, usize)>,
    mesh_skins: BTreeMap<AssetId, BTreeSet<AssetId>>,
    clip_skins: BTreeMap<AssetId, AssetId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedMesh {
    pub base: AssetId,
    pub mesh: AssetId,
    pub material: AssetId,
    /// Zero is the base mesh; additional levels follow the cooked chain.
    pub level: usize,
}

#[derive(Debug)]
pub enum CookedAsset {
    Mesh(MeshAssetChunk),
    Texture(TextureAssetChunk),
    Material(MaterialAssetChunk),
    Skeleton(SkeletonAssetChunk),
    Animation(AnimationClipChunk),
    /// Exact STEP-bearing clip; legacy animation consumers must opt in.
    AnimationWithInterpolation(AnimationClipWithInterpolation),
    Heightfield(HeightfieldChunk),
    Script(String),
    SceneBindings(SceneAssetBindings),
    /// Opaque scene blueprint bytes; editor/runtime own the scene schema.
    SceneBytes(Vec<u8>),
}

fn missing(id: AssetId) -> EngineError {
    EngineError::NotFound(format!("asset {id} is not in the pack"))
}

fn require_kind(pak: &PakReader, id: AssetId, kind: AssetKind) -> EngineResult<()> {
    if pak.entry(id).ok_or_else(|| missing(id))?.kind != kind {
        return Err(EngineError::CorruptData(format!(
            "asset {id} is not {kind}"
        )));
    }
    Ok(())
}

fn material_textures(material: &MaterialAssetChunk) -> impl Iterator<Item = AssetId> {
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

impl PakSceneBundle {
    pub fn from_bytes(bytes: Arc<[u8]>) -> EngineResult<Self> {
        Self::from_reader(PakReader::from_bytes(bytes)?)
    }

    pub fn open_file(path: impl AsRef<Path>) -> EngineResult<Self> {
        Self::from_reader(PakReader::open_file(path)?)
    }

    pub fn from_reader(pak: PakReader) -> EngineResult<Self> {
        let mut bindings = BTreeMap::new();
        let mut base_meshes = BTreeMap::new();
        let mut mesh_sources = BTreeMap::new();
        let mut mesh_skins: BTreeMap<AssetId, BTreeSet<AssetId>> = BTreeMap::new();
        let mut clip_skins = BTreeMap::new();
        for entry in pak.list_entries() {
            if !entry
                .name
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ppbindings"))
            {
                continue;
            }
            require_kind(&pak, entry.id, AssetKind::Scene)?;
            let table = decode_scene_bindings(pak.read_bytes(entry.id)?)?;
            for (index, mesh) in table.meshes.iter().enumerate() {
                require_kind(&pak, mesh.mesh, AssetKind::Mesh)?;
                require_kind(&pak, mesh.material, AssetKind::Material)?;
                if mesh_sources.insert(mesh.mesh, (entry.id, index)).is_some() {
                    return Err(EngineError::CorruptData(
                        "duplicate mesh binding across tables".into(),
                    ));
                }
                base_meshes.insert(mesh.mesh, (entry.id, index));
                for &lod in &mesh.lods {
                    require_kind(&pak, lod, AssetKind::Mesh)?;
                    if mesh_sources.insert(lod, (entry.id, index)).is_some() {
                        return Err(EngineError::CorruptData(
                            "duplicate LOD binding across tables".into(),
                        ));
                    }
                }
            }
            for node in &table.nodes {
                if let Some(skin) = node.skeleton {
                    for &mesh in &node.meshes {
                        mesh_skins.entry(mesh).or_default().insert(skin);
                    }
                }
            }
            for &id in &table.skeletons {
                require_kind(&pak, id, AssetKind::Skeleton)?;
            }
            for anim in &table.animations {
                require_kind(&pak, anim.clip, AssetKind::Animation)?;
                if clip_skins
                    .insert(anim.clip, anim.skeleton)
                    .is_some_and(|previous| previous != anim.skeleton)
                {
                    return Err(EngineError::CorruptData(
                        "clip has inconsistent skeleton bindings".into(),
                    ));
                }
            }
            bindings.insert(entry.id, table);
        }
        Ok(Self {
            pak,
            bindings,
            base_meshes,
            mesh_sources,
            mesh_skins,
            clip_skins,
        })
    }

    pub fn entry(&self, id: AssetId) -> Option<&PakEntry> {
        self.pak.entry(id)
    }
    pub fn entries(&self) -> Vec<&PakEntry> {
        self.pak.list_entries()
    }
    /// Reads a borrowed checksummed payload without copying its backing pack.
    pub fn read_bytes(&self, id: AssetId) -> EngineResult<&[u8]> {
        self.pak.read_bytes(id)
    }
    pub fn archive_bytes(&self) -> usize {
        self.pak.as_bytes().len()
    }
    pub fn bindings(&self) -> impl Iterator<Item = (AssetId, &SceneAssetBindings)> {
        self.bindings.iter().map(|(&id, table)| (id, table))
    }

    /// Decode transform-bearing metadata on demand. Legacy PPSB v1 returns
    /// explicit absent transforms; the existing bindings() projection is unchanged.
    pub fn bindings_with_transforms(
        &self,
        id: AssetId,
    ) -> EngineResult<crate::SceneAssetBindingsWithTransforms> {
        if !self.bindings.contains_key(&id) {
            return Err(missing(id));
        }
        crate::decode_scene_bindings_with_transforms(self.read_bytes(id)?)
    }
    pub fn mesh_binding(&self, base: AssetId) -> Option<&MeshAssetBinding> {
        let &(table, index) = self.base_meshes.get(&base)?;
        self.bindings.get(&table)?.meshes.get(index)
    }

    /// Select a level with caller-supplied distances in world meters.
    /// Exactly one strictly ascending positive finite threshold per additional LOD;
    /// a distance equal to a threshold selects the coarser level.
    pub fn select_mesh(
        &self,
        base: AssetId,
        distance: f64,
        thresholds: &[f64],
    ) -> EngineResult<SelectedMesh> {
        let binding = self.mesh_binding(base).ok_or_else(|| missing(base))?;
        if !distance.is_finite()
            || distance < 0.0
            || thresholds.len() != binding.lods.len()
            || thresholds.iter().any(|&v| !v.is_finite() || v <= 0.0)
            || thresholds.windows(2).any(|w| w[0] >= w[1])
        {
            return Err(EngineError::InvalidArgument(
                "invalid LOD distance or thresholds".into(),
            ));
        }
        let level = thresholds.partition_point(|&threshold| distance >= threshold);
        Ok(SelectedMesh {
            base,
            mesh: if level == 0 {
                base
            } else {
                binding.lods[level - 1]
            },
            material: binding.material,
            level,
        })
    }

    /// Resolve the exact selected mesh, its material/textures and all skin
    /// dependencies from source node bindings. Clips are separate roots.
    pub fn mesh_dependencies(&self, selected: SelectedMesh) -> EngineResult<Vec<AssetId>> {
        let binding = self
            .mesh_binding(selected.base)
            .ok_or_else(|| missing(selected.base))?;
        let expected = if selected.level == 0 {
            Some(binding.mesh)
        } else {
            binding.lods.get(selected.level - 1).copied()
        };
        if expected != Some(selected.mesh) || binding.material != selected.material {
            return Err(EngineError::InvalidArgument(
                "selected mesh does not match binding".into(),
            ));
        }
        self.dependency_closure(&[selected.mesh])
    }

    /// Stable transitive dependency closure for authored roots: a bound base or
    /// LOD mesh brings its material/textures and referenced skins; a clip brings
    /// its skeleton; a whole binding table brings base meshes and all its clips.
    /// Additional LOD meshes are not implicitly pinned. Unbound standalone
    /// meshes lack a material binding; supply their material as a separate root.
    pub fn dependency_closure(&self, roots: &[AssetId]) -> EngineResult<Vec<AssetId>> {
        const MAX_DEPENDENCIES: usize = 262_144;
        if roots.len() > MAX_DEPENDENCIES {
            return Err(EngineError::OutOfCapacity(
                "too many asset dependency roots".into(),
            ));
        }
        let mut pending: BTreeSet<_> = roots.iter().copied().collect();
        let mut visited = BTreeSet::new();
        while let Some(id) = pending.pop_first() {
            if !visited.insert(id) {
                continue;
            }
            if visited.len() > MAX_DEPENDENCIES {
                return Err(EngineError::OutOfCapacity(
                    "asset dependency closure exceeds limit".into(),
                ));
            }
            let entry = self.entry(id).ok_or_else(|| missing(id))?;
            match entry.kind {
                AssetKind::Mesh => {
                    if let Some(&(table, index)) = self.mesh_sources.get(&id) {
                        let mesh = &self.bindings[&table].meshes[index];
                        pending.insert(mesh.material);
                        if let Some(skins) = self.mesh_skins.get(&mesh.mesh) {
                            pending.extend(skins);
                        }
                    }
                }
                AssetKind::Material => {
                    let material = decode_material(self.read_bytes(id)?)?;
                    material.verify_references(&self.pak)?;
                    pending.extend(material_textures(&material));
                }
                AssetKind::Animation => {
                    if let Some(&skin) = self.clip_skins.get(&id) {
                        pending.insert(skin);
                    }
                }
                AssetKind::Scene => {
                    if let Some(table) = self.bindings.get(&id) {
                        pending.extend(table.meshes.iter().map(|m| m.mesh));
                        pending.extend(&table.skeletons);
                        pending.extend(table.animations.iter().map(|a| a.clip));
                    }
                }
                AssetKind::Texture
                | AssetKind::Skeleton
                | AssetKind::Heightfield
                | AssetKind::Script => {}
                _ => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unsupported runtime dependency kind {}",
                        entry.kind
                    )));
                }
            }
            if visited.len().saturating_add(pending.len()) > MAX_DEPENDENCIES {
                return Err(EngineError::OutOfCapacity(
                    "asset dependency closure exceeds limit".into(),
                ));
            }
        }
        Ok(visited.into_iter().collect())
    }
    /// Decode only the requested payload. Material references are checked by kind;
    /// full cross-payload validation (including texture color formats, rig and LOD
    /// semantics) is available through verify_bindings for untrusted pack acceptance.
    pub fn decode(&self, id: AssetId) -> EngineResult<CookedAsset> {
        let entry = self.entry(id).ok_or_else(|| missing(id))?;
        let data = self.read_bytes(id)?;
        Ok(match entry.kind {
            AssetKind::Mesh => CookedAsset::Mesh(decode_mesh(data)?),
            AssetKind::Texture => CookedAsset::Texture(decode_texture(data)?),
            AssetKind::Material => {
                let material = decode_material(data)?;
                for tex in material_textures(&material) {
                    require_kind(&self.pak, tex, AssetKind::Texture)?;
                }
                CookedAsset::Material(material)
            }
            AssetKind::Skeleton => CookedAsset::Skeleton(decode_skeleton(data)?),
            AssetKind::Animation => {
                let exact = decode_animation_with_interpolation(data)?;
                if exact.has_step() {
                    CookedAsset::AnimationWithInterpolation(exact)
                } else {
                    CookedAsset::Animation(exact.clip)
                }
            }
            AssetKind::Heightfield => CookedAsset::Heightfield(decode_heightfield(data)?),
            AssetKind::Script => CookedAsset::Script(
                std::str::from_utf8(data)
                    .map_err(|_| EngineError::CorruptData("invalid UTF-8 script".into()))?
                    .to_owned(),
            ),
            AssetKind::Scene
                if entry
                    .name
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ppbindings")) =>
            {
                CookedAsset::SceneBindings(decode_scene_bindings(data)?)
            }
            AssetKind::Scene => CookedAsset::SceneBytes(data.to_vec()),
            _ => {
                return Err(EngineError::InvalidArgument(format!(
                    "asset kind {} has no typed runtime decoder",
                    entry.kind
                )));
            }
        })
    }

    /// Explicit full semantic validation of baked binding graphs. This decodes their
    /// referenced payloads temporarily and does not populate or pin the residency cache.
    pub fn verify_bindings(&self) -> EngineResult<()> {
        for table in self.bindings.values() {
            table.verify_references(&self.pak)?;
        }
        Ok(())
    }

    fn decode_charged(&self, id: AssetId) -> EngineResult<(CookedAsset, u64)> {
        let asset = self.decode(id)?;
        let encoded = self.entry(id).ok_or_else(|| missing(id))?.len;
        let charge = encoded
            .max(decoded_logical_bytes(&asset))
            .saturating_add(64);
        Ok((asset, charge))
    }
}

// Conservative logical storage estimate: the encoded size is also a floor.
// Not equivalent to allocator capacity, transient decode memory or GPU VRAM.
fn decoded_logical_bytes(asset: &CookedAsset) -> u64 {
    // Count field/data bytes with stable widths, not platform-dependent Vec/String
    // headers. Encoded bytes are a floor and every cache record has a fixed charge.
    let len = |n: usize| n as u64;
    match asset {
        CookedAsset::Mesh(m) => len(m.name.len())
            .saturating_add(len(m.vertices.len()).saturating_mul(crate::MESH_VERTEX_STRIDE as u64))
            .saturating_add(len(m.indices.len()).saturating_mul(4)),
        CookedAsset::Texture(t) => t
            .mips
            .iter()
            .fold(0u64, |n, m| n.saturating_add(len(m.len()))),
        CookedAsset::Material(_) => 0,
        CookedAsset::Skeleton(s) => s.joints.iter().fold(len(s.name.len()), |n, j| {
            n.saturating_add(106).saturating_add(len(j.name.len()))
        }),
        CookedAsset::Animation(a) => a.channels.iter().fold(len(a.name.len()), |n, c| {
            let translation = len(c.translation_times.len()).saturating_mul(16);
            let rotation = len(c.rotation_times.len()).saturating_mul(20);
            let scale = len(c.scale_times.len()).saturating_mul(16);
            n.saturating_add(translation)
                .saturating_add(rotation)
                .saturating_add(scale)
        }),
        CookedAsset::AnimationWithInterpolation(a) => {
            a.clip.channels.iter().fold(len(a.clip.name.len()), |n, c| {
                n.saturating_add(3)
                    .saturating_add(len(c.translation_times.len()).saturating_mul(16))
                    .saturating_add(len(c.rotation_times.len()).saturating_mul(20))
                    .saturating_add(len(c.scale_times.len()).saturating_mul(16))
            })
        }
        CookedAsset::Heightfield(h) => len(h.heights.len()).saturating_mul(4),
        CookedAsset::Script(s) => len(s.len()),
        CookedAsset::SceneBytes(b) => len(b.len()),
        CookedAsset::SceneBindings(_) => 0,
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssetEviction {
    pub id: AssetId,
    pub kind: AssetKind,
    /// False when loaded and evicted within the same step before the caller
    /// could observe a resident asset. Release an existing GPU mapping only
    /// when one was created; the renderer owns the handle and actual release.
    pub previously_resident: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ResolverReport {
    /// Newly decoded assets that remain resident after the step.
    pub loaded: Vec<AssetId>,
    pub evicted: Vec<AssetEviction>,
    pub failed: Vec<(AssetId, EngineError)>,
}

/// Time-sliced priority loader backed by an immutable, in-memory pack.
/// No network/disk IO occurs on step: PakReader already owns the archive.
#[derive(Debug)]
pub struct PakStreamingResolver {
    bundle: PakSceneBundle,
    loader: StreamingLoader,
    resident: BTreeMap<AssetId, CookedAsset>,
}

impl PakStreamingResolver {
    pub fn new(bundle: PakSceneBundle, budget_bytes: u64) -> Self {
        Self {
            bundle,
            loader: StreamingLoader::new(budget_bytes),
            resident: BTreeMap::new(),
        }
    }
    pub fn bundle(&self) -> &PakSceneBundle {
        &self.bundle
    }
    pub fn budget_bytes(&self) -> u64 {
        self.loader.budget().budget_bytes()
    }
    pub fn used_bytes(&self) -> u64 {
        self.loader.budget().used_bytes()
    }
    pub fn resident_count(&self) -> usize {
        self.resident.len()
    }
    pub fn pending_count(&self) -> usize {
        self.loader.pending_count()
    }
    pub fn asset(&self, id: AssetId) -> Option<&CookedAsset> {
        self.resident.get(&id)
    }
    pub fn ref_count(&self, id: AssetId) -> u32 {
        self.loader.ref_count(id)
    }
    pub fn request(&mut self, id: AssetId, priority: i32) -> EngineResult<()> {
        let entry = self.bundle.entry(id).ok_or_else(|| missing(id))?;
        self.loader.enqueue(id, priority, entry.len);
        Ok(())
    }
    pub fn cancel(&mut self, id: AssetId) -> bool {
        self.loader.cancel(id)
    }

    fn reconcile(&mut self, report: crate::StepReport) -> ResolverReport {
        let new: BTreeSet<_> = report.loaded.iter().copied().collect();
        let evicted = report
            .evicted
            .into_iter()
            .filter_map(|id| {
                self.resident.remove(&id)?;
                let kind = self.bundle.entry(id)?.kind;
                Some(AssetEviction {
                    id,
                    kind,
                    previously_resident: !new.contains(&id),
                })
            })
            .collect();
        let loaded = report
            .loaded
            .into_iter()
            .filter(|id| self.resident.contains_key(id))
            .collect();
        ResolverReport {
            loaded,
            evicted,
            failed: report.failed,
        }
    }

    pub fn step(&mut self, max_count: usize) -> ResolverReport {
        // Enforce residency after each decoded item rather than retaining the
        // entire batch before eviction. A transient load is not GPU-visible.
        let mut report = ResolverReport::default();
        let mut new = BTreeSet::new();
        for _ in 0..max_count {
            if self.loader.pending_count() == 0 {
                break;
            }
            let bundle = &self.bundle;
            let resident = &mut self.resident;
            let step = self.loader.step(1, |id| {
                let (asset, bytes) = bundle.decode_charged(id)?;
                resident.insert(id, asset);
                Ok(bytes)
            });
            for &id in &step.loaded {
                new.insert(id);
            }
            let step = self.reconcile(step);
            report.loaded.extend(step.loaded);
            report.failed.extend(step.failed);
            report.evicted.extend(step.evicted.into_iter().map(|mut e| {
                if new.contains(&e.id) {
                    e.previously_resident = false;
                }
                e
            }));
        }
        report.loaded.retain(|id| self.resident.contains_key(id));
        report
    }
    /// Retains a previously loaded asset. For an atomic load-and-pin operation
    /// across a group, use transition_pins instead.
    pub fn acquire(&mut self, id: AssetId) -> EngineResult<u32> {
        self.loader.acquire(id)
    }
    pub fn release(&mut self, id: AssetId) -> EngineResult<ResolverReport> {
        self.loader.release(id)?;
        Ok(self.enforce_budget())
    }

    pub fn set_budget(&mut self, bytes: u64) -> ResolverReport {
        self.loader.budget_mut().set_budget_bytes(bytes);
        self.enforce_budget()
    }

    fn enforce_budget(&mut self) -> ResolverReport {
        let evicted = self.loader.evict_to_budget();
        self.reconcile(crate::StepReport {
            evicted,
            ..Default::default()
        })
    }

    /// Atomically replace reference counts. Repeated IDs represent independent
    /// owners (e.g. two chunks). All errors are checked before pins, cache or
    /// queue mutation. If the final pinned working set exceeds the budget this
    /// operation fails without evicting or displacing existing owners.
    pub fn transition_pins(
        &mut self,
        release: &[AssetId],
        acquire: &[AssetId],
    ) -> EngineResult<ResolverReport> {
        let mut deltas: BTreeMap<AssetId, (u32, u32)> = BTreeMap::new();
        let overflow = || EngineError::OutOfCapacity("pin count overflow".into());
        for &id in release {
            let d = &mut deltas.entry(id).or_default().0;
            *d = d.checked_add(1).ok_or_else(overflow)?;
        }
        for &id in acquire {
            let d = &mut deltas.entry(id).or_default().1;
            *d = d.checked_add(1).ok_or_else(overflow)?;
        }
        let mut final_counts = BTreeMap::new();
        for (&id, &(removed, added)) in &deltas {
            let final_count = self
                .ref_count(id)
                .checked_sub(removed)
                .ok_or_else(|| EngineError::InvalidArgument(format!("pin underflow for {id}")))?
                .checked_add(added)
                .ok_or_else(overflow)?;
            final_counts.insert(id, final_count);
        }
        let mut pinned = 0u128;
        for &id in self.resident.keys() {
            if final_counts
                .get(&id)
                .copied()
                .unwrap_or_else(|| self.ref_count(id))
                > 0
            {
                pinned += u128::from(
                    self.loader
                        .budget()
                        .size_of(id)
                        .ok_or_else(|| missing(id))?,
                );
            }
        }
        let mut staged = BTreeMap::new();
        for (&id, &count) in &final_counts {
            if count > 0 && !self.resident.contains_key(&id) {
                let minimum = self
                    .bundle
                    .entry(id)
                    .ok_or_else(|| missing(id))?
                    .len
                    .saturating_add(64);
                if pinned + u128::from(minimum) > u128::from(self.budget_bytes()) {
                    return Err(EngineError::OutOfCapacity(
                        "pinned asset group exceeds residency budget".into(),
                    ));
                }
                let (asset, bytes) = self.bundle.decode_charged(id)?;
                pinned += u128::from(bytes);
                if pinned > u128::from(self.budget_bytes()) && !acquire.is_empty() {
                    return Err(EngineError::OutOfCapacity(
                        "pinned asset group exceeds residency budget".into(),
                    ));
                }
                staged.insert(id, (asset, bytes));
            }
        }
        if pinned > u128::from(self.budget_bytes()) && !acquire.is_empty() {
            return Err(EngineError::OutOfCapacity(
                "pinned asset group exceeds residency budget".into(),
            ));
        }
        // The immutable pack resolver has no hot-removal state. Preflight above
        // guarantees every release/acquire counter mutation below is valid.
        for (&id, &(removed, _)) in &deltas {
            for _ in 0..removed {
                self.loader.release(id)?;
            }
        }
        let mut report = crate::StepReport::default();
        for (id, (asset, bytes)) in staged {
            self.loader.insert_resident(id, bytes);
            self.resident.insert(id, asset);
            report.loaded.push(id);
        }
        for (&id, &(_, added)) in &deltas {
            for _ in 0..added {
                self.loader.acquire(id)?;
            }
        }
        report.evicted = self.loader.evict_to_budget();
        Ok(self.reconcile(report))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AnimationAssetBinding, JointAnimChannel, MeshVertex, PakWriter, SceneNodeBinding,
        SkeletonJoint, TexturePixelFormat, encode_animation, encode_heightfield, encode_material,
        encode_mesh, encode_scene_bindings, encode_skeleton, encode_texture,
    };

    fn entry(w: &mut PakWriter, path: &str, kind: AssetKind, data: Vec<u8>) -> AssetId {
        let id = AssetId::from_path(path);
        w.add_entry(id, kind, path, data).unwrap();
        id
    }

    fn fixture() -> (PakSceneBundle, [AssetId; 9]) {
        let mut w = PakWriter::new();
        let verts = vec![
            MeshVertex {
                weights: [1.0, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            3
        ];
        let base = MeshAssetChunk {
            name: "base".into(),
            vertices: verts,
            indices: vec![0, 1, 2, 0, 2, 1],
            material_index: 0,
            bounds_center: [0.0; 3],
            bounds_radius: 1.0,
            skinned: true,
        };
        let lod = MeshAssetChunk {
            indices: vec![0, 1, 2],
            ..base.clone()
        };
        let base = entry(
            &mut w,
            "base.ppmesh",
            AssetKind::Mesh,
            encode_mesh(&base).unwrap(),
        );
        let lod = entry(
            &mut w,
            "lod.ppmesh",
            AssetKind::Mesh,
            encode_mesh(&lod).unwrap(),
        );
        let tex = TextureAssetChunk {
            width: 2,
            height: 2,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips: vec![vec![255; 16], vec![255; 4]],
        };
        let tex = entry(
            &mut w,
            "color.pptex",
            AssetKind::Texture,
            encode_texture(&tex).unwrap(),
        );
        let mat = MaterialAssetChunk {
            albedo: Some(tex),
            ..Default::default()
        };
        let mat = entry(
            &mut w,
            "mat.ppmat",
            AssetKind::Material,
            encode_material(&mat).unwrap(),
        );
        let rig = SkeletonAssetChunk {
            name: "rig".into(),
            joints: vec![SkeletonJoint::default()],
        };
        let rig = entry(
            &mut w,
            "rig.ppsk",
            AssetKind::Skeleton,
            encode_skeleton(&rig).unwrap(),
        );
        let clip = AnimationClipChunk {
            name: "move".into(),
            duration_sec: 1.0,
            channels: vec![JointAnimChannel {
                joint_index: 0,
                translation_times: vec![0.0, 1.0],
                translations: vec![[0.0; 3], [1.0, 0.0, 0.0]],
                rotation_times: vec![],
                rotations: vec![],
                scale_times: vec![],
                scales: vec![],
            }],
        };
        let clip = entry(
            &mut w,
            "move.ppan",
            AssetKind::Animation,
            encode_animation(&clip).unwrap(),
        );
        let script = entry(
            &mut w,
            "scripts/main.luau",
            AssetKind::Script,
            b"return 42".to_vec(),
        );
        let h = entry(
            &mut w,
            "ground.ppfh",
            AssetKind::Heightfield,
            encode_heightfield(2, 2, &[0.0; 4]).unwrap(),
        );
        let bindings = SceneAssetBindings {
            meshes: vec![MeshAssetBinding {
                mesh: base,
                material: mat,
                lods: vec![lod],
            }],
            nodes: vec![SceneNodeBinding {
                node_index: 1,
                meshes: vec![base],
                skeleton: Some(rig),
            }],
            skeletons: vec![rig],
            animations: vec![AnimationAssetBinding {
                clip,
                skeleton: rig,
            }],
        };
        let binding = entry(
            &mut w,
            "model.gltf.ppbindings",
            AssetKind::Scene,
            encode_scene_bindings(&bindings).unwrap(),
        );
        let malformed = entry(
            &mut w,
            "bad.ppmesh",
            AssetKind::Mesh,
            b"not a mesh".to_vec(),
        );
        assert_ne!(malformed, base);
        (
            PakSceneBundle::from_bytes(Arc::from(w.finish().unwrap())).unwrap(),
            [base, lod, mat, tex, rig, clip, script, h, binding],
        )
    }

    #[test]
    fn cooked_bundle_resolves_lod_material_texture_rig_clip_and_script_lazily() {
        let (bundle, [base, lod, mat, tex, rig, clip, script, h, binding]) = fixture();
        assert_eq!(bundle.bindings().count(), 1);
        bundle.verify_bindings().unwrap();
        assert_eq!(bundle.select_mesh(base, 9.99, &[10.0]).unwrap().mesh, base);
        let selected = bundle.select_mesh(base, 10.0, &[10.0]).unwrap();
        assert_eq!(
            (selected.mesh, selected.material, selected.level),
            (lod, mat, 1)
        );
        for (distance, thresholds) in [
            (f64::NAN, vec![10.0]),
            (-1.0, vec![10.0]),
            (1.0, vec![]),
            (1.0, vec![f64::INFINITY]),
            (1.0, vec![0.0]),
        ] {
            assert!(bundle.select_mesh(base, distance, &thresholds).is_err());
        }
        let deps = bundle.mesh_dependencies(selected).unwrap();
        assert_eq!(
            deps.iter().copied().collect::<BTreeSet<_>>(),
            BTreeSet::from([lod, mat, tex, rig])
        );
        let mut r = PakStreamingResolver::new(bundle, 1_000_000);
        assert_eq!(r.resident_count(), 0);
        let ids = [lod, mat, tex, rig, clip, script, h, binding];
        let report = r.transition_pins(&[], &ids).unwrap();
        assert_eq!(report.loaded.len(), 8);
        assert_eq!(r.ref_count(lod), 1);
        assert!(matches!(r.asset(lod),Some(CookedAsset::Mesh(m)) if m.indices.len()==3));
        assert!(matches!(r.asset(tex),Some(CookedAsset::Texture(t)) if t.mips.len()==2));
        assert!(matches!(r.asset(mat),Some(CookedAsset::Material(m)) if m.albedo==Some(tex)));
        assert!(matches!(r.asset(rig),Some(CookedAsset::Skeleton(s)) if s.joints.len()==1));
        assert!(matches!(r.asset(clip),Some(CookedAsset::Animation(a)) if a.duration_sec==1.0));
        assert!(matches!(r.asset(script),Some(CookedAsset::Script(s)) if s=="return 42"));
        assert!(matches!(r.asset(h),Some(CookedAsset::Heightfield(h)) if h.width==2));
        assert!(matches!(
            r.asset(binding),
            Some(CookedAsset::SceneBindings(_))
        ));
        assert!(r.asset(base).is_none());
        assert!(r.set_budget(0).evicted.is_empty());
        let report = r.transition_pins(&ids, &[]).unwrap();
        assert_eq!(report.evicted.len(), 8);
        assert!(report.evicted.iter().all(|e| e.previously_resident));
        assert_eq!(r.used_bytes(), 0);
    }

    #[test]
    fn resolver_reports_transient_eviction_and_preserves_atomic_shared_pins() {
        let (bundle, _) = fixture();
        let mut w = PakWriter::new();
        let a = entry(&mut w, "a.luau", AssetKind::Script, b"a".to_vec());
        let b = entry(&mut w, "b.luau", AssetKind::Script, b"b".to_vec());
        let c = entry(&mut w, "c.luau", AssetKind::Script, b"c".to_vec());
        let bad = entry(&mut w, "bad.luau", AssetKind::Script, vec![0xff]);
        let mut r = PakStreamingResolver::new(
            PakSceneBundle::from_bytes(Arc::from(w.finish().unwrap())).unwrap(),
            65,
        );
        r.request(a, 10).unwrap();
        r.request(b, 10).unwrap();
        let report = r.step(2);
        assert_eq!(report.loaded, [b]);
        assert_eq!(
            report.evicted,
            [AssetEviction {
                id: a,
                kind: AssetKind::Script,
                previously_resident: false
            }]
        );
        r.request(c, 10).unwrap();
        let report = r.step(1);
        assert_eq!(
            report.evicted,
            [AssetEviction {
                id: b,
                kind: AssetKind::Script,
                previously_resident: true
            }]
        );
        r.transition_pins(&[], &[c, c]).unwrap();
        assert_eq!(r.ref_count(c), 2);
        r.transition_pins(&[c], &[]).unwrap();
        assert_eq!(r.ref_count(c), 1);
        assert!(r.transition_pins(&[], &[a]).is_err());
        assert!(r.transition_pins(&[c], &[bad]).is_err());
        assert_eq!(r.ref_count(c), 1);
        assert!(r.asset(c).is_some());
        assert!(r.asset(bad).is_none());
        let report = r.transition_pins(&[c], &[a]).unwrap();
        assert_eq!(report.loaded, [a]);
        assert_eq!(report.evicted[0].id, c);
        r.request(b, 10).unwrap();
        let report = r.step(1);
        assert!(report.loaded.is_empty());
        assert_eq!(
            report.evicted,
            [AssetEviction {
                id: b,
                kind: AssetKind::Script,
                previously_resident: false
            }]
        );
        assert_eq!(r.ref_count(a), 1);
        assert!(r.set_budget(0).evicted.is_empty());
        assert_eq!(r.release(a).unwrap().evicted[0].id, a);
        assert_eq!(r.used_bytes(), 0);
        // Lazy bundle construction accepts an unrelated malformed typed payload,
        // and requesting it produces a failed decode without cache corruption.
        let mut r = PakStreamingResolver::new(bundle, 1_000_000);
        let bad = AssetId::from_path("bad.ppmesh");
        r.request(bad, 0).unwrap();
        let report = r.step(1);
        assert_eq!(report.failed[0].0, bad);
        assert_eq!(r.resident_count(), 0);
    }
    #[test]
    fn pin_transition_preflights_every_payload_and_verified_graphs_reject_wrong_color() {
        let mut w = PakWriter::new();
        for (id, bytes) in [
            (AssetId(1), b"old".to_vec()),
            (AssetId(2), b"new".to_vec()),
            (AssetId(3), vec![0xff]),
        ] {
            w.add_entry(id, AssetKind::Script, format!("{id}.luau"), bytes)
                .unwrap();
        }
        let mut r = PakStreamingResolver::new(
            PakSceneBundle::from_bytes(Arc::from(w.finish().unwrap())).unwrap(),
            1000,
        );
        r.transition_pins(&[], &[AssetId(1)]).unwrap();
        r.request(AssetId(2), 10).unwrap();
        let before = r.used_bytes();
        assert!(
            r.transition_pins(&[AssetId(1)], &[AssetId(2), AssetId(3)])
                .is_err()
        );
        assert_eq!(r.used_bytes(), before);
        assert_eq!(r.ref_count(AssetId(1)), 1);
        assert!(r.asset(AssetId(2)).is_none());
        assert_eq!(r.pending_count(), 1);

        let mut w = PakWriter::new();
        let texture = entry(
            &mut w,
            "linear.pptex",
            AssetKind::Texture,
            encode_texture(&TextureAssetChunk {
                width: 1,
                height: 1,
                format: TexturePixelFormat::Rgba8Unorm,
                mips: vec![vec![255; 4]],
            })
            .unwrap(),
        );
        let material = entry(
            &mut w,
            "mat.ppmat",
            AssetKind::Material,
            encode_material(&MaterialAssetChunk {
                albedo: Some(texture),
                ..Default::default()
            })
            .unwrap(),
        );
        let mesh = entry(
            &mut w,
            "mesh.ppmesh",
            AssetKind::Mesh,
            encode_mesh(&MeshAssetChunk {
                name: "mesh".into(),
                vertices: vec![MeshVertex::default(); 3],
                indices: vec![0, 1, 2],
                material_index: 0,
                bounds_center: [0.; 3],
                bounds_radius: 1.,
                skinned: false,
            })
            .unwrap(),
        );
        let table = SceneAssetBindings {
            meshes: vec![MeshAssetBinding {
                mesh,
                material,
                lods: vec![],
            }],
            ..Default::default()
        };
        entry(
            &mut w,
            "mesh.ppbindings",
            AssetKind::Scene,
            encode_scene_bindings(&table).unwrap(),
        );
        let b = PakSceneBundle::from_bytes(Arc::from(w.finish().unwrap())).unwrap();
        // Lazy construction checks typed reference kinds, not texture payloads.
        assert!(b.verify_bindings().is_err());
        assert!(b.dependency_closure(&[mesh]).is_err());
    }
}
