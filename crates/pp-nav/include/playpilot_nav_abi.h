/* PlayPilot navigation C-ABI v1. Native plug-ins are trusted executable code.
 * Vtable layout matches crates/pp-nav/src/abi.rs; context ownership is carried by the instance external
 * to the frozen vtable. Create must initialize the complete instance on success, and must
 * leave context null on failure or return a context with a valid destroy callback.
 */
#ifndef PLAYPILOT_NAV_ABI_H
#define PLAYPILOT_NAV_ABI_H
#include <stddef.h>
#include <stdint.h>
#if defined(_WIN32)
#define PP_NAV_API __declspec(dllexport)
#else
#define PP_NAV_API __attribute__((visibility("default")))
#endif
#define PP_NAV_C_ABI_VERSION 1u
#define PP_NAV_CREATE_SYMBOL "playpilot_nav_create_vtable"
typedef uint32_t pp_nav_status_t;
enum { PP_NAV_OK=0u, PP_NAV_NOT_FOUND=1u, PP_NAV_INVALID_ARGUMENT=2u,
       PP_NAV_BUFFER_TOO_SMALL=3u, PP_NAV_UNSUPPORTED=4u, PP_NAV_INTERNAL_ERROR=5u };
typedef uint32_t pp_nav_backend_kind_t;
enum { PP_NAV_BUILTIN=0u, PP_NAV_RECAST=1u };
typedef struct PpNavPolyDesc {
    uint32_t index, vertex_count, area_id, flags;
    float center[3], normal[3];
} PpNavPolyDesc;
typedef struct PpNavAgentParams {
    float radius, height, max_speed, max_acceleration, separation_weight;
    float arrival_tolerance, avoidance_horizon;
    uint32_t flags;
} PpNavAgentParams;
typedef struct PpNavCAbiVTable {
    uint32_t abi_version;
    pp_nav_backend_kind_t backend_kind;
    uint32_t (*poly_count)(const void *);
    pp_nav_status_t (*find_nearest_poly)(const void *, const float (*)[3], float, uint32_t *, float (*)[3]);
    pp_nav_status_t (*sample_height)(const void *, uint32_t, const float (*)[2], float *);
    pp_nav_status_t (*find_path)(const void *, const float (*)[3], const float (*)[3], float (*)[3], uint32_t, uint32_t *);
} PpNavCAbiVTable;
typedef struct PpNavPluginInstance {
    uint32_t abi_version, struct_size;
    void *ctx;
    void (*destroy_nav)(void *);
    PpNavCAbiVTable vtable;
} PpNavPluginInstance;
_Static_assert(sizeof(PpNavPluginInstance)==8u+2u*sizeof(void *)+sizeof(PpNavCAbiVTable), "instance size");
_Static_assert(offsetof(PpNavPluginInstance,abi_version)==0u && offsetof(PpNavPluginInstance,struct_size)==4u && offsetof(PpNavPluginInstance,ctx)==8u && offsetof(PpNavPluginInstance,destroy_nav)==8u+sizeof(void *) && offsetof(PpNavPluginInstance,vtable)==8u+2u*sizeof(void *), "instance offsets");
_Static_assert(sizeof(float)==4u, "f32 required");
_Static_assert(sizeof(PpNavPolyDesc)==40u, "poly size");
_Static_assert(offsetof(PpNavPolyDesc,index)==0u && offsetof(PpNavPolyDesc,vertex_count)==4u && offsetof(PpNavPolyDesc,area_id)==8u && offsetof(PpNavPolyDesc,flags)==12u && offsetof(PpNavPolyDesc,center)==16u && offsetof(PpNavPolyDesc,normal)==28u, "poly offsets");
_Static_assert(sizeof(PpNavAgentParams)==32u, "agent size");
_Static_assert(offsetof(PpNavAgentParams,radius)==0u && offsetof(PpNavAgentParams,height)==4u && offsetof(PpNavAgentParams,max_speed)==8u && offsetof(PpNavAgentParams,max_acceleration)==12u && offsetof(PpNavAgentParams,separation_weight)==16u && offsetof(PpNavAgentParams,arrival_tolerance)==20u && offsetof(PpNavAgentParams,avoidance_horizon)==24u && offsetof(PpNavAgentParams,flags)==28u, "agent offsets");
_Static_assert(sizeof(PpNavCAbiVTable)==8u+4u*sizeof(void *), "vtable size");
_Static_assert(offsetof(PpNavCAbiVTable,abi_version)==0u && offsetof(PpNavCAbiVTable,backend_kind)==4u && offsetof(PpNavCAbiVTable,poly_count)==8u && offsetof(PpNavCAbiVTable,find_nearest_poly)==8u+sizeof(void *) && offsetof(PpNavCAbiVTable,sample_height)==8u+2u*sizeof(void *) && offsetof(PpNavCAbiVTable,find_path)==8u+3u*sizeof(void *), "vtable offsets");
/* For BUFFER_TOO_SMALL, out_count receives required capacity, without writing beyond cap. */
PP_NAV_API pp_nav_status_t playpilot_nav_create_vtable(PpNavPluginInstance *out_instance);
#endif
