// SPDX-License-Identifier: GPL-2.0-or-later
//! Opening, verifying, listing and extracting `.nade` files.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use ed25519_dalek::VerifyingKey;

use crate::error::{Error, Result};
use crate::manifest::{Manifest, parse_canonical};
use crate::payload::{Record, RecordReader};
use crate::preface::{PREFACE_LEN, Preface};
use crate::sign::{hex, verify_nade};

const MANIFEST_MAX: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Opened {
    /// The 96 preface bytes exactly as they were on disk.
    pub preface_bytes: [u8; PREFACE_LEN],
    pub preface: Preface,
    pub manifest_bytes: Vec<u8>,
    pub manifest: Manifest,
}

/// Read the preface and manifest, checking the manifest hash and canonical form.
/// Leaves the reader positioned at the first byte of the payload.
pub fn open<R: Read>(r: &mut R) -> Result<Opened> {
    let mut preface_bytes = [0u8; PREFACE_LEN];
    r.read_exact(&mut preface_bytes).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            Error::Truncated("file shorter than the 96-byte preface".into())
        } else {
            Error::Io(e)
        }
    })?;
    let preface = Preface::from_bytes(&preface_bytes)?;
    if preface.manifest_len as usize > MANIFEST_MAX {
        return Err(Error::Manifest(format!(
            "manifest_len {} exceeds the {MANIFEST_MAX}-byte limit",
            preface.manifest_len
        )));
    }
    let mut manifest_bytes = vec![0u8; preface.manifest_len as usize];
    r.read_exact(&mut manifest_bytes)
        .map_err(|_| Error::Truncated("manifest shorter than manifest_len".into()))?;
    let got: [u8; 32] = *blake3::hash(&manifest_bytes).as_bytes();
    if got != preface.manifest_hash {
        return Err(Error::HashMismatch("manifest"));
    }
    let manifest = parse_canonical(&manifest_bytes)?;
    if preface.is_zstd() != (manifest.payload.codec == "zstd") {
        return Err(Error::Manifest(format!(
            "preface zstd flag and manifest payload.codec {:?} disagree",
            manifest.payload.codec
        )));
    }
    if !preface.is_zstd() && preface.payload_len != preface.payload_raw_len {
        return Err(Error::Manifest(
            "uncompressed payload with payload_len != payload_raw_len".into(),
        ));
    }
    Ok(Opened {
        preface_bytes,
        preface,
        manifest_bytes,
        manifest,
    })
}

#[derive(Clone, Debug)]
pub struct Verified {
    pub opened: Opened,
    pub nade_id: [u8; 32],
    pub signed: bool,
    pub bytes: u64,
}

impl Verified {
    pub fn nade_id_hex(&self) -> String {
        hex(&self.nade_id)
    }
}

fn check_trailer<R: Read>(
    r: &mut R,
    p: &Preface,
    nade_id: &[u8; 32],
    key: Option<&VerifyingKey>,
) -> Result<bool> {
    let mut signed = false;
    if p.is_signed() {
        let mut sig = [0u8; 64];
        r.read_exact(&mut sig)
            .map_err(|_| Error::Truncated("signature trailer".into()))?;
        if let Some(k) = key {
            verify_nade(k, nade_id, &sig)?;
        }
        signed = true;
    } else if key.is_some() {
        return Err(Error::Signature(
            "file is unsigned but a key was required".into(),
        ));
    }
    let mut extra = [0u8; 1];
    if r.read(&mut extra)? != 0 {
        return Err(Error::TrailingBytes);
    }
    Ok(signed)
}

