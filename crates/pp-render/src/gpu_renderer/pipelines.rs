//! Bind group layouts, vertex layouts, and render pipelines for the forward renderer.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};

use wgpu::{BindingResource, ShaderStages, TextureFormat, VertexAttribute, VertexStepMode};

use super::{
    DEBUG_LINE_FLOATS, DRAW_INSTANCE_FLOATS, FOLIAGE_INSTANCE_FLOATS, PARTICLE_INSTANCE_FLOATS,
    RIBBON_VERTEX_FLOATS, SceneDepthMode,
};
use crate::mesh::PBR_VERTEX_BYTES;
use crate::pipeline_cache::{PipelineCache, PipelineCacheStats};
use crate::skinning::SKINNED_VERTEX_BYTES;

/// Linear HDR scene color format shared by every scene-space pass.
pub(super) const HDR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Depth format of the scene and shadow maps.
pub(super) const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
/// Ambient occlusion format holding visibility and linear view depth.
pub(super) const SSAO_FORMAT: TextureFormat = TextureFormat::Rg16Float;
/// Tonemapped, sRGB-encoded color read by the antialiasing pass.
pub(super) const LDR_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;

macro_rules! wgsl {
    ($($file:literal),+ $(,)?) => {
        concat!($(include_str!(concat!("../shaders/", $file, ".wgsl")), "\n"),+)
    };
}

/// WGSL program that can be replaced at runtime with `GpuSceneRenderer::reload_shader`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SceneShader {
    /// Procedural sky dome.
    Sky,
    /// Cascade shadow map depth.
    Shadow,
    /// Scene depth prepass.
    DepthPrepass,
    /// Half-resolution ambient occlusion.
    Ssao,
    /// Depth-aware occlusion blur.
    SsaoBlur,
    /// Half-resolution light shafts.
    GodRays,
    /// Additive light shaft composite.
    GodRaysComposite,
    /// Static and skinned surface shading.
    PbrScene,
    /// Wind-animated instanced foliage.
    Foliage,
    /// Billboard particles.
    Particles,
    /// Weapon trail ribbons.
    Ribbon,
    /// Debug line overlay.
    DebugLines,
    /// Raymarched volumetric clouds.
    Clouds,
    /// Bright color extraction for bloom.
    BloomPrefilter,
    /// Bloom downsample and upsample filters.
    Bloom,
    /// Bloom composite, tonemapping, and color grading.
    Tonemap,
    /// Edge antialiasing and output encoding.
    Fxaa,
}

impl SceneShader {
    const ALL: [Self; 17] = [
        Self::Sky,
        Self::Shadow,
        Self::DepthPrepass,
        Self::Ssao,
        Self::SsaoBlur,
        Self::GodRays,
        Self::GodRaysComposite,
        Self::PbrScene,
        Self::Foliage,
        Self::Particles,
        Self::Ribbon,
        Self::DebugLines,
        Self::Clouds,
        Self::BloomPrefilter,
        Self::Bloom,
        Self::Tonemap,
        Self::Fxaa,
    ];

    /// Complete WGSL source compiled into the crate, including every shared snippet.
    ///
    /// Edit this text and pass it to `GpuSceneRenderer::reload_shader` to iterate live.
    pub const fn builtin_source(self) -> &'static str {
        match self {
            Self::Sky => wgsl!("frame_common", "fullscreen", "sky"),
            Self::Shadow => wgsl!("skin_blend", "alpha_cutout", "foliage_wind", "shadow"),
            Self::DepthPrepass => wgsl!(
                "frame_common",
                "skin_blend",
                "alpha_cutout",
                "depth_prepass"
            ),
            Self::Ssao => wgsl!("frame_common", "fullscreen", "ssao"),
            Self::SsaoBlur => wgsl!("fullscreen", "ssao_blur"),
            Self::GodRays => wgsl!("frame_common", "fullscreen", "shadow_sampling", "godrays"),
            Self::GodRaysComposite => wgsl!("fullscreen", "godrays_composite"),
            Self::PbrScene => wgsl!(
                "frame_common",
                "aerial_perspective",
                "environment",
                "shadow_sampling",
                "brdf",
                "skin_blend",
                "alpha_cutout",
                "pbr_scene",
            ),
            Self::Foliage => wgsl!(
                "frame_common",
                "aerial_perspective",
                "environment",
                "shadow_sampling",
                "foliage_wind",
                "foliage",
            ),
            Self::Particles => wgsl!(
                "frame_common",
                "aerial_perspective",
                "environment",
                "shadow_sampling",
                "soft_depth",
                "particles"
            ),
            Self::Ribbon => wgsl!("frame_common", "aerial_perspective", "soft_depth", "ribbon"),
            Self::DebugLines => wgsl!("frame_common", "debug_lines"),
            Self::Clouds => wgsl!("frame_common", "fullscreen", "clouds"),
            Self::BloomPrefilter => wgsl!("fullscreen", "post_params", "bloom_prefilter"),
            Self::Bloom => wgsl!("fullscreen", "bloom"),
            Self::Tonemap => wgsl!("fullscreen", "post_params", "tonemap"),
            Self::Fxaa => wgsl!("fullscreen", "post_params", "fxaa"),
        }
    }
}

