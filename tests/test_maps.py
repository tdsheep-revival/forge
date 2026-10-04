import json
import struct
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

import support
from framewright.animation.flatten import SWF_BLEND_MODES
from framewright.core.errors import ConversionError
from framewright.core.geometry import Matrix, Rect
from framewright.core.models import (
    Color,
    FillStyle,
    Placement,
    Segment,
    ShapeDefinition,
    SpriteDefinition,
    VisualFilter,
)
from framewright.maps.compiler import compile_map, write_map
from framewright.rendering.effects import filters_svg
from framewright.rendering.svg import clip_geometry_svg
from framewright.swf.display_list import DisplayListParser
from framewright.swf.document import SwfDocument


def rectangle(character_id=1):
    points = [(-200,-100),(200,-100),(200,100),(-200,100)]
    return ShapeDefinition(character_id, Rect(-10,-5,10,5), [None,FillStyle('solid',Color(200,100,50))], [None], {1:[Segment(points[i],points[(i+1)%4]) for i in range(4)]}, {})


class MapParserTests(unittest.TestCase):
    def test_names_move_replace_and_fresh_placement(self):
        for version in (2,3):
            with self.subTest(version=version):
                counter=iter(range(1,100))
                parser=DisplayListParser(lambda counter=counter: next(counter))
                put=getattr(parser,f'place_object_{version}')
                display={}
                def payload(flags,tail,version=version):
                    return bytes([flags])+(b'\x00' if version==3 else b'')+struct.pack('<H',7)+tail
                put(payload(0x22,struct.pack('<H',1)+b'bg\x00'),display)
                original=display[7]
                self.assertEqual(original.name,'bg')
                put(payload(1,b''),display)
                self.assertEqual(display[7].name,'bg')
                self.assertEqual(display[7].instance_id,original.instance_id)
                put(payload(3,struct.pack('<H',2)),display)
                self.assertEqual(display[7].name,'bg')
                self.assertNotEqual(display[7].instance_id,original.instance_id)
                put(payload(0x21,b'u0\x00'),display)
                self.assertEqual(display[7].name,'u0')
                put(payload(2,struct.pack('<H',1)),display)
                self.assertIsNone(display[7].name)


