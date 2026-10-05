"""Verify delivered resources and mirror them into the playground.

The tracked lock records what the playground consumes: the logical input
identities, the effective manifest hashes, the build fingerprints, and every
consumed output hash. Verification fails rather than silently mirroring assets
that no longer match the build that produced them, so the playground always
consumes exactly the downstream resource tree.
"""

import json
import sys
from pathlib import Path
from typing import Any

from framewright.exporters.namespace import ROOT_NAMESPACE

from ..build.context import BuildPaths
from ..build.provenance import ConversionRecord, aggregate, load_record, sha256_file

LOCK_NAME = "assets.lock.json"
LOCK_SCHEMA = 1
#: Directory inside the playground that mirrors the delivered tree.
MIRROR_NAME = "framewright"
#: Directory inside the playground holding optional intermediate inspection data.
DEBUG_NAME = "debug"


def delivered_files(delivery_root: Path) -> dict[str, str]:
    """Hash delivered resources, excluding incidental Finder metadata."""
    return {
        relative: sha256_file(path)
        for relative, path in tree_files(delivery_root).items()
    }


def load_records(records_dir: Path) -> list[ConversionRecord]:
    if not records_dir.is_dir():
        return []
    records = []
    for path in sorted(records_dir.rglob("*.json")):
        record = load_record(path)
        if record is not None:
            records.append(record)
    return records


def build_lock(paths: BuildPaths) -> dict[str, Any]:
    """Describe exactly what the playground consumes."""
    files = delivered_files(paths.delivery_root)
    inputs = [
        {
            "recipe": record.recipe,
            "resource": record.resource,
            "manifest_hash": record.catalog_fingerprint,
            "artwork_fingerprint": record.artwork_fingerprint,
            "build_fingerprint": record.build_fingerprint,
            "consumed": record.consumed,
            "delivery_hash": record.delivery_hash,
        }
        for record in load_records(paths.records_dir)
    ]
    return {
        "schema": LOCK_SCHEMA,
        "namespace": ROOT_NAMESPACE,
        "inputs": inputs,
        "files": files,
        "aggregate": aggregate(files),
    }


def verify(paths: BuildPaths) -> list[str]:
    """Return every reason the delivery contradicts its own build records."""
    problems: list[str] = []
    records = load_records(paths.records_dir)
    for record in records:
        for relative, digest in record.files.items():
            path = paths.delivery_root / relative
            if not path.is_file():
                problems.append(f"missing delivered file {relative}")
            elif sha256_file(path) != digest:
                problems.append(f"modified delivered file {relative}")
    # A delivered file no record owns has no provenance, so the lock cannot
    # describe it and the playground must not consume it.
    recorded = {relative for record in records for relative in record.files}
    for relative in sorted(set(delivered_files(paths.delivery_root)) - recorded):
        problems.append(f"unrecorded delivered file {relative}")
    return problems


def tree_files(root: Path) -> dict[str, Path]:
    """Map resource files below ``root``, excluding Finder's `.DS_Store`."""
    return {
        path.relative_to(root).as_posix(): path
        for path in sorted(root.rglob("*"))
        if path.is_file() and path.name != ".DS_Store"
    }


def debug_files(paths: BuildPaths) -> dict[str, Path]:
    """Readable intermediates the playground may inspect, kept out of delivery."""
    sources: dict[str, Path] = {}
    maps = paths.intermediate_dir / "maps"
    if maps.is_dir():
        for path in sorted(maps.glob("*/map.json")):
            sources[f"maps/{path.parent.name}/map.json"] = path
    monsters = paths.intermediate_dir / "monsters"
    if monsters.is_dir():
        for path in sorted(monsters.glob("*/conversion_diagnostics.json")):
            sources[f"monsters/{path.parent.name}/conversion_diagnostics.json"] = path
    for corpus in sorted(paths.intermediate_dir.glob("*/_corpus")):
        for name in ("report.json", "assets.json"):
            path = corpus / name
            if path.is_file():
                sources[f"{corpus.parent.name}/_corpus/{name}"] = path
    return sources


def mirror(sources: dict[str, Path], destination: Path) -> tuple[int, int]:
    """Write ``sources`` into ``destination`` and drop files it no longer holds."""
    written = set(sources)
    copied = 0
    for relative, path in sorted(sources.items()):
        payload = path.read_bytes()
        target = destination / relative
        if not target.is_file() or target.read_bytes() != payload:
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(payload)
            copied += 1
    removed = 0
    if destination.is_dir():
        for path in sorted((item for item in destination.rglob("*") if item.is_file()), reverse=True):
            # `.gitkeep` placeholders are tracked and `.import` sidecars belong to
            # Godot's importer. Finder owns `.DS_Store` metadata too.
            if path.name in (".gitkeep", ".DS_Store") or path.suffix == ".import":
                continue
            if path.relative_to(destination).as_posix() not in written:
                path.unlink()
                removed += 1
        for path in sorted(
            (item for item in destination.rglob("*") if item.is_dir()),
            key=lambda item: len(item.parts),
            reverse=True,
        ):
            try:
                next(path.iterdir())
            except StopIteration:
                path.rmdir()
    return copied, removed


def sync(
    paths: BuildPaths,
    playground_dir: Path,
    *,
    update_lock: bool = False,
    with_debug: bool = False,
) -> int:
    """Verify the delivery, check the lock, and mirror the tree into the playground."""
    if not paths.delivery_root.is_dir():
        print(
            "error: no delivered resources under "
            f"{paths.delivery_root}; run `tdsheep-forge build all` first",
            file=sys.stderr,
        )
        return 2

    problems = verify(paths)
    if problems:
        for problem in problems:
            print(f"error: {problem}", file=sys.stderr)
        print("error: delivered resources no longer match their records; rebuild", file=sys.stderr)
        return 1

    lock = build_lock(paths)
    lock_path = playground_dir / LOCK_NAME
    if update_lock:
        playground_dir.mkdir(parents=True, exist_ok=True)
        lock_path.write_text(
            json.dumps(lock, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
    elif not lock_path.is_file():
        print(f"error: {lock_path} is missing; rerun with --update-lock", file=sys.stderr)
        return 1
    elif json.loads(lock_path.read_text(encoding="utf-8")) != lock:
        print(
            f"error: {lock_path} does not match the delivered resources; "
            "rerun with --update-lock",
            file=sys.stderr,
        )
        return 1

    copied, removed = mirror(tree_files(paths.delivery_root), playground_dir / MIRROR_NAME)
    summary = (
        f"Playground synced: {len(lock['files'])} delivered file(s), "
        f"{copied} copied, {removed} removed"
    )
    if with_debug:
        debug_copied, debug_removed = mirror(debug_files(paths), playground_dir / DEBUG_NAME)
        summary += (
            f"; debug: {debug_copied} copied, {debug_removed} removed"
        )
    print(summary + ".")
    return 0


__all__ = [
    "DEBUG_NAME",
    "LOCK_NAME",
    "LOCK_SCHEMA",
    "MIRROR_NAME",
    "build_lock",
    "debug_files",
    "delivered_files",
    "load_records",
    "mirror",
    "sync",
    "tree_files",
    "verify",
]
