//! The density pass: which factor the recorded rule chooses, what a candidate
//! declares, and what the plan compensates for.
//!
//! The rule's cases are the artwork's retained geometry, which the pass reads
//! directly, so each test states the classification it expects — broad, stroked,
//! gradient, complex — and the factor that follows from it. The compensation is
//! asserted against the delivery's own sprite rule, so a reduced texture that
//! drew the artwork somewhere else would fail here rather than in a rendered
//! scene. The engine-backed case at the end runs the whole chain and skips itself
//! unless `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use framewright::core::color::Color;
use framewright::core::geometry::Rect;
use tdsheep_forge::compile::map::{AssetGeometry, MapAsset};
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::delivery::map::{SYMBOLS_DIRECTORY, asset_spec, sprite_transform};
use tdsheep_forge::optimize::measure::{Gates, ImageError};
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::resolution::{density_factor, passes, reduced_markup};
use tdsheep_forge::optimize::{DENSITY_FACTORS, MINIMUM_DENSITY, OptimizeOptions, svg_header};

mod support;

/// Returns one generated document whose markup draws `body`.
fn document(body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"100\" \
         viewBox=\"0 0 100 50\">{body}</svg>\n"
    )
}

/// Returns artwork of one plain filled path, which the rule calls broad.
fn broad() -> AssetGeometry {
    support::geometry(vec![support::filled(
        &[[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0]],
        Color::new(255, 255, 255, 255),
    )])
}

/// Returns artwork with a stroked path, which the rule keeps dense.
fn stroked() -> AssetGeometry {
    support::geometry(vec![support::stroked(
        &[[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0]],
        Color::new(0, 0, 0, 255),
    )])
}

/// Returns artwork with a gradient fill, which the rule keeps dense.
fn gradient() -> AssetGeometry {
    support::geometry(vec![support::gradient(&[
        [0.0, 0.0],
        [100.0, 0.0],
        [100.0, 50.0],
        [0.0, 50.0],
    ])])
}

/// Returns artwork whose outlines carry more commands than the rule allows.
fn complex() -> AssetGeometry {
    let mut points = vec![[0.0, 0.0]];
    for step in 1..=120 {
        points.push([f64::from(step), f64::from(step)]);
    }
    support::geometry(vec![support::filled(
        &points,
        Color::new(255, 255, 255, 255),
    )])
}

#[test]
fn broad_artwork_is_reduced_to_the_density_its_use_demands() {
    // Half the texels cover broad artwork at a placement scale of one, so the
    // smallest recorded factor that covers it is three quarters.
    assert_eq!(density_factor(&broad(), 1.0, 3.0), Some(0.75));
    assert_eq!(density_factor(&broad(), 0.5, 3.0), Some(0.5));
    assert_eq!(density_factor(&broad(), 0.2, 3.0), Some(0.25));
}

#[test]
fn artwork_that_is_drawn_large_keeps_its_density() {
    // A placement that is magnified needs at least the texels it already has.
    assert_eq!(density_factor(&broad(), 1.34, 3.0), None);
    assert_eq!(density_factor(&broad(), 2.0, 3.0), None);
    assert_eq!(density_factor(&complex(), 1.0, 3.0), None);
}

#[test]
fn sharp_gradient_and_complex_artwork_is_kept_denser() {
    // Detailed artwork needs its full density unless it is placed well below its
    // own size.
    assert_eq!(density_factor(&stroked(), 1.0, 3.0), None);
    assert_eq!(density_factor(&gradient(), 1.0, 3.0), None);
    assert_eq!(density_factor(&stroked(), 0.4, 3.0), Some(0.75));
}

#[test]
fn only_the_recorded_factors_are_ever_chosen() {
    let mut chosen = 0;
    for step in 0..=60 {
        let scale = f64::from(step) / 20.0;
        for markup in [broad(), stroked(), gradient(), complex()] {
            let Some(factor) = density_factor(&markup, scale, 3.0) else {
                continue;
            };
            chosen += 1;
            assert!(
                DENSITY_FACTORS.contains(&factor),
                "{factor} is not a recorded factor"
            );
            assert!(factor < MINIMUM_DENSITY);
        }
    }
    assert!(chosen > 0, "no factor was ever chosen");
}

#[test]
fn artwork_without_paths_is_never_classified() {
    // Artwork that draws nothing has no paths to classify, and it draws nothing
    // at any scale.
    assert_eq!(
        density_factor(&support::geometry(Vec::new()), 0.5, 3.0),
        None
    );
}

