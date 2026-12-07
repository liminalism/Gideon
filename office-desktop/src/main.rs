//! Standalone zero-ML public defender case management desktop (`gideon-office`).
//!
//! Deliberately compiles with zero dependency on the evidence kernel, audio/video
//! runtimes, OCR adapters, or TensorRT, and performs zero interop with
//! `gideon-intake` when built and run standalone.
//!
//! Capabilities:
//! - Today operational hub (summary counts + daily docket + attention list)
//! - Clients & Cases with dedicated Client Overview and 2-tab Matter workspace
//!   (`CASE FILE` | `DOCUMENTS`)
//! - Explicit Custody / Plea Offer / Case Status picker modal (never single-click cycling)
//! - Privileged ordinary case document vault (SHA-256 copy/link, FTS5 search,
//!   embedded pure-CPU `exprim` PDF viewer with `Ctrl+F`, text preview, external-open notice)
//! - Ad-hoc raw PDF folder text search with image-only page flagging
//! - Automatic inactivity workspace lock screen

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![allow(clippy::unreadable_literal)]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use desktop_common::lock::InactivityLock;
use desktop_common::pdf_folder_search::{PdfFolderSearchAction, PdfFolderSearchPane};
use desktop_common::pdf_search::{extract_document_text, extract_plain_text};
use desktop_common::pdf_viewer::{EmbeddedPdfViewer, PdfViewerAction};
use desktop_common::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};
use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::windowing::{Waker, WindowConfig};
use office_core::{
    CaseDocumentCategory, CaseDocumentView, CustodyState, DocumentStorageMode, MatterStatus,
    NoteKind, NoteScope, OfferState, OfficeFixture, OfficeStore, ProposedCaseDocument,
    ProposedClient, ProposedMatter, ProposedNote, office_vault_root_beside,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopTab {
    Today,
    Cases,
    Deadlines,
    PdfSearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerKind {
    Custody,
    Offer,
    MatterStatus,
}

enum PickerRequest {
    AttachDocument { matter_id: String },
    PdfSearchFolder,
}

enum PickerReply {
    AttachDocument { matter_id: String, path: PathBuf },
    PdfSearchFolder(PathBuf),
}

struct StatePicker {
    matter_id: String,
    matter_label: String,
    kind: PickerKind,
    selected_idx: usize,
    summary: TextFieldState,
}

struct OfficeApp {
    store: OfficeStore,
    db_path: PathBuf,
    vault_root: PathBuf,
    acting_user_id: String,
    acting_user_name: String,
    active_tab: TopTab,
    lock: InactivityLock,
    // Today state
    docket_date: String,
    docket_scroll: ScrollState,
    // Clients / Overview / Matter state
    selected_client_id: Option<String>,
    selected_matter_id: Option<String>,
    matter_tab: usize, // 0 = CASE FILE, 1 = DOCUMENTS
    list_scroll: ScrollState,
    detail_scroll: ScrollState,
    log_input: TextFieldState,
    // Documents tab state
    doc_search_field: TextFieldState,
    doc_category_idx: usize,
    selected_doc_id: Option<String>,
    doc_list_scroll: ScrollState,
    doc_text_preview: Option<String>,
    pdf_viewer: EmbeddedPdfViewer,
    // Deadlines state
    deadlines_scroll: ScrollState,
    // Ad-hoc raw PDF folder search
    pdf_folder_search: PdfFolderSearchPane,
    // Explicit legal-state picker overlay
    state_picker: Option<StatePicker>,
    picker_overlay: Overlay,
    // Quick create client/matter fields
    new_client_name: TextFieldState,
    new_matter_caption: TextFieldState,
    // Background native file dialog thread
    picker_tx: Sender<PickerRequest>,
    picker_rx: Receiver<PickerReply>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    toast: String,
}

impl OfficeApp {
    fn open(db_path: PathBuf) -> Self {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let vault_root = office_vault_root_beside(&db_path);
        let store = OfficeStore::open(&db_path).expect("open office.sqlite");
        let acting_user_id = store
            .users()
            .ok()
            .and_then(|u| u.into_iter().next().map(|(id, _, _)| id))
            .unwrap_or_else(|| {
                store
                    .user_named("Public Defender", "attorney")
                    .expect("default user")
            });
        let acting_user_name = store
            .users()
            .ok()
            .and_then(|u| {
                u.into_iter()
                    .find(|(id, _, _)| id == &acting_user_id)
                    .map(|(_, name, _)| name)
            })
            .unwrap_or_else(|| "Public Defender".to_owned());
        let docket_date = store.today().unwrap_or_else(|_| theme::today_date());

        let (picker_tx, worker_rx) = mpsc::channel::<PickerRequest>();
        let (worker_tx, picker_rx) = mpsc::channel::<PickerReply>();
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let worker_waker = Arc::clone(&waker_slot);
        let _ = std::thread::Builder::new()
            .name("office-file-dialog".to_owned())
            .spawn(move || {
                while let Ok(req) = worker_rx.recv() {
                    let reply = match req {
                        PickerRequest::AttachDocument { matter_id } => rfd::FileDialog::new()
                            .set_title("Attach Case Document (Privileged by default)")
                            .pick_file()
                            .map(|path| PickerReply::AttachDocument { matter_id, path }),
                        PickerRequest::PdfSearchFolder => rfd::FileDialog::new()
                            .set_title("Choose PDF Folder to Search")
                            .pick_folder()
                            .map(PickerReply::PdfSearchFolder),
                    };
                    if let Some(reply) = reply {
                        let _ = worker_tx.send(reply);
                        if let Ok(slot) = worker_waker.lock()
                            && let Some(waker) = slot.as_ref()
                        {
                            waker.wake();
                        }
                    }
                }
            });

        Self {
            store,
            db_path,
            vault_root,
            acting_user_id,
            acting_user_name,
            active_tab: TopTab::Today,
            lock: InactivityLock::new(),
            docket_date,
            docket_scroll: ScrollState::default(),
            selected_client_id: None,
            selected_matter_id: None,
            matter_tab: 0,
            list_scroll: ScrollState::default(),
            detail_scroll: ScrollState::default(),
            log_input: TextFieldState::new(),
            doc_search_field: TextFieldState::new(),
            doc_category_idx: 5, // AttorneyWorkProduct default
            selected_doc_id: None,
            doc_list_scroll: ScrollState::default(),
            doc_text_preview: None,
            pdf_viewer: EmbeddedPdfViewer::new(),
            deadlines_scroll: ScrollState::default(),
            pdf_folder_search: PdfFolderSearchPane::new(),
            state_picker: None,
            picker_overlay: Overlay::new(),
            new_client_name: TextFieldState::new(),
            new_matter_caption: TextFieldState::new(),
            picker_tx,
            picker_rx,
            waker_slot,
            toast: "Standalone Case Management (zero ML/evidence dependencies).".to_owned(),
        }
    }

    fn poll_pickers(&mut self) {
        while let Ok(reply) = self.picker_rx.try_recv() {
            match reply {
                PickerReply::AttachDocument { matter_id, path } => {
                    let category = CaseDocumentCategory::ALL
                        [self.doc_category_idx % CaseDocumentCategory::ALL.len()];
                    let extracted = extract_document_text(&path);
                    let mut prop = ProposedCaseDocument::new_privileged(
                        &matter_id,
                        path.clone(),
                        category,
                        &self.acting_user_id,
                    );
                    prop.storage_mode = DocumentStorageMode::Copy;
                    if extracted.has_text {
                        prop.extracted_text = Some(extracted.text);
                    }
                    prop.page_count = extracted.page_count;
                    prop.image_only_pages = extracted.image_only_pages;
                    match self
                        .store
                        .attach_case_document(&prop, Some(&self.vault_root))
                    {
                        Ok(doc) => {
                            self.select_document(&doc);
                            self.toast = format!(
                                "Attached `{}` (privileged, SHA-256 verified).",
                                doc.title
                            );
                        }
                        Err(err) => self.toast = err.to_string(),
                    }
                }
                PickerReply::PdfSearchFolder(folder) => {
                    self.pdf_folder_search.set_folder(folder);
                }
            }
        }
    }

    fn select_document(&mut self, doc: &CaseDocumentView) {
        self.selected_doc_id = Some(doc.id.clone());
        let path = PathBuf::from(&doc.stored_path);
        if doc.mime_type == "application/pdf" {
            self.doc_text_preview = None;
            let verified = self
                .store
                .verify_case_document_hash(&doc.latest_revision_id)
                .unwrap_or(false);
            self.pdf_viewer
                .show_identified(&doc.id, &doc.sha256, path, 1, None, verified);
        } else {
            self.pdf_viewer.clear();
            let preview = extract_plain_text(&path).ok().map(|s| {
                if s.chars().count() > 6000 {
                    format!("{}...", s.chars().take(6000).collect::<String>())
                } else {
                    s
                }
            });
            self.doc_text_preview = preview;
        }
    }

    fn open_state_picker(
        &mut self,
        matter_id: String,
        matter_label: String,
        kind: PickerKind,
        current: &str,
        summary: Option<&str>,
    ) {
        let selected_idx = match kind {
            PickerKind::Custody => CustodyState::ALL
                .iter()
                .position(|c| c.as_str() == current)
                .unwrap_or(0),
            PickerKind::Offer => OfferState::ALL
                .iter()
                .position(|o| o.as_str() == current)
                .unwrap_or(0),
            PickerKind::MatterStatus => MatterStatus::ALL
                .iter()
                .position(|s| s.as_str() == current)
                .unwrap_or(0),
        };
        self.state_picker = Some(StatePicker {
            matter_id,
            matter_label,
            kind,
            selected_idx,
            summary: TextFieldState::with_text(summary.unwrap_or_default()),
        });
        self.picker_overlay.open_dialog((420, 360));
    }

    fn draw_today(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let docket = self.store.docket_day(&self.docket_date).ok();
        let deadlines = self
            .store
            .upcoming_deadlines(&self.docket_date, 14)
            .ok();
        let clients = self.store.clients().unwrap_or_default();

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(66)), Length::Px(ui.px(32)), Length::FILL],
        );

        // Operational summary cards
        let cards = hstack(
            rows[0],
            gap,
            &[
                Length::Flex(1.0),
                Length::Flex(1.0),
                Length::Flex(1.0),
                Length::Flex(1.0),
            ],
        );
        let appearance_count = docket.as_ref().map_or(0, |d| d.settings.len());
        let overdue_count = deadlines.as_ref().map_or(0, |d| d.overdue.len());
        let due_soon_count = deadlines.as_ref().map_or(0, |d| d.upcoming.len());
        draw_metric_card(ui, cards[0], "Court Appearances", &appearance_count.to_string(), palette::ACCENT);
        draw_metric_card(
            ui,
            cards[1],
            "Overdue Deadlines",
            &overdue_count.to_string(),
            if overdue_count > 0 { palette::DANGER_TEXT } else { palette::OK_TEXT },
        );
        draw_metric_card(ui, cards[2], "Upcoming (14d)", &due_soon_count.to_string(), palette::WARN_TEXT);
        draw_metric_card(ui, cards[3], "Clients in Office", &clients.len().to_string(), palette::INK);

        // Quick action bar
        let bar = hstack(
            rows[1],
            gap,
            &[Length::FILL, Length::Px(ui.px(180))],
        );
        ui.desktop_label(
            bar[0],
            &format!("Today's Docket — {}", self.docket_date),
            palette::INK,
            Align::Left,
        );
        if clients.is_empty() && theme::btn(ui, bar[1], "Load Sample Caseload", body, primary) {
            let today = self.docket_date.clone();
            match OfficeFixture::MisdemeanorDocket.seed_from(&mut self.store, &today) {
                Ok(_) => self.toast = "Sample caseload loaded.".to_owned(),
                Err(err) => self.toast = err.to_string(),
            }
        }

        let panel = ui.flat_panel(rows[2], palette::PANEL, palette::EDGE, false);
        let Some(day) = docket else {
            return;
        };
        if day.settings.is_empty() {
            ui.desktop_label(
                panel.inset(ui.px(16)),
                "No court appearances scheduled for today. Open Clients & Cases to browse matters.",
                palette::MUTED,
                Align::Left,
            );
            return;
        }
        let heights = vec![ui.px(54); day.settings.len()];
        let mut jump_matter: Option<(String, String)> = None;
        ui.scroll_list(&mut self.docket_scroll, panel.inset(ui.px(6)), &heights, |ui, i, r| {
            let entry = &day.settings[i];
            let card = ui.flat_panel(r.inset(ui.px(2)), 0xf8f7f3, palette::EDGE, false);
            let cols = hstack(
                card.inset(ui.px(6)),
                gap,
                &[
                    Length::Px(ui.px(64)),
                    Length::FILL,
                    Length::Px(ui.px(96)),
                ],
            );
            ui.label_styled(
                cols[0],
                entry.time.as_deref().unwrap_or("--:--"),
                mono,
                palette::ACCENT,
                Align::Left,
            );
            let mid = vstack(cols[1], ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
            ui.desktop_label(mid[0], &entry.client, palette::INK, Align::Left);
            let sub = format!(
                "{} | {} matter(s)",
                theme::pretty_enum(&entry.appearance_type),
                entry.matters.len()
            );
            ui.label_styled(mid[1], &sub, mono, palette::MUTED, Align::Left);
            if let Some(first_matter) = entry.matters.first()
                && theme::btn(ui, cols[2], "Open Case", body, neutral)
            {
                jump_matter = Some((entry.client_id.clone(), first_matter.id.clone()));
            }
        });
        if let Some((cid, mid)) = jump_matter {
            self.selected_client_id = Some(cid);
            self.selected_matter_id = Some(mid);
            self.matter_tab = 0;
            self.active_tab = TopTab::Cases;
        }
    }

    fn draw_cases(&mut self, ui: &mut Ui<'_>, area: Rect) {
        if let Some(mid) = self.selected_matter_id.clone() {
            self.draw_matter_workspace(ui, area, &mid);
        } else if let Some(cid) = self.selected_client_id.clone() {
            self.draw_client_overview(ui, area, &cid);
        } else {
            self.draw_client_browser(ui, area);
        }
    }

    fn draw_client_browser(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let add_bar = hstack(rows[0], gap, &[Length::FILL, Length::Px(ui.px(130))]);
        ui.text_field(
            &mut self.new_client_name,
            add_bar[0],
            "New client name (e.g. Rivera, Elena)...",
            false,
            false,
        );
        if theme::btn(ui, add_bar[1], "+ Add Client", body, primary) {
            let name = self.new_client_name.text().trim().to_owned();
            if !name.is_empty() {
                match self.store.create_client(&ProposedClient {
                    id: None,
                    display_name: name,
                    date_of_birth: None,
                    sex: None,
                    preferred_language: None,
                    notes: None,
                    aliases: Vec::new(),
                    contacts: Vec::new(),
                    author_user_id: self.acting_user_id.clone(),
                }) {
                    Ok(c) => {
                        self.new_client_name.set_text("");
                        self.selected_client_id = Some(c.id);
                        self.toast = "Client created.".to_owned();
                    }
                    Err(err) => self.toast = err.to_string(),
                }
            }
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let clients = self.store.clients().unwrap_or_default();
        if clients.is_empty() {
            ui.desktop_label(
                panel.inset(ui.px(16)),
                "No clients yet. Add a client above or load the sample caseload from Today.",
                palette::MUTED,
                Align::Left,
            );
            return;
        }
        let heights = vec![ui.px(36); clients.len()];
        let mut clicked = None;
        ui.scroll_list(&mut self.list_scroll, panel.inset(ui.px(6)), &heights, |ui, i, r| {
            let (id, name) = &clients[i];
            if ui.input.hovering(r) {
                ui.painter.fill_rect(r, palette::HOVER);
            }
            if ui.input.take_click(r) {
                clicked = Some(id.clone());
            }
            ui.desktop_label(r.inset(ui.px(6)), name, palette::INK, Align::Left);
        });
        if let Some(cid) = clicked {
            self.selected_client_id = Some(cid);
        }
    }

    /// Dedicated Client Overview: shows client metadata, contacts, alerts, and
    /// every matter for the client so choosing a client never jumps blindly into
    /// an arbitrary first matter.
    fn draw_client_overview(&mut self, ui: &mut Ui<'_>, area: Rect, client_id: &str) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let Ok(profile) = self.store.client_profile(client_id) else {
            self.selected_client_id = None;
            return;
        };

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(38)), Length::Px(ui.px(34)), Length::FILL],
        );
        let header = ui.flat_panel(rows[0], palette::PANEL, palette::EDGE, false);
        let hcols = hstack(header, gap, &[Length::Px(ui.px(96)), Length::FILL]);
        if theme::btn(ui, hcols[0], "< Clients", body, neutral) {
            self.selected_client_id = None;
            return;
        }
        ui.desktop_label(
            hcols[1],
            &format!("Client Overview — {}", profile.display_name),
            palette::INK,
            Align::Left,
        );

        let add_m = hstack(rows[1], gap, &[Length::FILL, Length::Px(ui.px(140))]);
        ui.text_field(
            &mut self.new_matter_caption,
            add_m[0],
            "New matter caption (e.g. State v. Rivera — 26-CR-01482)...",
            false,
            false,
        );
        if theme::btn(ui, add_m[1], "+ Open Matter", body, primary) {
            let caption = self.new_matter_caption.text().trim().to_owned();
            if !caption.is_empty() {
                let today = self.docket_date.clone();
                match self.store.open_matter(&ProposedMatter {
                    id: None,
                    client_id: client_id.to_owned(),
                    caption,
                    court_number: None,
                    court_id: None,
                    status: Some(MatterStatus::Open),
                    custody_state: Some(CustodyState::Unknown),
                    offer_state: Some(OfferState::None),
                    offer_summary: None,
                    charge_summary: None,
                    opened_on: Some(today),
                    last_contact_on: None,
                    evidence_case_id: None,
                    author_user_id: self.acting_user_id.clone(),
                }) {
                    Ok(mid) => {
                        self.new_matter_caption.set_text("");
                        self.selected_matter_id = Some(mid);
                        self.toast = "Matter opened.".to_owned();
                    }
                    Err(err) => self.toast = err.to_string(),
                }
            }
        }

        let cols = hstack(rows[2], gap, &[Length::Flex(1.0), Length::Flex(2.0)]);
        let left = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let lrows = vstack(
            left.inset(ui.px(10)),
            ui.px(6),
            &[
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::FILL,
            ],
        );
        ui.desktop_label(lrows[0], "CLIENT DETAILS", palette::ACCENT, Align::Left);
        ui.label_styled(
            lrows[1],
            &format!("DOB: {}", profile.date_of_birth.as_deref().unwrap_or("Not recorded")),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            lrows[2],
            &format!(
                "Language: {}",
                profile.preferred_language.as_deref().unwrap_or("Not recorded")
            ),
            mono,
            palette::INK,
            Align::Left,
        );
        let contact_lines = profile
            .contacts
            .iter()
            .map(|c| format!("{}: {}", theme::pretty_enum(&c.kind), c.value))
            .collect::<Vec<_>>()
            .join("  |  ");
        ui.desktop_label(
            lrows[3],
            if contact_lines.is_empty() {
                "No contacts recorded."
            } else {
                &contact_lines
            },
            palette::MUTED,
            Align::Left,
        );

        let right = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);
        let rrows = vstack(right.inset(ui.px(8)), ui.px(6), &[Length::Px(ui.px(22)), Length::FILL]);
        ui.desktop_label(
            rrows[0],
            &format!("MATTERS ({})", profile.matters.len()),
            palette::ACCENT,
            Align::Left,
        );
        if profile.matters.is_empty() {
            ui.desktop_label(
                rrows[1].inset(ui.px(8)),
                "No matters open for this client yet.",
                palette::MUTED,
                Align::Left,
            );
        } else {
            let heights = vec![ui.px(48); profile.matters.len()];
            let mut open_mid = None;
            ui.scroll_list(&mut self.detail_scroll, rrows[1], &heights, |ui, i, r| {
                let m = &profile.matters[i];
                let card = ui.flat_panel(r.inset(ui.px(2)), 0xf8f7f3, palette::EDGE, false);
                let mc = hstack(card.inset(ui.px(6)), gap, &[Length::FILL, Length::Px(ui.px(88))]);
                let ml = vstack(mc[0], ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                ui.desktop_label(ml[0], &m.caption, palette::INK, Align::Left);
                let meta = format!(
                    "{} | {} | {}",
                    m.court_number.as_deref().unwrap_or("No docket #"),
                    theme::pretty_enum(&m.status),
                    theme::pretty_enum(&m.custody_state)
                );
                ui.label_styled(ml[1], &meta, mono, palette::MUTED, Align::Left);
                if theme::btn(ui, mc[1], "Open", body, primary) {
                    open_mid = Some(m.id.clone());
                }
            });
            if let Some(mid) = open_mid {
                self.selected_matter_id = Some(mid);
                self.matter_tab = 0;
            }
        }
    }

    fn draw_matter_workspace(&mut self, ui: &mut Ui<'_>, area: Rect, matter_id: &str) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();

        let Ok(matter) = self.store.matter_profile(matter_id) else {
            self.selected_matter_id = None;
            return;
        };

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(40)), Length::Px(ui.px(32)), Length::FILL],
        );
        let header = ui.flat_panel(rows[0], palette::PANEL, palette::EDGE, false);
        let hcols = hstack(
            header,
            ui.px(6),
            &[
                Length::Px(ui.px(88)),
                Length::FILL,
                Length::Px(ui.px(124)),
                Length::Px(ui.px(124)),
                Length::Px(ui.px(124)),
            ],
        );
        if theme::btn(ui, hcols[0], "< Client", body, neutral) {
            self.selected_matter_id = None;
            self.selected_doc_id = None;
            self.pdf_viewer.clear();
            return;
        }
        let title = format!(
            "{} — {}",
            matter.client,
            matter.caption
        );
        ui.desktop_label(
            hcols[1],
            &theme::truncate_chars(&title, 54),
            palette::INK,
            Align::Left,
        );
        if ui.button(
            hcols[2],
            &format!("{} v", theme::pretty_enum(&matter.custody_state)),
        ) {
            self.open_state_picker(
                matter.id.clone(),
                title.clone(),
                PickerKind::Custody,
                &matter.custody_state,
                None,
            );
        }
        if ui.button(
            hcols[3],
            &format!("{} v", theme::pretty_enum(&matter.offer_state)),
        ) {
            self.open_state_picker(
                matter.id.clone(),
                title.clone(),
                PickerKind::Offer,
                &matter.offer_state,
                matter.offer_summary.as_deref(),
            );
        }
        if ui.button(
            hcols[4],
            &format!("{} v", theme::pretty_enum(&matter.status)),
        ) {
            self.open_state_picker(
                matter.id.clone(),
                title,
                PickerKind::MatterStatus,
                &matter.status,
                None,
            );
        }

        let tabs = ["CASE FILE", "DOCUMENTS"];
        ui.underline_tabs(
            &mut self.matter_tab,
            rows[1],
            &tabs,
            mono,
            palette::INK,
            palette::MUTED,
            palette::ACCENT,
            3,
        );

        if self.matter_tab == 0 {
            self.draw_case_file_tab(ui, rows[2], &matter);
        } else {
            self.draw_documents_tab(ui, rows[2], matter_id);
        }
    }

    fn draw_case_file_tab(&mut self, ui: &mut Ui<'_>, area: Rect, matter: &office_core::MatterProfile) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let primary = theme::primary_button();

        let cols = hstack(area, gap, &[Length::Flex(2.0), Length::Flex(3.0)]);
        let left = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let lrows = vstack(
            left.inset(ui.px(10)),
            ui.px(6),
            &[
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::FILL,
            ],
        );
        ui.desktop_label(lrows[0], "CASE SUMMARY", palette::ACCENT, Align::Left);
        ui.label_styled(
            lrows[1],
            &format!("Docket #: {}", matter.court_number.as_deref().unwrap_or("Not recorded")),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            lrows[2],
            &format!("Charges: {}", matter.charge_summary.as_deref().unwrap_or("Not recorded")),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            lrows[3],
            &format!("Bond: {}", matter.bond.as_deref().unwrap_or("Not recorded")),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            lrows[4],
            &format!(
                "Credit: {}",
                matter.credit_line().as_deref().unwrap_or("Not recorded")
            ),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.desktop_label(
            lrows[5],
            &format!(
                "Open deadlines: {} | Scheduled settings: {}",
                matter.deadlines.len(),
                matter.settings.len()
            ),
            palette::MUTED,
            Align::Left,
        );

        let right = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);
        let rrows = vstack(
            right.inset(ui.px(8)),
            gap,
            &[Length::Px(ui.px(30)), Length::FILL],
        );
        let entry = hstack(rrows[0], ui.px(6), &[Length::FILL, Length::Px(ui.px(84))]);
        let enter = ui.input.keys().contains(&KeyInput::Enter);
        let (_, focused) = ui.text_field_input(&mut self.log_input, entry[0], false, false);
        ui.paint_text_field(
            &mut self.log_input,
            entry[0],
            "Add case note to log...",
            focused,
            false,
        );
        if (theme::btn(ui, entry[1], "Log Note", body, primary) || (focused && enter))
            && !self.log_input.text().trim().is_empty()
        {
            let text = self.log_input.text().trim().to_owned();
            match self.store.write_note(&ProposedNote {
                id: None,
                client_id: None,
                matter_id: Some(matter.id.clone()),
                appearance_id: None,
                body: text,
                kind: Some(NoteKind::Memo),
                occurred_on: Some(self.docket_date.clone()),
                author_user_id: self.acting_user_id.clone(),
            }) {
                Ok(_) => {
                    self.log_input.set_text("");
                    self.toast = "Case note recorded.".to_owned();
                }
                Err(err) => self.toast = err.to_string(),
            }
        }
        let notes = self
            .store
            .notes_for(NoteScope::Matter, &matter.id)
            .unwrap_or_default();
        if notes.is_empty() {
            ui.desktop_label(
                rrows[1].inset(ui.px(10)),
                "No notes recorded on this matter yet.",
                palette::MUTED,
                Align::Left,
            );
        } else {
            let heights = vec![ui.px(52); notes.len()];
            ui.scroll_list(&mut self.detail_scroll, rrows[1], &heights, |ui, i, r| {
                let n = &notes[i];
                let card = ui.flat_panel(r.inset(ui.px(2)), 0xf8f7f3, palette::EDGE, false);
                let nl = vstack(card.inset(ui.px(4)), ui.px(2), &[Length::Px(ui.px(16)), Length::FILL]);
                ui.label_styled(
                    nl[0],
                    &format!("{} — {}", n.occurred_on.as_deref().unwrap_or(&n.created_at), n.author),
                    mono,
                    palette::MUTED,
                    Align::Left,
                );
                ui.desktop_label(nl[1], &theme::truncate_chars(&n.body, 96), palette::INK, Align::Left);
            });
        }
    }

    fn draw_documents_tab(&mut self, ui: &mut Ui<'_>, area: Rect, matter_id: &str) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let toolbar = hstack(
            rows[0],
            ui.px(6),
            &[
                Length::FILL,
                Length::Px(ui.px(176)),
                Length::Px(ui.px(146)),
            ],
        );
        ui.text_field(
            &mut self.doc_search_field,
            toolbar[0],
            "Search case documents (FTS5)...",
            false,
            false,
        );
        let cat = CaseDocumentCategory::ALL[self.doc_category_idx % CaseDocumentCategory::ALL.len()];
        if theme::btn(ui, toolbar[1], &format!("Type: {}", cat.label()), body, neutral) {
            self.doc_category_idx = (self.doc_category_idx + 1) % CaseDocumentCategory::ALL.len();
        }
        if theme::btn(ui, toolbar[2], "+ Attach Document", body, primary) {
            let _ = self.picker_tx.send(PickerRequest::AttachDocument {
                matter_id: matter_id.to_owned(),
            });
        }

        let docs = self.store.matter_documents(matter_id).unwrap_or_default();
        let query = self.doc_search_field.text().trim().to_owned();
        let matched_ids: Option<Vec<String>> = if query.is_empty() {
            None
        } else {
            self.store
                .search_case_documents(Some(matter_id), &query, 100)
                .ok()
                .map(|hits| hits.into_iter().map(|h| h.document_id).collect())
        };
        let filtered: Vec<CaseDocumentView> = docs
            .into_iter()
            .filter(|d| {
                matched_ids
                    .as_ref()
                    .is_none_or(|ids| ids.iter().any(|id| id == &d.id))
            })
            .collect();

        let panes = if self.pdf_viewer.is_maximized() {
            vec![Rect::new(0, 0, 0, 0), rows[1]]
        } else {
            hstack(rows[1], gap, &[Length::Flex(2.0), Length::Flex(3.0)])
        };

        if panes[0].w > 0 {
            let left = ui.flat_panel(panes[0], palette::PANEL, palette::EDGE, false);
            if filtered.is_empty() {
                ui.desktop_label(
                    left.inset(ui.px(14)),
                    "No case documents attached yet. Motions, orders, correspondence, and memos default to Privileged.",
                    palette::MUTED,
                    Align::Left,
                );
            } else {
                let heights = vec![ui.px(58); filtered.len()];
                let selected_id = self.selected_doc_id.clone();
                let mut picked_idx = None;
                let mut toggle_priv: Option<(String, bool)> = None;
                ui.scroll_list(&mut self.doc_list_scroll, left.inset(ui.px(6)), &heights, |ui, i, r| {
                    let doc = &filtered[i];
                    let card = r.inset(ui.px(2));
                    if selected_id.as_deref() == Some(doc.id.as_str()) {
                        ui.painter.fill_rect(card, palette::SELECTION);
                    } else if ui.input.hovering(card) {
                        ui.painter.fill_rect(card, palette::HOVER);
                    }
                    let dlines = vstack(card.inset(ui.px(4)), ui.px(2), &[Length::Px(ui.px(20)), Length::FILL]);
                    let dhead = hstack(
                        dlines[0],
                        ui.px(4),
                        &[Length::FILL, Length::Px(ui.px(88)), Length::Px(ui.px(74))],
                    );
                    if ui.input.take_click(dhead[0]) || ui.input.take_click(dlines[1]) {
                        picked_idx = Some(i);
                    }
                    ui.desktop_label(
                        dhead[0],
                        &theme::truncate_chars(&doc.title, 34),
                        palette::INK,
                        Align::Left,
                    );
                    theme::status_badge(
                        ui,
                        dhead[1],
                        if doc.is_privileged { "Privileged" } else { "Non-priv." },
                        if doc.is_privileged { BadgeTone::Danger } else { BadgeTone::Ok },
                    );
                    if ui.button(dhead[2], if doc.is_privileged { "Mark File" } else { "Restrict" }) {
                        toggle_priv = Some((doc.id.clone(), !doc.is_privileged));
                    }
                    let scan_note = if doc.image_only_pages > 0 {
                        format!(" | {} scan pg", doc.image_only_pages)
                    } else if doc.has_searchable_text {
                        " | searchable".to_owned()
                    } else {
                        String::new()
                    };
                    let meta = format!(
                        "{} | rev {}{scan_note}",
                        CaseDocumentCategory::parse(&doc.category).label(),
                        doc.revision_number
                    );
                    ui.label_styled(dlines[1], &meta, mono, palette::MUTED, Align::Left);
                });
                if let Some((doc_id, next_priv)) = toggle_priv {
                    if let Err(err) = self.store.update_case_document_privilege(&doc_id, next_priv) {
                        self.toast = err.to_string();
                    } else {
                        self.toast = if next_priv {
                            "Marked privileged (excluded from disclosable exports).".to_owned()
                        } else {
                            "Marked non-privileged.".to_owned()
                        };
                    }
                } else if let Some(idx) = picked_idx {
                    self.select_document(&filtered[idx]);
                }
            }
        }

        let right = ui.flat_panel(panes[1], palette::PANEL, palette::EDGE, false);
        let active_doc = self
            .selected_doc_id
            .as_deref()
            .and_then(|id| filtered.iter().find(|d| d.id == id));
        if let Some(doc) = active_doc {
            if doc.mime_type == "application/pdf" {
                match self.pdf_viewer.draw(ui, right) {
                    PdfViewerAction::OpenExternal | PdfViewerAction::OpenExternalAtPage(_) => {
                        let _ = theme::open_external(Path::new(&doc.stored_path));
                        self.toast = format!(
                            "Opened `{}` in an external OS application (outside Gideon).",
                            doc.original_filename
                        );
                    }
                    PdfViewerAction::CopyPageText => {
                        theme::copy_text(&doc.stored_path);
                        self.toast = "Copied document path.".to_owned();
                    }
                    PdfViewerAction::None | PdfViewerAction::ToggleMaximize => {}
                }
            } else {
                let vrows = vstack(
                    right.inset(ui.px(10)),
                    gap,
                    &[Length::Px(ui.px(30)), Length::FILL],
                );
                let top = hstack(vrows[0], gap, &[Length::FILL, Length::Px(ui.px(196))]);
                ui.desktop_label(top[0], &doc.original_filename, palette::INK, Align::Left);
                if theme::btn(ui, top[1], "Open in External App", body, neutral) {
                    let _ = theme::open_external(Path::new(&doc.stored_path));
                    self.toast = format!(
                        "Opened `{}` in an external OS application (outside Gideon).",
                        doc.original_filename
                    );
                }
                let text = self
                    .doc_text_preview
                    .as_deref()
                    .unwrap_or("Binary document — click 'Open in External App' to view in your default application.");
                ui.desktop_label(vrows[1], text, palette::MUTED, Align::Left);
            }
        } else {
            ui.desktop_label(
                right.inset(ui.px(16)),
                "Select a case document to preview (PDFs support Ctrl+F search).",
                palette::MUTED,
                Align::Centre,
            );
        }
    }

    fn draw_deadlines(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let primary = theme::primary_button();

        let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
        let Ok(upcoming) = self.store.upcoming_deadlines(&self.docket_date, 30) else {
            return;
        };
        let mut all = upcoming.overdue;
        all.extend(upcoming.upcoming);
        if all.is_empty() {
            ui.desktop_label(
                panel.inset(ui.px(16)),
                "No open deadlines in the next 30 days.",
                palette::MUTED,
                Align::Left,
            );
            return;
        }
        let heights = vec![ui.px(44); all.len()];
        let mut satisfy_id = None;
        ui.scroll_list(&mut self.deadlines_scroll, panel.inset(ui.px(6)), &heights, |ui, i, r| {
            let dl = &all[i];
            let cols = hstack(
                r.inset(ui.px(4)),
                gap,
                &[Length::Px(ui.px(92)), Length::FILL, Length::Px(ui.px(84))],
            );
            ui.label_styled(
                cols[0],
                &dl.due_date,
                mono,
                if dl.days_remaining < 0 { palette::DANGER_TEXT } else { palette::INK },
                Align::Left,
            );
            ui.desktop_label(
                cols[1],
                &format!("{} — {}", dl.client, dl.description),
                palette::INK,
                Align::Left,
            );
            if theme::btn(ui, cols[2], "Satisfy", body, primary) {
                satisfy_id = Some(dl.id.clone());
            }
        });
        if let Some(id) = satisfy_id {
            match self.store.satisfy_deadline(&id, &self.docket_date) {
                Ok(()) => self.toast = "Deadline marked satisfied.".to_owned(),
                Err(err) => self.toast = err.to_string(),
            }
        }
    }

    fn draw_state_picker(&mut self, ui: &mut Ui<'_>, bounds: Rect) {
        let Some(picker) = self.state_picker.as_mut() else {
            return;
        };
        let title = match picker.kind {
            PickerKind::Custody => "Update Custody Status",
            PickerKind::Offer => "Update Plea Offer Status",
            PickerKind::MatterStatus => "Update Case Status",
        };
        let mut close_now = false;
        let mut toast_out = None;
        let outcome = self.picker_overlay.draw(ui, bounds, title, |ui, inner, _| {
            let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
            let neutral = theme::neutral_button();
            let primary = theme::primary_button();
            let labels: Vec<&'static str> = match picker.kind {
                PickerKind::Custody => CustodyState::ALL.iter().map(|v| v.as_str()).collect(),
                PickerKind::Offer => OfferState::ALL.iter().map(|v| v.as_str()).collect(),
                PickerKind::MatterStatus => MatterStatus::ALL.iter().map(|v| v.as_str()).collect(),
            };
            let has_summary = matches!(picker.kind, PickerKind::Offer);
            let mut specs = vec![Length::Px(ui.px(22))];
            for _ in &labels {
                specs.push(Length::Px(ui.px(28)));
            }
            if has_summary {
                specs.push(Length::Px(ui.px(28)));
            }
            specs.push(Length::FILL);
            specs.push(Length::Px(ui.px(32)));
            let rows = vstack(inner, ui.px(5), &specs);
            ui.desktop_label(rows[0], &picker.matter_label, palette::MUTED, Align::Left);
            for (idx, raw) in labels.iter().enumerate() {
                let lbl = if picker.selected_idx == idx {
                    format!("[x] {}", theme::pretty_enum(raw))
                } else {
                    format!("[ ] {}", theme::pretty_enum(raw))
                };
                if theme::btn(
                    ui,
                    rows[1 + idx],
                    &lbl,
                    body,
                    if picker.selected_idx == idx { primary } else { neutral },
                ) {
                    picker.selected_idx = idx;
                }
            }
            if has_summary {
                ui.text_field(
                    &mut picker.summary,
                    rows[1 + labels.len()],
                    "Optional offer summary...",
                    false,
                    false,
                );
            }
            let btns = hstack(
                rows[rows.len() - 1],
                ui.px(6),
                &[Length::FILL, Length::Px(ui.px(88)), Length::Px(ui.px(116))],
            );
            if theme::btn(ui, btns[1], "Cancel", body, neutral) {
                close_now = true;
            }
            if theme::btn(ui, btns[2], "Save Change", body, primary) {
                let res = match picker.kind {
                    PickerKind::Custody => {
                        let c = CustodyState::ALL[picker.selected_idx % CustodyState::ALL.len()];
                        self.store
                            .update_custody_state(&picker.matter_id, c)
                            .map(|()| format!("Custody updated to {}.", theme::pretty_enum(c.as_str())))
                    }
                    PickerKind::Offer => {
                        let o = OfferState::ALL[picker.selected_idx % OfferState::ALL.len()];
                        let s = picker.summary.text().trim();
                        self.store
                            .update_offer_state(
                                &picker.matter_id,
                                o,
                                (!s.is_empty()).then_some(s),
                            )
                            .map(|()| format!("Offer updated to {}.", theme::pretty_enum(o.as_str())))
                    }
                    PickerKind::MatterStatus => {
                        let s = MatterStatus::ALL[picker.selected_idx % MatterStatus::ALL.len()];
                        self.store
                            .update_matter_status(&picker.matter_id, s)
                            .map(|()| format!("Case status updated to {}.", theme::pretty_enum(s.as_str())))
                    }
                };
                match res {
                    Ok(msg) => {
                        toast_out = Some(msg);
                        close_now = true;
                    }
                    Err(err) => toast_out = Some(err.to_string()),
                }
            }
        });
        if let Some(msg) = toast_out {
            self.toast = msg;
        }
        if outcome.dismissed || close_now {
            self.state_picker = None;
            self.picker_overlay.close();
        }
    }
}

