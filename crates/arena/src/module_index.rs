// SPDX-License-Identifier: GPL-2.0-or-later
//! The `module-index` trigger.
//!
//! One function, [`rewrite`], rewrites the four text index files in a kernel's module
//! directory (`/lib/modules/<kver>`): `modules.dep`, `modules.alias`, `modules.softdep`
//! and `modules.symbols`. It reads nothing but the module files themselves:
//!
//! - `.ko` is an ELF64 little-endian relocatable object; `.ko.zst` is one zstd frame
//!   wrapped around the same ELF.
//! - `depends=`, `alias=`, `softdep=` and `vermagic=` come from the ELF `.modinfo`
//!   section (NUL-separated `key=value` strings).
//! - Exported symbols come from the ELF `__ksymtab_strings` section (NUL-separated
//!   symbol names) — the same section kmod's `depmod` reads.
//!
//! It runs the same way in both places it is needed:
//!
//! - at build, once, over the kernel nade's staged in-tree modules (`kernel/**`);
//! - on a client, whenever a module nade is merged into or removed from
//!   `/lib/modules/<kver>/extra/**` — the `module-index` trigger.
//!
//! Nothing external runs: `depmod` is only something a human can run from `@kit`.
//!
//! File shapes follow kmod's `depmod` text output, with one deliberate difference:
//! `modules.dep` dependencies come from `depends=` (the graph recorded when the module
//! was built), not from re-resolving undefined symbols. Order is fixed: modules in
//! `modules.order` first (in that order), the rest sorted by path; a module's dependency
//! list is the transitive closure with each dependency before whatever depends on it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use crate::error::{Error, Result};

pub const DEP_FILE: &str = "modules.dep";
pub const ALIAS_FILE: &str = "modules.alias";
pub const SOFTDEP_FILE: &str = "modules.softdep";
pub const SYMBOLS_FILE: &str = "modules.symbols";

/// The four files [`rewrite`] writes, in this order.
pub const INDEX_FILES: [&str; 4] = [DEP_FILE, ALIAS_FILE, SOFTDEP_FILE, SYMBOLS_FILE];

/// The comment line kmod's depmod puts at the top of each of the three non-`.dep` files.
const ALIAS_HEADER: &str = "# Aliases extracted from modules themselves.\n";
const SOFTDEP_HEADER: &str = "# Soft dependencies extracted from modules themselves.\n";
const SYMBOLS_HEADER: &str = "# Aliases for symbols, used by symbol_request().\n";

/// One module file under the `<kver>` directory, as read from the file itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleInfo {
    /// Module name: file name up to the first `.`, with `-` replaced by `_`
    /// (`snd-hda-intel.ko.zst` → `snd_hda_intel`), the name `depends=` and `modprobe` use.
    pub name: String,
    /// Path relative to the `<kver>` directory, `/`-separated (`extra/zfs.ko.zst`).
    pub path: String,
    /// `depends=` names, comma-split, in the order the field lists them.
    pub depends: Vec<String>,
    /// `alias=` values, in file order.
    pub aliases: Vec<String>,
    /// `softdep=` values (`pre: …` / `post: …` as stored), in file order.
    pub softdeps: Vec<String>,
    /// Exported symbols from `__ksymtab_strings`, in section order.
    pub symbols: Vec<String>,
    /// `vermagic=` as stored in the module, trimmed; `None` when the module has none.
    pub vermagic: Option<String>,
}

/// A `depends=` name that names no module present under `<kver>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Unresolved {
    /// The module whose `depends=` names it.
    pub module: String,
    /// The name it names.
    pub dependency: String,
}

/// What [`build`] computes: the four files' complete text, without writing anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    /// Modules indexed, in index order.
    pub modules: usize,
    pub dep: String,
    pub alias: String,
    pub softdep: String,
    pub symbols: String,
    /// Missing `depends=` targets, first encountered first (each listed once); skipped
    /// from `modules.dep`.
    pub unresolved: Vec<Unresolved>,
}

/// What [`rewrite`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub modules: usize,
    pub unresolved: Vec<Unresolved>,
}

