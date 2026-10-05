"""Embedded outline fonts and passive DefineEditText decoding."""

from framewright.core.errors import ConversionError
from framewright.core.models import Color, FontDefinition, TextDefinition

from .bitstream import BitReader, read_color, read_rect
from .shape_records import parse_font_glyph


def parse_font(tag: int, body: bytes) -> FontDefinition:
    if tag not in (48, 75):
        raise ConversionError(f"Unsupported embedded font tag {tag}.")
    reader = BitReader(body)
    character_id = reader.ui16()
    flags = reader.ui8()
    has_layout = bool(flags & 0x80)
    wide_offsets = bool(flags & 0x08)
    wide_codes = bool(flags & 0x04)
    italic = bool(flags & 0x02)
    bold = bool(flags & 0x01)
    reader.ui8()  # LanguageCode.
    name_length = reader.ui8()
    name = reader.bytes(name_length).decode("utf-8", errors="replace")
    glyph_count = reader.ui16()
    offset_table = reader.byte_pos
    offsets = [reader.ui32() if wide_offsets else reader.ui16() for _ in range(glyph_count)]
    # Device fonts may end after NumGlyphs=0: there is no glyph/code table
    # to locate. Some producers still include CodeTableOffset; parse those
    # normally, and keep rejecting truncated offsets and layout records.
    if glyph_count == 0 and not has_layout and reader.byte_pos == len(body):
        code_offset = 0
    else:
        code_offset = reader.ui32() if wide_offsets else reader.ui16()
    code_table = offset_table + code_offset
    if code_table > len(body):
        raise ConversionError(f"Font {character_id} has an invalid code table offset.")
    glyphs = []
    for index, offset in enumerate(offsets):
        start = offset_table + offset
        end = offset_table + (offsets[index + 1] if index + 1 < glyph_count else code_offset)
        if start < offset_table or end < start or end > code_table:
            raise ConversionError(f"Font {character_id} has an invalid glyph offset table.")
        glyphs.append(parse_font_glyph(BitReader(body[start:end]), character_id * 100000 + index))
    code_reader = BitReader(body, code_table)
    codes = [code_reader.ui16() if wide_codes else code_reader.ui8() for _ in range(glyph_count)]
    advances: list[int] = []
    ascent = descent = leading = 0
    if has_layout:
        layout_reader = BitReader(body, code_reader.byte_pos)
        ascent, descent, leading = layout_reader.si16(), layout_reader.si16(), layout_reader.si16()
        advances = [layout_reader.si16() for _ in range(glyph_count)]
        for _ in range(glyph_count):
            read_rect(layout_reader)
        kerning_count = layout_reader.ui16()
        for _ in range(kerning_count):
            layout_reader.ui16() if wide_codes else layout_reader.ui8()
            layout_reader.ui16() if wide_codes else layout_reader.ui8()
            layout_reader.si16()
    return FontDefinition(
        character_id, name, codes, glyphs, advances, ascent, descent, leading,
        tag == 75, bold, italic,
    )


def parse_edit_text(body: bytes) -> TextDefinition:
    reader = BitReader(body)
    character_id = reader.ui16()
    bounds = read_rect(reader)
    # EditTextFlags is a bit-field consumed MSB first (unlike the following
    # little-endian numeric fields).
    flags = reader.ubits(16)
    font_id = reader.ui16() if flags & 0x0100 else None
    if flags & 0x0080:
        reader.c_string()  # FontClass; embedded outline font ID takes precedence.
    font_height = reader.ui16() if font_id is not None else 0
    color = read_color(reader, True) if flags & 0x0400 else Color(0, 0, 0)
    if flags & 0x0200:
        reader.ui16()  # MaxLength.
    align = left_margin = right_margin = indent = leading = 0
    if flags & 0x0020:
        align = reader.ui8()
        left_margin = reader.ui16()
        right_margin = reader.ui16()
        indent = reader.ui16()
        leading = reader.si16()
    reader.c_string()  # Variable name; ActionScript is not evaluated.
    initial_text = reader.c_string() if flags & 0x8000 else ""
    if reader.byte_pos != len(body):
        raise ConversionError(f"Text definition {character_id} has trailing bytes.")
    return TextDefinition(
        character_id, bounds, font_id, font_height, color, initial_text, flags,
        align, left_margin, right_margin, indent, leading,
    )
