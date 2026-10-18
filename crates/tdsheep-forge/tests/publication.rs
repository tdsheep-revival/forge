//! Coverage for publishing the artwork a recipe shares between resources.
//!
//! Two maps that draw byte-identical artwork deliver it once, under
//! `maps/shared/`, and every map that draws it records that path as its own. What
//! a publication does with those files is what keeps the delivery matching its own
//! records, so the cases here force a publication to fail after it prepared them
//! and compare the whole tree it must not have touched.
//!
//! Only the map recipe shares artwork, and the engine is the only writer of a
//! delivered scene, so every case here skips itself unless
//! `TDSHEEP_FORGE_GODOT_LIB` names a built library.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use framewright::fixtures::{Drawing, Layer, Rgba, StrokeSpec, SubPath, Transform, rectangle_ops};
use tdsheep_forge::build::orchestrator::OWNED_NAME;
use tdsheep_forge::build::{
    self, BuildKind, BuildOptions, BuildPaths, Recipe, Status, fingerprint, provenance,
};
use tdsheep_forge::delivery::map::SHARED_DIRECTORY;
use tdsheep_forge::playground::{self, LOCK_NAME, Lock};

/// The color every fixture map draws its artwork in.
const ARTWORK: Rgba = Rgba::rgb(180, 60, 60);
/// The color the same artwork is redrawn in, which is another delivered asset.
const REDRAWN: Rgba = Rgba::rgb(20, 120, 60);

/// Returns whether an engine is available to build a delivered scene.
fn engine() -> bool {
    if std::env::var_os("TDSHEEP_FORGE_GODOT_LIB").is_none() {
        return false;
    }
    if tdsheep_forge::export::preflight().is_err() {
        eprintln!("skipping the shared artwork cases: no engine is resolvable");
        return false;
    }
    true
}

/// Returns the drawing every fixture map draws, in `color`.
///
/// The frame is a stroked outline drawn at its own size. The stroke keeps the
/// geometry and coverage passes away from a shape that is neither a contour nor
/// one color, and the artwork's own bounds are well below the tiling area, so no
/// size pass replaces the asset the maps deliver: two maps that draw it deliver
/// one byte-identical file.
fn frame(color: Rgba) -> Drawing {
    Drawing::new(vec![Layer {
        fills: Vec::new(),
        strokes: vec![StrokeSpec::new(6.0, color)],
        subpaths: vec![SubPath {
            fill: None,
            stroke: Some(1),
            ops: rectangle_ops(4.0, 4.0, 96.0, 96.0),
        }],
    }])
}

/// Returns the source of one fixture map drawing `color`.
fn source(id: &str, color: Rgba) -> Vec<u8> {
    support::map_source(id, &frame(color), Transform::IDENTITY)
}

/// Writes a corpus of three maps that all draw `color`.
///
/// Three maps make the ownership of the shared file observable: redrawing two of
/// them leaves the third reading the delivery the first build published.
fn corpus(directory: &Path, color: Rgba) -> BuildPaths {
    support::maps_corpus(
        directory,
        &[
            ("m1", source("m1", color)),
            ("m2", source("m2", color)),
            ("m3", source("m3", color)),
        ],
    )
}

/// Returns the build options of one map build.
fn options() -> BuildOptions {
    BuildOptions {
        kind: BuildKind::One(Recipe::Maps),
        ..BuildOptions::default()
    }
}

/// Returns every file under `root`, by delivery-relative path, with its digest.
fn tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, directory: &Path, files: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(directory)
            .expect("the directory is readable")
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("a path under the root")
                    .display()
                    .to_string();
                let digest = fingerprint::sha256_file(&path).expect("the file hashes");
                files.insert(relative, digest);
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

/// Returns the delivered shared artwork of one delivery.
fn shared(delivery: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    delivery
        .iter()
        .filter(|(relative, _)| relative.starts_with(&format!("maps/{SHARED_DIRECTORY}/")))
        .map(|(relative, digest)| (relative.clone(), digest.clone()))
        .collect()
}

/// Returns the record of one fixture map.
fn record(paths: &BuildPaths, resource: &str) -> provenance::ConversionRecord {
    provenance::load_record(&provenance::record_path(
        &paths.records_dir(),
        "maps",
        resource,
    ))
    .expect("the record is written")
}

