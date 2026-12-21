// SPDX-License-Identifier: GPL-2.0-or-later
//! The installed-state database: one JSON record per installed package under
//! `<root>/var/lib/arena/installed/<category>/<package>.json`.
//!
//! Written only by arena (the merge and remove paths, [`crate::merge`]). A record
//! says what is installed, where it came from, and exactly which paths it owns.
//! Paths are root-relative, `/`-separated, and as they landed in the root (after
//! any in-root symlink was resolved) — so a removal deletes exactly what the
//! merge put down.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use grin::{Kernel, Origin, Role};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Root-relative directory of arena's own state.
pub const STATE_DIR: &str = "var/lib/arena";
/// Root-relative directory holding one record per installed package.
pub const INSTALLED_DIR: &str = "var/lib/arena/installed";

/// A path a package replaced that it did not own before (`arena build --override`):
/// unowned on disk (`from` absent), or owned by another package (`from` = its cp,
/// whose record no longer lists the path).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Displaced {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// What the installed state knows about one package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// The exact atom, e.g. `=sci-ml/ggml-1.2.3` (`-rN` when the revision is not 0).
    pub atom: String,
    /// `cat/pkg`.
    pub cp: String,
    pub version: String,
    #[serde(default)]
    pub revision: u32,
    pub slot: String,
    #[serde(default)]
    pub subslot: String,
    pub role: Role,
    pub origin: Origin,
    /// BLAKE3 of every byte before the signature trailer: the nade's identity.
    pub nade_id: String,
    /// BLAKE3 of the loadout the build was rendered from; omitted when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout: Option<String>,
    /// Present when the nade was kernel-related (kernel, headers, module).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<Kernel>,
    /// RFC 3339 UTC: when the record was written.
    pub installed_at: String,
    /// Every path the package owns, root-relative, `/`-separated, sorted bytewise.
    /// Directories are included; a directory may be owned by several packages.
    pub owned: Vec<String>,
    /// What this package displaced when it was merged with `--override`; omitted
    /// when nothing was. Sorted by path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overridden: Vec<Displaced>,
    /// The package's conffiles: root-relative path → BLAKE3 (64 lowercase hex) of
    /// the content the package shipped for it. Omitted when the package declares
    /// no conffiles. A key is always one of `owned`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conffiles: BTreeMap<String, String>,
    /// The package's alternative links from its manifest, as declared. Omitted when
    /// empty. `alternatives` reads these to (re)choose `/etc/alternatives` links.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<grin::manifest::Alternative>,
    /// The package's `deps` from its manifest, verbatim: the remove path uses
    /// them to find what would break if this package went. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<String>,
    /// The package's `provides` from its manifest, verbatim (virtuals, SONAMEs).
    /// Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<String>,
}

/// `cat/pkg`: exactly two components, non-empty, not `.` or `..`, made of
/// `[A-Za-z0-9+_.-]`.
pub fn valid_cp(cp: &str) -> bool {
    let mut it = cp.split('/');
    let (Some(cat), Some(pkg), None) = (it.next(), it.next(), it.next()) else {
        return false;
    };
    [cat, pkg].iter().all(|c| {
        !c.is_empty()
            && *c != "."
            && *c != ".."
            && c.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'_' | b'.' | b'-'))
    })
}

/// A safe root-relative path: non-empty, no NUL, not absolute, no empty, `.` or
/// `..` component.
pub fn valid_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\0')
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

