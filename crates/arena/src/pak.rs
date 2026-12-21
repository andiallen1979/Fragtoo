// SPDX-License-Identifier: GPL-2.0-or-later
//! Validation of the source payload carried by a pak.
//!
//! This module validates the pak's inner descriptor and all declared file inputs.
//! It does not execute recipes; execution belongs to the builder milestone.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

/// Errors while reading or validating a source pak payload.
#[derive(Debug)]
pub enum PakError {
    Io { path: PathBuf, source: io::Error },
    Invalid(String),
    Envelope(grin::Error),
}

impl fmt::Display for PakError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Invalid(message) => f.write_str(message),
            Self::Envelope(source) => write!(f, "source pak envelope: {source}"),
        }
    }
}

impl std::error::Error for PakError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Invalid(_) => None,
            Self::Envelope(source) => Some(source),
        }
    }
}

/// The canonical metadata/pak.json descriptor (schema 1).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PakDescriptor {
    pub schema: u32,
    pub recipe: String,
    pub eapi: String,
    pub eclasses: Vec<String>,
    pub build_groups: Vec<String>,
    pub distfiles: Vec<PakDistfile>,
}

/// One source archive included in the pak. The URI is provenance only; the
/// builder never fetches it. The bytes are read from path inside the pak.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PakDistfile {
    pub name: String,
    pub path: String,
    pub uri: String,
    pub size: u64,
    pub blake3: String,
}

/// Verify against the configured trusted-key set, then extract and validate
/// using the key that actually authenticated the pak.
pub fn extract_and_validate_any<R: Read + Seek>(
    reader: &mut R,
    destination: &Path,
    trusted_keys: &[VerifyingKey],
) -> Result<ValidatedPak, PakError> {
    if trusted_keys.is_empty() {
        return Err(PakError::Invalid(
            "no trusted builder keys are configured".into(),
        ));
    }

    let mut accepted = None;
    for key in trusted_keys {
        reader
            .seek(SeekFrom::Start(0))
            .map_err(|e| io_error(Path::new("<pak stream>"), e))?;
        match grin::verify(reader, Some(key)) {
            Ok(verified) if verified.signed => {
                accepted = Some(key);
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }

    let key = accepted.ok_or_else(|| {
        PakError::Invalid("pak signature does not verify under any configured trusted key".into())
    })?;
    extract_and_validate(reader, destination, key)
}

/// A source pak whose signed envelope and inner descriptor have both been
/// checked and whose payload has been extracted to a new private directory.
#[derive(Debug)]
pub struct ValidatedPak {
    pub manifest: grin::Manifest,
    pub descriptor: PakDescriptor,
    pub extracted_root: PathBuf,
    pub summary: grin::ExtractSummary,
}

/// Verify and extract a source pak, then validate its inner descriptor against
/// the signed outer manifest. A trusted public key is mandatory: this path
/// never treats an unverified signature as sufficient provenance.
///
/// The destination must not exist. Its parent directory must be private to
/// the caller so another process cannot race the existence check or tamper
/// with the extracted tree while it is being validated.
pub fn extract_and_validate<R: Read + Seek>(
    reader: &mut R,
    destination: &Path,
    key: &VerifyingKey,
) -> Result<ValidatedPak, PakError> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| io_error(Path::new("<pak stream>"), e))?;
    let opened = grin::open(reader).map_err(PakError::Envelope)?;
    let manifest = opened.manifest;

    if manifest.kind != grin::Kind::Src {
        return Err(PakError::Invalid(format!(
            "expected kind src, got kind {}",
            manifest.kind
        )));
    }
    if manifest.role.is_some() {
        return Err(PakError::Invalid(
            "source pak must not carry a binary role".into(),
        ));
    }
    match fs::symlink_metadata(destination) {
        Ok(_) => {
            return Err(PakError::Invalid(format!(
                "extraction destination already exists: {}",
                destination.display()
            )))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(destination, e)),
    }

    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| io_error(Path::new("<pak stream>"), e))?;
    let summary = match grin::extract(reader, destination, Some(key)) {
        Ok(summary) => summary,
        Err(error) => {
            let _ = fs::remove_dir_all(destination);
            return Err(PakError::Envelope(error));
        }
    };
    if !summary.signed {
        let _ = fs::remove_dir_all(destination);
        return Err(PakError::Invalid(
            "source pak is not signed by the trusted key".into(),
        ));
    }

    let descriptor = match PakDescriptor::load(destination).and_then(|descriptor| {
        descriptor.validate_for_manifest(destination, &manifest)?;
        Ok(descriptor)
    }) {
        Ok(descriptor) => descriptor,
        Err(error) => {
            let _ = fs::remove_dir_all(destination);
            return Err(error);
        }
    };

    Ok(ValidatedPak {
        manifest,
        descriptor,
        extracted_root: destination.to_path_buf(),
        summary,
    })
}

