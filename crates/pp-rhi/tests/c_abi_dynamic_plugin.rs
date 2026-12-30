//! End-to-end dynamic C11 shared-library swap proof for `pp-rhi` C-ABI v1.

#![cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use pp_base::{EngineError, EngineResult};
use pp_rhi::{
    CAbiRhiPlugin, NullRhiBackend, RhiBackendKind, RhiBarrierKind, RhiBufferDesc, RhiBufferUsage,
    RhiClearColor, RhiColorAttachment, RhiCommand, RhiCullMode, RhiDepthAttachment, RhiDevice,
    RhiIndexFormat, RhiLoadOp, RhiPipelineDesc, RhiRenderPassDesc, RhiShaderDesc, RhiShaderFormat,
    RhiShaderStage, RhiStoreOp, RhiTextureDesc, RhiTextureFormat, RhiTextureUsage, to_raw_handle,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> EngineResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "playpilot_rhi_plugin_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|err| EngineError::Io(format!("failed to create temp dir: {err}")))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn find_c_compiler() -> Option<&'static str> {
    let candidates: &[&str] = if cfg!(windows) {
        &["gcc", "clang"]
    } else {
        &["cc", "gcc", "clang"]
    };
    candidates.iter().copied().find(|tool| {
        Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

fn compile_ref_plugin(out_dir: &Path) -> EngineResult<PathBuf> {
    let compiler = find_c_compiler().ok_or_else(|| {
        EngineError::Internal("no C11 compiler (gcc/clang/cc) found in PATH".to_owned())
    })?;
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let include_dir = manifest_dir.join("include");
    let source_path = manifest_dir.join("testdata").join("c_plugin_ref.c");

    let ext = if cfg!(windows) {
        "dll"
    } else if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let out_path = out_dir.join(format!("pp_rhi_ref.{ext}"));

    let mut cmd = Command::new(compiler);
    cmd.arg("-std=c11")
        .arg("-O2")
        .arg("-Wall")
        .arg("-Wextra")
        .arg("-Werror")
        .arg("-shared");
    if !cfg!(windows) {
        cmd.arg("-fPIC");
    }
    cmd.arg("-I")
        .arg(&include_dir)
        .arg(&source_path)
        .arg("-o")
        .arg(&out_path);

    let output = cmd
        .output()
        .map_err(|err| EngineError::Io(format!("failed to invoke {compiler}: {err}")))?;
    if !output.status.success() {
        return Err(EngineError::Internal(format!(
            "failed to compile reference C11 RHI plugin with {compiler}:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(out_path)
}

fn verify_swappable_rhi_device(dev: &mut dyn RhiDevice) -> EngineResult<()> {
    let caps = dev.capabilities();
    assert_eq!(caps.supports_compute, 1);
    assert!(caps.limits.max_buffer_size_bytes >= 1024 * 1024);

    // 1. Allocate vertex, index, staging, and storage buffers and upload bytes.
    let vbuf = dev.create_buffer(&RhiBufferDesc::new(
        256,
        RhiBufferUsage::VERTEX | RhiBufferUsage::COPY_DST,
    ))?;
    let ibuf = dev.create_buffer(&RhiBufferDesc::new(
        128,
        RhiBufferUsage::INDEX | RhiBufferUsage::COPY_DST,
    ))?;
    let staging = dev.create_buffer(&RhiBufferDesc::new(
        256,
        RhiBufferUsage::COPY_SRC | RhiBufferUsage::COPY_DST,
    ))?;
    let storage = dev.create_buffer(&RhiBufferDesc::new(
        512,
        RhiBufferUsage::STORAGE | RhiBufferUsage::COPY_DST,
    ))?;
    dev.write_buffer(staging, 0, &[1, 2, 3, 4])?;
    assert_eq!(dev.live_resource_counts().buffers, 4);
    assert!(dev.tracked_memory_bytes() >= 256 + 128 + 256 + 512);

    // 2. Allocate color and depth render attachments.
    let color_tex = dev.create_texture(&RhiTextureDesc::new_2d(
        64,
        64,
        1,
        RhiTextureFormat::Rgba16Float,
        RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED,
    ))?;
    let depth_tex = dev.create_texture(&RhiTextureDesc::new_2d(
        64,
        64,
        1,
        RhiTextureFormat::Depth32Float,
        RhiTextureUsage::RENDER_ATTACHMENT | RhiTextureUsage::SAMPLED,
    ))?;
    assert_eq!(dev.live_resource_counts().textures, 2);

    // 3. Create vertex, fragment, and compute shaders plus render/compute pipelines.
    let vs_code =
        b"@vertex fn vs_main() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }";
    let fs_code = b"@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }";
    let cs_code = b"@compute @workgroup_size(1) fn cs_main() {}";

    let vs = dev.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::VERTEX,
            RhiShaderFormat::Wgsl,
            vs_code.len() as u64,
            "vs_main".len() as u32,
        ),
        vs_code,
        "vs_main",
    )?;
    let fs = dev.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::FRAGMENT,
            RhiShaderFormat::Wgsl,
            fs_code.len() as u64,
            "fs_main".len() as u32,
        ),
        fs_code,
        "fs_main",
    )?;
    let cs = dev.create_shader_module(
        &RhiShaderDesc::new(
            RhiShaderStage::COMPUTE,
            RhiShaderFormat::Wgsl,
            cs_code.len() as u64,
            "cs_main".len() as u32,
        ),
        cs_code,
        "cs_main",
    )?;
    assert_eq!(dev.live_resource_counts().shaders, 3);

    let gfx_pipe = dev.create_render_pipeline(&RhiPipelineDesc::graphics(
        to_raw_handle(vs),
        to_raw_handle(fs),
        RhiTextureFormat::Rgba16Float,
        RhiTextureFormat::Depth32Float,
        RhiCullMode::Back,
    ))?;
    let cmp_pipe = dev.create_compute_pipeline(&RhiPipelineDesc::compute(to_raw_handle(cs)))?;
    assert_eq!(dev.live_resource_counts().pipelines, 2);

    // 4. Submit a valid copy + graphics + compute command batch.
    let commands = [
        RhiCommand::CopyBufferToBuffer {
            src: staging,
            src_offset: 0,
            dst: vbuf,
            dst_offset: 0,
            size_bytes: 128,
        },
        RhiCommand::Barrier(RhiBarrierKind::BufferWriteToRead),
        RhiCommand::BeginRenderPass(RhiRenderPassDesc {
            color_attachments: vec![RhiColorAttachment {
                target: color_tex,
                load_op: RhiLoadOp::Clear,
                store_op: RhiStoreOp::Store,
                clear_color: RhiClearColor::BLACK,
            }],
            depth_attachment: Some(RhiDepthAttachment {
                target: depth_tex,
                load_op: RhiLoadOp::Clear,
                store_op: RhiStoreOp::Store,
                clear_depth: 1.0,
            }),
        }),
        RhiCommand::SetPipeline(gfx_pipe),
        RhiCommand::SetVertexBuffer {
            slot: 0,
            buffer: vbuf,
            offset_bytes: 0,
        },
        RhiCommand::SetIndexBuffer {
            buffer: ibuf,
            offset_bytes: 0,
            format: RhiIndexFormat::Uint32,
        },
        RhiCommand::Draw {
            vertex_count: 3,
            instance_count: 1,
            first_vertex: 0,
            first_instance: 0,
        },
        RhiCommand::DrawIndexed {
            index_count: 3,
            instance_count: 1,
            first_index: 0,
            base_vertex: 0,
            first_instance: 0,
        },
        RhiCommand::EndPass,
        RhiCommand::Barrier(RhiBarrierKind::TextureWriteToSampled),
        RhiCommand::BeginComputePass,
        RhiCommand::SetPipeline(cmp_pipe),
        RhiCommand::Dispatch {
            group_count_x: 4,
            group_count_y: 1,
            group_count_z: 1,
        },
        RhiCommand::EndPass,
    ];
    dev.submit_commands(&commands)?;

    // 5. Reject invalid command ordering and mismatched pipeline kinds.
    assert!(
        dev.submit_commands(&[RhiCommand::Draw {
            vertex_count: 3,
            instance_count: 1,
            first_vertex: 0,
            first_instance: 0,
        }])
        .is_err()
    );
    assert!(
        dev.submit_commands(&[
            RhiCommand::BeginRenderPass(RhiRenderPassDesc {
                color_attachments: vec![RhiColorAttachment {
                    target: color_tex,
                    load_op: RhiLoadOp::Load,
                    store_op: RhiStoreOp::Store,
                    clear_color: RhiClearColor::BLACK,
                }],
                depth_attachment: None,
            }),
            RhiCommand::SetPipeline(cmp_pipe),
            RhiCommand::EndPass,
        ])
        .is_err()
    );

    // 6. Destroy all resources, reject double-destroy, and confirm zero leaks.
    dev.destroy_pipeline(cmp_pipe)?;
    dev.destroy_pipeline(gfx_pipe)?;
    dev.destroy_shader_module(cs)?;
    dev.destroy_shader_module(fs)?;
    dev.destroy_shader_module(vs)?;
    dev.destroy_texture(depth_tex)?;
    dev.destroy_texture(color_tex)?;
    dev.destroy_buffer(storage)?;
    dev.destroy_buffer(staging)?;
    dev.destroy_buffer(ibuf)?;
    dev.destroy_buffer(vbuf)?;
    assert!(matches!(
        dev.destroy_buffer(vbuf),
        Err(EngineError::NotFound(_))
    ));
    assert!(dev.live_resource_counts().is_empty());
    assert_eq!(dev.tracked_memory_bytes(), 0);
    Ok(())
}

#[test]
fn swaps_null_and_compiled_c_shared_library_behind_dyn_rhi_device() -> EngineResult<()> {
    let temp = TempDirGuard::new("swap")?;
    let lib_path = compile_ref_plugin(&temp.path)?;

    let mut null_backend = NullRhiBackend::new();
    assert_eq!(null_backend.capabilities().backend, RhiBackendKind::Null);
    verify_swappable_rhi_device(&mut null_backend)?;
    null_backend.assert_no_leaks()?;

    let mut plugin = CAbiRhiPlugin::load(&lib_path)?;
    assert_eq!(plugin.capabilities().backend, RhiBackendKind::Vulkan);
    assert!(plugin.vtable().is_complete());
    assert_eq!(plugin.capabilities().supports_bindless, 1);
    verify_swappable_rhi_device(&mut plugin)?;

    assert_eq!(plugin.submission_count(), 1);
    plugin.assert_no_leaks()?;
    let leak = plugin.leak_report();
    assert!(leak.is_clean(), "expected clean leak report, got {leak:?}");
    assert_eq!(leak.allocations, leak.deallocations);
    assert_eq!(leak.invalid_handle_errors, 1);
    Ok(())
}

#[test]
fn rejects_missing_library_and_missing_symbol() -> EngineResult<()> {
    let temp = TempDirGuard::new("missing")?;
    let missing_path = temp.path.join("does_not_exist.dll");
    assert!(matches!(
        CAbiRhiPlugin::load(&missing_path),
        Err(EngineError::Io(_))
    ));

    let lib_path = compile_ref_plugin(&temp.path)?;
    assert!(matches!(
        CAbiRhiPlugin::load_with_symbol(&lib_path, "missing_entry_symbol"),
        Err(EngineError::NotFound(_))
    ));
    Ok(())
}
