//! Driving the size pass chain over one map plan.
//!
//! The pipeline owns the only things every pass needs and none of them should
//! create: the throwaway project the engine imports the map's textures into, the
//! pixel dumps the passes measure, and the measurements already taken. It
//! materializes assets, runs a measurement barrier when raster content changed,
//! calls the passes in their recorded order, and returns the journal of what
//! every pass decided.
//!
//! # Barriers
//!
//! A barrier stages a set of assets into the project, has the engine import
//! them, and has the engine dump each one's pixels and coverage plane. Barriers
//! are the expensive part, so there are only three, and each is skipped when
//! nothing it would measure changed:
//!
//! 1. the baseline, which measures every asset of the plan as compiled,
//! 2. the candidates, which measures the reduced-density trials of
//!    `04-resolution`,
//! 3. the final state, which measures what the passes actually delivered.
//!
//! `01-unused-prune` and `02-shared` change which assets exist, never what a
//! surviving asset contains, so their rows are accounted for from the baseline
//! measurements instead of by another engine run.
//!
//! # Facts
//!
//! Every pass needs to know where an asset is drawn. The pipeline derives that
//! from the plan when a pass changes its structure: the layer a node belongs to
//! is the id of its topmost ancestor, the greatest placement scale is the
//! largest singular value of the matrix chain from the root to the node, and a
//! node is animated or filtered when it or any ancestor carries a timeline or a
//! color filter. That is the recorded usage projection, taken from the typed
//! plan instead of from a scene manifest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use framewright::core::geometry::Matrix;
use image::RgbaImage;
use serde::{Deserialize, Serialize};

use super::measure::{
    self, CONTRACT_VERSION as MEASURE_CONTRACT, CoveragePlane, Gates, ImageError, MeasureJob,
    MeasureTarget, MeasuredAsset,
};
use super::{
    OPTIMIZATION_VERSION, OptimizeError, OptimizeOptions, PASS_CHAIN, crop, format, geometry,
    palette, resolution, shared, unused,
};
use crate::build::staging::StagingDirectory;
use crate::compile::map::{
    MapAsset, MapAssetFormat, MapOptimization, MapOptimizationPass, MapPlan, PlanDefinition,
    PlanNode,
};
use crate::delivery::map::{SYMBOLS_DIRECTORY, asset_spec};
use crate::delivery::namespace_path;
use crate::export::{GodotTools, host};

/// One pass this slice runs, at its place in the recorded chain.
type PassFn = fn(&mut State<'_>) -> Result<Outcome, OptimizeError>;

/// The implemented passes, addressed by their index in
/// [`PASS_CHAIN`](super::PASS_CHAIN).
///
/// The array is positional on purpose: a pass cannot be registered under a name
/// other than the one its position in the recorded chain gives it, so the order
/// is recorded exactly once.
const STAGES: [Option<PassFn>; PASS_CHAIN.len()] = [
    Some(baseline),
    Some(unused::prune),
    Some(shared::merge),
    Some(geometry::split),
    Some(resolution::reduce),
    Some(crop::crop),
    None,
    Some(palette::quantize),
    Some(format::encode),
    None,
];

/// Everything one pass chain measured.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OptimizeReport {
    /// Revision of the recorded pass behavior.
    pub version: u32,
    /// The gate values the candidates were accepted with.
    pub gates: Gates,
    /// The maximum zoom the gates preserve fidelity for.
    pub max_zoom: f64,
    /// One row per pass, in the recorded order.
    pub passes: Vec<PassReport>,
    /// Every asset a pass changed or rejected, in pass order.
    pub changes: Vec<Change>,
    /// Assets the plan held before the passes ran.
    pub assets_before: usize,
    /// Assets the passes delivered.
    pub assets_after: usize,
    /// Imported texture bytes before the passes ran.
    pub imported_texture_bytes_before: u64,
    /// Imported texture bytes the passes delivered.
    pub imported_texture_bytes_after: u64,
    /// RGBA texture bytes before the passes ran.
    pub estimated_image_bytes_before: u64,
    /// RGBA texture bytes the passes delivered.
    pub estimated_image_bytes_after: u64,
}

