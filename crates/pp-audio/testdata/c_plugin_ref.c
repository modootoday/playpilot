/* Reference C11 dynamic shared-library plug-in implementing PlayPilot Audio C-ABI v1.
 *
 * Compiled during integration tests (`cargo test -p pp-audio --features c-abi-plugin`)
 * with `-std=c11 -O2 -Wall -Wextra -Werror -shared` to prove real foreign DSP loading,
 * ABA-safe voice handles, hierarchical bus mixing, stereo PCM synthesis, and clean teardown.
 */

#include "playpilot_audio_abi.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

#define MAX_VOICES 64u
#define SAMPLE_RATE_HZ 48000.0f
#define TWO_PI 6.28318530717958647692f
#define HALF_PI 1.57079632679489661923f

typedef struct VoiceSlot {
    uint8_t alive;
    uint32_t generation;
    uint64_t sound_id;
    float gain;
    float pan;
    float pitch;
    float reverb_send;
    uint32_t bus_index;
    uint8_t looping;
    float phase;
} VoiceSlot;

typedef struct RefAudioBackend {
    VoiceSlot voices[MAX_VOICES];
    uint32_t active_voices;
    float bus_gain[PP_AUDIO_BUS_COUNT];
    uint8_t bus_muted[PP_AUDIO_BUS_COUNT];
    float listener_pos[3];
    float listener_forward[3];
    float listener_up[3];
} RefAudioBackend;

static uint32_t next_generation(uint32_t current) {
    uint32_t next = current + 1u;
    return next == 0u ? 1u : next;
}

static uint64_t pack_handle(uint32_t slot_index, uint32_t generation) {
    return ((uint64_t)generation << 32) | (uint64_t)slot_index;
}

static int is_finite_f32(float v) {
    return isfinite(v) ? 1 : 0;
}

static void ref_destroy_backend(void *user_data) {
    free(user_data);
}

static pp_audio_status_t ref_play_sound(
    void *user_data,
    uint64_t sound_id,
    const PpAudioVoiceParamsC *params,
    uint64_t *out_handle) {
    RefAudioBackend *backend = (RefAudioBackend *)user_data;
    if (!backend || !params || !out_handle) {
        return PP_AUDIO_STATUS_INVALID_ARGUMENT;
    }
    if (!is_finite_f32(params->gain) || params->gain < 0.0f ||
        !is_finite_f32(params->pan) || params->pan < -1.0f || params->pan > 1.0f ||
        !is_finite_f32(params->pitch) || params->pitch <= 0.0f ||
        !is_finite_f32(params->reverb_send) || params->reverb_send < 0.0f ||
        params->reverb_send > 1.0f || params->bus_index >= PP_AUDIO_BUS_COUNT ||
        params->looping > 1u ||
        params->reserved[0] != 0u || params->reserved[1] != 0u || params->reserved[2] != 0u) {
        return PP_AUDIO_STATUS_INVALID_ARGUMENT;
    }

    for (uint32_t i = 0u; i < MAX_VOICES; ++i) {
        if (!backend->voices[i].alive) {
            uint32_t gen = next_generation(backend->voices[i].generation);
            VoiceSlot *slot = &backend->voices[i];
            slot->alive = 1u;
            slot->generation = gen;
            slot->sound_id = sound_id;
            slot->gain = params->gain;
            slot->pan = params->pan;
            slot->pitch = params->pitch;
            slot->reverb_send = params->reverb_send;
            slot->bus_index = params->bus_index;
            slot->looping = params->looping;
            slot->phase = 0.0f;
            backend->active_voices += 1u;
            *out_handle = pack_handle(i, gen);
            return PP_AUDIO_STATUS_OK;
        }
    }
    return PP_AUDIO_STATUS_OUT_OF_CAPACITY;
}

static pp_audio_status_t ref_stop_sound(void *user_data, uint64_t handle) {
    RefAudioBackend *backend = (RefAudioBackend *)user_data;
    uint32_t slot_index = (uint32_t)(handle & 0xFFFFFFFFull);
    uint32_t gen = (uint32_t)(handle >> 32);
    if (!backend || gen == 0u || slot_index >= MAX_VOICES) {
        return PP_AUDIO_STATUS_INVALID_HANDLE;
    }
    VoiceSlot *slot = &backend->voices[slot_index];
    if (!slot->alive || slot->generation != gen) {
        return PP_AUDIO_STATUS_INVALID_HANDLE;
    }
    slot->alive = 0u;
    slot->generation = next_generation(slot->generation);
    backend->active_voices -= 1u;
    return PP_AUDIO_STATUS_OK;
}

