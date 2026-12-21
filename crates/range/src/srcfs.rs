// SPDX-License-Identifier: GPL-2.0-or-later
//! Symlink-resistant file access confined beneath a configured SRC directory.

use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct SrcError(pub String);

impl std::fmt::Display for SrcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SrcError {}

pub type Result<T> = std::result::Result<T, SrcError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub kind: String,
    pub size: Option<u64>,
}

fn error(context: &str, source: io::Error) -> SrcError {
    SrcError(format!("{context}: {source}"))
}

fn cstring(value: &str) -> Result<CString> {
    CString::new(value.as_bytes())
        .map_err(|_| SrcError("path contains a NUL byte".into()))
}

fn parts(relative: &str, allow_root: bool) -> Result<Vec<String>> {
    if relative.is_empty() || relative == "." {
        return if allow_root {
            Ok(Vec::new())
        } else {
            Err(SrcError("a file path is required".into()))
        };
    }
    let path = Path::new(relative);
    if path.is_absolute() || relative.starts_with('/') {
        return Err(SrcError("absolute paths are not allowed".into()));
    }
    let mut output = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let value = part
                    .to_str()
                    .ok_or_else(|| SrcError("path components must be UTF-8".into()))?;
                if value.is_empty() || value == "." || value == ".." || value.contains('\\') {
                    return Err(SrcError("path contains an unsafe component".into()));
                }
                output.push(value.to_string());
            }
            _ => return Err(SrcError("path contains an unsafe component".into())),
        }
    }
    if output.is_empty() && !allow_root {
        return Err(SrcError("a file path is required".into()));
    }
    Ok(output)
}

