//! Loads pinned CC0 glTF models into the renderer with their authored PBR textures.

use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pp_anim::{JointPose, Rig, RigChannel, RigClip, RigJoint, RigPlayback, RiggedSkeletonPlayer};
use pp_assets::{AnimationClipChunk, MeshAssetChunk, SkeletonAssetChunk, TextureAssetChunk};
use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3};
use pp_cook::{CookedGltfScene, cook_gltf_file};
use pp_render::{
    GpuMeshId, GpuSceneRenderer, GpuSkinnedMeshId, GpuTextureSetId, HUMANOID_BONE_COUNT,
    HumanoidMeshConfig, MaterialAtlasId, MaterialTextures, MeshData, PbrVertex, SceneDrawItem,
    SkinnedDrawItem, SkinnedMeshData, SkinnedVertex, SurfaceCoverage, SurfaceLobe,
    build_heater_shield_mesh, build_skinned_humanoid_mesh, build_tapered_blade_mesh,
};

use crate::knight::FrameDraws;
use crate::plating::{Armor, paint_trim};
use crate::refine::{SmoothNormals, refine};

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

/// CC0 mannequin with 53 joints, including every finger, and 46 clips.
pub(crate) const MANNEQUIN: &str =
    "universal-animation-library/glTF/AnimationLibrary_Godot_Standard.gltf";

/// Uniform look of one glTF material that has no textures of its own.
struct Finish {
    color: [f32; 4],
    /// Roughness, metalness, and [`MaterialAtlasId`] layer.
    rough_metal_layer: [f32; 3],
}

/// Factors of the [`MANNEQUIN_ARMOR`] textures.
const MANNEQUIN_FINISH: [Finish; 2] = [
    Finish {
        color: [0.56, 0.58, 0.62, 1.0],
        rough_metal_layer: [0.62, 1.0, 0.0],
    },
    Finish {
        color: [0.46, 0.45, 0.44, 1.0],
        rough_metal_layer: [0.80, 1.0, 0.0],
    },
];
/// Plates for the body panels and mail for the joints between them.
const MANNEQUIN_ARMOR: [Armor; 2] = [Armor::Plate, Armor::Mail];

/// Look of one part of a [`Character::load_person`] model, by its mesh name.
struct PersonPart {
    name: &'static str,
    roughness: f32,
    lobe: SurfaceLobe,
}

const PERSON_PARTS: [PersonPart; 7] = [
    PersonPart::new("skin", 0.52, SurfaceLobe::Subsurface),
    PersonPart::new("eyes", 0.10, SurfaceLobe::Clearcoat),
    PersonPart::new("brows", 0.70, SurfaceLobe::Standard),
    PersonPart::new("lashes", 0.70, SurfaceLobe::Standard),
    PersonPart::new("hair", 0.92, SurfaceLobe::Standard),
    PersonPart::new("outfit", 0.82, SurfaceLobe::Cloth),
    PersonPart::new("shoes", 0.42, SurfaceLobe::Clearcoat),
];

impl PersonPart {
    const fn new(name: &'static str, roughness: f32, lobe: SurfaceLobe) -> Self {
        Self {
            name,
            roughness,
            lobe,
        }
    }

    fn of(mesh: &MeshAssetChunk) -> EngineResult<&'static Self> {
        PERSON_PARTS
            .iter()
            .find(|part| part.name == mesh.name)
            .ok_or_else(|| {
                EngineError::InvalidArgument(format!("unexpected character part '{}'", mesh.name))
            })
    }
}

