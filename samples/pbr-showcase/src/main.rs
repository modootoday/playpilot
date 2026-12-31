//! PlayPilot PBR showcase.
//!
//! The default mode validates the render graph and editor seams without a GPU. With the
//! `native-demo` feature it also renders the ruins vista, the CC0 asset gallery, cooked packs, lookdev
//! comparison sheets, procedural animation sheets, and a frame-time benchmark of the animated ruins on real hardware.

#![forbid(unsafe_code)]

#[cfg(feature = "native-demo")]
mod animation;
#[cfg(feature = "native-demo")]
mod assets;
#[cfg(feature = "native-demo")]
mod gallery;
#[cfg(feature = "native-demo")]
mod knight;
#[cfg(feature = "native-demo")]
mod lookdev;
#[cfg(feature = "native-demo")]
mod pack;
#[cfg(feature = "native-demo")]
mod plating;
#[cfg(feature = "native-demo")]
mod refine;
#[cfg(feature = "native-demo")]
mod ruins;
mod smoke;

use std::process::ExitCode;

use pp_base::{EngineError, EngineResult};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShowcaseMode {
    HeadlessSmoke,
    #[cfg(feature = "native-demo")]
    RenderScreenshot(String),
    #[cfg(feature = "native-demo")]
    RenderCc0Test(String),
    #[cfg(feature = "native-demo")]
    RenderCharacter {
        model: String,
        out_dir: String,
    },
    #[cfg(feature = "native-demo")]
    RenderPack {
        pack: String,
        out_dir: String,
    },
    #[cfg(feature = "native-demo")]
    RenderLookdev(String),
    #[cfg(feature = "native-demo")]
    RenderAnimation(String),
    #[cfg(feature = "native-demo")]
    RenderMaskedAnimation(String),
    #[cfg(feature = "native-demo")]
    RenderSlopeFeet(String),
    #[cfg(feature = "native-demo")]
    BenchFrames(u32),
}

fn parse_mode(args: impl IntoIterator<Item = String>) -> EngineResult<ShowcaseMode> {
    let mut args = args.into_iter().skip(1);
    let Some(arg) = args.next() else {
        return Ok(ShowcaseMode::HeadlessSmoke);
    };
    let mode = match arg.as_str() {
        "--headless-smoke" => ShowcaseMode::HeadlessSmoke,
        #[cfg(feature = "native-demo")]
        "--render-screenshot" => {
            ShowcaseMode::RenderScreenshot(value_of(&mut args, &arg, "an output PNG path")?)
        }
        #[cfg(feature = "native-demo")]
        "--render-cc0-test" => {
            ShowcaseMode::RenderCc0Test(value_of(&mut args, &arg, "an output directory path")?)
        }
        #[cfg(feature = "native-demo")]
        "--render-character" => ShowcaseMode::RenderCharacter {
            model: value_of(&mut args, &arg, "a glTF model path")?,
            out_dir: value_of(&mut args, &arg, "an output directory path")?,
        },
        #[cfg(feature = "native-demo")]
        "--render-pack" => ShowcaseMode::RenderPack {
            pack: value_of(&mut args, &arg, "a .pppak path")?,
            out_dir: value_of(&mut args, &arg, "an output directory path")?,
        },
        #[cfg(feature = "native-demo")]
        "--render-lookdev" => {
            ShowcaseMode::RenderLookdev(value_of(&mut args, &arg, "an output directory path")?)
        }
        #[cfg(feature = "native-demo")]
        "--render-anim" => {
            ShowcaseMode::RenderAnimation(value_of(&mut args, &arg, "an output directory path")?)
        }
        #[cfg(feature = "native-demo")]
        "--render-masked-anim" => ShowcaseMode::RenderMaskedAnimation(value_of(
            &mut args,
            &arg,
            "an output directory path",
        )?),
        #[cfg(feature = "native-demo")]
        "--render-slope-feet" => {
            ShowcaseMode::RenderSlopeFeet(value_of(&mut args, &arg, "an output directory path")?)
        }
        #[cfg(feature = "native-demo")]
        "--bench-frames" => {
            let count = value_of(&mut args, &arg, "a frame count")?;
            let count = count.parse().ok().filter(|n| *n > 0).ok_or_else(|| {
                EngineError::InvalidArgument(format!(
                    "--bench-frames requires a positive integer, got '{count}'"
                ))
            })?;
            ShowcaseMode::BenchFrames(count)
        }
        other => {
            return Err(EngineError::InvalidArgument(format!(
                "unsupported argument '{other}' (expected --headless-smoke, or with the native-demo feature --render-screenshot <path>, --render-cc0-test <dir>, --render-character <glb> <dir>, --render-pack <pppak> <dir>, --render-lookdev <dir>, --render-anim <dir>, --render-masked-anim <dir>, --render-slope-feet <dir>, or --bench-frames <N>)"
            )));
        }
    };
    if let Some(extra) = args.next() {
        return Err(EngineError::InvalidArgument(format!(
            "unexpected argument '{extra}' after {arg}"
        )));
    }
    Ok(mode)
}

