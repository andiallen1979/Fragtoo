// SPDX-License-Identifier: GPL-2.0-or-later
//! The signed channel index and the synced mirror.
//!
//! The site (a directory or an https base URL) carries:
//!
//! ```text
//! channels.json                 signed by the builder key, channels.json.sig
//! index/<target>/<ver>.json     blake3 listed in channels.json
//! index/<target>/<ver>/<cat>.json.zst  blake3 listed in the channel index
//! ```
//!
//! `arena sync` mirrors the chain under `<root>/var/lib/arena/synced/` at the
//! same relative paths (shards fetched only when their hash changed). Trust is
//! `<root>/etc/arena/trusted/*.pub`: one Ed25519 public key per file, 64
//! lowercase hex digits. Every read of the mirror re-verifies the whole chain:
//! pinned key → `channels.json` signature → channel index hash → shard hash.
//! A fingerprint pin in `arena.conf` (`FINGERPRINT=<64 hex>`) refuses a channel
//! whose fingerprint digest differs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use grin::{Fingerprint, Role, UseSet};

use crate::error::{Error, Result};
use crate::merge::io_at;

pub const SYNCED_DIR: &str = "var/lib/arena/synced";
pub const TRUSTED_DIR: &str = "etc/arena/trusted";
pub const CHANNELS_JSON: &str = "channels.json";
pub const CHANNELS_SIG: &str = "channels.json.sig";
pub const SYNC_META: &str = "sync.json";

/// `<root>/var/lib/arena/synced`.
pub fn synced_dir(root: &Path) -> PathBuf {
    root.join(SYNCED_DIR)
}

/// `<root>/etc/arena/trusted`.
pub fn trusted_dir(root: &Path) -> PathBuf {
    root.join(TRUSTED_DIR)
}

