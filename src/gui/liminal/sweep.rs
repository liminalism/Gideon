//! Keyboard-driven Deep Enrichment Sweep rendered side-by-side with the
//! embedded `exprim` PDF viewer and `rodio` audio player.
//!
//! Routes physical keys straight into [`Workspace::enrichment_key`] so the
//! measured keystroke budget (`<= 1.6` keystrokes/passage) holds identically
//! while the defender sees the rendered original page right beside the grid.

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;

use crate::gui::Workspace;
use crate::{EnrichmentField, PreviewDescriptor};

use super::audio_player::EmbeddedAudioPlayer;
use super::pdf_viewer::EmbeddedPdfViewer;
use super::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Actions returned by the Enrichment Sweep view.
#[derive(Debug, Clone)]
pub enum SweepAction {
    /// Stay in sweep.
    None,
    /// Close sweep and return to the Matter workspace.
    Close,
    /// Show status toast.
    Toast(String),
}

/// Persistent UI state for the embedded-viewer Enrichment Sweep.
pub struct SweepView {
    active: bool,
    scroll: ScrollState,
    last_preview_content: Option<String>,
    status: String,
}

const SWEEP_FIELDS: [(&str, &str, EnrichmentField); 7] = [
    ("F2 Form", "F2", EnrichmentField::ContentForm),
    ("F3 Speaker", "F3", EnrichmentField::Speaker),
    ("F4 Attrib", "F4", EnrichmentField::AttributedPerson),
    ("F5 Stance", "F5", EnrichmentField::TemporalStance),
    ("F6 Time", "F6", EnrichmentField::Time),
    ("F7 Loc", "F7", EnrichmentField::Location),
    ("F8 Basis", "F8", EnrichmentField::PerceptionBasis),
];

impl SweepView {
    /// Creates an inactive sweep view.
    pub fn new() -> Self {
        Self {
            active: false,
            scroll: ScrollState::default(),
            last_preview_content: None,
            status: String::new(),
        }
    }

    /// Whether the sweep screen is currently open.
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Opens the sweep on `source_id` under the active workspace user.
    pub fn open(&mut self, workspace: &mut Workspace, source_id: &str) -> Result<(), String> {
        let actor = workspace
            .require_acting_name()
            .map_err(|err| err.to_string())?;
        workspace
            .open_enrichment(source_id, &actor)
            .map_err(|err| err.to_string())?;
        self.active = true;
        self.last_preview_content = None;
        self.status = actor;
        Ok(())
    }

    /// Closes the sweep.
    pub fn close(&mut self) {
        self.active = false;
        self.last_preview_content = None;
    }

    /// Routes one keyboard event into [`Workspace::enrichment_key`].
    pub fn handle_key(
        &mut self,
        workspace: &mut Workspace,
        key: &KeyInput,
        modifiers: Modifiers,
    ) -> bool {
        if !self.active {
            return false;
        }
        let token: Option<String> = match key {
            KeyInput::Down => Some(if modifiers.shift { "J" } else { "j" }.to_owned()),
            KeyInput::Up => Some(if modifiers.shift { "K" } else { "k" }.to_owned()),
            KeyInput::Enter => Some("Enter".to_owned()),
            KeyInput::Escape => {
                self.close();
                return true;
            }
            KeyInput::Character(ch) => {
                let c = if modifiers.shift {
                    ch.to_ascii_uppercase()
                } else {
                    *ch
                };
                Some(c.to_string())
            }
            _ => None,
        };
        if let Some(tok) = token {
            match workspace.enrichment_key(&tok) {
                Ok(_) => self.status = format!("Applied `{tok}`."),
                Err(err) => self.status = err.to_string(),
            }
            return true;
        }
        false
    }

