//! Core backend-agnostic [`RhiDevice`] trait and [`RhiCommand`] recording IR.

use pp_base::EngineResult;

use crate::abi::{
    RhiBufferDesc, RhiCapabilities, RhiLoadOp, RhiPipelineDesc, RhiResourceCounts, RhiShaderDesc,
    RhiStoreOp, RhiTextureDesc,
};
use crate::handles::{BufferHandle, PipelineHandle, ShaderHandle, TextureHandle};

/// RGBA floating-point clear color for render pass color attachments.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RhiClearColor {
    /// Red channel.
    pub r: f32,
    /// Green channel.
    pub g: f32,
    /// Blue channel.
    pub b: f32,
    /// Alpha channel.
    pub a: f32,
}

impl RhiClearColor {
    /// Solid opaque black `(0.0, 0.0, 0.0, 1.0)`.
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    /// Creates a new clear color.
    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
}

impl Default for RhiClearColor {
    #[inline]
    fn default() -> Self {
        Self::BLACK
    }
}

/// Element width for bound index buffers.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiIndexFormat {
    /// 16-bit unsigned integer indices.
    Uint16 = 0,
    /// 32-bit unsigned integer indices.
    Uint32 = 1,
}

/// Coarse-grained pipeline synchronization barrier kind.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RhiBarrierKind {
    /// Synchronizes buffer writes before subsequent shader or copy reads.
    BufferWriteToRead = 0,
    /// Synchronizes texture writes/renders before shader sampling.
    TextureWriteToSampled = 1,
    /// Synchronizes compute shader writes before graphics stages consume them.
    ComputeToGraphics = 2,
    /// Conservative full pipeline memory and execution barrier.
    FullPipeline = 3,
}

/// Color attachment configuration for a render pass.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RhiColorAttachment {
    /// Target texture rendered into by the pass.
    pub target: TextureHandle,
    /// Load operation performed at the start of the pass.
    pub load_op: RhiLoadOp,
    /// Store operation performed at the end of the pass.
    pub store_op: RhiStoreOp,
    /// Clear value used when `load_op` is [`RhiLoadOp::Clear`].
    pub clear_color: RhiClearColor,
}

/// Depth attachment configuration for a render pass.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RhiDepthAttachment {
    /// Target depth texture used by the pass.
    pub target: TextureHandle,
    /// Load operation performed at the start of the pass.
    pub load_op: RhiLoadOp,
    /// Store operation performed at the end of the pass.
    pub store_op: RhiStoreOp,
    /// Clear depth value used when `load_op` is [`RhiLoadOp::Clear`].
    pub clear_depth: f32,
}

/// Description of a render pass beginning in a command stream.
#[derive(Clone, Debug, PartialEq)]
pub struct RhiRenderPassDesc {
    /// Color render targets bound during the pass.
    pub color_attachments: Vec<RhiColorAttachment>,
    /// Optional depth (or depth-stencil) render target.
    pub depth_attachment: Option<RhiDepthAttachment>,
}

