//! Coverage for `build monsters` over synthetic sources and a synthetic manifest.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use framewright::fixtures::{Drawing, Movie, Rgba, TagList, Transform};
use serde_json::{Value, json};
use tdsheep_forge::build::{
    self, BuildError, BuildKind, BuildOptions, BuildPaths, Profile, Status,
};

/// Schema-4 keys every delivered animation package must carry.
// The delivered package's member set. The comparison sorts, because whether
// `serde_json::Value` keeps insertion order depends on whether any crate in the
// build enables its `preserve_order` feature; the writer's own member order and
// the package's byte stability are covered by the rebuild test instead.
const SCHEMA_FOUR_KEYS: [&str; 11] = [
    "animations",
    "atlas_pages",
    "colors",
    "content_bounds",
    "content_bounds_without_root_scale",
    "directions",
    "fps",
    "max_visible_slots",
    "root_transform",
    "schema_version",
    "symbols",
];

/// Creates a private test directory under the system temporary directory.
fn test_directory(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "tdsheep-forge-monsters-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).expect("the test directory is created");
    directory
}

/// Builds the resolved build locations of one test directory.
fn paths(directory: &Path) -> BuildPaths {
    BuildPaths {
        assets: directory.join("assets"),
        manifest: directory.join("sys_config.json"),
        delivery: directory.join("delivered"),
        intermediate: directory.join("intermediate"),
    }
}

