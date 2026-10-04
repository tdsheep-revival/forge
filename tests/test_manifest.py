"""Manifest interpretation: ordering, validation, projections, and selection."""

import json
import tempfile
import unittest
from pathlib import Path

import support
from framewright.core.errors import ConversionError

from tdsheep_forge.manifest import (
    load_manifest,
    map_entries,
    monster_entries,
    select_entries,
)


class MapEntryTests(unittest.TestCase):
    def test_entries_are_ordered_by_index_then_id_and_project_consumed_fields(self):
        manifest = {
            "umaps": {
                "map-c": {"name": "乙", "index": 100},
                "map-a": {"name": "甲", "index": 10, "need_lev": 3},
                "map-e": {"name": "丙", "index": 100},
                "map-d": {"name": "丁", "index": 10},
            }
        }
        entries = map_entries(manifest)
        self.assertEqual(
            [entry.resource_id for entry in entries], ["map-a", "map-d", "map-c", "map-e"]
        )
        self.assertEqual(
            entries[0].projection, {"id": "map-a", "name": "甲", "index": 10, "need_lev": 3}
        )
        self.assertNotIn("need_lev", entries[1].projection)

    def test_unrelated_manifest_fields_never_enter_a_projection(self):
        entries = map_entries(
            {"umaps": {"map-a": {"name": "甲", "index": 10, "hard_ness": 9, "boss": ["x"]}}}
        )
        self.assertEqual(set(entries[0].projection), {"id", "name", "index"})

    def test_invalid_map_configuration_is_rejected(self):
        for section, message in (
            ({"umaps": []}, "must contain an object"),
            ({"umaps": {"map-a": {"index": 1}}}, "missing its original name"),
            ({"umaps": {"map-a": {"name": "甲"}}}, "invalid index"),
            ({"umaps": {"map-a": {"name": "甲", "index": True}}}, "invalid index"),
            (
                {"umaps": {"map-a": {"name": "甲", "index": 1, "need_lev": "3"}}},
                "invalid need_lev",
            ),
        ):
            with self.subTest(section=section), self.assertRaisesRegex(ConversionError, message):
                map_entries(section)


class MonsterEntryTests(unittest.TestCase):
    def test_aliases_sharing_one_swf_stay_grouped_and_ordered(self):
        manifest = {
            "wolfs": {
                "monster-alias": {"res": "monster-a", "name": "别名"},
                "monster-a": {"name": "本体"},
                "monster-b": {"name": "另一个"},
            }
        }
        entries = {entry.resource_id: entry for entry in monster_entries(manifest)}
        self.assertEqual(sorted(entries), ["monster-a", "monster-b"])
        self.assertEqual(entries["monster-a"].keys, ("monster-a", "monster-alias"))
        self.assertEqual(entries["monster-a"].projection["keys"], ["monster-a", "monster-alias"])
        self.assertEqual(entries["monster-b"].keys, ("monster-b",))

    def test_unsafe_resource_names_are_rejected(self):
        with self.assertRaisesRegex(ConversionError, "unsafe resource name"):
            monster_entries({"wolfs": {"monster-a": {"res": "nested/name"}}})


class SelectionTests(unittest.TestCase):
    def setUp(self):
        self.entries = map_entries(
            {"umaps": {"map-a": {"name": "甲", "index": 1}, "map-b": {"name": "乙", "index": 2}}}
        )

    def test_selection_accepts_resource_ids_and_reports_unknown_values(self):
        selected, unknown = select_entries(self.entries, ["map-b", "nope"])
        self.assertEqual([entry.resource_id for entry in selected], ["map-b"])
        self.assertEqual(unknown, ["nope"])

    def test_empty_selection_keeps_every_entry(self):
        selected, unknown = select_entries(self.entries, None)
        self.assertEqual(len(selected), 2)
        self.assertEqual(unknown, [])

    def test_monster_selection_accepts_a_catalog_alias(self):
        entries = monster_entries({"wolfs": {"monster-alias": {"res": "monster-a"}}})
        selected, unknown = select_entries(entries, ["monster-alias"])
        self.assertEqual([entry.resource_id for entry in selected], ["monster-a"])
        self.assertEqual(unknown, [])


class LocalManifestTests(unittest.TestCase):
    """Structural facts about the local manifest, without naming any asset."""

    def setUp(self):
        if not support.manifest_available():
            self.skipTest("local inputs/sys_config.json not populated")

    def test_map_catalog_matches_the_manifest_and_is_ordered(self):
        manifest = load_manifest(support.MANIFEST)
        entries = map_entries(manifest)
        self.assertEqual({entry.resource_id for entry in entries}, set(manifest["umaps"]))
        indexes = [entry.projection["index"] for entry in entries]
        self.assertEqual(indexes, sorted(indexes))
        for entry in entries:
            info = manifest["umaps"][entry.resource_id]
            self.assertEqual(entry.projection["name"], info["name"])
            self.assertTrue(entry.projection["name"])

    def test_tied_indexes_are_ordered_by_resource_id(self):
        by_index: dict[int, list[str]] = {}
        for entry in map_entries(load_manifest(support.MANIFEST)):
            by_index.setdefault(entry.projection["index"], []).append(entry.resource_id)
        for index, identifiers in by_index.items():
            with self.subTest(index=index):
                self.assertEqual(identifiers, sorted(identifiers))

    def test_every_selected_map_has_a_local_source(self):
        for entry in map_entries(load_manifest(support.MANIFEST)):
            self.assertTrue(support.source_path(entry.resource_id).is_file(), entry.resource_id)


class LoadManifestTests(unittest.TestCase):
    def test_load_accepts_a_string_path(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "manifest.json"
            path.write_text(json.dumps({"umaps": {}}), encoding="utf-8")
            self.assertEqual(load_manifest(str(path)), {"umaps": {}})

    def test_load_reports_unreadable_and_non_object_manifests(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            with self.assertRaisesRegex(ConversionError, "Could not read manifest"):
                load_manifest(root / "missing.json")
            path = root / "manifest.json"
            path.write_text(json.dumps([1, 2]), encoding="utf-8")
            with self.assertRaisesRegex(ConversionError, "must contain a JSON object"):
                load_manifest(path)


if __name__ == "__main__":
    unittest.main()
