//! The geometry pass: what a document splits into, what the recorded rules
//! refuse, and what the chain does with a real candidate.
//!
//! The analysis is pure, so every rule is asserted on the typed geometry the
//! compiler retains: a silhouette keeps its raster runs around its polygons in
//! paint order, a hole, a stroke and an unsupported command all refuse the
//! document, and a contour is only a polygon when it is one simple outline of a
//! solid fill with enough area. The engine-backed cases at the end run the whole
//! chain over a synthetic map and skip themselves unless
//! `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use framewright::core::color::Color;
use framewright::core::geometry::Point;
use framewright::shape::{Command, DrawPath, FillStyle, Winding};
use image::{Rgba, RgbaImage};
use tdsheep_forge::compile::map::{AssetGeometry, PlanPart};
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::delivery::map::{SYMBOLS_DIRECTORY, asset_spec, sprite_transform};
use tdsheep_forge::optimize::geometry::{
    Part, covered_area, geometry_parts, passes, polygon, polygon_area, within_detail_budget,
};
use tdsheep_forge::optimize::measure::{Gates, ImageError};
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::{CURVE_TOLERANCE, MAXIMUM_DETAIL_AREA, OptimizeOptions};

mod support;

/// Returns the geometry of one big solid square, which is one polygon part.
fn square() -> AssetGeometry {
    support::geometry(vec![support::filled(
        &[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]],
        Color::new(180, 60, 60, 255),
    )])
}

/// Returns the geometry of one closed contour of `segments` straight edges.
///
/// The vertices sit on a circle in order, so the contour is convex: the only
/// rule it can break is the number of commands.
fn many_edges(segments: usize) -> AssetGeometry {
    let mut points = Vec::new();
    for step in 0..segments {
        let angle = std::f64::consts::TAU * step as f64 / segments as f64;
        points.push([80.0 + 60.0 * angle.cos(), 80.0 + 60.0 * angle.sin()]);
    }
    support::geometry(vec![support::filled(&points, Color::new(32, 64, 32, 255))])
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
    let parts = geometry_parts(&square(), 2.0).expect("a solid square is a candidate");
    assert_eq!(parts.parts.len(), 1);
    assert_eq!(parts.details(), 0);
    assert_eq!(
        points(&parts.parts[0]),
        vec![[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]]
    );
    assert_eq!(
        color(&parts.parts[0]),
        [180.0 / 255.0, 60.0 / 255.0, 60.0 / 255.0, 1.0]
    );
}

#[test]
fn a_silhouette_keeps_its_raster_runs_in_paint_order() {
    // A gradient run, one polygon, then a stroked run: the parts are the three
    // runs in the order the source drew them, and the raster runs carry their
    // own elements while the polygon carries its points.
    let silhouette = support::geometry(vec![
        support::gradient(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]),
        support::filled(
            &[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]],
            Color::new(180, 60, 60, 255),
        ),
        support::stroked(&[[20.0, 20.0], [30.0, 20.0]], Color::new(32, 32, 32, 255)),
    ]);
    let parts =
        geometry_parts(&silhouette, 2.0).expect("a gradient run, a polygon and a stroke are parts");
    assert_eq!(parts.parts.len(), 3);
    assert_eq!(parts.details(), 2);
    match &parts.parts[0] {
        Part::Raster { elements, .. } => {
            let body = elements.concat();
            assert!(body.contains("url(#g0)"), "{body}");
        }
        Part::Polygon { .. } => panic!("the gradient path is not a polygon"),
    }
    assert!(matches!(parts.parts[1], Part::Polygon { .. }));
    match &parts.parts[2] {
        Part::Raster { elements, .. } => {
            let body = elements.concat();
            assert!(body.contains("stroke=\"#202020\""), "{body}");
        }
        Part::Polygon { .. } => panic!("a stroked path is not a polygon"),
    }
    // Every part is rebuilt with the document's own header and definitions, so
    // a delivered part declares exactly what the source declared.
    let rebuilt = parts.document("M0 0 L1 1 Z");
    assert!(rebuilt.starts_with("<svg xmlns="), "{rebuilt}");
    assert!(rebuilt.contains("viewBox=\"0 0 160 160\""), "{rebuilt}");
    assert!(
        rebuilt.contains("width=\"320\" height=\"320\""),
        "{rebuilt}"
    );
    assert!(rebuilt.ends_with("M0 0 L1 1 Z</svg>\n"), "{rebuilt}");
    assert!(!parts.defs.is_empty());
}

