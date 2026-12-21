// SPDX-License-Identifier: GPL-2.0-or-later
//! The merge and remove paths: put the files of a binary nade into a root and
//! record what was installed; take one installed package out again.
//!
//! Merge, in order:
//!
//! 1. Read the manifest; a source pak (`kind: "src"`) is refused.
//! 2. Extract the nade into a staging tree inside the root
//!    (`var/lib/arena/tmp/merge-…`). `grin::extract` verifies hashes, counters
//!    and (with a key) the signature before anything touches the root.
//! 3. Resolve where every payload path lands: parent components are followed
//!    through symlinks that stay inside the root (a usr-merged `/lib -> usr/lib`
//!    works), the final component of a file is never followed.
//! 4. Check every new path against the installed state before changing
//!    anything: nothing may be owned by another package (a directory may be
//!    owned by several, so the owner check asks the set of owners), an unowned
//!    file on disk is not overwritten, a directory is never replaced by a file
//!    that another package relies on. A conflict changes nothing.
//!    With [`MergeOptions::override_existing`] (`arena build --override`) an
//!    existing file is ignored and replaced instead: unowned on disk, or taken
//!    from every package record that lists it; an empty directory in the way of
//!    a file is removed; a non-empty directory is still refused. What was taken
//!    is recorded on the record (`overridden`, one entry per path and former
//!    owner) and in [`MergeReport::overwritten`].
//! 4b. Conffiles — files the manifest declares under `etc/`. The rule is the
//!    three-way one: content equal to the new version's is left alone; content
//!    equal to what the old version shipped is replaced; content the admin
//!    changed is kept and the package's new version is written beside it as
//!    `<path>.nade-new`; a conffile the admin deleted stays deleted; a conffile
//!    already on disk with no owner (left by a removal) is adopted, not
//!    replaced. `--override` replaces conffiles like any other file.
//! 5. Drop what the old version owned that the new one does not (deepest
//!    first; a dropped conffile the admin modified stays on disk), create
//!    directories shallowest first, then move the entries from the staging tree
//!    into place (same filesystem: `rename`, so hard links are the staged
//!    inodes and xattrs travel with the file).
//! 6. Write the installed-state record (with each conffile's shipped-content
//!    hash), then run the built-in triggers: `module-index` for every
//!    `/lib/modules/<kver>` the merge touched, and the active kernel link
//!    refresh (`/usr/src/linux`). Trigger failures are reported in
//!    `Triggers::warnings` — the files and the record are already in place.
//!
//! Remove takes the record's owned paths deepest first: files are unlinked,
//! directories removed only when empty (a directory another package still uses
//! stays), conffiles are left on disk unless `--purge` is given, then the record
//! is deleted and the same triggers run.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::VerifyingKey;
use grin::{Kind, Manifest};

use crate::error::{Error, Result};
use crate::alternatives;
use crate::depends::{self, Dependent};
use crate::installed::{self, Displaced, Record, STATE_DIR};
use crate::journal::{self, Journal, PlanDir, PlanFile, PlanSidecar};
use crate::kernel_link;
use crate::lock;
use crate::module_index;
use crate::presets;

/// How [`merge_with`] treats what is already on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MergeOptions {
    /// `arena build --override`: an existing file is ignored and overwritten
    /// instead of refusing the merge. What was displaced is recorded in the
    /// installed-state record and reported in [`MergeReport::overwritten`].
    pub override_existing: bool,
}

/// One `module-index` run a merge or remove triggered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleIndexRun {
    /// The kernel release whose index was rewritten.
    pub kver: String,
    /// Root-relative directory of that kernel's modules.
    pub dir: String,
    /// Modules indexed.
    pub modules: usize,
    /// `depends=` names that name no module present.
    pub unresolved: usize,
}

/// One `module-index` sweep: the four index files removed after the last
/// module under a `/lib/modules/<kver>` directory went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleSweepRun {
    /// The kernel release whose index files were removed.
    pub kver: String,
    /// Root-relative directory they were in.
    pub dir: String,
    /// The index files removed (`modules.dep`, …).
    pub files: Vec<String>,
}

/// What the built-in triggers did after a merge or remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Triggers {
    /// One entry per `/lib/modules/<kver>` directory rewritten.
    pub module_index: Vec<ModuleIndexRun>,
    /// One entry per `/lib/modules/<kver>` directory swept: no module was left
    /// in it, so the arena-written index files were removed.
    pub module_sweep: Vec<ModuleSweepRun>,
    /// The kernel link refresh, when it ran.
    pub kernel_link: Option<kernel_link::Report>,
    /// The alternatives trigger (`/etc/alternatives`), when it had something to
    /// report: groups in effect, or a link changed, removed or refused.
    pub alternatives: Option<alternatives::Report>,
    /// The presets trigger (`systemd.preset(5)` enablement), when it had
    /// something to report.
    pub presets: Option<presets::Report>,
    /// A trigger that failed. The package is already merged/removed and its
    /// record written; the warning says what the trigger could not do.
    pub warnings: Vec<String>,
}

