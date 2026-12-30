//! Deterministic headless [`RhiDevice`] implementation for testing and CI.
//!
//! [`NullRhiBackend`] tracks every GPU allocation in generational
//! [`pp_base::SlotMap`] tables, accounts for exact byte totals, validates
//! command stream state transitions, catches stale/double-destroy errors, and
//! preserves command history without requiring any GPU driver or windowing system.

use core::marker::PhantomData;

use pp_base::{EngineError, EngineResult, Handle, SlotMap, fnv1a_64};

use crate::abi::{
    RhiBufferDesc, RhiBufferUsage, RhiCapabilities, RhiDeviceLimits, RhiLeakReport,
    RhiPipelineDesc, RhiRawHandle, RhiResourceCounts, RhiShaderDesc, RhiShaderStage,
    RhiTextureDesc, RhiTextureFormat, RhiTextureUsage,
};
use crate::device::{RhiCommand, RhiDevice, RhiRenderPassDesc};
use crate::handles::{
    BufferHandle, BufferMarker, PipelineHandle, PipelineMarker, ShaderHandle, ShaderMarker,
    TextureHandle, TextureMarker, from_raw_handle,
};

/// Upper limit for keeping CPU-side shadow bytes inside [`NullRhiBackend`].
/// Larger buffers still track logical `size_bytes` and validate bounds strictly
/// without causing host RAM exhaustion during limit tests.
const MAX_SHADOW_BUFFER_BYTES: u64 = 16 * 1024 * 1024;

struct BufferRecord {
    desc: RhiBufferDesc,
    shadow: Option<Vec<u8>>,
}

struct TextureRecord {
    desc: RhiTextureDesc,
    estimated_bytes: u64,
}

struct ShaderRecord {
    stage: RhiShaderStage,
    code_hash: u64,
    entry_point: String,
}

struct PipelineRecord {
    is_compute: bool,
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

    fn get_mut(&mut self, handle: Handle<M>) -> Option<&mut R> {
        self.inner
            .get_mut(Handle::new(handle.index(), handle.generation()))
    }

    fn remove(&mut self, handle: Handle<M>) -> Option<R> {
        self.inner
            .remove(Handle::new(handle.index(), handle.generation()))
    }

    const fn len(&self) -> usize {
        self.inner.len()
    }
}

/// Deterministic, driverless RHI backend backed by [`pp_base::SlotMap`].
pub struct NullRhiBackend {
    capabilities: RhiCapabilities,
    buffers: ResourceTable<BufferMarker, BufferRecord>,
    textures: ResourceTable<TextureMarker, TextureRecord>,
    shaders: ResourceTable<ShaderMarker, ShaderRecord>,
    pipelines: ResourceTable<PipelineMarker, PipelineRecord>,
    tracked_memory_bytes: u64,
    peak_memory_bytes: u64,
    allocations: u64,
    deallocations: u64,
    command_history: Vec<RhiCommand>,
    submission_count: u64,
    invalid_handle_errors: u64,
}

impl NullRhiBackend {
    /// Creates a new headless backend using default [`RhiDeviceLimits`].
    pub fn new() -> Self {
        Self::with_limits(RhiDeviceLimits::default())
    }

    /// Creates a new headless backend with custom [`RhiDeviceLimits`].
    pub fn with_limits(limits: RhiDeviceLimits) -> Self {
        Self {
            capabilities: RhiCapabilities::null_default(limits),
            buffers: ResourceTable::new(),
            textures: ResourceTable::new(),
            shaders: ResourceTable::new(),
            pipelines: ResourceTable::new(),
            tracked_memory_bytes: 0,
            peak_memory_bytes: 0,
            allocations: 0,
            deallocations: 0,
            command_history: Vec::new(),
            submission_count: 0,
            invalid_handle_errors: 0,
        }
    }

    /// Returns all commands accepted by previous [`RhiDevice::submit_commands`] calls.
    #[inline]
    pub fn command_history(&self) -> &[RhiCommand] {
        &self.command_history
    }

    /// Returns the number of successful [`RhiDevice::submit_commands`] calls.
    #[inline]
    pub const fn submission_count(&self) -> u64 {
        self.submission_count
    }

    /// Clears recorded command history while preserving live resources.
    #[inline]
    pub fn clear_command_history(&mut self) {
        self.command_history.clear();
    }

    /// Returns how many stale-handle or double-destroy errors have been rejected.
    #[inline]
    pub const fn invalid_handle_errors(&self) -> u64 {
        self.invalid_handle_errors
    }

