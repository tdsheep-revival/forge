"""Recipe catalogs: the delivered contracts and their merge behaviour."""

import io
import json
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock

from framewright.core.errors import ConversionError
from framewright.exporters.names import CATALOG_MEMBER_NAME

from tdsheep_forge.build.context import BuildContext, BuildPaths
from tdsheep_forge.build.tools import Tool, Toolchain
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


class MapConversionTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        paths = make_context(self.root).paths
        self.context = BuildContext(paths, Toolchain({'godot': Tool('godot', 'godot', 'fixture')}),
                                    'compiler', 'runtime')
        self.project = self.root / 'project'
        self.maps = self.project / 'framewright/maps'
        self.context.corpus['maps'] = {'project': self.project, 'produced': self.maps}
        self.entry = map_row('m1', 1, 'Fixture').entry
        source = self.maps / self.entry.resource_id
        source.mkdir(parents=True)
        (source / 'map.tscn').write_text('fixture scene')
        (source / 'map.json').write_text('{}')

    def save(self, command, project, scene, output):
        self.assertEqual(project, self.project)
        (project / output.removeprefix('res://')).write_bytes(b'compressed scene')

    def stage(self, name):
        path = self.root / name
        path.mkdir()
        return path

    def test_scene_saves_share_the_imported_project_and_keep_cross_map_dependencies(self):
        other = self.maps / 'synthetic-dependency/symbols/shared.svg'
        other.parent.mkdir(parents=True)
        other.write_text('shared symbol')
        with mock.patch.object(map_recipe, 'save_compressed_scene', side_effect=self.save) as save:
            result = map_recipe.convert(self.context, self.entry, self.stage('staging'))
        save.assert_called_once_with('godot', self.project,
                                    'res://framewright/maps/m1/map.tscn',
                                    'res://framewright/maps/m1/map.scn')
        self.assertTrue(other.is_file())
        self.assertEqual([file.relative for file in result.deliverable], ['maps/m1/map.scn'])
        self.assertNotIn('timings', str(result.diagnostics))
        self.assertEqual((self.root / 'staging/map.scn').read_bytes(), b'compressed scene')
        self.assertTrue((self.context.paths.intermediate_dir / 'maps/m1/timings.json').exists())

    def test_a_failed_save_keeps_previous_delivery_and_records_failed_timing(self):
        previous = self.context.paths.delivery_root / 'maps/m1/map.scn'
        previous.parent.mkdir(parents=True)
        previous.write_bytes(b'previous')
        with mock.patch.object(map_recipe, 'save_compressed_scene', side_effect=ConversionError('save failed')), self.assertRaisesRegex(ConversionError, 'save failed'):
            map_recipe.convert(self.context, self.entry, self.stage('failed'))
        self.assertEqual(previous.read_bytes(), b'previous')
        operations = json.loads((self.context.paths.intermediate_dir / 'maps/m1/timings.json').read_text())['operations']
        self.assertFalse(operations[0]['success'])
        with mock.patch.object(map_recipe, 'save_compressed_scene', side_effect=self.save):
            map_recipe.convert(self.context, self.entry, self.stage('recovered'))
        self.assertTrue(json.loads((self.context.paths.intermediate_dir / 'maps/m1/timings.json').read_text())['operations'][0]['success'])

    def test_a_successful_process_without_a_scene_is_still_a_failure(self):
        with mock.patch.object(map_recipe, 'save_compressed_scene'), self.assertRaisesRegex(ConversionError, 'did not produce'):
            map_recipe.convert(self.context, self.entry, self.stage('missing'))

    def test_two_maps_use_the_same_project_without_reimporting_or_copying_the_corpus(self):
        other_entry = map_row('synthetic-map', 2, 'Fixture').entry
        other_source = self.maps / other_entry.resource_id
        other_source.mkdir()
        (other_source / 'map.tscn').write_text('second fixture scene')
        with mock.patch.object(map_recipe, 'save_compressed_scene', side_effect=self.save) as save, mock.patch('framewright.exporters.godot.import_assets') as imports, mock.patch('framewright.exporters.godot.shutil.copytree') as copies:
            map_recipe.convert(self.context, self.entry, self.stage('first-map'))
            map_recipe.convert(self.context, other_entry, self.stage('second-map'))
        self.assertEqual(save.call_count, 2)
        self.assertTrue(all(call.args[1] == self.project for call in save.call_args_list))
        imports.assert_not_called()
        copies.assert_not_called()

    def test_corpus_preparation_disables_checkpoints_and_controls_debug_snapshots(self):
        workspace = self.root / 'corpus'
        self.context.corpus['maps'] = {'workspace': workspace}

        def refine(source, output, **options):
            (output / 'project/framewright/maps').mkdir(parents=True)

        with mock.patch.object(map_recipe, '_compile', return_value={}), mock.patch.object(map_recipe.map_passes, 'run') as optimize, mock.patch.object(map_recipe.refine_passes, 'run', side_effect=refine) as refinement:
            map_recipe.prepare_corpus(self.context, [self.entry])
        self.assertFalse(optimize.call_args.kwargs['debug_snapshots'])
        self.assertFalse(refinement.call_args.kwargs['debug_snapshots'])
        self.assertFalse(refinement.call_args.kwargs['checkpoints'])
        self.assertEqual(self.context.corpus['maps']['project'], workspace / 'refined/project')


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
