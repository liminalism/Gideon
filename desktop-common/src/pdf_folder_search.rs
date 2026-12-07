//! Reusable ad-hoc raw PDF folder search pane shared across `gideon-office`,
//! `gideon-intake`, and `gideon-desktop`.
//!
//! Lets an attorney point at any folder of PDFs on disk and search native text
//! immediately without ingesting into `evidence.sqlite`, flagging scanned /
//! image-only pages that need OCR and opening hits directly in
//! [`EmbeddedPdfViewer`] at the matched page and highlight box.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::windowing::Waker;

use crate::pdf_search::{FolderPdfSearchReport, search_pdf_folder};
use crate::pdf_viewer::{EmbeddedPdfViewer, PdfViewerAction};
use crate::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Action bubbled from [`PdfFolderSearchPane`] to its host shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfFolderSearchAction {
    /// No external action needed.
    None,
    /// Host should open a native OS folder picker and call [`PdfFolderSearchPane::set_folder`].
    PickFolder,
    /// Host should open the selected PDF externally (with clear user notice).
    OpenExternal(PathBuf),
    /// Status toast message.
    Toast(String),
}

struct SearchJob {
    generation: u64,
    folder: PathBuf,
    query: String,
}

struct SearchReply {
    generation: u64,
    result: Result<FolderPdfSearchReport, String>,
}

/// Self-contained two-pane raw PDF folder search widget with embedded preview.
pub struct PdfFolderSearchPane {
    folder_field: TextFieldState,
    query_field: TextFieldState,
    generation: u64,
    searching: bool,
    error: Option<String>,
    report: Option<FolderPdfSearchReport>,
    selected_hit: Option<usize>,
    hit_scroll: ScrollState,
    viewer: EmbeddedPdfViewer,
    tx: Sender<SearchJob>,
    rx: Receiver<SearchReply>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
}

impl PdfFolderSearchPane {
    /// Creates a new folder PDF search pane with a background scan worker.
    pub fn new() -> Self {
        let (tx, worker_rx) = mpsc::channel::<SearchJob>();
        let (worker_tx, rx) = mpsc::channel::<SearchReply>();
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let worker_waker = Arc::clone(&waker_slot);

        let _ = std::thread::Builder::new()
            .name("pdf-folder-search-worker".to_owned())
            .spawn(move || {
                while let Ok(mut job) = worker_rx.recv() {
                    while let Ok(newer) = worker_rx.try_recv() {
                        job = newer;
                    }
                    let result = search_pdf_folder(&job.folder, &job.query, 250);
                    let _ = worker_tx.send(SearchReply {
                        generation: job.generation,
                        result,
                    });
                    if let Ok(slot) = worker_waker.lock()
                        && let Some(waker) = slot.as_ref()
                    {
                        waker.wake();
                    }
                }
            });

        Self {
            folder_field: TextFieldState::new(),
            query_field: TextFieldState::new(),
            generation: 0,
            searching: false,
            error: None,
            report: None,
            selected_hit: None,
            hit_scroll: ScrollState::default(),
            viewer: EmbeddedPdfViewer::new(),
            tx,
            rx,
            waker_slot,
        }
    }

