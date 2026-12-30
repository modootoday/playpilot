//! Dynamic OS shared-library loader for foreign C-ABI `pp-physics` plug-ins.
//!
//! All `unsafe` FFI code inside `pp-physics` is strictly isolated in this module
//! behind the opt-in `c-abi-plugin` Cargo feature; default builds keep
//! `#![forbid(unsafe_code)]`.

#![expect(
    unsafe_code,
    reason = "dynamic OS shared-library loading and foreign C-ABI vtable dispatch"
)]

use std::collections::HashSet;
use std::path::Path;

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};

use crate::abi::{
    BodyKind, CharacterMoveDesc, CharacterMoveResult, ColliderShapeDesc, HeightfieldDesc,
    PhysicsBackendKind, PhysicsBodyDesc, PhysicsBodyPose, PhysicsCAbiVTable, PhysicsHandleCounts,
    PhysicsLeakReport, PhysicsRawHandle, PhysicsStatus, RaycastHit, SweepHit,
};
use crate::backend::PhysicsBackend;
use crate::handles::{BodyHandle, CharacterHandle, ColliderHandle, from_raw_handle, to_raw_handle};

/// Default exported C entry point symbol resolved inside physics plug-in libraries.
pub const PHYSICS_PLUGIN_CREATE_SYMBOL: &str = "playpilot_physics_create_vtable";

/// C entry point signature exported by dynamic `pp-physics` plug-in libraries.
pub type PhysicsPluginCreateFn =
    unsafe extern "C" fn(out_vtable: *mut PhysicsCAbiVTable) -> PhysicsStatus;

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
                    "failed to load physics plugin library '{}'",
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
                    "missing symbol '{name}' in physics plugin library"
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
                    "physics plugin path '{}' contains NUL",
                    path.display()
                ))
            })?;
            // SAFETY: `cpath` is a valid NUL-terminated filesystem path.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load physics plugin library '{}'",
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
                    "missing symbol '{name}' in physics plugin library"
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

/// Live foreign physics backend loaded dynamically from an OS shared library
/// (`.dll` / `.so` / `.dylib`) conforming to [`PhysicsCAbiVTable`].
pub struct CAbiPhysicsPlugin {
    vtable: PhysicsCAbiVTable,
    characters: HashSet<PhysicsRawHandle>,
    heightfields: HashSet<PhysicsRawHandle>,
    allocations: u64,
    deallocations: u64,
    invalid_handle_errors: u64,
    // Declared last so `destroy_world` executes strictly before unloading the OS module.
    _library: os_lib::SharedLibrary,
}

// SAFETY: `PhysicsBackend` requires exclusive `&mut self` access for mutation and
// `CAbiPhysicsPlugin` owns both its foreign `user_data` world pointer and OS library handle.
unsafe impl Send for CAbiPhysicsPlugin {}

impl CAbiPhysicsPlugin {
    /// Loads a physics plug-in library and resolves [`PHYSICS_PLUGIN_CREATE_SYMBOL`].
    pub fn load(path: impl AsRef<Path>) -> EngineResult<Self> {
        Self::load_with_symbol(path, PHYSICS_PLUGIN_CREATE_SYMBOL)
    }

    /// Loads a physics plug-in library and resolves a custom C entry point `symbol`.
    pub fn load_with_symbol(path: impl AsRef<Path>, symbol: &str) -> EngineResult<Self> {
        let library = os_lib::SharedLibrary::open(path.as_ref())?;
        let sym = library.symbol(symbol)?;
        // SAFETY: The symbol conforms to `PhysicsPluginCreateFn` per the PlayPilot C-ABI v1 contract.
        let create_fn: PhysicsPluginCreateFn = unsafe { core::mem::transmute(sym) };

        let mut vtable = PhysicsCAbiVTable::empty();
        // SAFETY: `out_vtable` points to a valid, writable `PhysicsCAbiVTable` on the stack.
        let status = unsafe { create_fn(&mut vtable) };
        status.into_result("physics plugin create_vtable failed")?;

        if let Err(err) = vtable.validate() {
            if let Some(destroy) = vtable.destroy_world
                && !vtable.user_data.is_null()
            {
                // SAFETY: `destroy_world` and `user_data` were returned by `create_fn`.
                unsafe { destroy(vtable.user_data) };
            }
            return Err(err);
        }

        if vtable.user_data.is_null() {
            return Err(EngineError::Internal(
                "physics plugin returned a null user_data world pointer".to_owned(),
            ));
        }

        Ok(Self {
            vtable,
            characters: HashSet::new(),
            heightfields: HashSet::new(),
            allocations: 0,
            deallocations: 0,
            invalid_handle_errors: 0,
            _library: library,
        })
    }

