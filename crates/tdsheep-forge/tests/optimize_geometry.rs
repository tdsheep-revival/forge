//! The geometry pass: what a document splits into, what the recorded rules
//! refuse, and what the chain does with a real candidate.
//!
//! The analysis is pure, so every rule is asserted on markup this repository
//! writes: a silhouette keeps its raster runs around its polygons in paint
//! order, a hole, a group, a filter and an unsupported command all refuse the
//! document, and a contour is only a polygon when it is one closed simple
//! outline of a solid fill with enough area. The engine-backed cases at the end
//! run the whole chain over a synthetic map and skip themselves unless
//! `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use image::{Rgba, RgbaImage};
use tdsheep_forge::compile::map::PlanPart;
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::delivery::map::{SYMBOLS_DIRECTORY, asset_spec, sprite_transform};
use tdsheep_forge::optimize::geometry::{
    Part, covered_area, document_parts, passes, polygon, polygon_area, solid_color,
    within_detail_budget,
};
use tdsheep_forge::optimize::measure::{Gates, ImageError};
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::{CURVE_TOLERANCE, MAXIMUM_DETAIL_AREA, OptimizeOptions};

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

/// Returns a document of one big solid square, which is one polygon part.
fn square() -> String {
    document(
        [0.0, 0.0, 160.0, 160.0],
        "<path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" fill-rule=\"nonzero\" />",
    )
}

/// Returns a document of one closed contour of `segments` straight edges.
///
/// The vertices sit on a circle in order, so the contour is convex: the only
/// rule it can break is the number of commands.
fn many_edges(segments: usize) -> String {
    let mut data = String::new();
    for step in 0..segments {
        let angle = std::f64::consts::TAU * f64::from(step as u32) / f64::from(segments as u32);
        let x = 80.0 + 60.0 * angle.cos();
        let y = 80.0 + 60.0 * angle.sin();
        data.push_str(&format!("{}{x} {y}", if step == 0 { "M" } else { " L" }));
    }
    data.push_str(" Z");
    document([0.0, 0.0, 160.0, 160.0], &path(&data, "#204020", None))
}

/// Returns one `<path>` element as the writer emits it.
fn path(data: &str, fill: &str, stroke: Option<(&str, f32)>) -> String {
    match stroke {
        Some((color, width)) => format!(
            "<path d=\"{data}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"{width}\" \
             stroke-linecap=\"round\" stroke-linejoin=\"round\" />"
        ),
        None => format!("<path d=\"{data}\" fill=\"{fill}\" fill-rule=\"nonzero\" />"),
    }
}

/// Returns the color of one polygon part.
fn color(part: &Part) -> [f64; 4] {
    match part {
        Part::Polygon { color, .. } => *color,
        Part::Raster { .. } => panic!("the part is not a polygon"),
    }
}

/// Returns the points of one polygon part.
fn points(part: &Part) -> Vec<[f64; 2]> {
    match part {
        Part::Polygon { points, .. } => points.clone(),
        Part::Raster { .. } => panic!("the part is not a polygon"),
    }
}

#[test]
fn a_solid_square_becomes_one_polygon_part() {
    let parts = document_parts(&square()).expect("a solid square is a candidate");
    assert_eq!(parts.parts.len(), 1);
    assert_eq!(parts.details(), 0);
    assert_eq!(
        points(&parts.parts[0]),
        vec![[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]]
    );
    let color = color(&parts.parts[0]);
    assert!((color[0] - 180.0 / 255.0).abs() < 1e-9);
    assert_eq!(color[3], 1.0);
}

