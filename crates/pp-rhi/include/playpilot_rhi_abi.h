/* PlayPilot RHI C-ABI v1 Header
 *
 * Matches `crates/pp-rhi/src/abi.rs` byte-for-byte on 64-bit platforms.
 * Zero implicit padding; all enums use uint32_t discriminants and booleans use uint8_t.
 */

#ifndef PLAYPILOT_RHI_ABI_H
#define PLAYPILOT_RHI_ABI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#define PP_RHI_API __declspec(dllexport)
#else
#define PP_RHI_API __attribute__((visibility("default")))
#endif

#define PP_RHI_C_ABI_VERSION 1u
#define PP_RHI_CREATE_SYMBOL "playpilot_rhi_create_vtable"

typedef uint32_t pp_rhi_status_t;
enum {
    PP_RHI_STATUS_OK = 0u,
    PP_RHI_STATUS_INVALID_ARGUMENT = 1u,
    PP_RHI_STATUS_INVALID_HANDLE = 2u,
    PP_RHI_STATUS_OUT_OF_MEMORY = 3u,
    PP_RHI_STATUS_OUT_OF_CAPACITY = 4u,
    PP_RHI_STATUS_UNSUPPORTED = 5u,
    PP_RHI_STATUS_DEVICE_LOST = 6u,
    PP_RHI_STATUS_INTERNAL_ERROR = 7u
};

typedef uint32_t pp_rhi_backend_kind_t;
enum {
    PP_RHI_BACKEND_NULL = 0u,
    PP_RHI_BACKEND_WGPU = 1u,
    PP_RHI_BACKEND_VULKAN = 2u,
    PP_RHI_BACKEND_DX12 = 3u
};

enum {
    PP_RHI_BUFFER_USAGE_VERTEX = 1u << 0,
    PP_RHI_BUFFER_USAGE_INDEX = 1u << 1,
    PP_RHI_BUFFER_USAGE_UNIFORM = 1u << 2,
    PP_RHI_BUFFER_USAGE_STORAGE = 1u << 3,
    PP_RHI_BUFFER_USAGE_COPY_SRC = 1u << 4,
    PP_RHI_BUFFER_USAGE_COPY_DST = 1u << 5,
    PP_RHI_BUFFER_USAGE_INDIRECT = 1u << 6,
    PP_RHI_BUFFER_USAGE_MAP_READ = 1u << 7,
    PP_RHI_BUFFER_USAGE_MAP_WRITE = 1u << 8,
    PP_RHI_BUFFER_USAGE_ALL_BITS = 0x1FFu
};

enum {
    PP_RHI_TEXTURE_USAGE_COPY_SRC = 1u << 0,
    PP_RHI_TEXTURE_USAGE_COPY_DST = 1u << 1,
    PP_RHI_TEXTURE_USAGE_SAMPLED = 1u << 2,
    PP_RHI_TEXTURE_USAGE_STORAGE = 1u << 3,
    PP_RHI_TEXTURE_USAGE_RENDER_ATTACHMENT = 1u << 4,
    PP_RHI_TEXTURE_USAGE_ALL_BITS = 0x1Fu
};

enum {
    PP_RHI_SHADER_STAGE_VERTEX = 1u << 0,
    PP_RHI_SHADER_STAGE_FRAGMENT = 1u << 1,
    PP_RHI_SHADER_STAGE_COMPUTE = 1u << 2,
    PP_RHI_SHADER_STAGE_ALL_BITS = 0x7u
};

typedef uint32_t pp_rhi_shader_format_t;
enum {
    PP_RHI_SHADER_FORMAT_WGSL = 0u,
    PP_RHI_SHADER_FORMAT_SPIRV = 1u,
    PP_RHI_SHADER_FORMAT_DXIL = 2u,
    PP_RHI_SHADER_FORMAT_MSL = 3u
};

