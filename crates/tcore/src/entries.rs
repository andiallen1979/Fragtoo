// SPDX-License-Identifier: GPL-2.0-or-later
//! The `/etc/portage/package.*` stack: reading any layout the way Portage
//! does, and writing back to canonical per-package files.

use crate::atom::{split_cpv, Atom, Op};
use crate::tree::recursive_files;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Use,
    AcceptKeywords,
    Mask,
    Unmask,
    License,
    Env,
    AcceptRestrict,
    Properties,
    AcceptProperties,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Use,
        Kind::AcceptKeywords,
        Kind::Mask,
        Kind::Unmask,
        Kind::License,
        Kind::Env,
        Kind::AcceptRestrict,
        Kind::Properties,
        Kind::AcceptProperties,
    ];

    pub fn dir_name(self) -> &'static str {
        match self {
            Kind::Use => "package.use",
            Kind::AcceptKeywords => "package.accept_keywords",
            Kind::Mask => "package.mask",
            Kind::Unmask => "package.unmask",
            Kind::License => "package.license",
            Kind::Env => "package.env",
            Kind::AcceptRestrict => "package.accept_restrict",
            Kind::Properties => "package.properties",
            Kind::AcceptProperties => "package.accept_properties",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Use => "use",
            Kind::AcceptKeywords => "kw",
            Kind::Mask => "mask",
            Kind::Unmask => "unmask",
            Kind::License => "license",
            Kind::Env => "env",
            Kind::AcceptRestrict => "accept_restrict",
            Kind::Properties => "properties",
            Kind::AcceptProperties => "accept_properties",
        }
    }

    pub fn takes_tokens(self) -> bool {
        !matches!(self, Kind::Mask | Kind::Unmask)
    }

    pub fn from_name(s: &str) -> Option<Kind> {
        match s {
            "use" | "package.use" => Some(Kind::Use),
            "kw" | "keyword" | "keywords" | "accept_keywords" | "package.accept_keywords" => {
                Some(Kind::AcceptKeywords)
            }
            "mask" | "package.mask" => Some(Kind::Mask),
            "unmask" | "package.unmask" => Some(Kind::Unmask),
            "license" | "licence" | "package.license" => Some(Kind::License),
            "env" | "package.env" => Some(Kind::Env),
            "accept_restrict" | "package.accept_restrict" => Some(Kind::AcceptRestrict),
            "properties" | "package.properties" => Some(Kind::Properties),
            "accept_properties" | "package.accept_properties" => Some(Kind::AcceptProperties),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub kind: Kind,
    pub atom: Atom,
    pub tokens: Vec<String>,
    pub file: PathBuf,
    pub line: usize,
}

impl Entry {
    pub fn text(&self) -> String {
        render_line(&self.atom, &self.tokens)
    }
}

pub fn render_line(atom: &Atom, tokens: &[String]) -> String {
    if tokens.is_empty() {
        atom.to_string()
    } else {
        format!("{} {}", atom, tokens.join(" "))
    }
}

/// Read one package.* kind from a portage config directory.
/// Returns parsed entries plus warning strings for unparsable lines.
pub fn read_kind(portage: &Path, kind: Kind) -> (Vec<Entry>, Vec<String>) {
    let mut entries = Vec::new();
    let mut warns = Vec::new();
    let dir = portage.join(kind.dir_name());
    for file in recursive_files(&dir) {
        let Ok(text) = fs::read_to_string(&file) else {
            warns.push(format!("cannot read {}", file.display()));
            continue;
        };
        for (idx, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut toks = line.split_whitespace();
            let first = toks.next().unwrap_or("");
            let tokens: Vec<String> = toks
                .take_while(|t| !t.starts_with('#'))
                .map(str::to_string)
                .collect();
            match Atom::parse(first) {
                Ok(atom) => entries.push(Entry {
                    kind,
                    atom,
                    tokens,
                    file: file.clone(),
                    line: idx + 1,
                }),
                Err(e) => warns.push(format!("{}:{}: {} ({})", file.display(), idx + 1, first, e)),
            }
        }
    }
    (entries, warns)
}

/// Read every package.* kind.
pub fn read_all(portage: &Path) -> (Vec<Entry>, Vec<String>) {
    let mut entries = Vec::new();
    let mut warns = Vec::new();
    for kind in Kind::ALL {
        let (e, w) = read_kind(portage, kind);
        entries.extend(e);
        warns.extend(w);
    }
    (entries, warns)
}

pub fn canonical_file(portage: &Path, kind: Kind, atom: &Atom) -> PathBuf {
    let dir = portage.join(kind.dir_name());
    if atom.category == "*" || atom.package == "*" {
        dir.join("_global")
    } else {
        dir.join(&atom.category).join(&atom.package)
    }
}

pub fn find_entry(portage: &Path, kind: Kind, atom: &Atom) -> Option<Entry> {
    let (entries, _) = read_kind(portage, kind);
    entries.into_iter().find(|e| e.atom == *atom)
}

/// Entries of one kind matching a candidate package (for `show` / `why`).
pub fn matching<'a>(entries: &'a [Entry], cpv: &str) -> Result<Vec<&'a Entry>, String> {
    let (cat, pkg, ver) = split_cpv(cpv)?;
    Ok(entries
        .iter()
        .filter(|e| e.atom.matches(&cat, &pkg, ver.as_deref()))
        .collect())
}