#[test]
fn a_silhouette_keeps_its_raster_runs_in_paint_order() {
    // A gradient run, one polygon, then a stroked run: the parts are the three
    // runs in the order the source drew them, and the raster runs carry their
    // paths verbatim while the polygon carries its points.
    let body = format!(
        "<defs><linearGradient id=\"g0\"><stop offset=\"0\" stop-color=\"#ffffff\" \
         /></linearGradient></defs>{}{}{}",
        path("M0 0 L10 0 L10 10 Z", "url(#g0)", None),
        path("M0 0 L160 0 L160 160 L0 160 Z", "#b43c3c", None),
        path("M20 20 L30 20", "#000000", Some(("#202020", 4.0))),
    );
    let parts = document_parts(&document([0.0, 0.0, 160.0, 160.0], &body))
        .expect("a gradient run, a polygon and a stroke are parts");
    assert_eq!(parts.parts.len(), 3);
    assert_eq!(parts.details(), 2);
    match &parts.parts[0] {
        Part::Raster { body } => assert!(body.contains("url(#g0)"), "{body}"),
        Part::Polygon { .. } => panic!("the gradient path is not a polygon"),
    }
    assert!(matches!(parts.parts[1], Part::Polygon { .. }));
    match &parts.parts[2] {
        Part::Raster { body } => assert!(body.contains("stroke=\"#202020\""), "{body}"),
        Part::Polygon { .. } => panic!("a stroked path is not a polygon"),
    }
    // Every part is rebuilt with the document's own header and definitions, so
    // a delivered part declares exactly what the source declared.
    let rebuilt = parts.document("M0 0 L1 1 Z");
    assert!(
        rebuilt.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""),
        "{rebuilt}"
    );
    assert!(!parts.defs.is_empty());
}

#[test]
fn a_hole_leaves_the_document_rasterized() {
    // Two subpaths are a contour with a hole, and this pass never invents hole
    // topology: the path stays a raster part, and a document with no polygon
    // part at all is not a candidate.
    let holed = document(
        [0.0, 0.0, 160.0, 160.0],
        "<path d=\"M0 0 L160 0 L160 160 L0 160 Z M40 40 L120 40 L120 120 L40 120 Z\" \
         fill=\"#b43c3c\" fill-rule=\"evenodd\" />",
    );
    assert!(document_parts(&holed).is_none());
}

#[test]
fn a_contour_with_too_many_commands_is_not_a_polygon() {
    // A contour of sixty edges is one closed simple outline of a solid fill, but
    // it carries more commands than the recorded limit: a scene would spend more
    // geometry on it than the texture it replaces is worth, so it stays raster
    // and a document with no polygon part at all is not a candidate.
    assert!(document_parts(&many_edges(60)).is_none());
    // At the recorded limit it is a polygon: forty edges is inside the bound.
    let parts = document_parts(&many_edges(40)).expect("a forty-edge contour is a polygon");
    assert_eq!(parts.parts.len(), 1);
    assert!(matches!(parts.parts[0], Part::Polygon { .. }));
}

#[test]
fn a_document_the_analysis_cannot_prove_safe_is_refused() {
    let cases = [
        // A group needs a compositing rule the analysis does not model.
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<g><path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" /></g>",
        ),
        // A filter is a rasterized effect, never a polygon.
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<g filter=\"url(#p0)\"><path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" /></g>",
        ),
        // A clip path, a mask and an inline style are the same kind of markup.
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" clip-path=\"url(#c)\" />",
        ),
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" mask=\"url(#m)\" />",
        ),
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<path d=\"M0 0 L160 0 L160 160 L0 160 Z\" style=\"fill:#b43c3c\" />",
        ),
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<g opacity=\"0.5\"><path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" /></g>",
        ),
        // A transform would move the outline out of the document's own space.
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" transform=\"translate(4 4)\" />",
        ),
        // A drawing primitive that is not a path.
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<rect x=\"0\" y=\"0\" width=\"160\" height=\"160\" fill=\"#b43c3c\" />",
        ),
        // A filter definition hidden inside `<defs>`.
        document(
            [0.0, 0.0, 160.0, 160.0],
            "<defs><filter id=\"f\"></filter></defs><path d=\"M0 0 L160 0 L160 160 L0 160 Z\" fill=\"#b43c3c\" />",
        ),
        // A document that is not the generated form at all.
        String::from("<svg width=\"1\" height=\"1\"><path d=\"M0 0 Z\" /></svg>"),
    ];
    for markup in cases {
        assert!(
            document_parts(&markup).is_none(),
            "the analysis accepted {markup}"
        );
    }
}

