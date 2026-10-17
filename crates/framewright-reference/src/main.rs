//! Reference render oracle: draw one authored pose with Ruffle's player stack
//! and compare renders.
//!
//! ```text
//! framewright-reference capture --swf <path> --export <name> [--direction d|l|u|r]
//!     [--symbol <character>] [--frame <1-based>] [--size WxH]
//!     [--background black|white|transparent] [--origin top-left|center] --out <dir>
//! framewright-reference compare --reference <png> --candidate <png>
//!     [--tolerance <json>] --out <dir>
//! ```
//!
//! `capture` writes `<label>.png` and a `<label>.json` sidecar and prints the
//! paths it wrote. `compare` writes `metrics.json` and exits 1 when an exceeded
//! threshold is reported.
//!
//! This tool answers whether the SVG this repository emits depicts the picture
//! the authored source presents. It is never a delivery step, never a
//! dependency of `framewright` or `tdsheep-forge`, and it links the player stack
//! so those crates never do. See `docs/ruffle.md`.
//!
//! Exit codes: 0 on success, 2 on a usage error, 1 on a run failure or a
//! comparison that exceeds its tolerance.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use framewright_reference::{RUFFLE_REVISION, capture, compare, harness};
use sha2::{Digest, Sha256};

/// Exit code for a malformed command line or an unreadable input.
const USAGE_FAILURE: u8 = 2;
/// Exit code for a run that started and then failed.
const RUN_FAILURE: u8 = 1;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match arguments.first().map(String::as_str) {
        Some("capture") => capture_command(&arguments[1..]).map(|paths| {
            for path in paths {
                println!("{}", path.display());
            }
        }),
        Some("compare") => compare_command(&arguments[1..]),
        Some(other) => Err(Failure::Usage(format!(
            "unknown command {other:?}; expected capture or compare"
        ))),
        None => Err(Failure::Usage(
            "usage: framewright-reference <capture|compare> ...".to_string(),
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => {
            eprintln!("framewright-reference: {message}");
            ExitCode::from(USAGE_FAILURE)
        }
        Err(Failure::Run(message)) => {
            eprintln!("framewright-reference: {message}");
            ExitCode::from(RUN_FAILURE)
        }
    }
}

/// Which failure an error is.
enum Failure {
    /// The command line was wrong or an input could not be read.
    Usage(String),
    /// The run started and then failed.
    Run(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Run(message)
    }
}

/// Where the pose's own origin is placed in the captured viewport.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// The pose keeps the authored placement; its origin is the viewport's
    /// top-left corner. This is the right choice for artwork authored to fill
    /// the stage, such as a map.
    TopLeft,
    /// The pose is translated so its origin lands in the viewport's center.
    /// This is the right choice for a symbol authored around its own origin and
    /// placed by the game, such as a monster, whose root timeline draws nothing.
    Center,
}

impl Origin {
    fn parse(value: &str) -> Result<Self, Failure> {
        match value {
            "top-left" => Ok(Self::TopLeft),
            "center" => Ok(Self::Center),
            other => Err(Failure::Usage(format!(
                "--origin expects top-left or center, not {other:?}"
            ))),
        }
    }

    /// Returns the pose with this origin applied to a viewport of `size`.
    fn apply(self, pose: harness::Pose, size: (u32, u32)) -> harness::Pose {
        match self {
            Self::TopLeft => pose,
            Self::Center => harness::Pose {
                character: pose.character,
                matrix: pose.matrix
                    * swf::Matrix::translate(
                        swf::Twips::from_pixels(f64::from(size.0) / 2.0),
                        swf::Twips::from_pixels(f64::from(size.1) / 2.0),
                    ),
            },
        }
    }
}

/// The reported backdrop of a capture.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Background {
    /// Paint black behind the artwork.
    Black,
    /// Paint white behind the artwork.
    White,
    /// Leave the backdrop transparent.
    Transparent,
}

impl Background {
    fn parse(value: &str) -> Result<Self, Failure> {
        match value {
            "black" => Ok(Self::Black),
            "white" => Ok(Self::White),
            "transparent" => Ok(Self::Transparent),
            other => Err(Failure::Usage(format!(
                "--background expects black, white or transparent, not {other:?}"
            ))),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::White => "white",
            Self::Transparent => "transparent",
        }
    }

    /// The backdrop in little-endian RGBA byte order.
    fn color(self) -> [u8; 4] {
        match self {
            Self::Black => [0, 0, 0, 255],
            Self::White => [255, 255, 255, 255],
            Self::Transparent => [0, 0, 0, 0],
        }
    }
}

/// A command line being read, one flag at a time.
struct Args<'a> {
    items: &'a [String],
    index: usize,
}

impl<'a> Args<'a> {
    fn new(items: &'a [String]) -> Self {
        Self { items, index: 0 }
    }

