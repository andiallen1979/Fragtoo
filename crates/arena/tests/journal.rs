// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests for the intent journal: crash recovery by roll-forward,
//! and the sweep of leftovers no journal covers.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use arena::installed::{self, Record};
use arena::journal::{self, Journal, PlanDir, PlanFile, JOURNAL_VERSION};
use arena::merge;
use grin::manifest::{Built, Fingerprint, Kind, Manifest, Origin, PayloadInfo, Role, UseSet};

static COUNTER: AtomicU32 = AtomicU32::new(0);

const BOOTED: &str = "6.16.1-fragtoo.1a2b3c4d";
const BUILT_AT: &str = "2026-12-21T00:00:00Z";
const NADE_ID: &str = "abababababababababababababababababababababababababababababababab";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "arena-journal-{}-{}-{}",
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

enum Item<'a> {
    File(&'a str, &'a [u8], u32),
}

fn make_nade(dir: &Path, name: &str, manifest: Manifest, items: &[Item]) -> (PathBuf, String) {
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
        }
    }
    let path = dir.join(format!("{name}.nade"));
    let req = grin::write::PackRequest {
        root: &stage,
        manifest,
        compression: grin::Compression::None,
        key: None,
    };
    let sum = grin::write_file(&path, &req).unwrap();
    (path, sum.nade_id_hex())
}

fn record_for(cp: &str, ver: &str, owned: &[&str], conffiles: BTreeMap<String, String>) -> Record {
    Record {
        atom: format!("={cp}-{ver}"),
        cp: cp.into(),
        version: ver.into(),
        revision: 0,
        slot: "0".into(),
        subslot: "0".into(),
        role: Role::Runtime,
        origin: Origin::Local,
        nade_id: NADE_ID.into(),
        loadout: None,
        kernel: None,
        installed_at: BUILT_AT.into(),
        owned: owned.iter().map(|s| s.to_string()).collect(),
        overridden: vec![],
        conffiles,
        alternatives: vec![],
        deps: vec![],
        provides: vec![],
    }
}

const STAGE_REL: &str = "var/lib/arena/tmp/merge-crash";

/// Extract `nade` into the staging tree under `root` and build the journal a
/// real merge of `nade` would have written (dirs + files + record), without
/// writing the journal yet.
fn plan_merge_crash(
    root: &Path,
    nade: &Path,
    cp: &str,
    ver: &str,
    files: &[(&str, u32)],
) -> Journal {
    let stage = root.join(STAGE_REL);
    fs::create_dir_all(&stage).unwrap();
    let mut f = File::open(nade).unwrap();
    grin::extract(&mut f, &stage, None).unwrap();

    let mut dirs: Vec<PlanDir> = Vec::new();
    let mut plan_files: Vec<PlanFile> = Vec::new();
    let mut owned: Vec<String> = Vec::new();
    for (rel, mode) in files {
        // parent directories, in path order
        let parts: Vec<&str> = rel.split('/').collect();
        for i in 1..parts.len() {
            let d = parts[..i].join("/");
            if !owned.contains(&d) {
                owned.push(d.clone());
                dirs.push(PlanDir {
                    src: d.clone(),
                    dst: d.clone(),
                    mode: 0o755,
                });
            }
        }
        owned.push(rel.to_string());
        plan_files.push(PlanFile {
            src: rel.to_string(),
            dst: rel.to_string(),
        });
        let _ = mode;
    }
    owned.sort();
    owned.dedup();
    dirs.sort_by(|a, b| a.dst.cmp(&b.dst));
    plan_files.sort_by(|a, b| a.dst.cmp(&b.dst));

    Journal {
        version: JOURNAL_VERSION,
        op: "merge".into(),
        cp: cp.into(),
        atom: format!("={cp}-{ver}"),
        stage: Some(STAGE_REL.into()),
        to_remove: vec![],
        dirs,
        files: plan_files,
        sidecars: vec![],
        cleanup: vec![],
        taken: BTreeMap::new(),
        kvers: BTreeMap::new(),
        record: Some(record_for(cp, ver, &owned.iter().map(String::as_str).collect::<Vec<_>>(), BTreeMap::new())),
    }
}

