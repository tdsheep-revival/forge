"""Build orchestration: staging, cleanup, delivery, and failure records."""

import json
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
from io import StringIO
from pathlib import Path
from unittest import mock

from framewright.core.errors import ConversionError
from framewright.exporters.runtime_package import runtime_files

from tdsheep_forge.build.context import BuildContext, BuildPaths
from tdsheep_forge.build.delivery import load_owned
from tdsheep_forge.build.orchestrator import (
    require_profiles,
    resource_fingerprints,
    run_build,
)
from tdsheep_forge.build.staging import publish_directory, remove_owned
from tdsheep_forge.build.tools import Toolchain
from tdsheep_forge.manifest import ResourceEntry
from tdsheep_forge.playground.sync import verify
from tdsheep_forge.recipes import (
    _REGISTRY,
    CatalogRow,
    ConversionResult,
    Recipe,
    SharedFile,
    StagedFile,
    keeps_previous_entry,
)
from tdsheep_forge.recipes import get as get_recipe


class StagingTests(unittest.TestCase):
    def test_failed_publish_keeps_the_previous_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination = root / "bundle"
            destination.mkdir()
            (destination / "animation.zip").write_bytes(b"previous")
            with self.assertRaises(OSError):
                publish_directory(root / "missing-staging", destination)
            self.assertEqual((destination / "animation.zip").read_bytes(), b"previous")

    def test_successful_publish_replaces_the_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            destination = root / "bundle"
            destination.mkdir()
            (destination / "old").write_text("old")
            staging = root / "staging"
            staging.mkdir()
            (staging / "new").write_text("new")
            publish_directory(staging, destination)
            self.assertFalse((destination / "old").exists())
            self.assertEqual((destination / "new").read_text(), "new")

    def test_cleanup_removes_only_owned_files_and_prunes_empty_directories(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "maps" / "map-a" / "symbols").mkdir(parents=True)
            (root / "maps" / "map-a" / "map.tscn").write_text("generated")
            (root / "maps" / "map-a" / "symbols" / "a.svg").write_text("generated")
            (root / "maps" / "map-a" / "personal.svg").write_text("keep")
            removed = remove_owned(
                root,
                ["maps/map-a/map.tscn", "maps/map-a/symbols/a.svg", "maps/gone/missing.tscn"],
            )
            self.assertEqual(removed, ["maps/map-a/map.tscn", "maps/map-a/symbols/a.svg"])
            self.assertTrue((root / "maps" / "map-a" / "personal.svg").is_file())
            self.assertFalse((root / "maps" / "map-a" / "symbols").exists())


class RuntimeDeliveryTests(unittest.TestCase):
    def test_runtime_files_ship_scripts_shaders_and_uid_sidecars(self):
        files = runtime_files()
        self.assertIn("scripts/symbol_character_2d.gd", files)
        self.assertIn("scripts/symbol_character_2d.gd.uid", files)
        self.assertIn("shaders/map_color_transform.gdshader", files)
        self.assertIn("shaders/map_color_transform.gdshader.uid", files)


