// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests for the installed-state database and the merge/remove paths.

use arena::kernel_link::{LinkState, Wanted};
use arena::merge;
use arena::installed::Displaced;
use arena::{installed, Error};
use ed25519_dalek::SigningKey;
use grin::manifest::{Built, Fingerprint, Kind, Manifest, Origin, PayloadInfo, Role, UseSet};
use grin::Kernel;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

const BUILT_AT: &str = "2026-12-21T00:00:00Z";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("arena-merge-{}-{}-{}", std::process::id(), tag, n));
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

/// A binary-nade manifest for `cp` at `version`, origin local (no loadout).
fn manifest(cp: &str, version: &str, role: Role) -> Manifest {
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
        role: Some(role),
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

/// One entry of the staged tree a test nade is packed from.
enum Item<'a> {
    File(&'a str, &'a [u8], u32),
    Link(&'a str, &'a str),
    Dir(&'a str),
}

/// Pack `items` into a nade under `dir`, returning its path and `nade_id`.
fn make_nade(
    dir: &Path,
    name: &str,
    manifest: Manifest,
    items: &[Item],
    signing: Option<&SigningKey>,
) -> (PathBuf, String) {
    let stage = dir.join(format!("stage-{name}"));
    if stage.exists() {
        fs::remove_dir_all(&stage).unwrap();
    }
    fs::create_dir_all(&stage).unwrap();
    for it in items {
        match it {
            Item::File(rel, data, mode) => {
                let p = stage.join(rel);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, data).unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(*mode)).unwrap();
            }
            Item::Link(rel, target) => {
                let p = stage.join(rel);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                symlink(target, &p).unwrap();
            }
            Item::Dir(rel) => {
                let p = stage.join(rel);
                fs::create_dir_all(&p).unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }
    let path = dir.join(format!("{name}.nade"));
    let req = grin::write::PackRequest {
        root: &stage,
        manifest,
        compression: grin::Compression::None,
        key: signing,
    };
    let sum = grin::write_file(&path, &req).unwrap();
    (path, sum.nade_id_hex())
}

fn owned(root: &Path, cp: &str) -> Vec<String> {
    installed::get(root, cp)
        .unwrap()
        .unwrap_or_else(|| panic!("{cp} is not recorded as installed"))
        .owned
}

#[test]
fn merge_places_the_files_and_writes_the_state_record() {
    let td = TempDir::new("place");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade, id) = make_nade(
        &nades,
        "foo",
        manifest("app-misc/foo", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/foo", b"#!/bin/sh\necho foo\n", 0o755),
            Item::File("etc/foo.conf", b"a=1\n", 0o644),
            Item::Link("usr/lib/libfoo.so", "libfoo.so.1"),
        ],
        None,
    );

    let r = merge::merge(&root, &nade, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap();
    assert_eq!(r.cp, "app-misc/foo");
    assert_eq!(r.atom, "=app-misc/foo-1.0");
    assert_eq!(r.nade_id, id);
    assert_eq!(r.replaced, None);
    assert_eq!(r.removed, 0);

    let expect_owned = vec![
        "etc",
        "etc/foo.conf",
        "usr",
        "usr/bin",
        "usr/bin/foo",
        "usr/lib",
        "usr/lib/libfoo.so",
    ];
    assert_eq!(r.paths, expect_owned.len());
    assert_eq!(owned(&root, "app-misc/foo"), expect_owned);

    assert_eq!(fs::read(root.join("usr/bin/foo")).unwrap(), b"#!/bin/sh\necho foo\n");
    let mode = fs::metadata(root.join("usr/bin/foo")).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755);
    assert_eq!(fs::read(root.join("etc/foo.conf")).unwrap(), b"a=1\n");
    assert_eq!(
        fs::read_link(root.join("usr/lib/libfoo.so")).unwrap().to_str(),
        Some("libfoo.so.1")
    );

    let rec = installed::get(&root, "app-misc/foo").unwrap().unwrap();
    assert_eq!(rec.atom, "=app-misc/foo-1.0");
    assert_eq!(rec.cp, "app-misc/foo");
    assert_eq!(rec.version, "1.0");
    assert_eq!(rec.revision, 0);
    assert_eq!(rec.slot, "0");
    assert_eq!(rec.subslot, "0");
    assert_eq!(rec.role, Role::Runtime);
    assert_eq!(rec.origin, Origin::Local);
    assert_eq!(rec.nade_id, id);
    assert_eq!(rec.loadout, None);
    assert_eq!(rec.kernel, None);
    assert!(rec.installed_at.ends_with('Z') && rec.installed_at.len() >= 20, "{}", rec.installed_at);
    assert_eq!(rec.owned, expect_owned);
    assert_eq!(installed::list(&root).unwrap(), vec![rec]);

    // The record is a file the test can point at: var/lib/arena/installed/<cat>/<pkg>.json
    assert!(root.join("var/lib/arena/installed/app-misc/foo.json").is_file());
    // The triggers ran (nothing to index here; the kernel link refresh is in the report).
    let link = r.triggers.kernel_link.expect("kernel link refresh ran");
    assert_eq!(link.after, LinkState::Absent);
    assert_eq!(link.wanted, Wanted::NoBootedHeaders("6.16.1-fragtoo.1a2b3c4d".into()));
    assert!(r.triggers.module_index.is_empty());
    assert!(r.triggers.warnings.is_empty(), "{:?}", r.triggers.warnings);
}

