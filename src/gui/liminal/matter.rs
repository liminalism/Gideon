//! Screen 2: Clients & Cases — caseload browser plus the unified 4-tab
//! Client & Matter workspace.
//!
//! Tabs:
//! 1. **File & Notes** — client contacts/aliases, inline custody/offer/status,
//!    deadlines with 1-click Done, and unified chronological notes stream with
//!    inline multiline composer and append-only revision.
//! 2. **Discovery & Viewer** — drop-folder intake, production arrival cards,
//!    case search, clickable passages, embedded `exprim` PDF viewer with
//!    locator highlight box, embedded `rodio` audio player with millisecond
//!    seek, and 1-click Review / Verify / Reject / Link / Privileged Note.
//! 3. **Analysis** — structured clickable Standing & Gaps, Competing Timelines,
//!    Charges & Proposition Packets, and Privileged Issues.
//! 4. **Brief & Export** — deterministic Case Digest, printable HTML exports
//!    (Disclosable vs. Privileged Work File), and canonical JSON export.

use std::path::PathBuf;

use liminalkit::prelude::*;
use liminalkit::raster::{Bitmap, Fit, PreparedImage};
use liminalkit::text::TextStyle;
use office_core::{CustodyState, MatterStatus, NoteScope, OfferState};

use crate::gui::{NoteDraft, Workspace};
use crate::{
    CaseId, EnrichmentPassage, ExportAudience, NodeKind, NodeRef, PreviewDescriptor, ReviewState,
    SearchHit, VisualSearchHit,
};

use super::audio_player::{AudioPlayerAction, EmbeddedAudioPlayer, format_ms};
use super::pdf_viewer::{EmbeddedPdfViewer, PdfViewerAction};
use super::theme::{self, BadgeTone, MONO_FONT, UI_FONT, palette};

/// Actions bubbled from the Matter workspace up to the root shell.
#[derive(Debug, Clone)]
pub enum MatterAction {
    /// Nothing to bubble.
    None,
    /// Show a status toast.
    Toast(String),
    /// Open `rfd` file picker for discovery files.
    PickDiscoveryFiles,
    /// Open `rfd` folder picker for a discovery folder.
    PickDiscoveryFolder,
    /// Open New Client modal.
    NewClient,
    /// Open New Matter modal.
    NewMatter,
    /// Open New Deadline modal for a matter.
    NewDeadline(String),
    /// Open Add Client Contact modal.
    AddContact {
        /// Client id.
        client_id: String,
        /// Client name.
        client_name: String,
    },
    /// Open Revise Note modal.
    ReviseNote {
        /// Note id.
        note_id: String,
        /// Current body.
        body: String,
    },
    /// Open Link Evidence modal for a passage.
    LinkPassage {
        /// Content id.
        content_id: String,
        /// Short text preview.
        preview: String,
    },
    /// Open New Charge modal.
    NewCharge,
    /// Open New Privileged Issue modal.
    NewIssue,
    /// Enter keyboard Deep Enrichment Sweep for the active case.
    OpenSweep(Option<String>),
    /// Open modular Deep Analysis / Overnight modal (audio sync, visual finder, diarization).
    OpenDeepAnalysis,
    /// Save HTML export via `rfd` or open in browser.
    PrintHtml(ExportAudience),
    /// Save canonical JSON export.
    SaveJson(ExportAudience),
    /// Wake the background intake coordinator after queueing/retrying a job.
    WakeCoordinator,
}

/// Persistent state for the Clients & Cases / Matter Workspace screen.
pub struct MatterScreen {
    selected_matter_id: Option<String>,
    /// Standalone evidence case opened directly (e.g., seeded demo case with no office matter).
    standalone_case_id: Option<CaseId>,
    active_tab: usize,
    caseload_filter: TextFieldState,
    caseload_scroll: ScrollState,

    // File & Notes tab
    note_filter: usize, // 0=All, 1=Client, 2=Matter, 3=Setting
    note_composer: TextAreaState,
    note_scope_idx: usize, // 0=Matter, 1=Client
    file_left_scroll: ScrollState,
    notes_scroll: ScrollState,

    // Discovery & Viewer tab
    search_field: TextFieldState,
    visual_search_mode: bool,
    search_results: Option<Vec<SearchHit>>,
    visual_results: Option<Vec<VisualSearchHit>>,
    selected_source_id: Option<String>,
    selected_content_id: Option<String>,
    sources_scroll: ScrollState,
    passages_scroll: ScrollState,
    current_preview: Option<PreviewDescriptor>,
    still_preview_cache: Option<(PathBuf, u32, u32, PreparedImage)>,
    pdf_viewer: EmbeddedPdfViewer,
    audio_player: EmbeddedAudioPlayer,

    // Analysis tab
    analysis_subtab: usize, // 0=Standing & Gaps, 1=Timeline, 2=Charges & Packets, 3=Privileged Issues
    analysis_scroll: ScrollState,

    // Brief & Export tab
    brief_scroll: ScrollState,
}

impl MatterScreen {
    /// Creates the screen with its embedded PDF worker and audio player.
    pub fn new() -> Self {
        Self {
            selected_matter_id: None,
            standalone_case_id: None,
            active_tab: 0,
            caseload_filter: TextFieldState::new(),
            caseload_scroll: ScrollState::default(),
            note_filter: 0,
            note_composer: TextAreaState::new(),
            note_scope_idx: 0,
            file_left_scroll: ScrollState::default(),
            notes_scroll: ScrollState::default(),
            search_field: TextFieldState::new(),
            visual_search_mode: false,
            search_results: None,
            visual_results: None,
            selected_source_id: None,
            selected_content_id: None,
            sources_scroll: ScrollState::default(),
            passages_scroll: ScrollState::default(),
            current_preview: None,
            still_preview_cache: None,
            pdf_viewer: EmbeddedPdfViewer::new(),
            audio_player: EmbeddedAudioPlayer::new(),
            analysis_subtab: 0,
            analysis_scroll: ScrollState::default(),
            brief_scroll: ScrollState::default(),
        }
    }

    /// Attaches the window waker to the embedded PDF raster worker.
    pub fn attach_waker(&self, waker: liminalkit::windowing::Waker) {
        self.pdf_viewer.attach_waker(waker);
    }

    /// Whether the embedded audio player is currently playing.
    pub const fn is_audio_playing(&self) -> bool {
        self.audio_player.is_playing()
    }

    /// Mutable access to both embedded viewers for the Enrichment Sweep.
    pub fn viewers_mut(&mut self) -> (&mut EmbeddedPdfViewer, &mut EmbeddedAudioPlayer) {
        (&mut self.pdf_viewer, &mut self.audio_player)
    }

    /// Opens a specific office matter (and selects its linked evidence case when present).
    pub fn open_matter(&mut self, workspace: &mut Workspace, matter_id: &str) {
        self.selected_matter_id = Some(matter_id.to_owned());
        self.standalone_case_id = None;
        self.search_results = None;
        self.visual_results = None;
        self.selected_source_id = None;
        self.selected_content_id = None;
        self.current_preview = None;
        self.still_preview_cache = None;
        self.pdf_viewer.clear();
        self.audio_player.stop();
        let _ = workspace.select_matter(matter_id);
    }

    /// Opens a standalone evidence case directly on the Discovery tab.
    pub fn open_evidence_case(&mut self, workspace: &mut Workspace, case_id: CaseId) {
        if let Some(idx) = workspace.cases().iter().position(|(id, _)| id == &case_id) {
            let _ = workspace.select_case(idx);
        }
        self.selected_matter_id = None;
        self.standalone_case_id = Some(case_id);
        self.active_tab = 1; // Discovery & Viewer
        self.search_results = None;
        self.visual_results = None;
        self.selected_source_id = None;
        self.selected_content_id = None;
        self.current_preview = None;
        self.still_preview_cache = None;
        self.pdf_viewer.clear();
        self.audio_player.stop();
    }

    /// Whether the caseload browser (rather than an open matter/case) is shown.
    pub const fn is_caseload_view(&self) -> bool {
        self.selected_matter_id.is_none() && self.standalone_case_id.is_none()
    }

    /// Refreshes discovery state after a drop-folder ingestion.
    pub fn after_discovery_ingested(&mut self) {
        self.active_tab = 1;
        self.search_results = None;
        self.selected_source_id = None;
        self.selected_content_id = None;
    }

