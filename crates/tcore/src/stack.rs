// SPDX-License-Identifier: GPL-2.0-or-later
//! The target stack: one directory per target under the stack root, each a
//! config layer (make.conf, package.*, kernel/config.d, repos.conf, a kept
//! local ebuild repository, world). `HOST` is reserved and always means the
//! live host config, never a directory in the stack.

use crate::makeconf;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_ROOT: &str = "/var/lib/targets";
pub const HOST_NAME: &str = "HOST";

/// Command words that can never be a target name.
const RESERVED: &[&str] = &["list", "new", "show", "render", "help", "version"];

pub fn is_host_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("host")
}

pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("invalid target name: {name:?}"));
    }
    let b = name.as_bytes();
    if !(b[0].is_ascii_alphanumeric() || b[0] == b'_') {
        return Err(format!(
            "invalid target name {name:?}: start with a letter, digit or _"
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "invalid target name {name:?}: allowed a-z A-Z 0-9 _ - ."
        ));
    }
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(name)) {
        return Err(format!("{name:?} is a tcfg command word, not a target name"));
    }
    Ok(())
}

pub fn validate_ver(ver: &str) -> Result<(), String> {
    if ver.is_empty() || ver.len() > 64 {
        return Err(format!("invalid VER: {ver:?}"));
    }
    if !ver
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "invalid VER {ver:?}: allowed a-z A-Z 0-9 . _ -"
        ));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Target {
    pub name: String,
    pub is_host: bool,
    /// Config layer dir (bind source for /etc/portage inside a build chroot).
    pub dir: PathBuf,
    pub kernel_dir: PathBuf,
    pub make_conf: PathBuf,
}

impl Target {
    pub fn kernel_config_dir(&self) -> &Path {
        &self.kernel_dir
    }
    /// The kept local ebuild repository (None for HOST).
    pub fn local_repo(&self) -> Option<PathBuf> {
        if self.is_host {
            None
        } else {
            Some(self.dir.join("repo"))
        }
    }
}

#[derive(Debug, Clone)]
pub struct Listing {
    pub name: String,
    pub target_var: Option<String>,
    pub ver: Option<String>,
    pub entries: usize,
    pub ebuilds: usize,
}

#[derive(Debug, Clone)]
pub struct Stack {
    pub root: PathBuf,
    pub host_portage: PathBuf,
    pub host_kernel: PathBuf,
}

