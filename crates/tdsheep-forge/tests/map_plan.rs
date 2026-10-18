//! Fixture tests of the map compiler's plan walk.
//!
//! Every source here is synthesized from `framewright`'s fixture builders, so
//! each test drives `compile_map` through exactly the structure it claims to
//! accept without a corpus asset ever appearing in the repository. The clip
//! rectangle of a synthetic source is recognized from a hand-assembled ABC
//! payload, exactly as `framewright`'s own script tests do it.

use framewright::core::geometry::{Matrix, Rect};
use framewright::fixtures::{
    Drawing, FillSpec, Layer, Movie, Rgba, SubPath, TagList, Transform, rectangle_ops,
};
use framewright::source::Document;
use serde_json::{Value, json};
use tdsheep_forge::compile::map::{
    BAKED_RASTER_SCALE, MapAsset, MapAssetFormat, MapError, MapPlan, PlanDefinition, PlanNode,
    Z_BACKGROUND, Z_FOREGROUND, Z_MIDGROUND, Z_WORLD, compile_map, digest, readable_manifest,
};

/// The `PlaceObject2` tag code.
const PLACE_OBJECT_2: u16 = 26;
/// `PlaceObject2` flag: the record moves the instance at its depth.
const PLACE_OBJECT_2_MOVE: u8 = 0x01;
/// `PlaceObject2` flag: the record carries an instance name.
const PLACE_OBJECT_2_HAS_NAME: u8 = 0x20;
/// The `DefineText2` tag code.
const DEFINE_TEXT_2: u16 = 33;

/// Compiles the export of one synthetic source.
fn compile(movie: &Movie, export: &str) -> Result<MapPlan, MapError> {
    let bytes = movie.build_fws();
    let document = Document::load(&bytes).expect("a synthetic source loads");
    compile_map(
        &document,
        export,
        &[export.to_string()],
        "fixture.swf",
        &bytes,
    )
}

/// Compiles the export of one synthetic source, which must compile.
fn plan(movie: &Movie, export: &str) -> MapPlan {
    compile(movie, export).expect("the synthetic map compiles")
}

/// Returns the index of the node one source path names.
fn index_of(plan: &MapPlan, path: &str) -> usize {
    plan.nodes
        .iter()
        .position(|node| node.source_path == path)
        .unwrap_or_else(|| panic!("a node at {path}"))
}

/// Returns the index of the node one label names.
fn index_labeled(plan: &MapPlan, label: &str) -> usize {
    plan.nodes
        .iter()
        .position(|node| node.label == label)
        .unwrap_or_else(|| panic!("a node labeled {label}"))
}

/// Returns the drawing node one source path names.
fn drawing<'a>(plan: &'a MapPlan, path: &str) -> &'a PlanNode {
    plan.nodes
        .iter()
        .find(|node| node.source_path == path && node.asset.is_some())
        .unwrap_or_else(|| panic!("a drawing node at {path}"))
}

/// Returns every baked asset of one plan, in registration order.
fn bakes(plan: &MapPlan) -> Vec<&MapAsset> {
    plan.assets
        .iter()
        .filter(|asset| asset.format == MapAssetFormat::Png)
        .collect()
}

/// Appends a `PlaceObject2` move that names the instance at a depth.
///
/// The fixture builders place and transform instances but never name them, and
/// a map's own layer selection reads the authored instance name.
fn named<'a>(tags: &'a mut TagList, depth: u16, name: &str) -> &'a mut TagList {
    let mut body = Vec::new();
    body.push(PLACE_OBJECT_2_MOVE | PLACE_OBJECT_2_HAS_NAME);
    body.extend_from_slice(&depth.to_le_bytes());
    body.extend_from_slice(name.as_bytes());
    body.push(0);
    tags.raw(PLACE_OBJECT_2, &body)
}

/// Encodes a `DefineText2` with no glyph runs.
///
/// The body is the shortest one the decoder accepts: zeroed bounds, an identity
/// text matrix, no glyph or advance bits, and the record terminator.
fn define_text2(character: u16) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&character.to_le_bytes());
    body.push(0); // Zeroed text bounds: five `nbits` plus byte padding.
    body.push(0); // No scale, no rotation, no translation.
    body.push(0); // No glyph bits.
    body.push(0); // No advance bits.
    body.push(0); // The text-record terminator.
    body
}

