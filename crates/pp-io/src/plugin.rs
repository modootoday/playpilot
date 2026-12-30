//! Dynamic OS shared-library loader for foreign C-ABI `pp-io` platform HAL plug-ins.
//!
//! All `unsafe` FFI code inside `pp-io` is strictly isolated in this module
//! behind the opt-in `c-abi-plugin` Cargo feature; default builds keep
//! `#![forbid(unsafe_code)]`.

#![expect(
    unsafe_code,
    reason = "dynamic OS shared-library loading and foreign C-ABI vtable dispatch"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use pp_base::{EngineError, EngineResult};

use crate::abi::{PlatformCAbiStatus, PlatformCAbiVTable};
use crate::platform::{PlatformBackendKind, PlatformHal, PlatformStatus};

/// Default exported C entry point symbol resolved inside platform HAL plug-in libraries.
pub const PLATFORM_PLUGIN_CREATE_SYMBOL: &str = "playpilot_platform_create_vtable";

/// C entry point signature exported by dynamic `pp-io` platform HAL plug-in libraries.
pub type PlatformPluginCreateFn =
    unsafe extern "C" fn(out_vtable: *mut PlatformCAbiVTable) -> PlatformCAbiStatus;

const MAX_KEY_BYTES: usize = 128;
const INITIAL_CLOUD_READ_CAP: usize = 256;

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
                    "failed to load platform plugin library '{}'",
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
                    "missing symbol '{name}' in platform plugin library"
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
                    "platform plugin path '{}' contains NUL",
                    path.display()
                ))
            })?;
            // SAFETY: `cpath` is a valid NUL-terminated filesystem path.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load platform plugin library '{}'",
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
                    "missing symbol '{name}' in platform plugin library"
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

/// Live foreign platform HAL backend loaded dynamically from an OS shared library
/// (`.dll` / `.so` / `.dylib`) conforming to [`PlatformCAbiVTable`].
pub struct CAbiPlatformPlugin {
    vtable: PlatformCAbiVTable,
    achievements: BTreeSet<String>,
    stats_i64: BTreeMap<String, i64>,
    stats_f64: BTreeMap<String, f64>,
    cloud_slots: BTreeSet<String>,
    rich_presence: BTreeMap<String, String>,
    shut_down: bool,
    // Declared last so `destroy_hal` executes strictly before unloading the OS module.
    _library: os_lib::SharedLibrary,
}

// SAFETY: `PlatformHal` mutations require `&mut self`, and `CAbiPlatformPlugin` owns both
// its foreign `user_data` HAL pointer and OS shared-library handle exclusively.
unsafe impl Send for CAbiPlatformPlugin {}

impl CAbiPlatformPlugin {
    /// Loads a platform HAL plug-in library and resolves [`PLATFORM_PLUGIN_CREATE_SYMBOL`].
    pub fn load(path: impl AsRef<Path>) -> EngineResult<Self> {
        Self::load_with_symbol(path, PLATFORM_PLUGIN_CREATE_SYMBOL)
    }

    /// Loads a platform HAL plug-in library and resolves a custom C entry point `symbol`.
    pub fn load_with_symbol(path: impl AsRef<Path>, symbol: &str) -> EngineResult<Self> {
        let library = os_lib::SharedLibrary::open(path.as_ref())?;
        let sym = library.symbol(symbol)?;
        // SAFETY: The caller specifies a plug-in exporting `PlatformPluginCreateFn`.
        let create_fn: PlatformPluginCreateFn = unsafe { core::mem::transmute(sym) };

        let mut vtable = PlatformCAbiVTable::empty();
        // SAFETY: `vtable` is a valid, properly aligned writable `PlatformCAbiVTable`.
        let status = unsafe { create_fn(&mut vtable) };
        status.into_result("create platform plugin vtable")?;
        if let Err(err) = vtable.validate() {
            if let Some(destroy) = vtable.destroy_hal {
                // SAFETY: The plug-in initialized `vtable.user_data` before returning `Ok`.
                unsafe {
                    destroy(vtable.user_data);
                }
            }
            return Err(err);
        }

        Ok(Self {
            vtable,
            achievements: BTreeSet::new(),
            stats_i64: BTreeMap::new(),
            stats_f64: BTreeMap::new(),
            cloud_slots: BTreeSet::new(),
            rich_presence: BTreeMap::new(),
            shut_down: false,
            _library: library,
        })
    }

    fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        if let Some(destroy) = self.vtable.destroy_hal {
            // SAFETY: `self.vtable.user_data` is live and destroyed exactly once before unload.
            unsafe {
                destroy(self.vtable.user_data);
            }
        }
        self.vtable.user_data = core::ptr::null_mut();
    }
}

