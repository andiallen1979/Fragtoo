// SPDX-License-Identifier: GPL-2.0-or-later
//! Packing a staged tree into a `.nade` file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;

use crate::error::{Error, Result};
use crate::manifest::Manifest;
use crate::payload;
use crate::preface::{FLAG_SIGNED, FLAG_ZSTD, PREFACE_LEN, Preface};
use crate::sign::{hex, sign_nade, signer_name};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    /// One zstd frame over the whole entry stream. 0 threads = single-threaded.
    Zstd { level: i32, threads: u32 },
    /// No compression: flag bit0 clear, `payload.codec = "none"`.
    None,
}

impl Default for Compression {
    fn default() -> Self {
        Compression::Zstd { level: 19, threads: 0 }
    }
}

pub struct PackRequest<'a> {
    /// Root of the staged tree (the package's filesystem view).
    pub root: &'a Path,
    /// Authoritative manifest; `payload` and `signer` are filled in by `pack`.
    pub manifest: Manifest,
    pub compression: Compression,
    pub key: Option<&'a SigningKey>,
}

#[derive(Clone, Debug)]
pub struct PackSummary {
    pub nade_id: [u8; 32],
    pub manifest: Manifest,
    /// Total file size in bytes.
    pub bytes: u64,
    pub signed: bool,
}

impl PackSummary {
    pub fn nade_id_hex(&self) -> String {
        hex(&self.nade_id)
    }
}

/// Anything that hashes and counts what passes through it.
struct Meter<'a, W: Write> {
    inner: &'a mut W,
    hash: blake3::Hasher,
    written: u64,
}

impl<'a, W: Write> Write for Meter<'a, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hash.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

struct RawCounter<'a, W: Write> {
    inner: &'a mut W,
    n: u64,
}
impl<'a, W: Write> Write for RawCounter<'a, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.n += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Pack the staged tree at `req.root` into `sink` (which must be readable,
/// writable and seekable; it is completely overwritten from offset 0).
/// A seekable sink `pack` can write into and truncate.
pub trait Sink: Read + Write + Seek {
    fn truncate(&mut self, len: u64) -> io::Result<()>;
}

impl Sink for File {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.set_len(len)
    }
}

impl Sink for std::io::Cursor<Vec<u8>> {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.get_mut().truncate(len as usize);
        Ok(())
    }
}

