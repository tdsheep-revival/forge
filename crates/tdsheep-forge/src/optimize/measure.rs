//! Engine-backed image measurement and the recorded quality gates.
//!
//! Every candidate a size pass considers is measured against the artwork as it
//! is currently delivered, and the pixels that are compared are the ones *the
//! engine imported*, not the ones this crate computed: a texture is measured by
//! handing it to the engine and reading back what the engine made of it. That is
//! what makes a gate about the delivered artifact instead of about an
//! intermediate.
//!
//! # The comparison
//!
//! Coverage alone would accept a candidate that drops color, and color alone
//! would accept one that drops coverage, so a candidate is compared as its
//! premultiplied black and white composites:
//!
//! - `black = rgb * alpha` — how the artwork composites over black.
//! - `white = black + 1 - alpha` — how it composites over white.
//!
//! The error of one channel is the larger of the two composites' errors. RGB
//! under fully transparent pixels is deliberately invisible: it changes neither
//! composite, so quantization or color loss there is not a defect.
//!
//! From those errors the recorded metrics are taken over the whole image and
//! over its local blocks:
//!
//! - `rmse` and `p99` describe the average and the tail of the error,
//! - `local_rmse` is the worst 32×32 block, so a small damaged corner cannot
//!   hide behind a large flat region,
//! - `alpha_rmse` and `alpha_max` describe the coverage difference alone.
//!
//! [`Gates::default`] records the thresholds: `1.25`, `5.0`, `3.0`, `0.6` and
//! `2`. `alpha_max` gates only a compressed candidate: lossless encodings
//! reproduce coverage exactly, so the limit exists for the codecs that do not.
//!
//! # Zoom detail
//!
//! A texture that survives the global gates can still lose the thin detail a
//! zoomed camera shows. Every candidate is therefore re-checked on 64-pixel
//! footprints spread over the image, each magnified by the zoom the consumer
//! applies at [`crate::recipes::maps::MAX_ZOOM`], and the field-wise worst patch
//! has to pass the same gates. Magnification and comparison both resample
//! premultiplied color, because filtering a straight-alpha image pulls
//! neighboring color into transparent pixels and invents fringes the delivered
//! texture does not have.
//!
//! # The coverage plane
//!
//! The engine reports the coverage of a texture as a separate plane, written the
//! way the engine writes an R8 dump: the coverage sits in the red channel of an
//! eight-bit image. [`CoveragePlane`] reads that dump back, and the passes use it
//! for the alpha gates and for the crop boxes, so both are measured on what the
//! engine stores rather than on a recomputation.
//!
//! # The engine protocol
//!
//! [`MeasureJob`] and [`MeasureReport`] are the wire contract one resource's
//! share of a barrier speaks, in the same shape the scene export uses: absolute
//! output paths for the dumps, project-relative resource paths for the assets,
//! and a contract revision that makes a stale extension library fail with the
//! recipe that rebuilds it. [`MeasureBatch`] and [`MeasureBatchReport`] are what
//! a barrier really carries: one job per map that had work at it, and one report
//! per job. The engine is therefore asked once per barrier for the whole build,
//! not once per barrier per map.

use std::path::PathBuf;

use image::imageops::FilterType;
use image::{RgbaImage, imageops};
use serde::{Deserialize, Serialize};

/// The side of one local-error block, in pixels.
const BLOCK: u32 = 32;
/// The side of one zoom-detail patch, in pixels.
const PATCH: u32 = 64;
/// The greatest number of patch steps one axis is sampled with.
const PATCH_STEPS: u32 = 6;

/// Why one measurement could not be taken.
#[derive(Debug, thiserror::Error)]
pub enum MeasureError {
    /// A candidate is not the size of the reference it is compared against.
    #[error("measurement dimensions differ: {left:?} against {right:?}")]
    Dimensions {
        /// The reference's dimensions.
        left: (u32, u32),
        /// The candidate's dimensions.
        right: (u32, u32),
    },
    /// A dumped image could not be decoded.
    #[error("{path}: {source}")]
    Image {
        /// The dump that could not be read.
        path: String,
        /// The decoder's own failure.
        source: image::ImageError,
    },
}

