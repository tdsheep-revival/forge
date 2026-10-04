"""Reusable geometry, passive models, and conversion errors."""

from .errors import ConversionError
from .geometry import Matrix, Rect
from .models import (
    ActionRange,
    Color,
    FillStyle,
    LineStyle,
    Placement,
    Segment,
    ShapeDefinition,
    SpriteDefinition,
    VisualFilter,
)

__all__ = [
    "ActionRange",
    "Color",
    "ConversionError",
    "FillStyle",
    "LineStyle",
    "Matrix",
    "Placement",
    "Rect",
    "Segment",
    "ShapeDefinition",
    "SpriteDefinition",
    "VisualFilter",
]