    /// Returns a read-only view of the validated [`PhysicsCAbiVTable`].
    #[inline]
    pub const fn vtable(&self) -> &PhysicsCAbiVTable {
        &self.vtable
    }

    /// Returns cumulative allocation, deallocation, and live handle counts.
    pub fn leak_report(&self) -> PhysicsLeakReport {
        PhysicsLeakReport {
            allocations: self.allocations,
            deallocations: self.deallocations,
            invalid_handle_errors: self.invalid_handle_errors,
            counts: self.live_handle_counts(),
        }
    }

    fn call_create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<PhysicsRawHandle> {
        let Some(create_body) = self.vtable.create_body else {
            return Err(EngineError::Internal("missing create_body slot".to_owned()));
        };
        let mut raw = PhysicsRawHandle::INVALID;
        // SAFETY: `self.vtable` is validated and `desc`/`raw` point to live aligned structs.
        let status = unsafe { create_body(self.vtable.user_data, desc, &mut raw) };
        status.into_result("plugin create_body failed")?;
        if raw.is_invalid() {
            return Err(EngineError::Internal(
                "plugin create_body returned invalid handle".to_owned(),
            ));
        }
        self.allocations = self.allocations.saturating_add(1);
        Ok(raw)
    }

    fn call_destroy_body(&mut self, raw: PhysicsRawHandle) -> EngineResult<()> {
        let Some(destroy_body) = self.vtable.destroy_body else {
            return Err(EngineError::Internal(
                "missing destroy_body slot".to_owned(),
            ));
        };
        // SAFETY: `self.vtable` is validated and `raw` is passed by value.
        let status = unsafe { destroy_body(self.vtable.user_data, raw) };
        if status == PhysicsStatus::InvalidHandle {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
        }
        status.into_result("plugin destroy_body failed")?;
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }
}

impl Drop for CAbiPhysicsPlugin {
    fn drop(&mut self) {
        if let Some(destroy_world) = self.vtable.destroy_world
            && !self.vtable.user_data.is_null()
        {
            // SAFETY: Destroy the foreign world strictly before `_library` unloads the OS module.
            unsafe { destroy_world(self.vtable.user_data) };
            self.vtable.user_data = core::ptr::null_mut();
        }
    }
}

impl PhysicsBackend for CAbiPhysicsPlugin {
    fn backend_kind(&self) -> PhysicsBackendKind {
        PhysicsBackendKind::Jolt
    }

    fn create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<BodyHandle> {
        desc.validate()?;
        let raw = self.call_create_body(desc)?;
        Ok(from_raw_handle(raw))
    }

    fn destroy_body(&mut self, handle: BodyHandle) -> EngineResult<()> {
        let raw = to_raw_handle(handle);
        self.call_destroy_body(raw)
    }

    fn get_body_pose(&self, handle: BodyHandle) -> EngineResult<PhysicsBodyPose> {
        let Some(get_body_pose) = self.vtable.get_body_pose else {
            return Err(EngineError::Internal(
                "missing get_body_pose slot".to_owned(),
            ));
        };
        let mut pose = PhysicsBodyPose {
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            linear_velocity: [0.0; 3],
            grounded: 0,
            reserved: [0; 3],
        };
        // SAFETY: `self.vtable` is validated and `pose` points to a valid writable struct.
        let status =
            unsafe { get_body_pose(self.vtable.user_data, to_raw_handle(handle), &mut pose) };
        status.into_result("plugin get_body_pose failed")?;
        Ok(pose)
    }

