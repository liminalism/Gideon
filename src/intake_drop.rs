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

use evidence_adapter_protocol::{
    ADAPTER_PROTOCOL_VERSION, AdapterJobRequest, AdapterProfile, DEFAULT_ACOUSTIC_MIN_CONFIDENCE,
    DEFAULT_SYNC_MIN_PEAK, DEFAULT_SYNC_MIN_PROMINENCE, DEFAULT_SYNC_WORK_RATE_HZ,
    DEFAULT_VIDEO_MUTE_GAP_MS, ModelRef, SyncCandidate, TemporalRelationArg, VideoTier,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::storage_vault::{StorageMode, default_vault_root, ingest_into_vault};
use crate::{
    AcousticIntakeProfile, AudioIntakeProfile, CaptionIntakeProfile, CaseId, ContentKind,
    DiarizationIntakeProfile, DisclosureRestriction, DocumentOcrProfile, DocumentPageStatus, Error,
    ExtractionProvenance, IntakeJob, IntakeProfiles, IntegrityStatus, NewIntakeJob,
    NormalizedBatch, NormalizedContent, NormalizedSegment, NormalizedSource, Result, ReviewState,
    SceneOcrIntakeProfile, SourceKind, Store, TemporalRelation, VideoIntakeProfile,
    VisualIntakeProfile,
};

/// Broad modality detected from an original's file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DropModality {
    /// PDF document.
    Document,
    /// Standalone image (`.jpg`, `.jpeg`, `.png`, `.tif`, `.tiff`) routed to CPU OCR.
    Image,
    /// Microsoft Word document (`.docx`) with pure-Rust paragraph extraction.
    Docx,
    /// Safe discovery archive (`.zip`) whose members are extracted with zip-slip protection.
    Archive,
    /// Audio recording.
    Audio,
    /// Video recording.
    Video,
    /// Proprietary CCTV/BWC wrapper or bundled player executable (`.dav`, `.asf`, `.bvr`, `Axon_Player.exe`)
    /// cataloged in the Discovery Inventory with `integrity_status = 'unreadable'` rather than silently dropped.
    ProprietaryMedia,
    /// Structured metadata sidecar produced alongside discovery (`.csv`, `.xml`, `.json`, `.txt`, `.log`, `.srt`, `.vtt`)
    /// cataloged as `SourceKind::StructuredData` and indexed as searchable UTF-8 text.
    SidecarData,
    /// Any other non-OS-junk file (`.xlsx`, `.eml`, `.msg`, `.bin`, `.heic`, ...) cataloged in the
    /// Discovery Inventory as `SourceKind::Other` with `integrity_status = 'available'`
    /// instead of being silently dropped.
    CatalogOnly,
    /// OS junk (`thumbs.db`, `desktop.ini`, `.ds_store`, `.tmp`) or empty files outside inventory.
    Unsupported,
}

impl DropModality {
    /// Classifies one file path by its extension (case-insensitive).
    ///
    /// Unrecognized non-junk extensions become [`Self::CatalogOnly`] so every
    /// delivered file is inventoried; only OS junk and empty files are skipped.
    pub fn from_path(path: &Path) -> Self {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_ascii_lowercase);
        if matches!(
            file_name.as_deref(),
            Some("thumbs.db" | "desktop.ini" | ".ds_store")
        ) {
            return Self::Unsupported;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        match extension.as_deref() {
            Some("pdf") => Self::Document,
            Some("jpg" | "jpeg" | "png" | "tif" | "tiff") => Self::Image,
            Some("docx") => Self::Docx,
            Some("zip") => Self::Archive,
            Some("wav" | "wave" | "mp3" | "m4a" | "flac" | "ogg" | "opus" | "aac" | "wma") => {
                Self::Audio
            }
            Some(
                "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "ts" | "mts" | "m2ts" | "wmv"
                | "flv" | "3gp",
            ) => Self::Video,
            Some("dav" | "asf" | "bvr" | "g64" | "g64x" | "sec" | "264" | "exe" | "vob") => {
                Self::ProprietaryMedia
            }
            Some("csv" | "xml" | "json" | "txt" | "log" | "srt" | "vtt") => Self::SidecarData,
            Some("tmp") => Self::Unsupported,
            _ => Self::CatalogOnly,
        }
    }

    /// Stable lowercase token stored in `intake_batch_items.modality`.
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Document => "pdf",
            Self::Image => "image",
            Self::Docx => "docx",
            Self::Archive => "zip",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::ProprietaryMedia => "proprietary_media",
            Self::SidecarData => "sidecar_data",
            Self::CatalogOnly => "catalog_only",
            Self::Unsupported => "unsupported",
        }
    }

    /// Parses a token written by [`Self::as_db_str`], defaulting to [`Self::CatalogOnly`].
    pub fn from_db_str(value: &str) -> Self {
        match value.trim() {
            "pdf" | "document" => Self::Document,
            "image" => Self::Image,
            "docx" => Self::Docx,
            "zip" | "archive" => Self::Archive,
            "audio" => Self::Audio,
            "video" => Self::Video,
            "proprietary_media" => Self::ProprietaryMedia,
            "sidecar_data" => Self::SidecarData,
            "unsupported" => Self::Unsupported,
            _ => Self::CatalogOnly,
        }
    }

    /// Corresponding kernel [`SourceKind`].
    pub const fn source_kind(self) -> SourceKind {
        match self {
            Self::Document | Self::Docx => SourceKind::Document,
            Self::Image => SourceKind::ImageSet,
            Self::Audio => SourceKind::Audio,
            Self::Video => SourceKind::Video,
            Self::SidecarData => SourceKind::StructuredData,
            Self::Archive | Self::ProprietaryMedia | Self::CatalogOnly | Self::Unsupported => {
                SourceKind::Other
            }
        }
    }

    /// Default integrity status when cataloging a file of this modality.
    pub const fn integrity_status(self) -> crate::IntegrityStatus {
        match self {
            Self::ProprietaryMedia => crate::IntegrityStatus::Unreadable,
            _ => crate::IntegrityStatus::Available,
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
            (Self::Image, Some("png")) => "image/png",
            (Self::Image, Some("tif" | "tiff")) => "image/tiff",
            (Self::Image, _) => "image/jpeg",
            (Self::Docx, _) => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            }
            (Self::Archive, _) => "application/zip",
            (Self::Audio, Some("wav" | "wave")) => "audio/wav",
            (Self::Audio, Some("mp3")) => "audio/mpeg",
            (Self::Audio, Some("m4a" | "aac")) => "audio/mp4",
            (Self::Audio, Some("flac")) => "audio/flac",
            (Self::Audio, Some("ogg" | "opus")) => "audio/ogg",
            (Self::Audio, Some("wma")) => "audio/x-ms-wma",
            (Self::Audio, _) => "audio/octet-stream",
            (Self::Video, Some("mp4" | "m4v")) => "video/mp4",
            (Self::Video, Some("mov")) => "video/quicktime",
            (Self::Video, Some("mkv")) => "video/x-matroska",
            (Self::Video, Some("webm")) => "video/webm",
            (Self::Video, Some("avi")) => "video/x-msvideo",
            (Self::Video, Some("ts" | "mts" | "m2ts")) => "video/mp2t",
            (Self::Video, Some("wmv")) => "video/x-ms-wmv",
            (Self::Video, _) => "video/octet-stream",
            (Self::SidecarData, Some("csv")) => "text/csv",
            (Self::SidecarData, Some("xml")) => "application/xml",
            (Self::SidecarData, Some("json")) => "application/json",
            (Self::SidecarData, _) => "text/plain",
            (Self::ProprietaryMedia | Self::CatalogOnly | Self::Unsupported, _) => {
                "application/octet-stream"
            }
        }
    }
}

/// Maps a human-entered client `preferred_language` (e.g. `"Spanish"`, `"Mandarin"`)
/// into an ISO 639-1 ASR language hint, defaulting to `"auto"`.
pub fn language_code_from_preferred(preferred: Option<&str>) -> String {
    let Some(raw) = preferred.map(str::trim).filter(|s| !s.is_empty()) else {
        return "auto".to_owned();
    };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "english" | "en" | "en-us" => "en".to_owned(),
        "spanish" | "español" | "espanol" | "es" | "es-mx" | "es-us" => "es".to_owned(),
        "french" | "français" | "francais" | "fr" => "fr".to_owned(),
        "portuguese" | "português" | "pt" => "pt".to_owned(),
        "russian" | "ru" => "ru".to_owned(),
        "ukrainian" | "uk" => "uk".to_owned(),
        "german" | "de" => "de".to_owned(),
        "italian" | "it" => "it".to_owned(),
        "polish" | "pl" => "pl".to_owned(),
        "mandarin" | "cantonese" | "chinese" | "zh" => "zh".to_owned(),
        "vietnamese" | "vi" => "vi".to_owned(),
        "arabic" | "ar" => "ar".to_owned(),
        "korean" | "ko" => "ko".to_owned(),
        "tagalog" | "filipino" | "tl" => "tl".to_owned(),
        "haitian creole" | "creole" | "ht" => "ht".to_owned(),
        "japanese" | "ja" => "ja".to_owned(),
        other
            if (2..=3).contains(&other.len()) && other.bytes().all(|b| b.is_ascii_lowercase()) =>
        {
            other.to_owned()
        }
        _ => "auto".to_owned(),
    }
}

