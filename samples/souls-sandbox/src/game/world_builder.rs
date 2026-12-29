//! Procedural world generation ("Ashen Highlands & Pale Gate Cathedral") and
//! articulated dark-fantasy character mesh sets built from `pp_render::mesh::*`.

use core::f32::consts::{PI, TAU};

use pp_base::{EngineResult, Mat4, Quat, Vec3};
use pp_render::{
    FoliageInstanceGpu, GpuMeshId, GpuSceneRenderer, MeshData, SceneDrawItem, build_box_mesh,
    build_cylinder_mesh, build_gothic_pillar_mesh, build_grass_blade_mesh,
    build_heater_shield_mesh, build_ruin_arch_mesh, build_spectral_tree_mesh, build_sphere_mesh,
    build_tapered_blade_mesh, build_terrain_mesh,
};
use pp_world::{FoliageSystem, HeightmapTerrain, ScatterConfig};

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

/// Articulated mesh handle bundle for one humanoid character archetype.
#[derive(Debug, Clone, Copy)]
pub struct CharacterMeshSet {
    pub pelvis: GpuMeshId,
    pub torso: GpuMeshId,
    pub head: GpuMeshId,
    pub upper_arm: GpuMeshId,
    pub forearm: GpuMeshId,
    pub thigh: GpuMeshId,
    pub shin: GpuMeshId,
    pub weapon: GpuMeshId,
    pub shield: Option<GpuMeshId>,
    pub cape_segment: GpuMeshId,
}

/// Static prop transform placement record.
#[derive(Debug, Clone, Copy)]
pub struct BrazierAnchor {
    pub position: Vec3,
    pub radius: f32,
    pub intensity: f32,
    pub phase: f32,
}

/// Solid pillar obstacle for simple XZ circle collision so fighters stay inside ruins.
#[derive(Debug, Clone, Copy)]
pub struct PillarObstacle {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
}

/// Uploaded GPU mesh handles and static layout data for the entire playable scene.
pub struct AshenWorldAssets {
    pub terrain_mesh: GpuMeshId,
    pub grass_mesh: GpuMeshId,
    pub fog_gate_mesh: GpuMeshId,
    pub fog_gate_model: Mat4,
    pub grace_flame_mesh: GpuMeshId,
    pub grace_flame_pos: Vec3,
    pub bloodstain_mesh: GpuMeshId,
    pub slash_arc_mesh: GpuMeshId,
    pub shockwave_ring_mesh: GpuMeshId,
    pub static_draws: Vec<SceneDrawItem>,
    pub braziers: Vec<BrazierAnchor>,
    pub obstacles: Vec<PillarObstacle>,
    pub player_meshes: CharacterMeshSet,
    pub sentinel_meshes: CharacterMeshSet,
    pub boss_meshes: CharacterMeshSet,
    pub grass_count: usize,
    pub foliage_system: FoliageSystem,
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
    let fog_gate_mesh = renderer.upload_mesh(&build_fog_gate_mesh(9.4, 11.4))?;
    let bloodstain_mesh = renderer.upload_mesh(&build_bloodstain_mesh())?;
    let slash_arc_mesh = renderer.upload_mesh(&build_slash_arc_mesh())?;
    let shockwave_ring_mesh = renderer.upload_mesh(&build_shockwave_ring_mesh())?;
    let grass_mesh = renderer.upload_mesh(&build_grass_blade_mesh())?;
    let cliff_rock = renderer.upload_mesh(&build_rock_cluster_mesh())?;

    let mut static_draws = Vec::new();
    let mut braziers = Vec::new();
    let mut obstacles = Vec::new();

    let h_at = |x: f32, z: f32| terrain.height_at(x, z);

    // Cathedral stone medallion floor at (0, -24).
    static_draws.push(SceneDrawItem::new(
        arena_floor,
        Mat4::from_translation(Vec3::new(ARENA_CENTER.x, 0.03, ARENA_CENTER.z)),
    ));