typedef uint32_t pp_rhi_texture_format_t;
enum {
    PP_RHI_TEX_UNKNOWN = 0u,
    PP_RHI_TEX_R8_UNORM = 1u,
    PP_RHI_TEX_RG8_UNORM = 2u,
    PP_RHI_TEX_RGBA8_UNORM = 3u,
    PP_RHI_TEX_RGBA8_UNORM_SRGB = 4u,
    PP_RHI_TEX_BGRA8_UNORM = 5u,
    PP_RHI_TEX_BGRA8_UNORM_SRGB = 6u,
    PP_RHI_TEX_RG16_FLOAT = 7u,
    PP_RHI_TEX_RGBA16_FLOAT = 8u,
    PP_RHI_TEX_R32_FLOAT = 9u,
    PP_RHI_TEX_RG32_FLOAT = 10u,
    PP_RHI_TEX_RGBA32_FLOAT = 11u,
    PP_RHI_TEX_DEPTH16_UNORM = 12u,
    PP_RHI_TEX_DEPTH24_PLUS = 13u,
    PP_RHI_TEX_DEPTH32_FLOAT = 14u,
    PP_RHI_TEX_DEPTH24_PLUS_STENCIL8 = 15u,
    PP_RHI_TEX_BC1_RGBA_UNORM = 16u,
    PP_RHI_TEX_BC3_RGBA_UNORM = 17u,
    PP_RHI_TEX_BC5_RG_UNORM = 18u,
    PP_RHI_TEX_BC7_RGBA_UNORM = 19u
};

typedef uint32_t pp_rhi_cull_mode_t;
enum {
    PP_RHI_CULL_NONE = 0u,
    PP_RHI_CULL_FRONT = 1u,
    PP_RHI_CULL_BACK = 2u
};

typedef uint32_t pp_rhi_primitive_topology_t;
enum {
    PP_RHI_TOPOLOGY_TRIANGLE_LIST = 0u,
    PP_RHI_TOPOLOGY_TRIANGLE_STRIP = 1u,
    PP_RHI_TOPOLOGY_LINE_LIST = 2u,
    PP_RHI_TOPOLOGY_LINE_STRIP = 3u,
    PP_RHI_TOPOLOGY_POINT_LIST = 4u
};

typedef struct PpRhiRawHandle {
    uint32_t index;
    uint32_t generation;
} PpRhiRawHandle;

typedef struct PpRhiBufferDesc {
    uint64_t size_bytes;
    uint32_t usage;
    uint32_t reserved;
} PpRhiBufferDesc;

typedef struct PpRhiTextureDesc {
    uint32_t width;
    uint32_t height;
    uint32_t depth_or_layers;
    uint32_t mip_levels;
    uint32_t sample_count;
    pp_rhi_texture_format_t format;
    uint32_t usage;
    uint32_t reserved;
} PpRhiTextureDesc;

typedef struct PpRhiShaderDesc {
    uint32_t stage;
    pp_rhi_shader_format_t source_format;
    uint64_t code_size_bytes;
    uint32_t entry_point_len;
    uint32_t reserved;
} PpRhiShaderDesc;

typedef struct PpRhiPipelineDesc {
    PpRhiRawHandle vertex_shader;
    PpRhiRawHandle fragment_shader;
    PpRhiRawHandle compute_shader;
    pp_rhi_texture_format_t color_format;
    pp_rhi_texture_format_t depth_format;
    pp_rhi_cull_mode_t cull_mode;
    pp_rhi_primitive_topology_t topology;
    uint8_t depth_write_enabled;
    uint8_t depth_test_enabled;
    uint8_t sample_count;
    uint8_t reserved;
} PpRhiPipelineDesc;

typedef struct PpRhiDeviceLimits {
    uint64_t max_buffer_size_bytes;
    uint64_t max_uniform_buffer_binding_size;
    uint64_t max_storage_buffer_binding_size;
    uint32_t max_texture_dimension_2d;
    uint32_t max_texture_dimension_3d;
    uint32_t max_texture_array_layers;
    uint32_t max_compute_workgroup_size_x;
    uint32_t max_compute_workgroup_size_y;
    uint32_t max_compute_workgroup_size_z;
    uint32_t max_bind_groups;
    uint32_t min_uniform_buffer_offset_alignment;
    uint32_t min_storage_buffer_offset_alignment;
    uint32_t reserved;
} PpRhiDeviceLimits;

