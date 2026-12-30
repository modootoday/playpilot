//! Opt-in native shared-library adapter for the frozen navigation C-ABI v1.
#![expect(unsafe_code, reason = "native dynamic loading and C-ABI dispatch")]

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use pp_base::{EngineError, EngineResult, Vec3};

use crate::{
    NAV_C_ABI_VERSION, NavBackend, NavBackendKind, NavCAbiVTable, NavPluginInstance, NavStatus,
};

/// Default constructor symbol; writes the complete navigation plug-in instance.
pub const NAV_PLUGIN_CREATE_SYMBOL: &str = "playpilot_nav_create_vtable";

type PolyCount = unsafe extern "C" fn(*const c_void) -> u32;
type Nearest =
    unsafe extern "C" fn(*const c_void, *const [f32; 3], f32, *mut u32, *mut [f32; 3]) -> u32;
type Height = unsafe extern "C" fn(*const c_void, u32, *const [f32; 2], *mut f32) -> u32;
type PathFn = unsafe extern "C" fn(
    *const c_void,
    *const [f32; 3],
    *const [f32; 3],
    *mut [f32; 3],
    u32,
    *mut u32,
) -> u32;
type Create = unsafe extern "C" fn(*mut RawInstance) -> u32;
type Destroy = unsafe extern "C" fn(*mut c_void);

// Raw discriminants avoid constructing invalid Rust enums before validation.
#[repr(C)]
#[derive(Default)]
struct RawTable {
    abi_version: u32,
    backend_kind: u32,
    poly_count: Option<PolyCount>,
    find_nearest_poly: Option<Nearest>,
    sample_height: Option<Height>,
    find_path: Option<PathFn>,
}

#[repr(C)]
#[derive(Default)]
struct RawInstance {
    abi_version: u32,
    struct_size: u32,
    ctx: *mut c_void,
    destroy_nav: Option<Destroy>,
    vtable: RawTable,
}

const _: () = {
    assert!(size_of::<RawInstance>() == size_of::<NavPluginInstance>());
    assert!(align_of::<RawInstance>() == align_of::<NavPluginInstance>());
    assert!(offset_of!(RawInstance, abi_version) == offset_of!(NavPluginInstance, abi_version));
    assert!(offset_of!(RawInstance, struct_size) == offset_of!(NavPluginInstance, struct_size));
    assert!(offset_of!(RawInstance, ctx) == offset_of!(NavPluginInstance, ctx));
    assert!(offset_of!(RawInstance, destroy_nav) == offset_of!(NavPluginInstance, destroy_nav));
    assert!(offset_of!(RawInstance, vtable) == offset_of!(NavPluginInstance, vtable));
    assert!(size_of::<RawTable>() == size_of::<NavCAbiVTable>());
    assert!(align_of::<RawTable>() == align_of::<NavCAbiVTable>());
    assert!(offset_of!(RawTable, abi_version) == offset_of!(NavCAbiVTable, abi_version));
    assert!(offset_of!(RawTable, backend_kind) == offset_of!(NavCAbiVTable, backend_kind));
    assert!(offset_of!(RawTable, poly_count) == offset_of!(NavCAbiVTable, poly_count));
    assert!(
        offset_of!(RawTable, find_nearest_poly) == offset_of!(NavCAbiVTable, find_nearest_poly)
    );
    assert!(offset_of!(RawTable, sample_height) == offset_of!(NavCAbiVTable, sample_height));
    assert!(offset_of!(RawTable, find_path) == offset_of!(NavCAbiVTable, find_path));
};

fn status(code: u32, operation: &str) -> EngineResult<()> {
    let status = match code {
        0 => NavStatus::Ok,
        1 => NavStatus::NotFound,
        2 => NavStatus::InvalidArgument,
        3 => NavStatus::BufferTooSmall,
        4 => NavStatus::Unsupported,
        5 => NavStatus::InternalError,
        _ => {
            return Err(EngineError::Internal(format!(
                "unknown nav status {code}: {operation}"
            )));
        }
    };
    status.into_result(operation)
}

struct ForeignNav {
    ctx: *mut c_void,
    destroy: Option<Destroy>,
    table: RawTable,
    // Drop executes the foreign destructor before this last field unloads code.
    _library: os_lib::SharedLibrary,
}

// SAFETY: The load contract requires the native context and library to be movable
// across threads. All calls and destruction are serialized by exclusive ownership
// or the outer Mutex; raw pointers are never exposed to callers.
unsafe impl Send for ForeignNav {}

