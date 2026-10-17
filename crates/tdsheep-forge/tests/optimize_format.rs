//! The format pass: when a lossless WebP replaces a PNG, and what the engine
//! reads back out of it.
//!
//! WebP is a container change, not a quality change, so every case here is about
//! pixels: the bytes the encoder writes decode to the pixels they came from, the
//! recorded size share is the boundary the pass uses, and the delivered asset is
//! addressed by the bytes it stores. The engine-backed case at the end runs the
//! whole chain and skips itself unless `TDSHEEP_FORGE_GODOT_LIB` names a built
//! library.

use image::{Rgba, RgbaImage};
use tdsheep_forge::compile::map::MapAssetFormat;
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::optimize::format::{encode_webp, smaller};
use tdsheep_forge::optimize::measure::acceptable;
use tdsheep_forge::optimize::palette::{decode_png, encode_png};
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::{MAXIMUM_FORMAT_SIZE, OptimizeOptions};

mod support;

/// Returns a texture with flat artwork, an edge and a transparent margin.
fn texture(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        if x < 3 || y < 3 || x + 3 >= width || y + 3 >= height {
            // Color under a fully transparent pixel is invisible, and the
            // encoder is expected to carry it anyway: a lossless codec reproduces
            // its input, not an approximation of it.
            return Rgba([(x % 251) as u8, (y % 241) as u8, 7, 0]);
        }
        if (x + y) % 2 == 0 {
            Rgba([180, 60, 60, 255])
        } else {
            Rgba([20, 120, 90, 128])
        }
    })
}

#[test]
fn a_lossless_webp_holds_the_pixels_it_encoded() {
    // The pass replaces an encoding, so the decoded pixels have to be the encoded
    // ones — every pixel, coverage and the invisible color included.
    let pixels = texture(96, 72);
    let webp = encode_webp(&pixels, "fixture").expect("the candidate is encoded");
    let decoded = decode_webp(&webp);
    assert_eq!(decoded.dimensions(), pixels.dimensions());
    assert_eq!(decoded.as_raw(), pixels.as_raw());
    // Encoding the same pixels again produces the same bytes, which is what makes
    // the size the pass measures a property of the artwork.
    assert_eq!(
        webp,
        encode_webp(&pixels, "fixture").expect("the candidate is encoded")
    );
}

#[test]
fn the_size_gate_measures_the_bytes_the_delivery_publishes() {
    // The recorded rule compares the two containers on the same pixels, and the
    // numbers it compares are the encoded sizes: a decoded pixel count decides
    // nothing about what a build costs.
    let pixels = texture(64, 64);
    let png = encode_png(&pixels, "fixture").expect("the PNG is encoded");
    let webp = encode_webp(&pixels, "fixture").expect("the WebP is encoded");
    assert_eq!(
        decode_png(&png, "fixture").expect("it decodes").as_raw(),
        pixels.as_raw()
    );
    assert_eq!(
        smaller(webp.len() as u64, png.len() as u64),
        webp.len() * 10 < png.len() * 9
    );
    assert!(
        smaller(webp.len() as u64, png.len() as u64),
        "a lossless WebP of {} bytes against {} is what this pass exists for",
        webp.len(),
        png.len()
    );
}

#[test]
fn only_a_much_smaller_webp_replaces_the_png_it_encodes() {
    // The recorded rule is a share of the PNG, strictly below it.
    assert!(smaller(89, 100));
    assert!(!smaller(90, 100));
    assert!(!smaller(99, 100));
    assert_eq!(MAXIMUM_FORMAT_SIZE, 0.90);
    // A PNG that stores no bytes has no size to improve on.
    assert!(!smaller(0, 0));
}

#[test]
fn flat_artwork_is_what_the_gate_is_for() {
    // A flat fill is the extreme case the recorded rule is written for: the same
    // pixels in the other container are a fraction of the size. It is also the
    // artwork the size passes leave alone, so a candidate here is a real offer.
    let flat = RgbaImage::from_pixel(256, 256, Rgba([180, 60, 60, 255]));
    let png = encode_png(&flat, "fixture").expect("the PNG is encoded");
    let webp = encode_webp(&flat, "fixture").expect("the WebP is encoded");
    assert!(smaller(webp.len() as u64, png.len() as u64));
    assert_eq!(decode_webp(&webp).as_raw(), flat.as_raw());
}