static pp_audio_status_t ref_set_listener(
    void *user_data,
    const float pos[3],
    const float forward[3],
    const float up[3]) {
    RefAudioBackend *backend = (RefAudioBackend *)user_data;
    if (!backend || !pos || !forward || !up) {
        return PP_AUDIO_STATUS_INVALID_ARGUMENT;
    }
    for (int i = 0; i < 3; ++i) {
        if (!is_finite_f32(pos[i]) || !is_finite_f32(forward[i]) || !is_finite_f32(up[i])) {
            return PP_AUDIO_STATUS_INVALID_ARGUMENT;
        }
    }
    memcpy(backend->listener_pos, pos, sizeof(backend->listener_pos));
    memcpy(backend->listener_forward, forward, sizeof(backend->listener_forward));
    memcpy(backend->listener_up, up, sizeof(backend->listener_up));
    return PP_AUDIO_STATUS_OK;
}

static pp_audio_status_t ref_set_bus_gain(
    void *user_data,
    uint32_t bus_index,
    float gain,
    uint8_t muted) {
    RefAudioBackend *backend = (RefAudioBackend *)user_data;
    if (!backend || bus_index >= PP_AUDIO_BUS_COUNT || !is_finite_f32(gain) || gain < 0.0f ||
        muted > 1u) {
        return PP_AUDIO_STATUS_INVALID_ARGUMENT;
    }
    backend->bus_gain[bus_index] = gain;
    backend->bus_muted[bus_index] = muted;
    return PP_AUDIO_STATUS_OK;
}

static pp_audio_status_t ref_mix_interleaved(
    void *user_data,
    float *out_pcm,
    uint32_t frame_count) {
    RefAudioBackend *backend = (RefAudioBackend *)user_data;
    if (!backend || (frame_count > 0u && !out_pcm)) {
        return PP_AUDIO_STATUS_INVALID_ARGUMENT;
    }
    if (frame_count == 0u) {
        return PP_AUDIO_STATUS_OK;
    }
    memset(out_pcm, 0, (size_t)frame_count * 2u * sizeof(float));

    if (backend->bus_muted[0] != 0u || backend->bus_gain[0] <= 0.0f) {
        return PP_AUDIO_STATUS_OK;
    }
    float master_gain = backend->bus_gain[0];

    for (uint32_t i = 0u; i < MAX_VOICES; ++i) {
        VoiceSlot *slot = &backend->voices[i];
        if (!slot->alive) {
            continue;
        }
        uint32_t b = slot->bus_index;
        if (b != 0u && backend->bus_muted[b] != 0u) {
            continue;
        }
        float bus_scale = b == 0u ? master_gain : master_gain * backend->bus_gain[b];
        float eff_gain = slot->gain * bus_scale;
        if (eff_gain <= 0.0f) {
            continue;
        }
        float pan_angle = (slot->pan + 1.0f) * 0.5f * HALF_PI;
        float gain_l = eff_gain * cosf(pan_angle);
        float gain_r = eff_gain * sinf(pan_angle);
        float base_freq = 220.0f + (float)(slot->sound_id % 440ull);
        float step = TWO_PI * (base_freq * slot->pitch) / SAMPLE_RATE_HZ;
        float phase = slot->phase;
        for (uint32_t f = 0u; f < frame_count; ++f) {
            float sample = sinf(phase);
            out_pcm[f * 2u] += sample * gain_l;
            out_pcm[f * 2u + 1u] += sample * gain_r;
            phase += step;
            if (phase >= TWO_PI) {
                phase -= TWO_PI;
            }
        }
        slot->phase = phase;
    }
    return PP_AUDIO_STATUS_OK;
}

static uint32_t ref_active_voice_count(const void *user_data) {
    const RefAudioBackend *backend = (const RefAudioBackend *)user_data;
    return backend ? backend->active_voices : 0u;
}

PP_AUDIO_API pp_audio_status_t playpilot_audio_create_vtable(PpAudioCAbiVTable *out_vtable) {
    if (!out_vtable) {
        return PP_AUDIO_STATUS_INVALID_ARGUMENT;
    }
    RefAudioBackend *backend = (RefAudioBackend *)calloc(1u, sizeof(RefAudioBackend));
    if (!backend) {
        return PP_AUDIO_STATUS_INTERNAL_ERROR;
    }
    for (uint32_t i = 0u; i < PP_AUDIO_BUS_COUNT; ++i) {
        backend->bus_gain[i] = 1.0f;
        backend->bus_muted[i] = 0u;
    }
    backend->listener_forward[2] = -1.0f;
    backend->listener_up[1] = 1.0f;

    out_vtable->abi_version = PP_AUDIO_C_ABI_VERSION;
    out_vtable->struct_size = (uint32_t)sizeof(PpAudioCAbiVTable);
    out_vtable->user_data = backend;
    out_vtable->destroy_backend = ref_destroy_backend;
    out_vtable->play_sound = ref_play_sound;
    out_vtable->stop_sound = ref_stop_sound;
    out_vtable->set_listener = ref_set_listener;
    out_vtable->set_bus_gain = ref_set_bus_gain;
    out_vtable->mix_interleaved = ref_mix_interleaved;
    out_vtable->active_voice_count = ref_active_voice_count;
    return PP_AUDIO_STATUS_OK;
}
