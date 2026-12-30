//! Render graph of the built-in scene renderer: which passes a frame needs, their order, and
//! which intermediate textures can share storage.

use pp_base::EngineResult;
use pp_rhi::{RhiTextureDesc, RhiTextureFormat, RhiTextureUsage};

use crate::graph::{
    CompiledGraph, PassKind, PassResourceAccess, RenderGraph, ResourceDesc, ResourceStorage,
};

/// Shadow cascades rendered every frame.
pub(crate) const FRAME_CASCADES: usize = 3;
/// Width and height of every shadow cascade in texels.
pub(crate) const FRAME_SHADOW_SIZE: u32 = 2048;
/// Most levels the bloom pyramid uses, starting at half resolution.
const MAX_BLOOM_LEVELS: u32 = 6;

/// Optional effects of a frame. Passes that only serve a disabled effect are culled.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FrameFeatures {
    /// Ambient occlusion.
    pub ssao: bool,
    /// Volumetric sun shafts.
    pub god_rays: bool,
    /// Bloom pyramid.
    pub bloom: bool,
}

/// One pass of the scene renderer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FramePass {
    /// Depth of one shadow cascade.
    Shadow(usize),
    /// Scene depth ahead of shading.
    DepthPrepass,
    /// Noisy half-resolution ambient occlusion.
    Ssao,
    /// Depth-aware blur of the ambient occlusion.
    SsaoBlur,
    /// Half-resolution sun shafts.
    GodRays,
    /// Half-resolution clouds.
    Clouds,
    /// Sky and opaque geometry.
    Scene,
    /// Sun shaft composite, particles, ribbons, and debug lines.
    Effects,
    /// Bright parts of the scene, written to the first bloom level.
    BloomPrefilter,
    /// Shrinks the previous bloom level into this one.
    BloomDownsample(usize),
    /// Adds the next smaller bloom level to this one.
    BloomUpsample(usize),
    /// Bloom, tone mapping, and grading.
    Tonemap,
    /// Antialiasing into the output image.
    Fxaa,
}

/// Intermediate texture of the scene renderer, sized to the viewport.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FrameTexture {
    /// Full-resolution scene depth.
    Depth,
    /// Occlusion before the blur.
    SsaoRaw,
    /// Blurred occlusion.
    Ssao,
    /// Sun shafts.
    GodRays,
    /// Clouds.
    Clouds,
    /// Full-resolution scene color.
    Hdr,
    /// Graded color before antialiasing.
    Ldr,
    /// One bloom level, from half resolution downwards.
    Bloom(usize),
}

impl FrameTexture {
    const FIRST_BLOOM: usize = 7;

    const fn index(self) -> usize {
        match self {
            Self::Depth => 0,
            Self::SsaoRaw => 1,
            Self::Ssao => 2,
            Self::GodRays => 3,
            Self::Clouds => 4,
            Self::Hdr => 5,
            Self::Ldr => 6,
            Self::Bloom(level) => Self::FIRST_BLOOM + level,
        }
    }
}

/// Intermediate textures of one viewport size and the storage each of them uses.
#[derive(Clone, Debug)]
pub struct FrameLayout {
    textures: Vec<RhiTextureDesc>,
    /// For every texture, the index of the texture whose storage it uses.
    storage: Vec<usize>,
}

impl FrameLayout {
    /// Lays out the textures of a `width` by `height` viewport.
    ///
    /// Equal textures share storage when the render graph never needs both at the same time.
    pub fn new(width: u32, height: u32) -> Self {
        let full = (width.max(1), height.max(1));
        let half = ((full.0 / 2).max(1), (full.1 / 2).max(1));
        let texture = |(width, height): (u32, u32), format| {
            RhiTextureDesc::new_2d(width, height, 1, format, RhiTextureUsage::SAMPLED)
        };
        let mut textures = vec![
            texture(full, RhiTextureFormat::Depth32Float),
            texture(half, RhiTextureFormat::Rg16Float),
            texture(half, RhiTextureFormat::Rg16Float),
            texture(half, RhiTextureFormat::Rgba16Float),
            texture(half, RhiTextureFormat::Rgba16Float),
            texture(full, RhiTextureFormat::Rgba16Float),
            texture(full, RhiTextureFormat::Rgba8Unorm),
        ];
        // Stop before levels get so small that their blur flickers with camera motion.
        let levels = half.0.min(half.1).ilog2().saturating_sub(2);
        textures.extend((0..levels.clamp(1, MAX_BLOOM_LEVELS)).map(|level| {
            let size = ((half.0 >> level).max(1), (half.1 >> level).max(1));
            texture(size, RhiTextureFormat::Rgba16Float)
        }));

        let mut layout = Self {
            storage: (0..textures.len()).collect(),
            textures,
        };
        layout.share_storage();
        layout
    }

    /// Width and height of `texture` in texels.
    pub fn size(&self, texture: FrameTexture) -> (u32, u32) {
        let desc = &self.textures[texture.index()];
        (desc.width, desc.height)
    }

    /// Number of bloom levels.
    pub fn bloom_levels(&self) -> usize {
        self.textures.len() - FrameTexture::FIRST_BLOOM
    }

