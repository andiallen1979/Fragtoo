// SPDX-License-Identifier: GPL-2.0-or-later
//! Embedded Linux LD_PRELOAD shim used only during the unprivileged install phase.

/// Shared library bytes built by build.rs for the current Linux target.
pub const LIBRARY: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/arena-install-shim.so"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_shim_is_a_64_bit_linux_shared_object_for_amd64_builds() {
        assert!(LIBRARY.len() > 4096);
        assert_eq!(&LIBRARY[..4], b"\x7fELF");
        assert_eq!(LIBRARY[4], 2, "expected ELF64");
        assert_eq!(LIBRARY[5], 1, "expected little-endian ELF");
    }
}