/// Builds one hollow rectangular frame: two nested closed contours.
///
/// This is what a map author draws around the playfield: the inner contour
/// covers the clip rectangle and the outer one surrounds it. Both use one fill
/// style, which is what the recognizer expects of a single drawing path.
fn hollow_frame(inner: [f32; 4], border: f32) -> Drawing {
    let [x, y, width, height] = inner;
    Drawing::new(vec![Layer {
        fills: vec![FillSpec::Solid(Rgba::rgb(255, 0, 255))],
        strokes: Vec::new(),
        subpaths: vec![
            SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(
                    x - border,
                    y - border,
                    width + border * 2.0,
                    height + border * 2.0,
                ),
            },
            SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(x, y, width, height),
            },
        ],
    }])
}

/// Builds one movie holding the tags of a synthetic source.
fn movie(tags: &TagList) -> Movie {
    Movie::new().tags(tags)
}

#[test]
fn layers_z_values_and_world_anchors() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 10.0, 10.0),
    );
    let mut inner = TagList::new();
    inner.place(1, 1);
    named(&mut inner, 1, "bg");
    inner.place(2, 1);
    named(&mut inner, 2, "mg");
    inner.place(3, 1);
    named(&mut inner, 3, "fg");
    inner.place_transformed(4, 1, Transform::translate(10.0, 20.0));
    named(&mut inner, 4, "u7");
    inner.place(5, 1);
    inner.show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, "m1");
    let plan = plan(&movie(&tags), "m1");

    // The four layer roots come first, in the order the scene creates them.
    assert_eq!(
        plan.nodes
            .iter()
            .take(4)
            .map(|node| (node.id.as_str(), node.z, node.y_sort, node.parent))
            .collect::<Vec<(&str, Option<i32>, bool, Option<usize>)>>(),
        vec![
            ("bg", Some(Z_BACKGROUND), false, None),
            ("mg", Some(Z_MIDGROUND), false, None),
            ("world", Some(Z_WORLD), true, None),
            ("fg", Some(Z_FOREGROUND), false, None),
        ]
    );

    // Each root child is lifted to the layer its authored name selects.
    assert_eq!(plan.nodes[index_of(&plan, "root")].parent, Some(0));
    assert_eq!(plan.nodes[index_of(&plan, "root/1")].parent, Some(0));
    assert_eq!(plan.nodes[index_of(&plan, "root/2")].parent, Some(1));
    assert_eq!(plan.nodes[index_of(&plan, "root/3")].parent, Some(3));

    // A world unit becomes a sorting anchor holding the placement translation,
    // and the placement itself is drawn relative to that anchor.
    let anchor = &plan.nodes[index_labeled(&plan, "u7")];
    assert_eq!(anchor.parent, Some(2));
    assert_eq!(anchor.matrix, Matrix::translation(10.0, 20.0));
    assert_eq!(anchor.entity_anchor.as_deref(), Some("u7"));
    assert_eq!(anchor.entity, "");
    assert_eq!(anchor.source_path, "root/4");
    let artwork = drawing(&plan, "root/4");
    assert_eq!(artwork.parent, Some(index_labeled(&plan, "u7")));
    assert_eq!(artwork.matrix, Matrix::IDENTITY);
    assert_eq!(artwork.entity, "u7");

    // An unnamed root child stays in background source order and is reported.
    assert_eq!(plan.nodes[index_of(&plan, "root/5")].parent, Some(0));
    assert_eq!(plan.diagnostics.warnings.len(), 1);
    assert!(
        plan.diagnostics.warnings[0].contains("root/5"),
        "{}",
        plan.diagnostics.warnings[0]
    );
    assert!(
        plan.diagnostics.warnings[0].contains("background source order"),
        "{}",
        plan.diagnostics.warnings[0]
    );

    // Without an authored script the clip rectangle is the drawn extent.
    assert_eq!(plan.clip_rect_source, "artwork_bounds_fallback");
    assert_eq!(plan.clip_rect, plan.bounds);
    assert_eq!(plan.diagnostics.scene_node_count as usize, plan.nodes.len());
    assert_eq!(
        plan.diagnostics.scene_sprite_count as usize,
        plan.nodes
            .iter()
            .filter(|node| node.asset.is_some())
            .count()
    );
    assert_eq!(
        plan.sprite_count(),
        plan.diagnostics.scene_sprite_count as usize
    );
}

