# Verification

Everything below runs against a locally populated `inputs/`; the default test
suite synthesizes its own fixtures and needs none of it.

## Static and unit checks

```sh
just check
```

`cargo +nightly fmt --all -- --check`, `cargo clippy --workspace --all-targets
--locked -- -D warnings`, `typos crates`, `cargo test --workspace --locked`. The
workspace build needs `JAVA_HOME` (a JRE) because the reference oracle links
Ruffle's player; the library and the application do not.

Engine-backed tests are opt-in: they run only when `TDSHEEP_FORGE_GODOT_LIB`
names a built extension (`just build-godot`).

## Corpus builds

```sh
just build-all             # monsters + maps, default profile
just build-maps-size       # maps, size profile
```

Observe the printed rows: one per pass per map with `changed/accepted/rejected`,
one per map with asset counts and texture/image byte totals, one per resource with
`OK`/`REUSED`/`FAILED`, and a final `Build complete: N resource(s); N ok`.

## Playground

```sh
just sync                  # verifies the delivery against its records, mirrors it
godot --headless --path playground --editor --import --quit
godot --headless --path playground --script res://tests/test_all_maps.gd
godot --headless --path playground --script res://tests/test_monster_packed_data.gd
godot --headless --path playground --script res://tests/test_symbol_character_runtime.gd
```

## Fresh project

The delivery must load with no extension present:

```sh
mkdir -p /tmp/fresh && cp -R outputs/delivered/framewright /tmp/fresh/
printf 'config_version=5\n\n[application]\n\nconfig/name="fresh"\nconfig/features=PackedStringArray("4.7")\n' \
  > /tmp/fresh/project.godot
godot --headless --path /tmp/fresh --editor --import --quit
```

Imports must complete with no `ERROR:` lines, and a script that loads every
catalog entry must find each scene.

## Reproducibility

Two clean builds into different directories must produce the same aggregate
delivery hash:

```sh
tdsheep-forge build all --delivery-dir /tmp/a --intermediate-dir /tmp/a-i
tdsheep-forge build all --delivery-dir /tmp/b --intermediate-dir /tmp/b-i
diff -r /tmp/a/framewright /tmp/b/framewright
```

A rerun of an unchanged corpus must report every resource as reused, and a
`--force` rebuild must restore byte-identical files.

## Reference renders

`docs/ruffle.md` records the oracle that renders an authored pose through Ruffle's
player and measures a candidate against it (`just oracle-capture`,
`just oracle-compare`). It is tooling, never part of a build.