/// Whether any texel of the full-size image is transparent.
fn has_holes(texture: &TextureAssetChunk) -> bool {
    texture.mips.first().is_some_and(|pixels| {
        let mut texels = pixels.as_chunks::<4>().0.iter();
        texels.any(|[.., alpha]| *alpha < 128)
    })
}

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
pub(crate) struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    /// Measures the vertices of `meshes`.
    pub(crate) fn of<'a>(
        meshes: impl IntoIterator<Item = &'a MeshAssetChunk>,
    ) -> EngineResult<Self> {
        let vertices = meshes.into_iter().flat_map(|mesh| &mesh.vertices);
        let mut points = vertices.map(|v| v.pos);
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
    pub(crate) fn stand(&self, base: Vec3, yaw: f32, height: f32) -> Mat4 {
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
                        coverage: SurfaceCoverage::Solid,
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

/// Item a character holds or wears, placed in the bind pose and moved by one joint.
struct Held {
    mesh: GpuMeshId,
    joint: usize,
    grip: Mat4,
}

/// Helm of the procedural knight as a rigid mesh for the plate textures.
fn helm_mesh() -> MeshData {
    const HEAD: u32 = 2;
    let mut body = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        primary_color: MANNEQUIN_FINISH[0].color,
        visor_emissive: [0.0; 3],
        ..HumanoidMeshConfig::default()
    });
    let on_head = |index: &u32| body.vertices[*index as usize].joints[0] == HEAD;
    let triangles = body.indices.as_chunks::<3>().0.iter();
    let helm = triangles.filter(|triangle| triangle.iter().all(on_head));
    body.indices = helm.flatten().copied().collect();
    Armor::Plate.dress(&mut body);
    let vertices = body.vertices.iter().map(|v| {
        let [rough, metal, _, ao] = v.rough_metal_mat_ao;
        // The textures multiply the roughness, so make up for their average.
        let surface = [v.uv[0], v.uv[1], (rough * 1.9).min(1.0), metal];
        PbrVertex::new(v.pos, v.normal, v.color, surface, v.emissive, ao)
    });
    MeshData {
        vertices: vertices.collect(),
        indices: body.indices,
    }
}

/// Prepares a cooked skeleton and its clips for playback.
pub(crate) fn cooked_rig(
    skeleton: &SkeletonAssetChunk,
    clips: &[AnimationClipChunk],
) -> EngineResult<Rig> {
    fn keys<const N: usize, T>(
        times: &[f32],
        values: &[[f32; N]],
        convert: fn([f32; N]) -> T,
    ) -> Vec<(f32, T)> {
        let values = values.iter().map(|value| convert(*value));
        times.iter().copied().zip(values).collect()
    }
    let joints = skeleton.joints.iter().map(|joint| RigJoint {
        name: joint.name.clone(),
        parent: joint.parent,
        rest: JointPose {
            translation: Vec3::from_array(joint.local_translation),
            rotation: Quat::from_array(joint.local_rotation),
            scale: Vec3::from_array(joint.local_scale),
        },
        inverse_bind: Mat4::from_cols_array(&joint.inverse_bind_matrix),
    });
    let clips = clips.iter().map(|clip| RigClip {
        name: clip.name.clone(),
        duration_sec: clip.duration_sec,
        channels: clip
            .channels
            .iter()
            .map(|channel| RigChannel {
                joint: channel.joint_index,
                translations: keys(
                    &channel.translation_times,
                    &channel.translations,
                    Vec3::from_array,
                ),
                rotations: keys(
                    &channel.rotation_times,
                    &channel.rotations,
                    Quat::from_array,
                ),
                scales: keys(&channel.scale_times, &channel.scales, Vec3::from_array),
            })
            .collect(),
    });
    Rig::new(joints.collect(), clips.collect())
}

/// Rigged glTF character with its animation clips.
pub(crate) struct Character {
    /// One mesh and its shading lobe per glTF material.
    meshes: Vec<(GpuSkinnedMeshId, SurfaceLobe)>,
    rig: Arc<Rig>,
    bounds: Bounds,
    held: Vec<Held>,
    /// Total triangle count.
    pub(crate) triangles: usize,
}

impl Character {
    /// Cooks and uploads one of the rigged blocky characters by file stem.
    pub(crate) fn load(renderer: &mut GpuSceneRenderer, stem: &str) -> EngineResult<Self> {
        let path = third_party(&format!("cc0-rigged-characters/GLB/{stem}.glb"))?;
        let scene = cook_gltf_file(&path)?;
        let palette = |map| find_texture(&scene, "palette", map);
        let base_color = palette("palette").ok_or_else(|| {
            EngineError::InvalidArgument(format!("{stem} has no palette texture"))
        })?;
        let set = renderer.upload_texture_set(&MaterialTextures {
            base_color,
            normal: None,
            occlusion_roughness_metallic: None,
            emissive: palette("emissive"),
            coverage: SurfaceCoverage::Solid,
        })?;
        let finish = Finish {
            color: [1.0; 4],
            rough_metal_layer: [CHARACTER_ROUGHNESS, 0.0, 0.0],
        };
        let character = Self::upload(renderer, scene, &[finish], |mesh, _, _| mesh)?;
        for (mesh, _) in &character.meshes {
            renderer.set_skinned_mesh_textures(*mesh, Some(set))?;
        }
        Ok(character)
    }