impl Drop for CAbiPlatformPlugin {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn validate_key(raw: &str, kind: &str) -> EngineResult<()> {
    if raw.is_empty() || raw.trim() != raw {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} must be non-empty without leading or trailing whitespace"
        )));
    }
    if raw.len() > MAX_KEY_BYTES {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} exceeds max length ({MAX_KEY_BYTES})"
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_slot(raw: &str) -> EngineResult<()> {
    validate_key(raw, "cloud save slot")?;
    if raw.contains('/') || raw.contains('\\') || raw.contains(':') || raw.contains('.') {
        return Err(EngineError::InvalidArgument(
            "cloud save slot must not contain path separators, ':', or '.'".to_owned(),
        ));
    }
    Ok(())
}

impl PlatformHal for CAbiPlatformPlugin {
    fn backend_kind(&self) -> PlatformBackendKind {
        self.status().backend
    }

    fn status(&self) -> PlatformStatus {
        let mut out = PlatformStatus {
            backend: PlatformBackendKind::Headless,
            overlay_active: 0,
            cloud_enabled: 0,
            online: 0,
            initialized: 0,
        };
        if let Some(get_status) = self.vtable.get_status {
            // SAFETY: `self.vtable.user_data` is live and `out` is valid writable storage.
            let _ = unsafe { get_status(self.vtable.user_data, &mut out) };
        }
        out
    }

    fn unlock_achievement(&mut self, id: &str) -> EngineResult<bool> {
        validate_key(id, "achievement id")?;
        let f = self
            .vtable
            .unlock_achievement
            .ok_or_else(|| EngineError::Internal("missing unlock_achievement hook".to_owned()))?;
        let mut newly = 0u8;
        // SAFETY: `id` bytes stay valid across the call and `newly` is writable.
        let status = unsafe {
            f(
                self.vtable.user_data,
                id.as_ptr(),
                id.len() as u32,
                &mut newly,
            )
        };
        status.into_result("unlock_achievement")?;
        self.achievements.insert(id.to_owned());
        Ok(newly != 0)
    }

    fn is_achievement_unlocked(&self, id: &str) -> bool {
        self.achievements.contains(id)
    }

    fn unlocked_achievements(&self) -> Vec<String> {
        self.achievements.iter().cloned().collect()
    }

    fn set_stat_i64(&mut self, key: &str, value: i64) -> EngineResult<()> {
        validate_key(key, "stat key")?;
        let f = self
            .vtable
            .set_stat_i64
            .ok_or_else(|| EngineError::Internal("missing set_stat_i64 hook".to_owned()))?;
        // SAFETY: `key` bytes stay valid across the synchronous C call.
        let status = unsafe { f(self.vtable.user_data, key.as_ptr(), key.len() as u32, value) };
        status.into_result("set_stat_i64")?;
        self.stats_i64.insert(key.to_owned(), value);
        Ok(())
    }

    fn get_stat_i64(&self, key: &str) -> Option<i64> {
        self.stats_i64.get(key).copied()
    }

    fn add_stat_i64(&mut self, key: &str, delta: i64) -> EngineResult<i64> {
        validate_key(key, "stat key")?;
        let current = self.stats_i64.get(key).copied().unwrap_or(0);
        let next = current
            .checked_add(delta)
            .ok_or_else(|| EngineError::InvalidArgument(format!("stat '{key}' overflowed i64")))?;
        self.set_stat_i64(key, next)?;
        Ok(next)
    }

    fn set_stat_f64(&mut self, key: &str, value: f64) -> EngineResult<()> {
        validate_key(key, "stat key")?;
        if !value.is_finite() {
            return Err(EngineError::InvalidArgument(format!(
                "stat '{key}' value must be finite"
            )));
        }
        self.stats_f64.insert(key.to_owned(), value);
        Ok(())
    }

    fn get_stat_f64(&self, key: &str) -> Option<f64> {
        self.stats_f64.get(key).copied()
    }

    fn write_cloud_save(&mut self, slot: &str, bytes: &[u8]) -> EngineResult<()> {
        validate_slot(slot)?;
        let f = self
            .vtable
            .write_cloud_save
            .ok_or_else(|| EngineError::Internal("missing write_cloud_save hook".to_owned()))?;
        let data_ptr = if bytes.is_empty() {
            core::ptr::null()
        } else {
            bytes.as_ptr()
        };
        // SAFETY: `slot` and `bytes` pointers stay valid for the full synchronous call.
        let status = unsafe {
            f(
                self.vtable.user_data,
                slot.as_ptr(),
                slot.len() as u32,
                data_ptr,
                bytes.len() as u64,
            )
        };
        status.into_result("write_cloud_save")?;
        self.cloud_slots.insert(slot.to_owned());
        Ok(())
    }

