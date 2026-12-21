// SPDX-License-Identifier: GPL-2.0-or-later
//! Portage atom parsing, minimal rendering, matching and specificity ordering.
//!
//! Grammar subset (package.* config atoms): `[>=|<=|=|~|>|<] cat/pkg [-ver] [:slot] [::repo]`.
//! A version requires an operator in Portage; a bare `cat/pkg-1.2.3` given by the
//! user is normalised to the minimal exact atom `=cat/pkg-1.2.3`.

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Cp,     // cat/pkg or cat/pkg:slot
    Eq,     // =cat/pkg-1.2.3
    Tilde,  // ~cat/pkg-1.2.3 (any revision of that version)
    Prefix, // =cat/pkg-1.2.3* (version prefix)
    Ge,
    Le,
    Gt,
    Lt,
}

impl Op {
    fn prefix(self) -> &'static str {
        match self {
            Op::Cp => "",
            Op::Eq => "=",
            Op::Tilde => "~",
            Op::Prefix => "=",
            Op::Ge => ">=",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Lt => "<",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Atom {
    pub op: Op,
    pub category: String,
    pub package: String,
    pub version: Option<String>,
    pub slot: Option<String>,
    pub repo: Option<String>,
}

fn valid_part(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    let b = s.as_bytes();
    if !(b[0].is_ascii_alphanumeric() || b[0] == b'_') {
        return false;
    }
    s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '.' | '-'))
}

fn valid_repo(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

fn valid_slot(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '/'))
}

