// SPDX-License-Identifier: GPL-2.0-or-later
//! Persistent, on-disk chroot ranges used for bootstrap and clean test beds.
//!
//! This first slice implements local stage3 initialization, listing, destruction
//! of the root only, and command execution in a private mount namespace.
//! The Streamable HTTP MCP server is built over these same operations.

mod srcfs;
pub mod mcp;

use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const CONFIG_NAME: &str = "range.conf";
const ROOT_NAME: &str = "root";
const OUTPUT_LIMIT: usize = 1024 * 1024;
const DEFAULT_BASE: &str = "/var/lib/ranges";

#[derive(Debug)]
pub struct RangeError(pub String);

impl std::fmt::Display for RangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RangeError {}

type Result<T> = std::result::Result<T, RangeError>;

fn err(message: impl Into<String>) -> RangeError {
    RangeError(message.into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeConfig {
    pub src: PathBuf,
    pub distfiles: PathBuf,
    pub pkgdir: PathBuf,
    pub platform: Option<String>,
    pub stage3: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeInfo {
    pub name: String,
    pub root_exists: bool,
    pub config: RangeConfig,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub duration_ms: u128,
}

pub fn default_base() -> PathBuf {
    PathBuf::from(DEFAULT_BASE)
}

pub fn validate_name(name: &str) -> Result<()> {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 64
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_'))
    {
        return Err(err(
            "range name must be 1-64 ASCII letters, digits, '-' or '_' and start with a letter or digit",
        ));
    }
    Ok(())
}

pub fn range_dir(base: &Path, name: &str) -> Result<PathBuf> {
    validate_name(name)?;
    Ok(base.join(name))
}

fn canonical_dir(path: &Path, label: &str) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .map_err(|e| err(format!("{label} {}: {e}", path.display())))?;
    if !canonical.is_dir() {
        return Err(err(format!("{label} is not a directory: {}", path.display())));
    }
    Ok(canonical)
}

fn canonical_file(path: &Path, label: &str) -> Result<PathBuf> {
    let canonical = path
        .canonicalize()
        .map_err(|e| err(format!("{label} {}: {e}", path.display())))?;
    let metadata = fs::metadata(&canonical)
        .map_err(|e| err(format!("{label} {}: {e}", canonical.display())))?;
    if !metadata.is_file() {
        return Err(err(format!("{label} is not a regular file: {}", path.display())));
    }
    Ok(canonical)
}

pub fn init(
    base: &Path,
    name: &str,
    stage3: &Path,
    src: &Path,
    distfiles: &Path,
    pkgdir: &Path,
    platform: Option<&str>,
) -> Result<PathBuf> {
    validate_name(name)?;
    if unsafe { libc::geteuid() } != 0 {
        return Err(err("range init must run as root to preserve stage3 ownership and xattrs"));
    }

    let stage3 = canonical_file(stage3, "stage3 archive")?;
    let src = canonical_dir(src, "source tree")?;
    let distfiles = canonical_dir(distfiles, "distfiles directory")?;
    let pkgdir = canonical_dir(pkgdir, "package output directory")?;

    fs::create_dir_all(base)
        .map_err(|e| err(format!("create range base {}: {e}", base.display())))?;
    let base = base
        .canonicalize()
        .map_err(|e| err(format!("resolve range base {}: {e}", base.display())))?;
    let dir = range_dir(&base, name)?;
    fs::create_dir(&dir)
        .map_err(|e| err(format!("create range {}: {e}", dir.display())))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o750))
        .map_err(|e| err(format!("set permissions on {}: {e}", dir.display())))?;
    let root = dir.join(ROOT_NAME);

    let result = (|| {
        fs::create_dir(&root)
            .map_err(|e| err(format!("create range root {}: {e}", root.display())))?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755))
            .map_err(|e| err(format!("set permissions on {}: {e}", root.display())))?;

        let output = Command::new("tar")
            .arg("--xattrs")
            .arg("--xattrs-include=*.*")
            .arg("--numeric-owner")
            .arg("-xpf")
            .arg(&stage3)
            .arg("-C")
            .arg(&root)
            .output()
            .map_err(|e| err(format!("start tar for stage3 extraction: {e}")))?;
        if !output.status.success() {
            return Err(err(format!(
                "stage3 extraction failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }

        let etc = root.join("etc");
        fs::create_dir_all(&etc)
            .map_err(|e| err(format!("create stage3 /etc: {e}")))?;
        let resolv = etc.join("resolv.conf");
        match fs::symlink_metadata(&resolv) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                return Err(err("stage3 /etc/resolv.conf is a directory"));
            }
            Ok(_) => fs::remove_file(&resolv)
                .map_err(|e| err(format!("replace stage3 /etc/resolv.conf: {e}")))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(format!("inspect stage3 /etc/resolv.conf: {e}"))),
        }
        let host_resolv = fs::read("/etc/resolv.conf")
            .map_err(|e| err(format!("read BHOST /etc/resolv.conf: {e}")))?;
        fs::write(&resolv, host_resolv)
            .map_err(|e| err(format!("write stage3 /etc/resolv.conf: {e}")))?;

        let config = RangeConfig {
            src,
            distfiles,
            pkgdir,
            platform: platform.map(str::to_string),
            stage3,
        };
        write_config(&dir.join(CONFIG_NAME), &config)?;
        Ok(root.clone())
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

pub fn list(base: &Path) -> Result<Vec<RangeInfo>> {
    let base = match base.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(err(format!("resolve range base {}: {e}", base.display()))),
    };

    let entries = fs::read_dir(&base)
        .map_err(|e| err(format!("read range base {}: {e}", base.display())))?;
    let mut ranges = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| err(format!("read range entry: {e}")))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if validate_name(&name).is_err() {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())
            .map_err(|e| err(format!("inspect range {}: {e}", entry.path().display())))?;
        if !metadata.file_type().is_dir() {
            continue;
        }
        let config_path = entry.path().join(CONFIG_NAME);
        if !config_path.is_file() {
            continue;
        }
        let config = read_config(&config_path)?;
        let root = entry.path().join(ROOT_NAME);
        let root_exists = match fs::symlink_metadata(&root) {
            Ok(metadata) => {
                if !metadata.file_type().is_dir() {
                    return Err(err(format!(
                        "range root is not a real directory: {}",
                        root.display()
                    )));
                }
                true
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(err(format!("inspect {}: {e}", root.display()))),
        };
        ranges.push(RangeInfo {
            name,
            root_exists,
            config,
        });
    }
    ranges.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(ranges)
}

