//! The exported class that measures imported textures for the size passes.
//!
//! One run is one measurement barrier, and a barrier carries the jobs of every
//! map a build is optimizing: the host stages the assets the paused passes want
//! to measure into one throwaway project, imports it, and runs this class with
//! the batch and the report path. The class loads each asset as the engine
//! imported it, dumps its pixels and its coverage plane, and records the size of
//! the imported texture — the bytes the delivery actually costs. A batch of one
//! job is the same form, so a single-plan caller takes this path too.
//!
//! The dumps are the only way image data crosses the process boundary: the job
//! names an absolute file per dump, the class writes it there, and the pipeline
//! on the other side decodes it. Nothing is drawn, no window is opened, and no
//! scene is built: a barrier only asks what the engine already imported.
//!
//! The coverage plane is written the way the engine writes a coverage plane: an
//! eight-bit image whose red channel carries the coverage, which is the form
//! `optimize::measure::CoveragePlane::from_dump` reads back. The pixels are
//! written as the engine's own PNG encoder serializes them.
// The `#[class(init)]` glue expands to a constructor that names the `base` field
// twice, which `clippy::redundant_field_names` reads as a redundant field name;
// the generated impl is not inside the struct, so only a module-level allow
// reaches it.
#![allow(clippy::redundant_field_names)]

use std::fs;
use std::path::{Path, PathBuf};

use godot::builtin::GString;
use godot::classes::image::Format;
use godot::classes::{Image, ProjectSettings, Resource, ResourceLoader, Texture2D};
use godot::prelude::*;
use tdsheep_forge::optimize::measure::{
    CONTRACT_VERSION, MeasureBatch, MeasureBatchReport, MeasureReport, MeasureTarget, MeasuredAsset,
};

/// Exit code of a barrier that measured everything it was asked to.
pub const SUCCESS: i32 = 0;
/// Exit code of a barrier that could not.
pub const FAILURE: i32 = 1;
/// Exit code of a job this library was not built for.
pub const CONTRACT_MISMATCH: i32 = 2;

/// The prefix of a project-relative resource path.
const RES_PREFIX: &str = "res://";

/// The class the measurement project's script instantiates.
///
/// It holds no state: every call reads the job it is given and writes the report
/// it is asked for.
#[derive(GodotClass)]
#[class(base = RefCounted, init)]
pub struct ForgeGodotImages {
    base: Base<RefCounted>,
}

#[godot_api]
impl ForgeGodotImages {
    /// Measures the assets of the batch at `job_path` and writes `report_path`.
    ///
    /// Returns [`SUCCESS`] when every asset was measured, [`FAILURE`] when any
    /// of them could not be, and [`CONTRACT_MISMATCH`] when the batch speaks a
    /// revision this library was not built for. Both paths may be `res://` paths
    /// or paths on disk.
    #[func]
    fn measure(&self, job_path: GString, report_path: GString) -> i32 {
        match run(
            &globalize(&job_path.to_string()),
            &globalize(&report_path.to_string()),
        ) {
            Ok(code) => code,
            Err(message) => {
                godot_error!("{message}");
                FAILURE
            }
        }
    }
}

/// One barrier, from the batch it read to the report it wrote.
fn run(job_path: &Path, report_path: &Path) -> Result<i32, String> {
    let batch = read_batch(job_path)?;
    let mut reports = Vec::with_capacity(batch.jobs.len());
    let mut failed = false;
    for job in &batch.jobs {
        let mut assets = Vec::with_capacity(job.targets.len());
        for target in &job.targets {
            let measured = measure_asset(&job.project_dir, target);
            if measured.error.is_some() {
                failed = true;
            }
            assets.push(measured);
        }
        for asset in &assets {
            if let Some(error) = &asset.error {
                godot_error!("{}: {error}", asset.path);
            }
        }
        reports.push(MeasureReport {
            contract: CONTRACT_VERSION,
            resource: job.resource.clone(),
            assets,
        });
    }
    write_report(
        report_path,
        &MeasureBatchReport {
            contract: CONTRACT_VERSION,
            reports,
        },
    )?;
    Ok(if failed { FAILURE } else { SUCCESS })
}

