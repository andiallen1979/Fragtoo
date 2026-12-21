// SPDX-License-Identifier: GPL-2.0-or-later
//! The fixed 96-byte preface that opens every `.nade` file.

use crate::error::{Error, Result};

pub const MAGIC: &[u8; 8] = b"FRAGNADE";
pub const VERSION: u16 = 1;
pub const PREFACE_LEN: usize = 96;

/// Bit 0: the payload is one zstd frame.
pub const FLAG_ZSTD: u16 = 1;
/// Bit 1: a 64-byte Ed25519 trailer follows the payload.
pub const FLAG_SIGNED: u16 = 2;
/// Every flag bit defined in v1. Unknown bits mean a newer format -> refuse.
pub const KNOWN_FLAGS: u16 = FLAG_ZSTD | FLAG_SIGNED;

pub const HASH_LEN: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preface {
    pub flags: u16,
    pub manifest_len: u32,
    pub payload_len: u64,
    pub payload_raw_len: u64,
    pub manifest_hash: [u8; HASH_LEN],
    pub payload_hash: [u8; HASH_LEN],
}

impl Preface {
    pub fn is_zstd(&self) -> bool {
        self.flags & FLAG_ZSTD != 0
    }

    pub fn is_signed(&self) -> bool {
        self.flags & FLAG_SIGNED != 0
    }

    pub fn to_bytes(&self) -> [u8; PREFACE_LEN] {
        let mut b = [0u8; PREFACE_LEN];
        b[0..8].copy_from_slice(MAGIC);
        b[8..10].copy_from_slice(&VERSION.to_le_bytes());
        b[10..12].copy_from_slice(&self.flags.to_le_bytes());
        b[12..16].copy_from_slice(&self.manifest_len.to_le_bytes());
        b[16..24].copy_from_slice(&self.payload_len.to_le_bytes());
        b[24..32].copy_from_slice(&self.payload_raw_len.to_le_bytes());
        b[32..64].copy_from_slice(&self.manifest_hash);
        b[64..96].copy_from_slice(&self.payload_hash);
        b
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        if b.len() < PREFACE_LEN {
            return Err(Error::Truncated("file shorter than the 96-byte preface".into()));
        }
        if &b[0..8] != MAGIC {
            return Err(Error::BadPreface("magic is not FRAGNADE".into()));
        }
        let version = u16::from_le_bytes([b[8], b[9]]);
        if version != VERSION {
            return Err(Error::BadPreface(format!("version {version}, this reader knows {VERSION}")));
        }
        let flags = u16::from_le_bytes([b[10], b[11]]);
        if flags & !KNOWN_FLAGS != 0 {
            return Err(Error::BadPreface(format!(
                "unknown flag bits {:#06x} (known: {:#06x})",
                flags & !KNOWN_FLAGS,
                KNOWN_FLAGS
            )));
        }
        let mut manifest_hash = [0u8; HASH_LEN];
        manifest_hash.copy_from_slice(&b[32..64]);
        let mut payload_hash = [0u8; HASH_LEN];
        payload_hash.copy_from_slice(&b[64..96]);
        Ok(Preface {
            flags,
            manifest_len: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
            payload_len: u64::from_le_bytes(b[16..24].try_into().unwrap()),
            payload_raw_len: u64::from_le_bytes(b[24..32].try_into().unwrap()),
            manifest_hash,
            payload_hash,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Preface {
        Preface {
            flags: FLAG_ZSTD | FLAG_SIGNED,
            manifest_len: 1234,
            payload_len: 9_000_000_000,
            payload_raw_len: 12_000_000_000,
            manifest_hash: [7u8; 32],
            payload_hash: [9u8; 32],
        }
    }

    #[test]
    fn round_trips() {
        let p = sample();
        let bytes = p.to_bytes();
        assert_eq!(bytes.len(), PREFACE_LEN);
        assert_eq!(&bytes[0..8], b"FRAGNADE");
        assert_eq!(Preface::from_bytes(&bytes).unwrap(), p);
    }

    #[test]
    fn rejects_bad_magic_version_flags() {
        let mut b = sample().to_bytes();
        b[0] = b'X';
        assert!(matches!(Preface::from_bytes(&b), Err(Error::BadPreface(_))));

        let mut b = sample().to_bytes();
        b[8] = 2;
        assert!(matches!(Preface::from_bytes(&b), Err(Error::BadPreface(_))));

        let mut b = sample().to_bytes();
        b[10] |= 0x80; // a flag bit v1 does not know
        assert!(matches!(Preface::from_bytes(&b), Err(Error::BadPreface(_))));

        assert!(matches!(Preface::from_bytes(&[0u8; 10]), Err(Error::Truncated(_))));
    }
}