/// Extracts a high-specificity discovery Bates page label from a short line or
/// page margin (for example `STATE_000142`, `DISC-0045`, `BATES 001234`, `PD000412`).
pub fn detect_bates_stamp(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        for window in tokens.windows(2) {
            if window[0]
                .trim_end_matches(':')
                .eq_ignore_ascii_case("BATES")
            {
                let num = window[1]
                    .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
                if num.len() >= 4 && num.bytes().any(|b| b.is_ascii_digit()) {
                    return Some(num.to_owned());
                }
            }
        }
        for token in &tokens {
            let clean =
                token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
            if is_bates_token(clean) {
                return Some(clean.to_owned());
            }
        }
    }
    None
}

fn is_bates_token(token: &str) -> bool {
    if !(6..=22).contains(&token.len()) {
        return false;
    }
    let bytes = token.as_bytes();
    let prefix_len = bytes.iter().take_while(|b| b.is_ascii_uppercase()).count();
    if !(2..=12).contains(&prefix_len) {
        return false;
    }
    let rest = &bytes[prefix_len..];
    let digits = match rest.first() {
        Some(b'_' | b'-') => &rest[1..],
        _ => rest,
    };
    (4..=8).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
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
                DropModality::Document | DropModality::Docx | DropModality::Image => docs += 1,
                DropModality::Audio => audio += 1,
                DropModality::Video => video += 1,
                DropModality::Archive
                | DropModality::ProprietaryMedia
                | DropModality::SidecarData
                | DropModality::CatalogOnly
                | DropModality::Unsupported => {}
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
    /// Queued background adapter job identifier, when routed to brokered OCR.
    pub queued_job_id: Option<String>,
    /// File name.
    pub logical_name: String,
    /// Detected modality.
    pub modality: DropModality,
    /// Number of passages extracted immediately without GPU.
    pub extracted_passages: usize,
    /// Whether this original still wants background OCR/ASR/video indexing.
    pub needs_adapter_processing: bool,
    /// Whether this original was already registered in the case by SHA-256.
    pub already_in_case: bool,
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
    /// Count of scanned PDFs routed straight into the persistent GPU OCR queue.
    pub queued_ocr_jobs: usize,
    /// Count of audio recordings routed straight into the persistent transcription queue.
    pub queued_audio_jobs: usize,
    /// Count of video recordings routed straight into the persistent video intake queue.
    pub queued_video_jobs: usize,
    /// Count of dropped files already present in the case that needed no new job.
    pub duplicate_skipped: usize,
    /// Total passages imported immediately.
    pub extracted_passages: usize,
    /// Per-file details.
    pub files: Vec<DropFileReport>,
}

impl DropIntakeOutcome {
    /// Total background adapter jobs queued across document OCR, audio, and video.
    pub const fn total_queued_jobs(&self) -> usize {
        self.queued_ocr_jobs + self.queued_audio_jobs + self.queued_video_jobs
    }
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
    Ok((hex::encode(digest.finalize()), length))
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
    ingest_drop_plan_with_profiles(
        store,
        case_id,
        production_id,
        production_label,
        plan,
        &IntakeProfiles::default(),
    )
}

/// Hybrid drop intake with document OCR only (convenience wrapper over
/// [`ingest_drop_plan_with_profiles`]).
pub fn ingest_drop_plan_with_ocr(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    production_label: &str,
    plan: &DiscoveryDropPlan,
    ocr_profile: Option<&DocumentOcrProfile>,
) -> Result<DropIntakeOutcome> {
    let profiles = IntakeProfiles {
        document_ocr: ocr_profile.cloned(),
        audio: None,
        video: None,
    };
    ingest_drop_plan_with_profiles(
        store,
        case_id,
        production_id,
        production_label,
        plan,
        &profiles,
    )
}

/// Returns `Some((production_id, production_label))` when every supported file
/// in `plan` is already registered in `case_id` by SHA-256, so callers can
/// reuse the existing production instead of opening an empty orphan production.
pub fn existing_drop_production(
    store: &Store,
    case_id: &CaseId,
    plan: &DiscoveryDropPlan,
) -> Result<Option<(String, String)>> {
    let mut reuse: Option<(String, String)> = None;
    let mut saw_supported = false;
    for file in &plan.files {
        if file.modality == DropModality::Unsupported {
            continue;
        }
        saw_supported = true;
        let (sha256, _) = hash_original(&file.path)?;
        let Some(existing) = store.source_by_sha256(case_id, &sha256)? else {
            return Ok(None);
        };
        if reuse.is_none() && !existing.production_id.is_empty() {
            reuse = Some((existing.production_id, existing.production_label));
        }
    }
    Ok(if saw_supported { reuse } else { None })
}

/// Full multi-modality drop intake:
/// - Pure native-text PDFs import immediately on CPU via `exprim`.
/// - Scanned PDFs, audio, and video are registered immediately with zero
///   synthetic placeholder segments so originals are viewable/playable right
///   away, and auto-enqueue background adapter jobs onto the same `source_id`
///   whenever the matching runtime profile is ready.
/// - Re-dropping a file already registered in the case by SHA-256 never fails
///   on `UNIQUE(case_id, sha256)`: if it has no extracted segments and no
///   active/completed job, processing is re-queued on the existing source;
///   otherwise the duplicate is skipped cleanly.
pub fn ingest_drop_plan_with_profiles(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    production_label: &str,
    plan: &DiscoveryDropPlan,
    profiles: &IntakeProfiles,
) -> Result<DropIntakeOutcome> {
    ingest_drop_plan_with_storage(
        store,
        case_id,
        production_id,
        production_label,
        plan,
        profiles,
        StorageMode::Reference,
        &default_vault_root(),
    )
}

/// Drop intake with managed-vault handling for every original.
///
/// `storage_mode` decides whether originals are copied into, moved into, or
/// referenced from `vault_root`. Each file is isolated: a corrupt original or a
/// failing extraction is reported and the remaining files still run.
#[allow(clippy::too_many_arguments)]
pub fn ingest_drop_plan_with_storage(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    production_label: &str,
    plan: &DiscoveryDropPlan,
    profiles: &IntakeProfiles,
    storage_mode: StorageMode,
    vault_root: &Path,
) -> Result<DropIntakeOutcome> {
    let mut native_text_pdfs = 0_usize;
    let mut browsable_originals = 0_usize;
    let mut queued_ocr_jobs = 0_usize;
    let mut queued_audio_jobs = 0_usize;
    let mut queued_video_jobs = 0_usize;
    let mut duplicate_skipped = 0_usize;
    let mut extracted_passages = 0_usize;
    let mut reports = Vec::with_capacity(plan.files.len());

    for file in &plan.files {
        if file.modality == DropModality::Unsupported {
            continue;
        }
        let origin_path = file.path.clone();
        let processed = match storage_mode {
            StorageMode::Reference => file.clone(),
            _ => match ingest_into_vault(&file.path, vault_root, storage_mode) {
                Ok(stored) => ScannedDropFile {
                    path: stored.stored_path,
                    ..file.clone()
                },
                Err(error) => {
                    reports.push(DropFileReport {
                        source_id: None,
                        queued_job_id: None,
                        logical_name: file.logical_name.clone(),
                        modality: file.modality,
                        extracted_passages: 0,
                        needs_adapter_processing: false,
                        already_in_case: false,
                        note: format!("Vault storage failed: {error}"),
                    });
                    continue;
                }
            },
        };

        let outcome = ingest_one_file(
            store,
            case_id,
            production_id,
            &processed,
            profiles,
            vault_root,
        );

        let report = match outcome {
            Ok(report) => report,
            Err(error) => DropFileReport {
                source_id: None,
                queued_job_id: None,
                logical_name: file.logical_name.clone(),
                modality: file.modality,
                extracted_passages: 0,
                needs_adapter_processing: false,
                already_in_case: false,
                note: format!("Failed: {error}"),
            },
        };

        if let Some(source_id) = report.source_id.clone() {
            if let Ok((sha256, byte_length)) = hash_original(&processed.path) {
                let _ = store.record_delivery(
                    &case_id.0,
                    production_id,
                    &source_id,
                    &file.logical_name,
                    Some(&origin_path),
                    None,
                    None,
                    &sha256,
                    byte_length,
                    storage_mode,
                );
            }
            let _ = store.set_source_storage_metadata(&source_id, storage_mode, Some(&file.path));
        }

        if report.queued_job_id.is_some() {
            match report.modality {
                DropModality::Document | DropModality::Image | DropModality::Docx => {
                    queued_ocr_jobs += 1;
                }
                DropModality::Audio => queued_audio_jobs += 1,
                DropModality::Video => queued_video_jobs += 1,
                DropModality::Archive
                | DropModality::ProprietaryMedia
                | DropModality::SidecarData
                | DropModality::CatalogOnly
                | DropModality::Unsupported => {}
            }
        } else if report.already_in_case {
            duplicate_skipped += 1;
        } else if report.extracted_passages > 0 && !report.needs_adapter_processing {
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
        queued_ocr_jobs,
        queued_audio_jobs,
        queued_video_jobs,
        duplicate_skipped,
        extracted_passages,
        files: reports,
    })
}

