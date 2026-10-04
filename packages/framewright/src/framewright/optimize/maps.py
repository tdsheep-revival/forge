"""Size-oriented map passes: prune, share, geometry, resolution, crop, coverage,
palette, format, and runtime-metadata reductions.

Every pass rewrites the workspace's generated scenes and resources and records
its measurements. Requires Pillow and NumPy, Godot 4.7, and `resvg` for
baked-effect re-rasterization. The generated map tree and its SWFs are read
only; everything is written under the explicit output directory.
"""
import copy
import hashlib
import json
import math
import re
import shutil
import struct
import subprocess
import xml.etree.ElementTree as ET
from contextlib import contextmanager
from pathlib import Path
from time import perf_counter

from ..exporters.godot import PROJECT_CONFIG
from ..exporters.namespace import ROOT_NAMESPACE
from ..exporters.runtime_package import runtime_files, tool_files
from ..maps.compiler import compile_map
from ..swf.document import SwfDocument
from .map_optimization import density, solid_color, svg_parts, usage

#: Marks a workspace this pass chain owns and may replace.
OWNERSHIP_MARKER='.map-optimizer-owned'
#: Export preset used when the caller asks for pack measurements.
EXPORT_PRESET='Map optimization'


def compact(value): return json.dumps(value,ensure_ascii=False,separators=(',',':'))
def digest(data): return hashlib.sha256(data).hexdigest()[:20]


