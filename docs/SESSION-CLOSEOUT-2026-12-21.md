# Fragtoo Session Closeout — 2026-12-21

## Resume point

**Working repository:** `andiallen1979/Fragtoo`  
**Working branch:** `development`  
**Development HEAD:** `c62b4d447fb021234ed973634999a7a0dfd791d4`  
**Main HEAD:** `9a2fda1451670b2b1f47d7ffd48e9eb96a516230` (unchanged; do not switch work to main)  
**Latest CI:** [Rust CI run 50939724675](https://github.com/andiallen1979/Fragtoo/actions/runs/50939724675) — completed successfully, **202 passed, 0 failed**.

Resume from this exact development HEAD. Do not redo the package-atom, loadout, or build-environment work below.

## Completed and verified

### 1. Import and repository baseline

- Recovered Fragtoo source imported and committed as `9a2fda1`.
- `main` and `development` were created from the imported baseline.
- `development` is the active engineering branch. `main` remains at the initial import.

### 2. Signed-channel package installation

Implemented `arena build <ATOM>` while preserving `arena build <FILE.nade>`.

The atom path:
- Reads the configured, already-synced, signature-verified channel and resolves the dependency closure.
- Fetches release assets (including multipart assets), verifies part sizes and BLAKE3 digests, then verifies the complete signed nade against trusted builder keys.
- Cross-checks archive identity, size and signed manifest fields against the signed channel shard.
- Caches verified archives by `nade_id` under `var/lib/arena/cache/nades/`.
- Prepares and verifies the required archives before installation, then delegates to the existing locked, journalled merge path in dependency order.
- Skips matching installed `nade_id`s and preserves the `--override` behavior.

The C shim's GCC `fchownat` nonnull-warning issue was corrected in `34968d5`.

**Validation:** [CI run 50937710558](https://github.com/andiallen1979/Fragtoo/actions/runs/50937710558) succeeded with **198 passed, 0 failed**.

### 3. Move target curation into arena

- The curation implementation now lives in `arena::loadout`.
- The primary entry point is `arena loadout`.
- `tcfg` is now a compatibility front end to the same implementation; it depends on `arena`, not a duplicate copy of the curation code.
- Existing target directories and the target-stack model are retained.
- `render` emits deterministic canonical JSON and its BLAKE3 design hash.
- `var` updates a make.conf assignment while preserving comments and unrelated lines.
- Target stack creation provisions the package configuration and patches directories.

The final dispatch correction is `fe5e561`.

**Validation:** [CI run 50938955399](https://github.com/andiallen1979/Fragtoo/actions/runs/50938955399) succeeded with **202 passed, 0 failed**.

### 4. Deterministic build environment contract

Added `crates/arena/src/buildenv.rs` and exported it as `arena::buildenv`.

`from_validated_pak` constructs a deterministic build environment from a validated source pak, signed outer manifest, declared build groups and guest-visible paths. It validates package/recipe identity, EAPI, the signed build timestamp, guest paths and availability of required `@kit` bin directories. It supplies:
- `SOURCE_DATE_EPOCH` from the pak's signed `built.at`.
- Fixed `/build/<category>/<package>`, `work`, `temp`, `image` and `/build/home` paths.
- A controlled environment map, ordered `@kit` PATH entries, and compiler prefix-map flags.
- `umask 022`.

This is an environment constructor only. It does **not** create a chroot, drop privileges, run a recipe, apply install metadata or pack a nade.

**Current HEAD:** `c62b4d4` — [commit](https://github.com/andiallen1979/Fragtoo/commit/c62b4d447fb021234ed973634999a7a0dfd791d4).  
**Validation:** [CI run 50939724675](https://github.com/andiallen1979/Fragtoo/actions/runs/50939724675) succeeded with **202 passed, 0 failed**.

## Exact next milestone

Implement the source-builder execution path described in `PLAN.md` as the first end-to-end:

```text
arena build <FILE.pak>
```

This is the spawn/recipe-runner milestone: accept one trusted source pak, execute its recipe in the controlled build environment as the unprivileged `builder`, and produce one nade that passes the format verifier. Start with one package as an engineering smoke test; do not broaden to the full package roster until this path works.

### Required implementation sequence

1. Re-read the build execution and bootstrap sequence in `PLAN.md` (especially the source-pak → one-nade smoke test and the unprivileged install contract).
2. Inspect and reuse the current `arena::pak` validation, `arena::buildenv`, embedded `arena::install_shim`, `arena::install_meta` parser, and range infrastructure. Avoid parallel implementations.
3. Add a dedicated recipe execution path. **Do not use the current `range exec` unchanged for recipes:** it launches commands as root in its chroot. Recipes are untrusted shell code and must execute as the unprivileged `builder` user.
4. Construct the chroot/mount plan so the verified pak and toolchain inputs are read-only, writable build/work/temp/image locations are isolated, and shared source/distfiles/package caches are mounted only with the intended permissions. Never expose signing keys or writable publish configuration to the recipe environment.
5. For the install phase, pass the embedded `LD_PRELOAD` shim and an append-only sidecar descriptor. Keep the sidecar outside the writable image directory. The shim records only the privileged metadata operations specified in `PLAN.md`; it must not grant the recipe root.
6. After the recipe exits, parse the sidecar with `arena::install_meta`, independently validate every referenced image path, apply device/capability metadata from the trusted root-side packer, and pack the image into a nade.
7. Verify the produced nade with `grin::verify`. Keep signing/publishing outside the untrusted recipe chroot, as required by the plan.
8. Add tests for UID/privilege enforcement, mount permissions, controlled environment, timeout and process cleanup, sidecar validation/application, failure cleanup, and a complete one-pak → one-nade fixture.

## Known boundaries — do not mistake these for completed work

- `buildenv` exists and passes tests, but no recipe runner consumes it yet.
- `install_shim.c` and the embedded shim build exist; shim execution/FD handoff is not yet integrated into a complete install phase.
- `install_meta` parses and validates JSONL sidecar records; root-side application to the image and nade pack integration remain incomplete.
- `arena::pak` verifies and extracts trusted source paks and validates the descriptor and inputs; it does not execute the recipe.
- `range exec` currently runs commands as root and is not an acceptable substitute for the unprivileged recipe runner.
- No first self-built pak → nade smoke test has been completed yet.
- Do not claim that Fragtoo can yet build packages from source.

## Resume commands on ZN2

```bash
cd ~/src/Fragtoo
git switch development
git pull --ff-only
git status --short
git log -6 --oneline --decorate
```

Confirm the local `development` HEAD matches `c62b4d4` before editing. Then start with the build execution section of `PLAN.md` and the source-builder milestone above.

## Working rule

Keep all new work on `development`. Preserve the current local-nade and channel-atom build paths. Make each privilege boundary explicit and test it; never run recipe code as root. Update this closeout at the end of the next session with the new HEAD, CI result, verified features and next unfinished step.
