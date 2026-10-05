"""SWF shape, style, and filter record decoders."""

from framewright.core.errors import ConversionError
from framewright.core.geometry import TWIPS_PER_PIXEL, Rect
from framewright.core.models import (
    Color,
    FillStyle,
    GradientRecord,
    LineStyle,
    Point,
    Segment,
    ShapeDefinition,
    VisualFilter,
)

from .bitstream import BitReader, read_color, read_fixed, read_matrix, read_rect


def read_filter_list(reader: BitReader) -> tuple[VisualFilter, ...]:
    count = reader.ui8()
    filters: list[VisualFilter] = []
    for _ in range(count):
        filter_id = reader.ui8()
        if filter_id == 0:
            color = read_color(reader, True)
            blur_x = read_fixed(reader)
            blur_y = read_fixed(reader)
            angle = read_fixed(reader)
            distance = read_fixed(reader)
            strength = reader.ui16() / 256.0
            flags = reader.ui8()
            filters.append(
                VisualFilter(
                    "drop_shadow", blur_x, blur_y, color=color, strength=strength,
                    inner=bool(flags & 0x80), knockout=bool(flags & 0x40),
                    passes=flags & 0x1F, angle=angle, distance=distance,
                )
            )
        elif filter_id == 1:
            blur_x = read_fixed(reader)
            blur_y = read_fixed(reader)
            flags = reader.ui8()
            filters.append(VisualFilter("blur", blur_x, blur_y, passes=flags & 0x1F))
        elif filter_id == 2:
            color = read_color(reader, True)
            blur_x = read_fixed(reader)
            blur_y = read_fixed(reader)
            strength = reader.ui16() / 256.0
            flags = reader.ui8()
            filters.append(
                VisualFilter(
                    "glow",
                    blur_x,
                    blur_y,
                    color=color,
                    strength=strength,
                    inner=bool(flags & 0x80),
                    knockout=bool(flags & 0x40),
                    passes=flags & 0x1F,
                )
            )
        elif filter_id == 5:
            matrix_x = reader.ui8()
            matrix_y = reader.ui8()
            if matrix_x < 1 or matrix_y < 1 or matrix_x * matrix_y > 4096:
                raise ConversionError(f"Invalid Flash convolution filter size {matrix_x}x{matrix_y}.")
            divisor = reader.f32()
            bias = reader.f32()
            kernel = tuple(reader.f32() for _ in range(matrix_x * matrix_y))
            default_color = read_color(reader, True)
            flags = reader.ui8()
            filters.append(
                VisualFilter(
                    "convolution", 0.0, 0.0, matrix_x=matrix_x, matrix_y=matrix_y,
                    kernel=kernel, divisor=divisor, bias=bias, default_color=default_color,
                    clamp=bool(flags & 0x02), preserve_alpha=bool(flags & 0x01),
                )
            )
        elif filter_id == 6:
            values = tuple(reader.f32() for _ in range(20))
            filters.append(VisualFilter("color_matrix", 0.0, 0.0, color_matrix=values))
        else:
            raise ConversionError(
                f"Unsupported Flash filter {filter_id}; refusing to alter the artwork silently."
            )
    return tuple(filters)


def read_gradient(reader: BitReader, has_alpha: bool, kind: str) -> FillStyle:
    matrix = read_matrix(reader)
    reader.ubits(2)
    reader.ubits(2)
    count = reader.ubits(4)
    records = tuple(
        GradientRecord(reader.ui8(), read_color(reader, has_alpha)) for _ in range(count)
    )
    focal_point = reader.sbits(16) / 256.0 if kind == "focal" else 0.0
    return FillStyle(kind=kind, matrix=matrix, records=records, focal_point=focal_point)


def read_fill_style(reader: BitReader, shape_tag: int) -> FillStyle:
    has_alpha = shape_tag >= 32
    fill_type = reader.ui8()
    if fill_type == 0x00:
        return FillStyle(kind="solid", color=read_color(reader, has_alpha))
    if fill_type == 0x10:
        return read_gradient(reader, has_alpha, "linear")
    if fill_type == 0x12:
        return read_gradient(reader, has_alpha, "radial")
    if fill_type == 0x13:
        return read_gradient(reader, has_alpha, "focal")
    if 0x40 <= fill_type <= 0x43:
        bitmap_id = reader.ui16()
        read_matrix(reader)
        raise ConversionError(
            f"Bitmap fill (bitmap character {bitmap_id}) is not supported by this vector-only prototype."
        )
    raise ConversionError(f"Unsupported SWF fill type 0x{fill_type:02x}.")


def read_fill_styles(reader: BitReader, shape_tag: int) -> list[FillStyle | None]:
    count = reader.ui8()
    if count == 0xFF and shape_tag >= 22:
        count = reader.ui16()
    styles: list[FillStyle | None] = [None]
    for _ in range(count):
        styles.append(read_fill_style(reader, shape_tag))
    return styles


