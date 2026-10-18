//! One throwaway Godot project for a build's measurement barriers, and one for
//! its final export.
//!
//! The engine never runs in the delivery and never in the checkout: a batch of
//! jobs is exported inside one staging project, which holds the tracked host
//! project, the delivered runtime layer, the built extension library and every
//! job's assets. The project is created from scratch, so nothing a previous run
//! imported can leak into this one, and the produced scenes are read back from
//! it before the project disappears. A build's measurement barriers share one
//! further project, so each barrier imports and measures every map's assets in
//! one run.
//!
//! The engine is invoked twice per export batch, and once per measurement
//! barrier. A batch imports every resource its scenes resolve with
//! `--editor --import --quit` (deadline fifteen minutes) and then runs the
//! bootstrap script, which builds, saves, reloads and inspects every scene
//! (deadline ten minutes). A measurement barrier imports the whole measurement
//! project once and reads every map's textures back in one script run. A build
//! therefore runs the engine per batch — the whole corpus's final export, and
//! one run per pass barrier — and never per map. Every run is supervised: a child
//! that outlives its deadline is terminated and reaped, its streams are drained
//! continuously so a chatty engine cannot deadlock on a full pipe, and its
//! output is inspected for engine errors, because the engine reports script and
//! resource failures on its streams and still exits zero.
//!
//! What the report claims is verified here. Every file it names must exist
//! inside the project with the digest it recorded, the report must carry the
//! contract revision this build speaks, and the run must have produced exactly
//! the nodes the job asked for. A report that does not hold up fails that job and
//! no other: the delivery publishes nothing this host did not read back, and one
//! scene the engine could not build never hides the rest of the batch.
//!
//! # Import settings
//!
//! A texture the compression pass accepted, and the VRAM-compressed candidate a
//! measurement barrier has to trial, are imported with settings the engine is
//! asked for rather than guesses: the host seeds the asset's `.import` sidecar
//! with the recorded `compress/mode` before the import pass, the engine imports
//! the asset that way and rewrites the sidecar from the source and those settings,
//! and [`read_import`] hands back the file *the engine wrote*. What the delivery
//! publishes beside an accepted texture is therefore engine output, and what a
//! barrier measured is the engine's own decode of the compressed import.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io};

use super::{
    AssetFormat, AssetSpec, CONTRACT_VERSION, EngineRun, ExportBatch, ExportBatchReport,
    ExportError, ExportJob, ExportReport, ExportedFile, GodotTools, engine_errors,
    extension_library_name, private_name, read_staged, run_supervised, write_staged,
};
use crate::build::fingerprint;
use crate::delivery::runtime::RUNTIME_FILES;
use crate::optimize::measure::{
    self, ImportSettings, MeasureBatch, MeasureBatchReport, MeasureJob, MeasureReport,
};
use crate::wire;

/// Deadline of the import pass, in seconds.
pub const IMPORT_DEADLINE_SECONDS: u64 = 900;
/// Deadline of the scene-building pass, in seconds.
pub const BUILD_DEADLINE_SECONDS: u64 = 600;
/// Deadline of one measurement pass, in seconds.
pub const MEASURE_DEADLINE_SECONDS: u64 = 600;
/// Deadline of one rasteriser run, in seconds.
pub const RASTER_DEADLINE_SECONDS: u64 = 300;
/// Name of the export batch inside the export project.
pub const JOB_NAME: &str = "forge-job.json";
/// Name of the export batch report inside the export project.
pub const REPORT_NAME: &str = "forge-report.json";
/// Script the engine runs to build the scenes.
pub const BOOTSTRAP_SCRIPT: &str = "res://bootstrap.gd";
/// Name of the measurement batch inside a measurement project.
pub const MEASURE_JOB_NAME: &str = "forge-measure.json";
/// Name of the measurement batch report inside a measurement project.
pub const MEASURE_REPORT_NAME: &str = "forge-measure-report.json";
/// Script the engine runs to measure a project's textures.
pub const MEASURE_SCRIPT: &str = "res://measure.gd";

/// Name of the tracked host project file inside the export project.
const PROJECT_FILE: &str = "project.godot";
/// Name of the tracked extension declaration inside the export project.
const EXTENSION_FILE: &str = "forge_godot.gdextension";
/// Name of the bootstrap script inside the export project.
const BOOTSTRAP_FILE: &str = "bootstrap.gd";
/// Name of the measurement script inside the export project.
const MEASURE_FILE: &str = "measure.gd";
/// Path of the engine's own list of the GDExtensions a project loads.
const EXTENSION_LIST: &str = ".godot/extension_list.cfg";

