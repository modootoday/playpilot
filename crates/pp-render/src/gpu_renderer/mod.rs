//! Live `wgpu` forward PBR scene renderer: frame-fitted three-cascade shadows,
//! ground-truth ambient occlusion, multi-scatter GGX with analytic image-based
//! lighting, procedural sky, wind-swept foliage, HDR particles, and filmic grading.

mod cooked;
mod frame;
mod material;
mod pak_cache;
mod pipelines;
mod targets;
mod types;

use std::fmt::Debug;
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::fs::{self, File};
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::io::BufWriter;
use std::ops::Range;
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::path::Path;
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use std::sync::mpsc;

use pp_base::{DVec3, EngineError, EngineResult, Mat4, SlotMap, Vec3};
use wgpu::BindingResource;
use wgpu::util::DeviceExt;

use crate::atmosphere::AerialPerspective;
use crate::cloud_noise::{CLOUD_NOISE_SIZE, generate_cloud_noise};
use crate::cooked::SurfaceCoverage;
use crate::frame_plan::{
    FRAME_CASCADES as CASCADE_COUNT, FRAME_SHADOW_SIZE as SHADOW_MAP_SIZE, FrameFeatures, FramePass,
};
use crate::mesh::{MeshData, static_index_element_bytes};
use crate::pipeline_cache::PipelineCacheStats;
use crate::post::{
    COLOR_LUT_SIZE, ColorGradingPreset, Tonemapper, build_color_lut, color_grading_params,
};
use crate::skinning::SkinnedMeshData;
use material::{MaterialMaps, MaterialRow, MaterialTable, create_material_sampler};
pub use pipelines::SceneShader;
use pipelines::{BindLayouts, DEPTH_FORMAT, Pipelines, ShaderSources, bind_group};
#[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
use targets::create_target;
use targets::{RenderTargets, TargetInputs};
use types::{MAX_MATERIALS, material_index};

pub use cooked::{GpuCookedMesh, GpuCookedPart, GpuCookedScene};
pub use pak_cache::GpuPakCache;
pub use types::{
    FoliageBatchDraw, FoliageBatchUpdateReceipt, FoliageBatchUsage, FoliageCullView,
    FoliageFrameReceipt, FoliageInstanceGpu, GpuFoliageBatchId, GpuMeshId, GpuResourceUsage,
    GpuSkinnedMeshId, GpuTextureSetId, MaterialTextures, ParticleGpu, PbrMaterial, PointLightGpu,
    RenderCamera, RenderSettings, RibbonVertex, SceneDepthMode, SceneDrawItem, SceneFrameInput,
    SceneLightingParams, SkinnedDrawItem, StaticFrameReceipt, StaticPassReceipt,
    StaticPreparationReceipt, StaticSurfaceMode, SurfaceLobe,
};

const FRAME_UNIFORM_FLOATS: usize = 340;
const SHADOW_UNIFORM_FLOATS: usize = 36;
const POST_UNIFORM_FLOATS: usize = 8;
const DRAW_INSTANCE_FLOATS: usize = 28;
const FOLIAGE_INSTANCE_FLOATS: usize = 12;
const MAX_SUPPLEMENTAL_FOLIAGE_BATCHES: usize = 4;
const MAX_SUPPLEMENTAL_FOLIAGE_ROWS: usize = 16_384;
const MAX_SUPPLEMENTAL_FOLIAGE_CAPACITY: usize = 1 << 20;
static NEXT_FOLIAGE_OWNER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
const PARTICLE_INSTANCE_FLOATS: usize = 12;
const RIBBON_VERTEX_FLOATS: usize = 9;
const DEBUG_LINE_FLOATS: usize = 7;
const MAX_POINT_LIGHTS: usize = 16;
const MAX_INTERACTORS: usize = 4;
const INITIAL_BONE_CAPACITY: usize = 64;
const DEFAULT_ATLAS_SIZE: u32 = 512;

struct GpuMesh {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_format: wgpu::IndexFormat,
    /// Number of indices; as many more follow with the winding reversed, for mirrored draws.
    index_count: u32,
    /// Local-space bounding sphere used for frustum and cascade culling.
    bounds_center: Vec3,
    bounds_radius: f32,
    bounds_min: Vec3,
    bounds_max: Vec3,
    /// Authored texture set replacing the procedural atlas.
    textures: Option<GpuTextureSetId>,
    surface_mode: StaticSurfaceMode,
    biome_ground: bool,
    biome_profile_valid: bool,
    opaque_vertices: bool,
}

impl GpuMesh {
    /// Indices that keep the outside of the mesh in front when it is drawn at `model`.
    fn index_range(&self, model: &Mat4) -> Range<u32> {
        if model.determinant() < 0.0 {
            self.index_count..self.index_count * 2
        } else {
            0..self.index_count
        }
    }

    fn bytes(&self) -> u64 {
        self.vertex_buffer.size() + self.index_buffer.size()
    }

    /// Frees the buffers now; browsers would otherwise wait for garbage collection.
    fn destroy(&self) {
        self.vertex_buffer.destroy();
        self.index_buffer.destroy();
    }
}

/// Error for a handle that was released or belongs to another renderer.
fn unknown(id: impl Debug) -> EngineError {
    EngineError::InvalidArgument(format!("unknown or released {id:?}"))
}

/// Authored maps and the bind group combining them with the shared resources.
struct TextureSet {
    maps: MaterialMaps,
    bind_group: wgpu::BindGroup,
    coverage: SurfaceCoverage,
    has_emissive_map: bool,
}

struct SurfaceContext {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

/// Growable vertex buffer rewritten every frame.
struct DynamicVertexBuffer {
    label: &'static str,
    buffer: wgpu::Buffer,
    capacity_bytes: usize,
}

impl DynamicVertexBuffer {
    fn new(device: &wgpu::Device, label: &'static str, floats: usize) -> Self {
        let capacity_bytes = (floats * core::mem::size_of::<f32>()).max(16);
        Self {
            label,
            buffer: Self::allocate(device, label, capacity_bytes),
            capacity_bytes,
        }
    }

    fn allocate(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[f32]) {
        if data.is_empty() {
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(data);
        if bytes.len() > self.capacity_bytes {
            self.capacity_bytes = bytes.len().next_power_of_two();
            self.buffer = Self::allocate(device, self.label, self.capacity_bytes);
        }
        queue.write_buffer(&self.buffer, 0, bytes);
    }
}

#[derive(Default)]
struct FoliageBatch {
    buffer: Option<DynamicVertexBuffer>,
    raw: Vec<f32>,
}

fn pack_foliage_rows(instances: &[FoliageInstanceGpu]) -> Vec<f32> {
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
    raw
}

/// Hardware-accelerated `wgpu` forward PBR scene renderer.
pub struct GpuSceneRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface_ctx: Option<SurfaceContext>,
    output_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    adapter_name: String,
    backend_name: String,

