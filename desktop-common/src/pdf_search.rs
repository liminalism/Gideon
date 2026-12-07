//! Rudimentary pure-CPU native PDF text search, folder PDF scanner,
//! geometric multi-column block clustering, and lightweight document text
//! extraction (PDF, DOCX, TXT/CSV/EML).
//!
//! Uses `exprim`'s native text layer directly—zero GPU, zero ML models, and
//! zero database requirement—so any defender can press `Ctrl+F` inside a PDF
//! or search a folder of raw PDFs on an ordinary laptop, while clearly
//! flagging scanned / image-only pages that need OCR in Evidence Intake.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use exprim::{NativeTextWord, RenderSession};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event as XmlEvent;

/// Maximum uncompressed bytes read from an XML member inside a `.docx` archive
/// (defense against decompression bombs).
const MAX_DOCX_XML_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum bytes read from a plain-text / `.eml` / `.csv` document.
const MAX_PLAIN_TEXT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum directory depth walked during ad-hoc folder PDF search.
const MAX_FOLDER_DEPTH: usize = 16;

/// Native text extracted from one PDF page.
#[derive(Debug, Clone)]
pub struct PdfPageText {
    /// One-based page number.
    pub page: u32,
    /// Whether `exprim` reported a trustworthy native text layer.
    pub has_text_layer: bool,
    /// Extracted plain text (empty when `has_text_layer` is `false`).
    pub text: String,
    /// Word bounding boxes in `[0..1000]` page coordinates.
    pub words: Vec<NativeTextWord>,
}

/// Native text extraction summary for a whole PDF.
#[derive(Debug, Clone)]
pub struct PdfTextExtraction {
    /// Total number of pages in the PDF.
    pub page_count: u32,
    /// Per-page text and word geometry.
    pub pages: Vec<PdfPageText>,
    /// One-based page numbers that lack a usable native text layer (scanned).
    pub image_only_pages: Vec<u32>,
}

/// One in-PDF text match with a normalized `[0..1]` page highlight box.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfMatch {
    /// One-based page number.
    pub page: u32,
    /// Short surrounding context snippet.
    pub snippet: String,
    /// Normalized `[x, y, w, h]` highlight box in `[0.0..1.0]` page coordinates.
    pub bbox: Option<[f64; 4]>,
}

/// Result of searching one PDF file for a query string.
#[derive(Debug, Clone)]
pub struct PdfFindResult {
    /// Query that was searched.
    pub query: String,
    /// Total pages in the PDF.
    pub page_count: u32,
    /// Every match found in reading order.
    pub matches: Vec<PdfMatch>,
    /// One-based page numbers without a native text layer (not searchable without OCR).
    pub image_only_pages: Vec<u32>,
}

/// One search hit returned by [`search_pdf_folder`].
#[derive(Debug, Clone)]
pub struct FolderPdfHit {
    /// Path to the matching PDF file.
    pub path: PathBuf,
    /// Display file name relative to the searched root (or basename).
    pub display_name: String,
    /// One-based page number.
    pub page: u32,
    /// Context snippet around the match.
    pub snippet: String,
    /// Normalized `[x, y, w, h]` highlight box on that page.
    pub bbox: Option<[f64; 4]>,
    /// Total matches in this file for the query.
    pub file_match_count: usize,
}

/// Summary of an ad-hoc folder PDF search across raw PDFs on disk.
#[derive(Debug, Clone, Default)]
pub struct FolderPdfSearchReport {
    /// Query searched.
    pub query: String,
    /// Total PDF files inspected.
    pub files_scanned: usize,
    /// Total pages inspected across all PDFs.
    pub pages_scanned: u32,
    /// Number of PDFs that contained at least one image-only (scanned) page.
    pub files_with_image_only_pages: usize,
    /// Total scanned / image-only pages that could not be searched without OCR.
    pub image_only_pages_total: u32,
    /// PDFs that failed to open (encrypted, corrupt, etc.): `(file_name, reason)`.
    pub unreadable_files: Vec<(String, String)>,
    /// Matching hits (up to `max_hits`).
    pub hits: Vec<FolderPdfHit>,
    /// Whether results were capped at `max_hits`.
    pub truncated: bool,
}

/// Text extracted from an ordinary case document (PDF, DOCX, TXT, EML, CSV).
#[derive(Debug, Clone, Default)]
pub struct DocumentTextExtraction {
    /// Extracted searchable text (empty if binary/image-only).
    pub text: String,
    /// Total PDF page count when the document is a PDF.
    pub page_count: Option<u32>,
    /// Number of image-only PDF pages lacking a native text layer.
    pub image_only_pages: u32,
    /// Whether any usable text layer was extracted.
    pub has_text: bool,
}

