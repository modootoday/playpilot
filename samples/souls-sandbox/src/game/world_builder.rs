//! Procedural world generation ("Ashen Highlands & Pale Gate Cathedral") and
//! articulated dark-fantasy character mesh sets built from `pp_render::mesh::*`.

use core::f32::consts::{PI, TAU};

use pp_assets::{TextureAssetChunk, TexturePixelFormat};
use pp_base::{EngineError, EngineResult, Mat4, Quat, Vec3};
use pp_render::{
    FoliageInstanceGpu, GpuMeshId, GpuSceneRenderer, GpuSkinnedMeshId, GpuTextureSetId,
    HUMANOID_BONE_COUNT, HumanoidMeshConfig, MaterialAtlasId, MeshData, PbrVertex, SceneDrawItem,
    TreeProxyDetail, build_box_mesh, build_cylinder_mesh, build_gothic_pillar_mesh,
    build_grass_blade_mesh, build_grass_tuft_mesh, build_heater_shield_mesh,
    build_ordinary_tree_proxy_mesh, build_ruin_arch_mesh, build_skinned_humanoid_mesh,
    build_spectral_tree_mesh, build_spectral_tree_proxy_mesh, build_sphere_mesh,
    build_tapered_blade_mesh, build_terrain_mesh,
};
use pp_world::{FoliageSystem, HeightmapTerrain, ScatterConfig};

use crate::game::cape::{CAPE_BONE_COUNT, build_skinned_cape_mesh, remove_rigid_mantle};
use crate::open_world::{
    CLIPMAP_RING_COUNT, RIVER_WATER_LEVEL_M, SampleClipmap, SeoulScaleWorldField,
    WORLD_HALF_SPAN_M, WORLD_SPAN_M,
};

/// Terrain grid resolution (129x129 vertices).
pub const TERRAIN_GRID: u32 = 129;
/// Terrain spacing in meters (128 * 2.0 = 256m x 256m).
pub const TERRAIN_CELL_SIZE: f32 = 2.0;

/// Spawn plateau center on the southern overlook.
pub const SPAWN_POS: Vec3 = Vec3::new(0.0, 0.0, 26.5);
/// Site of Grace position near the spawn overlook.
pub const GRACE_POS: Vec3 = Vec3::new(0.0, 0.0, 21.8);
/// Center of the circular Pale Gate Cathedral boss arena.
pub const ARENA_CENTER: Vec3 = Vec3::new(0.0, 0.0, -24.0);
/// Radius of the boss arena floor.
pub const ARENA_RADIUS: f32 = 22.0;
/// Center of the shimmering golden Fog Gate portal.
pub const FOG_GATE_POS: Vec3 = Vec3::new(0.0, 0.0, -3.0);
/// Floor message rune positioned along the Overlook Shrine path.
pub const FLOOR_MESSAGE_POS: Vec3 = Vec3::new(-1.85, 0.0, 20.6);
/// Golden Seed chest guarded by the Pale Bridge Captain on Zone 2 north landing.
pub const GOLDEN_CHEST_POS: Vec3 = Vec3::new(3.15, 0.0, 2.2);
/// Mini-boss Pale Bridge Captain spawn on the ruined causeway bridge.
pub const CAPTAIN_SPAWN_POS: Vec3 = Vec3::new(0.35, 0.0, 1.6);
/// Visual scale factor for the taller bronze-silver Pale Bridge Captain mini-boss.
pub const CAPTAIN_SCALE: f32 = 1.35;
/// Colossal Golden World Tree position on the northern cliff.
pub const WORLD_TREE_POS: Vec3 = Vec3::new(10.0, 0.0, -78.0);
/// Visual scale factor for the towering 3.6m Ashen Warden boss.
pub const BOSS_SCALE: f32 = 2.05;

/// Coordinates of the winding stone causeway centerline at world `z`.
#[inline]
pub fn causeway_center_x(z: f32) -> f32 {
    if !(-4.0..=28.0).contains(&z) {
        return 0.0;
    }
    let t = ((z + 3.0) / 29.0).clamp(0.0, 1.0);
    let fade = (t * PI).sin();
    ((z - 8.5) * 0.16).sin() * 2.6 * fade
}

/// Evaluates the deterministic sculpted heightfield for Ashen Highlands.
pub fn sample_sculpted_height(wx: f32, wz: f32) -> f32 {
    // 1. Flat circular Pale Gate Cathedral arena at (0, -24), y = 0.0.
    let da = ((wx - ARENA_CENTER.x).powi(2) + (wz - ARENA_CENTER.z).powi(2)).sqrt();
    let arena_mask = smoothstep(ARENA_RADIUS - 1.5, ARENA_RADIUS + 14.0, da);

    // 2. Elevated southern spawn overlook around (0, 26.5) with terraced plateau.
    let ds = ((wx - SPAWN_POS.x).powi(2) + (wz - SPAWN_POS.z).powi(2)).sqrt();
    let spawn_plateau = 1.0 - smoothstep(5.5, 16.5, ds);
    let grace_flat = 1.0
        - smoothstep(
            3.0,
            7.5,
            ((wx - GRACE_POS.x).powi(2) + (wz - GRACE_POS.z).powi(2)).sqrt(),
        );

    // 3. Winding stone causeway descending from spawn overlook into cathedral portal.
    let road_cx = causeway_center_x(wz);
    let road_dx = (wx - road_cx).abs();
    let road_in_z = smoothstep(-5.5, -1.5, wz) * (1.0 - smoothstep(23.5, 31.0, wz));
    let road_mask = (1.0 - smoothstep(2.6, 8.2, road_dx)) * road_in_z;
    let road_t = ((wz + 3.0) / 25.0).clamp(0.0, 1.0);

    // 4. Open rolling highland basin — keep flanks wide outside the 22m cathedral!
    let valley_slope = smoothstep(-8.0, 32.0, wz) * 4.8;
    let flank_wall = smoothstep(34.0, 86.0, wx.abs()).powf(1.25) * 14.5;
    let south_rim = smoothstep(38.0, 82.0, wz) * 11.0;
    let noise_macro = (wx * 0.045).sin() * (wz * 0.041).cos() * 2.4
        + (wx * 0.095 + wz * 0.072).sin() * 1.05
        + (wx * 0.16 - wz * 0.13).cos() * 0.42;

    let base_hills = (valley_slope + flank_wall + south_rim + noise_macro * 0.78) * arena_mask;

    // 5. Scenic northern cliff sanctuary framing the Golden World Tree canopy inside camera view!
    let north_cliff = smoothstep(-48.0, -78.0, wz) * 8.2;
    let tree_dist = ((wx - WORLD_TREE_POS.x).powi(2) + (wz - WORLD_TREE_POS.z).powi(2)).sqrt();
    let tree_mesa = (1.0 - smoothstep(10.0, 26.0, tree_dist)) * 8.5;
    let north_peaks = smoothstep(-68.0, -118.0, wz)
        * (6.5 + (wx * 0.055 + 1.2).cos().abs() * 12.0 + (wx * 0.11).sin() * 3.5);

    let mut h = base_hills.max(0.0) + north_cliff.max(tree_mesa) + north_peaks * 0.35;

    // Blend smooth spawn overlook plateau and causeway ramp cleanly.
    let spawn_target = 5.2;
    let road_height = smoothstep(0.0, 1.0, road_t) * 5.2;
    h = lerp(h, road_height, road_mask * 0.92);
    h = lerp(
        h,
        spawn_target,
        (spawn_plateau * 0.96).max(grace_flat * 0.98),
    );

    // Keep cathedral arena interior dead-flat at y = 0.0 out past the column ring!
    if da < ARENA_RADIUS + 2.5 {
        h = 0.0;
    } else if da < ARENA_RADIUS + 9.0 {
        let blend = smoothstep(ARENA_RADIUS + 2.5, ARENA_RADIUS + 9.0, da);
        h *= blend;
    }

    // Keep tree sanctuary hilltop grounded cleanly.
    if tree_dist < 11.0 {
        h = lerp(h, 8.5, 0.88);
    }
    h
}

/// Computes normalized 4-biome weights `[meadow, earth, slate_rock, ash_snow]`.
pub fn compute_biome_weights(terrain: &HeightmapTerrain) -> Vec<[f32; 4]> {
    let w = terrain.width() as usize;
    let d = terrain.depth() as usize;
    let cell = terrain.cell_size();
    let half_w = (w - 1) as f32 * 0.5 * cell;
    let half_d = (d - 1) as f32 * 0.5 * cell;
    let mut out = Vec::with_capacity(w * d);

    for z in 0..d {
        for x in 0..w {
            let wx = x as f32 * cell - half_w;
            let wz = z as f32 * cell - half_d;
            let h = terrain.heights()[z * w + x];
            let slope = terrain.slope_at(wx, wz);

            let road_dx = (wx - causeway_center_x(wz)).abs();
            let road = if (-4.5..=29.0).contains(&wz) {
                (1.0 - smoothstep(1.8, 4.6, road_dx)) * 0.85
            } else {
                0.0
            };
            let da = ((wx - ARENA_CENTER.x).powi(2) + (wz - ARENA_CENTER.z).powi(2)).sqrt();
            let arena_floor = (1.0 - smoothstep(ARENA_RADIUS - 2.0, ARENA_RADIUS + 3.0, da)) * 0.72;

            let snow = smoothstep(17.5, 29.0, h) * (1.0 - smoothstep(0.28, 0.58, slope));
            let rock = (smoothstep(0.14, 0.42, slope) + arena_floor * 0.52).clamp(0.0, 1.0);
            let earth =
                (road + arena_floor * 0.30 + smoothstep(0.05, 0.16, slope) * 0.22).clamp(0.0, 1.0);
            let meadow = (1.0 - rock * 0.75 - earth * 0.82 - snow * 0.85).max(0.05);
            out.push([meadow, earth, rock, snow]);
        }
    }
    out
}

/// Builds the sculpted `HeightmapTerrain` for Ashen Highlands.
pub fn build_ashen_terrain() -> EngineResult<HeightmapTerrain> {
    let w = TERRAIN_GRID as usize;
    let d = TERRAIN_GRID as usize;
    let cell = TERRAIN_CELL_SIZE;
    let half_w = (w - 1) as f32 * 0.5 * cell;
    let half_d = (d - 1) as f32 * 0.5 * cell;
    let mut heights = Vec::with_capacity(w * d);

    for z in 0..d {
        for x in 0..w {
            let wx = x as f32 * cell - half_w;
            let wz = z as f32 * cell - half_d;
            heights.push(sample_sculpted_height(wx, wz));
        }
    }
    HeightmapTerrain::from_heights(TERRAIN_GRID, TERRAIN_GRID, cell, heights)
}

/// Rebuilds the terrain [`MeshData`] from the current heights (used for live sculpting!).
pub fn rebuild_terrain_mesh(terrain: &HeightmapTerrain) -> EngineResult<MeshData> {
    let weights = compute_biome_weights(terrain);
    build_terrain_mesh(
        terrain.width(),
        terrain.depth(),
        terrain.cell_size(),
        terrain.heights(),
        &weights,
    )
}