    fn read_cloud_save(&self, slot: &str) -> EngineResult<Vec<u8>> {
        validate_slot(slot)?;
        let f = self
            .vtable
            .read_cloud_save
            .ok_or_else(|| EngineError::Internal("missing read_cloud_save hook".to_owned()))?;
        let mut buf = vec![0u8; INITIAL_CLOUD_READ_CAP];
        let mut out_len = 0u64;
        // SAFETY: `slot`, `buf`, and `out_len` are valid for the synchronous read call.
        let status = unsafe {
            f(
                self.vtable.user_data,
                slot.as_ptr(),
                slot.len() as u32,
                buf.as_mut_ptr(),
                buf.len() as u64,
                &mut out_len,
            )
        };
        match status {
            PlatformCAbiStatus::Ok => {
                let len = usize::try_from(out_len)
                    .map_err(|_| EngineError::OutOfCapacity("cloud save length overflow".into()))?;
                if len > buf.len() {
                    return Err(EngineError::CorruptData(
                        "plugin reported cloud save length exceeding buffer".to_owned(),
                    ));
                }
                buf.truncate(len);
                Ok(buf)
            }
            PlatformCAbiStatus::OutOfCapacity => {
                let needed = usize::try_from(out_len)
                    .map_err(|_| EngineError::OutOfCapacity("cloud save length overflow".into()))?;
                let mut resized = Vec::new();
                resized.try_reserve_exact(needed).map_err(|_| {
                    EngineError::OutOfCapacity("cloud save buffer allocation failed".to_owned())
                })?;
                resized.resize(needed, 0u8);
                let mut retry_len = 0u64;
                // SAFETY: `resized` has exact capacity reported by the plug-in.
                let retry_status = unsafe {
                    f(
                        self.vtable.user_data,
                        slot.as_ptr(),
                        slot.len() as u32,
                        resized.as_mut_ptr(),
                        resized.len() as u64,
                        &mut retry_len,
                    )
                };
                retry_status.into_result("read_cloud_save retry")?;
                let final_len = usize::try_from(retry_len)
                    .map_err(|_| EngineError::OutOfCapacity("cloud save length overflow".into()))?;
                if final_len > resized.len() {
                    return Err(EngineError::CorruptData(
                        "plugin reported cloud save length exceeding resized buffer".to_owned(),
                    ));
                }
                resized.truncate(final_len);
                Ok(resized)
            }
            other => {
                other.into_result("read_cloud_save")?;
                Err(EngineError::Internal(
                    "unreachable cloud save state".to_owned(),
                ))
            }
        }
    }

    fn delete_cloud_save(&mut self, slot: &str) -> EngineResult<bool> {
        validate_slot(slot)?;
        Ok(self.cloud_slots.remove(slot))
    }

    fn cloud_save_exists(&self, slot: &str) -> bool {
        self.cloud_slots.contains(slot)
    }

    fn list_cloud_saves(&self) -> Vec<String> {
        self.cloud_slots.iter().cloned().collect()
    }

    fn set_rich_presence(&mut self, key: &str, value: &str) -> EngineResult<()> {
        validate_key(key, "rich presence key")?;
        if value.chars().any(char::is_control) {
            return Err(EngineError::InvalidArgument(
                "rich presence value must not contain control characters".to_owned(),
            ));
        }
        let f = self
            .vtable
            .set_rich_presence
            .ok_or_else(|| EngineError::Internal("missing set_rich_presence hook".to_owned()))?;
        let val_ptr = if value.is_empty() {
            core::ptr::null()
        } else {
            value.as_ptr()
        };
        // SAFETY: `key` and `value` slices stay valid across the synchronous call.
        let status = unsafe {
            f(
                self.vtable.user_data,
                key.as_ptr(),
                key.len() as u32,
                val_ptr,
                value.len() as u32,
            )
        };
        status.into_result("set_rich_presence")?;
        self.rich_presence.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn get_rich_presence(&self, key: &str) -> Option<&str> {
        self.rich_presence.get(key).map(String::as_str)
    }

    fn clear_rich_presence(&mut self) {
        self.rich_presence.clear();
    }

    fn is_overlay_active(&self) -> bool {
        self.status().is_overlay_active()
    }

    fn set_overlay_active(&mut self, active: bool) {
        if let Some(f) = self.vtable.set_overlay_active {
            // SAFETY: `self.vtable.user_data` is live and `active` is normalized to 0/1.
            let _ = unsafe { f(self.vtable.user_data, u8::from(active)) };
        }
    }
}