impl PakDescriptor {
    /// Read, parse, and validate metadata/pak.json plus all declared inputs.
    pub fn load(root: &Path) -> Result<Self, PakError> {
        let root = root.canonicalize().map_err(|e| io_error(root, e))?;
        let descriptor_path = regular_file(&root, "metadata/pak.json")?;
        let bytes = fs::read(&descriptor_path).map_err(|e| io_error(&descriptor_path, e))?;
        let descriptor = Self::parse(&bytes)?;
        descriptor.validate_payload(&root)?;
        Ok(descriptor)
    }

    /// Parse the descriptor and require its bytes to be canonical JSON.
    pub fn parse(bytes: &[u8]) -> Result<Self, PakError> {
        let value: serde_json::Value = serde_json::from_slice(bytes)
            .map_err(|e| PakError::Invalid(format!("metadata/pak.json is not valid JSON: {e}")))?;
        let canonical = grin::manifest::canonical_json(&value)
            .map_err(|e| PakError::Invalid(format!("metadata/pak.json cannot be canonicalized: {e}")))?;
        if canonical != bytes {
            return Err(PakError::Invalid(
                "metadata/pak.json is not canonical JSON".into(),
            ));
        }
        let descriptor: Self = serde_json::from_value(value)
            .map_err(|e| PakError::Invalid(format!("metadata/pak.json: {e}")))?;
        descriptor.validate_shape()?;
        Ok(descriptor)
    }

    /// Validate descriptor fields, required paths, and every declared distfile.
    pub fn validate_payload(&self, root: &Path) -> Result<(), PakError> {
        self.validate_shape()?;

        // Keep the source Manifest as provenance from the map import.
        let manifest_path = regular_file(root, "metadata/Manifest")?;

        let recipe_path = regular_file(root, &self.recipe)?;
        let recipe_bytes = fs::read(&recipe_path).map_err(|e| io_error(&recipe_path, e))?;
        let declared_eapi = parse_declared_eapi(&recipe_bytes)?;
        if declared_eapi != self.eapi {
            return Err(PakError::Invalid(format!(
                "pak EAPI {:?} disagrees with recipe EAPI {:?}",
                self.eapi, declared_eapi
            )));
        }

        for name in &self.eclasses {
            let path = format!("repo/eclass/{name}.eclass");
            let _ = regular_file(root, &path)?;
        }

        for distfile in &self.distfiles {
            let path = regular_file(root, &distfile.path)?;
            let metadata = fs::metadata(&path).map_err(|e| io_error(&path, e))?;
            if metadata.len() != distfile.size {
                return Err(PakError::Invalid(format!(
                    "distfile {:?} has {} bytes; descriptor says {}",
                    distfile.name,
                    metadata.len(),
                    distfile.size
                )));
            }
            let digest = hash_file(&path)?;
            if digest != distfile.blake3 {
                return Err(PakError::Invalid(format!(
                    "distfile {:?} BLAKE3 mismatch: expected {}, got {}",
                    distfile.name, distfile.blake3, digest
                )));
            }
        }
        crate::pak_manifest::validate(root, &manifest_path, self)?;
        Ok(())
    }

