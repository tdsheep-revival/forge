import shutil
import subprocess
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

from PIL import Image

from framewright.core.geometry import IDENTITY, Rect
from framewright.core.models import Color, FillStyle, Segment, ShapeDefinition
from framewright.rendering.svg import shared_opaque_edges, shape_svg_body


def rectangle(x0, y0, x1, y1):
    points = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    return [Segment(points[i], points[(i + 1) % 4]) for i in range(4)]


class SvgFillTests(unittest.TestCase):
    def shape(self):
        return ShapeDefinition(
            1, Rect(0, 0, 10, 10),
            [None, FillStyle("solid", Color(20, 60, 110)),
             FillStyle("solid", Color(100, 220, 240))], [None],
            {1: rectangle(0, 0, 105, 200), 2: rectangle(105, 0, 200, 200)}, {},
        )

    def render(self, shape):
        if not shutil.which("resvg"):
            self.skipTest("resvg is required for SVG coverage checks")
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "fixture.svg"
            output = source.with_suffix(".png")
            source.write_text(
                '<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" '
                'viewBox="0 0 10 10">' + shape_svg_body(shape, IDENTITY, "test") + '</svg>'
            )
            subprocess.run(["resvg", str(source), str(output)], check=True, capture_output=True)
            with Image.open(output) as image:
                return image.convert("RGBA")

    def test_touching_fills_do_not_expose_background_at_fractional_boundary(self):
        image = self.render(self.shape())
        self.assertTrue(all(image.getpixel((x, 5))[3] == 255 for x in range(10)))
        self.assertEqual(image.getpixel((2, 5)), (20, 60, 110, 255))
        self.assertEqual(image.getpixel((8, 5)), (100, 220, 240, 255))

    def test_seam_underlay_retains_an_authored_hole(self):
        shape = self.shape()
        # Split a rectangular ring down its middle. Only the top and bottom
        # strips share edges; the central region must stay transparent.
        left = [(0, 0), (100, 0), (100, 40), (40, 40),
                (40, 160), (100, 160), (100, 200), (0, 200)]
        right = [(100, 0), (200, 0), (200, 200), (100, 200),
                 (100, 160), (160, 160), (160, 40), (100, 40)]
        shape.fill_segments = {
            index: [Segment(points[i], points[(i + 1) % len(points)]) for i in range(len(points))]
            for index, points in ((1, left), (2, right))
        }
        image = self.render(shape)
        self.assertEqual(image.getpixel((5, 5))[3], 0)
        self.assertEqual(image.getpixel((5, 0))[3], 255)

    def test_third_color_does_not_leak_between_two_dark_fills(self):
        shape = self.shape()
        shape.fills = [None, FillStyle("solid", Color(240, 240, 240)),
                       FillStyle("solid", Color(20, 20, 20)),
                       FillStyle("solid", Color(30, 30, 30))]
        shape.fill_segments = {
            1: rectangle(0, 0, 60, 200),
            2: rectangle(60, 0, 105, 200),
            3: rectangle(105, 0, 200, 200),
        }
        pixel = self.render(shape).getpixel((5, 5))
        self.assertEqual(pixel[3], 255)
        self.assertTrue(all(20 <= channel <= 30 for channel in pixel[:3]), pixel)

    def test_translucent_and_disconnected_fills_keep_their_original_paths(self):
        shape = self.shape()
        shape.fills[2] = replace(shape.fills[2], color=Color(100, 220, 240, 128))
        self.assertEqual(shared_opaque_edges(shape), {})
        shape = self.shape()
        shape.fill_segments[2] = rectangle(120, 0, 200, 200)
        self.assertEqual(shared_opaque_edges(shape), {})


if __name__ == "__main__":
    unittest.main()
