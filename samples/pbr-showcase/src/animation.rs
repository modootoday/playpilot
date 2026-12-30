//! Animation sheets of the procedural knight, each with a measurement of what it shows.

use std::f32::consts::{FRAC_PI_2, PI};
use std::path::Path;

use pp_anim::{
    AnimClipDef, AnimCondition, AnimGraph, AnimStateDef, AnimTransition, CombatAnimPoseKind,
    HumanoidPose, blend_poses, evaluate_humanoid_pose, gait_cycles_per_second,
};
use pp_base::{EngineResult, Mat4, Vec3};
use pp_render::{
    AtmosphereParams, EnvironmentMood, MaterialAtlasId, RenderCamera, SceneDrawItem,
    SceneFrameInput, SceneLightingParams, build_box_mesh,
};

use crate::knight::{FrameDraws, Knight, KnightMeshes, STEP_SEC, Stance};
use crate::lookdev::{Lookdev, camera, neutral};

/// Attacks with the phase that shows their silhouette best.
const ATTACKS: [(CombatAnimPoseKind, f32); 5] = [
    (CombatAnimPoseKind::LightSlash, 0.42),
    (CombatAnimPoseKind::HeavyCleave, 0.34),
    (CombatAnimPoseKind::GuardCounter, 0.50),
    (CombatAnimPoseKind::Riposte, 0.50),
    (CombatAnimPoseKind::DelayedWindup, 0.45),
];
/// Defensive and expressive stances.
const STANCES: [(CombatAnimPoseKind, f32); 5] = [
    (CombatAnimPoseKind::Idle, 0.25),
    (CombatAnimPoseKind::ShieldRaise, 0.50),
    (CombatAnimPoseKind::Parry, 0.45),
    (CombatAnimPoseKind::Phase2Roar, 0.50),
    (CombatAnimPoseKind::KneelRest, 0.50),
];
/// Pictures taken across one gait cycle or transition.
const STROBES: usize = 7;
/// Seconds simulated before a picture, letting the cloth settle.
const SETTLE_SEC: f32 = 2.0;
/// Wind accelerations of the cape sheet in meters per second squared.
const WINDS: [f32; 4] = [0.0, 3.0, 8.0, 16.0];
const WALK_SPEED: f32 = 1.5;
const SPRINT_SPEED: f32 = 5.6;
/// Seconds at which the crossfade sheet starts each transition.
const TRIGGERS: [(f32, &str); 2] = [(0.3, "run"), (0.9, "attack")];
/// Rise and run of the stairs.
const STAIR: [f32; 2] = [0.17, 0.32];
const STAIR_COUNT: usize = 7;
/// Ankle height of a foot standing flat.
const ANKLE_HEIGHT: f32 = 0.04;
/// Heading along positive X, across the camera.
const RIGHTWARD: f32 = -FRAC_PI_2;

fn flat(_x: f32, _z: f32) -> f32 {
    0.0
}

fn steps(seconds: f32) -> usize {
    (seconds / STEP_SEC).round() as usize
}

fn pose(kind: CombatAnimPoseKind, phase: f32, speed: f32) -> HumanoidPose {
    evaluate_humanoid_pose(kind, phase, speed, 0.0, [0.0; 2])
}

/// Horizontal position of picture `index` out of `count`, spaced around the center.
fn slot(index: usize, count: usize, spacing: f32) -> f32 {
    (index as f32 - (count - 1) as f32 * 0.5) * spacing
}

/// Key light from the camera side, so armor and cloth read clearly.
fn studio() -> SceneLightingParams {
    neutral(AtmosphereParams {
        sun_direction: Vec3::new(-0.62, 0.62, 0.55).normalize(),
        sun_intensity: 3.6,
        fog_density: 0.008,
        ..AtmosphereParams::from_mood(EnvironmentMood::Twilight)
    })
}

