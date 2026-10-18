//! Pixel coverage for the symbol walker's winding rule and placement
//! visibility.
//!
//! Every source is synthesized from `framewright`'s fixture builders. The
//! assertions rasterize the markup the static walker and the bake step produce,
//! so an even-odd mask's hole and a hidden child's absence are asserted as the
//! pixels a renderer would draw, not as a string the test happens to match.

mod support;

use std::collections::BTreeMap;

use framewright::core::geometry::Rect;
use framewright::core::ids::CharacterId;
use framewright::fixtures::{
    Drawing, FillSpec, Layer, Movie, Rgba, SubPath, TagList, rectangle_ops,
};
use framewright::render::symbols::{StaticBody, StaticSymbols};
use framewright::shape::Winding;
use framewright::source::Document;
use framewright::timeline::{Action, Animation, Export};
use support::rasterize;

/// Loads a fixture movie as a document.
fn document(tags: &TagList) -> Document {
    Document::load(&Movie::new().tags(tags).build_fws()).expect("the fixture loads")
}

/// A filled rectangle subpath with one style.
fn filled_rect(x: f32, y: f32, width: f32, height: f32) -> SubPath {
    SubPath {
        fill: Some(1),
        stroke: None,
        ops: rectangle_ops(x, y, width, height),
    }
}

/// A mask shape of two nested contours in one fill, so the winding rule alone
/// decides whether the inner contour is a hole.
fn nested_mask(nonzero: bool) -> Drawing {
    let drawing = Drawing::new(vec![Layer {
        fills: vec![FillSpec::Solid(Rgba::rgb(20, 20, 20))],
        strokes: Vec::new(),
        subpaths: vec![
            filled_rect(0.0, 0.0, 20.0, 20.0),
            filled_rect(6.0, 6.0, 8.0, 8.0),
        ],
    }]);
    if nonzero {
        drawing.with_nonzero_winding()
    } else {
        drawing
    }
}

/// A target shape covering the whole mask, so the mask decides every pixel.
fn mask_target() -> Drawing {
    Drawing::solid_rect(Rgba::rgb(200, 40, 40), 0.0, 0.0, 20.0, 20.0)
}

/// Builds one masked sprite: the mask at depth one covers the target at depth
/// two.
fn masked_sprite(nonzero: bool) -> TagList {
    let mut tags = TagList::new();
    tags.shape(1, &nested_mask(nonzero));
    tags.shape(2, &mask_target());
    let mut sprite = TagList::new();
    sprite.place_masked(1, 1, 2).place(2, 2).show_frame();
    tags.sprite(3, 1, &sprite);
    tags
}

/// Renders the masked sprite as a static symbol.
fn static_mask(nonzero: bool) -> StaticBody {
    let document = document(&masked_sprite(nonzero));
    let mut symbols = StaticSymbols::new(&document);
    symbols
        .body(CharacterId::new(3), "mask_3")
        .expect("the static sprite renders")
}

#[test]
fn an_even_odd_mask_punches_its_hole() {
    let rendered = static_mask(false);
    let mask = rendered
        .clip
        .iter()
        .find(|piece| piece.data.contains("M6 6"))
        .expect("the nested mask outline is clip geometry");
    assert_eq!(mask.winding, Winding::EvenOdd);

    let raster = rasterize(&rendered.body, 20.0, 20.0, 4.0);
    assert_eq!((raster.width(), raster.height()), (80, 80));
    assert!(raster.opaque(2 * 4, 10 * 4), "the border is drawn");
    assert!(
        !raster.opaque(10 * 4, 10 * 4),
        "the even-odd hole is transparent"
    );
}

#[test]
fn a_non_zero_mask_keeps_its_hole_filled() {
    let rendered = static_mask(true);
    let mask = rendered
        .clip
        .iter()
        .find(|piece| piece.data.contains("M6 6"))
        .expect("the nested mask outline is clip geometry");
    assert_eq!(mask.winding, Winding::NonZero);

    let raster = rasterize(&rendered.body, 20.0, 20.0, 4.0);
    assert!(raster.opaque(2 * 4, 10 * 4), "the border is drawn");
    assert!(
        raster.opaque(10 * 4, 10 * 4),
        "a non-zero winding fills the inner contour"
    );
}

/// Compiles one source whose directional clip is built by the caller.
///
/// `definitions` registers the characters the clip places; the clip itself is
/// registered as character 10 at depth one of every direction label.
fn compile(definitions: impl FnOnce(&mut TagList), clip: &TagList, frames: u16) -> Animation {
    let mut tags = TagList::new();
    definitions(&mut tags);
    tags.sprite(10, frames, clip);
    let mut selector = TagList::new();
    for label in ["d", "l", "u", "r"] {
        selector.frame_label(label).place(1, 10).show_frame();
    }
    tags.sprite(30, 4, &selector);
    let mut wrapper = TagList::new();
    wrapper.place(1, 30).show_frame();
    tags.sprite(40, 1, &wrapper)
        .export(40, "Actor")
        .place(1, 40)
        .show_frame();

    let bytes = Movie::new().tags(&tags).build_fws();
    let document = Document::load(&bytes).expect("the fixture loads");
    let root = *document.exports.get("Actor").expect("the export exists");
    framewright::timeline::compile(
        &document,
        &Export {
            root,
            sprite_fps: BTreeMap::new(),
        },
    )
    .expect("the source compiles")
}