    layouts: BindLayouts,
    pipelines: Pipelines,
    shader_sources: ShaderSources,
    depth_mode: SceneDepthMode,
    aerial_perspective: Option<AerialPerspective>,
    procedural_material_origin: Vec3,
    targets: RenderTargets,
    /// Pass order of the last frame, reused until its effects or the viewport size change.
    schedule: Option<(FrameFeatures, Vec<FramePass>)>,
    /// Readback image of headless renders, created on first use and kept while its size fits.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    offscreen: Option<wgpu::Texture>,
    linear_sampler: wgpu::Sampler,
    repeat_sampler: wgpu::Sampler,
    cloud_noise: wgpu::TextureView,
    settings: RenderSettings,
    /// Grading table texture and the look currently baked into it.
    color_lut: wgpu::Texture,
    baked_look: Option<(ColorGradingPreset, Tonemapper)>,
    grading_bind_group: wgpu::BindGroup,
    atlas: MaterialMaps,
    atlas_size: u32,
    atlas_init_ms: f64,
    material_sampler: wgpu::Sampler,
    texture_sets: SlotMap<TextureSet>,
    /// Maps of materials without textures.
    untextured: TextureSet,
    materials: Vec<PbrMaterial>,
    material_table: MaterialTable,
    /// Whether the shader's table no longer matches `materials` and the live texture sets.
    materials_changed: bool,

    /// Kept to rebind the frame resources with a new material table.
    shadow_array_view: wgpu::TextureView,
    shadow_sampler: wgpu::Sampler,
    frame_uniforms: wgpu::Buffer,
    shadow_uniforms: [wgpu::Buffer; CASCADE_COUNT],
    post_uniforms: wgpu::Buffer,
    frame_bind_group: wgpu::BindGroup,
    prepass_bind_group: wgpu::BindGroup,
    shadow_bind_groups: [wgpu::BindGroup; CASCADE_COUNT],
    shadow_layer_views: [wgpu::TextureView; CASCADE_COUNT],
    material_bind_group: wgpu::BindGroup,
    bones_bind_group: wgpu::BindGroup,
    bone_buffer: wgpu::Buffer,
    bone_capacity: usize,

