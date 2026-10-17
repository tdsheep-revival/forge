//! Manifest-driven orchestration: select, convert, publish, record and reuse.
//!
//! A resource converts only when it has to. Before any work, the gate compares the
//! fingerprints a conversion would produce against the recorded ones and re-reads
//! every delivered file, so a build reuses exactly the resources whose inputs and
//! outputs are unchanged. `--force` skips the gate; `--only` merges into the
//! recorded ownership instead of replacing it, so a restricted build never prunes
//! a resource it did not consider.
//!
//! Every resource converts and publishes independently: one broken source records
//! its failure under `intermediate/failures/`, keeps the previously delivered
//! bundle, its catalog entry and its place in the ownership ledger, and the run
//! reports a nonzero exit after converting everything else. Cleanup removes only
//! the files the ledger claims, so a hand-written file in the delivery is never
//! touched.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::context::{BuildContext, BuildOptions, BuildPaths, Recipe};
use super::fingerprint::{self, ArtworkInput};
use super::provenance::{self, CATALOG, ConversionRecord, Options, RUNTIME};
use super::staging::{self, install_bytes};
use super::{BuildError, BuildReport, Outcome, Status, publish};
use crate::compile::{self, Diagnostics};
use crate::delivery::catalog::{self, CatalogRow};
use crate::delivery::{self, ROOT_NAMESPACE, runtime};
use crate::manifest::{self, ResourceEntry};
use crate::wire;

/// Schema of the ownership ledger.
///
/// The number deliberately differs from the reference implementation's schema, so
/// a ledger written by the other implementation is ignored instead of being read
/// as if it claimed the same files.
pub const OWNED_SCHEMA: u32 = 2;

/// The file the delivered tree's ownership is recorded in.
pub const OWNED_NAME: &str = "owned.json";

/// Which delivered files the converter owns.
///
/// Ownership is tracked per recipe, so a partial build of one recipe never prunes
/// the files another recipe delivered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OwnershipLedger {
    /// Schema this ledger was written with.
    pub schema: u32,
    /// The Godot resource namespace the owned files live under.
    pub namespace: String,
    /// Files the delivered runtime layer owns.
    #[serde(default)]
    pub runtime: BTreeSet<String>,
    /// Files each recipe owns, by recipe name.
    #[serde(default)]
    pub recipes: BTreeMap<String, BTreeSet<String>>,
}

impl Default for OwnershipLedger {
    /// Returns an empty ledger for the delivered namespace.
    fn default() -> Self {
        Self {
            schema: OWNED_SCHEMA,
            namespace: ROOT_NAMESPACE.to_string(),
            runtime: BTreeSet::new(),
            recipes: BTreeMap::new(),
        }
    }
}

impl OwnershipLedger {
    /// Reads the ledger, treating an absent or unusable one as empty.
    ///
    /// An empty ledger claims nothing, so a build starting from it removes nothing
    /// and adopts every file it delivers.
    pub fn load(intermediate: &Path) -> Self {
        let path = intermediate.join(OWNED_NAME);
        fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|ledger| ledger.schema == OWNED_SCHEMA)
            .unwrap_or_default()
    }

    /// Writes the ledger, creating the intermediate directory.
    pub fn write(&self, intermediate: &Path) -> io::Result<()> {
        let bytes = wire::stable_json(self).map_err(io::Error::other)?;
        install_bytes(&intermediate.join(OWNED_NAME), &bytes).map(|_| ())
    }

    /// Every delivered file the ledger claims.
    pub fn owned(&self) -> BTreeSet<String> {
        self.recipes
            .values()
            .flat_map(|files| files.iter().cloned())
            .chain(self.runtime.iter().cloned())
            .collect()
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
    let runtime_files: BTreeSet<String> = runtime::RUNTIME_FILES
        .iter()
        .map(|(relative, _)| (*relative).to_string())
        .collect();
    let context = BuildContext {
        paths,
        options,
        namespace: ROOT_NAMESPACE,
        compiler_identity: fingerprint::COMPILER_IDENTITY,
        runtime_fingerprint: runtime_fingerprint()?,
        toolchain: fingerprint::probe_toolchain(),
    };
    prepare(&context, &delivery_root)?;

    let previous = OwnershipLedger::load(&paths.intermediate);
    let mut ledger = OwnershipLedger {
        runtime: runtime_files,
        ..OwnershipLedger::default()
    };
    let mut report = BuildReport::default();
    for recipe in recipes {
        run_recipe(
            &context,
            recipe,
            &manifest,
            &previous,
            &mut ledger,
            &mut report,
        )?;
    }

    let obsolete: BTreeSet<String> = previous
        .owned()
        .difference(&ledger.owned())
        .cloned()
        .collect();
    let removed = staging::remove_owned(&delivery_root, &obsolete)
        .map_err(|error| io_error(&delivery_root, error))?;
    ledger
        .write(&paths.intermediate)
        .map_err(|error| BuildError::Io {
            path: paths.intermediate.display().to_string(),
            source: error,
        })?;
    prune_records(
        &paths.records_dir(),
        &options.kind.recipes(),
        &ledger.recipes,
    );
    report_outcomes(&report, &removed);
    Ok(report)
}