/// The tracked Godot project the engine runs in.
const HOST_PROJECT: &[u8] = include_bytes!("../../../forge-godot/host/project.godot");
/// The tracked extension declaration, which names the library the host installs.
const HOST_EXTENSION: &[u8] = include_bytes!("../../../forge-godot/host/forge_godot.gdextension");
/// The tracked bootstrap script the second engine pass runs.
const HOST_BOOTSTRAP: &[u8] = include_bytes!("../../../forge-godot/host/bootstrap.gd");
/// The tracked measurement script a measurement barrier runs.
const HOST_MEASURE: &[u8] = include_bytes!("../../../forge-godot/host/measure.gd");

/// Builds, saves, reloads and inspects one scene inside its own project.
///
/// This is the batch of one job, which is what a caller that exports a single
/// scene — and the integration tests — drive.
pub fn export_scene(tools: &GodotTools, job: &ExportJob) -> Result<ExportReport, ExportError> {
    export_scene_with_deadlines(
        tools,
        job,
        Duration::from_secs(IMPORT_DEADLINE_SECONDS),
        Duration::from_secs(BUILD_DEADLINE_SECONDS),
    )
}

/// Builds one scene with explicit deadlines for the two engine passes.
///
/// [`export_scene`] is this function with the deadlines a delivery uses; the
/// separation lets a caller that supervises its own time budget, and the
/// integration tests that cannot wait fifteen minutes, exercise the same path.
/// The scene's own project is created here and its assets staged into it, which
/// is exactly what [`export_batch`] expects a caller to have done.
pub fn export_scene_with_deadlines(
    tools: &GodotTools,
    job: &ExportJob,
    import_deadline: Duration,
    build_deadline: Duration,
) -> Result<ExportReport, ExportError> {
    let project = job.project_dir.as_path();
    create_export_project(project, &job.namespace)?;
    for asset in &job.assets {
        materialize_asset(tools, project, asset)?;
    }
    let batch = ExportBatch {
        contract: CONTRACT_VERSION,
        jobs: vec![job.clone()],
    };
    let mut results =
        export_batch_with_deadlines(tools, project, &batch, import_deadline, build_deadline)?;
    results
        .pop()
        .ok_or_else(|| ExportError::Report(String::from("the scene export answered no job")))?
}

/// Creates the throwaway project one build's scenes are exported in.
///
/// The project holds the tracked host project and the delivered runtime layer:
/// the caller stages every batch's assets into it with [`materialize_asset`] and
/// then hands the batch to [`export_batch`]. It is created from scratch, because
/// a project that survived an earlier run would be read as if this run had
/// imported it.
pub fn create_export_project(project: &Path, namespace: &str) -> Result<(), ExportError> {
    recreate(project)?;
    write_host_project(project)?;
    write_runtime_layer(project, namespace)
}

/// Builds, saves, reloads and inspects every scene of one batch in one project.
pub fn export_batch(
    tools: &GodotTools,
    project: &Path,
    batch: &ExportBatch,
) -> Result<Vec<Result<ExportReport, ExportError>>, ExportError> {
    export_batch_with_deadlines(
        tools,
        project,
        batch,
        Duration::from_secs(IMPORT_DEADLINE_SECONDS),
        Duration::from_secs(BUILD_DEADLINE_SECONDS),
    )
}

/// Builds every scene of one batch with explicit deadlines for the engine passes.
///
/// The batch's assets are staged into `project` by [`materialize_asset`] before
/// this runs, and the compression seeds are written here before the import pass.
/// The engine imports the project once and then builds, saves, reloads and
/// inspects every scene in one script run, so the final export costs two engine
/// invocations for the whole corpus instead of two per map.
///
/// The result holds one entry per job, in the batch's order. A job the engine
/// answered with a failed report is an error of that job alone — the others keep
/// their reports — because the batch's script run never stops at a scene it
/// could not build. A missing or unusable batch report is the batch's own
/// failure and fails every job in it.
pub fn export_batch_with_deadlines(
    tools: &GodotTools,
    project: &Path,
    batch: &ExportBatch,
    import_deadline: Duration,
    build_deadline: Duration,
) -> Result<Vec<Result<ExportReport, ExportError>>, ExportError> {
    if batch.jobs.is_empty() {
        return Ok(Vec::new());
    }
    // The batch shares one project and one runtime layer, so a job that names a
    // different namespace cannot be built where the others are.
    let namespace = &batch.jobs[0].namespace;
    for job in &batch.jobs {
        if job.namespace != *namespace {
            return Err(ExportError::Report(format!(
                "the export batch mixes the namespaces '{namespace}' and '{}'",
                job.namespace
            )));
        }
        if job.project_dir.as_path() != project {
            return Err(ExportError::Report(format!(
                "the export batch stages '{}' but the project is '{}'",
                job.project_dir.display(),
                project.display()
            )));
        }
    }
    for job in &batch.jobs {
        for asset in &job.assets {
            if let Some(settings) = asset.compression {
                seed_import(project, &asset.path, settings)?;
            }
        }
    }
    write_batch(project, batch)?;
    // The extension is installed only for the second pass. Engine 4.7.2 crashes
    // in its editor's first import of a project that loads a GDExtension (a
    // segmentation fault in the shader translation path, reproduced with this
    // binding and with a minimal probe extension alike), and the import pass
    // needs no extension: it only imports the resources the scenes resolve. The
    // scene builder itself is the second pass, which runs without an editor and
    // loads the extension normally.
    run_import(tools, project, import_deadline)?;
    install_extension(project, &tools.library)?;
    register_extension(project)?;
    run_build(tools, project, build_deadline)?;
    let report = read_batch_report(project)?;
    verify_batch(project, batch, &report)
}