/// Returns one direction's action by name.
fn action<'a>(animation: &'a Animation, direction: &str, name: &str) -> &'a Action {
    let direction = animation
        .directions
        .iter()
        .find(|entry| entry.name == direction)
        .expect("the direction exists");
    let index = direction
        .actions
        .iter()
        .find(|(action, _)| action == name)
        .map(|(_, index)| *index)
        .expect("the action exists");
    &animation.actions[index]
}

/// Builds one masked clip with two authored frames.
fn masked_clip(nonzero: bool, definitions: &mut TagList) {
    definitions.shape(1, &nested_mask(nonzero));
    definitions.shape(2, &mask_target());
}

/// Returns the baked mask symbol of the first walk step.
fn baked_mask_symbol(animation: &Animation) -> &framewright::timeline::Symbol {
    let walk = action(animation, "down", "walk");
    assert_eq!(walk.steps[0].placements.len(), 1, "the span is one drawing");
    let symbol = &animation.symbols[walk.steps[0].placements[0].symbol];
    assert!(symbol.key.starts_with("mask:"), "{}", symbol.key);
    symbol
}

#[test]
fn an_even_odd_mask_punches_its_hole_in_a_baked_symbol() {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place_masked(1, 1, 2)
        .place(2, 2)
        .show_frame()
        .place_masked(1, 1, 2)
        .place(2, 2)
        .show_frame();
    let animation = compile(|tags| masked_clip(false, tags), &clip, 2);

    let symbol = baked_mask_symbol(&animation);
    let raster = rasterize(&symbol.body, 20.0, 20.0, 4.0);
    assert!(raster.opaque(2 * 4, 10 * 4), "the border is drawn");
    assert!(
        !raster.opaque(10 * 4, 10 * 4),
        "the even-odd hole is transparent"
    );
}

#[test]
fn a_non_zero_mask_keeps_its_hole_filled_in_a_baked_symbol() {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place_masked(1, 1, 2)
        .place(2, 2)
        .show_frame()
        .place_masked(1, 1, 2)
        .place(2, 2)
        .show_frame();
    let animation = compile(|tags| masked_clip(true, tags), &clip, 2);

    let symbol = baked_mask_symbol(&animation);
    let raster = rasterize(&symbol.body, 20.0, 20.0, 4.0);
    assert!(raster.opaque(2 * 4, 10 * 4), "the border is drawn");
    assert!(
        raster.opaque(10 * 4, 10 * 4),
        "a non-zero winding fills the inner contour"
    );
}

/// Builds one static sprite holding a visible child at the origin and a hidden
/// child offset to the right.
fn visibility_sprite(visible: u16, hidden: u16) -> TagList {
    let mut sprite = TagList::new();
    sprite
        .place(1, visible)
        .place_hidden(2, hidden)
        .show_frame();
    sprite
}

/// Registers the visible and hidden shapes of the visibility fixture.
fn visibility_shapes(tags: &mut TagList) {
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 40, 40), 0.0, 0.0, 4.0, 4.0),
    );
    tags.shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(40, 200, 40), 10.0, 0.0, 4.0, 4.0),
    );
}

#[test]
fn a_hidden_child_leaves_a_static_symbol() {
    let mut tags = TagList::new();
    visibility_shapes(&mut tags);
    tags.sprite(3, 1, &visibility_sprite(1, 2));
    let document = document(&tags);
    let mut symbols = StaticSymbols::new(&document);
    let rendered = symbols
        .body(CharacterId::new(3), "visibility_3")
        .expect("the static sprite renders");

    assert_eq!(
        rendered.bounds,
        Rect::new(0.0, 0.0, 4.0, 4.0),
        "the hidden child contributes no bounds"
    );
    assert_eq!(
        rendered.clip.len(),
        1,
        "the hidden child contributes no clip geometry"
    );

    let raster = rasterize(&rendered.body, 16.0, 4.0, 8.0);
    assert_eq!((raster.width(), raster.height()), (128, 32));
    assert!(raster.opaque(2 * 8, 2 * 8), "the visible child is drawn");
    assert!(
        !raster.opaque(12 * 8, 2 * 8),
        "nothing of the hidden child reaches the output"
    );
}

#[test]
fn a_hidden_child_leaves_a_baked_symbol() {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place(1, 3)
        .show_frame()
        .place(1, 3)
        .show_frame();
    let animation = compile(
        |tags| {
            visibility_shapes(tags);
            tags.sprite(3, 1, &visibility_sprite(1, 2));
        },
        &clip,
        2,
    );

    let walk = action(&animation, "down", "walk");
    let symbol = &animation.symbols[walk.steps[0].placements[0].symbol];
    assert_eq!(symbol.key, "character:3");
    assert_eq!(
        symbol.bounds,
        Rect::new(0.0, 0.0, 4.0, 4.0),
        "the hidden child contributes no bounds"
    );
    assert_eq!(
        symbol.clip.len(),
        1,
        "the hidden child contributes no clip geometry"
    );

    let raster = rasterize(&symbol.body, 16.0, 4.0, 8.0);
    assert!(raster.opaque(2 * 8, 2 * 8), "the visible child is drawn");
    assert!(
        !raster.opaque(12 * 8, 2 * 8),
        "nothing of the hidden child reaches the output"
    );
}