    /// Returns CPU shadow contents for a live buffer if within the shadow byte cap.
    pub fn read_buffer_shadow(&self, handle: BufferHandle) -> EngineResult<Option<&[u8]>> {
        let record = self
            .buffers
            .get(handle)
            .ok_or_else(|| EngineError::NotFound("buffer handle is invalid or destroyed".into()))?;
        Ok(record.shadow.as_deref())
    }

    /// Returns the deterministic FNV-1a 64-bit hash and entry point stored for a live shader.
    pub fn shader_fingerprint(&self, handle: ShaderHandle) -> EngineResult<(u64, &str)> {
        let record = self
            .shaders
            .get(handle)
            .ok_or_else(|| EngineError::NotFound("shader handle is invalid or destroyed".into()))?;
        Ok((record.code_hash, &record.entry_point))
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

    /// Verifies that zero GPU resources and zero tracked bytes remain live.
    pub fn assert_no_leaks(&self) -> EngineResult<()> {
        let counts = self.live_resource_counts();
        if !counts.is_empty() || self.tracked_memory_bytes != 0 {
            return Err(EngineError::Internal(format!(
                "RHI resource leak detected: {} bytes, buffers={}, textures={}, shaders={}, pipelines={}, bind_groups={}",
                self.tracked_memory_bytes,
                counts.buffers,
                counts.textures,
                counts.shaders,
                counts.pipelines,
                counts.bind_groups,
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

    fn apply_shadow_copy(
        &mut self,
        src: BufferHandle,
        src_offset: u64,
        dst: BufferHandle,
        dst_offset: u64,
        size_bytes: u64,
    ) -> EngineResult<()> {
        if size_bytes == 0 {
            return Ok(());
        }
        let len = usize::try_from(size_bytes)
            .map_err(|_| EngineError::InvalidArgument("copy size exceeds host usize".into()))?;
        let s_off = usize::try_from(src_offset)
            .map_err(|_| EngineError::InvalidArgument("copy source offset exceeds usize".into()))?;
        let d_off = usize::try_from(dst_offset).map_err(|_| {
            EngineError::InvalidArgument("copy destination offset exceeds usize".into())
        })?;

        let copied = match self.buffers.get(src).and_then(|r| r.shadow.as_deref()) {
            Some(src_bytes) => {
                let s_end = s_off.checked_add(len).ok_or_else(|| {
                    EngineError::InvalidArgument("copy source shadow slice overflow".into())
                })?;
                let slice = src_bytes.get(s_off..s_end).ok_or_else(|| {
                    EngineError::Internal(
                        "source shadow buffer shorter than validated range".into(),
                    )
                })?;
                Some(slice.to_vec())
            }
            None => None,
        };

        if let Some(payload) = copied
            && let Some(dst_rec) = self.buffers.get_mut(dst)
            && let Some(dst_bytes) = dst_rec.shadow.as_mut()
        {
            let d_end = d_off.checked_add(len).ok_or_else(|| {
                EngineError::InvalidArgument("copy destination shadow slice overflow".into())
            })?;
            let target = dst_bytes.get_mut(d_off..d_end).ok_or_else(|| {
                EngineError::Internal(
                    "destination shadow buffer shorter than validated range".into(),
                )
            })?;
            target.copy_from_slice(&payload);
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
                    match active_pass {
                        ActivePass::Render { .. } => {
                            if pipe.is_compute {
                                return Err(EngineError::InvalidArgument(
                                    "compute pipeline cannot be bound inside a render pass".into(),
                                ));
                            }
                            active_pass = ActivePass::Render { has_pipeline: true };
                        }
                        ActivePass::Compute { .. } => {
                            if !pipe.is_compute {
                                return Err(EngineError::InvalidArgument(
                                    "graphics pipeline cannot be bound inside a compute pass"
                                        .into(),
                                ));
                            }
                            active_pass = ActivePass::Compute { has_pipeline: true };
                        }
                        ActivePass::None => {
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
}

impl Default for NullRhiBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RhiDevice for NullRhiBackend {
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

        let shadow = if desc.size_bytes <= MAX_SHADOW_BUFFER_BYTES {
            let len = usize::try_from(desc.size_bytes)
                .map_err(|_| EngineError::OutOfCapacity("buffer size exceeds host usize".into()))?;
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(len)
                .map_err(|_| EngineError::BudgetExceeded("host shadow allocation failed".into()))?;
            bytes.resize(len, 0);
            Some(bytes)
        } else {
            None
        };

        let record = BufferRecord {
            desc: *desc,
            shadow,
        };
        let handle = self.buffers.insert(record)?;
        if let Err(err) = self.add_memory(desc.size_bytes) {
            let _ = self.buffers.remove(handle);
            return Err(err);
        }
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn destroy_buffer(&mut self, handle: BufferHandle) -> EngineResult<()> {
        let Some(record) = self.buffers.remove(handle) else {
            return Err(self.record_invalid_handle("buffer handle is invalid or already destroyed"));
        };
        self.deallocations = self.deallocations.saturating_add(1);
        self.sub_memory(record.desc.size_bytes)
    }

    fn write_buffer(
        &mut self,
        handle: BufferHandle,
        offset_bytes: u64,
        data: &[u8],
    ) -> EngineResult<()> {
        let Some(record) = self.buffers.get_mut(handle) else {
            return Err(self.record_invalid_handle("buffer handle is invalid or destroyed"));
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
        if let Some(shadow) = record.shadow.as_mut() {
            let start = usize::try_from(offset_bytes).map_err(|_| {
                EngineError::InvalidArgument("write_buffer offset exceeds host usize".into())
            })?;
            let finish = start.checked_add(data.len()).ok_or_else(|| {
                EngineError::InvalidArgument("write_buffer slice range overflow".into())
            })?;
            let target = shadow.get_mut(start..finish).ok_or_else(|| {
                EngineError::Internal("shadow buffer shorter than validated range".into())
            })?;
            target.copy_from_slice(data);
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

        let handle = self.textures.insert(TextureRecord {
            desc: *desc,
            estimated_bytes,
        })?;
        if let Err(err) = self.add_memory(estimated_bytes) {
            let _ = self.textures.remove(handle);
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
        let handle = self.shaders.insert(ShaderRecord {
            stage: desc.stage,
            code_hash: fnv1a_64(code),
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
        if !desc.fragment_shader.is_invalid() {
            let fs: ShaderHandle = from_raw_handle(desc.fragment_shader);
            let fs_rec = self.shaders.get(fs).ok_or_else(|| {
                EngineError::NotFound("render pipeline fragment shader handle is invalid".into())
            })?;
            if !fs_rec.stage.contains(RhiShaderStage::FRAGMENT) {
                return Err(EngineError::InvalidArgument(
                    "render pipeline fragment shader missing FRAGMENT stage flag".into(),
                ));
            }
        }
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
        let handle = self
            .pipelines
            .insert(PipelineRecord { is_compute: false })?;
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
        let handle = self.pipelines.insert(PipelineRecord { is_compute: true })?;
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
        if let Err(err) = self.validate_commands(commands) {
            if matches!(err, EngineError::NotFound(_)) {
                self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            }
            return Err(err);
        }
        for cmd in commands {
            if let RhiCommand::CopyBufferToBuffer {
                src,
                src_offset,
                dst,
                dst_offset,
                size_bytes,
            } = cmd
            {
                self.apply_shadow_copy(*src, *src_offset, *dst, *dst_offset, *size_bytes)?;
            }
        }
        self.command_history.extend_from_slice(commands);
        self.submission_count = self.submission_count.saturating_add(1);
        Ok(())
    }

    fn tracked_memory_bytes(&self) -> u64 {
        self.tracked_memory_bytes
    }

    fn live_resource_counts(&self) -> RhiResourceCounts {
        let buffers = u32::try_from(self.buffers.len()).unwrap_or(u32::MAX);
        let textures = u32::try_from(self.textures.len()).unwrap_or(u32::MAX);
        let shaders = u32::try_from(self.shaders.len()).unwrap_or(u32::MAX);
        let pipelines = u32::try_from(self.pipelines.len()).unwrap_or(u32::MAX);
        RhiResourceCounts {
            buffers,
            textures,
            shaders,
            pipelines,
            bind_groups: 0,
            reserved: 0,
        }
    }
}

// Compile-time guard verifying Handle marker types stay distinct and usable.
const _: fn(BufferHandle) -> RhiRawHandle = crate::handles::to_raw_handle::<BufferMarker>;
const _: fn(TextureHandle) -> RhiRawHandle = crate::handles::to_raw_handle::<TextureMarker>;
const _: fn(ShaderHandle) -> RhiRawHandle = crate::handles::to_raw_handle::<ShaderMarker>;
const _: fn(PipelineHandle) -> RhiRawHandle = crate::handles::to_raw_handle::<PipelineMarker>;
