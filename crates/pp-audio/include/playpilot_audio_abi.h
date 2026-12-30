/* PlayPilot Audio C-ABI v1 Header
 *
 * Matches `crates/pp-audio/src/abi.rs` byte-for-byte on 64-bit platforms.
 * Zero implicit padding; all enums use uint32_t discriminants and booleans use uint8_t.
 */

#ifndef PLAYPILOT_AUDIO_ABI_H
#define PLAYPILOT_AUDIO_ABI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#define PP_AUDIO_API __declspec(dllexport)
#else
#define PP_AUDIO_API __attribute__((visibility("default")))
#endif

#define PP_AUDIO_C_ABI_VERSION 1u
#define PP_AUDIO_CREATE_SYMBOL "playpilot_audio_create_vtable"
#define PP_AUDIO_BUS_COUNT 6u

typedef uint32_t pp_audio_status_t;
enum {
    PP_AUDIO_STATUS_OK = 0u,
    PP_AUDIO_STATUS_INVALID_ARGUMENT = 1u,
    PP_AUDIO_STATUS_INVALID_HANDLE = 2u,
    PP_AUDIO_STATUS_OUT_OF_CAPACITY = 3u,
    PP_AUDIO_STATUS_UNSUPPORTED = 4u,
    PP_AUDIO_STATUS_DEVICE_UNAVAILABLE = 5u,
    PP_AUDIO_STATUS_INTERNAL_ERROR = 6u
};

typedef uint32_t pp_audio_backend_kind_t;
enum {
    PP_AUDIO_BACKEND_NULL = 0u,
    PP_AUDIO_BACKEND_CPAL = 1u,
    PP_AUDIO_BACKEND_WEB_AUDIO = 2u,
    PP_AUDIO_BACKEND_PLUGIN = 3u
};

typedef struct PpAudioVoiceParamsC {
    float gain;
    float pan;
    float pitch;
    float reverb_send;
    uint32_t bus_index;
    uint8_t looping;
    uint8_t reserved[3];
} PpAudioVoiceParamsC;

typedef struct PpAudioCAbiVTable {
    uint32_t abi_version;
    uint32_t struct_size;
    void *user_data;
    void (*destroy_backend)(void *user_data);
    pp_audio_status_t (*play_sound)(
        void *user_data,
        uint64_t sound_id,
        const PpAudioVoiceParamsC *params,
        uint64_t *out_handle);
    pp_audio_status_t (*stop_sound)(void *user_data, uint64_t handle);
    pp_audio_status_t (*set_listener)(
        void *user_data,
        const float pos[3],
        const float forward[3],
        const float up[3]);
    pp_audio_status_t (*set_bus_gain)(
        void *user_data,
        uint32_t bus_index,
        float gain,
        uint8_t muted);
    pp_audio_status_t (*mix_interleaved)(
        void *user_data,
        float *out_pcm,
        uint32_t frame_count);
    uint32_t (*active_voice_count)(const void *user_data);
} PpAudioCAbiVTable;

_Static_assert(sizeof(PpAudioVoiceParamsC) == 24u, "PpAudioVoiceParamsC size mismatch");
_Static_assert(
    sizeof(PpAudioCAbiVTable) == 16u + 7u * sizeof(void *),
    "PpAudioCAbiVTable size mismatch");

PP_AUDIO_API pp_audio_status_t playpilot_audio_create_vtable(PpAudioCAbiVTable *out_vtable);

#ifdef __cplusplus
}
#endif

#endif /* PLAYPILOT_AUDIO_ABI_H */