/// The recorded metric thresholds of the size passes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gates {
    /// The largest accepted root-mean-square error.
    pub rmse: f64,
    /// The largest accepted 99th percentile error.
    pub p99: f64,
    /// The largest accepted worst-block error.
    pub local_rmse: f64,
    /// The largest accepted coverage root-mean-square error.
    pub alpha_rmse: f64,
    /// The largest accepted coverage difference, for a compressed candidate.
    pub alpha_max: u8,
}

impl Default for Gates {
    fn default() -> Self {
        Self {
            rmse: 1.25,
            p99: 5.0,
            local_rmse: 3.0,
            alpha_rmse: 0.6,
            alpha_max: 2,
        }
    }
}

/// What one comparison measured.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageError {
    /// Root-mean-square error over every pixel and channel.
    pub rmse: f64,
    /// 99th percentile of the per-channel error.
    pub p99: f64,
    /// The worst 32×32 block's root-mean-square error.
    pub local_rmse: f64,
    /// Root-mean-square of the coverage difference.
    pub alpha_rmse: f64,
    /// The largest coverage difference, in eight-bit units.
    pub alpha_max: u8,
}

impl ImageError {
    /// Returns the field-wise worst of two measurements.
    ///
    /// Combining patch and global measurements this way is exactly the recorded
    /// rule that every patch has to pass: a field-wise maximum passes a gate
    /// only when every measurement it was folded from passes it.
    pub fn worst(self, other: Self) -> Self {
        Self {
            rmse: self.rmse.max(other.rmse),
            p99: self.p99.max(other.p99),
            local_rmse: self.local_rmse.max(other.local_rmse),
            alpha_rmse: self.alpha_rmse.max(other.alpha_rmse),
            alpha_max: self.alpha_max.max(other.alpha_max),
        }
    }
}

/// Whether a measurement passes every recorded gate.
///
/// `compressed` is true only for a candidate that a lossy codec encodes: the
/// coverage limit applies to those, and to nothing else.
pub fn acceptable(error: &ImageError, gates: &Gates, compressed: bool) -> bool {
    error.rmse <= gates.rmse
        && error.p99 <= gates.p99
        && error.local_rmse <= gates.local_rmse
        && error.alpha_rmse <= gates.alpha_rmse
        && (!compressed || error.alpha_max <= gates.alpha_max)
}

/// The per-pixel coverage of one image, normalized to `0..=1`.
#[derive(Clone, Debug, PartialEq)]
pub struct CoveragePlane {
    /// The plane's width in pixels.
    width: u32,
    /// The plane's height in pixels.
    height: u32,
    /// The coverage of every pixel, row by row.
    values: Vec<f32>,
}

impl CoveragePlane {
    /// Reads the coverage out of an engine coverage dump.
    ///
    /// The engine writes an R8 plane the way it writes every R8 image, as
    /// `RGB(red, 0, 0)`, so the red channel carries the coverage.
    pub fn from_dump(image: &RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let values = image
            .pixels()
            .map(|pixel| f32::from(pixel.0[0]) / 255.0)
            .collect();
        Self {
            width,
            height,
            values,
        }
    }

    /// Reads the coverage out of an image's own alpha channel.
    pub fn from_alpha(image: &RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let values = image
            .pixels()
            .map(|pixel| f32::from(pixel.0[3]) / 255.0)
            .collect();
        Self {
            width,
            height,
            values,
        }
    }

    /// Returns the plane's dimensions.
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Returns the coverage of one pixel.
    pub fn get(&self, x: u32, y: u32) -> f32 {
        self.values[(y * self.width + x) as usize]
    }

