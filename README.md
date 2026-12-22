# target-build

Gentoo build tooling, in parts. This tree holds the first part:

- `arena loadout` — builder-side target curation, including deterministic JSON rendering
  and a BLAKE3 design hash. It reuses `tcore` for atoms, package.* entries, make.conf
  variables, tree walking and the target stack.
- `tcfg` — retained as a compatibility shim over the same `arena::loadout` implementation;
  existing `/var/lib/targets` trees and commands remain supported.
- `tcore` — shared library for atoms, make.conf variables, tree walking, package.* entries
  and the target stack. No binary of its own.
- `range` — persistent on-disk stage3/test chroots. The first CLI slice can initialize
  a local stage3 archive, list ranges, execute one argv command in a private mount
  namespace/chroot with SRC, DISTFILES and PKGDIR bind-mounted, and destroy only a
  range's root while preserving its config and host data. The Streamable HTTP MCP
  server is not implemented yet.
- `grin` — the fragtoo `.nade` binary package format (crate renamed from `nade` so it
  does not share the format's word): writer, reader, verifier and extractor. Library
  crate, no binary yet; used by `arena` and `drop` later.
- `arena` — the fragtoo package manager (library + the `arena` binary). Written: the
  `module-index` trigger (`modules.dep`/`.alias`/`.softdep`/`.symbols` rebuilt from
  `.ko`/`.ko.zst` modules), the `kernel` verb — the active kernel link `/usr/src/linux`,
  which follows the booted kernel's headers tree (`kernel use <kver>` overrides it,
  `kernel use --booted` clears the override, `kernel refresh` reapplies it) — the
  installed-state database (one JSON record per package under
  `var/lib/arena/installed/<cat>/<pkg>.json`), `build [--override] <FILE.nade|ATOM>` (merge one local binary nade or resolve and install a signed channel atom with its dependencies: verify, extract, apply the conffile rule, place, record, run module-index +
  kernel-link triggers; `--override` replaces existing files instead of refusing),
  `frag [--purge] [--break-deps] <cat/pkg>` (remove a package; conffiles stay unless
  `--purge`; a removal another installed package depends on is refused unless
  `--break-deps`), `recover` (finish an interrupted operation, sweep leftovers) and
  `sweep` (re-derive the root from its records: module indexes, kernel link,
  `/etc/alternatives`, systemd preset enablement). Crash safety and a process lock: the
  whole plan is journalled durably before the first change, and every mutating run holds
  a `flock` on `var/lib/arena/lock`. The remove dependency check lives in
  `arena::depends`; when the last module under `/lib/modules/<kver>` goes, the
  `module-index` trigger sweeps the index files it wrote (`module_index::sweep`). Two
  more triggers run after every merge, remove and sweep: `arena::alternatives`
  (`/etc/alternatives` links by priority, from the manifest's `alternatives`) and
  `arena::presets` (systemd preset files decide a unit's enablement links). The channel
  verbs: `sync` (fetch + verify the signed channel into `var/lib/arena/synced`),
  `plan` (resolve the roster against the installed state: install / replace / reinstall /
  unchanged), `show` (an installed package's record, verdict and channel entries — or a
  `.nade` file's preface + manifest) and `why` (why a package is there: roster,
  dependency, dependents, verdict). `arena::config` reads `/etc/arena/arena.conf`
  (`CHANNEL`, `SITE`, optional `FINGERPRINT` pin); `arena::channel` is the signed chain;
  `arena::resolve` the resolver and classifier. The new `arena::pak` path verifies source
  paks against the configured trusted Ed25519 keys, extracts into a private temporary
  directory, and checks the schema-1 descriptor against the signed outer manifest. It
  validates recipe identity/version/revision, recipe digest and EAPI, declared eclass-file
  presence, and distfile size/BLAKE3. Its Manifest v2 subset checks SHA512 + size for the
  selected EBUILD, every AUX record, and each declared DIST; it refuses BLAKE2B-only and
  PGP-signed Manifests and does not verify MISC contents or unrelated version records.
  `arena pak verify <FILE.pak>` exposes this as a read-only command; it does **not** execute
  recipes or emit binary nades yet.

The first bootstrap tool is now `range`; its current implementation and BHOST smoke-test
requirements are documented in [RANGE-IMPLEMENTATION.md](docs/RANGE-IMPLEMENTATION.md).
The next builder milestone remains one verified source pak → one binary nade, followed by
the complete pak set (all planned roster members, init branches, `@kit` and arena's own
pak) before the first release nade set. See [the bootstrap milestone](docs/BOOTSTRAP-PAK-TO-NADE.md)
and [the proposed pak payload contract](docs/PAK-FORMAT-V1-PROPOSAL.md). The pinned recipe environment is now built by `arena::buildenv` from the pak's
signed timestamp and fingerprint, with stable paths, locale, timezone, `@kit` PATH order,
prefix-map flags and umask. The install-metadata JSONL validator (`arena::install_meta`) and embedded Linux
interposition shim (`arena::install_shim`) are now in place. The shim records device-node
and file-capability metadata and fakes ownership changes during the install phase, but is
not yet invoked by a phase runner. Still unfinished: full Manifest algorithm/signature
support, complete eclass and source-input closure, the hermetic build workspace, the
unprivileged recipe phase runner, sidecar application and packaging `$D` into a signed
binary nade.

Design and agreed conventions: see `PLAN.md`.

## Build

Rust, stable. `tcore` has no external crates; `tcfg` is a small shim over `arena`; `grin` uses `blake3`, `zstd`
(feature `zstdmt`, statically compiles libzstd via `cc`), `ed25519-dalek`, `serde`,
`serde_json`, `libc`, `time`; `arena` uses `zstd` (same libzstd), `blake3`, `grin`,
`tcore`, `ed25519-dalek`, `serde`, `serde_json`, `sha2`, `time`; `range` uses
`libc` for mount namespaces and chroot operations. External build dependencies are fetched
from crates.io on first build.

```
cargo build --release      # target/release/tcfg (opt-level 3, fat LTO, 1 CGU, stripped)
cargo test --workspace --locked  # 186 tests (tcore 25, grin 33, arena 110, range 18)
```

PGO for the host-only tools is a two-pass build (`RUSTFLAGS=-Cprofile-generate=…`, run the
fixtures, `llvm-profdata merge`, rebuild with `-Cprofile-use=…`); it needs the toolchain's
`llvm-tools` component. See PLAN.md, "LTO + PGO for the tools".

### range

```
range [--base DIR] list
sudo range [--base DIR] init bootstrap --stage3 <stage3.tar.xz> --src <SRC> --distfiles <DISTFILES> --pkgdir <PKGDIR> [--platform <id>]
sudo range [--base DIR] exec bootstrap [--cwd <guest-dir>] [--timeout <seconds>] -- <command> [args...]
sudo range [--base DIR] destroy bootstrap
sudo range [--base DIR] mcp [--listen 127.0.0.1:8787] [--token-file /etc/range/token] [--allowed-origin <origin>]...
```

The MCP server exposes range lifecycle, command execution and SRC file tools over
stateless Streamable HTTP. It binds loopback only and requires a protected bearer token.
See [RANGE-IMPLEMENTATION.md](docs/RANGE-IMPLEMENTATION.md) for setup, Origin policy,
tunnel guidance, privilege requirements and the still-pending pinned-nade seed path.

### grin (the `.nade` format)

```rust
use grin::{Compression, PackRequest, pack, verify, extract, list};

let sum  = pack(&mut sink, &PackRequest { root, manifest, compression: Compression::default(), key: Some(&signing_key) })?;
let ver  = verify(&mut reader, Some(&pinned_key))?;      // hashes + signature + no trailing bytes
let recs = list(&mut reader)?;                            // records without keeping file data
let out  = extract(&mut reader, dest, Some(&pinned_key))?; // staged, committed only after checks
```

Signing helpers for the channel root live in `grin::sign` (`sign_channels_bytes`,
`verify_channels_bytes`), domain-separated from the nade trailer.

Every manifest carries `origin` (`Release` | `Local`) and `loadout` (BLAKE3 hex of the
canonical loadout document the build was rendered from). Both are inside the hashed and
signed manifest bytes, so a release cannot be confused with a local rebuild: `pack`
refuses `origin: Release` without a valid `loadout`.

The dependency vocabulary is `deps`, `provides`, `conflicts` (never installed alongside)
and `breaks` (not installed in those versions alongside) — all stamped in the manifest.
`conffiles` lists the nade's configuration files (`etc/…` payload paths, sorted, unique,
each a regular file in the payload); the installed record keeps each one's shipped hash.
`alternatives` declares generic links served through `/etc/alternatives` (`name`, `link`,
`path`, `priority`, optional `slaves`): `link` must not be in the payload and `path` must
be a regular file in it.

### arena

```
arena [--root DIR] [--osrelease KVER] kernel              # installed kernels + where /usr/src/linux points
arena [--root DIR] [--osrelease KVER] kernel use <kver>   # override: link to linux-headers-<kver>
arena [--root DIR] [--osrelease KVER] kernel use --booted # clear the override; follow the booted kernel
arena [--root DIR] [--osrelease KVER] kernel refresh      # apply the wanted link (the boot unit runs this)
arena [--root DIR] [--osrelease KVER] build <FILE.nade|ATOM>  # merge a local nade or install a signed channel atom
arena [--root DIR] [--osrelease KVER] build --override <FILE.nade|ATOM>  # same, replacing conflicting files
arena [--root DIR] pak verify <FILE.pak>  # verify signed source pak using /etc/arena/trusted/*.pub
arena [--root DIR] [--osrelease KVER] frag [--purge] [--break-deps] <cat/pkg>  # remove an installed package
arena [--root DIR] [--osrelease KVER] recover             # finish an interrupted merge/remove; sweep leftovers
arena [--root DIR] [--osrelease KVER] sweep               # re-derive module indexes, kernel link, alternatives, presets
arena [--root DIR] sync [--channel CH] [--site SITE]      # fetch + verify the signed channel into the synced mirror
arena [--root DIR] plan [ATOM...]                         # resolve the channel roster; print install/replace/reinstall
arena [--root DIR] show <cat/pkg|FILE.nade>               # installed record + verdict + channel entries, or a .nade manifest
arena [--root DIR] why <cat/pkg>                          # why the package is there: roster, dependency, dependents, verdict
```

`--root` points at a staging root; `--osrelease` stands in for
`/proc/sys/kernel/osrelease` in tests. The override is one line in
`/var/lib/arena/kernel.link`; `/usr/src/linux` is a relative symlink
`linux-headers-<kver>`.

`build` extracts the nade into a staging tree under `var/lib/arena/tmp`, checks every
path against the installed state (a path owned by another package, or an unowned file on
disk, is a conflict and changes nothing; the message ends `pass --override to replace it`),
places the files (in-root symlinks such as a usr-merged `/lib -> usr/lib` are resolved),
writes the record `var/lib/arena/installed/<cat>/<pkg>.json`, then rewrites the module
index of any `lib/modules/<kver>` it touched and refreshes `/usr/src/linux`. `frag`
reverses it: files unlinked, only now-empty directories removed, record deleted, same
triggers.

Crash safety: before a merge or remove touches the root it writes its whole plan to
`var/lib/arena/journal.json` (durable: temp file, fsync, rename). If arena is killed
half-way, the next `build`/`frag` — or `arena recover` — rolls the plan forward (files
already placed are left alone, taken records struck, record written, triggers run,
staging removed) and sweeps leftover staging trees and half-written record temps. Every
operation that changes the root holds an exclusive `flock` on `var/lib/arena/lock`, so two
arena processes never interleave; a second one waits.

`build --override` is the same command for when the refusal is about local files you want
replaced: existing files, empty directories in the way, and files owned by another package
(every record that lists the path loses it) are overwritten by the nade's. What was
displaced is listed in the report (`overwritten (--override): N path(s)` — `was unowned
on disk` or `taken from <cp>`) and kept on the record as `overridden`. A non-empty
directory in the way is still refused, and `var/lib/arena` is never touched.

`frag` refuses to remove a package another installed package still depends on — the
error names the dependents (`cannot remove dev-libs/libfoo: app-misc/app needs
dev-libs/libfoo>=1.2 (pass --break-deps to remove anyway)`) and nothing changes. The
installed record carries the manifest's `deps` and `provides`; a dependency matches by
cp and version (`dev-libs/foo>=1.2` or `>=dev-libs/foo-1.2`, `:slot`, `:slot/subslot`) or
by a virtual / SONAME in `provides`, and only blocks when no other installed package
satisfies it. `frag --break-deps` removes it anyway and reports `dependencies broken
(--break-deps): N` with `cp needs dep` lines. When a removal leaves no module under a
`/lib/modules/<kver>` directory, the module-index trigger removes the four index files
it wrote (`module-index sweep /<dir>: no modules left, removed modules.dep,
modules.alias, modules.softdep, modules.symbols`) and the empty directory goes too.

Conffiles (the manifest's `conffiles` list, `etc/…` paths): on upgrade an unedited
conffile is replaced, an edited one is kept and the package's new version is written
beside it as `<path>.nade-new`, a deleted one stays deleted, and an unowned one left by
a `frag` is adopted. `--override` replaces conffiles like any other file. `frag` leaves
conffiles on disk; `frag --purge` removes them too.

Channel verbs read `/etc/arena/arena.conf` (`CHANNEL="<target>/<ver>"`, `SITE` — an
https base or a directory, optional `FINGERPRINT` pin: the BLAKE3 of the channel index's
fingerprint JSON). Trusted builder keys are `etc/arena/trusted/*.pub` (64 hex Ed25519
public key each). `sync` fetches `channels.json` + `.sig`, the channel index and the
zstd shards whose local copy does not match into `var/lib/arena/synced`, verifying every
link of the chain (trusted key → channels.json signature → index blake3 → shard blake3 →
shard contents); it installs nothing. `plan` reads only the synced, re-verified channel:
runtime nades only, one per cp/slot — highest matching version by dependency (`deps`,
`provides` virtuals/SONAMEs, `:slot`), `conflicts`/`breaks` respected — and prints
`install`, `replace (was =cat/pkg-old)` or `reinstall` with the reason (`[roster]` or
`[app-misc/app-1.0 needs …]`), `N to change, M unchanged`, and any installed records
not in the channel's closure. `show <pkg>` prints the installed record, its verdict
(`signed release` | `local rebuild, design unchanged` | `local rebuild, loadout
modified` | `not a release (…)`) and every channel entry for the package (all roles,
versions, slots); `show FILE.nade` reads just the preface + manifest. `why <pkg>` lists
roster membership, why the channel chose it, who needs it (in the resolved closure and
among installed packages) and the installed verdict.

`build <ATOM>` uses the same verified channel and resolver as `plan`, but makes
the selected dependency closure real: nades are fetched from the release named in
the signed shard (GitHub Pages sites use the matching `fragtoo-site` GitHub
Releases repository), checked against the shard's size and BLAKE3 `nade_id`,
verified with the trusted Ed25519 builder key, and cross-checked field-by-field
against the signed manifest and channel design hash. Multipart release assets are
checked individually and reassembled in order. Verified archives are cached at
`var/lib/arena/cache/nades/<nade_id>.nade`. All required archives are verified
before installation starts; packages are merged in dependency order through the
same locked, journalled installer as `build FILE.nade`. A matching installed
`nade_id` is a no-op, and a failed run can be repeated safely. The original
`build FILE.nade` path remains unchanged; an existing filesystem path takes
precedence over atom parsing. `--override` applies to every package in the
resolved closure.

Install: copy `target/release/tcfg` and `target/release/arena` anywhere on `PATH` (e.g. `/usr/local/bin`).

## Use

The primary builder-side curation entry point is `arena loadout`. `tcfg` remains
available with the original target-first syntax and operates on the same directories.

```
arena loadout [--root DIR] list
arena loadout [--root DIR] new <target> [--ver V]
arena loadout [--root DIR] show [target]
arena loadout [--root DIR] <target> use <atom> <flags…>
arena loadout [--root DIR] <target> kw <atom> <keywords…>
arena loadout [--root DIR] <target> mask <atom>
arena loadout [--root DIR] <target> unmask <atom>
arena loadout [--root DIR] <target> license <atom> <licenses…>
arena loadout [--root DIR] <target> env <atom> <envfile…>
arena loadout [--root DIR] <target> var NAME=VALUE
arena loadout [--root DIR] <target> drop <kind> <atom>
arena loadout [--root DIR] <target> why <package> [flag]
arena loadout [--root DIR] render <target>

tcfg [--root DIR] list
tcfg [--root DIR] new <target> [--ver V]
tcfg [--root DIR] <target> [show]
tcfg [--root DIR] <target> show <package>
tcfg [--root DIR] <target> use <atom> <flags…>     flag | -flag | -*
tcfg [--root DIR] <target> kw <atom> <keywords…>     ** * ~* ~arch -tok
tcfg [--root DIR] <target> mask <atom>
tcfg [--root DIR] <target> unmask <atom>
tcfg [--root DIR] <target> license <atom> <licenses…>
tcfg [--root DIR] <target> env <atom> <envfile…>
tcfg [--root DIR] <target> drop <kind> <atom>
tcfg [--root DIR] <target> why <package> [flag]
tcfg [--root DIR] <target> repo
```

Stack root: `--root DIR`, else `TCFG_ROOT`, else `/var/lib/targets`.
`HOST` (any case) always means the live host config: `/etc/portage` and
`/etc/kernel/config.d` (override for testing with `TCFG_HOST_PORTAGE` /
`TCFG_HOST_KERNEL`). It can never be created or listed as a stack target.

## What `new` creates

```
<root>/<target>/
  make.conf                 TARGET, VER, PKGDIR="/var/cache/binpkgs/${TARGET}/${VER}"
  package.use/ …            (all package.* kinds + env/)
  kernel/config.d/
  world
  repos.conf/00-gentoo.conf main repo at /var/db/repos/gentoo (shared, ro in a run)
  repos.conf/local.conf     [local] location = /var/db/repos/local, masters = gentoo
  repo/                     kept local ebuild overlay: drop <cat>/<pkg>/<pkg>-<ver>.ebuild here
    metadata/layout.conf    masters = gentoo, thin-manifests = true
    profiles/repo_name      local
```

`<target>/` is the bind source for `/etc/portage` in a build chroot; `repo/` is
bound to `/var/db/repos/local` and is kept between runs.

## Behaviour notes

- USE tokens: bare `flag` enables, `-flag` disables, `-*` clears, `VAR: v1 v2`
  replaces a USE_EXPAND group. A leading `+` (`+cuda`) is rejected with an
  error — package.use has no `+` form and tcfg never writes one. `-*` is kept
  in the written line (it clears flags inherited from less specific entries).
- accept_keywords tokens: `arch`, `~arch`, `*`, `~*`, `**`, and removals
  `-tok` / `-*`. Validated before writing: garbage such as a shell-expanded
  unquoted `**` is rejected, not stored. Stacked like Portage's keyword
  manager; `-*` and `-tok` stay in the line. `**` (the keywordless/live-package
  entry) is written as `=cat/pkg-ver **`. Quote it in the shell: `kw <atom> '**'`.
- Atoms: Portage grammar. A bare `cat/pkg-1.2.3` given to tcfg is stored as
  `=cat/pkg-1.2.3`; `>=`, `<=`, `~`, `=*`, `>`, `<` appear only when written.
  `:slot` and `::repo` pass through.
- Writes go to `package.X/<category>/<package>` (one file per package, atom
  lines sorted least → most specific by Portage's `best_match_to_list` scale).
  An atom that already exists gets its line updated in the file where it lives.
  If the tree uses the older `package.X/<cat>/<pkg>/<file>` directory layout
  (e.g. a hand-kept HOST), a new atom is written as a new file inside it and
  nothing existing is rewritten.
- Reads follow Portage's own recursive listing rules (skip `.…`, `…~`, VCS dirs).
- `why` lists every matching entry least → most specific with file:line, then
  stacks USE tokens (`-*`, `-flag`, `flag`, `VAR: values…`) and reports
  the last token that set a flag. It also stacks ACCEPT_KEYWORDS (global +
  package.accept_keywords) and reports the accepted set; `why <pkg> '**'`
  (or `~amd64`, `*`, `~*`) answers for a keyword token directly.
- Host keys and everything not in the target layer are never touched.