/// Builds a continuous LOD terrain [`MeshData`] using [`HeightmapTerrain::cdlod_patches`].
///
/// Each quadtree patch is triangulated along the consistent minimum-to-maximum diagonal
/// `(i00, i01, i11)` / `(i00, i11, i10)` (`+Y` CCW winding) so adjacent patches share
/// exact border vertices with zero seam cracks during camera traversal.
pub fn build_cdlod_terrain_mesh(
    terrain: &HeightmapTerrain,
    camera_xz: [f64; 2],
) -> EngineResult<MeshData> {
    let patches = terrain.cdlod_patches(camera_xz)?;
    let cell = terrain.cell_size();
    let half_w = (terrain.width() - 1) as f32 * 0.5 * cell;
    let half_d = (terrain.depth() - 1) as f32 * 0.5 * cell;
    let span_w = ((terrain.width() - 1) as f32 * cell).max(1e-5);
    let span_d = ((terrain.depth() - 1) as f32 * cell).max(1e-5);

    let col_meadow = [0.16_f32, 0.175, 0.075];
    let col_earth = [0.105_f32, 0.078, 0.052];
    let col_rock = [0.135_f32, 0.145, 0.165];
    let col_snow = [0.46_f32, 0.45, 0.43];

    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let eps = cell.max(0.25);

    for patch in &patches {
        let [cx, cz] = patch.cells();
        if cx == 0 || cz == 0 {
            continue;
        }
        let base_vertex = vertices.len() as u32;
        let stride = cx + 1;

        for v in 0..=cz {
            for u in 0..=cx {
                let p64 = patch.vertex(terrain, [u, v]).ok_or_else(|| {
                    pp_base::EngineError::Internal(format!(
                        "CDLOD patch vertex [{u}, {v}] out of bounds for cells [{cx}, {cz}]"
                    ))
                })?;
                let px = p64.x as f32;
                let py = p64.y as f32;
                let pz = p64.z as f32;

                let hl = terrain.height_at(px - eps, pz);
                let hr = terrain.height_at(px + eps, pz);
                let hd = terrain.height_at(px, pz - eps);
                let hu = terrain.height_at(px, pz + eps);
                let raw_n = Vec3::new(hl - hr, 2.0 * eps, hd - hu);
                let n = if raw_n.length_squared() > 1e-8 && raw_n.is_finite() {
                    raw_n.normalize()
                } else {
                    Vec3::Y
                };

                let slope = (1.0 - n.y.clamp(0.0, 1.0)).clamp(0.0, 1.0);
                let road_dx = (px - causeway_center_x(pz)).abs();
                let road = if (-4.5..=29.0).contains(&pz) {
                    (1.0 - smoothstep(1.8, 4.6, road_dx)) * 0.85
                } else {
                    0.0
                };
                let da = ((px - ARENA_CENTER.x).powi(2) + (pz - ARENA_CENTER.z).powi(2)).sqrt();
                let arena_floor =
                    (1.0 - smoothstep(ARENA_RADIUS - 2.0, ARENA_RADIUS + 3.0, da)) * 0.72;

                let w3 = smoothstep(17.5, 29.0, py) * (1.0 - smoothstep(0.28, 0.58, slope));
                let w2 = (smoothstep(0.14, 0.42, slope) + arena_floor * 0.52).clamp(0.0, 1.0);
                let w1 = (road + arena_floor * 0.30 + smoothstep(0.05, 0.16, slope) * 0.22)
                    .clamp(0.0, 1.0);
                let w0 = (1.0 - w2 * 0.75 - w1 * 0.82 - w3 * 0.85).max(0.05);
                let sum = (w0 + w1 + w2 + w3).max(1e-5);
                let (w0, w1, w2, w3) = (w0 / sum, w1 / sum, w2 / sum, w3 / sum);

                let rock_boost = smoothstep(0.18, 0.55, slope);
                let r = lerp(
                    col_meadow[0] * w0 + col_earth[0] * w1 + col_rock[0] * w2 + col_snow[0] * w3,
                    col_rock[0],
                    rock_boost * 0.72,
                );
                let g = lerp(
                    col_meadow[1] * w0 + col_earth[1] * w1 + col_rock[1] * w2 + col_snow[1] * w3,
                    col_rock[1],
                    rock_boost * 0.72,
                );
                let b = lerp(
                    col_meadow[2] * w0 + col_earth[2] * w1 + col_rock[2] * w2 + col_snow[2] * w3,
                    col_rock[2],
                    rock_boost * 0.72,
                );
                let roughness = lerp(0.90, 0.76, rock_boost * 0.6 + w3 * 0.35).clamp(0.55, 0.98);
                let concavity = ((0.25 * (hl + hr + hd + hu) - py) * 0.65).clamp(-0.2, 0.45);
                let ao = (1.0 - concavity - slope * 0.14).clamp(0.45, 1.0);

                vertices.push(PbrVertex::new(
                    [px, py, pz],
                    n.to_array(),
                    [
                        r.clamp(0.01, 1.0),
                        g.clamp(0.01, 1.0),
                        b.clamp(0.01, 1.0),
                        1.0,
                    ],
                    [
                        (px + half_w) / span_w,
                        (pz + half_d) / span_d,
                        roughness,
                        0.02,
                    ],
                    [0.0, 0.0, 0.0],
                    ao,
                ));
            }
        }

        // Consistent minimum-to-maximum diagonal (i00 -> i01 -> i11, i00 -> i11 -> i10).
        for v in 0..cz {
            for u in 0..cx {
                let i00 = base_vertex + v * stride + u;
                let i10 = i00 + 1;
                let i01 = i00 + stride;
                let i11 = i01 + 1;
                indices.extend_from_slice(&[i00, i01, i11, i00, i11, i10]);
            }
        }
    }

    Ok(MeshData { vertices, indices })
}

/// GPU-skinned armored humanoid mesh handle bundle plus attached equipment.
#[derive(Debug, Clone, Copy)]
pub struct CharacterMeshSet {
    pub skinned_mesh: GpuSkinnedMeshId,
    pub bind_pose_inv: [Mat4; HUMANOID_BONE_COUNT],
    pub weapon: GpuMeshId,
    pub shield: Option<GpuMeshId>,
    pub cape_mesh: GpuSkinnedMeshId,
    pub weapon_material_id: u32,
    pub shield_material_id: u32,
    pub cape_material_id: u32,
}

/// Static prop transform placement record.
#[derive(Debug, Clone, Copy)]
pub struct BrazierAnchor {
    pub position: Vec3,
    pub radius: f32,
    pub intensity: f32,
    pub phase: f32,
}

/// Solid pillar obstacle for simple XZ circle collision & NavMesh cutouts.
#[derive(Debug, Clone, Copy)]
pub struct PillarObstacle {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
}

/// Static oriented box collider registered inside `DemoPhysics` (bridge parapets, piers).
#[derive(Debug, Clone, Copy)]
pub struct StaticBoxCollider {
    pub center: Vec3,
    pub half_extents: Vec3,
    pub yaw: f32,
}

/// Template used to populate `SceneEditorState` with editable world props.
#[derive(Debug, Clone)]
pub struct EditablePropTemplate {
    pub label: String,
    pub position: Vec3,
    pub yaw_deg: f32,
    pub scale: f32,
    pub half_extents: Vec3,
    pub mesh: GpuMeshId,
    pub material_id: u32,
    pub emissive_override: Option<[f32; 3]>,
    pub casts_shadow: bool,
}

/// Uploaded GPU mesh handles and static layout data for the entire playable scene.
pub struct AshenWorldAssets {
    pub terrain_mesh: GpuMeshId,
    pub grass_mesh: GpuMeshId,
    pub vista_grass_mesh: GpuMeshId,
    pub sanctuary_grass: Vec<FoliageInstanceGpu>,
    pub vista_grass_triangles: usize,
    pub fog_gate_mesh: GpuMeshId,
    pub fog_gate_model: Mat4,
    pub grace_flame_mesh: GpuMeshId,
    pub grace_flame_pos: Vec3,
    pub chest_lid_mesh: GpuMeshId,
    pub chest_pos: Vec3,
    pub message_rune_pos: Vec3,
    pub bloodstain_mesh: GpuMeshId,
    pub slash_arc_mesh: GpuMeshId,
    pub shockwave_ring_mesh: GpuMeshId,
    pub static_draws: Vec<SceneDrawItem>,
    pub editable_templates: Vec<EditablePropTemplate>,
    pub braziers: Vec<BrazierAnchor>,
    pub obstacles: Vec<PillarObstacle>,
    pub parapet_colliders: Vec<StaticBoxCollider>,
    pub player_meshes: CharacterMeshSet,
    pub weapon_longsword: GpuMeshId,
    pub weapon_greatsword: GpuMeshId,
    pub weapon_dagger: GpuMeshId,
    pub player_shield: GpuMeshId,
    pub sentinel_meshes: CharacterMeshSet,
    pub captain_meshes: CharacterMeshSet,
    pub boss_meshes: CharacterMeshSet,
    pub grass_count: usize,
    pub foliage_system: FoliageSystem,
    // Seoul-scale open-world assets (`The Ashen Reach`, `603.98 km^2`)
    pub clipmap_ring_meshes: [GpuMeshId; CLIPMAP_RING_COUNT],
    pub river_water_mesh: GpuMeshId,
    pub grace_beacon_mesh: GpuMeshId,
    pub macro_world_tree_mesh: GpuMeshId,
    pub macro_citadel_mesh: GpuMeshId,
    pub macro_spire_mesh: GpuMeshId,
    pub macro_belltower_mesh: GpuMeshId,
    pub macro_viaduct_mesh: GpuMeshId,
    pub macro_monolith_mesh: GpuMeshId,
    pub prop_tree_mesh: GpuMeshId,
    pub forest_medium_mesh: GpuMeshId,
    pub forest_far_mesh: GpuMeshId,
    pub ordinary_forest_mesh: GpuMeshId,
    #[cfg(test)]
    pub ordinary_forest_textures: GpuTextureSetId,
    pub forest_medium_triangles: usize,
    pub forest_far_triangles: usize,
    pub prop_pillar_mesh: GpuMeshId,
    pub prop_arch_mesh: GpuMeshId,
    pub prop_basalt_mesh: GpuMeshId,
    pub prop_brazier_mesh: GpuMeshId,
}

/// Default foliage scatter budget (`~6,500` final blades on `wasm32`, `~13,829` on native).
#[cfg(target_arch = "wasm32")]
pub const DEFAULT_GRASS_BUDGET: usize = 7_300;
/// Default foliage scatter budget (`~6,500` final blades on `wasm32`, `~13,829` on native).
#[cfg(not(target_arch = "wasm32"))]
pub const DEFAULT_GRASS_BUDGET: usize = 15_500;

/// Uploads terrain, ruins, cathedral, Golden World Tree, braziers, grass, and characters.
pub fn build_and_upload_world(
    renderer: &mut GpuSceneRenderer,
    terrain: &HeightmapTerrain,
) -> EngineResult<AshenWorldAssets> {
    build_and_upload_world_with_grass(renderer, terrain, DEFAULT_GRASS_BUDGET)
}

