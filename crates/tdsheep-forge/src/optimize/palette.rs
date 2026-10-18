//! `07-palette`: replace a texture's color with a palette its own pixels train.
//!
//! A background texture of a map is flat artwork: a few colors, edges and the
//! transparent margin its own placement leaves around it. Storing every texel of
//! it as a true-color pixel spends bytes on colors that are almost — but not
//! exactly — equal, and a palette turns that into an index. This pass trains a
//! palette of [`PALETTE_COLORS`] entries on the texture's own visible pixels,
//! replaces every pixel's color with the nearest entry, and keeps the pixel's
//! coverage exactly as it was.
//!
//! # What the pass never changes
//!
//! Coverage. The candidate is built from the pixels the engine imported, and the
//! alpha of every pixel is copied from those pixels unchanged, so a quantized
//! texture covers exactly what the texture it replaces covers. The engine then
//! re-imports the candidate, and the coverage gate is what proves it: a candidate
//! whose alpha the engine read back differently is refused, whatever its color
//! error was.
//!
//! Color nobody can see is not a reason to refuse a candidate either. Every gate
//! compares the premultiplied composites of the two textures, so the color under
//! a fully transparent pixel changes neither of them — a palette may put any
//! entry there.
//!
//! # The palette
//!
//! The palette is a summary of the colors a reader sees, so it is trained on the
//! pixels with coverage above [`PALETTE_TRAINING_ALPHA`] and strided to at most
//! [`PALETTE_TRAINING_SAMPLES`] samples: color under a transparent pixel must not
//! spend an entry, and a bounded sample decides a palette as well as every pixel
//! would. The quantizer is [`quantette`]'s Wu method, which is deterministic and
//! needs no random state, with dithering off — dithering trades a visible pattern
//! for a smaller error, and this pass exists to be invisible. Every pixel is then
//! mapped to its nearest entry in Oklab, which is also deterministic; nothing in
//! the pass depends on the machine it ran on.
//!
//! # What the gates see
//!
//! The recorded palette policy is a color comparison: a candidate is accepted
//! when its average error is at most [`PALETTE_RMSE`] and its tail is at most
//! [`PALETTE_P99`], both measured on the engine's own import of it. The two other
//! recorded conditions are structural — the quantized PNG has to stay below
//! [`MAXIMUM_PALETTE_SIZE`] of the texture it replaces, and the source coverage
//! has to survive — and the coverage gate is what measures the second one.
//!
//! The size the candidate is compared against is the asset's own delivered bytes:
//! the pass offers only an asset the delivery already holds as pixels
//! ([`stored_pixels`](super::stored_pixels)), so both numbers are files the
//! delivery publishes and the accepted candidate is really smaller than what it
//! replaces. A vector symbol is never a candidate and is never rasterised here:
//! a document of a few kilobytes of commands would become a raster of hundreds of
//! kilobytes for the same artwork, which is a larger delivery rather than a
//! smaller one.
//!
//! # What is offered
//!
//! Three recorded conditions decide whether a texture is offered a candidate at
//! all: it is delivered as pixels, no authored timeline reaches it, and it covers
//! at least [`MINIMUM_PALETTE_AREA`] texels. A timeline poses one texture in many
//! ways and the gates measure one of them, and a texture below the area threshold
//! has too few texels per feature for its palette to represent anything but the
//! feature itself. Where a texture is drawn is not part of the rule.
//!
//! A texture whose markup paints with a gradient is refused rather than skipped:
//! a gradient is a smooth ramp, and quantizing each pixel independently turns a
//! ramp into bands, which no per-pixel error gate can see.
//!
//! A coverage plane is never a candidate either: it is data a material reads, not
//! artwork a reader sees, and the pass accepts only the forms it can read as
//! color. The later slice that delivers a coverage plane adds an asset form this
//! pass does not take, and that form is refused here without a change to the rule.
//!
//! The candidate is a separate file inside the measurement project, so a refusal
//! has nothing to restore: the plan keeps the asset it has.

use std::collections::BTreeMap;
use std::io::Cursor;

use image::{Rgba, RgbaImage};
use quantette::deps::palette::Srgb;
use quantette::{ImageRef, PaletteBuf, PaletteSize, Pipeline, QuantizeMethod};

