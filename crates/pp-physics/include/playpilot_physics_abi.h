/* PlayPilot Physics C-ABI v1 Header
 *
 * Matches `crates/pp-physics/src/abi.rs` byte-for-byte on 64-bit platforms.
 * Zero implicit padding; all enums use uint32_t discriminants and booleans use uint8_t.
 */

#ifndef PLAYPILOT_PHYSICS_ABI_H
#define PLAYPILOT_PHYSICS_ABI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#define PP_PHYSICS_EXPORT __declspec(dllexport)
#else
#define PP_PHYSICS_EXPORT __attribute__((visibility("default")))
#endif

#define PP_PHYSICS_C_ABI_VERSION 1u
#define PP_PHYSICS_CREATE_SYMBOL "playpilot_physics_create_vtable"

typedef uint32_t pp_physics_status_t;
enum {
    PP_PHYSICS_OK = 0u,
    PP_PHYSICS_INVALID_ARGUMENT = 1u,
    PP_PHYSICS_INVALID_HANDLE = 2u,
    PP_PHYSICS_OUT_OF_CAPACITY = 3u,
    PP_PHYSICS_UNSUPPORTED = 4u,
    PP_PHYSICS_INTERNAL_ERROR = 5u
};

typedef uint32_t pp_body_kind_t;
enum {
    PP_BODY_STATIC = 0u,
    PP_BODY_DYNAMIC = 1u,
    PP_BODY_KINEMATIC = 2u
};

typedef uint32_t pp_collider_shape_kind_t;
enum {
    PP_SHAPE_SPHERE = 0u,
    PP_SHAPE_CAPSULE = 1u,
    PP_SHAPE_BOX = 2u,
    PP_SHAPE_HEIGHTFIELD = 3u
};

typedef struct pp_physics_raw_handle {
    uint32_t index;
    uint32_t generation;
} pp_physics_raw_handle_t;

typedef struct pp_collider_shape_desc {
    pp_collider_shape_kind_t kind;
    uint32_t reserved;
    float params[4];
} pp_collider_shape_desc_t;

typedef struct pp_physics_body_desc {
    double position[3];
    float rotation[4];
    float linear_velocity[3];
    float mass;
    float friction;
    float restitution;
    float linear_damping;
    pp_body_kind_t kind;
    uint8_t is_sensor;
    uint8_t use_gravity;
    uint8_t reserved[2];
    uint32_t reserved_pad;
    pp_collider_shape_desc_t shape;
} pp_physics_body_desc_t;

typedef struct pp_physics_body_pose {
    double position[3];
    float rotation[4];
    float linear_velocity[3];
    uint8_t grounded;
    uint8_t reserved[3];
} pp_physics_body_pose_t;

typedef struct pp_heightfield_desc {
    double origin[3];
    uint32_t rows;
    uint32_t cols;
    float cell_size_x;
    float cell_size_z;
    float height_scale;
    uint32_t reserved;
} pp_heightfield_desc_t;

typedef struct pp_character_move_desc {
    float displacement[3];
    float half_height;
    float radius;
    float max_slope_deg;
    float step_height;
    float dt;
} pp_character_move_desc_t;

typedef struct pp_character_move_result {
    double position[3];
    float applied_displacement[3];
    float slope_deg;
    uint8_t grounded;
    uint8_t hit_wall;
    uint8_t reserved[6];
} pp_character_move_result_t;

typedef struct pp_raycast_hit {
    pp_physics_raw_handle_t body;
    float distance;
    uint32_t reserved0;
    double point[3];
    float normal[3];
    uint32_t reserved1;
} pp_raycast_hit_t;

typedef struct pp_sweep_hit {
    pp_physics_raw_handle_t body;
    float fraction;
    float distance;
    double point[3];
    float normal[3];
    uint32_t reserved;
} pp_sweep_hit_t;

