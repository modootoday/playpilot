//! Public scene description types consumed by the GPU renderer.

use pp_assets::TextureAssetChunk;
use pp_base::{Handle, Mat4, Vec3, Vec4};

use super::{GpuMesh, MAX_INTERACTORS, TextureSet};
use crate::atmosphere::AtmosphereParams;
use crate::csm::look_to_rh;
use crate::mesh::DebugLineBatch;
use crate::post::{ColorGradingPreset, Tonemapper};

/// Opaque handle referencing a mesh uploaded into [`super::GpuSceneRenderer`].
///
/// A released handle never refers to a later upload. Draws that still use it are skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuMeshId(pub(super) Handle<GpuMesh>);

/// Opaque handle referencing a skinned mesh uploaded into [`super::GpuSceneRenderer`].
///
/// A released handle never refers to a later upload. Draws that still use it are skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuSkinnedMeshId(pub(super) Handle<GpuMesh>);

/// One GPU-skinned mesh draw instance referencing a slice of `bone_matrices`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkinnedDrawItem {
    /// Handle returned by [`super::GpuSceneRenderer::upload_skinned_mesh`].
    pub mesh: GpuSkinnedMeshId,
    /// Root model-to-world transform.
    pub model: Mat4,
    /// Starting index inside [`SceneFrameInput::bone_matrices`].
    pub bone_offset: u32,
    /// Number of bones belonging to this character/rig starting at `bone_offset`.
    pub bone_count: u32,
    /// Optional atlas layer override (`0` keeps per-vertex material layer).
    pub material_id: u32,
    /// Multiplicative RGBA color tint.
    pub color_tint: [f32; 4],
    /// Additive linear HDR emissive boost.
    pub emissive_boost: [f32; 3],
}

impl SkinnedDrawItem {
    /// Convenience constructor with white tint, zero emissive boost, and per-vertex materials.
    pub fn new(mesh: GpuSkinnedMeshId, model: Mat4) -> Self {
        Self {
            mesh,
            model,
            bone_offset: 0,
            bone_count: crate::skinning::HUMANOID_BONE_COUNT as u32,
            material_id: 0,
            color_tint: [1.0, 1.0, 1.0, 1.0],
            emissive_boost: [0.0; 3],
        }
    }

    /// Builder helper selecting the shading lobe layered over the per-vertex material.
    pub fn with_lobe(mut self, lobe: SurfaceLobe) -> Self {
        self.material_id = with_lobe_bits(self.material_id, lobe);
        self
    }
}

/// Perspective camera parameters for a rendered frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderCamera {
    /// World-space eye position.
    pub position: Vec3,
    /// World-space look target position.
    pub target: Vec3,
    /// World-space up vector hint.
    pub up: Vec3,
    /// Vertical field of view in radians.
    pub fov_y_rad: f32,
    /// Near clip distance in meters.
    pub near: f32,
    /// Far clip distance in meters.
    pub far: f32,
}

impl RenderCamera {
    /// Computes the right-handed view matrix.
    pub fn view_matrix(&self) -> Mat4 {
        let up = if self.up.length_squared() > 1e-6 && self.up.is_finite() {
            self.up.normalize()
        } else {
            Vec3::Y
        };
        look_to_rh(self.position, self.target - self.position, up)
    }

    /// Vertical field of view clamped to the projectable range.
    pub(super) fn clamped_fov_y(&self) -> f32 {
        self.fov_y_rad.clamp(0.1, 2.8)
    }

    /// Near and far clip distances clamped to a valid, non-empty range.
    pub(super) fn clip_planes(&self) -> (f32, f32) {
        let near = self.near.max(0.05);
        (near, self.far.max(near + 1.0))
    }

    /// Computes the right-handed `[0, 1]` depth perspective projection matrix.
    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        let (near, far) = self.clip_planes();
        perspective_rh_zo(self.clamped_fov_y(), aspect.max(0.1), near, far)
    }
}

impl Default for RenderCamera {
    fn default() -> Self {
        Self {
            position: Vec3::new(0.0, 4.0, 12.0),
            target: Vec3::new(0.0, 1.5, 0.0),
            up: Vec3::Y,
            fov_y_rad: 52.0_f32.to_radians(),
            near: 0.15,
            far: 450.0,
        }
    }
}

