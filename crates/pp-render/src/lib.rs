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
#[cfg(any(feature = "gpu-renderer", feature = "webgpu"))]
pub mod gpu_renderer;
pub mod graph;
pub mod mesh;
pub mod particles;
pub mod pipeline;
pub mod post;
pub mod shader_registry;

pub use atmosphere::{
    AtmosphereParams, EnvironmentMood, VolumetricFogParams, henyey_greenstein, interpolate_mood,
};
pub use csm::{CsmConfig, CsmSplit, OrthoExtents, compute_csm_splits};
#[cfg(any(feature = "gpu-renderer", feature = "webgpu"))]
pub use gpu_renderer::{
    FoliageInstanceGpu, GpuMeshId, GpuSceneRenderer, ParticleGpu, PointLightGpu, RenderCamera,
    SceneDrawItem, SceneFrameInput, SceneLightingParams,
};
pub use graph::{
    AliasingAssignment, AliasingStats, CompiledBarrier, CompiledGraph, CompiledPass,
    GraphExecStats, GraphResourceId, PassAccess, PassKind, PassResourceAccess, RenderGraph,
    ResourceDesc, ResourceKind, ResourceLifetime, ResourceStorage, execute,
};
pub use mesh::{
    DebugLineBatch, DebugLineVertex, MeshData, PBR_VERTEX_BYTES, PBR_VERTEX_FLOATS, PbrVertex,
    build_box_mesh, build_cylinder_mesh, build_gothic_pillar_mesh, build_grass_blade_mesh,
    build_heater_shield_mesh, build_ruin_arch_mesh, build_spectral_tree_mesh, build_sphere_mesh,
    build_tapered_blade_mesh, build_terrain_mesh,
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