// ---------------------------------------------------------------------------
// The documents

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelsFile {
    pub schema: u32,
    pub signed: String,
    pub generated: String,
    pub channels: BTreeMap<String, ChannelRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelRef {
    pub index: String,
    pub blake3: String,
    #[serde(default)]
    pub updated: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelIndex {
    pub schema: u32,
    pub channel: String,
    pub target: String,
    pub ver: String,
    pub generated: String,
    pub fingerprint: Fingerprint,
    pub design: Design,
    pub roster: Vec<String>,
    #[serde(default)]
    pub kit: BTreeMap<String, Vec<String>>,
    pub shards: BTreeMap<String, ShardRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Design {
    pub loadout: String,
    pub blake3: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShardRef {
    pub path: String,
    pub blake3: String,
    #[serde(default)]
    pub count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shard {
    pub schema: u32,
    pub channel: String,
    pub cat: String,
    pub nades: Vec<NadeEntry>,
}

/// One nade in a channel shard: what `plan` resolves from without downloading
/// anything. Mirrors the manifest fields a client needs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NadeEntry {
    pub atom: String,
    pub cp: String,
    pub version: String,
    #[serde(default)]
    pub revision: u32,
    pub slot: String,
    #[serde(default)]
    pub subslot: String,
    pub nade_id: String,
    pub size: u64,
    pub release: String,
    pub asset: String,
    pub role: Role,
    #[serde(rename = "use", default)]
    pub use_set: UseSet,
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub breaks: Vec<String>,
    #[serde(default)]
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub asset: String,
    pub size: u64,
    pub blake3: String,
}

/// What `arena sync` recorded about the last run (for diagnostics; not trusted).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncMeta {
    pub schema: u32,
    pub channel: String,
    pub site: String,
    pub signed: String,
    pub synced_at: String,
    pub updated: String,
}

/// The verified channel, mirror loaded: the index and every shard.
#[derive(Debug)]
pub struct Loaded {
    pub channel: String,
    pub signed: String,
    pub channels: ChannelsFile,
    pub index: ChannelIndex,
    pub shards: BTreeMap<String, Shard>,
}

impl Loaded {
    /// The shard entry for `cp` whose `nade_id` matches, if the channel lists it.
    pub fn find_nade(&self, cp: &str, nade_id: &str) -> Option<&NadeEntry> {
        self.shards
            .values()
            .flat_map(|s| s.nades.iter())
            .find(|e| e.cp == cp && e.nade_id == nade_id)
    }

    /// Every shard entry for `cp` (all roles and slots), in shard order.
    pub fn entries_for(&self, cp: &str) -> Vec<&NadeEntry> {
        self.shards
            .values()
            .flat_map(|s| s.nades.iter())
            .filter(|e| e.cp == cp)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Small validators

/// `cat/pkg-component` style name: `[A-Za-z0-9][A-Za-z0-9._+-]*`, not `.`/`..`.
fn valid_component(c: &str) -> bool {
    !c.is_empty()
        && c != "."
        && c != ".."
        && c.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

/// `target/ver`, two components.
pub fn valid_channel(ch: &str) -> bool {
    let mut it = ch.split('/');
    let (Some(t), Some(v), None) = (it.next(), it.next(), it.next()) else {
        return false;
    };
    valid_component(t) && valid_component(v)
}

/// A safe site-relative path: no leading `/`, no empty/`.`/`..` component, and
/// only characters that need no escaping in a URL.
pub fn valid_rel_path(p: &str) -> bool {
    !p.is_empty() && p.split('/').all(valid_component)
}

/// 64 lowercase hex digits of a BLAKE3 digest as we compare it.
pub fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// The fingerprint digest a pin in `arena.conf` carries: BLAKE3 of the
/// fingerprint's JSON (`arch, march, cflags, abi, use, keywords` in that order).
pub fn fingerprint_digest(fp: &Fingerprint) -> String {
    let bytes = serde_json::to_vec(fp).unwrap_or_default();
    blake3_hex(&bytes)
}

/// Refuse a channel whose fingerprint digest is not the pinned one.
pub fn check_pin(fp: &Fingerprint, pin: Option<&str>, channel: &str) -> Result<()> {
    let Some(pin) = pin else { return Ok(()) };
    let got = fingerprint_digest(fp);
    if got != pin {
        return Err(Error::Channel(format!(
            "refusing {channel}: its fingerprint digest is {got}, the pin in /etc/arena/arena.conf is {pin}"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Trusted keys and signatures

/// Read the pinned builder keys: `<root>/etc/arena/trusted/*.pub`, sorted by
/// name; each is one Ed25519 public key as 64 hex digits (an `ed25519:` prefix
/// and surrounding whitespace are accepted).
pub fn load_trusted(root: &Path) -> Result<Vec<VerifyingKey>> {
    let dir = trusted_dir(root);
    let rd = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_at(&dir, e)),
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for ent in rd {
        let ent = ent.map_err(|e| io_at(&dir, e))?;
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()) != Some("pub") {
            continue;
        }
        paths.push(p);
    }
    paths.sort();
    let mut keys = Vec::new();
    for p in paths {
        let text = fs::read_to_string(&p).map_err(|e| io_at(&p, e))?;
        let t = text.trim();
        let t = t.strip_prefix("ed25519:").unwrap_or(t).trim();
        let arr = grin::sign::unhex_32(t).ok_or_else(|| {
            Error::Channel(format!(
                "trusted key {}: not 64 hex digits (an Ed25519 public key)",
                p.display()
            ))
        })?;
        let vk = VerifyingKey::from_bytes(&arr)
            .map_err(|e| Error::Channel(format!("trusted key {}: {e}", p.display())))?;
        keys.push(vk);
    }
    Ok(keys)
}

fn parse_sig(bytes: &[u8]) -> Option<[u8; 64]> {
    if bytes.len() == 64 {
        let mut s = [0u8; 64];
        s.copy_from_slice(bytes);
        return Some(s);
    }
    let t = std::str::from_utf8(bytes).ok()?.trim();
    if t.len() != 128 {
        return None;
    }
    let a = grin::sign::unhex_32(&t[..64])?;
    let b = grin::sign::unhex_32(&t[64..])?;
    let mut s = [0u8; 64];
    s[..32].copy_from_slice(&a);
    s[32..].copy_from_slice(&b);
    Some(s)
}

/// Parse `channels.json` and verify its signature with a pinned key whose
/// `signer_name` equals the file's `signed`. Returns the file and the key.
pub fn verify_channels(
    bytes: &[u8],
    sig_bytes: &[u8],
    trusted: &[VerifyingKey],
) -> Result<(ChannelsFile, VerifyingKey)> {
    let channels: ChannelsFile = serde_json::from_slice(bytes)
        .map_err(|e| Error::Channel(format!("channels.json: {e}")))?;
    if channels.schema != 1 {
        return Err(Error::Channel(format!(
            "channels.json: unsupported schema {}",
            channels.schema
        )));
    }
    for (name, ch) in &channels.channels {
        if !valid_channel(name) {
            return Err(Error::Channel(format!(
                "channels.json: {name:?} is not a channel name (<target>/<ver>)"
            )));
        }
        if !valid_rel_path(&ch.index) {
            return Err(Error::Channel(format!(
                "channels.json: {name}: unsafe index path {:?}",
                ch.index
            )));
        }
        if !grin::is_hex_hash(&ch.blake3) {
            return Err(Error::Channel(format!(
                "channels.json: {name}: index blake3 is not 64 lowercase hex digits"
            )));
        }
    }
    let sig = parse_sig(sig_bytes)
        .ok_or_else(|| Error::Channel("channels.json.sig: not 64 raw bytes or 128 hex digits".into()))?;
    let candidates: Vec<&VerifyingKey> = trusted
        .iter()
        .filter(|k| grin::sign::signer_name(k) == channels.signed)
        .collect();
    if candidates.is_empty() {
        return Err(Error::Channel(format!(
            "channels.json is signed by {}, and no trusted key in /etc/arena/trusted matches it",
            channels.signed
        )));
    }
    for k in candidates {
        if grin::sign::verify_channels_bytes(k, bytes, &sig).is_ok() {
            return Ok((channels, k.clone()));
        }
    }
    Err(Error::Channel(format!(
        "channels.json signature does not verify under the trusted key {}",
        channels.signed
    )))
}

// ---------------------------------------------------------------------------
// Parsing the channel index and shards

/// Parse and validate a channel index for `channel` (`<target>/<ver>`).
pub fn parse_index(bytes: &[u8], channel: &str) -> Result<ChannelIndex> {
    let idx: ChannelIndex = serde_json::from_slice(bytes)
        .map_err(|e| Error::Channel(format!("index for {channel}: {e}")))?;
    if idx.schema != 1 {
        return Err(Error::Channel(format!(
            "index for {channel}: unsupported schema {}",
            idx.schema
        )));
    }
    if idx.channel != channel {
        return Err(Error::Channel(format!(
            "index says channel {:?}, expected {channel:?}",
            idx.channel
        )));
    }
    let (t, v) = channel.split_once('/').unwrap_or((channel, ""));
    if idx.target != t || idx.ver != v {
        return Err(Error::Channel(format!(
            "index for {channel}: target/ver fields ({:?}/{:?}) disagree with the channel name",
            idx.target, idx.ver
        )));
    }
    if !grin::is_hex_hash(&idx.design.blake3) {
        return Err(Error::Channel(format!(
            "index for {channel}: design.blake3 is not 64 lowercase hex digits"
        )));
    }
    if !valid_rel_path(&idx.design.loadout) {
        return Err(Error::Channel(format!(
            "index for {channel}: unsafe design.loadout path {:?}",
            idx.design.loadout
        )));
    }
    if idx.fingerprint.arch.is_empty() || idx.fingerprint.abi.is_empty() {
        return Err(Error::Channel(format!(
            "index for {channel}: fingerprint needs arch and abi"
        )));
    }
    for (cat, sref) in &idx.shards {
        if !valid_component(cat) {
            return Err(Error::Channel(format!(
                "index for {channel}: {cat:?} is not a category"
            )));
        }
        if !valid_rel_path(&sref.path) || !sref.path.ends_with(".json.zst") {
            return Err(Error::Channel(format!(
                "index for {channel}: shard {cat} has an unsafe path {:?} (must end .json.zst)",
                sref.path
            )));
        }
        if !grin::is_hex_hash(&sref.blake3) {
            return Err(Error::Channel(format!(
                "index for {channel}: shard {cat}: blake3 is not 64 lowercase hex digits"
            )));
        }
    }
    for a in &idx.roster {
        let norm = crate::depends::normalize_dep(a);
        if a.trim().is_empty() || tcore::atom::Atom::parse(&norm).is_err() {
            return Err(Error::Channel(format!(
                "index for {channel}: roster entry {a:?} is not an atom"
            )));
        }
    }
    Ok(idx)
}

/// Decompress a shard's bytes (one zstd frame around the JSON document).
pub fn decode_shard(bytes: &[u8]) -> Result<Vec<u8>> {
    zstd::stream::decode_all(bytes)
        .map_err(|e| Error::Channel(format!("shard: zstd: {e}")))
}

/// Parse and validate one shard of `index`.
pub fn parse_shard(raw: &[u8], index: &ChannelIndex, cat: &str) -> Result<Shard> {
    let shard: Shard = serde_json::from_slice(raw)
        .map_err(|e| Error::Channel(format!("shard {cat}: {e}")))?;
    if shard.schema != 1 {
        return Err(Error::Channel(format!(
            "shard {cat}: unsupported schema {}",
            shard.schema
        )));
    }
    if shard.channel != index.channel {
        return Err(Error::Channel(format!(
            "shard {cat}: says channel {:?}, expected {:?}",
            shard.channel, index.channel
        )));
    }
    if shard.cat != cat {
        return Err(Error::Channel(format!(
            "shard {cat}: says cat {:?}",
            shard.cat
        )));
    }
    if let Some(r) = index.shards.get(cat) {
        if r.count != shard.nades.len() as u64 {
            return Err(Error::Channel(format!(
                "shard {cat}: {} nades, the index says {}",
                shard.nades.len(),
                r.count
            )));
        }
    }
    for n in &shard.nades {
        if !crate::installed::valid_cp(&n.cp) || !n.cp.starts_with(&format!("{cat}/")) {
            return Err(Error::Channel(format!(
                "shard {cat}: entry cp {:?} is not in this category",
                n.cp
            )));
        }
        if !grin::is_hex_hash(&n.nade_id) {
            return Err(Error::Channel(format!(
                "shard {cat}: {}: nade_id is not 64 lowercase hex digits",
                n.cp
            )));
        }
        if n.atom.is_empty() {
            return Err(Error::Channel(format!(
                "shard {cat}: {}: empty atom",
                n.cp
            )));
        }
        for p in &n.parts {
            if !grin::is_hex_hash(&p.blake3) {
                return Err(Error::Channel(format!(
                    "shard {cat}: {}: part blake3 is not 64 lowercase hex digits",
                    n.cp
                )));
            }
        }
    }
    Ok(shard)
}

// ---------------------------------------------------------------------------
// The site: a directory or an https base URL

enum Site {
    Dir(PathBuf),
    Url(String),
}

impl Site {
    fn parse(s: &str) -> Self {
        let t = s.trim();
        if let Some(rest) = t.strip_prefix("file://") {
            return Site::Dir(PathBuf::from(rest));
        }
        if t.starts_with("http://") || t.starts_with("https://") {
            return Site::Url(t.trim_end_matches('/').to_string());
        }
        Site::Dir(PathBuf::from(t))
    }

    fn fetch(&self, rel: &str) -> Result<Vec<u8>> {
        if !valid_rel_path(rel) {
            return Err(Error::Channel(format!("unsafe relative path {rel:?}")));
        }
        match self {
            Site::Dir(base) => {
                let p = base.join(rel);
                fs::read(&p)
                    .map_err(|e| Error::Channel(format!("cannot read {}: {e}", p.display())))
            }
            Site::Url(base) => {
                let url = format!("{base}/{rel}");
                let out = Command::new("curl")
                    .args(["-fsSL", "--max-time", "300", "--", &url])
                    .output()
                    .map_err(|e| Error::Channel(format!("cannot run curl to fetch {url}: {e}")))?;
                if !out.status.success() {
                    let msg = String::from_utf8_lossy(&out.stderr);
                    return Err(Error::Channel(format!("fetch {url}: {}", msg.trim())));
                }
                Ok(out.stdout)
            }
        }
    }
}


/// Fetch one release asset to a new file. Directory sites mirror the public
/// fragtoo-site layout; GitHub Pages sites resolve assets through the paired
/// fragtoo-site GitHub Releases repository.
pub fn fetch_release_asset(site: &str, release: &str, asset: &str, destination: &Path) -> Result<()> {
    if release.contains('/') || !valid_rel_path(release) {
        return Err(Error::Channel(format!("unsafe release name {release:?}")));
    }
    if asset.contains('/') || !valid_rel_path(asset) {
        return Err(Error::Channel(format!("unsafe release asset name {asset:?}")));
    }

    let reserved = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|e| io_at(destination, e))?;

    let result = (|| -> Result<()> {
        match Site::parse(site) {
            Site::Dir(base) => {
                let source = base.join("releases").join("download").join(release).join(asset);
                let mut input = fs::File::open(&source)
                    .map_err(|e| Error::Channel(format!("cannot read release asset {}: {e}", source.display())))?;
                let mut output = reserved;
                std::io::copy(&mut input, &mut output)
                    .map_err(|e| Error::Channel(format!("copy release asset {}: {e}", source.display())))?;
                output.sync_all()
                    .map_err(|e| Error::Channel(format!("sync release asset {}: {e}", destination.display())))
            }
            Site::Url(base) => {
                drop(reserved);
                let url = release_asset_url(&base, release, asset);
                let out = Command::new("curl")
                    .args(["-fsSL", "--retry", "2", "--max-time", "1800", "--output"])
                    .arg(destination)
                    .arg("--")
                    .arg(&url)
                    .output()
                    .map_err(|e| Error::Channel(format!("cannot run curl to fetch {url}: {e}")))?;
                if !out.status.success() {
                    let message = String::from_utf8_lossy(&out.stderr);
                    return Err(Error::Channel(format!("fetch {url}: {}", message.trim())));
                }
                let file = fs::OpenOptions::new().write(true).open(destination)
                    .map_err(|e| io_at(destination, e))?;
                file.sync_all().map_err(|e| io_at(destination, e))
            }
        }
    })();

    if result.is_err() {
        let _ = fs::remove_file(destination);
    }
    result
}

fn release_asset_url(base: &str, release: &str, asset: &str) -> String {
    let authority_and_path = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"))
        .unwrap_or(base);
    let host = authority_and_path.split('/').next().unwrap_or("");
    if let Some(owner) = host.strip_suffix(".github.io").filter(|s| !s.is_empty()) {
        format!("https://github.com/{owner}/fragtoo-site/releases/download/{release}/{asset}")
    } else {
        format!("{}/releases/download/{release}/{asset}", base.trim_end_matches('/'))
    }
}

// ---------------------------------------------------------------------------
// sync

#[derive(Clone, Debug)]
pub struct SyncReport {
    pub channel: String,
    pub site: String,
    pub signed: String,
    pub updated: String,
    pub fingerprint: Fingerprint,
    pub shards_total: usize,
    pub shards_fetched: Vec<String>,
    pub shards_unchanged: Vec<String>,
    pub nades: usize,
}

fn now_rfc3339() -> String {
    let now = time::OffsetDateTime::now_utc();
    let now = now.replace_nanosecond(0).unwrap_or(now);
    now.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::Channel(format!("{}: no parent directory", path.display())))?;
    fs::create_dir_all(dir).map_err(|e| io_at(path, e))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| io_at(&tmp, e))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(io_at(path, e))
        }
    }
}

/// Fetch `channels.json` and what the channel needs from `site` into the
/// synced mirror, verifying the whole chain. Shards whose local bytes already
/// hash to the index's blake3 are not fetched again. `channel` must be
/// `<target>/<ver>`.
pub fn sync(root: &Path, site: &str, channel: &str) -> Result<SyncReport> {
    if !valid_channel(channel) {
        return Err(Error::Channel(format!(
            "{channel:?} is not a channel name (<target>/<ver>)"
        )));
    }
    let trusted = load_trusted(root)?;
    if trusted.is_empty() {
        return Err(Error::Channel(
            "no trusted builder key: put the builder's public key (64 hex digits) in /etc/arena/trusted/<name>.pub".into(),
        ));
    }
    let src = Site::parse(site);
    let dir = synced_dir(root);

    let channels_bytes = src.fetch(CHANNELS_JSON)?;
    let sig_bytes = src.fetch(CHANNELS_SIG)?;
    let (channels, _key) = verify_channels(&channels_bytes, &sig_bytes, &trusted)?;
    let chref = channels.channels.get(channel).cloned().ok_or_else(|| {
        let mut names: Vec<&str> = channels.channels.keys().map(String::as_str).collect();
        names.sort();
        Error::Channel(format!(
            "{channel} is not in channels.json (it lists: {})",
            names.join(", ")
        ))
    })?;
    let index_bytes = src.fetch(&chref.index)?;
    if blake3_hex(&index_bytes) != chref.blake3 {
        return Err(Error::Channel(format!(
            "index for {channel} does not hash to the blake3 channels.json lists"
        )));
    }
    let index = parse_index(&index_bytes, channel)?;
    let cfg = crate::config::read(root);
    check_pin(&index.fingerprint, cfg.fingerprint.as_deref(), channel)?;

    let mut fetched = Vec::new();
    let mut unchanged = Vec::new();
    let mut nades = 0usize;
    for (cat, sref) in &index.shards {
        let local = dir.join(&sref.path);
        if let Ok(old) = fs::read(&local) {
            if blake3_hex(&old) == sref.blake3 {
                unchanged.push(cat.clone());
                nades += sref.count as usize;
                continue;
            }
        }
        let bytes = src.fetch(&sref.path)?;
        if blake3_hex(&bytes) != sref.blake3 {
            return Err(Error::Channel(format!(
                "shard {cat} does not hash to the blake3 the channel index lists"
            )));
        }
        let raw = decode_shard(&bytes)?;
        let shard = parse_shard(&raw, &index, cat)?;
        nades += shard.nades.len();
        write_atomic(&local, &bytes)?;
        fetched.push(cat.clone());
    }

    write_atomic(&dir.join(&chref.index), &index_bytes)?;
    write_atomic(&dir.join(CHANNELS_JSON), &channels_bytes)?;
    write_atomic(&dir.join(CHANNELS_SIG), &sig_bytes)?;
    let meta = SyncMeta {
        schema: 1,
        channel: channel.to_string(),
        site: site.to_string(),
        signed: channels.signed.clone(),
        synced_at: now_rfc3339(),
        updated: chref.updated.clone(),
    };
    let meta_bytes = serde_json::to_vec_pretty(&meta).unwrap_or_default();
    write_atomic(&dir.join(SYNC_META), &meta_bytes)?;

    Ok(SyncReport {
        channel: channel.to_string(),
        site: site.to_string(),
        signed: channels.signed.clone(),
        updated: chref.updated.clone(),
        fingerprint: index.fingerprint.clone(),
        shards_total: index.shards.len(),
        shards_fetched: fetched,
        shards_unchanged: unchanged,
        nades,
    })
}

// ---------------------------------------------------------------------------
// load: the verified view of a synced channel

/// Load `channel` from the synced mirror, re-verifying the whole chain
/// (pinned key → channels.json → index hash → shard hashes) and parsing every
/// shard. An un-synced channel or any mismatch is an `Error::Channel`.
pub fn load(root: &Path, channel: &str) -> Result<Loaded> {
    if !valid_channel(channel) {
        return Err(Error::Channel(format!(
            "{channel:?} is not a channel name (<target>/<ver>)"
        )));
    }
    let trusted = load_trusted(root)?;
    if trusted.is_empty() {
        return Err(Error::Channel(
            "no trusted builder key: put the builder's public key (64 hex digits) in /etc/arena/trusted/<name>.pub".into(),
        ));
    }
    let dir = synced_dir(root);
    let read = |rel: &str| -> Result<Vec<u8>> {
        let p = dir.join(rel);
        fs::read(&p).map_err(|e| {
            Error::Channel(format!(
                "channel {channel} is not synced ({rel}: {e}); run `arena sync`"
            ))
        })
    };
    let channels_bytes = read(CHANNELS_JSON)?;
    let sig_bytes = read(CHANNELS_SIG)?;
    let (channels, _key) = verify_channels(&channels_bytes, &sig_bytes, &trusted)?;
    let chref = channels.channels.get(channel).cloned().ok_or_else(|| {
        Error::Channel(format!(
            "the synced channels.json does not list {channel}; run `arena sync`"
        ))
    })?;
    let index_bytes = read(&chref.index)?;
    if blake3_hex(&index_bytes) != chref.blake3 {
        return Err(Error::Channel(format!(
            "the synced index for {channel} does not match channels.json (run `arena sync`)"
        )));
    }
    let index = parse_index(&index_bytes, channel)?;
    let mut shards = BTreeMap::new();
    for (cat, sref) in &index.shards {
        let bytes = read(&sref.path)?;
        if blake3_hex(&bytes) != sref.blake3 {
            return Err(Error::Channel(format!(
                "the synced shard {cat} does not match the signed index (run `arena sync`)"
            )));
        }
        let raw = decode_shard(&bytes)?;
        let shard = parse_shard(&raw, &index, cat)?;
        shards.insert(cat.clone(), shard);
    }
    Ok(Loaded {
        channel: channel.to_string(),
        signed: channels.signed.clone(),
        channels,
        index,
        shards,
    })
}
