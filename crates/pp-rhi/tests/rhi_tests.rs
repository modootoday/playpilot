use core::mem::{align_of, size_of};

use pp_base::{EngineError, EngineResult};
use pp_rhi::{
    BindGroupHandle, BufferHandle, NullRhiBackend, PipelineHandle, RHI_C_ABI_VERSION,
    RhiBackendKind, RhiBarrierKind, RhiBufferDesc, RhiBufferUsage, RhiCAbiVTable, RhiCapabilities,
    RhiClearColor, RhiColorAttachment, RhiCommand, RhiCullMode, RhiDepthAttachment, RhiDevice,
    RhiDeviceLimits, RhiIndexFormat, RhiLoadOp, RhiPipelineDesc, RhiPrimitiveTopology,
    RhiRawHandle, RhiRenderPassDesc, RhiResourceCounts, RhiShaderDesc, RhiShaderFormat,
    RhiShaderStage, RhiStatus, RhiStoreOp, RhiTextureDesc, RhiTextureFormat, RhiTextureUsage,
    ShaderHandle, TextureHandle, from_raw_handle, invalid_raw_handle, to_raw_handle,
};

#[test]
fn c_abi_layouts_are_stable_and_explicitly_padded() {
    assert_eq!(size_of::<RhiStatus>(), 4);
    assert_eq!(align_of::<RhiStatus>(), 4);
    assert_eq!(size_of::<RhiBackendKind>(), 4);
    assert_eq!(size_of::<RhiTextureFormat>(), 4);
    assert_eq!(size_of::<RhiLoadOp>(), 4);
    assert_eq!(size_of::<RhiStoreOp>(), 4);
    assert_eq!(size_of::<RhiCullMode>(), 4);
    assert_eq!(size_of::<RhiPrimitiveTopology>(), 4);
    assert_eq!(size_of::<RhiShaderFormat>(), 4);
    assert_eq!(size_of::<RhiBufferUsage>(), 4);
    assert_eq!(size_of::<RhiTextureUsage>(), 4);
    assert_eq!(size_of::<RhiShaderStage>(), 4);

    assert_eq!(size_of::<RhiRawHandle>(), 8);
    assert_eq!(align_of::<RhiRawHandle>(), 4);

    assert_eq!(size_of::<RhiBufferDesc>(), 16);
    assert_eq!(align_of::<RhiBufferDesc>(), 8);

    assert_eq!(size_of::<RhiTextureDesc>(), 32);
    assert_eq!(align_of::<RhiTextureDesc>(), 4);

    assert_eq!(size_of::<RhiShaderDesc>(), 24);
    assert_eq!(align_of::<RhiShaderDesc>(), 8);

    assert_eq!(size_of::<RhiPipelineDesc>(), 44);
    assert_eq!(align_of::<RhiPipelineDesc>(), 4);

    assert_eq!(size_of::<RhiDeviceLimits>(), 64);
    assert_eq!(align_of::<RhiDeviceLimits>(), 8);

    assert_eq!(size_of::<RhiCapabilities>(), 80);
    assert_eq!(align_of::<RhiCapabilities>(), 8);

    assert_eq!(size_of::<RhiResourceCounts>(), 24);
    assert_eq!(align_of::<RhiResourceCounts>(), 4);

    // 4 + 4 + ptr + 14 nullable extern "C" fn pointers.
    let expected_vtable_size = 8 + size_of::<usize>() * 15;
    assert_eq!(size_of::<RhiCAbiVTable>(), expected_vtable_size);
    assert_eq!(align_of::<RhiCAbiVTable>(), align_of::<usize>());

    let vtable = RhiCAbiVTable::empty();
    assert_eq!(vtable.abi_version, RHI_C_ABI_VERSION);
    assert_eq!(vtable.struct_size as usize, expected_vtable_size);
    assert!(vtable.is_header_valid());
    assert!(vtable.user_data.is_null());

    // Handle<T> wrappers stay zero-cost 8-byte values.
    assert_eq!(size_of::<BufferHandle>(), 8);
    assert_eq!(size_of::<TextureHandle>(), 8);
    assert_eq!(size_of::<ShaderHandle>(), 8);
    assert_eq!(size_of::<PipelineHandle>(), 8);
    assert_eq!(size_of::<BindGroupHandle>(), 8);
}

