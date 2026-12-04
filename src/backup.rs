//! Coordinated online SQLite backup and portable `.zip` workspace restore.
//!
//! A backup is taken while the case is open: each database is copied with
//! `SQLite`'s online backup API into a private scratch directory, so an active
//! WAL does not produce a torn snapshot. The snapshots, managed originals,
//! optional derived artifacts, and a JSON manifest with every file's SHA-256
//! are written into one `.zip` and renamed into place atomically.
//!
//! Restore validates the manifest schema and every extracted file's digest
//! before accepting it. Archive paths are checked with `enclosed_name`, so a
//! malicious `../` entry cannot escape the target directories. Managed
//! original paths recorded in `source_locations` are rewritten to the new
//! vault, which is what makes a restore onto a different computer usable
//! immediately.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{Error, Result};
use crate::storage_vault::{content_addressed_path, hash_file_sha256};

/// Manifest schema identifier written into every backup archive.
pub const BACKUP_SCHEMA_VERSION: &str = "gideon-backup-v1";

/// What a backup should include beyond the case databases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupOptions {
    /// Archive the managed originals stored in the vault.
    pub include_managed_originals: bool,
    /// Archive derived artifacts from the intake artifacts root.
    pub include_artifacts: bool,
}

impl Default for BackupOptions {
    fn default() -> Self {
        Self {
            include_managed_originals: true,
            include_artifacts: false,
        }
    }
}

/// One archived file and the digest that proves it survived intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupFileEntry {
    /// Path inside the zip, using forward slashes.
    pub archive_path: String,
    /// Lowercase hex SHA-256 of the archived bytes.
    pub sha256: String,
    /// Size of the archived file in bytes.
    pub byte_length: u64,
}

/// An original that was referenced in place and therefore is not in the zip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalFileRef {
    /// Case that owns the source.
    pub case_id: String,
    /// Source identifier.
    pub source_id: String,
    /// Display name recorded for the source.
    pub logical_name: String,
    /// Path that must still be reachable on the restoring computer.
    pub original_path: String,
    /// Lowercase hex SHA-256 of the referenced bytes.
    pub sha256: String,
    /// Size of the referenced file in bytes.
    pub byte_length: u64,
}

/// The JSON index at the root of every backup archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    /// Schema identifier; must equal [`BACKUP_SCHEMA_VERSION`].
    pub schema: String,
    /// Gideon version that produced the archive.
    pub gideon_version: String,
    /// UTC creation timestamp in `YYYY-MM-DDTHH:MM:SSZ` form.
    pub created_at: String,
    /// `PRAGMA user_version` of the evidence database snapshot.
    pub evidence_schema_version: i64,
    /// `PRAGMA user_version` of the office database snapshot, when present.
    pub office_schema_version: Option<i64>,
    /// SHA-256 of the archived `evidence.sqlite`.
    pub evidence_db_sha256: String,
    /// SHA-256 of the archived `office.sqlite`, when present.
    pub office_db_sha256: Option<String>,
    /// Managed originals under `originals/sha256/...`.
    pub managed_originals: Vec<BackupFileEntry>,
    /// Derived artifacts under `artifacts/...`.
    pub artifacts: Vec<BackupFileEntry>,
    /// Referenced originals that are not inside the archive.
    pub external_references: Vec<ExternalFileRef>,
}

/// What a restore actually placed on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// Manifest read from the archive.
    pub manifest: BackupManifest,
    /// Restored evidence database path.
    pub restored_evidence_db: PathBuf,
    /// Restored office database path, when the archive had one.
    pub restored_office_db: Option<PathBuf>,
    /// Number of managed originals extracted into the target vault.
    pub restored_originals_count: usize,
    /// `source_locations` rows rewritten to the target vault.
    pub relinked_managed_locations: usize,
    /// Referenced originals the user must still supply on this computer.
    pub external_references: Vec<ExternalFileRef>,
}

