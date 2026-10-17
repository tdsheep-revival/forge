//! Coverage for authored timeline evaluation.

use std::collections::BTreeMap;

use framewright::core::geometry::FrameRate;
use framewright::core::ids::CharacterId;
use framewright::fixtures::{Drawing, Movie, Rgba, TagList, Transform};
use framewright::source::Document;
use framewright::timeline::{Action, Animation, Export};

/// How the test source's directional clips are built.
#[derive(Default)]
struct SourceSpec {
    /// Whether the second walk frame replaces the instance at depth 1.
    replacement: bool,
    /// Whether the second walk frame hides the instance at depth 1.
    hidden: bool,
    /// Whether a lone sprite is given a faster clock through the override map.
    fast_sprite: bool,
}

/// Builds one directional clip: two walk frames, then two death frames.
///
/// Depth one always holds the two-frame child sprite, so the frame the child
/// draws shows whether its clock kept running, and depth two holds a shape the
/// source offsets, so paint order is observable too.
fn clip(spec: &SourceSpec, index: usize) -> TagList {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place(1, 3)
        .place_transformed(2, 2, Transform::translate(5.0, 0.0))
        .show_frame();
    if spec.replacement && index == 0 {
        clip.replace(1, 3).show_frame();
    } else if spec.hidden && index == 0 {
        clip.place_hidden(1, 3).show_frame();
    } else {
        clip.update_transform(1, Transform::translate(0.5, 0.0))
            .show_frame();
    }
    clip.frame_label("die")
        .update_transform(1, Transform::translate(0.0, 1.0))
        .show_frame()
        .update_transform(1, Transform::translate(0.0, 2.0))
        .show_frame();
    clip
}

/// Builds a library source exporting `Actor`, with a four-direction selector.
fn build(spec: &SourceSpec) -> Vec<u8> {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 10.0, 10.0),
    )
    .shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(30, 30, 200), 5.0, 0.0, 10.0, 10.0),
    );
    for (index, character) in [10u16, 11, 12, 13].into_iter().enumerate() {
        tags.sprite(character, 4, &clip(spec, index));
    }

    // The animated child: its second frame draws the shape the first one does
    // not, which is how a clock restart becomes visible.
    let mut child = TagList::new();
    child.place(1, 1).show_frame().place(1, 2).show_frame();
    tags.sprite(3, 2, &child);

    // A lone sprite that never appears in the clips: an override on it only
    // changes the rate the resource is sampled at.
    let mut fast = TagList::new();
    fast.place(1, 1)
        .show_frame()
        .update_transform(1, Transform::translate(2.0, 0.0))
        .show_frame();
    tags.sprite(20, 2, &fast);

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
        .export(40, "Actor")
        .place(1, 40)
        .show_frame();
    Movie::new()
        .frame_rate_bits(24 * 256)
        .tags(&tags)
        .build_fws()
}

