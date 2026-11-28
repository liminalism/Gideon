//! Windows per-user installation helpers shared by `gideon-installer` and
//! `gideon-uninstaller`.

pub mod speech_fetch;
pub mod tensorrt_fetch;

#[cfg(windows)]
fn download_agent() -> ureq::Agent {
    use std::time::Duration;
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .proxy(ureq::Proxy::try_from_env())
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        // Allow long transfers while bounding each stalled network read.
        .timeout_per_read(Some(Duration::from_secs(60)))
        .timeout_per_write(Some(Duration::from_secs(60)))
        .user_agent(concat!("gideon-installer/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// Shared marker filename proving a directory is a Gideon installation root.
pub const INSTALL_MARKER: &str = ".gideon-install";

/// Validates that `path` is a Gideon installation directory created by this
/// installer (never a drive root, user data directory, or arbitrary folder).
pub fn is_safe_install_root(path: &std::path::Path) -> bool {
    if !path.is_absolute() || !path.join(INSTALL_MARKER).is_file() {
        return false;
    }
    if path.components().count() < 3 || path.parent().is_none() {
        return false;
    }
    let desktop_bin = if cfg!(windows) {
        "bin/gideon-desktop.exe"
    } else {
        "bin/gideon-desktop"
    };
    path.join(desktop_bin).is_file() && path.join("package-manifest.json").is_file()
}

#[cfg(target_os = "windows")]
pub mod win_utils {
    //! Win32/COM utilities for per-user installation under `%LOCALAPPDATA%\Programs\Gideon`.

    use std::ffi::c_void;
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize, IPersistFile,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, IShellLinkW, KNOWN_FOLDER_FLAG,
        SHGetKnownFolderPath, ShellLink,
    };
    use windows::core::{GUID, Interface, PCWSTR};

    /// Display name used in shortcuts and Windows Apps & Features.
    pub const PRODUCT_NAME: &str = "Gideon";
    /// Per-user Windows Uninstall registry key.
    pub const UNINSTALL_SUBKEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Gideon";

    /// Encodes a path as a NUL-terminated UTF-16 string.
    pub fn to_wide(path: &Path) -> Vec<u16> {
        path.to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Encodes a Rust string slice as a NUL-terminated UTF-16 string.
    pub fn to_wide_str(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Resolves one Windows Known Folder path via `SHGetKnownFolderPath`.
    pub fn known_folder_path(id: &GUID) -> Option<PathBuf> {
        unsafe {
            let pwstr = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
            let result = pwstr.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(pwstr.as_ptr().cast::<c_void>()));
            result
        }
    }

    /// Default program install root: `%LOCALAPPDATA%\Programs\Gideon`.
    pub fn default_install_path() -> PathBuf {
        known_folder_path(&FOLDERID_LocalAppData).map_or_else(
            || PathBuf::from(r"C:\Gideon"),
            |p| p.join("Programs").join(PRODUCT_NAME),
        )
    }

    /// Default user case-data directory: `%LOCALAPPDATA%\Gideon` (preserved across upgrades/uninstalls).
    pub fn default_data_path() -> PathBuf {
        known_folder_path(&FOLDERID_LocalAppData)
            .map_or_else(gideon::default_data_dir, |p| p.join(PRODUCT_NAME))
    }

    /// Desktop shortcut path (`Desktop\Gideon.lnk`).
    pub fn desktop_shortcut_path() -> Option<PathBuf> {
        known_folder_path(&FOLDERID_Desktop).map(|p| p.join("Gideon.lnk"))
    }

    /// Start Menu shortcut path (`Start Menu\Programs\Gideon\Gideon.lnk`).
    pub fn start_menu_shortcut_path() -> Option<PathBuf> {
        known_folder_path(&FOLDERID_Programs).map(|p| p.join(PRODUCT_NAME).join("Gideon.lnk"))
    }

    /// Creates a Windows `.lnk` shell shortcut via COM `IShellLinkW`.
    pub fn create_windows_shortcut(
        target: &Path,
        arguments: &str,
        shortcut_path: &Path,
        working_dir: &Path,
        icon_path: &Path,
    ) -> Result<(), String> {
        let _com = ComGuard::init_sta();
        unsafe {
            let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("creating shell link: {e:?}"))?;

            let target_wide = to_wide(target);
            shell_link
                .SetPath(PCWSTR::from_raw(target_wide.as_ptr()))
                .map_err(|e| format!("setting shortcut target: {e:?}"))?;

            let args_wide = to_wide_str(arguments);
            shell_link
                .SetArguments(PCWSTR::from_raw(args_wide.as_ptr()))
                .map_err(|e| format!("setting shortcut arguments: {e:?}"))?;

            let working_wide = to_wide(working_dir);
            shell_link
                .SetWorkingDirectory(PCWSTR::from_raw(working_wide.as_ptr()))
                .map_err(|e| format!("setting shortcut working dir: {e:?}"))?;

            let icon_wide = to_wide(icon_path);
            shell_link
                .SetIconLocation(PCWSTR::from_raw(icon_wide.as_ptr()), 0)
                .map_err(|e| format!("setting shortcut icon: {e:?}"))?;

            let persist_file: IPersistFile = shell_link
                .cast()
                .map_err(|e| format!("casting shortcut to IPersistFile: {e:?}"))?;

            let shortcut_wide = to_wide(shortcut_path);
            persist_file
                .Save(PCWSTR::from_raw(shortcut_wide.as_ptr()), true)
                .map_err(|e| format!("saving shortcut: {e:?}"))?;
        }
        Ok(())
    }

    /// Registers Gideon in `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Gideon`.
    pub fn write_uninstall_entry(install_path: &Path, version: &str) {
        let _ = try_write_uninstall_entry(install_path, version);
    }

    fn try_write_uninstall_entry(install_path: &Path, version: &str) -> windows::core::Result<()> {
        let subkey = to_wide_str(UNINSTALL_SUBKEY);
        let mut hkey = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(subkey.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &raw mut hkey,
                None,
            )
            .ok()?;
        }

        let display_name = format!("{PRODUCT_NAME} {version}");
        let icon_path = install_path.join("Gideon.ico").display().to_string();
        let uninstall_str = install_path
            .join("gideon-uninstaller.exe")
            .display()
            .to_string();
        let quiet_uninstall_str = format!("\"{uninstall_str}\" --quiet");
        let install_loc = install_path.display().to_string();

        set_reg_sz(hkey, "DisplayName", &display_name);
        set_reg_sz(hkey, "DisplayVersion", version);
        set_reg_sz(hkey, "DisplayIcon", &icon_path);
        set_reg_sz(hkey, "Publisher", "Gideon contributors");
        set_reg_sz(hkey, "InstallLocation", &install_loc);
        set_reg_sz(hkey, "UninstallString", &format!("\"{uninstall_str}\""));
        set_reg_sz(hkey, "QuietUninstallString", &quiet_uninstall_str);
        set_reg_dword(hkey, "NoModify", 1);
        set_reg_dword(hkey, "NoRepair", 1);

        unsafe { RegCloseKey(hkey).ok() }
    }

    fn set_reg_sz(hkey: HKEY, name: &str, value: &str) {
        let name_w = to_wide_str(name);
        let value_w: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes =
            unsafe { std::slice::from_raw_parts(value_w.as_ptr().cast::<u8>(), value_w.len() * 2) };
        unsafe {
            let _ = RegSetValueExW(
                hkey,
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                REG_SZ,
                Some(bytes),
            );
        }
    }

    fn set_reg_dword(hkey: HKEY, name: &str, value: u32) {
        let name_w = to_wide_str(name);
        let bytes = value.to_le_bytes();
        unsafe {
            let _ = RegSetValueExW(
                hkey,
                PCWSTR::from_raw(name_w.as_ptr()),
                None,
                REG_DWORD,
                Some(&bytes),
            );
        }
    }

    /// Removes the per-user Uninstall registry key.
    pub fn delete_uninstall_entry() {
        let subkey = to_wide_str(UNINSTALL_SUBKEY);
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR::from_raw(subkey.as_ptr()));
        }
    }

    /// Reads the registered `InstallLocation` from HKCU, when present.
    pub fn read_install_location() -> Option<PathBuf> {
        let subkey = to_wide_str(UNINSTALL_SUBKEY);
        let mut hkey = HKEY::default();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(subkey.as_ptr()),
                None,
                KEY_READ,
                &raw mut hkey,
            )
        };
        if opened != ERROR_SUCCESS {
            return None;
        }

        let value_name = to_wide_str("InstallLocation");
        let mut buf = vec![0_u16; 520];
        let mut data_size = u32::try_from(buf.len() * 2).ok()?;
        let mut kind = REG_VALUE_TYPE::default();
        let queried = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::from_raw(value_name.as_ptr()),
                None,
                Some(&raw mut kind),
                Some(buf.as_mut_ptr().cast::<u8>()),
                Some(&raw mut data_size),
            )
        };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if queried != ERROR_SUCCESS {
            return None;
        }
        let char_count = (data_size as usize / 2).saturating_sub(1);
        let s = String::from_utf16_lossy(&buf[..char_count]);
        (!s.is_empty()).then(|| PathBuf::from(s))
    }

    /// Acquires a per-session named mutex so two installers cannot race on the same target.
    pub fn try_single_instance() -> Option<SingleInstanceGuard> {
        let name = to_wide_str("Local\\GideonWindowsInstaller");
        let handle = unsafe { CreateMutexW(None, true, PCWSTR::from_raw(name.as_ptr())) }.ok()?;
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        Some(SingleInstanceGuard(handle))
    }

    /// RAII handle for the single-instance mutex.
    pub struct SingleInstanceGuard(HANDLE);

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    struct ComGuard {
        initialized: bool,
    }

    impl ComGuard {
        fn init_sta() -> Self {
            let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
            Self { initialized }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.initialized {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{INSTALL_MARKER, is_safe_install_root};

    #[test]
    fn deletion_guard_rejects_missing_marker_and_shallow_paths() {
        let root =
            std::env::temp_dir().join(format!("gideon-uninstall-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let desktop_bin = if cfg!(windows) {
            "bin/gideon-desktop.exe"
        } else {
            "bin/gideon-desktop"
        };
        std::fs::write(root.join(desktop_bin), []).unwrap();
        std::fs::write(root.join("package-manifest.json"), "{}").unwrap();
        assert!(!is_safe_install_root(&root));
        std::fs::write(root.join(INSTALL_MARKER), "Gideon").unwrap();
        assert!(is_safe_install_root(&root));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deletion_guard_rejects_root_paths() {
        #[cfg(windows)]
        assert!(!is_safe_install_root(std::path::Path::new(r"C:\")));
        #[cfg(not(windows))]
        assert!(!is_safe_install_root(std::path::Path::new("/")));
    }
}
