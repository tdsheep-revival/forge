"""Map refinement: deterministic packing and image-space quality gates."""

import math
import unittest

from framewright.optimize.map_refinement import (
    ImageErrorReference,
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
    @staticmethod
    def original_error(reference, candidate):
        # Independent oracle for the original float32 arithmetic, including
        # its left-to-right white composite subtraction and block padding.
        import numpy as np
        a = np.asarray(reference.convert('RGBA'), dtype=np.float32) / 255
        b = np.asarray(candidate.convert('RGBA'), dtype=np.float32) / 255
        alpha = np.abs(a[:, :, 3] - b[:, :, 3]) * 255
        black = np.abs(a[:, :, :3] * a[:, :, 3, None] - b[:, :, :3] * b[:, :, 3, None]) * 255
        white = np.abs(a[:, :, :3] * a[:, :, 3, None] + 1 - a[:, :, 3, None]
                       - b[:, :, :3] * b[:, :, 3, None] - 1 + b[:, :, 3, None]) * 255
        error = np.maximum(black, white)
        h, w = error.shape[:2]
        padded = np.pad(error, ((0, (-h) % 32), (0, (-w) % 32), (0, 0)), mode='edge')
        blocks = padded.reshape(math.ceil(h / 32), 32, math.ceil(w / 32), 32, 3)
        return {'rmse': float(np.sqrt(np.mean(error ** 2))),
                'p99': float(np.percentile(error, 99)),
                'local_rmse': float(np.sqrt(np.mean(blocks ** 2, axis=(1, 3, 4))).max()),
                'alpha_rmse': float(np.sqrt(np.mean(alpha ** 2))),
                'alpha_max': float(alpha.max())}

    def test_prepared_reference_preserves_every_metric_exactly(self):
        import numpy as np
        rng = np.random.default_rng(17)
        for width, height in ((1, 1), (31, 33), (65, 48), (256, 256)):
            for mode in ('RGBA', 'RGB', 'L'):
                image = Image.fromarray(rng.integers(0, 256, (height, width, 4), dtype=np.uint8)).convert(mode)
                reference = ImageErrorReference(image)
                for change in (0, 1, 5, 30):
                    pixels = np.asarray(image.convert('RGBA')).astype(np.int16)
                    pixels[:, :, :3] = np.clip(pixels[:, :, :3] + change, 0, 255)
                    pixels[::3, ::5, 3] = np.clip(pixels[::3, ::5, 3] - change, 0, 255)
                    candidate = Image.fromarray(pixels.astype(np.uint8))
                    with self.subTest(size=image.size, mode=mode, change=change):
                        expected = self.original_error(image, candidate)
                        self.assertEqual(reference.compare(candidate), expected)
                        self.assertEqual(image_error(image, candidate), expected)
                        for compression in (False, True):
                            self.assertEqual(acceptable(reference.compare(candidate), compression),
                                             acceptable(expected, compression))

    def test_prepared_reference_is_a_snapshot_and_rejects_wrong_dimensions(self):
        image = Image.new('RGBA', (33, 31), (85, 170, 51, 127))
        original = image.copy()
        reference = ImageErrorReference(image)
        image.paste((0, 0, 0, 255), (0, 0, 33, 31))
        self.assertEqual(reference.compare(original), self.original_error(original, original))
        self.assertEqual(reference.nbytes, 33 * 31 * 7 * 4)
        with self.assertRaisesRegex(ValueError, 'dimensions differ'):
            reference.compare(Image.new('RGBA', (31, 33)))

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
