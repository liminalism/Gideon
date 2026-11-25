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
    gideon::gui::liminal::run(&database);
}
