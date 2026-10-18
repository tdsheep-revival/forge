//! Compiling one map display list into a typed scene plan.
//!
//! A map is an exported sprite whose first frame places the named layer roots
//! (`bg`, `mg`, `fg`), the world-unit roots (`u<number>`, one anchor each) and
//! the artwork the scene draws. This module walks that structure once and
//! produces everything the delivery needs: the ordered scene nodes with their
//! layers and Z values, the content-addressed assets those nodes draw, the
//! authored clip rectangle, and the diagnostics a build records.
//!
//! Nothing here reads a repository path or writes a file, and no step of the
//! conversion executes the source's ActionScript: the clip rectangle is
//! recognized structurally by [`crate::compile::bounds`]'s port of the library's
//! `script::root_bounds`, and every other fact comes from the decoded document.
//!
//! What the plan preserves, and what it deliberately omits:
//!
//! - **Layers.** `bg`, `mg`, `fg` are compositing groups at Z -20, -10 and 20;
//!   `world` is a plain node at Z 0 with Y sorting enabled, holding one anchored
//!   group per authored world unit plus the artwork that belongs to no layer.
//! - **Authored animation.** A sprite keeps its authored frames: the plan
//!   emits one variant node per distinct authored frame plus the sequence and
//!   rate the runtime steps it with, so no in-between pose is invented.
//! - **Masks, filters and blend modes.** A placement that the runtime cannot
//!   play as a node is baked, per authored tick, into a content-addressed asset
//!   exactly where the source asked for it ([`flat`]).
//! - **Text.** Text and font placements are omitted, with a count in the
//!   diagnostics: the scene runtime draws no text.
//! - **Authored clip-bound guides.** A hollow rectangular frame that covers the
//!   map's own clip rectangle is the source's bounds guide, not artwork, and is
//!   dropped in place ([`bounds`]).
//!
//! # The order of the decisions
//!
//! Each decision changes what the next one sees, so the order is the recorded
//! reference's own:
//!
//! 1. A placement whose filter list is a chain of color matrices with no
//!    positive alpha offset becomes a group node carrying the last matrix, with
//!    one nested group per earlier matrix in reverse order, and the artwork
//!    visited under the innermost one. Each matrix stays its own compositing
//!    boundary, because the runtime clamps between boundaries and a product of
//!    two matrices computes different pixels.
//! 2. A shape becomes one node drawing its asset. A shape whose body is empty,
//!    and a shape that is nothing but a bounds guide, contribute no node.
//! 3. A sprite with filters, a direct clip-depth mask or a direct non-normal
//!    blend is baked per authored tick ([`flat`]), because the runtime plays
//!    nodes and not those features.
//! 4. Every other sprite keeps its authored frames: one holder node, one
//!    variant per distinct authored frame, and the `timeline` the runtime steps
//!    those variants with.
//!
//! The plan has no placement-override configuration, so a layer is only chosen
//! for a root child; the reference's "cannot lift an animated ancestor's child"
//! rejection cannot arise and is not reproduced.
//!
//! # Assets
//!
//! Every asset is content-addressed by its own markup, so two equal drawings
//! are one texture and a rebuild that changes nothing produces no new key. A
//! shape's asset is its own SVG document at the plan's raster scale; a baked
//! group's asset is the composer's body at [`BAKED_RASTER_SCALE`], ready for
//! the delivery's rasteriser, because the engine's SVG importer implements
//! neither filters nor clip paths nor blend modes.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use framewright::core::color::ColorTransform;
use framewright::core::geometry::{Matrix, Rect};
use framewright::core::ids::{CharacterId, Depth};
use framewright::render::svg::number;
use framewright::render::{SvgOptions, effects};
use framewright::shape::{DrawPath, Shape};
use framewright::source::{BlendMode, Definition, Document, Error, Filter};
use framewright::timeline::clock::Time;
use framewright::timeline::compose::Composer;
use framewright::timeline::placement::Instance;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::bounds;
use super::flat::{Drawing, MapComposer, MapPolicy};
use crate::wire;

/// Z value of the background layer.
pub const Z_BACKGROUND: i32 = -20;
/// Z value of the midground layer.
pub const Z_MIDGROUND: i32 = -10;
/// Z value of the world layer.
pub const Z_WORLD: i32 = 0;
/// Z value of the foreground layer.
pub const Z_FOREGROUND: i32 = 20;

/// The scale a baked effect group is rasterised at.
///
/// Baked groups carry filters, clip paths and blend modes the engine's SVG
/// importer does not implement, so they are rasterised by the resolved
/// rasteriser at twice the logical size.
pub const BAKED_RASTER_SCALE: f64 = 2.0;

/// The largest scene the compiler will produce.
pub const MAX_SCENE_NODES: usize = 20_000;

/// The layer roots of a map scene, in the order the plan emits them.
const LAYERS: [(&str, i32); 4] = [
    ("bg", Z_BACKGROUND),
    ("mg", Z_MIDGROUND),
    ("world", Z_WORLD),
    ("fg", Z_FOREGROUND),
];

/// The scale a map's own artwork is delivered at.
///
/// The reference delivers maps at twice their logical size, which keeps
/// authored line work crisp when the engine scales a texture up.
const RASTER_SCALE: f64 = 2.0;

/// The largest effect-group cycle the compiler will bake.
///
/// A sprite whose nested clips close their cycles over a longer span is refused
/// instead of baking an unbounded number of states.
const MAX_EFFECT_CYCLE: u64 = 4096;

/// The smallest side an asset's view box is given, in user units.
///
/// A source shape can be a point or a hairline, and an SVG view box of zero
/// width or height is not renderable.
const MINIMUM_VIEW: f32 = 0.1;

/// Why a map could not be compiled.
#[derive(Debug, thiserror::Error)]
pub enum MapError {
    /// The source reached a feature the converter cannot represent; the
    /// message names the character, the timeline, the frame and the feature.
    #[error("{0}")]
    Source(#[from] Error),
    /// The named export does not exist in the source.
    #[error("{0}")]
    Export(String),
    /// The source structure cannot be expressed as a map scene.
    #[error("{0}")]
    Unsupported(String),
}

/// The derived facts of one map source.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceFacts {
    /// Source file name, for diagnostics only.
    pub file: String,
    /// SHA-256 of the source bytes.
    pub sha256: String,
    /// Export name the map was compiled from.
    pub export: String,
    /// Root character of the export.
    pub character_id: u16,
    /// Authored frame rate of the main timeline.
    pub fps: f64,
    /// Stage rectangle, as `[min_x, min_y, width, height]`.
    pub stage: [f64; 4],
}

/// The sequence the runtime steps one authored timeline with.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineSpec {
    /// One authored frame index per runtime tick.
    pub sequence: Vec<usize>,
    /// Rate the sequence is stepped at.
    pub fps: f64,
    /// Identity of the instance the clock belongs to, shared by its copies.
    pub instance_key: String,
}

/// Which form one planned asset takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapAssetFormat {
    /// Scalable markup the engine imports itself.
    Svg,
    /// A PNG the engine imports as a ready bitmap.
    ///
    /// The compiler rasterises a baked effect's markup into one; a size pass
    /// stores the pixels it measured as one.
    Png,
    /// Lossless WebP, the smaller stored form of a PNG.
    ///
    /// Only `08-format` writes this form, and only for artwork whose stored
    /// pixels the engine reads back identically.
    Webp,
}

impl MapAssetFormat {
    /// Returns the asset's file extension.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }

    /// Whether the asset is delivered as stored pixels instead of markup.
    pub fn is_raster(self) -> bool {
        matches!(self, Self::Png | Self::Webp)
    }
}

/// The geometry one shape's own document draws.
///
/// This is what the compiler held all along: the ordered drawing paths its
/// markup was written from, and the markup each of them became, in the same
/// order. Every coordinate is in the markup's own user space, so a pass can ask
/// what the artwork draws — whether one path is a closed solid contour, whether
/// the document paints in one color — without reading the document back.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetGeometry {
    /// The rectangle the document draws, in the markup's own user space.
    ///
    /// This is the shape's own bounds. The view box the document declares is
    /// this rectangle with a non-degenerate extent, so a document rebuilt from
    /// the geometry declares the same view box again.
    pub view: Rect,
    /// The `<defs>` element the document holds, empty when it holds none.
    pub defs: String,
    /// One rendered `<path>` element per [`Self::paths`] entry, in the same
    /// order. A path that draws nothing renders as an empty string, so the two
    /// lists stay index-aligned.
    pub elements: Vec<String>,
    /// The ordered drawing paths the elements were rendered from.
    pub paths: Vec<DrawPath>,
}

/// One texture the plan's nodes draw.
///
/// An asset is either markup or stored pixels. `svg` always holds the markup the
/// artwork was drawn from — it is what a scalable asset is delivered as, and what
/// a rasterised asset was rasterised from — and `raster` holds the encoded file a
/// size pass stored in its place. The two are exclusive in what they draw: an
/// asset with a raster is delivered as those bytes, and its markup is kept for
/// the readable manifest only.
///
/// A `06-coverage` asset is the one whose pixels are not the artwork: its raster
/// is a coverage plane and `coverage_color` is the single color the plane is
/// drawn in, so its markup is what the plane was measured from rather than what
/// it was rasterised from. A tile a tiling cut out of another texture has no
/// markup of its own at all, because it was never drawn from one.
#[derive(Clone, Debug, PartialEq)]
pub struct MapAsset {
    /// Content-addressed identity, and the asset's file stem.
    ///
    /// The key addresses what the asset delivers: the digest of its markup, or of
    /// the stored pixels a size pass wrote.
    pub key: String,
    /// The markup the artwork was drawn from.
    pub svg: String,
    /// The shape's own geometry, when the markup is one shape's own document.
    ///
    /// The compiler already holds the paths its markup was written from, so a
    /// pass that needs to know what the artwork draws reads them here instead of
    /// parsing the markup back. This is `Some` exactly when `svg` is a document
    /// built from one shape's drawing paths — the shape's own document, a run of
    /// it a split staged, or such a document rewritten in place — and `None`
    /// otherwise: a baked effect's body carries clip paths, filters and blend
    /// groups the engine's importer does not implement in parts, a tile was cut
    /// out of a texture, and a coverage plane's pixels are not the artwork.
    pub geometry: Option<AssetGeometry>,
    /// Whether this asset is published once for the whole corpus.
    ///
    /// Two maps that draw byte-identical artwork would otherwise each deliver
    /// their own copy of it. The corpus sharing pass marks such an asset shared,
    /// and the delivery publishes it once under `maps/shared/` while every map
    /// that draws it records the same path as its dependency.
    pub shared: bool,
    /// The stored raster, when a size pass replaced the artwork with pixels.
    pub raster: Option<Vec<u8>>,
    /// Bounds of the drawn artwork, in the plan's own space.
    pub bounds: Rect,
    /// Scale the texture is drawn at.
    pub raster_scale: f64,
    /// The form the asset takes.
    pub format: MapAssetFormat,
    /// Which bake produced the asset, when it was baked.
    pub effect_kind: Option<String>,
    /// The one color a coverage plane is drawn in, when the asset is one.
    ///
    /// The pixels of such an asset are coverage, so the scene draws the color
    /// through them: the sprite carries the color as metadata and the delivered
    /// runtime multiplies its own channel by it. An asset that is not a coverage
    /// plane carries none, and draws its own color.
    pub coverage_color: Option<[f64; 4]>,
    /// The imported-texture compression the compression pass accepted.
    ///
    /// Its presence is what makes the delivery publish the engine's own import
    /// sidecar beside the texture, so a downstream project imports it compressed
    /// instead of losslessly. Absent for a texture no trial accepted, which is
    /// imported the way the engine imports it by default.
    pub compression: Option<crate::optimize::measure::ImportSettings>,
}