class FingerprintSplitTests(unittest.TestCase):
    def make_context(self, root: Path) -> BuildContext:
        paths = BuildPaths(
            assets_dir=root / "swf",
            manifest=root / "sys_config.json",
            delivery_dir=root / "delivered",
            intermediate_dir=root / "intermediate",
        )
        return BuildContext(
            paths=paths,
            toolchain=Toolchain({}),
            compiler_fingerprint="compiler",
            runtime_fingerprint="runtime",
        )

    def test_a_manifest_only_change_refreshes_the_catalog_not_the_artwork(self):
        with tempfile.TemporaryDirectory() as temporary:
            context = self.make_context(Path(temporary))
            recipe = get_recipe("maps")
            consumed = {"swf": "deadbeef"}
            first = resource_fingerprints(
                context,
                recipe,
                ResourceEntry("map-a", ("map-a",), {"id": "map-a", "name": "甲", "index": 1}),
                consumed,
            )
            second = resource_fingerprints(
                context,
                recipe,
                ResourceEntry("map-a", ("map-a",), {"id": "map-a", "name": "乙", "index": 1}),
                consumed,
            )
            self.assertEqual(first[1], second[1], "artwork fingerprint must not move")
            self.assertNotEqual(first[2], second[2], "catalog fingerprint must move")
            self.assertEqual(first[3], second[3], "a rename must not recompile artwork")

    def test_sprite_frame_rates_participate_in_the_artwork_fingerprint(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            entry = ResourceEntry("map-a", ("map-a",), {"id": "map-a", "name": "甲", "index": 1})
            plain = resource_fingerprints(
                self.make_context(root), get_recipe("maps"), entry, {"swf": "deadbeef"}
            )
            overridden = resource_fingerprints(
                replace(self.make_context(root), sprite_frame_rates={"map-a": ["12"]}),
                get_recipe("maps"),
                entry,
                {"swf": "deadbeef"},
            )
            self.assertNotEqual(plain[1], overridden[1], "the rate is an artwork input")
            self.assertNotEqual(plain[0], overridden[0], "the rate is a recorded option")

    def test_shared_corpus_files_participate_in_the_artwork_fingerprint(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            recipe = get_recipe("maps")
            entry = ResourceEntry("map-a", ("map-a",), {"id": "map-a", "name": "甲", "index": 1})
            baseline = resource_fingerprints(
                self.make_context(root), recipe, entry, {"swf": "deadbeef"}
            )
            shared = replace(
                self.make_context(root),
                corpus={recipe.name: {"shared": {"atlases/a.svg": "deadbeef"}}},
            )
            with_shared = resource_fingerprints(
                shared, recipe, entry, {"swf": "deadbeef"}
            )
            self.assertNotEqual(baseline[1], with_shared[1])


class BuildRunTests(unittest.TestCase):
    def make_paths(self, root: Path, manifest: dict) -> BuildPaths:
        manifest_path = root / "sys_config.json"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        (root / "swf").mkdir()
        return BuildPaths(
            assets_dir=root / "swf",
            manifest=manifest_path,
            delivery_dir=root / "delivered",
            intermediate_dir=root / "intermediate",
        )

    def test_missing_source_records_a_failure_and_publishes_the_runtime_layer(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"wolfs": {"monster-a": {}}, "umaps": {}})
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                code = run_build("monsters", paths)
            self.assertEqual(code, 1)
            failure = json.loads(
                (paths.failures_dir / "monsters" / "monster-a.json").read_text(encoding="utf-8")
            )
            self.assertIn("Source SWF is missing", failure["error"])
            self.assertTrue((paths.delivery_root / "scripts" / "symbol_character_2d.gd").is_file())
            owned = load_owned(paths.intermediate_dir)
            self.assertIn("scripts/symbol_character_2d.gd", owned["runtime"])
            self.assertIn("monsters/catalog.zip", owned["recipes"]["monsters"])

    def test_unknown_only_value_is_rejected_before_conversion(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"wolfs": {"monster-a": {}}, "umaps": {}})
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                code = run_build("monsters", paths, only=["missing"])
            self.assertEqual(code, 2)
            self.assertFalse(paths.failures_dir.exists())

    def test_profile_is_refused_when_a_selected_recipe_does_not_support_it(self):
        recipe = replace(get_recipe("maps"), supported_profiles=("rendering",))
        with self.assertRaisesRegex(ConversionError, "not implemented for: maps"):
            require_profiles([recipe], "size")
        require_profiles([recipe], "rendering")

    def test_supported_profile_is_accepted(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"umaps": {}, "wolfs": {}})
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                code = run_build("monsters", paths, profile="size")
            self.assertEqual(code, 0)
            self.assertNotIn("not implemented", stderr.getvalue())

    def test_broken_manifest_is_reported(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"wolfs": []})
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                code = run_build("monsters", paths)
            self.assertEqual(code, 2)


class _StubConversion:
    """A one-file recipe whose conversion can be told to fail."""

    fail = False

    @staticmethod
    def select(manifest: dict) -> list[ResourceEntry]:
        return [
            ResourceEntry(
                resource,
                (resource,),
                {"id": resource, "name": f"name-{resource}", "index": index},
            )
            for index, resource in enumerate(sorted(manifest.get("stubs") or {}), start=1)
        ]

    @staticmethod
    def conversion_options(context: BuildContext) -> dict:
        return {"profile": context.profile}

    @staticmethod
    def convert(context: BuildContext, entry: ResourceEntry, staging: Path) -> ConversionResult:
        if _StubConversion.fail:
            raise ConversionError("stub conversion failed")
        name = "payload.txt"
        (staging / name).write_text(f"{entry.resource_id}\n", encoding="utf-8")
        return ConversionResult(
            (StagedFile(name, f"stub/{entry.resource_id}/{name}"),), (), {"stub": True}
        )

    @staticmethod
    def render_catalog(
        context: BuildContext,
        rows: list[CatalogRow],
        previous: bytes | None = None,
        keep: set[str] | None = None,
    ) -> bytes:
        merged: dict[str, dict] = {}
        if previous:
            for entry in json.loads(previous.decode("utf-8")).get("entries", []):
                if keeps_previous_entry(str(entry["id"]), rows, keep):
                    merged[str(entry["id"])] = entry
        for row in rows:
            if row.status != "error":
                merged[row.entry.resource_id] = {
                    "id": row.entry.resource_id,
                    "name": row.entry.projection["name"],
                    "status": "success",
                }
        document = {"version": 1, "entries": [merged[key] for key in sorted(merged)]}
        return json.dumps(document, separators=(",", ":"), sort_keys=True).encode("utf-8")


