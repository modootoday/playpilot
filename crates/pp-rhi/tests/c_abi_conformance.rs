//! C-ABI conformance tests verifying vtable invariants, zero implicit padding
//! in `#[repr(C)]` descriptors, and backend swappability via `&mut dyn RhiDevice`.

#![forbid(unsafe_code)]

use core::mem::{align_of, offset_of, size_of};

use pp_base::{EngineError, EngineResult};
use pp_rhi::{
    BufferHandle, NullRhiBackend, PipelineHandle, RHI_C_ABI_VERSION, RhiBackendKind,
    RhiBarrierKind, RhiBufferDesc, RhiBufferUsage, RhiCAbiVTable, RhiCapabilities, RhiClearColor,
    RhiCommand, RhiCullMode, RhiDevice, RhiDeviceLimits, RhiLeakReport, RhiLoadOp, RhiPipelineDesc,
    RhiPrimitiveTopology, RhiRawHandle, RhiResourceCounts, RhiShaderDesc, RhiShaderFormat,
    RhiShaderStage, RhiStatus, RhiStoreOp, RhiTextureDesc, RhiTextureFormat, RhiTextureUsage,
    ShaderHandle, TextureHandle, from_raw_handle, to_raw_handle,
};

/// Asserts that a sequence of `(offset, field_size)` pairs covers `0..total_size`
/// contiguously with zero implicit compiler padding bytes.
fn assert_no_implicit_padding(type_name: &str, total_size: usize, fields: &[(usize, usize)]) {
    let mut cursor = 0usize;
    for &(offset, field_size) in fields {
        assert_eq!(
            offset, cursor,
            "{type_name} has implicit padding before offset {offset} (expected {cursor})"
        );
        cursor += field_size;
    }
    assert_eq!(
        cursor, total_size,
        "{type_name} has trailing implicit padding (fields end at {cursor}, size is {total_size})"
    );
}

