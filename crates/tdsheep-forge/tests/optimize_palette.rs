//! The palette pass: what a palette is trained on, what a quantized texture
//! keeps, and which recorded rules decide whether it is applied.
//!
//! The palette is built from a texture's own pixels, so each case here states the
//! pixels it quantizes and asserts what came out: the same output twice, coverage
//! copied bit for bit, color nobody can see failing no gate, and the recorded
//! gates accepted at their own boundary. The engine-backed case at the end runs
//! the whole chain and skips itself unless `TDSHEEP_FORGE_GODOT_LIB` names a
//! built library.

use image::{Rgba, RgbaImage};
use tdsheep_forge::compile::map::MapAssetFormat;
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::delivery::map::{asset_spec, sprite_transform};
use tdsheep_forge::optimize::measure::{CoveragePlane, Gates, ImageError, ImageErrorReference};
use tdsheep_forge::optimize::palette::{
    carries_gradient, decode_png, encode_png, passes, quantized, smaller, trained_palette,
};
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::{
    MAXIMUM_PALETTE_SIZE, OptimizeOptions, PALETTE_COLORS, PALETTE_P99, PALETTE_RMSE, stored_pixels,
};

mod support;

/// Returns a texture of flat bands, edges and a transparent margin.
///
/// The artwork is what the pass exists for: a few colors, hard edges, and a
/// border nobody draws.
fn texture(width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_fn(width, height, |x, y| {
        if x < 2 || y < 2 || x + 2 >= width || y + 2 >= height {
            return Rgba([0, 0, 0, 0]);
        }
        let band = (y - 2) * 3 / (height - 4).max(1);
        let shade = (x + y) % 3;
        match band {
            0 => Rgba([200 + shade as u8, 40, 30, 255]),
            1 => Rgba([30, 160 + shade as u8, 60, 200]),
            _ => Rgba([40, 60, 190 + shade as u8, 120]),
        }
    })
}

#[test]
fn a_palette_is_the_same_palette_every_run() {
    // The quantizer is deterministic and runs single-threaded, so two runs over
    // the same pixels produce the same entries, the same mapping and the same
    // stored bytes.
    let pixels = texture(96, 72);
    let first = quantized(
        &pixels,
        trained_palette(&pixels).expect("the texture trains a palette"),
    )
    .expect("the texture is quantized");
    let second = quantized(
        &pixels,
        trained_palette(&pixels).expect("the texture trains a palette"),
    )
    .expect("the texture is quantized");
    assert_eq!(first.as_raw(), second.as_raw());
    let first_png = encode_png(&first, "fixture").expect("the candidate is encoded");
    let second_png = encode_png(&second, "fixture").expect("the candidate is encoded");
    assert_eq!(first_png, second_png);
    // The stored size the recorded gate compares is the size of these bytes.
    assert_eq!(
        first_png.len() as u64,
        encode_png(&first, "fixture")
            .expect("the candidate is encoded")
            .len() as u64
    );
}

#[test]
fn a_palette_holds_the_recorded_number_of_colors_and_keeps_the_coverage() {
    let pixels = texture(96, 72);
    let palette = trained_palette(&pixels).expect("the texture trains a palette");
    assert!(palette.len() <= usize::from(PALETTE_COLORS));
    let quantized = quantized(&pixels, palette).expect("the texture is quantized");
    assert_eq!(quantized.dimensions(), pixels.dimensions());
    for (source, target) in pixels.pixels().zip(quantized.pixels()) {
        // The source coverage is what the candidate covers: quantization changes
        // color and nothing else.
        assert_eq!(source.0[3], target.0[3], "coverage changed");
    }
    // The decoded pixels are the encoded ones, so what the size gate measured is
    // what the engine imports.
    let png = encode_png(&quantized, "fixture").expect("the candidate is encoded");
    let decoded = decode_png(&png, "fixture").expect("the candidate decodes");
    assert_eq!(decoded.as_raw(), quantized.as_raw());
}

