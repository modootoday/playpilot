//! Bind group layouts, vertex layouts, and render pipelines for the forward renderer.

use wgpu::{BindingResource, ShaderStages, TextureFormat, VertexAttribute, VertexStepMode};

use super::{
    DEBUG_LINE_FLOATS, DRAW_INSTANCE_FLOATS, FOLIAGE_INSTANCE_FLOATS, PARTICLE_INSTANCE_FLOATS,
    RIBBON_VERTEX_FLOATS,
};
use crate::mesh::PBR_VERTEX_BYTES;
use crate::skinning::SKINNED_VERTEX_BYTES;

/// Linear HDR scene color format shared by every scene-space pass.
pub(super) const HDR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Depth format of the scene and shadow maps.
pub(super) const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;
/// Ambient occlusion format holding visibility and linear view depth.
pub(super) const SSAO_FORMAT: TextureFormat = TextureFormat::Rg16Float;

macro_rules! wgsl {
    ($($file:literal),+ $(,)?) => {
        concat!($(include_str!(concat!("../shaders/", $file, ".wgsl")), "\n"),+)
    };
}

const SKY_WGSL: &str = wgsl!("frame_common", "fullscreen", "sky");
const SHADOW_WGSL: &str = wgsl!("skin_blend", "foliage_wind", "shadow");
const DEPTH_PREPASS_WGSL: &str = wgsl!("frame_common", "skin_blend", "depth_prepass");
const SSAO_WGSL: &str = wgsl!("frame_common", "fullscreen", "ssao");
const SSAO_BLUR_WGSL: &str = wgsl!("fullscreen", "ssao_blur");
const GODRAYS_WGSL: &str = wgsl!("frame_common", "fullscreen", "godrays");
const GODRAYS_COMPOSITE_WGSL: &str = wgsl!("fullscreen", "godrays_composite");
const PBR_SCENE_WGSL: &str = wgsl!(
    "frame_common",
    "environment",
    "shadow_sampling",
    "brdf",
    "skin_blend",
    "pbr_scene",
);
const FOLIAGE_WGSL: &str = wgsl!(
    "frame_common",
    "environment",
    "shadow_sampling",
    "foliage_wind",
    "foliage",
);
const PARTICLES_WGSL: &str = wgsl!("frame_common", "particles");
const RIBBON_WGSL: &str = wgsl!("frame_common", "ribbon");
const DEBUG_LINES_WGSL: &str = wgsl!("frame_common", "debug_lines");
const POST_WGSL: &str = wgsl!("fullscreen", "post_bloom_aces");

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
    /// Frame uniforms, cascade shadow maps, and the comparison sampler.
    pub(super) frame: wgpu::BindGroupLayout,
    /// One vertex-visible uniform block (shadow cascade or depth prepass).
    pub(super) view_uniform: wgpu::BindGroupLayout,
    /// Material texture arrays, bone palette, and ambient occlusion.
    pub(super) material: wgpu::BindGroupLayout,
    /// Bone palette for depth-only skinned passes.
    pub(super) bones: wgpu::BindGroupLayout,
    /// Frame uniforms plus scene depth for half-resolution screen-space passes.
    pub(super) depth_effect: wgpu::BindGroupLayout,
    /// One filterable color texture and its sampler.
    pub(super) color_input: wgpu::BindGroupLayout,
    /// HDR color, sampler, and grading uniforms.
    pub(super) post: wgpu::BindGroupLayout,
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
                    layout_entry(1, fs, DEPTH_ARRAY),
                    layout_entry(2, fs, COMPARISON),
                ],
            ),
            view_uniform: create("pp-view-uniform-bgl", &[layout_entry(0, vs, UNIFORM)]),
            material: create(
                "pp-material-bgl",
                &[
                    layout_entry(0, fs, COLOR_ARRAY),
                    layout_entry(1, fs, COLOR_ARRAY),
                    layout_entry(2, fs, COLOR_ARRAY),
                    layout_entry(3, fs, FILTERING),
                    layout_entry(4, vs, STORAGE),
                    layout_entry(5, fs, COLOR_2D),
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
#[derive(Clone, Copy)]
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

/// Everything that varies between the renderer's pipelines.
struct PipelineSpec<'a> {
    label: &'a str,
    module: &'a wgpu::ShaderModule,
    vertex_entry: &'a str,
    buffers: &'a [VertexLayout],
    /// Color target format and blending; `None` builds a depth-only pipeline.
    target: Option<(TextureFormat, Option<wgpu::BlendState>)>,
    topology: wgpu::PrimitiveTopology,
    cull_back: bool,
    depth: Option<DepthMode>,
}

fn build_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    spec: &PipelineSpec<'_>,
) -> wgpu::RenderPipeline {
    let targets = [spec.target.map(|(format, blend)| wgpu::ColorTargetState {
        format,
        blend,
        write_mask: wgpu::ColorWrites::ALL,
    })];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(spec.label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: spec.module,
            entry_point: Some(spec.vertex_entry),
            buffers: spec.buffers,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: spec.target.is_some().then(|| wgpu::FragmentState {
            module: spec.module,
            entry_point: Some("fs_main"),
            targets: &targets,
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: spec.topology,
            cull_mode: spec.cull_back.then_some(wgpu::Face::Back),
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

/// Compiled render pipelines for every pass of the forward renderer.
pub(super) struct Pipelines {
    pub(super) sky: wgpu::RenderPipeline,
    pub(super) shadow_static: wgpu::RenderPipeline,
    pub(super) shadow_skinned: wgpu::RenderPipeline,
    pub(super) shadow_foliage: wgpu::RenderPipeline,
    pub(super) prepass_static: wgpu::RenderPipeline,
    pub(super) prepass_skinned: wgpu::RenderPipeline,
    pub(super) ssao: wgpu::RenderPipeline,
    pub(super) ssao_blur: wgpu::RenderPipeline,
    pub(super) godrays: wgpu::RenderPipeline,
    pub(super) godrays_composite: wgpu::RenderPipeline,
    pub(super) pbr_static: wgpu::RenderPipeline,
    pub(super) pbr_skinned: wgpu::RenderPipeline,
    pub(super) foliage: wgpu::RenderPipeline,
    pub(super) particle_additive: wgpu::RenderPipeline,
    pub(super) particle_alpha: wgpu::RenderPipeline,
    pub(super) ribbon: wgpu::RenderPipeline,
    pub(super) debug_line: wgpu::RenderPipeline,
    pub(super) post: wgpu::RenderPipeline,
}

impl Pipelines {
    pub(super) fn new(
        device: &wgpu::Device,
        layouts: &BindLayouts,
        output_format: TextureFormat,
    ) -> Self {
        let module = |label: &str, source: &'static str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let layout = |label: &str, groups: &[&wgpu::BindGroupLayout]| {
            let groups: Vec<_> = groups.iter().copied().map(Some).collect();
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &groups,
                immediate_size: 0,
            })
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

        let sky = module("pp-sky-wgsl", SKY_WGSL);
        let shadow = module("pp-shadow-wgsl", SHADOW_WGSL);
        let prepass = module("pp-depth-prepass-wgsl", DEPTH_PREPASS_WGSL);
        let ssao = module("pp-ssao-wgsl", SSAO_WGSL);
        let ssao_blur = module("pp-ssao-blur-wgsl", SSAO_BLUR_WGSL);
        let godrays = module("pp-godrays-wgsl", GODRAYS_WGSL);
        let composite = module("pp-godrays-composite-wgsl", GODRAYS_COMPOSITE_WGSL);
        let pbr = module("pp-pbr-scene-wgsl", PBR_SCENE_WGSL);
        let foliage = module("pp-foliage-wgsl", FOLIAGE_WGSL);
        let particles = module("pp-particles-wgsl", PARTICLES_WGSL);
        let ribbon = module("pp-ribbon-wgsl", RIBBON_WGSL);
        let debug_lines = module("pp-debug-lines-wgsl", DEBUG_LINES_WGSL);
        let post = module("pp-post-wgsl", POST_WGSL);

        let hdr = Some((HDR_FORMAT, None));
        let static_buffers = [PBR_VERTEX, DRAW_INSTANCE];
        let skinned_buffers = [SKINNED_VERTEX, SKINNED_INSTANCE];
        let foliage_buffers = [PBR_VERTEX, FOLIAGE_INSTANCE];

        let fullscreen = |label, layout, module, target, depth| {
            build_pipeline(
                device,
                layout,
                &PipelineSpec {
                    label,
                    module,
                    vertex_entry: "vs_fullscreen",
                    buffers: &[],
                    target: Some(target),
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_back: false,
                    depth,
                },
            )
        };
        let mesh = |label, layout, module, vertex_entry, buffers, target, cull_back, depth| {
            build_pipeline(
                device,
                layout,
                &PipelineSpec {
                    label,
                    module,
                    vertex_entry,
                    buffers,
                    target,
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_back,
                    depth: Some(depth),
                },
            )
        };
        let effect = |label, module, buffers, blend, topology| {
            build_pipeline(
                device,
                &frame_layout,
                &PipelineSpec {
                    label,
                    module,
                    vertex_entry: "vs_main",
                    buffers,
                    target: Some((HDR_FORMAT, Some(blend))),
                    topology,
                    cull_back: false,
                    depth: Some(DEPTH_TEST),
                },
            )
        };
        let triangles = wgpu::PrimitiveTopology::TriangleList;

        Self {
            sky: fullscreen(
                "pp-sky",
                &frame_layout,
                &sky,
                (HDR_FORMAT, None),
                Some(DEPTH_TEST),
            ),
            shadow_static: mesh(
                "pp-shadow-static",
                &view_layout,
                &shadow,
                "vs_static",
                &static_buffers,
                None,
                true,
                DEPTH_SHADOW,
            ),
            shadow_skinned: mesh(
                "pp-shadow-skinned",
                &view_bones_layout,
                &shadow,
                "vs_skinned",
                &skinned_buffers,
                None,
                true,
                DEPTH_SHADOW,
            ),
            shadow_foliage: mesh(
                "pp-shadow-foliage",
                &view_layout,
                &shadow,
                "vs_foliage",
                &foliage_buffers,
                None,
                false,
                DEPTH_SHADOW,
            ),
            prepass_static: mesh(
                "pp-prepass-static",
                &view_layout,
                &prepass,
                "vs_static",
                &static_buffers,
                None,
                true,
                DEPTH_WRITE,
            ),
            prepass_skinned: mesh(
                "pp-prepass-skinned",
                &view_bones_layout,
                &prepass,
                "vs_skinned",
                &skinned_buffers,
                None,
                true,
                DEPTH_WRITE,
            ),
            ssao: fullscreen(
                "pp-ssao",
                &depth_effect_layout,
                &ssao,
                (SSAO_FORMAT, None),
                None,
            ),
            ssao_blur: fullscreen(
                "pp-ssao-blur",
                &color_input_layout,
                &ssao_blur,
                (SSAO_FORMAT, None),
                None,
            ),
            godrays: fullscreen(
                "pp-godrays",
                &depth_effect_layout,
                &godrays,
                (HDR_FORMAT, None),
                None,
            ),
            godrays_composite: fullscreen(
                "pp-godrays-composite",
                &color_input_layout,
                &composite,
                (HDR_FORMAT, Some(ADDITIVE)),
                Some(DEPTH_IGNORE),
            ),
            pbr_static: mesh(
                "pp-pbr-static",
                &pbr_layout,
                &pbr,
                "vs_main",
                &static_buffers,
                hdr,
                true,
                DEPTH_TEST,
            ),
            pbr_skinned: mesh(
                "pp-pbr-skinned",
                &pbr_layout,
                &pbr,
                "vs_skinned",
                &skinned_buffers,
                hdr,
                true,
                DEPTH_TEST,
            ),
            foliage: mesh(
                "pp-foliage",
                &frame_layout,
                &foliage,
                "vs_main",
                &foliage_buffers,
                hdr,
                false,
                DEPTH_WRITE,
            ),
            particle_additive: effect(
                "pp-particles-additive",
                &particles,
                &[PARTICLE_INSTANCE],
                ADDITIVE,
                triangles,
            ),
            particle_alpha: effect(
                "pp-particles-alpha",
                &particles,
                &[PARTICLE_INSTANCE],
                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
                triangles,
            ),
            ribbon: effect(
                "pp-ribbon",
                &ribbon,
                &[RIBBON_VERTEX],
                ADDITIVE_ALPHA_WEIGHTED,
                triangles,
            ),
            debug_line: effect(
                "pp-debug-lines",
                &debug_lines,
                &[DEBUG_LINE_VERTEX],
                wgpu::BlendState::ALPHA_BLENDING,
                wgpu::PrimitiveTopology::LineList,
            ),
            post: fullscreen("pp-post", &post_layout, &post, (output_format, None), None),
        }
    }
}
