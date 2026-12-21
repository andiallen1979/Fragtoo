// SPDX-License-Identifier: GPL-2.0-or-later
//! Strict subset of Gentoo Manifest v2 validation for pak build inputs.
//!
//! This first implementation verifies SHA512 where present. It does not
//! implement OpenPGP-signed Manifest files or BLAKE2B-only repositories;
//! unsupported inputs fail closed rather than being treated as verified.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha512};

use crate::pak::{PakDescriptor, PakError};

#[derive(Debug)]
struct Entry {
    kind: String,
    name: String,
    size: u64,
    sha512: String,
}

/// Validate the relevant records in metadata/Manifest against the recipe,
/// AUX files and distfiles actually carried by this pak.
///
/// Other EBUILD and DIST records may belong to other versions in the source
/// repository's package directory; they are not required in this versioned pak.
/// MISC records are parsed but are not build inputs in pak schema v1.
pub(crate) fn validate(
    root: &Path,
    manifest_path: &Path,
    descriptor: &PakDescriptor,
) -> Result<(), PakError> {
    let bytes = fs::read(manifest_path).map_err(|e| io_error(manifest_path, e))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| PakError::Invalid(format!("metadata/Manifest is not UTF-8: {e}")))?;

    if text.contains("-----BEGIN PGP SIGNED MESSAGE-----")
        || text.contains("-----BEGIN PGP SIGNATURE-----")
    {
        return Err(PakError::Invalid(
            "OpenPGP-signed Gentoo Manifest is not supported by pak validator v1".into(),
        ));
    }

    let entries = parse(text)?;
    let recipe_name = descriptor
        .recipe
        .rsplit('/')
        .next()
        .ok_or_else(|| PakError::Invalid("recipe path has no filename".into()))?;

    let recipe_entry = entries
        .iter()
        .find(|entry| entry.kind == "EBUILD" && entry.name == recipe_name)
        .ok_or_else(|| {
            PakError::Invalid(format!(
                "metadata/Manifest has no EBUILD record for {recipe_name:?}"
            ))
        })?;
    verify_file(
        root,
        &descriptor.recipe,
        recipe_entry.size,
        &recipe_entry.sha512,
        "EBUILD",
        recipe_name,
    )?;

    let package_dir = descriptor
        .recipe
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .ok_or_else(|| PakError::Invalid("recipe path has no package directory".into()))?;

    let mut manifest_distfiles = BTreeMap::new();
    for entry in entries.iter().filter(|entry| entry.kind == "DIST") {
        if manifest_distfiles.insert(entry.name.as_str(), entry).is_some() {
            return Err(PakError::Invalid(format!(
                "metadata/Manifest has duplicate DIST record {:?}",
                entry.name
            )));
        }
    }

    for distfile in &descriptor.distfiles {
        let entry = manifest_distfiles.get(distfile.name.as_str()).ok_or_else(|| {
            PakError::Invalid(format!(
                "metadata/Manifest has no DIST record for {:?}",
                distfile.name
            ))
        })?;
        if entry.size != distfile.size {
            return Err(PakError::Invalid(format!(
                "DIST {:?} size differs between pak.json ({}) and Manifest ({})",
                distfile.name, distfile.size, entry.size
            )));
        }
        verify_file(
            root,
            &distfile.path,
            entry.size,
            &entry.sha512,
            "DIST",
            &distfile.name,
        )?;
    }

    // The complete package files/ directory is carried in the pak. Every AUX
    // record must therefore exist and match the source Manifest.
    let mut seen_aux = BTreeSet::new();
    for entry in entries.iter().filter(|entry| entry.kind == "AUX") {
        if !seen_aux.insert(entry.name.as_str()) {
            return Err(PakError::Invalid(format!(
                "metadata/Manifest has duplicate AUX record {:?}",
                entry.name
            )));
        }
        let path = format!("{package_dir}/files/{}", entry.name);
        verify_file(
            root,
            &path,
            entry.size,
            &entry.sha512,
            "AUX",
            &entry.name,
        )?;
    }

    Ok(())
}

