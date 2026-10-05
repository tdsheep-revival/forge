import struct
import unittest
import xml.etree.ElementTree as ET

from framewright.core.geometry import IDENTITY, Rect
from framewright.core.models import Segment, ShapeDefinition
from framewright.rendering.svg import shape_svg_body
from framewright.swf.bitstream import BitReader
from framewright.swf.shape_records import read_line_styles


class SvgStrokeTests(unittest.TestCase):
    def test_swf_strokes_have_a_logical_pixel_minimum(self) -> None:
        # Exercise the SWF-to-SVG unit conversion, including both line formats.
        for tag in (2, 22, 32, 83):
            for twips, expected in ((0, 1), (1, 1), (10, 1), (20, 1), (50, 2.5)):
                with self.subTest(tag=tag, twips=twips):
                    flags = b"\0\0" if tag == 83 else b""
                    color = bytes((12, 34, 56, 128)) if tag >= 32 else bytes((12, 34, 56))
                    lines = read_line_styles(
                        BitReader(b"\1" + struct.pack("<H", twips) + flags + color), tag
                    )
                    self.assertEqual(lines[1].width, twips / 20)
                    shape = ShapeDefinition(
                        1, Rect(-1, -1, 11, 1), [None], lines, {},
                        {1: [Segment((0, 0), (200, 0))]},
                    )
                    path = ET.fromstring(shape_svg_body(shape, IDENTITY, "test")).find("path")
                    self.assertEqual(float(path.get("stroke-width")), expected)
                    self.assertEqual(path.get("d"), "M0 0 L10 0")
                    self.assertEqual(path.get("stroke"), "#0c2238")
                    self.assertEqual(path.get("stroke-linecap"), "round")
                    self.assertEqual(path.get("stroke-linejoin"), "round")
                    if tag >= 32:
                        self.assertAlmostEqual(float(path.get("stroke-opacity")), 128 / 255, places=5)


if __name__ == "__main__":
    unittest.main()
