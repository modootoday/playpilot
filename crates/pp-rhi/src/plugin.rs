//! Dynamic OS shared-library loader for foreign C-ABI `pp-rhi` plug-ins.
//!
//! All `unsafe` FFI code inside `pp-rhi` is strictly isolated in this module
//! behind the opt-in `c-abi-plugin` Cargo feature; default builds keep
//! `#![forbid(unsafe_code)]`.

#![expect(
    unsafe_code,
    reason = "dynamic OS shared-library loading and foreign C-ABI vtable dispatch"
)]

use std::collections::HashMap;
use std::path::Path;

use pp_base::{EngineError, EngineResult};

use crate::abi::{
    RhiBufferDesc, RhiBufferUsage, RhiCAbiVTable, RhiCapabilities, RhiLeakReport, RhiPipelineDesc,
    RhiRawHandle, RhiResourceCounts, RhiShaderDesc, RhiStatus, RhiTextureDesc, RhiTextureUsage,
};
use crate::device::{RhiCommand, RhiDevice, RhiRenderPassDesc};
use crate::handles::{
    BufferHandle, PipelineHandle, ShaderHandle, TextureHandle, from_raw_handle, to_raw_handle,
};

/// Default exported C entry point symbol resolved inside RHI plug-in libraries.
pub const RHI_PLUGIN_CREATE_SYMBOL: &str = "playpilot_rhi_create_vtable";

/// C entry point signature exported by dynamic `pp-rhi` plug-in libraries.
pub type RhiPluginCreateFn = unsafe extern "C" fn(out_vtable: *mut RhiCAbiVTable) -> RhiStatus;

