"""Explicit recipe registry.

A recipe declares its input selection, its effective manifest projection, its
conversion options, its conversion pipeline, and how its delivered catalog is
rendered. Nothing about a build is inferred from the filesystem layout.
"""

from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ..build.context import BuildContext
from ..manifest import ResourceEntry


@dataclass(frozen=True)
class StagedFile:
    """A file produced in staging and the delivered path it belongs at."""

    staged: str
    relative: str


@dataclass(frozen=True)
class SharedFile:
    """A file a recipe produces once for the whole corpus."""

    source: Path
    relative: str


@dataclass(frozen=True)
class ConversionResult:
    """What a recipe produced for one resource."""

    deliverable: tuple[StagedFile, ...]
    intermediate: tuple[StagedFile, ...]
    diagnostics: dict[str, Any]


@dataclass(frozen=True)
class CatalogRow:
    """One resource's contribution to its delivered catalog."""

    entry: ResourceEntry
    status: str
    files: dict[str, str]
    diagnostics: dict[str, Any]


@dataclass(frozen=True)
class Recipe:
    """A named, self-contained conversion pipeline."""

    name: str
    select: Callable[[dict[str, Any]], list[ResourceEntry]]
    required_tools: tuple[str, ...]
    supported_profiles: tuple[str, ...]
    conversion_options: Callable[[BuildContext], dict[str, Any]]
    convert: Callable[[BuildContext, ResourceEntry, Path], ConversionResult]
    catalog_path: str
    #: Render the delivered catalog, merging the previously delivered one so a
    #: restricted build keeps every entry it did not consider and a failure
    #: keeps the entry of every resource whose files stay in place.
    render_catalog: Callable[
        [BuildContext, list[CatalogRow], bytes | None, set[str] | None], bytes
    ]
    #: Profiles that need the whole corpus staged before conversion.
    corpus_profiles: tuple[str, ...] = ()
    #: Stage the corpus once and return the files it shares, or ``None``.
    prepare_corpus: Callable[[BuildContext, list[ResourceEntry]], tuple[SharedFile, ...]] | None = None


def keeps_previous_entry(
    identifier: str, rows: list[CatalogRow], keep: set[str] | None
) -> bool:
    """Whether a previously delivered catalog entry survives this build.

    With ``keep`` unset the build is restricted, so everything it did not
    consider survives. With ``keep`` set the build replaces the whole catalog
    and only the named resources — those that failed while their delivered
    files stay in place — keep their previous entry.
    """
    if keep is None:
        return all(row.entry.resource_id != identifier for row in rows)
    return identifier in keep


_REGISTRY: dict[str, Recipe] = {}


def register(recipe: Recipe) -> Recipe:
    if recipe.name in _REGISTRY:
        raise RuntimeError(f"Recipe {recipe.name!r} is already registered.")
    _REGISTRY[recipe.name] = recipe
    return recipe


def get(name: str) -> Recipe:
    if name not in _REGISTRY:
        raise KeyError(f"Unknown recipe {name!r}; expected one of {sorted(_REGISTRY)}.")
    return _REGISTRY[name]


def names() -> list[str]:
    """Registered recipe names, ordered by declaration order in RECIPE_ORDER."""
    return [name for name in RECIPE_ORDER if name in _REGISTRY]


#: Declaration order used by the ``all`` build kind.
RECIPE_ORDER = ("maps", "monsters")

from . import maps, monsters

__all__ = [
    "RECIPE_ORDER",
    "CatalogRow",
    "ConversionResult",
    "Recipe",
    "SharedFile",
    "StagedFile",
    "get",
    "keeps_previous_entry",
    "maps",
    "monsters",
    "names",
    "register",
]
