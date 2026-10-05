"""Recognize authored rectangular clip-bound guides without rendering them."""

import copy
import math
from dataclasses import replace

from ..core.errors import ConversionError
from ..core.geometry import IDENTITY, TWIPS_PER_PIXEL, Rect
from ..core.models import ShapeDefinition, SpriteDefinition


def bounds_rectangle(shape):
    """Return a hollow rectangular frame's inner bounds.

    Source rectangles can have tiny stepped edges. Require a closed contour
    within a 1% perimeter band and at least 98% of its bounding-box area.
    """
    if not isinstance(shape, ShapeDefinition) or any(shape.line_segments.values()):
        return None
    fills = [(index, segments) for index, segments in shape.fill_segments.items() if segments]
    if len(fills) != 1:
        return None
    index, segments = fills[0]
    if not 0 < index < len(shape.fills) or shape.fills[index] is None or shape.fills[index].kind != 'solid':
        return None
    if len(segments) < 4 or any(segment.control is not None for segment in segments):
        return None
    remaining = list(segments)
    rectangles = []
    while remaining:
        contour = [remaining.pop(0)]
        while contour[-1].end != contour[0].start:
            match = next((i for i, segment in enumerate(remaining) if segment.start == contour[-1].end), None)
            if match is None:
                return None
            contour.append(remaining.pop(match))
        if len(contour) < 4:
            return None
        points = [segment.start for segment in contour]
        x0, x1 = min(p[0] for p in points), max(p[0] for p in points)
        y0, y1 = min(p[1] for p in points), max(p[1] for p in points)
        if x0 == x1 or y0 == y1:
            return None
        band = max(2, min(x1-x0, y1-y0)*.01)
        def near_perimeter(x, y, x0=x0, x1=x1, y0=y0, y1=y1, band=band):
            return min(abs(x-x0), abs(x-x1), abs(y-y0), abs(y-y1)) <= band
        if not all(near_perimeter(*point) for point in points):
            return None
        if not all(near_perimeter((s.start[0]+s.end[0])/2, (s.start[1]+s.end[1])/2) for s in contour):
            return None
        area = abs(sum(s.start[0]*s.end[1]-s.end[0]*s.start[1] for s in contour))/2
        if not .98 <= area/((x1-x0)*(y1-y0)) <= 1.02:
            return None
        rectangles.append(Rect(x0 / TWIPS_PER_PIXEL, y0 / TWIPS_PER_PIXEL, x1 / TWIPS_PER_PIXEL, y1 / TWIPS_PER_PIXEL))
        if len(rectangles) > 2:
            return None
    if len(rectangles) != 2:
        return None
    inner, outer = sorted(rectangles, key=lambda r: r.width*r.height)
    if not (outer.min_x < inner.min_x and outer.min_y < inner.min_y
            and outer.max_x > inner.max_x and outer.max_y > inner.max_y):
        return None
    # SWF shape fills use even-odd contours, so winding does not change holes.
    return inner


def omit_bounds_guides(document, root_id, clip):
    """Project map timelines without hollow bounds frames around MapMc bounds.

    Clone changed sprite contexts so a reused symbol remains artwork at other
    placements. Never mutate the parsed document or alter source frame clocks.
    """
    if clip is None:
        return document, 0
    projected = copy.copy(document)
    projected.sprites = dict(document.sprites)
    projected.shapes = dict(document.shapes)
    next_id = max((*document.shapes, *document.sprites, *document.texts, *document.fonts), default=0) + 1
    memo = {}
    variants = {}
    geometries = {}
    omitted = set()

    def visit(identifier, matrix, ancestry, allow_guide=True):
        nonlocal next_id
        if identifier in ancestry:
            raise ConversionError(f'Recursive map definition at character {identifier}.')
        key = identifier, matrix, allow_guide
        if key in memo:
            return memo[key]
        definition = document.definition(identifier)
        result = identifier
        if isinstance(definition, ShapeDefinition):
            if identifier not in geometries:
                geometries[identifier] = {
                    index: bounds_rectangle(replace(definition, fill_segments={index: segments}, line_segments={}))
                    for index, segments in definition.fill_segments.items() if segments
                }
            # A rotated/skewed guide cannot describe an axis-aligned map clip.
            aligned = ((abs(matrix.b) < 1e-7 and abs(matrix.c) < 1e-7)
                       or (abs(matrix.a) < 1e-7 and abs(matrix.d) < 1e-7))
            removed = set()
            if allow_guide and aligned:
                for index, inner in geometries[identifier].items():
                    if inner is None:
                        continue
                    bounds = inner.transformed(matrix)
                    tolerance = max(1.0, min(clip.width, clip.height)*.005)
                    if (bounds.width > 0 and bounds.height > 0
                        and all(math.isfinite(v) for v in bounds.json())
                        and bounds.min_x <= clip.min_x+tolerance and bounds.min_y <= clip.min_y+tolerance
                        and bounds.max_x >= clip.max_x-tolerance and bounds.max_y >= clip.max_y-tolerance):
                        removed.add(index)
                        omitted.add((key, index))
            if removed:
                fills = {index: segments for index, segments in definition.fill_segments.items() if index not in removed}
                if not any(fills.values()) and not any(definition.line_segments.values()):
                    result = None
                else:
                    variant = identifier, tuple(sorted(removed))
                    if variant not in variants:
                        bounds = definition.bounds
                        if not any(definition.line_segments.values()):
                            points = [p for segments in fills.values() for segment in segments
                                      for p in (segment.start, segment.end, segment.control) if p is not None]
                            bounds = Rect(min(p[0] for p in points)/TWIPS_PER_PIXEL, min(p[1] for p in points)/TWIPS_PER_PIXEL,
                                          max(p[0] for p in points)/TWIPS_PER_PIXEL, max(p[1] for p in points)/TWIPS_PER_PIXEL)
                        variants[variant] = next_id
                        projected.shapes[next_id] = replace(definition, character_id=next_id, fill_segments=fills, bounds=bounds)
                        next_id += 1
                    result = variants[variant]
        elif isinstance(definition, SpriteDefinition):
            frames = []
            for frame in definition.frames:
                filtered = {}
                for depth, placement in sorted(frame.items()):
                    child = visit(placement.character_id, matrix.multiply(placement.matrix), ancestry | {identifier},
                                  allow_guide and not placement.clip_depth)
                    if child is not None:
                        filtered[depth] = placement if child == placement.character_id else replace(placement, character_id=child)
                frames.append(filtered)
            if frames != definition.frames:
                if not any(frames):
                    result = None
                else:
                    variant = identifier, tuple(tuple(sorted(frame.items())) for frame in frames)
                    if variant not in variants:
                        variants[variant] = next_id
                        projected.sprites[next_id] = replace(definition, character_id=next_id, frames=frames)
                        next_id += 1
                    result = variants[variant]
        memo[key] = result
        return result

    root = visit(root_id, IDENTITY, set())
    if root is None:
        if root_id in document.sprites:
            projected.sprites[root_id] = replace(document.sprites[root_id], frames=[{} for _ in document.sprites[root_id].frames])
        else:
            projected.shapes = dict(document.shapes)
            del projected.shapes[root_id]
            projected.sprites[root_id] = SpriteDefinition(root_id, [{}], {})
    elif root != root_id:
        if root in projected.shapes:
            projected.shapes[root_id] = replace(projected.shapes[root], character_id=root_id)
        else:
            projected.sprites[root_id] = replace(projected.sprites[root], character_id=root_id)
    return projected, len(omitted)