/// What [`merge`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeReport {
    pub cp: String,
    /// The exact atom of the nade merged.
    pub atom: String,
    pub nade_id: String,
    /// The atom that was installed before (an upgrade); `None` on a fresh install.
    pub replaced: Option<String>,
    /// Payload entries placed (directories included).
    pub paths: usize,
    /// Paths removed before placing: old owned paths the new version no longer
    /// owns, file/directory flips, and anything displaced by `--override`.
    pub removed: usize,
    /// Paths taken over from disk with `--override`: `from: None` was unowned,
    /// `from: Some(cp)` was taken from that package's record. Empty without it.
    pub overwritten: Vec<Displaced>,
    /// Conffiles left as the admin had them on disk (modified, deleted, or
    /// adopted from an unowned file). Sorted by path.
    pub conffiles_kept: Vec<String>,
    /// The package's new conffile version written beside a kept one:
    /// `<path>.nade-new`. Sorted. Empty when nothing had to be saved apart.
    pub conffiles_beside: Vec<String>,
    pub triggers: Triggers,
    /// Set when an interrupted earlier operation was completed (journal
    /// recovery) before this merge began.
    pub recovered: Option<journal::RecoveryReport>,
}

/// How [`remove_with`] treats the package's conffiles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoveOptions {
    /// `arena frag --purge`: remove the package's conffiles too. Without it a
    /// conffile stays on disk — it is the admin's, not the package's.
    pub purge: bool,
    /// `arena frag --break-deps`: remove the package even though another
    /// installed package depends on it. Without it the removal is refused and
    /// nothing changes.
    pub break_deps: bool,
}

/// What [`remove`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveReport {
    pub cp: String,
    /// The exact atom that was removed.
    pub atom: String,
    /// Files, symlinks and now-empty directories removed.
    pub removed: usize,
    /// Directories kept because other packages' files are still in them.
    pub kept_dirs: usize,
    /// Conffiles left on disk (every one when not `--purge`). Sorted by path.
    pub conffiles_kept: Vec<String>,
    /// Dependencies this removal broke (`--break-deps`): installed packages whose
    /// dependency the removed package was the only one to satisfy. Empty when
    /// nothing depended on it.
    pub deps_broken: Vec<Dependent>,
    pub triggers: Triggers,
    /// Set when an interrupted earlier operation was completed (journal
    /// recovery) before this removal began.
    pub recovered: Option<journal::RecoveryReport>,
}

pub(crate) fn io_at(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// BLAKE3 (64 lowercase hex) of a file's content: the conffile hash.
fn file_hash(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = File::open(path).map_err(|e| io_at(path, e))?;
    let mut h = blake3::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| io_at(path, e))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex().to_string())
}

/// `a, b` for a sorted owner set, for conflict messages.
fn owner_list(owners: &BTreeSet<String>) -> String {
    owners.iter().cloned().collect::<Vec<_>>().join(", ")
}

pub(crate) fn conflict(path: &str, reason: impl Into<String>) -> Error {
    Error::Conflict {
        path: path.to_string(),
        reason: reason.into(),
    }
}

pub(crate) fn install_err(msg: impl Into<String>) -> Error {
    Error::Install(msg.into())
}

/// A payload entry as it sits in the staging tree.
struct Entry {
    path: String,
    is_dir: bool,
}

/// A payload entry and the root-relative path it resolves to.
struct Placed {
    src: String,
    dst: String,
    is_dir: bool,
}

/// Depth of a root-relative path: `usr/bin/foo` → 3.
fn depth(p: &str) -> usize {
    p.bytes().filter(|b| *b == b'/').count() + 1
}


/// Collect every entry under the staging tree, parents before children.
fn walk_stage(stage: &Path, rel: &str, out: &mut Vec<Entry>) -> Result<()> {
    let dir = if rel.is_empty() {
        stage.to_path_buf()
    } else {
        stage.join(rel)
    };
    let rd = fs::read_dir(&dir).map_err(|e| io_at(&dir, e))?;
    let mut names: Vec<OsString> = Vec::new();
    for ent in rd {
        names.push(ent.map_err(|e| io_at(&dir, e))?.file_name());
    }
    names.sort();
    for name in names {
        let Some(name) = name.to_str() else {
            return Err(install_err("the nade payload contains a non-UTF-8 path"));
        };
        let child = if rel.is_empty() {
            name.to_string()
        } else {
            format!("{rel}/{name}")
        };
        let full = stage.join(&child);
        let md = fs::symlink_metadata(&full).map_err(|e| io_at(&full, e))?;
        let is_dir = md.file_type().is_dir();
        out.push(Entry {
            path: child.clone(),
            is_dir,
        });
        if is_dir {
            walk_stage(stage, &child, out)?;
        }
    }
    Ok(())
}