class MapCompilerTests(unittest.TestCase):
    def test_regeneration_preserves_existing_content_addressed_effect_raster(self):
        from unittest.mock import patch
        placement = self.doc.sprites[4].frames[0][1]
        self.doc.sprites[4].frames[0][1] = replace(placement, filters=(VisualFilter('blur',2,2),))
        manifest = compile_map(self.doc)
        output = Path(self.temp.name)/'project/maps/test'
        (output/'symbols').mkdir(parents=True)
        previous = {'assets':{key:{'format':a['format']} for key,a in manifest['assets'].items()}}
        (output/'map.json').write_text(json.dumps(previous))
        existing = []
        for key,asset in manifest['assets'].items():
            if asset['format']=='png':
                path = output/'symbols'/(key+'.png')
                path.write_bytes(b'existing backend pixels')
                existing.append(path)
        self.assertTrue(existing)
        with patch('framewright.maps.compiler.shutil.which', side_effect=AssertionError('Unchanged effects must not need a rasterizer')):
            write_map(manifest,output,'res://framewright/maps/test')
        self.assertTrue(all(p.read_bytes()==b'existing backend pixels' for p in existing))

    def test_color_only_filter_retains_shared_svg_and_animation(self):
        matrix = [1,0,0,0,32, 0,1,0,0,-16, 0,0,1,0,0, 0,0,0,.5,0]
        clip = self.doc.sprites[4]
        clip.frames[0][2] = replace(clip.frames[0][2], filters=(VisualFilter('color_matrix',0,0,color_matrix=tuple(matrix)),))
        m = compile_map(self.doc)
        self.assertTrue(all(a['format'] == 'svg' for a in m['assets'].values()))
        self.assertEqual(len(m['assets']), 1)
        group = next(n for n in m['nodes'] if n.get('color_filter'))
        self.assertEqual(group['color_filter'], matrix)
        self.assertTrue(any(n.get('timeline', {}).get('sequence') == [0,1] for n in m['nodes']))
        from framewright.maps.compiler import scene_text
        scene = scene_text(m, 'res://maps/test')
        self.assertIn('metadata/color_filter', scene)
        self.assertIn('clear_margin = 0.0', scene)

    def test_filter_chain_keeps_clamping_boundaries_and_post_color(self):
        a = [1,0,0,0,300, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,0]
        b = [1,0,0,0,-100, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,0]
        placement = self.doc.sprites[4].frames[0][1]
        self.doc.sprites[4].frames[0][1] = replace(placement,
            color_transform=(.5,1,1,1,0,0,0,0),
            filters=tuple(VisualFilter('color_matrix',0,0,color_matrix=tuple(x)) for x in (a,b)))
        m = compile_map(self.doc)
        groups = [n for n in m['nodes'] if n.get('color_filter')]
        self.assertEqual(groups[0]['color_filter'], b)
        self.assertEqual(groups[1]['parent'], groups[0]['id'])
        self.assertEqual(groups[1]['color_filter'], a)
        self.assertEqual(groups[0]['filter_color'][0], .5)
        leaves = [n for n in m['nodes'] if n.get('asset') and n['source_path']=='root/1']
        self.assertEqual(leaves[0]['color'], None)

    def test_positive_alpha_offset_keeps_expanded_baked_filter(self):
        matrix = [1,0,0,0,0, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,32]
        placement = self.doc.sprites[4].frames[0][1]
        self.doc.sprites[4].frames[0][1] = replace(placement,filters=(VisualFilter('color_matrix',0,0,color_matrix=tuple(matrix)),))
        m = compile_map(self.doc)
        self.assertTrue(any(a['format']=='png' for a in m['assets'].values()))
        self.assertFalse(any(n.get('color_filter') for n in m['nodes']))

    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.source=Path(self.temp.name)/'test.swf'
        self.source.write_bytes(b'fixture identity')
        self.doc=SwfDocument(self.source)
        self.doc.frame_rate=24
        self.doc.shapes={1:rectangle(),2:rectangle(2)}
        self.doc.sprites={3:SpriteDefinition(3,[{1:Placement(1)},{1:Placement(2)}],{}),4:SpriteDefinition(4,[{
            1:Placement(1,Matrix(tx=-100,ty=20),name='bg'),
            2:Placement(3,Matrix(a=-1,tx=40,ty=50),name='u0'),
            3:Placement(2,Matrix(tx=200,ty=50),name='fg'),
        }],{})}
        self.doc.exports={'map':4}

    def test_layers_bounds_mirror_dedup_and_frames(self):
        m=compile_map(self.doc)
        self.assertEqual(len(m['assets']),1)
        self.assertEqual(m['bounds'],[-110,15,320,40])
        anchor=next(n for n in m['nodes'] if n.get('entity_anchor')=='u0')
        self.assertEqual(anchor['matrix'][4:],[40,50])
        subtree=next(n for n in m['nodes'] if n['parent']==anchor['id'])
        self.assertEqual(subtree['matrix'],[-1,0,0,1,0,0])
        self.assertEqual(subtree['timeline']['sequence'],[0,1])
        variants=[n for n in m['nodes'] if n['parent']==subtree['id']]
        self.assertEqual([n['visible'] for n in variants],[True,False])
        self.assertTrue(any(n['parent']=='fg' and 'asset' in n for n in m['nodes']))

    def test_explicit_anchor_preserves_visual_transform(self):
        m=compile_map(self.doc,config={'placements':{'root/2':{'layer':'world','anchor':[25,70],'entity':'rock'}}})
        anchor=next(n for n in m['nodes'] if n.get('entity_anchor')=='rock')
        child=next(n for n in m['nodes'] if n['parent']==anchor['id'])
        self.assertEqual(Matrix(*anchor['matrix']).multiply(Matrix(*child['matrix'])),Matrix(a=-1,tx=40,ty=50))

    def test_composed_authored_colors_stay_out_of_svg(self):
        f=self.doc.sprites[4].frames[0]
        f[2]=replace(f[2],color_transform=(.5,1,1,.5,20,0,0,0))
        self.doc.sprites[3].frames[0][1]=Placement(1,color_transform=(.5,1,1,1,10,0,0,0))
        m=compile_map(self.doc)
        leaf=next(n for n in m['nodes'] if n.get('source_path')=='root/2/f0/1')
        self.assertEqual(leaf['color'][0],.25)
        self.assertAlmostEqual(leaf['color'][4],25/255,places=5)
        self.assertNotIn('feColorMatrix',next(iter(m['assets'].values()))['svg'])

    def test_repeatable_output_and_viewbox_compensation(self):
        m=compile_map(self.doc)
        self.assertEqual(m['clip_rect'],m['bounds'])
        root=Path(self.temp.name)
        output=root/'map'
        write_map(m,output,'res://framewright/maps/test')
        before=(output/'map.tscn').read_bytes()
        write_map(compile_map(self.doc),output,'res://framewright/maps/test')
        self.assertEqual(before,(output/'map.tscn').read_bytes())
        self.assertIn('position = Vector2(-10, -5)',before.decode())
        self.assertIn('scale = Vector2(0.5, 0.5)',before.decode())
        self.assertNotIn('"svg":',(output/'map.json').read_text())

    def test_nested_instance_clock_survives_parent_transform_changes(self):
        child=Placement(3,instance_id=12)
        self.doc.sprites[5]=SpriteDefinition(5,[{1:child},{1:replace(child,matrix=Matrix(tx=3))}],{})
        self.doc.sprites[4].frames[0][2]=Placement(5,name='u0',instance_id=99)
        m=compile_map(self.doc)
        nested=[n for n in m['nodes'] if 'timeline' in n and n['source_path'].endswith('/1')]
        self.assertEqual(len(nested),2)
        self.assertEqual(nested[0]['timeline']['instance_key'],nested[1]['timeline']['instance_key'])

    def test_writer_only_removes_previously_owned_symbols(self):
        m=compile_map(self.doc)
        root=Path(self.temp.name)
        output=root/'map'
        write_map(m,output,'res://framewright/maps/test')
        old_key=next(iter(m['assets']))
        (output/'symbols'/'personal.svg').write_text('keep')
        (output/'symbols'/'personal.png').write_bytes(b'keep')
        (output/'symbols'/'stale_png.png').write_bytes(b'generated')
        previous=json.loads((output/'map.json').read_text())
        previous['assets']['stale_png']={'format':'png'}
        (output/'map.json').write_text(json.dumps(previous))
        self.doc.shapes[1].fills[1]=FillStyle('solid',Color(0,0,0))
        self.doc.shapes[2].fills[1]=FillStyle('solid',Color(0,0,0))
        write_map(compile_map(self.doc),output,'res://framewright/maps/test')
        self.assertFalse((output/'symbols'/f'{old_key}.svg').exists())
        self.assertFalse((output/'symbols'/'stale_png.png').exists())
        self.assertTrue((output/'symbols'/'personal.svg').exists())
        self.assertTrue((output/'symbols'/'personal.png').exists())

    def test_reject_invalid_config_and_convert_clip_depth_masks(self):
        for scale in (0,-1,float('nan'),10):
            with self.assertRaises(ConversionError):compile_map(self.doc,config={'raster_scale':scale})
        with self.assertRaisesRegex(ConversionError,'not found'):
            compile_map(self.doc,config={'placements':{'root/100':{'layer':'fg'}}})
        self.doc.sprites[4].frames[0][1]=Placement(1,clip_depth=2)
        masked=compile_map(self.doc)
        self.assertTrue(any(asset.get('format')=='png' for asset in masked['assets'].values()))
        self.doc.sprites[4].frames[0][1]=Placement(1,clip_depth=1)
        with self.assertRaisesRegex(ConversionError,'invalid clip depth'):compile_map(self.doc)

    def test_blend_backdrop_and_visual_filter_svg(self):
        self.doc.sprites[4].frames[0][3]=replace(self.doc.sprites[4].frames[0][3],blend_mode=6)
        blended=compile_map(self.doc)
        blend_assets=[asset for asset in blended['assets'].values() if asset.get('effect_kind')=='blend']
        self.assertTrue(blend_assets)
        self.assertTrue(any('mix-blend-mode:darken' in asset['svg'] for asset in blend_assets))
        glow=VisualFilter('glow',8,6,Color(40,180,255,200),strength=1.25,passes=2)
        shadow=VisualFilter('drop_shadow',4,4,Color(0,0,0,160),angle=45,distance=5)
        matrix=VisualFilter('color_matrix',0,0,color_matrix=tuple([1,0,0,0,0]*3+[0,0,0,1,0]))
        svg=filters_svg('<path d="M0 0h10v10H0z"/>',(glow,shadow,matrix),'effects')
        self.assertIn('feGaussianBlur',svg)
        self.assertIn('feOffset',svg)
        self.assertIn('feColorMatrix',svg)

    def test_flash_blend_ids_and_color_matrix_offsets(self):
        self.assertEqual(SWF_BLEND_MODES[3], 'multiply')
        self.assertEqual(SWF_BLEND_MODES[6], 'darken')
        self.assertEqual(SWF_BLEND_MODES[7], 'difference')
        self.assertEqual(SWF_BLEND_MODES[13], 'overlay')
        matrix = [1,0,0,0,127.5, 0,1,0,0,0, 0,0,1,0,0, 0,0,0,1,-127.5]
        svg = filters_svg('<path/>', (VisualFilter('color_matrix',0,0,color_matrix=tuple(matrix)),), 'offset')
        self.assertIn('values="1 0 0 0 0.5 0 1 0 0 0 0 0 1 0 0 0 0 0 1 -0.5"', svg)

    def test_clip_geometry_keeps_nested_transforms_and_ignores_paint_alpha(self):
        import xml.etree.ElementTree as ET
        geometry = clip_geometry_svg('<g transform="translate(7 9)"><g transform="matrix(-1 0 0 1 2 0)"><path d="M0 0h10v10z" fill="#312500" fill-opacity="0.1" fill-rule="evenodd"/></g></g>')
        path = ET.fromstring(geometry)
        self.assertEqual(path.tag, 'path')
        self.assertEqual(path.get('transform'), 'translate(7 9) matrix(-1 0 0 1 2 0)')
        self.assertIsNone(path.get('fill-opacity'))
        self.assertEqual(path.get('clip-rule'), 'evenodd')

    def test_mask_states_deduplicate_at_source_rate(self):
        self.doc.sprites[3]=SpriteDefinition(3,[{1:Placement(1)},{1:Placement(1)},{1:Placement(2)},{1:Placement(1)}],{})
        self.doc.sprites[4].frames[0][1]=Placement(1,clip_depth=2)
        result=compile_map(self.doc)
        sequence=result['definitions']['4']['sample_sequence']
        self.assertEqual(sequence,[0,0,1,0])
        self.assertEqual(result['definitions']['4']['sample_fps'],24)

    def named_source(self, variable):
        """Resolve the locally populated resource named by the operator, if any."""
        resource = support.requested_resource(variable)
        if not resource:
            self.skipTest(f'set {variable} to a populated resource ID')
        path = support.source_path(resource)
        if not path.is_file():
            self.skipTest(f'local source {path.name} is not populated')
        return resource, path

    def test_named_map_compiles_with_a_positive_clip_rect(self):
        resource, path = self.named_source(support.MAP_CONTRACT_ASSET)
        m = compile_map(SwfDocument.load(path), resource)
        self.assertEqual(m['source']['export'], resource)
        self.assertGreaterEqual(len(m['assets']), 1)
        clip = m['clip_rect']
        self.assertGreater(clip[2], 0)
        self.assertGreater(clip[3], 0)
        origin = m['clip_rect_source']
        self.assertTrue(origin.startswith(resource) or origin == 'artwork_bounds_fallback')

    def test_named_text_map_keeps_vector_glyph_assets(self):
        resource, path = self.named_source(support.TEXT_MAP_ASSET)
        document = SwfDocument.load(path)
        self.assertTrue(document.fonts)
        self.assertTrue(document.texts)
        self.assertTrue(all(font.glyphs for font in document.fonts.values()))
        m = compile_map(document, resource)
        text_definitions = [
            definition for definition in m['definitions'].values() if definition['kind'] == 'text'
        ]
        self.assertTrue(text_definitions)
        self.assertTrue(all(definition.get('text') for definition in text_definitions))
        self.assertTrue(all(definition.get('layout') for definition in text_definitions))
        self.assertTrue(any('<path' in asset['svg'] for asset in m['assets'].values()))
        self.assertEqual(
            m['diagnostics']['embedded_text_count'], len(text_definitions)
        )
        self.assertEqual(m['diagnostics']['embedded_font_count'], len(document.fonts))


if __name__=='__main__':unittest.main()
