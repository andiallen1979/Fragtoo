// SPDX-License-Identifier: GPL-2.0-or-later
//! The resolver verbs: a signed channel fixture (channels.json + index + zstd
//! shards + nades), `arena sync`, `plan`, `show`, `why`, and the refusals when
//! the chain is tampered with.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ed25519_dalek::SigningKey;
use grin::{Built, Fingerprint, Kind, Manifest, Origin, PayloadInfo, Role, UseSet};

const CHANNEL: &str = "kevin/0.0.1";
const DESIGN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BUILT_AT: &str = "2026-12-21T00:00:00Z";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> TempDir {
        let n = std::process::id();
        let p = std::env::temp_dir().join(format!("arena-resolve-{tag}-{n}"));
        let _ = fs::remove_dir_all(&p);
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

fn manifest(cp: &str, version: &str, role: Role, deps: Vec<&str>, provides: Vec<&str>) -> Manifest {
    let (_cat, pkg) = cp.split_once('/').unwrap();
    Manifest {
        atom: format!("={cp}-{version}"),
        cp: cp.to_string(),
        version: version.to_string(),
        revision: 0,
        slot: "0".to_string(),
        subslot: "0".to_string(),
        map: "fragtoo".to_string(),
        channel: CHANNEL.to_string(),
        kind: Kind::Bin,
        role: Some(role),
        origin: Origin::Release,
        loadout: Some(DESIGN.to_string()),
        patches: None,
        basis: None,
        kernel: None,
        firmware: None,
        fingerprint: Fingerprint {
            arch: "amd64".to_string(),
            march: "x86-64".to_string(),
            cflags: "-O2".to_string(),
            abi: "glibc".to_string(),
            use_flags: vec![],
            keywords: vec!["amd64".to_string()],
        },
        use_flags: UseSet {
            on: vec![],
            off: vec![],
        },
        deps: deps.into_iter().map(String::from).collect(),
        provides: provides.into_iter().map(String::from).collect(),
        conflicts: vec![],
        conffiles: vec![],
        alternatives: vec![],
        breaks: vec![],
        built: Built {
            at: BUILT_AT.to_string(),
            by: format!("test-{}", pkg),
            recipe: String::new(),
        },
        payload: PayloadInfo {
            codec: "none".to_string(),
            level: 0,
            entries: 0,
            bytes: 0,
        },
        signer: None,
    }
}

/// Pack one signed nade for `manifest` with a couple of files in its payload.
fn make_nade(dir: &Path, m: Manifest, k: &SigningKey) -> (PathBuf, String, u64) {
    let stage = dir.join(format!("stage-{}-{:?}-{}", m.cp.replace('/', "_"), m.role, m.version));
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(stage.join("usr/bin")).unwrap();
    fs::write(
        stage.join("usr/bin").join(m.cp.split('/').nth(1).unwrap()),
        format!("{} {}\n", m.cp, m.version),
    )
    .unwrap();
    let path = dir.join(format!(
        "{}-{}-{}.nade",
        m.cp.replace('/', "_"),
        m.role.unwrap().as_str(),
        m.version
    ));
    let req = grin::write::PackRequest {
        root: &stage,
        manifest: m,
        compression: grin::Compression::None,
        key: Some(k),
    };
    let sum = grin::write_file(&path, &req).unwrap();
    let len = fs::metadata(&path).unwrap().len();
    (path, grin::sign::hex(&sum.nade_id), len)
}

/// Write the site: shards (zstd JSON), index, channels.json + .sig.
/// Returns the roster, and the nade file paths by atom.
fn write_site(
    site: &Path,
    k: &SigningKey,
    entries: &[(&Manifest, &str, &Path, u64)], // manifest, nade_id, archive path and size
    roster: &[&str],
) {
    // shards by category
    let mut by_cat: std::collections::BTreeMap<String, Vec<serde_json::Value>> =
        std::collections::BTreeMap::new();
    for (m, nade_id, nade_path, nade_size) in entries {
        let cat = m.cp.split('/').next().unwrap().to_string();
        let asset = format!(
            "{}-{}-{}.nade",
            m.cp.replace('/', "_"),
            m.role.unwrap().as_str(),
            m.version
        );
        let release_dir = site.join("releases/download/rel-1");
        fs::create_dir_all(&release_dir).unwrap();
        fs::copy(nade_path, release_dir.join(&asset)).unwrap();
        by_cat.entry(cat).or_default().push(serde_json::json!({
            "atom": m.atom,
            "cp": m.cp,
            "version": m.version,
            "revision": m.revision,
            "slot": m.slot,
            "subslot": m.subslot,
            "nade_id": nade_id,
            "size": nade_size,
            "release": "rel-1",
            "asset": asset,
            "role": m.role.unwrap().as_str(),
            "deps": m.deps,
            "provides": m.provides,
            "conflicts": m.conflicts,
            "breaks": m.breaks,
        }));
    }
    fs::create_dir_all(site.join("index/kevin")).unwrap();
    let mut shards = serde_json::Map::new();
    for (cat, nades) in &by_cat {
        let count = nades.len();
        let raw = serde_json::to_vec(&serde_json::json!({
            "schema": 1,
            "channel": CHANNEL,
            "cat": cat,
            "nades": nades,
        }))
        .unwrap();
        let z = zstd::stream::encode_all(&raw[..], 3).unwrap();
        let rel = format!("index/kevin/0.0.1/{cat}.json.zst");
        let p = site.join(&rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, &z).unwrap();
        shards.insert(
            cat.clone(),
            serde_json::json!({
                "path": rel,
                "blake3": arena::channel::blake3_hex(&z),
                "count": count,
            }),
        );
    }
    let roster: Vec<&str> = roster.to_vec();
    let index = serde_json::to_vec(&serde_json::json!({
        "schema": 1,
        "channel": CHANNEL,
        "target": "kevin",
        "ver": "0.0.1",
        "generated": "2026-12-21T00:00:00Z",
        "fingerprint": {
            "arch": "amd64",
            "march": "x86-64",
            "cflags": "-O2",
            "abi": "glibc",
            "use": [],
            "keywords": ["amd64"],
        },
        "design": {"loadout": "design/kevin/0.0.1.json", "blake3": DESIGN},
        "roster": roster,
        "kit": {},
        "shards": serde_json::Value::Object(shards),
    }))
    .unwrap();
    let index_rel = "index/kevin/0.0.1.json";
    fs::write(site.join(index_rel), &index).unwrap();
    let channels = serde_json::to_vec(&serde_json::json!({
        "schema": 1,
        "signed": grin::sign::signer_name(&k.verifying_key()),
        "generated": "2026-12-21T00:00:00Z",
        "channels": {
            CHANNEL: {
                "index": index_rel,
                "blake3": arena::channel::blake3_hex(&index),
                "updated": "2026-12-21T00:00:00Z",
            }
        },
    }))
    .unwrap();
    let sig = grin::sign::sign_channels_bytes(k, &channels);
    fs::write(site.join("channels.json"), &channels).unwrap();
    fs::write(site.join("channels.json.sig"), sig).unwrap();
}

/// Rewrite the fixture's one-category shard to publish an archive as
/// separately hashed release parts, then re-sign the complete channel chain.
fn rewrite_first_entry_as_parts(site: &Path, k: &SigningKey, parts: &[(String, Vec<u8>)]) {
    let release_dir = site.join("releases/download/rel-1");
    let shard_path = site.join("index/kevin/0.0.1/app-misc.json.zst");
    let compressed = fs::read(&shard_path).unwrap();
    let raw = zstd::stream::decode_all(&compressed[..]).unwrap();
    let mut shard: serde_json::Value = serde_json::from_slice(&raw).unwrap();

    let mut descriptors = Vec::new();
    for (asset, bytes) in parts {
        fs::write(release_dir.join(asset), bytes).unwrap();
        descriptors.push(serde_json::json!({
            "asset": asset,
            "size": bytes.len() as u64,
            "blake3": arena::channel::blake3_hex(bytes),
        }));
    }
    shard["nades"][0]["parts"] = serde_json::Value::Array(descriptors);
    let shard_raw = serde_json::to_vec(&shard).unwrap();
    let shard_zstd = zstd::stream::encode_all(&shard_raw[..], 3).unwrap();
    fs::write(&shard_path, &shard_zstd).unwrap();

    let index_path = site.join("index/kevin/0.0.1.json");
    let mut index: serde_json::Value = serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
    index["shards"]["app-misc"]["blake3"] =
        serde_json::Value::String(arena::channel::blake3_hex(&shard_zstd));
    let index_bytes = serde_json::to_vec(&index).unwrap();
    fs::write(&index_path, &index_bytes).unwrap();

    let channels_path = site.join("channels.json");
    let mut channels: serde_json::Value =
        serde_json::from_slice(&fs::read(&channels_path).unwrap()).unwrap();
    channels["channels"][CHANNEL]["blake3"] =
        serde_json::Value::String(arena::channel::blake3_hex(&index_bytes));
    let channels_bytes = serde_json::to_vec(&channels).unwrap();
    let signature = grin::sign::sign_channels_bytes(k, &channels_bytes);
    fs::write(&channels_path, &channels_bytes).unwrap();
    fs::write(site.join("channels.json.sig"), signature).unwrap();
}

#[test]
fn build_atom_reassembles_verified_release_parts() {
    let td = TempDir::new("build-parts");
    let root = td.path().join("root");
    let site = td.path().join("site");
    let store = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(&store).unwrap();
    let k = key(24);

    let lib_m = manifest("app-misc/lib", "1.0", Role::Runtime, vec![], vec![]);
    let (lib_path, lib_id, lib_size) = make_nade(&store, lib_m.clone(), &k);
    write_site(&site, &k, &[(&lib_m, &lib_id, &lib_path, lib_size)], &["app-misc/lib"]);

    let archive = fs::read(&lib_path).unwrap();
    let split = archive.len() / 2;
    let parts = vec![
        ("lib.part00".to_string(), archive[..split].to_vec()),
        ("lib.part01".to_string(), archive[split..].to_vec()),
    ];
    rewrite_first_entry_as_parts(&site, &k, &parts);
    setup_root(&root, &site, &k);

    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "sync failed: {out}");
    let (ok, out) = run(&root, &["build", "app-misc/lib"]);
    assert!(ok, "multipart atom build failed: {out}");
    assert!(root.join("usr/bin/lib").is_file());
    assert!(root.join(format!("var/lib/arena/cache/nades/{lib_id}.nade")).is_file());
}

