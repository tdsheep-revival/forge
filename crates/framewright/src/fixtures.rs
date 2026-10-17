//! Synthetic FWS/CWS builders for tests and examples.
//!
//! These builders write real SWF tag streams — bit-packed shape records,
//! gradients, placements and sprite timelines — so a test can drive the loader
//! and the renderers through inputs it controls completely, without a corpus
//! asset ever appearing in the repository.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

/// An RGBA color literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel.
    pub a: u8,
}

impl Rgba {
    /// An opaque color.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

/// A placement or gradient transform in user units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// Scale along x.
    pub a: f32,
    /// Skew of the x axis.
    pub b: f32,
    /// Skew of the y axis.
    pub c: f32,
    /// Scale along y.
    pub d: f32,
    /// Horizontal translation.
    pub tx: f32,
    /// Vertical translation.
    pub ty: f32,
}

impl Transform {
    /// The identity transform.
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// A translation.
    pub const fn translate(tx: f32, ty: f32) -> Self {
        Self {
            tx,
            ty,
            ..Self::IDENTITY
        }
    }

    /// A scale.
    pub const fn scale(a: f32, d: f32) -> Self {
        Self {
            a,
            d,
            ..Self::IDENTITY
        }
    }
}

/// A color transform literal, in the source's own conventions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorTransformSpec {
    /// Channel multipliers in RGBA order.
    pub multiply: [f32; 4],
    /// Channel additions in RGBA order, in 8-bit units.
    pub offset: [f32; 4],
}

impl ColorTransformSpec {
    /// A transform that darkens every channel by half.
    pub const HALF: Self = Self {
        multiply: [0.5; 4],
        offset: [0.0; 4],
    };
}

/// A gradient spread mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    /// Clamp to the end stops.
    Pad,
    /// Mirror the gradient.
    Reflect,
    /// Repeat the gradient.
    Repeat,
}

/// A gradient interpolation mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    /// Interpolate in sRGB.
    Rgb,
    /// Interpolate in linear RGB.
    LinearRgb,
}

/// A fill style of a fixture shape.
#[derive(Clone, Debug, PartialEq)]
pub enum FillSpec {
    /// A solid color.
    Solid(Rgba),
    /// A linear gradient.
    Linear {
        /// Gradient transform.
        transform: Transform,
        /// Spread mode.
        spread: Spread,
        /// Interpolation mode.
        interpolation: Interpolation,
        /// Gradient stops as `(ratio, color)`.
        stops: Vec<(u8, Rgba)>,
    },
    /// A radial gradient.
    Radial {
        /// Gradient transform.
        transform: Transform,
        /// Spread mode.
        spread: Spread,
        /// Interpolation mode.
        interpolation: Interpolation,
        /// Gradient stops as `(ratio, color)`.
        stops: Vec<(u8, Rgba)>,
    },
    /// A focal radial gradient.
    Focal {
        /// Gradient transform.
        transform: Transform,
        /// Spread mode.
        spread: Spread,
        /// Interpolation mode.
        interpolation: Interpolation,
        /// Gradient stops as `(ratio, color)`.
        stops: Vec<(u8, Rgba)>,
        /// Focal point along the gradient axis.
        focal_point: f32,
    },
    /// A bitmap fill, which the converter rejects.
    Bitmap {
        /// Bitmap character the fill samples.
        character: u16,
        /// Whether the bitmap repeats.
        repeating: bool,
        /// Whether the bitmap is smoothed.
        smoothed: bool,
    },
}

/// A stroke line cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    /// Round cap.
    Round,
    /// No cap.
    None,
    /// Square cap.
    Square,
}

/// A stroke line join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    /// Round join.
    Round,
    /// Bevel join.
    Bevel,
    /// Miter join with a miter limit.
    Miter,
}

/// A stroke style of a fixture shape.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeSpec {
    /// Stroke width in user units.
    pub width: f32,
    /// Stroke color.
    pub color: Rgba,
    /// Start cap.
    pub start_cap: Cap,
    /// End cap.
    pub end_cap: Cap,
    /// Join style.
    pub join: Join,
    /// Miter limit, used only by the miter join.
    pub miter_limit: f32,
    /// Whether the stroke scales horizontally.
    pub scale_x: bool,
    /// Whether the stroke scales vertically.
    pub scale_y: bool,
    /// Whether the stroke is pixel-hinted.
    pub hinting: bool,
    /// Whether the path may be closed by the renderer.
    pub close: bool,
}

impl StrokeSpec {
    /// A plain stroke of the given width and color.
    pub fn new(width: f32, color: Rgba) -> Self {
        Self {
            width,
            color,
            start_cap: Cap::Round,
            end_cap: Cap::Round,
            join: Join::Round,
            miter_limit: 3.0,
            scale_x: true,
            scale_y: true,
            hinting: false,
            close: true,
        }
    }
}

