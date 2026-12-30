//! Hardware GPU [`RhiDevice`] implementation backed by `wgpu`.
//!
//! This module is compiled exclusively behind the `wgpu-backend` or `webgpu`
//! Cargo feature so no `wgpu` types ever leak into the core `pp-rhi` trait or
//! default ABI.

use core::marker::PhantomData;
use std::sync::Arc;

use pp_base::{EngineError, EngineResult, Handle, SlotMap};

#[cfg(all(not(target_arch = "wasm32"), feature = "wgpu-backend"))]
use crate::abi::RhiDeviceLimits;
use crate::abi::{
    RhiBackendKind, RhiBufferDesc, RhiBufferUsage, RhiCapabilities, RhiCullMode, RhiLeakReport,
    RhiPipelineDesc, RhiPrimitiveTopology, RhiResourceCounts, RhiShaderDesc, RhiShaderFormat,
    RhiShaderStage, RhiTextureDesc, RhiTextureFormat, RhiTextureUsage,
};
use crate::device::{RhiCommand, RhiDevice, RhiIndexFormat, RhiRenderPassDesc};
use crate::handles::{
    BufferHandle, BufferMarker, PipelineHandle, PipelineMarker, ShaderHandle, ShaderMarker,
    TextureHandle, TextureMarker, from_raw_handle,
};

struct BufferRecord {
    buffer: wgpu::Buffer,
    desc: RhiBufferDesc,
}

struct TextureRecord {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    desc: RhiTextureDesc,
    estimated_bytes: u64,
}

struct ShaderRecord {
    module: wgpu::ShaderModule,
    stage: RhiShaderStage,
    entry_point: String,
}

enum PipelineRecord {
    Render(wgpu::RenderPipeline),
    Compute(wgpu::ComputePipeline),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ActivePass {
    None,
    Render { has_pipeline: bool },
    Compute { has_pipeline: bool },
}

/// Thin typed wrapper around [`SlotMap<R>`] keyed by public [`Handle<M>`] markers.
struct ResourceTable<M, R> {
    inner: SlotMap<R>,
    _marker: PhantomData<fn() -> M>,
}

impl<M, R> ResourceTable<M, R> {
    #[cfg(all(not(target_arch = "wasm32"), feature = "wgpu-backend"))]
    const fn new() -> Self {
        Self {
            inner: SlotMap::new(),
            _marker: PhantomData,
        }
    }

    fn insert(&mut self, value: R) -> EngineResult<Handle<M>> {
        let raw = self.inner.insert(value)?;
        Ok(Handle::new(raw.index(), raw.generation()))
    }

    fn get(&self, handle: Handle<M>) -> Option<&R> {
        self.inner
            .get(Handle::new(handle.index(), handle.generation()))
    }

    fn remove(&mut self, handle: Handle<M>) -> Option<R> {
        self.inner
            .remove(Handle::new(handle.index(), handle.generation()))
    }

    const fn len(&self) -> usize {
        self.inner.len()
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct ValidationScope(wgpu::ErrorScopeGuard);

#[cfg(target_arch = "wasm32")]
struct ValidationScope;

fn push_validation_scope(device: &wgpu::Device) -> ValidationScope {
    #[cfg(not(target_arch = "wasm32"))]
    {
        ValidationScope(device.push_error_scope(wgpu::ErrorFilter::Validation))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = device;
        ValidationScope
    }
}

fn pop_validation_scope(scope: ValidationScope) -> Option<wgpu::Error> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        pollster::block_on(scope.0.pop())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = scope;
        None
    }
}

/// Live `wgpu` implementation of [`RhiDevice`].
pub struct WgpuRhiBackend {
    _instance: Arc<wgpu::Instance>,
    _adapter: Arc<wgpu::Adapter>,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    adapter_name: String,
    backend_kind: RhiBackendKind,
    capabilities: RhiCapabilities,
    buffers: ResourceTable<BufferMarker, BufferRecord>,
    textures: ResourceTable<TextureMarker, TextureRecord>,
    shaders: ResourceTable<ShaderMarker, ShaderRecord>,
    pipelines: ResourceTable<PipelineMarker, PipelineRecord>,
    tracked_memory_bytes: u64,
    peak_memory_bytes: u64,
    allocations: u64,
    deallocations: u64,
    invalid_handle_errors: u64,
}

impl WgpuRhiBackend {
    /// Initializes a headless `wgpu` device with no window surface.
    ///
    /// Requests a high-performance hardware adapter first, then falls back to
    /// the default adapter and finally to a software/fallback adapter.
    #[cfg(all(not(target_arch = "wasm32"), feature = "wgpu-backend"))]
    pub fn new_headless() -> EngineResult<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());