/// Fingerprints the runtime layer this build delivers.
fn runtime_fingerprint() -> Result<String, BuildError> {
    let hashes: BTreeMap<String, String> = runtime::RUNTIME_FILES
        .iter()
        .map(|(relative, bytes)| ((*relative).to_string(), fingerprint::sha256_bytes(bytes)))
        .collect();
    Ok(fingerprint::fingerprint(&hashes)?)
}

/// Creates the build's directories, installs the runtime layer and records it.
fn prepare(context: &BuildContext<'_>, delivery_root: &Path) -> Result<(), BuildError> {
    for directory in [
        context.paths.intermediate.clone(),
        context.paths.failures_dir(),
        context.paths.records_dir(),
        context.paths.staging_root(),
    ] {
        fs::create_dir_all(&directory).map_err(|error| io_error(&directory, error))?;
    }
    for (relative, bytes) in runtime::RUNTIME_FILES {
        let destination = delivery_root.join(relative);
        install_bytes(&destination, bytes).map_err(|error| io_error(&destination, error))?;
    }

    let files: BTreeMap<String, String> = runtime::RUNTIME_FILES
        .iter()
        .map(|(relative, bytes)| ((*relative).to_string(), fingerprint::sha256_bytes(bytes)))
        .collect();
    let record = ConversionRecord {
        recipe: RUNTIME.to_string(),
        resource: RUNTIME.to_string(),
        artwork_fingerprint: context.runtime_fingerprint.clone(),
        catalog_fingerprint: fingerprint::empty(),
        build_fingerprint: fingerprint::empty(),
        compiler_identity: context.compiler_identity.to_string(),
        diagnostics: wire::to_value(&FileCount {
            files: runtime::RUNTIME_FILES.len(),
        })?,
        files,
        ..ConversionRecord::default()
    };
    provenance::write_record(
        &provenance::runtime_record_path(&context.paths.records_dir()),
        &record,
    )?;
    Ok(())
}

