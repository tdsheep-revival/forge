//! The manifest-driven build: select, convert, publish and report.
//!
//! Every resource converts independently and publishes through staging, so one
//! broken source neither stops the build nor damages the delivery: its failure is
//! recorded under `intermediate/failures/`, the previously delivered bundle and
//! its catalog entry stay exactly as they were, and the run reports a nonzero
//! exit after converting everything else.

pub mod context;
pub mod publish;
pub mod staging;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::{fs, io};

pub use context::{BuildKind, BuildOptions, BuildPaths, Profile, Recipe};
use staging::install_bytes;

use crate::compile::{self, Diagnostics};
use crate::delivery::catalog::{self, CatalogRow};
use crate::delivery::{self, ROOT_NAMESPACE, runtime};
use crate::manifest::{self, ManifestError, ResourceEntry};
use crate::wire;

/// Why a build could not run at all.
///
/// A single resource's failure is not a build error: it is recorded and
/// reported, and the build continues.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The manifest could not be read or interpreted.
    #[error("{0}")]
    Manifest(#[from] ManifestError),
    /// The command line asked for something the manifest cannot satisfy.
    #[error("{0}")]
    Usage(String),
    /// A delivered artifact could not be assembled.
    #[error("{0}")]
    Delivery(#[from] delivery::DeliveryError),
    /// A location the build needs could not be prepared.
    #[error("could not access {path}: {source}")]
    Io {
        /// The location that failed.
        path: String,
        /// What the file system reported.
        #[source]
        source: io::Error,
    },
}

impl BuildError {
    /// The process exit code this failure deserves.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Manifest(_) | Self::Usage(_) => 2,
            Self::Delivery(_) | Self::Io { .. } => 1,
        }
    }
}

/// How one resource ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The resource converted and published.
    Ok,
    /// The resource failed; the previous delivery stands.
    Error,
}

impl Status {
    /// Returns the recorded status name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
}

/// The result of one resource conversion attempt.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// Recipe the resource belongs to.
    pub recipe: String,
    /// Resource that was converted.
    pub resource: String,
    /// How it ended.
    pub status: Status,
    /// Delivered paths, relative to the delivery root.
    pub files: Vec<String>,
    /// What went wrong, for a failed resource.
    pub error: Option<String>,
}

/// What one build produced.
#[derive(Clone, Debug, Default)]
pub struct BuildReport {
    /// One outcome per selected resource, in selection order.
    pub outcomes: Vec<Outcome>,
}

impl BuildReport {
    /// Every failed outcome.
    pub fn failures(&self) -> impl Iterator<Item = &Outcome> {
        self.outcomes
            .iter()
            .filter(|outcome| outcome.status == Status::Error)
    }

    /// How many outcomes each status holds, ordered by status name.
    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for outcome in &self.outcomes {
            *counts.entry(outcome.status.name()).or_insert(0) += 1;
        }
        counts
    }

    /// The process exit code this report deserves.
    pub fn exit_code(&self) -> i32 {
        if self.outcomes.is_empty() {
            return 0;
        }
        i32::from(self.failures().next().is_some())
    }
}

/// Runs the requested recipes and publishes one delivered `framewright/` tree.
pub fn run(paths: &BuildPaths, options: &BuildOptions) -> Result<BuildReport, BuildError> {
    let manifest = manifest::load_manifest(&paths.manifest)?;
    let recipes = options.kind.recipes();
    for recipe in &recipes {
        if !recipe.profiles().contains(&options.profile) {
            return Err(BuildError::Usage(format!(
                "profile '{}' is not implemented for: {}",
                options.profile.name(),
                recipe.name()
            )));
        }
    }

    let delivery_root = paths.delivery_root();
    prepare(paths, &delivery_root)?;
    let mut report = BuildReport::default();
    for recipe in recipes {
        report.outcomes.extend(run_recipe(
            paths,
            options,
            recipe,
            &manifest,
            &delivery_root,
        )?);
    }
    report_outcomes(&report);
    Ok(report)
}

/// Creates the delivery locations and installs the runtime layer.
fn prepare(paths: &BuildPaths, delivery_root: &Path) -> Result<(), BuildError> {
    for directory in [paths.intermediate.clone(), paths.failures_dir()] {
        fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
    }
    for (relative, bytes) in runtime::RUNTIME_FILES {
        let destination = delivery_root.join(relative);
        install_bytes(&destination, bytes).map_err(|error| io_error(&destination, error))?;
    }
    Ok(())
}

/// Converts every selected resource of one recipe and refreshes its catalog.
fn run_recipe(
    paths: &BuildPaths,
    options: &BuildOptions,
    recipe: Recipe,
    manifest: &serde_json::Value,
    delivery_root: &Path,
) -> Result<Vec<Outcome>, BuildError> {
    let entries = match recipe {
        Recipe::Monsters => manifest::monster_entries(manifest)?,
    };
    let (selected, unknown) = manifest::select_entries(&entries, &options.only);
    if !unknown.is_empty() {
        let mut unknown = unknown;
        unknown.sort();
        return Err(BuildError::Usage(format!(
            "unknown --only values for {}: {}",
            recipe.name(),
            unknown.join(", ")
        )));
    }

    let mut rows: Vec<CatalogRow> = Vec::with_capacity(selected.len());
    let mut outcomes: Vec<Outcome> = Vec::with_capacity(selected.len());
    for entry in &selected {
        let conversion = convert_resource(paths, options, recipe, entry);
        rows.push(CatalogRow {
            entry: entry.clone(),
            failed: conversion.outcome.status == Status::Error,
            diagnostics: conversion.diagnostics,
        });
        outcomes.push(conversion.outcome);
    }

    let catalog_path = delivery_root.join(recipe.catalog_path());
    let previous = fs::read(&catalog_path).ok();
    let failed: BTreeSet<String> = rows
        .iter()
        .filter(|row| row.failed)
        .map(|row| row.entry.resource_id.clone())
        .collect();
    // A restricted build keeps every entry it did not consider; a full build
    // keeps only the entries of the resources that failed, because those are the
    // ones whose previously delivered files stay in place.
    let keep = if options.only.is_empty() {
        Some(&failed)
    } else {
        None
    };
    let bytes = catalog::render(ROOT_NAMESPACE, &rows, previous.as_deref(), keep)?;
    install_bytes(&catalog_path, &bytes).map_err(|error| io_error(&catalog_path, error))?;
    Ok(outcomes)
}