/// One ordered drawing part of a planned node.
///
/// A compiled node draws its artwork with one sprite. A size pass that proves
/// the artwork is drawn better as several parts — a simple outline as native
/// geometry, the rest as its own texture — replaces that one sprite with this
/// ordered list, and the delivery builds one scene node per part in paint
/// order. The parts of one node all live in that node's own space, which is
/// where the compiled sprite places the asset it draws.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanPart {
    /// A filled polygon the scene draws as native geometry.
    Polygon {
        /// The polygon's points, in the node's own space, in order.
        points: Vec<[f64; 2]>,
        /// The fill color, straight RGBA in `0..=1`.
        color: [f64; 4],
    },
    /// A texture, drawn from the node's own origin.
    Asset {
        /// Index of the asset in the plan's asset list.
        asset: usize,
    },
    /// The solid rectangles a tiling found, drawn as one native polygon node.
    ///
    /// A tiling replaces a large backdrop with the cells that draw something:
    /// the cells that are one flat color become one polygon node of several
    /// rectangles, each with its own fill, because a rectangle of one color is
    /// exactly what native geometry draws for nothing. One node carries them all
    /// because the parts of one node share a paint order and a color transform,
    /// and because the rectangles never overlap.
    Solid {
        /// The rectangles, in cell order.
        regions: Vec<SolidRegion>,
    },
    /// A region of a tile texture, drawn where the asset says it lands.
    Tile {
        /// Index of the asset in the plan's asset list.
        asset: usize,
        /// The sub-rectangle of that texture to draw, in its own pixels, as
        /// `[x, y, width, height]`.
        ///
        /// A tile keeps a guard border of the artwork around its cell, so the
        /// drawn region is the cell inside it: what a magnified edge samples is
        /// then the neighbor the texture really had, not the empty space outside
        /// the tile.
        region: [u32; 4],
    },
}

/// One rectangle a tiling draws as native solid geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolidRegion {
    /// The rectangle's corners, in the node's own space, in winding order.
    pub points: [[f64; 2]; 4],
    /// The fill color, straight RGBA in `0..=1`.
    pub color: [f64; 4],
}

/// One node of the planned scene.
///
/// `parent` indexes the plan's own node list and is always smaller than the
/// node's index, so a consumer can create the scene in order.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanNode {
    /// Scene node name, unique among its siblings.
    pub id: String,
    /// Index of the parent node, or `None` for the root of the plan's tree.
    pub parent: Option<usize>,
    /// Readable label, for diagnostics.
    pub label: String,
    /// Local transform.
    pub matrix: Matrix,
    /// Depth path of the source placement this node came from.
    pub source_path: String,
    /// Z value, when the node sets one.
    pub z: Option<i32>,
    /// Whether the node sorts its children by Y.
    pub y_sort: bool,
    /// Whether the node is visible; only the first variant of an animation is.
    pub visible: bool,
    /// Index of the asset this node draws, when it draws one.
    pub asset: Option<usize>,
    /// Ordered drawing parts, empty while the node draws its asset with one
    /// sprite.
    ///
    /// A node a size pass split draws nothing on its own: its parts are what
    /// the scene builds beneath it, so `asset` is `None` then.
    pub parts: Vec<PlanPart>,
    /// World entity this node belongs to, empty for authored artwork.
    pub entity: String,
    /// Composed color transform, absent when it changes nothing.
    pub color: Option<ColorTransform>,
    /// World-unit anchor this node owns, when it is a sorting anchor.
    pub entity_anchor: Option<String>,
    /// Variant index of an animation node.
    pub frame_variant: Option<usize>,
    /// Timeline the runtime steps this node with.
    pub timeline: Option<TimelineSpec>,
    /// Color matrix filter chain applied by the node's group.
    pub color_filter: Option<[f32; 20]>,
    /// Color transform the group applies after the filter chain.
    pub filter_color: Option<ColorTransform>,
    /// Entity the filtered group belongs to.
    pub filter_entity: Option<String>,
}

impl PlanNode {
    /// Returns every asset index the node draws, in paint order.
    ///
    /// A compiled node draws its own asset; a node a size pass split draws the
    /// assets of its parts, in the order they are painted.
    pub fn drawn_assets(&self) -> impl Iterator<Item = usize> + '_ {
        self.asset
            .into_iter()
            .chain(self.parts.iter().filter_map(|part| match part {
                PlanPart::Asset { asset } | PlanPart::Tile { asset, .. } => Some(*asset),
                PlanPart::Polygon { .. } | PlanPart::Solid { .. } => None,
            }))
    }

    /// Returns how many drawing leaves the node becomes in the scene.
    ///
    /// A compiled node that draws an asset becomes one sprite; a node a size
    /// pass split becomes one node per part, because a polygon is not a texture
    /// and two parts cannot share one.
    pub fn drawing_leaves(&self) -> usize {
        if self.parts.is_empty() {
            usize::from(self.asset.is_some())
        } else {
            self.parts.len()
        }
    }
}

/// Everything one map conversion delivers.
#[derive(Clone, Debug)]
pub struct MapPlan {
    /// The resource this plan belongs to, which is also its export name.
    pub resource: String,
    /// The derived facts of the source.
    pub source: SourceFacts,
    /// Bounds of every drawn asset, in the plan's own space.
    pub bounds: Rect,
    /// Authored clip rectangle of the map.
    pub clip_rect: Rect,
    /// Where the clip rectangle came from.
    pub clip_rect_source: String,
    /// Scene nodes, in creation order.
    pub nodes: Vec<PlanNode>,
    /// Assets the nodes draw, in registration order.
    pub assets: Vec<MapAsset>,
    /// Readable per-character structure of the source.
    pub definitions: BTreeMap<String, PlanDefinition>,
    /// What the conversion measured.
    pub diagnostics: MapDiagnostics,
}

impl MapPlan {
    /// Every node index that draws an asset.
    pub fn sprite_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|node| node.asset.is_some())
            .count()
    }
}

/// The readable structure of one source character.
#[derive(Clone, Debug, PartialEq)]
pub enum PlanDefinition {
    /// A shape, resolved to the asset that draws it.
    Shape {
        /// The asset key, absent when the shape draws nothing.
        asset: Option<String>,
    },
    /// A sprite, with the authored frames the scene plays it with.
    Sprite {
        /// Frame labels, by label.
        labels: BTreeMap<String, usize>,
        /// One entry per distinct authored frame the plan emitted.
        frames: Vec<Vec<DefinitionPlacement>>,
        /// How the sprite was represented, when it was not decomposed.
        representation: Option<String>,
        /// Rate the runtime samples the sprite at, for a baked sprite.
        sample_fps: Option<f64>,
        /// The runtime's tick sequence, for a baked sprite.
        sample_sequence: Option<Vec<usize>>,
    },
}

/// One placement of one readable frame.
#[derive(Clone, Debug, PartialEq)]
pub struct DefinitionPlacement {
    /// Display-list depth the placement occupies.
    pub depth: u16,
    /// Character the placement draws.
    pub character_id: u16,
    /// Transform of the placement.
    pub matrix: Matrix,
    /// Composed color transform, absent when it changes nothing.
    pub color: Option<ColorTransform>,
    /// Whether the placement is clipped by a mask.
    pub clip_depth: Option<u16>,
    /// Blend mode code the placement asks for.
    pub blend_mode: u8,
    /// Identity of the placement, which is what makes two equal frames
    /// different frames.
    pub instance: u64,
    /// Filters the placement applies, rendered for the readable report.
    pub filters: Vec<serde_json::Value>,
    /// Authored instance name, absent when the placement has none.
    pub name: Option<String>,
}

/// What one map conversion measured.
///
/// Every field participates in the delivered catalog or explains the
/// conversion, so the numbers are recorded whichever build produced them.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct MapDiagnostics {
    /// Diagnostics the conversion wants a reader to see.
    pub warnings: Vec<String>,
    /// Whether any authored ActionScript was executed; always false.
    pub actionscript_executed: bool,
    /// How many authored bounds guides were omitted.
    pub omitted_bounds_guide_count: u32,
    /// How many text placements were omitted.
    pub omitted_text_placement_count: u32,
    /// The frame a runtime starts on; always the first authored frame.
    pub default_frame: u32,
    /// How many assets the plan holds.
    pub unique_asset_count: u32,
    /// How many of them are scalable markup.
    pub unique_svg_count: u32,
    /// How many of them are rasterised.
    pub unique_png_count: u32,
    /// How many assets a mask, filter, group or blend bake produced.
    pub baked_effect_groups: u32,
    /// How many authored sprite states the animation node could reuse.
    pub deduplicated_state_count: u32,
    /// How many nodes draw an asset.
    pub scene_sprite_count: u32,
    /// How many nodes the scene holds.
    pub scene_node_count: u32,
    /// Total bytes of scalable markup.
    pub svg_bytes: u64,
    /// Total bytes of rasterised assets.
    pub png_bytes: u64,
    /// RGBA bytes the drawn textures allocate at their raster scale.
    pub estimated_texture_bytes_rgba8: u64,
    /// The rasteriser baked assets were rendered with, when one was used.
    pub rasterizer: Option<String>,
    /// The authored clip rectangle, as `[min_x, min_y, width, height]`.
    pub clip_rect: [f64; 4],
    /// Where the clip rectangle came from.
    pub clip_rect_source: String,
    /// The export the map was compiled from.
    pub export: String,
    /// Root character of the export.
    pub character_id: u16,
    /// Authored frame rate of the main timeline.
    pub fps: f64,
    /// Every catalog key that resolves to this resource.
    pub catalog_keys: Vec<String>,
    /// What the size passes measured, when the plan was optimized.
    #[serde(default)]
    pub optimization: Option<MapOptimization>,
}

