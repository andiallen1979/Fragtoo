// SPDX-License-Identifier: GPL-2.0-or-later
//! arena — the fragtoo package manager.
//!
//! Current verbs:
//!   arena [--root DIR] [--osrelease KVER] kernel
//!   arena [--root DIR] [--osrelease KVER] kernel use <kver|--booted>
//!   arena [--root DIR] [--osrelease KVER] kernel refresh
//!   arena [--root DIR] [--osrelease KVER] build [--override] <FILE.nade|ATOM>
//!   arena [--root DIR] pak verify <FILE.pak>
//!   arena [--root DIR] frag [--purge] [--break-deps] <cat/pkg>
//!   arena [--root DIR] recover | sweep | sync | plan | show | why
//!
//! An existing FILE.nade keeps the local merge path. An atom resolves and
//! installs its verified dependency closure from the configured signed channel.
//! See PLAN.md for the client and builder contracts.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;

use arena::build;
use arena::kernel_link::{
    self, LinkState, Report, Source, Status, Wanted, HEADERS_PREFIX, LINK, SRC_DIR,
};
use arena::channel;
use arena::config;
use arena::installed;
use arena::journal::{self, RecoveryReport};
use arena::merge::{self, MergeReport, RemoveOptions, RemoveReport, Triggers};
use arena::resolve::{self, ActionKind, Plan};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("arena: {e}");
            std::process::exit(1);
        }
    }
}

