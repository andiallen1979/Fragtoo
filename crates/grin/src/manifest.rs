// SPDX-License-Identifier: GPL-2.0-or-later
//! The manifest: canonical JSON identifying what a nade is and what it was built from.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// Keys sorted bytewise, no insignificant whitespace, only integers / strings /
/// arrays / objects. The exact bytes are hashed into the preface.
pub fn canonical_json(v: &Value) -> Result<Vec<u8>> {
    let mut out = String::new();
    write_canonical(v, &mut out)?;
    Ok(out.into_bytes())
}

fn write_canonical(v: &Value, out: &mut String) -> Result<()> {
    match v {
        Value::Null => {
            return Err(Error::Manifest(
                "null is not allowed in a canonical manifest".into(),
            ))
        }
        Value::Bool(_) => {
            return Err(Error::Manifest(
                "booleans are not allowed in a canonical manifest".into(),
            ))
        }
        Value::Number(n) => {
            if !(n.is_i64() || n.is_u64()) {
                return Err(Error::Manifest(format!(
                    "only integers are allowed in a canonical manifest, got {n}"
                )));
            }
            out.push_str(&n.to_string());
        }
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap()),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap());
                out.push(':');
                write_canonical(&map[k.as_str()], out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// Parse manifest bytes, insisting they are exactly the canonical form.
pub fn parse_canonical(bytes: &[u8]) -> Result<Manifest> {
    let v: Value = serde_json::from_slice(bytes)
        .map_err(|e| Error::Manifest(format!("not valid JSON: {e}")))?;
    let canon = canonical_json(&v)?;
    if canon != bytes {
        return Err(Error::Manifest(
            "manifest bytes are not in canonical form".into(),
        ));
    }
    let m: Manifest = serde_json::from_value(v).map_err(|e| Error::Manifest(e.to_string()))?;
    m.validate()?;
    Ok(m)
}

/// How this nade came to exist. Inside the signed manifest, so it is a fact the
/// builder's signature covers, not a label a client attaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Built by `spawn` on the builder from the published design; shareable.
    Release,
    /// Rebuilt on a client from the map for that client's own fingerprint; never published.
    Local,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Release => "release",
            Origin::Local => "local",
        }
    }

    pub fn is_release(self) -> bool {
        self == Origin::Release
    }
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the envelope carries: an installable binary nade or a source pak.
/// `"bin"` | `"src"`, required — there is no default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A built binary package: the files a machine installs.
    Bin,
    /// A source package: the recipe and its source inputs.
    Src,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bin => "bin",
            Kind::Src => "src",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The packaging class of a binary nade — one field, no separate vocabulary.
/// `"runtime"` | `"dev"` | `"tool"`, required on `kind: "bin"`, never on `"src"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Programs, shared libraries, data, locale, units, conffiles — the userland.
    Runtime,
    /// Headers, static archives, the unversioned `.so` link, `.pc`, build glue.
    Dev,
    /// Compilers and build tools — `@kit` nades.
    Tool,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Runtime => "runtime",
            Role::Dev => "dev",
            Role::Tool => "tool",
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 64 lowercase hex digits: one BLAKE3-256 digest.
pub fn is_hex_hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// A conffile path a nade may declare: an `etc/…` file path — non-empty, starts
/// `etc/`, no NUL, no trailing `/`, and every component non-empty and neither
/// `.` nor `..`.
pub fn is_conffile_path(p: &str) -> bool {
    p.starts_with("etc/")
        && p.len() > 4
        && !p.ends_with('/')
        && !p.contains('\0')
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// An alternative group name: 1-64 bytes, starts alphanumeric, rest alphanumeric or
/// `. _ + -` (it becomes one `/etc/alternatives/<name>` entry).
pub fn valid_alternative_name(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'+' | b'-'))
}

/// A safe root-relative path: non-empty, no NUL, not absolute, no trailing `/`,
/// every component non-empty and neither `.` nor `..`.
pub fn is_safe_rel_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.ends_with('/')
        && !p.contains('\0')
        && p.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

/// A path arena keeps for itself: `/etc/alternatives/**` and `/var/lib/arena/**`.
fn is_reserved_path(p: &str) -> bool {
    p.starts_with("etc/alternatives/") || p.starts_with("var/lib/arena/")
}

/// Check an `alternatives` list on its own (a manifest's, or an installed record's):
/// entries sorted by `name` and unique; each name, link and path valid; link and path
/// different and outside arena's own directories; within a group the slaves sorted by
/// name and unique, none named like the master or sharing its link; and across the
/// whole list every group/slave name and every link path appears once.
pub fn validate_alternatives(alts: &[Alternative]) -> std::result::Result<(), String> {
    if alts.windows(2).any(|w| w[0].name >= w[1].name) {
        return Err("alternatives are not sorted by name and unique".into());
    }
    let mut names: Vec<&str> = Vec::new();
    let mut links: Vec<&str> = Vec::new();
    for a in alts {
        if !valid_alternative_name(&a.name) {
            return Err(format!("alternative name {:?} is not a group name", a.name));
        }
        for (what, p) in [("link", a.link.as_str()), ("path", a.path.as_str())] {
            if !is_safe_rel_path(p) {
                return Err(format!("alternative {:?} {what} {p:?} is not a safe relative path", a.name));
            }
            if is_reserved_path(p) {
                return Err(format!("alternative {:?} {what} {p:?} is in an arena-owned directory", a.name));
            }
        }
        if a.link == a.path {
            return Err(format!("alternative {:?}: link and path are the same ({:?})", a.name, a.link));
        }
        names.push(&a.name);
        links.push(&a.link);
        if a.slaves.windows(2).any(|w| w[0].name >= w[1].name) {
            return Err(format!("alternative {:?}: slaves are not sorted by name and unique", a.name));
        }
        for sl in &a.slaves {
            if !valid_alternative_name(&sl.name) {
                return Err(format!("alternative {:?}: slave name {:?} is not a group name", a.name, sl.name));
            }
            for (what, p) in [("link", sl.link.as_str()), ("path", sl.path.as_str())] {
                if !is_safe_rel_path(p) {
                    return Err(format!("alternative {:?} slave {:?} {what} {p:?} is not a safe relative path", a.name, sl.name));
                }
                if is_reserved_path(p) {
                    return Err(format!("alternative {:?} slave {:?} {what} {p:?} is in an arena-owned directory", a.name, sl.name));
                }
            }
            if sl.link == sl.path {
                return Err(format!("alternative {:?} slave {:?}: link and path are the same", a.name, sl.name));
            }
            names.push(&sl.name);
            links.push(&sl.link);
        }
    }
    names.sort_unstable();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err("two alternatives share one name (a group or slave name is used once)".into());
    }
    links.sort_unstable();
    if links.windows(2).any(|w| w[0] == w[1]) {
        return Err("two alternatives share one link path".into());
    }
    Ok(())
}