/// Enqueues background adapter processing for an already-registered source
/// (for example after installing GPU OCR or downloading the speech model).
pub fn enqueue_source_processing(
    store: &mut Store,
    case_id: &CaseId,
    source_id: &str,
    profiles: &IntakeProfiles,
) -> Result<IntakeJob> {
    let location = store.source_location(source_id)?;
    let (production_id, logical_name, source_kind, sha256, byte_length) =
        store.source_identity(case_id, source_id)?;
    let job_id = format!("job-{}", Uuid::now_v7());
    let (artifacts_dir, profile) = match source_kind {
        SourceKind::Document => {
            let ocr = profiles.document_ocr.as_ref().ok_or_else(|| {
                Error::InvalidIntake(
                    "GPU OCR is not ready yet; configure it under Tools -> Setup & Hardware."
                        .to_owned(),
                )
            })?;
            (
                ocr.artifacts_root.join(&job_id),
                AdapterProfile::Document {
                    lege_ocr: ocr.lege_ocr.clone(),
                    broker_bridge: ocr.broker_bridge.clone(),
                    broker_endpoint: ocr.broker_endpoint.clone(),
                    ocr: ModelRef {
                        id: ocr.model_id.clone(),
                        revision: ocr.model_revision.clone(),
                    },
                },
            )
        }
        SourceKind::Audio => {
            let audio = profiles.audio.as_ref().ok_or_else(|| {
                Error::InvalidIntake(
                    "Speech transcription model is not ready yet; check Tools -> Setup & Hardware."
                        .to_owned(),
                )
            })?;
            if !is_wav_path(&location.path) && !audio.ffmpeg_available {
                return Err(Error::InvalidIntake(
                    "ffmpeg is required to transcribe compressed audio files.".to_owned(),
                ));
            }
            (
                audio.artifacts_root.join(&job_id),
                build_audio_profile(audio),
            )
        }
        SourceKind::Video => {
            let video = profiles.video.as_ref().ok_or_else(|| {
                Error::InvalidIntake(
                    "ffmpeg and ffprobe are required to index video files.".to_owned(),
                )
            })?;
            (
                video.artifacts_root.join(&job_id),
                build_video_profile(video),
            )
        }
        SourceKind::ImageSet | SourceKind::StructuredData | SourceKind::Other => {
            return Err(Error::InvalidIntake(format!(
                "source `{source_id}` has no background intake adapter"
            )));
        }
    };
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id,
        case_id: case_id.0.clone(),
        production_id,
        source_id: source_id.to_owned(),
        original_path: location.path,
        original_sha256: sha256,
        original_byte_length: byte_length,
        logical_name,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir,
        profile,
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

/// Enqueues a zero-model multi-camera audio cross-correlation sync job across
/// the selected audio/video recordings in a case.
pub fn enqueue_video_sync_job(
    store: &mut Store,
    case_id: &CaseId,
    production_id: Option<&str>,
    selected_source_ids: &[String],
    artifacts_root: &Path,
) -> Result<IntakeJob> {
    let available = store.sync_candidates(case_id, production_id)?;
    let chosen: Vec<_> = if selected_source_ids.is_empty() {
        available
    } else {
        let wanted: std::collections::HashSet<&str> =
            selected_source_ids.iter().map(String::as_str).collect();
        available
            .into_iter()
            .filter(|row| wanted.contains(row.source_id.as_str()))
            .collect()
    };
    if chosen.len() < 2 {
        return Err(Error::InvalidIntake(
            "Select at least two audio or video recordings to run multi-camera audio sync."
                .to_owned(),
        ));
    }
    let skip_pairs = store.existing_sync_pairs(case_id)?;
    let anchor = &chosen[0];
    let job_id = format!("job-sync-{}", Uuid::now_v7());
    let sources: Vec<SyncCandidate> = chosen
        .iter()
        .map(|row| SyncCandidate {
            source_id: row.source_id.clone(),
            logical_name: row.logical_name.clone(),
            path: row.path.clone(),
            sha256: row.sha256.clone(),
            byte_length: row.byte_length,
        })
        .collect();
    let label = format!("Audio sync ({} recordings)", sources.len());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: anchor.production_id.clone(),
        source_id: anchor.source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: label,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: artifacts_root.join(&job_id),
        profile: AdapterProfile::VideoSync {
            sources,
            skip_pairs,
            work_rate_hz: DEFAULT_SYNC_WORK_RATE_HZ,
            max_lag_ms: None,
            min_peak: DEFAULT_SYNC_MIN_PEAK,
            min_prominence: DEFAULT_SYNC_MIN_PROMINENCE,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

/// Enqueues an additive visual finder indexing pass over already-extracted
/// Tier 1 derived stills for the selected videos (skipping stills already
/// indexed in `keyframe_embeddings` for `profile.model_id`).
pub fn enqueue_video_embed_job(
    store: &mut Store,
    case_id: &CaseId,
    profile: &VisualIntakeProfile,
    video_source_ids: &[String],
) -> Result<IntakeJob> {
    let stills = store.unindexed_stills(case_id, &profile.model_id, video_source_ids)?;
    if stills.is_empty() {
        return Err(Error::InvalidIntake(
            "No unindexed video stills found (run Tier 1 video processing first, or all selected frames are already indexed)."
                .to_owned(),
        ));
    }
    let anchor = &stills[0];
    let (production_id, _, _, _, _) = store.source_identity(case_id, &anchor.source_id)?;
    let job_id = format!("job-visual-{}", Uuid::now_v7());
    let label = format!("Visual index ({} stills)", stills.len());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id,
        source_id: anchor.source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: label,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::VideoEmbed {
            broker_endpoint: profile.broker_endpoint.clone(),
            embedding: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
            stills,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

/// Enqueues an additive anonymous speaker diarization pass (`SPEAKER_nn`) over
/// already-transcribed audio and video recordings in `source_ids` (or all
/// eligible recordings in the case when `source_ids` is empty).
pub fn enqueue_audio_diarize_job(
    store: &mut Store,
    case_id: &CaseId,
    profile: &DiarizationIntakeProfile,
    source_ids: &[String],
) -> Result<IntakeJob> {
    let targets = store.diarize_targets(case_id, source_ids)?;
    if targets.is_empty() {
        return Err(Error::InvalidIntake(
            "No transcribed audio or video recordings need speaker diarization in this scope."
                .to_owned(),
        ));
    }
    let anchor = &targets[0];
    let job_id = format!("job-diarize-{}", Uuid::now_v7());
    let label = format!("Speaker diarization ({} recording(s))", targets.len());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: anchor.production_id.clone(),
        source_id: anchor.source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: label,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::AudioDiarize {
            broker_endpoint: profile.broker_endpoint.clone(),
            diarization: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
            targets,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

/// Enqueues an additive full-frame scene-text OCR pass (`turbo-ocr`) over
/// already-extracted Tier 1 stills for `video_source_ids` (or all videos in
/// the case when empty).
pub fn enqueue_video_scene_ocr_job(
    store: &mut Store,
    case_id: &CaseId,
    profile: &SceneOcrIntakeProfile,
    video_source_ids: &[String],
) -> Result<IntakeJob> {
    let stills = store.pending_still_observation_targets(case_id, "scene_ocr", video_source_ids)?;
    if stills.is_empty() {
        return Err(Error::InvalidIntake(
            "No pending Tier 1 keyframes need scene-text OCR in this scope.".to_owned(),
        ));
    }
    let anchor = &stills[0];
    let job_id = format!("job-scene-ocr-{}", Uuid::now_v7());
    let label = format!("Scene-text OCR ({} stills)", stills.len());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: anchor.production_id.clone(),
        source_id: anchor.still_source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: label,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::VideoSceneOcr {
            broker_endpoint: profile.broker_endpoint.clone(),
            ocr: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
            language: "en".to_owned(),
            stills,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

/// Enqueues an additive non-speech acoustic event tagging pass over `source_ids`
/// (or all eligible audio/video recordings in the case when empty).
pub fn enqueue_audio_events_job(
    store: &mut Store,
    case_id: &CaseId,
    profile: &AcousticIntakeProfile,
    source_ids: &[String],
) -> Result<IntakeJob> {
    let targets = store.acoustic_event_targets(case_id, source_ids)?;
    if targets.is_empty() {
        return Err(Error::InvalidIntake(
            "No audio or video recordings need acoustic event tagging in this scope.".to_owned(),
        ));
    }
    let anchor = &targets[0];
    let job_id = format!("job-acoustic-{}", Uuid::now_v7());
    let label = format!("Acoustic events ({} recording(s))", targets.len());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: anchor.production_id.clone(),
        source_id: anchor.source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: label,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::AudioEvents {
            broker_endpoint: profile.broker_endpoint.clone(),
            acoustic: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
            targets,
            min_confidence: DEFAULT_ACOUSTIC_MIN_CONFIDENCE,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

/// Enqueues an additive bounded VLM scene skim captioning pass (`vlm-scene`)
/// over already-extracted Tier 1 stills for `video_source_ids` (or all videos
/// in the case when empty).
pub fn enqueue_video_caption_job(
    store: &mut Store,
    case_id: &CaseId,
    profile: &CaptionIntakeProfile,
    video_source_ids: &[String],
) -> Result<IntakeJob> {
    let stills = store.pending_still_observation_targets(case_id, "vlm_scene", video_source_ids)?;
    if stills.is_empty() {
        return Err(Error::InvalidIntake(
            "No pending Tier 1 keyframes need VLM scene captioning in this scope.".to_owned(),
        ));
    }
    let anchor = &stills[0];
    let job_id = format!("job-vlm-skim-{}", Uuid::now_v7());
    let label = format!("VLM scene skim ({} stills)", stills.len());
    let prompt = "Write exactly one short plain-text sentence describing this single video frame as a navigation hint for a lawyer. \
State only coarse features directly visible in the frame: clothing, objects, setting, and spatial relationships. \
Prefer visible appearance over assigning a role. Do not identify a person, organization, unit, location, insignia, \
vehicle owner, or event. Do not infer intent, cause, sequence, speed, authenticity, or anything before or after the frame. \
Return one sentence only, with no JSON, list, explanation, or timestamp. If the scene cannot be described conservatively, \
answer exactly ABSTAIN.";
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: anchor.production_id.clone(),
        source_id: anchor.still_source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: label,
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::VideoCaption {
            broker_endpoint: profile.broker_endpoint.clone(),
            caption: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
            prompt: prompt.to_owned(),
            stills,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    store.enqueue_intake_job(&NewIntakeJob { request_json })
}

fn reuse_existing_source_on_drop(
    store: &mut Store,
    case_id: &CaseId,
    file: &ScannedDropFile,
    sha256: String,
    byte_length: u64,
    existing: &crate::ExistingSourceByHash,
    retry_profile: Option<(PathBuf, AdapterProfile)>,
) -> Result<DropFileReport> {
    let _ = store.relink_source(&existing.source_id, &file.path);
    if existing.has_active_job {
        return Ok(DropFileReport {
            source_id: Some(existing.source_id.clone()),
            queued_job_id: None,
            logical_name: file.logical_name.clone(),
            modality: file.modality,
            extracted_passages: 0,
            needs_adapter_processing: true,
            already_in_case: true,
            note: "Already registered in this case; background processing is in progress."
                .to_owned(),
        });
    }
    let pending_pages = store.pending_document_pages(case_id, &existing.source_id)?;
    if !pending_pages.is_empty()
        && let Some((artifacts_root, profile)) = retry_profile.clone()
    {
        let profile = match profile {
            AdapterProfile::DocumentCpuOcr { language, dpi, .. } => {
                AdapterProfile::DocumentCpuOcr {
                    language,
                    dpi,
                    pages: pending_pages.clone(),
                }
            }
            other => other,
        };
        let job_id = format!("job-{}", Uuid::now_v7());
        let request = AdapterJobRequest {
            schema_version: ADAPTER_PROTOCOL_VERSION,
            job_id: job_id.clone(),
            case_id: case_id.0.clone(),
            production_id: existing.production_id.clone(),
            source_id: existing.source_id.clone(),
            original_path: file.path.clone(),
            original_sha256: sha256.clone(),
            original_byte_length: byte_length,
            logical_name: existing.logical_name.clone(),
            temporal_relation: TemporalRelationArg::Unknown,
            artifacts_dir: artifacts_root.join(&job_id),
            profile,
        };
        let request_json = serde_json::to_string_pretty(&request)?;
        let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
        return Ok(DropFileReport {
            source_id: Some(existing.source_id.clone()),
            queued_job_id: Some(job.id),
            logical_name: file.logical_name.clone(),
            modality: file.modality,
            extracted_passages: 0,
            needs_adapter_processing: true,
            already_in_case: true,
            note: format!(
                "Already registered; requeued OCR for {} pending page(s).",
                pending_pages.len()
            ),
        });
    }
    if existing.segment_count == 0 && !existing.has_completed_job {
        if let Some((artifacts_root, profile)) = retry_profile {
            let job_id = format!("job-{}", Uuid::now_v7());
            let request = AdapterJobRequest {
                schema_version: ADAPTER_PROTOCOL_VERSION,
                job_id: job_id.clone(),
                case_id: case_id.0.clone(),
                production_id: existing.production_id.clone(),
                source_id: existing.source_id.clone(),
                original_path: file.path.clone(),
                original_sha256: sha256,
                original_byte_length: byte_length,
                logical_name: existing.logical_name.clone(),
                temporal_relation: TemporalRelationArg::Unknown,
                artifacts_dir: artifacts_root.join(&job_id),
                profile,
            };
            let request_json = serde_json::to_string_pretty(&request)?;
            let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
            return Ok(DropFileReport {
                source_id: Some(existing.source_id.clone()),
                queued_job_id: Some(job.id),
                logical_name: file.logical_name.clone(),
                modality: file.modality,
                extracted_passages: 0,
                needs_adapter_processing: true,
                already_in_case: true,
                note: "Already registered with no extracted passages; queued processing retry."
                    .to_owned(),
            });
        }
        return Ok(DropFileReport {
            source_id: Some(existing.source_id.clone()),
            queued_job_id: None,
            logical_name: file.logical_name.clone(),
            modality: file.modality,
            extracted_passages: 0,
            needs_adapter_processing: true,
            already_in_case: true,
            note: "Already registered in this case; enable processing under Tools -> Setup & Hardware."
                .to_owned(),
        });
    }
    Ok(DropFileReport {
        source_id: Some(existing.source_id.clone()),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: 0,
        needs_adapter_processing: false,
        already_in_case: true,
        note: "Already imported in this case (skipped duplicate).".to_owned(),
    })
}

fn ingest_document_fast_path(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    ocr_profile: Option<&DocumentOcrProfile>,
) -> Result<DropFileReport> {
    #[cfg(feature = "gui-liminal")]
    {
        ingest_pdf_with_exprim(store, case_id, production_id, file, ocr_profile)
    }
    #[cfg(not(feature = "gui-liminal"))]
    {
        let (sha256, byte_length) = hash_original(&file.path)?;
        if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
            let retry_profile = ocr_profile.map(|profile| {
                (
                    profile.artifacts_root.clone(),
                    AdapterProfile::Document {
                        lege_ocr: profile.lege_ocr.clone(),
                        broker_bridge: profile.broker_bridge.clone(),
                        broker_endpoint: profile.broker_endpoint.clone(),
                        ocr: ModelRef {
                            id: profile.model_id.clone(),
                            revision: profile.model_revision.clone(),
                        },
                    },
                )
            });
            return reuse_existing_source_on_drop(
                store,
                case_id,
                file,
                sha256,
                byte_length,
                &existing,
                retry_profile,
            );
        }
        if let Some(profile) = ocr_profile {
            return enqueue_document_ocr_job(
                store,
                case_id,
                production_id,
                file,
                sha256,
                byte_length,
                profile,
                "Queued for GPU OCR.".to_owned(),
            );
        }
        register_browsable_media(store, case_id, production_id, file)
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
fn enqueue_document_ocr_job(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    sha256: String,
    byte_length: u64,
    profile: &DocumentOcrProfile,
    note: String,
) -> Result<DropFileReport> {
    let source_id =
        register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?;
    let job_id = format!("job-{}", Uuid::now_v7());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: production_id.to_owned(),
        source_id: source_id.clone(),
        original_path: file.path.clone(),
        original_sha256: sha256,
        original_byte_length: byte_length,
        logical_name: file.logical_name.clone(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::Document {
            lege_ocr: profile.lege_ocr.clone(),
            broker_bridge: profile.broker_bridge.clone(),
            broker_endpoint: profile.broker_endpoint.clone(),
            ocr: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: Some(job.id),
        logical_name: file.logical_name.clone(),
        modality: DropModality::Document,
        extracted_passages: 0,
        needs_adapter_processing: true,
        already_in_case: false,
        note,
    })
}

fn is_wav_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav") || ext.eq_ignore_ascii_case("wave"))
}

fn build_audio_profile(profile: &AudioIntakeProfile) -> AdapterProfile {
    AdapterProfile::Audio {
        broker_endpoint: profile.broker_endpoint.clone(),
        speech: ModelRef {
            id: profile.model_id.clone(),
            revision: profile.model_revision.clone(),
        },
        diarization: None,
        language: "auto".to_owned(),
        phone_band: false,
        level_split: false,
        gap_ms: 2_000,
    }
}

fn build_video_profile(profile: &VideoIntakeProfile) -> AdapterProfile {
    AdapterProfile::Video {
        broker_endpoint: profile.broker_endpoint.clone(),
        tier: VideoTier::Tier1,
        ocr: profile.ocr.as_ref().map(|(id, revision)| ModelRef {
            id: id.clone(),
            revision: revision.clone(),
        }),
        speech: profile.speech.as_ref().map(|(id, revision)| ModelRef {
            id: id.clone(),
            revision: revision.clone(),
        }),
        diarization: None,
        embedding: None,
        detector: None,
        caption: None,
        language: "auto".to_owned(),
        threshold: 0.30,
        gap_ms: 2_000,
        mute_gap_ms: DEFAULT_VIDEO_MUTE_GAP_MS,
        sample_gap_ms: 5_000,
        sample_dedup_ms: 250,
        detector_confidence: 0.25,
        caption_prompt: String::new(),
    }
}

fn ingest_audio_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    audio_profile: Option<&AudioIntakeProfile>,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
        let retry_profile = audio_profile
            .filter(|profile| is_wav_path(&file.path) || profile.ffmpeg_available)
            .map(|profile| (profile.artifacts_root.clone(), build_audio_profile(profile)));
        return reuse_existing_source_on_drop(
            store,
            case_id,
            file,
            sha256,
            byte_length,
            &existing,
            retry_profile,
        );
    }
    let source_id =
        register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?;
    if let Some(profile) = audio_profile
        && (is_wav_path(&file.path) || profile.ffmpeg_available)
    {
        let job_id = format!("job-{}", Uuid::now_v7());
        let request = AdapterJobRequest {
            schema_version: ADAPTER_PROTOCOL_VERSION,
            job_id: job_id.clone(),
            case_id: case_id.0.clone(),
            production_id: production_id.to_owned(),
            source_id: source_id.clone(),
            original_path: file.path.clone(),
            original_sha256: sha256,
            original_byte_length: byte_length,
            logical_name: file.logical_name.clone(),
            temporal_relation: TemporalRelationArg::Unknown,
            artifacts_dir: profile.artifacts_root.join(&job_id),
            profile: build_audio_profile(profile),
        };
        let request_json = serde_json::to_string_pretty(&request)?;
        let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
        return Ok(DropFileReport {
            source_id: Some(source_id),
            queued_job_id: Some(job.id),
            logical_name: file.logical_name.clone(),
            modality: DropModality::Audio,
            extracted_passages: 0,
            needs_adapter_processing: true,
            already_in_case: false,
            note: "Playable now; queued for native CPU speech transcription.".to_owned(),
        });
    }
    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: DropModality::Audio,
        extracted_passages: 0,
        needs_adapter_processing: true,
        already_in_case: false,
        note: "Audio recording attached and playable; check Tools -> Setup & Hardware to enable transcription.".to_owned(),
    })
}

fn ingest_video_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    video_profile: Option<&VideoIntakeProfile>,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
        let retry_profile = video_profile
            .map(|profile| (profile.artifacts_root.clone(), build_video_profile(profile)));
        return reuse_existing_source_on_drop(
            store,
            case_id,
            file,
            sha256,
            byte_length,
            &existing,
            retry_profile,
        );
    }
    let source_id =
        register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?;
    if let Some(profile) = video_profile {
        let job_id = format!("job-{}", Uuid::now_v7());
        let request = AdapterJobRequest {
            schema_version: ADAPTER_PROTOCOL_VERSION,
            job_id: job_id.clone(),
            case_id: case_id.0.clone(),
            production_id: production_id.to_owned(),
            source_id: source_id.clone(),
            original_path: file.path.clone(),
            original_sha256: sha256,
            original_byte_length: byte_length,
            logical_name: file.logical_name.clone(),
            temporal_relation: TemporalRelationArg::Unknown,
            artifacts_dir: profile.artifacts_root.join(&job_id),
            profile: build_video_profile(profile),
        };
        let request_json = serde_json::to_string_pretty(&request)?;
        let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
        let note = match (profile.ocr.is_some(), profile.speech.is_some()) {
            (true, true) => "Registered; queued for scenes, clock OCR, and soundtrack transcript.",
            (false, true) => "Registered; queued for scenes and soundtrack transcript.",
            (true, false) => "Registered; queued for scenes and clock OCR.",
            (false, false) => "Registered; queued for scene cuts and keyframes.",
        };
        return Ok(DropFileReport {
            source_id: Some(source_id),
            queued_job_id: Some(job.id),
            logical_name: file.logical_name.clone(),
            modality: DropModality::Video,
            extracted_passages: 0,
            needs_adapter_processing: true,
            already_in_case: false,
            note: note.to_owned(),
        });
    }
    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: DropModality::Video,
        extracted_passages: 0,
        needs_adapter_processing: true,
        already_in_case: false,
        note: "Video recording attached; install ffmpeg/ffprobe to extract scenes and soundtrack."
            .to_owned(),
    })
}

fn ingest_catalog_only_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
        store.relink_source(&existing.source_id, &file.path)?;
        return Ok(DropFileReport {
            source_id: Some(existing.source_id),
            queued_job_id: None,
            logical_name: file.logical_name.clone(),
            modality: file.modality,
            extracted_passages: 0,
            needs_adapter_processing: false,
            already_in_case: true,
            note: "Already cataloged in discovery inventory (path relinked).".to_owned(),
        });
    }
    let source_id =
        register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?;
    let note = match file.modality {
        DropModality::ProprietaryMedia => {
            "Cataloged in Discovery Inventory as unreadable proprietary media/player wrapper."
                .to_owned()
        }
        DropModality::SidecarData => {
            "Cataloged in Discovery Inventory as structured sidecar metadata.".to_owned()
        }
        _ => "Cataloged in Discovery Inventory.".to_owned(),
    };
    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: 0,
        needs_adapter_processing: false,
        already_in_case: false,
        note,
    })
}