    fn set_kinematic_target(
        &mut self,
        handle: BodyHandle,
        position: DVec3,
        rotation: Quat,
    ) -> EngineResult<()> {
        if !position.is_finite() || !rotation.is_finite() {
            return Err(EngineError::InvalidArgument(
                "kinematic target must be finite".to_owned(),
            ));
        }
        let Some(set_target) = self.vtable.set_kinematic_target else {
            return Err(EngineError::Internal(
                "missing set_kinematic_target slot".to_owned(),
            ));
        };
        let pos = [position.x, position.y, position.z];
        let rot = rotation.normalize().to_array();
        // SAFETY: `pos` and `rot` point to initialized arrays of 3 `f64` and 4 `f32`.
        let status = unsafe {
            set_target(
                self.vtable.user_data,
                to_raw_handle(handle),
                pos.as_ptr(),
                rot.as_ptr(),
            )
        };
        status.into_result("plugin set_kinematic_target failed")
    }

    fn step(&mut self, dt: f32) -> EngineResult<u32> {
        if !dt.is_finite() || dt < 0.0 {
            return Err(EngineError::InvalidArgument(
                "physics step dt must be finite and non-negative".to_owned(),
            ));
        }
        let Some(step_fn) = self.vtable.step else {
            return Err(EngineError::Internal("missing step slot".to_owned()));
        };
        let mut substeps = 0u32;
        // SAFETY: `substeps` points to a valid writable `u32`.
        let status = unsafe { step_fn(self.vtable.user_data, dt, &mut substeps) };
        status.into_result("plugin step failed")?;
        Ok(substeps)
    }

    fn raycast(
        &self,
        origin: DVec3,
        direction: Vec3,
        max_distance: f32,
    ) -> EngineResult<Option<RaycastHit>> {
        if !origin.is_finite()
            || !direction.is_finite()
            || !max_distance.is_finite()
            || max_distance <= 0.0
        {
            return Err(EngineError::InvalidArgument(
                "raycast parameters must be finite with max_distance > 0".to_owned(),
            ));
        }
        let Some(raycast_fn) = self.vtable.raycast else {
            return Err(EngineError::Internal("missing raycast slot".to_owned()));
        };
        let orig = [origin.x, origin.y, origin.z];
        let dir = direction.to_array();
        let mut hit = RaycastHit {
            body: PhysicsRawHandle::INVALID,
            distance: 0.0,
            reserved0: 0,
            point: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            reserved1: 0,
        };
        let mut has_hit = 0u8;
        // SAFETY: All pointers reference valid stack storage with matching C-ABI layout.
        let status = unsafe {
            raycast_fn(
                self.vtable.user_data,
                orig.as_ptr(),
                dir.as_ptr(),
                max_distance,
                &mut hit,
                &mut has_hit,
            )
        };
        status.into_result("plugin raycast failed")?;
        Ok((has_hit != 0).then_some(hit))
    }

    fn sweep_capsule(
        &self,
        start: DVec3,
        end: DVec3,
        half_height: f32,
        radius: f32,
        ignore_body: Option<BodyHandle>,
    ) -> EngineResult<Option<SweepHit>> {
        if !start.is_finite()
            || !end.is_finite()
            || !half_height.is_finite()
            || !radius.is_finite()
            || radius <= 0.0
            || half_height < 0.0
        {
            return Err(EngineError::InvalidArgument(
                "sweep_capsule parameters must be finite with valid capsule dimensions".to_owned(),
            ));
        }
        let Some(sweep_fn) = self.vtable.sweep_capsule else {
            return Err(EngineError::Internal(
                "missing sweep_capsule slot".to_owned(),
            ));
        };
        let s = [start.x, start.y, start.z];
        let e = [end.x, end.y, end.z];
        let ignore = ignore_body
            .map(to_raw_handle)
            .unwrap_or(PhysicsRawHandle::INVALID);
        let mut hit = SweepHit {
            body: PhysicsRawHandle::INVALID,
            fraction: 0.0,
            distance: 0.0,
            point: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            reserved: 0,
        };
        let mut has_hit = 0u8;
        // SAFETY: All pointers reference valid stack storage with matching C-ABI layout.
        let status = unsafe {
            sweep_fn(
                self.vtable.user_data,
                s.as_ptr(),
                e.as_ptr(),
                half_height,
                radius,
                ignore,
                &mut hit,
                &mut has_hit,
            )
        };
        status.into_result("plugin sweep_capsule failed")?;
        Ok((has_hit != 0).then_some(hit))
    }