impl Stack {
    /// Stack root from `root`, else `TCFG_ROOT`, else /var/lib/targets.
    /// Host paths from `TCFG_HOST_PORTAGE` / `TCFG_HOST_KERNEL` if set.
    pub fn new(root: Option<PathBuf>) -> Stack {
        let root = root
            .or_else(|| env::var_os("TCFG_ROOT").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(DEFAULT_ROOT));
        let host_portage = env::var_os("TCFG_HOST_PORTAGE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/etc/portage"));
        let host_kernel = env::var_os("TCFG_HOST_KERNEL")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/etc/kernel/config.d"));
        Stack {
            root,
            host_portage,
            host_kernel,
        }
    }

    pub fn host_target(&self) -> Target {
        Target {
            name: HOST_NAME.to_string(),
            is_host: true,
            dir: self.host_portage.clone(),
            kernel_dir: self.host_kernel.clone(),
            make_conf: self.host_portage.join("make.conf"),
        }
    }

    /// Resolve a target name (`HOST` or a directory in the stack).
    pub fn resolve(&self, name: &str) -> Result<Target, String> {
        if is_host_name(name) {
            return Ok(self.host_target());
        }
        validate_name(name)?;
        let dir = self.root.join(name);
        if !dir.is_dir() {
            return Err(format!(
                "no such target: {name} (stack: {})",
                self.root.display()
            ));
        }
        Ok(Target {
            name: name.to_string(),
            is_host: false,
            kernel_dir: dir.join("kernel").join("config.d"),
            make_conf: dir.join("make.conf"),
            dir,
        })
    }

    /// Targets in the stack (never HOST, never reserved/hidden names).
    pub fn list(&self) -> Vec<Listing> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(&self.root) else {
            return out;
        };
        let mut names: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .collect();
        names.sort();
        for name in names {
            if is_host_name(&name) || validate_name(&name).is_err() {
                continue;
            }
            let dir = self.root.join(&name);
            if !dir.is_dir() {
                continue;
            }
            let vars = makeconf::read_vars(&dir.join("make.conf"));
            let (entries, _) = crate::entries::read_all(&dir);
            out.push(Listing {
                target_var: makeconf::get(&vars, "TARGET").map(str::to_string),
                ver: makeconf::get(&vars, "VER").map(str::to_string),
                entries: entries.len(),
                ebuilds: count_ebuilds(&dir.join("repo")),
                name,
            });
        }
        out
    }

    /// Create a new target layer with its make.conf, repos.conf and the kept
    /// local ebuild repository skeleton.
    pub fn create(&self, name: &str, ver: &str) -> Result<Target, String> {
        if is_host_name(name) {
            return Err(
                "HOST is reserved for the live host config; it is never a target in the stack"
                    .into(),
            );
        }
        validate_name(name)?;
        validate_ver(ver)?;
        let dir = self.root.join(name);
        if dir.exists() {
            return Err(format!("target already exists: {}", dir.display()));
        }
        for sub in [
            "package.use",
            "package.accept_keywords",
            "package.mask",
            "package.unmask",
            "package.license",
            "package.env",
            "package.accept_restrict",
            "package.properties",
            "package.accept_properties",
            "env",
            "patches",
            "kernel/config.d",
            "repos.conf",
            "repo/metadata",
            "repo/profiles",
        ] {
            fs::create_dir_all(dir.join(sub))
                .map_err(|e| format!("{}: {e}", dir.join(sub).display()))?;
        }
        fs::write(dir.join("make.conf"), makeconf::default_make_conf(name, ver))
            .map_err(|e| format!("{}: {e}", dir.join("make.conf").display()))?;

        // Shared main repo (bound read-only into a build chroot) and the
        // target's own kept overlay.
        fs::write(
            dir.join("repos.conf/00-gentoo.conf"),
            "[DEFAULT]\nmain-repo = gentoo\n\n[gentoo]\nlocation = /var/db/repos/gentoo\nauto-sync = no\n",
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            dir.join("repos.conf/local.conf"),
            "[local]\nlocation = /var/db/repos/local\nauto-sync = no\nmasters = gentoo\n",
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            dir.join("repo/metadata/layout.conf"),
            "masters = gentoo\nthin-manifests = true\n",
        )
        .map_err(|e| e.to_string())?;
        fs::write(dir.join("repo/profiles/repo_name"), "local\n").map_err(|e| e.to_string())?;
        fs::write(
            dir.join("repo/README"),
            "Local ebuild repository for this target.\n\
             Drop ebuilds under <category>/<pkg>/<pkg>-<ver>.ebuild; it is bound to\n\
             /var/db/repos/local inside the build chroot and is kept between runs.\n",
        )
        .map_err(|e| e.to_string())?;
        fs::write(dir.join("world"), "").map_err(|e| e.to_string())?;

        Ok(Target {
            name: name.to_string(),
            is_host: false,
            kernel_dir: dir.join("kernel").join("config.d"),
            make_conf: dir.join("make.conf"),
            dir,
        })
    }
}

