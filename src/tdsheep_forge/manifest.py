"""Interpretation of the user-supplied ``sys_config.json`` manifest.

Only the sections and fields a recipe actually consumes enter the effective
projection, so unrelated manifest edits never invalidate a build.
"""

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from framewright.core.errors import ConversionError

#: Manifest section holding the public map catalog.
MAP_SECTION = "umaps"
#: Manifest section holding the monster catalog.
MONSTER_SECTION = "wolfs"
#: Monster field naming the SWF resource that backs a catalog entry.
MONSTER_RESOURCE_FIELD = "res"


@dataclass(frozen=True)
class ResourceEntry:
    """One resource selected from the manifest for conversion."""

    resource_id: str
    keys: tuple[str, ...]
    projection: dict[str, Any]


def load_manifest(path: str | Path) -> dict[str, Any]:
    """Read the manifest JSON object, or fail with an actionable error."""
    path = Path(path)
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise ConversionError(f"Could not read manifest {path}: {error}") from error
    if not isinstance(raw, dict):
        raise ConversionError(f"Manifest {path} must contain a JSON object.")
    return raw


def _section(manifest: dict[str, Any], name: str) -> dict[str, Any]:
    section = manifest.get(name)
    if not isinstance(section, dict):
        raise ConversionError(f"Manifest must contain an object at {name!r}.")
    return section


def _resource_name(key: str, entry: Any) -> str:
    """Resolve an optional ``res`` override, rejecting unsafe resource names."""
    value = entry.get(MONSTER_RESOURCE_FIELD) if isinstance(entry, dict) else None
    resource = value if isinstance(value, str) and value else key
    if not resource or Path(resource).name != resource or resource in {".", ".."}:
        raise ConversionError(f"Resource {key!r} has unsafe resource name {resource!r}.")
    return resource


def map_entries(manifest: dict[str, Any]) -> list[ResourceEntry]:
    """Validate the public map catalog and order it by index then id.

    The projection is exactly ``id``, ``name``, ``index`` and the optional
    ``need_lev``; nothing else about a manifest map can affect a fingerprint.
    """
    entries: list[ResourceEntry] = []
    for resource_id, info in _section(manifest, MAP_SECTION).items():
        if not isinstance(resource_id, str) or not resource_id:
            raise ConversionError("Every map ID must be a non-empty string.")
        if not isinstance(info, dict):
            raise ConversionError(f"Map {resource_id} must have an object configuration.")
        name, index = info.get("name"), info.get("index")
        if not isinstance(name, str) or not name:
            raise ConversionError(f"Map {resource_id} is missing its original name.")
        if isinstance(index, bool) or not isinstance(index, int):
            raise ConversionError(f"Map {resource_id} has an invalid index.")
        projection: dict[str, Any] = {"id": resource_id, "name": name, "index": index}
        if "need_lev" in info:
            need_lev = info["need_lev"]
            if isinstance(need_lev, bool) or not isinstance(need_lev, int):
                raise ConversionError(f"Map {resource_id} has an invalid need_lev.")
            projection["need_lev"] = need_lev
        entries.append(ResourceEntry(resource_id, (resource_id,), projection))
    return sorted(entries, key=lambda entry: (entry.projection["index"], entry.resource_id))


def monster_entries(manifest: dict[str, Any]) -> list[ResourceEntry]:
    """Resolve monster catalog keys to the resources that share one SWF.

    Aliases that point at the same resource stay grouped so the delivered
    catalog keeps every key.
    """
    section = _section(manifest, MONSTER_SECTION)
    by_resource: dict[str, list[str]] = {}
    for key in sorted(section):
        if not isinstance(key, str):
            raise ConversionError("Monster catalog keys must be strings.")
        by_resource.setdefault(_resource_name(key, section[key]), []).append(key)
    return [
        ResourceEntry(
            resource_id=resource,
            keys=tuple(by_resource[resource]),
            projection={"resource": resource, "keys": list(by_resource[resource])},
        )
        for resource in sorted(by_resource)
    ]


def select_entries(
    entries: list[ResourceEntry], requested: list[str] | None
) -> tuple[list[ResourceEntry], list[str]]:
    """Resolve ``--only`` values as either a resource ID or a catalog key."""
    if not requested:
        return list(entries), []
    by_resource = {entry.resource_id: entry for entry in entries}
    by_key = {key: entry for entry in entries for key in entry.keys}
    selected: dict[str, ResourceEntry] = {}
    unknown: list[str] = []
    for value in requested:
        entry = by_resource.get(value)
        if entry is None and value in by_key:
            entry = by_key[value]
        if entry is None:
            unknown.append(value)
        else:
            selected[entry.resource_id] = entry
    return [selected[key] for key in sorted(selected)], unknown


__all__ = [
    "MAP_SECTION",
    "MONSTER_RESOURCE_FIELD",
    "MONSTER_SECTION",
    "ResourceEntry",
    "load_manifest",
    "map_entries",
    "monster_entries",
    "select_entries",
]