/// One member extracted from a discovery ZIP archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedZipMember {
    /// Extracted file path on disk.
    pub path: PathBuf,
    /// Member path inside the archive, using forward slashes.
    pub member_name: String,
    /// Whether this member is itself a ZIP archive (never recursively unpacked).
    pub nested_archive: bool,
    /// Uncompressed byte length.
    pub byte_length: u64,
}

/// Maximum number of entries accepted from one discovery archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 500;
/// Maximum uncompressed bytes accepted for one archive entry (256 MiB).
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum total uncompressed bytes accepted from one archive (2 GiB).
pub const MAX_ARCHIVE_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum `word/document.xml` size parsed from a DOCX (50 MiB).
pub const MAX_DOCX_XML_BYTES: u64 = 50 * 1024 * 1024;
/// Maximum text read from one plain-text sidecar (64 MiB).
const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;

fn cpu_ocr_artifacts_root() -> PathBuf {
    std::env::temp_dir().join("gideon-cpu-ocr")
}

fn zip_error(error: zip::result::ZipError) -> Error {
    match error {
        zip::result::ZipError::Io(error) => Error::Io(error),
        other => Error::InvalidIntake(format!("zip archive error: {other}")),
    }
}

fn xml_unescape_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let tail = &rest[index..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let entity = &tail[1..end];
        let replacement = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        if let Some(character) = replacement {
            out.push(character);
            rest = &tail[end + 1..];
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Extracts the paragraphs of `word/document.xml` from a DOCX using pure Rust.
///
/// Runs of `<w:t>` inside each `<w:p>` are concatenated into one paragraph.
/// The embedded XML is refused above [`MAX_DOCX_XML_BYTES`] so a hostile file
/// cannot exhaust memory.
pub fn extract_docx_text(path: &Path) -> Result<Vec<String>> {
    use quick_xml::events::Event;

    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
    let mut entry = archive.by_name("word/document.xml").map_err(zip_error)?;
    if entry.size() > MAX_DOCX_XML_BYTES {
        return Err(Error::InvalidIntake(format!(
            "{}: word/document.xml is {} bytes (limit {MAX_DOCX_XML_BYTES})",
            path.display(),
            entry.size()
        )));
    }
    let mut xml = String::new();
    entry.read_to_string(&mut xml)?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut in_paragraph = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) if event.name().as_ref() == b"w:p" => {
                in_paragraph = true;
                current.clear();
            }
            Ok(Event::End(event)) if event.name().as_ref() == b"w:p" => {
                let paragraph = current.split_whitespace().collect::<Vec<_>>().join(" ");
                if !paragraph.is_empty() {
                    paragraphs.push(paragraph);
                }
                in_paragraph = false;
                current.clear();
            }
            Ok(Event::Empty(event)) if in_paragraph && event.name().as_ref() == b"w:tab" => {
                current.push(' ');
            }
            Ok(Event::GeneralRef(event)) if in_paragraph => {
                let raw = String::from_utf8_lossy(&event);
                current.push_str(&xml_unescape_text(&format!("&{raw};")));
            }
            Ok(Event::Text(event)) if in_paragraph => {
                current.push_str(&xml_unescape_text(&String::from_utf8_lossy(&event)));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => {
                return Err(Error::InvalidIntake(format!(
                    "{}: malformed document.xml: {error}",
                    path.display()
                )));
            }
        }
    }
    Ok(paragraphs)
}

