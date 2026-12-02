//! External video player resolution and millisecond-accurate deep-linking.
//!
//! Gideon delegates video decoding to a standalone player so county laptops
//! never require system-wide codec packs or admin privileges:
//! 1. Explicit `GIDEON_VIDEO_PLAYER` override
//! 2. Bundled portable `clsid2/mpc-hc` (`bin/mpc-hc/mpc-hc64.exe`, GPLv3, with
//!    built-in LAV Filters): `mpc-hc64.exe "<path>" /start <ms> /play`
//! 3. System-installed MPC-HC (`mpc-hc64.exe` / `mpc-hc.exe`)
//! 4. System `mpv` (`mpv --start=<sec.mmm> "<path>"`)
//! 5. System `vlc` (`vlc --start-time=<sec> "<path>"`)
//! 6. OS default file opener fallback (`theme::open_external`)

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::theme;

/// Supported external player command-line dialects for timestamp seeking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoPlayerKind {
    /// Media Player Classic - Home Cinema (`clsid2/mpc-hc`, built-in LAV Filters).
    MpcHc,
    /// `mpv` media player.
    Mpv,
    /// VLC media player.
    Vlc,
    /// Generic executable (receives only the video path).
    Generic,
}

/// Resolved external video launch command (pure data for testing and execution).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoLaunchSpec {
    /// Player dialect.
    pub kind: VideoPlayerKind,
    /// Executable path or command name.
    pub program: PathBuf,
    /// Arguments passed to `program`.
    pub args: Vec<String>,
}

/// Builds the exact command line to open `video_path` at `start_ms` in `player`.
pub fn build_launch_spec(
    program: PathBuf,
    kind: VideoPlayerKind,
    video_path: &Path,
    start_ms: Option<u64>,
) -> VideoLaunchSpec {
    let path_str = video_path.to_string_lossy().into_owned();
    let args = match kind {
        VideoPlayerKind::MpcHc => {
            let mut a = vec![path_str];
            if let Some(ms) = start_ms {
                a.push("/start".to_owned());
                a.push(ms.to_string());
            }
            a.push("/play".to_owned());
            a
        }
        VideoPlayerKind::Mpv => {
            let mut a = Vec::new();
            if let Some(ms) = start_ms {
                let secs = ms as f64 / 1000.0;
                a.push(format!("--start={secs:.3}"));
            }
            a.push(path_str);
            a
        }
        VideoPlayerKind::Vlc => {
            let mut a = Vec::new();
            if let Some(ms) = start_ms {
                let secs = ms / 1000;
                a.push(format!("--start-time={secs}"));
            }
            a.push(path_str);
            a
        }
        VideoPlayerKind::Generic => vec![path_str],
    };
    VideoLaunchSpec {
        kind,
        program,
        args,
    }
}

/// Infers the CLI seeking dialect from a player executable name.
pub fn classify_player(program: &Path) -> VideoPlayerKind {
    let stem = program
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if stem.contains("mpc-hc") || stem.contains("mpc-be") {
        VideoPlayerKind::MpcHc
    } else if stem == "mpv" {
        VideoPlayerKind::Mpv
    } else if stem == "vlc" {
        VideoPlayerKind::Vlc
    } else {
        VideoPlayerKind::Generic
    }
}

