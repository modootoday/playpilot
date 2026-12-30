//! End-to-end dynamic C11 shared-library swap proof for `pp-physics` C-ABI v1.

#![cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};
use pp_physics::{
    BodyKind, BuiltinPhysicsWorld, CAbiPhysicsPlugin, CharacterMoveDesc, ColliderShapeDesc,
    FIXED_STEP_DT, HeightfieldDesc, PhysicsBackend, PhysicsBackendKind, PhysicsBodyDesc,
    from_raw_handle,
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
            "playpilot_physics_plugin_{label}_{}_{nanos}",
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
    let out_path = out_dir.join(format!("pp_physics_ref.{ext}"));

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
            "failed to compile reference C11 plugin with {compiler}:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(out_path)
}

fn verify_swappable_physics_backend(backend: &mut dyn PhysicsBackend) -> EngineResult<()> {
    // 1. Register flat heightfield covering [-10, 10] x [-10, 10] at y = 0.
    let hf_desc = HeightfieldDesc::new(DVec3::new(-10.0, 0.0, -10.0), 3, 3, 10.0, 10.0);
    let heights = vec![0.0_f32; 9];
    let hf = backend.add_heightfield(&hf_desc, &heights)?;

    // 2. Drop a dynamic sphere under gravity across 60 Hz steps onto the terrain.
    let dyn_desc = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(0.0, 4.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    );
    let ball = backend.create_body(&dyn_desc)?;
    for _ in 0..90 {
        let _ = backend.step(FIXED_STEP_DT)?;
    }
    let ball_pose = backend.get_body_pose(ball)?;
    assert!(
        ball_pose.position_dvec3().y < 1.5,
        "sphere should fall under gravity: {:?}",
        ball_pose.position
    );

    // 3. Create kinematic body and update target pose.
    let kin_desc = PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(5.0, 2.0, 0.0),
        ColliderShapeDesc::sphere(0.8),
    );
    let kin = backend.create_body(&kin_desc)?;
    backend.set_kinematic_target(kin, DVec3::new(3.0, 2.0, 0.0), Quat::IDENTITY)?;
    let _ = backend.step(FIXED_STEP_DT)?;
    let kin_pose = backend.get_body_pose(kin)?;
    assert!((kin_pose.position_dvec3().x - 3.0).abs() < 1.0e-5);

    // 4. Raycast hits the moved kinematic body.
    let ray_hit = backend
        .raycast(DVec3::new(3.0, 6.0, 0.0), Vec3::NEG_Y, 10.0)?
        .ok_or_else(|| {
            EngineError::Internal("expected raycast hit on kinematic body".to_owned())
        })?;
    assert_eq!(from_raw_handle(ray_hit.body), kin);
    assert!(ray_hit.distance.is_finite() && ray_hit.distance > 0.0);

    // 5. Capsule sweep hits the kinematic body unless ignored (stops above terrain heightfield).
    let sweep_hit = backend
        .sweep_capsule(
            DVec3::new(3.0, 6.0, 0.0),
            DVec3::new(3.0, 1.5, 0.0),
            0.4,
            0.3,
            None,
        )?
        .ok_or_else(|| EngineError::Internal("expected capsule sweep hit".to_owned()))?;
    assert_eq!(from_raw_handle(sweep_hit.body), kin);
    assert!(
        backend
            .sweep_capsule(
                DVec3::new(3.0, 6.0, 0.0),
                DVec3::new(3.0, 1.5, 0.0),
                0.4,
                0.3,
                Some(kin),
            )?
            .is_none()
    );

    // 6. Character controller move onto ground (within `step_height` snap range).
    let ch = backend.create_character(DVec3::new(-4.0, 0.95, 0.0), 0.5, 0.35)?;
    let move_res = backend.move_character(
        ch,
        &CharacterMoveDesc::new(Vec3::new(0.5, -0.25, 0.0), 0.5, 0.35, FIXED_STEP_DT),
    )?;
    assert!(move_res.is_grounded());
    assert!(
        (move_res.position_dvec3().y - 0.85).abs() < 0.05,
        "expected grounded center y near 0.85, got {:?}",
        move_res.position
    );

    // 7. Double destroy is rejected cleanly and cleanup leaves zero live handles.
    backend.destroy_body(ball)?;
    assert!(matches!(
        backend.destroy_body(ball),
        Err(EngineError::NotFound(_))
    ));
    backend.destroy_body(kin)?;
    backend.destroy_character(ch)?;
    backend.remove_heightfield(hf)?;
    assert!(
        backend.live_handle_counts().is_empty(),
        "expected zero live handles, got {:?}",
        backend.live_handle_counts()
    );
    Ok(())
}

#[test]
fn swaps_builtin_and_compiled_c_shared_library_behind_dyn_physics_backend() -> EngineResult<()> {
    let temp = TempDirGuard::new("swap")?;
    let lib_path = compile_ref_plugin(&temp.path)?;

    let mut builtin = BuiltinPhysicsWorld::new();
    assert_eq!(builtin.backend_kind(), PhysicsBackendKind::Null);
    verify_swappable_physics_backend(&mut builtin)?;

    let mut plugin = CAbiPhysicsPlugin::load(&lib_path)?;
    assert_eq!(plugin.backend_kind(), PhysicsBackendKind::Jolt);
    assert!(plugin.vtable().is_complete());
    verify_swappable_physics_backend(&mut plugin)?;

    let leak = plugin.leak_report();
    assert!(leak.is_clean(), "expected clean leak report, got {leak:?}");
    assert_eq!(leak.allocations, leak.deallocations);
    assert_eq!(leak.invalid_handle_errors, 1);
    Ok(())
}

#[test]
fn rejects_missing_library_missing_symbol_and_abi_mismatches() -> EngineResult<()> {
    let temp = TempDirGuard::new("errors")?;
    let missing = temp.path.join("does_not_exist.dll");
    assert!(matches!(
        CAbiPhysicsPlugin::load(&missing),
        Err(EngineError::Io(_))
    ));

    let lib_path = compile_ref_plugin(&temp.path)?;
    assert!(matches!(
        CAbiPhysicsPlugin::load_with_symbol(&lib_path, "missing_entry_point"),
        Err(EngineError::NotFound(_))
    ));
    assert!(matches!(
        CAbiPhysicsPlugin::load_with_symbol(&lib_path, "playpilot_physics_bad_version_vtable"),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        CAbiPhysicsPlugin::load_with_symbol(&lib_path, "playpilot_physics_bad_size_vtable"),
        Err(EngineError::InvalidArgument(_))
    ));
    Ok(())
}
