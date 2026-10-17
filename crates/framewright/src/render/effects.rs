//! Color transforms and the SVG approximation of authored filters.
//!
//! A placement's color transform is baked into the SVG of the subtree it
//! affects, and its visual filters are approximated with SVG filter primitives.
//! Both wrap markup instead of rewriting geometry, so one symbol body can be
//! reused under different transforms without being re-rendered, and each
//! wrapper gets its own generated ids so two placements never share a
//! definition.

use std::fmt::Write;

use crate::core::color::ColorTransform;
use crate::render::svg::number;
use crate::source::{Error, Filter};

/// Channel differences closer to zero than this count as no difference.
const EPSILON: f32 = 1e-7;
/// Divisors closer to zero than this mean "divide by the kernel sum".
const DIVISOR_EPSILON: f32 = 1e-12;
/// The smallest gaussian standard deviation an SVG filter can usefully take.
const MINIMUM_STANDARD_DEVIATION: f32 = 0.01;
/// The filter region, as a percentage, that covers blurred and offset output.
const FILTER_REGION: &str = "x=\"-100%\" y=\"-100%\" width=\"300%\" height=\"300%\"";

/// Returns the transform produced by applying `inner` and then `outer`.
///
/// A parent movie clip's color transform applies to the already colored child,
/// so multipliers multiply and a child's addition is scaled by the parent's
/// multiplier before the parent's own addition is added. Additions stay in the
/// model's 8-bit channel units. The result is `None` when it leaves every
/// channel unchanged, which is how "no transform" is represented.
pub fn compose(
    outer: Option<&ColorTransform>,
    inner: Option<&ColorTransform>,
) -> Option<ColorTransform> {
    if outer.is_none() && inner.is_none() {
        return None;
    }
    let parent = outer.copied().unwrap_or(ColorTransform::IDENTITY);
    let child = inner.copied().unwrap_or(ColorTransform::IDENTITY);
    let mut result = ColorTransform {
        multiply: [0.0; 4],
        offset: [0.0; 4],
    };
    for index in 0..4 {
        result.multiply[index] = child.multiply[index] * parent.multiply[index];
        result.offset[index] = child.offset[index] * parent.multiply[index] + parent.offset[index];
    }
    if is_neutral(&result) {
        None
    } else {
        Some(result)
    }
}

/// Whether a transform leaves every channel unchanged.
pub fn is_neutral(transform: &ColorTransform) -> bool {
    transform
        .multiply
        .iter()
        .all(|value| (value - 1.0).abs() < EPSILON)
        && transform.offset.iter().all(|value| value.abs() < EPSILON)
}

/// Wraps markup in an SVG color-matrix filter for a static color transform.
///
/// Baking the transform into a filter keeps it inside its own subtree: a
/// sibling symbol never inherits it the way an inherited `fill` or `opacity`
/// would. Empty markup, no transform and a neutral transform return the markup
/// unchanged, so a placement that carries no color costs no elements.
pub fn color_transform_svg(
    markup: &str,
    transform: Option<&ColorTransform>,
    prefix: &str,
) -> String {
    let Some(transform) = transform else {
        return markup.to_string();
    };
    if markup.is_empty() || is_neutral(transform) {
        return markup.to_string();
    }
    let multiply = transform.multiply;
    let offset = transform.offset.map(|channel| channel / 255.0);
    let values = format!(
        "{} 0 0 0 {} 0 {} 0 0 {} 0 0 {} 0 {} 0 0 0 {} {}",
        number(multiply[0]),
        number(offset[0]),
        number(multiply[1]),
        number(offset[1]),
        number(multiply[2]),
        number(offset[2]),
        number(multiply[3]),
        number(offset[3]),
    );
    let filter_id = format!("{prefix}_cx");
    format!(
        "<defs><filter id=\"{filter_id}\" color-interpolation-filters=\"sRGB\">\
         <feColorMatrix type=\"matrix\" values=\"{values}\"/></filter></defs>\
         <g filter=\"url(#{filter_id})\">{markup}</g>"
    )
}

