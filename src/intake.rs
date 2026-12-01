//! Persistent application-level intake jobs and source locations.

use std::path::PathBuf;

use serde::Serialize;

use crate::CaseId;

/// Durable intake lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeJobState {
    /// Waiting for the local coordinator.
    Queued,
    /// Adapter process is active.
    Running,
    /// Adapter output is being validated and imported.
    Importing,
    /// Result and locations were committed.
    Completed,
    /// Attempt ended with a visible error.
    Failed,
    /// The process ended without a terminal update, normally on application restart.
    Interrupted,
}

impl IntakeJobState {
    /// Stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Importing => "importing",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "importing" => Some(Self::Importing),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

/// New persistent job created from a validated adapter request.
#[derive(Debug, Clone)]
pub struct NewIntakeJob {
    /// Serialized [`evidence_adapter_protocol::AdapterJobRequest`].
    pub request_json: String,
}

/// One queue row returned to application frontends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IntakeJob {
    /// Stable job identifier.
    pub id: String,
    /// Owning case.
    pub case_id: CaseId,
    /// Owning production.
    pub production_id: String,
    /// Reserved source identifier.
    pub source_id: String,
    /// `document`, `audio`, or `video`.
    pub modality: String,
    /// Stable profile label.
    pub profile: String,
    /// Referenced original.
    pub original_path: PathBuf,
    /// Preflight SHA-256 of the original.
    pub original_sha256: String,
    /// Preflight byte length of the original.
    pub original_byte_length: u64,
    /// Source display name.
    pub logical_name: String,
    /// Exact adapter request JSON.
    pub request_json: String,
    /// Attempt artifact directory.
    pub artifact_dir: PathBuf,
    /// Current lifecycle state.
    pub state: IntakeJobState,
    /// One-based attempt number.
    pub attempt: u32,
    /// Current adapter stage.
    pub stage: Option<String>,
    /// Completed stage units.
    pub progress_completed: Option<u64>,
    /// Total stage units.
    pub progress_total: Option<u64>,
    /// Current operator-facing message.
    pub message: Option<String>,
    /// Terminal diagnostic for failed/interrupted work.
    pub error: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Attempt start timestamp.
    pub started_at: Option<String>,
    /// Terminal timestamp.
    pub finished_at: Option<String>,
}

/// One retained processing artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IntakeArtifact {
    /// Owning job.
    pub job_id: String,
    /// Stable artifact kind.
    pub kind: String,
    /// Local artifact path.
    pub path: PathBuf,
    /// Optional SHA-256.
    pub sha256: Option<String>,
}

/// Summary of an original already registered in a case under a given SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingSourceByHash {
    /// Existing source identifier.
    pub source_id: String,
    /// Production that already holds the source.
    pub production_id: String,
    /// Production display label.
    pub production_label: String,
    /// Registered logical filename.
    pub logical_name: String,
    /// Registered source kind.
    pub source_kind: crate::SourceKind,
    /// Exact byte length of the original.
    pub byte_length: u64,
    /// Number of extracted segments already attached to this source.
    pub segment_count: u64,
    /// Whether a primary intake job for this source is queued, running, or importing.
    pub has_active_job: bool,
    /// Whether a primary intake job for this source has already completed.
    pub has_completed_job: bool,
}

/// Local path registered for an imported source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceLocation {
    /// Source identifier.
    pub source_id: String,
    /// Owning case.
    pub case_id: CaseId,
    /// Current reference-in-place path.
    pub path: PathBuf,
    /// Last successful hash/length verification timestamp.
    pub last_verified_at: String,
}

/// One existing audio or video source eligible for multi-camera audio sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncCandidateRow {
    /// Source identifier.
    pub source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Owning production display label.
    pub production_label: String,
    /// Source filename / logical display name.
    pub logical_name: String,
    /// `audio` or `video`.
    pub source_kind: String,
    /// Hash-verified local path from `source_locations`.
    pub path: PathBuf,
    /// Lowercase SHA-256 of the untouched original.
    pub sha256: String,
    /// Byte length of the untouched original.
    pub byte_length: u64,
}