    /// Whether both textures use the same storage.
    pub fn shares_storage(&self, a: FrameTexture, b: FrameTexture) -> bool {
        self.storage[a.index()] == self.storage[b.index()]
    }

    /// Returns the passes a frame needs, in execution order.
    pub fn schedule(&self, features: FrameFeatures) -> EngineResult<Vec<FramePass>> {
        let (graph, passes) = self.compile(features)?;
        let order = graph.passes.iter().map(|pass| passes[pass.original_index]);
        Ok(order.collect())
    }

    /// Gives each texture the storage of an equal one that is done before it is first used.
    ///
    /// Later graphs declare shared storage as a single resource, so the graph itself keeps
    /// its users in order, whichever effects are enabled.
    fn share_storage(&mut self) {
        let everything = FrameFeatures {
            ssao: true,
            god_rays: true,
            bloom: true,
        };
        // Without a valid graph every texture keeps its own storage.
        let Ok((graph, _)) = self.compile(everything) else {
            return;
        };
        let mut lifetimes = graph.lifetimes;
        lifetimes.retain(|life| (life.resource.0 as usize) < self.textures.len());
        lifetimes.sort_by_key(|life| life.first_use);
        // Texture owning each storage and the last pass that uses it.
        let mut owners: Vec<(usize, usize)> = Vec::new();
        for life in lifetimes {
            let texture = life.resource.0 as usize;
            let reusable = owners.iter_mut().find(|(owner, last_use)| {
                *last_use < life.first_use && self.textures[*owner] == self.textures[texture]
            });
            if let Some((owner, last_use)) = reusable {
                self.storage[texture] = *owner;
                *last_use = life.last_use;
            } else {
                owners.push((texture, life.last_use));
            }
        }
    }

