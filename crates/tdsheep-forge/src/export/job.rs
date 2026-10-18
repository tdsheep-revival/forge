//! The scene jobs a Godot export runs from.
//!
//! A job is the complete description of one scene, and a batch is every job a
//! build rebuilt, in one request. Together they are the only thing that crosses
//! into the engine process: for each scene a flat list of nodes addressed by
//! index, the assets they draw, and the paths the scene is saved to. No plan
//! type, no source document and no repository path travels with them, so the
//! engine side never has to know what produced a job.
//!
//! Node and asset names are the delivered ones. A node's `properties` map holds
//! the engine properties the scene sets explicitly; a key beginning with
//! `metadata/` names a node meta instead of a property, which is how the
//! delivered runtime reads back what the compiler recorded.

use std::collections::BTreeMap;
use std::path::PathBuf;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::compile::map::MapDiagnostics;
use crate::optimize::measure::ImportSettings;

/// Contract revision of the job and report wire form.
///
/// The engine side rejects a job it was not built for, so a stale extension
/// library fails with a message that names the build recipe instead of
/// reading the job wrongly. Revision 2 adds the size passes' diagnostics to
/// the job a scene is built from; a library that speaks revision 1 would read
/// the job but not the measurements it carries. Revision 3 adds native polygon
/// nodes, which a library that speaks revision 2 cannot build at all. Revision 4
/// adds the stored pixels a size pass delivers in place of markup, and the
/// lossless WebP form they are delivered in. Revision 5 adds the per-vertex
/// colors and the several outlines one polygon node may carry, which is how a
/// tiling draws its solid cells, and the color a coverage plane is drawn in.
/// Revision 6 adds the imported-texture compression a refinement pass accepted,
/// which the host seeds into the asset's import sidecar before the import pass.
/// Revision 7 batches the export: one request carries every scene a build
/// rebuilt, and the engine answers with one report per job, so the final export
/// costs one import and one scene-building invocation for the whole corpus
/// instead of one of each per map.
pub const CONTRACT_VERSION: u32 = 7;

/// Everything one scene export needs.
///
/// `project_dir` is the throwaway Godot project the job runs in; every job of
/// one batch names the same project, because the batch shares one import pass
/// and one scene-building run. The scene, the assets and the readable scene all
/// live under the delivered namespace inside it, so the produced bytes are
/// publishable as they are.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportJob {
    /// Contract revision the job was written with.
    pub contract: u32,
    /// Godot resource namespace the delivery is rooted at.
    pub namespace: String,
    /// The project directory the engine runs in.
    pub project_dir: PathBuf,
    /// Compressed scene the engine saves, as a `res://` path.
    pub scene_path: String,
    /// Readable scene the engine also saves, as a `res://` path.
    pub readable_scene_path: Option<String>,
    /// The delivered runtime scene script, as a `res://` path.
    pub runtime_script: String,
    /// Every node of the scene, parents before children.
    pub nodes: Vec<NodeSpec>,
    /// Every texture the nodes reference.
    pub assets: Vec<AssetSpec>,
    /// What the compiler measured, echoed into the report.
    pub diagnostics: MapDiagnostics,
}

/// One build's scene export: every rebuilt map's job, in one request.
///
/// The batch is what lets the final export share one host session: a single
/// project holds every scene's assets, the engine imports it once, and one
/// script run builds, saves, reloads and inspects every scene. A job that fails
/// is answered with a failed report of its own instead of stopping the batch, so
/// a map that cannot be built never hides the ones that can.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExportBatch {
    /// Contract revision the batch was written with.
    pub contract: u32,
    /// One job per scene, in the order the delivery reports them.
    pub jobs: Vec<ExportJob>,
}

