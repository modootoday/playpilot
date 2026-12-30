//! Upload and release of [`CookedScene`]s.

use pp_assets::{MaterialAssetChunk, MeshAssetChunk};
use pp_base::{EngineResult, Mat4};

use super::GpuSceneRenderer;
use super::material::MaterialMaps;
use super::types::{
    GpuMeshId, GpuSkinnedMeshId, GpuTextureSetId, PbrMaterial, SceneDrawItem, SkinnedDrawItem,
};
use crate::cooked::{CookedPart, CookedScene, CookedTextures};
use crate::mesh::MeshData;
use crate::skinning::SkinnedMeshData;

impl PbrMaterial {
    /// Takes over the factors of a cooked material whose maps were uploaded as `textures`.
    pub fn from_cooked(material: &MaterialAssetChunk, textures: Option<GpuTextureSetId>) -> Self {
        let [r, g, b, _] = material.base_color_factor;
        Self {
            base_color: [r, g, b],
            metallic: material.metallic_factor,
            roughness: material.roughness_factor,
            emissive: material.emissive_factor,
            normal_scale: material.normal_scale,
            textures,
        }
    }
}

/// Uploaded detail levels of a cooked mesh, the finest first.
#[derive(Debug, Clone, PartialEq)]
pub enum GpuCookedMesh {
    /// Rigid mesh.
    Static(Vec<GpuMeshId>),
    /// Mesh moved by the joints of a skeleton.
    Skinned {
        /// Detail levels.
        levels: Vec<GpuSkinnedMeshId>,
        /// Index into [`CookedScene::rigs`].
        rig: usize,
        /// Number of joints in that skeleton.
        joints: u32,
    },
}

/// Uploaded mesh of a [`GpuCookedScene`] and its material.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuCookedPart {
    /// Detail levels on the GPU.
    pub mesh: GpuCookedMesh,
    /// Index into [`GpuCookedScene::materials`].
    pub material: u32,
    /// Where to draw a rigid mesh in the space of the scene.
    pub nodes: Vec<Mat4>,
}

/// Everything that one [`CookedScene`] occupies on the GPU.
///
/// Draws need its materials in the renderer. Install [`materials`](Self::materials) with
/// [`GpuSceneRenderer::set_materials`], after those of other scenes if there are any, and pass
/// the position of the first one as `first_material`.
#[derive(Debug, PartialEq, Default)]
#[must_use = "dropping a scene does not free its GPU memory; release it instead"]
pub struct GpuCookedScene {
    /// Uploaded meshes in the order of [`CookedScene::parts`].
    pub parts: Vec<GpuCookedPart>,
    /// Materials in the order of [`CookedScene::materials`].
    pub materials: Vec<PbrMaterial>,
    texture_sets: Vec<GpuTextureSetId>,
}

impl GpuCookedScene {
    /// Draws every rigid mesh on all of its nodes, with the scene at `model`, in detail `level` or the coarsest that exists.
    pub fn static_draws(
        &self,
        model: Mat4,
        first_material: u32,
        level: usize,
    ) -> impl Iterator<Item = SceneDrawItem> {
        self.parts.iter().flat_map(move |part| {
            let mesh = match &part.mesh {
                GpuCookedMesh::Static(levels) => levels.get(level).or(levels.last()),
                GpuCookedMesh::Skinned { .. } => None,
            };
            let material = first_material.saturating_add(part.material);
            mesh.into_iter().flat_map(move |&mesh| {
                part.nodes.iter().map(move |&node| {
                    SceneDrawItem::new(mesh, model * node).with_pbr_material(material)
                })
            })
        })
    }

    /// Draws every mesh on skeleton `rig` at `model`, with the skin matrices that start at
    /// `bone_offset` of the frame.
    pub fn skinned_draws(
        &self,
        rig: usize,
        model: Mat4,
        bone_offset: u32,
        first_material: u32,
        level: usize,
    ) -> impl Iterator<Item = SkinnedDrawItem> {
        self.parts.iter().filter_map(move |part| match &part.mesh {
            GpuCookedMesh::Skinned {
                levels,
                rig: own,
                joints,
            } if *own == rig => {
                let mesh = *levels.get(level).or(levels.last())?;
                let material = first_material.saturating_add(part.material);
                let mut draw = SkinnedDrawItem::new(mesh, model).with_pbr_material(material);
                draw.bone_offset = bone_offset;
                draw.bone_count = *joints;
                Some(draw)
            }
            _ => None,
        })
    }
}

impl GpuSceneRenderer {
    /// Uploads a decoded rigid `.ppmesh`, to be drawn with a [`PbrMaterial`].
    pub fn upload_cooked_mesh(&mut self, mesh: &MeshAssetChunk) -> EngineResult<GpuMeshId> {
        self.upload_mesh(&MeshData::from(mesh))
    }

