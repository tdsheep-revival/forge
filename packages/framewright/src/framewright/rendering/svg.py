"""SVG path, gradient, and shape-rendering helpers."""

from collections import Counter
from dataclasses import replace

from ..core.errors import ConversionError
from ..core.geometry import IDENTITY, TWIPS_PER_PIXEL, Matrix, fmt
from ..core.models import FillStyle, Point, Segment, ShapeDefinition


def shared_opaque_edges(shape: ShapeDefinition) -> dict[tuple[int, int], list[Segment]]:
    """Find exact reversed boundaries between opaque solid fills."""
    owners: dict[Segment, set[int]] = {}
    for index, edges in shape.fill_segments.items():
        style = shape.fills[index]
        if style is None or style.kind != "solid" or style.color is None or style.color.a != 255:
            continue
        for edge in edges:
            owners.setdefault(edge, set()).add(index)
    shared: dict[tuple[int, int], list[Segment]] = {}
    for edge, indices in owners.items():
        for index in sorted(indices):
            for other in sorted(owners.get(edge.reversed(), ())):
                if index < other:
                    shared.setdefault((index, other), []).append(edge)
    return shared


def union_boundary(edges: list[Segment]) -> list[Segment]:
    """Cancel exact opposite interior edges without filling silhouette holes."""
    boundary: Counter[Segment] = Counter()
    for edge in edges:
        opposite = edge.reversed()
        if boundary[opposite]:
            boundary[opposite] -= 1
        else:
            boundary[edge] += 1
    return list(boundary.elements())


def shape_svg_body(shape: ShapeDefinition, transform: Matrix, prefix: str) -> str:
    """Render one passive shape model under a static-parent transform."""
    if len(shape.paint_layers) < 2:
        return _shape_layer_svg(shape, transform, prefix)
    layers = []
    fill_start = line_start = 0
    for index, (fill_end, line_end) in enumerate(shape.paint_layers):
        layer = replace(
            shape,
            fill_segments={i: edges for i, edges in shape.fill_segments.items()
                           if fill_start < i <= fill_end},
            line_segments={i: edges for i, edges in shape.line_segments.items()
                           if line_start < i <= line_end},
        )
        layers.append(_shape_layer_svg(layer, IDENTITY, f"{prefix}_layer{index}"))
        fill_start, line_start = fill_end, line_end
    inner = "".join(layers)
    if not inner:
        return ""
    if transform == IDENTITY:
        return f"<g>{inner}</g>"
    return f'<g transform="{transform.svg()}">{inner}</g>'


def _shape_layer_svg(shape: ShapeDefinition, transform: Matrix, prefix: str) -> str:
    """Paint one SWF drawing layer's fills, then its strokes."""
    defs: list[str] = []
    paths: list[str] = []

    def paint_for(style: FillStyle, target: str, style_index: int) -> tuple[str, str]:
        if style.kind == "solid":
            assert style.color is not None
            return style.color.hex(), style.color.opacity_attr(target)
        if style.kind in ("linear", "radial", "focal"):
            gradient_id = f"{prefix}_{target[0]}{style_index}"
            defs.append(gradient_svg(gradient_id, style))
            return f"url(#{gradient_id})", ""
        raise ConversionError(f"Shape {shape.character_id} uses unsupported fill {style.kind}.")

    # Put coverage only beneath the shared boundary, in an adjacent color.
    # A whole-component base can leak unrelated colors at other boundaries.
    # Clip each seam underlay to the two fills' union to retain exterior edges
    # and holes. Two logical pixels cover a raster pixel at fractional edges;
    # the original fill paths still determine the visible color boundary.
    for (left, right), edges in sorted(shared_opaque_edges(shape).items()):
        clip_id = f"{prefix}_seam_{left}_{right}"
        boundary = union_boundary(shape.fill_segments[left] + shape.fill_segments[right])
        silhouette = segments_to_path(boundary, close=True)
        defs.append(f'<clipPath id="{clip_id}"><path d="{silhouette}" fill-rule="evenodd" clip-rule="evenodd"/></clipPath>')
        style = shape.fills[left]
        assert style is not None and style.color is not None
        seam = segments_to_path(edges, close=False)
        paths.append(
            f'<g clip-path="url(#{clip_id})"><path d="{seam}" fill="none" '
            f'stroke="{style.color.hex()}" stroke-width="2" stroke-linecap="butt" '
            'stroke-linejoin="round"/></g>'
        )
    for style_index in sorted(shape.fill_segments):
        style = shape.fills[style_index]
        if style is None:
            continue
        path = segments_to_path(shape.fill_segments[style_index], close=True)
        if not path:
            continue
        paint, opacity = paint_for(style, "fill", style_index)
        paths.append(f'<path d="{path}" fill="{paint}" fill-rule="evenodd"{opacity}/>')
    for style_index in sorted(shape.line_segments):
        style = shape.lines[style_index]
        if style is None:
            continue
        path = segments_to_path(shape.line_segments[style_index], close=False)
        if not path:
            continue
        if style.fill is not None:
            paint, opacity = paint_for(style.fill, "stroke", style_index)
        else:
            assert style.color is not None
            paint = style.color.hex()
            opacity = style.color.opacity_attr("stroke")
        caps = {0: "round", 1: "butt", 2: "square"}
        joins = {0: "round", 1: "bevel", 2: "miter"}
        vector_effect = ' vector-effect="non-scaling-stroke"' if style.no_h_scale or style.no_v_scale else ""
        miter = f' stroke-miterlimit="{fmt(style.miter_limit)}"' if style.join == 2 else ""
        paths.append(
            '<path d="{}" fill="none" stroke="{}" stroke-width="{}" '
            'stroke-linecap="{}" stroke-linejoin="{}"{}{}{}/>'.format(
                path,
                paint,
                # Flash hairlines are commonly encoded as one twip (0.05px).
                # SVG renders that literally, so enforce Flash's one-pixel
                # minimum in the shared symbol's logical coordinate space.
                fmt(max(1.0, style.width)),
                caps.get(style.start_cap, "round"),
                joins.get(style.join, "round"),
                miter,
                vector_effect,
                opacity,
            )
        )
    if not paths:
        return ""
    inner = "<defs>{}</defs>".format("".join(defs)) if defs else ""
    inner += "".join(paths)
    if transform == IDENTITY:
        return f"<g>{inner}</g>"
    return f'<g transform="{transform.svg()}">{inner}</g>'

