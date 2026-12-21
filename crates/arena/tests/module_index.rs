// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests for the `module-index` trigger against synthetic kernel modules.
//!
//! The modules are hand-built ELF64 little-endian files with a `.modinfo` section
//! (NUL-separated `key=value` strings) and an optional `__ksymtab_strings` section
//! (NUL-terminated exported symbol names) — the two sections the index is built from.

use arena::module_index::{self, Unresolved};
use arena::Error;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

const KVER: &str = "6.16.1-fragtoo.1a2b3c4d";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("arena-test-{}-{}-{}", std::process::id(), tag, n));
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

/// Minimal ELF64 little-endian relocatable object with the given sections and a
/// `.shstrtab` of its own; section 0 is the null section, section 1 `.shstrtab`.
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
    out[4] = 2; // ELFCLASS64
    out[5] = 1; // ELFDATA2LSB
    out[6] = 1;
    w16(&mut out, 16, 1); // ET_REL
    w16(&mut out, 18, 0x3e); // EM_X86_64
    w32(&mut out, 20, 1);
    w64(&mut out, 40, shoff);
    w16(&mut out, 52, 64);
    w16(&mut out, 58, 64);
    w16(&mut out, 60, shnum as u16);
    w16(&mut out, 62, 1);
    out
}

/// A kernel module ELF: `.modinfo` always; `__ksymtab_strings` only when symbols
/// are given (an exporting module).
fn module_elf(modinfo: &[&str], symbols: Option<&[&str]>) -> Vec<u8> {
    let mut mi = Vec::new();
    for e in modinfo {
        mi.extend_from_slice(e.as_bytes());
        mi.push(0);
    }
    let sym: Option<Vec<u8>> = symbols.map(|ss| {
        let mut v = Vec::new();
        for s in ss {
            v.extend_from_slice(s.as_bytes());
            v.push(0);
        }
        v
    });
    let mut secs: Vec<(&str, &[u8])> = vec![(".modinfo", &mi[..])];
    if let Some(s) = &sym {
        secs.push(("__ksymtab_strings", &s[..]));
    }
    elf(&secs)
}

/// Write one module file (`zst` wraps the ELF in a zstd frame, the `.ko.zst` form).
fn put(root: &Path, rel: &str, elf: &[u8], zst: bool) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    if zst {
        fs::write(&path, zstd::stream::encode_all(elf, 1).unwrap()).unwrap();
    } else {
        fs::write(&path, elf).unwrap();
    }
}

fn vermagic() -> String {
    format!("vermagic={KVER} SMP preempt mod_unload modversions ")
}

/// The synthetic tree the main test indexes:
///
/// - in-tree (`kernel/fs`): `mbcache` ← `jbd2` ← `ext4`, all `*.ko.zst`
/// - out-of-tree: `extra/zfs.ko` (depends=jbd2), `extra/snd-hda-intel.ko.zst`
/// - `modules.order` lists the three in-tree modules (as uncompressed `.ko` paths)
/// - `build` is a symlink to a directory holding a stray module: never followed
fn build_tree(k: &Path, outside: &Path) {
    let ver = vermagic();
    let v = ver.as_str();

    put(
        k,
        "kernel/fs/mbcache.ko.zst",
        &module_elf(&[v, "license=GPL", "description=mbcache"], None),
        true,
    );
    put(
        k,
        "kernel/fs/jbd2.ko.zst",
        &module_elf(
            &[v, "depends=mbcache", "license=GPL"],
            Some(&["jbd2_journal_init_inode", "jbd2_journal_commit_transaction"]),
        ),
        true,
    );
    put(
        k,
        "kernel/fs/ext4.ko.zst",
        &module_elf(&[v, "depends=jbd2,mbcache", "alias=fs-ext4"], None),
        true,
    );
    put(
        k,
        "extra/zfs.ko",
        &module_elf(
            &[v, "depends=jbd2", "alias=fs-zfs", "softdep=pre: zfs_core"],
            Some(&["zfs_open"]),
        ),
        false,
    );
    put(
        k,
        "extra/snd-hda-intel.ko.zst",
        &module_elf(&[v, "alias=pci:v00008086d*sv*sd*bc04i*"], None),
        true,
    );

    fs::write(
        k.join("modules.order"),
        "kernel/fs/jbd2.ko\nkernel/fs/mbcache.ko\nkernel/fs/ext4.ko\n",
    )
    .unwrap();
    fs::write(k.join("modules.builtin"), "kernel/drivers/foo/bar.ko\n").unwrap();
    fs::write(k.join("notes.txt"), "not a module\n").unwrap();

    // A stray module reachable only through a symlink.
    fs::create_dir_all(outside).unwrap();
    fs::write(outside.join("stray.ko"), module_elf(&[v], None)).unwrap();
    symlink(outside, k.join("build")).unwrap();
    // A symlink that looks like a module: skipped, not followed.
    symlink(k.join("extra/zfs.ko"), k.join("extra/alias.ko")).unwrap();
}