    // Colossal Golden World Tree towering on the northern cliff!
    let tree_y = h_at(WORLD_TREE_POS.x, WORLD_TREE_POS.z) - 2.2;
    static_draws.push(SceneDrawItem::new(
        world_tree,
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(0.45),
            Vec3::new(WORLD_TREE_POS.x, tree_y, WORLD_TREE_POS.z),
        ),
    ));

    // Site of Grace pedestal near spawn.
    let grace_y = h_at(GRACE_POS.x, GRACE_POS.z);
    static_draws.push(SceneDrawItem::new(
        grace_pedestal,
        Mat4::from_translation(Vec3::new(GRACE_POS.x, grace_y, GRACE_POS.z)),
    ));
    let grace_flame_pos = Vec3::new(GRACE_POS.x, grace_y + 0.92, GRACE_POS.z);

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
        static_draws.push(SceneDrawItem::new(
            slab,
            Mat4::from_scale_rotation_translation(
                Vec3::new(jitter_scale, 1.0, 0.95),
                rot,
                Vec3::new(x, y - 0.02, z),
            ),
        ));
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
        static_draws.push(SceneDrawItem::new(
            mesh_id,
            Mat4::from_rotation_translation(Quat::from_rotation_y(ayaw), Vec3::new(ax, ay, az)),
        ));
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
    static_draws.push(SceneDrawItem::new(
        arch_grand,
        Mat4::from_translation(Vec3::new(FOG_GATE_POS.x, portal_y, FOG_GATE_POS.z)),
    ));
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
        static_draws.push(SceneDrawItem::new(
            if broken { pillar_broken } else { pillar_tall },
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(px * 0.3 + pz * 0.1),
                Vec3::new(px, py, pz),
            ),
        ));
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
        static_draws.push(SceneDrawItem::new(
            monolith,
            Mat4::from_scale_rotation_translation(
                Vec3::splat(scale),
                Quat::from_rotation_y(yaw),
                Vec3::new(mx, my, mz),
            ),
        ));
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
        static_draws.push(SceneDrawItem::new(
            cliff_rock,
            Mat4::from_scale_rotation_translation(
                Vec3::splat(scale),
                Quat::from_rotation_y(yaw),
                Vec3::new(rx, ry, rz),
            ),
        ));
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
        static_draws.push(SceneDrawItem::new(
            if broken {
                pillar_cath_broken
            } else {
                pillar_cathedral
            },
            Mat4::from_rotation_translation(Quat::from_rotation_y(-angle), Vec3::new(cx, cy, cz)),
        ));
        obstacles.push(PillarObstacle {
            x: cx,
            z: cz,
            radius: 1.05,
        });
    }
    // Colossal broken gothic cathedral apse arch directly north of the arena!
    let north_y = h_at(0.0, ARENA_CENTER.z - ring_r + 0.6) - 0.85;
    static_draws.push(SceneDrawItem::new(
        arch_cathedral,
        Mat4::from_translation(Vec3::new(0.0, north_y, ARENA_CENTER.z - ring_r + 0.6)),
    ));
    // Flanking rib arches east and west of the arena.
    let east_y = h_at(ring_r - 0.8, ARENA_CENTER.z) - 0.85;
    static_draws.push(SceneDrawItem::new(
        arch_cathedral,
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(PI * 0.5),
            Vec3::new(ring_r - 0.8, east_y, ARENA_CENTER.z),
        ),
    ));
    let west_y = h_at(-ring_r + 0.8, ARENA_CENTER.z) - 0.85;
    static_draws.push(SceneDrawItem::new(
        arch_cathedral,
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(PI * 0.5),
            Vec3::new(-ring_r + 0.8, west_y, ARENA_CENTER.z),
        ),
    ));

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
        static_draws.push(SceneDrawItem::new(
            brazier_stand,
            Mat4::from_translation(Vec3::new(bx, by, bz)),
        ));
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

    // Upload articulated character meshes.
    let player_meshes = upload_player_knight_meshes(renderer)?;
    let sentinel_meshes = upload_sentinel_meshes(renderer)?;
    let boss_meshes = upload_boss_warden_meshes(renderer)?;

    Ok(AshenWorldAssets {
        terrain_mesh,
        grass_mesh,
        fog_gate_mesh,
        fog_gate_model,
        grace_flame_mesh,
        grace_flame_pos,
        bloodstain_mesh,
        slash_arc_mesh,
        shockwave_ring_mesh,
        static_draws,
        braziers,
        obstacles,
        player_meshes,
        sentinel_meshes,
        boss_meshes,
        grass_count,
        foliage_system,
    })
}

