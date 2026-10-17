//! The owned document model and its loader.
//!
//! [`Document::load`] frames the input strictly, decodes it through the pinned
//! Ruffle reader, walks the tag stream, and owns everything it keeps: no
//! decoder type and no borrowed byte ever leaves this module.

use indexmap::IndexMap;
use swf::{PlaceObjectAction, SwfStr, Tag};

use super::{BlendMode, Compression, Error, adapt, frame};
use crate::core::color::{Color, ColorTransform};
use crate::core::geometry::{FrameRate, Matrix, Rect};
use crate::core::ids::{CharacterId, Depth, FrameIndex};

/// The header of a decoded document.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// Stage bounds in user units.
    pub stage: Rect,
    /// Authored frame rate of the main timeline, exact.
    pub frame_rate: FrameRate,
    /// Frame count declared by the file header.
    pub frame_count: u16,
    /// Compression the input file used.
    pub compression: Compression,
    /// SWF version.
    pub version: u8,
}

/// A visual filter a placement applies to its subtree.
///
/// Only the filters the converter renders are represented; the source's bevel
/// and gradient filters are rejected when they are decoded.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    /// A colored, offset shadow.
    DropShadow(DropShadow),
    /// A gaussian blur.
    Blur(Blur),
    /// A colored glow.
    Glow(Glow),
    /// A general convolution kernel.
    Convolution(Convolution),
    /// A 4x5 color matrix.
    ColorMatrix(ColorMatrix),
}

/// A drop-shadow filter.
#[derive(Clone, Debug, PartialEq)]
pub struct DropShadow {
    /// Shadow color, including its own alpha.
    pub color: Color,
    /// Horizontal blur extent.
    pub blur_x: f32,
    /// Vertical blur extent.
    pub blur_y: f32,
    /// Direction of the shadow offset in degrees.
    pub angle: f32,
    /// Length of the shadow offset.
    pub distance: f32,
    /// Strength multiplier applied to the shadow.
    pub strength: f32,
    /// Whether the shadow renders inside the source coverage.
    pub inner: bool,
    /// Whether the source coverage is knocked out.
    pub knockout: bool,
    /// Authored number of blur passes.
    pub passes: u8,
}

/// A blur filter.
#[derive(Clone, Debug, PartialEq)]
pub struct Blur {
    /// Horizontal blur extent.
    pub blur_x: f32,
    /// Vertical blur extent.
    pub blur_y: f32,
    /// Authored number of blur passes.
    pub passes: u8,
}

/// A glow filter.
#[derive(Clone, Debug, PartialEq)]
pub struct Glow {
    /// Glow color, including its own alpha.
    pub color: Color,
    /// Horizontal blur extent.
    pub blur_x: f32,
    /// Vertical blur extent.
    pub blur_y: f32,
    /// Strength multiplier applied to the glow.
    pub strength: f32,
    /// Whether the glow renders inside the source coverage.
    pub inner: bool,
    /// Whether the source coverage is knocked out.
    pub knockout: bool,
    /// Authored number of blur passes.
    pub passes: u8,
}

/// A convolution filter.
#[derive(Clone, Debug, PartialEq)]
pub struct Convolution {
    /// Kernel columns.
    pub columns: u8,
    /// Kernel rows.
    pub rows: u8,
    /// Kernel divisor; zero means "use the kernel sum".
    pub divisor: f32,
    /// Value added to every channel after convolution.
    pub bias: f32,
    /// Kernel values in row-major order.
    pub kernel: Vec<f32>,
    /// Color assumed outside the source bounds.
    pub default_color: Color,
    /// Whether edge samples clamp instead of reading transparent pixels.
    pub clamp: bool,
    /// Whether the source alpha is preserved.
    pub preserve_alpha: bool,
}

/// A 4x5 color matrix filter.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorMatrix {
    /// Twenty coefficients in row-major RGBA order.
    pub coefficients: [f32; 20],
}