/// One drawing operation inside a subpath.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathOp {
    /// Moves the pen.
    Move {
        /// Horizontal position.
        x: f32,
        /// Vertical position.
        y: f32,
    },
    /// Draws a straight line.
    Line {
        /// Horizontal position.
        x: f32,
        /// Vertical position.
        y: f32,
    },
    /// Draws a quadratic curve.
    Curve {
        /// Control point x.
        cx: f32,
        /// Control point y.
        cy: f32,
        /// Anchor x.
        x: f32,
        /// Anchor y.
        y: f32,
    },
}

/// A subpath: one closed outline painted with one fill and/or one stroke.
///
/// Indices are 1-based within the layer that owns the subpath, matching the
/// source's style indexing.
#[derive(Clone, Debug, PartialEq)]
pub struct SubPath {
    /// Fill style index, when the subpath is filled.
    pub fill: Option<u16>,
    /// Stroke style index, when the subpath is stroked.
    pub stroke: Option<u16>,
    /// The outline, in order.
    pub ops: Vec<PathOp>,
}

/// One drawing layer: a style list plus the subpaths drawn with it.
///
/// Each layer is a `new_styles` boundary in the encoded shape, which is also
/// the boundary the renderer flushes a drawing layer at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layer {
    /// Fill styles of this layer.
    pub fills: Vec<FillSpec>,
    /// Stroke styles of this layer.
    pub strokes: Vec<StrokeSpec>,
    /// Subpaths drawn with this layer's styles.
    pub subpaths: Vec<SubPath>,
}

/// A complete shape drawing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawing {
    /// Drawing layers in source order.
    pub layers: Vec<Layer>,
    /// Whether the shape asks for the non-zero winding rule.
    pub nonzero_winding: bool,
}

impl Drawing {
    /// Creates a drawing from its layers.
    pub fn new(layers: Vec<Layer>) -> Self {
        Self {
            layers,
            nonzero_winding: false,
        }
    }

    /// Switches the drawing to the non-zero winding rule.
    pub fn with_nonzero_winding(mut self) -> Self {
        self.nonzero_winding = true;
        self
    }

    /// Creates a drawing with one solid-filled rectangle.
    pub fn solid_rect(color: Rgba, x: f32, y: f32, width: f32, height: f32) -> Self {
        let layer = Layer {
            fills: vec![FillSpec::Solid(color)],
            strokes: Vec::new(),
            subpaths: vec![SubPath {
                fill: Some(1),
                stroke: None,
                ops: rectangle_ops(x, y, width, height),
            }],
        };
        Self {
            layers: vec![layer],
            nonzero_winding: false,
        }
    }

    /// Returns the shape bounds in twips.
    fn bounds_twips(&self) -> [i32; 4] {
        let mut bounds: Option<[i32; 4]> = None;
        for layer in &self.layers {
            for subpath in &layer.subpaths {
                for op in &subpath.ops {
                    let (x, y) = match *op {
                        PathOp::Move { x, y } | PathOp::Line { x, y } => (x, y),
                        PathOp::Curve { x, y, .. } => (x, y),
                    };
                    let x = twips(x);
                    let y = twips(y);
                    bounds = Some(match bounds {
                        Some([x_min, y_min, x_max, y_max]) => {
                            [x_min.min(x), y_min.min(y), x_max.max(x), y_max.max(y)]
                        }
                        None => [x, y, x, y],
                    });
                }
            }
        }
        bounds.unwrap_or([0, 0, 0, 0])
    }
}

/// The corners of a rectangle, in drawing order.
pub fn rectangle_ops(x: f32, y: f32, width: f32, height: f32) -> Vec<PathOp> {
    vec![
        PathOp::Move { x, y },
        PathOp::Line { x: x + width, y },
        PathOp::Line {
            x: x + width,
            y: y + height,
        },
        PathOp::Line { x, y: y + height },
        PathOp::Line { x, y },
    ]
}

/// A list of tags, ready to be placed in a movie or a sprite.
#[derive(Clone, Debug, Default)]
pub struct TagList {
    bytes: Vec<u8>,
}

impl TagList {
    /// Creates an empty tag list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a `DefineShape4` for the given drawing.
    pub fn shape(&mut self, id: u16, drawing: &Drawing) -> &mut Self {
        let body = encode_shape(id, drawing);
        self.push(TAG_DEFINE_SHAPE4, &body)
    }

    /// Appends a `DefineMorphShape`, which the converter rejects.
    pub fn morph_shape(&mut self, id: u16) -> &mut Self {
        let body = encode_morph_shape(id, 1);
        self.push(TAG_DEFINE_MORPH_SHAPE, &body)
    }

    /// Appends a `DefineMorphShape2`, which the converter rejects.
    pub fn morph_shape_2(&mut self, id: u16) -> &mut Self {
        let body = encode_morph_shape(id, 2);
        self.push(TAG_DEFINE_MORPH_SHAPE_2, &body)
    }