impl OptimizeReport {
    /// Returns the recorded summary of the chain.
    pub fn summary(&self) -> MapOptimization {
        MapOptimization {
            version: self.version,
            gates: self.gates,
            max_zoom: self.max_zoom,
            passes: self
                .passes
                .iter()
                .map(|pass| MapOptimizationPass {
                    pass: pass.pass.clone(),
                    changed_assets: pass.changed_assets,
                    accepted: pass.accepted,
                    rejected: pass.rejected,
                    imported_texture_bytes: pass.imported_texture_bytes,
                    estimated_image_bytes: pass.estimated_image_bytes,
                })
                .collect(),
            imported_texture_bytes_before: self.imported_texture_bytes_before,
            imported_texture_bytes_after: self.imported_texture_bytes_after,
            estimated_image_bytes_before: self.estimated_image_bytes_before,
            estimated_image_bytes_after: self.estimated_image_bytes_after,
        }
    }

    /// Renders the one-line summary of the whole chain.
    pub fn line(&self, resource: &str) -> String {
        format!(
            "{resource} optimization: assets {} -> {}; imported textures {} -> {} (-{}%); \
             image bytes {} -> {}; gates {}/{}/{}/{}/{} at zoom {}",
            self.assets_before,
            self.assets_after,
            bytes(self.imported_texture_bytes_before),
            bytes(self.imported_texture_bytes_after),
            percent(
                self.imported_texture_bytes_before,
                self.imported_texture_bytes_after
            ),
            bytes(self.estimated_image_bytes_before),
            bytes(self.estimated_image_bytes_after),
            number(self.gates.rmse),
            number(self.gates.p99),
            number(self.gates.local_rmse),
            number(self.gates.alpha_rmse),
            self.gates.alpha_max,
            number(self.max_zoom),
        )
    }
}

/// What one pass measured.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PassReport {
    /// The pass's recorded name.
    pub pass: String,
    /// How many assets the pass rewrote or removed.
    pub changed_assets: u64,
    /// How many candidates the pass accepted.
    pub accepted: u64,
    /// How many candidates the pass rejected.
    pub rejected: u64,
    /// Imported texture bytes after the pass.
    pub imported_texture_bytes: u64,
    /// RGBA texture bytes after the pass.
    pub estimated_image_bytes: u64,
}

impl PassReport {
    /// Renders the pass's one-line measurement.
    pub fn line(&self, resource: &str) -> String {
        format!(
            "{resource} {}: changed {}; accepted {}; rejected {}; imported textures {}; \
             image bytes {}",
            self.pass,
            self.changed_assets,
            self.accepted,
            self.rejected,
            bytes(self.imported_texture_bytes),
            bytes(self.estimated_image_bytes),
        )
    }
}

