//! Synthetic fixtures shared by the integration tests.
//!
//! Every source is synthesized from `framewright`'s fixture builders, so no test
//! depends on a corpus asset. Each test binary uses a different subset of these
//! helpers, so the unused ones are allowed.

#![allow(dead_code)]

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use framewright::core::color::Color;
use framewright::core::geometry::{Matrix, Point, Rect};
use framewright::core::ids::CharacterId;
use framewright::fixtures::{Drawing, FillSpec, Movie, Rgba, TagList, Transform};
use framewright::render::SvgOptions;
use framewright::shape::{
    Cap, Command, DrawPath, FillStyle, Gradient, GradientStop, Interpolation, Join, ScaleMode,
    Shape, Spread, StrokeStyle, Winding,
};
use serde_json::{Value, json};
use tdsheep_forge::build::{self, BuildError, BuildKind, BuildOptions, BuildPaths, Recipe};
use tdsheep_forge::compile::map::AssetGeometry;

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

/// Builds the plan of a map whose background layer draws one stored PNG.
///
/// The pixels are a flat fill the size passes can reason about: the palette pass
/// is offered them and refuses them, because a palette of one color reproduces
/// them exactly and its candidate is therefore no smaller, and the format pass is
/// left the PNG it converts. The asset is addressed by the digest of those bytes,
/// exactly as a pass addresses a candidate it stores.
pub fn stored_png_plan(export: &str) -> tdsheep_forge::compile::map::MapPlan {
    use image::{Rgba as Pixel, RgbaImage};

    let (width, height) = header_of(export);
    stored_plan(
        export,
        RgbaImage::from_pixel(width, height, Pixel([180, 60, 60, 255])),
    )
}

/// Builds the plan of a map whose background layer draws one stored PNG whose
/// invisible color is noise.
///
/// The visible center is one flat color, so the palette the pass trains on it is
/// exact and the color gates accept the candidate, while the two transparent border
/// pixels store a different color in every texel, which a palette replaces with its
/// own entry: the quantized PNG is unambiguously smaller than the file it replaces,
/// the color nobody can see is what a candidate must not be refused for, and the
/// border is too thin for the crop pass to have anything to remove.
pub fn palette_candidate_plan(export: &str) -> tdsheep_forge::compile::map::MapPlan {
    use image::{Rgba as Pixel, RgbaImage};

    let (width, height) = header_of(export);
    stored_plan(
        export,
        RgbaImage::from_fn(width, height, |x, y| {
            let inside = (2..width - 2).contains(&x) && (2..height - 2).contains(&y);
            if inside {
                Pixel([180, 60, 60, 255])
            } else {
                Pixel([
                    (x * 97 % 251) as u8,
                    (y * 53 % 241) as u8,
                    ((x + y) * 29 % 239) as u8,
                    0,
                ])
            }
        }),
    )
}

/// Builds the plan of a map whose background draws one masked placement.
///
/// A mask is one of the bakes the delivery rasterises, so the plan describes an
/// asset that is published as a PNG file: the chain resolves those bytes into the
/// plan before it measures anything, which is what makes the asset a candidate for
/// the raster passes.
pub fn baked_map(export: &str) -> tdsheep_forge::compile::map::MapPlan {
    use framewright::source::Document;
    use tdsheep_forge::compile::map::compile_map;

    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(255, 255, 255), 0.0, 0.0, 160.0, 160.0),
    );
    tags.shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(10, 20, 30), 0.0, 0.0, 80.0, 64.0),
    );
    let mut group = TagList::new();
    group.place_masked(1, 1, 2).place(2, 2).show_frame();
    tags.sprite(60, 1, &group);
    tags.export(60, export);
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

/// Returns the pixel size the fixture's markup declares.
fn header_of(export: &str) -> (u32, u32) {
    let plan = background_map(export);
    let asset = plan.assets.first().expect("the fixture draws one asset");
    let header =
        tdsheep_forge::optimize::svg_header(&asset.svg).expect("the fixture's markup is generated");
    (header.width as u32, header.height as u32)
}

/// Builds the plan of a map whose background layer draws `pixels` as stored ones.
fn stored_plan(export: &str, pixels: image::RgbaImage) -> tdsheep_forge::compile::map::MapPlan {
    let mut plan = background_map(export);
    let asset = plan
        .assets
        .first_mut()
        .expect("the fixture draws one asset");
    let png = tdsheep_forge::optimize::palette::encode_png(&pixels, "fixture")
        .expect("the stored pixels are encoded");
    asset.key = digest(&png);
    asset.format = tdsheep_forge::compile::map::MapAssetFormat::Png;
    asset.raster = Some(png);
    plan
}

/// Returns the stored bytes of an asset the raster passes may replace.
///
/// This mirrors the recorded rule the passes use, so a test can assert what the
/// plan offers them without going through a pass.
pub fn stored_bytes(asset: &tdsheep_forge::compile::map::MapAsset) -> Option<&[u8]> {
    if !asset.format.is_raster() {
        return None;
    }
    asset.raster.as_deref()
}

