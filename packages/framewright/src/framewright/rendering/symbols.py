"""Static symbol analysis and SVG body generation."""

from typing import Any

from ..core.errors import ConversionError
from ..core.geometry import IDENTITY, Matrix, Rect, fmt
from ..core.models import ShapeDefinition, SpriteDefinition, TextDefinition
from .effects import color_transform_svg, filter_padding, filters_svg
from .svg import clip_geometry_svg, shape_svg_body


class StaticSymbolCompiler:
    def __init__(self, document: Any):
        self.document = document
        self._static_cache: dict[int, bool] = {}
        self._bounds_cache: dict[int, Rect] = {}
        self._text_only_cache: dict[int, bool] = {}

    def is_text_only(self, character_id: int, stack: set[int] | None = None) -> bool:
        """Identify text and nonempty containers whose descendants are all text."""
        if character_id in self._text_only_cache:
            return self._text_only_cache[character_id]
        definition = self.document.definition(character_id)
        if isinstance(definition, TextDefinition):
            result = True
        elif isinstance(definition, SpriteDefinition) and any(definition.frames):
            stack = stack or set()
            if character_id in stack:
                raise ConversionError(f"Recursive sprite definition at character {character_id}.")
            result = all(self.is_text_only(placement.character_id, stack | {character_id})
                         for frame in definition.frames for placement in frame.values())
        else:
            result = False
        self._text_only_cache[character_id] = result
        return result

    def is_static(self, character_id: int, stack: set[int] | None = None) -> bool:
        if character_id in self._static_cache:
            return self._static_cache[character_id]
        definition = self.document.definition(character_id)
        if isinstance(definition, (ShapeDefinition, TextDefinition)):
            self._static_cache[character_id] = True
            return True
        stack = stack or set()
        if character_id in stack:
            raise ConversionError(f"Recursive static sprite definition at character {character_id}.")
        result = len(definition.frames) == 1 and all(
            self.is_static(placement.character_id, stack | {character_id})
            for placement in definition.frames[0].values()
        )
        self._static_cache[character_id] = result
        return result

    def bounds(self, character_id: int) -> Rect:
        if character_id in self._bounds_cache:
            return self._bounds_cache[character_id]
        definition = self.document.definition(character_id)
        if isinstance(definition, TextDefinition):
            result = Rect(0.0, 0.0, 0.0, 0.0)
        elif isinstance(definition, ShapeDefinition):
            result = definition.bounds
        else:
            if not self.is_static(character_id):
                raise ConversionError(f"Cannot make a static symbol from animated sprite {character_id}.")
            child_bounds = []
            for placement in definition.frames[0].values():
                if self.is_text_only(placement.character_id):
                    continue
                if placement.clip_depth:
                    continue
                horizontal, vertical = filter_padding(placement.filters)
                child_bounds.append(
                    self.bounds(placement.character_id).expanded(horizontal, vertical).transformed(placement.matrix)
                )
            if not child_bounds:
                result = Rect(0.0, 0.0, 1.0, 1.0)
            else:
                result = child_bounds[0]
                for child in child_bounds[1:]:
                    result = result.union(child)
        self._bounds_cache[character_id] = result
        return result

    def body(self, character_id: int, prefix: str | None = None) -> tuple[str, Rect]:
        if not self.is_static(character_id):
            raise ConversionError(f"Character {character_id} is dynamic and cannot be used as a sprite atlas symbol.")
        bounds = self.bounds(character_id)
        def visit(definition_id: int, matrix: Matrix, path: str) -> str:
            definition = self.document.definition(definition_id)
            if isinstance(definition, TextDefinition):
                return ''
            if isinstance(definition, ShapeDefinition):
                return shape_svg_body(definition, matrix, path)

            mask_definitions: list[str] = []
            children: list[str] = []
            masks: list[tuple[int, int, str]] = []
            for index, (depth, placement) in enumerate(sorted(definition.frames[0].items())):
                if self.is_text_only(placement.character_id):
                    continue
                # The traversal index only needs to make generated IDs unique.
                # It deliberately omits source character IDs so equal visuals hash
                # to the same logical symbol.
                child_path = f"{path}_{index}"
                child = visit(placement.character_id, matrix.multiply(placement.matrix), child_path)
                child = color_transform_svg(child, placement.color_transform, child_path)
                child = filters_svg(child, placement.filters, child_path)
                if placement.clip_depth:
                    mask_id = f"{child_path}_mask"
                    mask_definitions.append(f'<clipPath id="{mask_id}">{clip_geometry_svg(child)}</clipPath>')
                    masks.append((depth, placement.clip_depth, mask_id))
                    continue
                active_masks = [mask_id for mask_depth, end_depth, mask_id in masks if mask_depth < depth <= end_depth]
                for mask_id in reversed(active_masks):
                    child = f'<g clip-path="url(#{mask_id})">{child}</g>'
                children.append(child)
            defs = f"<defs>{''.join(mask_definitions)}</defs>" if mask_definitions else ""
            return f"<g>{defs}{''.join(children)}</g>"

        rendered = visit(character_id, IDENTITY, prefix or f"symbol_{character_id}")
        translated = f'<g transform="translate({fmt(-bounds.min_x)} {fmt(-bounds.min_y)})">{rendered}</g>'
        return translated, bounds