#[cfg(feature = "native-demo")]
fn value_of(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
    expected: &str,
) -> EngineResult<String> {
    args.next()
        .ok_or_else(|| EngineError::InvalidArgument(format!("{flag} requires {expected}")))
}

fn run(mode: ShowcaseMode) -> EngineResult<()> {
    match mode {
        ShowcaseMode::HeadlessSmoke => println!("{}", smoke::run_headless_smoke()?),
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderScreenshot(path) => ruins::render_screenshot(&path)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderCc0Test(dir) => gallery::render_gallery(&dir)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderCharacter { model, out_dir } => {
            gallery::render_character(&model, &out_dir)?
        }
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderPack { pack, out_dir } => pack::render_pack(&pack, &out_dir)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderLookdev(dir) => lookdev::render_lookdev(&dir)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderAnimation(dir) => animation::render_animation(&dir)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderMaskedAnimation(dir) => gallery::render_masked_animation(&dir)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::RenderSlopeFeet(dir) => gallery::render_slope_feet(&dir)?,
        #[cfg(feature = "native-demo")]
        ShowcaseMode::BenchFrames(count) => ruins::bench_frames(count)?,
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse_mode(std::env::args()).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("pbr-showcase error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> EngineResult<ShowcaseMode> {
        parse_mode(
            std::iter::once("pbr-showcase")
                .chain(args.iter().copied())
                .map(String::from),
        )
    }

    #[test]
    fn arguments_select_the_mode_and_reject_unknown_flags() {
        assert_eq!(parse(&[]).ok(), Some(ShowcaseMode::HeadlessSmoke));
        assert!(parse(&["--nope"]).is_err());
    }

    #[cfg(feature = "native-demo")]
    #[test]
    fn native_modes_require_valid_values() {
        assert_eq!(
            parse(&["--bench-frames", "60"]).ok(),
            Some(ShowcaseMode::BenchFrames(60))
        );
        assert!(parse(&["--bench-frames", "0"]).is_err());
        assert!(parse(&["--render-screenshot"]).is_err());
        assert_eq!(
            parse(&["--render-lookdev", "out"]).ok(),
            Some(ShowcaseMode::RenderLookdev("out".into()))
        );
        assert!(parse(&["--render-character", "person.glb"]).is_err());
        assert!(parse(&["--render-pack", "game.pppak"]).is_err());
        assert_eq!(
            parse(&["--render-masked-anim", "out"]).ok(),
            Some(ShowcaseMode::RenderMaskedAnimation("out".into()))
        );
        assert!(parse(&["--render-masked-anim"]).is_err());
        assert_eq!(
            parse(&["--render-slope-feet", "out"]).ok(),
            Some(ShowcaseMode::RenderSlopeFeet("out".into()))
        );
        assert!(parse(&["--render-slope-feet"]).is_err());
        assert_eq!(
            parse(&["--render-anim", "out"]).ok(),
            Some(ShowcaseMode::RenderAnimation("out".into()))
        );
    }
}