def stub_recipe() -> Recipe:
    return Recipe(
        name="stub",
        select=_StubConversion.select,
        required_tools=(),
        supported_profiles=("rendering", "size"),
        conversion_options=_StubConversion.conversion_options,
        convert=_StubConversion.convert,
        catalog_path="stub/catalog.json",
        render_catalog=_StubConversion.render_catalog,
    )


class _CorpusConversion(_StubConversion):
    """A corpus recipe that publishes one shared page and can be told to fail."""

    fail_corpus = False
    stages = 0
    salt = 0

    @staticmethod
    def prepare_corpus(context: BuildContext, entries: list[ResourceEntry]):
        if _CorpusConversion.fail_corpus:
            raise ConversionError("corpus stage failed")
        _CorpusConversion.stages += 1
        workspace = context.corpus["corpus"]["workspace"]
        page = workspace / f"shared-{_CorpusConversion.salt}.txt"
        page.write_text(f"shared-{_CorpusConversion.salt}\n", encoding="utf-8")
        return (SharedFile(page, f"corpus/shared-{_CorpusConversion.salt}.txt"),)

    @staticmethod
    def convert(context: BuildContext, entry: ResourceEntry, staging: Path) -> ConversionResult:
        name = "payload.txt"
        (staging / name).write_text(f"{entry.resource_id}\n", encoding="utf-8")
        return ConversionResult(
            (StagedFile(name, f"corpus/{entry.resource_id}/{name}"),), (), {"corpus": True}
        )


def corpus_recipe() -> Recipe:
    return Recipe(
        name="corpus",
        select=_StubConversion.select,
        required_tools=(),
        supported_profiles=("rendering",),
        conversion_options=_StubConversion.conversion_options,
        convert=_CorpusConversion.convert,
        catalog_path="corpus/catalog.json",
        render_catalog=_StubConversion.render_catalog,
        corpus_profiles=("rendering",),
        prepare_corpus=_CorpusConversion.prepare_corpus,
    )