/// A fully specified placement: a new instance with every property known.
///
/// A source placement can also carry a morph ratio, a class name, a cache
/// hint, an opaque background color or an AMF payload. A ratio only selects a
/// pose between the two shapes of a morph character, and morph definitions are
/// rejected when they decode, so a ratio can never name artwork this model
/// could render. The other fields are engine hints with no rendering effect of
/// their own. None of them is a property the model needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// Display-list depth the instance occupies.
    pub depth: Depth,
    /// Library character the instance draws.
    pub character: CharacterId,
    /// Transform from the parent coordinate space.
    pub matrix: Matrix,
    /// Color transform applied to the instance.
    pub color: ColorTransform,
    /// Authored instance name.
    pub name: Option<String>,
    /// Whether the instance renders. A hidden instance keeps its clock.
    pub visible: bool,
    /// Depth of the mask instance, when the instance is masked.
    pub clip_depth: Option<Depth>,
    /// Blend mode the instance asks for.
    pub blend: BlendMode,
    /// Filters applied to the instance.
    pub filters: Vec<Filter>,
}

/// A partial placement: the properties a `Move` changed.
///
/// Every field that is `None` was absent from the record and keeps the
/// instance's current value.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementUpdate {
    /// Display-list depth the update applies to.
    pub depth: Depth,
    /// A new character to place, which starts a fresh instance even when it
    /// names the character already at that depth.
    pub character: Option<CharacterId>,
    /// New transform, when the record carried one.
    pub matrix: Option<Matrix>,
    /// New color transform, when the record carried one.
    pub color: Option<ColorTransform>,
    /// New instance name; an empty name clears it.
    pub name: Option<String>,
    /// New visibility, when the record carried one.
    pub visible: Option<bool>,
    /// New mask depth; zero clears the mask.
    pub clip_depth: Option<Depth>,
    /// New blend mode, when the record carried one.
    pub blend: Option<BlendMode>,
    /// New filter list; an empty list clears the filters.
    pub filters: Option<Vec<Filter>>,
}

/// One display-list operation in authored order.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayRecord {
    /// A placement without `Move`: a new instance with default properties.
    Place(Placement),
    /// A placement with `Move`: a property update, or a replacement when it
    /// names a character.
    Update(PlacementUpdate),
    /// Removal of the instance at a depth.
    Remove {
        /// Depth the removal applies to.
        depth: Depth,
    },
}

/// One authored frame: the display-list operations that produced it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    /// Operations in authored order.
    pub records: Vec<DisplayRecord>,
}

/// An authored timeline: frames in order, frame labels, and the ABC payloads
/// that execute on its frames.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    /// The timeline's frames.
    pub frames: Vec<Frame>,
    /// Frame labels with the frame index they name.
    pub labels: Vec<(String, FrameIndex)>,
    /// `DoABC` payloads with the frame they execute on.
    pub abc: Vec<AbcBody>,
}

/// A retained `DoABC` payload.
#[derive(Clone, Debug, PartialEq)]
pub struct AbcBody {
    /// Frame the payload executes on.
    pub frame: FrameIndex,
    /// The ABC bytes.
    pub bytes: Vec<u8>,
}

/// The source definitions a document registered.
#[derive(Clone, Debug, PartialEq)]
pub enum Definition {
    /// A vector shape, with its bounds in user units.
    Shape(Shape),
    /// A sprite: an independently timed timeline.
    Sprite(Sprite),
    /// A bitmap.
    Bitmap(Bitmap),
    /// Static or editable text.
    Text(Text),
    /// An embedded font.
    Font(Font),
}

/// A vector shape definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// Library character id.
    pub id: CharacterId,
    /// Shape bounds in user units.
    pub bounds: Rect,
}

/// A sprite definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Sprite {
    /// Library character id.
    pub id: CharacterId,
    /// Declared frame count.
    pub frame_count: u16,
}

/// A bitmap definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Bitmap {
    /// Library character id.
    pub id: CharacterId,
    /// How the bitmap is stored.
    pub storage: BitmapStorage,
}

/// How a bitmap is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitmapStorage {
    /// A lossless bitmap with an explicit size.
    Lossless {
        /// Pixel format.
        format: LosslessFormat,
        /// Pixel width.
        width: u16,
        /// Pixel height.
        height: u16,
    },
    /// A JPEG bitmap; its size is inside the JPEG stream.
    Jpeg {
        /// Whether a separate alpha channel accompanies the JPEG.
        alpha: bool,
    },
}

