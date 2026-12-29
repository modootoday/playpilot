//! Live `wgpu 30.0.1` forward PBR scene renderer with 2-cascade PCF shadows,
//! procedural twilight/golden-hour sky, wind-swept instanced foliage, HDR
//! billboard particles, bloom + ACES filmic tonemapping, and debug lines.

#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::fs::{self, File};
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::io::BufWriter;
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::path::Path;
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::sync::mpsc;

use pp_base::{EngineError, EngineResult, Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::atmosphere::AtmosphereParams;
use crate::mesh::{DebugLineBatch, MeshData, PBR_VERTEX_BYTES};
use crate::post::{ColorGradingPreset, color_grading_params};
use crate::skinning::{SKINNED_VERTEX_BYTES, SkinnedMeshData};
use crate::textures::{PbrTextureAtlasData, generate_pbr_texture_atlas};

const SHADOW_MAP_SIZE: u32 = 2048;
const SHADOW_CASCADE_0_HALF: f32 = 16.0; // ~32m tight frustum around camera target
const SHADOW_CASCADE_1_HALF: f32 = 62.0; // ~124m wide frustum around camera target
const FRAME_UNIFORM_FLOATS: usize = 304;
const SHADOW_UNIFORM_FLOATS: usize = 36; // mat4 (16) + time_params (4) + 4*vec4 interactors (16)
const POST_UNIFORM_FLOATS: usize = 16;
const DRAW_INSTANCE_FLOATS: usize = 28;
const FOLIAGE_INSTANCE_FLOATS: usize = 12;
const PARTICLE_INSTANCE_FLOATS: usize = 12;
const RIBBON_VERTEX_FLOATS: usize = 9;
const MAX_POINT_LIGHTS: usize = 16;
const MAX_INTERACTORS: usize = 4;
const INITIAL_BONE_CAPACITY: usize = 64;
const DEFAULT_ATLAS_SIZE: u32 = 512;

const SKY_WGSL: &str = include_str!("shaders/sky.wgsl");
const SHADOW_WGSL: &str = include_str!("shaders/shadow.wgsl");
const DEPTH_PREPASS_WGSL: &str = include_str!("shaders/depth_prepass.wgsl");
const SSAO_WGSL: &str = include_str!("shaders/ssao.wgsl");
const SSAO_BLUR_WGSL: &str = include_str!("shaders/ssao_blur.wgsl");
const GODRAYS_WGSL: &str = include_str!("shaders/godrays.wgsl");
const GODRAYS_COMPOSITE_WGSL: &str = include_str!("shaders/godrays_composite.wgsl");
const PBR_SCENE_WGSL: &str = include_str!("shaders/pbr_scene.wgsl");
const FOLIAGE_WGSL: &str = include_str!("shaders/foliage.wgsl");
const PARTICLES_WGSL: &str = include_str!("shaders/particles.wgsl");
const RIBBON_WGSL: &str = include_str!("shaders/ribbon.wgsl");
const POST_WGSL: &str = include_str!("shaders/post_bloom_aces.wgsl");
const DEBUG_LINES_WGSL: &str = include_str!("shaders/debug_lines.wgsl");

/// Opaque handle referencing a mesh uploaded into [`GpuSceneRenderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuMeshId(pub usize);

/// Opaque handle referencing a skinned mesh uploaded into [`GpuSceneRenderer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GpuSkinnedMeshId(pub usize);

/// One GPU-skinned mesh draw instance referencing a slice of `bone_matrices`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkinnedDrawItem {
    /// Handle returned by [`GpuSceneRenderer::upload_skinned_mesh`].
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
        look_at_rh(self.position, self.target, up)
    }

    /// Computes the right-handed `[0, 1]` depth perspective projection matrix.
    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        let safe_aspect = aspect.max(0.1);
        let safe_fov = self.fov_y_rad.clamp(0.1, 2.8);
        let safe_near = self.near.max(0.05);
        let safe_far = self.far.max(safe_near + 1.0);
        perspective_rh_zo(safe_fov, safe_aspect, safe_near, safe_far)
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
    /// Handle returned by [`GpuSceneRenderer::upload_mesh`].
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
    pub fn with_material(mut self, material_id: u32) -> Self {
        self.material_id = material_id;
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

/// Complete frame description consumed by [`GpuSceneRenderer`].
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

struct GpuMesh {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
}

struct SurfaceContext {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

struct RenderTargets {
    hdr_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    ssao_raw_view: wgpu::TextureView,
    ssao_blur_view: wgpu::TextureView,
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    offscreen_tex: Option<wgpu::Texture>,
    offscreen_view: Option<wgpu::TextureView>,
    ssao_bind_group: wgpu::BindGroup,
    ssao_blur_bind_group: wgpu::BindGroup,
    godrays_view: wgpu::TextureView,
    godrays_bind_group: wgpu::BindGroup,
    godrays_composite_bind_group: wgpu::BindGroup,
    post_bind_group: wgpu::BindGroup,
}

/// Hardware-accelerated `wgpu 30.0.1` forward PBR scene renderer.
pub struct GpuSceneRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_ctx: Option<SurfaceContext>,
    output_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    adapter_name: String,
    backend_name: String,

    frame_uniform_buf: wgpu::Buffer,
    shadow_uniform_bufs: [wgpu::Buffer; 2],
    post_uniform_buf: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
    depth_prepass_bind_group: wgpu::BindGroup,
    shadow_bind_groups: [wgpu::BindGroup; 2],
    material_bgl: wgpu::BindGroupLayout,
    material_bind_group: wgpu::BindGroup,
    albedo_array_view: wgpu::TextureView,
    normal_array_view: wgpu::TextureView,
    orm_array_view: wgpu::TextureView,
    material_sampler: wgpu::Sampler,
    shadow_bone_bgl: wgpu::BindGroupLayout,
    shadow_bone_bind_group: wgpu::BindGroup,
    bone_buffer: wgpu::Buffer,
    bone_capacity: usize,
    atlas_size: u32,
    atlas_init_ms: f64,
    ssao_bgl: wgpu::BindGroupLayout,
    ssao_blur_bgl: wgpu::BindGroupLayout,
    godrays_composite_bgl: wgpu::BindGroupLayout,
    post_bgl: wgpu::BindGroupLayout,
    hdr_sampler: wgpu::Sampler,

    shadow_layer_views: [wgpu::TextureView; 2],

    sky_pipeline: wgpu::RenderPipeline,
    shadow_static_pipeline: wgpu::RenderPipeline,
    shadow_skinned_pipeline: wgpu::RenderPipeline,
    shadow_foliage_pipeline: wgpu::RenderPipeline,
    depth_prepass_static_pipeline: wgpu::RenderPipeline,
    depth_prepass_skinned_pipeline: wgpu::RenderPipeline,
    ssao_pipeline: wgpu::RenderPipeline,
    ssao_blur_pipeline: wgpu::RenderPipeline,
    godrays_pipeline: wgpu::RenderPipeline,
    godrays_composite_pipeline: wgpu::RenderPipeline,
    pbr_pipeline: wgpu::RenderPipeline,
    skinned_pbr_pipeline: wgpu::RenderPipeline,
    foliage_pipeline: wgpu::RenderPipeline,
    particle_additive_pipeline: wgpu::RenderPipeline,
    particle_alpha_pipeline: wgpu::RenderPipeline,
    ribbon_pipeline: wgpu::RenderPipeline,
    debug_line_pipeline: wgpu::RenderPipeline,
    post_pipeline: wgpu::RenderPipeline,

    targets: RenderTargets,

    meshes: Vec<GpuMesh>,
    skinned_meshes: Vec<GpuMesh>,
    foliage_instance_buf: wgpu::Buffer,
    foliage_instance_capacity: usize,
    foliage_instance_count: u32,

    draw_instance_buf: wgpu::Buffer,
    draw_instance_capacity: usize,
    skinned_draw_instance_buf: wgpu::Buffer,
    skinned_draw_instance_capacity: usize,
    particle_instance_buf: wgpu::Buffer,
    particle_instance_capacity: usize,
    ribbon_vertex_buf: wgpu::Buffer,
    ribbon_vertex_capacity: usize,
    debug_line_buf: wgpu::Buffer,
    debug_line_capacity: usize,
}

impl GpuSceneRenderer {
    /// Creates a headless renderer targeting an offscreen `Rgba8UnormSrgb` texture.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn new_headless(width: u32, height: u32) -> EngineResult<Self> {
        let w = width.max(1);
        let h = height.max(1);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        }))
        .map_err(|err| EngineError::Internal(format!("failed to request GPU adapter: {err}")))?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("pp-render-headless-device"),
            ..Default::default()
        }))
        .map_err(|err| EngineError::Internal(format!("failed to request GPU device: {err}")))?;

        Self::init_internal(
            adapter,
            device,
            queue,
            None,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            w,
            h,
        )
    }

    /// Creates a renderer bound to a pre-created [`wgpu::Surface`] and device/queue.
    pub fn new_for_surface(
        _instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
    ) -> EngineResult<Self> {
        let w = width.max(1);
        let h = height.max(1);
        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| {
                EngineError::Internal("surface reports zero supported formats".into())
            })?;
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::AutoVsync) {
            wgpu::PresentMode::AutoVsync
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        };
        let alpha_mode = caps
            .alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::default(),
            width: w,
            height: h,
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        Self::init_internal(
            adapter,
            device,
            queue,
            Some(SurfaceContext { surface, config }),
            format,
            w,
            h,
        )
    }

    /// Asynchronously creates a renderer directly from a window/display target.
    pub async fn new_for_window_async(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> EngineResult<Self> {
        #[cfg(target_arch = "wasm32")]
        let instance_desc = wgpu::InstanceDescriptor {
            backends: wgpu::Backends::BROWSER_WEBGPU,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        };
        #[cfg(not(target_arch = "wasm32"))]
        let instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();

        let instance = wgpu::Instance::new(instance_desc);
        let surface = instance.create_surface(target).map_err(|err| {
            EngineError::Internal(format!("failed to create wgpu surface: {err}"))
        })?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: Some(&surface),
                apply_limit_buckets: false,
            })
            .await
            .map_err(|err| {
                EngineError::Internal(format!("failed to request GPU adapter: {err}"))
            })?;

        #[cfg(target_arch = "wasm32")]
        let required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        #[cfg(not(target_arch = "wasm32"))]
        let required_limits = wgpu::Limits::default();

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("pp-render-window-device"),
                required_limits,
                ..Default::default()
            })
            .await
            .map_err(|err| EngineError::Internal(format!("failed to request GPU device: {err}")))?;

        Self::new_for_surface(instance, adapter, device, queue, surface, width, height)
    }

    /// Convenience helper creating a renderer directly from a window/display target.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn new_for_window(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> EngineResult<Self> {
        pollster::block_on(Self::new_for_window_async(target, width, height))
    }

    fn init_internal(
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface_ctx: Option<SurfaceContext>,
        output_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> EngineResult<Self> {
        let info = adapter.get_info();
        let adapter_name = info.name;
        let backend_name = format!("{:?}", info.backend);

        // Shadow map texture array (2 cascades, 2048x2048 Depth32Float).
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pp-csm-shadow-map"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_array_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("pp-csm-array-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(2),
            ..Default::default()
        });
        let shadow_layer_views = [
            shadow_tex.create_view(&wgpu::TextureViewDescriptor {
                label: Some("pp-csm-layer-0"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: 0,
                array_layer_count: Some(1),
                ..Default::default()
            }),
            shadow_tex.create_view(&wgpu::TextureViewDescriptor {
                label: Some("pp-csm-layer-1"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: 1,
                array_layer_count: Some(1),
                ..Default::default()
            }),
        ];
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pp-shadow-cmp-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let hdr_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pp-hdr-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let frame_uniform_buf = create_zero_uniform_buf(
            &device,
            "pp-frame-uniforms",
            FRAME_UNIFORM_FLOATS * core::mem::size_of::<f32>(),
        );
        let shadow_uniform_bufs = [
            create_zero_uniform_buf(
                &device,
                "pp-shadow-uniform-0",
                SHADOW_UNIFORM_FLOATS * core::mem::size_of::<f32>(),
            ),
            create_zero_uniform_buf(
                &device,
                "pp-shadow-uniform-1",
                SHADOW_UNIFORM_FLOATS * core::mem::size_of::<f32>(),
            ),
        ];
        let post_uniform_buf = create_zero_uniform_buf(
            &device,
            "pp-post-uniforms",
            POST_UNIFORM_FLOATS * core::mem::size_of::<f32>(),
        );

        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-frame-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let frame_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pp-frame-bg"),
            layout: &frame_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&shadow_array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
            ],
        });

        let shadow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-shadow-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let depth_prepass_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pp-depth-prepass-bg"),
            layout: &shadow_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_uniform_buf.as_entire_binding(),
            }],
        });
        let shadow_bind_groups = [
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pp-shadow-bg-0"),
                layout: &shadow_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: shadow_uniform_bufs[0].as_entire_binding(),
                }],
            }),
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pp-shadow-bg-1"),
                layout: &shadow_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: shadow_uniform_bufs[1].as_entire_binding(),
                }],
            }),
        ];

        let ssao_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-ssao-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let ssao_blur_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-ssao-blur-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let godrays_composite_bgl =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("pp-godrays-composite-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-post-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let atlas_start = web_time::Instant::now();
        let atlas_data = generate_pbr_texture_atlas(DEFAULT_ATLAS_SIZE)?;
        let albedo_array_view = upload_texture_array_mips(
            &device,
            &queue,
            "pp-pbr-albedo-array",
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &atlas_data,
            &atlas_data.albedo_mips,
        );
        let normal_array_view = upload_texture_array_mips(
            &device,
            &queue,
            "pp-pbr-normal-array",
            wgpu::TextureFormat::Rgba8Unorm,
            &atlas_data,
            &atlas_data.normal_mips,
        );
        let orm_array_view = upload_texture_array_mips(
            &device,
            &queue,
            "pp-pbr-orm-array",
            wgpu::TextureFormat::Rgba8Unorm,
            &atlas_data,
            &atlas_data.orm_mips,
        );
        let material_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pp-material-trilinear-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let atlas_init_ms = atlas_start.elapsed().as_secs_f64() * 1000.0;
        let atlas_size = atlas_data.size;

        let bone_capacity = INITIAL_BONE_CAPACITY;
        let bone_buffer = create_bone_buffer(&device, bone_capacity);

        let material_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-material-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let shadow_bone_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pp-shadow-bone-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let shadow_bone_bind_group =
            create_shadow_bone_bind_group(&device, &shadow_bone_bgl, &bone_buffer);

        let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pp-main-pipeline-layout"),
            bind_group_layouts: &[Some(&frame_bgl)],
            immediate_size: 0,
        });
        let pbr_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pp-pbr-pipeline-layout"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&material_bgl)],
            immediate_size: 0,
        });
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pp-shadow-pipeline-layout"),
            bind_group_layouts: &[Some(&shadow_bgl)],
            immediate_size: 0,
        });
        let shadow_skinned_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pp-shadow-skinned-pipeline-layout"),
                bind_group_layouts: &[Some(&shadow_bgl), Some(&shadow_bone_bgl)],
                immediate_size: 0,
            });
        let ssao_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pp-ssao-pipeline-layout"),
            bind_group_layouts: &[Some(&ssao_bgl)],
            immediate_size: 0,
        });
        let ssao_blur_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pp-ssao-blur-pipeline-layout"),
            bind_group_layouts: &[Some(&ssao_blur_bgl)],
            immediate_size: 0,
        });
        let godrays_composite_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("pp-godrays-composite-pipeline-layout"),
                bind_group_layouts: &[Some(&godrays_composite_bgl)],
                immediate_size: 0,
            });
        let post_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pp-post-pipeline-layout"),
            bind_group_layouts: &[Some(&post_bgl)],
            immediate_size: 0,
        });

        let sky_pipeline = create_sky_pipeline(&device, &main_layout);
        let shadow_static_pipeline = create_shadow_static_pipeline(&device, &shadow_layout);
        let shadow_skinned_pipeline =
            create_shadow_skinned_pipeline(&device, &shadow_skinned_layout);
        let shadow_foliage_pipeline = create_shadow_foliage_pipeline(&device, &shadow_layout);
        let depth_prepass_static_pipeline =
            create_depth_prepass_static_pipeline(&device, &shadow_layout);
        let depth_prepass_skinned_pipeline =
            create_depth_prepass_skinned_pipeline(&device, &shadow_skinned_layout);
        let ssao_pipeline = create_ssao_pipeline(&device, &ssao_layout);
        let ssao_blur_pipeline = create_ssao_blur_pipeline(&device, &ssao_blur_layout);
        let godrays_pipeline = create_godrays_pipeline(&device, &ssao_layout);
        let godrays_composite_pipeline =
            create_godrays_composite_pipeline(&device, &godrays_composite_layout);
        let pbr_pipeline = create_pbr_pipeline(&device, &pbr_layout);
        let skinned_pbr_pipeline = create_skinned_pbr_pipeline(&device, &pbr_layout);
        let foliage_pipeline = create_foliage_pipeline(&device, &main_layout);
        let particle_additive_pipeline = create_particle_pipeline(&device, &main_layout, true);
        let particle_alpha_pipeline = create_particle_pipeline(&device, &main_layout, false);
        let ribbon_pipeline = create_ribbon_pipeline(&device, &main_layout);
        let debug_line_pipeline = create_debug_line_pipeline(&device, &main_layout);
        let post_pipeline = create_post_pipeline(&device, &post_layout, output_format);

        let create_offscreen = surface_ctx.is_none();
        let targets = create_render_targets(
            &device,
            &RenderTargetSpec {
                frame_uniform_buf: &frame_uniform_buf,
                ssao_bgl: &ssao_bgl,
                ssao_blur_bgl: &ssao_blur_bgl,
                godrays_composite_bgl: &godrays_composite_bgl,
                post_bgl: &post_bgl,
                hdr_sampler: &hdr_sampler,
                post_uniform_buf: &post_uniform_buf,
                output_format,
                width,
                height,
                create_offscreen,
            },
        );
        let material_bind_group = create_material_bind_group(
            &device,
            &material_bgl,
            &MaterialBindGroupSpec {
                albedo_view: &albedo_array_view,
                normal_view: &normal_array_view,
                orm_view: &orm_array_view,
                material_sampler: &material_sampler,
                bone_buffer: &bone_buffer,
                ssao_view: &targets.ssao_blur_view,
                ssao_sampler: &hdr_sampler,
            },
        );

        let draw_instance_capacity = 256_usize;
        let skinned_draw_instance_capacity = 64_usize;
        let foliage_instance_capacity = 4096_usize;
        let particle_instance_capacity = 512_usize;
        let ribbon_vertex_capacity = 512_usize;
        let debug_line_capacity = 1024_usize;

        let draw_instance_buf = create_vertex_buf(
            &device,
            "pp-draw-instances",
            draw_instance_capacity * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
        );
        let skinned_draw_instance_buf = create_vertex_buf(
            &device,
            "pp-skinned-draw-instances",
            skinned_draw_instance_capacity * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
        );
        let foliage_instance_buf = create_vertex_buf(
            &device,
            "pp-foliage-instances",
            foliage_instance_capacity * FOLIAGE_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
        );
        let particle_instance_buf = create_vertex_buf(
            &device,
            "pp-particle-instances",
            particle_instance_capacity * PARTICLE_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
        );
        let ribbon_vertex_buf = create_vertex_buf(
            &device,
            "pp-ribbon-vertices",
            ribbon_vertex_capacity * RIBBON_VERTEX_FLOATS * core::mem::size_of::<f32>(),
        );
        let debug_line_buf = create_vertex_buf(
            &device,
            "pp-debug-lines",
            debug_line_capacity * 7 * core::mem::size_of::<f32>(),
        );

        Ok(Self {
            device,
            queue,
            surface_ctx,
            output_format,
            width,
            height,
            adapter_name,
            backend_name,
            frame_uniform_buf,
            shadow_uniform_bufs,
            post_uniform_buf,
            frame_bind_group,
            depth_prepass_bind_group,
            shadow_bind_groups,
            material_bgl,
            material_bind_group,
            albedo_array_view,
            normal_array_view,
            orm_array_view,
            material_sampler,
            shadow_bone_bgl,
            shadow_bone_bind_group,
            bone_buffer,
            bone_capacity,
            atlas_size,
            atlas_init_ms,
            ssao_bgl,
            ssao_blur_bgl,
            godrays_composite_bgl,
            post_bgl,
            hdr_sampler,
            shadow_layer_views,
            sky_pipeline,
            shadow_static_pipeline,
            shadow_skinned_pipeline,
            shadow_foliage_pipeline,
            depth_prepass_static_pipeline,
            depth_prepass_skinned_pipeline,
            ssao_pipeline,
            ssao_blur_pipeline,
            godrays_pipeline,
            godrays_composite_pipeline,
            pbr_pipeline,
            skinned_pbr_pipeline,
            foliage_pipeline,
            particle_additive_pipeline,
            particle_alpha_pipeline,
            ribbon_pipeline,
            debug_line_pipeline,
            post_pipeline,
            targets,
            meshes: Vec::new(),
            skinned_meshes: Vec::new(),
            foliage_instance_buf,
            foliage_instance_capacity,
            foliage_instance_count: 0,
            draw_instance_buf,
            draw_instance_capacity,
            skinned_draw_instance_buf,
            skinned_draw_instance_capacity,
            particle_instance_buf,
            particle_instance_capacity,
            ribbon_vertex_buf,
            ribbon_vertex_capacity,
            debug_line_buf,
            debug_line_capacity,
        })
    }

    /// Resizes the render targets and swapchain surface (if present).
    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return;
        }
        self.width = w;
        self.height = h;
        if let Some(ctx) = &mut self.surface_ctx {
            ctx.config.width = w;
            ctx.config.height = h;
            ctx.surface.configure(&self.device, &ctx.config);
        }
        self.targets = create_render_targets(
            &self.device,
            &RenderTargetSpec {
                frame_uniform_buf: &self.frame_uniform_buf,
                ssao_bgl: &self.ssao_bgl,
                ssao_blur_bgl: &self.ssao_blur_bgl,
                godrays_composite_bgl: &self.godrays_composite_bgl,
                post_bgl: &self.post_bgl,
                hdr_sampler: &self.hdr_sampler,
                post_uniform_buf: &self.post_uniform_buf,
                output_format: self.output_format,
                width: w,
                height: h,
                create_offscreen: self.surface_ctx.is_none(),
            },
        );
        self.material_bind_group = create_material_bind_group(
            &self.device,
            &self.material_bgl,
            &MaterialBindGroupSpec {
                albedo_view: &self.albedo_array_view,
                normal_view: &self.normal_array_view,
                orm_view: &self.orm_array_view,
                material_sampler: &self.material_sampler,
                bone_buffer: &self.bone_buffer,
                ssao_view: &self.targets.ssao_blur_view,
                ssao_sampler: &self.hdr_sampler,
            },
        );
    }

    /// Uploads a validated [`MeshData`] to GPU buffers and returns its handle.
    pub fn upload_mesh(&mut self, mesh: &MeshData) -> EngineResult<GpuMeshId> {
        let gpu = upload_mesh_buffers(&self.device, mesh)?;
        let id = GpuMeshId(self.meshes.len());
        self.meshes.push(gpu);
        Ok(id)
    }

    /// Uploads a validated [`SkinnedMeshData`] to GPU buffers and returns its handle.
    pub fn upload_skinned_mesh(
        &mut self,
        mesh: &SkinnedMeshData,
    ) -> EngineResult<GpuSkinnedMeshId> {
        self.upload_skinned_mesh_with_bones(mesh, crate::skinning::HUMANOID_BONE_COUNT)
    }

    /// Uploads a [`SkinnedMeshData`] validated against an arbitrary skeleton bone count
    /// (for imported glTF rigs with more or fewer than 14 joints).
    pub fn upload_skinned_mesh_with_bones(
        &mut self,
        mesh: &SkinnedMeshData,
        bone_count: usize,
    ) -> EngineResult<GpuSkinnedMeshId> {
        let gpu = upload_skinned_mesh_buffers(&self.device, mesh, bone_count)?;
        let id = GpuSkinnedMeshId(self.skinned_meshes.len());
        self.skinned_meshes.push(gpu);
        Ok(id)
    }

    /// Replaces the GPU vertex/index buffers of an existing mesh handle.
    pub fn replace_mesh(&mut self, id: GpuMeshId, mesh: &MeshData) -> EngineResult<()> {
        let slot = self
            .meshes
            .get_mut(id.0)
            .ok_or_else(|| EngineError::InvalidArgument(format!("unknown GpuMeshId({})", id.0)))?;
        *slot = upload_mesh_buffers(&self.device, mesh)?;
        Ok(())
    }

    /// Uploads or replaces the persistent GPU-instanced foliage array.
    pub fn update_foliage_instances(&mut self, instances: &[FoliageInstanceGpu]) {
        self.foliage_instance_count = u32::try_from(instances.len()).unwrap_or(u32::MAX);
        if instances.is_empty() {
            return;
        }
        if instances.len() > self.foliage_instance_capacity {
            let new_cap = instances.len().next_power_of_two().max(256);
            self.foliage_instance_buf = create_vertex_buf(
                &self.device,
                "pp-foliage-instances",
                new_cap * FOLIAGE_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
            );
            self.foliage_instance_capacity = new_cap;
        }
        let mut raw = Vec::with_capacity(instances.len() * FOLIAGE_INSTANCE_FLOATS);
        for inst in instances {
            raw.extend_from_slice(&[
                inst.position.x,
                inst.position.y,
                inst.position.z,
                inst.scale.max(0.05),
                inst.yaw,
                inst.height_mul.max(0.1),
                inst.phase,
                1.0,
                inst.color[0],
                inst.color[1],
                inst.color[2],
                inst.tip_boost,
            ]);
        }
        self.queue
            .write_buffer(&self.foliage_instance_buf, 0, bytemuck::cast_slice(&raw));
    }

    /// Renders a frame to the offscreen target and reads back packed RGBA8 pixels.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn render_frame_to_rgba8(&mut self, input: &SceneFrameInput<'_>) -> EngineResult<Vec<u8>> {
        if self.targets.offscreen_tex.is_none() || self.targets.offscreen_view.is_none() {
            return Err(EngineError::InvalidArgument(
                "render_frame_to_rgba8 requires a headless renderer".into(),
            ));
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pp-headless-frame-encoder"),
            });
        self.encode_scene_and_post(&mut encoder, input, None)?;

        let offscreen_tex = self.targets.offscreen_tex.as_ref().ok_or_else(|| {
            EngineError::Internal("missing offscreen texture on headless renderer".into())
        })?;

        let bytes_per_pixel = 4_u32;
        let unpadded_row = self.width * bytes_per_pixel;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let readback_size = u64::from(padded_row) * u64::from(self.height);

        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pp-readback-buffer"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: offscreen_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .map_err(|_| EngineError::Internal("readback channel closed prematurely".into()))?
            .map_err(|err| {
                EngineError::Internal(format!("failed to map readback buffer: {err}"))
            })?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|err| EngineError::Internal(format!("failed to view mapped buffer: {err}")))?;
        let mut rgba = Vec::with_capacity((unpadded_row * self.height) as usize);
        for row in 0..self.height as usize {
            let start = row * padded_row as usize;
            let end = start + unpadded_row as usize;
            rgba.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        readback.unmap();
        Ok(rgba)
    }

    /// Renders a frame to the configured swapchain surface and invokes `overlay_cb` before present.
    pub fn render_frame_to_surface<F>(
        &mut self,
        input: &SceneFrameInput<'_>,
        overlay_cb: F,
    ) -> EngineResult<()>
    where
        F: FnOnce(&wgpu::Device, &wgpu::Queue, &mut wgpu::CommandEncoder, &wgpu::TextureView),
    {
        let surface_tex = {
            let ctx = self.surface_ctx.as_ref().ok_or_else(|| {
                EngineError::InvalidArgument(
                    "render_frame_to_surface requires a surface-backed renderer".into(),
                )
            })?;
            match ctx.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(tex)
                | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    ctx.surface.configure(&self.device, &ctx.config);
                    return Ok(());
                }
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    return Ok(());
                }
                wgpu::CurrentSurfaceTexture::Validation => {
                    return Err(EngineError::Internal(
                        "surface validation error acquiring swapchain texture".into(),
                    ));
                }
            }
        };

        let view = surface_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pp-surface-frame-encoder"),
            });
        self.encode_scene_and_post(&mut encoder, input, Some(&view))?;
        overlay_cb(&self.device, &self.queue, &mut encoder, &view);
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(surface_tex);
        Ok(())
    }

    fn encode_scene_and_post(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        input: &SceneFrameInput<'_>,
        external_output_view: Option<&wgpu::TextureView>,
    ) -> EngineResult<()> {
        let aspect = self.width.max(1) as f32 / self.height.max(1) as f32;
        let view = input.camera.view_matrix();
        let proj = input.camera.proj_matrix(aspect);
        let inv_proj = if proj.determinant().abs() > 1e-8 {
            proj.inverse()
        } else {
            Mat4::IDENTITY
        };
        let view_proj = proj * view;
        let inv_view_proj = if view_proj.determinant().abs() > 1e-8 {
            view_proj.inverse()
        } else {
            Mat4::IDENTITY
        };

        let sun_dir = safe_unit(
            input.lighting.atmosphere.sun_direction,
            Vec3::new(0.4, 0.5, -0.6),
        );
        let light_vp_0 = compute_shadow_vp(input.camera.target, sun_dir, SHADOW_CASCADE_0_HALF);
        let light_vp_1 = compute_shadow_vp(input.camera.target, sun_dir, SHADOW_CASCADE_1_HALF);

        let sun_world = input.camera.position + sun_dir * 500.0;
        let sun_clip = view_proj * Vec4::new(sun_world.x, sun_world.y, sun_world.z, 1.0);
        let (sun_uv_x, sun_uv_y, sun_vis) = if sun_clip.w > 0.01 {
            let ndc_x = sun_clip.x / sun_clip.w;
            let ndc_y = sun_clip.y / sun_clip.w;
            let uv_x = ndc_x * 0.5 + 0.5;
            let uv_y = 0.5 - ndc_y * 0.5;
            let off_x = (uv_x - 0.5).abs() - 0.5;
            let off_y = (uv_y - 0.5).abs() - 0.5;
            let edge_dist = off_x.max(0.0).hypot(off_y.max(0.0));
            let fade = (1.0 - edge_dist / 0.85).clamp(0.0, 1.0);
            let elev = sun_dir.y.clamp(0.0, 1.0).powf(0.35).max(0.18);
            (uv_x, uv_y, fade * fade * elev)
        } else {
            (0.5, 0.5, 0.0)
        };

        let ssao_active = input.lighting.enable_ssao && input.lighting.ssao_strength > 0.001;
        let godrays_active = input.lighting.enable_god_rays
            && input.lighting.god_ray_intensity > 0.001
            && sun_vis > 0.001;

        self.upload_frame_uniforms(
            input,
            FrameMatrixPack {
                view,
                proj,
                inv_proj,
                view_proj,
                inv_view_proj,
                light_vp_0,
                light_vp_1,
                sun_dir,
                sun_screen: [sun_uv_x, sun_uv_y, sun_vis],
            },
        );
        self.upload_draw_instances(input.draw_items);
        self.upload_bone_matrices(input.bone_matrices);
        self.upload_skinned_draw_instances(input.skinned_draws);
        let (additive_range, alpha_range) = self.upload_particles(input.particles);
        let ribbon_vert_count = self.upload_ribbon_vertices(input.ribbon_vertices);
        let debug_vert_count = self.upload_debug_lines(input.debug_lines);

        // Pass 1 & 2: 2-cascade directional shadow maps.
        for cascade in 0..2_usize {
            let mut sp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(if cascade == 0 {
                    "pp-shadow-cascade-0"
                } else {
                    "pp-shadow-cascade-1"
                }),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_layer_views[cascade],
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            sp.set_bind_group(0, &self.shadow_bind_groups[cascade], &[]);
            sp.set_pipeline(&self.shadow_static_pipeline);
            for (idx, item) in input.draw_items.iter().enumerate() {
                if !item.casts_shadow {
                    continue;
                }
                if let Some(mesh) = self.meshes.get(item.mesh.0) {
                    if mesh.index_count == 0 {
                        continue;
                    }
                    let inst_off =
                        (idx * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64;
                    sp.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                    sp.set_vertex_buffer(1, self.draw_instance_buf.slice(inst_off..));
                    sp.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    sp.draw_indexed(0..mesh.index_count, 0, 0..1);
                }
            }
            if !input.skinned_draws.is_empty() {
                sp.set_pipeline(&self.shadow_skinned_pipeline);
                sp.set_bind_group(1, &self.shadow_bone_bind_group, &[]);
                for (idx, item) in input.skinned_draws.iter().enumerate() {
                    if let Some(mesh) = self.skinned_meshes.get(item.mesh.0) {
                        if mesh.index_count == 0 {
                            continue;
                        }
                        let inst_off =
                            (idx * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64;
                        sp.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                        sp.set_vertex_buffer(1, self.skinned_draw_instance_buf.slice(inst_off..));
                        sp.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                        sp.draw_indexed(0..mesh.index_count, 0, 0..1);
                    }
                }
            }
            if cascade == 0
                && self.foliage_instance_count > 0
                && let Some(fmesh_id) = input.foliage_mesh
                && let Some(fmesh) = self.meshes.get(fmesh_id.0)
                && fmesh.index_count > 0
            {
                sp.set_pipeline(&self.shadow_foliage_pipeline);
                sp.set_vertex_buffer(0, fmesh.vertex_buffer.slice(..));
                sp.set_vertex_buffer(1, self.foliage_instance_buf.slice(..));
                sp.set_index_buffer(fmesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                sp.draw_indexed(0..fmesh.index_count, 0, 0..self.foliage_instance_count);
            }
        }

        // Pass 3: Opaque depth prepass (Depth32Float for SSAO, God-Rays, and early-Z forward pass).
        {
            let mut dp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-depth-prepass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            dp.set_bind_group(0, &self.depth_prepass_bind_group, &[]);
            dp.set_pipeline(&self.depth_prepass_static_pipeline);
            for (idx, item) in input.draw_items.iter().enumerate() {
                if let Some(mesh) = self.meshes.get(item.mesh.0) {
                    if mesh.index_count == 0 {
                        continue;
                    }
                    let inst_off =
                        (idx * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64;
                    dp.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                    dp.set_vertex_buffer(1, self.draw_instance_buf.slice(inst_off..));
                    dp.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    dp.draw_indexed(0..mesh.index_count, 0, 0..1);
                }
            }
            if !input.skinned_draws.is_empty() {
                dp.set_pipeline(&self.depth_prepass_skinned_pipeline);
                dp.set_bind_group(1, &self.shadow_bone_bind_group, &[]);
                for (idx, item) in input.skinned_draws.iter().enumerate() {
                    if let Some(mesh) = self.skinned_meshes.get(item.mesh.0) {
                        if mesh.index_count == 0 {
                            continue;
                        }
                        let inst_off =
                            (idx * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64;
                        dp.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                        dp.set_vertex_buffer(1, self.skinned_draw_instance_buf.slice(inst_off..));
                        dp.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                        dp.draw_indexed(0..mesh.index_count, 0, 0..1);
                    }
                }
            }
        }

        // Pass 4 & 5: Half-res SSAO + depth-aware 5x5 bilateral blur.
        if ssao_active {
            let mut ao_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-ssao-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.ssao_raw_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            ao_pass.set_pipeline(&self.ssao_pipeline);
            ao_pass.set_bind_group(0, &self.targets.ssao_bind_group, &[]);
            ao_pass.draw(0..3, 0..1);
            drop(ao_pass);

            let mut blur_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-ssao-blur-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.ssao_blur_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            blur_pass.set_pipeline(&self.ssao_blur_pipeline);
            blur_pass.set_bind_group(0, &self.targets.ssao_blur_bind_group, &[]);
            blur_pass.draw(0..3, 0..1);
        } else {
            let _clear_ao = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-ssao-clear-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.ssao_blur_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
        }

        // Pass 6: Half-res crepuscular volumetric god-rays evaluated against Depth32Float.
        if godrays_active {
            let mut gr_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-godrays-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.godrays_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            gr_pass.set_pipeline(&self.godrays_pipeline);
            gr_pass.set_bind_group(0, &self.targets.godrays_bind_group, &[]);
            gr_pass.draw(0..3, 0..1);
        }

        // Pass 7: Main HDR forward pass (Sky -> PBR Meshes -> Foliage -> God-Rays -> Particles -> Ribbons -> Debug Lines).
        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-hdr-scene-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.targets.hdr_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.targets.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rp.set_bind_group(0, &self.frame_bind_group, &[]);

            // Sky fullscreen triangle (passes only where prepass depth == 1.0).
            rp.set_pipeline(&self.sky_pipeline);
            rp.draw(0..3, 0..1);

            // PBR meshes (early-Z matched against depth prepass).
            rp.set_pipeline(&self.pbr_pipeline);
            rp.set_bind_group(1, &self.material_bind_group, &[]);
            for (idx, item) in input.draw_items.iter().enumerate() {
                if let Some(mesh) = self.meshes.get(item.mesh.0) {
                    if mesh.index_count == 0 {
                        continue;
                    }
                    let inst_off =
                        (idx * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64;
                    rp.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                    rp.set_vertex_buffer(1, self.draw_instance_buf.slice(inst_off..));
                    rp.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    rp.draw_indexed(0..mesh.index_count, 0, 0..1);
                }
            }

            // GPU-skinned PBR meshes.
            if !input.skinned_draws.is_empty() {
                rp.set_pipeline(&self.skinned_pbr_pipeline);
                rp.set_bind_group(1, &self.material_bind_group, &[]);
                for (idx, item) in input.skinned_draws.iter().enumerate() {
                    if let Some(mesh) = self.skinned_meshes.get(item.mesh.0) {
                        if mesh.index_count == 0 {
                            continue;
                        }
                        let inst_off =
                            (idx * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64;
                        rp.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                        rp.set_vertex_buffer(1, self.skinned_draw_instance_buf.slice(inst_off..));
                        rp.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                        rp.draw_indexed(0..mesh.index_count, 0, 0..1);
                    }
                }
            }

            // Instanced wind-swept foliage.
            if self.foliage_instance_count > 0
                && let Some(fmesh_id) = input.foliage_mesh
                && let Some(fmesh) = self.meshes.get(fmesh_id.0)
                && fmesh.index_count > 0
            {
                rp.set_pipeline(&self.foliage_pipeline);
                rp.set_vertex_buffer(0, fmesh.vertex_buffer.slice(..));
                rp.set_vertex_buffer(1, self.foliage_instance_buf.slice(..));
                rp.set_index_buffer(fmesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..fmesh.index_count, 0, 0..self.foliage_instance_count);
            }

            // Additive volumetric god-rays composite before bloom/ACES.
            if godrays_active {
                rp.set_pipeline(&self.godrays_composite_pipeline);
                rp.set_bind_group(0, &self.targets.godrays_composite_bind_group, &[]);
                rp.draw(0..3, 0..1);
                rp.set_bind_group(0, &self.frame_bind_group, &[]);
            }

            // Particles (alpha first, then additive).
            if alpha_range.1 > alpha_range.0 {
                rp.set_pipeline(&self.particle_alpha_pipeline);
                rp.set_vertex_buffer(0, self.particle_instance_buf.slice(..));
                rp.draw(0..6, alpha_range.0..alpha_range.1);
            }
            if additive_range.1 > additive_range.0 {
                rp.set_pipeline(&self.particle_additive_pipeline);
                rp.set_vertex_buffer(0, self.particle_instance_buf.slice(..));
                rp.draw(0..6, additive_range.0..additive_range.1);
            }

            // Curved HDR weapon-slash ribbons (1 batched draw call).
            if ribbon_vert_count >= 3 {
                rp.set_pipeline(&self.ribbon_pipeline);
                rp.set_vertex_buffer(0, self.ribbon_vertex_buf.slice(..));
                rp.draw(0..ribbon_vert_count, 0..1);
            }

            // Unlit debug lines.
            if debug_vert_count >= 2 {
                rp.set_pipeline(&self.debug_line_pipeline);
                rp.set_vertex_buffer(0, self.debug_line_buf.slice(..));
                rp.draw(0..debug_vert_count, 0..1);
            }
        }

        // Pass 8: Bloom + ACES filmic tonemapping + split-tone grading to output target.
        let output_view = match external_output_view {
            Some(v) => v,
            None => self.targets.offscreen_view.as_ref().ok_or_else(|| {
                EngineError::Internal("missing offscreen view on headless renderer".into())
            })?,
        };
        {
            let mut pp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pp-post-aces-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: output_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            pp.set_pipeline(&self.post_pipeline);
            pp.set_bind_group(0, &self.targets.post_bind_group, &[]);
            pp.draw(0..3, 0..1);
        }
        Ok(())
    }

    fn upload_frame_uniforms(&self, input: &SceneFrameInput<'_>, mats: FrameMatrixPack) {
        let atm = &input.lighting.atmosphere;
        let grading = color_grading_params(input.lighting.color_grading);
        let pl_count = input.point_lights.len().min(MAX_POINT_LIGHTS);
        let icount = input.lighting.interactor_count.min(MAX_INTERACTORS);
        let manual_srgb = if self.output_format.is_srgb() {
            0.0_f32
        } else {
            1.0_f32
        };

        let mut data = [0.0_f32; FRAME_UNIFORM_FLOATS];
        data[0..16].copy_from_slice(&mats.view_proj.to_cols_array());
        data[16..32].copy_from_slice(&mats.inv_view_proj.to_cols_array());
        data[32..48].copy_from_slice(&mats.light_vp_0.to_cols_array());
        data[48..64].copy_from_slice(&mats.light_vp_1.to_cols_array());
        data[64..68].copy_from_slice(&[
            input.camera.position.x,
            input.camera.position.y,
            input.camera.position.z,
            input.lighting.time_sec,
        ]);
        data[68..72].copy_from_slice(&[
            mats.sun_dir.x,
            mats.sun_dir.y,
            mats.sun_dir.z,
            atm.sun_intensity,
        ]);
        data[72..76].copy_from_slice(&[
            atm.sun_color.x,
            atm.sun_color.y,
            atm.sun_color.z,
            atm.ambient_intensity,
        ]);
        data[76..80].copy_from_slice(&[
            atm.zenith_color.x,
            atm.zenith_color.y,
            atm.zenith_color.z,
            atm.fog_density,
        ]);
        data[80..84].copy_from_slice(&[
            atm.horizon_color.x,
            atm.horizon_color.y,
            atm.horizon_color.z,
            atm.fog_start,
        ]);
        data[84..88].copy_from_slice(&[
            atm.ground_color.x,
            atm.ground_color.y,
            atm.ground_color.z,
            atm.fog_end,
        ]);
        data[88..92].copy_from_slice(&[
            atm.fog_color.x,
            atm.fog_color.y,
            atm.fog_color.z,
            input.lighting.height_fog_falloff,
        ]);
        data[92..96].copy_from_slice(&[
            SHADOW_CASCADE_0_HALF * 1.4,
            SHADOW_CASCADE_1_HALF * 1.5,
            1.0 / SHADOW_MAP_SIZE as f32,
            0.0028,
        ]);
        let exposure_mul = 2.0_f32.powf(grading.exposure);
        data[96..100].copy_from_slice(&[pl_count as f32, icount as f32, exposure_mul, manual_srgb]);

        for (i, interactor) in input
            .lighting
            .interactors
            .iter()
            .enumerate()
            .take(MAX_INTERACTORS)
        {
            let base = 100 + i * 4;
            data[base..base + 4].copy_from_slice(interactor);
        }
        for (i, pl) in input.point_lights.iter().enumerate().take(pl_count) {
            let base = 116 + i * 8;
            data[base..base + 4].copy_from_slice(&[
                pl.position.x,
                pl.position.y,
                pl.position.z,
                pl.radius,
            ]);
            data[base + 4..base + 8].copy_from_slice(&[
                pl.color[0],
                pl.color[1],
                pl.color[2],
                pl.intensity,
            ]);
        }
        let half_w = (self.width / 2).max(1) as f32;
        let half_h = (self.height / 2).max(1) as f32;
        let ssao_on = if input.lighting.enable_ssao {
            1.0_f32
        } else {
            0.0_f32
        };
        let godrays_on = if input.lighting.enable_god_rays {
            1.0_f32
        } else {
            0.0_f32
        };
        let normal_maps_on = if input.lighting.enable_normal_maps {
            1.0_f32
        } else {
            0.0_f32
        };
        data[244..260].copy_from_slice(&mats.view.to_cols_array());
        data[260..276].copy_from_slice(&mats.proj.to_cols_array());
        data[276..292].copy_from_slice(&mats.inv_proj.to_cols_array());
        data[292..296].copy_from_slice(&[
            ssao_on,
            godrays_on,
            normal_maps_on,
            input.lighting.ssao_strength.clamp(0.0, 1.5),
        ]);
        data[296..300].copy_from_slice(&[
            self.width.max(1) as f32,
            self.height.max(1) as f32,
            input.lighting.god_ray_intensity.clamp(0.0, 2.0),
            1.0 / half_w,
        ]);
        data[300..304].copy_from_slice(&[
            mats.sun_screen[0],
            mats.sun_screen[1],
            mats.sun_screen[2],
            1.0 / half_h,
        ]);
        self.queue
            .write_buffer(&self.frame_uniform_buf, 0, bytemuck::cast_slice(&data));

        // Shadow cascade uniforms.
        for (idx, lvp) in [mats.light_vp_0, mats.light_vp_1].into_iter().enumerate() {
            let mut sdata = [0.0_f32; SHADOW_UNIFORM_FLOATS];
            sdata[0..16].copy_from_slice(&lvp.to_cols_array());
            sdata[16..20].copy_from_slice(&[input.lighting.time_sec, icount as f32, 0.0, 0.0]);
            for (i, interactor) in input
                .lighting
                .interactors
                .iter()
                .enumerate()
                .take(MAX_INTERACTORS)
            {
                let base = 20 + i * 4;
                sdata[base..base + 4].copy_from_slice(interactor);
            }
            self.queue.write_buffer(
                &self.shadow_uniform_bufs[idx],
                0,
                bytemuck::cast_slice(&sdata),
            );
        }

        // Post-processing uniforms.
        let pdata: [f32; POST_UNIFORM_FLOATS] = [
            1.0 / self.width.max(1) as f32,
            1.0 / self.height.max(1) as f32,
            input.lighting.bloom_threshold,
            input.lighting.bloom_intensity,
            exposure_mul,
            grading.contrast,
            grading.saturation,
            grading.vignette_strength,
            grading.shadow_tint.x,
            grading.shadow_tint.y,
            grading.shadow_tint.z,
            manual_srgb,
            grading.highlight_tint.x,
            grading.highlight_tint.y,
            grading.highlight_tint.z,
            0.0,
        ];
        self.queue
            .write_buffer(&self.post_uniform_buf, 0, bytemuck::cast_slice(&pdata));
    }

    fn upload_draw_instances(&mut self, items: &[SceneDrawItem]) {
        if items.is_empty() {
            return;
        }
        if items.len() > self.draw_instance_capacity {
            let new_cap = items.len().next_power_of_two().max(256);
            self.draw_instance_buf = create_vertex_buf(
                &self.device,
                "pp-draw-instances",
                new_cap * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
            );
            self.draw_instance_capacity = new_cap;
        }
        let max_layer = crate::textures::MATERIAL_ATLAS_LAYERS.saturating_sub(1) as u32;
        let mut raw = Vec::with_capacity(items.len() * DRAW_INSTANCE_FLOATS);
        for item in items {
            raw.extend_from_slice(&item.model.to_cols_array());
            raw.extend_from_slice(&item.tint);
            match item.emissive_override {
                Some(em) => raw.extend_from_slice(&[em[0], em[1], em[2], 1.0]),
                None => raw.extend_from_slice(&[0.0, 0.0, 0.0, 0.0]),
            }
            raw.extend_from_slice(&[item.material_id.min(max_layer) as f32, 0.0, 0.0, 0.0]);
        }
        self.queue
            .write_buffer(&self.draw_instance_buf, 0, bytemuck::cast_slice(&raw));
    }

    fn upload_bone_matrices(&mut self, mats: &[Mat4]) {
        if mats.is_empty() {
            return;
        }
        if mats.len() > self.bone_capacity {
            let new_cap = mats.len().next_power_of_two().max(INITIAL_BONE_CAPACITY);
            self.bone_buffer = create_bone_buffer(&self.device, new_cap);
            self.bone_capacity = new_cap;
            self.material_bind_group = create_material_bind_group(
                &self.device,
                &self.material_bgl,
                &MaterialBindGroupSpec {
                    albedo_view: &self.albedo_array_view,
                    normal_view: &self.normal_array_view,
                    orm_view: &self.orm_array_view,
                    material_sampler: &self.material_sampler,
                    bone_buffer: &self.bone_buffer,
                    ssao_view: &self.targets.ssao_blur_view,
                    ssao_sampler: &self.hdr_sampler,
                },
            );
            self.shadow_bone_bind_group = create_shadow_bone_bind_group(
                &self.device,
                &self.shadow_bone_bgl,
                &self.bone_buffer,
            );
        }
        let mut raw = Vec::with_capacity(mats.len() * 16);
        for m in mats {
            raw.extend_from_slice(&m.to_cols_array());
        }
        self.queue
            .write_buffer(&self.bone_buffer, 0, bytemuck::cast_slice(&raw));
    }

    fn upload_skinned_draw_instances(&mut self, items: &[SkinnedDrawItem]) {
        if items.is_empty() {
            return;
        }
        if items.len() > self.skinned_draw_instance_capacity {
            let new_cap = items.len().next_power_of_two().max(64);
            self.skinned_draw_instance_buf = create_vertex_buf(
                &self.device,
                "pp-skinned-draw-instances",
                new_cap * DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
            );
            self.skinned_draw_instance_capacity = new_cap;
        }
        let max_layer = crate::textures::MATERIAL_ATLAS_LAYERS.saturating_sub(1) as u32;
        let mut raw = Vec::with_capacity(items.len() * DRAW_INSTANCE_FLOATS);
        for item in items {
            raw.extend_from_slice(&item.model.to_cols_array());
            raw.extend_from_slice(&item.color_tint);
            // w = 2.0 signals additive emissive_boost on top of vertex emissive.
            raw.extend_from_slice(&[
                item.emissive_boost[0],
                item.emissive_boost[1],
                item.emissive_boost[2],
                2.0,
            ]);
            raw.extend_from_slice(&[
                item.material_id.min(max_layer) as f32,
                item.bone_offset as f32,
                item.bone_count.max(1) as f32,
                0.0,
            ]);
        }
        self.queue.write_buffer(
            &self.skinned_draw_instance_buf,
            0,
            bytemuck::cast_slice(&raw),
        );
    }

    fn upload_ribbon_vertices(&mut self, vertices: &[RibbonVertex]) -> u32 {
        let usable = vertices.len() - (vertices.len() % 3);
        if usable < 3 {
            return 0;
        }
        if usable > self.ribbon_vertex_capacity {
            let new_cap = usable.next_power_of_two().max(512);
            self.ribbon_vertex_buf = create_vertex_buf(
                &self.device,
                "pp-ribbon-vertices",
                new_cap * RIBBON_VERTEX_FLOATS * core::mem::size_of::<f32>(),
            );
            self.ribbon_vertex_capacity = new_cap;
        }
        let mut raw = Vec::with_capacity(usable * RIBBON_VERTEX_FLOATS);
        for v in &vertices[..usable] {
            raw.extend_from_slice(&v.to_raw());
        }
        self.queue
            .write_buffer(&self.ribbon_vertex_buf, 0, bytemuck::cast_slice(&raw));
        u32::try_from(usable).unwrap_or(u32::MAX)
    }

    fn upload_particles(&mut self, particles: &[ParticleGpu]) -> ((u32, u32), (u32, u32)) {
        if particles.is_empty() {
            return ((0, 0), (0, 0));
        }
        if particles.len() > self.particle_instance_capacity {
            let new_cap = particles.len().next_power_of_two().max(256);
            self.particle_instance_buf = create_vertex_buf(
                &self.device,
                "pp-particle-instances",
                new_cap * PARTICLE_INSTANCE_FLOATS * core::mem::size_of::<f32>(),
            );
            self.particle_instance_capacity = new_cap;
        }
        let mut raw = Vec::with_capacity(particles.len() * PARTICLE_INSTANCE_FLOATS);
        let mut alpha_count = 0_u32;
        for p in particles.iter().filter(|p| !p.additive) {
            raw.extend_from_slice(&[
                p.position.x,
                p.position.y,
                p.position.z,
                p.size.max(0.01),
                p.color[0],
                p.color[1],
                p.color[2],
                p.color[3],
                0.0,
                p.softness.max(0.5),
                p.rotation,
                0.0,
            ]);
            alpha_count += 1;
        }
        let mut additive_count = 0_u32;
        for p in particles.iter().filter(|p| p.additive) {
            raw.extend_from_slice(&[
                p.position.x,
                p.position.y,
                p.position.z,
                p.size.max(0.01),
                p.color[0],
                p.color[1],
                p.color[2],
                p.color[3],
                1.0,
                p.softness.max(0.5),
                p.rotation,
                0.0,
            ]);
            additive_count += 1;
        }
        self.queue
            .write_buffer(&self.particle_instance_buf, 0, bytemuck::cast_slice(&raw));
        (
            (alpha_count, alpha_count + additive_count),
            (0, alpha_count),
        )
    }

    fn upload_debug_lines(&mut self, batch: Option<&DebugLineBatch>) -> u32 {
        let Some(lines) = batch else {
            return 0;
        };
        let vcount = lines.vertices.len();
        if vcount < 2 {
            return 0;
        }
        if vcount > self.debug_line_capacity {
            let new_cap = vcount.next_power_of_two().max(512);
            self.debug_line_buf = create_vertex_buf(
                &self.device,
                "pp-debug-lines",
                new_cap * 7 * core::mem::size_of::<f32>(),
            );
            self.debug_line_capacity = new_cap;
        }
        let raw = lines.packed_vertices();
        self.queue
            .write_buffer(&self.debug_line_buf, 0, bytemuck::cast_slice(&raw));
        u32::try_from(vcount - (vcount % 2)).unwrap_or(u32::MAX)
    }

    /// Returns a reference to the underlying [`wgpu::Device`].
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Returns a reference to the underlying [`wgpu::Queue`].
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Returns the active output texture format.
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.output_format
    }

    /// Returns the current render viewport dimensions `(width, height)`.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Returns the selected GPU adapter name.
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Returns the selected GPU backend name (e.g. `Dx12`, `Vulkan`).
    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }

    /// Returns the base resolution of the uploaded 6-layer PBR texture atlas.
    pub fn atlas_size(&self) -> u32 {
        self.atlas_size
    }

    /// Returns the CPU generation + GPU upload time in milliseconds for the PBR texture atlas.
    pub fn atlas_init_ms(&self) -> f64 {
        self.atlas_init_ms
    }

    /// Encodes and saves a packed RGBA8 image buffer as a PNG file.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn save_rgba8_png(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> EngineResult<()> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| EngineError::InvalidArgument("PNG dimensions overflow".into()))?;
        if rgba.len() != expected {
            return Err(EngineError::InvalidArgument(format!(
                "RGBA8 buffer length {} does not match {width}x{height}*4 ({expected})",
                rgba.len()
            )));
        }
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                EngineError::Io(format!("failed to create PNG parent dir: {err}"))
            })?;
        }
        let file = File::create(path_ref)
            .map_err(|err| EngineError::Io(format!("failed to create PNG file: {err}")))?;
        let writer = BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut png_writer = encoder
            .write_header()
            .map_err(|err| EngineError::Io(format!("failed to write PNG header: {err}")))?;
        png_writer
            .write_image_data(rgba)
            .map_err(|err| EngineError::Io(format!("failed to write PNG pixels: {err}")))?;
        Ok(())
    }
}

