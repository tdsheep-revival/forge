"""Runtime package size and pool metrics."""

import io
import re
import zipfile
from pathlib import Path
from typing import Any

from ..exporters.names import ANIMATION_MEMBER_NAME, atlas_name
from ..exporters.runtime import (
    compact_json_bytes,
    runtime_package_data,
    runtime_zip_info,
)

ANIMATION_MEMBER = ANIMATION_MEMBER_NAME

def compact_json(value: Any) -> bytes:
    return compact_json_bytes(value)


def zip_payload_size(payload: bytes, compress_level: int = 9) -> int:
    output = io.BytesIO()
    info = runtime_zip_info(ANIMATION_MEMBER)
    with zipfile.ZipFile(
        output, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=compress_level
    ) as archive:
        archive.writestr(info, payload)
    return len(output.getvalue())


def compact_runtime_data(data: dict[str, Any]) -> dict[str, Any]:
    """Return production schema 4, compiling legacy diagnostics if needed."""
    if int(data.get("schema_version", 0)) == 4:
        return data
    return runtime_package_data(data)

def imported_ctex_bytes(generated_dir: Path) -> int | None:
    godot_root = generated_dir.parents[1]
    total = 0
    count = 0
    pattern = re.compile(r'path="res://(.+\.ctex)"')
    for sidecar in generated_dir.glob(f"*/{atlas_name(0).replace('0.svg', '*.svg')}.import"):
        match = pattern.search(sidecar.read_text(encoding="utf-8"))
        if match is None:
            continue
        imported = godot_root / match.group(1)
        if imported.is_file():
            total += imported.stat().st_size
            count += 1
    return total if count else None


def runtime_pool_counts(data: dict[str, Any]) -> tuple[float, int, int | None]:
    """Return mean visible, required draw slots, and legacy historical tracks."""
    if int(data.get("schema_version", 0)) >= 4:
        animations = data["animations"]
        frame_sizes = [len(frame) for animation in animations for frame in animation[2]]
        return (
            sum(frame_sizes) / len(frame_sizes),
            int(data.get("max_visible_slots", max(frame_sizes))),
            None,
        )
    animations = list(data["animations"].values())
    frame_sizes = [len(frame) for animation in animations for frame in animation["frames"]]
    maximum_tracks = max(
        len({item["track"] for frame in animation["frames"] for item in frame})
        for animation in animations
    )
    return sum(frame_sizes) / len(frame_sizes), max(frame_sizes), maximum_tracks


def atlas_source_bytes(generated_dir: Path) -> int:
    return sum(
        path.stat().st_size for path in generated_dir.glob("*/atlas_*.svg")
    )


def mib(value: int) -> str:
    return f"{value / (1024 * 1024):.3f} MiB"


def percent_saved(before: int, after: int) -> str:
    return f"{100.0 * (1.0 - after / before):.1f}%"


__all__ = [
    "atlas_source_bytes",
    "compact_json",
    "compact_runtime_data",
    "imported_ctex_bytes",
    "mib",
    "percent_saved",
    "runtime_pool_counts",
    "zip_payload_size",
]
