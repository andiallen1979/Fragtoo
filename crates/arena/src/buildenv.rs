// SPDX-License-Identifier: GPL-2.0-or-later
//! Deterministic environment contract for one verified source-pak build.
//!
//! This module does not create the chroot, drop privileges, or execute recipes.
//! It only turns validated pak metadata and selected @kit paths into the exact
//! guest paths and environment that the future unprivileged runner must use.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::pak::ValidatedPak;

/// Guest-visible paths supplied by the chroot/range owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildPaths {
    /// Mount point containing the verified, extracted source pak.
    pub pak_root: PathBuf,
    /// Shared, read-only distfiles cache available inside the build chroot.
    pub distdir: PathBuf,
    /// Guest-visible bin directories keyed by the pak's declared build group.
    pub kit_bin_dirs: BTreeMap<String, PathBuf>,
}

impl Default for BuildPaths {
    fn default() -> Self {
        Self {
            pak_root: PathBuf::from("/var/cache/arena/pak"),
            distdir: PathBuf::from("/var/cache/distfiles"),
            kit_bin_dirs: BTreeMap::new(),
        }
    }
}

/// Deterministic process contract for a source build.
///
/// The executor must create these directories, set this complete environment
/// without inheriting arbitrary host variables, apply the umask, and run as
/// the unprivileged builder user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildEnvironment {
    pub cwd: PathBuf,
    pub build_dir: PathBuf,
    pub work_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub image_dir: PathBuf,
    pub home_dir: PathBuf,
    pub umask: u32,
    /// Complete environment; callers must not merge arbitrary host variables.
    pub vars: BTreeMap<String, String>,
}

/// Construct the environment from a source pak that has already passed
/// signature, envelope, descriptor, recipe, eclass, AUX and distfile validation.
pub fn from_validated_pak(
    pak: &ValidatedPak,
    paths: &BuildPaths,
) -> Result<BuildEnvironment, String> {
    if pak.manifest.kind != grin::Kind::Src {
        return Err(format!(
            "build environment requires a source pak, got kind {}",
            pak.manifest.kind
        ));
    }
    if pak.manifest.role.is_some() {
        return Err("source pak must not carry a binary role".into());
    }

    construct(
        &pak.manifest.cp,
        &pak.descriptor.recipe,
        &pak.descriptor.eapi,
        &pak.manifest.built.at,
        &pak.manifest.fingerprint.cflags,
        &pak.descriptor.build_groups,
        paths,
    )
}