/// Uploads the full scene with an explicit foliage scatter budget.
pub fn build_and_upload_world_with_grass(
    renderer: &mut GpuSceneRenderer,
    terrain: &HeightmapTerrain,
    grass_budget: usize,
) -> EngineResult<AshenWorldAssets> {
    let terrain_data = rebuild_terrain_mesh(terrain)?;
    let terrain_mesh = renderer.upload_mesh(&terrain_data)?;

    let arch_med = renderer.upload_mesh(&build_ruin_arch_mesh(8.8, 10.2, 0.96))?;
    let arch_grand = renderer.upload_mesh(&build_ruin_arch_mesh(11.5, 13.8, 1.35))?;
    let arch_cathedral = renderer.upload_mesh(&build_ruin_arch_mesh(15.5, 17.5, 1.45))?;
    let pillar_tall = renderer.upload_mesh(&build_gothic_pillar_mesh(0.68, 9.8, false))?;
    let pillar_broken = renderer.upload_mesh(&build_gothic_pillar_mesh(0.65, 8.2, true))?;
    let pillar_cathedral = renderer.upload_mesh(&build_gothic_pillar_mesh(0.92, 14.5, false))?;
    let pillar_cath_broken = renderer.upload_mesh(&build_gothic_pillar_mesh(0.88, 11.2, true))?;
    let monolith = renderer.upload_mesh(&build_monolith_mesh())?;
    let slab = renderer.upload_mesh(&build_box_mesh(
        Vec3::new(1.85, 0.14, 1.15),
        [0.24, 0.23, 0.22, 1.0],
        0.88,
        0.04,
        [0.0; 3],
    ))?;
    let arena_floor = renderer.upload_mesh(&build_arena_medallion_mesh(ARENA_RADIUS - 0.6))?;
    let world_tree = renderer.upload_mesh(&build_spectral_tree_mesh(
        44.0,
        [0.34, 0.22, 0.09, 1.0],
        [1.15, 0.78, 0.22],
    ))?;
    let brazier_stand = renderer.upload_mesh(&build_brazier_stand_mesh())?;
    let brazier_ember = renderer.upload_mesh(&build_brazier_ember_bed_mesh())?;
    let grace_pedestal = renderer.upload_mesh(&build_grace_pedestal_mesh())?;
    let grace_flame_mesh = renderer.upload_mesh(&build_grace_flame_mesh())?;
    let message_rune_mesh = renderer.upload_mesh(&build_floor_message_mesh())?;
    let chest_base_mesh = renderer.upload_mesh(&build_chest_base_mesh())?;
    let chest_lid_mesh = renderer.upload_mesh(&build_chest_lid_mesh())?;
    let parapet_mesh = renderer.upload_mesh(&build_bridge_parapet_mesh())?;
    let fog_gate_mesh = renderer.upload_mesh(&build_fog_gate_mesh(9.4, 11.4))?;
    let bloodstain_mesh = renderer.upload_mesh(&build_bloodstain_mesh())?;
    let slash_arc_mesh = renderer.upload_mesh(&build_slash_arc_mesh())?;
    let shockwave_ring_mesh = renderer.upload_mesh(&build_shockwave_ring_mesh())?;
    let blade = build_grass_blade_mesh();
    let grass_mesh = renderer.upload_mesh(&blade)?;
    let tuft = build_grass_tuft_mesh();
    let vista_grass_triangles = tuft.indices.len() / 3;
    let vista_grass_mesh = renderer.upload_mesh(&tuft)?;
    let cliff_rock = renderer.upload_mesh(&build_rock_cluster_mesh())?;

    let mut static_draws = Vec::new();
    let mut editable_templates = Vec::new();
    let mut braziers = Vec::new();
    let mut obstacles = Vec::new();
    let mut parapet_colliders = Vec::new();

    let h_at = |x: f32, z: f32| terrain.height_at(x, z);

    let mat_stone = MaterialAtlasId::WeatheredStone as u32;
    let mat_flagstone_bronze = MaterialAtlasId::FlagstoneBronze as u32;
    let mat_steel = MaterialAtlasId::HammeredSteel as u32;

    // Cathedral stone medallion floor at (0, -24).
    static_draws.push(
        SceneDrawItem::new(
            arena_floor,
            Mat4::from_translation(Vec3::new(ARENA_CENTER.x, 0.03, ARENA_CENTER.z)),
        )
        .with_material(mat_flagstone_bronze),
    );

    // Colossal Golden World Tree towering on the northern cliff!
    let tree_y = h_at(WORLD_TREE_POS.x, WORLD_TREE_POS.z) - 2.2;
    static_draws.push(
        SceneDrawItem::new(
            world_tree,
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(0.45),
                Vec3::new(WORLD_TREE_POS.x, tree_y, WORLD_TREE_POS.z),
            ),
        )
        .with_material(mat_stone),
    );

    // Site of Grace pedestal near spawn (editable in F1 Studio!).
    let grace_y = h_at(GRACE_POS.x, GRACE_POS.z);
    editable_templates.push(EditablePropTemplate {
        label: "SiteOfGrace_Pedestal".into(),
        position: Vec3::new(GRACE_POS.x, grace_y, GRACE_POS.z),
        yaw_deg: 0.0,
        scale: 1.0,
        half_extents: Vec3::new(0.95, 0.45, 0.95),
        mesh: grace_pedestal,
        material_id: mat_flagstone_bronze,
        emissive_override: None,
        casts_shadow: true,
    });
    let grace_flame_pos = Vec3::new(GRACE_POS.x, grace_y + 0.92, GRACE_POS.z);

    // Zone 1 glowing Floor Message rune (editable in F1 Studio!).
    let msg_y = h_at(FLOOR_MESSAGE_POS.x, FLOOR_MESSAGE_POS.z);
    let message_rune_pos = Vec3::new(FLOOR_MESSAGE_POS.x, msg_y, FLOOR_MESSAGE_POS.z);
    editable_templates.push(EditablePropTemplate {
        label: "FloorMessage_Rune".into(),
        position: message_rune_pos + Vec3::new(0.0, 0.08, 0.0),
        yaw_deg: 12.0,
        scale: 1.0,
        half_extents: Vec3::new(0.65, 0.22, 0.42),
        mesh: message_rune_mesh,
        material_id: mat_flagstone_bronze,
        emissive_override: Some([1.4, 1.05, 0.45]),
        casts_shadow: false,
    });

    // Zone 2 Golden Seed Chest guarded by Pale Bridge Captain (editable in F1 Studio!).
    let chest_y = h_at(GOLDEN_CHEST_POS.x, GOLDEN_CHEST_POS.z);
    let chest_pos = Vec3::new(GOLDEN_CHEST_POS.x, chest_y, GOLDEN_CHEST_POS.z);
    editable_templates.push(EditablePropTemplate {
        label: "GoldenSeed_Chest".into(),
        position: chest_pos,
        yaw_deg: -110.0,
        scale: 1.0,
        half_extents: Vec3::new(0.75, 0.55, 0.52),
        mesh: chest_base_mesh,
        material_id: mat_flagstone_bronze,
        emissive_override: None,
        casts_shadow: true,
    });

    // Zone 2 Ruined Bridge parapet low walls with REAL physics box colliders (seated deep into terrain!).
    let parapet_z_stops = [12.4_f32, 8.8_f32, 5.2_f32];
    for pz in parapet_z_stops {
        let road_cx = causeway_center_x(pz);
        for side in [-1.0_f32, 1.0_f32] {
            let px = road_cx + side * 4.55;
            let py = h_at(px, pz) - 0.45;
            static_draws.push(
                SceneDrawItem::new(parapet_mesh, Mat4::from_translation(Vec3::new(px, py, pz)))
                    .with_material(mat_stone),
            );
            parapet_colliders.push(StaticBoxCollider {
                center: Vec3::new(px, py + 0.62, pz),
                half_extents: Vec3::new(0.36, 0.62, 1.38),
                yaw: 0.0,
            });
        }
    }

    // Winding stone causeway paving slabs from spawn overlook to Fog Gate.
    for i in 0..14_usize {
        let z = 23.0 - i as f32 * 1.9;
        let x = causeway_center_x(z);
        let z_next = z - 1.2;
        let x_next = causeway_center_x(z_next);
        let y = h_at(x, z);
        let y_next = h_at(x_next, z_next);
        let pitch = (y - y_next).atan2(1.2);
        let yaw = (x_next - x).atan2(z_next - z) + PI;
        let rot = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
        let jitter_scale = 0.92 + ((i * 7) % 5) as f32 * 0.05;
        static_draws.push(
            SceneDrawItem::new(
                slab,
                Mat4::from_scale_rotation_translation(
                    Vec3::new(jitter_scale, 1.0, 0.95),
                    rot,
                    Vec3::new(x, y - 0.02, z),
                ),
            )
            .with_material(mat_stone),
        );
    }

    // Shattered gothic archways framing the causeway vista straight toward the World Tree!
    let causeway_arches = [
        (15.2_f32, 0.05_f32, arch_med),
        (6.5_f32, -0.04_f32, arch_med),
    ];
    for (az, ayaw, mesh_id) in causeway_arches {
        let ax = causeway_center_x(az);
        let half_s = 4.4;
        let lx = ax - half_s * ayaw.cos();
        let lz = az + half_s * ayaw.sin();
        let rx = ax + half_s * ayaw.cos();
        let rz = az - half_s * ayaw.sin();
        let ay = h_at(lx, lz).min(h_at(rx, rz)).min(h_at(ax, az)) - 1.1;
        static_draws.push(
            SceneDrawItem::new(
                mesh_id,
                Mat4::from_rotation_translation(Quat::from_rotation_y(ayaw), Vec3::new(ax, ay, az)),
            )
            .with_material(mat_stone),
        );
        obstacles.push(PillarObstacle {
            x: lx,
            z: lz,
            radius: 0.72,
        });
        obstacles.push(PillarObstacle {
            x: rx,
            z: rz,
            radius: 0.72,
        });
    }

    // Grand Pale Gate entrance portal archway at (0, -3.0).
    let portal_y = h_at(FOG_GATE_POS.x, FOG_GATE_POS.z) - 0.25;
    static_draws.push(
        SceneDrawItem::new(
            arch_grand,
            Mat4::from_translation(Vec3::new(FOG_GATE_POS.x, portal_y, FOG_GATE_POS.z)),
        )
        .with_material(mat_stone),
    );
    obstacles.push(PillarObstacle {
        x: -5.75,
        z: FOG_GATE_POS.z,
        radius: 1.05,
    });
    obstacles.push(PillarObstacle {
        x: 5.75,
        z: FOG_GATE_POS.z,
        radius: 1.05,
    });
    let fog_gate_model =
        Mat4::from_translation(Vec3::new(FOG_GATE_POS.x, portal_y + 5.7, FOG_GATE_POS.z));

    // Ruined gothic columns & monoliths lining the approach valley (seated flush!).
    let approach_pillars = [
        (-7.4_f32, 23.0_f32, true),
        (7.8_f32, 22.4_f32, false),
        (-9.2_f32, 11.2_f32, false),
        (9.6_f32, 10.6_f32, true),
        (-8.6_f32, 2.0_f32, true),
        (8.8_f32, 1.5_f32, false),
        (-16.5_f32, 18.0_f32, true),
        (17.2_f32, 16.5_f32, true),
    ];
    for (px, pz, broken) in approach_pillars {
        let py = h_at(px, pz) - 1.95;
        static_draws.push(
            SceneDrawItem::new(
                if broken { pillar_broken } else { pillar_tall },
                Mat4::from_rotation_translation(
                    Quat::from_rotation_y(px * 0.3 + pz * 0.1),
                    Vec3::new(px, py, pz),
                ),
            )
            .with_material(mat_stone),
        );
    }

    // Ancient monolith ruins & rocky crags framing the highland horizon.
    let monolith_spots = [
        (-15.5_f32, 8.0_f32, 1.2_f32, 0.4_f32),
        (16.0_f32, 6.2_f32, 1.35_f32, -0.35_f32),
        (-24.0_f32, -6.0_f32, 1.6_f32, 0.9_f32),
        (25.0_f32, -10.0_f32, 1.5_f32, -0.7_f32),
        (-28.0_f32, -34.0_f32, 1.85_f32, 0.5_f32),
        (29.0_f32, -38.0_f32, 1.75_f32, -1.1_f32),
    ];
    for (mx, mz, scale, yaw) in monolith_spots {
        let my = h_at(mx, mz) - 0.4;
        static_draws.push(
            SceneDrawItem::new(
                monolith,
                Mat4::from_scale_rotation_translation(
                    Vec3::splat(scale),
                    Quat::from_rotation_y(yaw),
                    Vec3::new(mx, my, mz),
                ),
            )
            .with_material(mat_stone),
        );
    }
    let rock_spots = [
        (-11.5_f32, 27.5_f32, 1.4_f32, 0.2_f32),
        (12.2_f32, 25.0_f32, 1.65_f32, 1.4_f32),
        (-14.0_f32, 14.0_f32, 1.8_f32, 2.3_f32),
        (14.5_f32, 12.8_f32, 1.5_f32, 0.9_f32),
        (-12.5_f32, -1.8_f32, 2.1_f32, 1.9_f32),
        (12.8_f32, -2.2_f32, 2.0_f32, 0.4_f32),
        (-22.0_f32, -48.0_f32, 3.6_f32, 0.8_f32),
        (24.0_f32, -52.0_f32, 4.0_f32, 2.1_f32),
    ];
    for (rx, rz, scale, yaw) in rock_spots {
        let ry = h_at(rx, rz) - 0.35 * scale;
        static_draws.push(
            SceneDrawItem::new(
                cliff_rock,
                Mat4::from_scale_rotation_translation(
                    Vec3::splat(scale),
                    Quat::from_rotation_y(yaw),
                    Vec3::new(rx, ry, rz),
                ),
            )
            .with_material(MaterialAtlasId::SlateCliff as u32),
        );
    }

    // Circular Pale Gate Cathedral perimeter columns & towering north apse arch (seated flush!).
    let col_count = 12_usize;
    let ring_r = ARENA_RADIUS - 0.4;
    for i in 0..col_count {
        let angle = i as f32 / col_count as f32 * TAU;
        let cx = ARENA_CENTER.x + angle.sin() * ring_r;
        let cz = ARENA_CENTER.z + angle.cos() * ring_r;
        if angle < 0.28 || angle > TAU - 0.28 {
            continue;
        }
        let broken = i % 3 == 1 || i == 6;
        let cy = h_at(cx, cz) - 0.85;
        editable_templates.push(EditablePropTemplate {
            label: format!("CathedralPillar_{i:02}"),
            position: Vec3::new(cx, cy, cz),
            yaw_deg: (-angle).to_degrees(),
            scale: 1.0,
            half_extents: Vec3::new(1.05, if broken { 5.6 } else { 7.25 }, 1.05),
            mesh: if broken {
                pillar_cath_broken
            } else {
                pillar_cathedral
            },
            material_id: mat_stone,
            emissive_override: None,
            casts_shadow: true,
        });
        obstacles.push(PillarObstacle {
            x: cx,
            z: cz,
            radius: 1.05,
        });
    }
    // Colossal broken gothic cathedral apse arch directly north of the arena!
    let north_y = h_at(0.0, ARENA_CENTER.z - ring_r + 0.6) - 0.85;
    static_draws.push(
        SceneDrawItem::new(
            arch_cathedral,
            Mat4::from_translation(Vec3::new(0.0, north_y, ARENA_CENTER.z - ring_r + 0.6)),
        )
        .with_material(mat_stone),
    );
    // Flanking rib arches east and west of the arena.
    let east_y = h_at(ring_r - 0.8, ARENA_CENTER.z) - 0.85;
    static_draws.push(
        SceneDrawItem::new(
            arch_cathedral,
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(PI * 0.5),
                Vec3::new(ring_r - 0.8, east_y, ARENA_CENTER.z),
            ),
        )
        .with_material(mat_stone),
    );
    let west_y = h_at(-ring_r + 0.8, ARENA_CENTER.z) - 0.85;
    static_draws.push(
        SceneDrawItem::new(
            arch_cathedral,
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(PI * 0.5),
                Vec3::new(-ring_r + 0.8, west_y, ARENA_CENTER.z),
            ),
        )
        .with_material(mat_stone),
    );

    // Fire braziers lining the spawn overlook, causeway, and 4 inside the boss arena!
    let brazier_spots = [
        // Spawn overlook flankers
        (-3.6_f32, 23.0_f32, 14.0_f32, 6.2_f32),
        (3.6_f32, 23.0_f32, 14.0_f32, 6.2_f32),
        // Causeway guide braziers
        (causeway_center_x(13.5) - 3.6, 13.5, 14.0, 6.0),
        (causeway_center_x(13.5) + 3.6, 13.5, 14.0, 6.0),
        (causeway_center_x(4.5) - 3.8, 4.5, 14.0, 6.4),
        (causeway_center_x(4.5) + 3.8, 4.5, 14.0, 6.4),
        // Boss arena 4 cardinal-diagonal braziers
        (-13.5, ARENA_CENTER.z + 11.5, 18.0, 8.8),
        (13.5, ARENA_CENTER.z + 11.5, 18.0, 8.8),
        (-13.5, ARENA_CENTER.z - 11.5, 18.0, 8.8),
        (13.5, ARENA_CENTER.z - 11.5, 18.0, 8.8),
    ];
    for (idx, (bx, bz, radius, intensity)) in brazier_spots.into_iter().enumerate() {
        let by = h_at(bx, bz);
        editable_templates.push(EditablePropTemplate {
            label: format!("Brazier_{idx:02}"),
            position: Vec3::new(bx, by, bz),
            yaw_deg: 0.0,
            scale: 1.0,
            half_extents: Vec3::new(0.48, 0.82, 0.48),
            mesh: brazier_stand,
            material_id: mat_steel,
            emissive_override: None,
            casts_shadow: true,
        });
        static_draws.push(SceneDrawItem::new(
            brazier_ember,
            Mat4::from_translation(Vec3::new(bx, by + 1.48, bz)),
        ));
        braziers.push(BrazierAnchor {
            position: Vec3::new(bx, by + 1.72, bz),
            radius,
            intensity,
            phase: idx as f32 * 1.73,
        });
    }

    // Scatter lush low wind-swept dark-olive / muted-sage / golden-wheat grass blades.
    let foliage_system = FoliageSystem::scatter(
        terrain,
        ScatterConfig {
            seed: 0xA54E_6A7E_0001,
            count: grass_budget,
            min_radius: 1.4,
            max_radius: 64.0,
            max_slope: 0.44,
            min_scale: 0.72,
            max_scale: 1.24,
            center: [0.0, 8.0],
        },
    )?;

    let mut gpu_blades = Vec::with_capacity(foliage_system.len());
    let mut rng_state = 0x9E37_79B9_u32;
    let mut next_f = || -> f32 {
        rng_state = rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (rng_state >> 8) as f32 / ((1_u32 << 24) as f32)
    };
    for inst in foliage_system.instances() {
        // Keep central causeway paving and boss arena stone medallion mostly clear.
        let road_dx = (inst.x - causeway_center_x(inst.z)).abs();
        if (-4.5..=25.0).contains(&inst.z) && road_dx < 2.05 {
            continue;
        }
        let grace_d = ((inst.x - GRACE_POS.x).powi(2) + (inst.z - GRACE_POS.z).powi(2)).sqrt();
        if grace_d < 1.35 {
            continue;
        }
        let da = ((inst.x - ARENA_CENTER.x).powi(2) + (inst.z - ARENA_CENTER.z).powi(2)).sqrt();
        if da < ARENA_RADIUS - 2.6 {
            continue;
        }
        let warm = next_f();
        let sage = next_f();
        // Rich dark-olive / muted-sage base blending to golden-wheat tips (zero neon-lime!).
        gpu_blades.push(FoliageInstanceGpu {
            position: Vec3::new(inst.x, inst.y - 0.05, inst.z),
            scale: inst.scale * (0.78 + sage * 0.36),
            height_mul: 0.48 + next_f() * 0.56,
            yaw: inst.yaw,
            phase: next_f() * TAU,
            color: [
                0.38 + warm * 0.30,
                0.42 + warm * 0.16 + sage * 0.10,
                0.22 + sage * 0.10,
            ],
            tip_boost: 0.28 + warm * 0.26,
        });
    }
    let grass_count = gpu_blades.len();
    renderer.update_foliage_instances(&gpu_blades);

    // Upload articulated character meshes + 3 swappable weapons + Pale Bridge Captain!
    let player_meshes = upload_player_knight_meshes(renderer)?;
    let weapon_longsword = player_meshes.weapon;
    let player_shield = player_meshes.shield.unwrap_or(weapon_longsword);
    let weapon_greatsword = renderer.upload_mesh(&build_colossal_greatsword_mesh())?;
    let weapon_dagger = renderer.upload_mesh(&build_curved_dagger_mesh())?;
    let sentinel_meshes = upload_sentinel_meshes(renderer)?;
    let captain_meshes = upload_bridge_captain_meshes(renderer)?;
    let boss_meshes = upload_boss_warden_meshes(renderer)?;

    // Upload Seoul-scale open-world concentric Geo-Clipmap rings, river ribbon, Grace beacons,
    // macro-sightline megastructures, and reusable biome streaming props.
    let sanctuary_fn = |x: f32, z: f32| terrain.height_at(x, z);
    let mut clipmap = SampleClipmap::new()?;
    clipmap.refresh([0.0, 0.0], CLIPMAP_RING_COUNT, true, Some(&sanctuary_fn))?;
    let mut clipmap_ring_meshes = [terrain_mesh; CLIPMAP_RING_COUNT];
    for (ring_idx, slot) in clipmap_ring_meshes.iter_mut().enumerate() {
        let mesh = clipmap
            .mesh(ring_idx)
            .ok_or_else(|| EngineError::Internal("missing initial clipmap mesh".into()))?;
        *slot = renderer.upload_mesh(mesh)?;
        renderer.set_static_biome_ground(*slot, true)?;
    }
    let river_water_mesh = renderer.upload_mesh(&build_ashen_river_mesh())?;
    renderer
        .set_static_surface_mode(river_water_mesh, pp_render::StaticSurfaceMode::OpaqueWater)?;
    let grace_beacon_mesh = renderer.upload_mesh(&build_grace_beacon_mesh())?;
    let macro_world_tree_mesh = renderer.upload_mesh(&build_spectral_tree_mesh(
        720.0,
        [0.44, 0.30, 0.12, 1.0],
        [1.45, 0.96, 0.28],
    ))?;
    let macro_citadel_mesh = renderer.upload_mesh(&build_macro_citadel_mesh())?;
    let macro_spire_mesh = renderer.upload_mesh(&build_macro_spire_mesh())?;
    let macro_belltower_mesh = renderer.upload_mesh(&build_macro_belltower_mesh())?;
    let macro_viaduct_mesh = renderer.upload_mesh(&build_macro_viaduct_mesh())?;
    let macro_monolith_mesh = renderer.upload_mesh(&build_macro_monolith_mesh())?;
    let prop_tree_mesh = renderer.upload_mesh(&build_spectral_tree_mesh(
        14.0,
        [0.24, 0.18, 0.10, 1.0],
        [0.72, 0.50, 0.18],
    ))?;

    let forest_medium_data = build_spectral_tree_proxy_mesh(
        14.0,
        [0.24, 0.18, 0.10, 1.0],
        [0.72, 0.50, 0.18],
        TreeProxyDetail::Medium,
    );
    let forest_far_data = build_spectral_tree_proxy_mesh(
        14.0,
        [0.24, 0.18, 0.10, 1.0],
        [0.72, 0.50, 0.18],
        TreeProxyDetail::Far,
    );
    let forest_medium_triangles = forest_medium_data.indices.len() / 3;
    let forest_far_triangles = forest_far_data.indices.len() / 3;
    let forest_medium_mesh = renderer.upload_mesh(&forest_medium_data)?;
    let forest_far_mesh = renderer.upload_mesh(&forest_far_data)?;
    // The independent stand uses an ordinary authored material instead of the
    // shared spectral mesh and procedural masonry atlas. The renderer owns the
    // single mesh and texture set for the lifetime of these world assets.
    let ordinary_data = build_ordinary_tree_proxy_mesh(
        14.0,
        [0.15, 0.105, 0.065, 1.0],
        [0.19, 0.29, 0.10, 1.0],
        [0.19, 0.29, 0.10, 1.0],
        TreeProxyDetail::Medium,
    );
    let ordinary_map = TextureAssetChunk {
        width: 1,
        height: 1,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![vec![255; 4]],
    };
    let (ordinary_forest_mesh, _ordinary_forest_textures) =
        upload_ordinary_forest_material(renderer, &ordinary_data, &ordinary_map)?;

    Ok(AshenWorldAssets {
        terrain_mesh,
        grass_mesh,
        vista_grass_mesh,
        sanctuary_grass: gpu_blades,
        vista_grass_triangles,
        fog_gate_mesh,
        fog_gate_model,
        grace_flame_mesh,
        grace_flame_pos,
        chest_lid_mesh,
        chest_pos,
        message_rune_pos,
        bloodstain_mesh,
        slash_arc_mesh,
        shockwave_ring_mesh,
        static_draws,
        editable_templates,
        braziers,
        obstacles,
        parapet_colliders,
        player_meshes,
        weapon_longsword,
        weapon_greatsword,
        weapon_dagger,
        player_shield,
        sentinel_meshes,
        captain_meshes,
        boss_meshes,
        grass_count,
        foliage_system,
        clipmap_ring_meshes,
        river_water_mesh,
        grace_beacon_mesh,
        macro_world_tree_mesh,
        macro_citadel_mesh,
        macro_spire_mesh,
        macro_belltower_mesh,
        macro_viaduct_mesh,
        macro_monolith_mesh,
        prop_tree_mesh,
        forest_medium_mesh,
        forest_far_mesh,
        ordinary_forest_mesh,
        #[cfg(test)]
        ordinary_forest_textures: _ordinary_forest_textures,
        forest_medium_triangles,
        forest_far_triangles,
        prop_pillar_mesh: pillar_tall,
        prop_arch_mesh: arch_med,
        prop_basalt_mesh: monolith,
        prop_brazier_mesh: brazier_stand,
    })
}

