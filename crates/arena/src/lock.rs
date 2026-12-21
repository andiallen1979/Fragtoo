// SPDX-License-Identifier: GPL-2.0-or-later
//! The arena state lock: one `flock` on `<root>/var/lib/arena/lock`.
//!
//! Every operation that changes the root — merge, remove, crash recovery, the
//! kernel link verbs — runs while holding this lock, so two `arena` processes
//! can never interleave their changes to the files, the records or the journal.
//! The lock is advisory and held on an open file description: it is released
//! when the returned guard is dropped, or by the kernel when the process exits
//! (a crash never leaves it held). The lock file itself is arena's own state
//! and is never owned by a package.

use std::fs::{self, File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Root-relative path of the lock file.
pub const LOCK_FILE: &str = "var/lib/arena/lock";

/// Held for as long as the operation runs; dropped to release.
#[derive(Debug)]
pub struct LockGuard {
    _file: File,
    path: PathBuf,
}

impl LockGuard {
    /// Where the lock file is.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn io(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn open_lock(root: &Path) -> Result<(File, PathBuf)> {
    let path = root.join(LOCK_FILE);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io(&path, e))?;
    Ok((file, path))
}

fn flock(file: &File, flags: libc::c_int, path: &Path) -> Result<bool> {
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), flags) };
        if rc == 0 {
            return Ok(true);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if flags & libc::LOCK_NB != 0 && e.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(false);
        }
        return Err(io(path, e));
    }
}

/// Take the exclusive lock, waiting for whoever holds it.
pub fn lock(root: &Path) -> Result<LockGuard> {
    let (file, path) = open_lock(root)?;
    flock(&file, libc::LOCK_EX, &path)?;
    Ok(LockGuard { _file: file, path })
}

/// Take the exclusive lock if it is free: `Ok(None)` when another holder has it.
pub fn try_lock(root: &Path) -> Result<Option<LockGuard>> {
    let (file, path) = open_lock(root)?;
    if flock(&file, libc::LOCK_EX | libc::LOCK_NB, &path)? {
        Ok(Some(LockGuard { _file: file, path }))
    } else {
        Ok(None)
    }
}
