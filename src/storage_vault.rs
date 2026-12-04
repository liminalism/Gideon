//! Managed content-addressed original evidence vault (`~/gideon-files`).
//!
//! Originals are stored once, keyed by their SHA-256, under
//! `<vault>/originals/sha256/<first two hex>/<sha256>[.<ext>]`. Three import
//! modes decide what happens to the file the user handed Gideon:
//!
//! * [`StorageMode::Copy`] leaves the source in place and stores a verified copy.
//! * [`StorageMode::Move`] stores the copy first and removes the source only
//!   after the stored copy has been independently re-verified.
//! * [`StorageMode::Reference`] records the source path as-is and stores nothing.
//!
//! A move is never allowed to delete evidence: any hashing, verification, or
//! path-comparison failure leaves the source untouched.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{Error, Result};

/// A batch at or above this size deserves a disk-space warning before intake.
pub const LARGE_BATCH_WARNING_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// How an imported original relates to the managed vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageMode {
    /// Keep the source and store a verified managed copy (the default).
    #[default]
    Copy,
    /// Store a verified managed copy, then remove the source.
    Move,
    /// Leave the original where it is and record a reference to it.
    Reference,
}

impl StorageMode {
    /// The stable lowercase token stored in `SQLite` `storage_mode` columns.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Reference => "reference",
        }
    }

    /// Parses a `storage_mode` token written by [`StorageMode::as_db_str`].
    #[must_use]
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s.trim() {
            "copy" => Some(Self::Copy),
            "move" => Some(Self::Move),
            "reference" => Some(Self::Reference),
            _ => None,
        }
    }
}

/// Returns the default managed-originals vault root.
///
/// Precedence: a non-empty `GIDEON_VAULT_DIR`; portable mode
/// (`GIDEON_PORTABLE=1|true` or a `.portable` marker beside the executable),
/// which keeps the vault beside the program in `<exe_dir>/gideon-files`; the
/// user's home directory (`USERPROFILE` on Windows, `HOME` elsewhere) joined
/// with `gideon-files`; and finally the application data directory.
#[must_use]
pub fn default_vault_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("GIDEON_VAULT_DIR") {
        let path = PathBuf::from(dir);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    if portable_mode() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                return parent.join("gideon-files");
            }
        }
    }
    let home = std::env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|value| !value.is_empty()));
    if let Some(home) = home {
        return PathBuf::from(home).join("gideon-files");
    }
    crate::default_data_dir().join("gideon-files")
}

fn portable_mode() -> bool {
    if let Ok(value) = std::env::var("GIDEON_PORTABLE") {
        if value == "1" || value.eq_ignore_ascii_case("true") {
            return true;
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.join(".portable")))
        .is_some_and(|marker| marker.exists())
}

/// Builds the content-addressed path for a SHA-256 under `vault_root`.
///
/// The extension, when present, is lowercased and stripped to ASCII
/// alphanumerics so an attacker-controlled filename cannot escape the vault.
#[must_use]
pub fn content_addressed_path(
    vault_root: &Path,
    sha256: &str,
    original_ext: Option<&str>,
) -> PathBuf {
    let shard: String = sha256.chars().take(2).collect();
    let mut file_name = sha256.to_owned();
    if let Some(ext) = original_ext.and_then(sanitize_extension) {
        file_name.push('.');
        file_name.push_str(&ext);
    }
    vault_root
        .join("originals")
        .join("sha256")
        .join(shard)
        .join(file_name)
}

fn sanitize_extension(ext: &str) -> Option<String> {
    let cleaned: String = ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Outcome of placing one original into the managed vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultIngestResult {
    /// Where the original can now be opened.
    pub stored_path: PathBuf,
    /// Lowercase hex SHA-256 of the original bytes.
    pub sha256: String,
    /// Size of the original in bytes.
    pub byte_length: u64,
    /// Mode the caller requested.
    pub storage_mode: StorageMode,
    /// True when an identical managed copy already existed.
    pub deduplicated: bool,
    /// True only when a verified move removed the source file.
    pub original_removed: bool,
}

/// Streams a file through SHA-256 and returns the lowercase hex digest and size.
pub fn hash_file_sha256(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total += u64::try_from(read).unwrap_or(0);
    }
    Ok((hex::encode(hasher.finalize()), total))
}

/// Re-hashes `path` and reports whether it matches `expected_sha256`.
pub fn verify_file_sha256(path: &Path, expected_sha256: &str) -> Result<bool> {
    let (actual, _) = hash_file_sha256(path)?;
    Ok(actual == expected_sha256.trim().to_ascii_lowercase())
}