// Publish the pair only once both resources exist and the mesh binding succeeds.
pub(super) fn upload_ordinary_forest_material(
    renderer: &mut GpuSceneRenderer,
    mesh: &MeshData,
    color_map: &TextureAssetChunk,
) -> EngineResult<(GpuMeshId, GpuTextureSetId)> {
    let mesh_id = renderer.upload_mesh(mesh)?;
    let textures = match renderer.upload_texture_set(&pp_render::MaterialTextures {
        base_color: color_map,
        normal: None,
        occlusion_roughness_metallic: None,
        emissive: None,
        coverage: pp_render::SurfaceCoverage::Solid,
    }) {
        Ok(id) => id,
        Err(error) => {
            renderer.release_mesh(mesh_id)?;
            return Err(error);
        }
    };
    if let Err(error) = renderer.set_mesh_textures(mesh_id, Some(textures)) {
        renderer.release_mesh(mesh_id)?;
        renderer.release_texture_set(textures)?;
        return Err(error);
    }
    Ok((mesh_id, textures))
}

fn upload_player_knight_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let steel = [0.28, 0.30, 0.35, 1.0];
    let gold = [0.76, 0.54, 0.18, 1.0];
    let crimson = [0.22, 0.035, 0.042, 1.0];

    let mut skinned_data = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        scale: 1.0,
        primary_color: steel,
        trim_color: gold,
        cloth_color: crimson,
        visor_emissive: [0.65, 0.48, 0.18],
        horned_crown: false,
        heavy_armor: false,
    });
    remove_rigid_mantle(&mut skinned_data);
    let skinned_mesh = renderer.upload_skinned_mesh(&skinned_data)?;

    let weapon = build_tapered_blade_mesh(1.12, 0.095, 0.032, [0.52, 0.55, 0.62, 1.0], [0.0; 3]);
    let shield = build_heater_shield_mesh(0.58, 0.80, 0.075, [0.24, 0.042, 0.048, 1.0], gold);
    let cape_data = build_skinned_cape_mesh([0.24, 0.038, 0.044], [0.34, 0.18, 0.08]);

    Ok(CharacterMeshSet {
        skinned_mesh,
        bind_pose_inv: skinned_data.bind_pose_inv,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: Some(renderer.upload_mesh(&shield)?),
        cape_mesh: renderer.upload_skinned_mesh_with_bones(&cape_data, CAPE_BONE_COUNT)?,
        weapon_material_id: MaterialAtlasId::HammeredSteel as u32,
        shield_material_id: MaterialAtlasId::FlagstoneBronze as u32,
        cape_material_id: MaterialAtlasId::WovenCloth as u32,
    })
}

