# target-build — plan

fragtoo build and packaging tooling. Several parts, each named for its job; `fragtoo` names
the distribution as a whole.

## Language

Rust, all of it. `arena` (one binary — builder and client are the same program, different
verbs), `range` (the dev chroot / MCP server) and the shared core are Rust crates in one
workspace, built as static binaries (musl; no runtime interpreter or shared-lib tail to
carry). Portage's ~139k lines of Python in `lib/portage` + `bin` are
**reference only** — an oracle for behaviour and grammar questions, never linked, never
executed by fragtoo. Recipe phases (bash) are the one thing still executed by another
program: `arena` forks bash and runs them, bash being part of base-system.

## Licence — GPL-2.0-or-later; take code where it fits (agreed 2026-12-21)

fragtoo is **free software** and is meant to spread: the goal is wide adoption, so the code
is opened, not held. Portage (GPL-2), dpkg and apt (GPL-2+) were checked for exactly this
reason — where their code fits we take it, where it does not we write our own.

- **The licence is `GPL-2.0-or-later`** (SPDX), on the whole workspace: `LICENSE` at the
  root (GNU GPL v2 text), `license = "GPL-2.0-or-later"` in every crate, SPDX header in
  every `.rs` file. Outbound = inbound: contributions come in under the same licence, no
  CLA, no copyright assignment.
- **Why v2 *or later* and not v3-only:** it is the licence that can take code from all of
  the projects whose behaviour we borrow — Portage is GPL-2 (only), dpkg/apt are GPL-2+.
  A GPL-3-only project could not copy Portage's code at all; `GPL-2.0-or-later` can copy
  any of them and the combined work may still be moved to GPL-3 later if that is ever
  wanted. GPL-2+ code copied in needs no separate licence decision — the crate already is.
- **What anyone gets:** use, modify, redistribute, sell; private changes carry no
  condition. A distributed modified version stays GPL-2+ with source available and notices
  kept. The *name* fragtoo is not part of the copyright licence (a fork picks its own
  name), the code is.
- **What it does not cover:** the nades and paks `arena` builds are output, not derived
  code; each recipe and each packaged program keeps its own upstream licence (GPL, MIT,
  BSD, Apache…). The workspace's dependencies are all permissive and compatible —
  `blake3` CC0-1.0/Apache-2.0, `zstd` and `ed25519-dalek` BSD-3-Clause, `serde`/
  `serde_json`/`libc`/`time` MIT/Apache-2.0.
- State today: `LICENSE`, the three `Cargo.toml` licence fields and 16 SPDX headers are in
  the tree; `cargo test --workspace` passes (44 tests).

## fragtoo — naming (agreed 2026-12-21)

Single theme: 2000s-era arena shooter (UT / Quake III register). `fragtoo` is the distribution
(wherever "Gentoo" would be); its package manager is `arena`, with verbs rather than an `e*`
command family. Portage/emerge/ebuild vocabulary is retired in fragtoo's own words; the
Gentoo-shaped input (profiles, `package.*`, recipe files as read today) is an import format
until the fork has its own dialect.

| concept | fragtoo word | old word |
|---|---|---|
| distribution | **fragtoo** | Gentoo |
| package manager (one binary, verbs) | **arena** | Portage / emerge |
| built binary package, `.nade` | **nade** | binpkg / gpkg |
| source package, `.pak` (recipe + source inputs) | **pak** | src package / ebuild + distfiles |
| curated config layer for one target | **loadout** | `/etc/portage` config |
| one build run, fresh stage3 → outputs | **spawn** | `tbuild` wrapper |
| atom set a target installs (`@roster`) | **roster** | `world` |
| package tree | **map** | repo / ebuild tree |
| build toolchain set you opt into (`@kit`) | **kit** | base-devel / `@system` build tools |
| persistent dev chroot on disk, driven over MCP | **range** | – |
| crate that writes/reads `.nade` files (`grin`, renamed from `nade` 2026-12-21) | **grin** | `nade` crate |

Two package kinds, one envelope: a **nade** is built and installed; a **pak** is the source
package (recipe + upstream sources) a nade is built from and is never installed. The file
is `.pak`; inside it is the same `nade` envelope (preface, manifest, payload, signature) with
manifest `kind` saying which kind it is — see "Bootstrap".

`arena` is **one binary on both sides**: the builder and the client run the same program, and
the verb names the role — there is no separate builder tool.

- **Client / packager / installer** (every machine): `sync`, `plan` (resolve, print, write
  nothing), `build` (anything: compile or unpack), `frag` (remove), `show`, `why`, `sweep`
  (clean), plus the source door (`build @kit`, `build <pkg> <change>`, `build -e`).
- **Builder** (a fragtoo machine holding the signing key and publish config): everything
  above plus `loadout <target>` (curate a target's config layer), `spawn` (one-shot
  clean-room build run), `drop` (sign a completed run's nades + index and publish them as a
  release).

`range` is its own binary (persistent dev chroot, MCP server), not an `arena` verb.

Two reserved names, not product words: **`HOST`** is the machine with fragtoo installed
(its live `/etc/portage`, `/etc/kernel/config.d`); **`BHOST`** is the Gentoo build host used
once to bootstrap the first channel and then gone. See "Identity of a target".

Sides: **builder** (a fragtoo machine: curate → spawn → drop) and **packager** (the client
side of the same binary: sync → plan → build/frag, installs nades only) — roles of one
`arena`, not two programs. Contract between them: the nade and its signed channel index.

Release: `fragtoo-site` (GitHub Pages, static) holds `channels.json` + `index/<channel>.json`
shards (fingerprint: march, global USE, keywords, compiler, atoms); GitHub Releases hold the
nades, one asset per nade (≤1000 assets/release, each <2 GiB, no stated total/bandwidth cap).
Channel = `<TARGET>/<VER>`. Client pins the builder's public key; no recipe runs from the
network on a user's machine. Cloud-drive repo sources: dropped.

Current crate/binary names (`tcfg`, `tcore`, `grin`, `arena`, `range`) are the product names. The former standalone `tbuild` wrapper is retired; the builder path belongs to `arena`.

| Part | Name | Status |
|---|---|---|
| Config curator for one target's Portage config layer | `tcfg` | current workspace tool |
| Shared library (no user-facing name) | `tcore` | current workspace crate |
| Binary package manager and builder (one binary, client + builder verbs) | `arena` | client path implemented; pak builder and release verbs in progress |
| Persistent bootstrap and test chroot, CLI + MCP server | `range` | CLI + loopback MCP implemented; BHOST validation and pinned-nade seed init pending |

## Flow — binary first (agreed 2026-12-21)

fragtoo is a binary-release distribution in which source is a tool, not a prerequisite.
The unit of the system is the **nade**; a **pak** (recipe + sources) is only the record of how a
nade was made.

```
builder:  map + loadout → spawn → signed nades + channel index       (the release)
client:   pick channel → sync → plan → build → run                   (installs nades)
override: arena build <pkg> <change> → local nade, origin=local      (only now runs a recipe)
local:    arena build @kit → [arena build <pkg> <change> | arena build -e]
          → local overlay (own key, origin=local, never a release)
```

- **The client path has no flags in it.** `arena plan` resolves against the signed channel
  index alone: atoms, versions, slots, providers, deps, and what each nade was built with.
  `use.on` / `use.off` in a nade manifest are stamped facts you can read (`arena show`),
  never knobs you have to answer.
- **No profiles, no global USE, no USE_EXPAND on a client.** Everything that used to be
  `make.conf`, `package.*` and `profile/` is the builder's loadout. What a client selects
  is a channel, and a channel states the platform it was built for.
- **A channel's `fingerprint` is its platform contract** — arch, march, cflags, ABI
  (C library: `glibc` or `musl`), keywords, USE baked into every nade in the channel.
  Choosing a channel is like choosing a Debian arch, not configuring a build. Any machine
  that matches runs the signed binaries as they are. There is one init — systemd bakes into
  every channel the same way (see "Boot and init").
- **Features are variants, not settings.** Where a package is published in two flavours,
  the shard lists two nades for the same atom differing in `use`. `arena plan` takes the
  channel's default; asking for another flavour is an explicit choice.
- **Changing anything is a per-package local rebuild.** `arena build <pkg> cuda` names a
  package and a change (a USE change, or a patch dropped in the patches directory): the
  resolver looks for a nade in the channel matching the new
  requirement; finding none it builds that package from its pak — and whatever must
  follow — as `origin: local` nades, while everything else stays on the signed channel.
  Those are never published and never mistaken for releases.
- **Source is not a second repository.** Debian's `deb` / `deb-src` split collapses into
  nades (what every client installs) and paks (recipe + sources — read only by a build
  that actually has to compile). A normal install never fetches or runs a pak.

### Usability first — the source door is its own interface (agreed 2026-12-21)

fragtoo chooses **usability over customization extreme**: the ordinary machine is
installed, not configured. Source build stays available in full, but behind its own
interface and by explicit choice.

- **The normal path has two choices and no more** — a channel (`<target>/<ver>`) and a
  stage (`base`, `server`, `graphical`, `kde`, …). Everything else is decided by the release.
- **The source interface is a separate door.** `arena build @kit` installs a toolchain;
  `arena build <pkg> <change>` rebuilds one package (and what must follow) from its pak
  as `origin: local`. That is the whole customization surface: named verbs, taken on
  purpose; a user who never types them never sees a recipe, a pak or a compiler.
- **Nothing from the builder's loadout ships as client configuration.** No `package.use`
  tree to edit, no `package.env`, no `env/`, no make.conf knobs on a fragtoo machine. The
  `/etc/arena` package.* trees, env files and patch directory exist as inputs to the
  source door — created when a user takes that door, not part of a plain install.
- **A machine that never builds reads only signed data.** `plan`, `build`, `frag`, `sync`
  work from the channel index and nades; paks are fetched only by a source-door build.

### `@kit` — build tools are an option, not part of the system

The toolchain needed to compile is not carried by default. It is a named atom set in the
channel — `@kit` — published as ordinary signed nades like everything else.

- A channel lists its kit groups in the channel index (`"kit": {"c": [...], "rust": [...],
  "python": [...]}`). A channel published runtime-only lists no kit and supports no local
  rebuilds; the mismatch or the requested change has to go to a channel that has one.
- The default roster does not include `@kit`. A handheld or console channel ships only
  what the machine runs: no gcc, no binutils, no rustc, no make, no headers.
  `arena build @kit` — or one group, `arena build @kit:rust` — installs the prebuilt
  toolchain from the same channel as signed nades. It is a download, never a bootstrap
  compile.
- With the kit present the local-rebuild door works: a pak's recipe names the kit group it
  needs (`build: ["rust"]`); `arena build` pulls any missing group atom from the channel as
  a nade, takes the pak from the map, unpacks its sources, runs its recipe, and writes a
  `local` nade.
- `arena frag @kit` removes it. Nothing else marks a package as "buildable" — there is no
  flag to turn on, only the set to install.
- The builder's own spawns still start from a full stage3 and always have a toolchain;
  `@kit` is a published-channel concept, not something the builder runs on.

`@kit` is the suggested name; the noun is open to rename.

## The split — no-toolchain userland, dev files and tools, after Debian (examined 2026-12-21)

Debian is the reference because it has run this split for decades: a default install has no
compiler at all, every shared library ships as a runtime package plus a separate development
package, and the toolchain is one opt-in metapackage. The pieces worth copying:

| Debian | what it is |
|---|---|
| `libfooN` | runtime shared library, `N` = the SONAME major; `Multi-Arch: same`; files in `/usr/lib/<triplet>` |
| `libfoo-dev` | headers, the unversioned `libfoo.so` link, `*.pc`, static `*.a`, cmake/aclocal files; `Depends: libfooN (= ${binary:Version})` — an exact version match |
| `build-essential` | opt-in metapackage (gcc, g++, make, libc6-dev, dpkg-dev) — says of itself that if you do not build packages you do not need it |
| `Build-Depends` | per source package; separate from runtime `Depends`, pulled only to build |
| `dpkg-shlibdeps` with `symbols` / `shlibs` | runtime deps derived from ELF `DT_NEEDED` and exported symbols, not hand-listed |
| `Rules-Requires-Root: no` | modern builds run as an ordinary user — no fakeroot needed |
| frozen stable + `+deb12u1` | a fix lands in stable as a revision of the *same* upstream version, never a version bump |
| `~bpo` backports | backport versions sort below the next release so a dist-upgrade replaces them |

### The three roles — one field on the nade, no separate vocabulary

Every nade declares `role` in its signed manifest:

| `role` | holds | installed by a plain machine | comes from |
|---|---|---|---|
| `runtime` | programs, versioned shared libraries and their SONAME links, data, locale, units, conffiles | yes — the whole userland, every stage, every seed | signed channel, `sync → plan → frag` |
| `dev` | `/usr/include/**`, `*.a`, the unversioned `libfoo.so` link, `*.pc`, cmake/aclocal files, `*-config`, CRT start files | never | only into a throwaway build root, or as an explicit build dep |
| `tool` | compilers, binutils, make, pkgconf, cmake, rustc/cargo, kernel build tools | never unless installed | `arena build @kit[:group]` — a download, never compiled |

- **`runtime` is more than "no gcc".** `libgcc_s.so.1` and `libstdc++.so.6` (compiler-project
  runtimes), `libc.so.6` + the loader, the Python/Perl interpreters, kernel modules and
  `@base` all live here. No `/usr/include`, no `*.a`, no `*.pc` exists on such a machine.