/// Number of ebuilds under `<repo>/<cat>/<pkg>/*.ebuild`.
pub fn count_ebuilds(repo: &Path) -> usize {
    let Ok(cats) = fs::read_dir(repo) else {
        return 0;
    };
    let mut n = 0;
    for cat in cats.filter_map(|e| e.ok()) {
        let cname = cat.file_name();
        let cname = cname.to_string_lossy();
        if cname.starts_with('.') || cname == "metadata" || cname == "profiles" {
            continue;
        }
        if !cat.path().is_dir() {
            continue;
        }
        let Ok(pkgs) = fs::read_dir(cat.path()) else {
            continue;
        };
        for pkg in pkgs.filter_map(|e| e.ok()) {
            let Ok(files) = fs::read_dir(pkg.path()) else {
                continue;
            };
            for f in files.filter_map(|e| e.ok()) {
                if f.path().is_file()
                    && f.file_name().to_string_lossy().ends_with(".ebuild")
                {
                    n += 1;
                }
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = env::temp_dir().join(format!(
            "tcore-stack-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn new_target_creates_layout_and_overlay() {
        let root = tmp("new");
        let stack = Stack {
            root: root.clone(),
            host_portage: root.join("_host/etc/portage"),
            host_kernel: root.join("_host/etc/kernel/config.d"),
        };
        let t = stack.create("kevin", "0.0.1").unwrap();
        for p in [
            "make.conf",
            "package.use",
            "package.accept_keywords",
            "package.mask",
            "package.unmask",
            "package.license",
            "package.env",
            "package.accept_restrict",
            "package.properties",
            "package.accept_properties",
            "env",
            "patches",
            "kernel/config.d",
            "repos.conf/00-gentoo.conf",
            "repos.conf/local.conf",
            "repo/metadata/layout.conf",
            "repo/profiles/repo_name",
            "world",
        ] {
            assert!(t.dir.join(p).exists(), "missing {p}");
        }
        let vars = makeconf::read_vars(&t.make_conf);
        assert_eq!(makeconf::get(&vars, "TARGET"), Some("kevin"));
        assert_eq!(makeconf::get(&vars, "VER"), Some("0.0.1"));
        assert_eq!(
            makeconf::get(&vars, "PKGDIR"),
            Some("/var/cache/binpkgs/kevin/0.0.1")
        );
        let local = fs::read_to_string(t.dir.join("repos.conf/local.conf")).unwrap();
        assert!(local.contains("location = /var/db/repos/local"));
        assert!(local.contains("masters = gentoo"));
        let lyt = fs::read_to_string(t.dir.join("repo/metadata/layout.conf")).unwrap();
        assert!(lyt.contains("masters = gentoo"));
        let l = stack.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].ver.as_deref(), Some("0.0.1"));
        // ebuild count picks up a dropped local ebuild
        let e = t.dir.join("repo/app-misc/hello/hello-1.0.ebuild");
        fs::create_dir_all(e.parent().unwrap()).unwrap();
        fs::write(&e, "EAPI=8\n").unwrap();
        assert_eq!(count_ebuilds(&t.dir.join("repo")), 1);
        assert_eq!(stack.list()[0].ebuilds, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn host_is_reserved_and_never_a_stack_dir() {
        let root = tmp("host");
        let stack = Stack {
            root: root.clone(),
            host_portage: root.join("_host/etc/portage"),
            host_kernel: root.join("_host/etc/kernel/config.d"),
        };
        assert!(stack.create("HOST", "1").is_err());
        assert!(stack.create("host", "1").is_err());
        fs::create_dir_all(root.join("host")).unwrap();
        assert!(stack.list().is_empty());
        let h = stack.resolve("HOST").unwrap();
        assert!(h.is_host);
        assert_eq!(h.dir, stack.host_portage);
        assert_eq!(h.kernel_dir, stack.host_kernel);
        // any case resolves to HOST
        assert!(stack.resolve("Host").unwrap().is_host);
        // reserved verbs refused as target names
        assert!(stack.create("list", "1").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_existing_target_only() {
        let root = tmp("resolve");
        let stack = Stack {
            root: root.clone(),
            host_portage: root.join("_host/etc/portage"),
            host_kernel: root.join("_host/etc/kernel/config.d"),
        };
        stack.create("kevin", "0.0.1").unwrap();
        let t = stack.resolve("kevin").unwrap();
        assert_eq!(t.dir, root.join("kevin"));
        assert_eq!(t.local_repo(), Some(root.join("kevin/repo")));
        assert!(stack.resolve("nobody").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
