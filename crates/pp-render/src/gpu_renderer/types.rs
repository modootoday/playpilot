//! Public scene description types consumed by the GPU renderer.

use pp_assets::TextureAssetChunk;
use pp_base::{Handle, Mat4, Vec3, Vec4};

use super::{GpuMesh, MAX_INTERACTORS, TextureSet};
use crate::atmosphere::AtmosphereParams;
use crate::cooked::SurfaceCoverage;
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
    /// Optional atlas layer override (`0` keeps per-vertex material layer), with the choices of
    /// [`Self::with_lobe`] and [`Self::with_pbr_material`] in the bits above.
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

    /// Builder helper shading with an entry of the renderer's [`PbrMaterial`] list.
    ///
    /// The mesh keeps its own look if the list has no such entry.
    pub fn with_pbr_material(mut self, index: u32) -> Self {
        self.material_id = with_material_bits(self.material_id, index);
        self
    }

    /// Builder helper selecting the shading lobe layered over the per-vertex material.
    pub fn with_lobe(mut self, lobe: SurfaceLobe) -> Self {
        self.material_id = with_lobe_bits(self.material_id, lobe);
        self
    }
}

/// Camera depth convention. Shadow maps always retain conventional depth.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SceneDepthMode {
    /// Conventional finite perspective, near maps to zero and far to one.
    #[default]
    ForwardFinite,
    /// Infinite reversed perspective, near maps to one and infinity to zero.
    /// The camera's finite far value remains the logical static-mesh culling and CSM limit.
    ReverseInfinite,
}

impl SceneDepthMode {
    pub(super) const fn clear(self) -> f32 {
        match self {
            Self::ForwardFinite => 1.0,
            Self::ReverseInfinite => 0.0,
        }
    }
}

/// Explicit static-mesh shading mode; existing meshes default to ordinary PBR.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum StaticSurfaceMode {
    #[default]
    Pbr,
    /// Opaque horizontal water with canonical, world-aligned metre XZ UVs.
    /// Only the built-in untextured, solid default atlas/standard-lobe path uses this mode.
    /// No surface displacement, scene reflection, refraction or simulation.
    OpaqueWater,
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

    /// Projection for the requested depth mode; the default projection remains finite forward.
    pub fn proj_matrix_for_depth(&self, aspect: f32, mode: SceneDepthMode) -> Mat4 {
        match mode {
            SceneDepthMode::ForwardFinite => self.proj_matrix(aspect),
            SceneDepthMode::ReverseInfinite => {
                let (near, _) = self.clip_planes();
                let (sin_f, cos_f) = (0.5 * self.clamped_fov_y()).sin_cos();
                let h = cos_f / sin_f.max(1e-5);
                Mat4::from_cols(
                    Vec4::new(h / aspect.max(0.1), 0.0, 0.0, 0.0),
                    Vec4::new(0.0, h, 0.0, 0.0),
                    Vec4::new(0.0, 0.0, 0.0, -1.0),
                    Vec4::new(0.0, 0.0, near, 0.0),
                )
            }
        }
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
    /// PBR texture atlas layer (`0..=5`, maps [`crate::textures::MaterialAtlasId`]), with the
    /// choices of [`Self::with_lobe`] and [`Self::with_pbr_material`] in the bits above.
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

    /// Builder helper shading with an entry of the renderer's [`PbrMaterial`] list.
    ///
    /// The mesh keeps its own look if the list has no such entry.
    pub fn with_pbr_material(mut self, index: u32) -> Self {
        self.material_id = with_material_bits(self.material_id, index);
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

/// Renderer-owned generational row storage, independent of mesh ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuFoliageBatchId(pub(super) u32, pub(super) Handle<super::FoliageBatch>);

/// Explicit supplemental foliage draw; no descriptor means no submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoliageBatchDraw {
    pub batch: GpuFoliageBatchId,
    pub mesh: GpuMeshId,
    pub casts_shadows: bool,
}

/// Actual per-update row and buffer accounting, not total GPU memory.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FoliageBatchUpdateReceipt {
    pub rows: usize,
    pub written_bytes: usize,
    pub capacity_bytes: usize,
}

/// Current supplemental row-store accounting (excludes legacy slot zero).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FoliageBatchUsage {
    pub slots: usize,
    pub rows: usize,
    pub capacity_bytes: usize,
}
/// Actual foliage commands and submitted instances in the last encoded frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FoliageFrameReceipt {
    pub scene_draws: usize,
    pub scene_instances: usize,
    pub shadow_draws: usize,
    pub shadow_instances: usize,
}