    /// Appends a `DefineSprite` holding a nested tag list.
    pub fn sprite(&mut self, id: u16, declared_frames: u16, tags: &TagList) -> &mut Self {
        let mut body = Vec::new();
        body.extend_from_slice(&id.to_le_bytes());
        body.extend_from_slice(&declared_frames.to_le_bytes());
        body.extend_from_slice(&tags.bytes);
        body.extend_from_slice(&[0, 0]);
        self.push(TAG_DEFINE_SPRITE, &body)
    }

    /// Appends a `PlaceObject2` that creates an instance.
    pub fn place(&mut self, depth: u16, character: u16) -> &mut Self {
        self.place_object_2(Place2Spec {
            depth,
            character: Some(character),
            move_flag: false,
            matrix: None,
            color_transform: None,
            name: None,
            clip_depth: None,
        })
    }

    /// Appends a `PlaceObject2` that creates an instance with a transform.
    pub fn place_transformed(
        &mut self,
        depth: u16,
        character: u16,
        transform: Transform,
    ) -> &mut Self {
        self.place_object_2(Place2Spec {
            depth,
            character: Some(character),
            move_flag: false,
            matrix: Some(transform),
            color_transform: None,
            name: None,
            clip_depth: None,
        })
    }

    /// Appends a `PlaceObject2` that creates an instance with a color transform.
    pub fn place_tinted(
        &mut self,
        depth: u16,
        character: u16,
        color_transform: ColorTransformSpec,
    ) -> &mut Self {
        self.place_object_2(Place2Spec {
            depth,
            character: Some(character),
            move_flag: false,
            matrix: None,
            color_transform: Some(color_transform),
            name: None,
            clip_depth: None,
        })
    }

    /// Appends a `PlaceObject3` that creates a hidden instance.
    pub fn place_hidden(&mut self, depth: u16, character: u16) -> &mut Self {
        let mut body = Vec::new();
        let mut flags = BitWriter::default();
        flags.push_bits(u32::from(PLACE2_HAS_CHARACTER), 8);
        flags.push_bits(u32::from(PLACE3_HAS_VISIBLE), 8);
        body.extend_from_slice(&flags.finish());
        body.extend_from_slice(&depth.to_le_bytes());
        body.extend_from_slice(&character.to_le_bytes());
        body.push(0); // Visible is false.
        self.push(TAG_PLACE_OBJECT_3, &body)
    }

    /// Appends a `PlaceObject3` that creates an instance with a blur filter.
    pub fn place_blurred(&mut self, depth: u16, character: u16, blur: f32) -> &mut Self {
        let mut body = Vec::new();
        let mut flags = BitWriter::default();
        flags.push_bits(u32::from(PLACE2_HAS_CHARACTER), 8);
        flags.push_bits(u32::from(PLACE3_HAS_FILTER_LIST), 8);
        body.extend_from_slice(&flags.finish());
        body.extend_from_slice(&depth.to_le_bytes());
        body.extend_from_slice(&character.to_le_bytes());
        body.push(1); // One filter.
        body.push(1); // Blur.
        body.extend_from_slice(&fixed16(blur).to_le_bytes());
        body.extend_from_slice(&fixed16(blur).to_le_bytes());
        body.push(1 << 3); // One pass.
        self.push(TAG_PLACE_OBJECT_3, &body)
    }

    /// Appends a `PlaceObject2` that updates an existing instance in place.
    pub fn update_transform(&mut self, depth: u16, transform: Transform) -> &mut Self {
        self.place_object_2(Place2Spec {
            depth,
            character: None,
            move_flag: true,
            matrix: Some(transform),
            color_transform: None,
            name: None,
            clip_depth: None,
        })
    }

    /// Appends a `PlaceObject2` that replaces the instance at a depth.
    pub fn replace(&mut self, depth: u16, character: u16) -> &mut Self {
        self.place_object_2(Place2Spec {
            depth,
            character: Some(character),
            move_flag: true,
            matrix: None,
            color_transform: None,
            name: None,
            clip_depth: None,
        })
    }

    /// Appends a `PlaceObject2` with an instance name and mask depth.
    pub fn place_masked(&mut self, depth: u16, character: u16, clip_depth: u16) -> &mut Self {
        self.place_object_2(Place2Spec {
            depth,
            character: Some(character),
            move_flag: false,
            matrix: None,
            color_transform: None,
            name: Some("instance".to_string()),
            clip_depth: Some(clip_depth),
        })
    }

    /// Appends a `RemoveObject2`.
    pub fn remove(&mut self, depth: u16) -> &mut Self {
        self.push(TAG_REMOVE_OBJECT_2, &depth.to_le_bytes())
    }

