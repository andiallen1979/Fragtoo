// SPDX-License-Identifier: GPL-2.0-or-later
//! The intent journal: crash safety for merge and remove.
//!
//! Before an operation changes a single file in the root it writes its whole
//! plan to `<root>/var/lib/arena/journal.json` (temp file, fsync, rename,
//! fsync the directory). From then on the operation is recoverable: if the
//! process dies, the machine loses power or the operation fails half-way, the
//! next `arena` run under the state lock **rolls the plan forward** to
//! completion — the plan is a list of idempotent steps, so finishing it is
//! always safe, whether none, some or all of them had already happened.
//!
//! The journal is cleared only after the records and the triggers are done
//! and the staging tree is gone. There is one journal per root: the state
//! lock guarantees a single writer.
//!
//! Staging leftovers with no journal (a crash before the journal was written,
//! e.g. while extracting) are swept by [`recover`] too, together with half
//! written record temp files.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::installed::{self, Record, INSTALLED_DIR, STATE_DIR};
use crate::merge::{self, io_at, Triggers};

/// The journal format written by this arena. A journal from another version
/// is refused (never silently misread).
pub const JOURNAL_VERSION: u32 = 1;
/// Root-relative path of the journal file.
pub const JOURNAL_FILE: &str = "var/lib/arena/journal.json";

/// One file to move from the staging tree to the root (`src` = payload path
/// in the stage, `dst` = root-relative destination).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanFile {
    pub src: String,
    pub dst: String,
}

/// One directory to create (mode from the staged directory).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDir {
    pub src: String,
    pub dst: String,
    pub mode: u32,
}

/// One `<path>.nade-new` copy beside a kept conffile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanSidecar {
    pub src: String,
    pub dst: String,
    pub mode: u32,
}

/// The plan of one merge or remove, as written to disk before it starts.
///
/// `op` is `"merge"` or `"remove"`. For a merge `stage` names the staging
/// directory (root-relative) holding the extracted payload, `dirs`/`files`/
/// `sidecars` are what to place, `cleanup` lists `<path>` prefixes whose
/// stale `<path>.nade-new` is removed, `taken` maps another package to the
/// paths struck from its record (`--override`), `kvers` is the set of
/// `/lib/modules/<kver>` directories the triggers must re-index, and
/// `record` is the record to write. For a remove only `to_remove` (deepest
/// first), `kvers` and `record: None` are used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub version: u32,
    pub op: String,
    pub cp: String,
    pub atom: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// Root-relative paths to remove before placing (merge: old owned paths,
    /// flips, displaced paths) or to delete (remove: the record's paths minus
    /// kept conffiles), deepest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to_remove: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<PlanDir>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PlanFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidecars: Vec<PlanSidecar>,
    /// A stale `<path>.nade-new` is cleared for each `path` listed here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleanup: Vec<String>,
    /// Other package → the paths struck from its record (taken by `--override`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub taken: BTreeMap<String, Vec<String>>,
    /// `/lib/modules/<kver>` directory (root-relative) → `<kver>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kvers: BTreeMap<String, String>,
    /// The record this merge writes; `None` for a remove.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
}

/// What a recovery did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryReport {
    /// `"merge"` or `"remove"` — the interrupted operation that was completed.
    pub op: String,
    pub cp: String,
    pub atom: String,
    /// Paths removed while completing the plan.
    pub removed: usize,
    /// Paths placed (files renamed into place, directories created, sidecars
    /// written) while completing the plan.
    pub placed: usize,
    pub triggers: Triggers,
}

/// Root-relative -> `PathBuf`.
fn rel_path(root: &Path, rel: &str) -> PathBuf {
    root.join(rel)
}

/// The journal file path for `root`.
pub fn journal_path(root: &Path) -> PathBuf {
    root.join(JOURNAL_FILE)
}

