"""Manifest-driven build orchestration: select, convert, publish, record.

Output is published through staging so a failed conversion never destroys the
previous valid artifact, and cleanup removes only converter-owned files.
"""

import json
import shutil
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import framewright
from framewright.core.errors import ConversionError
from framewright.exporters.runtime_package import runtime_files

from ..manifest import ResourceEntry, load_manifest, select_entries
from ..recipes import CatalogRow, Recipe
from ..recipes import get as get_recipe
from ..recipes import names as recipe_names
from .context import BuildContext, BuildPaths
from .delivery import load_owned, write_owned
from .provenance import (
    ConversionRecord,
    content_fingerprint,
    fingerprint,
    load_record,
    record_is_current,
    relative_display,
    sha256_bytes,
    sha256_file,
    write_record,
)
from .staging import install_file, publish_directory, remove_owned, staging_directory
from .tools import Toolchain, find, preflight

#: Tools whose versions are recorded when present but never required.
OPTIONAL_TOOLS = ("godot", "resvg")

#: Root of the installed application package; its bytes drive every conversion.
APPLICATION_ROOT = Path(__file__).resolve().parents[1]

STATUS_OK = "ok"
STATUS_REUSED = "reused"
STATUS_ERROR = "error"


@dataclass
class Outcome:
    """The result of one resource conversion attempt."""

    recipe: str
    resource: str
    status: str
    deliverable: dict[str, str] = field(default_factory=dict)
    diagnostics: dict[str, Any] = field(default_factory=dict)
    error: str | None = None