    /// Returns the box of every pixel with coverage above `threshold`.
    ///
    /// The box is `[x, y, width, height]` and is absent when the plane holds no
    /// coverage above the threshold at all. The traversal order fixes the box
    /// for equal inputs, so a crop box never depends on the order pixels are
    /// visited in.
    pub fn bounding_box(&self, threshold: f32) -> Option<[u32; 4]> {
        let mut x_min = self.width;
        let mut y_min = self.height;
        let mut x_max = 0;
        let mut y_max = 0;
        let mut found = false;
        for y in 0..self.height {
            for x in 0..self.width {
                if self.get(x, y) <= threshold {
                    continue;
                }
                found = true;
                x_min = x_min.min(x);
                y_min = y_min.min(y);
                x_max = x_max.max(x);
                y_max = y_max.max(y);
            }
        }
        found.then(|| [x_min, y_min, x_max - x_min + 1, y_max - y_min + 1])
    }
}

/// One image prepared for repeated candidate comparisons.
///
/// Preparing the reference once is what makes several candidate factors cheap:
/// the composites are built from the engine's own pixels and reused for every
/// trial of one asset.
#[derive(Clone, Debug)]
pub struct ImageErrorReference {
    /// The reference pixels, kept for the zoom patches.
    pixels: RgbaImage,
    /// The reference coverage.
    alpha: Vec<f32>,
    /// The premultiplied reference, how it composites over black.
    black: Vec<f32>,
    /// The reference over white.
    white: Vec<f32>,
}

impl ImageErrorReference {
    /// Prepares one reference.
    ///
    /// Coverage is taken from `coverage` when the engine reported a plane and
    /// from the pixels' own alpha channel otherwise; the composites are always
    /// built from the pixels.
    pub fn new(pixels: &RgbaImage, coverage: Option<&CoveragePlane>) -> Result<Self, MeasureError> {
        let (width, height) = pixels.dimensions();
        if let Some(plane) = coverage
            && plane.dimensions() != (width, height)
        {
            return Err(MeasureError::Dimensions {
                left: (width, height),
                right: plane.dimensions(),
            });
        }
        let alpha: Vec<f32> = match coverage {
            Some(plane) => plane.values.clone(),
            None => CoveragePlane::from_alpha(pixels).values,
        };
        let mut black = Vec::with_capacity(alpha.len() * 3);
        let mut white = Vec::with_capacity(alpha.len() * 3);
        for (index, pixel) in pixels.pixels().enumerate() {
            let coverage_value = alpha[index];
            for channel in 0..3 {
                let color = f32::from(pixel.0[channel]) / 255.0;
                let value = color * f32::from(pixel.0[3]) / 255.0;
                black.push(value);
                white.push(value + 1.0 - coverage_value);
            }
        }
        Ok(Self {
            pixels: pixels.clone(),
            alpha,
            black,
            white,
        })
    }

    /// Returns the reference's dimensions.
    pub fn dimensions(&self) -> (u32, u32) {
        self.pixels.dimensions()
    }

    /// Returns the reference pixels.
    pub fn pixels(&self) -> &RgbaImage {
        &self.pixels
    }

    /// Returns the reference coverage.
    pub fn coverage(&self) -> &[f32] {
        &self.alpha
    }

    /// Compares one candidate against the reference.
    pub fn compare(
        &self,
        pixels: &RgbaImage,
        coverage: Option<&CoveragePlane>,
    ) -> Result<ImageError, MeasureError> {
        let (width, height) = pixels.dimensions();
        if (width, height) != self.dimensions() {
            return Err(MeasureError::Dimensions {
                left: self.dimensions(),
                right: (width, height),
            });
        }
        if let Some(plane) = coverage
            && plane.dimensions() != (width, height)
        {
            return Err(MeasureError::Dimensions {
                left: (width, height),
                right: plane.dimensions(),
            });
        }
        let count = (width * height) as usize;
        let mut error = vec![0.0_f32; count * 3];
        let mut alpha = vec![0.0_f32; count];
        for (index, pixel) in pixels.pixels().enumerate() {
            let candidate_alpha = f32::from(pixel.0[3]) / 255.0;
            let candidate_coverage = match coverage {
                Some(plane) => plane.values[index],
                None => candidate_alpha,
            };
            alpha[index] = (self.alpha[index] - candidate_coverage).abs() * 255.0;
            for channel in 0..3 {
                let color = f32::from(pixel.0[channel]) / 255.0;
                let value = color * candidate_alpha;
                let black = (self.black[index * 3 + channel] - value).abs() * 255.0;
                let white =
                    (self.white[index * 3 + channel] - value - 1.0 + candidate_alpha).abs() * 255.0;
                error[index * 3 + channel] = black.max(white);
            }
        }
        Ok(metrics(&error, &alpha, width, height))
    }

