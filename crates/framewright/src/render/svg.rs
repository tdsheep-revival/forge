//! The SVG writer for ordered drawing paths.

use std::fmt::Write;

use crate::core::geometry::Matrix;
use crate::shape::{
    Cap, Command, DrawPath, FillStyle, Gradient, Interpolation, Join, ScaleMode, Shape, Spread,
    StrokeStyle, Winding,
};
use crate::source::Error;

/// The source gradient space: SWF gradients span -16384..16384 twips.
const GRADIENT_EXTENT: f32 = 819.2;
/// Values closer to zero than this are written as zero.
const EPSILON: f32 = 1e-7;

/// How a shape is written to SVG.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgOptions {
    /// Smallest stroke width to emit, in user units.
    ///
    /// Flash draws every stroke at one pixel or wider, and sources often encode
    /// hairlines as a single twip (0.05 user units). SVG would render that
    /// literally, so the width is clamped to this value.
    pub minimum_stroke_width: f32,
}

impl Default for SvgOptions {
    fn default() -> Self {
        Self {
            minimum_stroke_width: 1.0,
        }
    }
}

/// A rendered shape body and the view box that fits it.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgBody {
    /// The `<defs>` element, empty when the shape needs no definition.
    pub defs: String,
    /// One rendered `<path>` element per drawing path, in path order.
    ///
    /// A path that draws nothing renders as an empty string, so the list stays
    /// index-aligned with the shape's own paths and a caller can read one path's
    /// markup, or a run of them, without parsing the body back.
    pub elements: Vec<String>,
    /// The `<defs>` element and every `<path>` element, in path order.
    pub body: String,
    /// View box as `(x, y, width, height)`.
    pub view_box: (f32, f32, f32, f32),
}

impl SvgBody {
    /// Wraps the body in a standalone SVG document.
    pub fn document(&self) -> String {
        let (x, y, width, height) = self.view_box;
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\" width=\"{}\" height=\"{}\">{}</svg>",
            number(x),
            number(y),
            number(width),
            number(height),
            number(width),
            number(height),
            self.body,
        )
    }
}

/// Renders one shape.
pub(crate) fn body(shape: &Shape, options: &SvgOptions) -> Result<SvgBody, Error> {
    check_finite(shape, options)?;
    let mut defs = String::new();
    let mut elements: Vec<String> = Vec::with_capacity(shape.paths.len());
    for (index, path) in shape.paths.iter().enumerate() {
        match path {
            DrawPath::Fill {
                style,
                commands,
                winding,
            } => {
                if commands.is_empty() {
                    // A path that draws nothing still holds its place, so the
                    // elements stay index-aligned with the shape's own paths.
                    elements.push(String::new());
                    continue;
                }
                let rule = match winding {
                    Winding::NonZero => "nonzero",
                    Winding::EvenOdd => "evenodd",
                };
                let paint = paint(style, &mut defs, &format!("g{index}"))?;
                let data = path_data(commands);
                let mut element = String::new();
                write!(
                    element,
                    "<path d=\"{data}\" fill=\"{paint}\" fill-rule=\"{rule}\"{} />",
                    opacity("fill", style)
                )
                .expect("writing to a string cannot fail");
                elements.push(element);
            }
            DrawPath::Stroke {
                style,
                commands,
                closed,
            } => {
                if commands.is_empty() {
                    // A path that draws nothing still holds its place, so the
                    // elements stay index-aligned with the shape's own paths.
                    elements.push(String::new());
                    continue;
                }
                let data = outline(commands, *closed);
                let width = style.width.max(options.minimum_stroke_width);
                let miter = if style.join == Join::Miter {
                    format!(" stroke-miterlimit=\"{}\"", number(style.miter_limit))
                } else {
                    String::new()
                };
                let unaffected = if style.scale_mode == ScaleMode::Both {
                    String::new()
                } else {
                    String::from(" vector-effect=\"non-scaling-stroke\"")
                };
                let mut element = String::new();
                write!(
                    element,
                    "<path d=\"{data}\" fill=\"none\" stroke=\"{}\"",
                    style.color.hex()
                )
                .expect("writing to a string cannot fail");
                write!(element, " stroke-width=\"{}\"", number(width))
                    .expect("writing to a string cannot fail");
                write!(
                    element,
                    " stroke-linecap=\"{}\" stroke-linejoin=\"{}\"{miter}{unaffected}{} />",
                    cap(style.start_cap),
                    join(style.join),
                    stroke_opacity(style),
                )
                .expect("writing to a string cannot fail");
                elements.push(element);
            }
        }
    }
    let defs_element = if defs.is_empty() {
        String::new()
    } else {
        format!("<defs>{defs}</defs>")
    };
    let mut body = defs_element.clone();
    for element in &elements {
        body.push_str(element);
    }
    Ok(SvgBody {
        defs: defs_element,
        elements,
        body,
        view_box: (
            shape.bounds.x_min,
            shape.bounds.y_min,
            shape.bounds.width(),
            shape.bounds.height(),
        ),
    })
}

