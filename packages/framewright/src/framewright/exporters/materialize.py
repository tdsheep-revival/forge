"""Materialize a path-free compilation into a Godot resource bundle."""

from copy import deepcopy
from pathlib import Path
from typing import Any

from framewright.animation.compiler import CompiledResource
from framewright.atlas.svg import render_atlas_page

from ..core.io import write_json_atomic
from ..core.json import stable_json_bytes
from .names import (
    ANIMATION_ARCHIVE_NAME,
    CONVERSION_DIAGNOSTICS_NAME,
    DEBUG_ANIMATION_NAME,
    atlas_name,
)
from .namespace import namespace_path
from .runtime import runtime_package_data
from .writers import write_animation_archive


def materialize_compiled_resource(
    compiled: CompiledResource,
    staging_dir: Path,
    resource_dir: str,
    debug_json: bool,
) -> dict[str, Any]:
    """Write atlas pages, runtime data, and diagnostics into a staging dir.

    ``resource_dir`` is the explicit Godot namespace directory of the bundle,
    for example ``res://framewright/monsters/<resource-id>``.
    """
    data = deepcopy(compiled.data)
    for page in compiled.atlas_pages:
        (staging_dir / atlas_name(page.index)).write_text(
            render_atlas_page(page), encoding="utf-8"
        )
        data["atlas_pages"][page.index]["path"] = namespace_path(
            resource_dir, atlas_name(page.index)
        )

    runtime_data = runtime_package_data(data)
    animation_archive_path = staging_dir / ANIMATION_ARCHIVE_NAME
    runtime_payload_size = write_animation_archive(animation_archive_path, runtime_data)
    payload_size = animation_archive_path.stat().st_size

    report = deepcopy(compiled.report)
    report["output"] = {
        "animation": ANIMATION_ARCHIVE_NAME,
        "runtime_schema_version": runtime_data["schema_version"],
        "animation_uncompressed_bytes": runtime_payload_size,
        "animation_compressed_bytes": payload_size,
    }
    if debug_json:
        (staging_dir / DEBUG_ANIMATION_NAME).write_bytes(stable_json_bytes(data))
    write_json_atomic(staging_dir / CONVERSION_DIAGNOSTICS_NAME, report)
    return report
