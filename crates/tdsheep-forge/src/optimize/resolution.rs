//! `04-resolution`: lower a texture's density where the artwork can afford it.
//!
//! A background texture that a map draws at its own size, and that the camera
//! magnifies at most [`crate::recipes::maps::MAX_ZOOM`], does not need the texels
//! of one drawn larger than its own size. This pass asks the recorded density
//! rule what the artwork needs, offers that density as a candidate, and keeps it
//! only when the engine's own rendering of it still passes every recorded gate at
//! the recorded maximum zoom.
//!
//! Three recorded conditions decide whether an asset is offered a candidate at
//! all: it is drawn only in the `bg` or `mg` layer, no authored timeline and no
//! color filter reaches it, and its imported texture covers at least
//! [`super::MINIMUM_DENSITY_AREA`] pixels. The last one is not a preference but a
//! measurement: below that size a decoration's features are one or two texels
//! wide, and a density step removes parts of the artwork instead of resampling
//! them — a hairline loses a quarter of its coverage exactly as fast as its
//! texels are removed, which the comparison reports as an alpha error of tens of
//! units and the gates then reject.
//!
//! # How a factor is chosen
//!
//! The recorded rule classifies the paths a document retains: a document with
//! fewer than a hundred path commands, at most twelve paths, no strokes and no
//! gradient fills is *broad* artwork, and broad artwork needs half the texels of
//! detailed artwork at the same placement scale. The rule then returns the
//! smallest factor in [`DENSITY_FACTORS`] that covers
//! `demand * scale * max_zoom / 2` texels per source texel, where `demand` is the
//! broad or the detailed share. A factor of one is not a reduction, and the pass
//! then does nothing for that asset.
//!
//! The rule is deliberately conservative — it keeps sharp, stroked and gradient
//! artwork at full density — and it answers "how dense does this use demand"
//! rather than "how much can this use spare", which is why the gates decide
//! whether a candidate is applied. An asset that retains no geometry — a bake, a
//! tile, a coverage plane, stored pixels — is never reduced.
//!
//! # What is tried
//!
//! # What is tried
//!
//! Two recorded mechanisms decide, in the roles the recorded chains give them.
//! The rule's own factor is the pass's decision and is applied, exactly as the
//! recorded size chain applies it — and its measurement is recorded beside it, so
//! the journal states what the reduction cost as well as what it saved. The
//! factors *below* the rule's choice are the pass's own offer: a texture that
//! measures like the one it replaces at a smaller density is exactly what the
//! gates exist to find, so the pass tries them from the most aggressive recorded
//! factor up, applies the strongest one that passes, and applies the rule's
//! factor when none does. That is also why a trial the gates reject costs
//! nothing: it is deleted, and the plan keeps the density the rule asked for.
//!
//! Every trial is a separate asset file inside the measurement project, so no
//! trial rewrites the plan until it is accepted, and a rejected one has no state
//! to restore.
//!
//! # What the gates see
//!
//! Each candidate is compared against the texture currently delivered, restored
//! to the same size, and additionally re-checked on magnified detail patches.
//! The patches follow the recorded policy: they are magnified by the zoom the
//! artwork is drawn at now — `max_scale * max_zoom / raster_scale`, without the
//! factor being tried — so a trial is judged on the magnification the texture
//! already carries, and every candidate of one asset is judged the same way.
//!
//! # Compensation
//!
//! The candidate's document declares the smaller pixel size for the same view
//! box, so the engine imports fewer texels for the same artwork. The plan then
//! multiplies the asset's raster scale by the factor, and the sprite that draws
//! it takes `1 / raster_scale` as its scale, which is what makes the artwork land
//! exactly where it did before: a texture half as large is drawn twice as large.
//! A fractional factor needs no special handling, because the scale the sprite
//! carries is a real number and the view rect decides where the artwork starts.

use std::collections::BTreeMap;

use framewright::shape::{Command, DrawPath, FillStyle};

