//! The map size pass family: prune, share, reduce density, crop and tile.
//!
//! One conversion compiles a map into a [`MapPlan`](crate::compile::map::MapPlan)
//! and then runs this chain over it before the scene is built, so the delivered
//! scene, its textures and its readable manifest all describe the optimized
//! plan. Every pass either rewrites the typed plan or leaves it untouched;
//! nothing edits a serialized scene, and a candidate that fails its gates is
//! never applied.
//!
//! # The recorded chain
//!
//! The order of the passes is part of the conversion contract, and it is
//! recorded once, in [`PASS_CHAIN`] for the size passes and in
//! [`REFINEMENT_CHAIN`] for the refinement that follows them. A pass this slice
//! does not implement keeps its position in the chain, so a later slice inserts
//! its statements where they belong instead of renumbering what exists. Both
//! chains run in one corpus-scoped driver, so a pass of either chain has the
//! whole build's assets measured at its own barrier.
//!
//! # What each implemented pass does
//!
//! - `01-unused-prune` removes every asset no node draws. The compiler registers
//!   an asset only where a drawing is needed, but a flattened symbol table can
//!   hold entries no emitted frame reaches, and a pass that never measured zero
//!   could not prove it.
//! - `02-shared` merges assets that materialize to the same delivered bytes into
//!   one resource and rewrites the references. Content addressing already
//!   collapses equal markup, so this pass folds what that cannot see: equal
//!   *rasterized* bytes. Two assets are merged only when they are also
//!   geometrically identical, because the sprite that draws them derives its
//!   scale and position from the asset; equal bytes with a different scale or
//!   view would move the artwork.
//! - `04-resolution` lowers a texture's density for the artwork of the `bg` and
//!   `mg` layers. The recorded density rule decides whether the artwork can
//!   afford it and by how much — a factor from [`DENSITY_FACTORS`], never a whole
//!   one — and the recorded gates decide whether the candidate is applied: the
//!   engine re-imports it and its rendering has to pass every gate at the
//!   maximum zoom. A candidate the gates reject is deleted and the plan keeps the
//!   texture it had. The plan carries the compensation: the asset's raster scale
//!   is multiplied by the factor and its markup declares the smaller pixel size,
//!   so the artwork lands exactly where it did.
//! - `05-crop` removes the transparent border of a texture, keeping
//!   [`CROP_PADDING`] pixels of margin. Cropping is lossless — the removed
//!   pixels are fully transparent, and a color filter never creates coverage out
//!   of transparent padding — so it needs no gate and no engine round trip:
//!   the box comes from the coverage plane the engine measured, the asset's view
//!   rect moves to it, and the sprite's position follows the same rect, so
//!   nothing shifts in the scene. A crop that would keep at least
//!   [`MAXIMUM_CROP_AREA`] of the texture is skipped as not worth a new file.
//! - `06-coverage` replaces the artwork of a background texture that is drawn in
//!   one flat color with that one color plus a coverage plane: the engine stores
//!   a coverage plane one byte per texel, so a flat-colored backdrop costs a
//!   quarter of the memory its own pixels did, and the runtime draws the color
//!   through the plane. The recorded rule decides whether the artwork is one — a
//!   document of solid fills that all declare the same color, whose imported
//!   pixels are that color wherever they are visible — and the recorded gates
//!   decide whether the plane is applied: the engine's own read-back of the
//!   candidate has to render what the texture rendered.
//! - `07-palette` replaces the color of a texture with the nearest of
//!   [`PALETTE_COLORS`] palette entries where nobody can see it. The palette is
//!   trained on the texture's own opaque pixels and the pixel's coverage is kept
//!   bit for bit, so the pass only ever changes color; it is applied when the
//!   quantized PNG stays below [`MAXIMUM_PALETTE_SIZE`] of the same pixels
//!   encoded the same way, and when the engine's own import of it stays inside
//!   the recorded [`PALETTE_RMSE`] and [`PALETTE_P99`]. Color under a fully
//!   transparent pixel is invisible to every gate, so a palette is never refused
//!   for a value nothing draws.
//! - `08-format` stores a raster asset as lossless WebP when that is smaller.
//!   The candidate is the same pixels in the other container, so it is applied
//!   only when it is below [`MAXIMUM_FORMAT_SIZE`] of the PNG and the engine
//!   reads its pixels back inside every recorded gate — coverage included.
//!
//! # What the refinement chain does
//!
//! Refinement runs after the size chain, over the same plans and the same
//! measurements, and it is where a pass that replaces artwork with *structure*
//! belongs:
//!
//! - `03-tiles` replaces a large backdrop texture with the occupied tile regions
//!   it really draws, sharing equal ones, plus the cells that are one flat color
//!   as native solid geometry. A wall, a roof or a road covers a large canvas of
//!   which most cells are empty or one color, and a scene that draws a handful
//!   of tiles and a few rectangles costs a fraction of the texture. The recorded
//!   rule decides whether the tiling is worth it — the occupied cells stay
//!   within the profile's region budget and the tiles cover less than
//!   [`MAXIMUM_TILED_SHARE`] of the texture — and the recorded gates decide
//!   whether it is applied: the tiles the engine imported have to reassemble
//!   into the texture they replace. A tile keeps [`TILE_PADDING`] texels of its
//!   neighbors as a guard border, and the scene draws only the cell inside it,
//!   so a magnified edge samples the neighbors it had instead of a seam.
//! - `04-gpu-compression` imports an eligible texture as VRAM-compressed block
//!   data instead of losslessly. The recorded rule offers the trial to a texture
//!   the `bg` or `mg` layer draws, that no timeline and no filter reaches, that
//!   is at least [`MINIMUM_COMPRESSION_AREA`] texels, and that the delivery
//!   already publishes — a stored raster or the raster the engine makes of a
//!   scalable symbol. The candidate is staged with an import sidecar
//!   that asks for [`COMPRESSION_MODE`], so the engine imports it compressed, and
//!   the decoded result is measured against the texture the delivery publishes.
//!   The recorded gates decide: the comparison has to pass with the
//!   compression-only coverage limit, the imported artifact may not grow past
//!   [`MAXIMUM_PACKAGE_GROWTH`], the GPU footprint has to fall below
//!   [`MAXIMUM_GPU_SHARE`], and the delivered texture's own bytes may not grow.
//!   An accepted setting is delivered as the engine's own `.import` sidecar
//!   beside the texture, so a downstream project imports it compressed; a
//!   rejected trial leaves the delivery exactly as it was.
//!
//! # Measurement
//!
//! A pass never guesses what a texture looks like in the engine. [`pipeline`]
//! stages the assets into the build's one throwaway project, has the engine
//! import them, and has the engine dump their pixels and their coverage planes
//! through [`crate::export::host::measure_batch`]; [`measure`] holds the
//! comparison and the recorded gates. A pass that needs no measurement never
//! asks for one, and a pass that does asks at its own barrier, which the build
//! runs once for every plan at once.
//!
//! # Rejection
//!
//! A candidate is built as a separate asset file and measured there. Accepting
//! it rewrites the plan's asset entry; rejecting it deletes the candidate file
//! and leaves the plan entry exactly as it was, so there is no half-applied
//! geometry, resource, material or import to restore. The journal
//! [`pipeline::OptimizeReport`] records both outcomes with the measurements that
//! decided them.

