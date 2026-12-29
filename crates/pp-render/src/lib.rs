//! High-level rendering architecture for the PlayPilot engine.
//!
//! Built strictly on top of [`pp_rhi`] with zero direct GPU backend types,
//! `pp-render` provides an automatic transient-aliasing render graph DAG,
//! atmospheric mood and volumetric fog math, texel-snapped cascaded shadow
//! maps, GPU compute particle descriptors, ACES color grading presets, and
//! transactional shader hot reload.

#![forbid(unsafe_code)]

pub mod atmosphere;
pub mod csm;
pub mod graph;
pub mod particles;
pub mod pipeline;
pub mod post;
pub mod shader_registry;

pub use atmosphere::{
    AtmosphereParams, EnvironmentMood, VolumetricFogParams, henyey_greenstein, interpolate_mood,
};
pub use csm::{CsmConfig, CsmSplit, OrthoExtents, compute_csm_splits};
pub use graph::{
    AliasingAssignment, AliasingStats, CompiledBarrier, CompiledGraph, CompiledPass,
    GraphExecStats, GraphResourceId, PassAccess, PassKind, PassResourceAccess, RenderGraph,
    ResourceDesc, ResourceKind, ResourceLifetime, ResourceStorage, execute,
};
pub use particles::{
    GpuParticleConfig, PARTICLE_STATE_STRIDE_BYTES, ParticleBufferDesc, compute_particle_dispatch,
};
pub use pipeline::{FrameRenderConfig, build_aaa_frame_graph};
pub use post::{
    BloomParams, ColorGradingParams, ColorGradingPreset, aces_tonemap, aces_tonemap_scalar,
    color_grading_params,
};
pub use shader_registry::{ShaderEntryInfo, ShaderRegistry};