/// A `sys-kernel/*` package name that is a kernel package: the kernel nade itself
/// (`sys-kernel/<flavour>-linux`) or that kernel's headers nade
/// (`sys-kernel/<flavour>-linux-headers`). The flavour is the patch set the kernel was
/// built from — `fragtoo`, `vanilla`, `gentoo`, `debian`, … — and it is part of the
/// package name, so different flavours are different packages and install side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelPackage<'a> {
    /// `sys-kernel/<flavour>-linux`
    Kernel(&'a str),
    /// `sys-kernel/<flavour>-linux-headers`
    Headers(&'a str),
}

impl<'a> KernelPackage<'a> {
    /// The flavour part of the name (`fragtoo`, `gentoo`, …).
    pub fn flavour(self) -> &'a str {
        match self {
            KernelPackage::Kernel(f) | KernelPackage::Headers(f) => f,
        }
    }
}

/// Classify a `cp` as a kernel package. Flavour names are `[a-z0-9][a-z0-9.-]*` and do
/// not end in `-` or `.` (`rt-6.16` is fine); anything else under `sys-kernel/` is an
/// ordinary package (not `None` because of an error — just not a kernel package).
pub fn kernel_package(cp: &str) -> Option<KernelPackage<'_>> {
    let rest = cp.strip_prefix("sys-kernel/")?;
    let (flavour, headers) = match rest.strip_suffix("-linux-headers") {
        Some(f) => (f, true),
        None => (rest.strip_suffix("-linux")?, false),
    };
    let b = flavour.as_bytes();
    let valid = !b.is_empty()
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'.'
        })
        && !flavour.ends_with('-')
        && !flavour.ends_with('.');
    if !valid {
        return None;
    }
    Some(if headers {
        KernelPackage::Headers(flavour)
    } else {
        KernelPackage::Kernel(flavour)
    })
}

/// The kernel a kernel-related nade belongs to: the kernel nade itself
/// (`sys-kernel/<flavour>-linux`, e.g. `sys-kernel/fragtoo-linux`), its headers nade
/// (`sys-kernel/<flavour>-linux-headers`), and out-of-tree module nades. Identity is
/// `abi` — BLAKE3-256 over the upstream source tarball hash, the pak's recipe hash,
/// the final `.config` digest and the compiler identity (so two flavours built from
/// the same source are different abis). Absent on every nade that is not kernel-related
/// (firmware included — it has no ABI).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kernel {
    /// `uname -r`: `<upstream>-fragtoo.<abi8>`, e.g. `6.16.1-fragtoo.1a2b3c4d`.
    pub release: String,
    /// 64 lowercase hex digits.
    pub abi: String,
    /// BLAKE3 of the final merged `.config`; on a kernel nade
    /// (`sys-kernel/<flavour>-linux`) only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// e.g. `=sci-ml/ggml-1.2.3`
    pub atom: String,
    pub cp: String,
    pub version: String,
    #[serde(default)]
    pub revision: u32,
    pub slot: String,
    #[serde(default)]
    pub subslot: String,
    #[serde(default = "default_map")]
    pub map: String,
    pub channel: String,
    /// "bin" (an installable nade) or "src" (a source pak); required — no default.
    pub kind: Kind,
    /// "runtime" | "dev" | "tool"; required on `kind: "bin"`, absent on `"src"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    /// "release" or "local"; required — there is no default.
    pub origin: Origin,
    /// BLAKE3 of the canonical loadout document the build was rendered from
    /// (64 lowercase hex). A release nade must carry it and it must equal the
    /// channel index's `design.blake3`; for a local build absent means "unknown".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout: Option<String>,
    /// BLAKE3 over the applied user-patch digests in application order (64 lowercase
    /// hex); omitted when no user patches were applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patches: Option<String>,
    /// BLAKE3 of the combo's basis document — the recorded variant run this nade was
    /// cut from (per package `{cpv, use, configure, deps, slot}`; 64 lowercase hex).
    /// Omitted when the nade was not cut from a recorded combo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    /// Present on every kernel-related nade (kernel, headers, out-of-tree modules).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<Kernel>,
    /// Firmware families a module nade expects (`["iwlwifi"]`), so `plan` brings the
    /// `sys-firmware/linux-firmware-<family>` nade with it. Module nades only; each
    /// family name is a firmware directory name (`[a-z0-9][a-z0-9_-]*`, no duplicates,
    /// max 64 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<Vec<String>>,
    pub fingerprint: Fingerprint,
    #[serde(rename = "use")]
    pub use_flags: UseSet,
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    /// Atoms that must never be installed alongside this nade (dpkg Conflicts).
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// Atoms that must not be installed *in these versions* alongside this nade
    /// (dpkg Breaks) — typically cleared by upgrading the other package.
    #[serde(default)]
    pub breaks: Vec<String>,
    /// Configuration files: payload paths under `etc/` (sorted bytewise, unique)
    /// whose content is the admin's once installed. On upgrade an edited file is
    /// kept and the package's new version is written beside it (`<path>.nade-new`).
    /// Binary nades only; always serialized (empty list when none).
    #[serde(default)]
    pub conffiles: Vec<String>,
    /// Alternative links this nade offers (`update-alternatives` style). Binary
    /// nades only; always serialized (empty list when none). Sorted by `name`, unique.
    #[serde(default)]
    pub alternatives: Vec<Alternative>,
    pub built: Built,
    pub payload: PayloadInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<String>,
}

