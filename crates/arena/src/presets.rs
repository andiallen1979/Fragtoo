// SPDX-License-Identifier: GPL-2.0-or-later
//! The `presets` trigger: systemd unit enablement per `systemd.preset(5)`.
//!
//! Units shipped by nades live in `/usr/lib/systemd/system`. Whether a unit is
//! enabled is policy, carried in `/…/systemd/system-preset/*.preset` files
//! (`enable PATTERN`, `disable PATTERN`, `ignore PATTERN`; shell-style wildcards).
//! Directories, in precedence order: `/etc`, `/run`, `/usr/local/lib`, `/usr/lib`;
//! a file in a higher-precedence directory overrides the same filename lower down,
//! and all files are read sorted by filename. The first matching line wins; with no
//! matching line the unit is enabled (systemd's default).
//!
//! `apply(root)` evaluates every unit the root ships (plus template instances named
//! by an `enable foo@.service inst…` rule), reads the unit's `[Install]` section and
//! makes the enablement symlinks match: `<target>.wants/<unit>` and
//! `<target>.requires/<unit>` under `/etc/systemd/system`, and `Alias=` links. All
//! links are relative. `/var/lib/arena/presets.json` remembers the links last
//! applied, so a unit that leaves the root — or a policy change to `disable` — takes
//! its links with it. `ignore` leaves existing enablement untouched.
//!
//! Not followed: `Also=` units and `DefaultInstance=`. Enablement is only the
//! symlinks; nothing is started or daemon-reloaded here.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::alternatives::rel_target;
use crate::error::{Error, Result};
use crate::journal;

/// Where nades ship their unit files (root-relative).
pub const UNIT_DIR: &str = "usr/lib/systemd/system";
/// Where arena writes enablement links (root-relative).
pub const ENABLE_DIR: &str = "etc/systemd/system";
/// Preset directories in precedence order (higher first).
pub const PRESET_DIRS: [&str; 4] = [
    "etc/systemd/system-preset",
    "run/systemd/system-preset",
    "usr/local/lib/systemd/system-preset",
    "usr/lib/systemd/system-preset",
];
/// Where the last applied links are remembered.
pub const STATE_FILE: &str = "var/lib/arena/presets.json";
pub const STATE_VERSION: u32 = 1;

const SUFFIXES: [&str; 11] = [
    "service", "socket", "device", "mount", "automount", "swap", "target", "path", "timer",
    "slice", "scope",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Enable,
    Disable,
    Ignore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    action: Action,
    pattern: String,
    /// Instance names of an `enable <template> inst…` rule (template rules only).
    instances: Vec<String>,
}

/// What one `presets` trigger run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Units evaluated.
    pub units: usize,
    /// Units whose policy is enable, disable, ignore (sorted).
    pub enabled: Vec<String>,
    pub disabled: Vec<String>,
    pub ignored: Vec<String>,
    /// Number of symlinks in effect.
    pub links: usize,
    /// Link paths created or retargeted (root-relative).
    pub changed: Vec<String>,
    /// Link paths removed (root-relative).
    pub removed: Vec<String>,
    pub warnings: Vec<String>,
}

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

/// The state file path.
pub fn state_path(root: &Path) -> PathBuf {
    root.join(STATE_FILE)
}

