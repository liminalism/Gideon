//! Embedded pure-CPU PDF viewer powered by `exprim` and `liminalkit-raster`.
//!
//! Renders pages asynchronously on a single background worker thread into a
//! bounded 4-page [`PreparedImage`] cache (~16–24 MB ceiling) and wakes the
//! `liminalkit` window only when a page finishes rasterizing. Locator bounding
//! boxes (`[x, y, w, h]`) are painted directly over the rendered page so a
//! defender can visually verify any extracted passage against the original
//! without spawning a browser or `WebView`.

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

/// Embedded PDF document viewer state owned by the screen.
pub struct EmbeddedPdfViewer {
    tx: Sender<WorkerCommand>,
    rx: Receiver<WorkerEvent>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    path: Option<PathBuf>,
    page: u32,
    page_count: u32,
    zoom_percent: u16,
    fit_width: bool,
    scroll_y: i32,
    highlight_box: Option<[f64; 4]>,
    verified_original: bool,
    generation: u64,
    in_flight: Option<(PathBuf, u32, u32)>,
    cache: VecDeque<CachedPage>,
    error: Option<String>,
}

struct CachedPage {
    path: PathBuf,
    page: u32,
    width_px: u32,
    image: PreparedImage,
}

struct WorkerCommand {
    generation: u64,
    path: PathBuf,
    page_zero: u32,
    width_px: u32,
}

struct WorkerEvent {
    generation: u64,
    path: PathBuf,
    page_zero: u32,
    page_count: u32,
    width_px: u32,
    result: std::result::Result<PreparedImage, String>,
}

