//! Synthetic fixtures shared by the integration tests.
//!
//! Every source is synthesized from `framewright`'s fixture builders, so no test
//! depends on a corpus asset. Each test binary uses a different subset of these
//! helpers, so the unused ones are allowed.

#![allow(dead_code)]

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use framewright::fixtures::{Drawing, FillSpec, Movie, Rgba, TagList, Transform};
use serde_json::{Value, json};
use tdsheep_forge::build::{self, BuildError, BuildKind, BuildOptions, BuildPaths, Recipe};

/// Creates a private test directory under the system temporary directory.
pub fn test_directory(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("tdsheep-forge-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).expect("the test directory is created");
    directory
}

/// Builds the resolved build locations of one test directory.
pub fn paths(directory: &Path) -> BuildPaths {
    BuildPaths {
        assets: directory.join("assets"),
        manifest: directory.join("sys_config.json"),
        delivery: directory.join("delivered"),
        intermediate: directory.join("intermediate"),
    }
}

/// Builds one directional clip: two walk frames, then two death frames.
pub fn clip() -> TagList {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place(1, 1)
        .show_frame()
        .update_transform(1, Transform::translate(1.0, 0.0))
        .show_frame()
        .frame_label("die")
        .update_transform(1, Transform::translate(0.0, 1.0))
        .show_frame()
        .update_transform(1, Transform::translate(0.0, 2.0))
        .show_frame();
    clip
}

/// Builds a library source exporting `m1` with a four-direction selector.
///
/// The source has the shape the converter records: one export, one selector
/// sprite labeled `d`/`l`/`u`/`r`, and one animated clip behind each direction,
/// with the mirrored side reusing the left-facing clip.
pub fn monster_source() -> Vec<u8> {
    monster_source_named("m1")
}

/// Builds a library source exporting `name` with a four-direction selector.
pub fn monster_source_named(name: &str) -> Vec<u8> {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 10.0, 10.0),
    )
    .shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(30, 30, 200), 5.0, 0.0, 10.0, 10.0),
    );
    for character in [10u16, 11, 12] {
        tags.sprite(character, 4, &clip());
    }

    let mut selector = TagList::new();
    selector
        .frame_label("d")
        .place(1, 10)
        .show_frame()
        .frame_label("l")
        .place(1, 11)
        .show_frame()
        .frame_label("u")
        .place(1, 12)
        .show_frame()
        .frame_label("r")
        .place_transformed(1, 12, Transform::scale(-1.0, 1.0))
        .show_frame();
    tags.sprite(30, 4, &selector);

    let mut wrapper = TagList::new();
    wrapper
        .place_transformed(1, 30, Transform::translate(4.0, 6.0))
        .show_frame();
    tags.sprite(40, 1, &wrapper)
        .export(40, name)
        .place(1, 40)
        .show_frame();
    Movie::new()
        .frame_rate_bits(24 * 256)
        .tags(&tags)
        .build_fws()
}

/// Writes the manifest of one synthetic corpus.
pub fn write_manifest(paths: &BuildPaths, manifest: &serde_json::Value) {
    fs::write(
        &paths.manifest,
        serde_json::to_vec_pretty(manifest).expect("the manifest serializes"),
    )
    .expect("the manifest is written");
}

/// Reads the manifest of one synthetic corpus.
pub fn read_manifest(paths: &BuildPaths) -> serde_json::Value {
    serde_json::from_slice(&fs::read(&paths.manifest).expect("the manifest is readable"))
        .expect("the manifest is JSON")
}

/// Writes one synthetic corpus: the manifest and the source SWF it names.
pub fn corpus(directory: &Path) -> BuildPaths {
    let paths = paths(directory);
    fs::create_dir_all(&paths.assets).expect("the assets directory is created");
    fs::write(paths.source_path("m1"), monster_source()).expect("the source is written");
    write_manifest(
        &paths,
        &json!({
            "wolfs": {
                "m1": {"res": "m1", "name": "Example", "hp": 10},
                "D_m1": {"res": "m1"},
            },
            "umaps": {"m1": {"name": "Example map", "index": 1}},
        }),
    );
    paths
}

