//! One resource compiled into a resource-neutral plan.
//!
//! A plan is everything the delivery needs and nothing about where it goes:
//! the deduplicated symbol library, the packed atlas pages, the sampled action
//! timelines with their placements resolved to that library, and the readable
//! diagnostics a build records. Nothing here reads a repository path or writes a
//! file.
//!
//! [`monster`] compiles a monster's directional timelines into that shape.
//! [`map`] compiles a map display list into a scene plan instead, and is served
//! by [`bounds`], which recognizes the authored clip-bound guides, and [`flat`],
//! which bakes the placements a runtime cannot play.

pub mod map;
pub mod monster;

pub(crate) mod bounds;
pub(crate) mod flat;

use std::collections::BTreeMap;

use framewright::core::color::ColorTransform;
use framewright::core::geometry::{FrameRate, Matrix, Rect};
use framewright::core::ids::{CharacterId, FrameIndex};
use framewright::timeline::RootTransform;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atlas::{AtlasAsset, AtlasPage};

/// One distinct symbol of the resource's shared library.
#[derive(Clone, Debug)]
pub struct SymbolEntry {
    /// Stable identity the library gave the symbol.
    pub key: String,
    /// Content digest of body and bounds; equal digests share one region.
    pub digest: String,
    /// Index into [`MonsterPlan::assets`].
    pub asset: usize,
    /// Page the symbol lives on.
    pub page: usize,
    /// Region on that page, at the delivered raster scale.
    pub region: [u32; 4],
    /// The symbol's origin inside its region, rounded like the wire form.
    pub origin: [f64; 2],
}

/// One labeled direction of the resource.
#[derive(Clone, Debug)]
pub struct DirectionEntry {
    /// User-facing direction name (`down`, `left`, `up`, `right`).
    pub name: String,
    /// Matrix the direction's poses are placed under.
    pub matrix: Matrix,
    /// Actions this direction plays, with their animation index.
    pub actions: Vec<(String, usize)>,
}

/// One sampled action timeline.
#[derive(Clone, Debug)]
pub struct AnimationEntry {
    /// User-facing action name (`walk`, `die`, or the authored label).
    pub action: String,
    /// Whether the runtime loops this action.
    pub looping: bool,
    /// The rate the action's directional clip was authored at.
    pub frame_rate: FrameRate,
    /// Authored frames the action spans.
    pub source_frames: u32,
    /// Frames the action presents, which is one fewer than [`Self::source_frames`]
    /// when the span ended in Animate's generated control frame.
    pub presentable_frames: u32,
    /// Whether the authored span ended in that generated control frame.
    pub terminal_control_omitted: bool,
    /// The action's sampled ticks, in play order: one per presented tick.
    pub steps: Vec<PlanStep>,
}

/// One sampled tick: the drawings visible on it, in paint order.
#[derive(Clone, Debug)]
pub struct PlanStep {
    /// The authored frame this sample selected.
    pub frame: FrameIndex,
    /// The drawings visible on that frame.
    pub placements: Vec<PlacedDrawing>,
}

/// One drawing, resolved to the plan's own symbol library.
#[derive(Clone, Copy, Debug)]
pub struct PlacedDrawing {
    /// Index into [`MonsterPlan::symbols`].
    pub symbol: usize,
    /// Transform from the symbol's space.
    pub matrix: Matrix,
    /// Color transform, absent when it changes nothing.
    pub color: Option<ColorTransform>,
}

/// Everything one converted resource delivers.
#[derive(Clone, Debug)]
pub struct MonsterPlan {
    /// The resource id the SWF is loaded from and the archive delivered under.
    pub resource: String,
    /// Every catalog key that resolves to this resource, sorted.
    pub keys: Vec<String>,
    /// The rate poses are sampled at: the fastest clock the resource uses.
    pub fps: FrameRate,
    /// The export's own transform and the same transform without scale.
    pub root: RootTransform,
    /// Deduplicated symbol bodies waiting to be packed.
    pub assets: Vec<AtlasAsset>,
    /// The packed pages, in index order.
    pub atlas_pages: Vec<AtlasPage>,
    /// The symbol library, ordered by symbol key.
    pub symbols: Vec<SymbolEntry>,
    /// Directions in selection order.
    pub directions: Vec<DirectionEntry>,
    /// Distinct action timelines; two directions may share one.
    pub animations: Vec<AnimationEntry>,
    /// Bounds of every drawn symbol under every direction and action.
    pub content_bounds: Rect,
    /// The same bounds for the export's transform without its scale.
    pub content_bounds_without_root_scale: Rect,
    /// Catalog-facing diagnostics of this conversion.
    pub diagnostics: Diagnostics,
    /// The readable conversion report.
    pub report: ConversionReport,
}

impl MonsterPlan {
    /// Returns the animation index one action key names.
    pub fn animation_key(index: usize) -> String {
        format!("action_{index}")
    }