    /// Appends a `ShowFrame`.
    pub fn show_frame(&mut self) -> &mut Self {
        self.push(TAG_SHOW_FRAME, &[])
    }

    /// Appends a `FrameLabel`.
    pub fn frame_label(&mut self, label: &str) -> &mut Self {
        let mut body = label.as_bytes().to_vec();
        body.push(0);
        self.push(TAG_FRAME_LABEL, &body)
    }

    /// Appends a `SymbolClass` export for a character.
    pub fn export(&mut self, character: u16, name: &str) -> &mut Self {
        let mut body = Vec::new();
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&character.to_le_bytes());
        body.extend_from_slice(name.as_bytes());
        body.push(0);
        self.push(TAG_SYMBOL_CLASS, &body)
    }

    /// Appends a `DoABC2` tag carrying an ABC payload.
    pub fn do_abc(&mut self, bytes: &[u8]) -> &mut Self {
        let mut body = Vec::new();
        body.extend_from_slice(&1u32.to_le_bytes()); // Lazy initialization.
        body.extend_from_slice(b"fixture\0");
        body.extend_from_slice(bytes);
        self.push(TAG_DO_ABC_2, &body)
    }

    /// Appends a `SetBackgroundColor`.
    pub fn background(&mut self, color: Rgba) -> &mut Self {
        self.push(TAG_SET_BACKGROUND_COLOR, &[color.r, color.g, color.b])
    }

    /// Appends a tag with a raw body.
    pub fn raw(&mut self, code: u16, body: &[u8]) -> &mut Self {
        self.push(code, body)
    }

    /// Returns the encoded tag stream.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    fn place_object_2(&mut self, spec: Place2Spec) -> &mut Self {
        let mut body = Vec::new();
        let mut flags = 0u8;
        if spec.move_flag {
            flags |= PLACE2_MOVE;
        }
        if spec.character.is_some() {
            flags |= PLACE2_HAS_CHARACTER;
        }
        if spec.matrix.is_some() {
            flags |= PLACE2_HAS_MATRIX;
        }
        if spec.color_transform.is_some() {
            flags |= PLACE2_HAS_COLOR_TRANSFORM;
        }
        if spec.name.is_some() {
            flags |= PLACE2_HAS_NAME;
        }
        if spec.clip_depth.is_some() {
            flags |= PLACE2_HAS_CLIP_DEPTH;
        }
        body.push(flags);
        body.extend_from_slice(&spec.depth.to_le_bytes());
        if let Some(character) = spec.character {
            body.extend_from_slice(&character.to_le_bytes());
        }
        if let Some(transform) = spec.matrix {
            body.extend_from_slice(&encode_matrix(&transform));
        }
        if let Some(color_transform) = spec.color_transform {
            body.extend_from_slice(&encode_color_transform(&color_transform));
        }
        if let Some(name) = spec.name {
            body.extend_from_slice(name.as_bytes());
            body.push(0);
        }
        if let Some(clip_depth) = spec.clip_depth {
            body.extend_from_slice(&clip_depth.to_le_bytes());
        }
        self.push(TAG_PLACE_OBJECT_2, &body)
    }

    fn push(&mut self, code: u16, body: &[u8]) -> &mut Self {
        let length = u32::try_from(body.len()).expect("fixture tag bodies are small");
        if length < 0x3f {
            let header = (code << 6) | length as u16;
            self.bytes.extend_from_slice(&header.to_le_bytes());
        } else {
            let header = (code << 6) | 0x3f;
            self.bytes.extend_from_slice(&header.to_le_bytes());
            self.bytes.extend_from_slice(&length.to_le_bytes());
        }
        self.bytes.extend_from_slice(body);
        self
    }
}

/// A complete movie file.
#[derive(Clone, Debug)]
pub struct Movie {
    version: u8,
    stage: [f32; 4],
    frame_rate_bits: u16,
    frame_count: u16,
    tags: TagList,
}

impl Default for Movie {
    fn default() -> Self {
        Self::new()
    }
}

impl Movie {
    /// Creates a movie with a 320x240 stage at 24 frames per second.
    pub fn new() -> Self {
        Self {
            version: 10,
            stage: [0.0, 0.0, 320.0, 240.0],
            frame_rate_bits: fixed8(24.0),
            frame_count: 1,
            tags: TagList::new(),
        }
    }

    /// Sets the SWF version.
    pub fn version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Sets the stage bounds in user units.
    pub fn stage(mut self, x_min: f32, y_min: f32, x_max: f32, y_max: f32) -> Self {
        self.stage = [x_min, y_min, x_max, y_max];
        self
    }

    /// Sets the authored frame rate as an 8.8 fixed-point value.
    pub fn frame_rate_bits(mut self, bits: u16) -> Self {
        self.frame_rate_bits = bits;
        self
    }

    /// Sets the declared frame count.
    pub fn frame_count(mut self, count: u16) -> Self {
        self.frame_count = count;
        self
    }

