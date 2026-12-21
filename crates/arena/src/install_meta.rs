// SPDX-License-Identifier: GPL-2.0-or-later
//! Strict parser for install metadata captured by the rootless install shim.
//!
//! A recipe never creates device nodes or writes security.capability xattrs
//! itself. The shim records intent as JSONL; arena validates this untrusted
//! sidecar before the packer applies it to a staged image.

use std::collections::BTreeMap;
use std::io::BufRead;

use serde::Deserialize;

const MAX_SIDECAR_BYTES: usize = 16 * 1024 * 1024;
const MAX_RECORDS: usize = 65_536;
const MAX_RECORD_BYTES: usize = 8192;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallRecord {
    Device {
        path: String,
        mode: u32,
        major: u32,
        minor: u32,
    },
    Capability {
        path: String,
        value: Vec<u8>,
    },
}

impl InstallRecord {
    pub fn path(&self) -> &str {
        match self {
            Self::Device { path, .. } | Self::Capability { path, .. } => path,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstallMetadata {
    records: Vec<InstallRecord>,
}

impl InstallMetadata {
    pub fn records(&self) -> &[InstallRecord] {
        &self.records
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum RawRecord {
    Device {
        version: u32,
        path: String,
        mode: u32,
        major: u64,
        minor: u64,
    },
    Capability {
        version: u32,
        path: String,
        value_hex: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct SidecarError(pub String);

impl std::fmt::Display for SidecarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SidecarError {}

type Result<T> = std::result::Result<T, SidecarError>;

fn invalid(message: impl Into<String>) -> SidecarError {
    SidecarError(message.into())
}

fn validate_path(path: &str) -> Result<()> {
    if path.len() > MAX_PATH_BYTES || !grin::is_safe_rel_path(path) {
        return Err(invalid(format!(
            "sidecar path is not a safe relative image path: {path:?}"
        )));
    }
    if path.as_bytes().contains(&0) || path.contains('\\') {
        return Err(invalid("sidecar path contains a forbidden byte"));
    }
    Ok(())
}

fn parse_hex(value: &str) -> Result<Vec<u8>> {
    if value.is_empty()
        || value.len() % 2 != 0
        || !value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(invalid("capability value_hex must be non-empty lowercase hexadecimal"));
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().chunks_exact(2) {
        let digit = |byte: u8| -> u8 {
            match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                _ => 0,
            }
        };
        bytes.push((digit(pair[0]) << 4) | digit(pair[1]));
    }
    Ok(bytes)
}

/// Validate the Linux vfs_cap_data xattr layout (revision 2 or 3).
fn validate_capability(value: &[u8]) -> Result<()> {
    if value.len() != 20 && value.len() != 24 {
        return Err(invalid(format!(
            "security.capability record has {} bytes; expected 20 (revision 2) or 24 (revision 3)",
            value.len()
        )));
    }
    let magic = u32::from_le_bytes(value[0..4].try_into().unwrap());
    let revision = magic & 0xff00_0000;
    if magic & !(0xff00_0000 | 0x0000_0001) != 0 {
        return Err(invalid("security.capability has unknown magic flags"));
    }
    match (revision, value.len()) {
        (0x0200_0000, 20) | (0x0300_0000, 24) => Ok(()),
        (0x0200_0000, _) => Err(invalid("revision-2 security.capability must be 20 bytes")),
        (0x0300_0000, _) => Err(invalid("revision-3 security.capability must be 24 bytes")),
        _ => Err(invalid("unsupported security.capability revision")),
    }
}

fn validate_raw(raw: RawRecord) -> Result<InstallRecord> {
    match raw {
        RawRecord::Device {
            version,
            path,
            mode,
            major,
            minor,
        } => {
            if version != 1 {
                return Err(invalid(format!("unsupported device sidecar version {version}")));
            }
            validate_path(&path)?;
            let kind = mode & libc::S_IFMT as u32;
            if kind != libc::S_IFCHR as u32 && kind != libc::S_IFBLK as u32 {
                return Err(invalid(format!(
                    "device sidecar mode {mode:#o} is not a character or block device"
                )));
            }
            if mode & !((libc::S_IFMT as u32) | 0o7777) != 0 {
                return Err(invalid("device sidecar mode contains unsupported bits"));
            }
            if major > u32::MAX as u64 || minor > u32::MAX as u64 {
                return Err(invalid("device major/minor number exceeds 32-bit range"));
            }
            Ok(InstallRecord::Device {
                path,
                mode,
                major: major as u32,
                minor: minor as u32,
            })
        }
        RawRecord::Capability {
            version,
            path,
            value_hex,
        } => {
            if version != 1 {
                return Err(invalid(format!("unsupported capability sidecar version {version}")));
            }
            validate_path(&path)?;
            let value = parse_hex(&value_hex)?;
            validate_capability(&value)?;
            Ok(InstallRecord::Capability { path, value })
        }
    }
}

/// Parse JSON Lines produced by the install shim.
///
/// Repeated capability updates for one file collapse to the last value, as
/// repeated setxattr calls do on a real filesystem. A path cannot be both a
/// device node and a capability-bearing file, and duplicate device creation
/// records are refused.
pub fn parse<R: BufRead>(mut reader: R) -> Result<InstallMetadata> {
    let mut metadata = InstallMetadata::default();
    let mut indices = BTreeMap::<String, usize>::new();
    let mut total = 0usize;
    let mut record_count = 0usize;
    let mut line = Vec::new();

    loop {
        line.clear();
        let count = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| invalid(format!("read install sidecar: {error}")))?;
        if count == 0 {
            break;
        }
        total = total
            .checked_add(count)
            .ok_or_else(|| invalid("install sidecar size overflow"))?;
        if total > MAX_SIDECAR_BYTES {
            return Err(invalid("install sidecar exceeds 16 MiB"));
        }
        if line.len() > MAX_RECORD_BYTES {
            return Err(invalid("install sidecar record exceeds 8 KiB"));
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if line.is_empty() {
            continue;
        }
        record_count += 1;
        if record_count > MAX_RECORDS {
            return Err(invalid("install sidecar exceeds 65536 records"));
        }
        let raw: RawRecord = serde_json::from_slice(&line)
            .map_err(|error| invalid(format!("invalid install sidecar JSON: {error}")))?;
        let record = validate_raw(raw)?;
        let path = record.path().to_string();

        if let Some(index) = indices.get(&path).copied() {
            match (&metadata.records[index], &record) {
                (InstallRecord::Capability { .. }, InstallRecord::Capability { .. }) => {
                    metadata.records[index] = record;
                }
                (InstallRecord::Device { .. }, InstallRecord::Device { .. }) => {
                    return Err(invalid(format!("duplicate device sidecar record for {path:?}")));
                }
                _ => {
                    return Err(invalid(format!(
                        "sidecar path {path:?} is recorded as both a device and a capability file"
                    )));
                }
            }
        } else {
            indices.insert(path, metadata.records.len());
            metadata.records.push(record);
        }
    }

    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn capability_v2() -> String {
        // magic_etc: revision 2 + effective flag; remaining vfs_cap_data
        // words are permitted/inheritable sets.
        format!("01000002{}","00000000".repeat(4))
    }

    fn capability_v3() -> String {
        format!("01000003{}","00000000".repeat(5))
    }

    fn one(line: &str) -> Result<InstallMetadata> {
        parse(Cursor::new(format!("{line}\n").into_bytes()))
    }

    #[test]
    fn accepts_character_and_block_device_records() {
        let char_device = one(r#"{"kind":"device","version":1,"path":"dev/null","mode":8192,"major":1,"minor":3}"#).unwrap();
        let block_device = one(r#"{"kind":"device","version":1,"path":"dev/sda","mode":24576,"major":8,"minor":0}"#).unwrap();
        assert!(matches!(char_device.records().first(), Some(InstallRecord::Device { major: 1, minor: 3, .. })));
        assert!(matches!(block_device.records().first(), Some(InstallRecord::Device { major: 8, minor: 0, .. })));
    }

    #[test]
    fn accepts_revision_two_and_three_capability_values() {
        let v2 = one(&format!(
            r#"{{"kind":"capability","version":1,"path":"usr/bin/ping","value_hex":"{}"}}"#,
            capability_v2()
        )).unwrap();
        let v3 = one(&format!(
            r#"{{"kind":"capability","version":1,"path":"usr/bin/ping","value_hex":"{}"}}"#,
            capability_v3()
        )).unwrap();
        assert_eq!(v2.records().len(), 1);
        assert_eq!(v3.records().len(), 1);
    }

    #[test]
    fn refuses_unsafe_paths_and_unknown_fields() {
        let traversal = one(r#"{"kind":"device","version":1,"path":"../../etc/passwd","mode":8192,"major":1,"minor":3}"#);
        assert!(traversal.unwrap_err().to_string().contains("safe relative"));
        let unknown = one(r#"{"kind":"device","version":1,"path":"dev/null","mode":8192,"major":1,"minor":3,"uid":0}"#);
        assert!(unknown.unwrap_err().to_string().contains("unknown field"));
    }

    #[test]
    fn refuses_invalid_mode_and_out_of_range_device_numbers() {
        let mode = one(r#"{"kind":"device","version":1,"path":"dev/null","mode":33188,"major":1,"minor":3}"#);
        assert!(mode.unwrap_err().to_string().contains("not a character or block"));
        let number = one(r#"{"kind":"device","version":1,"path":"dev/null","mode":8192,"major":4294967296,"minor":3}"#);
        assert!(number.unwrap_err().to_string().contains("exceeds 32-bit"));
    }

    #[test]
    fn rejects_bad_capability_encoding_and_revisions() {
        let upper = one(r#"{"kind":"capability","version":1,"path":"usr/bin/ping","value_hex":"AABB"}"#);
        assert!(upper.unwrap_err().to_string().contains("lowercase hexadecimal"));
        let invalid = one(r#"{"kind":"capability","version":1,"path":"usr/bin/ping","value_hex":"0100000100000000000000000000000000000000"}"#);
        assert!(invalid.unwrap_err().to_string().contains("unsupported"));
    }

    #[test]
    fn last_capability_update_wins_but_duplicate_devices_fail() {
        let first = capability_v2();
        let second = "0100000201000000000000000000000000000000";
        let records = format!(
            r#"{{"kind":"capability","version":1,"path":"usr/bin/ping","value_hex":"{first}"}}"#
        ) + "\n" + &format!(
            r#"{{"kind":"capability","version":1,"path":"usr/bin/ping","value_hex":"{second}"}}"#
        );
        let parsed = parse(Cursor::new(records.into_bytes())).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed.records()[0],
            InstallRecord::Capability {
                path: "usr/bin/ping".into(),
                value: parse_hex(second).unwrap(),
            }
        );

        let duplicate = concat!(
            r#"{"kind":"device","version":1,"path":"dev/null","mode":8192,"major":1,"minor":3}"#,
            "\n",
            r#"{"kind":"device","version":1,"path":"dev/null","mode":8192,"major":1,"minor":3}"#
        );
        assert!(parse(Cursor::new(duplicate.as_bytes())).unwrap_err().to_string().contains("duplicate device"));
    }

    #[test]
    fn enforces_record_limits_and_rejects_empty_lines_gracefully() {
        let empty = parse(Cursor::new(b"\n\r\n".to_vec())).unwrap();
        assert!(empty.is_empty());
        let too_large = format!("{{\"bad\":\"{}\"}}", "x".repeat(MAX_RECORD_BYTES));
        assert!(parse(Cursor::new(too_large.into_bytes())).is_err());
    }
}
