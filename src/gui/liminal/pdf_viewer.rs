//! Embedded pure-CPU PDF viewer powered by `exprim` and `liminalkit-raster`.
//!
//! Renders pages asynchronously on a single background worker thread into a
//! bounded 4-page [`PreparedImage`] cache (~16–24 MB ceiling) and wakes the
//! `liminalkit` window only when a page finishes rasterizing. Locator bounding
//! boxes (`[x, y, w, h]`) are painted directly over the rendered page so a
//! defender can visually verify any extracted passage against the original
//! without spawning a browser or `WebView`.
//!
//! Every request, cached raster, and open [`RenderSession`] is keyed by the
//! original's identity `(source_id, source_sha256, path)`: if a file at the same
//! path is replaced with different bytes, the worker drops its session and no
//! stale raster can be served for the new original.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::theme::DesktopLabels as _;
use exprim::{RasterProduct, RenderSession};
use liminalkit::prelude::*;
use liminalkit::raster::{Bitmap, Fit, PreparedImage};
use liminalkit::windowing::Waker;

/// Maximum cached page rasters retained in memory.
const MAX_CACHED_PAGES: usize = 4;
/// Maximum number of adjacent-page prefetches remembered per page turn.
const MAX_PREFETCH_KEYS: usize = 8;

/// Identity of one successfully rasterized page.
///
/// A raster only counts as evidence for the page it was rendered from: the
/// source, the exact original bytes (SHA-256), the page, and the render
/// generation that produced it.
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

/// Key uniquely identifying one render request or cached raster.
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
}

struct CachedPage {
    source_id: String,
    source_sha256: String,
    path: PathBuf,
    page: u32,
    width_px: u32,
    image: PreparedImage,
}

struct WorkerCommand {
    generation: u64,
    source_id: String,
    source_sha256: String,
    path: PathBuf,
    page_zero: u32,
    width_px: u32,
    prefetch: bool,
}