#[test]
fn the_engine_re_reads_the_stored_webp_and_keeps_only_what_passes() {
    let _engine = ENGINE.lock().unwrap_or_else(|error| error.into_inner());
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The fixture stores a flat PNG: the palette pass is offered it and refuses
    // it, and the format pass is handed the PNG it converts. The chain runs with a
    // maximum zoom at which the recorded density rule demands full density, so the
    // stored pixels reach the format pass untouched.
    let mut plan = support::stored_png_plan("m1");
    let options = OptimizeOptions::new(4.0);
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    assert_eq!(
        report
            .passes
            .iter()
            .map(|row| row.pass.as_str())
            .collect::<Vec<_>>(),
        vec![
            "00-baseline",
            "01-unused-prune",
            "02-shared",
            "03-geometry",
            "04-resolution",
            "05-crop",
            "06-coverage",
            "07-palette",
            "08-format",
            "03-tiles",
            "04-gpu-compression"
        ]
    );
    let formatted = report.changes.iter().find_map(|change| match change {
        Change::Formatted {
            asset,
            format,
            error,
            bytes,
            previous_bytes,
        } => Some((
            asset.clone(),
            format.clone(),
            *error,
            *bytes,
            *previous_bytes,
        )),
        _ => None,
    });
    let (asset, format, error, bytes, previous_bytes) =
        formatted.expect("the fixture's flat PNG is stored as WebP");
    assert_eq!(format, MapAssetFormat::Webp.extension());
    assert!(asset.ends_with(&format!(".{format}")), "{asset}");
    // The recorded size relation, and the recorded gates re-checked on what the
    // engine decoded: coverage included, which is the limit a compressed
    // candidate is measured against.
    assert!(smaller(bytes, previous_bytes));
    assert!(acceptable(&error, &options.gates, true), "{error:?}");
    assert_eq!(error.rmse, 0.0, "a lossless codec reproduces its pixels");

    // The plan holds the candidate that was measured, addressed by its own bytes,
    // with the geometry of the asset it replaced.
    let after = plan
        .assets
        .first()
        .cloned()
        .expect("the plan holds one asset");
    let stored = after.raster.as_ref().expect("the asset stores pixels");
    assert_eq!(after.format, MapAssetFormat::Webp);
    assert_eq!(after.key, support::digest(stored));
    assert_eq!(stored.len() as u64, bytes);
    assert_eq!(after.bounds, original.bounds);
    assert_eq!(after.raster_scale, original.raster_scale);
    assert_eq!(after.svg, original.svg);
    // The WebP the delivery publishes decodes to the PNG the pass replaced.
    let replaced = original.raster.as_ref().expect("the fixture stores pixels");
    assert_eq!(
        decode_webp(stored).as_raw(),
        decode_png(replaced, "fixture")
            .expect("the PNG decodes")
            .as_raw()
    );
}

#[test]
fn a_vector_map_is_left_alone_by_both_passes() {
    let _engine = ENGINE.lock().unwrap_or_else(|error| error.into_inner());
    let Some((tools, directory)) = tools() else {
        return;
    };
    // A plan of markup assets is what the corpus delivers: neither pass may
    // rasterise a symbol to save bytes, because the raster of a symbol is larger
    // than the symbol. The engine still runs the chain, and nothing is offered.
    let mut plan = support::background_map("m1");
    let report = pipeline::run(
        &mut plan,
        &tools,
        ROOT_NAMESPACE,
        &OptimizeOptions::new(4.0),
        &directory,
    )
    .expect("the chain runs");
    assert!(
        !report.changes.iter().any(|change| matches!(
            change,
            Change::Palette { .. }
                | Change::PaletteRejected { .. }
                | Change::Formatted { .. }
                | Change::FormatRejected { .. }
        )),
        "{:?}",
        report.changes
    );
    // Nothing in the plan stores pixels: a vector symbol stays vector, whatever the
    // earlier passes made of it.
    for asset in &plan.assets {
        assert_eq!(asset.format, MapAssetFormat::Svg);
        assert!(asset.raster.is_none());
    }
}

#[test]
fn a_baked_asset_carries_the_bytes_the_delivery_publishes() {
    let _engine = ENGINE.lock().unwrap_or_else(|error| error.into_inner());
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The compiler leaves a bake's markup to the delivery, so the plan describes a
    // PNG the delivery will write without carrying it. The chain resolves those
    // bytes before it measures anything, which is what makes the delivery's raster
    // assets visible to both passes: the asset is offered, and what it is offered
    // is measured against the very bytes the delivery publishes.
    let mut plan = support::baked_map("m1");
    let bake = plan
        .assets
        .iter()
        .position(|asset| asset.format == MapAssetFormat::Png)
        .expect("the fixture bakes one asset");
    assert!(plan.assets[bake].raster.is_none());
    let report = pipeline::run(
        &mut plan,
        &tools,
        ROOT_NAMESPACE,
        &OptimizeOptions::new(4.0),
        &directory,
    )
    .expect("the chain runs");

    let offered = report.changes.iter().any(|change| {
        matches!(
            change,
            Change::Palette { .. }
                | Change::Formatted { .. }
                | Change::PaletteRejected { .. }
                | Change::FormatRejected { .. }
        )
    });
    assert!(
        offered,
        "the bake was offered no candidate: {:?}",
        report.changes
    );
    for asset in &plan.assets {
        if asset.format.is_raster() {
            assert!(
                support::stored_bytes(asset).is_some(),
                "a raster asset must carry the bytes it publishes"
            );
        } else {
            assert!(asset.raster.is_none(), "a vector asset stays vector");
        }
    }
}

/// Returns the pixels one stored WebP holds.
fn decode_webp(webp: &[u8]) -> RgbaImage {
    image::load_from_memory_with_format(webp, image::ImageFormat::WebP)
        .expect("the stored WebP decodes")
        .into_rgba8()
}

/// Serializes the engine-backed cases.
///
/// A chain runs the engine as a subprocess, and several imports of one machine's
/// projects at once wedge it, so the cases that run one take this lock in turn.
static ENGINE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Returns the engine tools, or nothing when no library was built.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-format-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}
