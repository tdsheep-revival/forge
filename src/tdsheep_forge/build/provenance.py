"""SHA-256 provenance for conversion inputs, options, catalogs, and output.

Fingerprints are canonical: JSON is serialized with sorted keys and no
insignificant whitespace, and normalised records never contain absolute paths
or timestamps.
"""

import hashlib
import json
from collections.abc import Iterable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

RECORD_SCHEMA = 1
_CHUNK = 1024 * 1024
_SKIP_PARTS = {"__pycache__"}


def sha256_bytes(payload: bytes) -> str:
    return hashlib.sha256(payload).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        while chunk := source.read(_CHUNK):
            digest.update(chunk)
    return digest.hexdigest()


def canonical_json(value: Any) -> bytes:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"), sort_keys=True).encode("utf-8")


def fingerprint(value: Any) -> str:
    """Hash a canonical JSON projection of ``value``."""
    return sha256_bytes(canonical_json(value))


def hash_files(root: Path, relative_paths: Iterable[str]) -> dict[str, str]:
    return {relative: sha256_file(root / relative) for relative in sorted(relative_paths)}


def aggregate(files: dict[str, str]) -> str:
    """Aggregate a delivery from its recorded per-file hashes."""
    return fingerprint(files)


def content_fingerprint(root: Path) -> str:
    """Fingerprint every source byte below ``root``, excluding bytecode caches."""
    digest = hashlib.sha256()
    for path in sorted(item for item in root.rglob("*") if item.is_file()):
        if _SKIP_PARTS.intersection(path.parts) or path.suffix == ".pyc":
            continue
        digest.update(path.relative_to(root).as_posix().encode("utf-8"))
        digest.update(b"\0")
        digest.update(path.read_bytes())
    return digest.hexdigest()


def relative_display(path: Path, root: Path) -> str:
    """Prefer a stable relative path in diagnostics."""
    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return path.resolve().as_posix()


@dataclass(frozen=True)
class ConversionRecord:
    """Durable provenance for one converted resource."""

    recipe: str
    resource: str
    artwork_fingerprint: str
    catalog_fingerprint: str
    build_fingerprint: str
    options: dict[str, Any]
    consumed: dict[str, str]
    files: dict[str, str] = field(default_factory=dict)
    diagnostics: dict[str, Any] = field(default_factory=dict)
    toolchain: dict[str, str | None] = field(default_factory=dict)
    schema: int = RECORD_SCHEMA

    @property
    def delivery_hash(self) -> str:
        return aggregate(self.files)

    def to_json(self) -> dict[str, Any]:
        return {
            "schema": self.schema,
            "recipe": self.recipe,
            "resource": self.resource,
            "artwork_fingerprint": self.artwork_fingerprint,
            "catalog_fingerprint": self.catalog_fingerprint,
            "build_fingerprint": self.build_fingerprint,
            "options": self.options,
            "consumed": self.consumed,
            "files": self.files,
            "delivery_hash": self.delivery_hash,
            "diagnostics": self.diagnostics,
            "toolchain": self.toolchain,
        }

    @classmethod
    def from_json(cls, data: dict[str, Any]) -> ConversionRecord:
        return cls(
            recipe=str(data["recipe"]),
            resource=str(data["resource"]),
            artwork_fingerprint=str(data["artwork_fingerprint"]),
            catalog_fingerprint=str(data["catalog_fingerprint"]),
            build_fingerprint=str(data["build_fingerprint"]),
            options=dict(data.get("options", {})),
            consumed=dict(data.get("consumed", {})),
            files=dict(data.get("files", {})),
            diagnostics=dict(data.get("diagnostics", {})),
            toolchain=dict(data.get("toolchain", {})),
            schema=int(data.get("schema", RECORD_SCHEMA)),
        )


def load_record(path: Path) -> ConversionRecord | None:
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None
    if not isinstance(data, dict) or data.get("schema") != RECORD_SCHEMA:
        return None
    try:
        return ConversionRecord.from_json(data)
    except KeyError:
        return None


def write_record(path: Path, record: ConversionRecord) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = json.dumps(record.to_json(), ensure_ascii=False, indent=2, sort_keys=True) + "\n"
    path.write_text(payload, encoding="utf-8")


def record_is_current(record: ConversionRecord, delivery_root: Path) -> bool:
    """True only when every recorded delivered file still matches its hash."""
    for relative, digest in record.files.items():
        path = delivery_root / relative
        if not path.is_file() or sha256_file(path) != digest:
            return False
    return True


__all__ = [
    "RECORD_SCHEMA",
    "ConversionRecord",
    "aggregate",
    "canonical_json",
    "content_fingerprint",
    "fingerprint",
    "hash_files",
    "load_record",
    "record_is_current",
    "relative_display",
    "sha256_bytes",
    "sha256_file",
    "write_record",
]