/// Check the whole file: payload hash, optional signature, no trailing bytes.
/// With `key: Some`, the trailer must be present and valid for that key.
pub fn verify<R: Read>(r: &mut R, key: Option<&VerifyingKey>) -> Result<Verified> {
    let opened = open(r)?;
    let p = &opened.preface;

    let mut hasher = blake3::Hasher::new();
    hasher.update(&opened.preface_bytes);
    hasher.update(&opened.manifest_bytes);
    let mut payload_hasher = blake3::Hasher::new();
    let mut left = p.payload_len;
    let mut buf = vec![0u8; 256 * 1024];
    while left > 0 {
        let want = left.min(buf.len() as u64) as usize;
        let n = r.read(&mut buf[..want])?;
        if n == 0 {
            return Err(Error::Truncated("payload shorter than payload_len".into()));
        }
        hasher.update(&buf[..n]);
        payload_hasher.update(&buf[..n]);
        left -= n as u64;
    }
    if payload_hasher.finalize().as_bytes() != &p.payload_hash {
        return Err(Error::HashMismatch("payload"));
    }
    let nade_id: [u8; 32] = *hasher.finalize().as_bytes();
    let signed = check_trailer(r, p, &nade_id, key)?;
    Ok(Verified {
        nade_id,
        signed,
        bytes: PREFACE_LEN as u64 + p.manifest_len as u64 + p.payload_len + if signed { 64 } else { 0 },
        opened,
    })
}

// ---------------------------------------------------------------------------
// Streaming decode (shared by list and extract)

struct MeterState {
    nade: blake3::Hasher,
    payload: blake3::Hasher,
    n: u64,
}

struct HashReader<R: Read> {
    inner: R,
    st: Rc<RefCell<MeterState>>,
}

impl<R: Read> Read for HashReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let mut st = self.st.borrow_mut();
        st.nade.update(&buf[..n]);
        st.payload.update(&buf[..n]);
        st.n += n as u64;
        Ok(n)
    }
}

struct Counting<R: Read> {
    inner: R,
    n: u64,
}
impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.n += n as u64;
        Ok(n)
    }
}

enum Dec<R: Read> {
    Plain(R),
    Zstd(zstd::stream::read::Decoder<'static, io::BufReader<R>>),
}

impl<R: Read> Read for Dec<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Dec::Plain(r) => r.read(buf),
            Dec::Zstd(d) => d.read(buf),
        }
    }
}

struct Stream<'a, R: Read> {
    opened: Opened,
    st: Rc<RefCell<MeterState>>,
    records: RecordReader<Counting<Dec<HashReader<io::Take<&'a mut R>>>>>,
}

struct StreamEnd {
    nade_id: [u8; 32],
    raw_bytes: u64,
    raw_entries: u64,
}