    fn flag(&mut self) -> Option<&'a str> {
        let item = self.items.get(self.index)?;
        self.index += 1;
        Some(item.as_str())
    }

    fn value(&mut self, flag: &str) -> Result<String, Failure> {
        self.flag()
            .map(str::to_string)
            .ok_or_else(|| Failure::Usage(format!("{flag} needs a value")))
    }
}

/// Renders one pose and writes its capture and sidecar.
fn capture_command(arguments: &[String]) -> Result<Vec<PathBuf>, Failure> {
    let mut swf = None;
    let mut export = None;
    let mut direction = None;
    let mut symbol = None;
    let mut frame = 1u32;
    let mut size = None;
    let mut background = Background::Black;
    let mut origin = Origin::TopLeft;
    let mut out = None;

    let mut args = Args::new(arguments);
    while let Some(argument) = args.flag() {
        match argument {
            "--swf" => swf = Some(PathBuf::from(args.value(argument)?)),
            "--export" => export = Some(args.value(argument)?),
            "--direction" => {
                let wanted = args.value(argument)?;
                if !matches!(wanted.as_str(), "d" | "l" | "u" | "r") {
                    return Err(Failure::Usage(format!(
                        "--direction expects d, l, u or r, not {wanted:?}"
                    )));
                }
                direction = Some(wanted);
            }
            "--symbol" => {
                symbol =
                    Some(args.value(argument)?.parse().map_err(|_| {
                        Failure::Usage("--symbol expects a character id".to_string())
                    })?);
            }
            "--frame" => {
                frame = args
                    .value(argument)?
                    .parse()
                    .map_err(|_| Failure::Usage("--frame expects a frame number".to_string()))?;
                if frame == 0 {
                    return Err(Failure::Usage("--frame is one-based".to_string()));
                }
            }
            "--size" => size = Some(parse_size(&args.value(argument)?)?),
            "--background" => background = Background::parse(&args.value(argument)?)?,
            "--origin" => origin = Origin::parse(&args.value(argument)?)?,
            "--out" => out = Some(PathBuf::from(args.value(argument)?)),
            other => {
                return Err(Failure::Usage(format!("unexpected argument {other:?}")));
            }
        }
    }

    let swf = swf.ok_or_else(|| Failure::Usage("--swf is required".to_string()))?;
    let out = out.ok_or_else(|| Failure::Usage("--out is required".to_string()))?;
    if export.is_none() && symbol.is_none() {
        return Err(Failure::Usage(
            "capture needs --export or --symbol to know what to draw".to_string(),
        ));
    }
    if direction.is_some() && symbol.is_some() {
        return Err(Failure::Usage(
            "--direction selects a pose inside an export, so it cannot be combined with --symbol"
                .to_string(),
        ));
    }

    let bytes = std::fs::read(&swf)
        .map_err(|error| Failure::Usage(format!("cannot read {}: {error}", swf.display())))?;
    let library = harness::Library::read(&bytes)?;

    let export_name = export.clone().unwrap_or_default();
    let pose = match (symbol, direction.as_deref()) {
        (Some(symbol), _) => harness::Pose {
            character: symbol,
            matrix: swf::Matrix::IDENTITY,
        },
        (None, None) => harness::Pose {
            character: library.resolve_export(&export_name)?,
            matrix: swf::Matrix::IDENTITY,
        },
        (None, Some(direction)) => {
            let root = library.resolve_export(&export_name)?;
            let selector = library.find_selector(root)?.ok_or_else(|| {
                Failure::Run(format!(
                    "export {export_name:?} holds no four-direction selector, so --direction cannot select a pose"
                ))
            })?;
            library.direction_pose(&selector, direction)?
        }
    };

    let size = size.unwrap_or_else(|| default_size(&bytes));
    let pose = origin.apply(pose, size);
    let movie = harness::build_harness(&bytes, &pose)?;
    let transparent = background == Background::Transparent;
    let pixels = capture::render(movie, size, frame, background.color(), transparent)?;

    std::fs::create_dir_all(&out)
        .map_err(|error| Failure::Usage(format!("cannot create {}: {error}", out.display())))?;
    let label = label(&export_name, symbol, direction.as_deref(), frame);
    let image_path = out.join(format!("{label}.png"));
    let sidecar_path = out.join(format!("{label}.json"));

    write_png(&image_path, size, &pixels)?;
    let sidecar = serde_json::json!({
        "ruffle_revision": RUFFLE_REVISION,
        "swf": swf.display().to_string(),
        "swf_sha256": format!("{:x}", Sha256::digest(&bytes)),
        "export": export,
        "symbol": symbol,
        "direction": direction,
        "frame": frame,
        "size": [size.0, size.1],
        "background": background.label(),
        "origin": match origin {
            Origin::TopLeft => "top-left",
            Origin::Center => "center",
        },
    });
    let mut text = serde_json::to_string_pretty(&sidecar)
        .map_err(|error| Failure::Run(format!("cannot encode the sidecar: {error}")))?;
    text.push('\n');
    std::fs::write(&sidecar_path, text).map_err(|error| {
        Failure::Usage(format!("cannot write {}: {error}", sidecar_path.display()))
    })?;

    Ok(vec![image_path, sidecar_path])
}

