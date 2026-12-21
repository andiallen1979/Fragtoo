// SPDX-License-Identifier: GPL-2.0-or-later
//! The payload: a sorted stream of entry records describing the packaged tree.
//!
//! ```text
//! tag u8 · path_len u16 · path bytes · mode u32 · then by tag:
//!   F  size u64 · BLAKE3(content) [32] · content bytes
//!   D  —
//!   L  target_len u16 · target bytes
//!   H  ref_len u16 · path of the earlier F this is a hard link to
//!   P  —
//!   C/B major u32 · minor u32
//!   X  name_len u16 · name · value_len u32 · value   (attaches to the preceding entry, no path/mode)
//! ```
//!
//! Entries are ordered bytewise by path; a hard link's target is always an
//! earlier `F` record.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const TAG_FILE: u8 = b'F';
pub const TAG_DIR: u8 = b'D';
pub const TAG_SYMLINK: u8 = b'L';
pub const TAG_HARDLINK: u8 = b'H';
pub const TAG_FIFO: u8 = b'P';
pub const TAG_CHAR: u8 = b'C';
pub const TAG_BLOCK: u8 = b'B';
pub const TAG_XATTR: u8 = b'X';

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PayloadStats {
    /// Number of path entries (F, D, L, H, P, C, B). X records are not counted.
    pub entries: u64,
    /// Size in bytes of the uncompressed payload stream.
    pub raw_bytes: u64,
}

#[derive(Clone, Debug)]
pub(crate) enum Kind {
    File,
    Dir,
    Symlink(String),
    Hardlink(String),
    Fifo,
    Char(u32, u32),
    Block(u32, u32),
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub rel: String,
    pub abs: PathBuf,
    pub kind: Kind,
    pub mode: u32,
    pub size: u64,
    pub xattrs: Vec<(String, Vec<u8>)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Tree {
    pub nodes: Vec<Node>,
    pub stats: PayloadStats,
}

impl Node {
    fn header_len(&self) -> u64 {
        1 + 2 + self.rel.len() as u64 + 4
    }

    fn body_len(&self) -> u64 {
        match &self.kind {
            Kind::File => 8 + 32 + self.size,
            Kind::Dir | Kind::Fifo => 0,
            Kind::Symlink(t) => 2 + t.len() as u64,
            Kind::Hardlink(r) => 2 + r.len() as u64,
            Kind::Char(_, _) | Kind::Block(_, _) => 8,
        }
    }

    fn xattr_len(&self) -> u64 {
        self.xattrs
            .iter()
            .map(|(n, v)| 1 + 2 + n.len() as u64 + 4 + v.len() as u64)
            .sum()
    }
}

/// Linux dev_t encoding, independent of libc.
fn major_minor(dev: u64) -> (u32, u32) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major as u32, minor as u32)
}

fn list_xattrs(path: &Path) -> Vec<(String, Vec<u8>)> {
    let c = match CString::new(path.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    unsafe {
        let n = libc::llistxattr(c.as_ptr(), std::ptr::null_mut(), 0);
        if n <= 0 {
            return Vec::new();
        }
        let mut names = vec![0u8; n as usize];
        let n2 = libc::llistxattr(c.as_ptr(), names.as_mut_ptr() as *mut libc::c_char, n as usize);
        if n2 <= 0 {
            return Vec::new();
        }
        names.truncate(n2 as usize);
        let mut out = Vec::new();
        for name in names.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let cn = match CString::new(name) {
                Ok(x) => x,
                Err(_) => continue,
            };
            let vn = libc::lgetxattr(c.as_ptr(), cn.as_ptr(), std::ptr::null_mut(), 0);
            if vn < 0 {
                continue;
            }
            let mut val = vec![0u8; vn as usize];
            let vn2 = libc::lgetxattr(
                c.as_ptr(),
                cn.as_ptr(),
                val.as_mut_ptr() as *mut libc::c_void,
                vn as usize,
            );
            if vn2 < 0 {
                continue;
            }
            val.truncate(vn2 as usize);
            if let Ok(ns) = std::str::from_utf8(name) {
                out.push((ns.to_string(), val));
            }
        }
        out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        out
    }
}