    /// Cooks the human-proportioned mannequin with articulated fingers, rounds off its facets,
    /// plates it in steel over chain mail, and arms it with a sword, a shield, and a helm.
    pub(crate) fn load_swordsman(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
        let scene = cook_gltf_file(&third_party(MANNEQUIN)?)?;
        let materials: Vec<usize> = scene
            .meshes
            .iter()
            .map(|mesh| mesh.material_index as usize)
            .collect();
        let armored = |mesh: SkinnedMeshData, normals: &SmoothNormals, material: usize| {
            let mut mesh = refine(&mesh, normals);
            if MANNEQUIN_ARMOR[material] == Armor::Plate {
                paint_trim(&mut mesh);
            }
            MANNEQUIN_ARMOR[material].dress(&mut mesh);
            mesh
        };
        let mut character = Self::upload(renderer, scene, &MANNEQUIN_FINISH, armored)?;
        let sets = [
            MANNEQUIN_ARMOR[0].textures(renderer)?,
            MANNEQUIN_ARMOR[1].textures(renderer)?,
        ];
        for ((mesh, _), material) in character.meshes.iter().zip(materials) {
            renderer.set_skinned_mesh_textures(*mesh, Some(sets[material]))?;
        }
        let steel = [0.72, 0.74, 0.78, 1.0];
        let blade = build_tapered_blade_mesh(1.02, 0.07, 0.02, steel, [0.0; 3]);
        let shield = build_heater_shield_mesh(
            0.42,
            0.56,
            0.05,
            [0.20, 0.035, 0.035, 1.0],
            [0.76, 0.58, 0.28, 1.0],
        );
        // The shield lies on the back of the forearm, its top past the thumb.
        let strapped = Mat4::from_cols(
            Vec3::X.extend(0.0),
            Vec3::Z.extend(0.0),
            Vec3::NEG_Y.extend(0.0),
            Vec3::new(0.66, 1.53, -0.07).extend(1.0),
        );
        // The helm is modeled facing the other way and slightly too large.
        let worn = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.92),
            Quat::from_rotation_y(PI),
            Vec3::new(0.0, 0.145, -0.004),
        );
        for (mesh, joint, grip, textures) in [
            (blade, "DEF-hand.R", character.grip()?, None),
            (shield, "DEF-forearm.L", strapped, None),
            (helm_mesh(), "DEF-head", worn, Some(sets[0])),
        ] {
            let mesh = renderer.upload_mesh(&mesh)?;
            renderer.set_mesh_textures(mesh, textures)?;
            character.held.push(Held {
                joint: character.joint(joint)?,
                mesh,
                grip,
            });
        }
        Ok(character)
    }

    /// Cooks a textured human from any path, one mesh for each of [`PERSON_PARTS`] with
    /// images named `<part>_basecolor` and, optionally, `<part>_normal`.
    pub(crate) fn load_person(renderer: &mut GpuSceneRenderer, path: &Path) -> EngineResult<Self> {
        let scene = cook_gltf_file(path)?;
        let mut finishes = Vec::new();
        let mut looks = Vec::with_capacity(scene.meshes.len());
        for mesh in &scene.meshes {
            let part = PersonPart::of(mesh)?;
            let index = mesh.material_index as usize;
            if index != finishes.len() {
                return Err(EngineError::InvalidArgument(format!(
                    "character part '{}' must have material {}, not {index}",
                    part.name,
                    finishes.len()
                )));
            }
            finishes.push(Finish {
                color: [1.0; 4],
                rough_metal_layer: [part.roughness, 0.0, 0.0],
            });
            let base_color = find_texture(&scene, part.name, "basecolor").ok_or_else(|| {
                EngineError::InvalidArgument(format!("'{}' has no base color", part.name))
            })?;
            let set = renderer.upload_texture_set(&MaterialTextures {
                base_color,
                normal: find_texture(&scene, part.name, "normal"),
                occlusion_roughness_metallic: None,
                emissive: None,
                coverage: if has_holes(base_color) {
                    SurfaceCoverage::Cutout
                } else {
                    SurfaceCoverage::Solid
                },
            })?;
            looks.push((set, part.lobe));
        }
        let mut person = Self::upload(renderer, scene, &finishes, |mesh, _, _| mesh)?;
        for ((mesh, lobe), (set, part_lobe)) in person.meshes.iter_mut().zip(looks) {
            renderer.set_skinned_mesh_textures(*mesh, Some(set))?;
            *lobe = part_lobe;
        }
        Ok(person)
    }

    /// Uploads every mesh of `scene`, finished by its glTF material index and then
    /// passed through `shape` with the normals of the model and that index.
    fn upload(
        renderer: &mut GpuSceneRenderer,
        mut scene: CookedGltfScene,
        finishes: &[Finish],
        shape: impl Fn(SkinnedMeshData, &SmoothNormals, usize) -> SkinnedMeshData,
    ) -> EngineResult<Self> {
        let missing = |part: &str| EngineError::InvalidArgument(format!("model has no {part}"));
        let skeleton = scene.skeletons.pop().ok_or_else(|| missing("skeleton"))?;
        let bounds = Bounds::of(&scene.meshes)?;
        let corners = scene.meshes.iter().flat_map(|mesh| &mesh.vertices);
        let normals = SmoothNormals::of(corners.map(|v| (v.pos, v.normal)));
        let mut triangles = 0;
        let mut meshes = Vec::with_capacity(scene.meshes.len());
        for chunk in &scene.meshes {
            let material = chunk.material_index as usize;
            let finish = finishes
                .get(material)
                .ok_or_else(|| missing("finish for one of its materials"))?;
            let [rough, metal, layer] = finish.rough_metal_layer;
            let vertices = chunk.vertices.iter().map(|v| SkinnedVertex {
                pos: v.pos,
                normal: v.normal,
                tangent: v.tangent,
                uv: v.uv,
                color: finish.color,
                rough_metal_mat_ao: [rough, metal, layer, 1.0],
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
            let data = shape(data, &normals, material);
            triangles += data.indices.len() / 3;
            let mesh = renderer.upload_skinned_mesh_with_bones(&data, skeleton.joints.len())?;
            meshes.push((mesh, SurfaceLobe::Standard));
        }
        Ok(Self {
            meshes,
            rig: Arc::new(cooked_rig(&skeleton, &scene.animations)?),
            bounds,
            held: Vec::new(),
            triangles,
        })
    }

    fn joint(&self, name: &str) -> EngineResult<usize> {
        self.rig
            .joint_index(name)
            .ok_or_else(|| EngineError::InvalidArgument(format!("skeleton has no joint '{name}'")))
    }

    /// Bind-pose frame of a sword handle lying across the right palm, blade past the thumb.
    fn grip(&self) -> EngineResult<Mat4> {
        let bind = |name: &str| {
            let world = self.rig.joints()[self.joint(name)?].inverse_bind.inverse();
            Ok::<_, EngineError>(world.w_axis.truncate())
        };
        let wrist = bind("DEF-hand.R")?;
        let (index, pinky) = (bind("DEF-f_index.02.R")?, bind("DEF-f_pinky.02.R")?);
        let along = (index - pinky).normalize_or(Vec3::Y);
        let center = (index + pinky) * 0.5;
        let edge = (center - wrist)
            .reject_from_normalized(along)
            .normalize_or(Vec3::X);
        Ok(Mat4::from_cols(
            edge.extend(0.0),
            along.extend(0.0),
            edge.cross(along).extend(0.0),
            center.extend(1.0),
        ))
    }

    /// Number of joints in the skeleton.
    pub(crate) fn joints(&self) -> usize {
        self.rig.joints().len()
    }

    /// Length of the named clip in seconds.
    pub(crate) fn clip_duration(&self, name: &str) -> EngineResult<f32> {
        self.clip(name)
            .map(|clip| self.rig.clips()[clip].duration_sec)
    }

    /// Index of the named clip.
    pub(crate) fn clip(&self, name: &str) -> EngineResult<usize> {
        self.rig
            .clip_index(name)
            .ok_or_else(|| EngineError::InvalidArgument(format!("unknown animation clip '{name}'")))
    }

    /// Adds the character to `frame` in the pose of `clip` at `time_sec`.
    pub(crate) fn draw(
        &self,
        clip: &str,
        time_sec: f32,
        placement: Placement,
        frame: &mut FrameDraws,
    ) -> EngineResult<()> {
        let mut player = self.player();
        let playback = RigPlayback {
            start_sec: time_sec,
            ..RigPlayback::default()
        };
        player.play(self.clip(clip)?, playback)?;
        player.advance(0.0);
        self.draw_pose(&player, placement, frame);
        Ok(())
    }

    /// Creates a player for the clips of this character.
    pub(crate) fn player(&self) -> RiggedSkeletonPlayer {
        RiggedSkeletonPlayer::new(Arc::clone(&self.rig))
    }

    /// Adds the character to `frame` in the current pose of `player`.
    pub(crate) fn draw_pose(
        &self,
        player: &RiggedSkeletonPlayer,
        placement: Placement,
        frame: &mut FrameDraws,
    ) {
        let matrices = player.skin_matrices();
        let model = self
            .bounds
            .stand(placement.base, placement.yaw, placement.height);
        for held in &self.held {
            let hand = model * matrices[held.joint] * held.grip;
            frame.items.push(
                SceneDrawItem::new(held.mesh, hand)
                    .with_material(MaterialAtlasId::HammeredSteel as u32),
            );
        }
        for (mesh, lobe) in &self.meshes {
            let mut draw = SkinnedDrawItem::new(*mesh, model).with_lobe(*lobe);
            draw.bone_offset = frame.bones.len() as u32;
            draw.bone_count = matrices.len() as u32;
            frame.skinned.push(draw);
        }
        frame.bones.extend_from_slice(matrices);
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

#[cfg(test)]
mod tests {
    use super::*;
    use pp_assets::{
        decode_animation, decode_skeleton, encode_animation, encode_skeleton,
        evaluate_skin_matrices,
    };

    #[test]
    fn rig_player_matches_the_reference_pose_of_every_cooked_clip() {
        for model in [MANNEQUIN, "cc0-rigged-characters/GLB/blocky_03_knight.glb"] {
            let path = third_party(model).expect("workspace root");
            let scene = cook_gltf_file(&path).expect("pinned model cooks");
            // Go through the PPSK and PPAN bytes that a game would load.
            let bytes = encode_skeleton(&scene.skeletons[0]).expect("encode skeleton");
            let skeleton = decode_skeleton(&bytes).expect("decode skeleton");
            let clips: Vec<_> = scene
                .animations
                .iter()
                .map(|clip| encode_animation(clip).and_then(|bytes| decode_animation(&bytes)))
                .collect::<EngineResult<_>>()
                .expect("clips survive their codec");
            let rig = Arc::new(cooked_rig(&skeleton, &clips).expect("valid rig"));
            let mut player = RiggedSkeletonPlayer::new(rig);
            let mut largest = 0.0_f32;
            for (index, clip) in clips.iter().enumerate() {
                for part in [0.0, 0.31, 0.77] {
                    let time = clip.duration_sec * part;
                    let playback = RigPlayback {
                        start_sec: time,
                        ..RigPlayback::default()
                    };
                    player.play(index, playback).expect("known clip");
                    player.advance(0.0);
                    let reference =
                        evaluate_skin_matrices(&skeleton, Some(clip), time).expect("reference");
                    assert_eq!(player.skin_matrices().len(), reference.len());
                    for (ours, theirs) in player.skin_matrices().iter().zip(&reference) {
                        for (a, b) in ours.to_cols_array().iter().zip(theirs.to_cols_array()) {
                            largest = largest.max((a - b).abs());
                        }
                    }
                }
            }
            eprintln!(
                "{model}: joints={} clips={} largest difference {largest:e}",
                skeleton.joints.len(),
                clips.len()
            );
            assert!(largest < 1e-4, "{model} differs by {largest}");
        }
    }
}