#[test]
fn a_shape_asset_retains_its_typed_geometry() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 10.0, 10.0),
    );
    let mut inner = TagList::new();
    inner.place(1, 1);
    named(&mut inner, 1, "bg");
    inner.show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, "m1");
    let plan = plan(&movie(&tags), "m1");

    let asset = plan
        .assets
        .iter()
        .find(|asset| asset.format == MapAssetFormat::Svg)
        .expect("the fixture draws one markup asset");
    let retained = asset
        .geometry
        .as_ref()
        .expect("a shape's own document retains its geometry");

    // Retention is free: the geometry is the paths the markup was written from,
    // so there is one element per path, the markup's own `<path>` count is the
    // typed path count, and the two still rebuild the markup byte for byte. The
    // key stays the digest of that markup, which is what keeps asset identities
    // and delivered bytes unchanged.
    assert_eq!(retained.view, asset.bounds);
    assert_eq!(retained.paths.len(), 1);
    assert_eq!(asset.svg.matches("<path ").count(), retained.paths.len());
    assert_eq!(retained.elements.len(), retained.paths.len());
    assert!(retained.elements[0].contains("fill=\"#c81e1e\""));
    let header_end = asset.svg.find('>').expect("a generated header") + 1;
    let body = &asset.svg[header_end..asset.svg.len() - "</svg>\n".len()];
    assert_eq!(
        format!("{}{}", retained.defs, retained.elements.concat()),
        body
    );
    assert_eq!(asset.key, digest(&asset.svg));
}

#[test]
fn text_placements_are_omitted_and_counted() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(9, 9, 9), 0.0, 0.0, 4.0, 4.0),
    );
    tags.raw(DEFINE_TEXT_2, &define_text2(2));
    let mut inner = TagList::new();
    inner.place(1, 1).place(2, 2).show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, "m1");
    let plan = plan(&movie(&tags), "m1");

    assert_eq!(plan.diagnostics.omitted_text_placement_count, 1);
    // The text placement draws no node, and no definition describes it.
    assert!(plan.nodes.iter().all(|node| node.source_path != "root/2"));
    assert!(!plan.definitions.contains_key("2"));
    // The artwork beside it is drawn as usual.
    assert_eq!(drawing(&plan, "root/1").asset, Some(0));
    assert_eq!(
        plan.definitions["1"],
        PlanDefinition::Shape {
            asset: Some(plan.assets[0].key.clone()),
        }
    );
}

#[test]
fn a_bounds_guide_covering_the_clip_is_omitted() {
    let mut tags = TagList::new();
    tags.shape(1, &hollow_frame([0.0, 0.0, 100.0, 80.0], 5.0));
    tags.shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(20, 30, 40), 10.0, 10.0, 20.0, 15.0),
    );
    let mut inner = TagList::new();
    inner.place(1, 1).place(2, 2).show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, "m1");
    tags.do_abc(&map_bounds_abc("m1", [0, 0, 100, 80]));
    let plan = plan(&movie(&tags), "m1");

    assert_eq!(plan.clip_rect, Rect::new(0.0, 0.0, 100.0, 80.0));
    assert_eq!(plan.clip_rect_source, "m1.frame1 -> MapMc.endX/endY");
    assert_eq!(plan.diagnostics.omitted_bounds_guide_count, 1);
    // The guide contributes no node and no extent of its own.
    assert!(plan.nodes.iter().all(|node| node.source_path != "root/1"));
    assert_eq!(drawing(&plan, "root/2").asset, Some(0));
    assert_eq!(plan.bounds, Rect::new(10.0, 10.0, 30.0, 25.0));
    assert_eq!(plan.diagnostics.unique_svg_count, 1);
}

#[test]
fn a_rotated_guide_stays_artwork() {
    let mut tags = TagList::new();
    tags.shape(1, &hollow_frame([0.0, 0.0, 100.0, 80.0], 5.0));
    let mut inner = TagList::new();
    inner
        .place_transformed(
            1,
            1,
            Transform {
                a: 1.0,
                b: 0.5,
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
        )
        .show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, "m1");
    tags.do_abc(&map_bounds_abc("m1", [0, 0, 100, 80]));
    let plan = plan(&movie(&tags), "m1");

    // A rotated frame cannot describe an axis-aligned clip, so it stays drawn.
    assert_eq!(plan.diagnostics.omitted_bounds_guide_count, 0);
    assert_eq!(drawing(&plan, "root/1").asset, Some(0));
    assert!(plan.bounds.width() > 100.0, "{:?}", plan.bounds);
    assert!(plan.bounds.height() > 80.0, "{:?}", plan.bounds);
}