/// Removes a previous project, then creates an empty one.
///
/// A project that survived an earlier run holds an import cache and an editor
/// history that would otherwise be read as if this run had written them, so it
/// is never reused.
fn recreate(project: &Path) -> Result<(), ExportError> {
    if project.exists() {
        fs::remove_dir_all(project).map_err(|error| io_error(project, error))?;
    }
    fs::create_dir_all(project).map_err(|error| io_error(project, error))
}

/// Writes the tracked host project into the export project.
///
/// The extension declaration is deliberately absent until the scene-building
/// pass: the import pass loads no extension (see [`export_scene_with_deadlines`]).
fn write_host_project(project: &Path) -> Result<(), ExportError> {
    write_staged(&project.join(PROJECT_FILE), HOST_PROJECT)?;
    write_staged(&project.join(BOOTSTRAP_FILE), HOST_BOOTSTRAP)?;
    write_staged(&project.join(MEASURE_FILE), HOST_MEASURE)
}

/// Creates the throwaway project a build's measurement barriers run in.
///
/// A measurement project holds the tracked host project and nothing else: the
/// engine imports the assets a barrier stages into it, and the measurement pass
/// reads them back. It is created from scratch, because a project that survived
/// an earlier run would be read as if this run had imported it. One project
/// serves every barrier of a build — each map stages its assets below its own
/// resource directory, so the maps never collide — and it is removed with the
/// build's staging directory.
pub fn create_measure_project(project: &Path) -> Result<(), ExportError> {
    recreate(project)?;
    write_host_project(project)
}

/// Runs one measurement barrier over a measurement project.
///
/// The assets the barrier measures are staged into the project by
/// [`materialize_asset`] before this runs. The engine imports the project
/// without the extension, because the editor's first import of a project that
/// loads a GDExtension crashes the installed engine; the extension is installed
/// for the measurement pass itself, which reads the imported textures back.
///
/// A barrier is a batch: this is the batch of one job, which is what a caller
/// that measures a single plan — and the integration tests — drive.
pub fn measure(
    tools: &GodotTools,
    project: &Path,
    job: &MeasureJob,
) -> Result<MeasureReport, ExportError> {
    measure_with_deadlines(
        tools,
        project,
        job,
        Duration::from_secs(IMPORT_DEADLINE_SECONDS),
        Duration::from_secs(MEASURE_DEADLINE_SECONDS),
    )
}

/// Runs one measurement barrier with explicit deadlines.
pub fn measure_with_deadlines(
    tools: &GodotTools,
    project: &Path,
    job: &MeasureJob,
    import_deadline: Duration,
    measure_deadline: Duration,
) -> Result<MeasureReport, ExportError> {
    let batch = MeasureBatch {
        contract: measure::CONTRACT_VERSION,
        jobs: vec![job.clone()],
    };
    let mut reports =
        measure_batch_with_deadlines(tools, project, &batch, import_deadline, measure_deadline)?;
    reports.pop().ok_or_else(|| {
        ExportError::Report(String::from("the measurement barrier answered no jobs"))
    })
}

