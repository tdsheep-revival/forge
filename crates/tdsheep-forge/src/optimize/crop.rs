//! `05-crop`: remove the transparent border of a texture.
//!
//! A generated texture covers the artwork's own view box, which for a broad
//! background is mostly empty margin: a wall panel, a road strip or a sky band
//! carries the transparent border its own placement leaves around it. Cropping
//! that border costs nothing — the removed pixels are fully transparent — and it
//! shrinks both the texture and the file the delivery publishes.
//!
//! # Why no gate is needed
//!
//! Cropping is lossless by construction. The box comes from the coverage plane
//! the engine measured, so only pixels the engine itself reports as uncovered are
//! removed, and the passes that apply a color filter never invent coverage out of
//! transparent padding: the filter shader transforms a sample only when it has
//! coverage. What a crop changes is where the texture starts, and that is
//! compensated exactly: the asset's view rect moves to the crop box and the
//! sprite draws from that rect, so the artwork stays where it was in the map's
//! own space while the texture loses its margin.
//!
//! # What is kept
//!
//! [`CROP_PADDING`] pixels of margin are kept around the covered area, so a
//! texture filter that samples a neighbor texel at the artwork's edge still
//! finds one. A crop that would keep at least [`MAXIMUM_CROP_AREA`] of the
//! texture is skipped: publishing a new file for a few percent of texture bytes
//! is not worth the delivery churn.
//!
//! # What the engine confirms
//!
//! The cropped assets are staged and measured like every other candidate, and
//! the crop is applied only when the engine imported them at exactly the
//! declared pixel size. A texture the engine delivered differently from its
//! declaration would move the artwork when the sprite compensates for a size it
//! does not have, so that candidate is refused and nothing is applied.

use std::collections::BTreeMap;

use framewright::core::geometry::Rect;

use super::measure::CoveragePlane;
use super::pipeline::{BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{CROP_PADDING, MAXIMUM_CROP_AREA, OptimizeError, rewrite_svg};
use crate::compile::map::{MapAsset, digest};
use crate::wire;

/// Returns the crop box one coverage plane yields, with the recorded padding.
///
/// The box is the covered area, padded by `padding` pixels and clamped to the
/// texture. Nothing is returned when the plane holds no coverage at all — a
/// texture that draws nothing has nothing to keep — or when the crop would keep
/// at least `retained_area` of the texture, because publishing a new file for
/// the remainder is not worth the delivery churn.
pub fn crop_box(coverage: &CoveragePlane, padding: u32, retained_area: f64) -> Option<[u32; 4]> {
    let size = coverage.dimensions();
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    let covered = coverage.bounding_box(0.0)?;
    let [x, y, width, height] = padded(covered, size, padding);
    if f64::from(width * height) >= f64::from(size.0 * size.1) * retained_area {
        return None;
    }
    Some([x, y, width, height])
}

/// Returns the view rect one asset takes once a pixel box of it is cropped.
///
/// The box is measured in the texture's own pixels, so one pixel is
/// `1 / raster_scale` of the asset's view rect; the cropped rect therefore
/// starts exactly where the artwork starts, which is what makes the sprite that
/// draws it put the artwork back where it was in the map.
pub fn cropped_view(bounds: Rect, raster_scale: f64, box_px: [u32; 4]) -> Option<Rect> {
    if raster_scale <= 0.0 {
        return None;
    }
    let [x, y, width, height] = box_px;
    let x_min = f64::from(bounds.x_min) + f64::from(x) / raster_scale;
    let y_min = f64::from(bounds.y_min) + f64::from(y) / raster_scale;
    let x_max = x_min + f64::from(width) / raster_scale;
    let y_max = y_min + f64::from(height) / raster_scale;
    Some(Rect::new(
        x_min as f32,
        y_min as f32,
        x_max as f32,
        y_max as f32,
    ))
}

/// Crops the transparent border of every texture that has one worth removing.
pub(super) fn crop<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for (index, asset) in state.plan.assets.iter().enumerate() {
        let path = state.path_of(asset);
        if state.measurement_of(&path).is_none() {
            continue;
        }
        let coverage = state.coverage_plane(&path)?;
        let Some(box_px) = crop_box(&coverage, CROP_PADDING, MAXIMUM_CROP_AREA) else {
            continue;
        };
        let Some(cropped) = cropped_asset(asset, box_px) else {
            continue;
        };
        candidates.push(Candidate {
            index,
            path_before: path,
            asset: cropped,
            box_px,
        });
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
                let [_, _, width, height] = candidate.box_px;
                if measurement.width != width || measurement.height != height {
                    outcome.rejected += 1;
                    state.changes.push(Change::Refused {
                        asset: candidate.path_before,
                        reason: format!(
                            "the engine imported the cropped texture as {}x{} instead of \
                             {width}x{height}",
                            measurement.width, measurement.height
                        ),
                    });
                    continue;
                }
                let previous = state.plan.assets[candidate.index].key.clone();
                let mut asset = candidate.asset;
                // A cropped asset the delivery publishes as pixels carries the pixels
                // of the cropped markup; a markup asset stays markup.
                if asset.format.is_raster() {
                    asset.raster = super::resolution::stored_pixels(state, &asset);
                }
                let key = asset.key.clone();
                let view = view_values(asset.bounds);
                state.replace_asset(candidate.index, asset, measurement);
                remap_definitions(state.plan, &BTreeMap::from([(previous, Some(key))]));
                outcome.changed_assets += 1;
                outcome.accepted += 1;
                let asset = state.path_of(&state.plan.assets[candidate.index]);
                state.changes.push(Change::Cropped {
                    asset,
                    box_px: candidate.box_px,
                    view,
                });
            }
            Ok(outcome)
        }),
    ))
}

