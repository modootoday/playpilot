/* Reference flat two-triangle square, not a Recast implementation. */
#include "playpilot_nav_abi.h"
#include <math.h>
#include <stdlib.h>
#include <stdatomic.h>

static _Atomic uint32_t destroy_count = 0u;

typedef struct RefNav { float elevation; } RefNav;
static int finite3(const float (*p)[3]) {
    return p != NULL && isfinite((*p)[0]) && isfinite((*p)[1]) && isfinite((*p)[2]);
}
static float clamp4(float x) { return x < 0.0f ? 0.0f : (x > 4.0f ? 4.0f : x); }
static uint32_t count(const void *ctx) { return ctx == NULL ? 0u : 2u; }
static pp_nav_status_t nearest(const void *ctx, const float (*q)[3], float distance,
                              uint32_t *poly, float (*out)[3]) {
    if (ctx == NULL || !finite3(q) || isnan(distance) || distance < 0.0f || poly == NULL || out == NULL)
        return PP_NAV_INVALID_ARGUMENT;
    const RefNav *nav = (const RefNav *)ctx;
    float x=clamp4((*q)[0]), z=clamp4((*q)[2]), y=nav->elevation;
    float dx=x-(*q)[0], dy=y-(*q)[1], dz=z-(*q)[2];
    if (dx*dx+dy*dy+dz*dz > distance*distance) return PP_NAV_NOT_FOUND;
    *poly = x <= z ? 0u : 1u;
    (*out)[0]=x; (*out)[1]=y; (*out)[2]=z;
    return PP_NAV_OK;
}
static pp_nav_status_t height(const void *ctx, uint32_t poly, const float (*xz)[2], float *out) {
    if (ctx == NULL || xz == NULL || out == NULL || !isfinite((*xz)[0]) || !isfinite((*xz)[1]))
        return PP_NAV_INVALID_ARGUMENT;
    float x=(*xz)[0], z=(*xz)[1];
    if (poly >= 2u || x<0.0f || x>4.0f || z<0.0f || z>4.0f ||
        (poly==0u && x>z) || (poly==1u && x<z)) return PP_NAV_NOT_FOUND;
    *out=((const RefNav *)ctx)->elevation;
    return PP_NAV_OK;
}
static pp_nav_status_t path(const void *ctx, const float (*start)[3], const float (*goal)[3],
                           float (*out)[3], uint32_t cap, uint32_t *out_count) {
    if (ctx == NULL || !finite3(start) || !finite3(goal) || out_count==NULL) return PP_NAV_INVALID_ARGUMENT;
    float a[3], b[3]; uint32_t poly;
    pp_nav_status_t s=nearest(ctx,start,INFINITY,&poly,&a);
    if (s!=PP_NAV_OK) return s;
    s=nearest(ctx,goal,INFINITY,&poly,&b);
    if (s!=PP_NAV_OK) return s;
    *out_count=(a[0]==b[0] && a[2]==b[2]) ? 1u : 2u;
    if (cap < *out_count) return PP_NAV_BUFFER_TOO_SMALL;
    if (out==NULL) return PP_NAV_INVALID_ARGUMENT;
    for (size_t i=0; i<3u; ++i) { out[0][i]=a[i]; if (*out_count==2u) out[1][i]=b[i]; }
    return PP_NAV_OK;
}
static void destroy_nav(void *ctx) { if (ctx != NULL) { free(ctx); atomic_fetch_add(&destroy_count, 1u); } }
PP_NAV_API pp_nav_status_t playpilot_nav_create_vtable(PpNavPluginInstance *out) {
    if (out==NULL) return PP_NAV_INVALID_ARGUMENT;
    *out=(PpNavPluginInstance){0};
    RefNav *nav=(RefNav *)calloc(1u,sizeof(RefNav));
    if (nav==NULL) return PP_NAV_INTERNAL_ERROR;
    nav->elevation=0.0f;
    *out=(PpNavPluginInstance){PP_NAV_C_ABI_VERSION,(uint32_t)sizeof(PpNavPluginInstance),nav,destroy_nav,
        {PP_NAV_C_ABI_VERSION,PP_NAV_RECAST,count,nearest,height,path}};
    return PP_NAV_OK;
}
/* Alternate test constructors preserve the same lifecycle contract while
 * exercising invalid discriminants and data from an otherwise trusted fixture. */
static pp_nav_status_t invalid_path_status(const void *ctx, const float (*a)[3], const float (*b)[3], float (*out)[3], uint32_t cap, uint32_t *n) {
    (void)ctx; (void)a; (void)b; (void)out; (void)cap; (void)n;
    return 99u;
}
static pp_nav_status_t excessive_path_count(const void *ctx, const float (*a)[3], const float (*b)[3], float (*out)[3], uint32_t cap, uint32_t *n) {
    (void)ctx; (void)a; (void)b; (void)out;
    *n=cap+1u;
    return PP_NAV_OK;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_bad_kind(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.backend_kind=99u;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_bad_status(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.find_path=invalid_path_status;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_bad_count(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.find_path=excessive_path_count;
    return code;
}

static pp_nav_status_t retry_path(const void *ctx, const float (*a)[3], const float (*b)[3], float (*out)[3], uint32_t cap, uint32_t *n) {
    if (ctx==NULL || !finite3(a) || !finite3(b) || n==NULL) return PP_NAV_INVALID_ARGUMENT;
    *n=64u;
    if (cap<*n) return PP_NAV_BUFFER_TOO_SMALL;
    if (out==NULL) return PP_NAV_INVALID_ARGUMENT;
    for (uint32_t i=0u; i<*n; ++i) {
        float t=(float)i/63.0f;
        for (size_t j=0u; j<3u; ++j) out[i][j]=(*a)[j]+((*b)[j]-(*a)[j])*t;
    }
    return PP_NAV_OK;
}
static pp_nav_status_t huge_path(const void *ctx, const float (*a)[3], const float (*b)[3], float (*out)[3], uint32_t cap, uint32_t *n) {
    (void)ctx; (void)a; (void)b; (void)out; (void)cap;
    *n=UINT32_MAX;
    return PP_NAV_BUFFER_TOO_SMALL;
}
static uint32_t observed_destroys(const void *ctx) {
    return ctx == NULL ? 0u : atomic_load(&destroy_count);
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_observer(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.poly_count=observed_destroys;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_bad_version(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->abi_version=99u;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_missing_callback(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.find_path=NULL;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_failed_create(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    return code==PP_NAV_OK ? PP_NAV_INTERNAL_ERROR : code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_null_ctx(PpNavPluginInstance *out) {
    if (out==NULL) return PP_NAV_INVALID_ARGUMENT;
    *out=(PpNavPluginInstance){PP_NAV_C_ABI_VERSION,(uint32_t)sizeof(PpNavPluginInstance),NULL,destroy_nav,{PP_NAV_C_ABI_VERSION,PP_NAV_RECAST,count,nearest,height,path}};

    return PP_NAV_OK;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_retry(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.find_path=retry_path;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_huge(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.find_path=huge_path;
    return code;
}

PP_NAV_API pp_nav_status_t playpilot_nav_test_bad_size(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->struct_size=4u;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_bad_table_version(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_create_vtable(out);
    if (code==PP_NAV_OK) out->vtable.abi_version=99u;
    return code;
}
PP_NAV_API pp_nav_status_t playpilot_nav_test_missing_destroy(PpNavPluginInstance *out) {
    pp_nav_status_t code=playpilot_nav_test_null_ctx(out);
    if (code==PP_NAV_OK) out->destroy_nav=NULL;
    return code;
}