/// Runs one build's measurement barrier.
///
/// The batch's jobs are the assets of every map that paused at this barrier,
/// staged into the project by [`materialize_asset`] before this runs. The engine
/// imports the whole project once and reads every job's textures back in one
/// run, so a build runs the engine per barrier instead of per barrier per map.
/// The result is one report per job, in the batch's order.
pub fn measure_batch(
    tools: &GodotTools,
    project: &Path,
    batch: &MeasureBatch,
) -> Result<Vec<MeasureReport>, ExportError> {
    measure_batch_with_deadlines(
        tools,
        project,
        batch,
        Duration::from_secs(IMPORT_DEADLINE_SECONDS),
        Duration::from_secs(MEASURE_DEADLINE_SECONDS),
    )
}

/// Runs one build's measurement barrier with explicit deadlines.
pub fn measure_batch_with_deadlines(
    tools: &GodotTools,
    project: &Path,
    batch: &MeasureBatch,
    import_deadline: Duration,
    measure_deadline: Duration,
) -> Result<Vec<MeasureReport>, ExportError> {
    write_measure_batch(project, batch)?;
    remove_measure_report(project)?;
    seed_import_settings(project, batch)?;
    remove_extension(project)?;
    run_import(tools, project, import_deadline)?;
    install_extension(project, &tools.library)?;
    register_extension(project)?;
    run_measure(tools, project, measure_deadline)?;
    let report = read_measure_batch_report(project)?;
    verify_measure_batch(batch, &report)?;
    Ok(report.reports)
}

/// Seeds the import settings the barrier's trials asked for.
///
/// A trial that has to be imported differently from the delivery names its
/// settings on its target, and the seed is written before the import pass so the
/// engine itself imports the asset that way. The import pass then rewrites the
/// sidecar from the source and the settings it was given, so a sidecar read back
/// afterwards is the engine's own output rather than anything rendered here.
fn seed_import_settings(project: &Path, batch: &MeasureBatch) -> Result<(), ExportError> {
    for job in &batch.jobs {
        for target in &job.targets {
            if let Some(settings) = target.import {
                seed_import(project, &target.path, settings)?;
            }
        }
    }
    Ok(())
}

/// Seeds one asset's import settings before an import pass.
///
/// The seed is a single `[params]` entry, not a rendered sidecar: the engine
/// fills in every other setting from its own defaults and rewrites the file it
/// reads, which is what makes the delivered sidecar the engine's own output.
fn seed_import(
    project: &Path,
    resource_path: &str,
    settings: ImportSettings,
) -> Result<(), ExportError> {
    let destination = asset_destination(project, resource_path)?;
    let sidecar = import_path(&destination);
    let text = format!("[params]\n\ncompress/mode={}\n", settings.compress_mode);
    write_staged(&sidecar, text.as_bytes())
}

/// Returns the `.import` sidecar path of one materialized asset.
fn import_path(destination: &Path) -> PathBuf {
    let mut sidecar = destination.as_os_str().to_os_string();
    sidecar.push(".import");
    PathBuf::from(sidecar)
}

/// Reads the import sidecar the engine wrote for one materialized asset.
///
/// The sidecar of an accepted texture is published beside it, so the delivery
/// reads exactly the file the engine imported the texture with — never a file
/// this build authored.
pub fn read_import(project: &Path, resource_path: &str) -> Result<Vec<u8>, ExportError> {
    let destination = asset_destination(project, resource_path)?;
    read_staged(&import_path(&destination))
}

/// Removes the extension a previous barrier installed.
///
/// An import pass must not load the extension, so the declaration, the library
/// and the engine's list of loaded extensions are removed before it runs.
fn remove_extension(project: &Path) -> Result<(), ExportError> {
    for path in [
        project.join(EXTENSION_FILE),
        project.join(extension_library_name()),
        project.join(EXTENSION_LIST),
    ] {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&path, error)),
        }
    }
    Ok(())
}

/// Removes a previous barrier's report.
///
/// The engine writes the report at the end of its run, so a report that
/// survived an earlier barrier is not this barrier's answer: a barrier that
/// dies before writing must be read as a failure instead of as the previous
/// barrier's measurements.
fn remove_measure_report(project: &Path) -> Result<(), ExportError> {
    let path = project.join(MEASURE_REPORT_NAME);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(&path, error)),
    }
}

/// Writes the measurement batch into the project as stable JSON.
fn write_measure_batch(project: &Path, batch: &MeasureBatch) -> Result<(), ExportError> {
    let path = project.join(MEASURE_JOB_NAME);
    let bytes = wire::stable_json(batch).map_err(|error| ExportError::Io {
        path: path.display().to_string(),
        source: io::Error::other(error),
    })?;
    write_staged(&path, &bytes)
}