/// Walk `root`, build the sorted node list and the payload statistics.
pub(crate) fn scan(root: &Path) -> Result<Tree> {
    let meta = fs::symlink_metadata(root)
        .map_err(|e| Error::Io(io::Error::new(e.kind(), format!("{}: {e}", root.display()))))?;
    if !meta.is_dir() {
        return Err(Error::Payload(format!(
            "{} is not a directory",
            root.display()
        )));
    }

    // Collect raw entries first (without hardlink assignment), then sort.
    struct Raw {
        rel: String,
        abs: PathBuf,
        meta: Metadata,
    }
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<Raw>) -> Result<()> {
        let mut children: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by(|a, b| a.file_name().as_bytes().cmp(b.file_name().as_bytes()));
        for ent in children {
            let name = ent.file_name();
            let name_s = name.to_str().ok_or_else(|| {
                Error::BadPath(format!("non-UTF-8 name under {}", dir.display()))
            })?;
            if name_s.contains('/') || name_s == "." || name_s == ".." {
                return Err(Error::BadPath(format!("illegal name {name_s:?}")));
            }
            let rel = if prefix.is_empty() {
                name_s.to_string()
            } else {
                format!("{prefix}/{name_s}")
            };
            if rel.len() > u16::MAX as usize {
                return Err(Error::BadPath(format!("path too long: {rel}")));
            }
            let abs = ent.path();
            let meta = fs::symlink_metadata(&abs)?;
            let is_dir = meta.is_dir();
            out.push(Raw {
                rel,
                abs: abs.clone(),
                meta,
            });
            if is_dir {
                walk(&abs, &{
                    // recompute prefix for children
                    let child_rel = out.last().unwrap().rel.clone();
                    child_rel
                }, out)?;
            }
        }
        Ok(())
    }

    let mut raw = Vec::new();
    walk(root, "", &mut raw)?;
    raw.sort_by(|a, b| a.rel.as_bytes().cmp(b.rel.as_bytes()));

    // A duplicate can only come from a pathological filesystem view; refuse anyway.
    for w in raw.windows(2) {
        if w[0].rel == w[1].rel {
            return Err(Error::Payload(format!("duplicate path {}", w[0].rel)));
        }
    }

    let mut links: HashMap<(u64, u64), String> = HashMap::new();
    let mut nodes = Vec::with_capacity(raw.len());
    let mut entries = 0u64;
    let mut raw_bytes = 0u64;

    for r in raw {
        let ft = r.meta.file_type();
        let (mode, kind, size) = {
            let mode = r.meta.mode() & 0o7777;
            if ft.is_file() {
                let size = r.meta.len();
                if r.meta.nlink() > 1 {
                    let key = (r.meta.dev(), r.meta.ino());
                    if let Some(first) = links.get(&key) {
                        (mode, Kind::Hardlink(first.clone()), 0)
                    } else {
                        links.insert(key, r.rel.clone());
                        (mode, Kind::File, size)
                    }
                } else {
                    (mode, Kind::File, size)
                }
            } else if ft.is_dir() {
                (mode, Kind::Dir, 0)
            } else if ft.is_symlink() {
                let target = fs::read_link(&r.abs)?;
                let t = target
                    .to_str()
                    .ok_or_else(|| Error::BadPath(format!("non-UTF-8 symlink target in {}", r.rel)))?
                    .to_string();
                if t.len() > u16::MAX as usize {
                    return Err(Error::BadPath(format!("symlink target too long: {}", r.rel)));
                }
                (mode, Kind::Symlink(t), 0)
            } else {
                use std::os::unix::fs::FileTypeExt;
                if ft.is_fifo() {
                    (mode, Kind::Fifo, 0)
                } else if ft.is_char_device() {
                    let (a, b) = major_minor(r.meta.rdev());
                    (mode, Kind::Char(a, b), 0)
                } else if ft.is_block_device() {
                    let (a, b) = major_minor(r.meta.rdev());
                    (mode, Kind::Block(a, b), 0)
                } else {
                    return Err(Error::Payload(format!(
                        "socket or unknown file type in package tree: {}",
                        r.rel
                    )));
                }
            }
        };
        // Xattrs: only regular files and directories carry them in practice;
        // ask on everything except devices/fifos where it is meaningless.
        let xattrs = match kind {
            Kind::File | Kind::Dir => list_xattrs(&r.abs),
            _ => Vec::new(),
        };
        let node = Node {
            rel: r.rel,
            abs: r.abs,
            kind,
            mode,
            size,
            xattrs,
        };
        raw_bytes += node.header_len() + node.body_len() + node.xattr_len();
        entries += 1;
        nodes.push(node);
    }

    Ok(Tree {
        nodes,
        stats: PayloadStats { entries, raw_bytes },
    })
}