impl<'a, R: Read> Stream<'a, R> {
    fn new(r: &'a mut R, opened: Opened) -> Result<Stream<'a, R>> {
        let mut nade = blake3::Hasher::new();
        nade.update(&opened.preface_bytes);
        nade.update(&opened.manifest_bytes);
        let st = Rc::new(RefCell::new(MeterState {
            nade,
            payload: blake3::Hasher::new(),
            n: 0,
        }));
        let limited = r.take(opened.preface.payload_len);
        let hr = HashReader {
            inner: limited,
            st: Rc::clone(&st),
        };
        let dec = if opened.preface.is_zstd() {
            Dec::Zstd(zstd::stream::read::Decoder::new(hr)?)
        } else {
            Dec::Plain(hr)
        };
        let records = RecordReader::new(Counting { inner: dec, n: 0 });
        Ok(Stream {
            opened,
            st,
            records,
        })
    }

    /// Drain to the end of the payload and check all counters and hashes.
    fn finish(self) -> Result<StreamEnd> {
        let counting = self.records.into_inner();
        let raw_bytes = counting.n;
        let mut dec = counting.inner;
        let mut buf = [0u8; 8192];
        loop {
            if dec.read(&mut buf)? == 0 {
                break;
            }
        }
        drop(dec);
        let st = self.st.borrow();
        let p = &self.opened.preface;
        if st.n != p.payload_len {
            return Err(Error::Truncated(format!(
                "payload is {} bytes on disk, preface says {}",
                st.n, p.payload_len
            )));
        }
        if st.payload.finalize().as_bytes() != &p.payload_hash {
            return Err(Error::HashMismatch("payload"));
        }
        Ok(StreamEnd {
            nade_id: *st.nade.finalize().as_bytes(),
            raw_bytes,
            raw_entries: self.opened.manifest.payload.entries,
        })
    }
}

/// List the records of a nade (file contents are hashed and discarded).
pub fn list<R: Read>(r: &mut R) -> Result<Vec<Record>> {
    let opened = open(r)?;
    let p = opened.preface.clone();
    let mut s = Stream::new(r, opened)?;
    let mut out = Vec::new();
    let mut entries = 0u64;
    loop {
        match s.records.next()? {
            None => break,
            Some(rec) => {
                if let Record::File { .. } = rec {
                    s.records.copy_file(&mut |_| Ok(()))?;
                    entries += 1;
                } else if rec.path().is_some() {
                    entries += 1;
                }
                out.push(rec);
            }
        }
    }
    let end = s.finish()?;
    if entries != end.raw_entries || end.raw_bytes != p.payload_raw_len {
        return Err(Error::Payload(format!(
            "payload counters disagree with the manifest: {entries} entries / {} bytes vs {} / {}",
            end.raw_bytes, end.raw_entries, p.payload_raw_len
        )));
    }
    // The reader is free again; consume the trailer so trailing bytes are caught.
    check_trailer(r, &p, &end.nade_id, None)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Extraction

#[derive(Clone, Debug, Default)]
pub struct ExtractSummary {
    pub nade_id: [u8; 32],
    pub signed: bool,
    pub entries: u64,
    pub bytes: u64,
}

fn validate_rel(path: &str) -> Result<()> {
    if path.is_empty() {
        return Err(Error::BadPath("empty path".into()));
    }
    if path.contains('\0') {
        return Err(Error::BadPath(format!("NUL in path {path:?}")));
    }
    if path.starts_with('/') {
        return Err(Error::BadPath(format!("absolute path {path}")));
    }
    // Checked component by component on the raw string: `Path::components`
    // would silently drop `.` and empty segments.
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(Error::BadPath(format!("illegal component in {path}")));
        }
    }
    Ok(())
}

fn cstring(p: &Path) -> Result<CString> {
    CString::new(p.as_os_str().as_bytes())
        .map_err(|_| Error::BadPath(format!("NUL in path {}", p.display())))
}

fn set_xattr(path: &Path, name: &str, value: &[u8]) -> Result<()> {
    let p = cstring(path)?;
    let n = CString::new(name).map_err(|_| Error::Payload(format!("NUL in xattr name {name:?}")))?;
    let r = unsafe {
        libc::lsetxattr(
            p.as_ptr(),
            n.as_ptr(),
            value.as_ptr() as *const libc::c_void,
            value.len(),
            0,
        )
    };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    // Filesystems without xattr support are tolerated; real failures are not.
    match e.raw_os_error() {
        Some(libc::EOPNOTSUPP) => Ok(()),
        _ => Err(Error::Io(io::Error::new(
            e.kind(),
            format!("setxattr {name} on {}: {e}", path.display()),
        ))),
    }
}