#[test]
fn a_hole_leaves_the_document_rasterized() {
    // Two subpaths are a contour with a hole, and this pass never invents hole
    // topology: the path stays a raster part, and a document with no polygon
    // part at all is not a candidate.
    let mut commands = support::contour(&[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]]);
    commands.extend(support::contour(&[
        [40.0, 40.0],
        [120.0, 40.0],
        [120.0, 120.0],
        [40.0, 120.0],
    ]));
    let holed = support::geometry(vec![DrawPath::Fill {
        style: FillStyle::Solid(Color::new(180, 60, 60, 255)),
        commands,
        winding: Winding::EvenOdd,
    }]);
    assert!(geometry_parts(&holed, 2.0).is_none());
}

#[test]
fn a_contour_with_too_many_commands_is_not_a_polygon() {
    // A contour of sixty edges is one closed simple outline of a solid fill, but
    // it carries more commands than the recorded limit: a scene would spend more
    // geometry on it than the texture it replaces is worth, so it stays raster
    // and a document with no polygon part at all is not a candidate.
    assert!(geometry_parts(&many_edges(60), 2.0).is_none());
    // At the recorded limit it is a polygon: forty edges is inside the bound.
    let parts = geometry_parts(&many_edges(40), 2.0).expect("a forty-edge contour is a polygon");
    assert_eq!(parts.parts.len(), 1);
    assert!(matches!(parts.parts[0], Part::Polygon { .. }));
}

#[test]
fn the_recorded_limit_counts_the_implicitly_closing_letter() {
    // The recorded limit counts the command letters the markup carries, and a
    // fill contour is implicitly closed: a forty-six-edge contour carries one
    // `M`, forty-five `L`s and the closing `Z`, which is exactly the bound. One
    // more edge is over it, so the count is the markup's and not the typed
    // model's.
    let parts = geometry_parts(&many_edges(46), 2.0).expect("the bound is inclusive");
    assert!(matches!(parts.parts[0], Part::Polygon { .. }));
    assert!(geometry_parts(&many_edges(47), 2.0).is_none());
}

#[test]
fn a_document_that_draws_nothing_is_refused() {
    // A geometry whose paths all draw nothing has no polygon to offer, so the
    // document is not a candidate at all.
    let empty = support::geometry(Vec::new());
    assert!(empty.paths.is_empty());
    assert!(geometry_parts(&empty, 2.0).is_none());
}

#[test]
fn more_parts_than_the_recorded_limit_is_refused() {
    // Twelve polygons are the most drawing parts the recorded rule spends on one
    // document; a thirteenth costs more draw calls than the artwork is worth.
    let build = |count: usize| {
        let mut paths = Vec::new();
        for step in 0..count {
            let x = step as f64 * 4.0;
            paths.push(support::filled(
                &[[x, 0.0], [x + 79.0, 0.0], [x + 79.0, 79.0], [x, 79.0]],
                Color::new(180, 60, 60, 255),
            ));
        }
        support::geometry(paths)
    };
    let twelve = geometry_parts(&build(12), 2.0).expect("twelve parts are within the limit");
    assert_eq!(twelve.parts.len(), 12);
    assert_eq!(twelve.details(), 0);
    assert!(geometry_parts(&build(13), 2.0).is_none());
}

#[test]
fn a_polygon_needs_enough_area_and_a_solid_color() {
    // A twelve-unit square covers 144 units where the recorded rules ask for at
    // least 5000, so it stays a raster part beside the square that qualifies.
    let small = support::geometry(vec![
        support::filled(
            &[[20.0, 20.0], [32.0, 20.0], [32.0, 32.0], [20.0, 32.0]],
            Color::new(32, 192, 32, 255),
        ),
        support::filled(
            &[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]],
            Color::new(180, 60, 60, 255),
        ),
    ]);
    let parts = geometry_parts(&small, 2.0).expect("the square is still a candidate");
    assert_eq!(parts.parts.len(), 2);
    assert_eq!(parts.details(), 1);
    assert!(matches!(parts.parts[0], Part::Raster { .. }));

    // A gradient fill is not a solid color, so it can never become a fill.
    let outline = &[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]];
    let shaded = support::geometry(vec![
        support::gradient(outline),
        support::filled(outline, Color::new(180, 60, 60, 255)),
    ]);
    let parts = geometry_parts(&shaded, 2.0).expect("the filled square is a candidate");
    assert_eq!(parts.parts.len(), 2);
    assert!(matches!(parts.parts[0], Part::Raster { .. }));
}