/// Creates a portable backup archive and returns the manifest it wrote.
///
/// The databases are snapshotted with `SQLite`'s online backup API, so this is
/// safe while they are open in WAL mode. The archive is first written to a
/// temporary file beside `archive_path` and then renamed into place.
pub fn create_backup_archive(
    evidence_db: &Path,
    office_db: Option<&Path>,
    vault_root: Option<&Path>,
    artifacts_root: Option<&Path>,
    archive_path: &Path,
    options: &BackupOptions,
) -> Result<BackupManifest> {
    let scratch = ScratchDir::new()?;
    let evidence_snapshot = scratch.path.join("evidence.sqlite");
    snapshot_database(evidence_db, &evidence_snapshot)?;

    let evidence_connection = Connection::open(&evidence_snapshot)?;
    let evidence_schema_version = pragma_user_version(&evidence_connection)?;
    let external_references = read_reference_locations(&evidence_connection)?;
    drop(evidence_connection);

    let office_snapshot = match office_db.filter(|path| path.exists()) {
        Some(path) => {
            let snapshot = scratch.path.join("office.sqlite");
            snapshot_database(path, &snapshot)?;
            Some(snapshot)
        }
        None => None,
    };
    let office_schema_version = match office_snapshot.as_deref() {
        Some(path) => {
            let connection = Connection::open(path)?;
            Some(pragma_user_version(&connection)?)
        }
        None => None,
    };

    let (evidence_db_sha256, _) = hash_file_sha256(&evidence_snapshot)?;
    let office_db_sha256 = match office_snapshot.as_deref() {
        Some(path) => Some(hash_file_sha256(path)?.0),
        None => None,
    };

    let mut originals: Vec<(PathBuf, BackupFileEntry)> = Vec::new();
    if options.include_managed_originals
        && let Some(root) = vault_root
    {
        let shard_root = root.join("originals").join("sha256");
        if shard_root.exists() {
            for path in collect_files(&shard_root)? {
                let archive_path = archive_relative_path(root, &path)?;
                let (sha256, byte_length) = hash_file_sha256(&path)?;
                originals.push((
                    path,
                    BackupFileEntry {
                        archive_path,
                        sha256,
                        byte_length,
                    },
                ));
            }
        }
    }

    let mut artifacts: Vec<(PathBuf, BackupFileEntry)> = Vec::new();
    if options.include_artifacts
        && let Some(root) = artifacts_root
        && root.exists()
    {
        for path in collect_files(root)? {
            let relative = archive_relative_path(root, &path)?;
            let archive_path = format!("artifacts/{relative}");
            let (sha256, byte_length) = hash_file_sha256(&path)?;
            artifacts.push((
                path,
                BackupFileEntry {
                    archive_path,
                    sha256,
                    byte_length,
                },
            ));
        }
    }

    let manifest = BackupManifest {
        schema: BACKUP_SCHEMA_VERSION.to_owned(),
        gideon_version: env!("CARGO_PKG_VERSION").to_owned(),
        created_at: utc_timestamp_now(),
        evidence_schema_version,
        office_schema_version,
        evidence_db_sha256,
        office_db_sha256,
        managed_originals: originals.iter().map(|(_, entry)| entry.clone()).collect(),
        artifacts: artifacts.iter().map(|(_, entry)| entry.clone()).collect(),
        external_references,
    };

    write_backup_archive(
        archive_path,
        &evidence_snapshot,
        office_snapshot.as_deref(),
        &originals,
        &artifacts,
        &manifest,
    )?;
    Ok(manifest)
}