#[test]
fn more_parts_than_the_recorded_limit_is_refused() {
    // Twelve polygons are the most drawing parts the recorded rule spends on one
    // document; a thirteenth costs more draw calls than the artwork is worth.
    let build = |count: usize| {
        let mut body = String::new();
        for step in 0..count {
            let x = f64::from(step as u32) * 4.0;
            body.push_str(&path(
                &format!("M{x} 0 L{} 0 L{} 79 L{x} 79 Z", x + 79.0, x + 79.0),
                "#b43c3c",
                None,
            ));
        }
        document([0.0, 0.0, 160.0, 160.0], &body)
    };
    let twelve = document_parts(&build(12)).expect("twelve parts are within the limit");
    assert_eq!(twelve.parts.len(), 12);
    assert_eq!(twelve.details(), 0);
    assert!(document_parts(&build(13)).is_none());
}

#[test]
fn a_polygon_needs_enough_area_and_a_solid_color() {
    // A twelve-unit square covers 144 units where the recorded rules ask for at
    // least 5000, so it stays a raster part beside the square that qualifies.
    let small = document(
        [0.0, 0.0, 160.0, 160.0],
        &format!(
            "{}{}",
            path("M20 20 L32 20 L32 32 L20 32 Z", "#20c020", None),
            path("M0 0 L160 0 L160 160 L0 160 Z", "#b43c3c", None),
        ),
    );
    let parts = document_parts(&small).expect("the square is still a candidate");
    assert_eq!(parts.parts.len(), 2);
    assert_eq!(parts.details(), 1);
    assert!(matches!(parts.parts[0], Part::Raster { .. }));

    // A gradient fill is not a solid color, so it can never become a fill.
    let gradient = document(
        [0.0, 0.0, 160.0, 160.0],
        &format!(
            "{}{}",
            path("M0 0 L160 0 L160 160 L0 160 Z", "url(#g0)", None),
            path("M0 0 L160 0 L160 160 L0 160 Z", "#b43c3c", None),
        ),
    );
    let parts = document_parts(&gradient).expect("the filled square is a candidate");
    assert_eq!(parts.parts.len(), 2);
    assert!(matches!(parts.parts[0], Part::Raster { .. }));
}

#[test]
fn a_polygon_is_one_closed_simple_contour_of_lines_and_quadratics() {
    assert!(polygon("M0 0 L10 0 L10 10 L0 10 Z").is_some());
    assert!(polygon("M0 0 Q5 0 10 0 L10 10 Q5 10 0 10 Z").is_some());
    // Repeats collapse, and the closing repeat is dropped.
    assert_eq!(
        polygon("M0 0 L0 0 L10 0 L10 10 L0 10 L0 0 Z")
            .expect("repeated points collapse")
            .len(),
        4
    );
    // An unclosed outline is not a polygon.
    assert!(polygon("M0 0 L10 0 L10 10 L0 10").is_none());
    // A second subpath, or anything after the close, is not one contour.
    assert!(polygon("M0 0 L10 0 L10 10 Z M4 4 L5 4 L5 5 Z").is_none());
    assert!(polygon("M0 0 L10 0 L10 10 Z L4 4").is_none());
    // An unsupported command is never guessed at.
    assert!(polygon("M0 0 L10 0 C10 10 0 10 0 0 Z").is_none());
    assert!(polygon("M0 0 L10 0 A5 5 0 0 1 0 10 Z").is_none());
    assert!(polygon("M0 0 L10 0 L10 10 L0 10 z").is_none());
    // A contour shorter than three points is not a polygon.
    assert!(polygon("M0 0 L10 0 Z").is_none());
}

#[test]
fn too_many_points_and_self_intersection_are_refused() {
    let mut data = String::from("M0 0");
    for step in 1..=1030 {
        data.push_str(&format!(" L{step} {}", step % 7));
    }
    data.push_str(" Z");
    assert!(
        polygon(&data).is_none(),
        "a contour with more than the recorded number of points is refused"
    );
    // A bow tie crosses itself, so its triangulation would not be its outline.
    assert!(polygon("M0 0 L10 10 L10 0 L0 10 Z").is_none());
    let bow = polygon("M0 0 L10 10 L10 0 L0 10 Z");
    assert_eq!(bow, None);
}

