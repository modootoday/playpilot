/* Reference C11 dynamic shared-library plug-in implementing PlayPilot RHI C-ABI v1.
 *
 * Compiled during integration tests (`cargo test -p pp-rhi --features c-abi-plugin`)
 * with `-std=c11 -O2 -Wall -Wextra -Werror -shared` to prove real foreign backend
 * loading, handle ABA safety, command validation, and zero-leak teardown.
 */

#include "playpilot_rhi_abi.h"

#include <stdlib.h>
#include <string.h>

#define MAX_SLOTS 128u

typedef struct BufferSlot {
    uint8_t alive;
    uint32_t generation;
    uint64_t size_bytes;
    uint32_t usage;
} BufferSlot;

typedef struct TextureSlot {
    uint8_t alive;
    uint32_t generation;
    uint64_t estimated_bytes;
} TextureSlot;

typedef struct ShaderSlot {
    uint8_t alive;
    uint32_t generation;
    uint32_t stage;
} ShaderSlot;

typedef struct PipelineSlot {
    uint8_t alive;
    uint32_t generation;
    uint8_t is_compute;
} PipelineSlot;

typedef struct RefRhiDevice {
    BufferSlot buffers[MAX_SLOTS];
    TextureSlot textures[MAX_SLOTS];
    ShaderSlot shaders[MAX_SLOTS];
    PipelineSlot pipelines[MAX_SLOTS];
    uint32_t live_buffers;
    uint32_t live_textures;
    uint32_t live_shaders;
    uint32_t live_pipelines;
    uint64_t tracked_memory_bytes;
} RefRhiDevice;

static uint32_t next_generation(uint32_t current) {
    uint32_t next = current + 1u;
    return next == 0u ? 1u : next;
}

static uint64_t format_bytes_per_unit(pp_rhi_texture_format_t format, uint32_t *out_block) {
    switch (format) {
        case PP_RHI_TEX_R8_UNORM:
            *out_block = 1u;
            return 1u;
        case PP_RHI_TEX_RG8_UNORM:
        case PP_RHI_TEX_DEPTH16_UNORM:
            *out_block = 1u;
            return 2u;
        case PP_RHI_TEX_RGBA8_UNORM:
        case PP_RHI_TEX_RGBA8_UNORM_SRGB:
        case PP_RHI_TEX_BGRA8_UNORM:
        case PP_RHI_TEX_BGRA8_UNORM_SRGB:
        case PP_RHI_TEX_RG16_FLOAT:
        case PP_RHI_TEX_R32_FLOAT:
        case PP_RHI_TEX_DEPTH24_PLUS:
        case PP_RHI_TEX_DEPTH32_FLOAT:
        case PP_RHI_TEX_DEPTH24_PLUS_STENCIL8:
            *out_block = 1u;
            return 4u;
        case PP_RHI_TEX_RGBA16_FLOAT:
        case PP_RHI_TEX_RG32_FLOAT:
            *out_block = 1u;
            return 8u;
        case PP_RHI_TEX_RGBA32_FLOAT:
            *out_block = 1u;
            return 16u;
        case PP_RHI_TEX_BC1_RGBA_UNORM:
            *out_block = 4u;
            return 8u;
        case PP_RHI_TEX_BC3_RGBA_UNORM:
        case PP_RHI_TEX_BC5_RG_UNORM:
        case PP_RHI_TEX_BC7_RGBA_UNORM:
            *out_block = 4u;
            return 16u;
        default:
            *out_block = 0u;
            return 0u;
    }
}

static int estimate_texture_bytes(const PpRhiTextureDesc *desc, uint64_t *out_bytes) {
    uint32_t block = 0u;
    uint64_t bpu = format_bytes_per_unit(desc->format, &block);
    if (bpu == 0u || block == 0u) {
        return 0;
    }
    uint64_t total = 0u;
    uint32_t w = desc->width;
    uint32_t h = desc->height;
    for (uint32_t mip = 0u; mip < desc->mip_levels; ++mip) {
        uint64_t bw = ((uint64_t)w + (uint64_t)block - 1u) / (uint64_t)block;
        uint64_t bh = ((uint64_t)h + (uint64_t)block - 1u) / (uint64_t)block;
        if (bw == 0u) {
            bw = 1u;
        }
        if (bh == 0u) {
            bh = 1u;
        }
        uint64_t mip_bytes = bw * bh * (uint64_t)desc->depth_or_layers * bpu;
        mip_bytes *= (uint64_t)desc->sample_count;
        total += mip_bytes;
        w = w > 1u ? w / 2u : 1u;
        h = h > 1u ? h / 2u : 1u;
    }
    *out_bytes = total;
    return 1;
}

