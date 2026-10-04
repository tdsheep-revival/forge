# tdsheep-forge

Manifest-driven SWF-to-Godot build pipeline. `tdsheep-forge` selects resources
from `sys_config.json`, converts them through recipes, and publishes one
compact `framewright/` resource tree that a downstream Godot project copies
into its root.

The repository is a uv workspace: the root project is the `tdsheep-forge`
application (`src/tdsheep_forge`) and `packages/framewright` is the reusable
library that owns SWF parsing, animation/map compilation, optimization passes,
and Godot exporters.

## Setup

```sh
uv sync
```

Python 3.14 is required. Pillow and NumPy are `framewright` dependencies, so
installing the workspace or the wheels provides everything the passes need.

## Build

```sh
uv run tdsheep-forge build all            # maps and monsters
uv run tdsheep-forge build maps --only m1  # one map
uv run tdsheep-forge build monsters --profile rendering
```

`build` reads `inputs/sys_config.json` and `inputs/swf/`, writes readable
exports and provenance to `outputs/intermediate/`, and publishes the delivered
tree to `outputs/delivered/framewright/`. Use `--assets-dir`, `--manifest`,
`--delivery-dir`, `--intermediate-dir`, `--only`, and `--force` to override the
defaults; external paths are supported.

## Playground

```sh
uv run tdsheep-forge playground sync --update-lock
godot --path playground
```

`playground sync` verifies delivered resources against their recorded hashes
and copies them into the ignored `playground/framewright/` directory. The lock
at `playground/assets.lock.json` records input identities, effective manifest
hashes, build fingerprints, and consumed output hashes; without `--update-lock`
it fails rather than mirroring assets that no longer match their build.

Add `--with-debug` to also mirror the readable intermediate manifests into the
ignored `playground/debug/` directory. Delivery never contains them.

Godot checks read the catalog rather than naming resources; the asset-specific
one is opt-in:

```sh
TDSHEEP_TEST_SOURCE_EFFECT_MAPS=<map-id> godot --headless --path playground \
  --script res://tests/test_map_source_effects.gd
```

## Tests

```sh
uv run python -m unittest discover -s tests -v
```

## License

The software — source, tests, documentation, and the playground project — is
licensed under the Apache License 2.0; see [LICENSE](LICENSE).

Raw game assets are **not** licensed. The SWFs and manifest under `inputs/`,
the converted artwork and data under `outputs/` and `playground/framewright/`,
and any other derivative of the original game artwork remain all rights
reserved by their respective owners, and are never tracked by this repository.

## Design

[docs/README.md](docs/README.md) indexes the documentation: package boundaries
and the runtime contract, the build workflow and delivery contract, map layers
and anchors, the runtime API and package formats, fingerprinting and incremental
reuse, and the size and refinement passes with their quality gates.