/// A lossless bitmap pixel format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LosslessFormat {
    /// An indexed colormap with this many entries.
    ColorMap8 {
        /// Number of palette entries.
        num_colors: u8,
    },
    /// 15-bit RGB.
    Rgb15,
    /// 32-bit RGBA.
    Rgb32,
}

/// A text definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    /// Library character id.
    pub id: CharacterId,
    /// Text bounds in user units.
    pub bounds: Rect,
}

/// An embedded font definition.
#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    /// Library character id.
    pub id: CharacterId,
    /// Authored font name, empty when the source carries none.
    pub name: String,
}

/// A decoded source document.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    /// File header.
    pub header: Header,
    /// Registered definitions in authored order.
    pub definitions: IndexMap<CharacterId, Definition>,
    /// Timelines in authored order; the main timeline is keyed by
    /// [`CharacterId::ROOT`], which is also [`Document::root`].
    pub timelines: IndexMap<CharacterId, Timeline>,
    /// The key of the main timeline in [`Document::timelines`].
    pub root: CharacterId,
    /// Export names in authored order.
    pub exports: IndexMap<String, CharacterId>,
    /// Stage background color, when the source sets one.
    pub background: Option<Color>,
}

impl Document {
    /// Frames, decodes and owns one FWS/CWS document.
    pub fn load(bytes: &[u8]) -> Result<Self, Error> {
        let container = frame::normalize(bytes)?;
        let swf_buf = swf::decompress_swf(&container.bytes[..])?;
        frame::check_tag_stream(&swf_buf.data, container.version)?;
        let swf = swf::parse_swf(&swf_buf)?;
        Loader::new(container.version, container.compression, swf).load()
    }

    /// Returns the definition registered for a character.
    pub fn definition(&self, character: CharacterId) -> Option<&Definition> {
        self.definitions.get(&character)
    }

    /// Returns the timeline registered for a character.
    pub fn timeline(&self, character: CharacterId) -> Option<&Timeline> {
        self.timelines.get(&character)
    }
}

/// The state one load builds up.
struct Loader<'a> {
    version: u8,
    compression: Compression,
    swf: swf::Swf<'a>,
    definitions: IndexMap<CharacterId, Definition>,
    timelines: IndexMap<CharacterId, Timeline>,
    exports: IndexMap<String, CharacterId>,
    background: Option<Color>,
}

impl<'a> Loader<'a> {
    fn new(version: u8, compression: Compression, swf: swf::Swf<'a>) -> Self {
        Self {
            version,
            compression,
            swf,
            definitions: IndexMap::new(),
            timelines: IndexMap::new(),
            exports: IndexMap::new(),
            background: None,
        }
    }

    fn load(mut self) -> Result<Document, Error> {
        let root = self.root_timeline()?;
        let mut timelines = IndexMap::new();
        timelines.insert(CharacterId::ROOT, root);
        timelines.extend(self.timelines);
        Ok(Document {
            header: Header {
                stage: adapt::rect(self.swf.header.stage_size()),
                frame_rate: adapt::frame_rate(self.swf.header.frame_rate()),
                frame_count: self.swf.header.num_frames(),
                compression: self.compression,
                version: self.version,
            },
            definitions: self.definitions,
            timelines,
            root: CharacterId::ROOT,
            exports: self.exports,
            background: self.background,
        })
    }

