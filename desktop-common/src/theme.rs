//! Fonts, operational palette, and small platform helpers shared across the
//! `liminalkit` desktop shells (`gideon-office`, `gideon-intake`, `gideon-desktop`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use liminalkit::prelude::*;
use liminalkit::shell::Clipboard;
use liminalkit::text::typeset::TextPaint;
use liminalkit::text::{Face, FaceId, FontSet, TextStyle};
use liminalkit::ui::{ButtonStyle, TextRole};

/// Primary proportional UI face index in [`desktop_fonts`].
pub const UI_FONT: FaceId = FaceId(0);
/// Monospace face index in [`desktop_fonts`] (falls back to `UI_FONT` when absent).
pub const MONO_FONT: FaceId = FaceId(1);

/// Warm, high-contrast operational palette suited for long reading sessions.
pub mod palette {
    /// Window desk background.
    pub const BG: u32 = 0xf3f2ee;
    /// Card / panel surface.
    pub const PANEL: u32 = 0xfcfbf8;
    /// Subtle panel border.
    pub const EDGE: u32 = 0xd6d4cd;
    /// Primary ink.
    pub const INK: u32 = 0x182027;
    /// Secondary muted ink.
    pub const MUTED: u32 = 0x5c6670;
    /// Hover wash.
    pub const HOVER: u32 = 0xeae8e2;
    /// Row selection wash.
    pub const SELECTION: u32 = 0xe4eaf1;
    /// Primary interactive accent (muted slate blue).
    pub const ACCENT: u32 = 0x46637f;
    /// Positive / verified green.
    pub const OK_TEXT: u32 = 0x166534;
    /// Positive pill fill.
    pub const OK_FILL: u32 = 0xdcfce7;
    /// Positive pill border.
    pub const OK_EDGE: u32 = 0x86efac;
    /// Warning / custody / unreviewed amber.
    pub const WARN_TEXT: u32 = 0x92400e;
    /// Warning pill fill.
    pub const WARN_FILL: u32 = 0xfef3c7;
    /// Warning pill border.
    pub const WARN_EDGE: u32 = 0xfcd34d;
    /// Danger / overdue / privileged crimson.
    pub const DANGER_TEXT: u32 = 0x991b1b;
    /// Danger pill fill.
    pub const DANGER_FILL: u32 = 0xfee2e2;
    /// Danger pill border.
    pub const DANGER_EDGE: u32 = 0xfca5a5;
    /// Neutral pill fill.
    pub const NEUTRAL_FILL: u32 = 0xebeae4;
}

/// Builds the desktop [`Theme`].
pub fn desktop_theme() -> Theme {
    Theme {
        background: palette::BG,
        panel: palette::PANEL,
        panel_edge: palette::EDGE,
        text: palette::INK,
        text_dim: palette::MUTED,
        hover: palette::HOVER,
        selection: palette::SELECTION,
        accent: palette::ACCENT,
        body: TextStyle::new(UI_FONT, 13.0),
        heading: TextStyle::new(UI_FONT, 16.0),
        row_height: 26,
        padding: 8,
        corner_radius: 4,
        ..Theme::default()
    }
}

/// Convenience extension for painting fitted body labels.
pub trait DesktopLabels {
    /// Draws a fitted label with the toolkit's default desktop typography.
    fn desktop_label(&mut self, area: Rect, value: &str, colour: u32, align: Align);
}

impl DesktopLabels for Ui<'_> {
    fn desktop_label(&mut self, area: Rect, value: &str, colour: u32, align: Align) {
        self.text_painted(
            area,
            TextRole::Body,
            value,
            &TextPaint::solid(colour),
            align,
            None,
        );
    }
}

/// Neutral bordered button style for toolbars and secondary actions.
pub fn neutral_button() -> ButtonStyle {
    ButtonStyle {
        text: palette::INK,
        text_active: 0xffffff,
        fill: palette::PANEL,
        fill_hover: palette::HOVER,
        fill_active: palette::INK,
        edge: palette::EDGE,
        edge_active: palette::INK,
        radius: 4,
    }
}

/// High-emphasis primary action button style (muted slate blue).
pub fn primary_button() -> ButtonStyle {
    ButtonStyle {
        text: 0xffffff,
        text_active: 0xffffff,
        fill: palette::ACCENT,
        fill_hover: 0x3b546c,
        fill_active: 0x304559,
        edge: 0x3b546c,
        edge_active: 0x283a4b,
        radius: 4,
    }
}

/// Privileged / destructive warning button style.
pub fn danger_button() -> ButtonStyle {
    ButtonStyle {
        text: palette::DANGER_TEXT,
        text_active: 0xffffff,
        fill: palette::DANGER_FILL,
        fill_hover: 0xfecaca,
        fill_active: palette::DANGER_TEXT,
        edge: palette::DANGER_EDGE,
        edge_active: palette::DANGER_TEXT,
        radius: 4,
    }
}

