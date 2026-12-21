# Source pak payload layout (v1 proposal)

Status: **proposed contract; not implemented yet**  
Purpose: make the first `.pak` → `.nade` builder fixture unambiguous without changing the existing `grin` envelope.

## Envelope

A pak remains a normal `grin` file. Its canonical manifest has `kind: "src"`, no `role`, package identity (`cp`, `version`, `revision`, `slot`), source-map identity, provenance and the build fingerprint required by the current manifest type. The complete envelope protects the payload with the existing BLAKE3 hashes and optional Ed25519 signature.

A pak is input to the builder, never input to the installed-state merge operation.

## Payload tree

The proposed first layout mirrors the Gentoo repository shape while keeping downloaded source inputs inside the pak:

```text
metadata/
  pak.json
  Manifest
repo/
  eclass/
    <inherited-eclass>.eclass
  <category>/
    <package>/
      <package>-<version>.ebuild
      files/
        ...
distfiles/
  <distfile-basename>
```

All paths are relative to the pak payload root. The payload contains the complete transitive eclass closure used by the ebuild, the package's complete `files/` directory, the exact ebuild, its source `Manifest`, and each source archive required for the selected recipe. The first implementation must reject missing inputs; it must not silently fetch an unpinned file while building.

The repository layout is intentionally recognizable to Gentoo tooling: the ebuild remains at its expected category/package location, `FILESDIR` points at that package's `files/`, and `ECLASSDIR` points at `repo/eclass/`. The build runner still owns the phase environment and helper functions; this layout does not mean Portage is run.

## `metadata/pak.json`

This is a canonical JSON descriptor, schema 1. It is a payload file, so it is also covered by the outer pak's payload hash and signature.

Proposed shape:

```json
{
  "build_groups": ["c"],
  "distfiles": [
    {
      "blake3": "<64 lowercase hex>",
      "name": "example-1.0.tar.xz",
      "path": "distfiles/example-1.0.tar.xz",
      "size": 123456,
      "uri": "https://example.invalid/releases/example-1.0.tar.xz"
    }
  ],
  "eapi": "8",
  "eclasses": ["base", "toolchain-funcs"],
  "recipe": "repo/app-misc/example/example-1.0.ebuild",
  "schema": 1
}
```

Rules for schema 1:

- `schema` is integer `1`; unknown fields and schema versions are rejected.
- `recipe` is one safe relative path and must identify exactly one regular `.ebuild` file under `repo/<category>/<package>/`.
- `eapi` is a supported EAPI string and must agree with the ebuild's declared `EAPI`.
- `eclasses` is intended to be the sorted, unique transitive set of inherited eclass names; every listed file must exist as `repo/eclass/<name>.eclass`. The current descriptor validator verifies that every declared eclass file exists, but does not yet prove that the list is the complete transitive closure. The pak importer is responsible for deriving that closure; when the recipe runner lands, its `inherit` helper must refuse any eclass not in the descriptor. Do not claim full closure validation until that helper and its tests exist.
- `build_groups` names the `@kit` groups needed to execute the pak (for example `c`, `rust`, or `kernel`). The builder must refuse a pak when the required group is unavailable.
- `distfiles` is sorted by `name` and unique. Every `path` is safe, every file exists as a regular file, and its byte count and BLAKE3 digest match the descriptor. The URI is provenance, not permission to fetch.
- The original `metadata/Manifest` remains present. The current validator parses Manifest v2 records and verifies SHA512 + size for the selected `EBUILD`, every `AUX` entry, and each `DIST` entry declared in `pak.json`. The pak's own BLAKE3 descriptor digest is checked independently for each distfile. This is deliberately a supported subset: it does not verify BLAKE2B digests, PGP signatures, `MISC` file contents, or unrelated EBUILD/DIST records for other versions in the repository's package directory. Records without SHA512 (including BLAKE2B-only manifests) and PGP-signed Manifests are rejected; do not claim full Gentoo Manifest compatibility.

The ebuild may refer to files using normal package-relative `FILESDIR` paths and source archives by their declared distfile names. URI rename syntax is resolved when the pak is assembled; the final distfile name is what the ebuild sees in `DISTDIR`.

## Relationship to the outer manifest

- The outer manifest's `built.recipe` is the recipe digest in the format already used by the project (for example `blake3:<hex>`); the builder checks it against the exact ebuild bytes before executing the recipe.
- The outer `deps` remains the resolved runtime dependency set that will be stamped onto the binary nade.
- `build_groups` is pak-side build-environment metadata; it is not a runtime dependency and is not copied into the binary nade's runtime `deps`.
- The resulting binary nade receives `kind: "bin"` and an explicit `role`. For the first fixture only, use `role: "runtime"`; runtime/dev/tool splitting is a later builder milestone.
- The resulting binary nade's `built.recipe` points back to the same recipe digest. Its `built.at`, `fingerprint`, `use`, dependency facts and payload facts are from the actual build inputs and results.

### Current Manifest verification boundary

The implementation follows the Gentoo Manifest v2 line form and file types, but intentionally
does not claim all repository configurations are supported. A normal repository can configure
the supported hash set and required hash set independently; the implementation currently
requires SHA512 on every Manifest line and refuses a BLAKE2B-only record. It also refuses
OpenPGP-armored Manifests until their signature can be checked against an explicit trust
store.

A package's repository Manifest can cover several ebuild versions and their aggregate
distfiles. A versioned pak therefore verifies the one EBUILD it carries, all AUX entries
(the complete package `files/` directory is included), and each DIST input explicitly
declared in its pak descriptor. Other versions' EBUILD and DIST lines are parsed for
structure but are not asserted to be part of this pak. MISC records are parsed but their
files are outside the first builder-input subset.

This is a bootstrap subset, not a claim that arbitrary Gentoo repositories can already be
imported. Before broad map ingestion, implement the remaining Manifest algorithms and
signature validation, then define the exact package/version closure policy for MISC and
other-version records.

## First fixture and validation rules

The first fixture should be a small package with one source archive and the smallest possible eclass closure. It should exercise the real ebuild phase lifecycle without requiring the entire Gentoo eclass tree.

Tests must cover:

1. valid descriptor + exact ebuild + eclass closure + distfile;
2. missing or extra declared input;
3. traversal, absolute paths, symlink escape and duplicate distfile names;
4. digest/size mismatch and source Manifest mismatch;
5. ebuild EAPI mismatch and unsupported EAPI;
6. missing, undeclared or non-transitive eclass;
7. required `build_groups` unavailable;
8. recipe digest mismatch;
9. mutation/tampering of the pak envelope or signature.

## Deliberate limits

This is a proposed first contract, not a claim of full Gentoo compatibility. In particular, the schema does not yet represent every Portage metadata field, every EAPI helper, dynamic `SRC_URI` evaluation, arbitrary eclass behavior, or complete dependency solving. The initial implementation must support a narrow, tested subset and reject anything outside it clearly. The supported subset expands only as compatibility tests are added.

Before the first real package is built, this proposal should be checked against the selected fixture ebuild and the exact source Manifest/eclass closure produced by the Gentoo tree.