fn shoot(
    stage: &mut Lookdev,
    file: &str,
    details: &str,
    camera: RenderCamera,
    frame: &FrameDraws,
) -> EngineResult<()> {
    stage.shoot(
        file,
        details,
        &SceneFrameInput {
            camera,
            lighting: studio(),
            draw_items: &frame.items,
            skinned_draws: &frame.skinned,
            bone_matrices: &frame.bones,
            ..SceneFrameInput::default()
        },
    )
}

/// Plays each pose from idle up to its phase, so inertia and cloth are in motion.
fn pose_sheet(
    stage: &mut Lookdev,
    meshes: &KnightMeshes,
    file: &str,
    poses: &[(CombatAnimPoseKind, f32)],
) -> EngineResult<()> {
    let mut frame = stage.frame();
    for (index, (kind, phase)) in poses.iter().enumerate() {
        let stance = Stance {
            position: Vec3::new(slot(index, poses.len(), 2.1), 0.0, 0.0),
            yaw: PI + 0.55,
        };
        let rest = pose(CombatAnimPoseKind::Idle, 0.0, 0.0);
        let mut knight = Knight::new(rest, stance, Vec3::new(1.5, 0.0, 0.0), true)?;
        for _ in 0..steps(SETTLE_SEC) {
            knight.step(&rest, stance, flat);
        }
        knight.begin_transition();
        let play = steps(*phase).max(1);
        for step in 1..=play {
            let at = phase * step as f32 / play as f32;
            knight.step(&pose(*kind, at, 0.0), stance, flat);
        }
        meshes.draw(&knight, Vec3::ZERO, &mut frame);
    }
    let names: Vec<_> = poses.iter().map(|(kind, _)| format!("{kind:?}")).collect();
    shoot(
        stage,
        file,
        &format!("poses={}", names.join(",")),
        camera(Vec3::new(0.0, 1.9, 9.6), Vec3::new(0.0, 1.05, 0.0), 34.0),
        &frame,
    )
}

/// The guard stance from both sides, close enough to judge the visor and the gauntlets.
fn portrait_sheet(stage: &mut Lookdev, meshes: &KnightMeshes) -> EngineResult<()> {
    let mut frame = stage.frame();
    for (x, yaw) in [(-0.62, PI + 0.75), (0.62, PI - 0.55)] {
        let stance = Stance {
            position: Vec3::X * x,
            yaw,
        };
        let rest = pose(CombatAnimPoseKind::Idle, 0.25, 0.0);
        let mut knight = Knight::new(rest, stance, Vec3::new(1.5, 0.0, 0.0), true)?;
        for _ in 0..steps(SETTLE_SEC) {
            knight.step(&rest, stance, flat);
        }
        meshes.draw(&knight, Vec3::ZERO, &mut frame);
    }
    shoot(
        stage,
        "anim_portrait.png",
        "pose=Idle views=2",
        camera(Vec3::new(0.0, 1.55, 3.3), Vec3::new(0.0, 1.36, 0.0), 30.0),
        &frame,
    )
}

/// One gait cycle seen from the side, sampled while running over the ground.
fn gait_sheet(
    stage: &mut Lookdev,
    meshes: &KnightMeshes,
    file: &str,
    kind: CombatAnimPoseKind,
    speed: f32,
) -> EngineResult<()> {
    let rate = gait_cycles_per_second(kind, speed);
    let mut stance = Stance {
        position: Vec3::ZERO,
        yaw: RIGHTWARD,
    };
    let mut knight = Knight::new(pose(kind, 0.0, speed), stance, Vec3::ZERO, true)?;
    let mut frame = stage.frame();
    let mut phase = 0.0_f32;
    let mut taken = 0;
    for step in 0.. {
        if taken == STROBES {
            break;
        }
        let due = SETTLE_SEC + taken as f32 / (STROBES as f32 * rate);
        if step as f32 * STEP_SEC >= due {
            let shift = Vec3::X * (slot(taken, STROBES, 1.75) - stance.position.x);
            meshes.draw(&knight, shift, &mut frame);
            taken += 1;
        }
        stance.position += stance.forward() * (speed * STEP_SEC);
        phase = (phase + rate * STEP_SEC).fract();
        knight.step(&pose(kind, phase, speed), stance, flat);
    }
    shoot(
        stage,
        file,
        &format!("gait={kind:?} speed_mps={speed} cycles_per_sec={rate:.2}"),
        camera(Vec3::new(0.0, 1.5, 10.6), Vec3::new(0.0, 1.0, 0.0), 34.0),
        &frame,
    )
}

