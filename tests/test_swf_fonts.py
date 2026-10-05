"""Synthetic font records, including device fonts without embedded glyphs."""

import struct
import tempfile
import unittest
from pathlib import Path

from framewright.core.errors import ConversionError
from framewright.swf.document import SwfDocument
from framewright.swf.text import parse_font


def font_body(flags=4, count=0):
    name = b'Fixture Font'
    return struct.pack('<HBBB', 7, flags, 0, len(name)) + name + struct.pack('<H', count)


class DeviceFontTests(unittest.TestCase):
    def test_zero_glyph_fonts_with_optional_offset_keep_metadata(self):
        for tag in (48, 75):
            for flags in (0, 4, 7, 12, 15):
                for include_offset in (False, True):
                    body = font_body(flags)
                    if include_offset:
                        width = 4 if flags & 8 else 2
                        body += width.to_bytes(width, 'little')
                    with self.subTest(tag=tag, flags=flags, offset=include_offset):
                        font = parse_font(tag, body)
                        self.assertEqual(font.character_id, 7)
                        self.assertEqual(font.name, 'Fixture Font')
                        self.assertEqual(font.codes, [])
                        self.assertEqual(font.glyphs, [])
                        self.assertEqual(font.advances, [])
                        self.assertEqual(font.is_font3, tag == 75)
                        self.assertEqual(font.bold, bool(flags & 1))
                        self.assertEqual(font.italic, bool(flags & 2))

    def test_empty_font_keeps_following_tag_aligned(self):
        body = font_body()
        font_tag = struct.pack('<H', (75 << 6) | len(body)) + body
        sprite = struct.pack('<HHHH', 9, 1, 1 << 6, 0)
        sprite_tag = struct.pack('<H', (39 << 6) | len(sprite)) + sprite
        payload = b'\x08\x00' + struct.pack('<HH', 24 * 256, 1) + font_tag + sprite_tag + b'\x00\x00'
        swf = b'FWS\x0a' + struct.pack('<I', 8 + len(payload)) + payload
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / 'fixture.swf'
            source.write_bytes(swf)
            document = SwfDocument.load(source)
        self.assertEqual(document.fonts[7].glyphs, [])
        self.assertEqual(len(document.sprites[9].frames), 1)

    def test_missing_glyph_tables_partial_offsets_and_layout_still_fail(self):
        for tag in (48, 75):
            for body in (font_body(count=1), font_body() + b'\x02',
                         font_body(12) + b'\x04\x00', font_body(0x84),
                         font_body(0x84) + b'\x02\x00'):
                with self.subTest(tag=tag, body=body), self.assertRaises(ConversionError):
                    parse_font(tag, body)

    def test_empty_font_with_layout_retains_metrics(self):
        body = font_body(0x84) + struct.pack('<HhhhH', 2, 800, 200, -10, 0)
        font = parse_font(75, body)
        self.assertEqual((font.ascent, font.descent, font.leading), (800, 200, -10))
        self.assertEqual(font.glyphs, [])


if __name__ == '__main__':
    unittest.main()
