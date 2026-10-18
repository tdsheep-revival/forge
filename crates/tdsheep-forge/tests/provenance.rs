//! Coverage for canonical fingerprints and the conversion records built on them.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::json;
use tdsheep_forge::build::fingerprint::{
    self, ABSENT_EXTENSION, ArtworkInput, CompilerIdentity, Toolchain,
};
use tdsheep_forge::build::provenance::{self, ConversionRecord, Options, RECORD_SCHEMA};
use tdsheep_forge::build::source_digest::tree_digest;
use tdsheep_forge::compile::Diagnostics;

/// Returns a synthetic compiler identity, one distinct digest per part.
fn identity() -> CompilerIdentity {
    CompilerIdentity {
        sources: "1".repeat(64),
        runtime: "2".repeat(64),
        toolchain: "3".repeat(64),
        extension: "4".repeat(64),
    }
}

/// Returns the diagnostics a synthetic conversion reports.
fn diagnostics() -> Diagnostics {
    Diagnostics {
        export: "m1".to_string(),
        fps: 24.0,
        atlas_pages: 1,
        deduplicated_static_symbols: 2,
        animation_bytes: 512,
        embedded_atlas_pages: 1,
        catalog_keys: vec!["D_m1".to_string(), "m1".to_string()],
    }
}

/// Returns the options a synthetic conversion ran with.
fn options() -> Options {
    Options::new("rendering", BTreeMap::from([("10".to_string(), 24.0)]))
}

/// Returns a record that exercises every field.
fn sample_record() -> ConversionRecord {
    let files = BTreeMap::from([("monsters/m1/animation.zip".to_string(), "f".repeat(64))]);
    ConversionRecord {
        recipe: "monsters".to_string(),
        resource: "m1".to_string(),
        artwork_fingerprint: "a".repeat(64),
        catalog_fingerprint: "b".repeat(64),
        build_fingerprint: "c".repeat(64),
        compiler_identity: identity(),
        options: Some(options()),
        consumed: BTreeMap::from([("swf".to_string(), "e".repeat(64))]),
        delivery_hash: fingerprint::aggregate(&files),
        files,
        diagnostics: serde_json::to_value(diagnostics()).expect("the diagnostics serialize"),
        toolchain: BTreeMap::from([("godot".to_string(), Some("4.7.2".to_string()))]),
        ..ConversionRecord::default()
    }
}

/// Fingerprints one synthetic artwork projection.
fn artwork(
    consumed: &BTreeMap<String, String>,
    options: &Options,
    stage: &BTreeMap<String, String>,
    compiler: &CompilerIdentity,
    runtime: &str,
) -> String {
    fingerprint::artwork_fingerprint(&ArtworkInput {
        consumed,
        options,
        corpus_stage: stage,
        compiler_identity: compiler,
        runtime_fingerprint: runtime,
    })
    .expect("the projection encodes")
}

#[test]
fn a_projection_encodes_canonically() {
    let value = json!({"b": [1, 2], "a": {"d": true, "c": null}});
    let encoded = String::from_utf8(fingerprint::canonical_json(&value).expect("it encodes"))
        .expect("canonical JSON is UTF-8");
    assert_eq!(
        encoded, r#"{"a":{"c":null,"d":true},"b":[1,2]}"#,
        "keys are sorted and no insignificant whitespace survives"
    );

    let reordered = json!({"a": {"c": null, "d": true}, "b": [1, 2]});
    assert_eq!(
        fingerprint::fingerprint(&value).expect("it encodes"),
        fingerprint::fingerprint(&reordered).expect("it encodes"),
        "two equal projections fingerprint the same whatever order they were built in"
    );
}

#[test]
fn the_empty_projection_fingerprints_the_empty_object() {
    assert_eq!(fingerprint::empty(), fingerprint::sha256_bytes(b"{}"));
    assert_eq!(
        fingerprint::empty(),
        fingerprint::fingerprint(&BTreeMap::<String, String>::new()).expect("it encodes")
    );
}

#[test]
fn every_part_of_the_recorded_compiler_identity_is_a_digest() {
    let current = CompilerIdentity::current();
    for (part, digest) in [
        ("sources", &current.sources),
        ("runtime", &current.runtime),
        ("toolchain", &current.toolchain),
    ] {
        assert_eq!(
            digest.len(),
            64,
            "the build script records one {part} digest"
        );
        assert!(
            digest
                .chars()
                .all(|character| character.is_ascii_hexdigit()),
            "unexpected {part} {digest}"
        );
    }
    let extension = &current.extension;
    assert!(
        extension == ABSENT_EXTENSION
            || (extension.len() == 64
                && extension
                    .chars()
                    .all(|character| character.is_ascii_hexdigit())),
        "the extension is a digest or the absent marker, got {extension}"
    );
}

