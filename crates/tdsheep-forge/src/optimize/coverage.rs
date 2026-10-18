//! `06-coverage`: draw a flat background texture as one color and a coverage plane.
//!
//! A backdrop that is one flat color spends four bytes per texel on a drawing
//! whose color never changes: a wall, a road, a sky band or a floor tile is one
//! value and a shape. This pass replaces such a texture with the shape alone —
//! its coverage, one byte per texel — plus the color it is drawn in, and the
//! delivered runtime multiplies the two back together. The texture a scene draws
//! is then a quarter of its size in memory, and the color is one number on the
//! node instead of a value stored once per texel.
//!
//! # What the recorded rule offers
//!
//! Only the `bg` and `mg` layers, like every other reducing pass, and only
//! artwork whose coverage is a property of the texel rather than of a moment: a
//! texture an authored timeline plays, or one whose artwork travels through a
//! color filter, is left alone, because the coverage plane records the one
//! rendering it was measured from.
//!
//! The artwork itself has to be one color in the two senses that matter. Its own
//! paths have to draw with a single solid fill — [`solid_fill`] reads the
//! asset's retained geometry and refuses a gradient, a stroke or a second
//! color — and the engine's import of it has to *be* that color wherever it is
//! visible, within [`COVERAGE_COLOR_TOLERANCE`] of an eight-bit unit. The second
//! check is what makes this pass a measurement rather than a reading of the
//! geometry: a document of one fill can still be rendered with a shadow, an
//! opacity that reveals what is behind it, or a mask.
//!
//! # What the plane is
//!
//! The plane is the coverage the engine measured for the texture — the coverage
//! of every texel, taken from the plane the barrier reported and written as a
//! grayscale PNG. The engine imports a grayscale PNG as an eight-bit mask, one
//! byte per texel, which is exactly what a coverage plane is: the delivered
//! runtime reads that value from the red channel and multiplies it by the color
//! the node carries. Nothing about the artwork is resampled, quantized or
//! approximated; what is replaced is where the color lives.
//!
//! # What decides
//!
//! A candidate the rule offers is measured like every other candidate: the engine
//! imports the plane, and the rendering it produces has to pass the recorded
//! gates against the texture it replaces. The comparison is the recorded one —
//! the global error and the magnified detail patches — with the candidate's
//! pixels reconstructed the way the runtime draws them, color times coverage. A
//! plane the engine did not store as coverage, or stored at another size, fails
//! that comparison and is refused; the plan then keeps the texture it had, with
//! nothing to restore, because the candidate was only ever a separate file.

use std::collections::BTreeMap;

use image::{GrayImage, Luma, Rgba, RgbaImage};

