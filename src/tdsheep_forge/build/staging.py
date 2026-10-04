"""Staged publication that preserves the previous valid artifact."""

import os
import shutil
import tempfile
import uuid
from collections.abc import Iterable, Iterator
from contextlib import contextmanager
from pathlib import Path

from framewright.core.errors import ConversionError


@contextmanager
def staging_directory(base: Path, name: str) -> Iterator[Path]:
    """Yield a private staging directory that is removed on exit."""
    base.mkdir(parents=True, exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix=f".{name}.staging-", dir=base))
    try:
        yield directory
    finally:
        if directory.exists():
            shutil.rmtree(directory, ignore_errors=True)


def publish_directory(staging: Path, destination: Path) -> None:
    """Install a staged directory, keeping the old one until the swap succeeds.

    Directory replacement is not one POSIX operation, so the destination is
    renamed aside first; a failure restores it and never leaves the previous
    valid artifact destroyed.
    """
    destination.parent.mkdir(parents=True, exist_ok=True)
    backup: Path | None = None
    if destination.exists() or destination.is_symlink():
        if destination.is_symlink() or not destination.is_dir():
            raise ConversionError(f"Refusing to replace non-directory {destination}.")
        backup = destination.with_name(f".{destination.name}.previous-{uuid.uuid4().hex}")
        destination.rename(backup)
    try:
        staging.rename(destination)
    except BaseException:
        if backup is not None and backup.exists() and not destination.exists():
            backup.rename(destination)
        raise
    if backup is not None:
        shutil.rmtree(backup)


def install_file(source: Path, destination: Path) -> None:
    """Atomically install one file, creating parents."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    temporary = destination.with_name(f".{destination.name}.tmp-{uuid.uuid4().hex}")
    try:
        temporary.write_bytes(source.read_bytes())
        os.replace(temporary, destination)
    finally:
        temporary.unlink(missing_ok=True)


def remove_owned(root: Path, relative_paths: Iterable[str]) -> list[str]:
    """Remove exactly the given converter-owned files, then prune empty dirs."""
    removed: list[str] = []
    directories: set[Path] = set()
    for relative in sorted(set(relative_paths)):
        path = root / relative
        if path.is_file():
            path.unlink()
            removed.append(relative)
        directories.update(path.parents)
    for directory in sorted(directories, key=lambda item: len(item.parts), reverse=True):
        if directory == root or not directory.is_dir():
            continue
        try:
            next(directory.iterdir())
        except StopIteration:
            directory.rmdir()
    return removed


__all__ = ["install_file", "publish_directory", "remove_owned", "staging_directory"]