/// Safely extracts the members of a discovery ZIP into `extract_dir`.
///
/// Refuses zip-slip paths (`enclosed_name`), more than
/// [`MAX_ARCHIVE_ENTRIES`] entries, entries above [`MAX_ARCHIVE_ENTRY_BYTES`],
/// or a total above [`MAX_ARCHIVE_TOTAL_BYTES`]. Nested `.zip` members are
/// extracted as ordinary files and flagged `nested_archive` so the caller can
/// catalog them without recursive unpacking.
pub fn extract_safe_zip_members(
    archive_path: &Path,
    extract_dir: &Path,
) -> Result<Vec<ExtractedZipMember>> {
    let file = File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(Error::InvalidIntake(format!(
            "{}: archive has {} entries (limit {MAX_ARCHIVE_ENTRIES})",
            archive_path.display(),
            archive.len()
        )));
    }
    std::fs::create_dir_all(extract_dir)?;
    let mut members = Vec::new();
    let mut total = 0_u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        let Some(name) = entry.enclosed_name() else {
            return Err(Error::InvalidIntake(format!(
                "{}: archive entry `{}` escapes the extraction directory",
                archive_path.display(),
                entry.name()
            )));
        };
        if entry.is_dir() {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170_000 == 0o120_000)
        {
            return Err(Error::InvalidIntake(format!(
                "{}: archive entry `{}` is a symbolic link",
                archive_path.display(),
                entry.name()
            )));
        }
        if entry.size() > MAX_ARCHIVE_ENTRY_BYTES {
            return Err(Error::InvalidIntake(format!(
                "{}: archive entry `{}` is {} bytes (limit {MAX_ARCHIVE_ENTRY_BYTES})",
                archive_path.display(),
                entry.name(),
                entry.size()
            )));
        }
        let target = extract_dir.join(&name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&target)?;
        let written = std::io::copy(&mut entry, &mut output)?;
        if written > MAX_ARCHIVE_ENTRY_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(Error::InvalidIntake(format!(
                "{}: archive entry `{}` exceeds {MAX_ARCHIVE_ENTRY_BYTES} bytes",
                archive_path.display(),
                entry.name()
            )));
        }
        total = total.saturating_add(written);
        if total > MAX_ARCHIVE_TOTAL_BYTES {
            let _ = std::fs::remove_file(&target);
            return Err(Error::InvalidIntake(format!(
                "{}: archive exceeds {MAX_ARCHIVE_TOTAL_BYTES} uncompressed bytes",
                archive_path.display()
            )));
        }
        let member_name = name
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(part) => Some(part.to_string_lossy()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        let nested_archive = target
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
        members.push(ExtractedZipMember {
            path: target,
            member_name,
            nested_archive,
            byte_length: written,
        });
    }
    Ok(members)
}

