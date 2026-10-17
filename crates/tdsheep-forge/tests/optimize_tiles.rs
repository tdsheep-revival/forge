//! The tiling pass: what a texture is cut into, what the recorded rules refuse,
//! and what the chain does with a real candidate.
//!
//! The classification is pure, so the silhouette edges, the guard borders, the
//! holes inside solid areas and both region budgets are asserted on pixel
//! canvases this test builds: a cell is only ever a rectangle when the artwork
//! around it is that color too, and every other cell keeps its own tile. The
//! engine-backed cases at the end run the whole chain over a synthetic map and
//! skip themselves unless `TDSHEEP_FORGE_GODOT_LIB` names a built library.

use std::collections::BTreeSet;

use image::{Rgba, RgbaImage};
use tdsheep_forge::compile::map::PlanPart;
use tdsheep_forge::delivery::ROOT_NAMESPACE;
use tdsheep_forge::optimize::pipeline::{self, Change};
use tdsheep_forge::optimize::tiles::{Cell, Tiling, tiling};
use tdsheep_forge::optimize::{
    MAXIMUM_TILED_SHARE, OptimizeOptions, TILE_LIMIT, TILE_LIMIT_SIZE, TILE_PADDING,
};

mod support;

/// The opaque color most fixtures draw with.
const INK: [u8; 4] = [180, 60, 60, 255];

/// Returns a transparent canvas.
fn canvas(size: u32) -> RgbaImage {
    RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 0]))
}

/// Fills one rectangle of a canvas.
fn fill(image: &mut RgbaImage, x: u32, y: u32, width: u32, height: u32, color: [u8; 4]) {
    for y in y..(y + height).min(image.height()) {
        for x in x..(x + width).min(image.width()) {
            image.put_pixel(x, y, Rgba(color));
        }
    }
}

/// Returns everything the recorded rule chose, with no tile stored yet.
fn chosen(pixels: &RgbaImage, limit: i64) -> Option<Tiling> {
    tiling(pixels, limit, &BTreeSet::new())
}

/// Returns the cell of one tiling that covers `cell`.
fn cell_at(tiling: &Tiling, cell: [u32; 4]) -> &Cell {
    tiling
        .cells
        .iter()
        .find(|found| found.cell() == cell)
        .unwrap_or_else(|| panic!("no cell covers {cell:?}: {:?}", tiling.cells))
}

#[test]
fn a_canvas_of_one_color_becomes_one_rectangle() {
    // Every size could draw this canvas as rectangles of nothing, and the
    // recorded preference breaks that tie with the fewest parts: one rectangle
    // of the largest tile the canvas holds.
    let image = RgbaImage::from_pixel(512, 512, Rgba(INK));
    let tiling = chosen(&image, TILE_LIMIT).expect("a solid canvas is tiled");
    assert_eq!(tiling.size, 512, "the fewest parts win the tie");
    assert_eq!(tiling.parts, 1);
    assert_eq!(tiling.regions, 0);
    assert_eq!(tiling.tiled_pixels, 0, "a rectangle stores no texel");
    let Cell::Solid { cell, color } = &tiling.cells[0] else {
        panic!("the canvas is one rectangle: {:?}", tiling.cells);
    };
    assert_eq!(*cell, [0, 0, 512, 512]);
    assert!((color[0] - 180.0 / 255.0).abs() < 1e-9);
    assert_eq!(color[3], 1.0);
}

#[test]
fn a_canvas_that_draws_nothing_produces_no_part() {
    // The recorded rule counts a cell that covers nothing as no part at all, so
    // a texture of nothing but transparent texels is replaced by nothing.
    let tiling = chosen(&canvas(512), TILE_LIMIT).expect("a blank canvas is tiled");
    assert_eq!(tiling.parts, 0);
    assert!(tiling.cells.is_empty());
    assert_eq!(tiling.tiled_pixels, 0);
}