/// Extracts native text and word bounding boxes from every page of a PDF.
pub fn extract_pdf_text(path: &Path) -> Result<PdfTextExtraction, String> {
    let session = RenderSession::open_path(path, None)
        .map_err(|err| format!("could not open PDF {}: {err}", path.display()))?;
    Ok(extract_pdf_text_from_session(&session))
}

/// Extracts native text and word bounding boxes from an already-open [`RenderSession`].
pub fn extract_pdf_text_from_session(session: &RenderSession) -> PdfTextExtraction {
    let page_count = session.page_count();
    let mut pages = Vec::with_capacity(page_count as usize);
    let mut image_only_pages = Vec::new();
    for zero_based in 0..page_count {
        let page = zero_based + 1;
        match exprim::page_text_evidence(session, zero_based, 1000, 1000) {
            Ok(evidence) if evidence.trustworthy && !evidence.text.trim().is_empty() => {
                pages.push(PdfPageText {
                    page,
                    has_text_layer: true,
                    text: evidence.text,
                    words: evidence.words,
                });
            }
            _ => {
                image_only_pages.push(page);
                pages.push(PdfPageText {
                    page,
                    has_text_layer: false,
                    text: String::new(),
                    words: Vec::new(),
                });
            }
        }
    }
    PdfTextExtraction {
        page_count,
        pages,
        image_only_pages,
    }
}

/// Finds all case-insensitive occurrences of `query` in an already-extracted PDF.
pub fn find_matches_in_extraction(extraction: &PdfTextExtraction, query: &str) -> PdfFindResult {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return PdfFindResult {
            query: String::new(),
            page_count: extraction.page_count,
            matches: Vec::new(),
            image_only_pages: extraction.image_only_pages.clone(),
        };
    }
    let query_tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let needle_lower = trimmed.to_ascii_lowercase();
    let mut matches = Vec::new();

    for page in &extraction.pages {
        if !page.has_text_layer {
            continue;
        }
        if !page.words.is_empty() && !query_tokens.is_empty() {
            let page_hits = match_words_on_page(page.page, &page.words, &query_tokens);
            if !page_hits.is_empty() {
                matches.extend(page_hits);
                continue;
            }
        }
        // Fallback substring scan over page text (catches hyphenated/punctuated runs).
        let text_lower = page.text.to_ascii_lowercase();
        let mut search_from = 0usize;
        while let Some(rel) = text_lower[search_from..].find(&needle_lower) {
            let abs = search_from + rel;
            let snippet = build_text_snippet(&page.text, abs, needle_lower.len());
            matches.push(PdfMatch {
                page: page.page,
                snippet,
                bbox: union_word_bbox(&page.words),
            });
            search_from = abs + needle_lower.len().max(1);
            if search_from >= text_lower.len() {
                break;
            }
        }
    }

    PdfFindResult {
        query: trimmed.to_owned(),
        page_count: extraction.page_count,
        matches,
        image_only_pages: extraction.image_only_pages.clone(),
    }
}

/// Convenience helper: opens `path` and finds all case-insensitive occurrences of `query`.
pub fn find_matches_in_pdf(path: &Path, query: &str) -> Result<PdfFindResult, String> {
    let extraction = extract_pdf_text(path)?;
    Ok(find_matches_in_extraction(&extraction, query))
}