/// The client root: trusted builder key + arena.conf.
fn setup_root(root: &Path, site: &Path, k: &SigningKey) {
    fs::create_dir_all(root.join("etc/arena/trusted")).unwrap();
    fs::write(
        root.join("etc/arena/trusted/builder.pub"),
        grin::sign::hex(&k.verifying_key().to_bytes()),
    )
    .unwrap();
    fs::write(
        root.join("etc/arena/arena.conf"),
        format!("CHANNEL=\"{CHANNEL}\"\nSITE=\"{}\"\n", site.display()),
    )
    .unwrap();
}

fn run(root: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_arena"))
        .arg("--root")
        .arg(root)
        .arg("--osrelease")
        .arg("6.16.1-fragtoo.1a2b3c4d")
        .args(args)
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn sync_plan_show_why_round_trip_and_the_chain_is_checked() {
    let td = TempDir::new("chain");
    let root = td.path().join("root");
    let site = td.path().join("site");
    let store = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(&store).unwrap();
    let k = key(7);

    // Two runtime nades and one dev nade: app needs lib.
    let lib_m = manifest("app-misc/lib", "1.0", Role::Runtime, vec![], vec!["virtual/libc"]);
    let app_m = manifest("app-misc/app", "1.0", Role::Runtime, vec!["app-misc/lib>=1.0"], vec![]);
    let dev_m = manifest("app-misc/app", "1.0", Role::Dev, vec!["=app-misc/app-1.0"], vec![]);
    let (lib_path, lib_id, lib_size) = make_nade(&store, lib_m.clone(), &k);
    let (app_path, app_id, app_size) = make_nade(&store, app_m.clone(), &k);
    let (dev_path, dev_id, dev_size) = make_nade(&store, dev_m.clone(), &k);

    write_site(
        &site,
        &k,
        &[
            (&app_m, &app_id, &app_path, app_size),
            (&dev_m, &dev_id, &dev_path, dev_size),
            (&lib_m, &lib_id, &lib_path, lib_size),
        ],
        &["app-misc/app"],
    );
    setup_root(&root, &site, &k);

    // --- sync through the library and then the CLI --------------------------
    let rep = arena::channel::sync(&root, &site.display().to_string(), CHANNEL).unwrap();
    assert_eq!(rep.channel, CHANNEL);
    assert_eq!(rep.shards_total, 1);
    assert_eq!(rep.nades, 3);

    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "sync failed: {out}");
    assert!(out.contains("synced kevin/0.0.1"), "{out}");
    assert!(out.contains("3 nade(s) listed"), "{out}");
    // Second sync: shard already matches, so it is "unchanged".
    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "{out}");
    assert!(out.contains("0 fetched, 1 unchanged"), "{out}");

    // --- plan before installing: both runtime nades to install --------------
    let (ok, out) = run(&root, &["plan"]);
    assert!(ok, "plan failed: {out}");
    assert!(out.contains("install"), "{out}");
    assert!(out.contains("=app-misc/app-1.0"), "{out}");
    assert!(out.contains("=app-misc/lib-1.0"), "{out}");
    assert!(out.contains("[roster]"), "{out}");
    assert!(out.contains("app-misc/app-1.0 needs app-misc/lib>=1.0"), "{out}");
    assert!(!out.contains("dev"), "the dev nade must not be planned for install: {out}");

    // Explicit atom on the command line: only that package (and what it needs).
    let (ok, out) = run(&root, &["plan", "app-misc/lib"]);
    assert!(ok, "plan atom: {out}");
    assert!(out.contains("=app-misc/lib-1.0"), "{out}");
    assert!(out.contains("1 to change, 0 unchanged"), "{out}");
    assert!(!out.contains("=app-misc/app-1.0"), "{out}");

    // --- install both, then plan says nothing to do -------------------------
    let (ok, out) = run(&root, &["build", lib_path.to_str().unwrap()]);
    assert!(ok, "build lib failed: {out}");
    let (ok, out) = run(&root, &["build", app_path.to_str().unwrap()]);
    assert!(ok, "build app failed: {out}");

    let (ok, out) = run(&root, &["plan"]);
    assert!(ok, "plan: {out}");
    assert!(out.contains("nothing to do"), "{out}");
    assert!(out.contains("2 package(s) unchanged"), "{out}");

    // --- show: verdict + both roles from the channel ------------------------
    let (ok, out) = run(&root, &["show", "app-misc/app"]);
    assert!(ok, "show: {out}");
    assert!(out.contains("installed =app-misc/app-1.0"), "{out}");
    assert!(out.contains("verdict: signed release"), "{out}");
    assert!(out.contains("runtime nade"), "{out}");
    assert!(out.contains("dev nade"), "{out}");

    // show of a .nade file: preface + manifest, no payload needed.
    let (ok, out) = run(&root, &["show", dev_path.to_str().unwrap()]);
    assert!(ok, "show file: {out}");
    assert!(out.contains("=app-misc/app-1.0"), "{out}");
    assert!(out.contains("kind bin  role dev  origin release"), "{out}");

    // --- why: the roster, the dependency, the verdict -----------------------
    let (ok, out) = run(&root, &["why", "app-misc/lib"]);
    assert!(ok, "why: {out}");
    assert!(out.contains("signed release"), "{out}");
    assert!(out.contains("channel kevin/0.0.1: not in the roster"), "{out}");
    assert!(out.contains("because: app-misc/app-1.0 needs app-misc/lib>=1.0"), "{out}");
    assert!(out.contains("installed =app-misc/app-1.0 needs app-misc/lib>=1.0"), "{out}");

    let (ok, out) = run(&root, &["why", "app-misc/app"]);
    assert!(ok, "why: {out}");
    assert!(out.contains("in the roster"), "{out}");

    // --- tampered shard: a fresh root's sync refuses it ---------------------
    // (the first root's mirror already holds the good shard, so its sync
    // skips the fetch; a fresh root has to fetch the site's bytes)
    let shard = site.join("index/kevin/0.0.1/app-misc.json.zst");
    let mut bytes = fs::read(&shard).unwrap();
    bytes.push(0);
    fs::write(&shard, &bytes).unwrap();
    let root2 = td.path().join("root2");
    setup_root(&root2, &site, &k);
    let (ok, out) = run(&root2, &["sync"]);
    assert!(!ok, "a tampered shard must be refused: {out}");
    assert!(out.contains("does not hash"), "{out}");
    // The first root's synced mirror still loads and plans.
    let (ok, out) = run(&root, &["plan"]);
    assert!(ok, "{out}");

    // --- a different signing key is not trusted -----------------------------
    let k2 = key(9);
    write_site(&site, &k2, &[(&lib_m, &lib_id, &lib_path, lib_size)], &["app-misc/lib"]);
    let (ok, out) = run(&root, &["sync"]);
    assert!(!ok, "a channel signed by another key must be refused: {out}");
    assert!(out.contains("no trusted key"), "{out}");
}

