//! Source adaptation: strict framing, decoding through the pinned Ruffle
//! implementation, and the owned model the rest of the converter consumes.
//!
//! Ruffle's `swf` reader is the only source-format implementation here. This
//! module adds what a converter needs and a player does not: framing that
//! rejects damaged inputs instead of repairing them, an owned model with no
//! borrowed decoder types, and explicit rejection of reachable features the
//! model cannot represent.

pub(crate) mod adapt;
mod document;
mod error;
mod frame;

pub use document::{
    AbcBody, Bitmap, BitmapStorage, Blur, ColorMatrix, Convolution, Definition, DisplayRecord,
    Document, DropShadow, Filter, Font, Frame, Glow, Header, LosslessFormat, Placement,
    PlacementUpdate, Sprite, Text, Timeline,
};
pub use error::Error;

/// The compression the source file used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    /// Uncompressed `FWS`.
    None,
    /// zlib-compressed `CWS`.
    Zlib,
}

/// The Flash blend mode a placement asks for.
///
/// The numeric codes are the source's own; consumers that support only a
/// subset reject the rest explicitly instead of rendering them as normal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendMode {
    /// Normal compositing.
    Normal,
    /// The source's layer mode.
    Layer,
    /// Multiply.
    Multiply,
    /// Screen.
    Screen,
    /// Lighten.
    Lighten,
    /// Darken.
    Darken,
    /// Difference.
    Difference,
    /// Additive.
    Add,
    /// Subtractive.
    Subtract,
    /// Invert.
    Invert,
    /// Alpha.
    Alpha,
    /// Erase.
    Erase,
    /// Overlay.
    Overlay,
    /// Hard light.
    HardLight,
}

impl BlendMode {
    /// Returns the source's numeric code for this mode.
    #[inline]
    pub fn code(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Layer => 2,
            Self::Multiply => 3,
            Self::Screen => 4,
            Self::Lighten => 5,
            Self::Darken => 6,
            Self::Difference => 7,
            Self::Add => 8,
            Self::Subtract => 9,
            Self::Invert => 10,
            Self::Alpha => 11,
            Self::Erase => 12,
            Self::Overlay => 13,
            Self::HardLight => 14,
        }
    }
}