/// Returns the short content digest an asset key is built from.
///
/// The digest is recomputed here so a test can check that a pass addressed the
/// bytes it stored by those very bytes, which is what makes two builds of one
/// texture the same delivery.
pub fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .take(10)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Builds the plan of a map whose background draws one gradient rectangle at
/// half scale.
///
/// The artwork is chosen for what it leaves to the density pass: a gradient is
/// neither a contour the geometry pass can draw as a polygon nor one color the
/// coverage pass can reduce, so the texture reaches the density pass as the
/// compiler delivered it. The half-scale placement is what makes the recorded
/// density rule demand fewer texels than the texture holds — the rule reads how
/// densely the artwork is drawn, and a backdrop drawn at half size does not need
/// a texture authored twice over.
pub fn gradient_map(export: &str) -> tdsheep_forge::compile::map::MapPlan {
    use framewright::fixtures::{
        Drawing, FillSpec, Interpolation, Layer, Spread, SubPath, Transform, rectangle_ops,
    };

    let layer = Layer {
        fills: vec![FillSpec::Linear {
            transform: Transform::IDENTITY,
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops: vec![(0, Rgba::rgb(180, 60, 60)), (255, Rgba::rgb(20, 20, 20))],
        }],
        strokes: Vec::new(),
        subpaths: vec![SubPath {
            fill: Some(1),
            stroke: None,
            ops: rectangle_ops(4.0, 4.0, 160.0, 160.0),
        }],
    };
    map_placed_map(
        export,
        Drawing::new(vec![layer]),
        Transform {
            a: 0.5,
            b: 0.0,
            c: 0.0,
            d: 0.5,
            tx: 0.0,
            ty: 0.0,
        },
    )
}

/// Builds the plan of a map whose background draws `pixels` as a stored texture
/// at double scale.
///
/// The asset is delivered as pixels, so the geometry and coverage passes have
/// nothing to offer it, and the double-scale placement keeps the density pass
/// from proposing a smaller texture: artwork drawn larger than its own texture
/// needs every texel it has. What reaches the tiling pass is therefore exactly
/// these pixels, at twice their logical size.
pub fn textured_map(
    export: &str,
    pixels: &image::RgbaImage,
) -> tdsheep_forge::compile::map::MapPlan {
    let (width, height) = pixels.dimensions();
    let mut plan = map_placed_map(
        export,
        Drawing::solid_rect(
            Rgba::rgb(255, 255, 255),
            0.0,
            0.0,
            width as f32 / 2.0,
            height as f32 / 2.0,
        ),
        Transform {
            a: 2.0,
            b: 0.0,
            c: 0.0,
            d: 2.0,
            tx: 0.0,
            ty: 0.0,
        },
    );
    let png = tdsheep_forge::optimize::palette::encode_png(pixels, "fixture")
        .expect("the fixture's pixels are encoded");
    let key = digest(&png);
    let previous = {
        let asset = plan
            .assets
            .first_mut()
            .expect("the fixture draws one asset");
        let previous = asset.key.clone();
        asset.key = key.clone();
        asset.format = tdsheep_forge::compile::map::MapAssetFormat::Png;
        asset.raster = Some(png);
        previous
    };
    // The readable manifest names the asset that draws each shape, so the
    // fixture renames it there as well: a plan never points at artwork it does
    // not hold.
    for definition in plan.definitions.values_mut() {
        if let tdsheep_forge::compile::map::PlanDefinition::Shape { asset } = definition
            && asset.as_deref() == Some(previous.as_str())
        {
            *asset = Some(key.clone());
        }
    }
    plan
}

/// Builds the plan of a map whose background draws one flat color in two boxes
/// far apart, at double scale.
///
/// The two boxes share one solid fill, so the artwork really is one color, and
/// neither of them is a contour the geometry pass may draw: each covers far less
/// than the recorded share of the canvas they share. The double-scale placement
/// keeps the density pass from answering first, so the artwork reaches
/// `06-coverage` the way the compiler drew it.
pub fn flat_map(export: &str) -> tdsheep_forge::compile::map::MapPlan {
    use framewright::fixtures::{Layer, SubPath, Transform, rectangle_ops};

    let layer = Layer {
        fills: vec![FillSpec::Solid(Rgba::rgb(180, 60, 60))],
        strokes: Vec::new(),
        subpaths: vec![
            SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(4.0, 4.0, 10.0, 10.0),
            },
            SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(200.0, 200.0, 10.0, 10.0),
            },
        ],
    };
    map_placed_map(
        export,
        Drawing::new(vec![layer]),
        Transform {
            a: 2.0,
            b: 0.0,
            c: 0.0,
            d: 2.0,
            tx: 0.0,
            ty: 0.0,
        },
    )
}