#[test]
fn the_guard_border_decides_which_cells_are_rectangles() {
    // A block whose own texels cover two cells in each direction: the cell that
    // is inside it everywhere is one color, and every cell whose guard border
    // reaches the block's edge keeps its own texture — that border is what the
    // scene would otherwise draw over its neighbor.
    let mut image = canvas(1024);
    fill(&mut image, 100, 100, 520, 520, INK);
    let tiling = chosen(&image, TILE_LIMIT).expect("a block is tiled");
    assert_eq!(tiling.size, 256);

    let inner = cell_at(&tiling, [256, 256, 256, 256]);
    let Cell::Solid { color, .. } = inner else {
        panic!("the covered cell is one rectangle: {inner:?}");
    };
    assert_eq!(color[3], 1.0);

    // The cell at the canvas corner is uniformly transparent in its own box, and
    // still not a rectangle: its guard border holds the block's corner.
    let Cell::Region {
        box_px,
        region,
        pixels,
        ..
    } = cell_at(&tiling, [0, 0, 256, 256])
    else {
        panic!("the corner keeps its own texture");
    };
    assert_eq!(*box_px, [0, 0, 258, 258]);
    assert_eq!(*region, [0, 0, 256, 256]);
    assert_eq!(pixels.dimensions(), (258, 258));
    assert_eq!(pixels.get_pixel(0, 0).0[3], 0, "the corner is transparent");
    assert_eq!(pixels.get_pixel(257, 257).0[3], 255, "the block is in it");

    // An interior region draws the cell inside its guard border, so two regions
    // never overlap and never leave a gap between them.
    let Cell::Region { box_px, region, .. } = cell_at(&tiling, [512, 512, 256, 256]) else {
        panic!("the outer cell keeps its own texture");
    };
    assert_eq!(*box_px, [510, 510, 260, 260]);
    assert_eq!(*region, [2, 2, 256, 256]);
    assert_eq!(box_px[2] - region[2], 2 * TILE_PADDING);
}

#[test]
fn a_hole_inside_a_solid_area_keeps_its_own_region() {
    // The hole makes its own cell a texture, so the tiling never fills it in:
    // what the pass draws is the artwork, not the color the cell mostly is.
    let mut plain = canvas(1024);
    fill(&mut plain, 100, 100, 520, 520, INK);
    let mut holed = plain.clone();
    fill(&mut holed, 356, 356, 40, 40, [0, 0, 0, 0]);

    let before = chosen(&plain, TILE_LIMIT).expect("the block is tiled");
    let after = chosen(&holed, TILE_LIMIT).expect("the holed block is tiled");
    let covered = [256, 256, 256, 256];
    assert!(matches!(cell_at(&before, covered), Cell::Solid { .. }));
    assert!(matches!(cell_at(&after, covered), Cell::Region { .. }));
    // The hole costs one texel region instead of one rectangle, and nothing else
    // about the tiling changes.
    assert_eq!(after.regions, before.regions + 1);
    assert_eq!(after.parts, before.parts);
}

#[test]
fn equal_cells_are_one_tile() {
    // Two cells that cut to the same pixels are stored once: the recorded rule
    // counts the shape they share once when it measures what the tiling costs.
    let mut image = canvas(1024);
    fill(&mut image, 300, 300, 8, 8, INK);
    fill(&mut image, 556, 556, 8, 8, INK);
    let tiling = chosen(&image, TILE_LIMIT).expect("two marks are tiled");
    assert_eq!(tiling.regions, 2);
    assert_eq!(tiling.parts, 2);
    let Cell::Region { pixels, .. } = cell_at(&tiling, [256, 256, 256, 256]) else {
        panic!("the first mark keeps its own texture");
    };
    let Cell::Region { pixels: other, .. } = cell_at(&tiling, [512, 512, 256, 256]) else {
        panic!("the second mark keeps its own texture");
    };
    assert_eq!(pixels, other, "the two cells cut to the same tile");
    assert_eq!(
        tiling.tiled_pixels,
        u64::from(pixels.width()) * u64::from(pixels.height()),
        "the shared tile is counted once"
    );
}

#[test]
fn artwork_that_covers_its_own_canvas_is_not_worth_tiling() {
    // Four cells that all draw something are the whole canvas again, in four
    // files, and the recorded share refuses every size — a bigger region budget
    // does not change that, because what the rule measures is the texels the
    // tiling would still store.
    let mut image = canvas(512);
    for (x, y) in [(0, 0), (256, 0), (0, 256), (256, 256)] {
        fill(&mut image, x + 8, y + 8, 200, 200, INK);
    }
    assert_eq!(chosen(&image, TILE_LIMIT), None);
    assert_eq!(chosen(&image, TILE_LIMIT_SIZE), None);
    assert!(f64::from(4 * 258 * 258) >= f64::from(512 * 512) * MAXIMUM_TILED_SHARE);
}

