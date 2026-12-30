/* Reference C11 dynamic physics plug-in implementing PlayPilot Physics C-ABI v1.
 *
 * Compiled at test time into a real shared library (.dll / .so / .dylib) and
 * loaded dynamically by `pp_physics::CAbiPhysicsPlugin` to prove binary C-ABI
 * compatibility and swappability behind `&mut dyn PhysicsBackend`.
 */

#include "playpilot_physics_abi.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

#define MAX_BODIES 256u
#define MAX_HEIGHTFIELDS 16u
#define HEIGHTFIELD_INDEX_BASE 0x10000u
#define FIXED_STEP_DT (1.0f / 60.0f)
#define MAX_SUBSTEPS 8u
#define GRAVITY_Y (-9.81f)

typedef struct ref_body {
    uint8_t alive;
    uint32_t generation;
    pp_physics_body_desc_t desc;
    pp_physics_body_pose_t pose;
} ref_body_t;

typedef struct ref_heightfield {
    uint8_t alive;
    uint32_t generation;
    pp_heightfield_desc_t desc;
    float* heights;
    uint64_t heights_len;
} ref_heightfield_t;

typedef struct ref_world {
    float accumulator;
    ref_body_t bodies[MAX_BODIES];
    ref_heightfield_t heightfields[MAX_HEIGHTFIELDS];
} ref_world_t;

static int is_finite_f32(float v) {
    return isfinite(v) ? 1 : 0;
}

static int is_finite_f64(double v) {
    return isfinite(v) ? 1 : 0;
}

static float body_half_extent_y(const pp_collider_shape_desc_t* shape) {
    switch (shape->kind) {
        case PP_SHAPE_SPHERE:
            return shape->params[0];
        case PP_SHAPE_CAPSULE:
            return shape->params[0] + shape->params[1];
        case PP_SHAPE_BOX:
            return shape->params[1];
        default:
            return 0.0f;
    }
}

static float body_bounding_radius(const pp_collider_shape_desc_t* shape) {
    switch (shape->kind) {
        case PP_SHAPE_SPHERE:
            return shape->params[0];
        case PP_SHAPE_CAPSULE:
            return shape->params[0] + shape->params[1];
        case PP_SHAPE_BOX: {
            float hx = shape->params[0];
            float hy = shape->params[1];
            float hz = shape->params[2];
            return sqrtf(hx * hx + hy * hy + hz * hz);
        }
        default:
            return 0.0f;
    }
}

static int sample_heightfield(
    const ref_heightfield_t* hf,
    double x,
    double z,
    double* out_y
) {
    double lx = (x - hf->desc.origin[0]) / (double)hf->desc.cell_size_x;
    double lz = (z - hf->desc.origin[2]) / (double)hf->desc.cell_size_z;
    double max_x = (double)(hf->desc.cols - 1u);
    double max_z = (double)(hf->desc.rows - 1u);
    if (lx < 0.0 || lz < 0.0 || lx > max_x || lz > max_z) {
        return 0;
    }
    uint32_t c0 = (uint32_t)floor(lx);
    uint32_t r0 = (uint32_t)floor(lz);
    uint32_t c1 = (c0 + 1u < hf->desc.cols) ? c0 + 1u : c0;
    uint32_t r1 = (r0 + 1u < hf->desc.rows) ? r0 + 1u : r0;
    double tx = lx - (double)c0;
    double tz = lz - (double)r0;
    double h00 = (double)hf->heights[(uint64_t)r0 * hf->desc.cols + c0];
    double h10 = (double)hf->heights[(uint64_t)r0 * hf->desc.cols + c1];
    double h01 = (double)hf->heights[(uint64_t)r1 * hf->desc.cols + c0];
    double h11 = (double)hf->heights[(uint64_t)r1 * hf->desc.cols + c1];
    double hx0 = h00 + (h10 - h00) * tx;
    double hx1 = h01 + (h11 - h01) * tx;
    double h = hx0 + (hx1 - hx0) * tz;
    *out_y = hf->desc.origin[1] + h * (double)hf->desc.height_scale;
    return 1;
}

