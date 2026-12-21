// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::io;
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// A filesystem operation failed on `path`.
    Io { path: PathBuf, source: io::Error },
    /// One module file cannot be read as a module (not an ELF64 LE kernel module,
    /// no `.modinfo`, bad compressed frame, …).
    Module { path: String, reason: String },
    /// Two files under the same `<kver>` directory are the same module name.
    Duplicate {
        name: String,
        first: String,
        second: String,
    },
    /// The active kernel link (`/usr/src/linux`) cannot be read or put into its
    /// wanted state: a bad kver, no installed headers, a non-symlink in the way.
    KernelLink(String),
    /// A nade could not be opened, verified or extracted.
    Nade(grin::Error),
    /// The installed-state database is unreadable or inconsistent.
    State { path: PathBuf, reason: String },
    /// A payload path collides with something already on disk or owned by another
    /// package. Nothing has been changed when this is returned.
    Conflict { path: String, reason: String },
    /// The requested merge or remove does not apply (a pak, not installed, …).
    Install(String),
    /// Removing the package would leave installed packages with an unsatisfied
    /// dependency. Nothing has been changed when this is returned.
    Dependents {
        cp: String,
        needed_by: Vec<crate::depends::Dependent>,
    },
    /// The signed channel: not synced, a bad signature or hash, a malformed
    /// index or shard, a missing trusted key, a fingerprint pin mismatch.
    Channel(String),
    /// The channel index cannot be resolved into a plan (unsatisfied
    /// dependency, conflict, breaks, a version clash in one slot).
    Resolve(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "io: {}: {source}", path.display()),
            Error::Module { path, reason } => write!(f, "module {path}: {reason}"),
            Error::Duplicate {
                name,
                first,
                second,
            } => write!(f, "duplicate module name {name}: {first} and {second}"),
            Error::KernelLink(msg) => write!(f, "kernel link: {msg}"),
            Error::Nade(e) => write!(f, "nade: {e}"),
            Error::State { path, reason } => {
                write!(f, "installed state {}: {reason}", path.display())
            }
            Error::Conflict { path, reason } => write!(f, "conflict at /{path}: {reason}"),
            Error::Install(msg) => write!(f, "{msg}"),
            Error::Dependents { cp, needed_by } => {
                let list: Vec<String> = needed_by
                    .iter()
                    .map(|d| format!("{} needs {}", d.cp, d.dep))
                    .collect();
                write!(
                    f,
                    "cannot remove {cp}: {} (pass --break-deps to remove anyway)",
                    list.join(", ")
                )
            }
            Error::Channel(msg) => write!(f, "channel: {msg}"),
            Error::Resolve(msg) => write!(f, "resolve: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Nade(e) => Some(e),
            _ => None,
        }
    }
}

impl From<grin::Error> for Error {
    fn from(e: grin::Error) -> Self {
        Error::Nade(e)
    }
}