    meshes: SlotMap<GpuMesh>,
    skinned_meshes: SlotMap<GpuMesh>,
    foliage_instance_count: u32,
    foliage_casts_shadows: bool,
    foliage_receipt: std::cell::Cell<FoliageFrameReceipt>,
    foliage_instances: DynamicVertexBuffer,
    foliage_batches: SlotMap<FoliageBatch>,
    foliage_owner: Option<u32>,
    draw_instances: DynamicVertexBuffer,
    static_batching: bool,
    static_preparation_optimized: bool,
    static_packing: frame::StaticPacking,
    static_raw: Vec<f32>,
    static_previous: Vec<f32>,
    static_receipt: StaticFrameReceipt,
    static_preparation_receipt: StaticPreparationReceipt,
    skinned_instances: DynamicVertexBuffer,
    particle_instances: DynamicVertexBuffer,
    ribbon_vertices: DynamicVertexBuffer,
    debug_lines: DynamicVertexBuffer,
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
        let layouts = BindLayouts::new(&device);
        let shader_sources = ShaderSources::builtin();
        let pipelines = Pipelines::new(&device, &layouts, output_format, &shader_sources);

        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pp-csm-shadow-map"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: CASCADE_COUNT as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_array_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("pp-csm-array-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_layer_views = core::array::from_fn(|layer| {
            shadow_tex.create_view(&wgpu::TextureViewDescriptor {
                label: Some("pp-csm-layer-view"),
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: layer as u32,
                array_layer_count: Some(1),
                ..Default::default()
            })
        });
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pp-shadow-compare-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pp-linear-clamp-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let repeat_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("pp-linear-repeat-sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let cloud_noise = create_volume(
            &device,
            "pp-cloud-noise",
            CLOUD_NOISE_SIZE,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        write_volume(&queue, &cloud_noise, &generate_cloud_noise());
        let cloud_noise = cloud_noise.create_view(&wgpu::TextureViewDescriptor::default());
        let color_lut = create_volume(
            &device,
            "pp-color-lut",
            COLOR_LUT_SIZE,
            wgpu::TextureFormat::Rgb10a2Unorm,
        );

        let frame_uniforms =
            create_uniform_buffer(&device, "pp-frame-uniforms", FRAME_UNIFORM_FLOATS);
        let shadow_uniforms: [wgpu::Buffer; CASCADE_COUNT] = core::array::from_fn(|_| {
            create_uniform_buffer(&device, "pp-shadow-uniforms", SHADOW_UNIFORM_FLOATS)
        });
        let post_uniforms = create_uniform_buffer(&device, "pp-post-uniforms", POST_UNIFORM_FLOATS);

        let material_table = MaterialTable::new(&device);
        let frame_bind_group = create_frame_bind_group(
            &device,
            &layouts,
            &frame_uniforms,
            &shadow_array_view,
            &shadow_sampler,
            &material_table,
        );
        let prepass_bind_group = bind_group(
            &device,
            "pp-prepass-bg",
            &layouts.view_uniform,
            &[frame_uniforms.as_entire_binding()],
        );
        let shadow_bind_groups = core::array::from_fn(|cascade| {
            bind_group(
                &device,
                "pp-shadow-bg",
                &layouts.view_uniform,
                &[shadow_uniforms[cascade].as_entire_binding()],
            )
        });

        let atlas_start = web_time::Instant::now();
        let (atlas, atlas_size) = MaterialMaps::atlas(&device, &queue)?;
        let atlas_init_ms = atlas_start.elapsed().as_secs_f64() * 1000.0;
        let material_sampler = create_material_sampler(&device);
        let bone_buffer = create_bone_buffer(&device, INITIAL_BONE_CAPACITY);
        let bones_bind_group = bind_group(
            &device,
            "pp-bones-bg",
            &layouts.bones,
            &[bone_buffer.as_entire_binding()],
        );
        let targets = RenderTargets::new(
            &device,
            &TargetInputs {
                layouts: &layouts,
                frame_uniforms: &frame_uniforms,
                post_uniforms: &post_uniforms,
                linear_sampler: &linear_sampler,
                cloud_noise: &cloud_noise,
                repeat_sampler: &repeat_sampler,
            },
            width,
            height,
        );
        let material_bind_group = atlas.bind(
            &device,
            &layouts,
            &material_sampler,
            &bone_buffer,
            &targets.ssao_view,
        );
        let maps = MaterialMaps::neutral(&device, &queue);
        let untextured = TextureSet {
            bind_group: maps.bind(
                &device,
                &layouts,
                &material_sampler,
                &bone_buffer,
                &targets.ssao_view,
            ),
            maps,
            coverage: SurfaceCoverage::Solid,
            has_emissive_map: false,
        };
        let grading_bind_group = create_grading_bind_group(&device, &layouts, &targets, &color_lut);
        let vertices = |label, floats| DynamicVertexBuffer::new(&device, label, floats);

        Ok(Self {
            foliage_instances: vertices("pp-foliage-instances", 4096 * FOLIAGE_INSTANCE_FLOATS),
            draw_instances: vertices("pp-draw-instances", 256 * DRAW_INSTANCE_FLOATS),
            static_batching: false,
            static_preparation_optimized: true,
            static_packing: frame::StaticPacking::default(),
            static_raw: Vec::new(),
            static_previous: Vec::new(),
            static_receipt: StaticFrameReceipt::default(),
            static_preparation_receipt: StaticPreparationReceipt::default(),
            skinned_instances: vertices("pp-skinned-instances", 64 * DRAW_INSTANCE_FLOATS),
            particle_instances: vertices("pp-particle-instances", 512 * PARTICLE_INSTANCE_FLOATS),
            ribbon_vertices: vertices("pp-ribbon-vertices", 512 * RIBBON_VERTEX_FLOATS),
            debug_lines: vertices("pp-debug-lines", 1024 * DEBUG_LINE_FLOATS),
            device,
            queue,
            surface_ctx,
            output_format,
            width,
            height,
            adapter_name: info.name,
            backend_name: format!("{:?}", info.backend),
            layouts,
            pipelines,
            shader_sources,
            depth_mode: SceneDepthMode::default(),
            aerial_perspective: None,
            procedural_material_origin: Vec3::ZERO,
            targets,
            schedule: None,
            #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
            offscreen: None,
            linear_sampler,
            repeat_sampler,
            cloud_noise,
            settings: RenderSettings::default(),
            color_lut,
            baked_look: None,
            grading_bind_group,
            atlas,
            atlas_size,
            atlas_init_ms,
            material_sampler,
            texture_sets: SlotMap::new(),
            untextured,
            materials: Vec::new(),
            material_table,
            materials_changed: false,
            shadow_array_view,
            shadow_sampler,
            frame_uniforms,
            shadow_uniforms,
            post_uniforms,
            frame_bind_group,
            prepass_bind_group,
            shadow_bind_groups,
            shadow_layer_views,
            material_bind_group,
            bones_bind_group,
            bone_buffer,
            bone_capacity: INITIAL_BONE_CAPACITY,
            meshes: SlotMap::new(),
            skinned_meshes: SlotMap::new(),
            foliage_instance_count: 0,
            foliage_batches: SlotMap::new(),
            foliage_owner: None,
            foliage_casts_shadows: true,
            foliage_receipt: std::cell::Cell::new(FoliageFrameReceipt::default()),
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
        self.schedule = None;
        self.targets = RenderTargets::new(
            &self.device,
            &TargetInputs {
                layouts: &self.layouts,
                frame_uniforms: &self.frame_uniforms,
                post_uniforms: &self.post_uniforms,
                linear_sampler: &self.linear_sampler,
                cloud_noise: &self.cloud_noise,
                repeat_sampler: &self.repeat_sampler,
            },
            w,
            h,
        );
        self.rebuild_material_bind_groups();
        self.grading_bind_group =
            create_grading_bind_group(&self.device, &self.layouts, &self.targets, &self.color_lut);
    }

    /// Opt in to compatible solid static batching and conservative affine
    /// bounds culling. Cutout and blended order is preserved. Solid instances
    /// may be reordered, so callers needing coplanar draw-order semantics
    /// should leave the default input-order mode enabled.
    pub fn set_static_batching(&mut self, enabled: bool) {
        if self.static_batching != enabled {
            self.static_previous.clear();
            self.static_batching = enabled;
        }
    }

    /// Enable reusable per-frame solid visibility and differential instance
    /// uploads in batched mode. Enabled by default; disabling provides a
    /// same-scene reference path for performance diagnosis, not a different LOD.
    pub fn set_static_preparation_optimized(&mut self, enabled: bool) {
        if self.static_preparation_optimized != enabled {
            self.static_previous.clear();
            self.static_preparation_optimized = enabled;
        }
    }

    /// Actual CPU preparation and queue writes for the last encoded frame.
    pub fn static_preparation_receipt(&self) -> StaticPreparationReceipt {
        self.static_preparation_receipt
    }

    /// Current camera depth convention; shadow depth is always conventional.
    pub fn depth_mode(&self) -> SceneDepthMode {
        self.depth_mode
    }

    /// Select infinite reversed camera depth or the default finite forward convention.
    /// Pipeline variants are cached and the current shader source is retained.
    pub fn set_depth_mode(&mut self, mode: SceneDepthMode) {
        if self.depth_mode != mode {
            self.pipelines = self.pipelines.for_depth_mode(
                &self.device,
                &self.layouts,
                self.output_format,
                &self.shader_sources,
                mode,
            );
            self.depth_mode = mode;
        }
    }

    /// Current opt-in physical aerial perspective; None retains existing artistic fog.
    pub fn aerial_perspective(&self) -> Option<AerialPerspective> {
        self.aerial_perspective
    }

    /// Replaces aerial perspective settings for the next frame, independently of depth mode.
    /// Supply the camera's absolute altitude even when render coordinates are rebased.
    /// Built-in scene/effect shaders implement this transfer; custom hot-reloaded programs
    /// must retain the corresponding aerial uniform fields and transfer functions.
    pub fn set_aerial_perspective(&mut self, settings: Option<AerialPerspective>) {
        self.aerial_perspective = settings;
    }

    /// Set the absolute world origin of the current render-relative scene.
    ///
    /// Only the built-in procedural static triplanar material coordinates and
    /// macro noise use this offset; camera, light, depth, fog, authored UVs,
    /// skinned materials and explicit water UVs remain unchanged. Set it in the
    /// same frame as rebased model/camera transforms. Default is zero.
    /// The GPU receives f32 metre coordinates; finite representability is
    /// checked, but arbitrary large-world submillimeter precision is not promised.
    /// Reconstructed material coordinates outside the practical f32 phase
    /// domain (absolute components over 10 million metres, or nonfinite)
    /// use the existing local material lookup instead.
    pub fn set_procedural_material_origin(&mut self, origin: DVec3) -> EngineResult<()> {
        let packed = origin.as_vec3();
        if !origin.is_finite() || !packed.is_finite() {
            return Err(EngineError::InvalidArgument(
                "procedural material origin must be finite and f32-representable".into(),
            ));
        }
        self.procedural_material_origin = packed;
        Ok(())
    }

    /// Logical static payload and actual opaque/cutout draw receipt for the last encoded frame.
    pub fn static_frame_receipt(&self) -> StaticFrameReceipt {
        self.static_receipt
    }

    /// Returns the persistent quality and look settings.
    pub fn settings(&self) -> RenderSettings {
        self.settings
    }

    /// Replaces the quality and look settings starting with the next frame.
    pub fn set_settings(&mut self, settings: RenderSettings) {
        self.settings = settings;
    }

    /// Rebakes the color grading table when the preset or display transform changed.
    fn update_color_lut(&mut self, preset: ColorGradingPreset) {
        let look = (preset, self.settings.tonemapper);
        if self.baked_look != Some(look) {
            let table = build_color_lut(&color_grading_params(preset), look.1);
            write_volume(&self.queue, &self.color_lut, bytemuck::cast_slice(&table));
            self.baked_look = Some(look);
        }
    }

    fn bind_material(&self, maps: &MaterialMaps) -> wgpu::BindGroup {
        maps.bind(
            &self.device,
            &self.layouts,
            &self.material_sampler,
            &self.bone_buffer,
            &self.targets.ssao_view,
        )
    }

    /// Rebinds every material after the bone buffer or the occlusion target was recreated.
    fn rebuild_material_bind_groups(&mut self) {
        self.material_bind_group = self.bind_material(&self.atlas);
        self.untextured.bind_group = self.bind_material(&self.untextured.maps);
        for (_, set) in self.texture_sets.iter_mut() {
            set.bind_group = set.maps.bind(
                &self.device,
                &self.layouts,
                &self.material_sampler,
                &self.bone_buffer,
                &self.targets.ssao_view,
            );
        }
    }

    /// Uploads authored maps, such as those of a cooked glTF material, and returns their handle.
    pub fn upload_texture_set(
        &mut self,
        textures: &MaterialTextures<'_>,
    ) -> EngineResult<GpuTextureSetId> {
        let maps = [
            Some(textures.base_color),
            textures.normal,
            textures.occlusion_roughness_metallic,
            textures.emissive,
        ];
        let maps = MaterialMaps::authored(&self.device, &self.queue, maps)?;
        self.insert_texture_set(maps, textures.coverage, textures.emissive.is_some())
    }

    fn insert_texture_set(
        &mut self,
        maps: MaterialMaps,
        coverage: SurfaceCoverage,
        has_emissive_map: bool,
    ) -> EngineResult<GpuTextureSetId> {
        let set = TextureSet {
            bind_group: self.bind_material(&maps),
            maps,
            coverage,
            has_emissive_map,
        };
        self.texture_sets.insert(set).map(GpuTextureSetId)
    }

    /// Frees the textures of a set. Meshes that still use it show the procedural atlas again.
    pub fn release_texture_set(&mut self, id: GpuTextureSetId) -> EngineResult<()> {
        let set = self.texture_sets.remove(id.0).ok_or_else(|| unknown(id))?;
        set.maps.destroy();
        self.materials_changed = true;
        Ok(())
    }

    /// Replaces the materials that draws pick with [`SceneDrawItem::with_pbr_material`].
    ///
    /// Every texture set must be live and every factor valid; otherwise the previous list stays. A material whose set is released later shades with its factors alone.
    pub fn set_materials(&mut self, materials: &[PbrMaterial]) -> EngineResult<()> {
        if materials.len() > MAX_MATERIALS {
            return Err(EngineError::OutOfCapacity(format!(
                "{} materials exceed the limit of {MAX_MATERIALS}",
                materials.len()
            )));
        }
        for (index, material) in materials.iter().enumerate() {
            self.check_texture_set(material.textures)?;
            if !material.is_valid() {
                return Err(EngineError::InvalidArgument(format!(
                    "material {index} has a invalid factor"
                )));
            }
        }
        if self.materials != materials {
            self.materials = materials.to_vec();
            self.materials_changed = true;
        }
        Ok(())
    }

    /// Uploads the material table if the list or one of its texture sets changed.
    fn update_material_table(&mut self) {
        if !std::mem::take(&mut self.materials_changed) {
            return;
        }
        let sets = &self.texture_sets;
        let rows = self.materials.iter().map(|material| {
            let set = material.textures.and_then(|id| sets.get(id.0));
            MaterialRow::new(material, set.is_some_and(|set| set.has_emissive_map))
        });
        if self.material_table.write(&self.device, &self.queue, rows) {
            self.frame_bind_group = create_frame_bind_group(
                &self.device,
                &self.layouts,
                &self.frame_uniforms,
                &self.shadow_array_view,
                &self.shadow_sampler,
                &self.material_table,
            );
        }
    }

    /// Frees the buffers of a static mesh. Its texture set stays, since others may share it.
    pub fn release_mesh(&mut self, id: GpuMeshId) -> EngineResult<()> {
        let mesh = self.meshes.remove(id.0).ok_or_else(|| unknown(id))?;
        mesh.destroy();
        Ok(())
    }

    /// Skinned counterpart of [`release_mesh`](Self::release_mesh).
    pub fn release_skinned_mesh(&mut self, id: GpuSkinnedMeshId) -> EngineResult<()> {
        let mesh = self
            .skinned_meshes
            .remove(id.0)
            .ok_or_else(|| unknown(id))?;
        mesh.destroy();
        Ok(())
    }

    /// Counts the live uploads and their GPU memory, for streaming budgets and leak checks.
    pub fn resource_usage(&self) -> GpuResourceUsage {
        let meshes = self.meshes.iter().chain(self.skinned_meshes.iter());
        GpuResourceUsage {
            meshes: self.meshes.len(),
            skinned_meshes: self.skinned_meshes.len(),
            texture_sets: self.texture_sets.len(),
            mesh_bytes: meshes.map(|(_, mesh)| mesh.bytes()).sum(),
            texture_bytes: self
                .texture_sets
                .iter()
                .map(|(_, set)| set.maps.bytes())
                .sum(),
        }
    }

    /// Shades a static mesh with an authored texture set, or with the atlas again for `None`.
    ///
    /// Maps multiply the per-vertex material and follow the mesh UVs.
    pub fn set_mesh_textures(
        &mut self,
        mesh: GpuMeshId,
        textures: Option<GpuTextureSetId>,
    ) -> EngineResult<()> {
        self.check_texture_set(textures)?;
        let slot = self.meshes.get_mut(mesh.0).ok_or_else(|| unknown(mesh))?;
        if slot.biome_ground && textures.is_some() {
            return Err(EngineError::InvalidArgument(
                "biome ground profiles are not authored texture UVs".into(),
            ));
        }
        slot.textures = textures;
        Ok(())
    }

    /// Skinned counterpart of [`set_mesh_textures`](Self::set_mesh_textures).
    pub fn set_skinned_mesh_textures(
        &mut self,
        mesh: GpuSkinnedMeshId,
        textures: Option<GpuTextureSetId>,
    ) -> EngineResult<()> {
        self.check_texture_set(textures)?;
        let slot = self
            .skinned_meshes
            .get_mut(mesh.0)
            .ok_or_else(|| unknown(mesh))?;
        slot.textures = textures;
        Ok(())
    }

    fn check_texture_set(&self, textures: Option<GpuTextureSetId>) -> EngineResult<()> {
        match textures {
            Some(id) if !self.texture_sets.contains(id.0) => Err(unknown(id)),
            _ => Ok(()),
        }
    }

    fn live_set(&self, id: Option<GpuTextureSetId>) -> Option<&TextureSet> {
        id.and_then(|id| self.texture_sets.get(id.0))
    }

    /// Returns the maps of a material, neutral ones if it has none.
    fn material_maps(&self, material: &PbrMaterial) -> &TextureSet {
        self.live_set(material.textures).unwrap_or(&self.untextured)
    }

    /// Returns the entry of the material list that a draw picked, with its table row.
    fn picked_material(&self, material_id: u32) -> Option<(&PbrMaterial, u32)> {
        let index = material_index(material_id)?;
        let row = u32::try_from(index + 1).ok()?;
        self.materials.get(index).map(|material| (material, row))
    }

    /// Returns the maps shading a draw of `mesh`; `None` stands for the procedural atlas.
    fn texture_set(&self, mesh: &GpuMesh, material_id: u32) -> Option<&TextureSet> {
        match self.picked_material(material_id) {
            Some((material, _)) => Some(self.material_maps(material)),
            None => self.live_set(mesh.textures),
        }
    }

    /// Returns how a draw of `mesh` covers what is behind it.
    fn coverage(&self, mesh: &GpuMesh, material_id: u32) -> SurfaceCoverage {
        self.texture_set(mesh, material_id)
            .map_or(SurfaceCoverage::Solid, |set| set.coverage)
    }

    /// Returns the bind group shading a draw of `mesh` in the scene pass.
    fn draw_bindings(&self, mesh: &GpuMesh, material_id: u32) -> &wgpu::BindGroup {
        self.texture_set(mesh, material_id)
            .map_or(&self.material_bind_group, |set| &set.bind_group)
    }

    /// Opt a live static mesh into an explicit surface mode.
    ///
    /// Opaque water requires opaque vertex colors and canonical world-aligned
    /// metre XZ UVs on a horizontal surface. The caller owns the UV contract.
    /// Actual draws with authored textures/materials, non-opaque tint/vertices,
    /// another atlas layer/lobe or a custom PBR shader fall back to ordinary PBR; skinned
    /// draws never use this mode. Replacement retains the requested mode.
    pub fn set_static_surface_mode(
        &mut self,
        id: GpuMeshId,
        mode: StaticSurfaceMode,
    ) -> EngineResult<()> {
        let mesh = self.meshes.get_mut(id.0).ok_or_else(|| unknown(id))?;
        if mode == StaticSurfaceMode::OpaqueWater && mesh.biome_ground {
            return Err(EngineError::InvalidArgument(
                "biome ground and opaque water are mutually exclusive".into(),
            ));
        }
        if mode == StaticSurfaceMode::OpaqueWater && !mesh.opaque_vertices {
            return Err(EngineError::InvalidArgument(
                "opaque water requires opaque vertices".into(),
            ));
        }
        mesh.surface_mode = mode;
        Ok(())
    }

    /// Opts a generated static terrain mesh into the built-in biome ground material.
    /// UV.xy explicitly carries finite unit-interval cover and dry/litter factors.
    /// The mesh must be opaque, untextured PBR; replacements retain this contract.
    /// Only the default solid MossEarth draw and built-in shader interpret the profile.
    /// A caller needing authored UVs must disable this mode and supply them.
    pub fn set_static_biome_ground(&mut self, id: GpuMeshId, enabled: bool) -> EngineResult<()> {
        let mesh = self.meshes.get_mut(id.0).ok_or_else(|| unknown(id))?;
        if enabled
            && (!mesh.biome_profile_valid
                || mesh.textures.is_some()
                || mesh.surface_mode != StaticSurfaceMode::Pbr)
        {
            return Err(EngineError::InvalidArgument(
                "biome ground requires opaque unit-interval profiles and untextured PBR".into(),
            ));
        }
        mesh.biome_ground = enabled;
        Ok(())
    }

    /// Uploads a validated [`MeshData`] to GPU buffers and returns its handle.
    pub fn upload_mesh(&mut self, mesh: &MeshData) -> EngineResult<GpuMeshId> {
        let gpu = upload_mesh_buffers(&self.device, mesh)?;
        self.meshes.insert(gpu).map(GpuMeshId)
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
        self.skinned_meshes.insert(gpu).map(GpuSkinnedMeshId)
    }

    /// Replaces the GPU vertex/index buffers of an existing mesh handle, keeping its textures.
    pub fn replace_mesh(&mut self, id: GpuMeshId, mesh: &MeshData) -> EngineResult<()> {
        let slot = self.meshes.get_mut(id.0).ok_or_else(|| unknown(id))?;
        if slot.biome_ground && !valid_biome_ground_profile(mesh) {
            return Err(EngineError::InvalidArgument(
                "invalid biome ground replacement profile".into(),
            ));
        }
        let replacement = GpuMesh {
            textures: slot.textures,
            surface_mode: slot.surface_mode,
            biome_ground: slot.biome_ground,
            ..upload_mesh_buffers(&self.device, mesh)?
        };
        std::mem::replace(slot, replacement).destroy();
        Ok(())
    }

    /// Stage all mesh buffers before publishing any replacement. Handles and
    /// material bindings remain stable; recoverable upload errors leave all old buffers live.
    /// Asynchronous device loss or GPU out-of-memory is not recoverable here.
    pub fn replace_mesh_batch(&mut self, meshes: &[(GpuMeshId, &MeshData)]) -> EngineResult<()> {
        for (index, &(id, mesh)) in meshes.iter().enumerate() {
            if meshes[..index].iter().any(|(previous, _)| *previous == id) {
                return Err(EngineError::InvalidArgument(
                    "duplicate mesh replacement handle".into(),
                ));
            }
            let current = self.meshes.get(id.0).ok_or_else(|| unknown(id))?;
            if current.biome_ground && !valid_biome_ground_profile(mesh) {
                return Err(EngineError::InvalidArgument(
                    "invalid biome ground replacement profile".into(),
                ));
            }
        }
        let mut staged: Vec<(GpuMeshId, GpuMesh)> = Vec::with_capacity(meshes.len());
        for &(id, mesh) in meshes {
            let current = self.meshes.get(id.0).ok_or_else(|| unknown(id))?;
            let textures = current.textures;
            let surface_mode = current.surface_mode;
            let biome_ground = current.biome_ground;
            match upload_mesh_buffers(&self.device, mesh) {
                Ok(buffers) => staged.push((
                    id,
                    GpuMesh {
                        textures,
                        surface_mode,
                        biome_ground,
                        ..buffers
                    },
                )),
                Err(err) => {
                    for (_, buffers) in staged {
                        buffers.destroy();
                    }
                    return Err(err);
                }
            }
        }
        // Every distinct handle was checked, and no slot-map mutation has
        // occurred since validation. Publishing cannot fail for valid IDs.
        for (id, replacement) in staged {
            let slot = self.meshes.get_mut(id.0).ok_or_else(|| unknown(id))?;
            std::mem::replace(slot, replacement).destroy();
        }
        Ok(())
    }

    /// Builds a lossless camera-only selection volume for the actual raster
    /// projection and mesh. Shadow-casting or reloaded foliage shaders are
    /// deliberately unfiltered, as their visibility/deformation is unknown.
    pub fn foliage_cull_view(&self, mesh: GpuMeshId, camera: RenderCamera) -> FoliageCullView {
        self.foliage_batch_cull_view(mesh, camera, self.foliage_casts_shadows)
    }

    /// Cull a batch with its actual shadow policy; casting and unknown shaders fail open.
    pub fn foliage_batch_cull_view(
        &self,
        mesh: GpuMeshId,
        camera: RenderCamera,
        casts_shadows: bool,
    ) -> FoliageCullView {
        if casts_shadows
            || !self.shader_sources.is_builtin(SceneShader::Foliage)
            || self.width == 0
            || self.height == 0
            || !camera.position.is_finite()
            || !camera.target.is_finite()
            || !camera.up.is_finite()
            || !camera.fov_y_rad.is_finite()
            || !camera.near.is_finite()
            || !camera.far.is_finite()
            || (camera.target - camera.position).length_squared() < 1e-6
        {
            return FoliageCullView::default();
        }
        let Some(mesh) = self.meshes.get(mesh.0) else {
            return FoliageCullView::default();
        };
        if !mesh.bounds_min.is_finite() || !mesh.bounds_max.is_finite() {
            return FoliageCullView::default();
        }
        let vp = camera
            .proj_matrix_for_depth(self.width as f32 / self.height as f32, self.depth_mode)
            * camera.view_matrix();
        if !vp.is_finite() {
            return FoliageCullView::default();
        }
        FoliageCullView::from_view_projection(vp, mesh.bounds_min, mesh.bounds_max)
    }

    /// Select foliage shadow submission without affecting static mesh shadows.
    /// Defaults to true, preserving existing users.
    pub fn set_foliage_shadows(&mut self, enabled: bool) {
        self.foliage_casts_shadows = enabled;
    }
    pub fn foliage_frame_receipt(&self) -> FoliageFrameReceipt {
        self.foliage_receipt.get()
    }
    pub fn foliage_buffer_capacity_bytes(&self) -> usize {
        self.foliage_instances.capacity_bytes
    }

    /// Uploads or replaces the persistent GPU-instanced foliage array.
    pub fn update_foliage_instances(&mut self, instances: &[FoliageInstanceGpu]) {
        self.foliage_instance_count = u32::try_from(instances.len()).unwrap_or(u32::MAX);
        let raw = pack_foliage_rows(instances);
        self.foliage_instances
            .upload(&self.device, &self.queue, &raw);
    }

    /// Creates an empty supplemental row slot, at most four per renderer.
    /// GPU allocation is lazy, and mesh ownership always remains with the caller.
    pub fn create_foliage_batch(&mut self) -> EngineResult<GpuFoliageBatchId> {
        if self.foliage_batches.len() >= MAX_SUPPLEMENTAL_FOLIAGE_BATCHES {
            return Err(EngineError::OutOfCapacity(
                "supplemental foliage slot limit".into(),
            ));
        }
        let owner = match self.foliage_owner {
            Some(owner) => owner,
            None => {
                use std::sync::atomic::Ordering::Relaxed;
                let mut current = NEXT_FOLIAGE_OWNER.load(Relaxed);
                let owner = loop {
                    let next = current.checked_add(1).ok_or_else(|| {
                        EngineError::OutOfCapacity("foliage renderer identities exhausted".into())
                    })?;
                    match NEXT_FOLIAGE_OWNER.compare_exchange_weak(current, next, Relaxed, Relaxed)
                    {
                        Ok(id) => break id,
                        Err(actual) => current = actual,
                    }
                };
                self.foliage_owner = Some(owner);
                owner
            }
        };
        self.foliage_batches
            .insert(FoliageBatch::default())
            .map(|id| GpuFoliageBatchId(owner, id))
    }

    fn foliage_batch(&self, id: GpuFoliageBatchId) -> Option<&FoliageBatch> {
        if self.foliage_owner != Some(id.0) {
            return None;
        }
        self.foliage_batches.get(id.1)
    }

    /// Replaces only this batch. Empty clears rows, retaining allocated capacity;
    /// release frees that capacity. Repeated bit-identical packed rows write nothing.
    /// The checked maximum is 16,384 rows and 1 MiB capacity per slot (4 MiB total).
    pub fn update_foliage_batch(
        &mut self,
        id: GpuFoliageBatchId,
        instances: &[FoliageInstanceGpu],
    ) -> EngineResult<FoliageBatchUpdateReceipt> {
        let old = self.foliage_batch(id).ok_or_else(|| unknown(id))?;
        if instances.len() > MAX_SUPPLEMENTAL_FOLIAGE_ROWS {
            return Err(EngineError::OutOfCapacity(
                "supplemental foliage row limit".into(),
            ));
        }
        if instances.iter().any(|i| {
            !i.position.is_finite()
                || !i.scale.is_finite()
                || !i.height_mul.is_finite()
                || !i.yaw.is_finite()
                || !i.phase.is_finite()
                || !i.tip_boost.is_finite()
                || i.color.iter().any(|v| !v.is_finite())
        }) {
            return Err(EngineError::InvalidArgument(
                "nonfinite supplemental foliage row".into(),
            ));
        }
        let bytes = instances
            .len()
            .checked_mul(FOLIAGE_INSTANCE_FLOATS * core::mem::size_of::<f32>())
            .ok_or_else(|| EngineError::OutOfCapacity("foliage byte overflow".into()))?;
        let capacity = old.buffer.as_ref().map_or(0, |b| b.capacity_bytes);
        let needed = if bytes == 0 {
            0
        } else {
            bytes
                .checked_next_power_of_two()
                .ok_or_else(|| EngineError::OutOfCapacity("foliage capacity overflow".into()))?
        };
        if needed > MAX_SUPPLEMENTAL_FOLIAGE_CAPACITY
            || needed as u64 > self.device.limits().max_buffer_size
        {
            return Err(EngineError::OutOfCapacity(
                "supplemental foliage buffer limit".into(),
            ));
        }
        let raw = pack_foliage_rows(instances);
        let same =
            bytemuck::cast_slice::<f32, u8>(&old.raw) == bytemuck::cast_slice::<f32, u8>(&raw);
        if same {
            return Ok(FoliageBatchUpdateReceipt {
                rows: instances.len(),
                written_bytes: 0,
                capacity_bytes: capacity,
            });
        }
        let batch = self
            .foliage_batches
            .get_mut(id.1)
            .ok_or_else(|| unknown(id))?;
        if needed > capacity {
            let mut next = DynamicVertexBuffer::new(
                &self.device,
                "pp-supplemental-foliage",
                needed / core::mem::size_of::<f32>(),
            );
            next.upload(&self.device, &self.queue, &raw);
            if let Some(old) = batch.buffer.replace(next) {
                old.buffer.destroy();
            }
        } else if let Some(buffer) = batch.buffer.as_mut() {
            buffer.upload(&self.device, &self.queue, &raw);
        }
        batch.raw = raw;
        Ok(FoliageBatchUpdateReceipt {
            rows: instances.len(),
            written_bytes: bytes,
            capacity_bytes: capacity.max(needed),
        })
    }

    /// Releases the row slot only; the separately uploaded mesh is not owned here.
    pub fn release_foliage_batch(&mut self, id: GpuFoliageBatchId) -> EngineResult<()> {
        if self.foliage_batch(id).is_none() {
            return Err(unknown(id));
        }
        let batch = self
            .foliage_batches
            .remove(id.1)
            .ok_or_else(|| unknown(id))?;
        if let Some(buffer) = batch.buffer {
            buffer.buffer.destroy();
        }
        Ok(())
    }

    pub fn foliage_batch_usage(&self) -> FoliageBatchUsage {
        let mut usage = FoliageBatchUsage {
            slots: self.foliage_batches.len(),
            ..Default::default()
        };
        for (_, batch) in self.foliage_batches.iter() {
            usage.rows += batch.raw.len() / FOLIAGE_INSTANCE_FLOATS;
            usage.capacity_bytes += batch.buffer.as_ref().map_or(0, |b| b.capacity_bytes);
        }
        usage
    }

    fn validate_foliage_batches(&self, draws: &[FoliageBatchDraw]) -> EngineResult<()> {
        if draws.len() > MAX_SUPPLEMENTAL_FOLIAGE_BATCHES {
            return Err(EngineError::OutOfCapacity(
                "supplemental foliage descriptor limit".into(),
            ));
        }
        for (i, draw) in draws.iter().enumerate() {
            if self.foliage_batch(draw.batch).is_none() {
                return Err(unknown(draw.batch));
            }
            if self.meshes.get(draw.mesh.0).is_none() {
                return Err(unknown(draw.mesh));
            }
            if draws[..i]
                .iter()
                .any(|previous| previous.batch == draw.batch)
            {
                return Err(EngineError::InvalidArgument(
                    "duplicate supplemental foliage slot".into(),
                ));
            }
        }
        Ok(())
    }
    /// Replaces one WGSL program and rebuilds the pipelines that use it.
    ///
    /// Compilation runs inside a validation scope. If the source or any pipeline using it is
    /// rejected, the error is returned and rendering continues with the previous pipelines.
    /// Sky programs must provide both the conventional `vs_fullscreen` and
    /// mode-aware `vs_sky` entries; both variants are validated before activation.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn reload_shader(&mut self, shader: SceneShader, wgsl: &str) -> EngineResult<()> {
        let sources = self.shader_sources.with(shader, wgsl);
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipelines = self.pipelines.rebuilt(
            &self.device,
            &self.layouts,
            self.output_format,
            &sources,
            shader,
            self.depth_mode,
        );
        // Sky has distinct vertex entry points. Validate both before a later
        // infallible mode switch can activate the reloaded program.
        let pipelines = if shader == SceneShader::Sky {
            let other = match self.depth_mode {
                SceneDepthMode::ForwardFinite => SceneDepthMode::ReverseInfinite,
                SceneDepthMode::ReverseInfinite => SceneDepthMode::ForwardFinite,
            };
            pipelines
                .for_depth_mode(
                    &self.device,
                    &self.layouts,
                    self.output_format,
                    &sources,
                    other,
                )
                .for_depth_mode(
                    &self.device,
                    &self.layouts,
                    self.output_format,
                    &sources,
                    self.depth_mode,
                )
        } else {
            pipelines
        };
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(EngineError::InvalidArgument(format!(
                "{shader:?} shader reload rejected: {err}"
            )));
        }
        self.pipelines = pipelines;
        self.shader_sources = sources;
        Ok(())
    }

