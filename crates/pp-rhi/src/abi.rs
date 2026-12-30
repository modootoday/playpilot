//! `#[repr(C)]` C-ABI-ready descriptors, status codes, capability tables, and
//! foreign backend vtable layout for `pp-rhi`.
//!
//! All enums use explicit `#[repr(u32)]` discriminants, all boolean fields in
//! descriptor structs use `u8` (`0` = false, `1` = true), and all struct padding
//! is explicit so C/C++ plugins (for example native Vulkan 1.3 or DX12 Ultimate
//! backends) share a deterministic binary layout.

use core::ffi::c_void;
use core::mem::size_of;
use core::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

use pp_base::{EngineError, EngineResult};

/// Current C-ABI contract version for [`RhiCAbiVTable`].
pub const RHI_C_ABI_VERSION: u32 = 1;

/// Status code returned by C-ABI RHI backend entry points.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiStatus {
    /// The operation completed successfully.
    Ok = 0,
    /// One or more caller-supplied descriptor values or pointers were invalid.
    InvalidArgument = 1,
    /// A handle was null, stale, double-destroyed, or of the wrong resource kind.
    InvalidHandle = 2,
    /// Device or host memory allocation failed.
    OutOfMemory = 3,
    /// An internal slot table or descriptor heap reached its capacity limit.
    OutOfCapacity = 4,
    /// The requested feature or format is not supported by the active backend.
    Unsupported = 5,
    /// The GPU device was lost or reset and must be recreated.
    DeviceLost = 6,
    /// An unexpected internal backend failure occurred.
    InternalError = 7,
}

impl RhiStatus {
    /// Returns `true` if the status represents success.
    #[inline]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Converts this status code into an [`EngineResult`].
    pub fn into_result(self, context: &str) -> EngineResult<()> {
        match self {
            Self::Ok => Ok(()),
            Self::InvalidArgument => Err(EngineError::InvalidArgument(context.to_owned())),
            Self::InvalidHandle => Err(EngineError::NotFound(context.to_owned())),
            Self::OutOfMemory => Err(EngineError::BudgetExceeded(context.to_owned())),
            Self::OutOfCapacity => Err(EngineError::OutOfCapacity(context.to_owned())),
            Self::Unsupported => Err(EngineError::InvalidArgument(format!(
                "unsupported: {context}"
            ))),
            Self::DeviceLost => Err(EngineError::Internal(format!("device lost: {context}"))),
            Self::InternalError => Err(EngineError::Internal(context.to_owned())),
        }
    }
}

/// Identifies the concrete GPU backend powering an [`crate::RhiDevice`].
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiBackendKind {
    /// Deterministic headless mock backend for automated testing and CI.
    Null = 0,
    /// Portable `wgpu` backend (DX12 / Vulkan / Metal / WebGPU).
    Wgpu = 1,
    /// Native Vulkan 1.3 plugin backend connected via C-ABI.
    Vulkan = 2,
    /// Native DirectX 12 Ultimate plugin backend connected via C-ABI.
    Dx12 = 3,
}

/// C-ABI-safe opaque handle representation mirroring `pp_base::Handle<T>`.
///
/// Generation `0` is permanently reserved as the invalid sentinel because
/// `pp_base::SlotMap` allocates live generations starting at `1`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct RhiRawHandle {
    /// Slot table index.
    pub index: u32,
    /// Generational counter (`0` means invalid/null).
    pub generation: u32,
}

impl RhiRawHandle {
    /// Canonical invalid/null handle sentinel.
    pub const INVALID: Self = Self {
        index: 0,
        generation: 0,
    };

    /// Returns `true` when this handle is the invalid/null sentinel.
    #[inline]
    pub const fn is_invalid(self) -> bool {
        self.generation == 0
    }
}

/// Bitflag set describing valid GPU buffer usages.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct RhiBufferUsage(u32);