static int shader_alive_with_stage(
    const RefRhiDevice *dev,
    PpRhiRawHandle handle,
    uint32_t required_stage) {
    if (handle.generation == 0u || handle.index >= MAX_SLOTS) {
        return 0;
    }
    const ShaderSlot *slot = &dev->shaders[handle.index];
    if (!slot->alive || slot->generation != handle.generation) {
        return 0;
    }
    return (slot->stage & required_stage) != 0u;
}

static void ref_destroy_device(void *user_data) {
    free(user_data);
}

static pp_rhi_status_t ref_get_capabilities(const void *user_data, PpRhiCapabilities *out_caps) {
    if (!user_data || !out_caps) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    memset(out_caps, 0, sizeof(*out_caps));
    out_caps->backend = PP_RHI_BACKEND_VULKAN;
    out_caps->supports_compute = 1u;
    out_caps->supports_bindless = 1u;
    out_caps->supports_timestamps = 1u;
    out_caps->limits.max_buffer_size_bytes = 256ull * 1024ull * 1024ull;
    out_caps->limits.max_uniform_buffer_binding_size = 64u * 1024u;
    out_caps->limits.max_storage_buffer_binding_size = 128ull * 1024ull * 1024ull;
    out_caps->limits.max_texture_dimension_2d = 8192u;
    out_caps->limits.max_texture_dimension_3d = 2048u;
    out_caps->limits.max_texture_array_layers = 256u;
    out_caps->limits.max_compute_workgroup_size_x = 256u;
    out_caps->limits.max_compute_workgroup_size_y = 256u;
    out_caps->limits.max_compute_workgroup_size_z = 64u;
    out_caps->limits.max_bind_groups = 4u;
    out_caps->limits.min_uniform_buffer_offset_alignment = 256u;
    out_caps->limits.min_storage_buffer_offset_alignment = 256u;
    return PP_RHI_STATUS_OK;
}

static pp_rhi_status_t ref_create_buffer(
    void *user_data,
    const PpRhiBufferDesc *desc,
    PpRhiRawHandle *out_handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || !desc || !out_handle) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (desc->size_bytes == 0u || desc->reserved != 0u || desc->usage == 0u ||
        (desc->usage & ~PP_RHI_BUFFER_USAGE_ALL_BITS) != 0u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_SLOTS; ++i) {
        if (!dev->buffers[i].alive) {
            uint32_t gen = next_generation(dev->buffers[i].generation);
            dev->buffers[i].alive = 1u;
            dev->buffers[i].generation = gen;
            dev->buffers[i].size_bytes = desc->size_bytes;
            dev->buffers[i].usage = desc->usage;
            dev->live_buffers += 1u;
            dev->tracked_memory_bytes += desc->size_bytes;
            out_handle->index = i;
            out_handle->generation = gen;
            return PP_RHI_STATUS_OK;
        }
    }
    return PP_RHI_STATUS_OUT_OF_CAPACITY;
}

static pp_rhi_status_t ref_destroy_buffer(void *user_data, PpRhiRawHandle handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || handle.generation == 0u || handle.index >= MAX_SLOTS) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    BufferSlot *slot = &dev->buffers[handle.index];
    if (!slot->alive || slot->generation != handle.generation) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    slot->alive = 0u;
    slot->generation = next_generation(slot->generation);
    dev->tracked_memory_bytes -= slot->size_bytes;
    slot->size_bytes = 0u;
    slot->usage = 0u;
    dev->live_buffers -= 1u;
    return PP_RHI_STATUS_OK;
}

static pp_rhi_status_t ref_write_buffer(
    void *user_data,
    PpRhiRawHandle handle,
    uint64_t offset_bytes,
    const uint8_t *data_ptr,
    uint64_t data_len) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || handle.generation == 0u || handle.index >= MAX_SLOTS) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    const BufferSlot *slot = &dev->buffers[handle.index];
    if (!slot->alive || slot->generation != handle.generation) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    if ((slot->usage & PP_RHI_BUFFER_USAGE_COPY_DST) == 0u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (data_len > 0u && !data_ptr) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (offset_bytes > slot->size_bytes || data_len > slot->size_bytes - offset_bytes) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    return PP_RHI_STATUS_OK;
}