pub mod compression;
pub mod coverage;
pub mod crop;
pub mod format;
pub mod geometry;
pub mod measure;
pub mod palette;
pub mod pipeline;
pub mod resolution;
pub mod shared;
pub mod tiles;
pub mod unused;

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::compile::flat;
use crate::compile::map::MapAsset;
use crate::export::ExportError;

/// Returns the stored pixels of an asset the palette and format passes may
/// replace.
///
/// Only an asset whose delivered form is already pixels is offered to them. A
/// vector symbol stays vector, and a compiler bake keeps being rasterised by the
/// delivery: storing a raster in place of markup trades a few kilobytes of
/// commands for a rasterisation of them, which is a larger delivery for the same
/// artwork, and neither pass may rasterise a symbol itself. Both passes therefore
/// compare their candidate against the bytes the delivery publishes today, which
/// for an offered asset are exactly these.
///
/// A coverage plane is not offered either: its pixels are coverage, so a palette
/// would quantize the shape of the artwork and a WebP would store it in a form
/// the runtime no longer reads as coverage. What `06-coverage` delivered is
/// terminal, which is also why the recorded chain reduces a texture to one color
/// only after every pass that rewrites its pixels.
pub fn stored_pixels(asset: &MapAsset) -> Option<&[u8]> {
    if !asset.format.is_raster() || asset.coverage_color.is_some() {
        return None;
    }
    asset.raster.as_deref()
}