#[test]
fn journal_round_trips_and_a_foreign_version_is_refused() {
    let td = TempDir::new("roundtrip");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();

    let j = Journal {
        version: JOURNAL_VERSION,
        op: "merge".into(),
        cp: "app-misc/foo".into(),
        atom: "=app-misc/foo-1.0".into(),
        stage: Some(STAGE_REL.into()),
        to_remove: vec!["usr/bin/old".into()],
        dirs: vec![PlanDir {
            src: "usr".into(),
            dst: "usr".into(),
            mode: 0o755,
        }],
        files: vec![PlanFile {
            src: "usr/bin/foo".into(),
            dst: "usr/bin/foo".into(),
        }],
        sidecars: vec![],
        cleanup: vec![],
        taken: BTreeMap::new(),
        kvers: BTreeMap::new(),
        record: Some(record_for("app-misc/foo", "1.0", &["usr", "usr/bin", "usr/bin/foo"], BTreeMap::new())),
    };
    assert!(journal::load(&root).unwrap().is_none());
    journal::write(&root, &j).unwrap();
    assert!(journal::journal_path(&root).is_file());
    assert_eq!(journal::load(&root).unwrap(), Some(j.clone()));

    // Another version (written by a newer/older arena) is refused, not misread.
    let text = fs::read_to_string(journal::journal_path(&root)).unwrap();
    let bumped = text.replace(&format!("\"version\": {JOURNAL_VERSION}"), "\"version\": 99");
    assert_ne!(text, bumped);
    fs::write(journal::journal_path(&root), bumped).unwrap();
    let e = journal::load(&root).unwrap_err();
    assert!(matches!(e, arena::Error::State { .. }), "{e:?}");
    assert!(e.to_string().contains("journal version 99"), "{e}");

    journal::write(&root, &j).unwrap();
    journal::clear(&root).unwrap();
    assert!(journal::load(&root).unwrap().is_none());
    journal::clear(&root).unwrap(); // clearing twice is fine
}

#[test]
fn recover_completes_an_interrupted_merge() {
    let td = TempDir::new("recover-merge");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade, _) = make_nade(
        &nades,
        "app",
        manifest("app-misc/app", "1.0"),
        &[
            Item::File("usr/bin/app", b"binary\n", 0o755),
            Item::File("etc/app.conf", b"k=v\n", 0o644),
        ],
    );
    let j = plan_merge_crash(&root, &nade, "app-misc/app", "1.0", &[("usr/bin/app", 0o755), ("etc/app.conf", 0o644)]);
    journal::write(&root, &j).unwrap();

    // Nothing is in the root yet; recovery places everything, writes the record
    // and clears the journal.
    let rc = journal::recover(&root, Some(BOOTED)).unwrap().expect("a journal was pending");
    assert_eq!(rc.op, "merge");
    assert_eq!(rc.cp, "app-misc/app");
    assert_eq!(rc.atom, "=app-misc/app-1.0");
    assert_eq!(rc.placed, 5, "3 dirs + 2 files");
    assert_eq!(fs::read(root.join("usr/bin/app")).unwrap(), b"binary\n");
    let mode = fs::metadata(root.join("usr/bin/app")).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755);
    assert_eq!(fs::read(root.join("etc/app.conf")).unwrap(), b"k=v\n");

    let rec = installed::get(&root, "app-misc/app").unwrap().expect("record written by recovery");
    assert_eq!(rec.atom, "=app-misc/app-1.0");
    assert_eq!(
        rec.owned,
        vec!["etc", "etc/app.conf", "usr", "usr/bin", "usr/bin/app"]
    );

    assert!(journal::load(&root).unwrap().is_none(), "journal cleared");
    assert!(!journal::journal_path(&root).exists());
    assert!(!root.join(STAGE_REL).exists(), "staging tree removed");
    // a second run has nothing to do
    assert!(journal::recover(&root, Some(BOOTED)).unwrap().is_none());
}