/// Searches all raw `.pdf` files under `root` (file or directory) using pure-CPU
/// native text extraction via `exprim`, flagging scanned/image-only pages.
pub fn search_pdf_folder(
    root: &Path,
    query: &str,
    max_hits: usize,
) -> Result<FolderPdfSearchReport, String> {
    let trimmed = query.trim();
    let mut report = FolderPdfSearchReport {
        query: trimmed.to_owned(),
        ..FolderPdfSearchReport::default()
    };
    if trimmed.is_empty() {
        return Ok(report);
    }
    let pdfs = collect_pdf_files(root)?;
    let cap = max_hits.max(1);

    for pdf_path in pdfs {
        let display_name = pdf_path
            .strip_prefix(root)
            .ok()
            .filter(|rel| !rel.as_os_str().is_empty())
            .map_or_else(
                || {
                    pdf_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("document.pdf")
                        .to_owned()
                },
                |rel| rel.to_string_lossy().into_owned(),
            );
        let extraction = match extract_pdf_text(&pdf_path) {
            Ok(ext) => ext,
            Err(err) => {
                report.unreadable_files.push((display_name, err));
                continue;
            }
        };
        report.files_scanned += 1;
        report.pages_scanned = report.pages_scanned.saturating_add(extraction.page_count);
        if !extraction.image_only_pages.is_empty() {
            report.files_with_image_only_pages += 1;
            report.image_only_pages_total = report
                .image_only_pages_total
                .saturating_add(extraction.image_only_pages.len() as u32);
        }
        let found = find_matches_in_extraction(&extraction, trimmed);
        let file_match_count = found.matches.len();
        for hit in found.matches {
            if report.hits.len() >= cap {
                report.truncated = true;
                break;
            }
            report.hits.push(FolderPdfHit {
                path: pdf_path.clone(),
                display_name: display_name.clone(),
                page: hit.page,
                snippet: hit.snippet,
                bbox: hit.bbox,
                file_match_count,
            });
        }
    }
    Ok(report)
}

/// Extracts searchable native text from a general case document (`.pdf`,
/// `.docx`, `.txt`, `.csv`, `.eml`, `.log`, `.md`, `.json`, `.xml`).
pub fn extract_document_text(path: &Path) -> DocumentTextExtraction {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => match extract_pdf_text(path) {
            Ok(ext_pdf) => {
                let text = ext_pdf
                    .pages
                    .iter()
                    .filter(|p| p.has_text_layer)
                    .map(|p| p.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let has_text = !text.is_empty();
                DocumentTextExtraction {
                    text,
                    page_count: Some(ext_pdf.page_count),
                    image_only_pages: ext_pdf.image_only_pages.len() as u32,
                    has_text,
                }
            }
            Err(_) => DocumentTextExtraction::default(),
        },
        "docx" => match extract_docx_text(path) {
            Ok(text) if !text.trim().is_empty() => DocumentTextExtraction {
                text,
                page_count: None,
                image_only_pages: 0,
                has_text: true,
            },
            _ => DocumentTextExtraction::default(),
        },
        "txt" | "md" | "csv" | "log" | "eml" | "json" | "xml" | "srt" | "vtt" | "rtf" => {
            match extract_plain_text(path) {
                Ok(text) if !text.trim().is_empty() => DocumentTextExtraction {
                    text,
                    page_count: None,
                    image_only_pages: 0,
                    has_text: true,
                },
                _ => DocumentTextExtraction::default(),
            }
        }
        _ => DocumentTextExtraction::default(),
    }
}

/// Pure-Rust `.docx` paragraph extractor with zip-bomb byte capping.
pub fn extract_docx_text(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("open docx: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("read docx zip: {e}"))?;
    let entry = archive
        .by_name("word/document.xml")
        .map_err(|e| format!("missing word/document.xml: {e}"))?;
    if entry.size() > MAX_DOCX_XML_BYTES {
        return Err("DOCX document.xml exceeds safety size limit".to_owned());
    }
    let mut xml = String::new();
    entry
        .take(MAX_DOCX_XML_BYTES)
        .read_to_string(&mut xml)
        .map_err(|e| format!("read docx xml: {e}"))?;
    let mut reader = XmlReader::from_str(&xml);
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(e)) if e.local_name().as_ref() == b"t" => in_text = true,
            Ok(XmlEvent::End(e)) if e.local_name().as_ref() == b"t" => in_text = false,
            Ok(XmlEvent::End(e)) if e.local_name().as_ref() == b"p" => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    paragraphs.push(trimmed.to_owned());
                }
                current.clear();
            }
            Ok(XmlEvent::Text(e)) if in_text => {
                if let Ok(decoded) = e.decode() {
                    current.push_str(&decoded);
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(err) => return Err(format!("parse docx xml: {err}")),
            _ => {}
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        paragraphs.push(trimmed.to_owned());
    }
    Ok(paragraphs.join("\n\n"))
}