/// The size pass chain, in the recorded order.
///
/// The order is fixed: each pass sees what the previous one delivered, so a
/// pass that moves does not merely run at a different time, it decides
/// differently. `09-runtime-metadata` is recorded here and implemented by a
/// later slice.
pub const PASS_CHAIN: [&str; 10] = [
    "00-baseline",
    "01-unused-prune",
    "02-shared",
    "03-geometry",
    "04-resolution",
    "05-crop",
    "06-coverage",
    "07-palette",
    "08-format",
    "09-runtime-metadata",
];

/// The refinement chain that runs after [`PASS_CHAIN`], in the recorded order.
///
/// Refinement is a separate chain over the same workspace and the same plans,
/// and it runs after the size chain has finished with every plan of the build.
/// `03-tiles` is the pass this slice implements; the others keep their position
/// so a later slice inserts its statements where they belong.
pub const REFINEMENT_CHAIN: [&str; 6] = [
    "01-materials",
    "02-error-resolution",
    "03-tiles",
    "04-gpu-compression",
    "05-atlas",
    "06-source-formats",
];

/// Revision of the pass chain's recorded behavior.
///
/// The revision is part of the conversion options, so a build that changes a
/// gate, a factor or a rule invalidates the artwork conversions it would
/// otherwise reuse instead of delivering a mix of two rule sets. Revision 2
/// adds `03-geometry` to the chain. Revision 3 adds `07-palette` and `08-format`,
/// which replace only an asset the delivery already stores as pixels: they measure
/// a candidate against the bytes the delivery publishes for that asset, so an
/// accepted candidate is really smaller and a vector symbol is never rasterised.
/// Revision 4 adds `06-coverage` and the refinement pass `03-tiles`, which change
/// what a delivered asset *is* — one color and a coverage plane, or a set of tile
/// regions and solid rectangles — so a record made before them describes artwork
/// that no longer exists. Revision 5 adds the refinement pass
/// `04-gpu-compression`, which changes how a delivered texture is *imported* and
/// publishes the engine's own import settings beside it.
pub const OPTIMIZATION_VERSION: u32 = 5;

/// The density factors a reduction may choose from, smallest first.
pub const DENSITY_FACTORS: [f64; 5] = [0.125, 0.25, 0.5, 0.75, 1.0];

/// The factor below which a density reduction is applied at all.
pub const MINIMUM_DENSITY: f64 = 0.999;

/// The share of its own area a texture keeps for a crop to be applied.
pub const MAXIMUM_CROP_AREA: f64 = 0.95;

/// The transparent margin a crop keeps, in pixels.
pub const CROP_PADDING: u32 = 2;

/// The largest difference the imported artwork may show from the color its own
/// markup declares, in eight-bit units.
///
/// A coverage plane carries the coverage of every texel and one color for all of
/// them, so the recorded rule only offers the reduction to artwork whose
/// imported pixels are that color wherever they are visible. Rendering rounds,
/// so the rule allows this much difference and no more: a texture that draws a
/// gradient, a shadow or a second color is not this kind of artwork, and a
/// symbol whose color is a gradient would lose the gradient.
pub const COVERAGE_COLOR_TOLERANCE: u8 = 1;

/// The area below which a texture is too small to be worth tiling.
///
/// Below this the artwork is a decoration a few hundred texels across, and the
/// tiles it would be cut into cost more draw calls than the texels they save:
/// the recorded rule only tiles a backdrop large enough to hold most of its own
/// canvas empty.
pub const MINIMUM_TILE_AREA: u64 = 262_144;

/// The tile sizes a tiling may choose from, smallest first.
pub const TILE_SIZES: [u32; 3] = [256, 512, 1024];

/// The guard border every tile keeps around its own cell, in texture pixels.
///
/// A tile is cut from the texture it replaces with these texels of its
/// neighbors intact, and the scene draws only the cell inside them. A magnified
/// edge therefore samples the artwork that bordered it instead of the empty space
/// outside the tile, which is what would show as a seam between two tiles.
pub const TILE_PADDING: u32 = 2;

/// The share of its own area the tiles may cover for a tiling to be applied.
///
/// The rule states what tiling is for: a texture is only replaced when the tiles
/// that really draw something cover a fraction of it, so the delivery stores less
/// than it did. Above this share the tiling would publish nearly as many texels
/// as it replaced, in more files and more draw calls. Equal tiles are shared
/// before this is measured, so a repeated pattern counts once.
pub const MAXIMUM_TILED_SHARE: f64 = 0.75;