fn default_map() -> String {
    "fragtoo".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fingerprint {
    pub arch: String,
    pub march: String,
    pub cflags: String,
    pub abi: String,
    #[serde(rename = "use", default)]
    pub use_flags: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UseSet {
    #[serde(default)]
    pub on: Vec<String>,
    #[serde(default)]
    pub off: Vec<String>,
}

/// One alternative group member a nade declares (Debian update-alternatives style):
/// the group `name`, the generic `link` the group is reached by, the candidate `path`
/// this package puts up for it, its `priority` (higher wins), and optional `slaves`
/// that move with the master choice. `etc/alternatives/<name>` is the chosen target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternative {
    /// The group name: `etc/alternatives/<name>` holds the chosen target.
    pub name: String,
    /// The generic link, root-relative (`usr/bin/editor`).
    pub link: String,
    /// This package's candidate, a root-relative payload path (`usr/bin/vim`).
    pub path: String,
    /// Higher wins. Required.
    pub priority: i32,
    /// Slaves that follow the master choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slaves: Vec<SlaveAlternative>,
}

/// A slave link of an alternative group: `etc/alternatives/<name>` points at `path`
/// and `link` points at `etc/alternatives/<name>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlaveAlternative {
    /// The slave group name (`editor.1`).
    pub name: String,
    /// The slave's generic link (`usr/share/man/man1/editor.1`).
    pub link: String,
    /// The payload path it points at (`usr/share/man/man1/vim.1`).
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Built {
    /// RFC 3339, UTC. Also the mtime given to extracted files.
    pub at: String,
    pub by: String,
    #[serde(default)]
    pub recipe: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PayloadInfo {
    /// "zstd" or "none"
    pub codec: String,
    #[serde(default)]
    pub level: i32,
    #[serde(default)]
    pub entries: u64,
    #[serde(default)]
    pub bytes: u64,
}

impl Manifest {
    /// Reject manifests whose provenance fields contradict themselves.
    ///
    /// - `loadout`, `patches` and `basis`, when present, are exactly 64 lowercase hex
    ///   digits (a BLAKE3 digest).
    /// - `kernel`, when present: `abi` is 64 lowercase hex; `release` is
    ///   `<upstream>-fragtoo.<abi8>`; `config`, when present, is 64 lowercase hex and
    ///   only on a kernel nade (`sys-kernel/<flavour>-linux`, flavour `[a-z0-9][a-z0-9.-]*`),
    ///   which requires it and which cannot exist without a `kernel` object.
    /// - a kernel nade lists `virtual/kernel` in `provides`, and no other nade may.
    /// - `firmware`, when present, is a non-empty list of distinct family names, and
    ///   only a module nade (bin, with `kernel`, cp neither `sys-kernel/<flavour>-linux`
    ///   nor `sys-kernel/<flavour>-linux-headers`) may carry it.
    /// - `origin: "release"` must carry `loadout`: a release is always rendered from
    ///   the published design, and the hash is what ties the nade to it.
    /// - `origin: "local"` may omit `loadout` (= unknown); it is never a release.
    /// - every entry of `conflicts` and `breaks` is non-empty, contains `/` (it names a
    ///   cat/pkg) and has no ASCII whitespace or control characters.
    /// - `conffiles`, when non-empty: only on a bin nade, every entry an `etc/` file path
    ///   (`is_conffile_path`), sorted bytewise and unique; `pack` also requires each one
    ///   to be a regular file in the payload.
    /// `=cat/pkg-<version>` — or `=cat/pkg-<version>-rN` — the exact atom for this version.
    pub fn exact_atom(&self) -> String {
        if self.revision == 0 {
            format!("={}-{}", self.cp, self.version)
        } else {
            format!("={}-{}-r{}", self.cp, self.version, self.revision)
        }
    }

    pub fn validate(&self) -> Result<()> {
        match (self.kind, self.role) {
            (Kind::Bin, None) => {
                return Err(Error::Manifest(
                    "kind bin requires role (runtime, dev or tool)".into(),
                ))
            }
            (Kind::Src, Some(r)) => {
                return Err(Error::Manifest(format!(
                    "kind src (a pak) must not carry role {r}"
                )))
            }
            _ => {}
        }
        if self.role == Some(Role::Dev) {
            // The dev nade of a package depends on that package's runtime nade exactly:
            // `=cat/pkg-<ver>` in `deps` (the Debian `libfoo-dev -> libfooN (= version)` rule).
            let want = self.exact_atom();
            let found = self
                .deps
                .iter()
                .any(|d| d.split(':').next().unwrap_or(d) == want);
            if !found {
                return Err(Error::Manifest(format!(
                    "role dev requires its runtime in deps as {want}"
                )));
            }
        }
        for (key, list) in [("conflicts", &self.conflicts), ("breaks", &self.breaks)] {
            for a in list {
                if a.is_empty()
                    || !a.contains('/')
                    || a.bytes().any(|c| c <= b' ' || c == 0x7f)
                {
                    return Err(Error::Manifest(format!(
                        "{key} entry {a:?} is not a cat/pkg atom"
                    )));
                }
            }
        }
        if !self.conffiles.is_empty() {
            if self.kind != Kind::Bin {
                return Err(Error::Manifest(
                    "conffiles is for binary nades only (a pak carries no configuration files)".into(),
                ));
            }
            for p in &self.conffiles {
                if !is_conffile_path(p) {
                    return Err(Error::Manifest(format!(
                        "conffile {p:?} is not an etc/ file path"
                    )));
                }
            }
            if self.conffiles.windows(2).any(|w| w[0] >= w[1]) {
                return Err(Error::Manifest(
                    "conffiles are not sorted by path and unique".into(),
                ));
            }
        }
        if !self.alternatives.is_empty() {
            if self.kind != Kind::Bin {
                return Err(Error::Manifest(
                    "alternatives is for binary nades only (a pak carries no alternative links)".into(),
                ));
            }
            validate_alternatives(&self.alternatives).map_err(Error::Manifest)?;
        }
        if let Some(h) = &self.loadout {
            if !is_hex_hash(h) {
                return Err(Error::Manifest(format!(
                    "loadout {h:?} is not 64 lowercase hex digits"
                )));
            }
        } else if self.origin.is_release() {
            return Err(Error::Manifest(
                "origin release requires loadout (the design hash)".into(),
            ));
        }
        if let Some(p) = &self.patches {
            if !is_hex_hash(p) {
                return Err(Error::Manifest(format!(
                    "patches {p:?} is not 64 lowercase hex digits"
                )));
            }
        }
        if let Some(b) = &self.basis {
            if !is_hex_hash(b) {
                return Err(Error::Manifest(format!(
                    "basis {b:?} is not 64 lowercase hex digits"
                )));
            }
        }
        match &self.kernel {
            Some(k) => {
                if !is_hex_hash(&k.abi) {
                    return Err(Error::Manifest(format!(
                        "kernel.abi {:?} is not 64 lowercase hex digits",
                        k.abi
                    )));
                }
                if k.release.is_empty()
                    || k.release
                        .bytes()
                        .any(|c| c <= b' ' || c == 0x7f || c == b'/')
                {
                    return Err(Error::Manifest(format!(
                        "kernel.release {:?} is not a release string",
                        k.release
                    )));
                }
                let want = format!("-fragtoo.{}", &k.abi[..8]);
                if !k.release.ends_with(&want) {
                    return Err(Error::Manifest(format!(
                        "kernel.release {:?} must end with {want:?} (<upstream>-fragtoo.<abi8>)",
                        k.release
                    )));
                }
                match &k.config {
                    Some(c) => {
                        if !is_hex_hash(c) {
                            return Err(Error::Manifest(format!(
                                "kernel.config {c:?} is not 64 lowercase hex digits"
                            )));
                        }
                        if !matches!(self.kernel_package(), Some(KernelPackage::Kernel(_))) {
                            return Err(Error::Manifest(format!(
                                "kernel.config is for the kernel nade only (cp is {:?}, not sys-kernel/<flavour>-linux)",
                                self.cp
                            )));
                        }
                    }
                    None if matches!(self.kernel_package(), Some(KernelPackage::Kernel(_))) => {
                        return Err(Error::Manifest(format!(
                            "{} requires kernel.config",
                            self.cp
                        )))
                    }
                    None => {}
                }
            }
            None if matches!(self.kernel_package(), Some(KernelPackage::Kernel(_))) => {
                return Err(Error::Manifest(format!(
                    "{} requires kernel (release, abi, config)",
                    self.cp
                )))
            }
            None => {}
        }
        // The virtual every consumer of "a kernel" depends on: a kernel nade provides it,
        // and nothing else may claim it. A different flavour is a different package name,
        // so any number of kernel nades coexist and any installed one satisfies the virtual.
        let claims_virtual = self.provides.iter().any(|p| p == "virtual/kernel");
        if matches!(self.kernel_package(), Some(KernelPackage::Kernel(_))) {
            if !claims_virtual {
                return Err(Error::Manifest(format!(
                    "kernel nade {} must list virtual/kernel in provides",
                    self.cp
                )));
            }
        } else if claims_virtual {
            return Err(Error::Manifest(format!(
                "only a kernel nade (sys-kernel/<flavour>-linux) may provide virtual/kernel (cp is {:?})",
                self.cp
            )));
        }
        if let Some(fams) = &self.firmware {
            if !self.is_module_nade() {
                return Err(Error::Manifest(format!(
                    "firmware is for module nades only (cp {:?} with this manifest is not one)",
                    self.cp
                )));
            }
            if fams.is_empty() {
                return Err(Error::Manifest("firmware list is empty".into()));
            }
            for f in fams {
                let b = f.as_bytes();
                let valid = !b.is_empty()
                    && b.len() <= 64
                    && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
                    && b[1..].iter().all(|c| {
                        c.is_ascii_lowercase()
                            || c.is_ascii_digit()
                            || *c == b'_'
                            || *c == b'-'
                    });
                if !valid {
                    return Err(Error::Manifest(format!(
                        "firmware family {f:?} is not a firmware directory name ([a-z0-9][a-z0-9_-]*, max 64)"
                    )));
                }
            }
            for (i, a) in fams.iter().enumerate() {
                if fams[..i].contains(a) {
                    return Err(Error::Manifest(format!(
                        "firmware family {a:?} is listed twice"
                    )));
                }
            }
        }
        Ok(())
    }

    /// What kind of kernel package this nade is, if any (from its `cp` name alone).
    pub fn kernel_package(&self) -> Option<KernelPackage<'_>> {
        kernel_package(&self.cp)
    }

    /// An out-of-tree module nade: an installable nade that carries a `kernel` object
    /// and is neither a kernel nade nor a headers nade.
    pub fn is_module_nade(&self) -> bool {
        self.kind == Kind::Bin
            && self.kernel.is_some()
            && self.kernel_package().is_none()
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let v = serde_json::to_value(self).map_err(|e| Error::Manifest(e.to_string()))?;
        canonical_json(&v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_sorts_keys_and_rejects_floats() {
        let v: Value = serde_json::from_str(r#"{"b":1,"a":{"z":"x","y":[1,2]}}"#).unwrap();
        assert_eq!(canonical_json(&v).unwrap(), br#"{"a":{"y":[1,2],"z":"x"},"b":1}"#);
        let v: Value = serde_json::from_str(r#"{"a":1.5}"#).unwrap();
        assert!(canonical_json(&v).is_err());
        let v: Value = serde_json::from_str(r#"{"a":null}"#).unwrap();
        assert!(canonical_json(&v).is_err());
    }

    #[test]
    fn origin_names_and_display() {
        assert_eq!(serde_json::to_string(&Origin::Release).unwrap(), "\"release\"");
        assert_eq!(serde_json::to_string(&Origin::Local).unwrap(), "\"local\"");
        assert_eq!(Origin::Release.to_string(), "release");
        assert!(Origin::Release.is_release() && !Origin::Local.is_release());
        assert!(serde_json::from_str::<Origin>("\"channel\"").is_err());
    }

    #[test]
    fn hex_hash_rules() {
        assert!(is_hex_hash(&"ab".repeat(32)));
        assert!(!is_hex_hash(&"ab".repeat(31)));
        assert!(!is_hex_hash(&"AB".repeat(32)), "uppercase is not canonical");
        assert!(!is_hex_hash(&format!("{}g", "0".repeat(63))));
    }

    #[test]
    fn validate_provenance() {
        let m: Manifest = serde_json::from_str(r#"{
            "atom": "=cat/pkg-1", "cp": "cat/pkg", "version": "1", "slot": "0",
            "channel": "kevin/0.0.1", "kind": "bin", "role": "runtime",
            "origin": "release",
            "loadout": "abababababababababababababababababababababababababababababababab",
            "fingerprint": {"arch":"amd64","march":"znver5","cflags":"-O2","abi":"systemd"},
            "use": {"on": [], "off": []},
            "built": {"at": "2026-12-21T00:00:00Z", "by": "spawn"},
            "payload": {"codec": "zstd"}
        }"#).unwrap();
        m.validate().unwrap();

        // release without loadout
        let mut no_loadout = m.clone();
        no_loadout.loadout = None;
        assert!(no_loadout.validate().is_err());

        // malformed loadout
        let mut bad_hex = m.clone();
        bad_hex.loadout = Some("nope".into());
        assert!(bad_hex.validate().is_err());
        let mut upper = m.clone();
        upper.loadout = Some("AB".repeat(32));
        assert!(upper.validate().is_err());

        // patches: absent by default; when present it must be a BLAKE3 hex digest
        assert!(m.patches.is_none());
        let mut bad_patches = m.clone();
        bad_patches.patches = Some("short".into());
        assert!(bad_patches.validate().is_err());
        let mut good_patches = m.clone();
        good_patches.patches = Some("cd".repeat(32));
        good_patches.validate().unwrap();
        let pj = String::from_utf8(good_patches.canonical_bytes().unwrap()).unwrap();
        assert!(pj.contains(&format!(r#""patches":"{}""#, "cd".repeat(32))));

        // basis: absent by default; when present a BLAKE3 hex digest, sorted before "breaks"
        assert!(m.basis.is_none());
        let mut bad_basis = m.clone();
        bad_basis.basis = Some("short".into());
        assert!(bad_basis.validate().is_err());
        let mut upper_basis = m.clone();
        upper_basis.basis = Some("EF".repeat(32));
        assert!(upper_basis.validate().is_err());
        let mut good_basis = m.clone();
        good_basis.basis = Some("ef".repeat(32));
        good_basis.validate().unwrap();
        let bj = String::from_utf8(good_basis.canonical_bytes().unwrap()).unwrap();
        assert!(bj.contains(&format!(r#""basis":"{}""#, "ef".repeat(32))));
        assert!(bj.find(r#""basis""#).unwrap() < bj.find(r#""breaks""#).unwrap());
        assert!(bj.find(r#""atom""#).unwrap() < bj.find(r#""basis""#).unwrap());
        // a local build may carry its own recorded basis, or omit it
        let mut local_basis = good_basis.clone();
        local_basis.origin = Origin::Local;
        local_basis.validate().unwrap();
        local_basis.basis = None;
        local_basis.validate().unwrap();

        // local may omit loadout; unknown origin value and missing origin fail serde
        let mut local = m.clone();
        local.origin = Origin::Local;
        local.loadout = None;
        local.validate().unwrap();
        let local_json = String::from_utf8(local.canonical_bytes().unwrap()).unwrap();
        assert!(local_json.contains(r#""origin":"local""#));
        assert!(!local_json.contains(r#""loadout""#));

        // conflicts / breaks default to empty when absent, and validate their entries
        assert!(m.conflicts.is_empty() && m.breaks.is_empty());
        let mut c = m.clone();
        c.conflicts = vec!["dev-libs/foo".into(), "<sci-ml/ggml-2".into()];
        c.breaks = vec!["dev-libs/bar<3.0".into()];
        c.validate().unwrap();
        let cj = String::from_utf8(c.canonical_bytes().unwrap()).unwrap();
        assert!(cj.contains(r#""breaks":["dev-libs/bar<3.0"]"#));
        assert!(cj.find(r#""breaks""#).unwrap() < cj.find(r#""built""#).unwrap());
        assert!(cj.find(r#""conflicts""#).unwrap() < cj.find(r#""cp""#).unwrap());
        for bad in ["", "foo", "dev-libs /foo", "dev-libs/foo\n", "dev-libs/foo\t"] {
            let mut b = m.clone();
            b.breaks = vec![bad.into()];
            assert!(matches!(b.validate(), Err(Error::Manifest(_))), "{bad:?}");
            let mut b = m.clone();
            b.conflicts = vec!["dev-libs/ok".into(), bad.into()];
            assert!(b.validate().is_err(), "{bad:?}");
        }

        let mut v: Value = serde_json::from_slice(&m.canonical_bytes().unwrap()).unwrap();
        v["origin"] = Value::String("channel".into());
        assert!(serde_json::from_value::<Manifest>(v.clone()).is_err());
        v.as_object_mut().unwrap().remove("origin");
        assert!(serde_json::from_value::<Manifest>(v).is_err());
    }

    fn fixture(kind: &str, role: Option<&str>) -> String {
        let role = role.map(|r| format!(r#""role": "{r}","#)).unwrap_or_default();
        format!(
            r#"{{"atom": "=cat/pkg-1", "cp": "cat/pkg", "version": "1", "slot": "0",
            "channel": "kevin/0.0.1", "kind": "{kind}", {role}
            "origin": "local",
            "fingerprint": {{"arch":"amd64","march":"znver5","cflags":"-O2","abi":"glibc"}},
            "use": {{"on": [], "off": []}},
            "built": {{"at": "2026-12-21T00:00:00Z", "by": "spawn"}},
            "payload": {{"codec": "zstd"}}}}"#
        )
    }

    #[test]
    fn kind_and_role_are_required_and_consistent() {
        // bin needs a role; src must not have one; kind itself has no default.
        let bin: Manifest = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();
        bin.validate().unwrap();
        assert_eq!(bin.kind, Kind::Bin);
        assert_eq!(bin.role, Some(Role::Runtime));
        assert_eq!(bin.exact_atom(), "=cat/pkg-1");

        for r in ["runtime", "dev", "tool"] {
            let m: Manifest = serde_json::from_str(&fixture("bin", Some(r))).unwrap();
            assert_eq!(m.role.unwrap().as_str(), r);
        }
        // bin without role parses (it is an Option) but validate refuses it.
        let no_role: Manifest = serde_json::from_str(&fixture("bin", None)).unwrap();
        assert_eq!(no_role.role, None);
        let e = no_role.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("role")), "{e}");

        // src (a pak) is complete without role, and refuses one.
        let src: Manifest = serde_json::from_str(&fixture("src", None)).unwrap();
        src.validate().unwrap();
        assert_eq!(src.kind, Kind::Src);
        let src_role: Manifest = serde_json::from_str(&fixture("src", Some("runtime"))).unwrap();
        let e = src_role.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("must not carry role")), "{e}");

        // a missing kind is not defaulted; unknown kind / role values do not parse.
        let mut v: Value = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();
        v.as_object_mut().unwrap().remove("kind");
        assert!(serde_json::from_value::<Manifest>(v).is_err());
        assert!(serde_json::from_str::<Manifest>(&fixture("pkg", Some("runtime"))).is_err());
        assert!(serde_json::from_str::<Manifest>(&fixture("bin", Some("debug"))).is_err());

        // names are lowercase and round-trip
        assert_eq!(serde_json::to_string(&Kind::Bin).unwrap(), "\"bin\"");
        assert_eq!(serde_json::to_string(&Kind::Src).unwrap(), "\"src\"");
        assert_eq!(serde_json::to_string(&Role::Tool).unwrap(), "\"tool\"");
        assert_eq!(Role::Dev.to_string(), "dev");
    }

    #[test]
    fn dev_requires_its_runtime_exactly() {
        let mut m: Manifest = serde_json::from_str(&fixture("bin", Some("dev"))).unwrap();
        // no dep yet: refused
        let e = m.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("=cat/pkg-1")), "{e}");
        // a range on the same package is not the exact dep
        m.deps = vec!["cat/pkg>=1".into()];
        assert!(m.validate().is_err());
        // another package at the same version is not it either
        m.deps = vec!["cat/pkg2-1".into()];
        assert!(m.validate().is_err());
        // the exact atom is accepted, with or without a :slot qualifier
        m.deps = vec!["cat/pkg>=1".into(), "=cat/pkg-1".into()];
        m.validate().unwrap();
        m.deps = vec!["=cat/pkg-1:0".into()];
        m.validate().unwrap();
        // a revision is part of the exact atom
        m.revision = 2;
        m.deps = vec!["=cat/pkg-1".into()];
        assert!(m.validate().is_err());
        m.deps = vec!["=cat/pkg-1-r2".into()];
        m.validate().unwrap();
        assert_eq!(m.exact_atom(), "=cat/pkg-1-r2");
    }

    #[test]
    fn kernel_object_rules() {
        let abi = "1a2b3c4d".repeat(8);
        let abi8 = &abi[..8];
        let kver = format!("6.16.1-fragtoo.{abi8}");
        let cfg = "9f".repeat(32);
        let base: Manifest = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();
        base.validate().unwrap(); // no kernel: an ordinary nade

        // the kernel nade: sys-kernel/<flavour>-linux needs a kernel object, and one with config
        let mut k = base.clone();
        k.cp = "sys-kernel/fragtoo-linux".into();
        let e = k.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("sys-kernel/fragtoo-linux requires kernel (release, abi, config)")), "{e}");

        k.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        let e = k.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("sys-kernel/fragtoo-linux requires kernel.config")), "{e}");

        k.kernel.as_mut().unwrap().config = Some(cfg.clone());
        k.loadout = Some("cd".repeat(32));
        // ... and it must provide virtual/kernel
        let e = k.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("must list virtual/kernel in provides")), "{e}");
        k.provides = vec!["virtual/kernel".into()];
        k.validate().unwrap();
        let kj = String::from_utf8(k.canonical_bytes().unwrap()).unwrap();
        // inside the object: keys sorted bytewise (abi < config < release)
        assert!(kj.contains(&format!(
            r#""kernel":{{"abi":"{abi}","config":"{cfg}","release":"{kver}"}}"#
        )));
        // top level: fingerprint < kernel < kind < loadout
        assert!(kj.find(r#""fingerprint""#).unwrap() < kj.find(r#""kernel""#).unwrap());
        assert!(kj.find(r#""kernel""#).unwrap() < kj.find(r#""kind""#).unwrap());
        assert!(kj.find(r#""kind""#).unwrap() < kj.find(r#""loadout""#).unwrap());

        // headers nade: kernel.abi/release, never config
        let mut h = base.clone();
        h.cp = "sys-kernel/fragtoo-linux-headers".into();
        h.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        h.validate().unwrap();
        h.kernel.as_mut().unwrap().config = Some(cfg.clone());
        let e = h.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("kernel.config is for the kernel nade only")), "{e}");

        // out-of-tree module nade: same kernel, no config
        let mut m = base.clone();
        m.cp = "sys-fs/zfs".into();
        m.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        m.validate().unwrap();
        let mj = String::from_utf8(m.canonical_bytes().unwrap()).unwrap();
        assert!(!mj.contains("kernel.config"));
        assert!(mj.contains(r#""release":"6.16.1-fragtoo.1a2b3c4d""#));

        // firmware is not kernel-related: no kernel object
        let mut fw = base.clone();
        fw.cp = "sys-firmware/linux-firmware-amdgpu".into();
        fw.validate().unwrap();

        // kernel.abi must be 64 lowercase hex
        for bad in ["short".into(), "AB".repeat(32), "zz".repeat(32), "".into()] {
            let mut b = m.clone();
            b.kernel.as_mut().unwrap().abi = bad;
            assert!(matches!(b.validate(), Err(Error::Manifest(_))));
        }

        // release must end with -fragtoo.<abi8> and hold no whitespace or '/'
        for bad in [
            "6.16.1-fragtoo.deadbeef".to_string(), // wrong abi8
            "6.16.1".to_string(),                   // no suffix
            format!("6.16.1-fragtoo.{abi8} "),      // trailing space
            format!("6.16.1 fragtoo.{abi8}"),
            format!("6.16.1/fragtoo.{abi8}"),
            String::new(),
        ] {
            let mut b = m.clone();
            b.kernel.as_mut().unwrap().release = bad.clone();
            assert!(matches!(b.validate(), Err(Error::Manifest(_))), "{bad:?}");
        }
        // a different upstream version with the right abi8 is fine
        let mut ok = m.clone();
        ok.kernel.as_mut().unwrap().release = format!("6.12.7-fragtoo.{abi8}");
        ok.validate().unwrap();

        // kernel.config must be 64 lowercase hex when present
        for bad in ["nope".into(), "AB".repeat(32)] {
            let mut b = k.clone();
            b.kernel.as_mut().unwrap().config = Some(bad);
            assert!(matches!(b.validate(), Err(Error::Manifest(_))));
        }

        // unknown kernel keys and unknown fields do not parse; absent fields refuse
        let mut v = serde_json::to_value(&k).unwrap();
        v["kernel"]["abi8"] = serde_json::json!("1a2b3c4d");
        assert!(serde_json::from_value::<Manifest>(v).is_err());
        for field in ["release", "abi"] {
            let mut v = serde_json::to_value(&m).unwrap();
            v["kernel"].as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<Manifest>(v).is_err(), "{field}");
        }
        // an explicit null config is not canonical (canonical JSON has no null)
        let mut v = serde_json::to_value(&m).unwrap();
        v["kernel"]["config"] = serde_json::Value::Null;
        let text = serde_json::to_string(&v).unwrap();
        assert!(parse_canonical(text.as_bytes()).is_err());
        // absent kernel key parses as None
        let mut v = serde_json::to_value(&base).unwrap();
        v.as_object_mut().unwrap().remove("kernel");
        let parsed: Manifest = serde_json::from_value(v).unwrap();
        assert!(parsed.kernel.is_none());
    }

    #[test]
    fn firmware_rules() {
        let abi = "1a2b3c4d".repeat(8);
        let abi8 = &abi[..8];
        let kver = format!("6.16.1-fragtoo.{abi8}");
        let base: Manifest = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();
        let base_clone = base.clone();

        // A module nade: bin, cp outside kernel/headers, carrying a kernel object.
        let mut zfs = base.clone();
        zfs.cp = "sys-fs/zfs".into();
        zfs.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        zfs.validate().unwrap();
        assert!(zfs.is_module_nade());
        assert!(zfs.firmware.is_none());
        zfs.firmware = Some(vec!["iwlwifi".into(), "rtw89".into()]);
        zfs.validate().unwrap();
        let zj = String::from_utf8(zfs.canonical_bytes().unwrap()).unwrap();
        assert!(zj.contains(r#""firmware":["iwlwifi","rtw89"]"#));
        // order as given is kept; top level: fingerprint < firmware < kernel < kind
        assert!(zj.find(r#""fingerprint""#).unwrap() < zj.find(r#""firmware""#).unwrap());
        assert!(zj.find(r#""firmware""#).unwrap() < zj.find(r#""kernel""#).unwrap());
        assert!(zj.find(r#""kernel""#).unwrap() < zj.find(r#""kind""#).unwrap());

        // Never on a nade without a kernel object ...
        let mut plain = base.clone();
        plain.firmware = Some(vec!["iwlwifi".into()]);
        let e = plain.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("module nades only")), "{e}");

        // ... nor on the kernel nade, nor the headers nade, nor a firmware nade.
        let mut k = base.clone();
        k.cp = "sys-kernel/fragtoo-linux".into();
        k.provides = vec!["virtual/kernel".into()];
        k.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: Some("9f".repeat(32)) });
        k.validate().unwrap();
        k.firmware = Some(vec!["iwlwifi".into()]);
        let e = k.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("module nades only")), "{e}");

        let mut h = base.clone();
        h.cp = "sys-kernel/fragtoo-linux-headers".into();
        h.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        h.firmware = Some(vec!["iwlwifi".into()]);
        let e = h.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("module nades only")), "{e}");

        let mut fw = base.clone();
        fw.cp = "sys-firmware/linux-firmware-iwlwifi".into();
        fw.firmware = Some(vec!["iwlwifi".into()]);
        let e = fw.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("module nades only")), "{e}");

        // A src pak of the same driver is not a module nade (pak, not nade).
        let mut pak: Manifest = serde_json::from_str(&fixture("src", None)).unwrap();
        pak.cp = "sys-fs/zfs".into();
        pak.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        pak.firmware = Some(vec!["iwlwifi".into()]);
        let e = pak.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref m) if m.contains("module nades only")), "{e}");

        // Empty list and duplicates are refused.
        for bad in [vec![], vec!["iwlwifi".to_string(), "iwlwifi".to_string()]] {
            let mut m = zfs.clone();
            m.firmware = Some(bad);
            assert!(matches!(m.validate(), Err(Error::Manifest(_))));
        }

        // Family names: [a-z0-9][a-z0-9_-]*, at most 64 bytes.
        for good in ["iwlwifi", "rtw89", "rtl_bt", "ath10k", "qcom", "rtl-2", "a", &"x".repeat(64)] {
            let mut m = zfs.clone();
            m.firmware = Some(vec![good.to_string()]);
            m.validate().unwrap();
        }
        for bad in [
            "".to_string(),
            "Iwlwifi".into(),
            "-iwlwifi".into(),
            "_iwlwifi".into(),
            "iwl wifi".into(),
            "iwl/wifi".into(),
            "iwl.wifi".into(),
            "iwlwifi\n".into(),
            "iwlwifi\u{e9}".into(),
            "x".repeat(65),
        ] {
            let mut m = zfs.clone();
            m.firmware = Some(vec![bad.clone()]);
            assert!(matches!(m.validate(), Err(Error::Manifest(_))), "{bad:?}");
        }

        // Absent key parses as None; a plain string instead of an array does not parse.
        let mut v = serde_json::to_value(&zfs).unwrap();
        v.as_object_mut().unwrap().remove("firmware");
        let parsed: Manifest = serde_json::from_value(v).unwrap();
        assert!(parsed.firmware.is_none());
        let mut v = serde_json::to_value(&zfs).unwrap();
        v["firmware"] = serde_json::json!("iwlwifi");
        assert!(serde_json::from_value::<Manifest>(v).is_err());
        let mut v = serde_json::to_value(&base_clone).unwrap();
        v.as_object_mut().unwrap().remove("kernel");
        v.as_object_mut().unwrap().remove("firmware");
        let parsed: Manifest = serde_json::from_value(v).unwrap();
        assert!(parsed.firmware.is_none() && parsed.kernel.is_none());
    }
    #[test]
    fn kernel_flavours_are_package_names_and_provide_virtual_kernel() {
        // classification: sys-kernel/<flavour>-linux and <flavour>-linux-headers
        assert_eq!(kernel_package("sys-kernel/fragtoo-linux"), Some(KernelPackage::Kernel("fragtoo")));
        assert_eq!(kernel_package("sys-kernel/gentoo-linux"), Some(KernelPackage::Kernel("gentoo")));
        assert_eq!(kernel_package("sys-kernel/debian-linux"), Some(KernelPackage::Kernel("debian")));
        assert_eq!(kernel_package("sys-kernel/vanilla-linux"), Some(KernelPackage::Kernel("vanilla")));
        assert_eq!(kernel_package("sys-kernel/fragtoo-linux-headers"), Some(KernelPackage::Headers("fragtoo")));
        assert_eq!(kernel_package("sys-kernel/gentoo-linux-headers"), Some(KernelPackage::Headers("gentoo")));
        assert_eq!(kernel_package("sys-kernel/rt-6.16-linux"), Some(KernelPackage::Kernel("rt-6.16")));
        for no in [
            "sys-kernel/linux",              // retired: no flavour
            "sys-kernel/linux-headers",
            "sys-kernel/-linux",             // empty flavour
            "sys-kernel/Fragtoo-linux",      // uppercase
            "sys-kernel/fragtoo--linux",     // trailing hyphen in flavour
            "sys-kernel/fragtoo_1-linux",
            "sys-fs/fragtoo-linux",
            "sys-kernel/fragtoo-firmware",
            "sci-ml/ggml",
        ] {
            assert_eq!(kernel_package(no), None, "{no}");
        }

        let abi = "1a2b3c4d".repeat(8);
        let kver = format!("6.16.1-fragtoo.{}", &abi[..8]);
        let base: Manifest = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();

        // Two flavours: different cp, both kernel nades, both valid, both provide the virtual.
        let mut f = base.clone();
        f.cp = "sys-kernel/fragtoo-linux".into();
        f.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: Some("9f".repeat(32)) });
        f.provides = vec!["virtual/kernel".into()];
        let mut g = base.clone();
        g.cp = "sys-kernel/gentoo-linux".into();
        g.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: Some("8e".repeat(32)) });
        g.provides = vec!["virtual/kernel".into()];
        f.validate().unwrap();
        g.validate().unwrap();
        assert!(!f.is_module_nade() && !g.is_module_nade());

        // Only a kernel nade may claim virtual/kernel: not headers, not modules, not plain.
        let mut h = g.clone();
        h.cp = "sys-kernel/gentoo-linux-headers".into();
        h.kernel.as_mut().unwrap().config = None;
        let e = h.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("only a kernel nade") && s.contains("virtual/kernel")), "{e}");
        h.provides.clear();
        h.validate().unwrap();

        let mut z = base.clone();
        z.cp = "sys-fs/zfs".into();
        z.kernel = Some(Kernel { release: kver.clone(), abi: abi.clone(), config: None });
        z.provides = vec!["virtual/kernel".into()];
        let e = z.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("only a kernel nade")), "{e}");
        z.provides.clear();
        z.validate().unwrap();

        let mut p = base.clone();
        p.provides = vec!["virtual/kernel".into()];
        let e = p.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("only a kernel nade")), "{e}");
    }

    #[test]
    fn conffiles_rules() {
        let base: Manifest = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();
        assert!(base.conffiles.is_empty());
        let j = String::from_utf8(base.canonical_bytes().unwrap()).unwrap();
        assert!(j.contains(r#""conffiles":[]"#));
        // canonical order: conffiles < conflicts < cp
        let mut c = base.clone();
        c.conflicts = vec!["dev-libs/foo".into()];
        c.conffiles = vec!["etc/b.conf".into(), "etc/x/a.conf".into()];
        c.validate().unwrap();
        let cj = String::from_utf8(c.canonical_bytes().unwrap()).unwrap();
        assert!(cj.contains(r#""conffiles":["etc/b.conf","etc/x/a.conf"]"#));
        assert!(cj.find(r#""conffiles""#).unwrap() < cj.find(r#""conflicts""#).unwrap());
        assert!(cj.find(r#""conflicts""#).unwrap() < cj.find(r#""cp""#).unwrap());

        // not sorted / duplicate / not under etc / escapes
        for bad in [
            vec!["etc/z.conf", "etc/a.conf"],
            vec!["etc/a.conf", "etc/a.conf"],
            vec!["usr/share/a.conf"],
            vec!["etc"],
            vec!["etc/"],
            vec!["etc/../etc/a.conf"],
            vec!["etc//a.conf"],
            vec!["etc/a.conf/"],
            vec!["etc/./a.conf"],
            vec!["/etc/a.conf"],
            vec!["etc/a\0.conf"],
        ] {
            let mut m = base.clone();
            m.conffiles = bad.iter().map(|s| s.to_string()).collect();
            assert!(m.validate().is_err(), "{bad:?}");
        }
        let mut m = base.clone();
        m.conffiles = vec!["etc/a.conf".into()];
        m.validate().unwrap();

        // a pak (kind src) never carries conffiles
        let mut src: Manifest = serde_json::from_str(&fixture("src", None)).unwrap();
        src.conffiles = vec!["etc/a.conf".into()];
        let e = src.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("binary nades only")), "{e}");
    }

    #[test]
    fn alternatives_rules() {
        let base: Manifest = serde_json::from_str(&fixture("bin", Some("runtime"))).unwrap();
        assert!(base.alternatives.is_empty());
        let j = String::from_utf8(base.canonical_bytes().unwrap()).unwrap();
        assert!(j.contains(r#""alternatives":[]"#));

        let alt = |name: &str, link: &str, path: &str, priority: i32| Alternative {
            name: name.into(),
            link: link.into(),
            path: path.into(),
            priority,
            slaves: vec![],
        };
        let slave = |name: &str, link: &str, path: &str| SlaveAlternative {
            name: name.into(),
            link: link.into(),
            path: path.into(),
        };

        let mut m = base.clone();
        m.alternatives = vec![Alternative {
            name: "editor".into(),
            link: "usr/bin/editor".into(),
            path: "usr/bin/vim".into(),
            priority: 30,
            slaves: vec![slave("editor.1", "usr/share/man/man1/editor.1", "usr/share/man/man1/vim.1")],
        }];
        m.validate().unwrap();
        // canonical order: alternatives < atom
        let cj = String::from_utf8(m.canonical_bytes().unwrap()).unwrap();
        assert!(cj.find(r#""alternatives""#).unwrap() < cj.find(r#""atom""#).unwrap());

        // unsorted groups / duplicate group names
        for bad in [
            vec![alt("z", "usr/bin/z", "usr/bin/vim", 1), alt("a", "usr/bin/a", "usr/bin/vim", 1)],
            vec![alt("ed", "usr/bin/e", "usr/bin/vim", 1), alt("ed", "usr/bin/f", "usr/bin/nano", 1)],
            vec![alt("bad name", "usr/bin/e", "usr/bin/vim", 1)],
            vec![alt("-ed", "usr/bin/e", "usr/bin/vim", 1)],
            vec![alt("ed", "usr/bin/vim", "usr/bin/vim", 1)], // link == path
            vec![alt("ed", "etc/alternatives/ed", "usr/bin/vim", 1)],
            vec![alt("ed", "usr/bin/e", "etc/alternatives/ed", 1)],
            vec![alt("ed", "usr/bin/e", "var/lib/arena/ed", 1)],
            vec![alt("ed", "/usr/bin/e", "usr/bin/vim", 1)],
            vec![alt("ed", "usr/bin/e", "usr/../bin/vim", 1)],
            vec![alt("ed", "", "usr/bin/vim", 1)],
        ] {
            let mut m = base.clone();
            m.alternatives = bad;
            assert!(m.validate().is_err(), "should refuse");
        }

        // slave rules
        let with_slave = |slaves: Vec<SlaveAlternative>| {
            let mut m = base.clone();
            m.alternatives = vec![Alternative {
                name: "editor".into(),
                link: "usr/bin/editor".into(),
                path: "usr/bin/vim".into(),
                priority: 10,
                slaves,
            }];
            m
        };
        with_slave(vec![
            slave("a", "usr/share/man/man1/editor.1", "usr/share/man/man1/vim.1"),
            slave("b", "usr/share/man/man1/editor.2", "usr/share/man/man1/vim.2"),
        ])
        .validate()
        .unwrap();
        for bad in [
            // unsorted
            vec![
                slave("b", "usr/share/man/man1/e2", "usr/share/man/man1/v2"),
                slave("a", "usr/share/man/man1/e1", "usr/share/man/man1/v1"),
            ],
            // named like the master
            vec![slave("editor", "usr/share/man/man1/e1", "usr/share/man/man1/v1")],
            // shares the master link
            vec![slave("man1", "usr/bin/editor", "usr/share/man/man1/v1")],
        ] {
            assert!(with_slave(bad.clone()).validate().is_err(), "{bad:?}");
        }
        // a slave name used in two groups (one /etc/alternatives entry per name)
        let mut m = base.clone();
        m.alternatives = vec![
            Alternative {
                name: "ed".into(),
                link: "usr/bin/ed".into(),
                path: "usr/bin/vim".into(),
                priority: 1,
                slaves: vec![slave("dup", "usr/share/man/man1/e1", "usr/share/man/man1/v1")],
            },
            Alternative {
                name: "pager".into(),
                link: "usr/bin/pager".into(),
                path: "usr/bin/nano".into(),
                priority: 1,
                slaves: vec![slave("dup", "usr/share/man/man1/e2", "usr/share/man/man1/v2")],
            },
        ];
        assert!(m.validate().is_err());
        // two groups reusing one name or one link
        let mut m = base.clone();
        m.alternatives = vec![
            alt("a", "usr/bin/a", "usr/bin/vim", 1),
            alt("b", "usr/bin/a", "usr/bin/nano", 1),
        ];
        assert!(m.validate().is_err());

        // a pak (kind src) never carries alternatives
        let mut src: Manifest = serde_json::from_str(&fixture("src", None)).unwrap();
        src.alternatives = vec![alt("ed", "usr/bin/e", "usr/bin/vim", 1)];
        let e = src.validate().unwrap_err();
        assert!(matches!(e, Error::Manifest(ref s) if s.contains("binary nades only")), "{e}");
    }
}