/// Conservative full raster frustum for the built-in foliage vertex program.
/// A default view retains every instance (e.g. custom shader or unknown mesh).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct FoliageCullView {
    planes: Option<[FoliagePlane; 6]>,
    bounds_min: Vec3,
    bounds_max: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct FoliagePlane {
    coefficients: [f64; 4],
    magnitude: [f64; 4],
}

impl FoliageCullView {
    pub(super) fn from_view_projection(vp: Mat4, bounds_min: Vec3, bounds_max: Vec3) -> Self {
        if !vp.is_finite()
            || !bounds_min.is_finite()
            || !bounds_max.is_finite()
            || bounds_min.cmpgt(bounds_max).any()
        {
            return Self::default();
        }
        let [x, y, z, w] = [0, 1, 2, 3].map(|i| vp.row(i).to_array().map(f64::from));
        let plane = |a: [f64; 4], b: [f64; 4], sign: f64| FoliagePlane {
            coefficients: std::array::from_fn(|i| a[i] + sign * b[i]),
            // Bound shader clip-dot errors before cancellation in w +/- axis.
            magnitude: std::array::from_fn(|i| a[i].abs() + b[i].abs()),
        };
        Self {
            planes: Some([
                plane(w, x, 1.0),
                plane(w, x, -1.0),
                plane(w, y, 1.0),
                plane(w, y, -1.0),
                plane(z, [0.0; 4], 1.0),
                plane(w, z, -1.0),
            ]),
            bounds_min,
            bounds_max,
        }
    }

    /// Classifies only provably excluded instances. Deformation bounds include
    /// every wind phase and all four possible interactor impulses. This is not
    /// an occlusion or screen-size heuristic.
    pub fn may_be_visible(&self, instance: &FoliageInstanceGpu) -> bool {
        let Some(planes) = self.planes else {
            return true;
        };
        if !instance.position.is_finite()
            || !instance.scale.is_finite()
            || !instance.height_mul.is_finite()
            || !instance.yaw.is_finite()
            || !instance.phase.is_finite()
        {
            return true;
        }
        // Built-in upload clamps scale/height and fixes stiffness at 1. The
        // horizontal radial bound covers every yaw (including trig rounding).
        let scale = f64::from(instance.scale.max(0.05));
        let height = f64::from(instance.height_mul.max(0.1));
        let max_x = f64::from(self.bounds_min.x.abs().max(self.bounds_max.x.abs()));
        let max_z = f64::from(self.bounds_min.z.abs().max(self.bounds_max.z.abs()));
        let radius = max_x.hypot(max_z) * scale;
        // Gust <= .8, front in [0,1], sway <= 1.04. Each of up to four
        // pushes contributes <= .65 horizontally and .28 downward.
        // Outward rounding margin also covers shader f32 position arithmetic.
        let root = instance.position.as_dvec3();
        let local_lo = pp_base::DVec3::new(
            -radius - 0.35 - 2.6,
            f64::from(self.bounds_min.y) * scale * height - 0.032 - 1.12,
            -radius - 0.115 - 2.6,
        );
        let local_hi = pp_base::DVec3::new(
            radius + 0.35 + 2.6,
            f64::from(self.bounds_max.y) * scale * height,
            radius + 0.115 + 2.6,
        );
        let pad = (root.abs().max(local_lo.abs()).max(local_hi.abs()) + pp_base::DVec3::ONE)
            * (32.0 * f64::from(f32::EPSILON));
        let lo = root + local_lo - pad;
        let hi = root + local_hi + pad;
        if !lo.is_finite() || !hi.is_finite() {
            return true;
        }
        planes.iter().all(|plane| {
            let [a, b, c, w] = plane.coefficients;
            let n = pp_base::DVec3::new(a, b, c);
            let support = (n * lo).max(n * hi).element_sum() + w;
            let [a, b, c, d] = plane.magnitude;
            let magnitude = pp_base::DVec3::new(a, b, c).dot(lo.abs().max(hi.abs())) + d;
            !support.is_finite() || support >= -(magnitude + 1.0) * 32.0 * f64::from(f32::EPSILON)
        })
    }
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

/// Actual encoded opaque/cutout static mesh draws in one render pass.
/// Excludes skinned, foliage, blended and fullscreen/effects draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StaticPassReceipt {
    /// Number of solid draw_indexed commands.
    pub solid_draws: usize,
    /// Total solid instances submitted by those commands.
    pub solid_instances: usize,
    /// Number of cutout draw_indexed commands.
    pub cutout_draws: usize,
    /// Total cutout instances submitted by those commands.
    pub cutout_instances: usize,
}