        let adapter = request_headless_adapter(&instance)?;
        let info = adapter.get_info();
        let adapter_name = info.name;
        let backend_kind = map_backend_kind(info.backend);

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("pp-rhi-headless"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::default(),
        }))
        .map_err(|err| EngineError::Internal(format!("failed to create wgpu device: {err}")))?;

        let device_limits = device.limits();
        let capabilities = RhiCapabilities {
            backend: backend_kind,
            supports_compute: 1,
            supports_bindless: 0,
            supports_mesh_shaders: 0,
            supports_ray_tracing: 0,
            supports_async_compute: 0,
            supports_timestamps: u8::from(
                adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY),
            ),
            reserved: [0; 6],
            limits: RhiDeviceLimits {
                max_buffer_size_bytes: device_limits.max_buffer_size,
                max_uniform_buffer_binding_size: device_limits.max_uniform_buffer_binding_size,
                max_storage_buffer_binding_size: device_limits.max_storage_buffer_binding_size,
                max_texture_dimension_2d: device_limits.max_texture_dimension_2d,
                max_texture_dimension_3d: device_limits.max_texture_dimension_3d,
                max_texture_array_layers: device_limits.max_texture_array_layers,
                max_compute_workgroup_size_x: device_limits.max_compute_workgroup_size_x,
                max_compute_workgroup_size_y: device_limits.max_compute_workgroup_size_y,
                max_compute_workgroup_size_z: device_limits.max_compute_workgroup_size_z,
                max_bind_groups: device_limits.max_bind_groups,
                min_uniform_buffer_offset_alignment: device_limits
                    .min_uniform_buffer_offset_alignment,
                min_storage_buffer_offset_alignment: device_limits
                    .min_storage_buffer_offset_alignment,
                reserved: 0,
            },
        };

        Ok(Self {
            _instance: Arc::new(instance),
            _adapter: Arc::new(adapter),
            device: Arc::new(device),
            queue: Arc::new(queue),
            adapter_name,
            backend_kind,
            capabilities,
            buffers: ResourceTable::new(),
            textures: ResourceTable::new(),
            shaders: ResourceTable::new(),
            pipelines: ResourceTable::new(),
            tracked_memory_bytes: 0,
            peak_memory_bytes: 0,
            allocations: 0,
            deallocations: 0,
            invalid_handle_errors: 0,
        })
    }

    /// Returns the human-readable name of the active GPU adapter.
    #[inline]
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Returns the mapped [`RhiBackendKind`] corresponding to the active `wgpu::Backend`.
    #[inline]
    pub const fn backend_kind(&self) -> RhiBackendKind {
        self.backend_kind
    }

    /// Returns a lifetime allocation and leak-tracking snapshot for this backend.
    pub fn leak_report(&self) -> RhiLeakReport {
        RhiLeakReport {
            live_bytes: self.tracked_memory_bytes,
            peak_bytes: self.peak_memory_bytes,
            allocations: self.allocations,
            deallocations: self.deallocations,
            invalid_handle_errors: self.invalid_handle_errors,
            counts: self.live_resource_counts(),
        }
    }

    /// Verifies that zero live GPU resources and zero tracked bytes remain.
    pub fn assert_no_leaks(&self) -> EngineResult<()> {
        let report = self.leak_report();
        if !report.is_clean() {
            return Err(EngineError::Internal(format!(
                "wgpu RHI resource leak detected: {} bytes, buffers={}, textures={}, shaders={}, pipelines={}, bind_groups={}",
                report.live_bytes,
                report.counts.buffers,
                report.counts.textures,
                report.counts.shaders,
                report.counts.pipelines,
                report.counts.bind_groups,
            )));
        }
        Ok(())
    }

    fn record_invalid_handle(&mut self, msg: &'static str) -> EngineError {
        self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
        EngineError::NotFound(msg.to_owned())
    }

    fn add_memory(&mut self, bytes: u64) -> EngineResult<()> {
        self.tracked_memory_bytes = self
            .tracked_memory_bytes
            .checked_add(bytes)
            .ok_or_else(|| EngineError::OutOfCapacity("tracked GPU memory overflow".into()))?;
        if self.tracked_memory_bytes > self.peak_memory_bytes {
            self.peak_memory_bytes = self.tracked_memory_bytes;
        }
        Ok(())
    }

    fn sub_memory(&mut self, bytes: u64) -> EngineResult<()> {
        self.tracked_memory_bytes = self
            .tracked_memory_bytes
            .checked_sub(bytes)
            .ok_or_else(|| EngineError::Internal("tracked GPU memory underflow".into()))?;
        Ok(())
    }

    fn validate_render_pass(&self, pass: &RhiRenderPassDesc) -> EngineResult<()> {
        if pass.color_attachments.is_empty() && pass.depth_attachment.is_none() {
            return Err(EngineError::InvalidArgument(
                "render pass requires at least one color or depth attachment".into(),
            ));
        }
        for color in &pass.color_attachments {
            let tex = self.textures.get(color.target).ok_or_else(|| {
                EngineError::NotFound("render pass color attachment handle is invalid".into())
            })?;
            if !tex.desc.usage.contains(RhiTextureUsage::RENDER_ATTACHMENT) {
                return Err(EngineError::InvalidArgument(
                    "color attachment texture missing RENDER_ATTACHMENT usage".into(),
                ));
            }
            if tex.desc.format.is_depth() {
                return Err(EngineError::InvalidArgument(
                    "depth texture cannot be bound as a color attachment".into(),
                ));
            }
        }
        if let Some(depth) = &pass.depth_attachment {
            let tex = self.textures.get(depth.target).ok_or_else(|| {
                EngineError::NotFound("render pass depth attachment handle is invalid".into())
            })?;
            if !tex.desc.usage.contains(RhiTextureUsage::RENDER_ATTACHMENT) {
                return Err(EngineError::InvalidArgument(
                    "depth attachment texture missing RENDER_ATTACHMENT usage".into(),
                ));
            }
            if !tex.desc.format.is_depth() {
                return Err(EngineError::InvalidArgument(
                    "non-depth texture cannot be bound as a depth attachment".into(),
                ));
            }
        }
        Ok(())
    }

    fn validate_copy_buffer_to_buffer(
        &self,
        src: BufferHandle,
        src_offset: u64,
        dst: BufferHandle,
        dst_offset: u64,
        size_bytes: u64,
    ) -> EngineResult<()> {
        let src_rec = self
            .buffers
            .get(src)
            .ok_or_else(|| EngineError::NotFound("copy source buffer handle is invalid".into()))?;
        let dst_rec = self.buffers.get(dst).ok_or_else(|| {
            EngineError::NotFound("copy destination buffer handle is invalid".into())
        })?;
        if !src_rec.desc.usage.contains(RhiBufferUsage::COPY_SRC) {
            return Err(EngineError::InvalidArgument(
                "copy source buffer missing COPY_SRC usage".into(),
            ));
        }
        if !dst_rec.desc.usage.contains(RhiBufferUsage::COPY_DST) {
            return Err(EngineError::InvalidArgument(
                "copy destination buffer missing COPY_DST usage".into(),
            ));
        }
        let src_end = src_offset
            .checked_add(size_bytes)
            .ok_or_else(|| EngineError::InvalidArgument("copy source range overflow".into()))?;
        let dst_end = dst_offset.checked_add(size_bytes).ok_or_else(|| {
            EngineError::InvalidArgument("copy destination range overflow".into())
        })?;
        if src_end > src_rec.desc.size_bytes {
            return Err(EngineError::InvalidArgument(
                "copy source range exceeds buffer size".into(),
            ));
        }
        if dst_end > dst_rec.desc.size_bytes {
            return Err(EngineError::InvalidArgument(
                "copy destination range exceeds buffer size".into(),
            ));
        }
        if src == dst && src_offset < dst_end && dst_offset < src_end {
            return Err(EngineError::InvalidArgument(
                "overlapping self-copy ranges are forbidden".into(),
            ));
        }
        Ok(())
    }

    fn validate_commands(&self, commands: &[RhiCommand]) -> EngineResult<()> {
        let mut active_pass = ActivePass::None;
        for cmd in commands {
            match cmd {
                RhiCommand::BeginRenderPass(desc) => {
                    if !matches!(active_pass, ActivePass::None) {
                        return Err(EngineError::InvalidArgument(
                            "cannot begin render pass while another pass is active".into(),
                        ));
                    }
                    self.validate_render_pass(desc)?;
                    active_pass = ActivePass::Render {
                        has_pipeline: false,
                    };
                }
                RhiCommand::BeginComputePass => {
                    if !matches!(active_pass, ActivePass::None) {
                        return Err(EngineError::InvalidArgument(
                            "cannot begin compute pass while another pass is active".into(),
                        ));
                    }
                    active_pass = ActivePass::Compute {
                        has_pipeline: false,
                    };
                }
                RhiCommand::EndPass => {
                    if matches!(active_pass, ActivePass::None) {
                        return Err(EngineError::InvalidArgument(
                            "EndPass issued with no active pass".into(),
                        ));
                    }
                    active_pass = ActivePass::None;
                }
                RhiCommand::SetPipeline(handle) => {
                    let pipe = self.pipelines.get(*handle).ok_or_else(|| {
                        EngineError::NotFound("pipeline handle is invalid or destroyed".into())
                    })?;
                    match (active_pass, pipe) {
                        (ActivePass::Render { .. }, PipelineRecord::Render(_)) => {
                            active_pass = ActivePass::Render { has_pipeline: true };
                        }
                        (ActivePass::Render { .. }, PipelineRecord::Compute(_)) => {
                            return Err(EngineError::InvalidArgument(
                                "compute pipeline cannot be bound inside a render pass".into(),
                            ));
                        }
                        (ActivePass::Compute { .. }, PipelineRecord::Compute(_)) => {
                            active_pass = ActivePass::Compute { has_pipeline: true };
                        }
                        (ActivePass::Compute { .. }, PipelineRecord::Render(_)) => {
                            return Err(EngineError::InvalidArgument(
                                "graphics pipeline cannot be bound inside a compute pass".into(),
                            ));
                        }
                        (ActivePass::None, _) => {
                            return Err(EngineError::InvalidArgument(
                                "SetPipeline requires an active render or compute pass".into(),
                            ));
                        }
                    }
                }
                RhiCommand::SetVertexBuffer {
                    buffer,
                    offset_bytes,
                    ..
                } => {
                    if !matches!(active_pass, ActivePass::Render { .. }) {
                        return Err(EngineError::InvalidArgument(
                            "SetVertexBuffer requires an active render pass".into(),
                        ));
                    }
                    let rec = self.buffers.get(*buffer).ok_or_else(|| {
                        EngineError::NotFound("vertex buffer handle is invalid or destroyed".into())
                    })?;
                    if !rec.desc.usage.contains(RhiBufferUsage::VERTEX) {
                        return Err(EngineError::InvalidArgument(
                            "buffer bound as vertex stream missing VERTEX usage".into(),
                        ));
                    }
                    if *offset_bytes > rec.desc.size_bytes {
                        return Err(EngineError::InvalidArgument(
                            "vertex buffer offset exceeds buffer size".into(),
                        ));
                    }
                }
                RhiCommand::SetIndexBuffer {
                    buffer,
                    offset_bytes,
                    ..
                } => {
                    if !matches!(active_pass, ActivePass::Render { .. }) {
                        return Err(EngineError::InvalidArgument(
                            "SetIndexBuffer requires an active render pass".into(),
                        ));
                    }
                    let rec = self.buffers.get(*buffer).ok_or_else(|| {
                        EngineError::NotFound("index buffer handle is invalid or destroyed".into())
                    })?;
                    if !rec.desc.usage.contains(RhiBufferUsage::INDEX) {
                        return Err(EngineError::InvalidArgument(
                            "buffer bound as index stream missing INDEX usage".into(),
                        ));
                    }
                    if *offset_bytes > rec.desc.size_bytes {
                        return Err(EngineError::InvalidArgument(
                            "index buffer offset exceeds buffer size".into(),
                        ));
                    }
                }
                RhiCommand::Draw { .. } | RhiCommand::DrawIndexed { .. } => {
                    if !matches!(active_pass, ActivePass::Render { has_pipeline: true }) {
                        return Err(EngineError::InvalidArgument(
                            "draw command requires an active render pass with a bound pipeline"
                                .into(),
                        ));
                    }
                }
                RhiCommand::Dispatch {
                    group_count_x,
                    group_count_y,
                    group_count_z,
                } => {
                    if !matches!(active_pass, ActivePass::Compute { has_pipeline: true }) {
                        return Err(EngineError::InvalidArgument(
                            "dispatch requires an active compute pass with a bound pipeline".into(),
                        ));
                    }
                    if *group_count_x == 0 || *group_count_y == 0 || *group_count_z == 0 {
                        return Err(EngineError::InvalidArgument(
                            "dispatch workgroup counts must all be non-zero".into(),
                        ));
                    }
                }
                RhiCommand::Barrier(_) => {}
                RhiCommand::CopyBufferToBuffer {
                    src,
                    src_offset,
                    dst,
                    dst_offset,
                    size_bytes,
                } => {
                    if !matches!(active_pass, ActivePass::None) {
                        return Err(EngineError::InvalidArgument(
                            "CopyBufferToBuffer cannot execute inside an active pass".into(),
                        ));
                    }
                    self.validate_copy_buffer_to_buffer(
                        *src,
                        *src_offset,
                        *dst,
                        *dst_offset,
                        *size_bytes,
                    )?;
                }
            }
        }
        if !matches!(active_pass, ActivePass::None) {
            return Err(EngineError::InvalidArgument(
                "command submission ended with an unclosed pass".into(),
            ));
        }
        Ok(())
    }

    fn record_render_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pass_desc: &RhiRenderPassDesc,
        commands: &[RhiCommand],
    ) -> EngineResult<()> {
        let mut color_attachments: Vec<Option<wgpu::RenderPassColorAttachment<'_>>> =
            Vec::with_capacity(pass_desc.color_attachments.len());
        for color in &pass_desc.color_attachments {
            let tex = self.textures.get(color.target).ok_or_else(|| {
                EngineError::NotFound("render pass color attachment handle is invalid".into())
            })?;
            let load = match color.load_op {
                crate::abi::RhiLoadOp::Load => wgpu::LoadOp::Load,
                crate::abi::RhiLoadOp::Clear => wgpu::LoadOp::Clear(wgpu::Color {
                    r: f64::from(color.clear_color.r),
                    g: f64::from(color.clear_color.g),
                    b: f64::from(color.clear_color.b),
                    a: f64::from(color.clear_color.a),
                }),
                crate::abi::RhiLoadOp::DontCare => wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            };
            let store = map_store_op(color.store_op);
            color_attachments.push(Some(wgpu::RenderPassColorAttachment {
                view: &tex.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load, store },
            }));
        }

        let depth_attachment = match &pass_desc.depth_attachment {
            Some(depth) => {
                let tex = self.textures.get(depth.target).ok_or_else(|| {
                    EngineError::NotFound("render pass depth attachment handle is invalid".into())
                })?;
                let load = match depth.load_op {
                    crate::abi::RhiLoadOp::Load => wgpu::LoadOp::Load,
                    crate::abi::RhiLoadOp::Clear => wgpu::LoadOp::Clear(depth.clear_depth),
                    crate::abi::RhiLoadOp::DontCare => wgpu::LoadOp::Clear(1.0),
                };
                let store = map_store_op(depth.store_op);
                Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &tex.view,
                    depth_ops: Some(wgpu::Operations { load, store }),
                    stencil_ops: None,
                })
            }
            None => None,
        };

        let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("pp-rhi-render-pass"),
            color_attachments: &color_attachments,
            depth_stencil_attachment: depth_attachment,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        for cmd in commands {
            match cmd {
                RhiCommand::SetPipeline(handle) => {
                    if let Some(PipelineRecord::Render(pipeline)) = self.pipelines.get(*handle) {
                        render_pass.set_pipeline(pipeline);
                    }
                }
                RhiCommand::SetVertexBuffer {
                    slot,
                    buffer,
                    offset_bytes,
                } => {
                    if let Some(rec) = self.buffers.get(*buffer) {
                        render_pass.set_vertex_buffer(*slot, rec.buffer.slice(*offset_bytes..));
                    }
                }
                RhiCommand::SetIndexBuffer {
                    buffer,
                    offset_bytes,
                    format,
                } => {
                    if let Some(rec) = self.buffers.get(*buffer) {
                        let index_format = match format {
                            RhiIndexFormat::Uint16 => wgpu::IndexFormat::Uint16,
                            RhiIndexFormat::Uint32 => wgpu::IndexFormat::Uint32,
                        };
                        render_pass
                            .set_index_buffer(rec.buffer.slice(*offset_bytes..), index_format);
                    }
                }
                RhiCommand::Draw {
                    vertex_count,
                    instance_count,
                    first_vertex,
                    first_instance,
                } => {
                    render_pass.draw(
                        *first_vertex..first_vertex.saturating_add(*vertex_count),
                        *first_instance..first_instance.saturating_add(*instance_count),
                    );
                }
                RhiCommand::DrawIndexed {
                    index_count,
                    instance_count,
                    first_index,
                    base_vertex,
                    first_instance,
                } => {
                    render_pass.draw_indexed(
                        *first_index..first_index.saturating_add(*index_count),
                        *base_vertex,
                        *first_instance..first_instance.saturating_add(*instance_count),
                    );
                }
                RhiCommand::Barrier(_) => {}
                _ => {
                    return Err(EngineError::Internal(
                        "unexpected command inside validated render pass".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn record_compute_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        commands: &[RhiCommand],
    ) -> EngineResult<()> {
        let mut compute_pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("pp-rhi-compute-pass"),
            timestamp_writes: None,
        });

        for cmd in commands {
            match cmd {
                RhiCommand::SetPipeline(handle) => {
                    if let Some(PipelineRecord::Compute(pipeline)) = self.pipelines.get(*handle) {
                        compute_pass.set_pipeline(pipeline);
                    }
                }
                RhiCommand::Dispatch {
                    group_count_x,
                    group_count_y,
                    group_count_z,
                } => {
                    compute_pass.dispatch_workgroups(
                        *group_count_x,
                        *group_count_y,
                        *group_count_z,
                    );
                }
                RhiCommand::Barrier(_) => {}
                _ => {
                    return Err(EngineError::Internal(
                        "unexpected command inside validated compute pass".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn record_commands(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        commands: &[RhiCommand],
    ) -> EngineResult<()> {
        let mut idx = 0usize;
        while idx < commands.len() {
            let cmd = commands
                .get(idx)
                .ok_or_else(|| EngineError::Internal("command cursor out of bounds".into()))?;
            match cmd {
                RhiCommand::BeginRenderPass(pass_desc) => {
                    let start = idx + 1;
                    let mut end = start;
                    while let Some(inner) = commands.get(end) {
                        if matches!(inner, RhiCommand::EndPass) {
                            break;
                        }
                        end += 1;
                    }
                    let body = commands.get(start..end).ok_or_else(|| {
                        EngineError::Internal("render pass slice out of bounds".into())
                    })?;
                    self.record_render_pass(encoder, pass_desc, body)?;
                    idx = end + 1;
                }
                RhiCommand::BeginComputePass => {
                    let start = idx + 1;
                    let mut end = start;
                    while let Some(inner) = commands.get(end) {
                        if matches!(inner, RhiCommand::EndPass) {
                            break;
                        }
                        end += 1;
                    }
                    let body = commands.get(start..end).ok_or_else(|| {
                        EngineError::Internal("compute pass slice out of bounds".into())
                    })?;
                    self.record_compute_pass(encoder, body)?;
                    idx = end + 1;
                }
                RhiCommand::CopyBufferToBuffer {
                    src,
                    src_offset,
                    dst,
                    dst_offset,
                    size_bytes,
                } => {
                    if *size_bytes > 0 {
                        let src_rec = self.buffers.get(*src).ok_or_else(|| {
                            EngineError::NotFound("copy source buffer handle is invalid".into())
                        })?;
                        let dst_rec = self.buffers.get(*dst).ok_or_else(|| {
                            EngineError::NotFound(
                                "copy destination buffer handle is invalid".into(),
                            )
                        })?;
                        encoder.copy_buffer_to_buffer(
                            &src_rec.buffer,
                            *src_offset,
                            &dst_rec.buffer,
                            *dst_offset,
                            *size_bytes,
                        );
                    }
                    idx += 1;
                }
                RhiCommand::Barrier(_) => {
                    idx += 1;
                }
                _ => {
                    return Err(EngineError::Internal(
                        "unexpected top-level command after validation".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}

impl RhiDevice for WgpuRhiBackend {
    fn capabilities(&self) -> RhiCapabilities {
        self.capabilities
    }

    fn create_buffer(&mut self, desc: &RhiBufferDesc) -> EngineResult<BufferHandle> {
        if desc.size_bytes == 0 {
            return Err(EngineError::InvalidArgument(
                "buffer size_bytes must be non-zero".into(),
            ));
        }
        if desc.reserved != 0 {
            return Err(EngineError::InvalidArgument(
                "buffer descriptor reserved field must be zero".into(),
            ));
        }
        if !desc.usage.is_valid() || desc.usage.is_empty() {
            return Err(EngineError::InvalidArgument(
                "buffer usage flags must be non-empty and valid".into(),
            ));
        }
        if desc.size_bytes > self.capabilities.limits.max_buffer_size_bytes {
            return Err(EngineError::BudgetExceeded(
                "buffer size exceeds device max_buffer_size_bytes".into(),
            ));
        }

        let usage = map_buffer_usage(desc.usage);
        let guard = push_validation_scope(&self.device);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pp-rhi-buffer"),
            size: desc.size_bytes,
            usage,
            mapped_at_creation: false,
        });
        if let Some(err) = pop_validation_scope(guard) {
            buffer.destroy();
            return Err(EngineError::InvalidArgument(format!(
                "wgpu buffer creation failed: {err}"
            )));
        }

        let handle = self.buffers.insert(BufferRecord {
            buffer,
            desc: *desc,
        })?;
        if let Err(err) = self.add_memory(desc.size_bytes) {
            if let Some(removed) = self.buffers.remove(handle) {
                removed.buffer.destroy();
            }
            return Err(err);
        }
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn destroy_buffer(&mut self, handle: BufferHandle) -> EngineResult<()> {
        let Some(record) = self.buffers.remove(handle) else {
            return Err(self.record_invalid_handle("buffer handle is invalid or already destroyed"));
        };
        record.buffer.destroy();
        self.deallocations = self.deallocations.saturating_add(1);
        self.sub_memory(record.desc.size_bytes)
    }

    fn write_buffer(
        &mut self,
        handle: BufferHandle,
        offset_bytes: u64,
        data: &[u8],
    ) -> EngineResult<()> {
        let Some(record) = self.buffers.get(handle) else {
            return Err(EngineError::NotFound(
                "buffer handle is invalid or destroyed".into(),
            ));
        };
        if !record.desc.usage.contains(RhiBufferUsage::COPY_DST) {
            return Err(EngineError::InvalidArgument(
                "write_buffer requires COPY_DST buffer usage".into(),
            ));
        }
        let end = offset_bytes
            .checked_add(data.len() as u64)
            .ok_or_else(|| EngineError::InvalidArgument("write_buffer range overflow".into()))?;
        if end > record.desc.size_bytes {
            return Err(EngineError::InvalidArgument(
                "write_buffer range exceeds buffer size".into(),
            ));
        }
        if data.is_empty() {
            return Ok(());
        }
        let align = wgpu::COPY_BUFFER_ALIGNMENT;
        if !offset_bytes.is_multiple_of(align) || !(data.len() as u64).is_multiple_of(align) {
            return Err(EngineError::InvalidArgument(format!(
                "write_buffer offset ({offset_bytes}) and length ({}) must be multiples of {align}",
                data.len()
            )));
        }
        let guard = push_validation_scope(&self.device);
        self.queue.write_buffer(&record.buffer, offset_bytes, data);
        if let Some(err) = pop_validation_scope(guard) {
            return Err(EngineError::InvalidArgument(format!(
                "wgpu write_buffer validation failed: {err}"
            )));
        }
        Ok(())
    }

    fn create_texture(&mut self, desc: &RhiTextureDesc) -> EngineResult<TextureHandle> {
        if desc.reserved != 0 {
            return Err(EngineError::InvalidArgument(
                "texture descriptor reserved field must be zero".into(),
            ));
        }
        if desc.format == RhiTextureFormat::Unknown {
            return Err(EngineError::InvalidArgument(
                "texture format must not be Unknown".into(),
            ));
        }
        if !desc.usage.is_valid() || desc.usage.is_empty() {
            return Err(EngineError::InvalidArgument(
                "texture usage flags must be non-empty and valid".into(),
            ));
        }
        if !matches!(desc.sample_count, 1 | 2 | 4 | 8) {
            return Err(EngineError::InvalidArgument(
                "texture sample_count must be 1, 2, 4, or 8".into(),
            ));
        }
        let limits = self.capabilities.limits;
        if desc.width == 0
            || desc.height == 0
            || desc.width > limits.max_texture_dimension_2d
            || desc.height > limits.max_texture_dimension_2d
        {
            return Err(EngineError::InvalidArgument(
                "texture width/height out of device bounds".into(),
            ));
        }
        if desc.depth_or_layers == 0 || desc.depth_or_layers > limits.max_texture_array_layers {
            return Err(EngineError::InvalidArgument(
                "texture depth_or_layers out of device bounds".into(),
            ));
        }
        let max_mip_levels = u32::BITS - desc.width.max(desc.height).leading_zeros();
        if desc.mip_levels == 0 || desc.mip_levels > max_mip_levels {
            return Err(EngineError::InvalidArgument(
                "texture mip_levels out of bounds for dimensions".into(),
            ));
        }
        let estimated_bytes = desc
            .format
            .estimate_bytes(
                desc.width,
                desc.height,
                desc.depth_or_layers,
                desc.mip_levels,
                desc.sample_count,
            )
            .ok_or_else(|| {
                EngineError::OutOfCapacity("texture allocation byte estimate overflowed".into())
            })?;
        let format = map_texture_format(desc.format).ok_or_else(|| {
            EngineError::InvalidArgument(format!("unsupported texture format: {:?}", desc.format))
        })?;
        let usage = map_texture_usage(desc.usage);

        let guard = push_validation_scope(&self.device);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pp-rhi-texture"),
            size: wgpu::Extent3d {
                width: desc.width,
                height: desc.height,
                depth_or_array_layers: desc.depth_or_layers,
            },
            mip_level_count: desc.mip_levels,
            sample_count: desc.sample_count,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        if let Some(err) = pop_validation_scope(guard) {
            texture.destroy();
            return Err(EngineError::InvalidArgument(format!(
                "wgpu texture creation failed: {err}"
            )));
        }

        let handle = self.textures.insert(TextureRecord {
            texture,
            view,
            desc: *desc,
            estimated_bytes,
        })?;
        if let Err(err) = self.add_memory(estimated_bytes) {
            if let Some(removed) = self.textures.remove(handle) {
                removed.texture.destroy();
            }
            return Err(err);
        }
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn destroy_texture(&mut self, handle: TextureHandle) -> EngineResult<()> {
        let Some(record) = self.textures.remove(handle) else {
            return Err(
                self.record_invalid_handle("texture handle is invalid or already destroyed")
            );
        };
        record.texture.destroy();
        self.deallocations = self.deallocations.saturating_add(1);
        self.sub_memory(record.estimated_bytes)
    }

    fn create_shader_module(
        &mut self,
        desc: &RhiShaderDesc,
        code: &[u8],
        entry_point: &str,
    ) -> EngineResult<ShaderHandle> {
        if desc.reserved != 0 {
            return Err(EngineError::InvalidArgument(
                "shader descriptor reserved field must be zero".into(),
            ));
        }
        if !desc.stage.is_valid() || desc.stage.is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader stage flags must be non-empty and valid".into(),
            ));
        }
        if desc.source_format != RhiShaderFormat::Wgsl {
            return Err(EngineError::InvalidArgument(format!(
                "wgpu backend only supports WGSL shaders, got {:?}",
                desc.source_format
            )));
        }
        if code.is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader payload code must be non-empty".into(),
            ));
        }
        if desc.code_size_bytes != code.len() as u64 {
            return Err(EngineError::InvalidArgument(
                "shader desc.code_size_bytes does not match code slice length".into(),
            ));
        }
        if entry_point.is_empty() {
            return Err(EngineError::InvalidArgument(
                "shader entry_point must be non-empty".into(),
            ));
        }
        if desc.entry_point_len as usize != entry_point.len() {
            return Err(EngineError::InvalidArgument(
                "shader desc.entry_point_len does not match entry_point length".into(),
            ));
        }
        let source = core::str::from_utf8(code).map_err(|err| {
            EngineError::InvalidArgument(format!("WGSL shader source is not valid UTF-8: {err}"))
        })?;

        let guard = push_validation_scope(&self.device);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(entry_point),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        if let Some(err) = pop_validation_scope(guard) {
            return Err(EngineError::InvalidArgument(format!(
                "wgpu shader module validation failed: {err}"
            )));
        }

        let handle = self.shaders.insert(ShaderRecord {
            module,
            stage: desc.stage,
            entry_point: entry_point.to_owned(),
        })?;
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn destroy_shader_module(&mut self, handle: ShaderHandle) -> EngineResult<()> {
        if self.shaders.remove(handle).is_none() {
            return Err(self.record_invalid_handle("shader handle is invalid or already destroyed"));
        }
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn create_render_pipeline(&mut self, desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle> {
        if desc.reserved != 0 {
            return Err(EngineError::InvalidArgument(
                "pipeline descriptor reserved field must be zero".into(),
            ));
        }
        if !matches!(desc.depth_write_enabled, 0 | 1) || !matches!(desc.depth_test_enabled, 0 | 1) {
            return Err(EngineError::InvalidArgument(
                "pipeline boolean flags must be 0 or 1".into(),
            ));
        }
        if !matches!(desc.sample_count, 1 | 2 | 4 | 8) {
            return Err(EngineError::InvalidArgument(
                "pipeline sample_count must be 1, 2, 4, or 8".into(),
            ));
        }
        if !desc.compute_shader.is_invalid() {
            return Err(EngineError::InvalidArgument(
                "render pipeline must not specify a compute shader".into(),
            ));
        }
        let vs: ShaderHandle = from_raw_handle(desc.vertex_shader);
        let vs_rec = self.shaders.get(vs).ok_or_else(|| {
            EngineError::NotFound("render pipeline vertex shader handle is invalid".into())
        })?;
        if !vs_rec.stage.contains(RhiShaderStage::VERTEX) {
            return Err(EngineError::InvalidArgument(
                "render pipeline vertex shader missing VERTEX stage flag".into(),
            ));
        }
        let fs_rec = if !desc.fragment_shader.is_invalid() {
            let fs: ShaderHandle = from_raw_handle(desc.fragment_shader);
            let rec = self.shaders.get(fs).ok_or_else(|| {
                EngineError::NotFound("render pipeline fragment shader handle is invalid".into())
            })?;
            if !rec.stage.contains(RhiShaderStage::FRAGMENT) {
                return Err(EngineError::InvalidArgument(
                    "render pipeline fragment shader missing FRAGMENT stage flag".into(),
                ));
            }
            Some(rec)
        } else {
            None
        };

        if desc.color_format != RhiTextureFormat::Unknown && desc.color_format.is_depth() {
            return Err(EngineError::InvalidArgument(
                "render pipeline color_format cannot be a depth format".into(),
            ));
        }
        if desc.depth_format != RhiTextureFormat::Unknown && !desc.depth_format.is_depth() {
            return Err(EngineError::InvalidArgument(
                "render pipeline depth_format must be a depth format or Unknown".into(),
            ));
        }

        let color_target = if desc.color_format != RhiTextureFormat::Unknown {
            let format = map_texture_format(desc.color_format).ok_or_else(|| {
                EngineError::InvalidArgument(format!(
                    "unsupported render pipeline color format: {:?}",
                    desc.color_format
                ))
            })?;
            Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })
        } else {
            None
        };
        let targets = [color_target];
        let fragment = fs_rec.map(|rec| wgpu::FragmentState {
            module: &rec.module,
            entry_point: Some(&rec.entry_point),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: if desc.color_format != RhiTextureFormat::Unknown {
                &targets
            } else {
                &[]
            },
        });

        let depth_stencil = if desc.depth_format != RhiTextureFormat::Unknown {
            let format = map_texture_format(desc.depth_format).ok_or_else(|| {
                EngineError::InvalidArgument(format!(
                    "unsupported render pipeline depth format: {:?}",
                    desc.depth_format
                ))
            })?;
            Some(wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(desc.depth_write_enabled != 0),
                depth_compare: Some(if desc.depth_test_enabled != 0 {
                    wgpu::CompareFunction::Less
                } else {
                    wgpu::CompareFunction::Always
                }),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            })
        } else {
            None
        };

        let guard = push_validation_scope(&self.device);
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pp-rhi-render-pipeline"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &vs_rec.module,
                    entry_point: Some(&vs_rec.entry_point),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: map_topology(desc.topology),
                    strip_index_format: None,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: map_cull_mode(desc.cull_mode),
                    polygon_mode: wgpu::PolygonMode::Fill,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil,
                multisample: wgpu::MultisampleState {
                    count: u32::from(desc.sample_count),
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                fragment,
                multiview_mask: None,
                cache: None,
            });
        if let Some(err) = pop_validation_scope(guard) {
            return Err(EngineError::InvalidArgument(format!(
                "wgpu render pipeline creation failed: {err}"
            )));
        }

        let handle = self.pipelines.insert(PipelineRecord::Render(pipeline))?;
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn create_compute_pipeline(&mut self, desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle> {
        if desc.reserved != 0 {
            return Err(EngineError::InvalidArgument(
                "pipeline descriptor reserved field must be zero".into(),
            ));
        }
        if !desc.vertex_shader.is_invalid() || !desc.fragment_shader.is_invalid() {
            return Err(EngineError::InvalidArgument(
                "compute pipeline must not specify vertex or fragment shaders".into(),
            ));
        }
        let cs: ShaderHandle = from_raw_handle(desc.compute_shader);
        let cs_rec = self.shaders.get(cs).ok_or_else(|| {
            EngineError::NotFound("compute pipeline shader handle is invalid".into())
        })?;
        if !cs_rec.stage.contains(RhiShaderStage::COMPUTE) {
            return Err(EngineError::InvalidArgument(
                "compute pipeline shader missing COMPUTE stage flag".into(),
            ));
        }

        let guard = push_validation_scope(&self.device);
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("pp-rhi-compute-pipeline"),
                layout: None,
                module: &cs_rec.module,
                entry_point: Some(&cs_rec.entry_point),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
        if let Some(err) = pop_validation_scope(guard) {
            return Err(EngineError::InvalidArgument(format!(
                "wgpu compute pipeline creation failed: {err}"
            )));
        }

        let handle = self.pipelines.insert(PipelineRecord::Compute(pipeline))?;
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn destroy_pipeline(&mut self, handle: PipelineHandle) -> EngineResult<()> {
        if self.pipelines.remove(handle).is_none() {
            return Err(
                self.record_invalid_handle("pipeline handle is invalid or already destroyed")
            );
        }
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn submit_commands(&mut self, commands: &[RhiCommand]) -> EngineResult<()> {
        self.validate_commands(commands)?;
        if commands.is_empty() {
            return Ok(());
        }

        let guard = push_validation_scope(&self.device);
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pp-rhi-commands"),
            });

        let record_result = self.record_commands(&mut encoder, commands);
        if let Err(err) = record_result {
            let _ = pop_validation_scope(guard);
            return Err(err);
        }

        let command_buffer = encoder.finish();
        self.queue.submit(core::iter::once(command_buffer));
        if let Some(err) = pop_validation_scope(guard) {
            return Err(EngineError::InvalidArgument(format!(
                "wgpu command submission validation failed: {err}"
            )));
        }
        Ok(())
    }

    #[inline]
    fn tracked_memory_bytes(&self) -> u64 {
        self.tracked_memory_bytes
    }

    fn live_resource_counts(&self) -> RhiResourceCounts {
        RhiResourceCounts {
            buffers: self.buffers.len() as u32,
            textures: self.textures.len() as u32,
            shaders: self.shaders.len() as u32,
            pipelines: self.pipelines.len() as u32,
            bind_groups: 0,
            reserved: 0,
        }
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "wgpu-backend"))]
fn request_headless_adapter(instance: &wgpu::Instance) -> EngineResult<wgpu::Adapter> {
    let attempts = [
        wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        },
        wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            force_fallback_adapter: false,
            compatible_surface: None,
            apply_limit_buckets: false,
        },
        wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: true,
            compatible_surface: None,
            apply_limit_buckets: false,
        },
    ];

    let mut last_err = String::new();
    for options in &attempts {
        match pollster::block_on(instance.request_adapter(options)) {
            Ok(adapter) => return Ok(adapter),
            Err(err) => {
                last_err = err.to_string();
            }
        }
    }
    Err(EngineError::Internal(format!(
        "no compatible headless wgpu adapter found: {last_err}"
    )))
}

#[cfg(all(not(target_arch = "wasm32"), feature = "wgpu-backend"))]
const fn map_backend_kind(backend: wgpu::Backend) -> RhiBackendKind {
    match backend {
        wgpu::Backend::Vulkan => RhiBackendKind::Vulkan,
        wgpu::Backend::Dx12 => RhiBackendKind::Dx12,
        _ => RhiBackendKind::Wgpu,
    }
}

fn map_buffer_usage(usage: RhiBufferUsage) -> wgpu::BufferUsages {
    let mut out = wgpu::BufferUsages::empty();
    if usage.contains(RhiBufferUsage::VERTEX) {
        out |= wgpu::BufferUsages::VERTEX;
    }
    if usage.contains(RhiBufferUsage::INDEX) {
        out |= wgpu::BufferUsages::INDEX;
    }
    if usage.contains(RhiBufferUsage::UNIFORM) {
        out |= wgpu::BufferUsages::UNIFORM;
    }
    if usage.contains(RhiBufferUsage::STORAGE) {
        out |= wgpu::BufferUsages::STORAGE;
    }
    if usage.contains(RhiBufferUsage::COPY_SRC) {
        out |= wgpu::BufferUsages::COPY_SRC;
    }
    if usage.contains(RhiBufferUsage::COPY_DST) {
        out |= wgpu::BufferUsages::COPY_DST;
    }
    if usage.contains(RhiBufferUsage::INDIRECT) {
        out |= wgpu::BufferUsages::INDIRECT;
    }
    if usage.contains(RhiBufferUsage::MAP_READ) {
        out |= wgpu::BufferUsages::MAP_READ;
    }
    if usage.contains(RhiBufferUsage::MAP_WRITE) {
        out |= wgpu::BufferUsages::MAP_WRITE;
    }
    out
}

fn map_texture_usage(usage: RhiTextureUsage) -> wgpu::TextureUsages {
    let mut out = wgpu::TextureUsages::empty();
    if usage.contains(RhiTextureUsage::COPY_SRC) {
        out |= wgpu::TextureUsages::COPY_SRC;
    }
    if usage.contains(RhiTextureUsage::COPY_DST) {
        out |= wgpu::TextureUsages::COPY_DST;
    }
    if usage.contains(RhiTextureUsage::SAMPLED) {
        out |= wgpu::TextureUsages::TEXTURE_BINDING;
    }
    if usage.contains(RhiTextureUsage::STORAGE) {
        out |= wgpu::TextureUsages::STORAGE_BINDING;
    }
    if usage.contains(RhiTextureUsage::RENDER_ATTACHMENT) {
        out |= wgpu::TextureUsages::RENDER_ATTACHMENT;
    }
    out
}

const fn map_texture_format(format: RhiTextureFormat) -> Option<wgpu::TextureFormat> {
    match format {
        RhiTextureFormat::Unknown => None,
        RhiTextureFormat::R8Unorm => Some(wgpu::TextureFormat::R8Unorm),
        RhiTextureFormat::Rg8Unorm => Some(wgpu::TextureFormat::Rg8Unorm),
        RhiTextureFormat::Rgba8Unorm => Some(wgpu::TextureFormat::Rgba8Unorm),
        RhiTextureFormat::Rgba8UnormSrgb => Some(wgpu::TextureFormat::Rgba8UnormSrgb),
        RhiTextureFormat::Bgra8Unorm => Some(wgpu::TextureFormat::Bgra8Unorm),
        RhiTextureFormat::Bgra8UnormSrgb => Some(wgpu::TextureFormat::Bgra8UnormSrgb),
        RhiTextureFormat::Rg16Float => Some(wgpu::TextureFormat::Rg16Float),
        RhiTextureFormat::Rgba16Float => Some(wgpu::TextureFormat::Rgba16Float),
        RhiTextureFormat::R32Float => Some(wgpu::TextureFormat::R32Float),
        RhiTextureFormat::Rg32Float => Some(wgpu::TextureFormat::Rg32Float),
        RhiTextureFormat::Rgba32Float => Some(wgpu::TextureFormat::Rgba32Float),
        RhiTextureFormat::Depth16Unorm => Some(wgpu::TextureFormat::Depth16Unorm),
        RhiTextureFormat::Depth24Plus => Some(wgpu::TextureFormat::Depth24Plus),
        RhiTextureFormat::Depth32Float => Some(wgpu::TextureFormat::Depth32Float),
        RhiTextureFormat::Depth24PlusStencil8 => Some(wgpu::TextureFormat::Depth24PlusStencil8),
        RhiTextureFormat::Bc1RgbaUnorm => Some(wgpu::TextureFormat::Bc1RgbaUnorm),
        RhiTextureFormat::Bc3RgbaUnorm => Some(wgpu::TextureFormat::Bc3RgbaUnorm),
        RhiTextureFormat::Bc5RgUnorm => Some(wgpu::TextureFormat::Bc5RgUnorm),
        RhiTextureFormat::Bc7RgbaUnorm => Some(wgpu::TextureFormat::Bc7RgbaUnorm),
    }
}

const fn map_cull_mode(mode: RhiCullMode) -> Option<wgpu::Face> {
    match mode {
        RhiCullMode::None => None,
        RhiCullMode::Front => Some(wgpu::Face::Front),
        RhiCullMode::Back => Some(wgpu::Face::Back),
    }
}

const fn map_topology(topology: RhiPrimitiveTopology) -> wgpu::PrimitiveTopology {
    match topology {
        RhiPrimitiveTopology::TriangleList => wgpu::PrimitiveTopology::TriangleList,
        RhiPrimitiveTopology::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
        RhiPrimitiveTopology::LineList => wgpu::PrimitiveTopology::LineList,
        RhiPrimitiveTopology::LineStrip => wgpu::PrimitiveTopology::LineStrip,
        RhiPrimitiveTopology::PointList => wgpu::PrimitiveTopology::PointList,
    }
}

const fn map_store_op(store_op: crate::abi::RhiStoreOp) -> wgpu::StoreOp {
    match store_op {
        crate::abi::RhiStoreOp::Store => wgpu::StoreOp::Store,
        crate::abi::RhiStoreOp::Discard => wgpu::StoreOp::Discard,
    }
}