/// Compiles the source's export.
fn compile(spec: &SourceSpec) -> Animation {
    let bytes = build(spec);
    let document = Document::load(&bytes).expect("the fixture loads");
    let root = *document.exports.get("Actor").expect("the export exists");
    let mut overrides = BTreeMap::new();
    if spec.fast_sprite {
        overrides.insert(CharacterId::new(20), FrameRate::new(48, 1));
    }
    framewright::timeline::compile(
        &document,
        &Export {
            root,
            sprite_fps: overrides,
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

/// Returns the symbol keys a step draws, in paint order.
fn keys<'a>(animation: &'a Animation, action: &Action, step: usize) -> Vec<&'a str> {
    action.steps[step]
        .placements
        .iter()
        .map(|placement| animation.symbols[placement.symbol].key.as_str())
        .collect()
}

#[test]
fn directions_and_actions_compile() {
    let animation = compile(&SourceSpec::default());
    assert_eq!(animation.fps.as_f64(), 24.0);
    let names: Vec<&str> = animation
        .directions
        .iter()
        .map(|direction| direction.name.as_str())
        .collect();
    assert_eq!(names, ["down", "left", "up", "right"]);
    for direction in &animation.directions {
        let actions: Vec<&str> = direction
            .actions
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(actions, ["walk", "die"], "direction {}", direction.name);
    }

    let walk = action(&animation, "down", "walk");
    assert_eq!(walk.range.len(), 2);
    assert_eq!(walk.steps.len(), 2, "one step per authored frame");
    assert_eq!(walk.frame_rate.as_f64(), 24.0);
    assert!(walk.looping, "a walk repeats");
    let death = action(&animation, "down", "die");
    assert_eq!(death.steps.len(), 2);
    assert!(!death.looping, "a death plays once");
}

#[test]
fn draw_order_follows_the_source() {
    let animation = compile(&SourceSpec::default());
    let walk = action(&animation, "down", "walk");
    // Paint order is depth order: the child at depth one, then the shape at
    // depth two, which the source offsets to the right.
    assert_eq!(keys(&animation, walk, 0), ["character:1", "character:2"]);
    let placements = &walk.steps[0].placements;
    assert!(
        placements[1].matrix.tx > placements[0].matrix.tx,
        "the later depth keeps its authored offset"
    );
}

#[test]
fn a_property_update_keeps_the_child_clock_running() {
    let animation = compile(&SourceSpec::default());
    let walk = action(&animation, "down", "walk");
    // The child keeps its instance across the update, so it has advanced to its
    // second frame and draws the other shape.
    assert_eq!(keys(&animation, walk, 1), ["character:2", "character:2"]);
}

#[test]
fn a_replacement_restarts_the_instance_clock() {
    let animation = compile(&SourceSpec {
        replacement: true,
        ..SourceSpec::default()
    });
    let walk = action(&animation, "down", "walk");
    // The replacement names the child that was already there, and still starts
    // a fresh instance: the child is back on its first frame.
    assert_eq!(keys(&animation, walk, 1), ["character:1", "character:2"]);
}

#[test]
fn a_property_update_keeps_the_instance_transform_chain() {
    let animation = compile(&SourceSpec::default());
    let death = action(&animation, "down", "die");
    // Two updates move the same instance twice, so the second step carries the
    // second authored transform, not a transform composed with the first.
    assert_eq!(death.steps[0].placements[0].matrix.ty, 1.0);
    assert_eq!(death.steps[1].placements[0].matrix.ty, 2.0);
}

#[test]
fn hidden_instances_are_not_drawn() {
    let animation = compile(&SourceSpec {
        hidden: true,
        ..SourceSpec::default()
    });
    let walk = action(&animation, "down", "walk");
    assert_eq!(walk.steps[0].placements.len(), 2);
    assert_eq!(
        keys(&animation, walk, 1),
        ["character:2"],
        "the hidden subtree is not drawn while its sibling still is"
    );
}

#[test]
fn direction_matrices_carry_the_authored_placements() {
    let animation = compile(&SourceSpec::default());
    let down = animation
        .directions
        .iter()
        .find(|direction| direction.name == "down")
        .expect("the down direction exists");
    assert_eq!(
        down.matrix.tx, 0.0,
        "the down frame places the clip at rest"
    );
    let right = animation
        .directions
        .iter()
        .find(|direction| direction.name == "right")
        .expect("the right direction exists");
    assert_eq!(right.matrix.a, -1.0, "the right frame mirrors the clip");
    assert_eq!(
        animation.root.authored.tx, 4.0,
        "the export's own transform is carried separately"
    );
    assert_eq!(animation.root.unit_scale.tx, 4.0);
}

#[test]
fn walk_keeps_every_authored_frame_and_death_ends_on_the_last_one() {
    let animation = compile(&SourceSpec::default());
    let walk = action(&animation, "down", "walk");
    assert_eq!(walk.steps.len(), walk.range.len() as usize);
    assert_eq!(walk.steps[0].frame.get(), walk.range.start.get());
    assert_eq!(
        walk.steps.last().expect("the walk has steps").frame.get(),
        walk.range.end.get() - 1
    );
    let death = action(&animation, "down", "die");
    assert_eq!(death.steps.len(), death.range.len() as usize);
    assert_eq!(
        death.steps.last().expect("the death has steps").frame.get(),
        death.range.end.get() - 1
    );
}

#[test]
fn a_faster_clock_raises_the_sampling_rate() {
    let animation = compile(&SourceSpec {
        fast_sprite: true,
        ..SourceSpec::default()
    });
    // The override gives one sprite a 48 fps clock, so the whole resource is
    // sampled at 48 fps and the walk's two authored frames produce four steps.
    assert_eq!(animation.fps.as_f64(), 48.0);
    let walk = action(&animation, "down", "walk");
    assert_eq!(walk.steps.len(), 4);
    assert_eq!(walk.frame_rate.as_f64(), 24.0);
}

#[test]
fn a_clip_two_directions_share_is_compiled_once() {
    let animation = compile(&SourceSpec::default());
    let up = animation
        .directions
        .iter()
        .find(|direction| direction.name == "up")
        .expect("the up direction exists");
    let right = animation
        .directions
        .iter()
        .find(|direction| direction.name == "right")
        .expect("the right direction exists");
    assert_eq!(
        up.actions, right.actions,
        "the mirrored side reuses the same compiled timeline"
    );
    assert_eq!(animation.actions.len(), 6, "three clips, two actions each");
}

#[test]
fn filters_are_baked_into_a_symbol() {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place(1, 1)
        .show_frame()
        .place_blurred(2, 2, 2.0)
        .show_frame();
    let animation = compile_custom_clip(&clip, 2);
    let walk = action(&animation, "down", "walk");
    assert_eq!(
        walk.steps[1].placements.len(),
        2,
        "the filtered shape appears"
    );
    let symbol = &animation.symbols[walk.steps[1].placements[1].symbol];
    assert!(symbol.key.starts_with("filter:"), "{}", symbol.key);
    assert!(symbol.body.contains("feGaussianBlur"), "{}", symbol.body);
}

#[test]
fn a_clip_depth_mask_is_baked_into_a_symbol() {
    let mut clip = TagList::new();
    clip.frame_label("walk")
        .place_masked(1, 1, 2)
        .place(2, 2)
        .show_frame()
        .place_masked(1, 1, 2)
        .place(2, 2)
        .show_frame();
    let animation = compile_custom_clip(&clip, 2);
    let walk = action(&animation, "down", "walk");
    assert_eq!(walk.steps[0].placements.len(), 1, "the span is one drawing");
    let symbol = &animation.symbols[walk.steps[0].placements[0].symbol];
    assert!(symbol.key.starts_with("mask:"), "{}", symbol.key);
    assert!(symbol.body.contains("clip-path"), "{}", symbol.body);
}

/// Compiles a source whose directional clips are built by the caller.
fn compile_custom_clip(clip: &TagList, frames: u16) -> Animation {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(10, 20, 30), 0.0, 0.0, 8.0, 8.0),
    )
    .shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(40, 50, 60), 2.0, 2.0, 8.0, 8.0),
    )
    .sprite(10, frames, clip);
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
