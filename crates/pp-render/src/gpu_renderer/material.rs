//! Material texture arrays: the shared procedural atlas and authored per-mesh texture sets.

use std::ops::Range;

use pp_assets::{TextureAssetChunk, TexturePixelFormat, full_mip_count};
use pp_base::{EngineError, EngineResult};
use wgpu::BindingResource;
use wgpu::util::DeviceExt;

use super::DEFAULT_ATLAS_SIZE;
use super::pipelines::{BindLayouts, bind_group};
use super::types::PbrMaterial;
use crate::textures::generate_pbr_texture_atlas;

/// Texels of maps that a material leaves out.
const NEUTRAL_COLOR: [u8; 4] = [255; 4];
const NEUTRAL_NORMAL: [u8; 4] = [128, 128, 255, 255];
const NEUTRAL_EMISSIVE: [u8; 4] = [0; 4];

/// Floats per row of the shader's material table.
const MATERIAL_ROW_FLOATS: usize = 12;

/// Factors of one row of the shader's material table. Mirrors `MaterialFactors` in
/// `pbr_scene.wgsl`.
#[derive(Clone, Copy)]
pub(super) struct MaterialRow {
    base_color: [f32; 3],
    metallic: f32,
    /// Emission added on top of the map.
    emissive: [f32; 3],
    roughness: f32,
    /// Factor of the emissive map.
    emissive_map: [f32; 3],
    normal_scale: f32,
}

impl MaterialRow {
    /// Row for draws without a material.
    pub(super) const NEUTRAL: Self = Self {
        base_color: [1.0; 3],
        metallic: 1.0,
        emissive: [0.0; 3],
        roughness: 1.0,
        emissive_map: [1.0; 3],
        normal_scale: 1.0,
    };

    /// Row of `material`, whose emission goes through the emissive map if it has one.
    pub(super) fn new(material: &PbrMaterial, has_emissive_map: bool) -> Self {
        let (emissive, emissive_map) = if has_emissive_map {
            ([0.0; 3], material.emissive)
        } else {
            (material.emissive, [0.0; 3])
        };
        Self {
            base_color: material.base_color,
            metallic: material.metallic,
            emissive,
            roughness: material.roughness,
            emissive_map,
            normal_scale: material.normal_scale,
        }
    }

    fn to_raw(self) -> [f32; MATERIAL_ROW_FLOATS] {
        let [r, g, b] = self.base_color;
        let [er, eg, eb] = self.emissive;
        let [mr, mg, mb] = self.emissive_map;
        [
            r,
            g,
            b,
            self.metallic,
            er,
            eg,
            eb,
            self.roughness,
            mr,
            mg,
            mb,
            self.normal_scale,
        ]
    }
}

/// The shader's material table, whose first row is always [`MaterialRow::NEUTRAL`].
pub(super) struct MaterialTable {
    buffer: wgpu::Buffer,
}