/// Current WGSL source of every [`SceneShader`].
#[derive(Clone)]
pub(super) struct ShaderSources([Cow<'static, str>; SceneShader::ALL.len()]);

impl ShaderSources {
    pub(super) fn builtin() -> Self {
        Self(SceneShader::ALL.map(|shader| Cow::Borrowed(shader.builtin_source())))
    }

    pub(super) fn is_builtin(&self, shader: SceneShader) -> bool {
        self.0[shader as usize].as_ref() == shader.builtin_source()
    }

    /// Returns a copy with one program replaced.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub(super) fn with(&self, shader: SceneShader, wgsl: &str) -> Self {
        let mut sources = self.clone();
        sources.0[shader as usize] = Cow::Owned(wgsl.to_owned());
        sources
    }
}

fn layout_entry(
    binding: u32,
    visibility: ShaderStages,
    ty: wgpu::BindingType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}

const fn buffer_ty(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

const fn texture_ty(
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type,
        view_dimension,
        multisampled: false,
    }
}

const UNIFORM: wgpu::BindingType = buffer_ty(wgpu::BufferBindingType::Uniform);
const STORAGE: wgpu::BindingType = buffer_ty(wgpu::BufferBindingType::Storage { read_only: true });
const COLOR_2D: wgpu::BindingType = texture_ty(
    wgpu::TextureSampleType::Float { filterable: true },
    wgpu::TextureViewDimension::D2,
);
const COLOR_ARRAY: wgpu::BindingType = texture_ty(
    wgpu::TextureSampleType::Float { filterable: true },
    wgpu::TextureViewDimension::D2Array,
);
const DEPTH_2D: wgpu::BindingType = texture_ty(
    wgpu::TextureSampleType::Depth,
    wgpu::TextureViewDimension::D2,
);
const COLOR_3D: wgpu::BindingType = texture_ty(
    wgpu::TextureSampleType::Float { filterable: true },
    wgpu::TextureViewDimension::D3,
);
const DEPTH_ARRAY: wgpu::BindingType = texture_ty(
    wgpu::TextureSampleType::Depth,
    wgpu::TextureViewDimension::D2Array,
);
const FILTERING: wgpu::BindingType =
    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
const COMPARISON: wgpu::BindingType =
    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison);

/// Bind group layouts shared between pipelines, render targets, and per-frame bindings.
pub(super) struct BindLayouts {
    /// Frame uniforms, cascade shadow maps, the comparison sampler, and the material table.
    pub(super) frame: wgpu::BindGroupLayout,
    /// One vertex-visible uniform block (shadow cascade or depth prepass).
    pub(super) view_uniform: wgpu::BindGroupLayout,
    /// Bone palette, material texture arrays, and ambient occlusion.
    pub(super) material: wgpu::BindGroupLayout,
    /// Bone palette for depth-only skinned passes.
    pub(super) bones: wgpu::BindGroupLayout,
    /// Frame uniforms plus scene depth for half-resolution screen-space passes.
    pub(super) depth_effect: wgpu::BindGroupLayout,
    /// One filterable color texture and its sampler.
    pub(super) color_input: wgpu::BindGroupLayout,
    /// Color texture, sampler, and post-processing uniforms.
    pub(super) post: wgpu::BindGroupLayout,
    /// Scene depth sampled next to the frame bindings.
    pub(super) depth_input: wgpu::BindGroupLayout,
    /// Cloud noise volume, repeating sampler, and scene depth.
    pub(super) clouds: wgpu::BindGroupLayout,
    /// Bloom result and color grading table.
    pub(super) grading: wgpu::BindGroupLayout,
}

