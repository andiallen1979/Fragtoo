# Bootstrap milestone: one source pak to one binary nade

Status: **pak intake and Manifest subset are implemented; rootless builder execution is not started**  
Scope: one-pak engineering smoke test within the bootstrap sequence; the stage3 chroot is provided by `range`.

## Why this is next

The current workspace already has the binary-package half:

- `grin` writes, reads, verifies and extracts the shared `.nade` / `.pak` envelope.
- The manifest requires `kind = "bin"` plus a `role` for installable nades, and accepts `kind = "src"` without a role for source paks.
- `arena` can merge a binary nade into a root, and explicitly refuses to install a source pak.

The missing capability is the builder path: take one verified source pak, execute its recipe in an isolated build environment, and write a verified binary nade. This is the first proof that the project can build packages itself.

## Plan revision to respect

The older `tbuild (next milestone)` sketch in `PLAN.md` describes a throwaway QCOW2, NBD, Btrfs and `emerge` pipeline. The later **Bootstrap — manual stage3, first clean build, self-built chroot** section replaces that approach:

- BHOST is a bootstrap/research host, not part of the product.
- The bootstrap environment is an on-disk Gentoo stage3 chroot.
- Gentoo supplies the initial compiler/toolchain and is read for package/eclass discovery.
- Portage is not the package-build pipeline. `arena` runs the recipe phases.
- The first engineering smoke test is one pak → one nade. After it works, assemble the complete pak set before the first release nades: all planned roster members, every declared init branch, `@kit` paks and arena's own pak. Rebuild arena from its own pak, replacing the bootstrap binary compiled with the stage3 toolchain.

Do not implement the old QCOW2/NBD/`emerge` workflow as the next milestone. The eventual release builder is `arena`'s builder path (`spawn` / `drop`), not a second package manager.

## Implementation status

### Implemented on `development`

- The `arena::pak` validator reads canonical schema-1 `metadata/pak.json`.
- Source paks are opened as `kind: "src"`, require no binary `role`, and are extracted only after verification with an explicitly supplied trusted Ed25519 public key.
- Extraction refuses an existing destination and removes partial output on validation failure.
- The inner recipe path is tied to `cp`, version and revision in the signed outer manifest; its BLAKE3 recipe digest and literal EAPI must match.
- Declared eclass files must exist as regular files without symlink path components.
- Declared distfiles must match their descriptor size and BLAKE3 digest.
- Gentoo Manifest v2 validation checks SHA512 + size for the selected EBUILD, all AUX records, and each declared DIST. It intentionally refuses BLAKE2B-only records and PGP-signed Manifests; it does not verify BLAKE2B, MISC file contents, or unrelated version records.

### Not implemented yet

- Resolving `SRC_URI` to prove the descriptor contains every source input the ebuild can request.
- Proving the complete transitive eclass closure or checking `inherit` calls at execution time.
- Full Gentoo Manifest hash-algorithm support and Manifest signature verification.
- The pinned build-environment contract is implemented in `arena::buildenv`: source
  `built.at` → `SOURCE_DATE_EPOCH`, C locale/UTC, fixed `/build/<cat>/<pkg>` paths,
  ordered `@kit` PATH, compiler prefix maps and `umask 022`.
- `arena::install_meta` now strictly parses the versioned JSONL sidecar contract for
  device-node metadata and Linux v2/v3 `security.capability` values, validates paths and
  modes, and bounds input size/record count.
- `arena::install_shim` is compiled as a small Linux shared object and embedded in the
  arena binary. It intercepts install-phase `chown` calls as successful no-ops and records
  device-node and `security.capability` operations to the sidecar descriptor. The shim is
  not yet invoked by a recipe runner; metadata application and archive packing remain
  separate pending work.
- A fresh build workspace/chroot, unprivileged phase runner, install-metadata sidecar,
  and the actual pak-to-nade pack-and-verify path.
- The fakeroot-style install shim and sidecar for ownership, device nodes and capabilities.
- Packing `$D` into a binary nade, reopening it with `grin`, and the `arena build <FILE.pak>` command path.

No source recipe is executed by the current implementation. The package remains an inert, verified input until the remaining build-execution and input-closure checks are implemented.

## Bootstrap order after the smoke test

Yukie's saved v24 pak-first note is more specific than the abbreviated sequence in
older plan drafts, but its earlier multi-init axis was superseded by the later
systemd-only ruling. Preserve this order after the range and one-pak engineering proof:

1. Assemble the full pak set for the complete planned roster and all planned stages,
   including every `@kit` group and arena itself.
2. Build arena from its own pak and replace the bootstrap binary compiled by the stage3
   toolchain. The release mechanism must come from the package set, not remain a BHOST
   artifact.
3. Produce the first binary nade set from those paks for the planned stages. Fragtoo is
   systemd-only: there is no init axis, `INIT` setting, init suffix or per-init manifest.
4. Run the clean start-to-finish reproducibility gate and pin the pak, nade and seed set.
5. Create a fresh clean test range per test run. A failed bed is destroyed and reseeded,
   never repaired in place.
