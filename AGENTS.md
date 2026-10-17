# AGENTS.md

Manifest-driven SWF-to-Godot build pipeline. `tdsheep-forge` is the root Python
application; `framewright` is the reusable library workspace member. Read this
before changing code, then make one focused, validated commit per change.

## Package boundaries

`pyproject.toml` at the repository root is the `tdsheep-forge` application:

- `tdsheep_forge.manifest` interprets `sys_config.json` (`umaps`, `wolfs`) and
  projects the effective manifest data used by each recipe.
- `tdsheep_forge.recipes` registers the explicit build recipes. A recipe
  declares input selection, its effective manifest projection, conversion
  options, and its conversion pipeline.
- `tdsheep_forge.build` owns orchestration, tool preflight, staging and
  publication, provenance, incremental reuse, and delivery assembly.
- `tdsheep_forge.playground` owns `playground sync` and the tracked asset lock.
- `tdsheep_forge.cli` exposes the `tdsheep-forge` console script.

`packages/framewright` is a uv workspace member (`[tool.uv.sources]`). It owns
everything reusable and must never import `tdsheep_forge`:

- `framewright.swf` parses FWS/CWS documents, shape records, display lists, and
  timeline selection.
- `framewright.animation` and `framewright.rendering` flatten timelines and
  render vector symbols; `framewright.atlas` packs shared symbol atlases.
- `framewright.maps` compiles named map display lists into editor scenes.
- `framewright.optimize` holds the reusable size/quality passes for maps and
  monster deployment.
- `framewright.exporters` writes Godot resources and archives, taking an
  explicit Godot resource namespace instead of discovering a `project.godot`.
- `framewright.runtime` packages the delivered Godot runtime scripts and
  shaders as Python package resources, so installed wheels ship them.

Reusable code must not depend on repository paths, the current working
directory, or a surrounding Godot project. Pass paths and the resource
namespace in explicitly.

## Rust workspace

A Rust implementation is being built in this repository alongside the Python
pipeline, which stays the production path until the cutover commit.

- Every Rust crate lives under `crates/`; `Cargo.toml` at the root is a virtual
  workspace and `Cargo.lock` is tracked.
- `just check` is the check command: `cargo +nightly fmt --all -- --check`, then
  `cargo clippy --workspace --all-targets --locked -- -D warnings`, then
  `typos crates`, then `cargo test --workspace --locked`. `typos.toml` pins the
  spelling check to US English and it covers the Rust sources for now; the
  Python pipeline keeps its own wording until the cutover commit removes it. `just` has one recipe per recorded command,
  and a recipe is added in the commit that introduces its command.
- Formatting needs nightly rustfmt
  (`rustup toolchain install nightly --component rustfmt`), because
  `rustfmt.toml` uses the nightly-only `imports_granularity` and `group_imports`
  options.
- A dependency is declared in the commit that first uses it, as a
  `[workspace.dependencies]` entry plus the member entry that inherits it.
  Crate descriptions, versions and lint configuration are workspace-inherited.
- `framewright` owns the reusable source work: `source` frames FWS/CWS inputs
  strictly and adapts them through the pinned Ruffle decoders, `shape` distils
  decoded shapes into ordered drawing paths through the pinned rendering crate
  (fills then strokes within a layer, layers in draw order, every style
  property carried through or rejected), `render` writes those paths as SVG
  bodies with deterministic identities and composes the mask, filter and blend
  groups the runtime cannot express per placement, `timeline` evaluates nested
  authored clocks into stepped placement timelines, and `core` holds the owned
  model types. The crate's `fixtures` feature adds synthetic SWF builders for tests;
  it is enabled through a dev-dependency, never by default.
- `framewright-reference` is the reference render oracle: it draws one authored
  pose through Ruffle's player stack and measures the difference between two
  renders. It is a dependency of nothing, so no delivered artifact links the
  player, and `docs/ruffle.md` records its workflow and requirements.
- `tdsheep-forge` is the application: it reads the user-supplied manifest,
  selects the SWF resources a recipe names, compiles each one through
  `framewright`, and publishes one self-contained `framewright/` tree. A monster
  ships as `monsters/<resource-id>/animation.zip` — a schema-4 `animation.json`
  plus the vector atlas pages it references as `zip://` members — and
  `monsters/catalog.zip` maps every catalog key to its package. Publication is
  staged per resource: a failure records itself under `intermediate/failures/`
  and leaves the previously delivered bundle and its catalog entry untouched.
  The delivered runtime scripts and shaders are embedded with `include_bytes!`,
  so they are never authored by this crate.