class Optimizer:
    """Applies the size-oriented map passes to a workspace of generated maps.

    `source` is the intermediate map tree (``<id>/map.tscn``, ``map.json``,
    ``symbols/``) and `output` is a private directory this chain owns. Both are
    explicit; nothing is discovered from a checkout.
    """

    def __init__(self,source,output,*,godot='godot',assets_dir=None,max_zoom=3.0,
                 export_packs=False,validation_scripts=(),debug_snapshots=True):
        self.source=Path(source).resolve(); self.output=Path(output).resolve()
        self.project=self.output/'project'
        self.namespace_dir=self.project/ROOT_NAMESPACE.removeprefix('res://')
        self.maps_dir=self.namespace_dir/'maps'
        self.records={};self.steps=[];self.compiled={};self.changes=[]
        self.timings=[]
        self.debug_snapshots=debug_snapshots
        self._imported_assets=None;self._imported_project=None;self._dirty_pixels=set()
        self.assets_dir=Path(assets_dir).resolve() if assets_dir else None
        self.max_zoom=max_zoom;self.export_packs=export_packs
        self.validation_scripts=tuple(Path(path) for path in validation_scripts)
        if not math.isfinite(max_zoom) or max_zoom<1:
            raise ValueError('max_zoom must be finite and >= 1')
        if self.output==self.source or self.project==self.source or self.project in self.source.parents:
            raise ValueError('Output must be a separate directory, not the map source')
        self.entries=[{'id':path.parent.name} for path in sorted(self.source.glob('*/map.json'))]
        if not self.entries:
            raise ValueError(f'No generated maps under {self.source}')
        self.godot=shutil.which(godot)
        if not self.godot:
            raise ValueError('Godot command not found; install Godot 4.7 and put `godot` on PATH')
        self.resvg=shutil.which('resvg')
        self.output.mkdir(parents=True,exist_ok=True)

    @contextmanager
    def timing(self,stage,kind,**metrics):
        """Record wall-clock diagnostics separately from deterministic reports."""
        started=perf_counter();succeeded=False
        try:
            yield
            succeeded=True
        finally:
            self.timings.append({'stage':stage,'kind':kind,**metrics,
                                 'seconds':perf_counter()-started,'success':succeeded})
            (self.output/'timings.json').write_text(json.dumps({'operations':self.timings},indent=2))

    def run_godot(self,stage,*arguments):
        log=self.output/f'{stage}.log'
        operation='import' if '--import' in arguments else 'export' if '--export-pack' in arguments else 'script'
        with self.timing(stage,'godot',operation=operation),log.open('w') as stream:
            result=subprocess.run([self.godot,'--headless','--path',str(self.project),*arguments],stdout=stream,stderr=subprocess.STDOUT,check=False)
            text=log.read_text()
            if result.returncode or 'SCRIPT ERROR:' in text or '\nERROR:' in text:
                raise RuntimeError(f'Godot {stage} failed; see {log}')

    def asset_state(self):
        """Fingerprint live texture sources and their import settings locally."""
        state={}
        for path in self.records:
            source=self.disk_path(path)
            sidecar=source.with_name(source.name+'.import')
            state[path]=(hashlib.sha256(source.read_bytes()).digest(),
                         sidecar.read_bytes() if sidecar.exists() else None)
        return state

    def project_state(self):
        """Include scene, runtime, and alias edits in the final import barrier."""
        return {path.relative_to(self.project).as_posix():hashlib.sha256(path.read_bytes()).digest()
                for root in (self.namespace_dir,self.project/'tools')
                for path in sorted(root.rglob('*')) if path.is_file()}

    def import_assets(self,stage,*,force=False):
        state=self.asset_state()
        changed={path for path,value in state.items()
                 if self._imported_assets is None or self._imported_assets.get(path)!=value}
        self._dirty_pixels.intersection_update(self.records)
        self._dirty_pixels.update(changed)
        if not force and self._imported_assets is not None and not changed:return
        self.run_godot(stage+'-import','--editor','--import','--quit')
        self._imported_assets=self.asset_state()
        self._imported_project=self.project_state()

    def flush_imports(self,stage):
        if self._imported_project!=self.project_state():self.import_assets(stage,force=True)

    def image_job(self,stage,job):
        if not job['assets']:return
        path=self.output/f'{stage}-job.json';path.write_text(compact(job))
        with self.timing(stage,'images',operation=job.get('mode','dump'),assets=len(job['assets'])):
            self.run_godot(stage,'--script','res://tools/map_asset_images.gd','--',str(path))

    def dump_images(self,stage,paths=None):
        self._dump_images(stage,paths)

    def _dump_images(self,stage,paths=None,*,coverage=False,metrics=False):
        directory=self.output/'pixels'/stage;directory.mkdir(parents=True,exist_ok=True);jobs=[]
        eligible={path for path,record in self.records.items() if coverage or not record.get('coverage')}
        missing={path for path in eligible
                 if not self.records[path].get('pixels') or not Path(self.records[path]['pixels']).exists()
                 or (metrics and 'gpu_bytes' not in self.records[path])}
        selected=(self._dirty_pixels|missing if paths is None else set(paths))&eligible
        for path,record in self.records.items():
            if path not in selected:continue
            out=directory/(digest(path.encode())+'.png');record['pixels']=out
            jobs.append({'path':path,'output':str(out)})
        job={'assets':jobs}
        metrics_path=self.output/(stage+'-metrics.json')
        if metrics:job['metrics_output']=str(metrics_path)
        self.image_job(stage,job)
        if metrics and jobs:
            for path,data in json.loads(metrics_path.read_text()).items():self.records[path]['gpu_bytes']=data['bytes']
        self._dirty_pixels.difference_update(selected)
        if self.debug_snapshots:
            for path in eligible:
                record=self.records[path];out=directory/(digest(path.encode())+'.png')
                if Path(record['pixels'])!=out:shutil.copyfile(record['pixels'],out)
                record['pixels']=out

    def scene_paths(self):return sorted(self.maps_dir.glob('*/map.tscn'))
    def disk_path(self,path):return self.project/path.removeprefix('res://')

    def fix_steps(self,text):
        count=len(re.findall(r'^\[(?:ext|sub)_resource ',text,re.MULTILINE))+1
        return re.sub(r'load_steps=\d+',f'load_steps={count}',text,count=1)

    def edit_asset(self,old,new,ratio=(1,1),offset=(0,0),coverage=None):
        for scene in self.scene_paths():
            text=scene.read_text();ids=re.findall(r'\[ext_resource type="Texture2D" path="'+re.escape(old)+r'" id="([^\"]+)"\]',text)
            if not ids:continue
            text=text.replace('path="'+old+'"','path="'+new+'"');blocks=re.split(r'(?=\[node )',text)
            for i,b in enumerate(blocks):
                if not any(f'texture = ExtResource("{identifier}")' in b for identifier in ids):continue
                match=re.search(r'scale = Vector2\(([^,]+), ([^)]+)\)',b)
                sx,sy=map(float,match.groups()) if match else (1.,1.)
                b=re.sub(r'scale = Vector2\([^)]+\)',f'scale = Vector2({sx*ratio[0]:.9f}, {sy*ratio[1]:.9f})',b)
                if offset!=(0,0):
                    pos=re.search(r'position = Vector2\(([^,]+), ([^)]+)\)',b);x,y=map(float,pos.groups()) if pos else (0.,0.)
                    line=f'position = Vector2({x+offset[0]*sx:.9f}, {y+offset[1]*sy:.9f})'
                    b=re.sub(r'position = Vector2\([^)]+\)',line,b) if pos else b.rstrip()+'\n'+line+'\n\n'
                if coverage is not None:b=b.rstrip()+'\nmetadata/coverage_color = '+compact(coverage)+'\n\n'
                blocks[i]=b
            scene.write_text(self.fix_steps(''.join(blocks)))
        if old!=new:
            # The authoring manifest names the same assets as the scenes, so a
            # container change has to follow into it as well.
            for manifest in self.maps_dir.glob('*/map.json'):
                text=manifest.read_text();updated=text.replace('"'+old+'"','"'+new+'"')
                if updated!=text:manifest.write_text(updated)
            self.disk_path(old).unlink(missing_ok=True)
            self.disk_path(old).with_name(self.disk_path(old).name+'.import').unlink(missing_ok=True)
            self.records[new]=self.records.pop(old)
        self.records[new]['density_factor']=self.records[new].get('density_factor',1)*ratio[0]**-1

    def prepare(self):
        if self.project.exists():
            if not (self.project/OWNERSHIP_MARKER).exists():
                raise ValueError('Existing output project is not owned by this optimizer; choose a new output directory')
            shutil.rmtree(self.project)
        self.project.mkdir(parents=True)
        (self.project/OWNERSHIP_MARKER).write_text('Generated by framewright.optimize.maps\n')
        # The runtime layer is namespaced so the generated scenes resolve their
        # script and shader paths; the build tools sit at the project root.
        for relative,payload in runtime_files().items():
            target=self.namespace_dir/relative;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(payload)
        for relative,payload in tool_files().items():
            target=self.project/relative;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(payload)
        for entry in self.entries:
            destination=self.maps_dir/entry['id'];shutil.copytree(self.source/entry['id'],destination)
            manifest=json.loads((destination/'map.json').read_text());used=usage(manifest)
            for key,asset in manifest['assets'].items():
                record=copy.deepcopy(asset);record.update(map=entry['id'],key=key,used=key in used,scale=used.get(key,{}).get('scale',0),layers=used.get(key,{}).get('layers',set()),density_factor=1)
                record['svg_text']=(self.disk_path(asset['path']).read_text() if asset['format']=='svg' else None)
                record['animated']=used.get(key,{}).get('animated',False)
                record['filtered']=used.get(key,{}).get('filtered',False)
                self.records[asset['path']]=record
        (self.maps_dir/'catalog.json').write_text(compact({'version':1,'entries':self.entries}))
        (self.project/'project.godot').write_text(PROJECT_CONFIG.format(name='framewright-map-passes'))
        (self.project/'export_presets.cfg').write_text('[preset.0]\nname="Map optimization"\nplatform="Linux"\nrunnable=true\nexport_filter="all_resources"\ninclude_filter=""\nexclude_filter="tools/*,*.json"\nscript_export_mode=2\n[preset.0.options]\ntexture_format/s3tc_bptc=true\ntexture_format/etc2_astc=false\n')
        self.import_assets('00-baseline');self.dump_images('00-pixels');self.measure('00-baseline',0)

    def measure(self,name,changed):
        from PIL import Image
        raw=imported=memory=0
        for path,record in self.records.items():
            p=self.disk_path(path)
            if not p.exists():continue
            raw+=p.stat().st_size
            if record.get('coverage'):
                imported+=p.stat().st_size;memory+=record['coverage_bytes'];continue
            imp=p.with_name(p.name+'.import')
            if imp.exists():
                match=re.search(r'^path(?:\.[\w]+)?="res://([^\"]+)"',imp.read_text(),re.MULTILINE)
                if match and (self.project/match[1]).exists():imported+=(self.project/match[1]).stat().st_size
            pixels=record.get('pixels')
            if pixels and pixels.exists():
                with Image.open(pixels) as image:memory+=image.width*image.height*(3 if image.mode=='RGB' else 4)
        metadata=sum(p.stat().st_size for p in self.maps_dir.glob('*/map.json'))
        scenes=sum(p.stat().st_size for p in self.scene_paths())
        pack_bytes=0
        if self.export_packs:
            self.flush_imports(name)
            pack=self.output/(name+'.pck');self.run_godot(name+'-export','--export-pack',EXPORT_PRESET,str(pack));pack_bytes=pack.stat().st_size
        row={'step':name,'changed_assets':changed,'asset_source_bytes':raw,'authoring_json_bytes':metadata,'scene_source_bytes':scenes,'imported_texture_bytes':imported,'estimated_image_bytes':memory,'pck_bytes':pack_bytes}
        self.steps.append(row);(self.output/'report.json').write_text(json.dumps({'steps':self.steps,'changes':self.changes},indent=2))
        print(f"{name}: {changed} assets; assets {raw/1048576:.2f} MiB; textures {imported/1048576:.2f} MiB; pack {pack_bytes/1048576:.2f} MiB",flush=True)

    def prune(self):
        unused=[p for p,r in self.records.items() if not r['used']]
        for scene in self.scene_paths():
            text=scene.read_text()
            for p in unused:text=re.sub(r'^\[ext_resource type="Texture2D" path="'+re.escape(p)+r'"[^\n]+\n','',text,flags=re.MULTILINE)
            scene.write_text(self.fix_steps(text))
        for p in unused:
            file=self.disk_path(p);file.unlink();file.with_name(file.name+'.import').unlink(missing_ok=True);self.records.pop(p)
        self.measure('01-unused',len(unused))

    def share(self):
        seen={};count=0
        for path in list(self.records):
            key=digest(self.disk_path(path).read_bytes());record=self.records[path]
            if key in seen:
                canonical=seen[key];other=self.records[canonical];other['scale']=max(other['scale'],record['scale']);other['layers']|=record['layers']
                other['animated'] |= record['animated']
                other['filtered'] = other.get('filtered',False) or record.get('filtered',False)
                self.edit_asset(path,canonical);self.records[canonical]=other;count+=1
            else:seen[key]=path
        self.measure('02-shared',count)

    def vector_svg(self,record):
        if record.get('svg_text'):return record['svg_text']
        # Reconstruct effect SVG from source, never approximate filters with a PNG resize.
        name=record['map']
        if name not in self.compiled:
            if self.assets_dir is None:
                raise ValueError('Effect re-rasterization needs the SWF directory')
            self.compiled[name]=compile_map(SwfDocument.load(self.assets_dir/f'{name}.swf'),name)
        return self.compiled[name]['assets'][record['key']]['svg']

    def geometry(self):
        from PIL import Image
        count=split=polygons=rejected=filtered_rejected=0
        for path in list(self.records):
            record=self.records[path]
            if record['format']!='svg' or not record['layers'].issubset({'bg','mg'}):continue
            if record.get('filtered'):
                # Preserve the direct SVG shader path. Native geometry or
                # several detail leaves would introduce an offscreen target.
                filtered_rejected+=1;continue
            parts=svg_parts(record['svg_text'])
            if not parts:continue
            details=[part for part in parts if 'svg' in part]
            if details:
                # Splitting can duplicate full-size canvases. Accept only when
                # subsequent alpha crops reduce the total raster footprint.
                if not self.resvg:rejected+=1;continue
                with Image.open(record['pixels']) as original:original_area=original.width*original.height
                detail_area=0
                for part in details:
                    temp=self.output/'geometry-detail.svg';temp.write_text(part['svg'])
                    png=self.output/'geometry-detail.png'
                    subprocess.run([self.resvg,str(temp),str(png)],check=True)
                    with Image.open(png) as detail:
                        box=detail.convert('RGBA').getchannel('A').getbbox()
                        if box:detail_area+=(min(detail.width,box[2]+2)-max(0,box[0]-2))*(min(detail.height,box[3]+2)-max(0,box[1]-2))
                if detail_area>=original_area*.85:rejected+=1;continue
            oldscale=record['raster_scale'];rasters=[]
            for i,part in enumerate(parts):
                if 'svg' in part:
                    p=self.disk_path(path).with_name(digest(part['svg'].encode())+'.svg');p.write_text(part['svg']);resource='res://'+p.relative_to(self.project).as_posix();rasters.append(resource);part['path']=resource
                    child=copy.deepcopy(record);child['svg_text']=part['svg'];child['path']=resource;self.records[resource]=child
            for scene in self.scene_paths():
                text=scene.read_text();ids=re.findall(r'\[ext_resource type="Texture2D" path="'+re.escape(path)+r'" id="([^\"]+)"\]',text)
                if not ids:continue
                for identifier in ids:
                    text=re.sub(r'^\[ext_resource type="Texture2D" path="'+re.escape(path)+r'" id="'+re.escape(identifier)+r'"\]\n','',text,flags=re.MULTILINE)
                    declarations=''.join(f'[ext_resource type="Texture2D" path="{part["path"]}" id="{identifier}_detail{i}"]\n' for i,part in enumerate(parts) if 'svg'in part)
                    text=text.replace('\n\n[node ', '\n'+declarations+'\n[node ',1)
                    blocks=re.split(r'(?=\[node )',text)
                    for index,block in enumerate(blocks):
                        if f'texture = ExtResource("{identifier}")' not in block:continue
                        header=re.search(r'^\[node name="([^\"]+)" type="Sprite2D" parent="([^\"]+)"\]',block)
                        if not header:continue
                        name,parent=header.groups();metadata='\n'.join(line for line in block.splitlines() if line.startswith('metadata/'));position=re.search(r'^position = [^\n]+',block,re.MULTILINE)
                        root=f'[node name="{name}" type="Node2D" parent="{parent}"]\n'+(position[0]+'\n' if position else '')
                        children=[]
                        for i,part in enumerate(parts):
                            if 'points'in part:
                                coords=', '.join(f'{v:.6f}' for point in part['points'] for v in point);color=', '.join(map(str,part['color']))
                                child=f'[node name="Fill{i}" type="Polygon2D" parent="{parent}/{name}"]\npolygon = PackedVector2Array({coords})\ncolor = Color({color})\nantialiased = true\n'
                            else:child=f'[node name="Detail{i}" type="Sprite2D" parent="{parent}/{name}"]\ntexture = ExtResource("{identifier}_detail{i}")\ncentered = false\nscale = Vector2({1/oldscale}, {1/oldscale})\n'
                            children.append(child+metadata+'\n\n')
                        blocks[index]=root+'\n'+''.join(children)
                    text=''.join(blocks)
                scene.write_text(self.fix_steps(text))
            self.disk_path(path).unlink();self.disk_path(path).with_name(self.disk_path(path).name+'.import').unlink(missing_ok=True);self.records.pop(path)
            count+=1;split+=bool(rasters);polygons+=sum('points'in part for part in parts)
        self.changes.append({'geometry_assets':count,'split_assets':split,'native_polygons':polygons,'splits_rejected_without_memory_benefit':rejected,'filtered_assets_preserved':filtered_rejected})
        self.import_assets('03-geometry');self.dump_images('03-pixels');self.measure('03-geometry',count)

    def resolution(self):
        count=0
        for path,record in list(self.records.items()):
            if not record['layers'].issubset({'bg','mg'}):continue
            svg=self.vector_svg(record);factor=density(svg,record['scale'],self.max_zoom)
            if factor>=.999:continue
            if record['format']=='svg':
                p=self.disk_path(path);imp=p.with_name(p.name+'.import');text=imp.read_text();text=re.sub(r'svg/scale=[^\n]+',f'svg/scale={factor}',text);imp.write_text(text)
                target=re.search(r'^path="res://([^\"]+)"',text,re.MULTILINE)
                if target:
                    cache=self.project/target[1];cache.unlink(missing_ok=True);cache.with_suffix('.md5').unlink(missing_ok=True)
            else:
                if not self.resvg:raise ValueError('resvg is required to reduce baked effect resolution')
                root=ET.fromstring(svg)
                for dim in ('width','height'):root.set(dim,str(float(root.get(dim))*factor))
                temp=self.output/'raster.svg';temp.write_text(ET.tostring(root,encoding='unicode'))
                subprocess.run([self.resvg,str(temp),str(self.disk_path(path))],check=True)
            self.edit_asset(path,path,ratio=(1/factor,1/factor));count+=1
            self.changes.append({'path':path,'density_factor':factor,'classification':'broad_or_usage_scaled'})
        self.import_assets('04-resolution');self.dump_images('04-pixels');self.measure('04-resolution',count)

    def crop(self):
        from PIL import Image
        count=0
        for path,record in list(self.records.items()):
            with Image.open(record['pixels']) as source:image=source.convert('RGBA')
            box=image.getchannel('A').getbbox()
            if not box:continue
            x0,y0,x1,y1=box;box=(max(0,x0-2),max(0,y0-2),min(image.width,x1+2),min(image.height,y1+2))
            w,h=box[2]-box[0],box[3]-box[1]
            if w*h>=image.width*image.height*.95:continue
            cropped=image.crop(box);p=self.disk_path(path).with_name(digest(cropped.tobytes()+str(cropped.size).encode())+'.png');cropped.save(p,optimize=True)
            new='res://'+p.relative_to(self.project).as_posix();self.edit_asset(path,new,offset=box[:2]);self.records[new]['format']='png';self.records[new]['crop_box']=box;count+=1
        self.import_assets('05-crop');self.dump_images('05-pixels');self.measure('05-crop',count)

    def coverage(self):
        import numpy as np
        from PIL import Image
        count=0;jobs=[]
        for path,record in list(self.records.items()):
            if not record['layers'].issubset({'bg','mg'}):continue
            color=solid_color(self.vector_svg(record))
            if not color:continue
            with Image.open(record['pixels']) as source:image=source.convert('RGBA')
            # Confirm imported visible RGB is constant, allowing 1 rounding unit.
            data=np.asarray(image);visible=data[:,:,3]>0
            rgb=np.round(np.array(color[:3])*255)
            if not visible.any() or np.max(np.abs(data[:,:,:3][visible].astype(float)-rgb))>1:continue
            mask=self.output/'pixels'/('coverage-'+digest(path.encode())+'.png');image.getchannel('A').save(mask)
            p=self.disk_path(path).with_suffix('.res');new='res://'+p.relative_to(self.project).as_posix()
            jobs.append({'input':str(mask),'output':new});self.edit_asset(path,new,coverage=color)
            self.records[new].update(coverage=True,coverage_bytes=image.width*image.height);count+=1
        self.image_job('06-coverage',{'mode':'coverage','assets':jobs});self.measure('06-coverage',count)

    def palettes(self):
        import numpy as np
        from PIL import Image
        count=0;rejected=0
        for path,record in list(self.records.items()):
            if record.get('coverage') or record.get('animated') or not record['layers'].issubset({'bg','mg'}):continue
            svg=self.vector_svg(record)
            # Keep source gradients; independent quantization can cause banding.
            if 'Gradient' in svg:rejected+=1;continue
            with Image.open(record['pixels']) as source:image=source.convert('RGBA')
            if image.width*image.height<16384:continue
            src=np.asarray(image);visible=src[:,:,3]>0;opaque=src[:,:,3]>250
            if not opaque.any():continue
            # Train on visible interior; transparent padding must not waste colors.
            pixels=src[:,:,:3][opaque];stride=max(1,len(pixels)//262144);sample=pixels[::stride]
            training=Image.fromarray(sample.reshape((-1,1,3)));palette=training.quantize(colors=256,method=Image.Quantize.MEDIANCUT,dither=Image.Dither.NONE)
            quantized=image.convert('RGB').quantize(palette=palette,dither=Image.Dither.NONE).convert('RGBA');quantized.putalpha(image.getchannel('A'))
            candidate=np.asarray(quantized);error=np.abs(src[:,:,:3].astype(np.float32)-candidate[:,:,:3])*src[:,:,3,None]/255
            rmse=float(np.sqrt(np.mean(error[visible]**2)));p99=float(np.percentile(np.max(error,axis=2)[visible],99))
            if rmse>1.5 or p99>6:rejected+=1;continue
            p=self.disk_path(path).with_name(digest(quantized.tobytes()+str(quantized.size).encode())+'.png');quantized.save(p,optimize=True)
            # Source-size gate; final import-size changes are measured separately.
            if p.stat().st_size>=record['pixels'].stat().st_size*.95:p.unlink();rejected+=1;continue
            new='res://'+p.relative_to(self.project).as_posix();self.edit_asset(path,new);self.records[new]['format']='png';self.records[new]['palette_error']={'rmse':rmse,'p99':p99,'alpha_exact':True};count+=1
        self.changes.append({'palette_accepted':count,'palette_rejected':rejected,'colors':256,'alpha_exact':True})
        self.import_assets('07-palette');self.dump_images('07-pixels');self.measure('07-palette',count)

    def formats(self):
        from PIL import Image
        count=0
        for path,record in list(self.records.items()):
            if not path.endswith('.png'):continue
            p=self.disk_path(path)
            with Image.open(p) as image:
                out=p.with_suffix('.webp');image.save(out,lossless=True,method=6,exact=True)
            if out.stat().st_size>=p.stat().st_size*.9:out.unlink();continue
            new='res://'+out.relative_to(self.project).as_posix();self.edit_asset(path,new);self.records[new]['format']='webp';count+=1
        self.import_assets('08-format');self.measure('08-format',count)

    def runtime_metadata(self):
        for scene in self.scene_paths():
            manifest=json.loads(scene.with_suffix('.json').read_text());diagnostics=manifest['diagnostics'];text=scene.read_text()
            text=text.replace('artwork_bounds = ', 'conversion_diagnostics = '+compact(diagnostics)+'\nartwork_bounds = ',1);scene.write_text(text)
            # Authoring manifests keep all data, but use compact serialization.
            scene.with_suffix('.json').write_text(compact(manifest)+'\n')
        self.import_assets('09-runtime');self.measure('09-runtime-metadata',len(self.entries))
        (self.output/'assets.json').write_text(json.dumps({path:{k:v for k,v in record.items() if k not in ('svg_text','layers','pixels')} for path,record in self.records.items()},indent=2))

    def build(self):
        for action in (self.prepare,self.prune,self.share,self.geometry,self.resolution,self.crop,self.coverage,self.palettes,self.formats,self.runtime_metadata):
            with self.timing(action.__name__,'pass'):action()
        self.flush_imports('final')
        self.validate()
        return self.steps

    def validate(self,pack=None):
        if not self.export_packs:return
        pack=pack or self.output/'09-runtime-metadata.pck';data=pack.read_bytes()
        # Godot 4.7 PCK v4: inspect actual contents, not export-filter intent.
        if data[:4]!=b'GDPC' or struct.unpack_from('<I',data,4)[0]!=4:
            raise ValueError('Bundle inspection requires Godot PCK version 4')
        position=struct.unpack_from('<Q',data,32)[0];count=struct.unpack_from('<I',data,position)[0];position+=4;files=[]
        for _ in range(count):
            size=struct.unpack_from('<I',data,position)[0];position+=4
            name=data[position:position+size].rstrip(b'\0').decode();position+=size
            _,length=struct.unpack_from('<QQ',data,position);position+=36
            files.append({'path':name,'bytes':length})
        if any(file['path'].endswith('.json') for file in files):
            raise ValueError('Authoring JSON unexpectedly remains in the runtime pack')
        (self.output/'pack-files.json').write_text(json.dumps(files,indent=2))
        for script in self.validation_scripts:
            self.run_godot('10-'+script.stem,'--main-pack',str(pack),'--script',str(script))


def run(source,output,*,godot='godot',assets_dir=None,max_zoom=3.0,export_packs=False,
        validation_scripts=(),debug_snapshots=True):
    """Run the size pass chain over a generated map tree and return its measurements."""
    return Optimizer(source,output,godot=godot,assets_dir=assets_dir,max_zoom=max_zoom,
                     export_packs=export_packs,
                     validation_scripts=validation_scripts,debug_snapshots=debug_snapshots).build()