fn upload_player_knight_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let steel = [0.64, 0.67, 0.72, 1.0];
    let dark_steel = [0.28, 0.30, 0.34, 1.0];
    let gold = [0.88, 0.68, 0.28, 1.0];
    let crimson = [0.46, 0.09, 0.09, 1.0];
    let leather = [0.16, 0.10, 0.07, 1.0];

    let mut pelvis = build_box_mesh(
        Vec3::new(0.16, 0.09, 0.12),
        dark_steel,
        0.45,
        0.80,
        [0.0; 3],
    );
    let waist_trim = build_box_mesh(Vec3::new(0.175, 0.028, 0.135), gold, 0.28, 0.92, [0.0; 3]);
    pelvis.append_transformed(
        &waist_trim,
        Mat4::from_translation(Vec3::new(0.0, 0.05, 0.0)),
        None,
        None,
    );
    let tasset = build_box_mesh(Vec3::new(0.15, 0.13, 0.03), crimson, 0.72, 0.08, [0.0; 3]);
    pelvis.append_transformed(
        &tasset,
        Mat4::from_translation(Vec3::new(0.0, -0.09, -0.11)),
        None,
        None,
    );

    let mut torso = build_box_mesh(Vec3::new(0.205, 0.23, 0.145), steel, 0.30, 0.92, [0.0; 3]);
    let cuirass_ridge = build_box_mesh(Vec3::new(0.11, 0.20, 0.032), steel, 0.26, 0.94, [0.0; 3]);
    torso.append_transformed(
        &cuirass_ridge,
        Mat4::from_translation(Vec3::new(0.0, 0.02, -0.145)),
        None,
        None,
    );
    let back_plate = build_box_mesh(
        Vec3::new(0.170, 0.20, 0.018),
        dark_steel,
        0.34,
        0.88,
        [0.0; 3],
    );
    torso.append_transformed(
        &back_plate,
        Mat4::from_translation(Vec3::new(0.0, 0.02, 0.128)),
        None,
        None,
    );
    let chest_trim = build_box_mesh(Vec3::new(0.215, 0.036, 0.155), gold, 0.24, 0.95, [0.0; 3]);
    torso.append_transformed(
        &chest_trim,
        Mat4::from_translation(Vec3::new(0.0, 0.18, 0.0)),
        None,
        None,
    );
    let collar = build_cylinder_mesh(0.125, 0.15, 0.09, 10, dark_steel, [0.36, 0.88], [0.0; 3]);
    torso.append_transformed(
        &collar,
        Mat4::from_translation(Vec3::new(0.0, 0.26, 0.0)),
        None,
        None,
    );
    // Grounded layered pauldrons tucked snugly onto the shoulders.
    let pauldron = build_sphere_mesh(0.135, 8, 12, steel, 0.26, 0.94, [0.0; 3]);
    let pauldron_rim = build_cylinder_mesh(0.14, 0.12, 0.04, 10, gold, [0.22, 0.96], [0.0; 3]);
    for side in [-1.0_f32, 1.0_f32] {
        torso.append_transformed(
            &pauldron,
            Mat4::from_scale_rotation_translation(
                Vec3::new(1.18, 0.84, 1.06),
                Quat::from_rotation_z(-side * 0.22),
                Vec3::new(side * 0.21, 0.20, 0.0),
            ),
            None,
            None,
        );
        torso.append_transformed(
            &pauldron_rim,
            Mat4::from_rotation_translation(
                Quat::from_rotation_z(-side * 0.35),
                Vec3::new(side * 0.23, 0.14, 0.0),
            ),
            None,
            None,
        );
    }
    // Center torso box so proximal origin sits at waist.
    let mut torso_shifted = MeshData::new();
    torso_shifted.append_transformed(
        &torso,
        Mat4::from_translation(Vec3::new(0.0, 0.22, 0.0)),
        None,
        None,
    );

    // Visored knight greathelm with golden crest.
    let mut head = build_cylinder_mesh(0.115, 0.105, 0.24, 12, steel, [0.24, 0.95], [0.0; 3]);
    let dome = build_sphere_mesh(0.108, 7, 12, steel, 0.24, 0.95, [0.0; 3]);
    head.append_transformed(
        &dome,
        Mat4::from_translation(Vec3::new(0.0, 0.10, 0.0)),
        None,
        None,
    );
    let visor = build_box_mesh(
        Vec3::new(0.092, 0.020, 0.045),
        [0.04, 0.04, 0.05, 1.0],
        0.55,
        0.2,
        [0.0; 3],
    );
    head.append_transformed(
        &visor,
        Mat4::from_translation(Vec3::new(0.0, 0.03, -0.105)),
        None,
        None,
    );
    let crest = build_box_mesh(Vec3::new(0.018, 0.085, 0.15), gold, 0.24, 0.95, [0.0; 3]);
    head.append_transformed(
        &crest,
        Mat4::from_translation(Vec3::new(0.0, 0.20, 0.01)),
        None,
        None,
    );
    let mut head_shifted = MeshData::new();
    head_shifted.append_transformed(
        &head,
        Mat4::from_translation(Vec3::new(0.0, 0.12, 0.0)),
        None,
        None,
    );

    let upper_arm = build_limb_segment(0.084, 0.072, 0.30, dark_steel, [0.38, 0.85]);
    let mut forearm = build_limb_segment(0.072, 0.058, 0.28, steel, [0.28, 0.92]);
    let gauntlet = build_box_mesh(
        Vec3::new(0.056, 0.055, 0.062),
        dark_steel,
        0.34,
        0.90,
        [0.0; 3],
    );
    forearm.append_transformed(
        &gauntlet,
        Mat4::from_translation(Vec3::new(0.0, -0.26, 0.0)),
        None,
        None,
    );
    let thigh = build_limb_segment(0.108, 0.088, 0.45, leather, [0.64, 0.22]);
    let mut shin = build_limb_segment(0.090, 0.070, 0.45, steel, [0.28, 0.92]);
    let knee_guard = build_sphere_mesh(0.082, 6, 9, gold, 0.26, 0.94, [0.0; 3]);
    shin.append_transformed(
        &knee_guard,
        Mat4::from_scale_rotation_translation(
            Vec3::new(0.95, 1.0, 0.72),
            Quat::IDENTITY,
            Vec3::new(0.0, -0.02, -0.058),
        ),
        None,
        None,
    );
    let boot = build_box_mesh(
        Vec3::new(0.070, 0.048, 0.13),
        dark_steel,
        0.40,
        0.86,
        [0.0; 3],
    );
    shin.append_transformed(
        &boot,
        Mat4::from_translation(Vec3::new(0.0, -0.43, -0.05)),
        None,
        None,
    );

    let weapon = build_tapered_blade_mesh(1.12, 0.095, 0.032, [0.80, 0.83, 0.88, 1.0], [0.0; 3]);
    let shield = build_heater_shield_mesh(0.58, 0.80, 0.075, [0.38, 0.08, 0.09, 1.0], gold);
    let cape_segment = build_box_mesh(
        Vec3::new(0.24, 0.165, 0.015),
        [0.32, 0.055, 0.062, 1.0],
        0.92,
        0.02,
        [0.0; 3],
    );

    Ok(CharacterMeshSet {
        pelvis: renderer.upload_mesh(&pelvis)?,
        torso: renderer.upload_mesh(&torso_shifted)?,
        head: renderer.upload_mesh(&head_shifted)?,
        upper_arm: renderer.upload_mesh(&upper_arm)?,
        forearm: renderer.upload_mesh(&forearm)?,
        thigh: renderer.upload_mesh(&thigh)?,
        shin: renderer.upload_mesh(&shin)?,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: Some(renderer.upload_mesh(&shield)?),
        cape_segment: renderer.upload_mesh(&cape_segment)?,
    })
}