#[test]
fn status_codes_and_raw_handle_sentinels_behave_correctly() {
    assert!(RhiStatus::Ok.is_ok());
    assert!(RhiStatus::Ok.into_result("ok").is_ok());
    assert!(!RhiStatus::InvalidHandle.is_ok());
    assert!(matches!(
        RhiStatus::InvalidArgument.into_result("bad"),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        RhiStatus::InvalidHandle.into_result("missing"),
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        RhiStatus::OutOfMemory.into_result("oom"),
        Err(EngineError::BudgetExceeded(_))
    ));
    assert!(matches!(
        RhiStatus::OutOfCapacity.into_result("full"),
        Err(EngineError::OutOfCapacity(_))
    ));
    assert!(invalid_raw_handle().is_invalid());
    let raw = RhiRawHandle {
        index: 5,
        generation: 2,
    };
    assert!(!raw.is_invalid());
    let typed: BufferHandle = from_raw_handle(raw);
    assert_eq!(to_raw_handle(typed), raw);
}

#[test]
fn buffer_lifecycle_writes_copies_and_memory_accounting() -> EngineResult<()> {
    let mut rhi = NullRhiBackend::new();
    let caps = rhi.capabilities();
    assert_eq!(caps.backend, RhiBackendKind::Null);
    assert_eq!(caps.supports_compute, 1);

    let src_desc = RhiBufferDesc::new(64, RhiBufferUsage::COPY_SRC | RhiBufferUsage::COPY_DST);
    let dst_desc = RhiBufferDesc::new(64, RhiBufferUsage::VERTEX | RhiBufferUsage::COPY_DST);
    let src = rhi.create_buffer(&src_desc)?;
    let dst = rhi.create_buffer(&dst_desc)?;
    assert_eq!(rhi.tracked_memory_bytes(), 128);
    assert_eq!(rhi.live_resource_counts().buffers, 2);

    let payload = [1u8, 2, 3, 4, 5, 6, 7, 8];
    rhi.write_buffer(src, 8, &payload)?;
    rhi.submit_commands(&[
        RhiCommand::CopyBufferToBuffer {
            src,
            src_offset: 8,
            dst,
            dst_offset: 16,
            size_bytes: payload.len() as u64,
        },
        RhiCommand::Barrier(RhiBarrierKind::BufferWriteToRead),
    ])?;

    let dst_shadow = rhi.read_buffer_shadow(dst)?;
    let Some(dst_bytes) = dst_shadow else {
        return Err(EngineError::Internal("expected shadow bytes".into()));
    };
    assert_eq!(&dst_bytes[16..24], &payload);

    // Overlapping self-copy must fail without mutating history.
    let history_before = rhi.command_history().len();
    let overlap_err = rhi.submit_commands(&[RhiCommand::CopyBufferToBuffer {
        src,
        src_offset: 0,
        dst: src,
        dst_offset: 4,
        size_bytes: 16,
    }]);
    assert!(matches!(overlap_err, Err(EngineError::InvalidArgument(_))));
    assert_eq!(rhi.command_history().len(), history_before);

    rhi.destroy_buffer(src)?;
    rhi.destroy_buffer(dst)?;
    rhi.assert_no_leaks()?;
    Ok(())
}

#[test]
fn double_destroy_and_stale_handles_are_rejected() -> EngineResult<()> {
    let mut rhi = NullRhiBackend::new();
    let buf = rhi.create_buffer(&RhiBufferDesc::new(
        32,
        RhiBufferUsage::UNIFORM | RhiBufferUsage::COPY_DST,
    ))?;
    rhi.destroy_buffer(buf)?;

    // Double destroy must fail and increment invalid handle counter.
    let err = rhi.destroy_buffer(buf);
    assert!(matches!(err, Err(EngineError::NotFound(_))));
    assert_eq!(rhi.invalid_handle_errors(), 1);

    // Slot reuse produces a new generation; old handle stays dead.
    let buf_reused = rhi.create_buffer(&RhiBufferDesc::new(
        64,
        RhiBufferUsage::UNIFORM | RhiBufferUsage::COPY_DST,
    ))?;
    assert_eq!(buf.index(), buf_reused.index());
    assert_ne!(buf.generation(), buf_reused.generation());
    assert!(matches!(
        rhi.write_buffer(buf, 0, &[1, 2, 3]),
        Err(EngineError::NotFound(_))
    ));
    assert_eq!(rhi.invalid_handle_errors(), 2);

    rhi.destroy_buffer(buf_reused)?;
    rhi.assert_no_leaks()?;
    Ok(())
}