def read_line_styles(reader: BitReader, shape_tag: int) -> list[LineStyle | None]:
    has_alpha = shape_tag >= 32
    count = reader.ui8()
    if count == 0xFF and shape_tag >= 22:
        count = reader.ui16()
    styles: list[LineStyle | None] = [None]
    for _ in range(count):
        width = reader.ui16() / TWIPS_PER_PIXEL
        if shape_tag < 83:
            styles.append(LineStyle(width, color=read_color(reader, has_alpha)))
            continue
        start_cap = reader.ubits(2)
        join = reader.ubits(2)
        has_fill = bool(reader.ubits(1))
        no_h_scale = bool(reader.ubits(1))
        no_v_scale = bool(reader.ubits(1))
        reader.ubits(1)
        reader.ubits(5)
        reader.ubits(1)
        end_cap = reader.ubits(2)
        miter_limit = reader.sbits(16) / 256.0 if join == 2 else 3.0
        if has_fill:
            styles.append(
                LineStyle(
                    width,
                    fill=read_fill_style(reader, shape_tag),
                    start_cap=start_cap,
                    end_cap=end_cap,
                    join=join,
                    miter_limit=miter_limit,
                    no_h_scale=no_h_scale,
                    no_v_scale=no_v_scale,
                )
            )
        else:
            styles.append(
                LineStyle(
                    width,
                    color=read_color(reader, has_alpha),
                    start_cap=start_cap,
                    end_cap=end_cap,
                    join=join,
                    miter_limit=miter_limit,
                    no_h_scale=no_h_scale,
                    no_v_scale=no_v_scale,
                )
            )
    return styles


def _read_shape_records(
    reader: BitReader,
    character_id: int,
    bounds: Rect,
    fills: list[FillStyle | None],
    lines: list[LineStyle | None],
    shape_tag: int,
) -> ShapeDefinition:
    fill_bits = reader.ubits(4)
    line_bits = reader.ubits(4)
    fill_base = 0
    line_base = 0
    fill_0 = 0
    fill_1 = 0
    line = 0
    x = 0
    y = 0
    fill_segments: dict[int, list[Segment]] = {}
    line_segments: dict[int, list[Segment]] = {}
    paint_layers = [(len(fills) - 1, len(lines) - 1)]

    while True:
        type_flag = reader.ubits(1)
        if type_flag == 0:
            state_new_styles = reader.ubits(1)
            state_line_style = reader.ubits(1)
            state_fill_style_1 = reader.ubits(1)
            state_fill_style_0 = reader.ubits(1)
            state_move_to = reader.ubits(1)
            if not any((state_new_styles, state_line_style, state_fill_style_1, state_fill_style_0, state_move_to)):
                break
            if state_move_to:
                bits = reader.ubits(5)
                x = reader.sbits(bits)
                y = reader.sbits(bits)
            if state_fill_style_0:
                fill_0 = reader.ubits(fill_bits)
            if state_fill_style_1:
                fill_1 = reader.ubits(fill_bits)
            if state_line_style:
                line = reader.ubits(line_bits)
            if state_new_styles:
                reader.align()
                new_fills = read_fill_styles(reader, shape_tag)
                new_lines = read_line_styles(reader, shape_tag)
                fill_base = len(fills) - 1
                line_base = len(lines) - 1
                fills.extend(new_fills[1:])
                lines.extend(new_lines[1:])
                paint_layers.append((len(fills) - 1, len(lines) - 1))
                fill_bits = reader.ubits(4)
                line_bits = reader.ubits(4)
            continue

        straight = reader.ubits(1)
        bits = reader.ubits(4) + 2
        start = (x, y)
        control: Point | None = None
        if straight:
            if reader.ubits(1):
                dx = reader.sbits(bits)
                dy = reader.sbits(bits)
            elif reader.ubits(1):
                dx = 0
                dy = reader.sbits(bits)
            else:
                dx = reader.sbits(bits)
                dy = 0
            x += dx
            y += dy
        else:
            control_dx = reader.sbits(bits)
            control_dy = reader.sbits(bits)
            anchor_dx = reader.sbits(bits)
            anchor_dy = reader.sbits(bits)
            control = (x + control_dx, y + control_dy)
            x = control[0] + anchor_dx
            y = control[1] + anchor_dy
        segment = Segment(start, (x, y), control)
        if fill_1:
            fill_segments.setdefault(fill_base + fill_1, []).append(segment)
        if fill_0:
            fill_segments.setdefault(fill_base + fill_0, []).append(segment.reversed())
        if line:
            line_segments.setdefault(line_base + line, []).append(segment)

    reader.align()
    return ShapeDefinition(character_id, bounds, fills, lines, fill_segments, line_segments,
                           tuple(paint_layers))


def parse_shape(tag: int, body: bytes) -> ShapeDefinition:
    reader = BitReader(body)
    character_id = reader.ui16()
    bounds = read_rect(reader)
    if tag >= 83:
        read_rect(reader)
        reader.ui8()
    fills = read_fill_styles(reader, tag)
    lines = read_line_styles(reader, tag)
    return _read_shape_records(reader, character_id, bounds, fills, lines, tag)


def parse_font_glyph(reader: BitReader, character_id: int) -> ShapeDefinition:
    """Decode one DefineFont2/3 glyph shape, whose sole fill is implicit."""
    reader.align()
    fills: list[FillStyle | None] = [None, FillStyle("solid", Color(0, 0, 0))]
    lines: list[LineStyle | None] = [None]
    shape = _read_shape_records(reader, character_id, Rect(0.0, 0.0, 0.0, 0.0), fills, lines, 32)
    points = [point for segments in shape.fill_segments.values() for edge in segments for point in (edge.start, edge.end, edge.control) if point is not None]
    if points:
        xs = [point[0] / TWIPS_PER_PIXEL for point in points]
        ys = [point[1] / TWIPS_PER_PIXEL for point in points]
        shape.bounds = Rect(min(xs), min(ys), max(xs), max(ys))
    return shape