/// Restores a backup archive into a fresh data directory and vault root.
///
/// Every archive entry is path-checked and every extracted file is verified
/// against the manifest. A tampered archive fails, and files extracted before
/// the failure are removed.
pub fn restore_backup_archive(
    archive_path: &Path,
    target_data_dir: &Path,
    target_vault_root: &Path,
) -> Result<RestoreReport> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file).map_err(zip_error)?;

    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(zip_error)?;
        if entry.enclosed_name().is_none() {
            return Err(invalid_data(format!(
                "backup entry `{}` escapes the restore directory",
                entry.name()
            )));
        }
    }

    let manifest = read_manifest(&mut archive)?;
    if manifest.schema != BACKUP_SCHEMA_VERSION {
        return Err(invalid_data(format!(
            "unsupported backup schema `{}`; expected `{BACKUP_SCHEMA_VERSION}`",
            manifest.schema
        )));
    }

    fs::create_dir_all(target_data_dir)?;
    fs::create_dir_all(target_vault_root)?;

    let evidence_target = target_data_dir.join("evidence.sqlite");
    let office_target = target_data_dir.join("office.sqlite");
    let mut created: Vec<PathBuf> = Vec::new();

    let outcome = extract_archive_contents(
        &mut archive,
        &manifest,
        target_data_dir,
        target_vault_root,
        &mut created,
    );
    let (_, office_restored, originals_restored, _) = match outcome {
        Ok(counts) => counts,
        Err(error) => {
            for path in created.iter().rev() {
                let _ = fs::remove_file(path);
            }
            return Err(error);
        }
    };

    let relinked = relink_managed_locations(&evidence_target, target_vault_root)?;
    Ok(RestoreReport {
        external_references: manifest.external_references.clone(),
        manifest,
        restored_evidence_db: evidence_target,
        restored_office_db: office_restored.then_some(office_target),
        restored_originals_count: originals_restored,
        relinked_managed_locations: relinked,
    })
}

fn extract_archive_contents(
    archive: &mut ZipArchive<File>,
    manifest: &BackupManifest,
    target_data_dir: &Path,
    target_vault_root: &Path,
    created: &mut Vec<PathBuf>,
) -> Result<(bool, bool, usize, usize)> {
    let originals: BTreeMap<String, BackupFileEntry> = manifest
        .managed_originals
        .iter()
        .cloned()
        .map(|entry| (entry.archive_path.clone(), entry))
        .collect();
    let artifacts: BTreeMap<String, BackupFileEntry> = manifest
        .artifacts
        .iter()
        .cloned()
        .map(|entry| (entry.archive_path.clone(), entry))
        .collect();

    let evidence_target = target_data_dir.join("evidence.sqlite");
    let office_target = target_data_dir.join("office.sqlite");
    let mut evidence_restored = false;
    let mut office_restored = false;
    let mut originals_restored = 0_usize;
    let mut artifacts_restored = 0_usize;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let archive_name = normalized_path(&name);
        match archive_name.as_str() {
            "manifest.json" => {}
            "evidence.sqlite" => {
                extract_verified(&mut entry, &evidence_target, &manifest.evidence_db_sha256)?;
                created.push(evidence_target.clone());
                evidence_restored = true;
            }
            "office.sqlite" => {
                let expected = manifest.office_db_sha256.as_deref().ok_or_else(|| {
                    invalid_data("backup contains office.sqlite without a manifest digest")
                })?;
                extract_verified(&mut entry, &office_target, expected)?;
                created.push(office_target.clone());
                office_restored = true;
            }
            _ => {
                if let Some(expected) = originals.get(&archive_name) {
                    let target = join_archive_path(target_vault_root, &archive_name);
                    extract_verified(&mut entry, &target, &expected.sha256)?;
                    created.push(target);
                    originals_restored += 1;
                } else if let Some(expected) = artifacts.get(&archive_name) {
                    let target = join_archive_path(target_data_dir, &archive_name);
                    extract_verified(&mut entry, &target, &expected.sha256)?;
                    created.push(target);
                    artifacts_restored += 1;
                } else if archive_name.starts_with("originals/")
                    || archive_name.starts_with("artifacts/")
                {
                    return Err(invalid_data(format!(
                        "backup entry `{archive_name}` is not listed in the manifest"
                    )));
                }
            }
        }
    }
    if !evidence_restored {
        return Err(invalid_data("backup has no evidence.sqlite"));
    }
    if originals_restored != originals.len() {
        return Err(invalid_data(format!(
            "backup manifest lists {} managed originals but the archive held {originals_restored}",
            originals.len()
        )));
    }
    if artifacts_restored != artifacts.len() {
        return Err(invalid_data(format!(
            "backup manifest lists {} artifacts but the archive held {artifacts_restored}",
            artifacts.len()
        )));
    }
    Ok((
        evidence_restored,
        office_restored,
        originals_restored,
        artifacts_restored,
    ))
}

