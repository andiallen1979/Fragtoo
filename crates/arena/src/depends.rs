// SPDX-License-Identifier: GPL-2.0-or-later
//! Reverse-dependency checks for `arena frag`.
//!
//! An installed record carries the package's `deps` and `provides` exactly as the
//! signed manifest declared them. Removing a package is refused when another
//! installed package has a dependency that only the package being removed
//! satisfies — unless the admin passes `--break-deps`, which is reported.
//!
//! A dependency is an atom (`cat/pkg`, `>=cat/pkg-1.2`, `=cat/pkg-1.2`, the
//! Arch-style `cat/pkg>=1.2`, with an optional `:slot` or `:slot/subslot`), or a
//! virtual or SONAME name (`virtual/kernel`, `libfoo.so.1`) that matches one of
//! the installed package's `provides` entries.

use std::path::Path;

use tcore::atom::Atom;

use crate::error::Result;
use crate::installed::{self, Record};

/// One installed package that would be left with an unsatisfied dependency.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Dependent {
    /// The package that depends on the one being removed.
    pub cp: String,
    /// The dependency, as it is written in that package's `deps`.
    pub dep: String,
}

/// Rewrite an Arch-style dependency (`cat/pkg>=1.2`) into the atom grammar
/// `tcore::atom` parses (`>=cat/pkg-1.2`). A dependency that already starts
/// with an operator, or carries none, is returned trimmed and unchanged.
pub fn normalize_dep(dep: &str) -> String {
    let s = dep.trim();
    if s.is_empty() {
        return String::new();
    }
    if s.starts_with(">=")
        || s.starts_with("<=")
        || s.starts_with('>')
        || s.starts_with('<')
        || s.starts_with('=')
        || s.starts_with('~')
    {
        return s.to_string();
    }
    let Some(slash) = s.find('/') else {
        return s.to_string();
    };
    let Some(rel) = s[slash + 1..].find(|c: char| matches!(c, '<' | '>' | '=' | '~')) else {
        return s.to_string();
    };
    let at = slash + 1 + rel;
    let bytes = s.as_bytes();
    let op_len = if matches!(bytes[at], b'>' | b'<') && bytes.get(at + 1) == Some(&b'=') {
        2
    } else {
        1
    };
    let op = &s[at..at + op_len];
    let version = &s[at + op_len..];
    if version.is_empty() {
        return s.to_string();
    }
    let cp = &s[..at];
    format!("{op}{cp}-{version}")
}

/// Does `want` (a `:slot` or `:slot/subslot` qualifier) match the record?
fn slot_matches(want: &str, rec: &Record) -> bool {
    match want.split_once('/') {
        Some((slot, sub)) => rec.slot == slot && rec.subslot == sub,
        None => rec.slot == want,
    }
}

/// Does the installed package `rec` satisfy the dependency `dep`?
pub fn satisfied_by(dep: &str, rec: &Record) -> bool {
    let dep = dep.trim();
    if dep.is_empty() {
        return false;
    }
    // A virtual (`virtual/kernel`) or a SONAME (`libfoo.so.1`): an exact match
    // against what the package says it provides.
    if rec.provides.iter().any(|p| p == dep) {
        return true;
    }
    let norm = normalize_dep(dep);
    match Atom::parse(&norm) {
        Ok(atom) => {
            let Some((cat, pkg)) = rec.cp.split_once('/') else {
                return false;
            };
            let ver = if rec.revision == 0 {
                rec.version.clone()
            } else {
                format!("{}-r{}", rec.version, rec.revision)
            };
            if !atom.matches(cat, pkg, Some(&ver)) {
                return false;
            }
            match &atom.slot {
                Some(s) => slot_matches(s, rec),
                None => true,
            }
        }
        Err(_) => rec.cp == dep || rec.provides.iter().any(|p| p == dep),
    }
}