/// Occupied tile regions allowed for one source texture.
pub const TILE_LIMIT: i64 = 16;

/// Occupied tile regions allowed for one source texture in the size profile.
///
/// The budget is the one thing the profile changes: a `size` build spends more
/// draw calls to store fewer texels, and the recorded limit is what says how
/// many. It is part of the conversion options, so the two profiles never reuse
/// each other's records.
pub const TILE_LIMIT_SIZE: i64 = 64;

/// The engine's `compress/mode` the compression trials import with.
///
/// Mode `2` is the engine's VRAM-compressed form: the importer stores the
/// texture in the block format the renderer samples directly, which is what
/// makes the delivered texture smaller in memory. A trial that is not accepted
/// leaves the texture at the import the delivery already gave it.
pub const COMPRESSION_MODE: u8 = 2;

/// The area below which a texture is too small for a compression trial.
///
/// The recorded rule skips a texture smaller than this before it tries the
/// compressed import. A block format codes a fixed number of texels per block, so
/// a texture smaller than the threshold holds too few blocks for its compressed
/// form to be worth a second import, and the recorded gate on the GPU footprint
/// would rarely be met by it anyway.
pub const MINIMUM_COMPRESSION_AREA: u64 = 262_144;

/// The share of its own size a trial's imported artifact may grow to.
///
/// A compressed import stores block data, which for a texture whose lossless form
/// is already tiny can be larger than the lossless file: the recorded rule
/// accepts that growth, because what a delivery ships is the source texture and
/// the memory is what the trial saves — but only up to this share. Above it the
/// imported artifact grew enough that the delivery would be paying for the same
/// artwork twice.
pub const MAXIMUM_PACKAGE_GROWTH: f64 = 1.10;

/// The share of the previous GPU footprint a trial has to fall below.
///
/// The whole point of the pass is that the delivered texture costs less memory,
/// and the recorded rule only accepts a trial that really does: the compressed
/// import has to fall below this share of what the lossless import occupied for
/// the same texture. A block format that failed to shrink the texture — one the
/// engine fell back from, or a size the format cannot beat — is refused.
pub const MAXIMUM_GPU_SHARE: f64 = 0.90;

/// The layers the size and refinement passes reduce.
///
/// Density reduction, geometry conversion, coverage reduction and tiling all
/// apply to the same two layers, and for the same reason: their artwork is the
/// broad backdrop of a map, which is what a few native polygons, one color and
/// a fraction of the texels can carry. The `world` layer holds what a runtime
/// addresses and the `fg` layer is drawn over it, so both are left alone.
pub const REDUCED_LAYERS: [&str; 2] = ["bg", "mg"];

/// The area below which a texture is too small for a density trial.
///
/// The recorded refinement chain skips a texture smaller than this before it
/// tries a factor, and the reason is measurable: a decoration a few dozen pixels
/// across carries features one or two texels wide, so removing a quarter of its
/// texels removes whole parts of it — the comparison duly reports an alpha error
/// of tens of units, which is not a strict gate but a real loss. Above the
/// threshold a texture holds enough texels per feature that a mild reduction is
/// a resampling question rather than a structural one, which is what the gates
/// exist to decide.
pub const MINIMUM_DENSITY_AREA: u64 = 65_536;

/// The namespace every generated document declares.
pub const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

/// The largest number of parts one document may be split into.
pub const MAXIMUM_GEOMETRY_PARTS: usize = 12;

/// The most commands a polygon candidate's outline may carry.
pub const MAXIMUM_POLYGON_COMMANDS: usize = 48;

/// The fewest points a polygon candidate may have.
pub const MINIMUM_POLYGON_POINTS: usize = 3;

/// The most points a polygon candidate may have.
pub const MAXIMUM_POLYGON_POINTS: usize = 1024;

/// The area below which a closed outline is not worth drawing as a polygon.
pub const MINIMUM_POLYGON_AREA: f64 = 5_000.0;

/// The share of its own view box a polygon candidate's outline must cover.
pub const MINIMUM_POLYGON_SHARE: f64 = 0.04;

/// The share of its own area a split's raster parts may keep.
///
/// A split duplicates the canvas: every part declares the view box of the
/// document it came from, so a document split into two textures costs two
/// canvases until the later crop pass removes the empty half of each. The share
/// is what keeps that duplication worth doing: the raster parts have to cover
/// less of the canvas than this for the split to be offered at all.
pub const MAXIMUM_DETAIL_AREA: f64 = 0.85;

