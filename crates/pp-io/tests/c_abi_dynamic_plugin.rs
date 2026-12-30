//! End-to-end dynamic C11 shared-library swap proof for `pp-io` platform HAL C-ABI v1.

#![cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use pp_base::{EngineError, EngineResult};
use pp_io::{CAbiPlatformPlugin, HeadlessPlatformHal, PlatformBackendKind, PlatformHal};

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
            "playpilot_io_plugin_{label}_{}_{nanos}",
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
    let out_path = out_dir.join(format!("pp_platform_ref.{ext}"));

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
            "failed to compile reference C11 platform plugin with {compiler}:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(out_path)
}

fn verify_swappable_platform_hal(
    hal: &mut dyn PlatformHal,
    expected_backend: PlatformBackendKind,
) -> EngineResult<()> {
    let status = hal.status();
    assert_eq!(status.backend, expected_backend);
    assert!(status.is_initialized());
    assert!(status.is_online());
    assert!(status.is_cloud_enabled());
    assert!(!status.is_overlay_active());

    assert!(hal.unlock_achievement("first_boss")?);
    assert!(!hal.unlock_achievement("first_boss")?);
    assert!(hal.is_achievement_unlocked("first_boss"));

    hal.set_stat_i64("defeats", 3)?;
    assert_eq!(hal.add_stat_i64("defeats", 2)?, 5);
    assert_eq!(hal.get_stat_i64("defeats"), Some(5));

    // Exercise > 1 KiB payload to verify dynamic buffer retry on `OutOfCapacity`.
    let payload: Vec<u8> = (0..1536u32).map(|i| (i % 251) as u8).collect();
    hal.write_cloud_save("slot_0", &payload)?;
    assert!(hal.cloud_save_exists("slot_0"));
    assert_eq!(hal.read_cloud_save("slot_0")?, payload);
    assert!(hal.read_cloud_save("missing_slot").is_err());

    hal.set_rich_presence("status", "Exploring Ashen Gate")?;
    assert_eq!(
        hal.get_rich_presence("status"),
        Some("Exploring Ashen Gate")
    );

    hal.set_overlay_active(true);
    assert!(hal.is_overlay_active());
    assert!(hal.status().is_overlay_active());
    hal.set_overlay_active(false);
    assert!(!hal.is_overlay_active());
    Ok(())
}

#[test]
fn rejects_missing_library_and_missing_symbol() -> EngineResult<()> {
    let temp = TempDirGuard::new("missing")?;
    let missing = temp.path.join("no_such_plugin.dll");
    assert!(CAbiPlatformPlugin::load(&missing).is_err());

    let lib = compile_ref_plugin(&temp.path)?;
    assert!(CAbiPlatformPlugin::load_with_symbol(&lib, "no_such_symbol").is_err());
    Ok(())
}

#[test]
fn swaps_headless_and_compiled_c_shared_library_behind_dyn_platform_hal() -> EngineResult<()> {
    let temp = TempDirGuard::new("swap")?;
    let lib = compile_ref_plugin(&temp.path)?;

    let mut headless: Box<dyn PlatformHal> = Box::new(HeadlessPlatformHal::new());
    verify_swappable_platform_hal(&mut *headless, PlatformBackendKind::Headless)?;
    drop(headless);

    let mut plugin: Box<dyn PlatformHal> = Box::new(CAbiPlatformPlugin::load(&lib)?);
    verify_swappable_platform_hal(&mut *plugin, PlatformBackendKind::Steamworks)?;
    drop(plugin);
    Ok(())
}