impl RhiBufferUsage {
    /// No usage flags set.
    pub const NONE: Self = Self(0);
    /// Buffer can be bound as a vertex attribute stream.
    pub const VERTEX: Self = Self(1 << 0);
    /// Buffer can be bound as a triangle/line index stream.
    pub const INDEX: Self = Self(1 << 1);
    /// Buffer can be bound as a uniform/constant buffer.
    pub const UNIFORM: Self = Self(1 << 2);
    /// Buffer can be bound as a read/write storage buffer.
    pub const STORAGE: Self = Self(1 << 3);
    /// Buffer can be used as the source of a copy command.
    pub const COPY_SRC: Self = Self(1 << 4);
    /// Buffer can be used as the destination of a copy or write command.
    pub const COPY_DST: Self = Self(1 << 5);
    /// Buffer can hold indirect draw or dispatch arguments.
    pub const INDIRECT: Self = Self(1 << 6);
    /// Buffer can be mapped for CPU readback.
    pub const MAP_READ: Self = Self(1 << 7);
    /// Buffer can be mapped for CPU writes.
    pub const MAP_WRITE: Self = Self(1 << 8);

    /// Bitmask of all defined [`RhiBufferUsage`] flags.
    pub const ALL_BITS: u32 = Self::VERTEX.0
        | Self::INDEX.0
        | Self::UNIFORM.0
        | Self::STORAGE.0
        | Self::COPY_SRC.0
        | Self::COPY_DST.0
        | Self::INDIRECT.0
        | Self::MAP_READ.0
        | Self::MAP_WRITE.0;

    /// Constructs a flag set from raw bits without masking unknown bits.
    #[inline]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Returns the raw `u32` bitmask.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if no usage bits are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if only known usage bits are set.
    #[inline]
    pub const fn is_valid(self) -> bool {
        (self.0 & !Self::ALL_BITS) == 0
    }