/// Idle, sprint, and slash states with the crossfades between them.
fn locomotion_graph(crossfade_sec: f32) -> EngineResult<AnimGraph> {
    let mut graph = AnimGraph::new();
    for (name, duration, looping) in [
        ("Idle", 2.4, true),
        (
            "Sprint",
            1.0 / gait_cycles_per_second(CombatAnimPoseKind::Sprint, SPRINT_SPEED),
            true,
        ),
        ("LightSlash", 0.7, false),
    ] {
        graph.add_state(AnimStateDef::new(
            name,
            AnimClipDef::new(name, duration, looping)?,
        )?)?;
    }
    graph.set_initial_state("Idle")?;
    for (from, to, trigger) in [
        ("Idle", "Sprint", "run"),
        ("Sprint", "LightSlash", "attack"),
    ] {
        graph.add_transition(
            AnimTransition::new(from, to, crossfade_sec)?
                .with_condition(AnimCondition::Trigger(trigger.into())),
        )?;
    }
    Ok(graph)
}

/// Evaluates every state contributing to `graph` and blends the results.
fn sample(graph: &AnimGraph) -> Option<HumanoidPose> {
    let layers: Vec<_> = graph
        .sample_layers()
        .iter()
        .map(|layer| {
            let (kind, speed) = match layer.clip_id.as_str() {
                "Sprint" => (CombatAnimPoseKind::Sprint, SPRINT_SPEED),
                "LightSlash" => (CombatAnimPoseKind::LightSlash, 0.0),
                _ => (CombatAnimPoseKind::Idle, 0.0),
            };
            (pose(kind, layer.normalized_time, speed), layer.weight)
        })
        .collect();
    blend_poses(&layers)
}

/// Plays idle, sprint, slash and returns the pose of every step.
fn play_combo(crossfade_sec: f32) -> EngineResult<Vec<HumanoidPose>> {
    let mut graph = locomotion_graph(crossfade_sec)?;
    let mut poses = Vec::new();
    for step in 0..steps(1.3) {
        for (_, trigger) in TRIGGERS.iter().filter(|(at, _)| step == steps(*at)) {
            graph.fire_trigger(*trigger);
        }
        graph.update(STEP_SEC);
        poses.extend(sample(&graph));
    }
    Ok(poses)
}

/// Longest distance any joint moves in one step at the moment either transition starts.
fn largest_jump(poses: &[HumanoidPose]) -> f32 {
    TRIGGERS
        .iter()
        .filter_map(|(at, _)| poses.get(steps(*at) - 1..=steps(*at)))
        .flat_map(|pair| {
            let [before, after] = [pair[0].joints(), pair[1].joints()];
            std::array::from_fn::<_, 14, _>(|i| {
                (after[i].w_axis - before[i].w_axis).truncate().length()
            })
        })
        .fold(0.0, f32::max)
}

/// Two crossfades driven by the animation graph, sampled at equal intervals.
fn crossfade_sheet(stage: &mut Lookdev, meshes: &KnightMeshes) -> EngineResult<()> {
    let faded = play_combo(0.2)?;
    let cut = largest_jump(&play_combo(0.0)?);
    let smooth = largest_jump(&faded);
    let stance = Stance {
        position: Vec3::ZERO,
        yaw: PI + 0.75,
    };
    let mut frame = stage.frame();
    let mut knight = Knight::new(faded[0], stance, Vec3::new(1.5, 0.0, 0.0), false)?;
    for (step, target) in faded.iter().enumerate() {
        knight.step(target, stance, flat);
        let first = steps(TRIGGERS[0].0);
        let interval = (faded.len() - 1 - first) / (STROBES - 1);
        if step >= first && (step - first).is_multiple_of(interval) {
            let index = (step - first) / interval;
            if index < STROBES {
                let shift = Vec3::X * slot(index, STROBES, 1.75);
                meshes.draw(&knight, shift, &mut frame);
            }
        }
    }
    shoot(
        stage,
        "anim_crossfade.png",
        &format!(
            "graph=Idle>Sprint>LightSlash joint_step_at_switch_m hard_cut={cut:.3} crossfade={smooth:.3}"
        ),
        camera(Vec3::new(0.0, 1.7, 10.6), Vec3::new(0.0, 1.0, 0.0), 34.0),
        &frame,
    )
}

