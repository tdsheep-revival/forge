"""Map refinement: deterministic packing and image-space quality gates."""

import unittest

from framewright.optimize.map_refinement import (
    acceptable,
    coverage_plane,
    image_error,
    shelf_pages,
)

try:
    from PIL import Image
except ImportError:
    Image = None


class AtlasPackingTests(unittest.TestCase):
    def test_padded_regions_do_not_overlap_and_respect_limit(self):
        items = [('a', 100, 80), ('b', 120, 90), ('c', 50, 100), ('d', 60, 60)]
        pages = shelf_pages(items)
        found = []
        for w, h, regions in pages:
            self.assertLessEqual(w, 1024)
            self.assertLessEqual(h, 1024)
            for key, x, y in regions:
                width, height = next((iw, ih) for k, iw, ih in items if k == key)
                self.assertGreaterEqual(x, 2)
                self.assertGreaterEqual(y, 2)
                self.assertLessEqual(x + width + 2, w)
                self.assertLessEqual(y + height + 2, h)
                rect = (x - 2, y - 2, x + width + 2, y + height + 2)
                for _, other in found:
                    self.assertTrue(
                        rect[2] <= other[0] or other[2] <= rect[0]
                        or rect[3] <= other[1] or other[3] <= rect[1]
                    )
                found.append((key, rect))
        self.assertEqual(sorted(key for key, _ in found), ['a', 'b', 'c', 'd'])

    def test_oversized_texture_is_not_packed(self):
        self.assertEqual(shelf_pages([('large', 1024, 16)]), [])


@unittest.skipIf(Image is None, 'Run uv sync for image quality tests')
class ImageQualityTests(unittest.TestCase):
    def test_r8_dump_uses_red_coverage_not_luminance(self):
        image = Image.new('RGB', (16, 16), (128, 0, 0))
        self.assertEqual(coverage_plane(image).getpixel((8, 8)), 128)

    def test_hidden_rgb_is_ignored_but_alpha_changes_are_detected(self):
        a = Image.new('RGBA', (64, 64), (255, 0, 0, 0))
        b = Image.new('RGBA', (64, 64), (0, 255, 0, 0))
        self.assertTrue(acceptable(image_error(a, b)))
        b.putpixel((16, 16), (255, 0, 0, 255))
        self.assertFalse(acceptable(image_error(a, b), compression=True))

    def test_local_damage_is_not_hidden_by_flat_regions(self):
        a = Image.new('RGBA', (512, 512), 'white')
        b = a.copy()
        for y in range(32):
            for x in range(32):
                b.putpixel((x, y), (230, 230, 230, 255))
        error = image_error(a, b)
        self.assertLess(error['rmse'], 2)
        self.assertFalse(acceptable(error))


if __name__ == '__main__':
    unittest.main()