pub fn valid_version(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if !s.as_bytes()[0].is_ascii_digit() {
        return false;
    }
    if s.ends_with('.') || s.ends_with('-') || s.contains("..") {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Split `pkgpart` into package name and version (version begins at the last
/// `-` whose suffix starts with a digit and validates).
fn split_pkg_version(pkgpart: &str) -> (&str, Option<&str>) {
    let mut i = pkgpart.len();
    while let Some(pos) = pkgpart[..i].rfind('-') {
        let suffix = &pkgpart[pos + 1..];
        if pos > 0 && valid_version(suffix) {
            // an all-digit suffix is still a version ("foo-2"), which is how
            // Portage's catpkgsplit reads it too.
            return (&pkgpart[..pos], Some(suffix));
        }
        i = pos;
    }
    (pkgpart, None)
}

/// Public helper: split `cat/pkg[-ver]` into (category, package, version).
pub fn split_cpv(input: &str) -> Result<(String, String, Option<String>), String> {
    let s = input.trim();
    if !s.contains('/') {
        return Err(format!("not a package name (expected cat/pkg): {input}"));
    }
    let (cat, pkgpart) = s.split_once('/').ok_or_else(|| format!("invalid package name: {input}"))?;
    if pkgpart.contains('/') {
        return Err(format!("invalid package name: {input}"));
    }
    let (pkg, ver) = split_pkg_version(pkgpart);
    Ok((cat.to_string(), pkg.to_string(), ver.map(str::to_string)))
}

impl Atom {
    /// Parse a package.* atom. Accepts the user shorthand where a bare
    /// `cat/pkg-1.2.3` is normalised to `=cat/pkg-1.2.3`.
    pub fn parse(input: &str) -> Result<Atom, String> {
        let input = input.trim();
        if input.is_empty() {
            return Err("empty atom".into());
        }
        if input.starts_with('!') {
            return Err(format!(
                "blocker atoms are not valid in package.* files: {input}"
            ));
        }

        let (before_repo, repo) = match input.rfind("::") {
            Some(i) => (&input[..i], Some(&input[i + 2..])),
            None => (input, None),
        };
        if let Some(r) = repo {
            if !valid_repo(r) {
                return Err(format!("invalid repository name in atom: {input}"));
            }
        }

        let (body, slot) = match before_repo.find(':') {
            Some(i) => {
                let s = &before_repo[i + 1..];
                if !valid_slot(s) {
                    return Err(format!("invalid slot in atom: {input}"));
                }
                (&before_repo[..i], Some(s.to_string()))
            }
            None => (before_repo, None),
        };

        let (op0, rest) = if let Some(r) = body.strip_prefix(">=") {
            (Op::Ge, r)
        } else if let Some(r) = body.strip_prefix("<=") {
            (Op::Le, r)
        } else if let Some(r) = body.strip_prefix('=') {
            (Op::Eq, r)
        } else if let Some(r) = body.strip_prefix('~') {
            (Op::Tilde, r)
        } else if let Some(r) = body.strip_prefix('>') {
            (Op::Gt, r)
        } else if let Some(r) = body.strip_prefix('<') {
            (Op::Lt, r)
        } else {
            (Op::Cp, body)
        };

        let (category, pkgpart) = rest
            .split_once('/')
            .ok_or_else(|| format!("expected cat/pkg: {input}"))?;
        if pkgpart.contains('/') {
            return Err(format!("unexpected '/': {input}"));
        }

        // wildcard atom, e.g. */*
        if category == "*" || pkgpart == "*" {
            if category != "*" || pkgpart != "*" {
                return Err(format!("only */* is accepted as a wildcard atom: {input}"));
            }
            if op0 != Op::Cp || slot.is_some() || repo.is_some() {
                return Err(format!("wildcard atom must be plain */*: {input}"));
            }
            return Ok(Atom {
                op: Op::Cp,
                category: "*".into(),
                package: "*".into(),
                version: None,
                slot: None,
                repo: None,
            });
        }

        if !valid_part(category) {
            return Err(format!("invalid category: {input}"));
        }

        // `cat/pkg-1.2.3*` and `=cat/pkg-1.2.3*` are the version-prefix
        // forms (`*` is not part of a version, so strip it before splitting).
        let mut op0 = op0;
        let mut pkgpart = pkgpart;
        if let Some(stripped) = pkgpart.strip_suffix('*') {
            if matches!(op0, Op::Cp | Op::Eq) {
                let (_, v) = split_pkg_version(stripped);
                if v.is_some() {
                    op0 = Op::Prefix;
                    pkgpart = stripped;
                } else {
                    return Err(format!("invalid version prefix: {input}"));
                }
            }
        }

        let (package, version) = split_pkg_version(pkgpart);
        if !valid_part(package) {
            return Err(format!("invalid package name: {input}"));
        }

        let mut op = op0;
        let version: Option<String> = version.map(str::to_string);

        // bare cat/pkg-ver → minimal exact atom
        if op0 == Op::Cp && version.is_some() {
            op = Op::Eq;
        }

        match op {
            Op::Cp => {
                if version.is_some() {
                    return Err(format!("internal: version without operator: {input}"));
                }
            }
            _ => {
                let Some(v) = &version else {
                    return Err(format!(
                        "operator '{}' requires a version: {input}",
                        op.prefix()
                    ));
                };
                if !valid_version(v) {
                    return Err(format!("invalid version: {input}"));
                }
            }
        }

        Ok(Atom {
            op,
            category: category.to_string(),
            package: package.to_string(),
            version,
            slot,
            repo: repo.map(str::to_string),
        })
    }

    pub fn cp(&self) -> String {
        format!("{}/{}", self.category, self.package)
    }

    /// Portage `best_match_to_list` specificity scale (higher is more specific).
    pub fn rank(&self) -> i32 {
        if self.category == "*" || self.package == "*" {
            return -2;
        }
        match self.op {
            Op::Cp => {
                if self.slot.is_some() {
                    3
                } else {
                    1
                }
            }
            Op::Ge | Op::Le | Op::Gt | Op::Lt => 2,
            Op::Prefix => 4,
            Op::Tilde => 5,
            Op::Eq => 6,
        }
    }

    pub fn matches_cp(&self, category: &str, package: &str) -> bool {
        let c = self.category == "*" || self.category == category;
        let p = self.package == "*" || self.package == package;
        c && p
    }

    /// Does this atom match a concrete candidate (cp + optional version)?
    pub fn matches(&self, category: &str, package: &str, ver: Option<&str>) -> bool {
        if !self.matches_cp(category, package) {
            return false;
        }
        let Some(want) = &self.version else {
            return true;
        };
        let Some(v) = ver else {
            // version-specific atom against a versionless candidate: it is
            // still listed in `why` (a fixable dependency), so report it.
            return true;
        };
        match self.op {
            Op::Cp => true,
            Op::Eq => v == want.as_str(),
            Op::Tilde => base_no_rev(v) == base_no_rev(want),
            Op::Prefix => v.starts_with(want.as_str()),
            Op::Ge => vercmp(v, want) != Ordering::Less,
            Op::Le => vercmp(v, want) != Ordering::Greater,
            Op::Gt => vercmp(v, want) == Ordering::Greater,
            Op::Lt => vercmp(v, want) == Ordering::Less,
        }
    }
}

impl fmt::Display for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}/{}", self.op.prefix(), self.category, self.package)?;
        if let Some(v) = &self.version {
            write!(f, "-{v}")?;
            if self.op == Op::Prefix {
                write!(f, "*")?;
            }
        }
        if let Some(s) = &self.slot {
            write!(f, ":{s}")?;
        }
        if let Some(r) = &self.repo {
            write!(f, "::{r}")?;
        }
        Ok(())
    }
}

