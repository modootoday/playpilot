/* Reference C11 Steamworks-style platform HAL shared-library plug-in
 * conforming to `playpilot_platform_abi.h` (C-ABI v1).
 */

#include "playpilot_platform_abi.h"

#include <stdlib.h>
#include <string.h>

#define MAX_ACHIEVEMENTS 32u
#define MAX_STATS 32u
#define MAX_CLOUD_SLOTS 8u
#define MAX_CLOUD_BYTES 4096u
#define MAX_PRESENCE 16u
#define MAX_KEY_BYTES 128u
#define MAX_VALUE_BYTES 256u

typedef struct AchEntry {
    uint8_t used;
    uint32_t len;
    uint8_t id[MAX_KEY_BYTES];
} AchEntry;

typedef struct StatEntry {
    uint8_t used;
    uint32_t len;
    uint8_t key[MAX_KEY_BYTES];
    int64_t value;
} StatEntry;

typedef struct CloudSlot {
    uint8_t used;
    uint32_t name_len;
    uint8_t name[MAX_KEY_BYTES];
    uint64_t data_len;
    uint8_t data[MAX_CLOUD_BYTES];
} CloudSlot;

typedef struct PresenceEntry {
    uint8_t used;
    uint32_t key_len;
    uint8_t key[MAX_KEY_BYTES];
    uint32_t value_len;
    uint8_t value[MAX_VALUE_BYTES];
} PresenceEntry;

typedef struct RefPlatformHal {
    uint8_t overlay_active;
    AchEntry achievements[MAX_ACHIEVEMENTS];
    StatEntry stats[MAX_STATS];
    CloudSlot cloud[MAX_CLOUD_SLOTS];
    PresenceEntry presence[MAX_PRESENCE];
} RefPlatformHal;

static int bytes_equal(const uint8_t *a, uint32_t alen, const uint8_t *b, uint32_t blen) {
    return alen == blen && (alen == 0u || memcmp(a, b, alen) == 0);
}

static void ref_destroy_hal(void *user_data) {
    if (user_data != NULL) {
        free(user_data);
    }
}

static pp_platform_status_code_t ref_get_status(
    const void *user_data,
    PpPlatformStatusC *out_status) {
    const RefPlatformHal *hal = (const RefPlatformHal *)user_data;
    if (hal == NULL || out_status == NULL) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    out_status->backend = PP_PLATFORM_BACKEND_STEAMWORKS;
    out_status->overlay_active = (uint32_t)(hal->overlay_active ? 1u : 0u);
    out_status->cloud_enabled = 1u;
    out_status->online = 1u;
    out_status->initialized = 1u;
    return PP_PLATFORM_STATUS_OK;
}

static pp_platform_status_code_t ref_unlock_achievement(
    void *user_data,
    const uint8_t *id_ptr,
    uint32_t id_len,
    uint8_t *out_newly_unlocked) {
    RefPlatformHal *hal = (RefPlatformHal *)user_data;
    if (hal == NULL || id_ptr == NULL || id_len == 0u || id_len > MAX_KEY_BYTES ||
        out_newly_unlocked == NULL) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_ACHIEVEMENTS; ++i) {
        if (hal->achievements[i].used &&
            bytes_equal(hal->achievements[i].id, hal->achievements[i].len, id_ptr, id_len)) {
            *out_newly_unlocked = 0u;
            return PP_PLATFORM_STATUS_OK;
        }
    }
    for (uint32_t i = 0u; i < MAX_ACHIEVEMENTS; ++i) {
        if (!hal->achievements[i].used) {
            hal->achievements[i].used = 1u;
            hal->achievements[i].len = id_len;
            memcpy(hal->achievements[i].id, id_ptr, id_len);
            *out_newly_unlocked = 1u;
            return PP_PLATFORM_STATUS_OK;
        }
    }
    return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
}

static pp_platform_status_code_t ref_set_stat_i64(
    void *user_data,
    const uint8_t *key_ptr,
    uint32_t key_len,
    int64_t value) {
    RefPlatformHal *hal = (RefPlatformHal *)user_data;
    if (hal == NULL || key_ptr == NULL || key_len == 0u || key_len > MAX_KEY_BYTES) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_STATS; ++i) {
        if (hal->stats[i].used &&
            bytes_equal(hal->stats[i].key, hal->stats[i].len, key_ptr, key_len)) {
            hal->stats[i].value = value;
            return PP_PLATFORM_STATUS_OK;
        }
    }
    for (uint32_t i = 0u; i < MAX_STATS; ++i) {
        if (!hal->stats[i].used) {
            hal->stats[i].used = 1u;
            hal->stats[i].len = key_len;
            memcpy(hal->stats[i].key, key_ptr, key_len);
            hal->stats[i].value = value;
            return PP_PLATFORM_STATUS_OK;
        }
    }
    return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
}

