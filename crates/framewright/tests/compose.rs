//! Coverage for the composition seam: a second consumer drives it.
//!
//! The animation consumer's own output is pinned by `timeline.rs`. These tests
//! drive [`Composer`] the way a different runtime would — a scene that keys its
//! artwork by content, runs every clip at its own rate and names the node every
//! drawing becomes — and assert the artwork the shared composition produces:
//! the symbol bodies, their bounds and their clip geometry, not just how many
//! symbols a pose happened to register.

use framewright::core::geometry::{FrameRate, Rect};
use framewright::core::ids::{CharacterId, Depth};
use framewright::fixtures::{Drawing, Movie, Rgba, TagList};
use framewright::source::Document;
use framewright::timeline::clock::Time;
use framewright::timeline::compose::bounds_signature;
use framewright::timeline::{Bake, BakeSource, Composer, Policy, RoadStep, StepKind, Symbol};

/// The source's own code for the multiply blend mode.
const MULTIPLY: u8 = 3;

/// The frame rate the test sources are authored with.
const FPS: u32 = 24;

/// One authored frame of the test sources, as an exact time.
fn authored(frames: u64) -> Time {
    Time::from_frames(frames, FrameRate::new(FPS, 1)).expect("one authored frame is an exact time")
}

/// Appends a `PlaceObject3` that creates an instance with a blend mode.
///
/// The fixture builders cover the placements a converter normally meets; a
/// blend mode is reachable only through this record, so its body is written the
/// way the source format lays it out: a flag word, the depth, the character and
/// then the mode byte.
fn place_blended(tags: &mut TagList, depth: u16, character: u16, mode: u8) {
    let mut body = Vec::new();
    let flags: u16 = (1 << 1) | (1 << 9); // HasCharacter, HasBlendMode.
    body.extend_from_slice(&flags.to_le_bytes());
    body.extend_from_slice(&depth.to_le_bytes());
    body.extend_from_slice(&character.to_le_bytes());
    body.push(mode);
    tags.raw(70, &body); // PlaceObject3.
}

/// Builds the source every effect test drives.
///
/// Its root places a looping child, a mask span whose target carries a blur, and
/// a blended copy of that target, so one pose exercises the nested walk, a mask
/// bake, a filter bake and a blend bake together.
fn document() -> Document {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(10, 20, 30), 0.0, 0.0, 8.0, 8.0),
    );
    tags.shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(40, 50, 60), 2.0, 2.0, 8.0, 8.0),
    );
    tags.shape(
        3,
        &Drawing::solid_rect(Rgba::rgb(70, 80, 90), 0.0, 0.0, 20.0, 20.0),
    );
    tags.shape(
        4,
        &Drawing::solid_rect(Rgba::rgb(100, 110, 120), 4.0, 4.0, 8.0, 8.0),
    );

    let mut child = TagList::new();
    child.place(1, 1).show_frame().replace(1, 2).show_frame();
    tags.sprite(10, 2, &child);

    let mut pose = TagList::new();
    pose.place(1, 10)
        .place_masked(2, 3, 4)
        .place_blurred(4, 4, 2.0);
    place_blended(&mut pose, 5, 4, MULTIPLY);
    // The second authored tick keeps the same instances, so the span reaches the
    // same bake one frame later.
    pose.show_frame().show_frame();
    tags.sprite(20, 2, &pose);

    tags.place(1, 20).show_frame();

    let bytes = Movie::new()
        .frame_rate_bits((FPS * 256) as u16)
        .tags(&tags)
        .build_fws();
    Document::load(&bytes).expect("the fixture loads")
}

/// Builds a source whose root places the looping child directly, so one pose
/// entry's road spans two nested depths.
fn nested_document() -> Document {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(10, 20, 30), 0.0, 0.0, 8.0, 8.0),
    );
    tags.shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(40, 50, 60), 2.0, 2.0, 8.0, 8.0),
    );

    let mut child = TagList::new();
    child.place(1, 1).show_frame().replace(1, 2).show_frame();
    tags.sprite(10, 2, &child);

    let mut root = TagList::new();
    root.place(2, 10).show_frame();
    tags.sprite(30, 1, &root);

    tags.place(1, 30).show_frame();

    let bytes = Movie::new()
        .frame_rate_bits((FPS * 256) as u16)
        .tags(&tags)
        .build_fws();
    Document::load(&bytes).expect("the fixture loads")
}

