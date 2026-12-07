//! Embedded pure-CPU PDF viewer powered by `exprim` and `liminalkit-raster`,
//! with built-in `Ctrl+F` native text search across pages.
//!
//! Renders pages asynchronously on a single background worker thread into a
//! bounded 4-page [`PreparedImage`] cache (~16–24 MB ceiling) and wakes the
//! `liminalkit` window only when a page finishes rasterizing. Locator bounding
//! boxes (`[x, y, w, h]`) and in-viewer search matches are painted directly
//! over the rendered page so a defender can visually verify any passage
//! without spawning a browser or `WebView`.
//!
//! Every request, cached raster, text cache, and open [`RenderSession`] is
//! keyed by the original's identity `(source_id, source_sha256, path)`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use exprim::{RasterProduct, RenderSession};
use liminalkit::prelude::*;
use liminalkit::raster::{Bitmap, Fit, PreparedImage};
use liminalkit::text::TextStyle;
use liminalkit::windowing::Waker;

use crate::pdf_search::{
    PdfFindResult, PdfMatch, PdfTextExtraction, extract_pdf_text_from_session,
    find_matches_in_extraction,
};
use crate::theme::{self, DesktopLabels as _, MONO_FONT, palette};

/// Maximum cached page rasters retained in memory.
const MAX_CACHED_PAGES: usize = 4;
/// Maximum number of adjacent-page prefetches remembered per page turn.
const MAX_PREFETCH_KEYS: usize = 8;

/// Identity of one successfully rasterized page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceRenderIdentity {
    /// Stable identifier of the original source.
    pub source_id: String,
    /// Lowercase SHA-256 of the untouched original.
    pub source_sha256: String,
    /// One-based page number that was rendered.
    pub page: u32,
    /// Monotonic render generation that produced the raster.
    pub render_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RenderKey {
    source_id: String,
    source_sha256: String,
    path: PathBuf,
    page: u32,
    width_px: u32,
}

/// Embedded PDF document viewer state owned by the screen.
pub struct EmbeddedPdfViewer {
    tx: Sender<WorkerCommand>,
    rx: Receiver<WorkerEvent>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    path: Option<PathBuf>,
    source_id: String,
    source_sha256: String,
    page: u32,
    page_count: u32,
    page_field: TextFieldState,
    zoom_percent: u16,
    fit_width: bool,
    scroll_x: i32,
    scroll_y: i32,
    highlight_box: Option<[f64; 4]>,
    highlight_page: Option<u32>,
    highlight_centered: bool,
    verified_original: bool,
    generation: u64,
    in_flight: Option<RenderKey>,
    prefetch_keys: VecDeque<(u32, u32)>,
    cache: VecDeque<CachedPage>,
    rendered_identity: Option<EvidenceRenderIdentity>,
    maximized: bool,
    error: Option<String>,
    // --- In-viewer Ctrl+F state ---
    find_open: bool,
    find_focus_pending: bool,
    find_field: TextFieldState,
    find_last_query: String,
    find_searching: bool,
    find_result: Option<PdfFindResult>,
    find_cursor: usize,
    image_only_pages: Vec<u32>,
}

struct CachedPage {
    source_id: String,
    source_sha256: String,
    path: PathBuf,
    page: u32,
    width_px: u32,
    image: PreparedImage,
}

enum WorkerCommand {
    Render {
        generation: u64,
        source_id: String,
        source_sha256: String,
        path: PathBuf,
        page_zero: u32,
        width_px: u32,
        prefetch: bool,
    },
    FindText {
        source_id: String,
        source_sha256: String,
        path: PathBuf,
        query: String,
    },
}

enum WorkerEvent {
    Rendered {
        generation: u64,
        source_id: String,
        source_sha256: String,
        path: PathBuf,
        page_zero: u32,
        page_count: u32,
        width_px: u32,
        prefetch: bool,
        result: std::result::Result<PreparedImage, String>,
    },
    FindCompleted {
        source_id: String,
        source_sha256: String,
        path: PathBuf,
        result: std::result::Result<PdfFindResult, String>,
    },
}

/// Action requested by the viewer toolbar during a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfViewerAction {
    /// No external action needed.
    None,
    /// Open the original file in the operating system's default viewer.
    OpenExternal,
    /// Open the original file in the default viewer at a one-based page.
    OpenExternalAtPage(u32),
    /// Copy the currently selected page/passage text to the clipboard.
    CopyPageText,
    /// Expand or restore the viewer inside its parent layout.
    ToggleMaximize,
}