fn io_at(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn state_err(path: &Path, reason: impl Into<String>) -> Error {
    Error::State {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

/// `<root>/var/lib/arena/installed`.
pub fn installed_dir(root: &Path) -> PathBuf {
    root.join(INSTALLED_DIR)
}

/// Where the record of `cp` lives: `installed/<category>/<package>.json`.
pub fn record_path(root: &Path, cp: &str) -> Result<PathBuf> {
    if !valid_cp(cp) {
        return Err(state_err(
            &installed_dir(root),
            format!("{cp:?} is not a cat/pkg name"),
        ));
    }
    let (cat, pkg) = cp.split_once('/').expect("valid_cp has one slash");
    Ok(installed_dir(root).join(cat).join(format!("{pkg}.json")))
}

/// Parse and check one record read from `path`. `expect_cp` is the cp the file
/// name claims to be.
fn parse_record(path: &Path, text: &str) -> Result<Record> {
    let rec: Record = serde_json::from_str(text)
        .map_err(|e| state_err(path, format!("not a valid record: {e}")))?;
    if !valid_cp(&rec.cp) {
        return Err(state_err(path, format!("{:?} is not a cat/pkg name", rec.cp)));
    }
    for p in &rec.owned {
        if !valid_path(p) {
            return Err(state_err(path, format!("owned path {p:?} is not a safe relative path")));
        }
    }
    if rec.owned.windows(2).any(|w| w[0] >= w[1]) {
        return Err(state_err(path, "owned paths are not sorted and unique"));
    }
    for (p, h) in &rec.conffiles {
        if !grin::manifest::is_conffile_path(p) {
            return Err(state_err(
                path,
                format!("conffile {p:?} is not an etc/ file path"),
            ));
        }
        if rec.owned.binary_search_by(|x| x.as_str().cmp(p.as_str())).is_err() {
            return Err(state_err(
                path,
                format!("conffile {p:?} is not one of the package's owned paths"),
            ));
        }
        if !grin::is_hex_hash(h) {
            return Err(state_err(
                path,
                format!("conffile {p:?} hash is not 64 lowercase hex digits"),
            ));
        }
    }
    if !rec.alternatives.is_empty() {
        grin::manifest::validate_alternatives(&rec.alternatives)
            .map_err(|e| state_err(path, format!("alternatives: {e}")))?;
    }
    for d in &rec.overridden {
        if !valid_path(&d.path) {
            return Err(state_err(
                path,
                format!("overridden path {:?} is not a safe relative path", d.path),
            ));
        }
        if let Some(from) = &d.from {
            if !valid_cp(from) {
                return Err(state_err(
                    path,
                    format!("overridden path {:?} names {from:?}, not a cat/pkg", d.path),
                ));
            }
        }
    }
    Ok(rec)
}

fn read_record_file(path: &Path, cp: &str) -> Result<Record> {
    let text =
        fs::read_to_string(path).map_err(|e| io_at(path, e))?;
    let rec = parse_record(path, &text)?;
    if rec.cp != cp {
        return Err(state_err(
            path,
            format!("record is for {} but the file name says {cp}", rec.cp),
        ));
    }
    Ok(rec)
}

/// The record of `cp`, if installed.
pub fn get(root: &Path, cp: &str) -> Result<Option<Record>> {
    let path = record_path(root, cp)?;
    match fs::read_to_string(&path) {
        Ok(text) => {
            let rec = parse_record(&path, &text)?;
            if rec.cp != cp {
                return Err(state_err(
                    &path,
                    format!("record is for {} but the file name says {cp}", rec.cp),
                ));
            }
            Ok(Some(rec))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_at(&path, e)),
    }
}

/// Every installed record, sorted by cp. A missing database is an empty one.
pub fn list(root: &Path) -> Result<Vec<Record>> {
    let dir = installed_dir(root);
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_at(&dir, e)),
    };
    let mut out = Vec::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| io_at(&dir, e))?;
        paths.push(ent.path());
    }
    paths.sort();
    for cat in paths {
        let md = fs::symlink_metadata(&cat).map_err(|e| io_at(&cat, e))?;
        if !md.file_type().is_dir() {
            return Err(state_err(&cat, "not a category directory"));
        }
        let cat_name = cat
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| state_err(&cat, "non-UTF-8 category name"))?
            .to_string();
        let rd = fs::read_dir(&cat).map_err(|e| io_at(&cat, e))?;
        for ent in rd {
            let ent = ent.map_err(|e| io_at(&cat, e))?;
            let name = ent.file_name();
            let Some(name) = name.to_str() else {
                return Err(state_err(&ent.path(), "non-UTF-8 record name"));
            };
            if name.starts_with('.') || !name.ends_with(".json") {
                continue;
            }
            let pkg = &name[..name.len() - ".json".len()];
            let cp = format!("{cat_name}/{pkg}");
            let rec = read_record_file(&ent.path(), &cp)?;
            out.push(rec);
        }
    }
    out.sort_by(|a, b| a.cp.cmp(&b.cp));
    Ok(out)
}

/// Write the record of `rec.cp` atomically (temp file in the same directory,
/// then rename).
pub fn put(root: &Path, rec: &Record) -> Result<()> {
    let path = record_path(root, &rec.cp)?;
    let dir = path.parent().expect("record path has a parent");
    fs::create_dir_all(dir).map_err(|e| io_at(dir, e))?;
    let mut text = serde_json::to_string_pretty(rec)
        .map_err(|e| state_err(&path, format!("cannot serialise: {e}")))?;
    text.push('\n');
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("record");
    let tmp = dir.join(format!(".{stem}.tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp).map_err(|e| io_at(&tmp, e))?;
        f.write_all(text.as_bytes()).map_err(|e| io_at(&tmp, e))?;
        f.sync_all().map_err(|e| io_at(&tmp, e))?;
    }
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io_at(&path, e)
    })?;
    // Make the rename durable too (ignored where directories cannot be fsynced).
    if let Ok(f) = fs::File::open(dir) {
        let _ = f.sync_all();
    }
    Ok(())
}

/// Delete the record of `cp`, returning it. A no-op (Ok(None)) when there is none.
/// An emptied category directory is removed too.
pub fn delete(root: &Path, cp: &str) -> Result<Option<Record>> {
    let path = record_path(root, cp)?;
    let existing = get(root, cp)?;
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_at(&path, e)),
    }
    if let Some(dir) = path.parent() {
        // Only succeeds when the category directory is empty.
        let _ = fs::remove_dir(dir);
    }
    Ok(existing)
}
