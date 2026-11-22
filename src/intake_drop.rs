//! Folder-first discovery intake and zero-GPU fast-path PDF text extraction.
//!
//! Public defenders receive discovery as mixed folders or batches of PDFs,
//! bodycam MP4s, and 911 audio recordings. This module turns one dropped set
//! of paths into a classified [`DiscoveryDropPlan`] and ingests every original
//! immediately:
//!
//! - When `gui-liminal` (and therefore `exprim`) is compiled in, PDFs with a
//!   trustworthy native text layer are extracted on the CPU in under a second
//!   and imported as `suggested` (`machine_generated = true`) passages with
//!   exact page locators and normalized bounding boxes, plus a hash-verified
//!   `source_locations` record.
//! - Scanned PDFs, audio, and video are still registered immediately as
//!   hash-verified browsable originals when no `TensorRT` broker is reachable, so
//!   a defender can read and play them right away and run OCR/ASR later.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    CaseId, ContentKind, Error, ExtractionProvenance, NormalizedBatch, NormalizedContent,
    NormalizedSegment, NormalizedSource, Result, ReviewState, SourceKind, Store, TemporalRelation,
};

/// Broad modality detected from an original's file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DropModality {
    /// PDF document.
    Document,
    /// Audio recording.
    Audio,
    /// Video recording.
    Video,
    /// Recognized as a file on disk, but outside the three intake modalities.
    Unsupported,
}

impl DropModality {
    /// Classifies one file path by its extension (case-insensitive).
    pub fn from_path(path: &Path) -> Self {
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("pdf") => Self::Document,
            Some("wav" | "mp3" | "m4a" | "flac" | "ogg" | "opus" | "aac") => Self::Audio,
            Some("mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v") => Self::Video,
            _ => Self::Unsupported,
        }
    }

    /// Corresponding kernel [`SourceKind`].
    pub const fn source_kind(self) -> SourceKind {
        match self {
            Self::Document => SourceKind::Document,
            Self::Audio => SourceKind::Audio,
            Self::Video => SourceKind::Video,
            Self::Unsupported => SourceKind::Other,
        }
    }

    /// Default MIME media type for an original of this modality.
    pub fn media_type(self, path: &Path) -> &'static str {
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        match (self, ext.as_deref()) {
            (Self::Document, _) => "application/pdf",
            (Self::Audio, Some("wav")) => "audio/wav",
            (Self::Audio, Some("mp3")) => "audio/mpeg",
            (Self::Audio, Some("m4a" | "aac")) => "audio/mp4",
            (Self::Audio, Some("flac")) => "audio/flac",
            (Self::Audio, Some("ogg" | "opus")) => "audio/ogg",
            (Self::Audio, _) => "audio/octet-stream",
            (Self::Video, Some("mp4" | "m4v")) => "video/mp4",
            (Self::Video, Some("mov")) => "video/quicktime",
            (Self::Video, Some("mkv")) => "video/x-matroska",
            (Self::Video, Some("webm")) => "video/webm",
            (Self::Video, Some("avi")) => "video/x-msvideo",
            (Self::Video, _) => "video/octet-stream",
            (Self::Unsupported, _) => "application/octet-stream",
        }
    }
}

/// One discovered file inside a dropped folder or multi-file selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScannedDropFile {
    /// Absolute or user-supplied path to the untouched original.
    pub path: PathBuf,
    /// Display name derived from the filename.
    pub logical_name: String,
    /// Detected modality.
    pub modality: DropModality,
    /// Byte length on disk.
    pub byte_length: u64,
}

/// Classified summary of one drag-and-drop or folder-picker batch before intake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiscoveryDropPlan {
    /// Suggested production label derived from the dropped folder/file and date.
    pub suggested_production_label: String,
    /// Supported originals ready for intake, sorted deterministically by path.
    pub files: Vec<ScannedDropFile>,
    /// Files skipped because they are empty or outside the supported modalities.
    pub skipped: Vec<PathBuf>,
}

impl DiscoveryDropPlan {
    /// Counts `(documents, audio, video)` in [`Self::files`].
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut docs = 0;
        let mut audio = 0;
        let mut video = 0;
        for file in &self.files {
            match file.modality {
                DropModality::Document => docs += 1,
                DropModality::Audio => audio += 1,
                DropModality::Video => video += 1,
                DropModality::Unsupported => {}
            }
        }
        (docs, audio, video)
    }
}

/// Per-file outcome of fast-path drop intake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropFileReport {
    /// Registered source identifier when imported.
    pub source_id: Option<String>,
    /// File name.
    pub logical_name: String,
    /// Detected modality.
    pub modality: DropModality,
    /// Number of passages extracted immediately without GPU.
    pub extracted_passages: usize,
    /// Whether this original still wants background OCR/ASR/video indexing.
    pub needs_adapter_processing: bool,
    /// Short human-readable summary for the arrival card.
    pub note: String,
}