impl EmbeddedPdfViewer {
    /// Creates a new viewer with its dedicated background CPU render & find thread.
    pub fn new() -> Self {
        let (tx, worker_rx) = mpsc::channel::<WorkerCommand>();
        let (worker_tx, rx) = mpsc::channel::<WorkerEvent>();
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let worker_waker = Arc::clone(&waker_slot);

        let _ = std::thread::Builder::new()
            .name("evidence-pdf-worker".to_owned())
            .spawn(move || pdf_worker_loop(&worker_rx, &worker_tx, &worker_waker));

        Self {
            tx,
            rx,
            waker_slot,
            path: None,
            source_id: String::new(),
            source_sha256: String::new(),
            page: 1,
            page_count: 0,
            page_field: TextFieldState::new(),
            zoom_percent: 100,
            fit_width: true,
            scroll_x: 0,
            scroll_y: 0,
            highlight_box: None,
            highlight_page: None,
            highlight_centered: false,
            verified_original: false,
            generation: 0,
            in_flight: None,
            prefetch_keys: VecDeque::new(),
            cache: VecDeque::with_capacity(MAX_CACHED_PAGES),
            rendered_identity: None,
            maximized: false,
            error: None,
            find_open: false,
            find_focus_pending: false,
            find_field: TextFieldState::new(),
            find_last_query: String::new(),
            find_searching: false,
            find_result: None,
            find_cursor: 0,
            image_only_pages: Vec::new(),
        }
    }

    /// Attaches the window waker so finished PDF rasters and find results redraw immediately.
    pub fn attach_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    /// Opens the inline `Ctrl+F` find bar and focuses its text input.
    pub fn open_find(&mut self) {
        if self.path.is_some() {
            self.find_open = true;
            self.find_focus_pending = true;
        }
    }

    /// Opens the inline `Ctrl+F` find bar pre-populated with `query` and starts searching.
    pub fn open_find_with_query(&mut self, query: &str) {
        if self.path.is_none() {
            return;
        }
        self.find_open = true;
        self.find_field.set_text(query);
        self.find_last_query.clear();
        self.trigger_find();
    }

    /// Closes the inline `Ctrl+F` find bar and clears active find highlights.
    pub fn close_find(&mut self) {
        self.find_open = false;
        self.find_focus_pending = false;
        self.find_searching = false;
        self.find_result = None;
        self.find_last_query.clear();
        self.find_cursor = 0;
    }

    /// Points the viewer at a PDF file without a known original hash.
    pub fn show(
        &mut self,
        path: PathBuf,
        page_one_based: u32,
        highlight_box: Option<[f64; 4]>,
        verified_original: bool,
    ) {
        self.show_identified(
            "",
            "",
            path,
            page_one_based,
            highlight_box,
            verified_original,
        );
    }

    /// Points the viewer at an identified original, page, and highlight box.
    pub fn show_identified(
        &mut self,
        source_id: &str,
        source_sha256: &str,
        path: PathBuf,
        page_one_based: u32,
        highlight_box: Option<[f64; 4]>,
        verified_original: bool,
    ) {
        let page = page_one_based.max(1);
        let same_doc = self.path.as_ref() == Some(&path)
            && self.source_id == source_id
            && self.source_sha256 == source_sha256;
        let same_page = same_doc && self.page == page;
        if !same_doc {
            self.path = Some(path);
            self.source_id = source_id.to_owned();
            self.source_sha256 = source_sha256.to_owned();
            self.page_count = 0;
            self.scroll_x = 0;
            self.scroll_y = 0;
            self.in_flight = None;
            self.prefetch_keys.clear();
            self.cache.clear();
            self.rendered_identity = None;
            self.highlight_box = None;
            self.highlight_page = None;
            self.highlight_centered = false;
            self.find_result = None;
            self.find_last_query.clear();
            self.find_searching = false;
            self.find_cursor = 0;
            self.image_only_pages.clear();
        } else if !same_page {
            self.scroll_x = 0;
            self.scroll_y = 0;
            self.highlight_box = None;
            self.highlight_page = None;
            self.highlight_centered = false;
            self.rendered_identity = None;
        }
        self.page = page;
        self.page_field.set_text(page.to_string());
        self.verified_original = verified_original;
        self.error = None;
        if let Some(bbox) = highlight_box {
            self.highlight_box = Some(bbox);
            self.highlight_page = Some(page);
            self.highlight_centered = false;
        }
    }

    /// Clears the viewer when a non-PDF or missing source is selected.
    pub fn clear(&mut self) {
        self.path = None;
        self.source_id.clear();
        self.source_sha256.clear();
        self.page = 1;
        self.page_count = 0;
        self.page_field.set_text("1");
        self.highlight_box = None;
        self.highlight_page = None;
        self.highlight_centered = false;
        self.verified_original = false;
        self.scroll_x = 0;
        self.scroll_y = 0;
        self.in_flight = None;
        self.prefetch_keys.clear();
        self.rendered_identity = None;
        self.error = None;
        self.close_find();
        self.image_only_pages.clear();
    }

    /// Currently loaded PDF path, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Currently selected one-based page number.
    pub const fn page(&self) -> u32 {
        self.page
    }

    /// Current vertical scroll offset in pixels (for per-case session restore).
    pub const fn scroll_y(&self) -> i32 {
        self.scroll_y
    }

    /// Restores a previously saved vertical scroll offset.
    pub fn set_scroll_y(&mut self, y: i32) {
        self.scroll_y = y.max(0);
    }

    /// Whether the viewer is expanded inside its parent layout.
    pub const fn is_maximized(&self) -> bool {
        self.maximized
    }

    /// Whether the currently selected page has finished rendering cleanly from
    /// a hash-verified original.
    pub fn is_verified_context(&self) -> bool {
        self.path.is_some()
            && self.verified_original
            && self.error.is_none()
            && self.rendered_identity.as_ref().is_some_and(|identity| {
                identity.page == self.page
                    && identity.source_id == self.source_id
                    && identity.source_sha256 == self.source_sha256
            })
    }