impl PartialOrd for Atom {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Ordering by specificity (least → most specific) for sorting a package's
/// lines in a file. Equal ranks order by version.
impl Ord for Atom {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank()
            .cmp(&other.rank())
            .then_with(|| match (&self.version, &other.version) {
                (Some(a), Some(b)) => vercmp(a, b),
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            })
            .then_with(|| self.to_string().cmp(&other.to_string()))
    }
}

fn split_revision(v: &str) -> (&str, u32) {
    if let Some(pos) = v.rfind("-r") {
        let suffix = &v[pos + 2..];
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(n) = suffix.parse::<u32>() {
                return (&v[..pos], n);
            }
        }
    }
    (v, 0)
}

pub fn base_no_rev(v: &str) -> &str {
    split_revision(v).0
}

fn suffix_rank(s: &str) -> i32 {
    // Gentoo ordering: alpha < beta < pre < rc < (none) < p
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("_alpha") || lower.starts_with("alpha") {
        -4
    } else if lower.starts_with("_beta") || lower.starts_with("beta") {
        -3
    } else if lower.starts_with("_pre") || lower.starts_with("pre") {
        -2
    } else if lower.starts_with("_rc") || lower.starts_with("rc") {
        -1
    } else if lower.starts_with("_p") || lower.starts_with('p') {
        1
    } else if lower.is_empty() {
        0
    } else {
        // plain letter suffix (1.0a < 1.0b) → below a release
        if lower.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) {
            -5
        } else {
            0
        }
    }
}

fn leading_digits(s: &str) -> (u128, &str) {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    (s[..end].parse::<u128>().unwrap_or(0), &s[end..])
}

fn compare_component(a: &str, b: &str) -> Ordering {
    let (na, ra) = leading_digits(a);
    let (nb, rb) = leading_digits(b);
    na.cmp(&nb).then_with(|| {
        let (sa, sb) = (suffix_rank(ra), suffix_rank(rb));
        sa.cmp(&sb).then_with(|| {
            if sa == sb && sa < 0 {
                // e.g. _rc1 vs _rc2: compare the digits that follow
                let ta: String = ra.chars().filter(|c| c.is_ascii_digit()).collect();
                let tb: String = rb.chars().filter(|c| c.is_ascii_digit()).collect();
                let x = ta.parse::<u128>().unwrap_or(0);
                let y = tb.parse::<u128>().unwrap_or(0);
                x.cmp(&y)
            } else {
                Ordering::Equal
            }
        })
    })
}