/// A short content digest, stable across calls and toolchains.
fn digest(value: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The key scheme of the second consumer: content-addressed, so two equal bodies
/// with equal bounds are one file of the scene wherever they sit.
fn scene_key(kind: Bake, body: &str, bounds: Rect) -> String {
    format!(
        "{}/{}",
        kind.name(),
        digest(&format!("{body}|{}", bounds_signature(bounds)))
    )
}

/// The generated identity scheme of the second consumer.
///
/// It reads nothing like the animation's, which is the point: the identity ends
/// up in the markup, so a consumer that delivers the markup owns it.
fn scene_identifier(kind: Bake, signature: &str) -> String {
    format!("{}-{}", kind.name(), digest(signature))
}

/// The second consumer's policy.
struct Scene {
    /// The rate every character's clock runs at.
    rate: FrameRate,
}

impl Policy for Scene {
    fn rate(&self, _document: &Document, _character: CharacterId) -> FrameRate {
        self.rate
    }

    fn identifier(&self, source: &BakeSource<'_>) -> String {
        scene_identifier(source.kind, source.signature)
    }

    fn key(&self, source: &BakeSource<'_>, body: &str, bounds: Rect) -> String {
        scene_key(source.kind, body, bounds)
    }

    fn names_entries(&self) -> bool {
        true
    }
}

/// Returns one registered symbol of a kind.
fn find<'a, 'd, P: Policy>(composer: &'a Composer<'d, P>, kind: Bake) -> &'a Symbol {
    composer
        .symbols()
        .iter()
        .find(|symbol| symbol.kind == kind)
        .expect("the bake was registered")
}

/// Returns how many symbols of a kind are registered.
fn count<P: Policy>(composer: &Composer<'_, P>, kind: Bake) -> usize {
    composer
        .symbols()
        .iter()
        .filter(|symbol| symbol.kind == kind)
        .count()
}

/// Returns the symbol of one static character.
fn character<'a, 'd, P: Policy>(composer: &'a Composer<'d, P>, id: u16) -> Option<&'a Symbol> {
    let id = CharacterId::new(id);
    composer
        .symbols()
        .iter()
        .find(|symbol| symbol.kind == Bake::Character && symbol.character == Some(id))
}

/// Returns the id of the element a marker like `clipPath id="` opens.
fn id_after(body: &str, marker: &str) -> String {
    let start = body.find(marker).expect("the element is in the markup") + marker.len();
    let rest = &body[start..];
    let end = rest.find('"').expect("the id is quoted");
    rest[..end].to_string()
}

/// The depth one road level names.
fn depth(step: &RoadStep) -> Depth {
    step.depth.expect("the step was authored at a depth")
}

/// The instance identity one road level names.
fn instance(step: &RoadStep) -> u64 {
    step.instance.expect("the step placed an instance")
}

/// Formats a road the way a consumer names the node a drawing becomes.
///
/// Nothing here reaches into the source: the road carries every number the node
/// name is built from.
fn label(road: &[RoadStep]) -> String {
    road.iter()
        .map(|step| match step.kind {
            StepKind::Root => String::from("root"),
            StepKind::Depth => format!("depth{}#{}", depth(step).get(), instance(step)),
            StepKind::Mask => format!("mask{}#{}", depth(step).get(), instance(step)),
            StepKind::Blend => format!("blend{}#{}", depth(step).get(), instance(step)),
        })
        .collect::<Vec<String>>()
        .join("/")
}

#[test]
fn a_scene_keys_clocks_and_bakes_the_pose_its_own_way() {
    let document = document();
    let elapsed = authored(1);

    let mut scene = Composer::new(
        &document,
        Scene {
            rate: FrameRate::new(FPS, 1),
        },
    );
    let entries = scene
        .flatten_pose(CharacterId::new(20), elapsed)
        .expect("the pose resolves");
    assert_eq!(entries.len(), 1, "the blend covers the whole pose");

    // The caller's key scheme reaches the registry: no symbol is keyed the way
    // the animation keys its own, and each key is the content-addressed one the
    // consumer asked for.
    for symbol in scene.symbols() {
        assert!(
            !symbol.key.contains(':'),
            "the animation's key scheme leaked: {}",
            symbol.key
        );
    }
    let blend = scene
        .symbol(entries[0].symbol)
        .expect("an entry names a registered symbol");
    assert_eq!(blend.kind, Bake::Blend);
    assert!(blend.key.starts_with("blend/"), "{}", blend.key);
    assert_eq!(blend.key, scene_key(Bake::Blend, &blend.body, blend.bounds));
    assert!(
        blend.body.contains("mix-blend-mode:multiply"),
        "{}",
        blend.body
    );

    // The mask bake clips its target's markup with the caller's own generated
    // identity, and the clip geometry travels with it.
    let mask = find(&scene, Bake::Mask);
    assert_eq!(mask.key, scene_key(Bake::Mask, &mask.body, mask.bounds));
    let clip_id = id_after(&mask.body, "clipPath id=\"");
    assert!(clip_id.starts_with("mask-"), "{clip_id}");
    assert!(
        mask.body
            .contains(&format!("clip-path=\"url(#{clip_id})\"")),
        "{}",
        mask.body
    );
    assert!(
        mask.body.contains("<path transform="),
        "the clip geometry is markup: {}",
        mask.body
    );

    // The blur around the static target is baked, and the mask covers its grown
    // bounds exactly.
    let filtered = find(&scene, Bake::Filter);
    let target = character(&scene, 4).expect("the target is static artwork");
    assert_eq!(target.bounds, Rect::new(4.0, 4.0, 12.0, 12.0));
    assert_eq!(
        filtered.bounds,
        target.bounds.expanded(5.5, 5.5),
        "a blur of two source pixels pads its symbol by 1.75 times the blur plus two"
    );
    assert!(
        filtered.body.contains("feGaussianBlur"),
        "{}",
        filtered.body
    );
    let filter_id = id_after(&filtered.body, "<filter id=\"");
    assert!(filter_id.starts_with("filter-"), "{filter_id}");
    assert!(filter_id.ends_with("_fx0"), "{filter_id}");
    assert_eq!(mask.bounds, filtered.bounds);
    assert_eq!(mask.clip.len(), 1, "the target's outline is clip geometry");
    assert_eq!(mask.clip[0].data, target.clip[0].data);
    assert!(
        mask.body.contains(&target.body),
        "the filtered target is nested in the mask: {}",
        mask.body
    );
    assert!(
        blend.body.contains(&mask.body),
        "the mask is nested in the blend"
    );

    // The caller's rate decides which authored frame of the nested child the
    // pose selects: on the scene's own clock the child has reached its second
    // frame, and at the same elapsed time twice the rate is still on its first.
    assert!(
        character(&scene, 2).is_some(),
        "the scene's clock reaches the child's second frame"
    );
    assert!(character(&scene, 1).is_none());

    let mut fast = Composer::new(
        &document,
        Scene {
            rate: FrameRate::new(FPS * 2, 1),
        },
    );
    assert_eq!(
        fast.flatten_pose(CharacterId::new(20), elapsed)
            .expect("the pose resolves")
            .len(),
        1
    );
    assert!(
        character(&fast, 1).is_some(),
        "twice the rate is still on the child's first frame"
    );
    assert!(
        character(&fast, 2).is_none(),
        "twice the rate never reaches the child's second frame"
    );

    // The span at the other authored tick reaches the same mask, so the
    // signature decides one symbol rather than the frame it was seen on.
    let masks = count(&scene, Bake::Mask);
    let blends = count(&scene, Bake::Blend);
    scene
        .flatten_pose(CharacterId::new(20), Time::ZERO)
        .expect("the pose resolves");
    assert_eq!(count(&scene, Bake::Mask), masks, "the span is one symbol");
    assert_eq!(
        count(&scene, Bake::Blend),
        blends + 1,
        "the other tick selects the child's other frame"
    );
    assert_eq!(count(&scene, Bake::Filter), 1);
    assert!(character(&scene, 1).is_some());
}

