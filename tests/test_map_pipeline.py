"""Map pass scheduling and diagnostics, using synthetic workspaces."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from framewright.exporters.namespace import ROOT_NAMESPACE
from framewright.optimize.map_refinement import ImageErrorReference
from framewright.optimize.maps import Optimizer
from framewright.optimize.refine import Refiner


class WorkspaceTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        source = self.root / "source" / "m1"
        source.mkdir(parents=True)
        (source / "map.json").write_text('{}')
        with mock.patch("framewright.optimize.maps.shutil.which", return_value="godot"):
            self.optimizer = Refiner(source.parent, self.root / "output")
        self.optimizer.maps_dir.mkdir(parents=True)
        self.optimizer.run_godot = mock.Mock()

    def asset(self, name, **options):
        path = f"{ROOT_NAMESPACE}/maps/m1/symbols/{name}"
        disk = self.optimizer.disk_path(path)
        disk.parent.mkdir(parents=True, exist_ok=True)
        disk.write_bytes(name.encode())
        self.optimizer.records[path] = options
        return path

    def fake_images(self, stage, job):
        from PIL import Image
        metrics = {}
        for asset in job["assets"]:
            Image.new("RGB", (8, 8), (128, 0, 0)).save(asset["output"])
            metrics[asset["path"]] = {"bytes": 64 if self.optimizer.records[asset["path"]].get("coverage") else 192}
        Path(job["metrics_output"]).write_text(json.dumps(metrics))


class ImportSchedulingTests(WorkspaceTests):
    def test_resolution_trials_reuse_full_and_magnified_references(self):
        from PIL import Image
        optimizer = self.optimizer
        pixels = self.root / 'pixels.png'
        Image.new('RGBA', (256, 256), (85, 170, 51, 127)).save(pixels)
        self.asset('texture.png', pixels=pixels, layers={'bg'}, scale=1,
                   raster_scale=1)
        optimizer.max_zoom = 2
        optimizer.has_ambient = mock.Mock(return_value=False)
        optimizer.import_assets = mock.Mock()
        optimizer.dump_images = mock.Mock()
        optimizer.measure = mock.Mock()
        def edit(old, new, **options):
            optimizer.records[new] = optimizer.records.pop(old)
        optimizer.edit_asset = mock.Mock(side_effect=edit)
        # Reject the first full comparison and the second candidate's first
        # magnified patch; the third candidate reaches all sixteen patches.
        with mock.patch('framewright.optimize.refine.acceptable',
                        side_effect=[False, True, False, True] + [True] * 16), \
             mock.patch('framewright.optimize.refine.ImageErrorReference',
                        wraps=ImageErrorReference) as prepare:
            optimizer.resolution()
        self.assertEqual(prepare.call_count, 17)
        self.assertEqual(optimizer.changes[-1]['candidate_trials'], 3)
        self.assertEqual(optimizer.changes[-1]['render_error_resolution'], 1)
        self.assertEqual(optimizer.edit_asset.call_args.kwargs['ratio'], (256 / 96, 256 / 96))

    def test_disabling_checkpoints_skips_the_project_copy_and_checkpoint_json(self):
        optimizer = self.optimizer
        optimizer.checkpoints = False
        with mock.patch("framewright.optimize.refine.shutil.copytree") as copy:
            optimizer.checkpoint()
        copy.assert_not_called()
        self.assertFalse((optimizer.output / 'checkpoint.json').exists())
        self.assertFalse((optimizer.output / 'checkpoint-project').exists())

    def test_default_checkpoint_is_resumable(self):
        optimizer = self.optimizer
        (optimizer.project / '.map-optimizer-owned').write_text('fixture')
        optimizer.steps = [{'step': '06-source-formats'}]
        optimizer.checkpoint()
        with mock.patch("framewright.optimize.maps.shutil.which", return_value="godot"):
            resumed = Refiner(optimizer.source, optimizer.output, resume=True)
        resumed.run_godot = mock.Mock()
        resumed.build()
        self.assertEqual(resumed.steps, optimizer.steps)
        self.assertTrue((resumed.project / '.map-optimizer-owned').exists())
        resumed.run_godot.assert_called_once()

    def test_no_op_passes_do_not_launch_godot(self):
        optimizer = self.optimizer
        optimizer.import_assets("baseline")
        optimizer.run_godot.reset_mock()
        optimizer.measure = mock.Mock()
        for action in (optimizer.geometry, lambda: Optimizer.resolution(optimizer),
                       optimizer.crop, optimizer.coverage, optimizer.palettes,
                       lambda: Optimizer.formats(optimizer), optimizer.resolution,
                       optimizer.tiles, optimizer.gpu_compression, optimizer.atlas,
                       optimizer.formats):
            action()
        optimizer.run_godot.assert_not_called()
        self.assertEqual(optimizer.measure.call_count, 11)

    def test_unchanged_assets_skip_import_but_source_and_settings_changes_do_not(self):
        path = self.asset("texture.svg")
        optimizer = self.optimizer
        optimizer.import_assets("baseline")
        optimizer.run_godot.reset_mock()
        optimizer.import_assets("unchanged")
        optimizer.run_godot.assert_not_called()
        optimizer.disk_path(path).write_bytes(b"changed source")
        optimizer.import_assets("source")
        self.assertEqual(optimizer.run_godot.call_count, 1)
        optimizer.disk_path(path).with_suffix('.svg.import').write_text('svg/scale=0.5')
        optimizer.import_assets("settings")
        self.assertEqual(optimizer.run_godot.call_count, 2)

    def test_scene_edits_and_deleted_assets_are_imported_at_the_final_barrier(self):
        path = self.asset("texture.svg")
        optimizer = self.optimizer
        optimizer.import_assets("baseline")
        optimizer.run_godot.reset_mock()
        optimizer.records.pop(path)
        optimizer.disk_path(path).unlink()
        (optimizer.maps_dir / "map.tscn").write_text('[gd_scene format=3]')
        optimizer.import_assets("no_texture_changes")
        optimizer.run_godot.assert_not_called()
        optimizer.flush_imports("final")
        optimizer.run_godot.assert_called_once()
        optimizer.flush_imports("final-again")
        self.assertEqual(optimizer.run_godot.call_count, 1)

    def test_an_empty_image_job_does_not_launch_godot(self):
        self.optimizer.image_job("empty", {"assets": []})
        self.optimizer.run_godot.assert_not_called()


class PixelSchedulingTests(WorkspaceTests):
    def test_r8_atlas_pages_share_one_creation_job(self):
        from PIL import Image
        optimizer = self.optimizer
        optimizer.debug_snapshots = False
        optimizer.measure = mock.Mock()
        pages = {}
        creation_jobs = []
        for role in ('bg', 'world'):
            for number in range(3):
                pixels = self.root / f'{role}-{number}.png'
                Image.new('RGB', (32, 32), (128 + number, 0, 0)).save(pixels)
                self.asset(f'{role}-{number}.res', coverage=True, layers={role},
                           map='m1', pixels=pixels, gpu_bytes=1024)

        def images(stage, job):
            if not job['assets']:return
            if job.get('mode') == 'coverage':
                creation_jobs.append(job)
                for asset in job['assets']:
                    with Image.open(asset['input']) as image:
                        pages[asset['output']] = image.copy()
                    self.assertEqual(pages[asset['output']].getextrema()[1], 130)
                    optimizer.disk_path(asset['output']).write_bytes(b'R8 resource')
            else:
                metrics = {}
                for asset in job['assets']:
                    image = pages[asset['path']]
                    image.save(asset['output'])
                    metrics[asset['path']] = {'bytes': image.width * image.height}
                Path(job['metrics_output']).write_text(json.dumps(metrics))

        optimizer.image_job = mock.Mock(side_effect=images)
        optimizer.atlas()
        self.assertEqual(len(creation_jobs), 1)
        self.assertEqual(len(creation_jobs[0]['assets']), 2)
        self.assertEqual(len(optimizer.records), 2)
        self.assertTrue(all(record['coverage'] for record in optimizer.records.values()))
        self.assertTrue(all(optimizer.disk_path(path).exists() for path in optimizer.records))

    def test_gpu_trials_keep_accepted_pixels_and_restore_rejected_reference_data(self):
        from PIL import Image
        optimizer = self.optimizer
        optimizer.debug_snapshots = False
        optimizer.measure = mock.Mock()
        accepted = self.asset("accepted.png", layers={"bg"})
        rejected = self.asset("rejected.png", layers={"bg"})
        original_pixels = {}
        for path in (accepted, rejected):
            disk = optimizer.disk_path(path)
            Image.new("RGBA", (512, 512), "white").save(disk)
            imported = optimizer.project / '.godot' / (disk.stem + '.ctex')
            imported.parent.mkdir(parents=True, exist_ok=True)
            imported.write_bytes(b'x' * 200)
            disk.with_name(disk.name + '.import').write_text(
                f'path="res://.godot/{imported.name}"\ncompress/mode=0\n')
            pixels = self.root / (disk.stem + '-reference.png')
            with Image.open(disk) as image:
                image.save(pixels)
            original_pixels[path] = pixels
            optimizer.records[path].update(pixels=pixels, gpu_bytes=1048576)
        optimizer.import_assets("baseline")
        optimizer._dirty_pixels.clear()
        optimizer.run_godot.reset_mock()

        def images(stage, job):
            if not job['assets']:return
            metrics = {}
            for asset in job['assets']:
                path = asset['path']
                Image.new("RGBA", (512, 512), 'white' if path == accepted else 'black').save(asset['output'])
                metrics[path] = {'bytes': 524288}
                (optimizer.project / '.godot' / (optimizer.disk_path(path).stem + '.ctex')).write_bytes(b'x' * 100)
            Path(job['metrics_output']).write_text(json.dumps(metrics))

        optimizer.image_job = mock.Mock(side_effect=images)
        optimizer.gpu_compression()
        self.assertTrue(optimizer.records[accepted]['gpu_compressed'])
        self.assertEqual(optimizer.records[accepted]['gpu_bytes'], 524288)
        self.assertNotEqual(optimizer.records[accepted]['pixels'], original_pixels[accepted])
        self.assertNotIn('gpu_compressed', optimizer.records[rejected])
        self.assertEqual(optimizer.records[rejected]['gpu_bytes'], 1048576)
        self.assertEqual(optimizer.records[rejected]['pixels'], original_pixels[rejected])
        self.assertNotIn(rejected, optimizer._dirty_pixels)
        self.assertEqual(optimizer.run_godot.call_count, 2)
        self.assertIn('compress/mode=0', optimizer.disk_path(rejected).with_suffix('.png.import').read_text())

    def test_only_changed_textures_are_dumped_and_other_metrics_are_retained(self):
        first = self.asset("first.png")
        second = self.asset("second.res", coverage=True)
        optimizer = self.optimizer
        optimizer.debug_snapshots = False
        optimizer.image_job = mock.Mock(side_effect=self.fake_images)
        optimizer.import_assets("baseline")
        optimizer.dump_images("baseline")
        before = optimizer.records[second].copy()
        optimizer.image_job.reset_mock()
        optimizer.disk_path(first).write_bytes(b"updated")
        optimizer.import_assets("updated")
        optimizer.dump_images("updated")
        jobs = optimizer.image_job.call_args.args[1]["assets"]
        self.assertEqual([job["path"] for job in jobs], [first])
        self.assertEqual(optimizer.records[second], before)
        self.assertEqual(optimizer.records[second]["gpu_bytes"], 64)

    def test_debug_snapshot_copies_cached_pixels_without_dumping_them_again(self):
        path = self.asset("texture.png")
        optimizer = self.optimizer
        optimizer.image_job = mock.Mock(side_effect=self.fake_images)
        optimizer.import_assets("baseline")
        optimizer.dump_images("baseline")
        original = optimizer.records[path]["pixels"].read_bytes()
        optimizer.image_job.reset_mock()
        # Use the real empty-job guard after checking the requested job.
        optimizer.image_job.side_effect = lambda stage, job: self.fake_images(stage, job) if job['assets'] else None
        optimizer.dump_images("unchanged")
        self.assertEqual(optimizer.image_job.call_args.args[1]["assets"], [])
        self.assertEqual(optimizer.records[path]["pixels"].parent.name, "unchanged")
        self.assertEqual(optimizer.records[path]["pixels"].read_bytes(), original)

    def test_missing_cached_pixels_are_refreshed_without_another_import(self):
        path = self.asset("texture.png")
        optimizer = self.optimizer
        optimizer.image_job = mock.Mock(side_effect=self.fake_images)
        optimizer.import_assets("baseline")
        optimizer.dump_images("baseline")
        optimizer.records[path]["pixels"].unlink()
        optimizer.run_godot.reset_mock()
        optimizer.import_assets("unchanged")
        optimizer.dump_images("recovered")
        optimizer.run_godot.assert_not_called()
        self.assertTrue(optimizer.records[path]["pixels"].is_file())


class TimingTests(unittest.TestCase):
    def make_optimizer(self, root):
        optimizer = Optimizer.__new__(Optimizer)
        optimizer.output = root
        optimizer.project = root / "project"
        optimizer.godot = "godot"
        optimizer.timings = []
        optimizer.records = {}
        optimizer._imported_assets = None
        optimizer._dirty_pixels = set()
        return optimizer

    def test_timings_are_separate_from_deterministic_reports(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            report = root / "report.json"
            report.write_text('{"steps":[]}')
            optimizer = self.make_optimizer(root)
            with mock.patch("framewright.optimize.maps.perf_counter", side_effect=[10, 12]), optimizer.timing("baseline", "pass"):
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
                            return_value=mock.Mock(returncode=1)), self.assertRaisesRegex(RuntimeError, "Godot failed-import failed"):
                optimizer.import_assets("failed")
            operation = optimizer.timings[0]
            self.assertEqual(operation["kind"], "godot")
            self.assertEqual(operation["operation"], "import")
            self.assertFalse(operation["success"])


if __name__ == "__main__":
    unittest.main()