#[test]
fn recover_finishes_a_half_applied_merge() {
    let td = TempDir::new("half");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade, _) = make_nade(
        &nades,
        "app",
        manifest("app-misc/app", "1.0"),
        &[
            Item::File("usr/bin/app", b"binary\n", 0o755),
            Item::File("etc/app.conf", b"k=v\n", 0o644),
        ],
    );
    let j = plan_merge_crash(&root, &nade, "app-misc/app", "1.0", &[("usr/bin/app", 0o755), ("etc/app.conf", 0o644)]);
    journal::write(&root, &j).unwrap();

    // Pretend the process died after creating one directory and moving one file.
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    fs::rename(
        root.join(STAGE_REL).join("usr/bin/app"),
        root.join("usr/bin/app"),
    )
    .unwrap();
    assert!(!root.join(STAGE_REL).join("usr/bin/app").exists());

    let rc = journal::recover(&root, Some(BOOTED)).unwrap().unwrap();
    assert_eq!(rc.op, "merge");
    assert_eq!(rc.placed, 2, "etc + etc/app.conf still had to be placed");
    assert_eq!(fs::read(root.join("usr/bin/app")).unwrap(), b"binary\n");
    assert_eq!(fs::read(root.join("etc/app.conf")).unwrap(), b"k=v\n");
    assert!(installed::get(&root, "app-misc/app").unwrap().is_some());
    assert!(journal::load(&root).unwrap().is_none());
}

#[test]
fn a_merge_after_a_crash_completes_the_interrupted_one_first_and_reports_it() {
    let td = TempDir::new("auto");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade_a, _) = make_nade(
        &nades,
        "a",
        manifest("app-misc/a", "1.0"),
        &[Item::File("usr/bin/a", b"a\n", 0o755)],
    );
    let j = plan_merge_crash(&root, &nade_a, "app-misc/a", "1.0", &[("usr/bin/a", 0o755)]);
    journal::write(&root, &j).unwrap();

    let (nade_b, _) = make_nade(
        &nades,
        "b",
        manifest("app-misc/b", "1.0"),
        &[Item::File("usr/bin/b", b"b\n", 0o755)],
    );
    let r = merge::merge(&root, &nade_b, None, Some(BOOTED)).unwrap();

    let rc = r.recovered.expect("the interrupted merge was completed first");
    assert_eq!(rc.op, "merge");
    assert_eq!(rc.cp, "app-misc/a");
    assert_eq!(fs::read(root.join("usr/bin/a")).unwrap(), b"a\n");
    assert!(installed::get(&root, "app-misc/a").unwrap().is_some());
    assert_eq!(fs::read(root.join("usr/bin/b")).unwrap(), b"b\n");
    assert!(installed::get(&root, "app-misc/b").unwrap().is_some());
    assert!(journal::load(&root).unwrap().is_none());
}

#[test]
fn recover_completes_an_interrupted_remove() {
    let td = TempDir::new("recover-remove");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade, _) = make_nade(
        &nades,
        "app",
        manifest("app-misc/app", "1.0"),
        &[
            Item::File("usr/bin/app", b"binary\n", 0o755),
            Item::File("usr/lib/app/data", b"data\n", 0o644),
        ],
    );
    merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();
    let rec = installed::get(&root, "app-misc/app").unwrap().unwrap();

    // A remove plan: every owned path, deepest first.
    let mut to_remove: Vec<String> = rec.owned.clone();
    to_remove.sort_by(|a, b| {
        let da = a.matches('/').count();
        let db = b.matches('/').count();
        db.cmp(&da).then_with(|| b.cmp(a))
    });
    let j = Journal {
        version: JOURNAL_VERSION,
        op: "remove".into(),
        cp: "app-misc/app".into(),
        atom: rec.atom.clone(),
        stage: None,
        to_remove: to_remove.clone(),
        dirs: vec![],
        files: vec![],
        sidecars: vec![],
        cleanup: vec![],
        taken: BTreeMap::new(),
        kvers: BTreeMap::new(),
        record: None,
    };
    journal::write(&root, &j).unwrap();

    // The process died after deleting the two files and one directory.
    fs::remove_file(root.join("usr/bin/app")).unwrap();
    fs::remove_file(root.join("usr/lib/app/data")).unwrap();
    fs::remove_dir(root.join("usr/bin")).unwrap();

    let rc = journal::recover(&root, Some(BOOTED)).unwrap().unwrap();
    assert_eq!(rc.op, "remove");
    assert_eq!(rc.cp, "app-misc/app");
    assert!(installed::get(&root, "app-misc/app").unwrap().is_none(), "record deleted");
    assert!(!root.join("usr/bin").exists());
    assert!(!root.join("usr/lib/app").exists());
    assert!(!root.join("usr/lib").exists());
    assert!(!root.join("usr").exists());
    assert!(journal::load(&root).unwrap().is_none());
}