- A map ships as `maps/<resource-id>/map.scn` plus the vector symbols it draws
  under `maps/<resource-id>/symbols/`, with `maps/catalog.json` listing every
  map by id, name, index, scene path and authored clip rectangle. The readable
  `map.json` and `map.tscn` stay in `intermediate/maps/<resource-id>/`. The
  recipe walks the map's display list in `compile::map` (layers and Z values,
  `u<number>` world units with one sorting anchor each, authored animation,
  baked masks/filters/blends, omitted authored clip-bound guides and omitted
  text), and Godot is the only writer of the scene.
- This slice is the map baseline plus the size and refinement pass families. A
  map conversion compiles the display list and then runs the recorded pass chains
  over the typed plan before the scene is built, with the whole corpus compiled
  first and every plan's chain driven together, barrier by barrier, so the
  engine boundary is shared: `01-unused-prune` removes the
  assets no node draws, `02-shared` merges assets that materialize to the same
  bytes at the same geometry, `04-resolution` lowers a `bg`/`mg` texture's
  density to the factor the recorded density rule chooses and keeps it only when
  the engine's own rendering still passes every recorded gate at `MAX_ZOOM`, and
  `05-crop` removes a texture's transparent border with two pixels of padding.
  Every pass that changes a texture compensates through the plan — the asset's
  raster scale and view rect are what the delivered sprite draws from — so a
  reduced or cropped asset lands exactly where the compiled one did.
- `06-coverage` replaces a `bg`/`mg` texture that draws one flat color with that
  color plus a coverage plane. Both halves are checked before it is offered: the
  document's markup has to draw with a single solid fill (no stroke, no gradient,
  no second color) and the engine's own import of it has to be that color
  wherever it is visible. The plane is the coverage the engine reported, written
  as an eight-bit grayscale PNG, which the engine imports as one byte per texel —
  a quarter of the texture — and the delivered sprite carries the color the
  runtime multiplies it by. A candidate is applied only when its own import
  reassembles the artwork inside every recorded gate, so a plane the engine did
  not store as coverage is refused.
- `03-tiles`, the first refinement pass, replaces a large backdrop with the
  regions it really occupies: the recorded tile sizes are tried, every cell is
  classified from the engine's pixels with a guard border of its neighbours, a
  cell that draws nothing becomes no part, a cell that is one color becomes a
  native rectangle, and every other cell becomes its own tile, shared with any
  cell that cuts to the same pixels. A size is accepted when the cells stay
  inside the profile's region budget and the distinct tiles cover less than
  `0.75` of the texture, and the cheapest accepted size wins. A tile is stored
  with its guard border and the scene draws only the cell inside it, so a
  magnified edge samples the artwork that bordered it instead of a seam. The
  replacement is applied only when the engine imported every tile at the size it
  was cut and the regions and rectangles reassemble the texture inside every
  recorded gate.
- The refinement chain runs after the size chain over the same plans, in the same
  corpus-scoped driver, so a refinement pass shares the build's measurement
  barriers exactly like a size pass. `03-tiles` is implemented; the others keep
  their recorded positions for later slices.
- `forge-godot` is the build-time GDExtension that constructs, packs, saves,
  reloads and inspects a map scene; it is a `cdylib` and never a dependency of a
  delivery. `just build-godot` builds it, `just build-maps` builds it and then
  runs `build maps`, `just build-maps-size` runs the same recipe under the size
  profile, and `just build-all` and `just build-all-size` run every recipe. The
  build resolves the library from `TDSHEEP_FORGE_GODOT_LIB` or beside the running
  executable, and a missing library fails preflight with `just build-godot` in the
  message.
  The job and report types it shares with this crate (`export::{ExportJob,
  ExportReport, NodeSpec, AssetSpec, Scalar}`) are the wire contract: a field
  the engine does not know, or a missing one, is a failure, not a default. An
  asset is materialized from its markup, from the rasterizer when its form asks
  for one, or from the stored pixels the job carries for it — the same bytes the
  delivery publishes, base64 encoded because the job is JSON. A `polygon2d` node
  carries the per-vertex colors and the several outlines a tiling's solid regions
  draw with, and a sprite that draws a coverage plane carries its color.
- `03-geometry` splits a `bg`/`mg` symbol into ordered parts: a path that is one
  closed solid contour of moves, lines and quadratics — few enough commands,
  enough area, few enough points and no self-intersection — becomes a native
  polygon the scene draws with the job's `polygon2d` node, and every other path
  stays a texture, with runs of raster paths kept as one part. A document with
  raster parts is only offered when `resvg` is installed and the parts' covered
  area stays below `0.85` of the asset's texels, and an offered candidate is
  applied only when the engine's import of the assembled parts still passes
  every recorded gate. A part is drawn in the node's own space, which is where
  the sprite that drew the whole asset placed it, so a split lands exactly where
  the one texture did.