fn upload_mesh_buffers(device: &wgpu::Device, mesh: &MeshData) -> EngineResult<GpuMesh> {
    if !mesh.is_valid() {
        return Err(EngineError::InvalidArgument(
            "mesh failed validity check before GPU upload".into(),
        ));
    }
    let raw_verts = mesh.packed_vertices();
    let vbytes = if raw_verts.is_empty() {
        &[0_u8; 4][..]
    } else {
        bytemuck::cast_slice(&raw_verts)
    };
    let ibytes = if mesh.indices.is_empty() {
        &[0_u8; 4][..]
    } else {
        bytemuck::cast_slice(&mesh.indices)
    };
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pp-mesh-vb"),
        contents: vbytes,
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pp-mesh-ib"),
        contents: ibytes,
        usage: wgpu::BufferUsages::INDEX,
    });
    Ok(GpuMesh {
        vertex_buffer,
        index_buffer,
        index_count: u32::try_from(mesh.indices.len()).unwrap_or(0),
    })
}

fn upload_skinned_mesh_buffers(
    device: &wgpu::Device,
    mesh: &SkinnedMeshData,
    bone_count: usize,
) -> EngineResult<GpuMesh> {
    if !mesh.is_valid_for_bone_count(bone_count) {
        return Err(EngineError::InvalidArgument(format!(
            "skinned mesh failed validity check for {bone_count} bones before GPU upload"
        )));
    }
    let raw_words = mesh.packed_words();
    let vbytes = if raw_words.is_empty() {
        &[0_u8; 4][..]
    } else {
        bytemuck::cast_slice(&raw_words)
    };
    let ibytes = if mesh.indices.is_empty() {
        &[0_u8; 4][..]
    } else {
        bytemuck::cast_slice(&mesh.indices)
    };
    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pp-skinned-mesh-vb"),
        contents: vbytes,
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pp-skinned-mesh-ib"),
        contents: ibytes,
        usage: wgpu::BufferUsages::INDEX,
    });
    Ok(GpuMesh {
        vertex_buffer,
        index_buffer,
        index_count: u32::try_from(mesh.indices.len()).unwrap_or(0),
    })
}

