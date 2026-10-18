//! The engine half of the build: one throwaway Godot project per batch.
//!
//! Godot is the only writer of a delivered scene. The compiler produces a
//! typed [`ExportBatch`] of [`ExportJob`]s instead of markup — every scene a
//! build rebuilt, in one request — and [`host`] materializes it into a staging
//! project and supervises the engine process that constructs, packs, saves,
//! reloads and inspects every scene in one run. [`report`] is the evidence that
//! comes back: the produced files with their digests, which the host verifies
//! before the delivery accepts anything. A scene the engine could not build is
//! reported inside the batch, so its failure never hides the other scenes'.
//!
//! External tools are resolved once per build. `godot` is required and `resvg`
//! is required only when a job asks for a rasterised asset, because the
//! engine's own SVG importer does not implement filters, clip paths or blend
//! modes and those assets are rasterised where they are baked.

pub mod host;
pub mod job;
pub mod report;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

pub use job::{
    AssetFormat, AssetSpec, CONTRACT_VERSION, Color, ExportBatch, ExportJob, MaterialSpec,
    NodeSpec, Scalar, Transform,
};
pub use report::{ExportBatchReport, ExportReport, ExportedFile};

use crate::build::staging::unique_suffix;

/// Prefix of an engine diagnostic that makes a run a failure.
const SCRIPT_ERROR_PREFIX: &str = "SCRIPT ERROR:";
/// Prefix of an engine error that makes a run a failure.
const ERROR_PREFIX: &str = "ERROR:";
/// Engine noise that is known to be harmless on macOS.
const IGNORED_ERROR_FRAGMENT: &str = "ret != noErr";
/// How often a supervised run looks at the process it started.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Deadline of the version probe every resolved tool answers.
const VERSION_DEADLINE: Duration = Duration::from_secs(60);

/// The external tools one build resolved.
///
/// The extension library a build resolved is part of the tools because it is
/// what makes the engine able to build a scene at all; the host copies it into
/// every export project.
#[derive(Clone, Debug)]
pub struct GodotTools {
    /// The engine executable the export runs.
    pub godot: PathBuf,
    /// The version the engine reported.
    pub version: String,
    /// The built extension library the engine loads.
    pub library: PathBuf,
    /// The rasteriser baked assets are rendered with, when it is available.
    pub resvg: Option<PathBuf>,
}

/// Why one scene export could not run or did not succeed.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// An external tool the build needs is not installed.
    #[error("{tool} is required for map scenes and was not found; {hint}")]
    ToolMissing {
        /// The tool that is missing.
        tool: String,
        /// What the caller should do about it.
        hint: String,
    },
    /// The built extension library is not where the build expects it.
    #[error(
        "the Godot extension library is missing ({path}); build it with `just build-godot` \
         (or point TDSHEEP_FORGE_GODOT_LIB at it)"
    )]
    LibraryMissing {
        /// The path that was searched.
        path: String,
    },
    /// A process could not be started.
    #[error("could not run {program}: {detail}")]
    Spawn {
        /// The program that failed to start.
        program: String,
        /// What the operating system reported.
        detail: String,
    },
    /// A process outlived its deadline and was terminated.
    #[error("{command} did not finish within {seconds}s and was terminated")]
    Timeout {
        /// The command that ran out of time.
        command: String,
        /// The deadline it exceeded, in seconds.
        seconds: u64,
    },
    /// A process finished with a nonzero status or reported an engine error.
    #[error("{command} failed: {detail}")]
    EngineFailed {
        /// The command that failed.
        command: String,
        /// The first diagnostic the run printed, or its exit status.
        detail: String,
    },
    /// A file could not be read or written.
    #[error("could not access {path}: {source}")]
    Io {
        /// The location that failed.
        path: String,
        /// What the file system reported.
        #[source]
        source: io::Error,
    },
    /// The report the engine wrote could not be read.
    #[error("could not read the export report at {path}: {detail}")]
    ReportRead {
        /// The report that could not be read.
        path: String,
        /// What the reader or the JSON parser reported.
        detail: String,
    },
    /// The report contradicts the job it belongs to.
    #[error("{0}")]
    Report(String),
    /// An asset could not be materialized.
    #[error("could not prepare asset {key}: {detail}")]
    Asset {
        /// The asset that failed.
        key: String,
        /// What the rasteriser or the file system reported.
        detail: String,
    },
}

impl ExportError {
    /// The process exit code this failure deserves.
    ///
    /// A missing tool, library or report is a configuration error the caller
    /// has to fix; everything else is a failed run.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::ToolMissing { .. } | Self::LibraryMissing { .. } | Self::ReportRead { .. } => 2,
            Self::Spawn { .. }
            | Self::Timeout { .. }
            | Self::EngineFailed { .. }
            | Self::Io { .. }
            | Self::Report(_)
            | Self::Asset { .. } => 1,
        }
    }
}

/// The outcome of one supervised process run.
#[derive(Clone, Debug)]
pub struct EngineRun {
    /// The exit status the process reported.
    pub status: i32,
    /// Everything the process printed, stdout first.
    pub output: String,
}