impl Drop for ForeignNav {
    fn drop(&mut self) {
        if !self.ctx.is_null()
            && let Some(destroy) = self.destroy
        {
            // SAFETY: Constructor returned an owned destroyable context and the
            // library remains loaded until fields are dropped after this method.
            unsafe { destroy(self.ctx) };
        }
    }
}

/// A live C-ABI navigation backend; callback access is serialized by a mutex.
pub struct CAbiNavPlugin {
    inner: Mutex<ForeignNav>,
    backend_kind: NavBackendKind,
}

impl CAbiNavPlugin {
    /// Load a trusted navigation shared library.
    ///
    /// # Safety
    /// The library is executable native code. It must implement the declared
    /// constructor, destructor and callback signatures, initialize valid pointers,
    /// respect input/output buffers, never unwind or retain borrowed buffers, and
    /// permit transfer and destruction of its context on any thread, with calls
    /// serialized by this adapter. On any constructor result, a nonnull context
    /// must include a valid embedded destroy_nav callback, be uniquely owned, and be safe to destroy exactly once.
    pub unsafe fn load(path: impl AsRef<Path>) -> EngineResult<Self> {
        // SAFETY: The caller accepts the native plug-in contract above.
        unsafe { Self::load_with_symbol(path, NAV_PLUGIN_CREATE_SYMBOL) }
    }

    /// Load using a custom constructor symbol returning a navigation plug-in instance.
    ///
    /// # Safety
    /// The same contract as [Self::load] applies to the custom constructor.
    pub unsafe fn load_with_symbol(path: impl AsRef<Path>, symbol: &str) -> EngineResult<Self> {
        let path = path
            .as_ref()
            .canonicalize()
            .map_err(|e| EngineError::Io(format!("nav plugin path: {e}")))?;
        let library = os_lib::SharedLibrary::open(&path)?;
        let create = library.symbol(symbol)?;
        // SAFETY: The caller guarantees the exported symbol has the declared signature.
        let create: Create = unsafe { core::mem::transmute(create) };
        let mut instance = RawInstance::default();
        // SAFETY: The output is a writable raw representation of the official instance.
        // The trusted constructor must respect its layout and ownership contract.
        let code = unsafe { create(&mut instance) };
        // Construct the guard before checking status, headers, or callbacks.
        let foreign = ForeignNav {
            ctx: instance.ctx,
            destroy: instance.destroy_nav,
            table: instance.vtable,
            _library: library,
        };
        status(code, "create nav plugin")?;
        if instance.abi_version != NAV_C_ABI_VERSION
            || instance.struct_size as usize != size_of::<NavPluginInstance>()
            || foreign.destroy.is_none()
            || foreign.ctx.is_null()
            || foreign.table.abi_version != NAV_C_ABI_VERSION
            || foreign.table.poly_count.is_none()
            || foreign.table.find_nearest_poly.is_none()
            || foreign.table.sample_height.is_none()
            || foreign.table.find_path.is_none()
        {
            return Err(EngineError::InvalidArgument(
                "incomplete nav plugin context or vtable".to_owned(),
            ));
        }
        let backend_kind = match foreign.table.backend_kind {
            0 => NavBackendKind::Builtin,
            1 => NavBackendKind::Recast,
            _ => {
                return Err(EngineError::InvalidArgument(
                    "unknown nav backend kind".to_owned(),
                ));
            }
        };
        Ok(Self {
            inner: Mutex::new(foreign),
            backend_kind,
        })
    }

    /// Identifies the validated foreign backend.
    pub fn backend_kind(&self) -> NavBackendKind {
        self.backend_kind
    }

    fn lock(&self) -> EngineResult<MutexGuard<'_, ForeignNav>> {
        self.inner
            .lock()
            .map_err(|_| EngineError::Internal("nav plugin lock poisoned".to_owned()))
    }
}

impl NavBackend for CAbiNavPlugin {
    fn poly_count(&self) -> usize {
        let Ok(inner) = self.lock() else { return 0 };
        let Some(f) = inner.table.poly_count else {
            return 0;
        };
        // SAFETY: The locked context and callback remain valid for this call.
        unsafe { f(inner.ctx) as usize }
    }

