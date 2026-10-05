"""Authored text is excluded from map and animation conversion artwork."""

import struct
import tempfile
import unittest
from pathlib import Path

from framewright.animation.flatten import TimelineFlattener
from framewright.core.geometry import IDENTITY, Rect
from framewright.core.models import (
    Color,
    FillStyle,
    Placement,
    Segment,
    ShapeDefinition,
    SpriteDefinition,
    TextDefinition,
    VisualFilter,
)
from framewright.maps.compiler import compile_map, scene_text
from framewright.rendering.symbols import StaticSymbolCompiler
from framewright.swf.document import SwfDocument


class IgnoredTextTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        path = Path(temporary.name) / 'fixture.swf'
        path.write_bytes(b'synthetic document')
        self.document = SwfDocument(path)
        self.document.frame_rate = 24
        points = [(0, 0), (200, 0), (200, 200), (0, 200)]
        self.document.shapes[1] = ShapeDefinition(
            1, Rect(0, 0, 10, 10), [None, FillStyle('solid', Color(200, 100, 50))],
            [None], {1: [Segment(points[i], points[(i + 1) % 4]) for i in range(4)]}, {},
        )
        # An absent font must never be looked up or rendered. Large text bounds
        # must not inflate the surviving artwork or its filtered atlas symbol.
        self.document.texts[2] = TextDefinition(
            2, Rect(-1000, -1000, 1000, 1000), 999, 240, Color(0, 0, 0),
            'omitted text', 0,
        )
        self.document.sprites[3] = SpriteDefinition(3, [{1: Placement(1)}], {})
        self.document.sprites[4] = SpriteDefinition(4, [{1: Placement(3, name='bg')}], {})
        self.document.exports['m1'] = 4

    def test_maps_omit_direct_and_nested_text_before_filters_or_entity_nodes(self):
        expected = compile_map(self.document)
        self.document.sprites[3].frames[0][2] = Placement(
            2, filters=(VisualFilter('blur', 20, 20),), name='u1',
        )
        self.document.sprites[4].frames[0][2] = Placement(2, name='u2')
        actual = compile_map(self.document)
        self.assertEqual(actual['assets'], expected['assets'])
        self.assertEqual(actual['nodes'], expected['nodes'])
        self.assertEqual(actual['definitions'], expected['definitions'])
        self.assertEqual(actual['bounds'], expected['bounds'])
        self.assertNotIn('text', actual['diagnostics'])
        scene = scene_text(actual, 'res://framewright/maps/m1')
        self.assertNotIn('omitted text', scene)
        self.assertNotIn('u2', scene)
        self.assertNotIn('Label', scene)

    def test_static_symbols_exclude_text_bounds_and_filtered_markup(self):
        self.document.sprites[3].frames[0][2] = Placement(2, filters=(VisualFilter('blur', 20, 20),))
        compiler = StaticSymbolCompiler(self.document)
        body, bounds = compiler.body(3)
        self.assertEqual(bounds, self.document.shapes[1].bounds)
        self.assertIn('<path', body)
        self.assertNotIn('<text', body)
        self.assertNotIn('<filter', body)
        self.assertNotIn('font', body)

    def test_animated_text_and_text_masks_produce_no_entries_or_assets(self):
        text = Placement(2, clip_depth=2, filters=(VisualFilter('blur', 20, 20),))
        sprite = SpriteDefinition(5, [{1: text, 2: Placement(1)}, {1: Placement(2)}], {})
        self.document.sprites[5] = sprite
        flattener = TimelineFlattener(self.document, StaticSymbolCompiler(self.document))
        visible = flattener.flatten_action_frame(sprite, 0, 0)
        self.assertEqual([entry.symbol for entry in visible], ['character:1'])
        self.assertEqual(flattener.flatten_action_frame(sprite, 1, 0), [])
        self.assertEqual(list(flattener.asset_specs), ['character:1'])

    def test_filtered_map_groups_do_not_bake_text(self):
        self.document.sprites[3].frames[0][2] = Placement(2)
        self.document.sprites[4].frames[0][1] = Placement(3, name='bg', filters=(VisualFilter('blur', 2, 2),))
        manifest = compile_map(self.document)
        self.assertTrue(manifest['assets'])
        for asset in manifest['assets'].values():
            self.assertNotIn('<text', asset['svg'])
            self.assertNotIn('font', asset['svg'])
            self.assertNotIn('text', asset)
            self.assertLess(asset['bounds'][2] - asset['bounds'][0], 100)
        self.assertNotIn('2', manifest['definitions'])
        self.assertTrue(all(p['character_id'] != 2 for definition in manifest['definitions'].values()
                            for frame in definition.get('frames', []) for p in frame))

    def test_static_text_tags_are_ignored_when_placed(self):
        for tag in (11, 33):
            with self.subTest(tag=tag):
                # Static text header followed by opaque glyph-run bytes; those
                # runs are deliberately never interpreted or rendered.
                self.document._parse_definition_tag(tag, struct.pack('<H', 2) + b'\x08\x00opaque')
                self.document.sprites[4].frames[0][2] = Placement(2)
                manifest = compile_map(self.document)
                self.assertNotIn('2', manifest['definitions'])
                flattener = TimelineFlattener(self.document, StaticSymbolCompiler(self.document))
                self.assertEqual(flattener._flatten_placement(
                    Placement(2), 0, 'text', IDENTITY, (), None, set()), [])

    def test_text_only_containers_emit_no_nodes_symbols_or_bounds(self):
        self.document.sprites[5] = SpriteDefinition(5, [{1: Placement(2)}, {1: Placement(2)}], {})
        self.document.sprites[6] = SpriteDefinition(6, [{1: Placement(5)}], {})
        self.document.sprites[4].frames[0][2] = Placement(6, name='u2', filters=(VisualFilter('blur', 20, 20),))
        manifest = compile_map(self.document)
        self.assertNotIn('5', manifest['definitions'])
        self.assertNotIn('6', manifest['definitions'])
        self.assertTrue(all(node.get('source_path') != 'root/2' for node in manifest['nodes']))
        self.assertEqual(manifest['bounds'], [0, 0, 10, 10])
        flattener = TimelineFlattener(self.document, StaticSymbolCompiler(self.document))
        self.assertEqual(flattener.flatten_action_frame(self.document.sprites[6], 0, 0), [])
        self.assertEqual(flattener.asset_specs, {})


if __name__ == '__main__':
    unittest.main()
