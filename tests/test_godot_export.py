"""Godot export workspace materialisation, without requiring the engine."""

import tempfile
import unittest
from pathlib import Path

from framewright.core.errors import ConversionError
from framewright.exporters.godot import (
    PROJECT_CONFIG,
    SAVE_TOOL,
    import_assets,
    write_project,
)
from framewright.exporters.namespace import ROOT_NAMESPACE
from framewright.exporters.runtime_package import runtime_files, tool_files

NAMESPACE_DIR = ROOT_NAMESPACE.removeprefix("res://")


class WriteProjectTests(unittest.TestCase):
    def test_project_carries_the_minimal_config_runtime_and_tools(self):
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary) / "project"
            write_project(project, name="unit-test")
            config = (project / "project.godot").read_text(encoding="utf-8")
            self.assertEqual(config, PROJECT_CONFIG.format(name="unit-test"))
            self.assertIn('config/features=PackedStringArray("4.7")', config)
            self.assertIn('renderer/rendering_method="gl_compatibility"', config)
            # The runtime layer must land under the canonical namespace, because
            # generated scenes reference `res://framewright/scripts/...`.
            for relative in runtime_files():
                self.assertTrue((project / NAMESPACE_DIR / relative).is_file(), relative)
            for relative in tool_files():
                self.assertTrue((project / relative).is_file(), relative)
            self.assertTrue((project / "tools" / SAVE_TOOL).is_file())

    def test_runtime_layer_is_not_placed_at_the_project_root(self):
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary) / "project"
            write_project(project, name="unit-test")
            for relative in runtime_files():
                with self.subTest(relative=relative):
                    self.assertFalse((project / relative).exists(), relative)

    def test_writing_a_project_twice_is_idempotent(self):
        with tempfile.TemporaryDirectory() as temporary:
            project = Path(temporary) / "project"
            write_project(project, name="unit-test")
            first = sorted(p.relative_to(project).as_posix() for p in project.rglob("*") if p.is_file())
            write_project(project, name="unit-test")
            second = sorted(p.relative_to(project).as_posix() for p in project.rglob("*") if p.is_file())
            self.assertEqual(first, second)


class RuntimeLayerTests(unittest.TestCase):
    def test_runtime_and_tool_layers_stay_disjoint(self):
        runtime = set(runtime_files())
        tools = set(tool_files())
        self.assertTrue(runtime)
        self.assertTrue(tools)
        self.assertTrue(runtime.isdisjoint(tools))

    def test_scripts_ship_their_uid_sidecars(self):
        files = runtime_files()
        scripts = [name for name in files if name.startswith("scripts/") and name.endswith(".gd")]
        self.assertTrue(scripts)
        for name in scripts:
            with self.subTest(name=name):
                self.assertIn(f"{name}.uid", files)


class RunErrorTests(unittest.TestCase):
    def fake_godot(self, root: Path, body: str) -> str:
        """An executable Godot stand-in that writes a fixed stream and exits 0."""
        path = root / "godot"
        path.write_text(f"#!/bin/sh\n{body}\nexit 0\n", encoding="utf-8")
        path.chmod(0o755)
        return str(path)

    def test_a_script_error_fails_even_with_a_successful_exit_code(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            godot = self.fake_godot(root, "echo 'SCRIPT ERROR: boom' >&2")
            project = root / "project"
            write_project(project, name="unit-test")
            with self.assertRaisesRegex(ConversionError, "SCRIPT ERROR: boom"):
                import_assets(godot, project)

    def test_clean_output_passes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            godot = self.fake_godot(root, "echo 'Godot Engine v4.7.2'")
            project = root / "project"
            write_project(project, name="unit-test")
            import_assets(godot, project)


if __name__ == "__main__":
    unittest.main()
