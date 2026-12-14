//! `playpilot permit`: the owner's permit for one release tag.
//!
//! Tags and releases are owner decisions. A permit records one such decision
//! so that an agent can carry it out: the owner runs `playpilot permit release
//! <tag>` in their own terminal, and until the permit expires the guard lets
//! an agent create that tag, push it, and create, edit or upload to its
//! GitHub release with `gh release`. Nothing else changes: any other tag or
//! release, a forced or deleted tag, `gh release delete`, and release writes
//! through `gh api` stay refused, and the guard refuses an agent that runs
//! `playpilot permit` or writes the permit file.
//!
//! The permit lives in the repository's git directory, so it is never
//! committed and applies to one repository only.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

pub const USAGE: &str = "usage: playpilot permit release <tag> [--ttl-minutes <n>] [--repo <dir>]\n       playpilot permit show [--repo <dir>]\n       playpilot permit revoke [--repo <dir>]";

/// File name under `<git dir>/playpilot/`; the guard refuses commands that name it.
pub const FILE_NAME: &str = "release-permit.json";

const DEFAULT_TTL_MINUTES: u64 = 60;
const MAX_TTL_MINUTES: u64 = 24 * 60;

/// A permit as stored: the tag and the Unix time it stops being valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permit {
    pub tag: String,
    pub expires: u64,
}

/// A tag name a permit may carry: a plain ref component path, nothing a
/// shell or git would read as an option, a refspec or a pattern.
pub fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 100
        && !tag.starts_with(['-', '.', '/'])
        && !tag.ends_with(['.', '/'])
        && !tag.contains("..")
        && !tag.contains("//")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
}

pub fn render(permit: &Permit) -> String {
    serde_json::json!({"tag": permit.tag, "expires": permit.expires}).to_string()
}

/// Reads a stored permit; `None` when the text is not a permit for a valid tag.
pub fn parse(text: &str) -> Option<Permit> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let tag = value.get("tag")?.as_str()?.to_string();
    let expires = value.get("expires")?.as_u64()?;
    valid_tag(&tag).then_some(Permit { tag, expires })
}

/// The permitted tag, when `text` holds a permit that is still valid at `now`.
pub fn active_tag(text: &str, now: u64) -> Option<String> {
    parse(text).filter(|p| now < p.expires).map(|p| p.tag)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX)
}

/// The permit file of the repository at `dir`; shared by all its worktrees.
fn permit_path(dir: Option<&str>) -> Option<PathBuf> {
    let mut git = std::process::Command::new("git");
    git.args(["rev-parse", "--git-common-dir"]);
    if let Some(dir) = dir {
        git.current_dir(dir);
    }
    let out = git.output().ok().filter(|o| o.status.success())?;
    let common = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if common.is_empty() {
        return None;
    }
    let common = Path::new(&common);
    let common = match dir {
        Some(dir) if common.is_relative() => Path::new(dir).join(common),
        _ => common.to_path_buf(),
    };
    Some(common.join("playpilot").join(FILE_NAME))
}

/// The tag the owner permitted for the repository at `dir`, if any.
pub fn active(dir: Option<&str>) -> Option<String> {
    let text = std::fs::read_to_string(permit_path(dir)?).ok()?;
    active_tag(&text, now())
}

pub fn main(args: Vec<String>) -> ExitCode {
    let mut positional = Vec::new();
    let (mut repo, mut ttl) = (None, DEFAULT_TTL_MINUTES);
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--repo" => repo = it.next(),
            "--ttl-minutes" => match it.next().and_then(|v| v.parse::<u64>().ok()) {
                Some(n) if (1..=MAX_TTL_MINUTES).contains(&n) => ttl = n,
                _ => {
                    eprintln!("--ttl-minutes takes a number from 1 to {MAX_TTL_MINUTES}");
                    return ExitCode::from(64);
                }
            },
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => positional.push(a),
        }
    }
    let Some(path) = permit_path(repo.as_deref()) else {
        eprintln!("playpilot permit: not a git repository");
        return ExitCode::from(1);
    };
    let words: Vec<&str> = positional.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["release", tag] => {
            if !valid_tag(tag) {
                eprintln!("playpilot permit: `{tag}` is not a tag name a permit can carry");
                return ExitCode::from(64);
            }
            let permit = Permit {
                tag: tag.to_string(),
                expires: now().saturating_add(ttl * 60),
            };
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, render(&permit)));
            match written {
                Ok(()) => {
                    println!("permitted: tag `{tag}` for {ttl} minutes");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("playpilot permit: {err}");
                    ExitCode::from(1)
                }
            }
        }
        ["show"] => {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            match parse(&text) {
                Some(p) if now() < p.expires => {
                    println!(
                        "tag `{}`, {} minutes left",
                        p.tag,
                        (p.expires - now()).div_ceil(60)
                    );
                }
                Some(p) => println!("tag `{}`, expired", p.tag),
                None => println!("no permit"),
            }
            ExitCode::SUCCESS
        }
        ["revoke"] => match std::fs::remove_file(&path) {
            Ok(()) => {
                println!("revoked");
                ExitCode::SUCCESS
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                println!("no permit");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("playpilot permit: {err}");
                ExitCode::from(1)
            }
        },
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(64)
        }
    }
}