    /// Returns the zoomed detail patches of this reference.
    ///
    /// `zoom` is the magnification the consumer applies to the asset: patches
    /// below one are not sampled, because a texture that is never magnified
    /// cannot lose detail to magnification.
    pub fn patches(&self, zoom: f64) -> ZoomPatches<'_> {
        let (width, height) = self.dimensions();
        let mut footprints = Vec::new();
        if zoom > 1.0 {
            let step_x = (width / PATCH_STEPS).max(PATCH);
            let step_y = (height / PATCH_STEPS).max(PATCH);
            let mut y = 0;
            while y < height {
                let mut x = 0;
                while x < width {
                    footprints.push([
                        x,
                        y,
                        (x + PATCH).min(width) - x,
                        (y + PATCH).min(height) - y,
                    ]);
                    x += step_x;
                }
                y += step_y;
            }
        }
        ZoomPatches {
            reference: self,
            zoom,
            footprints,
        }
    }
}

/// The magnified detail patches one reference is re-checked with.
#[derive(Clone, Debug)]
pub struct ZoomPatches<'a> {
    /// The reference the patches come from.
    reference: &'a ImageErrorReference,
    /// The magnification the consumer applies.
    zoom: f64,
    /// The footprints, as `[x, y, width, height]`.
    footprints: Vec<[u32; 4]>,
}

impl ZoomPatches<'_> {
    /// Returns how many patches are sampled.
    pub fn len(&self) -> usize {
        self.footprints.len()
    }

    /// Returns whether no patch is sampled.
    pub fn is_empty(&self) -> bool {
        self.footprints.is_empty()
    }

    /// Compares one candidate, restored to the reference's size, patch by patch.
    ///
    /// The result is the field-wise worst patch measurement, which is what the
    /// recorded rule compares: every patch has to pass every gate. One patch is
    /// resampled at a time, so the memory this costs does not grow with the
    /// number of patches.
    pub fn compare(&self, restored: &RgbaImage) -> Result<ImageError, MeasureError> {
        let (width, height) = self.reference.dimensions();
        if restored.dimensions() != (width, height) {
            return Err(MeasureError::Dimensions {
                left: (width, height),
                right: restored.dimensions(),
            });
        }
        let mut worst: Option<ImageError> = None;
        for footprint in &self.footprints {
            let [x, y, patch_width, patch_height] = *footprint;
            let size = (
                (((f64::from(patch_width) * self.zoom).round()).max(1.0)) as u32,
                (((f64::from(patch_height) * self.zoom).round()).max(1.0)) as u32,
            );
            let reference = resample(
                &crop(self.reference.pixels(), x, y, patch_width, patch_height),
                size.0,
                size.1,
                FilterType::Triangle,
            );
            let candidate = resample(
                &crop(restored, x, y, patch_width, patch_height),
                size.0,
                size.1,
                FilterType::Triangle,
            );
            let patch = ImageErrorReference::new(&reference, None)?.compare(&candidate, None)?;
            worst = Some(match worst {
                Some(current) => current.worst(patch),
                None => patch,
            });
        }
        Ok(worst.unwrap_or(ImageError {
            rmse: 0.0,
            p99: 0.0,
            local_rmse: 0.0,
            alpha_rmse: 0.0,
            alpha_max: 0,
        }))
    }
}

/// Compares a candidate against a reference.
///
/// This is the plain entry point: coverage is read from the candidate's own
/// alpha channel. The passes use [`ImageErrorReference::compare`] with the
/// engine's coverage plane instead.
pub fn image_error(reference: &ImageErrorReference, candidate: &RgbaImage) -> ImageError {
    reference
        .compare(candidate, None)
        .expect("a candidate is compared at its reference's size")
}