/// Measures the imported textures of one project.
fn run_measure(tools: &GodotTools, project: &Path, deadline: Duration) -> Result<(), ExportError> {
    let arguments = vec![
        os("--headless"),
        os("--path"),
        project.as_os_str().to_os_string(),
        os("--script"),
        os(MEASURE_SCRIPT),
        os("--"),
        project.join(MEASURE_JOB_NAME).into_os_string(),
        project.join(MEASURE_REPORT_NAME).into_os_string(),
    ];
    let run = run_supervised(&tools.godot, &arguments, deadline)?;
    ensure_success(&command_line(&tools.godot, &arguments), &run)
}

/// Reads the measurement batch report the engine wrote.
fn read_measure_batch_report(project: &Path) -> Result<MeasureBatchReport, ExportError> {
    let path = project.join(MEASURE_REPORT_NAME);
    let hint = "the extension library may be missing or outdated; build it with `just build-godot`";
    let bytes = read_staged(&path).map_err(|error| ExportError::ReportRead {
        path: path.display().to_string(),
        detail: format!("{error}; {hint}"),
    })?;
    serde_json::from_slice(&bytes).map_err(|error| ExportError::ReportRead {
        path: path.display().to_string(),
        detail: format!("{error}; {hint}"),
    })
}

/// Verifies a batched measurement report against the batch it answers.
///
/// The jobs of one barrier share one engine run, so the report is checked as a
/// whole: it has to answer every job, in the batch's order, and each job's
/// report has to hold up on its own. The failure names the job it happened on,
/// because that is the job a build reports as the one that failed.
fn verify_measure_batch(
    batch: &MeasureBatch,
    report: &MeasureBatchReport,
) -> Result<(), ExportError> {
    if report.contract != measure::CONTRACT_VERSION {
        return Err(ExportError::Report(format!(
            "the measurement report speaks contract {} but this build speaks {}; \
             build the extension with `just build-godot`",
            report.contract,
            measure::CONTRACT_VERSION
        )));
    }
    if report.reports.len() != batch.jobs.len() {
        return Err(ExportError::Report(format!(
            "the measurement report answered {} jobs but the barrier holds {}",
            report.reports.len(),
            batch.jobs.len()
        )));
    }
    for (job, report) in batch.jobs.iter().zip(&report.reports) {
        verify_measure_report(job, report).map_err(|error| {
            ExportError::Report(format!("the job for {} failed: {error}", job.resource))
        })?;
    }
    Ok(())
}

/// Verifies a measurement report against the job it answers.
///
/// A report that names another resource, another asset or another dump is not a
/// measurement of this job, and a dump that is not on disk is not a measurement
/// at all.
fn verify_measure_report(job: &MeasureJob, report: &MeasureReport) -> Result<(), ExportError> {
    if report.contract != measure::CONTRACT_VERSION {
        return Err(ExportError::Report(format!(
            "the measurement report speaks contract {} but this build speaks {}; \
             build the extension with `just build-godot`",
            report.contract,
            measure::CONTRACT_VERSION
        )));
    }
    if report.resource != job.resource {
        return Err(ExportError::Report(format!(
            "the measurement report answers for '{}' where the job asked for '{}'",
            report.resource, job.resource
        )));
    }
    if report.assets.len() != job.targets.len() {
        return Err(ExportError::Report(format!(
            "the measurement report measured {} assets but the job asked for {}",
            report.assets.len(),
            job.targets.len()
        )));
    }
    for (target, measured) in job.targets.iter().zip(&report.assets) {
        if measured.path != target.path {
            return Err(ExportError::Report(format!(
                "the measurement report measured '{}' where the job asked for '{}'",
                measured.path, target.path
            )));
        }
        if let Some(error) = &measured.error {
            return Err(ExportError::Report(format!(
                "'{}' could not be measured: {error}",
                measured.path
            )));
        }
        for dump in [&measured.pixels, &measured.coverage] {
            if dump != &target.pixels && dump != &target.coverage {
                return Err(ExportError::Report(format!(
                    "the measurement report wrote '{}', which the job did not ask for",
                    dump.display()
                )));
            }
            let size = fs::metadata(dump)
                .map_err(|error| ExportError::Report(format!("{}: {error}", dump.display())))?
                .len();
            if size == 0 {
                return Err(ExportError::Report(format!(
                    "the measurement report left '{}' empty",
                    dump.display()
                )));
            }
        }
        if measured.width == 0 || measured.height == 0 {
            return Err(ExportError::Report(format!(
                "the measurement report recorded '{}' as {}x{}",
                measured.path, measured.width, measured.height
            )));
        }
    }
    Ok(())
}

