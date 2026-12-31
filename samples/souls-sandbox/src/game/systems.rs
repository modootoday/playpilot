//! M13 gameplay & engine integration systems:
//! - `DemoPhysics`: `RapierPhysicsBackend` on native (`native-demo`) with `BuiltinPhysicsWorld` fallback.
//! - `WorldNav`: 3-zone `pp-nav::NavMesh3D` + `NavCrowd` steering with pillar cutouts.
//! - `WeaponKind`: 3 swappable weapons with unique meshes, `EquipLoadTier`, ribbon colors, and FP skills.
//! - `EditableProp` / `SceneEditorState`: live `F1` 3D ray-picking, `UndoRedoStack`, and `SceneBlueprint` JSON.

use core::f32::consts::PI;

use pp_base::{DQuat, DVec3, EngineResult, Mat4, Quat, Vec3, WorldTransform};
use pp_editor::{
    DEFAULT_HISTORY_CAPACITY, EntityId, SceneBlueprint, SceneEntityEntry, TransformCommand,
    UndoRedoStack, World, ray_aabb_intersect, screen_to_world_ray,
};
use pp_nav::{
    AgentHandle, NavAgentParams, NavBackend, NavBuildConfig, NavCrowd, NavMesh3D,
    build_navmesh_from_triangles,
};
use pp_physics::{
    BodyHandle, BodyKind, BuiltinPhysicsWorld, CharacterHandle, CharacterMoveDesc,
    CharacterMoveResult, ColliderHandle, ColliderShapeDesc, HeightfieldDesc, PhysicsBackend,
    PhysicsBodyDesc, SweepHit, SweptWeaponQuery,
};
use pp_render::GpuMeshId;
use pp_world::HeightmapTerrain;

use crate::combat::{AttackMoveDef, EquipLoadTier};
use crate::game::world_builder::{ARENA_CENTER, ARENA_RADIUS, PillarObstacle};

// ---------------------------------------------------------------------------
// 1. Swappable Physics Wrapper (`Rapier3D` on native, `Builtin` fallback)
// ---------------------------------------------------------------------------

/// Platform-selected physics engine wrapper: real `RapierPhysicsBackend` on
/// native `native-demo`, deterministic `BuiltinPhysicsWorld` fallback on `web-demo`.
pub enum DemoPhysics {
    /// Native Apache-2.0 Rapier3D physics backend.
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
    Rapier(Box<pp_physics::RapierPhysicsBackend>),
    /// Pure Rust deterministic fallback backend for WASM / non-Rapier builds.
    Builtin(Box<BuiltinPhysicsWorld>),
}

impl DemoPhysics {
    /// Instantiates the best available physics backend for the current target/features.
    pub fn new_for_platform() -> Self {
        #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
        {
            Self::Rapier(Box::new(pp_physics::RapierPhysicsBackend::new()))
        }
        #[cfg(not(all(not(target_arch = "wasm32"), feature = "native-demo")))]
        {
            Self::Builtin(Box::new(BuiltinPhysicsWorld::new()))
        }
    }

    /// Instantiates the pure-Rust `BuiltinPhysicsWorld` backend (used by tests to mirror WASM).
    #[cfg(test)]
    pub fn new_builtin() -> Self {
        Self::Builtin(Box::new(BuiltinPhysicsWorld::new()))
    }