/// Backend-independent GPU command recorded for submission to [`RhiDevice::submit_commands`].
#[derive(Clone, Debug, PartialEq)]
pub enum RhiCommand {
    /// Begins a graphics render pass targeting the specified attachments.
    BeginRenderPass(RhiRenderPassDesc),
    /// Binds a graphics or compute pipeline matching the active pass.
    SetPipeline(PipelineHandle),
    /// Binds a vertex buffer to an input slot at a byte offset.
    SetVertexBuffer {
        /// Vertex input binding slot.
        slot: u32,
        /// Live buffer created with [`crate::RhiBufferUsage::VERTEX`].
        buffer: BufferHandle,
        /// Byte offset from the start of the buffer.
        offset_bytes: u64,
    },
    /// Binds an index buffer at a byte offset with the given element width.
    SetIndexBuffer {
        /// Live buffer created with [`crate::RhiBufferUsage::INDEX`].
        buffer: BufferHandle,
        /// Byte offset from the start of the buffer.
        offset_bytes: u64,
        /// Width of each index element.
        format: RhiIndexFormat,
    },
    /// Issues a non-indexed instanced draw call inside a render pass.
    Draw {
        /// Number of vertices per instance.
        vertex_count: u32,
        /// Number of instances to draw.
        instance_count: u32,
        /// Index of the first vertex.
        first_vertex: u32,
        /// Index of the first instance.
        first_instance: u32,
    },
    /// Issues an indexed instanced draw call inside a render pass.
    DrawIndexed {
        /// Number of indices per instance.
        index_count: u32,
        /// Number of instances to draw.
        instance_count: u32,
        /// Offset into the bound index buffer (in elements).
        first_index: u32,
        /// Signed offset added to each fetched vertex index.
        base_vertex: i32,
        /// Index of the first instance.
        first_instance: u32,
    },
    /// Begins a compute pass.
    BeginComputePass,
    /// Dispatches compute workgroups inside a compute pass.
    Dispatch {
        /// Workgroup count along X.
        group_count_x: u32,
        /// Workgroup count along Y.
        group_count_y: u32,
        /// Workgroup count along Z.
        group_count_z: u32,
    },
    /// Ends the currently active render or compute pass.
    EndPass,
    /// Inserts a pipeline synchronization barrier.
    Barrier(RhiBarrierKind),
    /// Copies a byte range between two buffers outside any active pass.
    CopyBufferToBuffer {
        /// Source buffer created with [`crate::RhiBufferUsage::COPY_SRC`].
        src: BufferHandle,
        /// Byte offset in `src`.
        src_offset: u64,
        /// Destination buffer created with [`crate::RhiBufferUsage::COPY_DST`].
        dst: BufferHandle,
        /// Byte offset in `dst`.
        dst_offset: u64,
        /// Number of bytes to copy.
        size_bytes: u64,
    },
}

/// Primary swappable GPU device interface for PlayPilot.
///
/// Implementations must never expose backend-specific types through this trait.
pub trait RhiDevice {
    /// Returns static capability flags and hardware limits for this device.
    fn capabilities(&self) -> RhiCapabilities;

    /// Allocates a GPU buffer and returns its strongly-typed handle.
    fn create_buffer(&mut self, desc: &RhiBufferDesc) -> EngineResult<BufferHandle>;

    /// Destroys a GPU buffer and releases its tracked memory.
    fn destroy_buffer(&mut self, handle: BufferHandle) -> EngineResult<()>;

    /// Writes `data` into `handle` beginning at `offset_bytes`.
    fn write_buffer(
        &mut self,
        handle: BufferHandle,
        offset_bytes: u64,
        data: &[u8],
    ) -> EngineResult<()>;

    /// Allocates a GPU texture and returns its strongly-typed handle.
    fn create_texture(&mut self, desc: &RhiTextureDesc) -> EngineResult<TextureHandle>;

    /// Destroys a GPU texture and releases its tracked memory.
    fn destroy_texture(&mut self, handle: TextureHandle) -> EngineResult<()>;

    /// Registers or compiles a shader module from raw source or bytecode bytes.
    fn create_shader_module(
        &mut self,
        desc: &RhiShaderDesc,
        code: &[u8],
        entry_point: &str,
    ) -> EngineResult<ShaderHandle>;

    /// Destroys a shader module.
    fn destroy_shader_module(&mut self, handle: ShaderHandle) -> EngineResult<()>;

    /// Creates a graphics/render pipeline from `desc`.
    fn create_render_pipeline(&mut self, desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle>;

    /// Creates a compute pipeline from `desc`.
    fn create_compute_pipeline(&mut self, desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle>;

    /// Destroys a graphics or compute pipeline.
    fn destroy_pipeline(&mut self, handle: PipelineHandle) -> EngineResult<()>;

    /// Validates and submits a batch of recorded [`RhiCommand`] entries.
    fn submit_commands(&mut self, commands: &[RhiCommand]) -> EngineResult<()>;

    /// Returns the total tracked GPU allocation bytes currently live.
    fn tracked_memory_bytes(&self) -> u64;

    /// Returns exact counts of all currently live GPU resources.
    fn live_resource_counts(&self) -> RhiResourceCounts;
}