/// One asset a pass changed, or a candidate it rejected.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// An asset no node draws was removed.
    Pruned {
        /// The asset's delivered path.
        asset: String,
    },
    /// An asset was merged into an equal one.
    Merged {
        /// The asset's delivered path.
        asset: String,
        /// The path that survives.
        into: String,
    },
    /// An asset's texture density was reduced.
    Reduced {
        /// The asset's new delivered path.
        asset: String,
        /// The factor the texture density was multiplied by.
        factor: f64,
        /// The measurement that accepted the candidate.
        error: ImageError,
        /// The worst magnified detail patch, when patches were sampled.
        patches: Option<ImageError>,
    },
    /// A candidate did not pass every gate.
    Rejected {
        /// The asset's delivered path.
        asset: String,
        /// The factor the rejected candidate was built at.
        factor: f64,
        /// The measurement that rejected it.
        error: ImageError,
        /// The worst magnified detail patch, when patches were sampled.
        patches: Option<ImageError>,
    },
    /// An asset's transparent border was cropped.
    Cropped {
        /// The asset's new delivered path.
        asset: String,
        /// The crop box in texture pixels, as `[x, y, width, height]`.
        box_px: [u32; 4],
        /// The asset's new view rect in the plan's space.
        view: [f64; 4],
    },
    /// An asset's artwork became ordered native-geometry and texture parts.
    Geometry {
        /// The asset's delivered path before the split.
        asset: String,
        /// How many of the parts are native polygons.
        polygons: u64,
        /// How many of the parts are textures.
        details: u64,
        /// The measurement that accepted the candidate.
        error: ImageError,
        /// The worst magnified detail patch, when patches were sampled.
        patches: Option<ImageError>,
    },
    /// A geometry candidate did not pass every recorded gate.
    GeometryRejected {
        /// The asset the candidate would have replaced.
        asset: String,
        /// How many of the parts were native polygons.
        polygons: u64,
        /// How many of the parts were textures.
        details: u64,
        /// The measurement that rejected it.
        error: ImageError,
        /// The worst magnified detail patch, when patches were sampled.
        patches: Option<ImageError>,
    },
    /// An asset's color was replaced by a palette its own pixels trained.
    Palette {
        /// The asset's new delivered path.
        asset: String,
        /// How many colors the palette holds.
        colors: u16,
        /// The measurement that accepted the candidate.
        error: ImageError,
        /// The stored bytes the candidate takes.
        bytes: u64,
        /// The stored bytes the candidate replaced.
        previous_bytes: u64,
    },
    /// A raster asset the recorded palette rule did not offer, and why.
    PaletteSkipped {
        /// The asset's delivered path.
        asset: String,
        /// The recorded rule the asset failed.
        reason: String,
    },
    /// A palette candidate was refused, and the asset was left alone.
    PaletteRejected {
        /// The asset's delivered path.
        asset: String,
        /// Why it was refused.
        reason: String,
        /// The measurement that refused it, when it was measured at all.
        error: Option<ImageError>,
        /// The stored bytes the candidate would have taken, when one was built.
        bytes: Option<u64>,
        /// The stored bytes the candidate would have replaced, when one was built.
        previous_bytes: Option<u64>,
    },
    /// An asset's PNG was stored as lossless WebP.
    Formatted {
        /// The asset's new delivered path.
        asset: String,
        /// The form the asset is delivered in now.
        format: String,
        /// The measurement that accepted the candidate.
        error: ImageError,
        /// The stored bytes the candidate takes.
        bytes: u64,
        /// The stored bytes the candidate replaced.
        previous_bytes: u64,
    },
    /// A WebP candidate was refused, and the asset was left alone.
    FormatRejected {
        /// The asset's delivered path.
        asset: String,
        /// Why it was refused.
        reason: String,
        /// The measurement that refused it, when it was measured at all.
        error: Option<ImageError>,
        /// The stored bytes the candidate would have taken, when one was built.
        bytes: Option<u64>,
        /// The stored bytes the candidate would have replaced, when one was built.
        previous_bytes: Option<u64>,
    },
    /// A candidate was built but not applied, and the asset was left alone.
    Refused {
        /// The asset's delivered path.
        asset: String,
        /// Why it was refused.
        reason: String,
    },
}

/// Runs the size pass chain over one plan.
///
/// The plan is rewritten in place; everything the chain measured is returned.
/// The staging directory the chain measured in is removed on the way out.
pub fn run(
    plan: &mut MapPlan,
    tools: &GodotTools,
    namespace: &str,
    options: &OptimizeOptions,
    staging_root: &Path,
) -> Result<OptimizeReport, OptimizeError> {
    let staging = StagingDirectory::create(staging_root, &format!("optimize-{}", plan.resource))
        .map_err(|error| OptimizeError::io(staging_root, error))?;
    let project = staging.path().join("project");
    let pixels_dir = staging.path().join("pixels");
    std::fs::create_dir_all(&project).map_err(|error| OptimizeError::io(&project, error))?;
    std::fs::create_dir_all(&pixels_dir).map_err(|error| OptimizeError::io(&pixels_dir, error))?;
    let asset_dir = namespace_path(namespace, &["maps", &plan.resource, SYMBOLS_DIRECTORY])
        .map_err(|error| OptimizeError::Plan(error.to_string()))?;
    host::create_measure_project(&project)?;
    let mut state = State {
        plan,
        tools,
        options,
        project,
        pixels_dir,
        asset_dir,
        assets: BTreeMap::new(),
        passes: Vec::new(),
        changes: Vec::new(),
        barriers: 0,
        baseline_assets: 0,
    };
    state.refresh_facts();
    resolve_stored_pixels(&mut state)?;
    for (index, name) in PASS_CHAIN.iter().enumerate() {
        let Some(pass) = STAGES[index] else {
            continue;
        };
        let outcome = pass(&mut state)?;
        state.push_row(name, outcome);
    }
    Ok(state.finish())
}