#[test]
fn index_of_a_synthetic_kernel_tree() {
    let td = TempDir::new("tree");
    let k = td.path().join("lib/modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    build_tree(&k, &td.path().join("outside"));

    let built = module_index::build(&k).unwrap();
    assert_eq!(built.modules, 5);
    assert!(built.unresolved.is_empty(), "{:?}", built.unresolved);

    // modules.order first (jbd2, mbcache, ext4), then the rest by path.
    // Each line: closure of depends=, dependencies before dependents.
    assert_eq!(
        built.dep,
        concat!(
            "kernel/fs/jbd2.ko.zst: kernel/fs/mbcache.ko.zst\n",
            "kernel/fs/mbcache.ko.zst:\n",
            "kernel/fs/ext4.ko.zst: kernel/fs/mbcache.ko.zst kernel/fs/jbd2.ko.zst\n",
            "extra/snd-hda-intel.ko.zst:\n",
            "extra/zfs.ko: kernel/fs/mbcache.ko.zst kernel/fs/jbd2.ko.zst\n",
        )
    );
    assert_eq!(
        built.alias,
        concat!(
            "# Aliases extracted from modules themselves.\n",
            "alias fs-ext4 ext4\n",
            "alias pci:v00008086d*sv*sd*bc04i* snd_hda_intel\n",
            "alias fs-zfs zfs\n",
        )
    );
    assert_eq!(
        built.softdep,
        concat!(
            "# Soft dependencies extracted from modules themselves.\n",
            "softdep zfs pre: zfs_core\n",
        )
    );
    assert_eq!(
        built.symbols,
        concat!(
            "# Aliases for symbols, used by symbol_request().\n",
            "alias symbol:jbd2_journal_init_inode jbd2\n",
            "alias symbol:jbd2_journal_commit_transaction jbd2\n",
            "alias symbol:zfs_open zfs\n",
        )
    );

    // The parsed records, in index order.
    let mods = module_index::load_modules(&k).unwrap();
    let names: Vec<&str> = mods.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["jbd2", "mbcache", "ext4", "snd_hda_intel", "zfs"]);
    assert_eq!(mods[0].path, "kernel/fs/jbd2.ko.zst");
    assert_eq!(mods[0].depends, ["mbcache"]);
    assert_eq!(mods[2].depends, ["jbd2", "mbcache"]);
    assert_eq!(mods[2].aliases, ["fs-ext4"]);
    assert_eq!(mods[4].path, "extra/zfs.ko");
    assert_eq!(mods[4].softdeps, ["pre: zfs_core"]);
    assert_eq!(mods[4].symbols, ["zfs_open"]);
    assert_eq!(
        mods[0].vermagic.as_deref(),
        Some(format!("{KVER} SMP preempt mod_unload modversions").as_str())
    );
    // the symlinked alias.ko and the build/ symlink were skipped
    assert!(mods.iter().all(|m| m.name != "alias" && m.name != "stray"));
}