/// Resamples an image to a new size, in premultiplied color.
///
/// Both the restore of a candidate to the reference's size and the zoom of a
/// detail patch go through this rule, so a gate never sees fringes that exist
/// only in an intermediate.
pub fn resample(source: &RgbaImage, width: u32, height: u32, filter: FilterType) -> RgbaImage {
    let mut premultiplied = source.clone();
    for pixel in premultiplied.pixels_mut() {
        let alpha = f32::from(pixel.0[3]) / 255.0;
        for channel in 0..3 {
            pixel.0[channel] = (f32::from(pixel.0[channel]) * alpha).round() as u8;
        }
    }
    let mut resized = imageops::resize(&premultiplied, width.max(1), height.max(1), filter);
    for pixel in resized.pixels_mut() {
        let alpha = pixel.0[3];
        if alpha == 0 {
            pixel.0 = [0, 0, 0, 0];
            continue;
        }
        let alpha = f32::from(alpha) / 255.0;
        for channel in 0..3 {
            let value = (f32::from(pixel.0[channel]) / alpha).round();
            pixel.0[channel] = value.clamp(0.0, 255.0) as u8;
        }
    }
    resized
}

/// Restores a candidate to the reference's size, bilinearly.
///
/// The delivered texture is magnified by the engine's own texture filter, so a
/// candidate is compared the way it is drawn.
pub fn restore(candidate: &RgbaImage, size: (u32, u32)) -> RgbaImage {
    resample(candidate, size.0, size.1, FilterType::Triangle)
}

/// Returns one patch of an image.
fn crop(image: &RgbaImage, x: u32, y: u32, width: u32, height: u32) -> RgbaImage {
    imageops::crop_imm(image, x, y, width.max(1), height.max(1)).to_image()
}

/// Computes the recorded metrics of one comparison.
fn metrics(error: &[f32], alpha: &[f32], width: u32, height: u32) -> ImageError {
    let count = error.len() as f64;
    let sum: f64 = error.iter().map(|value| f64::from(*value).powi(2)).sum();
    let alpha_sum: f64 = alpha.iter().map(|value| f64::from(*value).powi(2)).sum();
    let mut sorted: Vec<f32> = error.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    ImageError {
        rmse: (sum / count).sqrt(),
        p99: percentile(&sorted, 0.99),
        local_rmse: local_rmse(error, width, height),
        alpha_rmse: (alpha_sum / alpha.len() as f64).sqrt(),
        alpha_max: alpha
            .iter()
            .fold(0.0_f32, |worst, value| worst.max(*value))
            .round()
            .clamp(0.0, 255.0) as u8,
    }
}

/// Returns one percentile of sorted values, interpolating between neighbors.
fn percentile(sorted: &[f32], fraction: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = fraction * (sorted.len() - 1) as f64;
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        f64::from(sorted[lower])
    } else {
        let weight = rank - lower as f64;
        f64::from(sorted[lower]) * (1.0 - weight) + f64::from(sorted[upper]) * weight
    }
}

/// Returns the worst local error over blocks of [`BLOCK`] pixels.
///
/// The error plane is tiled to a whole number of blocks by repeating its last
/// row and column, so a block that only partly covers the image still measures
/// the pixels it holds.
fn local_rmse(error: &[f32], width: u32, height: u32) -> f64 {
    if width == 0 || height == 0 {
        return 0.0;
    }
    let mut worst: f64 = 0.0;
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let mut sum: f64 = 0.0;
            let mut count: u32 = 0;
            for row in 0..BLOCK {
                let pixel_y = (y + row).min(height - 1);
                for column in 0..BLOCK {
                    let pixel_x = (x + column).min(width - 1);
                    let index = (pixel_y * width + pixel_x) as usize * 3;
                    for channel in 0..3 {
                        sum += f64::from(error[index + channel]).powi(2);
                        count += 1;
                    }
                }
            }
            worst = worst.max((sum / f64::from(count)).sqrt());
            x += BLOCK;
        }
        y += BLOCK;
    }
    worst
}

