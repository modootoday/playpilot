//! CLI runner for PlayPilot's 14-crate + `pp-cook` headless Souls vertical slice.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use pp_base::{EngineError, EngineResult};
use souls_sandbox::run_headless_sandbox;

fn parse_mode(args: impl IntoIterator<Item = String>) -> EngineResult<()> {
    for arg in args.into_iter().skip(1) {
        match arg.as_str() {
            "--headless-sim-smoke" => {}
            other => {
                return Err(EngineError::InvalidArgument(format!(
                    "unsupported argument '{other}' (expected --headless-sim-smoke or no arguments)"
                )));
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(err) = parse_mode(std::env::args()) {
        eprintln!("souls-sandbox error: {err}");
        return ExitCode::FAILURE;
    }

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
