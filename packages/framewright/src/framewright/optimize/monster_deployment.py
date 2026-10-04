"""Build and measure lossless monster optimizations and an optional BC7 trial.

Uses Godot's own SVG importer and compares every RGBA atlas pixel. No image
libraries or raster-frame baking required. Source packages stay editable.
"""
import json
import math
import re
import shutil
import struct
import subprocess
import zipfile
from pathlib import Path

from ..atlas.svg import share_svg_paths
from ..exporters.godot import PROJECT_CONFIG
from ..exporters.namespace import ROOT_NAMESPACE
from ..exporters.runtime_package import runtime_files, tool_files


def pack_files(path):
    data = path.read_bytes()
    if data[:4] != b'GDPC' or struct.unpack_from('<I', data, 4)[0] != 4:
        raise ValueError('Bundle inspection requires Godot PCK v4')
    position = struct.unpack_from('<Q', data, 32)[0]
    count = struct.unpack_from('<I', data, position)[0]
    position += 4
    files = []
    for _ in range(count):
        length = struct.unpack_from('<I', data, position)[0]
        position += 4
        name = data[position:position+length].rstrip(b'\0').decode()
        position += length
        _, size = struct.unpack_from('<QQ', data, position)
        position += 36
        files.append({'path': name, 'bytes': size})
    return files