    /// Appends a tag list.
    pub fn tags(mut self, tags: &TagList) -> Self {
        self.tags.bytes.extend_from_slice(&tags.to_bytes());
        self
    }

    /// Encodes the movie as an uncompressed `FWS` file.
    pub fn build_fws(&self) -> Vec<u8> {
        let mut body = BitWriter::default();
        write_rect(&mut body, rect_fields(self.stage.map(twips)));
        body.u16(self.frame_rate_bits);
        body.u16(self.frame_count);
        let mut bytes = body.finish();
        bytes.extend_from_slice(&self.tags.bytes);
        bytes.extend_from_slice(&[0, 0]); // End.

        let mut file = Vec::with_capacity(8 + bytes.len());
        file.extend_from_slice(b"FWS");
        file.push(self.version);
        file.extend_from_slice(&((8 + bytes.len()) as u32).to_le_bytes());
        file.extend_from_slice(&bytes);
        file
    }

    /// Encodes the movie as a zlib-compressed `CWS` file.
    pub fn build_cws(&self) -> Vec<u8> {
        let fws = self.build_fws();
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&fws[8..])
            .expect("in-memory zlib compression cannot fail");
        let payload = encoder
            .finish()
            .expect("in-memory zlib compression cannot fail");

        let mut file = Vec::with_capacity(8 + payload.len());
        file.extend_from_slice(b"CWS");
        file.push(self.version);
        file.extend_from_slice(&(fws.len() as u32).to_le_bytes());
        file.extend_from_slice(&payload);
        file
    }
}

/// A placement record being encoded.
struct Place2Spec {
    depth: u16,
    character: Option<u16>,
    move_flag: bool,
    matrix: Option<Transform>,
    color_transform: Option<ColorTransformSpec>,
    name: Option<String>,
    clip_depth: Option<u16>,
}

const TAG_SHOW_FRAME: u16 = 1;
const TAG_SET_BACKGROUND_COLOR: u16 = 9;
const TAG_PLACE_OBJECT_2: u16 = 26;
const TAG_REMOVE_OBJECT_2: u16 = 28;
const TAG_DEFINE_SPRITE: u16 = 39;
const TAG_FRAME_LABEL: u16 = 43;
const TAG_DEFINE_MORPH_SHAPE: u16 = 46;
const TAG_DEFINE_MORPH_SHAPE_2: u16 = 84;
const TAG_PLACE_OBJECT_3: u16 = 70;
const TAG_DO_ABC_2: u16 = 82;
const TAG_SYMBOL_CLASS: u16 = 76;
const TAG_DEFINE_SHAPE4: u16 = 83;

const PLACE2_MOVE: u8 = 1 << 0;
const PLACE2_HAS_CHARACTER: u8 = 1 << 1;
const PLACE2_HAS_MATRIX: u8 = 1 << 2;
const PLACE2_HAS_COLOR_TRANSFORM: u8 = 1 << 3;
const PLACE2_HAS_NAME: u8 = 1 << 5;
const PLACE2_HAS_CLIP_DEPTH: u8 = 1 << 6;
const PLACE3_HAS_FILTER_LIST: u8 = 1 << 0;
const PLACE3_HAS_VISIBLE: u8 = 1 << 5;

const SHAPE_RECORD_MOVE_TO: u32 = 1 << 0;
const SHAPE_RECORD_FILL_STYLE_1: u32 = 1 << 2;
const SHAPE_RECORD_LINE_STYLE: u32 = 1 << 3;
const SHAPE_RECORD_NEW_STYLES: u32 = 1 << 4;

/// Converts user units to twips.
fn twips(value: f32) -> i32 {
    (f64::from(value) * 20.0).round() as i32
}

/// Converts a float to an 8.8 fixed-point value.
fn fixed8(value: f32) -> u16 {
    (value * 256.0).round() as i16 as u16
}

/// Converts a float to a 16.16 fixed-point value.
fn fixed16(value: f32) -> u32 {
    (f64::from(value) * 65536.0).round() as i32 as u32
}

/// A bit-level writer for the source's bit-packed records.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    current: u8,
    filled: u8,
}

impl BitWriter {
    fn bit(&mut self, value: bool) {
        self.push_bits(u32::from(value), 1);
    }

    fn push_bits(&mut self, value: u32, count: u8) {
        for index in (0..count).rev() {
            let bit = ((value >> index) & 1) as u8;
            self.current = (self.current << 1) | bit;
            self.filled += 1;
            if self.filled == 8 {
                self.bytes.push(self.current);
                self.current = 0;
                self.filled = 0;
            }
        }
    }

    fn signed(&mut self, value: i32, count: u8) {
        let mask = if count >= 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        self.push_bits((value as u32) & mask, count);
    }

