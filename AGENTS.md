# AGENTS.md

Manifest-driven SWF-to-Godot build pipeline. The workspace is Rust-only; read
this before changing code, then make one focused, validated commit per change.

## Workspace layout

| Crate | Responsibility |
| ----- | -------------- |
| `crates/framewright` | Ruffle adaptation, strict source validation, ordered draw paths, SVG bodies, offline timeline evaluation, ABC recognition |
| `crates/tdsheep-forge` | Manifest rules, typed compilation plans, size passes, delivery, provenance, publication, playground synchronization, the `tdsheep-forge` binary |
| `crates/forge-godot` | Build-time GDExtension: constructs, saves, reloads and inspects Godot scenes; fixed host project |
| `crates/framewright-reference` | Reference render oracle; a dependency of nothing, never delivered |

`runtime/` holds the delivered GDScript and shaders (with their `.uid` files);
`crates/tdsheep-forge/src/delivery/runtime.rs` embeds them.

Dependency direction is fixed: `tdsheep-forge` → `framewright`;
`forge-godot` → `tdsheep-forge` + `godot`. `framewright` never reads repository
paths or a Godot project: every input is bytes or an explicit argument.

## Commands

- `just check` = `cargo +nightly fmt --all -- --check`, `cargo clippy
  --workspace --all-targets --locked -- -D warnings`, `typos crates`,
  `cargo test --workspace --locked`.
- `just build-godot`, `just build-maps`, `just build-maps-size`,
  `just build-all`, `just build-all-size`, `just sync`: one recipe per recorded
  command, added with the command it checks.
- The workspace needs `JAVA_HOME` (a JRE) only because
  `crates/framewright-reference` links Ruffle's player, whose build script
  compiles ActionScript. `cargo build -p framewright -p tdsheep-forge` and every
  delivered artifact need no Java.
- A dependency is declared in the commit that first uses it, as a
  `[workspace.dependencies]` entry plus the member entry that inherits it.

## Source decoding

Ruffle is the source-format implementation, pinned to one revision. This
repository owns what a converter needs and a player does not:

- **Strict framing**: signature, version, exact declared length, one complete
  zlib stream, `End` tag present, no trailing bytes. Upstream repairs these
  cases; a converter that accepted them would derive wrong artwork.
- **An owned model**: no decoder type and no borrowed byte crosses the boundary.
  Reachable features the model cannot represent fail with the character,
  timeline and frame they became reachable through. Never rasterize a polygon
  per frame, never drop a property silently.
- **Ordered draw paths**: fills then strokes within a drawing layer, layers in
  draw order, every style flag carried through or rejected.
- **Timelines**: instance identity (an update keeps the instance, a replacement
  restarts it), child clocks from placement age at the authored rate, exact
  rational sampling, authored poses only, walk loops and death clamps left to the
  runtime, masks/filters/blends baked into symbols where the delivered schema has
  no field for them.
- **ABC**: bounds and terminal-walk control are recognized structurally, from
  decoded AVM2 structures and instructions — never from raw bytes or identifier
  substrings.

## Downstream resource contract

A build publishes exactly one self-contained `framewright/` tree per delivery:

```text
framewright/scripts/...        GDScript runtime
framewright/shaders/...        shaders
framewright/monsters/<id>/     animation.zip (schema 4) + atlas pages
framewright/monsters/catalog.zip
framewright/maps/<id>/         map.scn + symbols/ (or shared/ references)
framewright/maps/shared/       artwork several maps deliver once
framewright/maps/catalog.json
```

A texture the `04-gpu-compression` pass accepted is delivered with the engine's
own `.import` sidecar beside it (`symbols/<key>.png.import`), because a downstream
project needs those settings to import the texture compressed. The sidecar is the
engine's output for the delivered source, never authored by the build.

Maps are compressed binary scenes with shared symbols; readable `.tscn` and
manifests stay in `outputs/intermediate/`. Diagnostics, captures and debug data
are never delivered. The tracked playground consumes exactly that tree:
`just sync` verifies every delivered file against its conversion record, mirrors
it into the ignored `playground/framewright/`, and re-locks
`playground/assets.lock.json` with `--update-lock`.

## Godot boundary

