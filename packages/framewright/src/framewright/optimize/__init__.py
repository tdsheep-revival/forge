"""Reusable size and quality optimization for maps and monsters.

Analysis and gates (no Godot):

- `map_optimization` — manifest usage scanning, affine scale and skew analysis,
  path extraction with hole and self-intersection rejection, solid-colour
  detection, and raster density classification.
- `map_refinement` — image-space quality gates and the deterministic shelf
  packer used for symbol atlases.

Passes (drive a throwaway Godot project through `exporters.godot`):

- `maps` — prune, share, geometry, resolution, crop, coverage, palette, format,
  and runtime-metadata reductions for a generated map tree.
- `refine` — shared shader materials, sparse tiles and repeated regions, symbol
  atlases, and lossless source formats, applied on top of `maps`.
- `monsters` — embed the shared vector atlases inside each monster animation
  archive so a deployment ships one file per resource.
- `monster_deployment` — the measurement and verification harness for that
  deployment: pixel equivalence, pack contents, and sizes.

Every pass takes explicit input and output directories and never reads a
repository path. `maps` and `refine` require Godot 4.7, `resvg`, Pillow, and
NumPy; `monsters` and the analysis helpers need no engine.
"""

from .map_optimization import (
    density,
    matrix_product,
    maximum_scale,
    polygon,
    solid_color,
    svg_parts,
    transform,
    usage,
)
from .map_refinement import (
    acceptable,
    coverage_plane,
    image_error,
    scaled_candidate,
    shelf_pages,
)
from .monsters import EmbedResult, embed_atlas_pages

__all__ = [
    "EmbedResult",
    "acceptable",
    "coverage_plane",
    "density",
    "embed_atlas_pages",
    "image_error",
    "matrix_product",
    "maximum_scale",
    "polygon",
    "scaled_candidate",
    "shelf_pages",
    "solid_color",
    "svg_parts",
    "transform",
    "usage",
]