6. Seed the next clean chroot from the pinned nades (not stage3) and hand that
   self-sufficient environment to Yukie through the HTTPS MCP bridge.

The one-pak-to-one-nade smoke test proves the builder path; it does not authorize a partial
release nade set or replace the complete pak-set prerequisite.

## First vertical slice

### 1. Inspect and validate the pak

The input must be a `grin` envelope whose manifest says `kind: "src"`. Read and validate its manifest, verify its envelope hashes and signature according to the selected trust policy, and reject malformed or incomplete input before executing anything.

A source pak is never merged into the install root. Extraction is into a newly created, private build workspace. It must not be possible for a pak path to escape that workspace.

The current manifest already provides package identity, slot, map, channel, fingerprint, USE facts, dependency facts, provenance and the recipe identifier. The first builder implementation must document any metadata that is still supplied by the bootstrap loadout rather than silently guessing it.

### 2. Establish a hermetic build workspace

Create a fresh workspace for each build. Its writable areas are limited to the package work directory, temporary directory, install image (`$D`) and explicit build outputs. The host's live filesystem, package database, signing key and publish configuration are not exposed to recipe code.

The environment is pinned as described in **Build execution** and **Reproducible builds** in `PLAN.md`: locale, timezone, umask, identity, HOME, paths and timestamps are explicit inputs. Distfiles and recipe support files are inputs; the build must not silently fetch unpinned content.

### 3. Run the recipe without root

Recipe phases run as an unprivileged `builder` identity. Root is reserved for arena's setup, controlled extraction and final packaging operations; it is never the recipe's identity.

The install phase needs the fakeroot-style sidecar described in `PLAN.md` to record operations that an ordinary user cannot perform directly:

- ownership changes (`chown`, `lchown`, `chgrp`);
- device-node requests (`mknod`);
- file capabilities and supported extended attributes.

The sidecar records intent; it does not grant the recipe host-root authority. Arena later validates and incorporates those records into the payload. Unsafe paths, unsupported metadata and forbidden privilege bits must fail closed.

### 4. Produce a binary nade

Package the staged install image with `grin` as `kind: "bin"`. For the first bootstrap test, keep the package role and build metadata explicit; do not infer a runtime/dev/tool split before that split is implemented in the builder.

The output records the recipe digest, package identity, fingerprint, resolved build facts and build timestamp. It is written to an explicit output path, not installed as a side effect of compiling.

The builder then reopens and verifies the output with `grin`. A successful command reports the output path, package atom, `nade_id`, signature state and build log location. A failed build leaves no install-root changes and cleans its temporary workspace unless an explicit diagnostic-retention option was selected.

### 5. Keep the installer and builder roles separate

The existing binary path remains unchanged: `arena build <FILE.nade>` verifies and merges an installable binary nade into the selected root.

The source path is a build operation: `arena build <FILE.pak>` executes the source pak and produces a `.nade`; it does not install that result automatically. The command dispatches based on the verified manifest kind, not only on a filename suffix. An output option/path must make the destination unambiguous.

## Acceptance criteria

The milestone is complete only when an integration test demonstrates all of the following:

1. A fixture source pak can be opened and verified; a tampered manifest, payload or signature is refused.
2. A deliberately small recipe completes the supported phases in a disposable build root as the unprivileged builder.
3. The recipe cannot write outside its allowed workspace or modify the host/install root.
4. The install image is converted into a binary nade with the correct package identity and metadata.
5. `grin::verify` accepts the produced nade, and `grin::open` reports `kind: "bin"`.
6. Passing the source pak to the install/merge library remains refused; source packages are never installable.
7. A failed phase produces a clear error and does not leave a partial nade or mutate the install root.
8. Re-running the fixture with identical pinned inputs produces the same `nade_id`, or gives a precise report of the differing inputs/files.

## Deliberately out of scope for this first slice

- Resolving and building the whole map or `@base` roster.
- `loadout`, `spawn`, `drop`, publishing channels or GitHub Releases.
- Local rebuild UX, `@kit`, runtime/dev/tool splitting and dependency-closure rebuilds.
- Kernel, firmware, desktop and server package sets.
- A complete compatibility implementation for every Gentoo EAPI/eclass.

The first fixture should use the smallest recipe that proves the execution contract. EAPI/eclass compatibility then grows against real packages, with each supported helper and phase covered by tests. No compatibility should be claimed merely because an arbitrary ebuild parses.

## Implementation sequence

1. Define and test the pak payload layout and required build metadata.
2. Add a source-pak reader/validator that cannot be confused with the install/merge path.
3. Add the build workspace, pinned environment and phase runner.
4. Add the unprivileged execution boundary and sidecar metadata capture.
5. Connect the install image to `grin::pack`, then reopen and verify the result.
6. Add the end-to-end fixture and failure/security tests.
7. Update `PLAN.md` and `README.md` with only the behavior that is actually implemented and tested.

This document narrows the next engineering step; it does not mark the pak builder as implemented.