    /// Check the payload descriptor against the outer grin manifest.
    ///
    /// Call this after opening the outer pak and extracting it to a newly
    /// created, private directory.
    pub fn validate_for_manifest(
        &self,
        root: &Path,
        manifest: &grin::Manifest,
    ) -> Result<(), PakError> {
        if manifest.kind != grin::Kind::Src {
            return Err(PakError::Invalid(format!(
                "expected kind src, got kind {}",
                manifest.kind
            )));
        }
        if manifest.role.is_some() {
            return Err(PakError::Invalid(
                "source pak must not carry a binary role".into(),
            ));
        }

        let parts: Vec<&str> = self.recipe.split('/').collect();
        let cp_parts: Vec<&str> = manifest.cp.split('/').collect();
        if parts.len() != 4
            || parts[0] != "repo"
            || cp_parts.len() != 2
            || parts[1] != cp_parts[0]
            || parts[2] != cp_parts[1]
        {
            return Err(PakError::Invalid(format!(
                "recipe path {:?} does not match package identity {:?}",
                self.recipe, manifest.cp
            )));
        }
        let revision = if manifest.revision == 0 {
            String::new()
        } else {
            format!("-r{}", manifest.revision)
        };
        let expected_recipe = format!("{}-{}{}.ebuild", cp_parts[1], manifest.version, revision);
        if parts[3] != expected_recipe {
            return Err(PakError::Invalid(format!(
                "recipe filename {:?} does not match package version {:?} revision {} (expected {:?})",
                parts[3], manifest.version, manifest.revision, expected_recipe
            )));
        }

        let recipe_path = regular_file(root, &self.recipe)?;
        let actual = hash_file(&recipe_path)?;
        let expected = manifest
            .built
            .recipe
            .strip_prefix("blake3:")
            .filter(|h| grin::is_hex_hash(h))
            .ok_or_else(|| {
                PakError::Invalid(
                    "source pak built.recipe must be blake3:<64 lowercase hex>".into(),
                )
            })?;
        if actual != expected {
            return Err(PakError::Invalid(format!(
                "recipe BLAKE3 mismatch: manifest says {expected}, actual {actual}"
            )));
        }
        Ok(())
    }

    fn validate_shape(&self) -> Result<(), PakError> {
        if self.schema != 1 {
            return Err(PakError::Invalid(format!(
                "unsupported pak descriptor schema {}",
                self.schema
            )));
        }
        if !is_eapi(&self.eapi) {
            return Err(PakError::Invalid(format!(
                "EAPI {:?} must be a non-empty decimal string",
                self.eapi
            )));
        }
        if !grin::is_safe_rel_path(&self.recipe) {
            return Err(PakError::Invalid(format!(
                "recipe path {:?} is not a safe relative path",
                self.recipe
            )));
        }
        let parts: Vec<&str> = self.recipe.split('/').collect();
        if parts.len() != 4
            || parts[0] != "repo"
            || !parts[3].ends_with(".ebuild")
            || !parts[3].starts_with(&format!("{}-", parts[2]))
        {
            return Err(PakError::Invalid(format!(
                "recipe path {:?} must be repo/<category>/<package>/<package>-<version>.ebuild",
                self.recipe
            )));
        }
        if self.eclasses.windows(2).any(|w| w[0] >= w[1]) {
            return Err(PakError::Invalid(
                "eclasses must be sorted and unique".into(),
            ));
        }
        for name in &self.eclasses {
            if !valid_name(name) {
                return Err(PakError::Invalid(format!("invalid eclass name {name:?}")));
            }
        }
        if self.build_groups.windows(2).any(|w| w[0] >= w[1]) {
            return Err(PakError::Invalid(
                "build_groups must be sorted and unique".into(),
            ));
        }
        for group in &self.build_groups {
            if !valid_name(group) {
                return Err(PakError::Invalid(format!("invalid build group {group:?}")));
            }
        }
        if self.distfiles.windows(2).any(|w| w[0].name >= w[1].name) {
            return Err(PakError::Invalid(
                "distfiles must be sorted by name and unique".into(),
            ));
        }
        for distfile in &self.distfiles {
            if !valid_distfile_name(&distfile.name) {
                return Err(PakError::Invalid(format!(
                    "invalid distfile name {:?}",
                    distfile.name
                )));
            }
            let expected_path = format!("distfiles/{}", distfile.name);
            if distfile.path != expected_path {
                return Err(PakError::Invalid(format!(
                    "distfile {:?} must use path {:?}",
                    distfile.name, expected_path
                )));
            }
            if !grin::is_hex_hash(&distfile.blake3) {
                return Err(PakError::Invalid(format!(
                    "distfile {:?} BLAKE3 must be 64 lowercase hex digits",
                    distfile.name
                )));
            }
            if distfile.uri.is_empty()
                || distfile
                    .uri
                    .bytes()
                    .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            {
                return Err(PakError::Invalid(format!(
                    "distfile {:?} has an invalid provenance URI",
                    distfile.name
                )));
            }
        }
        Ok(())
    }
}