fn upload_sentinel_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let bronze = [0.16, 0.10, 0.055, 1.0];
    let iron_trim = [0.09, 0.07, 0.052, 1.0];
    let tabard = [0.18, 0.14, 0.08, 1.0];

    let mut skinned_data = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        scale: 1.0,
        primary_color: bronze,
        trim_color: iron_trim,
        cloth_color: tabard,
        visor_emissive: [2.4, 1.15, 0.22],
        horned_crown: false,
        heavy_armor: false,
    });
    remove_rigid_mantle(&mut skinned_data);
    let skinned_mesh = renderer.upload_skinned_mesh(&skinned_data)?;

    // Halberd polearm.
    let shaft = build_cylinder_mesh(
        0.024,
        0.020,
        2.05,
        8,
        [0.12, 0.08, 0.045, 1.0],
        [0.82, 0.10],
        [0.0; 3],
    );
    let spear = build_tapered_blade_mesh(0.68, 0.085, 0.026, [0.36, 0.35, 0.34, 1.0], [0.0; 3]);
    let mut weapon = MeshData::new();
    weapon.append_transformed(
        &shaft,
        Mat4::from_translation(Vec3::new(0.0, 0.75, 0.0)),
        None,
        None,
    );
    weapon.append_transformed(
        &spear,
        Mat4::from_translation(Vec3::new(0.0, 1.65, 0.0)),
        None,
        None,
    );

    let cape_data = build_skinned_cape_mesh([0.18, 0.14, 0.08], [0.12, 0.10, 0.06]);

    Ok(CharacterMeshSet {
        skinned_mesh,
        bind_pose_inv: skinned_data.bind_pose_inv,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: None,
        cape_mesh: renderer.upload_skinned_mesh_with_bones(&cape_data, CAPE_BONE_COUNT)?,
        weapon_material_id: MaterialAtlasId::HammeredSteel as u32,
        shield_material_id: MaterialAtlasId::FlagstoneBronze as u32,
        cape_material_id: MaterialAtlasId::WovenCloth as u32,
    })
}

fn upload_boss_warden_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let obsidian = [0.032, 0.034, 0.045, 1.0];
    let gold = [0.85, 0.60, 0.18, 1.0];
    let crimson_ash = [0.16, 0.028, 0.032, 1.0];

    let mut skinned_data = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        scale: 1.0,
        primary_color: obsidian,
        trim_color: gold,
        cloth_color: crimson_ash,
        visor_emissive: [5.8, 1.45, 0.25],
        horned_crown: true,
        heavy_armor: true,
    });
    remove_rigid_mantle(&mut skinned_data);
    let skinned_mesh = renderer.upload_skinned_mesh(&skinned_data)?;

    // Colossal blackened greatsword (glows golden-amber via emissive override in windup / Phase 2!).
    let weapon = build_tapered_blade_mesh(
        1.92,
        0.165,
        0.052,
        [0.14, 0.13, 0.15, 1.0],
        [0.14, 0.06, 0.01],
    );
    let cape_data = build_skinned_cape_mesh([0.16, 0.028, 0.032], [0.24, 0.10, 0.06]);

    Ok(CharacterMeshSet {
        skinned_mesh,
        bind_pose_inv: skinned_data.bind_pose_inv,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: None,
        cape_mesh: renderer.upload_skinned_mesh_with_bones(&cape_data, CAPE_BONE_COUNT)?,
        weapon_material_id: MaterialAtlasId::HammeredSteel as u32,
        shield_material_id: MaterialAtlasId::FlagstoneBronze as u32,
        cape_material_id: MaterialAtlasId::WovenCloth as u32,
    })
}

fn push_flat_ring(
    m: &mut MeshData,
    inner_r: f32,
    outer_r: f32,
    y: f32,
    segs: usize,
    color: [f32; 4],
    rough_metal: [f32; 2],
) {
    for i in 0..segs {
        let a0 = i as f32 / segs as f32 * TAU;
        let a1 = (i + 1) as f32 / segs as f32 * TAU;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let u0 = i as f32 / segs as f32;
        let u1 = (i + 1) as f32 / segs as f32;
        m.push_quad(
            pp_render::PbrVertex::new(
                [c0 * inner_r, y, s0 * inner_r],
                [0.0, 1.0, 0.0],
                color,
                [u0, 0.0, rough_metal[0], rough_metal[1]],
                [0.0; 3],
                1.0,
            ),
            pp_render::PbrVertex::new(
                [c1 * inner_r, y, s1 * inner_r],
                [0.0, 1.0, 0.0],
                color,
                [u1, 0.0, rough_metal[0], rough_metal[1]],
                [0.0; 3],
                1.0,
            ),
            pp_render::PbrVertex::new(
                [c1 * outer_r, y, s1 * outer_r],
                [0.0, 1.0, 0.0],
                color,
                [u1, 1.0, rough_metal[0], rough_metal[1]],
                [0.0; 3],
                1.0,
            ),
            pp_render::PbrVertex::new(
                [c0 * outer_r, y, s0 * outer_r],
                [0.0, 1.0, 0.0],
                color,
                [u0, 1.0, rough_metal[0], rough_metal[1]],
                [0.0; 3],
                1.0,
            ),
        );
    }
}