    /// Attaches the host window waker to both the scan worker and embedded PDF viewer.
    pub fn attach_waker(&self, waker: Waker) {
        self.viewer.attach_waker(waker.clone());
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    /// Sets the target folder path (for example after an OS folder picker completes).
    pub fn set_folder(&mut self, folder: PathBuf) {
        self.folder_field
            .set_text(folder.to_string_lossy().into_owned());
        if !self.query_field.text().trim().is_empty() {
            self.start_search();
        }
    }

    /// Triggers an asynchronous search over the current folder and query.
    pub fn start_search(&mut self) {
        let folder_str = self.folder_field.text().trim().to_owned();
        let query = self.query_field.text().trim().to_owned();
        if folder_str.is_empty() {
            self.error = Some("Choose a PDF folder first.".to_owned());
            return;
        }
        if query.is_empty() {
            self.error = Some("Enter text to search for.".to_owned());
            return;
        }
        self.generation = self.generation.saturating_add(1);
        self.searching = true;
        self.error = None;
        self.selected_hit = None;
        let _ = self.tx.send(SearchJob {
            generation: self.generation,
            folder: PathBuf::from(folder_str),
            query,
        });
    }

    fn poll(&mut self) {
        while let Ok(reply) = self.rx.try_recv() {
            if reply.generation != self.generation {
                continue;
            }
            self.searching = false;
            match reply.result {
                Ok(report) => {
                    self.error = None;
                    let first = (!report.hits.is_empty()).then_some(0);
                    if let Some(hit) = report.hits.first() {
                        self.viewer.show(hit.path.clone(), hit.page, hit.bbox, false);
                        self.viewer.open_find_with_query(&report.query);
                    }
                    self.selected_hit = first;
                    self.report = Some(report);
                }
                Err(err) => {
                    self.error = Some(err);
                    self.report = None;
                }
            }
        }
    }

    /// Draws the folder PDF search controls, hit list, and embedded PDF viewer.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect) -> PdfFolderSearchAction {
        self.poll();
        let mut action = PdfFolderSearchAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(34)), Length::Px(ui.px(34)), Length::FILL],
        );

        // Row 1: folder selector
        let fbar = hstack(
            rows[0],
            ui.px(6),
            &[Length::Px(ui.px(88)), Length::FILL, Length::Px(ui.px(136))],
        );
        ui.desktop_label(fbar[0], "PDF Folder", palette::MUTED, Align::Left);
        ui.text_field(
            &mut self.folder_field,
            fbar[1],
            "Pick or paste a folder of PDF files...",
            false,
            false,
        );
        if theme::btn(ui, fbar[2], "Browse Folder...", body, neutral) {
            action = PdfFolderSearchAction::PickFolder;
        }

        // Row 2: search query + button
        let qbar = hstack(
            rows[1],
            ui.px(6),
            &[Length::Px(ui.px(88)), Length::FILL, Length::Px(ui.px(136))],
        );
        ui.desktop_label(qbar[0], "Find Text", palette::MUTED, Align::Left);
        let enter = ui.input.keys().contains(&KeyInput::Enter);
        let (_, focused) = ui.text_field_input(&mut self.query_field, qbar[1], false, false);
        ui.paint_text_field(
            &mut self.query_field,
            qbar[1],
            "Search native PDF text across folder (e.g. Elm Street, Officer Smith)...",
            focused,
            false,
        );
        if theme::btn(
            ui,
            qbar[2],
            if self.searching { "Searching..." } else { "Search PDFs" },
            body,
            primary,
        ) || (focused && enter)
        {
            self.start_search();
        }

        // Split workspace: left hit list, right embedded PDF viewer (with Ctrl+F)
        let panes = if self.viewer.is_maximized() {
            vec![Rect::new(0, 0, 0, 0), rows[2]]
        } else {
            hstack(rows[2], gap, &[Length::Flex(2.0), Length::Flex(3.0)])
        };

        if panes[0].w > 0 {
            let left = ui.flat_panel(panes[0], palette::PANEL, palette::EDGE, false);
            let lrows = vstack(left.inset(ui.px(6)), ui.px(6), &[Length::Px(ui.px(40)), Length::FILL]);

            if let Some(err) = &self.error {
                ui.desktop_label(lrows[0], err, palette::DANGER_TEXT, Align::Left);
            } else if self.searching {
                ui.desktop_label(
                    lrows[0],
                    "Scanning PDF text layers on CPU...",
                    palette::ACCENT,
                    Align::Left,
                );
            } else if let Some(report) = &self.report {
                let srows = vstack(lrows[0], ui.px(2), &[Length::Px(ui.px(18)), Length::Px(ui.px(18))]);
                let summary = format!(
                    "{} match(es) across {} PDF(s) ({} pages){}",
                    report.hits.len(),
                    report.files_scanned,
                    report.pages_scanned,
                    if report.truncated { " [capped]" } else { "" }
                );
                ui.desktop_label(srows[0], &summary, palette::INK, Align::Left);
                if report.image_only_pages_total > 0 {
                    let warn = format!(
                        "{} scanned/image-only page(s) in {} PDF(s) have no text layer (OCR needed).",
                        report.image_only_pages_total, report.files_with_image_only_pages
                    );
                    ui.label_styled(srows[1], &warn, mono, palette::WARN_TEXT, Align::Left);
                } else if !report.unreadable_files.is_empty() {
                    let warn = format!(
                        "{} PDF(s) could not be read (encrypted or corrupt).",
                        report.unreadable_files.len()
                    );
                    ui.label_styled(srows[1], &warn, mono, palette::DANGER_TEXT, Align::Left);
                } else {
                    ui.label_styled(
                        srows[1],
                        "All scanned PDF pages had searchable native text.",
                        mono,
                        palette::OK_TEXT,
                        Align::Left,
                    );
                }
            } else {
                ui.desktop_label(
                    lrows[0],
                    "Search any local folder of PDFs without importing into a database.",
                    palette::MUTED,
                    Align::Left,
                );
            }

            if let Some(report) = self.report.as_ref() {
                if report.hits.is_empty() {
                    ui.desktop_label(
                        lrows[1].inset(ui.px(10)),
                        "No text matches found in searchable PDF pages.",
                        palette::MUTED,
                        Align::Left,
                    );
                } else {
                    let heights = vec![ui.px(54); report.hits.len()];
                    let selected = self.selected_hit;
                    let mut clicked = None;
                    ui.scroll_list(&mut self.hit_scroll, lrows[1], &heights, |ui, i, r| {
                        let hit = &report.hits[i];
                        let card = r.inset(ui.px(2));
                        if selected == Some(i) {
                            ui.painter.fill_rect(card, palette::SELECTION);
                        } else if ui.input.hovering(card) {
                            ui.painter.fill_rect(card, palette::HOVER);
                        }
                        if ui.input.take_click(card) {
                            clicked = Some(i);
                        }
                        let hlines = vstack(card.inset(ui.px(4)), ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                        let hhead = hstack(hlines[0], ui.px(6), &[Length::FILL, Length::Px(ui.px(64))]);
                        ui.desktop_label(
                            hhead[0],
                            &theme::truncate_chars(&hit.display_name, 42),
                            palette::INK,
                            Align::Left,
                        );
                        theme::status_badge(
                            ui,
                            hhead[1],
                            &format!("p. {}", hit.page),
                            BadgeTone::Ok,
                        );
                        ui.label_styled(
                            hlines[1],
                            &theme::truncate_chars(&hit.snippet, 82),
                            mono,
                            palette::MUTED,
                            Align::Left,
                        );
                    });
                    if let Some(idx) = clicked
                        && let Some(hit) = report.hits.get(idx)
                    {
                        self.selected_hit = Some(idx);
                        self.viewer.show(hit.path.clone(), hit.page, hit.bbox, false);
                        self.viewer.open_find_with_query(&report.query);
                    }
                }
            }
        }

        let right = ui.flat_panel(panes[1], palette::PANEL, palette::EDGE, false);
        match self.viewer.draw(ui, right) {
            PdfViewerAction::OpenExternal | PdfViewerAction::OpenExternalAtPage(_) => {
                if let Some(path) = self.viewer.path() {
                    action = PdfFolderSearchAction::OpenExternal(path.to_path_buf());
                }
            }
            PdfViewerAction::CopyPageText => {
                if let Some(hit) = self
                    .selected_hit
                    .and_then(|i| self.report.as_ref()?.hits.get(i))
                {
                    theme::copy_text(&hit.snippet);
                    action = PdfFolderSearchAction::Toast("Copied matched snippet.".to_owned());
                }
            }
            PdfViewerAction::None | PdfViewerAction::ToggleMaximize => {}
        }

        action
    }
}

impl Default for PdfFolderSearchPane {
    fn default() -> Self {
        Self::new()
    }
}