#[test]
fn the_region_budget_is_what_the_profile_changes() {
    // Twenty-five cells with a mark in seventeen of them: the size profile's
    // budget draws that tiling, and the rendering profile's does not, so it
    // keeps the texture it had instead.
    let mut image = canvas(1280);
    for number in 0..17_u32 {
        let x = (number % 5) * 256 + 124;
        let y = (number / 5) * 256 + 124;
        fill(&mut image, x, y, 8, 8, INK);
    }
    let rendering = chosen(&image, TILE_LIMIT);
    let size = chosen(&image, TILE_LIMIT_SIZE).expect("the size budget draws it");
    assert_eq!(size.size, 256);
    assert_eq!(size.parts, 17);
    assert!(size.parts as i64 > TILE_LIMIT);
    assert!(size.parts as i64 <= TILE_LIMIT_SIZE);
    assert_eq!(rendering, None, "the rendering budget refuses it");
}

#[test]
fn the_cells_of_a_tiling_are_disjoint_and_on_their_grid() {
    // The cells are disjoint, each is one grid step, and they lie inside the
    // texture: that is what lets the regions and the rectangles be assembled back
    // into the artwork without a gap or an overlap between them.
    let mut image = canvas(1024);
    fill(&mut image, 100, 100, 520, 520, INK);
    let tiling = chosen(&image, TILE_LIMIT).expect("the block is tiled");
    for (position, cell) in tiling.cells.iter().enumerate() {
        let [x, y, width, height] = cell.cell();
        assert_eq!(x % tiling.size, 0, "the cell starts on the grid");
        assert_eq!(y % tiling.size, 0, "the cell starts on the grid");
        assert_eq!(width, tiling.size.min(1024 - x));
        assert_eq!(height, tiling.size.min(1024 - y));
        for other in &tiling.cells[position + 1..] {
            assert_ne!(other.cell(), cell.cell(), "two cells claim one rect");
        }
        for other in &tiling.cells {
            let [other_x, other_y, other_width, other_height] = other.cell();
            let overlaps = x < other_x + other_width
                && other_x < x + width
                && y < other_y + other_height
                && other_y < y + height;
            assert!(
                !overlaps || other.cell() == cell.cell(),
                "two cells overlap"
            );
        }
        assert!(x + width <= 1024 && y + height <= 1024);
    }
}

/// Returns the engine tools, or nothing when no library was built.
fn tools() -> Option<(tdsheep_forge::export::GodotTools, std::path::PathBuf)> {
    std::env::var_os("TDSHEEP_FORGE_GODOT_LIB")?;
    let tools = tdsheep_forge::export::preflight().ok()?;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-optimize-tiles-{}-{sequence}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).ok()?;
    Some((tools, directory))
}

/// Returns a texture whose cells exercise the recorded tiling rules.
///
/// A flat block covers the canvas' top-left corner — so the cells inside it are
/// rectangles the scene draws as native geometry while the cells that hold its
/// edge keep their own texture — and three pixels in the far corners keep the
/// artwork's bounds at the whole canvas, which is what stops the crop pass from
/// removing the empty ring before the tiling ever sees it.
fn mosaic() -> RgbaImage {
    let mut image = canvas(1024);
    fill(&mut image, 0, 0, 514, 514, INK);
    fill(&mut image, 1023, 0, 1, 1, [20, 90, 200, 255]);
    fill(&mut image, 0, 1023, 1, 1, [20, 90, 200, 255]);
    fill(&mut image, 1023, 1023, 1, 1, [20, 90, 200, 255]);
    image
}

/// Returns the tiling change one chain reported, if it tiled anything.
fn tiled(report: &pipeline::OptimizeReport) -> Option<(u64, u64, u64, u64)> {
    report.changes.iter().find_map(|change| match change {
        Change::Tiled {
            regions,
            shared,
            solids,
            tiled_pixels,
            ..
        } => Some((*regions, *shared, *solids, *tiled_pixels)),
        _ => None,
    })
}