#[test]
fn full_render_and_compute_submission_lifecycle() -> EngineResult<()> {
    let mut rhi = NullRhiBackend::new();

    let color = rhi.create_texture(&RhiTextureDesc::new_2d(
        64,
        64,
        1,
        RhiTextureFormat::Rgba8UnormSrgb,
        RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED,
    ))?;
    let depth = rhi.create_texture(&RhiTextureDesc::new_2d(
        64,
        64,
        1,
        RhiTextureFormat::Depth32Float,
        RhiTextureUsage::RENDER_ATTACHMENT,
    ))?;
    // 64 * 64 * 4 bytes each for color and depth.
    assert_eq!(rhi.tracked_memory_bytes(), 64 * 64 * 4 * 2);

    let vbo = rhi.create_buffer(&RhiBufferDesc::new(
        1024,
        RhiBufferUsage::VERTEX | RhiBufferUsage::COPY_DST,
    ))?;
    let ibo = rhi.create_buffer(&RhiBufferDesc::new(
        256,
        RhiBufferUsage::INDEX | RhiBufferUsage::COPY_DST,
    ))?;

    let vs_code =
        b"@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }";
    let fs_code = b"@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let cs_code = b"@compute @workgroup_size(8) fn cs_main() {}";

    let vs = rhi.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::VERTEX,
            RhiShaderFormat::Wgsl,
            vs_code.len() as u64,
            7,
        ),
        vs_code,
        "vs_main",
    )?;
    let fs = rhi.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::FRAGMENT,
            RhiShaderFormat::Wgsl,
            fs_code.len() as u64,
            7,
        ),
        fs_code,
        "fs_main",
    )?;
    let cs = rhi.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::COMPUTE,
            RhiShaderFormat::Wgsl,
            cs_code.len() as u64,
            7,
        ),
        cs_code,
        "cs_main",
    )?;

    let gfx_pipe = rhi.create_render_pipeline(&RhiPipelineDesc::graphics(
        to_raw_handle(vs),
        to_raw_handle(fs),
        RhiTextureFormat::Rgba8UnormSrgb,
        RhiTextureFormat::Depth32Float,
        RhiCullMode::Back,
    ))?;
    let cmp_pipe = rhi.create_compute_pipeline(&RhiPipelineDesc::compute(to_raw_handle(cs)))?;

    let (_, entry) = rhi.shader_fingerprint(vs)?;
    assert_eq!(entry, "vs_main");

    let commands = [
        RhiCommand::BeginComputePass,
        RhiCommand::SetPipeline(cmp_pipe),
        RhiCommand::Dispatch {
            group_count_x: 8,
            group_count_y: 8,
            group_count_z: 1,
        },
        RhiCommand::EndPass,
        RhiCommand::Barrier(RhiBarrierKind::ComputeToGraphics),
        RhiCommand::BeginRenderPass(RhiRenderPassDesc {
            color_attachments: vec![RhiColorAttachment {
                target: color,
                load_op: RhiLoadOp::Clear,
                store_op: RhiStoreOp::Store,
                clear_color: RhiClearColor::new(0.1, 0.2, 0.3, 1.0),
            }],
            depth_attachment: Some(RhiDepthAttachment {
                target: depth,
                load_op: RhiLoadOp::Clear,
                store_op: RhiStoreOp::Store,
                clear_depth: 1.0,
            }),
        }),
        RhiCommand::SetPipeline(gfx_pipe),
        RhiCommand::SetVertexBuffer {
            slot: 0,
            buffer: vbo,
            offset_bytes: 0,
        },
        RhiCommand::SetIndexBuffer {
            buffer: ibo,
            offset_bytes: 0,
            format: RhiIndexFormat::Uint16,
        },
        RhiCommand::Draw {
            vertex_count: 3,
            instance_count: 1,
            first_vertex: 0,
            first_instance: 0,
        },
        RhiCommand::DrawIndexed {
            index_count: 6,
            instance_count: 1,
            first_index: 0,
            base_vertex: 0,
            first_instance: 0,
        },
        RhiCommand::EndPass,
    ];
    rhi.submit_commands(&commands)?;
    assert_eq!(rhi.submission_count(), 1);
    assert_eq!(rhi.command_history().len(), commands.len());

    // Leak detection catches live allocations before cleanup.
    assert!(rhi.assert_no_leaks().is_err());

    // Mismatched pipeline type inside pass must be rejected.
    let bad_pass = rhi.submit_commands(&[
        RhiCommand::BeginComputePass,
        RhiCommand::SetPipeline(gfx_pipe),
        RhiCommand::EndPass,
    ]);
    assert!(matches!(bad_pass, Err(EngineError::InvalidArgument(_))));

    rhi.destroy_pipeline(gfx_pipe)?;
    rhi.destroy_pipeline(cmp_pipe)?;
    rhi.destroy_shader_module(vs)?;
    rhi.destroy_shader_module(fs)?;
    rhi.destroy_shader_module(cs)?;
    rhi.destroy_buffer(vbo)?;
    rhi.destroy_buffer(ibo)?;
    rhi.destroy_texture(color)?;
    rhi.destroy_texture(depth)?;
    rhi.assert_no_leaks()?;
    Ok(())
}