/// Imports `source_path` according to `mode`.
///
/// `Move` performs the full verified copy first. It removes the source only
/// when the stored file independently re-verifies and the two canonical paths
/// differ; any mismatch or error leaves the source in place.
pub fn ingest_into_vault(
    source_path: &Path,
    vault_root: &Path,
    mode: StorageMode,
) -> Result<VaultIngestResult> {
    if mode == StorageMode::Reference {
        let (sha256, byte_length) = hash_file_sha256(source_path)?;
        return Ok(VaultIngestResult {
            stored_path: source_path.to_path_buf(),
            sha256,
            byte_length,
            storage_mode: mode,
            deduplicated: false,
            original_removed: false,
        });
    }

    let copied = copy_into_vault(source_path, vault_root, mode)?;
    if mode != StorageMode::Move {
        return Ok(copied);
    }

    let dest_verified = dest_is_verified(&copied);
    let paths_differ = match (
        source_path.canonicalize(),
        copied.stored_path.canonicalize(),
    ) {
        (Ok(source), Ok(dest)) => source != dest,
        _ => false,
    };
    let mut original_removed = false;
    if dest_verified && paths_differ {
        fs::remove_file(source_path)?;
        original_removed = true;
    }
    Ok(VaultIngestResult {
        original_removed,
        ..copied
    })
}

fn dest_is_verified(result: &VaultIngestResult) -> bool {
    if !result.stored_path.exists() {
        return false;
    }
    let length_matches = fs::metadata(&result.stored_path)
        .map(|meta| meta.len() == result.byte_length)
        .unwrap_or(false);
    length_matches && verify_file_sha256(&result.stored_path, &result.sha256).unwrap_or(false)
}

fn copy_into_vault(
    source_path: &Path,
    vault_root: &Path,
    mode: StorageMode,
) -> Result<VaultIngestResult> {
    let (sha256, byte_length) = hash_file_sha256(source_path)?;
    let extension = source_path.extension().and_then(std::ffi::OsStr::to_str);
    let dest = content_addressed_path(vault_root, &sha256, extension);

    if dest.exists() && verify_file_sha256(&dest, &sha256)? {
        return Ok(VaultIngestResult {
            stored_path: dest,
            sha256,
            byte_length,
            storage_mode: mode,
            deduplicated: true,
            original_removed: false,
        });
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = dest.with_file_name(format!("{sha256}.{}.part", Uuid::now_v7()));

    let copy_result = stream_verified_copy(source_path, &temp_path, &sha256, byte_length);
    if let Err(error) = copy_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    match fs::rename(&temp_path, &dest) {
        Ok(()) => {}
        Err(rename_error) => {
            // Another writer may have completed the same content-addressed file.
            if dest.exists() && verify_file_sha256(&dest, &sha256).unwrap_or(false) {
                let _ = fs::remove_file(&temp_path);
                return Ok(VaultIngestResult {
                    stored_path: dest,
                    sha256,
                    byte_length,
                    storage_mode: mode,
                    deduplicated: true,
                    original_removed: false,
                });
            }
            let _ = fs::remove_file(&temp_path);
            return Err(Error::Io(rename_error));
        }
    }

    Ok(VaultIngestResult {
        stored_path: dest,
        sha256,
        byte_length,
        storage_mode: mode,
        deduplicated: false,
        original_removed: false,
    })
}

fn stream_verified_copy(
    source_path: &Path,
    temp_path: &Path,
    expected_sha256: &str,
    expected_length: u64,
) -> Result<()> {
    let mut source = File::open(source_path)?;
    let mut temp = File::options()
        .write(true)
        .create_new(true)
        .open(temp_path)?;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        temp.write_all(&buffer[..read])?;
    }
    temp.flush()?;
    temp.sync_all()?;
    drop(temp);

    let (actual_sha256, actual_length) = hash_file_sha256(temp_path)?;
    if actual_sha256 != expected_sha256 || actual_length != expected_length {
        return Err(Error::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "vault copy verification failed for `{}`: expected {expected_sha256} \
                 ({expected_length} bytes), got {actual_sha256} ({actual_length} bytes)",
                source_path.display()
            ),
        )));
    }
    Ok(())
}

/// Disk-space summary shown before a batch is imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchStoragePreflight {
    /// Number of files in the batch.
    pub file_count: usize,
    /// Total bytes in the batch.
    pub total_bytes: u64,
    /// Human-readable warning when the batch is large and will be copied.
    pub large_batch_warning: Option<String>,
}

/// Summarizes a batch and warns when a non-reference mode will store a large
/// managed copy that may not fit beside the user's existing gate files.
#[must_use]
pub fn preflight_batch_storage(
    total_bytes: u64,
    file_count: usize,
    mode: StorageMode,
) -> BatchStoragePreflight {
    let large_batch_warning = if mode != StorageMode::Reference
        && total_bytes >= LARGE_BATCH_WARNING_BYTES
    {
        Some(format!(
            "Large {} batch: {file_count} files totalling {}. Gideon will keep a managed copy in \
             the vault, so make sure the vault drive has at least that much free space (or choose \
             reference mode to leave the originals in place).",
            mode.as_db_str(),
            human_bytes(total_bytes)
        ))
    } else {
        None
    };
    BatchStoragePreflight {
        file_count,
        total_bytes,
        large_batch_warning,
    }
}

