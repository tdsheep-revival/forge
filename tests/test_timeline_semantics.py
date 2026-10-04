import struct
import unittest
from pathlib import Path

import support
from framewright.animation.compiler import compile_resource
from framewright.animation.flatten import TimelineFlattener
from framewright.core.geometry import Matrix, Rect
from framewright.core.models import Placement, ShapeDefinition, SpriteDefinition
from framewright.rendering.symbols import StaticSymbolCompiler
from framewright.swf.bitstream import BitReader, read_matrix
from framewright.swf.document import SwfDocument
from framewright.swf.selection import select_export


def empty_shape(character_id: int) -> ShapeDefinition:
    return ShapeDefinition(character_id, Rect(0, 0, 1, 1), [], [], {}, {})


class TimelineSemanticsTests(unittest.TestCase):
    def make_document(self) -> SwfDocument:
        document = SwfDocument(Path("synthetic.swf"))
        document.frame_rate = 24.0
        document.shapes[1] = empty_shape(1)
        document.shapes[4] = empty_shape(4)
        return document

    def test_flattened_leaf_retains_each_local_transform(self) -> None:
        document = self.make_document()
        leaf = Placement(1, Matrix(tx=10), instance_id=10)
        child = SpriteDefinition(2, [{1: leaf}, {1: leaf}], {})
        parent_placement = Placement(2, Matrix(a=0, b=1, c=-1, d=0), instance_id=20)
        parent = SpriteDefinition(3, [{1: parent_placement}], {})
        document.sprites.update({2: child, 3: parent})

        entries = TimelineFlattener(document, StaticSymbolCompiler(document)).flatten_action_frame(
            parent, 0, 0
        )

        self.assertEqual(entries[0].transforms, (parent_placement.matrix, leaf.matrix))
        self.assertEqual(entries[0].matrix.point((0, 0)), (0, 10))

    def test_swf_rotate_skew_fields_map_to_godot_axes(self) -> None:
        def signed_bits(value: int, width: int) -> str:
            return f"{value & ((1 << width) - 1):0{width}b}"

        # No scale; RotateSkew0=3 and RotateSkew1=-2 in 16.16 units; zero
        # translation.  Asymmetric values make an accidental field swap
        # observable.  Godot/SVG's affine order is [a, b, c, d, tx, ty].
        bits = (
            "0"
            + "1"
            + f"{4:05b}"
            + signed_bits(3, 4)
            + signed_bits(-2, 4)
            + f"{1:05b}"
            + "0"
            + "0"
        )
        bits += "0" * (-len(bits) % 8)
        payload = bytes(int(bits[offset : offset + 8], 2) for offset in range(0, len(bits), 8))

        self.assertEqual(
            read_matrix(BitReader(payload)),
            Matrix(1.0, 3 / 65536.0, -2 / 65536.0, 1.0, 0.0, 0.0),
        )

    def test_flattening_preserves_parent_and_nested_display_order(self) -> None:
        document = self.make_document()
        child_back = Placement(1, instance_id=30)
        child_front = Placement(4, instance_id=31)
        child_frame = {7: child_front, 2: child_back}
        child = SpriteDefinition(2, [child_frame, child_frame], {})
        document.sprites[2] = child
        parent = SpriteDefinition(
            3,
            [
                {
                    8: Placement(1, instance_id=43),
                    5: Placement(2, instance_id=42),
                    1: Placement(4, instance_id=41),
                }
            ],
            {},
        )

        entries = TimelineFlattener(document, StaticSymbolCompiler(document)).flatten_action_frame(
            parent, 0, 0
        )

        self.assertEqual(
            [entry.symbol for entry in entries],
            ["character:4", "character:1", "character:4", "character:1"],
        )
        self.assertEqual([entry.depth for entry in entries], [0, 1, 2, 3])

    def test_nested_rate_uses_wall_clock_instead_of_parent_ticks(self) -> None:
        document = self.make_document()
        first = Placement(1, instance_id=10)
        second = Placement(4, instance_id=11)
        child = SpriteDefinition(2, [{1: first}, {1: second}], {}, frame_rate=12.0)
        parent_placement = Placement(2, instance_id=20)
        parent = SpriteDefinition(3, [{1: parent_placement}] * 4, {})
        document.sprites.update({2: child, 3: parent})
        flattener = TimelineFlattener(document, StaticSymbolCompiler(document))

        at_zero = flattener.flatten_action_time(parent, 0, 0.0)
        at_one_parent_tick = flattener.flatten_action_time(parent, 0, 1 / 24)
        at_two_parent_ticks = flattener.flatten_action_time(parent, 0, 2 / 24)

        self.assertEqual(at_zero[0].symbol, at_one_parent_tick[0].symbol)
        self.assertNotEqual(at_zero[0].symbol, at_two_parent_ticks[0].symbol)

        child.frame_rate = 48.0
        at_one_fast_tick = flattener.flatten_action_time(parent, 0, 1 / 48)
        self.assertNotEqual(at_zero[0].symbol, at_one_fast_tick[0].symbol)

    def test_same_character_replacement_gets_a_fresh_instance(self) -> None:
        document = self.make_document()
        original = Placement(1, Matrix(tx=7), instance_id=0)
        display_list = {5: original}
        # PlaceObject2 Move + HasCharacter, depth 5, same character ID 1.
        document.display_list.place_object_2(bytes([0x03]) + struct.pack("<HH", 5, 1), display_list)

        self.assertEqual(display_list[5].character_id, 1)
        self.assertEqual(display_list[5].matrix, original.matrix)
        self.assertNotEqual(display_list[5].instance_id, original.instance_id)

    def test_named_monster_steps_every_pure_keyframe_pose(self) -> None:
        resource = support.requested_resource(support.MONSTER_ASSET)
        if not resource:
            self.skipTest(f"set {support.MONSTER_ASSET} to a populated monster ID")
        source = support.source_path(resource)
        if not source.is_file():
            self.skipTest(f"local source {source.name} is not populated")
        document = SwfDocument.load(source)
        export_name, root_id = select_export(document, resource)
        compiled = compile_resource(document, export_name, root_id)

        self.assertTrue(compiled.data["animations"])
        for animation in compiled.data["animations"].values():
            self.assertFalse(animation["interpolate"])
            self.assertFalse(animation["interpolate_loop"])
            self.assertEqual(animation["step_transitions"], [])
        self.assertTrue(compiled.report["checks"]["pure_keyframe_poses_stepped_at_runtime"])

if __name__ == "__main__":
    unittest.main()