/// A conservative source-pixel margin for the SVG filters of a placement.
///
/// SVG filter output extends past the source artwork, so a symbol's bounds must
/// grow with it. A flash blur describes the full blur extent, whose standard
/// deviation is about half of it; three deviations catch nearly all visible
/// energy, and the extra pixels cover the shadow offset and antialiasing. The
/// margin is vertical and horizontal per filter, taking the widest one.
pub fn filter_padding(filters: &[Filter]) -> (f32, f32) {
    let mut horizontal: f32 = 0.0;
    let mut vertical: f32 = 0.0;
    for filter in filters {
        let (blur_x, blur_y) = blur_extent(filter);
        let (shadow_x, shadow_y) = match filter {
            Filter::DropShadow(shadow) => {
                let radians = shadow.angle.to_radians();
                (
                    (shadow.distance * radians.cos()).abs(),
                    (shadow.distance * radians.sin()).abs(),
                )
            }
            _ => (0.0, 0.0),
        };
        horizontal = horizontal.max(blur_x.abs() * 1.75 + shadow_x + 2.0);
        vertical = vertical.max(blur_y.abs() * 1.75 + shadow_y + 2.0);
    }
    (horizontal, vertical)
}

/// Approximates the source's blur/glow/drop-shadow/color-matrix/convolution
/// filters in SVG.
///
/// Each filter is wrapped separately: SVG filter primitives composite in source
/// order, which matches Flash's visual order closely enough for these
/// non-knockout effects while keeping the generated SVG simple for an importer.
/// Ids are `{prefix}_fx{i}`, so equal placements still produce equal markup.
pub fn filters_svg(markup: &str, filters: &[Filter], prefix: &str) -> Result<String, Error> {
    let mut result = markup.to_string();
    for (index, filter) in filters.iter().enumerate() {
        if result.is_empty() {
            break;
        }
        let filter_id = format!("{prefix}_fx{index}");
        let (standard_x, standard_y) = standard_deviations(filter);
        let definition = match filter {
            Filter::Blur(_) => format!(
                "<filter id=\"{filter_id}\" {FILTER_REGION} color-interpolation-filters=\"sRGB\">\
                 <feGaussianBlur stdDeviation=\"{} {}\"/></filter>",
                number(standard_x),
                number(standard_y),
            ),
            Filter::Glow(glow) => {
                let opacity = flood_opacity(glow.color.a, glow.strength);
                // An inner glow is the blurred source alpha clipped back onto
                // the source; otherwise the blur itself is the glow coverage.
                let (composite, source) = if glow.inner {
                    (
                        "<feComposite in=\"blur\" in2=\"SourceAlpha\" operator=\"in\" result=\"inside\"/>",
                        "inside",
                    )
                } else {
                    ("", "blur")
                };
                let merge = format!(
                    "<feMerge><feMergeNode in=\"glow\"/>{}</feMerge>",
                    graphic_merge_node(glow.knockout)
                );
                format!(
                    "<filter id=\"{filter_id}\" {FILTER_REGION} color-interpolation-filters=\"sRGB\">\
                     <feGaussianBlur in=\"SourceAlpha\" stdDeviation=\"{} {}\" result=\"blur\"/>\
                     {composite}\
                     <feFlood flood-color=\"{}\" flood-opacity=\"{}\" result=\"tint\"/>\
                     <feComposite in=\"tint\" in2=\"{source}\" operator=\"in\" result=\"glow\"/>\
                     {merge}</filter>",
                    number(standard_x),
                    number(standard_y),
                    glow.color.hex(),
                    number(opacity),
                )
            }
            Filter::DropShadow(shadow) => {
                let opacity = flood_opacity(shadow.color.a, shadow.strength);
                let radians = shadow.angle.to_radians();
                let dx = shadow.distance * radians.cos();
                let dy = shadow.distance * radians.sin();
                // An inner shadow passes the source coverage; an outer one
                // passes the offset alpha, tinted by the flood.
                let composite = if shadow.inner {
                    "<feComposite in=\"shifted\" in2=\"SourceAlpha\" operator=\"in\" result=\"shadow\"/>"
                } else {
                    "<feComposite in=\"tint\" in2=\"shifted\" operator=\"in\" result=\"shadow\"/>"
                };
                let merge = format!(
                    "<feMerge><feMergeNode in=\"shadow\"/>{}</feMerge>",
                    graphic_merge_node(shadow.knockout)
                );
                format!(
                    "<filter id=\"{filter_id}\" {FILTER_REGION} color-interpolation-filters=\"sRGB\">\
                     <feGaussianBlur in=\"SourceAlpha\" stdDeviation=\"{} {}\" result=\"blur\"/>\
                     <feOffset in=\"blur\" dx=\"{}\" dy=\"{}\" result=\"shifted\"/>\
                     <feFlood flood-color=\"{}\" flood-opacity=\"{}\" result=\"tint\"/>\
                     {composite}{merge}</filter>",
                    number(standard_x),
                    number(standard_y),
                    number(dx),
                    number(dy),
                    shadow.color.hex(),
                    number(opacity),
                )
            }
            Filter::ColorMatrix(matrix) => {
                let values = matrix
                    .coefficients
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        // Every fifth coefficient is an addition, stored in
                        // 8-bit channel units.
                        let scaled = if index % 5 == 4 {
                            value / 255.0
                        } else {
                            *value
                        };
                        number(scaled)
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                format!(
                    "<filter id=\"{filter_id}\" {FILTER_REGION} color-interpolation-filters=\"sRGB\">\
                     <feColorMatrix type=\"matrix\" values=\"{values}\"/></filter>"
                )
            }
            Filter::Convolution(convolution) => {
                if convolution.kernel.len()
                    != usize::from(convolution.columns) * usize::from(convolution.rows)
                {
                    return Err(Error::unsupported(
                        "a convolution kernel whose dimensions do not match its values",
                        None,
                        None,
                    ));
                }
                let divisor = if convolution.divisor.abs() < DIVISOR_EPSILON {
                    // The source's default divisor is the kernel sum, and a
                    // sum of zero would divide by zero.
                    let sum: f32 = convolution.kernel.iter().sum();
                    if sum == 0.0 { 1.0 } else { sum }
                } else {
                    convolution.divisor
                };
                let edge_mode = if convolution.clamp {
                    "duplicate"
                } else {
                    "none"
                };
                let kernel = convolution
                    .kernel
                    .iter()
                    .map(|value| number(*value))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!(
                    "<filter id=\"{filter_id}\" {FILTER_REGION} color-interpolation-filters=\"sRGB\">\
                     <feConvolveMatrix order=\"{} {}\" kernelMatrix=\"{kernel}\" \
                     divisor=\"{}\" bias=\"{}\" edgeMode=\"{edge_mode}\" preserveAlpha=\"{}\"/>\
                     </filter>",
                    convolution.columns,
                    convolution.rows,
                    number(divisor),
                    number(convolution.bias),
                    convolution.preserve_alpha,
                )
            }
        };
        let mut wrapped = String::new();
        write!(wrapped, "<defs>{definition}</defs>").expect("writing to a string cannot fail");
        write!(wrapped, "<g filter=\"url(#{filter_id})\">{result}</g>")
            .expect("writing to a string cannot fail");
        result = wrapped;
    }
    Ok(result)
}