#[test]
fn authored_frames_become_variants_with_one_timeline() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(1, 2, 3), 0.0, 0.0, 10.0, 10.0),
    );
    let mut clip = TagList::new();
    clip.place(1, 1)
        .show_frame()
        .update_transform(1, Transform::translate(5.0, 0.0))
        .show_frame();
    tags.sprite(60, 2, &clip);
    tags.export(60, "m1");
    let plan = plan(&movie(&tags), "m1");

    let holder = &plan.nodes[index_of(&plan, "root")];
    let timeline = holder.timeline.as_ref().expect("an authored timeline");
    assert_eq!(timeline.sequence, vec![0, 1]);
    assert_eq!(timeline.fps, 24.0);
    assert_eq!(timeline.instance_key, "root");

    let variants: Vec<&PlanNode> = plan
        .nodes
        .iter()
        .filter(|node| node.frame_variant.is_some())
        .collect();
    assert_eq!(variants.len(), 2);
    assert_eq!(variants[0].label, "frame_0");
    assert_eq!(variants[0].frame_variant, Some(0));
    assert!(variants[0].visible);
    assert_eq!(variants[1].label, "frame_1");
    assert_eq!(variants[1].frame_variant, Some(1));
    assert!(!variants[1].visible);
    // Both variants step on one clock.
    assert_eq!(variants[0].parent, variants[1].parent);
    assert_eq!(drawing(&plan, "root/f0/1").matrix, Matrix::IDENTITY);
    assert_eq!(
        drawing(&plan, "root/f1/1").matrix,
        Matrix::translation(5.0, 0.0)
    );

    // The readable definition keeps both authored frames.
    match &plan.definitions["60"] {
        PlanDefinition::Sprite {
            frames,
            representation,
            sample_sequence,
            ..
        } => {
            assert_eq!(frames.len(), 2);
            assert_eq!(frames[0].len(), 1);
            assert_eq!(frames[0][0].depth, 1);
            assert_eq!(frames[0][0].character_id, 1);
            assert_eq!(representation, &None);
            assert_eq!(sample_sequence, &None);
        }
        other => panic!("a sprite definition, found {other:?}"),
    }
}

#[test]
fn identical_frames_share_one_variant() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(1, 2, 3), 0.0, 0.0, 10.0, 10.0),
    );
    let mut clip = TagList::new();
    clip.place(1, 1).show_frame().show_frame();
    tags.sprite(60, 2, &clip);
    tags.export(60, "m1");
    let plan = plan(&movie(&tags), "m1");

    let variants: Vec<&PlanNode> = plan
        .nodes
        .iter()
        .filter(|node| node.frame_variant.is_some())
        .collect();
    assert_eq!(variants.len(), 1);
    assert_eq!(variants[0].label, "frame_0");
    // Both authored ticks still step to that one variant.
    assert_eq!(
        plan.nodes[index_of(&plan, "root")]
            .timeline
            .as_ref()
            .map(|spec| spec.sequence.clone()),
        Some(vec![0, 0])
    );
}

#[test]
fn a_masked_placement_is_baked_into_one_asset() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(255, 255, 255), 0.0, 0.0, 20.0, 20.0),
    );
    tags.shape(
        2,
        &Drawing::solid_rect(Rgba::rgb(10, 20, 30), 0.0, 0.0, 8.0, 6.0),
    );
    let mut group = TagList::new();
    group.place_masked(1, 1, 2).place(2, 2).show_frame();
    tags.sprite(60, 1, &group);
    tags.export(60, "m1");
    let plan = plan(&movie(&tags), "m1");

    // The mask's group and the two shapes it is built from are three assets:
    // each shape keeps its own symbol beside the bake, exactly as the recorded
    // compiler registers every flat symbol it produced.
    let bakes = bakes(&plan);
    assert_eq!(bakes.len(), 1);
    assert_eq!(bakes[0].effect_kind.as_deref(), Some("mask"));
    assert_eq!(bakes[0].raster_scale, BAKED_RASTER_SCALE);
    assert!(bakes[0].svg.contains("<clipPath"), "{}", bakes[0].svg);
    assert_eq!(plan.diagnostics.baked_effect_groups, 1);
    assert_eq!(plan.diagnostics.unique_png_count, 1);
    assert_eq!(plan.diagnostics.unique_svg_count, 2);

    // The whole masked span is one state node holding the baked group.
    let drawn: Vec<&PlanNode> = plan
        .nodes
        .iter()
        .filter(|node| node.asset.is_some())
        .collect();
    assert_eq!(drawn.len(), 1);
    let asset = plan.assets[drawn[0].asset.expect("an asset")].clone();
    assert_eq!(asset.format, MapAssetFormat::Png);
    assert_eq!(drawn[0].label, "root/mask1#1");
    let state = &plan.nodes[drawn[0].parent.expect("a state node")];
    assert_eq!(state.label, "state_0");
    assert_eq!(state.parent, Some(index_of(&plan, "root")));

    match &plan.definitions["60"] {
        PlanDefinition::Sprite {
            representation,
            sample_fps,
            sample_sequence,
            ..
        } => {
            assert_eq!(representation.as_deref(), Some("baked_effect_states"));
            assert_eq!(*sample_fps, Some(24.0));
            assert_eq!(sample_sequence.as_deref(), Some(&[0usize][..]));
        }
        other => panic!("a sprite definition, found {other:?}"),
    }
    // One authored tick, one state variant.
    assert_eq!(
        plan.nodes
            .iter()
            .filter(|node| node.label == "state_0")
            .count(),
        1
    );
}