    /// Short human-readable backend label for Studio telemetry.
    pub fn backend_label(&self) -> &'static str {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Rapier(_) => "Rapier3D",
            Self::Builtin(_) => "Builtin",
        }
    }

    /// Borrows the underlying trait object for read-only queries.
    #[inline]
    pub fn as_backend(&self) -> &dyn PhysicsBackend {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Rapier(b) => b.as_ref(),
            Self::Builtin(b) => b.as_ref(),
        }
    }

    /// Borrows the underlying trait object for mutating simulation calls.
    #[inline]
    pub fn as_backend_mut(&mut self) -> &mut dyn PhysicsBackend {
        match self {
            #[cfg(all(not(target_arch = "wasm32"), feature = "native-demo"))]
            Self::Rapier(b) => b.as_mut(),
            Self::Builtin(b) => b.as_mut(),
        }
    }

    /// Advances physics simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32) -> EngineResult<u32> {
        self.as_backend_mut().step(dt)
    }

    /// Creates a rigid body and attached primary collider.
    pub fn create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<BodyHandle> {
        self.as_backend_mut().create_body(desc)
    }

    /// Destroys a previously created rigid body.
    pub fn destroy_body(&mut self, handle: BodyHandle) -> EngineResult<()> {
        self.as_backend_mut().destroy_body(handle)
    }

    /// Moves a kinematic body target pose.
    pub fn set_kinematic_target(
        &mut self,
        handle: BodyHandle,
        position: DVec3,
        rotation: Quat,
    ) -> EngineResult<()> {
        self.as_backend_mut()
            .set_kinematic_target(handle, position, rotation)
    }

    /// Registers a kinematic character controller.
    pub fn create_character(
        &mut self,
        position: DVec3,
        half_height: f32,
        radius: f32,
    ) -> EngineResult<CharacterHandle> {
        self.as_backend_mut()
            .create_character(position, half_height, radius)
    }

    /// Moves a kinematic character controller against static colliders.
    pub fn move_character(
        &mut self,
        handle: CharacterHandle,
        desc: &CharacterMoveDesc,
    ) -> EngineResult<CharacterMoveResult> {
        self.as_backend_mut().move_character(handle, desc)
    }

    /// Teleports a live kinematic character controller to `position`.
    pub fn set_character_position(
        &mut self,
        handle: CharacterHandle,
        position: DVec3,
    ) -> EngineResult<()> {
        self.as_backend_mut()
            .set_character_position(handle, position)
    }

    /// Removes a previously registered heightfield collider.
    pub fn remove_heightfield(&mut self, handle: ColliderHandle) -> EngineResult<()> {
        self.as_backend_mut().remove_heightfield(handle)
    }

    /// Registers an arbitrary local streaming heightfield patch centered at `origin`.
    pub fn add_local_heightfield(
        &mut self,
        origin: DVec3,
        rows: u32,
        cols: u32,
        cell_size: f32,
        heights: &[f32],
    ) -> EngineResult<ColliderHandle> {
        let desc = HeightfieldDesc::new(origin, rows, cols, cell_size, cell_size);
        self.as_backend_mut().add_heightfield(&desc, heights)
    }

    /// Executes an anti-tunneling sub-stepped melee blade sweep.
    pub fn sweep_weapon(
        &self,
        query: &mut SweptWeaponQuery,
        prev_base: DVec3,
        prev_tip: DVec3,
        curr_base: DVec3,
        curr_tip: DVec3,
        ignore_body: Option<BodyHandle>,
    ) -> EngineResult<Vec<SweepHit>> {
        query.sweep_blade_arc(
            self.as_backend(),
            prev_base,
            prev_tip,
            curr_base,
            curr_tip,
            ignore_body,
        )
    }

    /// Adds a static oriented box collider (bridge parapets, walls, sealed Fog Gate).
    pub fn add_static_box(
        &mut self,
        center: Vec3,
        half_extents: Vec3,
        yaw: f32,
    ) -> EngineResult<BodyHandle> {
        let mut desc = PhysicsBodyDesc::new(
            BodyKind::Static,
            center.as_dvec3(),
            ColliderShapeDesc::cuboid(Vec3::new(
                half_extents.x.max(0.05),
                half_extents.y.max(0.05),
                half_extents.z.max(0.05),
            )),
        );
        let q = Quat::from_rotation_y(yaw).normalize();
        desc.rotation = [q.x, q.y, q.z, q.w];
        self.create_body(&desc)
    }

    /// Adds a static vertical cylinder approximation (capsule collider) for pillars and piers.
    pub fn add_static_cylinder(
        &mut self,
        base: Vec3,
        radius: f32,
        height: f32,
    ) -> EngineResult<BodyHandle> {
        let r = radius.max(0.05);
        let hh = (height * 0.5 - r).max(0.05);
        let center = base + Vec3::new(0.0, hh + r, 0.0);
        let desc = PhysicsBodyDesc::new(
            BodyKind::Static,
            center.as_dvec3(),
            ColliderShapeDesc::capsule(hh, r),
        );
        self.create_body(&desc)
    }

    /// Registers the terrain heightfield collider with the active physics backend.
    pub fn add_heightfield(&mut self, terrain: &HeightmapTerrain) -> EngineResult<ColliderHandle> {
        let cols = terrain.width();
        let rows = terrain.depth();
        let cell = terrain.cell_size();
        let half_w = (cols.saturating_sub(1)) as f64 * 0.5 * f64::from(cell);
        let half_d = (rows.saturating_sub(1)) as f64 * 0.5 * f64::from(cell);
        let desc = HeightfieldDesc::new(DVec3::new(-half_w, 0.0, -half_d), rows, cols, cell, cell);
        self.as_backend_mut()
            .add_heightfield(&desc, terrain.heights())
    }
}