/// Height of the stairs starting at `origin` and climbing along positive X.
fn stair_height(origin: f32, x: f32) -> f32 {
    let step = ((x - origin) / STAIR[1]).floor();
    step.clamp(-1.0, STAIR_COUNT as f32 - 1.0) * STAIR[0] + STAIR[0]
}

/// Largest distance between a foot and the step below it.
fn foot_error(knight: &Knight, origin: f32) -> f32 {
    knight
        .ankles()
        .map(|ankle| (ankle.y - ANKLE_HEIGHT - stair_height(origin, ankle.x)).abs())
        .into_iter()
        .fold(0.0, f32::max)
}

/// The same stride on stairs, raw on the left and with foot placement on the right.
fn stairs_sheet(stage: &mut Lookdev, meshes: &KnightMeshes) -> EngineResult<()> {
    let mut frame = stage.frame();
    let mut errors = [0.0_f32; 2];
    for (slot, origin) in [-3.2, 0.7].into_iter().enumerate() {
        for step in 0..STAIR_COUNT {
            let height = (step + 1) as f32 * STAIR[0];
            let block = build_box_mesh(
                Vec3::new(STAIR[1] * 0.5, height * 0.5, 0.9),
                [0.34, 0.32, 0.30, 1.0],
                0.75,
                0.0,
                [0.0; 3],
            );
            let at = Vec3::new(origin + (step as f32 + 0.5) * STAIR[1], height * 0.5, 0.0);
            let mesh = stage.upload(&block)?;
            frame.items.push(
                SceneDrawItem::new(mesh, Mat4::from_translation(at))
                    .with_material(MaterialAtlasId::WeatheredStone as u32),
            );
        }
        for (x, phase) in [(0.72, 0.0), (1.72, 0.5)] {
            let x = origin + x;
            let stance = Stance {
                position: Vec3::new(x, stair_height(origin, x), 0.0),
                yaw: RIGHTWARD,
            };
            let stride = pose(CombatAnimPoseKind::Walk, phase, WALK_SPEED);
            let mut knight = Knight::new(stride, stance, Vec3::ZERO, slot == 1)?;
            for _ in 0..steps(SETTLE_SEC) {
                knight.step(&stride, stance, |x, _| stair_height(origin, x));
            }
            errors[slot] = errors[slot].max(foot_error(&knight, origin));
            meshes.draw(&knight, Vec3::ZERO, &mut frame);
        }
    }
    shoot(
        stage,
        "anim_stairs_ik.png",
        &format!(
            "largest_foot_error_m raw={:.3} placed={:.3}",
            errors[0], errors[1]
        ),
        camera(Vec3::new(-0.2, 1.7, 7.8), Vec3::new(-0.1, 1.2, 0.0), 36.0),
        &frame,
    )
}