fn text_segment(text: String, page: Option<u32>, extractor: &str) -> NormalizedSegment {
    NormalizedSegment {
        id: format!("seg-{}", Uuid::now_v7()),
        locator: match page {
            Some(page) => format!("page {page}"),
            None => "text block".to_owned(),
        },
        page,
        start_ms: None,
        end_ms: None,
        bounding_box: None,
        content: vec![NormalizedContent {
            id: format!("cnt-{}", Uuid::now_v7()),
            kind: ContentKind::DocumentAssertion,
            text,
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
                extractor: extractor.to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            },
        }],
    }
}

fn chunk_text(text: &str, max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if current.len() + line.len() + 1 > max_chars && !current.trim().is_empty() {
            chunks.push(std::mem::take(&mut current).trim().to_owned());
        }
        if line.len() > max_chars {
            for piece in line.as_bytes().chunks(max_chars) {
                let piece = String::from_utf8_lossy(piece).trim().to_owned();
                if !piece.is_empty() {
                    chunks.push(piece);
                }
            }
            continue;
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        chunks.push(current.trim().to_owned());
    }
    chunks
}

fn read_text_limited(path: &Path) -> Result<String> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_TEXT_BYTES {
        return Err(Error::InvalidIntake(format!(
            "{} exceeds the {MAX_TEXT_BYTES}-byte text limit",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn ingest_text_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    texts: Vec<String>,
    extractor: &str,
    note: &str,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
        return reuse_existing_source_on_drop(
            store,
            case_id,
            file,
            sha256,
            byte_length,
            &existing,
            None,
        );
    }
    let segments: Vec<NormalizedSegment> = texts
        .into_iter()
        .filter(|text| !text.trim().is_empty())
        .enumerate()
        .map(|(index, text)| {
            let mut segment = text_segment(text, None, extractor);
            segment.locator = format!("block {}", index + 1);
            segment
        })
        .collect();
    let source_id = format!("source-{}", Uuid::now_v7());
    let passage_count = segments.len();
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
            integrity_status: IntegrityStatus::Available,
            disclosure_restriction: DisclosureRestriction::Unrestricted,
            segments,
        }],
        edges: Vec::new(),
    };
    store.import_normalized(&batch)?;
    store.relink_source(&source_id, &file.path)?;
    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: passage_count,
        needs_adapter_processing: false,
        already_in_case: false,
        note: note.to_owned(),
    })
}

fn ingest_sidecar_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let text = read_text_limited(&file.path)?;
    let chunks = chunk_text(&text, 4_000);
    if chunks.is_empty() {
        return ingest_catalog_only_file(store, case_id, production_id, file);
    }
    ingest_text_file(
        store,
        case_id,
        production_id,
        file,
        chunks,
        "utf8-text",
        "Indexed plain-text content; searchable immediately.",
    )
}

fn ingest_docx_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let paragraphs = extract_docx_text(&file.path)?;
    ingest_text_file(
        store,
        case_id,
        production_id,
        file,
        paragraphs,
        "docx-document-xml",
        "Extracted DOCX paragraphs; searchable immediately.",
    )
}

fn ingest_image_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
        let retry = Some((
            cpu_ocr_artifacts_root(),
            AdapterProfile::DocumentCpuOcr {
                language: "eng".to_owned(),
                dpi: 300,
                pages: Vec::new(),
            },
        ));
        return reuse_existing_source_on_drop(
            store,
            case_id,
            file,
            sha256,
            byte_length,
            &existing,
            retry,
        );
    }
    let source_id =
        register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?;
    let job = enqueue_cpu_ocr_job(
        store,
        case_id,
        production_id,
        file,
        &sha256,
        byte_length,
        &source_id,
        Vec::new(),
    )?;
    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: Some(job),
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: 0,
        needs_adapter_processing: true,
        already_in_case: false,
        note: "Image registered; queued for universal CPU OCR.".to_owned(),
    })
}

#[allow(clippy::too_many_arguments)]
fn enqueue_cpu_ocr_job(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    sha256: &str,
    byte_length: u64,
    source_id: &str,
    pages: Vec<u32>,
) -> Result<String> {
    let job_id = format!("job-{}", Uuid::now_v7());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: production_id.to_owned(),
        source_id: source_id.to_owned(),
        original_path: file.path.clone(),
        original_sha256: sha256.to_owned(),
        original_byte_length: byte_length,
        logical_name: file.logical_name.clone(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: cpu_ocr_artifacts_root().join(&job_id),
        profile: AdapterProfile::DocumentCpuOcr {
            language: "eng".to_owned(),
            dpi: 300,
            pages,
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
    Ok(job.id)
}

fn ingest_archive_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    vault_root: &Path,
    profiles: &IntakeProfiles,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    let archive_source_id = match store.source_by_sha256(case_id, &sha256)? {
        Some(existing) => existing.source_id,
        None => {
            register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?
        }
    };
    let extract_dir = vault_root
        .join("discovery-archives")
        .join(&sha256[..2.min(sha256.len())])
        .join(&sha256);
    let members = extract_safe_zip_members(&file.path, &extract_dir)?;
    let mut indexed = 0_usize;
    let mut cataloged = 0_usize;
    for member in &members {
        let modality = if member.nested_archive {
            DropModality::CatalogOnly
        } else {
            DropModality::from_path(&member.path)
        };
        if modality == DropModality::Unsupported {
            continue;
        }
        let logical_name = member
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("archive-member")
            .to_owned();
        let member_file = ScannedDropFile {
            path: member.path.clone(),
            logical_name,
            modality,
            byte_length: member.byte_length,
        };
        match ingest_one_file(
            store,
            case_id,
            production_id,
            &member_file,
            profiles,
            vault_root,
        ) {
            Ok(report) => {
                if let Some(source_id) = &report.source_id {
                    if let Ok((hash, length)) = hash_original(&member_file.path) {
                        let _ = store.record_delivery(
                            &case_id.0,
                            production_id,
                            source_id,
                            &member_file.logical_name,
                            Some(&member.path),
                            Some(&archive_source_id),
                            Some(&member.member_name),
                            &hash,
                            length,
                            StorageMode::Reference,
                        );
                    }
                }
                if report.extracted_passages > 0 {
                    indexed += 1;
                } else {
                    cataloged += 1;
                }
            }
            Err(_) => cataloged += 1,
        }
    }
    Ok(DropFileReport {
        source_id: Some(archive_source_id),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: indexed,
        needs_adapter_processing: false,
        already_in_case: false,
        note: format!(
            "Archive retained; {indexed} member(s) indexed and {cataloged} cataloged (nested archives are not unpacked)."
        ),
    })
}

pub(crate) fn ingest_one_file(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    profiles: &IntakeProfiles,
    vault_root: &Path,
) -> Result<DropFileReport> {
    match file.modality {
        DropModality::Document => ingest_document_fast_path(
            store,
            case_id,
            production_id,
            file,
            profiles.document_ocr.as_ref(),
        ),
        DropModality::Image => ingest_image_file(store, case_id, production_id, file),
        DropModality::Docx => ingest_docx_file(store, case_id, production_id, file),
        DropModality::Archive => {
            ingest_archive_file(store, case_id, production_id, file, vault_root, profiles)
        }
        DropModality::Audio => {
            ingest_audio_file(store, case_id, production_id, file, profiles.audio.as_ref())
        }
        DropModality::Video => {
            ingest_video_file(store, case_id, production_id, file, profiles.video.as_ref())
        }
        DropModality::SidecarData => ingest_sidecar_file(store, case_id, production_id, file),
        DropModality::ProprietaryMedia | DropModality::CatalogOnly => {
            ingest_catalog_only_file(store, case_id, production_id, file)
        }
        DropModality::Unsupported => Err(Error::InvalidIntake(format!(
            "unsupported discovery file `{}`",
            file.path.display()
        ))),
    }
}

fn register_zero_segment_source(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    sha256: &str,
    byte_length: u64,
) -> Result<String> {
    let source_id = format!("source-{}", Uuid::now_v7());
    let batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: source_id.clone(),
            production_id: production_id.to_owned(),
            logical_name: file.logical_name.clone(),
            media_type: file.modality.media_type(&file.path).to_owned(),
            source_kind: file.modality.source_kind(),
            temporal_relation: TemporalRelation::Unknown,
            sha256: sha256.to_owned(),
            byte_length,
            integrity_status: file.modality.integrity_status(),
            disclosure_restriction: crate::DisclosureRestriction::Unrestricted,
            segments: Vec::new(),
        }],
        edges: Vec::new(),
    };
    store.import_normalized(&batch)?;
    store.relink_source(&source_id, &file.path)?;
    Ok(source_id)
}

