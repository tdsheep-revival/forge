//! Decoding coverage for [`framewright::source::Document::load`].

use framewright::core::ids::{CharacterId, Depth};
use framewright::fixtures::{ColorTransformSpec, Drawing, Movie, Rgba, TagList, Transform};
use framewright::source::{
    Compression, Definition, DisplayRecord, Document, Error, PlacementUpdate,
};

/// A movie with one shape, one sprite, two frames and a labeled frame.
fn sample_tags() -> TagList {
    let mut sprite = TagList::new();
    sprite
        .place(1, 1)
        .show_frame()
        .update_transform(1, Transform::translate(5.0, 0.0))
        .show_frame()
        .remove(1);
    let mut tags = TagList::new();
    tags.background(Rgba::rgb(16, 32, 48))
        .shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 8.0, 4.0),
        )
        .sprite(2, 2, &sprite)
        .place(1, 2)
        .show_frame()
        .frame_label("walk")
        .replace(1, 2)
        .show_frame();
    tags
}

fn sample_movie() -> Movie {
    Movie::new()
        .version(13)
        .stage(-10.0, -20.0, 310.0, 220.0)
        .frame_rate_bits(24 * 256)
        .frame_count(2)
        .tags(&sample_tags())
}

#[test]
fn header_fields_decode() {
    let document = Document::load(&sample_movie().build_fws()).expect("fixture loads");
    assert_eq!(document.header.version, 13);
    assert_eq!(document.header.compression, Compression::None);
    assert_eq!(document.header.frame_count, 2);
    assert_eq!(document.header.frame_rate.numerator, 24 * 256);
    assert_eq!(document.header.frame_rate.denominator, 256);
    assert_eq!(document.header.stage.x_min, -10.0);
    assert_eq!(document.header.stage.y_min, -20.0);
    assert_eq!(document.header.stage.x_max, 310.0);
    assert_eq!(document.header.stage.y_max, 220.0);
    assert_eq!(
        document.background.map(|color| (color.r, color.g, color.b)),
        Some((16, 32, 48))
    );
}

#[test]
fn compressed_and_uncompressed_sources_decode_identically() {
    let movie = sample_movie();
    let mut plain = Document::load(&movie.build_fws()).expect("fixture loads");
    let compressed = Document::load(&movie.build_cws()).expect("fixture loads");
    assert_eq!(compressed.header.compression, Compression::Zlib);
    plain.header.compression = Compression::Zlib;
    assert_eq!(plain, compressed);
}

#[test]
fn definitions_and_timelines_decode() {
    let document = Document::load(&sample_movie().build_fws()).expect("fixture loads");
    assert_eq!(document.root, CharacterId::ROOT);
    assert!(matches!(
        document.definition(CharacterId::new(1)),
        Some(Definition::Shape(shape)) if shape.bounds.x_max == 8.0
    ));
    assert!(matches!(
        document.definition(CharacterId::new(2)),
        Some(Definition::Sprite(sprite)) if sprite.frame_count == 2
    ));
    assert!(document.definition(CharacterId::new(3)).is_none());

    let root = document.timeline(CharacterId::ROOT).expect("root timeline");
    assert_eq!(root.frames.len(), 2);
    assert_eq!(root.labels.len(), 1);
    assert_eq!(root.labels[0].0, "walk");
    assert_eq!(root.labels[0].1.get(), 1);
    assert_eq!(root.frames[0].records.len(), 1);
    assert!(matches!(root.frames[0].records[0], DisplayRecord::Place(_)));

    let sprite = document
        .timeline(CharacterId::new(2))
        .expect("sprite timeline");
    assert_eq!(sprite.frames.len(), 2);
    let update = match &sprite.frames[1].records[0] {
        DisplayRecord::Update(PlacementUpdate {
            depth,
            character: None,
            matrix,
            ..
        }) => {
            assert_eq!(*depth, Depth::new(1));
            matrix.expect("the update carries a transform").tx
        }
        other => panic!("expected a transform update, got {other:?}"),
    };
    assert_eq!(update, 5.0);
}