fn build_arena_medallion_mesh(radius: f32) -> MeshData {
    let mut m = MeshData::new();
    // Single flat high-roughness ash-stone slab base (top at y = 0.025).
    let base = build_cylinder_mesh(
        radius,
        radius * 0.996,
        0.12,
        40,
        [0.175, 0.170, 0.172, 1.0],
        [0.91, 0.02],
        [0.0; 3],
    );
    m.append_transformed(
        &base,
        Mat4::from_translation(Vec3::new(0.0, -0.035, 0.0)),
        None,
        None,
    );
    // Concentric carved stone rings inlaid cleanly above base (zero z-fighting!).
    push_flat_ring(
        &mut m,
        radius * 0.62,
        radius * 0.86,
        0.038,
        40,
        [0.155, 0.150, 0.155, 1.0],
        [0.92, 0.02],
    );
    push_flat_ring(
        &mut m,
        radius * 0.28,
        radius * 0.56,
        0.038,
        36,
        [0.215, 0.205, 0.195, 1.0],
        [0.88, 0.03],
    );
    // Muted antique-bronze inlaid medallion rings.
    push_flat_ring(
        &mut m,
        radius * 0.585,
        radius * 0.618,
        0.048,
        48,
        [0.48, 0.36, 0.18, 1.0],
        [0.54, 0.68],
    );
    push_flat_ring(
        &mut m,
        radius * 0.248,
        radius * 0.278,
        0.048,
        40,
        [0.52, 0.39, 0.20, 1.0],
        [0.52, 0.72],
    );
    push_flat_ring(
        &mut m,
        radius * 0.865,
        radius * 0.892,
        0.046,
        48,
        [0.36, 0.28, 0.16, 1.0],
        [0.62, 0.52],
    );
    // 8 radial carved bronze compass spokes uniting inner and outer rings.
    for i in 0..8_usize {
        let a = i as f32 / 8.0 * TAU;
        let mid_r = radius * 0.43;
        let spoke = build_box_mesh(
            Vec3::new(0.28, 0.012, radius * 0.165),
            [0.46, 0.35, 0.18, 1.0],
            0.54,
            0.66,
            [0.0; 3],
        );
        m.append_transformed(
            &spoke,
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(-a),
                Vec3::new(a.sin() * mid_r, 0.050, a.cos() * mid_r),
            ),
            None,
            None,
        );
    }
    m
}

fn build_brazier_stand_mesh() -> MeshData {
    let mut m = MeshData::new();
    let iron = [0.11, 0.11, 0.12, 1.0];
    let bronze = [0.28, 0.21, 0.13, 1.0];
    let base = build_cylinder_mesh(
        0.48,
        0.30,
        0.26,
        8,
        [0.20, 0.195, 0.19, 1.0],
        [0.88, 0.04],
        [0.0; 3],
    );
    m.append_transformed(
        &base,
        Mat4::from_translation(Vec3::new(0.0, 0.13, 0.0)),
        None,
        None,
    );
    let stem = build_cylinder_mesh(0.11, 0.088, 1.02, 8, iron, [0.54, 0.82], [0.0; 3]);
    m.append_transformed(
        &stem,
        Mat4::from_translation(Vec3::new(0.0, 0.72, 0.0)),
        None,
        None,
    );
    // Flared wrought-iron fire bowl.
    let bowl_low = build_cylinder_mesh(0.17, 0.42, 0.24, 10, iron, [0.48, 0.86], [0.0; 3]);
    m.append_transformed(
        &bowl_low,
        Mat4::from_translation(Vec3::new(0.0, 1.28, 0.0)),
        None,
        None,
    );
    let bowl_rim = build_cylinder_mesh(0.42, 0.46, 0.09, 10, bronze, [0.42, 0.88], [0.0; 3]);
    m.append_transformed(
        &bowl_rim,
        Mat4::from_translation(Vec3::new(0.0, 1.44, 0.0)),
        None,
        None,
    );
    // Sculpted vertical dark-iron cage ribs framing the ember bed!
    for i in 0..6_usize {
        let a = i as f32 / 6.0 * TAU;
        let rib = build_box_mesh(Vec3::new(0.024, 0.22, 0.036), iron, 0.46, 0.88, [0.0; 3]);
        let pos = Vec3::new(a.cos() * 0.37, 1.56, a.sin() * 0.37);
        let rot = Quat::from_rotation_y(-a) * Quat::from_rotation_z(-0.22);
        m.append_transformed(&rib, Mat4::from_rotation_translation(rot, pos), None, None);
    }
    m
}

fn build_brazier_ember_bed_mesh() -> MeshData {
    let mut m = MeshData::new();
    // Low mounded bed of glowing coals + warm inner flame tips (replaces UFO glow saucer!).
    let coal_bed = build_cylinder_mesh(
        0.34,
        0.24,
        0.14,
        9,
        [0.14, 0.06, 0.04, 1.0],
        [0.82, 0.05],
        [2.2, 0.52, 0.08],
    );
    m.append_transformed(
        &coal_bed,
        Mat4::from_translation(Vec3::new(0.0, -0.02, 0.0)),
        None,
        None,
    );
    for i in 0..5_usize {
        let a = i as f32 / 5.0 * TAU + 0.4;
        let r = if i == 0 { 0.0 } else { 0.14 };
        let h = if i == 0 { 0.34 } else { 0.22 };
        let ember = build_cylinder_mesh(
            0.095,
            0.012,
            h,
            6,
            [1.0, 0.58, 0.16, 1.0],
            [0.35, 0.0],
            [3.6, 1.35, 0.18],
        );
        m.append_transformed(
            &ember,
            Mat4::from_translation(Vec3::new(a.cos() * r, h * 0.42, a.sin() * r)),
            None,
            None,
        );
    }
    m
}

fn build_grace_pedestal_mesh() -> MeshData {
    let mut m = MeshData::new();
    let obsidian = [0.10, 0.10, 0.115, 1.0];
    let gold = [0.84, 0.64, 0.24, 1.0];
    let ring = build_cylinder_mesh(0.95, 0.88, 0.16, 16, obsidian, [0.48, 0.22], [0.0; 3]);
    m.append_transformed(
        &ring,
        Mat4::from_translation(Vec3::new(0.0, 0.08, 0.0)),
        None,
        None,
    );
    // Hollow antique-gold halo ring around the obsidian pedestal instead of a flat filled disc!
    push_flat_ring(&mut m, 0.78, 0.90, 0.168, 24, gold, [0.28, 0.92]);
    let root = build_cylinder_mesh(0.24, 0.12, 0.55, 10, obsidian, [0.50, 0.22], [0.0; 3]);
    m.append_transformed(
        &root,
        Mat4::from_translation(Vec3::new(0.0, 0.38, 0.0)),
        None,
        None,
    );
    m
}

fn build_grace_flame_mesh() -> MeshData {
    let mut m = MeshData::new();
    let core = build_sphere_mesh(
        0.22,
        10,
        14,
        [1.0, 0.88, 0.45, 1.0],
        0.2,
        0.0,
        [6.5, 4.4, 1.25],
    );
    m.append_transformed(
        &core,
        Mat4::from_scale(Vec3::new(0.75, 1.65, 0.75)),
        None,
        None,
    );
    let ray_a = build_box_mesh(
        Vec3::new(0.65, 0.04, 0.04),
        [1.0, 0.86, 0.42, 1.0],
        0.2,
        0.0,
        [5.5, 3.6, 0.9],
    );
    m.append_transformed(&ray_a, Mat4::IDENTITY, None, None);
    let ray_b = build_box_mesh(
        Vec3::new(0.04, 0.04, 0.65),
        [1.0, 0.86, 0.42, 1.0],
        0.2,
        0.0,
        [5.5, 3.6, 0.9],
    );
    m.append_transformed(&ray_b, Mat4::IDENTITY, None, None);
    m
}

fn build_fog_gate_mesh(width: f32, height: f32) -> MeshData {
    let mut m = MeshData::new();
    // Subtle shimmering vertical golden mist curtain so cathedral silhouette reads through!
    let panel = build_box_mesh(
        Vec3::new(width * 0.5, height * 0.5, 0.10),
        [0.92, 0.76, 0.38, 0.42],
        0.35,
        0.0,
        [0.75, 0.52, 0.16],
    );
    m.append_transformed(&panel, Mat4::IDENTITY, None, None);
    let ribs = 5;
    for i in 0..ribs {
        let x = ((i as f32 / (ribs - 1) as f32) - 0.5) * width * 0.85;
        let rib = build_box_mesh(
            Vec3::new(0.14, height * 0.48, 0.16),
            [1.0, 0.85, 0.48, 0.65],
            0.28,
            0.0,
            [1.25, 0.84, 0.26],
        );
        m.append_transformed(
            &rib,
            Mat4::from_translation(Vec3::new(x, 0.0, 0.0)),
            None,
            None,
        );
    }
    m
}

fn build_bloodstain_mesh() -> MeshData {
    let mut m = MeshData::new();
    let shard = build_cylinder_mesh(
        0.18,
        0.02,
        0.85,
        6,
        [0.92, 0.10, 0.08, 1.0],
        [0.20, 0.15],
        [4.8, 0.38, 0.24],
    );
    m.append_transformed(
        &shard,
        Mat4::from_translation(Vec3::new(0.0, 0.44, 0.0)),
        None,
        None,
    );
    let halo = build_sphere_mesh(
        0.24,
        8,
        10,
        [1.0, 0.22, 0.14, 1.0],
        0.2,
        0.0,
        [3.2, 0.22, 0.16],
    );
    m.append_transformed(
        &halo,
        Mat4::from_translation(Vec3::new(0.0, 0.36, 0.0)),
        None,
        None,
    );
    m
}

fn build_monolith_mesh() -> MeshData {
    let mut m = MeshData::new();
    let stone = [0.22, 0.22, 0.23, 1.0];
    let slab = build_box_mesh(Vec3::new(0.95, 3.2, 0.42), stone, 0.88, 0.04, [0.0; 3]);
    m.append_transformed(
        &slab,
        Mat4::from_translation(Vec3::new(0.0, 2.8, 0.0)),
        None,
        None,
    );
    let cap = build_cylinder_mesh(
        0.92,
        0.22,
        1.2,
        4,
        [0.28, 0.27, 0.26, 1.0],
        [0.85, 0.05],
        [0.0; 3],
    );
    m.append_transformed(
        &cap,
        Mat4::from_rotation_translation(Quat::from_rotation_y(PI * 0.25), Vec3::new(0.0, 6.4, 0.0)),
        None,
        None,
    );
    m
}

fn build_rock_cluster_mesh() -> MeshData {
    let mut m = MeshData::new();
    let rock = [0.21, 0.215, 0.225, 1.0];
    let a = build_sphere_mesh(1.15, 6, 8, rock, 0.92, 0.03, [0.0; 3]);
    m.append_transformed(&a, Mat4::from_scale(Vec3::new(1.3, 0.72, 1.0)), None, None);
    let b = build_sphere_mesh(0.85, 5, 7, [0.26, 0.26, 0.24, 1.0], 0.90, 0.03, [0.0; 3]);
    m.append_transformed(
        &b,
        Mat4::from_scale_rotation_translation(
            Vec3::new(1.0, 0.65, 1.1),
            Quat::IDENTITY,
            Vec3::new(0.95, -0.15, 0.45),
        ),
        None,
        None,
    );
    m
}

