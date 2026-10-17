//! `04-gpu-compression`: import an eligible texture as VRAM-compressed block data.
//!
//! A delivered map texture is imported losslessly, so the engine holds it in the
//! format its source file codes — four bytes per texel for a picture and one for
//! a mask. A GPU samples the block formats natively, and one of them codes the
//! same texture in a fraction of that memory: the texture is decoded by the
//! hardware while it is drawn, so nothing is decompressed at load time. This pass
//! asks the engine to import each eligible texture that way, measures what the
//! import cost in quality and in memory, and keeps the setting only when it is
//! worth having.
//!
//! # What the recorded rule offers
//!
//! Only the `bg` and `mg` layers, like every other reducing pass; no authored
//! timeline and no color filter, because both describe artwork whose texels are
//! not the one rendering this pass measures; and at least
//! [`MINIMUM_COMPRESSION_AREA`] texels, because a block format codes a fixed
//! number of texels per block and a smaller texture holds too few of them.
//!
//! The texture also has to be one the delivery already publishes, which is what
//! the engine's own measurement of it proves: a stored raster, or the raster the
//! engine makes of a scalable symbol — a symbol is imported as the texture a
//! scene draws, so its import is exactly what a trial may replace. A coverage
//! plane is not a candidate: its pixels are one byte per texel already, which no
//! block format improves on.
//!
//! # What a trial is
//!
//! The candidate is the very same pixels, staged under a candidate path with an
//! import sidecar that asks the engine for [`COMPRESSION_MODE`]. The barrier
//! writes that sidecar before its import pass, so the *engine* imports the
//! candidate — the pixels that are measured are the ones the engine decoded from
//! the compressed texture, not a simulation of the codec.
//!
//! # What decides
//!
//! The decoded texture is compared against the texture the delivery publishes,
//! through the recorded gates *with the compression-only coverage limit*: a block
//! format approximates color, and `alpha_max` is exactly the bound on the
//! coverage it may lose. Three size conditions decide with it:
//!
//! - the GPU footprint has to fall below [`MAXIMUM_GPU_SHARE`] of what the
//!   lossless import occupied — the memory the pass exists to save,
//! - the imported artifact may grow to at most [`MAXIMUM_PACKAGE_GROWTH`] of the
//!   lossless one — a compressed texture whose delivered file is already tiny can
//!   cost more block data than it saved, and above the limit the delivery would
//!   be paying twice for the same artwork,
//! - the texture's own delivered bytes may not grow, which they never do, because
//!   the pass never rewrites the source file — it changes how it is imported.
//!
//! # What is delivered
//!
//! Accepting a trial records the setting on the plan asset, and the delivery
//! seeds the export's import the same way and publishes the sidecar *the engine
//! wrote* beside the texture. Nothing is authored here: the `.import` a
//! downstream project reads is the engine's own output for the delivered source.
//! Rejecting a trial leaves the plan exactly as it was, because the candidate was
//! only ever a separate staged file; nothing was published and there is no
//! setting to restore.

use super::measure::{ImageError, ImportSettings, MeasuredAsset};
use super::pipeline::{AssetFacts, BarrierEntry, Change, Outcome, State, Step};
use super::{
    COMPRESSION_MODE, MAXIMUM_GPU_SHARE, MAXIMUM_PACKAGE_GROWTH, MINIMUM_COMPRESSION_AREA,
    OptimizeError, REDUCED_LAYERS,
};
use crate::compile::map::MapAsset;