    /// Whether `page` of `source_id` (at `source_sha256`) has actually been
    /// rendered without error from a hash-verified original.
    pub fn is_verified_for(&self, source_id: &str, source_sha256: &str, page: u32) -> bool {
        self.verified_original
            && self.error.is_none()
            && self.rendered_identity.as_ref().is_some_and(|identity| {
                identity.source_id == source_id
                    && identity.source_sha256 == source_sha256
                    && identity.page == page
            })
    }

    fn trigger_find(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let query = self.find_field.text().trim().to_owned();
        if query == self.find_last_query && self.find_result.is_some() {
            return;
        }
        self.find_last_query = query.clone();
        self.find_cursor = 0;
        if query.is_empty() {
            self.find_result = None;
            self.find_searching = false;
            return;
        }
        self.find_searching = true;
        let _ = self.tx.send(WorkerCommand::FindText {
            source_id: self.source_id.clone(),
            source_sha256: self.source_sha256.clone(),
            path,
            query,
        });
    }

    fn jump_to_find_match(&mut self, index: usize) {
        let Some(res) = self.find_result.as_ref() else {
            return;
        };
        if res.matches.is_empty() {
            return;
        }
        let idx = index % res.matches.len();
        self.find_cursor = idx;
        let hit = res.matches[idx].clone();
        self.set_page(hit.page);
        if let Some(bbox) = hit.bbox {
            self.highlight_box = Some(bbox);
            self.highlight_page = Some(hit.page);
            self.highlight_centered = false;
        }
    }