/// What [`sweep`] did.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SweepReport {
    /// Module files still under the directory; when above zero nothing was removed.
    pub modules_left: usize,
    /// Index files removed (names only, not paths), in [`INDEX_FILES`] order.
    pub removed: Vec<String>,
}

/// The other half of the `module-index` trigger for a directory that has just
/// lost its last module: when no module file remains under `dir`, the four
/// index files [`rewrite`] wrote are removed — arena wrote them, no package
/// owns them. If any module is still there, nothing is touched (callers use
/// [`rewrite`] for that). Only regular files are removed; a directory or
/// symlink under an index name is left alone.
pub fn sweep(dir: &Path) -> Result<SweepReport> {
    let modules = load_modules(dir)?;
    if !modules.is_empty() {
        return Ok(SweepReport {
            modules_left: modules.len(),
            removed: Vec::new(),
        });
    }
    let mut removed = Vec::new();
    for name in INDEX_FILES {
        let p = dir.join(name);
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Io { path: p, source: e }),
            Ok(md) if md.file_type().is_file() => match fs::remove_file(&p) {
                Ok(()) => removed.push(name.to_string()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::Io { path: p, source: e }),
            },
            Ok(_) => {}
        }
    }
    Ok(SweepReport {
        modules_left: 0,
        removed,
    })
}

/// The trigger: build the index for `dir` (a `/lib/modules/<kver>` directory) and
/// write the four files into it, each replaced atomically (temp file + rename).
pub fn rewrite(dir: &Path) -> Result<Report> {
    let built = build(dir)?;
    let files: [(&str, &str); 4] = [
        (DEP_FILE, &built.dep),
        (ALIAS_FILE, &built.alias),
        (SOFTDEP_FILE, &built.softdep),
        (SYMBOLS_FILE, &built.symbols),
    ];
    for (name, text) in files {
        write_atomic(dir, name, text.as_bytes())?;
    }
    Ok(Report {
        modules: built.modules,
        unresolved: built.unresolved,
    })
}

/// Compute the four files' text for `dir` without writing.
pub fn build(dir: &Path) -> Result<Built> {
    let modules = load_modules(dir)?;

    let mut by_name: HashMap<&str, usize> = HashMap::with_capacity(modules.len());
    for (i, m) in modules.iter().enumerate() {
        by_name.insert(m.name.as_str(), i);
    }

    let order = index_order(dir, &modules)?;

    let mut dep = String::new();
    let mut alias = String::from(ALIAS_HEADER);
    let mut softdep = String::from(SOFTDEP_HEADER);
    let mut symbols = String::from(SYMBOLS_HEADER);
    let mut unresolved: Vec<Unresolved> = Vec::new();
    let mut unresolved_seen: HashSet<Unresolved> = HashSet::new();

    for &i in &order {
        let m = &modules[i];

        dep.push_str(&m.path);
        dep.push(':');
        for d in dependency_closure(
            i,
            &modules,
            &by_name,
            &mut unresolved,
            &mut unresolved_seen,
        ) {
            dep.push(' ');
            dep.push_str(&modules[d].path);
        }
        dep.push('\n');

        for a in &m.aliases {
            alias.push_str("alias ");
            alias.push_str(a);
            alias.push(' ');
            alias.push_str(&m.name);
            alias.push('\n');
        }
        for s in &m.softdeps {
            softdep.push_str("softdep ");
            softdep.push_str(&m.name);
            softdep.push(' ');
            softdep.push_str(s);
            softdep.push('\n');
        }
        for s in &m.symbols {
            symbols.push_str("alias symbol:");
            symbols.push_str(s);
            symbols.push(' ');
            symbols.push_str(&m.name);
            symbols.push('\n');
        }
    }

    Ok(Built {
        modules: modules.len(),
        dep,
        alias,
        softdep,
        symbols,
        unresolved,
    })
}