/// The state one chain builds up.
pub(super) struct State<'a> {
    /// The plan being optimized.
    pub(super) plan: &'a mut MapPlan,
    /// The engine tools every barrier runs through.
    tools: &'a GodotTools,
    /// The options the chain runs with.
    pub(super) options: &'a OptimizeOptions,
    /// The throwaway project the engine imports into.
    project: PathBuf,
    /// The absolute directory pixel dumps are written to.
    pixels_dir: PathBuf,
    /// The resource path of the symbol directory.
    pub(super) asset_dir: String,
    /// What is known about each delivered asset, by its resource path.
    assets: BTreeMap<String, AssetState>,
    /// The rows measured so far.
    passes: Vec<PassReport>,
    /// Every change a pass made.
    pub(super) changes: Vec<Change>,
    /// How many barriers ran.
    barriers: u32,
    /// How many assets the plan held before the passes ran.
    baseline_assets: usize,
}

/// What one pass chain knows about one asset.
struct AssetState {
    /// Where the asset is drawn.
    facts: AssetFacts,
    /// What the engine measured for the asset, when a barrier measured it.
    measurement: Option<MeasuredAsset>,
}

/// Where one asset is drawn, and how.
#[derive(Clone, Debug, Default)]
pub(super) struct AssetFacts {
    /// The layers the asset is drawn in.
    pub(super) layers: BTreeSet<String>,
    /// The greatest placement scale the asset is drawn at.
    pub(super) max_scale: f64,
    /// Whether a node that draws it, or an ancestor of one, is animated.
    pub(super) animated: bool,
    /// Whether a node that draws it, or an ancestor of one, is filtered.
    pub(super) filtered: bool,
}

/// What one pass measured about itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Outcome {
    /// How many assets the pass rewrote or removed.
    pub(super) changed_assets: u64,
    /// How many candidates the pass accepted.
    pub(super) accepted: u64,
    /// How many candidates the pass rejected.
    pub(super) rejected: u64,
}

/// One asset a barrier materializes before measuring it.
pub(super) struct BarrierEntry {
    /// The asset to write.
    pub(super) asset: MapAsset,
    /// The resource path to write it at.
    pub(super) path: String,
}

impl BarrierEntry {
    /// Returns the entry for one plan asset at its delivered path.
    pub(super) fn of(state: &State<'_>, asset: &MapAsset) -> Self {
        Self {
            asset: asset.clone(),
            path: state.path_of(asset),
        }
    }
}

