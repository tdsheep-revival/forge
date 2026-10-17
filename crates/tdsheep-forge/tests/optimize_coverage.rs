//! The coverage pass: which artwork it reduces, what it delivers instead, and
//! what the recorded rule refuses.
//!
//! The rule reads two things — the document's own fills and the pixels the
//! engine imported for it — so it is asserted on both: a document of one solid
//! fill is offered, a document that paints with a gradient or a stroke is not,
//! and the delivered plane is the coverage of every texel with the color beside
//! it. The engine-backed cases at the end run the whole chain over a synthetic
//! map and skip themselves unless `TDSHEEP_FORGE_GODOT_LIB` names a built
//! library.

use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::delivery::map::{SYMBOLS_DIRECTORY, asset_spec};
use tdsheep_forge::optimize::OptimizeOptions;
use tdsheep_forge::optimize::geometry::solid_fill;
use tdsheep_forge::optimize::measure::ImageError;
use tdsheep_forge::optimize::pipeline::{self, Change};

mod support;

/// Returns one generated document with the recorded header and `body`.
fn document(view: [f32; 4], body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" \
         viewBox=\"{} {} {} {}\">{body}</svg>\n",
        view[2] * 2.0,
        view[3] * 2.0,
        view[0],
        view[1],
        view[2],
        view[3],
    )
}

/// Returns the recorded fill of one path element.
fn path(data: &str, fill: &str) -> String {
    format!("<path d=\"{data}\" fill=\"{fill}\" fill-rule=\"nonzero\" />")
}

#[test]
fn only_a_document_of_one_solid_fill_is_offered() {
    let square = path("M0 0 L160 0 L160 160 L0 160 Z", "#b43c3c");
    let one = document([0.0, 0.0, 160.0, 160.0], &square);
    assert_eq!(
        solid_fill(&one),
        Some([180.0 / 255.0, 60.0 / 255.0, 60.0 / 255.0, 1.0])
    );

    // The same color twice is still one color, and a path's own opacity is part
    // of the coverage rather than part of the color the plane is drawn in.
    let two = document([0.0, 0.0, 160.0, 160.0], &format!("{square}{square}"));
    assert_eq!(solid_fill(&two), solid_fill(&one));
    let faded = document(
        [0.0, 0.0, 160.0, 160.0],
        &format!(
            "{}{}",
            square,
            path("M20 20 L30 20 L30 30 L20 30 Z", "#b43c3c").replace(
                "fill-rule=\"nonzero\"",
                "fill-rule=\"nonzero\" fill-opacity=\"0.5\""
            ),
        ),
    );
    assert_eq!(solid_fill(&faded), solid_fill(&one));

    // A second color, a gradient, a stroke or a document this analysis cannot
    // read is not one color, and none of them is ever reduced.
    let cases = [
        document(
            [0.0, 0.0, 160.0, 160.0],
            &format!("{square}{}", path("M0 0 L10 0 L10 10 Z", "#000000")),
        ),
        document(
            [0.0, 0.0, 160.0, 160.0],
            &format!(
                "<defs><linearGradient id=\"g0\"><stop offset=\"0\" \
                 stop-color=\"#ffffff\" /></linearGradient></defs>{}",
                path("M0 0 L160 0 L160 160 L0 160 Z", "url(#g0)")
            ),
        ),
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<path d=\"M0 0 L160 160\" fill=\"none\" stroke=\"#b43c3c\" stroke-width=\"4\" />",
        ),
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<g opacity=\"0.5\"><path d=\"M0 0 L160 0 L160 160 L0 160 Z\" \
             fill=\"#b43c3c\" /></g>",
        ),
        String::from("<svg width=\"1\" height=\"1\"><path d=\"M0 0 Z\" /></svg>"),
        document([0.0, 0.0, 160.0, 160.0], ""),
    ];
    for markup in cases {
        assert_eq!(solid_fill(&markup), None, "the rule accepted {markup}");
    }
}

/// Returns the engine tools, or nothing when no library was built.
///
/// Every call gets its own staging directory: two engine-backed tests in one
/// binary would otherwise share a staging root, and the first one's cleanup would
/// delete the project the second is still measuring in.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-coverage-{}-{sequence}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

/// Returns the coverage change one chain reported, with its measurement.
fn reduced(report: &pipeline::OptimizeReport) -> Option<([f64; 4], ImageError)> {
    report.changes.iter().find_map(|change| match change {
        Change::Coverage { color, error, .. } => Some((*color, *error)),
        _ => None,
    })
}