use super::measure::{self, CoveragePlane};
use super::pipeline::{AssetFacts, BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{
    DENSITY_FACTORS, MINIMUM_DENSITY, MINIMUM_DENSITY_AREA, OptimizeError, SvgHeader, rewrite_svg,
    svg_header,
};
use crate::compile::map::{AssetGeometry, MapAsset, digest};

/// Reduces the density of every eligible background texture.
pub(super) fn reduce<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut trials: Vec<Trial> = Vec::new();
    for (index, asset) in state.plan.assets.iter().enumerate() {
        let path = state.path_of(asset);
        let Some(facts) = state.facts_of(&path) else {
            continue;
        };
        if !eligible(state, &path, facts) {
            continue;
        }
        // Only a document the compiler built from one shape's own paths has typed
        // paths to classify; a bake, a tile, a coverage plane and stored pixels
        // carry no geometry and are left at the density they have.
        let Some(geometry) = &asset.geometry else {
            continue;
        };
        let Some(chosen) = density_factor(geometry, facts.max_scale, state.options.max_zoom) else {
            continue;
        };
        for factor in trials_at_most(chosen) {
            let Some(markup) = reduced_markup(&asset.svg, factor) else {
                continue;
            };
            let mut candidate = asset.clone();
            candidate.svg = markup;
            trials.push(Trial {
                index,
                factor,
                // Only the factor no recorded rule asked for is subject to the
                // gates: the rule's own factor is what the recorded size chain
                // applies, and the gates measure the ones this pass offers below
                // it.
                gated: factor < chosen - 1e-9,
                path: candidate_path(state, asset, factor),
                asset: candidate,
            });
        }
    }
    if trials.is_empty() {
        return Ok(Step::Done(Outcome::default()));
    }
    let entries: Vec<BarrierEntry> = trials
        .iter()
        .map(|trial| BarrierEntry::at(&trial.asset, trial.path.clone(), None))
        .collect();
    Ok(state.barrier(
        entries,
        Box::new(move |state, measured| {
            let mut decided: BTreeMap<usize, bool> = BTreeMap::new();
            let mut outcome = Outcome::default();
            for (trial, measurement) in trials.into_iter().zip(measured) {
                if decided.contains_key(&trial.index) {
                    // An asset whose stronger candidate passed is done: the pass
                    // takes the smallest texture that passes and stops.
                    continue;
                }
                let delivered = state.path_of(&state.plan.assets[trial.index]);
                let (error, patches) = compare(state, &delivered, &trial, &measurement)?;
                if !trial.gated || passes(&error, patches.as_ref(), &state.options.gates) {
                    decided.insert(trial.index, true);
                    outcome.accepted += 1;
                    outcome.changed_assets += 1;
                    adopt(state, &trial, measurement);
                    let asset = state.path_of(&state.plan.assets[trial.index]);
                    state.changes.push(Change::Reduced {
                        asset,
                        factor: trial.factor,
                        error,
                        patches,
                    });
                } else {
                    outcome.rejected += 1;
                    state.changes.push(Change::Rejected {
                        asset: delivered,
                        factor: trial.factor,
                        error,
                        patches,
                    });
                }
            }
            Ok(outcome)
        }),
    ))
}

/// One candidate density a pass measured.
struct Trial {
    /// The plan asset the candidate would replace.
    index: usize,
    /// The factor the texture density would be multiplied by.
    factor: f64,
    /// Whether the gates decide this candidate, or the rule already did.
    gated: bool,
    /// The resource path the candidate is staged at.
    path: String,
    /// The candidate's own asset entry.
    asset: MapAsset,
}

/// Compares one candidate against the texture currently delivered.
fn compare(
    state: &State<'_>,
    delivered: &str,
    trial: &Trial,
    measurement: &measure::MeasuredAsset,
) -> Result<(measure::ImageError, Option<measure::ImageError>), OptimizeError> {
    let reference = state.reference(delivered)?;
    let candidate = state.pixels_of(measurement)?;
    let restored = measure::restore(&candidate, reference.dimensions());
    let coverage = CoveragePlane::from_alpha(&restored);
    let error = reference.compare(&restored, Some(&coverage))?;
    // The recorded patch policy magnifies by the zoom the artwork is drawn at
    // *now*: the factor being tried is not part of it, so a trial is judged on
    // the magnification the texture already carries.
    let scale = state.plan.assets[trial.index].raster_scale;
    let zoom = match state.facts_of(delivered) {
        Some(facts) if scale > 0.0 => facts.max_scale * state.options.max_zoom / scale,
        _ => 0.0,
    };
    let patches = reference.patches(zoom);
    let patches = if patches.is_empty() {
        None
    } else {
        Some(patches.compare(&restored)?)
    };
    Ok((error, patches))
}