/// The deviation a quadratic is flattened with, in plan units.
pub const CURVE_TOLERANCE: f64 = 0.08;

/// The most line segments one quadratic may be flattened into.
pub const MAXIMUM_CURVE_SEGMENTS: usize = 512;

/// The area below which a texture is too small to be worth quantizing.
///
/// The recorded palette rule skips a texture smaller than this before it builds
/// a palette. The reason is the same one [`MINIMUM_DENSITY_AREA`] gives from the
/// other direction: below this size a texture holds few texels per feature, so
/// the palette it is trained on has to represent the drawing itself rather than
/// its color, and the recorded error gates would refuse the candidate anyway.
pub const MINIMUM_PALETTE_AREA: u64 = 16_384;

/// The coverage above which a pixel trains the palette.
///
/// A palette is trained on the pixels a reader can see. Color under a fully
/// transparent pixel is invisible, so letting it vote would spend palette entries
/// on values nothing draws; the recorded rule trains on the pixels above this
/// coverage and leaves the rest to the nearest-entry mapping.
pub const PALETTE_TRAINING_ALPHA: u8 = 250;

/// The most pixels a palette is trained on.
///
/// A palette is a summary of a texture's colors, so a bounded sample of them
/// decides it as well as every pixel would. The recorded rule strides the
/// training pixels to at most this many samples, which keeps the pass's cost
/// proportional to the texture's area only through the mapping — not through the
/// quantizer.
pub const PALETTE_TRAINING_SAMPLES: usize = 262_144;

/// The number of colors one palette holds.
pub const PALETTE_COLORS: u16 = 256;

/// The largest accepted average color error of a quantized texture.
pub const PALETTE_RMSE: f64 = 1.5;

/// The largest accepted tail color error of a quantized texture.
pub const PALETTE_P99: f64 = 6.0;

/// The share of its own size a quantized PNG has to stay below.
pub const MAXIMUM_PALETTE_SIZE: f64 = 0.95;

/// The share of its own size a WebP has to stay below to replace a PNG.
pub const MAXIMUM_FORMAT_SIZE: f64 = 0.90;

/// Why one pass chain could not run.
#[derive(Debug, thiserror::Error)]
pub enum OptimizeError {
    /// The engine could not be driven for a measurement barrier.
    #[error("{0}")]
    Export(#[from] ExportError),
    /// The build's shared measurement barrier failed.
    ///
    /// One barrier measures every map's assets in one engine run, so a barrier
    /// that cannot run fails every map that was waiting on it. The detail names
    /// the job it failed on.
    #[error("the build's shared measurement barrier failed: {0}")]
    Batch(String),
    /// A measurement could not be compared.
    #[error("{0}")]
    Measure(#[from] measure::MeasureError),
    /// A candidate could not be encoded or decoded.
    #[error("{path}: {detail}")]
    Image {
        /// The asset the encoding belongs to.
        path: String,
        /// What the codec reported.
        detail: String,
    },
    /// The plan cannot be optimized as it stands.
    #[error("{0}")]
    Plan(String),
    /// A staging file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file that failed.
        path: String,
        /// The failure itself.
        source: std::io::Error,
    },
}

impl OptimizeError {
    /// Renders a file system failure with the path it belongs to.
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into().display().to_string(),
            source,
        }
    }

    /// Renders an encoding failure with the asset it belongs to.
    pub(crate) fn image(path: impl std::fmt::Display, detail: impl std::fmt::Display) -> Self {
        Self::Image {
            path: path.to_string(),
            detail: detail.to_string(),
        }
    }
}

/// The recorded options one pass chain runs with.
#[derive(Clone, Debug)]
pub struct OptimizeOptions {
    /// The maximum zoom the quality gates preserve fidelity for.
    pub max_zoom: f64,
    /// The metric thresholds every candidate has to pass.
    pub gates: measure::Gates,
    /// The occupied tile regions one source texture may be replaced by.
    ///
    /// The build selects this from its profile, so the `size` profile really
    /// spends more draw calls for fewer texels instead of only recording that it
    /// would. It is part of the fingerprint, so the two profiles never reuse each
    /// other's conversions.
    pub tile_limit: i64,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self {
            max_zoom: 3.0,
            gates: measure::Gates::default(),
            tile_limit: TILE_LIMIT,
        }
    }
}