fn parse_declared_eapi(recipe: &[u8]) -> Result<String, PakError> {
    let text = std::str::from_utf8(recipe)
        .map_err(|e| PakError::Invalid(format!("recipe is not UTF-8: {e}")))?;
    let mut found: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(value) = line.strip_prefix("EAPI=") {
            if found.is_some() {
                return Err(PakError::Invalid(
                    "recipe declares EAPI more than once".into(),
                ));
            }
            let value = value.trim();
            let unquoted = if value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                &value[1..value.len() - 1]
            } else {
                value
            };
            if !is_eapi(unquoted) {
                return Err(PakError::Invalid(format!(
                    "recipe EAPI assignment {unquoted:?} is not a literal decimal value"
                )));
            }
            found = Some(unquoted.to_string());
        }
    }
    found.ok_or_else(|| PakError::Invalid("recipe does not declare a literal EAPI".into()))
}

fn is_eapi(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

fn valid_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'_' | b'-'))
}

fn valid_distfile_name(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|b| !b.is_ascii_control() && b != b'/' && b != 0x5c)
}

fn regular_file(root: &Path, relative: &str) -> Result<PathBuf, PakError> {
    if !grin::is_safe_rel_path(relative) {
        return Err(PakError::Invalid(format!(
            "unsafe pak path {relative:?}"
        )));
    }
    let mut current = root.to_path_buf();
    let parts: Vec<&str> = relative.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let metadata = fs::symlink_metadata(&current).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                PakError::Invalid(format!(
                    "pak input {relative:?} is missing (while checking {})",
                    current.display()
                ))
            } else {
                io_error(&current, e)
            }
        })?;
        let is_last = index + 1 == parts.len();
        let valid = if is_last {
            metadata.file_type().is_file()
        } else {
            metadata.file_type().is_dir()
        };
        if !valid {
            return Err(PakError::Invalid(format!(
                "pak path {relative:?} contains a symlink or a non-{} component",
                if is_last { "regular file" } else { "directory" }
            )));
        }
    }
    Ok(current)
}