class FailureRetentionTests(unittest.TestCase):
    """One broken source never deletes the assets a previous build delivered."""

    def setUp(self):
        _StubConversion.fail = False
        registry = mock.patch.dict(_REGISTRY, {"stub": stub_recipe()})
        registry.start()
        self.addCleanup(registry.stop)
        self.addCleanup(setattr, _StubConversion, "fail", False)

    def make_paths(self, root: Path, manifest: dict) -> BuildPaths:
        manifest_path = root / "sys_config.json"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        (root / "swf").mkdir()
        # The orchestrator refuses a resource without a source, so the stub needs
        # a placeholder byte stream even though it never parses it.
        (root / "swf" / "stub-a.swf").write_bytes(b"FWS")
        return BuildPaths(
            assets_dir=root / "swf",
            manifest=manifest_path,
            delivery_dir=root / "delivered",
            intermediate_dir=root / "intermediate",
        )

    def build(self, paths: BuildPaths, manifest: dict, *, force: bool = False, kind: str = "stub") -> int:
        paths.manifest.write_text(json.dumps(manifest), encoding="utf-8")
        with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
            return run_build(kind, paths, force=force)

    def test_a_failed_conversion_keeps_the_previously_delivered_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"umaps": {}, "wolfs": {}})
            manifest = {"umaps": {}, "wolfs": {}, "stubs": {"stub-a": {}}}
            delivered = paths.delivery_root / "stub" / "stub-a" / "payload.txt"
            record = paths.records_dir / "stub" / "stub-a.json"
            self.assertEqual(self.build(paths, manifest), 0)
            payload, recorded = delivered.read_bytes(), record.read_bytes()
            self.assertIn(
                "stub/stub-a/payload.txt", load_owned(paths.intermediate_dir)["recipes"]["stub"]
            )
            # The runtime layer, the catalog, and the resource are all recorded.
            self.assertEqual(verify(paths), [])

            _StubConversion.fail = True
            # Reuse would skip the conversion entirely, so force a rebuild.
            self.assertEqual(self.build(paths, manifest, force=True), 1)
            self.assertEqual(delivered.read_bytes(), payload, "previous bytes must survive")
            self.assertEqual(record.read_bytes(), recorded, "previous record must survive")
            self.assertIn(
                "stub/stub-a/payload.txt", load_owned(paths.intermediate_dir)["recipes"]["stub"]
            )
            failure = json.loads(
                (paths.failures_dir / "stub" / "stub-a.json").read_text(encoding="utf-8")
            )
            self.assertIn("stub conversion failed", failure["error"])
            catalog = json.loads(
                (paths.delivery_root / "stub" / "catalog.json").read_text(encoding="utf-8")
            )
            self.assertEqual([entry["id"] for entry in catalog["entries"]], ["stub-a"])
            self.assertEqual(verify(paths), [])

            # A later run that reuses the resource is not failing any more.
            _StubConversion.fail = False
            self.assertEqual(self.build(paths, manifest), 0)
            self.assertFalse((paths.failures_dir / "stub" / "stub-a.json").exists())

    def test_a_failed_corpus_stage_retains_timing_diagnostics_without_delivering_them(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest = {"umaps": {}, "wolfs": {}, "stubs": {"stub-a": {}}}
            paths = self.make_paths(root, manifest)

            def fail(context, entries):
                workspace = context.corpus['corpus']['workspace']
                (workspace / 'timings.json').write_text('{"operations":[{"success":false}]}')
                optimized = workspace / 'optimized'
                optimized.mkdir()
                (optimized / 'timings.json').write_text('{"operations":[]}')
                raise ConversionError('corpus stage failed')

            with mock.patch.dict(_REGISTRY, {"corpus": replace(corpus_recipe(), prepare_corpus=fail)}):
                self.assertEqual(self.build(paths, manifest, kind='corpus', force=True), 1)
            corpus = paths.intermediate_dir / 'corpus/_corpus'
            self.assertFalse(json.loads((corpus / 'timings.json').read_text())['operations'][0]['success'])
            self.assertTrue((corpus / 'optimized/timings.json').exists())
            self.assertEqual(list(paths.delivery_root.rglob('timings.json')), [])

    def test_a_failed_corpus_stage_keeps_every_owned_file(self):
        registry = mock.patch.dict(_REGISTRY, {"corpus": corpus_recipe()})
        registry.start()
        self.addCleanup(registry.stop)
        self.addCleanup(setattr, _CorpusConversion, "fail_corpus", False)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"umaps": {}, "wolfs": {}})
            manifest = {"umaps": {}, "wolfs": {}, "stubs": {"stub-a": {}}}
            shared = paths.delivery_root / "corpus" / "shared-0.txt"
            self.assertEqual(self.build(paths, manifest, kind="corpus"), 0)
            self.assertIn(
                "corpus/shared-0.txt", load_owned(paths.intermediate_dir)["recipes"]["corpus"]
            )

            _CorpusConversion.fail_corpus = True
            self.assertEqual(self.build(paths, manifest, kind="corpus", force=True), 1)
            failure = json.loads(
                (paths.failures_dir / "corpus" / "_corpus.json").read_text(encoding="utf-8")
            )
            self.assertEqual(failure["resource"], "_corpus")
            self.assertIn("corpus stage failed", failure["error"])
            self.assertTrue(shared.is_file(), "a failed corpus must not delete shared pages")
            owned = load_owned(paths.intermediate_dir)["recipes"]["corpus"]
            self.assertIn("corpus/shared-0.txt", owned)
            self.assertIn("corpus/stub-a/payload.txt", owned)
            catalog = json.loads(
                (paths.delivery_root / "corpus" / "catalog.json").read_text(encoding="utf-8")
            )
            self.assertEqual([entry["id"] for entry in catalog["entries"]], ["stub-a"])
            self.assertEqual(verify(paths), [])

            _CorpusConversion.fail_corpus = False
            self.assertEqual(self.build(paths, manifest, kind="corpus"), 0)
            self.assertEqual(verify(paths), [])
            self.assertFalse((paths.failures_dir / "corpus" / "_corpus.json").exists())

    def test_a_resource_dropped_from_the_manifest_is_pruned(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"umaps": {}, "wolfs": {}})
            self.assertEqual(self.build(paths, {"umaps": {}, "wolfs": {}, "stubs": {"stub-a": {}}}), 0)
            self.assertEqual(self.build(paths, {"umaps": {}, "wolfs": {}, "stubs": {}}), 0)
            self.assertFalse((paths.delivery_root / "stub" / "stub-a").exists())
            self.assertFalse((paths.records_dir / "stub" / "stub-a.json").exists())
            self.assertNotIn(
                "stub/stub-a/payload.txt", load_owned(paths.intermediate_dir)["recipes"]["stub"]
            )
            catalog = json.loads(
                (paths.delivery_root / "stub" / "catalog.json").read_text(encoding="utf-8")
            )
            self.assertEqual(catalog["entries"], [])
            self.assertEqual(verify(paths), [])


