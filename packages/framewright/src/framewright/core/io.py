"""Atomic generic file writes."""

import os
import uuid
from pathlib import Path

from .json import stable_json_bytes


def write_bytes_atomic(path: Path, payload: bytes) -> None:
    temporary = path.with_name(f".{path.name}.tmp-{uuid.uuid4().hex}")
    try:
        temporary.write_bytes(payload)
        os.replace(temporary, path)
    finally:
        temporary.unlink(missing_ok=True)


def write_json_atomic(path: Path, value: object) -> None:
    write_bytes_atomic(path, stable_json_bytes(value))
