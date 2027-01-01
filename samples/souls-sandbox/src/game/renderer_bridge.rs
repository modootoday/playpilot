//! Translates live `AshenGameState` and `AshenWorldAssets` into
//! `pp_render::SceneFrameInput` and `pp_editor::GameHudFrame`.

use core::f32::consts::TAU;

use pp_anim::{HumanoidPose, evaluate_humanoid_pose};
use pp_base::{DVec3, Mat4, Quat, Vec3};
use pp_editor::{GameHudFrame, WorldAtlasHud, WorldMapMarker, WorldMarkerKind, WorldTelemetryHud};
use pp_render::{
    DebugLineBatch, HUMANOID_BONE_COUNT, MaterialAtlasId, ParticleGpu, PointLightGpu, RenderCamera,
    RibbonVertex, SceneDrawItem, SceneLightingParams, SkinnedDrawItem,
};

use crate::game::cape::{CAPE_BONE_COUNT, SimulatedCape, character_root};
use crate::game::combat_live::{AshenGameState, WeaponRibbonTrail};
use crate::game::systems::WeaponKind;
use crate::game::world_builder::{
    ARENA_CENTER, ARENA_RADIUS, AshenWorldAssets, BOSS_SCALE, CharacterMeshSet, FOG_GATE_POS,
    WORLD_TREE_POS,
};
use crate::open_world::{
    ForestDetail, GRACE_WAYPOINTS, LandmarkKind, MACRO_LANDMARKS, SeoulScaleWorldField,
    StreamPropKind, TOTAL_WORLD_CELLS, WORLD_AREA_KM2, WORLD_SPAN_M, world_to_norm_xz,
};

/// Owned GPU-ready frame snapshot built from [`AshenGameState`].
pub struct BuiltSceneFrame {
    pub camera: RenderCamera,
    pub lighting: SceneLightingParams,
    pub draw_items: Vec<SceneDrawItem>,
    pub forest_draw_range: std::ops::Range<usize>,
    #[cfg(test)]
    pub stand_draw_range: std::ops::Range<usize>,
    pub skinned_draws: Vec<SkinnedDrawItem>,
    pub bone_matrices: Vec<Mat4>,
    pub ribbon_vertices: Vec<RibbonVertex>,
    pub point_lights: Vec<PointLightGpu>,
    pub particles: Vec<ParticleGpu>,
    pub debug_lines: Option<DebugLineBatch>,
    pub hud: GameHudFrame,
}

/// One camera contract for rendering and conservative grass selection.
pub(super) fn scene_camera(state: &AshenGameState) -> RenderCamera {
    RenderCamera {
        position: state.to_render_space(state.camera_world_pos),
        target: state.to_render_space(state.camera_world_target),
        up: Vec3::Y,
        fov_y_rad: state.fov_y_rad,
        near: if state.open_world_vista_mode {
            0.2
        } else {
            0.25
        },
        far: 18_500.0,
    }
}