/// Scan `dir` (a `/lib/modules/<kver>` directory) and read every module under it:
/// files named `*.ko` or `*.ko.zst`, recursive, never following symlinks. Returned in
/// index order (see [`index_order`]). Duplicate module names are an error.
pub fn load_modules(dir: &Path) -> Result<Vec<ModuleInfo>> {
    let mut rels = Vec::new();
    scan(dir, "", &mut rels)?;
    rels.sort();

    let mut modules = Vec::with_capacity(rels.len());
    for rel in &rels {
        modules.push(load(dir, rel)?);
    }

    let mut by_name: HashMap<&str, usize> = HashMap::with_capacity(modules.len());
    for (i, m) in modules.iter().enumerate() {
        if let Some(&j) = by_name.get(m.name.as_str()) {
            return Err(Error::Duplicate {
                name: m.name.clone(),
                first: modules[j].path.clone(),
                second: m.path.clone(),
            });
        }
        by_name.insert(m.name.as_str(), i);
    }

    let order = index_order(dir, &modules)?;
    let mut sorted = Vec::with_capacity(modules.len());
    let mut slots: Vec<Option<ModuleInfo>> = modules.into_iter().map(Some).collect();
    for i in order {
        sorted.push(slots[i].take().unwrap());
    }
    Ok(sorted)
}

/// Module name from a file name: up to the first `.` (`foo-bar.ko.zst` → `foo_bar`),
/// `-` replaced by `_`. The same rule as kmod's `modname_normalize`.
pub fn module_name(file_name: &str) -> String {
    let stem = file_name.split('.').next().unwrap_or(file_name);
    stem.replace('-', "_")
}

/// Index order: modules listed in `modules.order` first (in that order), then the
/// rest sorted by path (bytewise). `modules.order` names modules by their uncompressed
/// path (`kernel/fs/ext4/ext4.ko`), so `.ko.zst` paths are compared without the `.zst`.
fn index_order(dir: &Path, modules: &[ModuleInfo]) -> Result<Vec<usize>> {
    let order_path = dir.join("modules.order");
    let mut rank: HashMap<String, usize> = HashMap::new();
    match fs::read_to_string(&order_path) {
        Ok(text) => {
            for (i, line) in text.lines().enumerate() {
                let line = line.trim_end_matches('\r');
                if line.is_empty() {
                    continue;
                }
                rank.entry(line.to_string()).or_insert(i);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(Error::Io {
                path: order_path,
                source: e,
            })
        }
    }

    let key = |i: usize| -> (usize, &str) {
        let m = &modules[i];
        let uncrel = m.path.strip_suffix(".zst").unwrap_or(&m.path);
        (
            rank.get(uncrel).copied().unwrap_or(usize::MAX),
            m.path.as_str(),
        )
    };
    let mut idx: Vec<usize> = (0..modules.len()).collect();
    idx.sort_by(|&a, &b| key(a).cmp(&key(b)));
    Ok(idx)
}

/// Transitive `depends=` closure of `start`, dependencies before their dependents,
/// each module once. `depends=` names that name no module are recorded in `unresolved`.
fn dependency_closure(
    start: usize,
    modules: &[ModuleInfo],
    by_name: &HashMap<&str, usize>,
    unresolved: &mut Vec<Unresolved>,
    unresolved_seen: &mut HashSet<Unresolved>,
) -> Vec<usize> {
    let mut out = Vec::new();
    let mut seen = vec![false; modules.len()];
    seen[start] = true;
    let mut stack: Vec<(usize, usize)> = vec![(start, 0)];

    while let Some(&(m, k)) = stack.last() {
        if let Some(name) = modules[m].depends.get(k) {
            let name = name.as_str();
            stack.last_mut().unwrap().1 += 1;
            match by_name.get(name) {
                Some(&d) => {
                    if !seen[d] {
                        seen[d] = true;
                        stack.push((d, 0));
                    }
                }
                None => {
                    let miss = Unresolved {
                        module: modules[m].name.clone(),
                        dependency: name.to_string(),
                    };
                    if unresolved_seen.insert(miss.clone()) {
                        unresolved.push(miss);
                    }
                }
            }
        } else {
            stack.pop();
            if m != start {
                out.push(m);
            }
        }
    }
    out
}

/// All module files under `dir`, as paths relative to it, `/`-separated.
fn scan(dir: &Path, rel_dir: &str, out: &mut Vec<String>) -> Result<()> {
    let here = if rel_dir.is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(rel_dir)
    };
    let rd = fs::read_dir(&here).map_err(|e| Error::Io {
        path: here.clone(),
        source: e,
    })?;
    let mut names: Vec<String> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| Error::Io {
            path: here.clone(),
            source: e,
        })?;
        match ent.file_name().into_string() {
            Ok(n) => names.push(n),
            Err(bad) => {
                return Err(Error::Module {
                    path: here.display().to_string(),
                    reason: format!("file name {bad:?} is not UTF-8"),
                })
            }
        }
    }
    names.sort();

    for name in names {
        let child_rel = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        let child = dir.join(&child_rel);
        // symlink_metadata: the entry itself, never what it points at. `build` and
        // `source` in a module directory are symlinks and are skipped this way.
        let meta = fs::symlink_metadata(&child).map_err(|e| Error::Io {
            path: child.clone(),
            source: e,
        })?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            scan(dir, &child_rel, out)?;
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        if name.ends_with(".ko") || name.ends_with(".ko.zst") {
            out.push(child_rel);
        } else if name.contains(".ko.") {
            return Err(Error::Module {
                path: child_rel,
                reason: "unsupported compressed module (only .ko and .ko.zst are read)".into(),
            });
        }
    }
    Ok(())
}