use super::geometry::solid_fill;
use super::measure::{CoveragePlane, ImageError, MeasuredAsset};
use super::pipeline::{AssetFacts, BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{COVERAGE_COLOR_TOLERANCE, OptimizeError, REDUCED_LAYERS};
use crate::compile::map::{MapAsset, MapAssetFormat, digest_bytes};

/// Replaces every flat background texture with its color and a coverage plane.
pub(super) fn reduce<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for index in 0..state.plan.assets.len() {
        let path = state.path_of(&state.plan.assets[index]);
        let Some(facts) = state.facts_of(&path).cloned() else {
            continue;
        };
        if !eligible(&state.plan.assets[index], &facts) {
            continue;
        }
        if let Some(candidate) = candidate(state, index, &path)? {
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        return Ok(Step::Done(Outcome::default()));
    }
    let entries: Vec<BarrierEntry> = candidates
        .iter()
        .map(|candidate| BarrierEntry::of(state, &candidate.asset))
        .collect();
    Ok(state.barrier(
        entries,
        Box::new(move |state, measured| {
            let mut outcome = Outcome::default();
            for (candidate, measurement) in candidates.into_iter().zip(measured) {
                let declared = (candidate.plane.width(), candidate.plane.height());
                if (measurement.width, measurement.height) != declared {
                    outcome.rejected += 1;
                    state.changes.push(Change::Refused {
                        asset: candidate.path_before,
                        reason: format!(
                            "the engine imported the coverage plane as {}x{} instead of {}x{}",
                            measurement.width, measurement.height, declared.0, declared.1
                        ),
                    });
                    continue;
                }
                let (error, patches) = compare(state, &candidate, &measurement)?;
                if !super::resolution::passes(&error, patches.as_ref(), &state.options.gates) {
                    outcome.rejected += 1;
                    state.changes.push(Change::CoverageRejected {
                        asset: candidate.path_before,
                        color: candidate.color,
                        error,
                        patches,
                    });
                    continue;
                }
                outcome.accepted += 1;
                outcome.changed_assets += 1;
                let previous_bytes = stored_bytes(&state.plan.assets[candidate.index]);
                let bytes = candidate
                    .asset
                    .raster
                    .as_ref()
                    .map_or(0, |plane| u64::try_from(plane.len()).unwrap_or(u64::MAX));
                let previous = state.plan.assets[candidate.index].key.clone();
                let key = candidate.asset.key.clone();
                state.replace_asset(candidate.index, candidate.asset.clone(), measurement);
                remap_definitions(state.plan, &BTreeMap::from([(previous, Some(key))]));
                let asset = state.path_of(&state.plan.assets[candidate.index]);
                state.changes.push(Change::Coverage {
                    asset,
                    color: candidate.color,
                    error,
                    patches,
                    bytes,
                    previous_bytes,
                });
            }
            Ok(outcome)
        }),
    ))
}

/// Whether one asset is one the recorded rule may reduce.
///
/// The two layers every reducing pass works in; no authored timeline and no
/// color filter, because the plane records the one rendering it was measured
/// from and a timeline shows another; and markup rather than stored pixels,
/// because the rule reads the paths the artwork was drawn from — a texture that
/// is already pixels carries no geometry that says what color it is drawn in.
fn eligible(asset: &MapAsset, facts: &AssetFacts) -> bool {
    asset.format == MapAssetFormat::Svg
        && !facts.layers.is_empty()
        && facts
            .layers
            .iter()
            .all(|layer| REDUCED_LAYERS.contains(&layer.as_str()))
        && !facts.animated
        && !facts.filtered
}

/// Renders a plan asset as the one color its paths declare, or returns nothing
/// when the asset is not one the rule offers.
fn candidate(
    state: &State<'_>,
    index: usize,
    path: &str,
) -> Result<Option<Candidate>, OptimizeError> {
    let asset = &state.plan.assets[index];
    // Only a document the compiler built from one shape's own paths has typed
    // fills to read; a bake, a tile, a coverage plane and stored pixels do not.
    let Some(geometry) = &asset.geometry else {
        return Ok(None);
    };
    let Some(color) = solid_fill(geometry) else {
        return Ok(None);
    };
    let Some(measured) = state.measurement_of(path) else {
        return Ok(None);
    };
    let pixels = state.pixels_of(measured)?;
    if !flat(&pixels, color) {
        return Ok(None);
    }
    // The plane is the coverage the engine itself reported for the texture, so
    // what is written is what the texture covers, not a second reading of it.
    let plane = mask(&state.measured_coverage(measured)?);
    let bytes = encode(&plane, &asset.key)?;
    let mut candidate = asset.clone();
    candidate.key = digest_bytes(&bytes);
    candidate.format = MapAssetFormat::Png;
    candidate.raster = Some(bytes);
    candidate.coverage_color = Some(color);
    // The delivered pixels are the coverage of the artwork, not the artwork, so
    // the plane carries no geometry: what a later pass would read is not what
    // this asset draws.
    candidate.geometry = None;
    Ok(Some(Candidate {
        index,
        path_before: path.to_string(),
        color,
        plane,
        asset: candidate,
    }))
}

/// Whether every visible texel of one texture really is the color it declares.
///
/// Coverage under a fully transparent texel is invisible, so only the pixels the
/// engine reports as visible are compared, and a texture of nothing but
/// transparent texels is not this kind of artwork at all.
fn flat(pixels: &RgbaImage, color: [f64; 4]) -> bool {
    let declared = color.map(|channel| (channel * 255.0).round());
    let mut visible = false;
    for pixel in pixels.pixels() {
        if pixel.0[3] == 0 {
            continue;
        }
        visible = true;
        let close = (0..3).all(|channel| {
            (f64::from(pixel.0[channel]) - declared[channel]).abs()
                <= f64::from(COVERAGE_COLOR_TOLERANCE)
        });
        if !close {
            return false;
        }
    }
    visible
}

/// Returns the coverage of every texel of one texture, as an eight-bit mask.
fn mask(coverage: &CoveragePlane) -> GrayImage {
    let (width, height) = coverage.dimensions();
    GrayImage::from_fn(width, height, |x, y| {
        Luma([(coverage.get(x, y) * 255.0).round().clamp(0.0, 255.0) as u8])
    })
}

/// Encodes one coverage plane as the grayscale PNG the engine imports as a mask.
///
/// The engine imports a grayscale PNG as an eight-bit mask, one byte per texel,
/// and the runtime reads that value from the red channel, which is what makes the
/// plane a quarter of the texture it replaces. A color PNG would be imported with
/// an alpha channel of its own, and the coverage would then live in that channel
/// rather than in the value the node is drawn with.
fn encode(plane: &GrayImage, path: &str) -> Result<Vec<u8>, OptimizeError> {
    let mut bytes = Vec::new();
    image::DynamicImage::ImageLuma8(plane.clone())
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|error| OptimizeError::image(path, error))?;
    Ok(bytes)
}

