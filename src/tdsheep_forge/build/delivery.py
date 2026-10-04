"""Assemble the self-contained delivered ``framewright/`` tree.

The delivered tree is rooted at ``ROOT_NAMESPACE`` (``res://framewright``) and
is copied verbatim into a downstream Godot project root. Runtime scripts and
shaders come from the ``framewright.runtime`` package resources so an installed
wheel delivers the same bytes as a checkout.
"""

import json
from pathlib import Path
from typing import Any

from framewright.exporters.namespace import ROOT_NAMESPACE

OWNED_MANIFEST_NAME = "owned.json"
OWNED_SCHEMA = 1


def load_owned(intermediate_dir: Path) -> dict[str, Any]:
    """Return ``{"runtime": set[str], "recipes": {name: set[str]}}``.

    Ownership is tracked per recipe so a partial build of one recipe never
    prunes files another recipe delivered.
    """
    empty: dict[str, Any] = {"runtime": set(), "recipes": {}}
    path = intermediate_dir / OWNED_MANIFEST_NAME
    if not path.is_file():
        return empty
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return empty
    if not isinstance(data, dict) or data.get("schema") != OWNED_SCHEMA:
        return empty
    runtime = {str(item) for item in data.get("runtime", []) if isinstance(item, str)}
    recipes: dict[str, set[str]] = {}
    raw_recipes = data.get("recipes")
    if isinstance(raw_recipes, dict):
        for name, files in raw_recipes.items():
            if isinstance(files, list):
                recipes[str(name)] = {str(item) for item in files}
    return {"runtime": runtime, "recipes": recipes}


def write_owned(
    intermediate_dir: Path, runtime: set[str], recipes: dict[str, set[str]]
) -> None:
    intermediate_dir.mkdir(parents=True, exist_ok=True)
    payload: dict[str, Any] = {
        "schema": OWNED_SCHEMA,
        "namespace": ROOT_NAMESPACE,
        "runtime": sorted(runtime),
        "recipes": {name: sorted(files) for name, files in sorted(recipes.items())},
    }
    (intermediate_dir / OWNED_MANIFEST_NAME).write_text(
        json.dumps(payload, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


__all__ = [
    "OWNED_MANIFEST_NAME",
    "ROOT_NAMESPACE",
    "load_owned",
    "write_owned",
]