static int highest_ground_y(const ref_world_t* world, double x, double z, double* out_y) {
    int found = 0;
    double best = -1e30;
    for (uint32_t i = 0; i < MAX_HEIGHTFIELDS; ++i) {
        if (!world->heightfields[i].alive) {
            continue;
        }
        double y = 0.0;
        if (sample_heightfield(&world->heightfields[i], x, z, &y)) {
            if (!found || y > best) {
                best = y;
                found = 1;
            }
        }
    }
    if (found) {
        *out_y = best;
    }
    return found;
}

static ref_body_t* lookup_body(ref_world_t* world, pp_physics_raw_handle_t h) {
    if (h.generation == 0u || h.index >= MAX_BODIES) {
        return NULL;
    }
    ref_body_t* slot = &world->bodies[h.index];
    if (!slot->alive || slot->generation != h.generation) {
        return NULL;
    }
    return slot;
}

static const ref_body_t* lookup_body_const(const ref_world_t* world, pp_physics_raw_handle_t h) {
    if (h.generation == 0u || h.index >= MAX_BODIES) {
        return NULL;
    }
    const ref_body_t* slot = &world->bodies[h.index];
    if (!slot->alive || slot->generation != h.generation) {
        return NULL;
    }
    return slot;
}

static void ref_destroy_world(void* user_data) {
    if (user_data == NULL) {
        return;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    for (uint32_t i = 0; i < MAX_HEIGHTFIELDS; ++i) {
        if (world->heightfields[i].heights != NULL) {
            free(world->heightfields[i].heights);
            world->heightfields[i].heights = NULL;
        }
    }
    free(world);
}

static pp_physics_status_t ref_create_body(
    void* user_data,
    const pp_physics_body_desc_t* desc,
    pp_physics_raw_handle_t* out_handle
) {
    if (user_data == NULL || desc == NULL || out_handle == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    for (uint32_t i = 0; i < MAX_BODIES; ++i) {
        ref_body_t* slot = &world->bodies[i];
        if (!slot->alive) {
            slot->alive = 1u;
            slot->generation += 1u;
            if (slot->generation == 0u) {
                slot->generation = 1u;
            }
            slot->desc = *desc;
            slot->pose.position[0] = desc->position[0];
            slot->pose.position[1] = desc->position[1];
            slot->pose.position[2] = desc->position[2];
            for (int k = 0; k < 4; ++k) {
                slot->pose.rotation[k] = desc->rotation[k];
            }
            for (int k = 0; k < 3; ++k) {
                slot->pose.linear_velocity[k] = desc->linear_velocity[k];
            }
            slot->pose.grounded = 0u;
            slot->pose.reserved[0] = 0u;
            slot->pose.reserved[1] = 0u;
            slot->pose.reserved[2] = 0u;
            out_handle->index = i;
            out_handle->generation = slot->generation;
            return PP_PHYSICS_OK;
        }
    }
    return PP_PHYSICS_OUT_OF_CAPACITY;
}

static pp_physics_status_t ref_destroy_body(void* user_data, pp_physics_raw_handle_t handle) {
    if (user_data == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    if (handle.generation == 0u) {
        return PP_PHYSICS_INVALID_HANDLE;
    }
    if (handle.index >= HEIGHTFIELD_INDEX_BASE) {
        uint32_t hf_idx = handle.index - HEIGHTFIELD_INDEX_BASE;
        if (hf_idx >= MAX_HEIGHTFIELDS) {
            return PP_PHYSICS_INVALID_HANDLE;
        }
        ref_heightfield_t* hf = &world->heightfields[hf_idx];
        if (!hf->alive || hf->generation != handle.generation) {
            return PP_PHYSICS_INVALID_HANDLE;
        }
        free(hf->heights);
        hf->heights = NULL;
        hf->heights_len = 0u;
        hf->alive = 0u;
        return PP_PHYSICS_OK;
    }
    ref_body_t* slot = lookup_body(world, handle);
    if (slot == NULL) {
        return PP_PHYSICS_INVALID_HANDLE;
    }
    slot->alive = 0u;
    return PP_PHYSICS_OK;
}

static pp_physics_status_t ref_get_body_pose(
    const void* user_data,
    pp_physics_raw_handle_t handle,
    pp_physics_body_pose_t* out_pose
) {
    if (user_data == NULL || out_pose == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    const ref_world_t* world = (const ref_world_t*)user_data;
    const ref_body_t* slot = lookup_body_const(world, handle);
    if (slot == NULL) {
        return PP_PHYSICS_INVALID_HANDLE;
    }
    *out_pose = slot->pose;
    return PP_PHYSICS_OK;
}

static pp_physics_status_t ref_set_kinematic_target(
    void* user_data,
    pp_physics_raw_handle_t handle,
    const double* position,
    const float* rotation
) {
    if (user_data == NULL || position == NULL || rotation == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    ref_body_t* slot = lookup_body(world, handle);
    if (slot == NULL) {
        return PP_PHYSICS_INVALID_HANDLE;
    }
    if (slot->desc.kind != PP_BODY_KINEMATIC) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    slot->pose.position[0] = position[0];
    slot->pose.position[1] = position[1];
    slot->pose.position[2] = position[2];
    for (int k = 0; k < 4; ++k) {
        slot->pose.rotation[k] = rotation[k];
    }
    return PP_PHYSICS_OK;
}

static pp_physics_status_t ref_step(void* user_data, float dt, uint32_t* out_substeps) {
    if (user_data == NULL || out_substeps == NULL || !is_finite_f32(dt) || dt < 0.0f) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    world->accumulator += dt;
    uint32_t substeps = 0u;
    while (world->accumulator >= FIXED_STEP_DT && substeps < MAX_SUBSTEPS) {
        world->accumulator -= FIXED_STEP_DT;
        substeps += 1u;
        for (uint32_t i = 0; i < MAX_BODIES; ++i) {
            ref_body_t* b = &world->bodies[i];
            if (!b->alive || b->desc.kind != PP_BODY_DYNAMIC) {
                continue;
            }
            if (b->desc.use_gravity != 0u) {
                b->pose.linear_velocity[1] += GRAVITY_Y * FIXED_STEP_DT;
            }
            float damp = 1.0f - b->desc.linear_damping * FIXED_STEP_DT;
            if (damp < 0.0f) {
                damp = 0.0f;
            }
            for (int k = 0; k < 3; ++k) {
                b->pose.linear_velocity[k] *= damp;
                b->pose.position[k] += (double)(b->pose.linear_velocity[k] * FIXED_STEP_DT);
            }
            double ground = 0.0;
            if (highest_ground_y(world, b->pose.position[0], b->pose.position[2], &ground)) {
                double min_y = ground + (double)body_half_extent_y(&b->desc.shape);
                if (b->pose.position[1] <= min_y) {
                    b->pose.position[1] = min_y;
                    if (b->pose.linear_velocity[1] < 0.0f) {
                        b->pose.linear_velocity[1] = 0.0f;
                    }
                    b->pose.grounded = 1u;
                } else {
                    b->pose.grounded = 0u;
                }
            }
        }
    }
    *out_substeps = substeps;
    return PP_PHYSICS_OK;
}

static int ray_sphere(
    const double origin[3],
    const double dir[3],
    const double center[3],
    double radius,
    double max_dist,
    double* out_t,
    float out_normal[3]
) {
    double ocx = origin[0] - center[0];
    double ocy = origin[1] - center[1];
    double ocz = origin[2] - center[2];
    double b = ocx * dir[0] + ocy * dir[1] + ocz * dir[2];
    double c = ocx * ocx + ocy * ocy + ocz * ocz - radius * radius;
    double disc = b * b - c;
    if (disc < 0.0) {
        return 0;
    }
    double t = -b - sqrt(disc);
    if (t < 0.0) {
        t = 0.0;
    }
    if (t > max_dist) {
        return 0;
    }
    double hx = origin[0] + dir[0] * t - center[0];
    double hy = origin[1] + dir[1] * t - center[1];
    double hz = origin[2] + dir[2] * t - center[2];
    double len = sqrt(hx * hx + hy * hy + hz * hz);
    if (len > 1e-9) {
        out_normal[0] = (float)(hx / len);
        out_normal[1] = (float)(hy / len);
        out_normal[2] = (float)(hz / len);
    } else {
        out_normal[0] = 0.0f;
        out_normal[1] = 1.0f;
        out_normal[2] = 0.0f;
    }
    *out_t = t;
    return 1;
}

static pp_physics_status_t ref_raycast(
    const void* user_data,
    const double* origin,
    const float* direction,
    float max_distance,
    pp_raycast_hit_t* out_hit,
    uint8_t* out_has_hit
) {
    if (user_data == NULL || origin == NULL || direction == NULL || out_hit == NULL || out_has_hit == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    if (!is_finite_f64(origin[0]) || !is_finite_f64(origin[1]) || !is_finite_f64(origin[2]) ||
        !is_finite_f32(direction[0]) || !is_finite_f32(direction[1]) || !is_finite_f32(direction[2]) ||
        !is_finite_f32(max_distance) || max_distance <= 0.0f) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    double len = sqrt(
        (double)direction[0] * direction[0] +
        (double)direction[1] * direction[1] +
        (double)direction[2] * direction[2]
    );
    if (len < 1e-9) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    double dir[3] = {
        (double)direction[0] / len,
        (double)direction[1] / len,
        (double)direction[2] / len
    };

    const ref_world_t* world = (const ref_world_t*)user_data;
    int hit = 0;
    double best_t = (double)max_distance;
    pp_raycast_hit_t best_hit;
    memset(&best_hit, 0, sizeof(best_hit));

    for (uint32_t i = 0; i < MAX_BODIES; ++i) {
        const ref_body_t* b = &world->bodies[i];
        if (!b->alive) {
            continue;
        }
        double radius = (double)body_bounding_radius(&b->desc.shape);
        double t = 0.0;
        float normal[3] = { 0.0f, 1.0f, 0.0f };
        if (ray_sphere(origin, dir, b->pose.position, radius, best_t, &t, normal)) {
            hit = 1;
            best_t = t;
            best_hit.body.index = i;
            best_hit.body.generation = b->generation;
            best_hit.distance = (float)t;
            best_hit.point[0] = origin[0] + dir[0] * t;
            best_hit.point[1] = origin[1] + dir[1] * t;
            best_hit.point[2] = origin[2] + dir[2] * t;
            best_hit.normal[0] = normal[0];
            best_hit.normal[1] = normal[1];
            best_hit.normal[2] = normal[2];
        }
    }

    *out_has_hit = hit ? 1u : 0u;
    if (hit) {
        *out_hit = best_hit;
    }
    return PP_PHYSICS_OK;
}

static pp_physics_status_t ref_sweep_capsule(
    const void* user_data,
    const double* start,
    const double* end,
    float half_height,
    float radius,
    pp_physics_raw_handle_t ignore_body,
    pp_sweep_hit_t* out_hit,
    uint8_t* out_has_hit
) {
    if (user_data == NULL || start == NULL || end == NULL || out_hit == NULL || out_has_hit == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    double dx = end[0] - start[0];
    double dy = end[1] - start[1];
    double dz = end[2] - start[2];
    double seg_len = sqrt(dx * dx + dy * dy + dz * dz);
    if (seg_len < 1e-9) {
        *out_has_hit = 0u;
        return PP_PHYSICS_OK;
    }
    double dir[3] = { dx / seg_len, dy / seg_len, dz / seg_len };
    double sweep_pad = (double)(half_height + radius);

    const ref_world_t* world = (const ref_world_t*)user_data;
    int hit = 0;
    double best_t = seg_len;
    pp_sweep_hit_t best_hit;
    memset(&best_hit, 0, sizeof(best_hit));

    for (uint32_t i = 0; i < MAX_BODIES; ++i) {
        const ref_body_t* b = &world->bodies[i];
        if (!b->alive) {
            continue;
        }
        if (ignore_body.generation != 0u &&
            ignore_body.index == i &&
            ignore_body.generation == b->generation) {
            continue;
        }
        double combined_r = (double)body_bounding_radius(&b->desc.shape) + sweep_pad;
        double t = 0.0;
        float normal[3] = { 0.0f, 1.0f, 0.0f };
        if (ray_sphere(start, dir, b->pose.position, combined_r, best_t, &t, normal)) {
            hit = 1;
            best_t = t;
            best_hit.body.index = i;
            best_hit.body.generation = b->generation;
            best_hit.distance = (float)t;
            best_hit.fraction = (float)(t / seg_len);
            best_hit.point[0] = start[0] + dir[0] * t;
            best_hit.point[1] = start[1] + dir[1] * t;
            best_hit.point[2] = start[2] + dir[2] * t;
            best_hit.normal[0] = normal[0];
            best_hit.normal[1] = normal[1];
            best_hit.normal[2] = normal[2];
        }
    }

    *out_has_hit = hit ? 1u : 0u;
    if (hit) {
        *out_hit = best_hit;
    }
    return PP_PHYSICS_OK;
}

static pp_physics_status_t ref_move_character(
    void* user_data,
    pp_physics_raw_handle_t handle,
    const pp_character_move_desc_t* desc,
    pp_character_move_result_t* out_result
) {
    if (user_data == NULL || desc == NULL || out_result == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    ref_body_t* slot = lookup_body(world, handle);
    if (slot == NULL) {
        return PP_PHYSICS_INVALID_HANDLE;
    }
    double nx = slot->pose.position[0] + (double)desc->displacement[0];
    double ny = slot->pose.position[1] + (double)desc->displacement[1];
    double nz = slot->pose.position[2] + (double)desc->displacement[2];
    uint8_t grounded = 0u;
    double ground = 0.0;
    if (highest_ground_y(world, nx, nz, &ground)) {
        double min_y = ground + (double)(desc->half_height + desc->radius);
        if (ny <= min_y) {
            ny = min_y;
            grounded = 1u;
        }
    }
    float ax = (float)(nx - slot->pose.position[0]);
    float ay = (float)(ny - slot->pose.position[1]);
    float az = (float)(nz - slot->pose.position[2]);
    slot->pose.position[0] = nx;
    slot->pose.position[1] = ny;
    slot->pose.position[2] = nz;
    slot->pose.grounded = grounded;

    memset(out_result, 0, sizeof(*out_result));
    out_result->position[0] = nx;
    out_result->position[1] = ny;
    out_result->position[2] = nz;
    out_result->applied_displacement[0] = ax;
    out_result->applied_displacement[1] = ay;
    out_result->applied_displacement[2] = az;
    out_result->slope_deg = 0.0f;
    out_result->grounded = grounded;
    out_result->hit_wall = 0u;
    return PP_PHYSICS_OK;
}

static pp_physics_status_t ref_add_heightfield(
    void* user_data,
    const pp_heightfield_desc_t* desc,
    const float* heights_ptr,
    uint64_t heights_len,
    pp_physics_raw_handle_t* out_handle
) {
    if (user_data == NULL || desc == NULL || heights_ptr == NULL || out_handle == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    uint64_t expected = (uint64_t)desc->rows * (uint64_t)desc->cols;
    if (desc->rows < 2u || desc->cols < 2u || heights_len != expected) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)user_data;
    for (uint32_t i = 0; i < MAX_HEIGHTFIELDS; ++i) {
        ref_heightfield_t* hf = &world->heightfields[i];
        if (!hf->alive) {
            size_t bytes = (size_t)heights_len * sizeof(float);
            float* copy = (float*)malloc(bytes);
            if (copy == NULL) {
                return PP_PHYSICS_OUT_OF_CAPACITY;
            }
            memcpy(copy, heights_ptr, bytes);
            hf->alive = 1u;
            hf->generation += 1u;
            if (hf->generation == 0u) {
                hf->generation = 1u;
            }
            hf->desc = *desc;
            hf->heights = copy;
            hf->heights_len = heights_len;
            out_handle->index = HEIGHTFIELD_INDEX_BASE + i;
            out_handle->generation = hf->generation;
            return PP_PHYSICS_OK;
        }
    }
    return PP_PHYSICS_OUT_OF_CAPACITY;
}

static uint64_t ref_body_count(const void* user_data) {
    if (user_data == NULL) {
        return 0u;
    }
    const ref_world_t* world = (const ref_world_t*)user_data;
    uint64_t count = 0u;
    for (uint32_t i = 0; i < MAX_BODIES; ++i) {
        if (world->bodies[i].alive) {
            count += 1u;
        }
    }
    return count;
}

static pp_physics_status_t ref_live_handle_counts(
    const void* user_data,
    pp_physics_handle_counts_t* out_counts
) {
    if (user_data == NULL || out_counts == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    const ref_world_t* world = (const ref_world_t*)user_data;
    uint32_t bodies = 0u;
    uint32_t heightfields = 0u;
    for (uint32_t i = 0; i < MAX_BODIES; ++i) {
        if (world->bodies[i].alive) {
            bodies += 1u;
        }
    }
    for (uint32_t i = 0; i < MAX_HEIGHTFIELDS; ++i) {
        if (world->heightfields[i].alive) {
            heightfields += 1u;
        }
    }
    out_counts->bodies = bodies;
    out_counts->heightfields = heightfields;
    out_counts->colliders = bodies + heightfields;
    out_counts->characters = 0u;
    return PP_PHYSICS_OK;
}

PP_PHYSICS_EXPORT pp_physics_status_t playpilot_physics_create_vtable(
    pp_physics_c_abi_vtable_t* out_vtable
) {
    if (out_vtable == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    ref_world_t* world = (ref_world_t*)calloc(1u, sizeof(ref_world_t));
    if (world == NULL) {
        return PP_PHYSICS_OUT_OF_CAPACITY;
    }
    out_vtable->abi_version = PP_PHYSICS_C_ABI_VERSION;
    out_vtable->struct_size = (uint32_t)sizeof(pp_physics_c_abi_vtable_t);
    out_vtable->user_data = world;
    out_vtable->destroy_world = ref_destroy_world;
    out_vtable->create_body = ref_create_body;
    out_vtable->destroy_body = ref_destroy_body;
    out_vtable->get_body_pose = ref_get_body_pose;
    out_vtable->set_kinematic_target = ref_set_kinematic_target;
    out_vtable->step = ref_step;
    out_vtable->raycast = ref_raycast;
    out_vtable->sweep_capsule = ref_sweep_capsule;
    out_vtable->move_character = ref_move_character;
    out_vtable->add_heightfield = ref_add_heightfield;
    out_vtable->body_count = ref_body_count;
    out_vtable->live_handle_counts = ref_live_handle_counts;
    return PP_PHYSICS_OK;
}

PP_PHYSICS_EXPORT pp_physics_status_t playpilot_physics_bad_version_vtable(
    pp_physics_c_abi_vtable_t* out_vtable
) {
    if (out_vtable == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    memset(out_vtable, 0, sizeof(*out_vtable));
    out_vtable->abi_version = PP_PHYSICS_C_ABI_VERSION + 99u;
    out_vtable->struct_size = (uint32_t)sizeof(pp_physics_c_abi_vtable_t);
    return PP_PHYSICS_OK;
}

PP_PHYSICS_EXPORT pp_physics_status_t playpilot_physics_bad_size_vtable(
    pp_physics_c_abi_vtable_t* out_vtable
) {
    if (out_vtable == NULL) {
        return PP_PHYSICS_INVALID_ARGUMENT;
    }
    memset(out_vtable, 0, sizeof(*out_vtable));
    out_vtable->abi_version = PP_PHYSICS_C_ABI_VERSION;
    out_vtable->struct_size = 8u;
    return PP_PHYSICS_OK;
}
