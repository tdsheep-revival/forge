//! Reference comparison: decoded pixels in, recorded metrics out.
//!
//! Color differences are measured on alpha-premultiplied channels, because a
//! straight-alpha color under a transparent pixel is not a visible quantity and
//! would let a candidate differ wildly where nothing is drawn. Alpha is measured
//! on its own, since coverage is what a render can get wrong independently of
//! color.

use std::path::Path;

/// A decoded 8-bit RGBA image.
pub struct Image {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Straight-alpha RGBA samples, row-major.
    pub pixels: Vec<u8>,
}

/// The measured difference between a reference and a candidate.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// Root-mean-square difference over the four premultiplied channels, in
    /// 8-bit units.
    pub rmse: f64,
    /// 99th percentile of the per-pixel worst-channel difference, in 8-bit
    /// units, by nearest rank.
    pub p99: f64,
    /// Root-mean-square difference of the alpha channel, in 8-bit units.
    pub alpha_rmse: f64,
    /// Largest alpha difference, in 8-bit units.
    pub alpha_max: u8,
}

/// Reads an 8-bit RGBA or RGB PNG.
pub fn read_png(path: &Path) -> Result<Image, String> {
    let file = std::fs::File::open(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .map_err(|error| format!("{} is not a readable PNG: {error}", path.display()))?;
    let buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| format!("{} holds no image frame", path.display()))?;
    let mut buffer = vec![0; buffer_size];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|error| format!("{} cannot be decoded: {error}", path.display()))?;
    buffer.truncate(info.buffer_size());

    let pixels = match info.color_type {
        png::ColorType::Rgba => buffer,
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity(buffer.len() / 3 * 4);
            for rgb in buffer.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            rgba
        }
        other => {
            return Err(format!(
                "{} uses {other:?}, but comparisons need 8-bit RGB or RGBA",
                path.display()
            ));
        }
    };
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!(
            "{} uses {:?} samples, but comparisons need 8-bit samples",
            path.display(),
            info.bit_depth
        ));
    }
    Ok(Image {
        width: info.width,
        height: info.height,
        pixels,
    })
}

/// Measures the difference between a reference and a candidate.
pub fn measure(reference: &Image, candidate: &Image) -> Result<Metrics, String> {
    if (reference.width, reference.height) != (candidate.width, candidate.height) {
        return Err(format!(
            "reference is {}x{} but candidate is {}x{}",
            reference.width, reference.height, candidate.width, candidate.height
        ));
    }
    let samples = reference
        .pixels
        .len()
        .checked_div(4)
        .filter(|samples| *samples != 0)
        .ok_or_else(|| "the reference image is empty".to_string())?;

    let mut worst_channel = [0u64; 256];
    let mut alpha_difference = [0u64; 256];
    let mut color_sum = 0.0f64;
    let mut alpha_sum = 0.0f64;
    for (reference, candidate) in reference
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(candidate.pixels.as_chunks::<4>().0)
    {
        let reference_alpha = f64::from(reference[3]) / 255.0;
        let candidate_alpha = f64::from(candidate[3]) / 255.0;
        let channel = |index: usize| {
            (f64::from(reference[index]) * reference_alpha
                - f64::from(candidate[index]) * candidate_alpha)
                .abs()
        };
        let alpha = (f64::from(reference[3]) - f64::from(candidate[3])).abs();
        let (r, g, b) = (channel(0), channel(1), channel(2));
        color_sum += r * r + g * g + b * b + alpha * alpha;
        alpha_sum += alpha * alpha;
        let worst = r.max(g).max(b).max(alpha).round().clamp(0.0, 255.0) as usize;
        worst_channel[worst] += 1;
        alpha_difference[alpha.round().clamp(0.0, 255.0) as usize] += 1;
    }

    Ok(Metrics {
        rmse: (color_sum / (4.0 * samples as f64)).sqrt(),
        p99: percentile(&worst_channel, samples, 0.99),
        alpha_rmse: (alpha_sum / samples as f64).sqrt(),
        alpha_max: highest_bin(&alpha_difference),
    })
}

/// Returns the nearest-rank percentile of a histogram.
fn percentile(histogram: &[u64; 256], samples: usize, fraction: f64) -> f64 {
    let rank = ((fraction * samples as f64).ceil() as usize).max(1);
    let mut seen = 0u64;
    for (value, count) in histogram.iter().enumerate() {
        seen += count;
        if seen >= rank as u64 {
            return value as f64;
        }
    }
    highest_bin(histogram) as f64
}

/// Returns the highest populated bin of a histogram.
fn highest_bin(histogram: &[u64; 256]) -> u8 {
    histogram.iter().rposition(|count| *count != 0).unwrap_or(0) as u8
}

/// The thresholds a comparison is checked against.
///
/// Every field is optional: an omitted threshold is not checked.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tolerance {
    /// Maximum accepted [`Metrics::rmse`].
    pub rmse: Option<f64>,
    /// Maximum accepted [`Metrics::p99`].
    pub p99: Option<f64>,
    /// Maximum accepted [`Metrics::alpha_rmse`].
    pub alpha_rmse: Option<f64>,
    /// Maximum accepted [`Metrics::alpha_max`].
    pub alpha_max: Option<u8>,
}

impl Tolerance {
    /// Reads a tolerance from its JSON object form.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| format!("tolerance is not JSON: {error}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| "tolerance must be a JSON object".to_string())?;
        let number = |key: &str| -> Result<Option<f64>, String> {
            match object.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(value) => value
                    .as_f64()
                    .map(Some)
                    .ok_or_else(|| format!("tolerance {key} must be a number")),
            }
        };
        Ok(Self {
            rmse: number("rmse")?,
            p99: number("p99")?,
            alpha_rmse: number("alpha_rmse")?,
            alpha_max: number("alpha_max")?.map(|value| value.round().clamp(0.0, 255.0) as u8),
        })
    }

    /// Returns one message per exceeded threshold.
    pub fn violations(&self, metrics: &Metrics) -> Vec<String> {
        let mut violations = Vec::new();
        let mut check = |name: &str, value: f64, limit: Option<f64>| {
            if let Some(limit) = limit
                && value > limit
            {
                violations.push(format!("{name} {value:.4} exceeds {limit:.4}"));
            }
        };
        check("rmse", metrics.rmse, self.rmse);
        check("p99", metrics.p99, self.p99);
        check("alpha_rmse", metrics.alpha_rmse, self.alpha_rmse);
        check(
            "alpha_max",
            f64::from(metrics.alpha_max),
            self.alpha_max.map(f64::from),
        );
        violations
    }
}

/// Renders metrics and the tolerance they were checked against as JSON.
pub fn metrics_json(metrics: &Metrics, tolerance: &Tolerance, violations: &[String]) -> String {
    let metrics = serde_json::json!({
        "rmse": metrics.rmse,
        "p99": metrics.p99,
        "alpha_rmse": metrics.alpha_rmse,
        "alpha_max": metrics.alpha_max,
    });
    let tolerance = serde_json::json!({
        "rmse": tolerance.rmse,
        "p99": tolerance.p99,
        "alpha_rmse": tolerance.alpha_rmse,
        "alpha_max": tolerance.alpha_max,
    });
    let document = serde_json::json!({
        "metrics": metrics,
        "tolerance": tolerance,
        "violations": violations,
    });
    let mut text = serde_json::to_string_pretty(&document).expect("metrics serialize to JSON");
    text.push('\n');
    text
}