/// Read one module file: zstd frame off if `.ko.zst`, ELF parsed for `.modinfo` and
/// `__ksymtab_strings`.
fn load(dir: &Path, rel: &str) -> Result<ModuleInfo> {
    let abs = dir.join(rel);
    let bytes = fs::read(&abs).map_err(|e| Error::Io {
        path: abs.clone(),
        source: e,
    })?;
    let file_name = rel.rsplit('/').next().unwrap_or(rel);
    let name = module_name(file_name);
    if name.is_empty() {
        return Err(Error::Module {
            path: rel.to_string(),
            reason: "file name gives an empty module name".into(),
        });
    }

    let elf_buf: Vec<u8>;
    let elf: &[u8] = if rel.ends_with(".ko.zst") {
        elf_buf = zstd::stream::decode_all(&bytes[..]).map_err(|e| Error::Module {
            path: rel.to_string(),
            reason: format!("zstd frame: {e}"),
        })?;
        &elf_buf
    } else {
        &bytes[..]
    };

    let (modinfo, ksymtab) = elf_sections(rel, elf)?;
    let modinfo = modinfo.ok_or_else(|| Error::Module {
        path: rel.to_string(),
        reason: "no .modinfo section".into(),
    })?;
    let mi = parse_modinfo(rel, modinfo)?;
    let symbols = match ksymtab {
        Some(data) => parse_ksymtab_strings(rel, data)?,
        None => Vec::new(),
    };

    Ok(ModuleInfo {
        name,
        path: rel.to_string(),
        depends: mi.depends,
        aliases: mi.aliases,
        softdeps: mi.softdeps,
        symbols,
        vermagic: mi.vermagic,
    })
}

#[derive(Debug)]
struct Modinfo {
    depends: Vec<String>,
    aliases: Vec<String>,
    softdeps: Vec<String>,
    vermagic: Option<String>,
}

/// `.modinfo` is NUL-separated `key=value` strings; keys may repeat (`alias`, `softdep`,
/// `parm`). Only the four keys the index is built from are read.
fn parse_modinfo(rel: &str, data: &[u8]) -> Result<Modinfo> {
    let mut mi = Modinfo {
        depends: Vec::new(),
        aliases: Vec::new(),
        softdeps: Vec::new(),
        vermagic: None,
    };
    for entry in data.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(eq) = entry.iter().position(|&b| b == b'=') else {
            return Err(Error::Module {
                path: rel.to_string(),
                reason: format!(
                    ".modinfo entry {:?} has no '='",
                    String::from_utf8_lossy(entry)
                ),
            });
        };
        let key = &entry[..eq];
        let value = String::from_utf8_lossy(&entry[eq + 1..]).into_owned();
        match key {
            b"depends" => {
                for n in value.split(',') {
                    let n = n.trim();
                    if !n.is_empty() {
                        mi.depends.push(n.to_string());
                    }
                }
            }
            b"alias" => {
                let v = value.trim();
                if !v.is_empty() {
                    mi.aliases.push(v.to_string());
                }
            }
            b"softdep" => {
                let v = value.trim();
                if !v.is_empty() {
                    mi.softdeps.push(v.to_string());
                }
            }
            b"vermagic" => mi.vermagic = Some(value.trim().to_string()),
            _ => {}
        }
    }
    Ok(mi)
}

