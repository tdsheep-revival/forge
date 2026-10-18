//! `08-format`: store a raster texture as lossless WebP when that is smaller.
//!
//! A PNG stores its pixels with a filter and a deflate stream; WebP's lossless
//! mode stores the same pixels with a predictor transform and a different
//! entropy coder. On the artwork a map delivers — flat fills, a few edges and
//! large transparent margins — the second container is often a fraction of the
//! size, and the engine imports both as a texture. It is not always smaller:
//! dense or noisy artwork compresses better as a PNG, which is exactly what the
//! recorded size gate is for.
//!
//! # What the pass replaces
//!
//! Only a PNG the delivery already holds, and only when the WebP is smaller. The
//! candidate is the *same pixels* in the other container, so nothing about the
//! artwork changes: the asset stays addressed by the digest of what it delivers —
//! now the WebP bytes — and the sprite that draws it keeps its scale and view
//! rect.
//!
//! An asset whose delivered form is markup is never a candidate: a vector symbol
//! stays vector, because a raster of one is a larger delivery for the same
//! artwork, and a compiler bake keeps being rasterised by the delivery rather than
//! by a size pass. The size a candidate is measured against is therefore the
//! asset's own stored bytes, which are exactly the file the delivery publishes for
//! it.
//!
//! # What the gates see
//!
//! The recorded rule is a size rule with a re-check: a WebP replaces its PNG only
//! when it is below [`MAXIMUM_FORMAT_SIZE`] of it, and the decoded pixels are
//! re-checked with the recorded gates. The pixels are decoded by the engine: the
//! candidate is staged and measured like every other candidate, and it is applied
//! only when the engine's own import of it stays inside the gates — the coverage
//! limit included, which is the one that exists for a compressed candidate. A
//! lossless codec reproduces its pixels exactly, so the gates are what verifies
//! that instead of assuming it, and a candidate the engine imports at another size
//! is refused: the asset then keeps its PNG.

use std::collections::BTreeMap;
use std::io::Cursor;

use image::RgbaImage;

use super::measure::MeasuredAsset;
use super::pipeline::{BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{MAXIMUM_FORMAT_SIZE, OptimizeError};
use crate::compile::map::{MapAsset, MapAssetFormat, digest_bytes};

/// Stores every eligible PNG as a lossless WebP when it is smaller.
pub(super) fn encode<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut refusals: Vec<(String, String, u64, u64)> = Vec::new();
    for index in 0..state.plan.assets.len() {
        match offer(state, index)? {
            Offer::Candidate(candidate) => candidates.push(*candidate),
            Offer::Skip => {}
            Offer::Refused {
                reason,
                bytes,
                previous_bytes,
            } => refusals.push((
                state.path_of(&state.plan.assets[index]),
                reason,
                bytes,
                previous_bytes,
            )),
        }
    }
    let mut outcome = Outcome {
        rejected: refusals.len() as u64,
        ..Outcome::default()
    };
    for (asset, reason, bytes, previous_bytes) in refusals {
        state.changes.push(Change::FormatRejected {
            asset,
            reason,
            error: None,
            bytes: Some(bytes),
            previous_bytes: Some(previous_bytes),
        });
    }
    if candidates.is_empty() {
        return Ok(Step::Done(outcome));
    }
    let entries: Vec<BarrierEntry> = candidates
        .iter()
        .map(|candidate| BarrierEntry::at(&candidate.asset, candidate.path.clone(), None))
        .collect();
    Ok(state.barrier(
        entries,
        Box::new(move |state, measured| {
            for (candidate, measurement) in candidates.into_iter().zip(measured) {
                let delivered = state.path_of(&state.plan.assets[candidate.index]);
                // A WebP replaces an encoding, not a placement: a candidate the engine
                // imported at another size would move the artwork, so it is refused.
                if (measurement.width, measurement.height) != candidate.size {
                    outcome.rejected += 1;
                    state.changes.push(Change::FormatRejected {
                        asset: delivered,
                        reason: format!(
                            "the engine imported the WebP as {}x{} instead of {}x{}",
                            measurement.width,
                            measurement.height,
                            candidate.size.0,
                            candidate.size.1
                        ),
                        error: None,
                        bytes: Some(candidate.bytes),
                        previous_bytes: Some(candidate.previous_bytes),
                    });
                    continue;
                }
                let error = state.compare(&delivered, &measurement)?;
                if super::measure::acceptable(&error, &state.options.gates, true) {
                    outcome.accepted += 1;
                    outcome.changed_assets += 1;
                    adopt(state, &candidate, measurement);
                    let asset = state.path_of(&state.plan.assets[candidate.index]);
                    state.changes.push(Change::Formatted {
                        asset,
                        format: MapAssetFormat::Webp.extension().to_string(),
                        error,
                        bytes: candidate.bytes,
                        previous_bytes: candidate.previous_bytes,
                    });
                } else {
                    outcome.rejected += 1;
                    state.changes.push(Change::FormatRejected {
                        asset: delivered,
                        reason: String::from(
                            "the engine's import of the WebP is outside the gates",
                        ),
                        error: Some(error),
                        bytes: Some(candidate.bytes),
                        previous_bytes: Some(candidate.previous_bytes),
                    });
                }
            }
            Ok(outcome)
        }),
    ))
}