fn load_state(root: &Path) -> Result<BTreeMap<String, String>> {
    let path = state_path(root);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(io_at(&path, e)),
    };
    let st: State = serde_json::from_str(&text)
        .map_err(|e| state_err(&path, format!("not a valid presets state: {e}")))?;
    if st.version != STATE_VERSION {
        return Err(state_err(
            &path,
            format!("presets state version {} (this arena reads {STATE_VERSION})", st.version),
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

/// The unit suffix (`service`, `socket`, …) of a name, if it is a unit name.
fn unit_suffix(name: &str) -> Option<&str> {
    let (_, suffix) = name.rsplit_once('.')?;
    if SUFFIXES.contains(&suffix) {
        Some(suffix)
    } else {
        None
    }
}

/// `getty@.service` — a template unit name.
fn is_template(name: &str) -> bool {
    match name.split_once('@') {
        Some((_, rest)) => rest.starts_with('.') && unit_suffix(name).is_some(),
        None => false,
    }
}

/// `getty@.service` + `tty1` → `getty@tty1.service`.
fn instantiate(template: &str, instance: &str) -> Option<String> {
    let at = template.find('@')?;
    if template.as_bytes().get(at + 1) != Some(&b'.') {
        return None;
    }
    if instance.is_empty() || instance.contains('/') || instance.contains('@') {
        return None;
    }
    Some(format!("{}@{}{}", &template[..at], instance, &template[at + 1..]))
}

/// Shell-style match, as systemd does it (`fnmatch`, no backslash escapes).
fn glob(pattern: &str, text: &str) -> bool {
    let (Ok(p), Ok(t)) = (CString::new(pattern), CString::new(text)) else {
        return false;
    };
    // SAFETY: both pointers are valid NUL-terminated C strings for the call.
    unsafe { libc::fnmatch(p.as_ptr(), t.as_ptr(), libc::FNM_NOESCAPE) == 0 }
}

fn parse_rules(text: &str) -> Vec<Rule> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let mut words = line.split_whitespace();
        let Some(word) = words.next() else { continue };
        let action = match word {
            "enable" => Action::Enable,
            "disable" => Action::Disable,
            "ignore" => Action::Ignore,
            _ => continue,
        };
        let Some(pattern) = words.next() else { continue };
        let rest: Vec<String> = words.map(str::to_string).collect();
        let instances = if action == Action::Enable && !rest.is_empty() && is_template(pattern) {
            rest
        } else {
            Vec::new()
        };
        out.push(Rule {
            action,
            pattern: pattern.to_string(),
            instances,
        });
    }
    out
}

/// Every preset file in effect, in the order they are read: sorted by filename,
/// a higher-precedence directory winning for a repeated name.
fn preset_files(root: &Path) -> Vec<PathBuf> {
    let mut by_name: BTreeMap<String, PathBuf> = BTreeMap::new();
    for dir in PRESET_DIRS {
        let d = root.join(dir);
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for ent in rd.flatten() {
            let name = ent.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.ends_with(".preset") {
                continue;
            }
            // Symlinks are followed; a link to /dev/null reads as an empty file.
            by_name.entry(name.to_string()).or_insert_with(|| ent.path());
        }
    }
    by_name.into_values().collect()
}

fn read_rules(root: &Path, warnings: &mut Vec<String>) -> Vec<Rule> {
    let mut rules = Vec::new();
    for path in preset_files(root) {
        match fs::read_to_string(&path) {
            Ok(text) => rules.extend(parse_rules(&text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => warnings.push(format!("presets: /{}: {e}", path.strip_prefix(root).unwrap_or(&path).display())),
        }
    }
    rules
}

/// The unit files shipped under `/usr/lib/systemd/system`, by name.
fn shipped_units(root: &Path) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    let dir = root.join(UNIT_DIR);
    let Ok(rd) = fs::read_dir(&dir) else {
        return out;
    };
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(name) = name.to_str() else { continue };
        if unit_suffix(name).is_none() {
            continue;
        }
        // Follow symlinks: a unit can be a link to another unit file.
        match fs::metadata(ent.path()) {
            Ok(md) if md.is_file() => {
                out.insert(name.to_string(), ent.path());
            }
            _ => {}
        }
    }
    out
}

/// The unit file to read `[Install]` from: the unit itself, or for an instance
/// (`getty@tty1.service`) its template (`getty@.service`).
fn unit_file(units: &BTreeMap<String, PathBuf>, name: &str) -> Option<PathBuf> {
    if let Some(p) = units.get(name) {
        return Some(p.clone());
    }
    let at = name.find('@')?;
    if name.as_bytes().get(at + 1) == Some(&b'.') {
        return None;
    }
    let suffix = unit_suffix(name)?;
    let template = format!("{}@.{suffix}", &name[..at]);
    units.get(&template).cloned()
}

/// The parts of a unit's `[Install]` section the trigger acts on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Install {
    wanted_by: Vec<String>,
    required_by: Vec<String>,
    aliases: Vec<String>,
}

fn parse_install(text: &str) -> Install {
    let mut out = Install::default();
    let mut in_install = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            in_install = line == "[Install]";
            continue;
        }
        if !in_install {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let add = |dst: &mut Vec<String>| {
            dst.extend(value.split_whitespace().map(str::to_string));
        };
        match key.trim() {
            "WantedBy" => add(&mut out.wanted_by),
            "RequiredBy" => add(&mut out.required_by),
            "Alias" => add(&mut out.aliases),
            _ => {}
        }
    }
    out
}

/// The enablement links a unit's `[Install]` section asks for: (link, target), both
/// root-relative.
fn install_links(unit: &str, unit_rel: &str, inst: &Install) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for target in &inst.wanted_by {
        let link = format!("{ENABLE_DIR}/{target}.wants/{unit}");
        out.push((link.clone(), rel_target(&link, unit_rel)));
    }
    for target in &inst.required_by {
        let link = format!("{ENABLE_DIR}/{target}.requires/{unit}");
        out.push((link.clone(), rel_target(&link, unit_rel)));
    }
    for alias in &inst.aliases {
        let link = format!("{ENABLE_DIR}/{alias}");
        out.push((link.clone(), rel_target(&link, unit_rel)));
    }
    out
}

/// The policy decision for `unit`: the first rule that matches, else enable.
fn decide(rules: &[Rule], unit: &str) -> Action {
    for r in rules {
        if r.instances.is_empty() {
            if glob(&r.pattern, unit) {
                return r.action;
            }
        } else {
            for inst in &r.instances {
                if instantiate(&r.pattern, inst).as_deref() == Some(unit) {
                    return r.action;
                }
            }
        }
    }
    Action::Enable
}