/// Returns the `fill` or `stroke` paint for a style, adding a gradient
/// definition when it needs one.
fn paint(style: &FillStyle, defs: &mut String, id: &str) -> Result<String, Error> {
    Ok(match style {
        FillStyle::Solid(color) => color.hex(),
        FillStyle::Linear(gradient) => {
            write_gradient(defs, "linearGradient", id, gradient, None)?;
            format!("url(#{id})")
        }
        FillStyle::Radial(gradient) => {
            write_gradient(defs, "radialGradient", id, gradient, None)?;
            format!("url(#{id})")
        }
        FillStyle::Focal {
            gradient,
            focal_point,
        } => {
            write_gradient(defs, "radialGradient", id, gradient, Some(*focal_point))?;
            format!("url(#{id})")
        }
    })
}

/// Writes one gradient definition.
fn write_gradient(
    defs: &mut String,
    element: &str,
    id: &str,
    gradient: &Gradient,
    focal_point: Option<f32>,
) -> Result<(), Error> {
    if gradient.stops.is_empty() {
        return Err(Error::unsupported("a gradient without stops", None, None));
    }
    let spread = match gradient.spread {
        Spread::Pad => "pad",
        Spread::Reflect => "reflect",
        Spread::Repeat => "repeat",
    };
    let interpolation = match gradient.interpolation {
        Interpolation::Rgb => "sRGB",
        Interpolation::LinearRgb => "linearRGB",
    };
    let geometry = if element == "linearGradient" {
        format!(
            "x1=\"{}\" y1=\"0\" x2=\"{}\" y2=\"0\"",
            number(-GRADIENT_EXTENT),
            number(GRADIENT_EXTENT)
        )
    } else {
        match focal_point {
            Some(focal) => format!(
                "cx=\"0\" cy=\"0\" r=\"{}\" fx=\"{}\" fy=\"0\"",
                number(GRADIENT_EXTENT),
                number(focal * GRADIENT_EXTENT)
            ),
            None => format!("cx=\"0\" cy=\"0\" r=\"{}\"", number(GRADIENT_EXTENT)),
        }
    };
    write!(
        defs,
        "<{element} id=\"{id}\" gradientUnits=\"userSpaceOnUse\" gradientTransform=\"{}\"",
        transform_attribute(&gradient.matrix)
    )
    .expect("writing to a string cannot fail");
    write!(
        defs,
        " spreadMethod=\"{spread}\" color-interpolation=\"{interpolation}\" {geometry}>"
    )
    .expect("writing to a string cannot fail");
    for stop in &gradient.stops {
        let offset = f32::from(stop.ratio) * 100.0 / 255.0;
        write!(
            defs,
            "<stop offset=\"{}%\" stop-color=\"{}\"{} />",
            number(offset),
            stop.color.hex(),
            if stop.color.a == 255 {
                String::new()
            } else {
                format!(
                    " stop-opacity=\"{}\"",
                    number(f32::from(stop.color.a) / 255.0)
                )
            }
        )
        .expect("writing to a string cannot fail");
    }
    write!(defs, "</{element}>").expect("writing to a string cannot fail");
    Ok(())
}

/// Writes the `d` attribute of a closed filling outline.
///
/// This is the entry point the symbol walker and the timeline bake step use for
/// the geometry of a filled path, which is also the geometry of a Flash vector
/// mask.
pub(crate) fn path_data(commands: &[Command]) -> String {
    outline(commands, true)
}