/// Resolve `rel` inside `root`. Parent components that are symlinks are
/// followed as long as the target stays inside the root (the path is worked
/// on root-relative, so an absolute link target addresses the root, not the
/// host's `/` — a staging root behaves like the system it will become).
///
/// - `follow_last`: for a directory entry, a symlink at the final component is
///   followed too (a payload directory landing on an existing usr-merged link
///   is that directory); for any other entry the final component is never
///   followed — a symlink there is replaced, not traversed.
/// - `replaceable`: non-directories that the same package owned before and
///   that will be removed before the merge creates a directory in their place.
/// - `override_existing`: a non-directory standing where a directory must go
///   (not `replaceable`) is displaced instead of refused; it is recorded in
///   `displaced`, with the package that owned it when one did.
fn resolve_in_root(
    root: &Path,
    rel: &str,
    follow_last: bool,
    replaceable: &BTreeSet<String>,
    override_existing: bool,
    owners: &BTreeMap<String, BTreeSet<String>>,
    displaced: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<String> {
    let mut remaining: VecDeque<String> = rel.split('/').map(String::from).collect();
    let mut out: Vec<String> = Vec::new();
    let mut hops = 0u32;
    while let Some(c) = remaining.pop_front() {
        if c.is_empty() || c == "." {
            continue;
        }
        if c == ".." {
            if out.pop().is_none() {
                return Err(conflict(rel, "escapes the root"));
            }
            continue;
        }
        if remaining.is_empty() && !follow_last {
            out.push(c);
            break;
        }
        let here = if out.is_empty() {
            root.to_path_buf()
        } else {
            root.join(out.join("/"))
        };
        let cur = here.join(&c);
        let at = if out.is_empty() {
            c.clone()
        } else {
            format!("{}/{c}", out.join("/"))
        };
        match fs::symlink_metadata(&cur) {
            Ok(md) if md.file_type().is_symlink() => {
                hops += 1;
                if hops > 40 {
                    return Err(conflict(
                        rel,
                        format!("too many levels of symbolic links at {at}"),
                    ));
                }
                let target = fs::read_link(&cur).map_err(|e| io_at(&cur, e))?;
                let Some(target) = target.to_str() else {
                    return Err(conflict(
                        rel,
                        format!("symlink {at} has a non-UTF-8 target"),
                    ));
                };
                if target.starts_with('/') {
                    out.clear();
                }
                for comp in target.split('/').rev() {
                    if !comp.is_empty() && comp != "." {
                        remaining.push_front(comp.to_string());
                    }
                }
            }
            Ok(md) if md.file_type().is_dir() => out.push(c),
            Ok(_) => {
                if replaceable.contains(&at) {
                    // an old file of this package that becomes a directory
                    out.push(c);
                } else if override_existing {
                    // --override: a file standing where a directory must go
                    displaced
                        .entry(at.clone())
                        .or_insert_with(|| owners.get(&at).cloned().unwrap_or_default());
                    out.push(c);
                } else {
                    return Err(conflict(
                        rel,
                        format!("lies beneath non-directory {at} (pass --override to replace it)"),
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => out.push(c),
            Err(e) => return Err(io_at(&cur, e)),
        }
    }
    Ok(out.join("/"))
}

/// A fresh staging directory under `<root>/var/lib/arena/tmp`.
fn make_stage(root: &Path) -> Result<PathBuf> {
    let base = root.join(STATE_DIR).join("tmp");
    fs::create_dir_all(&base).map_err(|e| io_at(&base, e))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0u32..1000 {
        let p = base.join(format!("merge-{}-{nanos}-{attempt}", std::process::id()));
        match fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_at(&p, e)),
        }
    }
    Err(install_err(
        "cannot create a staging directory under var/lib/arena/tmp",
    ))
}

/// `YYYY-MM-DDTHH:MM:SSZ`, the written moment of a record.
fn now_rfc3339() -> String {
    let now = time::OffsetDateTime::now_utc();
    let now = now.replace_nanosecond(0).unwrap_or(now);
    now.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

/// The `/lib/modules/<kver>` directory a path belongs to, if any. Both the
/// usr-merged place (`usr/lib/modules/…`) and a bare `lib/modules/…` are seen.
fn module_dir_of(path: &str) -> Option<(&str, &str)> {
    for prefix in ["usr/lib/modules/", "lib/modules/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let kver = rest.split('/').next().unwrap_or(rest);
            if kernel_link::is_kver(kver) {
                let end = prefix.len() + kver.len();
                return Some((&path[..end], kver));
            }
        }
    }
    None
}

fn module_dirs<'a>(paths: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for p in paths {
        if let Some((dir, kver)) = module_dir_of(p) {
            out.insert(dir.to_string(), kver.to_string());
        }
    }
    out
}

/// Run the built-in triggers after a merge or remove. Never fails: what could
/// not be done ends up in `warnings`.
pub(crate) fn run_triggers(root: &Path, booted: Option<&str>, kvers: &BTreeMap<String, String>) -> Triggers {
    let mut t = Triggers {
        module_index: Vec::new(),
        module_sweep: Vec::new(),
        kernel_link: None,
        alternatives: None,
        presets: None,
        warnings: Vec::new(),
    };
    for (dir_rel, kver) in kvers {
        let dir = root.join(dir_rel);
        if !dir.is_dir() {
            continue;
        }
        match module_index::rewrite(&dir) {
            Ok(r) => {
                t.module_index.push(ModuleIndexRun {
                    kver: kver.clone(),
                    dir: dir_rel.clone(),
                    modules: r.modules,
                    unresolved: r.unresolved.len(),
                });
                // No module left under <kver>: the index files are arena's own
                // (owned by no package) — remove them so the directory can go.
                if r.modules == 0 {
                    match module_index::sweep(&dir) {
                        Ok(sw) if !sw.removed.is_empty() => {
                            t.module_sweep.push(ModuleSweepRun {
                                kver: kver.clone(),
                                dir: dir_rel.clone(),
                                files: sw.removed,
                            })
                        }
                        Ok(_) => {}
                        Err(e) => t
                            .warnings
                            .push(format!("module-index sweep /{dir_rel}: {e}")),
                    }
                }
            }
            Err(e) => t
                .warnings
                .push(format!("module-index /{dir_rel}: {e}")),
        }
    }
    let booted = match booted {
        Some(b) => Some(b.to_string()),
        None => match kernel_link::read_osrelease() {
            Ok(b) => Some(b),
            Err(e) => {
                t.warnings.push(format!("kernel link not refreshed: {e}"));
                None
            }
        },
    };
    if let Some(b) = booted {
        match kernel_link::refresh(root, &b) {
            Ok(r) => t.kernel_link = Some(r),
            Err(e) => t.warnings.push(format!("kernel link not refreshed: {e}")),
        }
    }
    match alternatives::apply(root) {
        Ok(r) => {
            if r.groups > 0
                || !r.changed.is_empty()
                || !r.removed.is_empty()
                || !r.warnings.is_empty()
            {
                t.alternatives = Some(r);
            }
        }
        Err(e) => t.warnings.push(format!("alternatives: {e}")),
    }
    match presets::apply(root) {
        Ok(r) => {
            if r.units > 0
                || !r.changed.is_empty()
                || !r.removed.is_empty()
                || !r.warnings.is_empty()
            {
                t.presets = Some(r);
            }
        }
        Err(e) => t.warnings.push(format!("presets: {e}")),
    }
    t
}

/// Remove one root-relative path: a file or symlink is unlinked, a directory
/// removed only when empty. Returns whether something was removed.
pub(crate) fn remove_one(root: &Path, rel: &str) -> Result<bool> {
    let full = root.join(rel);
    match fs::symlink_metadata(&full) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_at(&full, e)),
        Ok(md) if md.file_type().is_dir() => match fs::remove_dir(&full) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_at(&full, e)),
        },
        Ok(_) => match fs::remove_file(&full) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_at(&full, e)),
        },
    }
}