/// Compares two renders and writes the measured difference.
fn compare_command(arguments: &[String]) -> Result<(), Failure> {
    let mut reference = None;
    let mut candidate = None;
    let mut tolerance = None;
    let mut out = None;

    let mut args = Args::new(arguments);
    while let Some(argument) = args.flag() {
        match argument {
            "--reference" => reference = Some(PathBuf::from(args.value(argument)?)),
            "--candidate" => candidate = Some(PathBuf::from(args.value(argument)?)),
            "--tolerance" => {
                tolerance = Some(compare::Tolerance::from_json(&args.value(argument)?)?)
            }
            "--out" => out = Some(PathBuf::from(args.value(argument)?)),
            other => return Err(Failure::Usage(format!("unexpected argument {other:?}"))),
        }
    }

    let reference =
        reference.ok_or_else(|| Failure::Usage("--reference is required".to_string()))?;
    let candidate =
        candidate.ok_or_else(|| Failure::Usage("--candidate is required".to_string()))?;
    let out = out.ok_or_else(|| Failure::Usage("--out is required".to_string()))?;
    let tolerance = tolerance.unwrap_or_default();

    let reference_image = compare::read_png(&reference)?;
    let candidate_image = compare::read_png(&candidate)?;
    let metrics = compare::measure(&reference_image, &candidate_image)?;
    let violations = tolerance.violations(&metrics);

    std::fs::create_dir_all(&out)
        .map_err(|error| Failure::Usage(format!("cannot create {}: {error}", out.display())))?;
    let metrics_path = out.join("metrics.json");
    std::fs::write(
        &metrics_path,
        compare::metrics_json(&metrics, &tolerance, &violations),
    )
    .map_err(|error| Failure::Usage(format!("cannot write {}: {error}", metrics_path.display())))?;

    println!("{}", metrics_path.display());
    println!(
        "rmse {:.4}, p99 {:.4}, alpha_rmse {:.4}, alpha_max {}",
        metrics.rmse, metrics.p99, metrics.alpha_rmse, metrics.alpha_max
    );
    if violations.is_empty() {
        Ok(())
    } else {
        for violation in &violations {
            eprintln!("framewright-reference: {violation}");
        }
        Err(Failure::Run(format!(
            "{} threshold(s) exceeded",
            violations.len()
        )))
    }
}

/// Parses a `WxH` viewport.
fn parse_size(text: &str) -> Result<(u32, u32), Failure> {
    let (width, height) = text
        .split_once(['x', 'X'])
        .ok_or_else(|| Failure::Usage("--size expects WxH".to_string()))?;
    let width = width
        .parse()
        .map_err(|_| Failure::Usage("--size expects WxH".to_string()))?;
    let height = height
        .parse()
        .map_err(|_| Failure::Usage("--size expects WxH".to_string()))?;
    if width == 0 || height == 0 {
        return Err(Failure::Usage(
            "--size expects positive dimensions".to_string(),
        ));
    }
    Ok((width, height))
}

/// The viewport that fits a source's stage exactly.
fn default_size(bytes: &[u8]) -> (u32, u32) {
    match swf::decompress_swf(bytes) {
        Ok(buffer) => {
            let stage = buffer.header.stage_size();
            (
                harness::even_viewport_dimension(stage.x_max - stage.x_min),
                harness::even_viewport_dimension(stage.y_max - stage.y_min),
            )
        }
        Err(_) => (256, 256),
    }
}

/// The name a capture is written under.
fn label(export: &str, symbol: Option<u16>, direction: Option<&str>, frame: u32) -> String {
    let mut label = if export.is_empty() {
        "symbol".to_string()
    } else {
        export.to_string()
    };
    if let Some(symbol) = symbol {
        label.push_str(&format!("_s{symbol}"));
    }
    if let Some(direction) = direction {
        label.push_str(&format!("_{direction}"));
    }
    label.push_str(&format!("_f{frame}"));
    label
}

/// Writes one capture as an 8-bit RGBA PNG.
fn write_png(path: &Path, size: (u32, u32), pixels: &[u8]) -> Result<(), Failure> {
    let expected = (size.0 as usize) * (size.1 as usize) * 4;
    if pixels.len() != expected {
        return Err(Failure::Run(format!(
            "the capture holds {} bytes, expected {expected}",
            pixels.len()
        )));
    }
    let file = std::fs::File::create(path)
        .map_err(|error| Failure::Usage(format!("cannot write {}: {error}", path.display())))?;
    let mut encoder = png::Encoder::new(file, size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| Failure::Run(format!("cannot write {}: {error}", path.display())))?;
    writer
        .write_image_data(pixels)
        .map_err(|error| Failure::Run(format!("cannot write {}: {error}", path.display())))?;
    Ok(())
}
