/* PlayPilot Platform HAL C-ABI v1 Header
 *
 * Matches `crates/pp-io/src/abi.rs` and `PlatformStatus` (`crates/pp-io/src/platform.rs`)
 * byte-for-byte on 64-bit platforms.
 * Zero implicit padding; all enums use uint32_t discriminants and booleans use uint8_t or uint32_t as declared.
 */

#ifndef PLAYPILOT_PLATFORM_ABI_H
#define PLAYPILOT_PLATFORM_ABI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#define PP_PLATFORM_API __declspec(dllexport)
#else
#define PP_PLATFORM_API __attribute__((visibility("default")))
#endif

#define PP_PLATFORM_C_ABI_VERSION 1u
#define PP_PLATFORM_CREATE_SYMBOL "playpilot_platform_create_vtable"

typedef uint32_t pp_platform_status_code_t;
enum {
    PP_PLATFORM_STATUS_OK = 0u,
    PP_PLATFORM_STATUS_INVALID_ARGUMENT = 1u,
    PP_PLATFORM_STATUS_NOT_FOUND = 2u,
    PP_PLATFORM_STATUS_OUT_OF_CAPACITY = 3u,
    PP_PLATFORM_STATUS_UNSUPPORTED = 4u,
    PP_PLATFORM_STATUS_OFFLINE = 5u,
    PP_PLATFORM_STATUS_INTERNAL_ERROR = 6u
};

typedef uint32_t pp_platform_backend_kind_t;
enum {
    PP_PLATFORM_BACKEND_HEADLESS = 0u,
    PP_PLATFORM_BACKEND_DESKTOP = 1u,
    PP_PLATFORM_BACKEND_STEAMWORKS = 2u
};

typedef struct PpPlatformStatusC {
    pp_platform_backend_kind_t backend;
    uint32_t overlay_active;
    uint32_t cloud_enabled;
    uint32_t online;
    uint32_t initialized;
} PpPlatformStatusC;

typedef struct PpPlatformCAbiVTable {
    uint32_t abi_version;
    uint32_t struct_size;
    void *user_data;
    void (*destroy_hal)(void *user_data);
    pp_platform_status_code_t (*get_status)(
        const void *user_data,
        PpPlatformStatusC *out_status);
    pp_platform_status_code_t (*unlock_achievement)(
        void *user_data,
        const uint8_t *id_ptr,
        uint32_t id_len,
        uint8_t *out_newly_unlocked);
    pp_platform_status_code_t (*set_stat_i64)(
        void *user_data,
        const uint8_t *key_ptr,
        uint32_t key_len,
        int64_t value);
    pp_platform_status_code_t (*write_cloud_save)(
        void *user_data,
        const uint8_t *slot_ptr,
        uint32_t slot_len,
        const uint8_t *data_ptr,
        uint64_t data_len);
    pp_platform_status_code_t (*read_cloud_save)(
        const void *user_data,
        const uint8_t *slot_ptr,
        uint32_t slot_len,
        uint8_t *out_ptr,
        uint64_t out_cap,
        uint64_t *out_len);
    pp_platform_status_code_t (*set_rich_presence)(
        void *user_data,
        const uint8_t *key_ptr,
        uint32_t key_len,
        const uint8_t *value_ptr,
        uint32_t value_len);
    pp_platform_status_code_t (*set_overlay_active)(
        void *user_data,
        uint8_t active);
} PpPlatformCAbiVTable;

_Static_assert(sizeof(PpPlatformStatusC) == 20u, "PpPlatformStatusC size mismatch");
_Static_assert(
    sizeof(PpPlatformCAbiVTable) == 8u + 9u * sizeof(void *),
    "PpPlatformCAbiVTable size mismatch");

PP_PLATFORM_API pp_platform_status_code_t
playpilot_platform_create_vtable(PpPlatformCAbiVTable *out_vtable);

#ifdef __cplusplus
}
#endif

#endif /* PLAYPILOT_PLATFORM_ABI_H */
