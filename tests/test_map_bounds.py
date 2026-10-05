"""Synthetic clip-bound guides, including reused and filtered map contexts."""

import copy
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

from framewright.core.geometry import IDENTITY, Matrix, Rect
from framewright.core.models import (
    Color,
    FillStyle,
    Placement,
    Segment,
    ShapeDefinition,
    SpriteDefinition,
    VisualFilter,
)
from framewright.maps.bounds_guides import bounds_rectangle
from framewright.maps.compiler import compile_map
from framewright.swf.document import SwfDocument


def rectangle_segments(bounds, reverse=False):
    x0,y0,x1,y1 = bounds
    points = [(x0,y0),(x1,y0),(x1,y1),(x0,y1)]
    if reverse:
        points.reverse()
    return [Segment(points[i],points[(i+1)%4]) for i in range(4)]


def frame_shape():
    segments = rectangle_segments((-400,-400,2400,2400)) + rectangle_segments((0,0,2000,2000), True)
    return ShapeDefinition(1,Rect(-20,-20,120,120),[None,FillStyle('solid',Color(97,151,83))],[None],{1:segments},{})


class BoundsGuideTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        source = Path(temporary.name)/'fixture.swf'
        source.write_bytes(b'fixture identity')
        self.document = SwfDocument(source)
        self.document.frame_rate = 24
        self.document.exports = {'m1':4}
        self.document._map_clip_rects['m1'] = Rect(0,0,100,100)
        self.document.shapes[1] = frame_shape()
        self.document.shapes[2] = ShapeDefinition(2,Rect(10,10,20,20),[None,FillStyle('solid',Color(97,151,83))],[None],
                                                   {1:rectangle_segments((200,200,400,400))},{})
        self.document.sprites[3] = SpriteDefinition(3,[{1:Placement(1),2:Placement(2)}],{})
        self.document.sprites[4] = SpriteDefinition(4,[{1:Placement(3,name='bg')}],{})

    def test_nested_guide_is_excluded_without_mutation_or_losing_clip_bounds(self):
        original = copy.deepcopy(self.document.sprites)
        first = compile_map(self.document)
        self.assertEqual(first['diagnostics']['omitted_bounds_guide_count'],1)
        self.assertNotIn('1',first['definitions'])
        self.assertEqual(len(first['assets']),1)
        self.assertEqual(first['bounds'],[10,10,10,10])
        self.assertEqual(first['clip_rect'],[0,0,100,100])
        self.assertEqual(self.document.sprites,original)
        self.assertEqual(compile_map(self.document),first)

    def test_reused_symbol_is_preserved_in_non_guide_context_even_inside_filters(self):
        self.document.sprites[4].frames[0][2] = Placement(3,Matrix(a=.2,d=.2,tx=30,ty=30),name='fg',
                                                                       filters=(VisualFilter('blur',2,2),))
        manifest = compile_map(self.document)
        self.assertEqual(manifest['diagnostics']['omitted_bounds_guide_count'],1)
        self.assertTrue(any(a.get('effect_kind')=='group' or a.get('format')=='png' for a in manifest['assets'].values()))
        self.assertTrue(any(a['bounds'][2]>20 for a in manifest['assets'].values()))
        self.assertTrue(any(a['bounds']==[10,10,10,10] for a in manifest['assets'].values()))

    def test_filled_rectangles_remain_artwork(self):
        self.document.shapes[1] = replace(frame_shape(),fill_segments={1:rectangle_segments((-400,-400,2400,2400))})
        manifest = compile_map(self.document)
        self.assertEqual(manifest['diagnostics']['omitted_bounds_guide_count'],0)
        self.assertIn('1',manifest['definitions'])

    def test_guide_fill_is_removed_from_mixed_artwork_shape(self):
        original = frame_shape()
        self.document.shapes[1] = replace(original, fills=original.fills+[FillStyle('solid',Color(20,30,40))],
                                         fill_segments={**original.fill_segments,2:rectangle_segments((200,200,400,400))})
        manifest = compile_map(self.document)
        self.assertEqual(manifest['diagnostics']['omitted_bounds_guide_count'],1)
        self.assertTrue(all(a['bounds']==[10,10,10,10] for a in manifest['assets'].values()))
        self.assertEqual(len(self.document.shapes[1].fill_segments),2)
        self.document.sprites[4].frames[0][2] = Placement(3,Matrix(a=.2,d=.2,tx=30,ty=30),name='fg')
        reused = compile_map(self.document)
        self.assertIn('1',reused['definitions'])

    def test_clip_edge_offsets_have_a_bounded_tolerance(self):
        self.document._map_clip_rects['m1'] = Rect(0,0,1000,1000)
        self.document.shapes[1] = replace(frame_shape(),fill_segments={1:
            rectangle_segments((-400,-400,22400,22400)) + rectangle_segments((0,0,21000,21000),True)})
        for offset,expected in ((4,1),(6,0)):
            with self.subTest(offset=offset):
                self.document.sprites[3].frames[0][1] = Placement(1,Matrix(tx=offset))
                self.assertEqual(compile_map(self.document)['diagnostics']['omitted_bounds_guide_count'],expected)

    def test_filtered_guide_context_is_removed_before_baking(self):
        self.document.sprites[4].frames[0][1] = Placement(3,name='bg',filters=(VisualFilter('blur',2,2),))
        manifest = compile_map(self.document)
        self.assertEqual(manifest['diagnostics']['omitted_bounds_guide_count'],1)
        self.assertTrue(all(a['bounds'][2]<30 for a in manifest['assets'].values()))

    def test_mirrored_and_translated_guides_and_guide_only_export(self):
        self.document.sprites[3].frames[0][1] = Placement(1,Matrix(a=-1,tx=100))
        manifest = compile_map(self.document)
        self.assertEqual(manifest['diagnostics']['omitted_bounds_guide_count'],1)
        self.document.exports['m1'] = 1
        manifest = compile_map(self.document)
        self.assertEqual(manifest['assets'],{})
        self.assertEqual(manifest['clip_rect'],[0,0,100,100])

    def test_source_frame_clocks_and_mask_geometry_are_preserved(self):
        self.document.sprites[3].frames.append({1:Placement(1),2:Placement(2,Matrix(tx=5))})
        self.document.sprites[3].frame_rate = 12
        manifest = compile_map(self.document)
        timelines = [n['timeline'] for n in manifest['nodes'] if 'timeline' in n]
        self.assertTrue(any(t['fps']==12 and t['sequence']==[0,1] for t in timelines))
        self.document.sprites[3].frames = [{1:Placement(1,clip_depth=2),2:Placement(2)}]
        masked = compile_map(self.document)
        self.assertEqual(masked['diagnostics']['omitted_bounds_guide_count'],0)
        self.assertTrue(any(a.get('effect_kind')=='mask' for a in masked['assets'].values()))

    def test_no_authored_clip_and_rotated_or_small_frames_remain_artwork(self):
        for clip,matrix in ((None,IDENTITY),(Rect(0,0,100,100),Matrix(a=.5,d=.5)),
                            (Rect(0,0,100,100),Matrix(a=1,b=.1))):
            with self.subTest(clip=clip,matrix=matrix):
                self.document._map_clip_rects['m1'] = clip
                self.document.sprites[3].frames[0][1] = Placement(1,matrix)
                manifest = compile_map(self.document)
                self.assertEqual(manifest['diagnostics']['omitted_bounds_guide_count'],0)
                self.assertIn('1',manifest['definitions'])

    def test_geometry_rejects_filled_rectangles_curves_and_irregular_edges(self):
        shape = frame_shape()
        self.assertEqual(bounds_rectangle(shape),Rect(0,0,100,100))
        # Source edges can drift by one twip when the authoring tool rounds.
        segments = list(shape.fill_segments[1])
        segments[0] = replace(segments[0],start=(-399,-400))
        segments[3] = replace(segments[3],end=(-399,-400))
        self.assertEqual(bounds_rectangle(replace(shape,fill_segments={1:segments})),Rect(0,0,100,100))
        self.assertIsNone(bounds_rectangle(self.document.shapes[2]))
        segments[0] = replace(segments[0],control=(0,-500))
        self.assertIsNone(bounds_rectangle(replace(shape,fill_segments={1:segments})))
        segments = rectangle_segments((-400,-400,2400,2400)) + rectangle_segments((0,0,2000,2000))
        self.assertEqual(bounds_rectangle(replace(shape,fill_segments={1:segments})),Rect(0,0,100,100))
        points = [(0,0),(2000,0),(2000,2000),(0,1000)]
        segments = [Segment(points[i],points[(i+1)%4]) for i in range(4)]
        self.assertIsNone(bounds_rectangle(replace(shape,fill_segments={1:segments})))


if __name__=='__main__':
    unittest.main()
