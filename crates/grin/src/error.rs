// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::io;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The file is not a nade, or is a version/flags combination this reader does not know.
    BadPreface(String),
    /// A length or count in the file does not fit what the file actually holds.
    Truncated(String),
    /// A hash in the file does not match the bytes it covers.
    HashMismatch(&'static str),
    /// The manifest is not valid canonical JSON or misses/breaks a field.
    Manifest(String),
    /// The payload entry stream is malformed.
    Payload(String),
    /// A path in the payload is unsafe or not allowed.
    BadPath(String),
    /// Signature missing, malformed, or not made by the expected key.
    Signature(String),
    /// The file carries bytes after where it should end.
    TrailingBytes,
    Unsupported(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::BadPreface(s) => write!(f, "bad preface: {s}"),
            Error::Truncated(s) => write!(f, "truncated: {s}"),
            Error::HashMismatch(what) => write!(f, "{what} hash mismatch"),
            Error::Manifest(s) => write!(f, "manifest: {s}"),
            Error::Payload(s) => write!(f, "payload: {s}"),
            Error::BadPath(s) => write!(f, "bad path: {s}"),
            Error::Signature(s) => write!(f, "signature: {s}"),
            Error::TrailingBytes => write!(f, "trailing bytes after the end of the nade"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