    /// Returns the total logical atlas area in pixels.
    pub fn atlas_logical_pixels(&self) -> u64 {
        self.atlas_pages.iter().map(AtlasPage::logical_pixels).sum()
    }

    /// Returns the total delivered atlas area in pixels.
    pub fn atlas_raster_pixels(&self) -> u64 {
        self.atlas_pages.iter().map(AtlasPage::raster_pixels).sum()
    }
}

/// What one resource contributes to the delivered catalog.
///
/// The field names are the delivered package's, and the catalog stores them
/// verbatim beside the package path. A conversion record stores them too, so a
/// reused resource can feed the catalog the diagnostics its first build measured.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostics {
    /// Export the resource was compiled from.
    pub export: String,
    /// The document's authored frame rate.
    pub fps: f64,
    /// Number of atlas pages.
    pub atlas_pages: usize,
    /// Number of distinct symbol bodies after deduplication.
    pub deduplicated_static_symbols: usize,
    /// Compressed bytes of the animation archive before the pages are folded in.
    ///
    /// Writing the archive is the delivery's job and the only stage that knows
    /// this number, so it fills the value in through
    /// [`Diagnostics::record_output`].
    pub animation_bytes: u64,
    /// Atlas pages the archive carries inside itself.
    pub embedded_atlas_pages: usize,
    /// Every catalog key that resolves to this resource.
    pub catalog_keys: Vec<String>,
}

impl Diagnostics {
    /// Records what writing the archive measured.
    pub fn record_output(&mut self, animation_bytes: u64, embedded_atlas_pages: usize) {
        self.animation_bytes = animation_bytes;
        self.embedded_atlas_pages = embedded_atlas_pages;
    }
}

/// The readable conversion report of one resource.
#[derive(Clone, Debug, Serialize)]
pub struct ConversionReport {
    /// What was read, and what was compiled out of it.
    pub source: SourceMetadata,
    /// What the drawn timelines look like.
    pub display_list: DisplayList,
    /// What the symbol library became.
    pub symbols: SymbolReport,
    /// The recorded semantic guarantees of this conversion.
    pub checks: Checks,
    /// What the conversion wrote.
    pub output: OutputReport,
    /// How many input bytes the decoder consumed.
    pub source_bytes: SourceBytes,
}

/// The source facts of one conversion.
#[derive(Clone, Debug, Serialize)]
pub struct SourceMetadata {
    /// File the resource was loaded from.
    pub file: String,
    /// Export the resource was compiled from.
    pub export: String,
    /// Character the export names.
    pub character_id: u16,
    /// SWF version of the input.
    pub swf_version: u8,
    /// Compression the input used (`none` or `zlib`).
    pub compression: String,
    /// Authored frame count of the main timeline.
    pub frame_count: u16,
    /// The document's authored frame rate.
    pub fps: f64,
    /// Stage rectangle as `[min_x, min_y, width, height]`.
    pub stage: Value,
    /// How nested timelines were timed.
    pub nested_timeline_timing: String,
    /// Nested clip rates the caller overrode, by character id.
    pub nested_sprite_frame_rates: BTreeMap<String, f64>,
}

/// The drawn timelines of one conversion.
#[derive(Clone, Debug, Serialize)]
pub struct DisplayList {
    /// Matrix the export places its selector under.
    pub root_wrapper_matrix: Value,
    /// The same matrix with its scale removed.
    pub root_wrapper_unit_scale_matrix: Value,
    /// Signed scale components of the root wrapper.
    pub root_wrapper_scale: [f64; 2],
    /// Whether the root wrapper carries a non-unit scale.
    pub root_wrapper_has_non_unit_scale: bool,
    /// Each direction, its matrix and its actions.
    pub directions: BTreeMap<String, DirectionReport>,
    /// Each sampled action, by animation key.
    pub animations: BTreeMap<String, AnimationReport>,
}

/// One direction of the readable report.
#[derive(Clone, Debug, Serialize)]
pub struct DirectionReport {
    /// Matrix the direction's poses are placed under.
    pub matrix: Value,
    /// Action name to animation key.
    pub actions: BTreeMap<String, String>,
}

/// One action of the readable report.
#[derive(Clone, Debug, Serialize)]
pub struct AnimationReport {
    /// User-facing action name.
    pub action: String,
    /// Whether the runtime loops this action.
    pub looping: bool,
    /// Authored frames the action spans.
    pub source_frames: u32,
    /// Frames the action presents, one fewer when the generated terminal
    /// control frame was omitted.
    pub presentable_frames: u32,
    /// Whether the authored span ended in that control frame.
    pub terminal_control_omitted: bool,
    /// Sampled ticks the action holds.
    pub sampled_frames: usize,
    /// The rate the action's directional clip was authored at.
    pub frame_rate: f64,
    /// How long the presented span lasts at that rate, in seconds.
    pub duration: f64,
}