/// `__ksymtab_strings` is the exported symbol names, NUL-terminated. Leading zero
/// padding is skipped and the section must end with a 0 byte (kmod's rule).
fn parse_ksymtab_strings(rel: &str, data: &[u8]) -> Result<Vec<String>> {
    let mut i = 0;
    while i < data.len() && data[i] == 0 {
        i += 1;
    }
    if i >= data.len() {
        return Ok(Vec::new());
    }
    if *data.last().unwrap() != 0 {
        return Err(Error::Module {
            path: rel.to_string(),
            reason: "__ksymtab_strings does not end with a 0 byte".into(),
        });
    }
    Ok(data[i..]
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect())
}

/// The `.modinfo` and `__ksymtab_strings` section bytes of an ELF64 little-endian file.
fn elf_sections<'a>(rel: &str, d: &'a [u8]) -> Result<(Option<&'a [u8]>, Option<&'a [u8]>)> {
    let bad = |why: String| Error::Module {
        path: rel.to_string(),
        reason: why,
    };
    if d.len() < 64 {
        return Err(bad("too short to be an ELF file".into()));
    }
    if &d[0..4] != b"\x7fELF" {
        return Err(bad("not an ELF file".into()));
    }
    if d[4] != 2 {
        return Err(bad(format!(
            "ELF class {} — only 64-bit modules are read",
            d[4]
        )));
    }
    if d[5] != 1 {
        return Err(bad("ELF is not little-endian".into()));
    }

    let shoff = u64le(d, 40).unwrap();
    let shentsize = u16le(d, 58).unwrap() as usize;
    let mut shnum = u16le(d, 60).unwrap() as usize;
    let mut shstrndx = u16le(d, 62).unwrap() as usize;
    if shoff == 0 {
        return Err(bad("ELF has no section header table".into()));
    }
    if shentsize < 64 {
        return Err(bad(format!(
            "ELF section header entry is {shentsize} bytes (64 needed)"
        )));
    }

    // Section header i, checked against the file length.
    let sh = |i: usize| -> Option<&'a [u8]> {
        let start = usize::try_from(shoff)
            .ok()?
            .checked_add(i.checked_mul(shentsize)?)?;
        d.get(start..start.checked_add(shentsize)?)
    };
    let sh0 = sh(0).ok_or_else(|| bad("ELF section header table is out of bounds".into()))?;
    // Extended numbering: e_shnum == 0 means the real count is section 0's sh_size;
    // e_shstrndx == 0xffff means section 0's sh_link.
    if shnum == 0 {
        shnum = usize::try_from(u64le(sh0, 32).unwrap()).unwrap_or(usize::MAX);
    }
    if shstrndx == 0xffff {
        shstrndx = u32le(sh0, 40).unwrap() as usize;
    }

    let strsec = sh(shstrndx)
        .ok_or_else(|| bad(format!("ELF section-name table index {shstrndx} is out of range")))?;
    let (soff, ssize) = (u64le(strsec, 24).unwrap(), u64le(strsec, 32).unwrap());
    let (soff, ssize) = (
        usize::try_from(soff).unwrap_or(usize::MAX),
        usize::try_from(ssize).unwrap_or(usize::MAX),
    );
    let strtab = soff
        .checked_add(ssize)
        .and_then(|end| d.get(soff..end))
        .ok_or_else(|| bad("ELF section-name table is out of bounds".into()))?;

    let mut modinfo: Option<&[u8]> = None;
    let mut ksymtab: Option<&[u8]> = None;
    for i in 0..shnum {
        let sec = sh(i)
            .ok_or_else(|| bad(format!("ELF section header {i} is out of bounds")))?;
        let name_off = u32le(sec, 0).unwrap() as usize;
        let sh_type = u32le(sec, 4).unwrap();
        let Some(nb) = strtab.get(name_off..) else {
            continue;
        };
        let end = nb.iter().position(|&b| b == 0).unwrap_or(nb.len());
        let name = &nb[..end];
        if name != b".modinfo" && name != b"__ksymtab_strings" {
            continue;
        }
        if sh_type == 8 {
            // SHT_NOBITS holds no bytes.
            continue;
        }
        let off = usize::try_from(u64le(sec, 24).unwrap()).unwrap_or(usize::MAX);
        let size = usize::try_from(u64le(sec, 32).unwrap()).unwrap_or(usize::MAX);
        let data = off
            .checked_add(size)
            .and_then(|end| d.get(off..end))
            .ok_or_else(|| {
                bad(format!(
                    "ELF section {} is out of bounds",
                    String::from_utf8_lossy(name)
                ))
            })?;
        if name == b".modinfo" {
            modinfo = Some(data);
        } else {
            ksymtab = Some(data);
        }
    }
    Ok((modinfo, ksymtab))
}

