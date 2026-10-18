//! Static symbol analysis and SVG body generation.
//!
//! A static character is artwork whose appearance does not depend on time: a
//! shape, a text run, or a sprite whose whole subtree lives in one frame. Those
//! characters become the reusable symbols of an atlas, so this module decides
//! which characters qualify, what their logical bounds are, and what SVG body
//! paints them.
//!
//! The walk mirrors the source's own composition: a child is drawn under its
//! placement transform, inside its color transform filter, inside its filter
//! chain, and inside the clip paths of the masks that cover it. Generated ids
//! come from the traversal index alone, never from a source character id, so
//! two equal visuals produce equal markup and hash to one symbol.
//!
//! An invisible placement contributes nothing: no artwork, no bounds and no
//! clip geometry. The resolved display list carries the source's own visibility
//! flag, so a static symbol is built from exactly the placements that render,
//! however deeply a hidden child sits inside the subtree.

use std::collections::HashMap;
use std::fmt::Write;

use crate::core::geometry::{Matrix, Rect};
use crate::core::ids::{CharacterId, Depth};
use crate::render::SvgOptions;
use crate::render::effects::{color_transform_svg, filter_padding, filters_svg};
use crate::render::svg::{number, path_data, transform_attribute};
use crate::shape::{DrawPath, Shape, Winding};
use crate::source::{Definition, Document, Error};
use crate::timeline::placement::{Instance, evaluate};

/// One filled outline inside a symbol, with the transform it is drawn under.
///
/// A Flash vector mask clips by filled geometry, independent of its paint and
/// alpha, so a symbol carries the outlines it draws rather than its markup. The
/// data is expressed in the symbol's own local space and the transform maps it
/// into the space of the symbol that references it.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPiece {
    /// Transform from this symbol's local space onto the outline.
    pub transform: Matrix,
    /// SVG path data for the outline.
    pub data: String,
    /// Winding rule that decides what the outline's filled geometry covers.
    pub winding: Winding,
}

/// Writes one clip outline as the SVG element a `clipPath` holds.
///
/// A Flash vector mask clips by filled geometry, and the outline's winding rule
/// decides which part of it is inside. SVG's default is non-zero, so naming a
/// non-zero rule would only add a redundant attribute; an even-odd outline has
/// to say so or the renderer fills its hole in.
pub fn clip_piece_element(piece: &ClipPiece) -> String {
    let rule = match piece.winding {
        Winding::EvenOdd => " clip-rule=\"evenodd\"",
        Winding::NonZero => "",
    };
    format!(
        "<path transform=\"{}\" d=\"{}\"{rule}/>",
        transform_attribute(&piece.transform),
        piece.data,
    )
}

/// A rendered static character.
#[derive(Clone, Debug, PartialEq)]
pub struct StaticBody {
    /// The SVG body, translated so its origin is the symbol origin.
    pub body: String,
    /// Logical bounds the body was translated from.
    pub bounds: Rect,
    /// The filled outlines this body draws, in draw order, in the same
    /// translated local space as `body`.
    pub clip: Vec<ClipPiece>,
}

/// The per-frame display lists of one character.
type Frames = Vec<Vec<Instance>>;

/// The analysis and cache state of one document.
///
/// The answers of [`StaticSymbols::is_text_only`], [`StaticSymbols::is_static`]
/// and [`StaticSymbols::bounds`] depend only on the document, so each is
/// computed once and remembered: a sprite tree is walked many times while an
/// atlas is packed, and the recursion is the expensive part.
pub struct StaticSymbols<'a> {
    /// The document every answer refers to.
    document: &'a Document,
    /// Resolved display lists per character.
    frames_cache: HashMap<CharacterId, Frames>,
    /// Whether a character's whole subtree is text.
    text_only_cache: HashMap<CharacterId, bool>,
    /// Whether a character is static artwork.
    static_cache: HashMap<CharacterId, bool>,
    /// Logical bounds per character.
    bounds_cache: HashMap<CharacterId, Rect>,
}

