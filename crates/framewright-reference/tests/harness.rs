//! Harness coverage that needs no rendering device.
//!
//! The synthetic source is built with `framewright`'s fixture builders, so the
//! oracle is exercised against a tag stream the test controls completely; only
//! capture and compare need a GPU and stay manual.

use framewright::fixtures::{Drawing, Movie, Rgba, TagList, Transform};
use framewright_reference::harness::{Library, Pose, build_harness, even_viewport_dimension};

/// A library source exporting `Actor`: a one-frame wrapper holding a
/// four-direction selector, whose frames each place an animated sprite.
fn library_source() -> Vec<u8> {
    let animated = {
        let mut sprite = TagList::new();
        sprite
            .place(1, 1)
            .show_frame()
            .update_transform(1, Transform::translate(3.0, 0.0))
            .show_frame();
        sprite
    };
    let selector = {
        let mut sprite = TagList::new();
        for (label, character) in [("d", 10u16), ("l", 11), ("u", 12), ("r", 13)] {
            sprite.frame_label(label).place(1, character).show_frame();
        }
        sprite
    };
    let mut wrapper = TagList::new();
    wrapper
        .place_transformed(1, 20, Transform::translate(10.0, 20.0))
        .show_frame();

    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 6.0, 6.0),
    )
    .sprite(10, 2, &animated)
    .sprite(11, 2, &animated)
    .sprite(12, 2, &animated)
    .sprite(13, 2, &animated)
    .sprite(20, 4, &selector)
    .sprite(2, 1, &wrapper)
    .export(2, "Actor")
    .place(1, 2)
    .show_frame();
    Movie::new().tags(&tags).build_cws()
}

/// The root placements of a written harness movie.
fn harness_placements(bytes: &[u8]) -> Vec<(u16, u16, swf::Matrix)> {
    let buffer = swf::decompress_swf(bytes).expect("the harness movie loads");
    let movie = swf::parse_swf(&buffer).expect("the harness movie parses");
    assert_eq!(movie.header.num_frames(), 1, "the harness has one frame");
    assert_eq!(
        movie.header.compression(),
        swf::Compression::None,
        "the harness is uncompressed"
    );
    movie
        .tags
        .iter()
        .filter_map(|tag| match tag {
            swf::Tag::PlaceObject(place) => {
                let swf::PlaceObjectAction::Place(character) = place.action else {
                    panic!("the harness places, never modifies");
                };
                Some((
                    character,
                    place.depth,
                    place.matrix.expect("the harness always sets a matrix"),
                ))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_harness_shows_the_requested_character_at_its_pose() {
    let source = library_source();
    let library = Library::read(&source).expect("the source reduces");
    let root = library
        .resolve_export("Actor")
        .expect("the export resolves");
    assert_eq!(root, 2);

    // Without a direction the export itself is drawn.
    let harness = build_harness(
        &source,
        &Pose {
            character: root,
            matrix: swf::Matrix::IDENTITY,
        },
    )
    .expect("the harness writes");
    let placements = harness_placements(&harness);
    assert_eq!(placements.len(), 1);
    assert_eq!(placements[0].0, 2);
    assert_eq!(placements[0].1, 1);

    // The harness keeps every definition, so the artwork is still authored.
    let definitions =
        swf::parse_swf(&swf::decompress_swf(&harness[..]).expect("the harness loads"))
            .expect("the harness parses")
            .tags
            .iter()
            .filter(|tag| matches!(tag, swf::Tag::DefineSprite(_) | swf::Tag::DefineShape(_)))
            .count();
    assert_eq!(definitions, 7, "one shape, five sprites and the wrapper");
}

#[test]
fn directions_select_the_labeled_frame_of_the_selector() {
    let source = library_source();
    let library = Library::read(&source).expect("the source reduces");
    let root = library
        .resolve_export("Actor")
        .expect("the export resolves");
    let selector = library
        .find_selector(root)
        .expect("the selector walk succeeds")
        .expect("the export holds a selector");
    assert_eq!(selector.character, 20);
    assert_eq!(
        selector.matrix.tx.to_pixels(),
        10.0,
        "the walk accumulates the placement"
    );
    assert_eq!(selector.matrix.ty.to_pixels(), 20.0);

    for (direction, expected) in [("d", 10), ("l", 11), ("u", 12), ("r", 13)] {
        let pose = library
            .direction_pose(&selector, direction)
            .expect("the direction selects a child");
        assert_eq!(pose.character, expected, "direction {direction}");
        assert_eq!(pose.matrix.tx.to_pixels(), 10.0);
    }
    assert!(
        library.direction_pose(&selector, "x").is_err(),
        "an unknown direction is rejected"
    );
}

#[test]
fn a_plain_export_has_no_selector() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(0, 0, 0), 0.0, 0.0, 4.0, 4.0),
    )
    .export(1, "Plain")
    .place(1, 1)
    .show_frame();
    let source = Movie::new().tags(&tags).build_cws();
    let library = Library::read(&source).expect("the source reduces");
    let root = library
        .resolve_export("Plain")
        .expect("the export resolves");
    assert!(
        library
            .find_selector(root)
            .expect("the selector walk succeeds")
            .is_none()
    );
    let error = library
        .resolve_export("Missing")
        .expect_err("an unknown export is reported");
    assert!(error.contains("\"Plain\""), "{error}");
}

#[test]
fn viewports_are_even_and_never_empty() {
    assert_eq!(even_viewport_dimension(swf::Twips::from_pixels(320.0)), 320);
    assert_eq!(even_viewport_dimension(swf::Twips::from_pixels(321.0)), 322);
    assert_eq!(even_viewport_dimension(swf::Twips::ZERO), 2);
}

#[test]
fn the_recorded_revision_matches_the_workspace_pin() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
            .expect("the workspace manifest is readable");
    assert!(
        manifest.contains(framewright_reference::RUFFLE_REVISION),
        "RUFFLE_REVISION does not match the workspace pin"
    );
}
