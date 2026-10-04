# Optimization passes and tools

All size and quality work lives in `framewright.optimize`. Every entry takes
explicit input and output directories, materialises its own throwaway Godot
project from package data, and never reads a repository path.

## Layout

| Module | Kind | Needs Godot |
|---|---|---|
| `optimize.map_optimization` | analysis: usage scanning, affine scale and skew, path extraction with hole/self-intersection rejection, solid-colour detection, raster density | no |
| `optimize.map_refinement` | analysis: image-space quality gates and the deterministic shelf packer | no |
| `optimize.maps` | size pass chain over a generated map tree | yes |
| `optimize.refine` | refinement pass chain on top of `optimize.maps` | yes |
| `optimize.monsters` | embeds the shared vector atlases in each monster animation ZIP | no |
| `optimize.monster_deployment` | measures and verifies a monster deployment | yes |

Godot-side helpers ship as package data under
`framewright/runtime/tools/` and are written into each throwaway project:
`map_asset_images.gd` (pixel dumps, coverage planes, catalog/asset jobs) and
`monster_asset_metrics.gd` (atlas and placement metrics for pack verification).

## Running a chain

```python
from framewright.optimize import maps, refine

measurements = maps.run(source_root, workdir / "optimized", assets_dir=swf_dir)
measurements = refine.run(
    source_root, workdir / "refined", input_dir=workdir / "optimized", assets_dir=swf_dir
)
```

`source_root` holds one directory per map with `map.tscn`, `map.json`, and
`symbols/`. Both chains return one measurement row per pass and write
`report.json`, `assets.json`, pixel dumps, and Godot logs under the output
directory. `timings.json` separately records pass, Godot import/script/export,
image-job asset counts, and checkpoint durations, including failed operations.
These wall-clock diagnostics never enter deterministic reports or delivery.
Imports and pixel dumps are scheduled from changes to live texture bytes and
import settings. Unchanged textures retain their cached pixels and GPU metrics;
scene, runtime, alias, and deletion edits are flushed before the chain finishes
or exports a pack. Every pass still records its measurement row and applies the
same quality gates. GPU trials dump only candidates and restore cached reference
pixels and metrics after reimporting rejected settings. R8 atlas pages share one
creation job.

`debug_snapshots=True` keeps complete per-stage pixel directories by copying
unchanged cached PNGs. Set it to `False` to keep only fresh dumps while retaining
the pixels needed by subsequent quality comparisons.
Refinement writes resumable checkpoints by default. `checkpoints=False` skips
the project copies and checkpoint JSON for disposable workspaces; `resume=True`
still reads an existing checkpoint and retains the usual import barrier.
Pack export and validation scripts are opt-in (`export_packs=True`,
`validation_scripts=(...)`), and a build tool or effect rasterizer that is
missing fails with an actionable message.

## Verification tools

The playground carries the render-dependent measurements for a converted corpus.
Each tool selects its maps from the map catalog and accepts an override, so no
resource is pinned in the script:

| Tool | Purpose | Selection |
|---|---|---|
| `tests/benchmark_map_rendering.gd` | median draw calls and symbol-material count per map | `TDSHEEP_BENCHMARK_MAPS` |
| `tests/benchmark_map_filters.gd` | filter targets, target colour bytes, filter materials, and redraw requests | `TDSHEEP_BENCHMARK_MAPS` |
| `tests/capture_map_comparison.gd` | authored-size PNG capture of each map | positional map IDs |

They need a rendering device and print `SKIP` when run headless. `tests/map_catalog.gd`
holds the shared catalog lookup.

## Map size passes

Applied in order; each rewrites the workspace's scenes and resources.

| Pass | What it does | Gate |
|---|---|---|
| prune | drop assets declared but never drawn | none |
| share | point duplicates at one resource | byte-identical content |
| geometry | replace simple flat fills with native polygons; split broad fills from fine raster detail | rejects splits that would duplicate a large canvas; keeps filtered assets on the direct shader path |
| resolution | lower texel density for broad or shrunken artwork | density from every ancestor transform, every timeline variant, and the maximum intended zoom; gradient and detail-heavy assets stay at full density |
| crop | remove transparent padding with a 2-pixel border | compensating offsets retain authored placement and bounds |
| coverage | store uniform-colour regions as single-channel R8 coverage | the shader restores RGB before authored, entity, and map transforms |
| palette | reduce low-colour artwork to 256 colours | alpha preserved exactly; alpha-weighted RGB RMSE ≤ 1.5/255 and 99th-percentile error ≤ 6/255; gradients and animated variants excluded |
| format | write lossless WebP sources | only when at least 10 % smaller; imported pixels unchanged |
| runtime metadata | compact the authoring JSON and fold diagnostics into the scene | authoring JSON never enters the runtime pack |