#[test]
fn a_texture_nobody_can_see_trains_no_palette() {
    let pixels = RgbaImage::from_pixel(64, 64, Rgba([10, 20, 30, 0]));
    assert!(trained_palette(&pixels).is_none());
}

#[test]
fn color_under_a_transparent_pixel_does_not_move_any_gate() {
    // The invisible half of each image carries RGB nobody can see. Every gate
    // compares the premultiplied composites, so the images measure the same
    // whatever is stored there.
    let invisible = RgbaImage::from_pixel(32, 32, Rgba([255, 0, 0, 0]));
    let other = RgbaImage::from_pixel(32, 32, Rgba([0, 255, 0, 0]));
    let reference =
        ImageErrorReference::new(&invisible, Some(&CoveragePlane::from_alpha(&invisible)))
            .expect("a reference is prepared");
    let error = reference
        .compare(&other, Some(&CoveragePlane::from_alpha(&other)))
        .expect("the images are compared");
    assert_eq!(error.rmse, 0.0);
    assert_eq!(error.p99, 0.0);
    assert!(passes(&error, &Gates::default()));
    // A palette therefore may put any entry there, and the pass measures it on
    // the composites rather than on the stored color.
    let mut quantized = invisible.clone();
    for pixel in quantized.pixels_mut() {
        *pixel = Rgba([7, 8, 9, 0]);
    }
    let error = reference
        .compare(&quantized, Some(&CoveragePlane::from_alpha(&quantized)))
        .expect("the images are compared");
    assert_eq!(error.rmse, 0.0);
}

#[test]
fn a_candidate_is_refused_by_every_recorded_palette_gate() {
    let gates = Gates::default();
    let inside = ImageError {
        rmse: PALETTE_RMSE - 0.01,
        p99: PALETTE_P99 - 0.01,
        local_rmse: 3.0,
        alpha_rmse: gates.alpha_rmse - 0.01,
        alpha_max: 0,
    };
    assert!(passes(&inside, &gates));
    for error in [
        // The recorded boundary is inclusive: exactly the recorded value passes.
        ImageError {
            rmse: PALETTE_RMSE,
            ..inside
        },
        ImageError {
            p99: PALETTE_P99,
            ..inside
        },
    ] {
        assert!(passes(&error, &gates), "{error:?} is inside the gates");
    }
    for error in [
        ImageError {
            rmse: PALETTE_RMSE + 0.01,
            ..inside
        },
        ImageError {
            p99: PALETTE_P99 + 0.01,
            ..inside
        },
        // A coverage the source did not have is a refused candidate whatever the
        // color measured.
        ImageError {
            alpha_rmse: gates.alpha_rmse + 0.01,
            ..inside
        },
    ] {
        assert!(!passes(&error, &gates), "{error:?} is outside the gates");
    }
}

#[test]
fn only_a_smaller_png_replaces_the_texture_it_encodes() {
    // The recorded rule is a share of the size a candidate compares against.
    assert!(smaller(94, 100));
    assert!(!smaller(95, 100));
    assert!(!smaller(100, 100));
    assert!(smaller(1, 1000));
    // A texture that stores no bytes has no size to improve on.
    assert!(!smaller(0, 0));
    assert_eq!(MAXIMUM_PALETTE_SIZE, 0.95);
}

#[test]
fn gradient_artwork_is_kept_at_its_own_encoding() {
    // A gradient is a ramp, and a palette turns a ramp into bands; the recorded
    // rule keeps such an asset out of the pass entirely.
    assert!(carries_gradient(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><defs><linearGradient id=\"g0\">\
         </linearGradient></defs><path fill=\"url(#g0)\" d=\"M0 0 L1 1 Z\" /></svg>\n"
    ));
    assert!(carries_gradient(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><defs><radialGradient id=\"g0\">\
         </radialGradient></defs><path fill=\"url(#g0)\" d=\"M0 0 L1 1 Z\" /></svg>\n"
    ));
    assert!(!carries_gradient(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><path fill=\"#ffffff\" \
         d=\"M0 0 L1 1 Z\" /></svg>\n"
    ));
    // A baked group's markup references its clip path, its mask and its filter.
    // Those are geometry, not a ramp, and the artwork they clip is what a palette
    // is for.
    assert!(!carries_gradient(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><defs><clipPath id=\"c0\">\
         <path d=\"M0 0 L1 0 L1 1 Z\" /></clipPath></defs><g clip-path=\"url(#c0)\">\
         <path fill=\"#ffffff\" d=\"M0 0 L1 1 Z\" /></g></svg>\n"
    ));
}