fn hash_file(path: &Path) -> Result<String, PakError> {
    let mut file = File::open(path).map_err(|e| io_error(path, e))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 256 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|e| io_error(path, e))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn io_error(path: &Path, source: io::Error) -> PakError {
    PakError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use grin::{Built, Compression, Fingerprint, Kind, Manifest, Origin, PackRequest, PayloadInfo, UseSet};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn sha512_hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha512::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "arena-pak-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, bytes: &[u8]) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> (TempRoot, PakDescriptor) {
        let root = TempRoot::new();
        let recipe = b"EAPI=8\nDESCRIPTION=\"example\"\n";
        let source = b"fixture source archive";
        let patch = b"--- a/example.c\n+++ b/example.c\n";
        root.write("repo/app-misc/example/example-1.0.ebuild", recipe);
        root.write("repo/app-misc/example/files/fix.patch", patch);
        root.write("distfiles/example-1.0.tar.xz", source);
        let manifest = format!(
            "AUX fix.patch {} SHA512 {}\nDIST example-1.0.tar.xz {} SHA512 {}\nEBUILD example-1.0.ebuild {} SHA512 {}\n",
            patch.len(),
            sha512_hex(patch),
            source.len(),
            sha512_hex(source),
            recipe.len(),
            sha512_hex(recipe),
        );
        root.write("metadata/Manifest", manifest.as_bytes());
        let digest = blake3::hash(source).to_hex().to_string();
        let descriptor = PakDescriptor {
            schema: 1,
            recipe: "repo/app-misc/example/example-1.0.ebuild".into(),
            eapi: "8".into(),
            eclasses: vec![],
            build_groups: vec!["c".into()],
            distfiles: vec![PakDistfile {
                name: "example-1.0.tar.xz".into(),
                path: "distfiles/example-1.0.tar.xz".into(),
                uri: "https://example.invalid/example-1.0.tar.xz".into(),
                size: source.len() as u64,
                blake3: digest,
            }],
        };
        let value = serde_json::to_value(&descriptor).unwrap();
        let bytes = grin::manifest::canonical_json(&value).unwrap();
        root.write("metadata/pak.json", &bytes);
        (root, descriptor)
    }

    fn source_manifest(recipe_digest: &str) -> Manifest {
        Manifest {
            atom: "=app-misc/example-1.0".into(),
            cp: "app-misc/example".into(),
            version: "1.0".into(),
            revision: 0,
            slot: "0".into(),
            subslot: "0".into(),
            map: "gentoo".into(),
            channel: "bootstrap".into(),
            kind: Kind::Src,
            role: None,
            origin: Origin::Local,
            loadout: None,
            patches: None,
            basis: None,
            kernel: None,
            firmware: None,
            fingerprint: Fingerprint {
                arch: "amd64".into(),
                march: "generic".into(),
                cflags: "-O2".into(),
                abi: "glibc".into(),
                use_flags: vec![],
                keywords: vec!["amd64".into()],
            },
            use_flags: UseSet::default(),
            deps: vec![],
            provides: vec![],
            conflicts: vec![],
            breaks: vec![],
            conffiles: vec![],
            alternatives: vec![],
            built: Built {
                at: "2026-12-21T00:00:00Z".into(),
                by: "pak-import 0.1.0".into(),
                recipe: format!("blake3:{recipe_digest}"),
            },
            payload: PayloadInfo {
                codec: "zstd".into(),
                level: 19,
                entries: 0,
                bytes: 0,
            },
            signer: None,
        }
    }

    #[test]
    fn loads_a_canonical_pak_and_verifies_its_inputs() {
        let (root, expected) = fixture();
        let got = PakDescriptor::load(&root.0).unwrap();
        assert_eq!(got, expected);
        let recipe_digest = hash_file(&root.0.join(&got.recipe)).unwrap();
        got.validate_for_manifest(&root.0, &source_manifest(&recipe_digest))
            .unwrap();
    }

    #[test]
    fn signed_pak_round_trips_and_inner_descriptor_matches_outer_manifest() {
        let (root, descriptor) = fixture();
        let recipe_digest = hash_file(&root.0.join(&descriptor.recipe)).unwrap();
        let manifest = source_manifest(&recipe_digest);
        let signing_key = SigningKey::from_bytes(&[19; 32]);

        let output = TempRoot::new();
        let archive = output.0.join("example-1.0.pak");
        let summary = grin::write_file(
            &archive,
            &PackRequest {
                root: &root.0,
                manifest,
                compression: Compression::default(),
                key: Some(&signing_key),
            },
        )
        .unwrap();
        assert!(summary.signed);

        let mut file = File::open(&archive).unwrap();
        let extracted = output.0.join("extracted");
        let validated =
            extract_and_validate(&mut file, &extracted, &signing_key.verifying_key()).unwrap();
        assert!(validated.summary.signed);
        assert_eq!(validated.summary.nade_id, summary.nade_id);
        assert_eq!(validated.manifest.kind, Kind::Src);
        assert!(validated.manifest.role.is_none());
        assert_eq!(validated.descriptor, descriptor);
        assert_eq!(validated.extracted_root, extracted);
    }

    #[test]
    fn signed_pak_can_be_verified_against_a_set_of_trusted_keys() {
        let (root, descriptor) = fixture();
        let recipe_digest = hash_file(&root.0.join(&descriptor.recipe)).unwrap();
        let manifest = source_manifest(&recipe_digest);
        let signing_key = SigningKey::from_bytes(&[31; 32]);
        let unrelated_key = SigningKey::from_bytes(&[37; 32]);

        let output = TempRoot::new();
        let archive = output.0.join("example-1.0.pak");
        grin::write_file(
            &archive,
            &PackRequest {
                root: &root.0,
                manifest,
                compression: Compression::default(),
                key: Some(&signing_key),
            },
        )
        .unwrap();

        let keys = [unrelated_key.verifying_key(), signing_key.verifying_key()];
        let mut file = File::open(&archive).unwrap();
        let destination = output.0.join("trusted-extract");
        let validated = extract_and_validate_any(&mut file, &destination, &keys).unwrap();
        assert_eq!(validated.descriptor, descriptor);
        assert!(validated.summary.signed);
    }

    #[test]
    fn refuses_an_unsigned_pak_when_a_trusted_key_is_required() {
        let (root, descriptor) = fixture();
        let recipe_digest = hash_file(&root.0.join(&descriptor.recipe)).unwrap();
        let manifest = source_manifest(&recipe_digest);

        let output = TempRoot::new();
        let archive = output.0.join("unsigned.pak");
        grin::write_file(
            &archive,
            &PackRequest {
                root: &root.0,
                manifest,
                compression: Compression::default(),
                key: None,
            },
        )
        .unwrap();

        let mut file = File::open(&archive).unwrap();
        let destination = output.0.join("must-not-remain");
        let trusted_key = SigningKey::from_bytes(&[23; 32]).verifying_key();
        let err = extract_and_validate(&mut file, &destination, &trusted_key).unwrap_err();
        assert!(err.to_string().contains("unsigned"));
        assert!(!destination.exists());
    }

    #[test]
    fn refuses_manifest_sha512_mismatch() {
        let (root, _) = fixture();
        let path = root.0.join("metadata/Manifest");
        let manifest = fs::read_to_string(&path).unwrap();
        let wrong = manifest.replacen(&sha512_hex(b"fixture source archive"), &"0".repeat(128), 1);
        fs::write(path, wrong).unwrap();
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("DIST \"example-1.0.tar.xz\" SHA512 mismatch"));
    }

    #[test]
    fn refuses_manifest_ebuild_sha512_mismatch() {
        let (root, _) = fixture();
        let path = root.0.join("metadata/Manifest");
        let manifest = fs::read_to_string(&path).unwrap();
        let wrong = manifest.replacen(&sha512_hex(b"EAPI=8\nDESCRIPTION=\"example\"\n"), &"0".repeat(128), 1);
        fs::write(path, wrong).unwrap();
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("EBUILD \"example-1.0.ebuild\" SHA512 mismatch"));
    }

    #[test]
    fn refuses_manifest_aux_sha512_mismatch() {
        let (root, _) = fixture();
        let path = root.0.join("metadata/Manifest");
        let manifest = fs::read_to_string(&path).unwrap();
        let wrong = manifest.replacen(&sha512_hex(b"--- a/example.c\n+++ b/example.c\n"), &"0".repeat(128), 1);
        fs::write(path, wrong).unwrap();
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("AUX \"fix.patch\" SHA512 mismatch"));
    }

    #[test]
    fn refuses_manifest_without_selected_distfile_record() {
        let (root, _) = fixture();
        let path = root.0.join("metadata/Manifest");
        let manifest = fs::read_to_string(&path).unwrap();
        let filtered = manifest
            .lines()
            .filter(|line| !line.starts_with("DIST "))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(path, filtered).unwrap();
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("no DIST record"));
    }

    #[test]
    fn refuses_noncanonical_descriptor_json() {
        let bytes = br#"{ "schema":1,"recipe":"repo/app-misc/example/example-1.0.ebuild","eapi":"8","eclasses":[],"build_groups":[],"distfiles":[]}"#;
        let err = PakDescriptor::parse(bytes).unwrap_err();
        assert!(err.to_string().contains("canonical JSON"));
    }

    #[test]
    fn refuses_a_distfile_with_wrong_bytes() {
        let (root, _) = fixture();
        root.write("distfiles/example-1.0.tar.xz", b"tampered");
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("bytes; descriptor says"));
    }

    #[test]
    fn refuses_missing_eclasses() {
        let (root, _) = fixture();
        let mut descriptor = PakDescriptor::load(&root.0).unwrap();
        descriptor.eclasses.push("toolchain-funcs".into());
        descriptor.eclasses.sort();
        let value = serde_json::to_value(&descriptor).unwrap();
        let bytes = grin::manifest::canonical_json(&value).unwrap();
        root.write("metadata/pak.json", &bytes);
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("toolchain-funcs.eclass"));
    }

    #[test]
    fn refuses_recipe_path_traversal() {
        let (root, mut descriptor) = fixture();
        descriptor.recipe = "repo/app-misc/example/../../outside.ebuild".into();
        let value = serde_json::to_value(&descriptor).unwrap();
        let bytes = grin::manifest::canonical_json(&value).unwrap();
        root.write("metadata/pak.json", &bytes);
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("safe relative path"));
    }

    #[test]
    fn refuses_recipe_and_manifest_identity_mismatch() {
        let (root, descriptor) = fixture();
        let recipe_digest = hash_file(&root.0.join(&descriptor.recipe)).unwrap();
        let mut wrong = source_manifest(&recipe_digest);
        wrong.cp = "app-editors/example".into();
        let err = descriptor.validate_for_manifest(&root.0, &wrong).unwrap_err();
        assert!(err.to_string().contains("does not match package identity"));
    }

    #[test]
    fn refuses_recipe_version_mismatch() {
        let (root, mut descriptor) = fixture();
        descriptor.recipe = "repo/app-misc/example/example-2.0.ebuild".into();
        root.write(&descriptor.recipe, b"EAPI=8\\n");
        let recipe_digest = hash_file(&root.0.join(&descriptor.recipe)).unwrap();
        let manifest = source_manifest(&recipe_digest);
        let err = descriptor.validate_for_manifest(&root.0, &manifest).unwrap_err();
        assert!(err.to_string().contains("does not match package version"));
    }

    #[test]
    fn refuses_recipe_digest_mismatch() {
        let (root, descriptor) = fixture();
        let manifest = source_manifest(&"0".repeat(64));
        let err = descriptor
            .validate_for_manifest(&root.0, &manifest)
            .unwrap_err();
        assert!(err.to_string().contains("recipe BLAKE3 mismatch"));
    }

    #[test]
    fn refuses_eapi_mismatch() {
        let (root, _) = fixture();
        let mut descriptor = PakDescriptor::load(&root.0).unwrap();
        descriptor.eapi = "7".into();
        let value = serde_json::to_value(&descriptor).unwrap();
        let bytes = grin::manifest::canonical_json(&value).unwrap();
        root.write("metadata/pak.json", &bytes);
        let err = PakDescriptor::load(&root.0).unwrap_err();
        assert!(err.to_string().contains("disagrees with recipe EAPI"));
    }
}