impl State<'_> {
    /// Returns the resource path one plan asset is delivered at.
    pub(super) fn path_of(&self, asset: &MapAsset) -> String {
        format!(
            "{}/{}.{}",
            self.asset_dir,
            asset.key,
            asset.format.extension()
        )
    }

    /// Returns the facts of one asset, when the plan holds it.
    pub(super) fn facts_of(&self, path: &str) -> Option<&AssetFacts> {
        self.assets.get(path).map(|state| &state.facts)
    }

    /// Returns the rasterizer the pipeline resolved, when it did.
    ///
    /// A pass that has to rasterize markup the delivery bakes uses the same tool
    /// the delivery bakes assets with, so what one pass measures and what
    /// another publishes are the same rendering.
    pub(super) fn resvg(&self) -> Option<&Path> {
        self.tools.resvg.as_deref()
    }

    /// Returns what the engine measured for one asset, when it did.
    pub(super) fn measurement_of(&self, path: &str) -> Option<&MeasuredAsset> {
        self.assets
            .get(path)
            .and_then(|state| state.measurement.as_ref())
    }

    /// Returns the imported texture size the engine reported for one asset.
    fn imported_bytes_of(&self, path: &str) -> u64 {
        self.measurement_of(path)
            .map(|measured| measured.imported_bytes)
            .unwrap_or(0)
    }

    /// Returns the coverage plane the engine measured for one asset.
    ///
    /// The crop box is read from here rather than recomputed, so a crop is a
    /// decision about the delivered texture and not about a second rendering of
    /// it.
    pub(super) fn coverage_plane(&self, path: &str) -> Result<CoveragePlane, OptimizeError> {
        let measured = self.measurement_of(path).ok_or_else(|| missing(path))?;
        let coverage = self.load_image(&measured.coverage)?;
        Ok(CoveragePlane::from_dump(&coverage))
    }

    /// Returns the engine tools every barrier and rasterisation runs through.
    pub(super) fn tools(&self) -> &GodotTools {
        self.tools
    }

    /// Prepares one reference for repeated candidate comparisons.
    pub(super) fn reference(
        &self,
        path: &str,
    ) -> Result<measure::ImageErrorReference, OptimizeError> {
        let measured = self.measurement_of(path).ok_or_else(|| missing(path))?;
        let pixels = self.load_image(&measured.pixels)?;
        let coverage = self.load_image(&measured.coverage)?;
        let plane = CoveragePlane::from_dump(&coverage);
        Ok(measure::ImageErrorReference::new(&pixels, Some(&plane))?)
    }

    /// Compares one measured candidate against the texture currently delivered.
    ///
    /// The candidate is compared as the engine imported it, at the size of the
    /// texture it replaces: a pass that changes the drawn size compensates
    /// through the plan, so nothing has to be restored and the comparison is
    /// between two textures a sprite really draws. The candidate's own coverage
    /// is what the coverage gates read, which is what makes them a measurement of
    /// the delivered alpha rather than of the plan's intent.
    pub(super) fn compare(
        &self,
        delivered: &str,
        measurement: &MeasuredAsset,
    ) -> Result<ImageError, OptimizeError> {
        let reference = self.reference(delivered)?;
        let pixels = self.pixels_of(measurement)?;
        let coverage = CoveragePlane::from_alpha(&pixels);
        Ok(reference.compare(&pixels, Some(&coverage))?)
    }

    /// Loads the pixels a barrier dumped for one asset.
    pub(super) fn pixels_of(&self, measured: &MeasuredAsset) -> Result<RgbaImage, OptimizeError> {
        self.load_image(&measured.pixels)
    }

    /// Loads one dumped image.
    fn load_image(&self, path: &Path) -> Result<RgbaImage, OptimizeError> {
        let bytes = std::fs::read(path).map_err(|error| OptimizeError::io(path, error))?;
        let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).map_err(
            |source| measure::MeasureError::Image {
                path: path.display().to_string(),
                source,
            },
        )?;
        Ok(image.into_rgba8())
    }

    /// Replaces one plan asset, carrying its facts and measurement over.
    ///
    /// A pass that rewrites an asset keeps the facts the passes derived from the
    /// plan, because the nodes that draw it did not move; the measurement of the
    /// candidate is what the barrier that accepted it measured, under the path
    /// the asset is delivered at now.
    pub(super) fn replace_asset(
        &mut self,
        index: usize,
        asset: MapAsset,
        mut measurement: MeasuredAsset,
    ) {
        let previous = self.path_of(&self.plan.assets[index]);
        let path = self.path_of(&asset);
        let facts = self
            .assets
            .remove(&previous)
            .map(|state| state.facts)
            .unwrap_or_default();
        measurement.path = path.clone();
        self.plan.assets[index] = asset;
        self.assets.insert(
            path,
            AssetState {
                facts,
                measurement: Some(measurement),
            },
        );
    }

    /// Drops the assets the plan no longer holds.
    pub(super) fn retain_plan_assets(&mut self) {
        let live: BTreeSet<String> = self
            .plan
            .assets
            .iter()
            .map(|asset| self.path_of(asset))
            .collect();
        self.assets.retain(|path, _| live.contains(path));
    }

    /// Recomputes where every asset of the plan is drawn.
    ///
    /// An asset the plan holds gains an entry here, which is what makes the
    /// projection complete before any pass reads it; a measurement an earlier
    /// barrier took survives the recomputation, because only the facts change.
    pub(super) fn refresh_facts(&mut self) {
        let mut fresh: BTreeMap<String, AssetFacts> = BTreeMap::new();
        let mut chain: Vec<Option<(String, Matrix, bool, bool)>> =
            vec![None; self.plan.nodes.len()];
        for (index, node) in self.plan.nodes.iter().enumerate() {
            let inherited = node.parent.and_then(|parent| chain[parent].clone());
            let (layer, matrix, animated, filtered) = match inherited {
                Some((layer, matrix, animated, filtered)) => {
                    (layer, matrix.multiply(node.matrix), animated, filtered)
                }
                None => (node.id.clone(), node.matrix, false, false),
            };
            let animated = animated || node.timeline.is_some() || node.frame_variant.is_some();
            let filtered = filtered || node.color_filter.is_some();
            chain[index] = Some((layer.clone(), matrix, animated, filtered));
            for drawn in node.drawn_assets() {
                let Some(asset) = self.plan.assets.get(drawn) else {
                    continue;
                };
                let path = self.path_of(asset);
                let facts = fresh.entry(path).or_default();
                facts.layers.insert(layer.clone());
                facts.max_scale = facts.max_scale.max(maximum_scale(&matrix));
                facts.animated |= animated;
                facts.filtered |= filtered;
            }
        }
        for (path, facts) in fresh {
            match self.assets.get_mut(&path) {
                Some(state) => state.facts = facts,
                None => {
                    self.assets.insert(
                        path,
                        AssetState {
                            facts,
                            measurement: None,
                        },
                    );
                }
            }
        }
    }

    /// Materializes one set of assets into the measurement project.
    pub(super) fn materialize(&mut self, entries: &[BarrierEntry]) -> Result<(), OptimizeError> {
        for entry in entries {
            let spec = asset_spec(&entry.asset, &entry.path);
            host::materialize_asset(self.tools, &self.project, &spec)?;
        }
        Ok(())
    }

    /// Measures one set of assets that is already materialized.
    pub(super) fn barrier(
        &mut self,
        entries: &[BarrierEntry],
    ) -> Result<Vec<MeasuredAsset>, OptimizeError> {
        self.barriers += 1;
        let targets: Vec<MeasureTarget> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| MeasureTarget {
                path: entry.path.clone(),
                pixels: self
                    .pixels_dir
                    .join(format!("{:03}-{index:03}-pixels.png", self.barriers)),
                coverage: self
                    .pixels_dir
                    .join(format!("{:03}-{index:03}-coverage.png", self.barriers)),
            })
            .collect();
        let job = MeasureJob {
            contract: MEASURE_CONTRACT,
            project_dir: self.project.clone(),
            targets,
        };
        Ok(host::measure(self.tools, &self.project, &job)?.assets)
    }

    /// Materializes and measures one set of assets in one barrier.
    pub(super) fn measure(
        &mut self,
        entries: &[BarrierEntry],
    ) -> Result<Vec<MeasuredAsset>, OptimizeError> {
        self.materialize(entries)?;
        self.barrier(entries)
    }

    /// Registers what a barrier measured for one asset path.
    pub(super) fn store(&mut self, measured: MeasuredAsset) {
        match self.assets.get_mut(&measured.path) {
            Some(state) => state.measurement = Some(measured),
            None => {
                let path = measured.path.clone();
                self.assets.insert(
                    path,
                    AssetState {
                        facts: AssetFacts::default(),
                        measurement: Some(measured),
                    },
                );
            }
        }
    }

    /// Returns the bytes one asset was staged as.
    ///
    /// The baseline staged every asset into the measurement project, so these
    /// are the very bytes the delivery publishes: the markup of a scalable
    /// asset, and the raster of a baked one.
    pub(super) fn staged_bytes(&self, resource_path: &str) -> Result<Vec<u8>, OptimizeError> {
        let relative = resource_path.strip_prefix("res://").ok_or_else(|| {
            OptimizeError::Plan(format!("'{resource_path}' is not a Godot resource path"))
        })?;
        let path = self.project.join(relative);
        std::fs::read(&path).map_err(|error| OptimizeError::io(&path, error))
    }

    /// Returns the imported texture bytes of every asset the plan holds.
    pub(super) fn imported_texture_bytes(&self) -> u64 {
        self.plan
            .assets
            .iter()
            .map(|asset| self.imported_bytes_of(&self.path_of(asset)))
            .sum()
    }

    /// Returns the RGBA texture bytes of every asset the plan holds.
    pub(super) fn estimated_image_bytes(&self) -> u64 {
        self.plan
            .assets
            .iter()
            .map(|asset| {
                self.measurement_of(&self.path_of(asset))
                    .map(|measured| u64::from(measured.width) * u64::from(measured.height) * 4)
                    .unwrap_or(0)
            })
            .sum()
    }

    /// Records one pass's measurement row.
    fn push_row(&mut self, name: &str, outcome: Outcome) {
        let row = PassReport {
            pass: name.to_string(),
            changed_assets: outcome.changed_assets,
            accepted: outcome.accepted,
            rejected: outcome.rejected,
            imported_texture_bytes: self.imported_texture_bytes(),
            estimated_image_bytes: self.estimated_image_bytes(),
        };
        self.passes.push(row);
    }

    /// Returns the finished journal and completes the plan's diagnostics.
    fn finish(mut self) -> OptimizeReport {
        let before = self.passes.first().cloned();
        let after = self.passes.last().cloned();
        let assets_before = self.baseline_assets;
        self.refresh_diagnostics();
        let report = OptimizeReport {
            version: OPTIMIZATION_VERSION,
            gates: self.options.gates,
            max_zoom: self.options.max_zoom,
            passes: std::mem::take(&mut self.passes),
            changes: std::mem::take(&mut self.changes),
            assets_before,
            assets_after: self.plan.assets.len(),
            imported_texture_bytes_before: before
                .as_ref()
                .map_or(0, |row| row.imported_texture_bytes),
            imported_texture_bytes_after: after
                .as_ref()
                .map_or(0, |row| row.imported_texture_bytes),
            estimated_image_bytes_before: before
                .as_ref()
                .map_or(0, |row| row.estimated_image_bytes),
            estimated_image_bytes_after: after.as_ref().map_or(0, |row| row.estimated_image_bytes),
        };
        self.plan.diagnostics.optimization = Some(report.summary());
        report
    }

    /// Rewrites the plan diagnostics the passes invalidated.
    ///
    /// The compiler measured the plan it built; the passes change which assets
    /// that plan holds and how large their textures are, so the counts, the
    /// markup total and the texture estimate are recomputed from what the engine
    /// measured. The rasterizer's byte total stays the delivery's own
    /// measurement, because only the delivery knows how large the rasterized
    /// files became.
    fn refresh_diagnostics(&mut self) {
        let svg_count = self
            .plan
            .assets
            .iter()
            .filter(|asset| asset.format == MapAssetFormat::Svg)
            .count();
        let svg_bytes: u64 = self
            .plan
            .assets
            .iter()
            .filter(|asset| asset.format == MapAssetFormat::Svg)
            .map(|asset| asset.svg.len() as u64)
            .sum();
        let texture_bytes = self.estimated_image_bytes();
        self.plan.diagnostics.unique_asset_count = self.plan.assets.len() as u32;
        self.plan.diagnostics.unique_svg_count = svg_count as u32;
        self.plan.diagnostics.unique_png_count = (self.plan.assets.len() - svg_count) as u32;
        self.plan.diagnostics.svg_bytes = svg_bytes;
        self.plan.diagnostics.estimated_texture_bytes_rgba8 = texture_bytes;
        // A split node draws more leaves than it did when it was compiled, and
        // the leaves are what the scene spends draw calls and textures on.
        self.plan.diagnostics.scene_sprite_count = self
            .plan
            .nodes
            .iter()
            .map(PlanNode::drawing_leaves)
            .sum::<usize>() as u32;
    }
}