fn construct(
    cp: &str,
    recipe: &str,
    eapi: &str,
    built_at: &str,
    cflags: &str,
    build_groups: &[String],
    paths: &BuildPaths,
) -> Result<BuildEnvironment, String> {
    let (category, package) = split_cp(cp)?;
    if eapi.is_empty() || !eapi.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("invalid EAPI {eapi:?}"));
    }

    let recipe_path = Path::new(recipe);
    if recipe_path.is_absolute()
        || recipe_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("unsafe pak recipe path {recipe:?}"));
    }
    let parts: Vec<&str> = recipe.split('/').collect();
    if parts.len() != 4
        || parts.iter().any(|part| part.is_empty())
        || parts[0] != "repo"
        || parts[1] != category
        || parts[2] != package
        || !parts[3].starts_with(&format!("{package}-"))
        || !parts[3].ends_with(".ebuild")
    {
        return Err(format!(
            "recipe path {recipe:?} does not match package identity {cp:?}"
        ));
    }

    let built = time::OffsetDateTime::parse(
        built_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|error| format!("built.at {built_at:?} is not RFC 3339: {error}"))?;
    let source_date_epoch = built.unix_timestamp();
    if source_date_epoch < 0 {
        return Err(format!("built.at {built_at:?} predates the Unix epoch"));
    }

    validate_absolute_guest_path(&paths.pak_root, "pak root")?;
    validate_absolute_guest_path(&paths.distdir, "distdir")?;

    let build_dir = PathBuf::from("/build").join(category).join(package);
    let work_dir = build_dir.join("work");
    let temp_dir = build_dir.join("temp");
    let image_dir = build_dir.join("image");
    let home_dir = PathBuf::from("/build/home");

    let ebuild = paths.pak_root.join(recipe_path);
    let files_dir = paths
        .pak_root
        .join("repo")
        .join(category)
        .join(package)
        .join("files");
    let eclass_dir = paths.pak_root.join("repo/eclass");

    let standard_path = [
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
        "/sbin",
        "/bin",
    ];
    let mut path_entries = Vec::<String>::new();
    for group in build_groups {
        let bin = paths.kit_bin_dirs.get(group).ok_or_else(|| {
            format!(
                "source pak requires build group {group:?}, but no @kit bin directory was supplied"
            )
        })?;
        validate_absolute_guest_path(bin, &format!("@kit group {group:?} bin directory"))?;
        let value = bin.to_string_lossy().into_owned();
        if !path_entries.contains(&value) {
            path_entries.push(value);
        }
    }
    for entry in standard_path {
        if !path_entries.iter().any(|existing| existing == entry) {
            path_entries.push(entry.to_string());
        }
    }

    let mut flags = cflags.trim().to_string();
    for flag in [
        "-ffile-prefix-map=/build=.",
        "-fdebug-prefix-map=/build=.",
        "-fmacro-prefix-map=/build=.",
    ] {
        if !flags.is_empty() {
            flags.push(' ');
        }
        flags.push_str(flag);
    }

    let mut vars = BTreeMap::new();
    vars.insert("USER".into(), "root".into());
    vars.insert("LOGNAME".into(), "root".into());
    vars.insert("HOME".into(), home_dir.to_string_lossy().into_owned());
    vars.insert("SHELL".into(), "/bin/bash".into());
    vars.insert("LANG".into(), "C".into());
    vars.insert("LC_ALL".into(), "C".into());
    vars.insert("TZ".into(), "UTC".into());
    vars.insert("SOURCE_DATE_EPOCH".into(), source_date_epoch.to_string());
    vars.insert("PATH".into(), path_entries.join(":"));
    vars.insert("CFLAGS".into(), flags);
    vars.insert("PAKDIR".into(), paths.pak_root.to_string_lossy().into_owned());
    vars.insert("EBUILD".into(), ebuild.to_string_lossy().into_owned());
    vars.insert("EAPI".into(), eapi.to_string());
    vars.insert("DISTDIR".into(), paths.distdir.to_string_lossy().into_owned());
    vars.insert("FILESDIR".into(), files_dir.to_string_lossy().into_owned());
    vars.insert("ECLASSDIR".into(), eclass_dir.to_string_lossy().into_owned());
    vars.insert("WORKDIR".into(), work_dir.to_string_lossy().into_owned());
    vars.insert("T".into(), temp_dir.to_string_lossy().into_owned());
    vars.insert("D".into(), image_dir.to_string_lossy().into_owned());
    vars.insert("ED".into(), image_dir.to_string_lossy().into_owned());
    vars.insert("TMPDIR".into(), temp_dir.to_string_lossy().into_owned());
    vars.insert("TEMP".into(), temp_dir.to_string_lossy().into_owned());
    vars.insert("TMP".into(), temp_dir.to_string_lossy().into_owned());
    vars.insert("PORTAGE_TMPDIR".into(), temp_dir.to_string_lossy().into_owned());
    vars.insert("PWD".into(), build_dir.to_string_lossy().into_owned());

    Ok(BuildEnvironment {
        cwd: build_dir.clone(),
        build_dir,
        work_dir,
        temp_dir,
        image_dir,
        home_dir,
        umask: 0o022,
        vars,
    })
}

fn split_cp(cp: &str) -> Result<(&str, &str), String> {
    let mut parts = cp.split('/');
    let category = parts.next().unwrap_or("");
    let package = parts.next().unwrap_or("");
    if parts.next().is_some()
        || !valid_component(category)
        || !valid_component(package)
    {
        return Err(format!("invalid package identity {cp:?}"));
    }
    Ok((category, package))
}

fn valid_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'+' | b'-' | b'.')
        })
        && value != "."
        && value != ".."
}