    /// Walks the top-level tag stream: definitions, exports and the main
    /// timeline.
    fn root_timeline(&mut self) -> Result<Timeline, Error> {
        let mut timeline = Timeline::default();
        let mut pending: Vec<DisplayRecord> = Vec::new();
        // Taken out of `self` so the loop can borrow the tag stream while
        // `self` registers the definitions it finds.
        let tags = std::mem::take(&mut self.swf.tags);
        for tag in &tags {
            match tag {
                Tag::SetBackgroundColor(color) => self.background = Some(adapt::color(*color)),
                Tag::DefineShape(shape) => {
                    reject_shape_content(shape)?;
                    self.definitions.insert(
                        CharacterId::new(shape.id),
                        Definition::Shape(Shape {
                            id: CharacterId::new(shape.id),
                            bounds: adapt::rect(&shape.shape_bounds),
                        }),
                    );
                }
                Tag::DefineSprite(sprite) => {
                    let id = CharacterId::new(sprite.id);
                    let timeline = self.sprite_timeline(id, sprite.num_frames, &sprite.tags)?;
                    self.definitions.insert(
                        id,
                        Definition::Sprite(Sprite {
                            id,
                            frame_count: sprite.num_frames,
                        }),
                    );
                    self.timelines.insert(id, timeline);
                }
                Tag::DefineButton(button) | Tag::DefineButton2(button) => {
                    let id = CharacterId::new(button.id);
                    let timeline = self.button_timeline(id, button)?;
                    self.definitions
                        .insert(id, Definition::Sprite(Sprite { id, frame_count: 1 }));
                    self.timelines.insert(id, timeline);
                }
                Tag::DefineBitsLossless(bitmap) => {
                    self.definitions.insert(
                        CharacterId::new(bitmap.id),
                        Definition::Bitmap(Bitmap {
                            id: CharacterId::new(bitmap.id),
                            storage: BitmapStorage::Lossless {
                                format: match bitmap.format {
                                    swf::BitmapFormat::ColorMap8 { num_colors } => {
                                        LosslessFormat::ColorMap8 { num_colors }
                                    }
                                    swf::BitmapFormat::Rgb15 => LosslessFormat::Rgb15,
                                    swf::BitmapFormat::Rgb32 => LosslessFormat::Rgb32,
                                },
                                width: bitmap.width,
                                height: bitmap.height,
                            },
                        }),
                    );
                }
                Tag::DefineBits { id, .. } | Tag::DefineBitsJpeg2 { id, .. } => {
                    self.insert_jpeg_bitmap(*id, false);
                }
                Tag::DefineBitsJpeg3(jpeg) => {
                    self.insert_jpeg_bitmap(jpeg.id, !jpeg.alpha_data.is_empty())
                }
                Tag::DefineText(text) | Tag::DefineText2(text) => {
                    self.definitions.insert(
                        CharacterId::new(text.id),
                        Definition::Text(Text {
                            id: CharacterId::new(text.id),
                            bounds: adapt::rect(&text.bounds),
                        }),
                    );
                }
                Tag::DefineEditText(edit_text) => {
                    self.definitions.insert(
                        CharacterId::new(edit_text.id()),
                        Definition::Text(Text {
                            id: CharacterId::new(edit_text.id()),
                            bounds: adapt::rect(edit_text.bounds()),
                        }),
                    );
                }
                Tag::DefineFont(font) => {
                    let id = CharacterId::new(font.id);
                    self.definitions.insert(
                        id,
                        Definition::Font(Font {
                            id,
                            name: String::new(),
                        }),
                    );
                }
                Tag::DefineFont2(font) => {
                    let id = CharacterId::new(font.id);
                    self.definitions.insert(
                        id,
                        Definition::Font(Font {
                            id,
                            name: adapt::string(font.name, self.version),
                        }),
                    );
                }
                Tag::DefineFont4(font) => {
                    let id = CharacterId::new(font.id);
                    self.definitions.insert(
                        id,
                        Definition::Font(Font {
                            id,
                            name: adapt::string(font.name, self.version),
                        }),
                    );
                }
                Tag::DefineFontName { id, name, .. } => {
                    if let Some(Definition::Font(font)) =
                        self.definitions.get_mut(&CharacterId::new(*id))
                    {
                        font.name = adapt::string(name, self.version);
                    }
                }
                Tag::SymbolClass(links) => {
                    self.note_exports(links.iter().map(|link| (link.class_name, link.id)));
                }
                Tag::ExportAssets(assets) => {
                    self.note_exports(assets.iter().map(|asset| (asset.name, asset.id)));
                }
                Tag::DefineMorphShape(morph) => {
                    return Err(Error::unsupported(
                        "morph shapes (DefineMorphShape)",
                        Some(CharacterId::new(morph.id)),
                        None,
                    ));
                }
                Tag::PlaceObject(place) => {
                    pending.push(place_record(place, self.version)?);
                }
                Tag::RemoveObject(remove) => {
                    pending.push(DisplayRecord::Remove {
                        depth: Depth::new(remove.depth),
                    });
                }
                Tag::ShowFrame => {
                    timeline.frames.push(Frame {
                        records: std::mem::take(&mut pending),
                    });
                }
                Tag::FrameLabel(label) => timeline.labels.push((
                    adapt::string(label.label, self.version),
                    FrameIndex::new(timeline.frames.len() as u32),
                )),
                Tag::DoAbc(data) => timeline.abc.push(AbcBody {
                    frame: FrameIndex::new(timeline.frames.len() as u32),
                    bytes: data.to_vec(),
                }),
                Tag::DoAbc2(data) => timeline.abc.push(AbcBody {
                    frame: FrameIndex::new(timeline.frames.len() as u32),
                    bytes: data.data.to_vec(),
                }),
                other => classify_ignored_tag(other)?,
            }
        }
        Ok(timeline)
    }