/// Resolves the preferred external video player on this machine, checking the
/// user override, bundled portable MPC-HC, and system `mpc-hc`/`mpv`/`vlc`.
pub fn resolve_video_player() -> Option<(PathBuf, VideoPlayerKind)> {
    if let Some(explicit) = std::env::var_os("GIDEON_VIDEO_PLAYER") {
        let path = PathBuf::from(explicit);
        if !path.as_os_str().is_empty() {
            let kind = classify_player(&path);
            return Some((path, kind));
        }
    }

    // Check bundled portable MPC-HC beside the executable (installed layout:
    // `<install_root>/bin/gideon-desktop.exe` + `<install_root>/bin/mpc-hc/mpc-hc64.exe`).
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for candidate in [
            dir.join("mpc-hc").join("mpc-hc64.exe"),
            dir.join("mpc-hc").join("mpc-hc.exe"),
            dir.join("..")
                .join("bin")
                .join("mpc-hc")
                .join("mpc-hc64.exe"),
        ] {
            if candidate.is_file() {
                return Some((candidate, VideoPlayerKind::MpcHc));
            }
        }
    }

    // Standard Windows install locations for MPC-HC, mpv, VLC.
    #[cfg(target_os = "windows")]
    {
        for candidate in [
            r"C:\Program Files\MPC-HC\mpc-hc64.exe",
            r"C:\Program Files (x86)\MPC-HC\mpc-hc.exe",
            r"C:\Program Files\VideoLAN\VLC\vlc.exe",
            r"C:\Program Files (x86)\VideoLAN\VLC\vlc.exe",
        ] {
            let path = PathBuf::from(candidate);
            if path.is_file() {
                let kind = classify_player(&path);
                return Some((path, kind));
            }
        }
    }

    // PATH search across platforms.
    let candidates: &[(&str, VideoPlayerKind)] = if cfg!(target_os = "windows") {
        &[
            ("mpc-hc64.exe", VideoPlayerKind::MpcHc),
            ("mpc-hc.exe", VideoPlayerKind::MpcHc),
            ("mpv.exe", VideoPlayerKind::Mpv),
            ("vlc.exe", VideoPlayerKind::Vlc),
        ]
    } else {
        &[("mpv", VideoPlayerKind::Mpv), ("vlc", VideoPlayerKind::Vlc)]
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for (name, kind) in candidates {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some((candidate, *kind));
                }
            }
        }
    }

    None
}

/// Launches `video_path` in the best available external video player, jumping
/// directly to `start_ms` when a seeking player (`mpc-hc`, `mpv`, `vlc`) is found.
///
/// Returns a short human-readable status message naming the player used.
pub fn open_video_at(video_path: &Path, start_ms: Option<u64>) -> io::Result<String> {
    if let Some((program, kind)) = resolve_video_player() {
        let spec = build_launch_spec(program, kind, video_path, start_ms);
        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        command.spawn()?;
        let label = match spec.kind {
            VideoPlayerKind::MpcHc => "MPC-HC",
            VideoPlayerKind::Mpv => "mpv",
            VideoPlayerKind::Vlc => "VLC",
            VideoPlayerKind::Generic => "external video player",
        };
        let pos = start_ms.map_or_else(String::new, |ms| format!(" at {}", format_timestamp(ms)));
        return Ok(format!("Opened in {label}{pos}."));
    }
    theme::open_external(video_path)?;
    Ok(
        "Opened in system default player (install MPC-HC/mpv/VLC for timestamp seeking)."
            .to_owned(),
    )
}

/// Formats milliseconds as `HH:MM:SS.mmm` for video playback buttons.
pub fn format_timestamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms / 60_000) % 60;
    let seconds = (ms / 1_000) % 60;
    let millis = ms % 1_000;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_mpc_hc_millisecond_start_command_and_fallbacks() {
        let video = Path::new("C:/discovery/bwc_001.mp4");
        let mpc = build_launch_spec(
            PathBuf::from("bin/mpc-hc/mpc-hc64.exe"),
            VideoPlayerKind::MpcHc,
            video,
            Some(252_300),
        );
        assert_eq!(
            mpc.args,
            vec!["C:/discovery/bwc_001.mp4", "/start", "252300", "/play"]
        );

        let mpv = build_launch_spec(
            PathBuf::from("mpv"),
            VideoPlayerKind::Mpv,
            video,
            Some(252_300),
        );
        assert_eq!(
            mpv.args,
            vec!["--start=252.300", "C:/discovery/bwc_001.mp4"]
        );

        let vlc = build_launch_spec(
            PathBuf::from("vlc"),
            VideoPlayerKind::Vlc,
            video,
            Some(252_300),
        );
        assert_eq!(
            vlc.args,
            vec!["--start-time=252", "C:/discovery/bwc_001.mp4"]
        );
        assert_eq!(format_timestamp(252_300), "00:04:12.300");
    }
}