#[test]
fn merge_refuses_paths_owned_by_another_package_or_not_owned_at_all() {
    let td = TempDir::new("conflict");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (a, _) = make_nade(
        &nades,
        "a",
        manifest("app-misc/a", "1.0", Role::Runtime),
        &[Item::File("usr/bin/tool", b"from a\n", 0o755)],
        None,
    );
    merge::merge(&root, &a, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap();

    // B writes the same path: refused, nothing of B lands, A is untouched.
    let (b, _) = make_nade(
        &nades,
        "b",
        manifest("app-misc/b", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/tool", b"from b\n", 0o755),
            Item::File("usr/bin/b-only", b"b\n", 0o755),
        ],
        None,
    );
    let err = merge::merge(&root, &b, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap_err();
    assert!(matches!(err, Error::Conflict { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("/usr/bin/tool"), "{msg}");
    assert!(msg.contains("owned by app-misc/a"), "{msg}");
    assert_eq!(fs::read(root.join("usr/bin/tool")).unwrap(), b"from a\n");
    assert!(!root.join("usr/bin/b-only").exists(), "a conflicted merge changes nothing");
    assert!(installed::get(&root, "app-misc/b").unwrap().is_none());

    // An existing file nobody owns is not overwritten either.
    fs::write(root.join("usr/bin/stray"), b"not a package's\n").unwrap();
    let (c, _) = make_nade(
        &nades,
        "c",
        manifest("app-misc/c", "1.0", Role::Runtime),
        &[Item::File("usr/bin/stray", b"from c\n", 0o755)],
        None,
    );
    let err = merge::merge(&root, &c, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("/usr/bin/stray"), "{msg}");
    assert!(msg.contains("not owned by any package"), "{msg}");
    assert_eq!(fs::read(root.join("usr/bin/stray")).unwrap(), b"not a package's\n");
    assert!(installed::get(&root, "app-misc/c").unwrap().is_none());

    // The staging tree is cleaned up after a refused merge.
    let tmp = root.join("var/lib/arena/tmp");
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0, "staging left behind");
    // Only A is installed.
    let cps: Vec<String> = installed::list(&root).unwrap().into_iter().map(|r| r.cp).collect();
    assert_eq!(cps, vec!["app-misc/a".to_string()]);
}

#[test]
fn upgrade_replaces_files_and_drops_what_the_new_version_no_longer_owns() {
    let td = TempDir::new("upgrade");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "foo-1",
        manifest("app-misc/foo", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/foo", b"one\n", 0o755),
            Item::File("usr/bin/old", b"old\n", 0o755),
        ],
        None,
    );
    let r1 = merge::merge(&root, &v1, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap();
    assert_eq!(r1.replaced, None);

    let (v2, _) = make_nade(
        &nades,
        "foo-2",
        manifest("app-misc/foo", "2.0", Role::Runtime),
        &[
            Item::File("usr/bin/foo", b"two\n", 0o755),
            Item::File("usr/bin/new", b"new\n", 0o755),
        ],
        None,
    );
    let r2 = merge::merge(&root, &v2, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap();
    assert_eq!(r2.atom, "=app-misc/foo-2.0");
    assert_eq!(r2.replaced.as_deref(), Some("=app-misc/foo-1.0"));
    assert_eq!(r2.removed, 1, "usr/bin/old is gone");
    assert_eq!(r2.paths, 4, "usr, usr/bin, usr/bin/foo, usr/bin/new");

    assert_eq!(fs::read(root.join("usr/bin/foo")).unwrap(), b"two\n");
    assert_eq!(fs::read(root.join("usr/bin/new")).unwrap(), b"new\n");
    assert!(!root.join("usr/bin/old").exists());
    assert_eq!(
        owned(&root, "app-misc/foo"),
        vec!["usr", "usr/bin", "usr/bin/foo", "usr/bin/new"]
    );
    let rec = installed::get(&root, "app-misc/foo").unwrap().unwrap();
    assert_eq!(rec.atom, "=app-misc/foo-2.0");
    assert_eq!(rec.version, "2.0");
    assert_eq!(installed::list(&root).unwrap().len(), 1);
}

#[test]
fn upgrade_handles_a_path_changing_between_file_and_directory() {
    let td = TempDir::new("flip");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    // v1: usr/lib/thing is a file.
    let (v1, _) = make_nade(
        &nades,
        "thing-1",
        manifest("dev-libs/thing", "1.0", Role::Runtime),
        &[Item::File("usr/lib/thing", b"v1\n", 0o644)],
        None,
    );
    merge::merge(&root, &v1, None, booted).unwrap();
    assert!(root.join("usr/lib/thing").is_file());

    // v2: usr/lib/thing is a directory with a file inside it.
    let (v2, _) = make_nade(
        &nades,
        "thing-2",
        manifest("dev-libs/thing", "2.0", Role::Runtime),
        &[Item::File("usr/lib/thing/inner", b"inner\n", 0o644)],
        None,
    );
    let r2 = merge::merge(&root, &v2, None, booted).unwrap();
    assert_eq!(r2.removed, 1, "the old file at usr/lib/thing was dropped");
    assert!(root.join("usr/lib/thing").is_dir());
    assert_eq!(fs::read(root.join("usr/lib/thing/inner")).unwrap(), b"inner\n");
    assert_eq!(
        owned(&root, "dev-libs/thing"),
        vec!["usr", "usr/lib", "usr/lib/thing", "usr/lib/thing/inner"]
    );

    // v3: usr/lib/thing is a file again.
    let (v3, _) = make_nade(
        &nades,
        "thing-3",
        manifest("dev-libs/thing", "3.0", Role::Runtime),
        &[Item::File("usr/lib/thing", b"v3\n", 0o644)],
        None,
    );
    merge::merge(&root, &v3, None, booted).unwrap();
    assert!(root.join("usr/lib/thing").is_file());
    assert_eq!(fs::read(root.join("usr/lib/thing")).unwrap(), b"v3\n");
    assert!(!root.join("usr/lib/thing/inner").exists());
}

#[test]
fn a_source_pak_is_not_installable() {
    let td = TempDir::new("pak");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let mut m = manifest("app-misc/foo", "1.0", Role::Runtime);
    m.kind = Kind::Src;
    m.role = None;
    let (pak, _) = make_nade(
        &nades,
        "foo.pak",
        m,
        &[Item::File("pak/recipe.sh", b"build it\n", 0o644)],
        None,
    );

    let err = merge::merge(&root, &pak, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap_err();
    assert!(matches!(err, Error::Install(_)), "{err:?}");
    assert!(err.to_string().contains("pak"), "{err}");
    assert!(!root.join("pak").exists());
    assert!(installed::list(&root).unwrap().is_empty());
}

#[test]
fn signature_is_checked_when_a_key_is_given() {
    let td = TempDir::new("sig");
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let good = key(7);
    let (signed, _) = make_nade(
        &nades,
        "signed",
        manifest("app-misc/signed", "1.0", Role::Runtime),
        &[Item::File("usr/bin/signed", b"s\n", 0o755)],
        Some(&good),
    );

    // Right key: merged.
    let root_ok = td.path().join("root-ok");
    fs::create_dir_all(&root_ok).unwrap();
    merge::merge(&root_ok, &signed, Some(&good.verifying_key()), Some("6.16.1-fragtoo.1a2b3c4d")).unwrap();
    assert!(root_ok.join("usr/bin/signed").is_file());

    // Wrong key: refused, nothing lands.
    let root_bad = td.path().join("root-bad");
    fs::create_dir_all(&root_bad).unwrap();
    let err = merge::merge(
        &root_bad,
        &signed,
        Some(&key(8).verifying_key()),
        Some("6.16.1-fragtoo.1a2b3c4d"),
    )
    .unwrap_err();
    assert!(matches!(err, Error::Nade(_)), "{err:?}");
    assert!(err.to_string().contains("signature"), "{err}");
    assert!(!root_bad.join("usr/bin/signed").exists());
    assert!(installed::list(&root_bad).unwrap().is_empty());

    // No key given: a signed nade is accepted without checking the trailer.
    let root_nokey = td.path().join("root-nokey");
    fs::create_dir_all(&root_nokey).unwrap();
    merge::merge(&root_nokey, &signed, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap();
}

#[test]
fn a_signed_package_cannot_be_dressed_up_as_an_unsigned_one() {
    // An unsigned file with a key required is refused.
    let td = TempDir::new("nosig");
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let (unsigned, _) = make_nade(
        &nades,
        "plain",
        manifest("app-misc/plain", "1.0", Role::Runtime),
        &[Item::File("usr/bin/plain", b"p\n", 0o755)],
        None,
    );
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let err = merge::merge(
        &root,
        &unsigned,
        Some(&key(7).verifying_key()),
        Some("6.16.1-fragtoo.1a2b3c4d"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("signature"), "{err}");
    assert!(!root.join("usr/bin/plain").exists());
}

#[test]
fn remove_deletes_files_and_keeps_directories_still_in_use() {
    let td = TempDir::new("remove");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let (a, _) = make_nade(
        &nades,
        "doc-a",
        manifest("app-misc/doc-a", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/atool", b"a\n", 0o755),
            Item::File("usr/share/doc/a/readme", b"a docs\n", 0o644),
        ],
        None,
    );
    let (b, _) = make_nade(
        &nades,
        "doc-b",
        manifest("app-misc/doc-b", "1.0", Role::Runtime),
        &[Item::File("usr/share/doc/b/readme", b"b docs\n", 0o644)],
        None,
    );
    merge::merge(&root, &a, None, booted).unwrap();
    merge::merge(&root, &b, None, booted).unwrap();

    let r = merge::remove(&root, "app-misc/doc-a", booted).unwrap();
    assert_eq!(r.cp, "app-misc/doc-a");
    assert_eq!(r.atom, "=app-misc/doc-a-1.0");
    assert_eq!(r.removed, 4, "readme, a/, atool, usr/bin");
    assert_eq!(r.kept_dirs, 3, "usr/share/doc, usr/share, usr");

    assert!(!root.join("usr/bin/atool").exists());
    assert!(!root.join("usr/share/doc/a").exists());
    assert!(!root.join("usr/bin").exists(), "an emptied directory of its own goes");
    assert!(root.join("usr/share/doc/b/readme").is_file(), "B is untouched");
    assert!(root.join("usr/share/doc").is_dir());
    assert!(installed::get(&root, "app-misc/doc-a").unwrap().is_none());
    assert!(installed::get(&root, "app-misc/doc-b").unwrap().is_some());

    // Removing it again is an error, not a silent no-op.
    let err = merge::remove(&root, "app-misc/doc-a", booted).unwrap_err();
    assert!(matches!(err, Error::Install(_)), "{err:?}");
    assert!(err.to_string().contains("not installed"), "{err}");

    // Removing the last owner clears the rest.
    merge::remove(&root, "app-misc/doc-b", booted).unwrap();
    assert!(!root.join("usr/share/doc/b").exists());
    assert!(!root.join("usr").exists());
    assert!(installed::list(&root).unwrap().is_empty());
}

#[test]
fn a_payload_may_not_write_into_arenas_own_state() {
    let td = TempDir::new("state");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade, _) = make_nade(
        &nades,
        "evil",
        manifest("app-misc/evil", "1.0", Role::Runtime),
        &[Item::File("var/lib/arena/evil", b"gotcha\n", 0o644)],
        None,
    );
    let err = merge::merge(&root, &nade, None, Some("6.16.1-fragtoo.1a2b3c4d")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("var/lib/arena"), "{msg}");
    assert!(msg.contains("state directory"), "{msg}");
    assert!(!root.join("var/lib/arena/evil").exists());
    assert!(installed::list(&root).unwrap().is_empty());
}

#[test]
fn merge_resolves_in_root_symlinks_and_records_where_files_landed() {
    let td = TempDir::new("usrmerge");
    let root = td.path().join("root");
    fs::create_dir_all(root.join("usr/lib")).unwrap();
    // A usr-merged root: /lib is a symlink into /usr/lib.
    symlink("usr/lib", root.join("lib")).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let (nade, _) = make_nade(
        &nades,
        "libx",
        manifest("dev-libs/libx", "1.0", Role::Runtime),
        &[Item::File("lib/libx/thing.txt", b"through the link\n", 0o644)],
        None,
    );
    merge::merge(&root, &nade, None, booted).unwrap();

    assert_eq!(fs::read(root.join("usr/lib/libx/thing.txt")).unwrap(), b"through the link\n");
    assert!(fs::symlink_metadata(root.join("lib")).unwrap().file_type().is_symlink());
    assert_eq!(
        owned(&root, "dev-libs/libx"),
        vec!["usr/lib", "usr/lib/libx", "usr/lib/libx/thing.txt"]
    );

    merge::remove(&root, "dev-libs/libx", booted).unwrap();
    assert!(!root.join("usr/lib/libx").exists());
    assert!(fs::symlink_metadata(root.join("lib")).unwrap().file_type().is_symlink());
}

#[test]
fn a_conflict_changes_nothing() {
    let td = TempDir::new("nochange");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let (a, _) = make_nade(
        &nades,
        "aa",
        manifest("app-misc/aa", "1.0", Role::Runtime),
        &[Item::File("usr/bin/clash", b"aa\n", 0o755)],
        None,
    );
    merge::merge(&root, &a, None, booted).unwrap();

    // B: a good new file that sorts before the clashing one.
    let (b, _) = make_nade(
        &nades,
        "bb",
        manifest("app-misc/bb", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/aaa-first", b"b\n", 0o755),
            Item::File("usr/bin/clash", b"bb\n", 0o755),
        ],
        None,
    );
    let err = merge::merge(&root, &b, None, booted).unwrap_err();
    assert!(matches!(err, Error::Conflict { .. }), "{err:?}");
    assert!(!root.join("usr/bin/aaa-first").exists());
    assert_eq!(fs::read(root.join("usr/bin/clash")).unwrap(), b"aa\n");
    let cps: Vec<String> = installed::list(&root).unwrap().into_iter().map(|r| r.cp).collect();
    assert_eq!(cps, vec!["app-misc/aa".to_string()]);
}

// ---------------------------------------------------------------------------
// Triggers: module-index and the kernel link

fn w16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
fn w32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn w64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn section_header(name_off: u32, sh_type: u32, offset: u64, size: u64) -> [u8; 64] {
    let mut h = [0u8; 64];
    w32(&mut h, 0, name_off);
    w32(&mut h, 4, sh_type);
    w64(&mut h, 24, offset);
    w64(&mut h, 32, size);
    w64(&mut h, 48, 1);
    h
}
/// Minimal ELF64 little-endian relocatable object with the given sections.
fn elf(sections: &[(&str, &[u8])]) -> Vec<u8> {
    let mut shstr: Vec<u8> = vec![0];
    let mut names: Vec<u32> = Vec::new();
    for (name, _) in sections {
        names.push(shstr.len() as u32);
        shstr.extend_from_slice(name.as_bytes());
        shstr.push(0);
    }
    let shstr_name = shstr.len() as u32;
    shstr.extend_from_slice(b".shstrtab");
    shstr.push(0);

    let mut out = vec![0u8; 64];
    let mut placed: Vec<(u64, u64)> = Vec::new();
    for (_, data) in sections {
        placed.push((out.len() as u64, data.len() as u64));
        out.extend_from_slice(data);
    }
    let shstr_off = out.len() as u64;
    let shstr_size = shstr.len() as u64;
    out.extend_from_slice(&shstr);
    while out.len() % 8 != 0 {
        out.push(0);
    }
    let shoff = out.len() as u64;
    let shnum = sections.len() + 2;
    out.extend_from_slice(&[0u8; 64]);
    out.extend_from_slice(&section_header(shstr_name, 3, shstr_off, shstr_size));
    for (i, (_, _)) in sections.iter().enumerate() {
        out.extend_from_slice(&section_header(names[i], 1, placed[i].0, placed[i].1));
    }
    out[0..4].copy_from_slice(b"\x7fELF");
    out[4] = 2;
    out[5] = 1;
    out[6] = 1;
    w16(&mut out, 16, 1);
    w16(&mut out, 18, 0x3e);
    w32(&mut out, 20, 1);
    w64(&mut out, 40, shoff);
    w16(&mut out, 52, 64);
    w16(&mut out, 58, 64);
    w16(&mut out, 60, shnum as u16);
    w16(&mut out, 62, 1);
    out
}
fn module_elf(modinfo: &[&str]) -> Vec<u8> {
    let mut mi = Vec::new();
    for e in modinfo {
        mi.extend_from_slice(e.as_bytes());
        mi.push(0);
    }
    elf(&[(".modinfo", &mi[..])])
}

const KVER: &str = "6.16.1-fragtoo.1a2b3c4d";
const ABI: &str = "1a2b3c4d00000000000000000000000000000000000000000000000000000000";

fn module_manifest(cp: &str, version: &str) -> Manifest {
    let mut m = manifest(cp, version, Role::Runtime);
    m.kernel = Some(Kernel {
        release: KVER.into(),
        abi: ABI.into(),
        config: None,
    });
    m
}

#[test]
fn module_index_is_rewritten_after_module_nades_merge_and_are_removed() {
    let td = TempDir::new("modindex");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.0badc0de");

    let mod_a = module_elf(&["alias=test:a", "depends=", "vermagic=6.16.1-fragtoo.1a2b3c4d SMP "]);
    let mod_b = module_elf(&["alias=test:b", "depends=", "vermagic=6.16.1-fragtoo.1a2b3c4d SMP "]);

    let (a, _) = make_nade(
        &nades,
        "mod-a",
        module_manifest("sys-fs/zfs-a", "1.0"),
        &[Item::File("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d/extra/mod_a.ko", &mod_a, 0o644)],
        None,
    );
    let (b, _) = make_nade(
        &nades,
        "mod-b",
        module_manifest("sys-fs/zfs-b", "1.0"),
        &[Item::File("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d/extra/mod_b.ko", &mod_b, 0o644)],
        None,
    );

    let kdir = root.join("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d");
    let dep = |root: &Path| -> String { fs::read_to_string(root.join("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d/modules.dep")).unwrap() };

    // First module nade: the index is written for the directory it created.
    let r1 = merge::merge(&root, &a, None, booted).unwrap();
    assert_eq!(r1.triggers.module_index.len(), 1);
    assert_eq!(r1.triggers.module_index[0].kver, KVER);
    assert_eq!(r1.triggers.module_index[0].dir, "usr/lib/modules/6.16.1-fragtoo.1a2b3c4d");
    assert_eq!(r1.triggers.module_index[0].modules, 1);
    assert!(dep(&root).contains("extra/mod_a.ko"));
    assert!(kdir.join("modules.alias").is_file());
    assert!(kdir.join("modules.symbols").is_file());
    assert!(kdir.join("modules.softdep").is_file());

    // Second: the index now lists both modules.
    let r2 = merge::merge(&root, &b, None, booted).unwrap();
    assert_eq!(r2.triggers.module_index[0].modules, 2);
    let text = dep(&root);
    assert!(text.contains("extra/mod_a.ko") && text.contains("extra/mod_b.ko"), "{text}");

    // Remove B: its directory is gone but the index is rewritten from what is left.
    let rr = merge::remove(&root, "sys-fs/zfs-b", booted).unwrap();
    assert_eq!(rr.triggers.module_index.len(), 1);
    assert_eq!(rr.triggers.module_index[0].modules, 1);
    let text = dep(&root);
    assert!(text.contains("extra/mod_a.ko"), "{text}");
    assert!(!text.contains("extra/mod_b.ko"), "{text}");
    assert!(!kdir.join("extra/mod_b.ko").exists());
}

#[test]
fn kernel_link_follows_a_merged_headers_nade_and_drops_it_on_removal() {
    let td = TempDir::new("headers");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some(KVER);

    let mut m = manifest("sys-kernel/fragtoo-linux-headers", "6.16.1", Role::Runtime);
    m.kernel = Some(Kernel {
        release: KVER.into(),
        abi: ABI.into(),
        config: None,
    });
    let (h, _) = make_nade(
        &nades,
        "headers",
        m,
        &[Item::File("usr/src/linux-headers-6.16.1-fragtoo.1a2b3c4d/Makefile", b"VERSION = 6\n", 0o644)],
        None,
    );

    let r = merge::merge(&root, &h, None, booted).unwrap();
    let link = r.triggers.kernel_link.expect("kernel link refreshed");
    assert_eq!(link.wanted, Wanted::Booted(KVER.into()));
    assert_eq!(link.after, LinkState::Linked(KVER.into()));
    assert!(link.changed);
    assert_eq!(
        fs::read_link(root.join("usr/src/linux")).unwrap().to_str(),
        Some("linux-headers-6.16.1-fragtoo.1a2b3c4d")
    );

    let rr = merge::remove(&root, "sys-kernel/fragtoo-linux-headers", booted).unwrap();
    let link = rr.triggers.kernel_link.expect("kernel link refreshed");
    assert_eq!(link.after, LinkState::Absent);
    assert!(link.changed);
    assert!(fs::symlink_metadata(root.join("usr/src/linux")).is_err());
    assert!(!root.join("usr/src/linux-headers-6.16.1-fragtoo.1a2b3c4d").exists());
    assert_eq!(rr.kept_dirs, 0);
}

#[test]
fn the_state_database_refuses_a_bad_package_name() {
    let td = TempDir::new("badcp");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    for bad in ["foo", "a/b/c", "cat/", "/pkg", "cat/pkg/", "..", "cat/.."] {
        let err = installed::get(&root, bad).unwrap_err();
        assert!(matches!(err, Error::State { .. }), "{bad:?}: {err:?}");
    }
}

#[test]
fn cli_build_merges_and_frag_removes() {
    use std::process::Command;

    let td = TempDir::new("cli");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let (nade, id) = make_nade(
        &nades,
        "clitool",
        manifest("app-misc/clitool", "1.0", Role::Runtime),
        &[Item::File("usr/bin/clitool", b"hi\n", 0o755)],
        None,
    );
    let bin = env!("CARGO_BIN_EXE_arena");
    let out = Command::new(bin)
        .args(["--root".as_ref(), root.as_os_str(), "build".as_ref(), nade.as_os_str()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "build failed: {stderr}");
    assert!(stdout.contains("merged app-misc/clitool =app-misc/clitool-1.0"), "{stdout}");
    assert!(stdout.contains(&id), "{stdout}");
    assert!(stdout.contains("3 paths placed"), "usr, usr/bin, usr/bin/clitool: {stdout}");
    assert!(root.join("usr/bin/clitool").is_file());

    let out = Command::new(bin)
        .args(["--root".as_ref(), root.as_os_str(), "frag".as_ref(), "app-misc/clitool".as_ref()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "frag failed: {stderr}");
    assert!(stdout.contains("removed app-misc/clitool =app-misc/clitool-1.0"), "{stdout}");
    assert!(!root.join("usr/bin/clitool").exists());

    // Second frag: a clear error, non-zero exit.
    let out = Command::new(bin)
        .args(["--root".as_ref(), root.as_os_str(), "frag".as_ref(), "app-misc/clitool".as_ref()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not installed"));
}

// ---------------------------------------------------------------------------
// --override: replace existing files instead of refusing

fn ov() -> merge::MergeOptions {
    merge::MergeOptions {
        override_existing: true,
    }
}

#[test]
fn override_replaces_unowned_files_and_obstacles_in_the_way() {
    let td = TempDir::new("ov-unowned");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    // On disk before the install, all unowned: a file where the package wants a
    // file, an empty directory where it wants a file, a file where it wants a
    // directory.
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    fs::write(root.join("usr/bin/tool"), b"local build\n").unwrap();
    fs::create_dir_all(root.join("usr/lib/thing")).unwrap();
    fs::create_dir_all(root.join("opt")).unwrap();
    fs::write(root.join("opt/tool"), b"stray file\n").unwrap();

    let (nade, _) = make_nade(
        &nades,
        "tool",
        manifest("app-misc/tool", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/tool", b"package build\n", 0o755),
            Item::File("usr/bin/new", b"new\n", 0o755),
            Item::File("usr/lib/thing", b"file now\n", 0o644),
            Item::File("opt/tool/inner", b"inside\n", 0o644),
        ],
        None,
    );

    // Without --override: refused, and the message says what to do about it.
    let err = merge::merge(&root, &nade, None, booted).unwrap_err();
    assert!(matches!(err, Error::Conflict { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("pass --override"), "{msg}");
    assert_eq!(fs::read(root.join("usr/bin/tool")).unwrap(), b"local build\n");
    assert!(!root.join("usr/bin/new").exists());
    assert!(installed::get(&root, "app-misc/tool").unwrap().is_none());

    // With --override: the same command replaces what is in the way.
    let r = merge::merge_with(&root, &nade, None, booted, &ov()).unwrap();
    assert_eq!(
        fs::read(root.join("usr/bin/tool")).unwrap(),
        b"package build\n"
    );
    assert_eq!(
        fs::metadata(root.join("usr/bin/tool")).unwrap().permissions().mode() & 0o7777,
        0o755
    );
    assert_eq!(fs::read(root.join("usr/bin/new")).unwrap(), b"new\n");
    assert_eq!(fs::read(root.join("usr/lib/thing")).unwrap(), b"file now\n");
    assert!(root.join("opt/tool").is_dir());
    assert_eq!(fs::read(root.join("opt/tool/inner")).unwrap(), b"inside\n");

    let expect = vec![
        Displaced { path: "opt/tool".into(), from: None },
        Displaced { path: "usr/bin/tool".into(), from: None },
        Displaced { path: "usr/lib/thing".into(), from: None },
    ];
    assert_eq!(r.overwritten, expect);
    assert_eq!(r.removed, 3, "the two files and the empty directory were cleared");
    let rec = installed::get(&root, "app-misc/tool").unwrap().unwrap();
    assert_eq!(rec.overridden, expect);
    assert_eq!(
        rec.owned,
        vec![
            "opt", "opt/tool", "opt/tool/inner", "usr", "usr/bin", "usr/bin/new",
            "usr/bin/tool", "usr/lib", "usr/lib/thing",
        ]
    );
}

#[test]
fn override_still_refuses_a_non_empty_directory_and_changes_nothing() {
    let td = TempDir::new("ov-nonempty");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    fs::create_dir_all(root.join("usr/share/thing")).unwrap();
    fs::write(root.join("usr/share/thing/keep.txt"), b"precious\n").unwrap();
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    fs::write(root.join("usr/bin/old"), b"local\n").unwrap();

    let (nade, _) = make_nade(
        &nades,
        "thing",
        manifest("app-misc/thing", "1.0", Role::Runtime),
        &[
            Item::File("usr/share/thing", b"wants to be a file\n", 0o644),
            Item::File("usr/bin/old", b"package\n", 0o755),
        ],
        None,
    );

    let err = merge::merge_with(&root, &nade, None, booted, &ov()).unwrap_err();
    assert!(matches!(err, Error::Conflict { .. }), "{err:?}");
    let msg = err.to_string();
    assert!(msg.contains("non-empty directory"), "{msg}");
    // Checked before anything changed: the other path was not replaced either.
    assert_eq!(fs::read(root.join("usr/bin/old")).unwrap(), b"local\n");
    assert_eq!(fs::read(root.join("usr/share/thing/keep.txt")).unwrap(), b"precious\n");
    assert!(root.join("usr/share/thing").is_dir());
    assert!(installed::get(&root, "app-misc/thing").unwrap().is_none());
}

#[test]
fn override_takes_a_path_from_another_package_and_strikes_it_from_that_record() {
    let td = TempDir::new("ov-owner");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let (a, _) = make_nade(
        &nades,
        "owner-a",
        manifest("app-misc/owner-a", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/tool", b"from a\n", 0o755),
            Item::File("usr/bin/other", b"other\n", 0o755),
        ],
        None,
    );
    merge::merge(&root, &a, None, booted).unwrap();

    let (b, _) = make_nade(
        &nades,
        "owner-b",
        manifest("app-misc/owner-b", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/tool", b"from b\n", 0o755),
            Item::File("usr/bin/bee", b"bee\n", 0o755),
        ],
        None,
    );

    // No override: refused, naming the owner and the switch.
    let err = merge::merge(&root, &b, None, booted).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("owned by app-misc/owner-a"), "{msg}");
    assert!(msg.contains("--override"), "{msg}");
    assert_eq!(fs::read(root.join("usr/bin/tool")).unwrap(), b"from a\n");
    assert!(installed::get(&root, "app-misc/owner-b").unwrap().is_none());

    // With override: B takes the path; A's record no longer lists it.
    let r = merge::merge_with(&root, &b, None, booted, &ov()).unwrap();
    assert_eq!(
        r.overwritten,
        vec![Displaced {
            path: "usr/bin/tool".into(),
            from: Some("app-misc/owner-a".into()),
        }]
    );
    assert_eq!(fs::read(root.join("usr/bin/tool")).unwrap(), b"from b\n");
    let rec_b = installed::get(&root, "app-misc/owner-b").unwrap().unwrap();
    assert_eq!(rec_b.overridden, r.overwritten);
    assert!(rec_b.owned.contains(&"usr/bin/tool".to_string()));
    let rec_a = installed::get(&root, "app-misc/owner-a").unwrap().unwrap();
    assert_eq!(rec_a.owned, vec!["usr", "usr/bin", "usr/bin/other"]);
    assert!(rec_a.overridden.is_empty());

    // Removing A no longer removes usr/bin/tool — it is B's now; usr/bin stays
    // because B still has files in it.
    let rr = merge::remove(&root, "app-misc/owner-a", booted).unwrap();
    assert_eq!(rr.kept_dirs, 2, "usr/bin and usr still hold B's files");
    assert!(!root.join("usr/bin/other").exists());
    assert_eq!(fs::read(root.join("usr/bin/tool")).unwrap(), b"from b\n");
    assert!(root.join("usr/bin").is_dir());

    // Removing B clears what is left.
    merge::remove(&root, "app-misc/owner-b", booted).unwrap();
    assert!(!root.join("usr/bin/tool").exists());
    assert!(!root.join("usr/bin/bee").exists());
    assert!(!root.join("usr").exists());
}

#[test]
fn override_never_opens_arenas_own_state_directory() {
    let td = TempDir::new("ov-state");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    let (nade, _) = make_nade(
        &nades,
        "evil",
        manifest("app-misc/evil", "1.0", Role::Runtime),
        &[Item::File("var/lib/arena/evil", b"gotcha\n", 0o644)],
        None,
    );
    let err = merge::merge_with(&root, &nade, None, Some("6.16.1-fragtoo.1a2b3c4d"), &ov()).unwrap_err();
    assert!(matches!(err, Error::Conflict { .. }), "{err:?}");
    assert!(!root.join("var/lib/arena/evil").exists());
}

#[test]
fn cli_build_override_replaces_an_unowned_file_and_says_what_it_took() {
    use std::process::Command;

    let td = TempDir::new("cli-ov");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    fs::create_dir_all(&nades).unwrap();
    fs::write(root.join("usr/bin/clitool"), b"hand-made\n").unwrap();

    let (nade, _) = make_nade(
        &nades,
        "clitool",
        manifest("app-misc/clitool", "1.0", Role::Runtime),
        &[
            Item::File("usr/bin/clitool", b"package\n", 0o755),
            Item::File("usr/bin/other", b"other\n", 0o755),
        ],
        None,
    );
    let bin = env!("CARGO_BIN_EXE_arena");

    // First run: refused.
    let out = Command::new(bin)
        .args(["--root".as_ref(), root.as_os_str(), "build".as_ref(), nade.as_os_str()])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not owned by any package"), "{err}");
    assert!(err.contains("--override"), "{err}");
    assert_eq!(fs::read(root.join("usr/bin/clitool")).unwrap(), b"hand-made\n");

    // Same command with --override.
    let out = Command::new(bin)
        .args([
            "--root".as_ref(),
            root.as_os_str(),
            "build".as_ref(),
            "--override".as_ref(),
            nade.as_os_str(),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "build --override failed: {stderr}");
    assert!(stdout.contains("merged app-misc/clitool =app-misc/clitool-1.0"), "{stdout}");
    assert!(stdout.contains("overwritten (--override): 1 path(s)"), "{stdout}");
    assert!(stdout.contains("/usr/bin/clitool  (was unowned on disk)"), "{stdout}");
    assert_eq!(fs::read(root.join("usr/bin/clitool")).unwrap(), b"package\n");
    assert_eq!(fs::read(root.join("usr/bin/other")).unwrap(), b"other\n");
}

const BOOTED: &str = "6.16.1-fragtoo.1a2b3c4d";

fn sha(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

/// A runtime manifest that declares its conffiles (sorted, as the manifest rules require).
fn with_conffiles(cp: &str, ver: &str, files: &[&str]) -> Manifest {
    let mut m = manifest(cp, ver, Role::Runtime);
    m.conffiles = files.iter().map(|s| s.to_string()).collect();
    m
}

#[test]
fn override_a_shared_directory_is_struck_from_every_owner() {
    let td = TempDir::new("shared-dir");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (a, _) = make_nade(
        &nades,
        "share-a",
        manifest("app-misc/a", "1.0", Role::Runtime),
        &[Item::Dir("usr/share/common")],
        None,
    );
    let (b, _) = make_nade(
        &nades,
        "share-b",
        manifest("app-misc/b", "1.0", Role::Runtime),
        &[Item::Dir("usr/share/common")],
        None,
    );
    merge::merge(&root, &a, None, Some(BOOTED)).unwrap();
    merge::merge(&root, &b, None, Some(BOOTED)).unwrap();
    for cp in ["app-misc/a", "app-misc/b"] {
        assert!(owned(&root, cp).contains(&"usr/share/common".to_string()), "{cp}");
    }

    let (c, _) = make_nade(
        &nades,
        "share-c",
        manifest("app-misc/c", "1.0", Role::Runtime),
        &[Item::File("usr/share/common", b"c\n", 0o644)],
        None,
    );
    let err = merge::merge(&root, &c, None, Some(BOOTED)).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("owned by app-misc/a, app-misc/b"), "{msg}");

    let r = merge::merge_with(&root, &c, None, Some(BOOTED), &ov()).unwrap();
    assert_eq!(
        r.overwritten,
        vec![
            Displaced { path: "usr/share/common".into(), from: Some("app-misc/a".into()) },
            Displaced { path: "usr/share/common".into(), from: Some("app-misc/b".into()) },
        ]
    );
    for cp in ["app-misc/a", "app-misc/b"] {
        assert!(!owned(&root, cp).contains(&"usr/share/common".to_string()), "{cp} still owns it");
    }
    assert!(owned(&root, "app-misc/c").contains(&"usr/share/common".to_string()));
    assert_eq!(fs::read(root.join("usr/share/common")).unwrap(), b"c\n");

    // Removing the former owners leaves C's file alone.
    merge::remove(&root, "app-misc/a", Some(BOOTED)).unwrap();
    merge::remove(&root, "app-misc/b", Some(BOOTED)).unwrap();
    assert_eq!(fs::read(root.join("usr/share/common")).unwrap(), b"c\n");
}

#[test]
fn conffiles_are_recorded_and_an_untouched_one_is_replaced_on_upgrade() {
    let td = TempDir::new("conf-upgrade");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "conf-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/conf/app.conf"]),
        &[
            Item::File("etc/conf/app.conf", b"v1\n", 0o644),
            Item::File("usr/bin/conf", b"bin1\n", 0o755),
        ],
        None,
    );
    let r = merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    assert!(r.conffiles_kept.is_empty() && r.conffiles_beside.is_empty());
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/conf/app.conf"), Some(&sha(b"v1\n")));
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"v1\n");

    let (v2, _) = make_nade(
        &nades,
        "conf-2",
        with_conffiles("app-misc/conf", "2.0", &["etc/conf/app.conf"]),
        &[
            Item::File("etc/conf/app.conf", b"v2\n", 0o644),
            Item::File("usr/bin/conf", b"bin2\n", 0o755),
        ],
        None,
    );
    let r = merge::merge(&root, &v2, None, Some(BOOTED)).unwrap();
    assert!(r.conffiles_kept.is_empty(), "{:?}", r.conffiles_kept);
    assert!(r.conffiles_beside.is_empty());
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"v2\n");
    assert!(!root.join("etc/conf/app.conf.nade-new").exists());
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/conf/app.conf"), Some(&sha(b"v2\n")));
    assert!(rec.owned.contains(&"etc/conf/app.conf".to_string()));
}

#[test]
fn an_edited_conffile_is_kept_and_the_new_version_written_beside_it() {
    let td = TempDir::new("conf-edit");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "cedit-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/conf/app.conf"]),
        &[Item::File("etc/conf/app.conf", b"v1\n", 0o644)],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    fs::write(root.join("etc/conf/app.conf"), b"admin edit\n").unwrap();

    let (v2, _) = make_nade(
        &nades,
        "cedit-2",
        with_conffiles("app-misc/conf", "2.0", &["etc/conf/app.conf"]),
        &[Item::File("etc/conf/app.conf", b"v2\n", 0o644)],
        None,
    );
    let r = merge::merge(&root, &v2, None, Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/conf/app.conf".to_string()]);
    assert_eq!(r.conffiles_beside, vec!["etc/conf/app.conf.nade-new".to_string()]);
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"admin edit\n");
    assert_eq!(fs::read(root.join("etc/conf/app.conf.nade-new")).unwrap(), b"v2\n");
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/conf/app.conf"), Some(&sha(b"v2\n")));
    assert!(!rec.owned.contains(&"etc/conf/app.conf.nade-new".to_string()));

    // The next upgrade overwrites the beside-copy and still leaves the admin's file.
    let (v3, _) = make_nade(
        &nades,
        "cedit-3",
        with_conffiles("app-misc/conf", "3.0", &["etc/conf/app.conf"]),
        &[Item::File("etc/conf/app.conf", b"v3\n", 0o644)],
        None,
    );
    let r = merge::merge(&root, &v3, None, Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/conf/app.conf".to_string()]);
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"admin edit\n");
    assert_eq!(fs::read(root.join("etc/conf/app.conf.nade-new")).unwrap(), b"v3\n");

    // When the new version ships what the admin already has, neither file changes
    // and the stale beside-copy is cleared.
    let (v4, _) = make_nade(
        &nades,
        "cedit-4",
        with_conffiles("app-misc/conf", "4.0", &["etc/conf/app.conf"]),
        &[Item::File("etc/conf/app.conf", b"admin edit\n", 0o644)],
        None,
    );
    let r = merge::merge(&root, &v4, None, Some(BOOTED)).unwrap();
    assert!(r.conffiles_kept.is_empty(), "{:?}", r.conffiles_kept);
    assert!(r.conffiles_beside.is_empty());
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"admin edit\n");
    assert!(!root.join("etc/conf/app.conf.nade-new").exists());
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/conf/app.conf"), Some(&sha(b"admin edit\n")));
}

#[test]
fn a_same_as_shipped_new_version_is_kept_without_a_beside_copy() {
    let td = TempDir::new("conf-same");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "same-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"same\n", 0o644)],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    fs::write(root.join("etc/app.conf"), b"admin edit\n").unwrap();

    // The new package version is 2.0 but the conffile content is unchanged.
    let (v2, _) = make_nade(
        &nades,
        "same-2",
        with_conffiles("app-misc/conf", "2.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"same\n", 0o644)],
        None,
    );
    let r = merge::merge(&root, &v2, None, Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/app.conf".to_string()]);
    assert!(r.conffiles_beside.is_empty());
    assert_eq!(fs::read(root.join("etc/app.conf")).unwrap(), b"admin edit\n");
    assert!(!root.join("etc/app.conf.nade-new").exists());
}

#[test]
fn a_deleted_conffile_stays_deleted_on_upgrade() {
    let td = TempDir::new("conf-del");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "cdel-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"v1\n", 0o644)],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    fs::remove_file(root.join("etc/app.conf")).unwrap();

    let (v2, _) = make_nade(
        &nades,
        "cdel-2",
        with_conffiles("app-misc/conf", "2.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"v2\n", 0o644)],
        None,
    );
    let r = merge::merge(&root, &v2, None, Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/app.conf".to_string()]);
    assert!(!root.join("etc/app.conf").exists(), "a deleted conffile is not resurrected");
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/app.conf"), Some(&sha(b"v2\n")));
}

#[test]
fn override_replaces_an_edited_conffile_like_any_other_file() {
    let td = TempDir::new("conf-ov");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "cov-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"v1\n", 0o644)],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    fs::write(root.join("etc/app.conf"), b"admin edit\n").unwrap();

    let (v2, _) = make_nade(
        &nades,
        "cov-2",
        with_conffiles("app-misc/conf", "2.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"v2\n", 0o644)],
        None,
    );
    let r = merge::merge_with(&root, &v2, None, Some(BOOTED), &ov()).unwrap();
    assert!(r.conffiles_kept.is_empty());
    assert!(r.conffiles_beside.is_empty());
    assert_eq!(fs::read(root.join("etc/app.conf")).unwrap(), b"v2\n");
    assert!(!root.join("etc/app.conf.nade-new").exists());
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/app.conf"), Some(&sha(b"v2\n")));
}

#[test]
fn frag_keeps_conffiles_and_purge_removes_them() {
    let td = TempDir::new("conf-frag");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "cfrag-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/conf/app.conf"]),
        &[
            Item::File("etc/conf/app.conf", b"v1\n", 0o644),
            Item::File("usr/bin/conf", b"bin\n", 0o755),
        ],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();

    let r = merge::remove(&root, "app-misc/conf", Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/conf/app.conf".to_string()]);
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"v1\n");
    assert!(!root.join("usr/bin/conf").exists());
    assert!(installed::get(&root, "app-misc/conf").unwrap().is_none());

    // Reinstalling adopts the leftover file without a conflict, and equal content
    // means nothing has to change.
    let r = merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    assert!(r.conffiles_kept.is_empty());
    assert!(r.conffiles_beside.is_empty());
    assert_eq!(fs::read(root.join("etc/conf/app.conf")).unwrap(), b"v1\n");
    assert!(installed::get(&root, "app-misc/conf").unwrap().is_some());

    // --purge takes the conffile (and then the emptied directories) too.
    let r = merge::remove_with(&root, "app-misc/conf", Some(BOOTED), &merge::RemoveOptions { purge: true, ..Default::default() }).unwrap();
    assert!(r.conffiles_kept.is_empty());
    assert!(!root.join("etc/conf/app.conf").exists());
    assert!(!root.join("etc/conf").exists());
    assert!(!root.join("etc").exists());
}

#[test]
fn reinstalling_over_a_leftover_edited_conffile_keeps_it_and_ships_new_beside() {
    let td = TempDir::new("conf-left");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "cleft-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/app.conf"]),
        &[Item::File("etc/app.conf", b"v1\n", 0o644)],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    merge::remove(&root, "app-misc/conf", Some(BOOTED)).unwrap();
    fs::write(root.join("etc/app.conf"), b"mine\n").unwrap();

    // The file is unowned now; the package's conffile is adopted, not refused.
    let r = merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/app.conf".to_string()]);
    assert_eq!(r.conffiles_beside, vec!["etc/app.conf.nade-new".to_string()]);
    assert_eq!(fs::read(root.join("etc/app.conf")).unwrap(), b"mine\n");
    assert_eq!(fs::read(root.join("etc/app.conf.nade-new")).unwrap(), b"v1\n");
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert_eq!(rec.conffiles.get("etc/app.conf"), Some(&sha(b"v1\n")));
}

#[test]
fn a_dropped_conffile_is_kept_only_when_the_admin_modified_it() {
    let td = TempDir::new("conf-drop");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (v1, _) = make_nade(
        &nades,
        "cdrop-1",
        with_conffiles("app-misc/conf", "1.0", &["etc/conf/a.conf", "etc/conf/b.conf"]),
        &[
            Item::File("etc/conf/a.conf", b"a-v1\n", 0o644),
            Item::File("etc/conf/b.conf", b"b-v1\n", 0o644),
            Item::File("usr/bin/conf", b"one\n", 0o755),
        ],
        None,
    );
    merge::merge(&root, &v1, None, Some(BOOTED)).unwrap();
    fs::write(root.join("etc/conf/a.conf"), b"edited a\n").unwrap();

    // Version 2 ships no conffiles (and no config files at all).
    let (v2, _) = make_nade(
        &nades,
        "cdrop-2",
        manifest("app-misc/conf", "2.0", Role::Runtime),
        &[Item::File("usr/bin/conf", b"two\n", 0o755)],
        None,
    );
    let r = merge::merge(&root, &v2, None, Some(BOOTED)).unwrap();
    assert_eq!(r.conffiles_kept, vec!["etc/conf/a.conf".to_string()]);
    assert_eq!(fs::read(root.join("etc/conf/a.conf")).unwrap(), b"edited a\n");
    assert!(!root.join("etc/conf/b.conf").exists());
    let rec = installed::get(&root, "app-misc/conf").unwrap().unwrap();
    assert!(rec.conffiles.is_empty());
    assert!(!rec.owned.contains(&"etc/conf/a.conf".to_string()));
}

// ---------------------------------------------------------------------------
// Remove dependency checks (--break-deps) and the module-index sweep

fn dep(cp: &str, requirement: &str) -> arena::depends::Dependent {
    arena::depends::Dependent {
        cp: cp.into(),
        dep: requirement.into(),
    }
}

#[test]
fn remove_is_refused_when_an_installed_package_depends_on_it() {
    let td = TempDir::new("dep-refuse");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let mut app_m = manifest("app-misc/app", "1.0", Role::Runtime);
    app_m.deps = vec!["dev-libs/libfoo>=1.2".into()];
    let mut lib_m = manifest("dev-libs/libfoo", "1.2", Role::Runtime);
    lib_m.provides = vec!["libfoo.so.1".into()];

    let (app, _) = make_nade(
        &nades,
        "dep-app",
        app_m,
        &[Item::File("usr/bin/app", b"app\n", 0o755)],
        None,
    );
    let (lib, _) = make_nade(
        &nades,
        "dep-lib",
        lib_m,
        &[Item::File("usr/lib/libfoo.so.1", b"so\n", 0o644)],
        None,
    );
    merge::merge(&root, &lib, None, booted).unwrap();
    merge::merge(&root, &app, None, booted).unwrap();

    // the record kept the manifest's deps and provides verbatim
    let lib_rec = installed::get(&root, "dev-libs/libfoo").unwrap().unwrap();
    assert_eq!(lib_rec.provides, vec!["libfoo.so.1".to_string()]);
    let app_rec = installed::get(&root, "app-misc/app").unwrap().unwrap();
    assert_eq!(app_rec.deps, vec!["dev-libs/libfoo>=1.2".to_string()]);

    let err = merge::remove(&root, "dev-libs/libfoo", booted).unwrap_err();
    match &err {
        Error::Dependents { cp, needed_by } => {
            assert_eq!(cp, "dev-libs/libfoo");
            assert_eq!(needed_by, &vec![dep("app-misc/app", "dev-libs/libfoo>=1.2")]);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let msg = err.to_string();
    assert!(msg.contains("cannot remove dev-libs/libfoo"), "{msg}");
    assert!(msg.contains("app-misc/app needs dev-libs/libfoo>=1.2"), "{msg}");
    assert!(msg.contains("--break-deps"), "{msg}");

    // a refused removal changes nothing
    assert!(root.join("usr/lib/libfoo.so.1").is_file());
    assert!(installed::get(&root, "dev-libs/libfoo").unwrap().is_some());
    assert!(installed::get(&root, "app-misc/app").unwrap().is_some());

    // remove the dependent first: then the library goes
    merge::remove(&root, "app-misc/app", booted).unwrap();
    let r = merge::remove(&root, "dev-libs/libfoo", booted).unwrap();
    assert!(r.deps_broken.is_empty());
    assert!(!root.join("usr/lib/libfoo.so.1").exists());
}

#[test]
fn remove_break_deps_removes_anyway_and_reports_what_it_broke() {
    let td = TempDir::new("dep-break");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let mut app_m = manifest("app-misc/app", "1.0", Role::Runtime);
    app_m.deps = vec!["dev-libs/libfoo>=1.2".into()];
    let (app, _) = make_nade(
        &nades,
        "brk-app",
        app_m,
        &[Item::File("usr/bin/app", b"app\n", 0o755)],
        None,
    );
    let (lib, _) = make_nade(
        &nades,
        "brk-lib",
        manifest("dev-libs/libfoo", "1.2", Role::Runtime),
        &[Item::File("usr/lib/libfoo.so.1", b"so\n", 0o644)],
        None,
    );
    merge::merge(&root, &lib, None, booted).unwrap();
    merge::merge(&root, &app, None, booted).unwrap();

    let r = merge::remove_with(
        &root,
        "dev-libs/libfoo",
        booted,
        &merge::RemoveOptions {
            break_deps: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.deps_broken, vec![dep("app-misc/app", "dev-libs/libfoo>=1.2")]);
    assert!(!root.join("usr/lib/libfoo.so.1").exists());
    assert!(installed::get(&root, "dev-libs/libfoo").unwrap().is_none());
    // the dependent is still installed, now with an unsatisfied dependency
    let app_rec = installed::get(&root, "app-misc/app").unwrap().unwrap();
    assert_eq!(app_rec.deps, vec!["dev-libs/libfoo>=1.2".to_string()]);
}

#[test]
fn a_virtual_dependency_blocks_only_the_last_provider() {
    let td = TempDir::new("dep-virtual");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let mut a_m = manifest("dev-libs/liba", "1.0", Role::Runtime);
    a_m.provides = vec!["virtual/libfoo".into()];
    let mut b_m = manifest("dev-libs/libb", "1.0", Role::Runtime);
    b_m.provides = vec!["virtual/libfoo".into()];
    let mut app_m = manifest("app-misc/app", "1.0", Role::Runtime);
    app_m.deps = vec!["virtual/libfoo".into()];

    let (a, _) = make_nade(&nades, "v-a", a_m, &[Item::File("usr/lib/liba.so", b"a\n", 0o644)], None);
    let (b, _) = make_nade(&nades, "v-b", b_m, &[Item::File("usr/lib/libb.so", b"b\n", 0o644)], None);
    let (app, _) = make_nade(&nades, "v-app", app_m, &[Item::File("usr/bin/app", b"app\n", 0o755)], None);
    merge::merge(&root, &a, None, booted).unwrap();
    merge::merge(&root, &b, None, booted).unwrap();
    merge::merge(&root, &app, None, booted).unwrap();

    // The other provider is still there: removing liba breaks nothing.
    let r = merge::remove(&root, "dev-libs/liba", booted).unwrap();
    assert!(r.deps_broken.is_empty());

    // Now libb is the last provider: refused.
    let err = merge::remove(&root, "dev-libs/libb", booted).unwrap_err();
    match &err {
        Error::Dependents { needed_by, .. } => {
            assert_eq!(needed_by, &vec![dep("app-misc/app", "virtual/libfoo")]);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    // --break-deps takes it anyway
    let r = merge::remove_with(
        &root,
        "dev-libs/libb",
        booted,
        &merge::RemoveOptions {
            break_deps: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(r.deps_broken, vec![dep("app-misc/app", "virtual/libfoo")]);
    assert!(installed::get(&root, "dev-libs/libb").unwrap().is_none());
}

#[test]
fn the_remove_check_honours_version_slot_and_soname_constraints() {
    let td = TempDir::new("dep-constraints");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.1a2b3c4d");

    let mut lib_m = manifest("dev-libs/libfoo", "1.2", Role::Runtime);
    lib_m.provides = vec!["libfoo.so.1".into()];
    let (lib, _) = make_nade(&nades, "c-lib", lib_m, &[Item::File("usr/lib/libfoo.so.1", b"so\n", 0o644)], None);
    merge::merge(&root, &lib, None, booted).unwrap();

    // app wants >= 1.5: the installed 1.2 does not satisfy it, so removing the
    // library does not break anything new.
    let mut app1_m = manifest("app-misc/app1", "1.0", Role::Runtime);
    app1_m.deps = vec!["dev-libs/libfoo>=1.5".into()];
    let (app1, _) = make_nade(&nades, "c-app1", app1_m, &[Item::File("usr/bin/app1", b"1\n", 0o755)], None);
    merge::merge(&root, &app1, None, booted).unwrap();
    merge::remove(&root, "dev-libs/libfoo", booted).unwrap();

    // reinstall the library; an exact dep and a SONAME dep both hold
    merge::merge(&root, &lib, None, booted).unwrap();
    let mut app2_m = manifest("app-misc/app2", "1.0", Role::Runtime);
    app2_m.deps = vec!["=dev-libs/libfoo-1.2".into(), "libfoo.so.1".into()];
    let (app2, _) = make_nade(&nades, "c-app2", app2_m, &[Item::File("usr/bin/app2", b"2\n", 0o755)], None);
    merge::merge(&root, &app2, None, booted).unwrap();

    let err = merge::remove(&root, "dev-libs/libfoo", booted).unwrap_err();
    match &err {
        Error::Dependents { needed_by, .. } => {
            assert_eq!(
                needed_by,
                &vec![
                    dep("app-misc/app2", "=dev-libs/libfoo-1.2"),
                    dep("app-misc/app2", "libfoo.so.1")
                ]
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }

    // a slot qualifier on a dependency is honoured: :9 does not match slot 0
    merge::merge(&root, &lib, None, booted).unwrap();
    let mut app3_m = manifest("app-misc/app3", "1.0", Role::Runtime);
    app3_m.deps = vec!["dev-libs/libfoo:9".into()];
    let (app3, _) = make_nade(&nades, "c-app3", app3_m, &[Item::File("usr/bin/app3", b"3\n", 0o755)], None);
    merge::merge(&root, &app3, None, booted).unwrap();
    merge::remove(&root, "app-misc/app2", booted).unwrap();
    let r = merge::remove(&root, "dev-libs/libfoo", booted).unwrap();
    assert!(r.deps_broken.is_empty());
}

#[test]
fn cli_frag_refuses_a_dependency_and_accepts_break_deps() {
    use std::process::Command;

    let td = TempDir::new("dep-cli");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let mut app_m = manifest("app-misc/app", "1.0", Role::Runtime);
    app_m.deps = vec!["dev-libs/libfoo>=1.2".into()];
    let (app, _) = make_nade(&nades, "cli-app", app_m, &[Item::File("usr/bin/app", b"app\n", 0o755)], None);
    let (lib, _) = make_nade(
        &nades,
        "cli-lib",
        manifest("dev-libs/libfoo", "1.2", Role::Runtime),
        &[Item::File("usr/lib/libfoo.so.1", b"so\n", 0o644)],
        None,
    );
    let bin = env!("CARGO_BIN_EXE_arena");
    for nade in [&lib, &app] {
        let out = Command::new(bin)
            .args(["--root".as_ref(), root.as_os_str(), "build".as_ref(), nade.as_os_str()])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    let out = Command::new(bin)
        .args(["--root".as_ref(), root.as_os_str(), "frag".as_ref(), "dev-libs/libfoo".as_ref()])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "frag should have been refused");
    assert!(stderr.contains("cannot remove dev-libs/libfoo"), "{stderr}");
    assert!(stderr.contains("app-misc/app needs dev-libs/libfoo>=1.2"), "{stderr}");
    assert!(stderr.contains("--break-deps"), "{stderr}");
    assert!(root.join("usr/lib/libfoo.so.1").is_file());

    let out = Command::new(bin)
        .args([
            "--root".as_ref(),
            root.as_os_str(),
            "frag".as_ref(),
            "--break-deps".as_ref(),
            "dev-libs/libfoo".as_ref(),
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "frag --break-deps failed: {stderr}");
    assert!(stdout.contains("removed dev-libs/libfoo =dev-libs/libfoo-1.2"), "{stdout}");
    assert!(stdout.contains("dependencies broken (--break-deps): 1"), "{stdout}");
    assert!(stdout.contains("app-misc/app needs dev-libs/libfoo>=1.2"), "{stdout}");
    assert!(!root.join("usr/lib/libfoo.so.1").exists());
}

#[test]
fn module_index_sweep_removes_the_index_files_when_the_last_module_goes() {
    let td = TempDir::new("modsweep");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();
    let booted = Some("6.16.1-fragtoo.0badc0de");

    let mod_a = module_elf(&["alias=test:a", "depends=", "vermagic=6.16.1-fragtoo.1a2b3c4d SMP "]);
    let mod_b = module_elf(&["alias=test:b", "depends=", "vermagic=6.16.1-fragtoo.1a2b3c4d SMP "]);
    let (a, _) = make_nade(
        &nades,
        "sw-a",
        module_manifest("sys-fs/zfs-a", "1.0"),
        &[Item::File("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d/extra/mod_a.ko", &mod_a, 0o644)],
        None,
    );
    let (b, _) = make_nade(
        &nades,
        "sw-b",
        module_manifest("sys-fs/zfs-b", "1.0"),
        &[Item::File("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d/extra/mod_b.ko", &mod_b, 0o644)],
        None,
    );

    let kdir = root.join("usr/lib/modules/6.16.1-fragtoo.1a2b3c4d");
    merge::merge(&root, &a, None, booted).unwrap();
    merge::merge(&root, &b, None, booted).unwrap();
    assert!(kdir.join("modules.dep").is_file());

    // Removing one of two modules: index rewritten, nothing swept.
    let r = merge::remove(&root, "sys-fs/zfs-b", booted).unwrap();
    assert_eq!(r.triggers.module_index.len(), 1);
    assert_eq!(r.triggers.module_index[0].modules, 1);
    assert!(r.triggers.module_sweep.is_empty(), "{:?}", r.triggers.module_sweep);
    assert!(kdir.join("modules.dep").is_file());
    assert!(kdir.join("modules.alias").is_file());

    // Removing the last module: the index files are swept and the directory goes
    // with them.
    let r = merge::remove(&root, "sys-fs/zfs-a", booted).unwrap();
    assert_eq!(r.triggers.module_index.len(), 1);
    assert_eq!(r.triggers.module_index[0].modules, 0);
    assert_eq!(r.triggers.module_sweep.len(), 1);
    let sw = &r.triggers.module_sweep[0];
    assert_eq!(sw.kver, KVER);
    assert_eq!(sw.dir, "usr/lib/modules/6.16.1-fragtoo.1a2b3c4d");
    assert_eq!(
        sw.files,
        vec![
            "modules.dep".to_string(),
            "modules.alias".to_string(),
            "modules.softdep".to_string(),
            "modules.symbols".to_string()
        ]
    );
    assert!(!kdir.exists(), "the emptied kernel directory is removed");
    assert!(!root.join("usr/lib/modules").exists());
    assert!(r.triggers.warnings.is_empty(), "{:?}", r.triggers.warnings);
}