#[test]
fn recover_sweeps_leftover_staging_and_half_written_records() {
    let td = TempDir::new("sweep");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();

    let junk = root.join("var/lib/arena/tmp/merge-old-4242");
    fs::create_dir_all(junk.join("usr/bin")).unwrap();
    fs::write(junk.join("usr/bin/stray"), b"x").unwrap();
    let stray_file = root.join("var/lib/arena/tmp/stray-file");
    fs::write(&stray_file, b"x").unwrap();
    let cat = root.join("var/lib/arena/installed/app-misc");
    fs::create_dir_all(&cat).unwrap();
    let tmp_rec = cat.join(".foo.json.tmp-999");
    fs::write(&tmp_rec, b"{").unwrap();
    let good = cat.join("bar.json");
    fs::write(&good, b"{}").unwrap();

    assert!(journal::recover(&root, Some(BOOTED)).unwrap().is_none());
    assert!(!junk.exists(), "staging leftovers swept");
    assert!(!stray_file.exists());
    assert!(!tmp_rec.exists(), "half-written record temp swept");
    assert!(good.exists(), "real records untouched");
}

#[test]
fn a_refused_merge_leaves_no_journal_and_no_staging() {
    let td = TempDir::new("refused");
    let root = td.path().join("root");
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    // An unowned file in the way: the merge is refused at the checks, before
    // the journal is written.
    fs::write(root.join("usr/bin/tool"), b"hand-made\n").unwrap();
    let (nade, _) = make_nade(
        &nades,
        "tool",
        manifest("app-misc/tool", "1.0"),
        &[Item::File("usr/bin/tool", b"package\n", 0o755)],
    );
    let err = merge::merge(&root, &nade, None, Some(BOOTED)).unwrap_err();
    assert!(matches!(err, arena::Error::Conflict { .. }), "{err:?}");
    assert!(journal::load(&root).unwrap().is_none(), "no journal for a refused merge");
    let tmp = root.join("var/lib/arena/tmp");
    if tmp.exists() {
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0, "staging removed");
    }
    assert_eq!(fs::read(root.join("usr/bin/tool")).unwrap(), b"hand-made\n");
}

#[test]
fn a_normal_merge_leaves_no_journal_and_holds_the_lock_file() {
    let td = TempDir::new("normal");
    let root = td.path().join("root");
    fs::create_dir_all(&root).unwrap();
    let nades = td.path().join("nades");
    fs::create_dir_all(&nades).unwrap();

    let (nade, _) = make_nade(
        &nades,
        "app",
        manifest("app-misc/app", "1.0"),
        &[Item::File("usr/bin/app", b"bin\n", 0o755)],
    );
    let r = merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();
    assert!(r.recovered.is_none());
    assert!(journal::load(&root).unwrap().is_none());
    assert!(root.join("var/lib/arena/lock").is_file());
    assert_eq!(fs::read_dir(root.join("var/lib/arena/tmp")).unwrap().count(), 0);

    let r = merge::remove(&root, "app-misc/app", Some(BOOTED)).unwrap();
    assert!(r.recovered.is_none());
    assert!(journal::load(&root).unwrap().is_none());
}
