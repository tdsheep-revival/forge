//! Conversion from the pinned decoder's distilled paths into the owned model.
//!
//! The path order the decoder produces is kept verbatim: within a drawing layer
//! the fills come first, then the strokes, and layers follow each other in draw
//! order. Nothing here re-sorts by style id, joins subpath ends, or merges
//! equal styles; a hole stays a second subpath of the same fill.

use ruffle_render::shape_utils::{
    DistilledShape, DrawCommand, DrawPath as SourceDrawPath, FillRule,
};
use swf::{LineCapStyle, LineJoinStyle};

use super::{
    Cap, Command, DrawPath, FillStyle, Gradient, GradientStop, Interpolation, Join, ScaleMode,
    Shape, Spread, StrokeStyle, Winding,
};
use crate::core::ids::CharacterId;
use crate::source::{Error, adapt};

/// Distils one decoded source shape into ordered drawing paths.
pub(super) fn from_swf(shape: &swf::Shape) -> Result<Shape, Error> {
    let character = CharacterId::new(shape.id);
    check_style_indices(shape)?;
    let distilled = DistilledShape::from(shape);
    let mut paths = Vec::with_capacity(distilled.paths.len());
    for path in &distilled.paths {
        paths.push(match path {
            SourceDrawPath::Fill {
                style,
                commands,
                winding_rule,
            } => DrawPath::Fill {
                style: fill_style(style, character)?,
                commands: draw_commands(commands),
                winding: winding(*winding_rule),
            },
            SourceDrawPath::Stroke {
                style,
                is_closed,
                commands,
            } => DrawPath::Stroke {
                style: stroke_style(style, character)?,
                commands: draw_commands(commands),
                closed: *is_closed,
            },
        });
    }
    Ok(Shape {
        id: character,
        paths,
        bounds: adapt::rect(&distilled.shape_bounds),
    })
}

/// Rejects a shape whose style references would leave the converter's lists.
///
/// The pinned converter keeps one pending path per style of the *current* layer
/// and indexes that list with the active style id whenever it flushes a path.
/// Two upstream behaviors are caught here instead of leaking out of the
/// converter: it indexes its pending list without bounds when a stroke that was
/// left active by an earlier layer is flushed against a later layer's shorter
/// list (a panic), and it clamps a fill reference that is outside the current
/// list to "no fill" (a silently dropped fill). Both fail here with the
/// character the shape belongs to.
fn check_style_indices(shape: &swf::Shape) -> Result<(), Error> {
    let mut fills = shape.styles.fill_styles.len();
    let mut lines = shape.styles.line_styles.len();
    let mut fill_0 = Channel::default();
    let mut fill_1 = Channel::default();
    let mut line = Channel::default();

    for record in &shape.shape {
        let swf::ShapeRecord::StyleChange(change) = record else {
            // Every drawn point joins the path of each active style, so the
            // next flush of that style has something to index.
            fill_0.dirty = true;
            fill_1.dirty = true;
            line.dirty = true;
            continue;
        };
        if let Some(styles) = &change.new_styles {
            // The converter flushes every channel before it swaps the lists, so
            // a path drawn under the old lists is resolved against them, and
            // nothing stays pending afterwards.
            fill_0.dirty = false;
            fill_1.dirty = false;
            line.dirty = false;
            fills = styles.fill_styles.len();
            lines = styles.line_styles.len();
        }
        if let Some(index) = change.fill_style_0 {
            fill_0.assign(index as usize, fills, shape.id, "fill")?;
        }
        if let Some(index) = change.fill_style_1 {
            fill_1.assign(index as usize, fills, shape.id, "fill")?;
        }
        if let Some(index) = change.line_style {
            // A line style is stored as given, so an out-of-range one fails on
            // the next flush rather than at this record.
            line.flush(lines, shape.id, "line")?;
            line.index = index as usize;
        }
    }
    fill_0.flush(fills, shape.id, "fill")?;
    fill_1.flush(fills, shape.id, "fill")?;
    line.flush(lines, shape.id, "line")
}

/// One active style id and whether a path is pending under it.
#[derive(Default)]
struct Channel {
    index: usize,
    dirty: bool,
}

impl Channel {
    /// Records a style the converter would clamp to "no fill".
    fn assign(&mut self, index: usize, styles: usize, id: u16, kind: &str) -> Result<(), Error> {
        self.flush(styles, id, kind)?;
        if index > styles {
            return Err(Error::unsupported(
                format!("a {kind} style reference {index} outside its layer's {styles} styles"),
                Some(CharacterId::new(id)),
                None,
            ));
        }
        self.index = index;
        self.dirty = false;
        Ok(())
    }

    /// Fails when a pending path would be indexed out of the style list.
    fn flush(&mut self, styles: usize, id: u16, kind: &str) -> Result<(), Error> {
        if self.dirty && self.index > styles {
            return Err(Error::unsupported(
                format!(
                    "a {kind} style reference {index} from an earlier layer, indexed against {styles} styles",
                    index = self.index
                ),
                Some(CharacterId::new(id)),
                None,
            ));
        }
        self.dirty = false;
        Ok(())
    }
}