    /// Walks a sprite's tag stream into a timeline.
    fn sprite_timeline(
        &self,
        id: CharacterId,
        declared_frames: u16,
        tags: &[Tag<'a>],
    ) -> Result<Timeline, Error> {
        let mut timeline = Timeline::default();
        let mut pending: Vec<DisplayRecord> = Vec::new();
        for tag in tags {
            let frame = FrameIndex::new(timeline.frames.len() as u32);
            match tag {
                Tag::PlaceObject(place) => pending
                    .push(place_record(place, self.version).map_err(|error| error.at(id, frame))?),
                Tag::RemoveObject(remove) => pending.push(DisplayRecord::Remove {
                    depth: Depth::new(remove.depth),
                }),
                Tag::ShowFrame => timeline.frames.push(Frame {
                    records: std::mem::take(&mut pending),
                }),
                Tag::FrameLabel(label) => timeline
                    .labels
                    .push((adapt::string(label.label, self.version), frame)),
                Tag::DoAbc(data) => timeline.abc.push(AbcBody {
                    frame,
                    bytes: data.to_vec(),
                }),
                Tag::DoAbc2(data) => timeline.abc.push(AbcBody {
                    frame,
                    bytes: data.data.to_vec(),
                }),
                Tag::DoAction(_) | Tag::DoInitAction { .. } => {
                    return Err(Error::unsupported(
                        "AVM1 script tags",
                        Some(id),
                        Some(frame),
                    ));
                }
                other => {
                    return Err(Error::unsupported(
                        format!("timeline tag {}", tag_name(other)),
                        Some(id),
                        Some(frame),
                    ));
                }
            }
        }
        if timeline.frames.len() != usize::from(declared_frames) {
            return Err(Error::malformed(
                format!(
                    "sprite {id} declares {declared_frames} frames but {} ShowFrame tags were found",
                    timeline.frames.len()
                ),
                None,
            ));
        }
        Ok(timeline)
    }

    /// Turns a visual button's up state into a single-frame sprite, the way the
    /// authored artwork uses buttons as static vector containers.
    fn button_timeline(
        &self,
        id: CharacterId,
        button: &swf::Button<'a>,
    ) -> Result<Timeline, Error> {
        if !button.actions.is_empty() {
            return Err(Error::unsupported("button actions", Some(id), None));
        }
        let frame = FrameIndex::new(0);
        let mut up = Vec::new();
        let mut fallback = Vec::new();
        for record in &button.records {
            if record.states.contains(swf::ButtonState::HIT_TEST) {
                continue;
            }
            let placement = Placement {
                depth: Depth::new(record.depth),
                character: CharacterId::new(record.id),
                matrix: adapt::matrix(&record.matrix),
                color: adapt::color_transform(&record.color_transform),
                name: None,
                visible: true,
                clip_depth: None,
                blend: adapt::blend_mode(record.blend_mode),
                filters: filters(&record.filters).map_err(|error| error.at(id, frame))?,
            };
            if record.states.contains(swf::ButtonState::UP) {
                up.push(DisplayRecord::Place(placement.clone()));
            } else if record
                .states
                .intersects(swf::ButtonState::OVER | swf::ButtonState::DOWN)
            {
                fallback.push(DisplayRecord::Place(placement));
            }
        }
        let records = if up.is_empty() { fallback } else { up };
        Ok(Timeline {
            frames: vec![Frame { records }],
            labels: Vec::new(),
            abc: Vec::new(),
        })
    }

    fn insert_jpeg_bitmap(&mut self, id: u16, alpha: bool) {
        self.definitions.insert(
            CharacterId::new(id),
            Definition::Bitmap(Bitmap {
                id: CharacterId::new(id),
                storage: BitmapStorage::Jpeg { alpha },
            }),
        );
    }

    fn note_exports<'b>(&mut self, links: impl Iterator<Item = (&'b SwfStr, u16)>) {
        for (name, id) in links {
            self.exports
                .insert(adapt::string(name, self.version), CharacterId::new(id));
        }
    }
}