- The chain measures what it decides, and it measures the whole corpus at once.
  A build optimizes every map through one throwaway project: a pass that needs a
  measurement hands the driver its assets, and the driver imports every map's
  pending assets and measures them in a single engine run per barrier, so the
  engine runs O(barriers) times instead of once per barrier per map.
  `forge-godot`'s image class reads the batch and dumps each texture's pixels
  and coverage plane (the wire form is `optimize::measure::{MeasureBatch,
  MeasureJob, MeasureBatchReport, MeasureReport}`); `optimize::measure` holds the
  comparison (premultiplied black and white composites, local blocks and
  magnified detail patches) and the recorded gates (`1.25`, `5.0`, `3.0`,
  `0.6`, and `2` for a compressed candidate). A candidate is staged as its own
  file, so a rejection has nothing to restore: the plan keeps the asset it had.
  A plan's own pass failure is that plan's failure; a barrier that cannot run at
  all names the job it failed on and fails every map that was waiting on it.
  Each map's journal is delivered as the readable
  `intermediate/maps/<id>/optimization.json`, and the pass rows are recorded in
  the delivered diagnostics as well.
- `07-palette` replaces a texture's color with the nearest of 256
  palette entries the texture's own visible pixels train, quantizing with
  `quantette`'s deterministic single-threaded Wu method and no dithering, and
  copying every pixel's coverage unchanged. Its eligible textures are the ones the
  recorded rule defines — delivered as pixels, not animated, no gradient, at least
  16,384 texels. It is applied only when the
  quantized PNG stays below `0.95` of the bytes the delivery publishes for that
  asset and the engine's import of it stays inside the recorded `1.5` average and
  `6` tail color errors. Gradients — which a per-pixel palette would band — and
  authored timelines keep a texture out of the pass.
- `08-format` stores a PNG as lossless WebP (`image-webp`) when it is below
  `0.9` of it, and only after the engine has read its pixels back inside the
  recorded gates, coverage included. Both passes replace only an asset the
  delivery already stores as pixels: a vector symbol stays vector and a compiler
  bake keeps being rasterised by the delivery, so an accepted candidate is always
  smaller than the file it replaces instead of trading kilobytes of commands for a
  rasterisation of them. The plan's asset carries the stored bytes, the asset is
  addressed by their digest, and the job that reaches the engine carries them
  base64 encoded, so what a barrier measured and what the delivery publishes are
  the same file.
- Map optimization is not parity with the Python pipeline yet: cross-map atlas
  and material sharing, imported texture compression and the rest of the
  refinement chain all arrive one commit at a time, and each of them has to keep
  the scene loading and every recorded quality gate.
- A build reuses a resource only while its recorded fingerprints match, and the
  size pass rules are part of the conversion options, so changing a gate, a
  factor or a rule recompiles the artwork instead of delivering a mix of two
  rule sets.
- The Rust conversion records its provenance under `intermediate/records/`: the
  canonical fingerprints a conversion was made from, the consumed input bytes,
  the delivered files with their hashes and the toolchain it ran with. A later
  build reuses a resource only while those fingerprints match and every recorded
  delivered file still matches its hash, which is what makes a repeat build
  cheap; `--force` converts regardless and `--only` merges into the recorded
  ownership instead of replacing it. `intermediate/owned.json` is the only list
  of files a cleanup may delete. `tdsheep-forge playground sync` verifies the
  delivered tree against the records, re-locks `playground/assets.lock.json` with
  `--update-lock`, and mirrors the tree (and, with `--with-debug`, the readable
  intermediates) into the tracked playground.

## Assets and outputs

Tracked: source code, documentation, the playground project (UI, inspection
controls, test actors, scenes), tests, and `playground/assets.lock.json`.

Ignored, populated locally:

```text
inputs/swf/              Default SWF directory
inputs/sys_config.json   Default user-supplied manifest
outputs/delivered/       Compact downstream Godot resource tree
outputs/intermediate/    Readable exports, diagnostics, caches, verification data
playground/framewright/  Local copy of delivered resources
playground/debug/        Optional intermediate inspection data
```

Never track raw assets, `.import` sidecars, `.godot/` caches, captures, or build
output. `inputs/` is populated from local sources for migration validation;
asset-independent tests must synthesize their own fixtures instead of relying on
local inputs.

The Apache License 2.0 covers the software only. Raw game assets and their converted
derivatives are never covered by it and keep their owners' rights.

## Downstream resource contract