def point_key(point: Point) -> Point:
    return point


def segments_to_path(segments: list[Segment], close: bool) -> str:
    """Stitch Flash edges into SVG subpaths, preserving quadratic curves."""
    if not segments:
        return ""
    unused = list(segments)
    subpaths: list[list[Segment]] = []
    while unused:
        path = [unused.pop(0)]
        while True:
            end = point_key(path[-1].end)
            found = None
            reverse = False
            for index, candidate in enumerate(unused):
                if point_key(candidate.start) == end:
                    found = index
                    break
                if point_key(candidate.end) == end:
                    found = index
                    reverse = True
                    break
            if found is None:
                break
            segment = unused.pop(found)
            path.append(segment.reversed() if reverse else segment)
            if path[-1].end == path[0].start:
                break
        subpaths.append(path)

    result: list[str] = []
    for path in subpaths:
        first = path[0].start
        commands = [f"M{fmt(first[0] / TWIPS_PER_PIXEL)} {fmt(first[1] / TWIPS_PER_PIXEL)}"]
        for segment in path:
            end = segment.end
            if segment.control is None:
                commands.append(f"L{fmt(end[0] / TWIPS_PER_PIXEL)} {fmt(end[1] / TWIPS_PER_PIXEL)}")
            else:
                control = segment.control
                commands.append(
                    f"Q{fmt(control[0] / TWIPS_PER_PIXEL)} {fmt(control[1] / TWIPS_PER_PIXEL)} {fmt(end[0] / TWIPS_PER_PIXEL)} {fmt(end[1] / TWIPS_PER_PIXEL)}"
                )
        if close and path[-1].end == first:
            commands.append("Z")
        result.append(" ".join(commands))
    return " ".join(result)


def gradient_svg(gradient_id: str, style: FillStyle) -> str:
    assert style.matrix is not None
    if style.kind == "linear":
        tag = "linearGradient"
        geometry = 'x1="-819.2" y1="0" x2="819.2" y2="0"'
    else:
        tag = "radialGradient"
        # Focal points outside the radius are uncommon; SVG still provides a
        # useful approximation for the small supported gradient subset.
        geometry = 'cx="0" cy="0" r="819.2"'
        if style.kind == "focal":
            geometry += f' fx="{fmt(style.focal_point * 819.2)}" fy="0"'
    stops = "".join(
        '<stop offset="{}%" stop-color="{}"{}/>'.format(fmt(record.ratio * 100.0 / 255.0), record.color.hex(), record.color.opacity_attr("stop"))
        for record in style.records
    )
    return (
        f'<{tag} id="{gradient_id}" gradientUnits="userSpaceOnUse" gradientTransform="{style.matrix.svg()}" {geometry}>{stops}</{tag}>'
    )


def clip_geometry_svg(markup: str) -> str:
    """Flatten group wrappers: SVG clipPath requires direct geometry children.

    Flash vector masks clip by filled geometry, independent of its paint/alpha.
    Preserve the complete ancestor transform list on each primitive.
    """
    import xml.etree.ElementTree as ET

    result = []
    def visit(element, transforms=()):
        transform = element.get("transform")
        transforms = transforms + ((transform,) if transform else ())
        if element.tag in ("g", "svg"):
            for child in element:
                visit(child, transforms)
        elif element.tag in ("path", "rect", "circle", "ellipse", "polygon", "polyline"):
            # Stroke-only artwork is not part of a Flash vector mask.
            if element.get("fill") == "none":
                return
            attributes = {key: value for key, value in element.attrib.items()
                          if key not in ("transform", "fill", "stroke", "opacity", "fill-opacity", "filter")}
            attributes["fill"] = "white"
            if "fill-rule" in attributes:
                attributes["clip-rule"] = attributes["fill-rule"]
            if transforms:
                attributes["transform"] = " ".join(transforms)
            result.append(ET.tostring(ET.Element(element.tag, attributes), encoding="unicode"))
    visit(ET.fromstring("<g>" + markup + "</g>"))
    return "".join(result)