fn build_slash_arc_mesh() -> MeshData {
    let mut m = MeshData::new();
    let segs = 12_usize;
    let inner_r = 1.15_f32;
    let outer_r = 1.95_f32;
    let arc_span = PI * 1.05;
    for i in 0..segs {
        let t0 = i as f32 / segs as f32;
        let t1 = (i + 1) as f32 / segs as f32;
        let a0 = -arc_span * 0.5 + t0 * arc_span;
        let a1 = -arc_span * 0.5 + t1 * arc_span;
        let p0i = [a0.sin() * inner_r, 0.0, -a0.cos() * inner_r];
        let p0o = [a0.sin() * outer_r, 0.02, -a0.cos() * outer_r];
        let p1i = [a1.sin() * inner_r, 0.0, -a1.cos() * inner_r];
        let p1o = [a1.sin() * outer_r, 0.02, -a1.cos() * outer_r];
        let fade0 = (t0 * PI).sin();
        let fade1 = (t1 * PI).sin();
        let c0 = [1.0, 0.84, 0.42, fade0];
        let c1 = [1.0, 0.84, 0.42, fade1];
        let em = [5.2, 3.0, 0.85];
        m.push_quad(
            pp_render::PbrVertex::new(p0i, [0.0, 1.0, 0.0], c0, [t0, 0.0, 0.2, 0.0], em, 1.0),
            pp_render::PbrVertex::new(p0o, [0.0, 1.0, 0.0], c0, [t0, 1.0, 0.2, 0.0], em, 1.0),
            pp_render::PbrVertex::new(p1o, [0.0, 1.0, 0.0], c1, [t1, 1.0, 0.2, 0.0], em, 1.0),
            pp_render::PbrVertex::new(p1i, [0.0, 1.0, 0.0], c1, [t1, 0.0, 0.2, 0.0], em, 1.0),
        );
    }
    m
}

fn build_shockwave_ring_mesh() -> MeshData {
    let mut m = MeshData::new();
    let segs = 28_usize;
    let inner_r = 0.82_f32;
    let outer_r = 1.0_f32;
    for i in 0..segs {
        let a0 = i as f32 / segs as f32 * TAU;
        let a1 = (i + 1) as f32 / segs as f32 * TAU;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let em = [6.0, 2.8, 0.45];
        let col = [1.0, 0.72, 0.22, 1.0];
        m.push_quad(
            pp_render::PbrVertex::new(
                [c0 * inner_r, 0.05, s0 * inner_r],
                [0.0, 1.0, 0.0],
                col,
                [0.0, 0.0, 0.2, 0.0],
                em,
                1.0,
            ),
            pp_render::PbrVertex::new(
                [c0 * outer_r, 0.05, s0 * outer_r],
                [0.0, 1.0, 0.0],
                col,
                [0.0, 1.0, 0.2, 0.0],
                em,
                1.0,
            ),
            pp_render::PbrVertex::new(
                [c1 * outer_r, 0.05, s1 * outer_r],
                [0.0, 1.0, 0.0],
                col,
                [1.0, 1.0, 0.2, 0.0],
                em,
                1.0,
            ),
            pp_render::PbrVertex::new(
                [c1 * inner_r, 0.05, s1 * inner_r],
                [0.0, 1.0, 0.0],
                col,
                [1.0, 0.0, 0.2, 0.0],
                em,
                1.0,
            ),
        );
    }
    m
}

/// Computes the Y-axis yaw so local `-Z` points horizontally from `from` toward `to`.
#[inline]
pub fn yaw_facing(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dz = to.z - from.z;
    if dx * dx + dz * dz < 1e-6 {
        0.0
    } else {
        (-dx).atan2(-dz)
    }
}

/// Towering bronze-silver halberdier mini-boss mesh set ("Pale Bridge Captain").
fn upload_bridge_captain_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let bronze_silver = [0.34, 0.30, 0.25, 1.0];
    let bright_trim = [0.80, 0.72, 0.50, 1.0];
    let cloak = [0.14, 0.22, 0.28, 1.0];

    let mut skinned_data = build_skinned_humanoid_mesh(HumanoidMeshConfig {
        scale: 1.0,
        primary_color: bronze_silver,
        trim_color: bright_trim,
        cloth_color: cloak,
        visor_emissive: [3.8, 2.5, 0.72],
        horned_crown: false,
        heavy_armor: true,
    });
    remove_rigid_mantle(&mut skinned_data);
    let skinned_mesh = renderer.upload_skinned_mesh(&skinned_data)?;

    // Ornate Captain Halberd with broader bronze axe head + spear tip.
    let shaft = build_cylinder_mesh(
        0.028,
        0.024,
        2.35,
        8,
        [0.14, 0.10, 0.06, 1.0],
        [0.78, 0.15],
        [0.0; 3],
    );
    let spear = build_tapered_blade_mesh(0.76, 0.10, 0.030, [0.58, 0.56, 0.52, 1.0], [0.0; 3]);
    let axe_wing = build_box_mesh(
        Vec3::new(0.26, 0.20, 0.022),
        [0.64, 0.52, 0.28, 1.0],
        0.38,
        0.82,
        [0.0; 3],
    );
    let mut weapon = MeshData::new();
    weapon.append_transformed(
        &shaft,
        Mat4::from_translation(Vec3::new(0.0, 0.85, 0.0)),
        None,
        None,
    );
    weapon.append_transformed(
        &spear,
        Mat4::from_translation(Vec3::new(0.0, 1.85, 0.0)),
        None,
        None,
    );
    weapon.append_transformed(
        &axe_wing,
        Mat4::from_translation(Vec3::new(0.22, 1.72, 0.0)),
        None,
        None,
    );

    let cape_data = build_skinned_cape_mesh([0.14, 0.22, 0.28], [0.18, 0.12, 0.07]);

    Ok(CharacterMeshSet {
        skinned_mesh,
        bind_pose_inv: skinned_data.bind_pose_inv,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: None,
        cape_mesh: renderer.upload_skinned_mesh_with_bones(&cape_data, CAPE_BONE_COUNT)?,
        weapon_material_id: MaterialAtlasId::HammeredSteel as u32,
        shield_material_id: MaterialAtlasId::FlagstoneBronze as u32,
        cape_material_id: MaterialAtlasId::WovenCloth as u32,
    })
}

/// Massive two-handed Colossal Ash Greatsword mesh (`[2]` weapon slot).
fn build_colossal_greatsword_mesh() -> MeshData {
    let mut m = MeshData::new();
    let blade = build_tapered_blade_mesh(
        1.88,
        0.19,
        0.062,
        [0.24, 0.22, 0.24, 1.0],
        [0.55, 0.18, 0.04],
    );
    m.append_transformed(
        &blade,
        Mat4::from_translation(Vec3::new(0.0, 0.18, 0.0)),
        None,
        None,
    );
    let guard = build_box_mesh(
        Vec3::new(0.28, 0.045, 0.068),
        [0.72, 0.50, 0.18, 1.0],
        0.38,
        0.82,
        [0.0; 3],
    );
    m.append_transformed(
        &guard,
        Mat4::from_translation(Vec3::new(0.0, 0.16, 0.0)),
        None,
        None,
    );
    let pommel = build_sphere_mesh(0.055, 8, 10, [0.68, 0.48, 0.18, 1.0], 0.35, 0.85, [0.0; 3]);
    m.append_transformed(
        &pommel,
        Mat4::from_translation(Vec3::new(0.0, -0.18, 0.0)),
        None,
        None,
    );
    m
}

/// Agile curved dagger blade mesh (`[3]` Twin Curved Daggers, mounted in both hands).
fn build_curved_dagger_mesh() -> MeshData {
    let mut m = MeshData::new();
    let lower = build_tapered_blade_mesh(
        0.44,
        0.058,
        0.020,
        [0.70, 0.68, 0.72, 1.0],
        [0.28, 0.05, 0.10],
    );
    m.append_transformed(
        &lower,
        Mat4::from_rotation_translation(Quat::from_rotation_z(0.14), Vec3::new(0.0, 0.04, 0.0)),
        None,
        None,
    );
    let tip = build_tapered_blade_mesh(
        0.32,
        0.042,
        0.014,
        [0.82, 0.72, 0.78, 1.0],
        [0.45, 0.08, 0.16],
    );
    m.append_transformed(
        &tip,
        Mat4::from_rotation_translation(Quat::from_rotation_z(0.36), Vec3::new(-0.04, 0.40, 0.0)),
        None,
        None,
    );
    let guard = build_box_mesh(
        Vec3::new(0.09, 0.022, 0.032),
        [0.58, 0.18, 0.24, 1.0],
        0.38,
        0.72,
        [0.0; 3],
    );
    m.append_transformed(
        &guard,
        Mat4::from_translation(Vec3::new(0.0, 0.03, 0.0)),
        None,
        None,
    );
    m
}

/// Luminous ivory-gold floor message rune tablet for Zone 1 Overlook Shrine.
fn build_floor_message_mesh() -> MeshData {
    let mut m = MeshData::new();
    let base = build_box_mesh(
        Vec3::new(0.62, 0.022, 0.34),
        [0.95, 0.76, 0.38, 0.85],
        0.25,
        0.10,
        [2.6, 1.85, 0.65],
    );
    m.append_transformed(&base, Mat4::IDENTITY, None, None);
    for i in -2..=2_i32 {
        let mark = build_box_mesh(
            Vec3::new(0.038, 0.032, 0.19),
            [1.0, 0.90, 0.62, 1.0],
            0.20,
            0.0,
            [4.2, 3.0, 1.1],
        );
        m.append_transformed(
            &mark,
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(i as f32 * 0.18),
                Vec3::new(i as f32 * 0.18, 0.015, 0.0),
            ),
            None,
            None,
        );
    }
    m
}

/// Ornate dark-oak & antique-gold Golden Seed treasure chest base.
fn build_chest_base_mesh() -> MeshData {
    let mut m = MeshData::new();
    let wood = [0.22, 0.13, 0.075, 1.0];
    let gold = [0.85, 0.62, 0.20, 1.0];
    let body = build_box_mesh(Vec3::new(0.68, 0.32, 0.44), wood, 0.74, 0.08, [0.0; 3]);
    m.append_transformed(
        &body,
        Mat4::from_translation(Vec3::new(0.0, 0.32, 0.0)),
        None,
        None,
    );
    let trim = build_box_mesh(Vec3::new(0.71, 0.06, 0.47), gold, 0.32, 0.88, [0.0; 3]);
    m.append_transformed(
        &trim,
        Mat4::from_translation(Vec3::new(0.0, 0.60, 0.0)),
        None,
        None,
    );
    let clasp = build_box_mesh(
        Vec3::new(0.11, 0.14, 0.05),
        gold,
        0.26,
        0.92,
        [1.2, 0.85, 0.22],
    );
    m.append_transformed(
        &clasp,
        Mat4::from_translation(Vec3::new(0.0, 0.50, -0.46)),
        None,
        None,
    );
    m
}

/// Hinged domed lid of the Golden Seed chest (pivots around back edge when opened).
fn build_chest_lid_mesh() -> MeshData {
    let mut m = MeshData::new();
    let wood = [0.24, 0.14, 0.08, 1.0];
    let gold = [0.88, 0.65, 0.22, 1.0];
    let slab = build_box_mesh(Vec3::new(0.69, 0.13, 0.45), wood, 0.70, 0.10, [0.0; 3]);
    m.append_transformed(
        &slab,
        Mat4::from_translation(Vec3::new(0.0, 0.13, -0.44)),
        None,
        None,
    );
    let arch = build_box_mesh(Vec3::new(0.69, 0.05, 0.46), gold, 0.30, 0.90, [0.0; 3]);
    m.append_transformed(
        &arch,
        Mat4::from_translation(Vec3::new(0.0, 0.26, -0.44)),
        None,
        None,
    );
    m
}