/// What the map size passes measured for one resource.
///
/// The chain's rows are recorded here so a reader of the delivered manifest sees
/// which passes ran, what they changed and what the engine measured before and
/// after them. The detailed per-asset decisions are the build's own journal,
/// published as a readable intermediate.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct MapOptimization {
    /// Revision of the recorded pass behavior.
    pub version: u32,
    /// The gate values candidates were accepted with.
    pub gates: crate::optimize::measure::Gates,
    /// The maximum zoom the gates preserve fidelity for.
    pub max_zoom: f64,
    /// One row per pass that ran, in the recorded order.
    pub passes: Vec<MapOptimizationPass>,
    /// Imported texture bytes before the passes ran.
    pub imported_texture_bytes_before: u64,
    /// Imported texture bytes the passes delivered.
    pub imported_texture_bytes_after: u64,
    /// RGBA texture bytes before the passes ran.
    pub estimated_image_bytes_before: u64,
    /// RGBA texture bytes the passes delivered.
    pub estimated_image_bytes_after: u64,
}

/// What one map size pass measured.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct MapOptimizationPass {
    /// The pass's recorded name.
    pub pass: String,
    /// How many assets the pass rewrote or removed.
    pub changed_assets: u64,
    /// How many candidates the pass accepted.
    pub accepted: u64,
    /// How many candidates the pass rejected.
    pub rejected: u64,
    /// Imported texture bytes after the pass.
    pub imported_texture_bytes: u64,
    /// RGBA texture bytes after the pass.
    pub estimated_image_bytes: u64,
}

/// Compiles one map export into a scene plan.
///
/// `resource` names the export and the delivered resource; `keys` are the
/// catalog keys that resolve to it; `file` and `bytes` only describe the input
/// for the diagnostics and the source digest.
///
/// The walk behind this function is what the module documentation describes:
/// layers and Z values, world-unit anchors, authored animation, baked masks,
/// filters and blend modes, omitted bounds guides and omitted text.
pub fn compile_map(
    document: &Document,
    resource: &str,
    keys: &[String],
    file: &str,
    bytes: &[u8],
) -> Result<MapPlan, MapError> {
    Compiler::new(document, resource, keys, file, bytes).run()
}

/// Renders the readable form of one plan.
///
/// The readable manifest is what a reader inspects after a build: the source
/// facts, the node list, the asset table, the per-character structure and the
/// diagnostics, with the same field names a map manifest has always used.
/// `asset_dir` is the delivered directory the assets are written to, so each
/// entry also records where it landed.
pub fn readable_manifest(plan: &MapPlan, asset_dir: &str) -> serde_json::Value {
    Manifest::of(plan, asset_dir).render()
}

/// Which layer a root child belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    /// The background compositing group.
    Background,
    /// The midground compositing group.
    Midground,
    /// The world-unit sorting group.
    World,
    /// The foreground compositing group.
    Foreground,
}

impl Layer {
    /// Returns the layer root's name.
    fn name(self) -> &'static str {
        match self {
            Self::Background => "bg",
            Self::Midground => "mg",
            Self::World => "world",
            Self::Foreground => "fg",
        }
    }

    /// Returns the layer a root child's authored instance name selects.
    ///
    /// `bg`, `mg` and `fg` name their own layer; `u<digits>` is a world unit;
    /// anything else, and an unnamed child, stays in background source order.
    fn of(name: Option<&str>) -> Self {
        match name {
            Some("mg") => Self::Midground,
            Some("fg") => Self::Foreground,
            Some(authored) if is_world_unit(authored) => Self::World,
            _ => Self::Background,
        }
    }
}

/// Whether an authored instance name is a world unit (`u<digits>`).
fn is_world_unit(name: &str) -> bool {
    name.strip_prefix('u').is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Returns a matrix' coefficients as the bits that identify it.
///
/// Two placements that carry the same transform guide the same way, so a
/// projection is remembered per coefficient value; the bits make that key
/// exact instead of an approximate comparison.
fn matrix_bits(matrix: Matrix) -> [u32; 6] {
    [
        matrix.a.to_bits(),
        matrix.b.to_bits(),
        matrix.c.to_bits(),
        matrix.d.to_bits(),
        matrix.tx.to_bits(),
        matrix.ty.to_bits(),
    ]
}

/// Where one placement sits in the plan's tree.
///
/// These are the values the walk threads from parent to child, gathered so a
/// call site cannot pass them in the wrong order.
struct Visit<'v> {
    /// Index of the node this placement's nodes are added under.
    parent: usize,
    /// Transform from the parent node's space.
    local: Matrix,
    /// Transform from the plan's root space.
    world: Matrix,
    /// Color transform the placement's subtree carries.
    color: Option<ColorTransform>,
    /// Depth path of the placement.
    source_path: &'v str,
    /// World entity the placement belongs to.
    entity: &'v str,
    /// Identity of the placement's clock, shared by its copies.
    instance_path: &'v str,
    /// Filters the placement applies.
    filters: &'v [Filter],
    /// Whether the placement may carry a clip-bound guide.
    allow_guide: bool,
}

/// What one character draws once its authored bounds guides are omitted.
///
/// This is the recorded reference's projection: a placement whose whole subtree
/// is guides disappears, and a sprite that loses a placement is a different
/// sprite for everything downstream, including its frames and its variant
/// count. The answer depends on the accumulated matrix and on whether a
/// clip-depth mask covers the placement, so it is remembered per character,
/// matrix and allowance.
#[derive(Clone, Debug)]
enum Projected {
    /// Every drawing path the character has is a guide, so it draws nothing.
    Vanishes,
    /// A shape that draws something, with the guide paths its placement omits.
    Shape {
        /// Drawing paths the placement omits.
        dropped: Vec<usize>,
    },
    /// A sprite whose frames lost the placements that vanish.
    Sprite(Rc<Vec<Vec<Instance>>>),
    /// A character that is not vector artwork, which guide omission leaves
    /// exactly where it is.
    Opaque,
}

/// The state one compilation builds up.
struct Compiler<'a> {
    /// The document being compiled.
    document: &'a Document,
    /// Name of the export, which is also the resource.
    resource: &'a str,
    /// Catalog keys that resolve to the resource.
    keys: &'a [String],
    /// Input file name, for the diagnostics.
    file: &'a str,
    /// Digest of the input's bytes.
    sha256: String,
    /// The composer, which owns the document's static analysis and the bakes.
    composer: MapComposer<'a>,
    /// The authored clip rectangle, when the source records one.
    source_clip: Option<Rect>,
    /// Scene nodes, in creation order.
    nodes: Vec<PlanNode>,
    /// Node index of each layer root, by layer name.
    layers: BTreeMap<&'static str, usize>,
    /// Assets, in registration order.
    assets: Vec<MapAsset>,
    /// Asset index per content-addressed key.
    assets_by_key: BTreeMap<String, usize>,
    /// Asset of each shape, by character and omitted guide paths.
    shape_assets: BTreeMap<(CharacterId, Vec<usize>), Option<usize>>,
    /// Recognized guide geometry of each character's shape.
    guide_frames: BTreeMap<CharacterId, bounds::Frames>,
    /// Projection of each character at the matrix it was asked about.
    projections: BTreeMap<(CharacterId, [u32; 6], bool), Projected>,
    /// Asset of each composer symbol the bakes produced, by symbol index.
    flat_assets: BTreeMap<usize, Option<usize>>,
    /// Readable structure per character.
    definitions: BTreeMap<String, PlanDefinition>,
    /// Diagnostics a reader must see.
    warnings: Vec<String>,
    /// How many text placements were omitted.
    omitted_text: u32,
    /// How many authored bounds guides were omitted.
    omitted_guides: u32,
    /// Union of every drawn asset's transformed bounds.
    extent: Option<Rect>,
}