/// Compares one coverage candidate against the texture it would replace.
///
/// The candidate's rendering is reconstructed the way the delivered runtime
/// draws it — the declared color, its alpha multiplied by the coverage the engine
/// reported for the plane — and compared through the recorded gates, patches
/// included. A plane the engine stored as a color image carries no coverage in
/// the plane it reports, so this comparison is what refuses it.
fn compare(
    state: &State<'_>,
    candidate: &Candidate,
    measurement: &MeasuredAsset,
) -> Result<(ImageError, Option<ImageError>), OptimizeError> {
    let reference = state.reference(&candidate.path_before)?;
    let plane = state.measured_coverage(measurement)?;
    let rendered = candidate.rendered(&plane);
    let error = reference.compare(&rendered, Some(&plane))?;
    let scale = state.plan.assets[candidate.index].raster_scale;
    let zoom = match state.facts_of(&candidate.path_before) {
        Some(facts) if scale > 0.0 => facts.max_scale * state.options.max_zoom / scale,
        _ => 0.0,
    };
    let patches = reference.patches(zoom);
    let patches = match patches.is_empty() {
        true => None,
        false => Some(patches.compare(&rendered)?),
    };
    Ok((error, patches))
}

/// Returns the bytes the delivery publishes for one asset today.
fn stored_bytes(asset: &MapAsset) -> u64 {
    match &asset.raster {
        Some(raster) => u64::try_from(raster.len()).unwrap_or(u64::MAX),
        None => u64::try_from(asset.svg.len()).unwrap_or(u64::MAX),
    }
}

/// One coverage candidate waiting for the engine to measure it.
struct Candidate {
    /// The plan asset the candidate would replace.
    index: usize,
    /// The asset's path before the reduction.
    path_before: String,
    /// The single color the artwork is drawn in.
    color: [f64; 4],
    /// The coverage plane, as the engine stores one.
    plane: GrayImage,
    /// The candidate's own asset entry.
    asset: MapAsset,
}

impl Candidate {
    /// Returns the pixels the delivered runtime draws for this candidate.
    ///
    /// The color is the one the markup declares, and its alpha is multiplied by
    /// the coverage of the texel, which is what the delivered shader computes
    /// from the plane and the color the node carries.
    fn rendered(&self, coverage: &CoveragePlane) -> RgbaImage {
        let (width, height) = coverage.dimensions();
        let channels = self
            .color
            .map(|channel| (channel * 255.0).round().clamp(0.0, 255.0) as u8);
        let alpha = self.color[3];
        RgbaImage::from_fn(width, height, |x, y| {
            let value = (f64::from(coverage.get(x, y)) * alpha * 255.0).round();
            Rgba([
                channels[0],
                channels[1],
                channels[2],
                value.clamp(0.0, 255.0) as u8,
            ])
        })
    }
}
