// SPDX-License-Identifier: GPL-2.0-or-later
//! Round-trip tests for the `.nade` format against a synthetic package tree.

use grin::manifest::{self, Built, Fingerprint, Kind, Manifest, Origin, PayloadInfo, Role, UseSet};
use ed25519_dalek::SigningKey;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

const BUILT_AT: &str = "2026-12-21T00:00:00Z";
/// The published design this release was built from (any 64 lowercase hex digest).
const DESIGN: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";
const BUILT_AT_EPOCH: i64 = 1797811200;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("nade-test-{}-{}-{}", std::process::id(), tag, n));
        if p.exists() {
            let _ = fs::remove_dir_all(&p);
        }
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn manifest() -> Manifest {
    Manifest {
        atom: "=sci-ml/ggml-1.2.3".into(),
        cp: "sci-ml/ggml".into(),
        version: "1.2.3".into(),
        revision: 0,
        slot: "0".into(),
        subslot: "0".into(),
        map: "fragtoo".into(),
        channel: "kevin/0.0.1".into(),
        kind: Kind::Bin,
        role: Some(Role::Runtime),
        origin: Origin::Release,
        loadout: Some(DESIGN.into()),
        patches: None,
        basis: None,
        kernel: None,
        firmware: None,
        fingerprint: Fingerprint {
            arch: "amd64".into(),
            march: "znver5".into(),
            cflags: "-O2 -pipe -march=znver5".into(),
            abi: "systemd".into(),
            use_flags: vec!["lto".into(), "pgo".into()],
            keywords: vec!["amd64".into()],
        },
        use_flags: UseSet {
            on: vec!["cuda".into(), "opencl".into()],
            off: vec!["blas".into()],
        },
        deps: vec!["dev-libs/foo>=1.2".into(), "virtual/libc".into()],
        provides: vec![],
        conflicts: vec!["dev-libs/old-ggml".into()],
        conffiles: vec![],
        alternatives: vec![],
        breaks: vec!["dev-libs/foo<1.2".into()],
        built: Built {
            at: BUILT_AT.into(),
            by: "spawn 0.1.0".into(),
            recipe: "blake3:00".into(),
        },
        payload: PayloadInfo {
            codec: "zstd".into(),
            level: 19,
            entries: 0,
            bytes: 0,
        },
        signer: None,
    }
}

fn write_file(root: &Path, rel: &str, data: &[u8], mode: u32) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut f = File::create(&p).unwrap();
    f.write_all(data).unwrap();
    drop(f);
    fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(target_os = "linux")]
fn set_xattr(path: &Path, name: &str, value: &[u8]) -> bool {
    use std::ffi::CString;
    let p = CString::new(path.as_os_str().as_bytes()).unwrap();
    let n = CString::new(name).unwrap();
    unsafe {
        libc::setxattr(
            p.as_ptr(),
            n.as_ptr(),
            value.as_ptr() as *const libc::c_void,
            value.len(),
            0,
        ) == 0
    }
}

