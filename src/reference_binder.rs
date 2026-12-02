//! Local Reference Binder — workstation-local PDF lookup completely outside
//! `evidence.sqlite` and `office.sqlite`.
//!
//! Public defenders routinely keep a folder of 5–15 reference PDFs on their
//! laptop (sentencing guidelines grid, rules of evidence cheat sheet,
//! *Padilla* immigration consequences chart, pattern criminal jury
//! instructions). This module persists the pinned folder path in a small local
//! workstation preference file (`gideon-local-prefs.json` beside the workspace
//! database, overridable via `GIDEON_REFERENCE_DIR`) and lists PDFs for
//! instant in-app viewing via `exprim`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Workstation-local preferences that must never live inside a shared office or
/// case database (for example a laptop-specific Reference Binder folder).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDeskPrefs {
    /// Pinned local directory holding courtroom reference PDFs.
    #[serde(default)]
    pub reference_binder_dir: Option<PathBuf>,
}

/// One PDF file discovered inside the local Reference Binder directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceBinderEntry {
    /// Display name relative to the Reference Binder root.
    pub relative_label: String,
    /// Absolute path on disk.
    pub path: PathBuf,
    /// File size in bytes.
    pub byte_length: u64,
}

/// Returns the local preference file path placed beside `db_path`.
#[must_use]
pub fn prefs_path_beside(db_path: &Path) -> PathBuf {
    let dir = db_path.parent().unwrap_or_else(|| Path::new("."));
    dir.join("gideon-local-prefs.json")
}

/// Loads local workstation preferences, honoring `GIDEON_REFERENCE_DIR` when set.
#[must_use]
pub fn load_local_prefs(db_path: &Path) -> LocalDeskPrefs {
    let mut prefs = fs::read_to_string(prefs_path_beside(db_path))
        .ok()
        .and_then(|raw| serde_json::from_str::<LocalDeskPrefs>(&raw).ok())
        .unwrap_or_default();
    if let Ok(env_dir) = std::env::var("GIDEON_REFERENCE_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            prefs.reference_binder_dir = Some(PathBuf::from(trimmed));
        }
    }
    prefs
}

/// Saves local workstation preferences beside `db_path`.
pub fn save_local_prefs(db_path: &Path, prefs: &LocalDeskPrefs) -> std::io::Result<()> {
    let path = prefs_path_beside(db_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(prefs).map_err(std::io::Error::other)?;
    fs::write(path, body)
}

/// Recursively lists `.pdf` files inside `root` (up to 4 levels deep), sorted
/// deterministically by relative path.
#[must_use]
pub fn list_reference_pdfs(root: &Path) -> Vec<ReferenceBinderEntry> {
    let mut out = Vec::new();
    collect_pdfs(root, root, 0, &mut out);
    out.sort_by(|a, b| {
        a.relative_label
            .to_ascii_lowercase()
            .cmp(&b.relative_label.to_ascii_lowercase())
    });
    out
}

fn collect_pdfs(root: &Path, dir: &Path, depth: usize, out: &mut Vec<ReferenceBinderEntry>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_pdfs(root, &path, depth + 1, out);
        } else if meta.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            let relative_label = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(ReferenceBinderEntry {
                relative_label,
                path,
                byte_length: meta.len(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_reference_pdfs_recursively_and_persists_prefs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let binder = dir.path().join("binder");
        fs::create_dir_all(binder.join("sentencing")).expect("mkdir");
        fs::write(binder.join("rules_of_evidence.pdf"), b"%PDF-1.4").expect("write pdf 1");
        fs::write(binder.join("sentencing").join("grid_2026.pdf"), b"%PDF-1.4")
            .expect("write pdf 2");
        fs::write(binder.join("notes.txt"), b"ignore").expect("write txt");

        let found = list_reference_pdfs(&binder);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].relative_label, "rules_of_evidence.pdf");
        assert_eq!(found[1].relative_label, "sentencing/grid_2026.pdf");

        let db_path = dir.path().join("evidence.sqlite");
        let prefs = LocalDeskPrefs {
            reference_binder_dir: Some(binder.clone()),
        };
        save_local_prefs(&db_path, &prefs).expect("save prefs");
        let loaded = load_local_prefs(&db_path);
        assert_eq!(loaded.reference_binder_dir, Some(binder));
    }
}
