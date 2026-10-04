"""Tool preflight and version capture for build fingerprints."""

import shutil
import subprocess
from collections.abc import Sequence
from dataclasses import dataclass

from framewright.core.errors import ConversionError

#: Actionable installation hint per externally required tool.
INSTALL_HINTS = {
    "godot": "install Godot 4.7 and put `godot` on PATH",
    "resvg": "install resvg and put `resvg` on PATH (for example `brew install resvg`)",
}


@dataclass(frozen=True)
class Tool:
    """A located external command and the version it reports."""

    name: str
    path: str | None
    version: str | None

    @property
    def available(self) -> bool:
        return self.path is not None


@dataclass(frozen=True)
class Toolchain:
    """The external tools a build resolved, in stable name order."""

    tools: dict[str, Tool]

    def versions(self) -> dict[str, str | None]:
        return {name: tool.version for name, tool in sorted(self.tools.items())}

    def command(self, name: str) -> str:
        """Return the resolved path of a required tool, or fail with a clear message."""
        tool = self.tools.get(name)
        if tool is None or tool.path is None:
            raise ConversionError(f"{name} is required for this build and was not found on PATH.")
        return tool.path


def _version(command: str) -> str | None:
    try:
        result = subprocess.run(
            [command, "--version"], capture_output=True, text=True, timeout=60, check=False
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if result.returncode:
        return None
    text = (result.stdout or result.stderr).strip()
    return text.splitlines()[0] if text else None


def find(name: str) -> Tool:
    path = shutil.which(name)
    return Tool(name, path, _version(path) if path else None)


def preflight(names: Sequence[str]) -> Toolchain:
    """Locate every named tool, failing with an actionable message if any is missing."""
    tools = {name: find(name) for name in sorted(set(names))}
    missing = [name for name, tool in sorted(tools.items()) if not tool.available]
    if missing:
        details = "; ".join(f"{name}: {INSTALL_HINTS.get(name, 'install it')}" for name in missing)
        raise ConversionError(f"Missing required tools for this build: {details}.")
    return Toolchain(tools)


__all__ = ["INSTALL_HINTS", "Tool", "Toolchain", "find", "preflight"]
