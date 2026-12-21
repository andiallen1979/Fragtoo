// SPDX-License-Identifier: GPL-2.0-or-later
//! The `alternatives` trigger: Debian `update-alternatives` behaviour over
//! `/etc/alternatives`.
//!
//! An installed package that declares `alternatives` offers a candidate for a named
//! group (`editor`): its generic `link` (`usr/bin/editor`) is reached through
//! `/etc/alternatives/<name>`, which points at the chosen candidate `path`. The
//! winner is the installed candidate with the highest `priority` (ties: the
//! lexicographically lower `path`, then the lower package name). A slave follows its
//! master: `/etc/alternatives/<slave.name>` and `<slave.link>` move with it.
//!
//! `apply(root)` recomputes every group from the installed records and makes the
//! filesystem match: it creates or retargets symlinks (with relative targets, so a
//! root is relocatable) and removes the links of a group no installed package offers
//! any more. `/var/lib/arena/alternatives.json` remembers the links last applied, so
//! a group that disappears with its package takes its links with it.
//!
//! Not yet: an explicit admin choice (`update-alternatives --config`); the highest
//! priority wins.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::installed;
use crate::journal;

/// `/etc/alternatives`, root-relative: the chosen target of every group.
pub const ALT_DIR: &str = "etc/alternatives";
/// Where the last applied links are remembered.
pub const STATE_FILE: &str = "var/lib/arena/alternatives.json";
pub const STATE_VERSION: u32 = 1;

/// One slave link of the chosen candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChosenSlave {
    pub name: String,
    pub link: String,
    pub path: String,
}

/// One alternative group in effect and what was chosen for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    /// The group name (`editor`).
    pub name: String,
    /// The package that won the group.
    pub cp: String,
    /// The generic link (`usr/bin/editor`), root-relative.
    pub link: String,
    /// The chosen candidate path (`usr/bin/vim`), root-relative.
    pub path: String,
    pub priority: i32,
    pub slaves: Vec<ChosenSlave>,
}

/// What one `alternatives` trigger run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Number of groups in effect.
    pub groups: usize,
    /// The chosen candidate of every group, sorted by group name.
    pub chosen: Vec<Chosen>,
    /// Number of symlinks the groups want (groups, links, slaves both halves).
    pub links: usize,
    /// Link paths created or retargeted (root-relative).
    pub changed: Vec<String>,
    /// Link paths withdrawn (root-relative).
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
}

/// The on-disk state: the links the last run applied, link path → symlink target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u32,
    #[serde(default)]
    links: BTreeMap<String, String>,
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

/// The path of the state file.
pub fn state_path(root: &Path) -> PathBuf {
    root.join(STATE_FILE)
}

/// Relative symlink target from a link at root-relative `link` to root-relative
/// `target`: `rel_target("usr/bin/editor", "etc/alternatives/editor")` is
/// `../../etc/alternatives/editor`.
pub(crate) fn rel_target(link: &str, target: &str) -> String {
    let dir: Vec<&str> = match link.rfind('/') {
        Some(i) => link[..i].split('/').collect(),
        None => Vec::new(),
    };
    let tgt: Vec<&str> = target.split('/').collect();
    let mut common = 0usize;
    while common < dir.len() && common + 1 < tgt.len() && dir[common] == tgt[common] {
        common += 1;
    }
    let mut parts: Vec<&str> = Vec::new();
    for _ in common..dir.len() {
        parts.push("..");
    }
    parts.extend_from_slice(&tgt[common..]);
    parts.join("/")
}

fn load_state(root: &Path) -> Result<BTreeMap<String, String>> {
    let path = state_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(io_at(&path, e)),
    };
    let st: State = serde_json::from_str(&text)
        .map_err(|e| state_err(&path, format!("not a valid alternatives state: {e}")))?;
    if st.version != STATE_VERSION {
        return Err(state_err(
            &path,
            format!("alternatives state version {} (this arena reads {STATE_VERSION})", st.version),
        ));
    }
    for (link, target) in &st.links {
        if !grin::is_safe_rel_path(link) || target.is_empty() {
            return Err(state_err(&path, format!("unsafe link entry {link:?}")));
        }
    }
    Ok(st.links)
}

fn save_state(root: &Path, links: &BTreeMap<String, String>) -> Result<()> {
    let path = state_path(root);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| io_at(dir, e))?;
    }
    let mut text = serde_json::to_string_pretty(&State {
        version: STATE_VERSION,
        links: links.clone(),
    })
    .map_err(|e| state_err(&path, format!("cannot serialise: {e}")))?;
    text.push('\n');
    journal::write_atomic(&path, text.as_bytes()).map_err(|e| io_at(&path, e))
}

/// A candidate is `(cp, alternative)`; the better one has the higher priority,
/// then the lower path, then the lower package name.
fn better(a: &(String, grin::Alternative), b: &(String, grin::Alternative)) -> bool {
    let (ac, aa) = a;
    let (bc, ba) = b;
    if aa.priority != ba.priority {
        return aa.priority > ba.priority;
    }
    if aa.path != ba.path {
        return aa.path < ba.path;
    }
    ac < bc
}

fn want(
    desired: &mut BTreeMap<String, String>,
    warnings: &mut Vec<String>,
    link: &str,
    target: &str,
) {
    match desired.get(link) {
        Some(prev) if prev != target => warnings.push(format!(
            "alternatives: link /{link} is wanted twice ({prev} and {target}); kept {prev}"
        )),
        Some(_) => {}
        None => {
            desired.insert(link.to_string(), target.to_string());
        }
    }
}

