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
