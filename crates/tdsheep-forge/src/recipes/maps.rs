//! Maps: compiled display lists delivered as Godot scene packages.
//!
//! One map resource becomes a scene the engine built, the vector symbols it
//! draws and a readable manifest. The scene is the only thing the engine can
//! write, so the compiler produces a typed plan first and the engine is left
//! with construction, packing, saving and inspection; everything else — the
//! symbols, the readable manifest, the catalog — is written from the plan.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::Value;

use super::{Converted, RecipePlan, Tools, file_name};
use crate::build::BuildError;
use crate::build::context::{BuildContext, Profile, Recipe};
use crate::build::provenance::{self, Options};
use crate::compile::map::MapPlan;
use crate::delivery::catalog::CatalogRow;
use crate::delivery::{DeliveredFile, DeliveryError, map};
use crate::export::GodotTools;
use crate::manifest::{self, ManifestError, ResourceEntry};
use crate::{compile, export, optimize, wire};

/// Maximum intended camera zoom the size passes preserve fidelity for.
pub const MAX_ZOOM: f64 = 3.0;
/// Readable name of the size pass chain's journal.
pub const OPTIMIZATION_JOURNAL: &str = "optimization.json";

/// The map pipeline.
pub struct Maps;

/// Returns the optimization options one map build runs with.
///
/// The profile selects the tile region budget, and the budget is part of the
/// recorded options, so a `size` build really spends more draw calls for fewer
/// texels and the two profiles never reuse each other's conversions. The
/// fingerprint options and the chain a build runs therefore come from this one
/// function.
fn optimization(profile: Profile) -> optimize::OptimizeOptions {
    let tile_limit = match profile {
        Profile::Rendering => optimize::TILE_LIMIT,
        Profile::Size => optimize::TILE_LIMIT_SIZE,
    };
    optimize::OptimizeOptions::new(MAX_ZOOM).with_tile_limit(tile_limit)
}

impl RecipePlan for Maps {
    fn name(&self) -> &'static str {
        Recipe::Maps.name()
    }

    fn catalog_path(&self) -> &'static str {
        Recipe::Maps.catalog_path()
    }

    fn entries(&self, manifest: &Value) -> Result<Vec<ResourceEntry>, ManifestError> {
        manifest::map_entries(manifest)
    }

    fn preflight(&self) -> Result<Tools, BuildError> {
        // The engine has to be there before anything is converted, so a build
        // never publishes half of the corpus and then discovers it cannot make
        // a scene.
        Ok(Tools {
            godot: Some(export::preflight()?),
        })
    }

    fn options(&self, context: &BuildContext<'_>) -> Options {
        // The size pass chain and the refinement chain are part of the
        // conversion, so their revisions, their gates and the rules of every pass
        // they run are recorded with the options: a build that changes one of them
        // recompiles the artwork instead of reusing a delivery made under other
        // rules.
        let optimization = optimization(context.options.profile);
        Options::new(context.options.profile.name(), BTreeMap::new())
            .with(
                "raster_scale",
                wire::number(compile::map::BAKED_RASTER_SCALE),
            )
            .with("scene_format", Value::from("scn"))
            .with("max_zoom", wire::number(MAX_ZOOM))
            .with("tile_limit", Value::from(optimization.tile_limit))
            .with("optimization", optimization.options_json())
    }

    fn resource_options(&self, context: &BuildContext<'_>, _entry: &ResourceEntry) -> Options {
        // A map converts with the build's options alone: it has no nested-clip
        // rate overrides.
        self.options(context)
    }

    fn convert(
        &self,
        context: &BuildContext<'_>,
        tools: &Tools,
        entry: &ResourceEntry,
    ) -> Result<Converted, String> {
        self.convert_all(context, tools, std::slice::from_ref(entry))
            .pop()
            .unwrap_or_else(|| Err(String::from("the map conversion produced no result")))
    }

    /// Converts every map that needs converting, sharing one measurement project.
    ///
    /// A map's size passes are decided by what the engine measured, and every
    /// pass that needs a measurement would otherwise run the engine for its own
    /// map alone. Compiling every map first and running the chain over the whole
    /// corpus makes each barrier one engine run instead of one per map, so the
    /// number of engine runs no longer grows with the number of maps. What each
    /// map delivers is unchanged: its passes see the same order, the same
    /// measurements and the same gates.
    fn convert_all(
        &self,
        context: &BuildContext<'_>,
        tools: &Tools,
        entries: &[ResourceEntry],
    ) -> Vec<Result<Converted, String>> {
        let mut results: Vec<Option<Result<Converted, String>>> =
            (0..entries.len()).map(|_| None).collect();
        let godot = match tools.godot() {
            Ok(godot) => godot,
            Err(error) => {
                let message = error.to_string();
                return entries.iter().map(|_| Err(message.clone())).collect();
            }
        };
        // Compile every map before anything is measured: the corpus' plans are
        // what the barriers run over, and a source that cannot be compiled fails
        // on its own without holding the rest back.
        let mut plans: Vec<(usize, MapPlan)> = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            match compile(context, entry) {
                Ok(plan) => plans.push((index, plan)),
                Err(message) => results[index] = Some(Err(message)),
            }
        }
        if !plans.is_empty() {
            share_duplicate_assets(&mut plans);
            let optimization = optimization(context.options.profile);
            let mut compiled: Vec<&mut MapPlan> = plans.iter_mut().map(|(_, plan)| plan).collect();
            let reports = optimize::pipeline::run_batch(
                &mut compiled,
                godot,
                context.namespace,
                &optimization,
                &context.paths.staging_root(),
            );
            match reports {
                Ok(reports) => {
                    for ((index, mut plan), report) in plans.into_iter().zip(reports) {
                        results[index] = Some(match report {
                            Ok(report) => {
                                deliver(context, godot, &entries[index], &mut plan, &report)
                            }
                            Err(error) => Err(error.to_string()),
                        });
                    }
                }
                // A staging area that cannot be created is nobody's map in
                // particular: it fails every map the build was about to convert.
                Err(error) => {
                    let message = error.to_string();
                    for (index, _) in plans {
                        results[index] = Some(Err(message.clone()));
                    }
                }
            }
        }
        results
            .into_iter()
            .map(|result| result.unwrap_or_else(|| Err(String::from("the map was not converted"))))
            .collect()
    }

    fn catalog(
        &self,
        context: &BuildContext<'_>,
        rows: &[CatalogRow],
        previous: Option<&[u8]>,
        keep: Option<&BTreeSet<String>>,
    ) -> Result<Vec<u8>, DeliveryError> {
        map::render_catalog(context.namespace, rows, previous, keep)
    }
}