/// Trials every eligible texture against the engine's compressed import.
pub(super) fn compress<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut trials: Vec<Trial> = Vec::new();
    for (index, asset) in state.plan.assets.iter().enumerate() {
        let path = state.path_of(asset);
        let Some(facts) = state.facts_of(&path).cloned() else {
            continue;
        };
        if !eligible(asset, &facts, state, &path) {
            continue;
        }
        let Some(measured) = state.measurement_of(&path) else {
            continue;
        };
        let area = u64::from(measured.width) * u64::from(measured.height);
        if area < MINIMUM_COMPRESSION_AREA {
            continue;
        }
        trials.push(Trial {
            index,
            path_before: path,
            candidate: candidate_path(state, asset),
            previous_imported_bytes: measured.imported_bytes,
            previous_gpu_bytes: measured.gpu_bytes,
            source_bytes: stored_bytes(asset),
        });
    }
    if trials.is_empty() {
        return Ok(Step::Done(Outcome::default()));
    }
    // The candidate is the identical pixels under their own path, so nothing the
    // trial measures can disturb the texture the plan already delivers: the
    // delivered asset keeps its own import, and only an accepted setting is
    // recorded on the plan.
    let entries: Vec<BarrierEntry> = trials
        .iter()
        .map(|trial| {
            let asset = &state.plan.assets[trial.index];
            BarrierEntry::at(
                asset,
                trial.candidate.clone(),
                Some(ImportSettings {
                    compress_mode: COMPRESSION_MODE,
                }),
            )
        })
        .collect();
    Ok(state.barrier(
        entries,
        Box::new(move |state, measured| {
            let mut outcome = Outcome::default();
            for (trial, measurement) in trials.into_iter().zip(measured) {
                let path = state.path_of(&state.plan.assets[trial.index]);
                // The trial's `previous_*` numbers are the *delivered* texture's
                // own, and the delivered path is the only identity that ties them
                // to it: a measurement registered under another path would make
                // the size gates read another asset's numbers. They are re-read
                // here rather than trusted, so a plan whose measurement moved
                // between a trial's proposal and its decision fails loudly
                // instead of deciding on a mismatched pair.
                let delivered = state
                    .measurement_of(&path)
                    .ok_or_else(|| super::pipeline::missing(&path))?;
                if (delivered.imported_bytes, delivered.gpu_bytes)
                    != (trial.previous_imported_bytes, trial.previous_gpu_bytes)
                {
                    return Err(OptimizeError::Plan(format!(
                        "the measurement of {path} ({} imported, {} GPU bytes) is not the one \
                         the trial was proposed against ({} imported, {} GPU bytes)",
                        delivered.imported_bytes,
                        delivered.gpu_bytes,
                        trial.previous_imported_bytes,
                        trial.previous_gpu_bytes,
                    )));
                }
                let trial_measurement = TrialMeasurement {
                    error: None,
                    patches: None,
                    previous_imported_bytes: trial.previous_imported_bytes,
                    imported_bytes: measurement.imported_bytes,
                    previous_gpu_bytes: trial.previous_gpu_bytes,
                    gpu_bytes: measurement.gpu_bytes,
                    previous_source_bytes: trial.source_bytes,
                    source_bytes: stored_bytes(&state.plan.assets[trial.index]),
                };
                // A block-compressed import is padded to a multiple of four
                // pixels, so the candidate can be larger than the texture it
                // replaces. The padding is transparent and outside the artwork,
                // so it is cropped away before the comparison; a candidate
                // *smaller* than the delivered texture lost pixels and is
                // refused instead.
                let declared = state
                    .measurement_of(&path)
                    .map(|measured| (measured.width, measured.height));
                let cropped = declared.is_some_and(|declared| {
                    measurement.width < declared.0 || measurement.height < declared.1
                });
                if declared.is_none() || cropped {
                    outcome.rejected += 1;
                    state.changes.push(Change::CompressionRejected {
                        asset: path,
                        mode: COMPRESSION_MODE,
                        reason: String::from("dimensions"),
                        error: None,
                        patches: None,
                        gpu_bytes: trial_measurement.gpu_bytes,
                        previous_gpu_bytes: trial_measurement.previous_gpu_bytes,
                        imported_bytes: trial_measurement.imported_bytes,
                        previous_imported_bytes: trial_measurement.previous_imported_bytes,
                    });
                    continue;
                }
                let (error, patches) = compare(state, &trial, &measurement)?;
                let trial_measurement = TrialMeasurement {
                    error: Some(error),
                    patches,
                    ..trial_measurement
                };
                match refusal(&trial_measurement, &state.options.gates) {
                    Some(reason) => {
                        outcome.rejected += 1;
                        state.changes.push(Change::CompressionRejected {
                            asset: path,
                            mode: COMPRESSION_MODE,
                            reason: reason.to_string(),
                            error: Some(error),
                            patches,
                            gpu_bytes: trial_measurement.gpu_bytes,
                            previous_gpu_bytes: trial_measurement.previous_gpu_bytes,
                            imported_bytes: trial_measurement.imported_bytes,
                            previous_imported_bytes: trial_measurement.previous_imported_bytes,
                        });
                    }
                    None => {
                        outcome.accepted += 1;
                        outcome.changed_assets += 1;
                        state.plan.assets[trial.index].compression = Some(ImportSettings {
                            compress_mode: COMPRESSION_MODE,
                        });
                        state.changes.push(Change::Compressed {
                            asset: path.clone(),
                            mode: COMPRESSION_MODE,
                            error,
                            patches,
                            gpu_bytes: trial_measurement.gpu_bytes,
                            previous_gpu_bytes: trial_measurement.previous_gpu_bytes,
                            imported_bytes: trial_measurement.imported_bytes,
                            previous_imported_bytes: trial_measurement.previous_imported_bytes,
                        });
                        // The delivered texture is imported compressed from here
                        // on, so what later passes measure about it is the
                        // compressed import. The pixels are the engine's own
                        // decode of it, which is what a later pass compares
                        // against.
                        let mut measurement = measurement;
                        measurement.path = path;
                        state.store(measurement);
                    }
                }
            }
            Ok(outcome)
        }),
    ))
}

