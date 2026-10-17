# Conversion

## Commands

```sh
tdsheep-forge build <monsters|maps|all> [options]

  --assets-dir <DIR>        source directory            (default: inputs/swf)
  --manifest <FILE>         manifest                     (default: inputs/sys_config.json)
  --delivery-dir <DIR>      delivered tree               (default: outputs/delivered)
  --intermediate-dir <DIR>  records, readable output     (default: outputs/intermediate)
  --only <RESOURCE|KEY>     convert only this resource or catalog key; repeatable
  --force                   rebuild even when a record matches
  --debug-json              write readable intermediates and force re-staging
  --profile <rendering|size>
  --sprite-fps <RESOURCE:CHARACTER_ID=FPS>   repeatable

tdsheep-forge playground sync [--update-lock] [--with-debug] [--playground-dir <DIR>]
```

Exit codes: `0` converted or reused everything, `1` at least one resource failed,
`2` usage or manifest error.

## Manifest

`sys_config.json`'s `wolfs` section selects monsters: each entry is
`key -> {res?, ...}`. The resource an entry converts is `res` when it names one,
otherwise the entry's own key; keys that resolve to one resource stay grouped so
the catalog keeps every alias while the source converts once. `umaps` selects
maps. Unrelated fields never enter a fingerprint.

## Recipes and stages

```text
compile        source → typed plan (monster animation, map scene)
optimize       recorded pass chains, engine-measured
export         host project + GDExtension build the scene
delivery       archives, catalogs, runtime tree
record         fingerprints, files, hashes, toolchain
publish        staged, atomic per resource
```

A recipe declares its input selection, its effective manifest projection, its
conversion options and its pipeline. A failure keeps the previous delivery for
that resource, records the failure under `intermediate/failures/<recipe>/`, and
makes the run exit 1 after everything else converted.

## What is delivered

One self-contained tree per build:

```text
framewright/scripts/…        GDScript runtime, embedded from runtime/
framewright/shaders/…        shaders and their .uid files
framewright/monsters/<id>/   animation.zip (schema 4) + atlas pages
framewright/monsters/catalog.zip
framewright/maps/<id>/       map.scn + symbols/
framewright/maps/shared/     artwork several maps deliver once
framewright/maps/catalog.json
```

Downstream projects copy the tree into their Godot project root; every path is
`res://framewright/...`. Readable scenes, manifests, diagnostics and debug data
stay in `outputs/intermediate/` and are never delivered.

## Profiles

`rendering` is the default. `size` raises the sparse-tile region budget from 16
to 64 and is a conversion option, so its fingerprint and its records are distinct
from the rendering profile's.