/// Marks artwork that more than one map delivers with the same bytes.
///
/// Map artwork repeats across a corpus: the same bake, tile or symbol is drawn
/// by several maps. Publishing a copy of it per map stores the same bytes many
/// times, so an asset whose bytes another map already delivers is marked shared
/// and the delivery publishes it once under `maps/shared/`, while every map that
/// draws it lists that path as its own dependency.
///
/// The marking is a pure function of the compiled plans and their order, so a
/// rebuild marks the same assets.
fn share_duplicate_assets(plans: &mut [(usize, MapPlan)]) {
    let mut first: std::collections::BTreeMap<(String, &'static str), usize> =
        std::collections::BTreeMap::new();
    for (position, (_, plan)) in plans.iter_mut().enumerate() {
        for asset in &mut plan.assets {
            let identity = (asset.key.clone(), asset.format.extension());
            match first.get(&identity) {
                Some(owner) if *owner != position => {
                    asset.shared = true;
                }
                Some(_) => {}
                None => {
                    first.insert(identity, position);
                }
            }
        }
    }
    // The first owner only learns that it shares when a later map marks it, so
    // the marking pass above has to be followed by one that adopts the same
    // identity wherever it appears.
    let shared: std::collections::BTreeSet<(String, &'static str)> = plans
        .iter()
        .flat_map(|(_, plan)| plan.assets.iter())
        .filter(|asset| asset.shared)
        .map(|asset| (asset.key.clone(), asset.format.extension()))
        .collect();
    for (_, plan) in plans.iter_mut() {
        for asset in &mut plan.assets {
            if shared.contains(&(asset.key.clone(), asset.format.extension())) {
                asset.shared = true;
            }
        }
    }
}

/// Compiles one map's source into the plan the size passes run over.
fn compile(context: &BuildContext<'_>, entry: &ResourceEntry) -> Result<MapPlan, String> {
    let paths = context.paths;
    let source = paths.source_path(&entry.resource_id);
    if !source.is_file() {
        return Err(format!(
            "Source SWF is missing: {}",
            provenance::relative_display(&source, &paths.assets)
        ));
    }
    let bytes = fs::read(&source).map_err(|error| error.to_string())?;
    let document =
        framewright::source::Document::load(&bytes).map_err(|error| error.to_string())?;
    let file = file_name(&source);
    compile::map::compile_map(&document, &entry.resource_id, &entry.keys, &file, &bytes)
        .map_err(|error| error.to_string())
}

/// Builds the scene one optimized plan describes and collects what it delivers.
///
/// The size passes ran before this, because they decide what the scene draws: a
/// pruned asset has no node, a shared one is drawn by more of them, and a
/// reduced or cropped texture is drawn at the scale and position its own view
/// rect now describes.
fn deliver(
    context: &BuildContext<'_>,
    tools: &GodotTools,
    entry: &ResourceEntry,
    plan: &mut MapPlan,
    report: &optimize::pipeline::OptimizeReport,
) -> Result<Converted, String> {
    for row in &report.passes {
        println!("        {}", row.line(&entry.resource_id));
    }
    println!("        {}", report.line(&entry.resource_id));
    let artifacts = map::convert_scene(
        tools,
        plan,
        context.namespace,
        &context.paths.staging_root(),
    )
    .map_err(|error| error.to_string())?;
    let diagnostics = wire::to_value(&plan.diagnostics).map_err(|error| error.to_string())?;
    let mut intermediates = artifacts.intermediates;
    intermediates.push(DeliveredFile {
        relative: OPTIMIZATION_JOURNAL.to_string(),
        bytes: wire::stable_json(report).map_err(|error| error.to_string())?,
    });
    Ok(Converted {
        files: artifacts.files,
        intermediates,
        diagnostics,
    })
}