/// One `temporally_overlaps` alignment edge touching a selected source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceAlignmentSummary {
    /// Edge identifier.
    pub edge_id: String,
    /// Partner recording's source identifier.
    pub partner_source_id: String,
    /// Partner recording's logical display name.
    pub partner_name: String,
    /// Extractor name (`audio_cross_correlation`, etc.).
    pub extractor: String,
    /// Human-readable measurement rationale (includes measured offset in ms).
    pub rationale: String,
    /// Review state (`suggested`, `reviewed`, `verified`, `rejected`).
    pub review_state: String,
}

/// Summary of one video's Tier 1 retained stills and visual-finder indexing status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VisualIndexCandidate {
    /// Original video source identifier.
    pub video_source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Owning production display label.
    pub production_label: String,
    /// Video filename / logical display name.
    pub logical_name: String,
    /// Total derived stills retained on disk for this video.
    pub total_stills: u32,
    /// Stills already indexed in `keyframe_embeddings` for the active model.
    pub indexed_stills: u32,
    /// Stills still waiting to be embedded.
    pub unindexed_stills: u32,
}

/// One chronological, unscored visual search hit enriched with local still
/// preview metadata for the desktop viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VisualSearchHit {
    /// Core kernel hit (original hash, locator, still hash, review state; never a score).
    pub hit: crate::KeyframeHit,
    /// Owning original video source identifier.
    pub video_source_id: String,
    /// Retained still JPEG path on disk, when available.
    pub still_path: Option<PathBuf>,
    /// Start timestamp on the original video timeline, in milliseconds.
    pub start_ms: Option<u64>,
    /// End timestamp on the original video timeline, in milliseconds.
    pub end_ms: Option<u64>,
}

/// Summary of one audio or video recording's transcript and anonymous speaker
/// diarization status inside a case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiarizeCandidateRow {
    /// Existing audio or video source identifier.
    pub source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Owning production display label.
    pub production_label: String,
    /// Display filename / logical name.
    pub logical_name: String,
    /// Broad modality (`"audio"` or `"video"`).
    pub source_kind: String,
    /// Number of timed transcript statement segments on this recording.
    pub statement_count: u32,
    /// Number of transcript segments that already carry a diarization observation.
    pub diarized_count: u32,
}

/// Summary of one video's Tier 1 retained stills and full-frame scene-text OCR status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SceneOcrCandidateRow {
    /// Original video source identifier.
    pub video_source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Owning production display label.
    pub production_label: String,
    /// Video filename / logical display name.
    pub logical_name: String,
    /// Total derived stills retained on disk for this video.
    pub total_stills: u32,
    /// Stills a scene-text OCR pass has examined, whether or not it found text.
    pub scanned_stills: u32,
    /// Stills no scene-text OCR pass has examined yet.
    pub pending_stills: u32,
}

/// Summary of one audio or video recording's non-speech acoustic event tagging status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AcousticEventCandidateRow {
    /// Existing audio or video source identifier.
    pub source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Owning production display label.
    pub production_label: String,
    /// Display filename / logical name.
    pub logical_name: String,
    /// Broad modality (`"audio"` or `"video"`).
    pub source_kind: String,
    /// Number of `audio_events` observations already recorded on this source.
    pub event_count: u32,
    /// Whether this recording has already completed an `audio_events` job.
    pub scanned: bool,
}

/// Summary of one video's Tier 1 retained stills and bounded VLM scene skim status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptionCandidateRow {
    /// Original video source identifier.
    pub video_source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Owning production display label.
    pub production_label: String,
    /// Video filename / logical display name.
    pub logical_name: String,
    /// Total derived stills retained on disk for this video.
    pub total_stills: u32,
    /// Stills a VLM scene skim pass has examined, whether or not it kept a caption.
    pub captioned_stills: u32,
    /// Stills no VLM scene skim pass has examined yet.
    pub pending_stills: u32,
}
