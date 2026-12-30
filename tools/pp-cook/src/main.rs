//! Command-line entry point for the PlayPilot offline asset cooker (`pp-cook`).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use pp_base::{EngineError, EngineResult};
use pp_cook::{CookConfig, cook_directory, extract_world_file, inspect_pak_file, verify_pak_file};

enum Command {
    Cook {
        input: PathBuf,
        output: PathBuf,
        validate_references: bool,
    },
    Verify {
        input: PathBuf,
    },
    Inspect {
        input: PathBuf,
    },
    ExtractWorld {
        input: PathBuf,
        path: String,
        output: PathBuf,
    },
    Help,
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("pp-cook error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: impl IntoIterator<Item = String>) -> EngineResult<()> {
    match parse_args(args)? {
        Command::Cook {
            input,
            output,
            validate_references,
        } => {
            let mut config = CookConfig::new(input, output);
            config.validate_references = validate_references;
            let report = cook_directory(&config)?;
            println!(
                "cooked {} entries ({} bytes, checksum {:#010x}, manifests={}, heightfields={})",
                report.entry_count,
                report.output_bytes,
                report.checksum,
                report.manifests_validated,
                report.heightfields_cooked
            );
            Ok(())
        }
        Command::Verify { input } => {
            let report = verify_pak_file(&input)?;
            println!(
                "verified {} entries ({} bytes, checksum {:#010x}, heightfields={})",
                report.entry_count,
                report.total_bytes,
                report.checksum,
                report.heightfields_verified
            );
            Ok(())
        }
        Command::Inspect { input } => {
            let entries = inspect_pak_file(&input)?;
            for entry in &entries {
                println!(
                    "{}\t{}\t{}\t{}",
                    entry.id, entry.kind, entry.path, entry.bytes
                );
            }
            let total_bytes: u64 = entries.iter().map(|e| e.bytes).sum();
            println!(
                "total: {} entries ({} payload bytes)",
                entries.len(),
                total_bytes
            );
            Ok(())
        }
        Command::ExtractWorld {
            input,
            path,
            output,
        } => extract_world_file(&input, &path, &output),
        Command::Help => {
            print_usage();
            Ok(())
        }
    }
}

fn parse_args(args: impl IntoIterator<Item = String>) -> EngineResult<Command> {
    let items: Vec<String> = args.into_iter().collect();
    let Some(subcmd) = items.first() else {
        return Err(EngineError::InvalidArgument(
            "missing subcommand (expected 'cook', 'verify', 'inspect', or 'extract-world'; use --help for usage)"
                .to_owned(),
        ));
    };

    match subcmd.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "cook" => {
            let mut input: Option<PathBuf> = None;
            let mut output: Option<PathBuf> = None;
            let mut validate_references = false;
            let mut idx = 1;
            while idx < items.len() {
                match items[idx].as_str() {
                    "--input" => {
                        input = Some(PathBuf::from(next_value(&items, &mut idx, "--input")?));
                    }
                    "--output" => {
                        output = Some(PathBuf::from(next_value(&items, &mut idx, "--output")?));
                    }
                    "--validate-refs" => {
                        validate_references = true;
                    }
                    other => {
                        return Err(EngineError::InvalidArgument(format!(
                            "unexpected argument for 'cook': '{other}'"
                        )));
                    }
                }
                idx += 1;
            }
            let input = input.ok_or_else(|| {
                EngineError::InvalidArgument("missing required flag --input <dir>".to_owned())
            })?;
            let output = output.ok_or_else(|| {
                EngineError::InvalidArgument(
                    "missing required flag --output <file.pppak>".to_owned(),
                )
            })?;
            Ok(Command::Cook {
                input,
                output,
                validate_references,
            })
        }
        "extract-world" => {
            let mut values = std::collections::BTreeMap::new();
            let mut idx = 1;
            while idx < items.len() {
                let flag = items[idx].clone();
                if !matches!(flag.as_str(), "--input" | "--path" | "--output") {
                    return Err(EngineError::InvalidArgument(format!(
                        "unexpected extract-world argument: {flag}"
                    )));
                }
                let value = next_value(&items, &mut idx, &flag)?.to_owned();
                if values.insert(flag, value).is_some() {
                    return Err(EngineError::InvalidArgument(
                        "duplicate extract-world argument".into(),
                    ));
                }
                idx += 1;
            }
            let mut required = |flag: &str| {
                values.remove(flag).ok_or_else(|| {
                    EngineError::InvalidArgument(format!("missing required flag {flag}"))
                })
            };
            Ok(Command::ExtractWorld {
                input: PathBuf::from(required("--input")?),
                path: required("--path")?,
                output: PathBuf::from(required("--output")?),
            })
        }
        "verify" => {
            let input = parse_single_input(&items[1..], "verify")?;
            Ok(Command::Verify { input })
        }
        "inspect" => {
            let input = parse_single_input(&items[1..], "inspect")?;
            Ok(Command::Inspect { input })
        }
        other => Err(EngineError::InvalidArgument(format!(
            "unknown subcommand '{other}' (expected 'cook', 'verify', 'inspect', or 'extract-world')"
        ))),
    }
}

fn parse_single_input(args: &[String], subcmd: &str) -> EngineResult<PathBuf> {
    let mut input: Option<PathBuf> = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--input" => {
                input = Some(PathBuf::from(next_value(args, &mut idx, "--input")?));
            }
            other => {
                return Err(EngineError::InvalidArgument(format!(
                    "unexpected argument for '{subcmd}': '{other}'"
                )));
            }
        }
        idx += 1;
    }
    input.ok_or_else(|| {
        EngineError::InvalidArgument(format!(
            "missing required flag --input <file.pppak> for '{subcmd}'"
        ))
    })
}

fn next_value<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> EngineResult<&'a str> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| EngineError::InvalidArgument(format!("missing value for flag {flag}")))
}

fn print_usage() {
    println!(
        "Usage:
  pp-cook cook --input <dir> --output <file.pppak> [--validate-refs]
  pp-cook verify --input <file.pppak>
  pp-cook inspect --input <file.pppak>
  pp-cook extract-world --input <file.pppak> --path <table.ppworld> --output <file.ppworld>\n  pp-cook --help"
    );
    let world_help = r#"
World source: <name>.world-chunks.json -> <name>.ppworld in the pack.
Example:
  {"version":1,"cell_size":10,"chunks":[
    {"coord":[0,0],"terrain":{"heightfield":"terrain/ground.heightfield.json","sample_spacing":5},
     "visual_assets":["models/level.glb"],"active_assets":["scripts/chunk.luau"]}
  ]}
Paths are portable project-relative paths; source .gltf/.glb resolves to the
complete .ppbindings table, .heightfield.json to .ppfh, .png to .pptex.
Source aliases must exist; pre-cooked assets use their exact cooked paths.
World validation is mandatory. extract-world creates a new file only.
"#;
    println!("{world_help}");
}