fn upload_sentinel_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let bronze = [0.46, 0.34, 0.22, 1.0];
    let rust = [0.22, 0.17, 0.14, 1.0];
    let tabard = [0.34, 0.28, 0.18, 1.0];

    let mut pelvis = build_box_mesh(Vec3::new(0.15, 0.085, 0.11), rust, 0.62, 0.72, [0.0; 3]);
    let skirt = build_box_mesh(Vec3::new(0.14, 0.18, 0.03), tabard, 0.88, 0.04, [0.0; 3]);
    pelvis.append_transformed(
        &skirt,
        Mat4::from_translation(Vec3::new(0.0, -0.14, -0.10)),
        None,
        None,
    );

    let mut torso = build_box_mesh(Vec3::new(0.175, 0.21, 0.13), bronze, 0.54, 0.78, [0.0; 3]);
    let pauldron = build_sphere_mesh(0.115, 6, 9, rust, 0.58, 0.76, [0.0; 3]);
    torso.append_transformed(
        &pauldron,
        Mat4::from_scale_rotation_translation(
            Vec3::new(1.15, 0.78, 0.95),
            Quat::IDENTITY,
            Vec3::new(-0.22, 0.40, 0.0),
        ),
        None,
        None,
    );
    torso.append_transformed(
        &pauldron,
        Mat4::from_scale_rotation_translation(
            Vec3::new(1.15, 0.78, 0.95),
            Quat::IDENTITY,
            Vec3::new(0.22, 0.40, 0.0),
        ),
        None,
        None,
    );
    let mut torso_shifted = MeshData::new();
    torso_shifted.append_transformed(
        &torso,
        Mat4::from_translation(Vec3::new(0.0, 0.22, 0.0)),
        None,
        None,
    );

    let mut head = build_cylinder_mesh(0.105, 0.088, 0.24, 10, bronze, [0.50, 0.80], [0.0; 3]);
    let eyes = build_box_mesh(
        Vec3::new(0.068, 0.018, 0.02),
        [1.0, 0.65, 0.22, 1.0],
        0.3,
        0.0,
        [2.4, 1.1, 0.2],
    );
    head.append_transformed(
        &eyes,
        Mat4::from_translation(Vec3::new(0.0, 0.03, -0.098)),
        None,
        None,
    );
    let mut head_shifted = MeshData::new();
    head_shifted.append_transformed(
        &head,
        Mat4::from_translation(Vec3::new(0.0, 0.12, 0.0)),
        None,
        None,
    );

    let upper_arm = build_limb_segment(0.074, 0.064, 0.30, rust, [0.64, 0.72]);
    let forearm = build_limb_segment(0.064, 0.054, 0.28, bronze, [0.52, 0.78]);
    let thigh = build_limb_segment(0.094, 0.078, 0.45, rust, [0.72, 0.42]);
    let shin = build_limb_segment(0.078, 0.062, 0.45, bronze, [0.56, 0.76]);

    // Halberd polearm.
    let mut weapon = build_cylinder_mesh(
        0.024,
        0.020,
        2.05,
        8,
        [0.20, 0.14, 0.09, 1.0],
        [0.82, 0.10],
        [0.0; 3],
    );
    let spear = build_tapered_blade_mesh(0.68, 0.085, 0.026, [0.62, 0.60, 0.58, 1.0], [0.0; 3]);
    let mut polearm = MeshData::new();
    polearm.append_transformed(
        &weapon,
        Mat4::from_translation(Vec3::new(0.0, 0.75, 0.0)),
        None,
        None,
    );
    polearm.append_transformed(
        &spear,
        Mat4::from_translation(Vec3::new(0.0, 1.65, 0.0)),
        None,
        None,
    );
    weapon = polearm;

    let cape_segment = build_box_mesh(Vec3::new(0.20, 0.14, 0.015), tabard, 0.90, 0.02, [0.0; 3]);

    Ok(CharacterMeshSet {
        pelvis: renderer.upload_mesh(&pelvis)?,
        torso: renderer.upload_mesh(&torso_shifted)?,
        head: renderer.upload_mesh(&head_shifted)?,
        upper_arm: renderer.upload_mesh(&upper_arm)?,
        forearm: renderer.upload_mesh(&forearm)?,
        thigh: renderer.upload_mesh(&thigh)?,
        shin: renderer.upload_mesh(&shin)?,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: None,
        cape_segment: renderer.upload_mesh(&cape_segment)?,
    })
}

