"""Recipe catalogs: the delivered contracts and their merge behaviour."""

import io
import json
import tempfile
import unittest
import zipfile
from pathlib import Path

from framewright.exporters.names import CATALOG_MEMBER_NAME

from tdsheep_forge.build.context import BuildContext, BuildPaths
from tdsheep_forge.build.tools import Toolchain
from tdsheep_forge.manifest import ResourceEntry
from tdsheep_forge.recipes import CatalogRow
from tdsheep_forge.recipes import maps as map_recipe
from tdsheep_forge.recipes import monsters as monster_recipe


def make_context(root: Path) -> BuildContext:
    paths = BuildPaths(
        assets_dir=root / "swf",
        manifest=root / "manifest.json",
        delivery_dir=root / "delivered",
        intermediate_dir=root / "intermediate",
    )
    return BuildContext(
        paths=paths,
        toolchain=Toolchain({}),
        compiler_fingerprint="compiler",
        runtime_fingerprint="runtime",
    )


def map_row(resource: str, index: int, name: str, status: str = "ok") -> CatalogRow:
    entry = ResourceEntry(resource, (resource,), {"id": resource, "name": name, "index": index})
    return CatalogRow(entry, status, {}, {"clip_rect": [0.0, 0.0, 10.0, 10.0]})


def monster_row(resource: str) -> CatalogRow:
    entry = ResourceEntry(resource, (resource,), {"resource": resource, "keys": [resource]})
    return CatalogRow(entry, "ok", {}, {"fps": 24.0, "catalog_keys": [resource]})


class MapCatalogTests(unittest.TestCase):
    def test_entries_carry_the_documented_contract_in_index_order(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = make_context(Path(temporary))
            document = json.loads(
                map_recipe.render_catalog(context, [map_row("map-b", 2, "B"), map_row("map-a", 1, "A")])
            )
            self.assertEqual(document["version"], 1)
            self.assertEqual([entry["id"] for entry in document["entries"]], ["map-a", "map-b"])
            self.assertEqual(document["entries"][0]["status"], "success")
            self.assertTrue(document["entries"][0]["scene"].startswith("res://"))
            self.assertEqual(document["entries"][0]["clip_rect"], [0.0, 0.0, 10.0, 10.0])

    def test_failed_rows_are_absent(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = make_context(Path(temporary))
            document = json.loads(
                map_recipe.render_catalog(context, [map_row("map-a", 1, "A", status="error")])
            )
            self.assertEqual(document["entries"], [])

    def test_a_restricted_build_keeps_previously_delivered_entries(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = make_context(Path(temporary))
            previous = json.dumps(
                {
                    "version": 1,
                    "entries": [
                        {
                            "id": "map-z",
                            "name": "Z",
                            "index": 9,
                            "scene": "res://framewright/maps/map-z/map.scn",
                            "status": "success",
                        }
                    ],
                }
            ).encode("utf-8")
            document = json.loads(
                map_recipe.render_catalog(context, [map_row("map-a", 1, "A")], previous)
            )
            self.assertEqual([entry["id"] for entry in document["entries"]], ["map-a", "map-z"])
            self.assertEqual(document["entries"][1]["scene"], "res://framewright/maps/map-z/map.scn")

    def test_an_unreadable_previous_catalog_is_ignored(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = make_context(Path(temporary))
            document = json.loads(
                map_recipe.render_catalog(context, [map_row("map-a", 1, "A")], b"not json")
            )
            self.assertEqual([entry["id"] for entry in document["entries"]], ["map-a"])


class MonsterCatalogTests(unittest.TestCase):
    def read_manifest(self, payload: bytes) -> dict:
        with zipfile.ZipFile(io.BytesIO(payload)) as archive:
            return json.loads(archive.read(CATALOG_MEMBER_NAME))

    def test_manifest_maps_catalog_keys_to_resolved_packages(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = make_context(Path(temporary))
            manifest = self.read_manifest(
                monster_recipe.render_catalog(context, [monster_row("monster-a")])
            )
            self.assertEqual(manifest["schema_version"], 2)
            self.assertEqual(sorted(manifest["entries"]), ["monster-a"])
            self.assertTrue(manifest["entries"]["monster-a"]["package"].endswith("animation.zip"))

    def test_a_restricted_build_keeps_previously_delivered_entries(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = make_context(Path(temporary))
            first = monster_recipe.render_catalog(context, [monster_row("monster-a")])
            merged = self.read_manifest(
                monster_recipe.render_catalog(context, [monster_row("monster-b")], first)
            )
            self.assertEqual(sorted(merged["entries"]), ["monster-a", "monster-b"])
            self.assertEqual(sorted(merged["packages"]), ["monster-a", "monster-b"])


if __name__ == "__main__":
    unittest.main()