    fn create_character(
        &mut self,
        position: DVec3,
        half_height: f32,
        radius: f32,
    ) -> EngineResult<CharacterHandle> {
        let desc = PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            position,
            ColliderShapeDesc::capsule(half_height, radius),
        );
        desc.validate()?;
        let raw = self.call_create_body(&desc)?;
        self.characters.insert(raw);
        Ok(from_raw_handle(raw))
    }

    fn destroy_character(&mut self, handle: CharacterHandle) -> EngineResult<()> {
        let raw = to_raw_handle(handle);
        if !self.characters.remove(&raw) {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(
                "unknown or already-destroyed character handle".to_owned(),
            ));
        }
        self.call_destroy_body(raw)
    }

    fn move_character(
        &mut self,
        handle: CharacterHandle,
        desc: &CharacterMoveDesc,
    ) -> EngineResult<CharacterMoveResult> {
        desc.validate()?;
        let raw = to_raw_handle(handle);
        if !self.characters.contains(&raw) {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound("unknown character handle".to_owned()));
        }
        let Some(move_fn) = self.vtable.move_character else {
            return Err(EngineError::Internal(
                "missing move_character slot".to_owned(),
            ));
        };
        let mut result = CharacterMoveResult {
            position: [0.0; 3],
            applied_displacement: [0.0; 3],
            slope_deg: 0.0,
            grounded: 0,
            hit_wall: 0,
            reserved: [0; 6],
        };
        // SAFETY: `desc` and `result` point to valid C-ABI structs and `raw` is a live character.
        let status = unsafe { move_fn(self.vtable.user_data, raw, desc, &mut result) };
        status.into_result("plugin move_character failed")?;
        Ok(result)
    }

    fn add_heightfield(
        &mut self,
        desc: &HeightfieldDesc,
        heights: &[f32],
    ) -> EngineResult<ColliderHandle> {
        desc.validate(heights)?;
        let Some(add_hf) = self.vtable.add_heightfield else {
            return Err(EngineError::Internal(
                "missing add_heightfield slot".to_owned(),
            ));
        };
        let mut raw = PhysicsRawHandle::INVALID;
        // SAFETY: `desc`, `heights`, and `raw` are valid for the duration of the FFI call.
        let status = unsafe {
            add_hf(
                self.vtable.user_data,
                desc,
                heights.as_ptr(),
                heights.len() as u64,
                &mut raw,
            )
        };
        status.into_result("plugin add_heightfield failed")?;
        if raw.is_invalid() {
            return Err(EngineError::Internal(
                "plugin add_heightfield returned invalid handle".to_owned(),
            ));
        }
        self.heightfields.insert(raw);
        self.allocations = self.allocations.saturating_add(1);
        Ok(from_raw_handle(raw))
    }

    fn remove_heightfield(&mut self, handle: ColliderHandle) -> EngineResult<()> {
        let raw = to_raw_handle(handle);
        if !self.heightfields.remove(&raw) {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(
                "unknown or already-removed heightfield handle".to_owned(),
            ));
        }
        self.call_destroy_body(raw)
    }

    fn body_count(&self) -> usize {
        let Some(count_fn) = self.vtable.body_count else {
            return 0;
        };
        // SAFETY: `self.vtable` is validated and `user_data` is a live foreign world pointer.
        unsafe { count_fn(self.vtable.user_data) as usize }
    }

    fn live_handle_counts(&self) -> PhysicsHandleCounts {
        let Some(counts_fn) = self.vtable.live_handle_counts else {
            return PhysicsHandleCounts::default();
        };
        let mut counts = PhysicsHandleCounts::default();
        // SAFETY: `counts` points to a valid writable `PhysicsHandleCounts`.
        let status = unsafe { counts_fn(self.vtable.user_data, &mut counts) };
        if !status.is_ok() {
            return PhysicsHandleCounts::default();
        }
        let char_count = self.characters.len() as u32;
        counts.characters = char_count;
        counts.bodies = counts.bodies.saturating_sub(char_count);
        counts
    }
}