/// Returns the blur extent a filter applies to each axis.
fn blur_extent(filter: &Filter) -> (f32, f32) {
    match filter {
        Filter::DropShadow(shadow) => (shadow.blur_x, shadow.blur_y),
        Filter::Blur(blur) => (blur.blur_x, blur.blur_y),
        Filter::Glow(glow) => (glow.blur_x, glow.blur_y),
        // A convolution and a color matrix do not blur the source.
        Filter::Convolution(_) | Filter::ColorMatrix(_) => (0.0, 0.0),
    }
}

/// Returns the gaussian standard deviation a filter blurs with.
///
/// Repeated gaussian passes combine by adding variances, so the authored pass
/// count scales the deviation by the square root of the number of passes.
fn standard_deviations(filter: &Filter) -> (f32, f32) {
    let (blur_x, blur_y) = blur_extent(filter);
    let passes = match filter {
        Filter::DropShadow(shadow) => shadow.passes,
        Filter::Blur(blur) => blur.passes,
        Filter::Glow(glow) => glow.passes,
        Filter::Convolution(_) | Filter::ColorMatrix(_) => 1,
    };
    let pass_scale = f32::from(passes).max(1.0).sqrt();
    (
        (blur_x.abs() * 0.5 * pass_scale).max(MINIMUM_STANDARD_DEVIATION),
        (blur_y.abs() * 0.5 * pass_scale).max(MINIMUM_STANDARD_DEVIATION),
    )
}