/// Aggregate result of ingesting a [`DiscoveryDropPlan`] into one production.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DropIntakeOutcome {
    /// Production identifier that received the originals.
    pub production_id: String,
    /// Production display label.
    pub production_label: String,
    /// Count of originals registered immediately with native text extracted.
    pub native_text_pdfs: usize,
    /// Count of originals registered as browsable files awaiting OCR/ASR/video.
    pub browsable_originals: usize,
    /// Total passages imported immediately.
    pub extracted_passages: usize,
    /// Per-file details.
    pub files: Vec<DropFileReport>,
}

/// Deterministic summary of what one discovery production currently holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProductionArrivalSummary {
    /// Production identifier.
    pub production_id: String,
    /// Production display label.
    pub label: String,
    /// Number of document sources in this production.
    pub documents: u32,
    /// Number of audio sources in this production.
    pub audio: u32,
    /// Number of video sources in this production.
    pub video: u32,
    /// Number of other sources in this production.
    pub other: u32,
    /// Total extracted passages across this production.
    pub passages: u32,
    /// Passages still awaiting human review (`unreviewed` or `suggested`).
    pub unreviewed: u32,
    /// Background intake jobs still queued or running for this production.
    pub queued_jobs: u32,
}

/// Conservative cross-case mention hit surfaced during global office search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrossCaseEntityMatch {
    /// Case holding the mention.
    pub case_id: CaseId,
    /// Case display name.
    pub case_name: String,
    /// Entity identifier inside that case.
    pub entity_id: String,
    /// Mention display name.
    pub display_name: String,
    /// Entity kind (`person`, `organization`, `object`, `location`).
    pub kind: String,
    /// Whether this mention is flagged as the client in that case.
    pub is_client: bool,
}

/// Recursively inspects dropped files and directories into a deterministic plan.
pub fn scan_discovery_paths(paths: &[PathBuf], today: &str) -> Result<DiscoveryDropPlan> {
    let mut files = Vec::new();
    let mut skipped = Vec::new();

    for path in paths {
        collect_path(path, &mut files, &mut skipped)?;
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    skipped.sort();

    let stem = paths
        .first()
        .and_then(|path| {
            if path.is_dir() {
                path.file_name().and_then(|name| name.to_str())
            } else {
                path.parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|name| name.to_str())
            }
        })
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Discovery");
    let suggested_production_label = if today.trim().is_empty() {
        format!("Discovery — {stem}")
    } else {
        format!("Discovery — {stem} ({})", today.trim())
    };

    Ok(DiscoveryDropPlan {
        suggested_production_label,
        files,
        skipped,
    })
}

fn collect_path(
    path: &Path,
    files: &mut Vec<ScannedDropFile>,
    skipped: &mut Vec<PathBuf>,
) -> Result<()> {
    if !path.exists() {
        skipped.push(path.to_path_buf());
        return Ok(());
    }
    if path.is_dir() {
        let mut entries = std::fs::read_dir(path)?.collect::<std::result::Result<Vec<_>, _>>()?;
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let child = entry.path();
            if is_hidden_name(&child) {
                continue;
            }
            collect_path(&child, files, skipped)?;
        }
        return Ok(());
    }
    let metadata = std::fs::metadata(path)?;
    let byte_length = metadata.len();
    let modality = DropModality::from_path(path);
    if byte_length == 0 || modality == DropModality::Unsupported {
        skipped.push(path.to_path_buf());
        return Ok(());
    }
    let logical_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("original")
        .to_owned();
    files.push(ScannedDropFile {
        path: path.to_path_buf(),
        logical_name,
        modality,
        byte_length,
    });
    Ok(())
}

fn is_hidden_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

/// Computes `(lowercase_hex_sha256, byte_length)` of an untouched original.
pub fn hash_original(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length == 0 {
        return Err(Error::InvalidIntake(format!("{} is empty", path.display())));
    }
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok((format!("{:x}", digest.finalize()), length))
}

/// Imports every file in a [`DiscoveryDropPlan`] into `production_id`,
/// extracting native PDF text immediately (when `gui-liminal` is enabled) and
/// registering hash-verified original locations for immediate viewing/playback.
pub fn ingest_drop_plan(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    production_label: &str,
    plan: &DiscoveryDropPlan,
) -> Result<DropIntakeOutcome> {
    let mut native_text_pdfs = 0_usize;
    let mut browsable_originals = 0_usize;
    let mut extracted_passages = 0_usize;
    let mut reports = Vec::with_capacity(plan.files.len());

    for file in &plan.files {
        let report = match file.modality {
            DropModality::Document => {
                ingest_document_fast_path(store, case_id, production_id, file)?
            }
            DropModality::Audio | DropModality::Video => {
                register_browsable_media(store, case_id, production_id, file)?
            }
            DropModality::Unsupported => continue,
        };
        if report.extracted_passages > 0 && !report.needs_adapter_processing {
            native_text_pdfs += 1;
        } else {
            browsable_originals += 1;
        }
        extracted_passages += report.extracted_passages;
        reports.push(report);
    }

    Ok(DropIntakeOutcome {
        production_id: production_id.to_owned(),
        production_label: production_label.to_owned(),
        native_text_pdfs,
        browsable_originals,
        extracted_passages,
        files: reports,
    })
}