/// Whether one asset is one the recorded rule may compress.
///
/// The two layers every reducing pass works in; no authored timeline and no
/// color filter, because both describe artwork whose texels are not the one
/// rendering this pass measures; no coverage plane, because its pixels are
/// coverage already and no block format improves on one byte per texel; and the
/// engine's own measurement of it, which is what proves the delivery holds a
/// texture the engine imported. A scalable symbol is imported as the raster the
/// engine rasterised from its markup, which is the texture a scene draws, so a
/// symbol is a candidate exactly like a stored raster is.
fn eligible(asset: &MapAsset, facts: &AssetFacts, state: &State<'_>, path: &str) -> bool {
    asset.coverage_color.is_none()
        && !facts.layers.is_empty()
        && facts
            .layers
            .iter()
            .all(|layer| REDUCED_LAYERS.contains(&layer.as_str()))
        && !facts.animated
        && !facts.filtered
        && state.measurement_of(path).is_some()
}

/// Compares one trial against the texture the delivery publishes.
fn compare(
    state: &State<'_>,
    trial: &Trial,
    measurement: &MeasuredAsset,
) -> Result<(ImageError, Option<ImageError>), OptimizeError> {
    let reference = state.reference(&trial.path_before)?;
    let candidate = cropped(state.pixels_of(measurement)?, reference.dimensions());
    let error = reference.compare(&candidate, None)?;
    let zoom = match state.facts_of(&trial.path_before) {
        Some(facts) if state.plan.assets[trial.index].raster_scale > 0.0 => {
            facts.max_scale * state.options.max_zoom / state.plan.assets[trial.index].raster_scale
        }
        _ => 0.0,
    };
    let patches = reference.patches(zoom);
    let patches = if patches.is_empty() {
        None
    } else {
        Some(patches.compare(&candidate)?)
    };
    Ok((error, patches))
}

/// Crops a padded candidate back to the texture it replaces.
///
/// Godot pads a block-compressed import to a multiple of four pixels; the
/// padding is transparent and outside the artwork, so the comparison has to be
/// between the pixels both images share.
fn cropped(pixels: image::RgbaImage, size: (u32, u32)) -> image::RgbaImage {
    if pixels.dimensions() == size {
        return pixels;
    }
    image::imageops::crop_imm(&pixels, 0, 0, size.0, size.1).to_image()
}

/// What one trial measured, in the numbers the recorded gates read.
///
/// Two of them describe the same texture at two different moments, and two
/// describe it in two different units, which is why they are separate gates
/// rather than ratios of one another:
///
/// - `*_imported_bytes` is the size of the *artifact the importer wrote* — the
///   `.ctex` file the delivered package pays for — and it is the package gate,
/// - `*_gpu_bytes` is the size of the *image the engine holds*, which is what the
///   GPU costs: four bytes per texel for a lossless picture, one for a mask, and
///   the block data for a compressed import. It is the footprint gate,
/// - `source_bytes`/`previous_source_bytes` is the *delivered texture file* the
///   delivery publishes.
///
/// The three are unrelated magnitudes, and the recorded policy gates each of
/// them independently. A near-flat texture is exactly where they diverge: its
/// lossless artifact can be a few hundred bytes while the image the engine holds
/// is several megabytes, so an artifact of 566 bytes with a GPU footprint of
/// 8.5 MB is one texture, not two.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrialMeasurement {
    /// The engine's decode of the compressed texture against the delivered one,
    /// absent when the candidate could not be compared at all.
    pub error: Option<ImageError>,
    /// The worst magnified detail patch, when patches were sampled.
    pub patches: Option<ImageError>,
    /// The imported artifact bytes the compressed import takes.
    pub imported_bytes: u64,
    /// The imported artifact bytes the lossless import took.
    pub previous_imported_bytes: u64,
    /// The GPU bytes the compressed import costs.
    pub gpu_bytes: u64,
    /// The GPU bytes the lossless import cost.
    pub previous_gpu_bytes: u64,
    /// The stored texture bytes the delivery publishes for the asset.
    pub source_bytes: u64,
    /// The stored texture bytes the delivery published before the trial.
    pub previous_source_bytes: u64,
}