/// Applies one accepted candidate to the plan.
fn adopt(state: &mut State<'_>, trial: &Trial, measurement: measure::MeasuredAsset) {
    let previous = state.plan.assets[trial.index].key.clone();
    let mut asset = trial.asset.clone();
    asset.key = digest(&asset.svg);
    asset.raster_scale *= trial.factor;
    // An asset the delivery publishes as pixels carries the pixels of the markup the
    // candidate just decided on; a markup asset keeps being markup, and a vector
    // symbol is never rasterised for a size candidate.
    asset.raster = stored_pixels(state, &asset);
    let key = asset.key.clone();
    state.replace_asset(trial.index, asset, measurement);
    remap_definitions(state.plan, &BTreeMap::from([(previous, Some(key))]));
}

/// Returns the bytes one candidate's delivered form carries.
///
/// Only an asset whose delivered form is a raster stores pixels, and the size passes
/// only replace bytes that exist: a candidate that rewrote such an asset's markup
/// stores exactly the bytes the delivery would have published for it, and a candidate
/// that rewrote scalable markup stores none. A canvas the rasteriser refuses leaves the
/// candidate without stored bytes, and the delivery then reports that failure when it
/// publishes the file, exactly as it would without the size pass.
pub(super) fn stored_pixels(state: &State<'_>, asset: &MapAsset) -> Option<Vec<u8>> {
    if !asset.format.is_raster() {
        return None;
    }
    crate::export::host::rasterise_asset(state.tools(), &asset.key, &asset.svg).ok()
}

/// Whether an asset is one this pass may reduce.
///
/// Only the `bg` and `mg` layers are eligible; an asset an authored timeline or a
/// color filter reaches is left alone, because the gates measure one texture and
/// not every pose a timeline steps through it or every composite a filter builds
/// from it; and a texture smaller than [`MINIMUM_DENSITY_AREA`] is not tried at
/// all, because at that size its features are a couple of texels wide and a
/// density step removes parts of the artwork rather than resampling them.
fn eligible(state: &State<'_>, path: &str, facts: &AssetFacts) -> bool {
    if !facts.layers.is_empty()
        && facts
            .layers
            .iter()
            .all(|layer| super::REDUCED_LAYERS.contains(&layer.as_str()))
        && !facts.animated
        && !facts.filtered
    {
        return match state.measurement_of(path) {
            Some(measured) => {
                u64::from(measured.width) * u64::from(measured.height) >= MINIMUM_DENSITY_AREA
            }
            None => false,
        };
    }
    false
}

/// Whether one candidate's measurements pass every recorded gate.
///
/// The global comparison and the magnified detail patches both have to pass.
/// When a texel costs the delivered quality more than a gate allows — an average
/// error, a bad tail, one damaged block, or a coverage difference — the candidate
/// is rejected, and the plan keeps the texture it already had.
pub fn passes(
    error: &measure::ImageError,
    patches: Option<&measure::ImageError>,
    gates: &measure::Gates,
) -> bool {
    measure::acceptable(error, gates, false)
        && patches.is_none_or(|patches| measure::acceptable(patches, gates, false))
}

/// Returns the recorded density factor for one document, when it reduces.
///
/// The rule is the recorded one: classify the retained paths, demand half the
/// texels for broad artwork, and take the smallest recorded factor that covers
/// `demand * scale * max_zoom / 2`. A factor of one is not a reduction, and no
/// factor at all is returned then.
pub fn density_factor(geometry: &AssetGeometry, scale: f64, max_zoom: f64) -> Option<f64> {
    let paths = path_facts(geometry)?;
    let broad = paths.commands < 100 && paths.paths <= 12 && !paths.strokes && !paths.gradients;
    let demand = if broad { 0.5 } else { 1.0 };
    let required = demand * scale * max_zoom / 2.0;
    DENSITY_FACTORS
        .into_iter()
        .find(|factor| *factor >= required - 1e-6)
        .filter(|factor| *factor < MINIMUM_DENSITY)
}

