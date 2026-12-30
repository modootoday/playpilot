//! Loads pinned CC0 glTF models into the renderer with their authored PBR textures.

use std::path::{Path, PathBuf};

use pp_assets::{
    AnimationClipChunk, MeshAssetChunk, SkeletonAssetChunk, TextureAssetChunk,
    evaluate_skin_matrices,
};
use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3};
use pp_cook::{CookedGltfScene, cook_gltf_file};
use pp_render::{
    GpuMeshId, GpuSceneRenderer, GpuSkinnedMeshId, GpuTextureSetId, HUMANOID_BONE_COUNT,
    MaterialTextures, MeshData, PbrVertex, SceneDrawItem, SkinnedDrawItem, SkinnedMeshData,
    SkinnedVertex, SurfaceLobe,
};

/// Texture name stem of every FlightHelmet material, in glTF material order.
const HELMET_MATERIALS: [&str; 6] = [
    "RubberWood",
    "RubberWood",
    "GlassPlastic",
    "MetalParts",
    "LeatherParts",
    "Lenses",
];
/// Roughness factor shared by the rigged character palette material.
const CHARACTER_ROUGHNESS: f32 = 0.55;

/// Resolves a path inside the pinned `third_party` submodules.
pub(crate) fn third_party(relative: &str) -> EngineResult<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(|root| root.join("third_party").join(relative))
        .ok_or_else(|| EngineError::Internal("failed to locate workspace root".into()))
}

/// Axis-aligned bounds of a loaded model in its own space.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    fn of(meshes: &[MeshAssetChunk]) -> EngineResult<Self> {
        let mut points = meshes.iter().flat_map(|mesh| &mesh.vertices).map(|v| v.pos);
        let first = points
            .next()
            .map(Vec3::from_array)
            .ok_or_else(|| EngineError::InvalidArgument("model has no vertices".into()))?;
        let start = Self {
            min: first,
            max: first,
        };
        Ok(points.map(Vec3::from_array).fold(start, |b, p| Self {
            min: b.min.min(p),
            max: b.max.max(p),
        }))
    }

    /// Scales the model to `height` and stands it on `base`, turned by `yaw`.
    fn stand(&self, base: Vec3, yaw: f32, height: f32) -> Mat4 {
        let foot = Vec3::new(
            (self.min.x + self.max.x) * 0.5,
            self.min.y,
            (self.min.z + self.max.z) * 0.5,
        );
        let scale = height / (self.max.y - self.min.y).max(1e-4);
        Mat4::from_scale_rotation_translation(Vec3::splat(scale), Quat::from_rotation_y(yaw), base)
            * Mat4::from_translation(-foot)
    }
}

fn find_texture<'a>(
    scene: &'a CookedGltfScene,
    stem: &str,
    map: &str,
) -> Option<&'a TextureAssetChunk> {
    let name = |s: &str| s.to_ascii_lowercase();
    scene
        .textures
        .iter()
        .find(|t| name(&t.name).contains(&name(stem)) && name(&t.name).ends_with(&name(map)))
        .map(|t| &t.chunk)
}

/// Static FlightHelmet split into one mesh per authored material.
pub(crate) struct Helmet {
    parts: Vec<(GpuMeshId, SurfaceLobe)>,
    bounds: Bounds,
    /// Total triangle count.
    pub(crate) triangles: usize,
    /// Number of authored texture maps.
    pub(crate) textures: usize,
}

impl Helmet {
    /// Cooks and uploads the 2K FlightHelmet.
    pub(crate) fn load(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
        let path = third_party("gltf-sample-assets/Models/FlightHelmet/glTF/FlightHelmet.gltf")?;
        let scene = cook_gltf_file(&path)?;
        let mut sets: Vec<(&str, GpuTextureSetId)> = Vec::new();
        let mut parts = Vec::with_capacity(scene.meshes.len());
        for mesh in &scene.meshes {
            let stem = HELMET_MATERIALS
                .get(mesh.material_index as usize)
                .copied()
                .ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "unexpected FlightHelmet material {}",
                        mesh.material_index
                    ))
                })?;
            let set = match sets.iter().find(|(name, _)| *name == stem) {
                Some((_, set)) => *set,
                None => {
                    let base_color = find_texture(&scene, stem, "BaseColor").ok_or_else(|| {
                        EngineError::Internal(format!("FlightHelmet lacks {stem} base color"))
                    })?;
                    let set = renderer.upload_texture_set(&MaterialTextures {
                        base_color,
                        normal: find_texture(&scene, stem, "Normal"),
                        occlusion_roughness_metallic: find_texture(
                            &scene,
                            stem,
                            "OcclusionRoughMetal",
                        ),
                        emissive: None,
                    })?;
                    sets.push((stem, set));
                    set
                }
            };
            let vertices = mesh.vertices.iter().map(|v| {
                let factors = [v.uv[0], v.uv[1], 1.0, 1.0];
                PbrVertex::new(v.pos, v.normal, [1.0; 4], factors, [0.0; 3], 1.0)
            });
            let id = renderer.upload_mesh(&MeshData {
                vertices: vertices.collect(),
                indices: mesh.indices.clone(),
            })?;
            renderer.set_mesh_textures(id, Some(set))?;
            let lobe = match stem {
                "Lenses" | "GlassPlastic" => SurfaceLobe::Clearcoat,
                _ => SurfaceLobe::Standard,
            };
            parts.push((id, lobe));
        }
        Ok(Self {
            parts,
            bounds: Bounds::of(&scene.meshes)?,
            triangles: scene.meshes.iter().map(|m| m.indices.len() / 3).sum(),
            textures: scene.textures.len(),
        })
    }

    /// Draws the helmet `height` meters tall, standing on `base`.
    pub(crate) fn draws(
        &self,
        base: Vec3,
        yaw: f32,
        height: f32,
    ) -> impl Iterator<Item = SceneDrawItem> {
        let model = self.bounds.stand(base, yaw, height);
        self.parts
            .iter()
            .map(move |(mesh, lobe)| SceneDrawItem::new(*mesh, model).with_lobe(*lobe))
    }
}