/// Builds one directional clip: two walk frames, then two death frames.
fn clip() -> TagList {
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
fn monster_source() -> Vec<u8> {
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
        .export(40, "m1")
        .place(1, 40)
        .show_frame();
    Movie::new()
        .frame_rate_bits(24 * 256)
        .tags(&tags)
        .build_fws()
}

/// Writes one synthetic corpus: the manifest and the source SWF it names.
fn corpus(directory: &Path) -> BuildPaths {
    let paths = paths(directory);
    fs::create_dir_all(&paths.assets).expect("the assets directory is created");
    fs::write(paths.source_path("m1"), monster_source()).expect("the source is written");
    fs::write(
        &paths.manifest,
        serde_json::to_vec_pretty(&json!({
            "wolfs": {
                "m1": {"res": "m1", "name": "Example", "hp": 10},
                "D_m1": {"res": "m1"},
            },
            "umaps": {"m1": {"name": "Example map", "index": 1}},
        }))
        .expect("the manifest serializes"),
    )
    .expect("the manifest is written");
    paths
}

/// Runs one monsters build.
fn run(paths: &BuildPaths, debug_json: bool) -> Result<build::BuildReport, BuildError> {
    build::run(
        paths,
        &BuildOptions {
            kind: BuildKind::One(build::Recipe::Monsters),
            debug_json,
            profile: Profile::Rendering,
            ..BuildOptions::default()
        },
    )
}

/// Returns an archive's members in stored order.
fn members(path: &Path) -> Vec<(String, Vec<u8>)> {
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

/// Returns one archive member's bytes.
fn member(path: &Path, name: &str) -> Vec<u8> {
    members(path)
        .into_iter()
        .find(|(member, _)| member == name)
        .map(|(_, body)| body)
        .unwrap_or_else(|| panic!("{name} is a member of {}", path.display()))
}

/// Returns a member parsed as JSON.
fn member_json(path: &Path, name: &str) -> Value {
    serde_json::from_slice(&member(path, name)).expect("the member is JSON")
}

/// Asserts the delivered payload is a well-formed schema-4 package.
fn validate_schema_four(payload: &Value) {
    let object = payload.as_object().expect("the payload is an object");
    let mut members: Vec<&str> = object.keys().map(String::as_str).collect();
    members.sort_unstable();
    assert_eq!(members, SCHEMA_FOUR_KEYS);
    assert_eq!(payload["schema_version"], json!(4));
    assert!(
        payload["fps"].as_f64().is_some_and(|fps| fps > 0.0),
        "the sampling rate is positive"
    );

    let pages = payload["atlas_pages"]
        .as_array()
        .expect("pages are an array");
    assert!(!pages.is_empty());
    for page in pages {
        let page = page.as_array().expect("a page is an array");
        assert_eq!(page.len(), 4, "a page is [path, width, height, scale]");
        assert!(
            page[0]
                .as_str()
                .is_some_and(|path| path.starts_with("zip://")),
            "the page travels inside the archive"
        );
        assert!(page[1].as_u64().is_some_and(|width| width > 0));
        assert!(page[2].as_u64().is_some_and(|height| height > 0));
        assert_eq!(page[3], json!(2));
    }

    let symbols = payload["symbols"].as_array().expect("symbols are an array");
    assert!(!symbols.is_empty());
    for spec in symbols {
        let spec = spec.as_array().expect("a symbol spec is an array");
        assert_eq!(spec.len(), 7, "a symbol is [page, x, y, w, h, ox, oy]");
        assert!((spec[0].as_u64().expect("a page index") as usize) < pages.len());
        for value in &spec[1..5] {
            assert!(value.as_u64().is_some(), "a region is integral");
        }
        for value in &spec[5..] {
            assert!(value.as_f64().is_some(), "an origin is a number");
        }
    }

    let colors = payload["colors"].as_array().expect("colors are an array");
    for color in colors {
        assert_eq!(
            color.as_array().expect("a color is an array").len(),
            8,
            "a color is four multipliers and four normalized offsets"
        );
    }

    let transforms = payload["root_transform"]
        .as_array()
        .expect("the root is an array");
    assert_eq!(transforms.len(), 2);
    for matrix in transforms {
        assert_eq!(matrix.as_array().expect("a matrix is an array").len(), 6);
    }

    let animations = payload["animations"]
        .as_array()
        .expect("animations are an array");
    assert!(!animations.is_empty());
    let mut maximum_visible = 0;
    for animation in animations {
        let animation = animation.as_array().expect("an animation is an array");
        assert_eq!(
            animation.len(),
            3,
            "an animation is [loop, matrices, frames]"
        );
        assert!(animation[0].is_boolean());
        let matrices = animation[1].as_array().expect("matrices are an array");
        for matrix in matrices {
            assert_eq!(matrix.as_array().expect("a matrix").len(), 6);
        }
        for frame in animation[2].as_array().expect("frames are an array") {
            let frame = frame.as_array().expect("a frame is an array");
            maximum_visible = maximum_visible.max(frame.len());
            for item in frame {
                let item = item.as_array().expect("a frame item is an array");
                assert!(
                    item.len() == 2 || item.len() == 3,
                    "symbol, matrix[, color]"
                );
                assert!((item[0].as_u64().expect("a symbol index") as usize) < symbols.len());
                assert!((item[1].as_u64().expect("a matrix index") as usize) < matrices.len());
                if item.len() == 3 {
                    assert!((item[2].as_u64().expect("a color index") as usize) < colors.len());
                }
            }
        }
    }
    assert_eq!(
        payload["max_visible_slots"].as_u64().expect("a slot count") as usize,
        maximum_visible
    );

    let directions = payload["directions"]
        .as_array()
        .expect("directions are an array");
    assert_eq!(directions.len(), 4);
    for direction in directions {
        let direction = direction.as_array().expect("a direction is an array");
        assert_eq!(direction.len(), 3, "a direction is [name, matrix, actions]");
        assert!(direction[0].is_string());
        assert_eq!(direction[1].as_array().expect("a matrix").len(), 6);
        for action in direction[2].as_array().expect("actions are an array") {
            let action = action.as_array().expect("an action is an array");
            assert_eq!(action.len(), 2);
            assert!(action[0].is_string());
            assert!((action[1].as_u64().expect("an animation index") as usize) < animations.len());
        }
    }

    for name in ["content_bounds", "content_bounds_without_root_scale"] {
        let bounds = payload[name].as_array().expect("bounds are an array");
        assert_eq!(bounds.len(), 4, "{name} is [x, y, width, height]");
        assert!(bounds.iter().all(|value| value.as_f64().is_some()));
    }
}

#[test]
fn one_resource_delivers_its_whole_bundle() {
    let directory = test_directory("bundle");
    let paths = corpus(&directory);
    let report = run(&paths, true).expect("the build runs");
    assert_eq!(report.exit_code(), 0);
    assert_eq!(report.outcomes.len(), 1, "one resource is selected");
    assert_eq!(report.counts().get("ok"), Some(&1), "the source converts");

    let root = paths.delivery_root();
    for (relative, bytes) in tdsheep_forge::delivery::runtime::RUNTIME_FILES {
        assert_eq!(
            fs::read(root.join(relative)).expect("a runtime file is delivered"),
            *bytes,
            "{relative} is delivered verbatim"
        );
    }

    let archive = root.join("monsters/m1/animation.zip");
    let stored: Vec<String> = members(&archive)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(stored, ["animation.json", "atlas_0.svg"]);
    validate_schema_four(&member_json(&archive, "animation.json"));
    assert!(member(&archive, "atlas_0.svg").starts_with(b"<svg "));

    let catalog = member_json(&root.join("monsters/catalog.zip"), "manifest.json");
    assert_eq!(
        catalog
            .as_object()
            .expect("a catalog is an object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["entries", "packages", "schema_version"],
        "the catalog orders its keys, whatever the JSON backend does"
    );
    assert_eq!(catalog["schema_version"], json!(2));
    assert_eq!(
        catalog["entries"]["m1"],
        json!({"resource": "m1", "package": "res://framewright/monsters/m1/animation.zip"})
    );
    assert_eq!(
        catalog["entries"]["D_m1"],
        json!({"resource": "m1", "package": "res://framewright/monsters/m1/animation.zip"})
    );
    let package = catalog["packages"]["m1"]
        .as_object()
        .expect("a package entry");
    assert_eq!(package["catalog_keys"], json!(["D_m1", "m1"]));
    assert_eq!(package["export"], json!("m1"));
    assert_eq!(package["atlas_pages"], json!(1));
    assert_eq!(package["embedded_atlas_pages"], json!(1));
    assert!(package["deduplicated_static_symbols"].as_u64().is_some());
    assert!(
        package["animation_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0)
    );
    assert_eq!(package["fps"], json!(24.0));

    let diagnostics = paths
        .intermediate
        .join("monsters/m1/conversion_diagnostics.json");
    let debug = paths.intermediate.join("monsters/m1/animation_debug.json");
    assert!(diagnostics.is_file(), "the conversion report is published");
    assert!(debug.is_file(), "--debug-json publishes the animation data");
    assert!(paths.assets.join("m1.swf").is_file());
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_repeat_build_produces_identical_archives() {
    let directory = test_directory("repeat");
    let paths = corpus(&directory);
    run(&paths, false).expect("the first build runs");
    let archive = paths.delivery_root().join("monsters/m1/animation.zip");
    let catalog = paths.delivery_root().join("monsters/catalog.zip");
    let first = (
        fs::read(&archive).expect("the archive"),
        fs::read(&catalog).expect("the catalog"),
    );
    run(&paths, false).expect("the second build runs");
    let second = (
        fs::read(&archive).expect("the archive"),
        fs::read(&catalog).expect("the catalog"),
    );
    assert_eq!(first, second, "a repeat build changes no delivered byte");
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_failed_resource_keeps_the_previous_delivery() {
    let directory = test_directory("failure");
    let paths = corpus(&directory);
    run(&paths, false).expect("the first build runs");
    let archive = paths.delivery_root().join("monsters/m1/animation.zip");
    let delivered = fs::read(&archive).expect("the archive is delivered");

    fs::remove_file(paths.source_path("m1")).expect("the source is removed");
    let report = run(&paths, false).expect("the build runs");
    assert_eq!(report.exit_code(), 1);
    let failed = report
        .outcomes
        .iter()
        .find(|outcome| outcome.resource == "m1")
        .expect("the resource is selected");
    assert_eq!(failed.status, Status::Error, "its source is gone");
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Source SWF is missing")),
        "the failure names the missing source"
    );
    assert_eq!(
        fs::read(&archive).expect("the archive is still there"),
        delivered,
        "a failure never removes a delivered bundle"
    );
    let failure = paths.intermediate.join("failures/monsters/m1.json");
    let recorded: Value =
        serde_json::from_slice(&fs::read(&failure).expect("the failure is recorded"))
            .expect("the failure is JSON");
    assert_eq!(recorded["recipe"], json!("monsters"));
    assert_eq!(recorded["resource"], json!("m1"));
    assert!(recorded["error"].is_string());

    let catalog = member_json(
        &paths.delivery_root().join("monsters/catalog.zip"),
        "manifest.json",
    );
    assert!(
        catalog["entries"]["m1"].is_object(),
        "the previous catalog entry stays"
    );

    // Restoring the source clears the failure record on the next build.
    fs::write(paths.source_path("m1"), monster_source()).expect("the source returns");
    let report = run(&paths, false).expect("the build runs");
    assert_eq!(report.exit_code(), 0);
    assert!(!failure.exists(), "a success clears its recorded failure");
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn an_absent_source_is_recorded_as_a_failure() {
    let directory = test_directory("absent");
    let paths = corpus(&directory);
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(&paths.manifest).expect("the manifest is readable"))
            .expect("the manifest is JSON");
    manifest["wolfs"]["missing"] = json!({"res": "ghost"});
    fs::write(
        &paths.manifest,
        serde_json::to_vec_pretty(&manifest).expect("the manifest serializes"),
    )
    .expect("the manifest is written");

    let report = run(&paths, false).expect("the build runs");
    assert_eq!(report.exit_code(), 1);
    let failed = report
        .outcomes
        .iter()
        .find(|outcome| outcome.resource == "ghost")
        .expect("the absent resource is selected");
    assert_eq!(failed.status, Status::Error);
    assert!(failed.files.is_empty());
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|error| error.ends_with("ghost.swf")),
        "the failure names the file it wanted: {:?}",
        failed.error
    );
    let catalog = member_json(
        &paths.delivery_root().join("monsters/catalog.zip"),
        "manifest.json",
    );
    assert!(
        catalog["entries"].get("missing").is_none(),
        "a failed resource contributes no catalog key"
    );
    assert!(
        catalog["entries"]["m1"].is_object(),
        "its sibling still converts"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn an_unknown_only_value_is_a_usage_error() {
    let directory = test_directory("only");
    let paths = corpus(&directory);
    let error = build::run(
        &paths,
        &BuildOptions {
            kind: BuildKind::One(build::Recipe::Monsters),
            only: vec!["ghost".to_string()],
            ..BuildOptions::default()
        },
    )
    .expect_err("the value matches nothing");
    assert!(matches!(error, BuildError::Usage(_)), "unexpected: {error}");
    assert_eq!(error.exit_code(), 2);

    let report = build::run(
        &paths,
        &BuildOptions {
            kind: BuildKind::One(build::Recipe::Monsters),
            only: vec!["D_m1".to_string()],
            ..BuildOptions::default()
        },
    )
    .expect("the alias selects the resource");
    assert_eq!(report.outcomes.len(), 1);
    assert_eq!(report.outcomes[0].resource, "m1");
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn the_binary_runs_one_build_and_reports_its_exit_code() {
    let directory = test_directory("binary");
    let paths = corpus(&directory);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tdsheep-forge"))
        .arg("--assets-dir")
        .arg(&paths.assets)
        .arg("--manifest")
        .arg(&paths.manifest)
        .arg("--delivery-dir")
        .arg(&paths.delivery)
        .arg("--intermediate-dir")
        .arg(&paths.intermediate)
        .arg("build")
        .arg("monsters")
        .output()
        .expect("the binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "stdout: {stdout}");
    assert!(
        stdout.contains("OK      monsters/m1: 1 file(s)"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Build complete: 1 resource(s); 1 ok."),
        "stdout: {stdout}"
    );
    assert!(
        paths
            .delivery_root()
            .join("monsters/m1/animation.zip")
            .is_file()
    );
    let _ = fs::remove_dir_all(&directory);
}