    /// Returns `true` if all bits in `other` are present in `self`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns `true` if `self` and `other` share at least one bit.
    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    /// Returns the bitwise union of `self` and `other`.
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for RhiBufferUsage {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for RhiBufferUsage {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for RhiBufferUsage {
    type Output = Self;

    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for RhiBufferUsage {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// GPU texture pixel or block-compressed format.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiTextureFormat {
    /// Unspecified or absent attachment format.
    Unknown = 0,
    /// Single 8-bit normalized channel.
    R8Unorm = 1,
    /// Two 8-bit normalized channels.
    Rg8Unorm = 2,
    /// Four 8-bit normalized channels (linear).
    Rgba8Unorm = 3,
    /// Four 8-bit normalized channels (sRGB).
    Rgba8UnormSrgb = 4,
    /// Four 8-bit BGRA normalized channels (linear).
    Bgra8Unorm = 5,
    /// Four 8-bit BGRA normalized channels (sRGB).
    Bgra8UnormSrgb = 6,
    /// Two 16-bit floating-point channels.
    Rg16Float = 7,
    /// Four 16-bit floating-point channels.
    Rgba16Float = 8,
    /// Single 32-bit floating-point channel.
    R32Float = 9,
    /// Two 32-bit floating-point channels.
    Rg32Float = 10,
    /// Four 32-bit floating-point channels.
    Rgba32Float = 11,
    /// 16-bit normalized depth format.
    Depth16Unorm = 12,
    /// 24-bit depth format (backend-preferred precision).
    Depth24Plus = 13,
    /// 32-bit floating-point depth format.
    Depth32Float = 14,
    /// 24-bit depth plus 8-bit stencil format.
    Depth24PlusStencil8 = 15,
    /// BC1 block-compressed RGB(A) format (8 bytes per 4x4 block).
    Bc1RgbaUnorm = 16,
    /// BC3 block-compressed RGBA format (16 bytes per 4x4 block).
    Bc3RgbaUnorm = 17,
    /// BC5 block-compressed two-channel normal map format (16 bytes per 4x4 block).
    Bc5RgUnorm = 18,
    /// BC7 high-quality block-compressed RGBA format (16 bytes per 4x4 block).
    Bc7RgbaUnorm = 19,
}

impl RhiTextureFormat {
    /// Returns the byte size of one texel (uncompressed) or one 4x4 block (compressed).
    #[inline]
    pub const fn bytes_per_texel_or_block(self) -> Option<u64> {
        match self {
            Self::Unknown => None,
            Self::R8Unorm => Some(1),
            Self::Rg8Unorm | Self::Depth16Unorm => Some(2),
            Self::Rgba8Unorm
            | Self::Rgba8UnormSrgb
            | Self::Bgra8Unorm
            | Self::Bgra8UnormSrgb
            | Self::Rg16Float
            | Self::R32Float
            | Self::Depth24Plus
            | Self::Depth32Float
            | Self::Depth24PlusStencil8 => Some(4),
            Self::Rgba16Float | Self::Rg32Float | Self::Bc1RgbaUnorm => Some(8),
            Self::Rgba32Float | Self::Bc3RgbaUnorm | Self::Bc5RgUnorm | Self::Bc7RgbaUnorm => {
                Some(16)
            }
        }
    }

    /// Returns the square block edge length in texels (`1` for uncompressed, `4` for BCn).
    #[inline]
    pub const fn block_extent(self) -> u32 {
        if self.is_compressed() { 4 } else { 1 }
    }

    /// Returns `true` if this format stores depth (or depth + stencil).
    #[inline]
    pub const fn is_depth(self) -> bool {
        matches!(
            self,
            Self::Depth16Unorm | Self::Depth24Plus | Self::Depth32Float | Self::Depth24PlusStencil8
        )
    }

    /// Returns `true` if this format uses 4x4 block compression.
    #[inline]
    pub const fn is_compressed(self) -> bool {
        matches!(
            self,
            Self::Bc1RgbaUnorm | Self::Bc3RgbaUnorm | Self::Bc5RgUnorm | Self::Bc7RgbaUnorm
        )
    }

    /// Computes a checked upper-bound byte estimate for all mip levels and array layers.
    pub fn estimate_bytes(
        self,
        width: u32,
        height: u32,
        depth_or_layers: u32,
        mip_levels: u32,
        sample_count: u32,
    ) -> Option<u64> {
        let unit_bytes = self.bytes_per_texel_or_block()?;
        if width == 0 || height == 0 || depth_or_layers == 0 || mip_levels == 0 || sample_count == 0
        {
            return None;
        }
        let max_mip_levels = u32::BITS - width.max(height).leading_zeros();
        if mip_levels > max_mip_levels {
            return None;
        }
        let block = u64::from(self.block_extent());
        let mut total = 0u64;
        let mut w = u64::from(width);
        let mut h = u64::from(height);
        for _ in 0..mip_levels {
            let bw = w.div_ceil(block);
            let bh = h.div_ceil(block);
            let mip_bytes = bw.checked_mul(bh)?.checked_mul(unit_bytes)?;
            total = total.checked_add(mip_bytes)?;
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        total
            .checked_mul(u64::from(depth_or_layers))?
            .checked_mul(u64::from(sample_count))
    }
}

/// Bitflag set describing valid GPU texture usages.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct RhiTextureUsage(u32);

impl RhiTextureUsage {
    /// No usage flags set.
    pub const NONE: Self = Self(0);
    /// Texture can be used as a copy source.
    pub const COPY_SRC: Self = Self(1 << 0);
    /// Texture can be used as a copy destination.
    pub const COPY_DST: Self = Self(1 << 1);
    /// Texture can be sampled in shaders.
    pub const SAMPLED: Self = Self(1 << 2);
    /// Texture can be bound as a read/write storage image.
    pub const STORAGE: Self = Self(1 << 3);
    /// Texture can be bound as a color or depth render attachment.
    pub const RENDER_ATTACHMENT: Self = Self(1 << 4);

    /// Bitmask of all defined [`RhiTextureUsage`] flags.
    pub const ALL_BITS: u32 = Self::COPY_SRC.0
        | Self::COPY_DST.0
        | Self::SAMPLED.0
        | Self::STORAGE.0
        | Self::RENDER_ATTACHMENT.0;

    /// Constructs a flag set from raw bits without masking unknown bits.
    #[inline]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Returns the raw `u32` bitmask.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if no usage bits are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if only known usage bits are set.
    #[inline]
    pub const fn is_valid(self) -> bool {
        (self.0 & !Self::ALL_BITS) == 0
    }

    /// Returns `true` if all bits in `other` are present in `self`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Returns the bitwise union of `self` and `other`.
    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for RhiTextureUsage {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for RhiTextureUsage {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for RhiTextureUsage {
    type Output = Self;

    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for RhiTextureUsage {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

/// Bitflag set describing shader pipeline stages.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct RhiShaderStage(u32);

impl RhiShaderStage {
    /// No shader stage bits set.
    pub const NONE: Self = Self(0);
    /// Vertex shading stage.
    pub const VERTEX: Self = Self(1 << 0);
    /// Fragment/pixel shading stage.
    pub const FRAGMENT: Self = Self(1 << 1);
    /// Compute shading stage.
    pub const COMPUTE: Self = Self(1 << 2);

    /// Bitmask of all defined [`RhiShaderStage`] flags.
    pub const ALL_BITS: u32 = Self::VERTEX.0 | Self::FRAGMENT.0 | Self::COMPUTE.0;

    /// Constructs a stage mask from raw bits without masking unknown bits.
    #[inline]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// Returns the raw `u32` bitmask.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if no stages are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if only known stage bits are set.
    #[inline]
    pub const fn is_valid(self) -> bool {
        (self.0 & !Self::ALL_BITS) == 0
    }

    /// Returns `true` if all bits in `other` are present in `self`.
    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for RhiShaderStage {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Shader source or compiled bytecode encoding format.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiShaderFormat {
    /// WebGPU Shading Language UTF-8 source.
    Wgsl = 0,
    /// SPIR-V binary words.
    Spirv = 1,
    /// DirectX Intermediate Language bytecode.
    Dxil = 2,
    /// Metal Shading Language UTF-8 source.
    Msl = 3,
}

/// Render pass attachment load action.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiLoadOp {
    /// Preserve existing attachment contents.
    Load = 0,
    /// Clear the attachment to the specified clear value.
    Clear = 1,
    /// Previous contents are discarded and may be undefined.
    DontCare = 2,
}

/// Render pass attachment store action.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiStoreOp {
    /// Persist rendered results to the attachment.
    Store = 0,
    /// Discard rendered results after the pass finishes.
    Discard = 1,
}

/// Face culling mode for graphics pipelines.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiCullMode {
    /// Disable face culling.
    None = 0,
    /// Cull front-facing primitives.
    Front = 1,
    /// Cull back-facing primitives.
    Back = 2,
}

/// Input assembly primitive topology for graphics pipelines.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiPrimitiveTopology {
    /// Independent triangles (3 vertices per primitive).
    TriangleList = 0,
    /// Connected triangle strip.
    TriangleStrip = 1,
    /// Independent line segments (2 vertices per primitive).
    LineList = 2,
    /// Connected line strip.
    LineStrip = 3,
    /// Individual points (1 vertex per primitive).
    PointList = 4,
}

/// C-ABI descriptor for allocating a GPU buffer.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RhiBufferDesc {
    /// Buffer allocation size in bytes (must be non-zero).
    pub size_bytes: u64,
    /// Permitted buffer usage bitflags.
    pub usage: RhiBufferUsage,
    /// Explicit padding reserved for future ABI extensions; must be zero.
    pub reserved: u32,
}

impl RhiBufferDesc {
    /// Creates a new buffer descriptor with zeroed reserved padding.
    #[inline]
    pub const fn new(size_bytes: u64, usage: RhiBufferUsage) -> Self {
        Self {
            size_bytes,
            usage,
            reserved: 0,
        }
    }
}

/// C-ABI descriptor for allocating a GPU texture.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RhiTextureDesc {
    /// Texture width in texels (must be non-zero).
    pub width: u32,
    /// Texture height in texels (must be non-zero).
    pub height: u32,
    /// Depth slice count (3D) or layer count (2D array).
    pub depth_or_layers: u32,
    /// Number of mip levels (must be non-zero).
    pub mip_levels: u32,
    /// Multisample count (`1`, `2`, `4`, or `8`).
    pub sample_count: u32,
    /// Pixel or block-compressed format.
    pub format: RhiTextureFormat,
    /// Permitted texture usage bitflags.
    pub usage: RhiTextureUsage,
    /// Explicit padding reserved for future ABI extensions; must be zero.
    pub reserved: u32,
}

impl RhiTextureDesc {
    /// Creates a single-layer, single-sampled 2D texture descriptor.
    #[inline]
    pub const fn new_2d(
        width: u32,
        height: u32,
        mip_levels: u32,
        format: RhiTextureFormat,
        usage: RhiTextureUsage,
    ) -> Self {
        Self {
            width,
            height,
            depth_or_layers: 1,
            mip_levels,
            sample_count: 1,
            format,
            usage,
            reserved: 0,
        }
    }
}

/// C-ABI descriptor for creating a shader module.
///
/// The payload bytes and entry-point string are passed separately as explicit
/// `(ptr, len)` parameters in [`RhiCAbiVTable`] and as safe slices in
/// [`crate::RhiDevice::create_shader_module`], keeping this descriptor
/// pointer-free, `Send`, and `Sync`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RhiShaderDesc {
    /// Pipeline stage(s) targeted by the shader module.
    pub stage: RhiShaderStage,
    /// Encoding format of the shader payload.
    pub source_format: RhiShaderFormat,
    /// Total byte length of the shader source or bytecode payload.
    pub code_size_bytes: u64,
    /// Byte length of the UTF-8 entry-point name.
    pub entry_point_len: u32,
    /// Explicit padding reserved for future ABI extensions; must be zero.
    pub reserved: u32,
}

impl RhiShaderDesc {
    /// Creates a shader descriptor matching the provided payload and entry-point lengths.
    #[inline]
    pub const fn new(
        stage: RhiShaderStage,
        source_format: RhiShaderFormat,
        code_size_bytes: u64,
        entry_point_len: u32,
    ) -> Self {
        Self {
            stage,
            source_format,
            code_size_bytes,
            entry_point_len,
            reserved: 0,
        }
    }
}

/// C-ABI descriptor for creating a graphics or compute pipeline.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RhiPipelineDesc {
    /// Vertex shader handle for graphics pipelines (`INVALID` for compute).
    pub vertex_shader: RhiRawHandle,
    /// Optional fragment shader handle for graphics pipelines (`INVALID` if unused).
    pub fragment_shader: RhiRawHandle,
    /// Compute shader handle for compute pipelines (`INVALID` for graphics).
    pub compute_shader: RhiRawHandle,
    /// Primary color attachment format (`Unknown` for depth-only or compute).
    pub color_format: RhiTextureFormat,
    /// Depth attachment format (`Unknown` when disabled or compute).
    pub depth_format: RhiTextureFormat,
    /// Face culling mode for graphics pipelines.
    pub cull_mode: RhiCullMode,
    /// Input assembly topology for graphics pipelines.
    pub topology: RhiPrimitiveTopology,
    /// Whether depth writes are enabled (`0` = false, `1` = true).
    pub depth_write_enabled: u8,
    /// Whether depth testing is enabled (`0` = false, `1` = true).
    pub depth_test_enabled: u8,
    /// Multisample count (`1`, `2`, `4`, or `8`).
    pub sample_count: u8,
    /// Explicit padding reserved for future ABI extensions; must be zero.
    pub reserved: u8,
}

impl RhiPipelineDesc {
    /// Constructs a graphics pipeline descriptor with sensible defaults.
    #[inline]
    pub const fn graphics(
        vertex_shader: RhiRawHandle,
        fragment_shader: RhiRawHandle,
        color_format: RhiTextureFormat,
        depth_format: RhiTextureFormat,
        cull_mode: RhiCullMode,
    ) -> Self {
        let has_depth = !matches!(depth_format, RhiTextureFormat::Unknown);
        Self {
            vertex_shader,
            fragment_shader,
            compute_shader: RhiRawHandle::INVALID,
            color_format,
            depth_format,
            cull_mode,
            topology: RhiPrimitiveTopology::TriangleList,
            depth_write_enabled: if has_depth { 1 } else { 0 },
            depth_test_enabled: if has_depth { 1 } else { 0 },
            sample_count: 1,
            reserved: 0,
        }
    }

    /// Constructs a compute pipeline descriptor.
    #[inline]
    pub const fn compute(compute_shader: RhiRawHandle) -> Self {
        Self {
            vertex_shader: RhiRawHandle::INVALID,
            fragment_shader: RhiRawHandle::INVALID,
            compute_shader,
            color_format: RhiTextureFormat::Unknown,
            depth_format: RhiTextureFormat::Unknown,
            cull_mode: RhiCullMode::None,
            topology: RhiPrimitiveTopology::TriangleList,
            depth_write_enabled: 0,
            depth_test_enabled: 0,
            sample_count: 1,
            reserved: 0,
        }
    }
}

/// Hardware or backend-enforced resource limits.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RhiDeviceLimits {
    /// Maximum size of a single GPU buffer in bytes.
    pub max_buffer_size_bytes: u64,
    /// Maximum uniform buffer binding range in bytes.
    pub max_uniform_buffer_binding_size: u64,
    /// Maximum storage buffer binding range in bytes.
    pub max_storage_buffer_binding_size: u64,
    /// Maximum width or height of a 2D texture in texels.
    pub max_texture_dimension_2d: u32,
    /// Maximum width, height, or depth of a 3D texture in texels.
    pub max_texture_dimension_3d: u32,
    /// Maximum number of layers in a texture array.
    pub max_texture_array_layers: u32,
    /// Maximum compute workgroup invocations along X.
    pub max_compute_workgroup_size_x: u32,
    /// Maximum compute workgroup invocations along Y.
    pub max_compute_workgroup_size_y: u32,
    /// Maximum compute workgroup invocations along Z.
    pub max_compute_workgroup_size_z: u32,
    /// Maximum number of simultaneous bind groups per pipeline.
    pub max_bind_groups: u32,
    /// Required byte alignment for dynamic uniform buffer offsets.
    pub min_uniform_buffer_offset_alignment: u32,
    /// Required byte alignment for dynamic storage buffer offsets.
    pub min_storage_buffer_offset_alignment: u32,
    /// Explicit padding reserved for future ABI extensions; must be zero.
    pub reserved: u32,
}

impl Default for RhiDeviceLimits {
    fn default() -> Self {
        Self {
            max_buffer_size_bytes: 256 * 1024 * 1024,
            max_uniform_buffer_binding_size: 64 * 1024,
            max_storage_buffer_binding_size: 128 * 1024 * 1024,
            max_texture_dimension_2d: 8192,
            max_texture_dimension_3d: 2048,
            max_texture_array_layers: 256,
            max_compute_workgroup_size_x: 256,
            max_compute_workgroup_size_y: 256,
            max_compute_workgroup_size_z: 64,
            max_bind_groups: 4,
            min_uniform_buffer_offset_alignment: 256,
            min_storage_buffer_offset_alignment: 256,
            reserved: 0,
        }
    }
}

/// Capability advertisement returned by an [`crate::RhiDevice`].
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RhiCapabilities {
    /// Active backend kind.
    pub backend: RhiBackendKind,
    /// Whether compute pipelines and dispatches are supported (`0`/`1`).
    pub supports_compute: u8,
    /// Whether bindless descriptor tables are supported (`0`/`1`).
    pub supports_bindless: u8,
    /// Whether hardware mesh/task shaders are supported (`0`/`1`).
    pub supports_mesh_shaders: u8,
    /// Whether hardware ray tracing pipelines are supported (`0`/`1`).
    pub supports_ray_tracing: u8,
    /// Whether asynchronous compute queues are supported (`0`/`1`).
    pub supports_async_compute: u8,
    /// Whether GPU timestamp queries are supported (`0`/`1`).
    pub supports_timestamps: u8,
    /// Explicit padding reserved for future capability flags; must be zero.
    pub reserved: [u8; 6],
    /// Concrete numeric device limits.
    pub limits: RhiDeviceLimits,
}

impl RhiCapabilities {
    /// Builds default capabilities for the headless [`RhiBackendKind::Null`] backend.
    #[inline]
    pub fn null_default(limits: RhiDeviceLimits) -> Self {
        Self {
            backend: RhiBackendKind::Null,
            supports_compute: 1,
            supports_bindless: 0,
            supports_mesh_shaders: 0,
            supports_ray_tracing: 0,
            supports_async_compute: 0,
            supports_timestamps: 1,
            reserved: [0; 6],
            limits,
        }
    }
}

/// Live GPU resource counters used for leak detection and profiling.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct RhiResourceCounts {
    /// Number of live buffer allocations.
    pub buffers: u32,
    /// Number of live texture allocations.
    pub textures: u32,
    /// Number of live shader modules.
    pub shaders: u32,
    /// Number of live graphics and compute pipelines.
    pub pipelines: u32,
    /// Number of live bind groups.
    pub bind_groups: u32,
    /// Explicit padding reserved for future resource kinds; must be zero.
    pub reserved: u32,
}

impl RhiResourceCounts {
    /// Returns the sum of all tracked live resources.
    #[inline]
    pub const fn total(self) -> u64 {
        self.buffers as u64
            + self.textures as u64
            + self.shaders as u64
            + self.pipelines as u64
            + self.bind_groups as u64
    }

    /// Returns `true` when zero resources are currently live.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.total() == 0
    }
}

/// Lifetime GPU allocation and leak-tracking report exposed by RHI backends.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct RhiLeakReport {
    /// Currently live tracked GPU memory in bytes.
    pub live_bytes: u64,
    /// High-water mark of tracked GPU memory in bytes.
    pub peak_bytes: u64,
    /// Total number of successful resource allocations performed.
    pub allocations: u64,
    /// Total number of successful resource deallocations performed.
    pub deallocations: u64,
    /// Number of rejected stale-handle or double-destroy requests.
    pub invalid_handle_errors: u64,
    /// Live resource counts broken down by category.
    pub counts: RhiResourceCounts,
}

