//! High-level rendering architecture for the PlayPilot engine.
//!
//! Built strictly on top of [`pp_rhi`] with zero direct GPU backend types,
//! `pp-render` provides an automatic transient-aliasing render graph DAG,
//! atmospheric mood and volumetric fog math, texel-snapped cascaded shadow
//! maps, GPU compute particle descriptors, ACES color grading presets, and
//! transactional shader hot reload backed by a deduplicating pipeline cache.

#![forbid(unsafe_code)]

mod armor;
pub mod atmosphere;
pub mod cloud_noise;
pub mod cooked;
pub mod csm;
pub mod frame_plan;
#[cfg(any(feature = "gpu-renderer", feature = "webgpu"))]
pub mod gpu_renderer;
pub mod graph;
pub mod mesh;
pub mod particles;
pub mod pipeline;
pub mod pipeline_cache;
pub mod post;
pub mod shader_registry;
pub mod skinning;
pub mod sky_model;
mod sweep;
pub mod textures;
pub mod tree;

pub use atmosphere::{
    AerialPerspective, AtmosphereParams, EnvironmentMood, VolumetricFogParams, henyey_greenstein,
    interpolate_mood,
};
pub use cloud_noise::{CLOUD_NOISE_SIZE, generate_cloud_noise};
pub use cooked::{
    CookedMap, CookedMaterial, CookedPart, CookedScene, CookedSceneRig, CookedTextures,
    SurfaceCoverage, mesh_nodes,
};
pub use csm::{CsmConfig, CsmSplit, OrthoExtents, compute_csm_splits};
pub use frame_plan::{FrameFeatures, FrameLayout, FramePass, FrameTexture};
#[cfg(any(feature = "gpu-renderer", feature = "webgpu"))]
pub use gpu_renderer::{
    FoliageBatchDraw, FoliageBatchUpdateReceipt, FoliageBatchUsage, FoliageCullView,
    FoliageFrameReceipt, FoliageInstanceGpu, GpuCookedMesh, GpuCookedPart, GpuCookedScene,
    GpuFoliageBatchId, GpuMeshId, GpuPakCache, GpuResourceUsage, GpuSceneRenderer,
    GpuSkinnedMeshId, GpuTextureSetId, MaterialTextures, ParticleGpu, PbrMaterial, PointLightGpu,
    RenderCamera, RenderSettings, RibbonVertex, SceneDepthMode, SceneDrawItem, SceneFrameInput,
    SceneLightingParams, SceneShader, SkinnedDrawItem, StaticFrameReceipt, StaticPassReceipt,
    StaticPreparationReceipt, StaticSurfaceMode, SurfaceLobe,
};
pub use graph::{
    AliasingAssignment, AliasingStats, BarrierHazard, CompiledBarrier, CompiledGraph, CompiledPass,
    GraphExecStats, GraphResourceId, PassAccess, PassKind, PassResourceAccess, RenderGraph,
    ResourceDesc, ResourceKind, ResourceLifetime, ResourceStorage, execute,
};
pub use mesh::{
    DebugLineBatch, DebugLineVertex, MeshData, PBR_VERTEX_BYTES, PBR_VERTEX_FLOATS, PbrVertex,
    build_box_mesh, build_cylinder_mesh, build_gothic_pillar_mesh, build_grass_blade_mesh,
    build_grass_tuft_mesh, build_heater_shield_mesh, build_ruin_arch_mesh, build_sphere_mesh,
    build_tapered_blade_mesh, build_terrain_mesh, static_mesh_buffer_bytes,
};
pub use particles::{
    GpuParticleConfig, PARTICLE_STATE_STRIDE_BYTES, ParticleBufferDesc, compute_particle_dispatch,
};
pub use pipeline::{FrameRenderConfig, build_aaa_frame_graph};
pub use pipeline_cache::{PipelineCache, PipelineCacheStats};
pub use post::{
    BloomParams, COLOR_LUT_MAX_EV, COLOR_LUT_MIN_EV, COLOR_LUT_SIZE, ColorGradingParams,
    ColorGradingPreset, Tonemapper, aces_tonemap, aces_tonemap_scalar, build_color_lut,
    color_grading_params, grade_color, tonemap,
};
pub use shader_registry::{ShaderEntryInfo, ShaderRegistry};
pub use skinning::{
    HUMANOID_BONE_COUNT, HumanoidMeshConfig, SKINNED_VERTEX_BYTES, SKINNED_VERTEX_WORDS,
    SkinnedMeshData, SkinnedVertex, build_skinned_humanoid_mesh, canonical_bind_positions,
};
pub use sky_model::{atmosphere_at_time, sun_direction_at};
pub use textures::{
    MATERIAL_ATLAS_LAYERS, MaterialAtlasId, PbrTextureAtlasData, generate_pbr_texture_atlas,
};
pub use tree::{
    TreeProxyDetail, build_ordinary_tree_proxy_mesh, build_spectral_tree_mesh,
    build_spectral_tree_proxy_mesh,
};