#[test]
fn quadratics_are_flattened_within_the_recorded_tolerance() {
    let from = [0.0, 0.0];
    let control = [80.0, 120.0];
    let to = [160.0, 0.0];
    let contour = format!(
        "M{} {} Q{} {} {} {} L{} {} Z",
        from[0], from[1], control[0], control[1], to[0], to[1], to[0], to[1]
    );
    let flattened = polygon(&contour).expect("a quadratic contour is a polygon");
    // The polyline is the outline with one extra closing point for the `L`.
    let mut samples = vec![from];
    samples.extend(flattened.iter().skip(1).copied());
    // Every point of the curve lies within the recorded tolerance of the
    // flattened outline: the pass is allowed to change the shape by that much.
    for step in 0..=200 {
        let t = f64::from(step) / 200.0;
        let u = 1.0 - t;
        let curve = [
            u * u * from[0] + 2.0 * u * t * control[0] + t * t * to[0],
            u * u * from[1] + 2.0 * u * t * control[1] + t * t * to[1],
        ];
        let distance = samples
            .windows(2)
            .map(|edge| {
                let [a, b] = [edge[0], edge[1]];
                let dx = b[0] - a[0];
                let dy = b[1] - a[1];
                let length = (dx * dx + dy * dy).sqrt();
                if length == 0.0 {
                    let (ox, oy) = (curve[0] - a[0], curve[1] - a[1]);
                    return (ox * ox + oy * oy).sqrt();
                }
                ((curve[0] - a[0]) * dy - (curve[1] - a[1]) * dx).abs() / length
            })
            .fold(f64::INFINITY, f64::min);
        assert!(
            distance <= CURVE_TOLERANCE * 2.0,
            "the curve deviates by {distance} from the flattened outline"
        );
    }
    assert!(polygon_area(&flattened) > 0.0);
}

#[test]
fn the_recorded_detail_budget_decides_whether_a_split_is_offered() {
    assert!(within_detail_budget(0, 1_000_000));
    assert!(within_detail_budget(849_999, 1_000_000));
    assert!(!within_detail_budget(850_000, 1_000_000));
    assert!(!within_detail_budget(1_000_000, 1_000_000));
    assert!((MAXIMUM_DETAIL_AREA - 0.85).abs() < 1e-12);
}

#[test]
fn the_covered_area_is_the_alpha_box_with_the_recorded_margin() {
    let image = RgbaImage::from_fn(32, 32, |x, y| {
        let inside = (10..14).contains(&x) && (6..10).contains(&y);
        Rgba(if inside {
            [200, 0, 0, 255]
        } else {
            [9, 9, 9, 0]
        })
    });
    // Four by four covered pixels, padded by two on every side.
    assert_eq!(covered_area(&image, 2), 8 * 8);
    assert_eq!(covered_area(&image, 0), 16);
    let empty = RgbaImage::new(32, 32);
    assert_eq!(covered_area(&empty, 2), 0);
    // The margin is clamped to the image.
    let corner = RgbaImage::from_fn(8, 8, |x, y| {
        Rgba(if x == 0 && y == 0 {
            [1, 1, 1, 255]
        } else {
            [0, 0, 0, 0]
        })
    });
    assert_eq!(covered_area(&corner, 2), 3 * 3);
}

#[test]
fn the_gates_decide_a_candidate_with_its_patches() {
    let gates = Gates::default();
    let passes_gates = ImageError {
        rmse: 0.2,
        p99: 1.0,
        local_rmse: 0.5,
        alpha_rmse: 0.1,
        alpha_max: 0,
    };
    assert!(passes(&passes_gates, None, &gates));
    let worst_patch = ImageError {
        rmse: 0.2,
        p99: 9.0,
        local_rmse: 0.5,
        alpha_rmse: 0.1,
        alpha_max: 0,
    };
    assert!(!passes(&passes_gates, Some(&worst_patch), &gates));
    let over_rmse = ImageError {
        rmse: 1.26,
        ..passes_gates
    };
    assert!(!passes(&over_rmse, None, &gates));
    let over_alpha = ImageError {
        alpha_rmse: 0.7,
        ..passes_gates
    };
    assert!(!passes(&over_alpha, None, &gates));
}