    /// Declares and compiles the graph, returning it with the pass behind every declaration.
    fn compile(&self, features: FrameFeatures) -> EngineResult<(CompiledGraph, Vec<FramePass>)> {
        let mut graph = RenderGraph::new();
        let ids = self
            .textures
            .iter()
            .enumerate()
            .map(|(index, desc)| graph.create_transient_texture(format!("texture-{index}"), *desc))
            .collect::<EngineResult<Vec<_>>>()?;
        let mut import = |name: String, size: (u32, u32), format| {
            let desc = RhiTextureDesc::new_2d(size.0, size.1, 1, format, RhiTextureUsage::SAMPLED);
            graph.import_external(ResourceDesc::texture(
                name,
                desc,
                ResourceStorage::External,
            )?)
        };
        let shadow_size = (FRAME_SHADOW_SIZE, FRAME_SHADOW_SIZE);
        let shadows = (0..FRAME_CASCADES)
            .map(|index| {
                let name = format!("shadow-{index}");
                import(name, shadow_size, RhiTextureFormat::Depth32Float)
            })
            .collect::<EngineResult<Vec<_>>>()?;
        let output = import(
            "output".into(),
            self.size(FrameTexture::Ldr),
            RhiTextureFormat::Rgba8Unorm,
        )?;

        let read = PassResourceAccess::read;
        let write = PassResourceAccess::write;
        let update = PassResourceAccess::read_write;
        let id = |texture: FrameTexture| ids[self.storage[texture.index()]];
        let read_if = |enabled: bool, texture| enabled.then(|| read(id(texture)));
        let depth = id(FrameTexture::Depth);
        let hdr = id(FrameTexture::Hdr);
        let ldr = id(FrameTexture::Ldr);
        let bloom = |level| id(FrameTexture::Bloom(level));
        let all_shadows = || shadows.iter().copied().map(read);

        let mut passes = Vec::new();
        let mut add = |pass: FramePass, inputs: Vec<_>, output| {
            passes.push(pass);
            graph.add_pass(
                format!("{pass:?}"),
                PassKind::Graphics,
                inputs,
                vec![output],
            )
        };
        for (index, &shadow) in shadows.iter().enumerate() {
            add(FramePass::Shadow(index), vec![], write(shadow))?;
        }
        add(FramePass::DepthPrepass, vec![], write(depth))?;
        add(
            FramePass::Ssao,
            vec![read(depth)],
            write(id(FrameTexture::SsaoRaw)),
        )?;
        add(
            FramePass::SsaoBlur,
            vec![read(id(FrameTexture::SsaoRaw))],
            write(id(FrameTexture::Ssao)),
        )?;
        add(
            FramePass::GodRays,
            all_shadows().chain([read(depth)]).collect(),
            write(id(FrameTexture::GodRays)),
        )?;
        add(
            FramePass::Clouds,
            vec![read(depth)],
            write(id(FrameTexture::Clouds)),
        )?;
        add(
            FramePass::Scene,
            all_shadows()
                .chain([update(depth), read(id(FrameTexture::Clouds))])
                .chain(read_if(features.ssao, FrameTexture::Ssao))
                .collect(),
            write(hdr),
        )?;
        add(
            FramePass::Effects,
            all_shadows()
                .chain([read(depth)])
                .chain(read_if(features.god_rays, FrameTexture::GodRays))
                .collect(),
            update(hdr),
        )?;
        add(FramePass::BloomPrefilter, vec![read(hdr)], write(bloom(0)))?;
        for level in 1..self.bloom_levels() {
            add(
                FramePass::BloomDownsample(level),
                vec![read(bloom(level - 1))],
                write(bloom(level)),
            )?;
        }
        for level in (1..self.bloom_levels()).rev() {
            add(
                FramePass::BloomUpsample(level - 1),
                vec![read(bloom(level))],
                update(bloom(level - 1)),
            )?;
        }
        add(
            FramePass::Tonemap,
            [read(hdr)]
                .into_iter()
                .chain(read_if(features.bloom, FrameTexture::Bloom(0)))
                .collect(),
            write(ldr),
        )?;
        add(FramePass::Fxaa, vec![read(ldr)], write(output))?;
        Ok((graph.compile()?, passes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYTHING: FrameFeatures = FrameFeatures {
        ssao: true,
        god_rays: true,
        bloom: true,
    };

    fn position(passes: &[FramePass], pass: FramePass) -> usize {
        passes
            .iter()
            .position(|other| *other == pass)
            .unwrap_or_else(|| panic!("{pass:?} missing from {passes:?}"))
    }

    #[test]
    fn disabled_effects_are_culled_and_every_order_respects_the_data_flow() {
        for (width, height) in [(1, 1), (96, 64), (1280, 720), (720, 1280), (3840, 2160)] {
            let layout = FrameLayout::new(width, height);
            let levels = layout.bloom_levels();
            for bits in 0..8 {
                let features = FrameFeatures {
                    ssao: bits & 1 != 0,
                    god_rays: bits & 2 != 0,
                    bloom: bits & 4 != 0,
                };
                let passes = layout.schedule(features).expect("schedule");
                let has = |pass| passes.contains(&pass);
                assert_eq!(has(FramePass::Ssao), features.ssao);
                assert_eq!(has(FramePass::SsaoBlur), features.ssao);
                assert_eq!(has(FramePass::GodRays), features.god_rays);
                assert_eq!(has(FramePass::BloomPrefilter), features.bloom);

                let at = |pass| position(&passes, pass);
                let scene = at(FramePass::Scene);
                assert!((0..FRAME_CASCADES).all(|index| at(FramePass::Shadow(index)) < scene));
                assert!(at(FramePass::DepthPrepass) < at(FramePass::Clouds));
                assert!(at(FramePass::Clouds) < scene);
                assert!(scene < at(FramePass::Effects));
                assert!(at(FramePass::Effects) < at(FramePass::Tonemap));
                assert_eq!(passes.last(), Some(&FramePass::Fxaa));
                let mut expected = FRAME_CASCADES + 6;
                if features.ssao {
                    assert!(at(FramePass::Ssao) < at(FramePass::SsaoBlur));
                    assert!(at(FramePass::SsaoBlur) < scene);
                    expected += 2;
                }
                if features.god_rays {
                    // Scene shading rewrites the depth the shafts were marched against.
                    assert!(at(FramePass::DepthPrepass) < at(FramePass::GodRays));
                    assert!(at(FramePass::GodRays) < scene);
                    expected += 1;
                }
                if features.bloom {
                    assert!(at(FramePass::Effects) < at(FramePass::BloomPrefilter));
                    let chain: Vec<usize> = (1..levels)
                        .map(FramePass::BloomDownsample)
                        .chain((0..levels - 1).rev().map(FramePass::BloomUpsample))
                        .map(at)
                        .collect();
                    assert!(chain.is_sorted());
                    assert!(chain.iter().all(|&i| i > at(FramePass::BloomPrefilter)));
                    assert!(chain.iter().all(|&i| i < at(FramePass::Tonemap)));
                    expected += 1 + 2 * (levels - 1);
                }
                assert_eq!(passes.len(), expected);
            }
        }
    }

    #[test]
    fn bloom_reuses_the_storage_of_a_finished_half_resolution_effect() {
        let layout = FrameLayout::new(1280, 720);
        let bloom = FrameTexture::Bloom(0);
        let donors = [FrameTexture::Clouds, FrameTexture::GodRays];
        let shared = donors.map(|donor| layout.shares_storage(donor, bloom));
        assert_eq!(shared.iter().filter(|shared| **shared).count(), 1);
        assert!(!layout.shares_storage(donors[0], donors[1]));
        assert!(!layout.shares_storage(FrameTexture::SsaoRaw, FrameTexture::Ssao));
        assert!(!layout.shares_storage(FrameTexture::Hdr, FrameTexture::Ldr));

        // The graph orders both users of the shared storage, so it stays free of overlaps.
        let (graph, _) = layout.compile(EVERYTHING).expect("compile");
        let owners = (0..layout.storage.len()).filter(|&i| layout.storage[i] == i);
        let transients = graph
            .lifetimes
            .iter()
            .filter(|life| (life.resource.0 as usize) < layout.textures.len());
        assert_eq!(owners.count(), transients.count());
        assert_eq!(layout.storage.len(), 7 + layout.bloom_levels());
    }
}
