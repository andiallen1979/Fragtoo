// SPDX-License-Identifier: GPL-2.0-or-later
//! The fragtoo `.nade` binary package format.
//!
//! One `.nade` file is one built package:
//!
//! ```text
//! [96-byte preface][canonical JSON manifest][payload: entry stream][optional 64-byte Ed25519 trailer]
//! ```
//!
//! See `PLAN.md` in the workspace root for the format specification.

pub mod error;
pub mod manifest;
pub mod payload;
pub mod preface;
pub mod read;
pub mod sign;
pub mod write;

pub use error::{Error, Result};
pub use manifest::{
    Alternative, Built, Fingerprint, Kernel, KernelPackage, Kind, Manifest, Origin,
    PayloadInfo, Role, SlaveAlternative, UseSet, canonical_json, is_conffile_path,
    is_hex_hash, is_safe_rel_path, kernel_package, parse_canonical, valid_alternative_name,
    validate_alternatives,
};
pub use payload::PayloadStats;
pub use preface::{
    FLAG_SIGNED, FLAG_ZSTD, KNOWN_FLAGS, MAGIC, PREFACE_LEN, Preface, VERSION,
};
pub use read::{ExtractSummary, Opened, Verified, extract, list, open, verify};
pub use sign::{sign_nade, verify_nade};
pub use write::{Compression, PackRequest, PackSummary, Sink, pack, write_file};