fn upload_texture_array_mips(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    format: wgpu::TextureFormat,
    atlas: &PbrTextureAtlasData,
    layer_mips: &[Vec<Vec<u8>>],
) -> wgpu::TextureView {
    let mip_count = atlas.mip_count().max(1) as u32;
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: atlas.size,
            height: atlas.size,
            depth_or_array_layers: atlas.layers as u32,
        },
        mip_level_count: mip_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (layer, chain) in layer_mips.iter().enumerate() {
        let mut w = atlas.size;
        let mut h = atlas.size;
        for (mip_idx, pixels) in chain.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: mip_idx as u32,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
    }
    tex.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        base_array_layer: 0,
        array_layer_count: Some(atlas.layers as u32),
        ..Default::default()
    })
}

fn create_bone_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    let mut init = Vec::with_capacity(capacity * 16);
    let id = Mat4::IDENTITY.to_cols_array();
    for _ in 0..capacity {
        init.extend_from_slice(&id);
    }
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("pp-bone-matrices"),
        contents: bytemuck::cast_slice(&init),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    })
}

struct MaterialBindGroupSpec<'a> {
    albedo_view: &'a wgpu::TextureView,
    normal_view: &'a wgpu::TextureView,
    orm_view: &'a wgpu::TextureView,
    material_sampler: &'a wgpu::Sampler,
    bone_buffer: &'a wgpu::Buffer,
    ssao_view: &'a wgpu::TextureView,
    ssao_sampler: &'a wgpu::Sampler,
}