fn apply_mtime(path: &Path, secs: i64, nanos: i64) -> Result<()> {
    let p = cstring(path)?;
    let t = libc::timespec {
        tv_sec: secs as libc::time_t,
        tv_nsec: nanos as libc::c_long,
    };
    let times = [t, t];
    let r = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            p.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if r != 0 {
        let e = io::Error::last_os_error();
        // Some filesystems (or kernels) refuse utimensat on symlinks; that is not fatal.
        if e.raw_os_error() == Some(libc::EOPNOTSUPP) {
            return Ok(());
        }
        return Err(Error::Io(io::Error::new(
            e.kind(),
            format!("utimensat {}: {e}", path.display()),
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    File,
    Dir,
    Symlink,
    Hardlink,
    Fifo,
    Device,
}

struct Pending {
    dirs: Vec<(PathBuf, u32)>,
    /// Paths relative to the package root; mtimes are applied in `dest` after the move.
    mtimes: Vec<String>,
    at_secs: i64,
    at_nanos: i64,
}

fn extract_into<R: Read>(
    s: &mut Stream<'_, R>,
    staging: &Path,
    pending: &mut Pending,
) -> Result<u64> {
    let mut seen: HashMap<String, Seen> = HashMap::new();
    let mut symlinks: HashSet<String> = HashSet::new();
    let mut last_path: Option<String> = None;
    let mut entries = 0u64;

    loop {
        let rec = match s.records.next()? {
            None => break,
            Some(r) => r,
        };
        match rec {
            Record::Xattr { name, value } => {
                let lp = last_path
                    .as_deref()
                    .ok_or_else(|| Error::Payload("xattr record before any entry".into()))?;
                set_xattr(&staging.join(lp), &name, &value)?;
                continue;
            }
            rec => {
                let path = rec.path().unwrap().to_string();
                validate_rel(&path)?;
                if seen.contains_key(&path) {
                    return Err(Error::Payload(format!("duplicate path {path}")));
                }
                // No entry may live beneath a non-directory entry.
                let mut anc = String::new();
                let comps: Vec<&str> = path.split('/').collect();
                for c in &comps[..comps.len() - 1] {
                    if !anc.is_empty() {
                        anc.push('/');
                    }
                    anc.push_str(c);
                    if symlinks.contains(&anc) || matches!(seen.get(&anc), Some(Seen::File) | Some(Seen::Symlink) | Some(Seen::Fifo) | Some(Seen::Device) | Some(Seen::Hardlink)) {
                        return Err(Error::BadPath(format!(
                            "{path} lies beneath a non-directory entry {anc}"
                        )));
                    }
                }

                let full = staging.join(&path);
                let parent = full.parent().unwrap().to_path_buf();
                let mk_parent = |p: &Path| -> Result<()> {
                    if !p.exists() {
                        fs::create_dir_all(p)?;
                    }
                    Ok(())
                };

                let kind = match rec {
                    Record::File { mode, .. } => {
                        mk_parent(&parent)?;
                        let mut f = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(&full)?;
                        let res = s.records.copy_file(&mut |chunk| {
                            f.write_all(chunk).map_err(Error::Io)
                        });
                        if let Err(e) = res {
                            let _ = fs::remove_file(&full);
                            return Err(e);
                        }
                        drop(f);
                        fs::set_permissions(&full, fs::Permissions::from_mode(mode))?;
                        Seen::File
                    }
                    Record::Dir { mode, .. } => {
                        mk_parent(&parent)?;
                        fs::create_dir(&full)?;
                        pending.dirs.push((full.clone(), mode));
                        Seen::Dir
                    }
                    Record::Symlink { target, .. } => {
                        mk_parent(&parent)?;
                        symlink(&target, &full)?;
                        symlinks.insert(path.clone());
                        Seen::Symlink
                    }
                    Record::Hardlink { target, .. } => {
                        if seen.get(&target) != Some(&Seen::File) {
                            return Err(Error::Payload(format!(
                                "hard link {path} -> {target}: target is not an earlier regular file"
                            )));
                        }
                        let src = staging.join(&target);
                        mk_parent(&parent)?;
                        fs::hard_link(&src, &full)?;
                        Seen::Hardlink
                    }
                    Record::Fifo { mode, .. } => {
                        mk_parent(&parent)?;
                        let c = cstring(&full)?;
                        let r = unsafe { libc::mkfifo(c.as_ptr(), 0o600) };
                        if r != 0 {
                            return Err(Error::Io(io::Error::last_os_error()));
                        }
                        fs::set_permissions(&full, fs::Permissions::from_mode(mode))?;
                        Seen::Fifo
                    }
                    Record::Char { mode, major, minor, .. } => {
                        mk_parent(&parent)?;
                        let c = cstring(&full)?;
                        let dev = libc::makedev(major, minor);
                        let r = unsafe { libc::mknod(c.as_ptr(), 0o600 | libc::S_IFCHR, dev) };
                        if r != 0 {
                            return Err(Error::Io(io::Error::last_os_error()));
                        }
                        fs::set_permissions(&full, fs::Permissions::from_mode(mode))?;
                        Seen::Device
                    }
                    Record::Block { mode, major, minor, .. } => {
                        mk_parent(&parent)?;
                        let c = cstring(&full)?;
                        let dev = libc::makedev(major, minor);
                        let r = unsafe { libc::mknod(c.as_ptr(), 0o600 | libc::S_IFBLK, dev) };
                        if r != 0 {
                            return Err(Error::Io(io::Error::last_os_error()));
                        }
                        fs::set_permissions(&full, fs::Permissions::from_mode(mode))?;
                        Seen::Device
                    }
                    Record::Xattr { .. } => unreachable!(),
                };
                pending.mtimes.push(path.clone());
                seen.insert(path.clone(), kind);
                last_path = Some(path);
                entries += 1;
            }
        }
    }
    Ok(entries)
}

fn move_merge(src: &Path, dst: &Path) -> Result<()> {
    match fs::symlink_metadata(dst) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::rename(src, dst)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
        Ok(m) => {
            let sm = fs::symlink_metadata(src)?;
            if m.is_dir() && sm.is_dir() {
                for ent in fs::read_dir(src)? {
                    let ent = ent?;
                    move_merge(&ent.path(), &dst.join(ent.file_name()))?;
                }
                fs::remove_dir(src)?;
            } else {
                if m.is_dir() {
                    fs::remove_dir_all(dst)?;
                } else {
                    fs::remove_file(dst)?;
                }
                fs::rename(src, dst)?;
            }
            Ok(())
        }
    }
}

/// Extract a nade into `dest`. Everything is written to a hidden staging
/// directory beside `dest` and only moved into `dest` after the payload hash,
/// the counters and (with `key: Some`) the signature have all checked out.
pub fn extract<R: Read>(r: &mut R, dest: &Path, key: Option<&VerifyingKey>) -> Result<ExtractSummary> {
    let opened = open(r)?;
    let manifest = opened.manifest.clone();
    let at = time::OffsetDateTime::parse(
        &manifest.built.at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|e| Error::Manifest(format!("built.at {:?} is not RFC 3339: {e}", manifest.built.at)))?;

    let mut pending = Pending {
        dirs: Vec::new(),
        mtimes: Vec::new(),
        at_secs: at.unix_timestamp(),
        at_nanos: at.nanosecond() as i64,
    };

    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let staging = parent.join(format!(".nade-staging-{}-{nanos}", std::process::id()));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir(&staging)?;

    let p = opened.preface.clone();
    let work = (|| -> Result<(StreamEnd, u64)> {
        let mut s = Stream::new(r, opened)?;
        let entries = extract_into(&mut s, &staging, &mut pending)?;
        let end = s.finish()?;
        Ok((end, entries))
    })();

    let (end, entries) = match work {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };

    if entries != end.raw_entries || end.raw_bytes != p.payload_raw_len {
        let _ = fs::remove_dir_all(&staging);
        return Err(Error::Payload(format!(
            "payload counters disagree with the manifest: {entries} entries / {} bytes vs {} / {}",
            end.raw_bytes, end.raw_entries, p.payload_raw_len
        )));
    }

    // Trailer: the reader is free again now that the stream is finished.
    let signed = match check_trailer(r, &p, &end.nade_id, key) {
        Ok(s) => s,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };

    // Directory modes deepest first, then mtimes everywhere.
    pending.dirs.sort_by(|a, b| b.0.as_os_str().len().cmp(&a.0.as_os_str().len()));
    for (dir, mode) in &pending.dirs {
        fs::set_permissions(dir, fs::Permissions::from_mode(*mode))?;
    }
    fs::create_dir_all(dest)?;
    for ent in fs::read_dir(&staging)? {
        let ent = ent?;
        move_merge(&ent.path(), &dest.join(ent.file_name()))?;
    }
    fs::remove_dir_all(&staging)?;

    // Mtimes last: renaming entries into `dest` bumps directory times.
    for rel in &pending.mtimes {
        apply_mtime(&dest.join(rel), pending.at_secs, pending.at_nanos)?;
    }

    Ok(ExtractSummary {
        nade_id: end.nade_id,
        signed,
        entries,
        bytes: end.raw_bytes,
    })
}
