"""Map recipe: compile named SWF map display lists into Godot scenes."""

import json
import shutil
from contextlib import contextmanager
from pathlib import Path
from time import perf_counter
from typing import Any

from framewright.core.errors import ConversionError
from framewright.exporters.godot import save_compressed_scene
from framewright.exporters.namespace import namespace_path
from framewright.maps.compiler import compile_map, write_map
from framewright.optimize import maps as map_passes
from framewright.optimize import refine as refine_passes
from framewright.swf.document import SwfDocument

from ..build.context import BuildContext
from ..manifest import ResourceEntry, map_entries
from . import (
    CatalogRow,
    ConversionResult,
    Recipe,
    SharedFile,
    StagedFile,
    keeps_previous_entry,
    register,
)

#: Editable scene retained in intermediates.
EDITABLE_SCENE_NAME = "map.tscn"
#: Compressed binary scene delivered downstream.
COMPRESSED_SCENE_NAME = "map.scn"
#: Staged subdirectory delivered as part of the map package.
DELIVERED_DIRECTORY = "symbols/"
#: Size-focused profile: run the pass chains over the whole corpus first.
SIZE_PROFILE = "size"
#: Maximum intended camera zoom the size passes preserve fidelity for.
MAX_ZOOM = 3.0
#: Occupied tile regions allowed per source texture.
TILE_LIMIT = 16
#: Occupied tile regions allowed per source texture in the size profile.
TILE_LIMIT_SIZE = 64
#: Corpus directories the refinement shares between maps.
SHARED_DIRECTORIES = ("atlases", "tiles")
#: Key for this recipe's corpus scratch state.
CORPUS_KEY = "maps"


@contextmanager
def _timing(path: Path, operations: list[dict[str, Any]], stage: str, **metrics):
    """Keep nondeterministic build timings outside provenance and delivery."""
    started = perf_counter()
    succeeded = False
    try:
        yield
        succeeded = True
    finally:
        operations.append({"stage": stage, **metrics, "seconds": perf_counter() - started,
                           "success": succeeded})
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"operations": operations}, indent=2))


def conversion_options(context: BuildContext) -> dict[str, Any]:
    """Conversion options that participate in the map artwork fingerprint."""
    return {
        "profile": context.profile,
        "raster_scale": 2.0,
        "scene_format": "scn",
        "max_zoom": MAX_ZOOM,
        "tile_limit": TILE_LIMIT_SIZE if context.profile == SIZE_PROFILE else TILE_LIMIT,
    }


def _compile(context: BuildContext, entry: ResourceEntry, destination: Path) -> dict[str, Any]:
    """Compile one map into ``destination`` and return its readable manifest."""
    source = context.paths.source_path(entry.resource_id)
    if not source.is_file():
        raise ConversionError(f"Source SWF is missing: {source}")
    document = SwfDocument.load(source)
    manifest = compile_map(document, entry.resource_id)
    write_map(
        manifest,
        destination,
        namespace_path(context.namespace, "maps", entry.resource_id),
    )
    return manifest


def prepare_corpus(
    context: BuildContext, entries: list[ResourceEntry]
) -> tuple[SharedFile, ...]:
    """Compile every selected map, run both pass chains once, return shared files."""
    state = context.corpus.setdefault(CORPUS_KEY, {})
    workspace = state["workspace"]
    source_root = workspace / "source"
    source_root.mkdir(parents=True, exist_ok=True)
    diagnostics: dict[str, Any] = {}
    timings: list[dict[str, Any]] = []
    timing_path = workspace / "timings.json"
    for entry in entries:
        destination = source_root / entry.resource_id
        destination.mkdir(parents=True)
        with _timing(timing_path, timings, "compile", kind="compile", resource=entry.resource_id):
            diagnostics[entry.resource_id] = _compile(context, entry, destination)
    state["diagnostics"] = diagnostics

    shared = {
        "godot": context.toolchain.command("godot"),
        "assets_dir": context.paths.assets_dir,
        "debug_snapshots": context.debug_json,
    }
    optimized = workspace / "optimized"
    with _timing(timing_path, timings, "optimize", kind="corpus"):
        map_passes.run(source_root, optimized, max_zoom=MAX_ZOOM, **shared)
    refined = workspace / "refined"
    with _timing(timing_path, timings, "refine", kind="corpus"):
        refine_passes.run(
            source_root,
            refined,
            input_dir=optimized,
            tile_limit=TILE_LIMIT_SIZE if context.profile == SIZE_PROFILE else TILE_LIMIT,
            checkpoints=False,
            **shared,
        )
    produced = refined / "project" / context.namespace.removeprefix("res://") / "maps"
    if not produced.is_dir():
        raise ConversionError("Map passes produced no refined corpus.")
    state["produced"] = produced
    # Refinement's final import barrier makes this whole corpus ready to save.
    # Keep cross-map symbols and shared pages in place for every isolated save.
    state["project"] = refined / "project"

    files: list[SharedFile] = []
    for directory in SHARED_DIRECTORIES:
        folder = produced / directory
        if not folder.is_dir():
            continue
        for path in sorted(folder.rglob("*")):
            # `.import` sidecars belong to the throwaway project, never delivery.
            if path.is_file() and path.suffix != ".import":
                relative = f"maps/{directory}/{path.relative_to(folder).as_posix()}"
                files.append(SharedFile(path, relative))
    return tuple(files)