def _write_json(path: Path, value: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = json.dumps(value, ensure_ascii=False, indent=2, sort_keys=True) + "\n"
    path.write_text(payload, encoding="utf-8")


def _install_bytes(payload: bytes, destination: Path) -> None:
    """Write ``payload`` only when it differs, keeping repeat builds idle."""
    if destination.is_file() and destination.read_bytes() == payload:
        return
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_bytes(payload)


def compiler_content_fingerprint() -> str:
    """Fingerprint the reusable compiler source that produces the artifacts."""
    return content_fingerprint(Path(framewright.__file__).resolve().parent)


def application_content_fingerprint() -> str:
    """Fingerprint the application source that drives every recipe."""
    return content_fingerprint(APPLICATION_ROOT)


def resource_fingerprints(
    context: BuildContext, recipe: Recipe, entry: ResourceEntry, consumed: dict[str, str]
) -> tuple[dict[str, Any], str, str, str]:
    """Return ``(options, artwork, catalog, build)`` fingerprints for a resource.

    Artwork and catalog are separate so a manifest-only change (for example a
    map name) refreshes the catalog without recompiling artwork.
    """
    options: dict[str, Any] = dict(recipe.conversion_options(context))
    options["sprite_frame_rates"] = list(
        (context.sprite_frame_rates or {}).get(entry.resource_id, [])
    )
    shared = (context.corpus.get(recipe.name) or {}).get("shared") or {}
    artwork = fingerprint(
        {
            "consumed": consumed,
            "options": options,
            "shared": sorted(shared.items()),
            "application": context.application_fingerprint,
            "compiler": context.compiler_fingerprint,
            "runtime": context.runtime_fingerprint,
        }
    )
    catalog = fingerprint(entry.projection)
    build = fingerprint(
        {
            "artwork": artwork,
            "toolchain": context.toolchain.versions(),
        }
    )
    return options, artwork, catalog, build


def _failure(context: BuildContext, recipe: Recipe, entry: ResourceEntry, message: str) -> Outcome:
    print(f"FAILED  {recipe.name}/{entry.resource_id}: {message}", file=sys.stderr)
    _write_json(
        context.paths.failures_dir / recipe.name / f"{entry.resource_id}.json",
        {"recipe": recipe.name, "resource": entry.resource_id, "error": message},
    )
    return Outcome(recipe.name, entry.resource_id, STATUS_ERROR, error=message)


def _clear_failure(context: BuildContext, recipe: Recipe, entry: ResourceEntry) -> None:
    path = context.paths.failures_dir / recipe.name / f"{entry.resource_id}.json"
    path.unlink(missing_ok=True)


def _corpus_failure(context: BuildContext, recipe: Recipe, message: str) -> None:
    """Record one recipe's corpus-stage failure.

    A corpus stage runs before any resource converts, so the failure is
    attached to the stage rather than to an arbitrary selected resource.
    """
    print(f"FAILED  {recipe.name}/_corpus: {message}", file=sys.stderr)
    _write_json(
        context.paths.failures_dir / recipe.name / "_corpus.json",
        {"recipe": recipe.name, "resource": "_corpus", "error": message},
    )


def _clear_corpus_failure(context: BuildContext, recipe: Recipe) -> None:
    path = context.paths.failures_dir / recipe.name / "_corpus.json"
    path.unlink(missing_ok=True)


def _publish_corpus_reports(
    context: BuildContext, recipe: Recipe, workspace: Path, debug_json: bool
) -> None:
    """Keep the pass reports the corpus stage wrote inside its scratch space.

    Each stage keeps its own directory, and the refinement's final
    ``report.json`` and ``assets.json`` are also copied to the top level because
    the playground mirrors those two names for inspection.
    """
    target = context.paths.intermediate_dir / recipe.name / "_corpus"
    for stage in ("optimized", "refined"):
        source = workspace / stage
        if not source.is_dir():
            continue
        for name in ("report.json", "assets.json", "timings.json"):
            report = source / name
            if report.is_file():
                _install_bytes(report.read_bytes(), target / stage / name)
        pixels = source / "pixels"
        if debug_json and pixels.is_dir():
            for path in sorted(pixels.rglob("*")):
                if path.is_file():
                    _install_bytes(
                        path.read_bytes(),
                        target / stage / "pixels" / path.relative_to(pixels).as_posix(),
                    )
    for name in ("report.json", "assets.json"):
        final = workspace / "refined" / name
        if final.is_file():
            _install_bytes(final.read_bytes(), target / name)
    timings = workspace / "timings.json"
    if timings.is_file():
        _install_bytes(timings.read_bytes(), target / "timings.json")


def _publish_resource(
    context: BuildContext, recipe: Recipe, entry: ResourceEntry, staging: Path, result: Any
) -> dict[str, str]:
    """Publish one resource's delivered subtree as a single atomic bundle.

    The previous bundle survives until the new one is fully staged and renamed
    into place, so a conversion that fails halfway never leaves a resource
    holding a mix of old and new files.
    """
    root = f"{recipe.name}/{entry.resource_id}"
    prefix = f"{root}/"
    delivered: dict[str, str] = {}
    with staging_directory(
        context.paths.staging_root, f"{recipe.name}-{entry.resource_id}-bundle"
    ) as bundle:
        for staged in result.deliverable:
            relative = staged.relative
            if not relative.startswith(prefix):
                raise ConversionError(
                    f"{recipe.name}/{entry.resource_id} delivers {relative!r} "
                    f"outside {root!r}."
                )
            target = bundle / relative[len(prefix) :]
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(staging / staged.staged, target)
            delivered[relative] = sha256_file(target)
        publish_directory(bundle, context.paths.delivery_root / root)
    return delivered


def _publish_intermediate(
    context: BuildContext, recipe: Recipe, entry: ResourceEntry, staging: Path, result: Any
) -> None:
    target = context.paths.intermediate_dir / recipe.name / entry.resource_id
    with staging_directory(
        context.paths.staging_root, f"{recipe.name}-{entry.resource_id}-readable"
    ) as readable:
        for staged in result.intermediate:
            destination = readable / Path(staged.relative).name
            shutil.copyfile(staging / staged.staged, destination)
        publish_directory(readable, target)


def _reusable_record(
    context: BuildContext, recipe: Recipe, entry: ResourceEntry
) -> ConversionRecord | None:
    """Return the record that lets ``entry`` be reused, or ``None``.

    The decision reads the same fingerprints and delivered files a conversion
    would produce, so a caller can ask before paying for work the reuse skips.
    """
    source = context.paths.source_path(entry.resource_id)
    if not source.is_file():
        return None
    existing = load_record(
        context.paths.records_dir / recipe.name / f"{entry.resource_id}.json"
    )
    if existing is None:
        return None
    consumed = {"swf": sha256_file(source)}
    _, artwork, _, build = resource_fingerprints(context, recipe, entry, consumed)
    if existing.artwork_fingerprint != artwork or existing.build_fingerprint != build:
        return None
    if not record_is_current(existing, context.paths.delivery_root):
        return None
    return existing


def _convert_resource(
    context: BuildContext, recipe: Recipe, entry: ResourceEntry, force: bool
) -> Outcome:
    paths = context.paths
    record_path = paths.records_dir / recipe.name / f"{entry.resource_id}.json"
    source = paths.source_path(entry.resource_id)
    if not source.is_file():
        return _failure(
            context, recipe, entry, f"Source SWF is missing: {relative_display(source, paths.assets_dir)}"
        )

    if not force:
        existing = _reusable_record(context, recipe, entry)
        if existing is not None:
            # A resource that is reused is not failing, whatever an earlier run
            # left behind in the failure directory.
            _clear_failure(context, recipe, entry)
            print(f"REUSED  {recipe.name}/{entry.resource_id}")
            return Outcome(
                recipe.name, entry.resource_id, STATUS_REUSED, dict(existing.files), dict(existing.diagnostics)
            )

    consumed = {"swf": sha256_file(source)}
    options, artwork, catalog, build = resource_fingerprints(context, recipe, entry, consumed)
    try:
        with staging_directory(paths.staging_root, f"{recipe.name}-{entry.resource_id}") as staging:
            result = recipe.convert(context, entry, staging)
            # The delivered bundle is published before the record, so a failure
            # leaves the previous files and the previous record untouched.
            deliverable = _publish_resource(context, recipe, entry, staging, result)
            _publish_intermediate(context, recipe, entry, staging, result)
        write_record(
            record_path,
            ConversionRecord(
                recipe=recipe.name,
                resource=entry.resource_id,
                artwork_fingerprint=artwork,
                catalog_fingerprint=catalog,
                build_fingerprint=build,
                options=options,
                consumed=consumed,
                files=deliverable,
                diagnostics=result.diagnostics,
                toolchain=context.toolchain.versions(),
            ),
        )
        _clear_failure(context, recipe, entry)
        print(f"OK      {recipe.name}/{entry.resource_id}: {len(deliverable)} file(s)")
        return Outcome(recipe.name, entry.resource_id, STATUS_OK, deliverable, result.diagnostics)
    except Exception as error:  # noqa: BLE001 - one bad resource must not stop the build.
        return _failure(context, recipe, entry, f"{type(error).__name__}: {error}")


def _corpus_identity(
    context: BuildContext, recipe: Recipe, selected: list[ResourceEntry]
) -> str:
    """Fingerprint every input the corpus stage's shared output depends on.

    The pass chains run before the per-resource reuse decision, so the stage
    records this identity to let a later build tell whether the pages it
    produced can still be adopted as they stand.
    """
    return fingerprint(
        {
            "options": dict(recipe.conversion_options(context)),
            "compiler": context.compiler_fingerprint,
            "application": context.application_fingerprint,
            "runtime": context.runtime_fingerprint,
            "toolchain": context.toolchain.versions(),
            "sources": sorted(
                (
                    entry.resource_id,
                    sha256_file(context.paths.source_path(entry.resource_id)),
                )
                for entry in selected
            ),
        }
    )


def _adopt_cached_corpus(
    context: BuildContext,
    recipe: Recipe,
    selected: list[ResourceEntry],
    delivered_root: Path,
    identity: str,
) -> ConversionRecord | None:
    """Adopt the recorded corpus stage when the passes would reproduce it.

    On success the recorded shared files land in the build context, so the
    per-resource fingerprints see exactly what the recorded resources were built
    against. A stage is only adoptable when every selected resource is reusable:
    a resource that must convert needs the corpus output the passes stage, and
    the pass chains are the only thing that can produce it.
    """
    if context.debug_json:
        # The readable pixel dumps exist because a pass run wrote them.
        return None
    existing = load_record(context.paths.records_dir / recipe.name / "_shared.json")
    if existing is None or existing.consumed.get("corpus") != identity:
        return None
    stage = existing.consumed.get("stage")
    if not isinstance(stage, dict):
        # A record without the produced set cannot reproduce the fingerprints.
        return None
    for relative, digest in existing.files.items():
        path = delivered_root / relative
        if not path.is_file() or sha256_file(path) != digest:
            return None
    context.corpus[recipe.name] = {"shared": dict(stage)}
    if any(_reusable_record(context, recipe, entry) is None for entry in selected):
        return None
    return existing


def require_profiles(recipes: list[Recipe], profile: str) -> None:
    """Fail when a selected recipe does not implement the requested profile."""
    unsupported = [
        recipe.name for recipe in recipes if profile not in recipe.supported_profiles
    ]
    if unsupported:
        raise ConversionError(
            f"profile {profile!r} is not implemented for: {', '.join(unsupported)}"
        )


def _run_recipe(
    context: BuildContext,
    recipe: Recipe,
    selected: list[ResourceEntry],
    force: bool,
    outcomes: list[Outcome],
) -> list[CatalogRow]:
    """Convert every selected resource of one recipe."""
    rows: list[CatalogRow] = []
    for entry in selected:
        outcome = _convert_resource(context, recipe, entry, force)
        outcomes.append(outcome)
        rows.append(CatalogRow(entry, outcome.status, outcome.deliverable, outcome.diagnostics))
    return rows


def _write_shared_record(
    context: BuildContext,
    recipe: Recipe,
    files: dict[str, str],
    stage: dict[str, str],
    corpus_identity: str,
) -> None:
    """Record a corpus stage: everything it owns and what it produced.

    ``files`` is what the recipe owns in the delivery (a restricted build keeps
    the previous files too), while ``stage`` is the set the pass chains produced
    and the per-resource fingerprints were built against.
    """
    options = dict(recipe.conversion_options(context))
    write_record(
        context.paths.records_dir / recipe.name / "_shared.json",
        ConversionRecord(
            recipe=recipe.name,
            resource="_shared",
            artwork_fingerprint=fingerprint(
                {"options": options, "compiler": context.compiler_fingerprint}
            ),
            catalog_fingerprint=fingerprint(sorted(files)),
            build_fingerprint=fingerprint(
                {"shared": sorted(files.items()), "toolchain": context.toolchain.versions()}
            ),
            options=options,
            consumed={"corpus": corpus_identity, "stage": stage},
            files=files,
            diagnostics={"shared_files": len(files)},
            toolchain=context.toolchain.versions(),
        ),
    )


def _publish_shared(
    context: BuildContext,
    recipe: Recipe,
    shared: Any,
    delivered_root: Path,
    *,
    keep_previous: bool,
    corpus_identity: str,
) -> list[str]:
    """Install corpus-level files and record their provenance.

    A restricted build leaves the pages the resources it did not consider still
    reference in place, so its record keeps the entries the previous build
    recorded rather than stranding delivered files without provenance. `files`
    therefore covers everything the recipe owns, while `consumed["stage"]` holds
    the files this stage produced: the per-resource fingerprints are built
    against that set, so an unchanged stage can be adopted without re-running
    the passes.
    """
    hashes: dict[str, str] = {}
    stage: dict[str, str] = {}
    record_path = context.paths.records_dir / recipe.name / "_shared.json"
    if keep_previous:
        previous = load_record(record_path)
        if previous is not None:
            hashes.update(previous.files)
    produced = 0
    for item in shared:
        install_file(item.source, delivered_root / item.relative)
        digest = sha256_file(item.source)
        hashes[item.relative] = digest
        stage[item.relative] = digest
        produced += 1
    _write_shared_record(context, recipe, hashes, stage, corpus_identity)
    print(f"Shared {produced} corpus file(s) for {recipe.name} ({len(hashes)} recorded).")
    return sorted(hashes)


def _write_catalog_record(context: BuildContext, recipe: Recipe, catalogue: Path) -> None:
    """Record the delivered catalog so verification covers it too."""
    options = dict(recipe.conversion_options(context))
    files = {recipe.catalog_path: sha256_file(catalogue)}
    write_record(
        context.paths.records_dir / recipe.name / "_catalog.json",
        ConversionRecord(
            recipe=recipe.name,
            resource="_catalog",
            artwork_fingerprint=fingerprint(
                {
                    "options": options,
                    "compiler": context.compiler_fingerprint,
                    "runtime": context.runtime_fingerprint,
                }
            ),
            catalog_fingerprint=fingerprint(files),
            build_fingerprint=fingerprint(
                {"files": sorted(files.items()), "toolchain": context.toolchain.versions()}
            ),
            options=options,
            consumed={},
            files=files,
            diagnostics={"catalog": recipe.catalog_path},
            toolchain=context.toolchain.versions(),
        ),
    )


def _write_runtime_record(context: BuildContext, payloads: dict[str, bytes]) -> None:
    """Record the delivered runtime layer, which belongs to no single recipe."""
    write_record(
        context.paths.records_dir / "_runtime.json",
        ConversionRecord(
            recipe="_runtime",
            resource="_runtime",
            artwork_fingerprint=context.runtime_fingerprint,
            catalog_fingerprint=fingerprint({}),
            build_fingerprint=fingerprint({}),
            options={},
            consumed={},
            files={
                relative: sha256_bytes(payload) for relative, payload in payloads.items()
            },
            diagnostics={"files": len(payloads)},
        ),
    )


def _prune_records(
    records_dir: Path, recipes: list[Recipe], recipe_owned: dict[str, set[str]]
) -> None:
    """Drop the records of resources a recipe no longer owns.

    A record outliving its resource would make verification demand a delivered
    file the manifest no longer selects.
    """
    for recipe in recipes:
        directory = records_dir / recipe.name
        if not directory.is_dir():
            continue
        owned = {
            relative.split("/", 2)[1]
            for relative in recipe_owned.get(recipe.name, set())
            if relative.count("/") >= 1
        }
        for path in sorted(directory.glob("*.json")):
            if path.stem.startswith("_") or path.stem in owned:
                continue
            path.unlink()


def _selected_recipes(kind: str) -> list[Recipe]:
    names = recipe_names() if kind == "all" else [kind]
    return [get_recipe(name) for name in names]


def run_build(
    kind: str,
    paths: BuildPaths,
    *,
    only: list[str] | None = None,
    force: bool = False,
    debug_json: bool = False,
    profile: str = "rendering",
    sprite_frame_rates: dict[str, list[str]] | None = None,
) -> int:
    """Run the requested recipes and publish one delivered ``framewright/`` tree."""
    try:
        manifest = load_manifest(paths.manifest)
        recipes = _selected_recipes(kind)
        require_profiles(recipes, profile)
        toolchain = preflight(
            [tool for recipe in recipes for tool in recipe.required_tools]
        )
    except (ConversionError, KeyError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2

    probed = {name: find(name) for name in OPTIONAL_TOOLS}
    probed.update(toolchain.tools)
    toolchain = Toolchain(probed)

    runtime_payloads = runtime_files()
    context = BuildContext(
        paths=paths,
        toolchain=toolchain,
        compiler_fingerprint=compiler_content_fingerprint(),
        runtime_fingerprint=fingerprint(
            {name: sha256_bytes(payload) for name, payload in runtime_payloads.items()}
        ),
        application_fingerprint=application_content_fingerprint(),
        profile=profile,
        debug_json=debug_json,
        sprite_frame_rates=sprite_frame_rates,
    )

    previous = load_owned(paths.intermediate_dir)
    recipe_owned: dict[str, set[str]] = {
        name: set(files) for name, files in previous["recipes"].items()
    }

    delivered_root = paths.delivery_root
    delivered_root.mkdir(parents=True, exist_ok=True)
    for relative, payload in runtime_payloads.items():
        _install_bytes(payload, delivered_root / relative)
    _write_runtime_record(context, runtime_payloads)

    outcomes: list[Outcome] = []
    for recipe in recipes:
        try:
            entries = recipe.select(manifest)
        except ConversionError as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        selected, unknown = select_entries(entries, only)
        if unknown:
            print(
                f"error: unknown --only values for {recipe.name}: {', '.join(sorted(unknown))}",
                file=sys.stderr,
            )
            return 2
        produced: set[str] = set()
        previous_owned = previous["recipes"].get(recipe.name, set())
        corpus = (
            recipe.prepare_corpus is not None
            and profile in recipe.corpus_profiles
            and bool(selected)
        )
        if corpus:
            identity = _corpus_identity(context, recipe, selected)
            cached = (
                None
                if force
                else _adopt_cached_corpus(
                    context, recipe, selected, delivered_root, identity
                )
            )
            if cached is not None:
                # Nothing that shapes the shared pages changed and every selected
                # resource is reusable, so the pass chains would only reproduce
                # the recorded pages: adopt them instead of paying for them.
                stage = dict(cached.consumed["stage"])
                files = (dict(cached.files) | stage) if only else stage
                print(f"REUSED  {recipe.name}/_corpus: {len(stage)} shared file(s)")
                _clear_corpus_failure(context, recipe)
                # Refresh the record so it owns exactly what stays delivered.
                _write_shared_record(context, recipe, files, stage, identity)
                rows = _run_recipe(context, recipe, selected, force, outcomes)
                produced.update(files)
            else:
                # A corpus profile stages every resource once so the passes can
                # emit pages and tiles shared by several of them.
                with staging_directory(
                    paths.staging_root, f"corpus-{recipe.name}"
                ) as workspace:
                    context.corpus[recipe.name] = {"workspace": workspace}
                    try:
                        shared = recipe.prepare_corpus(context, selected)
                    except Exception as error:  # noqa: BLE001 - one bad corpus must not stop the build.
                        message = f"{type(error).__name__}: {error}"
                        _corpus_failure(context, recipe, message)
                        _publish_corpus_reports(context, recipe, workspace, debug_json)
                        shared = ()
                        # The stage produced nothing, so every file the previous
                        # build owned — including the corpus-shared pages each map
                        # scene references — must stay owned and delivered.
                        produced.update(previous_owned)
                        rows = []
                        for entry in selected:
                            outcomes.append(
                                Outcome(recipe.name, entry.resource_id, STATUS_ERROR, error=message)
                            )
                            rows.append(CatalogRow(entry, STATUS_ERROR, {}, {}))
                    else:
                        _clear_corpus_failure(context, recipe)
                        # The per-resource artwork fingerprint covers the corpus
                        # files, so record them before any resource converts.
                        context.corpus[recipe.name]["shared"] = {
                            item.relative: sha256_file(item.source) for item in shared
                        }
                        _publish_corpus_reports(context, recipe, workspace, debug_json)
                        rows = _run_recipe(context, recipe, selected, force, outcomes)
                        produced.update(
                            _publish_shared(
                                context,
                                recipe,
                                shared,
                                delivered_root,
                                keep_previous=bool(only),
                                corpus_identity=identity,
                            )
                        )
        else:
            rows = _run_recipe(context, recipe, selected, force, outcomes)
        for row in rows:
            if row.status != STATUS_ERROR:
                produced.update(row.files)
        failed_ids = {row.entry.resource_id for row in rows if row.status == STATUS_ERROR}
        for relative in previous_owned:
            # A failed resource keeps every file the previous build delivered,
            # so one broken source never deletes a valid asset.
            if any(
                relative.startswith(f"{recipe.name}/{resource_id}/")
                for resource_id in failed_ids
            ):
                produced.add(relative)
        catalogue = delivered_root / recipe.catalog_path
        previous_catalog = catalogue.read_bytes() if catalogue.is_file() else None
        _install_bytes(
            recipe.render_catalog(
                context, rows, previous_catalog, None if only else failed_ids
            ),
            catalogue,
        )
        produced.add(recipe.catalog_path)
        _write_catalog_record(context, recipe, catalogue)
        # A restricted build merges into the recipe's recorded ownership so it
        # never prunes resources it did not consider.
        if only:
            recipe_owned[recipe.name] = recipe_owned.get(recipe.name, set()) | produced
        else:
            recipe_owned[recipe.name] = produced

    owned_now = set(runtime_payloads) | set().union(*recipe_owned.values())
    previously_owned = set(previous["runtime"]) | set().union(*previous["recipes"].values())
    removed = remove_owned(delivered_root, previously_owned - owned_now)
    write_owned(paths.intermediate_dir, set(runtime_payloads), recipe_owned)
    _prune_records(paths.records_dir, recipes, recipe_owned)

    failures = [outcome for outcome in outcomes if outcome.status == STATUS_ERROR]
    counts: dict[str, int] = {}
    for outcome in outcomes:
        counts[outcome.status] = counts.get(outcome.status, 0) + 1
    summary = ", ".join(f"{counts[status]} {status}" for status in sorted(counts))
    print(f"Build complete: {len(outcomes)} resource(s); {summary or 'nothing selected'}.")
    if removed:
        print(f"Removed {len(removed)} obsolete converter-owned file(s).")
    if failures:
        print(
            "Failures: " + ", ".join(f"{outcome.recipe}/{outcome.resource}" for outcome in failures),
            file=sys.stderr,
        )
    return 1 if failures else 0


__all__ = [
    "APPLICATION_ROOT",
    "Outcome",
    "application_content_fingerprint",
    "compiler_content_fingerprint",
    "require_profiles",
    "resource_fingerprints",
    "run_build",
]