#[test]
fn a_symbol_reports_its_kind_and_character() {
    let document = document();
    let mut scene = Composer::new(
        &document,
        Scene {
            rate: FrameRate::new(FPS, 1),
        },
    );
    scene
        .flatten_pose(CharacterId::new(20), authored(1))
        .expect("the pose resolves");

    let target = character(&scene, 4).expect("the static target is registered");
    assert_eq!(target.kind, Bake::Character);
    assert_eq!(target.kind.name(), "character");
    assert!(!target.kind.is_bake());
    assert_eq!(target.character, Some(CharacterId::new(4)));
    assert_eq!(
        target.key,
        scene_key(Bake::Character, &target.body, target.bounds)
    );
    assert!(target.character.is_some());

    for kind in [Bake::Mask, Bake::Filter, Bake::Blend] {
        let baked = find(&scene, kind);
        assert!(kind.is_bake());
        assert_eq!(
            baked.character,
            None,
            "a {} is not a character's own artwork",
            kind.name()
        );
    }
}

#[test]
fn an_entry_road_describes_the_nesting() {
    // The blend entry sits at the root with one level naming the instance that
    // asked for the mode.
    let document = document();
    let mut scene = Composer::new(
        &document,
        Scene {
            rate: FrameRate::new(FPS, 1),
        },
    );
    let entries = scene
        .flatten_pose(CharacterId::new(20), Time::ZERO)
        .expect("the pose resolves");
    let road = &entries[0].road;
    assert_eq!(
        road.iter().map(|step| step.kind).collect::<Vec<_>>(),
        [StepKind::Root, StepKind::Blend]
    );
    assert_eq!(road[0].depth, None);
    assert_eq!(road[0].instance, None);
    assert_eq!(road[1].depth, Some(Depth::new(5)));
    assert_eq!(label(road), format!("root/blend5#{}", instance(&road[1])));

    // A pose entry reached through two nested clips carries one level per clip,
    // in the order the walk descended.
    let nested = nested_document();
    let mut scene = Composer::new(
        &nested,
        Scene {
            rate: FrameRate::new(FPS, 1),
        },
    );
    let entries = scene
        .flatten_pose(CharacterId::new(30), Time::ZERO)
        .expect("the pose resolves");
    assert_eq!(entries.len(), 1);
    let road = &entries[0].road;
    assert_eq!(
        road.iter().map(|step| step.kind).collect::<Vec<_>>(),
        [StepKind::Root, StepKind::Depth, StepKind::Depth]
    );
    assert_eq!(depth(&road[1]), Depth::new(2));
    assert_eq!(depth(&road[2]), Depth::new(1));
    assert_eq!(
        label(road),
        format!(
            "root/depth2#{}/depth1#{}",
            instance(&road[1]),
            instance(&road[2])
        )
    );
}
