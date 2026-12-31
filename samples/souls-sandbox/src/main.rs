//! CLI runner for PlayPilot's 14-crate + `pp-cook` headless Souls vertical slice.

#![forbid(unsafe_code)]

#[cfg(feature = "headless-cook")]
use std::process::ExitCode;

#[cfg(feature = "headless-cook")]
use pp_base::{EngineError, EngineResult};
#[cfg(feature = "headless-cook")]
use souls_sandbox_core::{
    run_headless_sandbox, run_playtest_telemetry_harness, run_world_tour_smoke,
};

#[cfg(feature = "headless-cook")]
#[derive(Debug, Clone, PartialEq, Eq)]
enum RunMode {
    HeadlessSmoke,
    PlaytestTelemetry,
    WorldTourSmoke,
    #[cfg(feature = "native-demo")]
    PlayLive,
    #[cfg(feature = "native-demo")]
    RenderScreenshot {
        path: String,
        shot: String,
    },
    #[cfg(feature = "native-demo")]
    BenchFrames {
        frames: u32,
        shot: String,
    },
}

#[cfg(feature = "headless-cook")]
fn parse_mode(args: impl IntoIterator<Item = String>) -> EngineResult<RunMode> {
    let items: Vec<String> = args.into_iter().collect();
    #[cfg(feature = "native-demo")]
    let mut mode = RunMode::PlayLive;
    #[cfg(not(feature = "native-demo"))]
    let mut mode = RunMode::HeadlessSmoke;

    let mut i = 1_usize;
    while i < items.len() {
        match items[i].as_str() {
            "--headless-sim-smoke" => {
                mode = RunMode::HeadlessSmoke;
            }
            "--playtest-telemetry" => {
                mode = RunMode::PlaytestTelemetry;
            }
            "--world-tour-smoke" => {
                mode = RunMode::WorldTourSmoke;
            }
            #[cfg(feature = "native-demo")]
            "--play" => {
                mode = RunMode::PlayLive;
            }
            #[cfg(feature = "native-demo")]
            "--render-screenshot" => {
                i += 1;
                let path = items.get(i).ok_or_else(|| {
                    EngineError::InvalidArgument(
                        "--render-screenshot requires an output PNG path".into(),
                    )
                })?;
                mode = RunMode::RenderScreenshot {
                    path: path.clone(),
                    shot: "overview".to_owned(),
                };
            }
            #[cfg(feature = "native-demo")]
            "--bench-frames" => {
                i += 1;
                let count_str = items.get(i).ok_or_else(|| {
                    EngineError::InvalidArgument(
                        "--bench-frames requires a positive integer frame count".into(),
                    )
                })?;
                let frames: u32 = count_str.parse().map_err(|_| {
                    EngineError::InvalidArgument(format!(
                        "invalid frame count '{count_str}' for --bench-frames"
                    ))
                })?;
                if frames == 0 {
                    return Err(EngineError::InvalidArgument(
                        "--bench-frames count must be at least 1".into(),
                    ));
                }
                mode = RunMode::BenchFrames {
                    frames,
                    shot: "boss".to_owned(),
                };
            }
            #[cfg(feature = "native-demo")]
            "--shot" => {
                i += 1;
                let shot_name = items.get(i).ok_or_else(|| {
                    EngineError::InvalidArgument(
                        "--shot requires a preset name (overview, boss, phase2, editor, world_vista, world_atlas)".into(),
                    )
                })?;
                match &mut mode {
                    RunMode::RenderScreenshot { shot, .. } | RunMode::BenchFrames { shot, .. } => {
                        *shot = shot_name.clone();
                    }
                    _ => {
                        return Err(EngineError::InvalidArgument(
                            "--shot must follow --render-screenshot <path> or --bench-frames <N>"
                                .into(),
                        ));
                    }
                }
            }
            other => {
                return Err(EngineError::InvalidArgument(format!(
                    "unsupported argument '{other}' (expected --headless-sim-smoke, --playtest-telemetry, --world-tour-smoke, --play, --render-screenshot <path> [--shot overview|boss|phase2|editor|world_vista|world_atlas], or --bench-frames <N> [--shot ...])"
                )));
            }
        }
        i += 1;
    }
    Ok(mode)
}

