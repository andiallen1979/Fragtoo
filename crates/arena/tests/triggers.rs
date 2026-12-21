// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests for the alternatives and presets triggers, and the `sweep` verb.

use arena::merge;
use arena::sweep;
use grin::manifest::{
    Alternative, Built, Fingerprint, Kind, Manifest, Origin, PayloadInfo, Role, SlaveAlternative,
    UseSet,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);
const BUILT_AT: &str = "2026-12-21T00:00:00Z";
const BOOTED: &str = "6.16.1-fragtoo.1a2b3c4d";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "arena-triggers-{}-{}-{}",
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
    File(&'a str, &'a [u8]),
}

/// Pack a nade from `items` under `dir`; returns its path.
fn make_nade(dir: &Path, name: &str, manifest: Manifest, items: &[Item]) -> PathBuf {
    let stage = dir.join(format!("stage-{name}"));
    if stage.exists() {
        fs::remove_dir_all(&stage).unwrap();
    }
    fs::create_dir_all(&stage).unwrap();
    for it in items {
        match it {
            Item::File(rel, data) => {
                let p = stage.join(rel);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, data).unwrap();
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
    grin::write_file(&path, &req).unwrap();
    path
}

fn read_link(root: &Path, rel: &str) -> String {
    fs::read_link(root.join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .to_string_lossy()
        .into_owned()
}

fn alt(name: &str, link: &str, path: &str, priority: i32) -> Alternative {
    Alternative {
        name: name.into(),
        link: link.into(),
        path: path.into(),
        priority,
        slaves: vec![],
    }
}

const EDITOR_SLAVE: (&str, &str, &str) = (
    "editor.1",
    "usr/share/man/man1/editor.1",
    "usr/share/man/man1/vim.1",
);

// ---------------------------------------------------------------------------
// alternatives
// ---------------------------------------------------------------------------

#[test]
fn alternatives_choose_by_priority_retarget_and_withdraw() {
    let td = TempDir::new("alts");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    // vim: priority 30, with a slave (the man page link moves with it).
    let mut m = manifest("app-editors/vim", "1.0");
    m.alternatives = vec![Alternative {
        name: "editor".into(),
        link: "usr/bin/editor".into(),
        path: "usr/bin/vim".into(),
        priority: 30,
        slaves: vec![SlaveAlternative {
            name: EDITOR_SLAVE.0.into(),
            link: EDITOR_SLAVE.1.into(),
            path: EDITOR_SLAVE.2.into(),
        }],
    }];
    let vim = make_nade(
        &nades,
        "vim",
        m,
        &[
            Item::File("usr/bin/vim", b"#!/bin/sh\n"),
            Item::File("usr/share/man/man1/vim.1", b".TH VIM 1\n"),
        ],
    );
    let r = merge::merge(&root, &vim, None, Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().expect("alternatives trigger report");
    assert_eq!(a.groups, 1);
    assert_eq!(a.changed.len(), 4);
    assert_eq!(a.chosen[0].cp, "app-editors/vim");
    assert_eq!(read_link(&root, "etc/alternatives/editor"), "../../usr/bin/vim");
    assert_eq!(read_link(&root, "usr/bin/editor"), "../../etc/alternatives/editor");
    assert_eq!(
        read_link(&root, "etc/alternatives/editor.1"),
        "../../usr/share/man/man1/vim.1"
    );
    assert_eq!(
        read_link(&root, "usr/share/man/man1/editor.1"),
        "../../../../etc/alternatives/editor.1"
    );

    // nano: lower priority — installed, but the links stay on vim.
    let mut m = manifest("app-editors/nano", "1.0");
    m.alternatives = vec![alt("editor", "usr/bin/editor", "usr/bin/nano", 10)];
    let nano = make_nade(
        &nades,
        "nano",
        m,
        &[Item::File("usr/bin/nano", b"#!/bin/sh\n")],
    );
    let r = merge::merge(&root, &nano, None, Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert!(a.changed.is_empty());
    assert_eq!(read_link(&root, "etc/alternatives/editor"), "../../usr/bin/vim");

    // emacs: higher priority (50) — wins, links retarget.
    let mut m = manifest("app-editors/emacs", "1.0");
    m.alternatives = vec![alt("editor", "usr/bin/editor", "usr/bin/emacs", 50)];
    let emacs = make_nade(
        &nades,
        "emacs",
        m,
        &[Item::File("usr/bin/emacs", b"#!/bin/sh\n")],
    );
    let r = merge::merge(&root, &emacs, None, Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert_eq!(a.chosen[0].cp, "app-editors/emacs");
    assert!(!a.changed.is_empty());
    assert_eq!(read_link(&root, "etc/alternatives/editor"), "../../usr/bin/emacs");
    // The slave belongs to vim's entry: emacs has none, so it is withdrawn.
    assert!(!root.join("etc/alternatives/editor.1").exists());
    assert!(!root.join("usr/share/man/man1/editor.1").exists());

    // Removing emacs hands the group back to vim, slave included.
    let r = merge::remove(&root, "app-editors/emacs", Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert_eq!(a.chosen[0].cp, "app-editors/vim");
    assert_eq!(read_link(&root, "etc/alternatives/editor"), "../../usr/bin/vim");
    assert!(root.join("usr/share/man/man1/editor.1").is_symlink());

    // Removing vim hands the group to the only candidate left, nano; vim's
    // slave links are withdrawn.
    let r = merge::remove(&root, "app-editors/vim", Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert_eq!(a.chosen[0].cp, "app-editors/nano");
    assert_eq!(read_link(&root, "etc/alternatives/editor"), "../../usr/bin/nano");
    assert!(!root.join("etc/alternatives/editor.1").exists());
    assert!(!root.join("usr/share/man/man1/editor.1").exists());

    // Removing the last candidate withdraws the remaining links.
    let r = merge::remove(&root, "app-editors/nano", Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert_eq!(a.groups, 0);
    assert_eq!(a.removed.len(), 2);
    for p in ["etc/alternatives/editor", "usr/bin/editor"] {
        assert!(!root.join(p).exists(), "{p} should be gone");
    }
}

#[test]
fn alternatives_warn_when_two_packages_disagree_on_the_link() {
    let td = TempDir::new("alt-link");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    let mut m = manifest("app-misc/a", "1.0");
    m.alternatives = vec![alt("tool", "usr/bin/tool", "usr/bin/a", 20)];
    let a = make_nade(&nades, "a", m, &[Item::File("usr/bin/a", b"a\n")]);
    merge::merge(&root, &a, None, Some(BOOTED)).unwrap();

    let mut m = manifest("app-misc/b", "1.0");
    m.alternatives = vec![alt("tool", "usr/bin/other-tool", "usr/bin/b", 10)];
    let b = make_nade(&nades, "b", m, &[Item::File("usr/bin/b", b"b\n")]);
    let r = merge::merge(&root, &b, None, Some(BOOTED)).unwrap();
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert!(a
        .warnings
        .iter()
        .any(|w| w.contains("app-misc/b declares link /usr/bin/other-tool")));
    assert_eq!(read_link(&root, "etc/alternatives/tool"), "../../usr/bin/a");
}

// ---------------------------------------------------------------------------
// presets
// ---------------------------------------------------------------------------

fn unit(wanted_by: &str) -> String {
    format!(
        "[Unit]\nDescription=test\n\n[Install]\nWantedBy={wanted_by}\n"
    )
}

#[test]
fn presets_enable_disable_by_policy_and_remove_links() {
    let td = TempDir::new("presets");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    let foo = unit("multi-user.target");
    let bar = unit("multi-user.target");
    let m = manifest("sys-apps/units", "1.0");
    let nade = make_nade(
        &nades,
        "units",
        m,
        &[
            Item::File("usr/lib/systemd/system/foo.service", foo.as_bytes()),
            Item::File("usr/lib/systemd/system/bar.service", bar.as_bytes()),
            Item::File(
                "usr/lib/systemd/system-preset/90-test.preset",
                b"enable foo.service\ndisable bar.service\n",
            ),
        ],
    );
    let r = merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();
    let p = r.triggers.presets.as_ref().expect("presets report");
    assert_eq!(p.units, 2);
    assert_eq!(p.enabled, vec!["foo.service"]);
    assert_eq!(p.disabled, vec!["bar.service"]);
    assert_eq!(
        read_link(&root, "etc/systemd/system/multi-user.target.wants/foo.service"),
        "../../../../usr/lib/systemd/system/foo.service"
    );
    assert!(!root
        .join("etc/systemd/system/multi-user.target.wants/bar.service")
        .exists());

    // Removing the unit package takes the enablement link with it.
    let r = merge::remove(&root, "sys-apps/units", Some(BOOTED)).unwrap();
    let p = r.triggers.presets.as_ref().unwrap();
    assert_eq!(p.removed.len(), 1);
    assert!(!root
        .join("etc/systemd/system/multi-user.target.wants/foo.service")
        .exists());
}

#[test]
fn presets_default_enable_and_etc_overrides_the_vendor_file() {
    let td = TempDir::new("preset-override");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    let qux = unit("multi-user.target");
    let zzz = unit("multi-user.target");
    let m = manifest("sys-apps/qux", "1.0");
    let nade = make_nade(
        &nades,
        "qux",
        m,
        &[
            Item::File("usr/lib/systemd/system/qux.service", qux.as_bytes()),
            Item::File("usr/lib/systemd/system/zzz.service", zzz.as_bytes()),
            Item::File(
                "usr/lib/systemd/system-preset/90-a.preset",
                b"disable qux.service\n",
            ),
        ],
    );
    merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();
    // qux is disabled by the vendor preset; zzz has no matching line → enabled.
    assert!(!root
        .join("etc/systemd/system/multi-user.target.wants/qux.service")
        .exists());
    assert!(root
        .join("etc/systemd/system/multi-user.target.wants/zzz.service")
        .is_symlink());

    // An admin file with the same name under /etc wins over /usr/lib.
    let m = manifest("sys-apps/admin-preset", "1.0");
    let admin = make_nade(
        &nades,
        "admin",
        m,
        &[Item::File(
            "etc/systemd/system-preset/90-a.preset",
            b"enable qux.service\n",
        )],
    );
    merge::merge(&root, &admin, None, Some(BOOTED)).unwrap();
    assert_eq!(
        read_link(&root, "etc/systemd/system/multi-user.target.wants/qux.service"),
        "../../../../usr/lib/systemd/system/qux.service"
    );
}

#[test]
fn presets_enable_a_template_instance_and_ignore_leaves_links_alone() {
    let td = TempDir::new("preset-template");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    let getty = unit("getty.target");
    let ign = unit("multi-user.target");
    let m = manifest("sys-apps/getty", "1.0");
    let nade = make_nade(
        &nades,
        "getty",
        m,
        &[
            Item::File("usr/lib/systemd/system/getty@.service", getty.as_bytes()),
            Item::File("usr/lib/systemd/system/ign.service", ign.as_bytes()),
            Item::File(
                "usr/lib/systemd/system-preset/90-getty.preset",
                b"enable getty@.service tty1\nignore ign.service\n",
            ),
        ],
    );
    merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();
    assert_eq!(
        read_link(&root, "etc/systemd/system/getty.target.wants/getty@tty1.service"),
        "../../../../usr/lib/systemd/system/getty@.service"
    );
    // ignore: nothing is created, and nothing is removed.
    assert!(!root
        .join("etc/systemd/system/multi-user.target.wants/ign.service")
        .exists());
    // tty2 was not named by the rule: the template itself is not enabled.
    assert!(!root
        .join("etc/systemd/system/getty.target.wants/getty@tty2.service")
        .exists());
}

// ---------------------------------------------------------------------------
// sweep
// ---------------------------------------------------------------------------

#[test]
fn sweep_restores_drifted_links_sweeps_leftovers_and_empty_module_dirs() {
    let td = TempDir::new("sweep");
    let root = td.path().join("root");
    let nades = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&nades).unwrap();

    let mut m = manifest("app-misc/tool", "1.0");
    m.alternatives = vec![alt("tool", "usr/bin/tool", "usr/bin/tool-1", 10)];
    let nade = make_nade(
        &nades,
        "tool",
        m,
        &[Item::File("usr/bin/tool-1", b"tool\n")],
    );
    merge::merge(&root, &nade, None, Some(BOOTED)).unwrap();

    // Drift: someone deleted one of the links.
    fs::remove_file(root.join("etc/alternatives/tool")).unwrap();
    // Leftovers in the staging directory.
    fs::create_dir_all(root.join("var/lib/arena/tmp/leftover")).unwrap();
    fs::write(root.join("var/lib/arena/tmp/leftover/x"), b"x").unwrap();
    // A module directory with index files but no module.
    let moddir = root.join("usr/lib/modules/9.9.9-fragtoo.deadbeef");
    fs::create_dir_all(&moddir).unwrap();
    fs::write(moddir.join("modules.dep"), b"").unwrap();

    let r = sweep::sweep(&root, Some(BOOTED)).unwrap();
    assert_eq!(r.leftovers, 1);
    assert!(!root.join("var/lib/arena/tmp/leftover").exists());
    // The drifted link is back.
    assert_eq!(read_link(&root, "etc/alternatives/tool"), "../../usr/bin/tool-1");
    let a = r.triggers.alternatives.as_ref().unwrap();
    assert!(a.changed.iter().any(|l| l == "etc/alternatives/tool"));
    // The empty module directory and its index files are gone.
    assert!(r
        .removed_dirs
        .iter()
        .any(|d| d == "usr/lib/modules/9.9.9-fragtoo.deadbeef"));
    assert!(!moddir.exists());
    // The other link is still fine: applying again changes nothing.
    let r = sweep::sweep(&root, Some(BOOTED)).unwrap();
    assert_eq!(r.leftovers, 0);
    assert!(r.removed_dirs.is_empty());
    assert!(r
        .triggers
        .alternatives
        .as_ref()
        .map_or(true, |a| a.changed.is_empty()));
}