    /// Drains finished worker rasters and find results.
    pub fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                WorkerEvent::Rendered {
                    generation,
                    source_id,
                    source_sha256,
                    path,
                    page_zero,
                    page_count,
                    width_px,
                    prefetch,
                    result,
                } => {
                    if self.path.as_ref() != Some(&path)
                        || self.source_id != source_id
                        || self.source_sha256 != source_sha256
                    {
                        continue;
                    }
                    if !prefetch {
                        if page_count > 0 {
                            self.page_count = page_count;
                            let clamped = self.page.clamp(1, self.page_count);
                            if clamped != self.page {
                                self.page = clamped;
                                self.page_field.set_text(clamped.to_string());
                                self.highlight_box = None;
                                self.highlight_page = None;
                                self.highlight_centered = false;
                                self.rendered_identity = None;
                            }
                        }
                        if self.in_flight.as_ref().is_some_and(|key| {
                            key.path == path
                                && key.page == page_zero + 1
                                && key.width_px == width_px
                        }) {
                            self.in_flight = None;
                        }
                    }
                    let is_current_main =
                        !prefetch && page_zero + 1 == self.page && source_sha256 == self.source_sha256;
                    match result {
                        Ok(image) => {
                            if is_current_main {
                                self.error = None;
                                self.rendered_identity = Some(EvidenceRenderIdentity {
                                    source_id: source_id.clone(),
                                    source_sha256: source_sha256.clone(),
                                    page: page_zero + 1,
                                    render_generation: generation,
                                });
                            }
                            self.insert_cache(CachedPage {
                                source_id,
                                source_sha256,
                                path,
                                page: page_zero + 1,
                                width_px,
                                image,
                            });
                        }
                        Err(message) => {
                            if is_current_main {
                                self.error = Some(message);
                                self.rendered_identity = None;
                            }
                        }
                    }
                    self.prefetch_keys.clear();
                }
                WorkerEvent::FindCompleted {
                    source_id,
                    source_sha256,
                    path,
                    result,
                } => {
                    if self.path.as_ref() != Some(&path)
                        || self.source_id != source_id
                        || self.source_sha256 != source_sha256
                    {
                        continue;
                    }
                    self.find_searching = false;
                    if let Ok(found) = result {
                        if found.query != self.find_last_query {
                            continue;
                        }
                        self.image_only_pages.clone_from(&found.image_only_pages);
                        let first_on_or_after = found
                            .matches
                            .iter()
                            .position(|m| m.page >= self.page)
                            .unwrap_or(0);
                        let has_matches = !found.matches.is_empty();
                        self.find_result = Some(found);
                        if has_matches {
                            self.jump_to_find_match(first_on_or_after);
                        }
                    }
                }
            }
        }
    }

    fn insert_cache(&mut self, entry: CachedPage) {
        self.cache.retain(|item| {
            !(item.source_id == entry.source_id
                && item.source_sha256 == entry.source_sha256
                && item.path == entry.path
                && item.page == entry.page
                && item.width_px == entry.width_px)
        });
        while self.cache.len() >= MAX_CACHED_PAGES {
            self.cache.pop_front();
        }
        self.cache.push_back(entry);
    }

    fn cached_image(&self, page: u32, width_px: u32) -> Option<&PreparedImage> {
        let path = self.path.as_ref()?;
        self.cache
            .iter()
            .rev()
            .find(|item| {
                item.source_id == self.source_id
                    && item.source_sha256 == self.source_sha256
                    && item.path == *path
                    && item.page == page
                    && item.width_px == width_px
            })
            .or_else(|| {
                self.cache.iter().rev().find(|item| {
                    item.source_id == self.source_id
                        && item.source_sha256 == self.source_sha256
                        && item.path == *path
                        && item.page == page
                })
            })
            .map(|item| &item.image)
    }

    fn cached_exact(&self, page: u32, width_px: u32) -> bool {
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        self.cache.iter().any(|item| {
            item.source_id == self.source_id
                && item.source_sha256 == self.source_sha256
                && item.path == *path
                && item.page == page
                && item.width_px == width_px
        })
    }

    fn request_render(&mut self, page: u32, width_px: u32, prefetch: bool) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let key = RenderKey {
            source_id: self.source_id.clone(),
            source_sha256: self.source_sha256.clone(),
            path: path.clone(),
            page,
            width_px,
        };
        if self.cached_exact(page, width_px) {
            return;
        }
        if prefetch {
            if self.in_flight.as_ref().is_some_and(|f| f.page == page) {
                return;
            }
            if self.prefetch_keys.contains(&(page, width_px)) {
                return;
            }
            if self.prefetch_keys.len() >= MAX_PREFETCH_KEYS {
                self.prefetch_keys.pop_front();
            }
            self.prefetch_keys.push_back((page, width_px));
        } else {
            if self.in_flight.as_ref() == Some(&key) {
                return;
            }
            self.generation = self.generation.saturating_add(1);
            self.in_flight = Some(key);
        }
        let _ = self.tx.send(WorkerCommand::Render {
            generation: self.generation,
            source_id: self.source_id.clone(),
            source_sha256: self.source_sha256.clone(),
            path,
            page_zero: page.saturating_sub(1),
            width_px,
            prefetch,
        });
    }

    fn set_page(&mut self, page: u32) {
        let page = page.max(1).min(if self.page_count > 0 {
            self.page_count
        } else {
            u32::MAX
        });
        if page == self.page {
            return;
        }
        self.page = page;
        self.page_field.set_text(page.to_string());
        self.scroll_x = 0;
        self.scroll_y = 0;
        self.highlight_box = None;
        self.highlight_page = None;
        self.highlight_centered = false;
        self.rendered_identity = None;
        self.prefetch_keys.clear();
    }

    /// Draws the PDF toolbar, optional `Ctrl+F` find bar, and rendered page canvas inside `area`.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect) -> PdfViewerAction {
        self.poll();

        // Ctrl+F toggles/focuses the inline find bar whenever a PDF is loaded.
        if self.path.is_some()
            && ui.input.modifiers().control
            && ui
                .input
                .keys()
                .iter()
                .any(|k| matches!(k, KeyInput::Character('f' | 'F')))
        {
            self.open_find();
        }
        if self.find_open && ui.input.keys().contains(&KeyInput::Escape) {
            self.close_find();
        }

        let gap = ui.px(6);
        let toolbar_h = if self.find_open {
            ui.px(88)
        } else {
            ui.px(56)
        };
        let (toolbar, viewport) = area.split_top(toolbar_h);
        ui.painter.fill_rect(toolbar, ui.theme.panel);
        ui.painter.horizontal_rule(
            toolbar.x,
            toolbar.bottom() - 1,
            toolbar.w,
            ui.theme.panel_edge,
        );

        let mut action = PdfViewerAction::None;
        let btn_w = ui.px(44);
        let tiny_w = ui.px(24);
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let row_specs = if self.find_open {
            vec![
                Length::Px(ui.px(24)),
                Length::Px(ui.px(24)),
                Length::Px(ui.px(26)),
            ]
        } else {
            vec![Length::Px(ui.px(24)), Length::Px(ui.px(24))]
        };
        let rows = vstack(toolbar.inset(ui.px(3)), ui.px(3), &row_specs);

        // Row 1: paging, zoom, fit, maximize.
        let row1 = hstack(
            rows[0],
            gap,
            &[
                Length::Px(btn_w),
                Length::Px(ui.px(52)),
                Length::Px(ui.px(46)),
                Length::Px(btn_w),
                Length::Px(tiny_w),
                Length::Px(ui.px(44)),
                Length::Px(tiny_w),
                Length::Px(ui.px(38)),
                Length::Px(ui.px(54)),
                Length::FILL,
            ],
        );
        if ui.button(row1[0], "Prev") {
            self.set_page(self.page.saturating_sub(1));
        }
        ui.text_field(&mut self.page_field, row1[1], "1", false, false);
        let enter = ui.input.keys().contains(&KeyInput::Enter);
        if enter
            && !self.find_open
            && let Ok(typed) = self.page_field.text().trim().parse::<u32>()
        {
            self.set_page(typed);
        }
        let total = if self.page_count > 0 {
            format!("/ {}", self.page_count)
        } else {
            "/ ?".to_owned()
        };
        ui.desktop_label(row1[2], &total, ui.theme.text_dim, Align::Centre);
        if ui.button(row1[3], "Next") {
            self.set_page(self.page + 1);
        }
        if ui.button(row1[4], "-") {
            self.fit_width = false;
            self.zoom_percent = self.zoom_percent.saturating_sub(15).max(50);
        }
        let zoom_label = if self.fit_width {
            "Fit".to_owned()
        } else {
            format!("{}%", self.zoom_percent)
        };
        ui.desktop_label(row1[5], &zoom_label, ui.theme.text_dim, Align::Centre);
        if ui.button(row1[6], "+") {
            self.fit_width = false;
            self.zoom_percent = (self.zoom_percent + 15).min(250);
        }
        if ui.button(row1[7], "Fit") {
            self.fit_width = true;
            self.zoom_percent = 100;
            self.scroll_x = 0;
            self.scroll_y = 0;
        }
        let max_label = if self.maximized { "Restore" } else { "Max" };
        if ui.button(row1[8], max_label) {
            self.maximized = !self.maximized;
            action = PdfViewerAction::ToggleMaximize;
        }

        // Row 2: find (Ctrl+F), copy text, open externally, verification badge.
        let row2 = hstack(
            rows[1],
            gap,
            &[
                Length::Px(ui.px(66)),
                Length::Px(ui.px(52)),
                Length::Px(ui.px(118)),
                Length::FILL,
            ],
        );
        if ui.button(row2[0], if self.find_open { "Find v" } else { "Find" })
            && self.path.is_some()
        {
            if self.find_open {
                self.close_find();
            } else {
                self.open_find();
            }
        }
        if ui.button(row2[1], "Copy") && self.path.is_some() {
            action = PdfViewerAction::CopyPageText;
        }
        if ui.button(row2[2], "Open Externally") && self.path.is_some() {
            action = PdfViewerAction::OpenExternalAtPage(self.page);
        }
        let badge_text = if self.is_verified_context() {
            "Original verified"
        } else if self.verified_original {
            "Awaiting render"
        } else {
            "Local PDF"
        };
        let badge_colour = if self.is_verified_context() {
            palette::OK_TEXT
        } else if self.verified_original {
            palette::WARN_TEXT
        } else {
            palette::MUTED
        };
        ui.desktop_label(row2[3], badge_text, badge_colour, Align::Right);

        // Row 3 (optional): inline Ctrl+F bar.
        if self.find_open {
            let frow = hstack(
                rows[2],
                ui.px(4),
                &[
                    Length::FILL,
                    Length::Px(ui.px(94)),
                    Length::Px(ui.px(28)),
                    Length::Px(ui.px(28)),
                    Length::Px(ui.px(24)),
                ],
            );
            if self.find_focus_pending {
                ui.input.focus_at(frow[0].x + 2, frow[0].y + 2);
                self.find_focus_pending = false;
            }
            let (changed, focused) = ui.text_field_input(&mut self.find_field, frow[0], false, false);
            ui.paint_text_field(
                &mut self.find_field,
                frow[0],
                "Find in PDF (Ctrl+F)...",
                focused,
                false,
            );
            if changed {
                self.trigger_find();
            }
            let count_text = if self.find_searching {
                "Searching...".to_owned()
            } else if let Some(res) = self.find_result.as_ref() {
                if res.matches.is_empty() {
                    if !res.image_only_pages.is_empty() {
                        format!("0 ({} scan pg)", res.image_only_pages.len())
                    } else {
                        "0 matches".to_owned()
                    }
                } else {
                    format!("{} / {}", self.find_cursor + 1, res.matches.len())
                }
            } else {
                String::new()
            };
            let count_colour = if self
                .find_result
                .as_ref()
                .is_some_and(|r| r.matches.is_empty() && !r.image_only_pages.is_empty())
            {
                palette::WARN_TEXT
            } else {
                palette::MUTED
            };
            ui.label_styled(frow[1], &count_text, mono, count_colour, Align::Centre);

            let prev_clicked = ui.button(frow[2], "<");
            let next_clicked = ui.button(frow[3], ">");
            if ui.button(frow[4], "x") {
                self.close_find();
            } else if let Some(total_hits) = self
                .find_result
                .as_ref()
                .map(|r| r.matches.len())
                .filter(|&n| n > 0)
            {
                let shift = ui.input.modifiers().shift;
                if prev_clicked || (focused && enter && shift) {
                    let prev = (self.find_cursor + total_hits - 1) % total_hits;
                    self.jump_to_find_match(prev);
                } else if next_clicked || (focused && enter && !shift) {
                    let next = (self.find_cursor + 1) % total_hits;
                    self.jump_to_find_match(next);
                }
            } else if focused && enter {
                self.trigger_find();
            }
        }

        // Viewport background
        ui.painter.fill_rect(viewport, 0xe8e7e2);
        if self.path.is_none() {
            ui.desktop_label(
                viewport.inset(ui.px(16)),
                "No PDF selected",
                ui.theme.text_dim,
                Align::Centre,
            );
            return action;
        }

        if let Some(error) = &self.error {
            ui.desktop_label(
                viewport.inset(ui.px(16)),
                &format!("Could not render PDF page: {error}"),
                palette::DANGER_TEXT,
                Align::Left,
            );
            return action;
        }

        // Optional slim warning strip when searching a PDF with image-only pages.
        let (warn_banner, canvas) = if self.find_open && !self.image_only_pages.is_empty() {
            let (banner, rest) = viewport.split_top(ui.px(22));
            (Some(banner), rest)
        } else {
            (None, viewport)
        };
        if let Some(banner) = warn_banner {
            ui.painter.fill_rect(banner, palette::WARN_FILL);
            let msg = format!(
                "{} scanned/image-only page(s) have no text layer — run OCR in Evidence Intake to search them.",
                self.image_only_pages.len()
            );
            ui.label_styled(
                banner.inset(ui.px(4)),
                &theme::truncate_chars(&msg, 96),
                mono,
                palette::WARN_TEXT,
                Align::Left,
            );
        }

        let pad = ui.px(12);
        let avail_w = (canvas.w - pad * 2).max(120) as u32;
        let target_w = if self.fit_width {
            (avail_w / 16).max(8) * 16
        } else {
            ((u32::from(self.zoom_percent) * 850) / 100).clamp(240, 2400)
        };

        self.request_render(self.page, target_w, false);
        if self.page < self.page_count || self.page_count == 0 {
            self.request_render(self.page + 1, target_w, true);
        }
        if self.page > 1 {
            self.request_render(self.page - 1, target_w, true);
        }

        let (wheel_x, wheel_y) = ui.input.take_scroll(canvas);
        if wheel_y != 0.0 {
            self.scroll_y = (self.scroll_y - (wheel_y * 48.0) as i32).max(0);
        }
        if wheel_x != 0.0 {
            self.scroll_x = (self.scroll_x - (wheel_x * 48.0) as i32).max(0);
        }

        let cached_dims = self
            .cached_image(self.page, target_w)
            .map(|img| (img.width() as i32, img.height() as i32));
        if let Some((img_w, img_h)) = cached_dims {
            let max_scroll_y = (img_h + pad * 2 - canvas.h).max(0);
            let max_scroll_x = (img_w + pad * 2 - canvas.w).max(0);
            if !self.highlight_centered
                && let Some(bbox) = self.highlight_box
                && self.highlight_page == Some(self.page)
            {
                let (nx, ny, nw, nh) = normalize_bbox(bbox);
                let centre_y = pad + ((ny + nh / 2.0) * f64::from(img_h)) as i32;
                let centre_x = pad + ((nx + nw / 2.0) * f64::from(img_w)) as i32;
                self.scroll_y = (centre_y - canvas.h / 2).clamp(0, max_scroll_y);
                if img_w + pad * 2 > canvas.w {
                    self.scroll_x = (centre_x - canvas.w / 2).clamp(0, max_scroll_x);
                }
                self.highlight_centered = true;
            }
            self.scroll_y = self.scroll_y.clamp(0, max_scroll_y);
            self.scroll_x = self.scroll_x.clamp(0, max_scroll_x);
            let draw_x = if img_w + pad * 2 <= canvas.w {
                canvas.x + (canvas.w - img_w) / 2
            } else {
                canvas.x + pad - self.scroll_x
            };
            let draw_y = canvas.y + pad - self.scroll_y;
            let show_highlight =
                if self.highlight_page.is_none() || self.highlight_page == Some(self.page) {
                    self.highlight_box
                } else {
                    None
                };

            let page_find_boxes: Vec<([f64; 4], bool)> = self
                .find_result
                .as_ref()
                .map(|res| {
                    res.matches
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| m.page == self.page)
                        .filter_map(|(idx, m)| m.bbox.map(|b| (b, idx == self.find_cursor)))
                        .collect()
                })
                .unwrap_or_default();

            if let Some(image) = self.cached_image(self.page, target_w) {
                ui.painter.push_clip(canvas);
                let page_rect = Rect::new(draw_x, draw_y, img_w, img_h);
                ui.painter.stroke_rect(
                    Rect::new(draw_x - 1, draw_y - 1, img_w + 2, img_h + 2),
                    1,
                    0xb8b6af,
                );
                ui.painter.draw_image(image, draw_x, draw_y);
                for (bbox, is_active) in page_find_boxes {
                    draw_highlight_box_styled(
                        ui,
                        page_rect,
                        bbox,
                        if is_active { 0xf97316 } else { 0xfacc15 },
                        if is_active { 96 } else { 58 },
                        if is_active { 0xc2410c } else { 0xca8a04 },
                    );
                }
                if let Some(bbox) = show_highlight {
                    draw_highlight_box(ui, page_rect, bbox);
                }
                ui.painter.pop_clip();
            }
        } else {
            ui.desktop_label(
                canvas.inset(ui.px(16)),
                "Rendering PDF page...",
                ui.theme.text_dim,
                Align::Centre,
            );
        }

        action
    }
}

