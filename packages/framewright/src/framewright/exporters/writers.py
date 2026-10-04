"""Writers for deterministic runtime and diagnostic artifacts."""

import os
import uuid
import zipfile
from pathlib import Path

from ..core.json import compact_json_bytes
from .names import ANIMATION_MEMBER_NAME, CATALOG_MEMBER_NAME
from .runtime import runtime_zip_info


def write_animation_archive(path: Path, runtime_data: dict) -> int:
    payload = compact_json_bytes(runtime_data)
    temporary = path.with_name(f".{path.name}.tmp-{uuid.uuid4().hex}")
    try:
        with zipfile.ZipFile(temporary, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
            archive.writestr(runtime_zip_info(ANIMATION_MEMBER_NAME), payload)
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)
    return len(payload)


def write_json_archive(path: Path, member_name: str, value: object) -> None:
    payload = compact_json_bytes(value)
    temporary = path.with_name(f".{path.name}.tmp-{uuid.uuid4().hex}")
    try:
        with zipfile.ZipFile(temporary, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
            archive.writestr(runtime_zip_info(member_name), payload)
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def write_catalog_archive(path: Path, manifest: dict) -> None:
    write_json_archive(path, CATALOG_MEMBER_NAME, manifest)


__all__ = ["write_animation_archive", "write_catalog_archive", "write_json_archive"]