    /// Returns the readback image for the current size, recreating it after a resize.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    fn offscreen_texture(&mut self) -> EngineResult<wgpu::Texture> {
        if self.surface_ctx.is_some() {
            return Err(EngineError::InvalidArgument(
                "render_frame_to_rgba8 requires a headless renderer".into(),
            ));
        }
        if let Some(texture) = &self.offscreen
            && (texture.width(), texture.height()) == (self.width, self.height)
        {
            return Ok(texture.clone());
        }
        let texture = create_target(
            &self.device,
            "pp-offscreen-output",
            (self.width, self.height),
            self.output_format,
            wgpu::TextureUsages::COPY_SRC,
        );
        self.offscreen = Some(texture.clone());
        Ok(texture)
    }

    /// Renders a frame to the offscreen target and reads back packed RGBA8 pixels.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn render_frame_to_rgba8(&mut self, input: &SceneFrameInput<'_>) -> EngineResult<Vec<u8>> {
        self.render_frame_to_rgba8_with_foliage_batches(input, &[])
    }

    /// Headless render with explicit supplemental foliage draws.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub fn render_frame_to_rgba8_with_foliage_batches(
        &mut self,
        input: &SceneFrameInput<'_>,
        batches: &[FoliageBatchDraw],
    ) -> EngineResult<Vec<u8>> {
        self.validate_foliage_batches(batches)?;
        let offscreen = self.offscreen_texture()?;
        let output_view = offscreen.create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pp-headless-frame-encoder"),
            });
        self.encode_frame(&mut encoder, input, &output_view, batches)?;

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
                texture: &offscreen,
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
        self.render_frame_to_surface_with_foliage_batches(input, &[], overlay_cb)
    }

    /// Surface render with explicit supplemental foliage draws.
    pub fn render_frame_to_surface_with_foliage_batches<F>(
        &mut self,
        input: &SceneFrameInput<'_>,
        batches: &[FoliageBatchDraw],
        overlay_cb: F,
    ) -> EngineResult<()>
    where
        F: FnOnce(&wgpu::Device, &wgpu::Queue, &mut wgpu::CommandEncoder, &wgpu::TextureView),
    {
        self.validate_foliage_batches(batches)?;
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
        self.encode_frame(&mut encoder, input, &view, batches)?;
        overlay_cb(&self.device, &self.queue, &mut encoder, &view);
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(surface_tex);
        Ok(())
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

    /// Returns how many pipelines were compiled and how many a shader reload could keep.
    pub fn pipeline_cache_stats(&self) -> PipelineCacheStats {
        self.pipelines.cache_stats()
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

fn create_frame_bind_group(
    device: &wgpu::Device,
    layouts: &BindLayouts,
    frame_uniforms: &wgpu::Buffer,
    shadow_array_view: &wgpu::TextureView,
    shadow_sampler: &wgpu::Sampler,
    materials: &MaterialTable,
) -> wgpu::BindGroup {
    bind_group(
        device,
        "pp-frame-bg",
        &layouts.frame,
        &[
            frame_uniforms.as_entire_binding(),
            BindingResource::TextureView(shadow_array_view),
            BindingResource::Sampler(shadow_sampler),
            materials.binding(),
        ],
    )
}

fn create_grading_bind_group(
    device: &wgpu::Device,
    layouts: &BindLayouts,
    targets: &RenderTargets,
    color_lut: &wgpu::Texture,
) -> wgpu::BindGroup {
    let lut_view = color_lut.create_view(&wgpu::TextureViewDescriptor::default());
    bind_group(
        device,
        "pp-grading-bg",
        &layouts.grading,
        &[
            BindingResource::TextureView(&targets.bloom_levels[0].view),
            BindingResource::TextureView(&lut_view),
        ],
    )
}

/// Creates a cubic 3D texture with four-byte texels.
fn create_volume(
    device: &wgpu::Device,
    label: &str,
    size: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: size,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// Replaces the contents of a texture made by [`create_volume`].
fn write_volume(queue: &wgpu::Queue, texture: &wgpu::Texture, texels: &[u8]) {
    queue.write_texture(
        texture.as_image_copy(),
        texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(texture.width() * 4),
            rows_per_image: Some(texture.height()),
        },
        texture.size(),
    );
}

/// Smallest sphere centered on the bounding box that contains every position.
fn mesh_bounds(positions: impl Iterator<Item = [f32; 3]> + Clone) -> (Vec3, f32, Vec3, Vec3) {
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for p in positions.clone() {
        lo = lo.min(Vec3::from_array(p));
        hi = hi.max(Vec3::from_array(p));
    }
    if lo.x > hi.x {
        return (Vec3::ZERO, 0.0, Vec3::ZERO, Vec3::ZERO);
    }
    let center = (lo + hi) * 0.5;
    let radius_sq = positions.fold(0.0_f32, |acc, p| {
        acc.max((Vec3::from_array(p) - center).length_squared())
    });
    (center, radius_sq.sqrt(), lo, hi)
}

fn winding_indices(indices: &[u32]) -> impl Iterator<Item = u32> + '_ {
    let reversed = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[a, b, c]| [a, c, b]);
    indices.iter().copied().chain(reversed.flatten())
}