/// Write the entry stream for a scanned tree.
pub(crate) fn write_tree<W: Write>(tree: &Tree, out: &mut W) -> Result<()> {
    for n in &tree.nodes {
        out.write_all(&[match n.kind {
            Kind::File => TAG_FILE,
            Kind::Dir => TAG_DIR,
            Kind::Symlink(_) => TAG_SYMLINK,
            Kind::Hardlink(_) => TAG_HARDLINK,
            Kind::Fifo => TAG_FIFO,
            Kind::Char(_, _) => TAG_CHAR,
            Kind::Block(_, _) => TAG_BLOCK,
        }])?;
        put_str_u16(out, &n.rel)?;
        out.write_all(&n.mode.to_le_bytes())?;
        match &n.kind {
            Kind::File => {
                out.write_all(&n.size.to_le_bytes())?;
                let mut f = File::open(&n.abs)?;
                if f.metadata()?.len() != n.size {
                    return Err(Error::Payload(format!("{} changed since scan", n.rel)));
                }
                // Hash first, then write hash and stream content.
                // Do it in one pass by buffering the content to a temp? No:
                // hash must precede content, so read the file twice (metadata is cached).
                let hash = hash_file(&n.abs, n.size)?;
                out.write_all(hash.as_bytes())?;
                let mut written = 0u64;
                let mut buf = vec![0u8; 128 * 1024];
                loop {
                    let r = f.read(&mut buf)?;
                    if r == 0 {
                        break;
                    }
                    written += r as u64;
                    if written > n.size {
                        return Err(Error::Payload(format!(
                            "{} grew since scan",
                            n.rel
                        )));
                    }
                    out.write_all(&buf[..r])?;
                }
                if written != n.size {
                    return Err(Error::Payload(format!(
                        "{} shrank since scan ({written} of {} bytes)",
                        n.rel, n.size
                    )));
                }
            }
            Kind::Dir | Kind::Fifo => {}
            Kind::Symlink(t) => put_str_u16(out, t)?,
            Kind::Hardlink(r) => put_str_u16(out, r)?,
            Kind::Char(a, b) | Kind::Block(a, b) => {
                out.write_all(&a.to_le_bytes())?;
                out.write_all(&b.to_le_bytes())?;
            }
        }
        for (name, value) in &n.xattrs {
            out.write_all(&[TAG_XATTR])?;
            put_str_u16(out, name)?;
            if value.len() > u32::MAX as usize {
                return Err(Error::Payload("xattr value too large".into()));
            }
            out.write_all(&(value.len() as u32).to_le_bytes())?;
            out.write_all(value)?;
        }
    }
    Ok(())
}

fn put_str_u16<W: Write>(out: &mut W, s: &str) -> Result<()> {
    if s.len() > u16::MAX as usize {
        return Err(Error::BadPath(format!("string too long: {s}")));
    }
    out.write_all(&(s.len() as u16).to_le_bytes())?;
    out.write_all(s.as_bytes())?;
    Ok(())
}

fn hash_file(path: &Path, expect: u64) -> Result<blake3::Hash> {
    let mut f = File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut n = 0u64;
    loop {
        let r = f.read(&mut buf)?;
        if r == 0 {
            break;
        }
        n += r as u64;
        h.update(&buf[..r]);
    }
    if n != expect {
        return Err(Error::Payload(format!(
            "{} is {n} bytes, scan said {expect}",
            path.display()
        )));
    }
    Ok(h.finalize())
}

// ---------------------------------------------------------------------------
// Reading

/// One decoded entry record. For `File`, `size` content bytes follow and must be
/// consumed with [`RecordReader::copy_file`] before the next call to `next`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    File { path: String, mode: u32, size: u64, hash: [u8; 32] },
    Dir { path: String, mode: u32 },
    Symlink { path: String, mode: u32, target: String },
    Hardlink { path: String, mode: u32, target: String },
    Fifo { path: String, mode: u32 },
    Char { path: String, mode: u32, major: u32, minor: u32 },
    Block { path: String, mode: u32, major: u32, minor: u32 },
    Xattr { name: String, value: Vec<u8> },
}

impl Record {
    pub fn path(&self) -> Option<&str> {
        match self {
            Record::File { path, .. }
            | Record::Dir { path, .. }
            | Record::Symlink { path, .. }
            | Record::Hardlink { path, .. }
            | Record::Fifo { path, .. }
            | Record::Char { path, .. }
            | Record::Block { path, .. } => Some(path),
            Record::Xattr { .. } => None,
        }
    }
}

