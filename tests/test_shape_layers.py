import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from PIL import Image

from framewright.core.geometry import IDENTITY, Rect
from framewright.core.models import Color, FillStyle, LineStyle
from framewright.rendering.svg import shape_svg_body
from framewright.swf.bitstream import BitReader
from framewright.swf.shape_records import _read_shape_records


class ShapeLayerTests(unittest.TestCase):
    def layered_shape(self):
        bits = ""

        def unsigned(value, width):
            nonlocal bits
            bits += f"{value & ((1 << width) - 1):0{width}b}"

        def align():
            nonlocal bits
            bits += "0" * (-len(bits) % 8)

        def move(x, y, fill=None, line=None, new=False):
            unsigned(0, 1)
            for flag in (new, line is not None, fill is not None, False, True):
                unsigned(int(flag), 1)
            unsigned(9, 5)
            unsigned(x, 9)
            unsigned(y, 9)
            if fill is not None:
                unsigned(fill, 1)
            if line is not None:
                unsigned(line, 1)

        def straight(dx, dy):
            unsigned(1, 1)
            unsigned(1, 1)
            unsigned(7, 4)  # Nine signed bits.
            unsigned(1, 1)
            unsigned(dx, 9)
            unsigned(dy, 9)

        unsigned(1, 4)  # Initial fill index width.
        unsigned(1, 4)  # Initial line index width.
        move(0, 100, line=1)
        unsigned(1, 1)
        unsigned(0, 1)  # Open quadratic: M0 5 Q5 0 10 5.
        unsigned(6, 4)
        for value in (100, -100, 100, 100):
            unsigned(value, 8)
        move(0, 0, line=0, new=True)
        align()
        # New layer: one opaque blue fill, no new stroke styles.
        for byte in (1, 0, 20, 80, 160, 0):
            unsigned(byte, 8)
        unsigned(1, 4)
        unsigned(0, 4)
        move(0, 0, fill=1)
        for dx, dy in ((200, 0), (0, 200), (-200, 0), (0, -200)):
            straight(dx, dy)
        unsigned(0, 6)
        align()
        payload = bytes(int(bits[i:i + 8], 2) for i in range(0, len(bits), 8))
        return _read_shape_records(
            BitReader(payload), 1, Rect(0, 0, 10, 10),
            [None, FillStyle("solid", Color(255, 0, 0))],
            [None, LineStyle(1, Color(0, 0, 0))], 22,
        )

    def test_new_style_layers_paint_later_fills_over_earlier_strokes(self):
        shape = self.layered_shape()
        self.assertEqual(shape.paint_layers, ((1, 1), (2, 1)))
        self.assertEqual(set(shape.fill_segments), {2})
        markup = shape_svg_body(shape, IDENTITY, "test")
        self.assertLess(markup.index('stroke="#000000"'), markup.index('fill="#1450a0"'))
        self.assertIn('d="M0 5 Q5 0 10 5"', markup)
        if not shutil.which("resvg"):
            self.skipTest("resvg is required for layered paint checks")
        with tempfile.TemporaryDirectory() as temporary:
            svg = Path(temporary) / "fixture.svg"
            png = svg.with_suffix(".png")
            svg.write_text('<svg xmlns="http://www.w3.org/2000/svg" width="10" '
                           'height="10" viewBox="0 0 10 10">' + markup + '</svg>')
            subprocess.run(["resvg", str(svg), str(png)], check=True, capture_output=True)
            with Image.open(png) as image:
                self.assertEqual(image.convert("RGBA").getpixel((5, 2)), (20, 80, 160, 255))


if __name__ == "__main__":
    unittest.main()