impl BindLayouts {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        let create = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let fs = ShaderStages::FRAGMENT;
        let vs = ShaderStages::VERTEX;
        Self {
            frame: create(
                "pp-frame-bgl",
                &[
                    layout_entry(0, ShaderStages::VERTEX_FRAGMENT, UNIFORM),
                    layout_entry(1, ShaderStages::VERTEX_FRAGMENT, DEPTH_ARRAY),
                    layout_entry(2, ShaderStages::VERTEX_FRAGMENT, COMPARISON),
                    layout_entry(3, fs, STORAGE),
                ],
            ),
            view_uniform: create("pp-view-uniform-bgl", &[layout_entry(0, vs, UNIFORM)]),
            material: create(
                "pp-material-bgl",
                &[
                    layout_entry(0, vs, STORAGE),
                    layout_entry(1, fs, COLOR_ARRAY),
                    layout_entry(2, fs, COLOR_ARRAY),
                    layout_entry(3, fs, COLOR_ARRAY),
                    layout_entry(4, fs, FILTERING),
                    layout_entry(5, fs, COLOR_2D),
                    layout_entry(6, fs, COLOR_ARRAY),
                ],
            ),
            bones: create("pp-bones-bgl", &[layout_entry(0, vs, STORAGE)]),
            depth_effect: create(
                "pp-depth-effect-bgl",
                &[layout_entry(0, fs, UNIFORM), layout_entry(1, fs, DEPTH_2D)],
            ),
            color_input: create(
                "pp-color-input-bgl",
                &[
                    layout_entry(0, fs, COLOR_2D),
                    layout_entry(1, fs, FILTERING),
                ],
            ),
            post: create(
                "pp-post-bgl",
                &[
                    layout_entry(0, fs, COLOR_2D),
                    layout_entry(1, fs, FILTERING),
                    layout_entry(2, fs, UNIFORM),
                ],
            ),
            depth_input: create("pp-depth-input-bgl", &[layout_entry(0, fs, DEPTH_2D)]),
            clouds: create(
                "pp-clouds-bgl",
                &[
                    layout_entry(0, fs, COLOR_3D),
                    layout_entry(1, fs, FILTERING),
                    layout_entry(2, fs, DEPTH_2D),
                ],
            ),
            grading: create(
                "pp-grading-bgl",
                &[layout_entry(0, fs, COLOR_2D), layout_entry(1, fs, COLOR_3D)],
            ),
        }
    }
}

/// Creates a bind group whose resources occupy consecutive bindings from zero.
pub(super) fn bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    resources: &[BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<_> = (0_u32..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

type VertexLayout = Option<wgpu::VertexBufferLayout<'static>>;

const fn vertex_layout(
    stride: usize,
    step_mode: VertexStepMode,
    attributes: &'static [VertexAttribute],
) -> VertexLayout {
    Some(wgpu::VertexBufferLayout {
        array_stride: stride as u64,
        step_mode,
        attributes,
    })
}

const F32: usize = core::mem::size_of::<f32>();

const PBR_VERTEX: VertexLayout = vertex_layout(
    PBR_VERTEX_BYTES,
    VertexStepMode::Vertex,
    &wgpu::vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
    ],
);
const DRAW_INSTANCE: VertexLayout = vertex_layout(
    DRAW_INSTANCE_FLOATS * F32,
    VertexStepMode::Instance,
    &wgpu::vertex_attr_array![
        5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4,
        9 => Float32x4, 10 => Float32x4, 11 => Float32x4
    ],
);
const SKINNED_VERTEX: VertexLayout = vertex_layout(
    SKINNED_VERTEX_BYTES,
    VertexStepMode::Vertex,
    &wgpu::vertex_attr_array![
        0 => Float32x3, 1 => Float32x3, 2 => Float32x4, 3 => Float32x2, 4 => Float32x4,
        5 => Float32x4, 6 => Float32x3, 7 => Float32x4, 8 => Uint32x4
    ],
);
const SKINNED_INSTANCE: VertexLayout = vertex_layout(
    DRAW_INSTANCE_FLOATS * F32,
    VertexStepMode::Instance,
    &wgpu::vertex_attr_array![
        9 => Float32x4, 10 => Float32x4, 11 => Float32x4, 12 => Float32x4,
        13 => Float32x4, 14 => Float32x4, 15 => Float32x4
    ],
);
const FOLIAGE_INSTANCE: VertexLayout = vertex_layout(
    FOLIAGE_INSTANCE_FLOATS * F32,
    VertexStepMode::Instance,
    &wgpu::vertex_attr_array![5 => Float32x4, 6 => Float32x4, 7 => Float32x4],
);
const PARTICLE_INSTANCE: VertexLayout = vertex_layout(
    PARTICLE_INSTANCE_FLOATS * F32,
    VertexStepMode::Instance,
    &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4],
);
const RIBBON_VERTEX: VertexLayout = vertex_layout(
    RIBBON_VERTEX_FLOATS * F32,
    VertexStepMode::Vertex,
    &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32x4],
);
const DEBUG_LINE_VERTEX: VertexLayout = vertex_layout(
    DEBUG_LINE_FLOATS * F32,
    VertexStepMode::Vertex,
    &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
);