fn create_mesh_buffers(
    device: &wgpu::Device,
    label: &str,
    vertex_bytes: &[u8],
    indices: &[u32],
    index_format: wgpu::IndexFormat,
    (bounds_center, bounds_radius, bounds_min, bounds_max): (Vec3, f32, Vec3, Vec3),
) -> GpuMesh {
    // Zero-sized buffers cannot be bound, so empty meshes keep one unused word.
    let non_empty = |bytes: &[u8]| {
        if bytes.is_empty() {
            vec![0_u8; 4]
        } else {
            bytes.to_vec()
        }
    };

    let create = |contents: &[u8], usage| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: &non_empty(contents),
            usage,
        })
    };
    let index_buffer = match index_format {
        wgpu::IndexFormat::Uint16 => {
            // The static uploader selected this format only after validating
            // every source ordinal fits. Both windings use element offsets.
            let packed: Vec<u16> = winding_indices(indices).map(|i| i as u16).collect();
            create(bytemuck::cast_slice(&packed), wgpu::BufferUsages::INDEX)
        }
        wgpu::IndexFormat::Uint32 => {
            let packed: Vec<u32> = winding_indices(indices).collect();
            create(bytemuck::cast_slice(&packed), wgpu::BufferUsages::INDEX)
        }
    };
    GpuMesh {
        vertex_buffer: create(vertex_bytes, wgpu::BufferUsages::VERTEX),
        index_buffer,
        index_format,
        index_count: indices
            .len()
            .checked_mul(2)
            .and_then(|n| u32::try_from(n).ok())
            .map_or(0, |count| count / 2),
        bounds_center,
        bounds_radius,
        bounds_min,
        bounds_max,
        textures: None,
        surface_mode: StaticSurfaceMode::Pbr,
        biome_ground: false,
        biome_profile_valid: false,
        opaque_vertices: false,
    }
}

