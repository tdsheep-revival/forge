//! The JSON wire form shared by the compiler and the delivery writer.
//!
//! The delivered package and the readable diagnostics are both JSON, and both
//! must be stable: numbers are rounded to six decimals exactly once, matrices
//! and rectangles always serialize as their documented arrays, and the compact
//! encoder sorts keys and ends the document with a newline. Keeping those rules
//! in one place is what lets two builds of one resource produce identical bytes.
//!
//! Every encoder routes through [`serde_json::Value`], whose object is ordered
//! by key, so a serialized struct and a serialized map agree on key order
//! instead of following field declaration order.

use framewright::core::geometry::{Matrix, Rect};
use serde::Serialize;
use serde_json::Value;

/// Rounds a coordinate the way the delivered package expects.
///
/// Six decimals keep the generated JSON legible while staying far finer than
/// the source's own precision (one twip is `0.05` user units). The value is
/// first reduced to its shortest round-tripping decimal, because a 32-bit
/// coordinate's exact binary expansion would otherwise leak digits the source
/// never carried (`67.05` would round to `67.050003`); the rounding itself is
/// decimal and breaks ties to even, so an exactly representable half like
/// `1.1328125` becomes `1.132812`.
pub fn round6(value: f32) -> f64 {
    let decimal: f64 = value.to_string().parse().unwrap_or(f64::from(value));
    format!("{decimal:.6}").parse().unwrap_or(decimal)
}

/// Rounds a computed decimal to the delivered precision.
///
/// The same rule [`round6`] applies to coordinates: six decimals with decimal
/// ties broken to even, so an exactly representable half rounds the way the
/// recorded reference rounds it.
pub fn round_decimal(value: f64) -> f64 {
    format!("{value:.6}").parse().unwrap_or(value)
}

/// Encodes stored bytes for the JSON the job carries.
///
/// The only bytes the job carries are the assets a size pass stored in place of
/// markup: a JPEG-free, lossless encoding is not allowed to be mangled by JSON,
/// so they travel base64. The encoding is a transport step, and the decoded
/// bytes are the exact file the delivery publishes.
pub fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine as _;

    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Decodes stored bytes out of the JSON the job carries.
///
/// The payload is refused when it is not the encoding [`base64_encode`] wrote,
/// so a truncated or foreign payload fails the materialization instead of
/// producing a texture nothing measured.
pub fn base64_decode(encoded: &str) -> Result<Vec<u8>, base64::DecodeError> {
    use base64::Engine as _;

    base64::engine::general_purpose::STANDARD.decode(encoded)
}

/// Serializes a transform as `[a, b, c, d, tx, ty]`.
pub fn matrix_json(matrix: Matrix) -> Value {
    numbers([matrix.a, matrix.b, matrix.c, matrix.d, matrix.tx, matrix.ty])
}

/// Serializes a rectangle as `[min_x, min_y, width, height]`.
pub fn rect_json(rect: Rect) -> Value {
    numbers([rect.x_min, rect.y_min, rect.width(), rect.height()])
}

/// Serializes rounded coordinates as a JSON array.
pub fn numbers<const N: usize>(values: [f32; N]) -> Value {
    Value::Array(
        values
            .into_iter()
            .map(|value| number(round6(value)))
            .collect(),
    )
}

/// Builds a JSON number from a rounded `f64`.
pub fn number(value: f64) -> Value {
    Value::Number(serde_json::Number::from_f64(value).unwrap_or_else(|| 0.into()))
}

/// Encodes a value compactly with sorted keys and a trailing newline.
pub fn compact_json<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(&to_value(value)?)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Encodes a value readably with sorted keys and a trailing newline.
pub fn stable_json<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_string_pretty(&to_value(value)?)?.into_bytes();
    bytes.push(b'\n');
    Ok(bytes)
}

/// Renders a value with the key ordering every writer shares.
///
/// The order is imposed here rather than inherited: `serde_json`'s object is a
/// sorted map only while no crate in the dependency graph asks for
/// `preserve_order`, and the pinned player stack does ask for it. Sorting
/// explicitly keeps a delivered byte stream identical in both configurations
/// instead of quietly changing the moment a sibling crate is built.
pub fn to_value<T: Serialize>(value: &T) -> Result<Value, serde_json::Error> {
    Ok(sorted(serde_json::to_value(value)?))
}

/// Orders every object in a value by key, recursively.
pub fn sorted(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut fields: Vec<(String, Value)> = object.into_iter().collect();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, sorted(value)))
                    .collect(),
            )
        }
        Value::Array(values) => Value::Array(values.into_iter().map(sorted).collect()),
        other => other,
    }
}