/// One resource's conversion, with what the catalog needs from it.
struct Conversion {
    /// The recorded result.
    outcome: Outcome,
    /// The conversion diagnostics of a resource that converted.
    diagnostics: Option<Diagnostics>,
}

/// Converts and publishes one resource, recording a failure instead of failing.
fn convert_resource(
    paths: &BuildPaths,
    options: &BuildOptions,
    recipe: Recipe,
    entry: &ResourceEntry,
) -> Conversion {
    let name = recipe.name();
    let resource = entry.resource_id.clone();
    match attempt(paths, options, recipe, entry) {
        Ok((files, diagnostics)) => {
            clear_failure(paths, recipe, &resource);
            println!("OK      {name}/{resource}: {} file(s)", files.len());
            Conversion {
                outcome: Outcome {
                    recipe: name.to_string(),
                    resource,
                    status: Status::Ok,
                    files,
                    error: None,
                },
                diagnostics: Some(diagnostics),
            }
        }
        Err(message) => {
            record_failure(paths, recipe, &resource, &message);
            eprintln!("FAILED  {name}/{resource}: {message}");
            Conversion {
                outcome: Outcome {
                    recipe: name.to_string(),
                    resource,
                    status: Status::Error,
                    files: Vec::new(),
                    error: Some(message),
                },
                diagnostics: None,
            }
        }
    }
}

/// Converts one resource and publishes everything it delivers.
fn attempt(
    paths: &BuildPaths,
    options: &BuildOptions,
    recipe: Recipe,
    entry: &ResourceEntry,
) -> Result<(Vec<String>, Diagnostics), String> {
    let source = paths.source_path(&entry.resource_id);
    if !source.is_file() {
        return Err(format!(
            "Source SWF is missing: {}",
            relative_display(&source, &paths.assets)
        ));
    }
    let bytes = fs::read(&source).map_err(|error| error.to_string())?;
    let file = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let overrides = options.overrides(&entry.resource_id);
    let mut plan = compile::monster::compile_resource(entry, &file, &bytes, &overrides)
        .map_err(|error| error.to_string())?;
    let artifacts = delivery::build_resource(&mut plan, options.debug_json)
        .map_err(|error| error.to_string())?;

    let files = publish::publish_delivery(
        &paths.delivery_root(),
        &paths.staging_root(),
        recipe.name(),
        &entry.resource_id,
        std::slice::from_ref(&artifacts.animation),
    )
    .map_err(|error| error.to_string())?;
    publish::publish_intermediate(
        &paths.intermediate,
        &paths.staging_root(),
        recipe.name(),
        &entry.resource_id,
        &artifacts.intermediates,
    )
    .map_err(|error| error.to_string())?;
    Ok((files, plan.diagnostics.clone()))
}

/// Records one resource's failure, leaving its previous delivery in place.
fn record_failure(paths: &BuildPaths, recipe: Recipe, resource: &str, message: &str) {
    let payload = serde_json::json!({
        "recipe": recipe.name(),
        "resource": resource,
        "error": message,
    });
    let path = paths
        .failures_dir()
        .join(recipe.name())
        .join(format!("{resource}.json"));
    match wire::stable_json(&payload) {
        Ok(bytes) => {
            if let Err(error) = install_bytes(&path, &bytes) {
                eprintln!("could not record the failure of {resource}: {error}");
            }
        }
        Err(error) => eprintln!("could not encode the failure of {resource}: {error}"),
    }
}

/// Drops the failure record a resource no longer deserves.
fn clear_failure(paths: &BuildPaths, recipe: Recipe, resource: &str) {
    let path = paths
        .failures_dir()
        .join(recipe.name())
        .join(format!("{resource}.json"));
    let _ = fs::remove_file(path);
}

/// Prints the summary a build ends with.
fn report_outcomes(report: &BuildReport) {
    let counts = report.counts();
    let summary = if counts.is_empty() {
        "nothing selected".to_string()
    } else {
        counts
            .iter()
            .map(|(status, count)| format!("{count} {status}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!(
        "Build complete: {} resource(s); {summary}.",
        report.outcomes.len()
    );
    let failures: Vec<String> = report
        .failures()
        .map(|outcome| format!("{}/{}", outcome.recipe, outcome.resource))
        .collect();
    if !failures.is_empty() {
        eprintln!("Failures: {}", failures.join(", "));
    }
}

/// Prefers a stable relative path in diagnostics.
fn relative_display(path: &Path, root: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let display = resolved.strip_prefix(&root).unwrap_or(&resolved);
    display.to_string_lossy().replace('\\', "/")
}

/// Renders a file-system failure with the path it belongs to.
fn io_error(path: &Path, error: io::Error) -> BuildError {
    BuildError::Io {
        path: path.display().to_string(),
        source: error,
    }
}