#[test]
fn a_flat_backdrop_becomes_one_color_and_a_coverage_plane() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let mut plan = support::flat_map("m1");
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    let Some((color, error)) = reduced(&report) else {
        panic!("the fixture was not reduced: {:?}", report.changes);
    };
    assert_eq!(
        color,
        [180.0 / 255.0, 60.0 / 255.0, 60.0 / 255.0, 1.0],
        "the plane is drawn in the color the markup declares"
    );
    // The candidate is the same artwork, so its measurement is exact: the color
    // is the declared one and the coverage is the coverage the engine reported.
    assert!(error.rmse <= 1e-9, "{error:?}");
    assert!(error.alpha_rmse <= 1e-9, "{error:?}");

    // The asset is delivered as pixels now, and it carries the color the
    // delivered sprite is drawn with.
    let asset = plan
        .assets
        .first()
        .expect("the plan still draws the artwork");
    assert_ne!(asset.key, original.key);
    assert_eq!(asset.format.extension(), "png");
    assert_eq!(asset.coverage_color, Some(color));
    assert_eq!(asset.bounds, original.bounds);
    assert_eq!(asset.raster_scale, original.raster_scale);
    assert!(asset.raster.is_some(), "the plane is stored, not baked");

    // The plane is one eight-bit mask texel per source texel, which is what makes
    // the reduction a saving at all, and the job carries the color it draws in.
    let plane = asset.raster.as_deref().expect("the plane is stored");
    let decoded = image::load_from_memory_with_format(plane, image::ImageFormat::Png)
        .expect("the plane decodes")
        .into_luma8();
    // Two boxes 206 units apart: the canvas is their union at the recorded
    // raster scale of two pixels per unit, and the plane is one byte per texel.
    assert_eq!(decoded.dimensions(), (412, 412));
    assert_eq!(
        u64::try_from(decoded.as_raw().len()).expect("a length"),
        u64::from(decoded.width()) * u64::from(decoded.height())
    );
    let spec = asset_spec(
        asset,
        &format!(
            "{ROOT_NAMESPACE}/maps/m1/{SYMBOLS_DIRECTORY}/{}.png",
            asset.key
        ),
    );
    assert_eq!(spec.coverage_color, Some(color));
    assert!(spec.raster.is_some(), "the job carries the plane");

    // The color passes come after it and leave its pixels alone.
    let later = report
        .passes
        .iter()
        .filter(|row| row.pass == "07-palette" || row.pass == "08-format")
        .map(|row| (row.accepted, row.rejected, row.changed_assets))
        .collect::<Vec<(u64, u64, u64)>>();
    assert_eq!(later, vec![(0, 0, 0), (0, 0, 0)]);
}

#[test]
fn artwork_that_is_not_one_color_is_left_alone() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    // A gradient is not one color, whatever a rendering of it looks like; the
    // recorded rule asks both the markup and the engine's own pixels.
    let mut plan = support::gradient_map("m1");
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");
    assert!(
        report
            .changes
            .iter()
            .all(|change| !matches!(change, Change::Coverage { .. })),
        "{:?}",
        report.changes
    );
    let asset = plan.assets.first().expect("the plan draws the artwork");
    assert_eq!(asset.coverage_color, None);
    assert_eq!(asset.format.extension(), "svg");
}

#[test]
fn the_reduction_is_recorded_once_and_costs_one_byte_per_texel() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let mut plan = support::flat_map("m1");
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");
    assert_eq!(
        report
            .changes
            .iter()
            .filter(|change| matches!(change, Change::Coverage { .. }))
            .count(),
        1
    );
    let row = report
        .passes
        .iter()
        .find(|row| row.pass == "06-coverage")
        .expect("the pass reports a row");
    assert_eq!((row.changed_assets, row.accepted, row.rejected), (1, 1, 0));
    // A plane is a quarter of the texture it replaces, and the journal says so:
    // the pass reports one byte per texel where every other asset reports four.
    let before = report.estimated_image_bytes_before;
    let after = report.estimated_image_bytes_after;
    let texels = 412_u64 * 412;
    assert!(before >= texels * 4, "{before} against {texels}");
    assert!(
        after <= before - texels * 3,
        "the plane released less than it should: {before} -> {after}"
    );
    assert_eq!(plan.diagnostics.unique_svg_count, 0);
    assert_eq!(plan.diagnostics.unique_png_count, 1);
    assert_eq!(
        plan.diagnostics
            .optimization
            .as_ref()
            .map(|row| row.passes.len()),
        Some(report.passes.len())
    );
}
