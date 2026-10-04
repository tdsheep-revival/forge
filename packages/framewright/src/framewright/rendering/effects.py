"""Color-transform and SVG filter composition."""

import math

from ..core.errors import ConversionError
from ..core.geometry import EPSILON, fmt, number
from ..core.models import VisualFilter

IDENTITY_COLOR_TRANSFORM = (1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0)

def neutral_color_transform(value: tuple[float, ...]) -> bool:
    return all(abs(a - b) < EPSILON for a, b in zip(value, (1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0)))


def color_transform_json(value: tuple[float, ...] | None) -> list[float] | None:
    if value is None or neutral_color_transform(value):
        return None
    # Flash additions are 8-bit channel offsets. JSON/Godot shader inputs use
    # normalized color components while retaining signed multipliers.
    return [number(component) for component in value[:4]] + [number(component / 255.0) for component in value[4:]]


def color_transform_svg(markup: str, value: tuple[float, ...] | None, prefix: str) -> str:
    """Bake a static Flash CXFORM into SVG without affecting sibling symbols."""
    if not markup or value is None or neutral_color_transform(value):
        return markup
    multipliers = value[:4]
    additions = [component / 255.0 for component in value[4:]]
    values = (
        f"{fmt(multipliers[0])} 0 0 0 {fmt(additions[0])} "
        f"0 {fmt(multipliers[1])} 0 0 {fmt(additions[1])} "
        f"0 0 {fmt(multipliers[2])} 0 {fmt(additions[2])} "
        f"0 0 0 {fmt(multipliers[3])} {fmt(additions[3])}"
    )
    filter_id = f"{prefix}_cx"
    return (
        f'<defs><filter id="{filter_id}" color-interpolation-filters="sRGB">'
        f'<feColorMatrix type="matrix" values="{values}"/></filter></defs>'
        f'<g filter="url(#{filter_id})">{markup}</g>'
    )


def filter_padding(filters: tuple[VisualFilter, ...]) -> tuple[float, float]:
    """A conservative source-pixel margin for SVG filter output."""
    horizontal = 0.0
    vertical = 0.0
    for visual_filter in filters:
        # Flash blur values describe the full blur extent.  SVG's standard
        # deviation is approximately half that value; three deviations catches
        # nearly all visible glow/blur energy.
        shadow_x = abs(visual_filter.distance * math.cos(math.radians(visual_filter.angle))) if visual_filter.kind == "drop_shadow" else 0.0
        shadow_y = abs(visual_filter.distance * math.sin(math.radians(visual_filter.angle))) if visual_filter.kind == "drop_shadow" else 0.0
        horizontal = max(horizontal, abs(visual_filter.blur_x) * 1.75 + shadow_x + 2.0)
        vertical = max(vertical, abs(visual_filter.blur_y) * 1.75 + shadow_y + 2.0)
    return horizontal, vertical


