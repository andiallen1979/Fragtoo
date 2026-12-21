// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests for the active kernel link (`/usr/src/linux`) against
//! synthetic roots: headers trees under `usr/src/linux-headers-<kver>`, module
//! trees under `lib/modules/<kver>`, the override file under `var/lib/arena/`.

use arena::kernel_link::{
    self, InstalledKernel, LinkState, Source, Wanted, HEADERS_PREFIX, OVERRIDE_FILE,
};
use arena::Error;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

const A: &str = "6.16.1-fragtoo.1a2b3c4d";
const B: &str = "6.16.2-fragtoo.9f9e8d7c";
const C: &str = "6.12.7-fragtoo.00000000";

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("arena-kl-{}-{}-{}", std::process::id(), tag, n));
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

/// Install a kernel's headers tree: `usr/src/linux-headers-<kver>/` (with a file in it).
fn headers(root: &Path, kver: &str) -> PathBuf {
    let p = root.join("usr/src").join(format!("{HEADERS_PREFIX}{kver}"));
    fs::create_dir_all(p.join("include")).unwrap();
    fs::write(p.join("Makefile"), b"# headers\n").unwrap();
    p
}

/// Install a kernel's module tree: `lib/modules/<kver>/`.
fn modules(root: &Path, kver: &str) -> PathBuf {
    let p = root.join("lib/modules").join(kver);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn follows_the_booted_kernel_and_is_idempotent() {
    let td = TempDir::new("booted");
    let root = td.path();
    headers(root, A);

    // Nothing linked yet; A is the booted kernel and its headers are installed.
    let st = kernel_link::status(root, A).unwrap();
    assert_eq!(st.wanted, Wanted::Booted(A.into()));
    assert_eq!(st.link, LinkState::Absent);
    assert_eq!(
        st.kernels,
        vec![InstalledKernel {
            kver: A.into(),
            headers: true,
            modules: false,
            booted: true,
            linked: false,
        }]
    );

    let r = kernel_link::refresh(root, A).unwrap();
    assert_eq!(r.wanted, Wanted::Booted(A.into()));
    assert_eq!(r.wanted.source(), Some(Source::Booted));
    assert_eq!(r.before, LinkState::Absent);
    assert_eq!(r.after, LinkState::Linked(A.into()));
    assert!(r.changed);

    // the link is relative: linux-headers-<kver>, so it stays right under any root
    let target = fs::read_link(root.join("usr/src/linux")).unwrap();
    assert_eq!(target, PathBuf::from(format!("linux-headers-{A}")));
    assert_eq!(
        kernel_link::link_state(root).unwrap(),
        LinkState::Linked(A.into())
    );

    // second run changes nothing
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(!r.changed);
    assert_eq!(r.before, LinkState::Linked(A.into()));
    assert_eq!(r.after, LinkState::Linked(A.into()));

    // booting B moves the link to B's headers on the next refresh
    headers(root, B);
    modules(root, B);
    let r = kernel_link::refresh(root, B).unwrap();
    assert!(r.changed);
    assert_eq!(r.before, LinkState::Linked(A.into()));
    assert_eq!(r.after, LinkState::Linked(B.into()));
    assert_eq!(r.wanted, Wanted::Booted(B.into()));
    assert_eq!(
        fs::read_link(root.join("usr/src/linux")).unwrap(),
        PathBuf::from(format!("linux-headers-{B}"))
    );

    // the listing marks booted / linked / headers / modules per kernel
    let st = kernel_link::status(root, B).unwrap();
    assert_eq!(
        st.kernels,
        vec![
            InstalledKernel {
                kver: A.into(),
                headers: true,
                modules: false,
                booted: false,
                linked: false,
            },
            InstalledKernel {
                kver: B.into(),
                headers: true,
                modules: true,
                booted: true,
                linked: true,
            },
        ]
    );
}

#[test]
fn booted_kernel_without_headers_leaves_no_link() {
    let td = TempDir::new("noheaders");
    let root = td.path();

    // nothing installed at all: nothing to link, and nothing fails
    let r = kernel_link::refresh(root, C).unwrap();
    assert_eq!(r.wanted, Wanted::NoBootedHeaders(C.into()));
    assert_eq!(r.before, LinkState::Absent);
    assert_eq!(r.after, LinkState::Absent);
    assert!(!r.changed);

    // link to A existed; boot C, whose headers are not installed -> the link goes away
    headers(root, A);
    kernel_link::refresh(root, A).unwrap();
    let r = kernel_link::refresh(root, C).unwrap();
    assert!(r.changed);
    assert_eq!(r.wanted, Wanted::NoBootedHeaders(C.into()));
    assert_eq!(r.before, LinkState::Linked(A.into()));
    assert_eq!(r.after, LinkState::Absent);
    assert!(fs::symlink_metadata(root.join("usr/src/linux")).is_err());

    // and stays away
    let r = kernel_link::refresh(root, C).unwrap();
    assert!(!r.changed);
    assert_eq!(r.after, LinkState::Absent);
}

#[test]
fn override_points_at_another_kernels_headers() {
    let td = TempDir::new("override");
    let root = td.path();
    headers(root, A);
    headers(root, B);

    // recording the override does not move the link by itself
    kernel_link::set_override(root, B).unwrap();
    assert_eq!(kernel_link::override_kver(root).unwrap().as_deref(), Some(B));
    assert_eq!(kernel_link::link_state(root).unwrap(), LinkState::Absent);
    let recorded = fs::read_to_string(root.join(OVERRIDE_FILE)).unwrap();
    assert_eq!(recorded, format!("{B}\n"));

    // booted is A, the link goes to B
    let r = kernel_link::refresh(root, A).unwrap();
    assert_eq!(r.wanted, Wanted::Override(B.into()));
    assert_eq!(r.wanted.source(), Some(Source::Override));
    assert_eq!(r.after, LinkState::Linked(B.into()));
    assert!(r.changed);

    // booting B or C does not move it: the override wins
    headers(root, C);
    let r = kernel_link::refresh(root, C).unwrap();
    assert!(!r.changed);
    assert_eq!(r.after, LinkState::Linked(B.into()));

    // another override retargets
    kernel_link::set_override(root, C).unwrap();
    let r = kernel_link::refresh(root, B).unwrap();
    assert!(r.changed);
    assert_eq!(r.after, LinkState::Linked(C.into()));
    assert_eq!(r.wanted, Wanted::Override(C.into()));

    // use --booted: override gone, link follows the booted kernel (B) again
    kernel_link::clear_override(root).unwrap();
    assert_eq!(kernel_link::override_kver(root).unwrap(), None);
    let r = kernel_link::refresh(root, B).unwrap();
    assert!(r.changed);
    assert_eq!(r.wanted, Wanted::Booted(B.into()));
    assert_eq!(r.after, LinkState::Linked(B.into()));

    // clearing again is fine
    kernel_link::clear_override(root).unwrap();
}

#[test]
fn set_override_refuses_unknown_or_malformed_kvers() {
    let td = TempDir::new("baduse");
    let root = td.path();
    headers(root, A);

    // headers not installed for B
    let e = kernel_link::set_override(root, B).unwrap_err();
    assert!(matches!(e, Error::KernelLink(ref m) if m.contains("no headers installed")), "{e}");
    // no override recorded by the failed call
    assert_eq!(kernel_link::override_kver(root).unwrap(), None);
    assert!(fs::symlink_metadata(root.join(OVERRIDE_FILE)).is_err());

    // not a kernel release string
    for bad in [
        "", "6.16.1", "6.16.1-fragtoo", "../usr/src/linux-headers-6.16.1", A /* trailing slash trick */,
    ] {
        let bad = if bad == A { format!("{A}/") } else { bad.to_string() };
        let e = kernel_link::set_override(root, &bad).unwrap_err();
        assert!(matches!(e, Error::KernelLink(_)), "{bad:?}: {e}");
    }
    assert_eq!(kernel_link::override_kver(root).unwrap(), None);

    // headers dir is a plain file: counts as not installed
    fs::create_dir_all(root.join("usr/src")).unwrap();
    fs::write(root.join(format!("usr/src/{HEADERS_PREFIX}{B}")), b"not a tree").unwrap();
    assert!(kernel_link::set_override(root, B).is_err());

    // headers dir is a symlink: counts as not installed (a headers tree is installed as itself)
    fs::remove_file(root.join(format!("usr/src/{HEADERS_PREFIX}{B}"))).unwrap();
    symlink(format!("linux-headers-{A}"), root.join(format!("usr/src/{HEADERS_PREFIX}{B}"))).unwrap();
    assert!(kernel_link::set_override(root, B).is_err());
    // and plain A is still usable through the symlink-free name
    kernel_link::set_override(root, A).unwrap();
    assert_eq!(kernel_link::override_kver(root).unwrap().as_deref(), Some(A));
}

#[test]
fn stale_override_keeps_the_choice_and_removes_the_link() {
    let td = TempDir::new("stale");
    let root = td.path();
    headers(root, A);
    let b_dir = headers(root, B);
    modules(root, B);

    kernel_link::set_override(root, B).unwrap();
    kernel_link::refresh(root, A).unwrap();
    assert_eq!(kernel_link::link_state(root).unwrap(), LinkState::Linked(B.into()));

    // B's headers removed: the link is removed, the override is not silently dropped
    fs::remove_dir_all(&b_dir).unwrap();
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(r.changed);
    assert_eq!(r.wanted, Wanted::StaleOverride(B.into()));
    assert_eq!(r.before, LinkState::Linked(B.into()));
    assert_eq!(r.after, LinkState::Absent);
    assert_eq!(kernel_link::override_kver(root).unwrap().as_deref(), Some(B));

    // B's module tree alone is not enough to link to (headers is what the link names)
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(!r.changed);
    assert_eq!(r.after, LinkState::Absent);

    // reinstall B's headers: the kept override links to it again
    headers(root, B);
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(r.changed);
    assert_eq!(r.wanted, Wanted::Override(B.into()));
    assert_eq!(r.after, LinkState::Linked(B.into()));

    // dropping the override now follows the booted kernel A
    kernel_link::clear_override(root).unwrap();
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(r.changed);
    assert_eq!(r.after, LinkState::Linked(A.into()));
    assert_eq!(r.wanted, Wanted::Booted(A.into()));

    // a stale override when the booted kernel also has no headers: still stale, no link
    kernel_link::set_override(root, B).unwrap();
    fs::remove_dir_all(headers(root, B)).unwrap();
    fs::remove_dir_all(headers(root, A)).unwrap();
    let r = kernel_link::refresh(root, C).unwrap();
    assert_eq!(r.wanted, Wanted::StaleOverride(B.into()));
    assert_eq!(r.after, LinkState::Absent);
}

#[test]
fn a_non_symlink_at_the_link_path_is_never_replaced() {
    let td = TempDir::new("nosymlink");
    let root = td.path();

    // a real directory there: refresh that should create the link is an error, dir intact
    let real = root.join("usr/src/linux");
    fs::create_dir_all(real.join("drivers")).unwrap();
    headers(root, A);
    let e = kernel_link::refresh(root, A).unwrap_err();
    assert!(matches!(e, Error::KernelLink(ref m) if m.contains("not a symlink")), "{e}");
    assert!(real.join("drivers").is_dir());
    assert_eq!(kernel_link::link_state(root).unwrap(), LinkState::NotASymlink);

    // a regular file there behaves the same
    fs::remove_dir_all(&real).unwrap();
    fs::write(&real, b"mine").unwrap();
    let e = kernel_link::refresh(root, A).unwrap_err();
    assert!(matches!(e, Error::KernelLink(_)), "{e}");
    assert_eq!(fs::read(&real).unwrap(), b"mine");

    // when there is nothing to link, the non-symlink is left alone (not an error)
    let td2 = TempDir::new("nosymlink2");
    let root2 = td2.path();
    fs::create_dir_all(root2.join("usr/src/linux")).unwrap();
    let r = kernel_link::refresh(root2, C).unwrap();
    assert_eq!(r.wanted, Wanted::NoBootedHeaders(C.into()));
    assert_eq!(r.before, LinkState::NotASymlink);
    assert_eq!(r.after, LinkState::NotASymlink);
    assert!(!r.changed);
    assert!(root2.join("usr/src/linux").is_dir());
}

#[test]
fn foreign_symlinks_are_replaced_or_removed() {
    let td = TempDir::new("foreign");
    let root = td.path();
    fs::create_dir_all(root.join("usr/src")).unwrap();
    headers(root, A);
    let link = root.join("usr/src/linux");

    // absolute symlink to something else: replaced by the relative linux-headers-A
    symlink("/opt/some-kernel-tree", &link).unwrap();
    assert_eq!(
        kernel_link::link_state(root).unwrap(),
        LinkState::Other("/opt/some-kernel-tree".into())
    );
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(r.changed);
    assert_eq!(r.before, LinkState::Other("/opt/some-kernel-tree".into()));
    assert_eq!(r.after, LinkState::Linked(A.into()));
    assert_eq!(
        fs::read_link(&link).unwrap(),
        PathBuf::from(format!("linux-headers-{A}"))
    );

    // an absolute symlink to the headers tree itself is normalised to the relative form
    fs::remove_file(&link).unwrap();
    let abs = fs::canonicalize(root.join("usr/src").join(format!("linux-headers-{A}"))).unwrap();
    symlink(&abs, &link).unwrap();
    let r = kernel_link::refresh(root, A).unwrap();
    assert!(r.changed);
    assert_eq!(
        fs::read_link(&link).unwrap(),
        PathBuf::from(format!("linux-headers-{A}"))
    );

    // nothing to link: any symlink is removed, whatever it points at
    fs::remove_file(&link).unwrap();
    symlink("nowhere", &link).unwrap();
    let r = kernel_link::refresh(root, C).unwrap();
    assert!(r.changed);
    assert_eq!(r.before, LinkState::Other("nowhere".into()));
    assert_eq!(r.after, LinkState::Absent);
    assert!(fs::symlink_metadata(&link).is_err());
}

#[test]
fn listing_reads_only_real_headers_and_module_directories() {
    let td = TempDir::new("listing");
    let root = td.path();

    headers(root, B);
    modules(root, B);
    modules(root, A); // modules only: built by the kernel nade, no headers nade

    // strays that must not show up as kernels:
    fs::create_dir_all(root.join("lib/modules")).unwrap();
    fs::write(root.join("lib/modules/README"), b"not a kernel").unwrap();
    symlink(
        root.join("lib/modules").join(A),
        root.join("lib/modules").join(C),
    )
    .unwrap(); // symlinked dir, never followed
    fs::write(root.join(format!("usr/src/{HEADERS_PREFIX}6.16.9-fragtoo.deadbeef")), b"file").unwrap();
    symlink(
        root.join("usr/src").join(format!("{HEADERS_PREFIX}{B}")),
        root.join("usr/src").join(format!("{HEADERS_PREFIX}6.16.3-fragtoo.deadbeef")),
    )
    .unwrap();
    fs::write(root.join("usr/src/linux-headers-"), b"empty suffix").unwrap();
    fs::write(root.join("usr/src/other"), b"unrelated").unwrap();

    kernel_link::refresh(root, B).unwrap();
    let st = kernel_link::status(root, B).unwrap();
    assert_eq!(
        st.kernels,
        vec![
            InstalledKernel {
                kver: A.into(),
                headers: false,
                modules: true,
                booted: false,
                linked: false,
            },
            InstalledKernel {
                kver: B.into(),
                headers: true,
                modules: true,
                booted: true,
                linked: true,
            },
        ]
    );

    // everything was read under the given root only
    assert!(root.join("usr/src/linux").exists());
}

#[test]
fn a_malformed_override_file_is_an_error_not_a_guess() {
    let td = TempDir::new("badfile");
    let root = td.path();
    headers(root, A);
    let p = root.join(OVERRIDE_FILE);
    fs::create_dir_all(p.parent().unwrap()).unwrap();

    for bad in ["", "\n", "6.16.1\n", &format!("{A} extra\n")[..], &format!("{A}\n{B}\n")[..]] {
        fs::write(&p, bad).unwrap();
        let e = kernel_link::override_kver(root).unwrap_err();
        assert!(matches!(e, Error::KernelLink(_)), "{bad:?}: {e}");
        // and refresh / status refuse to act on it
        assert!(kernel_link::refresh(root, A).is_err());
        assert!(kernel_link::status(root, A).is_err());
        assert!(fs::symlink_metadata(root.join("usr/src/linux")).is_err());
    }

    // a well-formed file without the newline is still one kver
    fs::write(&p, A).unwrap();
    assert_eq!(kernel_link::override_kver(root).unwrap().as_deref(), Some(A));
    let r = kernel_link::refresh(root, C).unwrap();
    assert_eq!(r.after, LinkState::Linked(A.into()));
}

#[test]
fn booted_name_must_be_a_plain_name() {
    let td = TempDir::new("bootedname");
    let root = td.path();
    for bad in ["", "..", "a/b", "6.16.1 fragtoo", "6.16.1\n"] {
        let e = kernel_link::refresh(root, bad).unwrap_err();
        assert!(matches!(e, Error::KernelLink(_)), "{bad:?}: {e}");
    }
    assert_eq!(kernel_link::link_state(root).unwrap(), LinkState::Absent);
}