/// Remove only <base>/<name>/root. The range directory and range.conf remain.
pub fn destroy(base: &Path, name: &str) -> Result<bool> {
    let base = base
        .canonicalize()
        .map_err(|e| err(format!("resolve range base {}: {e}", base.display())))?;
    let dir = range_dir(&base, name)?;
    let dir_meta = match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.file_type().is_dir() => meta,
        Ok(_) => return Err(err(format!("refusing non-directory range entry {}", dir.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(err(format!("inspect range {}: {e}", dir.display()))),
    };
    let _ = dir_meta;
    let root = dir.join(ROOT_NAME);
    match fs::symlink_metadata(&root) {
        Ok(metadata) if !metadata.file_type().is_dir() => {
            return Err(err(format!(
                "refusing to destroy non-directory range root {}",
                root.display()
            )));
        }
        Ok(_) => fs::remove_dir_all(&root)
            .map_err(|e| err(format!("destroy range root {}: {e}", root.display())))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(err(format!("inspect range root {}: {e}", root.display()))),
    }
    Ok(true)
}

pub fn exec(
    base: &Path,
    name: &str,
    argv: &[String],
    cwd: Option<&str>,
    timeout: Option<Duration>,
) -> Result<ExecResult> {
    validate_name(name)?;
    if argv.is_empty() || argv[0].is_empty() {
        return Err(err("range exec needs a command"));
    }
    if unsafe { libc::geteuid() } != 0 {
        return Err(err("range exec must run as root (mount namespace and chroot required)"));
    }

    let base = base
        .canonicalize()
        .map_err(|e| err(format!("resolve range base {}: {e}", base.display())))?;
    let dir = range_dir(&base, name)?;
    let dir_meta = fs::symlink_metadata(&dir)
        .map_err(|e| err(format!("range directory {}: {e}", dir.display())))?;
    if !dir_meta.file_type().is_dir() {
        return Err(err(format!("range entry is not a real directory: {}", dir.display())));
    }
    let root_path = dir.join(ROOT_NAME);
    let root_meta = fs::symlink_metadata(&root_path)
        .map_err(|e| err(format!("range root {}: {e}", root_path.display())))?;
    if !root_meta.file_type().is_dir() {
        return Err(err(format!(
            "range root is not a real directory: {}",
            root_path.display()
        )));
    }
    let root = root_path
        .canonicalize()
        .map_err(|e| err(format!("resolve range root {}: {e}", root_path.display())))?;
    let config = read_config(&dir.join(CONFIG_NAME))?;

    let src = canonical_dir(&config.src, "source tree")?;
    let distfiles = canonical_dir(&config.distfiles, "distfiles directory")?;
    let pkgdir = canonical_dir(&config.pkgdir, "package output directory")?;

    let guest_src = absolute_guest_path(&config.src)?;
    let guest_distfiles = absolute_guest_path(&config.distfiles)?;
    let guest_pkgdir = absolute_guest_path(&config.pkgdir)?;
    let guest_cwd = cwd.unwrap_or("/root");
    let cwd_path = absolute_guest_path(Path::new(guest_cwd))?;

    ensure_guest_dir(&root, Path::new("/proc"))?;
    ensure_guest_dir(&root, Path::new("/dev"))?;
    ensure_guest_dir(&root, Path::new("/tmp"))?;
    ensure_guest_dir(&root, Path::new("/dev/pts"))?;
    ensure_guest_dir(&root, Path::new("/root"))?;
    ensure_guest_dir(&root, Path::new("/var/cache"))?;
    ensure_guest_dir(&root, &guest_src)?;
    ensure_guest_dir(&root, &guest_distfiles)?;
    ensure_guest_dir(&root, &guest_pkgdir)?;

    let cwd_inside = root.join(cwd_path.strip_prefix("/").unwrap());
    let cwd_canonical = cwd_inside
        .canonicalize()
        .map_err(|e| err(format!("range cwd {guest_cwd}: {e}")))?;
    if !cwd_canonical.starts_with(&root) || !cwd_canonical.is_dir() {
        return Err(err(format!("range cwd is not a directory inside the root: {guest_cwd}")));
    }

    let proc_target = cstring_path(&root.join("proc"))?;
    let dev_target = cstring_path(&root.join("dev"))?;
    let tmp_target = cstring_path(&root.join("tmp"))?;
    let pts_target = cstring_path(&root.join("dev/pts"))?;
    let src_target = cstring_path(&root.join(guest_src.strip_prefix("/").unwrap()))?;
    let distfiles_target =
        cstring_path(&root.join(guest_distfiles.strip_prefix("/").unwrap()))?;
    let pkgdir_target =
        cstring_path(&root.join(guest_pkgdir.strip_prefix("/").unwrap()))?;
    let src_source = cstring_path(&src)?;
    let distfiles_source = cstring_path(&distfiles)?;
    let pkgdir_source = cstring_path(&pkgdir)?;
    let root_c = cstring_path(&root)?;
    let cwd_c = cstring_path(Path::new(guest_cwd))?;
    let slash = CString::new("/").unwrap();

    let proc_fs = CString::new("proc").unwrap();
    let devtmpfs_src = CString::new("devtmpfs").unwrap();
    let devtmpfs_fs = CString::new("devtmpfs").unwrap();
    let devpts_src = CString::new("devpts").unwrap();
    let devpts_fs = CString::new("devpts").unwrap();
    let tmpfs_src = CString::new("tmpfs").unwrap();
    let tmpfs_fs = CString::new("tmpfs").unwrap();
    let devpts_data = CString::new("newinstance,ptmxmode=0666,mode=0620").unwrap();
    let tmpfs_data = CString::new("mode=1777").unwrap();

    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env_clear()
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .env("HOME", "/root")
        .env("USER", "root")
        .env("LOGNAME", "root")
        .env("SHELL", "/bin/bash")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env("TERM", std::env::var("TERM").unwrap_or_else(|_| "dumb".into()))
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    // All CString values and the mount plan are prepared before fork. The
    // pre_exec closure only makes syscalls and returns the syscall error.
    unsafe {
        command.pre_exec(move || {
            if libc::unshare(libc::CLONE_NEWNS) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::mount(
                std::ptr::null(),
                slash.as_ptr(),
                std::ptr::null(),
                (libc::MS_REC | libc::MS_PRIVATE) as libc::c_ulong,
                std::ptr::null(),
            ) != 0 {
                return Err(io::Error::last_os_error());
            }

            if libc::mount(
                proc_fs.as_ptr(),
                proc_target.as_ptr(),
                proc_fs.as_ptr(),
                (libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC) as libc::c_ulong,
                std::ptr::null(),
            ) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::mount(
                devtmpfs_src.as_ptr(),
                dev_target.as_ptr(),
                devtmpfs_fs.as_ptr(),
                libc::MS_NOSUID as libc::c_ulong,
                std::ptr::null(),
            ) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::mkdir(pts_target.as_ptr(), 0o755) != 0
                && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
            {
                return Err(io::Error::last_os_error());
            }
            if libc::mount(
                devpts_src.as_ptr(),
                pts_target.as_ptr(),
                devpts_fs.as_ptr(),
                (libc::MS_NOSUID | libc::MS_NOEXEC) as libc::c_ulong,
                devpts_data.as_ptr() as *const libc::c_void,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::mount(
                tmpfs_src.as_ptr(),
                tmp_target.as_ptr(),
                tmpfs_fs.as_ptr(),
                (libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC) as libc::c_ulong,
                tmpfs_data.as_ptr() as *const libc::c_void,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }

            let bind_flags = (libc::MS_BIND | libc::MS_REC) as libc::c_ulong;
            if libc::mount(
                src_source.as_ptr(),
                src_target.as_ptr(),
                std::ptr::null(),
                bind_flags,
                std::ptr::null(),
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::mount(
                distfiles_source.as_ptr(),
                distfiles_target.as_ptr(),
                std::ptr::null(),
                bind_flags,
                std::ptr::null(),
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::mount(
                pkgdir_source.as_ptr(),
                pkgdir_target.as_ptr(),
                std::ptr::null(),
                bind_flags,
                std::ptr::null(),
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }

            if libc::chroot(root_c.as_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::chdir(cwd_c.as_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            libc::umask(0o022);
            Ok(())
        });
    }

    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|e| err(format!("start range command in mount namespace: {e}")))?;
    let pid = child.id() as i32;
    let stdout = child.stdout.take().ok_or_else(|| err("capture range stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| err("capture range stderr"))?;
    let out_thread = thread::spawn(move || drain_output(stdout, OUTPUT_LIMIT));
    let err_thread = thread::spawn(move || drain_output(stderr, OUTPUT_LIMIT));

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| err(format!("wait for range command: {e}")))?
        {
            break status;
        }
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            timed_out = true;
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
            let _ = child.kill();
            break child
                .wait()
                .map_err(|e| err(format!("reap timed-out range command: {e}")))?;
        }
        thread::sleep(Duration::from_millis(10));
    };

    let (stdout, stdout_truncated) = out_thread
        .join()
        .map_err(|_| err("stdout capture thread panicked"))?
        .map_err(|e| err(format!("read range stdout: {e}")))?;
    let (stderr, stderr_truncated) = err_thread
        .join()
        .map_err(|_| err("stderr capture thread panicked"))?
        .map_err(|e| err(format!("read range stderr: {e}")))?;

    Ok(ExecResult {
        exit_code: status.code(),
        timed_out,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        stdout_truncated,
        stderr_truncated,
        duration_ms: started.elapsed().as_millis(),
    })
}

fn drain_output<R: Read>(mut reader: R, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut output = Vec::with_capacity(limit.min(64 * 1024));
    let mut truncated = false;
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let remaining = limit.saturating_sub(output.len());
        let keep = remaining.min(count);
        output.extend_from_slice(&buffer[..keep]);
        if keep < count {
            truncated = true;
        }
    }
    Ok((output, truncated))
}

fn absolute_guest_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(err(format!(
            "range bind path must be absolute: {}",
            path.display()
        )));
    }
    let mut clean = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(part) => clean.push(part),
            _ => {
                return Err(err(format!(
                    "range bind path contains a non-normal component: {}",
                    path.display()
                )))
            }
        }
    }
    Ok(clean)
}