const fn blend(src: wgpu::BlendFactor, alpha_src: wgpu::BlendFactor) -> wgpu::BlendState {
    wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: src,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: alpha_src,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    }
}

const ADDITIVE: wgpu::BlendState = blend(wgpu::BlendFactor::One, wgpu::BlendFactor::Zero);
const ADDITIVE_ALPHA_WEIGHTED: wgpu::BlendState =
    blend(wgpu::BlendFactor::SrcAlpha, wgpu::BlendFactor::Zero);

/// Depth attachment behavior of a pipeline.
#[derive(Clone, Copy, PartialEq)]
struct DepthMode {
    write: bool,
    compare: wgpu::CompareFunction,
    bias: wgpu::DepthBiasState,
}

const NO_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 0,
    slope_scale: 0.0,
    clamp: 0.0,
};
const DEPTH_WRITE: DepthMode = DepthMode {
    write: true,
    compare: wgpu::CompareFunction::LessEqual,
    bias: NO_BIAS,
};
const DEPTH_TEST: DepthMode = DepthMode {
    write: false,
    ..DEPTH_WRITE
};
const DEPTH_IGNORE: DepthMode = DepthMode {
    compare: wgpu::CompareFunction::Always,
    ..DEPTH_TEST
};
const DEPTH_SHADOW: DepthMode = DepthMode {
    bias: wgpu::DepthBiasState {
        constant: 2,
        slope_scale: 1.75,
        clamp: 0.0,
    },
    ..DEPTH_WRITE
};

/// Color target format and blending, if a pipeline writes color.
type ColorTarget = Option<(TextureFormat, Option<wgpu::BlendState>)>;

/// Pipeline layout and the unique name that identifies it across rebuilds.
struct NamedLayout {
    name: &'static str,
    layout: wgpu::PipelineLayout,
}

/// Everything that varies between the renderer's pipelines, which also identifies them.
#[derive(Clone, PartialEq)]
struct PipelineSpec {
    layout: &'static str,
    shader: SceneShader,
    vertex_entry: &'static str,
    /// `None` writes depth without running a fragment shader.
    fragment_entry: Option<&'static str>,
    buffers: &'static [VertexLayout],
    /// Color target format and blending; `None` leaves only the depth attachment.
    target: ColorTarget,
    topology: wgpu::PrimitiveTopology,
    cull: Option<wgpu::Face>,
    depth: Option<DepthMode>,
}

/// Pipelines by everything that shapes them, kept while shaders are edited.
type SceneCache = PipelineCache<PipelineSpec, wgpu::RenderPipeline>;

/// Creates pipelines that the cache does not hold yet.
struct PipelineBuilder<'a> {
    device: &'a wgpu::Device,
    sources: &'a ShaderSources,
    /// Shader modules compiled on first use, since cached pipelines need none.
    modules: [OnceCell<wgpu::ShaderModule>; SceneShader::ALL.len()],
    cache: RefCell<SceneCache>,
}