/// Converts one decoded placement into an ordered display-list record.
fn place_record(place: &swf::PlaceObject<'_>, version: u8) -> Result<DisplayRecord, Error> {
    if place.clip_actions.is_some() {
        return Err(Error::unsupported("clip actions", None, None));
    }
    if place.amf_data.is_some() {
        return Err(Error::unsupported("AMF placement data", None, None));
    }
    let depth = Depth::new(place.depth);
    let filters = filters(place.filters.as_deref().unwrap_or_default())?;
    let matrix = place.matrix.as_ref().map(adapt::matrix);
    let color = place.color_transform.as_ref().map(adapt::color_transform);
    let name = place.name.map(|name| adapt::string(name, version));
    let visible = place.is_visible;
    let clip_depth = place.clip_depth.map(Depth::new);
    let blend = place.blend_mode.map(adapt::blend_mode);
    match place.action {
        PlaceObjectAction::Place(character) => Ok(DisplayRecord::Place(Placement {
            depth,
            character: CharacterId::new(character),
            matrix: matrix.unwrap_or(Matrix::IDENTITY),
            color: color.unwrap_or(ColorTransform::IDENTITY),
            name,
            visible: visible.unwrap_or(true),
            clip_depth,
            blend: blend.unwrap_or(BlendMode::Normal),
            filters,
        })),
        PlaceObjectAction::Modify => Ok(DisplayRecord::Update(PlacementUpdate {
            depth,
            character: None,
            matrix,
            color,
            name,
            visible,
            clip_depth,
            blend,
            filters: place.filters.as_ref().map(|_| filters),
        })),
        PlaceObjectAction::Replace(character) => Ok(DisplayRecord::Update(PlacementUpdate {
            depth,
            character: Some(CharacterId::new(character)),
            matrix,
            color,
            name,
            visible,
            clip_depth,
            blend,
            filters: place.filters.as_ref().map(|_| filters),
        })),
    }
}

/// Converts a decoded filter list, rejecting the filters without a renderer.
fn filters(source: &[swf::Filter]) -> Result<Vec<Filter>, Error> {
    source.iter().map(filter).collect()
}

fn filter(source: &swf::Filter) -> Result<Filter, Error> {
    Ok(match source {
        swf::Filter::DropShadowFilter(shadow) => Filter::DropShadow(DropShadow {
            color: adapt::color(shadow.color),
            blur_x: adapt::fixed16(shadow.blur_x),
            blur_y: adapt::fixed16(shadow.blur_y),
            angle: adapt::fixed16(shadow.angle),
            distance: adapt::fixed16(shadow.distance),
            strength: adapt::fixed8(shadow.strength),
            inner: shadow.is_inner(),
            knockout: shadow.is_knockout(),
            passes: shadow.num_passes(),
        }),
        swf::Filter::BlurFilter(blur) => Filter::Blur(Blur {
            blur_x: adapt::fixed16(blur.blur_x),
            blur_y: adapt::fixed16(blur.blur_y),
            passes: blur.num_passes(),
        }),
        swf::Filter::GlowFilter(glow) => Filter::Glow(Glow {
            color: adapt::color(glow.color),
            blur_x: adapt::fixed16(glow.blur_x),
            blur_y: adapt::fixed16(glow.blur_y),
            strength: adapt::fixed8(glow.strength),
            inner: glow.is_inner(),
            knockout: glow.is_knockout(),
            passes: glow.num_passes(),
        }),
        swf::Filter::ConvolutionFilter(convolution) => {
            let columns = convolution.num_matrix_cols;
            let rows = convolution.num_matrix_rows;
            if columns == 0 || rows == 0 || u32::from(columns) * u32::from(rows) > 4096 {
                return Err(Error::unsupported(
                    format!("convolution filter of {columns}x{rows}"),
                    None,
                    None,
                ));
            }
            Filter::Convolution(Convolution {
                columns,
                rows,
                divisor: convolution.divisor,
                bias: convolution.bias,
                kernel: convolution.matrix.clone(),
                default_color: adapt::color(convolution.default_color),
                clamp: convolution.is_clamped(),
                preserve_alpha: convolution.is_preserve_alpha(),
            })
        }
        swf::Filter::ColorMatrixFilter(matrix) => Filter::ColorMatrix(ColorMatrix {
            coefficients: matrix.matrix,
        }),
        other => {
            return Err(Error::unsupported(
                format!("filter {}", filter_name(other)),
                None,
                None,
            ));
        }
    })
}