impl<'a> StaticSymbols<'a> {
    /// Creates the analyzer for one document.
    pub fn new(document: &'a Document) -> Self {
        Self {
            document,
            frames_cache: HashMap::new(),
            text_only_cache: HashMap::new(),
            static_cache: HashMap::new(),
            bounds_cache: HashMap::new(),
        }
    }

    /// Text and containers whose whole subtree is text: the converter omits them.
    pub fn is_text_only(&mut self, character: CharacterId) -> Result<bool, Error> {
        let mut stack = Vec::new();
        self.text_only(character, &mut stack)
    }

    /// A shape, or a one-frame sprite whose whole subtree is static.
    pub fn is_static(&mut self, character: CharacterId) -> Result<bool, Error> {
        let mut stack = Vec::new();
        self.static_artwork(character, &mut stack)
    }

    /// Logical bounds of a static character; a text definition has zero bounds.
    ///
    /// A sprite's bounds are the union of its children's bounds, each expanded
    /// by the margin its filters need and mapped through its placement
    /// transform. A static sprite that draws nothing is a one-by-one rectangle,
    /// so that a caller always has a region to allocate.
    pub fn bounds(&mut self, character: CharacterId) -> Result<Rect, Error> {
        if let Some(cached) = self.bounds_cache.get(&character) {
            return Ok(*cached);
        }
        let result = match self.definition(character)? {
            Definition::Text(_) => Rect::new(0.0, 0.0, 0.0, 0.0),
            Definition::Shape(shape) => shape.bounds,
            _ => {
                if !self.is_static(character)? {
                    return Err(Error::unsupported(
                        format!("a static symbol from animated sprite {character}"),
                        Some(character),
                        None,
                    ));
                }
                let frames = self.frames(character)?;
                let mut children: Vec<Rect> = Vec::new();
                for placement in frames.first().map(Vec::as_slice).unwrap_or_default() {
                    // A hidden instance draws nothing, so it cannot move the
                    // symbol's bounds.
                    if !placement.visible {
                        continue;
                    }
                    if self.is_text_only(placement.character)? {
                        continue;
                    }
                    // A mask instance paints nothing of its own.
                    if placement.clip_depth.is_some() {
                        continue;
                    }
                    let (horizontal, vertical) = filter_padding(&placement.filters);
                    let expanded = expand(self.bounds(placement.character)?, horizontal, vertical);
                    children.push(transformed(expanded, &placement.matrix));
                }
                let mut union = match children.first() {
                    Some(first) => *first,
                    // The Python reference reports a unit rectangle here, so a
                    // caller can still allocate a page for the symbol.
                    None => return Ok(Rect::new(0.0, 0.0, 1.0, 1.0)),
                };
                for child in &children[1..] {
                    union = unite(union, *child);
                }
                union
            }
        };
        self.bounds_cache.insert(character, result);
        Ok(result)
    }

    /// The character's SVG body translated to the origin (`translate(-min_x
    /// -min_y)`) and the bounds it was translated from.
    ///
    /// The body draws the character's subtree at its own local origin, and the
    /// clip outlines travel with it, so a caller can either compose the body
    /// directly or use the outlines to mask another symbol.
    pub fn body(&mut self, character: CharacterId, prefix: &str) -> Result<StaticBody, Error> {
        if !self.is_static(character)? {
            return Err(Error::unsupported(
                format!("a sprite atlas symbol from dynamic character {character}"),
                Some(character),
                None,
            ));
        }
        let bounds = self.bounds(character)?;
        let rendered = self.visit(character, Matrix::IDENTITY, prefix)?;
        let mut body = String::new();
        write!(
            body,
            "<g transform=\"translate({} {})\">{}</g>",
            number(-bounds.x_min),
            number(-bounds.y_min),
            rendered.markup,
        )
        .expect("writing to a string cannot fail");
        let clip = rendered
            .clip
            .into_iter()
            .map(|piece| ClipPiece {
                transform: translated(&piece.transform, -bounds.x_min, -bounds.y_min),
                data: piece.data,
                winding: piece.winding,
            })
            .collect();
        Ok(StaticBody { body, bounds, clip })
    }