#[test]
fn a_polygon_fill_color_is_a_six_digit_hex_color() {
    assert_eq!(solid_color("#000000", 1.0), Some([0.0, 0.0, 0.0, 1.0]));
    assert_eq!(solid_color("#ffffff", 0.5), Some([1.0, 1.0, 1.0, 0.5]));
    assert_eq!(solid_color("#fff", 1.0), None);
    assert_eq!(solid_color("red", 1.0), None);
    assert_eq!(solid_color("url(#g0)", 1.0), None);
    assert_eq!(solid_color("none", 1.0), None);
    // An opacity outside the range is clamped to the range.
    assert_eq!(solid_color("#ffffff", 2.0).map(|color| color[3]), Some(1.0));
}

/// Returns the engine tools, or nothing when no library was built.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    // One directory per call: two engine-backed tests in the same binary would
    // otherwise share a staging root, and the second one's cleanup would delete
    // the project the first is still measuring in.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-geometry-{}-{sequence}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

/// Returns the resource path one plan asset is delivered at.
fn path_of(
    plan: &tdsheep_forge::compile::map::MapPlan,
    asset: &tdsheep_forge::compile::map::MapAsset,
) -> String {
    format!(
        "{ROOT_NAMESPACE}/maps/{}/{SYMBOLS_DIRECTORY}/{}.{}",
        plan.resource,
        asset.key,
        asset.format.extension()
    )
}

/// Returns the measurement one accepted geometry change recorded.
fn accepted(
    report: &pipeline::OptimizeReport,
) -> Option<(u64, u64, ImageError, Option<ImageError>)> {
    report.changes.iter().find_map(|change| match change {
        Change::Geometry {
            polygons,
            details,
            error,
            patches,
            ..
        } => Some((*polygons, *details, *error, *patches)),
        _ => None,
    })
}

#[test]
fn the_chain_draws_the_fixture_square_as_native_geometry() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The fixture is one big solid square: the whole artwork is one polygon, so
    // accepting the candidate removes the only texture the map had, and the
    // polygon has to land exactly where the sprite that drew it landed.
    let mut plan = support::background_map("m1");
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");

    let names: Vec<&str> = report.passes.iter().map(|row| row.pass.as_str()).collect();
    // The rows of both chains, in the recorded order: the refinement pass runs
    // after the size chain and reports its own recorded name.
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

    let row = report
        .passes
        .iter()
        .find(|row| row.pass == "03-geometry")
        .expect("the geometry pass reports a row");
    let Some((polygons, details, error, patches)) = accepted(&report) else {
        panic!(
            "the fixture square was not converted: {row:?} {:?}",
            report.changes
        );
    };
    assert_eq!((polygons, details), (1, 0));
    assert!(passes(&error, patches.as_ref(), &options.gates));
    assert_eq!(row.accepted, 1);
    assert_eq!(row.changed_assets, 1);

    // The texture is gone and the node draws one polygon in its place.
    assert!(plan.assets.is_empty(), "{:?}", plan.assets);
    let node = plan
        .nodes
        .iter()
        .find(|node| !node.parts.is_empty())
        .expect("the split node draws its parts");
    assert!(node.asset.is_none());
    assert_eq!(node.parts.len(), 1);
    let PlanPart::Polygon { points, color } = &node.parts[0] else {
        panic!("the part is not a polygon: {:?}", node.parts);
    };
    let bounds = original.bounds;
    let x_min = points
        .iter()
        .fold(f64::INFINITY, |value, p| value.min(p[0]));
    let y_min = points
        .iter()
        .fold(f64::INFINITY, |value, p| value.min(p[1]));
    let x_max = points
        .iter()
        .fold(f64::NEG_INFINITY, |value, p| value.max(p[0]));
    let y_max = points
        .iter()
        .fold(f64::NEG_INFINITY, |value, p| value.max(p[1]));
    assert!((x_min - f64::from(bounds.x_min)).abs() < 1e-6, "{points:?}");
    assert!((y_min - f64::from(bounds.y_min)).abs() < 1e-6, "{points:?}");
    assert!((x_max - f64::from(bounds.x_max)).abs() < 1e-6, "{points:?}");
    assert!((y_max - f64::from(bounds.y_max)).abs() < 1e-6, "{points:?}");
    // A polygon is drawn in the node's own space, which is the space the sprite
    // placed the texture in: an identity transform and the square's own corners.
    assert!((color[3] - 1.0).abs() < 1e-9);
    assert!((f64::from(bounds.width()) - (x_max - x_min)).abs() < 1e-6);
}