fn validate_absolute_guest_path(path: &Path, label: &str) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "{label} must be an absolute guest path: {}",
            path.display()
        ));
    }
    if path.components().any(|component| {
        matches!(
            component,
            Component::CurDir | Component::ParentDir | Component::Prefix(_)
        )
    }) {
        return Err(format!(
            "{label} contains an unsafe component: {}",
            path.display()
        ));
    }
    if path.as_os_str().to_string_lossy().contains('\0') {
        return Err(format!("{label} contains a NUL byte"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths() -> BuildPaths {
        BuildPaths {
            pak_root: PathBuf::from("/var/cache/arena/pak"),
            distdir: PathBuf::from("/var/cache/distfiles"),
            kit_bin_dirs: BTreeMap::from([
                ("c".into(), PathBuf::from("/opt/kit/c/bin")),
                ("rust".into(), PathBuf::from("/opt/kit/rust/bin")),
            ]),
        }
    }

    fn construct_test(
        groups: &[String],
        built_at: &str,
    ) -> Result<BuildEnvironment, String> {
        construct(
            "app-misc/example",
            "repo/app-misc/example/example-1.2.3.ebuild",
            "8",
            built_at,
            "-O2 -pipe",
            groups,
            &paths(),
        )
    }

    #[test]
    fn constructs_fixed_environment_and_preserves_kit_order() {
        let groups = vec!["rust".into(), "c".into()];
        let environment = construct_test(&groups, "2024-01-01T00:00:00Z").unwrap();

        assert_eq!(environment.umask, 0o022);
        assert_eq!(environment.cwd, Path::new("/build/app-misc/example"));
        assert_eq!(environment.work_dir, Path::new("/build/app-misc/example/work"));
        assert_eq!(environment.temp_dir, Path::new("/build/app-misc/example/temp"));
        assert_eq!(environment.image_dir, Path::new("/build/app-misc/example/image"));
        assert_eq!(environment.vars["USER"], "root");
        assert_eq!(environment.vars["LOGNAME"], "root");
        assert_eq!(environment.vars["HOME"], "/build/home");
        assert_eq!(environment.vars["SHELL"], "/bin/bash");
        assert_eq!(environment.vars["LANG"], "C");
        assert_eq!(environment.vars["LC_ALL"], "C");
        assert_eq!(environment.vars["TZ"], "UTC");
        assert_eq!(environment.vars["SOURCE_DATE_EPOCH"], "1704067200");
        assert_eq!(
            environment.vars["PATH"],
            "/opt/kit/rust/bin:/opt/kit/c/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        );
        assert_eq!(
            environment.vars["EBUILD"],
            "/var/cache/arena/pak/repo/app-misc/example/example-1.2.3.ebuild"
        );
        assert_eq!(
            environment.vars["FILESDIR"],
            "/var/cache/arena/pak/repo/app-misc/example/files"
        );
        assert_eq!(environment.vars["DISTDIR"], "/var/cache/distfiles");
        assert!(environment.vars["CFLAGS"].contains("-O2 -pipe"));
        assert!(environment.vars["CFLAGS"].contains("-ffile-prefix-map=/build=."));
        assert!(environment.vars["CFLAGS"].contains("-fdebug-prefix-map=/build=."));
        assert!(environment.vars["CFLAGS"].contains("-fmacro-prefix-map=/build=."));
    }

    #[test]
    fn refuses_bad_or_pre_epoch_build_timestamps() {
        let groups = Vec::new();
        assert!(construct_test(&groups, "not-a-date").is_err());
        assert!(construct_test(&groups, "1969-12-31T23:59:59Z")
            .unwrap_err()
            .contains("predates the Unix epoch"));
    }

    #[test]
    fn refuses_missing_kit_groups_and_unsafe_paths() {
        let missing = vec!["llvm".into()];
        assert!(construct_test(&missing, "2024-01-01T00:00:00Z")
            .unwrap_err()
            .contains("build group"));

        let mut unsafe_paths = paths();
        unsafe_paths.kit_bin_dirs.insert(
            "c".into(),
            PathBuf::from("/opt/kit/../outside/bin"),
        );
        let result = construct(
            "app-misc/example",
            "repo/app-misc/example/example-1.2.3.ebuild",
            "8",
            "2024-01-01T00:00:00Z",
            "-O2",
            &["c".into()],
            &unsafe_paths,
        );
        assert!(result.unwrap_err().contains("unsafe component"));
    }

    #[test]
    fn rejects_recipe_and_package_path_mismatches() {
        let groups = Vec::new();
        assert!(construct(
            "app-misc/example",
            "repo/app-misc/other/example-1.2.3.ebuild",
            "8",
            "2024-01-01T00:00:00Z",
            "-O2",
            &groups,
            &paths(),
        )
        .unwrap_err()
        .contains("does not match package identity"));
        assert!(construct(
            "app-misc/../example",
            "repo/app-misc/example/example-1.2.3.ebuild",
            "8",
            "2024-01-01T00:00:00Z",
            "-O2",
            &groups,
            &paths(),
        )
        .is_err());
    }
}