// ---------------------------------------------------------------------------
// 2. Real `pp-nav::NavMesh3D` + `NavCrowd` Pathfinding Across 3 Zones
// ---------------------------------------------------------------------------

/// Baked 3-zone navigation mesh and live enemy steering crowd.
pub struct WorldNav {
    pub mesh: NavMesh3D,
    pub crowd: NavCrowd,
    /// Deduplicated wireframe edges for crisp `F5` debug rendering.
    pub debug_edges: Vec<(Vec3, Vec3)>,
}

impl WorldNav {
    /// Bakes a walkable `NavMesh3D` across Overlook Shrine, Causeway Bridge, and
    /// Pale Gate Cathedral while excluding solid pillar footprints.
    pub fn bake_three_zones(
        terrain: &HeightmapTerrain,
        obstacles: &[PillarObstacle],
    ) -> EngineResult<Self> {
        let cell = 2.6_f32;
        let x_min = -22.0_f32;
        let x_max = 22.0_f32;
        let z_min = -46.0_f32;
        let z_max = 31.0_f32;

        let nx = ((x_max - x_min) / cell).round() as usize;
        let nz = ((z_max - z_min) / cell).round() as usize;
        let mut positions = Vec::with_capacity((nx + 1) * (nz + 1));
        for iz in 0..=nz {
            let wz = z_min + iz as f32 * cell;
            for ix in 0..=nx {
                let wx = x_min + ix as f32 * cell;
                let wy = terrain.height_at(wx, wz) + 0.08;
                positions.push(Vec3::new(wx, wy, wz));
            }
        }

        let in_walkable_zone = |cx: f32, cz: f32| -> bool {
            // Check pillar exclusions with clearance margin.
            for obs in obstacles {
                let dx = cx - obs.x;
                let dz = cz - obs.z;
                let pad = obs.radius + 0.45;
                if dx * dx + dz * dz < pad * pad {
                    return false;
                }
            }
            if cz < -3.0 {
                // Zone 3: Circular Pale Gate Cathedral arena.
                let da_sq = (cx - ARENA_CENTER.x).powi(2) + (cz - ARENA_CENTER.z).powi(2);
                da_sq <= (ARENA_RADIUS - 1.1).powi(2)
            } else if cz <= 18.0 {
                // Zone 2: Shattered Causeway & Ruined Bridge corridor.
                let road_x = crate::game::world_builder::causeway_center_x(cz);
                (cx - road_x).abs() <= 6.8
            } else {
                // Zone 1: Overlook Shrine plateau.
                cx.abs() <= 13.0 && cz <= 30.5
            }
        };

        let mut indices = Vec::with_capacity(nx * nz * 6);
        for iz in 0..nz {
            for ix in 0..nx {
                let i00 = (iz * (nx + 1) + ix) as u32;
                let i10 = i00 + 1;
                let i01 = i00 + (nx + 1) as u32;
                let i11 = i01 + 1;

                let p00 = positions[i00 as usize];
                let p10 = positions[i10 as usize];
                let p01 = positions[i01 as usize];
                let p11 = positions[i11 as usize];

                // Tri A: (i00, i01, i11) — CCW looking down (+Y normal)
                let c_a = (p00 + p01 + p11) * (1.0 / 3.0);
                if in_walkable_zone(c_a.x, c_a.z) {
                    indices.extend_from_slice(&[i00, i01, i11]);
                }
                // Tri B: (i00, i11, i10)
                let c_b = (p00 + p11 + p10) * (1.0 / 3.0);
                if in_walkable_zone(c_b.x, c_b.z) {
                    indices.extend_from_slice(&[i00, i11, i10]);
                }
            }
        }

        let config = NavBuildConfig {
            max_slope_deg: 48.0,
            weld_tolerance: 0.02,
            area_id: 0,
        };
        let mesh = build_navmesh_from_triangles(&positions, &indices, config)?;

        // Collect unique triangle edges for clean F5 cyan-teal wireframe drawing.
        let mut edge_set = std::collections::HashSet::with_capacity(mesh.poly_count() * 2);
        let mut debug_edges = Vec::with_capacity(mesh.poly_count() * 2);
        for poly in mesh.polys() {
            let v = poly.vertices;
            let pairs = [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])];
            for (a, b) in pairs {
                let key = if a < b { (a, b) } else { (b, a) };
                if edge_set.insert(key)
                    && let (Some(pa), Some(pb)) = (
                        mesh.vertices().get(a as usize),
                        mesh.vertices().get(b as usize),
                    )
                {
                    debug_edges.push((
                        *pa + Vec3::new(0.0, 0.09, 0.0),
                        *pb + Vec3::new(0.0, 0.09, 0.0),
                    ));
                }
            }
        }

        Ok(Self {
            mesh,
            crowd: NavCrowd::new(),
            debug_edges,
        })
    }

    /// Registers a crowd agent for an enemy fighter.
    pub fn add_enemy_agent(
        &mut self,
        position: Vec3,
        radius: f32,
        height: f32,
        max_speed: f32,
    ) -> EngineResult<AgentHandle> {
        self.crowd.add_agent(
            position,
            NavAgentParams {
                radius,
                height,
                max_speed,
                max_acceleration: 14.0,
                separation_weight: 2.2,
                arrival_tolerance: 0.55,
                avoidance_horizon: 1.5,
                flags: 0,
            },
        )
    }

    /// Re-computes a `NavMesh3D` funnel path for `handle` toward `goal`,
    /// returning `true` if a navmesh corridor succeeded.
    pub fn set_goal(&mut self, handle: AgentHandle, goal: Vec3) -> bool {
        self.crowd.set_target(handle, goal, &self.mesh).is_ok()
    }

    /// Advances all crowd agents against the baked `NavMesh3D`.
    pub fn update(&mut self, dt: f32) {
        let _ = self.crowd.update(dt, &self.mesh);
    }

    /// Computes a direct path preview via `NavMesh3D::find_path` (fallback empty if off-mesh).
    pub fn find_path(&self, start: Vec3, goal: Vec3) -> Vec<Vec3> {
        self.mesh.find_path(start, goal).unwrap_or_default()
    }

    /// Reads the remaining active waypoints for `handle`.
    pub fn remaining_path(&self, handle: AgentHandle) -> Vec<Vec3> {
        self.crowd
            .get_agent(handle)
            .map(|a| a.remaining_waypoints().to_vec())
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// 3. 3 Swappable Weapons + FP Weapon Skills
// ---------------------------------------------------------------------------

/// Playable weapon loadout selectable via hotkeys `[1]`, `[2]`, `[3]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WeaponKind {
    /// `[1]` Knight's Longsword & Heater Shield (`Medium Load`, balanced).
    LongswordShield = 0,
    /// `[2]` Colossal Ash Greatsword (`Heavy Load`, 2H poise breaker).
    ColossalGreatsword = 1,
    /// `[3]` Twin Curved Daggers (`Light Load`, 14 i-frame quickstep).
    TwinDaggers = 2,
}