impl RhiLeakReport {
    /// Returns `true` when zero live bytes and zero live resource handles remain.
    #[inline]
    pub const fn is_clean(&self) -> bool {
        self.live_bytes == 0 && self.counts.is_empty()
    }
}

/// Function-pointer table exposing a foreign C/C++ RHI backend across the C-ABI seam.
///
/// Defining this layout requires no `unsafe` code in Rust. Calling its function
/// pointers belongs exclusively inside a future feature-gated native plugin adapter.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct RhiCAbiVTable {
    /// Must equal [`RHI_C_ABI_VERSION`].
    pub abi_version: u32,
    /// Must equal `size_of::<RhiCAbiVTable>() as u32`.
    pub struct_size: u32,
    /// Opaque backend instance pointer passed as the first argument to every hook.
    pub user_data: *mut c_void,
    /// Releases the foreign backend instance.
    pub destroy_device: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
    /// Writes backend capabilities into `out_caps`.
    pub get_capabilities: Option<
        unsafe extern "C" fn(user_data: *const c_void, out_caps: *mut RhiCapabilities) -> RhiStatus,
    >,
    /// Allocates a buffer described by `desc`.
    pub create_buffer: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const RhiBufferDesc,
            out_handle: *mut RhiRawHandle,
        ) -> RhiStatus,
    >,
    /// Destroys a previously created buffer handle.
    pub destroy_buffer:
        Option<unsafe extern "C" fn(user_data: *mut c_void, handle: RhiRawHandle) -> RhiStatus>,
    /// Copies `data_len` bytes from `data_ptr` into `handle` at `offset_bytes`.
    pub write_buffer: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            handle: RhiRawHandle,
            offset_bytes: u64,
            data_ptr: *const u8,
            data_len: u64,
        ) -> RhiStatus,
    >,
    /// Allocates a texture described by `desc`.
    pub create_texture: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const RhiTextureDesc,
            out_handle: *mut RhiRawHandle,
        ) -> RhiStatus,
    >,
    /// Destroys a previously created texture handle.
    pub destroy_texture:
        Option<unsafe extern "C" fn(user_data: *mut c_void, handle: RhiRawHandle) -> RhiStatus>,
    /// Compiles/registers a shader module from explicit payload and entry-point pointers.
    pub create_shader_module: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const RhiShaderDesc,
            code_ptr: *const u8,
            entry_ptr: *const u8,
            out_handle: *mut RhiRawHandle,
        ) -> RhiStatus,
    >,
    /// Destroys a previously created shader module handle.
    pub destroy_shader_module:
        Option<unsafe extern "C" fn(user_data: *mut c_void, handle: RhiRawHandle) -> RhiStatus>,
    /// Creates a graphics/render pipeline.
    pub create_render_pipeline: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const RhiPipelineDesc,
            out_handle: *mut RhiRawHandle,
        ) -> RhiStatus,
    >,
    /// Creates a compute pipeline.
    pub create_compute_pipeline: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const RhiPipelineDesc,
            out_handle: *mut RhiRawHandle,
        ) -> RhiStatus,
    >,
    /// Destroys a previously created pipeline handle.
    pub destroy_pipeline:
        Option<unsafe extern "C" fn(user_data: *mut c_void, handle: RhiRawHandle) -> RhiStatus>,
    /// Returns the backend's currently tracked GPU memory usage in bytes.
    pub tracked_memory_bytes: Option<unsafe extern "C" fn(user_data: *const c_void) -> u64>,
    /// Writes live resource counts into `out_counts`.
    pub live_resource_counts: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            out_counts: *mut RhiResourceCounts,
        ) -> RhiStatus,
    >,
}

