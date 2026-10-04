"""Explicit Godot resource namespace for delivered artifacts.

Exporters never discover a surrounding `project.godot`. Callers pass the
`res://` directory the generated resource will occupy, and the delivered tree
is always rooted at `ROOT_NAMESPACE` so downstream projects can copy it in
verbatim.
"""

from pathlib import PurePosixPath

from framewright.core.errors import ConversionError

ROOT_NAMESPACE = "res://framewright"


def namespace_path(namespace: str, *parts: str) -> str:
    """Join a `res://` namespace with child path segments, rejecting traversal."""
    if not namespace.startswith("res://"):
        raise ConversionError(f"Godot namespace {namespace!r} must start with 'res://'.")
    segments: list[str] = []
    for part in parts:
        text = part.strip("/")
        if not text:
            continue
        if ".." in PurePosixPath(text).parts:
            raise ConversionError(f"Namespace path segment {part!r} may not traverse upwards.")
        segments.append(text)
    return "/".join((namespace.rstrip("/"), *segments)) if segments else namespace.rstrip("/")


__all__ = ["ROOT_NAMESPACE", "namespace_path"]