/// Stores the bytes the delivery publishes for every raster asset.
///
/// The compiler leaves a baked effect's markup to the delivery, which rasterises it
/// when it publishes the file; the plan therefore describes an asset the delivery
/// will publish as pixels without carrying those pixels. The passes only replace
/// bytes that exist — a vector symbol stays vector — so the chain resolves them once,
/// before it measures anything: from here on every raster asset carries exactly the
/// bytes its delivery publishes, the baseline measures those bytes, and a pass that
/// replaces one compares against them. A plan whose assets are all markup resolves
/// nothing.
fn resolve_stored_pixels(state: &mut State<'_>) -> Result<(), OptimizeError> {
    for index in 0..state.plan.assets.len() {
        let asset = &state.plan.assets[index];
        if !asset.format.is_raster() || asset.raster.is_some() {
            continue;
        }
        let bytes = host::rasterise_asset(state.tools(), &asset.key, &asset.svg)?;
        state.plan.assets[index].raster = Some(bytes);
    }
    Ok(())
}

/// Measures every asset of the plan as it was compiled.
fn baseline(state: &mut State<'_>) -> Result<Outcome, OptimizeError> {
    let entries: Vec<BarrierEntry> = state
        .plan
        .assets
        .iter()
        .map(|asset| BarrierEntry::of(state, asset))
        .collect();
    state.baseline_assets = entries.len();
    for measured in state.measure(&entries)? {
        state.store(measured);
    }
    Ok(Outcome::default())
}