#[cfg(feature = "headless-cook")]
fn main() -> ExitCode {
    let mode = match parse_mode(std::env::args()) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("souls-sandbox error: {err}");
            return ExitCode::FAILURE;
        }
    };

    if mode == RunMode::PlaytestTelemetry {
        let report = match run_playtest_telemetry_harness() {
            Ok(r) => r,
            Err(err) => {
                eprintln!("souls-sandbox playtest-telemetry error: {err}");
                return ExitCode::FAILURE;
            }
        };
        let json = match report.to_json() {
            Ok(j) => j,
            Err(err) => {
                eprintln!("souls-sandbox playtest-telemetry serialize error: {err}");
                return ExitCode::FAILURE;
            }
        };
        println!("{json}");
        return if report.passed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    if mode == RunMode::WorldTourSmoke {
        let (first, second) = match (run_world_tour_smoke(), run_world_tour_smoke()) {
            (Ok(first), Ok(second)) => (first, second),
            (Err(err), _) | (_, Err(err)) => {
                eprintln!("souls-sandbox world-tour-smoke failed: {err}");
                return ExitCode::FAILURE;
            }
        };
        if first.digest != second.digest {
            eprintln!(
                "souls-sandbox world-tour-smoke determinism failure: run1={:#018x} run2={:#018x}",
                first.digest, second.digest
            );
            return ExitCode::FAILURE;
        }
        println!(
            "souls-sandbox world-tour-smoke ok: area_km2={:.2} span_m={:.0} regions={}/7 graces={}/9 tour_dist_km={:.2} elev_min={:.1} elev_max={:.1} max_cells={} max_props={} clipmap_tris={} max_origin_err_m={:.2} digest={:#018x}",
            first.area_km2,
            first.span_m,
            first.regions_visited,
            first.graces_checked,
            first.tour_distance_km,
            first.elev_min_m,
            first.elev_max_m,
            first.max_active_cells,
            first.max_streamed_props,
            first.clipmap_tris,
            first.max_origin_err_m,
            first.digest,
        );
        return ExitCode::SUCCESS;
    }

    #[cfg(feature = "native-demo")]
    match mode {
        RunMode::PlaytestTelemetry | RunMode::WorldTourSmoke => return ExitCode::SUCCESS,
        RunMode::PlayLive => {
            return match souls_sandbox_core::game::run_live_demo() {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("souls-sandbox error: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        RunMode::RenderScreenshot { path, shot } => {
            let parsed_shot = match souls_sandbox_core::game::DemoShot::parse(&shot) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("souls-sandbox error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            return match souls_sandbox_core::game::render_demo_screenshot(&path, parsed_shot) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("souls-sandbox error: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        RunMode::BenchFrames { frames, shot } => {
            let parsed_shot = match souls_sandbox_core::game::DemoShot::parse(&shot) {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("souls-sandbox error: {err}");
                    return ExitCode::FAILURE;
                }
            };
            return match souls_sandbox_core::game::run_bench_frames(frames, parsed_shot) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("souls-sandbox error: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        RunMode::HeadlessSmoke => {}
    }
    #[cfg(not(feature = "native-demo"))]
    let _ = mode;

    let first = match run_headless_sandbox() {
        Ok(report) => report,
        Err(err) => {
            eprintln!("souls-sandbox error (run 1): {err}");
            return ExitCode::FAILURE;
        }
    };
    let second = match run_headless_sandbox() {
        Ok(report) => report,
        Err(err) => {
            eprintln!("souls-sandbox error (run 2): {err}");
            return ExitCode::FAILURE;
        }
    };

    if first.state_digest != second.state_digest {
        eprintln!(
            "souls-sandbox determinism failure: run1={:#018x} run2={:#018x}",
            first.state_digest, second.state_digest
        );
        return ExitCode::FAILURE;
    }

    println!(
        "souls-sandbox headless-sim-smoke ok: ticks={} digest={:#018x} pak_entries={} pak_crc={:#010x} parries={} stance_breaks={} guard_counters={} ripostes={} roll_evades={} swept_hits={} hot_reload={} phase2={} grace_rest={} perm_flag={} save_ok={} bloodstain_frames={} render_frames={} leaks={}",
        first.ticks_executed,
        first.state_digest,
        first.pak_entries,
        first.pak_checksum,
        first.parry_count,
        first.stance_breaks,
        first.guard_counters,
        first.ripostes,
        first.roll_evades,
        first.swept_hits,
        first.hot_reload_verified,
        first.script_phase_two_seen,
        first.grace_rested_count,
        first.permanent_flag_preserved,
        first.save_roundtrip_ok,
        first.bloodstain_frames,
        first.render_frames,
        first.rhi_leaks,
    );
    ExitCode::SUCCESS
}

#[cfg(not(feature = "headless-cook"))]
fn main() {}