fn valid_biome_ground_profile(mesh: &MeshData) -> bool {
    mesh.vertices.iter().all(|v| {
        v.color[3] == 1.0
            && v.uv_rough_metal[..2]
                .iter()
                .all(|x| (0.0..=1.0).contains(x))
    })
}

fn upload_mesh_buffers(device: &wgpu::Device, mesh: &MeshData) -> EngineResult<GpuMesh> {
    if !mesh.is_valid() {
        return Err(EngineError::InvalidArgument(
            "mesh failed validity check before GPU upload".into(),
        ));
    }
    let mut buffers = create_mesh_buffers(
        device,
        "pp-mesh",
        bytemuck::cast_slice(&mesh.packed_vertices()),
        &mesh.indices,
        if static_index_element_bytes(&mesh.indices) == 2 {
            wgpu::IndexFormat::Uint16
        } else {
            wgpu::IndexFormat::Uint32
        },
        mesh_bounds(mesh.vertices.iter().map(|v| v.pos)),
    );
    buffers.opaque_vertices = mesh.vertices.iter().all(|vertex| vertex.color[3] == 1.0);
    buffers.biome_profile_valid = valid_biome_ground_profile(mesh);
    Ok(buffers)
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
    Ok(create_mesh_buffers(
        device,
        "pp-skinned-mesh",
        bytemuck::cast_slice(&mesh.packed_words()),
        &mesh.indices,
        wgpu::IndexFormat::Uint32,
        mesh_bounds(mesh.vertices.iter().map(|v| v.pos)),
    ))
}