/// Rigged glTF character with its animation clips.
pub(crate) struct Character {
    mesh: GpuSkinnedMeshId,
    skeleton: SkeletonAssetChunk,
    clips: Vec<AnimationClipChunk>,
    bounds: Bounds,
    /// Total triangle count.
    pub(crate) triangles: usize,
}

impl Character {
    /// Cooks and uploads one of the rigged blocky characters by file stem.
    pub(crate) fn load(renderer: &mut GpuSceneRenderer, stem: &str) -> EngineResult<Self> {
        let path = third_party(&format!("cc0-rigged-characters/GLB/{stem}.glb"))?;
        let mut scene = cook_gltf_file(&path)?;
        let missing = |part: &str| EngineError::InvalidArgument(format!("{stem} has no {part}"));
        let skeleton = scene.skeletons.pop().ok_or_else(|| missing("skeleton"))?;
        let chunk = scene.meshes.first().ok_or_else(|| missing("mesh"))?;
        let base_color =
            find_texture(&scene, "palette", "palette").ok_or_else(|| missing("palette"))?;
        let set = renderer.upload_texture_set(&MaterialTextures {
            base_color,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: find_texture(&scene, "palette", "emissive"),
        })?;
        let vertices = chunk.vertices.iter().map(|v| SkinnedVertex {
            pos: v.pos,
            normal: v.normal,
            tangent: v.tangent,
            uv: v.uv,
            color: [1.0; 4],
            rough_metal_mat_ao: [CHARACTER_ROUGHNESS, 0.0, 0.0, 1.0],
            emissive: [0.0; 3],
            joints: v.joints.map(u32::from),
            weights: v.weights,
        });
        let data = SkinnedMeshData {
            vertices: vertices.collect(),
            indices: chunk.indices.clone(),
            // Cooked skin matrices already include the inverse bind pose.
            bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
        };
        let mesh = renderer.upload_skinned_mesh_with_bones(&data, skeleton.joints.len())?;
        renderer.set_skinned_mesh_textures(mesh, Some(set))?;
        Ok(Self {
            mesh,
            skeleton,
            bounds: Bounds::of(&scene.meshes)?,
            triangles: data.indices.len() / 3,
            clips: scene.animations,
        })
    }

    /// Number of joints in the skeleton.
    pub(crate) fn joints(&self) -> usize {
        self.skeleton.joints.len()
    }

    /// Length of the named clip in seconds.
    pub(crate) fn clip_duration(&self, name: &str) -> EngineResult<f32> {
        self.clip(name).map(|clip| clip.duration_sec)
    }

    fn clip(&self, name: &str) -> EngineResult<&AnimationClipChunk> {
        self.clips
            .iter()
            .find(|clip| clip.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| EngineError::InvalidArgument(format!("unknown animation clip '{name}'")))
    }

    /// Appends the pose of `clip` at `time_sec` to `bones` and returns the matching draw.
    pub(crate) fn pose(
        &self,
        clip: &str,
        time_sec: f32,
        placement: Placement,
        bones: &mut Vec<Mat4>,
    ) -> EngineResult<SkinnedDrawItem> {
        let matrices = evaluate_skin_matrices(&self.skeleton, Some(self.clip(clip)?), time_sec)?;
        let model = self
            .bounds
            .stand(placement.base, placement.yaw, placement.height);
        let mut draw = SkinnedDrawItem::new(self.mesh, model);
        draw.bone_offset = bones.len() as u32;
        draw.bone_count = matrices.len() as u32;
        bones.extend(matrices);
        Ok(draw)
    }
}

/// Where and how large a character stands.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placement {
    /// Ground position under the character.
    pub(crate) base: Vec3,
    /// Heading in radians; zero faces positive Z.
    pub(crate) yaw: f32,
    /// Bind-pose height in meters.
    pub(crate) height: f32,
}
