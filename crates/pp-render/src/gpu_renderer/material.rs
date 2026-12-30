//! Material texture arrays: the shared procedural atlas and authored per-mesh texture sets.

use pp_assets::{TextureAssetChunk, TexturePixelFormat, full_mip_count};
use pp_base::{EngineError, EngineResult};
use wgpu::BindingResource;

use super::DEFAULT_ATLAS_SIZE;
use super::pipelines::{BindLayouts, bind_group};
use super::types::MaterialTextures;
use crate::textures::generate_pbr_texture_atlas;

/// Views of one material: base color, normal, occlusion-roughness-metallic, and emissive.
pub(super) struct MaterialMaps {
    base_color: wgpu::TextureView,
    normal: wgpu::TextureView,
    orm: wgpu::TextureView,
    emissive: wgpu::TextureView,
}

impl MaterialMaps {
    /// Generates the layered procedural atlas and returns it with its base resolution.
    pub(super) fn atlas(device: &wgpu::Device, queue: &wgpu::Queue) -> EngineResult<(Self, u32)> {
        let data = generate_pbr_texture_atlas(DEFAULT_ATLAS_SIZE)?;
        let size = (data.size, data.size);
        let upload = |label, format, mips: &[Vec<Vec<u8>>]| {
            let layers: Vec<&[Vec<u8>]> = mips.iter().map(Vec::as_slice).collect();
            upload_texture_array(device, queue, label, format, size, &layers)
        };
        let maps = Self {
            base_color: upload(
                "pp-atlas-albedo",
                wgpu::TextureFormat::Rgba8UnormSrgb,
                &data.albedo_mips,
            ),
            normal: upload(
                "pp-atlas-normal",
                wgpu::TextureFormat::Rgba8Unorm,
                &data.normal_mips,
            ),
            orm: upload(
                "pp-atlas-orm",
                wgpu::TextureFormat::Rgba8Unorm,
                &data.orm_mips,
            ),
            emissive: upload_constant(device, queue, [0; 4]),
        };
        Ok((maps, data.size))
    }

    /// Uploads authored maps, replacing missing ones with neutral constants.
    pub(super) fn authored(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        textures: &MaterialTextures<'_>,
    ) -> EngineResult<Self> {
        let limit = device.limits().max_texture_dimension_2d;
        let upload = |map: Option<&TextureAssetChunk>, neutral| -> EngineResult<_> {
            match map {
                Some(chunk) => {
                    validate_chunk(chunk, limit)?;
                    let format = match chunk.format {
                        TexturePixelFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
                        TexturePixelFormat::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
                    };
                    let size = (chunk.width, chunk.height);
                    let layers = [chunk.mips.as_slice()];
                    Ok(upload_texture_array(
                        device,
                        queue,
                        "pp-material-map",
                        format,
                        size,
                        &layers,
                    ))
                }
                None => Ok(upload_constant(device, queue, neutral)),
            }
        };
        Ok(Self {
            base_color: upload(Some(textures.base_color), [255; 4])?,
            normal: upload(textures.normal, [128, 128, 255, 255])?,
            orm: upload(textures.occlusion_roughness_metallic, [255; 4])?,
            emissive: upload(textures.emissive, [0; 4])?,
        })
    }

    fn textures(&self) -> [&wgpu::Texture; 4] {
        [&self.base_color, &self.normal, &self.orm, &self.emissive].map(wgpu::TextureView::texture)
    }

    /// Texel bytes of all maps, including mips.
    pub(super) fn bytes(&self) -> u64 {
        let texels = |texture: &wgpu::Texture| {
            let size = (texture.width(), texture.height());
            let mips = (0..texture.mip_level_count()).map(|level| {
                let (width, height) = mip_size(size, level);
                u64::from(width) * u64::from(height)
            });
            mips.sum::<u64>() * u64::from(texture.depth_or_array_layers())
        };
        // Every map has four bytes per texel.
        self.textures().into_iter().map(texels).sum::<u64>() * 4
    }

    /// Frees the texture memory now; browsers would otherwise wait for garbage collection.
    pub(super) fn destroy(&self) {
        self.textures().into_iter().for_each(wgpu::Texture::destroy);
    }

    /// Binds these maps together with the resources every material shares.
    pub(super) fn bind(
        &self,
        device: &wgpu::Device,
        layouts: &BindLayouts,
        sampler: &wgpu::Sampler,
        bone_buffer: &wgpu::Buffer,
        ssao_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        bind_group(
            device,
            "pp-material-bg",
            &layouts.material,
            &[
                bone_buffer.as_entire_binding(),
                BindingResource::TextureView(&self.base_color),
                BindingResource::TextureView(&self.normal),
                BindingResource::TextureView(&self.orm),
                BindingResource::Sampler(sampler),
                BindingResource::TextureView(ssao_view),
                BindingResource::TextureView(&self.emissive),
            ],
        )
    }
}

/// Creates the anisotropic repeating sampler used by every material map.
pub(super) fn create_material_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("pp-material-sampler"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        anisotropy_clamp: 8,
        ..Default::default()
    })
}

/// Rejects chunks whose size or mip payloads the GPU would refuse.
fn validate_chunk(chunk: &TextureAssetChunk, limit: u32) -> EngineResult<()> {
    let (width, height) = (chunk.width, chunk.height);
    if width == 0 || height == 0 || width > limit || height > limit {
        return Err(EngineError::InvalidArgument(format!(
            "material texture size {width}x{height} is outside 1..={limit}"
        )));
    }
    let levels = chunk.mips.len();
    if levels == 0 || levels > full_mip_count(width, height) as usize {
        return Err(EngineError::InvalidArgument(format!(
            "material texture of {width}x{height} cannot have {levels} mip levels"
        )));
    }
    for (level, pixels) in (0_u32..).zip(&chunk.mips) {
        let (w, h) = mip_size((width, height), level);
        let expected = w as usize * h as usize * 4;
        if pixels.len() != expected {
            return Err(EngineError::InvalidArgument(format!(
                "material texture mip {level} has {} bytes, expected {expected}",
                pixels.len()
            )));
        }
    }
    Ok(())
}

fn mip_size((width, height): (u32, u32), level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

/// Uploads a single-texel map holding `texel` everywhere.
fn upload_constant(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texel: [u8; 4],
) -> wgpu::TextureView {
    let mips = [texel.to_vec()];
    upload_texture_array(
        device,
        queue,
        "pp-material-constant",
        wgpu::TextureFormat::Rgba8Unorm,
        (1, 1),
        &[&mips],
    )
}

/// Uploads equally sized RGBA8 mip chains as the layers of one array texture.
fn upload_texture_array(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    format: wgpu::TextureFormat,
    size: (u32, u32),
    layers: &[&[Vec<u8>]],
) -> wgpu::TextureView {
    let mip_level_count = layers.first().map_or(1, |chain| chain.len().max(1)) as u32;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: layers.len() as u32,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (z, chain) in (0_u32..).zip(layers) {
        for (mip_level, pixels) in (0_u32..).zip(*chain) {
            let (width, height) = mip_size(size, mip_level);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}