/// Simplified Gentoo version comparison: numeric dot components, known
/// suffixes (alpha/beta/pre/rc/p), letter suffixes, then -rN revision.
pub fn vercmp(a: &str, b: &str) -> Ordering {
    let (ab, ar) = split_revision(a);
    let (bb, br) = split_revision(b);
    let ac: Vec<&str> = ab.split('.').collect();
    let bc: Vec<&str> = bb.split('.').collect();
    for i in 0..ac.len().max(bc.len()) {
        let x = ac.get(i).copied().unwrap_or("");
        let y = bc.get(i).copied().unwrap_or("");
        let c = if x.is_empty() {
            // a is shorter: treat missing as 0 with no suffix
            compare_component("0", y)
        } else if y.is_empty() {
            compare_component(x, "0")
        } else {
            compare_component(x, y)
        };
        if c != Ordering::Equal {
            return c;
        }
    }
    ar.cmp(&br)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Atom {
        Atom::parse(s).unwrap()
    }

    #[test]
    fn bare_cpv_normalises_to_exact() {
        assert_eq!(p("sci-ml/ggml-1.2.3").to_string(), "=sci-ml/ggml-1.2.3");
        assert_eq!(p("sci-ml/ggml-1.2.3").op, Op::Eq);
    }

    #[test]
    fn minimal_forms_render() {
        assert_eq!(p("sci-ml/ggml").to_string(), "sci-ml/ggml");
        assert_eq!(p(">=sci-ml/ggml-1.2.3::allen").to_string(), ">=sci-ml/ggml-1.2.3::allen");
        assert_eq!(p("~sci-ml/ggml-1.2.3").to_string(), "~sci-ml/ggml-1.2.3");
        assert_eq!(p("=sci-ml/ggml-1.2.3*").to_string(), "=sci-ml/ggml-1.2.3*");
        assert_eq!(p("sci-ml/ggml:0::allen").to_string(), "sci-ml/ggml:0::allen");
        let mut with_slot = p("sci-ml/ggml-1.2.3");
        with_slot.slot = Some("0".into());
        assert_eq!(with_slot.to_string(), "=sci-ml/ggml-1.2.3:0");
        assert_eq!(p("*/*").to_string(), "*/*");
    }

    #[test]
    fn version_requires_operator_in_portage_but_shorthand_is_exact() {
        assert!(Atom::parse(">=sci-ml/ggml").is_err());
        assert!(Atom::parse("sci-ml/ggml-1.2.3").is_ok());
        assert_eq!(Atom::parse("sci-ml/ggml-1.2.3").unwrap().op, Op::Eq);
    }

    #[test]
    fn rejects_blockers_and_bad_forms() {
        assert!(Atom::parse("!sci-ml/ggml").is_err());
        assert!(Atom::parse("sci-ml/ggml[foo]").is_err());
        assert!(Atom::parse("ggml").is_err());
        assert!(Atom::parse("sci-ml/ggml-1.2.3*").is_ok()); // bare prefix → exact? see below
    }

    #[test]
    fn bare_cpv_with_star_is_prefix() {
        // "sci-ml/ggml-1.2.3*" has no '=' so it is not legal Portage syntax;
        // normalise: no operator + trailing '*' → version prefix =cat/pkg-1.2.3*
        let a = Atom::parse("sci-ml/ggml-1.2.3*").unwrap();
        assert_eq!(a.op, Op::Prefix);
        assert_eq!(a.to_string(), "=sci-ml/ggml-1.2.3*");
    }

    #[test]
    fn rank_scale_matches_portage_order() {
        let ordered = [
            "sci-ml/ggml",
            "<=sci-ml/ggml-1.2.3",
            ">=sci-ml/ggml-1.2.3",
            "=sci-ml/ggml-1.2.3*",
            "~sci-ml/ggml-1.2.3",
            "=sci-ml/ggml-1.2.3",
        ];
        let mut atoms: Vec<Atom> = ordered.iter().map(|s| p(s)).collect();
        atoms.sort();
        assert_eq!(
            atoms.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            ordered.iter().map(|s| p(s).to_string()).collect::<Vec<_>>()
        );
        assert_eq!(p("sci-ml/ggml:0").rank(), 3);
        assert!(p("sci-ml/ggml:0").rank() < p("=sci-ml/ggml-1.2.3*").rank());
        assert_eq!(p("=sci-ml/ggml-1.2.3").rank(), 6);
    }

    #[test]
    fn exact_is_not_tilde() {
        let exact = p("=sci-ml/ggml-1.2.3");
        let tilde = p("~sci-ml/ggml-1.2.3");
        let prefix = p("=sci-ml/ggml-1.2.3*");
        let ge = p(">=sci-ml/ggml-1.2.3");
        let le = p("<=sci-ml/ggml-1.2.3");
        let cp = p("sci-ml/ggml");
        let cand = |v| exact.matches("sci-ml", "ggml", Some(v));
        // matches Portage's table checked earlier
        assert!(cand("1.2.3"));
        assert!(!cand("1.2.3-r1"));
        assert!(!cand("1.2.4"));
        assert!(tilde.matches("sci-ml", "ggml", Some("1.2.3-r1")));
        assert!(!tilde.matches("sci-ml", "ggml", Some("1.2.4")));
        assert!(prefix.matches("sci-ml", "ggml", Some("1.2.3-r1")));
        assert!(!prefix.matches("sci-ml", "ggml", Some("1.2.4")));
        assert!(ge.matches("sci-ml", "ggml", Some("1.3.0")));
        assert!(!ge.matches("sci-ml", "ggml", Some("1.2.2")));
        assert!(le.matches("sci-ml", "ggml", Some("1.2.2")));
        assert!(!le.matches("sci-ml", "ggml", Some("1.2.3-r1")));
        assert!(cp.matches("sci-ml", "ggml", Some("1.2.2")));
        assert!(cp.matches("sci-ml", "ggml", None));
    }

    #[test]
    fn version_ordering() {
        assert!(vercmp("1.2.3", "1.2.4") == Ordering::Less);
        assert!(vercmp("1.2.10", "1.2.9") == Ordering::Greater);
        assert!(vercmp("1.2.3", "1.2.3-r1") == Ordering::Less);
        assert!(vercmp("1.2.3_rc1", "1.2.3") == Ordering::Less);
        assert!(vercmp("1.2.3_p1", "1.2.3") == Ordering::Greater);
        assert!(vercmp("1.0a", "1.0") == Ordering::Less);
    }
}