/// Installs the extension declaration and the built library.
fn install_extension(project: &Path, library: &Path) -> Result<(), ExportError> {
    let bytes = read_staged(library)?;
    write_staged(&project.join(EXTENSION_FILE), HOST_EXTENSION)?;
    write_staged(&project.join(extension_library_name()), &bytes)
}

/// Registers the installed extension with the engine.
///
/// The engine discovers GDExtensions through the list its editor writes into
/// the project's cache, and a run without an editor does not perform that scan
/// itself: without the list the scene builder is simply not there and the build
/// pass reports a missing class. Writing the same single line the editor writes
/// registers exactly the extension this project holds, and nothing else.
fn register_extension(project: &Path) -> Result<(), ExportError> {
    let list = project.join(EXTENSION_LIST);
    let entry = format!("res://{EXTENSION_FILE}\n");
    write_staged(&list, entry.as_bytes())
}

/// Writes the delivered runtime layer below the job's namespace.
fn write_runtime_layer(project: &Path, namespace: &str) -> Result<(), ExportError> {
    let root = namespace_root(project, namespace)?;
    for (relative, bytes) in RUNTIME_FILES {
        let destination = resolve_inside(&root, relative).ok_or_else(|| {
            ExportError::Report(format!(
                "the delivered runtime path '{relative}' is not project-relative"
            ))
        })?;
        write_staged(&destination, bytes)?;
    }
    Ok(())
}

/// Materializes one asset inside a project.
///
/// The size passes stage their candidates through this same rule, so a texture a
/// barrier measures is produced exactly as the delivery produces it.
pub fn materialize_asset(
    tools: &GodotTools,
    project: &Path,
    asset: &AssetSpec,
) -> Result<(), ExportError> {
    let destination = asset_destination(project, &asset.path)?;
    if let Some(encoded) = &asset.raster {
        return write_staged(&destination, &decode_raster(asset, encoded)?);
    }
    match asset.format {
        AssetFormat::Svg => write_staged(&destination, asset.svg.as_bytes()),
        AssetFormat::Png => write_staged(
            &destination,
            &rasterise_asset(tools, &asset.key, &asset.svg)?,
        ),
        // A WebP is never rasterised from markup: the only thing that produces
        // one is a size pass, which stores its pixels.
        AssetFormat::Webp => Err(ExportError::Asset {
            key: asset.key.clone(),
            detail: String::from("a WebP asset carries no stored pixels"),
        }),
    }
}

/// Rasterises one asset's markup into the PNG the delivery publishes.
///
/// This is the only rasterisation rule in the build: a materialized `Png` asset is
/// the bytes resvg writes for its markup, and the size pass chain resolves the same
/// bytes into the plan before it measures anything. The intermediate markup is kept
/// out of the project — it is written under the system temporary directory and
/// removed again, so the engine never imports it as a second resource.
pub(crate) fn rasterise_asset(
    tools: &GodotTools,
    key: &str,
    svg: &str,
) -> Result<Vec<u8>, ExportError> {
    let resvg = tools
        .resvg
        .as_deref()
        .ok_or_else(|| ExportError::ToolMissing {
            tool: "resvg".to_string(),
            hint: "baked map effects require it; install resvg and put it on PATH".to_string(),
        })?;
    let directory = env::temp_dir().join(private_name("forge-resvg"));
    fs::create_dir_all(&directory).map_err(|error| asset_error(key, error))?;
    let source = directory.join("asset.svg");
    let target = directory.join("asset.png");
    let result =
        rasterise_in(resvg, key, svg, &source, &target).and_then(|()| read_staged(&target));
    let _ = fs::remove_dir_all(&directory);
    result
}

/// Decodes the stored pixels one asset carries.
///
/// The bytes are the encoding the size pass wrote, so a candidate that was
/// measured at a barrier and the file the delivery publishes are the same bytes.
/// A malformed payload fails the materialization instead of writing a texture
/// the pass never measured.
fn decode_raster(asset: &AssetSpec, encoded: &str) -> Result<Vec<u8>, ExportError> {
    wire::base64_decode(encoded).map_err(|error| ExportError::Asset {
        key: asset.key.clone(),
        detail: format!("the stored pixels are not base64: {error}"),
    })
}

/// Returns where one asset is written inside the export project.
fn asset_destination(project: &Path, resource_path: &str) -> Result<PathBuf, ExportError> {
    let relative = resource_path
        .strip_prefix("res://")
        .ok_or_else(|| ExportError::Asset {
            key: resource_path.to_string(),
            detail: format!("asset path '{resource_path}' is not a Godot resource path"),
        })?;
    resolve_inside(project, relative).ok_or_else(|| ExportError::Asset {
        key: resource_path.to_string(),
        detail: format!("asset path '{resource_path}' is not project-relative"),
    })
}