pub struct RecordReader<R: Read> {
    inner: R,
    pending_file: Option<(u64, [u8; 32])>,
    done: bool,
}

impl<R: Read> RecordReader<R> {
    pub fn new(inner: R) -> Self {
        RecordReader {
            inner,
            pending_file: None,
            done: false,
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    fn exact(&mut self, buf: &mut [u8]) -> Result<()> {
        self.inner.read_exact(buf).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                Error::Payload("truncated entry stream".into())
            } else {
                Error::Io(e)
            }
        })
    }

    fn u16(&mut self) -> Result<u16> {
        let mut b = [0u8; 2];
        self.exact(&mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn u32(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn u64(&mut self) -> Result<u64> {
        let mut b = [0u8; 8];
        self.exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn utf8(&mut self, len: usize, what: &str) -> Result<String> {
        let mut v = vec![0u8; len];
        self.exact(&mut v)?;
        String::from_utf8(v).map_err(|_| Error::Payload(format!("{what} is not UTF-8")))
    }

    /// Read the content of the `File` record just returned by `next`.
    pub fn copy_file(&mut self, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let (size, expect) = self
            .pending_file
            .take()
            .ok_or_else(|| Error::Payload("no file record pending".into()))?;
        let mut h = blake3::Hasher::new();
        let mut left = size;
        let mut buf = vec![0u8; 128 * 1024];
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let r = self.inner.read(&mut buf[..want])?;
            if r == 0 {
                return Err(Error::Payload("truncated file content".into()));
            }
            h.update(&buf[..r]);
            sink(&buf[..r])?;
            left -= r as u64;
        }
        if h.finalize().as_bytes() != &expect {
            return Err(Error::Payload("file content hash mismatch".into()));
        }
        Ok(())
    }

    /// Skip a pending file's content, verifying its hash without keeping the data.
    fn skip_file(&mut self) -> Result<()> {
        self.copy_file(&mut |_| Ok(()))
    }

    pub fn next(&mut self) -> Result<Option<Record>> {
        if self.pending_file.take().is_some() {
            return Err(Error::Payload(
                "file content was not consumed before the next record".into(),
            ));
        }
        if self.done {
            return Ok(None);
        }
        let mut tag = [0u8; 1];
        loop {
            match self.inner.read(&mut tag) {
                Ok(0) => {
                    self.done = true;
                    return Ok(None);
                }
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        let tag = tag[0];
        if tag == TAG_XATTR {
            let name_len = self.u16()? as usize;
            let name = self.utf8(name_len, "xattr name")?;
            let len = self.u32()? as usize;
            let mut value = vec![0u8; len];
            self.exact(&mut value)?;
            return Ok(Some(Record::Xattr { name, value }));
        }
        let plen = self.u16()? as usize;
        let path = self.utf8(plen, "path")?;
        let mode = self.u32()?;
        let rec = match tag {
            TAG_FILE => {
                let size = self.u64()?;
                let mut hash = [0u8; 32];
                self.exact(&mut hash)?;
                self.pending_file = Some((size, hash));
                Record::File { path, mode, size, hash }
            }
            TAG_DIR => Record::Dir { path, mode },
            TAG_SYMLINK => {
                let l = self.u16()? as usize;
                let target = self.utf8(l, "symlink target")?;
                Record::Symlink { path, mode, target }
            }
            TAG_HARDLINK => {
                let l = self.u16()? as usize;
                let target = self.utf8(l, "hardlink reference")?;
                Record::Hardlink { path, mode, target }
            }
            TAG_FIFO => Record::Fifo { path, mode },
            TAG_CHAR => Record::Char { path, mode, major: self.u32()?, minor: self.u32()? },
            TAG_BLOCK => Record::Block { path, mode, major: self.u32()?, minor: self.u32()? },
            other => {
                return Err(Error::Payload(format!(
                    "unknown entry tag {:#04x}",
                    other
                )))
            }
        };
        Ok(Some(rec))
    }
}

impl<R: Read> RecordReader<R> {
    /// Drain the stream to the end (skipping file contents with hash checks).
    /// Returns the number of path records seen.
    pub fn drain(&mut self) -> Result<u64> {
        let mut n = 0;
        while let Some(rec) = self.next()? {
            if let Record::File { .. } = rec {
                self.skip_file()?;
            }
            if rec.path().is_some() {
                n += 1;
            }
        }
        Ok(n)
    }
}
