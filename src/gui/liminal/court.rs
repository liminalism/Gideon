//! Screen 1: Today / Court — the morning courtroom daily driver.
//!
//! Shows one row per client setting (spanning all covered matters), overdue and
//! upcoming deadlines with 1-click completion, and an in-place context panel
//! where a defender can copy contact/docket details, update custody/offer,
//! record outcomes + schedule next settings, jot a quick note, or jump
//! straight into the matter's discovery workspace.

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::ui::{Cell, Column, Row};

use crate::gui::{CourtDetailView, Workspace};

use super::dialogs::LegalStatePickerKind;
use super::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Actions bubbled from the Court screen to the root shell.
#[derive(Debug, Clone)]
pub enum CourtAction {
    /// Nothing happened.
    None,
    /// Open a specific matter in the unified workspace.
    OpenMatter(String),
    /// Open the Log Outcome & Next Setting dialog for the selected row.
    OpenLogOutcome(Box<CourtDetailView>),
    /// Open the Quick Note dialog pre-bound to the selected setting.
    OpenQuickNote {
        /// Appearance identifier.
        appearance_id: String,
        /// Human caption.
        label: String,
    },
    /// Open the New Setting modal.
    NewSetting,
    /// Open the New Client modal.
    NewClient,
    /// Seed demo docket and evidence fixtures.
    SeedDemo,
    /// Open explicit selection dialog for Custody or Offer on a docket matter.
    PickLegalState {
        /// Matter identifier.
        matter_id: String,
        /// Matter display label.
        matter_label: String,
        /// Custody or Offer.
        kind: LegalStatePickerKind,
        /// Current stored enum value.
        current: String,
    },
    /// Show a status toast.
    Toast(String),
}

/// Persistent UI state for the Today / Court screen.
pub struct CourtScreen {
    date_field: TextFieldState,
    synced_date: String,
    docket_table: TableState,
    selected_row: Option<usize>,
    deadlines_scroll: ScrollState,
    detail_scroll: ScrollState,
    last_click_row: Option<(usize, std::time::Instant)>,
}

impl CourtScreen {
    /// Creates initial state synced to `workspace.docket_date()`.
    pub fn new(workspace: &Workspace) -> Self {
        let date = workspace.docket_date().to_owned();
        Self {
            date_field: TextFieldState::with_text(date.clone()),
            synced_date: date,
            docket_table: TableState::new(),
            selected_row: None,
            deadlines_scroll: ScrollState::default(),
            detail_scroll: ScrollState::default(),
            last_click_row: None,
        }
    }