/// One node of the scene.
///
/// `parent` is an index into [`ExportJob::nodes`] and is always smaller than
/// the node's own index, so a builder can create the scene in order; `None`
/// means the node is the scene root.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub enum NodeSpec {
    /// A plain `Node2D`.
    #[serde(rename = "node2d")]
    Node2D {
        /// Node name, unique among its siblings.
        name: String,
        /// Parent index, or `None` for the scene root.
        parent: Option<usize>,
        /// Local transform.
        transform: Transform,
        /// Rendering order relative to the node's siblings.
        z: i32,
        /// Script resource attached to the node.
        script: Option<String>,
        /// Engine properties and metadata the node carries.
        properties: IndexMap<String, Scalar>,
    },
    /// A `Sprite2D` drawing one asset.
    #[serde(rename = "sprite2d")]
    Sprite2D {
        /// Node name, unique among its siblings.
        name: String,
        /// Parent index.
        parent: usize,
        /// Texture resource the sprite draws.
        texture: String,
        /// Local transform: the asset's placement and its raster scale.
        transform: Transform,
        /// The authored Flash color transform, kept for the runtime shader.
        color: Color,
        /// A material the node carries, when the compiler asked for one.
        material: Option<MaterialSpec>,
        /// Engine properties and metadata the node carries.
        properties: IndexMap<String, Scalar>,
    },
    /// A `CanvasGroup`, which composites its subtree as one layer.
    CanvasGroup {
        /// Node name, unique among its siblings.
        name: String,
        /// Parent index.
        parent: usize,
        /// Local transform.
        transform: Transform,
        /// Engine properties and metadata the node carries.
        properties: IndexMap<String, Scalar>,
    },
    /// A `Polygon2D` drawing one filled polygon as native geometry.
    ///
    /// A polygon node carries one outline and one fill color; a tiling adds
    /// per-vertex colors and the index lists of the several outlines it draws, so
    /// one node can carry every solid rectangle of one asset. Both are empty for
    /// an outline that is one polygon of one color, which is what the recorded
    /// per-vertex colors and outline lists are checked against instead.
    #[serde(rename = "polygon2d")]
    Polygon2D {
        /// Node name, unique among its siblings.
        name: String,
        /// Parent index.
        parent: usize,
        /// The polygon's points, in the node's own space, in order.
        points: Vec<[f64; 2]>,
        /// The fill color, straight RGBA in `0..=1`.
        color: [f64; 4],
        /// One color per point, when the outlines carry their own fills.
        #[serde(default)]
        vertex_colors: Vec<[f64; 4]>,
        /// The index lists of the separate outlines `points` holds, when it
        /// holds more than one.
        #[serde(default)]
        polygons: Vec<Vec<i32>>,
        /// Local transform.
        transform: Transform,
        /// Engine properties and metadata the node carries.
        properties: IndexMap<String, Scalar>,
    },
}

impl NodeSpec {
    /// Returns the node's name.
    pub fn name(&self) -> &str {
        match self {
            Self::Node2D { name, .. }
            | Self::Sprite2D { name, .. }
            | Self::CanvasGroup { name, .. }
            | Self::Polygon2D { name, .. } => name,
        }
    }

    /// Returns the node's parent index, absent for the scene root.
    pub fn parent(&self) -> Option<usize> {
        match self {
            Self::Node2D { parent, .. } => *parent,
            Self::Sprite2D { parent, .. }
            | Self::CanvasGroup { parent, .. }
            | Self::Polygon2D { parent, .. } => Some(*parent),
        }
    }

    /// Returns the node's local transform.
    pub fn transform(&self) -> Transform {
        match self {
            Self::Node2D { transform, .. }
            | Self::Sprite2D { transform, .. }
            | Self::CanvasGroup { transform, .. }
            | Self::Polygon2D { transform, .. } => *transform,
        }
    }

    /// Returns the engine properties and metadata the node carries.
    pub fn properties(&self) -> &IndexMap<String, Scalar> {
        match self {
            Self::Node2D { properties, .. }
            | Self::Sprite2D { properties, .. }
            | Self::CanvasGroup { properties, .. }
            | Self::Polygon2D { properties, .. } => properties,
        }
    }
}