#[test]
fn build_atom_downloads_dependency_closure_in_order_and_is_idempotent() {
    let td = TempDir::new("build-atom");
    let root = td.path().join("root");
    let site = td.path().join("site");
    let store = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(&store).unwrap();
    let k = key(21);

    let lib_m = manifest("app-misc/lib", "1.0", Role::Runtime, vec![], vec![]);
    let app_m = manifest("app-misc/app", "1.0", Role::Runtime, vec!["app-misc/lib>=1.0"], vec![]);
    let (lib_path, lib_id, lib_size) = make_nade(&store, lib_m.clone(), &k);
    let (app_path, app_id, app_size) = make_nade(&store, app_m.clone(), &k);
    write_site(
        &site,
        &k,
        &[
            (&app_m, &app_id, &app_path, app_size),
            (&lib_m, &lib_id, &lib_path, lib_size),
        ],
        &["app-misc/app"],
    );
    setup_root(&root, &site, &k);

    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "sync failed: {out}");
    let (ok, out) = run(&root, &["build", "app-misc/app"]);
    assert!(ok, "atom build failed: {out}");
    let lib_at = out.find("merged app-misc/lib").expect("lib must be merged first");
    let app_at = out.find("merged app-misc/app").expect("app must be merged");
    assert!(lib_at < app_at, "dependencies must be installed before dependents: {out}");
    assert!(root.join("usr/bin/lib").is_file());
    assert!(root.join("usr/bin/app").is_file());
    assert!(root.join(format!("var/lib/arena/cache/nades/{lib_id}.nade")).is_file());
    assert!(root.join(format!("var/lib/arena/cache/nades/{app_id}.nade")).is_file());

    let (ok, out) = run(&root, &["build", "app-misc/app"]);
    assert!(ok, "repeat atom build failed: {out}");
    assert!(out.contains("already installed =app-misc/lib-1.0"), "{out}");
    assert!(out.contains("already installed =app-misc/app-1.0"), "{out}");
    assert!(!out.contains("merged app-misc/"), "second build must be a no-op: {out}");
}