#[test]
fn a_filter_on_a_shape_is_baked_into_one_asset() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 12.0, 12.0),
    );
    let mut inner = TagList::new();
    inner.place_blurred(1, 1, 4.0).show_frame();
    tags.sprite(60, 1, &inner);
    tags.export(60, "m1");
    let plan = plan(&movie(&tags), "m1");

    // The filtered drawing is a bake; the character's own symbol is registered
    // beside it, exactly as the recorded compiler registers every flat symbol.
    let bakes = bakes(&plan);
    assert_eq!(bakes.len(), 1);
    assert_eq!(bakes[0].effect_kind.as_deref(), Some("filter"));
    assert_eq!(bakes[0].raster_scale, BAKED_RASTER_SCALE);
    assert_eq!(plan.diagnostics.baked_effect_groups, 1);
    assert_eq!(plan.diagnostics.unique_png_count, 1);
    assert_eq!(plan.diagnostics.unique_svg_count, 1);
    assert_eq!(plan.diagnostics.scene_sprite_count, 1);

    let drawn = drawing(&plan, "root/1");
    let asset = drawn.asset.expect("the filtered shape draws a bake");
    assert_eq!(plan.assets[asset].format, MapAssetFormat::Png);
    // The filters' padding grows the asset beyond the shape's own bounds.
    assert!(
        plan.assets[asset].bounds.width() > 12.0,
        "{:?}",
        plan.assets[asset].bounds
    );
}

#[test]
fn a_filter_around_a_subtree_is_baked_per_tick() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(30, 30, 200), 0.0, 0.0, 9.0, 9.0),
    );
    let mut artwork = TagList::new();
    artwork.place(1, 1).show_frame();
    tags.sprite(70, 1, &artwork);
    let mut inner = TagList::new();
    inner.place_blurred(1, 70, 3.0).show_frame();
    tags.sprite(60, 1, &inner);
    tags.export(60, "m1");
    let plan = plan(&movie(&tags), "m1");

    let bakes = bakes(&plan);
    assert_eq!(bakes.len(), 1);
    assert_eq!(bakes[0].effect_kind.as_deref(), Some("group"));
    assert_eq!(plan.diagnostics.baked_effect_groups, 1);

    // One authored tick: the holder carries no timeline, and its one state node
    // draws the whole filtered subtree as one group.
    let drawn: Vec<&PlanNode> = plan
        .nodes
        .iter()
        .filter(|node| node.asset.is_some())
        .collect();
    assert_eq!(drawn.len(), 1);
    let state = &plan.nodes[drawn[0].parent.expect("a state node")];
    assert_eq!(state.label, "state_0");
    let holder = &plan.nodes[state.parent.expect("a holder")];
    assert_eq!(holder.label, "root/1");
    assert_eq!(holder.timeline, None);
    match &plan.definitions["70"] {
        PlanDefinition::Sprite {
            representation,
            sample_sequence,
            ..
        } => {
            assert_eq!(representation.as_deref(), Some("baked_effect_states"));
            assert_eq!(sample_sequence.as_deref(), Some(&[0usize][..]));
        }
        other => panic!("a sprite definition, found {other:?}"),
    }
}

#[test]
fn a_recursive_definition_is_rejected_with_its_character() {
    let mut inner = TagList::new();
    inner.place(1, 10).show_frame();
    let mut tags = TagList::new();
    tags.sprite(10, 1, &inner);
    tags.export(10, "m1");
    let error = compile(&movie(&tags), "m1").expect_err("a recursive map is rejected");
    let message = error.to_string();
    assert!(message.contains("recursive"), "{message}");
    assert!(message.contains("character 10"), "{message}");
}

#[test]
fn an_unrepresentable_mask_range_is_rejected_with_its_location() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(1, 1, 1), 0.0, 0.0, 5.0, 5.0),
    );
    // A clip depth below its own mask depth covers nothing and is refused.
    let mut inner = TagList::new();
    inner.place_masked(5, 1, 3).show_frame();
    tags.sprite(60, 1, &inner);
    tags.export(60, "m1");
    let error = compile(&movie(&tags), "m1").expect_err("an inverted mask range is rejected");
    let message = error.to_string();
    assert!(message.contains("clip depth 3"), "{message}");
    assert!(message.contains("mask depth 5"), "{message}");
    assert!(message.contains("character 60"), "{message}");
    assert!(message.contains("frame 0"), "{message}");
}