impl<'a> Compiler<'a> {
    /// Prepares one compilation.
    fn new(
        document: &'a Document,
        resource: &'a str,
        keys: &'a [String],
        file: &'a str,
        bytes: &[u8],
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let sha256 = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            document,
            resource,
            keys,
            file,
            sha256,
            composer: Composer::new(document, MapPolicy::new(document)),
            source_clip: None,
            nodes: Vec::new(),
            layers: BTreeMap::new(),
            assets: Vec::new(),
            assets_by_key: BTreeMap::new(),
            shape_assets: BTreeMap::new(),
            guide_frames: BTreeMap::new(),
            projections: BTreeMap::new(),
            flat_assets: BTreeMap::new(),
            definitions: BTreeMap::new(),
            warnings: Vec::new(),
            omitted_text: 0,
            omitted_guides: 0,
            extent: None,
        }
    }

    /// Compiles the export into a plan.
    fn run(mut self) -> Result<MapPlan, MapError> {
        let document = self.document;
        let root = document
            .exports
            .get(self.resource)
            .copied()
            .ok_or_else(|| {
                MapError::Export(format!(
                    "no exported SWF symbol named '{}'; exports: {:?}",
                    self.resource,
                    document.exports.keys().collect::<Vec<_>>()
                ))
            })?;
        self.source_clip = framewright::script::root_bounds(document, root)?;
        self.add_layers()?;
        let mut stack = Vec::new();
        let root_visit = Visit {
            parent: self.layers["bg"],
            local: Matrix::IDENTITY,
            world: Matrix::IDENTITY,
            color: None,
            source_path: "root",
            entity: "",
            instance_path: "root",
            filters: &[],
            allow_guide: true,
        };
        self.visit(root, &root_visit, &mut stack)?;

        let extent = self.extent.unwrap_or_else(unit_rect);
        let clip_rect = self.source_clip.unwrap_or(extent);
        let clip_rect_source = match self.source_clip {
            Some(_) => format!("{}.frame1 -> MapMc.endX/endY", self.resource),
            None => String::from("artwork_bounds_fallback"),
        };
        let diagnostics = self.diagnostics(extent, clip_rect, &clip_rect_source, root);
        Ok(MapPlan {
            resource: self.resource.to_string(),
            source: SourceFacts {
                file: self.file.to_string(),
                sha256: self.sha256,
                export: self.resource.to_string(),
                character_id: root.get(),
                fps: document.header.frame_rate.as_f64(),
                stage: rect_values(document.header.stage),
            },
            bounds: extent,
            clip_rect,
            clip_rect_source,
            nodes: self.nodes,
            assets: self.assets,
            definitions: self.definitions,
            diagnostics,
        })
    }

    /// Adds the four layer roots the plan starts with.
    fn add_layers(&mut self) -> Result<(), MapError> {
        for (layer, z) in LAYERS {
            if self.nodes.len() >= MAX_SCENE_NODES {
                return Err(self.too_many_nodes());
            }
            let index = self.nodes.len();
            self.layers.insert(layer, index);
            self.nodes.push(layer_node(layer, z));
        }
        Ok(())
    }

    /// Visits one placement and everything it draws.
    fn visit(
        &mut self,
        character: CharacterId,
        visit: &Visit<'_>,
        stack: &mut Vec<CharacterId>,
    ) -> Result<(), MapError> {
        let document = self.document;
        if stack.contains(&character) {
            return Err(MapError::Unsupported(format!(
                "recursive map definition at {} (character {character})",
                visit.source_path
            )));
        }
        if self.composer.is_text_only(character)? {
            self.omitted_text += 1;
            return Ok(());
        }
        if color_chain(visit.filters) {
            return self.visit_color_chain(character, visit, stack);
        }
        let mut ancestry = Vec::new();
        let projected = self.projected(character, visit.world, visit.allow_guide, &mut ancestry)?;
        match document.definition(character) {
            None => Err(MapError::Unsupported(format!(
                "a reference to undefined character {character} at {}",
                visit.source_path
            ))),
            Some(Definition::Shape(_)) => self.visit_shape(character, &projected, visit),
            Some(Definition::Sprite(_)) => self.visit_sprite(character, &projected, visit, stack),
            // Text is omitted before this point; the arm keeps the match total.
            Some(Definition::Text(_)) => Ok(()),
            Some(Definition::Bitmap(_) | Definition::Font(_)) => {
                Err(MapError::Unsupported(format!(
                    "a placement of a character that is neither a shape nor a sprite \
                     (character {character}) at {}",
                    visit.source_path
                )))
            }
        }
    }

    /// Visits a placement whose filters are a chain of color matrices.
    ///
    /// The artwork is visited under the innermost boundary with no filters of
    /// its own, so a chain on a shape, a chain on a sprite and a chain on a
    /// sprite's frames all resolve the same way.
    fn visit_color_chain(
        &mut self,
        character: CharacterId,
        visit: &Visit<'_>,
        stack: &mut Vec<CharacterId>,
    ) -> Result<(), MapError> {
        let last = visit.filters.len() - 1;
        let coefficients = color_matrix(&visit.filters[last]);
        let source_path = visit.source_path.to_string();
        let entity = visit.entity.to_string();
        let color = visit.color;
        let holder = self.add_node(visit.parent, visit.source_path, visit.local, |node| {
            node.source_path = source_path;
            node.color_filter = coefficients;
            node.filter_color = color;
            node.filter_entity = Some(entity);
        })?;
        let mut holder = holder;
        for filter in visit.filters[..last].iter().rev() {
            let coefficients = color_matrix(filter);
            let label = format!("{}/color_filter", visit.source_path);
            holder = self.add_node(holder, &label, Matrix::IDENTITY, |node| {
                node.color_filter = coefficients;
            })?;
        }
        let inner = Visit {
            parent: holder,
            local: Matrix::IDENTITY,
            world: visit.world,
            color: None,
            source_path: visit.source_path,
            entity: visit.entity,
            instance_path: visit.instance_path,
            filters: &[],
            allow_guide: visit.allow_guide,
        };
        self.visit(character, &inner, stack)
    }

    /// Visits a shape: one node drawing it, or its guide omitted in place.
    fn visit_shape(
        &mut self,
        character: CharacterId,
        projected: &Projected,
        visit: &Visit<'_>,
    ) -> Result<(), MapError> {
        let dropped = match projected {
            Projected::Shape { dropped } => dropped.clone(),
            // A shape that is nothing but its guide draws nothing at all.
            Projected::Vanishes => return Ok(()),
            // The projection is taken for the same definition, so a shape can
            // only be projected as a shape.
            Projected::Sprite(_) | Projected::Opaque => {
                return Err(MapError::Unsupported(format!(
                    "a shape projection of a character that is not a shape (character {character})"
                )));
            }
        };
        let asset = if visit.filters.is_empty() {
            self.shape_asset(character, &dropped)?
        } else {
            let symbol = self.composer.static_symbol(character, visit.filters)?;
            self.register_flat_assets()?;
            self.flat_assets.get(&symbol).copied().flatten()
        };
        let Some(asset) = asset else {
            // The shape draws nothing, or nothing but its bounds guide.
            return Ok(());
        };
        let bounds = self.assets[asset].bounds;
        self.extend(visit.world.transform_rect(bounds));
        let key = self.assets[asset].key.clone();
        let source_path = visit.source_path.to_string();
        let entity = visit.entity.to_string();
        let color = visit.color;
        self.add_node(visit.parent, visit.source_path, visit.local, |node| {
            node.asset = Some(asset);
            node.color = color;
            node.entity = entity;
            node.source_path = source_path;
        })?;
        self.definitions.insert(
            character.to_string(),
            PlanDefinition::Shape { asset: Some(key) },
        );
        Ok(())
    }

    /// Visits a sprite: decomposed into authored frames, or baked per tick.
    fn visit_sprite(
        &mut self,
        character: CharacterId,
        projected: &Projected,
        visit: &Visit<'_>,
        stack: &mut Vec<CharacterId>,
    ) -> Result<(), MapError> {
        let frames = match projected {
            Projected::Sprite(frames) => Rc::clone(frames),
            Projected::Vanishes => {
                // A vanished placement draws nothing — but the root export is
                // what names the map, so the reference replaces one whose whole
                // subtree is guides with an empty sprite instead of dropping
                // the map's first node.
                if visit.source_path != "root" {
                    return Ok(());
                }
                let count = match self.document.timeline(character) {
                    Some(_) => self.composer.frames(character)?.len(),
                    None => 1,
                };
                Rc::new(vec![Vec::new(); count])
            }
            // The projection is taken for the same definition, so a sprite can
            // only be projected as a sprite.
            Projected::Shape { .. } | Projected::Opaque => {
                return Err(MapError::Unsupported(format!(
                    "a sprite projection of a character that is not a sprite (character {character})"
                )));
            }
        };
        if !visit.filters.is_empty() || self.has_direct_mask_or_blend(&frames)? {
            return self.bake_effect_states(character, &frames, visit);
        }
        let labels = self.labels(character);
        let readable = self.readable_frames(&frames)?;
        let source_path = visit.source_path.to_string();
        let holder = self.add_node(visit.parent, visit.source_path, visit.local, |node| {
            node.source_path = source_path;
        })?;
        if frames.is_empty() {
            return Ok(());
        }
        let distinct = distinct_frames(&frames);
        let variants = frames.len() > 1;
        if variants {
            let spec = TimelineSpec {
                sequence: frame_sequence(&frames, &distinct),
                fps: self.document.header.frame_rate.as_f64(),
                instance_key: visit.instance_path.to_string(),
            };
            self.node_mut(holder).timeline = Some(spec);
        }
        self.definitions.insert(
            character.to_string(),
            PlanDefinition::Sprite {
                labels,
                frames: readable,
                representation: None,
                sample_fps: None,
                sample_sequence: None,
            },
        );
        stack.push(character);
        for (index, frame) in distinct.iter().enumerate() {
            let frame = &frames[*frame];
            let (parent, path) = if variants {
                let label = format!("frame_{index}");
                let node = self.add_node(holder, &label, Matrix::IDENTITY, |node| {
                    node.frame_variant = Some(index);
                    node.visible = index == 0;
                })?;
                (node, format!("{}/f{index}", visit.source_path))
            } else {
                (holder, visit.source_path.to_string())
            };
            for instance in frame {
                self.visit_child(
                    character,
                    instance,
                    visit,
                    parent,
                    &path,
                    visit.allow_guide,
                    stack,
                )?;
            }
        }
        stack.pop();
        Ok(())
    }

    /// Visits one placement of a decomposed sprite's frame.
    #[allow(clippy::too_many_arguments)]
    fn visit_child(
        &mut self,
        character: CharacterId,
        instance: &Instance,
        visit: &Visit<'_>,
        parent: usize,
        path: &str,
        allow_guide: bool,
        stack: &mut Vec<CharacterId>,
    ) -> Result<(), MapError> {
        let child_path = format!("{path}/{}", instance.depth);
        if self.composer.is_text_only(instance.character)? {
            self.omitted_text += 1;
            return Ok(());
        }
        let child_world = visit.world.multiply(instance.matrix);
        let child_allow = allow_guide && instance.clip_depth.is_none();
        // A placement whose whole subtree is nothing but bounds guides draws
        // nothing, and one that is an empty movie clip draws nothing either:
        // the reference drops both from the frame they were placed in.
        let mut ancestry = Vec::new();
        let projected =
            self.projected(instance.character, child_world, child_allow, &mut ancestry)?;
        let vanished = match &projected {
            Projected::Vanishes => true,
            Projected::Sprite(frames) => frames.iter().all(Vec::is_empty),
            Projected::Shape { .. } | Projected::Opaque => false,
        };
        if vanished {
            return Ok(());
        }
        if instance.clip_depth.is_some() {
            return Err(MapError::Unsupported(format!(
                "an unconsumed clip depth range at {child_path} (character {character})"
            )));
        }
        let color = effects::compose(
            visit.color.as_ref(),
            (!effects::is_neutral(&instance.color)).then_some(&instance.color),
        );
        let instance_path = format!(
            "{}/{}:{}",
            visit.instance_path, instance.depth, instance.instance
        );
        let mut child = Visit {
            parent,
            local: instance.matrix,
            world: child_world,
            color,
            source_path: &child_path,
            entity: visit.entity,
            instance_path: &instance_path,
            filters: &instance.filters,
            allow_guide: child_allow,
        };
        if visit.source_path == "root" {
            let layer = Layer::of(instance.name.as_deref());
            if instance.name.is_none() {
                self.warnings.push(format!(
                    "unnamed root artwork {child_path} retained in background source order; \
                     configure layer if needed"
                ));
            }
            if layer == Layer::World {
                let anchor = [child_world.tx, child_world.ty];
                let entity = instance.name.clone().unwrap_or_else(|| child_path.clone());
                let anchor_entity = entity.clone();
                let anchor_path = child_path.clone();
                let anchor_node = self.add_node(
                    self.layers["world"],
                    &entity,
                    Matrix::translation(anchor[0], anchor[1]),
                    |node| {
                        node.entity_anchor = Some(anchor_entity);
                        node.source_path = anchor_path;
                    },
                )?;
                child.parent = anchor_node;
                child.local = Matrix {
                    tx: child_world.tx - anchor[0],
                    ty: child_world.ty - anchor[1],
                    ..child_world
                };
                child.entity = instance.name.as_deref().unwrap_or(child_path.as_str());
            } else {
                child.parent = self.layers[layer.name()];
                child.local = child_world;
            }
        }
        self.visit(instance.character, &child, stack)
    }

    /// Bakes one sprite's effect states and emits one variant per state.
    fn bake_effect_states(
        &mut self,
        character: CharacterId,
        frames: &[Vec<Instance>],
        visit: &Visit<'_>,
    ) -> Result<(), MapError> {
        let labels = self.labels(character);
        let readable = self.readable_frames(frames)?;
        let rate = self.document.header.frame_rate;
        let sample_count = self.effect_period(character)?;
        let mut sampled: Vec<Vec<Drawing>> = Vec::new();
        let mut sequence: Vec<usize> = Vec::new();
        let mut states: BTreeMap<String, usize> = BTreeMap::new();
        for tick in 0..sample_count {
            let elapsed = Time::from_frames(tick, rate)?;
            let entries = self.composer.flatten_pose(character, elapsed)?;
            // A filter around the subtree bakes the whole pose into one group
            // named after the placement it was reached through; otherwise each
            // drawing keeps the path its own road names.
            let drawings: Vec<Drawing> = if !visit.filters.is_empty() && !entries.is_empty() {
                let symbol = self.composer.bake_visual_group(&entries, visit.filters)?;
                vec![Drawing {
                    symbol,
                    matrix: Matrix::IDENTITY,
                    color: None,
                    label: visit.source_path.to_string(),
                }]
            } else {
                entries.iter().map(Drawing::of).collect()
            };
            let state = visual_state(&drawings);
            let index = match states.get(&state) {
                Some(index) => *index,
                None => {
                    let index = sampled.len();
                    states.insert(state, index);
                    sampled.push(drawings);
                    index
                }
            };
            sequence.push(index);
        }
        self.register_flat_assets()?;
        let source_path = visit.source_path.to_string();
        let holder = self.add_node(visit.parent, visit.source_path, visit.local, |node| {
            node.source_path = source_path;
        })?;
        if sample_count > 1 {
            let spec = TimelineSpec {
                sequence: sequence.clone(),
                fps: rate.as_f64(),
                instance_key: visit.instance_path.to_string(),
            };
            self.node_mut(holder).timeline = Some(spec);
        }
        self.definitions.insert(
            character.to_string(),
            PlanDefinition::Sprite {
                labels,
                frames: readable,
                representation: Some(String::from("baked_effect_states")),
                sample_fps: Some(rate.as_f64()),
                sample_sequence: Some(sequence),
            },
        );
        for (state, entries) in sampled.iter().enumerate() {
            let label = format!("state_{state}");
            let frame_node = self.add_node(holder, &label, Matrix::IDENTITY, |node| {
                node.frame_variant = Some(state);
                node.visible = state == 0;
            })?;
            for drawing in entries {
                let Some(asset) = self.flat_assets.get(&drawing.symbol).copied().flatten() else {
                    // A symbol that draws nothing contributes no node.
                    continue;
                };
                let bounds = self.assets[asset].bounds;
                self.extend(visit.world.multiply(drawing.matrix).transform_rect(bounds));
                let color = effects::compose(visit.color.as_ref(), drawing.color.as_ref());
                let label = drawing.label.clone();
                let source_path = drawing.label.clone();
                let entity = visit.entity.to_string();
                let matrix = drawing.matrix;
                self.add_node(frame_node, &label, matrix, |node| {
                    node.asset = Some(asset);
                    node.color = color;
                    node.entity = entity;
                    node.source_path = source_path;
                })?;
            }
        }
        Ok(())
    }

    /// Returns how many source frames one effect group's cycle spans.
    ///
    /// The source authors one rate for the whole document, so a nested clip's
    /// cycle is exactly its authored frame count in source frames, and the
    /// combined cycle of a subtree is the least common multiple of those
    /// counts. The reference derives the same number from a float quotient
    /// reduced by `limit_denominator`, which only equals the quotient when it is
    /// already whole.
    fn effect_period(&mut self, character: CharacterId) -> Result<u64, MapError> {
        let mut periods: Vec<u64> = Vec::new();
        let mut seen: BTreeSet<CharacterId> = BTreeSet::new();
        let mut pending = vec![character];
        while let Some(current) = pending.pop() {
            if !seen.insert(current) {
                continue;
            }
            if !matches!(
                self.document.definition(current),
                Some(Definition::Sprite(_))
            ) {
                continue;
            }
            let frames = self.composer.frames(current)?;
            if frames.len() > 1 {
                periods.push(frames.len() as u64);
            }
            for instance in frames.iter().flatten() {
                pending.push(instance.character);
            }
        }
        let mut period: u64 = 1;
        for count in periods {
            period = least_common_multiple(period, count).ok_or_else(|| {
                MapError::Unsupported(format!(
                    "effect group {character} has a combined cycle outside the range of exact \
                     arithmetic"
                ))
            })?;
        }
        if period > MAX_EFFECT_CYCLE {
            return Err(MapError::Unsupported(format!(
                "effect group {character} has a {period}-frame combined cycle; refusing excessive \
                 baked output"
            )));
        }
        Ok(period)
    }

    /// Whether a sprite has a placement the node tree cannot play.
    ///
    /// A clip-depth mask and a non-normal blend mode are properties of a
    /// placement, not of the artwork under it, so the sprite that carries them
    /// is the one that has to be baked. Text is skipped: it is omitted anyway.
    fn has_direct_mask_or_blend(&mut self, frames: &[Vec<Instance>]) -> Result<bool, MapError> {
        for instance in frames.iter().flatten() {
            if self.composer.is_text_only(instance.character)? {
                continue;
            }
            if instance.clip_depth.is_some()
                || !matches!(instance.blend, BlendMode::Normal | BlendMode::Layer)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns how one character is drawn once its bounds guides are omitted.
    ///
    /// The answer is the recorded reference's projection: a placement whose
    /// whole subtree is guides vanishes, and a sprite that loses such a
    /// placement loses it from every frame it appeared in. The answer depends
    /// on the accumulated matrix and on whether a clip-depth mask covers the
    /// placement, so it is remembered per character, matrix and allowance
    /// exactly as the reference remembers it.
    fn projected(
        &mut self,
        character: CharacterId,
        world: Matrix,
        allow_guide: bool,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Projected, MapError> {
        if ancestry.contains(&character) {
            return Err(MapError::Unsupported(format!(
                "recursive map definition at character {character}"
            )));
        }
        let key = (character, matrix_bits(world), allow_guide);
        if let Some(projected) = self.projections.get(&key) {
            return Ok(projected.clone());
        }
        let projected = self.project(character, world, allow_guide, ancestry)?;
        self.projections.insert(key, projected.clone());
        Ok(projected)
    }

    /// Computes one character's projection.
    fn project(
        &mut self,
        character: CharacterId,
        world: Matrix,
        allow_guide: bool,
        ancestry: &mut Vec<CharacterId>,
    ) -> Result<Projected, MapError> {
        let document = self.document;
        let definition = document.definition(character).ok_or_else(|| {
            MapError::Unsupported(format!("a reference to undefined character {character}"))
        })?;
        let shape = match definition {
            Definition::Shape(shape) => shape,
            Definition::Sprite(_) => {
                let frames = self.composer.frames(character)?;
                let mut projected = Vec::with_capacity(frames.len());
                let mut changed = false;
                ancestry.push(character);
                for frame in frames.iter() {
                    let mut kept = Vec::with_capacity(frame.len());
                    for instance in frame {
                        let child_world = world.multiply(instance.matrix);
                        let child_allow = allow_guide && instance.clip_depth.is_none();
                        match self.projected(
                            instance.character,
                            child_world,
                            child_allow,
                            ancestry,
                        )? {
                            Projected::Vanishes => changed = true,
                            _ => kept.push(instance.clone()),
                        }
                    }
                    projected.push(kept);
                }
                ancestry.pop();
                if !changed {
                    return Ok(Projected::Sprite(Rc::clone(&frames)));
                }
                if projected.iter().all(Vec::is_empty) {
                    return Ok(Projected::Vanishes);
                }
                return Ok(Projected::Sprite(Rc::new(projected)));
            }
            // Text, a bitmap and a font are not vector artwork: guide omission
            // has nothing to remove from them.
            Definition::Text(_) | Definition::Bitmap(_) | Definition::Font(_) => {
                return Ok(Projected::Opaque);
            }
        };
        if self.source_clip.is_none() {
            // Without an authored clip rectangle no frame is a guide at all.
            return Ok(Projected::Shape {
                dropped: Vec::new(),
            });
        }
        let dropped = self.dropped_guides(character, shape, world, allow_guide);
        if bounds::without(shape, &dropped).is_none() {
            return Ok(Projected::Vanishes);
        }
        Ok(Projected::Shape { dropped })
    }

    /// Returns the drawing paths one placement drops as a bounds guide.
    fn dropped_guides(
        &mut self,
        character: CharacterId,
        shape: &Shape,
        world: Matrix,
        allowed: bool,
    ) -> Vec<usize> {
        let Some(clip) = self.source_clip else {
            return Vec::new();
        };
        let frames = self
            .guide_frames
            .entry(character)
            .or_insert_with(|| bounds::Frames::of(shape));
        let dropped = frames.dropped(world, clip, allowed);
        if !dropped.is_empty() {
            self.omitted_guides += 1;
        }
        dropped
    }

    /// Returns the asset of one shape, with `dropped` guide paths omitted.
    fn shape_asset(
        &mut self,
        character: CharacterId,
        dropped: &[usize],
    ) -> Result<Option<usize>, MapError> {
        let key = (character, dropped.to_vec());
        if let Some(asset) = self.shape_assets.get(&key) {
            return Ok(*asset);
        }
        let document = self.document;
        let Some(Definition::Shape(shape)) = document.definition(character) else {
            return Err(MapError::Unsupported(format!(
                "a shape asset from a character that is not a shape (character {character})"
            )));
        };
        let shape = if dropped.is_empty() {
            shape.clone()
        } else {
            match bounds::without(shape, dropped) {
                Some(reduced) => reduced,
                None => {
                    self.shape_assets.insert(key, None);
                    return Ok(None);
                }
            }
        };
        let rendered = shape.to_svg(SvgOptions::default())?;
        // The geometry is retained beside the markup it was rendered to: the
        // paths stay in the markup's own user space, so a pass reads them
        // instead of parsing the document back.
        let view = shape.bounds;
        let asset = if rendered.body.is_empty() {
            None
        } else {
            let svg = shape_document(&rendered.body, view, RASTER_SCALE);
            let geometry = AssetGeometry {
                view,
                defs: rendered.defs,
                elements: rendered.elements,
                paths: shape.paths,
            };
            Some(self.asset(
                svg,
                view,
                RASTER_SCALE,
                MapAssetFormat::Svg,
                None,
                Some(geometry),
            ))
        };
        self.shape_assets.insert(key, asset);
        Ok(asset)
    }

    /// Registers the assets of every flat symbol that has none yet.
    fn register_flat_assets(&mut self) -> Result<(), MapError> {
        let pending: Vec<usize> = self
            .composer
            .symbols()
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.flat_assets.contains_key(index))
            .map(|(index, _)| index)
            .collect();
        for index in pending {
            let Some(symbol) = self.composer.symbol(index).cloned() else {
                continue;
            };
            let (kind, character) = (symbol.kind, symbol.character);
            if let Some(character) = character
                && matches!(
                    self.document.definition(character),
                    Some(Definition::Shape(_))
                )
            {
                // A static shape is delivered as its own SVG document, not as
                // the atlas body the composer built for it.
                let asset = self.shape_asset(character, &[])?;
                self.flat_assets.insert(index, asset);
                continue;
            }
            let (body, bounds) = (symbol.body, symbol.bounds);
            let scale = if kind.is_bake() {
                BAKED_RASTER_SCALE
            } else {
                RASTER_SCALE
            };
            let format = if kind.is_bake() {
                MapAssetFormat::Png
            } else {
                MapAssetFormat::Svg
            };
            let effect_kind = kind.is_bake().then(|| kind.name().to_string());
            let svg = symbol_document(&body, bounds, scale);
            // A baked body carries the clip paths, filters and blend groups the
            // engine's importer does not implement, so it stays opaque: there is
            // no shape geometry to retain beside it.
            let asset = self.asset(svg, bounds, scale, format, effect_kind, None);
            self.flat_assets.insert(index, Some(asset));
        }
        Ok(())
    }

    /// Registers one asset by the digest of its own markup.
    ///
    /// `geometry` is the shape geometry the markup was rendered from, when the
    /// caller held any; the asset keeps it so a later pass reads the paths
    /// instead of parsing the markup back.
    fn asset(
        &mut self,
        svg: String,
        bounds: Rect,
        raster_scale: f64,
        format: MapAssetFormat,
        effect_kind: Option<String>,
        geometry: Option<AssetGeometry>,
    ) -> usize {
        let key = digest(&svg);
        if let Some(index) = self.assets_by_key.get(&key) {
            return *index;
        }
        let index = self.assets.len();
        self.assets_by_key.insert(key.clone(), index);
        self.assets.push(MapAsset {
            shared: false,
            key,
            svg,
            geometry,
            raster: None,
            bounds,
            raster_scale,
            format,
            effect_kind,
            coverage_color: None,
            compression: None,
        });
        index
    }

    /// Adds one scene node and returns its index.
    fn add_node(
        &mut self,
        parent: usize,
        label: &str,
        matrix: Matrix,
        setup: impl FnOnce(&mut PlanNode),
    ) -> Result<usize, MapError> {
        if self.nodes.len() >= MAX_SCENE_NODES {
            return Err(self.too_many_nodes());
        }
        let index = self.nodes.len();
        let mut node = PlanNode {
            id: format!("n{index}"),
            parent: Some(parent),
            label: label.to_string(),
            matrix,
            source_path: String::new(),
            z: None,
            y_sort: false,
            visible: true,
            asset: None,
            parts: Vec::new(),
            entity: String::new(),
            color: None,
            entity_anchor: None,
            frame_variant: None,
            timeline: None,
            color_filter: None,
            filter_color: None,
            filter_entity: None,
        };
        setup(&mut node);
        self.nodes.push(node);
        Ok(index)
    }

    /// Returns one node for rewriting, which the caller has just added.
    fn node_mut(&mut self, index: usize) -> &mut PlanNode {
        &mut self.nodes[index]
    }

    /// Grows the drawn extent by one transformed box.
    fn extend(&mut self, bounds: Rect) {
        self.extent = Some(match self.extent {
            Some(current) => current.union(bounds),
            None => bounds,
        });
    }

    /// The failure of a scene larger than the plan will produce.
    fn too_many_nodes(&self) -> MapError {
        MapError::Unsupported(format!(
            "a map scene of more than {MAX_SCENE_NODES} nodes; split the export"
        ))
    }

    /// Returns one timeline's frame labels.
    fn labels(&self, character: CharacterId) -> BTreeMap<String, usize> {
        self.document
            .timeline(character)
            .map(|timeline| {
                timeline
                    .labels
                    .iter()
                    .map(|(label, frame)| (label.clone(), frame.get() as usize))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Renders one timeline's authored frames for the readable report.
    fn readable_frames(
        &mut self,
        frames: &[Vec<Instance>],
    ) -> Result<Vec<Vec<DefinitionPlacement>>, MapError> {
        let mut rendered = Vec::with_capacity(frames.len());
        for frame in frames {
            let mut placements = Vec::new();
            for instance in frame {
                if self.composer.is_text_only(instance.character)? {
                    continue;
                }
                placements.push(readable_placement(instance));
            }
            rendered.push(placements);
        }
        Ok(rendered)
    }

    /// What the conversion measured.
    fn diagnostics(
        &self,
        extent: Rect,
        clip_rect: Rect,
        clip_rect_source: &str,
        root: CharacterId,
    ) -> MapDiagnostics {
        let svg_count = self
            .assets
            .iter()
            .filter(|asset| asset.format == MapAssetFormat::Svg)
            .count();
        let png_count = self
            .assets
            .iter()
            .filter(|asset| asset.format.is_raster())
            .count();
        let svg_bytes = self
            .assets
            .iter()
            .filter(|asset| asset.format == MapAssetFormat::Svg)
            .map(|asset| asset.svg.len() as u64)
            .sum();
        let texture_bytes = self
            .assets
            .iter()
            .map(|asset| {
                let width = (f64::from(asset.bounds.width()) * asset.raster_scale).ceil();
                let height = (f64::from(asset.bounds.height()) * asset.raster_scale).ceil();
                (width.max(0.0) * height.max(0.0) * 4.0) as u64
            })
            .sum();
        let deduplicated = self
            .definitions
            .values()
            .filter_map(|definition| match definition {
                PlanDefinition::Sprite {
                    sample_sequence, ..
                } => sample_sequence.as_ref(),
                PlanDefinition::Shape { .. } => None,
            })
            .map(|sequence| {
                let unique: BTreeSet<usize> = sequence.iter().copied().collect();
                sequence.len().saturating_sub(unique.len()) as u32
            })
            .sum();
        let _ = extent;
        MapDiagnostics {
            warnings: self.warnings.clone(),
            actionscript_executed: false,
            omitted_bounds_guide_count: self.omitted_guides,
            omitted_text_placement_count: self.omitted_text,
            default_frame: 0,
            unique_asset_count: self.assets.len() as u32,
            unique_svg_count: svg_count as u32,
            unique_png_count: png_count as u32,
            baked_effect_groups: png_count as u32,
            deduplicated_state_count: deduplicated,
            scene_sprite_count: self
                .nodes
                .iter()
                .filter(|node| node.asset.is_some())
                .count() as u32,
            scene_node_count: self.nodes.len() as u32,
            svg_bytes,
            png_bytes: 0,
            estimated_texture_bytes_rgba8: texture_bytes,
            rasterizer: None,
            clip_rect: rect_values(clip_rect),
            clip_rect_source: clip_rect_source.to_string(),
            export: self.resource.to_string(),
            character_id: root.get(),
            fps: self.document.header.frame_rate.as_f64(),
            catalog_keys: self.keys.to_vec(),
            optimization: None,
        }
    }
}

/// The layer root node of one map scene.
fn layer_node(layer: &str, z: i32) -> PlanNode {
    PlanNode {
        id: layer.to_string(),
        parent: None,
        label: layer.to_string(),
        matrix: Matrix::IDENTITY,
        source_path: String::new(),
        z: Some(z),
        y_sort: layer == "world",
        visible: true,
        asset: None,
        parts: Vec::new(),
        entity: String::new(),
        color: None,
        entity_anchor: None,
        frame_variant: None,
        timeline: None,
        color_filter: None,
        filter_color: None,
        filter_entity: None,
    }
}

/// Whether a filter list is a chain of color matrices the runtime can play.
///
/// A matrix with a positive alpha offset can draw outside the artwork it
/// covers, which the expanded filter rectangle of a bake accounts for and a
/// compositing boundary cannot.
fn color_chain(filters: &[Filter]) -> bool {
    !filters.is_empty()
        && filters.iter().all(|filter| {
            matches!(filter, Filter::ColorMatrix(matrix) if matrix.coefficients[19] <= 0.0)
        })
}

/// Returns one filter's color matrix, for a chain that is all color matrices.
fn color_matrix(filter: &Filter) -> Option<[f32; 20]> {
    match filter {
        Filter::ColorMatrix(matrix) => Some(matrix.coefficients),
        _ => None,
    }
}

/// Returns the distinct authored frames of one timeline, in authored order.
///
/// Distinctness is frame identity, not visual equality: a replacement starts a
/// fresh instance even when it names the character already there, and the plan
/// keeps the two frames apart for the same reason the source does.
fn distinct_frames(frames: &[Vec<Instance>]) -> Vec<usize> {
    let mut unique: Vec<usize> = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        if !unique.iter().any(|kept| frames[*kept] == *frame) {
            unique.push(index);
        }
    }
    unique
}

/// Returns the authored frame index of every distinct frame, per tick.
fn frame_sequence(frames: &[Vec<Instance>], distinct: &[usize]) -> Vec<usize> {
    frames
        .iter()
        .map(|frame| {
            distinct
                .iter()
                .position(|index| frames[*index] == *frame)
                .unwrap_or(0)
        })
        .collect()
}

/// Returns a canonical description of one flattened pose's visual state.
///
/// The state is what a runtime tick draws: the symbols, their transforms and
/// their colors. The source path of a drawing is deliberately left out, so two
/// equal poses at different positions collapse into one state.
fn visual_state(entries: &[Drawing]) -> String {
    entries
        .iter()
        .map(|entry| {
            format!(
                "{}|{}|{}",
                entry.symbol,
                wire::matrix_json(entry.matrix),
                color_json(entry.color.as_ref())
            )
        })
        .collect::<Vec<String>>()
        .join(";")
}

/// Renders one placement for the readable report.
fn readable_placement(instance: &Instance) -> DefinitionPlacement {
    DefinitionPlacement {
        depth: instance.depth.get(),
        character_id: instance.character.get(),
        matrix: instance.matrix,
        color: (!effects::is_neutral(&instance.color)).then_some(instance.color),
        clip_depth: instance.clip_depth.map(Depth::get),
        blend_mode: instance.blend.code(),
        instance: instance.instance,
        filters: instance.filters.iter().cloned().map(filter_json).collect(),
        name: instance.name.clone(),
    }
}

/// Writes the `<svg>` header of a shape's own document.
///
/// The view box keeps the shape's own origin, so the delivered texture draws the
/// artwork where the source placed it inside its own bounding box, and the
/// declared size is the drawn extent at `scale`. The extent is clamped to
/// [`MINIMUM_VIEW`] here, where the header is written, so a reader that rebuilds
/// the header from the retained geometry writes exactly these bytes.
pub(crate) fn shape_header(view: Rect, scale: f64) -> String {
    let [x, y, width, height] = declared_view(view);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" \
         viewBox=\"{} {} {} {}\">",
        number((f64::from(width) * scale) as f32),
        number((f64::from(height) * scale) as f32),
        number(x),
        number(y),
        number(width),
        number(height),
    )
}

/// Returns the view box a shape's own document declares: its origin and its
/// extent, with a non-degenerate extent.
pub(crate) fn declared_view(view: Rect) -> [f32; 4] {
    [
        view.x_min,
        view.y_min,
        view.width().max(MINIMUM_VIEW),
        view.height().max(MINIMUM_VIEW),
    ]
}

/// Wraps a shape's body in the standalone SVG document an asset holds.
fn shape_document(body: &str, bounds: Rect, scale: f64) -> String {
    format!("{}{body}</svg>\n", shape_header(bounds, scale))
}

/// Wraps a baked body in the standalone SVG document an asset holds.
///
/// A baked body is already translated to its own origin, so its view box starts
/// there and the delivery can rasterise it directly.
fn symbol_document(body: &str, bounds: Rect, scale: f64) -> String {
    let [_, _, width, height] = declared_view(bounds);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" \
         viewBox=\"0 0 {} {}\">{body}</svg>\n",
        number((f64::from(width) * scale) as f32),
        number((f64::from(height) * scale) as f32),
        number(width),
        number(height),
    )
}

/// A one-unit transparent rectangle, the bounds of a map that draws nothing.
fn unit_rect() -> Rect {
    Rect::new(0.0, 0.0, 1.0, 1.0)
}

/// Returns the greatest common divisor of two values.
fn greatest_common_divisor(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        let remainder = left % right;
        left = right;
        right = remainder;
    }
    left.max(1)
}

