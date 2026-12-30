//! Resolution-dependent render targets and the bind groups that sample them.

use wgpu::{BindingResource, TextureFormat, TextureUsages};

use super::pipelines::{BindLayouts, DEPTH_FORMAT, HDR_FORMAT, SSAO_FORMAT, bind_group};

/// Offscreen textures sized to the current viewport.
pub(super) struct RenderTargets {
    pub(super) hdr_view: wgpu::TextureView,
    pub(super) depth_view: wgpu::TextureView,
    pub(super) ssao_raw_view: wgpu::TextureView,
    pub(super) ssao_view: wgpu::TextureView,
    pub(super) godrays_view: wgpu::TextureView,
    pub(super) depth_effect_bind_group: wgpu::BindGroup,
    pub(super) ssao_blur_bind_group: wgpu::BindGroup,
    pub(super) godrays_composite_bind_group: wgpu::BindGroup,
    pub(super) post_bind_group: wgpu::BindGroup,
}

/// Long-lived resources referenced while (re)creating [`RenderTargets`].
pub(super) struct TargetInputs<'a> {
    pub(super) layouts: &'a BindLayouts,
    pub(super) frame_uniforms: &'a wgpu::Buffer,
    pub(super) post_uniforms: &'a wgpu::Buffer,
    pub(super) linear_sampler: &'a wgpu::Sampler,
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
        let post_bind_group = bind_group(
            device,
            "pp-post-bg",
            &layouts.post,
            &[
                BindingResource::TextureView(&hdr_view),
                sampler,
                inputs.post_uniforms.as_entire_binding(),
            ],
        );

        Self {
            hdr_view,
            depth_view,
            ssao_raw_view,
            ssao_view,
            godrays_view,
            depth_effect_bind_group,
            ssao_blur_bind_group,
            godrays_composite_bind_group,
            post_bind_group,
        }
    }
}