#[test]
fn an_excessive_effect_cycle_is_rejected() {
    // Nested clips whose authored cycles share two, three, five, seven, eleven
    // and thirteen frames combine into 30030 source ticks, which the plan
    // refuses instead of baking that many states.
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(4, 5, 6), 0.0, 0.0, 6.0, 6.0),
    );
    for (character, next, frames) in [
        (90u16, Some(91u16), 2u16),
        (91, Some(92), 3),
        (92, Some(93), 5),
        (93, Some(94), 7),
        (94, Some(95), 11),
        (95, None, 13),
    ] {
        let mut clip = TagList::new();
        if let Some(next) = next {
            clip.place(1, next);
        }
        clip.show_frame();
        for _ in 1..frames {
            clip.show_frame();
        }
        tags.sprite(character, frames, &clip);
    }
    let mut group = TagList::new();
    group
        .place_masked(1, 1, 3)
        .place(2, 90)
        .show_frame()
        .show_frame();
    tags.sprite(100, 2, &group);
    tags.export(100, "m1");

    let error = compile(&movie(&tags), "m1").expect_err("an excessive cycle is rejected");
    assert!(
        matches!(error, MapError::Unsupported(_)),
        "the compiler itself refuses the cycle: {error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("30030"), "{message}");
    assert!(message.contains("effect group 100"), "{message}");
}

#[test]
fn an_unknown_export_is_rejected() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(1, 1, 1), 0.0, 0.0, 2.0, 2.0),
    );
    tags.export(1, "m1");
    let error = compile(&movie(&tags), "other").expect_err("an unknown export is rejected");
    assert!(matches!(error, MapError::Export(_)), "{error:?}");
    assert!(error.to_string().contains("other"), "{error}");
}