#[test]
fn build_atom_refuses_wrong_nade_id_and_manifest_before_installing() {
    let td = TempDir::new("build-verify");
    let root = td.path().join("root");
    let site = td.path().join("site");
    let store = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(&store).unwrap();
    let k = key(22);

    let lib_m = manifest("app-misc/lib", "1.0", Role::Runtime, vec![], vec![]);
    let (lib_path, lib_id, lib_size) = make_nade(&store, lib_m.clone(), &k);
    // The signed shard is internally valid but advertises a different archive id.
    let wrong_id = "0".repeat(64);
    write_site(&site, &k, &[(&lib_m, &wrong_id, &lib_path, lib_size)], &["app-misc/lib"]);
    setup_root(&root, &site, &k);
    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "{out}");
    let (ok, out) = run(&root, &["build", "app-misc/lib"]);
    assert!(!ok, "wrong nade_id must be refused: {out}");
    assert!(out.contains("differs from the signed shard"), "{out}");
    assert!(!root.join("usr/bin/lib").exists());

    // A second root advertises a valid hash but lies about the signed manifest.
    let root2 = td.path().join("root2");
    let site2 = td.path().join("site2");
    fs::create_dir_all(&root2).unwrap();
    fs::create_dir_all(&site2).unwrap();
    let advertised = manifest("app-misc/lib", "1.1", Role::Runtime, vec![], vec![]);
    write_site(&site2, &k, &[(&advertised, &lib_id, &lib_path, lib_size)], &["app-misc/lib"]);
    setup_root(&root2, &site2, &k);
    let (ok, out) = run(&root2, &["sync"]);
    assert!(ok, "{out}");
    let (ok, out) = run(&root2, &["build", "app-misc/lib"]);
    assert!(!ok, "manifest mismatch must be refused: {out}");
    assert!(out.contains("manifest atom") || out.contains("manifest version"), "{out}");
    assert!(!root2.join("usr/bin/lib").exists());
}