/// Runs one monsters build with the given options.
pub fn run_with(
    paths: &BuildPaths,
    options: BuildOptions,
) -> Result<build::BuildReport, BuildError> {
    build::run(paths, &options)
}

/// Runs one monsters build with the recorded defaults.
pub fn run(paths: &BuildPaths, debug_json: bool) -> Result<build::BuildReport, BuildError> {
    run_with(
        paths,
        BuildOptions {
            kind: BuildKind::One(Recipe::Monsters),
            debug_json,
            ..BuildOptions::default()
        },
    )
}

/// Returns an archive's members in stored order.
pub fn members(path: &Path) -> Vec<(String, Vec<u8>)> {
    let bytes = fs::read(path).expect("the archive is readable");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("the archive opens");
    (0..archive.len())
        .map(|index| {
            let mut member = archive.by_index(index).expect("the member opens");
            let mut body = Vec::new();
            member.read_to_end(&mut body).expect("the member is read");
            (member.name().to_string(), body)
        })
        .collect()
}

/// Returns one archive member parsed as JSON.
pub fn member_json(path: &Path, name: &str) -> Value {
    let (_, body) = members(path)
        .into_iter()
        .find(|(member, _)| member == name)
        .unwrap_or_else(|| panic!("{name} is a member of {}", path.display()));
    serde_json::from_slice(&body).expect("the member is JSON")
}

/// Builds the plan of a map whose background layer draws one filled rectangle.
///
/// The rectangle is drawn inside its own bounds and is large enough that the
/// size passes consider it — a density trial only applies above the recorded
/// area threshold — which is what a pass measures: the artwork's bounds are the
/// rectangle's own box, and everything a pass may rewrite is derived from the
/// plan this returns. The source is synthesized, so no corpus asset is
/// involved.
pub fn background_map(export: &str) -> tdsheep_forge::compile::map::MapPlan {
    map_plan(
        export,
        Drawing::solid_rect(Rgba::rgb(180, 60, 60), 4.0, 4.0, 160.0, 160.0),
    )
}

/// Builds the plan of a map whose background draws two filled rectangles.
///
/// A Flash shape draws one fill style per region, so the two rectangles are two
/// paths: `outline` is the small one, which the recorded area rule keeps a
/// texture, and the big one behind it is one closed solid contour a geometry pass
/// can draw as a polygon. The source is synthesized, so no corpus asset is
/// involved.
pub fn parted_map(export: &str, outline: [f32; 4]) -> tdsheep_forge::compile::map::MapPlan {
    use framewright::fixtures::{Layer, SubPath, rectangle_ops};

    let layer = Layer {
        fills: vec![
            FillSpec::Solid(Rgba::rgb(180, 60, 60)),
            FillSpec::Solid(Rgba::rgb(20, 120, 60)),
        ],
        strokes: Vec::new(),
        subpaths: vec![
            SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(4.0, 4.0, 160.0, 160.0),
            },
            SubPath {
                fill: Some(2),
                stroke: None,
                ops: rectangle_ops(outline[0], outline[1], outline[2], outline[3]),
            },
        ],
    };
    map_plan(export, Drawing::new(vec![layer]))
}

/// Compiles one synthetic map that draws `drawing` as its exported root shape.
fn map_plan(export: &str, drawing: Drawing) -> tdsheep_forge::compile::map::MapPlan {
    use framewright::source::Document;
    use tdsheep_forge::compile::map::compile_map;

    let mut tags = TagList::new();
    tags.shape(1, &drawing);
    let mut inner = TagList::new();
    inner.place(1, 1).show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, export);
    let bytes = Movie::new().tags(&tags).build_fws();
    let document = Document::load(&bytes).expect("a synthetic source loads");
    compile_map(
        &document,
        export,
        &[export.to_string()],
        "fixture.swf",
        &bytes,
    )
    .expect("the synthetic map compiles")
}