/// Make a directory entry durable (best effort — a filesystem that does not
/// support fsync on directories answers EINVAL, which is ignored).
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    match File::open(dir) {
        Ok(f) => match f.sync_all() {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(()),
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// Write `bytes` to `path` atomically and durably: temp file in the same
/// directory, fsync, rename over `path`, fsync the directory.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(dir)
}

fn state_err(path: &Path, reason: impl Into<String>) -> Error {
    Error::State {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

fn valid_journal_path(p: &str) -> bool {
    installed::valid_path(p)
}

/// Check the loaded journal is self-consistent enough to act on.
fn check(path: &Path, j: &Journal) -> Result<()> {
    if j.version != JOURNAL_VERSION {
        return Err(state_err(
            path,
            format!(
                "journal version {} is not {JOURNAL_VERSION} (written by another arena?)",
                j.version
            ),
        ));
    }
    if j.op != "merge" && j.op != "remove" {
        return Err(state_err(path, format!("unknown journal op {:?}", j.op)));
    }
    let mut lists: Vec<(&str, &[String])> = vec![("to_remove", &j.to_remove), ("cleanup", &j.cleanup)];
    for (name, list) in lists.drain(..) {
        for p in list {
            if !valid_journal_path(p) {
                return Err(state_err(path, format!("{name} path {p:?} is not a safe relative path")));
            }
        }
    }
    for d in j.dirs.iter().map(|d| (&d.src, &d.dst)).chain(j.sidecars.iter().map(|d| (&d.src, &d.dst))) {
        if !valid_journal_path(d.0) || !valid_journal_path(d.1) {
            return Err(state_err(path, format!("plan path {:?}/{:?} is not safe", d.0, d.1)));
        }
    }
    for f in &j.files {
        if !valid_journal_path(&f.dst) || !valid_journal_path(&f.src) {
            return Err(state_err(path, format!("plan path {:?}/{:?} is not safe", f.src, f.dst)));
        }
    }
    if let Some(s) = &j.stage {
        if !valid_journal_path(s) {
            return Err(state_err(path, format!("stage {s:?} is not a safe relative path")));
        }
    }
    if j.op == "merge" && j.record.is_none() {
        return Err(state_err(path, "merge journal carries no record"));
    }
    if let Some(r) = &j.record {
        if r.cp != j.cp {
            return Err(state_err(path, format!("journal cp {} does not match its record {}", j.cp, r.cp)));
        }
    }
    Ok(())
}

/// Read the journal, if one is outstanding.
pub fn load(root: &Path) -> Result<Option<Journal>> {
    let path = journal_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_at(&path, e)),
    };
    let j: Journal = serde_json::from_str(&text)
        .map_err(|e| state_err(&path, format!("not a valid journal: {e}")))?;
    check(&path, &j)?;
    Ok(Some(j))
}

/// Write the journal durably (atomic temp + fsync + rename + dir fsync).
pub fn write(root: &Path, j: &Journal) -> Result<()> {
    let path = journal_path(root);
    let mut text = serde_json::to_string_pretty(j)
        .map_err(|e| state_err(&path, format!("cannot serialise journal: {e}")))?;
    text.push('\n');
    write_atomic(&path, text.as_bytes()).map_err(|e| io_at(&path, e))
}

/// Remove the journal (operation complete).
pub fn clear(root: &Path) -> Result<()> {
    let path = journal_path(root);
    match fs::remove_file(&path) {
        Ok(()) => {
            if let Some(dir) = path.parent() {
                let _ = sync_dir(dir);
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_at(&path, e)),
    }
}

/// Sweep leftovers that no journal covers: staging trees under
/// `var/lib/arena/tmp` and half-written record temp files. Returns how many
/// entries were removed. Only call while holding the state lock.
pub fn sweep(root: &Path) -> Result<usize> {
    let mut n = 0usize;
    let tmp = root.join(STATE_DIR).join("tmp");
    match fs::read_dir(&tmp) {
        Ok(rd) => {
            for ent in rd {
                let ent = ent.map_err(|e| io_at(&tmp, e))?;
                let p = ent.path();
                let md = fs::symlink_metadata(&p).map_err(|e| io_at(&p, e))?;
                if md.file_type().is_dir() {
                    fs::remove_dir_all(&p).map_err(|e| io_at(&p, e))?;
                } else {
                    fs::remove_file(&p).map_err(|e| io_at(&p, e))?;
                }
                n += 1;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_at(&tmp, e)),
    }
    // Half-written record temp files: `installed/<cat>/.<name>.tmp-<pid>`.
    let inst = root.join(INSTALLED_DIR);
    if let Ok(cats) = fs::read_dir(&inst) {
        for cat in cats.flatten() {
            let cpath = cat.path();
            if !cpath.is_dir() {
                continue;
            }
            if let Ok(entries) = fs::read_dir(&cpath) {
                for ent in entries.flatten() {
                    let name = ent.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with('.') && name.contains(".tmp-") {
                        fs::remove_file(ent.path()).map_err(|e| io_at(&ent.path(), e))?;
                        n += 1;
                    }
                }
            }
        }
    }
    Ok(n)
}

/// What applying a merge plan did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApplyCounts {
    pub removed: usize,
    pub dirs: usize,
    pub files: usize,
    pub sidecars: usize,
}

/// Apply the physical steps of a merge plan. Every step is idempotent: paths
/// in `to_remove` that are already gone are skipped, a directory that is
/// already there is left alone, a file whose staged copy is gone must already
/// be at its destination (it was renamed before a crash), a sidecar whose
/// staged source is gone must already be written.
pub fn apply(root: &Path, j: &Journal) -> Result<ApplyCounts> {
    let mut c = ApplyCounts::default();
    let stage = j.stage.as_ref().map(|s| rel_path(root, s));
    let need_stage = || -> Result<&Path> {
        stage.as_deref().ok_or_else(|| state_err(&journal_path(root), "merge journal has no stage"))
    };

    for p in &j.to_remove {
        if merge::remove_one(root, p)? {
            c.removed += 1;
        }
    }
    for d in &j.dirs {
        let full = rel_path(root, &d.dst);
        match fs::symlink_metadata(&full) {
            Ok(md) if md.file_type().is_dir() => {}
            Ok(_) => {
                return Err(merge::conflict(&d.dst, "expected a directory"))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&full).map_err(|e| io_at(&full, e))?;
                fs::set_permissions(&full, fs::Permissions::from_mode(d.mode))
                    .map_err(|e| io_at(&full, e))?;
                c.dirs += 1;
            }
            Err(e) => return Err(io_at(&full, e)),
        }
    }
    for f in &j.files {
        let dst = rel_path(root, &f.dst);
        let src = need_stage()?.join(&f.src);
        match fs::symlink_metadata(&src) {
            Ok(_) => {
                fs::rename(&src, &dst).map_err(|e| io_at(&dst, e))?;
                c.files += 1;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(&dst) {
                Ok(_) => {} // already moved before the crash
                Err(e2) if e2.kind() == io::ErrorKind::NotFound => {
                    return Err(state_err(
                        &journal_path(root),
                        format!("staged file for /{} is missing; cannot complete the plan", f.dst),
                    ))
                }
                Err(e2) => return Err(io_at(&dst, e2)),
            },
            Err(e) => return Err(io_at(&src, e)),
        }
    }
    for s in &j.sidecars {
        let dst = rel_path(root, &s.dst);
        let src = need_stage()?.join(&s.src);
        match fs::symlink_metadata(&src) {
            Ok(_) => {
                fs::copy(&src, &dst).map_err(|e| io_at(&dst, e))?;
                fs::set_permissions(&dst, fs::Permissions::from_mode(s.mode))
                    .map_err(|e| io_at(&dst, e))?;
                c.sidecars += 1;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(&dst) {
                Ok(_) => {} // already written before the crash
                Err(e2) if e2.kind() == io::ErrorKind::NotFound => {
                    return Err(state_err(
                        &journal_path(root),
                        format!("staged conffile for /{} is missing; cannot complete the plan", s.dst),
                    ))
                }
                Err(e2) => return Err(io_at(&dst, e2)),
            },
            Err(e) => return Err(io_at(&src, e)),
        }
    }
    for p in &j.cleanup {
        let side = rel_path(root, &format!("{p}.nade-new"));
        if let Ok(md) = fs::symlink_metadata(&side) {
            if md.file_type().is_file() {
                fs::remove_file(&side).map_err(|e| io_at(&side, e))?;
            }
        }
    }
    Ok(c)
}

/// Complete an interrupted operation, if there is one, then sweep leftovers.
/// Call while holding the state lock. Returns what was recovered, or `None`
/// when there was no journal (after sweeping).
pub fn recover(root: &Path, booted: Option<&str>) -> Result<Option<RecoveryReport>> {
    let Some(j) = load(root)? else {
        sweep(root)?;
        return Ok(None);
    };
    let rc = match j.op.as_str() {
        "merge" => {
            let c = apply(root, &j)?;
            // Paths taken from another package: strike them from its record.
            for (other_cp, paths) in &j.taken {
                if let Some(mut other) = installed::get(root, other_cp)? {
                    let before = other.owned.len();
                    other.owned.retain(|p| !paths.contains(p));
                    if other.owned.len() != before {
                        installed::put(root, &other)?;
                    }
                }
            }
            let record = j
                .record
                .as_ref()
                .ok_or_else(|| state_err(&journal_path(root), "merge journal carries no record"))?;
            installed::put(root, record)?;
            let triggers = merge::run_triggers(root, booted, &j.kvers);
            if let Some(stage) = &j.stage {
                let dir = rel_path(root, stage);
                if dir.exists() {
                    let _ = fs::remove_dir_all(&dir);
                }
            }
            RecoveryReport {
                op: "merge".into(),
                cp: j.cp.clone(),
                atom: j.atom.clone(),
                removed: c.removed,
                placed: c.dirs + c.files + c.sidecars,
                triggers,
            }
        }
        "remove" => {
            let mut removed = 0usize;
            for p in &j.to_remove {
                if merge::remove_one(root, p)? {
                    removed += 1;
                }
            }
            installed::delete(root, &j.cp)?;
            let triggers = merge::run_triggers(root, booted, &j.kvers);
            // Directories that were kept because things were still in them get
            // their second chance now that the triggers ran.
            for p in &j.to_remove {
                let full = rel_path(root, p);
                if let Ok(md) = fs::symlink_metadata(&full) {
                    if md.file_type().is_dir() && fs::remove_dir(&full).is_ok() {
                        removed += 1;
                    }
                }
            }
            RecoveryReport {
                op: "remove".into(),
                cp: j.cp.clone(),
                atom: j.atom.clone(),
                removed,
                placed: 0,
                triggers,
            }
        }
        other => return Err(state_err(&journal_path(root), format!("unknown journal op {other:?}"))),
    };
    clear(root)?;
    sweep(root)?;
    Ok(Some(rc))
}

use std::os::unix::fs::PermissionsExt;