/// Returns the failure one missing measurement is reported with.
pub(super) fn missing(path: &str) -> OptimizeError {
    OptimizeError::Plan(format!("no engine measurement for the asset at {path}"))
}

/// Returns the greatest scale one matrix applies in any direction.
///
/// The value is the matrix' largest singular value: the scale it applies to a
/// circle, so a rotation reports the scale it rotates, a skew reports the
/// direction it stretches, and a mirrored placement reports its absolute scale.
pub(super) fn maximum_scale(matrix: &Matrix) -> f64 {
    let a = f64::from(matrix.a);
    let b = f64::from(matrix.b);
    let c = f64::from(matrix.c);
    let d = f64::from(matrix.d);
    let x = a * a + b * b;
    let y = c * c + d * d;
    let z = a * c + b * d;
    (0.0_f64.max((x + y + ((x - y).powi(2) + 4.0 * z * z).sqrt()) / 2.0)).sqrt()
}

/// Rewrites the readable definitions that pointed at a replaced asset.
///
/// A definition names the asset that draws one source shape. A pass that merges
/// an asset away, or rewrites one into a new content-addressed key, has to keep
/// that name true, so the readable manifest never points at artwork the delivery
/// does not hold.
pub(super) fn remap_definitions(plan: &mut MapPlan, mapping: &BTreeMap<String, Option<String>>) {
    if mapping.is_empty() {
        return;
    }
    for definition in plan.definitions.values_mut() {
        if let PlanDefinition::Shape { asset } = definition
            && let Some(key) = asset
            && let Some(replacement) = mapping.get(key)
        {
            *asset = replacement.clone();
        }
    }
}

/// Renders a byte count in mebibytes.
fn bytes(value: u64) -> String {
    format!("{:.2} MiB", value as f64 / (1024.0 * 1024.0))
}

/// Renders how much smaller one byte count became, as a percentage.
fn percent(before: u64, after: u64) -> String {
    if before == 0 {
        return String::from("0.0");
    }
    format!(
        "{:.1}",
        (before.saturating_sub(after)) as f64 / before as f64 * 100.0
    )
}

/// Renders one measured value.
fn number(value: f64) -> String {
    format!("{value}")
}