#[test]
fn a_candidate_declares_a_smaller_pixel_size_for_the_same_view_box() {
    // Rewriting a header is a markup step, so this fixture is the document the
    // writer emits for a plain filled rectangle.
    let markup = document(
        "<path d=\"M0 0 L100 0 L100 50 L0 50 Z\" fill=\"#ffffff\" fill-rule=\"nonzero\" />",
    );
    let before = svg_header(&markup).expect("the document is generated");
    let after = reduced_markup(&markup, 0.75).expect("the document is reduced");
    let reduced = svg_header(&after).expect("the reduced document is generated");
    assert_eq!(reduced.view, before.view);
    assert_eq!(reduced.width, before.width * 0.75);
    assert_eq!(reduced.height, before.height * 0.75);
    assert_eq!(reduced_markup("<svg/>", 0.5), None);
}

#[test]
fn a_reduced_asset_keeps_the_artwork_where_it_was() {
    let plan = support::background_map("m1");
    let asset = plan
        .assets
        .first()
        .expect("the fixture draws one asset")
        .clone();
    let path = String::from("res://framewright/maps/m1/symbols/fixture.svg");
    let before = asset_spec(&asset, &path);
    let declared_before = svg_header(&before.svg).expect("the fixture's markup is generated");

    let factor = 0.75;
    let mut reduced: MapAsset = asset.clone();
    reduced.svg = reduced_markup(&asset.svg, factor).expect("the fixture's markup is reduced");
    reduced.raster_scale *= factor;
    reduced.key = String::from("reduced");
    let after = asset_spec(&reduced, &path);
    let declared_after = svg_header(&after.svg).expect("the reduced markup is generated");

    // The drawn rectangle is the asset's view rect, so it is unchanged, and the
    // texture is smaller by exactly the factor.
    assert_eq!(drawn_rect(&after), drawn_rect(&before));
    assert_eq!(drawn_rect(&before), edge_rect(&asset.bounds));
    assert_eq!(declared_after.width, declared_before.width * factor as f32);
    assert_eq!(
        declared_after.height,
        declared_before.height * factor as f32
    );
    assert_eq!(transform(&after)[0], transform(&before)[0] / factor);
}

#[test]
fn a_fractional_factor_still_lands_the_artwork() {
    // Three quarters of 101 declared pixels is 75.75, which the markup declares
    // and the sprite compensates for; the drawn size is the view size either way,
    // and the plan's own bounds do not move.
    let asset = MapAsset {
        shared: false,
        key: String::from("fixture"),
        svg: String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"101\" height=\"51\" \
             viewBox=\"0.5 0.25 50.5 25.5\"><path d=\"M0 0 L100 0 L100 50 L0 50 Z\" \
             fill=\"#ffffff\" /></svg>\n",
        ),
        // This fixture is about rewriting a header, not about what the document
        // draws, so it carries no retained geometry.
        geometry: None,
        bounds: Rect::new(0.5, 0.25, 51.0, 25.75),
        raster: None,
        raster_scale: 2.0,
        format: tdsheep_forge::compile::map::MapAssetFormat::Svg,
        effect_kind: None,
        coverage_color: None,
        compression: None,
    };
    let path = String::from("res://framewright/maps/m1/symbols/fixture.svg");
    let before = asset_spec(&asset, &path);
    let mut reduced = asset.clone();
    reduced.svg = reduced_markup(&asset.svg, 0.75).expect("the markup is reduced");
    reduced.raster_scale *= 0.75;
    let after = asset_spec(&reduced, &path);
    let declared = svg_header(&after.svg).expect("the reduced markup is generated");

    assert_eq!(declared.width, 75.75);
    assert_eq!(declared.height, 38.25);
    assert_eq!(declared.view, [0.5, 0.25, 50.5, 25.5]);
    let drawn = transform(&after)[0] * f64::from(declared.width);
    let expected =
        f64::from(svg_header(&before.svg).expect("the markup").width) * transform(&before)[0];
    assert!(
        (drawn - expected).abs() < 1e-3,
        "{drawn} against {expected}"
    );
    assert_eq!(drawn_rect(&after), drawn_rect(&before));
}

#[test]
fn a_candidate_is_rejected_by_every_recorded_gate_it_breaks() {
    let gates = Gates::default();
    let inside = ImageError {
        rmse: 1.0,
        p99: 4.0,
        local_rmse: 2.0,
        alpha_rmse: 0.5,
        alpha_max: 1,
    };
    assert!(passes(&inside, None, &gates));
    for error in [
        ImageError {
            rmse: gates.rmse + 0.01,
            ..inside
        },
        ImageError {
            p99: gates.p99 + 0.01,
            ..inside
        },
        ImageError {
            local_rmse: gates.local_rmse + 0.01,
            ..inside
        },
        ImageError {
            alpha_rmse: gates.alpha_rmse + 0.01,
            ..inside
        },
    ] {
        assert!(!passes(&error, None, &gates), "{error:?}");
    }
    // The magnified detail patches have to pass as well, whatever the global
    // comparison measured.
    let patch = ImageError {
        local_rmse: gates.local_rmse + 0.01,
        ..inside
    };
    assert!(!passes(&inside, Some(&patch), &gates));
    assert!(passes(&inside, Some(&inside), &gates));
}

