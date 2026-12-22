// SPDX-License-Identifier: GPL-2.0-or-later
//! Install a dependency closure by resolving signed channel entries to signed
//! binary nades. Downloads are content-addressed and validated before merge.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ed25519_dalek::VerifyingKey;
use grin::{Kind, Origin};

use crate::channel::{self, Loaded, NadeEntry};
use crate::error::{Error, Result};
use crate::merge::{self, MergeOptions, MergeReport};
use crate::resolve;

const NADE_CACHE: &str = "var/lib/arena/cache/nades";
static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

/// Options shared with the existing local-file merge command.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuildOptions {
    pub override_existing: bool,
}

/// The outcome for one member of a resolved dependency closure.
#[derive(Debug)]
pub struct PackageResult {
    pub atom: String,
    pub nade_id: String,
    pub cache_hit: bool,
    pub already_installed: bool,
    pub merge: Option<MergeReport>,
}

/// The completed package sequence for one requested atom.
#[derive(Debug)]
pub struct BuildReport {
    pub channel: String,
    pub signed: String,
    pub recovered: Option<crate::journal::RecoveryReport>,
    /// Packages are listed and merged in dependency-first order.
    pub packages: Vec<PackageResult>,
}

struct Prepared {
    atom: String,
    nade_id: String,
    cache_hit: bool,
    already_installed: bool,
    path: Option<PathBuf>,
    key: Option<VerifyingKey>,
}

/// Resolve an atom against the configured, already-synced channel; download and
/// validate the full closure before installing any member of it.
pub fn build_from_channel(
    root: &Path,
    atom: &str,
    booted: Option<&str>,
    options: &BuildOptions,
) -> Result<BuildReport> {
    // Finish a previous interrupted transaction before reading installed state.
    // journal::recover is called under the same root lock used by merge/remove.
    let recovered = {
        let _guard = crate::lock::lock(root)?;
        crate::journal::recover(root, booted)?
    };

    let config = crate::config::read(root);
    let channel_name = config.channel.as_deref().ok_or_else(|| {
        Error::Resolve("no CHANNEL is set in /etc/arena/arena.conf; configure a channel and run arena sync".into())
    })?;
    let site = config.site.as_deref().ok_or_else(|| {
        Error::Channel("no SITE is set in /etc/arena/arena.conf".into())
    })?;

    let loaded = channel::load(root, channel_name)?;
    channel::check_pin(
        &loaded.index.fingerprint,
        config.fingerprint.as_deref(),
        channel_name,
    )?;

    let trusted = channel::load_trusted(root)?;
    if trusted.is_empty() {
        return Err(Error::Channel(
            "no trusted builder keys; put the builder public key(s) in /etc/arena/trusted/*.pub".into(),
        ));
    }

    let records = crate::installed::list(root)?;
    let roots = [atom.to_string()];
    let resolution = resolve::resolve(&loaded, &records, &roots)?;

    let cache_dir = root.join(NADE_CACHE);
    fs::create_dir_all(&cache_dir).map_err(|e| io_error(&cache_dir, e))?;

    // Prepare and verify every archive first. A bad download, signature, hash or
    // manifest therefore cannot leave a partially installed dependency closure.
    let mut prepared = Vec::with_capacity(resolution.order.len());
    for key in &resolution.order {
        let chosen = resolution.chosen.get(key).ok_or_else(|| {
            Error::Resolve(format!("resolver returned a missing package for {}:{}", key.0, key.1))
        })?;
        let entry = &chosen.entry;
        let already_installed = records.iter().any(|record| {
            record.cp == entry.cp
                && record.slot == entry.slot
                && record.nade_id == entry.nade_id
        });
        if already_installed {
            prepared.push(Prepared {
                atom: entry.atom.clone(),
                nade_id: entry.nade_id.clone(),
                cache_hit: false,
                already_installed: true,
                path: None,
                key: None,
            });
            continue;
        }

        let (path, signing_key, cache_hit) =
            ensure_archive(&cache_dir, site, &loaded, entry, &trusted)?;
        prepared.push(Prepared {
            atom: entry.atom.clone(),
            nade_id: entry.nade_id.clone(),
            cache_hit,
            already_installed: false,
            path: Some(path),
            key: Some(signing_key),
        });
    }

    // Keep using the same locked, journalled installer as the local-file build.
    // A failure part-way through is safe to retry: matching installed nade_ids
    // are recognized above and skipped on the next invocation.
    let mut packages = Vec::with_capacity(prepared.len());
    for item in prepared {
        let merge = match (item.path.as_deref(), item.key.as_ref()) {
            (Some(path), Some(key)) => Some(
                merge::merge_with(
                    root,
                    path,
                    Some(key),
                    booted,
                    &MergeOptions {
                        override_existing: options.override_existing,
                    },
                )?,
            ),
            (None, None) => None,
            _ => return Err(Error::Install("internal build state is incomplete".into())),
        };
        packages.push(PackageResult {
            atom: item.atom,
            nade_id: item.nade_id,
            cache_hit: item.cache_hit,
            already_installed: item.already_installed,
            merge,
        });
    }

    Ok(BuildReport {
        channel: loaded.channel,
        signed: loaded.signed,
        recovered,
        packages,
    })
}

