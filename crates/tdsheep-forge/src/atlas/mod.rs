//! Deterministic packing of static symbols into atlas pages.
//!
//! A monster's static artwork is deduplicated by content, then packed into as
//! few pages as the physical texture limit allows. The packer is deterministic
//! and content-addressed: the same symbol library always produces the same
//! pages, the same regions and the same bytes, on every machine and in every
//! order the symbols were discovered in.
//!
//! Page coordinates stay logical; the delivered texture is [`RASTER_SCALE`]
//! times as large, which is what the runtime's `region` values are expressed
//! in.

pub mod pack;
pub mod svg;

use framewright::core::geometry::Rect;

/// The raster scale every atlas page is delivered at.
pub const RASTER_SCALE: u32 = 2;
/// Physical texture size limit of one atlas page, in delivered pixels.
pub const PHYSICAL_PAGE_LIMIT: u32 = 2048;
/// Logical page size limit, `PHYSICAL_PAGE_LIMIT / RASTER_SCALE`.
pub const LOGICAL_PAGE_LIMIT: u32 = PHYSICAL_PAGE_LIMIT / RASTER_SCALE;
/// Padding reserved around every symbol placed on a page.
pub const PADDING: u32 = 3;
/// Widest aspect ratio a page may take before a wider candidate is preferred.
pub const MAX_PREFERRED_ASPECT_RATIO: u32 = 4;
/// Physical block alignment a symbol's region is aligned to.
pub const PHYSICAL_BLOCK_ALIGNMENT: u32 = 4;
/// Logical alignment a packed page's tight size is rounded up to.
pub const LOGICAL_ALIGNMENT: u32 = PHYSICAL_BLOCK_ALIGNMENT.div_ceil(RASTER_SCALE);

/// Why a symbol library could not be packed.
#[derive(Debug, thiserror::Error)]
pub enum PackError {
    /// One symbol cannot fit any page the physical limit allows.
    #[error(
        "static symbol {key} ({digest}) is larger than the {PHYSICAL_PAGE_LIMIT}px physical \
         atlas-page limit"
    )]
    TooLarge {
        /// The symbol key the region belongs to.
        key: String,
        /// Leading digits of the symbol's content digest.
        digest: String,
    },
}

/// One distinct symbol body waiting to be placed.
#[derive(Clone, Debug)]
pub struct AtlasAsset {
    /// The symbol key that first produced this body, for diagnostics.
    pub key: String,
    /// Content digest of the body and its bounds; equal digests are one asset.
    pub digest: String,
    /// The symbol's SVG body, in the space of its own origin.
    pub body: String,
    /// Logical bounds the body was translated from.
    pub bounds: Rect,
    /// Region width in logical pixels, at least one.
    pub width: u32,
    /// Region height in logical pixels, at least one.
    pub height: u32,
    /// Page the packer placed this asset on.
    pub page: usize,
    /// Left edge on that page, in logical pixels.
    pub x: u32,
    /// Top edge on that page, in logical pixels.
    pub y: u32,
}

impl AtlasAsset {
    /// Creates an unplaced asset from one symbol's body and bounds.
    pub fn new(key: String, digest: String, body: String, bounds: Rect) -> Self {
        Self {
            key,
            digest,
            body,
            bounds,
            width: extent(bounds.width()),
            height: extent(bounds.height()),
            page: 0,
            x: 0,
            y: 0,
        }
    }
}

/// Returns the logical region extent one bounds dimension needs.
///
/// A symbol that draws nothing still needs a region to allocate, so the extent
/// is never zero.
pub fn extent(value: f32) -> u32 {
    (value.ceil() as u32).max(1)
}

/// Where one asset sits on the page that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacedAsset {
    /// Index into the asset list the page was packed from.
    pub asset: usize,
    /// Left edge in logical page pixels.
    pub x: u32,
    /// Top edge in logical page pixels.
    pub y: u32,
}

/// One packed page.
///
/// Placements are in the order the page paints them, which is also the order
/// the page body concatenates them in.
#[derive(Clone, Debug)]
pub struct AtlasPage {
    /// Zero-based page index.
    pub index: usize,
    /// Logical page width.
    pub width: u32,
    /// Logical page height.
    pub height: u32,
    /// The assets on this page, in paint order.
    pub placements: Vec<PlacedAsset>,
}

impl AtlasPage {
    /// Returns the logical page area in pixels.
    pub fn logical_pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// Returns the delivered page area in pixels.
    pub fn raster_pixels(&self) -> u64 {
        let scale = u64::from(RASTER_SCALE);
        u64::from(self.width) * scale * u64::from(self.height) * scale
    }
}