#[test]
fn a_quantized_texture_draws_where_the_texture_it_replaces_did() {
    // The candidate keeps the asset's bounds and raster scale, so the sprite that
    // draws it takes the same transform: a palette never moves artwork.
    let mut plan = support::background_map("m1");
    let asset = plan
        .assets
        .first_mut()
        .expect("the fixture draws one asset")
        .clone();
    let path = String::from("res://framewright/maps/m1/symbols/fixture.svg");
    let before = sprite_transform(&asset_spec(&asset, &path));

    let mut stored = asset.clone();
    stored.format = MapAssetFormat::Png;
    stored.raster = Some(vec![1, 2, 3]);
    let after = sprite_transform(&asset_spec(&stored, &path));
    assert_eq!(after.0, before.0);
}

#[test]
fn a_vector_symbol_is_never_offered_to_either_pass() {
    // Both passes replace bytes the delivery already holds as pixels. A scalable
    // asset is markup: a raster of it would be a larger delivery for the same
    // artwork, so it is never a candidate and is never rasterised by a pass.
    let plan = support::background_map("m1");
    let asset = plan.assets.first().expect("the fixture draws one asset");
    assert_eq!(asset.format, MapAssetFormat::Svg);
    assert!(asset.raster.is_none());
    assert_eq!(stored_pixels(asset), None);

    let stored = support::stored_png_plan("m1");
    let asset = stored.assets.first().expect("the fixture draws one asset");
    assert_eq!(stored_pixels(asset), asset.raster.as_deref());
}

#[test]
fn an_accepted_candidate_is_smaller_than_the_file_it_replaces() {
    let _engine = ENGINE.lock().unwrap_or_else(|error| error.into_inner());
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The fixture stores a PNG whose invisible color is noise, so the palette the
    // pass trains on the visible fill is exact and the candidate is a fraction of
    // the file it replaces. The chain runs with a maximum zoom at which the density
    // rule demands full density, so the stored pixels reach the palette pass as they
    // are.
    let mut plan = support::palette_candidate_plan("m1");
    let options = OptimizeOptions::new(4.0);
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    let before = original
        .raster
        .as_ref()
        .expect("the fixture stores pixels")
        .len();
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
    let accepted = report.changes.iter().find_map(|change| match change {
        Change::Palette {
            colors,
            error,
            bytes,
            previous_bytes,
            ..
        } => Some((*colors, *error, *bytes, *previous_bytes)),
        _ => None,
    });
    let (colors, error, bytes, previous_bytes) =
        accepted.expect("the fixture's raster is quantized");
    assert_eq!(colors, PALETTE_COLORS);
    assert!(passes(&error, &options.gates), "{error:?}");
    // The comparison is against the bytes the delivery publishes, and the accepted
    // candidate is really smaller than them.
    assert_eq!(previous_bytes, before as u64);
    assert!(smaller(bytes, previous_bytes));
    assert_eq!(error.alpha_rmse, 0.0, "the source coverage is kept exactly");

    // The plan holds what was measured, addressed by its own bytes, with the
    // geometry of the asset it replaced — and it never grew.
    let after = plan
        .assets
        .first()
        .cloned()
        .expect("the plan holds one asset");
    let stored = after.raster.as_ref().expect("the asset stores pixels");
    assert_eq!(after.key, support::digest(stored));
    assert!(
        stored.len() < before,
        "the delivered bytes grew: {} against {before}",
        stored.len()
    );
    assert_eq!(after.bounds, original.bounds);
    assert_eq!(after.raster_scale, original.raster_scale);
    assert_eq!(after.svg, original.svg);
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
        "tdsheep-forge-optimize-palette-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}