fn ingest_document_fast_path(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    #[cfg(feature = "gui-liminal")]
    {
        ingest_pdf_with_exprim(store, case_id, production_id, file)
    }
    #[cfg(not(feature = "gui-liminal"))]
    {
        register_browsable_media(store, case_id, production_id, file)
    }
}

#[cfg(feature = "gui-liminal")]
fn ingest_pdf_with_exprim(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    let session = match exprim::RenderSession::open_path(&file.path, None) {
        Ok(session) => session,
        Err(error) => {
            let mut fallback = register_browsable_media(store, case_id, production_id, file)?;
            fallback.note =
                format!("Registered original PDF; native text inspection skipped ({error}).");
            return Ok(fallback);
        }
    };

    let page_count = session.page_count();
    let source_id = format!("source-{}", Uuid::now_v7());
    let mut segments = Vec::new();
    let mut scanned_pages = 0_u32;
    let mut passage_count = 0_usize;

    for zero_based in 0..page_count {
        let page_num = zero_based + 1;
        let Ok(evidence) = exprim::page_text_evidence(&session, zero_based, 1000, 1000) else {
            scanned_pages += 1;
            continue;
        };
        if !evidence.trustworthy || evidence.text.trim().is_empty() {
            scanned_pages += 1;
            continue;
        }
        let blocks = cluster_page_blocks(&evidence.text, &evidence.words);
        for (block_idx, (block_text, bbox)) in blocks.into_iter().enumerate() {
            let segment_id = format!("seg-{}", Uuid::now_v7());
            let content_id = format!("cnt-{}", Uuid::now_v7());
            let locator = format!("page {page_num}, block {}", block_idx + 1);
            segments.push(NormalizedSegment {
                id: segment_id,
                locator,
                page: Some(page_num),
                start_ms: None,
                end_ms: None,
                bounding_box: bbox,
                content: vec![NormalizedContent {
                    id: content_id,
                    kind: ContentKind::DocumentAssertion,
                    text: block_text,
                    speaker_entity_id: None,
                    attributed_to_entity_id: None,
                    parent_content_id: None,
                    raw_time: None,
                    content_created_at: None,
                    asserted_time: None,
                    normalized_start: None,
                    normalized_end: None,
                    time_basis: None,
                    location_text: None,
                    extraction: ExtractionProvenance {
                        extractor: "exprim-text-layer".to_owned(),
                        version: env!("CARGO_PKG_VERSION").to_owned(),
                        machine_generated: true,
                        confidence: None,
                        review_state: ReviewState::Suggested,
                    },
                }],
            });
            passage_count += 1;
        }
    }

    if segments.is_empty() {
        // Pure scanned PDF: register a page-1 browsable placeholder so the
        // embedded viewer can open it immediately and OCR can append later.
        segments.push(NormalizedSegment {
            id: format!("seg-{}", Uuid::now_v7()),
            locator: "page 1".to_owned(),
            page: Some(1),
            start_ms: None,
            end_ms: None,
            bounding_box: None,
            content: vec![NormalizedContent {
                id: format!("cnt-{}", Uuid::now_v7()),
                kind: ContentKind::Observation,
                text: format!(
                    "Scanned PDF attached ({page_count} page(s)); no native text layer found. Viewable now; run OCR to index text."
                ),
                speaker_entity_id: None,
                attributed_to_entity_id: None,
                parent_content_id: None,
                raw_time: None,
                content_created_at: None,
                asserted_time: None,
                normalized_start: None,
                normalized_end: None,
                time_basis: None,
                location_text: None,
                extraction: ExtractionProvenance {
                    extractor: "drop-intake".to_owned(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    machine_generated: true,
                    confidence: None,
                    review_state: ReviewState::Suggested,
                },
            }],
        });
    }

    let batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: source_id.clone(),
            production_id: production_id.to_owned(),
            logical_name: file.logical_name.clone(),
            media_type: file.modality.media_type(&file.path).to_owned(),
            source_kind: SourceKind::Document,
            temporal_relation: TemporalRelation::Unknown,
            sha256,
            byte_length,
            segments,
        }],
        edges: Vec::new(),
    };
    store.import_normalized(&batch)?;
    store.relink_source(&source_id, &file.path)?;

    let needs_adapter_processing = scanned_pages > 0;
    let note = if passage_count > 0 && scanned_pages == 0 {
        format!(
            "Indexed {passage_count} native-text block(s) across {page_count} page(s) — searchable immediately."
        )
    } else if passage_count > 0 {
        format!(
            "Indexed {passage_count} native-text block(s); {scanned_pages} scanned page(s) still need OCR."
        )
    } else {
        format!(
            "Scanned PDF ({page_count} page(s)) attached for viewing; queue OCR when broker is available."
        )
    };

    Ok(DropFileReport {
        source_id: Some(source_id),
        logical_name: file.logical_name.clone(),
        modality: DropModality::Document,
        extracted_passages: passage_count,
        needs_adapter_processing,
        note,
    })
}