impl Default for EmbeddedPdfViewer {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_bbox(bbox: [f64; 4]) -> (f64, f64, f64, f64) {
    let [x, y, w, h] = bbox;
    if x <= 1.0 && y <= 1.0 && w <= 1.0 && h <= 1.0 {
        (x, y, w, h)
    } else {
        (x / 1000.0, y / 1000.0, w / 1000.0, h / 1000.0)
    }
}

fn draw_highlight_box(ui: &mut Ui<'_>, page_rect: Rect, bbox: [f64; 4]) {
    draw_highlight_box_styled(ui, page_rect, bbox, 0xf59e0b, 64, 0xd97706);
}

fn draw_highlight_box_styled(
    ui: &mut Ui<'_>,
    page_rect: Rect,
    bbox: [f64; 4],
    fill: u32,
    alpha: u8,
    border: u32,
) {
    let [x, y, w, h] = bbox;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let (nx, ny, nw, nh) = normalize_bbox([x, y, w, h]);
    let rx = page_rect.x + (nx * f64::from(page_rect.w)).round() as i32;
    let ry = page_rect.y + (ny * f64::from(page_rect.h)).round() as i32;
    let rw = (nw * f64::from(page_rect.w)).round().max(8.0) as i32;
    let rh = (nh * f64::from(page_rect.h)).round().max(8.0) as i32;
    let highlight = Rect::new(rx, ry, rw, rh).intersect(page_rect);
    if highlight.is_empty() {
        return;
    }
    for py in highlight.y..highlight.bottom() {
        for px in highlight.x..highlight.right() {
            ui.painter.blend(px, py, fill, alpha);
        }
    }
    ui.painter.stroke_rect(highlight, 2, border);
}

fn pdf_worker_loop(
    rx: &Receiver<WorkerCommand>,
    tx: &Sender<WorkerEvent>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
) {
    let mut open_doc: Option<(PathBuf, String, Arc<RenderSession>)> = None;
    let mut cached_text: Option<(PathBuf, String, PdfTextExtraction)> = None;

    let wake = || {
        if let Ok(slot) = waker_slot.lock()
            && let Some(waker) = slot.as_ref()
        {
            waker.wake();
        }
    };

    while let Ok(cmd) = rx.recv() {
        match cmd {
            WorkerCommand::FindText {
                source_id,
                source_sha256,
                path,
                query,
            } => {
                let result = ensure_session(&mut open_doc, &path, &source_sha256).map(|session| {
                    let extraction = match &cached_text {
                        Some((p, sha, ext)) if p == &path && sha == &source_sha256 => ext,
                        _ => {
                            let ext = extract_pdf_text_from_session(&session);
                            cached_text = Some((path.clone(), source_sha256.clone(), ext));
                            &cached_text.as_ref().expect("just set").2
                        }
                    };
                    find_matches_in_extraction(extraction, &query)
                });
                let _ = tx.send(WorkerEvent::FindCompleted {
                    source_id,
                    source_sha256,
                    path,
                    result,
                });
                wake();
            }
            mut render_cmd @ WorkerCommand::Render { .. } => {
                // Coalesce rapid zoom/page scrubs while preserving FindText commands.
                let mut deferred_find: Option<WorkerCommand> = None;
                while let Ok(newer) = rx.try_recv() {
                    match newer {
                        find @ WorkerCommand::FindText { .. } => {
                            deferred_find = Some(find);
                        }
                        newer_render @ WorkerCommand::Render {
                            prefetch: new_pref, ..
                        } => {
                            let cur_pref = matches!(
                                render_cmd,
                                WorkerCommand::Render { prefetch: true, .. }
                            );
                            if cur_pref || !new_pref {
                                render_cmd = newer_render;
                            }
                        }
                    }
                }
                if let WorkerCommand::Render {
                    generation,
                    source_id,
                    source_sha256,
                    path,
                    page_zero,
                    width_px,
                    prefetch,
                } = render_cmd
                {
                    let event = match ensure_session(&mut open_doc, &path, &source_sha256) {
                        Ok(session) => {
                            let page_count = session.page_count();
                            let page_zero = page_zero.min(page_count.saturating_sub(1));
                            let rendered = render_pdf_page(&session, page_zero, width_px);
                            session.release_idle_memory();
                            WorkerEvent::Rendered {
                                generation,
                                source_id,
                                source_sha256,
                                path,
                                page_zero,
                                page_count,
                                width_px,
                                prefetch,
                                result: rendered,
                            }
                        }
                        Err(error) => WorkerEvent::Rendered {
                            generation,
                            source_id,
                            source_sha256,
                            path,
                            page_zero,
                            page_count: 0,
                            width_px,
                            prefetch,
                            result: Err(error),
                        },
                    };
                    let _ = tx.send(event);
                    wake();
                }
                if let Some(WorkerCommand::FindText {
                    source_id,
                    source_sha256,
                    path,
                    query,
                }) = deferred_find
                {
                    let result =
                        ensure_session(&mut open_doc, &path, &source_sha256).map(|session| {
                            let extraction = match &cached_text {
                                Some((p, sha, ext)) if p == &path && sha == &source_sha256 => ext,
                                _ => {
                                    let ext = extract_pdf_text_from_session(&session);
                                    cached_text = Some((path.clone(), source_sha256.clone(), ext));
                                    &cached_text.as_ref().expect("just set").2
                                }
                            };
                            find_matches_in_extraction(extraction, &query)
                        });
                    let _ = tx.send(WorkerEvent::FindCompleted {
                        source_id,
                        source_sha256,
                        path,
                        result,
                    });
                    wake();
                }
            }
        }
    }
}

fn ensure_session(
    open_doc: &mut Option<(PathBuf, String, Arc<RenderSession>)>,
    path: &Path,
    sha256: &str,
) -> std::result::Result<Arc<RenderSession>, String> {
    if let Some((cached_path, cached_sha, session)) = open_doc
        && cached_path == path
        && cached_sha == sha256
    {
        return Ok(Arc::clone(session));
    }
    let session = RenderSession::open_path(path, None).map_err(|err| err.to_string())?;
    let arc = Arc::new(session);
    *open_doc = Some((path.to_path_buf(), sha256.to_owned(), Arc::clone(&arc)));
    Ok(arc)
}

/// Renders one PDF page into a `PreparedImage` at `target_width_px`.
pub fn render_pdf_page(
    session: &RenderSession,
    page_zero: u32,
    target_width_px: u32,
) -> std::result::Result<PreparedImage, String> {
    let geometry = session
        .page_geometry(page_zero)
        .map_err(|error| error.to_string())?;
    let aspect = (geometry.display_height() / geometry.display_width().max(1.0)).clamp(0.25, 4.0);
    let width = target_width_px.clamp(120, 2400);
    let height = ((f64::from(width) * aspect).round() as u32).clamp(120, 3600);
    let compiled = session
        .compile(page_zero)
        .map_err(|error| error.to_string())?;
    let plane = session
        .render(&compiled, &RasterProduct::rgb8(width, height))
        .map_err(|error| error.to_string())?;
    let exprim::RasterPlane::Rgb8(surface) = plane else {
        return Err("PDF renderer did not return RGB8 surface".to_owned());
    };
    let rgb = surface.as_bytes();
    let stride = surface.stride;
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for row in 0..height as usize {
        let start = row * stride;
        let end = start + width as usize * 3;
        if end > rgb.len() {
            return Err("PDF raster row out of bounds".to_owned());
        }
        for chunk in rgb[start..end].as_chunks::<3>().0 {
            let pixel = 0xff00_0000
                | (u32::from(chunk[0]) << 16)
                | (u32::from(chunk[1]) << 8)
                | u32::from(chunk[2]);
            pixels.push(pixel);
        }
    }
    let bitmap = Bitmap {
        width,
        height,
        pixels,
    };
    Ok(PreparedImage::from_bitmap(
        &bitmap,
        width,
        height,
        Fit::Stretch,
        0.0,
    ))
}

/// Unused-import guard for [`PdfMatch`] re-exports in viewer tests.
#[allow(dead_code)]
fn _match_type_check(_: &PdfMatch) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_image() -> PreparedImage {
        let bitmap = Bitmap {
            width: 1,
            height: 1,
            pixels: vec![0xff00_0000],
        };
        PreparedImage::from_bitmap(&bitmap, 1, 1, Fit::Stretch, 0.0)
    }

