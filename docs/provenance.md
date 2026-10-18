# Provenance

Every conversion records what it was made from, what it produced, and with which
compiler. Records live under `outputs/intermediate/records/<recipe>/` and are the
only input to reuse decisions.

## Fingerprints

All hashes are SHA-256 over canonical JSON: sorted keys, no insignificant
whitespace, no absolute paths, no timestamps.

| fingerprint | covers | effect |
| ----------- | ------ | ------ |
| `artwork_fingerprint` | consumed source bytes, normalized options, corpus stage hashes, `compiler_identity` | a change recompiles artwork |
| `catalog_fingerprint` | the manifest projection alone | a manifest-only edit refreshes the catalog without recompiling artwork |
| `build_fingerprint` | artwork + probed toolchain versions | a toolchain change invalidates a build |
| `compiler_identity` | the sources of `framewright` and `tdsheep-forge`, the embedded `runtime/` tree, the bytes of `Cargo.lock`, the resolved `framewright`/`tdsheep-forge` versions and `rustc -vV`, and the digest of the launched Godot extension (or its absence) | a source, runtime, dependency or extension change invalidates artwork instead of reusing it under a different compiler |

The compiler identity is recorded as four named digests — `sources`, `runtime`,
`toolchain` and `extension` — so a refusal can name what moved on.

## Records

A `ConversionRecord` (schema 3) holds the recipe, resource, the three
fingerprints, the compiler identity, options, consumed inputs, every delivered
file with its hash, the delivery hash, diagnostics and the toolchain. The schema
number is this implementation's own: a record written by the superseded Python
pipeline is rejected explicitly rather than misread.

## Reuse

A resource is reused only when:

1. its artwork and build fingerprints match the recorded ones, and
2. every recorded delivered file is still present with its recorded hash.

Anything else — a touched source, an option change, a dependency change, a
corrupted or missing delivered file — recompiles that resource. A refusal names
the part of the compiler identity that differs (`sources`, `runtime`, `toolchain`
or `extension`), so an operator sees why artwork is being recompiled. `--force`
skips the gate. `--only` merges into the recorded ownership instead of replacing
it.

## Ownership

`intermediate/records/<recipe>/owned.json` (schema 2) lists the files each
recipe owns. Cleanup deletes only listed files, so a shared file survives as long
as any record still references it, and a failed or restricted build cannot remove
what a preserved resource draws.

## Publication

Conversions are staged and published atomically per resource. A failure keeps the
previous delivered files and catalog entry, writes
`intermediate/failures/<recipe>/<resource>.json`, and makes the run exit 1. Shared
artwork is staged with the resource that delivers it and moved into the delivery
only once that resource's bundle is published, so a publication that fails after
it prepared its shared files leaves the delivery exactly as it was and removes
only the files that attempt introduced.

## Playground lock

`playground/assets.lock.json` (schema 2) records the namespace, the delivery's
inputs, every mirrored file hash and an aggregate. `tdsheep-forge playground
sync` verifies the delivery against its records before mirroring, refuses a
stale lock unless `--update-lock` is passed, preserves `.gitkeep`, `.DS_Store`
and `*.import`, and prunes files the delivery no longer contains.