impl Screen for OfficeApp {
    fn title(&self) -> &'static str {
        "Gideon Office"
    }

    fn attach(&mut self, waker: Waker) {
        self.pdf_viewer.attach_waker(waker.clone());
        self.pdf_folder_search.attach_waker(waker.clone());
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    fn animation_interval(&self) -> Option<Duration> {
        Some(Duration::from_secs(30))
    }

    fn before_frame(&mut self, input: &mut Input, bounds: Rect, ctx: &Context) {
        let had_input = !input.keys().is_empty() || input.press_position().is_some();
        self.lock.tick(had_input);
        if self.state_picker.is_some() {
            self.picker_overlay.handle_input(input, bounds, ctx.scale);
        }
    }

    fn draw(&mut self, ui: &mut Ui<'_>, _ctx: &mut Context) {
        ui.set_smooth_edges(true);
        self.poll_pickers();
        let bounds = ui.painter.bounds();
        if self.lock.draw_if_locked(ui, bounds, "Gideon Office") {
            return;
        }

        ui.painter.clear(palette::BG);
        let outer = Insets::uniform(10).scaled(ui.scale).apply(bounds);
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();

        let shell = vstack(
            outer,
            gap,
            &[Length::Px(ui.px(36)), Length::FILL, Length::Px(ui.px(22))],
        );
        let top = hstack(
            shell[0],
            gap,
            &[
                Length::Px(ui.px(380)),
                Length::FILL,
                Length::Px(ui.px(120)),
                Length::Px(ui.px(68)),
            ],
        );
        let nav_idx = match self.active_tab {
            TopTab::Today => 0,
            TopTab::Cases => 1,
            TopTab::Deadlines => 2,
            TopTab::PdfSearch => 3,
        };
        if let Some(i) = ui.segmented(
            top[0],
            &["Today", "Cases", "Deadlines", "PDF Search"],
            nav_idx,
            body,
            neutral,
            3,
        ) {
            self.active_tab = match i {
                0 => TopTab::Today,
                1 => TopTab::Cases,
                2 => TopTab::Deadlines,
                _ => TopTab::PdfSearch,
            };
        }
        ui.desktop_label(top[2], &self.acting_user_name, palette::MUTED, Align::Right);
        if theme::btn(ui, top[3], "Lock", body, neutral) {
            self.lock.lock_now();
            return;
        }

        match self.active_tab {
            TopTab::Today => self.draw_today(ui, shell[1]),
            TopTab::Cases => self.draw_cases(ui, shell[1]),
            TopTab::Deadlines => self.draw_deadlines(ui, shell[1]),
            TopTab::PdfSearch => match self.pdf_folder_search.draw(ui, shell[1]) {
                PdfFolderSearchAction::None => {}
                PdfFolderSearchAction::PickFolder => {
                    let _ = self.picker_tx.send(PickerRequest::PdfSearchFolder);
                }
                PdfFolderSearchAction::OpenExternal(path) => {
                    let _ = theme::open_external(&path);
                    self.toast = format!(
                        "Opened `{}` in an external OS application (outside Gideon).",
                        path.display()
                    );
                }
                PdfFolderSearchAction::Toast(msg) => self.toast = msg,
            },
        }

        let footer = hstack(shell[2], gap, &[Length::FILL, Length::Px(ui.px(200))]);
        ui.label_styled(footer[0], &self.toast, mono, palette::MUTED, Align::Left);
        ui.label_styled(
            footer[1],
            self.db_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("office.sqlite"),
            mono,
            palette::MUTED,
            Align::Right,
        );

        self.draw_state_picker(ui, bounds);
    }
}

fn draw_metric_card(ui: &mut Ui<'_>, area: Rect, label: &str, value: &str, value_color: u32) {
    let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
    let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
    let rows = vstack(panel.inset(ui.px(8)), ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
    ui.label_styled(rows[0], label, mono, palette::MUTED, Align::Left);
    ui.desktop_label(rows[1], value, value_color, Align::Left);
}

fn default_office_db_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(not(target_os = "windows"))]
    let base = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local").join("share"))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("GideonOffice").join("office.sqlite")
}

fn main() {
    let db_path = std::env::args_os()
        .nth(1)
        .map_or_else(default_office_db_path, PathBuf::from);
    let app_screen = OfficeApp::open(db_path);
    let config = WindowConfig::new("Gideon Office — Case Management", 1240.0, 800.0).corner_resize();
    let app = App::new(app_screen, theme::desktop_fonts()).theme(theme::desktop_theme());
    if let Err(err) = app.run(config) {
        eprintln!("Gideon Office error: {err}");
    }
}
