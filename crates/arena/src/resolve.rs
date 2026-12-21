// SPDX-License-Identifier: GPL-2.0-or-later
//! The resolver: what a channel's roster resolves to, against the installed
//! state.
//!
//! `arena plan` resolves from the signed channel index alone: the runtime
//! nades of the channel's shards, their `deps` / `provides` / `conflicts` /
//! `breaks`, the roster. Nothing is downloaded and nothing on disk is changed.
//! `arena why` and `arena show` use the same view to classify installed
//! records (signed release / local rebuild) and explain what requires what.
//!
//! Resolution is greedy, not a backtracking solver: each requirement takes the
//! highest matching version (the channel's default flavour — the first entry
//! listed for that package/version/slot — and an installed slot is preferred
//! when one matches). In a frozen channel that is enough; a requirement that
//! cannot be met comes back as an `Error::Resolve` naming who needs what.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use grin::{Fingerprint, Origin, Role};
use tcore::atom::{vercmp, Atom};

use crate::channel::{self, ChannelIndex, Loaded, NadeEntry};
use crate::depends::{normalize_dep, satisfied_by};
use crate::error::{Error, Result};
use crate::installed::{self, Record};

/// `version` as an atom spells it: `-rN` only when the revision is not 0.
pub fn entry_version(e: &NadeEntry) -> String {
    if e.revision == 0 {
        e.version.clone()
    } else {
        format!("{}-r{}", e.version, e.revision)
    }
}

/// `cat/pkg-version` (no operator): how a package reads in a sentence.
pub fn entry_label(e: &NadeEntry) -> String {
    format!("{}-{}", e.cp, entry_version(e))
}

fn slot_of(want: &str) -> (&str, Option<&str>) {
    match want.split_once('/') {
        Some((s, sub)) => (s, Some(sub)),
        None => (want, None),
    }
}

fn slot_matches(want: &str, e: &NadeEntry) -> bool {
    let (s, sub) = slot_of(want);
    e.slot == s && sub.map_or(true, |sub| e.subslot == sub)
}

/// Does the shard entry satisfy a dependency string?
///
/// Either the dependency names the entry's `cat/pkg` (atom grammar, with the
/// `cat/pkg>=1.2` spelling normalised first, an optional `:slot` or
/// `:slot/subslot`), or it is one of the entry's `provides` verbatim (a
/// virtual like `virtual/libc`, or a SONAME like `libfoo.so.1`).
pub fn entry_satisfies(dep: &str, e: &NadeEntry) -> bool {
    let d = dep.trim();
    if d.is_empty() {
        return false;
    }
    if e.provides.iter().any(|p| p == d) {
        return true;
    }
    let norm = normalize_dep(d);
    let Ok(atom) = Atom::parse(&norm) else {
        return false;
    };
    let Some((cat, pkg)) = e.cp.split_once('/') else {
        return false;
    };
    if !atom.matches_cp(cat, pkg) {
        return false;
    }
    let v = entry_version(e);
    if !atom.matches(cat, pkg, Some(&v)) {
        return false;
    }
    match &atom.slot {
        Some(s) => slot_matches(s, e),
        None => true,
    }
}

/// Why a nade is in the resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A top-level atom of the roster (or of what the user asked to plan).
    Roster,
    /// Pulled in by another package's dependency.
    Dep { by: String, dep: String },
}