impl OptimizeOptions {
    /// Returns the options one map build runs with.
    pub fn new(max_zoom: f64) -> Self {
        Self {
            max_zoom,
            ..Self::default()
        }
    }

    /// Returns the options with a different tile region budget.
    pub fn with_tile_limit(mut self, tile_limit: i64) -> Self {
        self.tile_limit = tile_limit;
        self
    }

    /// Renders the options that participate in a conversion fingerprint.
    ///
    /// The chain, the revision, the gates and the rules of every implemented
    /// pass are recorded, so a build that changes any of them recompiles the
    /// artwork instead of reusing a delivery made under different rules.
    pub fn options_json(&self) -> Value {
        json!({
            "chain": PASS_CHAIN,
            "compression": {
                "layers": REDUCED_LAYERS,
                "maximum_gpu_share": MAXIMUM_GPU_SHARE,
                "maximum_package_growth": MAXIMUM_PACKAGE_GROWTH,
                "minimum_area": MINIMUM_COMPRESSION_AREA,
                "mode": COMPRESSION_MODE,
            },
            "coverage": {
                "color_tolerance": COVERAGE_COLOR_TOLERANCE,
                "layers": REDUCED_LAYERS,
            },
            "crop_padding": CROP_PADDING,
            "crop_retained_area": MAXIMUM_CROP_AREA,
            "density_factors": DENSITY_FACTORS,
            "gates": {
                "alpha_max": self.gates.alpha_max,
                "alpha_rmse": self.gates.alpha_rmse,
                "local_rmse": self.gates.local_rmse,
                "p99": self.gates.p99,
                "rmse": self.gates.rmse,
            },
            "geometry": {
                "layers": REDUCED_LAYERS,
                "maximum_detail_area": MAXIMUM_DETAIL_AREA,
                "maximum_parts": MAXIMUM_GEOMETRY_PARTS,
                "maximum_polygon_commands": MAXIMUM_POLYGON_COMMANDS,
                "maximum_polygon_points": MAXIMUM_POLYGON_POINTS,
                "minimum_polygon_area": MINIMUM_POLYGON_AREA,
                "minimum_polygon_share": MINIMUM_POLYGON_SHARE,
            },
            "format": {
                "maximum_size": MAXIMUM_FORMAT_SIZE,
            },
            "minimum_density": MINIMUM_DENSITY,
            "minimum_density_area": MINIMUM_DENSITY_AREA,
            "palette": {
                "colors": PALETTE_COLORS,
                "maximum_size": MAXIMUM_PALETTE_SIZE,
                "minimum_area": MINIMUM_PALETTE_AREA,
                "p99": PALETTE_P99,
                "rmse": PALETTE_RMSE,
                "training_alpha": PALETTE_TRAINING_ALPHA,
                "training_samples": PALETTE_TRAINING_SAMPLES,
            },
            "refinement_chain": REFINEMENT_CHAIN,
            "tiles": {
                "layers": REDUCED_LAYERS,
                "limit": self.tile_limit,
                "maximum_share": MAXIMUM_TILED_SHARE,
                "minimum_area": MINIMUM_TILE_AREA,
                "padding": TILE_PADDING,
                "sizes": TILE_SIZES,
            },
            "version": OPTIMIZATION_VERSION,
        })
    }
}

/// The declared size and view box of one generated document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgHeader {
    /// The document's declared width, in pixels.
    pub width: f32,
    /// The document's declared height, in pixels.
    pub height: f32,
    /// The view box, as `[min_x, min_y, width, height]`.
    pub view: [f32; 4],
}

/// Reads the header of one generated document.
///
/// Only the header this repository generates is understood: an `<svg>` element
/// that declares the namespace, a width, a height and a four-number view box.
/// Anything else is refused, so a document that cannot be rewritten is never
/// rewritten wrongly.
pub fn svg_header(svg: &str) -> Option<SvgHeader> {
    let header = header_element(svg)?;
    if !header.starts_with("<svg") {
        return None;
    }
    let namespace = attribute(header, "xmlns")?;
    if namespace != SVG_NAMESPACE {
        return None;
    }
    let width = number_attribute(header, "width")?;
    let height = number_attribute(header, "height")?;
    let view = attribute(header, "viewBox")?;
    let values: Vec<f32> = view
        .split_whitespace()
        .map(str::parse::<f32>)
        .collect::<Result<_, _>>()
        .ok()?;
    let [min_x, min_y, view_width, view_height] = values.as_slice() else {
        return None;
    };
    Some(SvgHeader {
        width,
        height,
        view: [*min_x, *min_y, *view_width, *view_height],
    })
}

