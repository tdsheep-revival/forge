"""Deterministic vector atlas packing and serialization."""

from .models import AtlasAsset, AtlasPage
from .packing import (
    ATLAS_LOGICAL_ALIGNMENT,
    ATLAS_PADDING,
    ATLAS_RASTER_SCALE,
    MAX_ATLAS_SIZE,
    MAX_ATLAS_TEXTURE_SIZE,
    pack_assets,
)
from .svg import render_atlas_page

__all__ = [
    "ATLAS_LOGICAL_ALIGNMENT",
    "ATLAS_PADDING",
    "ATLAS_RASTER_SCALE",
    "MAX_ATLAS_SIZE",
    "MAX_ATLAS_TEXTURE_SIZE",
    "AtlasAsset",
    "AtlasPage",
    "pack_assets",
    "render_atlas_page",
]