#[test]
fn a_build_publishes_shared_artwork_once_and_records_it_for_every_map() {
    if !engine() {
        return;
    }
    let directory = support::test_directory("publication-shared");
    let paths = corpus(&directory, ARTWORK);
    let report = build::run(&paths, &options()).expect("the corpus builds");
    assert_eq!(report.exit_code(), 0, "{:?}", report.outcomes);
    assert_eq!(report.outcomes.len(), 3, "{:?}", report.outcomes);

    let delivered = tree(&paths.delivery_root());
    let shared = shared(&delivered);
    assert!(
        !shared.is_empty(),
        "the three maps deliver one shared asset: {delivered:?}"
    );

    // Every map that draws the artwork records the path it was published at,
    // with the digest it was delivered as, and that path is what the delivery
    // holds: nothing about the record is special-cased for a shared file.
    for resource in ["m1", "m2", "m3"] {
        let record = record(&paths, resource);
        for (relative, digest) in &shared {
            assert_eq!(
                record.files.get(relative),
                Some(digest),
                "{resource} does not record {relative}"
            );
            assert!(
                paths.delivery_root().join(relative).is_file(),
                "{relative} is delivered"
            );
        }
    }

    // The delivery matches its own lock and records, which a shared file no
    // record describes would break.
    let playground_dir = directory.join("playground");
    playground::sync(&paths, &playground_dir, true, false).expect("the sync verifies the delivery");
    let lock = Lock::load(&playground_dir.join(LOCK_NAME)).expect("the lock is written");
    assert_eq!(
        lock.files,
        playground::delivered_files(&paths.delivery_root()).expect("the delivery hashes"),
        "the lock describes every delivered file"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_later_failed_publication_neither_adds_nor_removes_a_shared_file() {
    if !engine() {
        return;
    }
    let directory = support::test_directory("publication-failed");
    let paths = corpus(&directory, ARTWORK);
    let report = build::run(&paths, &options()).expect("the corpus builds");
    assert_eq!(report.exit_code(), 0, "{:?}", report.outcomes);
    let playground_dir = directory.join("playground");
    playground::sync(&paths, &playground_dir, true, false).expect("the sync verifies the delivery");

    let published = tree(&paths.delivery_root());
    let owned = shared(&published);
    assert!(
        !owned.is_empty(),
        "the first build published shared artwork: {published:?}"
    );
    let records = tree(&paths.records_dir());
    let ledger = fs::read(paths.intermediate.join(OWNED_NAME)).expect("the ledger is written");
    let lock = fs::read(playground_dir.join(LOCK_NAME)).expect("the lock is written");

    // Two of the three maps are redrawn, so both would deliver a shared file the
    // delivery does not hold yet, and the delivered tree cannot be written at
    // all: every publication of theirs fails once it prepared what it delivers.
    // The third map still draws the published artwork, so its record keeps
    // claiming the shared file the first build delivered.
    for id in ["m1", "m2"] {
        fs::write(paths.source_path(id), source(id, REDRAWN)).expect("the source is redrawn");
    }
    let maps = paths.delivery_root().join("maps");
    let mode = fs::metadata(&maps)
        .expect("the delivered maps exist")
        .permissions();
    fs::set_permissions(&maps, fs::Permissions::from_mode(0o555))
        .expect("the delivered tree is made read-only");
    let failed = build::run(&paths, &options());
    fs::set_permissions(&maps, mode).expect("the delivered tree is writable again");
    let failed = failed.expect("a failed publication is reported, not fatal");

    assert_eq!(
        failed.exit_code(),
        1,
        "a failed publication fails the build"
    );
    assert_eq!(
        failed
            .outcomes
            .iter()
            .map(|outcome| (outcome.resource.as_str(), outcome.status))
            .collect::<Vec<_>>(),
        vec![
            ("m1", Status::Error),
            ("m2", Status::Error),
            ("m3", Status::Reused),
        ],
        "{:?}",
        failed.outcomes
    );

    // The delivery the failed attempt could not write is exactly the delivery the
    // first build published, down to the shared directory, its records and the
    // lock that describes it.
    assert_eq!(
        tree(&paths.delivery_root()),
        published,
        "a failed publication leaves the delivery exactly as it was"
    );
    assert_eq!(
        tree(&paths.records_dir()),
        records,
        "and its records exactly as they were"
    );
    assert_eq!(
        fs::read(paths.intermediate.join(OWNED_NAME)).expect("the ledger"),
        ledger,
        "and its ownership exactly as it was"
    );
    assert_eq!(
        fs::read(playground_dir.join(LOCK_NAME)).expect("the lock"),
        lock,
        "and the lock that describes it"
    );
    assert_eq!(
        shared(&tree(&paths.delivery_root())),
        owned,
        "the shared artwork an earlier record owns is still delivered"
    );
    assert!(
        playground::verify(&paths)
            .expect("the delivery is readable")
            .is_empty(),
        "the delivery still contradicts no record"
    );
    for id in ["m1", "m2"] {
        let failure = paths.failures_dir().join(format!("maps/{id}.json"));
        assert!(failure.is_file(), "the failure of {id} is recorded");
    }
    let _ = fs::remove_dir_all(&directory);
}
