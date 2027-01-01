//! PlayPilot project and AI-Native Studio CLI (`new`, `inspect`, `apply`, `stage`, `cook`, `run`, `edit`, `playtest`, `studio-stdio`, `schemas`).

#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod cli {
    use std::env;
    use std::fs;
    use std::io::{self, BufRead, Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::time::{SystemTime, UNIX_EPOCH};

    use pp_assets::PakReader;
    use pp_base::{EngineError, EngineResult};
    use pp_editor::{
        AI_STUDIO_COMMAND_JSON_SCHEMA, AiStudioCommandBatch, PROJECT_MANIFEST_JSON_SCHEMA,
        ProjectRunConfig, ProjectRuntime, StudioBridgeRequest, StudioPlaytestConfig, StudioProject,
        TerrainRouteRequest, dispatch_bridge_request, query_pak_terrain_route,
        request_mutates_document,
    };
    use serde_json::json;

    const USAGE: &str = "\
PlayPilot CLI (project, cooker & AI Studio bridge)

Usage:
  playpilot new <dir> --id <slug> --name <display-name>
  playpilot inspect <dir>
  playpilot apply <dir> <batch.json>
  playpilot stage <dir> --output <staging-dir>
  playpilot cook <dir> --output <out.pppak> [--cooker <pp-cook-bin>]
  playpilot run <dir-or-pppak> [--ticks <u32>] [--stream-budget-mb <u64>] [--render-frames <u32>] [--camera <x,y,z>] [--windowed] [--render-screenshot <out.png>] [--width <u32>] [--height <u32>]
  playpilot repair-corridor-faces <input.ppfh> --output <new.ppfh> --corner <x,z> --spacing <meters> --sample-id <id> --sample-id <id> --mutable-sample-id <id> --max-face-grade <ratio> --max-cut <meters> --max-fill <meters> --max-samples <count> --max-segments <count> --max-faces <count> --max-work <count>
  playpilot audit-corridor-surface <input.ppfh> --corner <x,z> --spacing <meters> --sample-id <id> --sample-id <id> [--sample-id <id> ...] --max-face-grade <ratio> --max-samples <count> --max-segments <count> --max-faces <count>
  playpilot plan-corridor <input.ppfh> --corner <x,z> --spacing <meters> --start-grid <ix,iz> --goal-grid <ix,iz> --max-grade <ratio> --grade-weight <lambda> --max-samples <count> --max-work <count> --max-points <count> [--blocked-sample <id> ...]
  playpilot grade-corridor <input.ppfh> --output <new.ppfh> --corner <x,z> --spacing <meters> --point <x,y,z> --point <x,y,z> [--point <x,y,z> ...] --core-half-width <meters> --outer-half-width <meters> --max-samples <count> --max-segments <count> --max-work <count>
  playpilot terrain-route <pppak> --camera <x,y,z> --start <x,y,z> --goal <x,y,z> --max-snap <meters> --max-slope <degrees> --max-triangles <count> --max-waypoints <count> [--stream-budget-mb <u64>]
  playpilot edit <project-dir> [--camera <x,y,z>] [--render-screenshot <out.png>] [--width <u32>] [--height <u32>]
  playpilot playtest <dir> [--seed <u64>] [--ticks <u32>] [--target-fps <f64>]
  playpilot studio-stdio <dir>
  playpilot schemas
  playpilot --help
";

    pub fn run() -> ExitCode {
        let args: Vec<String> = env::args().skip(1).collect();
        match dispatch(&args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let _ = writeln!(io::stderr(), "error: {err}");
                ExitCode::FAILURE
            }
        }
    }

    fn dispatch(args: &[String]) -> EngineResult<()> {
        let Some(cmd) = args.first().map(String::as_str) else {
            return Err(EngineError::InvalidArgument(format!(
                "missing subcommand\n\n{USAGE}"
            )));
        };
        match cmd {
            "-h" | "--help" | "help" => {
                print_stdout(USAGE)?;
                Ok(())
            }
            "new" => cmd_new(&args[1..]),
            "inspect" => cmd_inspect(&args[1..]),
            "apply" => cmd_apply(&args[1..]),
            "stage" => cmd_stage(&args[1..]),
            "cook" => cmd_cook(&args[1..]),
            "run" => cmd_run(&args[1..]),
            "audit-corridor-surface" => cmd_audit_corridor_surface(&args[1..]),
            "repair-corridor-faces" => cmd_repair_corridor_faces(&args[1..]),
            "plan-corridor" => cmd_plan_corridor(&args[1..]),
            "grade-corridor" => cmd_grade_corridor(&args[1..]),
            "terrain-route" => cmd_terrain_route(&args[1..]),
            "edit" => cmd_edit(&args[1..]),
            "playtest" => cmd_playtest(&args[1..]),
            "studio-stdio" => cmd_studio_stdio(&args[1..]),
            "schemas" => cmd_schemas(&args[1..]),
            other => Err(EngineError::InvalidArgument(format!(
                "unknown subcommand '{other}'\n\n{USAGE}"
            ))),
        }
    }

    fn cmd_new(args: &[String]) -> EngineResult<()> {
        let Some(dir) = args.first() else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot new <dir> --id <slug> --name <display-name>".to_owned(),
            ));
        };
        let mut id: Option<String> = None;
        let mut name: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--id" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --id".to_owned())
                    })?;
                    id = Some(val.clone());
                    i += 2;
                }
                "--name" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --name".to_owned())
                    })?;
                    name = Some(val.clone());
                    i += 2;
                }
                other => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected argument '{other}' for 'new'"
                    )));
                }
            }
        }
        let project_id = id.ok_or_else(|| {
            EngineError::InvalidArgument("missing required flag --id <slug>".to_owned())
        })?;
        let display_name = name.ok_or_else(|| {
            EngineError::InvalidArgument("missing required flag --name <display-name>".to_owned())
        })?;

        let project = StudioProject::scaffold(dir, &project_id, &display_name)?;
        let out = serde_json::to_string_pretty(&json!({
            "project_dir": dir,
            "project_id": project.session().document().manifest.project_id,
            "entry_scene": project.session().document().manifest.entry_scene,
            "scripts": project.session().document().manifest.scripts,
        }))
        .map_err(|err| EngineError::Internal(format!("failed to serialize output: {err}")))?;
        print_stdout(&format!("{out}\n"))
    }

    fn cmd_inspect(args: &[String]) -> EngineResult<()> {
        let [dir] = args else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot inspect <dir>".to_owned(),
            ));
        };
        let project = StudioProject::open(dir)?;
        let doc_json = project.session().document().to_json()?;
        print_stdout(&format!("{doc_json}\n"))
    }

    fn cmd_apply(args: &[String]) -> EngineResult<()> {
        let [dir, batch_path] = args else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot apply <dir> <batch.json>".to_owned(),
            ));
        };
        let mut project = StudioProject::open(dir)?;
        let batch_json = fs::read_to_string(batch_path).map_err(|err| {
            EngineError::Io(format!("failed to read batch '{batch_path}': {err}"))
        })?;
        let batch = AiStudioCommandBatch::from_json(&batch_json)?;
        let receipt = project.execute_batch_and_save(&batch)?;
        let out = serde_json::to_string_pretty(&receipt)
            .map_err(|err| EngineError::Internal(format!("failed to serialize receipt: {err}")))?;
        print_stdout(&format!("{out}\n"))
    }

    fn cmd_stage(args: &[String]) -> EngineResult<()> {
        let Some(dir) = args.first() else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot stage <dir> --output <staging-dir>".to_owned(),
            ));
        };
        let mut output: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--output" | "-o" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --output".to_owned())
                    })?;
                    output = Some(val.clone());
                    i += 2;
                }
                other => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected argument '{other}' for 'stage'"
                    )));
                }
            }
        }
        let out_dir = output.ok_or_else(|| {
            EngineError::InvalidArgument("missing required flag --output <staging-dir>".to_owned())
        })?;
        let project = StudioProject::open(dir)?;
        let report = project.stage_for_cook(out_dir)?;
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| EngineError::Internal(format!("failed to serialize report: {err}")))?;
        print_stdout(&format!("{out}\n"))
    }

    struct TempStageGuard {
        path: PathBuf,
    }

    impl Drop for TempStageGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn resolve_cooker_binary(override_path: Option<&str>) -> PathBuf {
        if let Some(p) = override_path {
            return PathBuf::from(p);
        }
        let bin_name = if cfg!(windows) {
            "pp-cook.exe"
        } else {
            "pp-cook"
        };
        if let Ok(exe) = env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return sibling;
            }
        }
        PathBuf::from(bin_name)
    }

    fn cmd_cook(args: &[String]) -> EngineResult<()> {
        let Some(dir) = args.first() else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot cook <dir> --output <out.pppak> [--cooker <pp-cook-bin>]"
                    .to_owned(),
            ));
        };
        let mut output: Option<String> = None;
        let mut cooker_bin: Option<String> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--output" | "-o" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --output".to_owned())
                    })?;
                    output = Some(val.clone());
                    i += 2;
                }
                "--cooker" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --cooker".to_owned())
                    })?;
                    cooker_bin = Some(val.clone());
                    i += 2;
                }
                other => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected argument '{other}' for 'cook'"
                    )));
                }
            }
        }
        let out_pak = output.ok_or_else(|| {
            EngineError::InvalidArgument("missing required flag --output <out.pppak>".to_owned())
        })?;
        let project = StudioProject::open(dir)?;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let stage_path = env::temp_dir().join(format!(
            "playpilot_cook_stage_{}_{nanos}",
            std::process::id()
        ));
        let stage_guard = TempStageGuard { path: stage_path };
        let staging = project.stage_for_cook(&stage_guard.path)?;

        let cooker = resolve_cooker_binary(cooker_bin.as_deref());
        let status = Command::new(&cooker)
            .args([
                "cook",
                "--input",
                &stage_guard.path.to_string_lossy(),
                "--output",
                &out_pak,
                "--validate-refs",
            ])
            .status()
            .map_err(|err| {
                EngineError::Io(format!(
                    "failed to execute cooker '{}': {err}",
                    cooker.display()
                ))
            })?;
        if !status.success() {
            return Err(EngineError::Internal(format!(
                "pp-cook exited with status {status}"
            )));
        }

        let reader = PakReader::open_file(&out_pak)?;
        let out = serde_json::to_string_pretty(&json!({
            "output_pak": out_pak,
            "pak_entries": reader.entry_count(),
            "staging": staging,
        }))
        .map_err(|err| EngineError::Internal(format!("failed to serialize output: {err}")))?;
        print_stdout(&format!("{out}\n"))
    }

    fn parse_camera_xyz(raw: &str) -> EngineResult<[f64; 3]> {
        parse_xyz(raw, "--camera")
    }

    fn parse_xyz(raw: &str, flag: &str) -> EngineResult<[f64; 3]> {
        let parts: Vec<&str> = raw.split(',').collect();
        if parts.len() != 3 {
            return Err(EngineError::InvalidArgument(format!(
                "invalid {flag} '{raw}': expected <x,y,z>"
            )));
        }
        let mut out = [0.0; 3];
        for (slot, part) in out.iter_mut().zip(parts) {
            let val = part.trim().parse::<f64>().map_err(|err| {
                EngineError::InvalidArgument(format!("invalid {flag} value '{part}': {err}"))
            })?;
            if !val.is_finite() {
                return Err(EngineError::InvalidArgument(format!(
                    "non-finite {flag} value '{part}'"
                )));
            }
            *slot = val;
        }
        Ok(out)
    }

    fn cmd_audit_corridor_surface(args: &[String]) -> EngineResult<()> {
        use pp_world::corridor_grade::{MAX_GRADE_SAMPLES, MAX_GRADE_SEGMENTS};
        use pp_world::corridor_surface::MAX_AUDIT_FACES;
        let invalid = |message: String| EngineError::InvalidArgument(message);
        let io_error = |e: io::Error| EngineError::Io(e.to_string());
        let input = args
            .first()
            .ok_or_else(|| invalid("audit-corridor-surface requires an input .ppfh".into()))?;
        let mut options = std::collections::BTreeMap::<&str, &str>::new();
        let mut ids = Vec::new();
        for pair in args[1..].chunks(2) {
            let flag = pair[0].as_str();
            let value = pair
                .get(1)
                .ok_or_else(|| invalid(format!("missing value for {flag}")))?;
            if flag == "--sample-id" {
                if ids.len() > MAX_GRADE_SEGMENTS {
                    return Err(EngineError::OutOfCapacity(
                        "surface audit sample IDs".into(),
                    ));
                }
                ids.push(
                    value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid sample ID".into()))?,
                );
            } else {
                if !matches!(
                    flag,
                    "--corner"
                        | "--spacing"
                        | "--max-face-grade"
                        | "--max-samples"
                        | "--max-segments"
                        | "--max-faces"
                ) {
                    return Err(invalid(format!(
                        "unknown audit-corridor-surface argument {flag}"
                    )));
                }
                if options.insert(flag, value).is_some() {
                    return Err(invalid(format!("duplicate {flag}")));
                }
            }
        }
        let get = |flag: &str| {
            options
                .get(flag)
                .copied()
                .ok_or_else(|| invalid(format!("missing required {flag}")))
        };
        let number = |flag: &str| -> EngineResult<f64> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let count = |flag: &str| -> EngineResult<usize> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let (x, z) = get("--corner")?
            .split_once(',')
            .ok_or_else(|| invalid("corner must be x,z".into()))?;
        let request = pp_world::CorridorSurfaceAuditRequest {
            corner: [
                x.parse().map_err(|_| invalid("invalid corner X".into()))?,
                z.parse().map_err(|_| invalid("invalid corner Z".into()))?,
            ],
            spacing: number("--spacing")?,
            sample_ids: &ids,
            max_face_grade: number("--max-face-grade")?,
            max_samples: count("--max-samples")?,
            max_segments: count("--max-segments")?,
            max_faces: count("--max-faces")?,
        };
        if request.max_samples == 0
            || request.max_samples > MAX_GRADE_SAMPLES
            || request.max_segments == 0
            || request.max_segments > MAX_GRADE_SEGMENTS
            || request.max_faces == 0
            || request.max_faces > MAX_AUDIT_FACES
        {
            return Err(EngineError::OutOfCapacity("surface audit limits".into()));
        }
        if Path::new(input).extension().and_then(|s| s.to_str()) != Some("ppfh") {
            return Err(invalid(
                "audit-corridor-surface requires a .ppfh input".into(),
            ));
        }
        let max_bytes = request.max_samples as u64 * 4 + 20;
        let file = fs::File::open(input).map_err(io_error)?;
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(invalid("surface audit input must be a regular file".into()));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > max_bytes {
            return Err(EngineError::OutOfCapacity(
                "surface audit input bytes".into(),
            ));
        }
        let grid = pp_assets::decode_heightfield(&bytes)?;
        let result = pp_world::audit_heightfield_corridor_surface(
            grid.width,
            grid.depth,
            &grid.heights,
            request,
        )?;
        let faces: Vec<_> = result
            .faces
            .iter()
            .map(|f| json!({"face_id":f.face_id,"grade":f.grade,"violates":f.violates}))
            .collect();
        let edges:Vec<_>=result.edges.iter().map(|e|json!({"from_sample":e.from_sample,"to_sample":e.to_sample,"grade":e.grade,"face_ids":e.face_ids})).collect();
        // A valid failed slope check is diagnostic data, not a CLI error.
        let json = json!({"passed":result.passed,"max_face_grade":result.max_face_grade,"max_edge_grade":result.max_edge_grade,
            "unique_faces":result.faces.len(),"violating_faces":result.violating_faces,"faces":faces,"edges":edges});
        print_stdout(&format!("{json}\n"))
    }
    fn cmd_repair_corridor_faces(args: &[String]) -> EngineResult<()> {
        use pp_world::corridor_grade::{MAX_GRADE_SAMPLES, MAX_GRADE_SEGMENTS};
        use pp_world::corridor_surface::MAX_AUDIT_FACES;
        let invalid = |message: String| EngineError::InvalidArgument(message);
        let io_error = |e: io::Error| EngineError::Io(e.to_string());
        let input = args
            .first()
            .ok_or_else(|| invalid("repair-corridor-faces requires an input .ppfh".into()))?;
        let mut options = std::collections::BTreeMap::<&str, &str>::new();
        let mut ids = Vec::new();
        let mut mutable = Vec::new();
        for pair in args[1..].chunks(2) {
            let flag = pair[0].as_str();
            let value = pair
                .get(1)
                .ok_or_else(|| invalid(format!("missing value for {flag}")))?;
            if flag == "--sample-id" {
                if ids.len() > MAX_GRADE_SEGMENTS {
                    return Err(EngineError::OutOfCapacity(
                        "surface repair sample IDs".into(),
                    ));
                }
                ids.push(
                    value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid sample ID".into()))?,
                );
            } else if flag == "--mutable-sample-id" {
                if mutable.len() == MAX_GRADE_SAMPLES {
                    return Err(EngineError::OutOfCapacity("mutable IDs".into()));
                }
                mutable.push(
                    value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid mutable sample ID".into()))?,
                );
            } else {
                if !matches!(
                    flag,
                    "--corner"
                        | "--spacing"
                        | "--max-face-grade"
                        | "--max-samples"
                        | "--max-segments"
                        | "--max-faces"
                        | "--output"
                        | "--max-cut"
                        | "--max-fill"
                        | "--max-work"
                ) {
                    return Err(invalid(format!(
                        "unknown repair-corridor-faces argument {flag}"
                    )));
                }
                if options.insert(flag, value).is_some() {
                    return Err(invalid(format!("duplicate {flag}")));
                }
            }
        }
        let get = |flag: &str| {
            options
                .get(flag)
                .copied()
                .ok_or_else(|| invalid(format!("missing required {flag}")))
        };
        let number = |flag: &str| -> EngineResult<f64> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let count = |flag: &str| -> EngineResult<usize> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let (x, z) = get("--corner")?
            .split_once(',')
            .ok_or_else(|| invalid("corner must be x,z".into()))?;
        let request = pp_world::CorridorSurfaceAuditRequest {
            corner: [
                x.parse().map_err(|_| invalid("invalid corner X".into()))?,
                z.parse().map_err(|_| invalid("invalid corner Z".into()))?,
            ],
            spacing: number("--spacing")?,
            sample_ids: &ids,
            max_face_grade: number("--max-face-grade")?,
            max_samples: count("--max-samples")?,
            max_segments: count("--max-segments")?,
            max_faces: count("--max-faces")?,
        };
        if request.max_samples == 0
            || request.max_samples > MAX_GRADE_SAMPLES
            || request.max_segments == 0
            || request.max_segments > MAX_GRADE_SEGMENTS
            || request.max_faces == 0
            || request.max_faces > MAX_AUDIT_FACES
        {
            return Err(EngineError::OutOfCapacity("surface repair limits".into()));
        }
        let output = get("--output")?;
        if Path::new(input).extension().and_then(|s| s.to_str()) != Some("ppfh")
            || Path::new(output).extension().and_then(|s| s.to_str()) != Some("ppfh")
        {
            return Err(invalid(
                "repair-corridor-faces requires a .ppfh input".into(),
            ));
        }
        let max_bytes = request.max_samples as u64 * 4 + 20;
        let file = fs::File::open(input).map_err(io_error)?;
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(invalid(
                "surface repair input must be a regular file".into(),
            ));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > max_bytes {
            return Err(EngineError::OutOfCapacity(
                "surface repair input bytes".into(),
            ));
        }
        let grid = pp_assets::decode_heightfield(&bytes)?;
        let result = pp_world::corridor_surface::repair_heightfield_corridor_faces(
            grid.width,
            grid.depth,
            &grid.heights,
            pp_world::corridor_surface::CorridorFaceRepairRequest {
                audit: request,
                mutable_sample_ids: &mutable,
                max_cut: number("--max-cut")?,
                max_fill: number("--max-fill")?,
                max_work: count("--max-work")?,
            },
        )?;
        let encoded = pp_assets::encode_heightfield(grid.width, grid.depth, &result.heights)?;
        // All validation precedes new-only creation. A late I/O failure may
        // leave a partial new file, never replaces existing input or output.
        let mut dest = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)
            .map_err(io_error)?;
        dest.write_all(&encoded).map_err(io_error)?;
        dest.flush().map_err(io_error)?;
        let json = json!({"changed_sample_ids":result.changed_samples,"max_cut":result.max_cut,"max_fill":result.max_fill,
            "before_max_face_grade":result.before.max_face_grade,"after_max_face_grade":result.after.max_face_grade,
            "before_violations":result.before.violating_faces,"after_violations":result.after.violating_faces,
            "collateral_faces":result.collateral_faces,"output_bytes":encoded.len()});
        print_stdout(&format!("{json}\n"))
    }
    fn cmd_plan_corridor(args: &[String]) -> EngineResult<()> {
        use pp_world::corridor_grade::{MAX_GRADE_SAMPLES, MAX_GRADE_SEGMENTS, MAX_GRADE_WORK};
        let invalid = |message: String| EngineError::InvalidArgument(message);
        let io_error = |e: io::Error| EngineError::Io(e.to_string());
        let input = args
            .first()
            .ok_or_else(|| invalid("plan-corridor requires an input .ppfh".into()))?;
        let mut options = std::collections::BTreeMap::<&str, &str>::new();
        let mut blocked = Vec::new();
        for pair in args[1..].chunks(2) {
            let flag = pair[0].as_str();
            let value = pair
                .get(1)
                .ok_or_else(|| invalid(format!("missing value for {flag}")))?;
            if flag == "--blocked-sample" {
                if blocked.len() == MAX_GRADE_SAMPLES {
                    return Err(EngineError::OutOfCapacity(
                        "planner blocked sample IDs".into(),
                    ));
                }
                blocked.push(
                    value
                        .parse::<usize>()
                        .map_err(|_| invalid("invalid blocked sample ID".into()))?,
                );
            } else {
                if !matches!(
                    flag,
                    "--corner"
                        | "--spacing"
                        | "--start-grid"
                        | "--goal-grid"
                        | "--max-grade"
                        | "--grade-weight"
                        | "--max-samples"
                        | "--max-work"
                        | "--max-points"
                ) {
                    return Err(invalid(format!("unknown plan-corridor argument {flag}")));
                }
                if options.insert(flag, value).is_some() {
                    return Err(invalid(format!("duplicate {flag}")));
                }
            }
        }
        let get = |flag: &str| {
            options
                .get(flag)
                .copied()
                .ok_or_else(|| invalid(format!("missing required {flag}")))
        };
        let number = |flag: &str| -> EngineResult<f64> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let count = |flag: &str| -> EngineResult<usize> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let grid = |flag: &str| -> EngineResult<[u32; 2]> {
            let (x, z) = get(flag)?
                .split_once(',')
                .ok_or_else(|| invalid(format!("invalid {flag}: expected ix,iz")))?;
            Ok([
                x.parse()
                    .map_err(|_| invalid(format!("invalid {flag} X")))?,
                z.parse()
                    .map_err(|_| invalid(format!("invalid {flag} Z")))?,
            ])
        };
        let (x, z) = get("--corner")?
            .split_once(',')
            .ok_or_else(|| invalid("corner must be x,z".into()))?;
        let request = pp_world::CorridorPlanRequest {
            corner: [
                x.parse().map_err(|_| invalid("invalid corner X".into()))?,
                z.parse().map_err(|_| invalid("invalid corner Z".into()))?,
            ],
            spacing: number("--spacing")?,
            start_grid: grid("--start-grid")?,
            goal_grid: grid("--goal-grid")?,
            max_grade: number("--max-grade")?,
            grade_weight: number("--grade-weight")?,
            blocked_samples: &blocked,
            max_samples: count("--max-samples")?,
            max_work: count("--max-work")?,
            max_points: count("--max-points")?,
        };
        if request.max_samples == 0
            || request.max_samples > MAX_GRADE_SAMPLES
            || request.max_work == 0
            || request.max_work > MAX_GRADE_WORK
            || request.max_points < 2
            || request.max_points > MAX_GRADE_SEGMENTS + 1
        {
            return Err(EngineError::OutOfCapacity("plan-corridor limits".into()));
        }
        if Path::new(input).extension().and_then(|s| s.to_str()) != Some("ppfh") {
            return Err(invalid("plan-corridor requires a .ppfh input".into()));
        }
        let max_bytes = request.max_samples as u64 * 4 + 20;
        let file = fs::File::open(input).map_err(io_error)?;
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(invalid("plan-corridor input must be a regular file".into()));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > max_bytes {
            return Err(EngineError::OutOfCapacity(
                "plan-corridor input bytes".into(),
            ));
        }
        let grid = pp_assets::decode_heightfield(&bytes)?;
        let result =
            pp_world::plan_heightfield_corridor(grid.width, grid.depth, &grid.heights, request)?;
        let json = json!({"sample_ids":result.sample_ids,"points":result.points,"cost":result.cost,"horizontal_length":result.horizontal_length,
            "max_edge_grade":result.max_edge_grade,"examined_edges":result.examined_edges,"heap_pops":result.heap_pops});
        print_stdout(&format!("{json}\n"))
    }
    fn cmd_grade_corridor(args: &[String]) -> EngineResult<()> {
        use pp_world::corridor_grade::{MAX_GRADE_SAMPLES, MAX_GRADE_SEGMENTS, MAX_GRADE_WORK};
        let invalid = |message: String| EngineError::InvalidArgument(message);
        let io_error = |e: io::Error| EngineError::Io(e.to_string());
        let input = args
            .first()
            .ok_or_else(|| invalid("grade-corridor requires an input .ppfh".into()))?;
        let mut options = std::collections::BTreeMap::<&str, &str>::new();
        let mut points = Vec::new();
        for pair in args[1..].chunks(2) {
            let flag = pair[0].as_str();
            let value = pair
                .get(1)
                .ok_or_else(|| invalid(format!("missing value for {flag}")))?;
            if flag == "--point" {
                if points.len() > MAX_GRADE_SEGMENTS {
                    return Err(EngineError::OutOfCapacity("corridor control points".into()));
                }
                points.push(parse_xyz(value, flag)?);
            } else {
                if !matches!(
                    flag,
                    "--output"
                        | "--corner"
                        | "--spacing"
                        | "--core-half-width"
                        | "--outer-half-width"
                        | "--max-samples"
                        | "--max-segments"
                        | "--max-work"
                ) {
                    return Err(invalid(format!("unknown grade-corridor argument {flag}")));
                }
                if options.insert(flag, value).is_some() {
                    return Err(invalid(format!("duplicate {flag}")));
                }
            }
        }
        let get = |flag: &str| {
            options
                .get(flag)
                .copied()
                .ok_or_else(|| invalid(format!("missing required {flag}")))
        };
        let number = |flag: &str| -> EngineResult<f64> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let count = |flag: &str| -> EngineResult<usize> {
            get(flag)?
                .parse()
                .map_err(|_| invalid(format!("invalid {flag}")))
        };
        let raw_corner = get("--corner")?;
        let (x, z) = raw_corner
            .split_once(',')
            .ok_or_else(|| invalid("corner must be x,z".into()))?;
        let corner = [
            x.parse().map_err(|_| invalid("invalid corner X".into()))?,
            z.parse().map_err(|_| invalid("invalid corner Z".into()))?,
        ];
        let request = pp_world::CorridorGradeRequest {
            corner,
            spacing: number("--spacing")?,
            points: &points,
            core_half_width: number("--core-half-width")?,
            outer_half_width: number("--outer-half-width")?,
            max_samples: count("--max-samples")?,
            max_segments: count("--max-segments")?,
            max_work: count("--max-work")?,
        };
        if request.max_samples == 0
            || request.max_samples > MAX_GRADE_SAMPLES
            || request.max_segments == 0
            || request.max_segments > MAX_GRADE_SEGMENTS
            || request.max_work == 0
            || request.max_work > MAX_GRADE_WORK
        {
            return Err(EngineError::OutOfCapacity("grade-corridor limits".into()));
        }
        let output = get("--output")?;
        if Path::new(input).extension().and_then(|s| s.to_str()) != Some("ppfh")
            || Path::new(output).extension().and_then(|s| s.to_str()) != Some("ppfh")
        {
            return Err(invalid(
                "grade-corridor requires .ppfh input and new output".into(),
            ));
        }
        // Bound reads even if the file grows after metadata inspection.
        let max_bytes = (request.max_samples as u64) * 4 + 20;
        let file = fs::File::open(input).map_err(io_error)?;
        if !file.metadata().map_err(io_error)?.is_file() {
            return Err(invalid(
                "grade-corridor input must be a regular file".into(),
            ));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > max_bytes {
            return Err(EngineError::OutOfCapacity(
                "grade-corridor input bytes".into(),
            ));
        }
        let grid = pp_assets::decode_heightfield(&bytes)?;
        let graded =
            pp_world::grade_heightfield_corridor(grid.width, grid.depth, &grid.heights, request)?;
        let encoded = pp_assets::encode_heightfield(grid.width, grid.depth, &graded.heights)?;
        // Never truncate or replace an existing destination, even aliases to
        // input. All data validation and encoding complete before creation.
        // An I/O failure after create_new may leave a partial new file.
        let mut dest = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)
            .map_err(io_error)?;
        dest.write_all(&encoded).map_err(io_error)?;
        dest.flush().map_err(io_error)?;
        let result = json!({"width":grid.width,"depth":grid.depth,"changed_samples":graded.changed_samples,
            "max_cut":graded.max_cut,"max_fill":graded.max_fill,"output_bytes":encoded.len()});
        print_stdout(&format!("{result}\n"))
    }
    fn cmd_terrain_route(args: &[String]) -> EngineResult<()> {
        let invalid = |message: String| EngineError::InvalidArgument(message);
        let Some(path) = args.first() else {
            return Err(invalid("terrain-route requires a cooked pack".into()));
        };
        let mut options = std::collections::BTreeMap::<&str, &str>::new();
        for pair in args[1..].chunks(2) {
            let flag = pair[0].as_str();
            if !matches!(
                flag,
                "--camera"
                    | "--start"
                    | "--goal"
                    | "--max-snap"
                    | "--max-slope"
                    | "--max-triangles"
                    | "--max-waypoints"
                    | "--stream-budget-mb"
            ) {
                return Err(invalid(format!("unknown terrain-route argument {flag}")));
            }
            let value = pair
                .get(1)
                .ok_or_else(|| invalid(format!("missing value for {flag}")))?;
            if options.insert(flag, value).is_some() {
                return Err(invalid(format!("duplicate {flag}")));
            }
        }
        let get = |flag: &str| {
            options
                .get(flag)
                .copied()
                .ok_or_else(|| invalid(format!("missing required {flag}")))
        };
        let camera = parse_xyz(get("--camera")?, "--camera")?;
        let request = TerrainRouteRequest {
            start: parse_xyz(get("--start")?, "--start")?,
            goal: parse_xyz(get("--goal")?, "--goal")?,
            max_snap: get("--max-snap")?
                .parse()
                .map_err(|_| invalid("invalid --max-snap".into()))?,
            max_slope_deg: get("--max-slope")?
                .parse()
                .map_err(|_| invalid("invalid --max-slope".into()))?,
            max_triangles: get("--max-triangles")?
                .parse()
                .map_err(|_| invalid("invalid --max-triangles".into()))?,
            max_waypoints: get("--max-waypoints")?
                .parse()
                .map_err(|_| invalid("invalid --max-waypoints".into()))?,
        };
        let budget = if let Some(raw) = options.get("--stream-budget-mb") {
            raw.parse::<u64>()
                .ok()
                .and_then(|v| v.checked_mul(1024 * 1024))
                .ok_or_else(|| invalid("invalid --stream-budget-mb".into()))?
        } else {
            ProjectRunConfig::default().stream_budget_bytes
        };
        let result = query_pak_terrain_route(path, camera, budget, &request)?;
        let json = serde_json::to_string(&result).map_err(|e| {
            EngineError::Internal(format!("failed to serialize terrain route: {e}"))
        })?;
        print_stdout(&format!("{json}\n"))
    }
    fn cmd_run(args: &[String]) -> EngineResult<()> {
        let Some(target) = args.first() else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot run <dir-or-pppak> [--ticks <u32>] [--stream-budget-mb <u64>] [--render-frames <u32>] [--camera <x,y,z>] [--windowed] [--render-screenshot <out.png>] [--width <u32>] [--height <u32>]"
                    .to_owned(),
            ));
        };
        let mut config = ProjectRunConfig::default();
        let mut windowed = false;
        let mut screenshot: Option<String> = None;
        let mut width = 1280u32;
        let mut height = 720u32;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--ticks" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --ticks".to_owned())
                    })?;
                    config.ticks = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --ticks '{val}': {err}"))
                    })?;
                    i += 2;
                }
                "--stream-budget-mb" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument(
                            "missing value for --stream-budget-mb".to_owned(),
                        )
                    })?;
                    let mb = val.parse::<u64>().map_err(|err| {
                        EngineError::InvalidArgument(format!(
                            "invalid --stream-budget-mb '{val}': {err}"
                        ))
                    })?;
                    config.stream_budget_bytes = mb.checked_mul(1024 * 1024).ok_or_else(|| {
                        EngineError::InvalidArgument(format!(
                            "--stream-budget-mb '{val}' overflows u64"
                        ))
                    })?;
                    i += 2;
                }
                "--render-frames" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --render-frames".to_owned())
                    })?;
                    config.render_frames = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!(
                            "invalid --render-frames '{val}': {err}"
                        ))
                    })?;
                    i += 2;
                }
                "--camera" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --camera".to_owned())
                    })?;
                    config.camera_position = parse_camera_xyz(val)?;
                    i += 2;
                }
                "--windowed" => {
                    windowed = true;
                    i += 1;
                }
                "--render-screenshot" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument(
                            "missing value for --render-screenshot".to_owned(),
                        )
                    })?;
                    screenshot = Some(val.clone());
                    i += 2;
                }
                "--width" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --width".to_owned())
                    })?;
                    width = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --width '{val}': {err}"))
                    })?;
                    i += 2;
                }
                "--height" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --height".to_owned())
                    })?;
                    height = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --height '{val}': {err}"))
                    })?;
                    i += 2;
                }
                other => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected argument '{other}' for 'run'"
                    )));
                }
            }
        }

        if windowed && screenshot.is_some() {
            return Err(EngineError::InvalidArgument(
                "--windowed and --render-screenshot cannot be combined".to_owned(),
            ));
        }

        let path = Path::new(target);
        if windowed {
            return dispatch_native_window(path, &config, false);
        }
        if let Some(out_png) = screenshot {
            return dispatch_native_screenshot(
                path,
                &config,
                false,
                Path::new(&out_png),
                width,
                height,
            );
        }

        let report = if path.is_dir() {
            ProjectRuntime::run_project_dir(path, &config)?
        } else {
            ProjectRuntime::run_pak_file(path, &config)?
        };
        let out = serde_json::to_string_pretty(&report)
            .map_err(|err| EngineError::Internal(format!("failed to serialize report: {err}")))?;
        print_stdout(&format!("{out}\n"))?;
        if !report.passed {
            return Err(EngineError::Internal(format!(
                "project run failed with {} quarantined script(s)",
                report.quarantined_scripts
            )));
        }
        Ok(())
    }

    fn cmd_edit(args: &[String]) -> EngineResult<()> {
        let Some(dir) = args.first() else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot edit <project-dir> [--camera <x,y,z>] [--render-screenshot <out.png>] [--width <u32>] [--height <u32>]"
                    .to_owned(),
            ));
        };
        let mut config = ProjectRunConfig {
            ticks: 1,
            ..ProjectRunConfig::default()
        };
        let mut screenshot: Option<String> = None;
        let mut width = 1280u32;
        let mut height = 720u32;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--camera" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --camera".to_owned())
                    })?;
                    config.camera_position = parse_camera_xyz(val)?;
                    i += 2;
                }
                "--render-screenshot" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument(
                            "missing value for --render-screenshot".to_owned(),
                        )
                    })?;
                    screenshot = Some(val.clone());
                    i += 2;
                }
                "--width" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --width".to_owned())
                    })?;
                    width = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --width '{val}': {err}"))
                    })?;
                    i += 2;
                }
                "--height" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --height".to_owned())
                    })?;
                    height = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --height '{val}': {err}"))
                    })?;
                    i += 2;
                }
                other => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected argument '{other}' for 'edit'"
                    )));
                }
            }
        }

        let path = Path::new(dir);
        if !path.is_dir() {
            return Err(EngineError::InvalidArgument(
                "playpilot edit requires a StudioProject directory".to_owned(),
            ));
        }
        if let Some(out_png) = screenshot {
            dispatch_native_screenshot(path, &config, true, Path::new(&out_png), width, height)
        } else {
            dispatch_native_window(path, &config, true)
        }
    }

    #[cfg(feature = "native-player")]
    fn dispatch_native_window(
        path: &Path,
        config: &ProjectRunConfig,
        edit_mode: bool,
    ) -> EngineResult<()> {
        let mode = if edit_mode {
            pp_editor::WindowMode::Edit
        } else {
            pp_editor::WindowMode::Play
        };
        pp_editor::run_windowed_player(path, config, mode)
    }

    #[cfg(not(feature = "native-player"))]
    fn dispatch_native_window(
        _path: &Path,
        _config: &ProjectRunConfig,
        _edit_mode: bool,
    ) -> EngineResult<()> {
        Err(EngineError::InvalidArgument(
            "windowed mode requires building pp-editor with --features native-player".to_owned(),
        ))
    }

    #[cfg(feature = "native-player")]
    fn dispatch_native_screenshot(
        path: &Path,
        config: &ProjectRunConfig,
        edit_mode: bool,
        out_png: &Path,
        width: u32,
        height: u32,
    ) -> EngineResult<()> {
        let mode = if edit_mode {
            pp_editor::WindowMode::Edit
        } else {
            pp_editor::WindowMode::Play
        };
        let receipt =
            pp_editor::render_project_screenshot(path, config, mode, out_png, width, height)?;
        let out = serde_json::to_string_pretty(&receipt)
            .map_err(|err| EngineError::Internal(format!("failed to serialize receipt: {err}")))?;
        print_stdout(&format!("{out}\n"))
    }

    #[cfg(not(feature = "native-player"))]
    fn dispatch_native_screenshot(
        _path: &Path,
        _config: &ProjectRunConfig,
        _edit_mode: bool,
        _out_png: &Path,
        _width: u32,
        _height: u32,
    ) -> EngineResult<()> {
        Err(EngineError::InvalidArgument(
            "GPU screenshot mode requires building pp-editor with --features native-player"
                .to_owned(),
        ))
    }

    fn cmd_playtest(args: &[String]) -> EngineResult<()> {
        let Some(dir) = args.first() else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot playtest <dir> [--seed <u64>] [--ticks <u32>] [--target-fps <f64>]"
                    .to_owned(),
            ));
        };
        let mut config = StudioPlaytestConfig {
            seed: 0x504C_4159_5049_4C4F,
            ticks: 120,
            target_fps: 60.0,
        };
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--seed" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --seed".to_owned())
                    })?;
                    config.seed = val.parse::<u64>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --seed '{val}': {err}"))
                    })?;
                    i += 2;
                }
                "--ticks" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --ticks".to_owned())
                    })?;
                    config.ticks = val.parse::<u32>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --ticks '{val}': {err}"))
                    })?;
                    i += 2;
                }
                "--target-fps" => {
                    let val = args.get(i + 1).ok_or_else(|| {
                        EngineError::InvalidArgument("missing value for --target-fps".to_owned())
                    })?;
                    config.target_fps = val.parse::<f64>().map_err(|err| {
                        EngineError::InvalidArgument(format!("invalid --target-fps '{val}': {err}"))
                    })?;
                    i += 2;
                }
                other => {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected argument '{other}' for 'playtest'"
                    )));
                }
            }
        }

        let project = StudioProject::open(dir)?;
        let report = project.session().run_headless_playtest(&config)?;
        let json = report.to_json()?;
        print_stdout(&format!("{json}\n"))
    }

    fn cmd_studio_stdio(args: &[String]) -> EngineResult<()> {
        let [dir] = args else {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot studio-stdio <dir>".to_owned(),
            ));
        };
        let mut project = StudioProject::open(dir)?;
        let stdin = io::stdin();
        let mut stdout = io::stdout();

        for line_result in stdin.lock().lines() {
            let line = line_result
                .map_err(|err| EngineError::Io(format!("failed to read stdin line: {err}")))?;
            if line.trim().is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<StudioBridgeRequest>(&line) {
                Ok(request) => {
                    let should_save = request_mutates_document(&request);
                    let resp = dispatch_bridge_request(project.session_mut(), request);
                    if resp.ok && should_save {
                        if let Err(err) = project.save() {
                            serde_json::to_string(&json!({
                                "version": resp.version,
                                "ok": false,
                                "error": format!("failed to persist project: {err}"),
                                "payload": null,
                            }))
                        } else {
                            serde_json::to_string(&resp)
                        }
                    } else {
                        serde_json::to_string(&resp)
                    }
                }
                Err(err) => serde_json::to_string(&pp_editor::dispatch_bridge_json(
                    project.session_mut(),
                    &format!("{{\"invalid\":{}}}", json!(err.to_string())),
                )),
            }
            .map_err(|err| EngineError::Internal(format!("failed to encode response: {err}")))?;

            writeln!(stdout, "{response}")
                .map_err(|err| EngineError::Io(format!("failed to write stdout: {err}")))?;
            stdout
                .flush()
                .map_err(|err| EngineError::Io(format!("failed to flush stdout: {err}")))?;
        }
        Ok(())
    }

    fn cmd_schemas(args: &[String]) -> EngineResult<()> {
        if !args.is_empty() {
            return Err(EngineError::InvalidArgument(
                "usage: playpilot schemas".to_owned(),
            ));
        }
        let manifest: serde_json::Value = serde_json::from_str(PROJECT_MANIFEST_JSON_SCHEMA)
            .map_err(|err| EngineError::CorruptData(format!("invalid manifest schema: {err}")))?;
        let command_batch: serde_json::Value = serde_json::from_str(AI_STUDIO_COMMAND_JSON_SCHEMA)
            .map_err(|err| EngineError::CorruptData(format!("invalid command schema: {err}")))?;
        let out = serde_json::to_string_pretty(&json!({
            "project_manifest": manifest,
            "command_batch": command_batch,
        }))
        .map_err(|err| EngineError::Internal(format!("failed to serialize schemas: {err}")))?;
        print_stdout(&format!("{out}\n"))
    }

    fn print_stdout(text: &str) -> EngineResult<()> {
        let mut stdout = io::stdout();
        stdout
            .write_all(text.as_bytes())
            .map_err(|err| EngineError::Io(format!("failed to write stdout: {err}")))?;
        stdout
            .flush()
            .map_err(|err| EngineError::Io(format!("failed to flush stdout: {err}")))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    cli::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