#[cfg(windows)]
mod os_lib {
    use std::ffi::{CString, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use pp_base::{EngineError, EngineResult};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    pub struct SharedLibrary {
        handle: *mut c_void,
    }

    // SAFETY: An OS module handle obtained from `LoadLibraryW` can be moved across threads
    // and freed from whichever thread drops the owning `SharedLibrary`.
    unsafe impl Send for SharedLibrary {}

    impl SharedLibrary {
        pub fn open(path: &Path) -> EngineResult<Self> {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(core::iter::once(0))
                .collect();
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path string.
            let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load RHI plugin library '{}'",
                    path.display()
                )));
            }
            Ok(Self { handle })
        }

        pub fn symbol(&self, name: &str) -> EngineResult<*mut c_void> {
            let cname = CString::new(name).map_err(|_| {
                EngineError::InvalidArgument(format!("invalid symbol name '{name}'"))
            })?;
            // SAFETY: `self.handle` is a live module handle and `cname` is NUL-terminated ASCII.
            let sym = unsafe { GetProcAddress(self.handle, cname.as_ptr()) };
            if sym.is_null() {
                return Err(EngineError::NotFound(format!(
                    "missing symbol '{name}' in RHI plugin library"
                )));
            }
            Ok(sym)
        }
    }

    impl Drop for SharedLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is owned exclusively by this `SharedLibrary` instance.
                unsafe {
                    let _ = FreeLibrary(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

#[cfg(unix)]
mod os_lib {
    use std::ffi::{CString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use pp_base::{EngineError, EngineResult};

    const RTLD_NOW: i32 = 2;
    #[cfg(target_os = "macos")]
    const RTLD_LOCAL: i32 = 0x4;
    #[cfg(not(target_os = "macos"))]
    const RTLD_LOCAL: i32 = 0x0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> i32;
    }

    pub struct SharedLibrary {
        handle: *mut c_void,
    }

    // SAFETY: POSIX `dlopen` handles may be transferred across threads and released on drop.
    unsafe impl Send for SharedLibrary {}

    impl SharedLibrary {
        pub fn open(path: &Path) -> EngineResult<Self> {
            let cpath = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
                EngineError::InvalidArgument(format!(
                    "RHI plugin path '{}' contains NUL",
                    path.display()
                ))
            })?;
            // SAFETY: `cpath` is a valid NUL-terminated filesystem path.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load RHI plugin library '{}'",
                    path.display()
                )));
            }
            Ok(Self { handle })
        }

        pub fn symbol(&self, name: &str) -> EngineResult<*mut c_void> {
            let cname = CString::new(name).map_err(|_| {
                EngineError::InvalidArgument(format!("invalid symbol name '{name}'"))
            })?;
            // SAFETY: `self.handle` is a live `dlopen` handle and `cname` is NUL-terminated.
            let sym = unsafe { dlsym(self.handle, cname.as_ptr()) };
            if sym.is_null() {
                return Err(EngineError::NotFound(format!(
                    "missing symbol '{name}' in RHI plugin library"
                )));
            }
            Ok(sym)
        }
    }

    impl Drop for SharedLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is owned exclusively by this `SharedLibrary` instance.
                unsafe {
                    let _ = dlclose(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ActivePass {
    None,
    Render { has_pipeline: bool },
    Compute { has_pipeline: bool },
}

/// Live foreign GPU backend loaded dynamically from an OS shared library
/// (`.dll` / `.so` / `.dylib`) conforming to [`RhiCAbiVTable`].
pub struct CAbiRhiPlugin {
    vtable: RhiCAbiVTable,
    capabilities: RhiCapabilities,
    buffers: HashMap<RhiRawHandle, RhiBufferDesc>,
    textures: HashMap<RhiRawHandle, RhiTextureDesc>,
    pipelines: HashMap<RhiRawHandle, bool>,
    peak_memory_bytes: u64,
    allocations: u64,
    deallocations: u64,
    invalid_handle_errors: u64,
    submission_count: u64,
    // Declared last so `destroy_device` executes strictly before unloading the OS module.
    _library: os_lib::SharedLibrary,
}

// SAFETY: `RhiDevice` requires exclusive `&mut self` access for mutation and
// `CAbiRhiPlugin` owns both its foreign `user_data` device pointer and OS library handle.
unsafe impl Send for CAbiRhiPlugin {}

impl CAbiRhiPlugin {
    /// Loads an RHI plug-in library and resolves [`RHI_PLUGIN_CREATE_SYMBOL`].
    pub fn load(path: impl AsRef<Path>) -> EngineResult<Self> {
        Self::load_with_symbol(path, RHI_PLUGIN_CREATE_SYMBOL)
    }

    /// Loads an RHI plug-in library and resolves a custom C entry point `symbol`.
    pub fn load_with_symbol(path: impl AsRef<Path>, symbol: &str) -> EngineResult<Self> {
        let library = os_lib::SharedLibrary::open(path.as_ref())?;
        let sym = library.symbol(symbol)?;
        // SAFETY: The caller specifies a plug-in exporting `RhiPluginCreateFn`.
        let create_fn: RhiPluginCreateFn = unsafe { core::mem::transmute(sym) };

        let mut vtable = RhiCAbiVTable::empty();
        // SAFETY: `vtable` is a valid, properly aligned writable `RhiCAbiVTable`.
        let status = unsafe { create_fn(&mut vtable) };
        if !status.is_ok() {
            return Err(status_to_error(status, "create RHI plugin vtable"));
        }
        if let Err(err) = vtable.validate() {
            if let Some(destroy) = vtable.destroy_device {
                // SAFETY: The plug-in initialized `vtable.user_data` before returning `Ok`.
                unsafe {
                    destroy(vtable.user_data);
                }
            }
            return Err(err);
        }

        let mut capabilities = RhiCapabilities::null_default(Default::default());
        if let Some(get_caps) = vtable.get_capabilities {
            // SAFETY: `vtable` is validated and `capabilities` is writable.
            let caps_status = unsafe { get_caps(vtable.user_data, &mut capabilities) };
            if !caps_status.is_ok() {
                if let Some(destroy) = vtable.destroy_device {
                    // SAFETY: Clean up the initialized foreign device before returning error.
                    unsafe {
                        destroy(vtable.user_data);
                    }
                }
                return Err(status_to_error(caps_status, "get RHI plugin capabilities"));
            }
        }

        Ok(Self {
            vtable,
            capabilities,
            buffers: HashMap::new(),
            textures: HashMap::new(),
            pipelines: HashMap::new(),
            peak_memory_bytes: 0,
            allocations: 0,
            deallocations: 0,
            invalid_handle_errors: 0,
            submission_count: 0,
            _library: library,
        })
    }

    /// Returns a read-only view of the validated [`RhiCAbiVTable`].
    #[inline]
    pub const fn vtable(&self) -> &RhiCAbiVTable {
        &self.vtable
    }

    /// Returns the number of successfully submitted command batches.
    #[inline]
    pub const fn submission_count(&self) -> u64 {
        self.submission_count
    }

    /// Returns a snapshot of live resource allocations and leak diagnostics.
    pub fn leak_report(&self) -> RhiLeakReport {
        RhiLeakReport {
            live_bytes: self.tracked_memory_bytes(),
            peak_bytes: self.peak_memory_bytes,
            allocations: self.allocations,
            deallocations: self.deallocations,
            invalid_handle_errors: self.invalid_handle_errors,
            counts: self.live_resource_counts(),
        }
    }

    /// Returns `Err` if any resource handle or tracked byte remains allocated.
    pub fn assert_no_leaks(&self) -> EngineResult<()> {
        let report = self.leak_report();
        if !report.is_clean() {
            return Err(EngineError::Internal(format!(
                "RHI plugin resource leak detected: {} bytes, buffers={}, textures={}, shaders={}, pipelines={}, bind_groups={}",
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

    fn update_peak_memory(&mut self) {
        let current = self.tracked_memory_bytes();
        if current > self.peak_memory_bytes {
            self.peak_memory_bytes = current;
        }
    }

    fn record_status_error(&mut self, status: RhiStatus, context: &str) -> EngineError {
        if matches!(status, RhiStatus::InvalidHandle) {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
        }
        status_to_error(status, context)
    }

    fn validate_render_pass(&self, pass: &RhiRenderPassDesc) -> EngineResult<()> {
        if pass.color_attachments.is_empty() && pass.depth_attachment.is_none() {
            return Err(EngineError::InvalidArgument(
                "render pass requires at least one color or depth attachment".into(),
            ));
        }
        for color in &pass.color_attachments {
            let desc = self
                .textures
                .get(&to_raw_handle(color.target))
                .ok_or_else(|| {
                    EngineError::NotFound("render pass color attachment handle is invalid".into())
                })?;
            if !desc.usage.contains(RhiTextureUsage::RENDER_ATTACHMENT) {
                return Err(EngineError::InvalidArgument(
                    "color attachment texture missing RENDER_ATTACHMENT usage".into(),
                ));
            }
            if desc.format.is_depth() {
                return Err(EngineError::InvalidArgument(
                    "depth texture cannot be bound as a color attachment".into(),
                ));
            }
        }
        if let Some(depth) = &pass.depth_attachment {
            let desc = self
                .textures
                .get(&to_raw_handle(depth.target))
                .ok_or_else(|| {
                    EngineError::NotFound("render pass depth attachment handle is invalid".into())
                })?;
            if !desc.usage.contains(RhiTextureUsage::RENDER_ATTACHMENT) {
                return Err(EngineError::InvalidArgument(
                    "depth attachment texture missing RENDER_ATTACHMENT usage".into(),
                ));
            }
            if !desc.format.is_depth() {
                return Err(EngineError::InvalidArgument(
                    "non-depth texture cannot be bound as a depth attachment".into(),
                ));
            }
        }
        Ok(())
    }

    fn validate_commands(&self, commands: &[RhiCommand]) -> EngineResult<()> {
        let mut active_pass = ActivePass::None;
        for cmd in commands {
            match cmd {
                RhiCommand::BeginRenderPass(pass) => {
                    if !matches!(active_pass, ActivePass::None) {
                        return Err(EngineError::InvalidArgument(
                            "cannot begin render pass while another pass is active".into(),
                        ));
                    }
                    self.validate_render_pass(pass)?;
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
                            "EndPass called without an active pass".into(),
                        ));
                    }
                    active_pass = ActivePass::None;
                }
                RhiCommand::SetPipeline(handle) => {
                    let &is_compute =
                        self.pipelines.get(&to_raw_handle(*handle)).ok_or_else(|| {
                            EngineError::NotFound("pipeline handle is invalid or destroyed".into())
                        })?;
                    match active_pass {
                        ActivePass::Render { .. } if !is_compute => {
                            active_pass = ActivePass::Render { has_pipeline: true };
                        }
                        ActivePass::Compute { .. } if is_compute => {
                            active_pass = ActivePass::Compute { has_pipeline: true };
                        }
                        ActivePass::Render { .. } => {
                            return Err(EngineError::InvalidArgument(
                                "cannot bind compute pipeline inside a render pass".into(),
                            ));
                        }
                        ActivePass::Compute { .. } => {
                            return Err(EngineError::InvalidArgument(
                                "cannot bind render pipeline inside a compute pass".into(),
                            ));
                        }
                        ActivePass::None => {
                            return Err(EngineError::InvalidArgument(
                                "SetPipeline requires an active pass".into(),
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
                    let desc = self.buffers.get(&to_raw_handle(*buffer)).ok_or_else(|| {
                        EngineError::NotFound("vertex buffer handle is invalid or destroyed".into())
                    })?;
                    if !desc.usage.contains(RhiBufferUsage::VERTEX) {
                        return Err(EngineError::InvalidArgument(
                            "buffer bound as vertex stream missing VERTEX usage".into(),
                        ));
                    }
                    if *offset_bytes > desc.size_bytes {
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
                    let desc = self.buffers.get(&to_raw_handle(*buffer)).ok_or_else(|| {
                        EngineError::NotFound("index buffer handle is invalid or destroyed".into())
                    })?;
                    if !desc.usage.contains(RhiBufferUsage::INDEX) {
                        return Err(EngineError::InvalidArgument(
                            "buffer bound as index stream missing INDEX usage".into(),
                        ));
                    }
                    if *offset_bytes > desc.size_bytes {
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
                    let src_desc = self.buffers.get(&to_raw_handle(*src)).ok_or_else(|| {
                        EngineError::NotFound("copy source buffer handle is invalid".into())
                    })?;
                    let dst_desc = self.buffers.get(&to_raw_handle(*dst)).ok_or_else(|| {
                        EngineError::NotFound("copy destination buffer handle is invalid".into())
                    })?;
                    if !src_desc.usage.contains(RhiBufferUsage::COPY_SRC) {
                        return Err(EngineError::InvalidArgument(
                            "copy source buffer missing COPY_SRC usage".into(),
                        ));
                    }
                    if !dst_desc.usage.contains(RhiBufferUsage::COPY_DST) {
                        return Err(EngineError::InvalidArgument(
                            "copy destination buffer missing COPY_DST usage".into(),
                        ));
                    }
                    let src_end = src_offset.checked_add(*size_bytes).ok_or_else(|| {
                        EngineError::InvalidArgument("copy source range overflow".into())
                    })?;
                    let dst_end = dst_offset.checked_add(*size_bytes).ok_or_else(|| {
                        EngineError::InvalidArgument("copy destination range overflow".into())
                    })?;
                    if src_end > src_desc.size_bytes || dst_end > dst_desc.size_bytes {
                        return Err(EngineError::InvalidArgument(
                            "copy range exceeds buffer bounds".into(),
                        ));
                    }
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

impl Drop for CAbiRhiPlugin {
    fn drop(&mut self) {
        if let Some(destroy) = self.vtable.destroy_device {
            // SAFETY: `self._library` is declared after `vtable` and stays loaded during drop.
            unsafe {
                destroy(self.vtable.user_data);
            }
            self.vtable.user_data = core::ptr::null_mut();
        }
    }
}

impl RhiDevice for CAbiRhiPlugin {
    fn capabilities(&self) -> RhiCapabilities {
        self.capabilities
    }

    fn create_buffer(&mut self, desc: &RhiBufferDesc) -> EngineResult<BufferHandle> {
        let Some(f) = self.vtable.create_buffer else {
            return Err(EngineError::Internal("missing create_buffer hook".into()));
        };
        let mut raw = RhiRawHandle::INVALID;
        // SAFETY: `self.vtable` is validated; `desc` and `raw` are valid pointers.
        let status = unsafe { f(self.vtable.user_data, desc, &mut raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "create_buffer"));
        }
        self.buffers.insert(raw, *desc);
        self.allocations = self.allocations.saturating_add(1);
        self.update_peak_memory();
        Ok(from_raw_handle(raw))
    }

    fn destroy_buffer(&mut self, handle: BufferHandle) -> EngineResult<()> {
        let Some(f) = self.vtable.destroy_buffer else {
            return Err(EngineError::Internal("missing destroy_buffer hook".into()));
        };
        let raw = to_raw_handle(handle);
        // SAFETY: `self.vtable` is validated and owns `user_data`.
        let status = unsafe { f(self.vtable.user_data, raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "destroy_buffer"));
        }
        let _ = self.buffers.remove(&raw);
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn write_buffer(
        &mut self,
        handle: BufferHandle,
        offset_bytes: u64,
        data: &[u8],
    ) -> EngineResult<()> {
        let Some(f) = self.vtable.write_buffer else {
            return Err(EngineError::Internal("missing write_buffer hook".into()));
        };
        let raw = to_raw_handle(handle);
        let ptr = if data.is_empty() {
            core::ptr::null()
        } else {
            data.as_ptr()
        };
        // SAFETY: `data` stays borrowed for the duration of the synchronous FFI call.
        let status = unsafe {
            f(
                self.vtable.user_data,
                raw,
                offset_bytes,
                ptr,
                data.len() as u64,
            )
        };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "write_buffer"));
        }
        Ok(())
    }

    fn create_texture(&mut self, desc: &RhiTextureDesc) -> EngineResult<TextureHandle> {
        let Some(f) = self.vtable.create_texture else {
            return Err(EngineError::Internal("missing create_texture hook".into()));
        };
        let mut raw = RhiRawHandle::INVALID;
        // SAFETY: `self.vtable` is validated; `desc` and `raw` are valid pointers.
        let status = unsafe { f(self.vtable.user_data, desc, &mut raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "create_texture"));
        }
        self.textures.insert(raw, *desc);
        self.allocations = self.allocations.saturating_add(1);
        self.update_peak_memory();
        Ok(from_raw_handle(raw))
    }

    fn destroy_texture(&mut self, handle: TextureHandle) -> EngineResult<()> {
        let Some(f) = self.vtable.destroy_texture else {
            return Err(EngineError::Internal("missing destroy_texture hook".into()));
        };
        let raw = to_raw_handle(handle);
        // SAFETY: `self.vtable` is validated and owns `user_data`.
        let status = unsafe { f(self.vtable.user_data, raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "destroy_texture"));
        }
        let _ = self.textures.remove(&raw);
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn create_shader_module(
        &mut self,
        desc: &RhiShaderDesc,
        code: &[u8],
        entry_point: &str,
    ) -> EngineResult<ShaderHandle> {
        if desc.code_size_bytes != code.len() as u64 {
            return Err(EngineError::InvalidArgument(
                "shader desc code_size_bytes does not match payload slice length".into(),
            ));
        }
        if desc.entry_point_len as usize != entry_point.len() {
            return Err(EngineError::InvalidArgument(
                "shader desc entry_point_len does not match entry point length".into(),
            ));
        }
        let Some(f) = self.vtable.create_shader_module else {
            return Err(EngineError::Internal(
                "missing create_shader_module hook".into(),
            ));
        };
        let mut raw = RhiRawHandle::INVALID;
        // SAFETY: `code` and `entry_point` remain valid for this synchronous call.
        let status = unsafe {
            f(
                self.vtable.user_data,
                desc,
                code.as_ptr(),
                entry_point.as_ptr(),
                &mut raw,
            )
        };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "create_shader_module"));
        }
        self.allocations = self.allocations.saturating_add(1);
        Ok(from_raw_handle(raw))
    }

    fn destroy_shader_module(&mut self, handle: ShaderHandle) -> EngineResult<()> {
        let Some(f) = self.vtable.destroy_shader_module else {
            return Err(EngineError::Internal(
                "missing destroy_shader_module hook".into(),
            ));
        };
        let raw = to_raw_handle(handle);
        // SAFETY: `self.vtable` is validated and owns `user_data`.
        let status = unsafe { f(self.vtable.user_data, raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "destroy_shader_module"));
        }
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn create_render_pipeline(&mut self, desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle> {
        let Some(f) = self.vtable.create_render_pipeline else {
            return Err(EngineError::Internal(
                "missing create_render_pipeline hook".into(),
            ));
        };
        let mut raw = RhiRawHandle::INVALID;
        // SAFETY: `desc` and `raw` are valid pointers for this synchronous call.
        let status = unsafe { f(self.vtable.user_data, desc, &mut raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "create_render_pipeline"));
        }
        self.pipelines.insert(raw, false);
        self.allocations = self.allocations.saturating_add(1);
        Ok(from_raw_handle(raw))
    }

    fn create_compute_pipeline(&mut self, desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle> {
        let Some(f) = self.vtable.create_compute_pipeline else {
            return Err(EngineError::Internal(
                "missing create_compute_pipeline hook".into(),
            ));
        };
        let mut raw = RhiRawHandle::INVALID;
        // SAFETY: `desc` and `raw` are valid pointers for this synchronous call.
        let status = unsafe { f(self.vtable.user_data, desc, &mut raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "create_compute_pipeline"));
        }
        self.pipelines.insert(raw, true);
        self.allocations = self.allocations.saturating_add(1);
        Ok(from_raw_handle(raw))
    }

    fn destroy_pipeline(&mut self, handle: PipelineHandle) -> EngineResult<()> {
        let Some(f) = self.vtable.destroy_pipeline else {
            return Err(EngineError::Internal(
                "missing destroy_pipeline hook".into(),
            ));
        };
        let raw = to_raw_handle(handle);
        // SAFETY: `self.vtable` is validated and owns `user_data`.
        let status = unsafe { f(self.vtable.user_data, raw) };
        if !status.is_ok() {
            return Err(self.record_status_error(status, "destroy_pipeline"));
        }
        let _ = self.pipelines.remove(&raw);
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn submit_commands(&mut self, commands: &[RhiCommand]) -> EngineResult<()> {
        self.validate_commands(commands)?;
        self.submission_count = self.submission_count.saturating_add(1);
        Ok(())
    }

    fn tracked_memory_bytes(&self) -> u64 {
        if let Some(f) = self.vtable.tracked_memory_bytes {
            // SAFETY: `self.vtable` is validated and `user_data` is live.
            unsafe { f(self.vtable.user_data) }
        } else {
            0
        }
    }

    fn live_resource_counts(&self) -> RhiResourceCounts {
        let mut counts = RhiResourceCounts::default();
        if let Some(f) = self.vtable.live_resource_counts {
            // SAFETY: `self.vtable` is validated and `counts` is writable.
            let status = unsafe { f(self.vtable.user_data, &mut counts) };
            if !status.is_ok() {
                return RhiResourceCounts::default();
            }
        }
        counts
    }
}

fn status_to_error(status: RhiStatus, context: &str) -> EngineError {
    match status {
        RhiStatus::Ok => EngineError::Internal(format!("unexpected Ok status in {context}")),
        RhiStatus::InvalidArgument => EngineError::InvalidArgument(context.to_owned()),
        RhiStatus::InvalidHandle => EngineError::NotFound(context.to_owned()),
        RhiStatus::OutOfMemory => EngineError::BudgetExceeded(context.to_owned()),
        RhiStatus::OutOfCapacity => EngineError::OutOfCapacity(context.to_owned()),
        RhiStatus::Unsupported => EngineError::InvalidArgument(format!("unsupported: {context}")),
        RhiStatus::DeviceLost => EngineError::Internal(format!("device lost: {context}")),
        RhiStatus::InternalError => EngineError::Internal(context.to_owned()),
    }
}
