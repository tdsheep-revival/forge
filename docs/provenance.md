# Provenance and incremental builds

Every conversion records SHA-256 provenance in
`outputs/intermediate/records/<recipe>/<resource>.json`. Records are canonical:
JSON is serialized with sorted keys, and no entry contains an absolute path or a
timestamp.

## What is hashed

| Field | Contents |
|---|---|
| `consumed` | the bytes of every input actually read, keyed by role (`swf`) |
| `options` | the recipe's normalized conversion options, the profile, and the resource's `--sprite-fps` rates |
| `artwork_fingerprint` | consumed bytes + options + the corpus files the resource shares with other resources + the `tdsheep-forge` application content fingerprint + the `framewright` compiler content fingerprint + the delivered runtime content fingerprint |
| `catalog_fingerprint` | the resource's effective manifest projection only |
| `build_fingerprint` | artwork + the resolved toolchain versions |
| `files` | SHA-256 of every delivered file, keyed by delivered-relative path |
| `delivery_hash` | the aggregate of `files` |

The compiler fingerprint covers every byte of the installed `framewright`
package, so a library change invalidates affected artwork. The runtime
fingerprint covers the packaged Godot runtime, so a script or shader change does
too. The application fingerprint covers `tdsheep_forge` itself, and the shared
mapping covers the corpus pages a map's compressed scene references.

The runtime layer and each recipe's catalog are not a single resource, so they
are recorded as `records/_runtime.json` and `records/<recipe>/_catalog.json`
under the same schema; a corpus profile records its shared pages in
`records/<recipe>/_shared.json`.

## Effective manifest projection

Only the fields a recipe consumes take part, so unrelated manifest edits never
invalidate a build:

- maps project `id`, `name`, `index`, and the optional `need_lev`;
- monsters project the resolved resource ID and its catalog keys.

Artwork and catalog fingerprints are separate, so changing a map name refreshes
the catalog without recompiling artwork.

## Reuse rules

A resource is reused only when all of these hold:

1. a record exists and its schema matches;
2. its `artwork_fingerprint` and `build_fingerprint` match the current inputs;
3. every file listed in `files` still exists in the delivery and hashes to its
   recorded value.

The manifest projection takes no part in the reuse decision: it names the
catalog entry, not the artwork, so a rename rewrites the catalog and the
playground lock while the compiled scene is reused. `--force` skips the reuse
check.

A recipe whose profile stages the whole corpus before any resource converts
(`maps`) records that stage in `<recipe>/_shared.json` under a corpus identity:
the conversion options, the compiler, application, and runtime fingerprints, the
toolchain versions, every selected source, and the set of files the stage
produced. When the identity matches, every recorded shared file is still
delivered intact, and every selected resource is reusable, the stage is adopted
instead of re-running the pass chains. A resource that must convert, `--force`,
`--debug-json`, or a changed source stages the corpus again.

Toolchain versions are recorded when a tool is present, whether or not the
recipe requires it, so a Godot or `resvg` upgrade is visible in the record even
when it does not change the output.

## Playground lock

`playground/assets.lock.json` records what the playground consumes:

- `inputs` — per resource: recipe, resource, `manifest_hash`,
  `artwork_fingerprint`, `build_fingerprint`, `consumed`, and `delivery_hash`;
- `files` — SHA-256 of every delivered file;
- `aggregate` — the hash of that file map.

`playground sync` verifies the delivery against its records, then checks the
lock. Verification covers the whole tree in both directions: every recorded file
must exist with its recorded bytes, and every delivered file must be claimed by
a record, so a stray file fails instead of being mirrored silently. Records for
resources the manifest no longer selects are pruned when they are built.
Without `--update-lock` a missing or stale lock fails, so the playground cannot
silently consume assets that no longer match their build.

## Reproducibility

Repeated clean builds produce identical delivery hashes. Serialization, ZIP
metadata (fixed 1980 timestamps), and the compressed binary scene format carry
no absolute paths, timestamps, or randomly assigned resource identifiers.