#[cfg(feature = "gui-liminal")]
fn ingest_pdf_with_exprim(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    ocr_profile: Option<&DocumentOcrProfile>,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if let Some(existing) = store.source_by_sha256(case_id, &sha256)? {
        let retry_profile = document_retry_profile(ocr_profile);
        return reuse_existing_source_on_drop(
            store,
            case_id,
            file,
            sha256,
            byte_length,
            &existing,
            retry_profile,
        );
    }
    let session = match exprim::RenderSession::open_path(&file.path, None) {
        Ok(session) => session,
        Err(error) => {
            let source_id = register_zero_segment_source(
                store,
                case_id,
                production_id,
                file,
                &sha256,
                byte_length,
            )?;
            let queued = match ocr_profile {
                Some(profile) => enqueue_gpu_ocr_for_source(
                    store,
                    case_id,
                    production_id,
                    file,
                    &sha256,
                    byte_length,
                    &source_id,
                    profile,
                )?,
                None => enqueue_cpu_ocr_job(
                    store,
                    case_id,
                    production_id,
                    file,
                    &sha256,
                    byte_length,
                    &source_id,
                    Vec::new(),
                )?,
            };
            return Ok(DropFileReport {
                source_id: Some(source_id),
                queued_job_id: Some(queued),
                logical_name: file.logical_name.clone(),
                modality: DropModality::Document,
                extracted_passages: 0,
                needs_adapter_processing: true,
                already_in_case: false,
                note: format!("Registered PDF and queued OCR (native inspection failed: {error})."),
            });
        }
    };

    let page_count = session.page_count();
    let source_id = format!("source-{}", Uuid::now_v7());
    let mut segments = Vec::new();
    let mut pending_pages: Vec<u32> = Vec::new();
    let mut page_rows: Vec<DocumentPageStatus> = Vec::new();
    let mut passage_count = 0_usize;

    for zero_based in 0..page_count {
        let page_num = zero_based + 1;
        let evidence = match exprim::page_text_evidence(&session, zero_based, 1000, 1000) {
            Ok(evidence) if evidence.trustworthy && !evidence.text.trim().is_empty() => evidence,
            _ => {
                pending_pages.push(page_num);
                page_rows.push(pending_page_row(&source_id, page_num));
                continue;
            }
        };
        let blocks = cluster_page_blocks(&evidence.text, &evidence.words);
        let page_bates = blocks
            .iter()
            .find_map(|(text, bbox)| {
                let in_margin = bbox.is_none_or(|[_, y, _, h]| y <= 0.14 || y + h >= 0.86);
                if in_margin {
                    detect_bates_stamp(text)
                } else {
                    None
                }
            })
            .or_else(|| detect_bates_stamp(&evidence.text));
        for (block_idx, (block_text, bbox)) in blocks.into_iter().enumerate() {
            let segment_id = format!("seg-{}", Uuid::now_v7());
            let content_id = format!("cnt-{}", Uuid::now_v7());
            let locator = match page_bates.as_deref() {
                Some(bates) => format!("Bates {bates} (page {page_num}, block {})", block_idx + 1),
                None => format!("page {page_num}, block {}", block_idx + 1),
            };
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
        page_rows.push(native_page_row(&source_id, page_num, &evidence.text));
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
            sha256: sha256.clone(),
            byte_length,
            integrity_status: IntegrityStatus::Available,
            disclosure_restriction: DisclosureRestriction::Unrestricted,
            segments,
        }],
        edges: Vec::new(),
    };
    store.import_normalized(&batch)?;
    store.relink_source(&source_id, &file.path)?;
    for row in &page_rows {
        store.upsert_document_page(case_id, row)?;
    }

    let queued_job_id = if pending_pages.is_empty() {
        None
    } else if let Some(profile) = ocr_profile {
        Some(enqueue_gpu_ocr_for_source(
            store,
            case_id,
            production_id,
            file,
            &sha256,
            byte_length,
            &source_id,
            profile,
        )?)
    } else {
        Some(enqueue_cpu_ocr_job(
            store,
            case_id,
            production_id,
            file,
            &sha256,
            byte_length,
            &source_id,
            pending_pages.clone(),
        )?)
    };

    let needs_adapter_processing = !pending_pages.is_empty();
    let note = if passage_count > 0 && pending_pages.is_empty() {
        format!(
            "Indexed {passage_count} native-text block(s) across {page_count} page(s) — searchable immediately."
        )
    } else if passage_count > 0 {
        format!(
            "Indexed {passage_count} native-text block(s); {} page(s) queued for OCR.",
            pending_pages.len()
        )
    } else {
        format!(
            "PDF ({page_count} page(s)) registered; {} page(s) queued for OCR.",
            pending_pages.len()
        )
    };

    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id,
        logical_name: file.logical_name.clone(),
        modality: DropModality::Document,
        extracted_passages: passage_count,
        needs_adapter_processing,
        already_in_case: false,
        note,
    })
}

#[cfg(feature = "gui-liminal")]
fn pending_page_row(source_id: &str, page_number: u32) -> DocumentPageStatus {
    DocumentPageStatus {
        source_id: source_id.to_owned(),
        page_number,
        extraction_state: "pending".to_owned(),
        extraction_method: None,
        extractor_version: None,
        word_count: None,
        last_error: None,
        processed_at: None,
    }
}

#[cfg(feature = "gui-liminal")]
fn native_page_row(source_id: &str, page_number: u32, text: &str) -> DocumentPageStatus {
    DocumentPageStatus {
        source_id: source_id.to_owned(),
        page_number,
        extraction_state: "native_text".to_owned(),
        extraction_method: Some("exprim-native".to_owned()),
        extractor_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        word_count: Some(u32::try_from(text.split_whitespace().count()).unwrap_or(u32::MAX)),
        last_error: None,
        processed_at: None,
    }
}

#[cfg(feature = "gui-liminal")]
fn document_retry_profile(
    ocr_profile: Option<&DocumentOcrProfile>,
) -> Option<(PathBuf, AdapterProfile)> {
    Some(match ocr_profile {
        Some(profile) => (
            profile.artifacts_root.clone(),
            AdapterProfile::Document {
                lege_ocr: profile.lege_ocr.clone(),
                broker_bridge: profile.broker_bridge.clone(),
                broker_endpoint: profile.broker_endpoint.clone(),
                ocr: ModelRef {
                    id: profile.model_id.clone(),
                    revision: profile.model_revision.clone(),
                },
            },
        ),
        None => (
            cpu_ocr_artifacts_root(),
            AdapterProfile::DocumentCpuOcr {
                language: "eng".to_owned(),
                dpi: 300,
                pages: Vec::new(),
            },
        ),
    })
}