    fn identity(source_id: &str, sha: &str, page: u32) -> EvidenceRenderIdentity {
        EvidenceRenderIdentity {
            source_id: source_id.to_owned(),
            source_sha256: sha.to_owned(),
            page,
            render_generation: 1,
        }
    }

    #[test]
    fn is_verified_for_requires_a_matching_finished_render() {
        let mut viewer = EmbeddedPdfViewer::new();
        viewer.path = Some(PathBuf::from("/tmp/example.pdf"));
        viewer.source_id = "source-1".to_owned();
        viewer.source_sha256 = "abc".to_owned();
        viewer.page = 14;
        viewer.verified_original = true;

        assert!(!viewer.is_verified_for("source-1", "abc", 14));
        assert!(!viewer.is_verified_context());

        viewer.rendered_identity = Some(identity("source-1", "other", 14));
        assert!(!viewer.is_verified_for("source-1", "abc", 14));

        viewer.rendered_identity = Some(identity("source-1", "abc", 13));
        assert!(!viewer.is_verified_for("source-1", "abc", 14));

        viewer.rendered_identity = Some(identity("source-1", "abc", 14));
        viewer.error = Some("boom".to_owned());
        assert!(!viewer.is_verified_for("source-1", "abc", 14));

        viewer.error = None;
        assert!(viewer.is_verified_for("source-1", "abc", 14));
        assert!(viewer.is_verified_context());
    }