/// The recorded gate one trial failed, or nothing when it is accepted.
///
/// The gates are the recorded ones, checked in a fixed order so the reason a
/// candidate was refused is the first one it fails — a reader of the journal
/// learns which quality requirement decided, not merely that one did. A trial
/// that could not be compared at all — the engine imported the candidate at
/// another size — is refused as `dimensions` rather than by a comparison that
/// would not be between the same pixels. The comparison folds the magnified
/// detail patches into the global measurement the way every gate is applied: a
/// field passes only when the worst measurement of it passes, and `alpha_max` is
/// read only here, because a lossy codec is the only candidate that can lose
/// coverage.
///
/// The three size conditions follow the comparison: an import that costs more
/// memory than it saved, one whose imported artifact grew past
/// [`MAXIMUM_PACKAGE_GROWTH`], and one whose delivered source grew, are all
/// refused however good they look.
pub fn refusal(trial: &TrialMeasurement, gates: &super::measure::Gates) -> Option<&'static str> {
    let Some(error) = trial.error else {
        return Some("dimensions");
    };
    let measured = match trial.patches {
        Some(patches) => error.worst(patches),
        None => error,
    };
    if measured.rmse > gates.rmse {
        return Some("rmse");
    }
    if measured.p99 > gates.p99 {
        return Some("p99");
    }
    if measured.local_rmse > gates.local_rmse {
        return Some("local_rmse");
    }
    if measured.alpha_rmse > gates.alpha_rmse {
        return Some("alpha_rmse");
    }
    if measured.alpha_max > gates.alpha_max {
        return Some("alpha_max");
    }
    if trial.imported_bytes as f64 > trial.previous_imported_bytes as f64 * MAXIMUM_PACKAGE_GROWTH {
        return Some("package_growth");
    }
    if (trial.gpu_bytes as f64) >= trial.previous_gpu_bytes as f64 * MAXIMUM_GPU_SHARE {
        return Some("gpu_footprint");
    }
    if trial.source_bytes > trial.previous_source_bytes {
        return Some("source_growth");
    }
    None
}

/// The bytes the delivery publishes for one asset's own texture.
fn stored_bytes(asset: &MapAsset) -> u64 {
    match &asset.raster {
        Some(raster) => u64::try_from(raster.len()).unwrap_or(u64::MAX),
        None => u64::try_from(asset.svg.len()).unwrap_or(u64::MAX),
    }
}

/// One compression trial the pass staged, before it was measured.
struct Trial {
    /// Index of the plan asset the trial belongs to.
    index: usize,
    /// The asset's delivered path.
    path_before: String,
    /// The resource path the compressed candidate is staged at.
    candidate: String,
    /// The imported artifact bytes the lossless import took.
    previous_imported_bytes: u64,
    /// The GPU bytes the lossless import cost.
    previous_gpu_bytes: u64,
    /// The stored bytes the delivery publishes for the asset.
    source_bytes: u64,
}

/// Returns the resource path one compressed candidate is staged at.
///
/// The candidate is the same pixels under a path of their own, so the texture the
/// plan delivers keeps its own import while the trial is measured. The path is
/// derived from the asset's key alone, so the candidates of one build are staged
/// in a fixed order.
fn candidate_path(state: &State<'_>, asset: &MapAsset) -> String {
    format!(
        "{}/candidate-{}-gpu.{}",
        state.asset_dir,
        asset.key,
        asset.format.extension(),
    )
}