/// Runs the rasteriser for one asset against prepared paths.
fn rasterise_in(
    resvg: &Path,
    key: &str,
    svg: &str,
    source: &Path,
    destination: &Path,
) -> Result<(), ExportError> {
    fs::write(source, svg).map_err(|error| asset_error(key, error))?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| asset_error(key, error))?;
    }
    let run = run_supervised(
        resvg,
        &[
            source.as_os_str().to_os_string(),
            destination.as_os_str().to_os_string(),
        ],
        Duration::from_secs(RASTER_DEADLINE_SECONDS),
    )
    .map_err(|error| ExportError::Asset {
        key: key.to_string(),
        detail: error.to_string(),
    })?;
    if run.status != 0 {
        return Err(ExportError::Asset {
            key: key.to_string(),
            detail: failure_detail(&run),
        });
    }
    Ok(())
}

/// Writes the export batch into the project as stable JSON.
fn write_batch(project: &Path, batch: &ExportBatch) -> Result<(), ExportError> {
    let path = project.join(JOB_NAME);
    let bytes = wire::stable_json(batch).map_err(|error| ExportError::Io {
        path: path.display().to_string(),
        source: io::Error::other(error),
    })?;
    write_staged(&path, &bytes)
}

/// Imports every resource the staged project holds.
fn run_import(
    tools: &GodotTools,
    project: &Path,
    import_deadline: Duration,
) -> Result<(), ExportError> {
    let import_arguments = vec![
        os("--headless"),
        os("--path"),
        project.as_os_str().to_os_string(),
        os("--editor"),
        os("--import"),
        os("--quit"),
    ];
    let import = run_supervised(&tools.godot, &import_arguments, import_deadline)?;
    ensure_success(&command_line(&tools.godot, &import_arguments), &import)
}

/// Builds, saves, reloads and inspects every scene of the batch.
fn run_build(
    tools: &GodotTools,
    project: &Path,
    build_deadline: Duration,
) -> Result<(), ExportError> {
    let build_arguments = vec![
        os("--headless"),
        os("--path"),
        project.as_os_str().to_os_string(),
        os("--script"),
        os(BOOTSTRAP_SCRIPT),
        os("--"),
        project.join(JOB_NAME).into_os_string(),
        project.join(REPORT_NAME).into_os_string(),
    ];
    let build = run_supervised(&tools.godot, &build_arguments, build_deadline)?;
    ensure_success(&command_line(&tools.godot, &build_arguments), &build)
}

/// Reads the batch report the engine wrote.
///
/// A missing or unparsable report is almost always an extension that was never
/// loaded, so the detail names the build recipe.
fn read_batch_report(project: &Path) -> Result<ExportBatchReport, ExportError> {
    let path = project.join(REPORT_NAME);
    let hint = "the extension library may be missing or outdated; build it with `just build-godot`";
    let bytes = read_staged(&path).map_err(|error| ExportError::ReportRead {
        path: path.display().to_string(),
        detail: format!("{error}; {hint}"),
    })?;
    serde_json::from_slice(&bytes).map_err(|error| ExportError::ReportRead {
        path: path.display().to_string(),
        detail: format!("{error}; {hint}"),
    })
}

/// Verifies a batch report against the batch it answers, one result per job.
///
/// The jobs of one batch share one engine run, so the report is checked as a
/// whole first: it has to speak this contract and answer every job, in the
/// batch's order. A report that answers the wrong number of jobs cannot be
/// attributed to a map, so it is the batch's own failure; each job's report is
/// then verified on its own, and a job the engine reported as failed fails with
/// its own diagnosis while the others keep theirs.
fn verify_batch(
    project: &Path,
    batch: &ExportBatch,
    report: &ExportBatchReport,
) -> Result<Vec<Result<ExportReport, ExportError>>, ExportError> {
    if report.contract != CONTRACT_VERSION {
        return Err(ExportError::Report(format!(
            "the export report speaks contract {} but this build speaks {CONTRACT_VERSION}; \
             build the extension with `just build-godot`",
            report.contract
        )));
    }
    if report.reports.len() != batch.jobs.len() {
        return Err(ExportError::Report(format!(
            "the export report answered {} jobs but the batch holds {}",
            report.reports.len(),
            batch.jobs.len()
        )));
    }
    Ok(batch
        .jobs
        .iter()
        .zip(&report.reports)
        .map(|(job, report)| verify_report(project, job, report).map(|()| report.clone()))
        .collect())
}