#[test]
fn a_compiler_identity_names_the_parts_that_differ() {
    let base = identity();
    assert!(base.differing_parts(&base).is_empty());

    let mut sources = base.clone();
    sources.sources = "0".repeat(64);
    assert_eq!(sources.differing_parts(&base), ["sources"]);

    let mut both = sources.clone();
    both.toolchain = "0".repeat(64);
    assert_eq!(both.differing_parts(&base), ["sources", "toolchain"]);
}

#[test]
fn a_tree_digest_depends_on_content_alone() {
    let directory = support::test_directory("tree-digest");
    let tree = directory.join("crate");
    fs::create_dir_all(tree.join("nested")).expect("the synthetic tree is created");
    fs::write(tree.join("a.rs"), b"a").expect("a source file is written");
    fs::write(tree.join("nested/b.rs"), b"b").expect("a nested source file is written");
    fs::write(directory.join("outside.txt"), b"outside").expect("an outside file is written");

    let first = tree_digest(&directory, &["crate"]).expect("the tree is readable");
    assert_eq!(
        first,
        tree_digest(&directory, &["crate"]).expect("the tree is readable"),
        "two digests of one unchanged tree are equal"
    );
    assert_ne!(
        first,
        tree_digest(&directory, &[]).expect("no trees digest the empty list"),
        "a tree is not the same as no trees"
    );

    fs::write(tree.join("a.rs"), b"A").expect("the source file is edited");
    let edited = tree_digest(&directory, &["crate"]).expect("the tree is readable");
    assert_ne!(
        first, edited,
        "a file inside the fingerprinted set moves the digest"
    );

    fs::write(directory.join("outside.txt"), b"changed").expect("the outside file is edited");
    assert_eq!(
        edited,
        tree_digest(&directory, &["crate"]).expect("the tree is readable"),
        "a file outside the fingerprinted set does not"
    );

    assert!(
        tree_digest(&directory, &["missing"]).is_err(),
        "a tree that cannot be read is an error, never a silently empty digest"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn an_artwork_fingerprint_covers_every_input() {
    let consumed = BTreeMap::from([("swf".to_string(), "1".repeat(64))]);
    let stage = BTreeMap::from([("monsters/shared/atlas_0.svg".to_string(), "2".repeat(64))]);
    let base = artwork(&consumed, &options(), &stage, &identity(), "runtime");

    let other_consumed = BTreeMap::from([("swf".to_string(), "3".repeat(64))]);
    let other_stage = BTreeMap::from([("monsters/shared/atlas_0.svg".to_string(), "4".repeat(64))]);
    let mut other_profile = options();
    other_profile.profile = "size".to_string();
    let mut other_rates = options();
    other_rates
        .sprite_frame_rates
        .insert("11".to_string(), 30.0);
    // One identity part at a time, so the fingerprint provably covers each.
    let mut other_sources = identity();
    other_sources.sources = "5".repeat(64);
    let mut other_toolchain = identity();
    other_toolchain.toolchain = "6".repeat(64);
    let mut other_extension = identity();
    other_extension.extension = ABSENT_EXTENSION.to_string();

    let varied = [
        artwork(&other_consumed, &options(), &stage, &identity(), "runtime"),
        artwork(&consumed, &other_profile, &stage, &identity(), "runtime"),
        artwork(&consumed, &other_rates, &stage, &identity(), "runtime"),
        artwork(&consumed, &options(), &other_stage, &identity(), "runtime"),
        artwork(&consumed, &options(), &stage, &other_sources, "runtime"),
        artwork(&consumed, &options(), &stage, &other_toolchain, "runtime"),
        artwork(&consumed, &options(), &stage, &other_extension, "runtime"),
        artwork(&consumed, &options(), &stage, &identity(), "other runtime"),
    ];
    let unique: BTreeSet<&String> = varied.iter().chain([&base]).collect();
    assert_eq!(
        unique.len(),
        varied.len() + 1,
        "every input changes the artwork fingerprint"
    );
}

#[test]
fn the_build_fingerprint_covers_the_artwork_and_the_toolchain() {
    let toolchain: Toolchain = BTreeMap::from([("godot".to_string(), Some("4.7.2".to_string()))]);
    let missing: Toolchain = BTreeMap::from([("godot".to_string(), None)]);
    let artwork = "a".repeat(64);

    let base = fingerprint::build_fingerprint(&artwork, &toolchain).expect("it encodes");
    assert_eq!(
        base,
        fingerprint::build_fingerprint(&artwork, &toolchain).expect("it encodes"),
        "the same artwork and tools fingerprint the same"
    );
    assert_ne!(
        base,
        fingerprint::build_fingerprint("b".repeat(64).as_str(), &toolchain).expect("it encodes")
    );
    assert_ne!(
        base,
        fingerprint::build_fingerprint(&artwork, &missing).expect("it encodes")
    );
}

#[test]
fn a_delivery_hash_ignores_the_order_the_files_were_recorded_in() {
    let first = BTreeMap::from([
        ("a.zip".to_string(), "1".repeat(64)),
        ("b.zip".to_string(), "2".repeat(64)),
    ]);
    let second = BTreeMap::from([
        ("b.zip".to_string(), "2".repeat(64)),
        ("a.zip".to_string(), "1".repeat(64)),
    ]);
    assert_eq!(
        fingerprint::aggregate(&first),
        fingerprint::aggregate(&second)
    );
    assert_ne!(
        fingerprint::aggregate(&first),
        fingerprint::aggregate(&BTreeMap::from([("a.zip".to_string(), "1".repeat(64))]))
    );
}

#[test]
fn a_record_round_trips_through_its_file() {
    let directory = support::test_directory("record-round-trip");
    let path = provenance::record_path(&directory.join("records"), "monsters", "m1");
    let record = sample_record();
    assert_eq!(record.schema, RECORD_SCHEMA);
    provenance::write_record(&path, &record).expect("the record is written");

    let text = fs::read_to_string(&path).expect("the record is readable");
    assert!(
        !text.contains(&directory.to_string_lossy().to_string()),
        "a record never carries the path it was written to:\n{text}"
    );
    assert!(
        text.ends_with("}\n"),
        "the record ends with a newline so a diff stays clean"
    );

    let loaded = provenance::load_record(&path).expect("the record loads");
    assert_eq!(loaded, record, "every field survives the round trip");
    assert_eq!(loaded.delivery_hash, fingerprint::aggregate(&loaded.files));
    assert_eq!(loaded.consumed["swf"], "e".repeat(64));
    let recorded = loaded.options.expect("the options are recorded");
    assert_eq!(recorded.profile, "rendering");
    assert_eq!(recorded.sprite_frame_rates["10"], 24.0);
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn writing_a_record_recomputes_its_delivery_hash() {
    let directory = support::test_directory("record-hash");
    let path = provenance::record_path(&directory.join("records"), "monsters", "m1");
    let mut record = sample_record();
    record.delivery_hash = "stale".to_string();
    provenance::write_record(&path, &record).expect("the record is written");

    let loaded = provenance::load_record(&path).expect("the record loads");
    assert_eq!(loaded.delivery_hash, fingerprint::aggregate(&loaded.files));
    assert_ne!(loaded.delivery_hash, "stale");
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_record_from_another_schema_is_not_reused() {
    let directory = support::test_directory("record-schema");
    let path = provenance::record_path(&directory.join("records"), "monsters", "m1");
    fs::create_dir_all(path.parent().expect("the record has a parent"))
        .expect("the record directory is created");

    let mut payload =
        serde_json::to_value(sample_record()).expect("the record serializes to a value");
    payload["schema"] = json!(1);
    fs::write(
        &path,
        serde_json::to_vec_pretty(&payload).expect("the payload serializes"),
    )
    .expect("the foreign record is written");

    assert_eq!(
        RECORD_SCHEMA, 3,
        "this build never reads the reference schema"
    );
    assert!(
        provenance::load_record(&path).is_none(),
        "a record of another schema is rejected instead of misread"
    );
    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_record_is_current_only_while_every_delivered_file_matches() {
    let directory = support::test_directory("record-current");
    let delivery = directory.join("delivered/monsters/m1");
    fs::create_dir_all(&delivery).expect("the resource directory is created");
    let archive = delivery.join("animation.zip");
    let report = delivery.join("conversion_diagnostics.json");
    fs::write(&archive, b"archive").expect("the archive is written");
    fs::write(&report, b"report").expect("the report is written");

    let record = ConversionRecord {
        recipe: "monsters".to_string(),
        resource: "m1".to_string(),
        files: BTreeMap::from([
            (
                "monsters/m1/animation.zip".to_string(),
                fingerprint::sha256_bytes(b"archive"),
            ),
            (
                "monsters/m1/conversion_diagnostics.json".to_string(),
                fingerprint::sha256_bytes(b"report"),
            ),
        ]),
        ..ConversionRecord::default()
    };
    let root = directory.join("delivered");
    assert!(provenance::record_is_current(&record, &root));

    fs::write(&report, b"edited").expect("the report is edited");
    assert!(
        !provenance::record_is_current(&record, &root),
        "an edited delivered file is not current"
    );
    fs::write(&report, b"report").expect("the report is restored");
    fs::remove_file(&archive).expect("the archive is removed");
    assert!(
        !provenance::record_is_current(&record, &root),
        "a missing delivered file is not current"
    );
    let _ = fs::remove_dir_all(&directory);
}