/// Rejects shape content the vector-only model cannot represent.
fn reject_shape_content(shape: &swf::Shape) -> Result<(), Error> {
    let character = CharacterId::new(shape.id);
    let styles = shape.styles.fill_styles.iter().chain(
        shape
            .styles
            .line_styles
            .iter()
            .map(swf::LineStyle::fill_style),
    );
    for style in styles {
        if let swf::FillStyle::Bitmap { id, .. } = style {
            return Err(Error::unsupported(
                format!("bitmap fill style (bitmap character {id})"),
                Some(character),
                None,
            ));
        }
    }
    Ok(())
}

/// Rejects the tags a document cannot adapt, and ignores the tags that carry
/// no artwork.
///
/// Top-level metadata, unknown tags and nine-slice scaling grids are ignored:
/// they cannot change the rendered artwork here, and rejecting them would
/// refuse documents that merely carry tool annotations or script-facing hints.
/// The converter does not execute ActionScript, so a scaling grid has no effect
/// it could honor or lose. Everything that could carry artwork, sound or
/// behavior is either handled above or rejected here.
fn classify_ignored_tag(tag: &Tag<'_>) -> Result<(), Error> {
    match tag {
        Tag::FileAttributes(_)
        | Tag::Metadata(_)
        | Tag::ProductInfo(_)
        | Tag::DebugId(_)
        | Tag::ScriptLimits { .. }
        | Tag::Protect(_)
        | Tag::EnableDebugger(_)
        | Tag::EnableTelemetry { .. }
        | Tag::NameCharacter(_)
        | Tag::SetTabIndex { .. }
        | Tag::JpegTables(_)
        | Tag::DefineSceneAndFrameLabelData(_)
        | Tag::DefineFontAlignZones { .. }
        | Tag::DefineFontInfo(_)
        | Tag::DefineBinaryData(_)
        | Tag::CsmTextSettings(_)
        | Tag::DefineScalingGrid { .. }
        | Tag::Unknown { .. } => Ok(()),
        Tag::DefineSound(_)
        | Tag::SoundStreamHead(_)
        | Tag::SoundStreamHead2(_)
        | Tag::SoundStreamBlock(_)
        | Tag::StartSound(_)
        | Tag::StartSound2 { .. }
        | Tag::DefineButtonSound(_)
        | Tag::DefineVideoStream(_)
        | Tag::VideoFrame(_) => Err(Error::unsupported(
            format!("tag {}", tag_name(tag)),
            None,
            None,
        )),
        Tag::DoAction(_) | Tag::DoInitAction { .. } => {
            Err(Error::unsupported("AVM1 script tags", None, None))
        }
        Tag::ImportAssets { .. } => Err(Error::unsupported("imported external assets", None, None)),
        Tag::DefineButtonColorTransform(_) => Err(Error::unsupported(
            "button state color transforms",
            None,
            None,
        )),
        Tag::DefineMorphShape(morph) => Err(Error::unsupported(
            "morph shapes (DefineMorphShape)",
            Some(CharacterId::new(morph.id)),
            None,
        )),
        other => Err(Error::unsupported(
            format!("tag {}", tag_name(other)),
            None,
            None,
        )),
    }
}

