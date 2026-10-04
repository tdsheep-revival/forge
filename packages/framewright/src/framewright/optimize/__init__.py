"""Reusable size and quality optimization for monster deployments.

- `monsters` — embed the shared vector atlases inside each monster animation
  archive so a deployment ships one file per resource.
- `monster_deployment` — the measurement and verification harness for that
  deployment: pixel equivalence, pack contents, and sizes.

Both take explicit input and output directories and never read a repository
path, and neither needs a Godot engine.
"""

from .monsters import EmbedResult, embed_atlas_pages

__all__ = [
    "EmbedResult",
    "embed_atlas_pages",
]