/// Logical packed static instance payload and actual draw command counts for the
/// last encoded frame. Use `StaticPreparationReceipt` for actual queue writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StaticFrameReceipt {
    /// Caller-provided static items, including blended/invalid items.
    pub submitted_items: usize,
    /// Packed logical static instance rows available for the frame.
    pub uploaded_items: usize,
    /// Logical packed instance payload, not actual transfer, allocation or VRAM use.
    pub uploaded_bytes: usize,
    /// Allocated capacity of the dynamic static instance vertex buffer.
    pub buffer_capacity_bytes: usize,
    /// Opaque/cutout commands in the depth prepass.
    pub depth: StaticPassReceipt,
    /// Opaque/cutout commands in the shaded scene pass.
    pub scene: StaticPassReceipt,
    /// Opaque/cutout commands for each directional shadow cascade.
    pub shadows: [StaticPassReceipt; super::CASCADE_COUNT],
}

/// Actual static preparation work for the last encoded frame, separate from
/// the logical payload and draw counts in `StaticFrameReceipt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StaticPreparationReceipt {
    /// Affine box visibility tests during initial solid packing.
    pub packing_affine_tests: usize,
    /// Repeated affine box visibility tests during draw scans.
    pub draw_affine_tests: usize,
    /// Actual static instance bytes queued for writing this frame.
    pub written_bytes: usize,
    /// Number of queue write_buffer calls for static instance rows.
    pub write_calls: usize,
    /// CPU elapsed time for static packing, in microseconds (not GPU time).
    pub packing_us: u64,
    /// CPU elapsed time to pack and enqueue static instance data, in microseconds.
    pub upload_us: u64,
    /// CPU elapsed time to encode the scheduled passes, in microseconds.
    pub encode_us: u64,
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
    /// How the surface covers what is behind it.
    pub coverage: SurfaceCoverage,
}

/// Metallic-roughness material of one or more draws, in glTF conventions.
///
/// Install a list with [`super::GpuSceneRenderer::set_materials`] and pick an entry with
/// [`SceneDrawItem::with_pbr_material`]. Factors multiply the maps and the per-vertex material,
/// so meshes made for these materials have white, fully rough, and fully metallic vertices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PbrMaterial {
    /// Linear RGB base color factor.
    pub base_color: [f32; 3],
    /// Metalness factor.
    pub metallic: f32,
    /// Roughness factor.
    pub roughness: f32,
    /// Linear HDR emission, multiplied with the emissive map if there is one.
    pub emissive: [f32; 3],
    /// Strength of the normal map.
    pub normal_scale: f32,
    /// Maps that replace those of the mesh; `None` shades with the factors alone.
    pub textures: Option<GpuTextureSetId>,
}

impl Default for PbrMaterial {
    /// White, fully rough, and fully metallic without emission, as in glTF.
    fn default() -> Self {
        Self {
            base_color: [1.0; 3],
            metallic: 1.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            normal_scale: 1.0,
            textures: None,
        }
    }
}

impl PbrMaterial {
    /// Whether every factor is finite and, except for the normal scale, not negative.
    pub(super) fn is_valid(&self) -> bool {
        let factors = [self.metallic, self.roughness];
        let colors = self.base_color.iter().chain(&self.emissive);
        self.normal_scale.is_finite() && colors.chain(&factors).all(|f| f.is_finite() && *f >= 0.0)
    }
}

/// Shader flag marking draws that use an authored texture set.
const TEXTURED_FLAG: u32 = 4;
/// Position of the material table row above the shader flags.
const MATERIAL_ROW_SHIFT: u32 = 4;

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
const MATERIAL_LOBE_MASK: u32 = 3 << MATERIAL_LOBE_SHIFT;
/// Position of the one-based [`PbrMaterial`] index above the atlas layer and the lobe.
const MATERIAL_INDEX_SHIFT: u32 = 10;
/// Longest material list; shader flags and row then stay exact in one `f32`.
pub(super) const MAX_MATERIALS: usize = 0xffff;

/// Packs a lobe above the atlas layer bits of a draw item's `material_id`.
const fn with_lobe_bits(material_id: u32, lobe: SurfaceLobe) -> u32 {
    (material_id & !MATERIAL_LOBE_MASK) | ((lobe as u32) << MATERIAL_LOBE_SHIFT)
}