impl Reason {
    pub fn text(&self) -> String {
        match self {
            Reason::Roster => "roster".to_string(),
            Reason::Dep { by, dep } => format!("{by} needs {dep}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Chosen {
    pub entry: NadeEntry,
    pub reason: Reason,
}

/// The channel's chosen nades and their install order (dependencies first).
#[derive(Debug)]
pub struct Resolution {
    pub chosen: BTreeMap<(String, String), Chosen>,
    pub order: Vec<(String, String)>,
}

struct PoolEntry {
    e: NadeEntry,
    default: bool,
    seq: usize,
}

fn pool_of(loaded: &Loaded) -> Vec<PoolEntry> {
    let mut pool: Vec<PoolEntry> = Vec::new();
    let mut seen: BTreeSet<(String, String, u32, String)> = BTreeSet::new();
    for shard in loaded.shards.values() {
        for e in &shard.nades {
            if e.role != Role::Runtime {
                continue;
            }
            let key = (e.cp.clone(), e.version.clone(), e.revision, e.slot.clone());
            let default = seen.insert(key);
            let seq = pool.len();
            pool.push(PoolEntry {
                e: e.clone(),
                default,
                seq,
            });
        }
    }
    pool
}

/// Default flavours are the first entry for a (cp, version, revision, slot);
/// the rest of the channel's variants for that build are alternates `plan`
/// does not take.
fn default_only(pool: &[PoolEntry]) -> Vec<&PoolEntry> {
    pool.iter().filter(|p| p.default).collect()
}

fn who(reason: &Reason) -> String {
    match reason {
        Reason::Roster => "roster".to_string(),
        Reason::Dep { by, .. } => by.clone(),
    }
}

/// Resolve `roots` against the channel: every runtime nade they need, chosen
/// and ordered. `records` (the installed state) only steer the choice of slot
/// and version; they add no requirements.
pub fn resolve(loaded: &Loaded, records: &[Record], roots: &[String]) -> Result<Resolution> {
    let pool = pool_of(loaded);
    let defaults = default_only(&pool);
    struct Q {
        dep: String,
        reason: Reason,
    }
    let mut queue: VecDeque<Q> = VecDeque::new();
    for r in roots {
        queue.push_back(Q {
            dep: r.clone(),
            reason: Reason::Roster,
        });
    }
    let mut chosen: BTreeMap<(String, String), Chosen> = BTreeMap::new();

    while let Some(q) = queue.pop_front() {
        let dep = q.dep.trim();
        if dep.is_empty() {
            continue;
        }
        if chosen.values().any(|c| entry_satisfies(dep, &c.entry)) {
            continue;
        }
        let mut cands: Vec<&PoolEntry> = defaults
            .iter()
            .copied()
            .filter(|p| entry_satisfies(dep, &p.e))
            .collect();
        if cands.is_empty() {
            return Err(Error::Resolve(format!(
                "{} needs {dep}, and no runtime nade in channel {} satisfies it",
                who(&q.reason),
                loaded.index.channel
            )));
        }
        // Prefer a slot the machine already has installed.
        let installed: Vec<&PoolEntry> = cands
            .iter()
            .copied()
            .filter(|p| records.iter().any(|r| r.cp == p.e.cp && r.slot == p.e.slot))
            .collect();
        if !installed.is_empty() {
            cands = installed;
        }
        // Highest version; ties go to the first entry in shard order.
        let mut best = cands[0];
        for c in &cands[1..] {
            let ord = vercmp(&entry_version(&c.e), &entry_version(&best.e));
            if ord == Ordering::Greater || (ord == Ordering::Equal && c.seq < best.seq) {
                best = c;
            }
        }
        let key = (best.e.cp.clone(), best.e.slot.clone());
        if let Some(existing) = chosen.get(&key) {
            return Err(Error::Resolve(format!(
                "{} needs {dep}, but {} is already chosen for {}:{} and does not satisfy it",
                who(&q.reason),
                entry_label(&existing.entry),
                key.0,
                key.1
            )));
        }
        for d in &best.e.deps {
            if !d.trim().is_empty() {
                queue.push_back(Q {
                    dep: d.clone(),
                    reason: Reason::Dep {
                        by: entry_label(&best.e),
                        dep: d.clone(),
                    },
                });
            }
        }
        chosen.insert(
            key,
            Chosen {
                entry: best.e.clone(),
                reason: q.reason,
            },
        );
    }

    // conflicts / breaks between anything that would be installed together
    let entries: Vec<&Chosen> = chosen.values().collect();
    for a in &entries {
        for b in &entries {
            if a.entry.cp == b.entry.cp && a.entry.slot == b.entry.slot {
                continue;
            }
            for c in &a.entry.conflicts {
                if entry_satisfies(c, &b.entry) {
                    return Err(Error::Resolve(format!(
                        "conflict: {} conflicts with {} ({c})",
                        entry_label(&a.entry),
                        entry_label(&b.entry)
                    )));
                }
            }
            for br in &a.entry.breaks {
                if entry_satisfies(br, &b.entry) {
                    return Err(Error::Resolve(format!(
                        "breaks: {} breaks {} ({br})",
                        entry_label(&a.entry),
                        entry_label(&b.entry)
                    )));
                }
            }
        }
    }

    let order = topo_order(&chosen);
    Ok(Resolution { chosen, order })
}

/// Dependencies before dependents; ties (and cycles) by (cp, slot).
fn topo_order(chosen: &BTreeMap<(String, String), Chosen>) -> Vec<(String, String)> {
    let mut deps_of: BTreeMap<(String, String), BTreeSet<(String, String)>> = BTreeMap::new();
    for (k, c) in chosen {
        for dep in &c.entry.deps {
            for (k2, c2) in chosen {
                if k2 != k && entry_satisfies(dep, &c2.entry) {
                    deps_of.entry(k.clone()).or_default().insert(k2.clone());
                }
            }
        }
    }
    let mut remaining: BTreeMap<(String, String), usize> = chosen
        .keys()
        .map(|k| (k.clone(), deps_of.get(k).map(|s| s.len()).unwrap_or(0)))
        .collect();
    let mut ready: BTreeSet<(String, String)> = remaining
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut out: Vec<(String, String)> = Vec::new();
    while let Some(k) = ready.iter().next().cloned() {
        ready.remove(&k);
        out.push(k.clone());
        let mut became = Vec::new();
        for (k2, n) in remaining.iter_mut() {
            if *n == 0 {
                continue;
            }
            if deps_of.get(k2).map_or(false, |s| s.contains(&k)) {
                *n -= 1;
                if *n == 0 {
                    became.push(k2.clone());
                }
            }
        }
        for k2 in became {
            ready.insert(k2);
        }
    }
    if out.len() < chosen.len() {
        // a dependency cycle: what is left goes in key order
        for k in chosen.keys() {
            if !out.contains(k) {
                out.push(k.clone());
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// plan

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Install,
    Replace,
    Reinstall,
}

impl ActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ActionKind::Install => "install",
            ActionKind::Replace => "replace",
            ActionKind::Reinstall => "reinstall",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Action {
    pub kind: ActionKind,
    pub atom: String,
    pub cp: String,
    pub slot: String,
    /// The installed atom being replaced (or reinstalled), when there was one.
    pub from: Option<String>,
    pub nade_id: String,
    pub size: u64,
    pub reason: Reason,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub channel: String,
    pub signed: String,
    pub fingerprint: Fingerprint,
    pub fingerprint_digest: String,
    /// True when a `FINGERPRINT` pin from arena.conf was checked and matched.
    pub pinned: bool,
    pub actions: Vec<Action>,
    pub unchanged: Vec<String>,
    /// Installed records that are not in this channel's closure (left alone).
    pub extra: Vec<String>,
}

fn make_action(kind: ActionKind, from: Option<String>, e: &NadeEntry, reason: &Reason) -> Action {
    Action {
        kind,
        atom: e.atom.clone(),
        cp: e.cp.clone(),
        slot: e.slot.clone(),
        from,
        nade_id: e.nade_id.clone(),
        size: e.size,
        reason: reason.clone(),
    }
}

/// The plan for a loaded channel and a set of requested roots, compared with
/// the installed records.
pub fn plan_loaded(
    loaded: &Loaded,
    records: &[Record],
    roots: &[String],
    pinned: bool,
) -> Result<Plan> {
    let res = resolve(loaded, records, roots)?;
    let mut actions: Vec<Action> = Vec::new();
    let mut unchanged: Vec<String> = Vec::new();
    for key in &res.order {
        let ch = &res.chosen[key];
        let e = &ch.entry;
        let rec = records.iter().find(|r| r.cp == e.cp && r.slot == e.slot);
        match rec {
            None => actions.push(make_action(ActionKind::Install, None, e, &ch.reason)),
            Some(r) if r.nade_id == e.nade_id => unchanged.push(e.atom.clone()),
            Some(r) if r.atom == e.atom => actions.push(make_action(
                ActionKind::Reinstall,
                Some(r.atom.clone()),
                e,
                &ch.reason,
            )),
            Some(r) => actions.push(make_action(
                ActionKind::Replace,
                Some(r.atom.clone()),
                e,
                &ch.reason,
            )),
        }
    }
    let extra: Vec<String> = records
        .iter()
        .filter(|r| !res.chosen.contains_key(&(r.cp.clone(), r.slot.clone())))
        .map(|r| r.atom.clone())
        .collect();

    Ok(Plan {
        channel: loaded.channel.clone(),
        signed: loaded.signed.clone(),
        fingerprint: loaded.index.fingerprint.clone(),
        fingerprint_digest: channel::fingerprint_digest(&loaded.index.fingerprint),
        pinned,
        actions,
        unchanged,
        extra,
    })
}

/// `arena plan`: read the configured channel from the synced mirror, check the
/// fingerprint pin, and plan `roots` (the channel's roster when `None`).
pub fn plan(root: &Path, roots: Option<&[String]>) -> Result<Plan> {
    let cfg = crate::config::read(root);
    let channel = cfg.channel.as_deref().ok_or_else(|| {
        Error::Resolve("no CHANNEL is set in /etc/arena/arena.conf".to_string())
    })?;
    let loaded = channel::load(root, channel)?;
    channel::check_pin(&loaded.index.fingerprint, cfg.fingerprint.as_deref(), channel)?;
    let records = installed::list(root)?;
    let requested: Vec<String> = match roots {
        Some(r) => r.to_vec(),
        None => loaded.index.roster.clone(),
    };
    plan_loaded(&loaded, &records, &requested, cfg.fingerprint.is_some())
}

// ---------------------------------------------------------------------------
// classification, dependents, roster

/// How an installed record relates to the signed channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// origin release · nade_id listed in the signed shard · loadout = the design.
    SignedRelease,
    /// origin local · loadout = the channel design.
    LocalDesignUnchanged,
    /// origin local · no loadout, or one differing from the design.
    LocalLoadoutModified,
    /// Not the signed release; the reason says why.
    NotRelease(String),
}

impl Verdict {
    pub fn text(&self) -> String {
        match self {
            Verdict::SignedRelease => "signed release".to_string(),
            Verdict::LocalDesignUnchanged => "local rebuild, design unchanged".to_string(),
            Verdict::LocalLoadoutModified => "local rebuild, loadout modified".to_string(),
            Verdict::NotRelease(why) => format!("not a release ({why})"),
        }
    }
}

/// Classify an installed record against a loaded channel.
pub fn classify(rec: &Record, loaded: &Loaded) -> Verdict {
    let listed = loaded.find_nade(&rec.cp, &rec.nade_id).is_some();
    let design_ok = rec.loadout.as_deref() == Some(loaded.index.design.blake3.as_str());
    match rec.origin {
        Origin::Release => {
            if listed && design_ok {
                Verdict::SignedRelease
            } else if !listed {
                Verdict::NotRelease("nade_id is not listed in this channel's shards".to_string())
            } else {
                Verdict::NotRelease("loadout differs from the channel design".to_string())
            }
        }
        Origin::Local => {
            if design_ok {
                Verdict::LocalDesignUnchanged
            } else {
                Verdict::LocalLoadoutModified
            }
        }
    }
}

/// Installed packages whose `deps` are satisfied by `target`, with the dep
/// string that does it (sorted by cp). A package never depends on its own cp.
pub fn dependents<'a>(records: &'a [Record], target: &Record) -> Vec<(&'a Record, String)> {
    let mut out: Vec<(&'a Record, String)> = Vec::new();
    for q in records {
        if q.cp == target.cp {
            continue;
        }
        for dep in &q.deps {
            if satisfied_by(dep, target) {
                out.push((q, dep.clone()));
                break;
            }
        }
    }
    out.sort_by(|a, b| (a.0.cp.as_str(), a.1.as_str()).cmp(&(b.0.cp.as_str(), b.1.as_str())));
    out
}

/// Does the channel's roster name `cp` (any atom that matches the package)?
pub fn roster_has(index: &ChannelIndex, cp: &str) -> bool {
    let Some((cat, pkg)) = cp.split_once('/') else {
        return false;
    };
    index.roster.iter().any(|a| {
        let norm = normalize_dep(a);
        match Atom::parse(&norm) {
            Ok(atom) => atom.matches_cp(cat, pkg),
            Err(_) => false,
        }
    })
}