fn create_material_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    spec: &MaterialBindGroupSpec<'_>,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-material-bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(spec.albedo_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(spec.normal_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(spec.orm_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(spec.material_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: spec.bone_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(spec.ssao_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(spec.ssao_sampler),
            },
        ],
    })
}

fn create_shadow_bone_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    bone_buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-shadow-bone-bg"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: bone_buffer.as_entire_binding(),
        }],
    })
}

fn create_zero_uniform_buf(device: &wgpu::Device, label: &str, size_bytes: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size_bytes.max(16) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_vertex_buf(device: &wgpu::Device, label: &str, size_bytes: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size_bytes.max(16) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

struct FrameMatrixPack {
    view: Mat4,
    proj: Mat4,
    inv_proj: Mat4,
    view_proj: Mat4,
    inv_view_proj: Mat4,
    light_vp_0: Mat4,
    light_vp_1: Mat4,
    sun_dir: Vec3,
    sun_screen: [f32; 3],
}

struct RenderTargetSpec<'a> {
    frame_uniform_buf: &'a wgpu::Buffer,
    ssao_bgl: &'a wgpu::BindGroupLayout,
    ssao_blur_bgl: &'a wgpu::BindGroupLayout,
    godrays_composite_bgl: &'a wgpu::BindGroupLayout,
    post_bgl: &'a wgpu::BindGroupLayout,
    hdr_sampler: &'a wgpu::Sampler,
    post_uniform_buf: &'a wgpu::Buffer,
    output_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    create_offscreen: bool,
}

fn create_render_targets(device: &wgpu::Device, spec: &RenderTargetSpec<'_>) -> RenderTargets {
    let half_w = (spec.width / 2).max(1);
    let half_h = (spec.height / 2).max(1);

    let hdr_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pp-hdr-color"),
        size: wgpu::Extent3d {
            width: spec.width,
            height: spec.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let hdr_view = hdr_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pp-scene-depth"),
        size: wgpu::Extent3d {
            width: spec.width,
            height: spec.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let ssao_raw_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pp-ssao-raw"),
        size: wgpu::Extent3d {
            width: half_w,
            height: half_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let ssao_raw_view = ssao_raw_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let ssao_blur_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pp-ssao-blur"),
        size: wgpu::Extent3d {
            width: half_w,
            height: half_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let ssao_blur_view = ssao_blur_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let godrays_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pp-godrays-half"),
        size: wgpu::Extent3d {
            width: half_w,
            height: half_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let godrays_view = godrays_tex.create_view(&wgpu::TextureViewDescriptor::default());

    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    let mut offscreen_tex = None;
    let mut offscreen_view = None;
    if spec.create_offscreen {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pp-offscreen-output"),
            size: wgpu::Extent3d {
                width: spec.width,
                height: spec.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: spec.output_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        offscreen_view = Some(tex.create_view(&wgpu::TextureViewDescriptor::default()));
        #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
        {
            offscreen_tex = Some(tex);
        }
    }

    let ssao_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-ssao-bg"),
        layout: spec.ssao_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: spec.frame_uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&depth_view),
            },
        ],
    });
    let ssao_blur_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-ssao-blur-bg"),
        layout: spec.ssao_blur_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: spec.frame_uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&ssao_raw_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&depth_view),
            },
        ],
    });
    let godrays_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-godrays-bg"),
        layout: spec.ssao_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: spec.frame_uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&depth_view),
            },
        ],
    });
    let godrays_composite_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-godrays-composite-bg"),
        layout: spec.godrays_composite_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&godrays_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(spec.hdr_sampler),
            },
        ],
    });

    let post_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pp-post-bg"),
        layout: spec.post_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&hdr_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(spec.hdr_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: spec.post_uniform_buf.as_entire_binding(),
            },
        ],
    });

    RenderTargets {
        hdr_view,
        depth_view,
        ssao_raw_view,
        ssao_blur_view,
        #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
        offscreen_tex,
        offscreen_view,
        ssao_bind_group,
        ssao_blur_bind_group,
        godrays_view,
        godrays_bind_group,
        godrays_composite_bind_group,
        post_bind_group,
    }
}