/// Packs a material index above the lobe. Indices past the longest list match no material.
fn with_material_bits(material_id: u32, index: u32) -> u32 {
    let row = index.min(MAX_MATERIALS as u32) + 1;
    (material_id & (MATERIAL_LAYER_MASK | MATERIAL_LOBE_MASK)) | (row << MATERIAL_INDEX_SHIFT)
}

/// Index into the material list, if the draw picked one.
pub(super) fn material_index(material_id: u32) -> Option<usize> {
    (material_id >> MATERIAL_INDEX_SHIFT)
        .checked_sub(1)
        .map(|index| index as usize)
}

/// Splits a packed `material_id` into its clamped atlas layer and shader surface flags.
///
/// `row` is the entry of the shader's material table, where zero changes nothing.
pub(super) fn unpack_material_id(material_id: u32, textured: bool, row: u32) -> (f32, f32) {
    let max_layer = crate::textures::MATERIAL_ATLAS_LAYERS as u32 - 1;
    let lobe = (material_id & MATERIAL_LOBE_MASK) >> MATERIAL_LOBE_SHIFT;
    let texture_flag = if textured { TEXTURED_FLAG } else { 0 };
    (
        (material_id & MATERIAL_LAYER_MASK).min(max_layer) as f32,
        (lobe | texture_flag | (row << MATERIAL_ROW_SHIFT)) as f32,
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
    fn foliage_frustum_is_conservative_against_deformed_vertex_oracle() {
        let tuft = crate::mesh::build_grass_tuft_mesh();
        let (lo, hi) = tuft.vertices.iter().fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(lo, hi), v| {
                let p = Vec3::from_array(v.pos);
                (lo.min(p), hi.max(p))
            },
        );
        let mut checked = 0;
        let mut rejected = 0;
        for offset in [Vec3::ZERO, Vec3::new(1_000_000.0, 10.0, -1_000_000.0)] {
            let camera = RenderCamera {
                position: offset,
                target: offset + Vec3::NEG_Z,
                up: Vec3::Y,
                fov_y_rad: 56.0_f32.to_radians(),
                near: 0.2,
                far: 18_500.0,
            };
            for mode in [
                SceneDepthMode::ForwardFinite,
                SceneDepthMode::ReverseInfinite,
            ] {
                let vp = camera.proj_matrix_for_depth(1.5, mode) * camera.view_matrix();
                let view = FoliageCullView::from_view_projection(vp, lo, hi);
                for i in 0..240 {
                    let x = (((i * 37) % 181) as f32 - 90.0) * 0.7;
                    let z = match i % 5 {
                        0 => -18_500.0 + (i % 9) as f32 - 4.0,
                        1 => -30_000.0,
                        2 => 0.1,
                        3 => -5.0,
                        _ => -40.0,
                    };
                    let row = FoliageInstanceGpu {
                        position: offset + Vec3::new(x, ((i * 13) % 17) as f32 - 8.0, z),
                        scale: 0.4 + (i % 17) as f32 * 0.12,
                        height_mul: 0.3 + (i % 11) as f32 * 0.15,
                        yaw: i as f32 * 0.23,
                        phase: i as f32 * 0.31,
                        color: [1.0; 3],
                        tip_boost: 0.3,
                    };
                    checked += 1;
                    if view.may_be_visible(&row) {
                        continue;
                    }
                    rejected += 1;
                    // Independent literal vertex oracle: evaluate real mesh vertices,
                    // shader yaw, gust and four sequential radial pushes at sampled
                    // times. Every rejected mesh must lie entirely outside at least
                    // one homogeneous clipping plane, not merely lack an inside vertex.
                    for time in [0.0_f32, 7.4, 48.2] {
                        let mut max_clip = [f32::NEG_INFINITY; 6];
                        for v in &tuft.vertices {
                            let p =
                                Vec3::new(v.pos[0], v.pos[1] * row.height_mul.max(0.1), v.pos[2])
                                    * row.scale.max(0.05);
                            let (sin, cos) = row.yaw.sin_cos();
                            let mut wp = row.position
                                + Vec3::new(p.x * cos - p.z * sin, p.y, p.x * sin + p.z * cos);
                            let bend = v.uv_rough_metal[1].clamp(0.0, 1.0).powi(2);
                            let front =
                                (time * 0.62 + wp.x * 0.055 + wp.z * 0.041).sin() * 0.5 + 0.5;
                            let gust = (time * 1.45 + wp.x * 0.16 + wp.z * 0.13 + row.phase).sin()
                                * 0.55
                                + (time * 3.10 + wp.x * 0.42 - wp.z * 0.35 + row.phase * 1.7).sin()
                                    * 0.25;
                            let sway = gust * (0.55 + 0.75 * front);
                            wp += Vec3::new(
                                (sway * 0.20 + 0.05 + front * 0.09) * bend,
                                -sway.abs() * 0.03 * bend,
                                sway * 0.11 * bend,
                            );
                            for j in 0..4 {
                                let src =
                                    row.position + Vec3::new((j as f32 - 1.5) * 0.4, 0.0, 0.7);
                                let diff = Vec3::new(wp.x - src.x, 0.0, wp.z - src.z);
                                let d = diff.length();
                                if d < 2.8 && d > 1e-4 {
                                    let push = (1.0 - d / 2.8) * bend;
                                    wp += diff / d * push * 0.65 - Vec3::Y * push * 0.28;
                                }
                            }
                            let q = vp * wp.extend(1.0);
                            for (max, val) in max_clip.iter_mut().zip([
                                q.w + q.x,
                                q.w - q.x,
                                q.w + q.y,
                                q.w - q.y,
                                q.z,
                                q.w - q.z,
                            ]) {
                                *max = max.max(val);
                            }
                        }
                        assert!(
                            max_clip.iter().any(|d| *d < 0.0),
                            "oracle false negative {mode:?} {row:?}"
                        );
                    }
                }
                let far_row = FoliageInstanceGpu {
                    position: offset + Vec3::NEG_Z * 30_000.0,
                    scale: 1.0,
                    height_mul: 1.0,
                    yaw: 0.0,
                    phase: 0.0,
                    color: [1.0; 3],
                    tip_boost: 0.0,
                };
                // Finite far exclusion is intentionally fail-open when
                // source-row rounding uncertainty dominates the clip margin
                // (especially huge translated origins). Infinite projection
                // must never reject this central distant mesh on logical far.
                if mode == SceneDepthMode::ReverseInfinite {
                    assert!(view.may_be_visible(&far_row));
                } else if offset == Vec3::ZERO {
                    let far_clear = FoliageInstanceGpu {
                        position: Vec3::NEG_Z * 100_000.0,
                        ..far_row
                    };
                    assert!(!view.may_be_visible(&far_clear));
                }
                let near_row = FoliageInstanceGpu {
                    position: offset + Vec3::NEG_Z * 0.1,
                    ..far_row
                };
                assert!(view.may_be_visible(&near_row));
                assert!(view.may_be_visible(&FoliageInstanceGpu {
                    position: Vec3::splat(f32::NAN),
                    ..far_row
                }));
                assert!(FoliageCullView::default().may_be_visible(&far_row));
            }
        }
        assert!(rejected > 0 && rejected < checked);
        eprintln!(
            "foliage deformed vertex oracle: {checked} rows, {rejected} exclusions, three phases/four pushes, zero observed false negatives; reverse far vs finite and near crossing checked"
        );
    }

    #[test]
    fn material_and_lobe_builders_pack_independently_of_call_order() {
        let base = SceneDrawItem::new(GpuMeshId(Handle::NULL), Mat4::IDENTITY);
        let a = base.with_material(4).with_lobe(SurfaceLobe::Clearcoat);
        let b = base.with_lobe(SurfaceLobe::Clearcoat).with_material(4);
        assert_eq!(a.material_id, b.material_id);
        assert_eq!(unpack_material_id(a.material_id, false, 0), (4.0, 2.0));
        assert_eq!(unpack_material_id(a.material_id, true, 3), (4.0, 54.0));
        assert_eq!(
            unpack_material_id(base.with_material(99).material_id, false, 0),
            (5.0, 0.0)
        );
        assert_eq!(material_index(a.material_id), None);

        let c = a.with_pbr_material(7);
        let d = base
            .with_pbr_material(2)
            .with_pbr_material(7)
            .with_material(4)
            .with_lobe(SurfaceLobe::Clearcoat);
        assert_eq!(c.material_id, d.material_id);
        assert_eq!(material_index(c.material_id), Some(7));
        assert_eq!(unpack_material_id(c.material_id, false, 0), (4.0, 2.0));
        let beyond = base.with_pbr_material(u32::MAX);
        assert_eq!(material_index(beyond.material_id), Some(MAX_MATERIALS));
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