#[test]
fn the_readable_manifest_names_every_plan_field() {
    let mut tags = TagList::new();
    tags.shape(
        1,
        &Drawing::solid_rect(Rgba::rgb(200, 30, 30), 0.0, 0.0, 10.0, 10.0),
    );
    let mut inner = TagList::new();
    inner.place(1, 1);
    named(&mut inner, 1, "mg");
    inner.show_frame();
    tags.sprite(50, 1, &inner);
    tags.export(50, "m1");
    let plan = plan(&movie(&tags), "m1");
    let manifest = readable_manifest(&plan, "res://symbols");

    let mut keys: Vec<&str> = manifest
        .as_object()
        .expect("the manifest is an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "assets",
            "bounds",
            "clip_rect",
            "clip_rect_source",
            "definitions",
            "diagnostics",
            "nodes",
            "source",
            "version",
        ]
    );
    assert_eq!(manifest["version"], json!(2));
    assert_eq!(manifest["source"]["export"], json!("m1"));
    assert_eq!(manifest["source"]["file"], json!("fixture.swf"));
    assert_eq!(manifest["source"]["character_id"], json!(50));
    assert_eq!(manifest["source"]["fps"], json!(24.0));
    assert_eq!(manifest["source"]["stage"], json!([0.0, 0.0, 320.0, 240.0]));
    assert_eq!(
        manifest["source"]["sha256"]
            .as_str()
            .map(str::len)
            .expect("a digest"),
        64
    );

    // A layer root renders its Z value and its sorting flag.
    let layer = &manifest["nodes"][0];
    assert_eq!(layer["id"], json!("bg"));
    assert_eq!(layer["parent"], Value::Null);
    assert_eq!(layer["label"], json!("bg"));
    assert_eq!(layer["matrix"], json!([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
    assert_eq!(layer["z"], json!(-20));
    assert_eq!(layer["y_sort"], json!(false));
    assert_eq!(manifest["nodes"][2]["y_sort"], json!(true));
    assert_eq!(manifest["nodes"][1]["z"], json!(-10));

    // A drawing node names its asset, its entity, its color and its origin.
    let drawn = plan
        .nodes
        .iter()
        .position(|node| node.asset.is_some())
        .expect("one drawing node");
    let key = plan.assets[plan.nodes[drawn].asset.expect("an asset")]
        .key
        .clone();
    let rendered = &manifest["nodes"][drawn];
    assert_eq!(rendered["asset"], json!(key));
    assert_eq!(rendered["entity"], json!(""));
    assert_eq!(rendered["color"], Value::Null);
    assert_eq!(rendered["source_path"], json!("root/1"));
    assert_eq!(rendered["label"], json!("root/1"));
    // The child is named `mg`, so the walk lifts it to that layer root.
    assert_eq!(rendered["parent"], json!("mg"));

    // The asset record says where the delivery writes it.
    let asset = &manifest["assets"][key.as_str()];
    assert_eq!(asset["format"], json!("svg"));
    assert_eq!(asset["raster_scale"], json!(2.0));
    assert_eq!(asset["path"], json!(format!("res://symbols/{key}.svg")));
    assert_eq!(asset["bounds"], json!([0.0, 0.0, 10.0, 10.0]));
    assert!(asset["svg"].as_str().expect("markup").starts_with("<svg"));

    // The definitions describe the export and the shape it draws.
    assert_eq!(manifest["definitions"]["50"]["kind"], json!("sprite"));
    assert_eq!(
        manifest["definitions"]["50"]["frames"][0][0]["character_id"],
        json!(1)
    );
    assert_eq!(
        manifest["definitions"]["50"]["frames"][0][0]["matrix"],
        json!({"a": 1.0, "b": 0.0, "c": 0.0, "d": 1.0, "tx": 0.0, "ty": 0.0})
    );
    assert_eq!(manifest["definitions"]["1"]["kind"], json!("shape"));
    assert_eq!(manifest["definitions"]["1"]["asset"], json!(key));

    // The diagnostics carry the wire type's own field names.
    let diagnostics = &manifest["diagnostics"];
    assert_eq!(diagnostics["actionscript_executed"], json!(false));
    assert_eq!(diagnostics["omitted_text_placement_count"], json!(0));
    assert_eq!(diagnostics["omitted_bounds_guide_count"], json!(0));
    assert_eq!(diagnostics["default_frame"], json!(0));
    assert_eq!(diagnostics["export"], json!("m1"));
    assert_eq!(diagnostics["character_id"], json!(50));
    assert_eq!(diagnostics["catalog_keys"], json!(["m1"]));
    assert_eq!(diagnostics["rasterizer"], Value::Null);
    assert_eq!(
        diagnostics["clip_rect_source"],
        json!("artwork_bounds_fallback")
    );
    assert_eq!(diagnostics["clip_rect"], json!([0.0, 0.0, 10.0, 10.0]));
}

/// A minimal ABC writer: pools, methods, instances, classes and method bodies.
///
/// Indexes are returned one-based, matching the wire encoding (index zero is
/// the reserved "any" entry).
#[derive(Default)]
struct Abc {
    ints: Vec<i32>,
    uints: Vec<u32>,
    doubles: Vec<f64>,
    strings: Vec<String>,
    namespaces: Vec<(u8, u32)>,
    namespace_sets: Vec<Vec<u32>>,
    multinames: Vec<Vec<u8>>,
    methods: Vec<Vec<u8>>,
    instances: Vec<Vec<u8>>,
    classes: Vec<Vec<u8>>,
    scripts: Vec<Vec<u8>>,
    bodies: Vec<Vec<u8>>,
}

impl Abc {
    fn string(&mut self, value: &str) -> u32 {
        self.strings.push(value.to_string());
        self.strings.len() as u32
    }

    fn namespace(&mut self, kind: u8, name: u32) -> u32 {
        self.namespaces.push((kind, name));
        self.namespaces.len() as u32
    }

    fn qname(&mut self, namespace: u32, name: u32) -> u32 {
        let mut entry = vec![0x07];
        u30(&mut entry, namespace);
        u30(&mut entry, name);
        self.multinames.push(entry);
        self.multinames.len() as u32
    }

    fn method(&mut self) -> u32 {
        let mut entry = Vec::new();
        u30(&mut entry, 0); // Parameter count.
        u30(&mut entry, 0); // Return type.
        u30(&mut entry, 0); // Method name.
        entry.push(0); // Flags.
        self.methods.push(entry);
        // The method table is zero-based, unlike the constant pools.
        self.methods.len() as u32 - 1
    }

    fn trait_method(&mut self, name: u32, method: u32) -> Vec<u8> {
        let mut entry = Vec::new();
        u30(&mut entry, name);
        entry.push(1); // Trait kind: method.
        u30(&mut entry, 0); // Dispatch id.
        u30(&mut entry, method);
        entry
    }

    fn instance(&mut self, name: u32, super_name: u32, init_method: u32, traits: Vec<Vec<u8>>) {
        let mut entry = Vec::new();
        u30(&mut entry, name);
        u30(&mut entry, super_name);
        entry.push(0); // Flags.
        u30(&mut entry, 0); // Interfaces.
        u30(&mut entry, init_method);
        u30(&mut entry, traits.len() as u32);
        for trait_ in traits {
            entry.extend_from_slice(&trait_);
        }
        self.instances.push(entry);
    }

    fn class(&mut self, init_method: u32) {
        let mut entry = Vec::new();
        u30(&mut entry, init_method);
        u30(&mut entry, 0); // Traits.
        self.classes.push(entry);
    }

    fn body(&mut self, method: u32, code: &[u8], local_count: u32) {
        let mut entry = Vec::new();
        u30(&mut entry, method);
        u30(&mut entry, 4); // Max stack.
        u30(&mut entry, local_count);
        u30(&mut entry, 0); // Init scope depth.
        u30(&mut entry, 0); // Max scope depth.
        u30(&mut entry, code.len() as u32);
        entry.extend_from_slice(code);
        u30(&mut entry, 0); // Exceptions.
        u30(&mut entry, 0); // Traits.
        self.bodies.push(entry);
    }

    fn finish(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&16u16.to_le_bytes()); // Minor version.
        out.extend_from_slice(&46u16.to_le_bytes()); // Major version.

        let mut pool = Vec::new();
        u30(&mut pool, self.ints.len() as u32 + 1);
        for value in &self.ints {
            u30(&mut pool, *value as u32);
        }
        u30(&mut pool, self.uints.len() as u32 + 1);
        for value in &self.uints {
            u30(&mut pool, *value);
        }
        u30(&mut pool, self.doubles.len() as u32 + 1);
        for value in &self.doubles {
            pool.extend_from_slice(&value.to_le_bytes());
        }
        u30(&mut pool, self.strings.len() as u32 + 1);
        for value in &self.strings {
            u30(&mut pool, value.len() as u32);
            pool.extend_from_slice(value.as_bytes());
        }
        u30(&mut pool, self.namespaces.len() as u32 + 1);
        for (kind, name) in &self.namespaces {
            pool.push(*kind);
            u30(&mut pool, *name);
        }
        u30(&mut pool, self.namespace_sets.len() as u32 + 1);
        for set in &self.namespace_sets {
            u30(&mut pool, set.len() as u32);
            for index in set {
                u30(&mut pool, *index);
            }
        }
        u30(&mut pool, self.multinames.len() as u32 + 1);
        for entry in &self.multinames {
            pool.extend_from_slice(entry);
        }
        out.extend_from_slice(&pool);

        write_vec(&mut out, &self.methods);
        u30(&mut out, 0); // Metadata.
        write_vec(&mut out, &self.instances);
        // The class_info array has no length prefix; its length is the
        // instance count.
        for entry in &self.classes {
            out.extend_from_slice(entry);
        }
        write_vec(&mut out, &self.scripts);
        write_vec(&mut out, &self.bodies);
        out
    }
}

/// Writes a count-prefixed vector of pre-encoded entries.
fn write_vec(out: &mut Vec<u8>, entries: &[Vec<u8>]) {
    u30(out, entries.len() as u32);
    for entry in entries {
        out.extend_from_slice(entry);
    }
}

/// Writes an unsigned 30-bit value.
fn u30(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// Appends `getlocal_0; pushscope` — the method prologue.
fn prologue(code: &mut Vec<u8>) {
    code.push(0xd0);
    code.push(0x30);
}

/// Appends a `findpropstrict` on a multiname.
fn find_prop_strict(code: &mut Vec<u8>, multiname: u32) {
    code.push(0x5d);
    u30(code, multiname);
}

/// Appends a `setproperty` on a multiname.
fn set_property(code: &mut Vec<u8>, multiname: u32) {
    code.push(0x61);
    u30(code, multiname);
}

/// Builds an ABC with a class named `name` whose `frame1` records four bounds.
///
/// The recognizer matches the class against the export name and its superclass
/// against `MapMc`, so this payload is what makes a synthetic source carry an
/// authored clip rectangle.
fn map_bounds_abc(name: &str, values: [i16; 4]) -> Vec<u8> {
    let mut abc = Abc::default();
    let class = abc.string(name);
    let super_name = abc.string("MapMc");
    let frame1 = abc.string("frame1");
    let start_x = abc.string("startX");
    let start_y = abc.string("startY");
    let end_x = abc.string("endX");
    let end_y = abc.string("endY");
    let namespace = abc.namespace(0x16, 0);

    let mn_class = abc.qname(namespace, class);
    let mn_super = abc.qname(namespace, super_name);
    let mn_frame1 = abc.qname(namespace, frame1);
    let names = [
        abc.qname(namespace, start_x),
        abc.qname(namespace, start_y),
        abc.qname(namespace, end_x),
        abc.qname(namespace, end_y),
    ];

    let method = abc.method();
    let trait_ = abc.trait_method(mn_frame1, method);
    abc.instance(mn_class, mn_super, method, vec![trait_]);
    abc.class(method);

    let mut code = Vec::new();
    prologue(&mut code);
    for (multiname, value) in names.iter().zip(values) {
        find_prop_strict(&mut code, *multiname);
        code.push(0x25); // Pushshort.
        u30(&mut code, value as u32);
        set_property(&mut code, *multiname);
    }
    code.push(0x47); // Returnvoid.
    abc.body(method, &code, 1);
    abc.finish()
}