fn write_backup_archive(
    archive_path: &Path,
    evidence_snapshot: &Path,
    office_snapshot: Option<&Path>,
    originals: &[(PathBuf, BackupFileEntry)],
    artifacts: &[(PathBuf, BackupFileEntry)],
    manifest: &BackupManifest,
) -> Result<()> {
    if let Some(parent) = archive_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let file_name = archive_path
        .file_name()
        .unwrap_or_else(|| OsStr::new("backup.zip"))
        .to_string_lossy();
    let temp_path = archive_path.with_file_name(format!(".{file_name}.{}.tmp", Uuid::now_v7()));

    let write_result = write_zip_contents(
        &temp_path,
        evidence_snapshot,
        office_snapshot,
        originals,
        artifacts,
        manifest,
    );
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    if let Err(rename_error) = fs::rename(&temp_path, archive_path) {
        if archive_path.exists() {
            fs::remove_file(archive_path)?;
            fs::rename(&temp_path, archive_path)?;
        } else {
            let _ = fs::remove_file(&temp_path);
            return Err(Error::Io(rename_error));
        }
    }
    Ok(())
}

fn write_zip_contents(
    temp_path: &Path,
    evidence_snapshot: &Path,
    office_snapshot: Option<&Path>,
    originals: &[(PathBuf, BackupFileEntry)],
    artifacts: &[(PathBuf, BackupFileEntry)],
    manifest: &BackupManifest,
) -> Result<()> {
    let file = File::create(temp_path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o600);

    add_path_to_zip(&mut zip, "evidence.sqlite", evidence_snapshot, options)?;
    if let Some(office) = office_snapshot {
        add_path_to_zip(&mut zip, "office.sqlite", office, options)?;
    }
    for (path, entry) in originals {
        add_path_to_zip(&mut zip, &entry.archive_path, path, options)?;
    }
    for (path, entry) in artifacts {
        add_path_to_zip(&mut zip, &entry.archive_path, path, options)?;
    }
    let manifest_bytes = serde_json::to_vec_pretty(manifest)?;
    zip.start_file("manifest.json", options)
        .map_err(zip_error)?;
    zip.write_all(&manifest_bytes)?;
    zip.finish().map_err(zip_error)?;
    Ok(())
}

fn add_path_to_zip(
    zip: &mut ZipWriter<File>,
    archive_name: &str,
    path: &Path,
    options: SimpleFileOptions,
) -> Result<()> {
    zip.start_file(archive_name, options).map_err(zip_error)?;
    let mut source = File::open(path)?;
    io::copy(&mut source, zip)?;
    Ok(())
}

fn snapshot_database(source: &Path, destination: &Path) -> Result<()> {
    let source = Connection::open(source)?;
    let mut destination = Connection::open(destination)?;
    {
        let backup = rusqlite::backup::Backup::new(&source, &mut destination)?;
        backup.run_to_completion(64, Duration::from_millis(10), None)?;
    }
    Ok(())
}