/// Returns one synthetic map source whose background draws a stroked frame.
///
/// The frame is the shape a sparse tiling is for: it covers the outer ring of the
/// texture and leaves the middle empty, which the crop pass cannot remove because
/// the artwork reaches every edge. The stroke keeps the geometry and coverage
/// passes away from it — a stroked path is neither a contour nor one color — and
/// the density rule leaves it alone as well, because artwork drawn at its own
/// size needs every texel it has.
pub fn sparse_map_source(export: &str) -> Vec<u8> {
    use framewright::fixtures::{Layer, StrokeSpec, SubPath, rectangle_ops};

    let layer = Layer {
        fills: Vec::new(),
        strokes: vec![StrokeSpec::new(4.0, Rgba::rgb(180, 60, 60))],
        subpaths: vec![SubPath {
            fill: None,
            stroke: Some(1),
            ops: rectangle_ops(2.0, 2.0, 636.0, 636.0),
        }],
    };
    map_source(export, &Drawing::new(vec![layer]), Transform::IDENTITY)
}

/// Writes one synthetic maps corpus: the manifest and one source per map.
pub fn maps_corpus(directory: &Path, sources: &[(&str, Vec<u8>)]) -> BuildPaths {
    let paths = paths(directory);
    fs::create_dir_all(&paths.assets).expect("the assets directory is created");
    let mut entries = serde_json::Map::new();
    for (number, (id, bytes)) in sources.iter().enumerate() {
        fs::write(paths.source_path(id), bytes).expect("the source is written");
        entries.insert(
            (*id).to_string(),
            json!({"name": format!("Example map {id}"), "index": number + 1}),
        );
    }
    write_manifest(
        &paths,
        &json!({"wolfs": {}, "umaps": serde_json::Value::Object(entries)}),
    );
    paths
}

/// Compiles one synthetic map that draws `drawing` as its exported root shape.
fn map_plan(export: &str, drawing: Drawing) -> tdsheep_forge::compile::map::MapPlan {
    map_placed_map(export, drawing, Transform::IDENTITY)
}

/// Compiles one synthetic map that places `drawing` with `placement`.
fn map_placed_map(
    export: &str,
    drawing: Drawing,
    placement: Transform,
) -> tdsheep_forge::compile::map::MapPlan {
    use framewright::source::Document;
    use tdsheep_forge::compile::map::compile_map;

    let bytes = map_source(export, &drawing, placement);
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

/// Returns one synthetic map source: `export` drawing `drawing` at `placement`.
pub fn map_source(export: &str, drawing: &Drawing, placement: Transform) -> Vec<u8> {
    let mut tags = TagList::new();
    tags.shape(1, drawing);
    let mut inner = TagList::new();
    inner.place_transformed(1, 1, placement).show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, export);
    Movie::new().tags(&tags).build_fws()
}

/// Returns the commands of one closed contour through `points`.
///
/// A contour is closed the way a source closes one: the last command returns to
/// the first point.
pub fn contour(points: &[[f64; 2]]) -> Vec<Command> {
    let point = |[x, y]: [f64; 2]| Point::new(x as f32, y as f32);
    let mut commands = vec![Command::MoveTo(point(points[0]))];
    for [x, y] in &points[1..] {
        commands.push(Command::LineTo(point([*x, *y])));
    }
    commands.push(Command::LineTo(point(points[0])));
    commands
}

/// Returns one solid filled path through `points`.
pub fn filled(points: &[[f64; 2]], color: Color) -> DrawPath {
    DrawPath::Fill {
        style: FillStyle::Solid(color),
        commands: contour(points),
        winding: Winding::NonZero,
    }
}

/// Returns one gradient filled path, which is never a solid color.
pub fn gradient(points: &[[f64; 2]]) -> DrawPath {
    DrawPath::Fill {
        style: FillStyle::Linear(Gradient {
            matrix: Matrix::IDENTITY,
            spread: Spread::Pad,
            interpolation: Interpolation::Rgb,
            stops: vec![GradientStop {
                ratio: 0,
                color: Color::new(255, 255, 255, 255),
            }],
        }),
        commands: contour(points),
        winding: Winding::NonZero,
    }
}

/// Returns one stroked path through `points`.
pub fn stroked(points: &[[f64; 2]], color: Color) -> DrawPath {
    DrawPath::Stroke {
        style: StrokeStyle {
            color,
            width: 4.0,
            start_cap: Cap::Round,
            end_cap: Cap::Round,
            join: Join::Round,
            miter_limit: 4.0,
            scale_mode: ScaleMode::Both,
            hinting: false,
        },
        commands: contour(points),
        closed: false,
    }
}

/// Returns one shape's retained geometry over the recorded 160-unit view.
///
/// This is what the compiler retains: the shape's own drawing paths, the markup
/// they rendered as, and the view box the document declares. An analysis reads
/// it instead of parsing a document back.
pub fn geometry(paths: Vec<DrawPath>) -> AssetGeometry {
    let view = Rect::new(0.0, 0.0, 160.0, 160.0);
    let shape = Shape {
        id: CharacterId::new(1),
        paths,
        bounds: view,
    };
    let rendered = shape
        .to_svg(SvgOptions::default())
        .expect("the shape renders");
    AssetGeometry {
        view,
        defs: rendered.defs,
        elements: rendered.elements,
        paths: shape.paths,
    }
}
