#![cfg(feature = "wgpu-backend")]
#![forbid(unsafe_code)]

use pp_base::EngineResult;
use pp_rhi::{
    RhiBarrierKind, RhiBufferDesc, RhiBufferUsage, RhiCommand, RhiDevice, RhiResourceCounts,
    RhiShaderDesc, RhiShaderFormat, RhiShaderStage, RhiTextureDesc, RhiTextureFormat,
    RhiTextureUsage, WgpuRhiBackend,
};

const MINIMAL_SHADER_WGSL: &str = r#"
@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i32(idx) - 1);
    let y = f32(i32(idx & 1u) * 2 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.2, 0.4, 0.8, 1.0);
}
"#;

#[test]
fn wgpu_backend_resource_lifecycle_and_memory_accounting() -> EngineResult<()> {
    let mut rhi = WgpuRhiBackend::new_headless()?;
    assert!(!rhi.adapter_name().is_empty());
    assert_eq!(rhi.capabilities().backend, rhi.backend_kind());
    assert_eq!(rhi.tracked_memory_bytes(), 0);
    assert_eq!(rhi.live_resource_counts(), RhiResourceCounts::default());

    let buf_desc = RhiBufferDesc::new(256, RhiBufferUsage::VERTEX | RhiBufferUsage::COPY_DST);
    let buffer = rhi.create_buffer(&buf_desc)?;
    rhi.write_buffer(buffer, 0, &[42u8; 64])?;

    let tex_desc = RhiTextureDesc::new_2d(
        64,
        64,
        1,
        RhiTextureFormat::Rgba8Unorm,
        RhiTextureUsage::SAMPLED | RhiTextureUsage::RENDER_ATTACHMENT,
    );
    let texture = rhi.create_texture(&tex_desc)?;

    let shader_desc = RhiShaderDesc::new(
        RhiShaderStage::VERTEX | RhiShaderStage::FRAGMENT,
        RhiShaderFormat::Wgsl,
        MINIMAL_SHADER_WGSL.len() as u64,
        "vs_main".len() as u32,
    );
    let shader =
        rhi.create_shader_module(&shader_desc, MINIMAL_SHADER_WGSL.as_bytes(), "vs_main")?;

    let expected_tex_bytes = 64u64 * 64 * 4;
    assert_eq!(rhi.tracked_memory_bytes(), 256 + expected_tex_bytes);
    assert!(rhi.tracked_memory_bytes() > 0);
    let counts = rhi.live_resource_counts();
    assert_eq!(counts.buffers, 1);
    assert_eq!(counts.textures, 1);
    assert_eq!(counts.shaders, 1);
    assert_eq!(counts.pipelines, 0);
    assert_eq!(counts.bind_groups, 0);

    // Empty and barrier-only command submissions succeed cleanly.
    rhi.submit_commands(&[])?;
    rhi.submit_commands(&[RhiCommand::Barrier(RhiBarrierKind::FullPipeline)])?;

    // Out-of-bounds and unaligned writes return Err without mutating live counts.
    assert!(rhi.write_buffer(buffer, 240, &[1u8; 32]).is_err());
    assert!(rhi.write_buffer(buffer, 1, &[1u8; 4]).is_err());
    assert!(rhi.write_buffer(buffer, 0, &[1u8; 3]).is_err());

    // Destroy all resources and verify zero tracked memory and counts.
    rhi.destroy_shader_module(shader)?;
    rhi.destroy_texture(texture)?;
    rhi.destroy_buffer(buffer)?;

    assert_eq!(rhi.tracked_memory_bytes(), 0);
    assert!(rhi.live_resource_counts().is_empty());

    // Double-destroy and stale-handle writes return Err.
    assert!(rhi.destroy_buffer(buffer).is_err());
    assert!(rhi.destroy_texture(texture).is_err());
    assert!(rhi.destroy_shader_module(shader).is_err());
    assert!(rhi.write_buffer(buffer, 0, &[1u8; 4]).is_err());
    assert!(
        rhi.submit_commands(&[RhiCommand::CopyBufferToBuffer {
            src: buffer,
            src_offset: 0,
            dst: buffer,
            dst_offset: 0,
            size_bytes: 4,
        }])
        .is_err()
    );

    // Unsupported shader format returns Err cleanly.
    let bad_shader_desc = RhiShaderDesc::new(
        RhiShaderStage::VERTEX,
        RhiShaderFormat::Spirv,
        4,
        "main".len() as u32,
    );
    assert!(
        rhi.create_shader_module(&bad_shader_desc, &[0, 0, 0, 0], "main")
            .is_err()
    );

    Ok(())
}