/// Recompute every alternative group from the installed records and make the
/// filesystem match. Holds no lock of its own — callers hold the state lock.
pub fn apply(root: &Path) -> Result<Report> {
    let records = installed::list(root)?;
    let mut groups: BTreeMap<String, Vec<(String, grin::Alternative)>> = BTreeMap::new();
    for rec in &records {
        for a in &rec.alternatives {
            groups
                .entry(a.name.clone())
                .or_default()
                .push((rec.cp.clone(), a.clone()));
        }
    }

    let mut warnings: Vec<String> = Vec::new();
    let mut chosen: Vec<Chosen> = Vec::new();
    let mut desired: BTreeMap<String, String> = BTreeMap::new();

    for (name, cands) in &groups {
        let mut best = 0usize;
        for i in 1..cands.len() {
            if better(&cands[i], &cands[best]) {
                best = i;
            }
        }
        let (cp, a) = &cands[best];
        for (ocp, oa) in cands {
            if oa.link != a.link {
                warnings.push(format!(
                    "alternatives {name}: {ocp} declares link /{} but the group links /{}; ignored",
                    oa.link, a.link
                ));
            }
        }

        let master_alt = format!("{ALT_DIR}/{name}");
        want(
            &mut desired,
            &mut warnings,
            &master_alt,
            &rel_target(&master_alt, &a.path),
        );
        want(
            &mut desired,
            &mut warnings,
            &a.link,
            &rel_target(&a.link, &master_alt),
        );

        let mut slaves: Vec<ChosenSlave> = Vec::new();
        for sl in &a.slaves {
            let slave_alt = format!("{ALT_DIR}/{}", sl.name);
            want(
                &mut desired,
                &mut warnings,
                &slave_alt,
                &rel_target(&slave_alt, &sl.path),
            );
            want(
                &mut desired,
                &mut warnings,
                &sl.link,
                &rel_target(&sl.link, &slave_alt),
            );
            slaves.push(ChosenSlave {
                name: sl.name.clone(),
                link: sl.link.clone(),
                path: sl.path.clone(),
            });
        }
        chosen.push(Chosen {
            name: name.clone(),
            cp: cp.clone(),
            link: a.link.clone(),
            path: a.path.clone(),
            priority: a.priority,
            slaves,
        });
    }

    let old = load_state(root)?;

    let mut changed: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut applied: BTreeMap<String, String> = BTreeMap::new();

    // Withdraw the links of groups no installed package offers any more.
    for link in old.keys() {
        if desired.contains_key(link) {
            continue;
        }
        let full = root.join(link);
        match fs::symlink_metadata(&full) {
            Ok(md) if md.file_type().is_symlink() => {
                fs::remove_file(&full).map_err(|e| io_at(&full, e))?;
                removed.push(link.clone());
            }
            Ok(_) => warnings.push(format!(
                "alternatives: /{link} is no longer wanted but is not a symlink; left alone"
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_at(&full, e)),
        }
    }

    // Put the wanted links in place.
    for (link, target) in &desired {
        let full = root.join(link);
        match fs::symlink_metadata(&full) {
            Ok(md) if md.file_type().is_symlink() => {
                let cur = fs::read_link(&full).map_err(|e| io_at(&full, e))?;
                if cur == Path::new(target.as_str()) {
                    applied.insert(link.clone(), target.clone());
                    continue;
                }
                fs::remove_file(&full).map_err(|e| io_at(&full, e))?;
                symlink(target, &full).map_err(|e| io_at(&full, e))?;
                changed.push(link.clone());
                applied.insert(link.clone(), target.clone());
            }
            Ok(_) => warnings.push(format!(
                "alternatives: /{link} exists and is not a symlink; left alone"
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent).map_err(|e| io_at(parent, e))?;
                }
                symlink(target, &full).map_err(|e| io_at(&full, e))?;
                changed.push(link.clone());
                applied.insert(link.clone(), target.clone());
            }
            Err(e) => return Err(io_at(&full, e)),
        }
    }

    // Remember what is in effect (also when nothing is: the file then records
    // that there are no links, so the next run knows nothing is owed).
    if !applied.is_empty() || state_path(root).exists() {
        save_state(root, &applied)?;
    }

    Ok(Report {
        groups: chosen.len(),
        chosen,
        links: applied.len(),
        changed,
        removed,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_target_walks_out_of_the_linking_directory() {
        assert_eq!(
            rel_target("usr/bin/editor", "etc/alternatives/editor"),
            "../../etc/alternatives/editor"
        );
        assert_eq!(
            rel_target("etc/alternatives/editor", "usr/bin/vim"),
            "../../usr/bin/vim"
        );
        assert_eq!(
            rel_target("etc/alternatives/editor.1", "usr/share/man/man1/vim.1"),
            "../../usr/share/man/man1/vim.1"
        );
        assert_eq!(rel_target("top", "etc/alternatives/x"), "etc/alternatives/x");
    }

    #[test]
    fn better_prefers_priority_then_lower_path_then_lower_cp() {
        let alt = |p: i32, path: &str| grin::Alternative {
            name: "ed".into(),
            link: "usr/bin/ed".into(),
            path: path.into(),
            priority: p,
            slaves: vec![],
        };
        let a = ("app-misc/z".to_string(), alt(10, "usr/bin/z"));
        let b = ("app-misc/a".to_string(), alt(20, "usr/bin/b"));
        assert!(better(&b, &a));
        let c = ("app-misc/a".to_string(), alt(10, "usr/bin/a"));
        let d = ("app-misc/b".to_string(), alt(10, "usr/bin/b"));
        assert!(better(&c, &d));
        let e = ("app-misc/a".to_string(), alt(10, "usr/bin/same"));
        let f = ("app-misc/b".to_string(), alt(10, "usr/bin/same"));
        assert!(better(&e, &f));
        assert!(!better(&f, &e));
    }
}