/// One mesh instance drawn in the PBR scene pass (and optionally shadow pass).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneDrawItem {
    /// Handle returned by [`super::GpuSceneRenderer::upload_mesh`].
    pub mesh: GpuMeshId,
    /// Model-to-world transform.
    pub model: Mat4,
    /// Multiplicative RGBA color tint.
    pub tint: [f32; 4],
    /// Optional linear HDR emissive override replacing vertex emissive.
    pub emissive_override: Option<[f32; 3]>,
    /// Whether this item casts directional shadows.
    pub casts_shadow: bool,
    /// PBR texture atlas layer (`0..=5`, maps [`crate::textures::MaterialAtlasId`]).
    pub material_id: u32,
}

impl SceneDrawItem {
    /// Convenience constructor with white tint, vertex emissive, shadow casting, and material 0.
    pub fn new(mesh: GpuMeshId, model: Mat4) -> Self {
        Self {
            mesh,
            model,
            tint: [1.0, 1.0, 1.0, 1.0],
            emissive_override: None,
            casts_shadow: true,
            material_id: 0,
        }
    }

    /// Builder helper selecting a PBR texture atlas layer (`0..=5`).
    ///
    /// Layers past the end of the atlas clamp to the last one. A lobe already chosen with
    /// [`Self::with_lobe`] is kept.
    pub fn with_material(mut self, material_id: u32) -> Self {
        self.material_id =
            (self.material_id & !MATERIAL_LAYER_MASK) | material_id.min(MATERIAL_LAYER_MASK);
        self
    }

    /// Builder helper selecting the shading lobe layered over the atlas material.
    pub fn with_lobe(mut self, lobe: SurfaceLobe) -> Self {
        self.material_id = with_lobe_bits(self.material_id, lobe);
        self
    }
}

/// Dynamic point light evaluated in the forward PBR shader (up to 16 per frame).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointLightGpu {
    /// World-space light position.
    pub position: Vec3,
    /// Attenuation radius in meters.
    pub radius: f32,
    /// Linear RGB light color.
    pub color: [f32; 3],
    /// Luminous intensity multiplier.
    pub intensity: f32,
}

/// Per-blade instance descriptor for GPU-instanced wind-swept grass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FoliageInstanceGpu {
    /// World-space root position of the grass blade.
    pub position: Vec3,
    /// Uniform width/base scale factor.
    pub scale: f32,
    /// Vertical height multiplier.
    pub height_mul: f32,
    /// Y-axis yaw rotation in radians.
    pub yaw: f32,
    /// Wind wave phase offset in radians.
    pub phase: f32,
    /// Linear RGB blade tint.
    pub color: [f32; 3],
    /// Tip brightness boost multiplier.
    pub tip_boost: f32,
}

/// Camera-facing billboard particle instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParticleGpu {
    /// World-space billboard center.
    pub position: Vec3,
    /// Half-size radius in meters.
    pub size: f32,
    /// Linear HDR RGBA color.
    pub color: [f32; 4],
    /// `true` for additive blending, `false` for alpha blending.
    pub additive: bool,
    /// Edge falloff exponent (`>= 0.5`).
    pub softness: f32,
    /// Billboard spin angle in radians.
    pub rotation: f32,
}

/// One vertex of a curved HDR weapon-slash ribbon (triangle list: 6 vertices per quad).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RibbonVertex {
    /// World-space vertex position.
    pub pos: [f32; 3],
    /// Ribbon UV coordinates (`u` along trail length, `v` across blade width).
    pub uv: [f32; 2],
    /// Linear HDR RGBA color and opacity.
    pub color: [f32; 4],
}

impl RibbonVertex {
    /// Packs the vertex into 9 contiguous `f32` values (`[px, py, pz, u, v, r, g, b, a]`).
    pub fn to_raw(&self) -> [f32; 9] {
        [
            self.pos[0],
            self.pos[1],
            self.pos[2],
            self.uv[0],
            self.uv[1],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
        ]
    }
}

