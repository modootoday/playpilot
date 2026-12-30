//! Translates live `AshenGameState` and `AshenWorldAssets` into
//! `pp_render::SceneFrameInput` and `pp_editor::GameHudFrame`.

use core::f32::consts::TAU;

use pp_anim::{HumanoidPose, SpringBoneChain, evaluate_humanoid_pose};
use pp_base::{Mat4, Quat, Vec3, Vec4};
use pp_editor::GameHudFrame;
use pp_render::{
    DebugLineBatch, HUMANOID_BONE_COUNT, MaterialAtlasId, ParticleGpu, PointLightGpu, RenderCamera,
    RibbonVertex, SceneDrawItem, SceneLightingParams, SkinnedDrawItem,
};

use crate::game::combat_live::{AshenGameState, WeaponRibbonTrail};
use crate::game::systems::WeaponKind;
use crate::game::world_builder::{
    ARENA_CENTER, ARENA_RADIUS, AshenWorldAssets, BOSS_SCALE, CharacterMeshSet, FOG_GATE_POS,
    WORLD_TREE_POS,
};

/// Owned GPU-ready frame snapshot built from [`AshenGameState`].
pub struct BuiltSceneFrame {
    pub camera: RenderCamera,
    pub lighting: SceneLightingParams,
    pub draw_items: Vec<SceneDrawItem>,
    pub skinned_draws: Vec<SkinnedDrawItem>,
    pub bone_matrices: Vec<Mat4>,
    pub ribbon_vertices: Vec<RibbonVertex>,
    pub point_lights: Vec<PointLightGpu>,
    pub particles: Vec<ParticleGpu>,
    pub debug_lines: Option<DebugLineBatch>,
    pub hud: GameHudFrame,
}

