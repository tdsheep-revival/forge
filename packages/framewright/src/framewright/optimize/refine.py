"""Refine an optimized map build with measured quality and rendering gates.

The passes add shared shader materials, sparse tiles and repeated regions,
symbol atlases, and lossless source formats. Requires Pillow, NumPy, Godot 4.7,
and `resvg`. The input is the workspace produced by `optimize.maps`; input and
output directories are explicit.
"""
import copy
import json
import re
import shutil
from pathlib import Path

from ..exporters.runtime_package import runtime_files, tool_files
from .map_refinement import (
    ImageErrorReference,
    acceptable,
    coverage_plane,
    image_error,
    scaled_candidate,
    shelf_pages,
)
from .maps import Optimizer, compact, digest


class Refiner(Optimizer):
    """Refines the workspace an `Optimizer` run produced."""

    def __init__(self,source,output,*,input_dir=None,tile_limit=16,resume=False,
                 checkpoints=True,**options):
        super().__init__(source,output,**options)
        self.input=Path(input_dir).resolve() if input_dir else self.project
        self.region_files=[];self._ambient_paths=None
        if not 1<=tile_limit<=64:
            raise ValueError('tile_limit must be between 1 and 64')
        self.tile_limit=tile_limit
        self.resume=resume
        self.checkpoints=checkpoints

    def fix_steps(self,text):
        # Godot requires all external resources before subresources. A map can
        # acquire tiles from several source symbols, inserted independently.
        pattern=r'^\[ext_resource [^\n]+\]\n'
        declarations=re.findall(pattern,text,re.MULTILINE)
        text=re.sub(pattern,'',text,flags=re.MULTILINE)
        text=text.replace('\n','\n'+''.join(declarations),1)
        return super().fix_steps(text)

    def prepare(self):
        original=self.input/'project'
        if not original.exists():raise ValueError('Run the map size pass chain before refinement')
        if self.project==original or self.project in original.parents:raise ValueError('Refinement output must be separate from its input')
        if self.project.exists():
            if not (self.project/'.map-optimizer-owned').exists():raise ValueError('Existing output is not owned by the map build tools')
            shutil.rmtree(self.project)
        shutil.copytree(original,self.project)
        for relative,payload in tool_files().items():
            target=self.project/relative;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(payload)
        self.records=json.loads((self.input/'assets.json').read_text())
        # Exact sharing can merge symbols used by different map layers. Derive
        # eligibility from every live scene reference, not the canonical owner.
        for record in self.records.values():record['layers']=set();record['filtered']=False
        for scene in self.scene_paths():
            text=scene.read_text()
            assets={identifier:path for path,identifier in re.findall(r'\[ext_resource type="Texture2D" path="([^"]+)" id="([^"]+)"\]',text)}
            filtered_roots=[]
            for block in re.split(r'(?=\[node )',text):
                header=re.search(r'^\[node name="([^"]+)"[^\n]* parent="([^"]+)"',block)
                if header and 'metadata/color_filter =' in block:
                    filtered_roots.append(header[2]+'/'+header[1])
            for block in re.split(r'(?=\[node )',text):
                reference=re.search(r'texture = ExtResource\("([^"]+)"\)',block)
                layer=re.search(r'parent="ColorComposite/(bg|mg|world|fg)(?:/|")',block)
                if reference and layer:
                    path=assets.get(reference[1])
                    if path in self.records:self.records[path]['layers'].add(layer[1])
                    parent=re.search(r'^\[node [^\n]* parent="([^"]+)"',block)
                    if path in self.records and parent and any(parent[1]==root or parent[1].startswith(root+'/') for root in filtered_roots):
                        self.records[path]['filtered']=True
        self.import_assets('00-optimized-baseline');self.dump_images('00-pixels');self.measure('00-optimized-baseline',0)

    def dump_images(self,stage,paths=None):
        self._dump_images(stage,paths,coverage=True,metrics=True)

    def measure(self,name,changed):
        super().measure(name,changed)
        row=self.steps[-1];row['estimated_image_bytes']=sum(r['gpu_bytes'] for r in self.records.values())
        row['asset_source_bytes']+=sum(self.disk_path(p).stat().st_size for p in self.region_files)
        (self.output/'report.json').write_text(json.dumps({'steps':self.steps,'changes':self.changes},indent=2))
        self.checkpoint()

    def edit_asset(self,old,new,ratio=(1,1),offset=(0,0),coverage=None):
        # Atlas regions reference their backing page through .tres resources.
        # Update those references when a lossless page changes file format.
        if old!=new:
            for resource in self.maps_dir.rglob('*.tres'):
                text=resource.read_text();updated=text.replace('path="'+old+'"','path="'+new+'"')
                if updated!=text:resource.write_text(updated)
        super().edit_asset(old,new,ratio,offset,coverage)

    def checkpoint(self):
        if not self.checkpoints:return
        with self.timing('checkpoint','checkpoint'):
            self._write_checkpoint()

    def _write_checkpoint(self):
        backup=self.output/'checkpoint-project'
        if backup.exists():
            if not (backup/'.map-optimizer-owned').exists():raise ValueError('Checkpoint directory is not owned by this tool')
            shutil.rmtree(backup)
        shutil.copytree(self.project,backup,ignore=shutil.ignore_patterns('.godot'))
        records={p:{k:sorted(v) if isinstance(v,set) else str(v) if isinstance(v,Path) else v for k,v in r.items()} for p,r in self.records.items()}
        (self.output/'checkpoint.json').write_text(json.dumps({'records':records,'steps':self.steps,'changes':self.changes,'region_files':self.region_files}))

    def has_ambient(self,path):
        if self._ambient_paths is None:
            self._ambient_paths=set()
            for scene in self.scene_paths():
                text=scene.read_text()
                assets={identifier:resource for resource,identifier in re.findall(r'\[ext_resource type="Texture2D" path="([^"]+)" id="([^"]+)"\]',text)}
                for block in re.split(r'(?=\[node )',text):
                    if 'metadata/ambient =' not in block:continue
                    reference=re.search(r'texture = ExtResource\("([^"]+)"\)',block)
                    if reference and reference[1] in assets:self._ambient_paths.add(assets[reference[1]])
        # Newly generated rasters and tiles derive exclusively from static
        # sources without ambient UV effects, so they cannot enter this set.
        return path in self._ambient_paths

    def materials(self):
        # Refresh the namespaced runtime layer so the refined workspace matches
        # the delivered one. The playground preview script is not needed here.
        for relative,payload in runtime_files().items():
            target=self.namespace_dir/relative;target.parent.mkdir(parents=True,exist_ok=True)
            if not target.exists() or target.read_bytes()!=payload:target.write_bytes(payload)
        self.import_assets('01-materials');self.measure('01-materials',0)

    def resolution(self):
        from PIL import Image
        count=0;trials=0
        for path,record in list(self.records.items()):
            if record.get('coverage') or record.get('animated') or not record['layers'].issubset({'bg','mg'}) or self.has_ambient(path):continue
            with Image.open(record['pixels']) as source:image=source.convert('RGBA')
            if image.width*image.height<65536:continue
            selected=None
            reference=ImageErrorReference(image)
            patch_references={};patch_bytes=0
            # Evaluate reconstructed coverage at full source resolution and at
            # the maximum authored placement/zoom. PNG candidates preserve the
            # exact current optimized raster as their reference, including crops.
            zoom=record['scale']*self.max_zoom/(record['raster_scale']*record.get('density_factor',1))
            for factor in (.125,.25,.375,.5,.75):
                candidate=scaled_candidate(image,factor);trials+=1
                restored=candidate.resize(image.size,Image.Resampling.BILINEAR);error=reference.compare(restored)
                if not acceptable(error):continue
                if zoom>1:
                    # Sample many deterministic 64px patches to bound memory
                    # while checking magnified edges throughout the image.
                    passed=True
                    for y in range(0,image.height,max(64,image.height//6)):
                        for x in range(0,image.width,max(64,image.width//6)):
                            box=(x,y,min(x+64,image.width),min(y+64,image.height));size=(max(1,round((box[2]-x)*zoom)),max(1,round((box[3]-y)*zoom)))
                            patch=patch_references.get(box)
                            if patch is None:
                                patch=ImageErrorReference(image.crop(box).resize(size,Image.Resampling.BILINEAR))
                                # Bound retained zoom data per asset; construct
                                # only patches reached by the unchanged gates.
                                if patch_bytes+patch.nbytes<=16*1024*1024:
                                    patch_references[box]=patch;patch_bytes+=patch.nbytes
                            e=patch.compare(restored.crop(box).resize(size,Image.Resampling.BILINEAR))
                            if not acceptable(e):passed=False;break
                        if not passed:break
                    if not passed:continue
                selected=(candidate,error);break
            if selected is None:continue
            candidate,error=selected;p=self.disk_path(path).with_name(digest(candidate.tobytes()+str(candidate.size).encode())+'.png');candidate.save(p,optimize=True)
            ratio=(image.width/candidate.width,image.height/candidate.height)
            new='res://'+p.relative_to(self.project).as_posix();self.edit_asset(path,new,ratio=ratio)
            self.records[new].update(format='png',resolution_error=error);count+=1
        self.changes.append({'render_error_resolution':count,'candidate_trials':trials,'gradient_assets_allowed':True,'max_zoom':self.max_zoom})
        self.import_assets('02-error-resolution');self.dump_images('02-pixels');self.measure('02-error-resolution',count)

    def replace_tiles(self,path,parts):
        for scene in self.scene_paths():
            text=scene.read_text();ids=re.findall(r'\[ext_resource type="Texture2D" path="'+re.escape(path)+r'" id="([^\"]+)"\]',text)
            if not ids:continue
            for identifier in ids:
                text=re.sub(r'^\[ext_resource type="Texture2D" path="'+re.escape(path)+r'" id="'+re.escape(identifier)+r'"\]\n','',text,flags=re.MULTILINE)
                ext='';sub=''
                for i,part in enumerate(parts):
                    if 'path' not in part:continue
                    ext+=f'[ext_resource type="Texture2D" path="{part["path"]}" id="{identifier}_tile{i}"]\n'
                    region=', '.join(map(str,part['region']))
                    sub+=f'[sub_resource type="AtlasTexture" id="{identifier}_region{i}"]\natlas = ExtResource("{identifier}_tile{i}")\nregion = Rect2({region})\n\n'
                text=text.replace('\n\n[node ','\n'+ext+'\n'+sub+'[node ',1)
                blocks=re.split(r'(?=\[node )',text)
                for index,block in enumerate(blocks):
                    if f'texture = ExtResource("{identifier}")' not in block:continue
                    header=re.search(r'^\[node name="([^\"]+)" type="Sprite2D" parent="([^\"]+)"\]',block)
                    if not header:continue
                    name,parent=header.groups();meta='\n'.join(line for line in block.splitlines() if line.startswith('metadata/'))
                    transforms='\n'.join(line for line in block.splitlines() if line.startswith(('position =','scale =','rotation =','transform =')))
                    children=[]
                    fills=[part for part in parts if 'color' in part]
                    if fills:
                        vertices=[];colors=[];polygons=[]
                        for part in fills:
                            x,y,w,h=part['cell'];start=len(vertices)//2
                            vertices.extend([x,y,x+w,y,x+w,y+h,x,y+h])
                            colors.extend(part['color']*4)
                            polygons.append('PackedInt32Array('+', '.join(str(start+j) for j in range(4))+')')
                        child=f'[node name="SolidTiles" type="Polygon2D" parent="{parent}/{name}"]\npolygon = PackedVector2Array('+', '.join(map(str,vertices))+')\nvertex_colors = PackedColorArray('+', '.join(map(str,colors))+')\npolygons = Array[PackedInt32Array](['+', '.join(polygons)+'])\n'
                        children.append(child+meta+'\n\n')
                    for i,part in enumerate(parts):
                        x,y,w,h=part['cell']
                        if 'color' in part:
                            continue
                        child=f'[node name="Tile{i}" type="Sprite2D" parent="{parent}/{name}"]\nposition = Vector2({x}, {y})\ntexture = SubResource("{identifier}_region{i}")\ncentered = false\n'
                        children.append(child+meta+'\n\n')
                    blocks[index]=f'[node name="{name}" type="Node2D" parent="{parent}"]\n'+transforms+'\n\n'+''.join(children)
                text=''.join(blocks)
            scene.write_text(self.fix_steps(text))
        self.disk_path(path).unlink();self.disk_path(path).with_name(self.disk_path(path).name+'.import').unlink(missing_ok=True);self.records.pop(path)

    def tiles(self):
        import numpy as np
        from PIL import Image
        count=shared=empty=solids=0;seen={}
        for path,record in list(self.records.items()):
            if record.get('filtered') or record.get('coverage') or record.get('animated') or not record['layers'].issubset({'bg','mg'}) or self.has_ambient(path):continue
            with Image.open(record['pixels']) as source:image=source.convert('RGBA')
            if image.width*image.height<262144:continue
            choices=[]
            for size in (256,512,1024):
                parts=[];area=0;local=set();blank=solid=duplicates=0
                for y in range(0,image.height,size):
                    for x in range(0,image.width,size):
                        w=min(size,image.width-x);h=min(size,image.height-y)
                        box=(max(0,x-2),max(0,y-2),min(image.width,x+w+2),min(image.height,y+h+2));tile=image.crop(box);a=np.asarray(tile)
                        if not tile.getchannel('A').getbbox():blank+=1;continue
                        cell=[x,y,w,h]
                        if np.all(a==a[0,0]):parts.append({'cell':cell,'color':(a[0,0].astype(float)/255).tolist()});solid+=1;continue
                        key=digest(tile.tobytes()+str(tile.size).encode())
                        if key in seen or key in local:duplicates+=1
                        else:area+=tile.width*tile.height
                        local.add(key);parts.append({'cell':cell,'image':tile,'key':key,'region':[x-box[0],y-box[1],w,h]})
                if len(parts)<=self.tile_limit and area<image.width*image.height*.75:choices.append((area,len(parts),parts,blank,solid,duplicates))
            if not choices:continue
            _,_,parts,blank,solid,duplicates=min(choices,key=lambda c:c[:2])
            for part in parts:
                if 'image' not in part:continue
                key=part['key'];tile=part.pop('image')
                if key in seen:resource=seen[key]
                else:
                    p=self.maps_dir/'tiles'/(key+'.png');p.parent.mkdir(parents=True,exist_ok=True);tile.save(p,optimize=True);resource='res://'+p.relative_to(self.project).as_posix();seen[key]=resource
                    child=copy.deepcopy(record);child.update(format='png',path=resource,svg_text=None,tile=True);self.records[resource]=child
                part['path']=resource
            self.replace_tiles(path,parts);count+=1;empty+=blank;solids+=solid;shared+=duplicates
        self.changes.append({'tiled_assets':count,'empty_tiles_removed':empty,'native_solid_tiles':solids,'duplicate_tiles_shared':shared,'max_parts_per_asset':self.tile_limit})
        self.import_assets('03-tiles');self.dump_images('03-pixels');self.measure('03-tiles',count)

    def gpu_compression(self):
        from PIL import Image
        candidates={}
        for path,record in self.records.items():
            if record.get('coverage') or record.get('animated') or not record['layers'].issubset({'bg','mg'}):continue
            with Image.open(record['pixels']) as image:
                if image.width*image.height<262144:continue
            p=self.disk_path(path);imp=p.with_name(p.name+'.import')
            if not imp.exists():continue
            text=imp.read_text();target=re.search(r'^path="res://([^\"]+)"',text,re.MULTILINE)
            if not target:continue
            candidates[path]={'import':text,'pixels':record['pixels'],'bytes':(self.project/target[1]).stat().st_size,'gpu_bytes':record['gpu_bytes']}
            imp.write_text(re.sub(r'compress/mode=\d+','compress/mode=2',text))
        if candidates:
            self.import_assets('04-gpu-trial');self.dump_images('04-trial-pixels',candidates)
        accepted=0;rejected={}
        for path,before in candidates.items():
            record=self.records[path]
            with Image.open(before['pixels']) as a,Image.open(record['pixels']) as b:
                error=image_error(a,b) if a.size==b.size else None
            imp=self.disk_path(path).with_name(self.disk_path(path).name+'.import');target=re.search(r'^path(?:\.[\w]+)?="res://([^\"]+)"',imp.read_text(),re.MULTILINE)
            size=(self.project/target[1]).stat().st_size
            if error is not None and acceptable(error,compression=True) and size<=before['bytes']*1.10 and record['gpu_bytes']<before['gpu_bytes']*.90:
                record.update(gpu_compressed=True,compression_error=error);accepted+=1
            else:
                imp.write_text(before['import']);rejected[path]=before
        if rejected:self.import_assets('04-gpu-final')
        for path,before in rejected.items():
            self.records[path].update(pixels=before['pixels'],gpu_bytes=before['gpu_bytes'])
            self._dirty_pixels.discard(path)
        self.dump_images('04-pixels')
        self.changes.append({'gpu_compression_trials':len(candidates),'gpu_compression_accepted':accepted,'renderer':'Compatibility/S3TC','disk_growth_limit':1.10})
        self.measure('04-gpu-compression',accepted)

    def atlas(self):
        import numpy as np
        from PIL import Image
        groups={};images={};users={}
        for scene in self.scene_paths():
            map_id=scene.parent.parent.name
            for resource in re.findall(r'\[ext_resource type="Texture2D" path="([^"]+)"',scene.read_text()):
                users.setdefault(resource,set()).add(map_id)
        for path,record in self.records.items():
            if record.get('gpu_compressed') or self.has_ambient(path):continue
            with Image.open(record['pixels']) as source:image=source.copy()
            if image.width>768 or image.height>768 or image.width*image.height>300000:continue
            if record.get('coverage'):image=coverage_plane(image);mode='L'
            elif image.mode=='RGB' or image.convert('RGBA').getchannel('A').getextrema()==(255,255):image=image.convert('RGB');mode='RGB'
            else:image=image.convert('RGBA');mode='RGBA'
            # Pack resources with identical map users together. Otherwise a
            # shared small prop can pull an unrelated map's large background
            # page into memory. Keep animation/props separate from terrain.
            maps=tuple(sorted(users.get(path,{record['map']})))
            role=('animated-' if record.get('animated') else '')+('background' if record['layers'].issubset({'bg','mg'}) else 'props')
            groups.setdefault((maps,mode,role),[]).append((path,image.width,image.height));images[path]=image
        count=pages_count=0;pad=2;coverage_jobs=[]
        for (maps,mode,role),items in groups.items():
            if len(items)<3:continue
            map_id=maps[0]+'-'+digest(compact([maps,role]).encode())[:6]
            pages=shelf_pages(items,limit=2048 if role=='background' else 1024)
            original_area=sum(w*h for _,w,h in items)
            if not pages or sum(w*h for w,h,_ in pages)>original_area*1.30:continue
            for number,(w,h,placements) in enumerate(pages):
                if len(placements)<3:continue
                page=Image.new(mode,(w,h));keys=[]
                for path,x,y in placements:
                    image=images[path];a=np.asarray(image)
                    edges=np.pad(a,((pad,pad),(pad,pad))+((0,0),)*(a.ndim-2),mode='edge')
                    page.paste(Image.fromarray(edges),(x-pad,y-pad));keys.append(path)
                folder=self.maps_dir/'atlases';folder.mkdir(parents=True,exist_ok=True);p=folder/(f'{map_id}-{mode}-{number}.png');page.save(p,optimize=True);resource='res://'+p.relative_to(self.project).as_posix()
                template=copy.deepcopy(self.records[keys[0]]);template.update(format='png',path=resource,atlas_page=True,coverage=False,pixels=p)
                template['layers']=set().union(*(self.records[path]['layers'] for path in keys))
                if mode=='L':
                    resource=resource.removesuffix('.png')+'.res';coverage_jobs.append({'input':str(p),'output':resource});template.update(coverage=True,coverage_bytes=w*h,format='res')
                for path,x,y in placements:
                    image=images[path];region=folder/(digest(path.encode())+'.tres');atlas_type='ImageTexture' if mode=='L' else 'Texture2D'
                    region.write_text(f'[gd_resource type="AtlasTexture" load_steps=2 format=3]\n[ext_resource type="{atlas_type}" path="{resource}" id="1"]\n[resource]\natlas = ExtResource("1")\nregion = Rect2({x}, {y}, {image.width}, {image.height})\n')
                    region_path='res://'+region.relative_to(self.project).as_posix();self.edit_asset(path,region_path);self.records.pop(region_path);self.region_files.append(region_path);count+=1
                self.records[resource]=template;pages_count+=1
        self.image_job('05-r8-pages',{'mode':'coverage','assets':coverage_jobs})
        for job in coverage_jobs:Path(job['input']).unlink()
        self.changes.append({'atlas_symbols':count,'atlas_pages':pages_count,'padding_pixels':pad,'grouping':'identical map users, animation/background/props, RGB/RGBA/R8 format','page_area_growth_limit':1.30,'ambient_assets_excluded':True})
        self.import_assets('05-atlas');self.dump_images('05-pixels');self.measure('05-atlas',count)

    def build(self):
        stages=[('00-optimized-baseline',self.prepare),('01-materials',self.materials),('02-error-resolution',self.resolution),('03-tiles',self.tiles),('04-gpu-compression',self.gpu_compression),('05-atlas',self.atlas),('06-source-formats',self.formats)]
        start=0
        if self.resume:
            checkpoint=json.loads((self.output/'checkpoint.json').read_text())
            if self.project.exists():
                if not (self.project/'.map-optimizer-owned').exists():raise ValueError('Output project is not owned by this tool')
                shutil.rmtree(self.project)
            shutil.copytree(self.output/'checkpoint-project',self.project)
            self.records=checkpoint['records'];self.steps=checkpoint['steps'];self.changes=checkpoint['changes'];self.region_files=checkpoint['region_files']
            for record in self.records.values():record['layers']=set(record['layers']);record['pixels']=Path(record['pixels'])
            self.import_assets('resume');start=next(i+1 for i,(name,_) in enumerate(stages) if name==self.steps[-1]['step'])
        for name,action in stages[start:]:
            with self.timing(name,'pass'):action()
        self.flush_imports('final')
        super().validate(self.output/'06-source-formats.pck')
        (self.output/'assets.json').write_text(json.dumps({path:{k:v for k,v in r.items() if k not in ('svg_text','layers','pixels')} for path,r in self.records.items()},indent=2))
        return self.steps

    def formats(self):
        from PIL import Image
        count=0
        for path,record in list(self.records.items()):
            if not path.endswith('.png'):continue
            p=self.disk_path(path);out=p.with_suffix('.webp')
            with Image.open(p) as image:image.save(out,lossless=True,method=6,exact=True)
            if out.stat().st_size>=p.stat().st_size*.90:out.unlink();continue
            new='res://'+out.relative_to(self.project).as_posix();self.edit_asset(path,new);self.records[new]['format']='webp';count+=1
        self.import_assets('06-source-formats');self.dump_images('06-pixels');self.measure('06-source-formats',count)


def run(source,output,*,input_dir=None,tile_limit=16,resume=False,**options):
    """Run the refinement pass chain and return its per-pass measurements."""
    return Refiner(source,output,input_dir=input_dir,tile_limit=tile_limit,resume=resume,
                   **options).build()
