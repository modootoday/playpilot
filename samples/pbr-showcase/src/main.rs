//! Headless PBR showcase validating PlayPilot's M3 RHI, render graph,
//! atmosphere mood interpolation, transactional shader hot reload, IO seams,
//! and studio editor telemetry view models.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::process::ExitCode;

use pp_assets::AssetId;
use pp_base::{EngineError, EngineResult, FrameStats};
use pp_editor::{
    EditorSession, HotReloadKind, HotReloadMonitor, ProfilerHistory, RenderGraphInspector,
    RenderGraphPassView,
};
use pp_io::{ActionMap, HeadlessPlatformHal, PlatformHal};
use pp_render::{
    AtmosphereParams, BloomParams, ColorGradingPreset, CompiledGraph, EnvironmentMood,
    FrameRenderConfig, ShaderRegistry, VolumetricFogParams, build_aaa_frame_graph,
    interpolate_mood,
};
use pp_rhi::{NullRhiBackend, RhiShaderStage};

const VIEWPORT_WIDTH: u32 = 1920;
const VIEWPORT_HEIGHT: u32 = 1080;
const FRAME_COUNT: u64 = 3;
const PBR_SHADER_ID: &str = "shaders/pbr_showcase.wgsl";

const INITIAL_SHADER_WGSL: &str = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.92, 0.74, 0.42, 1.0);
}
"#;

const UPDATED_SHADER_WGSL: &str = r#"
@fragment
fn fs_main() -> @location(0) vec4<f32> {
    return vec4<f32>(0.96, 0.80, 0.48, 1.0);
}
"#;

/// Summary metrics emitted by a headless showcase smoke run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SmokeSummary {
    frames: u64,
    passes: usize,
    barriers: u32,
    aliased_bytes: u64,
    saved_bytes: u64,
    shader_asset_id: AssetId,
    hot_reload_ok: usize,
    hot_reload_err: usize,
    bindings: usize,
    platform_ready: bool,
    entity_selected: bool,
}

fn build_pass_views(compiled: &CompiledGraph) -> Vec<RenderGraphPassView> {
    let pass_count = compiled.passes.len();
    let mut barrier_counts = vec![0u32; pass_count];
    for barrier in &compiled.barriers {
        if let Some(count) = barrier_counts.get_mut(barrier.before_pass) {
            *count = count.saturating_add(1);
        }
    }

    let mut transient_bytes = vec![0u64; pass_count];
    let mut slot_bounds: BTreeMap<usize, (usize, u64)> = BTreeMap::new();
    for assignment in &compiled.aliasing {
        if let Some(bytes) = transient_bytes.get_mut(assignment.first_use) {
            *bytes = bytes.saturating_add(assignment.size_bytes);
        }
        slot_bounds
            .entry(assignment.slot_index)
            .and_modify(|(first_use, max_size)| {
                if assignment.first_use < *first_use {
                    *first_use = assignment.first_use;
                }
                if assignment.size_bytes > *max_size {
                    *max_size = assignment.size_bytes;
                }
            })
            .or_insert((assignment.first_use, assignment.size_bytes));
    }

    let mut aliased_bytes = vec![0u64; pass_count];
    for (first_use, slot_size) in slot_bounds.into_values() {
        if let Some(bytes) = aliased_bytes.get_mut(first_use) {
            *bytes = bytes.saturating_add(slot_size);
        }
    }

    compiled
        .passes
        .iter()
        .map(|pass| {
            let idx = pass.exec_index;
            RenderGraphPassView::new(
                pass.name.clone(),
                barrier_counts.get(idx).copied().unwrap_or(0),
                transient_bytes.get(idx).copied().unwrap_or(0),
                aliased_bytes.get(idx).copied().unwrap_or(0),
            )
        })
        .collect()
}