impl RhiCAbiVTable {
    /// Returns an unpopulated vtable initialized with the current ABI version and size.
    pub const fn empty() -> Self {
        Self {
            abi_version: RHI_C_ABI_VERSION,
            struct_size: size_of::<Self>() as u32,
            user_data: core::ptr::null_mut(),
            destroy_device: None,
            get_capabilities: None,
            create_buffer: None,
            destroy_buffer: None,
            write_buffer: None,
            create_texture: None,
            destroy_texture: None,
            create_shader_module: None,
            destroy_shader_module: None,
            create_render_pipeline: None,
            create_compute_pipeline: None,
            destroy_pipeline: None,
            tracked_memory_bytes: None,
            live_resource_counts: None,
        }
    }

    /// Validates that the vtable header matches this crate's ABI version and struct size.
    #[inline]
    pub const fn is_header_valid(&self) -> bool {
        self.abi_version == RHI_C_ABI_VERSION && self.struct_size as usize == size_of::<Self>()
    }

    /// Returns `true` when the header matches this crate's ABI and all 14 function slots are set.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.is_header_valid()
            && self.destroy_device.is_some()
            && self.get_capabilities.is_some()
            && self.create_buffer.is_some()
            && self.destroy_buffer.is_some()
            && self.write_buffer.is_some()
            && self.create_texture.is_some()
            && self.destroy_texture.is_some()
            && self.create_shader_module.is_some()
            && self.destroy_shader_module.is_some()
            && self.create_render_pipeline.is_some()
            && self.create_compute_pipeline.is_some()
            && self.destroy_pipeline.is_some()
            && self.tracked_memory_bytes.is_some()
            && self.live_resource_counts.is_some()
    }

    /// Validates header version, struct size, and presence of every required callback slot.
    pub fn validate(&self) -> EngineResult<()> {
        if self.abi_version != RHI_C_ABI_VERSION {
            return Err(EngineError::InvalidArgument(format!(
                "RHI C-ABI version mismatch: expected {RHI_C_ABI_VERSION}, got {}",
                self.abi_version
            )));
        }
        if self.struct_size as usize != size_of::<Self>() {
            return Err(EngineError::InvalidArgument(format!(
                "RHI C-ABI struct size mismatch: expected {}, got {}",
                size_of::<Self>(),
                self.struct_size
            )));
        }
        let checks: [(&str, bool); 14] = [
            ("destroy_device", self.destroy_device.is_some()),
            ("get_capabilities", self.get_capabilities.is_some()),
            ("create_buffer", self.create_buffer.is_some()),
            ("destroy_buffer", self.destroy_buffer.is_some()),
            ("write_buffer", self.write_buffer.is_some()),
            ("create_texture", self.create_texture.is_some()),
            ("destroy_texture", self.destroy_texture.is_some()),
            ("create_shader_module", self.create_shader_module.is_some()),
            (
                "destroy_shader_module",
                self.destroy_shader_module.is_some(),
            ),
            (
                "create_render_pipeline",
                self.create_render_pipeline.is_some(),
            ),
            (
                "create_compute_pipeline",
                self.create_compute_pipeline.is_some(),
            ),
            ("destroy_pipeline", self.destroy_pipeline.is_some()),
            ("tracked_memory_bytes", self.tracked_memory_bytes.is_some()),
            ("live_resource_counts", self.live_resource_counts.is_some()),
        ];
        for (name, present) in checks {
            if !present {
                return Err(EngineError::InvalidArgument(format!(
                    "RHI C-ABI vtable missing required slot '{name}'"
                )));
            }
        }
        Ok(())
    }
}