impl AnimationReport {
    /// Builds the readable report entry of one action.
    pub(super) fn of(entry: &AnimationEntry) -> Self {
        let frame_rate = entry.frame_rate.as_f64();
        Self {
            action: entry.action.clone(),
            looping: entry.looping,
            source_frames: entry.source_frames,
            presentable_frames: entry.presentable_frames,
            terminal_control_omitted: entry.terminal_control_omitted,
            sampled_frames: entry.steps.len(),
            frame_rate,
            duration: if frame_rate > 0.0 {
                crate::wire::round_decimal(f64::from(entry.presentable_frames) / frame_rate)
            } else {
                0.0
            },
        }
    }
}

/// What the symbol library became.
#[derive(Clone, Debug, Serialize)]
pub struct SymbolReport {
    /// Symbols that came from a single static character.
    pub referenced_static_characters: usize,
    /// Baked mask, filter or blend groups of their own.
    pub localized_baked_groups: usize,
    /// Distinct bodies after deduplication.
    pub deduplicated_static_symbols: usize,
    /// Number of atlas pages.
    pub atlas_pages: usize,
    /// Raster scale the pages are delivered at.
    pub atlas_raster_scale: u32,
    /// Logical atlas area in pixels.
    pub atlas_logical_pixels: u64,
    /// Delivered atlas area in pixels.
    pub atlas_pixels: u64,
}

/// The recorded semantic guarantees of one conversion.
#[derive(Clone, Debug, Serialize)]
pub struct Checks {
    /// Always zero: the converter never rasterizes a whole character frame.
    pub full_character_frame_images: u32,
    /// The authored frame rate the source declared.
    pub source_frame_rate_preserved: f64,
    /// Always true: drawing changes become steps, never interpolations.
    pub drawing_changes_stepped: bool,
    /// Always true: pure keyframe poses are held at runtime.
    pub pure_keyframe_poses_stepped_at_runtime: bool,
    /// How nested timelines are timed.
    pub nested_movieclip_timing: String,
    /// What the walk loop does.
    pub walk_loop_policy: String,
    /// How the walk loop boundary is sampled.
    pub walk_loop_wrap_interpolation: String,
    /// What a death does.
    pub death_policy: String,
    /// Whether both mirrored sides share one directional clip.
    pub left_and_right_share_direction_sprite: bool,
    /// How many distinct action spans ended in Animate's generated control frame.
    ///
    /// The frame is authored timeline bookkeeping with no pose of its own, so it
    /// is omitted from what the runtime plays.
    pub terminal_walk_control_frames_omitted: u32,
}

/// What one conversion wrote.
#[derive(Clone, Debug, Serialize)]
pub struct OutputReport {
    /// Delivered archive name.
    pub animation: String,
    /// Schema version of the runtime payload.
    pub runtime_schema_version: u32,
    /// Uncompressed bytes of the runtime payload.
    ///
    /// Both sizes are measured while the archive is written, so the delivery
    /// fills them in through [`OutputReport::record_output`].
    pub animation_uncompressed_bytes: u64,
    /// Compressed bytes of the archive before the pages are folded in.
    pub animation_compressed_bytes: u64,
}

impl OutputReport {
    /// Records the sizes the delivery measured while writing the archive.
    pub fn record_output(&mut self, uncompressed_bytes: u64, compressed_bytes: u64) {
        self.animation_uncompressed_bytes = uncompressed_bytes;
        self.animation_compressed_bytes = compressed_bytes;
    }
}

/// How many bytes the decoder consumed.
///
/// The delivered package never depends on these numbers; they are recorded so a
/// reader can tell which input produced a bundle. The library's decoded document
/// does not expose the compressed and inflated split the reference recorded, so
/// only the file's own size is reported.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct SourceBytes {
    /// Size of the input file on disk.
    pub file: u64,
}

/// Names the overrides of one resource, for the report.
pub fn override_names(overrides: &BTreeMap<CharacterId, FrameRate>) -> BTreeMap<String, f64> {
    overrides
        .iter()
        .map(|(character, rate)| (character.to_string(), rate.as_f64()))
        .collect()
}

/// The recorded nested-timeline timing policy.
pub const NESTED_TIMELINE_TIMING: &str = "per_sprite_rate_with_document_fps_default";
/// The recorded nested-timeline report text.
pub const NESTED_MOVIECLIP_TIMING: &str = "Nested timelines default to document FPS; \
                                           explicit source-metadata overrides are preserved";
/// The recorded walk-loop policy.
pub const WALK_LOOP_POLICY: &str = "loop-labeled range; omit only a verified source control tick";
/// The recorded walk-loop boundary policy.
pub const WALK_LOOP_WRAP_INTERPOLATION: &str = "disabled; hold authored source poses";
/// The recorded death policy.
pub const DEATH_POLICY: &str = "play dead-labeled source range once and clamp";