/// Contract revision of the measurement wire form.
///
/// Revision 2 is the batched form: one barrier carries the jobs of every map a
/// build is optimizing, and the engine answers with one report per job. Revision
/// 3 adds the GPU footprint of the imported texture and the import settings a
/// barrier applies before it imports a trial.
pub const CONTRACT_VERSION: u32 = 3;

/// One measurement barrier's request for one resource.
///
/// A job is one map's share of a barrier: the assets that map's paused pass
/// staged, in the pass's own order. A build's barrier holds one job per map that
/// had work at it, so the engine is asked for everything a barrier has to
/// measure in one run.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureJob {
    /// Contract revision the job was written with.
    pub contract: u32,
    /// The resource whose assets the job measures.
    pub resource: String,
    /// The project directory the engine runs in.
    pub project_dir: PathBuf,
    /// The assets to measure.
    pub targets: Vec<MeasureTarget>,
}

/// One asset a barrier measures.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureTarget {
    /// The asset's resource path.
    pub path: String,
    /// The absolute file the pixels are dumped to.
    pub pixels: PathBuf,
    /// The absolute file the coverage plane is dumped to.
    pub coverage: PathBuf,
    /// The import settings the barrier applies before it imports the asset.
    ///
    /// A trial that has to be imported differently from the delivery — a
    /// VRAM-compressed candidate, which only the GPU-compression pass stages —
    /// names its settings here. The barrier seeds the asset's `.import` sidecar
    /// with them, so the engine itself imports the asset that way, and the
    /// sidecar the barrier reads back afterwards is the engine's own output. An
    /// asset a barrier measures as the delivery imports it carries none, and its
    /// sidecar is written by the import pass alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import: Option<ImportSettings>,
}

/// The imported-texture settings one trial asks the engine to import with.
///
/// The settings are the ones the delivery publishes beside an accepted texture:
/// the same record names the override a measurement barrier applies and the
/// compression a delivered asset carries, so what a barrier measured and what
/// the delivery ships are the same import.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImportSettings {
    /// Godot's `compress/mode` the texture is imported with.
    ///
    /// The recorded compression trials use mode `2`, the engine's
    /// VRAM-compressed form; a texture a trial did not accept keeps the import
    /// the delivery already gave it.
    pub compress_mode: u8,
}

/// One build's measurement barrier: every map's job, in one request.
///
/// The barrier is the expensive part of a build, and it is the part that does
/// not care which map an asset belongs to: the engine imports the whole project
/// once and reads every requested texture back in one run. A build therefore has
/// one measurement project, and each barrier is one batch — one import pass and
/// one script run for every map that was waiting on it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureBatch {
    /// Contract revision the batch was written with.
    pub contract: u32,
    /// One job per resource that had work at this barrier.
    pub jobs: Vec<MeasureJob>,
}

/// What one barrier measured, one report per job.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureBatchReport {
    /// Contract revision the report was written with.
    pub contract: u32,
    /// One report per job, in the batch's order.
    pub reports: Vec<MeasureReport>,
}

/// What one barrier measured.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasureReport {
    /// Contract revision the report was written with.
    pub contract: u32,
    /// The resource the job measured, echoed back.
    pub resource: String,
    /// One entry per requested asset, in the job's order.
    pub assets: Vec<MeasuredAsset>,
}

