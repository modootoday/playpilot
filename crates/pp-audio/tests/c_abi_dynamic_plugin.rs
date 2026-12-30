//! End-to-end dynamic C11 shared-library swap proof for `pp-audio` C-ABI v1.

#![cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use pp_audio::{
    AudioBackend, AudioBackendKind, AudioBus, AudioListener, CAbiAudioPlugin, NullAudioBackend,
    ReverbZone, SoundPlayDesc, SpatialParams,
};
use pp_base::{EngineError, EngineResult, Vec3};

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
            "playpilot_audio_plugin_{label}_{}_{nanos}",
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
    let out_path = out_dir.join(format!("pp_audio_ref.{ext}"));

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
    if !cfg!(windows) {
        cmd.arg("-lm");
    }

    let output = cmd
        .output()
        .map_err(|err| EngineError::Io(format!("failed to invoke {compiler}: {err}")))?;
    if !output.status.success() {
        return Err(EngineError::Internal(format!(
            "failed to compile reference C11 audio plugin with {compiler}:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(out_path)
}

fn verify_swappable_audio_backend(backend: &mut dyn AudioBackend) -> EngineResult<()> {
    backend.set_listener(AudioListener::new(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y));
    backend.set_reverb_zones(vec![ReverbZone::new(Vec3::ZERO, 20.0, 0.4, 1.5)?])?;
    backend.set_music_tension(0.8)?;

    let mut finite_desc = SoundPlayDesc::new_2d(101, AudioBus::Ui, 0.7);
    finite_desc.duration_sec = Some(0.1);
    let one_shot = backend.play(&finite_desc)?;

    let mut loop_desc = SoundPlayDesc::new_3d(
        202,
        AudioBus::Sfx,
        0.9,
        Vec3::new(3.0, 0.0, -4.0),
        SpatialParams::default(),
    );
    loop_desc.looping = true;
    let emitter = backend.play(&loop_desc)?;

    assert_eq!(backend.active_voice_count(), 2);
    assert!(backend.is_playing(one_shot));
    assert!(backend.is_playing(emitter));

    backend.set_voice_gain(emitter, 0.6)?;
    backend.set_voice_position(emitter, Vec3::new(-2.0, 0.0, -2.0))?;
    backend.set_paused(emitter, true)?;
    backend.set_paused(emitter, false)?;

    // Tick past the finite voice's duration so it expires cleanly.
    backend.tick(0.2)?;
    assert_eq!(backend.active_voice_count(), 1);
    assert!(!backend.is_playing(one_shot));
    assert!(backend.is_playing(emitter));

    // Explicit stop + double-stop rejection.
    backend.stop(emitter)?;
    assert!(matches!(
        backend.stop(emitter),
        Err(EngineError::NotFound(_))
    ));
    assert_eq!(backend.active_voice_count(), 0);
    Ok(())
}

#[test]
fn swaps_null_and_compiled_c_shared_library_behind_dyn_audio_backend() -> EngineResult<()> {
    let temp = TempDirGuard::new("swap")?;
    let lib_path = compile_ref_plugin(&temp.path)?;

    let mut null_backend = NullAudioBackend::new();
    verify_swappable_audio_backend(&mut null_backend)?;

    let mut plugin = CAbiAudioPlugin::load(&lib_path)?;
    assert_eq!(plugin.backend_kind(), AudioBackendKind::Plugin);
    assert!(plugin.vtable().is_complete());
    verify_swappable_audio_backend(&mut plugin)?;
    assert_eq!(plugin.foreign_active_voice_count(), 0);

    // Exercise live stereo PCM synthesis across the C-ABI boundary.
    let mut tone_desc = SoundPlayDesc::new_2d(440, AudioBus::Sfx, 0.5);
    tone_desc.looping = true;
    let tone = plugin.play(&tone_desc)?;
    assert_eq!(plugin.foreign_active_voice_count(), 1);

    let mut pcm = [0.0_f32; 128];
    plugin.mix_interleaved(&mut pcm)?;
    assert!(pcm.iter().all(|s| s.is_finite()));
    let peak = pcm.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
    assert!(peak > 0.05, "expected audible stereo PCM, got peak={peak}");

    // Muting master bus yields exact silence.
    plugin.mixer_mut().set_muted(AudioBus::Master, true);
    plugin.mix_interleaved(&mut pcm)?;
    assert!(pcm.iter().all(|&s| s == 0.0));
    plugin.mixer_mut().set_muted(AudioBus::Master, false);

    plugin.stop(tone)?;
    assert_eq!(plugin.foreign_active_voice_count(), 0);
    Ok(())
}

#[test]
fn rejects_missing_library_and_missing_symbol() -> EngineResult<()> {
    let temp = TempDirGuard::new("missing")?;
    let missing_path = temp.path.join("does_not_exist.dll");
    assert!(matches!(
        CAbiAudioPlugin::load(&missing_path),
        Err(EngineError::Io(_))
    ));

    let lib_path = compile_ref_plugin(&temp.path)?;
    assert!(matches!(
        CAbiAudioPlugin::load_with_symbol(&lib_path, "missing_entry_symbol"),
        Err(EngineError::NotFound(_))
    ));
    Ok(())
}