/// Converts or reuses every selected resource of one recipe.
fn run_recipe(
    context: &BuildContext<'_>,
    recipe: Recipe,
    manifest: &Value,
    previous: &OwnershipLedger,
    ledger: &mut OwnershipLedger,
    report: &mut BuildReport,
) -> Result<(), BuildError> {
    let name = recipe.name().to_string();
    let entries = match recipe {
        Recipe::Monsters => manifest::monster_entries(manifest)?,
    };
    let (selected, unknown) = manifest::select_entries(&entries, &context.options.only);
    if !unknown.is_empty() {
        let mut unknown = unknown;
        unknown.sort();
        return Err(BuildError::Usage(format!(
            "unknown --only values for {name}: {}",
            unknown.join(", ")
        )));
    }

    let previous_owned = previous.recipes.get(&name).cloned().unwrap_or_default();
    let mut produced: BTreeSet<String> = BTreeSet::new();
    let mut rows: Vec<CatalogRow> = Vec::with_capacity(selected.len());
    for entry in &selected {
        let conversion = convert_resource(context, recipe, entry);
        if conversion.outcome.status != Status::Error {
            produced.extend(conversion.outcome.files.iter().cloned());
        }
        rows.push(CatalogRow {
            entry: entry.clone(),
            failed: conversion.outcome.status == Status::Error,
            diagnostics: conversion.diagnostics,
        });
        report.outcomes.push(conversion.outcome);
    }

    let failed: BTreeSet<String> = rows
        .iter()
        .filter(|row| row.failed)
        .map(|row| row.entry.resource_id.clone())
        .collect();
    for relative in &previous_owned {
        // A failed resource keeps every file the previous build delivered for it,
        // so one broken source never deletes a valid asset.
        if failed
            .iter()
            .any(|resource| relative.starts_with(&format!("{name}/{resource}/")))
        {
            produced.insert(relative.clone());
        }
    }
    publish_catalog(context, recipe, &rows, &failed)?;
    produced.insert(recipe.catalog_path().to_string());

    let owned = if context.options.only.is_empty() {
        produced
    } else {
        // A restricted build merges into the recorded ownership so it never
        // prunes a resource it did not consider.
        previous_owned.union(&produced).cloned().collect()
    };
    ledger.recipes.insert(name, owned);
    Ok(())
}

/// Renders, installs and records one recipe's delivered catalog.
///
/// A restricted build keeps every entry it did not consider; a full build keeps
/// only the entries of the resources whose delivered files stay in place.
fn publish_catalog(
    context: &BuildContext<'_>,
    recipe: Recipe,
    rows: &[CatalogRow],
    failed: &BTreeSet<String>,
) -> Result<(), BuildError> {
    let path = context.paths.delivery_root().join(recipe.catalog_path());
    let previous = fs::read(&path).ok();
    let keep = if context.options.only.is_empty() {
        Some(failed)
    } else {
        None
    };
    let bytes = catalog::render(context.namespace, rows, previous.as_deref(), keep)?;
    install_bytes(&path, &bytes).map_err(|error| io_error(&path, error))?;

    let options = recipe_options(context);
    let files = BTreeMap::from([(
        recipe.catalog_path().to_string(),
        fingerprint::sha256_file(&path).map_err(|error| io_error(&path, error))?,
    )]);
    let artwork = fingerprint::artwork_fingerprint(&ArtworkInput {
        consumed: &BTreeMap::new(),
        options: &options,
        corpus_stage: &BTreeMap::new(),
        compiler_identity: context.compiler_identity,
        runtime_fingerprint: &context.runtime_fingerprint,
    })?;
    let record = ConversionRecord {
        recipe: recipe.name().to_string(),
        resource: CATALOG.to_string(),
        artwork_fingerprint: artwork.clone(),
        catalog_fingerprint: fingerprint::fingerprint(&files)?,
        build_fingerprint: fingerprint::build_fingerprint(&artwork, &context.toolchain)?,
        compiler_identity: context.compiler_identity.to_string(),
        options: Some(options),
        files,
        diagnostics: wire::to_value(&CatalogPath {
            catalog: recipe.catalog_path(),
        })?,
        toolchain: context.toolchain.clone(),
        ..ConversionRecord::default()
    };
    provenance::write_record(
        &provenance::record_path(&context.paths.records_dir(), recipe.name(), CATALOG),
        &record,
    )?;
    Ok(())
}

/// One resource's conversion, with what the catalog needs from it.
struct Conversion {
    /// The recorded result.
    outcome: Outcome,
    /// The conversion diagnostics of a resource that converted or was reused.
    diagnostics: Option<Diagnostics>,
}

