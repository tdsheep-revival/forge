"""Reusable vector-animation compilation libraries."""

from .animation import (
    CompiledResource,
    FlattenedEntry,
    TimelineFlattener,
    compile_resource,
)
from .core import (
    ActionRange,
    Color,
    ConversionError,
    FillStyle,
    LineStyle,
    Matrix,
    Placement,
    Rect,
    Segment,
    ShapeDefinition,
    SpriteDefinition,
    VisualFilter,
)

__all__ = [
    "ActionRange",
    "Color",
    "CompiledResource",
    "ConversionError",
    "FillStyle",
    "FlattenedEntry",
    "LineStyle",
    "Matrix",
    "Placement",
    "Rect",
    "Segment",
    "ShapeDefinition",
    "SpriteDefinition",
    "TimelineFlattener",
    "VisualFilter",
    "compile_resource",
]
