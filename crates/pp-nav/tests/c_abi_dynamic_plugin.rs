//! Native C11 navigation loader and trait-object swap tests.
#![cfg(all(
    feature = "c-abi-plugin",
    any(windows, unix),
    not(target_arch = "wasm32")
))]
#![expect(unsafe_code, reason = "load only the test's own compiled C11 fixture")]

use pp_base::{EngineError, EngineResult, Vec3};
use pp_nav::{
    CAbiNavPlugin, NavBackend, NavBackendKind, NavBuildConfig, build_navmesh_from_triangles,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> EngineResult<Self> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| EngineError::Internal(e.to_string()))?
            .as_nanos();
        Self::with_stamp(stamp)
    }

    fn with_stamp(stamp: u128) -> EngineResult<Self> {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        for _ in 0..16 {
            let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "pp-nav-plugin-{}-{stamp}-{seq}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(EngineError::Io(e.to_string())),
            }
        }
        Err(EngineError::Io(
            "temporary plugin directory allocation exhausted".to_owned(),
        ))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if let (Ok(root), Ok(path)) = (std::env::temp_dir().canonicalize(), self.0.canonicalize())
            && path.parent() == Some(root.as_path())
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("pp-nav-plugin-"))
        {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[test]
fn temp_dirs_are_unique_with_identical_parallel_timestamps() -> EngineResult<()> {
    // Model a coarse clock: every allocation uses exactly the same timestamp.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| EngineError::Internal(e.to_string()))?
        .as_nanos();
    let barrier = std::sync::Barrier::new(4);
    let dirs = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    (0..8)
                        .map(|_| Temp::with_stamp(stamp))
                        .collect::<EngineResult<Vec<_>>>()
                })
            })
            .collect();
        let mut dirs = Vec::new();
        for worker in workers {
            dirs.extend(worker.join().map_err(|_| {
                EngineError::Internal("temporary directory worker panicked".to_owned())
            })??);
        }
        Ok::<_, EngineError>(dirs)
    })?;
    let paths: std::collections::BTreeSet<_> = dirs.iter().map(|dir| &dir.0).collect();
    assert_eq!(paths.len(), 32);
    assert!(paths.iter().all(|path| path.is_dir()));
    Ok(())
}

