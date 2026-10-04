"""Map optimization analysis: usage scanning, geometry extraction, density."""

import json
import shutil
import tempfile
import unittest
from pathlib import Path

from framewright.exporters.namespace import ROOT_NAMESPACE
from framewright.optimize import (
    density,
    maximum_scale,
    polygon,
    solid_color,
    svg_parts,
    usage,
)
from framewright.optimize.maps import Optimizer


class MapOptimizationTests(unittest.TestCase):
    def test_shared_asset_preserves_filter_usage_across_variants(self):
        identity = [1, 0, 0, 1, 0, 0]
        manifest = {'nodes': [
            {'id': 'bg', 'parent': None, 'matrix': identity},
            {'id': 'filter', 'parent': 'bg', 'matrix': identity, 'color_filter': [1] * 20},
            {'id': 'variant', 'parent': 'filter', 'matrix': identity, 'frame_variant': 1, 'visible': False},
            {'id': 'filtered', 'parent': 'variant', 'matrix': identity, 'asset': 'shared'},
            {'id': 'plain', 'parent': 'bg', 'matrix': identity, 'asset': 'shared'}]}
        self.assertTrue(usage(manifest)['shared']['filtered'])
        self.assertTrue(usage(manifest)['shared']['animated'])

    def test_skew_and_all_variant_usage(self):
        self.assertAlmostEqual(maximum_scale([1, 0, 1, 1]), 1.61803398875)
        manifest = {'nodes': [
            {'id': 'bg', 'parent': None, 'matrix': [1, 0, 0, 1, 0, 0]},
            {'id': 'a', 'parent': 'bg', 'matrix': [.2, 0, 0, .2, 0, 0], 'asset': 'x'},
            {'id': 'b', 'parent': 'bg', 'matrix': [0, 2, -2, 0, 0, 0], 'asset': 'x', 'visible': False}]}
        self.assertEqual(usage(manifest)['x']['scale'], 2)
        manifest['nodes'][2]['frame_variant'] = 1
        self.assertTrue(usage(manifest)['x']['animated'])

    def test_geometry_rejects_holes_and_self_intersection(self):
        self.assertIsNone(polygon('M0 0 L100 0 L100 100 L0 100 Z M20 20 L80 20 L80 80 L20 80 Z'))
        self.assertIsNone(polygon('M0 0 L100 100 L0 100 L100 0 Z'))
        self.assertEqual(len(polygon('M0 0 L100 0 L100 100 L0 100 L0 0 Z')), 4)

    def test_split_keeps_paint_order_and_solid_color(self):
        svg = ('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400" '
               'viewBox="10 20 200 200"><g transform="translate(10 20)">'
               '<path d="M0 0 L200 0 L200 200 L0 200 Z" fill="#123456"/>'
               '<path d="M1 1 L10 1 L10 10 Z" fill="#abcdef"/></g></svg>')
        parts = svg_parts(svg)
        self.assertEqual(len(parts), 2)
        self.assertIn('points', parts[0])
        self.assertIn('svg', parts[1])
        self.assertEqual(parts[0]['points'][0], (0, 0))
        self.assertIsNone(solid_color(svg))

    def test_gradient_and_filters_keep_full_quality(self):
        filtered = ('<svg viewBox="0 0 200 200"><g filter="url(#x)">'
                    '<path d="M0 0L200 0L200 200Z" fill="#123456"/></g></svg>')
        self.assertIsNone(svg_parts(filtered))
        self.assertIsNone(solid_color(filtered))
        self.assertIsNone(svg_parts(filtered.replace('filter="url(#x)"', 'opacity="0.5"')))
        gradient = '<svg viewBox="0 0 200 200"><path d="M0 0 L200 0 L200 200 Z" fill="url(#gradient)"/></svg>'
        self.assertIsNone(svg_parts(gradient))
        self.assertIsNone(solid_color(gradient))
        self.assertEqual(density(gradient, 1, max_zoom=3), 1)

    def test_quadratic_geometry_retains_endpoint(self):
        points = polygon('M0 0 Q50 100 100 0 L0 0 Z')
        self.assertIn((100, 0), points)
        self.assertGreater(len(points), 5)


@unittest.skipIf(shutil.which("godot") is None, "building an optimizer requires Godot on PATH")
class AuthoringManifestTests(unittest.TestCase):
    """A container change must follow into the authoring manifest."""

    def test_container_change_follows_into_the_authoring_manifest(self):
        old = f"{ROOT_NAMESPACE}/maps/map-a/symbols/asset.png"
        new = f"{ROOT_NAMESPACE}/maps/map-a/symbols/asset.webp"
        with tempfile.TemporaryDirectory() as root:
            source = Path(root) / "source"
            (source / "map-a").mkdir(parents=True)
            (source / "map-a" / "map.json").write_text(
                json.dumps({"assets": {"shared": {"path": old, "format": "png"}}})
            )
            (source / "map-a" / "map.tscn").write_text(
                '[gd_scene load_steps=2 format=3]\n\n[ext_resource type="Texture2D" '
                f'path="{old}" id="1_a"]\n'
            )
            optimizer = Optimizer(source, Path(root) / "output")
            manifest = optimizer.maps_dir / "map-a" / "map.json"
            manifest.parent.mkdir(parents=True)
            shutil.copyfile(source / "map-a" / "map.json", manifest)
            shutil.copyfile(source / "map-a" / "map.tscn", optimizer.maps_dir / "map-a" / "map.tscn")
            page = optimizer.disk_path(old)
            page.parent.mkdir(parents=True, exist_ok=True)
            page.write_bytes(b"png")
            optimizer.records[old] = {"used": True}
            optimizer.edit_asset(old, new)
            text = manifest.read_text()
            self.assertIn(f'"{new}"', text)
            self.assertNotIn(f'"{old}"', text)


if __name__ == '__main__':
    unittest.main()