#[test]
fn the_chain_draws_a_sparse_backdrop_as_regions_and_rectangles() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    for limit in [TILE_LIMIT, TILE_LIMIT_SIZE] {
        let mut plan = support::textured_map("m1", &mosaic());
        let original = plan
            .assets
            .first()
            .cloned()
            .expect("the fixture draws one asset");
        let node = plan
            .nodes
            .iter()
            .position(|node| node.asset.is_some())
            .expect("one node draws the asset");
        let before = plan.nodes[node].clone();
        let options = OptimizeOptions::new(3.0).with_tile_limit(limit);
        let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
            .expect("the chain runs");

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

        let Some((regions, shared, solids, tiled_pixels)) = tiled(&report) else {
            panic!("the fixture was not tiled: {:?}", report.changes);
        };
        // The fixture is a flat block on an otherwise empty canvas, so the rules
        // decide what it becomes — the pure cases above pin that classification
        // exactly. What the chain has to deliver is the same thing: one part per
        // cell that draws something, one stored tile per distinct one, and a
        // tiling inside the recorded share of the texture it was measured on.
        let Some((_, error, patches)) = report.changes.iter().find_map(|change| match change {
            Change::Tiled { error, patches, .. } => Some(((), *error, *patches)),
            _ => None,
        }) else {
            panic!("the tiling carries its measurement");
        };
        assert!(
            tdsheep_forge::optimize::resolution::passes(&error, patches.as_ref(), &options.gates),
            "{error:?} {patches:?}"
        );
        assert!(solids + regions >= 1, "{:?}", report.changes);
        assert!(shared <= regions);
        assert!(
            tiled_pixels > 0,
            "a tiling that stores nothing is not a tiling"
        );
        let measured = report
            .passes
            .iter()
            .rev()
            .find(|row| row.pass == "08-format")
            .map(|row| row.estimated_image_bytes / 4)
            .expect("the size chain reports a row before the refinement pass");
        assert!(
            (tiled_pixels as f64) < measured as f64 * MAXIMUM_TILED_SHARE,
            "the tiling covers {tiled_pixels} of {measured} texels"
        );

        // The node draws its parts instead of one texture, and everything else
        // about it — its sorting, its visibility, its entity — is untouched. The
        // rectangles of one texture become one polygon part, and every region
        // becomes a tile part.
        let node = &plan.nodes[node];
        assert!(node.asset.is_none());
        assert_eq!(
            u64::try_from(node.parts.len()).expect("a count"),
            regions + u64::from(solids > 0)
        );
        assert_eq!(node.z, before.z);
        assert_eq!(node.y_sort, before.y_sort);
        assert_eq!(node.visible, before.visible);
        assert_eq!(node.entity, before.entity);
        assert_eq!(node.source_path, before.source_path);
        assert_eq!(node.matrix, before.matrix);
        let drawn: Vec<&PlanPart> = node.parts.iter().collect();
        let polygons: u64 = drawn
            .iter()
            .filter_map(|part| match part {
                PlanPart::Solid { regions } => Some(regions.len() as u64),
                _ => None,
            })
            .sum();
        let tiles = drawn
            .iter()
            .filter(|part| matches!(part, PlanPart::Tile { .. }))
            .count();
        assert_eq!((polygons, tiles as u64), (solids, regions));

        // The distinct tiles are the plan's assets, and the texture the tiling
        // replaced is gone from it.
        assert_eq!(
            u64::try_from(plan.assets.len()).expect("a count"),
            regions - shared,
            "{:?}",
            plan.assets
        );
        assert!(!plan.assets.iter().any(|asset| asset.key == original.key));
        for asset in &plan.assets {
            assert!(asset.raster.is_some(), "a tile is delivered as pixels");
            assert!(asset.key != original.key);
            assert!(asset.bounds.x_min >= original.bounds.x_min);
            assert!(asset.bounds.y_min >= original.bounds.y_min);
            assert!(asset.bounds.x_max <= original.bounds.x_max);
            assert!(asset.bounds.y_max <= original.bounds.y_max);
        }
        // The definition that named the texture names the first tile now.
        let named = plan
            .definitions
            .values()
            .filter_map(|definition| match definition {
                tdsheep_forge::compile::map::PlanDefinition::Shape { asset } => asset.clone(),
                _ => None,
            })
            .collect::<Vec<String>>();
        assert!(
            named
                .iter()
                .any(|key| plan.assets.iter().any(|a| &a.key == key)),
            "the readable manifest names a delivered tile: {named:?}"
        );
    }
}