/// Returns today's UTC civil date as `YYYY-MM-DD` (Howard Hinnant's
/// proleptic Gregorian algorithm, zero external dependencies).
pub fn today_date() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| (d.as_secs() / 86_400) as i64);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

/// Clickable flat text button (`enabled = true`) using the desktop button styles.
pub fn btn(
    ui: &mut Ui<'_>,
    area: Rect,
    label: &str,
    style: TextStyle,
    colours: ButtonStyle,
) -> bool {
    ui.text_button(area, label, style, colours, false, true)
}

/// Discovers and loads system TrueType faces once for the lifetime of the app.
///
/// # Panics
///
/// Panics if no readable TrueType UI font can be found on the host system.
pub fn desktop_fonts() -> &'static FontSet {
    static FONTS: OnceLock<FontSet> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut set = FontSet::new();
        let (ui_bytes, ui_face) = load_first_face(&ui_font_candidates()).expect(
            "no readable TrueType UI font found on this system (tried Segoe UI, Arial, Inter, Noto Sans, DejaVu Sans)",
        );
        let mono_face = load_first_face(&mono_font_candidates()).map_or_else(
            || Face::from_bytes(ui_bytes).expect("valid UI font fallback"),
            |(_, face)| face,
        );
        set.add(Box::leak(Box::new(ui_face)));
        set.add(Box::leak(Box::new(mono_face)));
        set
    })
}

fn load_first_face(candidates: &[PathBuf]) -> Option<(&'static [u8], Face)> {
    for path in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        if let Some(face) = Face::from_bytes(leaked) {
            return Some((leaked, face));
        }
    }
    None
}

fn ui_font_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let windir =
            std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let fonts = windir.join("Fonts");
        for name in ["segoeui.ttf", "arial.ttf", "calibri.ttf", "tahoma.ttf"] {
            paths.push(fonts.join(name));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let user_fonts = local.join("Microsoft").join("Windows").join("Fonts");
            for name in ["Inter-Regular.ttf", "NotoSans-Regular.ttf", "segoeui.ttf"] {
                paths.push(user_fonts.join(name));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for path in [
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ] {
            paths.push(PathBuf::from(path));
        }
    }
    #[cfg(target_os = "macos")]
    {
        for path in [
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/System/Library/Fonts/SFNS.ttf",
            "/Library/Fonts/Arial.ttf",
        ] {
            paths.push(PathBuf::from(path));
        }
    }
    for rel in [
        "../Lege-ecosystem/lege-process/GUI/liminalUI/fonts/Inter-Regular.ttf",
        "../liminalkit/crates/liminalkit-test-fonts/fonts/NotoSans-Regular.ttf",
    ] {
        paths.push(PathBuf::from(rel));
    }
    paths
}

fn mono_font_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let windir =
            std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let fonts = windir.join("Fonts");
        for name in ["consola.ttf", "lucon.ttf", "cour.ttf"] {
            paths.push(fonts.join(name));
        }
    }
    #[cfg(target_os = "linux")]
    {
        for path in [
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        ] {
            paths.push(PathBuf::from(path));
        }
    }
    #[cfg(target_os = "macos")]
    {
        paths.push(PathBuf::from(
            "/System/Library/Fonts/Supplemental/Courier New.ttf",
        ));
    }
    paths
}

/// Copies a string to the OS clipboard.
pub fn copy_text(text: &str) -> bool {
    let mut clipboard = Clipboard::new();
    clipboard.set_text(text)
}

/// Opens a file or HTML brief in the operating system's default application.
pub fn open_external(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

/// Converts a `snake_case` database enum string into a clean label.
pub fn pretty_enum(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, word) in raw.split('_').enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            if idx == 0 {
                for up in first.to_uppercase() {
                    out.push(up);
                }
            } else {
                out.push(first);
            }
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Truncates a string cleanly on a char boundary with an ellipsis.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = single_line.chars().count();
    if count <= max_chars {
        return single_line;
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = single_line.chars().take(keep).collect();
    out.push_str("...");
    out
}

/// Draws a colored semantic status badge.
pub fn status_badge(ui: &mut Ui<'_>, area: Rect, text: &str, kind: BadgeTone) {
    let (fg, fill, edge) = match kind {
        BadgeTone::Ok => (palette::OK_TEXT, palette::OK_FILL, palette::OK_EDGE),
        BadgeTone::Warn => (palette::WARN_TEXT, palette::WARN_FILL, palette::WARN_EDGE),
        BadgeTone::Danger => (
            palette::DANGER_TEXT,
            palette::DANGER_FILL,
            palette::DANGER_EDGE,
        ),
        BadgeTone::Neutral => (palette::INK, palette::NEUTRAL_FILL, palette::EDGE),
    };
    ui.badge(area, text, fg, fill, edge);
}

/// Semantic visual tone for a status badge (never a score).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    /// Confirmed / verified / completed.
    Ok,
    /// Needs human review / caution / custody attention.
    Warn,
    /// Overdue / privileged / rejected / missing.
    Danger,
    /// Plain metadata label.
    Neutral,
}
