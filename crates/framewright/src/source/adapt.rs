//! Conversions from the pinned Ruffle decoder types into the owned model.
//!
//! Twips become user units (pixels) here and nowhere else. Values whose source
//! representation is exact are converted exactly: a frame rate stays a rational
//! number, and a color transform keeps the source's per-channel multiplication
//! and 8-bit addition conventions.

use swf::{
    ColorTransform as SwfColorTransform, Fixed8, Matrix as SwfMatrix, Point as SwfPoint,
    Rectangle as SwfRectangle, SwfStr, Twips,
};

use super::BlendMode;
use crate::core::color::{Color, ColorTransform};
use crate::core::geometry::{FrameRate, Matrix, Point, Rect};

/// Convertible scalars from the source's fixed-point encoding.
const FIXED8_DENOMINATOR: u32 = 256;
/// Twips per user unit (pixel).
const TWIPS_PER_PIXEL: f64 = 20.0;

/// Converts a source rectangle in twips.
pub(crate) fn rect(source: &SwfRectangle<Twips>) -> Rect {
    Rect::new(
        pixels(source.x_min),
        pixels(source.y_min),
        pixels(source.x_max),
        pixels(source.y_max),
    )
}

/// Converts a source point in twips.
pub(crate) fn point(source: SwfPoint<Twips>) -> Point {
    Point::new(pixels(source.x), pixels(source.y))
}

/// Converts a source affine transform.
pub(crate) fn matrix(source: &SwfMatrix) -> Matrix {
    Matrix {
        a: fixed16(source.a),
        b: fixed16(source.b),
        c: fixed16(source.c),
        d: fixed16(source.d),
        tx: pixels(source.tx),
        ty: pixels(source.ty),
    }
}

/// Converts a source color.
pub(crate) const fn color(source: swf::Color) -> Color {
    Color::new(source.r, source.g, source.b, source.a)
}

/// Converts a source color transform.
pub(crate) fn color_transform(source: &SwfColorTransform) -> ColorTransform {
    ColorTransform {
        multiply: [
            fixed8(source.r_multiply),
            fixed8(source.g_multiply),
            fixed8(source.b_multiply),
            fixed8(source.a_multiply),
        ],
        offset: [
            f32::from(source.r_add),
            f32::from(source.g_add),
            f32::from(source.b_add),
            f32::from(source.a_add),
        ],
    }
}

/// Converts a source frame rate into its exact rational value.
pub(crate) fn frame_rate(source: Fixed8) -> FrameRate {
    FrameRate::new(u32::from(source.get() as u16), FIXED8_DENOMINATOR)
}

/// Converts a source string, decoding per the document's version.
pub(crate) fn string(source: &SwfStr, version: u8) -> String {
    source.to_string_lossy(SwfStr::encoding_for_version(version))
}

/// Converts a source blend mode.
pub(crate) fn blend_mode(source: swf::BlendMode) -> BlendMode {
    match source {
        swf::BlendMode::Normal => BlendMode::Normal,
        swf::BlendMode::Layer => BlendMode::Layer,
        swf::BlendMode::Multiply => BlendMode::Multiply,
        swf::BlendMode::Screen => BlendMode::Screen,
        swf::BlendMode::Lighten => BlendMode::Lighten,
        swf::BlendMode::Darken => BlendMode::Darken,
        swf::BlendMode::Difference => BlendMode::Difference,
        swf::BlendMode::Add => BlendMode::Add,
        swf::BlendMode::Subtract => BlendMode::Subtract,
        swf::BlendMode::Invert => BlendMode::Invert,
        swf::BlendMode::Alpha => BlendMode::Alpha,
        swf::BlendMode::Erase => BlendMode::Erase,
        swf::BlendMode::Overlay => BlendMode::Overlay,
        swf::BlendMode::HardLight => BlendMode::HardLight,
    }
}

/// Converts a twip value into user units.
fn pixels(twips: Twips) -> f32 {
    (twips.get() as f64 / TWIPS_PER_PIXEL) as f32
}

/// Converts a 16.16 fixed-point value into a float.
pub(crate) fn fixed16(value: swf::Fixed16) -> f32 {
    value.to_f64() as f32
}

/// Converts an 8.8 fixed-point value into its exact fraction.
pub(crate) fn fixed8(value: Fixed8) -> f32 {
    f32::from(value.get()) / FIXED8_DENOMINATOR as f32
}