/// Converts, reuses or fails one resource, recording the outcome either way.
fn convert_resource(
    context: &BuildContext<'_>,
    recipe: Recipe,
    entry: &ResourceEntry,
) -> Conversion {
    let name = recipe.name();
    let resource = entry.resource_id.clone();
    if !context.options.force
        && let Some((record, diagnostics)) = reusable_record(context, recipe, entry)
    {
        // A resource that is reused is not failing, whatever an earlier run left
        // behind in the failure directory.
        clear_failure(context.paths, recipe, &resource);
        println!("REUSED  {name}/{resource}");
        return Conversion {
            outcome: Outcome {
                recipe: name.to_string(),
                resource,
                status: Status::Reused,
                files: record.files.keys().cloned().collect(),
                error: None,
            },
            diagnostics: Some(diagnostics),
        };
    }

    match attempt(context, recipe, entry) {
        Ok((files, diagnostics)) => {
            clear_failure(context.paths, recipe, &resource);
            println!("OK      {name}/{resource}: {} file(s)", files.len());
            Conversion {
                outcome: Outcome {
                    recipe: name.to_string(),
                    resource,
                    status: Status::Ok,
                    files: files.into_keys().collect(),
                    error: None,
                },
                diagnostics: Some(diagnostics),
            }
        }
        Err(message) => {
            record_failure(context.paths, recipe, &resource, &message);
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

/// Returns the record that lets a resource be reused, with its diagnostics.
///
/// The gate reads the same fingerprints a conversion would produce, so it never
/// reuses a bundle whose inputs, toolchain or delivered bytes have moved on.
fn reusable_record(
    context: &BuildContext<'_>,
    recipe: Recipe,
    entry: &ResourceEntry,
) -> Option<(ConversionRecord, Diagnostics)> {
    let source = context.paths.source_path(&entry.resource_id);
    if !source.is_file() {
        return None;
    }
    let path = provenance::record_path(
        &context.paths.records_dir(),
        recipe.name(),
        &entry.resource_id,
    );
    let record = provenance::load_record(&path)?;
    let consumed = BTreeMap::from([("swf".to_string(), fingerprint::sha256_file(&source).ok()?)]);
    let fingerprints = resource_fingerprints(context, entry, &consumed).ok()?;
    if record.artwork_fingerprint != fingerprints.artwork
        || record.build_fingerprint != fingerprints.build
    {
        return None;
    }
    if !provenance::record_is_current(&record, &context.paths.delivery_root()) {
        return None;
    }
    let diagnostics = serde_json::from_value(record.diagnostics.clone()).ok()?;
    Some((record, diagnostics))
}

/// Converts one resource and publishes everything it delivers.
///
/// The delivered bundle is published before the record, so a failure leaves the
/// previous files and the previous record untouched.
fn attempt(
    context: &BuildContext<'_>,
    recipe: Recipe,
    entry: &ResourceEntry,
) -> Result<(BTreeMap<String, String>, Diagnostics), String> {
    let paths = context.paths;
    let source = paths.source_path(&entry.resource_id);
    if !source.is_file() {
        return Err(format!(
            "Source SWF is missing: {}",
            provenance::relative_display(&source, &paths.assets)
        ));
    }
    let bytes = fs::read(&source).map_err(|error| error.to_string())?;
    let consumed = BTreeMap::from([("swf".to_string(), fingerprint::sha256_bytes(&bytes))]);
    let fingerprints =
        resource_fingerprints(context, entry, &consumed).map_err(|error| error.to_string())?;

    let file = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let overrides = context.options.overrides(&entry.resource_id);
    let mut plan = compile::monster::compile_resource(entry, &file, &bytes, &overrides)
        .map_err(|error| error.to_string())?;
    let artifacts = delivery::build_resource(&mut plan, context.options.debug_json)
        .map_err(|error| error.to_string())?;

    let delivery_root = paths.delivery_root();
    let delivered = publish::publish_delivery(
        &delivery_root,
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

    let mut files = BTreeMap::new();
    for relative in delivered {
        let path = delivery_root.join(&relative);
        let digest = fingerprint::sha256_file(&path).map_err(|error| error.to_string())?;
        files.insert(relative, digest);
    }
    let record = ConversionRecord {
        recipe: recipe.name().to_string(),
        resource: entry.resource_id.clone(),
        artwork_fingerprint: fingerprints.artwork,
        catalog_fingerprint: fingerprints.catalog,
        build_fingerprint: fingerprints.build,
        compiler_identity: context.compiler_identity.to_string(),
        options: Some(fingerprints.options),
        consumed,
        files: files.clone(),
        diagnostics: wire::to_value(&plan.diagnostics).map_err(|error| error.to_string())?,
        toolchain: context.toolchain.clone(),
        ..ConversionRecord::default()
    };
    provenance::write_record(
        &provenance::record_path(&paths.records_dir(), recipe.name(), &entry.resource_id),
        &record,
    )
    .map_err(|error| error.to_string())?;
    Ok((files, plan.diagnostics.clone()))
}

/// Everything a conversion's fingerprints are computed from.
struct Fingerprints {
    /// The normalized conversion options.
    options: Options,
    /// Fingerprint of the inputs that shape the artwork.
    artwork: String,
    /// Fingerprint of the manifest projection.
    catalog: String,
    /// Fingerprint of the artwork and the toolchain.
    build: String,
}

/// Returns the fingerprints of one resource's conversion.
///
/// Artwork and catalog stay separate so a manifest-only change refreshes the
/// catalog without recompiling the artwork.
fn resource_fingerprints(
    context: &BuildContext<'_>,
    entry: &ResourceEntry,
    consumed: &BTreeMap<String, String>,
) -> Result<Fingerprints, serde_json::Error> {
    let options = Options {
        profile: context.options.profile.name().to_string(),
        sprite_frame_rates: compile::override_names(&context.options.overrides(&entry.resource_id)),
    };
    // A monster recipe stages nothing for the whole corpus: every atlas page it
    // produces travels inside that resource's own archive.
    let corpus_stage = BTreeMap::new();
    let artwork = fingerprint::artwork_fingerprint(&ArtworkInput {
        consumed,
        options: &options,
        corpus_stage: &corpus_stage,
        compiler_identity: context.compiler_identity,
        runtime_fingerprint: &context.runtime_fingerprint,
    })?;
    Ok(Fingerprints {
        artwork: artwork.clone(),
        catalog: fingerprint::fingerprint(&entry.projection)?,
        build: fingerprint::build_fingerprint(&artwork, &context.toolchain)?,
        options,
    })
}

/// The options a recipe converts with, apart from a resource's own overrides.
fn recipe_options(context: &BuildContext<'_>) -> Options {
    Options {
        profile: context.options.profile.name().to_string(),
        sprite_frame_rates: BTreeMap::new(),
    }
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

/// Drops the records of resources a recipe no longer owns.
///
/// A record that outlived its resource would make verification demand a delivered
/// file the manifest no longer selects.
fn prune_records(records: &Path, recipes: &[Recipe], owned: &BTreeMap<String, BTreeSet<String>>) {
    for recipe in recipes {
        let Some(files) = owned.get(recipe.name()) else {
            continue;
        };
        let resources: BTreeSet<&str> = files
            .iter()
            .filter_map(|relative| relative.split('/').nth(1))
            .collect();
        let Ok(entries) = fs::read_dir(records.join(recipe.name())) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                continue;
            }
            let Some(resource) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if resource.starts_with('_') || resources.contains(resource) {
                continue;
            }
            let _ = fs::remove_file(&path);
        }
    }
}

/// The diagnostics of a record that owns a set of files.
#[derive(Serialize)]
struct FileCount {
    /// How many files the record covers.
    files: usize,
}

/// The diagnostics of a recipe's catalog record.
#[derive(Serialize)]
struct CatalogPath<'a> {
    /// Delivery-relative path of the catalog the record covers.
    catalog: &'a str,
}

/// Prints the summary a build ends with.
fn report_outcomes(report: &BuildReport, removed: &[String]) {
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
    if !removed.is_empty() {
        println!(
            "Removed {} obsolete converter-owned file(s).",
            removed.len()
        );
    }
    let failures: Vec<String> = report
        .failures()
        .map(|outcome| format!("{}/{}", outcome.recipe, outcome.resource))
        .collect();
    if !failures.is_empty() {
        eprintln!("Failures: {}", failures.join(", "));
    }
}

/// Renders a file-system failure with the path it belongs to.
fn io_error(path: &Path, error: io::Error) -> BuildError {
    BuildError::Io {
        path: path.display().to_string(),
        source: error,
    }
}