/// Merge one binary nade into `root`: check the manifest, extract to a staging
/// tree under the root, place its files, write the installed-state record and
/// run the triggers.
///
/// `key: Some(k)` requires the nade to carry a valid signature by `k`;
/// `key: None` accepts an unsigned nade (or a signed one without checking the
/// signature — hashes and counters are always checked). `booted: None` reads the
/// running kernel's release for the kernel link refresh; pass `Some(kver)` for a
/// staging root.
pub fn merge(
    root: &Path,
    nade_path: &Path,
    key: Option<&VerifyingKey>,
    booted: Option<&str>,
) -> Result<MergeReport> {
    merge_with(root, nade_path, key, booted, &MergeOptions::default())
}

/// [`merge`] with options — see [`MergeOptions`].
///
/// Holds the state lock (`lock::lock`) for the whole operation, and first
/// completes any interrupted earlier operation from the journal
/// (`journal::recover`). The plan is written to the journal before the first
/// change; a crash mid-merge is rolled forward by the next call.
pub fn merge_with(
    root: &Path,
    nade_path: &Path,
    key: Option<&VerifyingKey>,
    booted: Option<&str>,
    options: &MergeOptions,
) -> Result<MergeReport> {
    let _lock = lock::lock(root)?;
    let recovered = journal::recover(root, booted)?;
    let manifest: Manifest = {
        let mut f = File::open(nade_path).map_err(|e| io_at(nade_path, e))?;
        grin::open(&mut f).map_err(Error::Nade)?.manifest
    };
    if manifest.kind != Kind::Bin {
        return Err(install_err(format!(
            "{} ({}): a source pak (kind \"src\") is not installable — only a binary nade",
            nade_path.display(),
            manifest.cp
        )));
    }

    let stage = make_stage(root)?;
    let outcome = merge_staged(root, &stage, nade_path, &manifest, key, booted, options, recovered);
    // A failure before the journal was written changed nothing: drop the stage.
    // Once the journal exists the stage belongs to recovery, so it stays.
    if outcome.is_err() && journal::load(root)?.is_none() {
        let _ = fs::remove_dir_all(&stage);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn merge_staged(
    root: &Path,
    stage: &Path,
    nade_path: &Path,
    manifest: &Manifest,
    key: Option<&VerifyingKey>,
    booted: Option<&str>,
    options: &MergeOptions,
    recovered: Option<journal::RecoveryReport>,
) -> Result<MergeReport> {
    // 1. Extract into the staging tree: hashes, counters and the signature all
    //    check out before anything below runs.
    let summary = {
        let mut f = File::open(nade_path).map_err(|e| io_at(nade_path, e))?;
        grin::extract(&mut f, stage, key).map_err(Error::Nade)?
    };
    let nade_id = grin::sign::hex(&summary.nade_id);

    let mut entries: Vec<Entry> = Vec::new();
    walk_stage(stage, "", &mut entries)?;
    for e in &entries {
        if e.path == STATE_DIR || e.path.starts_with(&format!("{STATE_DIR}/")) {
            return Err(conflict(
                &e.path,
                "arena's own state directory is not package territory",
            ));
        }
    }

    // 2. The state as it is now.
    let records = installed::list(root)?;
    let old = records.iter().find(|r| r.cp == manifest.cp).cloned();
    let owned_before: BTreeSet<String> = old
        .as_ref()
        .map(|r| r.owned.iter().cloned().collect())
        .unwrap_or_default();
    // A directory may be owned by several packages, so the map holds the set
    // of owners of each path.
    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rec in &records {
        if rec.cp == manifest.cp {
            continue;
        }
        for p in &rec.owned {
            owners.entry(p.clone()).or_default().insert(rec.cp.clone());
        }
    }

    // 3. Where each payload entry lands (symlinks inside the root resolved).
    let mut displaced: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut placed: Vec<Placed> = Vec::with_capacity(entries.len());
    for e in &entries {
        let dst = resolve_in_root(
            root,
            &e.path,
            e.is_dir,
            &owned_before,
            options.override_existing,
            &owners,
            &mut displaced,
        )?;
        placed.push(Placed {
            src: e.path.clone(),
            dst,
            is_dir: e.is_dir,
        });
    }
    placed.sort_by(|a, b| a.dst.cmp(&b.dst));
    for w in placed.windows(2) {
        if w[0].dst == w[1].dst {
            return Err(conflict(
                &w[0].dst,
                "two payload paths land on this same place",
            ));
        }
    }
    let new_set: BTreeSet<String> = placed.iter().map(|p| p.dst.clone()).collect();

    // Declared conffiles (`etc/…` payload paths) must be regular files in the
    // payload. `conffile_srcs` holds the payload path of each placed one.
    let declared: BTreeSet<&str> = manifest.conffiles.iter().map(String::as_str).collect();
    let mut conffile_srcs: BTreeSet<String> = BTreeSet::new();
    for p in placed
        .iter()
        .filter(|p| !p.is_dir && declared.contains(p.src.as_str()))
    {
        let full = stage.join(&p.src);
        let md = fs::symlink_metadata(&full).map_err(|e| io_at(&full, e))?;
        if !md.file_type().is_file() {
            return Err(install_err(format!(
                "conffile /{} is not a regular file in the nade payload",
                p.src
            )));
        }
        conffile_srcs.insert(p.src.clone());
    }

    // 4. Conflicts — everything is checked before the root is changed.
    //    Without `--override` a clash is refused (the message says so). With
    //    `--override` the path is taken: an unowned file, a file owned by
    //    another package (its record loses the path), a file where a directory
    //    goes, or an *empty* directory where a file goes. A non-empty directory
    //    in the way of a file is still refused — its contents are not removed.
    let mut to_remove: BTreeSet<String> = owned_before.difference(&new_set).cloned().collect();
    let ov = options.override_existing;
    for p in &placed {
        if !p.is_dir {
            if let Some(owner_set) = owners.get(&p.dst) {
                if !ov {
                    return Err(conflict(
                        &p.dst,
                        format!(
                            "owned by {} (pass --override to replace it)",
                            owner_list(owner_set)
                        ),
                    ));
                }
                displaced
                    .entry(p.dst.clone())
                    .or_insert_with(|| owner_set.clone());
            }
        }
        let full = root.join(&p.dst);
        match fs::symlink_metadata(&full) {
            // NotADirectory: an ancestor is an old file of this package that is
            // in `to_remove` (it becomes a directory in this merge), or with
            // --override a file that is displaced.
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.kind() == io::ErrorKind::NotADirectory => {}
            Err(e) => return Err(io_at(&full, e)),
            Ok(md) => {
                let disk_is_dir = md.file_type().is_dir();
                if disk_is_dir == p.is_dir {
                    // A declared conffile already on disk with no owner (left by
                    // a removal, or the admin's own) is adopted by the conffile
                    // rule below — not a conflict — when it is a regular file.
                    let adopt_conffile =
                        conffile_srcs.contains(&p.src) && md.file_type().is_file();
                    if !p.is_dir && !owned_before.contains(&p.dst) && !adopt_conffile {
                        if !ov {
                            return Err(conflict(
                                &p.dst,
                                "exists on disk and is not owned by any package (pass --override to replace it)",
                            ));
                        }
                        displaced
                            .entry(p.dst.clone())
                            .or_insert_with(|| owners.get(&p.dst).cloned().unwrap_or_default());
                    }
                } else if owned_before.contains(&p.dst) {
                    // the old version had the other kind here: drop it first
                    to_remove.insert(p.dst.clone());
                } else if p.is_dir {
                    if !ov {
                        return Err(conflict(
                            &p.dst,
                            "exists and is not a directory (pass --override to replace it)",
                        ));
                    }
                    to_remove.insert(p.dst.clone());
                    displaced
                        .entry(p.dst.clone())
                        .or_insert_with(|| owners.get(&p.dst).cloned().unwrap_or_default());
                } else {
                    if !ov {
                        return Err(conflict(
                            &p.dst,
                            "a directory is in the way (pass --override to replace it when it is empty)",
                        ));
                    }
                    let empty = fs::read_dir(&full)
                        .map_err(|e| io_at(&full, e))?
                        .next()
                        .is_none();
                    if !empty {
                        return Err(conflict(
                            &p.dst,
                            "a non-empty directory is in the way (its contents are not removed, not even with --override)",
                        ));
                    }
                    to_remove.insert(p.dst.clone());
                    displaced
                        .entry(p.dst.clone())
                        .or_insert_with(|| owners.get(&p.dst).cloned().unwrap_or_default());
                }
            }
        }
    }
    // Every displaced path is cleared before anything is placed: a file where a
    // directory goes (whether the directory itself is a payload entry or only
    // an ancestor of one), and so on.
    for path in displaced.keys() {
        to_remove.insert(path.clone());
    }
    // A displaced path is taken out of every record that lists it (another
    // package, or several for a shared directory), and recorded on this
    // package — one entry per former owner, or one with `from: None` when it
    // was unowned on disk. A path this package owned itself is not "displaced".
    let overridden: Vec<Displaced> = displaced
        .iter()
        .filter(|(path, _)| !owned_before.contains(*path))
        .flat_map(|(path, from_set)| {
            if from_set.is_empty() {
                vec![Displaced {
                    path: path.clone(),
                    from: None,
                }]
            } else {
                from_set
                    .iter()
                    .map(|from| Displaced {
                        path: path.clone(),
                        from: Some(from.clone()),
                    })
                    .collect()
            }
        })
        .collect();

    // 4b. Conffiles: the three-way rule. Nothing has been changed yet.
    let mut conffiles_record: BTreeMap<String, String> = BTreeMap::new();
    let mut skip_place: BTreeSet<String> = BTreeSet::new();
    let mut sidecars: Vec<(String, String)> = Vec::new(); // (staged rel, sidecar rel)
    let mut conffiles_kept: Vec<String> = Vec::new();
    let mut conffiles_beside: Vec<String> = Vec::new();
    let mut cleanup_sidecars: Vec<String> = Vec::new();
    for p in placed
        .iter()
        .filter(|p| !p.is_dir && conffile_srcs.contains(&p.src))
    {
        let new_hash = file_hash(&stage.join(&p.src))?;
        let full = root.join(&p.dst);
        let old_shipped = old.as_ref().and_then(|o| o.conffiles.get(&p.dst));
        let old_regular = old.is_some() && owned_before.contains(&p.dst);
        let disk_hash: Option<String> = match fs::symlink_metadata(&full) {
            Ok(md) if md.file_type().is_file() => Some(file_hash(&full)?),
            Ok(_) => None,
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_at(&full, e)),
        };
        conffiles_record.insert(p.dst.clone(), new_hash.clone());

        let mut place = true;
        let mut kept = false;
        let mut ship = false;
        if !ov {
            match (&disk_hash, old_shipped) {
                (None, Some(_)) => {
                    // the admin deleted it: it stays deleted
                    place = false;
                    kept = true;
                }
                (Some(d), _) if d == &new_hash => {
                    // already equal to what the new version ships
                    place = false;
                }
                (Some(d), Some(o)) if d == o => {
                    // untouched since the old version: a normal replacement
                }
                (Some(_), Some(o)) => {
                    // modified by the admin and the new version differs
                    place = false;
                    kept = true;
                    ship = o != &new_hash;
                }
                (Some(_), None) if old_regular => {
                    // was an ordinary file of the old version and is now declared
                    // a conffile: replace like any upgrade (no old hash to compare)
                }
                (Some(d), None) => {
                    // unowned on disk (left by a removal, or the admin's own):
                    // adopt it as the conffile it now is
                    place = false;
                    kept = true;
                    ship = d != &new_hash;
                }
                (None, None) => {}
            }
        }
        if !place {
            skip_place.insert(p.dst.clone());
        }
        if kept {
            conffiles_kept.push(p.dst.clone());
        }
        if ship {
            let side = format!("{}.nade-new", p.dst);
            if new_set.contains(&side) {
                return Err(install_err(format!(
                    "conffile new-version path /{side} collides with a payload path"
                )));
            }
            conffiles_beside.push(side.clone());
            sidecars.push((p.src.clone(), side));
        } else {
            // no new version beside it: a `<path>.nade-new` left from an
            // earlier upgrade is stale and arena's own — clear it
            cleanup_sidecars.push(p.dst.clone());
        }
    }
    // An old conffile the new version no longer ships: a modified one stays on
    // disk (it is the admin's), an untouched one is removed with the old version.
    if let Some(o) = &old {
        for (path, old_hash) in &o.conffiles {
            if to_remove.contains(path) {
                let full = root.join(path);
                match fs::symlink_metadata(&full) {
                    Ok(md) if md.file_type().is_file() => {
                        if &file_hash(&full)? != old_hash {
                            to_remove.remove(path);
                            conffiles_kept.push(path.clone());
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io_at(&full, e)),
                }
            }
        }
    }

    // 5. The plan, written durably before the first change to the root. The
    //    record is part of the plan; the journal turns into a roll-forward
    //    recovery if the process dies between here and `journal::clear`.
    let mut drop: Vec<String> = to_remove.iter().cloned().collect();
    drop.sort_by(|a, b| depth(b).cmp(&depth(a)).then_with(|| b.cmp(a)));

    let mut plan_dirs: Vec<PlanDir> = Vec::new();
    {
        // A non-directory in the way that is already scheduled to be dropped
        // (an old file of this package flipping to a directory, or a displaced
        // obstacle under --override) is gone before directories are created.
        let dropped: BTreeSet<&str> = drop.iter().map(String::as_str).collect();
        let mut dirs: Vec<&Placed> = placed.iter().filter(|p| p.is_dir).collect();
        dirs.sort_by(|a, b| depth(&a.dst).cmp(&depth(&b.dst)).then_with(|| a.dst.cmp(&b.dst)));
        for p in dirs {
            let full = root.join(&p.dst);
            match fs::symlink_metadata(&full) {
                Ok(md) if md.file_type().is_dir() => {} // already there: leave its mode alone
                Ok(_) if dropped.contains(p.dst.as_str()) => {
                    let src = stage.join(&p.src);
                    let mode = fs::symlink_metadata(&src)
                        .map_err(|e| io_at(&src, e))?
                        .permissions()
                        .mode()
                        & 0o7777;
                    plan_dirs.push(PlanDir {
                        src: p.src.clone(),
                        dst: p.dst.clone(),
                        mode,
                    });
                }
                Ok(_) => return Err(conflict(&p.dst, "expected a directory")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let src = stage.join(&p.src);
                    let mode = fs::symlink_metadata(&src)
                        .map_err(|e| io_at(&src, e))?
                        .permissions()
                        .mode()
                        & 0o7777;
                    plan_dirs.push(PlanDir {
                        src: p.src.clone(),
                        dst: p.dst.clone(),
                        mode,
                    });
                }
                Err(e) => return Err(io_at(&full, e)),
            }
        }
    }
    let plan_files: Vec<PlanFile> = placed
        .iter()
        .filter(|p| !p.is_dir && !skip_place.contains(&p.dst))
        .map(|p| PlanFile {
            src: p.src.clone(),
            dst: p.dst.clone(),
        })
        .collect();
    let mut plan_sidecars: Vec<PlanSidecar> = Vec::new();
    for (src_rel, side_rel) in &sidecars {
        let src = stage.join(src_rel);
        let mode = fs::symlink_metadata(&src)
            .map_err(|e| io_at(&src, e))?
            .permissions()
            .mode()
            & 0o7777;
        plan_sidecars.push(PlanSidecar {
            src: src_rel.clone(),
            dst: side_rel.clone(),
            mode,
        });
    }
    let cleanup: Vec<String> = cleanup_sidecars
        .iter()
        .filter(|p| !new_set.contains(&format!("{p}.nade-new")))
        .cloned()
        .collect();

    let atom = manifest.atom.clone();
    let record = Record {
        atom: atom.clone(),
        cp: manifest.cp.clone(),
        version: manifest.version.clone(),
        revision: manifest.revision,
        slot: manifest.slot.clone(),
        subslot: manifest.subslot.clone(),
        role: manifest
            .role
            .ok_or_else(|| install_err("a binary nade must carry a role"))?,
        origin: manifest.origin,
        nade_id: nade_id.clone(),
        loadout: manifest.loadout.clone(),
        kernel: manifest.kernel.clone(),
        installed_at: now_rfc3339(),
        owned: placed.iter().map(|p| p.dst.clone()).collect(),
        overridden: overridden.clone(),
        conffiles: conffiles_record,
        alternatives: manifest.alternatives.clone(),
        deps: manifest.deps.clone(),
        provides: manifest.provides.clone(),
    };
    let mut taken_sets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for d in &overridden {
        if let Some(from) = &d.from {
            taken_sets.entry(from.clone()).or_default().insert(d.path.clone());
        }
    }
    let taken: BTreeMap<String, Vec<String>> = taken_sets
        .iter()
        .map(|(cp, paths)| (cp.clone(), paths.iter().cloned().collect()))
        .collect();

    let mut affected: BTreeSet<&str> = placed.iter().map(|p| p.dst.as_str()).collect();
    if let Some(o) = &old {
        affected.extend(o.owned.iter().map(String::as_str));
    }
    let kvers = module_dirs(affected.into_iter());

    let stage_rel = stage
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| stage.to_string_lossy().into_owned());
    let journal = Journal {
        version: journal::JOURNAL_VERSION,
        op: "merge".into(),
        cp: manifest.cp.clone(),
        atom: atom.clone(),
        stage: Some(stage_rel),
        to_remove: drop,
        dirs: plan_dirs,
        files: plan_files,
        sidecars: plan_sidecars,
        cleanup,
        taken: taken.clone(),
        kvers: kvers.clone(),
        record: Some(record.clone()),
    };
    journal::write(root, &journal)?;

    // 6. Apply, then records and triggers. From here on the journal is on disk:
    //    if anything fails or the process dies, the next run completes the plan.
    let counts = journal::apply(root, &journal)?;
    let removed = counts.removed;

    for (other_cp, paths) in &taken {
        if let Some(mut other) = installed::get(root, other_cp)? {
            let before = other.owned.len();
            other.owned.retain(|p| !paths.contains(p));
            if other.owned.len() != before {
                installed::put(root, &other)?;
            }
        }
    }
    installed::put(root, &record)?;
    let triggers = run_triggers(root, booted, &kvers);
    let _ = fs::remove_dir_all(stage);
    journal::clear(root)?;

    Ok(MergeReport {
        cp: manifest.cp.clone(),
        atom,
        nade_id,
        replaced: old.map(|o| o.atom),
        paths: placed.len(),
        removed,
        overwritten: overridden,
        conffiles_kept,
        conffiles_beside,
        triggers,
        recovered,
    })
}

/// Remove one installed package: its files and any directories of its that are
/// now empty, the record, then the triggers. Conffiles stay on disk — see
/// [`RemoveOptions::purge`].
pub fn remove(root: &Path, cp: &str, booted: Option<&str>) -> Result<RemoveReport> {
    remove_with(root, cp, booted, &RemoveOptions::default())
}

/// [`remove`] with options — see [`RemoveOptions`].
///
/// Holds the state lock for the whole operation, completes any interrupted
/// earlier operation from the journal first, writes its own plan to the
/// journal before deleting anything, and clears the journal at the end.
pub fn remove_with(
    root: &Path,
    cp: &str,
    booted: Option<&str>,
    options: &RemoveOptions,
) -> Result<RemoveReport> {
    let _lock = lock::lock(root)?;
    let recovered = journal::recover(root, booted)?;
    let Some(record) = installed::get(root, cp)? else {
        return Err(install_err(format!("{cp} is not installed")));
    };

    // A removal that would leave an installed package without a dependency it
    // has is refused before anything changes; `--break-deps` is the admin's
    // explicit override, and what it broke is reported.
    let dependents = depends::dependents_among(&installed::list(root)?, &record);
    if !dependents.is_empty() && !options.break_deps {
        return Err(Error::Dependents {
            cp: cp.to_string(),
            needed_by: dependents,
        });
    }

    // Deepest first, so a directory is met after everything inside it.
    let mut order: Vec<&String> = record.owned.iter().collect();
    order.sort_by(|a, b| depth(b).cmp(&depth(a)).then_with(|| b.cmp(a)));

    let mut to_delete: Vec<String> = Vec::new();
    let mut conffiles_kept: Vec<String> = Vec::new();
    for rel in &order {
        // A conffile is the admin's configuration: removed only with `--purge`.
        if !options.purge && record.conffiles.contains_key(rel.as_str()) {
            conffiles_kept.push(rel.to_string());
        } else {
            to_delete.push(rel.to_string());
        }
    }
    let kvers = module_dirs(record.owned.iter().map(String::as_str));

    let journal = Journal {
        version: journal::JOURNAL_VERSION,
        op: "remove".into(),
        cp: cp.to_string(),
        atom: record.atom.clone(),
        stage: None,
        to_remove: to_delete.clone(),
        dirs: Vec::new(),
        files: Vec::new(),
        sidecars: Vec::new(),
        cleanup: Vec::new(),
        taken: BTreeMap::new(),
        kvers: kvers.clone(),
        record: None,
    };
    journal::write(root, &journal)?;

    let mut removed = 0usize;
    for rel in &to_delete {
        if remove_one(root, rel)? {
            removed += 1;
        }
    }
    installed::delete(root, cp)?;

    let triggers = run_triggers(root, booted, &kvers);

    // A directory kept because it still held something may be empty now that
    // the triggers have run (e.g. the kernel link refresh removed arena's own
    // /usr/src/linux symlink): try those again, deepest first.
    let mut kept_dirs = 0usize;
    for rel in &to_delete {
        let full = root.join(rel);
        if let Ok(md) = fs::symlink_metadata(&full) {
            if md.file_type().is_dir() {
                match fs::remove_dir(&full) {
                    Ok(()) => removed += 1,
                    Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => kept_dirs += 1,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io_at(&full, e)),
                }
            }
        }
    }
    journal::clear(root)?;

    conffiles_kept.sort();
    Ok(RemoveReport {
        cp: cp.to_string(),
        atom: record.atom,
        removed,
        kept_dirs,
        conffiles_kept,
        deps_broken: dependents,
        triggers,
        recovered,
    })
}