/// One texture a scene draws.
///
/// `svg` always holds the generated markup. A `Png` asset is the same markup
/// rasterised at `raster_scale` by the rasteriser the host resolved, because
/// the engine's own SVG importer does not implement filters, clip paths or
/// blend modes — unless it also carries `raster`, which is what a size pass
/// stored in its place. A `Webp` asset is always stored pixels.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AssetSpec {
    /// Content-addressed identity of the asset.
    pub key: String,
    /// Where the host materializes the asset, as a `res://` path.
    pub path: String,
    /// The form the asset is materialized in.
    pub format: AssetFormat,
    /// The scalable markup the asset holds.
    pub svg: String,
    /// The stored pixels the asset is materialized as, base64 encoded.
    ///
    /// The bytes are exactly the ones the delivery publishes, so the texture a
    /// barrier measures and the texture a scene draws are the same file. They
    /// are encoded because the job is JSON, and decoding them is a transport
    /// step, not a codec.
    pub raster: Option<String>,
    /// Bounds of the drawn artwork, as `[min_x, min_y, width, height]`.
    pub bounds: [f64; 4],
    /// The scale the texture is drawn at.
    pub raster_scale: f64,
    /// The one color a coverage plane is drawn in, when the asset is one.
    ///
    /// The engine needs it for the same reason the delivery does: the pixels are
    /// coverage, not color, and the sprite that draws them carries the color it
    /// is drawn in. An asset that is not a coverage plane carries none.
    #[serde(default)]
    pub coverage_color: Option<[f64; 4]>,
    /// The imported-texture compression a refinement pass accepted for the asset.
    ///
    /// The host seeds the asset's import sidecar with these settings before the
    /// export's import pass, so the texture is imported compressed, and the
    /// sidecar the engine writes afterwards is the one the delivery publishes
    /// beside the texture. Absent for a texture no trial accepted.
    #[serde(default)]
    pub compression: Option<ImportSettings>,
}

/// The form one asset is materialized in.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetFormat {
    /// Scalable markup, imported by the engine itself.
    Svg,
    /// Rasterised markup, imported as a ready bitmap.
    Png,
    /// Lossless WebP, imported as a ready bitmap.
    Webp,
}

impl AssetFormat {
    /// Returns the asset's file extension.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }
}

/// A material a node carries.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialSpec {
    /// Shader resource the material instantiates.
    pub shader: String,
    /// Shader parameters the material sets.
    pub uniforms: IndexMap<String, Scalar>,
}

/// An affine transform as `[a, b, c, d, tx, ty]`.
///
/// The coefficients are the source's own order, so `b` is the x-axis y
/// component and `c` is the y-axis x component.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Transform(pub [f64; 6]);

impl Transform {
    /// A transform that leaves everything where it is.
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// Returns the identity transform.
    pub fn identity() -> Self {
        Self::IDENTITY
    }
}

/// An authored Flash color transform.
///
/// The first four numbers are RGBA multipliers and the last four are RGBA
/// additions normalized to `-1..=1`, which is what the delivered runtime
/// shaders take.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Color(pub [f64; 8]);

impl Color {
    /// A color transform that changes nothing.
    pub const IDENTITY: Self = Self([1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);

    /// Returns the identity color transform.
    pub fn identity() -> Self {
        Self::IDENTITY
    }
}

/// One typed value a node property or meta carries.
///
/// The variant is the value's engine type, so a rectangle is never confused
/// with four numbers and an integer list is never widened into floats.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(
    deny_unknown_fields,
    tag = "kind",
    content = "value",
    rename_all = "snake_case"
)]
pub enum Scalar {
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    Integer(i64),
    /// A real number.
    Number(f64),
    /// A string.
    Text(String),
    /// A list of signed integers.
    IntegerList(Vec<i64>),
    /// A list of real numbers.
    NumberList(Vec<f64>),
    /// A `Rect2`, as `[x, y, width, height]`.
    Rect([f64; 4]),
    /// A dictionary of values, ordered by key.
    Map(BTreeMap<String, Scalar>),
}