fn parse(text: &str) -> Result<Vec<Entry>, PakError> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();

    for (line_number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.len() < 5 || (fields.len() - 3) % 2 != 0 {
            return Err(PakError::Invalid(format!(
                "metadata/Manifest line {} has an invalid field count",
                line_number + 1
            )));
        }
        let kind = fields[0];
        if !matches!(kind, "DIST" | "EBUILD" | "AUX" | "MISC") {
            return Err(PakError::Invalid(format!(
                "metadata/Manifest line {} has unknown record type {:?}",
                line_number + 1,
                kind
            )));
        }
        let name = fields[1];
        if !valid_filename(name) {
            return Err(PakError::Invalid(format!(
                "metadata/Manifest line {} has unsafe filename {:?}",
                line_number + 1,
                name
            )));
        }
        let size = fields[2].parse::<u64>().map_err(|_| {
            PakError::Invalid(format!(
                "metadata/Manifest line {} has invalid size {:?}",
                line_number + 1,
                fields[2]
            ))
        })?;

        if !seen.insert((kind.to_string(), name.to_string())) {
            return Err(PakError::Invalid(format!(
                "metadata/Manifest line {} duplicates {kind} {name:?}",
                line_number + 1
            )));
        }

        let mut sha512 = None;
        for pair in fields[3..].chunks_exact(2) {
            let algorithm = pair[0];
            let digest = pair[1];
            if digest.is_empty() || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(PakError::Invalid(format!(
                    "metadata/Manifest line {} has invalid {algorithm} digest",
                    line_number + 1
                )));
            }
            if algorithm == "SHA512" {
                if digest.len() != 128 || !digest.bytes().all(|b| !b.is_ascii_uppercase()) {
                    return Err(PakError::Invalid(format!(
                        "metadata/Manifest line {} has malformed SHA512 digest",
                        line_number + 1
                    )));
                }
                if sha512.replace(digest.to_string()).is_some() {
                    return Err(PakError::Invalid(format!(
                        "metadata/Manifest line {} repeats SHA512",
                        line_number + 1
                    )));
                }
            }
        }
        let sha512 = sha512.ok_or_else(|| {
            PakError::Invalid(format!(
                "metadata/Manifest line {} has no SHA512 digest; this pak validator does not accept BLAKE2B-only records",
                line_number + 1
            ))
        })?;

        entries.push(Entry {
            kind: kind.to_string(),
            name: name.to_string(),
            size,
            sha512,
        });
    }
    if entries.is_empty() {
        return Err(PakError::Invalid("metadata/Manifest is empty".into()));
    }
    Ok(entries)
}

fn valid_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| !b.is_ascii_control() && b != b'/' && b != b'\\')
}

fn verify_file(
    root: &Path,
    relative: &str,
    expected_size: u64,
    expected_sha512: &str,
    record_type: &str,
    name: &str,
) -> Result<(), PakError> {
    if !grin::is_safe_rel_path(relative) {
        return Err(PakError::Invalid(format!(
            "{record_type} {name:?} maps to unsafe pak path {relative:?}"
        )));
    }

    // Do not follow symlinks in any path component.
    let mut path = root.to_path_buf();
    for (index, component) in relative.split('/').enumerate() {
        path.push(component);
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                PakError::Invalid(format!(
                    "{record_type} {name:?} is missing from the pak (checked {})",
                    path.display()
                ))
            } else {
                io_error(&path, error)
            }
        })?;
        let last = index + 1 == relative.split('/').count();
        if (last && !metadata.file_type().is_file())
            || (!last && !metadata.file_type().is_dir())
        {
            return Err(PakError::Invalid(format!(
                "{record_type} {name:?} path {relative:?} contains a symlink or non-directory component"
            )));
        }
    }

    let metadata = fs::metadata(&path).map_err(|e| io_error(&path, e))?;
    if metadata.len() != expected_size {
        return Err(PakError::Invalid(format!(
            "{record_type} {name:?} has {} bytes; Manifest says {expected_size}",
            metadata.len()
        )));
    }

    let actual = sha512_file(&path)?;
    if actual != expected_sha512 {
        return Err(PakError::Invalid(format!(
            "{record_type} {name:?} SHA512 mismatch: Manifest says {expected_sha512}, actual {actual}"
        )));
    }
    Ok(())
}

fn sha512_file(path: &Path) -> Result<String, PakError> {
    let mut file = File::open(path).map_err(|e| io_error(path, e))?;
    let mut hasher = Sha512::new();
    let mut buffer = [0u8; 256 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|e| io_error(path, e))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let digest = hasher.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn io_error(path: &Path, source: io::Error) -> PakError {
    PakError::Io {
        path: PathBuf::from(path),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_records_with_sha512_and_multiple_hashes() {
        let text = format!(
            "DIST example.tar.xz 3 BLAKE2B {} SHA512 {}\n",
            "0".repeat(128),
            "a".repeat(128)
        );
        let entries = parse(&text).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, "DIST");
        assert_eq!(entries[0].name, "example.tar.xz");
        assert_eq!(entries[0].size, 3);
        assert_eq!(entries[0].sha512, "a".repeat(128));
    }

    #[test]
    fn rejects_manifest_without_sha512() {
        let text = format!("DIST example.tar.xz 3 BLAKE2B {}\n", "0".repeat(128));
        let error = parse(&text).unwrap_err();
        assert!(error.to_string().contains("BLAKE2B-only records"));
    }

    #[test]
    fn rejects_duplicate_records_and_unsafe_paths() {
        let duplicate = format!(
            "DIST example.tar.xz 3 SHA512 {}\nDIST example.tar.xz 3 SHA512 {}\n",
            "a".repeat(128),
            "a".repeat(128)
        );
        assert!(parse(&duplicate).unwrap_err().to_string().contains("duplicates"));

        let unsafe_name = format!("AUX ../oops 3 SHA512 {}\n", "a".repeat(128));
        assert!(parse(&unsafe_name).unwrap_err().to_string().contains("unsafe filename"));
    }

    #[test]
    fn rejects_signed_manifests_until_signature_verification_exists() {
        let signed = "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n";
        assert!(parse(signed).is_err());
    }
}
