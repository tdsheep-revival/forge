"""Data types exchanged by the deterministic atlas packer."""

from dataclasses import dataclass

from ..core.geometry import Rect


@dataclass
class AtlasAsset:
    digest: str
    body: str
    bounds: Rect
    width: int
    height: int
    page: int = -1
    x: int = 0
    y: int = 0


@dataclass(frozen=True)
class AtlasPage:
    index: int
    width: int
    height: int
    assets: tuple[AtlasAsset, ...]