/// Rewrites a generated document's header for a new view box and pixel size.
///
/// The body is kept verbatim, so a rewrite only changes what the engine
/// rasterizes: which part of the artwork the document covers, and how many
/// pixels its declared size asks for. The declared size is the document's own
/// pixel size, which is what the engine's importer and the rasterizer both
/// honor, so a reduced document really is imported smaller.
pub fn rewrite_svg(svg: &str, view: [f32; 4], width: f32, height: f32) -> Option<String> {
    svg_header(svg)?;
    let body = body_of(svg)?;
    Some(format!(
        "<svg xmlns=\"{SVG_NAMESPACE}\" width=\"{}\" height=\"{}\" viewBox=\"{} {} {} {}\">{body}",
        flat::number(width),
        flat::number(height),
        flat::number(view[0]),
        flat::number(view[1]),
        flat::number(view[2]),
        flat::number(view[3]),
    ))
}

/// Returns the header element of a document, with its brackets.
fn header_element(svg: &str) -> Option<&str> {
    let start = svg.find('<')?;
    let end = svg[start..].find('>')? + start;
    Some(&svg[start..=end])
}

/// Returns everything after a document's header, including its closing tag.
fn body_of(svg: &str) -> Option<&str> {
    let end = svg.find('>')?;
    Some(&svg[end + 1..])
}

/// Returns one attribute of a header element.
///
/// An attribute is only recognized where its name starts a word — at the
/// beginning of the element, or after whitespace — so a name that merely ends
/// another one is never matched.
fn attribute<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let mut cursor = 0;
    while let Some(found) = header[cursor..].find(name) {
        let position = cursor + found;
        let previous = header[..position].chars().next_back();
        cursor = position + name.len();
        if previous.is_some_and(|character| !character.is_whitespace() && character != '<') {
            continue;
        }
        let Some(after) = header[cursor..].strip_prefix('=') else {
            continue;
        };
        let after = after.trim_start();
        let Some(quote) = after
            .chars()
            .next()
            .filter(|value| *value == '"' || *value == '\'')
        else {
            continue;
        };
        let value = &after[quote.len_utf8()..];
        return Some(&value[..value.find(quote)?]);
    }
    None
}

/// Returns one numeric attribute of a header element.
fn number_attribute(header: &str, name: &str) -> Option<f32> {
    attribute(header, name)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns one generated document with a recognizable header and body.
    fn document() -> String {
        format!(
            "<svg xmlns=\"{SVG_NAMESPACE}\" width=\"16\" height=\"12\" \
             viewBox=\"4 2 8 6\"><path d=\"M0 0 L1 1 Z\" fill=\"#ffffff\" /></svg>\n"
        )
    }

    #[test]
    fn the_header_of_a_generated_document_is_read() {
        let header = svg_header(&document()).expect("the header is understood");
        assert_eq!(header.width, 16.0);
        assert_eq!(header.height, 12.0);
        assert_eq!(header.view, [4.0, 2.0, 8.0, 6.0]);
    }

    #[test]
    fn a_document_that_is_not_the_generated_form_is_refused() {
        assert_eq!(svg_header(""), None);
        assert_eq!(svg_header("<svg width=\"1\" height=\"1\"/>"), None);
        assert_eq!(
            svg_header("<svg xmlns=\"http://example.com\" width=\"1\" height=\"1\"/>"),
            None
        );
        assert_eq!(
            svg_header(&format!(
                "<svg xmlns=\"{SVG_NAMESPACE}\" width=\"1\" height=\"1\"/>"
            )),
            None
        );
    }

    #[test]
    fn a_rewrite_replaces_the_header_and_keeps_the_body() {
        let rewritten = rewrite_svg(&document(), [4.0, 2.0, 4.0, 3.0], 8.0, 6.0)
            .expect("the document is rewritten");
        assert!(rewritten.contains("width=\"8\" height=\"6\" viewBox=\"4 2 4 3\""));
        assert!(rewritten.contains("<path d=\"M0 0 L1 1 Z\" fill=\"#ffffff\" />"));
        assert!(rewritten.ends_with("</svg>\n"));
    }
}
