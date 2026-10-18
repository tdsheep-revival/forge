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
//! reports a nonzero exit after converting everything else. A recipe's resources
//! are converted in two phases — the reuse gate first, then the recipe's own
//! batch — so a recipe whose conversions share an expensive boundary pays for it
//! once, while every resource still publishes and records on its own. Cleanup
//! removes only the files the ledger claims, so a hand-written file in the
//! delivery is never touched.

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
use crate::delivery::catalog::CatalogRow;
use crate::delivery::{ROOT_NAMESPACE, runtime};
use crate::manifest::{self, ResourceEntry};
use crate::recipes::{self, Converted, RecipePlan, Tools};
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
    // Every recipe resolves its external tools before anything is converted, so
    // a build that cannot run one of them fails without touching the delivery.
    let tools: Vec<Tools> = recipes
        .iter()
        .map(|recipe| recipes::plan(*recipe).preflight())
        .collect::<Result<_, _>>()?;

    let delivery_root = paths.delivery_root();
    let runtime_files: BTreeSet<String> = runtime::RUNTIME_FILES
        .iter()
        .map(|(relative, _)| (*relative).to_string())
        .collect();
    let context = BuildContext {
        paths,
        options,
        namespace: ROOT_NAMESPACE,
        compiler_identity: fingerprint::CompilerIdentity::current(),
        runtime_fingerprint: recipes::runtime_fingerprint()?,
        toolchain: fingerprint::probe_toolchain(),
    };
    prepare(&context, &delivery_root)?;

    let previous = OwnershipLedger::load(&paths.intermediate);
    // Ownership is seeded from the previous ledger and only the recipes this
    // build ran replace their own share of it: a `build maps` never prunes what
    // a `build monsters` delivered, exactly as the recorded reference keeps
    // every recipe it did not run.
    let mut ledger = OwnershipLedger {
        runtime: runtime_files,
        recipes: previous.recipes.clone(),
        ..OwnershipLedger::default()
    };
    let mut report = BuildReport::default();
    for (recipe, tools) in recipes.iter().zip(tools.iter()) {
        run_recipe(
            &context,
            recipes::plan(*recipe),
            tools,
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
        compiler_identity: context.compiler_identity.clone(),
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
    plan: &'static dyn RecipePlan,
    tools: &Tools,
    manifest: &Value,
    previous: &OwnershipLedger,
    ledger: &mut OwnershipLedger,
    report: &mut BuildReport,
) -> Result<(), BuildError> {
    let name = plan.name().to_string();
    let entries = plan.entries(manifest)?;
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
    // The reuse gate runs first, over every selected resource: a resource whose
    // record still matches is not converted at all. Everything else is converted
    // as one batch, so a recipe whose conversions share an expensive boundary —
    // the maps recipe shares one engine measurement project for the whole build —
    // pays for it once instead of once per resource.
    let mut conversions: Vec<Option<Conversion>> = (0..selected.len()).map(|_| None).collect();
    let mut prepared: Vec<Prepared> = Vec::new();
    for (index, entry) in selected.iter().enumerate() {
        if !context.options.force {
            match reusable_record(context, plan, entry) {
                Reuse::Reused { files, diagnostics } => {
                    // A resource that is reused is not failing, whatever an
                    // earlier run left behind in the failure directory.
                    clear_failure(context.paths, &name, &entry.resource_id);
                    println!("REUSED  {name}/{}", entry.resource_id);
                    conversions[index] = Some(Conversion {
                        outcome: Outcome {
                            recipe: name.clone(),
                            resource: entry.resource_id.clone(),
                            status: Status::Reused,
                            files,
                            error: None,
                        },
                        diagnostics: Some(diagnostics),
                    });
                    continue;
                }
                Reuse::Missing => {}
                Reuse::Refused(refusal) => println!(
                    "REBUILD {name}/{}: {}",
                    entry.resource_id,
                    refusal.describe()
                ),
            }
        }
        match fingerprint_resource(context, plan, entry) {
            Ok((fingerprints, consumed)) => prepared.push(Prepared {
                index,
                fingerprints,
                consumed,
            }),
            Err(message) => {
                conversions[index] =
                    Some(failed(context.paths, &name, &entry.resource_id, message));
            }
        }
    }

    let batch: Vec<ResourceEntry> = prepared
        .iter()
        .map(|prepared| selected[prepared.index].clone())
        .collect();
    for (prepared, converted) in prepared
        .into_iter()
        .zip(plan.convert_all(context, tools, &batch))
    {
        let index = prepared.index;
        let entry = &selected[index];
        conversions[index] = Some(match converted {
            Ok(converted) => match publish(context, plan, entry, prepared, converted) {
                Ok((files, diagnostics)) => Conversion {
                    outcome: Outcome {
                        recipe: name.clone(),
                        resource: entry.resource_id.clone(),
                        status: Status::Ok,
                        files: files.into_keys().collect(),
                        error: None,
                    },
                    diagnostics: Some(diagnostics),
                },
                Err(message) => failed(context.paths, &name, &entry.resource_id, message),
            },
            Err(message) => failed(context.paths, &name, &entry.resource_id, message),
        });
    }

    let mut produced: BTreeSet<String> = BTreeSet::new();
    let mut rows: Vec<CatalogRow> = Vec::with_capacity(selected.len());
    for (entry, conversion) in selected.iter().zip(conversions) {
        let conversion = conversion.unwrap_or_else(|| {
            failed(
                context.paths,
                &name,
                &entry.resource_id,
                String::from("the resource was not converted"),
            )
        });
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
    publish_catalog(context, plan, &rows, &failed)?;
    produced.insert(plan.catalog_path().to_string());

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
    plan: &'static dyn RecipePlan,
    rows: &[CatalogRow],
    failed: &BTreeSet<String>,
) -> Result<(), BuildError> {
    let path = context.paths.delivery_root().join(plan.catalog_path());
    let previous = fs::read(&path).ok();
    let keep = if context.options.only.is_empty() {
        Some(failed)
    } else {
        None
    };
    let bytes = plan.catalog(context, rows, previous.as_deref(), keep)?;
    install_bytes(&path, &bytes).map_err(|error| io_error(&path, error))?;

    let options = plan.options(context);
    let files = BTreeMap::from([(
        plan.catalog_path().to_string(),
        fingerprint::sha256_file(&path).map_err(|error| io_error(&path, error))?,
    )]);
    let artwork = fingerprint::artwork_fingerprint(&ArtworkInput {
        consumed: &BTreeMap::new(),
        options: &options,
        corpus_stage: &BTreeMap::new(),
        compiler_identity: &context.compiler_identity,
        runtime_fingerprint: &context.runtime_fingerprint,
    })?;
    let record = ConversionRecord {
        recipe: plan.name().to_string(),
        resource: CATALOG.to_string(),
        artwork_fingerprint: artwork.clone(),
        catalog_fingerprint: fingerprint::fingerprint(&files)?,
        build_fingerprint: fingerprint::build_fingerprint(&artwork, &context.toolchain)?,
        compiler_identity: context.compiler_identity.clone(),
        options: Some(options),
        files,
        diagnostics: wire::to_value(&CatalogPath {
            catalog: plan.catalog_path(),
        })?,
        toolchain: context.toolchain.clone(),
        ..ConversionRecord::default()
    };
    provenance::write_record(
        &provenance::record_path(&context.paths.records_dir(), plan.name(), CATALOG),
        &record,
    )?;
    Ok(())
}

/// One resource's conversion, with what the catalog needs from it.
struct Conversion {
    /// The recorded result.
    outcome: Outcome,
    /// The diagnostics of a resource that converted or was reused.
    diagnostics: Option<Value>,
}

/// One resource's conversion, prepared before its batch runs.
///
/// The fingerprints are computed from the source and the options alone, so a
/// whole batch can be prepared before any of it converts.
struct Prepared {
    /// The resource's position among the selected resources.
    index: usize,
    /// The fingerprints the conversion records.
    fingerprints: Fingerprints,
    /// The inputs the conversion consumed.
    consumed: BTreeMap<String, String>,
}

/// Records one resource's failure, leaving its previous delivery in place.
fn failed(paths: &BuildPaths, recipe: &str, resource: &str, message: String) -> Conversion {
    record_failure(paths, recipe, resource, &message);
    eprintln!("FAILED  {recipe}/{resource}: {message}");
    Conversion {
        outcome: Outcome {
            recipe: recipe.to_string(),
            resource: resource.to_string(),
            status: Status::Error,
            files: Vec::new(),
            error: Some(message),
        },
        diagnostics: None,
    }
}

/// Why a recorded conversion was not reused.
enum Refusal {
    /// The compiler that produced the record is not the running one.
    Compiler(Vec<&'static str>),
    /// The fingerprints the conversion would produce moved on.
    Inputs,
    /// A delivered file is missing or no longer matches its record.
    Delivery,
}

impl Refusal {
    /// Renders a message that names what an operator has to know.
    fn describe(&self) -> String {
        match self {
            Self::Compiler(parts) => {
                format!("compiler identity changed: {}", parts.join(", "))
            }
            Self::Inputs => "the conversion inputs changed".to_string(),
            Self::Delivery => "a delivered file changed".to_string(),
        }
    }
}

/// The reuse decision for one resource.
enum Reuse {
    /// The record matches and its delivery is intact.
    Reused {
        /// The delivered files the record lists.
        files: Vec<String>,
        /// The diagnostics the record held.
        diagnostics: Value,
    },
    /// There was no record to honor.
    Missing,
    /// A record existed but could not be reused.
    Refused(Refusal),
}

/// Returns the record that lets a resource be reused, with its diagnostics.
///
/// The gate reads the same fingerprints a conversion would produce, so it never
/// reuses a bundle whose inputs, compiler or delivered bytes have moved on. A
/// refusal that found a record names the part of the compiler identity that
/// differs, so an operator sees why artwork is being recompiled.
fn reusable_record(
    context: &BuildContext<'_>,
    plan: &'static dyn RecipePlan,
    entry: &ResourceEntry,
) -> Reuse {
    let source = context.paths.source_path(&entry.resource_id);
    if !source.is_file() {
        return Reuse::Missing;
    }
    let path = provenance::record_path(
        &context.paths.records_dir(),
        plan.name(),
        &entry.resource_id,
    );
    let Some(record) = provenance::load_record(&path) else {
        return Reuse::Missing;
    };
    let Ok(source_digest) = fingerprint::sha256_file(&source) else {
        return Reuse::Missing;
    };
    let consumed = BTreeMap::from([("swf".to_string(), source_digest)]);
    let Ok(fingerprints) = resource_fingerprints(context, plan, entry, &consumed) else {
        return Reuse::Missing;
    };
    let changed = record
        .compiler_identity
        .differing_parts(&context.compiler_identity);
    if !changed.is_empty() {
        return Reuse::Refused(Refusal::Compiler(changed));
    }
    if record.artwork_fingerprint != fingerprints.artwork
        || record.build_fingerprint != fingerprints.build
    {
        return Reuse::Refused(Refusal::Inputs);
    }
    if !provenance::record_is_current(&record, &context.paths.delivery_root()) {
        return Reuse::Refused(Refusal::Delivery);
    }
    let diagnostics = record.diagnostics.clone();
    Reuse::Reused {
        files: record.files.keys().cloned().collect(),
        diagnostics,
    }
}

/// Reads one resource's source and fingerprints the conversion it would run.
///
/// Nothing is converted here: the batch decides what runs, and this is the part
/// every conversion needs regardless of how its recipe batches.
fn fingerprint_resource(
    context: &BuildContext<'_>,
    plan: &'static dyn RecipePlan,
    entry: &ResourceEntry,
) -> Result<(Fingerprints, BTreeMap<String, String>), String> {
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
    let fingerprints = resource_fingerprints(context, plan, entry, &consumed)
        .map_err(|error| error.to_string())?;
    Ok((fingerprints, consumed))
}

/// Publishes one converted resource and records everything it delivered.
///
/// The delivered bundle is published before the record, so a failure leaves the
/// previous files and the previous record untouched.
fn publish(
    context: &BuildContext<'_>,
    plan: &'static dyn RecipePlan,
    entry: &ResourceEntry,
    prepared: Prepared,
    converted: Converted,
) -> Result<(BTreeMap<String, String>, Value), String> {
    let paths = context.paths;
    let delivery_root = paths.delivery_root();
    let delivered = publish::publish_delivery(
        &delivery_root,
        &paths.staging_root(),
        plan.name(),
        &entry.resource_id,
        &converted.files,
    )
    .map_err(|error| error.to_string())?;
    publish::publish_intermediate(
        &paths.intermediate,
        &paths.staging_root(),
        plan.name(),
        &entry.resource_id,
        &converted.intermediates,
    )
    .map_err(|error| error.to_string())?;

    let mut files = BTreeMap::new();
    for relative in delivered {
        let path = delivery_root.join(&relative);
        let digest = fingerprint::sha256_file(&path).map_err(|error| error.to_string())?;
        files.insert(relative, digest);
    }
    let record = ConversionRecord {
        recipe: plan.name().to_string(),
        resource: entry.resource_id.clone(),
        artwork_fingerprint: prepared.fingerprints.artwork,
        catalog_fingerprint: prepared.fingerprints.catalog,
        build_fingerprint: prepared.fingerprints.build,
        compiler_identity: context.compiler_identity.clone(),
        options: Some(prepared.fingerprints.options),
        consumed: prepared.consumed,
        files: files.clone(),
        diagnostics: converted.diagnostics.clone(),
        toolchain: context.toolchain.clone(),
        ..ConversionRecord::default()
    };
    provenance::write_record(
        &provenance::record_path(&paths.records_dir(), plan.name(), &entry.resource_id),
        &record,
    )
    .map_err(|error| error.to_string())?;
    clear_failure(paths, plan.name(), &entry.resource_id);
    println!(
        "OK      {}/{}: {} file(s)",
        plan.name(),
        entry.resource_id,
        files.len()
    );
    Ok((files, converted.diagnostics))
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
    plan: &'static dyn RecipePlan,
    entry: &ResourceEntry,
    consumed: &BTreeMap<String, String>,
) -> Result<Fingerprints, serde_json::Error> {
    let options = plan.resource_options(context, entry);
    // No recipe stages anything for the whole corpus in this build: every file
    // a conversion produces belongs to the resource that produced it.
    let corpus_stage = BTreeMap::new();
    let artwork = fingerprint::artwork_fingerprint(&ArtworkInput {
        consumed,
        options: &options,
        corpus_stage: &corpus_stage,
        compiler_identity: &context.compiler_identity,
        runtime_fingerprint: &context.runtime_fingerprint,
    })?;
    Ok(Fingerprints {
        artwork: artwork.clone(),
        catalog: fingerprint::fingerprint(&entry.projection)?,
        build: fingerprint::build_fingerprint(&artwork, &context.toolchain)?,
        options,
    })
}

/// Records one resource's failure, leaving its previous delivery in place.
fn record_failure(paths: &BuildPaths, recipe: &str, resource: &str, message: &str) {
    let payload = serde_json::json!({
        "recipe": recipe,
        "resource": resource,
        "error": message,
    });
    let path = paths
        .failures_dir()
        .join(recipe)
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
fn clear_failure(paths: &BuildPaths, recipe: &str, resource: &str) {
    let path = paths
        .failures_dir()
        .join(recipe)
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
