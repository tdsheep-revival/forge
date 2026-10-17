//! Authored animation: directions, actions, and the stepped poses they play.
//!
//! The recorded sources are pure keyframe timelines. `compile` evaluates them
//! offline and hands the consumer something a runtime can play without
//! interpreting MovieClips: for every authored tick of every action it produces
//! the static drawings that are visible, with the transform and color transform
//! each one is drawn under.
//!
//! What is preserved, exactly:
//!
//! - **Instance identity.** An operation that changes a property keeps the
//!   instance it addressed, so its clock keeps running; a replacement starts a
//!   fresh instance, even when it names the character that was already there.
//!   A child clip's frame is decided by how long it has been placed, at the rate
//!   it was authored with, which may differ from its parent's.
//! - **Authored poses.** Every sample selects one authored frame; no
//!   in-between pose is invented. The sampling rate covers every clock in the
//!   resource, so a fast child clip is never folded into a slow parent's tick.
//! - **Authored rates.** Frame rates stay exact rational numbers. Walk loops and
//!   death ends on its final authored pose, and the stepping that expresses both
//!   is the runtime's, not the compiler's.
//! - **Drawing order.** Flattening keeps the source's paint order, children
//!   included, so a later sibling stays on top.
//! - **Masks, filters and blending.** Clip-depth mask spans, filters around a
//!   subtree, and blend modes the runtime cannot play per placement are baked
//!   into a symbol of their own, exactly where the source asked for them. The
//!   delivered schema has no field for them, so baking is the only faithful
//!   conversion.
//! - **Hidden instances.** An instance the source hides is not drawn, while the
//!   clock of everything it contains keeps running.

pub mod clock;
pub mod flatten;
pub mod placement;
pub mod selection;

use std::collections::BTreeMap;

pub use flatten::compile;

use crate::core::color::ColorTransform;
use crate::core::geometry::{FrameRate, Matrix, Rect};
use crate::core::ids::{CharacterId, FrameIndex};
use crate::render::symbols::ClipPiece;

/// What to compile out of a document.
#[derive(Clone, Debug)]
pub struct Export {
    /// The exported symbol to compile.
    pub root: CharacterId,
    /// Frame rates that override a directional clip's authored rate.
    ///
    ///
    /// A resource may declare the rate its clips run at when the source's own
    /// header disagrees with the authored timing.
    pub sprite_fps: BTreeMap<CharacterId, FrameRate>,
}

/// A compiled animation resource.
#[derive(Clone, Debug, PartialEq)]
pub struct Animation {
    /// The rate poses are sampled at: the fastest clock the resource uses.
    pub fps: FrameRate,
    /// The exported symbol's own transform and the same transform without scale.
    pub root: RootTransform,
    /// Directions in selection order.
    pub directions: Vec<Direction>,
    /// Distinct action timelines; two directions may share one.
    pub actions: Vec<Action>,
    /// Deduplicated static artwork in registration order.
    pub symbols: Vec<Symbol>,
    /// Bounds of every drawn symbol under every direction and action.
    pub bounds: Rect,
    /// The same bounds for the export's transform without its scale.
    pub bounds_without_root_scale: Rect,
}

/// The export's transform, with and without its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootTransform {
    /// The transform the export is placed under.
    pub authored: Matrix,
    /// The same transform with its scale removed, keeping registration.
    pub unit_scale: Matrix,
}

/// One labeled direction.
#[derive(Clone, Debug, PartialEq)]
pub struct Direction {
    /// User-facing direction name (`down`, `left`, `up`, `right`).
    pub name: String,
    /// Matrix the direction's poses are placed under.
    pub matrix: Matrix,
    /// Actions this direction can play, with their action index.
    pub actions: Vec<(String, usize)>,
}

/// One action of one directional clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    /// User-facing action name (`walk`, `die`, or the authored label).
    pub name: String,
    /// Authored label the action came from.
    pub source_label: String,
    /// The action's authored frame span inside its directional clip.
    pub range: FrameRange,
    /// The frames the action presents, which is shorter than [`Action::range`]
    /// when the span ends in Animate's generated control frame.
    ///
    /// The control frame is authored timeline bookkeeping: it carries no pose of
    /// its own, so presenting it would hold the previous pose for one extra
    /// tick.
    pub presentable: FrameRange,
    /// Whether the action repeats: the runtime loops a walk and clamps a death.
    pub looping: bool,
    /// Whether the action's span ended in the generated control frame.
    pub terminal_control_omitted: bool,
    /// The rate the directional clip was authored at.
    pub frame_rate: FrameRate,
    /// The action's authored poses, one per sampled tick.
    pub steps: Vec<Step>,
}

/// A half-open span of authored frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRange {
    /// First frame of the span.
    pub start: FrameIndex,
    /// Frame after the span's last one.
    pub end: FrameIndex,
}

impl FrameRange {
    /// Returns how many frames the span holds.
    #[inline]
    pub fn len(self) -> u32 {
        self.end.get() - self.start.get()
    }

    /// Returns whether the span holds no frames.
    #[inline]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// One sampled tick: the drawings visible on it, in paint order.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    /// The authored frame this sample selected.
    pub frame: FrameIndex,
    /// The drawings visible on that frame, in paint order.
    pub placements: Vec<PlacedSymbol>,
}

/// One drawing of a step.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedSymbol {
    /// Index into [`Animation::symbols`].
    pub symbol: usize,
    /// Transform from the character's space.
    pub matrix: Matrix,
    /// Color transform, absent when it changes nothing.
    pub color: Option<ColorTransform>,
}

/// Static artwork a step can draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    /// Stable identity: the character for a single static character, or a
    /// content-derived identity for a baked mask, filter or blend group.
    pub key: String,
    /// The SVG body, translated so the symbol's origin is the origin of the
    /// space its placements are drawn in.
    pub body: String,
    /// Logical bounds the body was translated from.
    pub bounds: Rect,
    /// The filled outlines the body draws, in the same translated space.
    ///
    /// A mask clips with geometry, independent of paint, so this is what a
    /// later bake uses as a clip path; it is kept alongside the body instead of
    /// being recovered from the markup.
    pub clip: Vec<ClipPiece>,
}