#[test]
fn rhi_repr_c_descriptors_have_zero_implicit_padding() {
    assert_no_implicit_padding(
        "RhiRawHandle",
        size_of::<RhiRawHandle>(),
        &[
            (offset_of!(RhiRawHandle, index), size_of::<u32>()),
            (offset_of!(RhiRawHandle, generation), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiBufferDesc",
        size_of::<RhiBufferDesc>(),
        &[
            (offset_of!(RhiBufferDesc, size_bytes), size_of::<u64>()),
            (
                offset_of!(RhiBufferDesc, usage),
                size_of::<RhiBufferUsage>(),
            ),
            (offset_of!(RhiBufferDesc, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiTextureDesc",
        size_of::<RhiTextureDesc>(),
        &[
            (offset_of!(RhiTextureDesc, width), size_of::<u32>()),
            (offset_of!(RhiTextureDesc, height), size_of::<u32>()),
            (
                offset_of!(RhiTextureDesc, depth_or_layers),
                size_of::<u32>(),
            ),
            (offset_of!(RhiTextureDesc, mip_levels), size_of::<u32>()),
            (offset_of!(RhiTextureDesc, sample_count), size_of::<u32>()),
            (
                offset_of!(RhiTextureDesc, format),
                size_of::<RhiTextureFormat>(),
            ),
            (
                offset_of!(RhiTextureDesc, usage),
                size_of::<RhiTextureUsage>(),
            ),
            (offset_of!(RhiTextureDesc, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiShaderDesc",
        size_of::<RhiShaderDesc>(),
        &[
            (
                offset_of!(RhiShaderDesc, stage),
                size_of::<RhiShaderStage>(),
            ),
            (
                offset_of!(RhiShaderDesc, source_format),
                size_of::<RhiShaderFormat>(),
            ),
            (offset_of!(RhiShaderDesc, code_size_bytes), size_of::<u64>()),
            (offset_of!(RhiShaderDesc, entry_point_len), size_of::<u32>()),
            (offset_of!(RhiShaderDesc, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiPipelineDesc",
        size_of::<RhiPipelineDesc>(),
        &[
            (
                offset_of!(RhiPipelineDesc, vertex_shader),
                size_of::<RhiRawHandle>(),
            ),
            (
                offset_of!(RhiPipelineDesc, fragment_shader),
                size_of::<RhiRawHandle>(),
            ),
            (
                offset_of!(RhiPipelineDesc, compute_shader),
                size_of::<RhiRawHandle>(),
            ),
            (
                offset_of!(RhiPipelineDesc, color_format),
                size_of::<RhiTextureFormat>(),
            ),
            (
                offset_of!(RhiPipelineDesc, depth_format),
                size_of::<RhiTextureFormat>(),
            ),
            (
                offset_of!(RhiPipelineDesc, cull_mode),
                size_of::<RhiCullMode>(),
            ),
            (
                offset_of!(RhiPipelineDesc, topology),
                size_of::<RhiPrimitiveTopology>(),
            ),
            (
                offset_of!(RhiPipelineDesc, depth_write_enabled),
                size_of::<u8>(),
            ),
            (
                offset_of!(RhiPipelineDesc, depth_test_enabled),
                size_of::<u8>(),
            ),
            (offset_of!(RhiPipelineDesc, sample_count), size_of::<u8>()),
            (offset_of!(RhiPipelineDesc, reserved), size_of::<u8>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiDeviceLimits",
        size_of::<RhiDeviceLimits>(),
        &[
            (
                offset_of!(RhiDeviceLimits, max_buffer_size_bytes),
                size_of::<u64>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_uniform_buffer_binding_size),
                size_of::<u64>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_storage_buffer_binding_size),
                size_of::<u64>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_texture_dimension_2d),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_texture_dimension_3d),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_texture_array_layers),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_compute_workgroup_size_x),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_compute_workgroup_size_y),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_compute_workgroup_size_z),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, max_bind_groups),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, min_uniform_buffer_offset_alignment),
                size_of::<u32>(),
            ),
            (
                offset_of!(RhiDeviceLimits, min_storage_buffer_offset_alignment),
                size_of::<u32>(),
            ),
            (offset_of!(RhiDeviceLimits, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiCapabilities",
        size_of::<RhiCapabilities>(),
        &[
            (
                offset_of!(RhiCapabilities, backend),
                size_of::<RhiBackendKind>(),
            ),
            (
                offset_of!(RhiCapabilities, supports_compute),
                size_of::<u8>(),
            ),
            (
                offset_of!(RhiCapabilities, supports_bindless),
                size_of::<u8>(),
            ),
            (
                offset_of!(RhiCapabilities, supports_mesh_shaders),
                size_of::<u8>(),
            ),
            (
                offset_of!(RhiCapabilities, supports_ray_tracing),
                size_of::<u8>(),
            ),
            (
                offset_of!(RhiCapabilities, supports_async_compute),
                size_of::<u8>(),
            ),
            (
                offset_of!(RhiCapabilities, supports_timestamps),
                size_of::<u8>(),
            ),
            (offset_of!(RhiCapabilities, reserved), size_of::<[u8; 6]>()),
            (
                offset_of!(RhiCapabilities, limits),
                size_of::<RhiDeviceLimits>(),
            ),
        ],
    );

    assert_no_implicit_padding(
        "RhiResourceCounts",
        size_of::<RhiResourceCounts>(),
        &[
            (offset_of!(RhiResourceCounts, buffers), size_of::<u32>()),
            (offset_of!(RhiResourceCounts, textures), size_of::<u32>()),
            (offset_of!(RhiResourceCounts, shaders), size_of::<u32>()),
            (offset_of!(RhiResourceCounts, pipelines), size_of::<u32>()),
            (offset_of!(RhiResourceCounts, bind_groups), size_of::<u32>()),
            (offset_of!(RhiResourceCounts, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "RhiLeakReport",
        size_of::<RhiLeakReport>(),
        &[
            (offset_of!(RhiLeakReport, live_bytes), size_of::<u64>()),
            (offset_of!(RhiLeakReport, peak_bytes), size_of::<u64>()),
            (offset_of!(RhiLeakReport, allocations), size_of::<u64>()),
            (offset_of!(RhiLeakReport, deallocations), size_of::<u64>()),
            (
                offset_of!(RhiLeakReport, invalid_handle_errors),
                size_of::<u64>(),
            ),
            (
                offset_of!(RhiLeakReport, counts),
                size_of::<RhiResourceCounts>(),
            ),
        ],
    );

    assert_no_implicit_padding(
        "RhiClearColor",
        size_of::<RhiClearColor>(),
        &[
            (offset_of!(RhiClearColor, r), size_of::<f32>()),
            (offset_of!(RhiClearColor, g), size_of::<f32>()),
            (offset_of!(RhiClearColor, b), size_of::<f32>()),
            (offset_of!(RhiClearColor, a), size_of::<f32>()),
        ],
    );
}

#[test]
fn rhi_vtable_header_alignment_and_rejection_invariants() {
    let ptr_size = size_of::<usize>();
    assert_eq!(align_of::<RhiCAbiVTable>(), ptr_size.max(4));
    assert_no_implicit_padding(
        "RhiCAbiVTable",
        size_of::<RhiCAbiVTable>(),
        &[
            (offset_of!(RhiCAbiVTable, abi_version), size_of::<u32>()),
            (offset_of!(RhiCAbiVTable, struct_size), size_of::<u32>()),
            (offset_of!(RhiCAbiVTable, user_data), ptr_size),
            (offset_of!(RhiCAbiVTable, destroy_device), ptr_size),
            (offset_of!(RhiCAbiVTable, get_capabilities), ptr_size),
            (offset_of!(RhiCAbiVTable, create_buffer), ptr_size),
            (offset_of!(RhiCAbiVTable, destroy_buffer), ptr_size),
            (offset_of!(RhiCAbiVTable, write_buffer), ptr_size),
            (offset_of!(RhiCAbiVTable, create_texture), ptr_size),
            (offset_of!(RhiCAbiVTable, destroy_texture), ptr_size),
            (offset_of!(RhiCAbiVTable, create_shader_module), ptr_size),
            (offset_of!(RhiCAbiVTable, destroy_shader_module), ptr_size),
            (offset_of!(RhiCAbiVTable, create_render_pipeline), ptr_size),
            (offset_of!(RhiCAbiVTable, create_compute_pipeline), ptr_size),
            (offset_of!(RhiCAbiVTable, destroy_pipeline), ptr_size),
            (offset_of!(RhiCAbiVTable, tracked_memory_bytes), ptr_size),
            (offset_of!(RhiCAbiVTable, live_resource_counts), ptr_size),
        ],
    );

    let valid = RhiCAbiVTable::empty();
    assert!(valid.is_header_valid());
    assert_eq!(valid.abi_version, RHI_C_ABI_VERSION);
    assert_eq!(valid.struct_size as usize, size_of::<RhiCAbiVTable>());

    let mut bad_version = valid;
    bad_version.abi_version = RHI_C_ABI_VERSION + 1;
    assert!(!bad_version.is_header_valid());

    let mut bad_size = valid;
    bad_size.struct_size = valid.struct_size.saturating_sub(4);
    assert!(!bad_size.is_header_valid());

    // Enum discriminant stability checks.
    assert_eq!(RhiStatus::Ok as u32, 0);
    assert_eq!(RhiStatus::InternalError as u32, 7);
    assert_eq!(RhiBackendKind::Null as u32, 0);
    assert_eq!(RhiBackendKind::Wgpu as u32, 1);
    assert_eq!(RhiBackendKind::Vulkan as u32, 2);
    assert_eq!(RhiBackendKind::Dx12 as u32, 3);
}

struct MockForeignRhiDevice {
    next_id: u32,
    counts: RhiResourceCounts,
    tracked_bytes: u64,
}

impl MockForeignRhiDevice {
    const fn new() -> Self {
        Self {
            next_id: 1,
            counts: RhiResourceCounts {
                buffers: 0,
                textures: 0,
                shaders: 0,
                pipelines: 0,
                bind_groups: 0,
                reserved: 0,
            },
            tracked_bytes: 0,
        }
    }

    fn alloc_raw(&mut self) -> RhiRawHandle {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        RhiRawHandle {
            index: id,
            generation: 1,
        }
    }
}

impl RhiDevice for MockForeignRhiDevice {
    fn capabilities(&self) -> RhiCapabilities {
        let mut caps = RhiCapabilities::null_default(RhiDeviceLimits::default());
        caps.backend = RhiBackendKind::Vulkan;
        caps
    }

    fn create_buffer(&mut self, desc: &RhiBufferDesc) -> EngineResult<BufferHandle> {
        self.counts.buffers = self.counts.buffers.saturating_add(1);
        self.tracked_bytes = self.tracked_bytes.saturating_add(desc.size_bytes);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn destroy_buffer(&mut self, handle: BufferHandle) -> EngineResult<()> {
        if to_raw_handle(handle).is_invalid() || self.counts.buffers == 0 {
            return Err(EngineError::NotFound("invalid buffer".into()));
        }
        self.counts.buffers = self.counts.buffers.saturating_sub(1);
        self.tracked_bytes = 0;
        Ok(())
    }

    fn write_buffer(
        &mut self,
        _handle: BufferHandle,
        _offset_bytes: u64,
        _data: &[u8],
    ) -> EngineResult<()> {
        Ok(())
    }

    fn create_texture(&mut self, _desc: &RhiTextureDesc) -> EngineResult<TextureHandle> {
        self.counts.textures = self.counts.textures.saturating_add(1);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn destroy_texture(&mut self, _handle: TextureHandle) -> EngineResult<()> {
        self.counts.textures = self.counts.textures.saturating_sub(1);
        Ok(())
    }

    fn create_shader_module(
        &mut self,
        _desc: &RhiShaderDesc,
        _code: &[u8],
        _entry_point: &str,
    ) -> EngineResult<ShaderHandle> {
        self.counts.shaders = self.counts.shaders.saturating_add(1);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn destroy_shader_module(&mut self, _handle: ShaderHandle) -> EngineResult<()> {
        self.counts.shaders = self.counts.shaders.saturating_sub(1);
        Ok(())
    }

    fn create_render_pipeline(&mut self, _desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle> {
        self.counts.pipelines = self.counts.pipelines.saturating_add(1);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn create_compute_pipeline(&mut self, _desc: &RhiPipelineDesc) -> EngineResult<PipelineHandle> {
        self.counts.pipelines = self.counts.pipelines.saturating_add(1);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn destroy_pipeline(&mut self, _handle: PipelineHandle) -> EngineResult<()> {
        self.counts.pipelines = self.counts.pipelines.saturating_sub(1);
        Ok(())
    }

    fn submit_commands(&mut self, _commands: &[RhiCommand]) -> EngineResult<()> {
        Ok(())
    }

    fn tracked_memory_bytes(&self) -> u64 {
        self.tracked_bytes
    }

    fn live_resource_counts(&self) -> RhiResourceCounts {
        self.counts
    }
}

fn run_rhi_round_trip(
    device: &mut dyn RhiDevice,
    expected_kind: RhiBackendKind,
) -> EngineResult<()> {
    assert_eq!(device.capabilities().backend, expected_kind);
    let buf = device.create_buffer(&RhiBufferDesc::new(
        64,
        RhiBufferUsage::VERTEX | RhiBufferUsage::COPY_DST,
    ))?;
    device.write_buffer(buf, 0, &[1, 2, 3, 4])?;
    let tex = device.create_texture(&RhiTextureDesc::new_2d(
        16,
        16,
        1,
        RhiTextureFormat::Rgba8Unorm,
        RhiTextureUsage::RENDER_ATTACHMENT,
    ))?;
    let code = b"@vertex fn vs_main() {}";
    let shader = device.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::VERTEX,
            RhiShaderFormat::Wgsl,
            code.len() as u64,
            7,
        ),
        code,
        "vs_main",
    )?;
    let pipe = device.create_render_pipeline(&RhiPipelineDesc::graphics(
        to_raw_handle(shader),
        RhiRawHandle::INVALID,
        RhiTextureFormat::Rgba8Unorm,
        RhiTextureFormat::Unknown,
        RhiCullMode::Back,
    ))?;
    device.submit_commands(&[
        RhiCommand::BeginRenderPass(pp_rhi::RhiRenderPassDesc {
            color_attachments: vec![pp_rhi::RhiColorAttachment {
                target: tex,
                load_op: RhiLoadOp::Clear,
                store_op: RhiStoreOp::Store,
                clear_color: RhiClearColor::BLACK,
            }],
            depth_attachment: None,
        }),
        RhiCommand::SetPipeline(pipe),
        RhiCommand::Draw {
            vertex_count: 3,
            instance_count: 1,
            first_vertex: 0,
            first_instance: 0,
        },
        RhiCommand::EndPass,
        RhiCommand::Barrier(RhiBarrierKind::FullPipeline),
    ])?;

    assert!(!device.live_resource_counts().is_empty());
    device.destroy_pipeline(pipe)?;
    device.destroy_shader_module(shader)?;
    device.destroy_texture(tex)?;
    device.destroy_buffer(buf)?;
    assert!(device.live_resource_counts().is_empty());
    assert_eq!(device.tracked_memory_bytes(), 0);
    Ok(())
}

#[test]
fn rhi_backends_are_swappable_via_trait_object() -> EngineResult<()> {
    let mut null_backend = NullRhiBackend::new();
    run_rhi_round_trip(&mut null_backend, RhiBackendKind::Null)?;
    null_backend.assert_no_leaks()?;

    let mut mock_foreign = MockForeignRhiDevice::new();
    run_rhi_round_trip(&mut mock_foreign, RhiBackendKind::Vulkan)?;
    Ok(())
}

extern "C" fn stub_destroy_device(_user_data: *mut core::ffi::c_void) {}
extern "C" fn stub_get_capabilities(
    _user_data: *const core::ffi::c_void,
    _out_caps: *mut RhiCapabilities,
) -> RhiStatus {
    RhiStatus::Ok
}
extern "C" fn stub_create_buffer(
    _user_data: *mut core::ffi::c_void,
    _desc: *const RhiBufferDesc,
    _out_handle: *mut RhiRawHandle,
) -> RhiStatus {
    RhiStatus::Unsupported
}
extern "C" fn stub_destroy_buffer(
    _user_data: *mut core::ffi::c_void,
    _handle: RhiRawHandle,
) -> RhiStatus {
    RhiStatus::InvalidHandle
}
extern "C" fn stub_write_buffer(
    _user_data: *mut core::ffi::c_void,
    _handle: RhiRawHandle,
    _offset_bytes: u64,
    _data_ptr: *const u8,
    _data_len: u64,
) -> RhiStatus {
    RhiStatus::InvalidHandle
}
extern "C" fn stub_create_texture(
    _user_data: *mut core::ffi::c_void,
    _desc: *const RhiTextureDesc,
    _out_handle: *mut RhiRawHandle,
) -> RhiStatus {
    RhiStatus::Unsupported
}
extern "C" fn stub_destroy_texture(
    _user_data: *mut core::ffi::c_void,
    _handle: RhiRawHandle,
) -> RhiStatus {
    RhiStatus::InvalidHandle
}
extern "C" fn stub_create_shader_module(
    _user_data: *mut core::ffi::c_void,
    _desc: *const RhiShaderDesc,
    _code_ptr: *const u8,
    _entry_ptr: *const u8,
    _out_handle: *mut RhiRawHandle,
) -> RhiStatus {
    RhiStatus::Unsupported
}
extern "C" fn stub_destroy_shader_module(
    _user_data: *mut core::ffi::c_void,
    _handle: RhiRawHandle,
) -> RhiStatus {
    RhiStatus::InvalidHandle
}
extern "C" fn stub_create_render_pipeline(
    _user_data: *mut core::ffi::c_void,
    _desc: *const RhiPipelineDesc,
    _out_handle: *mut RhiRawHandle,
) -> RhiStatus {
    RhiStatus::Unsupported
}
extern "C" fn stub_create_compute_pipeline(
    _user_data: *mut core::ffi::c_void,
    _desc: *const RhiPipelineDesc,
    _out_handle: *mut RhiRawHandle,
) -> RhiStatus {
    RhiStatus::Unsupported
}
extern "C" fn stub_destroy_pipeline(
    _user_data: *mut core::ffi::c_void,
    _handle: RhiRawHandle,
) -> RhiStatus {
    RhiStatus::InvalidHandle
}
extern "C" fn stub_tracked_memory_bytes(_user_data: *const core::ffi::c_void) -> u64 {
    0
}
extern "C" fn stub_live_resource_counts(
    _user_data: *const core::ffi::c_void,
    _out_counts: *mut RhiResourceCounts,
) -> RhiStatus {
    RhiStatus::Ok
}

#[test]
fn rhi_vtable_registers_all_14_slots_and_validates() -> EngineResult<()> {
    let mut table = RhiCAbiVTable::empty();
    assert!(!table.is_complete());
    assert!(matches!(
        table.validate(),
        Err(EngineError::InvalidArgument(_))
    ));

    table.destroy_device = Some(stub_destroy_device);
    table.get_capabilities = Some(stub_get_capabilities);
    table.create_buffer = Some(stub_create_buffer);
    table.destroy_buffer = Some(stub_destroy_buffer);
    table.write_buffer = Some(stub_write_buffer);
    table.create_texture = Some(stub_create_texture);
    table.destroy_texture = Some(stub_destroy_texture);
    table.create_shader_module = Some(stub_create_shader_module);
    table.destroy_shader_module = Some(stub_destroy_shader_module);
    table.create_render_pipeline = Some(stub_create_render_pipeline);
    table.create_compute_pipeline = Some(stub_create_compute_pipeline);
    table.destroy_pipeline = Some(stub_destroy_pipeline);
    table.tracked_memory_bytes = Some(stub_tracked_memory_bytes);
    table.live_resource_counts = Some(stub_live_resource_counts);

    assert!(table.is_complete());
    table.validate()?;

    let mut missing_slot = table;
    missing_slot.destroy_pipeline = None;
    assert!(!missing_slot.is_complete());
    assert!(missing_slot.validate().is_err());

    let mut bad_ver = table;
    bad_ver.abi_version = RHI_C_ABI_VERSION + 1;
    assert!(bad_ver.validate().is_err());

    let mut bad_sz = table;
    bad_sz.struct_size = bad_sz.struct_size.saturating_sub(8);
    assert!(bad_sz.validate().is_err());
    Ok(())
}