    #[test]
    fn changing_page_hides_the_highlight() {
        let mut viewer = EmbeddedPdfViewer::new();
        viewer.show_identified(
            "source-1",
            "abc",
            PathBuf::from("/tmp/example.pdf"),
            3,
            Some([0.1, 0.1, 0.2, 0.2]),
            true,
        );
        assert!(viewer.highlight_box.is_some());
        assert_eq!(viewer.highlight_page, Some(3));

        viewer.set_page(4);
        assert!(viewer.highlight_box.is_none());
        assert_eq!(viewer.page, 4);
    }

    #[test]
    fn cache_keying_separates_same_path_different_hash() {
        let mut viewer = EmbeddedPdfViewer::new();
        viewer.path = Some(PathBuf::from("/tmp/example.pdf"));
        viewer.source_id = "source-1".to_owned();
        viewer.source_sha256 = "hash-a".to_owned();
        viewer.insert_cache(CachedPage {
            source_id: "source-1".to_owned(),
            source_sha256: "hash-a".to_owned(),
            path: PathBuf::from("/tmp/example.pdf"),
            page: 1,
            width_px: 100,
            image: tiny_image(),
        });
        assert!(viewer.cached_image(1, 100).is_some());
        viewer.source_sha256 = "hash-b".to_owned();
        assert!(viewer.cached_image(1, 100).is_none());
    }
}