/// What the engine measured for one asset.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeasuredAsset {
    /// The asset's resource path.
    pub path: String,
    /// The imported texture's width in pixels.
    pub width: u32,
    /// The imported texture's height in pixels.
    pub height: u32,
    /// The size of the imported texture the engine holds.
    ///
    /// This is the size of the artifact the engine imported — the `.ctex` the
    /// importer wrote — which is what the delivered package pays for it.
    pub imported_bytes: u64,
    /// The bytes the imported texture occupies as the engine holds it.
    ///
    /// For a lossless import this is the texture's own data — four bytes per
    /// texel for a picture and one for a mask; for a VRAM-compressed import it is
    /// the compressed block data, which is what the GPU footprint of the
    /// delivered texture is. The compression pass gates on this, so it is the
    /// engine's own measure of the imported image rather than a recomputation.
    pub gpu_bytes: u64,
    /// The pixel dump the engine wrote.
    pub pixels: PathBuf,
    /// The coverage dump the engine wrote.
    pub coverage: PathBuf,
    /// Why this asset could not be measured, when it could not be.
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    /// Builds a small image with a transparent border and an opaque square.
    fn square(size: u32, border: u32, color: [u8; 3]) -> RgbaImage {
        let mut image = RgbaImage::new(size, size);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let inside = x >= border && y >= border && x < size - border && y < size - border;
            *pixel = if inside {
                Rgba([color[0], color[1], color[2], 255])
            } else {
                Rgba([0, 0, 0, 0])
            };
        }
        image
    }

    #[test]
    fn identical_images_measure_zero() {
        let reference = ImageErrorReference::new(&square(64, 8, [200, 40, 40]), None)
            .expect("a reference is prepared");
        let error = image_error(&reference, &square(64, 8, [200, 40, 40]));
        assert_eq!(error.rmse, 0.0);
        assert_eq!(error.p99, 0.0);
        assert_eq!(error.local_rmse, 0.0);
        assert_eq!(error.alpha_max, 0);
        assert!(acceptable(&error, &Gates::default(), false));
    }

    #[test]
    fn color_under_transparent_pixels_is_invisible() {
        let reference = ImageErrorReference::new(&square(64, 8, [200, 40, 40]), None)
            .expect("a reference is prepared");
        let mut candidate = square(64, 8, [200, 40, 40]);
        for (x, y, pixel) in candidate.enumerate_pixels_mut() {
            if x < 8 && y < 8 {
                *pixel = Rgba([9, 250, 3, 0]);
            }
        }
        let error = image_error(&reference, &candidate);
        assert_eq!(error.rmse, 0.0);
        assert_eq!(error.alpha_max, 0);
    }

    #[test]
    fn the_coverage_plane_carries_the_alpha_channel() {
        let image = square(16, 4, [10, 20, 30]);
        let plane = CoveragePlane::from_alpha(&image);
        assert_eq!(plane.dimensions(), (16, 16));
        assert_eq!(plane.get(0, 0), 0.0);
        assert_eq!(plane.get(8, 8), 1.0);
        assert_eq!(plane.bounding_box(0.0), Some([4, 4, 8, 8]));
        let dump = CoveragePlane::from_dump(&image);
        assert_eq!(dump.bounding_box(0.0), Some([4, 4, 8, 8]));
    }

    #[test]
    fn a_fully_transparent_plane_has_no_box() {
        let image = RgbaImage::new(8, 8);
        let plane = CoveragePlane::from_alpha(&image);
        assert_eq!(plane.bounding_box(0.0), None);
    }

    #[test]
    fn the_compression_limit_gates_only_a_compressed_candidate() {
        let error = ImageError {
            rmse: 0.0,
            p99: 0.0,
            local_rmse: 0.0,
            alpha_rmse: 0.0,
            alpha_max: 3,
        };
        assert!(acceptable(&error, &Gates::default(), false));
        assert!(!acceptable(&error, &Gates::default(), true));
    }

    #[test]
    fn a_worst_block_cannot_hide_behind_a_flat_image() {
        let reference = ImageErrorReference::new(&square(256, 4, [128, 128, 128]), None)
            .expect("a reference is prepared");
        let mut candidate = square(256, 4, [128, 128, 128]);
        for (x, y, pixel) in candidate.enumerate_pixels_mut() {
            if (128..160).contains(&x) && (128..160).contains(&y) {
                *pixel = Rgba([0, 0, 0, 255]);
            }
        }
        let error = image_error(&reference, &candidate);
        assert!(error.local_rmse > 3.0, "{}", error.local_rmse);
        assert!(!acceptable(&error, &Gates::default(), false));
    }
}
