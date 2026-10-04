"""Helpers for tests that need the locally populated inputs.

Asset-specific coverage is opt-in: the operator names the resource to exercise
through the environment, so no raw asset name is baked into the suite. The
default suite runs entirely on synthetic fixtures.
"""

import os
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INPUTS = ROOT / "inputs"
MANIFEST = INPUTS / "sys_config.json"
SWF_DIR = INPUTS / "swf"

#: Environment variables that name the resource an operator wants to exercise.
MAP_CONTRACT_ASSET = "TDSHEEP_TEST_MAP"
TEXT_MAP_ASSET = "TDSHEEP_TEST_TEXT_MAP"
MONSTER_ASSET = "TDSHEEP_TEST_MONSTER"


def manifest_available() -> bool:
    return MANIFEST.is_file()


def requested_resource(variable: str) -> str | None:
    """Return the resource ID the operator named through ``variable``, if any."""
    value = os.environ.get(variable, "").strip()
    return value or None


def source_path(resource_id: str) -> Path:
    return SWF_DIR / f"{resource_id}.swf"


__all__ = [
    "INPUTS",
    "MANIFEST",
    "MAP_CONTRACT_ASSET",
    "MONSTER_ASSET",
    "ROOT",
    "SWF_DIR",
    "TEXT_MAP_ASSET",
    "manifest_available",
    "requested_resource",
    "source_path",
]
