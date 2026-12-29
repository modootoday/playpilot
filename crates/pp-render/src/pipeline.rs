//! Canonical AAA frame render graph assembly.

use pp_base::{EngineError, EngineResult};
use pp_rhi::{RhiTextureDesc, RhiTextureFormat, RhiTextureUsage};

use crate::atmosphere::{EnvironmentMood, VolumetricFogParams};
use crate::csm::CsmConfig;
use crate::graph::{
    CompiledGraph, PassKind, PassResourceAccess, RenderGraph, ResourceDesc, ResourceStorage,
};
use crate::particles::{GpuParticleConfig, ParticleBufferDesc};
use crate::post::{BloomParams, ColorGradingPreset};

/// Complete high-level configuration for PlayPilot's canonical AAA frame DAG.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameRenderConfig {
    /// Viewport width in pixels (`> 0`).
    pub width: u32,
    /// Viewport height in pixels (`> 0`).
    pub height: u32,
    /// Cascaded shadow map configuration.
    pub csm: CsmConfig,
    /// GPU compute particle emitter configuration.
    pub particles: GpuParticleConfig,
    /// Atmospheric mood preset.
    pub mood: EnvironmentMood,
    /// Final ACES color grading preset.
    pub color_grading: ColorGradingPreset,
    /// Bloom pyramid parameters.
    pub bloom: BloomParams,
    /// Volumetric fog scattering parameters.
    pub volumetrics: VolumetricFogParams,
}

impl FrameRenderConfig {
    /// Validates viewport dimensions and subsystem settings.
    pub fn validate(&self) -> EngineResult<()> {
        if self.width == 0 || self.height == 0 {
            return Err(EngineError::InvalidArgument(
                "frame render width and height must be non-zero".into(),
            ));
        }
        if self.csm.cascades == 0 || self.csm.cascades > 8 {
            return Err(EngineError::InvalidArgument(
                "frame CSM cascades must be in range 1..=8".into(),
            ));
        }
        if self.csm.shadow_map_size == 0 {
            return Err(EngineError::InvalidArgument(
                "frame CSM shadow_map_size must be non-zero".into(),
            ));
        }
        self.particles.validate()?;
        Ok(())
    }
}

impl Default for FrameRenderConfig {
    fn default() -> Self {
        let mood = EnvironmentMood::Twilight;
        let color_grading = ColorGradingPreset::Neutral;
        Self {
            width: 1920,
            height: 1080,
            csm: CsmConfig::default(),
            particles: GpuParticleConfig::default(),
            mood,
            color_grading,
            bloom: BloomParams::from_preset(color_grading),
            volumetrics: VolumetricFogParams::from_mood(mood),
        }
    }
}