/// Reads the measurement batch at `path`.
///
/// The revision is checked before the body is interpreted, so a library older
/// than the batch it was handed fails with a message that names the recipe which
/// rebuilds it instead of reading the batch wrongly. A batch of one job is the
/// same form, so a single-plan caller goes through the same code.
fn read_batch(path: &Path) -> Result<MeasureBatch, String> {
    let bytes = fs::read(path).map_err(|error| {
        format!(
            "could not read the measurement job {}: {error}",
            path.display()
        )
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "could not read the measurement job {}: {error}",
            path.display()
        )
    })?;
    let contract = value.get("contract").and_then(serde_json::Value::as_u64);
    if contract != Some(u64::from(CONTRACT_VERSION)) {
        return Err(format!(
            "the measurement job speaks contract {} where this library speaks {CONTRACT_VERSION}; \
             build the extension with `{}`",
            contract.map_or_else(|| "nothing".to_string(), |value| value.to_string()),
            crate::job::BUILD_RECIPE,
        ));
    }
    serde_json::from_value(value).map_err(|error| {
        format!(
            "could not read the measurement job {}: {error}",
            path.display()
        )
    })
}

/// Writes the measurement report at `path`.
fn write_report(path: &Path, report: &MeasureBatchReport) -> Result<(), String> {
    let target = path.display();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {target}: {error}"))?;
    }
    let json = serde_json::to_vec_pretty(report)
        .map_err(|error| format!("could not render the measurement report: {error}"))?;
    fs::write(path, json)
        .map_err(|error| format!("could not write the measurement report to {target}: {error}"))
}

/// Measures one asset the job names.
///
/// Every failure is reported inside the entry instead of aborting the barrier, so
/// the report names the asset that could not be measured and the pipeline fails
/// with that name rather than with a missing report.
fn measure_asset(project: &Path, target: &MeasureTarget) -> MeasuredAsset {
    let mut entry = MeasuredAsset {
        path: target.path.clone(),
        width: 0,
        height: 0,
        imported_bytes: 0,
        gpu_bytes: 0,
        pixels: target.pixels.clone(),
        coverage: target.coverage.clone(),
        error: None,
    };
    let Some(image) = load_texture(&target.path) else {
        entry.error = Some(String::from("the engine loaded no image for this asset"));
        return entry;
    };
    let width = image.get_width().max(0);
    let height = image.get_height().max(0);
    if width == 0 || height == 0 {
        entry.error = Some(format!(
            "the imported texture is {width}x{height}; it has no pixels to measure"
        ));
        return entry;
    }
    entry.width = width as u32;
    entry.height = height as u32;
    // The imported image's own data size is what the texture costs the GPU as
    // the engine holds it: four bytes per texel for a lossless picture, one for
    // a mask, and the compressed block data for a VRAM-compressed import. It is
    // read before the dumps, because saving the pixels of a compressed texture
    // has to decompress it.
    entry.gpu_bytes = u64::try_from(image.get_data_size()).unwrap_or(0);
    match write_dump(&image, &target.pixels) {
        Ok(()) => {}
        Err(error) => {
            entry.error = Some(error);
            return entry;
        }
    }
    match write_coverage(&image, &target.coverage) {
        Ok(()) => {}
        Err(error) => {
            entry.error = Some(error);
            return entry;
        }
    }
    match imported_bytes(project, &target.path) {
        Some(bytes) => entry.imported_bytes = bytes,
        None => {
            entry.error = Some(String::from(
                "the engine holds no imported texture for this asset",
            ));
        }
    }
    entry
}

/// Loads one asset as the engine imported it.
///
/// The asset is loaded as the texture the engine imported and read back as the
/// image that texture holds, which is the artwork a delivered scene draws.
fn load_texture(path: &str) -> Option<Gd<Image>> {
    let mut loader = ResourceLoader::singleton();
    let resource: Gd<Resource> = loader.load_ex(path).done()?;
    let texture = resource.try_cast::<Texture2D>().ok()?;
    texture.get_image()
}

/// Writes the imported pixels as the engine's own PNG.
fn write_dump(image: &Gd<Image>, path: &Path) -> Result<(), String> {
    let bytes = image.save_png_to_buffer();
    write_file(path, &bytes.to_vec())
}