/// Order entries least specific → most specific: atom rank, version, then
/// path, then line (which is the order Portage's incremental stacking sees
/// after `ordered_by_atom_specificity`).
pub fn sort_by_specificity(entries: &mut [&Entry]) {
    entries.sort_by(|a, b| {
        a.atom
            .cmp(&b.atom)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.line.cmp(&b.line))
    });
}

// ---------------------------------------------------------------------------
// Writing

#[derive(Debug)]
pub struct WriteOutcome {
    pub file: PathBuf,
    pub created: bool,
    pub changed: bool,
    pub line: usize,
}

struct ParsedFile {
    preamble: Vec<String>, // comments, blanks and unparsable lines kept as-is
    entries: Vec<(Atom, Vec<String>)>,
}

fn parse_file(text: &str) -> ParsedFile {
    let mut pf = ParsedFile {
        preamble: Vec::new(),
        entries: Vec::new(),
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            pf.preamble.push(raw.to_string());
            continue;
        }
        let mut toks = line.split_whitespace();
        let first = toks.next().unwrap_or("");
        let tokens: Vec<String> = toks
            .take_while(|t| !t.starts_with('#'))
            .map(str::to_string)
            .collect();
        match Atom::parse(first) {
            Ok(atom) => pf.entries.push((atom, tokens)),
            Err(_) => pf.preamble.push(raw.to_string()),
        }
    }
    pf
}

fn render_file(pf: &ParsedFile) -> String {
    let mut out = String::new();
    for l in &pf.preamble {
        out.push_str(l);
        out.push('\n');
    }
    for (atom, tokens) in &pf.entries {
        out.push_str(&render_line(atom, tokens));
        out.push('\n');
    }
    out
}

/// Where a *new* entry for `atom` goes when no entry for that atom exists:
/// the canonical `<kind>/<cat>/<pkg>` file, or — when an existing tree uses
/// the older layout where `<kind>/<cat>/<pkg>` is a directory (or `<cat>`
/// is itself a file) — a file inside / that file, never clobbering it.
fn file_for_new_entry(portage: &Path, kind: Kind, atom: &Atom) -> PathBuf {
    let kinddir = portage.join(kind.dir_name());
    if atom.category == "*" || atom.package == "*" {
        let g = kinddir.join("_global");
        if g.is_dir() {
            return legacy_file(&g, atom);
        }
        return g;
    }
    let catdir = kinddir.join(&atom.category);
    if catdir.is_file() {
        return catdir;
    }
    let canon = catdir.join(&atom.package);
    if canon.is_dir() {
        return legacy_file(&canon, atom);
    }
    canon
}

/// File name for an atom placed inside a legacy per-package directory.
fn legacy_file(dir: &Path, atom: &Atom) -> PathBuf {
    let tag = match atom.op {
        Op::Cp => "pkg",
        Op::Eq => "eq",
        Op::Tilde => "tilde",
        Op::Prefix => "prefix",
        Op::Ge => "ge",
        Op::Le => "le",
        Op::Gt => "gt",
        Op::Lt => "lt",
    };
    let ver = atom.version.as_deref().unwrap_or("pkg");
    let mut name = format!("{}-{}.{tag}", atom.package, ver);
    if let Some(s) = &atom.slot {
        name.push_str(&format!(".slot-{}", s.replace('/', "_")));
    }
    if let Some(r) = &atom.repo {
        name.push_str(&format!(".repo-{r}"));
    }
    dir.join(name)
}