/// One lossless WebP waiting for the engine to measure it.
struct Candidate {
    /// The plan asset the candidate would replace.
    index: usize,
    /// The resource path the candidate is staged at.
    path: String,
    /// The candidate's own asset entry.
    asset: MapAsset,
    /// The candidate's pixel dimensions.
    size: (u32, u32),
    /// The bytes the candidate stores.
    bytes: u64,
    /// The bytes the PNG it replaces stores.
    previous_bytes: u64,
}

/// What the pass decided about one asset.
///
/// The candidate is boxed because it carries a whole plan asset, which is far
/// larger than the other variants; one indirection keeps an offer small.
enum Offer {
    /// The asset is a candidate.
    Candidate(Box<Candidate>),
    /// The asset is not a PNG, and is left alone.
    Skip,
    /// The asset is a PNG whose WebP was not smaller.
    Refused {
        /// Why it was refused.
        reason: String,
        /// The bytes the candidate would have stored.
        bytes: u64,
        /// The bytes the PNG it replaces stores.
        previous_bytes: u64,
    },
}

/// Builds one candidate, or refuses the asset with the recorded reason.
///
/// The PNG the candidate replaces is the asset's own stored bytes, so the pass
/// never rasterises anything: an asset the delivery holds as markup is left
/// alone, and a vector symbol stays vector.
fn offer(state: &State<'_>, index: usize) -> Result<Offer, OptimizeError> {
    let asset = &state.plan.assets[index];
    if asset.format != MapAssetFormat::Png {
        return Ok(Offer::Skip);
    }
    let Some(png) = super::stored_pixels(asset) else {
        return Ok(Offer::Skip);
    };
    let path = state.path_of(asset);
    let previous_bytes = png.len() as u64;
    let pixels = super::palette::decode_png(png, &path)?;
    let webp = encode_webp(&pixels, &path)?;
    if !smaller(webp.len() as u64, previous_bytes) {
        return Ok(Offer::Refused {
            reason: format!(
                "the lossless WebP is {} bytes against the {previous_bytes} delivered",
                webp.len()
            ),
            bytes: webp.len() as u64,
            previous_bytes,
        });
    }
    let mut staged = asset.clone();
    staged.key = digest_bytes(&webp);
    staged.format = MapAssetFormat::Webp;
    staged.raster = Some(webp.clone());
    Ok(Offer::Candidate(Box::new(Candidate {
        index,
        path: format!("{}/candidate-{}.webp", state.asset_dir, asset.key),
        asset: staged,
        size: pixels.dimensions(),
        bytes: webp.len() as u64,
        previous_bytes,
    })))
}

/// Applies one accepted candidate to the plan.
///
/// The asset keeps its markup and its geometry and gains the WebP it is delivered
/// as, addressed by the digest of those bytes, so the readable manifest still says
/// what drew the texture and the delivery publishes the candidate that was
/// measured.
fn adopt(state: &mut State<'_>, candidate: &Candidate, measurement: MeasuredAsset) {
    let previous = state.plan.assets[candidate.index].key.clone();
    let asset = candidate.asset.clone();
    let key = asset.key.clone();
    state.replace_asset(candidate.index, asset, measurement);
    remap_definitions(state.plan, &BTreeMap::from([(previous, Some(key))]));
}

/// Whether one WebP is small enough to replace the PNG it encodes.
///
/// The recorded rule is a share: a WebP replaces its PNG only when it stays below
/// [`MAXIMUM_FORMAT_SIZE`] of it. The comparison is kept in one place, because it
/// is a number a caller has to be able to check against its own measurements.
pub fn smaller(webp: u64, png: u64) -> bool {
    (webp as f64) < (png as f64) * MAXIMUM_FORMAT_SIZE
}

/// Encodes one texture as lossless WebP.
///
/// The encoder is conservative by construction: `image-webp` writes VP8L, which
/// is the lossless format, and the pixels are handed over as they are, without the
/// transform that would flatten the color under a transparent pixel. Every pixel
/// therefore survives the round trip, and the gates are what prove it.
pub fn encode_webp(pixels: &RgbaImage, path: &str) -> Result<Vec<u8>, OptimizeError> {
    let mut bytes = Vec::new();
    image_webp::WebPEncoder::new(Cursor::new(&mut bytes))
        .encode(
            pixels.as_raw(),
            pixels.width(),
            pixels.height(),
            image_webp::ColorType::Rgba8,
        )
        .map_err(|error| OptimizeError::image(path, error))?;
    Ok(bytes)
}
