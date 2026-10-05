"""Playground synchronization: verification, the lock, and mirroring."""

import json
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path

from tdsheep_forge.build.context import BuildPaths
from tdsheep_forge.build.provenance import ConversionRecord, sha256_file, write_record
from tdsheep_forge.playground.sync import (
    LOCK_NAME,
    MIRROR_NAME,
    build_lock,
    debug_files,
    mirror,
    sync,
    tree_files,
    verify,
)

SCENE = "maps/map-a/map.scn"


def make_state(root: Path) -> BuildPaths:
    paths = BuildPaths(
        assets_dir=root / "swf",
        manifest=root / "sys_config.json",
        delivery_dir=root / "delivered",
        intermediate_dir=root / "intermediate",
    )
    scene = paths.delivery_root / SCENE
    scene.parent.mkdir(parents=True)
    scene.write_bytes(b"binary scene")
    write_record(
        paths.records_dir / "maps" / "map-a.json",
        ConversionRecord(
            recipe="maps",
            resource="map-a",
            artwork_fingerprint="artwork",
            catalog_fingerprint="catalog",
            build_fingerprint="build",
            options={"profile": "rendering"},
            consumed={"swf": "deadbeef"},
            files={SCENE: sha256_file(scene)},
        ),
    )
    return paths


class MirrorTests(unittest.TestCase):
    def test_mirror_copies_and_prunes_to_match_the_source(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            (source / "a").mkdir(parents=True)
            (source / "a" / "one.txt").write_text("one")
            destination = root / "destination"
            (destination / "stale").mkdir(parents=True)
            (destination / "stale" / "old.txt").write_text("old")
            (destination / "keep.txt").write_text("keep")

            copied, removed = mirror(tree_files(source), destination)
            self.assertEqual((copied, removed), (1, 2))
            self.assertEqual((destination / "a" / "one.txt").read_text(), "one")
            self.assertFalse((destination / "stale").exists())
            self.assertFalse((destination / "keep.txt").exists())

            again = mirror(tree_files(source), destination)
            self.assertEqual(again, (0, 0))

    def test_mirror_keeps_the_tracked_placeholder(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "source"
            source.mkdir()
            (source / "one.txt").write_text("one")
            destination = root / "destination"
            destination.mkdir()
            (destination / ".gitkeep").write_text("")
            # Godot owns `.import` sidecars; a mirror must not prune them.
            (destination / "one.txt.import").write_text("godot")
            mirror(tree_files(source), destination)
            self.assertTrue((destination / ".gitkeep").is_file())
            self.assertTrue((destination / "one.txt.import").is_file())
            self.assertTrue((destination / "one.txt").is_file())

    def test_debug_files_expose_readable_manifest_keys(self):
        with tempfile.TemporaryDirectory() as temporary:
            paths = make_state(Path(temporary))
            manifest = paths.intermediate_dir / "maps" / "map-a" / "map.json"
            manifest.parent.mkdir(parents=True, exist_ok=True)
            manifest.write_text("{}", encoding="utf-8")
            sources = debug_files(paths)
            self.assertEqual(list(sources), ["maps/map-a/map.json"])
            self.assertEqual(sources["maps/map-a/map.json"], manifest)


class SyncTests(unittest.TestCase):
    def test_missing_delivery_asks_for_a_build(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = BuildPaths(
                assets_dir=root / "swf",
                manifest=root / "sys_config.json",
                delivery_dir=root / "delivered",
                intermediate_dir=root / "intermediate",
            )
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                code = sync(paths, Path(temporary) / "playground")
            self.assertEqual(code, 2)
            self.assertIn("run `tdsheep-forge build all` first", stderr.getvalue())

    def test_update_lock_writes_the_lock_and_mirrors_the_tree(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = make_state(root)
            playground = root / "playground"
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                self.assertEqual(sync(paths, playground, update_lock=True), 0)
            lock = json.loads((playground / LOCK_NAME).read_text(encoding="utf-8"))
            self.assertEqual(lock["schema"], 1)
            self.assertEqual(list(lock["files"]), [SCENE])
            self.assertEqual(len(lock["inputs"]), 1)
            self.assertEqual(lock["inputs"][0]["resource"], "map-a")
            self.assertEqual(lock["inputs"][0]["manifest_hash"], "catalog")
            self.assertTrue((playground / MIRROR_NAME / SCENE).is_file())

    def test_a_matching_lock_verifies_without_update(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = make_state(root)
            playground = root / "playground"
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                self.assertEqual(sync(paths, playground, update_lock=True), 0)
                self.assertEqual(sync(paths, playground), 0)

    def test_a_missing_or_stale_lock_is_reported(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = make_state(root)
            playground = root / "playground"
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                self.assertEqual(sync(paths, playground), 1)
            self.assertIn("--update-lock", stderr.getvalue())

            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                sync(paths, playground, update_lock=True)
            lock_path = playground / LOCK_NAME
            lock = json.loads(lock_path.read_text(encoding="utf-8"))
            lock["aggregate"] = "stale"
            lock_path.write_text(json.dumps(lock), encoding="utf-8")
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                self.assertEqual(sync(paths, playground), 1)
            self.assertIn("does not match the delivered resources", stderr.getvalue())

    def test_tampered_or_missing_delivered_files_fail_verification(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = make_state(root)
            playground = root / "playground"
            (paths.delivery_root / SCENE).write_bytes(b"tampered")
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                self.assertEqual(sync(paths, playground, update_lock=True), 1)
            self.assertIn(f"modified delivered file {SCENE}", stderr.getvalue())

            (paths.delivery_root / SCENE).unlink()
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                self.assertEqual(sync(paths, playground), 1)
            self.assertIn(f"missing delivered file {SCENE}", stderr.getvalue())

    def test_an_unrecorded_delivered_file_fails_verification(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = make_state(root)
            rogue = paths.delivery_root / "rogue.txt"
            rogue.write_text("rogue", encoding="utf-8")
            self.assertEqual(verify(paths), ["unrecorded delivered file rogue.txt"])
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()) as stderr:
                self.assertEqual(sync(paths, root / "playground", update_lock=True), 1)
            self.assertIn("unrecorded delivered file rogue.txt", stderr.getvalue())
            rogue.unlink()
            self.assertEqual(verify(paths), [])

    def test_finder_metadata_does_not_change_the_lock_or_mirror(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = make_state(root)
            playground = root / "playground"
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                self.assertEqual(sync(paths, playground, update_lock=True), 0)
            original_lock = build_lock(paths)
            metadata = [paths.delivery_root / ".DS_Store",
                        paths.delivery_root / Path(SCENE).parent / ".DS_Store"]
            for path in metadata:
                path.write_bytes(b"source Finder metadata")
            existing = playground / MIRROR_NAME / ".DS_Store"
            existing.write_bytes(b"playground Finder metadata")
            self.assertEqual(verify(paths), [])
            self.assertEqual(build_lock(paths), original_lock)
            with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                self.assertEqual(sync(paths, playground), 0)
            self.assertEqual(existing.read_bytes(), b"playground Finder metadata")
            self.assertFalse((playground / MIRROR_NAME / Path(SCENE).parent / ".DS_Store").exists())
            self.assertTrue(all(path.read_bytes() == b"source Finder metadata" for path in metadata))

    def test_finder_exception_does_not_ignore_similarly_named_resources(self):
        with tempfile.TemporaryDirectory() as temporary:
            paths = make_state(Path(temporary))
            (paths.delivery_root / ".DS_Store.svg").write_text("unrecorded artwork")
            self.assertEqual(verify(paths), ["unrecorded delivered file .DS_Store.svg"])

    def test_lock_is_deterministic(self):
        with tempfile.TemporaryDirectory() as temporary:
            paths = make_state(Path(temporary))
            self.assertEqual(
                json.dumps(build_lock(paths), sort_keys=True),
                json.dumps(build_lock(paths), sort_keys=True),
            )


if __name__ == "__main__":
    unittest.main()