/// Verifies one job's report against the job and the files it claims to have written.
fn verify_report(
    project: &Path,
    job: &ExportJob,
    report: &ExportReport,
) -> Result<(), ExportError> {
    if report.contract != CONTRACT_VERSION {
        return Err(ExportError::Report(format!(
            "the export report speaks contract {} but this build speaks {CONTRACT_VERSION}; \
             build the extension with `just build-godot`",
            report.contract
        )));
    }
    if !report.ok {
        return Err(ExportError::Report(format!(
            "the engine reported the scene export as failed: {}",
            report.errors.join("; ")
        )));
    }
    if !report.errors.is_empty() {
        return Err(ExportError::Report(format!(
            "the engine reported the scene export as successful but carried errors: {}",
            report.errors.join("; ")
        )));
    }
    if report.nodes != job.nodes.len() {
        return Err(ExportError::Report(format!(
            "the export report recorded {} nodes but the job holds {}",
            report.nodes,
            job.nodes.len()
        )));
    }
    if report.diagnostics != job.diagnostics {
        return Err(ExportError::Report(
            "the export report did not echo the job's diagnostics unchanged".to_string(),
        ));
    }
    for file in &report.files {
        verify_file(project, file)?;
    }
    Ok(())
}

/// Verifies one reported file exists with the digest the report recorded.
fn verify_file(project: &Path, file: &ExportedFile) -> Result<(), ExportError> {
    let path = resolve_inside(project, &file.path).ok_or_else(|| {
        ExportError::Report(format!(
            "the export report names the path '{}', which is not project-relative",
            file.path
        ))
    })?;
    if !is_hex_digest(&file.sha256) {
        return Err(ExportError::Report(format!(
            "the export report records '{}' without a 64-digit SHA-256 digest",
            file.path
        )));
    }
    let digest = fingerprint::sha256_file(&path).map_err(|error| {
        ExportError::Report(format!(
            "the export report names '{}' but it could not be read: {error}",
            file.path
        ))
    })?;
    if digest != file.sha256 {
        return Err(ExportError::Report(format!(
            "the export report claims '{}' has digest {} but it is {digest}",
            file.path, file.sha256
        )));
    }
    Ok(())
}

/// Returns the project directory a job's namespace is rooted at.
fn namespace_root(project: &Path, namespace: &str) -> Result<PathBuf, ExportError> {
    let relative = namespace.strip_prefix("res://").ok_or_else(|| {
        ExportError::Report(format!(
            "the job namespace '{namespace}' is not a Godot resource path"
        ))
    })?;
    resolve_inside(project, relative).ok_or_else(|| {
        ExportError::Report(format!(
            "the job namespace '{namespace}' is not project-relative"
        ))
    })
}

/// Resolves a relative path below `base`, rejecting anything that escapes it.
fn resolve_inside(base: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() {
        return None;
    }
    let candidate = Path::new(relative);
    if candidate.is_absolute() {
        return None;
    }
    let mut resolved = base.to_path_buf();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}

/// Returns whether `text` is a 64-digit lowercase hexadecimal digest.
fn is_hex_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Fails a run that exited nonzero or printed an engine diagnostic.
fn ensure_success(command: &str, run: &EngineRun) -> Result<(), ExportError> {
    if run.status != 0 || !engine_errors(&run.output).is_empty() {
        return Err(ExportError::EngineFailed {
            command: command.to_string(),
            detail: failure_detail(run),
        });
    }
    Ok(())
}

/// Returns the diagnostic a failed run is reported with.
///
/// The first engine error wins, because it is the cause; otherwise the last line
/// the run printed names where it stopped.
fn failure_detail(run: &EngineRun) -> String {
    if let Some(first) = engine_errors(&run.output).first() {
        return first.clone();
    }
    if let Some(line) = run
        .output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
    {
        return line.trim().to_string();
    }
    format!("exit status {}", run.status)
}

/// Builds an owned argument from a literal.
fn os(argument: &str) -> OsString {
    OsString::from(argument)
}

/// Renders a command for diagnostics.
fn command_line(program: &Path, arguments: &[OsString]) -> String {
    let mut text = program.display().to_string();
    for argument in arguments {
        text.push(' ');
        text.push_str(&argument.to_string_lossy());
    }
    text
}

/// Renders a file system failure with its location.
fn io_error(path: &Path, error: io::Error) -> ExportError {
    ExportError::Io {
        path: path.display().to_string(),
        source: error,
    }
}

/// Renders an asset failure with the asset's key.
fn asset_error(key: &str, error: io::Error) -> ExportError {
    ExportError::Asset {
        key: key.to_string(),
        detail: error.to_string(),
    }
}