/// Builds and compiles PlayPilot's canonical AAA frame graph:
///
/// `ShadowCSM -> DepthPrepass -> GBufferPBR -> VolumetricFog -> ParticleCompute`
/// `-> LightingComposite -> Bloom -> ColorGradingACES -> Present`.
pub fn build_aaa_frame_graph(config: &FrameRenderConfig) -> EngineResult<CompiledGraph> {
    config.validate()?;

    let w = config.width;
    let h = config.height;
    let half_w = (w / 2).max(1);
    let half_h = (h / 2).max(1);
    let quarter_w = (w / 4).max(1);
    let quarter_h = (h / 4).max(1);

    let mut graph = RenderGraph::new();

    let shadow_desc = RhiTextureDesc {
        width: config.csm.shadow_map_size,
        height: config.csm.shadow_map_size,
        depth_or_layers: config.csm.cascades,
        mip_levels: 1,
        sample_count: 1,
        format: RhiTextureFormat::Depth32Float,
        usage: RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED,
        reserved: 0,
    };
    let shadow_map = graph.create_transient_texture("ShadowMap", shadow_desc)?;

    let depth_usage = RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED;
    let gbuf_usage = RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED;
    let hdr_usage =
        RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED | RhiTextureUsage::STORAGE;
    let vol_usage = RhiTextureUsage::STORAGE | RhiTextureUsage::SAMPLED;

    let scene_depth = graph.create_transient_texture(
        "SceneDepth",
        RhiTextureDesc::new_2d(w, h, 1, RhiTextureFormat::Depth32Float, depth_usage),
    )?;
    let gbuffer_albedo = graph.create_transient_texture(
        "GBufferAlbedo",
        RhiTextureDesc::new_2d(w, h, 1, RhiTextureFormat::Rgba8UnormSrgb, gbuf_usage),
    )?;
    let gbuffer_normal = graph.create_transient_texture(
        "GBufferNormal",
        RhiTextureDesc::new_2d(w, h, 1, RhiTextureFormat::Rgba16Float, gbuf_usage),
    )?;
    let gbuffer_material = graph.create_transient_texture(
        "GBufferMaterial",
        RhiTextureDesc::new_2d(w, h, 1, RhiTextureFormat::Rgba8Unorm, gbuf_usage),
    )?;
    let volumetric_fog = graph.create_transient_texture(
        "VolumetricFog",
        RhiTextureDesc::new_2d(half_w, half_h, 1, RhiTextureFormat::Rgba16Float, vol_usage),
    )?;

    let particle_descs = ParticleBufferDesc::from_config(&config.particles)?;
    let particle_state =
        graph.create_transient_buffer("ParticleState", particle_descs.state_buffer)?;
    let particle_indirect =
        graph.create_transient_buffer("ParticleIndirect", particle_descs.indirect_draw_args)?;

    let lighting_hdr = graph.create_transient_texture(
        "LightingHdr",
        RhiTextureDesc::new_2d(w, h, 1, RhiTextureFormat::Rgba16Float, hdr_usage),
    )?;
    let bloom_mip0 = graph.create_transient_texture(
        "BloomMip0",
        RhiTextureDesc::new_2d(half_w, half_h, 1, RhiTextureFormat::Rgba16Float, hdr_usage),
    )?;
    let bloom_temp = graph.create_transient_texture(
        "BloomTemp",
        RhiTextureDesc::new_2d(
            quarter_w,
            quarter_h,
            1,
            RhiTextureFormat::Rgba16Float,
            hdr_usage,
        ),
    )?;
    let graded_ldr = graph.create_transient_texture(
        "GradedLdr",
        RhiTextureDesc::new_2d(w, h, 1, RhiTextureFormat::Rgba8UnormSrgb, gbuf_usage),
    )?;

    let backbuffer = graph.import_external(ResourceDesc::texture(
        "Backbuffer",
        RhiTextureDesc::new_2d(
            w,
            h,
            1,
            RhiTextureFormat::Bgra8UnormSrgb,
            RhiTextureUsage::RENDER_ATTACHMENT,
        ),
        ResourceStorage::External,
    )?)?;

    graph.add_pass(
        "ShadowCSM",
        PassKind::Graphics,
        vec![],
        vec![PassResourceAccess::write(shadow_map)],
    )?;
    graph.add_pass(
        "DepthPrepass",
        PassKind::Graphics,
        vec![],
        vec![PassResourceAccess::write(scene_depth)],
    )?;
    graph.add_pass(
        "GBufferPBR",
        PassKind::Graphics,
        vec![PassResourceAccess::read(scene_depth)],
        vec![
            PassResourceAccess::write(gbuffer_albedo),
            PassResourceAccess::write(gbuffer_normal),
            PassResourceAccess::write(gbuffer_material),
        ],
    )?;
    graph.add_pass(
        "VolumetricFog",
        PassKind::Compute,
        vec![
            PassResourceAccess::read(scene_depth),
            PassResourceAccess::read(shadow_map),
        ],
        vec![PassResourceAccess::write(volumetric_fog)],
    )?;
    graph.add_pass(
        "ParticleCompute",
        PassKind::Compute,
        vec![],
        vec![
            PassResourceAccess::write(particle_state),
            PassResourceAccess::write(particle_indirect),
        ],
    )?;
    graph.add_pass(
        "LightingComposite",
        PassKind::Graphics,
        vec![
            PassResourceAccess::read(shadow_map),
            PassResourceAccess::read(scene_depth),
            PassResourceAccess::read(gbuffer_albedo),
            PassResourceAccess::read(gbuffer_normal),
            PassResourceAccess::read(gbuffer_material),
            PassResourceAccess::read(volumetric_fog),
            PassResourceAccess::read(particle_state),
            PassResourceAccess::read(particle_indirect),
        ],
        vec![PassResourceAccess::write(lighting_hdr)],
    )?;
    graph.add_pass(
        "Bloom",
        PassKind::Compute,
        vec![PassResourceAccess::read(lighting_hdr)],
        vec![
            PassResourceAccess::write(bloom_mip0),
            PassResourceAccess::write(bloom_temp),
        ],
    )?;
    graph.add_pass(
        "ColorGradingACES",
        PassKind::Graphics,
        vec![
            PassResourceAccess::read(lighting_hdr),
            PassResourceAccess::read(bloom_mip0),
            PassResourceAccess::read(bloom_temp),
        ],
        vec![PassResourceAccess::write(graded_ldr)],
    )?;
    graph.add_pass(
        "Present",
        PassKind::Graphics,
        vec![PassResourceAccess::read(graded_ldr)],
        vec![PassResourceAccess::write(backbuffer)],
    )?;

    graph.compile()
}
