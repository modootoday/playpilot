//! Swappable low-level GPU Render Hardware Interface (RHI) and C-ABI
//! descriptors for the PlayPilot engine.
//!
//! Higher-level crates program exclusively against [`RhiDevice`],
//! [`RhiCommand`], opaque generational handles, and `#[repr(C)]` descriptors
//! without depending on concrete GPU backend types.

#![cfg_attr(not(feature = "c-abi-plugin"), forbid(unsafe_code))]

pub mod abi;
pub mod device;
pub mod handles;
pub mod null_backend;
#[cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
pub mod plugin;
#[cfg(any(feature = "wgpu-backend", feature = "webgpu"))]
pub mod wgpu_backend;

pub use abi::{
    RHI_C_ABI_VERSION, RhiBackendKind, RhiBufferDesc, RhiBufferUsage, RhiCAbiVTable,
    RhiCapabilities, RhiCullMode, RhiDeviceLimits, RhiLeakReport, RhiLoadOp, RhiPipelineDesc,
    RhiPrimitiveTopology, RhiRawHandle, RhiResourceCounts, RhiShaderDesc, RhiShaderFormat,
    RhiShaderStage, RhiStatus, RhiStoreOp, RhiTextureDesc, RhiTextureFormat, RhiTextureUsage,
};
pub use device::{
    RhiBarrierKind, RhiClearColor, RhiColorAttachment, RhiCommand, RhiDepthAttachment, RhiDevice,
    RhiIndexFormat, RhiRenderPassDesc,
};
pub use handles::{
    BindGroupHandle, BindGroupMarker, BufferHandle, BufferMarker, PipelineHandle, PipelineMarker,
    ShaderHandle, ShaderMarker, TextureHandle, TextureMarker, from_raw_handle, invalid_raw_handle,
    to_raw_handle,
};
pub use null_backend::NullRhiBackend;
#[cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
pub use plugin::{CAbiRhiPlugin, RHI_PLUGIN_CREATE_SYMBOL, RhiPluginCreateFn};
#[cfg(any(feature = "wgpu-backend", feature = "webgpu"))]
pub use wgpu_backend::WgpuRhiBackend;