struct WorkerEvent {
    generation: u64,
    source_id: String,
    source_sha256: String,
    path: PathBuf,
    page_zero: u32,
    page_count: u32,
    width_px: u32,
    prefetch: bool,
    result: std::result::Result<PreparedImage, String>,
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
    /// Creates a new viewer with its dedicated background CPU render thread.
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
        }
    }

    /// Attaches the window waker so finished PDF rasters redraw immediately.
    pub fn attach_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    /// Points the viewer at a PDF file without a known original hash.
    ///
    /// Kept for callers that only have a path (pinned-folder browser and the
    /// enrichment sweep); hash-aware callers use [`Self::show_identified`].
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
        } else if !same_page {
            self.scroll_x = 0;
            self.scroll_y = 0;
            // Navigating away hides the old page's locator box; the passage is
            // re-selected (and the box restored) only by selecting it again.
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
    }

    /// Currently loaded PDF path, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Currently selected one-based page number.
    pub const fn page(&self) -> u32 {
        self.page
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

    /// Drains finished worker rasters into the bounded LRU cache.
    pub fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            if self.path.as_ref() != Some(&event.path)
                || self.source_id != event.source_id
                || self.source_sha256 != event.source_sha256
            {
                continue;
            }
            if !event.prefetch {
                if event.page_count > 0 {
                    self.page_count = event.page_count;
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
                    key.path == event.path
                        && key.page == event.page_zero + 1
                        && key.width_px == event.width_px
                }) {
                    self.in_flight = None;
                }
            }
            let is_current_main = !event.prefetch
                && event.page_zero + 1 == self.page
                && event.source_sha256 == self.source_sha256;
            match event.result {
                Ok(image) => {
                    if is_current_main {
                        self.error = None;
                        self.rendered_identity = Some(EvidenceRenderIdentity {
                            source_id: event.source_id.clone(),
                            source_sha256: event.source_sha256.clone(),
                            page: event.page_zero + 1,
                            render_generation: event.generation,
                        });
                    }
                    self.insert_cache(CachedPage {
                        source_id: event.source_id,
                        source_sha256: event.source_sha256,
                        path: event.path,
                        page: event.page_zero + 1,
                        width_px: event.width_px,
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
            // Any event for this original resets the single prefetch slot so a
            // dropped/coalesced prefetch can never wedge future prefetches.
            self.prefetch_keys.clear();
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
        let _ = self.tx.send(WorkerCommand {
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

    /// Draws the PDF toolbar and rendered page canvas inside `area`.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect) -> PdfViewerAction {
        self.poll();

        let gap = ui.px(6);
        let toolbar_h = ui.px(56);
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
        let rows = vstack(
            toolbar.inset(ui.px(3)),
            ui.px(3),
            &[Length::Px(ui.px(24)), Length::Px(ui.px(24))],
        );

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

        // Row 2: copy text, open at page, verification badge.
        let row2 = hstack(
            rows[1],
            gap,
            &[
                Length::Px(ui.px(52)),
                Length::Px(ui.px(104)),
                Length::FILL,
            ],
        );
        if ui.button(row2[0], "Copy") && self.path.is_some() {
            action = PdfViewerAction::CopyPageText;
        }
        if ui.button(row2[1], "External @ page") && self.path.is_some() {
            action = PdfViewerAction::OpenExternalAtPage(self.page);
        }
        let badge_text = if self.is_verified_context() {
            "Original verified"
        } else if self.verified_original {
            "Awaiting render"
        } else {
            "Path unverified"
        };
        let badge_colour = if self.is_verified_context() {
            0x166534
        } else if self.verified_original {
            0x92400e
        } else {
            0x9a3412
        };
        ui.desktop_label(row2[2], badge_text, badge_colour, Align::Right);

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
                0x991b1b,
                Align::Left,
            );
            return action;
        }

        let pad = ui.px(12);
        let avail_w = (viewport.w - pad * 2).max(120) as u32;
        let target_w = if self.fit_width {
            // Quantize to 16px buckets so window dragging doesn't thrash renders.
            (avail_w / 16).max(8) * 16
        } else {
            ((u32::from(self.zoom_percent) * 850) / 100).clamp(240, 2400)
        };

        self.request_render(self.page, target_w, false);
        // Opportunistic prefetch of the neighbouring pages once the current
        // page has a request in flight.
        if self.page < self.page_count || self.page_count == 0 {
            self.request_render(self.page + 1, target_w, true);
        }
        if self.page > 1 {
            self.request_render(self.page - 1, target_w, true);
        }

        let (wheel_x, wheel_y) = ui.input.take_scroll(viewport);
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
            let max_scroll_y = (img_h + pad * 2 - viewport.h).max(0);
            let max_scroll_x = (img_w + pad * 2 - viewport.w).max(0);
            // Centre a fresh highlight once the rendered dimensions are known.
            if !self.highlight_centered
                && let Some(bbox) = self.highlight_box
                && self.highlight_page == Some(self.page)
            {
                let (nx, ny, nw, nh) = normalize_bbox(bbox);
                let centre_y = pad + ((ny + nh / 2.0) * f64::from(img_h)) as i32;
                let centre_x = pad + ((nx + nw / 2.0) * f64::from(img_w)) as i32;
                self.scroll_y = (centre_y - viewport.h / 2).clamp(0, max_scroll_y);
                if img_w + pad * 2 > viewport.w {
                    self.scroll_x = (centre_x - viewport.w / 2).clamp(0, max_scroll_x);
                }
                self.highlight_centered = true;
            }
            self.scroll_y = self.scroll_y.clamp(0, max_scroll_y);
            self.scroll_x = self.scroll_x.clamp(0, max_scroll_x);
            let draw_x = if img_w + pad * 2 <= viewport.w {
                viewport.x + (viewport.w - img_w) / 2
            } else {
                viewport.x + pad - self.scroll_x
            };
            let draw_y = viewport.y + pad - self.scroll_y;
            let show_highlight =
                if self.highlight_page.is_none() || self.highlight_page == Some(self.page) {
                    self.highlight_box
                } else {
                    None
                };

            if let Some(image) = self.cached_image(self.page, target_w) {
                ui.painter.push_clip(viewport);
                let page_rect = Rect::new(draw_x, draw_y, img_w, img_h);
                ui.painter.stroke_rect(
                    Rect::new(draw_x - 1, draw_y - 1, img_w + 2, img_h + 2),
                    1,
                    0xb8b6af,
                );
                ui.painter.draw_image(image, draw_x, draw_y);
                if let Some(bbox) = show_highlight {
                    draw_highlight_box(ui, page_rect, bbox);
                }
                ui.painter.pop_clip();
            }
        } else {
            ui.desktop_label(
                viewport.inset(ui.px(16)),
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
    let [x, y, w, h] = bbox;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // Support normalized [0..1] boxes (emitted by exprim fast-path intake and
    // adapters) directly against the rendered page rectangle.
    let (nx, ny, nw, nh) = normalize_bbox([x, y, w, h]);
    let rx = page_rect.x + (nx * f64::from(page_rect.w)).round() as i32;
    let ry = page_rect.y + (ny * f64::from(page_rect.h)).round() as i32;
    let rw = (nw * f64::from(page_rect.w)).round().max(8.0) as i32;
    let rh = (nh * f64::from(page_rect.h)).round().max(8.0) as i32;
    let highlight = Rect::new(rx, ry, rw, rh).intersect(page_rect);
    if highlight.is_empty() {
        return;
    }
    // Translucent warm amber fill + crisp border over the cited passage.
    for py in highlight.y..highlight.bottom() {
        for px in highlight.x..highlight.right() {
            ui.painter.blend(px, py, 0xf59e0b, 64);
        }
    }
    ui.painter.stroke_rect(highlight, 2, 0xd97706);
}

fn pdf_worker_loop(
    rx: &Receiver<WorkerCommand>,
    tx: &Sender<WorkerEvent>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
) {
    // The session is keyed by both path and hash: a file replaced in place with
    // different bytes forces a fresh session instead of stale cached rasters.
    let mut open_doc: Option<(PathBuf, String, Arc<RenderSession>)> = None;

    while let Ok(mut cmd) = rx.recv() {
        // Coalesce rapid zoom/page scrubs to the latest requested page, but keep
        // a foreground request ahead of any queued prefetch.
        while let Ok(newer) = rx.try_recv() {
            let replace = match (cmd.prefetch, newer.prefetch) {
                (true, _) | (false, false) => true,
                (false, true) => false,
            };
            if replace {
                cmd = newer;
            }
        }
        let session = match &open_doc {
            Some((path, sha, session)) if path == &cmd.path && sha == &cmd.source_sha256 => {
                Ok(Arc::clone(session))
            }
            _ => match RenderSession::open_path(&cmd.path, None) {
                Ok(session) => {
                    let arc = Arc::new(session);
                    open_doc = Some((cmd.path.clone(), cmd.source_sha256.clone(), Arc::clone(&arc)));
                    Ok(arc)
                }
                Err(error) => Err(error.to_string()),
            },
        };

        let event = match session {
            Ok(session) => {
                let page_count = session.page_count();
                let page_zero = cmd.page_zero.min(page_count.saturating_sub(1));
                let rendered = render_pdf_page(&session, page_zero, cmd.width_px);
                session.release_idle_memory();
                WorkerEvent {
                    generation: cmd.generation,
                    source_id: cmd.source_id,
                    source_sha256: cmd.source_sha256,
                    path: cmd.path,
                    page_zero,
                    page_count,
                    width_px: cmd.width_px,
                    prefetch: cmd.prefetch,
                    result: rendered,
                }
            }
            Err(error) => WorkerEvent {
                generation: cmd.generation,
                source_id: cmd.source_id,
                source_sha256: cmd.source_sha256,
                path: cmd.path,
                page_zero: cmd.page_zero,
                page_count: 0,
                width_px: cmd.width_px,
                prefetch: cmd.prefetch,
                result: Err(error),
            },
        };

        let _ = tx.send(event);
        if let Ok(slot) = waker_slot.lock()
            && let Some(waker) = slot.as_ref()
        {
            waker.wake();
        }
    }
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

        // Nothing rendered yet.
        assert!(!viewer.is_verified_for("source-1", "abc", 14));
        assert!(!viewer.is_verified_context());

        // Rendered identity for a different hash.
        viewer.rendered_identity = Some(identity("source-1", "other", 14));
        assert!(!viewer.is_verified_for("source-1", "abc", 14));

        // Rendered identity for a different page.
        viewer.rendered_identity = Some(identity("source-1", "abc", 13));
        assert!(!viewer.is_verified_for("source-1", "abc", 14));

        // Matching identity but an error is recorded.
        viewer.rendered_identity = Some(identity("source-1", "abc", 14));
        viewer.error = Some("boom".to_owned());
        assert!(!viewer.is_verified_for("source-1", "abc", 14));

        // Matching identity, no error, verified original.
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

        // Re-selecting the passage restores the box on its own page.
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

        // The same path with different bytes must not serve the old raster.
        viewer.source_sha256 = "hash-b".to_owned();
        assert!(viewer.cached_image(1, 100).is_none());
    }
}
