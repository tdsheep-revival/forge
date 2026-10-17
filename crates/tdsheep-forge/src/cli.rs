//! The command line: one entry point for every build the tool performs.
//!
//! Options may appear before or after the command, which keeps a fully explicit
//! invocation short. Path options replace the recorded default rather than
//! resolve against it, so a caller can point a build anywhere.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

use framewright::core::geometry::FrameRate;
use framewright::core::ids::CharacterId;

use crate::build::{self, BuildKind, BuildOptions, BuildPaths, Profile};
use crate::playground;

/// The parsed command line.
enum Invocation {
    /// Print the usage text and succeed.
    Help,
    /// Run a build.
    Build(BuildPaths, BuildOptions),
    /// Verify a delivery and mirror it into the playground.
    Sync {
        /// Resolved build locations.
        paths: BuildPaths,
        /// The Godot project that consumes the delivery.
        playground: PathBuf,
        /// Whether to rewrite the tracked lock.
        update_lock: bool,
        /// Whether to mirror the readable intermediates too.
        with_debug: bool,
    },
}

/// Runs the tool and returns its exit code.
///
/// Exit codes: 0 for a build that converted or reused everything, 1 when a
/// resource failed, 2 for a usage or manifest error.
pub fn run<I: IntoIterator<Item = String>>(args: I) -> i32 {
    let mut args = args.into_iter();
    let program = args.next().unwrap_or_else(|| "tdsheep-forge".to_string());
    let arguments: Vec<String> = args.collect();
    match parse(&arguments) {
        Ok(Invocation::Help) => {
            println!("{}", usage(&program));
            0
        }
        Ok(Invocation::Build(paths, options)) => match build::run(&paths, &options) {
            Ok(report) => report.exit_code(),
            Err(error) => {
                eprintln!("error: {error}");
                error.exit_code()
            }
        },
        Ok(Invocation::Sync {
            paths,
            playground: directory,
            update_lock,
            with_debug,
        }) => match playground::sync(&paths, &directory, update_lock, with_debug) {
            Ok(report) => {
                println!("{report}");
                0
            }
            Err(error) => {
                eprintln!("error: {error}");
                error.exit_code()
            }
        },
        Err(message) => {
            eprintln!("error: {message}");
            eprintln!("{}", usage(&program));
            2
        }
    }
}

/// Parses the arguments after the program name.
fn parse(arguments: &[String]) -> Result<Invocation, String> {
    let root = env::current_dir()
        .map_err(|error| format!("could not resolve the working directory: {error}"))?;
    let mut paths = BuildPaths::defaults(&root);
    let mut options = BuildOptions::default();
    let mut positionals: Vec<String> = Vec::new();
    let mut sprite_fps: Vec<String> = Vec::new();
    let mut playground_dir: Option<PathBuf> = None;
    let mut update_lock = false;
    let mut with_debug = false;
    let mut help = false;

    let mut index = 0;
    while index < arguments.len() {
        let argument = arguments[index].as_str();
        index += 1;
        let (flag, inline) = match argument.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (argument, None),
        };
        let mut value = || -> Result<String, String> {
            match inline.clone() {
                Some(value) => Ok(value),
                None => {
                    let value = arguments
                        .get(index)
                        .ok_or_else(|| format!("{flag} requires a value"))?;
                    index += 1;
                    Ok(value.clone())
                }
            }
        };
        match flag {
            "--help" | "-h" => help = true,
            "--assets-dir" => paths.assets = PathBuf::from(value()?),
            "--manifest" => paths.manifest = PathBuf::from(value()?),
            "--delivery-dir" => paths.delivery = PathBuf::from(value()?),
            "--intermediate-dir" => paths.intermediate = PathBuf::from(value()?),
            "--only" => options.only.push(value()?),
            "--force" => options.force = true,
            "--debug-json" => options.debug_json = true,
            "--update-lock" => update_lock = true,
            "--with-debug" => with_debug = true,
            "--playground-dir" => playground_dir = Some(PathBuf::from(value()?)),
            "--sprite-fps" => sprite_fps.push(value()?),
            "--profile" => {
                let name = value()?;
                options.profile = Profile::parse(&name).ok_or_else(|| {
                    format!("invalid --profile '{name}'; expected rendering or size")
                })?;
            }
            other if other.starts_with('-') => {
                return Err(format!("unrecognized argument '{other}'"));
            }
            _ => positionals.push(argument.to_string()),
        }
    }

    if help {
        return Ok(Invocation::Help);
    }
    options.sprite_fps = group_sprite_frame_rates(&sprite_fps)?;

    let mut positionals = positionals.into_iter();
    let command = positionals
        .next()
        .ok_or_else(|| "a command is required".to_string())?;
    match command.as_str() {
        "build" => {
            if playground_dir.is_some() || update_lock || with_debug {
                return Err(
                    "--update-lock, --with-debug and --playground-dir only apply to \
                     `playground sync`"
                        .to_string(),
                );
            }
            let kind = positionals
                .next()
                .ok_or_else(|| "build requires a resource kind".to_string())?;
            if let Some(extra) = positionals.next() {
                return Err(format!("unrecognized argument '{extra}'"));
            }
            options.kind = BuildKind::parse(&kind).ok_or_else(|| {
                format!("unrecognized resource kind '{kind}'; expected monsters, maps or all")
            })?;
            Ok(Invocation::Build(paths, options))
        }
        "playground" => {
            let action = positionals
                .next()
                .ok_or_else(|| "playground requires an action".to_string())?;
            if action != "sync" {
                return Err(format!(
                    "unrecognized playground action '{action}'; expected sync"
                ));
            }
            if let Some(extra) = positionals.next() {
                return Err(format!("unrecognized argument '{extra}'"));
            }
            Ok(Invocation::Sync {
                paths,
                playground: playground_dir.unwrap_or_else(|| root.join("playground")),
                update_lock,
                with_debug,
            })
        }
        other => Err(format!("unrecognized command '{other}'")),
    }
}