impl WeaponKind {
    /// Display name shown on the HUD and switch badge.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::LongswordShield => "Knight's Longsword",
            Self::ColossalGreatsword => "Colossal Ash Greatsword",
            Self::TwinDaggers => "Twin Curved Daggers",
        }
    }

    /// Short compact slot label.
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::LongswordShield => "[1] Longsword & Shield",
            Self::ColossalGreatsword => "[2] Ash Greatsword",
            Self::TwinDaggers => "[3] Twin Daggers",
        }
    }

    /// Weapon Skill (`[F]`) name.
    pub const fn skill_name(self) -> &'static str {
        match self {
            Self::LongswordShield => "Golden Wave Slash",
            Self::ColossalGreatsword => "Ashen Slam",
            Self::TwinDaggers => "Shadow Flurry",
        }
    }

    /// FP consumed when activating the `[F]` weapon skill.
    pub const fn skill_fp_cost(self) -> f32 {
        match self {
            Self::LongswordShield => 22.0,
            Self::ColossalGreatsword => 30.0,
            Self::TwinDaggers => 18.0,
        }
    }

    /// Equipment load tier determining roll i-frames & stamina recovery.
    pub const fn equip_load_tier(self) -> EquipLoadTier {
        match self {
            Self::LongswordShield => EquipLoadTier::Medium,
            Self::ColossalGreatsword => EquipLoadTier::Heavy,
            Self::TwinDaggers => EquipLoadTier::Light,
        }
    }

    /// Whether this weapon keeps an offhand shield equipped.
    pub const fn uses_shield(self) -> bool {
        matches!(self, Self::LongswordShield)
    }

    /// Whether this weapon wields a second curved dagger in the offhand.
    pub const fn dual_wield(self) -> bool {
        matches!(self, Self::TwinDaggers)
    }

    /// World-space blade base & tip local Y offsets for weapon ribbon emission.
    pub const fn blade_segment(self) -> (f32, f32) {
        match self {
            Self::LongswordShield => (0.16, 1.22),
            Self::ColossalGreatsword => (0.24, 2.05),
            Self::TwinDaggers => (0.08, 0.72),
        }
    }

    /// Curved HDR ribbon leading-edge core & trailing fade colors.
    pub const fn ribbon_colors(self) -> ([f32; 4], [f32; 4]) {
        match self {
            Self::LongswordShield => ([5.6, 4.6, 2.3, 0.96], [2.8, 0.78, 0.18, 0.0]),
            Self::ColossalGreatsword => ([6.8, 3.2, 0.9, 0.98], [3.6, 0.48, 0.10, 0.0]),
            Self::TwinDaggers => ([5.8, 2.2, 2.8, 0.95], [2.6, 0.18, 0.42, 0.0]),
        }
    }

    /// Light attack frame definition tuned per weapon class.
    pub const fn light_move(self) -> AttackMoveDef {
        match self {
            Self::LongswordShield => AttackMoveDef::LIGHT_SLASH,
            Self::ColossalGreatsword => AttackMoveDef {
                name: "colossal_light",
                startup_ticks: 14,
                active_ticks: 7,
                recovery_ticks: 16,
                stamina_cost: 26.0,
                base_damage: 195.0,
                poise_damage: 62.0,
                stance_damage: 48.0,
                parryable: true,
            },
            Self::TwinDaggers => AttackMoveDef {
                name: "twin_quick_slash",
                startup_ticks: 4,
                active_ticks: 5,
                recovery_ticks: 7,
                stamina_cost: 10.0,
                base_damage: 78.0,
                poise_damage: 14.0,
                stance_damage: 15.0,
                parryable: true,
            },
        }
    }

    /// Heavy attack frame definition tuned per weapon class.
    pub const fn heavy_move(self) -> AttackMoveDef {
        match self {
            Self::LongswordShield => AttackMoveDef::HEAVY_CLEAVE,
            Self::ColossalGreatsword => AttackMoveDef {
                name: "colossal_crush",
                startup_ticks: 22,
                active_ticks: 8,
                recovery_ticks: 22,
                stamina_cost: 38.0,
                base_damage: 315.0,
                poise_damage: 90.0,
                stance_damage: 78.0,
                parryable: true,
            },
            Self::TwinDaggers => AttackMoveDef {
                name: "twin_rend",
                startup_ticks: 8,
                active_ticks: 6,
                recovery_ticks: 10,
                stamina_cost: 16.0,
                base_damage: 142.0,
                poise_damage: 24.0,
                stance_damage: 26.0,
                parryable: true,
            },
        }
    }

    /// `[F]` FP weapon skill attack move definition.
    pub const fn skill_move(self) -> AttackMoveDef {
        match self {
            Self::LongswordShield => AttackMoveDef {
                name: "golden_wave_slash",
                startup_ticks: 8,
                active_ticks: 7,
                recovery_ticks: 14,
                stamina_cost: 18.0,
                base_damage: 245.0,
                poise_damage: 44.0,
                stance_damage: 42.0,
                parryable: false,
            },
            Self::ColossalGreatsword => AttackMoveDef {
                name: "ashen_slam",
                startup_ticks: 14,
                active_ticks: 8,
                recovery_ticks: 18,
                stamina_cost: 28.0,
                base_damage: 360.0,
                poise_damage: 98.0,
                stance_damage: 86.0,
                parryable: false,
            },
            Self::TwinDaggers => AttackMoveDef {
                name: "shadow_flurry",
                startup_ticks: 5,
                active_ticks: 9,
                recovery_ticks: 9,
                stamina_cost: 14.0,
                base_damage: 215.0,
                poise_damage: 28.0,
                stance_damage: 32.0,
                parryable: false,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Live `F1` 3D Scene Editor Entities, Ray Picking, Undo/Redo, Blueprint JSON
// ---------------------------------------------------------------------------

/// Live editable prop entity exposed in the `F1` PlayPilot Studio inspector.
#[derive(Debug, Clone)]
pub struct EditableProp {
    pub entity_id: EntityId,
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

impl EditableProp {
    /// Returns the world-space transform matrix for rendering.
    pub fn model_matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(
            Vec3::splat(self.scale),
            Quat::from_rotation_y(self.yaw_deg.to_radians()),
            self.position,
        )
    }

    /// Converts this prop's current transform into a double-precision `WorldTransform`.
    pub fn to_world_transform(&self) -> WorldTransform {
        WorldTransform::new(
            self.position.as_dvec3(),
            DQuat::from_rotation_y(f64::from(self.yaw_deg.to_radians())),
            Vec3::splat(self.scale),
        )
    }

    /// Applies a double-precision `WorldTransform` back onto this prop.
    pub fn apply_world_transform(&mut self, tr: WorldTransform) {
        self.position = tr.position.as_vec3();
        let q = tr.rotation;
        let siny_cosp = 2.0 * (q.w * q.y + q.x * q.z);
        let cosy_cosp = 1.0 - 2.0 * (q.y * q.y + q.z * q.z);
        self.yaw_deg = siny_cosp.atan2(cosy_cosp).to_degrees() as f32;
        self.scale = tr.scale.x.clamp(0.2, 4.0);
    }

    /// Returns the axis-aligned world-space picking/highlight bounds `(min, max)`.
    pub fn world_aabb(&self) -> (Vec3, Vec3) {
        let s = self.scale.max(0.1);
        let he = self.half_extents * s;
        let center = self.position + Vec3::new(0.0, he.y, 0.0);
        (center - he, center + he)
    }
}

/// Manages editable scene entities, ECS IDs, Undo/Redo history, and SceneBlueprint JSON.
pub struct SceneEditorState {
    pub ecs: World,
    pub props: Vec<EditableProp>,
    pub selected_index: Option<usize>,
    pub undo_stack: UndoRedoStack,
    pub json_buffer: String,
    pub json_status: String,
}

impl Default for SceneEditorState {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneEditorState {
    /// Creates an empty editor state with bounded Undo/Redo history.
    pub fn new() -> Self {
        Self {
            ecs: World::new(),
            props: Vec::new(),
            selected_index: None,
            undo_stack: UndoRedoStack::new(DEFAULT_HISTORY_CAPACITY),
            json_buffer: String::new(),
            json_status: "No blueprint exported".to_owned(),
        }
    }

    /// Registers a new editable prop with an allocated ECS `EntityId`.
    pub fn register_prop(
        &mut self,
        tpl: &crate::game::world_builder::EditablePropTemplate,
    ) -> EngineResult<usize> {
        let entity_id = self.ecs.spawn()?;
        let idx = self.props.len();
        self.props.push(EditableProp {
            entity_id,
            label: tpl.label.clone(),
            position: tpl.position,
            yaw_deg: tpl.yaw_deg,
            scale: tpl.scale,
            half_extents: tpl.half_extents,
            mesh: tpl.mesh,
            material_id: tpl.material_id,
            emissive_override: tpl.emissive_override,
            casts_shadow: tpl.casts_shadow,
        });
        Ok(idx)
    }

    /// Casts a viewport ray via `pp_editor::screen_to_world_ray` and picks the nearest prop.
    pub fn pick_at_screen_uv(&mut self, screen_uv: [f32; 2], inv_view_proj: Mat4) -> Option<usize> {
        let (origin, dir) = screen_to_world_ray(screen_uv, inv_view_proj)?;
        let mut best: Option<(usize, f32)> = None;
        for (idx, prop) in self.props.iter().enumerate() {
            let (min, max) = prop.world_aabb();
            if let Some(t) = ray_aabb_intersect(origin, dir, min, max)
                && t >= 0.0
                && best.is_none_or(|(_, bt)| t < bt)
            {
                best = Some((idx, t));
            }
        }
        self.selected_index = best.map(|(idx, _)| idx);
        self.selected_index
    }

    /// Commits a transform edit on the currently selected entity, pushing onto `UndoRedoStack`.
    pub fn commit_selected_transform(
        &mut self,
        position: [f32; 3],
        yaw_deg: f32,
        scale: f32,
    ) -> bool {
        let Some(idx) = self.selected_index else {
            return false;
        };
        let Some(prop) = self.props.get_mut(idx) else {
            return false;
        };
        let before = prop.to_world_transform();
        let next_pos = Vec3::new(position[0], position[1], position[2]);
        let next_yaw = yaw_deg.clamp(-180.0, 180.0);
        let next_scale = scale.clamp(0.2, 4.0);
        if !next_pos.is_finite() || !next_yaw.is_finite() || !next_scale.is_finite() {
            return false;
        }
        let changed = prop.position.distance_squared(next_pos) > 1e-6
            || (prop.yaw_deg - next_yaw).abs() > 1e-3
            || (prop.scale - next_scale).abs() > 1e-3;
        if !changed {
            return false;
        }
        prop.position = next_pos;
        prop.yaw_deg = next_yaw;
        prop.scale = next_scale;
        let after = prop.to_world_transform();
        let entity_id = prop.entity_id;
        self.undo_stack
            .push(TransformCommand::new(entity_id, before, after));
        true
    }

    /// Undoes the most recent transform command.
    pub fn undo(&mut self) -> bool {
        let Some(cmd) = self.undo_stack.undo() else {
            return false;
        };
        if let Some((idx, prop)) = self
            .props
            .iter_mut()
            .enumerate()
            .find(|(_, p)| p.entity_id == cmd.entity)
        {
            prop.apply_world_transform(cmd.before);
            self.selected_index = Some(idx);
            return true;
        }
        false
    }

    /// Redoes the most recently undone transform command.
    pub fn redo(&mut self) -> bool {
        let Some(cmd) = self.undo_stack.redo() else {
            return false;
        };
        if let Some((idx, prop)) = self
            .props
            .iter_mut()
            .enumerate()
            .find(|(_, p)| p.entity_id == cmd.entity)
        {
            prop.apply_world_transform(cmd.after);
            self.selected_index = Some(idx);
            return true;
        }
        false
    }

    /// Exports all editable props as a versioned `pp_editor::SceneBlueprint` JSON
    /// (writes `scene_blueprint.json` on native plus stores in memory on all platforms).
    pub fn export_blueprint_json(&mut self) -> bool {
        let mut bp = SceneBlueprint::new("AshenGate_M13");
        for (i, prop) in self.props.iter().enumerate() {
            bp.entities.push(SceneEntityEntry::from_transform(
                (i + 1) as u64,
                prop.label.clone(),
                prop.to_world_transform(),
            ));
        }
        match bp.serialize() {
            Ok(json) => {
                self.json_buffer = json.clone();
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let path = "scene_blueprint.json";
                    match std::fs::write(path, &json) {
                        Ok(()) => {
                            self.json_status =
                                format!("Exported {} entities -> {path}", bp.entities.len());
                        }
                        Err(_) => {
                            self.json_status =
                                format!("Exported {} entities (in-memory)", bp.entities.len());
                        }
                    }
                }
                #[cfg(target_arch = "wasm32")]
                {
                    self.json_status =
                        format!("Exported {} entities (in-memory)", bp.entities.len());
                }
                true
            }
            Err(err) => {
                self.json_status = format!("Export failed: {err}");
                false
            }
        }
    }

    /// Imports editable prop transforms from `scene_blueprint.json` (native) or
    /// the in-memory JSON buffer (never panics or errors loudly on missing file).
    pub fn import_blueprint_json(&mut self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let source = std::fs::read_to_string("scene_blueprint.json")
            .ok()
            .unwrap_or_else(|| self.json_buffer.clone());
        #[cfg(target_arch = "wasm32")]
        let source = self.json_buffer.clone();

        if source.trim().is_empty() {
            self.json_status = "No JSON blueprint available to import".to_owned();
            return false;
        }
        match SceneBlueprint::deserialize(&source) {
            Ok(bp) => {
                let mut applied = 0_usize;
                for entry in &bp.entities {
                    if let Some(prop) = self.props.iter_mut().find(|p| p.label == entry.name) {
                        prop.apply_world_transform(entry.to_transform());
                        applied += 1;
                    }
                }
                self.json_status = format!("Imported {applied}/{} entities", bp.entities.len());
                true
            }
            Err(err) => {
                self.json_status = format!("Import failed: {err}");
                false
            }
        }
    }

    /// Pushes current selection and undo/redo counts into `StudioPanelState`.
    pub fn sync_to_studio(&self, studio: &mut pp_editor::StudioPanelState) {
        studio.undo_count = self.undo_stack.undo_len();
        studio.redo_count = self.undo_stack.redo_len();
        studio.scene_json_status = self.json_status.clone();
        if let Some(idx) = self.selected_index
            && let Some(prop) = self.props.get(idx)
        {
            studio.selected_entity_label = Some(prop.label.clone());
            studio.selected_position = prop.position.to_array();
            studio.selected_yaw_deg = prop.yaw_deg;
            studio.selected_scale = prop.scale;
        } else {
            studio.selected_entity_label = None;
        }
    }
}

/// Normalizes angle in radians into `[-PI, PI]`.
#[inline]
pub fn wrap_angle_rad(a: f32) -> f32 {
    let mut r = a;
    while r > PI {
        r -= 2.0 * PI;
    }
    while r < -PI {
        r += 2.0 * PI;
    }
    r
}
