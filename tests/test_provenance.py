"""Provenance: canonical fingerprints, records, and reuse detection."""

import json
import tempfile
import unittest
from pathlib import Path

from tdsheep_forge.build.provenance import (
    ConversionRecord,
    aggregate,
    content_fingerprint,
    fingerprint,
    load_record,
    record_is_current,
    sha256_file,
    write_record,
)


class FingerprintTests(unittest.TestCase):
    def test_fingerprint_ignores_key_order_and_formatting(self):
        first = fingerprint({"a": 1, "b": [1, 2], "c": {"d": None}})
        second = fingerprint({"c": {"d": None}, "b": [1, 2], "a": 1})
        self.assertEqual(first, second)

    def test_fingerprint_separates_catalog_from_artwork_data(self):
        artwork = {"swf": "deadbeef", "options": {"raster_scale": 2.0}}
        name_a = fingerprint({"id": "map-a", "name": "甲", "index": 1})
        name_b = fingerprint({"id": "map-a", "name": "乙", "index": 1})
        self.assertEqual(fingerprint(artwork), fingerprint(dict(artwork)))
        self.assertNotEqual(name_a, name_b)

    def test_content_fingerprint_ignores_bytecode_caches(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "a.py").write_text("x = 1\n", encoding="utf-8")
            before = content_fingerprint(root)
            (root / "__pycache__").mkdir()
            (root / "__pycache__" / "a.pyc").write_bytes(b"cache")
            self.assertEqual(before, content_fingerprint(root))
            (root / "a.py").write_text("x = 2\n", encoding="utf-8")
            self.assertNotEqual(before, content_fingerprint(root))


class RecordTests(unittest.TestCase):
    def make_record(self, files):
        return ConversionRecord(
            recipe="monsters",
            resource="monster-a",
            artwork_fingerprint="art",
            catalog_fingerprint="cat",
            build_fingerprint="build",
            options={"profile": "rendering"},
            consumed={"swf": "abc"},
            files=files,
            diagnostics={"fps": 24.0},
            toolchain={"godot": "4.7.2"},
        )

    def test_round_trip_is_stable_and_aggregates_the_delivery(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "animation.zip").write_bytes(b"payload")
            files = {"animation.zip": sha256_file(root / "animation.zip")}
            record = self.make_record(files)
            self.assertEqual(record.delivery_hash, aggregate(files))

            path = root / "records" / "monster-a.json"
            write_record(path, record)
            self.assertEqual(load_record(path), record)
            payload = json.loads(path.read_text())
            self.assertEqual(payload["delivery_hash"], record.delivery_hash)
            self.assertNotIn(str(root), path.read_text())

    def test_reuse_requires_every_delivered_file_to_match_its_hash(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "animation.zip").write_bytes(b"payload")
            files = {"animation.zip": sha256_file(root / "animation.zip")}
            record = self.make_record(files)
            self.assertTrue(record_is_current(record, root))
            (root / "animation.zip").write_bytes(b"tampered")
            self.assertFalse(record_is_current(record, root))
            (root / "animation.zip").unlink()
            self.assertFalse(record_is_current(record, root))

    def test_missing_or_old_schema_records_are_ignored(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "record.json"
            self.assertIsNone(load_record(path))
            path.write_text(json.dumps({"schema": 0, "recipe": "monsters"}))
            self.assertIsNone(load_record(path))
            path.write_text("not json")
            self.assertIsNone(load_record(path))


if __name__ == "__main__":
    unittest.main()
