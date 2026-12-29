//! Strongly-typed opaque GPU resource handles built on [`pp_base::Handle`].

use pp_base::Handle;

use crate::abi::RhiRawHandle;

/// Zero-sized marker type for GPU buffer handles.
pub struct BufferMarker;

/// Zero-sized marker type for GPU texture handles.
pub struct TextureMarker;

/// Zero-sized marker type for compiled shader module handles.
pub struct ShaderMarker;

/// Zero-sized marker type for graphics or compute pipeline handles.
pub struct PipelineMarker;

/// Zero-sized marker type for descriptor/resource bind group handles.
pub struct BindGroupMarker;

/// Strongly-typed generational handle to a GPU buffer.
pub type BufferHandle = Handle<BufferMarker>;

/// Strongly-typed generational handle to a GPU texture.
pub type TextureHandle = Handle<TextureMarker>;

/// Strongly-typed generational handle to a GPU shader module.
pub type ShaderHandle = Handle<ShaderMarker>;

/// Strongly-typed generational handle to a graphics or compute pipeline.
pub type PipelineHandle = Handle<PipelineMarker>;

/// Strongly-typed generational handle to a descriptor bind group.
pub type BindGroupHandle = Handle<BindGroupMarker>;

/// Returns the canonical invalid/null [`RhiRawHandle`] sentinel.
#[inline]
pub const fn invalid_raw_handle() -> RhiRawHandle {
    RhiRawHandle::INVALID
}

/// Converts a strongly-typed [`Handle<T>`] into a C-ABI [`RhiRawHandle`].
#[inline]
pub const fn to_raw_handle<T>(handle: Handle<T>) -> RhiRawHandle {
    RhiRawHandle {
        index: handle.index(),
        generation: handle.generation(),
    }
}

/// Converts a C-ABI [`RhiRawHandle`] into a strongly-typed [`Handle<T>`].
///
/// The caller must ensure the handle originated from the matching resource table;
/// backends validate slot liveness and generation counters on every use.
#[inline]
pub const fn from_raw_handle<T>(raw: RhiRawHandle) -> Handle<T> {
    Handle::new(raw.index, raw.generation)
}