/// Returns the smallest common multiple of two frame counts.
fn least_common_multiple(left: u64, right: u64) -> Option<u64> {
    let divisor = greatest_common_divisor(left, right);
    (left / divisor).checked_mul(right)
}

/// Returns the short content digest an asset key is built from.
///
/// The size passes rewrite an asset's markup, or store pixels in its place, and
/// rebuild its key with this function, so an optimized asset is addressed
/// exactly like a compiled one. A consumer that has to check an asset's identity
/// — a test pinning a key, a record checking a delivered file — computes it the
/// same way.
pub fn digest(svg: &str) -> String {
    digest_bytes(svg.as_bytes())
}

/// Returns the short content digest of the bytes one asset delivers.
///
/// A key addresses what the delivery publishes, so markup assets are addressed
/// by their markup and stored rasters by their stored pixels.
pub(crate) fn digest_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let bytes = hasher.finalize();
    let mut key = String::with_capacity(20);
    for byte in bytes.iter().take(10) {
        key.push_str(&format!("{byte:02x}"));
    }
    key
}

/// Renders a rectangle as the delivered `[min_x, min_y, width, height]` form.
fn rect_values(rect: Rect) -> [f64; 4] {
    [
        wire::round6(rect.x_min),
        wire::round6(rect.y_min),
        wire::round6(rect.width()),
        wire::round6(rect.height()),
    ]
}