#[test]
fn replacement_records_start_a_new_character() {
    let document = Document::load(&sample_movie().build_fws()).expect("fixture loads");
    let root = document.timeline(CharacterId::ROOT).expect("root timeline");
    match &root.frames[1].records[0] {
        DisplayRecord::Update(PlacementUpdate {
            character: Some(character),
            ..
        }) => assert_eq!(*character, CharacterId::new(2)),
        other => panic!("expected a replacement, got {other:?}"),
    }
}

#[test]
fn hidden_placements_keep_their_visibility() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(0, 0, 255), 0.0, 0.0, 4.0, 4.0),
    )
    .place_hidden(3, 1)
    .show_frame();
    let document = Document::load(&Movie::new().tags(&tags).build_fws()).expect("fixture loads");
    let root = document.timeline(CharacterId::ROOT).expect("root timeline");
    match &root.frames[0].records[0] {
        DisplayRecord::Place(placement) => {
            assert!(!placement.visible);
            assert_eq!(placement.depth, Depth::new(3));
        }
        other => panic!("expected a placement, got {other:?}"),
    }
}

#[test]
fn filters_and_masks_decode() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(0, 255, 0), 0.0, 0.0, 4.0, 4.0),
    )
    .place_masked(1, 1, 4)
    .place_blurred(2, 1, 2.5)
    .show_frame();
    let document = Document::load(&Movie::new().tags(&tags).build_fws()).expect("fixture loads");
    let root = document.timeline(CharacterId::ROOT).expect("root timeline");
    match (&root.frames[0].records[0], &root.frames[0].records[1]) {
        (DisplayRecord::Place(masked), DisplayRecord::Place(blurred)) => {
            assert_eq!(masked.clip_depth, Some(Depth::new(4)));
            assert_eq!(masked.name.as_deref(), Some("instance"));
            match blurred.filters.as_slice() {
                [framewright::source::Filter::Blur(blur)] => {
                    assert_eq!(blur.blur_x, 2.5);
                    assert_eq!(blur.passes, 1);
                }
                other => panic!("expected one blur filter, got {other:?}"),
            }
        }
        other => panic!("expected two placements, got {other:?}"),
    }
}

#[test]
fn color_transforms_decode() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(9, 9, 9), 0.0, 0.0, 4.0, 4.0),
    )
    .place_tinted(1, 1, ColorTransformSpec::HALF)
    .show_frame();
    let document = Document::load(&Movie::new().tags(&tags).build_fws()).expect("fixture loads");
    let root = document.timeline(CharacterId::ROOT).expect("root timeline");
    match &root.frames[0].records[0] {
        DisplayRecord::Place(placement) => {
            assert_eq!(placement.color.multiply, [0.5; 4]);
            assert_eq!(placement.color.offset, [0.0; 4]);
        }
        other => panic!("expected a placement, got {other:?}"),
    }
}

#[test]
fn sprite_frame_count_must_match_its_show_frames() {
    let mut sprite = TagList::new();
    sprite.show_frame();
    let mut tags = TagList::new();
    tags.sprite(1, 3, &sprite);
    let error = Document::load(&Movie::new().tags(&tags).build_fws())
        .expect_err("a mismatched sprite frame count is malformed");
    assert!(error.to_string().contains("declares 3 frames"), "{error}");
}