    fn align(&mut self) {
        if self.filled != 0 {
            let remaining = 8 - self.filled;
            self.push_bits(0, remaining);
        }
    }

    fn u8(&mut self, value: u8) {
        self.align();
        self.bytes.push(value);
    }

    fn u16(&mut self, value: u16) {
        self.align();
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.align();
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.align();
        self.bytes.extend_from_slice(bytes);
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.bytes
    }
}

/// Reorders `[x_min, y_min, x_max, y_max]` into the source's
/// `[x_min, x_max, y_min, y_max]` field order.
fn rect_fields(bounds: [i32; 4]) -> [i32; 4] {
    [bounds[0], bounds[2], bounds[1], bounds[3]]
}

/// Writes a rectangle in twips, in field order.
fn write_rect(writer: &mut BitWriter, corners: [i32; 4]) {
    let bits = corners
        .iter()
        .map(|value| signed_bits(*value))
        .max()
        .unwrap_or(1)
        .max(1);
    writer.push_bits(u32::from(bits), 5);
    for value in corners {
        writer.signed(value, bits);
    }
    writer.align();
}

/// Returns the number of bits needed to store a signed value.
fn signed_bits(value: i32) -> u8 {
    let magnitude = value.unsigned_abs();
    let mut bits = 1;
    while bits < 31 && magnitude > (1u32 << (bits - 1)) - 1 {
        bits += 1;
    }
    bits
}

/// Encodes a transform as a source matrix.
fn encode_matrix(transform: &Transform) -> Vec<u8> {
    let mut writer = BitWriter::default();
    let scale_x = fixed16(transform.a) as i32;
    let scale_y = fixed16(transform.d) as i32;
    let rotate_0 = fixed16(transform.b) as i32;
    let rotate_1 = fixed16(transform.c) as i32;

    let has_scale = scale_x != 0x10000 || scale_y != 0x10000;
    writer.bit(has_scale);
    if has_scale {
        let bits = signed_bits(scale_x).max(signed_bits(scale_y));
        writer.push_bits(u32::from(bits), 5);
        writer.signed(scale_x, bits);
        writer.signed(scale_y, bits);
    }

    let has_rotate = rotate_0 != 0 || rotate_1 != 0;
    writer.bit(has_rotate);
    if has_rotate {
        let bits = signed_bits(rotate_0).max(signed_bits(rotate_1));
        writer.push_bits(u32::from(bits), 5);
        writer.signed(rotate_0, bits);
        writer.signed(rotate_1, bits);
    }

    let tx = twips(transform.tx);
    let ty = twips(transform.ty);
    let bits = signed_bits(tx).max(signed_bits(ty)).max(1);
    writer.push_bits(u32::from(bits), 5);
    writer.signed(tx, bits);
    writer.signed(ty, bits);
    writer.finish()
}

/// Encodes a color transform with alpha.
fn encode_color_transform(color_transform: &ColorTransformSpec) -> Vec<u8> {
    let mut writer = BitWriter::default();
    let multiply: Vec<i32> = color_transform
        .multiply
        .iter()
        .map(|value| (value * 256.0).round() as i32)
        .collect();
    let offset: Vec<i32> = color_transform
        .offset
        .iter()
        .map(|value| value.round() as i32)
        .collect();
    let mut bits = 1u8;
    for value in multiply.iter().chain(offset.iter()) {
        bits = bits.max(signed_bits(*value));
    }
    writer.bit(true);
    writer.bit(true);
    writer.push_bits(u32::from(bits), 4);
    for value in &multiply {
        writer.signed(*value, bits);
    }
    for value in &offset {
        writer.signed(*value, bits);
    }
    writer.finish()
}

/// Encodes one shape tag body.
fn encode_shape(id: u16, drawing: &Drawing) -> Vec<u8> {
    let bounds = rect_fields(drawing.bounds_twips());
    let mut writer = BitWriter::default();
    writer.u16(id);
    write_rect(&mut writer, bounds);
    write_rect(&mut writer, bounds);
    // No scaling-stroke flags; the winding rule is the drawing's own.
    writer.u8(if drawing.nonzero_winding { 0b100 } else { 0 });
    encode_shape_body(&mut writer, drawing);
    writer.finish()
}

/// Encodes the style lists and shape records of a shape.
fn encode_shape_body(writer: &mut BitWriter, drawing: &Drawing) {
    if drawing.layers.is_empty() {
        write_shape_styles(writer, &Layer::default());
    }
    for (index, layer) in drawing.layers.iter().enumerate() {
        let (fill_bits, line_bits) = if index == 0 {
            write_shape_styles(writer, layer)
        } else {
            writer.bit(false);
            writer.push_bits(SHAPE_RECORD_NEW_STYLES, 5);
            writer.align();
            write_shape_styles(writer, layer)
        };
        write_layer_records(writer, layer, fill_bits, line_bits);
    }
    // EndShapeRecord.
    writer.bit(false);
    writer.push_bits(0, 5);
}