/// Returns the flood opacity of a tinted filter, clamped to a usable range.
fn flood_opacity(alpha: u8, strength: f32) -> f32 {
    ((f32::from(alpha) / 255.0) * strength).clamp(0.0, 1.0)
}

/// Returns the merge node that keeps the source graphic, unless it is knocked out.
fn graphic_merge_node(knockout: bool) -> &'static str {
    if knockout {
        ""
    } else {
        "<feMergeNode in=\"SourceGraphic\"/>"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::color::Color;
    use crate::source::{Blur, Convolution, DropShadow};

    fn transform(multiply: [f32; 4], offset: [f32; 4]) -> ColorTransform {
        ColorTransform { multiply, offset }
    }

    fn blur(passes: u8) -> Filter {
        Filter::Blur(Blur {
            blur_x: 4.0,
            blur_y: 2.0,
            passes,
        })
    }

    #[test]
    fn compose_scales_the_child_addition_by_the_parent_multiplier() {
        let parent = transform([0.5, 0.5, 0.5, 0.5], [10.0, 20.0, 30.0, 40.0]);
        let child = transform([1.0, 0.5, 0.25, 1.0], [8.0, 16.0, 24.0, 32.0]);
        let composed = compose(Some(&parent), Some(&child)).expect("a combined transform");
        assert_eq!(composed.multiply, [0.5, 0.25, 0.125, 0.5]);
        assert_eq!(composed.offset, [14.0, 28.0, 42.0, 56.0]);
    }

    #[test]
    fn compose_reports_a_neutral_result_as_no_transform() {
        assert_eq!(compose(None, None), None);
        let identity = ColorTransform::IDENTITY;
        assert_eq!(compose(Some(&identity), Some(&identity)), None);
        assert_eq!(compose(Some(&identity), None), None);
        assert_eq!(compose(None, Some(&identity)), None);
        // A tiny float difference still counts as no difference.
        let almost = transform([1.0, 1.0, 1.0, 1.0 + EPSILON / 2.0], [0.0; 4]);
        assert!(is_neutral(&almost));
        assert_eq!(compose(Some(&almost), None), None);
        // A real change survives, and the missing side is the identity.
        let dark = transform([0.5, 1.0, 1.0, 1.0], [0.0; 4]);
        assert_eq!(
            compose(None, Some(&dark)),
            Some(transform([0.5, 1.0, 1.0, 1.0], [0.0; 4]))
        );
    }

    #[test]
    fn color_transform_svg_bakes_the_matrix_and_leaves_neutral_markup_alone() {
        let dark = transform([0.5, 1.0, 1.0, 0.5], [0.0, 51.0, 0.0, -25.5]);
        assert_eq!(
            color_transform_svg("<g>m</g>", Some(&dark), "p0"),
            "<defs><filter id=\"p0_cx\" color-interpolation-filters=\"sRGB\">\
             <feColorMatrix type=\"matrix\" values=\"0.5 0 0 0 0 0 1 0 0 0.2 0 0 1 0 0 0 0 0 0.5 -0.1\"/>\
             </filter></defs><g filter=\"url(#p0_cx)\"><g>m</g></g>"
        );
        assert_eq!(color_transform_svg("<g>m</g>", None, "p0"), "<g>m</g>");
        assert_eq!(
            color_transform_svg("<g>m</g>", Some(&ColorTransform::IDENTITY), "p0"),
            "<g>m</g>"
        );
        assert_eq!(
            color_transform_svg("", Some(&dark), "p0"),
            "",
            "an empty subtree needs no filter"
        );
    }

    #[test]
    fn filter_padding_covers_blur_along_each_axis() {
        let filters = vec![
            Filter::Blur(Blur {
                blur_x: 4.0,
                blur_y: 2.0,
                passes: 1,
            }),
            Filter::DropShadow(DropShadow {
                color: Color::new(0, 0, 0, 128),
                blur_x: 0.0,
                blur_y: 0.0,
                angle: 0.0,
                distance: 10.0,
                strength: 1.0,
                inner: false,
                knockout: false,
                passes: 1,
            }),
        ];
        let (horizontal, vertical) = filter_padding(&filters);
        // Blur 4 -> 4 * 1.75 + 2 = 9, the shadow reaches 10 + 2 = 12.
        assert_eq!(horizontal, 12.0);
        // Blur 2 -> 2 * 1.75 + 2 = 5.5, the shadow contributes no vertical offset.
        assert_eq!(vertical, 5.5);
        assert_eq!(filter_padding(&[]), (0.0, 0.0));
    }

    #[test]
    fn filters_svg_nests_one_filter_per_source_filter() {
        let wrapped = filters_svg(
            "<g>m</g>",
            &[
                Filter::Blur(Blur {
                    blur_x: 4.0,
                    blur_y: 2.0,
                    passes: 4,
                }),
                Filter::Blur(Blur {
                    blur_x: 2.0,
                    blur_y: 0.0,
                    passes: 0,
                }),
            ],
            "p0",
        )
        .expect("blur filters are representable");
        // Four passes add variances, so the first deviation doubles; the second
        // filter has no passes, so it keeps one pass and clamps its vertical
        // deviation to the floor.
        assert_eq!(
            wrapped,
            "<defs><filter id=\"p0_fx1\" x=\"-100%\" y=\"-100%\" width=\"300%\" height=\"300%\" \
             color-interpolation-filters=\"sRGB\"><feGaussianBlur stdDeviation=\"1 0.01\"/>\
             </filter></defs><g filter=\"url(#p0_fx1)\">\
             <defs><filter id=\"p0_fx0\" x=\"-100%\" y=\"-100%\" width=\"300%\" height=\"300%\" \
             color-interpolation-filters=\"sRGB\"><feGaussianBlur stdDeviation=\"4 2\"/></filter></defs>\
             <g filter=\"url(#p0_fx0)\"><g>m</g></g></g>"
        );
    }

    #[test]
    fn filters_svg_leaves_empty_markup_alone() {
        assert_eq!(
            filters_svg("", &[blur(1)], "p0").expect("no filters apply"),
            ""
        );
    }

    #[test]
    fn a_color_matrix_filter_scales_only_its_additions() {
        let matrix = Filter::ColorMatrix(crate::source::ColorMatrix {
            coefficients: [
                1.0, 0.0, 0.0, 0.0, 255.0, //
                0.0, 0.5, 0.0, 0.0, 0.0, //
                0.0, 0.0, 1.0, 0.0, 51.0, //
                0.0, 0.0, 0.0, 1.0, 0.0,
            ],
        });
        let wrapped = filters_svg("<g>m</g>", &[matrix], "p1").expect("a color matrix renders");
        assert!(
            wrapped.contains(
                "<feColorMatrix type=\"matrix\" \
                 values=\"1 0 0 0 1 0 0.5 0 0 0 0 0 1 0 0.2 0 0 0 1 0\"/>"
            ),
            "additions are normalized, multipliers are kept: {wrapped}",
        );
        assert!(wrapped.contains("<g filter=\"url(#p1_fx0)\"><g>m</g></g>"));
    }

    #[test]
    fn a_glow_floods_the_blurred_alpha_and_keeps_the_source() {
        let glow = Filter::Glow(crate::source::Glow {
            color: Color::new(255, 0, 0, 128),
            blur_x: 4.0,
            blur_y: 2.0,
            strength: 1.0,
            inner: false,
            knockout: false,
            passes: 1,
        });
        let wrapped = filters_svg("<g>m</g>", &[glow], "p2").expect("a glow renders");
        assert!(
            wrapped.contains(
                "<feGaussianBlur in=\"SourceAlpha\" stdDeviation=\"2 1\" result=\"blur\"/>"
            )
        );
        assert!(wrapped.contains("<feFlood flood-color=\"#ff0000\""));
        assert!(
            wrapped.contains(
                "<feComposite in=\"tint\" in2=\"blur\" operator=\"in\" result=\"glow\"/>"
            )
        );
        assert!(wrapped.contains(
            "<feMerge><feMergeNode in=\"glow\"/><feMergeNode in=\"SourceGraphic\"/></feMerge>"
        ));

        // An inner, knockout glow clips the blurred alpha onto the source and
        // drops the source graphic from the merge.
        let inner = Filter::Glow(crate::source::Glow {
            color: Color::new(255, 0, 0, 128),
            blur_x: 4.0,
            blur_y: 2.0,
            strength: 1.0,
            inner: true,
            knockout: true,
            passes: 1,
        });
        let wrapped = filters_svg("<g>m</g>", &[inner], "p2").expect("an inner glow renders");
        assert!(wrapped.contains(
            "<feComposite in=\"blur\" in2=\"SourceAlpha\" operator=\"in\" result=\"inside\"/>"
        ));
        assert!(wrapped.contains("in2=\"inside\""));
        assert!(
            !wrapped.contains("SourceGraphic"),
            "a knockout glow drops the source: {wrapped}",
        );
    }

    #[test]
    fn a_drop_shadow_offsets_by_distance_and_angle_in_degrees() {
        let shadow = Filter::DropShadow(DropShadow {
            color: Color::new(0, 0, 0, 255),
            blur_x: 4.0,
            blur_y: 4.0,
            angle: 0.0,
            distance: 10.0,
            strength: 1.0,
            inner: false,
            knockout: false,
            passes: 1,
        });
        let wrapped = filters_svg("<g>m</g>", &[shadow], "p3").expect("a shadow renders");
        assert!(
            wrapped.contains("<feOffset in=\"blur\" dx=\"10\" dy=\"0\" result=\"shifted\"/>"),
            "zero degrees offsets to the right: {wrapped}",
        );
        assert!(wrapped.contains(
            "<feComposite in=\"tint\" in2=\"shifted\" operator=\"in\" result=\"shadow\"/>"
        ));
        assert!(wrapped.contains(
            "<feMerge><feMergeNode in=\"shadow\"/><feMergeNode in=\"SourceGraphic\"/></feMerge>"
        ));

        let turned = Filter::DropShadow(DropShadow {
            color: Color::new(0, 0, 0, 255),
            blur_x: 4.0,
            blur_y: 4.0,
            angle: 90.0,
            distance: 10.0,
            strength: 1.0,
            inner: false,
            knockout: false,
            passes: 1,
        });
        let wrapped = filters_svg("<g>m</g>", &[turned], "p3").expect("a shadow renders");
        assert!(
            wrapped.contains("dy=\"10\" result=\"shifted\""),
            "a quarter turn offsets downwards: {wrapped}",
        );
    }

    #[test]
    fn a_convolution_defaults_its_divisor_to_the_kernel_sum() {
        let convolution = Convolution {
            columns: 3,
            rows: 3,
            divisor: 0.0,
            bias: 0.0,
            kernel: vec![1.0; 9],
            default_color: Color::new(0, 0, 0, 0),
            clamp: true,
            preserve_alpha: false,
        };
        let wrapped = filters_svg("<g>m</g>", &[Filter::Convolution(convolution)], "p0")
            .expect("a convolution renders");
        assert!(
            wrapped.contains(
                "<feConvolveMatrix order=\"3 3\" kernelMatrix=\"1 1 1 1 1 1 1 1 1\" \
                 divisor=\"9\" bias=\"0\" edgeMode=\"duplicate\" preserveAlpha=\"false\"/>"
            ),
            "a zero divisor falls back to the kernel sum: {wrapped}",
        );
    }

    #[test]
    fn a_convolution_kernel_that_does_not_match_its_order_is_rejected() {
        let convolution = Convolution {
            columns: 3,
            rows: 3,
            divisor: 1.0,
            bias: 0.0,
            kernel: vec![1.0; 4],
            default_color: Color::new(0, 0, 0, 0),
            clamp: false,
            preserve_alpha: true,
        };
        assert!(filters_svg("<g>m</g>", &[Filter::Convolution(convolution)], "p0").is_err());
    }
}
