"""Canonical names and paths for generated SWF runtime assets."""

from pathlib import Path

ANIMATION_ARCHIVE_NAME = "animation.zip"
ANIMATION_MEMBER_NAME = "animation.json"
ATLAS_NAME_TEMPLATE = "atlas_{page}.svg"
CATALOG_ARCHIVE_NAME = "catalog.zip"
CATALOG_MEMBER_NAME = "manifest.json"
CONVERSION_DIAGNOSTICS_NAME = "conversion_diagnostics.json"
BATCH_DIAGNOSTICS_NAME = "batch_diagnostics.json"
DEBUG_ANIMATION_NAME = "animation_debug.json"
HASH_MANIFEST_NAME = "GENERATED_ASSET_HASHES.sha256"


def atlas_name(page: int) -> str:
    return ATLAS_NAME_TEMPLATE.format(page=page)


def animation_path(bundle_dir: Path) -> Path:
    return bundle_dir / ANIMATION_ARCHIVE_NAME


def conversion_diagnostics_path(bundle_dir: Path) -> Path:
    return bundle_dir / CONVERSION_DIAGNOSTICS_NAME


def catalog_path(output_dir: Path) -> Path:
    return output_dir / CATALOG_ARCHIVE_NAME


def batch_diagnostics_path(output_dir: Path) -> Path:
    return output_dir / BATCH_DIAGNOSTICS_NAME
