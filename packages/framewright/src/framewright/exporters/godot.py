"""Drive a throwaway Godot project for engine-only export steps.

Some exports — compressed binary scenes above all — can only be produced by the
engine. This module materialises a minimal project from the packaged runtime,
imports the staged resource, and runs the packaged tool script. Nothing is
discovered from the caller's checkout, and the workspace belongs to the caller.
"""

import json
import shutil
import subprocess
from pathlib import Path

from framewright.core.errors import ConversionError

from .namespace import ROOT_NAMESPACE
from .runtime_package import runtime_files, tool_files

PROJECT_CONFIG = """config_version=5

[application]

config/name="{name}"
config/features=PackedStringArray("4.7")

[rendering]

renderer/rendering_method="gl_compatibility"
renderer/rendering_method.mobile="gl_compatibility"
"""

SAVE_TOOL = "save_compressed_scene.gd"
JOB_NAME = "compress-job.json"


def write_project(project_dir: Path, name: str) -> None:
    """Create the minimal Godot project that owns one export workspace.

    The runtime layer lands under the canonical namespace, so a generated scene
    resolves `res://framewright/scripts/...`. The build tools stay at the project
    root because a helper is invoked as `res://tools/...`.
    """
    project_dir.mkdir(parents=True, exist_ok=True)
    (project_dir / "project.godot").write_text(
        PROJECT_CONFIG.format(name=name), encoding="utf-8"
    )
    namespace_root = project_dir / ROOT_NAMESPACE.removeprefix("res://")
    for relative, payload in runtime_files().items():
        target = namespace_root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(payload)
    for relative, payload in tool_files().items():
        target = project_dir / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(payload)


def _run(godot: str, project_dir: Path, arguments: list[str], timeout: int) -> str:
    try:
        result = subprocess.run(
            [godot, "--headless", "--path", str(project_dir), *arguments],
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except (OSError, subprocess.SubprocessError) as error:
        raise ConversionError(f"Could not run {godot}: {error}") from error
    # Godot reports script and resource errors on the streams and still exits 0,
    # so the exit code alone never proves the run succeeded.
    text = (result.stdout or "") + (result.stderr or "")
    errors = [
        line
        for line in text.splitlines()
        if line.startswith(("SCRIPT ERROR:", "ERROR:")) and "ret != noErr" not in line
    ]
    if result.returncode or errors:
        if errors:
            detail = errors[0]
        else:
            lines = [line for line in text.splitlines() if line.strip()]
            detail = lines[-1] if lines else "no output"
        raise ConversionError(f"Godot {' '.join(arguments[:2])} failed: {detail}")
    return result.stdout


def import_assets(godot: str, project_dir: Path, timeout: int = 900) -> None:
    """Import every resource in the workspace so scenes can resolve them."""
    _run(godot, project_dir, ["--editor", "--import", "--quit"], timeout)


def save_compressed_scene(
    godot: str, project_dir: Path, scene: str, output: str, timeout: int = 600
) -> None:
    """Save ``scene`` as a compressed binary resource at ``output``."""
    job = project_dir / JOB_NAME
    job.write_text(json.dumps({"scene": scene, "output": output}), encoding="utf-8")
    _run(
        godot,
        project_dir,
        ["--script", f"res://tools/{SAVE_TOOL}", "--", str(job)],
        timeout,
    )


def compress_scene(
    godot: str,
    workspace: Path,
    staged_root: Path,
    resource_dir: str,
    scene_name: str = "map.tscn",
    output_name: str = "map.scn",
    extra_roots: dict[str, Path] | None = None,
) -> Path:
    """Import ``staged_root`` in a throwaway project and return the compressed scene.

    ``resource_dir`` is the project-relative directory the staged resource takes
    inside the workspace, for example ``framewright/maps/<resource-id>``.
    ``extra_roots`` maps further project-relative directories to sources that
    the scene references but does not own, such as corpus-shared atlas pages or
    a symbol another resource of the same corpus delivered. Extras are copied
    first so the staged resource's own files always win.
    """
    project_dir = workspace / "project"
    if project_dir.exists():
        shutil.rmtree(project_dir)
    write_project(project_dir, name="framewright-export")
    for relative, source in (extra_roots or {}).items():
        target = project_dir / relative
        if target.exists():
            shutil.rmtree(target)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source, target)
    destination = project_dir / resource_dir
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.exists():
        shutil.rmtree(destination)
    shutil.copytree(staged_root, destination)

    import_assets(godot, project_dir)
    save_compressed_scene(
        godot,
        project_dir,
        f"res://{resource_dir}/{scene_name}",
        f"res://{resource_dir}/{output_name}",
    )
    produced = destination / output_name
    if not produced.is_file():
        raise ConversionError(f"Godot did not produce {produced}.")
    return produced


__all__ = [
    "PROJECT_CONFIG",
    "compress_scene",
    "import_assets",
    "save_compressed_scene",
    "write_project",
]