/// The readable form of one plan.
struct Manifest<'a> {
    /// The plan being rendered.
    plan: &'a MapPlan,
    /// Delivered directory the assets were written to.
    asset_dir: &'a str,
}

impl<'a> Manifest<'a> {
    /// Prepares one readable manifest.
    fn of(plan: &'a MapPlan, asset_dir: &'a str) -> Self {
        Self { plan, asset_dir }
    }

    /// Renders the manifest.
    fn render(self) -> Value {
        let nodes: Vec<Value> = self.plan.nodes.iter().map(|node| self.node(node)).collect();
        let mut assets = serde_json::Map::new();
        for asset in &self.plan.assets {
            assets.insert(asset.key.clone(), self.asset(asset));
        }
        let mut definitions = serde_json::Map::new();
        for (character, definition) in &self.plan.definitions {
            definitions.insert(character.clone(), definition_json(definition));
        }
        let mut manifest = serde_json::Map::new();
        manifest.insert(String::from("version"), json!(2));
        manifest.insert(String::from("source"), self.source());
        manifest.insert(String::from("bounds"), wire::rect_json(self.plan.bounds));
        manifest.insert(
            String::from("clip_rect"),
            wire::rect_json(self.plan.clip_rect),
        );
        manifest.insert(
            String::from("clip_rect_source"),
            Value::String(self.plan.clip_rect_source.clone()),
        );
        manifest.insert(String::from("nodes"), Value::Array(nodes));
        manifest.insert(String::from("assets"), Value::Object(assets));
        manifest.insert(String::from("definitions"), Value::Object(definitions));
        manifest.insert(String::from("diagnostics"), self.diagnostics());
        Value::Object(manifest)
    }