    /// Returns a definition, rejecting a reference to a character that has none.
    fn definition(&self, character: CharacterId) -> Result<&'a Definition, Error> {
        self.document.definition(character).ok_or_else(|| {
            Error::unsupported(
                format!("a reference to undefined character {character}"),
                Some(character),
                None,
            )
        })
    }

    /// Resolves a sprite's timeline into per-frame display lists.
    fn frames(&mut self, character: CharacterId) -> Result<Frames, Error> {
        if let Some(cached) = self.frames_cache.get(&character) {
            return Ok(cached.clone());
        }
        let timeline = self.document.timeline(character).ok_or_else(|| {
            Error::unsupported(
                format!("a sprite {character} without an authored timeline"),
                Some(character),
                None,
            )
        })?;
        let frames = evaluate(timeline, character)?;
        self.frames_cache.insert(character, frames.clone());
        Ok(frames)
    }

    /// The text-only rule: text is text, and a container with at least one
    /// placement is text-only when every placement it ever makes is text-only.
    /// A cycle is a malformed source, not a text run.
    fn text_only(
        &mut self,
        character: CharacterId,
        stack: &mut Vec<CharacterId>,
    ) -> Result<bool, Error> {
        if let Some(cached) = self.text_only_cache.get(&character) {
            return Ok(*cached);
        }
        let result = match self.definition(character)? {
            Definition::Text(_) => true,
            Definition::Sprite(_) => {
                let frames = self.frames(character)?;
                if frames.iter().all(Vec::is_empty) {
                    false
                } else if stack.contains(&character) {
                    return Err(Error::unsupported(
                        format!("a recursive sprite definition at character {character}"),
                        Some(character),
                        None,
                    ));
                } else {
                    stack.push(character);
                    let mut all_text = true;
                    for frame in &frames {
                        for placement in frame {
                            // A hidden child draws nothing, so it cannot make a
                            // text container non-text.
                            if !placement.visible {
                                continue;
                            }
                            if !self.text_only(placement.character, stack)? {
                                all_text = false;
                                break;
                            }
                        }
                        if !all_text {
                            break;
                        }
                    }
                    stack.pop();
                    all_text
                }
            }
            _ => false,
        };
        self.text_only_cache.insert(character, result);
        Ok(result)
    }

    /// The static rule: a shape or a text run is static, and so is a sprite
    /// with exactly one frame whose placements are all static. A cycle is a
    /// malformed source.
    fn static_artwork(
        &mut self,
        character: CharacterId,
        stack: &mut Vec<CharacterId>,
    ) -> Result<bool, Error> {
        if let Some(cached) = self.static_cache.get(&character) {
            return Ok(*cached);
        }
        let result = match self.definition(character)? {
            Definition::Shape(_) | Definition::Text(_) => true,
            Definition::Sprite(_) => {
                if stack.contains(&character) {
                    return Err(Error::unsupported(
                        format!("a recursive static sprite definition at character {character}"),
                        Some(character),
                        None,
                    ));
                }
                stack.push(character);
                let frames = self.frames(character)?;
                let mut all_static = frames.len() == 1;
                if all_static {
                    for placement in &frames[0] {
                        // A hidden child contributes nothing, so it cannot make
                        // an otherwise static frame animated.
                        if !placement.visible {
                            continue;
                        }
                        if !self.static_artwork(placement.character, stack)? {
                            all_static = false;
                            break;
                        }
                    }
                }
                stack.pop();
                all_static
            }
            // A bitmap or a font is artwork this converter does not draw, so it
            // is never a static symbol.
            _ => false,
        };
        self.static_cache.insert(character, result);
        Ok(result)
    }

    /// Renders one character in its own local space under `transform`.
    fn visit(
        &mut self,
        character: CharacterId,
        transform: Matrix,
        path: &str,
    ) -> Result<Rendered, Error> {
        match self.definition(character)? {
            // Text is omitted from symbols: the converter renders text through
            // the engine's own text facilities, not as vector artwork.
            Definition::Text(_) => Ok(Rendered::default()),
            Definition::Shape(shape) => Ok(shape_rendered(shape, transform)?),
            _ => self.visit_sprite(character, transform, path),
        }
    }

    /// Renders a sprite: each placement in depth order, under the transform,
    /// color transform, filters and masks that apply to it.
    fn visit_sprite(
        &mut self,
        character: CharacterId,
        transform: Matrix,
        path: &str,
    ) -> Result<Rendered, Error> {
        let frame = self
            .frames(character)?
            .into_iter()
            .next()
            .unwrap_or_default();
        let mut ordered = frame;
        ordered.sort_by_key(|placement| placement.depth);

        let mut mask_definitions = String::new();
        let mut masks: Vec<(Depth, Depth, String)> = Vec::new();
        let mut children = String::new();
        let mut clip: Vec<ClipPiece> = Vec::new();
        for (index, placement) in ordered.iter().enumerate() {
            // A hidden instance draws nothing and clips nothing: no artwork, no
            // bounds and no mask geometry.
            if !placement.visible {
                continue;
            }
            if self.is_text_only(placement.character)? {
                continue;
            }
            // The traversal index only has to make generated ids unique. It
            // deliberately omits source character ids so that equal visuals
            // produce equal markup.
            let child_path = format!("{path}_{index}");
            let child_transform = multiply(&transform, &placement.matrix);
            let child = self.visit(placement.character, child_transform, &child_path)?;
            // A mask instance contributes its outlines even though it is never
            // painted, exactly as the reference walk collects every filled
            // primitive it descends through.
            clip.extend(child.clip.iter().cloned());
            let mut markup =
                color_transform_svg(&child.markup, Some(&placement.color), &child_path);
            markup = filters_svg(&markup, &placement.filters, &child_path)?;
            let Some(mask_end) = placement.clip_depth else {
                let mut covered = markup;
                for (_, _, mask_id) in masks.iter().rev().filter(|(mask_depth, end, _)| {
                    *mask_depth < placement.depth && placement.depth <= *end
                }) {
                    covered = format!("<g clip-path=\"url(#{mask_id})\">{covered}</g>");
                }
                children.push_str(&covered);
                continue;
            };
            // A mask instance is not painted: only its filled outlines are, as
            // the geometry of a clip path covering the depths below it.
            let mask_id = format!("{child_path}_mask");
            let mut pieces = String::new();
            for piece in &child.clip {
                pieces.push_str(&clip_piece_element(piece));
            }
            write!(
                mask_definitions,
                "<clipPath id=\"{mask_id}\" clipPathUnits=\"userSpaceOnUse\">{pieces}</clipPath>"
            )
            .expect("writing to a string cannot fail");
            masks.push((placement.depth, mask_end, mask_id));
        }
        let defs = if mask_definitions.is_empty() {
            String::new()
        } else {
            format!("<defs>{mask_definitions}</defs>")
        };
        Ok(Rendered {
            markup: format!("<g>{defs}{children}</g>"),
            clip,
        })
    }
}

