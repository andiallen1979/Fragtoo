// SPDX-License-Identifier: GPL-2.0-or-later
//! Ed25519 signatures, domain-separated so one kind of signature can never be
//! replayed as another.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::error::{Error, Result};

/// Context string for the 64-byte trailer of a `.nade`.
pub const NADE_DOMAIN: &[u8] = b"fragtoo/nade/v1\n";
/// Context string for the channel root (`channels.json`).
pub const CHANNELS_DOMAIN: &[u8] = b"fragtoo/channels/v1\n";

fn nade_message(nade_id: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(NADE_DOMAIN.len() + 32);
    m.extend_from_slice(NADE_DOMAIN);
    m.extend_from_slice(nade_id);
    m
}

/// Sign a nade: the trailer is the signature over `"fragtoo/nade/v1\n" || nade_id`.
pub fn sign_nade(key: &SigningKey, nade_id: &[u8; 32]) -> [u8; 64] {
    key.sign(&nade_message(nade_id)).to_bytes()
}

/// Verify a nade trailer against the nade_id (BLAKE3 of every byte before the trailer).
pub fn verify_nade(key: &VerifyingKey, nade_id: &[u8; 32], sig: &[u8; 64]) -> Result<()> {
    let sig = Signature::from_bytes(sig);
    key.verify_strict(&nade_message(nade_id), &sig)
        .map_err(|_| Error::Signature("not made by the pinned key (or corrupted)".into()))
}

/// Short name for a verifying key as written in `manifest.signer`:
/// `ed25519:<first 16 bytes of BLAKE3(pubkey) as hex>`.
pub fn signer_name(key: &VerifyingKey) -> String {
    let h = blake3::hash(&key.to_bytes());
    format!("ed25519:{}", hex(&h.as_bytes()[..16]))
}

/// Sign arbitrary bytes for the channel root: `"fragtoo/channels/v1\n" || bytes`.
pub fn sign_channels_bytes(key: &SigningKey, bytes: &[u8]) -> [u8; 64] {
    let mut m = Vec::with_capacity(CHANNELS_DOMAIN.len() + bytes.len());
    m.extend_from_slice(CHANNELS_DOMAIN);
    m.extend_from_slice(bytes);
    key.sign(&m).to_bytes()
}

pub fn verify_channels_bytes(key: &VerifyingKey, bytes: &[u8], sig: &[u8; 64]) -> Result<()> {
    let mut m = Vec::with_capacity(CHANNELS_DOMAIN.len() + bytes.len());
    m.extend_from_slice(CHANNELS_DOMAIN);
    m.extend_from_slice(bytes);
    let sig = Signature::from_bytes(sig);
    key.verify_strict(&m, &sig)
        .map_err(|_| Error::Signature("channel root not made by the pinned key".into()))
}

pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 15) as usize] as char);
    }
    s
}

pub fn unhex_32(s: &str) -> Option<[u8; 32]> {
    let s = s.as_bytes();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for i in 0..32 {
        out[i] = (val(s[2 * i])? << 4) | val(s[2 * i + 1])?;
    }
    Some(out)
}