/// Writes the `d` attribute of one path.
pub(crate) fn outline(commands: &[Command], close: bool) -> String {
    let mut data = String::new();
    let mut start = None;
    let mut end = None;
    for command in commands {
        match *command {
            Command::MoveTo(point) => {
                if close && start.is_some() && start == end {
                    push(&mut data, "Z");
                }
                start = Some(point);
                end = Some(point);
                push(
                    &mut data,
                    &format!("M{} {}", number(point.x), number(point.y)),
                );
            }
            Command::LineTo(point) => {
                push(
                    &mut data,
                    &format!("L{} {}", number(point.x), number(point.y)),
                );
                end = Some(point);
            }
            Command::Quadratic { control, to } => {
                push(
                    &mut data,
                    &format!(
                        "Q{} {} {} {}",
                        number(control.x),
                        number(control.y),
                        number(to.x),
                        number(to.y)
                    ),
                );
                end = Some(to);
            }
            Command::Cubic {
                control_a,
                control_b,
                to,
            } => {
                push(
                    &mut data,
                    &format!(
                        "C{} {} {} {} {} {}",
                        number(control_a.x),
                        number(control_a.y),
                        number(control_b.x),
                        number(control_b.y),
                        number(to.x),
                        number(to.y)
                    ),
                );
                end = Some(to);
            }
        }
    }
    if close && start.is_some() && start == end {
        push(&mut data, "Z");
    }
    data
}

/// Appends one space-separated path command.
fn push(data: &mut String, command: &str) {
    if !data.is_empty() {
        data.push(' ');
    }
    data.push_str(command);
}

fn opacity(attribute: &str, style: &FillStyle) -> String {
    match style {
        FillStyle::Solid(color) if color.a != 255 => format!(
            " {attribute}-opacity=\"{}\"",
            number(f32::from(color.a) / 255.0)
        ),
        _ => String::new(),
    }
}

fn stroke_opacity(style: &StrokeStyle) -> String {
    if style.color.a == 255 {
        String::new()
    } else {
        format!(
            " stroke-opacity=\"{}\"",
            number(f32::from(style.color.a) / 255.0)
        )
    }
}

fn cap(cap: Cap) -> &'static str {
    match cap {
        Cap::Round => "round",
        Cap::None => "butt",
        Cap::Square => "square",
    }
}

fn join(join: Join) -> &'static str {
    match join {
        Join::Round => "round",
        Join::Bevel => "bevel",
        Join::Miter => "miter",
    }
}

/// Formats an SVG `transform` attribute for an affine matrix.
///
/// This is the form a gradient's own transform is written in, so a reader that
/// has to reproduce the markup — or compare against it — formats a matrix the
/// same way rather than re-implementing the layout.
pub fn transform_attribute(matrix: &Matrix) -> String {
    format!(
        "matrix({} {} {} {} {} {})",
        number(matrix.a),
        number(matrix.b),
        number(matrix.c),
        number(matrix.d),
        number(matrix.tx),
        number(matrix.ty),
    )
}

/// Rejects geometry that has no SVG representation.
///
/// A non-finite coordinate, stroke width or gradient transform would otherwise
/// be written as `NaN` and produce an unrenderable symbol, so it fails with the
/// character it belongs to instead.
fn check_finite(shape: &Shape, options: &SvgOptions) -> Result<(), Error> {
    let character = shape.id;
    let mut values = vec![
        shape.bounds.x_min,
        shape.bounds.y_min,
        shape.bounds.x_max,
        shape.bounds.y_max,
        options.minimum_stroke_width,
    ];
    for path in &shape.paths {
        for point in path.commands().iter().flat_map(|command| command.points()) {
            values.push(point.x);
            values.push(point.y);
        }
        match path {
            DrawPath::Stroke { style, .. } => {
                values.push(style.width);
                values.push(style.miter_limit);
            }
            DrawPath::Fill { style, .. } => match style {
                FillStyle::Linear(gradient)
                | FillStyle::Radial(gradient)
                | FillStyle::Focal { gradient, .. } => values.extend([
                    gradient.matrix.a,
                    gradient.matrix.b,
                    gradient.matrix.c,
                    gradient.matrix.d,
                    gradient.matrix.tx,
                    gradient.matrix.ty,
                ]),
                FillStyle::Solid(_) => {}
            },
        }
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(Error::malformed(
            format!("shape {character} has a non-finite coordinate, width or transform"),
            None,
        ));
    }
    Ok(())
}

/// Formats one number deterministically.
///
/// A finite value is written as the shortest decimal that reads back as the
/// same `f32`, so a source value of 819.2 is written `819.2` instead of the
/// binary approximation behind it. Values within [`EPSILON`] of zero are
/// written as zero.
///
/// This is the formatter every generated document is written with, so a reader
/// that has to reproduce a number the markup carries — the seam a bake or a
/// plan reads back — formats it the same way instead of guessing at a decimal.
pub fn number(value: f32) -> String {
    if !value.is_finite() || value.abs() < EPSILON {
        return String::from("0");
    }
    format!("{value}")
}