- **`dev` is the same pak's second product, cut by rule — recipes do not change.** One pack
  run walks the staged `$D` and splits by path and ELF facts:

  | rule | goes to |
  |---|---|
  | under `/usr/include/` | `dev` |
  | `*.a` (incl. glibc's `crt1.o`, `crti.o`, `crtn.o`, `libc_nonshared.a`) | `dev` |
  | `*.so` symlink that is the unversioned link name (not the SONAME target) | `dev` |
  | `*.pc`, `**/cmake/**`, `**/aclocal/**`, `bin/*-config` | `dev` |
  | `*.la` | dropped — not shipped in either |
  | everything else | `runtime` |

  So `sys-libs/glibc` produces a runtime nade (`libc.so.6`, locale) and a dev nade (headers,
  CRT objects); `sys-libs/zlib` produces `libz` runtime and `libz` dev. A package with no dev
  content produces one nade.
- **Links stay in the runtime nade.** The dev nade holds the unversioned `libfoo.so` link,
  which points at the SONAME file (`libfoo.so.1`), and it is the target that keeps it in the
  runtime nade. `provides` on the runtime nade carries the SONAME (`libfoo.so.1`), which is
  how a rebuild detects an ABI change.
- **Dev nades depend on their runtime nade exactly** — `=cat/pkg-<ver>` — the Debian
  `libfoo-dev → libfooN (= version)` rule. The dependency is inside `deps` as an atom with
  operator `=` and the same `cat/pkg`.
- **The channel lists `role` in the shard entry** (`runtime` and `dev` nades of one atom at
  the same version both appear; `tool` nades appear just like any others in `@kit`). `arena
  plan` for an install only ever resolves `runtime`; so do seeds, ISOs and stage3 tarballs.
- **What a client build sees is assembled per build, then thrown away**: the installed
  runtime closure + the `dev` nades of the package's declared build deps + the `@kit` groups
  the recipe names (`build: ["c"]`, `["rust"]`, `["kernel"]`…), compiled as the unprivileged
  builder uid, result to the local overlay, build root discarded. Nothing a build installs
  lands in the live root.
- **`@kit` is the `build-essential` counterpart**: an opt-in metapackage from the same
  channel, its groups listed in the channel index under `"kit"`.

### Stability discipline — the part of Debian that earns the word

- **A channel is a frozen stable suite.** Once `<TARGET>/<VER>` is published its nades do
  not change. A fix is a new `VER` on the same line (`0.0.2`), built by the same loadout with
  the patch added — never a silent replacement inside `0.0.1` and never an upstream bump.
- **No SONAME change inside a line.** A soname bump is a planned transition (slot/subslot
  metadata, every reverse dependency rebuilt) and belongs to the next line/channel, the way
  Debian does transitions in unstable before testing ever sees them.
- **`runtime` vs `dev` is the ABI boundary.** The runtime nade's `provides` names the soname;
  a consumer's `deps` names it too. `arena plan` refuses a root where a binary's required
  soname is not provided, instead of letting the loader fail later.
- **No toolchain in the default set, in a fresh channel or a seed.** A machine that never
  compiles is the normal customer: no compiler, no headers, no `.a`, no `*.pc`. The source
  door (`@kit`, dev nades, patches) is the second product, taken only on purpose.
- Not borrowed from Debian: separate package *names* for dev (`libfooN` / `libfoo-dev`).
  fragtoo keeps one atom per package and puts the distinction in `role`, so names never
  encode packaging accidents; `arena show <pkg>` lists both roles at one version.

### dpkg and apt themselves — licence and feasibility (checked against upstream 2026-12-21)

The question that follows from taking the split: do we *modify dpkg and apt*, or only take
their model? Checked from the actual sources (`guillemj/dpkg` at 9de4833, 2026-12-12;
`Debian/apt` at 6b12812, 3.1.12).

| | dpkg | apt |
|---|---|---|
| licence | **GPL-2+** overall (`debian/copyright`; one public-domain file) | **GPL-2+** overall (`COPYING`; a few Expat / BSD-3 files, one curl-licensed `methods/connect.c`) |
| size | ~61.5k lines C/H (`src`, `lib`, `utils`, `dselect`) + ~37.8k lines Perl (`scripts`) | ~83k lines C++ (`apt-pkg`, `apt-private`, `cmdline`, `methods`) |
| what it is | `.deb` pack/unpack, the installed-state database (`/var/lib/dpkg/status`), conffiles, triggers, diversions, `dpkg-shlibdeps`/symbols | index fetch (methods), dependency solver, pinning (`apt_preferences`), phased updates, `apt-mark` |

**Legally — a fork or modification is allowed.** GPL-2+ grants everyone the right to use,
study, modify and redistribute the source, commercially included. It binds only on
distribution: a modified dpkg/apt shipped to anyone must stay GPL-2+ with source available,
keep the notices, and a fork should drop the Debian/dpkg/apt names. Using it privately
unchanged carries no condition at all. The one real boundary: GPL code copied **into**
`arena` would put that crate under GPL-2+ too — `arena` currently carries no licence
statement, so if any dpkg/apt code is ever copied in, the choice has to be made on purpose.
Reading them and re-implementing the behaviour in Rust copies nothing.

**Feasibility — the fit is poor, which is why the answer is "take the model, not the code".**

- **Languages and build:** dpkg is C plus a large Perl layer; apt is C++ (CMake). A fork
  would be a second, third and fourth toolchain living beside a Rust workspace that is
  meant to ship as static musl binaries, and every change means maintaining C/C++/Perl
  upstream merges forever.
- **Data model is different top to bottom.** dpkg installs `.deb` (ar + tar + control),
  keeps `/var/lib/dpkg/status`, and trusts detached GnuPG signatures over `Release` /
  `InRelease` with no per-package signed content hash. fragtoo has `.nade` (canonical
  manifest + hashed payload), the signed channel chain (Ed25519, pinned key, nade_id in a
  signed shard), `role`, and a database written only by `arena`. To make dpkg install a
  nade or apt read a fragtoo channel, the parts that would survive are the ones we
  already planned to rewrite (solver, pinning); what remains is not worth forking for.
- **Privilege model:** dpkg is root-centric and its maintainer scripts run arbitrary root
  code; fragtoo's rule is "the recipe never gets root" and no script runs at install.

**What is worth borrowing from them, as behaviour to copy (no code):**

- `dpkg-shlibdeps` + `symbols` files → our own derivation of `deps` from `DT_NEEDED` and
  the runtime nade's `provides` (already the plan for `provides`/sonames).
- `dpkg` conffile handling → the conffile rule (keep a user-edited file on upgrade;
  ship the new one beside it).
- triggers / diversions / `apt-mark` auto-vs-manual → triggers and sweep are already in
  the design; auto/manual is the distinction `frag` needs to refuse removing a dependency.
- `apt_preferences` pinning → the channel + local overlay precedence.
- `build-essential` → `@kit` (already written).
- **As an oracle only:** dpkg/apt may be run in the sandbox to answer "what would Debian
  do here" in tests, exactly the role Portage's Python plays. Nothing of theirs ships.

**Not doing:** forking dpkg or apt, wrapping them, or emitting `.deb` as a nade format.
The split is a packaging rule, and `pack` (ours) enforces it — no Debian tool sees it.

## Bootstrap — manual stage3, first clean build, self-built chroot (agreed 2026-12-21)

The Gentoo half is dropped as a design ambition: no fork story, no lineage ladder. Gentoo
is only the substrate we start from today — an official amd64 stage3 unpacked on `BHOST` —
and everything after that is fragtoo's own. We get the bootstrap going by hand, step by
step, and let the first clean build make the next chroot.

During the bootstrap `BHOST` is a **research host**. Gentoo is used for two things only:
**discovery** — reading the tree to learn what the package model must capture — and its
**toolchain**, the compiler we build `arena` with. Nothing is run through Portage as a
pipeline step. We manually build a working `arena` against that toolchain, then test that
it can take a **pak** and turn it into a **nade**. Once it can, the base set is built from
its paks, then the kernel with its firmware and modules, and then a clean root is installed
from those nades alone. **`@base` is the first release point — the point it stands on its
own.** From there the system grows into a useful OS along two peer branches: the
**server** role (`@server`, headless hosting) and **graphical** (Wayland, X) — and on
graphical, **desktop** (KDE, GNOME, XFCE, LXQt, Plasma Mobile) — each stage an atom set
on top of the one it stands on (see "Growth — release points"). Each desktop family is a combo (a run of
that arena over the pak stack with an overlay); what each configure stage decided is
recorded and that record is the combo's **variant basis**.

### The steps

1. **A stage3 chroot on disk on `BHOST`.** Unpack the authenticated official amd64
   stage3 into a persistent directory — no qcow2, no nbd, no mkfs. Render the loadout as
   `/etc/portage` and `/etc/kernel/config.d`; bind the source tree, distfiles and
   `PKGDIR` at their identical absolute paths inside the chroot. `range` is the tool
   (`range init`, `range list`, `range exec`; see "range" below).
   - **Which stage3: the standard multilib glibc `stage3-amd64-systemd`** (the same
     variant `BHOST` itself is on, 23.0 profile) — it brings the full C toolchain and
     Portage, which is all the bootstrap needs. Not hardened, llvm/clang, musl, nomultilib
     or desktop: each changes the libc ABI, the default compiler or the flags the first
     paks/nades would inherit, and the fingerprint has to match the target platform
     (`arch amd64`, `abi glibc`, multilib, `march znver5`). Its init is never booted —
     the stage3 is toolchain and profile defaults, nothing else.
   - Alongside it: the Gentoo repository synced (the map import), and the host's
     `/var/cache/binpkgs` and `/var/cache/distfiles` bind-mounted (sources already fetched
     are not fetched again; `resolv.conf` copied so the rest can be).
   - **The chroot's `make.conf` is the host's `make.conf`** with `COMMON_NAME`/`VVV`
     swapped for `TARGET`/`VER`/`VARIANT`, `PKGDIR`/`NADEDIR`/`PAKDIR` pointed into
     the variant tree (`…/<TARGET>/<VER>/<VARIANT>/pkgs|nade`, `…/<TARGET>/<VER>/pak`),
     `DISTDIR="/var/cache/distfiles"`, and **`binpkg-multi-instance` dropped from
     `FEATURES`**. Portage does not drive builds at bootstrap (relations only), so it
     writes no binpkgs either way — if any Portage-built binpkg ever is made, it lands
     single-slotted at `$PKGDIR/<cat>/<pf-ver>.tbz2` with `BINPKG_FORMAT` unset (default
     **xpak**). Do **not** set `BINPKG_FORMAT="gpkg"`: its image tar is written by
     Python's `tarfile`, which records no xattrs, so `security.capability` would be
     dropped.
2. **Preconfigure the stages — the release points, named before any build.** A *combo*
   is one configuration overlay over the base loadout: a **stage** — plain `base`,
   `server` (the hosting role), `graphical` (Wayland, X), or a desktop family on top of
   it (`kde`, `gnome`, `plasma-mobile`, `xfce`, `lxqt`) — written as that stage's
   `USE` / `package.use` deltas. The slot name is the stage name (`base`, `server`,
   `graphical`, `kde`, …); that is `VARIANT` in the chroot's make.conf, and each stage
   gets its slot under `<TARGET>/<VER>/<VARIANT>/`. Fragtoo has one init system:
   systemd, with no `INIT` or init-family variant axis.
3. **Gentoo at bootstrap: discovery and toolchain — nothing more.** No pipeline runs
   through Portage. Two uses:
   - **discovery** — read the synced tree to learn what the package model must carry:
     what an ebuild declares, how USE resolves and what `RDEPEND`/`BDEPEND`/`DEPEND`
     look like after it (`emerge --pretend` as the reference, `portageq`/`equery` for
     flag detail), the eclass bodies, and what a build leaves behind (`$WORKDIR`, the
     build log, the saved environment) — this is what the `pak` and `nade` schemas and
     arena's own logic are written against.
   - **toolchain** — the stage3's gcc / binutils / glibc / make, plus rustc/cargo, to
     compile `arena` itself.
   The recipe-of-record for the schema comes from what is read here; the tree's
   `Manifest` digests and distfiles in `DISTDIR` are the source inputs the paks name.
4. **Manually build a working `arena`, then test one pak → one nade.** Least code that
   can turn a pak into a nade:
   - `cargo build` the `arena` source against the stage3 toolchain — by hand, no
     `emerge`.
   - **The test**: take one `.pak` (recipe + source inputs), run the future
     `arena build <FILE.pak>` path, let arena resolve the package and run its recipe
     phases itself (bash forked as an unprivileged `builder` + the sidecar shim), and
     write one `.nade` that verifies with `grin::verify`.
   - This is one engineering smoke test: one package, one pak, one nade, end to end.
     It proves the source-builder path before the complete package set is assembled.
   - The configure evidence is the configure-phase slice of arena's own build log
     (digest + head recorded, text not carried in signed bytes).
5. **Establish the complete pak set before the first release nades.** Build/import paks
   for the entire planned roster and every planned stage/variant, all `@kit` groups,
   kernel/firmware packages, and arena itself. Each pak carries the exact recipe,
   `Manifest`, required AUX files, complete eclass closure, and pinned distfiles. Do
   not begin the first release nade set from a partial roster.
   - **Arena rebuilds itself from its own pak at this point.** The bootstrap binary
     compiled with the Gentoo stage3 toolchain is replaced by arena built from its own
     verified pak. The release mechanism is then built from the same pak set it will
     build and publish; it is no longer a BHOST-only binary.
6. **Build the first nade set from the complete pak set.** Start with `@base`: layout
   and `os-release`, the C library, `sys-apps/systemd` (PID 1, udevd, logind, journald,
   tmpfiles, sysusers) and `sys-apps/dbus`, the core userland, archives, users/auth,
   devices and module helpers, timezone, procps / iproute2 / iputils, and
   `sys-apps/arena`. Every member is built by arena from its pak into the combo's
   `nade/` slot; the basis document is recorded as the nades are written. **This is the
   first release point — `@base` stands on its own.**
7. **Kernel, firmware, modules — the next paks to finish into nades.** The same run
   continues with kernel flavours as package names: `sys-kernel/fragtoo-linux` (kernel,
   `System.map`, config, in-tree modules, module index) and its
   `sys-kernel/fragtoo-linux-headers`, then further flavours as wanted
   (`sys-kernel/vanilla-linux`, `sys-kernel/gentoo-linux`, `sys-kernel/debian-linux`) and
   `sys-firmware/linux-firmware-<family>`; then the module nades, each bound to the
   kernel `abi` it was built against (see "Kernel — kernel nades by flavour, modules as
   nades bound to an ABI"). `abi8`, `kver = <upstream>-fragtoo.<abi8>`,
   `CONFIG_MODVERSIONS=y`; a module nade matches only the kernel nade carrying that
   abi. Every kernel nade provides `virtual/kernel`; flavours and versions install side
   by side.
8. **Test-build an install of those nades.** A clean root (a range — not a stage3) is
   filled from the nades alone: `arena plan`, then `arena build` installs the base set,
   the kernel, firmware and modules into it. Check the installed result:
   `/etc/os-release` reads fragtoo with the channel's `VERSION_ID` / `BUILD_ID`, the
   base userland runs, `alternatives` point at their targets, the module index lists
   the kernel's modules, file capabilities survived, and the usr-merged layout is as
   specified. No Gentoo tool in the root — this is the first install done entirely
   from nades.
9. **Gate: the first build that runs start to finish with nothing failing.** Its inputs
   and outputs — paks, nades, rendered seed — are pinned as the reference set. The same
   paks are built a second time in a second fresh chroot and every `nade_id` must match
   (see "Reproducible builds" under Build execution). Nothing before it counts as a
   release.
10. **Test beds — a clean chroot per test run.** Seed a fresh range from the pinned
    nades with the stage's roster (see "Test beds" under range). Run the full-scope
    packages in it: a package passes only if it builds from its pak, installs and its
    checks pass. Fragtoo is systemd-only, so there are no init-family variants or
    per-init test beds. A failed test bed is destroyed and reseeded — never patched up
    in place, or the next result means nothing.
11. **Use that build to make a new chroot.** A fresh root is seeded from the pinned
    nades — not from a Gentoo stage3 — filled out by the same sequence, and built once
    more. This chroot is the one handed to Yukie to run commands in (over the HTTPS
    bridge), and it is the proof the set is self-sufficient: no Gentoo tool in it.
12. **Afterwards** the loop is: change → build → gate → test beds → the next chroot.
    The stage3 is history; `BHOST` is just the machine that happened to run step 1.
13. **Grow the tree — the release points above `@base`.** The same arena builds the
    next stage's set from its paks: `@server` (the hosting role, see "Server role"),
    and the display branch — `@graphical` (Wayland, X), then each desktop family
    (`kde`, `gnome`, `xfce`, `lxqt`, `plasma-mobile`) as its own stage. Each stage
    has its own install-test gate: a `@server` root serves the hosting stack; a
    `@graphical` root starts a display; a `@kde` root starts a Plasma session. See
    "Growth — release points".

### Gentoo's part at bootstrap — discovery and toolchain

`arena` does not exist yet at bootstrap. Gentoo is used for two things, and neither is
building anything for us:

| job | how |
|---|---|
| **discovery** | the synced tree is read, not run as a pipeline: what an ebuild declares, how USE resolves and the dependency atoms come out (`emerge --pretend` as the reference; `portageq`, `equery` for detail), the eclasses, and what a build leaves behind (`$WORKDIR`, build log, saved environment) — the ground truth the pak and nade schemas are designed from |
| **the toolchain** | the stage3's gcc / binutils / glibc / make and rustc/cargo — the compiler `arena` is built with |
| recipes, sources | ebuild text + eclasses + patches, and the tree's `Manifest` digests with distfiles in `DISTDIR` — what a pak names as its inputs |

**Nothing runs through Portage as a build step.** We build `arena` by hand against the
stage3 toolchain (`cargo build` for its Rust source), and then the test that proves it:
hand `arena` one pak, let it run the recipe's phases itself (bash forked as unprivileged
`builder` + the sidecar shim — no Portage, no `emerge`) and write one `.nade` that
verifies. That single pak→nade run is the first milestone; the pak stack, combos, basis
documents and the gate follow from it with the same binary.

There is no binpkg→nade repack: Gentoo never produces the nades. The sample
`nano-9.3-1.gpkg.tar` is only a reference for what a built package record carries
(below). And the source side closes here too: once paks exist and fragtoo runs, how it
ingests new upstream source is fragtoo's own problem, refined from inside fragtoo.

### What a built package carries — fields a nade manifest must state

Reference: the sample `nano-9.3-1.gpkg.tar` (app-editors/nano, built 2026-11-24, gpkg,
`binpkg-multi-instance` on → `BUILD_ID=1` in the filename). A complete binary package
records more than the files, and every field below is what arena must have stamped after
it built a nade:

| manifest field | recorded in the binpkg as |
|---|---|
| `atom` / `cp` / `version` | `CATEGORY` + `PF` (`nano-9.3`); the `-1` is `BUILD_ID`, not a revision |
| `slot` | `SLOT` (`0`); no subslot recorded |
| `use.on` / `use.off` | `USE` (resolved, incl. `abi_x86_64 amd64 elibc_glibc kernel_linux`) vs `IUSE` / `IUSE_EFFECTIVE` |
| `deps` | `RDEPEND` — already USE-resolved binary atoms (`>=sys-libs/ncurses-5.9-r1:0/6=[unicode(+)] virtual/libintl ≥ glibc-2.44-r4`) |
| `fingerprint` | `ARCH`, `CHOST`/`CBUILD`, `CFLAGS`/`CXXFLAGS`/`LDFLAGS`, `KEYWORDS` (`~amd64` → keywords `amd64`), `EAPI` |
| `built.at` | `BUILD_TIME` (epoch 1795486163) |
| `recipe` | the ebuild text is carried (`metadata/nano-9.3.ebuild`) and `INHERITED` names its eclasses — those eclasses and `${FILESDIR}` files are not in the package; arena takes them from the pak |
| `payload` | the image tar: 73 entries (13 dirs, 59 files, 1 symlink); all root:root, modes 0755/0644; mtimes collapse to the build second |
| *(not yet in the nade schema)* | `LICENSE`, `NEEDED`/`NEEDED.ELF.2`/`REQUIRES` (sonames), `REPO_REVISIONS` (map revision), `DEFINED_PHASES`, `FEATURES`, `environment.bz2` (exported vars only — 159, no `MAKEOPTS`/`PKGDIR`/`DISTDIR`) |

Two facts about the gpkg format itself matter for us: its image tar carries **no xattrs**
(Python `tarfile` writes no `SCHILY.xattr.*`), so capabilities such as `ping`'s are lost —
fragtoo's nade has explicit `X` records for that; and the whole tree is root-owned, which
matches the nade model (no uid/gid in the payload).

### pak and nade — two kinds, one envelope

The container stays the `grin` crate's envelope for both (preface, canonical manifest,
payload, optional Ed25519 trailer, `nade_id` = BLAKE3 before the trailer):

| kind | file | payload holds | who reads it |
|---|---|---|---|
| **nade** | `.nade` | the installed files (F/D/L/H/…) | every client |
| **pak** | `.pak` | the recipe and its source inputs | builder; a client only for a local rebuild or with `@kit` |

The manifest says which it is with a `kind` field (`"bin"` | `"src"`, required, no
default; implemented in the crate, grin v0.9.0). A `bin` manifest also carries `role`;
a `src` manifest must not. A pak is signed and content-addressed exactly like a nade so a
channel can ship both in one chain.

### What comes from where