/// Builds both the 3D scene input buffers and the composed dark-fantasy HUD frame.
pub fn build_scene_frame(
    state: &AshenGameState,
    assets: &AshenWorldAssets,
    aspect: f32,
) -> BuiltSceneFrame {
    let time = state.sim_time as f32;
    let origin = state.render_origin;
    let origin_shift = (-origin).as_vec3();
    let near_sanctuary =
        state.camera_world_pos.x.abs() < 650.0 && state.camera_world_pos.z.abs() < 650.0;
    let mut draw_items =
        Vec::with_capacity(assets.static_draws.len() + state.prop_streamer.props().len() + 96);
    let mut skinned_draws = Vec::with_capacity(5);
    let mut bone_matrices = Vec::with_capacity(5 * HUMANOID_BONE_COUNT);

    // 1. 9-ring camera-snapped concentric Geo-Clipmap spanning the full 604 km^2 continent.
    for (ring_idx, &ring_mesh) in assets.clipmap_ring_meshes.iter().enumerate() {
        let Some(ring) = state.clipmap.rings().get(ring_idx) else {
            continue;
        };
        let Ok(ring_offset) = ring.translation_from(origin) else {
            continue;
        };
        let mut item = SceneDrawItem::new(ring_mesh, Mat4::from_translation(ring_offset))
            .with_material(MaterialAtlasId::MossEarth as u32);
        // Only Ring 0 sits inside the directional shadow frustum; outer rings only receive shadows.
        item.casts_shadow = ring_idx == 0;
        draw_items.push(item);
    }

    // 1b. Meandering reflective Ashen Rift River ribbon across the continent.
    draw_items.push(SceneDrawItem {
        mesh: assets.river_water_mesh,
        model: Mat4::from_translation(origin_shift),
        tint: [0.42, 0.60, 0.88, 1.0],
        emissive_override: None,
        casts_shadow: false,
        material_id: 0,
    });

    // 1c. Always-visible 10 macro-sightline megastructures across the 24.6 km span.
    for (idx, lm) in MACRO_LANDMARKS.iter().enumerate() {
        let base_y = state.landmark_base_ys[idx];
        let lm_pos = (DVec3::new(lm.xz[0], base_y - 6.0, lm.xz[1]) - origin).as_vec3();
        let (mesh, tint, emissive) = match lm.kind {
            LandmarkKind::RadiantWorldTree => (
                assets.macro_world_tree_mesh,
                [1.15, 0.96, 0.54, 1.0],
                Some([0.42, 0.30, 0.08]),
            ),
            LandmarkKind::ObsidianCitadel => {
                (assets.macro_citadel_mesh, [0.85, 0.88, 0.95, 1.0], None)
            }
            LandmarkKind::GildedSpire => (
                assets.macro_spire_mesh,
                [1.0, 0.88, 0.62, 1.0],
                Some([0.14, 0.08, 0.02]),
            ),
            LandmarkKind::SunkenBelltower | LandmarkKind::WeepingBelfry => {
                (assets.macro_belltower_mesh, [0.82, 0.86, 0.92, 1.0], None)
            }
            LandmarkKind::GreatViaduct => {
                (assets.macro_viaduct_mesh, [0.78, 0.76, 0.74, 1.0], None)
            }
            LandmarkKind::CalderaMonolith | LandmarkKind::Watchtower => {
                (assets.macro_monolith_mesh, [0.76, 0.72, 0.74, 1.0], None)
            }
        };
        draw_items.push(SceneDrawItem {
            mesh,
            model: Mat4::from_rotation_translation(Quat::from_rotation_y(lm.yaw_rad), lm_pos),
            tint,
            emissive_override: emissive,
            casts_shadow: false,
            material_id: MaterialAtlasId::WeatheredStone as u32,
        });
    }

    // 1d. Golden beacon light pillars marking all 9 Sites of Grace across the continent.
    for (idx, wp) in GRACE_WAYPOINTS.iter().enumerate() {
        let gy = state.grace_ground_ys[idx];
        let gp = (DVec3::new(wp.xz[0], gy + 130.0, wp.xz[1]) - origin).as_vec3();
        let dist = state
            .camera_world_pos
            .distance(DVec3::new(wp.xz[0], gy, wp.xz[1]));
        if dist < 24.0 {
            continue; // keep close-up sanctuary framing uncluttered
        }
        draw_items.push(SceneDrawItem {
            mesh: assets.grace_beacon_mesh,
            model: Mat4::from_translation(gp),
            tint: [1.0, 0.90, 0.56, 0.42],
            emissive_override: Some([2.4, 1.65, 0.42]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 1e. Bounded `7 x 7` cell streamed biome props (`<= 220` props around camera).
    for prop in state.prop_streamer.props() {
        let pp = (prop.world_pos - origin).as_vec3();
        let mesh = match prop.kind {
            StreamPropKind::SpectralTree => assets.prop_tree_mesh,
            StreamPropKind::GothicPillar => assets.prop_pillar_mesh,
            StreamPropKind::RuinedArch => assets.prop_arch_mesh,
            StreamPropKind::BasaltMonolith => assets.prop_basalt_mesh,
            StreamPropKind::RoadBrazier => assets.prop_brazier_mesh,
        };
        draw_items.push(SceneDrawItem {
            mesh,
            model: Mat4::from_scale_rotation_translation(
                Vec3::splat(prop.scale),
                Quat::from_rotation_y(prop.yaw_rad),
                pp,
            ),
            tint: prop.tint,
            emissive_override: None,
            casts_shadow: false,
            material_id: MaterialAtlasId::WeatheredStone as u32,
        });
    }

    // 1f. Bounded low-poly canopy representatives beyond the original near
    // cell window. Ground heights come from committed clipmap triangles.
    let forest_start = draw_items.len();
    if state.open_world_vista_mode {
        draw_items.reserve(state.distant_forest.proxies().len());
        for prop in state.distant_forest.proxies() {
            let mesh = match prop.detail {
                ForestDetail::Medium => assets.forest_medium_mesh,
                ForestDetail::Far => assets.forest_far_mesh,
            };
            let pp = (prop.world_pos - origin).as_vec3();
            draw_items.push(SceneDrawItem {
                mesh,
                model: Mat4::from_scale_rotation_translation(
                    Vec3::splat(prop.scale),
                    Quat::from_rotation_y(prop.yaw_rad),
                    pp,
                ),
                tint: prop.tint,
                emissive_override: None,
                casts_shadow: false,
                material_id: MaterialAtlasId::WeatheredStone as u32,
            });
        }
    }
    let forest_draw_range = forest_start..draw_items.len();
    // The new bounded stand is independent of the old vista-mode catalogue.
    // Identical proxy geometry, with one shared ordinary authored material mesh.
    #[cfg(test)]
    let stand_start = draw_items.len();
    let stand_roots = if state.forest_stand_enabled && state.dirty_clipmap_rings.is_empty() {
        state.forest_stand.roots()
    } else {
        &[]
    };
    for root in stand_roots {
        draw_items.push(SceneDrawItem {
            mesh: assets.ordinary_forest_mesh,
            model: Mat4::from_scale_rotation_translation(
                Vec3::splat(root.scale),
                Quat::from_rotation_y(root.yaw_rad),
                (root.world_pos - origin).as_vec3(),
            ),
            tint: root.tint,
            emissive_override: None,
            casts_shadow: false,
            material_id: MaterialAtlasId::WeatheredStone as u32,
        });
    }
    #[cfg(test)]
    let stand_draw_range = stand_start..draw_items.len();

    // 2. Sanctuary static ruins, cathedral, braziers, causeway slabs, and bridge parapets.
    if near_sanctuary {
        for item in &assets.static_draws {
            let mut shifted = *item;
            shifted.model = Mat4::from_translation(origin_shift) * item.model;
            draw_items.push(shifted);
        }
    }

    // 2b. Editable scene props (Grace pedestal, Floor Message rune, Golden Seed chest, pillars, braziers).
    if near_sanctuary {
        for prop in &state.editor.props {
            draw_items.push(SceneDrawItem {
                mesh: prop.mesh,
                model: Mat4::from_translation(origin_shift) * prop.model_matrix(),
                tint: [1.0, 1.0, 1.0, 1.0],
                emissive_override: prop.emissive_override,
                casts_shadow: prop.casts_shadow,
                material_id: prop.material_id,
            });
        }
    }

    // 2c. Animated hinged lid on the Zone 2 Golden Seed Chest.
    if near_sanctuary {
        let lid_angle = -state.chest_lid_open_t * 1.48;
        let chest_yaw = Quat::from_rotation_y((-110.0_f32).to_radians());
        let hinge_local = Vec3::new(0.0, 0.62, 0.44);
        let lid_model = Mat4::from_rotation_translation(chest_yaw, assets.chest_pos + origin_shift)
            * Mat4::from_rotation_translation(Quat::from_rotation_x(lid_angle), hinge_local);
        draw_items.push(SceneDrawItem {
            mesh: assets.chest_lid_mesh,
            model: lid_model,
            tint: [1.0, 1.0, 1.0, 1.0],
            emissive_override: if !state.chest_opened {
                Some([0.38, 0.25, 0.05])
            } else {
                None
            },
            casts_shadow: true,
            material_id: MaterialAtlasId::FlagstoneBronze as u32,
        });
    }

    // 3. Site of Grace shimmering golden flame core.
    if near_sanctuary {
        let grace_bob = (time * 3.1).sin() * 0.08;
        let grace_spin = time * 1.45;
        let grace_pulse = 0.92 + (time * 4.8).sin() * 0.14;
        draw_items.push(SceneDrawItem {
            mesh: assets.grace_flame_mesh,
            model: Mat4::from_scale_rotation_translation(
                Vec3::splat(grace_pulse),
                Quat::from_rotation_y(grace_spin),
                assets.grace_flame_pos + origin_shift + Vec3::new(0.0, grace_bob, 0.0),
            ),
            tint: [1.0, 0.92, 0.65, 1.0],
            emissive_override: Some([3.6, 2.35, 0.58]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 4. Shimmering golden Fog Gate wall.
    if near_sanctuary && state.fog_gate_active {
        let fg_pulse = 0.90 + (time * 2.4).sin() * 0.12;
        draw_items.push(SceneDrawItem {
            mesh: assets.fog_gate_mesh,
            model: Mat4::from_translation(origin_shift) * assets.fog_gate_model,
            tint: [0.95, 0.82, 0.45, 0.55],
            emissive_override: Some([1.15 * fg_pulse, 0.78 * fg_pulse, 0.24 * fg_pulse]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 5. Dropped crimson Bloodstain shard.
    if near_sanctuary && let Some(bs) = &state.bloodstain {
        let bs_pulse = 0.85 + (time * 4.2).sin() * 0.25;
        draw_items.push(SceneDrawItem {
            mesh: assets.bloodstain_mesh,
            model: Mat4::from_rotation_translation(
                Quat::from_rotation_y(time * 1.2),
                bs.position + origin_shift,
            ),
            tint: [1.0, 0.22, 0.18, 1.0],
            emissive_override: Some([4.6 * bs_pulse, 0.38 * bs_pulse, 0.24 * bs_pulse]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 6. Translucent crimson Bloodstain phantom ghost replay.
    if near_sanctuary && let Some(ghost_pos) = state.ghost_pos {
        let ghost_pose = evaluate_humanoid_pose(
            state.ghost_pose_kind,
            (time * 1.5).rem_euclid(1.0),
            3.0,
            0.0,
            [0.0, 0.0],
        );
        push_character(
            &mut draw_items,
            &mut skinned_draws,
            &mut bone_matrices,
            &assets.player_meshes,
            &ghost_pose,
            None,
            &CharDrawParams {
                world_pos: ghost_pos + origin_shift,
                yaw: state.ghost_yaw,
                scale: 1.0,
                tint: [1.0, 0.22, 0.18, 0.58],
                emissive: Some([2.4, 0.22, 0.16]),
                weapon_emissive: None,
                casts_shadow: false,
            },
        );
    }

    // 7. Player Knight with live swappable weapons ([1] Longsword+Shield, [2] Colossal Greatsword, [3] Twin Daggers)!
    let active_player_meshes = CharacterMeshSet {
        weapon: match state.equipped_weapon {
            WeaponKind::LongswordShield => assets.weapon_longsword,
            WeaponKind::ColossalGreatsword => assets.weapon_greatsword,
            WeaponKind::TwinDaggers => assets.weapon_dagger,
        },
        shield: match state.equipped_weapon {
            WeaponKind::LongswordShield => Some(assets.player_shield),
            WeaponKind::ColossalGreatsword => None,
            WeaponKind::TwinDaggers => Some(assets.weapon_dagger),
        },
        shield_material_id: if state.equipped_weapon.dual_wield() {
            MaterialAtlasId::HammeredSteel as u32
        } else {
            assets.player_meshes.shield_material_id
        },
        ..assets.player_meshes
    };
    let player_pose = state.eval_player_pose();
    let p_tint = if state.player_flash_timer > 0.0 {
        [1.25, 1.05, 0.95, 1.0]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    };
    let p_em = if state.player_flash_timer > 0.0 {
        Some([0.45, 0.14, 0.06])
    } else {
        None
    };
    if !state.hide_player_mesh {
        push_character(
            &mut draw_items,
            &mut skinned_draws,
            &mut bone_matrices,
            &active_player_meshes,
            &player_pose,
            Some(&state.player_cape),
            &CharDrawParams {
                world_pos: (state.player_world_pos - origin).as_vec3(),
                yaw: state.player_yaw,
                scale: 1.0,
                tint: p_tint,
                emissive: p_em,
                weapon_emissive: match state.equipped_weapon {
                    WeaponKind::ColossalGreatsword => Some([0.85, 0.28, 0.08]),
                    WeaponKind::TwinDaggers => Some([0.52, 0.10, 0.22]),
                    WeaponKind::LongswordShield => None,
                },
                casts_shadow: true,
            },
        );
    }

    // 8. Two patrolling Hollow Sentinels + taller bronze-silver Pale Bridge Captain!
    if near_sanctuary {
        for s in &state.sentinels {
            let spose = evaluate_humanoid_pose(s.pose_kind, s.pose_t, s.speed, 0.0, [0.0, 0.0]);
            let s_tint = if s.flash_timer > 0.0 {
                [1.28, 1.12, 0.98, 1.0]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            };
            let s_em = if s.flash_timer > 0.0 {
                Some([0.42, 0.18, 0.06])
            } else {
                None
            };
            let mesh_set = if s.is_captain {
                &assets.captain_meshes
            } else {
                &assets.sentinel_meshes
            };
            push_character(
                &mut draw_items,
                &mut skinned_draws,
                &mut bone_matrices,
                mesh_set,
                &spose,
                if s.alive { Some(&s.cape) } else { None },
                &CharDrawParams {
                    world_pos: s.position + origin_shift,
                    yaw: s.yaw,
                    scale: s.scale,
                    tint: s_tint,
                    emissive: s_em,
                    weapon_emissive: if s.is_captain {
                        Some([0.45, 0.32, 0.10])
                    } else {
                        None
                    },
                    casts_shadow: s.alive,
                },
            );
        }
    }

    // 9. Colossal 3.6m ASHEN WARDEN OF THE PALE GATE boss!
    let boss_pose = state.eval_boss_pose();
    let b_tint = if state.boss.flash_timer > 0.0 {
        [1.65, 1.40, 1.10, 1.0]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    };
    let b_em = if state.boss.flash_timer > 0.0 {
        Some([1.4, 0.55, 0.14])
    } else {
        None
    };
    let blade_em = if state.boss.blade_glow > 0.05 {
        let g = state.boss.blade_glow;
        let flicker = 0.90 + (time * 18.0).sin() * 0.14;
        Some([6.0 * g * flicker, 2.75 * g * flicker, 0.48 * g * flicker])
    } else {
        None
    };
    if near_sanctuary {
        push_character(
            &mut draw_items,
            &mut skinned_draws,
            &mut bone_matrices,
            &assets.boss_meshes,
            &boss_pose,
            if !state.boss.defeated {
                Some(&state.boss.cape)
            } else {
                None
            },
            &CharDrawParams {
                world_pos: state.boss.position + origin_shift,
                yaw: state.boss.yaw,
                scale: BOSS_SCALE,
                tint: b_tint,
                emissive: b_em,
                weapon_emissive: blade_em,
                casts_shadow: !state.boss.defeated,
            },
        );
    }

    // 10. Curved HDR weapon slash ribbons (rolling 12-tick blade trails).
    let mut ribbon_vertices = Vec::with_capacity(256);
    emit_ribbon_trail(&mut ribbon_vertices, &state.player_trail);
    emit_ribbon_trail(&mut ribbon_vertices, &state.boss.weapon_trail);

    // 10. Glowing melee slash arc ribbons.
    for arc in &state.slash_arcs {
        let t = (arc.age / arc.duration.max(0.01)).clamp(0.0, 1.0);
        let fade = (1.0 - t) * (1.0 - t * 0.3);
        let rot = Quat::from_rotation_y(arc.yaw) * Quat::from_rotation_z(arc.tilt);
        draw_items.push(SceneDrawItem {
            mesh: assets.slash_arc_mesh,
            model: Mat4::from_scale_rotation_translation(Vec3::splat(arc.scale), rot, arc.origin),
            tint: [arc.tint[0], arc.tint[1], arc.tint[2], arc.tint[3] * fade],
            emissive_override: Some([
                arc.emissive[0] * fade,
                arc.emissive[1] * fade,
                arc.emissive[2] * fade,
            ]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 11. Expanding golden-amber shockwave rings.
    for sw in &state.shockwaves {
        let t = (sw.age / sw.duration.max(0.01)).clamp(0.0, 1.0);
        let fade = (1.0 - t) * (1.0 - t);
        draw_items.push(SceneDrawItem {
            mesh: assets.shockwave_ring_mesh,
            model: Mat4::from_scale_rotation_translation(
                Vec3::new(sw.radius, 1.0 + t * 2.5, sw.radius),
                Quat::IDENTITY,
                sw.center,
            ),
            tint: [1.0, 0.78, 0.30, fade],
            emissive_override: Some([
                sw.emissive[0] * fade,
                sw.emissive[1] * fade,
                sw.emissive[2] * fade,
            ]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 12. Dynamic point lights (max 16) — rich warm accents without bleaching!
    let mut point_lights = Vec::with_capacity(16);
    // Site of Grace warm golden beacon.
    point_lights.push(PointLightGpu {
        position: assets.grace_flame_pos + Vec3::new(0.0, 0.45, 0.0),
        radius: 14.0,
        color: [1.0, 0.72, 0.24],
        intensity: 8.5 * (0.94 + (time * 3.8).sin() * 0.10),
    });
    // Colossal Golden World Tree aura lighting the northern skyline.
    point_lights.push(PointLightGpu {
        position: WORLD_TREE_POS + Vec3::new(-4.0, 28.0, 10.0),
        radius: 95.0,
        color: [1.0, 0.78, 0.30],
        intensity: 20.0,
    });
    // Fog Gate ethereal golden wash.
    if state.fog_gate_active {
        point_lights.push(PointLightGpu {
            position: FOG_GATE_POS + Vec3::new(0.0, 4.5, 2.0),
            radius: 18.0,
            color: [1.0, 0.76, 0.34],
            intensity: 6.5,
        });
    }
    // Blazing Boss Phase 2 / Windup greatsword flame light!
    if state.boss.blade_glow > 0.10 && !state.boss.defeated {
        let g = state.boss.blade_glow;
        let flicker = 0.88 + (time * 21.0).sin() * 0.12;
        point_lights.push(PointLightGpu {
            position: state.boss.position + Vec3::new(0.0, 3.8, 0.0),
            radius: 22.0,
            color: [1.0, 0.60, 0.18],
            intensity: 14.0 * g * flicker,
        });
    }
    // Bloodstain crimson glow.
    if let Some(bs) = &state.bloodstain {
        point_lights.push(PointLightGpu {
            position: bs.position + Vec3::new(0.0, 0.9, 0.0),
            radius: 9.0,
            color: [1.0, 0.18, 0.14],
            intensity: 10.0,
        });
    }
    // Fill remaining light slots with flickering braziers closest to camera target.
    let mut brazier_order: Vec<(f32, usize)> = assets
        .braziers
        .iter()
        .enumerate()
        .map(|(i, b)| (b.position.distance_squared(state.camera_target), i))
        .collect();
    brazier_order.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, idx) in brazier_order {
        if point_lights.len() >= 16 {
            break;
        }
        let b = &assets.braziers[idx];
        let flick =
            0.88 + (time * 8.5 + b.phase).sin() * 0.12 + (time * 17.0 + b.phase).cos() * 0.06;
        point_lights.push(PointLightGpu {
            position: b.position,
            radius: b.radius,
            color: [1.0, 0.58, 0.22],
            intensity: b.intensity * flick,
        });
    }

    // 13. Grass wind interactors (Player, Boss, Sentinel 0, Sentinel 1).
    let mut interactors = [[0.0_f32; 4]; 4];
    let mut icount = 0_usize;
    let player_render_pos = (state.player_world_pos - origin).as_vec3();
    interactors[icount] = [
        player_render_pos.x,
        player_render_pos.y + 0.3,
        player_render_pos.z,
        1.35,
    ];
    icount += 1;
    if !state.boss.defeated {
        interactors[icount] = [
            state.boss.position.x,
            state.boss.position.y + 0.5,
            state.boss.position.z,
            2.8,
        ];
        icount += 1;
    }
    for s in state.sentinels.iter().filter(|s| s.alive).take(4 - icount) {
        interactors[icount] = [s.position.x, s.position.y + 0.3, s.position.z, 1.25];
        icount += 1;
    }

    let camera = scene_camera(state);

    let aerial_weight = state.aerial_blend_weight();
    let lighting = SceneLightingParams {
        atmosphere: state.current_atm,
        color_grading: state.active_grading,
        bloom_threshold: 0.82,
        bloom_intensity: state.bloom_intensity,
        height_fog_falloff: if aerial_weight >= 1.0 {
            0.0038
        } else if aerial_weight <= 0.0 {
            0.062
        } else {
            0.062 + (0.0038 - 0.062) * aerial_weight
        },
        time_sec: time,
        interactors,
        interactor_count: icount,
        enable_ssao: state.studio.enable_ssao && !state.open_world_vista_mode,
        enable_god_rays: state.studio.enable_god_rays,
        enable_normal_maps: state.studio.enable_normal_maps,
        ssao_strength: state.studio.ssao_strength,
        god_ray_intensity: state.studio.god_ray_intensity,
    };

    // 14. Optional F5 wireframe debug lines (NavMesh teal-cyan, enemy paths amber, hitboxes)
    //     + live F1 3D editor selected entity cyan/gold AABB highlight!
    let has_selection = state.studio.visible && state.editor.selected_index.is_some();
    let debug_lines = if state.show_debug_wireframes || has_selection {
        let mut batch = DebugLineBatch::new();
        if state.show_debug_wireframes {
            // Subtle teal-cyan NavMesh3D walkable triangle edges across all 3 zones.
            for &(a, b) in &state.nav.debug_edges {
                batch.push_line(a, b, [0.14, 0.80, 0.88, 0.40]);
            }
            batch.push_capsule_wire(
                player_render_pos,
                player_render_pos + Vec3::new(0.0, 1.8, 0.0),
                0.38,
                [0.25, 0.95, 0.45, 1.0],
            );
            if !state.boss.defeated {
                batch.push_capsule_wire(
                    state.boss.position,
                    state.boss.position + Vec3::new(0.0, 3.6, 0.0),
                    0.85,
                    [1.0, 0.32, 0.22, 1.0],
                );
            }
            for s in &state.sentinels {
                if s.alive {
                    batch.push_capsule_wire(
                        s.position,
                        s.position + Vec3::new(0.0, 1.8 * s.scale, 0.0),
                        0.42 * s.scale,
                        if s.is_captain {
                            [1.0, 0.56, 0.14, 1.0]
                        } else {
                            [1.0, 0.78, 0.26, 1.0]
                        },
                    );
                }
                // Live NavMesh enemy path lines (amber).
                if s.active_path.len() >= 2 {
                    for seg in s.active_path.windows(2) {
                        batch.push_line(
                            seg[0] + Vec3::new(0.0, 0.22, 0.0),
                            seg[1] + Vec3::new(0.0, 0.22, 0.0),
                            [1.0, 0.72, 0.16, 0.96],
                        );
                    }
                } else {
                    batch.push_line(
                        s.patrol_a + Vec3::new(0.0, 0.20, 0.0),
                        s.patrol_b + Vec3::new(0.0, 0.20, 0.0),
                        [1.0, 0.72, 0.16, 0.75],
                    );
                }
            }
            // Arena circle ring.
            let segs = 32_usize;
            for i in 0..segs {
                let a0 = i as f32 / segs as f32 * TAU;
                let a1 = (i + 1) as f32 / segs as f32 * TAU;
                batch.push_line(
                    ARENA_CENTER
                        + Vec3::new(a0.sin() * ARENA_RADIUS, 0.18, a0.cos() * ARENA_RADIUS),
                    ARENA_CENTER
                        + Vec3::new(a1.sin() * ARENA_RADIUS, 0.18, a1.cos() * ARENA_RADIUS),
                    [0.85, 0.70, 0.32, 0.85],
                );
            }
            // Recent swept blade arcs.
            for &(a, b) in &state.debug_sweep_samples {
                batch.push_line(a, b, [1.0, 0.92, 0.30, 1.0]);
            }
        }
        // Selected entity glowing cyan/gold 3D AABB wireframe!
        if has_selection
            && let Some(idx) = state.editor.selected_index
            && let Some(prop) = state.editor.props.get(idx)
        {
            let (min, max) = prop.world_aabb();
            let pad = Vec3::splat(0.14);
            batch.push_aabb(min, max, [0.10, 0.98, 1.0, 1.0]);
            batch.push_aabb(min - pad, max + pad, [1.0, 0.86, 0.24, 0.96]);
        }
        Some(batch)
    } else {
        None
    };

    // 15. Projected 2D Lock-On reticle coordinates normalized `[0..1, 0..1]`.
    let lock_on_reticle = state.camera_rig.locked_target_id.and_then(|id| {
        let target_world = if id == 1 && !state.boss.defeated {
            state.boss.position + Vec3::new(0.0, 2.65, 0.0)
        } else {
            state
                .sentinels
                .iter()
                .find(|s| s.alive && s.lock_id == id)
                .map(|s| s.position + Vec3::new(0.0, 1.25, 0.0))?
        };
        project_to_screen_norm(&camera, aspect, target_world)
    });

    // 16. Build dark-fantasy `GameHudFrame`.
    let (banner_text, banner_color_rgba, banner_alpha) = match &state.banner {
        Some(b) => {
            let alpha = state.forced_banner_alpha.unwrap_or_else(|| {
                let fade_in = (b.age / 0.35).clamp(0.0, 1.0);
                let fade_out = ((b.duration - b.age) / 0.55).clamp(0.0, 1.0);
                fade_in.min(fade_out)
            });
            (Some(b.text.clone()), b.color_rgba, alpha)
        }
        None => (None, [1.0, 0.84, 0.42, 1.0], 0.0),
    };

    let show_boss_bar = !state.hide_boss_bar_override && state.boss.engaged && !state.boss.defeated;
    let controls_lines = vec![
        "WASD Move   Shift Boost   Space/V Up/Down   Roll".into(),
        "M World Atlas   X Steed/Flight   T Auto-Tour   G Grace".into(),
        "1/2/3 Weapon   F Skill   LMB Slash   C Parry   E Interact".into(),
        "F1 Studio Editor   F2 Reload AI   F3 Mood   F5 NavMesh".into(),
    ];

    // Find nearest macro landmark for telemetry readout.
    let mut nearest_lm = ("", f64::INFINITY);
    for lm in &MACRO_LANDMARKS {
        let d = (state.player_world_pos.x - lm.xz[0]).hypot(state.player_world_pos.z - lm.xz[1]);
        if d < nearest_lm.1 {
            nearest_lm = (lm.name, d);
        }
    }
    let world_telemetry = Some(WorldTelemetryHud {
        region_name: state.current_region.display_name().to_owned(),
        world_coords_m: [
            state.player_world_pos.x,
            state.player_world_pos.y,
            state.player_world_pos.z,
        ],
        world_area_km2: WORLD_AREA_KM2 as f32,
        travel_mode_label: state.travel_mode.label().to_owned(),
        active_cells: state.prop_streamer.active_cell_count(),
        total_cells: TOTAL_WORLD_CELLS,
        terrain_triangles: state.clipmap.total_triangles(),
        visible_landmarks: MACRO_LANDMARKS.len() as u32,
        auto_tour_active: state.auto_tour_active,
        nearest_landmark: format!("{} ({:.1} km)", nearest_lm.0, nearest_lm.1 / 1000.0),
    });

    let world_atlas = Some({
        let mut markers = Vec::with_capacity(GRACE_WAYPOINTS.len() + MACRO_LANDMARKS.len());
        for (idx, wp) in GRACE_WAYPOINTS.iter().enumerate() {
            let elev = state.grace_ground_ys[idx];
            markers.push(WorldMapMarker {
                id: wp.id.to_owned(),
                label: wp.name.to_owned(),
                region: wp.region.display_name().to_owned(),
                norm_xz: world_to_norm_xz(wp.xz[0], wp.xz[1]),
                elevation_m: elev as f32,
                kind: WorldMarkerKind::FastTravel,
            });
        }
        for (idx, lm) in MACRO_LANDMARKS.iter().enumerate() {
            let elev = state.landmark_base_ys[idx];
            markers.push(WorldMapMarker {
                id: lm.id.to_owned(),
                label: lm.name.to_owned(),
                region: lm.region.display_name().to_owned(),
                norm_xz: world_to_norm_xz(lm.xz[0], lm.xz[1]),
                elevation_m: elev as f32,
                kind: WorldMarkerKind::Landmark,
            });
        }
        WorldAtlasHud {
            open: state.world_atlas_open,
            world_title: "THE ASHEN REACH".to_owned(),
            world_subtitle: "24.6 km × 24.6 km • 604 km² Seoul-Scale Open World • 9 Sites of Grace"
                .to_owned(),
            span_meters: WORLD_SPAN_M as f32,
            area_km2: WORLD_AREA_KM2 as f32,
            player_norm_xz: world_to_norm_xz(state.player_world_pos.x, state.player_world_pos.z),
            player_yaw_rad: state.player_yaw,
            river_polyline_norm: SeoulScaleWorldField::river_polyline_norm(96),
            markers,
            active_travel_mode: state.travel_mode as u8,
            auto_tour_active: state.auto_tour_active,
        }
    });

    let mut status_badges = state.pending_status_badges.clone();
    if state.open_world_vista_mode {
        let f = state.distant_forest.receipt();
        if f.catalog_tiles_ready < f.catalog_tiles_total {
            status_badges.push(format!(
                "Forest {}/{}",
                f.catalog_tiles_ready, f.catalog_tiles_total
            ));
        }
    }
    let hud = GameHudFrame {
        hp: state.player_fighter.hp,
        hp_delayed: state.player_hp_delayed,
        max_hp: state.player_fighter.max_hp,
        fp: state.player_fp,
        max_fp: state.player_max_fp,
        stamina: state.player_fighter.stamina,
        max_stamina: state.player_fighter.max_stamina,
        consumable_charges: state.flasks,
        max_consumable_charges: state.max_flasks,
        currency_label: "RUNES".into(),
        currency_value: state.runes,
        equip_tier_label: format!("{:?} Load", state.player_fighter.equip_load),
        boss_name: if show_boss_bar {
            Some("ASHEN WARDEN OF THE PALE GATE".into())
        } else {
            None
        },
        boss_hp: state.boss.fighter.hp,
        boss_hp_delayed: state.boss.hp_delayed,
        boss_max_hp: state.boss.fighter.max_hp,
        boss_stance_ratio: (state.boss.fighter.stance / state.boss.fighter.max_stance.max(1.0))
            .clamp(0.0, 1.0),
        boss_phase_label: if state.boss.phase >= 2 {
            "PHASE II  •  KINDLED".into()
        } else {
            "PHASE I".into()
        },
        banner_text,
        banner_color_rgba,
        banner_alpha,
        prompt_text: state.prompt_text.clone(),
        lock_on_reticle,
        show_controls_hint: state.show_controls_hint,
        controls_lines,
        status_badges,
        world_telemetry,
        world_atlas,
    };

    BuiltSceneFrame {
        camera,
        lighting,
        draw_items,
        forest_draw_range,
        #[cfg(test)]
        stand_draw_range,
        skinned_draws,
        bone_matrices,
        ribbon_vertices,
        point_lights,
        particles: state.gpu_particles(),
        debug_lines,
        hud,
    }
}

struct CharDrawParams {
    world_pos: Vec3,
    yaw: f32,
    scale: f32,
    tint: [f32; 4],
    emissive: Option<[f32; 3]>,
    weapon_emissive: Option<[f32; 3]>,
    casts_shadow: bool,
}

fn append_pose_bones(
    out: &mut Vec<Mat4>,
    pose: &HumanoidPose,
    bind_inv: &[Mat4; HUMANOID_BONE_COUNT],
) -> u32 {
    let offset = out.len() as u32;
    let locals = [
        pose.pelvis,
        pose.torso,
        pose.head,
        pose.left_upper_arm,
        pose.left_forearm,
        pose.right_upper_arm,
        pose.right_forearm,
        pose.left_thigh,
        pose.left_shin,
        pose.right_thigh,
        pose.right_shin,
        pose.weapon_socket,
        pose.shield_socket,
        pose.cape_anchor,
    ];
    for (local, inv) in locals.iter().zip(bind_inv.iter()) {
        out.push(*local * *inv);
    }
    offset
}

fn emit_ribbon_trail(out: &mut Vec<RibbonVertex>, trail: &WeaponRibbonTrail) {
    let n = trail.samples.len();
    if n < 2 {
        return;
    }
    let sub_steps = 2_usize;
    let total_segs = (n - 1) * sub_steps;
    let mut ring = Vec::with_capacity(total_segs + 1);
    for seg in 0..n - 1 {
        let s0 = trail.samples[seg];
        let s1 = trail.samples[seg + 1];
        for k in 0..sub_steps {
            let t = k as f32 / sub_steps as f32;
            ring.push((
                s0.base_world.lerp(s1.base_world, t),
                s0.tip_world.lerp(s1.tip_world, t),
                s0.age + (s1.age - s0.age) * t,
            ));
        }
    }
    let last = trail.samples[n - 1];
    ring.push((last.base_world, last.tip_world, last.age));

    let seg_count = ring.len().saturating_sub(1);
    let max_age = trail.max_age.max(0.01);
    for i in 0..seg_count {
        let (b0, t0, a0) = ring[i];
        let (b1, t1, a1) = ring[i + 1];
        let u0 = i as f32 / seg_count as f32;
        let u1 = (i + 1) as f32 / seg_count as f32;
        let life0 = (1.0 - a0 / max_age).clamp(0.0, 1.0);
        let life1 = (1.0 - a1 / max_age).clamp(0.0, 1.0);
        let fade0 = u0.powf(0.85) * life0.sqrt();
        let fade1 = u1.powf(0.85) * life1.sqrt();

        let mix_col = |fade: f32, edge_boost: f32| -> [f32; 4] {
            let c = trail.core_color;
            let t = trail.tail_color;
            [
                t[0] + (c[0] - t[0]) * fade,
                t[1] + (c[1] - t[1]) * fade,
                t[2] + (c[2] - t[2]) * fade,
                (t[3] + (c[3] - t[3]) * fade) * edge_boost,
            ]
        };

        let c0_base = mix_col(fade0, 0.35);
        let c0_tip = mix_col(fade0, 1.0);
        let c1_base = mix_col(fade1, 0.35);
        let c1_tip = mix_col(fade1, 1.0);

        out.push(RibbonVertex {
            pos: b0.to_array(),
            uv: [u0, 0.0],
            color: c0_base,
        });
        out.push(RibbonVertex {
            pos: t0.to_array(),
            uv: [u0, 1.0],
            color: c0_tip,
        });
        out.push(RibbonVertex {
            pos: t1.to_array(),
            uv: [u1, 1.0],
            color: c1_tip,
        });
        out.push(RibbonVertex {
            pos: b0.to_array(),
            uv: [u0, 0.0],
            color: c0_base,
        });
        out.push(RibbonVertex {
            pos: t1.to_array(),
            uv: [u1, 1.0],
            color: c1_tip,
        });
        out.push(RibbonVertex {
            pos: b1.to_array(),
            uv: [u1, 0.0],
            color: c1_base,
        });
    }
}

fn push_character(
    out: &mut Vec<SceneDrawItem>,
    skinned_out: &mut Vec<SkinnedDrawItem>,
    bones_out: &mut Vec<Mat4>,
    meshes: &CharacterMeshSet,
    pose: &HumanoidPose,
    cape: Option<&SimulatedCape>,
    params: &CharDrawParams,
) {
    let root = character_root(params.world_pos, params.yaw, params.scale, pose);

    let bone_offset = append_pose_bones(bones_out, pose, &meshes.bind_pose_inv);
    skinned_out.push(SkinnedDrawItem {
        mesh: meshes.skinned_mesh,
        model: root,
        bone_offset,
        bone_count: HUMANOID_BONE_COUNT as u32,
        material_id: 0,
        color_tint: params.tint,
        emissive_boost: params.emissive.unwrap_or([0.0; 3]),
    });

    out.push(SceneDrawItem {
        mesh: meshes.weapon,
        model: root * pose.weapon_socket,
        tint: params.tint,
        emissive_override: params.weapon_emissive.or(params.emissive),
        casts_shadow: params.casts_shadow,
        material_id: meshes.weapon_material_id,
    });
    if let Some(shield_mesh) = meshes.shield {
        out.push(SceneDrawItem {
            mesh: shield_mesh,
            model: root * pose.shield_socket,
            tint: params.tint,
            emissive_override: params.emissive,
            casts_shadow: params.casts_shadow,
            material_id: meshes.shield_material_id,
        });
    }

    // Single two-sided pleated cloth cape skinned over simulated Verlet strands in local space.
    if let Some(cape) = cape {
        let origin = root.w_axis.truncate();
        let local_origin = pose.root_offset * params.scale;
        let local_ground_y = 0.06 * params.scale;
        let cape_bones = cape.bones(local_origin, local_ground_y);
        let cape_bone_offset = bones_out.len() as u32;
        bones_out.extend(cape_bones);
        skinned_out.push(SkinnedDrawItem {
            mesh: meshes.cape_mesh,
            model: Mat4::from_translation(origin),
            bone_offset: cape_bone_offset,
            bone_count: CAPE_BONE_COUNT as u32,
            material_id: meshes.cape_material_id,
            color_tint: params.tint,
            emissive_boost: params.emissive.unwrap_or([0.0; 3]),
        });
    }
}

fn project_to_screen_norm(camera: &RenderCamera, aspect: f32, world_pos: Vec3) -> Option<[f32; 2]> {
    let vp = camera.proj_matrix(aspect) * camera.view_matrix();
    let clip = vp * world_pos.extend(1.0);
    if !clip.is_finite() || clip.w <= 0.05 {
        return None;
    }
    let ndc_x = clip.x / clip.w;
    let ndc_y = clip.y / clip.w;
    let u = ndc_x * 0.5 + 0.5;
    let v = 0.5 - ndc_y * 0.5;
    if (-0.1..=1.1).contains(&u) && (-0.1..=1.1).contains(&v) {
        Some([u.clamp(0.02, 0.98), v.clamp(0.02, 0.98)])
    } else {
        None
    }
}