/// Low broken gothic stone parapet wall flanking the Zone 2 ruined causeway bridge.
fn build_bridge_parapet_mesh() -> MeshData {
    let mut m = MeshData::new();
    let stone = [0.26, 0.25, 0.24, 1.0];
    let wall = build_box_mesh(Vec3::new(0.32, 0.52, 1.32), stone, 0.90, 0.04, [0.0; 3]);
    m.append_transformed(
        &wall,
        Mat4::from_translation(Vec3::new(0.0, 0.52, 0.0)),
        None,
        None,
    );
    let cap = build_box_mesh(
        Vec3::new(0.40, 0.12, 1.40),
        [0.32, 0.30, 0.28, 1.0],
        0.86,
        0.04,
        [0.0; 3],
    );
    m.append_transformed(
        &cap,
        Mat4::from_translation(Vec3::new(0.0, 1.08, 0.0)),
        None,
        None,
    );
    m
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Builds the reflective Ashen Rift River ribbon spanning the entire `24.6 km` continent.
pub(super) fn build_ashen_river_mesh() -> MeshData {
    let segs = 128_usize;
    let y = RIVER_WATER_LEVEL_M as f32;
    let mut vertices = Vec::with_capacity((segs + 1) * 2);
    let mut indices = Vec::with_capacity(segs * 6);
    let water_col = [0.022_f32, 0.048, 0.095, 1.0];
    for i in 0..=segs {
        let t = i as f64 / segs as f64;
        let wx = -WORLD_HALF_SPAN_M + t * WORLD_SPAN_M;
        let cz = SeoulScaleWorldField::river_center_z(wx);
        let hw = SeoulScaleWorldField::river_half_width(wx) * 1.18;
        vertices.push(PbrVertex::new(
            [wx as f32, y, (cz - hw) as f32],
            [0.0, 1.0, 0.0],
            water_col,
            [wx as f32, (cz - hw) as f32, 0.09, 0.0],
            [0.0; 3],
            1.0,
        ));
        vertices.push(PbrVertex::new(
            [wx as f32, y, (cz + hw) as f32],
            [0.0, 1.0, 0.0],
            water_col,
            [wx as f32, (cz + hw) as f32, 0.09, 0.0],
            [0.0; 3],
            1.0,
        ));
    }
    for i in 0..segs as u32 {
        let i0 = i * 2;
        let i1 = i0 + 1;
        let i2 = i0 + 2;
        let i3 = i0 + 3;
        indices.extend_from_slice(&[i0, i1, i3, i0, i3, i2]);
    }
    MeshData { vertices, indices }
}

/// Tall translucent golden light pillar marking each Site of Grace from kilometers away.
fn build_grace_beacon_mesh() -> MeshData {
    build_cylinder_mesh(
        1.2,
        4.2,
        280.0,
        8,
        [1.0, 0.85, 0.42, 0.52],
        [0.4, 0.0],
        [2.8, 1.9, 0.52],
    )
}

/// Monumental tiered obsidian citadel crowning Crownspire Ridge (`+836 m` peak).
fn build_macro_citadel_mesh() -> MeshData {
    let mut m = MeshData::new();
    let stone = [0.10, 0.11, 0.14, 1.0];
    let trim = [0.58, 0.46, 0.24, 1.0];
    let base = build_box_mesh(Vec3::new(110.0, 62.0, 88.0), stone, 0.78, 0.15, [0.0; 3]);
    m.append_transformed(
        &base,
        Mat4::from_translation(Vec3::new(0.0, 56.0, 0.0)),
        None,
        None,
    );
    let keep = build_box_mesh(Vec3::new(56.0, 118.0, 52.0), stone, 0.72, 0.20, [0.0; 3]);
    m.append_transformed(
        &keep,
        Mat4::from_translation(Vec3::new(0.0, 148.0, 0.0)),
        None,
        None,
    );
    let spire = build_cylinder_mesh(28.0, 4.5, 110.0, 8, stone, [0.65, 0.25], [0.0; 3]);
    m.append_transformed(
        &spire,
        Mat4::from_translation(Vec3::new(0.0, 224.0, 0.0)),
        None,
        None,
    );
    let crown = build_cylinder_mesh(10.0, 14.0, 16.0, 8, trim, [0.35, 0.85], [1.6, 1.1, 0.35]);
    m.append_transformed(
        &crown,
        Mat4::from_translation(Vec3::new(0.0, 265.0, 0.0)),
        None,
        None,
    );
    for (ox, oz) in [(-92.0, -58.0), (92.0, -58.0), (-92.0, 58.0), (92.0, 58.0)] {
        let turret = build_cylinder_mesh(18.0, 13.0, 145.0, 8, stone, [0.78, 0.16], [0.0; 3]);
        m.append_transformed(
            &turret,
            Mat4::from_translation(Vec3::new(ox, 68.0, oz)),
            None,
            None,
        );
    }
    m
}

/// Towering `555 m` gilded needle anchor for Cindersteppe Citadel.
fn build_macro_spire_mesh() -> MeshData {
    let mut m = MeshData::new();
    let obsidian = [0.11, 0.09, 0.09, 1.0];
    let gold = [0.82, 0.58, 0.22, 1.0];
    let podium = build_cylinder_mesh(78.0, 56.0, 86.0, 12, obsidian, [0.75, 0.22], [0.0; 3]);
    m.append_transformed(
        &podium,
        Mat4::from_translation(Vec3::new(0.0, 36.0, 0.0)),
        None,
        None,
    );
    let shaft = build_cylinder_mesh(44.0, 14.0, 360.0, 10, obsidian, [0.58, 0.35], [0.0; 3]);
    m.append_transformed(
        &shaft,
        Mat4::from_translation(Vec3::new(0.0, 248.0, 0.0)),
        None,
        None,
    );
    let tip = build_cylinder_mesh(16.0, 1.5, 145.0, 8, gold, [0.32, 0.88], [1.4, 0.82, 0.24]);
    m.append_transformed(
        &tip,
        Mat4::from_translation(Vec3::new(0.0, 488.0, 0.0)),
        None,
        None,
    );
    m
}

/// Misty belltower silhouette anchored on Sunken Isle and Mire of Weeping Bells.
fn build_macro_belltower_mesh() -> MeshData {
    let mut m = MeshData::new();
    let stone = [0.18, 0.19, 0.21, 1.0];
    let bronze = [0.64, 0.48, 0.24, 1.0];
    let body = build_box_mesh(Vec3::new(28.0, 78.0, 28.0), stone, 0.84, 0.08, [0.0; 3]);
    m.append_transformed(
        &body,
        Mat4::from_translation(Vec3::new(0.0, 72.0, 0.0)),
        None,
        None,
    );
    let belfry = build_cylinder_mesh(24.0, 18.0, 46.0, 8, stone, [0.80, 0.12], [0.0; 3]);
    m.append_transformed(
        &belfry,
        Mat4::from_translation(Vec3::new(0.0, 146.0, 0.0)),
        None,
        None,
    );
    let bell = build_sphere_mesh(9.0, 10, 6, bronze, 0.32, 0.88, [0.95, 0.65, 0.22]);
    m.append_transformed(
        &bell,
        Mat4::from_translation(Vec3::new(0.0, 144.0, 0.0)),
        None,
        None,
    );
    let cap = build_cylinder_mesh(20.0, 2.0, 44.0, 8, stone, [0.76, 0.12], [0.0; 3]);
    m.append_transformed(
        &cap,
        Mat4::from_translation(Vec3::new(0.0, 188.0, 0.0)),
        None,
        None,
    );
    m
}

/// Colossal multi-pier stone viaduct spanning the Ashen Rift River.
fn build_macro_viaduct_mesh() -> MeshData {
    let mut m = MeshData::new();
    let stone = [0.22, 0.21, 0.20, 1.0];
    let deck = build_box_mesh(Vec3::new(22.0, 9.0, 560.0), stone, 0.88, 0.05, [0.0; 3]);
    m.append_transformed(
        &deck,
        Mat4::from_translation(Vec3::new(0.0, 62.0, 0.0)),
        None,
        None,
    );
    for pz in [-420.0_f32, -280.0, -140.0, 0.0, 140.0, 280.0, 420.0] {
        let pier = build_box_mesh(Vec3::new(28.0, 54.0, 22.0), stone, 0.90, 0.04, [0.0; 3]);
        m.append_transformed(
            &pier,
            Mat4::from_translation(Vec3::new(0.0, 16.0, pz)),
            None,
            None,
        );
    }
    m
}

/// Jagged volcanic monolith crowning Duskcrag Caldera and northern watchtowers.
fn build_macro_monolith_mesh() -> MeshData {
    let mut m = MeshData::new();
    let basalt = [0.10, 0.09, 0.11, 1.0];
    let core = build_cylinder_mesh(
        42.0,
        14.0,
        230.0,
        6,
        basalt,
        [0.80, 0.14],
        [0.18, 0.06, 0.04],
    );
    m.append_transformed(
        &core,
        Mat4::from_translation(Vec3::new(0.0, 108.0, 0.0)),
        None,
        None,
    );
    let ember_ring = build_cylinder_mesh(
        22.0,
        20.0,
        8.0,
        8,
        [0.95, 0.42, 0.14, 1.0],
        [0.4, 0.2],
        [2.4, 0.95, 0.22],
    );
    m.append_transformed(
        &ember_ring,
        Mat4::from_translation(Vec3::new(0.0, 198.0, 0.0)),
        None,
        None,
    );
    m
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdlod_terrain_mesh_is_valid_lighter_and_seamless() -> EngineResult<()> {
        let terrain = build_ashen_terrain()?;
        let dense = rebuild_terrain_mesh(&terrain)?;

        for cam in [SPAWN_POS, FOG_GATE_POS, ARENA_CENTER] {
            let lod = build_cdlod_terrain_mesh(&terrain, [f64::from(cam.x), f64::from(cam.z)])?;
            assert!(!lod.vertices.is_empty());
            assert!(!lod.indices.is_empty());
            assert_eq!(lod.indices.len() % 3, 0);
            assert!(
                lod.indices.len() < dense.indices.len(),
                "expected CDLOD mesh ({} idx) to reduce dense terrain ({} idx)",
                lod.indices.len(),
                dense.indices.len()
            );

            for v in &lod.vertices {
                assert!(v.pos.iter().all(|c| c.is_finite()));
                assert!(v.normal.iter().all(|c| c.is_finite()));
                assert!(v.normal[1] > 0.0, "expected +Y normal, got {:?}", v.normal);
            }
            for &idx in &lod.indices {
                assert!((idx as usize) < lod.vertices.len());
            }

            // Confirm adjacent CDLOD patches emit exact matching corner heights on shared edges.
            let patches = terrain.cdlod_patches([f64::from(cam.x), f64::from(cam.z)])?;
            let mut corner_heights = std::collections::BTreeMap::<(i64, i64), f64>::new();
            for patch in &patches {
                let [cx, cz] = patch.cells();
                for uv in [[0, 0], [cx, 0], [0, cz], [cx, cz]] {
                    if let Some(p) = patch.vertex(&terrain, uv) {
                        let key = ((p.x * 1000.0).round() as i64, (p.z * 1000.0).round() as i64);
                        if let Some(prev_y) = corner_heights.insert(key, p.y) {
                            assert!(
                                (prev_y - p.y).abs() <= 1e-6,
                                "CDLOD seam height mismatch at {key:?}: {prev_y} vs {}",
                                p.y
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
