//! Standalone Discovery Companion / Evidence Intake desktop (`gideon-intake`).
//!
//! Launches the `liminalkit` shell in strict `IntakeOnly` mode: opens only
//! `evidence.sqlite` (never `office.sqlite`), with zero interop with
//! `gideon-office`, focused on video, audio, and document processing, viewers
//! with `Ctrl+F`, discovery search, and trial preparation.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![allow(missing_docs)]

fn main() {
    let database = std::env::args_os().nth(1).map_or_else(
        gideon::default_desktop_database_path,
        std::path::PathBuf::from,
    );
    if let Some(parent) = database.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let data_dir = database
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(gideon::default_data_dir, std::path::Path::to_path_buf);
    let _ = gideon::temp_export::cleanup_private_temp_exports(&data_dir, None);
    gideon::gui::liminal::run_intake_only(&database);
    let _ = gideon::temp_export::cleanup_private_temp_exports(&data_dir, None);
}