fn ensure_guest_dir(root: &Path, guest: &Path) -> Result<()> {
    let guest = absolute_guest_path(guest)?;
    let relative = guest.strip_prefix("/").unwrap();
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(err(format!("unsafe guest path {}", guest.display())));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(err(format!(
                    "guest mount path contains a symlink or non-directory: {}",
                    current.display()
                )))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current)
                    .map_err(|e| err(format!("create guest mountpoint {}: {e}", current.display())))?;
            }
            Err(e) => return Err(err(format!("inspect guest mountpoint {}: {e}", current.display()))),
        }
    }
    Ok(())
}

fn cstring_path(path: &Path) -> Result<CString> {
    CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| err(format!("path contains a NUL byte: {}", path.display())))
}

fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn unquote(value: &str) -> Result<String> {
    let value = value.trim();
    if !(value.starts_with('"') && value.ends_with('"') && value.len() >= 2) {
        return Err(err("range.conf values must be double-quoted"));
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in value[1..value.len() - 1].chars() {
        if escaped {
            out.push(match ch {
                'n' => '\n',
                'r' => '\r',
                other => other,
            });
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    if escaped {
        return Err(err("range.conf contains an unfinished escape"));
    }
    Ok(out)
}

fn write_config(path: &Path, config: &RangeConfig) -> Result<()> {
    let mut text = String::new();
    text.push_str(&format!("SRC={}\n", quote(&config.src.to_string_lossy())));
    text.push_str(&format!(
        "DISTFILES={}\n",
        quote(&config.distfiles.to_string_lossy())
    ));
    text.push_str(&format!("PKGDIR={}\n", quote(&config.pkgdir.to_string_lossy())));
    text.push_str(&format!(
        "PLATFORM={}\n",
        quote(config.platform.as_deref().unwrap_or(""))
    ));
    text.push_str(&format!("STAGE3={}\n", quote(&config.stage3.to_string_lossy())));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o640)
        .open(path)
        .map_err(|e| err(format!("create {}: {e}", path.display())))?;
    use std::io::Write;
    file.write_all(text.as_bytes())
        .map_err(|e| err(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| err(format!("sync {}: {e}", path.display())))?;
    Ok(())
}

fn read_config(path: &Path) -> Result<RangeConfig> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| err(format!("inspect range config {}: {e}", path.display())))?;
    if !metadata.file_type().is_file() {
        return Err(err(format!("range config is not a regular file: {}", path.display())));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| err(format!("read range config {}: {e}", path.display())))?;
    let mut values = std::collections::BTreeMap::new();
    for (number, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            err(format!("{}:{} is not KEY=\"value\"", path.display(), number + 1))
        })?;
        if !matches!(key, "SRC" | "DISTFILES" | "PKGDIR" | "PLATFORM" | "STAGE3") {
            return Err(err(format!(
                "{}:{} has unknown key {key:?}",
                path.display(),
                number + 1
            )));
        }
        let value = unquote(value)?;
        if values.insert(key.to_string(), value).is_some() {
            return Err(err(format!(
                "{}:{} repeats key {key}",
                path.display(),
                number + 1
            )));
        }
    }
    let take_path = |key: &str| -> Result<PathBuf> {
        let value = values
            .get(key)
            .ok_or_else(|| err(format!("{} is missing from {}", key, path.display())))?;
        if value.is_empty() {
            return Err(err(format!("{} is empty in {}", key, path.display())));
        }
        let path_value = PathBuf::from(value);
        if !path_value.is_absolute() {
            return Err(err(format!("{} must be absolute in {}", key, path.display())));
        }
        Ok(path_value)
    };
    let platform = values
        .get("PLATFORM")
        .filter(|value| !value.is_empty())
        .cloned();
    Ok(RangeConfig {
        src: take_path("SRC")?,
        distfiles: take_path("DISTFILES")?,
        pkgdir: take_path("PKGDIR")?,
        platform,
        stage3: take_path("STAGE3")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp() -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("fragtoo-range-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn range_names_are_confined() {
        assert!(validate_name("bootstrap-znver5").is_ok());
        assert!(validate_name("test_base").is_ok());
        for bad in ["", "../outside", "a/b", ".hidden", "-bad", "a b"] {
            assert!(validate_name(bad).is_err(), "accepted {bad:?}");
        }
        let too_long = "x".repeat(65);
        assert!(validate_name(&too_long).is_err());
    }

    #[test]
    fn range_config_round_trips_quoted_paths() {
        let dir = temp();
        let config = RangeConfig {
            src: PathBuf::from("/home/test/source tree"),
            distfiles: PathBuf::from("/var/cache/distfiles"),
            pkgdir: PathBuf::from("/var/cache/binpkgs/target/0.1"),
            platform: Some("amd64-glibc-znver5".into()),
            stage3: PathBuf::from("/var/tmp/stage3 archive.tar.xz"),
        };
        let path = dir.join(CONFIG_NAME);
        write_config(&path, &config).unwrap();
        assert_eq!(read_config(&path).unwrap(), config);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn destroy_removes_only_the_root() {
        let base = temp();
        let dir = base.join("test-range");
        let root = dir.join(ROOT_NAME);
        let src = base.join("source");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("keep.txt"), "source").unwrap();
        fs::write(dir.join(CONFIG_NAME), "placeholder").unwrap();

        assert!(destroy(&base, "test-range").unwrap());
        assert!(!root.exists());
        assert!(dir.join(CONFIG_NAME).exists());
        assert_eq!(fs::read_to_string(src.join("keep.txt")).unwrap(), "source");
        assert!(!destroy(&base, "test-range").unwrap());
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn bind_paths_reject_relative_and_parent_traversal() {
        assert!(absolute_guest_path(Path::new("/var/cache/distfiles")).is_ok());
        assert!(absolute_guest_path(Path::new("relative/path")).is_err());
        assert!(absolute_guest_path(Path::new("/var/../etc")).is_err());
    }

    #[test]
    fn output_capture_is_bounded_but_drains_the_stream() {
        let input = std::io::Cursor::new(b"abcdefghij".to_vec());
        let (bytes, truncated) = drain_output(input, 4).unwrap();
        assert_eq!(bytes, b"abcd");
        assert!(truncated);
    }
}