A build publishes exactly one self-contained `framewright/` tree under the
delivery directory. Downstream users copy it into their Godot project root; all
runtime paths are therefore `res://framewright/...`. Maps are written directly
under their IDs (no `original/` level) as compressed binary scenes with shared
symbol atlases. The tree contains the runtime scripts and shaders, maps,
monsters, shared resources, and compact catalogs.

The tracked playground consumes exactly that tree. `tdsheep-forge playground
sync` verifies the delivered files against their records and mirrors them into
the ignored `playground/framewright/`; `playground/debug/` receives readable
intermediates only when `--with-debug` is passed, and never feeds delivery.
Godot checks select resources from the built catalogs; anything that must name a
resource takes it from the environment.

Maps are delivered as compressed binary scenes/resources; editable scenes and
readable manifests stay in `outputs/intermediate/`. Diagnostics, source
inventories, debug JSON, captures, and intermediate copies are never delivered.

## Source animation semantics

The corpus is pure keyframe MovieClips at an authored source rate (usually
24 FPS). Preserve authored poses exactly; never invent interpolated poses. The
top clip holds 3–4 direction MovieClips; each direction timeline is split by a
marker into walk (loop) and death (play once, clamp at the final pose). Nested
MovieClips are evaluated offline on their own effective clock.

Preserve authored FPS, transforms, drawing order, direction mirroring,
walk/death timing, and map sorting/color behavior. Unsupported reachable
features must fail conversion instead of degrading to per-frame rasterization.

## Optimization profiles

`rendering` is the default profile; the size-focused `size` map profile is
explicit. Monsters keep authored poses, shared vector symbols, packed runtime
placements, and compressed SVG atlases embedded in deterministic animation
ZIPs. Maps run the same size and refinement passes under both profiles: the
profile selects the tile region budget a `03-tiles` candidate has to stay inside
(16 regions under `rendering`, 64 under `size`), so the size profile spends more
draw calls to store fewer texels. The budget is part of the conversion options,
so the two profiles never reuse each other's records. Record measurements from
the current pipeline; never carry forward historical numbers.

Optimized map builds require Godot and `resvg`. Preflight tools first and fail
with an actionable message when a required tool is missing.

## Provenance

Every conversion records SHA-256 provenance for referenced SWF bytes, any other
inputs actually consumed, normalized conversion options, compiler/runtime
content fingerprints, relevant toolchain versions, the normalized effective
manifest projection, every delivered file, and an aggregate delivery hash.

Artwork and catalog fingerprints are separate: changing a map name refreshes
its catalog without recompiling artwork. Output is reused only when input
fingerprints match and delivered files still match their recorded hashes.
Serialization, ZIP metadata, and Godot resource IDs must be reproducible;
absolute paths and timestamps never enter deterministic records.

Conversion records live in `outputs/intermediate/`. Publication goes through
staging: keep the previous valid artifact on failure, record the failure in
intermediates, return a nonzero exit code, and clean up only converter-owned
files.

## Validation

```sh
uv sync
uv run python -m unittest discover -s tests -v
uv run tdsheep-forge build all
uv run tdsheep-forge playground sync --update-lock
```

Run the affected command and observe its output; do not report a change as
validated from a unit test alone. Structural tests use synthetic fixtures.
Godot checks run headless against the playground project.

Never hard code a raw asset name — an SWF, monster ID, or catalog key — in
code, tests, documentation, or examples. The only permitted example map name is
`m1`; everything else the pipeline needs comes from the manifest or an explicit
argument. Asset-specific coverage is opt-in: the operator names the
resource through `TDSHEEP_TEST_MAP`, `TDSHEEP_TEST_TEXT_MAP`, or
`TDSHEEP_TEST_MONSTER`, and the default suite must pass with none of them set.

## Commits

Use Conventional Commits. The subject is `<type>(<scope>): <imperative
summary>`, for example `feat(framewright): add sparse tile optimization`.

- Types: `feat`, `fix`, `refactor`, `perf`, `docs`, `test`, `build`, `chore`.
- Scopes name what changed: `framewright`, `forge`, `workspace`, `playground`,
  `agents`, `docs`.
- The body is imperative and explains what changed and why. Wrap identifiers,
  paths, module names, and commands in backticks: `framewright.swf.document`,
  `outputs/delivered/`, `uv run tdsheep-forge build all`.
- End the body with the validation you ran and what it reported.

One focused commit per change. Never mix a mechanical move with a behavior
change, and never mix the library and the application in a single commit: a
`framewright` change lands first, and the `forge` change that consumes it lands
separately. Validate each commit before creating it. Update the docs in the same
commit as the behavior they describe, and delete superseded code rather than
leaving shims.