impl MaterialTable {
    /// Creates a table with only the neutral row.
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("pp-material-table"),
                contents: bytemuck::cast_slice(&MaterialRow::NEUTRAL.to_raw()),
                usage: Self::USAGE,
            }),
        }
    }

    const USAGE: wgpu::BufferUsages =
        wgpu::BufferUsages::STORAGE.union(wgpu::BufferUsages::COPY_DST);

    pub(super) fn binding(&self) -> BindingResource<'_> {
        self.buffer.as_entire_binding()
    }

    /// Writes the rows after the neutral one. Returns whether the table moved to a larger
    /// buffer, which has to be bound again.
    pub(super) fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rows: impl Iterator<Item = MaterialRow>,
    ) -> bool {
        let raw: Vec<_> = std::iter::once(MaterialRow::NEUTRAL)
            .chain(rows)
            .map(MaterialRow::to_raw)
            .collect();
        let bytes: &[u8] = bytemuck::cast_slice(&raw);
        let grows = bytes.len() as u64 > self.buffer.size();
        if grows {
            let rows = raw.len().next_power_of_two();
            let larger = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pp-material-table"),
                size: (rows * size_of_val(&MaterialRow::NEUTRAL.to_raw())) as u64,
                usage: Self::USAGE,
                mapped_at_creation: false,
            });
            std::mem::replace(&mut self.buffer, larger).destroy();
        }
        queue.write_buffer(&self.buffer, 0, bytes);
        grows
    }
}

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
            emissive: upload_constant(device, queue, NEUTRAL_EMISSIVE),
        };
        Ok((maps, data.size))
    }

    /// Maps that leave the factors of a material unchanged.
    pub(super) fn neutral(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self {
            base_color: upload_constant(device, queue, NEUTRAL_COLOR),
            normal: upload_constant(device, queue, NEUTRAL_NORMAL),
            orm: upload_constant(device, queue, NEUTRAL_COLOR),
            emissive: upload_constant(device, queue, NEUTRAL_EMISSIVE),
        }
    }

    /// Uploads the base color, normal, occlusion-roughness-metallic, and emissive map,
    /// replacing missing ones with neutral constants.
    pub(super) fn authored(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        chunks: [Option<&TextureAssetChunk>; 4],
    ) -> EngineResult<Self> {
        let maps = Self::allocate(device, queue, chunks)?;
        maps.write(queue, chunks, 0, u64::MAX);
        Ok(maps)
    }

    /// Like [`authored`](Self::authored), but leaves the texels of `chunks` to
    /// [`write`](Self::write).
    pub(super) fn allocate(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        [base_color, normal, orm, emissive]: [Option<&TextureAssetChunk>; 4],
    ) -> EngineResult<Self> {
        let limit = device.limits().max_texture_dimension_2d;
        let allocate = |map: Option<&TextureAssetChunk>, neutral| -> EngineResult<_> {
            let Some(chunk) = map else {
                return Ok(upload_constant(device, queue, neutral));
            };
            validate_chunk(chunk, limit)?;
            let format = match chunk.format {
                TexturePixelFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
                TexturePixelFormat::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
            };
            let size = (chunk.width, chunk.height);
            let levels = chunk.mips.len() as u32;
            Ok(create_texture_array(
                device,
                "pp-material-map",
                format,
                size,
                1,
                levels,
            ))
        };
        Ok(Self {
            base_color: allocate(base_color, NEUTRAL_COLOR)?,
            normal: allocate(normal, NEUTRAL_NORMAL)?,
            orm: allocate(orm, NEUTRAL_COLOR)?,
            emissive: allocate(emissive, NEUTRAL_EMISSIVE)?,
        })
    }

    /// Continues to copy the texels of the `chunks` that these maps were allocated for.
    ///
    /// All texels count as one run of bytes, of which `written` are done. Copies whole rows
    /// until `limit` bytes are reached, and returns how many bytes that were. Zero means that
    /// nothing is left.
    pub(super) fn write(
        &self,
        queue: &wgpu::Queue,
        chunks: [Option<&TextureAssetChunk>; 4],
        written: u64,
        limit: u64,
    ) -> u64 {
        let mut skip = written;
        let mut copied = 0;
        for (texture, chunk) in self.textures().into_iter().zip(chunks) {
            for (level, texels) in (0_u32..).zip(chunk.iter().flat_map(|chunk| &chunk.mips)) {
                let size = texels.len() as u64;
                if skip >= size {
                    skip -= size;
                    continue;
                }
                if copied >= limit {
                    return copied;
                }
                let (width, height) = mip_size((texture.width(), texture.height()), level);
                let row = u64::from(width) * 4;
                let first = (skip / row) as u32;
                let wanted = (limit - copied).div_ceil(row);
                let rows = u64::from(height - first).min(wanted) as u32;
                write_rows(queue, texture, (level, 0), first..first + rows, texels);
                copied += u64::from(rows) * row;
                skip = 0;
                if first + rows < height {
                    return copied;
                }
            }
        }
        copied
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
    let levels = layers.first().map_or(1, |chain| chain.len().max(1)) as u32;
    let view = create_texture_array(device, label, format, size, layers.len() as u32, levels);
    for (layer, chain) in (0_u32..).zip(layers) {
        for (level, texels) in (0_u32..).zip(*chain) {
            let rows = 0..mip_size(size, level).1;
            write_rows(queue, view.texture(), (level, layer), rows, texels);
        }
    }
    view
}

fn create_texture_array(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
    depth_or_array_layers: u32,
    mip_level_count: u32,
) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers,
        },
        mip_level_count,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Copies `rows` of an RGBA8 mip level, whose `texels` are given in full, to one layer.
fn write_rows(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    (mip_level, layer): (u32, u32),
    rows: Range<u32>,
    texels: &[u8],
) {
    let (width, _) = mip_size((texture.width(), texture.height()), mip_level);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level,
            origin: wgpu::Origin3d {
                x: 0,
                y: rows.start,
                z: layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        texels,
        wgpu::TexelCopyBufferLayout {
            offset: u64::from(rows.start) * u64::from(width) * 4,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(rows.len() as u32),
        },
        wgpu::Extent3d {
            width,
            height: rows.len() as u32,
            depth_or_array_layers: 1,
        },
    );
}