/// Every package in `records` whose dependency is satisfied by `target` and by
/// no other record that stays installed. Sorted by (cp, dep), deduplicated.
pub fn dependents_among(records: &[Record], target: &Record) -> Vec<Dependent> {
    let mut out: Vec<Dependent> = Vec::new();
    for q in records {
        if q.cp == target.cp {
            continue;
        }
        for dep in &q.deps {
            if !satisfied_by(dep, target) {
                continue;
            }
            // Still satisfied by something else that remains installed?
            let still = records
                .iter()
                .any(|r| r.cp != target.cp && satisfied_by(dep, r));
            if !still {
                out.push(Dependent {
                    cp: q.cp.clone(),
                    dep: dep.clone(),
                });
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Would removing `cp` break an installed package? Reads the state under `root`.
pub fn dependents(root: &Path, cp: &str) -> Result<Vec<Dependent>> {
    let records = installed::list(root)?;
    let Some(target) = records.iter().find(|r| r.cp == cp) else {
        return Ok(Vec::new());
    };
    Ok(dependents_among(&records, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use grin::{Origin, Role};
    use std::collections::BTreeMap;

    fn rec(cp: &str, version: &str, provides: &[&str], deps: &[&str]) -> Record {
        Record {
            atom: format!("={cp}-{version}"),
            cp: cp.into(),
            version: version.into(),
            revision: 0,
            slot: "0".into(),
            subslot: "0".into(),
            role: Role::Runtime,
            origin: Origin::Local,
            nade_id: "00".repeat(32),
            loadout: None,
            kernel: None,
            installed_at: "2026-12-21T00:00:00Z".into(),
            owned: vec![],
            overridden: vec![],
            conffiles: BTreeMap::new(),
            alternatives: Vec::new(),
            deps: deps.iter().map(|s| s.to_string()).collect(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn arch_style_deps_are_rewritten_to_operator_first_atoms() {
        assert_eq!(normalize_dep("dev-libs/foo>=1.2"), ">=dev-libs/foo-1.2");
        assert_eq!(normalize_dep("dev-libs/foo<1.2"), "<dev-libs/foo-1.2");
        assert_eq!(normalize_dep("dev-libs/foo=1.2"), "=dev-libs/foo-1.2");
        assert_eq!(normalize_dep("dev-libs/foo>1.2"), ">dev-libs/foo-1.2");
        assert_eq!(normalize_dep("dev-libs/foo<=2"), "<=dev-libs/foo-2");
        assert_eq!(normalize_dep("  dev-libs/foo>=1.2  "), ">=dev-libs/foo-1.2");
        // already Portage-style: unchanged
        assert_eq!(normalize_dep(">=dev-libs/foo-1.2"), ">=dev-libs/foo-1.2");
        // no operator: unchanged
        assert_eq!(normalize_dep("virtual/kernel"), "virtual/kernel");
        assert_eq!(normalize_dep("dev-libs/foo"), "dev-libs/foo");
        assert_eq!(normalize_dep("libfoo.so.1"), "libfoo.so.1");
        assert_eq!(normalize_dep(""), "");
    }

    #[test]
    fn a_dep_matches_by_cp_version_slot_or_provides() {
        let r = rec("dev-libs/foo", "1.2", &["libfoo.so.1", "virtual/libfoo"], &[]);

        // by cp and version, either spelling
        assert!(satisfied_by("dev-libs/foo", &r));
        assert!(satisfied_by("dev-libs/foo>=1.2", &r));
        assert!(satisfied_by(">=dev-libs/foo-1.2", &r));
        assert!(satisfied_by("=dev-libs/foo-1.2", &r));
        assert!(!satisfied_by("dev-libs/foo>1.2", &r));
        assert!(!satisfied_by("dev-libs/foo>2.0", &r));
        assert!(!satisfied_by(">=dev-libs/foo-2.0", &r));
        assert!(!satisfied_by(">=dev-libs/bar-1.0", &r));

        // reverse-spelled operator ranges
        assert!(satisfied_by("dev-libs/foo<1.3", &r));
        assert!(!satisfied_by("dev-libs/foo<1.0", &r));

        // a slot qualifier
        assert!(satisfied_by("dev-libs/foo:0", &r));
        assert!(satisfied_by("dev-libs/foo:0/0", &r));
        assert!(!satisfied_by("dev-libs/foo:1", &r));

        // by provides: a SONAME and a virtual
        assert!(satisfied_by("libfoo.so.1", &r));
        assert!(satisfied_by("virtual/libfoo", &r));
        assert!(!satisfied_by("libfoo.so.2", &r));

        // an empty dep is never satisfied
        assert!(!satisfied_by("", &r));
    }

    #[test]
    fn a_revision_is_part_of_the_version_matched() {
        let mut r = rec("dev-libs/foo", "1.2", &[], &[]);
        r.revision = 3;
        r.atom = "=dev-libs/foo-1.2-r3".into();
        assert!(satisfied_by(">=dev-libs/foo-1.2", &r));
        assert!(satisfied_by(">=dev-libs/foo-1.2-r3", &r));
        assert!(!satisfied_by(">=dev-libs/foo-1.2-r4", &r));
        assert!(satisfied_by("=dev-libs/foo-1.2-r3", &r));
        assert!(!satisfied_by("=dev-libs/foo-1.2", &r));
    }

    #[test]
    fn a_dependent_is_found_only_when_no_other_provider_satisfies_the_dep() {
        let lib = rec("dev-libs/foo", "1.2", &["virtual/libfoo"], &[]);
        let app = rec("app-misc/app", "1.0", &[], &["virtual/libfoo"]);

        // the one provider leaving: app depends on lib
        let d = dependents_among(&[lib.clone(), app.clone()], &lib);
        assert_eq!(
            d,
            vec![Dependent {
                cp: "app-misc/app".into(),
                dep: "virtual/libfoo".into()
            }]
        );

        // a second provider: removing one is fine
        let lib2 = rec("dev-libs/foo-alt", "2.0", &["virtual/libfoo"], &[]);
        let records = [lib.clone(), lib2.clone(), app.clone()];
        assert!(dependents_among(&records, &lib).is_empty());
        // removing both providers is not one call, but with only the second left
        // it is the last one and app would break again
        let d2 = dependents_among(&[lib2.clone(), app.clone()], &lib2);
        assert_eq!(d2.len(), 1);
        assert_eq!(d2[0].cp, "app-misc/app");
    }

    #[test]
    fn an_unsatisfied_or_unrelated_dep_does_not_block_a_removal() {
        let lib = rec("dev-libs/foo", "1.0", &[], &[]);
        // app wants >=1.5: the installed 1.0 does not satisfy it, so removing 1.0 is fine
        let app = rec("app-misc/app", "1.0", &[], &["dev-libs/foo>=1.5"]);
        let other = rec("app-misc/other", "1.0", &[], &["dev-libs/bar"]);
        assert!(dependents_among(&[lib.clone(), app, other], &lib).is_empty());

        // the package itself is never its own dependent
        let selfdep = rec("dev-libs/foo", "1.0", &[], &["dev-libs/foo"]);
        assert!(dependents_among(&[selfdep.clone()], &selfdep).is_empty());

        // dependents_among only counts q != target.cp
        let r1 = rec("app-misc/x", "1.0", &[], &[]);
        let r2 = rec("app-misc/y", "1.0", &[], &[]);
        assert!(dependents_among(&[r1.clone(), r2], &r1).is_empty());
    }
}