#[test]
fn rewrite_writes_the_four_files_atomically_and_is_idempotent() {
    let td = TempDir::new("rewrite");
    let k = td.path().join("lib/modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    build_tree(&k, &td.path().join("outside"));

    // stale index files are replaced
    fs::write(k.join("modules.dep"), "stale\n").unwrap();
    fs::write(k.join("modules.symbols"), "stale\n").unwrap();

    let rep = module_index::rewrite(&k).unwrap();
    assert_eq!(rep.modules, 5);
    assert!(rep.unresolved.is_empty());

    let built = module_index::build(&k).unwrap();
    for (name, text) in [
        (module_index::DEP_FILE, &built.dep),
        (module_index::ALIAS_FILE, &built.alias),
        (module_index::SOFTDEP_FILE, &built.softdep),
        (module_index::SYMBOLS_FILE, &built.symbols),
    ] {
        assert_eq!(&fs::read_to_string(k.join(name)).unwrap(), text, "{name}");
    }

    // nothing else was touched, and no temp files are left behind
    assert_eq!(
        fs::read_to_string(k.join("modules.builtin")).unwrap(),
        "kernel/drivers/foo/bar.ko\n"
    );
    assert!(k.join("modules.order").exists());
    for ent in fs::read_dir(&k).unwrap() {
        let n = ent.unwrap().file_name().into_string().unwrap();
        assert!(!n.starts_with('.'), "leftover temp file {n}");
    }

    // running it again produces the same bytes
    let before: Vec<String> = module_index::INDEX_FILES
        .iter()
        .map(|n| fs::read_to_string(k.join(n)).unwrap())
        .collect();
    module_index::rewrite(&k).unwrap();
    let after: Vec<String> = module_index::INDEX_FILES
        .iter()
        .map(|n| fs::read_to_string(k.join(n)).unwrap())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn a_missing_dependency_is_reported_and_skipped_not_fatal() {
    let td = TempDir::new("unres");
    let k = td.path().join("modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    let ver = vermagic();
    let v = ver.as_str();

    // foo depends on bar (present) and baz (absent); qux depends on foo.
    put(&k, "kernel/bar.ko", &module_elf(&[v], None), false);
    put(
        &k,
        "kernel/foo.ko",
        &module_elf(&[v, "depends=bar,baz"], None),
        false,
    );
    put(
        &k,
        "kernel/qux.ko",
        &module_elf(&[v, "depends=foo"], None),
        false,
    );

    let built = module_index::build(&k).unwrap();
    // sorted by path (no modules.order): bar, foo, qux
    assert_eq!(
        built.dep,
        concat!(
            "kernel/bar.ko:\n",
            "kernel/foo.ko: kernel/bar.ko\n",
            "kernel/qux.ko: kernel/bar.ko kernel/foo.ko\n",
        )
    );
    // listed once even though the closure of both foo and qux meets the missing name
    assert_eq!(
        built.unresolved,
        vec![Unresolved {
            module: "foo".into(),
            dependency: "baz".into()
        }]
    );

    let rep = module_index::rewrite(&k).unwrap();
    assert_eq!(rep.modules, 3);
    assert_eq!(rep.unresolved, built.unresolved);
    assert_eq!(fs::read_to_string(k.join("modules.dep")).unwrap(), built.dep);
}

#[test]
fn dependency_cycles_terminate_and_a_module_never_lists_itself() {
    let td = TempDir::new("cycle");
    let k = td.path().join("modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    let ver = vermagic();
    let v = ver.as_str();

    put(&k, "kernel/a.ko", &module_elf(&[v, "depends=b"], None), false);
    put(&k, "kernel/b.ko", &module_elf(&[v, "depends=a"], None), false);

    let built = module_index::build(&k).unwrap();
    assert_eq!(
        built.dep,
        "kernel/a.ko: kernel/b.ko\nkernel/b.ko: kernel/a.ko\n"
    );
}

#[test]
fn duplicate_module_names_are_refused() {
    let td = TempDir::new("dup");
    let k = td.path().join("modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    let ver = vermagic();
    let v = ver.as_str();

    put(&k, "extra/foo.ko", &module_elf(&[v], None), false);
    put(&k, "kernel/foo.ko.zst", &module_elf(&[v], None), true);
    // a dash and an underscore name the same module
    put(&k, "extra/snd-hda-intel.ko", &module_elf(&[v], None), false);
    put(&k, "kernel/snd_hda_intel.ko", &module_elf(&[v], None), false);

    let e = module_index::build(&k).unwrap_err();
    match &e {
        Error::Duplicate { name, first, second } => {
            assert_eq!(name, "foo");
            assert_eq!(first, "extra/foo.ko");
            assert_eq!(second, "kernel/foo.ko.zst");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert!(e.to_string().contains("duplicate module name foo"));
}

#[test]
fn a_bad_module_is_an_error_naming_the_file() {
    let td = TempDir::new("bad");
    let k = td.path().join("modules").join(KVER);
    fs::create_dir_all(&k).unwrap();

    // not an ELF at all (long enough that it is not the "too short" check)
    fs::write(k.join("junk.ko"), vec![b'x'; 100]).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(matches!(&e, Error::Module { path, .. } if path == "junk.ko"), "{e}");
    assert!(e.to_string().contains("not an ELF file"));
    fs::remove_file(k.join("junk.ko")).unwrap();

    // 32-bit ELF and a big-endian ELF
    let good = module_elf(&[&vermagic()], None);
    let mut e32 = good.clone();
    e32[4] = 1;
    fs::write(k.join("m.ko"), &e32).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(e.to_string().contains("only 64-bit"), "{e}");
    let mut ebe = good.clone();
    ebe[5] = 2;
    fs::write(k.join("m.ko"), &ebe).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(e.to_string().contains("not little-endian"), "{e}");

    // an ELF without a .modinfo section
    let bare = elf(&[(".text", &[0u8; 4])]);
    fs::write(k.join("m.ko"), &bare).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(e.to_string().contains("no .modinfo section"), "{e}");

    // a truncated ELF (section header table out of bounds)
    fs::write(k.join("m.ko"), &good[..80]).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(matches!(e, Error::Module { .. }), "{e}");
    fs::remove_file(k.join("m.ko")).unwrap();

    // a .ko.zst that is not a zstd frame
    fs::write(k.join("m.ko.zst"), &good).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(matches!(&e, Error::Module { path, .. } if path == "m.ko.zst"), "{e}");
    assert!(e.to_string().contains("zstd"), "{e}");
    fs::remove_file(k.join("m.ko.zst")).unwrap();

    // a .modinfo entry without '='
    fs::write(k.join("m.ko"), &module_elf(&["broken entry"], None)).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(e.to_string().contains("has no '='"), "{e}");

    // __ksymtab_strings that does not end with a NUL byte
    let mi = b"vermagic=x\0";
    let bad_syms = b"abc";
    let e_elf = elf(&[(".modinfo", mi), ("__ksymtab_strings", bad_syms)]);
    fs::write(k.join("m.ko"), &e_elf).unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(e.to_string().contains("__ksymtab_strings"), "{e}");
}

#[test]
fn only_ko_and_ko_zst_are_module_files() {
    let td = TempDir::new("ext");
    let k = td.path().join("modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    let ver = vermagic();

    // an xz-compressed module is not read: refuse with a clear error
    put(&k, "extra/foo.ko", &module_elf(&[&ver], None), false);
    fs::write(k.join("extra/foo.ko.xz"), b"\xfd7zXZ").unwrap();
    let e = module_index::build(&k).unwrap_err();
    assert!(matches!(&e, Error::Module { path, .. } if path == "extra/foo.ko.xz"), "{e}");
    assert!(e.to_string().contains("unsupported compressed module"), "{e}");

    // other files are simply not modules
    fs::remove_file(k.join("extra/foo.ko.xz")).unwrap();
    fs::write(k.join("modules.builtin"), "").unwrap();
    fs::write(k.join("modules.dep"), "").unwrap();
    fs::write(k.join("extra/README"), "notes").unwrap();
    let built = module_index::build(&k).unwrap();
    assert_eq!(built.modules, 1);
    assert_eq!(built.dep, "extra/foo.ko:\n");
}

#[test]
fn an_empty_module_directory_gives_empty_indexes() {
    let td = TempDir::new("empty");
    let k = td.path().join("modules").join(KVER);
    fs::create_dir_all(&k).unwrap();
    let rep = module_index::rewrite(&k).unwrap();
    assert_eq!(rep.modules, 0);
    assert!(rep.unresolved.is_empty());
    assert_eq!(fs::read_to_string(k.join("modules.dep")).unwrap(), "");
    assert_eq!(
        fs::read_to_string(k.join("modules.alias")).unwrap(),
        "# Aliases extracted from modules themselves.\n"
    );
    assert_eq!(
        fs::read_to_string(k.join("modules.softdep")).unwrap(),
        "# Soft dependencies extracted from modules themselves.\n"
    );
    assert_eq!(
        fs::read_to_string(k.join("modules.symbols")).unwrap(),
        "# Aliases for symbols, used by symbol_request().\n"
    );
}