/// Builds both the 3D scene input buffers and the composed dark-fantasy HUD frame.
pub fn build_scene_frame(
    state: &AshenGameState,
    assets: &AshenWorldAssets,
    aspect: f32,
) -> BuiltSceneFrame {
    let time = state.sim_time as f32;
    let mut draw_items = Vec::with_capacity(assets.static_draws.len() + 48);
    let mut skinned_draws = Vec::with_capacity(5);
    let mut bone_matrices = Vec::with_capacity(5 * HUMANOID_BONE_COUNT);

    // 1. Terrain mesh (index 0 so sculpting replaces cleanly) using MossEarth triplanar atlas.
    draw_items.push(
        SceneDrawItem::new(assets.terrain_mesh, Mat4::IDENTITY)
            .with_material(MaterialAtlasId::MossEarth as u32),
    );

    // 2. Static ruins, cathedral, Golden World Tree, braziers embers, causeway slabs, bridge parapets.
    draw_items.extend_from_slice(&assets.static_draws);

    // 2b. Editable scene props (Grace pedestal, Floor Message rune, Golden Seed chest, pillars, braziers).
    for prop in &state.editor.props {
        draw_items.push(SceneDrawItem {
            mesh: prop.mesh,
            model: prop.model_matrix(),
            tint: [1.0, 1.0, 1.0, 1.0],
            emissive_override: prop.emissive_override,
            casts_shadow: prop.casts_shadow,
            material_id: prop.material_id,
        });
    }

    // 2c. Animated hinged lid on the Zone 2 Golden Seed Chest.
    let lid_angle = -state.chest_lid_open_t * 1.48;
    let chest_yaw = Quat::from_rotation_y((-110.0_f32).to_radians());
    let hinge_local = Vec3::new(0.0, 0.62, 0.44);
    let lid_model = Mat4::from_rotation_translation(chest_yaw, assets.chest_pos)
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

    // 3. Site of Grace shimmering golden flame core.
    let grace_bob = (time * 3.1).sin() * 0.08;
    let grace_spin = time * 1.45;
    let grace_pulse = 0.92 + (time * 4.8).sin() * 0.14;
    draw_items.push(SceneDrawItem {
        mesh: assets.grace_flame_mesh,
        model: Mat4::from_scale_rotation_translation(
            Vec3::splat(grace_pulse),
            Quat::from_rotation_y(grace_spin),
            assets.grace_flame_pos + Vec3::new(0.0, grace_bob, 0.0),
        ),
        tint: [1.0, 0.92, 0.65, 1.0],
        emissive_override: Some([3.6, 2.35, 0.58]),
        casts_shadow: false,
        material_id: 0,
    });

    // 4. Shimmering golden Fog Gate wall.
    if state.fog_gate_active {
        let fg_pulse = 0.90 + (time * 2.4).sin() * 0.12;
        draw_items.push(SceneDrawItem {
            mesh: assets.fog_gate_mesh,
            model: assets.fog_gate_model,
            tint: [0.95, 0.82, 0.45, 0.55],
            emissive_override: Some([1.15 * fg_pulse, 0.78 * fg_pulse, 0.24 * fg_pulse]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 5. Dropped crimson Bloodstain shard.
    if let Some(bs) = &state.bloodstain {
        let bs_pulse = 0.85 + (time * 4.2).sin() * 0.25;
        draw_items.push(SceneDrawItem {
            mesh: assets.bloodstain_mesh,
            model: Mat4::from_rotation_translation(Quat::from_rotation_y(time * 1.2), bs.position),
            tint: [1.0, 0.22, 0.18, 1.0],
            emissive_override: Some([4.6 * bs_pulse, 0.38 * bs_pulse, 0.24 * bs_pulse]),
            casts_shadow: false,
            material_id: 0,
        });
    }

    // 6. Translucent crimson Bloodstain phantom ghost replay.
    if let Some(ghost_pos) = state.ghost_pos {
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
                world_pos: ghost_pos,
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
    push_character(
        &mut draw_items,
        &mut skinned_draws,
        &mut bone_matrices,
        &active_player_meshes,
        &player_pose,
        Some(&state.player_cape),
        &CharDrawParams {
            world_pos: state.player_pos,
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

    // 8. Two patrolling Hollow Sentinels + taller bronze-silver Pale Bridge Captain!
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
                world_pos: s.position,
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
            world_pos: state.boss.position,
            yaw: state.boss.yaw,
            scale: BOSS_SCALE,
            tint: b_tint,
            emissive: b_em,
            weapon_emissive: blade_em,
            casts_shadow: !state.boss.defeated,
        },
    );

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
    interactors[icount] = [
        state.player_pos.x,
        state.player_pos.y + 0.3,
        state.player_pos.z,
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

    let camera = RenderCamera {
        position: state.camera_pos,
        target: state.camera_target,
        up: Vec3::Y,
        fov_y_rad: state.fov_y_rad,
        near: 0.2,
        far: 450.0,
    };

    let lighting = SceneLightingParams {
        atmosphere: state.current_atm,
        color_grading: state.active_grading,
        bloom_threshold: 0.82,
        bloom_intensity: state.bloom_intensity,
        height_fog_falloff: 0.062,
        time_sec: time,
        interactors,
        interactor_count: icount,
        enable_ssao: state.studio.enable_ssao,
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
                state.player_pos,
                state.player_pos + Vec3::new(0.0, 1.8, 0.0),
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
        "WASD Move   Shift Sprint   Space Roll".into(),
        "1/2/3 Weapon   F Skill   LMB Slash / Riposte".into(),
        "RMB Heavy   C Parry   V Block   R Flask   E Interact".into(),
        "F1 Studio Editor   F2 Reload AI   F3 Mood   F5 NavMesh".into(),
    ];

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
        status_badges: state.pending_status_badges.clone(),
    };

    BuiltSceneFrame {
        camera,
        lighting,
        draw_items,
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
    cape: Option<&SpringBoneChain>,
    params: &CharDrawParams,
) {
    let root = Mat4::from_scale_rotation_translation(
        Vec3::splat(params.scale),
        Quat::from_rotation_y(params.yaw),
        params.world_pos + pose.root_offset * params.scale,
    );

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

    // Grounded Verlet cape ribbon anchored directly onto the torso shoulder/back collar.
    if let Some(chain) = cape {
        let nodes = chain.positions();
        let collar_world = (root * pose.torso).transform_point3(Vec3::new(0.0, 0.42, 0.185));
        let back_hint = Quat::from_rotation_y(params.yaw) * Vec3::Z;
        let ground_y = params.world_pos.y + 0.08;
        let count = nodes.len();
        let mut anchored = Vec::with_capacity(count);
        for (i, &n) in nodes.iter().enumerate() {
            if i == 0 {
                anchored.push(collar_world);
            } else {
                // Blend each hanging node smoothly behind the torso collar to eliminate floating gaps.
                let delta_from_orig = n - nodes[0];
                let mut p = collar_world + delta_from_orig;
                p.y = p.y.max(ground_y);
                anchored.push(p);
            }
        }
        for (idx, pair) in anchored.windows(2).enumerate() {
            let a = pair[0];
            let b = pair[1];
            let mid = (a + b) * 0.5;
            let delta = b - a;
            let len = delta.length().max(0.08);
            let dir = delta / len;
            let rot = align_neg_y(dir, back_hint);
            let t = idx as f32 / (count.saturating_sub(2).max(1)) as f32;
            let flare = 0.78 + t * 0.42;
            let model = Mat4::from_scale_rotation_translation(
                Vec3::new(
                    flare * params.scale * 0.88,
                    (len / 0.28).clamp(0.55, 2.0),
                    1.0,
                ),
                rot,
                mid,
            );
            out.push(SceneDrawItem {
                mesh: meshes.cape_segment,
                model,
                tint: params.tint,
                emissive_override: params.emissive,
                casts_shadow: params.casts_shadow,
                material_id: meshes.cape_material_id,
            });
        }
    }
}

fn align_neg_y(dir: Vec3, back_hint: Vec3) -> Quat {
    let down = if dir.length_squared() > 1e-6 && dir.is_finite() {
        dir.normalize()
    } else {
        Vec3::NEG_Y
    };
    let up = -down;
    let mut right = up.cross(back_hint);
    if right.length_squared() < 1e-6 {
        right = up.cross(Vec3::X);
    }
    let right = right.normalize_or(Vec3::X);
    let back = right.cross(up).normalize_or(Vec3::Z);
    let m = Mat4::from_cols(right.extend(0.0), up.extend(0.0), back.extend(0.0), Vec4::W);
    let q = Quat::from_mat4(&m);
    if q.is_finite() && q.length_squared() > 1e-6 {
        q.normalize()
    } else {
        Quat::IDENTITY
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