fn human_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    if bytes >= GIB {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= MIB {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha_of(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    #[test]
    fn storage_mode_round_trips_through_db_tokens() {
        for mode in [StorageMode::Copy, StorageMode::Move, StorageMode::Reference] {
            assert_eq!(StorageMode::from_db_str(mode.as_db_str()), Some(mode));
        }
        assert_eq!(StorageMode::default(), StorageMode::Copy);
        assert_eq!(StorageMode::from_db_str("unknown"), None);
        assert_eq!(StorageMode::from_db_str(" move "), Some(StorageMode::Move));
    }

    #[test]
    fn content_addressed_path_shards_and_sanitizes_extension() {
        let root = Path::new("/vault");
        let sha = "ab12cd34";
        let path = content_addressed_path(root, sha, Some(".PDF"));
        assert_eq!(path, root.join("originals/sha256/ab/ab12cd34.pdf"));
        let path = content_addressed_path(root, sha, Some("../../evil"));
        assert_eq!(path, root.join("originals/sha256/ab/ab12cd34.evil"));
        let path = content_addressed_path(root, sha, None);
        assert_eq!(path, root.join("originals/sha256/ab/ab12cd34"));
    }

    #[test]
    fn hashing_and_verification_agree_on_file_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("sample.bin");
        let bytes = vec![7_u8; 200_000];
        fs::write(&file, &bytes).expect("write");
        let (sha, len) = hash_file_sha256(&file).expect("hash");
        assert_eq!(sha, sha_of(&bytes));
        assert_eq!(len, 200_000);
        assert!(verify_file_sha256(&file, &sha).expect("verify"));
        assert!(verify_file_sha256(&file, &sha.to_uppercase()).expect("verify uppercase"));
        assert!(!verify_file_sha256(&file, &"0".repeat(64)).expect("verify mismatch"));
    }

    #[test]
    fn copy_mode_stores_and_deduplicates_without_removing_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("original.txt");
        fs::write(&source, b"evidence bytes").expect("write source");
        let vault = dir.path().join("vault");

        let first = ingest_into_vault(&source, &vault, StorageMode::Copy).expect("first ingest");
        assert_eq!(first.storage_mode, StorageMode::Copy);
        assert!(!first.deduplicated);
        assert!(!first.original_removed);
        assert!(source.exists());
        assert!(first.stored_path.exists());
        assert_eq!(
            fs::read(&first.stored_path).expect("read stored"),
            b"evidence bytes"
        );

        let second = ingest_into_vault(&source, &vault, StorageMode::Copy).expect("second ingest");
        assert!(second.deduplicated);
        assert_eq!(second.stored_path, first.stored_path);
        assert_eq!(second.sha256, first.sha256);
        assert!(source.exists());
    }

    #[test]
    fn move_mode_removes_source_only_after_verified_copy() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("move-me.pdf");
        fs::write(&source, b"move evidence").expect("write source");
        let vault = dir.path().join("vault");

        let result = ingest_into_vault(&source, &vault, StorageMode::Move).expect("move");
        assert_eq!(result.storage_mode, StorageMode::Move);
        assert!(result.original_removed);
        assert!(!source.exists());
        assert!(result.stored_path.exists());
        assert!(verify_file_sha256(&result.stored_path, &result.sha256).expect("verify"));
    }

    #[test]
    fn move_mode_keeps_source_when_ingesting_a_file_already_in_the_vault() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vault = dir.path().join("vault");
        let source = dir.path().join("original.bin");
        fs::write(&source, b"already managed").expect("write");
        let first = ingest_into_vault(&source, &vault, StorageMode::Copy).expect("copy");

        let result =
            ingest_into_vault(&first.stored_path, &vault, StorageMode::Move).expect("move");
        assert!(!result.original_removed);
        assert!(first.stored_path.exists());
    }

    #[test]
    fn reference_mode_stores_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("referenced.bin");
        fs::write(&source, b"reference").expect("write");
        let vault = dir.path().join("vault");

        let result = ingest_into_vault(&source, &vault, StorageMode::Reference).expect("reference");
        assert_eq!(result.stored_path, source);
        assert_eq!(result.storage_mode, StorageMode::Reference);
        assert!(!result.deduplicated);
        assert!(!result.original_removed);
        assert!(!vault.exists());
    }

    #[test]
    fn preflight_warns_only_for_large_non_reference_batches() {
        let small = preflight_batch_storage(1024, 2, StorageMode::Copy);
        assert!(small.large_batch_warning.is_none());

        let large = preflight_batch_storage(LARGE_BATCH_WARNING_BYTES, 10, StorageMode::Move);
        assert_eq!(large.file_count, 10);
        assert_eq!(large.total_bytes, LARGE_BATCH_WARNING_BYTES);
        let warning = large.large_batch_warning.expect("warning");
        assert!(warning.contains("move"));
        assert!(warning.contains("10 files"));

        let reference =
            preflight_batch_storage(LARGE_BATCH_WARNING_BYTES * 2, 10, StorageMode::Reference);
        assert!(reference.large_batch_warning.is_none());
    }
}