/// Atmosphere, fog, bloom, and color grading settings for a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneLightingParams {
    /// Atmosphere colors, directional sun, and fog tuning.
    pub atmosphere: AtmosphereParams,
    /// Post-processing grading preset.
    pub color_grading: ColorGradingPreset,
    /// HDR bloom threshold luminance.
    pub bloom_threshold: f32,
    /// Additive bloom strength.
    pub bloom_intensity: f32,
    /// World-space height fog vertical decay rate.
    pub height_fog_falloff: f32,
    /// Elapsed simulation time in seconds for wind and clouds.
    pub time_sec: f32,
    /// Up to 4 dynamic foliage interactor spheres `[x, y, z, radius]`.
    pub interactors: [[f32; 4]; MAX_INTERACTORS],
    /// Number of valid entries in `interactors` (`0..=4`).
    pub interactor_count: usize,
    /// Enables half-resolution screen-space ambient occlusion with bilateral blur.
    pub enable_ssao: bool,
    /// Enables half-resolution crepuscular volumetric god-rays.
    pub enable_god_rays: bool,
    /// Enables tangent-space and triplanar PBR normal-map perturbation.
    pub enable_normal_maps: bool,
    /// SSAO contact darkening strength applied to indirect/hemisphere ambient light.
    pub ssao_strength: f32,
    /// Additive scatter intensity for crepuscular volumetric god-rays.
    pub god_ray_intensity: f32,
}

impl Default for SceneLightingParams {
    fn default() -> Self {
        Self {
            atmosphere: AtmosphereParams::default(),
            color_grading: ColorGradingPreset::ErdtreeGold,
            bloom_threshold: 0.90,
            bloom_intensity: 0.34,
            height_fog_falloff: 0.085,
            time_sec: 0.0,
            interactors: [[0.0; 4]; MAX_INTERACTORS],
            interactor_count: 0,
            enable_ssao: true,
            enable_god_rays: true,
            enable_normal_maps: true,
            ssao_strength: 0.72,
            god_ray_intensity: 0.42,
        }
    }
}

/// Complete frame description consumed by [`super::GpuSceneRenderer`].
#[derive(Debug, Clone, Default)]
pub struct SceneFrameInput<'a> {
    /// Active camera.
    pub camera: RenderCamera,
    /// Atmosphere and post-processing controls.
    pub lighting: SceneLightingParams,
    /// Static and dynamic PBR draw list.
    pub draw_items: &'a [SceneDrawItem],
    /// GPU-skinned character/rig draw list.
    pub skinned_draws: &'a [SkinnedDrawItem],
    /// Contiguous palette of bone skinning matrices indexed by [`SkinnedDrawItem::bone_offset`].
    pub bone_matrices: &'a [Mat4],
    /// Dynamic point lights (clamped to 16).
    pub point_lights: &'a [PointLightGpu],
    /// Billboard particles rendered after opaque geometry.
    pub particles: &'a [ParticleGpu],
    /// Curved HDR weapon-slash ribbon vertices (triangle list: 6 vertices per quad segment).
    pub ribbon_vertices: &'a [RibbonVertex],
    /// Optional mesh handle used for instanced foliage.
    pub foliage_mesh: Option<GpuMeshId>,
    /// Optional unlit 3D debug wireframe overlay.
    pub debug_lines: Option<&'a DebugLineBatch>,
}

/// Renderer-wide quality and look settings that persist between frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderSettings {
    /// Display transform baked into the color grading table.
    pub tonemapper: Tonemapper,
    /// Fraction of the sky covered by raymarched clouds; zero disables the cloud pass.
    pub cloud_coverage: f32,
    /// Whether the final image runs edge antialiasing.
    pub antialiasing: bool,
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            tonemapper: Tonemapper::Aces,
            cloud_coverage: 0.52,
            antialiasing: true,
        }
    }
}

/// Handle returned by [`super::GpuSceneRenderer::upload_texture_set`].
///
/// A released handle never refers to a later upload. Meshes that still use it show the
/// procedural atlas again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuTextureSetId(pub(super) Handle<TextureSet>);