    /// Renders the source facts.
    fn source(&self) -> Value {
        let source = &self.plan.source;
        json!({
            "character_id": source.character_id,
            "export": source.export,
            "file": source.file,
            "fps": wire::number(wire::round_decimal(source.fps)),
            "sha256": source.sha256,
            "stage": source.stage.to_vec(),
        })
    }

    /// Renders one scene node.
    fn node(&self, node: &PlanNode) -> Value {
        let mut fields = serde_json::Map::new();
        fields.insert(String::from("id"), Value::String(node.id.clone()));
        fields.insert(
            String::from("parent"),
            match node.parent {
                Some(parent) => Value::String(self.plan.nodes[parent].id.clone()),
                None => Value::Null,
            },
        );
        fields.insert(String::from("label"), Value::String(node.label.clone()));
        fields.insert(String::from("matrix"), wire::matrix_json(node.matrix));
        if let Some(z) = node.z {
            fields.insert(String::from("z"), json!(z));
            fields.insert(String::from("y_sort"), json!(node.y_sort));
        }
        if !node.visible || node.frame_variant.is_some() {
            fields.insert(String::from("visible"), json!(node.visible));
        }
        if let Some(asset) = node.asset {
            fields.insert(
                String::from("asset"),
                Value::String(self.plan.assets[asset].key.clone()),
            );
            fields.insert(String::from("color"), color_json(node.color.as_ref()));
            fields.insert(String::from("entity"), Value::String(node.entity.clone()));
        }
        if !node.parts.is_empty() {
            // A node a size pass split draws no single asset; what it draws is
            // its ordered parts, and the readable manifest says so instead of
            // claiming the node draws nothing.
            fields.insert(String::from("color"), color_json(node.color.as_ref()));
            fields.insert(String::from("entity"), Value::String(node.entity.clone()));
            fields.insert(
                String::from("parts"),
                Value::Array(node.parts.iter().map(|part| self.part(part)).collect()),
            );
        }
        if !node.source_path.is_empty() {
            fields.insert(
                String::from("source_path"),
                Value::String(node.source_path.clone()),
            );
        }
        if let Some(anchor) = &node.entity_anchor {
            fields.insert(String::from("entity_anchor"), Value::String(anchor.clone()));
        }
        if let Some(variant) = node.frame_variant {
            fields.insert(String::from("frame_variant"), json!(variant));
        }
        if let Some(timeline) = &node.timeline {
            fields.insert(
                String::from("timeline"),
                json!({
                    "fps": wire::number(wire::round_decimal(timeline.fps)),
                    "instance_key": timeline.instance_key,
                    "sequence": timeline.sequence,
                }),
            );
        }
        if let Some(filter) = node.color_filter {
            fields.insert(
                String::from("color_filter"),
                Value::Array(
                    filter
                        .iter()
                        .map(|coefficient| wire::number(wire::round6(*coefficient)))
                        .collect(),
                ),
            );
            fields.insert(
                String::from("filter_color"),
                color_json(node.filter_color.as_ref()),
            );
        }
        if let Some(entity) = &node.filter_entity {
            fields.insert(String::from("filter_entity"), Value::String(entity.clone()));
        }
        Value::Object(fields)
    }

    /// Renders one drawing part of a node.
    fn part(&self, part: &PlanPart) -> Value {
        match part {
            PlanPart::Polygon { points, color } => json!({
                "kind": "polygon",
                "points": points.len(),
                "color": color
                    .iter()
                    .map(|channel| wire::number(wire::round6(*channel as f32)))
                    .collect::<Vec<Value>>(),
            }),
            PlanPart::Asset { asset } => json!({
                "kind": "asset",
                "asset": self.plan.assets.get(*asset).map(|asset| asset.key.clone()),
            }),
            PlanPart::Solid { regions } => json!({
                "kind": "solid",
                "regions": regions.len(),
                "colors": regions
                    .iter()
                    .map(|region| {
                        Value::Array(
                            region
                                .color
                                .iter()
                                .map(|channel| wire::number(wire::round6(*channel as f32)))
                                .collect(),
                        )
                    })
                    .collect::<Vec<Value>>(),
            }),
            PlanPart::Tile { asset, region } => json!({
                "asset": self.plan.assets.get(*asset).map(|asset| asset.key.clone()),
                "kind": "tile",
                "region": region,
            }),
        }
    }

