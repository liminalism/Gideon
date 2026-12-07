//! Automatic inactivity workspace lock overlay for confidential client files.

use std::time::{Duration, Instant};

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;

use crate::theme::{self, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Default automatic lock timeout (15 minutes of inactivity).
pub const DEFAULT_LOCK_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Tracks user interaction and obscures the workspace when locked.
pub struct InactivityLock {
    last_activity: Instant,
    timeout: Duration,
    locked: bool,
}

impl InactivityLock {
    /// Creates an unlocked guard with [`DEFAULT_LOCK_TIMEOUT`].
    pub fn new() -> Self {
        Self {
            last_activity: Instant::now(),
            timeout: DEFAULT_LOCK_TIMEOUT,
            locked: false,
        }
    }

    /// Whether the workspace is currently locked.
    pub const fn is_locked(&self) -> bool {
        self.locked
    }

    /// Immediately locks the workspace (for example when stepping away in court).
    pub fn lock_now(&mut self) {
        self.locked = true;
    }

    /// Records fresh input activity and checks whether the inactivity timer expired.
    pub fn tick(&mut self, had_user_input: bool) {
        if self.locked {
            return;
        }
        if had_user_input {
            self.last_activity = Instant::now();
        } else if self.last_activity.elapsed() >= self.timeout {
            self.locked = true;
        }
    }

    /// Draws the full-window privacy screen when locked; returns `true` if
    /// the workspace is locked and the caller should skip drawing case content.
    pub fn draw_if_locked(&mut self, ui: &mut Ui<'_>, bounds: Rect, app_name: &str) -> bool {
        if !self.locked {
            return false;
        }
        ui.painter.fill_rect(bounds, palette::BG);
        let card_w = ui.px(420).min(bounds.w - ui.px(32));
        let card_h = ui.px(190).min(bounds.h - ui.px(32));
        let card_rect = Rect::new(
            bounds.x + (bounds.w - card_w) / 2,
            bounds.y + (bounds.h - card_h) / 2,
            card_w,
            card_h,
        );
        let panel = ui.flat_panel(card_rect, palette::PANEL, palette::EDGE, false);
        let body = ui.text_style(TextStyle::new(UI_FONT, 14.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let rows = vstack(
            panel.inset(ui.px(18)),
            ui.px(10),
            &[
                Length::Px(ui.px(26)),
                Length::Px(ui.px(38)),
                Length::Px(ui.px(20)),
                Length::Px(ui.px(34)),
            ],
        );
        ui.desktop_label(
            rows[0],
            &format!("{app_name} — Workspace Locked"),
            palette::INK,
            Align::Centre,
        );
        ui.desktop_label(
            rows[1],
            "Client and case records are hidden while locked.",
            palette::MUTED,
            Align::Centre,
        );
        ui.label_styled(
            rows[2],
            "Click Resume or press Enter to return to your workspace.",
            mono,
            palette::MUTED,
            Align::Centre,
        );
        let btn_w = ui.px(180).min(rows[3].w);
        let btn_rect = Rect::new(
            rows[3].x + (rows[3].w - btn_w) / 2,
            rows[3].y,
            btn_w,
            rows[3].h,
        );
        let enter = ui.input.keys().contains(&KeyInput::Enter);
        if theme::btn(ui, btn_rect, "Resume Workspace", body, theme::primary_button()) || enter {
            self.locked = false;
            self.last_activity = Instant::now();
        }
        true
    }
}

impl Default for InactivityLock {
    fn default() -> Self {
        Self::new()
    }
}