fn pbr_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 5] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 12,
            shader_location: 1,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 24,
            shader_location: 2,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 40,
            shader_location: 3,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 56,
            shader_location: 4,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    wgpu::VertexBufferLayout {
        array_stride: PBR_VERTEX_BYTES as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    }
}

fn draw_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 7] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 5,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 16,
            shader_location: 6,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 32,
            shader_location: 7,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 48,
            shader_location: 8,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 64,
            shader_location: 9,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 80,
            shader_location: 10,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 96,
            shader_location: 11,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    wgpu::VertexBufferLayout {
        array_stride: (DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRS,
    }
}

fn skinned_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 9] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 12,
            shader_location: 1,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 24,
            shader_location: 2,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 40,
            shader_location: 3,
            format: wgpu::VertexFormat::Float32x2,
        },
        wgpu::VertexAttribute {
            offset: 48,
            shader_location: 4,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 64,
            shader_location: 5,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 80,
            shader_location: 6,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 92,
            shader_location: 7,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 108,
            shader_location: 8,
            format: wgpu::VertexFormat::Uint32x4,
        },
    ];
    wgpu::VertexBufferLayout {
        array_stride: SKINNED_VERTEX_BYTES as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &ATTRS,
    }
}

fn skinned_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 7] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 9,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 16,
            shader_location: 10,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 32,
            shader_location: 11,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 48,
            shader_location: 12,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 64,
            shader_location: 13,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 80,
            shader_location: 14,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 96,
            shader_location: 15,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    wgpu::VertexBufferLayout {
        array_stride: (DRAW_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRS,
    }
}