/// Insert or replace the entry for `atom` (exact canonical atom match) with
/// `new_tokens`, in the file where that atom already lives if there is one,
/// otherwise in the canonical `<cat>/<pkg>` file. Entries in the file stay
/// sorted by specificity (least → most specific).
pub fn write_entry(
    portage: &Path,
    kind: Kind,
    atom: &Atom,
    new_tokens: &[String],
) -> Result<WriteOutcome, String> {
    let (existing, _) = read_kind(portage, kind);
    let found = existing.iter().find(|e| e.atom == *atom);
    let file = match found {
        Some(e) => e.file.clone(),
        None => file_for_new_entry(portage, kind, atom),
    };
    let created = !file.exists();
    let old_text = if created {
        String::new()
    } else {
        fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?
    };
    let mut pf = parse_file(&old_text);

    let mut replaced = false;
    let mut kept: Vec<(Atom, Vec<String>)> = Vec::new();
    for (a, t) in pf.entries.drain(..) {
        if a == *atom {
            if !replaced {
                kept.push((a, new_tokens.to_vec()));
                replaced = true;
            }
            // drop duplicate lines for the same atom
        } else {
            kept.push((a, t));
        }
    }
    if !replaced {
        kept.push((atom.clone(), new_tokens.to_vec()));
    }
    kept.sort_by(|a, b| a.0.cmp(&b.0));
    pf.entries = kept;

    let new_text = render_file(&pf);
    let changed = new_text != old_text;
    if changed {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::write(&file, &new_text).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    let line = new_text
        .lines()
        .position(|l| {
            let mut toks = l.split_whitespace();
            toks.next()
                .and_then(|f| Atom::parse(f).ok())
                .map(|a| a == *atom)
                .unwrap_or(false)
        })
        .map(|i| i + 1)
        .unwrap_or(0);
    Ok(WriteOutcome {
        file,
        created,
        changed,
        line,
    })
}

#[derive(Debug, Default)]
pub struct Removal {
    pub file: PathBuf,
    pub text: String,
}

/// Remove every line for `atom` (exact canonical match) in this kind.
pub fn remove_entry(portage: &Path, kind: Kind, atom: &Atom) -> Result<Vec<Removal>, String> {
    let (existing, _) = read_kind(portage, kind);
    let mut files: Vec<PathBuf> = Vec::new();
    for e in existing.iter().filter(|e| e.atom == *atom) {
        if !files.contains(&e.file) {
            files.push(e.file.clone());
        }
    }
    let mut removed = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let pf = parse_file(&text);
        let mut kept_entries = Vec::new();
        let mut dropped = Vec::new();
        for (a, t) in pf.entries {
            if a == *atom {
                dropped.push((a, t));
            } else {
                kept_entries.push((a, t));
            }
        }
        if dropped.is_empty() {
            continue;
        }
        let mut new_pf = ParsedFile {
            preamble: pf.preamble,
            entries: kept_entries,
        };
        new_pf.entries.sort_by(|a, b| a.0.cmp(&b.0));
        fs::write(&file, render_file(&new_pf)).map_err(|e| format!("{}: {e}", file.display()))?;
        for (a, t) in dropped {
            removed.push(Removal {
                file: file.clone(),
                text: render_line(&a, &t),
            });
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------
// USE token handling

pub struct FlagState<'a> {
    pub enabled: bool,
    pub token: &'a str,
    pub entry: &'a Entry,
}

/// Stack USE tokens across entries (already ordered least → most specific).
pub fn stack_use<'a>(
    ordered: &[&'a Entry],
) -> (BTreeMap<String, FlagState<'a>>, BTreeMap<String, Vec<String>>) {
    let mut flags: BTreeMap<String, FlagState<'a>> = BTreeMap::new();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in ordered {
        let toks = &e.tokens;
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            if let Some(var) = t.strip_suffix(':') {
                // USE_EXPAND group: VAR: v1 v2 … until the next VAR:
                let mut vals = Vec::new();
                i += 1;
                while i < toks.len() && !toks[i].ends_with(':') {
                    vals.push(toks[i].clone());
                    i += 1;
                }
                groups.insert(var.to_string(), vals);
                continue;
            }
            if t == "-*" {
                flags.clear();
            } else if let Some(rest) = t.strip_prefix('-') {
                if !rest.is_empty() {
                    flags.insert(
                        rest.to_string(),
                        FlagState {
                            enabled: false,
                            token: t,
                            entry: e,
                        },
                    );
                }
            } else if !t.is_empty() {
                flags.insert(
                    t.clone(),
                    FlagState {
                        enabled: true,
                        token: t,
                        entry: e,
                    },
                );
            }
            i += 1;
        }
    }
    (flags, groups)
}