static pp_rhi_status_t ref_create_texture(
    void *user_data,
    const PpRhiTextureDesc *desc,
    PpRhiRawHandle *out_handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || !desc || !out_handle) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (desc->width == 0u || desc->height == 0u || desc->depth_or_layers == 0u ||
        desc->mip_levels == 0u || desc->reserved != 0u || desc->usage == 0u ||
        (desc->usage & ~PP_RHI_TEXTURE_USAGE_ALL_BITS) != 0u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (desc->sample_count != 1u && desc->sample_count != 2u &&
        desc->sample_count != 4u && desc->sample_count != 8u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    uint64_t bytes = 0u;
    if (!estimate_texture_bytes(desc, &bytes)) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_SLOTS; ++i) {
        if (!dev->textures[i].alive) {
            uint32_t gen = next_generation(dev->textures[i].generation);
            dev->textures[i].alive = 1u;
            dev->textures[i].generation = gen;
            dev->textures[i].estimated_bytes = bytes;
            dev->live_textures += 1u;
            dev->tracked_memory_bytes += bytes;
            out_handle->index = i;
            out_handle->generation = gen;
            return PP_RHI_STATUS_OK;
        }
    }
    return PP_RHI_STATUS_OUT_OF_CAPACITY;
}

static pp_rhi_status_t ref_destroy_texture(void *user_data, PpRhiRawHandle handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || handle.generation == 0u || handle.index >= MAX_SLOTS) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    TextureSlot *slot = &dev->textures[handle.index];
    if (!slot->alive || slot->generation != handle.generation) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    slot->alive = 0u;
    slot->generation = next_generation(slot->generation);
    dev->tracked_memory_bytes -= slot->estimated_bytes;
    slot->estimated_bytes = 0u;
    dev->live_textures -= 1u;
    return PP_RHI_STATUS_OK;
}

static pp_rhi_status_t ref_create_shader_module(
    void *user_data,
    const PpRhiShaderDesc *desc,
    const uint8_t *code_ptr,
    const uint8_t *entry_ptr,
    PpRhiRawHandle *out_handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || !desc || !code_ptr || !entry_ptr || !out_handle) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (desc->reserved != 0u || desc->stage == 0u ||
        (desc->stage & ~PP_RHI_SHADER_STAGE_ALL_BITS) != 0u ||
        desc->code_size_bytes == 0u || desc->entry_point_len == 0u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    for (uint32_t i = 0u; i < MAX_SLOTS; ++i) {
        if (!dev->shaders[i].alive) {
            uint32_t gen = next_generation(dev->shaders[i].generation);
            dev->shaders[i].alive = 1u;
            dev->shaders[i].generation = gen;
            dev->shaders[i].stage = desc->stage;
            dev->live_shaders += 1u;
            out_handle->index = i;
            out_handle->generation = gen;
            return PP_RHI_STATUS_OK;
        }
    }
    return PP_RHI_STATUS_OUT_OF_CAPACITY;
}

static pp_rhi_status_t ref_destroy_shader_module(void *user_data, PpRhiRawHandle handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || handle.generation == 0u || handle.index >= MAX_SLOTS) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    ShaderSlot *slot = &dev->shaders[handle.index];
    if (!slot->alive || slot->generation != handle.generation) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    slot->alive = 0u;
    slot->generation = next_generation(slot->generation);
    slot->stage = 0u;
    dev->live_shaders -= 1u;
    return PP_RHI_STATUS_OK;
}

static pp_rhi_status_t ref_create_render_pipeline(
    void *user_data,
    const PpRhiPipelineDesc *desc,
    PpRhiRawHandle *out_handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || !desc || !out_handle || desc->reserved != 0u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (!shader_alive_with_stage(dev, desc->vertex_shader, PP_RHI_SHADER_STAGE_VERTEX)) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    if (desc->fragment_shader.generation != 0u &&
        !shader_alive_with_stage(dev, desc->fragment_shader, PP_RHI_SHADER_STAGE_FRAGMENT)) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    for (uint32_t i = 0u; i < MAX_SLOTS; ++i) {
        if (!dev->pipelines[i].alive) {
            uint32_t gen = next_generation(dev->pipelines[i].generation);
            dev->pipelines[i].alive = 1u;
            dev->pipelines[i].generation = gen;
            dev->pipelines[i].is_compute = 0u;
            dev->live_pipelines += 1u;
            out_handle->index = i;
            out_handle->generation = gen;
            return PP_RHI_STATUS_OK;
        }
    }
    return PP_RHI_STATUS_OUT_OF_CAPACITY;
}

