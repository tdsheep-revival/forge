"""Render passive DefineEditText strings through embedded SWF glyph outlines."""

import re
from dataclasses import replace
from html import escape
from html.parser import HTMLParser

from framewright.core.geometry import TWIPS_PER_PIXEL, Matrix, fmt
from framewright.core.models import Color, FillStyle, FontDefinition, TextDefinition
from framewright.rendering.svg import shape_svg_body

from ..swf.document import SwfDocument


class _MarkupRuns(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.runs: list[tuple[str, dict[str, object]]] = []
        self.stack: list[tuple[str, dict[str, object]]] = []
        self.style: dict[str, object] = {}

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attributes = {name.lower(): value or "" for name, value in attrs}
        self.stack.append((tag, dict(self.style)))
        if tag == "font":
            if "size" in attributes:
                try:
                    self.style["size"] = max(1.0, float(attributes["size"]))
                except ValueError:
                    pass
            if "color" in attributes:
                self.style["color"] = attributes["color"]
            if "face" in attributes:
                self.style["face"] = attributes["face"]
            if "letterspacing" in attributes:
                try:
                    self.style["letter_spacing"] = float(attributes["letterspacing"])
                except ValueError:
                    pass
        elif tag == "b":
            self.style["bold"] = True
        elif tag == "i":
            self.style["italic"] = True
        elif tag == "p" and "align" in attributes:
            self.style["align"] = attributes["align"].lower()
        elif tag == "br":
            self.runs.append(("\n", dict(self.style)))

    def handle_endtag(self, tag: str) -> None:
        for index in range(len(self.stack) - 1, -1, -1):
            if self.stack[index][0] == tag:
                self.style = self.stack[index][1]
                del self.stack[index:]
                if tag == "p":
                    self.runs.append(("\n", dict(self.style)))
                return

    def handle_data(self, data: str) -> None:
        if data:
            self.runs.append((data, dict(self.style)))


def _parse_color(value: object, fallback: Color) -> Color:
    text = str(value).strip()
    if re.fullmatch(r"#[0-9a-fA-F]{6}", text):
        return Color(int(text[1:3], 16), int(text[3:5], 16), int(text[5:7], 16), 255)
    if re.fullmatch(r"#[0-9a-fA-F]{8}", text):
        return Color(int(text[1:3], 16), int(text[3:5], 16), int(text[5:7], 16), int(text[7:9], 16))
    return fallback


def _find_font(document: SwfDocument, definition: TextDefinition, style: dict[str, object]) -> FontDefinition:
    face = str(style.get("face", ""))
    if face:
        for font in document.fonts.values():
            if font.name == face:
                return font
    if definition.font_id in document.fonts:
        return document.fonts[definition.font_id]
    raise ValueError(f"Text {definition.character_id} references missing embedded font {definition.font_id}.")


def text_svg_body(document: SwfDocument, definition: TextDefinition) -> tuple[str, dict[str, object]]:
    """Return outline markup and the text field's authored layout metadata."""
    parser = _MarkupRuns()
    parser.feed(definition.initial_text)
    parser.close()
    runs = parser.runs or [(definition.initial_text, {})]
    lines: list[list[tuple[str, dict[str, object], FontDefinition, float, float, Color]]] = [[]]
    for value, style in runs:
        for character in value:
            if character in "\r\n":
                if character == "\n":
                    lines.append([])
                continue
            font = _find_font(document, definition, style)
            height = float(style.get("size", definition.font_height / TWIPS_PER_PIXEL)) * TWIPS_PER_PIXEL
            metrics = font.ascent + font.descent
            scale = height / float(metrics if metrics else 1024)
            color = _parse_color(style.get("color", ""), definition.color)
            letter_spacing = float(style.get("letter_spacing", 0.0))
            lines[-1].append((character, style, font, scale, letter_spacing, color))

    left = definition.bounds.min_x + definition.left_margin / TWIPS_PER_PIXEL
    right = definition.bounds.max_x - definition.right_margin / TWIPS_PER_PIXEL
    available_width = max(0.0, right - left)
    line_sizes: list[float] = []
    for line in lines:
        width = 0.0
        for character, _, font, scale, letter_spacing, _ in line:
            glyph_index = font.codes.index(ord(character)) if ord(character) in font.codes else -1
            advance = font.advances[glyph_index] if 0 <= glyph_index < len(font.advances) else 1024
            width += advance * scale / (1 if glyph_index < 0 else TWIPS_PER_PIXEL) + letter_spacing
        line_sizes.append(width)

    line_height = max(
        (font.ascent + font.descent) * scale / TWIPS_PER_PIXEL
        for line in lines for _, _, font, scale, _, _ in line
    ) if any(lines) else definition.font_height / TWIPS_PER_PIXEL
    leading = definition.leading / TWIPS_PER_PIXEL
    total_height = len(lines) * line_height + max(0, len(lines) - 1) * leading
    baseline = definition.bounds.min_y + max(0.0, (definition.bounds.height - total_height) * 0.5)
    body: list[str] = []
    for line_index, line in enumerate(lines):
        width = line_sizes[line_index]
        align = str(line[0][1].get("align", "")) if line else ""
        if align == "right" or (not align and definition.align == 1):
            cursor_x = right - width
        elif align == "center" or (not align and definition.align in (2, 3)):
            cursor_x = left + (available_width - width) * 0.5
        else:
            cursor_x = left + definition.indent / TWIPS_PER_PIXEL
        line_baseline = baseline + line_index * (line_height + leading)
        for character, style, font, scale, letter_spacing, color in line:
            glyph_index = font.codes.index(ord(character)) if ord(character) in font.codes else -1
            if glyph_index >= 0 and glyph_index < len(font.glyphs):
                glyph = font.glyphs[glyph_index]
                fill = FillStyle("solid", color)
                glyph = replace(glyph, fills=[None, fill])
                matrix = Matrix(scale, 0, 0, scale, cursor_x, line_baseline)
                body.append(shape_svg_body(glyph, matrix, f"text_{definition.character_id}_{line_index}_{glyph_index}"))
                advance = font.advances[glyph_index] if glyph_index < len(font.advances) else 1024
                cursor_x += advance * scale / TWIPS_PER_PIXEL + letter_spacing
            else:
                fallback_size = float(style.get("size", definition.font_height / TWIPS_PER_PIXEL))
                weight = "bold" if style.get("bold", font.bold) else "normal"
                opacity = f' fill-opacity="{fmt(color.a/255.0)}"' if color.a != 255 else ""
                body.append(
                    f'<text x="{fmt(cursor_x)}" y="{fmt(line_baseline)}" font-family="sans-serif" '
                    f'font-size="{fmt(fallback_size)}" font-weight="{weight}" fill="{color.hex()}"{opacity}>'
                    f'{escape(character)}</text>'
                )
                cursor_x += 1024 * scale + letter_spacing

    metadata = {
        "text": definition.initial_text,
        "font_id": definition.font_id,
        "font_height_twips": definition.font_height,
        "layout": {
            "bounds": [definition.bounds.min_x, definition.bounds.min_y, definition.bounds.width, definition.bounds.height],
            "align": definition.align,
            "left_margin": definition.left_margin,
            "right_margin": definition.right_margin,
            "indent": definition.indent,
            "leading": definition.leading,
            "flags": definition.flags,
        },
    }
    return "".join(body), metadata
