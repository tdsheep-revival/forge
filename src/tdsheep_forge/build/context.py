"""Explicit build paths and shared state for recipes."""

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from framewright.exporters.namespace import ROOT_NAMESPACE

from .tools import Toolchain, preflight


@dataclass(frozen=True)
class BuildPaths:
    """Resolved build locations; every path is explicit, never inferred."""

    assets_dir: Path
    manifest: Path
    delivery_dir: Path
    intermediate_dir: Path

    @classmethod
    def defaults(cls, working_directory: Path) -> BuildPaths:
        root = working_directory.resolve()
        return cls(
            assets_dir=root / "inputs" / "swf",
            manifest=root / "inputs" / "sys_config.json",
            delivery_dir=root / "outputs" / "delivered",
            intermediate_dir=root / "outputs" / "intermediate",
        )

    @property
    def delivery_root(self) -> Path:
        """The single self-contained tree downstream users copy."""
        return self.delivery_dir / "framewright"

    @property
    def records_dir(self) -> Path:
        return self.intermediate_dir / "records"

    @property
    def failures_dir(self) -> Path:
        return self.intermediate_dir / "failures"

    @property
    def staging_root(self) -> Path:
        return self.intermediate_dir / "staging"

    def source_path(self, resource_id: str) -> Path:
        return self.assets_dir / f"{resource_id}.swf"


@dataclass(frozen=True)
class BuildContext:
    """Everything a recipe needs, resolved once per build."""

    paths: BuildPaths
    toolchain: Toolchain
    compiler_fingerprint: str
    runtime_fingerprint: str
    #: Content fingerprint of the application source that drives the recipe.
    application_fingerprint: str = ""
    namespace: str = ROOT_NAMESPACE
    profile: str = "rendering"
    debug_json: bool = False
    sprite_frame_rates: dict[str, list[str]] | None = None
    #: Per-recipe scratch space for a corpus stage (workspace and its products).
    corpus: dict[str, Any] = field(default_factory=dict)


__all__ = ["BuildContext", "BuildPaths", "preflight"]