/// One rendered subtree: its markup and the outlines it draws.
#[derive(Debug, Default)]
struct Rendered {
    /// The SVG markup of the subtree.
    markup: String,
    /// The filled outlines of the subtree, in draw order.
    clip: Vec<ClipPiece>,
}

/// Renders a shape and collects the outlines it fills.
///
/// A stroked path paints no filled geometry, so it never becomes clippable
/// geometry. The shape's markup already carries the minimum stroke width the
/// SVG writer enforces.
fn shape_rendered(shape: &Shape, transform: Matrix) -> Result<Rendered, Error> {
    let body = shape.to_svg(SvgOptions::default())?.body;
    let clip = shape
        .paths
        .iter()
        .filter_map(|path| match path {
            DrawPath::Fill {
                commands, winding, ..
            } => Some(ClipPiece {
                transform,
                data: path_data(commands),
                winding: *winding,
            }),
            DrawPath::Stroke { .. } => None,
        })
        .collect::<Vec<_>>();
    if body.is_empty() {
        return Ok(Rendered {
            markup: String::new(),
            clip,
        });
    }
    let markup = if transform == Matrix::IDENTITY {
        format!("<g>{body}</g>")
    } else {
        format!(
            "<g transform=\"{}\">{body}</g>",
            transform_attribute(&transform)
        )
    };
    Ok(Rendered { markup, clip })
}