#[test]
fn build_atom_conflict_is_safe_and_override_is_forwarded() {
    let td = TempDir::new("build-override");
    let root = td.path().join("root");
    let site = td.path().join("site");
    let store = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(&store).unwrap();
    let k = key(23);

    let lib_m = manifest("app-misc/lib", "1.0", Role::Runtime, vec![], vec![]);
    let app_m = manifest("app-misc/app", "1.0", Role::Runtime, vec!["app-misc/lib>=1.0"], vec![]);
    let (lib_path, lib_id, lib_size) = make_nade(&store, lib_m.clone(), &k);
    let (app_path, app_id, app_size) = make_nade(&store, app_m.clone(), &k);
    write_site(
        &site,
        &k,
        &[
            (&lib_m, &lib_id, &lib_path, lib_size),
            (&app_m, &app_id, &app_path, app_size),
        ],
        &["app-misc/app"],
    );
    setup_root(&root, &site, &k);
    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "{out}");

    fs::create_dir_all(root.join("usr/bin")).unwrap();
    fs::write(root.join("usr/bin/lib"), b"local file\n").unwrap();
    let (ok, out) = run(&root, &["build", "app-misc/app"]);
    assert!(!ok, "an unowned file must conflict without --override: {out}");
    assert!(out.contains("pass --override"), "{out}");
    assert_eq!(&fs::read(root.join("usr/bin/lib")).unwrap()[..], b"local file\n");
    assert!(!root.join("usr/bin/app").exists());

    let (ok, out) = run(&root, &["build", "--override", "app-misc/app"]);
    assert!(ok, "override atom build failed: {out}");
    assert!(out.contains("merged app-misc/lib"), "{out}");
    assert!(out.contains("merged app-misc/app"), "{out}");
    assert!(out.contains("overwritten (--override)"), "{out}");
    assert_ne!(&fs::read(root.join("usr/bin/lib")).unwrap()[..], b"local file\n");
    assert!(root.join("usr/bin/app").is_file());
}

