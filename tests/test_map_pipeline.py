"""Map pass scheduling and diagnostics, using synthetic workspaces."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from framewright.optimize.maps import Optimizer


class TimingTests(unittest.TestCase):
    def make_optimizer(self, root):
        optimizer = Optimizer.__new__(Optimizer)
        optimizer.output = root
        optimizer.project = root / "project"
        optimizer.godot = "godot"
        optimizer.timings = []
        return optimizer

    def test_timings_are_separate_from_deterministic_reports(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            report = root / "report.json"
            report.write_text('{"steps":[]}')
            optimizer = self.make_optimizer(root)
            with mock.patch("framewright.optimize.maps.perf_counter", side_effect=[10, 12]):
                with optimizer.timing("baseline", "pass"):
                    pass
            operations = json.loads((root / "timings.json").read_text())["operations"]
            self.assertEqual(operations, [{"stage": "baseline", "kind": "pass",
                                          "seconds": 2, "success": True}])
            self.assertEqual(report.read_text(), '{"steps":[]}')
            self.assertNotIn(str(root), (root / "timings.json").read_text())

    def test_failed_godot_call_is_recorded_without_hiding_the_error(self):
        with tempfile.TemporaryDirectory() as temporary:
            optimizer = self.make_optimizer(Path(temporary))
            with mock.patch("framewright.optimize.maps.subprocess.run",
                            return_value=mock.Mock(returncode=1)):
                with self.assertRaisesRegex(RuntimeError, "Godot failed-import failed"):
                    optimizer.import_assets("failed")
            operation = optimizer.timings[0]
            self.assertEqual(operation["kind"], "godot")
            self.assertEqual(operation["operation"], "import")
            self.assertFalse(operation["success"])


if __name__ == "__main__":
    unittest.main()