/// Converts one source fill style.
fn fill_style(style: &swf::FillStyle, character: CharacterId) -> Result<FillStyle, Error> {
    Ok(match style {
        swf::FillStyle::Color(color) => FillStyle::Solid(adapt::color(*color)),
        swf::FillStyle::LinearGradient(gradient) => FillStyle::Linear(gradient_style(gradient)),
        swf::FillStyle::RadialGradient(gradient) => FillStyle::Radial(gradient_style(gradient)),
        swf::FillStyle::FocalGradient {
            gradient,
            focal_point,
        } => FillStyle::Focal {
            gradient: gradient_style(gradient),
            focal_point: adapt::fixed8(*focal_point),
        },
        swf::FillStyle::Bitmap { id, .. } => {
            return Err(Error::unsupported(
                format!("bitmap fill style (bitmap character {id})"),
                Some(character),
                None,
            ));
        }
    })
}

/// Converts one source stroke style.
fn stroke_style(style: &swf::LineStyle, character: CharacterId) -> Result<StrokeStyle, Error> {
    let color = match style.fill_style() {
        swf::FillStyle::Color(color) => adapt::color(*color),
        other => {
            return Err(Error::unsupported(
                format!("{} stroke paint", stroke_paint_name(other)),
                Some(character),
                None,
            ));
        }
    };
    let (join, miter_limit) = match style.join_style() {
        LineJoinStyle::Round => (Join::Round, 0.0),
        LineJoinStyle::Bevel => (Join::Bevel, 0.0),
        LineJoinStyle::Miter(limit) => (Join::Miter, adapt::fixed8(limit)),
    };
    Ok(StrokeStyle {
        color,
        width: twips_to_units(style.width()),
        start_cap: cap(style.start_cap()),
        end_cap: cap(style.end_cap()),
        join,
        miter_limit,
        scale_mode: scale_mode(style.allow_scale_x(), style.allow_scale_y()),
        hinting: style.is_pixel_hinted(),
    })
}

/// Converts one source gradient.
fn gradient_style(gradient: &swf::Gradient) -> Gradient {
    Gradient {
        matrix: adapt::matrix(&gradient.matrix),
        spread: spread(gradient.spread),
        interpolation: interpolation(gradient.interpolation),
        stops: gradient
            .records
            .iter()
            .map(|record| GradientStop {
                ratio: record.ratio,
                color: adapt::color(record.color),
            })
            .collect(),
    }
}

/// Converts the outline commands of one path.
fn draw_commands(commands: &[DrawCommand]) -> Vec<Command> {
    commands
        .iter()
        .map(|command| match command {
            DrawCommand::MoveTo(point) => Command::MoveTo(adapt::point(*point)),
            DrawCommand::LineTo(point) => Command::LineTo(adapt::point(*point)),
            DrawCommand::QuadraticCurveTo { control, anchor } => Command::Quadratic {
                control: adapt::point(*control),
                to: adapt::point(*anchor),
            },
            DrawCommand::CubicCurveTo {
                control_a,
                control_b,
                anchor,
            } => Command::Cubic {
                control_a: adapt::point(*control_a),
                control_b: adapt::point(*control_b),
                to: adapt::point(*anchor),
            },
        })
        .collect()
}

fn winding(rule: FillRule) -> Winding {
    match rule {
        FillRule::EvenOdd => Winding::EvenOdd,
        FillRule::NonZero => Winding::NonZero,
    }
}

fn spread(source: swf::GradientSpread) -> Spread {
    match source {
        swf::GradientSpread::Pad => Spread::Pad,
        swf::GradientSpread::Reflect => Spread::Reflect,
        swf::GradientSpread::Repeat => Spread::Repeat,
    }
}

fn interpolation(source: swf::GradientInterpolation) -> Interpolation {
    match source {
        swf::GradientInterpolation::Rgb => Interpolation::Rgb,
        swf::GradientInterpolation::LinearRgb => Interpolation::LinearRgb,
    }
}

fn cap(source: LineCapStyle) -> Cap {
    match source {
        LineCapStyle::Round => Cap::Round,
        LineCapStyle::None => Cap::None,
        LineCapStyle::Square => Cap::Square,
    }
}

fn scale_mode(scale_x: bool, scale_y: bool) -> ScaleMode {
    match (scale_x, scale_y) {
        (true, true) => ScaleMode::Both,
        (true, false) => ScaleMode::Horizontal,
        (false, true) => ScaleMode::Vertical,
        (false, false) => ScaleMode::None,
    }
}

fn stroke_paint_name(style: &swf::FillStyle) -> &'static str {
    match style {
        swf::FillStyle::Color(_) => "solid",
        swf::FillStyle::LinearGradient(_) => "linear gradient",
        swf::FillStyle::RadialGradient(_) => "radial gradient",
        swf::FillStyle::FocalGradient { .. } => "focal gradient",
        swf::FillStyle::Bitmap { .. } => "bitmap",
    }
}

fn twips_to_units(width: swf::Twips) -> f32 {
    (width.get() as f64 / 20.0) as f32
}