/// Writes a layer's style lists and returns the index widths that follow.
fn write_shape_styles(writer: &mut BitWriter, layer: &Layer) -> (u8, u8) {
    writer.u8(u8::try_from(layer.fills.len()).expect("a fixture layer has few fills"));
    for fill in &layer.fills {
        write_fill_style(writer, fill);
    }
    writer.u8(u8::try_from(layer.strokes.len()).expect("a fixture layer has few strokes"));
    for stroke in &layer.strokes {
        write_stroke_style(writer, stroke);
    }
    let fill_bits = index_bits(layer.fills.len());
    let line_bits = index_bits(layer.strokes.len());
    writer.u8((fill_bits << 4) | line_bits);
    (fill_bits, line_bits)
}

/// Returns the number of bits needed to index `count` styles.
fn index_bits(count: usize) -> u8 {
    let mut bits = 1;
    while (1usize << bits) <= count {
        bits += 1;
    }
    bits.min(15)
}

/// Writes one fill style.
fn write_fill_style(writer: &mut BitWriter, fill: &FillSpec) {
    match fill {
        FillSpec::Solid(color) => {
            writer.u8(0x00);
            writer.raw(&[color.r, color.g, color.b, color.a]);
        }
        FillSpec::Linear {
            transform,
            spread,
            interpolation,
            stops,
        } => {
            writer.u8(0x10);
            write_gradient(writer, transform, *spread, *interpolation, stops);
        }
        FillSpec::Radial {
            transform,
            spread,
            interpolation,
            stops,
        } => {
            writer.u8(0x12);
            write_gradient(writer, transform, *spread, *interpolation, stops);
        }
        FillSpec::Focal {
            transform,
            spread,
            interpolation,
            stops,
            focal_point,
        } => {
            writer.u8(0x13);
            write_gradient(writer, transform, *spread, *interpolation, stops);
            writer.u16(fixed8(*focal_point));
        }
        FillSpec::Bitmap {
            character,
            repeating,
            smoothed,
        } => {
            let mut kind = 0x40;
            if !repeating {
                kind |= 0b01;
            }
            if !smoothed {
                kind |= 0b10;
            }
            writer.u8(kind);
            writer.u16(*character);
            writer.raw(&encode_matrix(&Transform::IDENTITY));
        }
    }
}

/// Writes a gradient record list.
fn write_gradient(
    writer: &mut BitWriter,
    transform: &Transform,
    spread: Spread,
    interpolation: Interpolation,
    stops: &[(u8, Rgba)],
) {
    writer.raw(&encode_matrix(transform));
    let spread = match spread {
        Spread::Pad => 0u8,
        Spread::Reflect => 1,
        Spread::Repeat => 2,
    };
    let interpolation = match interpolation {
        Interpolation::Rgb => 0u8,
        Interpolation::LinearRgb => 1,
    };
    let count = u8::try_from(stops.len()).expect("a fixture gradient has few stops");
    writer.u8((spread << 6) | (interpolation << 4) | count);
    for (ratio, color) in stops {
        writer.u8(*ratio);
        writer.raw(&[color.r, color.g, color.b, color.a]);
    }
}

/// Writes one stroke style.
fn write_stroke_style(writer: &mut BitWriter, stroke: &StrokeSpec) {
    writer.u16(u16::try_from(twips(stroke.width)).expect("a fixture stroke has a sane width"));
    let mut flags = 0u16;
    if !stroke.scale_y {
        flags |= 1 << 1;
    }
    if !stroke.scale_x {
        flags |= 1 << 2;
    }
    if !stroke.close {
        flags |= 1 << 10;
    }
    if stroke.hinting {
        flags |= 1 << 0;
    }
    flags |= match stroke.join {
        Join::Round => 0b00 << 4,
        Join::Bevel => 0b01 << 4,
        Join::Miter => 0b10 << 4,
    };
    flags |= match stroke.start_cap {
        Cap::Round => 0b00 << 6,
        Cap::None => 0b01 << 6,
        Cap::Square => 0b10 << 6,
    };
    flags |= match stroke.end_cap {
        Cap::Round => 0b00 << 8,
        Cap::None => 0b01 << 8,
        Cap::Square => 0b10 << 8,
    };
    writer.u16(flags);
    if stroke.join == Join::Miter {
        writer.u16(fixed8(stroke.miter_limit));
    }
    writer.raw(&[
        stroke.color.r,
        stroke.color.g,
        stroke.color.b,
        stroke.color.a,
    ]);
}