#[test]
fn damaged_containers_are_malformed() {
    let fws = sample_movie().build_fws();
    let cws = sample_movie().build_cws();

    let too_small = Document::load(&fws[..4]).expect_err("short file");
    assert!(matches!(too_small, Error::Malformed { .. }));

    let mut bad_signature = fws.clone();
    bad_signature[..3].copy_from_slice(b"ABC");
    assert!(matches!(
        Document::load(&bad_signature),
        Err(Error::Malformed { .. })
    ));

    let mut bad_version = fws.clone();
    bad_version[3] = 0;
    assert!(matches!(
        Document::load(&bad_version),
        Err(Error::Malformed { .. })
    ));

    let mut future_version = fws.clone();
    future_version[3] = 200;
    assert!(matches!(
        Document::load(&future_version),
        Err(Error::Malformed { .. })
    ));

    let mut over_long = fws.clone();
    over_long[4..8].copy_from_slice(&((fws.len() + 4) as u32).to_le_bytes());
    let over_long = Document::load(&over_long).expect_err("declared length is too long");
    assert!(
        over_long.to_string().contains("length mismatch"),
        "{over_long}"
    );

    let mut skipped_end = fws[..fws.len() - 2].to_vec();
    let length = skipped_end.len() as u32;
    skipped_end[4..8].copy_from_slice(&length.to_le_bytes());
    let skipped_end = Document::load(&skipped_end).expect_err("no End tag");
    assert!(skipped_end.to_string().contains("End tag"), "{skipped_end}");

    let mut trailing = fws.clone();
    trailing.extend_from_slice(&[0, 0]);
    let length = trailing.len() as u32;
    trailing[4..8].copy_from_slice(&length.to_le_bytes());
    let trailing = Document::load(&trailing).expect_err("trailing bytes");
    assert!(
        trailing.to_string().contains("trailing bytes"),
        "{trailing}"
    );

    let mut bad_zlib = cws.clone();
    let middle = bad_zlib.len() / 2;
    bad_zlib[middle] ^= 0xff;
    let bad_zlib = Document::load(&bad_zlib).expect_err("corrupt zlib payload");
    assert!(matches!(bad_zlib, Error::Malformed { .. }), "{bad_zlib}");

    let mut trailing_zlib = cws.clone();
    trailing_zlib.push(0x5a);
    let trailing_zlib = Document::load(&trailing_zlib).expect_err("bytes after the zlib stream");
    assert!(
        trailing_zlib.to_string().contains("zlib"),
        "{trailing_zlib}"
    );
}

#[test]
fn lzma_sources_are_explicitly_unsupported() {
    let mut zws = sample_movie().build_fws();
    zws[..3].copy_from_slice(b"ZWS");
    let error = Document::load(&zws).expect_err("ZWS is unsupported");
    assert!(matches!(error, Error::Unsupported { .. }), "{error}");
    assert!(error.to_string().contains("LZMA"), "{error}");
}

#[test]
fn morph_shapes_are_explicitly_unsupported() {
    let mut tags = TagList::new();
    tags.morph_shape(7).show_frame();
    let error = Document::load(&Movie::new().tags(&tags).build_fws())
        .expect_err("morph shapes are unsupported");
    assert!(matches!(error, Error::Unsupported { .. }), "{error}");
    assert!(error.to_string().contains("morph shapes"), "{error}");
    assert!(error.to_string().contains("character 7"), "{error}");
}

#[test]
fn bitmap_fills_are_explicitly_unsupported() {
    let bitmap_fill = Drawing::new(vec![framewright::fixtures::Layer {
        fills: vec![framewright::fixtures::FillSpec::Bitmap {
            character: 9,
            repeating: true,
            smoothed: true,
        }],
        strokes: Vec::new(),
        subpaths: vec![framewright::fixtures::SubPath {
            fill: Some(1),
            stroke: None,
            ops: framewright::fixtures::rectangle_ops(0.0, 0.0, 4.0, 4.0),
        }],
    }]);
    let mut tags = TagList::new();
    tags.shape(3, &bitmap_fill).show_frame();
    let error = Document::load(&Movie::new().tags(&tags).build_fws())
        .expect_err("bitmap fills are unsupported");
    assert!(error.to_string().contains("bitmap fill"), "{error}");
}

#[test]
fn abc_payloads_are_retained_per_timeline() {
    let mut sprite = TagList::new();
    sprite.do_abc(b"abc-in-sprite").show_frame();
    let mut tags = TagList::new();
    tags.do_abc(b"abc-at-root")
        .sprite(1, 1, &sprite)
        .place(1, 1)
        .show_frame();
    let document = Document::load(&Movie::new().tags(&tags).build_fws()).expect("fixture loads");
    let root = document.timeline(CharacterId::ROOT).expect("root timeline");
    assert_eq!(root.abc.len(), 1);
    assert_eq!(root.abc[0].bytes, b"abc-at-root");
    assert_eq!(root.abc[0].frame.get(), 0);
    let sprite = document
        .timeline(CharacterId::new(1))
        .expect("sprite timeline");
    assert_eq!(sprite.abc.len(), 1);
    assert_eq!(sprite.abc[0].bytes, b"abc-in-sprite");
}