/// One cropped asset waiting for the engine to confirm it.
struct Candidate {
    /// The plan asset the crop would replace.
    index: usize,
    /// The asset's path before the crop.
    path_before: String,
    /// The cropped asset.
    asset: MapAsset,
    /// The crop box in texture pixels, as `[x, y, width, height]`.
    box_px: [u32; 4],
}

/// Returns a covered box with the recorded padding, inside the texture.
///
/// The tiling pass pads its cells the same way, which is why the rule lives
/// here: what keeps a sample at the edge of a cropped texture inside it is what
/// keeps a magnified tile edge sampling its own artwork.
pub(super) fn padded(box_px: [u32; 4], size: (u32, u32), padding: u32) -> [u32; 4] {
    let [x, y, width, height] = box_px;
    let x0 = x.saturating_sub(padding);
    let y0 = y.saturating_sub(padding);
    let x1 = (x + width + padding).min(size.0);
    let y1 = (y + height + padding).min(size.1);
    [x0, y0, x1 - x0, y1 - y0]
}

/// Returns one asset cropped to a pixel box of its own texture.
///
/// The view rect is the box expressed in the plan's own space, so the sprite
/// that draws the asset keeps the artwork exactly where it was: the box's
/// origin becomes the sprite's position and the box's extent its drawn size. The
/// asset's key is rebuilt from the rewritten markup, so the crop is addressed
/// exactly like a compiled asset, and nothing is returned when the document is
/// not the generated form.
pub fn cropped_asset(asset: &MapAsset, box_px: [u32; 4]) -> Option<MapAsset> {
    let [_, _, width, height] = box_px;
    let bounds = cropped_view(asset.bounds, asset.raster_scale, box_px)?;
    let markup = rewrite_svg(
        &asset.svg,
        [bounds.x_min, bounds.y_min, bounds.width(), bounds.height()],
        width as f32,
        height as f32,
    )?;
    let mut cropped = asset.clone();
    cropped.key = digest(&markup);
    cropped.bounds = bounds;
    cropped.svg = markup;
    // A crop delivers rewritten markup, so the asset stores no pixels.
    cropped.raster = None;
    Some(cropped)
}

/// Renders one view rect the way the delivery writes it.
fn view_values(bounds: Rect) -> [f64; 4] {
    [
        wire::round6(bounds.x_min),
        wire::round6(bounds.y_min),
        wire::round6(bounds.width()),
        wire::round6(bounds.height()),
    ]
}