/// Action requested by the viewer toolbar during a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfViewerAction {
    /// No external action needed.
    None,
    /// Open the original file in the operating system's default viewer.
    OpenExternal,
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
            page: 1,
            page_count: 0,
            zoom_percent: 100,
            fit_width: true,
            scroll_y: 0,
            highlight_box: None,
            verified_original: false,
            generation: 0,
            in_flight: None,
            cache: VecDeque::with_capacity(MAX_CACHED_PAGES),
            error: None,
        }
    }

    /// Attaches the window waker so finished PDF rasters redraw immediately.
    pub fn attach_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    /// Points the viewer at a PDF file, 1-indexed page, and optional highlight
    /// box (`[x, y, w, h]` in normalized `[0..1]` page space).
    pub fn show(
        &mut self,
        path: PathBuf,
        page_one_based: u32,
        highlight_box: Option<[f64; 4]>,
        verified_original: bool,
    ) {
        let page = page_one_based.max(1);
        let same_doc = self.path.as_ref() == Some(&path);
        let same_page = same_doc && self.page == page;
        self.path = Some(path);
        self.page = page;
        self.highlight_box = highlight_box;
        self.verified_original = verified_original;
        self.error = None;
        if !same_doc {
            self.page_count = 0;
            self.scroll_y = 0;
            self.in_flight = None;
        } else if !same_page {
            self.scroll_y = 0;
        }
    }

    /// Clears the viewer when a non-PDF or missing source is selected.
    pub fn clear(&mut self) {
        self.path = None;
        self.page = 1;
        self.page_count = 0;
        self.highlight_box = None;
        self.verified_original = false;
        self.scroll_y = 0;
        self.in_flight = None;
        self.error = None;
    }

    /// Currently loaded PDF path, if any.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Whether a hash-verified original is currently visible in this viewer.
    pub const fn is_verified_context(&self) -> bool {
        self.path.is_some() && self.verified_original && self.error.is_none()
    }

    /// Drains finished worker rasters into the bounded LRU cache.
    pub fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            if self.path.as_ref() != Some(&event.path) {
                continue;
            }
            if event.page_count > 0 {
                self.page_count = event.page_count;
                self.page = self.page.clamp(1, self.page_count);
            }
            if self.in_flight.as_ref()
                == Some(&(event.path.clone(), event.page_zero + 1, event.width_px))
            {
                self.in_flight = None;
            }
            match event.result {
                Ok(image) => {
                    self.error = None;
                    self.insert_cache(CachedPage {
                        path: event.path,
                        page: event.page_zero + 1,
                        width_px: event.width_px,
                        image,
                    });
                }
                Err(message) if event.generation == self.generation => {
                    self.error = Some(message);
                }
                Err(_) => {}
            }
        }
    }

    fn insert_cache(&mut self, entry: CachedPage) {
        self.cache.retain(|item| {
            !(item.path == entry.path && item.page == entry.page && item.width_px == entry.width_px)
        });
        while self.cache.len() >= MAX_CACHED_PAGES {
            self.cache.pop_front();
        }
        self.cache.push_back(entry);
    }

    fn cached_image(&self, path: &Path, page: u32, width_px: u32) -> Option<&PreparedImage> {
        self.cache
            .iter()
            .rev()
            .find(|item| item.path == path && item.page == page && item.width_px == width_px)
            .map(|item| &item.image)
            .or_else(|| {
                self.cache
                    .iter()
                    .rev()
                    .find(|item| item.path == path && item.page == page)
                    .map(|item| &item.image)
            })
    }

    fn request_render(&mut self, path: &Path, page: u32, width_px: u32) {
        let key = (path.to_path_buf(), page, width_px);
        let exact_cached = self
            .cache
            .iter()
            .any(|item| item.path == path && item.page == page && item.width_px == width_px);
        if exact_cached || self.in_flight.as_ref() == Some(&key) {
            return;
        }
        self.generation = self.generation.saturating_add(1);
        self.in_flight = Some(key);
        let _ = self.tx.send(WorkerCommand {
            generation: self.generation,
            path: path.to_path_buf(),
            page_zero: page.saturating_sub(1),
            width_px,
        });
    }

    /// Draws the PDF toolbar and rendered page canvas inside `area`.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect) -> PdfViewerAction {
        self.poll();

        let gap = ui.px(6);
        let toolbar_h = ui.px(32);
        let (toolbar, viewport) = area.split_top(toolbar_h);
        ui.painter.fill_rect(toolbar, ui.theme.panel);
        ui.painter.horizontal_rule(
            toolbar.x,
            toolbar.bottom() - 1,
            toolbar.w,
            ui.theme.panel_edge,
        );

        let mut action = PdfViewerAction::None;
        let btn_w = ui.px(52);
        let small_w = ui.px(28);
        let cols = hstack(
            toolbar.inset(ui.px(3)),
            gap,
            &[
                Length::Px(btn_w),
                Length::Px(ui.px(88)),
                Length::Px(btn_w),
                Length::Px(small_w),
                Length::Px(ui.px(44)),
                Length::Px(small_w),
                Length::Px(ui.px(42)),
                Length::FILL,
                Length::Px(ui.px(84)),
            ],
        );

        if ui.button(cols[0], "Prev") && self.page > 1 {
            self.page -= 1;
            self.scroll_y = 0;
        }
        let page_label = if self.page_count > 0 {
            format!("{} / {}", self.page, self.page_count)
        } else {
            format!("Page {}", self.page)
        };
        ui.desktop_label(cols[1], &page_label, ui.theme.text, Align::Centre);
        if ui.button(cols[2], "Next") && (self.page_count == 0 || self.page < self.page_count) {
            self.page += 1;
            self.scroll_y = 0;
        }
        if ui.button(cols[3], "-") {
            self.fit_width = false;
            self.zoom_percent = self.zoom_percent.saturating_sub(15).max(50);
        }
        let zoom_label = if self.fit_width {
            "Fit".to_owned()
        } else {
            format!("{}%", self.zoom_percent)
        };
        ui.desktop_label(cols[4], &zoom_label, ui.theme.text_dim, Align::Centre);
        if ui.button(cols[5], "+") {
            self.fit_width = false;
            self.zoom_percent = (self.zoom_percent + 15).min(250);
        }
        if ui.button(cols[6], "Fit") {
            self.fit_width = true;
            self.zoom_percent = 100;
            self.scroll_y = 0;
        }

        let badge_text = if self.verified_original {
            "Original verified"
        } else {
            "Path unverified"
        };
        let badge_colour = if self.verified_original {
            0x166534
        } else {
            0x9a3412
        };
        ui.desktop_label(cols[7], badge_text, badge_colour, Align::Right);
        if ui.button(cols[8], "External") && self.path.is_some() {
            action = PdfViewerAction::OpenExternal;
        }

        // Viewport background
        ui.painter.fill_rect(viewport, 0xe8e7e2);
        let Some(path) = self.path.clone() else {
            ui.desktop_label(
                viewport.inset(ui.px(16)),
                "No PDF selected",
                ui.theme.text_dim,
                Align::Centre,
            );
            return action;
        };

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

        self.request_render(&path, self.page, target_w);

        let (_, wheel_y) = ui.input.take_scroll(viewport);
        if wheel_y != 0.0 {
            self.scroll_y = (self.scroll_y - (wheel_y * 48.0) as i32).max(0);
        }

        let cached_dims = self
            .cached_image(&path, self.page, target_w)
            .map(|img| (img.width() as i32, img.height() as i32));
        if let Some((img_w, img_h)) = cached_dims {
            let max_scroll = (img_h + pad * 2 - viewport.h).max(0);
            self.scroll_y = self.scroll_y.clamp(0, max_scroll);
            let draw_x = viewport.x + ((viewport.w - img_w) / 2).max(pad);
            let draw_y = viewport.y + pad - self.scroll_y;
            let highlight_box = self.highlight_box;

            if let Some(image) = self.cached_image(&path, self.page, target_w) {
                ui.painter.push_clip(viewport);
                let page_rect = Rect::new(draw_x, draw_y, img_w, img_h);
                ui.painter.stroke_rect(
                    Rect::new(draw_x - 1, draw_y - 1, img_w + 2, img_h + 2),
                    1,
                    0xb8b6af,
                );
                ui.painter.draw_image(image, draw_x, draw_y);
                if let Some(bbox) = highlight_box {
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

fn draw_highlight_box(ui: &mut Ui<'_>, page_rect: Rect, bbox: [f64; 4]) {
    let [x, y, w, h] = bbox;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // Support normalized [0..1] boxes (emitted by exprim fast-path intake and
    // adapters) directly against the rendered page rectangle.
    let (nx, ny, nw, nh) = if x <= 1.0 && y <= 1.0 && w <= 1.0 && h <= 1.0 {
        (x, y, w, h)
    } else {
        // Fallback for 0..1000 normalized boxes.
        (x / 1000.0, y / 1000.0, w / 1000.0, h / 1000.0)
    };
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
    let mut open_doc: Option<(PathBuf, Arc<RenderSession>)> = None;

    while let Ok(mut cmd) = rx.recv() {
        // Coalesce rapid zoom/page scrubs to the latest requested page.
        while let Ok(newer) = rx.try_recv() {
            cmd = newer;
        }
        let session = match &open_doc {
            Some((path, session)) if path == &cmd.path => Ok(Arc::clone(session)),
            _ => match RenderSession::open_path(&cmd.path, None) {
                Ok(session) => {
                    let arc = Arc::new(session);
                    open_doc = Some((cmd.path.clone(), Arc::clone(&arc)));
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
                    path: cmd.path,
                    page_zero,
                    page_count,
                    width_px: cmd.width_px,
                    result: rendered,
                }
            }
            Err(error) => WorkerEvent {
                generation: cmd.generation,
                path: cmd.path,
                page_zero: cmd.page_zero,
                page_count: 0,
                width_px: cmd.width_px,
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