## Map refinement passes

| Pass | What it does | Gate |
|---|---|---|
| materials | refresh the namespaced runtime layer | authored colour, coverage colour, layer compositing, ambient phase, and entity identity preserved |
| resolution trials | retry density reduction with error-driven candidates | reconstructs the image over black and white, alpha, local 32-pixel blocks, and magnified patches up to the maximum zoom |
| tiles | replace sparse regions with shared tiles and native solids | 2-pixel guard borders; at most 16 occupied pieces per texture in the `rendering` profile, 64 in `size`; blank cells removed |
| gpu compression | trial imported-format compression | accepted only when rendered pixels, decoded memory, and file size all improve |
| atlas | pack small symbol regions into shared pages | 2-pixel edge extrusion; page area growth bounded; grouped by identical map users, with backgrounds, props, and animations separate; ambient UV effects excluded; R8 coverage read from the red channel |
| source formats | lossless WebP for newly generated rasters | imported pixels and pack size unchanged |

VRAM compression (for example BC7) is **not** the default: it fails the
zero-error gate on source alpha and edges. It remains a measurable tradeoff for
a project that favours texture memory over bundle size.

## Corpus stage

The refinement emits shared `maps/atlases/` and `maps/tiles/` pages that span
several maps, so the map recipe declares
`corpus_profiles = ("rendering", "size")` and a `prepare_corpus` hook. Both
profiles run the same chains; `rendering` caps the tile pass at 16 occupied
regions per texture and `size` at 64. Every map build therefore:

1. compiles every selected map into one corpus source tree;
2. runs `optimize.maps` once over the corpus, then `optimize.refine` on top;
3. publishes the shared pages as recipe-level files, recorded in
   `records/maps/_shared.json`;
4. stages each map's optimized resources, compresses its scene with the shared
   pages present, and publishes it.

The pass reports (`optimized/report.json`, `refined/report.json`, their
`assets.json`, and, with `--debug-json`, the pixel dumps) are copied to
`outputs/intermediate/maps/_corpus/` because the corpus scratch space itself is
removed when the build finishes.

Everything else — the runtime layer, staging, per-resource provenance, and
ownership — is unchanged. A map scene therefore resolves
`res://framewright/maps/atlases/...` in the delivered tree exactly as it does in
the throwaway project.

A corpus stage that fails records `outputs/intermediate/failures/maps/_corpus.json`,
keeps every previously delivered map, and exits non-zero instead of aborting
the run.

## Monster deployment

`optimize.monsters` folds each resource's shared vector atlas into its
`animation.zip` and rewrites the page paths to `zip://<member>`; the runtime
rasterizes a page once per cached kind. Shared path definitions are factored out
before embedding, and the rewritten archive uses fixed ZIP metadata so repeated
embeds are byte-identical. Every monster build runs this pass, so both profiles
deliver one self-contained file per monster.

`optimize.monster_deployment` is the measurement and verification harness: it
builds a throwaway project from the delivered tree, compares every atlas against
the imported reference pixels, inspects the exported pack for authoring and
debug files, and optionally replays the packed runtime checks. It preserves the
previous project unless the caller owns it.

## Measurements

Record measurements from the current pipeline; never carry forward historical
figures. A single-map run of both map chains on the current workspace gives:

```text
00-baseline         assets 95.7 KiB  textures 100.2 KiB  image bytes 23.7 MB  JSON 133.5 KiB
04-resolution       assets 95.7 KiB  textures 98.3 KiB   image bytes 18.1 MB
07-palette          assets 132.7 KiB textures 100.2 KiB  image bytes 18.1 MB
08-format           assets 93.6 KiB  textures 100.2 KiB  image bytes 18.1 MB
09-runtime-metadata assets 93.6 KiB  textures 100.2 KiB  JSON 67.0 KiB
03-tiles (refine)   assets 94.2 KiB  textures 100.3 KiB  image bytes 17.4 MB
05-atlas (refine)   24 assets packed into shared pages
```

Wall clock is roughly 12 s to optimize and 14 s to refine one map, dominated by
Godot import passes.
