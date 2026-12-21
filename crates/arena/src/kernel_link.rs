// SPDX-License-Identifier: GPL-2.0-or-later
//! The active kernel link — `/usr/src/linux`.
//!
//! `/usr/src/linux` is arena's symlink to one installed headers tree,
//! `usr/src/linux-headers-<kver>` (relative target `linux-headers-<kver>`).
//! No package install creates or moves it: arena refreshes it at boot, after any
//! kernel or headers nade is merged or removed, and when the user sets an
//! override.
//!
//! - No override recorded: the link follows the **running** kernel
//!   (`/proc/sys/kernel/osrelease`, `uname -r`). Booting another installed kernel
//!   moves the link the next time it is refreshed; nothing is stored.
//! - Override recorded (`var/lib/arena/kernel.link`, one `<kver>` line): the link
//!   points at that kernel's headers tree — building against a kernel that is not
//!   running, or preparing the next kernel from source. Cleared with
//!   `arena kernel use --booted`.
//! - Nothing installed to point at: the link is absent and the report says why
//!   ([`Wanted::NoBootedHeaders`] — the booted kernel's headers are not installed;
//!   [`Wanted::StaleOverride`] — the override names a kernel with no headers).
//!
//! Every path is taken relative to a root, so the same code runs against `/` and
//! against a staging root in tests.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Root-relative directory holding the headers trees and the link.
pub const SRC_DIR: &str = "usr/src";
/// Root-relative path of the link itself.
pub const LINK: &str = "usr/src/linux";
/// Prefix of a headers tree directory: `linux-headers-<kver>`.
pub const HEADERS_PREFIX: &str = "linux-headers-";
/// Root-relative directory whose `<kver>` subdirectories mark installed kernels.
pub const MODULES_DIR: &str = "lib/modules";
/// Root-relative file holding the override (one `<kver>` line + newline).
pub const OVERRIDE_FILE: &str = "var/lib/arena/kernel.link";
/// Where the running kernel's release string comes from.
pub const OSRELEASE: &str = "/proc/sys/kernel/osrelease";

fn io_at(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// The running kernel's release string, trimmed (`uname -r`).
pub fn read_osrelease() -> Result<String> {
    let p = Path::new(OSRELEASE);
    let s = fs::read_to_string(p).map_err(|e| io_at(p, e))?;
    let k = s.trim_end_matches(['\n', '\r']).to_string();
    if !plain_name(&k) {
        return Err(Error::KernelLink(format!(
            "{OSRELEASE}: {k:?} is not a kernel release string"
        )));
    }
    Ok(k)
}

/// A safe single path component: non-empty, not `.` or `..`, no `/`, no ASCII
/// whitespace or control characters.
fn plain_name(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes().all(|c| c > b' ' && c != 0x7f && c != b'/')
}

/// A kernel release string as fragtoo names it: `<upstream>-fragtoo.<abi8>` —
/// the upstream part non-empty, starting with an alphanumeric, made of
/// `[A-Za-z0-9._+-]`; the suffix exactly `-fragtoo.` and 8 lowercase hex digits.
/// (E.g. `6.16.1-fragtoo.1a2b3c4d`.)
pub fn is_kver(s: &str) -> bool {
    let Some(at) = s.rfind("-fragtoo.") else {
        return false;
    };
    let upstream = &s[..at];
    let abi8 = &s[at + "-fragtoo.".len()..];
    let ub = upstream.as_bytes();
    !ub.is_empty()
        && ub[0].is_ascii_alphanumeric()
        && ub.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'+' | b'-'))
        && abi8.len() == 8
        && abi8.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// Root-relative path of one kernel's headers tree: `usr/src/linux-headers-<kver>`.
pub fn headers_dir(root: &Path, kver: &str) -> PathBuf {
    root.join(SRC_DIR).join(format!("{HEADERS_PREFIX}{kver}"))
}

/// True when `usr/src/linux-headers-<kver>` is a real directory (a symlink there
/// does not count — a headers tree is installed as itself).
fn headers_installed(root: &Path, kver: &str) -> bool {
    fs::symlink_metadata(headers_dir(root, kver))
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false)
}