fn compile(dir: &Path) -> EngineResult<PathBuf> {
    let compiler = ["cc", "gcc", "clang"]
        .into_iter()
        .find(|tool| {
            Command::new(tool)
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .ok_or_else(|| EngineError::Internal("C11 compiler unavailable".to_owned()))?;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ext = if cfg!(windows) {
        "dll"
    } else if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let output = dir.join(format!("pp_nav_ref.{ext}"));
    let mut cmd = Command::new(compiler);
    cmd.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-shared"]);
    if !cfg!(windows) {
        cmd.arg("-fPIC");
    }
    let result = cmd
        .arg("-I")
        .arg(root.join("include"))
        .arg(root.join("testdata/c_plugin_ref.c"))
        .arg("-o")
        .arg(&output)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    if !result.status.success() {
        return Err(EngineError::Internal(format!(
            "C11 compilation failed: {}",
            String::from_utf8_lossy(&result.stderr)
        )));
    }
    Ok(output)
}

fn query(backend: &dyn NavBackend) -> EngineResult<()> {
    assert_eq!(backend.poly_count(), 2);
    let (poly, p) = backend
        .find_nearest_poly(Vec3::new(0.5, 0.2, 1.0), 2.0)
        .ok_or_else(|| EngineError::NotFound("nearest".to_owned()))?;
    assert!((p - Vec3::new(0.5, 0.0, 1.0)).length() < 1e-4);
    assert_eq!(backend.sample_height(poly, p), Some(0.0));
    assert!(
        backend
            .find_nearest_poly(Vec3::new(0.5, 4.0, 1.0), 0.1)
            .is_none()
    );
    assert!(backend.sample_height(99, p).is_none());
    assert!(
        backend
            .find_nearest_poly(Vec3::splat(f32::NAN), 1.0)
            .is_none()
    );
    let start = Vec3::new(0.5, 0.0, 0.5);
    let goal = Vec3::new(3.5, 0.0, 3.5);
    let path = backend.find_path(start, goal)?;
    assert_eq!(path.first(), Some(&start));
    assert_eq!(path.last(), Some(&goal));
    assert!(backend.find_path(Vec3::splat(f32::NAN), goal).is_err());
    Ok(())
}

#[test]
fn missing_library_and_symbol_fail() -> EngineResult<()> {
    let dir = Temp::new()?;
    let file = compile(&dir.0)?;
    // SAFETY: Missing path cannot load executable code; existing path is only our C11 fixture.
    unsafe {
        assert!(CAbiNavPlugin::load(dir.0.join("absent.dll")).is_err());
        assert!(CAbiNavPlugin::load_with_symbol(&file, "no_such_symbol").is_err());
    }
    Ok(())
}

#[test]
fn builtin_and_native_plugin_swap_behind_dyn_nav_backend() -> EngineResult<()> {
    let dir = Temp::new()?;
    let file = compile(&dir.0)?;
    let points = [
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 4.0),
        Vec3::new(4.0, 0.0, 4.0),
        Vec3::new(4.0, 0.0, 0.0),
    ];
    let builtin =
        build_navmesh_from_triangles(&points, &[0, 1, 2, 0, 2, 3], NavBuildConfig::default())?;
    let mut backend: Box<dyn NavBackend> = Box::new(builtin.clone());
    query(&*backend)?;
    // SAFETY: This path is the private temporary fixture compiled from the matching header.
    let plugin = unsafe { CAbiNavPlugin::load(&file)? };
    assert_eq!(plugin.backend_kind(), NavBackendKind::Recast);
    backend = Box::new(plugin);
    query(&*backend)?;
    std::thread::scope(|scope| {
        let b = &*backend;
        let a = scope.spawn(move || query(b));
        let b = scope.spawn(move || query(b));
        a.join()
            .map_err(|_| EngineError::Internal("query thread panicked".to_owned()))??;
        b.join()
            .map_err(|_| EngineError::Internal("query thread panicked".to_owned()))??;
        Ok::<(), EngineError>(())
    })?;
    drop(backend);
    backend = Box::new(builtin);
    query(&*backend)?;
    Ok(())
}

#[test]
fn malformed_foreign_tags_and_result_counts_fail_closed() -> EngineResult<()> {
    let dir = Temp::new()?;
    let file = compile(&dir.0)?;
    // SAFETY: All alternate constructor symbols belong to the same trusted C11 fixture
    // and deliberately return malformed data without violating pointer/buffer invariants.
    unsafe {
        assert!(CAbiNavPlugin::load_with_symbol(&file, "playpilot_nav_test_bad_kind").is_err());
        for symbol in [
            "playpilot_nav_test_bad_status",
            "playpilot_nav_test_bad_count",
        ] {
            let plugin = CAbiNavPlugin::load_with_symbol(&file, symbol)?;
            assert!(plugin.find_path(Vec3::ZERO, Vec3::ONE).is_err());
        }
    }
    // On Windows, a still-mapped DLL cannot be removed. This also verifies the
    // validation-failure and success paths relinquish their OS module handles.
    fs::remove_file(file).map_err(|e| EngineError::Io(e.to_string()))?;
    Ok(())
}

#[test]
fn context_destroyed_once_on_success_and_failed_initialization_and_retry_bounded()
-> EngineResult<()> {
    let dir = Temp::new()?;
    let file = compile(&dir.0)?;
    // SAFETY: Each constructor is from the controlled C11 fixture. Alternate
    // constructors return deliberately invalid data but obey native ownership.
    unsafe {
        let observer = CAbiNavPlugin::load_with_symbol(&file, "playpilot_nav_test_observer")?;
        assert_eq!(observer.poly_count(), 0);
        drop(CAbiNavPlugin::load(&file)?);
        assert_eq!(observer.poly_count(), 1);
        for (index, symbol) in [
            "playpilot_nav_test_bad_kind",
            "playpilot_nav_test_bad_version",
            "playpilot_nav_test_bad_size",
            "playpilot_nav_test_bad_table_version",
            "playpilot_nav_test_missing_callback",
            "playpilot_nav_test_failed_create",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(CAbiNavPlugin::load_with_symbol(&file, symbol).is_err());
            assert_eq!(observer.poly_count(), index + 2);
        }
        assert!(CAbiNavPlugin::load_with_symbol(&file, "playpilot_nav_test_null_ctx").is_err());
        assert!(
            CAbiNavPlugin::load_with_symbol(&file, "playpilot_nav_test_missing_destroy").is_err()
        );
        assert_eq!(observer.poly_count(), 7);
        let retry = CAbiNavPlugin::load_with_symbol(&file, "playpilot_nav_test_retry")?;
        let path = retry.find_path(Vec3::ZERO, Vec3::ONE)?;
        assert_eq!(path.len(), 64);
        assert_eq!(path.first(), Some(&Vec3::ZERO));
        assert_eq!(path.last(), Some(&Vec3::ONE));
        drop(retry);
        assert_eq!(observer.poly_count(), 8);
        let huge = CAbiNavPlugin::load_with_symbol(&file, "playpilot_nav_test_huge")?;
        assert!(huge.find_path(Vec3::ZERO, Vec3::ONE).is_err());
        drop(huge);
        assert_eq!(observer.poly_count(), 9);
        drop(observer);
    }
    fs::remove_file(file).map_err(|e| EngineError::Io(e.to_string()))?;
    Ok(())
}