#[test]
fn a_polygon_is_one_simple_contour_of_lines_and_quadratics() {
    let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
    assert!(polygon(&support::contour(&square)).is_some());
    let quadratic = vec![
        Command::MoveTo(Point::new(0.0, 0.0)),
        Command::Quadratic {
            control: Point::new(5.0, 0.0),
            to: Point::new(10.0, 0.0),
        },
        Command::LineTo(Point::new(10.0, 10.0)),
        Command::Quadratic {
            control: Point::new(5.0, 10.0),
            to: Point::new(0.0, 10.0),
        },
    ];
    assert!(polygon(&quadratic).is_some());
    // Repeats collapse, and the closing repeat is dropped.
    let repeated = [
        [0.0, 0.0],
        [0.0, 0.0],
        [10.0, 0.0],
        [10.0, 10.0],
        [0.0, 10.0],
    ];
    assert_eq!(
        polygon(&support::contour(&repeated))
            .expect("repeated points collapse")
            .len(),
        4
    );
    // A second subpath is a hole, and this pass never invents hole topology.
    let mut hole = support::contour(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]);
    hole.extend(support::contour(&[[4.0, 4.0], [5.0, 4.0], [5.0, 5.0]]));
    assert!(polygon(&hole).is_none());
    // A cubic is refused rather than approximated: the recorded rule flattens
    // quadratics and nothing else.
    let cubic = vec![
        Command::MoveTo(Point::new(0.0, 0.0)),
        Command::LineTo(Point::new(10.0, 0.0)),
        Command::Cubic {
            control_a: Point::new(10.0, 10.0),
            control_b: Point::new(0.0, 10.0),
            to: Point::new(0.0, 0.0),
        },
    ];
    assert!(polygon(&cubic).is_none());
    // A contour shorter than three points is not a polygon.
    let two = vec![
        Command::MoveTo(Point::new(0.0, 0.0)),
        Command::LineTo(Point::new(10.0, 0.0)),
    ];
    assert!(polygon(&two).is_none());
}

#[test]
fn too_many_points_and_self_intersection_are_refused() {
    let mut crowded = vec![[0.0, 0.0]];
    for step in 1..=1030 {
        crowded.push([f64::from(step), (step % 7) as f64]);
    }
    assert!(
        polygon(&support::contour(&crowded)).is_none(),
        "a contour with more than the recorded number of points is refused"
    );
    // A bow tie crosses itself, so its triangulation would not be its outline.
    let bow_tie = [[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]];
    assert!(polygon(&support::contour(&bow_tie)).is_none());
    let bow = polygon(&support::contour(&bow_tie));
    assert_eq!(bow, None);
}

#[test]
fn quadratics_are_flattened_within_the_recorded_tolerance() {
    let from: [f64; 2] = [0.0, 0.0];
    let control: [f64; 2] = [80.0, 120.0];
    let to: [f64; 2] = [160.0, 0.0];
    let commands = vec![
        Command::MoveTo(Point::new(from[0] as f32, from[1] as f32)),
        Command::Quadratic {
            control: Point::new(control[0] as f32, control[1] as f32),
            to: Point::new(to[0] as f32, to[1] as f32),
        },
        Command::LineTo(Point::new(to[0] as f32, to[1] as f32)),
    ];
    let flattened = polygon(&commands).expect("a quadratic contour is a polygon");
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
fn a_polygon_carries_the_fill_color_the_markup_carries() {
    // The channels are exactly the hex digits the markup writes for a color.
    let opaque = support::geometry(vec![support::filled(
        &[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]],
        Color::new(180, 60, 60, 255),
    )]);
    let parts = geometry_parts(&opaque, 2.0).expect("a solid square is a candidate");
    assert_eq!(
        color(&parts.parts[0]),
        [180.0 / 255.0, 60.0 / 255.0, 60.0 / 255.0, 1.0]
    );

    // The alpha is the `fill-opacity` decimal the markup writes for a fill that
    // is not opaque, which is the number this pass has always delivered.
    let faded = support::geometry(vec![support::filled(
        &[[0.0, 0.0], [160.0, 0.0], [160.0, 160.0], [0.0, 160.0]],
        Color::new(180, 60, 60, 128),
    )]);
    let parts = geometry_parts(&faded, 2.0).expect("a translucent square is still a candidate");
    assert_eq!(color(&parts.parts[0])[3], 0.5019608);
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
fn an_asset_without_retained_geometry_is_left_alone() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    // The fixture square with the geometry the compiler retains dropped: a bake,
    // a tile, a coverage plane and stored pixels all look exactly like this, and
    // their markup is never taken apart.
    let mut plan = support::background_map("m1");
    let original = plan
        .assets
        .first()
        .cloned()
        .expect("the fixture draws one asset");
    assert!(
        original.geometry.is_some(),
        "the fixture retains its geometry"
    );
    for asset in &mut plan.assets {
        asset.geometry = None;
    }
    let options = OptimizeOptions::new(3.0);
    let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
        .expect("the chain runs");
    assert!(
        !report.changes.iter().any(|change| matches!(
            change,
            Change::Geometry { .. } | Change::GeometryRejected { .. }
        )),
        "{:?}",
        report.changes
    );
    let row = report
        .passes
        .iter()
        .find(|row| row.pass == "03-geometry")
        .expect("the geometry pass reports a row");
    assert_eq!((row.accepted, row.rejected, row.changed_assets), (0, 0, 0));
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