/// Live uploads of a [`super::GpuSceneRenderer`] and the GPU memory they hold.
///
/// Fixed costs such as render targets and the procedural atlas are left out, so a scene that
/// released everything it uploaded is back at the default value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GpuResourceUsage {
    /// Static meshes.
    pub meshes: usize,
    /// Skinned meshes.
    pub skinned_meshes: usize,
    /// Authored texture sets.
    pub texture_sets: usize,
    /// Vertex and index buffer bytes of all meshes.
    pub mesh_bytes: u64,
    /// Texel bytes of all texture sets, including mips.
    pub texture_bytes: u64,
}

/// Authored maps of one material in glTF conventions, multiplied with per-vertex factors.
#[derive(Debug, Clone, Copy)]
pub struct MaterialTextures<'a> {
    /// Base color, normally an sRGB texture.
    pub base_color: &'a TextureAssetChunk,
    /// Tangent-space normals with green pointing up in the image; flat when absent.
    pub normal: Option<&'a TextureAssetChunk>,
    /// Occlusion, roughness, and metallic in the red, green, and blue channels.
    pub occlusion_roughness_metallic: Option<&'a TextureAssetChunk>,
    /// Emitted light added to the vertex emission; black when absent.
    pub emissive: Option<&'a TextureAssetChunk>,
    /// Fades out where the base color alpha is below one half and shows both sides, as for
    /// hair, lashes, and leaves. Alpha is ignored otherwise.
    pub cutout: bool,
}

/// Shader flag marking draws that use an authored texture set.
const TEXTURED_FLAG: u32 = 4;

/// Shading lobe layered on top of the base metallic-roughness material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SurfaceLobe {
    /// Energy-conserving multi-scatter GGX. The woven cloth atlas layer still shades as cloth.
    #[default]
    Standard,
    /// Wrapped diffusion with a warm terminator and thin back-transmission (skin, wax, leaves).
    Subsurface,
    /// Smooth dielectric coat over the base layer (lacquer, polished armor, wet stone).
    Clearcoat,
    /// Charlie sheen over wrapped diffuse (wool, velvet, banners).
    Cloth,
}

const MATERIAL_LAYER_MASK: u32 = 0xff;
const MATERIAL_LOBE_SHIFT: u32 = 8;

/// Packs a lobe above the atlas layer bits of a draw item's `material_id`.
const fn with_lobe_bits(material_id: u32, lobe: SurfaceLobe) -> u32 {
    (material_id & MATERIAL_LAYER_MASK) | ((lobe as u32) << MATERIAL_LOBE_SHIFT)
}

/// Splits a packed `material_id` into its clamped atlas layer and shader surface flags.
pub(super) fn unpack_material_id(material_id: u32, textured: bool) -> (f32, f32) {
    let max_layer = crate::textures::MATERIAL_ATLAS_LAYERS as u32 - 1;
    (
        (material_id & MATERIAL_LAYER_MASK).min(max_layer) as f32,
        (((material_id >> MATERIAL_LOBE_SHIFT) & 3) | if textured { TEXTURED_FLAG } else { 0 })
            as f32,
    )
}

fn perspective_rh_zo(fov_y_rad: f32, aspect: f32, z_near: f32, z_far: f32) -> Mat4 {
    let (sin_f, cos_f) = (0.5 * fov_y_rad).sin_cos();
    let h = cos_f / sin_f.max(1e-5);
    let w = h / aspect;
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_renderer::GpuMeshId;

    #[test]
    fn material_and_lobe_builders_pack_independently_of_call_order() {
        let base = SceneDrawItem::new(GpuMeshId(Handle::NULL), Mat4::IDENTITY);
        let a = base.with_material(4).with_lobe(SurfaceLobe::Clearcoat);
        let b = base.with_lobe(SurfaceLobe::Clearcoat).with_material(4);
        assert_eq!(a.material_id, b.material_id);
        assert_eq!(unpack_material_id(a.material_id, false), (4.0, 2.0));
        assert_eq!(unpack_material_id(a.material_id, true), (4.0, 6.0));
        assert_eq!(
            unpack_material_id(base.with_material(99).material_id, false),
            (5.0, 0.0)
        );
    }

    #[test]
    fn camera_split_distances_follow_clamped_clip_planes() {
        let cam = RenderCamera {
            near: 0.0,
            far: 0.0,
            ..RenderCamera::default()
        };
        let (near, far) = cam.clip_planes();
        assert!(near > 0.0 && far > near);
    }
}