/// Where the desired link target comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Booted,
    Override,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Booted => "booted",
            Source::Override => "override",
        }
    }
}

/// What `/usr/src/linux` should point at, given the installed headers and the
/// recorded override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// Link → `linux-headers-<kver>`: the booted kernel's headers are installed.
    Booted(String),
    /// Link → `linux-headers-<kver>`: an override names it.
    Override(String),
    /// The booted kernel's headers are not installed and there is no override:
    /// there is nothing to link.
    NoBootedHeaders(String),
    /// An override names a kernel whose headers are not installed: the link stays
    /// absent and the override is kept (the choice is not silently dropped).
    StaleOverride(String),
}

impl Wanted {
    /// The `<kver>` the link should point at, when there is one.
    pub fn link_kver(&self) -> Option<&str> {
        match self {
            Wanted::Booted(k) | Wanted::Override(k) => Some(k),
            Wanted::NoBootedHeaders(_) | Wanted::StaleOverride(_) => None,
        }
    }

    /// `Booted` / `Override` when linked, `None` when not.
    pub fn source(&self) -> Option<Source> {
        match self {
            Wanted::Booted(_) => Some(Source::Booted),
            Wanted::Override(_) => Some(Source::Override),
            _ => None,
        }
    }

    /// The relative symlink target: `linux-headers-<kver>`.
    pub fn link_target(&self) -> Option<String> {
        self.link_kver().map(|k| format!("{HEADERS_PREFIX}{k}"))
    }
}

/// What `/usr/src/linux` is right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// Nothing at `usr/src/linux`.
    Absent,
    /// A symlink whose target is `linux-headers-<kver>` (this kver).
    Linked(String),
    /// A symlink with some other target (absolute, dangling, unrelated).
    Other(String),
    /// Something is at `usr/src/linux` that is not a symlink — never touched.
    NotASymlink,
}

/// Read the current state of `/usr/src/linux` under `root`.
pub fn link_state(root: &Path) -> Result<LinkState> {
    let p = root.join(LINK);
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(LinkState::Absent),
        Err(e) => Err(io_at(&p, e)),
        Ok(md) if md.file_type().is_symlink() => {
            let t = fs::read_link(&p).map_err(|e| io_at(&p, e))?;
            let s = t.to_string_lossy().into_owned();
            match s.strip_prefix(HEADERS_PREFIX) {
                Some(k) if plain_name(k) => Ok(LinkState::Linked(k.to_string())),
                _ => Ok(LinkState::Other(s)),
            }
        }
        Ok(_) => Ok(LinkState::NotASymlink),
    }
}

/// The recorded override, if any (`var/lib/arena/kernel.link`).
pub fn override_kver(root: &Path) -> Result<Option<String>> {
    let p = root.join(OVERRIDE_FILE);
    let text = match fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_at(&p, e)),
    };
    let line = text.strip_suffix('\n').unwrap_or(&text);
    if !is_kver(line) {
        return Err(Error::KernelLink(format!(
            "/{OVERRIDE_FILE}: {:?} is not a kernel release (<upstream>-fragtoo.<8 hex>)",
            text.trim_end()
        )));
    }
    Ok(Some(line.to_string()))
}

fn write_override(root: &Path, kver: &str) -> Result<()> {
    let p = root.join(OVERRIDE_FILE);
    let dir = p.parent().expect("OVERRIDE_FILE has a parent");
    fs::create_dir_all(dir).map_err(|e| io_at(dir, e))?;
    let tmp = dir.join(format!(".kernel.link.tmp.{}", std::process::id()));
    fs::write(&tmp, format!("{kver}\n")).map_err(|e| io_at(&tmp, e))?;
    fs::rename(&tmp, &p).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io_at(&p, e)
    })
}

