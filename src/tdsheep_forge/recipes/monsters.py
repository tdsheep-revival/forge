"""Monster recipe: compile SWF symbol timelines into Godot animation bundles."""

import io
import json
import zipfile
from pathlib import Path
from typing import Any

from framewright.animation.compiler import compile_resource
from framewright.core.errors import ConversionError
from framewright.exporters.materialize import materialize_compiled_resource
from framewright.exporters.names import (
    ANIMATION_ARCHIVE_NAME,
    CATALOG_MEMBER_NAME,
    CONVERSION_DIAGNOSTICS_NAME,
    DEBUG_ANIMATION_NAME,
)
from framewright.exporters.namespace import namespace_path
from framewright.exporters.runtime import compact_json_bytes, runtime_zip_info
from framewright.optimize import embed_atlas_pages
from framewright.swf.document import SwfDocument
from framewright.swf.metadata import conversion_metadata
from framewright.swf.selection import (
    apply_sprite_frame_rates,
    omit_terminal_walk_control_frame,
    select_export,
)

from ..build.context import BuildContext
from ..manifest import ResourceEntry, monster_entries
from . import (
    CatalogRow,
    ConversionResult,
    Recipe,
    StagedFile,
    keeps_previous_entry,
    register,
)


def conversion_options(context: BuildContext) -> dict[str, Any]:
    """Conversion options that participate in the monster artwork fingerprint."""
    return {"profile": context.profile}


#: Explicit size-focused profile name. Monsters deliver the packed form under
#: every profile, so `size` only records a different conversion option.
SIZE_PROFILE = "size"
CATALOG_SCHEMA_VERSION = 2


def convert(context: BuildContext, entry: ResourceEntry, staging: Path) -> ConversionResult:
    source = context.paths.source_path(entry.resource_id)
    if not source.is_file():
        raise ConversionError(f"Source SWF is missing: {source}")
    resource_dir = namespace_path(context.namespace, "monsters", entry.resource_id)
    rates = (context.sprite_frame_rates or {}).get(entry.resource_id, [])
    document = SwfDocument.load(source)
    apply_sprite_frame_rates(document, rates)
    export_name, root_id = select_export(document, entry.resource_id)
    source_metadata, source_diagnostics = conversion_metadata(document, export_name, root_id)
    compiled = compile_resource(
        document,
        export_name,
        root_id,
        source_metadata=source_metadata,
        source_diagnostics=source_diagnostics,
        terminal_control_frame_omitter=omit_terminal_walk_control_frame,
    )
    report = materialize_compiled_resource(compiled, staging, resource_dir, context.debug_json)

    # The shared atlas pages travel inside the animation archive, so a
    # deployment ships one self-contained file per resource.
    embedded = embed_atlas_pages(staging / ANIMATION_ARCHIVE_NAME).members

    deliverable: list[StagedFile] = []
    intermediate: list[StagedFile] = []
    for path in sorted(staging.rglob("*")):
        if not path.is_file():
            continue
        name = path.relative_to(staging).as_posix()
        target = f"monsters/{entry.resource_id}/{name}"
        if name in embedded:
            # The atlas page now travels inside the animation archive.
            continue
        if name in {CONVERSION_DIAGNOSTICS_NAME, DEBUG_ANIMATION_NAME}:
            intermediate.append(StagedFile(name, target))
        else:
            deliverable.append(StagedFile(name, target))
    diagnostics: dict[str, Any] = {
        "export": export_name,
        "fps": report.get("source", {}).get("fps"),
        "atlas_pages": report.get("symbols", {}).get("atlas_pages"),
        "deduplicated_static_symbols": report.get("symbols", {}).get("deduplicated_static_symbols"),
        "animation_bytes": report.get("output", {}).get("animation_compressed_bytes"),
        "embedded_atlas_pages": len(embedded),
        "catalog_keys": list(entry.keys),
    }
    return ConversionResult(tuple(deliverable), tuple(intermediate), diagnostics)


def render_catalog(
    context: BuildContext,
    rows: list[CatalogRow],
    previous: bytes | None = None,
    keep: set[str] | None = None,
) -> bytes:
    entries: dict[str, dict[str, str]] = {}
    packages: dict[str, dict[str, Any]] = {}
    if previous:
        try:
            with zipfile.ZipFile(io.BytesIO(previous)) as archive:
                manifest = json.loads(archive.read(CATALOG_MEMBER_NAME))
            for key, entry in manifest.get("entries", {}).items():
                if keeps_previous_entry(str(entry.get("resource", key)), rows, keep):
                    entries[str(key)] = entry
            for resource, package in manifest.get("packages", {}).items():
                if keeps_previous_entry(str(resource), rows, keep):
                    packages[str(resource)] = package
        except (zipfile.BadZipFile, KeyError, ValueError, TypeError, AttributeError):
            entries, packages = {}, {}
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for row in rows:
            if row.status == "error":
                continue
            resource = row.entry.resource_id
            package = namespace_path(
                context.namespace, "monsters", resource, ANIMATION_ARCHIVE_NAME
            )
            for key in row.entry.keys:
                entries[key] = {"resource": resource, "package": package}
            packages[resource] = {
                "package": package,
                "catalog_keys": list(row.entry.keys),
                **{k: v for k, v in row.diagnostics.items() if k != "catalog_keys"},
            }
        manifest = {
            "schema_version": CATALOG_SCHEMA_VERSION,
            "entries": {key: entries[key] for key in sorted(entries)},
            "packages": {key: packages[key] for key in sorted(packages)},
        }
        archive.writestr(runtime_zip_info(CATALOG_MEMBER_NAME), compact_json_bytes(manifest))
    return stream.getvalue()


register(
    Recipe(
        name="monsters",
        select=monster_entries,
        required_tools=(),
        supported_profiles=("rendering", SIZE_PROFILE),
        conversion_options=conversion_options,
        convert=convert,
        catalog_path="monsters/catalog.zip",
        render_catalog=render_catalog,
    )
)