fn run_headless_smoke() -> EngineResult<SmokeSummary> {
    let mut rhi = NullRhiBackend::new();
    let mut shader_registry = ShaderRegistry::new();
    let action_map = ActionMap::defaults();
    let platform = HeadlessPlatformHal::new();
    let editor_session = EditorSession::new();
    let mut profiler = ProfilerHistory::default();
    let mut inspector = RenderGraphInspector::new();
    let mut hot_reload_monitor = HotReloadMonitor::default();

    let platform_status = platform.status();
    if platform_status.initialized != 1 {
        return Err(EngineError::Internal(
            "headless platform HAL failed to initialize".into(),
        ));
    }

    let color_grading = ColorGradingPreset::ErdtreeGold;
    let config = FrameRenderConfig {
        width: VIEWPORT_WIDTH,
        height: VIEWPORT_HEIGHT,
        mood: EnvironmentMood::Twilight,
        color_grading,
        bloom: BloomParams::from_preset(color_grading),
        volumetrics: VolumetricFogParams::from_mood(EnvironmentMood::Twilight),
        ..FrameRenderConfig::default()
    };
    let compiled = build_aaa_frame_graph(&config)?;

    let twilight = AtmosphereParams::from_mood(EnvironmentMood::Twilight);
    let bloodmoon = AtmosphereParams::from_mood(EnvironmentMood::Bloodmoon);

    let denom = FRAME_COUNT.saturating_sub(1).max(1) as f32;
    for frame_index in 0..FRAME_COUNT {
        let t = frame_index as f32 / denom;
        let mood_sample = interpolate_mood(&twilight, &bloodmoon, t);
        if !mood_sample.sun_direction.is_finite() || !mood_sample.fog_density.is_finite() {
            return Err(EngineError::Internal(
                "interpolated atmosphere mood produced non-finite values".into(),
            ));
        }

        let exec_stats = compiled.execute(&mut rhi)?;
        let draw_calls = u32::try_from(exec_stats.commands_submitted).unwrap_or(u32::MAX);
        profiler.push(FrameStats {
            frame_index,
            sim_dt_ms: 1.5,
            render_dt_ms: 2.5,
            draw_calls,
            triangles: 120_000,
            entity_count: 64,
        });
        inspector.update(frame_index, build_pass_views(&compiled));
    }

    let shader_asset_id =
        shader_registry.register(PBR_SHADER_ID, INITIAL_SHADER_WGSL, RhiShaderStage::FRAGMENT)?;
    let _initial_handle = shader_registry.compile(PBR_SHADER_ID, &mut rhi)?;

    match shader_registry.hot_reload(PBR_SHADER_ID, UPDATED_SHADER_WGSL, &mut rhi) {
        Ok(true) => {
            hot_reload_monitor.record_success(PBR_SHADER_ID, HotReloadKind::Shader, 100);
        }
        Ok(false) => {
            return Err(EngineError::Internal(
                "expected valid shader hot reload to update module".into(),
            ));
        }
        Err(err) => {
            hot_reload_monitor.record_error(
                PBR_SHADER_ID,
                HotReloadKind::Shader,
                100,
                err.to_string(),
            );
            return Err(err);
        }
    }

    let active_after_valid = shader_registry
        .get_handle(PBR_SHADER_ID)
        .ok_or_else(|| EngineError::Internal("shader handle missing after valid reload".into()))?;

    match shader_registry.hot_reload(PBR_SHADER_ID, "", &mut rhi) {
        Ok(_) => {
            return Err(EngineError::Internal(
                "expected empty shader hot reload to fail".into(),
            ));
        }
        Err(err) => {
            hot_reload_monitor.record_error(
                PBR_SHADER_ID,
                HotReloadKind::Shader,
                200,
                err.to_string(),
            );
        }
    }

    let active_after_failed = shader_registry
        .get_handle(PBR_SHADER_ID)
        .ok_or_else(|| EngineError::Internal("shader handle missing after failed reload".into()))?;
    if active_after_failed != active_after_valid {
        return Err(EngineError::Internal(
            "failed shader hot reload did not preserve the active shader handle".into(),
        ));
    }

    let _destroyed = shader_registry.destroy_all(&mut rhi)?;
    rhi.assert_no_leaks()?;

    Ok(SmokeSummary {
        frames: u64::try_from(profiler.len()).unwrap_or(0),
        passes: inspector.passes().len(),
        barriers: inspector.total_barriers(),
        aliased_bytes: inspector.total_aliased_bytes(),
        saved_bytes: inspector.aliasing_savings_bytes(),
        shader_asset_id,
        hot_reload_ok: hot_reload_monitor.success_count(),
        hot_reload_err: hot_reload_monitor.error_count(),
        bindings: action_map.actions().count(),
        platform_ready: platform_status.initialized == 1,
        entity_selected: editor_session.selected().is_some(),
    })
}

fn parse_headless_mode(args: impl IntoIterator<Item = String>) -> EngineResult<()> {
    for arg in args.into_iter().skip(1) {
        match arg.as_str() {
            "--headless-smoke" => {}
            other => {
                return Err(EngineError::InvalidArgument(format!(
                    "unsupported argument '{other}' (expected --headless-smoke or no arguments)"
                )));
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(err) = parse_headless_mode(std::env::args()) {
        eprintln!("pbr-showcase error: {err}");
        return ExitCode::FAILURE;
    }

    match run_headless_smoke() {
        Ok(summary) => {
            println!(
                "pbr-showcase headless smoke ok: frames={} passes={} barriers={} aliased_bytes={} saved_bytes={} shader_asset={} hot_reload_ok={} hot_reload_err={} bindings={} platform_ready={} entity_selected={} leaks=0",
                summary.frames,
                summary.passes,
                summary.barriers,
                summary.aliased_bytes,
                summary.saved_bytes,
                summary.shader_asset_id.0,
                summary.hot_reload_ok,
                summary.hot_reload_err,
                summary.bindings,
                summary.platform_ready,
                summary.entity_selected,
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("pbr-showcase error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_smoke_succeeds_without_leaks() -> EngineResult<()> {
        let summary = run_headless_smoke()?;
        assert_eq!(summary.frames, FRAME_COUNT);
        assert!(summary.passes >= 9);
        assert!(summary.barriers > 0);
        assert!(summary.aliased_bytes > 0);
        assert!(summary.saved_bytes > 0);
        assert_eq!(summary.hot_reload_ok, 1);
        assert_eq!(summary.hot_reload_err, 1);
        assert!(summary.platform_ready);
        Ok(())
    }
}
