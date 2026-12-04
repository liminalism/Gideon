//! Private app-local temporary HTML print exports with randomized filenames and cleanup.
//!
//! Print previews are written under `<data_dir>/exports-temp` rather than the
//! operating system's shared temporary directory. The filename is a random
//! UUIDv7, so it carries no client, case, or source identifier, and the
//! directory is created owner-only on Unix. Callers are expected to remove the
//! file after use and may sweep stale exports with
//! [`cleanup_private_temp_exports`].

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use uuid::Uuid;

use crate::error::Result;

/// Name of the private export directory inside the application data directory.
pub const TEMP_EXPORTS_DIR_NAME: &str = "exports-temp";

/// Creates and returns `<data_dir>/exports-temp`, owner-only on Unix.
pub fn private_temp_export_dir(data_dir: &Path) -> Result<PathBuf> {
    let dir = data_dir.join(TEMP_EXPORTS_DIR_NAME);
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

/// Writes `html` to a randomly named file in the private export directory.
///
/// The returned path is `<data_dir>/exports-temp/gideon-<uuid_v7>.html`. The
/// system temporary directory is never used.
pub fn write_private_temp_html(data_dir: &Path, html: &str) -> Result<PathBuf> {
    let dir = private_temp_export_dir(data_dir)?;
    let path = dir.join(format!("gideon-{}.html", Uuid::now_v7()));
    fs::write(&path, html)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(path)
}

/// Deletes files inside `<data_dir>/exports-temp`.
///
/// With `max_age_secs` as `None` every file is removed. With `Some(seconds)`,
/// only files whose modification time is older than that many seconds are
/// removed. Returns the number of files deleted. The directory itself is kept.
pub fn cleanup_private_temp_exports(data_dir: &Path, max_age_secs: Option<u64>) -> Result<usize> {
    let dir = data_dir.join(TEMP_EXPORTS_DIR_NAME);
    if !dir.exists() {
        return Ok(0);
    }
    let now = SystemTime::now();
    let mut removed = 0_usize;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() && !file_type.is_symlink() {
            continue;
        }
        if let Some(max_age) = max_age_secs {
            let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
                continue;
            };
            let old_enough = now
                .duration_since(modified)
                .map(|age| age >= Duration::from_secs(max_age))
                .unwrap_or(false);
            if !old_enough {
                continue;
            }
        }
        fs::remove_file(entry.path())?;
        removed += 1;
    }
    Ok(removed)
}

/// Confidentiality and storage disclosures shown to users.
///
/// Each entry is a stable key and a concise plain-language statement.
pub const CONFIDENTIALITY_DISCLOSURES: &[(&str, &str)] = &[
    (
        "encryption_at_rest",
        "Gideon does not yet encrypt its databases or managed originals at the application level. \
         Protect this computer with full-disk encryption (BitLocker on Windows, FileVault on \
         macOS, LUKS on Linux) and a password-protected operating-system account, because anyone \
         who can read the disk can read case data.",
    ),
    (
        "acting_as_authorship",
        "Acting As records who authored a change; it is not authenticated multi-user access \
         control. Use separate operating-system accounts where real separation between people is \
         needed.",
    ),
    (
        "external_applications",
        "Opening a file in an external application or printing through a browser may leave \
         recent-file entries, thumbnails, or browser caches on this computer outside Gideon's \
         control.",
    ),
    (
        "offline_operation",
        "Gideon runs offline and sends no automatic crash reports or case-data telemetry. \
         Anything you choose to share leaves the computer only because you export or send it.",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn modified(path: &Path) -> SystemTime {
        fs::metadata(path)
            .expect("metadata")
            .modified()
            .expect("modified")
    }

    #[test]
    fn export_directory_is_private_on_unix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let export_dir = private_temp_export_dir(dir.path()).expect("create export dir");
        assert_eq!(export_dir, dir.path().join(TEMP_EXPORTS_DIR_NAME));
        assert!(export_dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&export_dir).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn html_exports_have_randomized_paths_without_identifiers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = write_private_temp_html(dir.path(), "<html>one</html>").expect("write one");
        let second = write_private_temp_html(dir.path(), "<html>two</html>").expect("write two");
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(dir.path().join(TEMP_EXPORTS_DIR_NAME).as_path()));
        let name = first.file_name().expect("name").to_string_lossy();
        assert!(name.starts_with("gideon-"));
        assert!(name.ends_with(".html"));
        assert!(!name.contains("case"));
        assert_eq!(fs::read_to_string(&first).expect("read"), "<html>one</html>");
    }

    #[test]
    fn cleanup_removes_everything_when_age_is_unbounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_private_temp_html(dir.path(), "a").expect("a");
        write_private_temp_html(dir.path(), "b").expect("b");
        let removed = cleanup_private_temp_exports(dir.path(), None).expect("cleanup");
        assert_eq!(removed, 2);
        let export_dir = dir.path().join(TEMP_EXPORTS_DIR_NAME);
        assert_eq!(fs::read_dir(export_dir).expect("read dir").count(), 0);
    }

    #[test]
    fn cleanup_respects_max_age() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old = write_private_temp_html(dir.path(), "old").expect("old");
        let fresh = write_private_temp_html(dir.path(), "fresh").expect("fresh");
        // A file with a one-hour max age is fresh.
        let removed = cleanup_private_temp_exports(dir.path(), Some(3600)).expect("cleanup fresh");
        assert_eq!(removed, 0);
        assert!(old.exists() && fresh.exists());

        // Zero max age treats any file that is not from the future as stale.
        let removed = cleanup_private_temp_exports(dir.path(), Some(0)).expect("cleanup all");
        assert_eq!(removed, 2);
        assert!(!old.exists() && !fresh.exists());
        assert!(modified(dir.path()).elapsed().is_ok());
    }

    #[test]
    fn disclosures_cover_the_four_confidentiality_topics() {
        assert_eq!(CONFIDENTIALITY_DISCLOSURES.len(), 4);
        let keys: Vec<&str> = CONFIDENTIALITY_DISCLOSURES.iter().map(|(key, _)| *key).collect();
        assert!(keys.contains(&"encryption_at_rest"));
        assert!(keys.contains(&"acting_as_authorship"));
        assert!(keys.contains(&"external_applications"));
        assert!(keys.contains(&"offline_operation"));
        let encryption = CONFIDENTIALITY_DISCLOSURES
            .iter()
            .find(|(key, _)| *key == "encryption_at_rest")
            .map(|(_, text)| *text)
            .expect("encryption disclosure");
        assert!(encryption.contains("BitLocker"));
        assert!(encryption.contains("FileVault"));
        assert!(encryption.contains("LUKS"));
    }
}