    fn find_nearest_poly(&self, point: Vec3, max_distance: f32) -> Option<(u32, Vec3)> {
        if !point.is_finite() || max_distance.is_nan() || max_distance < 0.0 {
            return None;
        }
        let inner = self.lock().ok()?;
        let f = inner.table.find_nearest_poly?;
        let count = inner.table.poly_count?;
        let point = point.to_array();
        let mut index = u32::MAX;
        let mut closest = [f32::NAN; 3];
        // SAFETY: The locked context and all fixed-size input/output buffers are valid.
        let code = unsafe { f(inner.ctx, &point, max_distance, &mut index, &mut closest) };
        status(code, "find nearest polygon").ok()?;
        // SAFETY: Same live serialized context; count validates the returned index.
        let total = unsafe { count(inner.ctx) };
        let closest = Vec3::from_array(closest);
        let distance_sq = closest
            .to_array()
            .iter()
            .zip(point)
            .map(|(&a, b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum::<f64>();
        let limit_sq = f64::from(max_distance).powi(2);
        (index < total && closest.is_finite() && distance_sq <= limit_sq)
            .then_some((index, closest))
    }

    fn sample_height(&self, poly_index: u32, pos: Vec3) -> Option<f32> {
        if !pos.is_finite() {
            return None;
        }
        let inner = self.lock().ok()?;
        let f = inner.table.sample_height?;
        let count = inner.table.poly_count?;
        // SAFETY: The locked context remains live and count is validated at load.
        if poly_index >= unsafe { count(inner.ctx) } {
            return None;
        }
        let xz = [pos.x, pos.z];
        let mut height = f32::NAN;
        // SAFETY: Fixed-size XZ input and writable scalar output live across the call.
        let code = unsafe { f(inner.ctx, poly_index, &xz, &mut height) };
        status(code, "sample height").ok()?;
        height.is_finite().then_some(height)
    }

    fn find_path(&self, start: Vec3, goal: Vec3) -> EngineResult<Vec<Vec3>> {
        const MAX_WAYPOINTS: u32 = 65_536;
        if !start.is_finite() || !goal.is_finite() {
            return Err(EngineError::InvalidArgument(
                "nav path endpoints must be finite".to_owned(),
            ));
        }
        let inner = self.lock()?;
        let f = inner
            .table
            .find_path
            .ok_or_else(|| EngineError::Internal("missing nav path callback".to_owned()))?;
        let (start, goal) = (start.to_array(), goal.to_array());
        let mut capacity = 32_u32;
        for _ in 0..2 {
            let mut out = vec![[f32::NAN; 3]; capacity as usize];
            let mut count = 0;
            // SAFETY: The context is serialized and the initialized output buffer
            // contains capacity elements; the trusted callback may write no more.
            let code = unsafe {
                f(
                    inner.ctx,
                    &start,
                    &goal,
                    out.as_mut_ptr(),
                    capacity,
                    &mut count,
                )
            };
            if code == NavStatus::BufferTooSmall as u32 {
                if count <= capacity || count > MAX_WAYPOINTS {
                    return Err(EngineError::OutOfCapacity(
                        "invalid or excessive nav path capacity".to_owned(),
                    ));
                }
                capacity = count;
                continue;
            }
            status(code, "find nav path")?;
            if count == 0 || count > capacity {
                return Err(EngineError::Internal(
                    "invalid nav path result count".to_owned(),
                ));
            }
            out.truncate(count as usize);
            let path: Vec<Vec3> = out.into_iter().map(Vec3::from_array).collect();
            if path.iter().any(|v| !v.is_finite()) {
                return Err(EngineError::Internal(
                    "nonfinite nav path waypoint".to_owned(),
                ));
            }
            return Ok(path);
        }
        Err(EngineError::OutOfCapacity(
            "nav path changed capacity during retry".to_owned(),
        ))
    }
}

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
            if wide[..wide.len() - 1].contains(&0) {
                return Err(EngineError::InvalidArgument(
                    "nav plugin path contains NUL".to_owned(),
                ));
            }
            // SAFETY: wide is a valid NUL-terminated UTF-16 path string.
            let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load nav plugin library '{}'",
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
                    "missing symbol '{name}' in nav plugin library"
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

    #[cfg_attr(target_os = "linux", link(name = "dl"))]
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
                    "nav plugin path '{}' contains NUL",
                    path.display()
                ))
            })?;
            // SAFETY: `cpath` is a valid NUL-terminated filesystem path.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load nav plugin library '{}'",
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
                    "missing symbol '{name}' in nav plugin library"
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