/// Total distance both feet slide while they carry weight during a change of speed.
fn foot_slide(lock_feet: bool) -> EngineResult<f32> {
    let mut stance = Stance {
        position: Vec3::ZERO,
        yaw: RIGHTWARD,
    };
    let kind = CombatAnimPoseKind::Walk;
    let mut knight = Knight::new(pose(kind, 0.0, 1.0), stance, Vec3::ZERO, lock_feet)?;
    let mut phase = 0.0_f32;
    let mut slide = 0.0;
    for step in 0..steps(6.0) {
        // The body speeds up and slows down while the stride keeps its average pace.
        let speed = WALK_SPEED + 0.35 * (step as f32 * STEP_SEC * 2.0).sin();
        let before = knight.ankles();
        stance.position += stance.forward() * (speed * STEP_SEC);
        phase = (phase + gait_cycles_per_second(kind, WALK_SPEED) * STEP_SEC).fract();
        knight.step(&pose(kind, phase, WALK_SPEED), stance, flat);
        for (from, to) in before.into_iter().zip(knight.ankles()) {
            // A foot above this clearance is still swinging toward its next step.
            if from.y.max(to.y) < ANKLE_HEIGHT + 0.0005 {
                slide += (to - from).with_y(0.0).length();
            }
        }
    }
    Ok(slide)
}

/// Knights seen from behind in four strengths of crosswind.
fn wind_sheet(stage: &mut Lookdev, meshes: &KnightMeshes) -> EngineResult<()> {
    let mut frame = stage.frame();
    let mut hems = Vec::with_capacity(WINDS.len());
    for (index, wind) in WINDS.into_iter().enumerate() {
        let x = slot(index, WINDS.len(), 2.2) - 0.3;
        let stance = Stance {
            position: Vec3::new(x, 0.0, 0.0),
            yaw: 0.25,
        };
        let rest = pose(CombatAnimPoseKind::Idle, 0.0, 0.0);
        let mut knight = Knight::new(rest, stance, Vec3::new(wind, 0.0, 0.0), true)?;
        for step in 0..steps(SETTLE_SEC) {
            let phase = (step as f32 * STEP_SEC / 2.4).fract();
            knight.step(&pose(CombatAnimPoseKind::Idle, phase, 0.0), stance, flat);
        }
        hems.push(format!("{:.2}", knight.hem().x - x));
        meshes.draw(&knight, Vec3::ZERO, &mut frame);
    }
    shoot(
        stage,
        "anim_cape_wind.png",
        &format!("wind_mps2={WINDS:?} hem_offset_m={}", hems.join(",")),
        camera(Vec3::new(0.0, 1.7, 7.4), Vec3::new(0.0, 1.0, 0.0), 36.0),
        &frame,
    )
}

/// Renders every animation sheet into `out_dir`.
pub(crate) fn render_animation(out_dir: &str) -> EngineResult<()> {
    let mut stage = Lookdev::new(Path::new(out_dir), "anim")?;
    let meshes = KnightMeshes::upload(stage.renderer())?;
    portrait_sheet(&mut stage, &meshes)?;
    pose_sheet(&mut stage, &meshes, "anim_attacks.png", &ATTACKS)?;
    pose_sheet(&mut stage, &meshes, "anim_stances.png", &STANCES)?;
    for (file, kind, speed) in [
        ("anim_walk.png", CombatAnimPoseKind::Walk, WALK_SPEED),
        ("anim_sprint.png", CombatAnimPoseKind::Sprint, SPRINT_SPEED),
    ] {
        gait_sheet(&mut stage, &meshes, file, kind, speed)?;
    }
    crossfade_sheet(&mut stage, &meshes)?;
    stairs_sheet(&mut stage, &meshes)?;
    wind_sheet(&mut stage, &meshes)?;
    println!(
        "anim foot slide over 6 s of uneven walking: raw_m={:.3} locked_m={:.3}",
        foot_slide(false)?,
        foot_slide(true)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfades_remove_the_pop_of_a_hard_cut() {
        let cut = largest_jump(&play_combo(0.0).expect("graph builds"));
        let faded = largest_jump(&play_combo(0.2).expect("graph builds"));
        assert!(faded < cut * 0.6, "crossfade {faded} against cut {cut}");
    }

    #[test]
    fn foot_locking_removes_most_sliding() {
        let raw = foot_slide(false).expect("knight builds");
        let locked = foot_slide(true).expect("knight builds");
        assert!(locked < raw * 0.1, "locked {locked} against raw {raw}");
    }
}