/// Reads a bounded plain-text file (lossy UTF-8).
pub fn extract_plain_text(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("open text file: {e}"))?;
    let mut buf = Vec::new();
    file.take(MAX_PLAIN_TEXT_BYTES as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read text file: {e}"))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Geometric line/column/paragraph clustering over `exprim::NativeTextWord`
/// bounding boxes (`[0..1000]` coordinates).
///
/// Fixes multi-column police reports, dockets, and forms where naive `\n\n`
/// splitting scrambles reading order across columns, while staying pure-CPU
/// with zero ML dependencies.
pub fn cluster_native_words(
    page_text: &str,
    words: &[NativeTextWord],
) -> Vec<(String, Option<[f64; 4]>)> {
    let valid: Vec<&NativeTextWord> = words
        .iter()
        .filter(|w| !w.text.trim().is_empty() && w.bbox[2] > w.bbox[0] && w.bbox[3] > w.bbox[1])
        .collect();
    if valid.is_empty() {
        let raw: Vec<String> = page_text
            .split("\n\n")
            .map(|chunk| chunk.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|chunk| !chunk.is_empty())
            .collect();
        if raw.is_empty() {
            let cleaned = page_text.split_whitespace().collect::<Vec<_>>().join(" ");
            return if cleaned.is_empty() {
                Vec::new()
            } else {
                vec![(cleaned, None)]
            };
        }
        return raw.into_iter().map(|p| (p, None)).collect();
    }

    // 1. Group words into horizontal visual lines by vertical center overlap.
    #[derive(Clone)]
    struct Line<'a> {
        words: Vec<&'a NativeTextWord>,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    }

    let mut sorted = valid;
    sorted.sort_by(|a, b| {
        let ay = f32::midpoint(a.bbox[1], a.bbox[3]);
        let by = f32::midpoint(b.bbox[1], b.bbox[3]);
        ay.total_cmp(&by).then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
    });

    let mut raw_lines: Vec<Line<'_>> = Vec::new();
    for word in sorted {
        let [l, t, r, b] = word.bbox;
        let wy = f32::midpoint(t, b);
        let wh = (b - t).max(1.0);
        let target = raw_lines.iter_mut().rev().take(6).find(|line| {
            let lh = (line.bottom - line.top).max(1.0);
            let ly = f32::midpoint(line.top, line.bottom);
            let tol = wh.max(lh) * 0.6;
            (wy - ly).abs() <= tol
        });
        if let Some(line) = target {
            line.words.push(word);
            line.left = line.left.min(l);
            line.top = line.top.min(t);
            line.right = line.right.max(r);
            line.bottom = line.bottom.max(b);
        } else {
            raw_lines.push(Line {
                words: vec![word],
                left: l,
                top: t,
                right: r,
                bottom: b,
            });
        }
    }

    // 2. Split any wide horizontal gutter inside a visual line into separate
    //    column segments (detects 2-column police forms / dockets / briefs).
    let mut segments: Vec<Line<'_>> = Vec::new();
    for mut line in raw_lines {
        line.words.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        let line_h = (line.bottom - line.top).max(6.0);
        // A column gutter is significantly wider than normal inter-word spaces.
        let gutter_thresh = (line_h * 3.8).max(45.0);
        let mut current = Vec::new();
        for w in line.words {
            if let Some(prev) = current.last().copied() {
                let prev: &NativeTextWord = prev;
                if w.bbox[0] - prev.bbox[2] > gutter_thresh {
                    segments.push(make_line(current));
                    current = Vec::new();
                }
            }
            current.push(w);
        }
        if !current.is_empty() {
            segments.push(make_line(current));
        }
    }

    fn make_line<'a>(words: Vec<&'a NativeTextWord>) -> Line<'a> {
        let mut left = f32::INFINITY;
        let mut top = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for w in &words {
            left = left.min(w.bbox[0]);
            top = top.min(w.bbox[1]);
            right = right.max(w.bbox[2]);
            bottom = bottom.max(w.bbox[3]);
        }
        Line {
            words,
            left,
            top,
            right,
            bottom,
        }
    }

    // 3. Detect if the page has a genuine two-column split around the middle
    //    and order left-column segments before right-column segments within
    //    each vertical band, keeping full-width headers/footers in place.
    segments.sort_by(|a, b| {
        let a_full = (a.right - a.left) > 560.0 || (a.left < 430.0 && a.right > 570.0);
        let b_full = (b.right - b.left) > 560.0 || (b.left < 430.0 && b.right > 570.0);
        if !a_full && !b_full {
            let a_col = if a.right <= 530.0 { 0 } else { 1 };
            let b_col = if b.right <= 530.0 { 0 } else { 1 };
            if a_col != b_col {
                return a_col.cmp(&b_col);
            }
        }
        a.top
            .total_cmp(&b.top)
            .then_with(|| a.left.total_cmp(&b.left))
    });

    // 4. Merge vertically adjacent line segments in the same column into
    //    coherent paragraph blocks.
    let mut blocks: Vec<Line<'_>> = Vec::new();
    for seg in segments {
        let seg_h = (seg.bottom - seg.top).max(6.0);
        let can_merge = blocks.last().is_some_and(|prev| {
            let prev_h = (prev.bottom - prev.top).max(6.0);
            let max_gap = prev_h.max(seg_h) * 1.45;
            let v_gap = seg.top - prev.bottom;
            let horiz_overlap = prev.right.min(seg.right) - prev.left.max(seg.left);
            let aligned_left = (seg.left - prev.left).abs() <= 60.0;
            v_gap >= -4.0 && v_gap <= max_gap && (horiz_overlap > 0.0 || aligned_left)
        });
        if can_merge {
            let prev = blocks.last_mut().expect("checked");
            prev.words.extend(seg.words);
            prev.left = prev.left.min(seg.left);
            prev.top = prev.top.min(seg.top);
            prev.right = prev.right.max(seg.right);
            prev.bottom = prev.bottom.max(seg.bottom);
        } else {
            blocks.push(seg);
        }
    }

    blocks
        .into_iter()
        .filter_map(|block| {
            let text = block
                .words
                .iter()
                .map(|w| w.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if text.is_empty() {
                return None;
            }
            let bbox = [
                (f64::from(block.left) / 1000.0).clamp(0.0, 1.0),
                (f64::from(block.top) / 1000.0).clamp(0.0, 1.0),
                (f64::from(block.right - block.left) / 1000.0).clamp(0.0, 1.0),
                (f64::from(block.bottom - block.top) / 1000.0).clamp(0.0, 1.0),
            ];
            Some((text, Some(bbox)))
        })
        .collect()
}

