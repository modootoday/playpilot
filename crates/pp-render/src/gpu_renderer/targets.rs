//! Resolution-dependent render targets and the bind groups that sample them.

use wgpu::{BindingResource, TextureFormat, TextureUsages};

use super::pipelines::{
    BindLayouts, DEPTH_FORMAT, HDR_FORMAT, LDR_FORMAT, SSAO_FORMAT, bind_group,
};

/// Most levels the bloom pyramid uses, starting at half resolution.
const MAX_BLOOM_LEVELS: u32 = 6;

/// One bloom pyramid level and the bind group that samples it.
pub(super) struct BloomLevel {
    pub(super) view: wgpu::TextureView,
    pub(super) bind_group: wgpu::BindGroup,
}

/// Offscreen textures sized to the current viewport.
pub(super) struct RenderTargets {
    pub(super) hdr_view: wgpu::TextureView,
    pub(super) depth_view: wgpu::TextureView,
    pub(super) ssao_raw_view: wgpu::TextureView,
    pub(super) ssao_view: wgpu::TextureView,
    pub(super) godrays_view: wgpu::TextureView,
    pub(super) clouds_view: wgpu::TextureView,
    pub(super) ldr_view: wgpu::TextureView,
    /// Bloom pyramid from half resolution downwards.
    pub(super) bloom_levels: Vec<BloomLevel>,
    pub(super) depth_effect_bind_group: wgpu::BindGroup,
    pub(super) ssao_blur_bind_group: wgpu::BindGroup,
    pub(super) godrays_composite_bind_group: wgpu::BindGroup,
    pub(super) depth_input_bind_group: wgpu::BindGroup,
    pub(super) clouds_bind_group: wgpu::BindGroup,
    pub(super) sky_bind_group: wgpu::BindGroup,
    pub(super) post_bind_group: wgpu::BindGroup,
    pub(super) fxaa_bind_group: wgpu::BindGroup,
}

/// Long-lived resources referenced while (re)creating [`RenderTargets`].
pub(super) struct TargetInputs<'a> {
    pub(super) layouts: &'a BindLayouts,
    pub(super) frame_uniforms: &'a wgpu::Buffer,
    pub(super) post_uniforms: &'a wgpu::Buffer,
    pub(super) linear_sampler: &'a wgpu::Sampler,
    pub(super) cloud_noise: &'a wgpu::TextureView,
    pub(super) repeat_sampler: &'a wgpu::Sampler,
}

/// Creates a single-sample 2D render target with additional usages.
pub(super) fn create_target(
    device: &wgpu::Device,
    label: &str,
    (width, height): (u32, u32),
    format: TextureFormat,
    extra_usage: TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | extra_usage,
        view_formats: &[],
    })
}

impl RenderTargets {
    pub(super) fn new(
        device: &wgpu::Device,
        inputs: &TargetInputs<'_>,
        width: u32,
        height: u32,
    ) -> Self {
        let full = (width.max(1), height.max(1));
        let half = ((width / 2).max(1), (height / 2).max(1));
        let sampled = |label: &str, size: (u32, u32), format: TextureFormat| {
            create_target(device, label, size, format, TextureUsages::TEXTURE_BINDING)
                .create_view(&wgpu::TextureViewDescriptor::default())
        };

        let hdr_view = sampled("pp-hdr-color", full, HDR_FORMAT);
        let depth_view = sampled("pp-scene-depth", full, DEPTH_FORMAT);
        let ssao_raw_view = sampled("pp-ssao-raw", half, SSAO_FORMAT);
        let ssao_view = sampled("pp-ssao-blurred", half, SSAO_FORMAT);
        let godrays_view = sampled("pp-godrays", half, HDR_FORMAT);
        let clouds_view = sampled("pp-clouds", half, HDR_FORMAT);
        let ldr_view = sampled("pp-ldr-color", full, LDR_FORMAT);

        let layouts = inputs.layouts;
        let sampler = BindingResource::Sampler(inputs.linear_sampler);
        let depth_effect_bind_group = bind_group(
            device,
            "pp-depth-effect-bg",
            &layouts.depth_effect,
            &[
                inputs.frame_uniforms.as_entire_binding(),
                BindingResource::TextureView(&depth_view),
            ],
        );
        let ssao_blur_bind_group = bind_group(
            device,
            "pp-ssao-blur-bg",
            &layouts.color_input,
            &[
                BindingResource::TextureView(&ssao_raw_view),
                sampler.clone(),
            ],
        );
        let godrays_composite_bind_group = bind_group(
            device,
            "pp-godrays-composite-bg",
            &layouts.color_input,
            &[BindingResource::TextureView(&godrays_view), sampler.clone()],
        );
        let depth_input_bind_group = bind_group(
            device,
            "pp-depth-input-bg",
            &layouts.depth_input,
            &[BindingResource::TextureView(&depth_view)],
        );
        let clouds_bind_group = bind_group(
            device,
            "pp-clouds-bg",
            &layouts.clouds,
            &[
                BindingResource::TextureView(inputs.cloud_noise),
                BindingResource::Sampler(inputs.repeat_sampler),
                BindingResource::TextureView(&depth_view),
            ],
        );
        let sky_bind_group = bind_group(
            device,
            "pp-sky-bg",
            &layouts.color_input,
            &[BindingResource::TextureView(&clouds_view), sampler.clone()],
        );
        let post_input = |label: &str, view: &wgpu::TextureView| {
            bind_group(
                device,
                label,
                &layouts.post,
                &[
                    BindingResource::TextureView(view),
                    sampler.clone(),
                    inputs.post_uniforms.as_entire_binding(),
                ],
            )
        };
        let post_bind_group = post_input("pp-post-bg", &hdr_view);
        let fxaa_bind_group = post_input("pp-fxaa-bg", &ldr_view);

        // Stop before levels get so small that their blur flickers with camera motion.
        let level_count = half.0.min(half.1).ilog2().saturating_sub(2);
        let bloom_levels = (0..level_count.clamp(1, MAX_BLOOM_LEVELS))
            .map(|level| {
                let size = ((half.0 >> level).max(1), (half.1 >> level).max(1));
                let view = sampled("pp-bloom-level", size, HDR_FORMAT);
                let bind_group = bind_group(
                    device,
                    "pp-bloom-level-bg",
                    &layouts.color_input,
                    &[
                        BindingResource::TextureView(&view),
                        BindingResource::Sampler(inputs.linear_sampler),
                    ],
                );
                BloomLevel { view, bind_group }
            })
            .collect();

        Self {
            hdr_view,
            depth_view,
            ssao_raw_view,
            ssao_view,
            godrays_view,
            clouds_view,
            ldr_view,
            bloom_levels,
            depth_effect_bind_group,
            ssao_blur_bind_group,
            godrays_composite_bind_group,
            depth_input_bind_group,
            clouds_bind_group,
            sky_bind_group,
            post_bind_group,
            fxaa_bind_group,
        }
    }
}