static pp_rhi_status_t ref_create_compute_pipeline(
    void *user_data,
    const PpRhiPipelineDesc *desc,
    PpRhiRawHandle *out_handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || !desc || !out_handle || desc->reserved != 0u) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    if (!shader_alive_with_stage(dev, desc->compute_shader, PP_RHI_SHADER_STAGE_COMPUTE)) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    for (uint32_t i = 0u; i < MAX_SLOTS; ++i) {
        if (!dev->pipelines[i].alive) {
            uint32_t gen = next_generation(dev->pipelines[i].generation);
            dev->pipelines[i].alive = 1u;
            dev->pipelines[i].generation = gen;
            dev->pipelines[i].is_compute = 1u;
            dev->live_pipelines += 1u;
            out_handle->index = i;
            out_handle->generation = gen;
            return PP_RHI_STATUS_OK;
        }
    }
    return PP_RHI_STATUS_OUT_OF_CAPACITY;
}

static pp_rhi_status_t ref_destroy_pipeline(void *user_data, PpRhiRawHandle handle) {
    RefRhiDevice *dev = (RefRhiDevice *)user_data;
    if (!dev || handle.generation == 0u || handle.index >= MAX_SLOTS) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    PipelineSlot *slot = &dev->pipelines[handle.index];
    if (!slot->alive || slot->generation != handle.generation) {
        return PP_RHI_STATUS_INVALID_HANDLE;
    }
    slot->alive = 0u;
    slot->generation = next_generation(slot->generation);
    slot->is_compute = 0u;
    dev->live_pipelines -= 1u;
    return PP_RHI_STATUS_OK;
}

static uint64_t ref_tracked_memory_bytes(const void *user_data) {
    const RefRhiDevice *dev = (const RefRhiDevice *)user_data;
    return dev ? dev->tracked_memory_bytes : 0u;
}

static pp_rhi_status_t ref_live_resource_counts(
    const void *user_data,
    PpRhiResourceCounts *out_counts) {
    const RefRhiDevice *dev = (const RefRhiDevice *)user_data;
    if (!dev || !out_counts) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    out_counts->buffers = dev->live_buffers;
    out_counts->textures = dev->live_textures;
    out_counts->shaders = dev->live_shaders;
    out_counts->pipelines = dev->live_pipelines;
    out_counts->bind_groups = 0u;
    out_counts->reserved = 0u;
    return PP_RHI_STATUS_OK;
}

PP_RHI_API pp_rhi_status_t playpilot_rhi_create_vtable(PpRhiCAbiVTable *out_vtable) {
    if (!out_vtable) {
        return PP_RHI_STATUS_INVALID_ARGUMENT;
    }
    RefRhiDevice *dev = (RefRhiDevice *)calloc(1u, sizeof(RefRhiDevice));
    if (!dev) {
        return PP_RHI_STATUS_OUT_OF_MEMORY;
    }
    out_vtable->abi_version = PP_RHI_C_ABI_VERSION;
    out_vtable->struct_size = (uint32_t)sizeof(PpRhiCAbiVTable);
    out_vtable->user_data = dev;
    out_vtable->destroy_device = ref_destroy_device;
    out_vtable->get_capabilities = ref_get_capabilities;
    out_vtable->create_buffer = ref_create_buffer;
    out_vtable->destroy_buffer = ref_destroy_buffer;
    out_vtable->write_buffer = ref_write_buffer;
    out_vtable->create_texture = ref_create_texture;
    out_vtable->destroy_texture = ref_destroy_texture;
    out_vtable->create_shader_module = ref_create_shader_module;
    out_vtable->destroy_shader_module = ref_destroy_shader_module;
    out_vtable->create_render_pipeline = ref_create_render_pipeline;
    out_vtable->create_compute_pipeline = ref_create_compute_pipeline;
    out_vtable->destroy_pipeline = ref_destroy_pipeline;
    out_vtable->tracked_memory_bytes = ref_tracked_memory_bytes;
    out_vtable->live_resource_counts = ref_live_resource_counts;
    return PP_RHI_STATUS_OK;
}