class Deployment:
    """Measures and verifies a monster deployment built from a delivered tree.

    `source` is the delivered tree holding `monsters/<id>/animation.zip` plus the
    namespaced runtime layer; `output` is a private directory for the throwaway
    project, packs, pixel references, and reports.
    """

    def __init__(self, source, output, *, godot='godot', baseline_runtime=None,
                 try_bc7=False, tests_dir=None):
        self.output = Path(output).resolve()
        self.project = self.output / 'project'
        self.source = Path(source).resolve()
        self.namespace_dir = self.project / ROOT_NAMESPACE.removeprefix('res://')
        self.monsters_dir = self.namespace_dir / 'monsters'
        self.baseline_runtime = Path(baseline_runtime).resolve() if baseline_runtime else None
        self.try_bc7 = try_bc7
        self.tests_dir = Path(tests_dir).resolve() if tests_dir else None
        if self.source == self.project or self.project in self.source.parents:
            raise ValueError('Choose a separate build output')
        self.godot = shutil.which(godot)
        if not self.godot:
            raise ValueError('Godot executable not found; install Godot 4.7 and put `godot` on PATH')
        self.steps = []

    def run(self, stage, *arguments):
        with (self.output / (stage + '.log')).open('w') as log:
            result = subprocess.run([self.godot, '--headless', '--path', str(self.project), '--log-file', str(self.output / 'engine.log'), *arguments], stdout=log, stderr=subprocess.STDOUT, timeout=300, check=False)
        text = (self.output / (stage + '.log')).read_text()
        # macOS sandbox can deny system certificate access, unrelated to assets.
        errors = [line for line in text.splitlines() if line.startswith(('SCRIPT ERROR:', 'ERROR:')) and 'ret != noErr' not in line]
        if result.returncode or errors:
            raise RuntimeError(f'{stage} failed: {errors[:3]}; see {self.output / (stage + ".log")}')

    def measure(self, stage, mode='compare', embedded=False):
        self.run(stage + '-import', '--editor', '--import', '--quit')
        job = {'mode': mode, 'packages': ['res://' + p.relative_to(self.project).as_posix() for p in sorted(self.monsters_dir.glob('*/animation.zip'))], 'assets': [{'path': 'res://' + p.relative_to(self.project).as_posix(), 'reference': str(self.output / 'pixels' / (p.parent.name + '-' + p.stem + '.rgba'))} for p in sorted(self.monsters_dir.glob('*/atlas*.svg'))], 'output': str(self.output / (stage + '-metrics.json'))}
        embedded_svg_bytes = 0
        if embedded:
            for package in sorted(self.monsters_dir.glob('*/animation.zip')):
                with zipfile.ZipFile(package) as archive:
                    data = json.loads(archive.read('animation.json'))
                    embedded_svg_bytes += sum(len(archive.read(name)) for name in archive.namelist() if name.endswith('.svg'))
                for page_index, page in enumerate(data['atlas_pages']):
                    name = page[0].removeprefix('zip://')
                    job['assets'].append({'path': 'zip://' + package.parent.name + '/' + name, 'package': 'res://' + package.relative_to(self.project).as_posix(), 'page': page_index, 'reference': str(self.output / 'pixels' / (package.parent.name + '-' + Path(name).stem + '.rgba'))})
        job_path = self.output / 'job.json'
        job_path.write_text(json.dumps(job))
        self.run(stage + '-metrics', '--script', 'res://tools/monster_asset_metrics.gd', '--', str(job_path))
        metrics = json.loads(Path(job['output']).read_text())
        pack = self.output / (stage + '.pck')
        self.run(stage + '-export', '--export-pack', 'Monsters', str(pack))
        files = pack_files(pack)
        if any(f['path'].endswith(('.json', '.svg')) or '/tools/' in f['path'] or '/tests/' in f['path'] for f in files):
            raise ValueError('Authoring/debug files leaked into PCK')
        included = {f['path'].removeprefix('res://') for f in files}
        catalog = 'res://' + (self.monsters_dir / 'catalog.zip').relative_to(self.project).as_posix()
        if not all(p.removeprefix('res://') in included for p in job['packages'] + [catalog]):
            raise ValueError('Runtime ZIP excluded from export')
        (self.output / (stage + '-pack-files.json')).write_text(json.dumps(files, indent=2))
        imported = 0
        for asset in job['assets']:
            if asset['path'].startswith('zip://'):
                continue
            p = self.project / asset['path'].removeprefix('res://')
            remaps = re.findall(r'^path(?:\.[^=]+)?="res://([^"]+)"', p.with_name(p.name + '.import').read_text(), re.MULTILINE)
            imported += sum((self.project / path).stat().st_size for path in set(remaps))
        pixels = sum(r['pixels'] for r in metrics['assets'])
        squared = sum(r['composite_squared_error'] for r in metrics['assets'])
        row = {'stage': stage, 'resources': len(job['packages']), 'texture_load_usec': sum(r['load_usec'] for r in metrics['assets']), 'svg_source_bytes': sum(p.stat().st_size for p in self.monsters_dir.glob('*/atlas*.svg')), 'animation_zip_bytes': sum(p.stat().st_size for p in self.monsters_dir.glob('*/animation.zip')), 'imported_texture_bytes': imported, 'pck_bytes': pack.stat().st_size, 'metadata_static_bytes': metrics['metadata_static_bytes'], 'resident_image_bytes': sum(r['resident_image_bytes'] for r in metrics['assets']), 'different_pixels': sum(r['different_pixels'] for r in metrics['assets']), 'max_composite_error': max(r['max_composite_error'] for r in metrics['assets']), 'composite_rmse': math.sqrt(squared / (pixels * 4))}
        row['standalone_svg_source_bytes'] = row['svg_source_bytes']
        row['svg_source_bytes'] += embedded_svg_bytes
        self.steps.append(row)
        (self.output / 'report.json').write_text(json.dumps({'steps': self.steps}, indent=2))
        print(json.dumps(row), flush=True)
        if mode != 'baseline' and 'lossless' in stage and row['different_pixels']:
            raise ValueError('Lossless atlas pixel gate failed')

    def build(self):
        self.output.mkdir(parents=True, exist_ok=True)
        if self.project.exists():
            if not (self.project / '.monster-optimizer-owned').exists():
                raise ValueError('Existing project is not owned by this optimizer')
            shutil.rmtree(self.project)
        self.project.mkdir()
        (self.project / '.monster-optimizer-owned').write_text('Generated by framewright.optimize.monster_deployment\n')
        (self.output / 'pixels').mkdir(exist_ok=True)
        for relative, payload in runtime_files().items():
            target = self.namespace_dir / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(payload)
        for relative, payload in tool_files().items():
            target = self.project / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(payload)
        (self.project / 'project.godot').write_text(PROJECT_CONFIG.format(name='framewright-monster-deployment'))
        target = self.monsters_dir
        target.mkdir(parents=True)
        source_monsters = self.source / 'monsters'
        shutil.copy2(source_monsters / 'catalog.zip', target / 'catalog.zip')
        for package in sorted(source_monsters.glob('*/animation.zip')):
            folder = target / package.parent.name
            folder.mkdir()
            shutil.copy2(package, folder / package.name)
            for svg in package.parent.glob('atlas*.svg'):
                shutil.copy2(svg, folder / svg.name)
        (self.project / 'export_presets.cfg').write_text('[preset.0]\nname="Monsters"\nplatform="Linux"\nrunnable=true\nexport_filter="all_resources"\ninclude_filter="framewright/monsters/*.zip"\nexclude_filter="tools/*,tests/*,*.json"\nscript_export_mode=2\n[preset.0.options]\ntexture_format/s3tc_bptc=true\ntexture_format/etc2_astc=false\n')
        runtime = self.namespace_dir / 'scripts/symbol_character_2d.gd'
        updated_runtime = runtime.read_text()
        if self.baseline_runtime:
            runtime.write_text(self.baseline_runtime.read_text())
        self.measure('00-baseline', 'baseline')
        runtime.write_text(updated_runtime)
        for svg in target.glob('*/atlas*.svg'):
            svg.write_text(share_svg_paths(svg.read_text()))
        self.measure('01-lossless')
        if self.try_bc7:
            for svg in target.glob('*/atlas*.svg'):
                imp = svg.with_name(svg.name + '.import')
                text = imp.read_text().replace('compress/mode=0', 'compress/mode=2').replace('compress/high_quality=false', 'compress/high_quality=true')
                imp.write_text(text)
            self.measure('02-bc7-candidate')
            for svg in target.glob('*/atlas*.svg'):
                imp = svg.with_name(svg.name + '.import')
                imp.write_text(imp.read_text().replace('compress/mode=2', 'compress/mode=0').replace('compress/high_quality=true', 'compress/high_quality=false'))
            self.run('restore-lossless', '--editor', '--import', '--quit')
        # Ship the shared vectors inside each animation archive. No duplicate
        # source/imported atlas remains in this deployment-only project.
        for package in sorted(target.glob('*/animation.zip')):
            with zipfile.ZipFile(package) as archive:
                data = json.loads(archive.read('animation.json'))
            members = {}
            for page in data['atlas_pages']:
                svg = self.project / page[0].removeprefix('res://')
                members[svg.name] = svg.read_bytes()
                page[0] = 'zip://' + svg.name
                svg.unlink()
                svg.with_name(svg.name + '.import').unlink(missing_ok=True)
            with zipfile.ZipFile(package, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
                info = zipfile.ZipInfo('animation.json', date_time=(1980, 1, 1, 0, 0, 0))
                archive.writestr(info, json.dumps(data, separators=(',', ':')), compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
                for name, payload in members.items():
                    info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
                    archive.writestr(info, payload, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        self.measure('03-embedded-lossless', embedded=True)
        if self.tests_dir is not None:
            pack = str(self.output / '03-embedded-lossless.pck')
            for name in ('test_symbol_character_runtime.gd', 'test_monster_packed_data.gd'):
                self.run('04-' + Path(name).stem, '--main-pack', pack, '--script', str(self.tests_dir / name))
        return self.steps


def run(source, output, *, godot='godot', baseline_runtime=None, try_bc7=False, tests_dir=None):
    """Measure and verify a monster deployment, returning its per-stage rows."""
    return Deployment(source, output, godot=godot, baseline_runtime=baseline_runtime,
                      try_bc7=try_bc7, tests_dir=tests_dir).build()