static pp_platform_status_code_t ref_write_cloud_save(
    void *user_data,
    const uint8_t *slot_ptr,
    uint32_t slot_len,
    const uint8_t *data_ptr,
    uint64_t data_len) {
    RefPlatformHal *hal = (RefPlatformHal *)user_data;
    if (hal == NULL || slot_ptr == NULL || slot_len == 0u || slot_len > MAX_KEY_BYTES) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    if (data_len > 0u && data_ptr == NULL) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    if (data_len > MAX_CLOUD_BYTES) {
        return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
    }
    for (uint32_t i = 0u; i < MAX_CLOUD_SLOTS; ++i) {
        if (hal->cloud[i].used &&
            bytes_equal(hal->cloud[i].name, hal->cloud[i].name_len, slot_ptr, slot_len)) {
            hal->cloud[i].data_len = data_len;
            if (data_len > 0u) {
                memcpy(hal->cloud[i].data, data_ptr, (size_t)data_len);
            }
            return PP_PLATFORM_STATUS_OK;
        }
    }
    for (uint32_t i = 0u; i < MAX_CLOUD_SLOTS; ++i) {
        if (!hal->cloud[i].used) {
            hal->cloud[i].used = 1u;
            hal->cloud[i].name_len = slot_len;
            memcpy(hal->cloud[i].name, slot_ptr, slot_len);
            hal->cloud[i].data_len = data_len;
            if (data_len > 0u) {
                memcpy(hal->cloud[i].data, data_ptr, (size_t)data_len);
            }
            return PP_PLATFORM_STATUS_OK;
        }
    }
    return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
}

static pp_platform_status_code_t ref_read_cloud_save(
    const void *user_data,
    const uint8_t *slot_ptr,
    uint32_t slot_len,
    uint8_t *out_ptr,
    uint64_t out_cap,
    uint64_t *out_len) {
    const RefPlatformHal *hal = (const RefPlatformHal *)user_data;
    if (hal == NULL || slot_ptr == NULL || slot_len == 0u || slot_len > MAX_KEY_BYTES ||
        out_len == NULL) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_CLOUD_SLOTS; ++i) {
        if (hal->cloud[i].used &&
            bytes_equal(hal->cloud[i].name, hal->cloud[i].name_len, slot_ptr, slot_len)) {
            uint64_t stored = hal->cloud[i].data_len;
            *out_len = stored;
            if (out_cap < stored) {
                return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
            }
            if (stored > 0u) {
                if (out_ptr == NULL) {
                    return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
                }
                memcpy(out_ptr, hal->cloud[i].data, (size_t)stored);
            }
            return PP_PLATFORM_STATUS_OK;
        }
    }
    return PP_PLATFORM_STATUS_NOT_FOUND;
}

static pp_platform_status_code_t ref_set_rich_presence(
    void *user_data,
    const uint8_t *key_ptr,
    uint32_t key_len,
    const uint8_t *value_ptr,
    uint32_t value_len) {
    RefPlatformHal *hal = (RefPlatformHal *)user_data;
    if (hal == NULL || key_ptr == NULL || key_len == 0u || key_len > MAX_KEY_BYTES ||
        value_len > MAX_VALUE_BYTES || (value_len > 0u && value_ptr == NULL)) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_PRESENCE; ++i) {
        if (hal->presence[i].used &&
            bytes_equal(hal->presence[i].key, hal->presence[i].key_len, key_ptr, key_len)) {
            hal->presence[i].value_len = value_len;
            if (value_len > 0u) {
                memcpy(hal->presence[i].value, value_ptr, value_len);
            }
            return PP_PLATFORM_STATUS_OK;
        }
    }
    for (uint32_t i = 0u; i < MAX_PRESENCE; ++i) {
        if (!hal->presence[i].used) {
            hal->presence[i].used = 1u;
            hal->presence[i].key_len = key_len;
            memcpy(hal->presence[i].key, key_ptr, key_len);
            hal->presence[i].value_len = value_len;
            if (value_len > 0u) {
                memcpy(hal->presence[i].value, value_ptr, value_len);
            }
            return PP_PLATFORM_STATUS_OK;
        }
    }
    return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
}

static pp_platform_status_code_t ref_set_overlay_active(void *user_data, uint8_t active) {
    RefPlatformHal *hal = (RefPlatformHal *)user_data;
    if (hal == NULL || active > 1u) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    hal->overlay_active = active;
    return PP_PLATFORM_STATUS_OK;
}

PP_PLATFORM_API pp_platform_status_code_t
playpilot_platform_create_vtable(PpPlatformCAbiVTable *out_vtable) {
    if (out_vtable == NULL) {
        return PP_PLATFORM_STATUS_INVALID_ARGUMENT;
    }
    RefPlatformHal *hal = (RefPlatformHal *)calloc(1u, sizeof(RefPlatformHal));
    if (hal == NULL) {
        return PP_PLATFORM_STATUS_OUT_OF_CAPACITY;
    }
    out_vtable->abi_version = PP_PLATFORM_C_ABI_VERSION;
    out_vtable->struct_size = (uint32_t)sizeof(PpPlatformCAbiVTable);
    out_vtable->user_data = hal;
    out_vtable->destroy_hal = ref_destroy_hal;
    out_vtable->get_status = ref_get_status;
    out_vtable->unlock_achievement = ref_unlock_achievement;
    out_vtable->set_stat_i64 = ref_set_stat_i64;
    out_vtable->write_cloud_save = ref_write_cloud_save;
    out_vtable->read_cloud_save = ref_read_cloud_save;
    out_vtable->set_rich_presence = ref_set_rich_presence;
    out_vtable->set_overlay_active = ref_set_overlay_active;
    return PP_PLATFORM_STATUS_OK;
}