/// A small package-shaped tree covering every record kind a non-root test can create.
/// Returns the xattr that was actually set (if the filesystem allowed it).
fn sample_tree(root: &Path) -> Option<(&'static str, &'static [u8])> {
    fs::create_dir_all(root).unwrap();

    // Compressible text, a big-ish blob, an executable, a setuid binary.
    let mut text = String::new();
    for i in 0..2000 {
        text.push_str(&format!("line {i}: hello from fragtoo's nade round trip\n"));
    }
    write_file(root, "usr/bin/hello", text.as_bytes(), 0o755);
    let mut blob = Vec::with_capacity(64 * 1024);
    let mut x: u32 = 0x1234_5678;
    for _ in 0..64 * 1024 {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        blob.push((x >> 24) as u8);
    }
    write_file(root, "usr/lib/libhello.so.1.0", &blob, 0o644);
    write_file(root, "usr/bin/suid-helper", b"setuid helper\n", 0o4755);
    write_file(root, "etc/hello.conf", b"greeting=hello\n", 0o600);
    write_file(root, "usr/share/doc/hello/README", b"read me\n", 0o644);

    // Hard link: usr/bin/hello sorts before usr/bin/hello-link.
    fs::hard_link(root.join("usr/bin/hello"), root.join("usr/bin/hello-link")).unwrap();

    // Symlink chain.
    symlink("libhello.so.1.0", root.join("usr/lib/libhello.so.1")).unwrap();
    symlink("libhello.so.1", root.join("usr/lib/libhello.so")).unwrap();

    // Empty directory and a FIFO.
    fs::create_dir_all(root.join("var/empty")).unwrap();
    fs::set_permissions(root.join("var/empty"), fs::Permissions::from_mode(0o750)).unwrap();
    fs::create_dir_all(root.join("run")).unwrap();
    {
        use std::ffi::CString;
        let c = CString::new(root.join("run/hello.pipe").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
    }

    // xattr if the filesystem supports user.* xattrs.
    if set_xattr(&root.join("etc/hello.conf"), "user.nade_test", b"v1") {
        Some(("user.nade_test", b"v1"))
    } else {
        None
    }
}

fn pack_signed(root: &Path, seed: u8) -> (Cursor<Vec<u8>>, grin::PackSummary) {
    let k = key(seed);
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root,
        manifest: manifest(),
        compression: grin::Compression::default(),
        key: Some(&k),
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    cur.set_position(0);
    (cur, sum)
}

fn rewind(cur: &mut Cursor<Vec<u8>>) {
    cur.set_position(0);
}

fn read_all(cur: &mut Cursor<Vec<u8>>) -> Vec<u8> {
    cur.set_position(0);
    let mut v = Vec::new();
    cur.read_to_end(&mut v).unwrap();
    cur.set_position(0);
    v
}

#[test]
fn signed_round_trip_verify_list_extract() {
    let td = TempDir::new("roundtrip");
    let src = td.path().join("src");
    let xattr = sample_tree(&src);
    let (mut cur, sum) = pack_signed(&src, 7);
    let bytes = read_all(&mut cur);

    // Summary agrees with the bytes on disk.
    assert!(sum.signed);
    assert_eq!(sum.bytes, bytes.len() as u64);
    assert_eq!(&bytes[..8], b"FRAGNADE");
    assert_eq!(sum.manifest.payload.codec, "zstd");
    assert!(sum.manifest.payload.level >= 1);
    assert_eq!(sum.manifest.signer.as_deref(), Some(grin::sign::signer_name(&key(7).verifying_key()).as_str()));
    // nade_id = BLAKE3 of everything before the 64-byte trailer.
    let independent = *blake3::hash(&bytes[..bytes.len() - 64]).as_bytes();
    assert_eq!(independent, sum.nade_id);

    // Verify: right key, no key, wrong key.
    let good = key(7).verifying_key();
    let v = grin::verify(&mut cur, Some(&good)).unwrap();
    assert!(v.signed);
    assert_eq!(v.nade_id, sum.nade_id);
    assert_eq!(v.bytes, bytes.len() as u64);
    assert_eq!(v.opened.manifest.atom, "=sci-ml/ggml-1.2.3");
    assert_eq!(v.opened.manifest.fingerprint.march, "znver5");
    assert_eq!(v.opened.manifest.use_flags.on, vec!["cuda", "opencl"]);

    rewind(&mut cur);
    let v = grin::verify(&mut cur, None).unwrap();
    assert!(v.signed);
    rewind(&mut cur);
    let e = grin::verify(&mut cur, Some(&key(8).verifying_key())).unwrap_err();
    assert!(matches!(e, grin::Error::Signature(_)), "{e}");

    // The manifest bytes inside the file are canonical.
    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.canonical_bytes().unwrap(), opened.manifest_bytes);

    // List.
    rewind(&mut cur);
    let recs = grin::list(&mut cur).unwrap();
    let files: Vec<(String, u32, u64)> = recs
        .iter()
        .filter_map(|r| match r {
            grin::payload::Record::File { path, mode, size, .. } => Some((path.clone(), *mode, *size)),
            _ => None,
        })
        .collect();
    assert!(files.contains(&("etc/hello.conf".to_string(), 0o600, 15)));
    assert!(files.contains(&("usr/bin/suid-helper".to_string(), 0o4755, 14)));
    let hello_len = fs::metadata(src.join("usr/bin/hello")).unwrap().len();
    let hello = files.iter().find(|f| f.0 == "usr/bin/hello").unwrap();
    assert_eq!(hello.1, 0o755);
    assert_eq!(hello.2, hello_len);
    assert!(files.contains(&("usr/lib/libhello.so.1.0".to_string(), 0o644, 64 * 1024)));
    let hardlinks: Vec<_> = recs
        .iter()
        .filter_map(|r| match r {
            grin::payload::Record::Hardlink { path, target, .. } => Some((path.as_str(), target.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(hardlinks, vec![("usr/bin/hello-link", "usr/bin/hello")]);
    // Hard link carries no content hash/size, only a reference: content stored once.
    let rec_links: Vec<_> = recs
        .iter()
        .filter_map(|r| match r {
            grin::payload::Record::Symlink { path, target, .. } => Some((path.as_str(), target.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        rec_links,
        vec![
            ("usr/lib/libhello.so", "libhello.so.1"),
            ("usr/lib/libhello.so.1", "libhello.so.1.0"),
        ]
    );
    // Sorted bytewise by path.
    let paths: Vec<&str> = recs.iter().filter_map(|r| r.path()).collect();
    let mut sorted = paths.clone();
    sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert_eq!(paths, sorted);
    if let Some((name, value)) = xattr {
        assert!(recs
            .iter()
            .any(|r| matches!(r, grin::payload::Record::Xattr { name: n, value: v } if n == name && v == value)));
    }

    // Extract.
    rewind(&mut cur);
    let dest = td.path().join("dest");
    let sum2 = grin::extract(&mut cur, &dest, Some(&good)).unwrap();
    assert!(sum2.signed);
    assert_eq!(sum2.nade_id, sum.nade_id);
    assert_eq!(sum2.entries, sum.manifest.payload.entries);
    assert_eq!(sum2.bytes, sum.manifest.payload.bytes);
    // No staging leftovers beside dest.
    assert!(!fs::read_dir(td.path())
        .unwrap()
        .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".nade-staging")));

    let check = |rel: &str| {
        let a = src.join(rel);
        let b = dest.join(rel);
        let ma = fs::symlink_metadata(&a).unwrap();
        let mb = fs::symlink_metadata(&b).unwrap();
        assert_eq!(ma.mode() & 0o7777, mb.mode() & 0o7777, "mode of {rel}");
        assert_eq!(mb.mtime(), BUILT_AT_EPOCH, "mtime of {rel}");
        assert_eq!(ma.file_type().is_symlink(), mb.file_type().is_symlink());
    };
    for rel in [
        "usr",
        "usr/bin",
        "usr/bin/hello",
        "usr/bin/hello-link",
        "usr/bin/suid-helper",
        "usr/lib",
        "usr/lib/libhello.so.1.0",
        "usr/lib/libhello.so.1",
        "usr/lib/libhello.so",
        "usr/share/doc/hello/README",
        "etc/hello.conf",
        "var/empty",
        "run/hello.pipe",
    ] {
        check(rel);
    }
    assert_eq!(fs::read(dest.join("usr/bin/hello")).unwrap(), fs::read(src.join("usr/bin/hello")).unwrap());
    assert_eq!(
        fs::read(dest.join("usr/lib/libhello.so.1.0")).unwrap(),
        fs::read(src.join("usr/lib/libhello.so.1.0")).unwrap()
    );
    assert_eq!(fs::read_link(dest.join("usr/lib/libhello.so.1")).unwrap(), PathBuf::from("libhello.so.1.0"));
    assert_eq!(fs::read_link(dest.join("usr/lib/libhello.so")).unwrap(), PathBuf::from("libhello.so.1"));

    // Hard link really is one: same inode, nlink 2.
    let m1 = fs::symlink_metadata(dest.join("usr/bin/hello")).unwrap();
    let m2 = fs::symlink_metadata(dest.join("usr/bin/hello-link")).unwrap();
    assert_eq!((m1.dev(), m1.ino()), (m2.dev(), m2.ino()));
    assert_eq!(m1.nlink(), 2);
    // Setuid preserved.
    assert_eq!(m1.mode() & 0o7777, 0o755);
    assert_eq!(fs::symlink_metadata(dest.join("usr/bin/suid-helper")).unwrap().mode() & 0o7777, 0o4755);
    // FIFO.
    {
        use std::os::unix::fs::FileTypeExt;
        assert!(fs::symlink_metadata(dest.join("run/hello.pipe")).unwrap().file_type().is_fifo());
    }
    // Xattr.
    if let Some((name, value)) = xattr {
        use std::ffi::CString;
        let p = CString::new(dest.join("etc/hello.conf").as_os_str().as_bytes()).unwrap();
        let n = CString::new(name).unwrap();
        let mut buf = vec![0u8; 64];
        let got = unsafe { libc::getxattr(p.as_ptr(), n.as_ptr(), buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        assert_eq!(got, value.len() as isize);
        assert_eq!(&buf[..got as usize], value);
    }
}

#[test]
fn tampering_is_detected() {
    let td = TempDir::new("tamper");
    let src = td.path().join("src");
    sample_tree(&src);
    let (mut cur, _sum) = pack_signed(&src, 7);
    let good = key(7).verifying_key();
    let original = read_all(&mut cur);

    let try_mut = |off: usize, mask: u8| -> grin::Error {
        let mut b = original.clone();
        b[off] ^= mask;
        let mut c = Cursor::new(b);
        grin::verify(&mut c, Some(&good)).unwrap_err()
    };

    // magic
    assert!(matches!(try_mut(0, 0xff), grin::Error::BadPreface(_)));
    // a manifest byte (after the 96-byte preface)
    assert!(matches!(try_mut(100, 0x01), grin::Error::HashMismatch("manifest") | grin::Error::Manifest(_)));
    // deep in the payload
    let p = grin::Preface::from_bytes(&original).unwrap();
    let mid = 96 + p.manifest_len as usize + 50;
    assert!(matches!(try_mut(mid, 0x01), grin::Error::HashMismatch("payload")));
    // a trailer byte
    let last = original.len() - 1;
    assert!(matches!(try_mut(last, 0x01), grin::Error::Signature(_)));

    // Trailing garbage.
    let mut b = original.clone();
    b.push(0);
    let mut c = Cursor::new(b);
    assert!(matches!(grin::verify(&mut c, Some(&good)).unwrap_err(), grin::Error::TrailingBytes));

    // Truncated payload.
    let mut b = original.clone();
    b.truncate(original.len() - 100);
    let mut c = Cursor::new(b);
    assert!(grin::verify(&mut c, Some(&good)).is_err());

    // Extraction refuses a tampered payload too and leaves no staging dir behind.
    let mut b = original.clone();
    let off = 96 + p.manifest_len as usize + 50;
    b[off] ^= 0xff;
    let mut c = Cursor::new(b);
    let dest = td.path().join("dest");
    assert!(grin::extract(&mut c, &dest, Some(&good)).is_err());
    assert!(!fs::read_dir(td.path()).unwrap().any(|e| {
        e.unwrap().file_name().to_string_lossy().starts_with(".nade-staging")
    }));
}

#[test]
fn provenance_round_trips_inside_the_signed_bytes() {
    let td = TempDir::new("prov");
    let src = td.path().join("src");
    sample_tree(&src);
    let (mut cur, sum) = pack_signed(&src, 7);
    let bytes = read_all(&mut cur);
    let good = key(7).verifying_key();

    // The release nade carries origin + loadout, and both are in the canonical
    // manifest whose bytes the preface hashes (and whose hash the trailer signs).
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.origin, Origin::Release);
    assert_eq!(opened.manifest.loadout.as_deref(), Some(DESIGN));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""origin":"release""#));
    assert!(text.contains(&format!(r#""loadout":"{DESIGN}""#)));
    assert!(text.find(r#""loadout""#).unwrap() < text.find(r#""origin""#).unwrap());
    // Summary agrees.
    assert_eq!(sum.manifest.origin, Origin::Release);
    assert_eq!(sum.manifest.loadout.as_deref(), Some(DESIGN));

    // Changing one hex digit of the loadout inside the file breaks the manifest hash
    // before the manifest is even parsed.
    let at = bytes
        .windows(DESIGN.len())
        .position(|w| w == DESIGN.as_bytes())
        .unwrap();
    let mut b = bytes.clone();
    b[at] = if b[at] == b'c' { b'd' } else { b'c' };
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&good)).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // Rewriting "release" to another word breaks the hash the same way — the origin
    // is covered even before JSON parsing gets a say.
    let at = bytes
        .windows(7)
        .position(|w| w == b"release")
        .unwrap();
    let mut b = bytes.clone();
    b[at] = b'x';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&good)).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));
}

#[test]
fn local_build_is_labelled_local_and_cannot_be_relabelled() {
    let td = TempDir::new("local");
    let src = td.path().join("src");
    sample_tree(&src);
    let mut m = manifest();
    m.origin = Origin::Local;
    m.loadout = Some(DESIGN.into());
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::None,
        key: None,
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    assert!(sum.manifest.origin == Origin::Local && sum.manifest.origin.as_str() == "local");
    let bytes = read_all(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.origin, Origin::Local);
    assert_eq!(opened.manifest.loadout.as_deref(), Some(DESIGN));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""origin":"local""#));
    // Verify (no key: local builds are unsigned) succeeds as-is.
    rewind(&mut cur);
    let v = grin::verify(&mut cur, None).unwrap();
    assert!(!v.signed);

    // Relabelling the stored bytes (local -> release is a longer string, so flip a
    // byte of the word instead) breaks the manifest hash: provenance cannot be edited.
    let at = bytes.windows(5).position(|w| w == b"local").unwrap();
    let mut b = bytes.clone();
    b[at] = b'x';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, None).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // Omitted loadout on a local build: the key is absent from canonical bytes and the
    // manifest is still valid.
    let mut m = manifest();
    m.origin = Origin::Local;
    m.loadout = None;
    let mut cur2 = Cursor::new(Vec::new());
    let req2 = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::None,
        key: None,
    };
    grin::pack(&mut cur2, &req2).unwrap();
    rewind(&mut cur2);
    let opened2 = grin::open(&mut cur2).unwrap();
    assert_eq!(opened2.manifest.origin, Origin::Local);
    assert_eq!(opened2.manifest.loadout, None);
    assert!(!std::str::from_utf8(&opened2.manifest_bytes).unwrap().contains("loadout"));
}

#[test]
fn release_without_valid_loadout_is_refused_by_pack() {
    let td = TempDir::new("rule");
    let src = td.path().join("src");
    sample_tree(&src);
    for bad in [None, Some("abc".to_string()), Some("AB".repeat(32))] {
        let mut m = manifest();
        m.loadout = bad;
        let mut cur = Cursor::new(Vec::new());
        let req = grin::write::PackRequest {
            root: &src,
            manifest: m,
            compression: grin::Compression::None,
            key: None,
        };
        let e = grin::pack(&mut cur, &req).unwrap_err();
        assert!(matches!(e, grin::Error::Manifest(_)), "{e}");
    }
}

#[test]
fn conflicts_and_breaks_round_trip_and_are_covered_by_the_hashes() {
    let td = TempDir::new("cb");
    let src = td.path().join("src");
    sample_tree(&src);
    let (mut cur, sum) = pack_signed(&src, 9);
    assert_eq!(sum.manifest.conflicts, vec!["dev-libs/old-ggml".to_string()]);
    assert_eq!(sum.manifest.breaks, vec!["dev-libs/foo<1.2".to_string()]);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.conflicts, sum.manifest.conflicts);
    assert_eq!(opened.manifest.breaks, sum.manifest.breaks);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""conflicts":["dev-libs/old-ggml"]"#));
    assert!(text.contains(r#""breaks":["dev-libs/foo<1.2"]"#));

    // An omitted list is the empty list (older manifests without the fields still parse)…
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    v.as_object_mut().unwrap().remove("conflicts");
    v.as_object_mut().unwrap().remove("breaks");
    let parsed: Manifest = serde_json::from_value(v).unwrap();
    assert!(parsed.conflicts.is_empty() && parsed.breaks.is_empty());

    // …and any edit to a stored entry breaks the manifest hash (it is signed data).
    let bytes = read_all(&mut cur);
    let at = bytes.windows(8).position(|w| w == b"old-ggml").unwrap() + 7;
    let mut b = bytes.clone();
    b[at] = b'x';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(9).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));
}

#[test]
fn patches_digest_round_trips_and_cannot_be_edited() {
    let td = TempDir::new("patches");
    let src = td.path().join("src");
    sample_tree(&src);
    let patch_digest = format!("{}{}", "a1".repeat(16), "b2".repeat(16)); // 64 hex
    let mut m = manifest();
    m.patches = Some(patch_digest.clone());
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::default(),
        key: Some(&key(9)),
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    assert_eq!(sum.manifest.patches.as_deref(), Some(patch_digest.as_str()));

    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.patches.as_deref(), Some(patch_digest.as_str()));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(&format!(r#""patches":"{patch_digest}""#)));

    // An absent patches key still parses (older manifests) and the struct says None.
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    v.as_object_mut().unwrap().remove("patches");
    let parsed: Manifest = serde_json::from_value(v).unwrap();
    assert!(parsed.patches.is_none());

    // Editing the stored digest changes the manifest hash before anything parses it.
    let bytes = read_all(&mut cur);
    let at = bytes.windows(4).position(|w| w == b"a1a1").unwrap();
    let mut b = bytes.clone();
    b[at] = b'f';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(9).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // A malformed digest (uppercase, wrong length) is refused by pack.
    for bad in ["A1".repeat(32), "a1".repeat(31), "nothex".into()] {
        let mut m = manifest();
        m.patches = Some(bad);
        let req = grin::write::PackRequest {
            root: &src,
            manifest: m,
            compression: grin::Compression::None,
            key: None,
        };
        let mut cur = Cursor::new(Vec::new());
        let e = grin::pack(&mut cur, &req).unwrap_err();
        assert!(matches!(e, grin::Error::Manifest(_)), "{e}");
    }
}

#[test]
fn unsigned_and_uncompressed() {
    let td = TempDir::new("plain");
    let src = td.path().join("src");
    sample_tree(&src);
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: manifest(),
        compression: grin::Compression::None,
        key: None,
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    assert!(!sum.signed);
    assert_eq!(sum.manifest.payload.codec, "none");
    assert_eq!(sum.manifest.payload.level, 0);
    let bytes = read_all(&mut cur);
    let preface = grin::Preface::from_bytes(&bytes).unwrap();
    assert!(!preface.is_zstd());
    assert!(!preface.is_signed());
    assert_eq!(preface.payload_len, preface.payload_raw_len);
    assert_eq!(preface.payload_raw_len, sum.manifest.payload.bytes);
    assert_eq!(bytes.len() as u64, sum.bytes);

    rewind(&mut cur);
    let v = grin::verify(&mut cur, None).unwrap();
    assert!(!v.signed);
    // A required key rejects an unsigned file.
    rewind(&mut cur);
    let e = grin::verify(&mut cur, Some(&key(7).verifying_key())).unwrap_err();
    assert!(matches!(e, grin::Error::Signature(_)), "{e}");

    rewind(&mut cur);
    let dest = td.path().join("dest");
    let s = grin::extract(&mut cur, &dest, None).unwrap();
    assert!(!s.signed);
    assert_eq!(s.bytes, sum.manifest.payload.bytes);
    assert_eq!(fs::read(dest.join("etc/hello.conf")).unwrap(), b"greeting=hello\n");
}

#[test]
fn default_compression_is_smaller_than_raw_and_records_level() {
    let td = TempDir::new("zstd");
    let src = td.path().join("src");
    sample_tree(&src);
    let (mut zcur, zsum) = pack_signed(&src, 7);
    let zbytes = read_all(&mut zcur);

    let mut ncur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: manifest(),
        compression: grin::Compression::None,
        key: Some(&key(7)),
    };
    let nsum = grin::pack(&mut ncur, &req).unwrap();
    assert!(zsum.bytes < nsum.bytes, "zstd {} vs none {}", zsum.bytes, nsum.bytes);
    assert_eq!(zsum.manifest.payload.bytes, nsum.manifest.payload.bytes, "raw stream identical");
    assert_eq!(zsum.manifest.payload.entries, nsum.manifest.payload.entries);
    let preface = grin::Preface::from_bytes(&zbytes).unwrap();
    assert!(preface.is_zstd());
    assert!(preface.payload_len < preface.payload_raw_len);
    assert_eq!(zsum.manifest.payload.level, 19);
}

// ---------------------------------------------------------------------------
// Hand-built payloads: what a malicious or broken producer could send.

fn raw_nade(records: &[u8], entries: u64, raw_len: u64, zstd: bool) -> Cursor<Vec<u8>> {
    let mut m = manifest();
    m.payload = PayloadInfo {
        codec: if zstd { "zstd".into() } else { "none".into() },
        level: 0,
        entries,
        bytes: raw_len,
    };
    let mbytes = m.canonical_bytes().unwrap();
    let (stored, raw) = if zstd {
        let out = zstd::encode_all(records, 1).unwrap();
        let raw = records.len() as u64;
        (out, raw)
    } else {
        (records.to_vec(), records.len() as u64)
    };
    let preface = grin::Preface {
        flags: if zstd { grin::FLAG_ZSTD } else { 0 },
        manifest_len: mbytes.len() as u32,
        payload_len: stored.len() as u64,
        payload_raw_len: raw,
        manifest_hash: *blake3::hash(&mbytes).as_bytes(),
        payload_hash: *blake3::hash(&stored).as_bytes(),
    };
    let mut v = Vec::new();
    v.extend_from_slice(&preface.to_bytes());
    v.extend_from_slice(&mbytes);
    v.extend_from_slice(&stored);
    let _ = raw_len;
    Cursor::new(v)
}

fn dir_record(path: &str, mode: u32) -> Vec<u8> {
    let mut v = vec![b'D'];
    v.extend_from_slice(&(path.len() as u16).to_le_bytes());
    v.extend_from_slice(path.as_bytes());
    v.extend_from_slice(&mode.to_le_bytes());
    v
}

#[test]
fn traversal_and_absolute_paths_are_rejected() {
    let td = TempDir::new("evil");
    for bad in ["../evil", "a/../../evil", "/etc/passwd", "./x", "a/./b", ""] {
        let rec = dir_record(bad, 0o755);
        let mut cur = raw_nade(&rec, 1, rec.len() as u64, false);
        let dest = td.path().join("dest");
        let e = grin::extract(&mut cur, &dest, None).unwrap_err();
        assert!(matches!(e, grin::Error::BadPath(_)), "{bad:?} -> {e}");
        assert!(!dest.exists(), "nothing may be created for {bad:?}");
    }
}

#[test]
fn duplicate_paths_and_bad_hardlinks_are_rejected() {
    let td = TempDir::new("dups");
    // Two directory records for the same path.
    let mut rec = dir_record("usr", 0o755);
    rec.extend_from_slice(&dir_record("usr", 0o755));
    let mut cur = raw_nade(&rec, 2, rec.len() as u64, false);
    let e = grin::extract(&mut cur, &td.path().join("d1"), None).unwrap_err();
    assert!(matches!(e, grin::Error::Payload(_)), "{e}");

    // Hard link to a path that was never written.
    let mut h = vec![b'H'];
    h.extend_from_slice(&(1u16).to_le_bytes());
    h.push(b'a');
    h.extend_from_slice(&0o644u32.to_le_bytes());
    h.extend_from_slice(&(7u16).to_le_bytes());
    h.extend_from_slice(b"missing");
    let mut cur = raw_nade(&h, 1, h.len() as u64, false);
    let e = grin::extract(&mut cur, &td.path().join("d2"), None).unwrap_err();
    assert!(matches!(e, grin::Error::Payload(_)), "{e}");

    // A file placed beneath a symlink entry.
    let mut rec = dir_record("lib", 0o755);
    rec.extend_from_slice(&{
        let mut v = vec![b'L'];
        v.extend_from_slice(&(4u16).to_le_bytes());
        v.extend_from_slice(b"link");
        v.extend_from_slice(&0o777u32.to_le_bytes());
        v.extend_from_slice(&(3u16).to_le_bytes());
        v.extend_from_slice(b"../");
        v
    });
    rec.extend_from_slice(&dir_record("link/sub", 0o755));
    let mut cur = raw_nade(&rec, 3, rec.len() as u64, false);
    let e = grin::extract(&mut cur, &td.path().join("d3"), None).unwrap_err();
    assert!(matches!(e, grin::Error::BadPath(_)), "{e}");
}

#[test]
fn manifest_must_be_canonical() {
    // Non-canonical JSON is refused outright.
    assert!(manifest::parse_canonical(b"{ \"atom\": \"x\" }").is_err());
    // The writer always emits canonical bytes, zstd or not, signed or not.
    let td = TempDir::new("canon");
    let src = td.path().join("src");
    sample_tree(&src);
    let (mut cur, _) = pack_signed(&src, 7);
    let opened = grin::open(&mut cur).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&opened.manifest_bytes).unwrap();
    assert_eq!(manifest::canonical_json(&v).unwrap(), opened.manifest_bytes);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(!text.contains('\n'));
    // No spaces outside string values: re-serialising the parsed value gives the same bytes.
    let compact = serde_json::to_string(&v).unwrap();
    assert_eq!(compact.as_bytes(), &opened.manifest_bytes[..]);
    // Top-level keys are sorted bytewise.
    let keys: Vec<&str> = opened
        .manifest
        .canonical_bytes()
        .map(|b| {
            let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
            v.as_object()
                .unwrap()
                .keys()
                .map(|k| Box::leak(k.clone().into_boxed_str()) as &str)
                .collect()
        })
        .unwrap();
    let mut sorted = keys.clone();
    sorted.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert_eq!(keys, sorted);
}

#[test]
fn zstd_payload_trailer_is_rejected_when_flag_says_otherwise() {
    // Build a zstd payload but claim uncompressed in the preface -> header mismatch.
    let rec = dir_record("usr", 0o755);
    let mut cur = raw_nade(&rec, 1, rec.len() as u64, true);
    let bytes = read_all(&mut cur);
    let mut b = bytes.clone();
    // Clear bit0 of flags and fix nothing else: the manifest still says zstd.
    b[10] &= !1;
    let mut c = Cursor::new(b);
    assert!(grin::open(&mut c).is_err());
    // Unknown flag bits are refused.
    let mut b = bytes.clone();
    b[11] |= 0x40;
    let mut c = Cursor::new(b);
    assert!(matches!(grin::open(&mut c).unwrap_err(), grin::Error::BadPreface(_)));
}

#[test]
fn kind_and_role_round_trip_inside_the_signed_bytes() {
    let td = TempDir::new("kindrole");
    let src = td.path().join("src");
    sample_tree(&src);
    let (mut cur, sum) = pack_signed(&src, 7);
    assert_eq!(sum.manifest.kind, Kind::Bin);
    assert_eq!(sum.manifest.role, Some(Role::Runtime));
    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.kind, Kind::Bin);
    assert_eq!(opened.manifest.role, Some(Role::Runtime));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""kind":"bin""#));
    assert!(text.contains(r#""role":"runtime""#));
    // canonical: keys are sorted bytewise
    assert!(text.find(r#""kind""#).unwrap() < text.find(r#""loadout""#).unwrap());
    assert!(text.find(r#""payload""#).unwrap() < text.find(r#""role""#).unwrap());
    assert!(text.find(r#""role""#).unwrap() < text.find(r#""signer""#).unwrap());

    // An edit to the stored role breaks the manifest hash before parsing gets a say.
    let bytes = read_all(&mut cur);
    let at = bytes.windows(7).position(|w| w == b"runtime").unwrap();
    let mut b = bytes.clone();
    b[at] = b'x';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(7).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));
}

#[test]
fn kind_and_role_rules_are_enforced_by_pack() {
    let td = TempDir::new("kindrole-rules");
    let src = td.path().join("src");
    sample_tree(&src);

    let try_pack = |m: Manifest| -> grin::Result<grin::PackSummary> {
        let mut cur = Cursor::new(Vec::new());
        grin::pack(
            &mut cur,
            &grin::write::PackRequest {
                root: &src,
                manifest: m,
                compression: grin::Compression::None,
                key: None,
            },
        )
    };

    // bin without role is refused
    let mut no_role = manifest();
    no_role.role = None;
    let e = try_pack(no_role).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");

    // src (a pak) must not carry a role
    let mut src_with_role = manifest();
    src_with_role.kind = Kind::Src;
    let e = try_pack(src_with_role).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");

    // src without role packs, and the role key is absent from the canonical bytes
    let mut pak = manifest();
    pak.kind = Kind::Src;
    pak.role = None;
    let mut cur = Cursor::new(Vec::new());
    let sum = grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: pak,
            compression: grin::Compression::None,
            key: None,
        },
    )
    .unwrap();
    assert_eq!(sum.manifest.kind, Kind::Src);
    assert_eq!(sum.manifest.role, None);
    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.kind, Kind::Src);
    assert_eq!(opened.manifest.role, None);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""kind":"src""#));
    assert!(!text.contains(r#""role""#));

    // dev without the exact runtime dep is refused; with it, it round-trips
    let mut dev = manifest();
    dev.role = Some(Role::Dev);
    let e = try_pack(dev.clone()).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");
    dev.deps.push("=sci-ml/ggml-1.2.3".into());
    let mut cur = Cursor::new(Vec::new());
    let sum = grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: dev,
            compression: grin::Compression::None,
            key: None,
        },
    )
    .unwrap();
    assert_eq!(sum.manifest.role, Some(Role::Dev));
    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.role, Some(Role::Dev));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""role":"dev""#));
    assert!(text.contains(r#""=sci-ml/ggml-1.2.3""#));

    // tool is taken as given for a bin nade
    let mut tool = manifest();
    tool.role = Some(Role::Tool);
    let sum = try_pack(tool).unwrap();
    assert_eq!(sum.manifest.role, Some(Role::Tool));
}

#[test]
fn basis_digest_round_trips_and_cannot_be_edited() {
    let td = TempDir::new("basis");
    let src = td.path().join("src");
    sample_tree(&src);
    // A recorded combo's basis document hash (any 64 lowercase hex digest).
    let basis_digest = format!("{}{}", "0b".repeat(16), "a5".repeat(16));
    let mut m = manifest();
    assert!(m.basis.is_none());
    m.basis = Some(basis_digest.clone());
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::default(),
        key: Some(&key(9)),
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    assert_eq!(sum.manifest.basis.as_deref(), Some(basis_digest.as_str()));

    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.basis.as_deref(), Some(basis_digest.as_str()));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(&format!(r#""basis":"{basis_digest}""#)));
    // canonical: sorted bytewise — atom < basis < breaks < built
    assert!(text.find(r#""atom""#).unwrap() < text.find(r#""basis""#).unwrap());
    assert!(text.find(r#""basis""#).unwrap() < text.find(r#""breaks""#).unwrap());
    assert!(text.find(r#""breaks""#).unwrap() < text.find(r#""built""#).unwrap());

    // An absent basis key still parses (older manifests) and the struct says None.
    let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
    v.as_object_mut().unwrap().remove("basis");
    let parsed: Manifest = serde_json::from_value(v).unwrap();
    assert!(parsed.basis.is_none());

    // Editing the stored digest breaks the manifest hash before anything parses it.
    let bytes = read_all(&mut cur);
    let at = bytes.windows(4).position(|w| w == b"0b0b").unwrap();
    let mut b = bytes.clone();
    b[at] = b'f';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(9).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // A malformed digest (uppercase, wrong length, non-hex) is refused by pack.
    for bad in ["A1".repeat(32), "a1".repeat(31), "nothex".into()] {
        let mut m = manifest();
        m.basis = Some(bad);
        let req = grin::write::PackRequest {
            root: &src,
            manifest: m,
            compression: grin::Compression::None,
            key: None,
        };
        let mut cur = Cursor::new(Vec::new());
        let e = grin::pack(&mut cur, &req).unwrap_err();
        assert!(matches!(e, grin::Error::Manifest(_)), "{e}");
    }
}

#[test]
fn kernel_identity_round_trips_inside_the_signed_bytes() {
    let td = TempDir::new("kernel");
    let src = td.path().join("src");
    sample_tree(&src);
    let abi = "1a2b3c4d".repeat(8);
    let abi8 = "1a2b3c4d";
    let kver = format!("6.16.1-fragtoo.{abi8}");
    let cfg = "9f".repeat(32);

    // The kernel nade itself: sys-kernel/<flavour>-linux, slot major.minor, subslot abi8,
    // with config, and providing virtual/kernel.
    let mut m = manifest();
    m.atom = "=sys-kernel/fragtoo-linux-6.16.1".into();
    m.cp = "sys-kernel/fragtoo-linux".into();
    m.version = "6.16.1".into();
    m.slot = "6.16".into();
    m.subslot = abi8.into();
    m.provides = vec!["virtual/kernel".into()];
    m.kernel = Some(grin::manifest::Kernel {
        release: kver.clone(),
        abi: abi.clone(),
        config: Some(cfg.clone()),
    });
    let mut cur = Cursor::new(Vec::new());
    let sum = grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: m,
            compression: grin::Compression::default(),
            key: Some(&key(7)),
        },
    )
    .unwrap();
    assert_eq!(sum.manifest.kernel.as_ref().unwrap().release, kver);
    assert_eq!(sum.manifest.kernel.as_ref().unwrap().config.as_deref(), Some(cfg.as_str()));

    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    let k = opened.manifest.kernel.as_ref().unwrap();
    assert_eq!(k.release, kver);
    assert_eq!(k.abi, abi);
    assert_eq!(k.config.as_deref(), Some(cfg.as_str()));
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(&format!(
        r#""kernel":{{"abi":"{abi}","config":"{cfg}","release":"{kver}"}}"#
    )));
    // canonical: fingerprint < kernel < kind < loadout; subslot carries abi8
    let kpos = text.find(r#""kernel""#).unwrap();
    assert!(text.find(r#""fingerprint""#).unwrap() < kpos);
    assert!(kpos < text.find(r#""kind""#).unwrap());
    assert!(text.find(r#""kind""#).unwrap() < text.find(r#""loadout""#).unwrap());
    assert!(text.contains(&format!(r#""subslot":"{abi8}""#)));

    // verify under the pinned key still passes, and editing a stored kernel abi digit is
    // caught by the manifest hash before parsing.
    let bytes = read_all(&mut cur);
    let mut good = Cursor::new(bytes.clone());
    grin::verify(&mut good, Some(&key(7).verifying_key())).unwrap();
    let at = bytes.windows(8).position(|w| w == b"1a2b3c4d").unwrap();
    let mut b = bytes.clone();
    b[at + 20] = b'0'; // second "1a2b3c4d" occurrence -> inside the abi, not the release
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(7).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // Headers nade: same kernel, no config.
    let mut h = manifest();
    h.atom = "=sys-kernel/fragtoo-linux-headers-6.16.1".into();
    h.cp = "sys-kernel/fragtoo-linux-headers".into();
    h.version = "6.16.1".into();
    h.slot = "6.16".into();
    h.subslot = abi8.into();
    h.kernel = Some(grin::manifest::Kernel {
        release: kver.clone(),
        abi: abi.clone(),
        config: None,
    });
    let mut cur = Cursor::new(Vec::new());
    grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: h,
            compression: grin::Compression::None,
            key: None,
        },
    )
    .unwrap();
    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.kernel.as_ref().unwrap().config, None);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(&format!(r#""kernel":{{"abi":"{abi}","release":"{kver}"}}"#)));

    // Out-of-tree module nade: same kernel abi, no config.
    let mut mo = manifest();
    mo.atom = "=sys-fs/zfs-2.3.1".into();
    mo.cp = "sys-fs/zfs".into();
    mo.version = "2.3.1".into();
    mo.kernel = Some(grin::manifest::Kernel {
        release: kver.clone(),
        abi: abi.clone(),
        config: None,
    });
    let mut cur = Cursor::new(Vec::new());
    grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: mo,
            compression: grin::Compression::None,
            key: None,
        },
    )
    .unwrap();
    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    let km = opened.manifest.kernel.as_ref().unwrap();
    assert_eq!(km.abi, abi);
    assert_eq!(km.release, kver);

    // pack refuses the kernel nade without its config, and a module nade with one.
    let mut no_cfg = manifest();
    no_cfg.cp = "sys-kernel/fragtoo-linux".into();
    no_cfg.atom = "=sys-kernel/fragtoo-linux-6.16.1".into();
    no_cfg.provides = vec!["virtual/kernel".into()];
    no_cfg.kernel = Some(grin::manifest::Kernel { release: kver.clone(), abi: abi.clone(), config: None });
    let mut cur = Cursor::new(Vec::new());
    let e = grin::pack(&mut cur, &grin::write::PackRequest { root: &src, manifest: no_cfg, compression: grin::Compression::None, key: None }).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");

    let mut mod_cfg = manifest();
    mod_cfg.cp = "sys-fs/zfs".into();
    mod_cfg.kernel = Some(grin::manifest::Kernel { release: kver, abi, config: Some(cfg) });
    let mut cur = Cursor::new(Vec::new());
    let e = grin::pack(&mut cur, &grin::write::PackRequest { root: &src, manifest: mod_cfg, compression: grin::Compression::None, key: None }).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");
}

#[test]
fn module_firmware_list_round_trips_and_cannot_be_edited() {
    let td = TempDir::new("fw");
    let src = td.path().join("src");
    sample_tree(&src);
    let abi = "1a2b3c4d".repeat(8);
    let abi8 = "1a2b3c4d";
    let kver = format!("6.16.1-fragtoo.{abi8}");

    // Out-of-tree module nade: kernel object + the firmware families it expects.
    let mut m = manifest();
    m.atom = "=sys-fs/zfs-2.3.1".into();
    m.cp = "sys-fs/zfs".into();
    m.version = "2.3.1".into();
    m.kernel = Some(grin::manifest::Kernel {
        release: kver.clone(),
        abi: abi.clone(),
        config: None,
    });
    m.firmware = Some(vec!["iwlwifi".into(), "rtw89".into()]);
    let mut cur = Cursor::new(Vec::new());
    let sum = grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: m,
            compression: grin::Compression::default(),
            key: Some(&key(11)),
        },
    )
    .unwrap();
    assert_eq!(
        sum.manifest.firmware.as_deref(),
        Some(["iwlwifi".to_string(), "rtw89".to_string()].as_slice())
    );
    assert!(sum.manifest.is_module_nade());

    rewind(&mut cur);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(
        opened.manifest.firmware.as_deref(),
        Some(["iwlwifi".to_string(), "rtw89".to_string()].as_slice())
    );
    assert_eq!(opened.manifest.kernel.as_ref().unwrap().release, kver);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""firmware":["iwlwifi","rtw89"]"#));
    // canonical: fingerprint < firmware < kernel < kind < loadout
    let fp = text.find(r#""fingerprint""#).unwrap();
    let fw = text.find(r#""firmware""#).unwrap();
    let k = text.find(r#""kernel""#).unwrap();
    assert!(fp < fw && fw < k && k < text.find(r#""kind""#).unwrap());

    // verify under the pinned key passes; editing a stored family name fails the
    // manifest hash before parsing.
    let bytes = read_all(&mut cur);
    let mut good = Cursor::new(bytes.clone());
    grin::verify(&mut good, Some(&key(11).verifying_key())).unwrap();
    let at = bytes.windows(7).position(|w| w == b"iwlwifi").unwrap();
    let mut b = bytes.clone();
    b[at + 3] = b'X';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(11).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // pack refuses firmware on the kernel nade and on a plain bin nade, and an
    // invalid family name on a module nade.
    let mut kn = manifest();
    kn.cp = "sys-kernel/fragtoo-linux".into();
    kn.provides = vec!["virtual/kernel".into()];
    kn.kernel = Some(grin::manifest::Kernel {
        release: kver.clone(),
        abi: abi.clone(),
        config: Some("9f".repeat(32)),
    });
    kn.firmware = Some(vec!["iwlwifi".into()]);
    let mut cur = Cursor::new(Vec::new());
    let e = grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: kn,
            compression: grin::Compression::None,
            key: None,
        },
    )
    .unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");

    let mut bad = manifest();
    bad.cp = "sys-fs/zfs".into();
    bad.kernel = Some(grin::manifest::Kernel { release: kver, abi, config: None });
    bad.firmware = Some(vec!["IWLWIFI".into()]);
    let mut cur = Cursor::new(Vec::new());
    let e = grin::pack(
        &mut cur,
        &grin::write::PackRequest {
            root: &src,
            manifest: bad,
            compression: grin::Compression::None,
            key: None,
        },
    )
    .unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");
}

#[test]
fn conffiles_round_trip_and_must_be_regular_files_in_the_payload() {
    let td = TempDir::new("conffiles");
    let src = td.path().join("src");
    sample_tree(&src);
    fs::create_dir_all(src.join("etc/sub")).unwrap();
    symlink("hello.conf", src.join("etc/hello.link")).unwrap();

    let mut m = manifest();
    m.conffiles = vec!["etc/hello.conf".into()];
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m.clone(),
        compression: grin::Compression::None,
        key: Some(&key(5)),
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    assert_eq!(sum.manifest.conffiles, vec!["etc/hello.conf".to_string()]);
    cur.set_position(0);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.conffiles, m.conffiles);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""conffiles":["etc/hello.conf"]"#));

    // Any edit to the stored path breaks the manifest hash (it is signed data).
    let bytes = read_all(&mut cur);
    let at = bytes.windows(14).position(|w| w == b"etc/hello.conf").unwrap();
    let mut b = bytes.clone();
    b[at + 5] = b'f';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(5).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // A declared conffile that is not a regular file in the payload is refused.
    for bad in ["etc/missing.conf", "etc/sub", "etc/hello.link"] {
        let mut m = manifest();
        m.conffiles = vec![bad.into()];
        let mut cur = Cursor::new(Vec::new());
        let req = grin::write::PackRequest {
            root: &src,
            manifest: m,
            compression: grin::Compression::None,
            key: None,
        };
        let e = grin::pack(&mut cur, &req).unwrap_err();
        assert!(matches!(e, grin::Error::Manifest(_)), "{bad}: {e}");
    }
}

#[test]
fn alternatives_round_trip_and_payload_rules() {
    let td = TempDir::new("alternatives");
    let src = td.path().join("src");
    sample_tree(&src);
    write_file(&src, "usr/bin/vim", b"#!/bin/sh\n", 0o755);
    write_file(&src, "usr/share/man/man1/vim.1", b".TH VIM 1\n", 0o644);

    let alt = grin::manifest::Alternative {
        name: "editor".into(),
        link: "usr/bin/editor".into(),
        path: "usr/bin/vim".into(),
        priority: 30,
        slaves: vec![grin::manifest::SlaveAlternative {
            name: "editor.1".into(),
            link: "usr/share/man/man1/editor.1".into(),
            path: "usr/share/man/man1/vim.1".into(),
        }],
    };
    let mut m = manifest();
    m.alternatives = vec![alt.clone()];
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m.clone(),
        compression: grin::Compression::None,
        key: Some(&key(5)),
    };
    let sum = grin::pack(&mut cur, &req).unwrap();
    assert_eq!(sum.manifest.alternatives, vec![alt.clone()]);
    cur.set_position(0);
    let opened = grin::open(&mut cur).unwrap();
    assert_eq!(opened.manifest.alternatives, vec![alt.clone()]);
    let text = std::str::from_utf8(&opened.manifest_bytes).unwrap();
    assert!(text.contains(r#""link":"usr/bin/editor""#));
    assert!(text.contains(r#""priority":30"#));

    // An edit to the stored slave name breaks the manifest hash: signed data.
    let bytes = read_all(&mut cur);
    let at = bytes.windows(8).position(|w| w == b"editor.1").unwrap();
    let mut b = bytes.clone();
    b[at] = b'E';
    let mut c = Cursor::new(b);
    assert!(matches!(
        grin::verify(&mut c, Some(&key(5).verifying_key())).unwrap_err(),
        grin::Error::HashMismatch("manifest")
    ));

    // A candidate path not in the payload is refused.
    let mut bad = alt.clone();
    bad.path = "usr/bin/emacs".into();
    let mut m = manifest();
    m.alternatives = vec![bad];
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::None,
        key: None,
    };
    let e = grin::pack(&mut cur, &req).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");

    // A slave candidate path not in the payload is refused too.
    let mut bad = alt.clone();
    bad.slaves[0].path = "usr/share/man/man1/emacs.1".into();
    let mut m = manifest();
    m.alternatives = vec![bad];
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::None,
        key: None,
    };
    let e = grin::pack(&mut cur, &req).unwrap_err();
    assert!(matches!(e, grin::Error::Manifest(_)), "{e}");

    // A generic link must not be shipped in the payload: arena creates it.
    write_file(&src, "usr/bin/editor", b"#!/bin/sh\n", 0o755);
    let mut m = manifest();
    m.alternatives = vec![alt.clone()];
    let mut cur = Cursor::new(Vec::new());
    let req = grin::write::PackRequest {
        root: &src,
        manifest: m,
        compression: grin::Compression::None,
        key: None,
    };
    let e = grin::pack(&mut cur, &req).unwrap_err();
    assert!(
        matches!(&e, grin::Error::Manifest(s) if s.contains("usr/bin/editor")),
        "{e}"
    );
}