/// Evaluate the preset policy against the shipped units and make the enablement
/// symlinks match. Holds no lock of its own — callers hold the state lock.
pub fn apply(root: &Path) -> Result<Report> {
    let mut warnings: Vec<String> = Vec::new();
    let rules = read_rules(root, &mut warnings);
    let units = shipped_units(root);

    // Candidates: every shipped unit except templates themselves, plus the
    // template instances an `enable foo@.service inst…` rule names.
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for name in units.keys() {
        if !is_template(name) {
            candidates.insert(name.clone());
        }
    }
    for r in &rules {
        for inst in &r.instances {
            if let Some(name) = instantiate(&r.pattern, inst) {
                if unit_file(&units, &name).is_some() {
                    candidates.insert(name);
                }
            }
        }
    }

    let mut desired: BTreeMap<String, String> = BTreeMap::new();
    let mut enabled: Vec<String> = Vec::new();
    let mut disabled: Vec<String> = Vec::new();
    let mut ignored: Vec<String> = Vec::new();
    let old = load_state(root)?;

    for unit in &candidates {
        let action = decide(&rules, unit);
        if action == Action::Ignore {
            // Leave enablement as it is: keep the links a previous run made, and
            // make none.
            if let Some(path) = unit_file(&units, unit) {
                let unit_rel = format!("{UNIT_DIR}/{}", path.file_name().unwrap_or_default().to_string_lossy());
                if let Ok(text) = fs::read_to_string(&path) {
                    for (link, _) in install_links(unit, &unit_rel, &parse_install(&text)) {
                        if let Some(t) = old.get(&link) {
                            desired.insert(link, t.clone());
                        }
                    }
                }
            }
            ignored.push(unit.clone());
            continue;
        }
        if action == Action::Disable {
            disabled.push(unit.clone());
            continue;
        }
        enabled.push(unit.clone());
        let Some(path) = unit_file(&units, unit) else { continue };
        let unit_rel = format!(
            "{UNIT_DIR}/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                warnings.push(format!("presets: {unit}: cannot read /{unit_rel}: {e}"));
                continue;
            }
        };
        for (link, target) in install_links(unit, &unit_rel, &parse_install(&text)) {
            if let Some(prev) = desired.get(&link) {
                if prev != &target {
                    warnings.push(format!(
                        "presets: /{link} is wanted twice ({prev} and {target}); kept {prev}"
                    ));
                }
                continue;
            }
            desired.insert(link, target);
        }
    }

    let mut changed: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut applied: BTreeMap<String, String> = BTreeMap::new();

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
                "presets: /{link} is no longer wanted but is not a symlink; left alone"
            )),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_at(&full, e)),
        }
    }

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
                "presets: /{link} exists and is not a symlink; left alone"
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

    if !applied.is_empty() || state_path(root).exists() {
        save_state(root, &applied)?;
    }

    Ok(Report {
        units: candidates.len(),
        enabled,
        disabled,
        ignored,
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
    fn parse_rules_reads_actions_wildcards_and_instances() {
        let text = "\
# comment
; also comment
enable  sshd.service
disable getty@.service
enable getty@.service tty1 tty2
ignore  systemd-*  extra
bogus   thing
enable
";
        let r = parse_rules(text);
        assert_eq!(r.len(), 4);
        assert_eq!(r[0].action, Action::Enable);
        assert_eq!(r[0].pattern, "sshd.service");
        assert!(r[0].instances.is_empty());
        assert_eq!(r[1].action, Action::Disable);
        assert!(r[1].instances.is_empty());
        assert_eq!(r[2].instances, vec!["tty1", "tty2"]);
        assert_eq!(r[3].action, Action::Ignore);
        // instances are only carried for an enable rule on a template
        assert!(r[3].instances.is_empty());
    }

    #[test]
    fn decide_first_match_wins_and_default_is_enable() {
        let rules = parse_rules(
            "enable sshd.*\nenable getty@.service tty1\ndisable sshd.service\ndisable *\n",
        );
        // first matching line: enable sshd.* matches
        assert_eq!(decide(&rules, "sshd.service"), Action::Enable);
        assert_eq!(decide(&rules, "getty@tty1.service"), Action::Enable);
        assert_eq!(decide(&rules, "getty@tty2.service"), Action::Disable);
        assert_eq!(decide(&[], "anything.service"), Action::Enable);
    }

    #[test]
    fn glob_and_instantiate() {
        assert!(glob("getty@*", "getty@tty1.service"));
        assert!(glob("*.service", "a.service"));
        assert!(!glob("*.socket", "a.service"));
        assert_eq!(
            instantiate("getty@.service", "tty1").as_deref(),
            Some("getty@tty1.service")
        );
        assert_eq!(instantiate("sshd.service", "x"), None);
        assert!(is_template("getty@.service"));
        assert!(!is_template("getty@tty1.service"));
    }

    #[test]
    fn parse_install_reads_the_section() {
        let text = "\
[Unit]
Description=x

[Service]
ExecStart=/bin/true
WantedBy=wrong.target

[Install]
WantedBy=multi-user.target sysinit.target
RequiredBy=foo.target
Alias=bar.service
Also=other.service
";
        let i = parse_install(text);
        assert_eq!(i.wanted_by, vec!["multi-user.target", "sysinit.target"]);
        assert_eq!(i.required_by, vec!["foo.target"]);
        assert_eq!(i.aliases, vec!["bar.service"]);
    }
}