/// Groups `RESOURCE:CHARACTER_ID=FPS` overrides by resource.
pub fn group_sprite_frame_rates(
    specifications: &[String],
) -> Result<BTreeMap<String, BTreeMap<CharacterId, FrameRate>>, String> {
    let mut result: BTreeMap<String, BTreeMap<CharacterId, FrameRate>> = BTreeMap::new();
    for specification in specifications {
        let invalid = || {
            format!("invalid --sprite-fps '{specification}'; expected RESOURCE:CHARACTER_ID=FPS")
        };
        let (resource, rest) = specification.split_once(':').ok_or_else(invalid)?;
        if resource.is_empty() || rest.is_empty() {
            return Err(invalid());
        }
        let (character, rate) = rest.split_once('=').ok_or_else(invalid)?;
        let character: u16 = character.trim().parse().map_err(|_| invalid())?;
        let rate = FrameRate::parse(rate).filter(|rate| rate.numerator > 0);
        let rate = rate.ok_or_else(invalid)?;
        result
            .entry(resource.to_string())
            .or_default()
            .insert(CharacterId::new(character), rate);
    }
    Ok(result)
}

/// The usage text, shared by `--help` and every usage failure.
fn usage(program: &str) -> String {
    format!(
        "{program} converts authored SWF resources into a compact Godot resource tree.\n\
         \n\
         Usage:\n\
         \x20 {program} [OPTIONS] build <monsters|maps|all>\n\
         \x20 {program} [OPTIONS] playground sync [--update-lock] [--with-debug]\n\
         \n\
         Options:\n\
         \x20 --assets-dir <DIR>        directory holding <resource>.swf (default: inputs/swf)\n\
         \x20 --manifest <FILE>         sys_config.json to read (default: inputs/sys_config.json)\n\
         \x20 --delivery-dir <DIR>      directory receiving the framewright/ tree\n\
         \x20                             (default: outputs/delivered)\n\
         \x20 --intermediate-dir <DIR>  directory for readable exports, records and failures\n\
         \x20                             (default: outputs/intermediate)\n\
         \x20 --only <RESOURCE_OR_KEY>  convert only this resource or catalog key; repeatable\n\
         \x20 --force                   convert every selected resource even when its record\n\
         \x20                             still matches\n\
         \x20 --debug-json              also write the readable per-resource debug data\n\
         \x20 --sprite-fps <RESOURCE:CHARACTER_ID=FPS>\n\
         \x20                             nested clip rate for one resource; repeatable\n\
         \x20 --profile <rendering|size>  conversion profile (default: rendering)\n\
         \x20 --playground-dir <DIR>    playground project directory (default: ./playground)\n\
         \x20 --update-lock             refresh the tracked playground/assets.lock.json\n\
         \x20 --with-debug              also mirror readable intermediates into playground/debug/\n\
         \x20 -h, --help                show this message and exit"
    )
}