    /// Uploads a decoded skinned `.ppmesh` for a skeleton with `joints` joints.
    pub fn upload_cooked_skinned_mesh(
        &mut self,
        mesh: &MeshAssetChunk,
        joints: usize,
    ) -> EngineResult<GpuSkinnedMeshId> {
        self.upload_skinned_mesh_with_bones(&SkinnedMeshData::from(mesh), joints)
    }

    /// Uploads the `.pptex` maps of a cooked material with the mips they were cooked with.
    pub fn upload_cooked_textures(
        &mut self,
        textures: &CookedTextures<'_>,
    ) -> EngineResult<GpuTextureSetId> {
        let maps = MaterialMaps::authored(&self.device, &self.queue, textures.maps())?;
        self.insert_texture_set(maps, textures.coverage, textures.emissive.is_some())
    }

    /// Makes room for the maps of a cooked material, whose texels are written later.
    pub(super) fn allocate_cooked_textures(
        &mut self,
        textures: &CookedTextures<'_>,
    ) -> EngineResult<GpuTextureSetId> {
        let maps = MaterialMaps::allocate(&self.device, &self.queue, textures.maps())?;
        self.insert_texture_set(maps, textures.coverage, textures.emissive.is_some())
    }

    /// Uploads a whole scene. After an error nothing of it stays on the GPU.
    pub fn upload_cooked_scene(&mut self, scene: &CookedScene) -> EngineResult<GpuCookedScene> {
        let mut uploaded = GpuCookedScene::default();
        match self.fill_cooked_scene(scene, &mut uploaded) {
            Ok(()) => Ok(uploaded),
            Err(error) => {
                self.release_cooked_scene(uploaded)?;
                Err(error)
            }
        }
    }

    fn fill_cooked_scene(
        &mut self,
        scene: &CookedScene,
        uploaded: &mut GpuCookedScene,
    ) -> EngineResult<()> {
        for textures in &scene.textures {
            let set = self.upload_cooked_textures(textures)?;
            uploaded.texture_sets.push(set);
        }
        for material in &scene.materials {
            let textures = match material.textures {
                Some(index) => Some(*uploaded.texture_sets.get(index).ok_or_else(dangling)?),
                None => None,
            };
            let material = PbrMaterial::from_cooked(&material.chunk, textures);
            uploaded.materials.push(material);
        }
        for part in &scene.parts {
            self.upload_part(scene, part, uploaded)?;
        }
        Ok(())
    }

    /// Uploads the levels one by one into `uploaded`, so that an error leaves none behind.
    fn upload_part(
        &mut self,
        scene: &CookedScene,
        part: &CookedPart,
        uploaded: &mut GpuCookedScene,
    ) -> EngineResult<()> {
        if part.material >= scene.materials.len() {
            return Err(dangling());
        }
        let joints = match part.rig {
            Some(rig) => Some(
                scene
                    .rigs
                    .get(rig)
                    .ok_or_else(dangling)?
                    .skeleton
                    .joints
                    .len(),
            ),
            None => None,
        };
        let mut levels = Vec::with_capacity(part.levels.len());
        let mut skinned_levels = Vec::new();
        let result = part.levels.iter().try_for_each(|level| {
            match joints {
                Some(joints) => {
                    skinned_levels.push(self.upload_cooked_skinned_mesh(level, joints)?);
                }
                None => levels.push(self.upload_cooked_mesh(level)?),
            }
            Ok(())
        });
        let mesh = match (part.rig, joints) {
            (Some(rig), Some(joints)) => GpuCookedMesh::Skinned {
                levels: skinned_levels,
                rig,
                joints: joints as u32,
            },
            _ => GpuCookedMesh::Static(levels),
        };
        uploaded.parts.push(GpuCookedPart {
            mesh,
            material: part.material as u32,
            nodes: part.nodes.clone(),
        });
        result
    }

    /// Frees all meshes and textures of a scene.
    ///
    /// Everything is attempted even if something was released before; the first such error is
    /// returned. Replace its materials with [`set_materials`](Self::set_materials) as well.
    pub fn release_cooked_scene(&mut self, scene: GpuCookedScene) -> EngineResult<()> {
        let mut result = Ok(());
        for part in scene.parts {
            match part.mesh {
                GpuCookedMesh::Static(levels) => {
                    for id in levels {
                        result = result.and(self.release_mesh(id));
                    }
                }
                GpuCookedMesh::Skinned { levels, .. } => {
                    for id in levels {
                        result = result.and(self.release_skinned_mesh(id));
                    }
                }
            }
        }
        for id in scene.texture_sets {
            result = result.and(self.release_texture_set(id));
        }
        result
    }
}

fn dangling() -> pp_base::EngineError {
    pp_base::EngineError::InvalidArgument("cooked scene refers to a missing entry".into())
}