/// Apply `use` verbs to the existing token list of one atom.
/// Incoming tokens: `flag` enable, `-flag` disable, `-*` clear,
/// `VAR: values…` replaces that USE_EXPAND group. A leading `+` is rejected:
/// package.use enables with a bare flag name, `+` is not part of the syntax.
pub fn apply_use_tokens(existing: &[String], incoming: &[String]) -> Result<Vec<String>, String> {
    // Split existing into flags and groups.
    let mut flags: Vec<String> = Vec::new();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    {
        let mut i = 0;
        while i < existing.len() {
            let t = &existing[i];
            if let Some(var) = t.strip_suffix(':') {
                let mut vals = Vec::new();
                i += 1;
                while i < existing.len() && !existing[i].ends_with(':') {
                    vals.push(existing[i].clone());
                    i += 1;
                }
                groups.push((var.to_string(), vals));
            } else {
                flags.push(t.clone());
                i += 1;
            }
        }
    }

    let mut i = 0;
    while i < incoming.len() {
        let t = &incoming[i];
        if let Some(var) = t.strip_suffix(':') {
            let mut vals = Vec::new();
            i += 1;
            while i < incoming.len() && !incoming[i].ends_with(':') {
                vals.push(incoming[i].clone());
                i += 1;
            }
            if var.is_empty() {
                return Err("empty USE_EXPAND variable name".into());
            }
            if let Some(g) = groups.iter_mut().find(|(v, _)| v == var) {
                g.1 = vals;
            } else {
                groups.push((var.to_string(), vals));
            }
            continue;
        }
        if t == "-*" {
            // `-*` must stay in the line: it clears flags inherited from
            // less specific entries, not just flags on this line.
            flags.clear();
            flags.push("-*".to_string());
            i += 1;
            continue;
        }
        if t.starts_with('+') {
            return Err(format!(
                "invalid USE flag token {t:?}: package.use enables with a bare flag name, drop the '+'"
            ));
        }
        if let Some(rest) = t.strip_prefix('-') {
            if rest.is_empty() {
                return Err("invalid flag '-'".into());
            }
            flags.retain(|f| f.strip_prefix('-').unwrap_or(f) != rest);
            flags.push(t.clone());
        } else {
            let name = t.as_str();
            if name.is_empty() {
                return Err("invalid empty flag".into());
            }
            if !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-+@.".contains(c))
            {
                return Err(format!("invalid USE flag token: {t}"));
            }
            flags.retain(|f| f.strip_prefix('-').unwrap_or(f) != name);
            flags.push(name.to_string());
        }
        i += 1;
    }

    let mut out = flags;
    for (var, vals) in groups {
        out.push(format!("{var}:"));
        out.extend(vals);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Accept-keyword token handling

/// Is `t` a keyword token Portage accepts in package.accept_keywords?
/// `**`, `*`, `~*`, `arch`, `~arch`, and `-tok` removals (`-*`, `-~amd64`).
pub fn valid_keyword_token(t: &str) -> bool {
    let body = t.strip_prefix('-').unwrap_or(t);
    if body.is_empty() {
        return false;
    }
    if matches!(body, "*" | "**" | "~*") {
        return true;
    }
    let arch = body.strip_prefix('~').unwrap_or(body);
    match arch.as_bytes().first() {
        Some(b) if b.is_ascii_lowercase() || b.is_ascii_digit() => {}
        _ => return false,
    }
    arch.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Apply `kw` tokens to the existing accept_keywords tokens of one atom.
/// Portage stacks these incrementally: `-*` clears earlier tokens, `-tok`
/// removes `tok`, anything else adds it. `-*` and `-tok` stay in the line,
/// because they also act on less specific entries of the same package.
pub fn apply_keyword_tokens(
    existing: &[String],
    incoming: &[String],
) -> Result<Vec<String>, String> {
    let mut toks: Vec<String> = existing.to_vec();
    for t in incoming {
        if !valid_keyword_token(t) {
            return Err(format!(
                "invalid accept_keywords token {t:?} (expected arch, ~arch, *, ~*, ** or -token; quote '**' in the shell)"
            ));
        }
        if t == "-*" {
            toks.clear();
            toks.push("-*".to_string());
        } else if let Some(rest) = t.strip_prefix('-') {
            toks.retain(|x| x != rest && x != t);
            toks.push(t.clone());
        } else {
            toks.retain(|x| x != t && x.strip_prefix('-') != Some(t.as_str()));
            toks.push(t.clone());
        }
    }
    Ok(toks)
}

pub struct KwState<'a> {
    pub token: String,
    pub entry: Option<&'a Entry>,
}

fn kw_apply<'a>(tok: &str, e: Option<&'a Entry>, out: &mut Vec<KwState<'a>>) {
    if tok == "-*" {
        out.clear();
    } else if let Some(rest) = tok.strip_prefix('-') {
        out.retain(|k| k.token != rest);
    } else {
        out.retain(|k| k.token != tok);
        out.push(KwState {
            token: tok.to_string(),
            entry: e,
        });
    }
}

/// Stack global ACCEPT_KEYWORDS then matching package.accept_keywords entries
/// (already in least → most specific order). Returns the accepted set with
/// the entry that last added each token (None = global).
pub fn stack_keywords<'a>(global: &[String], ordered: &[&'a Entry]) -> Vec<KwState<'a>> {
    let mut out: Vec<KwState<'a>> = Vec::new();
    for g in global {
        kw_apply(g, None, &mut out);
    }
    for e in ordered {
        for t in &e.tokens {
            kw_apply(t, Some(e), &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "tcore-entries-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn writes_canonical_cat_pkg_file_sorted_by_specificity() {
        let root = tmp("write");
        let portage = root.join("target");
        let a = Atom::parse("sci-ml/ggml-1.2.3").unwrap(); // =sci-ml/ggml-1.2.3
        write_entry(&portage, Kind::Use, &a, &["-useflag".into(), "useflag2".into()]).unwrap();
        let file = portage.join("package.use/sci-ml/ggml");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "=sci-ml/ggml-1.2.3 -useflag useflag2\n"
        );
        // whole package sorts before the exact atom
        let cp = Atom::parse("sci-ml/ggml").unwrap();
        write_entry(&portage, Kind::Use, &cp, &["cuda".into()]).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "sci-ml/ggml cuda");
        assert_eq!(lines[1], "=sci-ml/ggml-1.2.3 -useflag useflag2");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn update_existing_atom_in_place() {
        let root = tmp("update");
        let portage = root.join("target");
        let a = Atom::parse(">=sci-ml/ggml-1.2.3::allen").unwrap();
        write_entry(&portage, Kind::Use, &a, &["-useflag".into(), "useflag2".into()]).unwrap();
        write_entry(
            &portage,
            Kind::Use,
            &a,
            &["-useflag".into(), "useflag2".into(), "opencl".into()],
        )
        .unwrap();
        let (entries, _) = read_kind(&portage, Kind::Use);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].atom.to_string(), ">=sci-ml/ggml-1.2.3::allen");
        assert_eq!(entries[0].tokens, vec!["-useflag", "useflag2", "opencl"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_use_replaces_flags_and_groups() {
        let out =
            apply_use_tokens(&["-useflag".into(), "useflag2".into()], &["useflag".into()]).unwrap();
        assert_eq!(out, vec!["useflag2", "useflag"]);
        let out = apply_use_tokens(&out, &["-useflag".into()]).unwrap();
        assert_eq!(out, vec!["useflag2", "-useflag"]);
        let out = apply_use_tokens(&out, &["-*".into(), "cuda".into()]).unwrap();
        assert_eq!(out, vec!["-*", "cuda"]);
        let out = apply_use_tokens(
            &["cuda".into(), "PYTHON_TARGETS:".into(), "python3_12".into()],
            &[
                "PYTHON_TARGETS:".into(),
                "python3_13".into(),
                "python3_14".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            out,
            vec!["cuda", "PYTHON_TARGETS:", "python3_13", "python3_14"]
        );
    }

    #[test]
    fn keyword_tokens_validate_and_stack() {
        assert!(valid_keyword_token("**"));
        assert!(valid_keyword_token("*"));
        assert!(valid_keyword_token("~*"));
        assert!(valid_keyword_token("~amd64"));
        assert!(valid_keyword_token("amd64-linux"));
        assert!(valid_keyword_token("-~amd64"));
        assert!(valid_keyword_token("-*"));
        assert!(!valid_keyword_token("__init__.py"));
        assert!(!valid_keyword_token("~"));
        assert!(!valid_keyword_token("+amd64"));

        // new atom with ** → exactly the missing-keyword entry
        let out = apply_keyword_tokens(&[], &["**".into()]).unwrap();
        assert_eq!(out, vec!["**"]);
        // re-adding is idempotent
        let out = apply_keyword_tokens(&out, &["**".into()]).unwrap();
        assert_eq!(out, vec!["**"]);
        // ~amd64 then ** keeps the minimal pair, no duplicate
        let out = apply_keyword_tokens(&[], &["~amd64".into(), "**".into()]).unwrap();
        assert_eq!(out, vec!["~amd64", "**"]);
        // removals stay in the line (they act on less specific entries)
        let out = apply_keyword_tokens(&["~amd64".into(), "**".into()], &["-~amd64".into()]).unwrap();
        assert_eq!(out, vec!["**", "-~amd64"]);
        // -x followed by re-adding x drops the stale removal
        let out = apply_keyword_tokens(&["-~amd64".into()], &["~amd64".into()]).unwrap();
        assert_eq!(out, vec!["~amd64"]);
        let out = apply_keyword_tokens(&out, &["-*".into(), "**".into()]).unwrap();
        assert_eq!(out, vec!["-*", "**"]);
        // shell-glob garbage is rejected, not written
        assert!(apply_keyword_tokens(&[], &["__init__.py".into()]).is_err());
    }

    #[test]
    fn keyword_stack_honours_star_and_negation() {
        let root = tmp("kwstack");
        let portage = root.join("target");
        write_entry(&portage, Kind::AcceptKeywords, &Atom::parse("sci-ml/ggml").unwrap(), &["~amd64".into()]).unwrap();
        write_entry(&portage, Kind::AcceptKeywords, &Atom::parse("sci-ml/ggml-1.2.3").unwrap(), &["**".into()]).unwrap();
        let (entries, _) = read_kind(&portage, Kind::AcceptKeywords);
        let mut m: Vec<&Entry> = entries.iter().collect();
        sort_by_specificity(&mut m);
        let global = vec!["~amd64".to_string()];
        let st = stack_keywords(&global, &m);
        let toks: Vec<&str> = st.iter().map(|k| k.token.as_str()).collect();
        assert_eq!(toks, vec!["~amd64", "**"]);
        assert_eq!(st[1].entry.unwrap().atom.to_string(), "=sci-ml/ggml-1.2.3");
        // exact entry: `-* ~amd64` clears the inherited ** and global ~
        write_entry(&portage, Kind::AcceptKeywords, &Atom::parse("sci-ml/ggml-1.2.3").unwrap(), &["-*".into(), "~amd64".into()]).unwrap();
        let (entries, _) = read_kind(&portage, Kind::AcceptKeywords);
        let mut m: Vec<&Entry> = entries.iter().collect();
        sort_by_specificity(&mut m);
        let st = stack_keywords(&global, &m);
        let toks: Vec<&str> = st.iter().map(|k| k.token.as_str()).collect();
        assert_eq!(toks, vec!["~amd64"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dash_star_is_kept_and_clears_inherited_flags() {
        let root = tmp("use-starclear");
        let portage = root.join("target");
        write_entry(&portage, Kind::Use, &Atom::parse("sci-ml/ggml").unwrap(), &["cuda".into(), "opencl".into()]).unwrap();
        let out = write_entry(&portage, Kind::Use, &Atom::parse("sci-ml/ggml-1.2.3").unwrap(), &apply_use_tokens(&[], &["-*".into(), "wayland".into()]).unwrap()).unwrap();
        assert!(fs::read_to_string(&out.file).unwrap().contains("=sci-ml/ggml-1.2.3 -* wayland"));
        let (entries, _) = read_kind(&portage, Kind::Use);
        let mut m: Vec<&Entry> = entries.iter().collect();
        sort_by_specificity(&mut m);
        let (flags, _) = stack_use(&m);
        assert!(!flags.contains_key("cuda"));
        assert!(!flags.contains_key("opencl"));
        assert!(flags["wayland"].enabled);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn leading_plus_is_rejected() {
        let err = apply_use_tokens(&[], &["+cuda".into()]).unwrap_err();
        assert!(err.contains("drop the '+'"), "{err}");
        // internal '+' in a flag name is still allowed
        assert_eq!(
            apply_use_tokens(&[], &["gtk+".into()]).unwrap(),
            vec!["gtk+"]
        );
    }

    #[test]
    fn stacks_flags_across_entries_least_to_most_specific() {
        let root = tmp("stack");
        let portage = root.join("target");
        write_entry(
            &portage,
            Kind::Use,
            &Atom::parse("sci-ml/ggml").unwrap(),
            &["cuda".into(), "-foo".into()],
        )
        .unwrap();
        write_entry(
            &portage,
            Kind::Use,
            &Atom::parse(">=sci-ml/ggml-1.2.3").unwrap(),
            &["-cuda".into(), "bar".into()],
        )
        .unwrap();
        write_entry(
            &portage,
            Kind::Use,
            &Atom::parse("sci-ml/ggml-1.2.3").unwrap(),
            &["cuda".into()],
        )
        .unwrap();
        let (entries, _) = read_kind(&portage, Kind::Use);
        let mut m: Vec<&Entry> = entries.iter().collect();
        sort_by_specificity(&mut m);
        let (flags, _) = stack_use(&m);
        assert!(flags["cuda"].enabled);
        assert!(flags["bar"].enabled);
        assert!(!flags["foo"].enabled);
        assert_eq!(flags["cuda"].entry.atom.to_string(), "=sci-ml/ggml-1.2.3");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_legacy_tree_layout() {
        let root = tmp("legacy");
        let portage = root.join("target");
        let f = portage.join("package.use/sci-ml/ggml/ggml-1.2.3");
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, ">=sci-ml/ggml-1.2.3::allen -useflag useflag2\n").unwrap();
        let (entries, warns) = read_kind(&portage, Kind::Use);
        assert!(warns.is_empty(), "{warns:?}");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].atom.to_string(), ">=sci-ml/ggml-1.2.3::allen");
        assert_eq!(entries[0].tokens, vec!["-useflag", "useflag2"]);
        // editing the same atom edits the file where it lives
        let a = Atom::parse(">=sci-ml/ggml-1.2.3::allen").unwrap();
        let out = write_entry(
            &portage,
            Kind::Use,
            &a,
            &["-useflag".into(), "useflag2".into(), "cuda".into()],
        )
        .unwrap();
        assert_eq!(out.file, f);
        assert!(fs::read_to_string(&f).unwrap().contains("cuda"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn new_atom_into_legacy_package_directory_does_not_clobber_it() {
        let root = tmp("legacy-new");
        let portage = root.join("target");
        let f = portage.join("package.use/sci-ml/ggml/ggml-1.2.3");
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(&f, ">=sci-ml/ggml-1.2.3::allen -useflag useflag2\n").unwrap();
        // different atom (exact form) for the same package: canonical path is
        // a directory here, so a new file goes inside it
        let a = Atom::parse("=sci-ml/ggml-1.2.3").unwrap();
        let out = write_entry(&portage, Kind::Use, &a, &["cuda".into()]).unwrap();
        assert_eq!(out.file, portage.join("package.use/sci-ml/ggml/ggml-1.2.3.eq"));
        assert_eq!(
            fs::read_to_string(&f).unwrap(),
            ">=sci-ml/ggml-1.2.3::allen -useflag useflag2\n"
        );
        let (entries, _) = read_kind(&portage, Kind::Use);
        assert_eq!(entries.len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_entry_drops_line() {
        let root = tmp("remove");
        let portage = root.join("target");
        let a = Atom::parse("sci-ml/ggml").unwrap();
        write_entry(&portage, Kind::Mask, &a, &[]).unwrap();
        let rm = remove_entry(&portage, Kind::Mask, &a).unwrap();
        assert_eq!(rm.len(), 1);
        let (entries, _) = read_kind(&portage, Kind::Mask);
        assert!(entries.is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