fn foliage_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: [wgpu::VertexAttribute; 3] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 5,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 16,
            shader_location: 6,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 32,
            shader_location: 7,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    wgpu::VertexBufferLayout {
        array_stride: (FOLIAGE_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRS,
    }
}

fn create_sky_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-sky-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SKY_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-sky-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_depth_prepass_static_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-depth-prepass-static-wgsl"),
        source: wgpu::ShaderSource::Wgsl(DEPTH_PREPASS_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-depth-prepass-static-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_static"),
            buffers: &[Some(pbr_vertex_layout()), Some(draw_instance_layout())],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_depth_prepass_skinned_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-depth-prepass-skinned-wgsl"),
        source: wgpu::ShaderSource::Wgsl(DEPTH_PREPASS_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-depth-prepass-skinned-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_skinned"),
            buffers: &[
                Some(skinned_vertex_layout()),
                Some(skinned_instance_layout()),
            ],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_ssao_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-ssao-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SSAO_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-ssao-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::R8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_ssao_blur_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-ssao-blur-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SSAO_BLUR_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-ssao-blur-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::R8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_godrays_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-godrays-wgsl"),
        source: wgpu::ShaderSource::Wgsl(GODRAYS_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-godrays-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_godrays_composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-godrays-composite-wgsl"),
        source: wgpu::ShaderSource::Wgsl(GODRAYS_COMPOSITE_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-godrays-composite-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_ribbon_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    const ATTRS: [wgpu::VertexAttribute; 3] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 12,
            shader_location: 1,
            format: wgpu::VertexFormat::Float32x2,
        },
        wgpu::VertexAttribute {
            offset: 20,
            shader_location: 2,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-ribbon-wgsl"),
        source: wgpu::ShaderSource::Wgsl(RIBBON_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-ribbon-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: (RIBBON_VERTEX_FLOATS * core::mem::size_of::<f32>()) as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRS,
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_shadow_static_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-shadow-static-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-shadow-static-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_static"),
            buffers: &[Some(pbr_vertex_layout()), Some(draw_instance_layout())],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 4,
                slope_scale: 2.5,
                clamp: 0.0,
            },
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_shadow_foliage_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-shadow-foliage-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-shadow-foliage-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_foliage"),
            buffers: &[Some(pbr_vertex_layout()), Some(foliage_instance_layout())],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 1.5,
                clamp: 0.0,
            },
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_shadow_skinned_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-shadow-skinned-wgsl"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-shadow-skinned-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_skinned"),
            buffers: &[
                Some(skinned_vertex_layout()),
                Some(skinned_instance_layout()),
            ],
            compilation_options: Default::default(),
        },
        fragment: None,
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 4,
                slope_scale: 2.5,
                clamp: 0.0,
            },
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_pbr_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-pbr-scene-wgsl"),
        source: wgpu::ShaderSource::Wgsl(PBR_SCENE_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-pbr-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(pbr_vertex_layout()), Some(draw_instance_layout())],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_skinned_pbr_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-skinned-pbr-wgsl"),
        source: wgpu::ShaderSource::Wgsl(PBR_SCENE_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-skinned-pbr-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_skinned"),
            buffers: &[
                Some(skinned_vertex_layout()),
                Some(skinned_instance_layout()),
            ],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: Some(wgpu::Face::Back),
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_foliage_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-foliage-wgsl"),
        source: wgpu::ShaderSource::Wgsl(FOLIAGE_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-foliage-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(pbr_vertex_layout()), Some(foliage_instance_layout())],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            cull_mode: None,
            front_face: wgpu::FrontFace::Ccw,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_particle_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    additive: bool,
) -> wgpu::RenderPipeline {
    const ATTRS: [wgpu::VertexAttribute; 3] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 16,
            shader_location: 1,
            format: wgpu::VertexFormat::Float32x4,
        },
        wgpu::VertexAttribute {
            offset: 32,
            shader_location: 2,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-particles-wgsl"),
        source: wgpu::ShaderSource::Wgsl(PARTICLES_WGSL.into()),
    });
    let blend = if additive {
        wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }
    } else {
        wgpu::BlendState::ALPHA_BLENDING
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if additive {
            "pp-particles-additive"
        } else {
            "pp-particles-alpha"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: (PARTICLE_INSTANCE_FLOATS * core::mem::size_of::<f32>()) as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &ATTRS,
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_debug_line_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
) -> wgpu::RenderPipeline {
    const ATTRS: [wgpu::VertexAttribute; 2] = [
        wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x3,
        },
        wgpu::VertexAttribute {
            offset: 12,
            shader_location: 1,
            format: wgpu::VertexFormat::Float32x4,
        },
    ];
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-debug-lines-wgsl"),
        source: wgpu::ShaderSource::Wgsl(DEBUG_LINES_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-debug-lines-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: (7 * core::mem::size_of::<f32>()) as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ATTRS,
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::LineList,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn create_post_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    output_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("pp-post-aces-wgsl"),
        source: wgpu::ShaderSource::Wgsl(POST_WGSL.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("pp-post-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: output_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn compute_shadow_vp(center: Vec3, sun_dir: Vec3, half_extent: f32) -> Mat4 {
    let up = if sun_dir.y.abs() > 0.96 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let light_pos = center + sun_dir * (half_extent * 2.5);
    let view = look_at_rh(light_pos, center, up);
    // Texel-snap the light-space world origin to avoid shadow edge swimming.
    let texel = (half_extent * 2.0) / SHADOW_MAP_SIZE as f32;
    let origin_ls = view.transform_point3(Vec3::ZERO);
    let snap_x = (origin_ls.x / texel).floor() * texel - origin_ls.x;
    let snap_y = (origin_ls.y / texel).floor() * texel - origin_ls.y;
    let proj = orthographic_rh_zo(
        -half_extent - snap_x,
        half_extent - snap_x,
        -half_extent - snap_y,
        half_extent - snap_y,
        0.5,
        half_extent * 6.0,
    );
    proj * view
}

fn look_at_rh(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
    let f = safe_unit(target - eye, Vec3::NEG_Z);
    let s = safe_unit(f.cross(up), Vec3::X);
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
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

fn orthographic_rh_zo(
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
    z_near: f32,
    z_far: f32,
) -> Mat4 {
    let rcp_w = 1.0 / (right - left);
    let rcp_h = 1.0 / (top - bottom);
    let rcp_d = 1.0 / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(2.0 * rcp_w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 * rcp_h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, rcp_d, 0.0),
        Vec4::new(
            -(right + left) * rcp_w,
            -(top + bottom) * rcp_h,
            z_near * rcp_d,
            1.0,
        ),
    )
}

#[inline]
fn safe_unit(v: Vec3, fallback: Vec3) -> Vec3 {
    let lsq = v.length_squared();
    if lsq > 1e-8 && lsq.is_finite() {
        v / lsq.sqrt()
    } else {
        fallback
    }
}