/// Writes the outline records of one layer.
fn write_layer_records(writer: &mut BitWriter, layer: &Layer, fill_bits: u8, line_bits: u8) {
    for subpath in &layer.subpaths {
        let first = subpath.ops.first().copied();
        let mut flags = 0u32;
        let mut cursor = (0i32, 0i32);
        if let Some(PathOp::Move { x, y }) = first {
            flags |= SHAPE_RECORD_MOVE_TO;
            cursor = (twips(x), twips(y));
        }
        if subpath.fill.is_some() {
            flags |= SHAPE_RECORD_FILL_STYLE_1;
        }
        if subpath.stroke.is_some() {
            flags |= SHAPE_RECORD_LINE_STYLE;
        }
        writer.bit(false);
        writer.push_bits(flags, 5);
        if let Some(PathOp::Move { x, y }) = first {
            let bits = signed_bits(twips(x)).max(signed_bits(twips(y))).max(1);
            writer.push_bits(u32::from(bits), 5);
            writer.signed(twips(x), bits);
            writer.signed(twips(y), bits);
        }
        if let Some(fill) = subpath.fill {
            writer.push_bits(u32::from(fill), fill_bits);
        }
        if let Some(stroke) = subpath.stroke {
            writer.push_bits(u32::from(stroke), line_bits);
        }
        for op in subpath
            .ops
            .iter()
            .skip(usize::from(matches!(first, Some(PathOp::Move { .. }))))
        {
            match *op {
                PathOp::Move { x, y } => {
                    let bits = signed_bits(twips(x) - cursor.0)
                        .max(signed_bits(twips(y) - cursor.1))
                        .max(1);
                    writer.bit(false);
                    writer.push_bits(SHAPE_RECORD_MOVE_TO, 5);
                    writer.push_bits(u32::from(bits), 5);
                    writer.signed(twips(x), bits);
                    writer.signed(twips(y), bits);
                    cursor = (twips(x), twips(y));
                }
                PathOp::Line { x, y } => {
                    write_edge(writer, twips(x) - cursor.0, twips(y) - cursor.1);
                    cursor = (twips(x), twips(y));
                }
                PathOp::Curve { cx, cy, x, y } => {
                    // The source stores the control delta relative to the pen
                    // and the anchor delta relative to the control point.
                    write_curve(
                        writer,
                        twips(cx) - cursor.0,
                        twips(cy) - cursor.1,
                        twips(x) - twips(cx),
                        twips(y) - twips(cy),
                    );
                    cursor = (twips(x), twips(y));
                }
            }
        }
    }
}

/// Writes a straight edge relative to the pen.
fn write_edge(writer: &mut BitWriter, delta_x: i32, delta_y: i32) {
    let bits = signed_bits(delta_x).max(signed_bits(delta_y)).max(1);
    writer.bit(true);
    writer.bit(true);
    writer.push_bits(u32::from(bits - 2), 4);
    writer.bit(true); // General line: both deltas are present.
    writer.signed(delta_x, bits);
    writer.signed(delta_y, bits);
}

/// Writes a quadratic curve: the control point relative to the pen, the anchor
/// relative to the control point.
fn write_curve(
    writer: &mut BitWriter,
    control_x: i32,
    control_y: i32,
    anchor_x: i32,
    anchor_y: i32,
) {
    let bits = signed_bits(control_x)
        .max(signed_bits(control_y))
        .max(signed_bits(anchor_x))
        .max(signed_bits(anchor_y))
        .max(1);
    writer.bit(true);
    writer.bit(false);
    writer.push_bits(u32::from(bits - 2), 4);
    writer.signed(control_x, bits);
    writer.signed(control_y, bits);
    writer.signed(anchor_x, bits);
    writer.signed(anchor_y, bits);
}

/// Encodes a minimal but complete morph shape body for the given tag version.
fn encode_morph_shape(id: u16, version: u8) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.u16(id);
    let bounds = rect_fields([0, 0, 200, 200]);
    write_rect(&mut writer, bounds);
    write_rect(&mut writer, bounds);
    if version >= 2 {
        write_rect(&mut writer, bounds);
        write_rect(&mut writer, bounds);
        writer.u8(0);
    }
    writer.u32(0);
    writer.u8(0); // No fill styles.
    writer.u8(0); // No line styles.
    writer.push_bits(0, 4); // NumFillBits.
    writer.push_bits(0, 4); // NumLineBits.
    writer.bit(false);
    writer.push_bits(0, 5); // End of the start shape.
    writer.u8(0);
    writer.bit(false);
    writer.push_bits(0, 5); // End of the end shape.
    writer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Document;

    #[test]
    fn fixture_movie_round_trips() {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 10.0, 10.0),
        )
        .show_frame();
        for bytes in [
            Movie::new().tags(&tags).build_fws(),
            Movie::new().tags(&tags).build_cws(),
        ] {
            let document = Document::load(&bytes).expect("fixture loads");
            assert_eq!(
                document.timelines[&crate::core::ids::CharacterId::ROOT]
                    .frames
                    .len(),
                1
            );
        }
    }
}