fn create_uniform_buffer(device: &wgpu::Device, label: &str, floats: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (floats * core::mem::size_of::<f32>()) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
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

#[cfg(test)]
mod static_index_width_tests {
    use super::*;
    use crate::mesh::static_mesh_buffer_bytes;

    #[test]
    fn static_index_width_winding_and_byte_estimator() {
        let input = [0, 65534, 65535, 7, 3, 91];
        let expected = [0, 65534, 65535, 7, 3, 91, 0, 65535, 65534, 7, 91, 3];
        let narrow: Vec<u16> = winding_indices(&input).map(|i| i as u16).collect();
        let wide: Vec<u32> = winding_indices(&input).collect();
        assert_eq!(wide, expected);
        assert_eq!(
            narrow.iter().copied().map(u32::from).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(bytemuck::cast_slice::<_, u8>(&narrow).len(), 24);
        assert_eq!(bytemuck::cast_slice::<_, u8>(&wide).len(), 48);
        assert_eq!(static_mesh_buffer_bytes(0, &[]), 8);
        assert_eq!(static_mesh_buffer_bytes(65537, &input), 65537 * 72 + 24);
        let high = [0, 65534, 65536, 7, 3, 91];
        assert_eq!(static_mesh_buffer_bytes(65537, &high), 65537 * 72 + 48);
        assert_eq!(
            winding_indices(&high).collect::<Vec<_>>(),
            [0, 65534, 65536, 7, 3, 91, 0, 65536, 65534, 7, 91, 3]
        );
    }
}