use super::measure::{Gates, ImageError, MeasuredAsset};
use super::pipeline::{BarrierEntry, Change, Outcome, State, Step, remap_definitions};
use super::{
    MAXIMUM_PALETTE_SIZE, MINIMUM_PALETTE_AREA, OptimizeError, PALETTE_COLORS, PALETTE_P99,
    PALETTE_RMSE, PALETTE_TRAINING_ALPHA, PALETTE_TRAINING_SAMPLES,
};
use crate::compile::map::{MapAsset, MapAssetFormat, digest_bytes};

/// Replaces the color of every eligible texture with a palette it trains.
pub(super) fn quantize<'s>(state: &mut State<'s>) -> Result<Step<'s>, OptimizeError> {
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut refusals: Vec<(String, String, Option<u64>, Option<u64>)> = Vec::new();
    for index in 0..state.plan.assets.len() {
        match offer(state, index)? {
            Offer::Candidate(candidate) => candidates.push(*candidate),
            Offer::Skip => {}
            Offer::NotOffered { reason } => {
                let asset = state.path_of(&state.plan.assets[index]);
                state.changes.push(Change::PaletteSkipped { asset, reason });
            }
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
        state.changes.push(Change::PaletteRejected {
            asset,
            reason,
            error: None,
            bytes,
            previous_bytes,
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
                // The artwork is drawn at the size of the texture the sprite reads, so a
                // candidate the engine imported at another size would move it: that is a
                // refusal, not a smaller delivery.
                let declared = candidate.pixels.dimensions();
                if (measurement.width, measurement.height) != declared {
                    outcome.rejected += 1;
                    state.changes.push(Change::PaletteRejected {
                        asset: delivered,
                        reason: format!(
                            "the engine imported the quantized texture as {}x{} instead of {}x{}",
                            measurement.width, measurement.height, declared.0, declared.1
                        ),
                        error: None,
                        bytes: Some(candidate.bytes),
                        previous_bytes: Some(candidate.previous_bytes),
                    });
                    continue;
                }
                let error = state.compare(&delivered, &measurement)?;
                if passes(&error, &state.options.gates) {
                    outcome.accepted += 1;
                    outcome.changed_assets += 1;
                    adopt(state, &candidate, measurement);
                    let asset = state.path_of(&state.plan.assets[candidate.index]);
                    state.changes.push(Change::Palette {
                        asset,
                        colors: PALETTE_COLORS,
                        error,
                        bytes: candidate.bytes,
                        previous_bytes: candidate.previous_bytes,
                    });
                } else {
                    outcome.rejected += 1;
                    state.changes.push(Change::PaletteRejected {
                        asset: delivered,
                        reason: String::from("the quantized texture is outside the recorded gates"),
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

/// One quantized texture waiting for the engine to measure it.
struct Candidate {
    /// The plan asset the candidate would replace.
    index: usize,
    /// The resource path the candidate is staged at.
    path: String,
    /// The candidate's own asset entry.
    asset: MapAsset,
    /// The candidate's pixels.
    pixels: RgbaImage,
    /// The bytes the candidate stores.
    bytes: u64,
    /// The bytes the texture it replaces stores.
    previous_bytes: u64,
}

/// What the pass decided about one asset.
///
/// The candidate is boxed because it carries a whole plan asset beside its
/// pixels, which is far larger than the other variants; one indirection keeps an
/// offer small.
enum Offer {
    /// The asset is a candidate.
    Candidate(Box<Candidate>),
    /// The asset is not one the recorded rule offers a palette, and why.
    ///
    /// A raster asset that a recorded condition excludes says so in the journal, so
    /// a build that offers nothing can be read asset by asset. A markup asset is not
    /// recorded: the delivered-form guard is the rule itself, and a plan holds
    /// hundreds of them.
    NotOffered {
        /// The recorded condition the asset failed.
        reason: String,
    },
    /// The asset is not one this pass may quantize, and is left alone.
    Skip,
    /// The asset is one the recorded rules refused.
    Refused {
        /// Why it was refused.
        reason: String,
        /// The bytes the candidate would have stored, when one was built.
        bytes: Option<u64>,
        /// The bytes the texture it replaces stores, when one was built.
        previous_bytes: Option<u64>,
    },
}

/// Builds one candidate, or refuses the asset with the recorded reason.
fn offer(state: &State<'_>, index: usize) -> Result<Offer, OptimizeError> {
    let asset = &state.plan.assets[index];
    let path = state.path_of(asset);
    let Some(facts) = state.facts_of(&path) else {
        return Ok(Offer::Skip);
    };
    // Only an asset the delivery already holds as pixels is offered: a vector
    // symbol stays vector and a coverage plane is data, because a raster of either
    // is a larger delivery, not a smaller one.
    let Some(stored) = super::stored_pixels(asset) else {
        return Ok(Offer::Skip);
    };
    let previous_bytes = stored.len() as u64;
    if facts.animated {
        return Ok(Offer::NotOffered {
            reason: String::from("an authored timeline reaches the asset"),
        });
    }
    if carries_gradient(&asset.svg) {
        return Ok(Offer::NotOffered {
            reason: String::from("the asset's markup paints with a gradient"),
        });
    }
    let Some(measured) = state.measurement_of(&path) else {
        return Ok(Offer::Skip);
    };
    let area = u64::from(measured.width) * u64::from(measured.height);
    if area < MINIMUM_PALETTE_AREA {
        return Ok(Offer::NotOffered {
            reason: format!(
                "the imported texture covers {area} texels, below the recorded {MINIMUM_PALETTE_AREA}"
            ),
        });
    }
    let pixels = state.pixels_of(measured)?;
    let Some(palette) = trained_palette(&pixels) else {
        // A texture with no visible pixel has nothing to train a palette on, and
        // nothing to spend palette entries on either.
        return Ok(Offer::NotOffered {
            reason: format!("no pixel above alpha {PALETTE_TRAINING_ALPHA} trains a palette"),
        });
    };
    let Some(quantized) = quantized(&pixels, palette) else {
        return Ok(Offer::Skip);
    };
    let candidate = encode_png(&quantized, &path)?;
    // The recorded size gate: the candidate has to stay below the recorded share
    // of the bytes the delivery publishes for this asset today.
    if !smaller(candidate.len() as u64, previous_bytes) {
        return Ok(Offer::Refused {
            reason: format!(
                "the quantized PNG is {} bytes against the {previous_bytes} delivered",
                candidate.len()
            ),
            bytes: Some(candidate.len() as u64),
            previous_bytes: Some(previous_bytes),
        });
    }
    let mut staged = asset.clone();
    staged.key = digest_bytes(&candidate);
    staged.format = MapAssetFormat::Png;
    staged.raster = Some(candidate.clone());
    Ok(Offer::Candidate(Box::new(Candidate {
        index,
        path: format!("{}/candidate-{}.png", state.asset_dir, asset.key),
        asset: staged,
        pixels: quantized,
        bytes: candidate.len() as u64,
        previous_bytes,
    })))
}

/// Applies one accepted candidate to the plan.
///
/// The asset keeps its markup — what the artwork was drawn from — and gains the
/// pixels it is delivered as, addressed by their own digest, so the readable
/// manifest still says what drew the texture and the delivery publishes the
/// candidate that was measured.
fn adopt(state: &mut State<'_>, candidate: &Candidate, measurement: MeasuredAsset) {
    let previous = state.plan.assets[candidate.index].key.clone();
    let asset = candidate.asset.clone();
    let key = asset.key.clone();
    state.replace_asset(candidate.index, asset, measurement);
    remap_definitions(state.plan, &BTreeMap::from([(previous, Some(key))]));
}

/// Whether one asset's markup paints with a gradient.
///
/// A gradient is a smooth ramp, and this pass maps each pixel to a palette entry
/// on its own: two neighboring pixels of a ramp can land on different entries,
/// which turns the ramp into bands. No per-pixel error gate can see that — the
/// bands are inside the recorded error — so the recorded rule keeps every asset
/// whose markup declares a gradient, or paints a path with one.
///
/// Only a *paint* counts. A backup reference — a clip path, a mask or a filter,
/// which a baked group's markup carries — is geometry, not color, and an asset
/// that clips a texture is exactly the flat artwork a palette is good at.
pub fn carries_gradient(svg: &str) -> bool {
    svg.contains("<linearGradient")
        || svg.contains("<radialGradient")
        || svg.contains("fill=\"url(#")
        || svg.contains("stroke=\"url(#")
}

/// Whether one candidate's measurement is inside the recorded palette gates.
///
/// The recorded palette policy names the average error and its tail. The coverage
/// gate is the framework's own, and it is the check that the pass really kept the
/// source alpha: quantization changes color, so a coverage difference means the
/// candidate is not the texture it claims to be, whatever its color measured.
pub fn passes(error: &ImageError, gates: &Gates) -> bool {
    error.rmse <= PALETTE_RMSE && error.p99 <= PALETTE_P99 && error.alpha_rmse <= gates.alpha_rmse
}

/// Whether one quantized PNG is small enough to replace the texture it encodes.
///
/// The recorded rule is a share: a candidate replaces its texture only when it
/// stays below [`MAXIMUM_PALETTE_SIZE`] of the size it compares against. The
/// comparison is kept in one place, because it is a number a caller has to be able
/// to check against its own measurements.
pub fn smaller(candidate: u64, previous: u64) -> bool {
    (candidate as f64) < (previous as f64) * MAXIMUM_PALETTE_SIZE
}

/// Returns the palette one texture's visible pixels train.
///
/// Nothing is returned when the texture has no pixel above
/// [`PALETTE_TRAINING_ALPHA`]: a texture nobody can see has no color to improve,
/// and a palette of no entries cannot be trained.
pub fn trained_palette(pixels: &RgbaImage) -> Option<PaletteBuf<Srgb<u8>>> {
    let training: Vec<Srgb<u8>> = pixels
        .pixels()
        .filter(|pixel| pixel.0[3] > PALETTE_TRAINING_ALPHA)
        .map(|pixel| Srgb::new(pixel.0[0], pixel.0[1], pixel.0[2]))
        .collect();
    if training.is_empty() {
        return None;
    }
    let stride = (training.len() / PALETTE_TRAINING_SAMPLES).max(1);
    let sample: Vec<Srgb<u8>> = training.into_iter().step_by(stride).collect();
    let palette = Pipeline::new()
        .palette_size(PaletteSize::from_u16_clamped(PALETTE_COLORS))
        // Dithering is deliberately off: it would spread the error over
        // neighboring pixels, which is a visible pattern.
        .ditherer(None)
        .quantize_method(QuantizeMethod::Wu)
        .input_slice(&sample)
        .ok()?
        .output_srgb8_palette();
    Some(palette)
}

/// Returns one texture's pixels with their color replaced by the palette.
///
/// The palette is applied to the texture's color alone; the coverage of every
/// pixel is copied from the texture being replaced, so the candidate covers
/// exactly what it replaces, texel for texel.
pub fn quantized(pixels: &RgbaImage, palette: PaletteBuf<Srgb<u8>>) -> Option<RgbaImage> {
    let colors: Vec<Srgb<u8>> = pixels
        .pixels()
        .map(|pixel| Srgb::new(pixel.0[0], pixel.0[1], pixel.0[2]))
        .collect();
    let image = ImageRef::new(pixels.width(), pixels.height(), &colors).ok()?;
    let mapped = Pipeline::new()
        .ditherer(None)
        .quantize_method(palette)
        .input_image(image)
        .output_srgb8_image();
    let mut quantized = RgbaImage::new(pixels.width(), pixels.height());
    for ((source, target), color) in pixels
        .pixels()
        .zip(quantized.pixels_mut())
        .zip(mapped.as_slice())
    {
        *target = Rgba([color.red, color.green, color.blue, source.0[3]]);
    }
    Some(quantized)
}

/// Encodes one texture as the PNG the delivery stores.
///
/// One encoder with one set of settings encodes both a candidate and the pixels it
/// replaces, so the recorded size comparison is between two encodings of the same
/// texture instead of between two codecs. This is the stored encoding of a raster
/// asset, which is why `08-format` reads the same bytes back with [`decode_png`]:
/// what this pass writes is what the next one replaces.
pub fn encode_png(pixels: &RgbaImage, path: &str) -> Result<Vec<u8>, OptimizeError> {
    let mut bytes = Vec::new();
    pixels
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .map_err(|error| OptimizeError::image(path, error))?;
    Ok(bytes)
}

/// Reads the pixels one stored PNG holds.
///
/// A payload the decoder refuses fails the pass that asked for it: a candidate is
/// measured as the file it is, so a file that cannot be read is never applied.
pub fn decode_png(png: &[u8], path: &str) -> Result<RgbaImage, OptimizeError> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|error| OptimizeError::image(path, error))?;
    Ok(image.into_rgba8())
}
