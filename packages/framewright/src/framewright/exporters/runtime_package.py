"""Access to the Godot runtime scripts, shaders, and build tools in this package.

The runtime layer is delivered to a downstream project; the tool scripts are
written only into a throwaway export project. Both ship as package data so an
installed wheel provides the same bytes as a checkout.
"""

from importlib.resources import files

#: Subdirectories that make up the delivered runtime layer.
RUNTIME_DIRECTORIES = ("scripts", "shaders")
#: Subdirectory holding build-time tool scripts, never delivered.
TOOL_DIRECTORY = "tools"


def _read(directory: str) -> dict[str, bytes]:
    root = files("framewright.runtime")
    return {
        f"{directory}/{entry.name}": entry.read_bytes()
        for entry in sorted((root / directory).iterdir(), key=lambda item: item.name)
    }


def runtime_files() -> dict[str, bytes]:
    """Map a delivered-relative path to bytes for the packaged Godot runtime."""
    result: dict[str, bytes] = {}
    for directory in RUNTIME_DIRECTORIES:
        result.update(_read(directory))
    return result


def tool_files() -> dict[str, bytes]:
    """Map a project-relative path to bytes for the packaged build tool scripts."""
    return _read(TOOL_DIRECTORY)


__all__ = ["RUNTIME_DIRECTORIES", "TOOL_DIRECTORY", "runtime_files", "tool_files"]