fn u16le(d: &[u8], off: usize) -> Option<u16> {
    let b = d.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn u32le(d: &[u8], off: usize) -> Option<u32> {
    let b = d.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64le(d: &[u8], off: usize) -> Option<u64> {
    let b = d.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

/// Replace `dir/name` with `bytes` via a temp file in the same directory and a rename.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let final_path = dir.join(name);
    let tmp_path = dir.join(format!(".{name}.tmp"));
    let res = (|| -> io::Result<()> {
        let mut f = fs::File::create(&tmp_path)?;
        f.write_all(bytes)?;
        drop(f);
        fs::rename(&tmp_path, &final_path)
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(Error::Io {
            path: final_path,
            source: e,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_names_follow_kmod() {
        assert_eq!(module_name("ext4.ko"), "ext4");
        assert_eq!(module_name("ext4.ko.zst"), "ext4");
        assert_eq!(module_name("snd-hda-intel.ko.zst"), "snd_hda_intel");
        assert_eq!(module_name("nvidia-550.ko"), "nvidia_550");
        // up to the first '.' — same as kmod's modname_normalize
        assert_eq!(module_name("foo.bar.ko"), "foo");
    }

    #[test]
    fn modinfo_fields_are_read_in_order() {
        let data = b"license=GPL\0depends=jbd2, mbcache\0alias=pci:v0000103Cd*cciss\0\
                     description=x\0vermagic=6.16.1-fragtoo.1a2b3c4d SMP preempt mod_unload modversions \0\
                     alias=block-major-104\0softdep=pre: mbcache\0\0";
        let mi = parse_modinfo("t.ko", data).unwrap();
        assert_eq!(mi.depends, vec!["jbd2", "mbcache"]);
        assert_eq!(mi.aliases, vec!["pci:v0000103Cd*cciss", "block-major-104"]);
        assert_eq!(mi.softdeps, vec!["pre: mbcache"]);
        assert_eq!(
            mi.vermagic.as_deref(),
            Some("6.16.1-fragtoo.1a2b3c4d SMP preempt mod_unload modversions")
        );
    }

    #[test]
    fn modinfo_edge_cases() {
        // empty depends and empty entries
        let mi = parse_modinfo("t.ko", b"depends=\0depends=a,,b,\0\0alias=\0").unwrap();
        assert_eq!(mi.depends, vec!["a", "b"]);
        assert!(mi.aliases.is_empty());
        assert!(mi.vermagic.is_none());

        // an entry without '=' is a broken module
        let e = parse_modinfo("t.ko", b"garbage\0").unwrap_err();
        assert!(matches!(e, Error::Module { .. }), "{e}");
    }

    #[test]
    fn ksymtab_strings_rules() {
        assert_eq!(parse_ksymtab_strings("t.ko", b"").unwrap(), Vec::<String>::new());
        assert_eq!(
            parse_ksymtab_strings("t.ko", b"\0\0abc\0de\0").unwrap(),
            vec!["abc", "de"]
        );
        // must end with a NUL byte
        let e = parse_ksymtab_strings("t.ko", b"abc").unwrap_err();
        assert!(matches!(e, Error::Module { .. }), "{e}");
    }
}