| question | taken from | decision |
|---|---|---|
| what users install | Debian | signed binary nades; paks stay builder-side |
| how releases work | Debian | a channel is a frozen release; point updates inside it (asset release `kevin-0.0.1.1`, `.2` …); a new `VER` is a new release; updates channel for security fixes |
| ABI transitions | Gentoo slots/subslots + Debian transition practice | a soname bump is planned from slot/subslot metadata and rebuilt across the channel **before** publishing — no half-rebuilt channel |
| the base set | Debian Essential (`Priority: required`) | an atom set (`@base`, see "Base install"): `arena` refuses to `frag` a member or to break a member's hard deps |
| package rules | Debian Policy | a written normative `POLICY.md` (file layout, config files, triggers, versioning) — written rules are what make third-party nades safe |
| install-time actions | Debian, reduced | declarative lists: conffiles, triggers, alternatives; maintainer scripts only as a last resort, recorded in the manifest (`scripts: [...]`) so `arena show` reveals them before install |
| dependency solving | both | binary-level only: `deps` / `provides` / `conflicts` / `breaks` stamped in the signed manifest (Debian's four relations, no recommends/suggests yet); no USE-conditional deps, no profile reads on a client |
| recipe language | Gentoo | bash phases (`unpack`, `prepare`, `configure`, `compile`, `install`) with shared include files (eclasses); the bootstrap chroot runs real ebuilds unchanged |
| package identity | Gentoo | `cat/pkg` with version, slot, subslot; atom grammar already implemented |
| how a system is seeded | Gentoo | a stage3 tarball is the very first seed only; after the first clean build fragtoo publishes its own seed built from nades |
| how the build is configured | Gentoo | builder-side loadout (USE, keywords, masks, kernel `config.d`) — never a client concern |
| the thing that is downloaded | ours | content-addressed signed nade + hash-chained channel index; fingerprint = the channel's platform contract |

**Declined on purpose.**

- *From Gentoo:* client-side USE flags, profiles on clients, autounmask, rolling-only
  releases, per-machine builds as the default.
- *From Debian:* maintainer scripts as the normal mechanism, debconf-style interaction at
  install time, priority/essential as scattered per-package flags (the base is one atom
  set and one rule).
- *From both:* a package database that is a local text tree the user hand-edits. On a
  client the installed state is arena's own (nade_id, origin, loadout), written only by
  arena; the loadout stays on the builder.

## Identity of a target

`TARGET`, `VER` and `VARIANT` (replacing `COMMON_NAME`/`VVV`) point the build at one
single-slotted slot of the variant tree under the shared binpkg directory:

```
TARGET="kevin"                                               the channel owner
VER="0.0.1"                                                  the channel (kevin/0.0.1)
VARIANT="kde"                                                 the stage being built (base, server, graphical, kde, …)
PKGDIR="/var/cache/binpkgs/${TARGET}/${VER}/${VARIANT}/pkgs"
NADEDIR="/var/cache/binpkgs/${TARGET}/${VER}/${VARIANT}/nade"
PAKDIR="/var/cache/binpkgs/${TARGET}/${VER}/pak"
```

```
/var/cache/binpkgs/<TARGET>/<VER>/
  pak/                 .pak — recipe + source inputs, one set for the channel (variant-neutral)
  <VARIANT>/           one slot per stage — base, server, graphical, kde, gnome, xfce, lxqt, plasma-mobile
    pkgs/              PKGDIR — set in make.conf; no Portage-driven builds at bootstrap, so it stays empty
    nade/              .nade — built binary packages for this combo
    basis.json         the combo's recorded basis document (its BLAKE3 = the manifest's basis)
```

Flipping `VARIANT` writes a different slot (`…/kde/…`, `…/xfce/…`) instead
of overwriting the last one — that per-combo directory is what takes the place of
`binpkg-multi-instance`, which stays off. The host's own `Ronan/1.1.13` binpkgs sit in the
same bind-mounted tree, untouched, because the chroot's `PKGDIR` is redirected.

`HOST` is the machine with fragtoo installed on it — the live `/etc/portage` and
`/etc/kernel/config.d` it runs from. It can be curated with the same verbs, but it is never
a directory in the stack; `new HOST` is refused and a stack entry named `host` is ignored.
`HOST` is also a build target: the same `spawn` on the fragtoo builder builds its packages,
and the live machine only installs the resulting nades.

`BHOST` is the Gentoo build host: the machine that exists before fragtoo does, used once to
bootstrap the first channel. It is a means to an end, not part of any product — no fragtoo
artifact, channel, path or service is named after it, and once a fragtoo-built channel
exists BHOST is gone from the picture.

## Stack layout

```
/var/lib/targets/                 stack root (default; --root / TCFG_ROOT overrides)
  kevin/                          one target, the config layer
    make.conf                     TARGET, VER, PKGDIR, USE, …
    package.use/<cat>/<pkg>       one file per package (cp only, no version in the path)
    package.accept_keywords/<cat>/<pkg>
    package.mask/<cat>/<pkg>
    package.unmask/<cat>/<pkg>
    package.license/<cat>/<pkg>
    package.env/<cat>/<pkg>
    env/                          env files referenced from package.env
    patches/<cat>/<name>/         user patches; <name> = PN, P or P-PR, optional :slot
    kernel/config.d/*.config
    world
    repos.conf/00-gentoo.conf     main repo (/var/db/repos/gentoo, shared, ro in a run)
    repos.conf/local.conf         the target's own overlay: /var/db/repos/local
    repo/                         kept local ebuild repo (overlay), never thrown away
      metadata/layout.conf        masters = gentoo, thin-manifests = true
```

`tcfg new` seeds `repos.conf/` and the `repo/` overlay skeleton, so a target is ready
to take local ebuilds from the start. Anything added under `<target>/repo/<cat>/<pkg>/…` is
part of that target's available Portage in every run; `<target>/repo` is bound to
`/var/db/repos/local` in the chroot and nothing in the run writes to it except emerge's
own metadata cache. `tcfg <target> repo` prints the directory.

`<target>/` is the bind source for `/etc/portage` inside a build chroot; Portage ignores
the `repo/`, `kernel/` and `world` entries that don't belong to `/etc/portage`.

Existing trees in any other shape inside a `package.*` directory are read with Portage's own
rules: recursive, names starting `.` or ending `~` skipped, VCS dirs skipped, sorted by path.
Writes go to the canonical per-package file; if the atom already lives in some other file it is
edited there instead.

### Per-package env — the fine-grained tier

Global `make.conf` is one file for the whole build; the per-package tier is two
directories the loadout carries and Portage reads as-is:

- `package.env/<cat>/<pkg>` — one line per atom: `atom envfile [envfile…]`, names plain
  files under `env/` (no slashes allowed). `tcfg <target> env <atom> <envfile…>` writes
  this line; the env file's contents are yours to write under `<target>/env/`. It warns
  if the file isn't there yet.
- `env/<name>` — a plain `VAR="value"` file, same grammar as `make.conf`, parsed early
  and stacked on top of the global value for that package only. `${VAR}` expands the
  value that is in effect, so an env file appends (`CFLAGS="${CFLAGS} -fno-lto"`) rather
  than replacing. This is the portable way to do per-package `MAKEOPTS`, `CFLAGS`,
  `LDFLAGS`, `RUSTFLAGS`, `FEATURES`, `INSTALL_MASK`.
- `env/<category>/<pkg>` — a *bashrc-style* file: Portage sources it with bash during
  that package's build, no `package.env` entry needed. Order most generic to specific:
  `${CATEGORY}/${PN}` → `${CATEGORY}/${PN}:${SLOT}` → `${CATEGORY}/${P}` →
  `${CATEGORY}/${PF}`. It is real bash, so it can hold `pre_`/`post_` phase hooks and
  functions, not just assignments.
- **The gotcha:** a file listed in `package.env` is parsed as `VAR=value` only — putting
  `if [ … ]` or functions there fails with "Invalid token '[' (not '=')". Bashrc-style
  belongs under `env/<category>/<pkg>`, variable files stay flat in `env/`. And
  `FEATURES` / `INSTALL_MASK` don't take reliably in bashrc-style files — they go
  through `package.env`.

The bootstrap chroot ships a starter set under `bootstrap/` (`env/bigbuild.conf` for
gcc/llvm, `env/rust.conf` for `dev-lang/rust`, `env/nolto.conf` for a single-package LTO
opt-out, and the `package.env/<cat>/<pkg>` lines pointing at them) so the 28-job global
`MAKEOPTS` isn't blindly applied to the link-heavy ebuilds.

## Patches — Gentoo's `/etc/portage/patches`, under arena's config (agreed 2026-12-21)

User patches are borrowed whole from Gentoo: same directory addressing, same specificity
and override rules, applied once at the start of `prepare`. What changes is where the tree
lives and that the applied set is recorded in the nade.

### Arena's config root: `/etc/arena/`

Patches and the per-package rule trees need a directory to live in, so arena's config is a
directory, not a single `/etc/arena.conf` with the folders parked elsewhere:

```
/etc/arena/
  arena.conf                   main file (make.conf's job): TARGET, VER, PKGDIR, flags …
  conf.d/*.conf                optional snippets, read after arena.conf, bytewise by filename
  package.use/<cat>/<pkg>      … the package.* trees, same layout as the loadout
  env/
  patches/<cat>/<name>/        the borrowed patch directory
  repos.conf/                  maps
```

- **Snippets in `conf.d/` are worth it.** A loadout is already a stack of contributions (a
  platform layer, a target layer, a machine-local tweak); a numbered drop-in per contribution
  (`00-platform.conf`, `10-target.conf`, `90-local.conf`) beats editing one shared file. Same
  `VALUE="…"` grammar as `arena.conf`; only `*.conf` read, hidden files skipped; a later
  assignment wins and `VAR="${VAR} …"` appends what is already set. Order is semantic, so
  `arena why VAR` has to name the file and line that supplied the final value.
- **One layout inside and out.** The loadout keeps the same relative layout
  (`/var/lib/targets/<target>/patches/…`). Bound at `/etc/arena` once arena is the packager;
  during the bootstrap the same directory is bound at `/etc/portage` because Portage is what
  reads it (main file `make.conf`, snippets `make.conf`-grammar files, patches
  `/etc/portage/patches` and Portage's `eapply_user` unchanged).
- **On a client, `/etc/arena` is the source door's workspace, not a settings file.** A
  plain install carries `arena.conf` (channel, stage, fingerprint pin) and nothing else
  that needs editing; a package.* line, an env file or a patch exists only because the
  user took the source door (`arena build <pkg> <change>`), see "Usability first".

### The patch directory

`/etc/arena/patches/<category>/<name>/`

`<name>`, least to most specific, each optionally suffixed `:<slot>`:

| `<name>` | meaning | example |
|---|---|---|
| `<PN>` | every version of the package | `sci-ml/ggml` |
| `<P>` | one version | `sci-ml/ggml-1.2.3` |
| `<P>-<PR>` | one exact revision | `sci-ml/ggml-1.2.3-r1` (r0 included: `-r0`) |

- Files must end `.patch` or `.diff`; anything else is ignored.
- Applied in bytewise (POSIX / `LC_ALL=C`) order of basename — prefix them `010-`, `020-`.
- A patch in a more specific directory replaces one of the same basename from a less specific
  directory (so `ggml-1.2.3/010-fix.patch` overrides `ggml/010-fix.patch` for that version).
- An empty file, or a symlink to `/dev/null`, with a basename cancels that patch from every
  less specific directory — opt a version out without editing the shared file.
- Applied once, at the start of `prepare`, before the recipe's own steps. Arena does it; the
  recipe does not ask (Gentoo's EAPI 6+ behaviour made it mandatory; old ebuilds had to call
  `eapply_user` themselves).
- Slot suffix: `ggml:0`, `ggml-1.2.3:0` — for packages whose slot changes what a patch means.

### Recorded in the nade

- The applied set is hashed: BLAKE3 over the concatenation of each applied patch's BLAKE3
  digest, in application order (Gentoo's `USER_PATCHES` construction, BLAKE3 instead of
  SHA-256) → manifest `patches`, 64 lowercase hex; omitted when nothing was applied. It sits
  under `manifest_hash` → `nade_id` → the Ed25519 trailer like every other field.
- On the builder, patches are in the loadout: part of the design (the canonical loadout
  document includes each package's patch-set digest), so a release nade carries `patches`.
- On a client, a non-empty patch set for a package is a changed build input: the signed
  channel nade for that package is not eligible → local build (`origin: local`, `patches`
  recorded). `arena show <pkg>` prints the digest; `arena why <pkg>` says `local rebuild:
  N patches`.
- Implemented (grin v0.5.0): `Manifest::patches: Option<String>` — omitted when no
  patches were applied, otherwise exactly 64 lowercase hex (`validate` refuses anything
  else; `pack`/`open`/`verify` all run it). Absent key parses as `None`.

## Kernel — kernel nades by flavour, modules as nades bound to an ABI (agreed 2026-12-21)

A kernel is built from a pak like anything else. What makes it different is that its modules
and its out-of-tree drivers are separate nades that must match it exactly. The artefact list
is LFS's: configure, `make`, `make modules_install`, then copy `bzImage`, `System.map` and
`.config` into `/boot` as `vmlinuz-<ver>`, `System.map-<ver>`, `config-<ver>` [1]. The
packaging around those artefacts is ours.

### Nades a kernel build produces

| nade | contents | installed |
|---|---|---|
| `sys-kernel/<flavour>-linux` | `vmlinuz-<kver>` (zstd), `System.map-<kver>`, `config-<kver>`, `modules.builtin`, `modules.builtin.modinfo`, `modules.order`, in-tree `*.ko.zst` modules, generated module index | `/boot/…`, `/lib/modules/<kver>/` |
| `sys-kernel/<flavour>-linux-headers` | prepared build tree (`Makefile`, `.config`, `Module.symvers`, `scripts/`, `include/`, `arch/*/include`) and the userspace UAPI headers | `/usr/src/linux-headers-<kver>/`, `/lib/modules/<kver>/build` → that tree, `/usr/include` |
| `sys-firmware/linux-firmware-<family>` | firmware for one device family (data only) | `/lib/firmware/...` |

Out-of-tree modules are packages of their own (`sys-fs/zfs`, `sys-kernel/nvidia-open`, …).

### Flavours are package names — any number installed at once

The flavour is the patch set the kernel was cut from, and it is the package name, so two
flavours are two packages and nothing has to choose between them:

| package | flavour |
|---|---|
| `sys-kernel/fragtoo-linux` | fragtoo's own default |
| `sys-kernel/vanilla-linux` | upstream as released |
| `sys-kernel/gentoo-linux` | Gentoo's patch set |
| `sys-kernel/debian-linux` | Debian's patch set |

`<flavour>` is `[a-z0-9][a-z0-9.-]*`, not ending in `-` or `.` (so `rt-6.16` is a legal
flavour). Each flavour has its own `sys-kernel/<flavour>-linux-headers`. Because the pak's
recipe hash is inside the abi, two flavours of the same upstream version have different
`abi8` → different `<kver>`, different `/lib/modules/<kver>`, different `/boot` files and
different UKIs. Installing one never touches another's files.

- **`virtual/kernel`** — every kernel nade lists `virtual/kernel` in its `provides`, and
  nothing else may. Anything that only needs "a kernel" depends on `virtual/kernel`, and
  any installed flavour satisfies it; which flavour is preferred is a roster/loadout
  choice, not a property of the virtual. Headers and module nades never depend on the
  virtual — they name the exact kernel by abi.

### Kernel identity — the release string carries the ABI

- `abi` = BLAKE3-256 over: upstream source tarball hash, the pak's recipe hash, the final
  `.config` digest, and compiler identity (name + version). 64 lowercase hex.
- `abi8` = its first 8 hex digits.
- `kver` (`uname -r`) = `<upstream>-fragtoo.<abi8>`, e.g. `6.16.1-fragtoo.1a2b3c4d`
  (`CONFIG_LOCALVERSION`). Every kernel with a different config, patch or toolchain gets its
  own `/lib/modules/<kver>` path, so a module can never sit in another kernel's tree.
- `CONFIG_MODVERSIONS=y` stays on: the loader also refuses a module whose symbol CRCs do not
  match (vermagic). The hash is for arena's resolution and path naming; modversions is the
  kernel's own second check.
- Manifest `kernel` object (optional; present on every kernel-related nade):
  `"kernel": {"release": "<kver>", "abi": "<64 hex>", "config": "<64 hex>"}` — `config` on
  the kernel nade only. Inside the signed manifest like every other field.
- Atom form: `sys-kernel/fragtoo-linux-6.16.1:6.16/<abi8>` — slot = `major.minor`,
  subslot = abi8; generally `sys-kernel/<flavour>-linux-<upstream>:<major.minor>/<abi8>`.
  `<flavour>-linux-headers` and module nades carry the same `kernel.abi`; `arena plan`
  accepts a module or header nade only when its `kernel.abi` equals an installed kernel's,
  and its `deps` names that kernel's atom.
- Kernel upgrade within a slot: installing a new `<flavour>-linux` of the same line changes
  its abi → every module nade with the old abi is ineligible until a nade with the new abi
  exists in the channel, or it is rebuilt locally with `@kit`. The same rule as every ABI
  transition, applied per driver. Other flavours are untouched — different abi, different
  `<kver>`, different `/lib/modules/<kver>`.

### Minimal footprint — what is not carried

- **Config from the platform, not a kitchen sink.** Final `.config` = the pak's base fragment
  ← the platform's hardware fragment ← the loadout's `kernel/config.d/*.config` (filename
  order; `olddefconfig` fills the gaps). Drivers for devices the platform does not list are
  `# CONFIG_… is not set`; only what the platform needs gets built. (LFS's own note: about
  12,000 options exist and only about a third are needed for most machines [1].)
- **Compression**: `CONFIG_KERNEL_ZSTD` for the image and `CONFIG_MODULE_COMPRESS_ZSTD` for
  `.ko.zst`; `CONFIG_DEBUG_INFO=n`, modules installed stripped (`INSTALL_MOD_STRIP=1`).
  No debug nade family on a channel.
- **No source in any nade.** `/usr/src` holds only `linux-headers-<kver>` when that nade is
  installed; the full source is the pak, on the builder.
- **No initramfs by default.** Boot-path drivers (storage controller, root fs, dm-crypt,
  input for unlocking, …) are built in (`=y`) — LFS's "root on a built-in fs" boot. A channel
  that needs an initramfs (encrypted root, network root) ships it as its own nade built from
  that kernel's modules. BLFS's mkinitramfs is the reference for what goes in: copy the
  needed modules plus `modules.builtin` / `modules.order`, run `depmod -b <root> <kver>`,
  and take CPU microcode from the firmware tree [3].
- **Firmware in families**: `linux-firmware` is a pak that splits upstream into
  `sys-firmware/linux-firmware-amdgpu`, `-iwlwifi`, `-rtw89`, `-nvidia`, `-intel`, … Each is
  data in `/lib/firmware/`. Only the families the platform's hardware list names go into the
  channel and roster. Firmware has no ABI.
- **Any number of kernels installed at once.** Flavours are different package names and
  lines/versions are different slots, so `sys-kernel/fragtoo-linux`,
  `sys-kernel/gentoo-linux`, `sys-kernel/debian-linux` and `sys-kernel/vanilla-linux` (at
  any mix of versions) coexist on one machine — each with its own `<kver>`, module tree,
  `/boot` files and UKI. The channel carries whichever flavours the loadout builds; the
  roster says which the machine installs.

### Kernel modules as nades

- A module nade's payload is `/lib/modules/<kver>/extra/**` — not `kernel/`, so the in-tree
  set can be replaced wholesale on a kernel update without colliding with it.
- Its manifest carries `kernel: {release, abi}` of the kernel it was built against, and
  `deps` includes the kernel atom. Built inside `@kit` against `linux-headers`:
  `make -C /lib/modules/<kver>/build M=$PWD modules_install INSTALL_MOD_PATH=$D INSTALL_MOD_DIR=extra`.
- **The module index is arena's job.** The kernel nade ships the index for its in-tree
  modules (generated once at build). When a module nade is merged or removed, arena's
  built-in `module-index` trigger rewrites, for that one `<kver>`, the text index files
  (`modules.dep`, `modules.alias`, `modules.softdep`, `modules.symbols`). No external tool
  and no script runs at install; kmod's `depmod` is only something a human can run from
  `@kit` if they want to.
  - **Implemented (`crates/arena` 0.1.0, `arena::module_index`):** `rewrite(dir)` for a
    `/lib/modules/<kver>` directory, `build(dir)` for the same text without writing.
  - **Sources:** `.ko` is an ELF64 little-endian relocatable object; `.ko.zst` is one zstd
    frame around it. From `.modinfo` (NUL-separated `key=value`): `depends=`
    (comma-separated module names), `alias=`, `softdep=`, `vermagic=`. Exported symbols
    (for `modules.symbols`) come from `__ksymtab_strings`, NUL-terminated names — the
    section kmod's `depmod` reads, not `.modinfo`. Only `.ko` and `.ko.zst` are read; any
    other `.ko.*` is an error.
  - **Files (kmod's text shapes):** `modules.dep` — `<relpath>: <dep> <dep>…` per module
    (transitive closure of `depends=`, each dependency before what depends on it; a
    `depends=` name naming no present module is skipped there and listed once in
    `unresolved`); `modules.alias` — `# Aliases extracted from modules themselves.` then
    `alias <value> <modname>`; `modules.softdep` — its header then
    `softdep <modname> <value>`; `modules.symbols` — its header then
    `alias symbol:<name> <modname>`. Paths are relative to the `<kver>` directory and keep
    the `.ko.zst` suffix.
  - **Order:** modules in `modules.order` first in that order (compared by the
    uncompressed `.ko` path), the rest sorted by path. Module name = file name up to the
    first `.`, `-` → `_` (kmod's `modname_normalize`, so `snd-hda-intel.ko.zst` →
    `snd_hda_intel`). Duplicate module names are an error.
  - **Writes:** each of the four replaced by temp file + rename; nothing else in the
    directory is touched (`modules.order`, `modules.builtin`, … stay); symlinks (`build`,
    `source`, a symlinked `.ko`) are skipped, never followed.
- `/etc/modprobe.d/<pkg>.conf` (options, blacklist) and `/etc/modules-load.d/<pkg>.conf`
  (load at boot) are conffiles of the module nade.
- A module nade may name the firmware family it expects (`firmware: ["iwlwifi"]`) so `plan`
  brings the firmware nade with it; firmware itself stays optional per hardware list.

### The active kernel link — `/usr/src/linux`, following the booted kernel

Building anything against a kernel needs its source tree, and there is one way to find it,
the same idea as Gentoo's `eselect kernel`: the symlink `/usr/src/linux`.

- Each `<flavour>-linux-headers` nade installs `/usr/src/linux-headers-<kver>/` and the
  per-kernel link `/lib/modules/<kver>/build` → that tree (the path the kernel's own build
  system expects, so `make -C /lib/modules/$(uname -r)/build M=$PWD` always works for the
  running kernel and for any installed one by naming its `<kver>`).
- `/usr/src/linux` is **arena's link**: a relative symlink `linux-headers-<kver>` (relative
  so the tree stays right under any root — a staging root, a range). By default it follows
  the **running** kernel: `/proc/sys/kernel/osrelease` (`uname -r`) → `<kver>` →
  `/usr/src/linux-headers-<kver>`. Nothing is stored — booting another installed kernel
  makes the link point at that kernel's tree on the next refresh.
- **Override**: `arena kernel use <kver>` points `/usr/src/linux` at another installed
  headers tree — building a module against a kernel that is not running, or preparing the
  next kernel from source. The choice is recorded as one `<kver>` line in
  `/var/lib/arena/kernel.link`; it wins over the booted kernel at every refresh.
  `arena kernel use --booted` removes that file; the link is the booted kernel's again.
  `use` refuses a `<kver>` that is not `<upstream>-fragtoo.<8 hex>` or whose headers tree
  is not installed, and records nothing then.
- **When there is nothing to link**: the booted kernel's headers are not installed → the
  link is absent, and the report says so (`NoBootedHeaders`). An override naming a kernel
  whose headers are gone is **kept** (the choice is not silently dropped) and reported
  `StaleOverride`; the link is removed until those headers are back, then it links again.
- **Never clobbered**: a real directory or file at `/usr/src/linux` is not arena's link.
  `refresh` is an error when it should create the link and the path is not a symlink, and
  leaves it alone otherwise. Any symlink there (dangling, absolute, foreign) is retargeted
  or removed by `refresh`. Replacing is atomic: temporary symlink in `/usr/src`, then
  `rename`. A second `refresh` with nothing to change writes nothing (`changed: false`).
- Arena owns the link: refreshed at boot (the `sys-apps/arena` nade ships a oneshot systemd
  unit running `arena kernel refresh` before `sysinit.target`) and whenever a kernel or
  headers nade is merged or removed (the merge path calls `refresh` since arena 0.3.0); no
  post-install script touches it.
- `arena kernel` lists the installed kernels by `<kver>` — from `usr/src/linux-headers-<kver>`
  and `lib/modules/<kver>` real directories only (a symlinked or non-directory entry is not
  a kernel) — each flagged `booted`, `headers`, `modules`, `linked`, plus the override in
  effect and where `/usr/src/linux` points or why it does not. (Flavour, version and
  slot/subslot come with the installed-state record, written since arena 0.3.0.) `kernel` is a new arena
  verb beside the locked set: `arena kernel [use <kver> | use --booted | refresh]`.
- Several kernels installed means several `/usr/src/linux-headers-<kver>/` trees and several
  `/lib/modules/<kver>/build` links at once; only `/usr/src/linux` is singular, and it is
  the one that follows boot or the override.

**Implemented (`crates/arena` 0.2.0, `arena::kernel_link` + the `arena` binary's `kernel`
verb), 2026-12-21.** `wanted(root, booted) -> Wanted` (`Booted` | `Override` |
`NoBootedHeaders` | `StaleOverride`), `link_state(root) -> LinkState` (`Absent` |
`Linked(kver)` | `Other(target)` | `NotASymlink`), `override_kver`, `set_override`,
`clear_override`, `refresh(root, booted) -> Report {wanted, before, after, changed}`,
`installed(root, booted) -> Vec<InstalledKernel>`, `status(root, booted)`, `read_osrelease`,
`is_kver`. The binary is `arena [--root DIR] [--osrelease KVER] kernel …` (`--root` for a
staging root; `--osrelease` stands in for `/proc/sys/kernel/osrelease` in tests). Kver rule:
`<upstream>-fragtoo.<8 lowercase hex>`, upstream `[A-Za-z0-9._+-]` starting alphanumeric.
Tests: 2 unit (`kver_shape`, `plain_names`) and 10 integration in
`crates/arena/tests/kernel_link.rs` (booted follow + idempotence + retarget on boot, no
headers → no link, override wins over boot and retargets, bad/uninstalled `use` refused
without recording, stale override kept and link removed then restored, non-symlink never
replaced, foreign symlink replaced/normalised/removed, listing rules, malformed override
file is an error, booted name must be a plain name).

### Building a kernel from its pak

- `@kit` group `kernel` (gcc or clang, binutils, make, flex, bison, bc, perl, openssl
  headers, cpio, kmod). The `sys-kernel/<flavour>-linux` pak's recipe lists `build: ["kernel"]`.
- Steps in the build chroot, all into `$D` / `$WORK`, no root: unpack → `make mrproper`
  (LFS: do not trust an unpacked tree to be clean [1]) → write the merged `.config` (pak
  base fragment, platform hardware fragment, loadout `kernel/config.d/*.config`,
  `olddefconfig`) → record `kernel.config` hash and derive `abi` / `kver` → `make -j…` →
  `make modules_install INSTALL_MOD_PATH=$D INSTALL_MOD_STRIP=1` → the `/boot` files
  (`bzImage` → `vmlinuz-<kver>`, `System.map`, `config`) → `make headers_install` and
  `make modules_prepare` for the headers nade → index the in-tree modules → pack the nades.
- The builder is where a kernel is compiled (`spawn`); a channel ships the result. A client
  that wants a different kernel config rebuilds it locally with `@kit` — `origin: local`,
  same as any package.
- Kernel config is loadout-side input (design), so the canonical loadout document includes
  the resolved `.config` hash; two channels differing only in a kernel fragment are two
  designs.
- **In the crate (grin v0.10.0):** `Manifest.kernel: Option<Kernel>` — `{release, abi, config?}`,
  omitted on non-kernel nades. `validate` requires `abi` 64 lowercase hex, `release`
  ending `-fragtoo.<abi8>` with no whitespace or `/`, and `config` 64 lowercase hex on a
  kernel nade (`sys-kernel/<flavour>-linux`) only — where it is required; a kernel nade
  without a `kernel` object is refused; headers and out-of-tree module nades carry
  `release` + `abi`, never `config`; firmware carries none.
  **Names (grin v0.10.0):** `kernel_package(cp)` classifies `sys-kernel/<flavour>-linux`
  as a kernel nade and `sys-kernel/<flavour>-linux-headers` as its headers nade, flavour
  `[a-z0-9][a-z0-9.-]*` not ending in `-` or `.`; the old flavourless
  `sys-kernel/linux` is retired. A kernel nade must list `virtual/kernel` in `provides`;
  no other nade may. `is_module_nade()` = bin, `kernel` present, cp a kernel package of
  neither kind.
  **Firmware (grin v0.9.0):** `Manifest.firmware: Option<Vec<String>>` — module nades only;
  each family name `[a-z0-9][a-z0-9_-]*` (≤ 64 bytes), non-empty, no duplicates.

## XDG user directories — first login creates them, arena never touches `$HOME` (agreed 2026-12-21)

`xdg-user-dirs` is an ordinary nade, not part of `@base`. It ships `xdg-user-dirs-update`,
its systemd user unit, and two conffiles: `/etc/xdg/user-dirs.conf` and
`/etc/xdg/user-dirs.defaults`. At the start of a login session the update program reads the
defaults and the user's `$XDG_CONFIG_HOME/user-dirs.dirs` (default `~/.config`), creates the
localised directories in `$HOME`, and writes `user-dirs.dirs` (lines such as
`XDG_DOWNLOAD_DIR="$HOME/Downloads"`) and `user-dirs.locale` for applications to read [2].

- **Nothing creates user directories at install or in a seed.** `$HOME` is not arena's: the
  desktop login (or a plain `xdg-user-dirs-update` in a shell) creates them on first login.
  A machine with no desktop can have none and lose nothing.
- **Names follow the runtime locale**, not the `L10N` build list. A name the user changes is
  theirs: pointing a name at `$HOME` itself disables it [2].
- **Defaults are a conffile.** A target that wants different defaults ships its own
  `user-dirs.defaults` in a local nade, or the admin edits the file; arena keeps an edited
  conffile on upgrade. There is no arena-side "userdirs" feature.
- The eight default names are DESKTOP, DOCUMENTS, DOWNLOAD, MUSIC, PICTURES, PUBLICSHARE,
  TEMPLATES, VIDEOS (newer releases add PROJECTS).
- XDG base directories (`XDG_CONFIG_HOME`, `XDG_CACHE_HOME`, `XDG_DATA_HOME`, …) are
  environment variables from the XDG base-directory spec, set by the session manager (and
  `$XDG_RUNTIME_DIR` by `pam_systemd`), not files a package installs.

## Boot and init — systemd, from the bootloader up (agreed 2026-12-21)

fragtoo is a **systemd distribution from the bootloader up**: one init, one implementation
of the service and session layer, no variant axis and no compatibility layer. There is no
`INIT` knob in a channel, a nade or a root — systemd is simply held by every channel. This
is what lets a fragtoo machine be ground-up systemd: bootloader, kernel image, initrd,
PID 1, units, the user manager and the portals are one design.

### The boot chain

| stage | what runs | from |
|---|---|---|
| firmware | UEFI firmware loads the ESP | — |
| bootloader | **systemd-boot** (`sd-boot`) — Boot Loader Spec entries, `loader.conf`, random seed written back through it; `kernel-install` adds and removes entries | `sys-boot/systemd-boot` |
| kernel image | a **Unified Kernel Image** (`\EFI\Linux\<machine-id>-<kver>.efi`): PE stub + kernel + microcode + initrd, the command line signed in the image | kernel nade + `sys-boot/systemd-ukify` / `kernel-install` |
| initrd | dracut-built initrd that **is systemd**: udevd, the systemd modules, `sysroot.mount`, final `switch-root` | kernel nade |
| PID 1 | `systemd` — mounts `/` itself (`systemd-gpt-auto-generator`: root found by GPT partition type, no `/etc/fstab` needed), then `systemd-journald`, `systemd-udevd`, `systemd-tmpfiles`, `systemd-sysusers`, `systemd-logind`, `systemd-hostnamed`, `systemd-timesyncd` | `sys-apps/systemd` |
| targets | `sysinit.target` → `basic.target` → `multi-user.target`; `graphical.target` pulls `display-manager.service` | units shipped in nades |
| session | logind → display manager (`sddm`) → the wayland-session entry → systemd's per-user manager (`user@<uid>.service`) → user units, `xdg-desktop-portal` with the systemd backend | desktop nades |

- **UEFI only** — the ESP is the boot flow; no legacy BIOS path, no GRUB, no chainloading,
  no hand-written `/etc/fstab` to get to PID 1. A variant that needs something in early
  boot ships it in the UKI (kernel, microcode, initrd contents).
- **`/etc` holds conffiles, not boot wiring.** The command line travels in the UKI; the
  root mount comes from the GPT type; kernel install/removal is `kernel-install`
  (a pair of systemd tools) acting on the same nades that shipped the kernel.
- **Several kernels installed at once** — each kernel nade (any flavour, any version) adds
  its own UKI and `kernel-install` entry keyed by its `<kver>`; the booted one is the
  default entry unless overridden. `/usr/src/linux` follows the booted kernel (see "The
  active kernel link").
- **Units are the service definition** — `/usr/lib/systemd/system/<name>.service` shipped
  in the nade that contains the program; enablement is a preset
  (`/usr/lib/systemd/system-preset/90-fragtoo.preset`, applied by arena's `presets`
  trigger). Socket activation where upstream does it (`dbus.socket`, `pipewire.socket`,
  `sshd.socket`). No `/etc/init.d`, no `inittab`, no runlevels, no LSB headers.
- **systemd's own tools are the whole layer**: udevd, logind, journald, tmpfiles, sysusers,
  hostnamed, timesyncd, the user manager — and the sandboxing upstream units rely on
  (`ProtectSystem`, `DynamicUser`, cgroup delegation, journald sockets) works as written,
  because PID 1 is the systemd those units were designed for.
- **Services are ordinary nades** — dbus (socket-activated; dbus-broker optional as the
  bus), polkitd, NetworkManager, BlueZ, upower, udisks2, PipeWire + WirePlumber, the
  display manager. Each ships its unit file; no init branches in any recipe.
- **The compat layer is not shipped**: no elogind, no udev/eudev/opentmpfiles/
  opensysusers/seatd, no `virtual/` item for the service/session layer. `virtual/*` stays
  only where a real choice remains (e.g. the C library).
- **GNOME works as designed** (user session, gdm, logind); Plasma runs on it as the
  reference desktop; XFCE and LXQt likewise. Nothing claims to support another init.
- **Test beds need no init family**: one clean root per test run, seeded from the pinned
  nades. A package passes if it builds from its pak, installs and its checks pass; a
  desktop's check is "user manager is up, the session starts, a window maps, a portal
  answers".

## Desktop — Plasma on the systemd session layer (agreed 2026-12-21)

KDE Plasma is the reference desktop; the session layer beneath it is systemd's — logind,
udevd, tmpfiles, sysusers, journald, the user manager, the bus. Nothing here picks a
provider: there is one platform, and `@base` already carries it.

### What Plasma needs, and where it comes from

| need | provided by | from |
|---|---|---|
| PID 1, service manager | systemd | `sys-apps/systemd` (in `@base`) |
| login / session / power API on D-Bus | systemd-logind | `sys-apps/systemd` |
| device manager | systemd-udevd | `sys-apps/systemd` |
| seat management | logind (no seatd) | `sys-apps/systemd` |
| `/run`, `/tmp`, `/var` tmpfiles | systemd-tmpfiles | `sys-apps/systemd` |
| static uid/gid from `sysusers.d` | systemd-sysusers | `sys-apps/systemd` |
| logging | systemd-journald | `sys-apps/systemd` |
| system + user D-Bus | `sys-apps/dbus` (socket-activated; `dbus-broker` optional as the bus) | `@base` |
| privilege prompts | `sys-auth/polkit` (subjects from logind) | desktop set |
| portals | `sys-apps/xdg-desktop-portal` + `kde-plasma/xdg-desktop-portal-kde`, with the systemd portal backend | desktop set |

- **How a session starts:** a display manager (`sddm` or KDE's `plasma-login-manager`) runs
  the `/usr/share/wayland-sessions/plasma.desktop` entry, which is `startplasma-wayland`.
  It hands off to the systemd user manager (`user@<uid>.service`) and its user units.
- **Portals and the systemd session:** Flatpak's portals and Snap's confinement are written
  for a systemd user session — they work here because that is what the session is. Steam
  does not care.
- **Services are ordinary nades** carrying their units: `sys-apps/dbus`, polkitd,
  NetworkManager, BlueZ, upower, udisks2, PipeWire + WirePlumber, the display manager.
  Socket activation where upstream does it (`dbus.socket`, `pipewire.socket`); enablement
  through the fragtoo preset, not hand-made symlinks.
- **GNOME runs as designed** (gnome-session on the systemd user manager, gdm, logind);
  XFCE, LXQt and Plasma Mobile likewise. No desktop is special-cased for init.
- **The desktop set is plain atoms** — Qt, KDE Frameworks, `kde-plasma/kwin`,
  `plasma-workspace`, apps; `kde-plasma/kde-desktop` is a meta depending on polkit, the
  portal pair and the session pieces above; the systemd layer it needs is already in `@base`.
- **Test coverage:** a desktop's check is "the user manager is up, the session starts, a
  window maps, a portal answers" in the clean test bed.

## Filesystem layout and distribution identity — FHS and `/etc/os-release`

There is no standard-compliance layer to borrow: the Linux Standard Base is retired
(5.0 in 2015 was the last specification; distributions dropped it, Ubuntu 24.04 removed
the `lsb` package). fragtoo implements none of it — no LSB module system, no LSB
package tags, no LSB init-script headers. What is worth carrying is carried directly:

- **FHS is the layout rule in `POLICY.md`**: `/usr` (merged: `/bin`, `/sbin`, `/lib` are
  symlinks into `/usr`), `/etc` for conffiles only, `/var` for mutable state, `/run` for
  runtime state, `/opt` third-party trees, `/usr/local` admin. A nade never writes to
  `/home`, `/tmp` or outside the paths it declares.
- **`/etc/os-release`** (freedesktop os-release spec) is the distribution identity, from
  the @base nade `sys-apps/os-release`: `NAME="fragtoo"`, `ID=fragtoo`, `VERSION_ID=<VER>`,
  `BUILD_ID=<channel>`, `PRETTY_NAME=…`, `HOME_URL`, `SUPPORT_URL`, `BUG_REPORT_URL`;
  `/usr/lib/os-release` is the vendor copy.
- **`sys-apps/lsb-release`** is an optional compatibility nade (a shim reading
  `os-release`, output "No LSB modules are available"), not in `@base`; `/etc/lsb-release`
  is not shipped.
- **Alternatives are ours**: `update-alternatives` over `/etc/alternatives`, declared in
  the nade manifest and applied by arena's `alternatives` trigger.
- **Boot and service integration is systemd's alone**: units in
  `/usr/lib/systemd/system`, `.wants`/`.requires` symlinks from the preset, `tmpfiles.d`,
  `sysusers.d` — the Boot and init section. There is no second init's shape to carry.

## Base install — `@base`, the standard base (agreed 2026-12-21)

`@base` is **the standard base**: the one atom set a fragtoo machine is seeded with. It is
a plain set, not per-package flags — `arena` refuses to `frag` a member, refuses to break
a member's hard dependency, and `@base` installs whole or not at all. It is closed: a
member may depend only on members and on virtuals `@base` itself provides providers for.

**A seed = `@base` + the platform's kernel + its firmware + the fs tools for its root fs**
— nothing else. Base carries systemd: every fragtoo root runs it, from the bootloader up.

| role | atoms | note |
|---|---|---|
| layout and identity | `sys-apps/baselayout`, `sys-apps/os-release` | directory skeleton, `/etc/passwd`+`/etc/group`+`/etc/shells`, `profile` + `profile.d`, default `fstab` |
| C library | `sys-libs/glibc` (or the channel's `sys-libs/musl`) | `abi` in the fingerprint |
| init and session layer | `sys-apps/systemd`, `sys-apps/dbus` | systemd: PID 1, udevd, logind, journald, tmpfiles, sysusers, user manager; dbus socket-activated (`dbus-broker` optional) |
| shell and core | `app-shells/bash`, `sys-apps/coreutils`, `sys-apps/util-linux`, `sys-apps/sed`, `sys-apps/grep`, `sys-apps/gawk`, `sys-apps/findutils`, `sys-apps/diffutils`, `sys-apps/which`, `sys-apps/file`, `sys-apps/less` | `mount`, `login`, `hwclock` come from util-linux |
| archives | `app-arch/tar`, `app-arch/gzip`, `app-arch/xz-utils`, `app-arch/zstd`, `app-arch/bzip2` | xz and zstd are needed to unpack a nade at all |
| users and auth | `sys-apps/shadow`, `sys-auth/pambase` | `useradd`, `passwd`; PAM stack |
| devices and modules | `sys-apps/kmod`, `sys-apps/pciutils`, `sys-apps/usbutils`, `sys-apps/hwdata` | `modprobe` reads the module index arena builds |
| time and locale | `sys-libs/timezone-data` | zoneinfo; locale archive comes with glibc |
| process and network basics | `sys-apps/procps`, `net-misc/iproute2`, `net-misc/iputils` | `ps`, `sysctl`, `ip`, `ping` |
| the manager | `sys-apps/arena` | built from its own pak (bootstrap step 2); ships `update-alternatives` behaviour and the trigger set |

**Deliberately not in `@base`**: the kernel and its modules (`sys-kernel/*`), firmware,
the root-fs tools (`sys-fs/btrfs-progs` etc. — the platform fragment adds them), `@kit`,
a desktop, `xdg-user-dirs`, `ssh`/`sshd`, `lsb-release`, polkit, NetworkManager, a
a time-sync daemon (timesyncd is optional on top of `@base`), polkit, NetworkManager.
Those are roster additions or platform parts.

A test bed's roster is `@base` + the packages being tested; the gate for a change to a
`@base` member is that the test bed boots and its base checks pass.

## Growth — release points: born as `@base`, then graphical, then desktop (agreed 2026-12-21)

fragtoo is **born** as `@base` — the minimal OS that stands on its own — and grows into a
useful OS in stages. Each stage is an atom set built on the one before it; each stage is a
**release point** a channel can be cut at. A channel does not have to carry the whole tree:
a base channel is the minimal system (container, handheld core), the `server` channel adds
the hosting role, a graphical channel adds the display stack, a desktop channel adds one
desktop.

**One OS, every role by stage.** fragtoo is meant to be the whole stack — servers, desktops,
and later the LLM (hive) nodes — on one tree, one channel line and one seed mechanism; a
machine's job is its stage, not a separate distribution. `@server` is in from the first
build (bootstrap step 13), beside the display branch. An LLM node (`@hive` — GPU runtime,
inference server, its own `@kit`-like runtime needs) is a later stage on `@base`, not
designed here yet.

| stage | set | on top of | adds | stands as |
|---|---|---|---|---|
| 1 — born | **`@base`** | — | the standard base (see above) | the minimal OS; the first release point |
| 2 — server role | **`@server`** | `@base` | the hosting server role, in full (see "Server role") | a headless hosting server |
| 2 — graphical | **`@graphical`** | `@base` | the display layer both Wayland and X sit on | a useful OS with a display; no desktop yet |
| 3 — desktop | **`@kde`**, **`@gnome`**, **`@xfce`**, **`@lxqt`**, **`@plasma-mobile`** | `@graphical` | one desktop family's own stack | a user-facing OS |

`@server` and `@graphical` are **peers**, both branching from `@base`: a release goes
either the headless hosting way or the display way (a desktop can add `@server`'s core on
top; the ladder itself does not stack one on the other).

- **Each stage stands on the one below it**: `@graphical` requires `@base`; each desktop
  set requires `@graphical`; a set is installed as one unit like `@base` (all or nothing),
  and its members may only depend on its own members, the stages below it, and the
  virtuals `@base` provides.
- **Graphical = Wayland and X, the shared display layer** — not a desktop: the graphics
  and input stack (`mesa`, `libdrm`, `vulkan-loader`, the Wayland client/server libraries,
  `libinput`, `libxkbcommon`, fonts and their infrastructure), the X side (`xorg-server`,
  the X libraries, `xwayland`) and the compositor toolkit primitives. Both display models
  are served from the one stage: a Wayland-only desktop and an X desktop both stand on it.
- **Desktop = one family's own stack** on top: `kde` = Qt, KDE Frameworks, KWin,
  plasma-workspace, sddm/plasma-login-manager, the KDE apps; `gnome` = GTK, mutter,
  gnome-shell, gdm and the GNOME apps; `xfce` and `lxqt`; `plasma-mobile` = Plasma's
  phone shell. All of them sit on the same systemd session layer (see "Desktop").
- **Release point ≠ new tree.** The stages share one channel's paks, nades and fingerprint;
  the stage only decides how far up the roster a release goes (`@base` → `@server`, or
  `@base` → `@graphical` → `@kde`). A higher stage never changes what a lower stage's
  nades are.
- **Growing happens by building the next stage's set from its paks** with the same arena:
  `@base` first (bootstrap steps 5–7), then `@server` and `@graphical` (peers), then each
  desktop family as its own stage. An install test at each stage is the stage's gate: the
  stage installs from its nades alone in a clean root and does what its name says — a
  `@server` root serves the hosting stack, a `@graphical` root starts a display, a `@kde`
  root starts a Plasma session (window maps, portal answers).

### Stage slots — the slot name is the stage (agreed 2026-12-21)

`VARIANT` is the stage name — the release point, nothing else. There is no init suffix,
because there is no init axis: systemd is the one init and is in every stage.

| | stage |
|---|---|
| values | `base`, `server`, `graphical`, `kde`, `gnome`, `xfce`, `lxqt`, `plasma-mobile` |
| decides | the atom set built — how far up the roster the release goes |

- One `<TARGET>/<VER>/<VARIANT>/` slot per stage (`base`, `server`, `graphical`, `kde`, …);
  the slots at the bottom of the ladder start at `base` and the same names continue up —
  `server` is the headless branch, `graphical` and the desktops the display branch.
- The slots share one pak stack, one fingerprint, one init: building `kde` never changes
  what `base`'s nades are. A channel can be cut at any stage.
- A root takes the nades of the stage it was seeded for; there is no `INIT` to pick and
  nothing is refused for mixing inits — a root has one systemd.
- The bootstrap's first build is `base` (the stage3 the toolchain came from is itself a
  systemd userland: same systemd, so nothing to translate).

## Server role — `@server`, the hosting server base (agreed 2026-12-21)

`@server` is the **server role**: the stage for a machine whose job is to host. It sits on
`@base`, a peer of `@graphical` — both branch from `@base`, neither stacks on the other.
*Role* here names the stage's job. The nade field `role` is something else (the packaging
class — `runtime` | `dev` | `tool`); a `server`-stage machine carries runtime nades only.

The reference consumer is **Virtualmin GPL** — a hosting panel, **not shipped** in the
role or the channel. The role is the appropriately configured base a panel like that is
installed onto: the machine the operator hands to the panel after `arena` seeds it for
stage `server`.

### What the role carries — two tiers

| tier | what | atoms (first build) |
|---|---|---|
| **server core** — every `server` machine | remote admin, privilege, time, logs, scheduling, firewall, trust, Perl runtime, quotas, backup | `net-misc/openssh` (sshd + client), `app-admin/sudo`, `net-misc/chrony`, `app-admin/logrotate`, `sys-process/cronie`, `net-firewall/nftables`, `app-misc/ca-certificates`, `net-misc/curl`, `dev-lang/perl`, `sys-fs/quota`, `net-misc/rsync`, `app-arch/unzip`, `app-misc/tmux` |
| **hosting stack** — the Virtualmin GPL dependency list | web, PHP, database, mail, DNS, FTP, spam/AV, stats, guard | `www-servers/apache` (LAMP — the default), `dev-lang/php` + FPM, `dev-db/mariadb`, `mail-mta/postfix`, `mail-filter/procmail`, `net-mail/dovecot`, `mail-filter/spamassassin`, `app-antivirus/clamav`, `net-dns/bind`, `net-ftp/proftpd`, `net-analyzer/fail2ban`, `www-misc/awstats` |

- **One web tier, not two.** The stack builds Apache (LAMP) by default; an Nginx build
  (LEMP) is a separate stage build, never both on one machine. Optional in Virtualmin's
  list and **not** in the default stack: `dev-db/postgresql`, `net-mail/mailman`.
- **The hosting stack is the default set of the stage** — a `server` seed installs core +
  stack (`plan` resolves both); the core tier alone is a loadout on `@base` plus those
  atoms, not a separate stage.
- **Nothing is compiled on it**: no `@kit`; the stack's interpreters (PHP, Perl) are
  runtime nades; `sys-fs/quota` and the firewall are runtime tools.

### The nitty-gritty — what a hosting panel assumes of its OS, and how the role supplies it

| assumption | the role's answer |
|---|---|
| the hostname is an FQDN that resolves to the machine | set at seed: `/etc/hostname`, `/etc/hosts` entry, `hostnamectl set-hostname host.example.com`; mail, DNS and TLS all refuse to work sanely otherwise |
| services are systemd units, enabled without hand-work | every stack nade ships `/usr/lib/systemd/system/*.service`; arena's preset trigger enables the role's set at install |
| the box is clean of competing web stacks | one web tier only (Apache **or** Nginx), and nothing else listens on 80/443/25/110/143/993/995/53/21/3306 |
| disk quotas for `/home` exist | `sys-fs/quota` in the core; the role's mount plan carries `usrquota,grpquota` on `/home` (ext4) or enables qgroups on btrfs; the role's test enforces a limit on a test user |
| swap and memory | role mount plan gives a swap file; the panel's own guidance is ≥ 1 GiB RAM minimum, 4 GiB for the full stack with spam/AV; 2–4 GiB comfortable |
| a firewall the panel can manage | `net-firewall/nftables` core, default **deny** inbound; the role preset opens only what the built tiers listen on: 22, 80, 443, 25, 587, 110, 143, 993, 995, 53 (tcp+udp), 20–21 + passive range for FTP, 3306/5432 local only |
| clock is right before mail, DNS and TLS run | `chrony` enabled first; stack units order after `time-sync.target` |
| a trust store and HTTPS client | `ca-certificates` + `curl` — panel repo fetch and ACME |
| cron exists | `cronie`; hosting jobs (renewals, panel tasks) rely on crontabs |
| Perl exists | `dev-lang/perl` — Webmin and Virtualmin are Perl |
| logs | journald persistent (`/var/log/journal`) + `logrotate`; the stack's own logs under `/var/log` as their nades ship them |

### What is not in `@server`, and how Virtualmin GPL lands

- **Virtualmin GPL itself is not shipped** — neither Webmin, Usermin, the Virtualmin
  module, nor its installer. The operator installs the panel from its own repository onto
  the running `server` stage.
- **The panel's manual path is the one that fits**: Virtualmin's manual installation lists
  *Apache or Nginx, BIND, Postfix, Procmail, SpamAssassin, ClamAV, Dovecot, ProFTPD,
  optional MySQL/MariaDB / PostgreSQL / Mailman, quota tools, firewall tools* — the
  hosting stack above. With those already from `@server`, the panel installation is the
  Webmin/Usermin/Virtualmin module layer only; a panel owns nothing the role has not
  already configured.
- **Its automated `virtualmin-install.sh` is not the route on `@server`**: it expects a
  fresh minimal OS and says so — "Pre-installed software detected: BIND, Nginx, MariaDB,
  PHP … highly advised not to pre-install any additional packages … the installer expects
  a freshly installed OS" — it wants to install and configure that stack itself. An
  operator who prefers that route uses `@base` plus the server core atoms, not the stage.
- **Virtualmin's supported-OS list is their choice, not ours**: its Grade A list is
  Debian/Ubuntu/AlmaLinux/Rocky/RHEL. fragtoo is not on it, so the manual route is the
  applicable one until/unless fragtoo is listed or the installer taught the name.

### Gate

A clean range seeded for stage `server` must: boot to multi-user; `sshd` accept a key
login; `chronyd` report synced; `nftables` show default-deny with only the listed ports;
`hostname` be the FQDN; `perl -v` answer; a test user hit the `/home` quota; the stack
answer — an Apache vhost serves PHP-FPM, BIND answers an authoritative query for a test
zone, Postfix queues and Dovecot delivers to a mailbox, MariaDB accepts a local login,
ProFTPD accepts a login; and no compiler is present.

## Atoms

- Portage grammar; a versioned atom requires an operator.
- User shorthand: a bare `cat/pkg-1.2.3` is normalised to the minimal exact atom `=cat/pkg-1.2.3`.
- Minimal render: exact `=`, revision wildcard `~`, version prefix `=*`, ranges `>=`, `<=`, `>`, `<`,
  whole package `cat/pkg`. `:slot` and `::repo` only when supplied.
- Specificity (same scale as Portage's `best_match_to_list`):
  `cat/pkg` 1 · `>=/<=/>/<` 2 · `cat/pkg:slot` 3 · `=*` 4 · `~` 5 · `=` 6 · wildcards below.

## tcfg verbs

```
tcfg [--root DIR] list
tcfg [--root DIR] new <target> [--ver V]
tcfg [--root DIR] <target> show [package]
tcfg [--root DIR] <target> use <atom> < flag | -flag | -* | VAR: values… >
tcfg [--root DIR] <target> kw <atom> <keyword…>
tcfg [--root DIR] <target> mask <atom>
tcfg [--root DIR] <target> unmask <atom>
tcfg [--root DIR] <target> license <atom> <license…>
tcfg [--root DIR] <target> env <atom> <envfile…>
tcfg [--root DIR] <target> drop <kind> <atom>
tcfg [--root DIR] <target> why <pkg> [flag]
```

`<target>` is a stack target name or `HOST`.

## Builder path — arena owns the one-shot build (supersedes tbuild)

The former standalone `tbuild` proposal (QCOW2 → NBD → Btrfs → chroot → `emerge` →
collect → tear down) is retired. It is not the bootstrap architecture and no separate
`tbuild` binary is planned.

There are two different environments, with different lifetimes:

- `range` is the persistent, on-disk chroot on BHOST and later the clean test/handoff
  chroot. Its mount namespace is private per `range exec`; the chroot root persists.
- `arena` owns the package build lifecycle. Its builder verbs (`loadout`, `spawn`,
  `drop`) curate a target, run the clean package build and publish signed nades/channel
  indexes. The builder and client are the same `arena` binary.

During bootstrap only, a Gentoo stage3 range supplies the initial toolchain and package
tree for discovery. It is not the long-term builder image and Portage/`emerge` is not the
package build pipeline. After the first clean nade set, new build/test roots are seeded
from pinned nades, not a stage3. Recipe phases are executed by arena as the unprivileged
`builder`; the root-side orchestrator and install-metadata sidecar are described below.

## Build execution

### Pinned environment contract — implemented in `arena::buildenv`

The `arena::buildenv::from_validated_pak` constructor now creates the deterministic
environment contract from a validated source pak, its signed outer manifest, the
descriptor's declared `@kit` groups and guest-visible mount paths. It rejects malformed
package identity, a mismatched recipe path, invalid EAPI or timestamp, pre-epoch
timestamps, unsafe guest paths and missing kit directories. Its tests cover the fixed
environment, package build directory layout, `SOURCE_DATE_EPOCH`, kit path ordering,
prefix-map flags and refusal cases.

Before the phase runner is allowed to execute a recipe, arena constructs the build's
environment from the verified source pak and selected `@kit` groups:

- `SOURCE_DATE_EPOCH` is the Unix timestamp parsed from the signed outer manifest's
  RFC 3339 `built.at`; invalid and pre-epoch values are refused.
- `USER=root`, `LOGNAME=root`, `HOME=/build/home`, `SHELL=/bin/bash`,
  `LANG=C`, `LC_ALL=C`, `TZ=UTC`, and `umask 022` are fixed.
- The build tree is always `/build/<category>/<package>`, with fixed `work`,
  `temp`, and `image` directories. The verified pak root supplies `EBUILD`,
  `DISTDIR`, `FILESDIR` and `ECLASSDIR`.
- `PATH` preserves the caller-supplied order of `@kit` binary directories, then
  appends the standard system paths.
- The fingerprint's `CFLAGS` are extended with file-, debug- and macro-prefix-map
  flags for `/build`, avoiding host build-path leakage into compiler output.

This module only constructs a deterministic environment contract; it does not create
the clean chroot, drop privileges, invoke bash, implement EAPI helpers, or execute any
recipe phase. The next implementation layer must consume this contract while running
the recipe as the unprivileged `builder`, never as root.

### Install metadata capture — parser and shim implemented

The install phase may run only as the unprivileged `builder`. `arena` embeds
`libarena-install-shim.so` and supplies it with `LD_PRELOAD` for the install command:

- `chown`, `lchown`, `fchown` and `fchownat` for paths inside `$D` return success
  without changing ownership.
- `mknod` and `mknodat` for character/block nodes under `$D` emit a version-1 JSONL
  record; no device node is created by the unprivileged process.
- `setxattr`, `lsetxattr` and `fsetxattr` for `security.capability` emit the exact
  Linux vfs_cap_data bytes as lowercase hex; no privileged xattr is set by the builder.
- The root-side `arena::install_meta` parser bounds the sidecar (16 MiB / 65536 records),
  refuses unsafe relative paths, non-device modes, oversized device numbers, unsupported
  capability revisions and unknown JSON fields. The last capability update wins; duplicate
  device records and cross-kind path collisions are refused.

This is the capture contract, not yet an install execution path. The runner must pass an
append-only sidecar file descriptor, set the immutable image root for the shim, and keep
the sidecar outside `$D`. The root-side packer must independently validate each referenced
path beneath the completed image before creating nodes or applying capabilities. Shim
integration, sidecar application and nade packing are not yet complete.

 — no root for recipes, LTO + PGO for the tools (agreed 2026-12-21)

Two things taken from Gentoo's practice: an ebuild never compiles as root, and the tools
themselves are built hard.

### The recipe never gets root — `userpriv` + fakeroot-style install

Gentoo splits build phases (unprivileged `portage` user) from the install phase (under
`fakeroot`, a shim that fakes the root-only syscalls so the image directory gets the
metadata root would have written). fragtoo keeps that split, for the same reason and one
more: our recipes are untrusted bash, and inside the chroot the rw PKGDIR and the `/usr`
that becomes the published stage3 are on the same filesystem a recipe could write to.

| phase | runs as | may write | guard |
|---|---|---|---|
| unpack, prepare, configure, compile | unprivileged `builder` uid | `$WORK`, `/tmp` (noexec,nodev,nosuid) | kernel ownership; `/usr` root-owned, map ro, PKGDIR root-owned |
| install into `$D` | `builder` uid | `$D` + a metadata sidecar | shim: fake chown success; record `mknod` and `security.capability` |
| merge into the root filesystem | root — `arena` itself, trusted Rust | — | plain payload copy; no script runs at install |

The sidecar covers only what a non-root owner genuinely cannot do — small, because a nade
records no uid/gid (everything installs root:root):

- `chown` / `lchown` / `chgrp` → report success, change nothing.
- `mknod` / `mknodat` → no node on disk; sidecar record `{path, C|B, major, minor}`.
- `setxattr("security.capability")` → recorded as an `X` record (`CAP_SETFCAP` is root-only).
- `chmod` works natively — an owner may set setuid/setgid on its own file (the kernel
  strips them if the file is rewritten afterwards, so recipes chmod after copying).

`pack` merges the sidecar into the payload's `C` / `B` / `X` records. Adopting `sfperms`
too: a setuid/setgid `F` entry with no world-read bit is refused (never signed as a release).

- **Bootstrap chroot** has this for free: Portage runs inside it and `BHOST`'s `FEATURES`
  already carries `sandbox userpriv usersandbox fakeroot xattr sfperms`.
- **Once `arena` is the packager**: `arena` reproduces the split itself. The shim is a tiny `LD_PRELOAD` `.so` embedded
  in `arena` and written into the build env at run time — build-side only, so it travels
  with the executor, not the base channel.
- With `userpriv` the kernel already denies system writes; the `sandbox` write-blocker is
  belt-and-braces and not needed for correctness.

### LTO + PGO for the tools

- Workspace release profile: `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`,
  `strip = true` — whole-program inlining across the crates, one static binary per tool.
- PGO is a two-pass build for the host-only tools (`tcfg` / `loadout`):
  1. `RUSTFLAGS="-Cprofile-generate=/tmp/pgo" cargo build --release`
  2. run the golden workloads: `tcfg` fixture ops (use / kw / mask / why) and the `grin`
     round-trip corpus (pack, verify, extract)
  3. `llvm-profdata merge -o pgo.profdata /tmp/pgo/*.profdata`
  4. `RUSTFLAGS="-Cprofile-use=pgo.profdata -Cllvm-args=-pgo-warn-missing-function" cargo build --release`
  Needs the toolchain's `llvm-tools` component (`llvm-profdata`). Not installed in this
  sandbox, so the PGO pass is recorded here but unverified here; LTO is verified by build.
- `target-cpu`: host-only tools on this 9950X may take `-C target-cpu=znver5`. Anything
  that ships in a channel (`arena` in the seed, nades) is built at that channel's
  fingerprint (generic amd64) — march is part of the platform contract.

### Reproducible builds — same input, same `nade_id` (agreed 2026-12-21)

A clean chroot removes the *host*; it does not by itself make two builds equal. What
differs between two runs of the same source (seen first-hand on Gentoo binaries): PGO
profiles, LTO partitioning under different RAM, `-j`/scheduler timing, and every
environment value a build reads (locale, timezone, umask, `$HOME`, build path, timestamps).
The `SOURCE_DATE_EPOCH` convention fixes the clock; the rest is a list of inputs.

**Rule: anything that can change the output is an input — named, hashed, in the pak or the
fingerprint — never taken from the machine the build happens to run on.**

Pins every `spawn` build applies (recorded in the build log, not per-recipe):

| input | pinned to |
|---|---|
| clock | `SOURCE_DATE_EPOCH` = epoch seconds of the **pak's own `built.at`** — a signed fact in the map, not "now"; every timestamp the build emits (ar members, gzip, docs, the nade's own `built.at`) is clamped to it |
| locale / tz | `LC_ALL=C`, `LANG=C`, `TZ=UTC` |
| umask | `022` |
| identity | `USER=root`, `LOGNAME=root`, `HOME=/build/home`, `SHELL=/bin/bash` |
| paths | build dir fixed at `/build/<cat>/<pkg>` inside the chroot; compiler flags carry `-ffile-prefix-map=/build=.` `-fdebug-prefix-map=/build=.` `-fmacro-prefix-map=/build=.`; no host path can leak into a binary |
| PATH | the build root's own, written by `spawn` (the `@kit` dirs + `/usr/bin`), never the host's |
| parallelism | `MAKEOPTS` may vary for speed (output must not depend on `-j`); where a tool's output does depend on it (LTO partitioning, `-flto-partition=`), the recipe fixes it — a value the tool reads is an input, so it is fixed, not left to RAM |
| PGO | gold profile data is an **input**, hashed into the pak (`profile` digest, like `patches`); a PGO build without pinned profile data is not reproducible and is not published |
| compression | the nade payload is one zstd frame: level and `nbThreads` fixed by arena's version, that version in the fingerprint; `nade_id` covers the compressed bytes, so the compressor is part of the contract |
| nade manifest | `built.at` = the epoch (RFC 3339), `built.by` = `arena <version>` — no `now()`, no hostname, no build counter |

**The pins are for every build; the double-build gate is for releases only.** The pins above
are cheap and apply wherever `spawn` runs — release or local. The reproducibility gate is
a **release condition**: it runs on the builder when a pak is published to a channel
(`spawn` for a release channel, and the first clean build at bootstrap), never on a
client's local build or rebuild.

**The gate: build it twice.** On a release build the same pak is built a second time in a
second, fresh chroot (same seed, same fingerprint, same loadout) and the two `nade_id`s
must be equal. A mismatch fails the gate — the nade is not published — and the report
names the differing files (the manifest first, then payload entries by path) so the recipe
or the pin that leaked gets fixed. An upstream that embeds the date/host despite the pins
gets a recipe patch before it can ship; a package that cannot be made reproducible is not
published. The gate is `spawn --repro` (every release build; the bootstrap gate runs it
for all nades).

**Not gated — local builds and rebuilds.** `arena build <pkg> <change>`, `arena build -e`,
and a `HOST` build from its own loadout are local (`origin: local`): they take the pins
(they are the same `spawn`), but nothing compares their `nade_id` against a second run —
the client wants a working binary, not a proved one, and no second chroot is spent on it.
A client rebuild of the same pak with the same inputs *should* still land on the same
`nade_id` as the release (that is what the pins buy); it just is not checked, and a
local difference is not an error. A local build is never published, so the gate has
nothing to protect.

Why this matters beyond tidiness: on a release, a reproducible `nade_id` is an identity,
not a number — two independent builds of the same pak give the same file, so a bug report
names the exact bytes, a rebuild proves a rebuild didn't change anything, and a binary
can be traced back to its pak and rebuilt to compare.

## range — persistent dev chroot, reached over MCP (agreed 2026-12-21)

`spawn` is the one-shot build. `range` is the other shape: a *persistent* chroot on disk,
no qcow2, no nbd, no mkfs — `mkdir` → unpack stage3 → render, then keep using it. One
binary, `range`, both as a CLI on the host and as an MCP server the user connects to. It
serves the bootstrap first (`BHOST`, step 1), and afterwards hosts the chroot made by the
first clean build — the one Yukie connects to.

```
/var/lib/ranges/<name>/
  root/                 unpacked stage3 (amd64, --xattrs-include='*.*' --numeric-owner)
  range.conf            SRC=/home/ronan/target-build  DISTFILES=/var/cache/distfiles
                        PKGDIR=/var/cache/binpkgs/<TARGET>/<VER>  PLATFORM=…
```

### Source tree: one path inside and out

`SRC` is a host directory **bind-mounted into the chroot at the identical absolute path**
(`SRC` → `SRC`), so `cargo test`'s cwd, the edit tools and `range_exec cwd` all use the
same string. The file tools (`range_read`, `range_write`, `range_edit`, `range_ls`) operate on the host
`SRC` directly — same files the chroot sees. They require a range name to select its
configured SRC root and use relative, symlink-resistant file operations. The range never owns your source tree; `range_destroy` removes only `root/`.

### Exec: one command, private namespace

`range_exec` forks: `unshare(CLONE_NEWNS)` → `mount --make-rprivate /` → `proc` on
`root/proc`, `devtmpfs` on `root/dev`, `devpts`, tmpfs `root/tmp` (noexec,nodev,nosuid),
bind `SRC` → `SRC`, distfiles rw, PKGDIR rw, then `chroot(root)`, `chdir(cwd)`, exec
`argv`. The namespace is the process's own, so every bind vanishes when it exits — no
mount lingers. `bash -lc` only if the caller asks for it. Result: `{exit, stdout, stderr,
duration_ms}` (output byte-capped with a `truncated` flag); a timeout kills the process
group.

### Test beds — a clean range per test

A test bed is a range like any other, seeded for one test run:

```
/var/lib/ranges/test-base/   range.conf: roster=@base + the package set being tested
/var/lib/ranges/test-graphical/
```

- The planned `range_init <name> --from <channel|pinned nades>` will seed the root with
  the stage's pinned nades (see "Boot and init" — there is one init, no `INIT=` to write).
  The current implementation initializes only from a local stage3 archive; pinned-nade
  seeding is not implemented yet.
- A full-scope package test installs the roster plus the package in the bed and runs its
  checks. There is one result per package.
- Test beds are throwaway: `range_destroy` then `range_init` for the next run. Nothing a
  test writes back into a bed is evidence for the next run.

### MCP surface (Streamable HTTP, JSON-RPC 2.0)

`sudo range mcp --listen 127.0.0.1:8787 --token-file /etc/range/token`. The service is
stateless Streamable HTTP (protocol `2026-07-28`): POST-only to `/mcp`, no session state
or GET/SSE stream. Each request requires `Authorization: Bearer <token>`, the
`MCP-Protocol-Version` header and matching request `_meta`, plus `Mcp-Method`; tools
calls also require matching `Mcp-Name`. If an `Origin` header is supplied it must exactly
match an explicit `--allowed-origin` value. The server binds only to loopback and is
reached through the user-owned HTTPS tunnel below. The token file must be owned by the
service user and mode `0600` or stricter.

| tool | args | does |
|---|---|---|
| `range_list` | – | configured ranges, SRC paths and whether root/ is unpacked (seed state is not implemented) |
| `range_init` | `name`, local `stage3` path, `src`, `distfiles`, `pkgdir`, `platform?` | implemented: mkdir, unpack local stage3, copy resolv.conf; URL download and pinned-nade `seed` remain planned |
| `range_exec` | `name`, `argv`, `cwd?`, `timeout_s?` | run inside the chroot as root; returns exit/stdout/stderr and truncation state |
| `range_read` / `range_write` / `range_edit` / `range_ls` | `name`, relative `path` (+content / edits) | files under the selected range's host `SRC`, symlink traversal refused |
| `range_destroy` | `name` | remove `root/` (never `SRC`) |

Server runs as root on the host holding the chroot: it needs `CAP_SYS_ADMIN` (mount ns)
and `CAP_SYS_CHROOT`. It binds loopback only. The bearer token, exact Origin allowlist
when Origin is present, and user-owned HTTPS tunnel form the network boundary; the
connector's per-tool permission list is an additional restriction. Because `range_exec`
runs as root inside a chroot (not a security boundary against hostile code), only trusted
development operations may be sent to it.

### Why a tunnel, and what the user does

The platform accepts a user-added MCP server only as an **https Streamable-HTTP URL**, and
the machine holding the chroot is behind NAT with nothing inbound. So it dials out:

```
host:  range mcp (127.0.0.1:8787) ← cloudflared / tailscale funnel / ngrok ← public https URL
Plugins → Add your own → https URL → choose which tools to allow
```

The tunnel is user-owned (account/domain is theirs); Yukie cannot add the connector. From
this sandbox the machine is unreachable in either direction, and only HTTPS leaves the
sandbox (ssh on port 22 does not) — so sshd inside the chroot is fine for Ronan locally,
but the way Yukie gets into that chroot is this HTTPS connector, not ssh.

## Release model — design on the builder, provenance in the nade

Where config lives, and how a signed release is told apart from a rebuild off the design.

| where | what | lifetime |
|---|---|---|
| builder `/var/lib/targets/<target>/` | the loadout — the authority; only `tcfg` writes it | builder-side work |
| `loadout/<target>/<ver>.json` on fragtoo-site | the published **design**: canonical render of that loadout, hash-chained from the channel index | public, one per channel version |
| inside a spawn's qcow2 | a render of the loadout as `/etc/portage`, kernel `config.d`, `arena` itself, map at a pinned revision, distfiles ro, empty PKGDIR rw | thrown away with the qcow2 |
| inside a nade | `fingerprint`, `origin`, `loadout` hash, `built.recipe` + instance fields | travels with the binary |
| inside the stage3 / ISO | the frozen render of the loadout at that channel | travels with the system |

- The published design is public on purpose: anyone can read exactly what `kevin/0.0.1`
  was configured with. It is not the asset protected — the signed binaries are.
- The spawn chroot holds no signing key and no publish config. Recipes are untrusted bash;
  the chroot produces unsigned nades, the host signs and `drop`s after collect.

**Unique per fingerprint, not per machine.** Two kinds of build, same file format:

| | `origin` | built by | shared with |
|---|---|---|---|
| channel build | `release` | `spawn` on the builder, from the design | every client on that channel |
| local build | `local` | `arena build` on a client | nobody; cached for that client's fingerprint only |

A nade is reusable only where the fingerprint matches (and the package's resolved USE and
deps agree). `arena plan` matches the channel fingerprint and takes the signed release nade
when it fits; where the client's machine differs (their cflags, their USE edits) it rebuilds
only the affected packages in place, as `local` nades that are never published.

**Provenance is inside the signed bytes.** Two manifest fields, so identity is a fact and
not a claim — both are covered by `manifest_hash`, so by `nade_id`, so by the trailer
signature:

- `origin`: `"release"` | `"local"`.
- `loadout`: BLAKE3 of the canonical loadout document bytes the build was rendered from.
  A release build's value equals the channel index's `design.blake3`.

How the client classifies an installed nade (`arena show`, `arena why`):

| checks | verdict |
|---|---|
| trailer verifies under the pinned builder key · `origin` = release · `nade_id` listed in the signed channel shard · `loadout` == `design.blake3` | **signed release** |
| `origin` = local · `loadout` == `design.blake3` | **local rebuild, design unchanged** |
| `origin` = local · `loadout` != `design.blake3` | **local rebuild, loadout modified** (`<n>` edits vs design) |
| unknown signer · unsigned file claiming release · shard mismatch | **not a release** — refused as release, shown as a local build at most |

- A local build cannot pose as a release: it has no builder key. Signing with a user's own
  key puts that key's name in `signer`, which is not the pinned one. `arena plan` never
  accepts an unsigned or foreign-signed nade as a release.
- Support path: installed state records each package's `nade_id` and its classification
  against the channel's index. The report says, e.g., `dev-libs/foo-1.2.3: local rebuild,
  loadout modified (3 edits vs design) — not the signed release`. So when something is
  wrong on a user's machine the first question is answerable: is every package the signed
  release? A hand-modified config is never debugged as the shipped design.

### Local overlay — the client's own set of nades (agreed 2026-12-21)

With `@kit` installed, the client builds its own nades and keeps them in a **local
overlay**: a second, local-only channel on the machine that `arena plan` reads beside the
signed one. It is where the source door puts everything it compiles — not an upstream
release.

- **Signed with a local key only.** The first `arena build` that compiles creates the
  machine's own Ed25519 key (`/var/lib/arena/local/local.ed25519`, mode 0600, public half
  beside it) and every local nade's trailer uses it. The overlay root is signed with that
  key; its `signed` field carries the local key's fingerprint, never the builder's — so a
  nade from here is accepted by `arena plan` only as `origin: local` and can never pass
  as a release.
- **Layout — the channel schema, on disk:**

  ```
  /var/lib/arena/local/
    root.json + root.json.sig       signed index of what is in the overlay
    index/<cat>.json                shards, same entry schema as a channel shard
    nades/<nade_id>.nade            the built files
    local.ed25519 / .pub            the machine's key
  ```

- **Resolution order:** an atom the overlay lists is taken from the overlay; everything
  else from the channel's signed shard. The overlay only ever holds what was actually
  rebuilt for a reason (a change, patches, `-e`), so a plain install still comes entirely
  from the signed channel.
- **Two sizes of rebuild:**
  - `arena build <pkg> <change>` — one package and whatever must follow. The average
    user compiles a few changes at most, ever.
  - `arena build -e` — Gentoo's `-e`: rebuild everything, the whole installed roster,
    locally from its paks with the installed `@kit`, for a real reason (a changed
    cflag/march, a USE set the channel doesn't ship, patches). Output is a complete
    machine-local channel — every nade `origin: local`, the machine's own fingerprint
    stamp, never published, never mistaken for a release. It stays bounded because the
    fingerprint is the user's own: what differs from the channel would have been rebuilt
    by `plan` anyway.
- **Disposal:** dropping the overlay (`arena frag --local`, or removing the directory)
  leaves the signed channel untouched; `arena sync` never writes to the overlay.

## Nade — binary package format (v1, implemented in `crates/grin`)

One `.nade` file = one built package, self-contained: preface → manifest → payload →
optional signature. Integers little-endian. Hashes BLAKE3-256 (32 B), signatures Ed25519
(64 B).

Locked choices (2026-12-21):

- **BLAKE3-256 + Ed25519, kept.** Both are pure-Rust crates (`blake3`, with SIMD;
  `ed25519-dalek`), no C, no interpreter. BLAKE3 hashes at GB/s and streams, which matters
  because every download is hashed end to end; Ed25519 gives 64-byte signatures and fast
  verification with no parameter choices to get wrong. SHA-256 offers nothing here — the
  only reason to pick it would be interop with outside tools (`sha256sum`, gpg/minisign),
  which the client does not need since it is our own binary. One exception on record: the
  zstd crate statically compiles the C libzstd into the binary (still one static file, no
  runtime dep); if the build must stay 100% Rust, `ruzstd` decodes only and the encoder is
  the one C artifact.
- **Signatures are domain-separated.** The nade trailer signs
  `"fragtoo/nade/v1\n" || nade_id`; the channel root signs
  `"fragtoo/channels/v1\n" || BLAKE3(channels.json)`. A signature made for one kind of
  object can never be replayed as the other.

```
offset  size  field
0       8     magic            "FRAGNADE" (ASCII)
8       2     version          u16 = 1
10      2     flags            bit0 payload is zstd-compressed
                               bit1 signature trailer follows the payload
                               bits 2–15 zero; an unknown bit -> refuse the file
12      4     manifest_len     u32  bytes of manifest
16      8     payload_len      u64  stored payload bytes
24      8     payload_raw_len  u64  uncompressed payload bytes
32      32    manifest_hash    BLAKE3(manifest bytes)
64      32    payload_hash     BLAKE3(stored payload bytes)
--- 96 bytes ---
96            manifest         canonical UTF-8 JSON (manifest_len bytes)
…             payload          stored zstd frame, or raw if flag bit0 clear (payload_len bytes)
…             signature        Ed25519, 64 bytes, only if flag bit1
```

- `nade_id = BLAKE3(all bytes from 0 up to the signature trailer)` — the identity the
  channel index lists; computable as a download streams. The trailer signs the
  domain-separated `nade_id` (see locked choices).
- Reader rules: bounds-check every length against the file size before trusting it; check
  `manifest_hash` before parsing the manifest; `arena show <file.nade>` reads only the
  96-byte preface and the manifest.

### Manifest (canonical JSON)

Keys sorted bytewise, no insignificant whitespace, only ints / strings / arrays / objects
(no floats); its exact bytes are hashed into the preface, so determinism is checkable.

```json
{
  "atom": "=sci-ml/ggml-1.2.3",
  "cp": "sci-ml/ggml",
  "version": "1.2.3",
  "revision": 0,
  "slot": "0",
  "subslot": "0",
  "map": "fragtoo",
  "channel": "kevin/0.0.1",
  "kind": "bin",
  "origin": "release",
  "role": "runtime",
  "loadout": "<hex BLAKE3 of the canonical loadout document = channel design.blake3>",
  "patches": "<hex BLAKE3 over applied user patches; omitted when none>",
  "basis": "<hex BLAKE3 of the combo's basis document (resolved flags + configure digest); omitted on local builds>",
  "fingerprint": {
    "arch": "amd64", "march": "znver5",
    "cflags": "-O2 -pipe -march=znver5",
    "abi": "glibc", "use": ["lto", "pgo"], "keywords": ["amd64"]
  },
  "use": {"on": ["cuda", "opencl"], "off": ["blas"]},
  "deps": ["dev-libs/foo>=1.2", "virtual/libc"],
  "provides": ["dev-python/…"],
  "conflicts": ["dev-libs/old-ggml"],
  "breaks": ["dev-libs/foo<1.2"],
  "conffiles": ["etc/xdg/user-dirs.defaults"],
  "built": {"at": "2026-12-21T00:00:00Z", "by": "spawn 0.1.0", "recipe": "blake3:<hex>"},
  "payload": {"codec": "zstd", "level": 9, "entries": 1234, "bytes": 4567890},
  "signer": "ed25519:<fingerprint>"
}
```

- `fingerprint` is what `arena plan` matches a user's machine against, alongside the
  channel; `use`/`deps`/`provides` are what the resolver consumes.
- `use`, `atom` are copies (the channel shard carries them too, so planning never has to
  download a nade).
- `deps` / `provides` / `conflicts` / `breaks` are the whole dependency vocabulary, stamped
  in the signed manifest (and mirrored into the channel shard). `conflicts`: atoms that
  must never be installed alongside this nade (dpkg `Conflicts`). `breaks`: atoms that
  must not be installed **in those versions** alongside it (dpkg `Breaks`) — normally a
  version range like `dev-libs/foo<1.2`, resolved by upgrading the other package, not by
  removing it. Both are required to be `cat/pkg` atoms (non-empty, contain `/`, no
  whitespace/control chars); a manifest omitting them parses as empty lists. There are no
  USE-conditional deps on a client: the variant that got built has its deps fixed.
- `conffiles` (list of `etc/…` paths; always serialized, `[]` when none): the nade's
  configuration files. Bin nades only (a pak refuses them); every entry is an `etc/` file
  path (no leading `/`, no empty, `.` or `..` component, no trailing `/`), the list sorted
  bytewise and unique, and `pack` refuses the nade unless each named path is a regular file
  in the payload. The installed record keeps each one's shipped hash and the merge
  applies the three-way rule — see "Conffiles" under arena.
- `kind` (`"bin"` | `"src"`, required, no default): a `bin` is an installable nade, a
  `src` is a pak (recipe + source inputs; see "pak and nade"). An absent or unknown value
  does not parse.
- `role` (`"runtime"` | `"dev"` | `"tool"`, required on `kind: "bin"`, forbidden on
  `"src"`; see "The split"): what the nade is for. `arena plan` for an install resolves
  `runtime` only; `dev` only enters a build root; `tool` nades are `@kit` members. A `dev`
  nade must name its runtime nade exactly in `deps` — `=cat/pkg-<ver>` (revision as
  `-rN` when non-zero), the `libfoo-dev → libfooN (= version)` rule — and `pack` refuses
  one without it. `pack` sets `role` from the split rules.
- `origin` (`"release"` | `"local"`, required, no default) and `loadout` (64 lowercase hex,
  present for every release; omitted only on a `local` build whose loadout is unknown) are
  the release-vs-rebuild identity (see Release model). `pack` refuses `origin: "release"`
  without a valid `loadout`; a manifest with an unknown origin value fails to parse.
- `patches` (optional, 64 lowercase hex): digest of the user patches applied when this nade
  was built (see Patches); omitted when none. Same validation as `loadout` when present.
- `basis` (optional, 64 lowercase hex): BLAKE3 of the combo's basis document — the recorded
  variant run the nade was cut from (see Bootstrap step 4). Omitted when the nade was not
  cut from a recorded combo; shape-checked like `patches` when present. It ties a nade to
  the recorded run, where `loadout` ties it to the design.
- `kernel` (optional object; omitted on every nade that is not kernel-related):
  `{"release": "<kver>", "abi": "<64 hex>", "config": "<64 hex>"}` — `config` on a kernel
  nade (`sys-kernel/<flavour>-linux`) only (and required there); `-linux-headers` and
  out-of-tree module nades carry `release` + `abi` only; firmware carries none. `release`
  must end `-fragtoo.<abi8>`, so the string and the abi cannot disagree silently.
- kernel names: `sys-kernel/<flavour>-linux` is a kernel nade,
  `sys-kernel/<flavour>-linux-headers` its headers nade (flavour `[a-z0-9][a-z0-9.-]*`, no
  trailing `-` or `.`); different flavours are different packages and coexist. Every
  kernel nade lists `virtual/kernel` in `provides` and no other nade may.
- `firmware` (optional array of family names, module nades only): the firmware families
  a module nade expects, e.g. `["iwlwifi", "rtw89"]` — each names a
  `sys-firmware/linux-firmware-<family>` nade so `plan` brings it with the module. Omitted
  otherwise (plain nades, kernel nade, headers nade, firmware nades, src paks). Each name
  is a firmware directory name (`[a-z0-9][a-z0-9_-]*`, max 64 bytes), the list non-empty
  and without duplicates, order as given.

### Payload — entry stream

Entries sorted bytewise by path, metadata and content in one pass; the whole stream is one
zstd frame (codec and level recorded in the manifest).

Compression decision: **one zstd frame over the whole entry stream**, not per entry. A
single frame lets the text/ELF parts of neighbouring files share zstd's window (much
better ratio than resetting per file) and keeps the payload a plain forward stream that
hashes and extracts in one pass. Cost: no random access into an entry without
decompressing everything before it — irrelevant for install, which reads the whole stream
anyway. Builder default: level 19, multithreaded (`-T0`), stored in the manifest so a
reader never guesses; the flag bit0 + `payload.codec` allow `none` later if an entry is
already compressed.

```
tag        u8   'F' file 'D' dir 'L' symlink 'H' hardlink 'P' fifo 'C' char dev 'B' block dev 'X' xattr
path_len   u16  LE
path       bytes (relative: no leading '/', no NUL, no '.' or '..' component, UTF-8)
mode       u32  LE  permission bits only (0o7777)
then by tag:
  F   size u64 LE · hash [32]B BLAKE3(content) · content bytes
  D   —
  L   target_len u16 · target bytes
  H   ref_len u16 · path of the earlier F entry it links to
  P   —
  C/B major u32 · minor u32
  X   name_len u16 · name · value_len u32 · value      (attaches to the preceding entry)
```

- Every path once. Duplicate path, absolute path, `..` → reject the nade.
- Hardlinks: first occurrence is `F`, later ones `H` pointing at it — content stored once.
  "First" means first in sorted-path order; the reader keeps a map of paths already written
  and rejects an `H` whose ref is not an earlier `F`. Shared xattrs go on the `F` record.
- xattrs (`security.capability` filecaps, `user.*`) are `X` records right after their entry.
- No per-entry mtime: extracted entries get the manifest's `built.at` epoch, so repacking
  the same tree gives the same payload.
- `payload.entries` / `payload.bytes` are sanity counts, not an index. The reader hashes
  while streaming into a staging dir and only renames into place after `payload_hash`
  matches.

## Channel index — fragtoo-site (signed chain)

Three levels on GitHub Pages, canonical JSON; the chain hangs from one Ed25519 signature
the client pins:

```
channels.json                        signed: channels.json.sig
index/<target>/<ver>.json            blake3 listed in channels.json
index/<target>/<ver>/<cat>.json.zst  blake3 listed in the channel index
loadout/<target>/<ver>.json          blake3 = the channel index's design.blake3
```

```json
{
  "schema": 1,
  "signed": "ed25519:<fingerprint>",
  "generated": "2026-12-21T00:00:00Z",
  "channels": {
    "kevin/0.0.1": {"index": "index/kevin/0.0.1.json", "blake3": "<hex>", "updated": "…"}
  }
}
```

```json
{
  "schema": 1, "channel": "kevin/0.0.1", "target": "kevin", "ver": "0.0.1",
  "generated": "…",
  "fingerprint": {"arch": "amd64", "march": "znver5", "cflags": "…", "abi": "glibc",
                  "use": ["lto", "pgo"], "keywords": ["amd64"]},
  "design": {"loadout": "loadout/kevin/0.0.1.json", "blake3": "<hex>"},
  "roster": ["sci-ml/ggml"],
  "kit": {"c": ["sys-devel/gcc", "sys-devel/binutils", "sys-devel/make"],
          "rust": ["dev-lang/rust"]},
  "shards": {"sci-ml": {"path": "index/kevin/0.0.1/sci-ml.json.zst", "blake3": "<hex>", "count": 12}}
}
```

```json
{
  "schema": 1, "channel": "kevin/0.0.1", "cat": "sci-ml",
  "nades": [
    {"atom": "=sci-ml/ggml-1.2.3", "cp": "sci-ml/ggml", "version": "1.2.3", "revision": 0,
     "slot": "0", "subslot": "0",
     "nade_id": "<hex>", "size": 12345678,
     "release": "kevin-0.0.1.1", "asset": "sci-ml_ggml-1.2.3.nade", "role": "runtime",
     "use": {"on": ["cuda", "opencl"], "off": ["blas"]},
     "deps": ["dev-libs/foo>=1.2"], "provides": [],
     "conflicts": ["dev-libs/old-ggml"], "breaks": ["dev-libs/foo<1.2"]}
  ]
}
```

- Verification chain: pinned pubkey → `channels.json` matches `.sig` → channel index bytes
  hash to the root's `blake3` → shard bytes hash to the channel index's `blake3` →
  downloaded nade bytes hash to the shard's `nade_id` → the nade's manifest `loadout` equals
  the channel index's `design.blake3` for a release. Nothing unsigned is trusted. The design
  document itself (`loadout/<target>/<ver>.json`) is fetched by hash if a client wants to
  read or diff it.
- `release` + `asset` give the URL `https://github.com/<owner>/fragtoo-site/releases/download/<release>/<asset>`.
  A publish spreads nades across as many releases as it needs (≤1000 assets each):
  `kevin-0.0.1.1`, `.2`, … A nade ≥ 2 GiB is stored as ordered `.partNN` assets with
  `"parts": [{"asset": …, "size": …, "blake3": …}, …]` in the shard entry, reassembled
  before the `nade_id` check.
- `arena sync` fetches `channels.json`, then only the channel index and the shards whose
  hash changed.
- Installed state on the client (not part of the release contract): per package
  `{ atom, nade_id, origin, loadout, installed_at, owned paths }`, text for now; the
  `origin`/`loadout` copy is what makes "is this the signed release?" answerable offline.

### Implementation status

`crates/grin` (v0.10.0) implements the format: `pack` (scan staged tree → entry stream →
zstd frame → preface → manifest → optional Ed25519 trailer), `verify` (manifest hash,
payload hash, signature, no trailing bytes), `list`, and `extract` (stages beside `dest`,
commits only after hashes/counters/signature check). `built.at` is applied as mtime after
the commit. Tests: synthetic package tree with hard links, symlinks, fifo, setuid, xattrs,
uncompressed mode, tamper cases, and hand-built malicious payloads (traversal, duplicate
paths, bad hardlink refs, entries under symlinks). See `crates/nade/tests/roundtrip.rs`.

Deliberate details settled while implementing:

- An unsigned manifest omits the `signer` key entirely (canonical JSON forbids `null`).
- `payload.entries` counts path records only; `X` records are not counted.
- `verify(key: None)` skips the signature; `verify(key: Some)` requires a signed file.
  `extract` follows the same rule.
- The streaming decoder caps `manifest_len` at 64 MiB (sanity bound).
- `Manifest::origin: Origin` (`Release` | `Local`) and `Manifest::loadout: Option<String>`
  (validated: 64 lowercase hex; required for `release`). `Manifest::validate` runs in
  `canonical_bytes` (so `pack`) and in `parse_canonical` (so `open`/`verify`). Both fields
  sit inside the hashed and signed manifest bytes; tests flip a loadout hex digit, flip an
  origin byte, and reject `release` with missing/malformed `loadout`.
- `Manifest::conflicts` / `Manifest::breaks: Vec<String>` (serde default → empty when the
  key is absent). `validate` requires each entry be a `cat/pkg` atom. Always serialized
  (an empty list is `[]`), so the canonical bytes state the answer explicitly. Tests:
  round-trip of both lists, absent keys parse as empty, a one-byte edit to a stored
  `conflicts` entry is a manifest hash mismatch.
- `Manifest::patches: Option<String>` — digest of the applied user-patch set; omitted when
  none, validated as 64 lowercase hex. Tests round-trip a digest, remove the key (parses
  as `None`), reject malformed values at `pack`, and show that flipping one stored hex
  digit is a manifest hash mismatch.
- `Manifest::kind: Kind` (`Bin` | `Src`, required, no default) and `Manifest::role:
  Option<Role>` (`Runtime` | `Dev` | `Tool`), in the crate since grin v0.6.0. `validate`
  (so `pack`/`open`/`verify`) requires a role on `kind: bin`, refuses one on `kind: src`
  (a pak carries no role), and refuses a `dev` nade that does not list its own exact atom
  (`Manifest::exact_atom()` → `=cat/pkg-<ver>`, `-rN` when `revision` is non-zero) in
  `deps`. Both sit inside the hashed manifest bytes; tests cover the round trip, the
  canonical key order, an edited stored `role` → `HashMismatch("manifest")`, and each
  refusal at `pack`.
- `Manifest::basis: Option<String>` (`basis` in the canonical bytes, omitted when `None`),
  in the crate since grin v0.7.0 — the BLAKE3 of the combo's basis document, recorded as
  arena builds the combo from paks (per-package resolved USE and configure digest). Same
  shape as `patches`/`loadout`: 64 lowercase hex, validated by `validate` when present,
  optional for both origins (a local `-e` rebuild may record its own basis; a plain
  local build omits it). Tests: absent key parses as `None`, round trip, canonical order
  (`atom` < `basis` < `breaks` < `built`), edited stored digit →
  `HashMismatch("manifest")`, malformed rejected by `pack`.
- `Manifest::kernel: Option<Kernel>` — `Kernel { release, abi, config: Option<String> }`
  (`deny_unknown_fields`; `config` omitted when `None`), in the crate since grin v0.8.0.
  `validate`: `kernel.abi` 64 lowercase hex; `kernel.release` non-empty, no whitespace,
  control chars or `/`, and ending `-fragtoo.<abi[..8]>` (the release string carries the
  abi by construction); `kernel.config`, when present, 64 lowercase hex and only on a
  kernel nade (`cp == sys-kernel/<flavour>-linux`), which requires it; a kernel nade
  without a `kernel` object is refused. Canonical order: `fingerprint` < `kernel` <
  `kind` < `loadout`; inside the object `abi` < `config` < `release`. Tests: unit
  `kernel_object_rules` (kernel/headers/module/firmware shapes, abi hex, release suffix
  and spacing, config placement, unknown/absent fields, null config not canonical) and
  integration `kernel_identity_round_trips_inside_the_signed_bytes` (signed round trip of
  a `sys-kernel/fragtoo-linux-6.16.1:6.16/1a2b3c4d` nade, headers and `sys-fs/zfs` module
  nades, edited stored `abi` digit → `HashMismatch("manifest")`, refusals at `pack`).
- `kernel_package(cp) -> Option<KernelPackage>` (grin v0.10.0) — `Kernel(flavour)` for
  `sys-kernel/<flavour>-linux`, `Headers(flavour)` for
  `sys-kernel/<flavour>-linux-headers`, flavour `[a-z0-9][a-z0-9.-]*` not ending in `-`
  or `.`; anything else under `sys-kernel/` (including the retired flavourless
  `sys-kernel/linux`) is an ordinary package. `Manifest::kernel_package()` wraps it, and a
  kernel nade must list `virtual/kernel` in `provides` while no other nade may. Tests:
  `kernel_flavours_are_package_names_and_provide_virtual_kernel` (flavours classify, bad
  names don't, two kernel nades both valid, headers/module/plain claiming
  `virtual/kernel` refused).
- `Manifest::firmware: Option<Vec<String>>` (omitted when `None`), in the crate since nade
  v0.9.0 — module nades only (`is_module_nade()`: bin, `kernel` present, cp a kernel
  package of neither kind). `validate`: non-empty, each name
  `[a-z0-9][a-z0-9_-]*` up to 64 bytes, no duplicates, order kept. Canonical order:
  `fingerprint` < `firmware` < `kernel` < `kind`. Tests: unit `firmware_rules` (module
  nade ok, plain/kernel/headers/firmware/src refused, empty/duplicates/bad names,
  absent → `None`, non-array fails to parse) and integration
  `module_firmware_list_round_trips_and_cannot_be_edited` (signed `sys-fs/zfs` module nade
  with `["iwlwifi","rtw89"]`, edited stored family → `HashMismatch("manifest")`,
  refusals at `pack`).

## arena — the package manager (module-index trigger, kernel link, installed state, merge/remove, crash safety and lock, remove checks, module-index sweep, channel verbs)

`crates/arena` (v0.9.0) is the package manager crate, library and binary (`arena`).
Written so far:

- `arena::module_index` — the `module-index` trigger: the index files of a
  `/lib/modules/<kver>` directory rebuilt from the modules themselves.
- `arena::kernel_link` — the active kernel link, `/usr/src/linux`, driven by the `kernel`
  verb (above, "The active kernel link").
- `arena::installed` — the installed-state database: one JSON record per installed package.
- `arena::merge` — the merge path (a binary nade's files into the root, the state record,
  then the triggers; `--override` replaces existing files instead of refusing; conffiles
  follow the three-way rule) and the remove path (`--purge` removes conffiles too; a
  removal another installed package depends on is refused unless `--break-deps`).
- `arena::depends` — the reverse-dependency check used by the remove path: dep-atom
  matching against the installed records' `deps` and `provides` (`cat/pkg`, operators,
  `:slot`, virtuals, SONAMEs).
- `arena::lock` — the process lock: `flock(LOCK_EX)` on `<root>/var/lib/arena/lock`, held
  for every operation that changes the root.
- `arena::journal` — the intent journal: the plan of a merge or remove written durably to
  `<root>/var/lib/arena/journal.json` before the first change; `recover` rolls a crashed
  run forward and sweeps leftover staging trees.
- `arena::config` — the client configuration `etc/arena/arena.conf` (`CHANNEL`, `SITE`,
  optional `FINGERPRINT` pin).
- `arena::channel` — the signed channel: `sync` fetches and verifies the chain into the
  synced mirror, `load` re-verifies it, `classify`/`plan` read it.
- `arena::resolve` — the resolver (`resolve`, `plan_loaded`, `plan`), the verdict
  (`classify`), `dependents`, `roster_has`.

The binary carries `kernel`, `build [--override] <FILE.nade>` (merge one nade),
`frag [--purge] [--break-deps] <cat/pkg>` (remove one package), `recover`, `sweep`,
`sync`, `plan`, `show` and `why`. Of the command set only `loadout`, `spawn` and `drop`
are not written yet; `build` still takes a nade file and does not download nades from a
channel.

### Implementation status — `arena::module_index`

- `rewrite(dir) -> Result<Report>` — the trigger: build the index for a
  `/lib/modules/<kver>` directory and write the four files (`modules.dep`,
  `modules.alias`, `modules.softdep`, `modules.symbols`), each replaced atomically (temp
  file in the same directory + rename). `Report { modules, unresolved }`.
- `build(dir) -> Result<Built>` — the same text without writing:
  `Built { modules, dep, alias, softdep, symbols, unresolved }`.
- `load_modules(dir) -> Result<Vec<ModuleInfo>>` — scan (recursive, symlinks never
  followed) and parse every module, in index order. `ModuleInfo { name, path, depends,
  aliases, softdeps, symbols, vermagic }`.
- Parsing is hand-rolled on purpose: ELF64 little-endian section walk for `.modinfo` and
  `__ksymtab_strings` (extended section numbering handled); `.ko.zst` is one zstd frame
  (`zstd` crate — libzstd statically linked, no tool runs at install).
- Refusals (each names the module file): not an ELF / 32-bit / big-endian / truncated,
  no `.modinfo` section, `.modinfo` entry without `=`, `__ksymtab_strings` not ending in
  NUL, bad zstd frame, any `.ko.*` extension other than `.zst`, empty module name,
  duplicate module name (`extra/foo.ko` vs `kernel/foo.ko.zst`; also
  `snd-hda-intel.ko` vs `snd_hda_intel.ko`). A `depends=` name with no module present is
  not an error: it is skipped from `modules.dep` and reported once in `unresolved`.
  Dependency cycles terminate; a module never lists itself.
- Tests: 4 unit (`module_names_follow_kmod`, `modinfo_fields_are_read_in_order`,
  `modinfo_edge_cases`, `ksymtab_strings_rules`) and 8 integration against a synthetic
  kernel tree with zstd-wrapped and plain ELF modules, `modules.order`, a symlink `build/`
  and a symlinked `.ko` that must be skipped, stale index replacement, idempotence, and the
  refusals above. Workspace total at 0.2.0: 78 tests (tcore 25, grin 11 + 18, arena
  6 + 10 + 8).
- Reference used: kmod's `tools/depmod.c` and `libkmod/libkmod-elf.c` (text shapes, header
  comments, `modname_normalize`, `__ksymtab_strings`). One difference kept from the plan:
  `modules.dep` dependencies come from `depends=`, not from re-resolving undefined
  symbols.
- Since 0.3.0 the install engine calls `rewrite` on merge and removal (next section).
- Since 0.7.0, when a rewrite reports zero modules left under the `<kver>` directory the
  trigger calls `module_index::sweep(dir)` — see "Remove dependency checks and the
  module-index sweep". The resolver verbs are still to come.


### Implementation status — installed state, merge and remove (`arena` 0.3.0)

**The installed-state database — `arena::installed`.** One JSON record per installed
package at `<root>/var/lib/arena/installed/<category>/<package>.json` (pretty-printed,
written atomically: temp file in the same directory + rename). A record:

- `atom` (`=cat/pkg-<ver>`, `-rN` when the revision is non-zero), `cp`, `version`,
  `revision`, `slot`, `subslot`, `role` (runtime | dev | tool), `origin` (release |
  local), `nade_id` (BLAKE3 of every byte before the signature trailer), `loadout`
  (omitted when unknown), `kernel` (release/abi/config, kernel nades only),
  `installed_at` (RFC 3339 UTC), `owned`.
- `owned` is every path the package owns, root-relative, bytewise sorted, directories
  included (a directory may appear in several records). Paths are recorded as they landed
  in the root — after an in-root symlink was resolved — so a removal deletes exactly what
  the merge put down. A payload path equal to or under `var/lib/arena` is refused
  (`arena's own state directory is not package territory`).
- Reading checks the record: known fields only (`deny_unknown_fields`), cp `cat/pkg` with
  `[A-Za-z0-9+_.-]` components, every owned path safe (relative, no `.`/`..`, no NUL),
  sorted and unique, the record's `cp` equal to the file name. A record that does not fit
  is an `Error::State`, not a guess. `list` skips dot-files and anything not `*.json`.
- API: `get(root, cp)`, `list(root)` (sorted by cp; a missing database is empty), `put`,
  `delete` (removes an emptied category directory too), `record_path`, `valid_cp`,
  `valid_path`, `Record` (serde), `STATE_DIR`, `INSTALLED_DIR`.

**The merge path — `arena::merge::merge(root, nade_path, key, booted)`.**

1. Reads the manifest; a source pak (`kind: "src"`) is refused (`Error::Install`).
2. Extracts into a staging tree under `<root>/var/lib/arena/tmp/merge-…` with
   `grin::extract` — hashes, counters and (with `key: Some`) the signature check run
   before anything in the root changes. The staging tree is removed whatever happens.
3. Resolves where every payload entry lands: parent components that are symlinks are
   followed as long as the target stays inside the root (`/lib -> usr/lib` works: a
   payload path `lib/libx/thing` lands at `usr/lib/libx/thing` and is recorded there);
   the final component of a file is never followed (a symlink there is replaced, not
   traversed). Directory entries follow the final component too, so a payload directory
   that coincides with an existing usr-merged link is that directory. A non-directory in
   the middle of the path is `Error::Conflict` unless the same package owned it before (a
   file becoming a directory). Two payload paths that land on the same place are refused.
4. Checks every new path against the state before touching the root: a path owned by
   another package is refused (`owned by <cp>`); an existing non-directory not owned by
   any package is refused (`exists on disk and is not owned by any package`) — nothing
   unowned is overwritten; a directory is never replaced by a file unless the same
   package owned it before. A conflict returns `Error::Conflict { path, reason }` and
   changes nothing (the staging tree is removed). With `MergeOptions { override_existing:
   true }` (`arena build --override`) the refused cases are taken instead — see
   "`--override`" below.
5. Applies: drops old owned paths the new version no longer owns (deepest first; an
   obsolete directory goes only when empty), creates directories shallowest first (mode
   from the payload; an existing directory keeps its mode), then moves every file,
   symlink, fifo and device from the staging tree into place by `rename` (same
   filesystem: hard links are the staged inodes, xattrs travel with the file). A path
   that changes between file and directory across an upgrade is dropped first when the
   same package owned it.
6. Writes the record, then runs the triggers: `module_index::rewrite` for every
   `…/lib/modules/<kver>` directory the merge touched (both `usr/lib/modules/…` and a
   bare `lib/modules/…` are recognised), and `kernel_link::refresh` with the booted kver
   (`booted: None` reads `/proc/sys/kernel/osrelease`). A trigger that fails is reported
   in `Triggers::warnings` — the files and the record are already in place; the merge is
   not rolled back.

`MergeReport { cp, atom, nade_id, replaced, paths, removed, overwritten, conffiles_kept,
conffiles_beside, triggers }`; `replaced` is the previous atom on an upgrade, `overwritten`
lists what `--override` displaced, `conffiles_kept` / `conffiles_beside` are the conffiles
left as the admin had them and the `<path>.nade-new` sidecars written. Re-merging the same
version is an ordinary upgrade.

**The remove path — `arena::merge::remove(root, cp, booted)`.** Takes the record's owned
paths deepest first: files and symlinks unlinked, directories removed only when empty (a
directory another package's files still sit in is kept), the package's conffiles left on
disk unless `--purge`, then the record is deleted and the triggers run. After the triggers
the kept directories are tried again once — the kernel link refresh removes arena's own
`/usr/src/linux` symlink, which can empty `usr/src`. Not installed → `Error::Install("<cp>
is not installed")`. `remove_with(root, cp, booted, &RemoveOptions { purge })` is the same
with `--purge` (`arena frag --purge <cat/pkg>`), which deletes the conffiles too.
`RemoveReport { cp, atom, removed, kept_dirs, conffiles_kept, triggers }`.

**Binary.** `arena [--root DIR] [--osrelease KVER] build [--override] <FILE.nade>`
merges one binary nade (no key given: a signature is not required — channel verification
comes with `sync`/`plan`); `arena [--root DIR] [--osrelease KVER] frag [--purge] <cat/pkg>`
removes one package. Both print the report and the trigger lines.

### `--override` — replacing local files on request (`arena` 0.4.0)

A refused merge leaves the root untouched and says why; every refusal about something on
disk ends `pass --override to replace it`. When the admin has looked and wants the nade's
files anyway (a botched local edit, a hand-installed file, a config they want reset),
they re-run **the same command with `--override`**:

```
arena build <FILE.nade>               # refused: /usr/bin/tool exists on disk and is not owned by any package (pass --override to replace it)
arena build --override <FILE.nade>    # the same install: the existing file is ignored and overwritten
```

- **API:** `MergeOptions { override_existing: bool }` and
  `merge_with(root, nade_path, key, booted, &options)`; `merge(...)` is the default
  (no override). The flag is accepted before or after the file; it is the only option
  `build` takes.
- **What it takes over** (each is recorded, see below): an unowned file, symlink or other
  non-directory where the nade writes a file or needs a directory; a file owned by another
  package (the path is struck from **every record that lists it** — a directory may have
  several owners; the report and `Record.overridden` list one entry per former owner); an
  empty directory where the nade writes a file; a non-directory blocking an ancestor
  directory of a payload path.
- **What it never does:** a **non-empty directory** in the way of a file is still refused
  (`non-empty directory is in the way (its contents are not removed, not even with
  --override)`); `var/lib/arena` (arena's own state) is never package territory; two
  payload paths landing on one place are still refused. All checks happen before
  anything is changed, so a refusal under `--override` also changes nothing.
- **It leaves a mark.** `Record.overridden: Vec<Displaced>` (omitted when empty) lists
  every path this package displaced: `{ "path": "usr/bin/tool", "from": "app-misc/a" }`
  when it came out of another package's record, `{ "path": "etc/foo.conf" }` when it was
  unowned on disk. `MergeReport.overwritten` carries the same list; the CLI prints
  `overwritten (--override): N path(s)` and one line per path (`(was unowned on disk)` or
  `(taken from <cp>)`). Displaced paths are counted in `removed`.
- **Why so blunt:** the failure is a whole-file one — local files a package owns are
  exactly what the admin wants replaced when they pass the switch; per-path pins would
  just re-state the refusal path by path. The switch changes only the on-disk clash
  checks: ownership bookkeeping stays exact, and the record says what was taken.
- **Tests added (5):** `override_replaces_unowned_files_and_obstacles_in_the_way`,
  `override_still_refuses_a_non_empty_directory_and_changes_nothing`,
  `override_takes_a_path_from_another_package_and_strikes_it_from_that_record`,
  `override_never_opens_arenas_own_state_directory`,
  `cli_build_override_replaces_an_unowned_file_and_says_what_it_took`.

### Conffiles — the admin's files (`arena` 0.5.0, `grin` 0.12.0)

A nade declares its configuration files in the manifest: `conffiles: ["etc/…", …]` — bin
nades only, sorted and unique, each a regular file in the payload (`grin::pack` refuses
anything else; arena re-checks at merge). A declared file the package installed is the
admin's from then on. The record keeps each one's shipped-content hash
(`Record.conffiles`: path → BLAKE3 hex, 64 lowercase digits; omitted when the package has
none, and every key must be one of `owned`), and the merge applies a three-way rule
before anything on disk changes:

| on disk | old shipped | new shipped | result |
|---|---|---|---|
| absent | was a conffile | anything | stays absent — a deleted conffile is not resurrected |
| equal to new | — | N | left alone; a stale `<path>.nade-new` is cleared |
| equal to old shipped | O | N | replaced by the new version — untouched file, normal upgrade |
| differs from old shipped | O | N ≠ O | kept as it is; the new version written beside it as `<path>.nade-new` |
| differs from old shipped | O | N = O | kept; nothing to ship (there is no newer content) |
| unowned on disk (left by a `frag`) | none | N | adopted: equal → left alone; differs → kept with `N` beside it |
| was an ordinary file of the old version | none | N | replaced like any upgrade (the package only now declares it a conffile) |

- **`--override` wins:** it replaces a conffile like any other existing file, no beside-copy.
- **Dropped conffiles:** a conffile the new version no longer ships — modified on disk is
  left where it is (becomes unowned); untouched is removed with the rest of the old version.
- **`frag` keeps conffiles** on disk (`RemoveReport.conffiles_kept`); `arena frag --purge`
  removes them too (`RemoveOptions { purge: true }`, `merge::remove_with`). A leftover
  conffile is unowned and is adopted on reinstall by the table above.
- **The stored hash is always the new shipped content**, so the next upgrade's comparison
  stays right even while the admin's file is kept. The record owns the conffile path
  normally (it is in `owned`); `<path>.nade-new` is arena's own sidecar — never in `owned`,
  never deleted by `frag`, overwritten by the next upgrade that ships a new version, cleared
  when none is needed.
- **Reports/CLI:** `MergeReport.conffiles_kept` (paths left as the admin had them, deleted
  ones included) and `MergeReport.conffiles_beside` (the sidecars written); the CLI prints
  `conffiles kept as on disk: N` and one line per path, with `(package version at
  /<path>.nade-new)` when there is a sidecar.
- **Tests added (9):** `override_a_shared_directory_is_struck_from_every_owner`,
  `conffiles_are_recorded_and_an_untouched_one_is_replaced_on_upgrade`,
  `an_edited_conffile_is_kept_and_the_new_version_written_beside_it`,
  `a_same_as_shipped_new_version_is_kept_without_a_beside_copy`,
  `a_deleted_conffile_stays_deleted_on_upgrade`,
  `override_replaces_an_edited_conffile_like_any_other_file`,
  `frag_keeps_conffiles_and_purge_removes_them`,
  `reinstalling_over_a_leftover_edited_conffile_keeps_it_and_ships_new_beside`,
  `a_dropped_conffile_is_kept_only_when_the_admin_modified_it`.
  Grin side: `conffiles_rules` (unit) and
  `conffiles_round_trip_and_must_be_regular_files_in_the_payload` (round trip, tamper →
  `HashMismatch("manifest")`, pack refusals for missing / directory / symlink).

### Crash safety and the lock (`arena` 0.6.0)

**The lock — `arena::lock`.** Every operation that changes the root holds an exclusive
`flock` on `<root>/var/lib/arena/lock` for its whole run: `merge_with`, `remove_with`,
`recover`, and the CLI's `kernel use` / `kernel refresh`. `lock(root)` blocks until the
holder lets go (the file description is closed on drop or on process death, so a killed
arena can never leave the lock stuck); `try_lock(root)` returns `None` instead of waiting.
Nothing is placed before the lock is taken, and two arena processes never interleave.

**The intent journal — `arena::journal`.** Before a merge or remove changes a single path
it writes its whole plan to `<root>/var/lib/arena/journal.json` — temp file, `fsync`,
rename, directory `fsync`. Fields: `version: 1`, `op` (`"merge"` | `"remove"`), `cp`,
`atom`, and

- `stage` — the root-relative staging tree holding the extracted payload (merge);
- `to_remove` — paths to drop first, deepest first;
- `dirs` — directories to create (`src`, `dst`, `mode`), shallowest first;
- `files` — staged files to rename into place (`src`, `dst`), kept conffiles excluded;
- `sidecars` — `<path>.nade-new` copies (`src`, `dst`, `mode`);
- `cleanup` — stale sidecars to delete;
- `taken` — `{ other cp: [paths] }` to strike from other packages' records;
- `kvers` — module trees to re-index (and the kernel link to refresh);
- `record` — the new installed-state record (merge only).

The apply step is `journal::apply(root, &j)` — remove, create dirs, rename files, copy
sidecars, delete cleanup — and every step is idempotent. After the records and the
triggers, the staging tree is removed and the journal cleared.

**Recovery — roll forward.** `journal::recover(root, booted)` reads a pending journal and
finishes the plan: apply (a staged source that is gone and whose destination exists is
left alone — the file was moved before the crash), the taken-record strikings, the record
write, the triggers (from `kvers`), staging removal, journal clear. It returns
`RecoveryReport { op, cp, atom, removed, placed, triggers }`. `merge_with` and
`remove_with` call it first thing after taking the lock, so a crashed operation is
completed before anything new starts; the report travels in `MergeReport.recovered` /
`RemoveReport.recovered` and the CLI prints it (`recovered an interrupted merge of
app-misc/a (=app-misc/a-1.0): 0 removed, 5 placed, journal cleared`). `arena recover` runs
it on demand (`nothing to recover` when clean). A journal with `version != 1` is refused,
never misread.

**Sweep.** With no journal pending (or after recovery), `recover` sweeps what nothing can
claim: every entry under `<root>/var/lib/arena/tmp` and half-written record temps
(`installed/<cat>/.<name>.json.tmp-<pid>`). A merge refused at its checks never writes a
journal — the root is untouched and its staging tree is removed.

**Order.** lock → recover (finish any interrupted plan) → checks / plan → journal write →
apply → records → triggers → staging removal → journal clear → unlock.

**Tests (12).** `crates/arena/tests/journal.rs` (8):
`journal_round_trips_and_a_foreign_version_is_refused`, `recover_completes_an_interrupted_merge`,
`recover_finishes_a_half_applied_merge`,
`a_merge_after_a_crash_completes_the_interrupted_one_first_and_reports_it`,
`recover_completes_an_interrupted_remove`,
`recover_sweeps_leftover_staging_and_half_written_records`,
`a_refused_merge_leaves_no_journal_and_no_staging`,
`a_normal_merge_leaves_no_journal_and_holds_the_lock_file`.
`crates/arena/tests/lock.rs` (4): `try_lock_is_exclusive_until_dropped`,
`lock_waits_for_the_holder`, `merge_waits_for_the_lock`,
`remove_waits_for_the_lock_and_succeeds_after`.

### Remove dependency checks and the module-index sweep (`arena` 0.7.0)

**The record now carries the dependency facts.** `Record.deps` and `Record.provides` are
the manifest's `deps` and `provides` verbatim (both omitted when empty), written by the
merge path, so the state is self-contained: the remove check needs nothing but the records.

**The remove check — `arena::depends`.** `frag` refuses to remove a package when another
installed package has a dependency that the package being removed is the only one to
satisfy. Before the journal is written `remove_with` calls
`depends::dependents_among(&installed::list(root)?, &record)`; a non-empty result is
`Error::Dependents { cp, needed_by: Vec<Dependent> }` and nothing changes.

- `Dependent { cp, dep }` — the package that would be left with an unsatisfied dependency,
  and the dependency as it is written in its `deps`.
- `normalize_dep("dev-libs/foo>=1.2")` → `">=dev-libs/foo-1.2"`: both spellings
  (`cat/pkg>=1.2` and `>=cat/pkg-1.2`) are accepted; a dep already in atom form or with no
  operator is left as it is. Parsing/matching is `tcore::atom::Atom`.
- `satisfied_by(dep, rec)`: a virtual or SONAME (`virtual/kernel`, `libfoo.so.1`) matches
  an exact `provides` entry; otherwise the atom must match the record's `cp`, `version`
  (with `-rN` when `revision != 0`) and, when the dep names one, `:slot` / `:slot/subslot`.
- A dep is counted only when no **other** installed record (the record being removed
  aside) satisfies it: two providers of a virtual, removing one is fine; the last one is
  refused. A dep the installed package does not satisfy in the first place (wrong
  version) does not block a removal — the system was already not in the state the dep
  asks for.

**`--break-deps`** — `RemoveOptions.break_deps`, `arena frag --break-deps <cat/pkg>`: the
removal goes ahead anyway; `RemoveReport.deps_broken` lists the same `Dependent` entries
and the CLI prints `dependencies broken (--break-deps): N` with `cp needs dep` lines.
The error message ends `(pass --break-deps to remove anyway)`.

**The module-index sweep.** The four index files (`modules.dep`, `modules.alias`,
`modules.softdep`, `modules.symbols`) are written by arena and owned by no package.
`module_index::sweep(dir) -> Result<SweepReport { modules_left, removed }>`: if any module
file is still under `dir` it removes nothing; otherwise it deletes the four regular
index files and returns their names. `run_triggers` calls it whenever a rewrite reports
`modules == 0`, and records `Triggers.module_sweep: Vec<ModuleSweepRun { kver, dir,
files }>`; the CLI prints `module-index sweep /<dir>: no modules left, removed
modules.dep, modules.alias, modules.softdep, modules.symbols`. The remove path's
second directory pass (and recovery's) then removes the now-empty `<kver>` directory and
its empty parents. A directory or symlink under an index name is not touched.

**Tests (11 new).**
`crates/arena/src/depends.rs` units (5): `arch_style_deps_are_rewritten_to_operator_first_atoms`,
`a_dep_matches_by_cp_version_slot_or_provides`,
`a_revision_is_part_of_the_version_matched`,
`a_dependent_is_found_only_when_no_other_provider_satisfies_the_dep`,
`an_unsatisfied_or_unrelated_dep_does_not_block_a_removal`.
`crates/arena/tests/merge.rs` (6):
`remove_is_refused_when_an_installed_package_depends_on_it`,
`remove_break_deps_removes_anyway_and_reports_what_it_broke`,
`a_virtual_dependency_blocks_only_the_last_provider`,
`the_remove_check_honours_version_slot_and_soname_constraints`,
`cli_frag_refuses_a_dependency_and_accepts_break_deps`,
`module_index_sweep_removes_the_index_files_when_the_last_module_goes`.

### Alternatives and preset triggers, and the `sweep` verb (`arena` 0.8.0, `grin` 0.13.0)

**`alternatives` in the manifest (`grin` 0.13.0).** A bin nade may declare the generic
links it provides for `/etc/alternatives` selection:

```json
"alternatives": [
  {"name": "editor", "link": "usr/bin/editor", "path": "usr/bin/vim", "priority": 30,
   "slaves": [{"name": "editor.1", "link": "usr/share/man/man1/editor.1",
               "path": "usr/share/man/man1/vim.1"}]}
]
```

- `name` — `[A-Za-z0-9][A-Za-z0-9._+-]*`, ≤ 64 bytes: the `/etc/alternatives/<name>` entry.
- `link` — the generic path the command is called by. Never in the payload (arena makes
  it), a safe relative path, unique in the package, not under `etc/alternatives` or
  `var/lib/arena`, and not equal to `path`.
- `path` — the candidate the package ships; it MUST be a regular file in the payload
  (`pack` refuses otherwise).
- `priority` — the highest wins; a tie goes to the lower `path`, then the lower `cp`.
- `slaves` (optional) — more links that move with the chosen candidate, same rules and
  unique names across the package (a slave may not take the master's name).
- Groups sorted by name and unique; forbidden on a src nade (a pak carries no alternative
  links). Canonical key order: `alternatives` before `atom`.

**The alternatives trigger — `arena::alternatives`.** `apply(root)` recomputes every group
from the installed records (each record now keeps the manifest's `alternatives`) and makes
the tree match: `etc/alternatives/<name>` → the chosen candidate, `<link>` →
`../../etc/alternatives/<name>`, the same for each slave. All links are relative symlinks.
`/var/lib/arena/alternatives.json` remembers the links arena applied: links no longer
wanted are removed when they are symlinks; a non-symlink in the way is left alone with a
warning. Two packages declaring one name with different generic links: the lower `cp`
wins, warning. `Report { groups, chosen: Vec<Chosen{name, cp, link, path, priority,
slaves}>, changed, removed, warnings }`; rides in `Triggers.alternatives`. Not yet: an
explicit admin choice (`update-alternatives --config`); highest priority wins.

**The preset trigger — `arena::presets`**, per `systemd.preset(5)`.

- units are read from `usr/lib/systemd/system` (symlinks followed); every unit that is
  not a template; plus template instances named by an `enable foo@.service tty1 …` rule
  become candidates (`foo@tty1.service`).
- preset files: filenames ending `.preset`; directories in precedence order
  `etc/systemd/system-preset`, `run/systemd/system-preset`,
  `usr/local/lib/systemd/system-preset`, `usr/lib/systemd/system-preset`; the same
  filename in a higher directory wins; files read sorted by filename.
- lines `enable PATTERN`, `disable PATTERN`, `ignore PATTERN` (+ instances after an
  enable on a template); `#`/`;` comments. Matching is `fnmatch(pattern, unit,
  FNM_NOESCAPE)`; the first matching line wins; a unit no line matches is **enabled**
  (systemd's default). `disable` makes no links; `ignore` leaves existing enablement
  untouched (the links arena applied before stay).
- `[Install]` keys honoured: `WantedBy=` → `etc/systemd/system/<target>.wants/<unit>`,
  `RequiredBy=` → `etc/systemd/system/<target>.requires/<unit>`, `Alias=` →
  `etc/systemd/system/<alias>`; all relative targets. Not followed: `Also=`,
  `DefaultInstance=`.
- `/var/lib/arena/presets.json` remembers the links applied; links no longer wanted are
  removed when symlinks, a non-symlink in the way is left alone (warning). Two units
  wanting the same link for different targets: first wins, warning.
- `Report { units, enabled, disabled, ignored, links, changed, removed, warnings }`;
  rides in `Triggers.presets`.

**The `sweep` verb — `arena::sweep::sweep(root, booted)`.** Takes the state lock, then
puts the root back in line with its installed records from scratch: finish an
interrupted operation (`journal::recover`), sweep leftover staging trees
(`journal::sweep`), find every `<root>/…/lib/modules/<kver>` under `usr/lib/modules` and
`lib/modules`, and run all triggers over the whole root — module index rewritten (or
swept when empty, then the empty `<kver>` directory removed), kernel link refreshed,
alternatives, presets. `SweepReport { recovered, leftovers, module_dirs, removed_dirs,
triggers }`. Installs and removes nothing; idempotent. CLI:
`arena [--root DIR] [--osrelease KVER] sweep`.

**Tests (14 new).** `arena` lib units (6): `alternatives::rel_target_walks_out_of_the_linking_directory`,
`alternatives::better_prefers_priority_then_lower_path_then_lower_cp`,
`presets::parse_rules_reads_actions_wildcards_and_instances`,
`presets::decide_first_match_wins_and_default_is_enable`,
`presets::glob_and_instantiate`, `presets::parse_install_reads_the_section`.
`grin` (2): unit `alternatives_rules` (validation) and
`alternatives_round_trip_and_payload_rules` (round trip; signed-byte tamper →
`HashMismatch("manifest")`; path/link payload rules). `crates/arena/tests/triggers.rs` (6):
`alternatives_choose_by_priority_retarget_and_withdraw`,
`alternatives_warn_when_two_packages_disagree_on_the_link`,
`presets_enable_disable_by_policy_and_remove_links`,
`presets_default_enable_and_etc_overrides_the_vendor_file`,
`presets_enable_a_template_instance_and_ignore_leaves_links_alone`,
`sweep_restores_drifted_links_sweeps_leftovers_and_empty_module_dirs`.

### The channel verbs — `sync`, `plan`, `show`, `why` (`arena` 0.9.0)

New modules: `arena::config` (client configuration), `arena::channel` (the signed channel
chain), `arena::resolve` (the resolver and the classifiers). `Error::Channel` and
`Error::Resolve` are their errors.

**Config — `<root>/etc/arena/arena.conf`.** The same `VAR="value"` grammar as make.conf
(`tcore::makeconf`): `CHANNEL="<target>/<ver>"`, `SITE="https://…"` (or a directory, or
`file://…`), optional `FINGERPRINT="<64 hex>"` pin = `channel::fingerprint_digest(fp)` =
BLAKE3 of the fingerprint's JSON. A missing file is an empty config; no other keys.

**Channel chain — `arena::channel`.** Trusted builder keys: `<root>/etc/arena/trusted/*.pub`,
each one Ed25519 public key as 64 hex digits (an `ed25519:` prefix accepted), read sorted.
The synced mirror is `<root>/var/lib/arena/synced/`. The site holds `channels.json`,
`channels.json.sig` (64 raw bytes or 128 hex), the channel index and its zstd shards. Each
level is verified before it is trusted: a trusted key's `signer_name` must equal
`channels.json.signed` and the signature must verify → the index's BLAKE3 must equal
`channels.json.channels[CHANNEL].blake3` → each shard's BLAKE3 must equal the index's
`shards[cat].blake3` → the decompressed shard JSON is parsed and its entries validated
(`schema` 1, channel/cat agree, count agrees, every nade in its category, hex ids).
`sync(root, site, channel)`: fetches `channels.json` + `.sig`, the index, and only those
shards whose local copy does not already hash to the index's BLAKE3; writes the mirror
atomically (temp + rename) and `sync.json` (diagnostics only). Nothing installed, nothing
else touched. `load(root, channel)`: re-verifies the whole chain from what is synced and
returns `Loaded { channel, signed, channels, index, shards }` — the only thing `plan`,
`show` and `why` read. An un-synced channel is an `Error::Channel` naming `arena sync`.
`FINGERPRINT` from arena.conf is checked by `sync` and `plan` (`check_pin`): a different
digest refuses instead of silently changing the platform contract.

**Resolver — `arena::resolve`.** Resolves from the synced shards' runtime entries only
(`role: runtime`; dev and tool nades are never installed by `plan`): one entry per
`(cp, version, revision, slot)`, else all entries listed. Each requirement takes the
highest matching version; an installed slot is preferred when a matching candidate is
listed; a requirement is satisfied by cp atom (`cat/pkg>=1.2` and `>=cat/pkg-1.2` both
parse), `:slot`/`:slot/subslot`, or by any string in the entry's `provides` (virtuals,
SONAMEs). Greedy, no backtracking — a frozen channel does not need more; an unmet
dependency, a `conflicts`/`breaks` hit or two versions in one slot come back as
`Error::Resolve` naming who needs what. `resolve(loaded, records, roots)` returns
`Resolution { chosen: BTreeMap<(cp, slot), Chosen { entry, reason }>, order }` with
dependencies before dependents (cycles cut off at key order); `reason` is `Reason::Roster`
or `Reason::Dep { by, dep }`. `plan_loaded(loaded, records, roots, pinned)` compares the
chosen entries with the installed records: no record → `Install`; same `nade_id` →
unchanged; same atom, other nade → `Reinstall`; else `Replace` with `from`, the old atom.
`Plan { channel, signed, fingerprint, fingerprint_digest, pinned, actions, unchanged,
extra }`; `extra` = installed records not in the channel's closure (left alone).
`plan(root, roots)` reads arena.conf, loads the channel, checks the pin, passes the
channel's roster (or the atoms given) and returns the plan. `classify(rec, loaded)` gives
the verdict: `SignedRelease` (`origin` release · `nade_id` listed in a shard · `loadout`
equals `design.blake3`), `LocalDesignUnchanged`, `LocalLoadoutModified`, or
`NotRelease(why)`; `dependents(records, target)` lists installed packages whose `deps` a
record satisfies; `roster_has(index, cp)` tells whether a cp is named by the roster.

CLI: `arena [--root DIR] sync [--channel CH] [--site SITE]` (defaults from arena.conf;
prints channel, `signed`, fingerprint digest, shard counts, nades listed),
`arena [--root DIR] plan [ATOM...]` (prints fingerprint, `install`/`replace`/`reinstall`
lines with `(was …)` and `[reason]`, `N to change, M unchanged`, and the `extra` line),
`arena [--root DIR] show <cat/pkg|FILE.nade>` (installed record + verdict + the channel's
entries for the package with every role/version/slot; on a `.nade` file it reads only the
preface + manifest via `grin::open` — no payload read), and `arena [--root DIR] why
<cat/pkg>` (roster membership, the reason the channel chose it, who in the resolved
closure and among installed packages needs it, and the installed verdict).

**Tests.** `crates/arena/tests/resolve_channel.rs` (2 integration tests over a signed
fixture site — channels.json, index, zstd shard, real nades):
`sync_plan_show_why_round_trip_and_the_chain_is_checked` (sync via library + CLI, second
sync 0 fetched / 1 unchanged, plan installs app by roster and lib by dependency and never
the dev nade, after build plan says `nothing to do`, show shows the verdict and both
roles, `show FILE.nade`, `why` names roster/dependency, a tampered shard is refused by a
fresh root's sync while the verified mirror still plans, a channel signed by another key
is refused) and `plan_reports_a_replace_and_the_fingerprint_pin_is_enforced` (a new
channel shard makes plan say `replace … (was =app-misc/lib-1.0)`, a wrong FINGERPRINT pin
refuses sync and plan, the right pin is accepted and shown as pinned). Workspace total
148 tests.

**Not here yet.** `loadout`, `spawn` and `drop`; `arena build` takes a nade file — it does
not download nades from a channel (`sync` fetches the index and shards, not the nade files
themselves); the local overlay and local rebuilds; channel fingerprint mismatch → local
rebuild; `sync` over https shells out to `curl`.


**Tests.** 35 integration tests in `crates/arena/tests/merge.rs`: place + record, conflict
leaves the root untouched, upgrade drops obsolete paths, file↔directory flip, pak
refused, signature required with a key and unsigned refused with a key, remove keeps
shared directories, payload may not write the state dir, in-root symlink resolution,
module-index rewritten on merge and on removal, kernel link follows a merged headers
nade and is dropped on removal, bad cp refused, CLI `build`/`frag` round trip, the
`--override` set, the shared-directory-owner fix, the conffile set listed under
"Conffiles", and the remove-check / sweep set under "Remove dependency checks and the
module-index sweep" — plus the 12 journal and lock tests listed under "Crash safety and
the lock", plus the alternatives/presets/sweep set under "Alternatives and preset
triggers, and the `sweep` verb". Workspace total 148 tests (tcore 25, grin 13 + 20,
arena 17 lib + 10 + 4 + 8 + 35 + 8 + 6 + 2).

The crate is **`grin`** (renamed from `nade` at v0.11.0 on 2026-12-21 so the reader/writer
no longer shares the format's word); it still reads and writes `.nade` files. `grin` 0.12.0
adds the `conffiles` manifest field and 0.13.0 the `alternatives` field; it also carries
the `write_file` fix from 0.10.1 (it
opened the file write-only, but `pack` reads the bytes back to compute `nade_id` — it now
opens read-write).