The CLI launches Godot; it never links the extension as a library. One host
project per build: the optimization barriers share one, with one import and one
measurement invocation per pass barrier across the whole corpus, and the final
export shares one, with one import and one scene-building invocation for every
rebuilt map together, so engine runs do not scale with the resource count.

- Supervise every child with a deadline, terminate and reap on expiry, drain
  stdout/stderr on threads, and treat `SCRIPT ERROR:`/`ERROR:` output, a nonzero
  status, a missing report, a failed report or a missing delivered file as
  failure. No timeout is ignored.
- Scenes are constructed, packed, saved, reloaded and inspected through engine
  APIs with stable subresource identities, canonical paths, deterministic
  creation order and cleared unused `node_ids`. Never edit serialized text.
- Every job/report schema change bumps its contract version and both sides check
  it; an unknown or missing field is a failure, not a default.

## Optimization profiles

`rendering` is the default profile; `size` raises the sparse-tile budget. Passes
run in a recorded order (`00-baseline, 01-unused-prune, 02-shared, 03-geometry,
04-resolution, 05-crop, 06-coverage, 07-palette, 08-format, 09-runtime-metadata`,
then `01-materials, 02-error-resolution, 03-tiles, 04-gpu-compression, 05-atlas,
06-source-formats`) and each accepted candidate must pass the recorded gates
(`rmse 1.25`, `p99 5.0`, `local_rmse 3.0`, `alpha_rmse 0.6`, `alpha_max 2` for a
compressed candidate). A rejected candidate is restored completely and recorded
with the measurement that rejected it. Never rasterize a vector symbol to shrink
it: the delivered form of an asset decides which passes may touch it.

## Provenance

Every conversion records SHA-256 certificates for the source bytes, the
normalized options, the corpus stage hashes, a compiler identity derived from the
converter's sources, the embedded `runtime/` tree, `Cargo.lock`, the resolved
crate versions, `rustc -vV` and the launched Godot extension, the toolchain, every
delivered file and an aggregate delivery hash. Reuse requires matching artwork
and build fingerprints *and* every recorded file still present with its hash. A
manifest-only change refreshes a catalog without recompiling artwork. Records
live in `outputs/intermediate/records/`; `intermediate/owned.json` is the only
list of files a cleanup may delete. Publication is staged: a failure keeps the
previous artifact, records the failure and exits 1 after converting the rest.

## Assets and outputs

Tracked: source code, documentation, `runtime/`, the playground project, tests,
and `playground/assets.lock.json`. Ignored and populated locally:
`inputs/swf/`, `inputs/sys_config.json`, `outputs/`, `playground/framewright/`,
`playground/debug/`. Never track raw assets, `.import` sidecars, `.godot/`
caches, captures or build output. The `.import` rule is about git tracking, not
about the delivered tree: an accepted compression sidecar is delivered with its
texture and is not committed.

The Apache License 2.0 covers the software only. Raw game assets and their
converted derivatives are never covered by it and keep their owners' rights.

## Validation

```sh
just check
just build-all
just sync
godot --headless --path playground --editor --import --quit
godot --headless --path playground --script res://tests/test_all_maps.gd
godot --headless --path playground --script res://tests/test_monster_packed_data.gd
godot --headless --path playground --script res://tests/test_symbol_character_runtime.gd
```

Run the affected command and observe its output; a unit test alone does not
validate a change. Structural tests use synthetic fixtures. Never hard-code a
raw asset name — an SWF, monster ID or catalog key — in code, tests,
documentation or examples. The only permitted example map name is `m1`;
asset-specific coverage is opt-in through `TDSHEEP_TEST_MAP`,
`TDSHEEP_TEST_TEXT_MAP` or `TDSHEEP_TEST_MONSTER`, and the default suite passes
with none of them set.

## Commits

Use Conventional Commits: `<type>(<scope>): <imperative summary>` with types
`feat`, `fix`, `refactor`, `perf`, `docs`, `test`, `build`, `chore` and scopes
`workspace`, `framewright`, `reference`, `forge`, `playground`, `docs`. The body
is imperative, explains what changed and why, wraps identifiers, paths and
commands in backticks, and ends with the validation you ran and what it
reported. One focused commit per change: never mix a mechanical move with a
behavior change, and land a `framewright` change before the `forge` change that
consumes it. Update the docs in the same commit as the behavior they describe,
and delete superseded code rather than leaving shims.