/// Resolves the external tools one build needs.
///
/// The engine is required and its version is recorded, so a delivery made with
/// a different engine is a different delivery. The built extension library is
/// located here as well, because a build that cannot hand the engine its
/// extension is not going to produce a scene.
pub fn preflight() -> Result<GodotTools, ExportError> {
    let godot = find_on_path("godot").ok_or_else(|| ExportError::ToolMissing {
        tool: "godot".to_string(),
        hint: "install Godot 4.7 and put it on PATH".to_string(),
    })?;
    let version = tool_version(&godot).unwrap_or_default();
    Ok(GodotTools {
        godot,
        version,
        library: extension_library()?,
        resvg: find_on_path("resvg"),
    })
}

/// Returns the path of the built extension library.
///
/// An explicit `TDSHEEP_FORGE_GODOT_LIB` wins. Otherwise the library is looked
/// for beside the running executable, which is the `target/<profile>` directory
/// a `cargo run` leaves behind and also where a binary shipped with its
/// extension keeps it.
pub fn extension_library() -> Result<PathBuf, ExportError> {
    if let Some(explicit) = env::var_os("TDSHEEP_FORGE_GODOT_LIB") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(ExportError::LibraryMissing {
            path: path.display().to_string(),
        });
    }
    let name = extension_library_name();
    let directory = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| ExportError::LibraryMissing {
            path: name.to_string(),
        })?;
    let candidate = directory.join(name);
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err(ExportError::LibraryMissing {
        path: candidate.display().to_string(),
    })
}

/// Returns the file name of the extension library on this platform.
pub fn extension_library_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "libforge_godot.dylib"
    } else if cfg!(target_os = "windows") {
        "forge_godot.dll"
    } else {
        "libforge_godot.so"
    }
}

/// Finds one program on `PATH`.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for directory in env::split_paths(&path) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(target_os = "windows") {
            let executable = directory.join(format!("{name}.exe"));
            if executable.is_file() {
                return Some(executable);
            }
        }
    }
    None
}

/// Returns the first non-empty line a tool's `--version` prints.
fn tool_version(program: &Path) -> Option<String> {
    let run = run_supervised(program, &[OsString::from("--version")], VERSION_DEADLINE).ok()?;
    run.output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// Runs a program to completion, terminating it when it outlives its deadline.
///
/// Both streams are drained on their own threads and joined before `wait`
/// returns, so an engine that prints more than a pipe buffer can hold without
/// ever blocking, and nothing it printed is lost when it hangs.
pub fn run_supervised(
    program: &Path,
    arguments: &[OsString],
    deadline: Duration,
) -> Result<EngineRun, ExportError> {
    let command = render_command(program, arguments);
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| ExportError::Spawn {
            program: program.display().to_string(),
            detail: error.to_string(),
        })?;
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let expires = Instant::now() + deadline;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < expires => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = join(stdout);
                let _ = join(stderr);
                return Err(ExportError::Timeout {
                    command,
                    seconds: deadline.as_secs(),
                });
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = join(stdout);
                let _ = join(stderr);
                return Err(ExportError::Spawn {
                    program: program.display().to_string(),
                    detail: error.to_string(),
                });
            }
        }
    };
    let output = format!(
        "{}{}",
        join(stdout).unwrap_or_default(),
        join(stderr).unwrap_or_default()
    );
    Ok(EngineRun {
        status: status.code().unwrap_or(-1),
        output,
    })
}

/// The engine diagnostics that make a run a failure.
///
/// The engine reports script and resource errors on its streams and still
/// exits zero, so the exit status alone never proves a run succeeded.
pub fn engine_errors(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|line| {
            (line.starts_with(SCRIPT_ERROR_PREFIX) || line.starts_with(ERROR_PREFIX))
                && !line.contains(IGNORED_ERROR_FRAGMENT)
        })
        .map(str::to_string)
        .collect()
}

/// Reads a stream to the end on its own thread.
fn drain(stream: impl io::Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut text = String::new();
        let mut reader = stream;
        let _ = reader.read_to_string(&mut text);
        text
    })
}

/// Joins a drained stream, reporting nothing when its thread panicked.
fn join(handle: Option<thread::JoinHandle<String>>) -> Option<String> {
    match handle {
        Some(handle) => handle.join().ok(),
        None => Some(String::new()),
    }
}

/// Renders a command for diagnostics.
fn render_command(program: &Path, arguments: &[OsString]) -> String {
    let mut text = program.display().to_string();
    for argument in arguments {
        text.push(' ');
        text.push_str(&argument.to_string_lossy());
    }
    text
}

/// Reads one file of a staging project.
pub(crate) fn read_staged(path: &Path) -> Result<Vec<u8>, ExportError> {
    fs::read(path).map_err(|error| ExportError::Io {
        path: path.display().to_string(),
        source: error,
    })
}

/// Writes one file of a staging project, creating its parents.
pub(crate) fn write_staged(path: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| ExportError::Io {
            path: parent.display().to_string(),
            source: error,
        })?;
    }
    fs::write(path, bytes).map_err(|error| ExportError::Io {
        path: path.display().to_string(),
        source: error,
    })
}

/// Returns a private path below `directory`.
pub(crate) fn private_name(prefix: &str) -> String {
    format!("{prefix}-{}", unique_suffix())
}