/// What one document's own paths say about the artwork it draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PathFacts {
    /// How many paths the document draws.
    paths: usize,
    /// How many commands their outlines carry.
    commands: usize,
    /// Whether any path is stroked.
    strokes: bool,
    /// Whether any path is painted with a gradient.
    gradients: bool,
}

/// Reads the drawing facts out of one asset's retained geometry.
///
/// Only the three things the recorded rule looks at are read: the outline's
/// commands, whether the path is stroked, and whether its fill is a gradient. A
/// document that draws no path at all cannot be classified and is refused.
fn path_facts(geometry: &AssetGeometry) -> Option<PathFacts> {
    let mut facts = PathFacts::default();
    for path in &geometry.paths {
        // A path that draws nothing has no markup and is not a path the document
        // draws.
        if path.commands().is_empty() {
            continue;
        }
        facts.paths += 1;
        facts.commands += markup_commands(path);
        match path {
            DrawPath::Stroke { .. } => facts.strokes = true,
            DrawPath::Fill { style, .. } => {
                facts.gradients |= !matches!(style, FillStyle::Solid(_));
            }
        }
    }
    (facts.paths > 0).then_some(facts)
}

/// Returns how many command letters one path's outline carries in the markup.
///
/// The writer closes a contour with a `Z` wherever the pen came back to where it
/// started, so a closed path carries one more letter per closed subpath than it
/// has typed commands. The recorded rule counted those letters, so counting them
/// here is what keeps its threshold meaning the same thing.
fn markup_commands(path: &DrawPath) -> usize {
    let (commands, close) = match path {
        DrawPath::Fill { commands, .. } => (commands.as_slice(), true),
        DrawPath::Stroke {
            commands, closed, ..
        } => (commands.as_slice(), *closed),
    };
    if !close {
        return commands.len();
    }
    let mut start = None;
    let mut end = None;
    let mut closes = 0_usize;
    for command in commands {
        match *command {
            Command::MoveTo(point) => {
                if start.is_some() && start == end {
                    closes += 1;
                }
                start = Some(point);
                end = Some(point);
            }
            Command::LineTo(point) => end = Some(point),
            Command::Quadratic { to, .. } | Command::Cubic { to, .. } => end = Some(to),
        }
    }
    if start.is_some() && start == end {
        closes += 1;
    }
    commands.len() + closes
}

/// Returns one document rewritten at a reduced density.
///
/// Only the declared pixel size changes: the view box stays, so the artwork is
/// the same artwork, and the plan multiplies the asset's raster scale by the same
/// factor. Nothing is reduced when the document is not the generated form, which
/// is what keeps the pass from rewriting markup it does not understand.
pub fn reduced_markup(svg: &str, factor: f64) -> Option<String> {
    let SvgHeader {
        width,
        height,
        view,
    } = svg_header(svg)?;
    rewrite_svg(
        svg,
        view,
        (f64::from(width) * factor) as f32,
        (f64::from(height) * factor) as f32,
    )
}

/// Returns the recorded factors one asset's trials consist of, strongest first.
///
/// Every recorded factor below the rule's choice is offered, and the rule's own
/// factor closes the list: the pass takes the smallest texture that passes the
/// gates, and the density the rule asked for when none is smaller.
fn trials_at_most(chosen: f64) -> Vec<f64> {
    DENSITY_FACTORS
        .into_iter()
        .filter(|factor| *factor <= chosen + 1e-9 && *factor < MINIMUM_DENSITY)
        .collect()
}

/// Returns the resource path one candidate is staged at.
fn candidate_path(state: &State<'_>, asset: &MapAsset, factor: f64) -> String {
    format!(
        "{}/candidate-{}-{:04}.{}",
        state.asset_dir,
        asset.key,
        (factor * 10_000.0).round() as u32,
        asset.format.extension(),
    )
}