    /// Draws either the Caseload Browser or the open Matter/Case Workspace.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect, workspace: &mut Workspace) -> MatterAction {
        if self.selected_matter_id.is_none() && self.standalone_case_id.is_none() {
            return self.draw_caseload(ui, area, workspace);
        }
        self.draw_workspace(ui, area, workspace)
    }

    fn draw_caseload(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
    ) -> MatterAction {
        enum CaseloadRow {
            Matter(String, String),
            StandaloneCase(CaseId, String),
        }
        let mut action = MatterAction::None;
        let gap = ui.px(10);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let bar = hstack(
            rows[0],
            ui.px(6),
            &[Length::FILL, Length::Px(ui.px(110)), Length::Px(ui.px(116))],
        );
        ui.text_field(&mut self.caseload_filter, bar[0], "Filter...", false, false);
        if theme::btn(ui, bar[1], "+ New Client", body, neutral) {
            action = MatterAction::NewClient;
        }
        if theme::btn(ui, bar[2], "+ New Matter", body, primary) {
            action = MatterAction::NewMatter;
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let filter = self.caseload_filter.text().trim().to_ascii_lowercase();

        let mut entries = Vec::new();
        for (id, label) in workspace.office_matters().unwrap_or_default() {
            if filter.is_empty() || label.to_ascii_lowercase().contains(&filter) {
                entries.push(CaseloadRow::Matter(id, label));
            }
        }
        for (cid, cname) in workspace.cases() {
            if filter.is_empty() || cname.to_ascii_lowercase().contains(&filter) {
                entries.push(CaseloadRow::StandaloneCase(cid.clone(), cname.clone()));
            }
        }

        if entries.is_empty() {
            ui.label(
                panel.inset(ui.px(16)),
                "No matters yet.",
                palette::MUTED,
                Align::Left,
            );
            return action;
        }

        let heights = vec![ui.px(32); entries.len()];
        let mut open_matter_id = None;
        let mut open_case_id = None;
        ui.scroll_list(&mut self.caseload_scroll, panel, &heights, |ui, i, r| {
            if ui.input.hovering(r) {
                ui.painter.fill_rect(r, palette::HOVER);
            }
            if ui.input.take_click(r) {
                match &entries[i] {
                    CaseloadRow::Matter(id, _) => open_matter_id = Some(id.clone()),
                    CaseloadRow::StandaloneCase(cid, _) => open_case_id = Some(cid.clone()),
                }
            }
            let cols = hstack(
                r.inset(ui.px(4)),
                ui.px(8),
                &[Length::Px(ui.px(110)), Length::FILL, Length::Px(ui.px(74))],
            );
            match &entries[i] {
                CaseloadRow::Matter(_, label) => {
                    theme::status_badge(ui, cols[0], "Office Matter", BadgeTone::Ok);
                    ui.label(cols[1], label, palette::INK, Align::Left);
                    ui.label(cols[2], "Open >", palette::ACCENT, Align::Right);
                }
                CaseloadRow::StandaloneCase(_, name) => {
                    theme::status_badge(ui, cols[0], "Evidence Case", BadgeTone::Neutral);
                    ui.label(cols[1], name, palette::INK, Align::Left);
                    ui.label(cols[2], "Review >", palette::ACCENT, Align::Right);
                }
            }
        });

        if let Some(mid) = open_matter_id {
            self.open_matter(workspace, &mid);
        } else if let Some(cid) = open_case_id {
            self.open_evidence_case(workspace, cid);
        }
        action
    }

    fn draw_workspace(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let matter_view = self
            .selected_matter_id
            .as_deref()
            .and_then(|mid| workspace.matter_workspace(mid).ok());

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(40)), Length::Px(ui.px(32)), Length::FILL],
        );
        let (header_rect, tabs_rect, content_rect) = (rows[0], rows[1], rows[2]);

        // --- Persistent Matter Header ---
        let header = ui.flat_panel(header_rect, palette::PANEL, palette::EDGE, false);
        let hcols = hstack(
            header,
            ui.px(6),
            &[
                Length::Px(ui.px(88)),
                Length::FILL,
                Length::Px(ui.px(110)),
                Length::Px(ui.px(110)),
                Length::Px(ui.px(112)),
                Length::Px(ui.px(116)),
            ],
        );
        if theme::btn(ui, hcols[0], "< Caseload", body, neutral) {
            self.selected_matter_id = None;
            self.standalone_case_id = None;
            self.pdf_viewer.clear();
            self.audio_player.stop();
            return MatterAction::None;
        }

        if let Some(mv) = &matter_view {
            let num = mv.matter.court_number.as_deref().unwrap_or("No docket #");
            let title = format!(
                "{}  |  {}  ({})",
                mv.client.display_name, mv.matter.caption, num
            );
            ui.label(
                hcols[1],
                &theme::truncate_chars(&title, 66),
                palette::INK,
                Align::Left,
            );
            if ui.button(hcols[2], &theme::pretty_enum(&mv.matter.custody_state)) {
                let cur = CustodyState::ALL
                    .iter()
                    .position(|c| c.as_str() == mv.matter.custody_state)
                    .unwrap_or(0);
                let next = CustodyState::ALL[(cur + 1) % CustodyState::ALL.len()];
                if workspace.update_custody_state(&mv.matter.id, next).is_ok() {
                    action = MatterAction::Toast(format!(
                        "Custody set to {}.",
                        theme::pretty_enum(next.as_str())
                    ));
                }
            }
            if ui.button(hcols[3], &theme::pretty_enum(&mv.matter.offer_state)) {
                let cur = OfferState::ALL
                    .iter()
                    .position(|o| o.as_str() == mv.matter.offer_state)
                    .unwrap_or(0);
                let next = OfferState::ALL[(cur + 1) % OfferState::ALL.len()];
                if workspace
                    .update_offer_state(&mv.matter.id, next, None)
                    .is_ok()
                {
                    action = MatterAction::Toast(format!(
                        "Offer set to {}.",
                        theme::pretty_enum(next.as_str())
                    ));
                }
            }
        } else if let Some((_, case_name)) = workspace.active_case() {
            ui.label(
                hcols[1],
                &format!("Evidence Case: {case_name}"),
                palette::INK,
                Align::Left,
            );
        }

        if theme::btn(ui, hcols[4], "+ Add Files", body, neutral) {
            action = MatterAction::PickDiscoveryFiles;
        }
        if theme::btn(ui, hcols[5], "+ Add Folder", body, primary) {
            action = MatterAction::PickDiscoveryFolder;
        }

        // --- 4 Clean Tabs ---
        let tab_labels = [
            "FILE & NOTES",
            "DISCOVERY & VIEWER",
            "CASE ANALYSIS",
            "BRIEF & EXPORT",
        ];
        ui.underline_tabs(
            &mut self.active_tab,
            tabs_rect,
            &tab_labels,
            mono,
            palette::INK,
            palette::MUTED,
            palette::ACCENT,
            3,
        );

        let sub_action = match self.active_tab {
            0 => self.draw_file_and_notes_tab(ui, content_rect, workspace, matter_view.as_ref()),
            1 => self.draw_discovery_and_viewer_tab(
                ui,
                content_rect,
                workspace,
                matter_view.as_ref(),
            ),
            2 => self.draw_analysis_tab(ui, content_rect, workspace),
            _ => self.draw_brief_and_export_tab(ui, content_rect, workspace),
        };
        if !matches!(sub_action, MatterAction::None) {
            action = sub_action;
        }
        action
    }

    fn draw_file_and_notes_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        matter_view: Option<&crate::gui::MatterWorkspaceView>,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(10);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let Some(mv) = matter_view else {
            let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
            ui.label(
                panel.inset(ui.px(16)),
                "Standalone evidence case (no linked office matter).",
                palette::MUTED,
                Align::Left,
            );
            return action;
        };

        let cols = hstack(area, gap, &[Length::Flex(2.0), Length::Flex(3.0)]);
        let left = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let right = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);

        // --- Left: Client Profile, Contacts, Deadlines, Settings ---
        let mut left_items: Vec<LeftFileItem> = Vec::new();
        left_items.push(LeftFileItem::Header(format!(
            "Client: {}",
            mv.client.display_name
        )));
        if let Some(dob) = &mv.client.date_of_birth {
            left_items.push(LeftFileItem::Text(format!("DOB: {dob}")));
        }
        if !mv.client.aliases.is_empty() {
            left_items.push(LeftFileItem::Text(format!(
                "Aliases: {}",
                mv.client.aliases.join(", ")
            )));
        }
        for c in &mv.client.contacts {
            left_items.push(LeftFileItem::Copyable {
                text: format!("{}: {}", theme::pretty_enum(&c.kind), c.value),
                value: c.value.clone(),
            });
        }
        left_items.push(LeftFileItem::AddContactBtn);

        left_items.push(LeftFileItem::Header("Matter Posture".to_owned()));
        left_items.push(LeftFileItem::StatusCycle(mv.matter.status.clone()));
        if let Some(num) = &mv.matter.court_number {
            left_items.push(LeftFileItem::Copyable {
                text: format!("Docket #: {num}"),
                value: num.clone(),
            });
        }
        if let Some(ch) = &mv.matter.charge_summary {
            left_items.push(LeftFileItem::Text(format!("Charges: {ch}")));
        }
        if let Some(offer_sum) = &mv.matter.offer_summary {
            left_items.push(LeftFileItem::Text(format!("Offer terms: {offer_sum}")));
        }
        if mv.matter.evidence_case_id.is_none() {
            left_items.push(LeftFileItem::CreateLinkedCaseBtn);
        }

        left_items.push(LeftFileItem::Header("Deadlines".to_owned()));
        for dl in &mv.matter.deadlines {
            left_items.push(LeftFileItem::Deadline {
                id: dl.id.clone(),
                text: format!("{} | {}", dl.due_date, dl.description),
                satisfied: dl.satisfied,
            });
        }
        left_items.push(LeftFileItem::AddDeadlineBtn);

        left_items.push(LeftFileItem::Header("Court Settings".to_owned()));
        for s in &mv.matter.settings {
            let line = format!(
                "{} {} | {}{}",
                s.date,
                s.time.as_deref().unwrap_or(""),
                theme::pretty_enum(&s.appearance_type),
                s.outcome
                    .as_deref()
                    .map_or(String::new(), |o| format!(" - {o}"))
            );
            left_items.push(LeftFileItem::Text(line));
        }

        let heights: Vec<i32> = left_items
            .iter()
            .map(|item| match item {
                LeftFileItem::AddContactBtn
                | LeftFileItem::AddDeadlineBtn
                | LeftFileItem::CreateLinkedCaseBtn
                | LeftFileItem::StatusCycle(_)
                | LeftFileItem::Deadline { .. }
                | LeftFileItem::Copyable { .. } => ui.px(28),
                _ => ui.px(22),
            })
            .collect();

        let mut satisfy_dl = None;
        let mut cycle_status = None;
        let mut create_case = false;
        let mut mark_contacted = false;
        let mut copied = None;

        ui.scroll_list(
            &mut self.file_left_scroll,
            left,
            &heights,
            |ui, i, r| match &left_items[i] {
                LeftFileItem::Header(t) => ui.label(r, t, palette::INK, Align::Left),
                LeftFileItem::Text(t) => {
                    ui.label(
                        r,
                        &theme::truncate_chars(t, 56),
                        palette::MUTED,
                        Align::Left,
                    );
                }
                LeftFileItem::Copyable { text, value } => {
                    let c = hstack(r, ui.px(6), &[Length::FILL, Length::Px(ui.px(54))]);
                    ui.label(c[0], text, palette::INK, Align::Left);
                    if ui.button(c[1], "Copy") {
                        theme::copy_text(value);
                        copied = Some(format!("Copied {value}"));
                    }
                }
                LeftFileItem::AddContactBtn => {
                    let c = hstack(r, ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0)]);
                    if ui.button(c[0], "+ Add Contact") {
                        action = MatterAction::AddContact {
                            client_id: mv.client.id.clone(),
                            client_name: mv.client.display_name.clone(),
                        };
                    }
                    if ui.button(c[1], "Contacted Today") {
                        mark_contacted = true;
                    }
                }
                LeftFileItem::StatusCycle(cur_str) => {
                    if ui.button(r, &format!("Status: {}", theme::pretty_enum(cur_str))) {
                        let cur = MatterStatus::ALL
                            .iter()
                            .position(|s| s.as_str() == cur_str)
                            .unwrap_or(0);
                        cycle_status = Some(MatterStatus::ALL[(cur + 1) % MatterStatus::ALL.len()]);
                    }
                }
                LeftFileItem::CreateLinkedCaseBtn => {
                    if theme::btn(ui, r, "Link Discovery Case", body, primary) {
                        create_case = true;
                    }
                }
                LeftFileItem::Deadline {
                    id,
                    text,
                    satisfied,
                } => {
                    let c = hstack(r, ui.px(6), &[Length::FILL, Length::Px(ui.px(62))]);
                    let col = if *satisfied {
                        palette::OK_TEXT
                    } else {
                        palette::INK
                    };
                    ui.label(c[0], &theme::truncate_chars(text, 44), col, Align::Left);
                    if *satisfied {
                        theme::status_badge(ui, c[1], "Done", BadgeTone::Ok);
                    } else if ui.button(c[1], "Done") {
                        satisfy_dl = Some(id.clone());
                    }
                }
                LeftFileItem::AddDeadlineBtn => {
                    if ui.button(r, "+ Add Deadline") {
                        action = MatterAction::NewDeadline(mv.matter.id.clone());
                    }
                }
            },
        );

        if let Some(id) = satisfy_dl {
            let _ = workspace.satisfy_deadline(&id);
            action = MatterAction::Toast("Deadline satisfied.".to_owned());
        } else if let Some(st) = cycle_status {
            let _ = workspace.update_matter_status(&mv.matter.id, st);
            action = MatterAction::Toast(format!(
                "Status set to {}.",
                theme::pretty_enum(st.as_str())
            ));
        } else if create_case {
            match workspace.open_and_link_case_for_matter(&mv.matter.id) {
                Ok(_) => {
                    action = MatterAction::Toast("Discovery case linked.".to_owned());
                }
                Err(err) => action = MatterAction::Toast(err.to_string()),
            }
        } else if mark_contacted {
            let today = theme::today_date();
            match workspace.record_client_contact(&mv.matter.id, &today) {
                Ok(_) => action = MatterAction::Toast(format!("Contact logged ({today}).")),
                Err(err) => action = MatterAction::Toast(err.to_string()),
            }
        } else if let Some(msg) = copied {
            action = MatterAction::Toast(msg);
        }

        // --- Right: Unified Chronological Notes Stream + Inline Composer ---
        let nstack = vstack(
            right,
            ui.px(8),
            &[
                Length::Px(ui.px(26)),
                Length::Px(ui.px(96)),
                Length::Px(ui.px(28)),
                Length::FILL,
            ],
        );

        let frow = hstack(nstack[0], ui.px(8), &[Length::Px(ui.px(84)), Length::FILL]);
        ui.label(frow[0], "Note", palette::INK, Align::Left);
        if let Some(i) = ui.segmented(
            frow[1],
            &["Matter", "Client"],
            self.note_scope_idx,
            mono,
            neutral,
            2,
        ) {
            self.note_scope_idx = i;
        }

        let ctrl_enter = ui.input.modifiers().control && ui.input.keys().contains(&KeyInput::Enter);
        ui.text_area(&mut self.note_composer, nstack[1], "Write a note...", false);

        let save_row = hstack(nstack[2], ui.px(6), &[Length::FILL, Length::Px(ui.px(110))]);
        if let Some(i) = ui.segmented(
            save_row[0],
            &["All", "Client", "Matter", "Setting"],
            self.note_filter,
            mono,
            neutral,
            2,
        ) {
            self.note_filter = i;
        }
        if ctrl_enter || theme::btn(ui, save_row[1], "Save Note", body, primary) {
            let text = self.note_composer.text().trim().to_owned();
            if !text.is_empty() {
                let (scope, subject_id) = if self.note_scope_idx == 1 {
                    (NoteScope::Client, mv.client.id.clone())
                } else {
                    (NoteScope::Matter, mv.matter.id.clone())
                };
                match workspace.write_office_note(&NoteDraft {
                    scope,
                    subject_id,
                    body: text,
                }) {
                    Ok(_) => {
                        self.note_composer.set_text("");
                        action = MatterAction::Toast("Note saved.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
        }

        let filtered_notes: Vec<&crate::gui::UnifiedNote> = mv
            .unified_notes
            .iter()
            .filter(|item| match self.note_filter {
                1 => item.note.scope == "client",
                2 => item.note.scope == "matter",
                3 => item.note.scope == "appearance",
                _ => true,
            })
            .collect();

        if filtered_notes.is_empty() {
            ui.label(
                nstack[3].inset(ui.px(10)),
                "No notes recorded yet for this filter.",
                palette::MUTED,
                Align::Left,
            );
        } else {
            let nheights = vec![ui.px(54); filtered_notes.len()];
            let mut revise_req = None;
            ui.scroll_list(&mut self.notes_scroll, nstack[3], &nheights, |ui, i, r| {
                let item = filtered_notes[i];
                let card = ui.flat_panel(r.inset(ui.px(2)), 0xf8f7f3, palette::EDGE, false);
                let crows = vstack(card, ui.px(2), &[Length::Px(ui.px(20)), Length::FILL]);
                let head = hstack(
                    crows[0],
                    ui.px(6),
                    &[Length::Px(ui.px(92)), Length::FILL, Length::Px(ui.px(60))],
                );
                theme::status_badge(ui, head[0], &item.scope_label, BadgeTone::Neutral);
                let meta = format!(
                    "{} | v{} | {}",
                    item.note.author,
                    item.note.version,
                    item.note.created_at.chars().take(16).collect::<String>()
                );
                ui.label_styled(head[1], &meta, mono, palette::MUTED, Align::Left);
                if ui.button(head[2], "Revise") {
                    revise_req = Some((item.note.id.clone(), item.note.body.clone()));
                }
                ui.label(
                    crows[1],
                    &theme::truncate_chars(&item.note.body, 96),
                    palette::INK,
                    Align::Left,
                );
            });
            if let Some((note_id, body)) = revise_req {
                action = MatterAction::ReviseNote { note_id, body };
            }
        }

        action
    }

    fn draw_discovery_and_viewer_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        matter_view: Option<&crate::gui::MatterWorkspaceView>,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        if workspace.active_case().is_none() {
            let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
            let stack = vstack(
                panel.inset(ui.px(20)),
                gap,
                &[Length::Px(ui.px(26)), Length::Px(ui.px(32)), Length::FILL],
            );
            ui.label(
                stack[0],
                "No discovery linked.",
                palette::MUTED,
                Align::Left,
            );
            if let Some(mv) = matter_view
                && theme::btn(
                    ui,
                    Rect::new(stack[1].x, stack[1].y, ui.px(200), stack[1].h),
                    "Link Discovery Case",
                    body,
                    primary,
                )
            {
                match workspace.open_and_link_case_for_matter(&mv.matter.id) {
                    Ok(_) => {
                        action = MatterAction::Toast("Discovery case linked.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            return action;
        }

        // 3-column Discovery layout:
        // Col 0 (23%): Production summaries + Sources + Search
        // Col 1 (32%): Clickable Passages / Search Hits
        // Col 2 (45%): Embedded PDF / Audio / Video Viewer + 1-click Action Bar
        let cols = hstack(
            area,
            gap,
            &[Length::Flex(23.0), Length::Flex(32.0), Length::Flex(45.0)],
        );
        let left_panel = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let mid_panel = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);
        let right_panel = ui.flat_panel(cols[2], palette::PANEL, palette::EDGE, false);

        // --- Column 0: Case Search + Import + Sources ---
        let lstack = vstack(
            left_panel,
            ui.px(6),
            &[
                Length::Px(ui.px(28)),
                Length::Px(ui.px(28)),
                Length::Px(ui.px(22)),
                Length::FILL,
                Length::Px(ui.px(28)),
            ],
        );
        let srow = hstack(
            lstack[0],
            ui.px(4),
            &[Length::FILL, Length::Px(ui.px(56)), Length::Px(ui.px(48))],
        );
        let search_enter = ui.input.keys().contains(&KeyInput::Enter);
        let (_, sf) = ui.text_field_input(&mut self.search_field, srow[0], false, false);
        let placeholder = if self.visual_search_mode {
            "Visual frame..."
        } else {
            "Search text..."
        };
        ui.paint_text_field(&mut self.search_field, srow[0], placeholder, sf, false);
        let mode_label = if self.visual_search_mode {
            "Visual"
        } else {
            "Text"
        };
        if theme::btn(
            ui,
            srow[1],
            mode_label,
            body,
            if self.visual_search_mode {
                primary
            } else {
                neutral
            },
        ) {
            self.visual_search_mode = !self.visual_search_mode;
            self.search_results = None;
            self.visual_results = None;
        }
        let run_search = (sf && search_enter) || ui.button(srow[2], "Find");
        if run_search {
            let q = self.search_field.text().trim();
            if q.is_empty() {
                self.search_results = None;
                self.visual_results = None;
            } else if self.visual_search_mode {
                match workspace.search_visual(q, 24) {
                    Ok(hits) => {
                        self.search_results = None;
                        self.visual_results = Some(hits);
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            } else {
                match workspace.search_hits(q, 100) {
                    Ok(hits) => {
                        self.visual_results = None;
                        self.search_results = Some(hits);
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
        }

        let imp_row = hstack(lstack[1], ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0)]);
        if theme::btn(ui, imp_row[0], "+ Files", body, neutral) {
            action = MatterAction::PickDiscoveryFiles;
        }
        if theme::btn(ui, imp_row[1], "+ Folder", body, primary) {
            action = MatterAction::PickDiscoveryFolder;
        }

        let sources = workspace.enrichment_sources().unwrap_or_default();
        let summaries = workspace.production_summaries().unwrap_or_default();
        let intake_jobs = workspace.intake_jobs().unwrap_or_default();
        let active_jobs = intake_jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.state,
                    crate::IntakeJobState::Queued
                        | crate::IntakeJobState::Running
                        | crate::IntakeJobState::Importing
                )
            })
            .count();
        let failed_jobs = intake_jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.state,
                    crate::IntakeJobState::Failed | crate::IntakeJobState::Interrupted
                )
            })
            .count();
        let header_line = if active_jobs > 0 {
            format!(
                "{} sources | {active_jobs} intake job(s) running...",
                sources.len()
            )
        } else if failed_jobs > 0 {
            format!(
                "{} sources | {failed_jobs} intake job(s) failed",
                sources.len()
            )
        } else if summaries.is_empty() {
            "No sources".to_owned()
        } else {
            let total_passages: u32 = summaries.iter().map(|s| s.passages).sum();
            let total_unrev: u32 = summaries.iter().map(|s| s.unreviewed).sum();
            format!(
                "{} sources | {total_passages} passages ({total_unrev} unrev)",
                sources.len()
            )
        };
        let header_color = if failed_jobs > 0 {
            palette::DANGER_TEXT
        } else if active_jobs > 0 {
            palette::WARN_TEXT
        } else {
            palette::MUTED
        };
        ui.label_styled(lstack[2], &header_line, mono, header_color, Align::Left);

        if self.selected_source_id.is_none()
            && let Some(first) = sources.first()
        {
            self.selected_source_id = Some(first.source_id.clone());
        }

        if sources.is_empty() {
            ui.label(
                lstack[3].inset(ui.px(8)),
                "Drop files or folders to add discovery.",
                palette::MUTED,
                Align::Left,
            );
        } else {
            let sheights = vec![ui.px(42); sources.len()];
            let mut picked_source = None;
            ui.scroll_list(
                &mut self.sources_scroll,
                lstack[3],
                &sheights,
                |ui, i, r| {
                    let src = &sources[i];
                    let selected = self.selected_source_id.as_deref()
                        == Some(src.source_id.as_str())
                        && self.search_results.is_none();
                    if selected {
                        ui.painter.fill_rect(r, palette::SELECTION);
                    } else if ui.input.hovering(r) {
                        ui.painter.fill_rect(r, palette::HOVER);
                    }
                    if ui.input.take_click(r) {
                        picked_source = Some(src.source_id.clone());
                    }
                    let srows = vstack(
                        r.inset(ui.px(4)),
                        ui.px(2),
                        &[Length::Px(ui.px(18)), Length::FILL],
                    );
                    ui.label(
                        srows[0],
                        &theme::truncate_chars(&src.name, 30),
                        palette::INK,
                        Align::Left,
                    );
                    let meta = format!("{} | {} passages", src.kind, src.passages);
                    ui.label_styled(srows[1], &meta, mono, palette::MUTED, Align::Left);
                },
            );
            if let Some(sid) = picked_source {
                self.selected_source_id = Some(sid);
                self.search_results = None;
                self.visual_results = None;
                self.selected_content_id = None;
                self.current_preview = None;
            }
        }

        let bottom_row = hstack(lstack[4], ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0)]);
        if theme::btn(ui, bottom_row[0], "Enrichment Sweep", body, neutral) {
            action = MatterAction::OpenSweep(self.selected_source_id.clone());
        }
        if theme::btn(ui, bottom_row[1], "Deep Analysis...", body, neutral) {
            action = MatterAction::OpenDeepAnalysis;
        }

        // --- Column 1: Passages or Search Hits ---
        let mut active_passage: Option<EnrichmentPassage> = None;
        let mut clicked_passage: Option<EnrichmentPassage> = None;

        if let Some(vhits) = self.visual_results.clone() {
            let mstack = vstack(mid_panel, ui.px(6), &[Length::Px(ui.px(24)), Length::FILL]);
            let hbar = hstack(mstack[0], ui.px(6), &[Length::FILL, Length::Px(ui.px(68))]);
            ui.label(
                hbar[0],
                &format!("Visual frames ({}, chronological)", vhits.len()),
                palette::INK,
                Align::Left,
            );
            if ui.button(hbar[1], "Clear") {
                self.visual_results = None;
            }
            if vhits.is_empty() {
                ui.label(
                    mstack[1].inset(ui.px(10)),
                    "No indexed keyframes matched.",
                    palette::MUTED,
                    Align::Left,
                );
            } else {
                let pheights = vec![ui.px(56); vhits.len()];
                let mut picked_vhit: Option<usize> = None;
                ui.scroll_list(
                    &mut self.passages_scroll,
                    mstack[1],
                    &pheights,
                    |ui, i, r| {
                        let item = &vhits[i];
                        let selected = self.selected_content_id.as_deref()
                            == Some(item.hit.source_id.as_str());
                        if selected {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            picked_vhit = Some(i);
                        }
                        let card = r.inset(ui.px(4));
                        let prows = vstack(card, ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                        ui.label_styled(
                            prows[0],
                            &format!(
                                "{} @ {} [{}]",
                                item.hit.source, item.hit.locator, item.hit.review_state
                            ),
                            mono,
                            palette::ACCENT,
                            Align::Left,
                        );
                        let sub = item.still_path.as_ref().map_or_else(
                            || "Derived still locator (click to open video)".to_owned(),
                            |_| {
                                "Click to preview retained keyframe still & open original video"
                                    .to_owned()
                            },
                        );
                        ui.label(prows[1], &sub, palette::MUTED, Align::Left);
                    },
                );
                if let Some(idx) = picked_vhit {
                    let item = &vhits[idx];
                    self.selected_content_id = Some(item.hit.source_id.clone());
                    if !item.video_source_id.is_empty() {
                        self.selected_source_id = Some(item.video_source_id.clone());
                    }
                    let original_path = workspace
                        .source_location(&item.video_source_id)
                        .ok()
                        .map(|loc| loc.path);
                    self.current_preview = Some(PreviewDescriptor::Video {
                        original_path,
                        start_ms: item.start_ms.unwrap_or(0),
                        end_ms: item.end_ms.unwrap_or(0),
                        frames: item.still_path.iter().cloned().collect(),
                        verified_context: true,
                    });
                }
            }
        } else if let Some(hits) = self.search_results.clone() {
            let mstack = vstack(mid_panel, ui.px(6), &[Length::Px(ui.px(24)), Length::FILL]);
            let hbar = hstack(mstack[0], ui.px(6), &[Length::FILL, Length::Px(ui.px(68))]);
            ui.label(
                hbar[0],
                &format!("Search hits ({})", hits.len()),
                palette::INK,
                Align::Left,
            );
            if ui.button(hbar[1], "Clear") {
                self.search_results = None;
            }
            let pheights = vec![ui.px(62); hits.len()];
            let mut picked_hit: Option<usize> = None;
            ui.scroll_list(
                &mut self.passages_scroll,
                mstack[1],
                &pheights,
                |ui, i, r| {
                    let hit = &hits[i];
                    let selected = self.selected_content_id.as_deref() == Some(hit.id.as_str());
                    if selected {
                        ui.painter.fill_rect(r, palette::SELECTION);
                    } else if ui.input.hovering(r) {
                        ui.painter.fill_rect(r, palette::HOVER);
                    }
                    if ui.input.take_click(r) {
                        picked_hit = Some(i);
                    }
                    let card = r.inset(ui.px(4));
                    let prows = vstack(card, ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                    ui.label_styled(
                        prows[0],
                        &format!("{} @ {} [{}]", hit.source, hit.locator, hit.review_state),
                        mono,
                        palette::ACCENT,
                        Align::Left,
                    );
                    ui.label(
                        prows[1],
                        &theme::truncate_chars(&hit.text, 84),
                        palette::INK,
                        Align::Left,
                    );
                },
            );
            if let Some(idx) = picked_hit {
                let hit = &hits[idx];
                self.selected_content_id = Some(hit.id.clone());
                // Find the owning source to load full passage + preview descriptor.
                for src in &sources {
                    if src.name == hit.source
                        && let Ok(passages) = workspace.source_passages(&src.source_id)
                        && let Some(found) = passages.into_iter().find(|p| p.content_id == hit.id)
                    {
                        self.selected_source_id = Some(src.source_id.clone());
                        clicked_passage = Some(found);
                        break;
                    }
                }
            }
        } else {
            let passages = self
                .selected_source_id
                .as_deref()
                .and_then(|sid| workspace.source_passages(sid).ok())
                .unwrap_or_default();
            if self.selected_content_id.is_none()
                && let Some(first) = passages.first()
            {
                self.selected_content_id = Some(first.content_id.clone());
                clicked_passage = Some(first.clone());
            }
            active_passage = self
                .selected_content_id
                .as_deref()
                .and_then(|cid| passages.iter().find(|p| p.content_id == cid).cloned());

            let selected_src = self
                .selected_source_id
                .as_deref()
                .and_then(|sid| sources.iter().find(|s| s.source_id == sid));
            if passages.is_empty()
                && self.current_preview.is_none()
                && let Some(src) = selected_src
            {
                self.sync_preview_for_source(workspace, &src.source_id, &src.kind);
            }

            let alignments = self
                .selected_source_id
                .as_deref()
                .and_then(|sid| workspace.source_sync_alignments(sid).ok())
                .unwrap_or_default();
            let align_height = if alignments.is_empty() {
                0
            } else {
                ui.px(24) + ui.px(24) * (alignments.len().min(3) as i32) + ui.px(8)
            };
            let mstack = if alignments.is_empty() {
                vstack(mid_panel, ui.px(6), &[Length::Px(ui.px(22)), Length::FILL])
            } else {
                vstack(
                    mid_panel,
                    ui.px(6),
                    &[
                        Length::Px(ui.px(22)),
                        Length::Px(align_height),
                        Length::FILL,
                    ],
                )
            };
            ui.label(
                mstack[0],
                &format!("Passages ({})", passages.len()),
                palette::INK,
                Align::Left,
            );
            let mut jump_to_partner: Option<String> = None;
            let content_area = if alignments.is_empty() {
                mstack[1]
            } else {
                let banner = ui.flat_panel(mstack[1], palette::BG, palette::EDGE, false);
                let visible = alignments.len().min(3);
                let mut row_lens = vec![Length::Px(ui.px(18))];
                row_lens.extend(std::iter::repeat_n(Length::Px(ui.px(22)), visible));
                let brows = vstack(banner.inset(ui.px(4)), ui.px(2), &row_lens);
                ui.label_styled(
                    brows[0],
                    &format!("Synced cameras ({})", alignments.len()),
                    mono,
                    palette::ACCENT,
                    Align::Left,
                );
                for (idx, align) in alignments.iter().take(visible).enumerate() {
                    let row_rect = brows[idx + 1];
                    if ui.input.hovering(row_rect) {
                        ui.painter.fill_rect(row_rect, palette::HOVER);
                    }
                    if ui.input.take_click(row_rect) {
                        jump_to_partner = Some(align.partner_source_id.clone());
                    }
                    let cols = hstack(row_rect, ui.px(4), &[Length::FILL, Length::Px(ui.px(74))]);
                    let summary = format!(
                        "{} — {}",
                        align.partner_name,
                        align
                            .rationale
                            .strip_prefix("audio cross-correlation: ")
                            .unwrap_or(&align.rationale)
                    );
                    ui.label_styled(
                        cols[0],
                        &theme::truncate_chars(&summary, 58),
                        mono,
                        palette::INK,
                        Align::Left,
                    );
                    let tone = match align.review_state.as_str() {
                        "verified" => BadgeTone::Ok,
                        "reviewed" => BadgeTone::Neutral,
                        _ => BadgeTone::Warn,
                    };
                    theme::status_badge(ui, cols[1], &align.review_state, tone);
                }
                mstack[2]
            };
            if let Some(partner_id) = jump_to_partner {
                self.selected_source_id = Some(partner_id);
                self.search_results = None;
                self.selected_content_id = None;
                self.current_preview = None;
            }
            if passages.is_empty()
                && let Some(src) = selected_src
            {
                let latest_job = intake_jobs
                    .iter()
                    .find(|job| job.source_id == src.source_id);
                let empty_rows = vstack(
                    content_area.inset(ui.px(10)),
                    ui.px(8),
                    &[
                        Length::Px(ui.px(22)),
                        Length::Px(ui.px(44)),
                        Length::Px(ui.px(32)),
                        Length::FILL,
                    ],
                );
                if let Some(job) = latest_job {
                    let (status_label, tone, detail) = match job.state {
                        crate::IntakeJobState::Queued => (
                            "QUEUED",
                            BadgeTone::Warn,
                            format!("Waiting to run {} adapter...", job.modality),
                        ),
                        crate::IntakeJobState::Running | crate::IntakeJobState::Importing => (
                            "PROCESSING",
                            BadgeTone::Warn,
                            job.message
                                .clone()
                                .unwrap_or_else(|| format!("Running {} adapter...", job.modality)),
                        ),
                        crate::IntakeJobState::Failed | crate::IntakeJobState::Interrupted => (
                            "FAILED",
                            BadgeTone::Danger,
                            job.error
                                .clone()
                                .or_else(|| job.message.clone())
                                .unwrap_or_else(|| "Adapter job failed.".to_owned()),
                        ),
                        crate::IntakeJobState::Completed => (
                            "COMPLETED",
                            BadgeTone::Ok,
                            "Adapter completed with no extracted passages.".to_owned(),
                        ),
                    };
                    let badge_row = hstack(
                        empty_rows[0],
                        ui.px(8),
                        &[Length::Px(ui.px(96)), Length::FILL],
                    );
                    theme::status_badge(ui, badge_row[0], status_label, tone);
                    ui.label(badge_row[1], &job.modality, palette::MUTED, Align::Left);
                    ui.label_styled(
                        empty_rows[1],
                        &theme::truncate_chars(&detail, 120),
                        mono,
                        palette::INK,
                        Align::Left,
                    );
                    if matches!(
                        job.state,
                        crate::IntakeJobState::Failed | crate::IntakeJobState::Interrupted
                    ) && theme::btn(
                        ui,
                        Rect::new(
                            empty_rows[2].x,
                            empty_rows[2].y,
                            ui.px(140),
                            empty_rows[2].h,
                        ),
                        "Retry Processing",
                        body,
                        primary,
                    ) {
                        match workspace.enqueue_processing_for_source(&src.source_id) {
                            Ok(_) => action = MatterAction::WakeCoordinator,
                            Err(err) => action = MatterAction::Toast(err.to_string()),
                        }
                    }
                } else {
                    ui.label(
                        empty_rows[0],
                        "No passages extracted yet.",
                        palette::MUTED,
                        Align::Left,
                    );
                    ui.label(
                        empty_rows[1],
                        "The original file is viewable/playable on the right. Queue background extraction when ready.",
                        palette::MUTED,
                        Align::Left,
                    );
                    if matches!(src.kind.as_str(), "document" | "audio" | "video")
                        && theme::btn(
                            ui,
                            Rect::new(
                                empty_rows[2].x,
                                empty_rows[2].y,
                                ui.px(156),
                                empty_rows[2].h,
                            ),
                            "Run Processing Now",
                            body,
                            primary,
                        )
                    {
                        match workspace.enqueue_processing_for_source(&src.source_id) {
                            Ok(_) => action = MatterAction::WakeCoordinator,
                            Err(err) => action = MatterAction::Toast(err.to_string()),
                        }
                    }
                }
            } else {
                let speaker_candidates = self
                    .selected_source_id
                    .as_deref()
                    .and_then(|sid| workspace.source_speaker_candidates(sid).ok())
                    .unwrap_or_default();
                let pheights = vec![ui.px(60); passages.len()];
                ui.scroll_list(
                    &mut self.passages_scroll,
                    content_area,
                    &pheights,
                    |ui, i, r| {
                        let p = &passages[i];
                        let selected =
                            self.selected_content_id.as_deref() == Some(p.content_id.as_str());
                        if selected {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            clicked_passage = Some(p.clone());
                        }
                        let card = r.inset(ui.px(4));
                        let prows = vstack(card, ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                        let speaker_tag = if p.effective.speaker_entity_id.is_none() {
                            speaker_candidates.get(&p.content_id)
                        } else {
                            None
                        };
                        if let Some(label) = speaker_tag {
                            let h = hstack(
                                prows[0],
                                ui.px(4),
                                &[Length::FILL, Length::Px(ui.px(108)), Length::Px(ui.px(78))],
                            );
                            ui.label_styled(h[0], &p.locator, mono, palette::MUTED, Align::Left);
                            theme::status_badge(
                                ui,
                                h[1],
                                &format!("{label} ?"),
                                BadgeTone::Neutral,
                            );
                            let tone = match p.content_review_state.as_str() {
                                "verified" => BadgeTone::Ok,
                                "reviewed" => BadgeTone::Neutral,
                                "rejected" => BadgeTone::Danger,
                                _ => BadgeTone::Warn,
                            };
                            theme::status_badge(ui, h[2], &p.content_review_state, tone);
                        } else {
                            let h =
                                hstack(prows[0], ui.px(4), &[Length::FILL, Length::Px(ui.px(78))]);
                            ui.label_styled(h[0], &p.locator, mono, palette::MUTED, Align::Left);
                            let tone = match p.content_review_state.as_str() {
                                "verified" => BadgeTone::Ok,
                                "reviewed" => BadgeTone::Neutral,
                                "rejected" => BadgeTone::Danger,
                                _ => BadgeTone::Warn,
                            };
                            theme::status_badge(ui, h[1], &p.content_review_state, tone);
                        }
                        ui.label(
                            prows[1],
                            &theme::truncate_chars(&p.text, 84),
                            palette::INK,
                            Align::Left,
                        );
                    },
                );
            }
        }

        if let Some(p) = clicked_passage {
            self.selected_content_id = Some(p.content_id.clone());
            self.sync_preview_for_passage(workspace, &p);
            active_passage = Some(p);
        }

        // --- Column 2: Embedded Viewer + 1-Click Contextual Action Bar ---
        let rstack = vstack(
            right_panel,
            ui.px(8),
            &[Length::FILL, Length::Px(ui.px(74))],
        );
        let (viewer_rect, action_bar_rect) = (rstack[0], rstack[1]);

        match self.current_preview.clone() {
            Some(PreviewDescriptor::Document { original_path, .. }) => {
                if self.pdf_viewer.draw(ui, viewer_rect) == PdfViewerAction::OpenExternal
                    && let Some(path) = original_path
                {
                    let _ = theme::open_external(&path);
                }
            }
            Some(PreviewDescriptor::Audio { original_path, .. }) => {
                if self.audio_player.draw(ui, viewer_rect) == AudioPlayerAction::OpenExternal
                    && let Some(path) = original_path
                {
                    let _ = theme::open_external(&path);
                }
            }
            Some(PreviewDescriptor::Video {
                original_path,
                start_ms,
                end_ms,
                frames,
                ..
            }) => {
                let vstack_area = vstack(
                    viewer_rect.inset(ui.px(8)),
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
                ui.label(vstack_area[0], name, palette::INK, Align::Left);
                ui.label_styled(
                    vstack_area[1],
                    &format!(
                        "Interval {} - {} | {} retained still(s)",
                        format_ms(start_ms),
                        format_ms(end_ms),
                        frames.len()
                    ),
                    mono,
                    palette::MUTED,
                    Align::Left,
                );
                if let Some(path) = original_path
                    && theme::btn(
                        ui,
                        Rect::new(
                            vstack_area[2].x,
                            vstack_area[2].y,
                            ui.px(190),
                            vstack_area[2].h,
                        ),
                        "Open Video",
                        body,
                        primary,
                    )
                {
                    let _ = theme::open_external(&path);
                }
                if let Some(still_path) = frames.first()
                    && vstack_area[3].w > 24
                    && vstack_area[3].h > 24
                {
                    let target_w = vstack_area[3].w as u32;
                    let target_h = vstack_area[3].h as u32;
                    let cache_hit =
                        self.still_preview_cache
                            .as_ref()
                            .is_some_and(|(p, w, h, _)| {
                                p == still_path && *w == target_w && *h == target_h
                            });
                    if !cache_hit
                        && let Some(prepared) = load_still_preview(still_path, target_w, target_h)
                    {
                        self.still_preview_cache =
                            Some((still_path.clone(), target_w, target_h, prepared));
                    }
                    if let Some((_, _, _, image)) = &self.still_preview_cache {
                        let draw_x = vstack_area[3].x
                            + ((vstack_area[3].w - image.width() as i32) / 2).max(0);
                        let draw_y = vstack_area[3].y
                            + ((vstack_area[3].h - image.height() as i32) / 2).max(0);
                        ui.painter.push_clip(vstack_area[3]);
                        ui.painter.draw_image(image, draw_x, draw_y);
                        ui.painter.pop_clip();
                    }
                }
            }
            Some(PreviewDescriptor::Unavailable { locator, reason }) => {
                let urows = vstack(
                    viewer_rect.inset(ui.px(12)),
                    ui.px(6),
                    &[Length::Px(ui.px(22)), Length::Px(ui.px(22)), Length::FILL],
                );
                ui.label_styled(
                    urows[0],
                    &format!("Locator: {locator}"),
                    mono,
                    palette::INK,
                    Align::Left,
                );
                ui.label(
                    urows[1],
                    &format!("File unavailable ({reason})"),
                    palette::WARN_TEXT,
                    Align::Left,
                );
            }
            None => {
                ui.label(
                    viewer_rect.inset(ui.px(16)),
                    "No passage selected",
                    palette::MUTED,
                    Align::Centre,
                );
            }
        }

        // Contextual Action Bar (zero JSON, zero UUIDs!)
        let abox = ui.flat_panel(action_bar_rect, 0xf7f6f2, palette::EDGE, false);
        let arows = vstack(
            abox,
            ui.px(4),
            &[Length::Px(ui.px(20)), Length::Px(ui.px(30))],
        );
        if let Some(p) = &active_passage {
            let preview_verified = self
                .current_preview
                .as_ref()
                .is_some_and(PreviewDescriptor::verified_context);
            ui.label_styled(
                arows[0],
                &format!(
                    "Selected: {} @ {}  [{}]",
                    p.source_name, p.locator, p.content_review_state
                ),
                mono,
                palette::MUTED,
                Align::Left,
            );
            let btns = hstack(
                arows[1],
                ui.px(6),
                &[
                    Length::Px(ui.px(84)),
                    Length::Px(ui.px(84)),
                    Length::Px(ui.px(68)),
                    Length::Px(ui.px(126)),
                    Length::FILL,
                ],
            );
            if theme::btn(ui, btns[0], "Reviewed", body, neutral) {
                match workspace.review_content_in_context(
                    &p.content_id,
                    ReviewState::Reviewed,
                    None,
                    preview_verified,
                ) {
                    Ok(_) => action = MatterAction::Toast("Marked reviewed.".to_owned()),
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[1], "Verify", body, primary) {
                match workspace.review_content_in_context(
                    &p.content_id,
                    ReviewState::Verified,
                    Some("Checked directly against original in embedded viewer".to_owned()),
                    preview_verified,
                ) {
                    Ok(_) => {
                        action = MatterAction::Toast("Verified.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[2], "Reject", body, theme::danger_button()) {
                match workspace.review_content_in_context(
                    &p.content_id,
                    ReviewState::Rejected,
                    Some("Rejected during defender review".to_owned()),
                    preview_verified,
                ) {
                    Ok(_) => action = MatterAction::Toast("Marked rejected.".to_owned()),
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[3], "Link to Prop.", body, neutral) {
                action = MatterAction::LinkPassage {
                    content_id: p.content_id.clone(),
                    preview: p.text.clone(),
                };
            }
            if theme::btn(ui, btns[4], "+ Priv. Note", body, neutral) {
                match workspace.annotate_typed(
                    NodeRef::new(NodeKind::Content, &p.content_id),
                    &format!("Flagged for defense follow-up ({})", p.locator),
                ) {
                    Ok(_) => {
                        action = MatterAction::Toast("Privileged note added.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
        } else {
            ui.label(
                arows[0],
                "No passage selected.",
                palette::MUTED,
                Align::Left,
            );
        }

        action
    }

    fn sync_preview_for_source(
        &mut self,
        workspace: &Workspace,
        source_id: &str,
        source_kind: &str,
    ) {
        let preview = workspace.source_preview(source_id, source_kind).ok();
        self.apply_preview(preview);
    }

    fn sync_preview_for_passage(&mut self, workspace: &Workspace, passage: &EnrichmentPassage) {
        let preview = workspace.passage_preview(passage).ok();
        self.apply_preview(preview);
    }

    fn apply_preview(&mut self, preview: Option<PreviewDescriptor>) {
        match &preview {
            Some(PreviewDescriptor::Document {
                original_path: Some(path),
                page,
                bounding_box,
                verified_context,
                ..
            }) => {
                self.audio_player.stop();
                self.pdf_viewer
                    .show(path.clone(), *page, *bounding_box, *verified_context);
            }
            Some(PreviewDescriptor::Audio {
                original_path: Some(path),
                start_ms,
                end_ms,
                ..
            }) => {
                self.pdf_viewer.clear();
                self.audio_player.select(path, *start_ms, Some(*end_ms));
            }
            _ => {
                self.pdf_viewer.clear();
                self.audio_player.stop();
            }
        }
        self.current_preview = preview;
    }

    fn draw_analysis_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(32)), Length::FILL]);
        let bar = hstack(
            rows[0],
            ui.px(6),
            &[
                Length::FILL,
                Length::Px(ui.px(110)),
                Length::Px(ui.px(124)),
                Length::Px(ui.px(140)),
            ],
        );
        let sub_labels = [
            "Standing & Gaps",
            "Timeline",
            "Charges & Packets",
            "Privileged Issues",
        ];
        if let Some(i) = ui.segmented(bar[0], &sub_labels, self.analysis_subtab, mono, neutral, 2) {
            self.analysis_subtab = i;
        }
        if theme::btn(ui, bar[1], "+ Charge", body, neutral) {
            action = MatterAction::NewCharge;
        }
        if theme::btn(ui, bar[2], "+ Priv. Issue", body, neutral) {
            action = MatterAction::NewIssue;
        }
        if theme::btn(ui, bar[3], "Find Tensions", body, primary) {
            match workspace.suggest_all() {
                Ok(_) => {
                    action = MatterAction::Toast("Tensions & gaps updated.".to_owned());
                }
                Err(err) => action = MatterAction::Toast(err.to_string()),
            }
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let mut lines: Vec<(String, BadgeTone)> = Vec::new();
        match self.analysis_subtab {
            0 => {
                if let Ok(standing) = workspace.case_standing_data() {
                    lines.push((
                        format!(
                            "{} | {} charges | {} disputes | {} gaps",
                            standing.case_name,
                            standing.charges.len(),
                            standing.live_disputes.len(),
                            standing.open_gaps.len()
                        ),
                        BadgeTone::Neutral,
                    ));
                    for ch in &standing.charges {
                        lines.push((
                            format!("CHARGE: {} ({})", ch.charge, ch.posture),
                            BadgeTone::Neutral,
                        ));
                        for el in &ch.elements {
                            let tone = if el.sole_source.is_some() || el.unchecked_support > 0 {
                                BadgeTone::Warn
                            } else {
                                BadgeTone::Ok
                            };
                            lines.push((
                                format!(
                                    "  {}. {} - {} supporting / {} opposing | {} file(s) | {} unchecked",
                                    el.ordinal,
                                    el.element,
                                    el.supporting,
                                    el.opposing,
                                    el.sources_behind_support,
                                    el.unchecked_support
                                ),
                                tone,
                            ));
                        }
                    }
                    for dispute in &standing.live_disputes {
                        lines.push((
                            format!(
                                "DISPUTE: {} ({} supporting vs {} contradicting)",
                                dispute.proposition,
                                dispute.supporting_evidence,
                                dispute.contradicting_evidence
                            ),
                            BadgeTone::Warn,
                        ));
                    }
                    for g in &standing.open_gaps {
                        lines.push((
                            format!("GAP [{}]: {} - {}", g.analyzer, g.subject, g.summary),
                            BadgeTone::Danger,
                        ));
                    }
                } else {
                    lines.push((
                        "No linked evidence case selected.".to_owned(),
                        BadgeTone::Neutral,
                    ));
                }
            }
            1 => {
                if let Ok(entries) = workspace.contested_timeline_data() {
                    lines.push((
                        format!("Timeline ({} entries)", entries.len()),
                        BadgeTone::Neutral,
                    ));
                    for e in &entries {
                        let time = e
                            .normalized_start
                            .as_deref()
                            .or(e.raw_time.as_deref())
                            .unwrap_or("time unset");
                        let basis = e.time_basis.as_deref().unwrap_or("alignment not set");
                        lines.push((
                            format!("[{}] {} - {} ({basis})", e.lane, time, e.label),
                            BadgeTone::Neutral,
                        ));
                    }
                }
            }
            2 => {
                if let Ok(packets) = workspace.proposition_packets_data() {
                    lines.push((
                        format!("Proposition Packets ({})", packets.len()),
                        BadgeTone::Neutral,
                    ));
                    for pkt in &packets {
                        lines.push((
                            format!(
                                "PROPOSITION: {} [{}] - {} original(s), {} lineage(s)",
                                pkt.proposition,
                                pkt.status,
                                pkt.count.original_files,
                                pkt.count.reporting_lineages
                            ),
                            BadgeTone::Warn,
                        ));
                        for sec in &pkt.sections {
                            for item in &sec.items {
                                lines.push((
                                    format!(
                                        "   [{}] {} @ {} - {}",
                                        sec.title,
                                        item.original,
                                        item.locator,
                                        theme::truncate_chars(&item.text, 76)
                                    ),
                                    BadgeTone::Neutral,
                                ));
                            }
                        }
                    }
                }
            }
            _ => {
                lines.push(("Privileged Work Product".to_owned(), BadgeTone::Danger));
                if let Ok(issues) = workspace.issue_workspaces_data() {
                    for iss in &issues {
                        lines.push((
                            format!(
                                "[{}] {} - {}",
                                iss.status,
                                iss.title,
                                theme::truncate_chars(&iss.body, 92)
                            ),
                            BadgeTone::Danger,
                        ));
                    }
                }
            }
        }

        let heights = vec![ui.px(26); lines.len()];
        ui.scroll_list(&mut self.analysis_scroll, panel, &heights, |ui, i, r| {
            let (text, tone) = &lines[i];
            let colour = match tone {
                BadgeTone::Danger => palette::DANGER_TEXT,
                BadgeTone::Warn => palette::WARN_TEXT,
                BadgeTone::Ok => palette::OK_TEXT,
                BadgeTone::Neutral => palette::INK,
            };
            ui.label(r.inset(ui.px(3)), text, colour, Align::Left);
        });

        action
    }

    fn draw_brief_and_export_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &Workspace,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let bar = hstack(
            rows[0],
            ui.px(8),
            &[
                Length::Px(ui.px(192)),
                Length::Px(ui.px(192)),
                Length::Px(ui.px(154)),
                Length::Px(ui.px(154)),
                Length::FILL,
            ],
        );
        if theme::btn(ui, bar[0], "Print Disclosable (HTML)", body, primary) {
            action = MatterAction::PrintHtml(ExportAudience::Disclosable);
        }
        if theme::btn(
            ui,
            bar[1],
            "Print Work File (Priv.)",
            body,
            theme::danger_button(),
        ) {
            action = MatterAction::PrintHtml(ExportAudience::WorkFile);
        }
        if theme::btn(ui, bar[2], "Save Disclosable JSON", body, neutral) {
            action = MatterAction::SaveJson(ExportAudience::Disclosable);
        }
        if theme::btn(ui, bar[3], "Save Work File JSON", body, neutral) {
            action = MatterAction::SaveJson(ExportAudience::WorkFile);
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let mut lines = Vec::new();
        match workspace.case_digest_data(ExportAudience::WorkFile) {
            Ok(digest) => {
                lines.push(format!("Digest - {}", digest.case_name));
                for sec in &digest.sections {
                    lines.push(format!("=== {} ===", sec.title));
                    for s in &sec.sentences {
                        let locs = s
                            .locators
                            .iter()
                            .map(|l| format!("{} [{}]", l.original, l.locator))
                            .collect::<Vec<_>>()
                            .join("; ");
                        lines.push(format!("  - {} ({locs})", s.text));
                    }
                }
            }
            Err(err) => lines.push(err.to_string()),
        }
        let heights = vec![ui.px(24); lines.len()];
        ui.scroll_list(&mut self.brief_scroll, panel, &heights, |ui, i, r| {
            ui.label(r.inset(ui.px(3)), &lines[i], palette::INK, Align::Left);
        });
        action
    }
}

impl Default for MatterScreen {
    fn default() -> Self {
        Self::new()
    }
}

enum LeftFileItem {
    Header(String),
    Text(String),
    Copyable {
        text: String,
        value: String,
    },
    AddContactBtn,
    StatusCycle(String),
    CreateLinkedCaseBtn,
    Deadline {
        id: String,
        text: String,
        satisfied: bool,
    },
    AddDeadlineBtn,
}

/// Writes an HTML export to a temporary file and opens it in the system browser
/// for immediate printing or Save-as-PDF.
pub fn open_printable_html(
    workspace: &Workspace,
    audience: ExportAudience,
) -> Result<PathBuf, String> {
    let html = workspace
        .export_html(audience)
        .map_err(|err| err.to_string())?;
    let suffix = match audience {
        ExportAudience::Disclosable => "disclosable",
        ExportAudience::WorkFile => "privileged-work-file",
    };
    let case_slug = workspace
        .active_case()
        .map_or_else(|| "case".to_owned(), |(id, _)| id.0.clone());
    let path = std::env::temp_dir().join(format!("evidence-{case_slug}-{suffix}.html"));
    std::fs::write(&path, html).map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Decodes a retained keyframe JPEG/PNG into a `PreparedImage` scaled to fit
/// within `max_w x max_h` for inline rendering inside the video preview panel.
fn load_still_preview(path: &std::path::Path, max_w: u32, max_h: u32) -> Option<PreparedImage> {
    let decoded = image::open(path).ok()?.to_rgb8();
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 {
        return None;
    }
    let raw = decoded.as_raw();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for chunk in raw.as_chunks::<3>().0 {
        let pixel = 0xff00_0000
            | (u32::from(chunk[0]) << 16)
            | (u32::from(chunk[1]) << 8)
            | u32::from(chunk[2]);
        pixels.push(pixel);
    }
    let bitmap = Bitmap {
        width,
        height,
        pixels,
    };
    Some(PreparedImage::from_bitmap(
        &bitmap,
        max_w.max(1),
        max_h.max(1),
        Fit::Contain,
        0.0,
    ))
}