/// Writes the coverage plane of one image.
///
/// The plane is the coverage of every pixel, written into the red channel of an
/// eight-bit image, which is the form the pipeline reads back. A picture carries
/// its coverage in the alpha channel and a mask — an eight-bit coverage plane the
/// size passes store — carries it in its own value, so which channel the coverage
/// is read from is decided from the format the engine imported the texture as.
///
/// A VRAM-compressed texture is decompressed into the picture's own format before
/// its coverage is read: block data has no alpha channel to ask about, and the
/// engine refuses to convert it. The image is copied before anything is done to
/// it, because a Godot object handle is a reference: converting a clone would
/// convert the image being measured, and the format read after it would be the
/// converted one.
fn write_coverage(image: &Gd<Image>, path: &Path) -> Result<(), String> {
    let width = image.get_width();
    let height = image.get_height();
    let format = image.get_format();
    let Some(mut rgba) = Image::create_from_data(width, height, false, format, &image.get_data())
    else {
        return Err(String::from(
            "the engine could not copy the measured texture",
        ));
    };
    // A texture the engine imported VRAM-compressed holds block data, which
    // cannot be converted or read a texel at a time: it is decompressed into the
    // picture's own format first. The coverage is then read from that format,
    // because a compressed block format carries no alpha channel of its own to
    // ask about.
    if rgba.is_compressed() && rgba.decompress() != godot::global::Error::OK {
        return Err(String::from(
            "the engine could not decompress the measured texture",
        ));
    }
    let decoded = rgba.get_format();
    rgba.convert(Format::RGBA8);
    let data = rgba.get_data().to_vec();
    if data.len() < (width as usize) * (height as usize) * 4 {
        return Err(format!(
            "the imported texture decoded to {} bytes where {width}x{height} needs {}",
            data.len(),
            (width as usize) * (height as usize) * 4
        ));
    }
    let alpha = has_alpha(decoded);
    let plane = coverage_source(decoded);
    let mut plane_bytes = vec![0_u8; (width as usize) * (height as usize) * 4];
    for index in 0..(width as usize) * (height as usize) {
        let coverage = if alpha {
            data[index * 4 + 3]
        } else if plane {
            data[index * 4]
        } else {
            255
        };
        plane_bytes[index * 4] = coverage;
        plane_bytes[index * 4 + 3] = 255;
    }
    let packed: PackedByteArray = plane_bytes.as_slice().into();
    let Some(plane) = Image::create_from_data(width, height, false, Format::RGBA8, &packed) else {
        return Err(String::from(
            "the engine could not build the coverage plane",
        ));
    };
    write_dump(&plane, path)
}

/// Whether one image format carries a usable alpha channel.
fn has_alpha(format: Format) -> bool {
    matches!(
        format,
        Format::RGBA8 | Format::RGBA4444 | Format::RGBAF | Format::RGBAH | Format::LA8
    )
}

/// Whether one image format carries coverage in its red channel.
///
/// An R8 or L8 image is a mask, not a picture: its value is the coverage it
/// describes, which is how a coverage plane is stored.
fn coverage_source(format: Format) -> bool {
    matches!(format, Format::R8 | Format::L8 | Format::LA8)
}

/// Writes one dump file, creating its directory.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|error| {
        format!(
            "could not write the measurement dump {}: {error}",
            path.display()
        )
    })
}

/// Returns the size of the texture the engine imported for one asset.
///
/// The engine's importer records where it wrote the imported resource in the
/// asset's own `.import` sidecar, so the size that is measured is the size of the
/// imported artifact and not of the source file the pipeline staged.
fn imported_bytes(project: &Path, path: &str) -> Option<u64> {
    let relative = path.strip_prefix(RES_PREFIX)?;
    let sidecar = project.join(format!("{relative}.import"));
    let text = fs::read_to_string(&sidecar).ok()?;
    let imported = sidecar_path(&text)?;
    let target = imported.strip_prefix(RES_PREFIX)?;
    let target = project.join(target);
    fs::metadata(&target).ok().map(|metadata| metadata.len())
}

/// Returns the imported resource one `.import` sidecar names.
fn sidecar_path(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().starts_with("path") {
            continue;
        }
        let value = value.trim().trim_matches('"');
        if value.starts_with(RES_PREFIX) {
            return Some(value.to_string());
        }
    }
    None
}

/// Returns an absolute path for a `res://` path, and the path itself otherwise.
fn globalize(path: &str) -> PathBuf {
    if path.starts_with(RES_PREFIX) {
        PathBuf::from(
            ProjectSettings::singleton()
                .globalize_path(path)
                .to_string(),
        )
    } else {
        PathBuf::from(path)
    }
}