    /// Draws the complete Today / Court view inside `area`.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect, workspace: &mut Workspace) -> CourtAction {
        let mut action = CourtAction::None;
        let gap = ui.px(10);
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        if workspace.docket_date() != self.synced_date {
            self.synced_date = workspace.docket_date().to_owned();
            self.date_field.set_text(self.synced_date.clone());
        }

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(56)), Length::Px(ui.px(34)), Length::FILL],
        );
        let (summary_strip, bar, split_area) = (rows[0], rows[1], rows[2]);

        // --- Live Operational Summary Cards ---
        let appearances_count = workspace.docket_rows().len();
        let overdue_count = workspace
            .upcoming_deadlines()
            .map_or(0, |d| d.overdue.len());
        let upcoming_count = workspace
            .upcoming_deadlines()
            .map_or(0, |d| d.upcoming.len());
        let attention_count = workspace
            .docket_rows()
            .iter()
            .filter(|r| {
                !r.alerts.is_empty()
                    || r.custody.to_ascii_lowercase().contains("custody")
                    || r.custody.to_ascii_lowercase().contains("detained")
            })
            .count();
        let pending_sync_count = workspace
            .unresolved_cross_db_operations()
            .map_or(0, |v| v.len());
        let cards = hstack(
            summary_strip,
            gap,
            &[
                Length::Flex(1.0),
                Length::Flex(1.0),
                Length::Flex(1.0),
                Length::Flex(1.0),
            ],
        );
        draw_today_card(
            ui,
            cards[0],
            "Court Appearances",
            &appearances_count.to_string(),
            palette::ACCENT,
        );
        draw_today_card(
            ui,
            cards[1],
            "Deadlines (Overdue / Soon)",
            &format!("{overdue_count} / {upcoming_count}"),
            if overdue_count > 0 {
                palette::DANGER_TEXT
            } else {
                palette::OK_TEXT
            },
        );
        draw_today_card(
            ui,
            cards[2],
            "Custody & Alert Attention",
            &attention_count.to_string(),
            if attention_count > 0 {
                palette::WARN_TEXT
            } else {
                palette::INK
            },
        );
        draw_today_card(
            ui,
            cards[3],
            if pending_sync_count > 0 {
                "Pending DB Sync"
            } else {
                "Cases Linked"
            },
            &if pending_sync_count > 0 {
                format!("{pending_sync_count} retry")
            } else {
                workspace.cases().len().to_string()
            },
            if pending_sync_count > 0 {
                palette::DANGER_TEXT
            } else {
                palette::OK_TEXT
            },
        );

        // --- Date & quick-entry strip ---
        let bar_cols = hstack(
            bar,
            ui.px(6),
            &[
                Length::Px(ui.px(66)),
                Length::Px(ui.px(74)),
                Length::Px(ui.px(66)),
                Length::Px(ui.px(110)),
                Length::Px(ui.px(66)),
                Length::Px(ui.px(74)),
                Length::FILL,
                Length::Px(ui.px(106)),
                Length::Px(ui.px(114)),
            ],
        );
        if theme::btn(ui, bar_cols[0], "Today", body, neutral) && workspace.docket_today().is_ok() {
            self.selected_row = None;
        }
        if theme::btn(ui, bar_cols[1], "< Week", body, neutral)
            && workspace.docket_shift_weeks(-1).is_ok()
        {
            self.selected_row = None;
        }
        if theme::btn(ui, bar_cols[2], "< Day", body, neutral)
            && workspace.docket_shift_days(-1).is_ok()
        {
            self.selected_row = None;
        }
        let date_enter = ui.input.keys().contains(&KeyInput::Enter);
        let (_, date_focused) =
            ui.text_field_input(&mut self.date_field, bar_cols[3], false, false);
        ui.paint_text_field(
            &mut self.date_field,
            bar_cols[3],
            "YYYY-MM-DD",
            date_focused,
            false,
        );
        if date_focused && date_enter {
            match workspace.set_docket_date(self.date_field.text()) {
                Ok(()) => self.selected_row = None,
                Err(err) => action = CourtAction::Toast(err.to_string()),
            }
        }
        if theme::btn(ui, bar_cols[4], "Day >", body, neutral)
            && workspace.docket_shift_days(1).is_ok()
        {
            self.selected_row = None;
        }
        if theme::btn(ui, bar_cols[5], "Week >", body, neutral)
            && workspace.docket_shift_weeks(1).is_ok()
        {
            self.selected_row = None;
        }
        ui.label_styled(
            bar_cols[6],
            &workspace.docket_summary(),
            mono,
            palette::MUTED,
            Align::Centre,
        );
        if theme::btn(ui, bar_cols[7], "+ New Client", body, neutral) {
            action = CourtAction::NewClient;
        }
        if theme::btn(ui, bar_cols[8], "+ New Setting", body, primary) {
            action = CourtAction::NewSetting;
        }

        // --- Main split: Docket + Deadlines (left 60%) | Live Context (right 40%) ---
        let cols = hstack(split_area, gap, &[Length::Flex(3.0), Length::Flex(2.0)]);
        let left_stack = vstack(cols[0], gap, &[Length::Flex(3.0), Length::Flex(2.0)]);
        let (docket_panel_rect, deadlines_panel_rect) = (left_stack[0], left_stack[1]);
        let detail_panel_rect = cols[1];

        // --- Docket Table ---
        let docket_inner = ui.flat_panel(docket_panel_rect, palette::PANEL, palette::EDGE, false);
        let docket_rows = workspace.docket_rows();
        if docket_rows.is_empty() {
            let empty_rows = vstack(
                docket_inner.inset(ui.px(12)),
                gap,
                &[Length::Px(ui.px(24)), Length::Px(ui.px(32)), Length::FILL],
            );
            ui.desktop_label(
                empty_rows[0],
                "No court settings for this day.",
                palette::MUTED,
                Align::Left,
            );
            if workspace.office_matters().map_or(true, |m| m.is_empty()) {
                let seed_btn = Rect::new(
                    empty_rows[1].x,
                    empty_rows[1].y,
                    ui.px(164),
                    empty_rows[1].h,
                );
                if theme::btn(ui, seed_btn, "Load Demo Caseload", body, primary) {
                    action = CourtAction::SeedDemo;
                }
            }
            self.selected_row = None;
        } else {
            let keys: Vec<String> = (0..docket_rows.len()).map(|i| i.to_string()).collect();
            if self.selected_row.is_none_or(|i| i >= docket_rows.len()) {
                self.selected_row = Some(0);
                self.docket_table.select(Some("0".to_owned()));
            }
            let columns = [
                Column::fixed("Time", ui.px(54), Align::Left),
                Column::fixed("For", ui.px(78), Align::Left),
                Column::flex("Client", 2, Align::Left),
                Column::flex("Matters / Charges", 3, Align::Left),
                Column::fixed("Custody", ui.px(88), Align::Left),
                Column::flex("Evidence Posture", 3, Align::Left),
            ];
            let outcome = ui.table(&mut self.docket_table, docket_inner, &columns, &keys, |i| {
                let row = &docket_rows[i];
                let matters_charges = format!("{} | {}", row.matters, row.charges);
                let custody_cell = if row.custody.to_ascii_lowercase().contains("custody")
                    || row.custody.to_ascii_lowercase().contains("detained")
                {
                    Cell::badge(
                        row.custody.clone(),
                        palette::DANGER_TEXT,
                        palette::DANGER_FILL,
                        palette::DANGER_EDGE,
                    )
                } else {
                    Cell::new(row.custody.clone())
                };
                let posture_cell = if row.posture.contains("disputed")
                    || row.posture.contains("missing")
                    || row.posture.contains("sole")
                {
                    Cell::coloured(row.posture.clone(), palette::WARN_TEXT)
                } else {
                    Cell::coloured(row.posture.clone(), palette::MUTED)
                };
                // An alert rides on the name, so it is read before the row is.
                let client_cell = if row.alerts.is_empty() {
                    Cell::new(row.client.clone())
                } else {
                    Cell::coloured(
                        format!("{}  [{}]", row.client, row.alerts),
                        palette::DANGER_TEXT,
                    )
                };
                Row {
                    cells: vec![
                        Cell::new(row.time.clone()),
                        Cell::new(row.what_for.clone()),
                        client_cell,
                        Cell::new(matters_charges),
                        custody_cell,
                        posture_cell,
                    ],
                }
            });
            if let Some(activated_key) = outcome.activated
                && let Ok(idx) = activated_key.parse::<usize>()
            {
                let now = std::time::Instant::now();
                let is_double_click = self
                    .last_click_row
                    .is_some_and(|(prev, t)| prev == idx && t.elapsed().as_millis() < 420);
                self.last_click_row = Some((idx, now));
                self.selected_row = Some(idx);
                if is_double_click
                    && let Ok(detail) = workspace.court_detail_view(idx)
                    && let Some(first_matter) = detail.matters.first()
                {
                    action = CourtAction::OpenMatter(first_matter.matter.id.clone());
                }
            } else if let Some(sel) = self.docket_table.selected()
                && let Ok(idx) = sel.parse::<usize>()
            {
                self.selected_row = Some(idx);
            }
        }

        // --- Overdue & Upcoming Deadlines with 1-click Done ---
        let dl_inner = ui.flat_panel(deadlines_panel_rect, palette::PANEL, palette::EDGE, false);
        let dl_stack = vstack(dl_inner, ui.px(6), &[Length::Px(ui.px(22)), Length::FILL]);
        ui.desktop_label(dl_stack[0], "Deadlines", palette::INK, Align::Left);
        let all_deadlines: Vec<office_core::DeadlineRow> = workspace
            .upcoming_deadlines()
            .map(|u| u.overdue.iter().chain(u.upcoming.iter()).cloned().collect())
            .unwrap_or_default();
        if all_deadlines.is_empty() {
            ui.desktop_label(
                dl_stack[1].inset(ui.px(8)),
                "No open deadlines.",
                palette::MUTED,
                Align::Left,
            );
        } else {
            let heights = vec![ui.px(28); all_deadlines.len()];
            let mut satisfy_id = None;
            let mut open_matter_id = None;
            ui.scroll_list(
                &mut self.deadlines_scroll,
                dl_stack[1],
                &heights,
                |ui, i, r| {
                    let dl = &all_deadlines[i];
                    let cols = hstack(
                        r.inset(ui.px(2)),
                        ui.px(6),
                        &[
                            Length::Px(ui.px(92)),
                            Length::Px(ui.px(120)),
                            Length::FILL,
                            Length::Px(ui.px(64)),
                        ],
                    );
                    let tone = if dl.days_remaining < 0 {
                        BadgeTone::Danger
                    } else if dl.days_remaining <= 2 {
                        BadgeTone::Warn
                    } else {
                        BadgeTone::Neutral
                    };
                    theme::status_badge(ui, cols[0], &dl.due_date, tone);
                    if ui.input.take_click(cols[1]) {
                        open_matter_id = Some(dl.matter_id.clone());
                    }
                    ui.desktop_label(
                        cols[1],
                        &theme::truncate_chars(&dl.client, 18),
                        palette::ACCENT,
                        Align::Left,
                    );
                    ui.desktop_label(
                        cols[2],
                        &theme::truncate_chars(&format!("{} ({})", dl.description, dl.matter), 48),
                        palette::INK,
                        Align::Left,
                    );
                    if ui.button(cols[3], "Done") {
                        satisfy_id = Some(dl.id.clone());
                    }
                },
            );
            if let Some(id) = satisfy_id {
                match workspace.satisfy_deadline(&id) {
                    Ok(()) => action = CourtAction::Toast("Deadline marked satisfied.".to_owned()),
                    Err(err) => action = CourtAction::Toast(err.to_string()),
                }
            } else if let Some(mid) = open_matter_id {
                action = CourtAction::OpenMatter(mid);
            }
        }

        // --- Right Pane: Live In-Place Context for Selected Setting ---
        let detail_inner = ui.flat_panel(detail_panel_rect, palette::PANEL, palette::EDGE, false);
        let Some(sel_idx) = self.selected_row else {
            ui.desktop_label(
                detail_inner.inset(ui.px(16)),
                "No setting selected.",
                palette::MUTED,
                Align::Left,
            );
            return action;
        };
        let Ok(detail) = workspace.court_detail_view(sel_idx) else {
            return action;
        };

        let detail_layout = vstack(
            detail_inner,
            ui.px(8),
            &[Length::Px(ui.px(32)), Length::FILL],
        );

        // Courtroom Action Bar at top of Context Panel
        let act_cols = hstack(
            detail_layout[0],
            ui.px(6),
            &[
                Length::Px(ui.px(140)),
                Length::Px(ui.px(74)),
                Length::Px(ui.px(88)),
                Length::Px(ui.px(88)),
                Length::FILL,
            ],
        );
        if theme::btn(ui, act_cols[0], "Log Outcome", body, primary) {
            action = CourtAction::OpenLogOutcome(Box::new(detail.clone()));
        }
        if theme::btn(ui, act_cols[1], "+ Note", body, neutral) {
            action = CourtAction::OpenQuickNote {
                appearance_id: detail.appearance_id.clone(),
                label: format!(
                    "{} | {} {}",
                    detail.client.display_name,
                    detail.date,
                    theme::pretty_enum(&detail.appearance_type)
                ),
            };
        }
        if theme::btn(ui, act_cols[2], "Contacted", body, neutral) {
            let today = theme::today_date();
            let mut last_err = None;
            for m in &detail.matters {
                if let Err(err) = workspace.record_client_contact(&m.matter.id, &today) {
                    last_err = Some(err.to_string());
                }
            }
            action = CourtAction::Toast(
                last_err.unwrap_or_else(|| format!("Contact logged ({today}).")),
            );
        }
        if theme::btn(ui, act_cols[3], "Open Case", body, neutral)
            && let Some(first) = detail.matters.first()
        {
            action = CourtAction::OpenMatter(first.matter.id.clone());
        }
        if theme::btn(ui, act_cols[4], "Copy", body, neutral)
            && let Some(row) = docket_rows.get(sel_idx)
        {
            theme::copy_text(&row.copy_text);
            action = CourtAction::Toast("Copied.".to_owned());
        }

        // Scrollable detail cards
        let mut lines: Vec<DetailCardItem> = Vec::new();
        lines.push(DetailCardItem::Heading(format!(
            "{}  |  {} {}",
            detail.client.display_name,
            detail.time.as_deref().unwrap_or("--"),
            theme::pretty_enum(&detail.appearance_type)
        )));
        let court_line = format!(
            "Court: {}{}{}",
            detail.court.as_deref().unwrap_or("not recorded"),
            detail
                .room
                .as_deref()
                .map_or(String::new(), |r| format!(" ({r})")),
            detail
                .judge
                .as_deref()
                .map_or(String::new(), |j| format!(" | {j}")),
        );
        lines.push(DetailCardItem::Meta(court_line));
        // What has to be seen before anything is said on the record.
        for alert in &detail.client.alerts {
            lines.push(DetailCardItem::WarnLine(format!("Alert: {}", alert.text)));
        }
        if let Some(uncharged) = &detail.client.uncharged {
            lines.push(DetailCardItem::Meta(format!("Uncharged: {uncharged}")));
        }
        if let Some(outcome) = &detail.outcome {
            lines.push(DetailCardItem::OkLine(format!("Outcome: {outcome}")));
        }
        for contact in &detail.client.contacts {
            lines.push(DetailCardItem::Copyable {
                label: format!("{}: {}", theme::pretty_enum(&contact.kind), contact.value),
                copy_value: contact.value.clone(),
            });
        }
        for m in &detail.matters {
            let num = m
                .matter
                .court_number
                .as_deref()
                .unwrap_or(&m.matter.caption);
            lines.push(DetailCardItem::MatterHeader {
                matter_id: m.matter.id.clone(),
                title: format!("{num} - {}", m.matter.caption),
                copy_num: num.to_owned(),
            });
            if let Some(charges) = &m.matter.charge_summary {
                lines.push(DetailCardItem::Meta(format!("Charges: {charges}")));
            }
            let credit = m.matter.credit_line();
            if m.matter.bond.is_some() || credit.is_some() {
                lines.push(DetailCardItem::Meta(format!(
                    "Bond: {}  /  Credit: {}",
                    m.matter.bond.as_deref().unwrap_or("not recorded"),
                    credit.as_deref().unwrap_or("not recorded")
                )));
            }
            lines.push(DetailCardItem::InlinePosture {
                matter_id: m.matter.id.clone(),
                custody: m.matter.custody_state.clone(),
                offer: m.matter.offer_state.clone(),
            });
            if let Some(standing) = &m.standing {
                for gap in &standing.open_gaps {
                    lines.push(DetailCardItem::WarnLine(format!(
                        "Gap: {} - {}",
                        gap.subject, gap.summary
                    )));
                }
                for dispute in &standing.live_disputes {
                    lines.push(DetailCardItem::WarnLine(format!(
                        "Dispute: {}",
                        dispute.proposition
                    )));
                }
            } else {
                lines.push(DetailCardItem::Meta("No discovery linked".to_owned()));
            }
        }
        if !detail.setting_notes.is_empty() {
            lines.push(DetailCardItem::Heading("Setting Notes".to_owned()));
            for note in &detail.setting_notes {
                lines.push(DetailCardItem::Meta(format!(
                    "[{}] {}",
                    note.author,
                    theme::truncate_chars(&note.body, 88)
                )));
            }
        }

        let item_heights: Vec<i32> = lines
            .iter()
            .map(|item| match item {
                DetailCardItem::InlinePosture { .. } | DetailCardItem::MatterHeader { .. } => {
                    ui.px(28)
                }
                _ => ui.px(22),
            })
            .collect();

        let mut pick_state: Option<(String, LegalStatePickerKind, String)> = None;
        let mut jump_matter: Option<String> = None;
        let mut copied_toast: Option<String> = None;

        ui.scroll_list(
            &mut self.detail_scroll,
            detail_layout[1],
            &item_heights,
            |ui, i, r| match &lines[i] {
                DetailCardItem::Heading(text) => {
                    ui.desktop_label(r, text, palette::INK, Align::Left);
                }
                DetailCardItem::Meta(text) => {
                    ui.desktop_label(r, text, palette::MUTED, Align::Left);
                }
                DetailCardItem::OkLine(text) => {
                    ui.desktop_label(r, text, palette::OK_TEXT, Align::Left);
                }
                DetailCardItem::WarnLine(text) => {
                    ui.desktop_label(
                        r,
                        &theme::truncate_chars(text, 64),
                        palette::WARN_TEXT,
                        Align::Left,
                    );
                }
                DetailCardItem::Copyable { label, copy_value } => {
                    let cols = hstack(r, ui.px(6), &[Length::FILL, Length::Px(ui.px(54))]);
                    ui.desktop_label(cols[0], label, palette::INK, Align::Left);
                    if ui.button(cols[1], "Copy") {
                        theme::copy_text(copy_value);
                        copied_toast = Some(format!("Copied {copy_value}"));
                    }
                }
                DetailCardItem::MatterHeader {
                    matter_id,
                    title,
                    copy_num,
                } => {
                    let cols = hstack(
                        r,
                        ui.px(6),
                        &[Length::FILL, Length::Px(ui.px(54)), Length::Px(ui.px(58))],
                    );
                    ui.desktop_label(cols[0], title, palette::ACCENT, Align::Left);
                    if ui.button(cols[1], "Copy") {
                        theme::copy_text(copy_num);
                        copied_toast = Some(format!("Copied {copy_num}"));
                    }
                    if ui.button(cols[2], "Open") {
                        jump_matter = Some(matter_id.clone());
                    }
                }
                DetailCardItem::InlinePosture {
                    matter_id,
                    custody,
                    offer,
                } => {
                    let cols = hstack(r, ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0)]);
                    if ui.button(
                        cols[0],
                        &format!("Custody: {} v", theme::pretty_enum(custody)),
                    ) {
                        pick_state = Some((
                            matter_id.clone(),
                            LegalStatePickerKind::Custody,
                            custody.clone(),
                        ));
                    }
                    if ui.button(cols[1], &format!("Offer: {} v", theme::pretty_enum(offer))) {
                        pick_state = Some((
                            matter_id.clone(),
                            LegalStatePickerKind::Offer,
                            offer.clone(),
                        ));
                    }
                }
            },
        );

        if let Some((mid, kind, current)) = pick_state {
            let label = detail
                .matters
                .iter()
                .find(|m| m.matter.id == mid)
                .map_or_else(|| detail.client.display_name.clone(), |m| m.matter.caption.clone());
            action = CourtAction::PickLegalState {
                matter_id: mid,
                matter_label: label,
                kind,
                current,
            };
        } else if let Some(mid) = jump_matter {
            action = CourtAction::OpenMatter(mid);
        } else if let Some(msg) = copied_toast {
            action = CourtAction::Toast(msg);
        }

        action
    }
}

fn draw_today_card(ui: &mut Ui<'_>, area: Rect, label: &str, value: &str, value_color: u32) {
    let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
    let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
    let rows = vstack(
        panel.inset(ui.px(6)),
        ui.px(2),
        &[Length::Px(ui.px(16)), Length::FILL],
    );
    ui.label_styled(rows[0], label, mono, palette::MUTED, Align::Left);
    ui.desktop_label(rows[1], value, value_color, Align::Left);
}

enum DetailCardItem {
    Heading(String),
    Meta(String),
    OkLine(String),
    WarnLine(String),
    Copyable {
        label: String,
        copy_value: String,
    },
    MatterHeader {
        matter_id: String,
        title: String,
        copy_num: String,
    },
    InlinePosture {
        matter_id: String,
        custody: String,
        offer: String,
    },
}
