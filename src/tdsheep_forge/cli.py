"""Command-line entry point for the tdsheep-forge build pipeline."""

import argparse
import sys
from collections.abc import Sequence
from dataclasses import replace
from pathlib import Path

from .build.context import BuildPaths
from .build.orchestrator import run_build
from .playground.sync import sync
from .recipes import names as recipe_names


def group_sprite_frame_rates(specifications: Sequence[str]) -> dict[str, list[str]]:
    """Group ``RESOURCE:CHARACTER_ID=FPS`` overrides by resource."""
    result: dict[str, list[str]] = {}
    for specification in specifications:
        resource, separator, rate = specification.partition(":")
        if not separator or not resource or not rate:
            raise ValueError(
                f"Invalid --sprite-fps {specification!r}; expected RESOURCE:CHARACTER_ID=FPS."
            )
        result.setdefault(resource, []).append(rate)
    return result


def _add_path_options(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        "--delivery-dir", type=Path, help="directory receiving the framewright/ tree"
    )
    parser.add_argument(
        "--intermediate-dir", type=Path, help="directory for readable exports and records"
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="tdsheep-forge",
        description="Convert vector SWF timelines into a compact Godot resource tree.",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    build = subparsers.add_parser(
        "build", help="convert manifest resources and publish the delivery"
    )
    build.add_argument("kind", choices=(*recipe_names(), "all"), help="resource kind to convert")
    build.add_argument("--assets-dir", type=Path, help="directory holding <resource>.swf")
    build.add_argument("--manifest", type=Path, help="sys_config.json to read")
    _add_path_options(build)
    build.add_argument(
        "--only",
        action="append",
        default=[],
        metavar="RESOURCE_OR_KEY",
        help="convert only this resource or catalog key; may be repeated",
    )
    build.add_argument(
        "--force", action="store_true", help="rebuild even when provenance matches"
    )
    build.add_argument(
        "--debug-json", action="store_true", help="also write readable animation_debug.json"
    )
    build.add_argument(
        "--sprite-fps",
        action="append",
        default=[],
        metavar="RESOURCE:CHARACTER_ID=FPS",
        help="source-metadata rate for a nested sprite in one resource; may be repeated",
    )
    build.add_argument(
        "--profile",
        choices=("rendering", "size"),
        default="rendering",
        help=(
            "conversion profile; size applies the deployment optimizations where the "
            "recipe implements them (default: %(default)s)"
        ),
    )

    playground = subparsers.add_parser(
        "playground", help="manage the tracked Godot playground"
    )
    playground.add_argument("action", choices=("sync",), help="operation to run")
    playground.add_argument(
        "--update-lock",
        action="store_true",
        help="refresh the tracked playground/assets.lock.json",
    )
    playground.add_argument(
        "--with-debug",
        action="store_true",
        help="also mirror readable intermediate manifests into playground/debug/",
    )
    playground.add_argument(
        "--playground-dir",
        type=Path,
        help="playground project directory (default: ./playground)",
    )
    _add_path_options(playground)
    return parser


def _resolve_paths(args: argparse.Namespace) -> BuildPaths:
    paths = BuildPaths.defaults(Path.cwd())
    overrides = {
        "assets_dir": getattr(args, "assets_dir", None),
        "manifest": getattr(args, "manifest", None),
        "delivery_dir": getattr(args, "delivery_dir", None),
        "intermediate_dir": getattr(args, "intermediate_dir", None),
    }
    return replace(paths, **{key: value for key, value in overrides.items() if value is not None})


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    paths = _resolve_paths(args)

    if args.command == "build":
        try:
            rates = group_sprite_frame_rates(args.sprite_fps)
        except ValueError as error:
            print(f"error: {error}", file=sys.stderr)
            return 2
        return run_build(
            args.kind,
            paths,
            only=args.only or None,
            force=args.force,
            debug_json=args.debug_json,
            profile=args.profile,
            sprite_frame_rates=rates,
        )

    if args.command == "playground":
        playground_dir = args.playground_dir or (Path.cwd() / "playground")
        return sync(
            paths,
            playground_dir,
            update_lock=args.update_lock,
            with_debug=args.with_debug,
        )

    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
