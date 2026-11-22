#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![allow(missing_docs)]

fn main() {
    let database = std::env::args_os().nth(1).map_or_else(
        gideon::gui::Workspace::default_database_path,
        std::path::PathBuf::from,
    );
    gideon::gui::liminal::run(&database);
}