/// Point the override at `kver` — its headers tree must be installed
/// (`usr/src/linux-headers-<kver>` a real directory). Records the choice only;
/// run [`refresh`] to move the link.
pub fn set_override(root: &Path, kver: &str) -> Result<()> {
    if !is_kver(kver) {
        return Err(Error::KernelLink(format!(
            "{kver:?} is not a kernel release (<upstream>-fragtoo.<8 hex>)"
        )));
    }
    if !headers_installed(root, kver) {
        return Err(Error::KernelLink(format!(
            "no headers installed for {kver}: /{SRC_DIR}/{HEADERS_PREFIX}{kver} is not a directory"
        )));
    }
    write_override(root, kver)
}

/// Drop the override: the link follows the booted kernel again. Succeeds when
/// there was none.
pub fn clear_override(root: &Path) -> Result<()> {
    let p = root.join(OVERRIDE_FILE);
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_at(&p, e)),
    }
}

/// What the link should be, from the override (if any) and the booted kernel.
pub fn wanted(root: &Path, booted: &str) -> Result<Wanted> {
    if !plain_name(booted) {
        return Err(Error::KernelLink(format!(
            "booted kernel {booted:?} is not a kernel release string"
        )));
    }
    if let Some(k) = override_kver(root)? {
        return Ok(if headers_installed(root, &k) {
            Wanted::Override(k)
        } else {
            Wanted::StaleOverride(k)
        });
    }
    Ok(if headers_installed(root, booted) {
        Wanted::Booted(booted.to_string())
    } else {
        Wanted::NoBootedHeaders(booted.to_string())
    })
}

/// What [`refresh`] found and did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// What the link should be.
    pub wanted: Wanted,
    /// The link's state before this call.
    pub before: LinkState,
    /// The link's state after this call.
    pub after: LinkState,
    /// True when the symlink was created, retargeted or removed.
    pub changed: bool,
}

/// Put `/usr/src/linux` in its wanted state for the booted kernel.
///
/// Idempotent: when the link already is what it should be nothing is written
/// (`changed: false`). A symlink is replaced atomically (temporary name in
/// `usr/src`, then `rename`); a non-symlink at `usr/src/linux` is never replaced —
/// that is an error when the link should be created, and left alone otherwise.
/// When there is nothing to link (booted headers missing, or a stale override)
/// any symlink there is removed.
pub fn refresh(root: &Path, booted: &str) -> Result<Report> {
    let wanted = wanted(root, booted)?;
    let before = link_state(root)?;
    let link = root.join(LINK);
    let want = wanted.link_target();
    let mut changed = false;

    match want {
        Some(target) => {
            let kver = wanted.link_kver().expect("a target names a kver");
            if before == LinkState::Linked(kver.to_string()) {
                // already right
            } else if before == LinkState::NotASymlink {
                return Err(Error::KernelLink(format!(
                    "/{LINK} exists and is not a symlink; not replacing it"
                )));
            } else {
                let dir = root.join(SRC_DIR);
                let tmp = dir.join(format!(".linux.tmp.{}", std::process::id()));
                if fs::symlink_metadata(&tmp).is_ok() {
                    let _ = fs::remove_file(&tmp);
                }
                symlink(&target, &tmp).map_err(|e| io_at(&tmp, e))?;
                fs::rename(&tmp, &link).map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    io_at(&link, e)
                })?;
                changed = true;
            }
        }
        None => match before {
            LinkState::Linked(_) | LinkState::Other(_) => {
                fs::remove_file(&link).map_err(|e| io_at(&link, e))?;
                changed = true;
            }
            LinkState::Absent | LinkState::NotASymlink => {}
        },
    }

    let after = link_state(root)?;
    Ok(Report {
        wanted,
        before,
        after,
        changed,
    })
}

/// One kernel found installed under `root`: by its headers tree
/// (`usr/src/linux-headers-<kver>`) and/or its module tree (`lib/modules/<kver>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledKernel {
    pub kver: String,
    /// `usr/src/linux-headers-<kver>` is a real directory.
    pub headers: bool,
    /// `lib/modules/<kver>` is a real directory.
    pub modules: bool,
    /// This is the running kernel.
    pub booted: bool,
    /// `/usr/src/linux` is a symlink to `linux-headers-<kver>` right now.
    pub linked: bool,
}

