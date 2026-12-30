//! `#[repr(C)]` C-ABI status codes and vtable layout for swappable platform HAL
//! plugins (for example Steamworks C-ABI adapters).

use core::ffi::c_void;
use core::mem::size_of;

use pp_base::{EngineError, EngineResult};

use crate::platform::PlatformStatus;

/// Current C-ABI contract version for [`PlatformCAbiVTable`].
pub const PLATFORM_C_ABI_VERSION: u32 = 1;

/// Status code returned across the C-ABI platform HAL boundary.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum PlatformCAbiStatus {
    /// Operation completed successfully.
    #[default]
    Ok = 0,
    /// One or more arguments or pointers were invalid.
    InvalidArgument = 1,
    /// Requested achievement, stat, or cloud save slot was not found.
    NotFound = 2,
    /// Cloud storage quota or buffer limit was exceeded.
    OutOfCapacity = 3,
    /// Requested operation is unsupported by the active platform adapter.
    Unsupported = 4,
    /// Platform client is offline or disconnected.
    Offline = 5,
    /// Unexpected internal platform failure.
    InternalError = 6,
}

impl PlatformCAbiStatus {
    /// Returns `true` when the status represents success.
    #[inline]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Converts this status code into an [`EngineResult`].
    pub fn into_result(self, context: &str) -> EngineResult<()> {
        match self {
            Self::Ok => Ok(()),
            Self::InvalidArgument => Err(EngineError::InvalidArgument(context.to_owned())),
            Self::NotFound => Err(EngineError::NotFound(context.to_owned())),
            Self::OutOfCapacity => Err(EngineError::OutOfCapacity(context.to_owned())),
            Self::Unsupported => Err(EngineError::InvalidArgument(format!(
                "unsupported: {context}"
            ))),
            Self::Offline => Err(EngineError::Io(format!("offline: {context}"))),
            Self::InternalError => Err(EngineError::Internal(context.to_owned())),
        }
    }
}

/// Function-pointer table exposing a foreign platform/store HAL (such as
/// Steamworks) across the C-ABI seam.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PlatformCAbiVTable {
    /// Must equal [`PLATFORM_C_ABI_VERSION`].
    pub abi_version: u32,
    /// Must equal `size_of::<PlatformCAbiVTable>() as u32`.
    pub struct_size: u32,
    /// Opaque backend instance pointer passed as the first argument to every hook.
    pub user_data: *mut c_void,
    /// Releases the foreign platform HAL instance.
    pub destroy_hal: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
    /// Writes runtime platform status into `out_status`.
    pub get_status: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            out_status: *mut PlatformStatus,
        ) -> PlatformCAbiStatus,
    >,
    /// Unlocks an achievement specified by UTF-8 `(id_ptr, id_len)`.
    pub unlock_achievement: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            id_ptr: *const u8,
            id_len: u32,
            out_newly_unlocked: *mut u8,
        ) -> PlatformCAbiStatus,
    >,
    /// Writes an integer stat identified by UTF-8 `(key_ptr, key_len)`.
    pub set_stat_i64: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            key_ptr: *const u8,
            key_len: u32,
            value: i64,
        ) -> PlatformCAbiStatus,
    >,
    /// Writes binary cloud save bytes to `(slot_ptr, slot_len)`.
    pub write_cloud_save: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            slot_ptr: *const u8,
            slot_len: u32,
            data_ptr: *const u8,
            data_len: u64,
        ) -> PlatformCAbiStatus,
    >,
    /// Reads binary cloud save bytes into caller buffer `(out_ptr, out_cap)`.
    pub read_cloud_save: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            slot_ptr: *const u8,
            slot_len: u32,
            out_ptr: *mut u8,
            out_cap: u64,
            out_len: *mut u64,
        ) -> PlatformCAbiStatus,
    >,
    /// Sets a rich presence `(key, value)` pair from UTF-8 slices.
    pub set_rich_presence: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            key_ptr: *const u8,
            key_len: u32,
            value_ptr: *const u8,
            value_len: u32,
        ) -> PlatformCAbiStatus,
    >,
    /// Updates the platform overlay visibility (`0` = hidden, `1` = active).
    pub set_overlay_active:
        Option<unsafe extern "C" fn(user_data: *mut c_void, active: u8) -> PlatformCAbiStatus>,
}

impl PlatformCAbiVTable {
    /// Returns an unpopulated vtable initialized with the current ABI version and struct size.
    pub const fn empty() -> Self {
        Self {
            abi_version: PLATFORM_C_ABI_VERSION,
            struct_size: size_of::<Self>() as u32,
            user_data: core::ptr::null_mut(),
            destroy_hal: None,
            get_status: None,
            unlock_achievement: None,
            set_stat_i64: None,
            write_cloud_save: None,
            read_cloud_save: None,
            set_rich_presence: None,
            set_overlay_active: None,
        }
    }

    /// Validates that the vtable header matches this crate's ABI version and struct size.
    #[inline]
    pub const fn is_header_valid(&self) -> bool {
        self.abi_version == PLATFORM_C_ABI_VERSION && self.struct_size as usize == size_of::<Self>()
    }

    /// Returns `true` when the header is valid and all 8 callback slots are populated.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.is_header_valid()
            && self.destroy_hal.is_some()
            && self.get_status.is_some()
            && self.unlock_achievement.is_some()
            && self.set_stat_i64.is_some()
            && self.write_cloud_save.is_some()
            && self.read_cloud_save.is_some()
            && self.set_rich_presence.is_some()
            && self.set_overlay_active.is_some()
    }

    /// Validates header version, struct size, and presence of every required callback slot.
    pub fn validate(&self) -> EngineResult<()> {
        if self.abi_version != PLATFORM_C_ABI_VERSION {
            return Err(EngineError::InvalidArgument(format!(
                "platform C-ABI version mismatch: expected {PLATFORM_C_ABI_VERSION}, got {}",
                self.abi_version
            )));
        }
        if self.struct_size as usize != size_of::<Self>() {
            return Err(EngineError::InvalidArgument(format!(
                "platform C-ABI struct size mismatch: expected {}, got {}",
                size_of::<Self>(),
                self.struct_size
            )));
        }
        let checks: [(&str, bool); 8] = [
            ("destroy_hal", self.destroy_hal.is_some()),
            ("get_status", self.get_status.is_some()),
            ("unlock_achievement", self.unlock_achievement.is_some()),
            ("set_stat_i64", self.set_stat_i64.is_some()),
            ("write_cloud_save", self.write_cloud_save.is_some()),
            ("read_cloud_save", self.read_cloud_save.is_some()),
            ("set_rich_presence", self.set_rich_presence.is_some()),
            ("set_overlay_active", self.set_overlay_active.is_some()),
        ];
        for (name, present) in checks {
            if !present {
                return Err(EngineError::InvalidArgument(format!(
                    "platform C-ABI vtable missing required slot '{name}'"
                )));
            }
        }
        Ok(())
    }
}
