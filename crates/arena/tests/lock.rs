// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests for the arena state lock: one holder at a time, and
//! merge/remove wait for it.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use arena::lock;
use arena::merge;
use grin::manifest::{Built, Fingerprint, Kind, Manifest, Origin, PayloadInfo, Role, UseSet};

static COUNTER: AtomicU32 = AtomicU32::new(0);
const BOOTED: &str = "6.16.1-fragtoo.1a2b3c4d";
const BUILT_AT: &str = "2026-12-21T00:00:00Z";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "arena-lock-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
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

fn manifest(cp: &str, version: &str) -> Manifest {
    Manifest {
        atom: format!("={cp}-{version}"),
        cp: cp.into(),
        version: version.into(),
        revision: 0,
        slot: "0".into(),
        subslot: "0".into(),
        map: "fragtoo".into(),
        channel: "kevin/0.0.1".into(),
        kind: Kind::Bin,
        role: Some(Role::Runtime),
        origin: Origin::Local,
        loadout: None,
        patches: None,
        basis: None,
        kernel: None,
        firmware: None,
        fingerprint: Fingerprint {
            arch: "amd64".into(),
            march: "znver5".into(),
            cflags: "-O2 -pipe".into(),
            abi: "glibc".into(),
            use_flags: vec![],
            keywords: vec!["amd64".into()],
        },
        use_flags: UseSet::default(),
        deps: vec![],
        provides: vec![],
        conflicts: vec![],
        conffiles: vec![],
        alternatives: vec![],
        breaks: vec![],
        built: Built {
            at: BUILT_AT.into(),
            by: "arena tests".into(),
            recipe: "blake3:00".into(),
        },
        payload: PayloadInfo {
            codec: "none".into(),
            level: 0,
            entries: 0,
            bytes: 0,
        },
        signer: None,
    }
}

/// A small binary nade holding one executable `usr/bin/<name>`.
fn make_nade(dir: &Path, name: &str, cp: &str, ver: &str) -> PathBuf {
    let stage = dir.join(format!("stage-{name}"));
    if stage.exists() {
        fs::remove_dir_all(&stage).unwrap();
    }
    fs::create_dir_all(stage.join("usr/bin")).unwrap();
    let p = stage.join("usr/bin").join(name);
    fs::write(&p, format!("{name}\n")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join(format!("{name}.nade"));
    let req = grin::write::PackRequest {
        root: &stage,
        manifest: manifest(cp, ver),
        compression: grin::Compression::None,
        key: None,
    };
    let _f = File::open(&p).unwrap();
    grin::write_file(&path, &req).unwrap();
    path
}

#[test]
fn try_lock_is_exclusive_until_dropped() {
    let td = TempDir::new("try");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();

    let first = lock::try_lock(&root).unwrap().expect("free to begin with");
    assert!(
        root.join("var/lib/arena/lock").is_file(),
        "the lock is a file under var/lib/arena"
    );
    assert!(
        lock::try_lock(&root).unwrap().is_none(),
        "a second holder must be refused while the first holds it"
    );
    drop(first);
    let again = lock::try_lock(&root).unwrap();
    assert!(again.is_some(), "free again once released");
}

#[test]
fn lock_waits_for_the_holder() {
    let td = TempDir::new("wait");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();

    let guard = lock::lock(&root).unwrap();
    let (tx, rx) = mpsc::channel();
    let root2 = root.clone();
    let h = thread::spawn(move || {
        let g = lock::lock(&root2).unwrap();
        tx.send(()).unwrap();
        drop(g);
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(250)).is_err(),
        "the waiter got the lock while it was held"
    );
    drop(guard);
    rx.recv_timeout(Duration::from_secs(10))
        .expect("the waiter got the lock after it was released");
    h.join().unwrap();
}

#[test]
fn merge_waits_for_the_lock() {
    let td = TempDir::new("merge");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let nade = make_nade(&nades, "lockie", "app-misc/lockie", "1.0");

    let guard = lock::lock(&root).unwrap();
    let (tx, rx) = mpsc::channel();
    let root2 = root.clone();
    let nade2 = nade.clone();
    let h = thread::spawn(move || {
        let out = match merge::merge(&root2, &nade2, None, Some(BOOTED)) {
            Ok(r) => r.cp,
            Err(e) => format!("ERR: {e}"),
        };
        tx.send(out).unwrap();
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(250)).is_err(),
        "merge ran while the lock was held by someone else"
    );
    assert!(
        !root.join("usr/bin/lockie").exists(),
        "nothing may be placed before the lock is taken"
    );
    drop(guard);
    let out = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("merge finished after the lock was released");
    assert_eq!(out, "app-misc/lockie");
    assert!(root.join("usr/bin/lockie").is_file());
    h.join().unwrap();
}

#[test]
fn remove_waits_for_the_lock_and_succeeds_after() {
    let td = TempDir::new("remove");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let nade = make_nade(&nades, "lockie", "app-misc/lockie", "1.0");
    merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();

    let guard = lock::lock(&root).unwrap();
    let (tx, rx) = mpsc::channel();
    let root2 = root.clone();
    let h = thread::spawn(move || {
        let out = match merge::remove(&root2, "app-misc/lockie", Some(BOOTED)) {
            Ok(r) => r.cp,
            Err(e) => format!("ERR: {e}"),
        };
        tx.send(out).unwrap();
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(250)).is_err(),
        "remove ran while the lock was held by someone else"
    );
    assert!(root.join("usr/bin/lockie").exists(), "the file is still there");
    drop(guard);
    let out = rx.recv_timeout(Duration::from_secs(10)).expect("remove finished");
    assert_eq!(out, "app-misc/lockie");
    assert!(!root.join("usr/bin/lockie").exists());
    h.join().unwrap();
}