def _stage_corpus_map(
    context: BuildContext, entry: ResourceEntry, staging: Path
) -> dict[str, Any]:
    """Copy one map's optimized corpus output into staging."""
    state = context.corpus.get(CORPUS_KEY) or {}
    produced = (state.get("produced") or Path()) / entry.resource_id
    if not produced.is_dir():
        raise ConversionError(f"No optimized corpus output for {entry.resource_id}.")
    for path in sorted(produced.rglob("*")):
        if not path.is_file() or path.suffix == ".import":
            continue
        target = staging / path.relative_to(produced)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
    return (state.get("diagnostics") or {}).get(entry.resource_id, {})


def convert(context: BuildContext, entry: ResourceEntry, staging: Path) -> ConversionResult:
    resource_dir = namespace_path(context.namespace, "maps", entry.resource_id)
    manifest = _stage_corpus_map(context, entry, staging)

    # Only the engine can serialise the compressed binary scene. Reuse the
    # imported corpus project, with a separate save process for each map.
    state = context.corpus.get(CORPUS_KEY) or {}
    project = state.get("project")
    if project is None or not project.is_dir():
        raise ConversionError("No imported map corpus project is available.")
    produced = project / resource_dir.removeprefix("res://") / COMPRESSED_SCENE_NAME
    timing_path = context.paths.intermediate_dir / "maps" / entry.resource_id / "timings.json"
    with _timing(timing_path, [], "scene-save", kind="godot", operation="save"):
        save_compressed_scene(
            context.toolchain.command("godot"),
            project,
            f"{resource_dir}/{EDITABLE_SCENE_NAME}",
            f"{resource_dir}/{COMPRESSED_SCENE_NAME}",
        )
        if not produced.is_file():
            raise ConversionError(f"Godot did not produce {produced}.")
        shutil.copyfile(produced, staging / COMPRESSED_SCENE_NAME)

    deliverable: list[StagedFile] = []
    intermediate: list[StagedFile] = []
    for path in sorted(staging.rglob("*")):
        if not path.is_file() or path.suffix == ".import":
            continue
        name = path.relative_to(staging).as_posix()
        if name == COMPRESSED_SCENE_NAME or name.startswith(DELIVERED_DIRECTORY):
            deliverable.append(StagedFile(name, f"maps/{entry.resource_id}/{name}"))
        else:
            intermediate.append(StagedFile(name, f"maps/{entry.resource_id}/{name}"))
    diagnostics = dict(manifest.get("diagnostics", {}))
    diagnostics["clip_rect"] = manifest.get("clip_rect")
    return ConversionResult(tuple(deliverable), tuple(intermediate), diagnostics)


def render_catalog(
    context: BuildContext,
    rows: list[CatalogRow],
    previous: bytes | None = None,
    keep: set[str] | None = None,
) -> bytes:
    merged: dict[str, dict[str, Any]] = {}
    if previous:
        try:
            document = json.loads(previous.decode("utf-8"))
            for entry in document.get("entries", []):
                if keeps_previous_entry(str(entry["id"]), rows, keep):
                    merged[str(entry["id"])] = entry
        except (UnicodeDecodeError, ValueError, KeyError, TypeError):
            merged = {}
    for row in sorted(rows, key=lambda item: (item.entry.projection["index"], item.entry.resource_id)):
        if row.status == "error":
            continue
        projection = row.entry.projection
        entry: dict[str, Any] = {
            "id": projection["id"],
            "name": projection["name"],
            "index": projection["index"],
            "scene": namespace_path(
                context.namespace, "maps", row.entry.resource_id, COMPRESSED_SCENE_NAME
            ),
            # Consumers filter on this documented value; `ok` and `reused` are
            # both successful conversions.
            "status": "success",
        }
        if "need_lev" in projection:
            entry["need_lev"] = projection["need_lev"]
        if row.diagnostics.get("clip_rect"):
            entry["clip_rect"] = row.diagnostics["clip_rect"]
        merged[str(entry["id"])] = entry
    entries = sorted(
        merged.values(), key=lambda item: (int(item.get("index", 0)), str(item.get("id", "")))
    )
    document = {"version": 1, "entries": entries}
    return json.dumps(
        document, ensure_ascii=False, separators=(",", ":"), sort_keys=True
    ).encode("utf-8")


register(
    Recipe(
        name="maps",
        select=map_entries,
        # `resvg` is required only when a map actually has baked effect groups;
        # `write_map` then fails with an actionable message naming resvg.
        required_tools=("godot",),
        supported_profiles=("rendering", SIZE_PROFILE),
        # The refinement emits shared `maps/atlases/` and `maps/tiles/` pages
        # that span several maps, so every profile stages the whole corpus
        # before converting any single map.
        corpus_profiles=("rendering", SIZE_PROFILE),
        prepare_corpus=prepare_corpus,
        conversion_options=conversion_options,
        convert=convert,
        catalog_path="maps/catalog.json",
        render_catalog=render_catalog,
    )
)