    /// Renders one asset.
    fn asset(&self, asset: &MapAsset) -> Value {
        let mut fields = serde_json::Map::new();
        fields.insert(String::from("bounds"), wire::rect_json(asset.bounds));
        fields.insert(
            String::from("format"),
            Value::String(asset.format.extension().to_string()),
        );
        fields.insert(
            String::from("raster_scale"),
            wire::number(asset.raster_scale),
        );
        fields.insert(
            String::from("path"),
            Value::String(format!(
                "{}/{}.{}",
                self.asset_dir,
                asset.key,
                asset.format.extension()
            )),
        );
        if let Some(kind) = &asset.effect_kind {
            fields.insert(String::from("effect_kind"), Value::String(kind.clone()));
        }
        // The markup is what the artwork was drawn from; an asset a size pass
        // stored as pixels says how many of them it delivers, so a reader can
        // tell the two apart without opening the file.
        if let Some(raster) = &asset.raster {
            fields.insert(
                String::from("raster_bytes"),
                Value::Number(raster.len().into()),
            );
        }
        // A coverage plane is drawn in one color rather than carrying one, so the
        // readable manifest states it: a reader of the asset table can then tell
        // what the delivered plane is drawn with.
        if let Some(color) = asset.coverage_color {
            fields.insert(
                String::from("coverage_color"),
                Value::Array(
                    color
                        .iter()
                        .map(|channel| wire::number(wire::round6(*channel as f32)))
                        .collect(),
                ),
            );
        }
        fields.insert(String::from("svg"), Value::String(asset.svg.clone()));
        Value::Object(fields)
    }

    /// Renders the diagnostics.
    ///
    /// The field names are the wire type's own, so a reader can compare the
    /// readable manifest with the catalog entry of the same build.
    fn diagnostics(&self) -> Value {
        let diagnostics = &self.plan.diagnostics;
        json!({
            "actionscript_executed": diagnostics.actionscript_executed,
            "baked_effect_groups": diagnostics.baked_effect_groups,
            "catalog_keys": diagnostics.catalog_keys,
            "character_id": diagnostics.character_id,
            "clip_rect": diagnostics.clip_rect.to_vec(),
            "clip_rect_source": diagnostics.clip_rect_source,
            "deduplicated_state_count": diagnostics.deduplicated_state_count,
            "default_frame": diagnostics.default_frame,
            "estimated_texture_bytes_rgba8": diagnostics.estimated_texture_bytes_rgba8,
            "export": diagnostics.export,
            "fps": wire::number(wire::round_decimal(diagnostics.fps)),
            "omitted_bounds_guide_count": diagnostics.omitted_bounds_guide_count,
            "omitted_text_placement_count": diagnostics.omitted_text_placement_count,
            // The size passes' rows are part of what a reader has to be able to
            // audit: which pass ran, what it changed and what the engine
            // measured before and after it.
            "optimization": &diagnostics.optimization,
            "png_bytes": diagnostics.png_bytes,
            "rasterizer": diagnostics.rasterizer,
            "scene_node_count": diagnostics.scene_node_count,
            "scene_sprite_count": diagnostics.scene_sprite_count,
            "svg_bytes": diagnostics.svg_bytes,
            "unique_asset_count": diagnostics.unique_asset_count,
            "unique_png_count": diagnostics.unique_png_count,
            "unique_svg_count": diagnostics.unique_svg_count,
            "warnings": diagnostics.warnings,
        })
    }
}

/// Renders one readable definition.
fn definition_json(definition: &PlanDefinition) -> Value {
    match definition {
        PlanDefinition::Shape { asset } => json!({
            "asset": asset,
            "kind": "shape",
        }),
        PlanDefinition::Sprite {
            labels,
            frames,
            representation,
            sample_fps,
            sample_sequence,
        } => {
            let mut fields = serde_json::Map::new();
            fields.insert(String::from("kind"), json!("sprite"));
            fields.insert(String::from("labels"), json!(labels));
            fields.insert(
                String::from("frames"),
                Value::Array(
                    frames
                        .iter()
                        .map(|frame| {
                            Value::Array(frame.iter().map(placement_json).collect::<Vec<Value>>())
                        })
                        .collect(),
                ),
            );
            if let Some(representation) = representation {
                fields.insert(String::from("representation"), json!(representation));
            }
            if let Some(fps) = sample_fps {
                fields.insert(
                    String::from("sample_fps"),
                    wire::number(wire::round_decimal(*fps)),
                );
            }
            if let Some(sequence) = sample_sequence {
                fields.insert(String::from("sample_sequence"), json!(sequence));
            }
            Value::Object(fields)
        }
    }
}

/// Renders one placement of a readable frame.
fn placement_json(placement: &DefinitionPlacement) -> Value {
    json!({
        "blend_mode": placement.blend_mode,
        "character_id": placement.character_id,
        "clip_depth": placement.clip_depth.unwrap_or(0),
        "color_transform": color_json(placement.color.as_ref()),
        "depth": placement.depth,
        "filters": placement.filters,
        "instance_id": placement.instance,
        "matrix": {
            "a": wire::number(wire::round6(placement.matrix.a)),
            "b": wire::number(wire::round6(placement.matrix.b)),
            "c": wire::number(wire::round6(placement.matrix.c)),
            "d": wire::number(wire::round6(placement.matrix.d)),
            "tx": wire::number(wire::round6(placement.matrix.tx)),
            "ty": wire::number(wire::round6(placement.matrix.ty)),
        },
        "name": placement.name,
    })
}

/// Renders one color transform in the reference's eight-number form.
///
/// The multipliers keep their sign and scale, and the additions are the
/// normalized channel offsets the engine's color groups take. A transform that
/// changes nothing is `null`, so a reader can tell "authored" from "neutral".
fn color_json(color: Option<&ColorTransform>) -> Value {
    let Some(color) = color else {
        return Value::Null;
    };
    let mut values: Vec<Value> = color
        .multiply
        .iter()
        .map(|multiply| wire::number(wire::round6(*multiply)))
        .collect();
    values.extend(
        color
            .offset
            .iter()
            .map(|offset| wire::number(wire::round_decimal(f64::from(*offset) / 255.0))),
    );
    Value::Array(values)
}

/// Renders one authored filter for the readable report.
///
/// The keys are the reference manifest's own, including the fields a given
/// filter kind leaves at its default, so a reader can diff two builds' filter
/// lists without knowing which kinds produced them.
fn filter_json(filter: Filter) -> Value {
    let mut fields = serde_json::Map::new();
    let (kind, color, blur) = match &filter {
        Filter::DropShadow(shadow) => (
            "drop_shadow",
            Some(shadow.color),
            Some((shadow.blur_x, shadow.blur_y)),
        ),
        Filter::Blur(blur) => ("blur", None, Some((blur.blur_x, blur.blur_y))),
        Filter::Glow(glow) => ("glow", Some(glow.color), Some((glow.blur_x, glow.blur_y))),
        Filter::Convolution(_) => ("convolution", None, None),
        Filter::ColorMatrix(_) => ("color_matrix", None, None),
    };
    fields.insert(String::from("kind"), json!(kind));
    let (blur_x, blur_y) = blur.unwrap_or((0.0, 0.0));
    fields.insert(String::from("blur_x"), wire::number(wire::round6(blur_x)));
    fields.insert(String::from("blur_y"), wire::number(wire::round6(blur_y)));
    fields.insert(
        String::from("color"),
        match color {
            Some(color) => json!({
                "a": color.a,
                "b": color.b,
                "g": color.g,
                "r": color.r,
            }),
            None => Value::Null,
        },
    );
    let mut strength = 1.0_f32;
    let mut inner = false;
    let mut knockout = false;
    let mut passes = 1_u8;
    let mut angle = 0.0_f32;
    let mut distance = 0.0_f32;
    match &filter {
        Filter::DropShadow(shadow) => {
            strength = shadow.strength;
            inner = shadow.inner;
            knockout = shadow.knockout;
            passes = shadow.passes;
            angle = shadow.angle;
            distance = shadow.distance;
        }
        Filter::Glow(glow) => {
            strength = glow.strength;
            inner = glow.inner;
            knockout = glow.knockout;
            passes = glow.passes;
        }
        Filter::Blur(blur) => passes = blur.passes,
        Filter::Convolution(_) | Filter::ColorMatrix(_) => {}
    }
    fields.insert(
        String::from("strength"),
        wire::number(wire::round6(strength)),
    );
    fields.insert(String::from("inner"), json!(inner));
    fields.insert(String::from("knockout"), json!(knockout));
    fields.insert(String::from("passes"), json!(passes));
    fields.insert(String::from("angle"), wire::number(wire::round6(angle)));
    fields.insert(
        String::from("distance"),
        wire::number(wire::round6(distance)),
    );
    fields.insert(
        String::from("color_matrix"),
        match &filter {
            Filter::ColorMatrix(matrix) => Value::Array(
                matrix
                    .coefficients
                    .iter()
                    .map(|coefficient| wire::number(wire::round6(*coefficient)))
                    .collect(),
            ),
            _ => Value::Array(Vec::new()),
        },
    );
    let (columns, rows) = match &filter {
        Filter::Convolution(convolution) => (convolution.columns, convolution.rows),
        _ => (0, 0),
    };
    fields.insert(String::from("matrix_x"), json!(columns));
    fields.insert(String::from("matrix_y"), json!(rows));
    fields.insert(
        String::from("kernel"),
        match &filter {
            Filter::Convolution(convolution) => Value::Array(
                convolution
                    .kernel
                    .iter()
                    .map(|value| wire::number(wire::round6(*value)))
                    .collect(),
            ),
            _ => Value::Array(Vec::new()),
        },
    );
    let (divisor, bias, default_color, clamp, preserve_alpha) = match &filter {
        Filter::Convolution(convolution) => (
            convolution.divisor,
            convolution.bias,
            Some(convolution.default_color),
            convolution.clamp,
            convolution.preserve_alpha,
        ),
        _ => (1.0, 0.0, None, false, false),
    };
    fields.insert(String::from("divisor"), wire::number(wire::round6(divisor)));
    fields.insert(String::from("bias"), wire::number(wire::round6(bias)));
    fields.insert(
        String::from("default_color"),
        match default_color {
            Some(color) => json!({
                "a": color.a,
                "b": color.b,
                "g": color.g,
                "r": color.r,
            }),
            None => Value::Null,
        },
    );
    fields.insert(String::from("clamp"), json!(clamp));
    fields.insert(String::from("preserve_alpha"), json!(preserve_alpha));
    Value::Object(fields)
}