    /// Draws the split Sweep grid + embedded `exprim` PDF / `rodio` Audio viewer.
    pub fn draw(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        pdf_viewer: &mut EmbeddedPdfViewer,
        audio_player: &mut EmbeddedAudioPlayer,
    ) -> SweepAction {
        let mut action = SweepAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(34)), Length::FILL, Length::Px(ui.px(24))],
        );

        // Top sweep toolbar
        let cur_field = workspace
            .enrichment_session()
            .map_or(EnrichmentField::ContentForm, |s| s.field);
        let field_idx = SWEEP_FIELDS
            .iter()
            .position(|(_, _, f)| *f == cur_field)
            .unwrap_or(0);
        let bar = hstack(
            rows[0],
            ui.px(6),
            &[
                Length::Px(ui.px(84)),
                Length::FILL,
                Length::Px(ui.px(146)),
                Length::Px(ui.px(88)),
                Length::Px(ui.px(84)),
            ],
        );
        if theme::btn(ui, bar[0], "< Back", body, neutral) {
            self.close();
            return SweepAction::Close;
        }
        let flabels = SWEEP_FIELDS.map(|(l, _, _)| l);
        if let Some(i) = ui.segmented(bar[1], &flabels, field_idx, mono, neutral, 2) {
            let _ = workspace.enrichment_key(SWEEP_FIELDS[i].1);
        }
        if theme::btn(ui, bar[2], "Propose Candidates", body, neutral) {
            match workspace.suggest_enrichment() {
                Ok(_) => {
                    action = SweepAction::Toast("Candidates proposed.".to_owned());
                }
                Err(err) => action = SweepAction::Toast(err.to_string()),
            }
        }
        if theme::btn(ui, bar[3], "Accept", body, primary) {
            let _ = workspace.enrichment_key("Enter");
        }
        if theme::btn(ui, bar[4], "Reject", body, theme::danger_button()) {
            let _ = workspace.enrichment_key("x");
        }

        // Split: Passage Grid (left 54%) | Live Embedded Original (right 46%)
        let split = hstack(rows[1], gap, &[Length::Flex(54.0), Length::Flex(46.0)]);
        let left_panel = ui.flat_panel(split[0], palette::PANEL, palette::EDGE, false);
        let right_panel = ui.flat_panel(split[1], palette::PANEL, palette::EDGE, false);

        let sweep_rows = workspace.enrichment_rows().unwrap_or_default();
        let cursor = workspace.enrichment_session().map_or(0, |s| s.cursor);
        let heights = vec![ui.px(32); sweep_rows.len()];
        let mut clicked = None;
        ui.scroll_list(&mut self.scroll, left_panel, &heights, |ui, i, r| {
            let row = &sweep_rows[i];
            if i == cursor {
                ui.painter.fill_rect(r, palette::SELECTION);
            } else if ui.input.hovering(r) {
                ui.painter.fill_rect(r, palette::HOVER);
            }
            if ui.input.take_click(r) {
                clicked = Some(i);
            }
            let cols = hstack(
                r.inset(ui.px(3)),
                ui.px(6),
                &[
                    Length::Px(ui.px(92)),
                    Length::FILL,
                    Length::Px(ui.px(116)),
                    Length::Px(ui.px(106)),
                ],
            );
            ui.label_styled(cols[0], &row.locator, mono, palette::MUTED, Align::Left);
            ui.desktop_label(
                cols[1],
                &theme::truncate_chars(&row.passage, 56),
                palette::INK,
                Align::Left,
            );
            ui.label_styled(cols[2], &row.value, mono, palette::ACCENT, Align::Left);
            let tone = if row.badge.contains("SUGGESTION") {
                BadgeTone::Warn
            } else {
                BadgeTone::Neutral
            };
            theme::status_badge(ui, cols[3], &row.provenance, tone);
        });
        if let Some(idx) = clicked {
            let _ = workspace.enrichment_select(idx);
        }

        // Sync embedded original viewer to selected sweep row.
        let selected_id = workspace
            .enrichment_session()
            .and_then(|s| s.selected())
            .map(|p| p.content_id.clone());
        let preview = workspace.enrichment_preview().ok();
        if selected_id != self.last_preview_content {
            self.last_preview_content = selected_id;
            match &preview {
                Some(PreviewDescriptor::Document {
                    original_path: Some(path),
                    page,
                    bounding_box,
                    verified_context,
                    ..
                }) => {
                    audio_player.stop();
                    pdf_viewer.show(path.clone(), *page, *bounding_box, *verified_context);
                }
                Some(PreviewDescriptor::Audio {
                    original_path: Some(path),
                    start_ms,
                    end_ms,
                    ..
                }) => {
                    pdf_viewer.clear();
                    audio_player.select(path, *start_ms, Some(*end_ms));
                }
                _ => {
                    pdf_viewer.clear();
                    audio_player.stop();
                }
            }
        }

        match preview {
            Some(PreviewDescriptor::Document { .. }) => {
                pdf_viewer.draw(ui, right_panel);
            }
            Some(PreviewDescriptor::Audio { .. }) => {
                audio_player.draw(ui, right_panel);
            }
            Some(PreviewDescriptor::Video {
                original_path,
                start_ms,
                end_ms,
                frames,
                ..
            }) => {
                let inset = right_panel.inset(ui.px(12));
                let vrows = vstack(
                    inset,
                    ui.px(8),
                    &[
                        Length::Px(ui.px(24)),
                        Length::Px(ui.px(22)),
                        Length::Px(ui.px(32)),
                        Length::FILL,
                    ],
                );
                let name = original_path
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("Video recording");
                ui.desktop_label(vrows[0], name, palette::INK, Align::Left);
                ui.label_styled(
                    vrows[1],
                    &format!(
                        "Interval {} - {} | {} retained still(s)",
                        super::video_player::format_timestamp(start_ms),
                        super::video_player::format_timestamp(end_ms),
                        frames.len()
                    ),
                    mono,
                    palette::MUTED,
                    Align::Left,
                );
                if let Some(path) = original_path {
                    let label = format!(
                        "Play at {}",
                        super::video_player::format_timestamp(start_ms)
                    );
                    let btn_rect = Rect::new(vrows[2].x, vrows[2].y, ui.px(210), vrows[2].h);
                    if theme::btn(ui, btn_rect, &label, body, theme::primary_button()) {
                        let _ = super::video_player::open_video_at(&path, Some(start_ms));
                    }
                }
            }
            Some(PreviewDescriptor::Unavailable { locator, reason }) => {
                ui.desktop_label(
                    right_panel.inset(ui.px(12)),
                    &format!("{locator} - {reason}"),
                    palette::WARN_TEXT,
                    Align::Left,
                );
            }
            _ => {
                ui.desktop_label(
                    right_panel.inset(ui.px(12)),
                    "No preview",
                    palette::MUTED,
                    Align::Centre,
                );
            }
        }

        // Key-sheet & status line
        let keys_hint = crate::gui::key_sheet(cur_field)
            .into_iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join("  ");
        ui.label_styled(
            rows[2],
            &format!("{}   |   {keys_hint}", self.status),
            mono,
            palette::MUTED,
            Align::Left,
        );

        action
    }
}

impl Default for SweepView {
    fn default() -> Self {
        Self::new()
    }
}