fn ensure_archive(
    cache_dir: &Path,
    site: &str,
    loaded: &Loaded,
    entry: &NadeEntry,
    trusted: &[VerifyingKey],
) -> Result<(PathBuf, VerifyingKey, bool)> {
    let cached = cache_dir.join(format!("{}.nade", entry.nade_id));
    match fs::symlink_metadata(&cached) {
        Ok(metadata) if metadata.file_type().is_file() => {
            if let Ok(key) = verify_archive(&cached, loaded, entry, trusted) {
                return Ok((cached, key, true));
            }
            fs::remove_file(&cached).map_err(|e| io_error(&cached, e))?;
        }
        Ok(metadata) if metadata.file_type().is_symlink() => {
            // Never follow an unexpected cache symlink.
            fs::remove_file(&cached).map_err(|e| io_error(&cached, e))?;
        }
        Ok(_) => {
            return Err(Error::Channel(format!(
                "nade cache path {} exists but is not a regular file",
                cached.display()
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(&cached, error)),
    }

    let temporary = fresh_temp_path(cache_dir, "nade");
    let download = download_entry(site, entry, &temporary);
    if let Err(error) = download {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }

    let signing_key = match verify_archive(&temporary, loaded, entry, trusted) {
        Ok(key) => key,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
    };

    fs::rename(&temporary, &cached).map_err(|e| {
        let _ = fs::remove_file(&temporary);
        io_error(&cached, e)
    })?;
    Ok((cached, signing_key, false))
}

fn download_entry(site: &str, entry: &NadeEntry, destination: &Path) -> Result<()> {
    if entry.parts.is_empty() {
        return channel::fetch_release_asset(site, &entry.release, &entry.asset, destination);
    }

    let mut archive = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|e| io_error(destination, e))?;

    let mut total = 0u64;
    for part in &entry.parts {
        let part_path = fresh_temp_path(
            destination.parent().unwrap_or_else(|| Path::new(".")),
            "part",
        );
        let fetch = channel::fetch_release_asset(site, &entry.release, &part.asset, &part_path);
        if let Err(error) = fetch {
            let _ = fs::remove_file(&part_path);
            return Err(error);
        }

        let append_result = append_and_check_part(&part_path, &mut archive, part.size, &part.blake3);
        let _ = fs::remove_file(&part_path);
        let actual = append_result?;
        total = total.checked_add(actual).ok_or_else(|| {
            Error::Channel(format!("part sizes overflow while assembling {}", entry.atom))
        })?;
        if total > entry.size {
            return Err(Error::Channel(format!(
                "{}: assembled parts exceed the declared nade size {}",
                entry.atom, entry.size
            )));
        }
    }

    archive.sync_all().map_err(|e| io_error(destination, e))?;
    if total != entry.size {
        return Err(Error::Channel(format!(
            "{}: assembled {} bytes, channel shard declares {}",
            entry.atom, total, entry.size
        )));
    }
    Ok(())
}

fn append_and_check_part(
    path: &Path,
    destination: &mut File,
    expected_size: u64,
    expected_hash: &str,
) -> Result<u64> {
    let mut source = File::open(path).map_err(|e| io_error(path, e))?;
    let mut hasher = blake3::Hasher::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 256 * 1024];
    loop {
        let count = source.read(&mut buffer).map_err(|e| io_error(path, e))?;
        if count == 0 {
            break;
        }
        total = total.checked_add(count as u64).ok_or_else(|| {
            Error::Channel(format!("{}: part size overflow", path.display()))
        })?;
        hasher.update(&buffer[..count]);
        destination
            .write_all(&buffer[..count])
            .map_err(|e| io_error(path, e))?;
    }
    let actual_hash = hasher.finalize().to_hex().to_string();
    if total != expected_size {
        return Err(Error::Channel(format!(
            "{}: part is {total} bytes, channel shard declares {expected_size}",
            path.display()
        )));
    }
    if actual_hash != expected_hash {
        return Err(Error::Channel(format!(
            "{}: part BLAKE3 is {actual_hash}, channel shard declares {expected_hash}",
            path.display()
        )));
    }
    Ok(total)
}

fn verify_archive(
    path: &Path,
    loaded: &Loaded,
    entry: &NadeEntry,
    trusted: &[VerifyingKey],
) -> Result<VerifyingKey> {
    let metadata = fs::metadata(path).map_err(|e| io_error(path, e))?;
    if metadata.len() != entry.size {
        return Err(Error::Channel(format!(
            "{}: downloaded nade is {} bytes, signed channel entry declares {}",
            entry.atom,
            metadata.len(),
            entry.size
        )));
    }

    let mut file = File::open(path).map_err(|e| io_error(path, e))?;
    let mut last_signature_error = "no trusted key matches the channel signer".to_string();
    for key in trusted {
        file.seek(SeekFrom::Start(0)).map_err(|e| io_error(path, e))?;
        match grin::verify(&mut file, Some(key)) {
            Ok(verified) => {
                if !verified.signed {
                    return Err(Error::Channel(format!("{}: unsigned nades are refused", entry.atom)));
                }
                let actual_id = verified.nade_id_hex();
                if actual_id != entry.nade_id {
                    return Err(Error::Channel(format!(
                        "{}: verified nade_id {actual_id} differs from the signed shard's {}",
                        entry.atom, entry.nade_id
                    )));
                }
                if verified.bytes != entry.size {
                    return Err(Error::Channel(format!(
                        "{}: verifier counted {} bytes, signed shard declares {}",
                        entry.atom, verified.bytes, entry.size
                    )));
                }
                validate_manifest(&verified.opened.manifest, loaded, entry)?;
                return Ok(key.clone());
            }
            Err(error) => last_signature_error = error.to_string(),
        }
    }

    Err(Error::Channel(format!(
        "{}: nade signature does not verify under any trusted builder key: {}",
        entry.atom, last_signature_error
    )))
}

fn validate_manifest(manifest: &grin::Manifest, loaded: &Loaded, entry: &NadeEntry) -> Result<()> {
    let mismatch = if manifest.atom != entry.atom {
        Some("atom")
    } else if manifest.cp != entry.cp {
        Some("cp")
    } else if manifest.version != entry.version {
        Some("version")
    } else if manifest.revision != entry.revision {
        Some("revision")
    } else if manifest.slot != entry.slot {
        Some("slot")
    } else if manifest.subslot != entry.subslot {
        Some("subslot")
    } else if manifest.role.as_ref() != Some(&entry.role) {
        Some("role")
    } else if manifest.kind != Kind::Bin {
        Some("kind (expected bin)")
    } else if manifest.origin != Origin::Release {
        Some("origin (expected release)")
    } else if manifest.channel != loaded.channel {
        Some("channel")
    } else if manifest.loadout.as_deref() != Some(loaded.index.design.blake3.as_str()) {
        Some("loadout design hash")
    } else if manifest.fingerprint != loaded.index.fingerprint {
        Some("platform fingerprint")
    } else if manifest.use_flags != entry.use_set {
        Some("USE set")
    } else if manifest.deps != entry.deps {
        Some("dependencies")
    } else if manifest.provides != entry.provides {
        Some("provides")
    } else if manifest.conflicts != entry.conflicts {
        Some("conflicts")
    } else if manifest.breaks != entry.breaks {
        Some("breaks")
    } else {
        None
    };
    if let Some(field) = mismatch {
        return Err(Error::Channel(format!(
            "{}: signed nade manifest {field} does not match its signed channel entry",
            entry.atom
        )));
    }
    Ok(())
}

fn fresh_temp_path(directory: &Path, label: &str) -> PathBuf {
    loop {
        let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            ".{label}.tmp-{}-{serial}",
            std::process::id()
        ));
        if !path.exists() {
            return path;
        }
    }
}

fn io_error(path: &Path, error: std::io::Error) -> Error {
    Error::Channel(format!("{}: {error}", path.display()))
}