def filters_svg(markup: str, filters: tuple[VisualFilter, ...], prefix: str) -> str:
    """Approximate the corpus' authored Blur/Glow filters in SVG.

    Each filter is deliberately wrapped separately: SVG filter primitives are
    composited in source order, matching Flash's visual order closely enough
    for these non-knockout monster effects while keeping the generated SVG
    simple for Godot's importer.
    """
    result = markup
    for index, visual_filter in enumerate(filters):
        if not result:
            break
        filter_id = f"{prefix}_fx{index}"
        # Repeated Gaussian convolution combines by adding variances.
        pass_scale = math.sqrt(max(1, visual_filter.passes))
        std_x = max(abs(visual_filter.blur_x) * 0.5 * pass_scale, 0.01)
        std_y = max(abs(visual_filter.blur_y) * 0.5 * pass_scale, 0.01)
        if visual_filter.kind == "blur":
            definition = (
                f'<filter id="{filter_id}" x="-100%" y="-100%" width="300%" height="300%" '
                f'color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="{fmt(std_x)} {fmt(std_y)}"/>'
                "</filter>"
            )
        elif visual_filter.kind == "glow":
            assert visual_filter.color is not None
            opacity = max(0.0, min(1.0, (visual_filter.color.a / 255.0) * visual_filter.strength))
            if visual_filter.inner:
                # Inner glow = blurred source alpha clipped back to source.
                composite = '<feComposite in="blur" in2="SourceAlpha" operator="in" result="inside"/>'
                source = "inside"
            else:
                composite = ""
                source = "blur"
            merge = (
                '<feMerge><feMergeNode in="glow"/>'
                + ("" if visual_filter.knockout else '<feMergeNode in="SourceGraphic"/>')
                + "</feMerge>"
            )
            definition = (
                f'<filter id="{filter_id}" x="-100%" y="-100%" width="300%" height="300%" '
                f'color-interpolation-filters="sRGB">'
                f'<feGaussianBlur in="SourceAlpha" stdDeviation="{fmt(std_x)} {fmt(std_y)}" result="blur"/>'
                f"{composite}"
                f'<feFlood flood-color="{visual_filter.color.hex()}" flood-opacity="{fmt(opacity)}" result="tint"/>'
                f'<feComposite in="tint" in2="{source}" operator="in" result="glow"/>'
                f"{merge}</filter>"
            )
        elif visual_filter.kind == "drop_shadow":
            assert visual_filter.color is not None
            opacity = max(0.0, min(1.0, (visual_filter.color.a / 255.0) * visual_filter.strength))
            dx = visual_filter.distance * math.cos(math.radians(visual_filter.angle))
            dy = visual_filter.distance * math.sin(math.radians(visual_filter.angle))
            offset = f'<feOffset in="blur" dx="{fmt(dx)}" dy="{fmt(dy)}" result="shifted"/>'
            if visual_filter.inner:
                composite = '<feComposite in="shifted" in2="SourceAlpha" operator="in" result="shadow"/>'
            else:
                composite = '<feComposite in="tint" in2="shifted" operator="in" result="shadow"/>'
            merge = '<feMerge><feMergeNode in="shadow"/>' + ('' if visual_filter.knockout else '<feMergeNode in="SourceGraphic"/>') + '</feMerge>'
            definition = (
                f'<filter id="{filter_id}" x="-100%" y="-100%" width="300%" height="300%" color-interpolation-filters="sRGB">'
                f'<feGaussianBlur in="SourceAlpha" stdDeviation="{fmt(std_x)} {fmt(std_y)}" result="blur"/>'
                f'{offset}<feFlood flood-color="{visual_filter.color.hex()}" flood-opacity="{fmt(opacity)}" result="tint"/>'
                f'{composite}{merge}</filter>'
            )
        elif visual_filter.kind == "color_matrix":
            if len(visual_filter.color_matrix) != 20:
                raise ConversionError("Flash color matrix must have exactly twenty coefficients.")
            values = " ".join(fmt(value / 255.0 if index % 5 == 4 else value) for index, value in enumerate(visual_filter.color_matrix))
            definition = (
                f'<filter id="{filter_id}" x="-100%" y="-100%" width="300%" height="300%" color-interpolation-filters="sRGB">'
                f'<feColorMatrix type="matrix" values="{values}"/></filter>'
            )
        elif visual_filter.kind == "convolution":
            if len(visual_filter.kernel) != visual_filter.matrix_x * visual_filter.matrix_y:
                raise ConversionError("Flash convolution kernel dimensions do not match its values.")
            divisor = visual_filter.divisor
            if abs(divisor) < 1e-12:
                divisor = sum(visual_filter.kernel) or 1.0
            edge_mode = "duplicate" if visual_filter.clamp else "none"
            preserve_alpha = "true" if visual_filter.preserve_alpha else "false"
            kernel = " ".join(fmt(value) for value in visual_filter.kernel)
            definition = (
                f'<filter id="{filter_id}" x="-100%" y="-100%" width="300%" height="300%" color-interpolation-filters="sRGB">'
                f'<feConvolveMatrix order="{visual_filter.matrix_x} {visual_filter.matrix_y}" kernelMatrix="{kernel}" '
                f'divisor="{fmt(divisor)}" bias="{fmt(visual_filter.bias)}" edgeMode="{edge_mode}" preserveAlpha="{preserve_alpha}"/>'
                f'</filter>'
            )
        else:
            raise ConversionError(f"Unsupported visual filter {visual_filter.kind}.")
        result = f'<defs>{definition}</defs><g filter="url(#{filter_id})">{result}</g>'
    return result




def compose_color_transforms(
    outer: tuple[float, ...] | None, inner: tuple[float, ...] | None
) -> tuple[float, ...] | None:
    """Return the Flash CXFORM produced by applying ``inner`` then ``outer``.

    A parent MovieClip colour transform applies to the already-coloured child.
    Flash additions are still stored in native 8-bit units here; they are
    normalised only when the runtime JSON is emitted.
    """
    if outer is None and inner is None:
        return None
    parent = outer or IDENTITY_COLOR_TRANSFORM
    child = inner or IDENTITY_COLOR_TRANSFORM
    result = tuple(
        child[index] * parent[index] for index in range(4)
    ) + tuple(
        child[index + 4] * parent[index] + parent[index + 4] for index in range(4)
    )
    return None if neutral_color_transform(result) else result