/// Returns the sprite transform one asset's spec carries.
fn transform(spec: &tdsheep_forge::export::AssetSpec) -> [f64; 6] {
    sprite_transform(spec).0
}

/// Returns the plan-space rectangle one asset's sprite covers.
fn drawn_rect(spec: &tdsheep_forge::export::AssetSpec) -> Rect {
    let transform = transform(spec);
    Rect::new(
        transform[4] as f32,
        transform[5] as f32,
        (transform[4] + spec.bounds[2]) as f32,
        (transform[5] + spec.bounds[3]) as f32,
    )
}

/// Returns one rectangle as the edges a comparison uses.
fn edge_rect(rect: &Rect) -> Rect {
    Rect::new(rect.x_min, rect.y_min, rect.x_max, rect.y_max)
}

/// Returns the engine tools, or nothing when no library was built.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-resolution-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

/// Returns the resource path one plan asset is delivered at.
fn path_of(plan: &tdsheep_forge::compile::map::MapPlan, asset: &MapAsset) -> String {
    format!(
        "{ROOT_NAMESPACE}/maps/{}/{SYMBOLS_DIRECTORY}/{}.{}",
        plan.resource,
        asset.key,
        asset.format.extension()
    )
}

#[test]
fn the_engine_measures_every_candidate_and_keeps_only_what_passes() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The fixture draws exactly one texture on the background layer — a gradient
    // the geometry and coverage passes leave alone — and places it at half
    // scale, which is what makes the recorded rule offer a density. The chain's
    // decision about that one texture is the whole test: the rule's factor is
    // applied with the compensation the plan carries, and every factor the pass
    // offered below it either passed the gates or was rejected and left nothing
    // behind.
    let mut plan = support::gradient_map("m1");
    let options = OptimizeOptions::new(3.0);
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    let declared = svg_header(&original.svg).expect("the fixture's markup is generated");
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    // Every implemented pass of both chains reports a row, in the recorded order.
    let names: Vec<&str> = report.passes.iter().map(|row| row.pass.as_str()).collect();
    assert_eq!(
        names,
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
    assert_eq!(
        plan.diagnostics
            .optimization
            .as_ref()
            .map(|summary| summary.passes.len()),
        Some(report.passes.len())
    );
    assert_eq!(report.assets_after, plan.assets.len());
    assert!(report.imported_texture_bytes_before > 0);
    assert_eq!(
        report.imported_texture_bytes_after,
        report
            .passes
            .last()
            .map(|row| row.imported_texture_bytes)
            .unwrap_or(0)
    );

    let held = plan
        .assets
        .first()
        .cloned()
        .expect("the plan holds one asset");
    let factors: Vec<f64> = report
        .changes
        .iter()
        .filter_map(|change| match change {
            Change::Reduced { factor, .. } | Change::Rejected { factor, .. } => Some(*factor),
            _ => None,
        })
        .collect();
    let accepted = report.changes.iter().find_map(|change| match change {
        Change::Reduced {
            factor,
            error,
            patches,
            ..
        } => Some((*factor, *error, *patches)),
        _ => None,
    });
    match accepted {
        Some((factor, error, patches)) => {
            // The accepted candidate passed the gates it was measured against,
            // its markup declares the reduced size, and the sprite that draws it
            // puts the artwork exactly where the compiler put it.
            assert!(passes(&error, patches.as_ref(), &options.gates));
            assert!(DENSITY_FACTORS.contains(&factor) && factor < MINIMUM_DENSITY);
            let reduced = svg_header(&held.svg).expect("the reduced markup is generated");
            assert_eq!(reduced.view, declared.view);
            assert!((reduced.width - declared.width * factor as f32).abs() < 1e-3);
            assert!((held.raster_scale - original.raster_scale * factor).abs() < 1e-9);
            let before = asset_spec(&original, &path_of(&plan, &original));
            let after = asset_spec(&held, &path_of(&plan, &held));
            assert_eq!(drawn_rect(&after), drawn_rect(&before));
        }
        None => {
            // Nothing passed: the plan holds the compiled texture unchanged, and
            // every trial was measured and reported as a rejection.
            assert!(!factors.is_empty(), "{report:?}");
            assert_eq!(held.key, original.key);
            assert_eq!(held.svg, original.svg);
            assert_eq!(held.raster_scale, original.raster_scale);
            assert_eq!(held.bounds, original.bounds);
        }
    }
}
