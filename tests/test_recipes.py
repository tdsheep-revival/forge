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


def monster_row(resource: str) -> CatalogRow:
    entry = ResourceEntry(resource, (resource,), {"resource": resource, "keys": [resource]})
    return CatalogRow(entry, "ok", {}, {"fps": 24.0, "catalog_keys": [resource]})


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