#[test]
fn an_animated_or_filtered_symbol_is_left_alone() {
    let Some((tools, directory)) = tools() else {
        return;
    };
    let options = OptimizeOptions::new(3.0);
    // A timeline makes the artwork's texels a property of the moment, and a
    // filter makes them a property of a composite the gates did not measure, so
    // neither is cut into regions.
    for (index, mutate) in ["timeline", "filter"].into_iter().enumerate() {
        let mut plan = support::textured_map("m1", &mosaic());
        let node = plan
            .nodes
            .iter()
            .position(|node| node.asset.is_some())
            .expect("one node draws the asset");
        match mutate {
            "timeline" => {
                plan.nodes[node].timeline = Some(tdsheep_forge::compile::map::TimelineSpec {
                    sequence: vec![0],
                    fps: 24.0,
                    instance_key: format!("fixture/{index}"),
                })
            }
            _ => plan.nodes[node].color_filter = Some([1.0; 20]),
        }
        let report = pipeline::run(&mut plan, &tools, ROOT_NAMESPACE, &options, &directory)
            .expect("the chain runs");
        assert_eq!(tiled(&report), None, "the {mutate} artwork was tiled");
        assert!(plan.nodes[node].parts.is_empty());
        assert_eq!(plan.assets.len(), 1);
    }
}

/// Returns the delivered symbol files of one map.
fn delivered_symbols(
    paths: &tdsheep_forge::build::BuildPaths,
    resource: &str,
) -> Vec<std::path::PathBuf> {
    let directory = paths
        .delivery_root()
        .join("maps")
        .join(resource)
        .join(tdsheep_forge::delivery::map::SYMBOLS_DIRECTORY);
    let Ok(entries) = std::fs::read_dir(&directory) else {
        panic!("{} is delivered", directory.display());
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "png"))
        .collect();
    files.sort();
    files
}

#[test]
fn a_restricted_build_keeps_the_tiles_of_the_map_it_did_not_consider() {
    use tdsheep_forge::build::{self, BuildKind, BuildOptions, Recipe};

    if std::env::var_os("TDSHEEP_FORGE_GODOT_LIB").is_none() {
        return;
    }
    if tdsheep_forge::export::preflight().is_err() {
        eprintln!("skipping the restricted build: no engine is resolvable");
        return;
    }
    let directory = support::test_directory("optimize-tiles-restricted");
    let paths = support::maps_corpus(
        &directory,
        &[
            ("m1", support::sparse_map_source("m1")),
            ("m2", support::sparse_map_source("m2")),
        ],
    );
    let options = BuildOptions {
        kind: BuildKind::One(Recipe::Maps),
        ..BuildOptions::default()
    };
    let full = build::run(&paths, &options).expect("the corpus builds");
    assert_eq!(full.outcomes.len(), 2, "{:?}", full.outcomes);
    assert_eq!(
        full.outcomes
            .iter()
            .map(|outcome| outcome.status)
            .collect::<Vec<_>>(),
        vec![tdsheep_forge::build::Status::Ok; 2],
        "{:?}",
        full.outcomes
    );

    // The fixture is a frame around an empty middle, so the chain really stored
    // tiles for both maps.
    let kept = delivered_symbols(&paths, "m2");
    assert!(
        kept.iter()
            .any(|path| path.extension().is_some_and(|kind| kind == "png")),
        "the fixture was not tiled: {kept:?}"
    );
    let scene = paths.delivery_root().join("maps/m2/map.scn");
    assert!(scene.is_file());

    // A restricted build that converts another map from scratch leaves every file
    // of the map it did not consider exactly where it was.
    let before: Vec<(std::path::PathBuf, Vec<u8>)> = kept
        .iter()
        .map(|path| {
            (
                path.clone(),
                std::fs::read(path).expect("a tile is readable"),
            )
        })
        .collect();
    let restricted = build::run(
        &paths,
        &BuildOptions {
            only: vec!["m1".to_string()],
            force: true,
            ..options
        },
    )
    .expect("the restricted build runs");
    assert_eq!(restricted.outcomes.len(), 1);
    assert_eq!(restricted.outcomes[0].resource, "m1");
    for (path, bytes) in &before {
        assert!(path.is_file(), "{} was pruned", path.display());
        assert_eq!(
            &std::fs::read(path).expect("a tile is readable"),
            bytes,
            "{} was rewritten",
            path.display()
        );
    }
    assert!(scene.is_file(), "the other map's scene was pruned");
    let _ = std::fs::remove_dir_all(&directory);
}