fn print_help() {
    println!(
        "\
arena {}

usage:
  arena [--root DIR] [--osrelease KVER] kernel
  arena [--root DIR] [--osrelease KVER] kernel use <kver>
  arena [--root DIR] [--osrelease KVER] kernel use --booted
  arena [--root DIR] [--osrelease KVER] kernel refresh
  arena [--root DIR] [--osrelease KVER] build [--override] <FILE.nade|ATOM>
  arena [--root DIR] pak verify <FILE.pak>
  arena [--root DIR] [--osrelease KVER] frag [--purge] [--break-deps] <cat/pkg>
  arena [--root DIR] [--osrelease KVER] recover
  arena [--root DIR] [--osrelease KVER] sweep
  arena [--root DIR] sync [--channel CH] [--site SITE]
  arena [--root DIR] plan [ATOM...]
  arena [--root DIR] show <cat/pkg|FILE.nade>
  arena [--root DIR] why <cat/pkg>
  arena loadout [--root DIR] list|new|show|render|<target> <curation verb>

loadout curation (builder-side target configuration):
  arena loadout [--root DIR] list
  arena loadout [--root DIR] new <target> [--ver V]
  arena loadout [--root DIR] show [target]
  arena loadout [--root DIR] <target> use|kw|mask|unmask|license|env|var|drop|why
  arena loadout [--root DIR] render <target>  emit canonical JSON; BLAKE3 goes to stderr
  tcfg remains a compatibility shim over the same implementation.

kernel verbs:
  (none)        list installed kernels (headers tree / module tree) and show
                where /{LINK} points
  use <kver>    override: point /{LINK} at /{SRC_DIR}/{HEADERS_PREFIX}<kver>
                (that kernel's headers must be installed)
  use --booted  clear the override; the link follows the booted kernel again
  refresh       put /{LINK} in its wanted state: override if recorded, else
                the booted kernel (the boot unit runs this)

source pak verification:
  pak verify <FILE.pak>
                   verify a source pak against /etc/arena/trusted/*.pub, check
                   its payload descriptor and Manifest inputs, and discard the
                   temporary extraction. No recipe is executed or installed.

package verbs:
  build <FILE.nade>  merge one local binary nade into the root: verify and extract it,
                     place its files, write its installed-state record, then run
                     the triggers (module-index, kernel link refresh). An existing
                     file the package did not put there is refused; the message
                     says so and nothing is changed.
  build <ATOM>       resolve the atom against the synced signed channel, download
                     and verify its nade(s), then install the dependency closure
                     in dependency order. Already-installed matching nades are skipped.
  build --override <ATOM>
                     the same channel build, replacing conflicting paths as requested.
  build --override <FILE.nade>
                     the same local-file command when the refusal is about local files you
                     want gone: existing files and empty directories in the way
                     are replaced by the nade's (a file owned by another package
                     is taken out of that package's record); what was overwritten
                     is listed in the report and kept in the record
  frag [--purge] [--break-deps] <cat/pkg>
                     remove an installed package: its files, the directories of
                     its that are now empty, its record, then the triggers. A
                     conffile the nade declares is left on disk (it is yours);
                     --purge removes the conffiles too. When another installed
                     package depends on this one the removal is refused (nothing
                     changes); --break-deps removes it anyway and reports what
                     is left with an unsatisfied dependency

sweep              re-derive the root from its installed records: finish an
                   interrupted operation, sweep leftovers, rewrite every module
                   index, refresh the kernel link, /etc/alternatives and systemd
                   preset enablement. Nothing is installed or removed.

channel verbs (read /etc/arena/arena.conf: CHANNEL=<target>/<ver>, SITE=…,
FINGERPRINT=<64 hex> optional pin):
  sync [--channel CH] [--site SITE]
                   fetch channels.json + .sig, the channel index and the shards
                   whose local bytes no longer match into /var/lib/arena/synced,
                   verifying the whole chain: pinned builder key (public keys in
                   /etc/arena/trusted/*.pub) -> channels.json -> index blake3 ->
                   shard blake3 -> shard contents. Nothing is installed.
  plan [ATOM...]   resolve the channel's roster (or the atoms given) against the
                   installed state and print what would change: install, replace
                   (was …), reinstall, and the reasons (roster, or who needs it).
                   Read-only: nothing is downloaded or written.
  show <pkg>       an installed package: its record, its verdict against the
                   channel (signed release | local rebuild, design unchanged |
                   local rebuild, loadout modified | not a release), and the
                   channel's entries for it (all roles/versions/slots).
  show <FILE.nade> the preface + manifest of one .nade file (no payload read).
  why <pkg>        why a package is there: the channel roster, what needs it (in
                   the resolved channel closure and among installed packages),
                   and the verdict of the installed copy.

crash safety:
  Before a merge or remove changes anything it writes its whole plan to
  /var/lib/arena/journal.json (durable). If arena is killed half-way, the next
  `arena` run (or `arena recover`) finishes the plan; leftover staging trees
  are swept. Every operation that changes the root holds a lock on
  /var/lib/arena/lock, so two arena processes never interleave.

module-index sweep:
  The module index files (modules.dep, modules.alias, modules.softdep,
  modules.symbols) are written by arena and owned by no package. When a removal
  leaves no module under a /lib/modules/<kver> directory they are swept away,
  and the empty directory goes with them.

alternatives and presets triggers:
  A nade can declare `alternatives` (a generic link, e.g. /usr/bin/editor, served
  through /etc/alternatives/<name>): the installed candidate with the highest
  priority wins, ties going to the lower path then the lower package name; slave
  links move with their master. And systemd units shipped under
  /usr/lib/systemd/system follow the preset files (systemd.preset(5)): /etc,
  /run, /usr/local/lib then /usr/lib, files read sorted by name, the first
  matching line wins, no match means enabled. `ignore` leaves enablement alone.
  Both triggers run after every merge, remove and sweep.

conffiles:
  A nade declares its configuration files in the manifest (`conffiles`).
  On upgrade an unedited conffile is replaced; an edited one is kept and the
  package's new version is written beside it as <path>.nade-new; one you
  deleted stays deleted; one found unowned on disk (left by a removal) is
  adopted. --override replaces conffiles like any other file.",
        env!("CARGO_PKG_VERSION")
    );
}

fn run(args: &[String]) -> Result<i32, String> {
    let mut root: Option<PathBuf> = None;
    let mut osrelease: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--root" {
            let v = args.get(i + 1).ok_or("--root needs a directory")?;
            root = Some(PathBuf::from(v));
            i += 2;
        } else if let Some(v) = a.strip_prefix("--root=") {
            root = Some(PathBuf::from(v));
            i += 1;
        } else if a == "--osrelease" {
            let v = args.get(i + 1).ok_or("--osrelease needs a kernel release")?;
            osrelease = Some(v.clone());
            i += 2;
        } else if let Some(v) = a.strip_prefix("--osrelease=") {
            osrelease = Some(v.to_string());
            i += 1;
        } else {
            break;
        }
    }
    let explicit_root = root.clone();
    let root = root.unwrap_or_else(|| PathBuf::from("/"));
    let rest = &args[i..];
    let Some(cmd) = rest.first() else {
        print_help();
        return Ok(0);
    };
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            Ok(0)
        }
        "--version" | "version" => {
            println!("arena {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "kernel" => cmd_kernel(&root, osrelease.as_deref(), &rest[1..]),
        "loadout" => arena::loadout::run_cli(&rest[1..], explicit_root, "arena loadout", env!("CARGO_PKG_VERSION")),
        "build" => cmd_build(&root, osrelease.as_deref(), &rest[1..]),
        "pak" => cmd_pak(&root, &rest[1..]),
        "frag" => cmd_frag(&root, osrelease.as_deref(), &rest[1..]),
        "sweep" => {
            if rest.len() > 1 {
                return Err("`sweep` takes no arguments".into());
            }
            let r = arena::sweep::sweep(&root, osrelease.as_deref()).map_err(|e| e.to_string())?;
            if let Some(rc) = &r.recovered {
                print_recovered(rc);
            }
            println!(
                "swept: {} leftover(s), {} module director{} checked",
                r.leftovers,
                r.module_dirs.len(),
                if r.module_dirs.len() == 1 { "y" } else { "ies" }
            );
            for d in &r.removed_dirs {
                println!("  removed empty /{d}");
            }
            print_triggers(&r.triggers);
            Ok(0)
        }
        "recover" => {
            if rest.len() > 1 {
                return Err("`recover` takes no arguments".into());
            }
            let _guard = arena::lock::lock(&root).map_err(|e| e.to_string())?;
            match journal::recover(&root, osrelease.as_deref()).map_err(|e| e.to_string())? {
                Some(rc) => {
                    print_recovered(&rc);
                    Ok(0)
                }
                None => {
                    println!("nothing to recover");
                    Ok(0)
                }
            }
        }
        "sync" => cmd_sync(&root, &rest[1..]),
        "plan" => cmd_plan(&root, &rest[1..]),
        "show" => cmd_show(&root, &rest[1..]),
        "why" => cmd_why(&root, &rest[1..]),
        other => Err(format!("unknown command {other:?} (try `arena help`)")),
    }
}

fn booted_kver(osrelease: Option<&str>) -> Result<String, String> {
    match osrelease {
        Some(k) => Ok(k.to_string()),
        None => kernel_link::read_osrelease().map_err(|e| e.to_string()),
    }
}

fn cmd_kernel(root: &Path, osrelease: Option<&str>, args: &[String]) -> Result<i32, String> {
    let booted = booted_kver(osrelease)?;
    match args.first().map(String::as_str) {
        None => {
            let st = kernel_link::status(root, &booted).map_err(|e| e.to_string())?;
            print_status(&st);
            Ok(0)
        }
        Some("use") => match args.get(1).map(String::as_str) {
            Some("--booted") => {
                if args.len() > 2 {
                    return Err("`kernel use --booted` takes no other argument".into());
                }
                let _guard = arena::lock::lock(root).map_err(|e| e.to_string())?;
                kernel_link::clear_override(root).map_err(|e| e.to_string())?;
                let r = kernel_link::refresh(root, &booted).map_err(|e| e.to_string())?;
                println!("override cleared; following the booted kernel {booted}");
                print_report(&r);
                Ok(0)
            }
            Some(kver) => {
                if args.len() > 2 {
                    return Err("`kernel use` takes one <kver> (or --booted)".into());
                }
                let _guard = arena::lock::lock(root).map_err(|e| e.to_string())?;
                kernel_link::set_override(root, kver).map_err(|e| e.to_string())?;
                let r = kernel_link::refresh(root, &booted).map_err(|e| e.to_string())?;
                println!("override: {kver}");
                print_report(&r);
                Ok(0)
            }
            None => Err("`kernel use` needs <kver> or --booted".into()),
        },
        Some("refresh") => {
            let _guard = arena::lock::lock(root).map_err(|e| e.to_string())?;
            let r = kernel_link::refresh(root, &booted).map_err(|e| e.to_string())?;
            print_report(&r);
            Ok(0)
        }
        Some(other) => Err(format!(
            "unknown kernel verb {other:?} (kernel | kernel use <kver> | kernel use --booted | kernel refresh)"
        )),
    }
}

fn print_status(st: &Status) {
    if st.kernels.is_empty() {
        println!("installed kernels: none");
    } else {
        println!("installed kernels:");
        let width = st
            .kernels
            .iter()
            .map(|k| k.kver.len())
            .max()
            .unwrap_or(0);
        for k in &st.kernels {
            let mut flags: Vec<&str> = Vec::new();
            if k.booted {
                flags.push("booted");
            }
            if k.headers {
                flags.push("headers");
            }
            if k.modules {
                flags.push("modules");
            }
            if k.linked {
                flags.push("linked");
            }
            println!("  {:width$}  {}", k.kver, flags.join(" "));
        }
    }
    if let Some(k) = &st.override_kver {
        println!("override: {k}");
    }
    println!("{}", link_line(&st.wanted, &st.link));
}

fn print_report(r: &Report) {
    let line = link_line(&r.wanted, &r.after);
    if r.changed {
        println!("{line}");
    } else {
        println!("unchanged: {line}");
    }
}

/// One sentence describing the link: where it points and why, or why it does not.
fn link_line(w: &Wanted, l: &LinkState) -> String {
    if *l == LinkState::NotASymlink {
        return format!("/{LINK} exists and is not a symlink (not arena's link; left alone)");
    }
    match l {
        LinkState::Linked(lk) => match (w.link_kver(), w.source()) {
            (Some(k), Some(src)) if k == lk => {
                let why = match src {
                    Source::Booted => "booted kernel".to_string(),
                    Source::Override => format!(
                        "override; `arena kernel use --booted` follows the booted kernel again"
                    ),
                };
                format!("/{LINK} -> {HEADERS_PREFIX}{lk} ({why})")
            }
            _ => format!(
                "/{LINK} -> {HEADERS_PREFIX}{lk} (stale; {}; `arena kernel refresh` updates it)",
                wish_text(w)
            ),
        },
        LinkState::Other(t) => format!(
            "/{LINK} -> {t} (not a headers tree link; `arena kernel refresh` replaces it)"
        ),
        LinkState::Absent => match w {
            Wanted::NoBootedHeaders(k) => format!(
                "not linked: headers for the booted kernel {k} are not installed (/{SRC_DIR}/{HEADERS_PREFIX}{k})"
            ),
            Wanted::StaleOverride(k) => format!(
                "not linked: override {k} has no installed headers (`arena kernel use --booted` clears the override)"
            ),
            _ => format!("/{LINK} is absent (`arena kernel refresh` creates it)"),
        },
        LinkState::NotASymlink => unreachable!(),
    }
}

fn wish_text(w: &Wanted) -> String {
    match w {
        Wanted::Booted(k) => format!("the booted kernel {k} has its headers"),
        Wanted::Override(k) => format!("the override names {k}"),
        Wanted::NoBootedHeaders(k) => format!("the booted kernel {k} has no headers"),
        Wanted::StaleOverride(k) => format!("the override {k} has no headers"),
    }
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn private_temp_dir() -> Result<TempDir, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..128 {
        let path = std::env::temp_dir().join(format!(
            "arena-pak-verify-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.create(&path) {
            Ok(()) => return Ok(TempDir(path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("create private pak verification directory: {error}")),
        }
    }
    Err("could not allocate a private pak verification directory".into())
}

fn cmd_pak(root: &Path, args: &[String]) -> Result<i32, String> {
    if args.len() != 2 || args[0] != "verify" {
        return Err("usage: arena pak verify <FILE.pak>".into());
    }
    let path = Path::new(&args[1]);
    let trusted = channel::load_trusted(root).map_err(|e| e.to_string())?;
    if trusted.is_empty() {
        return Err(
            "no trusted builder key: put the builder's public key (64 hex digits) in /etc/arena/trusted/<name>.pub"
                .into(),
        );
    }

    let mut file = fs::File::open(path)
        .map_err(|e| format!("open source pak {}: {e}", path.display()))?;
    let temp = private_temp_dir()?;
    let destination = temp.0.join("payload");
    let verified = arena::pak::extract_and_validate_any(&mut file, &destination, &trusted)
        .map_err(|e| e.to_string())?;

    let nade_id = verified
        .summary
        .nade_id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    println!("source pak verified");
    println!("  package: {}", verified.manifest.atom);
    println!("  recipe: {}", verified.descriptor.recipe);
    println!("  EAPI: {}", verified.descriptor.eapi);
    println!("  eclasses: {}", verified.descriptor.eclasses.len());
    let groups = verified.descriptor.build_groups.join(", ");
    let groups = if groups.is_empty() {
        "(none)".to_string()
    } else {
        groups
    };
    println!("  build groups: {groups}");
    println!("  distfiles: {}", verified.descriptor.distfiles.len());
    println!("  nade_id: {nade_id}");
    println!("  signature: trusted Ed25519 key verified");
    println!("  recipe execution: not run");
    println!("  install root: unchanged");
    Ok(0)
}

fn cmd_build(root: &Path, osrelease: Option<&str>, args: &[String]) -> Result<i32, String> {
    let mut override_existing = false;
    let mut operands: Vec<&String> = Vec::new();
    for a in args {
        if a == "--override" {
            override_existing = true;
        } else if a.starts_with('-') {
            return Err(format!("unknown option {a:?} for `build` (try `arena help`)"));
        } else {
            operands.push(a);
        }
    }
    let Some(operand) = operands.first() else {
        return Err("`build` needs a .nade file or package atom: arena build [--override] <FILE.nade|ATOM>".into());
    };
    if operands.len() > 1 {
        return Err("`build` takes one .nade file or atom".into());
    }

    // Preserve the original local-file path exactly. An existing path wins
    // over atom parsing; a missing *.nade keeps its historical file error.
    let path = Path::new(operand);
    if path.exists() || operand.ends_with(".nade") {
        let opts = merge::MergeOptions { override_existing };
        let r = merge::merge_with(root, path, None, osrelease, &opts)
            .map_err(|e| e.to_string())?;
        print_merge_report(&r);
        return Ok(0);
    }

    let report = build::build_from_channel(
        root,
        operand,
        osrelease,
        &build::BuildOptions { override_existing },
    )
    .map_err(|e| e.to_string())?;
    if let Some(recovered) = &report.recovered {
        print_recovered(recovered);
    }
    println!("built atom {operand} from {} (signed {})", report.channel, report.signed);
    for package in &report.packages {
        if package.already_installed {
            println!("  already installed {} (nade {})", package.atom, package.nade_id);
        } else {
            println!(
                "  {} nade {}",
                if package.cache_hit { "cached" } else { "downloaded" },
                package.nade_id
            );
            if let Some(merged) = &package.merge {
                print_merge_report(merged);
            }
        }
    }
    Ok(0)
}

fn cmd_frag(root: &Path, osrelease: Option<&str>, args: &[String]) -> Result<i32, String> {
    let mut purge = false;
    let mut break_deps = false;
    let mut cps: Vec<&String> = Vec::new();
    for a in args {
        if a == "--purge" {
            purge = true;
        } else if a == "--break-deps" {
            break_deps = true;
        } else if a.starts_with('-') {
            return Err(format!("unknown option {a:?} for `frag` (try `arena help`)"));
        } else {
            cps.push(a);
        }
    }
    match cps.as_slice() {
        [cp] => {
            let r = merge::remove_with(
                root,
                cp,
                osrelease,
                &RemoveOptions { purge, break_deps },
            )
            .map_err(|e| e.to_string())?;
            print_remove_report(&r);
            Ok(0)
        }
        [] => Err("`frag` needs a package: arena frag [--purge] [--break-deps] <cat/pkg>".into()),
        _ => Err("`frag` takes one package".into()),
    }
}

fn print_recovered(rc: &RecoveryReport) {
    println!(
        "recovered an interrupted {} of {} ({}): {} removed, {} placed, journal cleared",
        rc.op, rc.cp, rc.atom, rc.removed, rc.placed
    );
    print_triggers(&rc.triggers);
}

fn print_merge_report(r: &MergeReport) {
    if let Some(rc) = &r.recovered {
        print_recovered(rc);
    }
    match &r.replaced {
        Some(prev) if prev != &r.atom => println!("merged {} {atom} (was {prev})", r.cp, atom = r.atom),
        Some(_) => println!("reinstalled {} {atom}", r.cp, atom = r.atom),
        None => println!("merged {} {atom}", r.cp, atom = r.atom),
    }
    println!("  nade {}", r.nade_id);
    println!("  {} paths placed, {} paths removed", r.paths, r.removed);
    if !r.overwritten.is_empty() {
        println!(
            "  overwritten (--override): {} path(s)",
            r.overwritten.len()
        );
        for d in &r.overwritten {
            match &d.from {
                Some(cp) => println!("    /{}  (taken from {cp})", d.path),
                None => println!("    /{}  (was unowned on disk)", d.path),
            }
        }
    }
    if !r.conffiles_kept.is_empty() {
        println!(
            "  conffiles kept as on disk: {}",
            r.conffiles_kept.len()
        );
        for p in &r.conffiles_kept {
            let side = format!("{p}.nade-new");
            if r.conffiles_beside.contains(&side) {
                println!("    /{p}  (package version at /{side})");
            } else {
                println!("    /{p}");
            }
        }
    }
    print_triggers(&r.triggers);
}

fn print_remove_report(r: &RemoveReport) {
    if let Some(rc) = &r.recovered {
        print_recovered(rc);
    }
    println!("removed {} {atom}", r.cp, atom = r.atom);
    println!(
        "  {} paths removed, {} directories kept (not empty)",
        r.removed, r.kept_dirs
    );
    if !r.conffiles_kept.is_empty() {
        println!(
            "  conffiles kept: {} (--purge removes them too)",
            r.conffiles_kept.len()
        );
        for p in &r.conffiles_kept {
            println!("    /{p}");
        }
    }
    if !r.deps_broken.is_empty() {
        println!(
            "  dependencies broken (--break-deps): {}",
            r.deps_broken.len()
        );
        for d in &r.deps_broken {
            println!("    {} needs {}", d.cp, d.dep);
        }
    }
    print_triggers(&r.triggers);
}

fn print_triggers(t: &Triggers) {
    for m in &t.module_index {
        let unresolved = if m.unresolved > 0 {
            format!(", {} unresolved", m.unresolved)
        } else {
            String::new()
        };
        println!(
            "  module-index /{}: {} modules{unresolved}",
            m.dir, m.modules
        );
    }
    for sw in &t.module_sweep {
        println!(
            "  module-index sweep /{}: no modules left, removed {}",
            sw.dir,
            sw.files.join(", ")
        );
    }
    if let Some(r) = &t.kernel_link {
        print_report(r);
    }
    if let Some(a) = &t.alternatives {
        println!(
            "  alternatives: {} group(s), {} link(s) changed, {} removed",
            a.groups,
            a.changed.len(),
            a.removed.len()
        );
        for c in &a.chosen {
            let slaves = if c.slaves.is_empty() {
                String::new()
            } else {
                format!(", {} slave(s)", c.slaves.len())
            };
            println!(
                "    {} -> /{} ({}, priority {}{})",
                c.name, c.path, c.cp, c.priority, slaves
            );
        }
        for w in &a.warnings {
            println!("  warning: {w}");
        }
    }
    if let Some(p) = &t.presets {
        println!(
            "  presets: {} unit(s) ({} enabled, {} disabled, {} ignored), {} link(s) changed, {} removed",
            p.units,
            p.enabled.len(),
            p.disabled.len(),
            p.ignored.len(),
            p.changed.len(),
            p.removed.len()
        );
        for w in &p.warnings {
            println!("  warning: {w}");
        }
    }
    for w in &t.warnings {
        println!("  warning: {w}");
    }
}

// ---------------------------------------------------------------------------
// channel verbs: sync, plan, show, why

fn cmd_sync(root: &Path, args: &[String]) -> Result<i32, String> {
    let cfg = config::read(root);
    let mut channel = cfg.channel.clone();
    let mut site = cfg.site.clone();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--channel" {
            channel = Some(
                args.get(i + 1)
                    .ok_or("--channel needs a value (<target>/<ver>)")?
                    .clone(),
            );
            i += 2;
        } else if let Some(v) = a.strip_prefix("--channel=") {
            channel = Some(v.to_string());
            i += 1;
        } else if a == "--site" {
            site = Some(args.get(i + 1).ok_or("--site needs a URL or directory")?.clone());
            i += 2;
        } else if let Some(v) = a.strip_prefix("--site=") {
            site = Some(v.to_string());
            i += 1;
        } else {
            return Err(format!("sync: unknown argument {a:?} (try `arena help`)"));
        }
    }
    let channel = channel.ok_or("sync: no CHANNEL is set in /etc/arena/arena.conf (or pass --channel)")?;
    let site = site.ok_or("sync: no SITE is set in /etc/arena/arena.conf (or pass --site)")?;
    let r = channel::sync(root, &site, &channel).map_err(|e| e.to_string())?;
    println!("synced {} from {}", r.channel, r.site);
    println!("  signed {}", r.signed);
    if !r.updated.is_empty() {
        println!("  updated {}", r.updated);
    }
    println!("  fingerprint {}", channel::fingerprint_digest(&r.fingerprint));
    println!(
        "  shards: {} total, {} fetched, {} unchanged",
        r.shards_total,
        r.shards_fetched.len(),
        r.shards_unchanged.len()
    );
    if !r.shards_fetched.is_empty() {
        println!("    fetched: {}", r.shards_fetched.join(", "));
    }
    println!("  {} nade(s) listed", r.nades);
    Ok(0)
}

fn cmd_plan(root: &Path, args: &[String]) -> Result<i32, String> {
    let roots: Vec<String> = args
        .iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();
    let roots_opt = if roots.is_empty() { None } else { Some(roots.as_slice()) };
    let p = resolve::plan(root, roots_opt).map_err(|e| e.to_string())?;
    print_plan(&p);
    Ok(0)
}

fn print_plan(p: &Plan) {
    println!("plan for {} (signed {})", p.channel, p.signed);
    let pin = if p.pinned { " (pinned by arena.conf)" } else { "" };
    println!("  fingerprint {}{pin}", p.fingerprint_digest);
    if p.actions.is_empty() {
        println!(
            "  nothing to do: {} package(s) unchanged",
            p.unchanged.len()
        );
    } else {
        for a in &p.actions {
            let mut line = format!("  {:<9} {}  (slot {})", a.kind.as_str(), a.atom, a.slot);
            if let Some(from) = &a.from {
                line.push_str(&format!("  (was {from})"));
            }
            line.push_str(&format!("  [{}]", a.reason.text()));
            println!("{line}");
            println!("            nade {} ({} B)", a.nade_id, a.size);
        }
        println!(
            "  {} to change, {} unchanged",
            p.actions.len(),
            p.unchanged.len()
        );
    }
    if !p.extra.is_empty() {
        println!(
            "  {} installed not in this channel's closure (left alone): {}",
            p.extra.len(),
            p.extra.join(", ")
        );
    }
    let _ = ActionKind::Install;
}

fn cmd_show(root: &Path, args: &[String]) -> Result<i32, String> {
    let Some(what) = args.first() else {
        return Err("`show` needs a package or a .nade file: arena show <cat/pkg|FILE.nade>".into());
    };
    if args.len() > 1 {
        return Err("`show` takes one argument".into());
    }
    if what.ends_with(".nade") {
        return show_nade_file(Path::new(what));
    }
    show_package(root, what)
}

fn show_nade_file(path: &Path) -> Result<i32, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let opened = grin::open(&mut f).map_err(|e| format!("{}: {e}", path.display()))?;
    let p = &opened.preface;
    let m = &opened.manifest;
    println!("{}", path.display());
    println!("  atom {}  (slot {})", m.atom, m.slot);
    println!(
        "  kind {}  role {}  origin {}  map {}  channel {}",
        m.kind.as_str(),
        m.role.map(|r| r.as_str()).unwrap_or("-"),
        m.origin.as_str(),
        m.map,
        m.channel
    );
    if !m.subslot.is_empty() {
        println!("  subslot {}", m.subslot);
    }
    println!(
        "  fingerprint arch={} march={} abi={} cflags={:?}",
        m.fingerprint.arch, m.fingerprint.march, m.fingerprint.abi, m.fingerprint.cflags
    );
    if !m.use_flags.on.is_empty() || !m.use_flags.off.is_empty() {
        println!(
            "  use on: {}   off: {}",
            m.use_flags.on.join(" "),
            m.use_flags.off.join(" ")
        );
    }
    if !m.deps.is_empty() {
        println!("  deps {}", m.deps.join(", "));
    }
    if !m.provides.is_empty() {
        println!("  provides {}", m.provides.join(", "));
    }
    if !m.conflicts.is_empty() {
        println!("  conflicts {}", m.conflicts.join(", "));
    }
    if !m.breaks.is_empty() {
        println!("  breaks {}", m.breaks.join(", "));
    }
    if !m.conffiles.is_empty() {
        println!("  conffiles {}", m.conffiles.join(", "));
    }
    if !m.alternatives.is_empty() {
        let names: Vec<String> = m
            .alternatives
            .iter()
            .map(|a| format!("{} -> {} (priority {})", a.name, a.path, a.priority))
            .collect();
        println!("  alternatives {}", names.join("; "));
    }
    if let Some(l) = &m.loadout {
        println!("  loadout {l}");
    }
    if let Some(pa) = &m.patches {
        println!("  patches {pa}");
    }
    if let Some(b) = &m.basis {
        println!("  basis {b}");
    }
    if let Some(k) = &m.kernel {
        println!("  kernel {} (abi {})", k.release, k.abi);
    }
    if let Some(fw) = &m.firmware {
        println!("  firmware {}", fw.join(" "));
    }
    println!(
        "  built {} by {}",
        m.built.at,
        m.built.by
    );
    println!(
        "  payload {} entries, {} bytes (raw {}), codec {}",
        m.payload.entries, m.payload.bytes, p.payload_raw_len, m.payload.codec
    );
    println!(
        "  preface: manifest {} B, payload {} B, {}{}",
        p.manifest_len,
        p.payload_len,
        if p.is_signed() { "signed" } else { "unsigned" },
        if p.is_zstd() { ", zstd" } else { "" }
    );
    Ok(0)
}

fn show_package(root: &Path, what: &str) -> Result<i32, String> {
    let recs = installed::list(root).map_err(|e| e.to_string())?;
    let want_atom = format!("={what}");
    let mine: Vec<&installed::Record> = recs
        .iter()
        .filter(|r| r.cp == what || r.atom == want_atom)
        .collect();
    let cp: String = match mine.first() {
        Some(r) => r.cp.clone(),
        None => what
            .split_once('-')
            .filter(|_| !what.contains('/'))
            .map(|(c, _)| c.to_string())
            .unwrap_or_else(|| what.to_string()),
    };
    println!("{cp}");
    let cfg = config::read(root);
    let mut loaded: Option<channel::Loaded> = None;
    let mut channel_err: Option<String> = None;
    if let Some(ch) = cfg.channel.as_deref() {
        match channel::load(root, ch) {
            Ok(l) => loaded = Some(l),
            Err(e) => channel_err = Some(e.to_string()),
        }
    }
    if mine.is_empty() {
        println!("  installed: no");
    }
    for r in &mine {
        println!(
            "  installed {} (slot {}, {})",
            r.atom,
            r.slot,
            r.role.as_str()
        );
        println!("    nade_id {}", r.nade_id);
        println!(
            "    origin {}  installed {}",
            r.origin.as_str(),
            r.installed_at
        );
        if let Some(l) = &loaded {
            let v = resolve::classify(r, l);
            println!("    verdict: {}", v.text());
        }
        if !r.deps.is_empty() {
            println!("    deps {}", r.deps.join(", "));
        }
        if !r.provides.is_empty() {
            println!("    provides {}", r.provides.join(", "));
        }
        println!(
            "    owned {} paths, conffiles {}, alternatives {}",
            r.owned.len(),
            r.conffiles.len(),
            r.alternatives.len()
        );
    }
    match &loaded {
        Some(l) => {
            let entries = l.entries_for(&cp);
            if entries.is_empty() {
                println!("  channel {}: no entries for {cp}", l.channel);
            } else {
                println!("  channel {} (design {}):", l.channel, l.index.design.blake3);
                for e in entries {
                    println!(
                        "    {} slot {} {} nade {} size {} release {} asset {}",
                        e.atom,
                        e.slot,
                        e.role.as_str(),
                        e.nade_id,
                        e.size,
                        e.release,
                        e.asset
                    );
                }
            }
        }
        None => {
            if let Some(e) = &channel_err {
                println!("  channel: {e}");
            } else {
                println!("  channel: no CHANNEL is set in /etc/arena/arena.conf");
            }
        }
    }
    Ok(0)
}

fn cmd_why(root: &Path, args: &[String]) -> Result<i32, String> {
    let Some(what) = args.first() else {
        return Err("`why` needs a package: arena why <cat/pkg>".into());
    };
    if args.len() > 1 {
        return Err("`why` takes one package".into());
    }
    let recs = installed::list(root).map_err(|e| e.to_string())?;
    let want_atom = format!("={what}");
    let mine: Vec<&installed::Record> = recs
        .iter()
        .filter(|r| r.cp == what.as_str() || r.atom == want_atom)
        .collect();
    let cp: String = match mine.first() {
        Some(r) => r.cp.clone(),
        None => what.clone(),
    };
    println!("{cp}");
    let cfg = config::read(root);
    let mut loaded: Option<channel::Loaded> = None;
    let mut channel_err: Option<String> = None;
    if let Some(ch) = cfg.channel.as_deref() {
        match channel::load(root, ch) {
            Ok(l) => loaded = Some(l),
            Err(e) => channel_err = Some(e.to_string()),
        }
    }
    // installed records + verdict
    for r in &mine {
        let verdict = loaded.as_ref().map(|l| resolve::classify(r, l));
        match verdict {
            Some(v) => println!("  installed {} — {}", r.atom, v.text()),
            None => println!("  installed {}", r.atom),
        }
    }
    if mine.is_empty() {
        println!("  installed: no");
    }
    // what needs it among the installed records
    for r in &mine {
        let deps = resolve::dependents(&recs, r);
        if deps.is_empty() {
            println!("  no installed package requires {}", r.atom);
        } else {
            for (q, dep) in deps {
                println!("  installed {} needs {dep}", q.atom);
            }
        }
    }
    match &loaded {
        Some(l) => {
            if resolve::roster_has(&l.index, &cp) {
                println!("  channel {}: in the roster", l.channel);
            } else {
                println!("  channel {}: not in the roster", l.channel);
            }
            match resolve::resolve(l, &recs, &l.index.roster) {
                Ok(res) => {
                    let chosen: Vec<(&(String, String), &resolve::Chosen)> = res
                        .chosen
                        .iter()
                        .filter(|((c, _), _)| c == &cp)
                        .collect();
                    if chosen.is_empty() {
                        println!("  channel {}: not pulled in by the resolved roster", l.channel);
                    }
                    for ((_, slot), ch) in &chosen {
                        println!(
                            "  channel {}: chose {} (slot {}) because: {}",
                            l.channel,
                            ch.entry.atom,
                            slot,
                            ch.reason.text()
                        );
                        // who in the resolution depends on this chosen entry?
                        let mut needed: Vec<String> = Vec::new();
                        for (_, other) in res.chosen.iter() {
                            if other.entry.cp == ch.entry.cp {
                                continue;
                            }
                            for d in &other.entry.deps {
                                if resolve::entry_satisfies(d, &ch.entry) {
                                    needed.push(format!("{} needs {d}", other.entry.cp));
                                }
                            }
                        }
                        needed.sort();
                        needed.dedup();
                        for n in needed {
                            println!("    {n}");
                        }
                    }
                }
                Err(e) => println!("  channel {}: roster does not resolve: {e}", l.channel),
            }
        }
        None => {
            if let Some(e) = &channel_err {
                println!("  channel: {e}");
            } else {
                println!("  channel: no CHANNEL is set in /etc/arena/arena.conf");
            }
        }
    }
    Ok(0)
}