typedef struct pp_physics_handle_counts {
    uint32_t bodies;
    uint32_t colliders;
    uint32_t characters;
    uint32_t heightfields;
} pp_physics_handle_counts_t;

typedef struct pp_physics_c_abi_vtable {
    uint32_t abi_version;
    uint32_t struct_size;
    void* user_data;
    void (*destroy_world)(void* user_data);
    pp_physics_status_t (*create_body)(
        void* user_data,
        const pp_physics_body_desc_t* desc,
        pp_physics_raw_handle_t* out_handle
    );
    pp_physics_status_t (*destroy_body)(
        void* user_data,
        pp_physics_raw_handle_t handle
    );
    pp_physics_status_t (*get_body_pose)(
        const void* user_data,
        pp_physics_raw_handle_t handle,
        pp_physics_body_pose_t* out_pose
    );
    pp_physics_status_t (*set_kinematic_target)(
        void* user_data,
        pp_physics_raw_handle_t handle,
        const double* position,
        const float* rotation
    );
    pp_physics_status_t (*step)(
        void* user_data,
        float dt,
        uint32_t* out_substeps
    );
    pp_physics_status_t (*raycast)(
        const void* user_data,
        const double* origin,
        const float* direction,
        float max_distance,
        pp_raycast_hit_t* out_hit,
        uint8_t* out_has_hit
    );
    pp_physics_status_t (*sweep_capsule)(
        const void* user_data,
        const double* start,
        const double* end,
        float half_height,
        float radius,
        pp_physics_raw_handle_t ignore_body,
        pp_sweep_hit_t* out_hit,
        uint8_t* out_has_hit
    );
    pp_physics_status_t (*move_character)(
        void* user_data,
        pp_physics_raw_handle_t handle,
        const pp_character_move_desc_t* desc,
        pp_character_move_result_t* out_result
    );
    pp_physics_status_t (*add_heightfield)(
        void* user_data,
        const pp_heightfield_desc_t* desc,
        const float* heights_ptr,
        uint64_t heights_len,
        pp_physics_raw_handle_t* out_handle
    );
    uint64_t (*body_count)(const void* user_data);
    pp_physics_status_t (*live_handle_counts)(
        const void* user_data,
        pp_physics_handle_counts_t* out_counts
    );
} pp_physics_c_abi_vtable_t;

typedef pp_physics_status_t (*pp_physics_create_vtable_fn)(
    pp_physics_c_abi_vtable_t* out_vtable
);

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(pp_physics_raw_handle_t) == 8, "pp_physics_raw_handle_t size mismatch");
_Static_assert(sizeof(pp_collider_shape_desc_t) == 24, "pp_collider_shape_desc_t size mismatch");
_Static_assert(sizeof(pp_physics_body_desc_t) == 104, "pp_physics_body_desc_t size mismatch");
_Static_assert(sizeof(pp_physics_body_pose_t) == 56, "pp_physics_body_pose_t size mismatch");
_Static_assert(sizeof(pp_heightfield_desc_t) == 48, "pp_heightfield_desc_t size mismatch");
_Static_assert(sizeof(pp_character_move_desc_t) == 32, "pp_character_move_desc_t size mismatch");
_Static_assert(sizeof(pp_character_move_result_t) == 48, "pp_character_move_result_t size mismatch");
_Static_assert(sizeof(pp_raycast_hit_t) == 56, "pp_raycast_hit_t size mismatch");
_Static_assert(sizeof(pp_sweep_hit_t) == 56, "pp_sweep_hit_t size mismatch");
_Static_assert(sizeof(pp_physics_handle_counts_t) == 16, "pp_physics_handle_counts_t size mismatch");
_Static_assert(sizeof(void*) != 8 || sizeof(pp_physics_c_abi_vtable_t) == 112, "pp_physics_c_abi_vtable_t 64-bit size mismatch");
#endif

#ifdef __cplusplus
}
#endif

#endif /* PLAYPILOT_PHYSICS_ABI_H */