pub fn pack<S: Sink>(sink: &mut S, req: &PackRequest) -> Result<PackSummary> {
    sink.seek(SeekFrom::Start(0))?;

    let tree = payload::scan(req.root)?;
    let stats = tree.stats.clone();
    // A declared conffile must be a regular file in the payload; anything else
    // (missing, a directory, a symlink) is a broken manifest.
    for c in &req.manifest.conffiles {
        let ok = tree
            .nodes
            .iter()
            .any(|n| n.rel == *c && matches!(&n.kind, payload::Kind::File | payload::Kind::Hardlink(_)));
        if !ok {
            return Err(Error::Manifest(format!(
                "conffile {c:?} is not a regular file in the payload"
            )));
        }
    }

    // An alternative's candidate must be in the payload; its link must not be
    // (arena creates the link symlink itself — shipping it would be a conflict).
    for a in &req.manifest.alternatives {
        let has = |rel: &str| tree.nodes.iter().any(|n| n.rel == rel);
        let is_file = |rel: &str| {
            tree.nodes.iter().any(|n| {
                n.rel == rel
                    && matches!(
                        &n.kind,
                        payload::Kind::File | payload::Kind::Hardlink(_) | payload::Kind::Symlink(_)
                    )
            })
        };
        if !is_file(&a.path) {
            return Err(Error::Manifest(format!(
                "alternative {:?} path {:?} is not a file in the payload",
                a.name, a.path
            )));
        }
        if has(&a.link) {
            return Err(Error::Manifest(format!(
                "alternative {:?} link {:?} must not be in the payload (arena creates it)",
                a.name, a.link
            )));
        }
        for sl in &a.slaves {
            if !is_file(&sl.path) {
                return Err(Error::Manifest(format!(
                    "alternative {:?} slave {:?} path {:?} is not a file in the payload",
                    a.name, sl.name, sl.path
                )));
            }
            if has(&sl.link) {
                return Err(Error::Manifest(format!(
                    "alternative {:?} slave {:?} link {:?} must not be in the payload (arena creates it)",
                    a.name, sl.name, sl.link
                )));
            }
        }
    }

    let mut manifest = req.manifest.clone();
    manifest.payload = crate::manifest::PayloadInfo {
        codec: match req.compression {
            Compression::Zstd { .. } => "zstd".into(),
            Compression::None => "none".into(),
        },
        level: match req.compression {
            Compression::Zstd { level, .. } => level,
            Compression::None => 0,
        },
        entries: stats.entries,
        bytes: stats.raw_bytes,
    };
    manifest.signer = req.key.map(|k| signer_name(&k.verifying_key()));
    let manifest_bytes = manifest.canonical_bytes()?;
    if manifest_bytes.len() > u32::MAX as usize {
        return Err(Error::Manifest("manifest larger than 4 GiB".into()));
    }
    let manifest_len = manifest_bytes.len() as u32;
    let manifest_hash: [u8; 32] = *blake3::hash(&manifest_bytes).as_bytes();

    // Preface placeholder; patched once the payload is written.
    sink.write_all(&[0u8; PREFACE_LEN])?;
    sink.write_all(&manifest_bytes)?;

    // Payload, through a meter that hashes and counts the stored bytes.
    // `raw` is counted on the entry stream before any compression.
    let (payload_len, payload_hash, raw) = {
        let mut meter = Meter {
            inner: sink,
            hash: blake3::Hasher::new(),
            written: 0,
        };
        let raw: u64;
        match req.compression {
            Compression::None => {
                let mut counter = RawCounter {
                    inner: &mut meter,
                    n: 0,
                };
                payload::write_tree(&tree, &mut counter)?;
                raw = counter.n;
            }
            Compression::Zstd { level, threads } => {
                let mut enc = zstd::stream::write::Encoder::new(&mut meter, level)?;
                if threads > 0 {
                    enc.multithread(threads)?;
                }
                raw = {
                    let mut counter = RawCounter { inner: &mut enc, n: 0 };
                    payload::write_tree(&tree, &mut counter)?;
                    counter.n
                };
                enc.finish()?;
            }
        }
        if raw != stats.raw_bytes {
            return Err(Error::Payload(format!(
                "entry stream is {raw} bytes, the scan computed {}",
                stats.raw_bytes
            )));
        }
        let written = meter.written;
        let hash = *meter.hash.finalize().as_bytes();
        (written, hash, raw)
    };
    let _ = raw;

    let flags = match req.compression {
        Compression::Zstd { .. } => FLAG_ZSTD,
        Compression::None => 0,
    } | if req.key.is_some() { FLAG_SIGNED } else { 0 };

    let preface = Preface {
        flags,
        manifest_len,
        payload_len,
        payload_raw_len: stats.raw_bytes,
        manifest_hash,
        payload_hash,
    };

    // The preface covers everything before the signature trailer.
    let covered = PREFACE_LEN as u64 + manifest_len as u64 + payload_len;
    sink.seek(SeekFrom::Start(0))?;
    sink.write_all(&preface.to_bytes())?;
    sink.flush()?;

    let nade_id = {
        sink.seek(SeekFrom::Start(0))?;
        let mut h = blake3::Hasher::new();
        let mut left = covered;
        let mut buf = vec![0u8; 256 * 1024];
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let r = sink.read(&mut buf[..want])?;
            if r == 0 {
                return Err(Error::Truncated("sink shorter than what was written".into()));
            }
            h.update(&buf[..r]);
            left -= r as u64;
        }
        *h.finalize().as_bytes()
    };

    sink.seek(SeekFrom::Start(covered))?;
    let mut total = covered;
    if let Some(key) = req.key {
        let sig = sign_nade(key, &nade_id);
        sink.write_all(&sig)?;
        total += 64;
    }
    sink.flush()?;
    // Cut anything left over from a previous, longer file.
    sink.truncate(total)?;
    sink.seek(SeekFrom::Start(total))?;

    Ok(PackSummary {
        nade_id,
        manifest,
        bytes: total,
        signed: req.key.is_some(),
    })
}

/// Pack to a new file at `path` (created or truncated). The file is opened
/// read-write: `pack` reads back what it wrote to compute `nade_id`.
pub fn write_file(path: &Path, req: &PackRequest) -> Result<PackSummary> {
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    pack(&mut f, req)
}

/// Convenience: root as PathBuf for callers building a request.
pub fn root(p: impl Into<PathBuf>) -> PathBuf {
    p.into()
}