#[cfg(feature = "gui-liminal")]
#[allow(clippy::too_many_arguments)]
fn enqueue_gpu_ocr_for_source(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
    sha256: &str,
    byte_length: u64,
    source_id: &str,
    profile: &DocumentOcrProfile,
) -> Result<String> {
    let job_id = format!("job-{}", Uuid::now_v7());
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job_id.clone(),
        case_id: case_id.0.clone(),
        production_id: production_id.to_owned(),
        source_id: source_id.to_owned(),
        original_path: file.path.clone(),
        original_sha256: sha256.to_owned(),
        original_byte_length: byte_length,
        logical_name: file.logical_name.clone(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: profile.artifacts_root.join(&job_id),
        profile: AdapterProfile::Document {
            lege_ocr: profile.lege_ocr.clone(),
            broker_bridge: profile.broker_bridge.clone(),
            broker_endpoint: profile.broker_endpoint.clone(),
            ocr: ModelRef {
                id: profile.model_id.clone(),
                revision: profile.model_revision.clone(),
            },
        },
    };
    let request_json = serde_json::to_string_pretty(&request)?;
    let job = store.enqueue_intake_job(&NewIntakeJob { request_json })?;
    Ok(job.id)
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

#[allow(dead_code)]
fn register_browsable_media(
    store: &mut Store,
    case_id: &CaseId,
    production_id: &str,
    file: &ScannedDropFile,
) -> Result<DropFileReport> {
    let (sha256, byte_length) = hash_original(&file.path)?;
    if file.modality == DropModality::Unsupported {
        return Err(Error::InvalidIntake(format!(
            "unsupported discovery file `{}`",
            file.path.display()
        )));
    }
    let summary_text = match file.modality {
        DropModality::Document => "Document attached; enable GPU OCR to extract text.".to_owned(),
        DropModality::Image => "Image attached; queued for universal CPU OCR.".to_owned(),
        DropModality::Docx => "DOCX attached; extracting paragraph text.".to_owned(),
        DropModality::Archive => "Archive attached; members extracted safely.".to_owned(),
        DropModality::Audio => {
            "Audio recording attached and playable; run audio adapter to transcribe.".to_owned()
        }
        DropModality::Video => {
            "Video recording attached; run video adapter for scenes, clock OCR, and transcript."
                .to_owned()
        }
        DropModality::ProprietaryMedia => {
            "Proprietary media/player wrapper cataloged as unreadable in discovery inventory."
                .to_owned()
        }
        DropModality::SidecarData => {
            "Structured sidecar metadata cataloged in discovery inventory.".to_owned()
        }
        DropModality::CatalogOnly => {
            "Unrecognized file type cataloged in discovery inventory without text extraction."
                .to_owned()
        }
        DropModality::Unsupported => unreachable!(),
    };
    let source_id =
        register_zero_segment_source(store, case_id, production_id, file, &sha256, byte_length)?;

    Ok(DropFileReport {
        source_id: Some(source_id),
        queued_job_id: None,
        logical_name: file.logical_name.clone(),
        modality: file.modality,
        extracted_passages: 0,
        needs_adapter_processing: true,
        already_in_case: false,
        note: summary_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    fn open_case(store: &mut Store) -> (CaseId, String) {
        let opened = store
            .open_case(&crate::ProposedCase {
                id: Some("case-drop-tests".to_owned()),
                name: "State v. Drop".to_owned(),
                reference: None,
                jurisdiction: None,
                production: None,
            })
            .expect("case");
        let case_id = CaseId(opened.id);
        let production = store
            .open_production(
                &case_id,
                &crate::ProposedProduction {
                    id: Some("prod-drop-tests".to_owned()),
                    label: "Production 1".to_owned(),
                    received_at: None,
                    producing_party: None,
                    notes: None,
                },
            )
            .expect("production");
        (case_id, production.id)
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).expect("create zip");
        let mut writer = zip::ZipWriter::new(file);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer.start_file(*name, options).expect("start entry");
            writer.write_all(bytes).expect("write entry");
        }
        writer.finish().expect("finish zip");
    }

    fn plan_for(files: Vec<ScannedDropFile>) -> DiscoveryDropPlan {
        DiscoveryDropPlan {
            suggested_production_label: "Discovery".to_owned(),
            files,
            skipped: Vec::new(),
        }
    }

    fn scanned(path: PathBuf) -> ScannedDropFile {
        let byte_length = std::fs::metadata(&path).expect("metadata").len();
        let logical_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("original")
            .to_owned();
        ScannedDropFile {
            modality: DropModality::from_path(&path),
            path,
            logical_name,
            byte_length,
        }
    }

    #[test]
    fn docx_paragraphs_are_extracted_from_document_xml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("motion.docx");
        let xml = br#"<?xml version="1.0"?>
            <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:body>
                <w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:t xml:space="preserve"> world &amp; counsel</w:t></w:r></w:p>
                <w:p><w:r><w:t>Second paragraph</w:t></w:r></w:p>
                <w:p></w:p>
              </w:body>
            </w:document>"#;
        write_zip(&path, &[("word/document.xml", xml)]);
        let paragraphs = extract_docx_text(&path).expect("docx text");
        assert_eq!(
            paragraphs,
            vec![
                "Hello world & counsel".to_owned(),
                "Second paragraph".to_owned()
            ]
        );
    }

    #[test]
    fn safe_zip_extraction_rejects_zip_slip_and_does_not_recurse() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inner = dir.path().join("inner.zip");
        write_zip(&inner, &[("deep.txt", b"nested")]);
        let inner_bytes = std::fs::read(&inner).expect("read inner");
        let archive = dir.path().join("discovery.zip");
        write_zip(
            &archive,
            &[
                ("evidence/a.txt", b"hello"),
                ("bundle/inner.zip", &inner_bytes),
            ],
        );
        let extract_dir = dir.path().join("out");
        let members = extract_safe_zip_members(&archive, &extract_dir).expect("extract");
        assert_eq!(members.len(), 2);
        let nested = members
            .iter()
            .find(|member| member.member_name == "bundle/inner.zip")
            .expect("nested member");
        assert!(nested.nested_archive);
        assert!(!extract_dir.join("deep.txt").exists());

        let evil = dir.path().join("evil.zip");
        write_zip(&evil, &[("../escape.txt", b"escape")]);
        assert!(extract_safe_zip_members(&evil, &dir.path().join("evil-out")).is_err());
        assert!(!dir.path().join("escape.txt").exists());
    }

    #[test]
    fn plain_text_is_indexed_and_unknown_extensions_are_cataloged() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("notes.txt"),
            b"The defendant arrived at 9pm and signed the log.",
        )
        .expect("write txt");
        std::fs::write(dir.path().join("ledger.xlsx"), b"fake-xlsx-bytes").expect("write xlsx");

        let plan = scan_discovery_paths(&[dir.path().to_path_buf()], "2026-01-01").expect("scan");
        assert!(
            plan.files
                .iter()
                .any(|file| file.logical_name == "ledger.xlsx"
                    && file.modality == DropModality::CatalogOnly)
        );

        let mut store = Store::in_memory().expect("store");
        let (case_id, production) = open_case(&mut store);
        let outcome = ingest_drop_plan_with_profiles(
            &mut store,
            &case_id,
            &production,
            "Production 1",
            &plan,
            &IntakeProfiles::default(),
        )
        .expect("ingest");
        assert!(outcome.extracted_passages >= 1);
        let hits = store.search(&case_id, "defendant", 10).expect("search");
        assert!(!hits.is_empty(), "plain text should be searchable");

        let ledger = store.discovery_ledger(&case_id).expect("ledger");
        let xlsx = ledger
            .iter()
            .find(|item| item.source == "ledger.xlsx")
            .expect("xlsx cataloged");
        assert_eq!(xlsx.integrity_status, "available");
        assert_eq!(xlsx.source_kind, "other");
    }

    #[test]
    fn damaged_pdf_is_isolated_while_valid_sibling_is_indexed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let damaged = dir.path().join("damaged.pdf");
        std::fs::write(&damaged, b"%PDF-1.4 this is not a real pdf object stream").expect("pdf");
        let sibling = dir.path().join("sibling.txt");
        std::fs::write(&sibling, b"Searchable sibling content about the warrant.").expect("txt");

        let plan = plan_for(vec![scanned(damaged), scanned(sibling)]);
        let mut store = Store::in_memory().expect("store");
        let (case_id, production) = open_case(&mut store);
        let outcome = ingest_drop_plan_with_profiles(
            &mut store,
            &case_id,
            &production,
            "Production 1",
            &plan,
            &IntakeProfiles::default(),
        )
        .expect("ingest");
        assert_eq!(outcome.files.len(), 2);
        let txt = outcome
            .files
            .iter()
            .find(|report| report.logical_name == "sibling.txt")
            .expect("txt report");
        assert!(txt.source_id.is_some());
        assert!(txt.extracted_passages >= 1);
        let pdf = outcome
            .files
            .iter()
            .find(|report| report.logical_name == "damaged.pdf")
            .expect("pdf report");
        assert!(!pdf.note.is_empty());
        assert!(!pdf.note.starts_with("Failed:"));
        let hits = store.search(&case_id, "warrant", 10).expect("search");
        assert!(!hits.is_empty());
    }
}