#[test]
fn leak_detection_and_validation_guard_limits() -> EngineResult<()> {
    let limits = RhiDeviceLimits {
        max_buffer_size_bytes: 1024,
        ..RhiDeviceLimits::default()
    };
    let mut rhi = NullRhiBackend::with_limits(limits);

    // Zero-sized, empty-usage, unknown-bit, and oversized buffers rejected.
    assert!(
        rhi.create_buffer(&RhiBufferDesc::new(0, RhiBufferUsage::VERTEX))
            .is_err()
    );
    assert!(
        rhi.create_buffer(&RhiBufferDesc::new(16, RhiBufferUsage::NONE))
            .is_err()
    );
    assert!(
        rhi.create_buffer(&RhiBufferDesc::new(16, RhiBufferUsage::from_bits(1 << 31)))
            .is_err()
    );
    assert!(matches!(
        rhi.create_buffer(&RhiBufferDesc::new(2048, RhiBufferUsage::STORAGE)),
        Err(EngineError::BudgetExceeded(_))
    ));

    // Compressed BC7 mip chain accounting check.
    let bc7_tex = rhi.create_texture(&RhiTextureDesc::new_2d(
        8,
        8,
        4,
        RhiTextureFormat::Bc7RgbaUnorm,
        RhiTextureUsage::SAMPLED | RhiTextureUsage::COPY_DST,
    ))?;
    // 8x8 -> 2x2 blocks (64B) + 4x4 -> 1x1 block (16B) + 2x2 -> 1x1 (16B) + 1x1 -> 1x1 (16B) = 112B.
    assert_eq!(rhi.tracked_memory_bytes(), 112);

    // Invalid texture usage / format rejected.
    assert!(
        rhi.create_texture(&RhiTextureDesc::new_2d(
            4,
            4,
            1,
            RhiTextureFormat::Unknown,
            RhiTextureUsage::SAMPLED,
        ))
        .is_err()
    );

    // Unclosed render pass rejected atomically.
    let unclosed = rhi.submit_commands(&[RhiCommand::BeginComputePass]);
    assert!(matches!(unclosed, Err(EngineError::InvalidArgument(_))));
    assert_eq!(rhi.submission_count(), 0);

    // Leak detector reports live texture before destroy.
    let leak_err = rhi.assert_no_leaks();
    assert!(leak_err.is_err());

    rhi.destroy_texture(bc7_tex)?;
    rhi.assert_no_leaks()?;
    Ok(())
}

#[test]
fn large_buffer_beyond_shadow_cap_tracks_memory_without_oom() -> EngineResult<()> {
    let mut rhi = NullRhiBackend::new();
    let big = rhi.create_buffer(&RhiBufferDesc::new(
        64 * 1024 * 1024,
        RhiBufferUsage::STORAGE | RhiBufferUsage::COPY_DST,
    ))?;
    assert_eq!(rhi.tracked_memory_bytes(), 64 * 1024 * 1024);
    assert!(rhi.read_buffer_shadow(big)?.is_none());
    rhi.write_buffer(big, 1024, &[0xAB; 16])?;
    rhi.destroy_buffer(big)?;
    rhi.assert_no_leaks()?;
    Ok(())
}