/// A stable name for a tag, for diagnostics.
fn tag_name(tag: &Tag<'_>) -> &'static str {
    match tag {
        Tag::ExportAssets(_) => "ExportAssets",
        Tag::ScriptLimits { .. } => "ScriptLimits",
        Tag::ShowFrame => "ShowFrame",
        Tag::Protect(_) => "Protect",
        Tag::CsmTextSettings(_) => "CsmTextSettings",
        Tag::DebugId(_) => "DebugId",
        Tag::DefineBinaryData(_) => "DefineBinaryData",
        Tag::DefineBits { .. } => "DefineBits",
        Tag::DefineBitsJpeg2 { .. } => "DefineBitsJpeg2",
        Tag::DefineBitsJpeg3(_) => "DefineBitsJpeg3",
        Tag::DefineBitsLossless(_) => "DefineBitsLossless",
        Tag::DefineButton(_) => "DefineButton",
        Tag::DefineButton2(_) => "DefineButton2",
        Tag::DefineButtonColorTransform(_) => "DefineButtonColorTransform",
        Tag::DefineButtonSound(_) => "DefineButtonSound",
        Tag::DefineEditText(_) => "DefineEditText",
        Tag::DefineFont(_) => "DefineFont",
        Tag::DefineFont2(_) => "DefineFont2",
        Tag::DefineFont4(_) => "DefineFont4",
        Tag::DefineFontAlignZones { .. } => "DefineFontAlignZones",
        Tag::DefineFontInfo(_) => "DefineFontInfo",
        Tag::DefineFontName { .. } => "DefineFontName",
        Tag::DefineMorphShape(_) => "DefineMorphShape",
        Tag::DefineScalingGrid { .. } => "DefineScalingGrid",
        Tag::DefineShape(_) => "DefineShape",
        Tag::DefineSound(_) => "DefineSound",
        Tag::DefineSprite(_) => "DefineSprite",
        Tag::DefineText(_) => "DefineText",
        Tag::DefineText2(_) => "DefineText2",
        Tag::DefineVideoStream(_) => "DefineVideoStream",
        Tag::DoAbc(_) => "DoAbc",
        Tag::DoAbc2(_) => "DoAbc2",
        Tag::DoAction(_) => "DoAction",
        Tag::DoInitAction { .. } => "DoInitAction",
        Tag::EnableDebugger(_) => "EnableDebugger",
        Tag::EnableTelemetry { .. } => "EnableTelemetry",
        Tag::End => "End",
        Tag::Metadata(_) => "Metadata",
        Tag::ImportAssets { .. } => "ImportAssets",
        Tag::JpegTables(_) => "JpegTables",
        Tag::NameCharacter(_) => "NameCharacter",
        Tag::SetBackgroundColor(_) => "SetBackgroundColor",
        Tag::SetTabIndex { .. } => "SetTabIndex",
        Tag::SoundStreamBlock(_) => "SoundStreamBlock",
        Tag::SoundStreamHead(_) => "SoundStreamHead",
        Tag::SoundStreamHead2(_) => "SoundStreamHead2",
        Tag::StartSound(_) => "StartSound",
        Tag::StartSound2 { .. } => "StartSound2",
        Tag::SymbolClass(_) => "SymbolClass",
        Tag::PlaceObject(_) => "PlaceObject",
        Tag::RemoveObject(_) => "RemoveObject",
        Tag::VideoFrame(_) => "VideoFrame",
        Tag::FileAttributes(_) => "FileAttributes",
        Tag::FrameLabel(_) => "FrameLabel",
        Tag::DefineSceneAndFrameLabelData(_) => "DefineSceneAndFrameLabelData",
        Tag::ProductInfo(_) => "ProductInfo",
        Tag::Unknown { .. } => "Unknown",
    }
}

/// A stable name for an unsupported filter, for diagnostics.
fn filter_name(filter: &swf::Filter) -> &'static str {
    match filter {
        swf::Filter::DropShadowFilter(_) => "DropShadow",
        swf::Filter::BlurFilter(_) => "Blur",
        swf::Filter::GlowFilter(_) => "Glow",
        swf::Filter::BevelFilter(_) => "Bevel",
        swf::Filter::GradientGlowFilter(_) => "GradientGlow",
        swf::Filter::ConvolutionFilter(_) => "Convolution",
        swf::Filter::ColorMatrixFilter(_) => "ColorMatrix",
        swf::Filter::GradientBevelFilter(_) => "GradientBevel",
    }
}