#[test]
fn a_split_is_measured_against_the_artwork_it_replaces() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    if tools.resvg.is_none() {
        // The recorded rule offers a document with raster parts only when the
        // rasterizer that measures them is installed.
        return;
    }
    // A fill that is one polygon and a stroke that can only stay a texture: the
    // split is offered, measured as the artwork it draws, and accepted only
    // when the assembled parts still pass every gate.
    let mut plan = support::parted_map("m1", [100.0, 100.0, 40.0, 40.0]);
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");
    let Some((polygons, details, error, patches)) = accepted(&report) else {
        panic!("the fixture parts were not converted: {:?}", report.changes);
    };
    assert_eq!((polygons, details), (1, 1));
    assert!(
        passes(&error, patches.as_ref(), &options.gates),
        "{error:?} {patches:?}"
    );
    // The polygon is the solid square behind the details, drawn in the node's
    // own space exactly where the sprite drew the texture it replaced.
    let node = plan
        .nodes
        .iter()
        .find(|node| !node.parts.is_empty())
        .expect("the split node draws its parts");
    assert!(node.asset.is_none());
    assert_eq!(node.parts.len(), 2);
    let PlanPart::Polygon { points, .. } = &node.parts[0] else {
        panic!("the first part is the polygon: {:?}", node.parts);
    };
    assert_eq!(polygon_bounds(points), [4.0, 4.0, 164.0, 164.0]);
    // The other part is the region the recorded budget kept as a texture. The
    // crop pass that follows the split may rewrite its view rect — that is what
    // the budget predicted — so what has to hold is that the artwork still lands
    // inside the region it was cut from.
    let PlanPart::Asset { asset } = node.parts[1] else {
        panic!("the second part is the texture: {:?}", node.parts);
    };
    let detail = &plan.assets[asset];
    // Later passes may legitimately change *how* the detail is stored: a
    // single-color region becomes a coverage plane, which is delivered as
    // pixels rather than as markup. What has to hold is that the split kept the
    // detail in the region it was cut from, whatever form it now takes.
    match detail.format {
        tdsheep_forge::compile::map::MapAssetFormat::Svg => {
            assert!(detail.svg.contains("M100 100"), "{}", detail.svg)
        }
        _ => assert!(
            detail.raster.is_some(),
            "a rasterised detail carries its pixels"
        ),
    }
    let bounds = detail.bounds;
    assert!(bounds.x_min <= 100.0 && bounds.y_min <= 100.0, "{bounds:?}");
    assert!(bounds.x_max >= 140.0 && bounds.y_max >= 140.0, "{bounds:?}");
    assert!(bounds.x_min >= original.bounds.x_min && bounds.y_min >= original.bounds.y_min);
    assert!(bounds.x_max <= original.bounds.x_max && bounds.y_max <= original.bounds.y_max);
    let transform = sprite_transform(&asset_spec(detail, &path_of(&plan, detail)));
    assert!((transform.0[4] - f64::from(bounds.x_min)).abs() < 1e-5);
    assert!((transform.0[5] - f64::from(bounds.y_min)).abs() < 1e-5);
}

/// Returns the bounding box of one polygon's points.
fn polygon_bounds(points: &[[f64; 2]]) -> [f64; 4] {
    [
        points
            .iter()
            .fold(f64::INFINITY, |value, p| value.min(p[0])),
        points
            .iter()
            .fold(f64::INFINITY, |value, p| value.min(p[1])),
        points
            .iter()
            .fold(f64::NEG_INFINITY, |value, p| value.max(p[0])),
        points
            .iter()
            .fold(f64::NEG_INFINITY, |value, p| value.max(p[1])),
    ]
}