typedef struct PpRhiCapabilities {
    pp_rhi_backend_kind_t backend;
    uint8_t supports_compute;
    uint8_t supports_bindless;
    uint8_t supports_mesh_shaders;
    uint8_t supports_ray_tracing;
    uint8_t supports_async_compute;
    uint8_t supports_timestamps;
    uint8_t reserved[6];
    PpRhiDeviceLimits limits;
} PpRhiCapabilities;

typedef struct PpRhiResourceCounts {
    uint32_t buffers;
    uint32_t textures;
    uint32_t shaders;
    uint32_t pipelines;
    uint32_t bind_groups;
    uint32_t reserved;
} PpRhiResourceCounts;

typedef struct PpRhiCAbiVTable {
    uint32_t abi_version;
    uint32_t struct_size;
    void *user_data;
    void (*destroy_device)(void *user_data);
    pp_rhi_status_t (*get_capabilities)(const void *user_data, PpRhiCapabilities *out_caps);
    pp_rhi_status_t (*create_buffer)(
        void *user_data,
        const PpRhiBufferDesc *desc,
        PpRhiRawHandle *out_handle);
    pp_rhi_status_t (*destroy_buffer)(void *user_data, PpRhiRawHandle handle);
    pp_rhi_status_t (*write_buffer)(
        void *user_data,
        PpRhiRawHandle handle,
        uint64_t offset_bytes,
        const uint8_t *data_ptr,
        uint64_t data_len);
    pp_rhi_status_t (*create_texture)(
        void *user_data,
        const PpRhiTextureDesc *desc,
        PpRhiRawHandle *out_handle);
    pp_rhi_status_t (*destroy_texture)(void *user_data, PpRhiRawHandle handle);
    pp_rhi_status_t (*create_shader_module)(
        void *user_data,
        const PpRhiShaderDesc *desc,
        const uint8_t *code_ptr,
        const uint8_t *entry_ptr,
        PpRhiRawHandle *out_handle);
    pp_rhi_status_t (*destroy_shader_module)(void *user_data, PpRhiRawHandle handle);
    pp_rhi_status_t (*create_render_pipeline)(
        void *user_data,
        const PpRhiPipelineDesc *desc,
        PpRhiRawHandle *out_handle);
    pp_rhi_status_t (*create_compute_pipeline)(
        void *user_data,
        const PpRhiPipelineDesc *desc,
        PpRhiRawHandle *out_handle);
    pp_rhi_status_t (*destroy_pipeline)(void *user_data, PpRhiRawHandle handle);
    uint64_t (*tracked_memory_bytes)(const void *user_data);
    pp_rhi_status_t (*live_resource_counts)(
        const void *user_data,
        PpRhiResourceCounts *out_counts);
} PpRhiCAbiVTable;

_Static_assert(sizeof(PpRhiRawHandle) == 8u, "PpRhiRawHandle size mismatch");
_Static_assert(sizeof(PpRhiBufferDesc) == 16u, "PpRhiBufferDesc size mismatch");
_Static_assert(sizeof(PpRhiTextureDesc) == 32u, "PpRhiTextureDesc size mismatch");
_Static_assert(sizeof(PpRhiShaderDesc) == 24u, "PpRhiShaderDesc size mismatch");
_Static_assert(sizeof(PpRhiPipelineDesc) == 44u, "PpRhiPipelineDesc size mismatch");
_Static_assert(sizeof(PpRhiDeviceLimits) == 64u, "PpRhiDeviceLimits size mismatch");
_Static_assert(sizeof(PpRhiCapabilities) == 80u, "PpRhiCapabilities size mismatch");
_Static_assert(sizeof(PpRhiResourceCounts) == 24u, "PpRhiResourceCounts size mismatch");
_Static_assert(
    sizeof(PpRhiCAbiVTable) == 16u + 14u * sizeof(void *),
    "PpRhiCAbiVTable size mismatch");

PP_RHI_API pp_rhi_status_t playpilot_rhi_create_vtable(PpRhiCAbiVTable *out_vtable);

#ifdef __cplusplus
}
#endif

#endif /* PLAYPILOT_RHI_ABI_H */
