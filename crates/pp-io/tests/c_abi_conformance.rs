//! C-ABI layout and vtable conformance tests for `pp-io`.

#![forbid(unsafe_code)]

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};

use pp_base::{EngineError, EngineResult};
use pp_io::{
    PLATFORM_C_ABI_VERSION, PlatformCAbiStatus, PlatformCAbiVTable, PlatformStatus, WindowDesc,
};

fn assert_no_implicit_padding(type_name: &str, total_size: usize, fields: &[(usize, usize)]) {
    let mut cursor = 0usize;
    for &(offset, field_size) in fields {
        assert_eq!(
            offset, cursor,
            "{type_name} has implicit padding before offset {offset} (expected {cursor})"
        );
        cursor += field_size;
    }
    assert_eq!(
        cursor, total_size,
        "{type_name} has trailing implicit padding (fields end at {cursor}, size is {total_size})"
    );
}

extern "C" fn stub_destroy(_user_data: *mut c_void) {}
extern "C" fn stub_get_status(
    _user_data: *const c_void,
    _out_status: *mut PlatformStatus,
) -> PlatformCAbiStatus {
    PlatformCAbiStatus::Ok
}
extern "C" fn stub_unlock(
    _user_data: *mut c_void,
    _id_ptr: *const u8,
    _id_len: u32,
    _out_newly_unlocked: *mut u8,
) -> PlatformCAbiStatus {
    PlatformCAbiStatus::Ok
}
extern "C" fn stub_set_stat(
    _user_data: *mut c_void,
    _key_ptr: *const u8,
    _key_len: u32,
    _value: i64,
) -> PlatformCAbiStatus {
    PlatformCAbiStatus::Ok
}
extern "C" fn stub_write_cloud(
    _user_data: *mut c_void,
    _slot_ptr: *const u8,
    _slot_len: u32,
    _data_ptr: *const u8,
    _data_len: u64,
) -> PlatformCAbiStatus {
    PlatformCAbiStatus::Ok
}
extern "C" fn stub_read_cloud(
    _user_data: *const c_void,
    _slot_ptr: *const u8,
    _slot_len: u32,
    _out_ptr: *mut u8,
    _out_cap: u64,
    _out_len: *mut u64,
) -> PlatformCAbiStatus {
    PlatformCAbiStatus::NotFound
}
extern "C" fn stub_set_presence(
    _user_data: *mut c_void,
    _key_ptr: *const u8,
    _key_len: u32,
    _value_ptr: *const u8,
    _value_len: u32,
) -> PlatformCAbiStatus {
    PlatformCAbiStatus::Ok
}
extern "C" fn stub_set_overlay(_user_data: *mut c_void, _active: u8) -> PlatformCAbiStatus {
    PlatformCAbiStatus::Ok
}

#[test]
fn io_c_abi_layouts_have_zero_implicit_padding() {
    assert_no_implicit_padding(
        "WindowDesc",
        size_of::<WindowDesc>(),
        &[
            (offset_of!(WindowDesc, width), size_of::<u32>()),
            (offset_of!(WindowDesc, height), size_of::<u32>()),
            (offset_of!(WindowDesc, display_mode), size_of::<u32>()),
            (offset_of!(WindowDesc, vsync), size_of::<u32>()),
            (offset_of!(WindowDesc, resizable), size_of::<u32>()),
            (offset_of!(WindowDesc, target_refresh_hz), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "PlatformStatus",
        size_of::<PlatformStatus>(),
        &[
            (offset_of!(PlatformStatus, backend), size_of::<u32>()),
            (offset_of!(PlatformStatus, overlay_active), size_of::<u32>()),
            (offset_of!(PlatformStatus, cloud_enabled), size_of::<u32>()),
            (offset_of!(PlatformStatus, online), size_of::<u32>()),
            (offset_of!(PlatformStatus, initialized), size_of::<u32>()),
        ],
    );

    let ptr_size = size_of::<usize>();
    assert_eq!(align_of::<PlatformCAbiVTable>(), ptr_size.max(4));
    assert_no_implicit_padding(
        "PlatformCAbiVTable",
        size_of::<PlatformCAbiVTable>(),
        &[
            (
                offset_of!(PlatformCAbiVTable, abi_version),
                size_of::<u32>(),
            ),
            (
                offset_of!(PlatformCAbiVTable, struct_size),
                size_of::<u32>(),
            ),
            (offset_of!(PlatformCAbiVTable, user_data), ptr_size),
            (offset_of!(PlatformCAbiVTable, destroy_hal), ptr_size),
            (offset_of!(PlatformCAbiVTable, get_status), ptr_size),
            (offset_of!(PlatformCAbiVTable, unlock_achievement), ptr_size),
            (offset_of!(PlatformCAbiVTable, set_stat_i64), ptr_size),
            (offset_of!(PlatformCAbiVTable, write_cloud_save), ptr_size),
            (offset_of!(PlatformCAbiVTable, read_cloud_save), ptr_size),
            (offset_of!(PlatformCAbiVTable, set_rich_presence), ptr_size),
            (offset_of!(PlatformCAbiVTable, set_overlay_active), ptr_size),
        ],
    );
}

#[test]
fn platform_vtable_and_status_validate() -> EngineResult<()> {
    let mut table = PlatformCAbiVTable::empty();
    assert!(table.is_header_valid());
    assert!(!table.is_complete());
    assert!(table.validate().is_err());

    table.destroy_hal = Some(stub_destroy);
    table.get_status = Some(stub_get_status);
    table.unlock_achievement = Some(stub_unlock);
    table.set_stat_i64 = Some(stub_set_stat);
    table.write_cloud_save = Some(stub_write_cloud);
    table.read_cloud_save = Some(stub_read_cloud);
    table.set_rich_presence = Some(stub_set_presence);
    table.set_overlay_active = Some(stub_set_overlay);

    assert!(table.is_complete());
    table.validate()?;

    let mut bad = table;
    bad.abi_version = PLATFORM_C_ABI_VERSION + 1;
    assert!(bad.validate().is_err());

    assert!(PlatformCAbiStatus::Ok.is_ok());
    assert!(matches!(
        PlatformCAbiStatus::Offline.into_result("disconnected"),
        Err(EngineError::Io(_))
    ));
    Ok(())
}