#[cfg(feature = "gui-liminal")]
fn cluster_page_blocks(
    page_text: &str,
    words: &[exprim::NativeTextWord],
) -> Vec<(String, Option<[f64; 4]>)> {
    // Compute one normalized `[x, y, w, h]` box over all words when paragraph
    // splitting uses blank lines, or group words by vertical bands so clicking
    // a block highlights the right region on the rendered PDF page.
    let raw_paragraphs: Vec<String> = page_text
        .split("\n\n")
        .map(|chunk| chunk.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|chunk| !chunk.is_empty())
        .collect();

    if raw_paragraphs.is_empty() {
        let cleaned = page_text.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            return Vec::new();
        }
        return vec![(cleaned, union_word_bbox(words))];
    }

    if words.is_empty() {
        return raw_paragraphs.into_iter().map(|p| (p, None)).collect();
    }

    // Walk words sequentially to pair each paragraph with its approximate word
    // span bounding box in normalized `[0.0..1.0]` page coordinates.
    let mut cursor = 0_usize;
    let mut out = Vec::with_capacity(raw_paragraphs.len());
    for paragraph in raw_paragraphs {
        let word_count = paragraph.split_whitespace().count().max(1);
        let end = (cursor + word_count).min(words.len());
        let bbox = if cursor < end {
            union_word_bbox(&words[cursor..end])
        } else {
            union_word_bbox(words)
        };
        cursor = end;
        out.push((paragraph, bbox));
    }
    out
}

#[cfg(feature = "gui-liminal")]
fn union_word_bbox(words: &[exprim::NativeTextWord]) -> Option<[f64; 4]> {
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

fn register_browsable_media(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    let source_id = format!("source-{}", Uuid::now_v7());
    let (locator, page, start_ms, end_ms, summary_text) = match file.modality {
        DropModality::Document => (
            "page 1".to_owned(),
            Some(1),
            None,
            None,
            "Document attached; run OCR adapter to extract text.".to_owned(),
        ),
        DropModality::Audio => (
            "00:00:00.000-00:00:00.000".to_owned(),
            None,
            Some(0),
            Some(0),
            "Audio recording attached and playable; run audio adapter to transcribe.".to_owned(),
        ),
        DropModality::Video => (
            "00:00:00.000-00:00:00.000".to_owned(),
            None,
            Some(0),
            Some(0),
            "Video recording attached; run video adapter for scenes, clock OCR, and transcript."
                .to_owned(),
        ),
        DropModality::Unsupported => {
            return Err(Error::InvalidIntake(format!(
                "unsupported discovery file `{}`",
                file.path.display()
            )));
        }
    };

    let batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: source_id.clone(),
            production_id: production_id.to_owned(),
            logical_name: file.logical_name.clone(),
            media_type: file.modality.media_type(&file.path).to_owned(),
            source_kind: file.modality.source_kind(),
            temporal_relation: TemporalRelation::Unknown,
            sha256,
            byte_length,
            segments: vec![NormalizedSegment {
                id: format!("seg-{}", Uuid::now_v7()),
                locator,
                page,
                start_ms,
                end_ms,
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: format!("cnt-{}", Uuid::now_v7()),
                    kind: ContentKind::Observation,
                    text: summary_text.clone(),
                    speaker_entity_id: None,
                    attributed_to_entity_id: None,
                    parent_content_id: None,
                    raw_time: None,
                    content_created_at: None,
                    asserted_time: None,
                    normalized_start: None,
                    normalized_end: None,
                    time_basis: None,
                    location_text: None,
                    extraction: ExtractionProvenance {
                        extractor: "drop-intake".to_owned(),
                        version: env!("CARGO_PKG_VERSION").to_owned(),
                        machine_generated: true,
                        confidence: None,
                        review_state: ReviewState::Suggested,
                    },
                }],
            }],
        }],
        edges: Vec::new(),
    };
    store.import_normalized(&batch)?;
    store.relink_source(&source_id, &file.path)?;

    Ok(DropFileReport {
        source_id: Some(source_id),
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: 0,
        needs_adapter_processing: true,
        note: summary_text,
    })
}