fn upload_boss_warden_meshes(renderer: &mut GpuSceneRenderer) -> EngineResult<CharacterMeshSet> {
    let obsidian = [0.24, 0.25, 0.29, 1.0];
    let gunmetal = [0.36, 0.37, 0.42, 1.0];
    let gold = [0.95, 0.74, 0.30, 1.0];
    let ember_glow = [3.6, 1.5, 0.28];

    let mut pelvis = build_box_mesh(Vec3::new(0.18, 0.10, 0.14), obsidian, 0.32, 0.92, [0.0; 3]);
    let belt = build_box_mesh(Vec3::new(0.195, 0.032, 0.155), gold, 0.24, 0.96, [0.0; 3]);
    pelvis.append_transformed(
        &belt,
        Mat4::from_translation(Vec3::new(0.0, 0.06, 0.0)),
        None,
        None,
    );
    let greave_tasset =
        build_box_mesh(Vec3::new(0.19, 0.22, 0.035), obsidian, 0.36, 0.88, [0.0; 3]);
    pelvis.append_transformed(
        &greave_tasset,
        Mat4::from_translation(Vec3::new(0.0, -0.14, -0.13)),
        None,
        None,
    );
    let gold_sigil = build_box_mesh(
        Vec3::new(0.05, 0.16, 0.042),
        gold,
        0.22,
        0.96,
        [0.35, 0.20, 0.04],
    );
    pelvis.append_transformed(
        &gold_sigil,
        Mat4::from_translation(Vec3::new(0.0, -0.13, -0.13)),
        None,
        None,
    );

    let mut torso = build_box_mesh(Vec3::new(0.255, 0.27, 0.18), obsidian, 0.30, 0.92, [0.0; 3]);
    let chest_plate = build_box_mesh(Vec3::new(0.16, 0.22, 0.045), gunmetal, 0.26, 0.94, [0.0; 3]);
    torso.append_transformed(
        &chest_plate,
        Mat4::from_translation(Vec3::new(0.0, 0.02, -0.17)),
        None,
        None,
    );
    let gorget = build_cylinder_mesh(0.15, 0.185, 0.10, 12, gunmetal, [0.28, 0.92], [0.0; 3]);
    torso.append_transformed(
        &gorget,
        Mat4::from_translation(Vec3::new(0.0, 0.28, 0.0)),
        None,
        None,
    );
    // Ornate golden rib filigree across the breastplate.
    for i in 0..3 {
        let ry = -0.06 + i as f32 * 0.10;
        let rib = build_box_mesh(
            Vec3::new(0.235 - i as f32 * 0.015, 0.020, 0.195),
            gold,
            0.22,
            0.96,
            [0.20, 0.10, 0.02],
        );
        torso.append_transformed(
            &rib,
            Mat4::from_translation(Vec3::new(0.0, ry, 0.0)),
            None,
            None,
        );
    }
    // Imposing layered flared pauldrons anchored tightly into the cuirass.
    let pauldron_big = build_sphere_mesh(0.19, 8, 12, obsidian, 0.26, 0.95, [0.0; 3]);
    let pauldron_trim = build_sphere_mesh(0.155, 7, 10, gold, 0.22, 0.96, [0.0; 3]);
    for side in [-1.0_f32, 1.0_f32] {
        torso.append_transformed(
            &pauldron_big,
            Mat4::from_scale_rotation_translation(
                Vec3::new(1.30, 0.80, 1.16),
                Quat::from_rotation_z(-side * 0.24),
                Vec3::new(side * 0.27, 0.21, 0.0),
            ),
            None,
            None,
        );
        torso.append_transformed(
            &pauldron_trim,
            Mat4::from_scale_rotation_translation(
                Vec3::new(1.22, 0.56, 1.06),
                Quat::from_rotation_z(-side * 0.34),
                Vec3::new(side * 0.31, 0.24, 0.0),
            ),
            None,
            None,
        );
    }
    let mut torso_shifted = MeshData::new();
    torso_shifted.append_transformed(
        &torso,
        Mat4::from_translation(Vec3::new(0.0, 0.22, 0.0)),
        None,
        None,
    );

    // Tall horned iron crown helm with recessed dark visor & twin glowing amber/crimson slit eyes!
    let mut head = build_cylinder_mesh(0.132, 0.108, 0.30, 12, obsidian, [0.24, 0.95], [0.0; 3]);
    let crown_band = build_cylinder_mesh(0.125, 0.128, 0.052, 12, gold, [0.20, 0.96], [0.0; 3]);
    head.append_transformed(
        &crown_band,
        Mat4::from_translation(Vec3::new(0.0, 0.125, 0.0)),
        None,
        None,
    );
    let visor_slot = build_box_mesh(
        Vec3::new(0.102, 0.032, 0.032),
        [0.03, 0.02, 0.025, 1.0],
        0.72,
        0.15,
        [0.0; 3],
    );
    head.append_transformed(
        &visor_slot,
        Mat4::from_translation(Vec3::new(0.0, 0.038, -0.108)),
        None,
        None,
    );
    for side in [-1.0_f32, 1.0_f32] {
        let eye_slit = build_box_mesh(
            Vec3::new(0.032, 0.011, 0.018),
            [1.0, 0.42, 0.16, 1.0],
            0.15,
            0.0,
            [5.2, 1.35, 0.25],
        );
        head.append_transformed(
            &eye_slit,
            Mat4::from_translation(Vec3::new(side * 0.044, 0.040, -0.124)),
            None,
            None,
        );
    }
    let _ = ember_glow;
    // Swept jagged iron horns/spires forming an unmistakable silhouette!
    for side in [-1.0_f32, 1.0_f32] {
        let horn = build_cylinder_mesh(0.036, 0.004, 0.34, 7, gunmetal, [0.26, 0.92], [0.0; 3]);
        head.append_transformed(
            &horn,
            Mat4::from_rotation_translation(
                Quat::from_rotation_z(-side * 0.42) * Quat::from_rotation_x(-0.22),
                Vec3::new(side * 0.135, 0.23, 0.01),
            ),
            None,
            None,
        );
    }
    let center_spike = build_cylinder_mesh(
        0.028,
        0.004,
        0.38,
        6,
        gold,
        [0.22, 0.95],
        [0.25, 0.14, 0.02],
    );
    head.append_transformed(
        &center_spike,
        Mat4::from_translation(Vec3::new(0.0, 0.28, -0.02)),
        None,
        None,
    );
    let mut head_shifted = MeshData::new();
    head_shifted.append_transformed(
        &head,
        Mat4::from_translation(Vec3::new(0.0, 0.14, 0.0)),
        None,
        None,
    );

    let upper_arm = build_limb_segment(0.106, 0.088, 0.30, gunmetal, [0.34, 0.90]);
    let mut forearm = build_limb_segment(0.090, 0.070, 0.28, obsidian, [0.26, 0.94]);
    let boss_gauntlet = build_box_mesh(Vec3::new(0.068, 0.066, 0.074), gold, 0.24, 0.95, [0.0; 3]);
    forearm.append_transformed(
        &boss_gauntlet,
        Mat4::from_translation(Vec3::new(0.0, -0.26, 0.0)),
        None,
        None,
    );
    let thigh = build_limb_segment(0.132, 0.106, 0.45, gunmetal, [0.36, 0.88]);
    let mut shin = build_limb_segment(0.108, 0.084, 0.45, obsidian, [0.26, 0.94]);
    let boss_knee = build_sphere_mesh(0.10, 7, 10, gold, 0.22, 0.96, [0.0; 3]);
    shin.append_transformed(
        &boss_knee,
        Mat4::from_scale_rotation_translation(
            Vec3::new(0.95, 1.0, 0.76),
            Quat::IDENTITY,
            Vec3::new(0.0, -0.02, -0.068),
        ),
        None,
        None,
    );
    let boot = build_box_mesh(
        Vec3::new(0.092, 0.060, 0.155),
        obsidian,
        0.28,
        0.94,
        [0.0; 3],
    );
    shin.append_transformed(
        &boot,
        Mat4::from_translation(Vec3::new(0.0, -0.43, -0.055)),
        None,
        None,
    );

    // Colossal blackened greatsword (glows golden-amber via emissive override in windup / Phase 2!).
    let weapon = build_tapered_blade_mesh(
        1.92,
        0.165,
        0.052,
        [0.32, 0.30, 0.33, 1.0],
        [0.14, 0.06, 0.01],
    );
    let cape_segment = build_box_mesh(
        Vec3::new(0.28, 0.175, 0.016),
        [0.24, 0.052, 0.058, 1.0],
        0.92,
        0.03,
        [0.0; 3],
    );

    Ok(CharacterMeshSet {
        pelvis: renderer.upload_mesh(&pelvis)?,
        torso: renderer.upload_mesh(&torso_shifted)?,
        head: renderer.upload_mesh(&head_shifted)?,
        upper_arm: renderer.upload_mesh(&upper_arm)?,
        forearm: renderer.upload_mesh(&forearm)?,
        thigh: renderer.upload_mesh(&thigh)?,
        shin: renderer.upload_mesh(&shin)?,
        weapon: renderer.upload_mesh(&weapon)?,
        shield: None,
        cape_segment: renderer.upload_mesh(&cape_segment)?,
    })
}