/// List the kernels installed under `root`, sorted by `<kver>`.
pub fn installed(root: &Path, booted: Option<&str>) -> Result<Vec<InstalledKernel>> {
    let mut headers: BTreeSet<String> = BTreeSet::new();
    let mut modules: BTreeSet<String> = BTreeSet::new();

    let src = root.join(SRC_DIR);
    match fs::read_dir(&src) {
        Ok(rd) => {
            for entry in rd {
                let entry = entry.map_err(|e| io_at(&src, e))?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let Some(kver) = name.strip_prefix(HEADERS_PREFIX) else { continue };
                if plain_name(kver)
                    && fs::symlink_metadata(entry.path())
                        .map(|m| m.file_type().is_dir())
                        .unwrap_or(false)
                {
                    headers.insert(kver.to_string());
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_at(&src, e)),
    }

    let mods = root.join(MODULES_DIR);
    match fs::read_dir(&mods) {
        Ok(rd) => {
            for entry in rd {
                let entry = entry.map_err(|e| io_at(&mods, e))?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                if plain_name(name)
                    && fs::symlink_metadata(entry.path())
                        .map(|m| m.file_type().is_dir())
                        .unwrap_or(false)
                {
                    modules.insert(name.to_string());
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_at(&mods, e)),
    }

    let link = link_state(root)?;
    let linked: Option<&str> = match &link {
        LinkState::Linked(k) => Some(k.as_str()),
        _ => None,
    };

    let all: BTreeSet<&String> = headers.iter().chain(modules.iter()).collect();
    Ok(all
        .into_iter()
        .map(|k| InstalledKernel {
            kver: k.clone(),
            headers: headers.contains(k),
            modules: modules.contains(k),
            booted: booted == Some(k.as_str()),
            linked: linked == Some(k.as_str()),
        })
        .collect())
}

/// Everything `arena kernel` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub booted: String,
    pub override_kver: Option<String>,
    pub wanted: Wanted,
    pub link: LinkState,
    pub kernels: Vec<InstalledKernel>,
}

/// Read the whole kernel-link picture without changing anything.
pub fn status(root: &Path, booted: &str) -> Result<Status> {
    Ok(Status {
        booted: booted.to_string(),
        override_kver: override_kver(root)?,
        wanted: wanted(root, booted)?,
        link: link_state(root)?,
        kernels: installed(root, Some(booted))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kver_shape() {
        assert!(is_kver("6.16.1-fragtoo.1a2b3c4d"));
        assert!(is_kver("6.12-rc1-fragtoo.00000000"));
        assert!(is_kver("6.16.1+fragtoo-fragtoo.abcdef01"));
        for bad in [
            "",
            "6.16.1",
            "6.16.1-fragtoo",
            "6.16.1-fragtoo.",
            "6.16.1-fragtoo.1a2b3c4",     // 7 hex
            "6.16.1-fragtoo.1a2b3c4de",   // 9 hex
            "6.16.1-fragtoo.1A2B3C4D",    // uppercase hex
            "6.16.1-fragtoo.1a2b3c4g",    // not hex
            "-fragtoo.1a2b3c4d",          // empty upstream
            ".16-fragtoo.1a2b3c4d",       // upstream starts with '.'
            "6.16.1 /x-fragtoo.1a2b3c4d", // space + slash
            "6.16.1-x/../-fragtoo.1a2b3c4d",
            "../6.16.1-fragtoo.1a2b3c4d",
        ] {
            assert!(!is_kver(bad), "{bad:?}");
        }
    }

    #[test]
    fn plain_names() {
        assert!(plain_name("6.16.1-fragtoo.1a2b3c4d"));
        assert!(plain_name("gentoo-sources"));
        for bad in ["", ".", "..", "a/b", "a b", "a\tb", "a\u{7f}b", "a\u{0}b"] {
            assert!(!plain_name(bad), "{bad:?}");
        }
    }
}