fn pragma_user_version(connection: &Connection) -> Result<i64> {
    Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

fn read_reference_locations(connection: &Connection) -> Result<Vec<ExternalFileRef>> {
    let mode_expression = storage_mode_expression(connection, "sl")?;
    let sql = format!(
        "SELECT sl.case_id, sl.source_id, s.logical_name, sl.path, s.sha256, s.byte_length, \
                {mode_expression} \
         FROM source_locations sl JOIN sources s ON s.id = sl.source_id \
         ORDER BY sl.case_id, sl.source_id"
    );
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query([])?;
    let mut references = Vec::new();
    while let Some(row) = rows.next()? {
        let mode: String = row.get(6)?;
        if mode != "reference" {
            continue;
        }
        let byte_length: i64 = row.get(5)?;
        references.push(ExternalFileRef {
            case_id: row.get(0)?,
            source_id: row.get(1)?,
            logical_name: row.get(2)?,
            original_path: row.get(3)?,
            sha256: row.get(4)?,
            byte_length: u64::try_from(byte_length).unwrap_or(0),
        });
    }
    Ok(references)
}

fn storage_mode_expression(connection: &Connection, alias: &str) -> Result<String> {
    if table_has_column(connection, "source_locations", "storage_mode")? {
        return Ok(format!("{alias}.storage_mode"));
    }
    if table_exists(connection, "production_deliveries")? {
        return Ok(format!(
            "COALESCE((SELECT pd.storage_mode FROM production_deliveries pd \
              WHERE pd.source_id = {alias}.source_id \
              ORDER BY pd.received_at DESC, pd.id DESC LIMIT 1), 'reference')"
        ));
    }
    Ok("'reference'".to_owned())
}

fn table_has_column(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn table_exists(connection: &Connection, table: &str) -> Result<bool> {
    let count: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn collect_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_files_into(root, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_files_into(directory: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(directory)?.collect::<std::result::Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            collect_files_into(&path, files)?;
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn archive_relative_path(root: &Path, path: &Path) -> Result<String> {
    let relative = path.strip_prefix(root).map_err(|_| {
        invalid_data(format!(
            "`{}` is not inside `{}`",
            path.display(),
            root.display()
        ))
    })?;
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    Ok(parts.join("/"))
}

fn normalized_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn join_archive_path(base: &Path, archive_name: &str) -> PathBuf {
    let mut target = base.to_path_buf();
    // Treat both separators as separators and drop any parent component, so a
    // name crafted for one platform cannot traverse on another.
    for segment in archive_name.split(['/', '\\']) {
        if segment.is_empty() || segment == "." || segment == ".." {
            continue;
        }
        target.push(segment);
    }
    target
}

fn read_manifest(archive: &mut ZipArchive<File>) -> Result<BackupManifest> {
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        if normalized_path(&name) == "manifest.json" {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            return serde_json::from_slice(&bytes).map_err(Error::from);
        }
    }
    Err(invalid_data("backup archive has no manifest.json"))
}

fn extract_verified<R: Read>(reader: &mut R, target: &Path, expected_sha256: &str) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = target
        .file_name()
        .unwrap_or_else(|| OsStr::new("entry"))
        .to_string_lossy();
    let temp_path = target.with_file_name(format!(".{file_name}.{}.part", Uuid::now_v7()));

    let write_result = write_verified_file(reader, &temp_path, expected_sha256);
    match write_result {
        Ok(()) => {
            if target.exists() {
                fs::remove_file(target)?;
            }
            if let Err(error) = fs::rename(&temp_path, target) {
                let _ = fs::remove_file(&temp_path);
                return Err(Error::Io(error));
            }
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            Err(error)
        }
    }
}

fn write_verified_file<R: Read>(
    reader: &mut R,
    temp_path: &Path,
    expected_sha256: &str,
) -> Result<()> {
    let mut output = File::create(temp_path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    output.flush()?;
    output.sync_all()?;
    drop(output);

    let actual = hex::encode(hasher.finalize());
    if actual != expected_sha256.trim().to_ascii_lowercase() {
        return Err(invalid_data(format!(
            "backup file `{}` failed SHA-256 verification",
            temp_path.display()
        )));
    }
    Ok(())
}

fn relink_managed_locations(evidence_db: &Path, vault_root: &Path) -> Result<usize> {
    if !evidence_db.exists() {
        return Ok(0);
    }
    let mut connection = Connection::open(evidence_db)?;
    let mode_expression = storage_mode_expression(&connection, "sl")?;
    let sql = format!(
        "SELECT sl.source_id, sl.path, s.sha256, {mode_expression} \
         FROM source_locations sl JOIN sources s ON s.id = sl.source_id"
    );
    let rows: Vec<(String, String, String, String)> = {
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query([])?;
        let mut collected = Vec::new();
        while let Some(row) = rows.next()? {
            collected.push((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
        }
        collected
    };

    let transaction = connection.transaction()?;
    let mut relinked = 0_usize;
    for (source_id, old_path, sha256, mode) in rows {
        let mode_points_at_vault = matches!(mode.as_str(), "copy" | "move");
        let managed = find_managed_original(vault_root, &sha256).or_else(|| {
            let extension = Path::new(&old_path).extension().and_then(OsStr::to_str);
            let candidate = content_addressed_path(vault_root, &sha256, extension);
            (mode_points_at_vault || candidate.exists()).then_some(candidate)
        });
        let Some(managed) = managed else {
            continue;
        };
        if managed == PathBuf::from(&old_path) {
            continue;
        }
        transaction.execute(
            "UPDATE source_locations SET path = ?1 WHERE source_id = ?2",
            params![managed.to_string_lossy(), source_id],
        )?;
        relinked += 1;
    }
    transaction.commit()?;
    Ok(relinked)
}

fn find_managed_original(vault_root: &Path, sha256: &str) -> Option<PathBuf> {
    let shard: String = sha256.chars().take(2).collect();
    let directory = vault_root.join("originals").join("sha256").join(shard);
    let mut matches: Vec<PathBuf> = fs::read_dir(directory)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| {
                        name == sha256
                            || name
                                .strip_prefix(sha256)
                                .is_some_and(|rest| rest.starts_with('.'))
                    })
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn utc_timestamp_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format_utc(seconds)
}

fn format_utc(seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::MAX);
    let remainder = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = remainder / 3_600;
    let minute = (remainder % 3_600) / 60;
    let second = remainder % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

// Howard Hinnant's days-to-civil conversion, valid for the whole proleptic
// Gregorian calendar and needing no external date crate.
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

fn zip_error(error: zip::result::ZipError) -> Error {
    Error::Io(io::Error::other(error.to_string()))
}

fn invalid_data(message: impl Into<String>) -> Error {
    Error::Io(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("gideon-backup-{}", Uuid::now_v7()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha256(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn len_i64(bytes: &[u8]) -> i64 {
        i64::try_from(bytes.len()).expect("length fits")
    }

    fn create_evidence_db(
        path: &Path,
        managed_path: &Path,
        managed_bytes: &[u8],
        external_path: &Path,
        external_bytes: &[u8],
    ) {
        let connection = Connection::open(path).expect("open evidence");
        connection
            .execute_batch(
                "CREATE TABLE sources (
                     id TEXT PRIMARY KEY,
                     case_id TEXT NOT NULL,
                     logical_name TEXT NOT NULL,
                     sha256 TEXT NOT NULL,
                     byte_length INTEGER NOT NULL
                 );
                 CREATE TABLE source_locations (
                     source_id TEXT PRIMARY KEY,
                     case_id TEXT NOT NULL,
                     path TEXT NOT NULL,
                     storage_mode TEXT NOT NULL DEFAULT 'reference'
                 );",
            )
            .expect("schema");
        connection
            .execute(
                "INSERT INTO sources VALUES ('source-managed', 'case-1', 'managed.pdf', ?1, ?2)",
                params![sha256(managed_bytes), len_i64(managed_bytes)],
            )
            .expect("insert managed source");
        connection
            .execute(
                "INSERT INTO sources VALUES ('source-external', 'case-1', 'external.pdf', ?1, ?2)",
                params![sha256(external_bytes), len_i64(external_bytes)],
            )
            .expect("insert external source");
        connection
            .execute(
                "INSERT INTO source_locations VALUES ('source-managed', 'case-1', ?1, 'copy')",
                params![managed_path.to_string_lossy()],
            )
            .expect("insert managed location");
        connection
            .execute(
                "INSERT INTO source_locations VALUES ('source-external', 'case-1', ?1, 'reference')",
                params![external_path.to_string_lossy()],
            )
            .expect("insert external location");
    }

    fn create_office_db(path: &Path) {
        let connection = Connection::open(path).expect("open office");
        connection
            .execute_batch("PRAGMA user_version = 5; CREATE TABLE matters (id TEXT PRIMARY KEY);")
            .expect("office schema");
    }

    #[test]
    fn backup_options_default_to_originals_and_no_artifacts() {
        let options = BackupOptions::default();
        assert!(options.include_managed_originals);
        assert!(!options.include_artifacts);
    }

    #[test]
    fn utc_timestamp_formats_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn round_trip_restores_databases_originals_and_relinks_managed_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("data dir");
        let evidence = data.join("evidence.sqlite");
        let office = data.join("office.sqlite");

        let managed_bytes = b"managed original bytes";
        let external_bytes = b"external original bytes";
        let external_path = dir.path().join("outside").join("external.pdf");
        fs::create_dir_all(external_path.parent().expect("parent")).expect("outside dir");
        fs::write(&external_path, external_bytes).expect("write external");

        let vault = dir.path().join("vault");
        let managed_path = content_addressed_path(&vault, &sha256(managed_bytes), Some("pdf"));
        fs::create_dir_all(managed_path.parent().expect("shard")).expect("shard dir");
        fs::write(&managed_path, managed_bytes).expect("write managed");

        create_evidence_db(
            &evidence,
            &managed_path,
            managed_bytes,
            &external_path,
            external_bytes,
        );
        create_office_db(&office);

        let archive = dir.path().join("out").join("backup.zip");
        let manifest = create_backup_archive(
            &evidence,
            Some(&office),
            Some(&vault),
            None,
            &archive,
            &BackupOptions::default(),
        )
        .expect("create backup");

        assert_eq!(manifest.schema, BACKUP_SCHEMA_VERSION);
        assert_eq!(manifest.evidence_schema_version, 0);
        assert_eq!(manifest.office_schema_version, Some(5));
        assert_eq!(manifest.managed_originals.len(), 1);
        assert!(manifest.artifacts.is_empty());
        assert_eq!(manifest.external_references.len(), 1);
        assert_eq!(manifest.external_references[0].source_id, "source-external");
        assert_eq!(
            manifest.external_references[0].original_path,
            external_path.to_string_lossy()
        );
        assert!(manifest.created_at.ends_with('Z'));

        let target_data = dir.path().join("computer-2").join("data");
        let target_vault = dir.path().join("computer-2").join("vault");
        let report =
            restore_backup_archive(&archive, &target_data, &target_vault).expect("restore");

        assert_eq!(
            report.restored_evidence_db,
            target_data.join("evidence.sqlite")
        );
        assert_eq!(
            report.restored_office_db,
            Some(target_data.join("office.sqlite"))
        );
        assert_eq!(report.restored_originals_count, 1);
        assert_eq!(report.relinked_managed_locations, 1);
        assert_eq!(report.external_references, manifest.external_references);

        let connection = Connection::open(&report.restored_evidence_db).expect("open restored");
        let managed_restored: String = connection
            .query_row(
                "SELECT path FROM source_locations WHERE source_id = 'source-managed'",
                [],
                |row| row.get(0),
            )
            .expect("managed path");
        assert!(Path::new(&managed_restored).starts_with(&target_vault));
        assert!(Path::new(&managed_restored).exists());
        assert_eq!(
            fs::read(&managed_restored).expect("read restored"),
            managed_bytes
        );
        let external_restored: String = connection
            .query_row(
                "SELECT path FROM source_locations WHERE source_id = 'source-external'",
                [],
                |row| row.get(0),
            )
            .expect("external path");
        assert_eq!(external_restored, external_path.to_string_lossy());

        let office_version: i64 = Connection::open(target_data.join("office.sqlite"))
            .expect("open office")
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("office version");
        assert_eq!(office_version, 5);
    }

    #[test]
    fn artifacts_are_optional_and_restored_when_requested() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("data dir");
        let evidence = data.join("evidence.sqlite");
        let managed = dir.path().join("managed.bin");
        let external = dir.path().join("external.bin");
        fs::write(&managed, b"managed").expect("managed");
        fs::write(&external, b"external").expect("external");
        let vault = dir.path().join("vault");
        let managed_in_vault = content_addressed_path(&vault, &sha256(b"managed"), None);
        fs::create_dir_all(managed_in_vault.parent().expect("shard")).expect("shard");
        fs::write(&managed_in_vault, b"managed").expect("vault file");
        create_evidence_db(&evidence, &managed, b"managed", &external, b"external");

        let artifacts_root = dir.path().join("artifacts-root");
        fs::create_dir_all(artifacts_root.join("job-1")).expect("artifacts dir");
        fs::write(
            artifacts_root.join("job-1").join("derived.json"),
            b"{\"x\":1}",
        )
        .expect("artifact");

        let archive = dir.path().join("backup.zip");
        let options = BackupOptions {
            include_managed_originals: false,
            include_artifacts: true,
        };
        let manifest = create_backup_archive(
            &evidence,
            None,
            Some(&vault),
            Some(&artifacts_root),
            &archive,
            &options,
        )
        .expect("create backup");
        assert!(manifest.managed_originals.is_empty());
        assert_eq!(manifest.artifacts.len(), 1);
        assert_eq!(
            manifest.artifacts[0].archive_path,
            "artifacts/job-1/derived.json"
        );

        let target_data = dir.path().join("target-data");
        let target_vault = dir.path().join("target-vault");
        let report =
            restore_backup_archive(&archive, &target_data, &target_vault).expect("restore");
        assert_eq!(report.restored_originals_count, 0);
        assert_eq!(
            fs::read(
                target_data
                    .join("artifacts")
                    .join("job-1")
                    .join("derived.json")
            )
            .expect("artifact restored"),
            b"{\"x\":1}"
        );
    }

    #[test]
    fn tampered_archive_entry_is_rejected_and_not_left_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        fs::create_dir_all(&data).expect("data dir");
        let evidence = data.join("evidence.sqlite");
        let managed = dir.path().join("managed.bin");
        let external = dir.path().join("external.bin");
        fs::write(&managed, b"managed").expect("managed");
        fs::write(&external, b"external").expect("external");
        create_evidence_db(&evidence, &managed, b"managed", &external, b"external");

        let archive = dir.path().join("backup.zip");
        create_backup_archive(
            &evidence,
            None,
            None,
            None,
            &archive,
            &BackupOptions::default(),
        )
        .expect("create backup");
        rewrite_zip_entry(&archive, "evidence.sqlite", b"tampered database bytes");

        let target_data = dir.path().join("target-data");
        let target_vault = dir.path().join("target-vault");
        let error = restore_backup_archive(&archive, &target_data, &target_vault)
            .expect_err("tampered archive must fail");
        assert!(error.to_string().contains("verification"));
        assert!(!target_data.join("evidence.sqlite").exists());
    }

    #[test]
    fn zip_slip_entry_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let archive = dir.path().join("evil.zip");
        let file = File::create(&archive).expect("create zip");
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        zip.start_file("../escape.txt", options).expect("entry");
        zip.write_all(b"escape").expect("write");
        zip.finish().expect("finish");

        let error = restore_backup_archive(
            &archive,
            &dir.path().join("target"),
            &dir.path().join("vault"),
        )
        .expect_err("zip slip must fail");
        assert!(error.to_string().contains("escapes"));
    }

    fn rewrite_zip_entry(archive: &Path, entry_name: &str, replacement: &[u8]) {
        let file = File::open(archive).expect("open archive");
        let mut source = ZipArchive::new(file).expect("read archive");
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for index in 0..source.len() {
            let mut entry = source.by_index(index).expect("entry");
            let name = entry.name().to_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).expect("read entry");
            entries.push((name, bytes));
        }
        drop(source);

        let replacement_path = archive.with_extension("rewritten.zip");
        let output = File::create(&replacement_path).expect("create rewritten");
        let mut zip = ZipWriter::new(output);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(name.clone(), options).expect("start");
            if name == entry_name {
                zip.write_all(replacement).expect("write replacement");
            } else {
                zip.write_all(&bytes).expect("write original");
            }
        }
        zip.finish().expect("finish rewritten");
        fs::remove_file(archive).expect("remove old");
        fs::rename(replacement_path, archive).expect("rename rewritten");
    }
}