fn build_limb_segment(
    radius_top: f32,
    radius_bottom: f32,
    length: f32,
    color: [f32; 4],
    rough_metal: [f32; 2],
) -> MeshData {
    let seg = build_cylinder_mesh(
        radius_bottom,
        radius_top,
        length,
        10,
        color,
        rough_metal,
        [0.0; 3],
    );
    let joint = build_sphere_mesh(
        radius_top * 0.96,
        6,
        8,
        color,
        rough_metal[0],
        rough_metal[1],
        [0.0; 3],
    );
    let mut out = MeshData::new();
    out.append_transformed(
        &seg,
        Mat4::from_translation(Vec3::new(0.0, -length * 0.5, 0.0)),
        None,
        None,
    );
    out.append_transformed(&joint, Mat4::IDENTITY, None, None);
    out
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
        0.030,
        40,
        [0.155, 0.150, 0.155, 1.0],
        [0.92, 0.02],
    );
    push_flat_ring(
        &mut m,
        radius * 0.28,
        radius * 0.56,
        0.030,
        36,
        [0.215, 0.205, 0.195, 1.0],
        [0.88, 0.03],
    );
    // Muted antique-bronze inlaid medallion rings.
    push_flat_ring(
        &mut m,
        radius * 0.585,
        radius * 0.618,
        0.035,
        48,
        [0.48, 0.36, 0.18, 1.0],
        [0.54, 0.68],
    );
    push_flat_ring(
        &mut m,
        radius * 0.248,
        radius * 0.278,
        0.035,
        40,
        [0.52, 0.39, 0.20, 1.0],
        [0.52, 0.72],
    );
    push_flat_ring(
        &mut m,
        radius * 0.865,
        radius * 0.892,
        0.034,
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
                Vec3::new(a.sin() * mid_r, 0.036, a.cos() * mid_r),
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

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