fn open_root(root: &Path) -> Result<File> {
    let canonical = root
        .canonicalize()
        .map_err(|e| error("resolve SRC directory", e))?;
    let c = cstring(&canonical.to_string_lossy())?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(error("open SRC directory", io::Error::last_os_error()));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn dup_file(file: &File) -> Result<File> {
    let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if fd < 0 {
        return Err(error("duplicate directory descriptor", io::Error::last_os_error()));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_parent(root: &File, components: &[String]) -> Result<(File, CString)> {
    if components.is_empty() {
        return Err(SrcError("a file path is required".into()));
    }
    let mut current = dup_file(root)?;
    for component in &components[..components.len() - 1] {
        let name = cstring(component)?;
        let fd = unsafe {
            libc::openat(
                current.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(error(
                &format!("open parent directory {component:?}"),
                io::Error::last_os_error(),
            ));
        }
        current = unsafe { File::from_raw_fd(fd) };
    }
    Ok((current, cstring(components.last().unwrap())?))
}

fn open_regular(parent: &File, name: &CString) -> Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(error("open source file", io::Error::last_os_error()));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(file.as_raw_fd(), &mut stat) } != 0 {
        return Err(error("inspect source file", io::Error::last_os_error()));
    }
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(SrcError("source path is not a regular file".into()));
    }
    if stat.st_size < 0 || stat.st_size as u64 > MAX_FILE_BYTES {
        return Err(SrcError(format!(
            "source file exceeds the {} MiB limit",
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    Ok(file)
}

pub fn read(root: &Path, relative: &str) -> Result<String> {
    let components = parts(relative, false)?;
    let root = open_root(root)?;
    let (parent, name) = open_parent(&root, &components)?;
    let mut file = open_regular(&parent, &name)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| error("read source file", e))?;
    String::from_utf8(bytes).map_err(|e| SrcError(format!("source file is not UTF-8: {e}")))
}

pub fn write(root: &Path, relative: &str, content: &str) -> Result<()> {
    if content.len() as u64 > MAX_FILE_BYTES {
        return Err(SrcError(format!(
            "new source content exceeds the {} MiB limit",
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    let components = parts(relative, false)?;
    let root = open_root(root)?;
    let (parent, name) = open_parent(&root, &components)?;

    let mut mode = 0o644;
    let mut existing: libc::stat = unsafe { std::mem::zeroed() };
    let status = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            &mut existing,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if status == 0 {
        if (existing.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(SrcError("refusing to replace a non-regular source path".into()));
        }
        mode = (existing.st_mode & 0o777) as u32;
    } else {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::NotFound {
            return Err(error("inspect source write target", e));
        }
    }

    let temp_name = loop {
        let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let candidate = format!(".range-write-{}-{id}", std::process::id());
        let c = cstring(&candidate)?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                c.as_ptr(),
                libc::O_WRONLY
                    | libc::O_CREAT
                    | libc::O_EXCL
                    | libc::O_CLOEXEC
                    | libc::O_NOFOLLOW,
                mode as libc::mode_t,
            )
        };
        if fd >= 0 {
            break (candidate, unsafe { File::from_raw_fd(fd) });
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(error("create temporary source file", e));
        }
    };
    let (temp, mut file) = temp_name;
    let result = (|| {
        file.write_all(content.as_bytes())
            .map_err(|e| error("write temporary source file", e))?;
        file.sync_all()
            .map_err(|e| error("sync temporary source file", e))?;
        drop(file);
        let temp_c = cstring(&temp)?;
        if unsafe {
            libc::renameat(
                parent.as_raw_fd(),
                temp_c.as_ptr(),
                parent.as_raw_fd(),
                name.as_ptr(),
            )
        } != 0
        {
            return Err(error("atomically replace source file", io::Error::last_os_error()));
        }
        if unsafe { libc::fsync(parent.as_raw_fd()) } != 0 {
            return Err(error("sync source directory", io::Error::last_os_error()));
        }
        Ok(())
    })();
    if result.is_err() {
        if let Ok(temp_c) = cstring(&temp) {
            unsafe {
                libc::unlinkat(parent.as_raw_fd(), temp_c.as_ptr(), 0);
            }
        }
    }
    result
}

pub fn edit(
    root: &Path,
    relative: &str,
    find: &str,
    replace: &str,
    replace_all: bool,
) -> Result<usize> {
    if find.is_empty() {
        return Err(SrcError("edit search text must not be empty".into()));
    }
    let original = read(root, relative)?;
    let occurrences = original.matches(find).count();
    if occurrences == 0 {
        return Err(SrcError("edit search text was not found".into()));
    }
    if !replace_all && occurrences != 1 {
        return Err(SrcError(format!(
            "edit search text occurs {occurrences} times; set replace_all=true or make it unique"
        )));
    }
    let updated = if replace_all {
        original.replace(find, replace)
    } else {
        original.replacen(find, replace, 1)
    };
    write(root, relative, &updated)?;
    Ok(if replace_all { occurrences } else { 1 })
}

pub fn list(root: &Path, relative: &str) -> Result<Vec<DirEntry>> {
    let components = parts(relative, true)?;
    let root = open_root(root)?;
    let directory = if components.is_empty() {
        dup_file(&root)?
    } else {
        let (parent, name) = open_parent(&root, &components)?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(error("open source directory", io::Error::last_os_error()));
        }
        unsafe { File::from_raw_fd(fd) }
    };

    let fd = directory.into_raw_fd();
    let dir = unsafe { libc::fdopendir(fd) };
    if dir.is_null() {
        unsafe { libc::close(fd) };
        return Err(error("read source directory", io::Error::last_os_error()));
    }

    let mut entries = Vec::new();
    loop {
        unsafe { *libc::__errno_location() = 0 };
        let entry = unsafe { libc::readdir(dir) };
        if entry.is_null() {
            let errno = unsafe { *libc::__errno_location() };
            unsafe { libc::closedir(dir) };
            if errno != 0 {
                return Err(error("read source directory entry", io::Error::from_raw_os_error(errno)));
            }
            break;
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let name = name.to_string_lossy().into_owned();
        if name == "." || name == ".." {
            continue;
        }
        let name_c = cstring(&name)?;
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                libc::dirfd(dir),
                name_c.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            let e = io::Error::last_os_error();
            unsafe { libc::closedir(dir) };
            return Err(error("inspect source directory entry", e));
        }
        let kind = match stat.st_mode & libc::S_IFMT {
            libc::S_IFDIR => "directory",
            libc::S_IFREG => "file",
            libc::S_IFLNK => "symlink",
            _ => "other",
        };
        entries.push(DirEntry {
            name,
            kind: kind.into(),
            size: if kind == "file" && stat.st_size >= 0 {
                Some(stat.st_size as u64)
            } else {
                None
            },
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("range-srcfs-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    use std::path::PathBuf;

    #[test]
    fn read_write_edit_and_list_stay_inside_source_tree() {
        let temp = Temp::new();
        fs::create_dir_all(temp.0.join("src/nested")).unwrap();
        write(&temp.0, "src/nested/file.txt", "alpha beta").unwrap();
        assert_eq!(read(&temp.0, "src/nested/file.txt").unwrap(), "alpha beta");
        assert_eq!(
            edit(&temp.0, "src/nested/file.txt", "beta", "gamma", false).unwrap(),
            1
        );
        assert_eq!(read(&temp.0, "src/nested/file.txt").unwrap(), "alpha gamma");
        let entries = list(&temp.0, "src/nested").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "file.txt");
        assert_eq!(entries[0].kind, "file");
    }

    #[test]
    fn refuses_absolute_parent_and_empty_file_paths() {
        let temp = Temp::new();
        assert!(read(&temp.0, "/etc/passwd").is_err());
        assert!(write(&temp.0, "../escape", "bad").is_err());
        assert!(write(&temp.0, ".", "bad").is_err());
    }

    #[test]
    fn refuses_symlink_files_and_directories() {
        let temp = Temp::new();
        let outside = temp.0.join("outside");
        fs::write(&outside, "outside").unwrap();
        symlink(&outside, temp.0.join("link")).unwrap();
        assert!(read(&temp.0, "link").is_err());

        fs::create_dir(temp.0.join("real")).unwrap();
        symlink(&temp.0.join("real"), temp.0.join("linkdir")).unwrap();
        assert!(write(&temp.0, "linkdir/file", "bad").is_err());
        assert_eq!(fs::read_to_string(outside).unwrap(), "outside");
    }

    #[test]
    fn refuses_to_follow_a_fifo_or_directory_as_a_file() {
        let temp = Temp::new();
        fs::create_dir(temp.0.join("dir")).unwrap();
        assert!(read(&temp.0, "dir").is_err());
    }

    #[test]
    fn edit_requires_a_unique_match_unless_replace_all_is_set() {
        let temp = Temp::new();
        write(&temp.0, "repeated.txt", "one one").unwrap();
        assert!(edit(&temp.0, "repeated.txt", "one", "two", false).is_err());
        assert_eq!(
            edit(&temp.0, "repeated.txt", "one", "two", true).unwrap(),
            2
        );
        assert_eq!(read(&temp.0, "repeated.txt").unwrap(), "two two");
    }
}