impl PipelineBuilder<'_> {
    fn module(&self, shader: SceneShader) -> &wgpu::ShaderModule {
        self.modules[shader as usize].get_or_init(|| {
            let descriptor = wgpu::ShaderModuleDescriptor {
                label: Some(&format!("pp-{shader:?}-wgsl")),
                source: wgpu::ShaderSource::Wgsl(self.sources.0[shader as usize].clone()),
            };
            self.device.create_shader_module(descriptor)
        })
    }

    fn pipeline(
        &self,
        label: &str,
        layout: &NamedLayout,
        spec: PipelineSpec,
    ) -> wgpu::RenderPipeline {
        let mut cache = self.cache.borrow_mut();
        cache.lookup(&spec).unwrap_or_else(|| {
            let module = self.module(spec.shader);
            let pipeline = create_pipeline(self.device, label, module, &layout.layout, &spec);
            cache.insert(spec, pipeline.clone());
            pipeline
        })
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    label: &str,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    spec: &PipelineSpec,
) -> wgpu::RenderPipeline {
    let target = spec.target.map(|(format, blend)| {
        Some(wgpu::ColorTargetState {
            format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(spec.vertex_entry),
            buffers: spec.buffers,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: spec.fragment_entry.map(|entry| wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            targets: target.as_slice(),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: spec.topology,
            cull_mode: spec.cull,
            ..wgpu::PrimitiveState::default()
        },
        depth_stencil: spec.depth.map(|mode| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(mode.write),
            depth_compare: Some(mode.compare),
            stencil: wgpu::StencilState::default(),
            bias: mode.bias,
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Pipelines drawing the same vertices as solid surfaces or as cutouts.
pub(super) struct SurfacePipelines {
    /// Single-sided surface without holes.
    pub(super) solid: wgpu::RenderPipeline,
    /// Two-sided surface with holes and soft edges where its color map is transparent.
    pub(super) cutout: wgpu::RenderPipeline,
}

/// Pipelines blending the two sides of see-through surfaces.
pub(super) struct BlendedPipelines {
    /// Only faces turned away from the camera.
    pub(super) back: wgpu::RenderPipeline,
    /// Only faces turned to the camera.
    pub(super) front: wgpu::RenderPipeline,
}

/// Compiled render pipelines for every pass of the forward renderer.
pub(super) struct Pipelines {
    cache: SceneCache,
    pub(super) sky: wgpu::RenderPipeline,
    pub(super) shadow_static: SurfacePipelines,
    pub(super) shadow_skinned: SurfacePipelines,
    pub(super) shadow_foliage: wgpu::RenderPipeline,
    pub(super) prepass_static: SurfacePipelines,
    pub(super) prepass_skinned: SurfacePipelines,
    pub(super) ssao: wgpu::RenderPipeline,
    pub(super) ssao_blur: wgpu::RenderPipeline,
    pub(super) godrays: wgpu::RenderPipeline,
    pub(super) godrays_composite: wgpu::RenderPipeline,
    pub(super) pbr_static: SurfacePipelines,
    pub(super) pbr_skinned: SurfacePipelines,
    pub(super) blended_static: BlendedPipelines,
    pub(super) blended_skinned: BlendedPipelines,
    pub(super) foliage: wgpu::RenderPipeline,
    pub(super) particle_additive: wgpu::RenderPipeline,
    pub(super) particle_alpha: wgpu::RenderPipeline,
    pub(super) ribbon: wgpu::RenderPipeline,
    pub(super) debug_line: wgpu::RenderPipeline,
    pub(super) clouds: wgpu::RenderPipeline,
    pub(super) bloom_prefilter: wgpu::RenderPipeline,
    pub(super) bloom_downsample: wgpu::RenderPipeline,
    pub(super) bloom_upsample: wgpu::RenderPipeline,
    pub(super) tonemap: wgpu::RenderPipeline,
    pub(super) fxaa: wgpu::RenderPipeline,
}

impl Pipelines {
    /// Compiles every pipeline from `sources`.
    pub(super) fn new(
        device: &wgpu::Device,
        layouts: &BindLayouts,
        output_format: TextureFormat,
        sources: &ShaderSources,
    ) -> Self {
        Self::build(
            device,
            layouts,
            output_format,
            sources,
            SceneCache::new(),
            SceneDepthMode::default(),
        )
    }

    /// Compiles only the pipelines that use the `edited` shader and shares the others.
    #[cfg(all(not(target_arch = "wasm32"), feature = "gpu-renderer"))]
    pub(super) fn rebuilt(
        &self,
        device: &wgpu::Device,
        layouts: &BindLayouts,
        output_format: TextureFormat,
        sources: &ShaderSources,
        edited: SceneShader,
        mode: SceneDepthMode,
    ) -> Self {
        let mut cache = self.cache.clone();
        cache.remove_where(|spec| spec.shader == edited);
        Self::build(device, layouts, output_format, sources, cache, mode)
    }

    /// Shares all cached variants, compiling only absent depth conventions.
    pub(super) fn for_depth_mode(
        &self,
        device: &wgpu::Device,
        layouts: &BindLayouts,
        output_format: TextureFormat,
        sources: &ShaderSources,
        mode: SceneDepthMode,
    ) -> Self {
        Self::build(
            device,
            layouts,
            output_format,
            sources,
            self.cache.clone(),
            mode,
        )
    }

    /// Lookup counters since the renderer was created.
    pub(super) fn cache_stats(&self) -> PipelineCacheStats {
        self.cache.stats()
    }

    fn build(
        device: &wgpu::Device,
        layouts: &BindLayouts,
        output_format: TextureFormat,
        sources: &ShaderSources,
        cache: SceneCache,
        mode: SceneDepthMode,
    ) -> Self {
        let depth_write = DepthMode {
            compare: match mode {
                SceneDepthMode::ForwardFinite => wgpu::CompareFunction::LessEqual,
                SceneDepthMode::ReverseInfinite => wgpu::CompareFunction::GreaterEqual,
            },
            ..DEPTH_WRITE
        };
        let depth_test = DepthMode {
            write: false,
            ..depth_write
        };
        let builder = PipelineBuilder {
            device,
            sources,
            modules: std::array::from_fn(|_| OnceCell::new()),
            cache: RefCell::new(cache),
        };
        let layout = |name, groups: &[&wgpu::BindGroupLayout]| {
            let groups: Vec<_> = groups.iter().copied().map(Some).collect();
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(name),
                bind_group_layouts: &groups,
                immediate_size: 0,
            });
            NamedLayout { name, layout }
        };

        let frame_layout = layout("pp-frame-layout", &[&layouts.frame]);
        let pbr_layout = layout("pp-pbr-layout", &[&layouts.frame, &layouts.material]);
        let view_layout = layout("pp-view-layout", &[&layouts.view_uniform]);
        let view_bones_layout = layout(
            "pp-view-bones-layout",
            &[&layouts.view_uniform, &layouts.bones],
        );
        let depth_effect_layout = layout("pp-depth-effect-layout", &[&layouts.depth_effect]);
        let color_input_layout = layout("pp-color-input-layout", &[&layouts.color_input]);
        let post_layout = layout("pp-post-layout", &[&layouts.post]);
        let sky_layout = layout("pp-sky-layout", &[&layouts.frame, &layouts.color_input]);
        let clouds_layout = layout("pp-clouds-layout", &[&layouts.frame, &layouts.clouds]);
        let effect_layout = layout("pp-effect-layout", &[&layouts.frame, &layouts.depth_input]);
        let tonemap_layout = layout("pp-tonemap-layout", &[&layouts.post, &layouts.grading]);

        let hdr = Some((HDR_FORMAT, None));
        let hdr_blended = Some((HDR_FORMAT, Some(wgpu::BlendState::ALPHA_BLENDING)));
        let static_buffers: &'static [VertexLayout] = &[PBR_VERTEX, DRAW_INSTANCE];
        let skinned_buffers: &'static [VertexLayout] = &[SKINNED_VERTEX, SKINNED_INSTANCE];
        let foliage_buffers: &'static [VertexLayout] = &[PBR_VERTEX, FOLIAGE_INSTANCE];

        let fullscreen_entry =
            |label, layout: &NamedLayout, shader, fragment_entry, target, depth| {
                builder.pipeline(
                    label,
                    layout,
                    PipelineSpec {
                        layout: layout.name,
                        shader,
                        vertex_entry: if shader == SceneShader::Sky
                            && mode == SceneDepthMode::ReverseInfinite
                        {
                            "vs_sky"
                        } else {
                            "vs_fullscreen"
                        },
                        fragment_entry: Some(fragment_entry),
                        buffers: &[],
                        target: Some(target),
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        cull: None,
                        depth,
                    },
                )
            };
        let fullscreen = |label, layout, shader, target, depth| {
            fullscreen_entry(label, layout, shader, "fs_main", target, depth)
        };
        let mesh = |label,
                    layout: &NamedLayout,
                    shader,
                    vertex_entry,
                    buffers,
                    target: ColorTarget,
                    cull_back: bool,
                    depth| {
            builder.pipeline(
                label,
                layout,
                PipelineSpec {
                    layout: layout.name,
                    shader,
                    vertex_entry,
                    fragment_entry: target.map(|_| "fs_main"),
                    buffers,
                    target,
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull: cull_back.then_some(wgpu::Face::Back),
                    depth: Some(depth),
                },
            )
        };
        let cutout_layout = layout(
            "pp-cutout-depth-layout",
            &[&layouts.view_uniform, &layouts.material],
        );
        let cutout = |label, layout: &NamedLayout, shader, vertex_entry, buffers, target, depth| {
            builder.pipeline(
                label,
                layout,
                PipelineSpec {
                    layout: layout.name,
                    shader,
                    vertex_entry,
                    fragment_entry: Some("fs_cutout"),
                    buffers,
                    target,
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull: None,
                    depth: Some(depth),
                },
            )
        };
        let blended = |label, vertex_entry, buffers, cull| {
            builder.pipeline(
                label,
                &pbr_layout,
                PipelineSpec {
                    layout: pbr_layout.name,
                    shader: SceneShader::PbrScene,
                    vertex_entry,
                    fragment_entry: Some("fs_blended"),
                    buffers,
                    target: hdr_blended,
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull: Some(cull),
                    depth: Some(depth_test),
                },
            )
        };
        let effect = |label, shader, buffers, blend, topology| {
            builder.pipeline(
                label,
                &effect_layout,
                PipelineSpec {
                    layout: effect_layout.name,
                    shader,
                    vertex_entry: "vs_main",
                    fragment_entry: Some("fs_main"),
                    buffers,
                    target: Some((HDR_FORMAT, Some(blend))),
                    topology,
                    cull: None,
                    depth: Some(depth_test),
                },
            )
        };
        let triangles = wgpu::PrimitiveTopology::TriangleList;

        Self {
            sky: fullscreen(
                "pp-sky",
                &sky_layout,
                SceneShader::Sky,
                (HDR_FORMAT, None),
                Some(depth_test),
            ),
            shadow_static: SurfacePipelines {
                solid: mesh(
                    "pp-shadow-static",
                    &view_layout,
                    SceneShader::Shadow,
                    "vs_static",
                    static_buffers,
                    None,
                    true,
                    DEPTH_SHADOW,
                ),
                cutout: cutout(
                    "pp-shadow-static-cutout",
                    &cutout_layout,
                    SceneShader::Shadow,
                    "vs_static_cutout",
                    static_buffers,
                    None,
                    DEPTH_SHADOW,
                ),
            },
            shadow_skinned: SurfacePipelines {
                solid: mesh(
                    "pp-shadow-skinned",
                    &view_bones_layout,
                    SceneShader::Shadow,
                    "vs_skinned",
                    skinned_buffers,
                    None,
                    true,
                    DEPTH_SHADOW,
                ),
                cutout: cutout(
                    "pp-shadow-skinned-cutout",
                    &cutout_layout,
                    SceneShader::Shadow,
                    "vs_skinned_cutout",
                    skinned_buffers,
                    None,
                    DEPTH_SHADOW,
                ),
            },
            shadow_foliage: mesh(
                "pp-shadow-foliage",
                &view_layout,
                SceneShader::Shadow,
                "vs_foliage",
                foliage_buffers,
                None,
                false,
                DEPTH_SHADOW,
            ),
            prepass_static: SurfacePipelines {
                solid: mesh(
                    "pp-prepass-static",
                    &view_layout,
                    SceneShader::DepthPrepass,
                    "vs_static",
                    static_buffers,
                    None,
                    true,
                    depth_write,
                ),
                cutout: cutout(
                    "pp-prepass-static-cutout",
                    &cutout_layout,
                    SceneShader::DepthPrepass,
                    "vs_static_cutout",
                    static_buffers,
                    None,
                    depth_write,
                ),
            },
            prepass_skinned: SurfacePipelines {
                solid: mesh(
                    "pp-prepass-skinned",
                    &view_bones_layout,
                    SceneShader::DepthPrepass,
                    "vs_skinned",
                    skinned_buffers,
                    None,
                    true,
                    depth_write,
                ),
                cutout: cutout(
                    "pp-prepass-skinned-cutout",
                    &cutout_layout,
                    SceneShader::DepthPrepass,
                    "vs_skinned_cutout",
                    skinned_buffers,
                    None,
                    depth_write,
                ),
            },
            ssao: fullscreen(
                "pp-ssao",
                &depth_effect_layout,
                SceneShader::Ssao,
                (SSAO_FORMAT, None),
                None,
            ),
            ssao_blur: fullscreen(
                "pp-ssao-blur",
                &color_input_layout,
                SceneShader::SsaoBlur,
                (SSAO_FORMAT, None),
                None,
            ),
            godrays: fullscreen(
                "pp-godrays",
                &effect_layout,
                SceneShader::GodRays,
                (HDR_FORMAT, None),
                None,
            ),
            godrays_composite: fullscreen(
                "pp-godrays-composite",
                &color_input_layout,
                SceneShader::GodRaysComposite,
                (HDR_FORMAT, Some(ADDITIVE)),
                Some(DEPTH_IGNORE),
            ),
            pbr_static: SurfacePipelines {
                solid: mesh(
                    "pp-pbr-static",
                    &pbr_layout,
                    SceneShader::PbrScene,
                    "vs_main",
                    static_buffers,
                    hdr,
                    true,
                    depth_test,
                ),
                cutout: cutout(
                    "pp-pbr-static-cutout",
                    &pbr_layout,
                    SceneShader::PbrScene,
                    "vs_main",
                    static_buffers,
                    hdr_blended,
                    depth_test,
                ),
            },
            pbr_skinned: SurfacePipelines {
                solid: mesh(
                    "pp-pbr-skinned",
                    &pbr_layout,
                    SceneShader::PbrScene,
                    "vs_skinned",
                    skinned_buffers,
                    hdr,
                    true,
                    depth_test,
                ),
                cutout: cutout(
                    "pp-pbr-skinned-cutout",
                    &pbr_layout,
                    SceneShader::PbrScene,
                    "vs_skinned",
                    skinned_buffers,
                    hdr_blended,
                    depth_test,
                ),
            },
            blended_static: BlendedPipelines {
                back: blended(
                    "pp-pbr-static-blended-back",
                    "vs_main",
                    static_buffers,
                    wgpu::Face::Front,
                ),
                front: blended(
                    "pp-pbr-static-blended-front",
                    "vs_main",
                    static_buffers,
                    wgpu::Face::Back,
                ),
            },
            blended_skinned: BlendedPipelines {
                back: blended(
                    "pp-pbr-skinned-blended-back",
                    "vs_skinned",
                    skinned_buffers,
                    wgpu::Face::Front,
                ),
                front: blended(
                    "pp-pbr-skinned-blended-front",
                    "vs_skinned",
                    skinned_buffers,
                    wgpu::Face::Back,
                ),
            },
            foliage: mesh(
                "pp-foliage",
                &frame_layout,
                SceneShader::Foliage,
                "vs_main",
                foliage_buffers,
                hdr,
                false,
                depth_write,
            ),
            particle_additive: effect(
                "pp-particles-additive",
                SceneShader::Particles,
                &[PARTICLE_INSTANCE],
                ADDITIVE,
                triangles,
            ),
            particle_alpha: effect(
                "pp-particles-alpha",
                SceneShader::Particles,
                &[PARTICLE_INSTANCE],
                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
                triangles,
            ),
            ribbon: effect(
                "pp-ribbon",
                SceneShader::Ribbon,
                &[RIBBON_VERTEX],
                ADDITIVE_ALPHA_WEIGHTED,
                triangles,
            ),
            debug_line: effect(
                "pp-debug-lines",
                SceneShader::DebugLines,
                &[DEBUG_LINE_VERTEX],
                wgpu::BlendState::ALPHA_BLENDING,
                wgpu::PrimitiveTopology::LineList,
            ),
            clouds: fullscreen(
                "pp-clouds",
                &clouds_layout,
                SceneShader::Clouds,
                (HDR_FORMAT, None),
                None,
            ),
            bloom_prefilter: fullscreen(
                "pp-bloom-prefilter",
                &post_layout,
                SceneShader::BloomPrefilter,
                (HDR_FORMAT, None),
                None,
            ),
            bloom_downsample: fullscreen_entry(
                "pp-bloom-downsample",
                &color_input_layout,
                SceneShader::Bloom,
                "fs_downsample",
                (HDR_FORMAT, None),
                None,
            ),
            bloom_upsample: fullscreen_entry(
                "pp-bloom-upsample",
                &color_input_layout,
                SceneShader::Bloom,
                "fs_upsample",
                (HDR_FORMAT, Some(ADDITIVE)),
                None,
            ),
            tonemap: fullscreen(
                "pp-tonemap",
                &tonemap_layout,
                SceneShader::Tonemap,
                (LDR_FORMAT, None),
                None,
            ),
            fxaa: fullscreen(
                "pp-fxaa",
                &post_layout,
                SceneShader::Fxaa,
                (output_format, None),
                None,
            ),
            // Evaluated last, once every pipeline above is recorded.
            cache: builder.cache.into_inner(),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32"), feature = "gpu-renderer"))]
mod tests {
    use super::*;
    use crate::gpu_renderer::GpuSceneRenderer;

    #[test]
    fn shader_reload_rebuilds_only_the_pipelines_that_use_it() {
        let mut renderer = GpuSceneRenderer::new_headless(64, 64).expect("headless renderer");
        let first = renderer.pipeline_cache_stats();
        // Every pipeline is distinct, so nothing was shared yet.
        assert_eq!(
            first,
            PipelineCacheStats {
                hits: 0,
                misses: 33
            }
        );
        let mut expected = first;
        for (shader, users) in [(SceneShader::Bloom, 2), (SceneShader::Tonemap, 1)] {
            let before = renderer.pipelines.fxaa.clone();
            renderer
                .reload_shader(shader, shader.builtin_source())
                .expect("reload");
            expected.misses += users;
            expected.hits += 33 - users;
            assert_eq!(renderer.pipeline_cache_stats(), expected);
            assert_eq!(renderer.pipelines.cache.len(), 33);
            assert_eq!(
                renderer.pipelines.fxaa, before,
                "unrelated pipeline is kept"
            );
        }
        renderer
            .reload_shader(SceneShader::Bloom, "fn not wgsl")
            .expect_err("broken shader");
        assert_eq!(renderer.pipeline_cache_stats(), expected);
    }
}