#[test]
fn excessive_mip_levels_are_rejected_without_spinning() -> EngineResult<()> {
    assert_eq!(
        RhiTextureFormat::Rgba8Unorm.estimate_bytes(1, 1, 1, 1, 1),
        Some(4)
    );
    assert!(
        RhiTextureFormat::Rgba8Unorm
            .estimate_bytes(1, 1, 1, 2, 1)
            .is_none()
    );
    assert!(
        RhiTextureFormat::Rgba8Unorm
            .estimate_bytes(1, 1, 1, u32::MAX, 1)
            .is_none()
    );
    assert!(
        RhiTextureFormat::Rgba8Unorm
            .estimate_bytes(4, 3, 1, 3, 1)
            .is_some()
    );
    assert!(
        RhiTextureFormat::Rgba8Unorm
            .estimate_bytes(4, 3, 1, 4, 1)
            .is_none()
    );

    let mut rhi = NullRhiBackend::new();
    let desc = RhiTextureDesc::new_2d(
        1,
        1,
        u32::MAX,
        RhiTextureFormat::Rgba8Unorm,
        RhiTextureUsage::SAMPLED,
    );
    let err = rhi.create_texture(&desc);
    assert!(matches!(err, Err(EngineError::InvalidArgument(_))));
    rhi.assert_no_leaks()?;
    Ok(())
}

#[test]
fn leak_report_tracks_200_resource_stress_and_double_destroy() -> EngineResult<()> {
    let mut rhi = NullRhiBackend::new();
    let buf_desc = RhiBufferDesc::new(128, RhiBufferUsage::VERTEX | RhiBufferUsage::COPY_DST);
    let tex_desc = RhiTextureDesc::new_2d(
        8,
        8,
        1,
        RhiTextureFormat::Rgba8Unorm,
        RhiTextureUsage::SAMPLED,
    );
    let code = b"@vertex fn vs_main() {}";
    let sh_desc = RhiShaderDesc::new(
        RhiShaderStage::VERTEX,
        RhiShaderFormat::Wgsl,
        code.len() as u64,
        7,
    );

    let mut bufs = Vec::with_capacity(50);
    let mut texs = Vec::with_capacity(50);
    let mut shs = Vec::with_capacity(50);
    let mut pipes = Vec::with_capacity(50);
    for _ in 0..50 {
        let b = rhi.create_buffer(&buf_desc)?;
        let t = rhi.create_texture(&tex_desc)?;
        let s = rhi.create_shader_module(&sh_desc, code, "vs_main")?;
        let p = rhi.create_render_pipeline(&RhiPipelineDesc::graphics(
            to_raw_handle(s),
            RhiRawHandle::INVALID,
            RhiTextureFormat::Rgba8Unorm,
            RhiTextureFormat::Unknown,
            RhiCullMode::Back,
        ))?;
        bufs.push(b);
        texs.push(t);
        shs.push(s);
        pipes.push(p);
    }

    let mid = rhi.leak_report();
    assert!(!mid.is_clean());
    assert_eq!(mid.allocations, 200);
    assert_eq!(mid.deallocations, 0);
    assert_eq!(mid.live_bytes, 50 * (128 + 8 * 8 * 4));
    assert_eq!(mid.peak_bytes, mid.live_bytes);

    let first_buf = bufs[0];
    for p in pipes {
        rhi.destroy_pipeline(p)?;
    }
    for s in shs {
        rhi.destroy_shader_module(s)?;
    }
    for t in texs {
        rhi.destroy_texture(t)?;
    }
    for b in bufs {
        rhi.destroy_buffer(b)?;
    }
    // Trigger one double-destroy invalid handle error.
    assert!(matches!(
        rhi.destroy_buffer(first_buf),
        Err(EngineError::NotFound(_))
    ));

    let end = rhi.leak_report();
    assert!(end.is_clean());
    assert_eq!(end.allocations, 200);
    assert_eq!(end.deallocations, 200);
    assert_eq!(end.invalid_handle_errors, 1);
    assert_eq!(end.peak_bytes, mid.peak_bytes);
    rhi.assert_no_leaks()?;
    Ok(())
}