/// Returns `outer(inner(point))`.
fn multiply(outer: &Matrix, inner: &Matrix) -> Matrix {
    Matrix {
        a: outer.a * inner.a + outer.c * inner.b,
        b: outer.b * inner.a + outer.d * inner.b,
        c: outer.a * inner.c + outer.c * inner.d,
        d: outer.b * inner.c + outer.d * inner.d,
        tx: outer.a * inner.tx + outer.c * inner.ty + outer.tx,
        ty: outer.b * inner.tx + outer.d * inner.ty + outer.ty,
    }
}

/// Moves a transform by a translation.
fn translated(transform: &Matrix, x: f32, y: f32) -> Matrix {
    Matrix {
        tx: transform.tx + x,
        ty: transform.ty + y,
        ..*transform
    }
}

/// Grows a rectangle by a margin on each side.
fn expand(rect: Rect, horizontal: f32, vertical: f32) -> Rect {
    Rect::new(
        rect.x_min - horizontal,
        rect.y_min - vertical,
        rect.x_max + horizontal,
        rect.y_max + vertical,
    )
}

/// Maps a rectangle through a transform, keeping it axis aligned.
fn transformed(rect: Rect, transform: &Matrix) -> Rect {
    let corners = [
        point(transform, rect.x_min, rect.y_min),
        point(transform, rect.x_max, rect.y_min),
        point(transform, rect.x_min, rect.y_max),
        point(transform, rect.x_max, rect.y_max),
    ];
    let x_min = corners
        .iter()
        .map(|corner| corner.0)
        .fold(f32::INFINITY, f32::min);
    let y_min = corners
        .iter()
        .map(|corner| corner.1)
        .fold(f32::INFINITY, f32::min);
    let x_max = corners
        .iter()
        .map(|corner| corner.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let y_max = corners
        .iter()
        .map(|corner| corner.1)
        .fold(f32::NEG_INFINITY, f32::max);
    Rect::new(x_min, y_min, x_max, y_max)
}

/// Applies a transform to one point.
fn point(transform: &Matrix, x: f32, y: f32) -> (f32, f32) {
    (
        transform.a * x + transform.c * y + transform.tx,
        transform.b * x + transform.d * y + transform.ty,
    )
}

/// Returns the smallest rectangle containing both inputs.
fn unite(left: Rect, right: Rect) -> Rect {
    Rect::new(
        left.x_min.min(right.x_min),
        left.y_min.min(right.y_min),
        left.x_max.max(right.x_max),
        left.y_max.max(right.y_max),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{
        ColorTransformSpec, Drawing, FillSpec, Layer, Movie, Rgba, SubPath, TagList, rectangle_ops,
    };
    use crate::source::{Document, Text};

    /// Loads a fixture movie as a document.
    fn document(tags: &TagList) -> Document {
        Document::load(&Movie::new().tags(tags).build_fws()).expect("the fixture loads")
    }

    /// A filled rectangle subpath with one style.
    fn filled_rect(x: f32, y: f32, width: f32, height: f32) -> SubPath {
        SubPath {
            fill: Some(1),
            stroke: None,
            ops: rectangle_ops(x, y, width, height),
        }
    }

    #[test]
    fn a_two_layer_shape_keeps_path_order_and_outlines() {
        let drawing = Drawing::new(vec![
            Layer {
                fills: vec![FillSpec::Solid(Rgba::rgb(255, 0, 0))],
                strokes: Vec::new(),
                subpaths: vec![filled_rect(0.0, 0.0, 10.0, 10.0)],
            },
            Layer {
                fills: vec![FillSpec::Solid(Rgba::rgb(0, 0, 255))],
                strokes: Vec::new(),
                subpaths: vec![filled_rect(5.0, 5.0, 10.0, 10.0)],
            },
        ]);
        let mut tags = TagList::new();
        tags.shape(1, &drawing).show_frame();
        let document = document(&tags);
        let mut symbols = StaticSymbols::new(&document);
        let character = CharacterId::new(1);

        assert!(symbols.is_static(character).expect("a shape is static"));
        assert!(
            !symbols
                .is_text_only(character)
                .expect("a shape is not text")
        );
        assert_eq!(
            symbols.bounds(character).expect("the shape has bounds"),
            Rect::new(0.0, 0.0, 15.0, 15.0),
        );
        let rendered = symbols
            .body(character, "symbol_1")
            .expect("the shape renders");
        assert_eq!(rendered.bounds, Rect::new(0.0, 0.0, 15.0, 15.0));
        assert_eq!(rendered.body.matches("<path").count(), 2);
        let red = rendered.body.find("#ff0000").expect("the first layer");
        let blue = rendered.body.find("#0000ff").expect("the second layer");
        assert!(
            red < blue,
            "layers keep their source order: {}",
            rendered.body
        );
        assert!(
            rendered
                .body
                .starts_with("<g transform=\"translate(0 0)\"><g>"),
            "the body is translated to the origin: {}",
            rendered.body,
        );
        assert_eq!(rendered.clip.len(), 2);
        assert_eq!(rendered.clip[0].transform, Matrix::IDENTITY);
        assert_eq!(rendered.clip[0].data, "M0 0 L10 0 L10 10 L0 10 L0 0 Z");
        assert_eq!(rendered.clip[1].data, "M5 5 L15 5 L15 15 L5 15 L5 5 Z");
    }

    #[test]
    fn a_masked_child_becomes_clip_geometry_instead_of_artwork() {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(0, 0, 255), 0.0, 0.0, 4.0, 4.0),
        );
        tags.shape(
            2,
            &Drawing::solid_rect(Rgba::rgb(0, 255, 0), 0.0, 0.0, 8.0, 8.0),
        );
        let mut sprite = TagList::new();
        // The instance at depth 1 masks every depth up to 2, which is where the
        // instance at depth 2 sits.
        sprite.place_masked(1, 2, 2).place(2, 1).show_frame();
        tags.sprite(3, 1, &sprite);
        let document = document(&tags);
        let mut symbols = StaticSymbols::new(&document);
        let character = CharacterId::new(3);

        assert!(symbols.is_static(character).expect("one static frame"));
        let rendered = symbols
            .body(character, "symbol_3")
            .expect("the sprite renders");
        assert!(
            rendered
                .body
                .contains("<clipPath id=\"symbol_3_0_mask\" clipPathUnits=\"userSpaceOnUse\">"),
            "the mask is a clip path: {}",
            rendered.body,
        );
        assert!(
            rendered
                .body
                .contains("<g clip-path=\"url(#symbol_3_0_mask)\">"),
            "the masked child is clipped: {}",
            rendered.body,
        );
        assert!(
            !rendered.body.contains("#00ff00"),
            "the mask instance is never painted: {}",
            rendered.body,
        );
        assert!(rendered.body.contains("#0000ff"));
        assert!(
            rendered.body.contains(
                "<path transform=\"matrix(1 0 0 1 0 0)\" d=\"M0 0 L8 0 L8 8 L0 8 L0 0 Z\" clip-rule=\"evenodd\"/>"
            ),
            "the mask geometry is one user-space path per outline, with its winding rule: {}",
            rendered.body,
        );
        assert_eq!(rendered.clip.len(), 2, "masks contribute their outlines");
        // A mask instance is excluded from the symbol's bounds.
        assert_eq!(rendered.bounds, Rect::new(0.0, 0.0, 4.0, 4.0));
    }

    #[test]
    fn a_sprite_whose_child_is_tinted_wraps_it_in_a_color_filter() {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 4.0, 4.0),
        );
        let mut sprite = TagList::new();
        sprite
            .place_tinted(
                1,
                1,
                ColorTransformSpec {
                    multiply: [0.5, 1.0, 1.0, 1.0],
                    offset: [0.0; 4],
                },
            )
            .show_frame();
        tags.sprite(2, 1, &sprite);
        let document = document(&tags);
        let mut symbols = StaticSymbols::new(&document);
        let rendered = symbols
            .body(CharacterId::new(2), "symbol_2")
            .expect("the sprite renders");
        assert!(
            rendered
                .body
                .contains("<filter id=\"symbol_2_0_cx\" color-interpolation-filters=\"sRGB\">"),
            "the tint is a color filter: {}",
            rendered.body,
        );
    }

    #[test]
    fn a_text_run_is_text_only_and_static_with_zero_bounds() {
        // A hand-built definition, because no fixture writes a text run.
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 4.0, 4.0),
        )
        .show_frame();
        let mut document = document(&tags);
        document.definitions.insert(
            CharacterId::new(9),
            Definition::Text(Text {
                id: CharacterId::new(9),
                bounds: Rect::new(0.0, 0.0, 40.0, 12.0),
            }),
        );
        let mut symbols = StaticSymbols::new(&document);
        assert!(
            symbols
                .is_text_only(CharacterId::new(9))
                .expect("text is text-only")
        );
        assert!(
            symbols
                .is_static(CharacterId::new(9))
                .expect("text is static")
        );
        assert_eq!(
            symbols
                .bounds(CharacterId::new(9))
                .expect("text has zero bounds"),
            Rect::new(0.0, 0.0, 0.0, 0.0),
        );
        let rendered = symbols
            .body(CharacterId::new(9), "symbol_9")
            .expect("text renders to nothing");
        assert_eq!(rendered.body, "<g transform=\"translate(0 0)\"></g>");
        assert!(rendered.clip.is_empty());
    }

    #[test]
    fn a_placed_child_moves_the_body_and_its_clip_into_the_symbol_origin() {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 4.0, 4.0),
        );
        let mut sprite = TagList::new();
        sprite
            .place_transformed(1, 1, crate::fixtures::Transform::translate(5.0, 0.0))
            .show_frame();
        tags.sprite(2, 1, &sprite);
        let document = document(&tags);
        let mut symbols = StaticSymbols::new(&document);
        let rendered = symbols
            .body(CharacterId::new(2), "symbol_2")
            .expect("the sprite renders");
        // The child sits at x = 5, so the symbol is translated back to its own
        // origin and the clip piece loses the same translation.
        assert_eq!(rendered.bounds, Rect::new(5.0, 0.0, 9.0, 4.0));
        assert!(
            rendered
                .body
                .starts_with("<g transform=\"translate(-5 0)\"><g>"),
            "the body is translated to the origin: {}",
            rendered.body,
        );
        assert_eq!(rendered.clip.len(), 1);
        assert_eq!(rendered.clip[0].transform, Matrix::IDENTITY);
    }

    #[test]
    fn a_reference_to_an_undefined_character_is_rejected() {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 4.0, 4.0),
        )
        .show_frame();
        let document = document(&tags);
        let mut symbols = StaticSymbols::new(&document);
        assert!(symbols.is_static(CharacterId::new(7)).is_err());
    }

    #[test]
    fn an_animated_sprite_has_no_static_bounds() {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &Drawing::solid_rect(Rgba::rgb(255, 0, 0), 0.0, 0.0, 4.0, 4.0),
        );
        let mut sprite = TagList::new();
        sprite.place(1, 1).show_frame().place(1, 1).show_frame();
        tags.sprite(2, 2, &sprite);
        let document = document(&tags);
        let mut symbols = StaticSymbols::new(&document);
        assert!(!symbols.is_static(CharacterId::new(2)).expect("two frames"));
        assert!(symbols.bounds(CharacterId::new(2)).is_err());
        assert!(symbols.body(CharacterId::new(2), "symbol_2").is_err());
    }
}