#[test]
fn plan_reports_a_replace_and_the_fingerprint_pin_is_enforced() {
    let td = TempDir::new("replace");
    let root = td.path().join("root");
    let site = td.path().join("site");
    let store = td.path().join("nades");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&site).unwrap();
    fs::create_dir_all(&store).unwrap();
    let k = key(11);

    // lib 1.0 is the channel at first.
    let lib1 = manifest("app-misc/lib", "1.0", Role::Runtime, vec![], vec![]);
    let (lib1_path, lib1_id, lib1_size) = make_nade(&store, lib1.clone(), &k);
    write_site(&site, &k, &[(&lib1, &lib1_id, &lib1_path, lib1_size)], &["app-misc/lib"]);
    setup_root(&root, &site, &k);

    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "{out}");
    let (ok, out) = run(&root, &["build", lib1_path.to_str().unwrap()]);
    assert!(ok, "{out}");
    let (ok, out) = run(&root, &["plan"]);
    assert!(ok, "{out}");
    assert!(out.contains("nothing to do"), "{out}");

    // The channel moves to 1.1: plan says replace, with the old atom.
    let lib2 = manifest("app-misc/lib", "1.1", Role::Runtime, vec![], vec![]);
    let (lib2_path, lib2_id, lib2_size) = make_nade(&store, lib2.clone(), &k);
    write_site(&site, &k, &[(&lib2, &lib2_id, &lib2_path, lib2_size)], &["app-misc/lib"]);
    let (ok, out) = run(&root, &["sync"]);
    assert!(ok, "{out}");
    let (ok, out) = run(&root, &["plan"]);
    assert!(ok, "{out}");
    assert!(out.contains("replace"), "{out}");
    assert!(out.contains("=app-misc/lib-1.1"), "{out}");
    assert!(out.contains("(was =app-misc/lib-1.0)"), "{out}");
    assert!(!out.contains("nothing to do"), "{out}");

    // A wrong FINGERPRINT pin refuses plan (and sync) instead of accepting.
    fs::write(
        root.join("etc/arena/arena.conf"),
        format!(
            "CHANNEL=\"{CHANNEL}\"\nSITE=\"{}\"\nFINGERPRINT=\"{}\"\n",
            site.display(),
            "0".repeat(64)
        ),
    )
    .unwrap();
    let (ok, out) = run(&root, &["plan"]);
    assert!(!ok, "a wrong fingerprint pin must refuse: {out}");
    assert!(out.contains("fingerprint digest"), "{out}");
    let (ok, out) = run(&root, &["sync"]);
    assert!(!ok, "{out}");
    assert!(out.contains("fingerprint digest"), "{out}");

    // The right pin: the digest the index's fingerprint hashes to (read from
    // the synced index, since plan refuses while the wrong pin is in place).
    let pin = {
        let synced = root.join("var/lib/arena/synced");
        let idx: serde_json::Value =
            serde_json::from_slice(&fs::read(synced.join("index/kevin/0.0.1.json")).unwrap())
                .unwrap();
        let fp: grin::Fingerprint = serde_json::from_value(idx["fingerprint"].clone()).unwrap();
        arena::channel::fingerprint_digest(&fp)
    };
    fs::write(
        root.join("etc/arena/arena.conf"),
        format!(
            "CHANNEL=\"{CHANNEL}\"\nSITE=\"{}\"\nFINGERPRINT=\"{pin}\"\n",
            site.display()
        ),
    )
    .unwrap();
    let (ok, out) = run(&root, &["plan"]);
    assert!(ok, "the right pin must be accepted: {out}");
    assert!(out.contains("(pinned by arena.conf)"), "{out}");
}