/// Computes one normalized `[0..1]` union bounding box over `words`.
pub fn union_word_bbox(words: &[NativeTextWord]) -> Option<[f64; 4]> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for word in words {
        let [l, t, r, b] = word.bbox;
        if r <= l || b <= t {
            continue;
        }
        min_x = min_x.min(f64::from(l) / 1000.0);
        min_y = min_y.min(f64::from(t) / 1000.0);
        max_x = max_x.max(f64::from(r) / 1000.0);
        max_y = max_y.max(f64::from(b) / 1000.0);
    }
    if !min_x.is_finite() || max_x <= min_x || max_y <= min_y {
        return None;
    }
    Some([
        min_x.clamp(0.0, 1.0),
        min_y.clamp(0.0, 1.0),
        (max_x - min_x).clamp(0.0, 1.0),
        (max_y - min_y).clamp(0.0, 1.0),
    ])
}

fn match_words_on_page(
    page: u32,
    words: &[NativeTextWord],
    query_tokens: &[String],
) -> Vec<PdfMatch> {
    let lowered: Vec<String> = words
        .iter()
        .map(|w| w.text.to_ascii_lowercase())
        .collect();
    let n = query_tokens.len();
    if words.len() < n {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut idx = 0usize;
    while idx + n <= words.len() {
        let matched = if n == 1 {
            lowered[idx].contains(&query_tokens[0])
        } else {
            query_tokens.iter().enumerate().all(|(offset, tok)| {
                let candidate = lowered[idx + offset]
                    .trim_matches(|c: char| !c.is_alphanumeric());
                let target = tok.trim_matches(|c: char| !c.is_alphanumeric());
                if target.is_empty() {
                    lowered[idx + offset].contains(tok)
                } else if offset == 0 {
                    candidate.ends_with(target) || candidate.contains(target)
                } else if offset + 1 == n {
                    candidate.starts_with(target) || candidate.contains(target)
                } else {
                    candidate == target
                }
            })
        };
        if matched {
            let start = idx.saturating_sub(6);
            let end = (idx + n + 8).min(words.len());
            let snippet = words[start..end]
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let bbox = union_word_bbox(&words[idx..idx + n]);
            out.push(PdfMatch {
                page,
                snippet,
                bbox,
            });
            idx += n;
        } else {
            idx += 1;
        }
    }
    out
}

fn build_text_snippet(text: &str, match_start: usize, match_len: usize) -> String {
    let mut start = match_start.saturating_sub(48);
    while start > 0 && !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (match_start + match_len + 64).min(text.len());
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect_pdf_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    if root.is_file() {
        return Ok(if is_pdf_path(root) {
            vec![root.to_path_buf()]
        } else {
            Vec::new()
        });
    }
    if !root.is_dir() {
        return Err(format!("path `{}` does not exist", root.display()));
    }
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_FOLDER_DEPTH {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.file_type() else {
                continue;
            };
            // Skip symlinks to avoid traversal loops or escaping the chosen folder.
            if meta.is_symlink() {
                continue;
            }
            let path = entry.path();
            if meta.is_dir() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && name.starts_with('.')
                {
                    continue;
                }
                stack.push((path, depth + 1));
            } else if meta.is_file() && is_pdf_path(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, l: f32, t: f32, r: f32, b: f32) -> NativeTextWord {
        NativeTextWord {
            text: text.to_owned(),
            bbox: [l, t, r, b],
        }
    }

    /// Writes a minimal valid 1-page PDF with native Helvetica text for testing.
    fn write_minimal_text_pdf(path: &Path, line: &str) {
        let escaped = line
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)");
        let stream = format!("BT /F1 12 Tf 72 720 Td ({escaped}) Tj ET\n");
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        let objs = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".to_owned(),
            "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_owned(),
            format!(
                "5 0 obj\n<< /Length {} >>\nstream\n{stream}endstream\nendobj\n",
                stream.len()
            ),
        ];
        for obj in &objs {
            offsets.push(pdf.len());
            pdf.push_str(obj);
        }
        let xref = pdf.len();
        pdf.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1));
        for off in offsets {
            pdf.push_str(&format!("{off:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        ));
        std::fs::write(path, pdf).expect("write pdf");
    }

    /// Writes a minimal valid 1-page PDF with NO text layer (simulates a scan).
    fn write_minimal_blank_pdf(path: &Path) {
        let stream = "0 0 612 792 re S\n";
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        let objs = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>\nendobj\n".to_owned(),
            format!(
                "4 0 obj\n<< /Length {} >>\nstream\n{stream}endstream\nendobj\n",
                stream.len()
            ),
        ];
        for obj in &objs {
            offsets.push(pdf.len());
            pdf.push_str(obj);
        }
        let xref = pdf.len();
        pdf.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1));
        for off in offsets {
            pdf.push_str(&format!("{off:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        ));
        std::fs::write(path, pdf).expect("write blank pdf");
    }

    #[test]
    fn geometric_clustering_preserves_two_column_reading_order() {
        let words = vec![
            word("Left", 60.0, 100.0, 120.0, 118.0),
            word("one", 130.0, 100.0, 180.0, 118.0),
            word("Right", 560.0, 100.0, 620.0, 118.0),
            word("one", 630.0, 100.0, 680.0, 118.0),
            word("Left", 60.0, 124.0, 120.0, 142.0),
            word("two", 130.0, 124.0, 180.0, 142.0),
            word("Right", 560.0, 124.0, 620.0, 142.0),
            word("two", 630.0, 124.0, 680.0, 142.0),
        ];
        let blocks = cluster_native_words("", &words);
        assert_eq!(blocks.len(), 2, "expected 2 column blocks: {blocks:#?}");
        assert_eq!(blocks[0].0, "Left one Left two");
        assert_eq!(blocks[1].0, "Right one Right two");
        assert!(blocks[0].1.is_some());
        assert!(blocks[1].1.is_some());
    }

    #[test]
    fn pdf_find_and_folder_search_find_text_and_flag_image_only_pages() {
        let dir = tempfile::tempdir().expect("tempdir");
        let report_pdf = dir.path().join("incident_report.pdf");
        let scan_pdf = dir.path().join("scanned_receipt.pdf");
        write_minimal_text_pdf(
            &report_pdf,
            "Officer Ramirez observed the vehicle stopped at Elm Street.",
        );
        write_minimal_blank_pdf(&scan_pdf);

        let single = find_matches_in_pdf(&report_pdf, "Elm Street").expect("find in pdf");
        assert_eq!(single.page_count, 1);
        assert!(single.image_only_pages.is_empty());
        assert_eq!(single.matches.len(), 1);
        assert_eq!(single.matches[0].page, 1);
        assert!(single.matches[0].bbox.is_some());

        let folder = search_pdf_folder(dir.path(), "Ramirez", 50).expect("folder search");
        assert_eq!(folder.files_scanned, 2);
        assert_eq!(folder.files_with_image_only_pages, 1);
        assert_eq!(folder.image_only_pages_total, 1);
        assert_eq!(folder.hits.len(), 1);
        assert_eq!(folder.hits[0].display_name, "incident_report.pdf");
        assert_eq!(folder.hits[0].page, 1);
    }
}