class CorpusStageReuseTests(unittest.TestCase):
    """The pass chains only run when the corpus they describe changed."""

    def setUp(self):
        registry = mock.patch.dict(_REGISTRY, {"corpus": corpus_recipe()})
        registry.start()
        self.addCleanup(registry.stop)
        self.addCleanup(setattr, _CorpusConversion, "stages", 0)
        self.addCleanup(setattr, _CorpusConversion, "salt", 0)
        _CorpusConversion.stages = 0
        _CorpusConversion.salt = 0

    def make_paths(self, root: Path, manifest: dict) -> BuildPaths:
        manifest_path = root / "sys_config.json"
        manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
        (root / "swf").mkdir()
        (root / "swf" / "corpus-a.swf").write_bytes(b"FWS")
        return BuildPaths(
            assets_dir=root / "swf",
            manifest=manifest_path,
            delivery_dir=root / "delivered",
            intermediate_dir=root / "intermediate",
        )

    def build(self, paths: BuildPaths, *, force: bool = False, debug_json: bool = False) -> int:
        with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
            return run_build("corpus", paths, force=force, debug_json=debug_json)

    def test_an_unchanged_corpus_is_adopted_instead_of_staged_again(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"stubs": {"corpus-a": {}}})
            self.assertEqual(self.build(paths), 0)
            self.assertEqual(_CorpusConversion.stages, 1)
            page = paths.delivery_root / "corpus" / "shared-0.txt"
            payload = paths.delivery_root / "corpus" / "corpus-a" / "payload.txt"
            self.assertEqual(self.build(paths), 0)
            self.assertEqual(_CorpusConversion.stages, 1, "an unchanged corpus must not restage")
            self.assertTrue(page.is_file(), "the adopted page must stay delivered")
            self.assertTrue(payload.is_file())
            self.assertIn(
                "corpus/shared-0.txt", load_owned(paths.intermediate_dir)["recipes"]["corpus"]
            )
            self.assertEqual(verify(paths), [])

    def test_a_changed_source_stages_the_corpus_again(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"stubs": {"corpus-a": {}}})
            self.assertEqual(self.build(paths), 0)
            (paths.assets_dir / "corpus-a.swf").write_bytes(b"FWS2")
            self.assertEqual(self.build(paths), 0)
            self.assertEqual(_CorpusConversion.stages, 2)
            self.assertEqual(verify(paths), [])

    def test_a_missing_shared_page_stages_the_corpus_again(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"stubs": {"corpus-a": {}}})
            self.assertEqual(self.build(paths), 0)
            page = paths.delivery_root / "corpus" / "shared-0.txt"
            page.unlink()
            self.assertEqual(self.build(paths), 0)
            self.assertEqual(_CorpusConversion.stages, 2)
            self.assertTrue(page.is_file())
            self.assertEqual(verify(paths), [])

    def test_a_debug_json_build_stages_the_corpus_again(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"stubs": {"corpus-a": {}}})
            self.assertEqual(self.build(paths), 0)
            # The readable pixel dumps only exist because a pass run wrote them.
            self.assertEqual(self.build(paths, debug_json=True), 0)
            self.assertEqual(_CorpusConversion.stages, 2)

    def test_a_forced_build_stages_the_corpus_again(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"stubs": {"corpus-a": {}}})
            self.assertEqual(self.build(paths), 0)
            self.assertEqual(self.build(paths, force=True), 0)
            self.assertEqual(_CorpusConversion.stages, 2)

    def test_a_merged_shared_record_still_adopts_the_stage_it_produced(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = self.make_paths(root, {"stubs": {"corpus-a": {}, "corpus-b": {}}})
            (paths.assets_dir / "corpus-b.swf").write_bytes(b"FWS")
            self.assertEqual(self.build(paths), 0)
            # A restricted stage keeps the previous pages as well, so its record
            # is wider than what it produced; the resource fingerprints were
            # built against the produced set, so adoption must use that one.
            _CorpusConversion.salt = 1
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                self.assertEqual(
                    run_build("corpus", paths, only=["corpus-a", "corpus-b"], force=True), 0
                )
            self.assertEqual(_CorpusConversion.stages, 2)
            self.assertEqual(self.build(paths), 0)
            self.assertEqual(_CorpusConversion.stages, 2, "the produced set must be adopted")
            self.assertEqual(verify(paths), [])


if __name__ == "__main__":
    unittest.main()
