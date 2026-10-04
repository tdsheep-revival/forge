# Verification

All commands run from the repository root. Steps that need local assets require
`inputs/sys_config.json` and the SWFs under `inputs/swf/`; the Python suite does
not.

## 1. Python suite

```sh
uv sync
uv run --with ruff ruff check .
uv run python -m unittest discover -s tests -v
```

Structural tests use synthetic fixtures. Asset-specific coverage is opt-in
through `TDSHEEP_TEST_MAP`, `TDSHEEP_TEST_TEXT_MAP`, and
`TDSHEEP_TEST_MONSTER`; the default suite passes with none of them set.

## 2. Full corpus conversion

```sh
uv run tdsheep-forge build all
```

Converts every `umaps` map and every `wolfs` monster, records provenance, and
publishes one `framewright/` tree under `outputs/delivered/`. Map conversion
needs Godot 4.7, and `resvg` when a map has baked effect groups; a missing tool
fails with an actionable message.

A source the parser cannot read is reported as a failure rather than degrading:
the run prints `FAILED <recipe>/<resource>`, writes
`outputs/intermediate/failures/<recipe>/<resource>.json`, leaves that resource's
previously delivered files and catalog entry untouched, and still exits nonzero
after converting everything else. A corpus containing a truncated SWF therefore
keeps reporting that resource until the source is replaced or dropped from the
manifest.

## 3. Repeated builds produce identical output

```sh
uv run tdsheep-forge build all          # first run: builds or reuses
uv run tdsheep-forge build all          # second run
```

The second run reports `REUSED` for unchanged resources. Wiping only
`outputs/delivered/` forces a rebuild whose recorded aggregate delivery hash
must equal the previous one.

## 4. Playground

```sh
uv run tdsheep-forge playground sync --update-lock --with-debug
godot --headless --path playground --editor --import --quit
```

`sync` verifies every delivered file against its build record, rejects any
delivered file no record claims, checks `playground/assets.lock.json`, and
mirrors the tree. Without `--update-lock` a stale lock fails the run. The import
must exit 0 with no script errors, including in a checkout where
`playground/framewright/` does not exist yet: the tracked scenes then report
that the generated playground is missing and name the `playground sync` command
instead of failing to parse.

```sh
godot --headless --path playground --script res://tests/test_all_maps.gd
godot --headless --path playground --script res://tests/test_symbol_character_runtime.gd
godot --headless --path playground --script res://tests/test_monster_packed_data.gd
```

The asset-specific source-effect check names its maps in the environment:

```sh
TDSHEEP_TEST_SOURCE_EFFECT_MAPS=<map-id> \
  godot --headless --path playground --script res://tests/test_map_source_effects.gd
```

Render-dependent measurements need a real rendering device and print `SKIP`
otherwise ([optimization.md](optimization.md#verification-tools)):

```sh
TDSHEEP_BENCHMARK_MAPS=<map-id> \
  godot --path playground --script res://tests/benchmark_map_rendering.gd -- /tmp/render.json
godot --path playground --script res://tests/capture_map_comparison.gd -- /tmp/captures
```

## 5. Downstream wheel and clean project

Proves the delivered tree works outside this checkout, and that the wheels ship
the Godot runtime as package data.

```sh
uv build --package framewright --wheel --out-dir /tmp/wheels
uv build --package tdsheep-forge --wheel --out-dir /tmp/wheels
uv venv /tmp/venv --python 3.14
uv pip install --python /tmp/venv/bin/python /tmp/wheels/*.whl

/tmp/venv/bin/tdsheep-forge build all \
  --assets-dir inputs/swf --manifest inputs/sys_config.json \
  --delivery-dir /tmp/downstream/delivered --intermediate-dir /tmp/downstream/intermediate

mkdir -p /tmp/downstream/project
cp -R /tmp/downstream/delivered/framewright /tmp/downstream/project/
printf 'config_version=5\n\n[application]\n\nconfig/name="downstream"\nconfig/features=PackedStringArray("4.7")\n' \
  > /tmp/downstream/project/project.godot
godot --headless --path /tmp/downstream/project --editor --import --quit
```

Then load the catalogs in that project and instantiate every map scene and every
monster package; both counts must match the catalogs with zero failures. The
tree is self-contained: nothing outside `framewright/` is required. It carries
the runtime scripts and shaders only; the license lives in the source
repository, not in the copied resource tree.

Pillow and NumPy are `framewright` dependencies, so the wheels above install
them and `python -c "import numpy, PIL"` succeeds in a fresh venv without any
extra.

## 6. Git inventory

```sh
git status --porcelain                 # clean after a build
git ls-files | grep -c .import         # 0
```

Raw assets, generated artwork, captures, `.import` sidecars, and build output
stay untracked; only placeholders under `inputs/`, `outputs/`, and
`playground/framewright|debug/` are tracked.
