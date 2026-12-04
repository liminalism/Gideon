//! Versioned, adapter-neutral process contract for persistent intake jobs.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Current request/result schema.
pub const ADAPTER_PROTOCOL_VERSION: u32 = 1;

/// Installed pack identifier frontends prefer for `transcribe_audio` when the
/// broker offers more than one: NVIDIA `parakeet-tdt-0.6b-v3` (int8 ONNX via
/// native `sherpa-onnx`), a 25-language (including English and Spanish)
/// word-timed CPU model with zero Python runtime dependencies.
pub const DEFAULT_SPEECH_MODEL: &str = "parakeet-tdt-0.6b-v3";

/// Optional secondary multilingual speech pack (`sherpa-onnx` Whisper int8 ONNX)
/// covering 99 languages (including Mandarin, Arabic, Vietnamese, Korean,
/// Tagalog, Haitian Creole) and explicit language forcing / code-switching.
pub const WHISPER_MULTILINGUAL_MODEL: &str = "whisper-multilingual";

/// Installed pack identifier frontends prefer for `embed_image` and `embed_text`:
/// Google `siglip2-base-patch16-384` (int8 ONNX, Apache-2.0, 768-D embeddings).
pub const DEFAULT_EMBED_MODEL: &str = "siglip2-base-patch16-384";

/// Installed pack identifier frontends prefer for `diarize_audio`:
/// `speaker-turns` (`sherpa-onnx` PyAnnote Segmentation 3.0 + WeSpeaker ResNet34-LM).
pub const DEFAULT_DIARIZATION_MODEL: &str = "speaker-turns";

/// Installed pack identifier frontends prefer for `tag_audio_events`:
/// `acoustic-events` (CED-Small AudioSet int8 ONNX on CPU).
pub const DEFAULT_ACOUSTIC_MODEL: &str = "acoustic-events";

/// Installed pack identifier frontends prefer for `caption_image`:
/// `vlm-scene` (Qwen2.5-VL-3B-Instruct Q4_K_M GGUF + mmproj via bundled `llama-server`).
pub const DEFAULT_CAPTION_MODEL: &str = "vlm-scene";

/// Default minimum confidence for non-speech acoustic event observations.
pub const DEFAULT_ACOUSTIC_MIN_CONFIDENCE: f64 = 0.35;

const fn default_acoustic_min_confidence() -> f64 {
    DEFAULT_ACOUSTIC_MIN_CONFIDENCE
}

/// Default sustained audio silence threshold in milliseconds for Tier 1 BWC mute detection.
pub const DEFAULT_VIDEO_MUTE_GAP_MS: u64 = 3_000;
/// Default working mono sample rate for multi-camera audio cross-correlation.
pub const DEFAULT_SYNC_WORK_RATE_HZ: u32 = 4_000;
/// Default minimum normalized cross-correlation peak for audio sync.
pub const DEFAULT_SYNC_MIN_PEAK: f64 = 0.2;
/// Default minimum prominence over background RMS for audio sync.
pub const DEFAULT_SYNC_MIN_PROMINENCE: f64 = 8.0;

const fn default_video_mute_gap_ms() -> u64 {
    DEFAULT_VIDEO_MUTE_GAP_MS
}

const fn default_sync_work_rate_hz() -> u32 {
    DEFAULT_SYNC_WORK_RATE_HZ
}

const fn default_sync_min_peak() -> f64 {
    DEFAULT_SYNC_MIN_PEAK
}

const fn default_sync_min_prominence() -> f64 {
    DEFAULT_SYNC_MIN_PROMINENCE
}

const fn default_detector_confidence() -> f64 {
    0.25
}

fn default_ocr_language() -> String {
    "eng".to_owned()
}

const fn default_ocr_dpi() -> u32 {
    300
}

/// Immutable identity of a checksum-pinned broker model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    /// Installed model-pack identifier.
    pub id: String,
    /// Exact model/export revision.
    pub revision: String,
}

/// One existing audio or video recording included in a multi-camera audio sync pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCandidate {
    /// Existing source identifier in the case.
    pub source_id: String,
    /// Display name used verbatim in proposed edge rationales.
    pub logical_name: String,
    /// Path to the untouched original on disk.
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the untouched original.
    pub sha256: String,
    /// Byte length of the untouched original.
    pub byte_length: u64,
}

/// One existing derived keyframe still JPEG included in an additive visual-indexing pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedStillCandidate {
    /// Existing derived still source identifier (`derived_from` a video in the case).
    pub source_id: String,
    /// Path to the retained still JPEG on disk.
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the retained still JPEG.
    pub sha256: String,
    /// Byte length of the retained still JPEG.
    pub byte_length: u64,
}

/// One existing timed transcript statement segment to align against anonymous
/// speaker turns during an additive diarization pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiarizeSegmentRef {
    /// Existing `source_segments.id` row in the case.
    pub segment_id: String,
    /// Existing `content.id` (`kind = 'statement'`) attached to `segment_id`.
    pub statement_content_id: String,
    /// Exact original timeline locator string.
    pub locator: String,
    /// Start offset on the original timeline, in milliseconds.
    pub start_ms: u64,
    /// End offset on the original timeline, in milliseconds.
    pub end_ms: u64,
}

/// One existing audio or video recording targeted by an additive diarization pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiarizeTarget {
    /// Existing source identifier in the case.
    pub source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Path to the untouched original audio or video on disk.
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the untouched original.
    pub sha256: String,
    /// Byte length of the untouched original.
    pub byte_length: u64,
    /// Display name in the case.
    pub logical_name: String,
    /// Original modality (`"audio"` or `"video"`).
    pub source_kind: String,
    /// Already-imported timed transcript statements that lack a diarization observation.
    pub segments: Vec<DiarizeSegmentRef>,
}

/// One retained Tier 1 derived still JPEG anchored to its parent video scene
/// segment, targeted by an additive visual observation pass (full-frame
/// scene-text OCR or bounded VLM scene skim captioning).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillObservationTarget {
    /// Existing derived still source identifier (`derived_from` `video_source_id`).
    pub still_source_id: String,
    /// Parent original video source identifier in the case.
    pub video_source_id: String,
    /// Owning production identifier of the parent video.
    pub production_id: String,
    /// Existing scene `source_segments.id` row on the parent video.
    pub segment_id: String,
    /// Exact original timeline locator string on the parent video.
    pub locator: String,
    /// Inclusive scene start on the original video timeline, in milliseconds.
    pub start_ms: u64,
    /// Exclusive scene end on the original video timeline, in milliseconds.
    pub end_ms: u64,
    /// Path to the retained still JPEG on disk.
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the retained still JPEG.
    pub sha256: String,
    /// Byte length of the retained still JPEG.
    pub byte_length: u64,
}

/// One existing audio or video recording targeted by an additive non-speech
/// acoustic event tagging pass (sirens, gunshots, shouting, glass breaking, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcousticTarget {
    /// Existing source identifier in the case.
    pub source_id: String,
    /// Owning production identifier.
    pub production_id: String,
    /// Path to the untouched original audio or video on disk.
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the untouched original.
    pub sha256: String,
    /// Byte length of the untouched original.
    pub byte_length: u64,
    /// Display name in the case.
    pub logical_name: String,
    /// Original modality (`"audio"` or `"video"`).
    pub source_kind: String,
}

/// Relationship between creation of a source and the investigated event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemporalRelationArg {
    /// Captured during the event.
    Contemporaneous,
    /// Created after the event.
    AfterEvent,
    /// Contains both contemporaneous and later material.
    Mixed,
    /// Not yet classified by a person.
    Unknown,
}

/// Video processing depth selected by the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoTier {
    /// Scenes, recording gaps, clock OCR and soundtrack transcription.
    Tier1,
    /// Tier 1 plus embeddings, detections and bounded scene captions.
    Overnight,
}

/// Modality-specific, fully resolved execution profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "modality", rename_all = "snake_case")]
#[allow(
    clippy::large_enum_variant,
    reason = "serialized process contract parsed once per durable job"
)]
pub enum AdapterProfile {
    /// Lege PDF/DocIR processing through brokered TensorRT OCR.
    Document {
        /// Packaged Lege CLI.
        lege_ocr: PathBuf,
        /// Lege-protocol-to-Evidence-broker bridge executable.
        broker_bridge: PathBuf,
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// OCR model selected from the broker.
        ocr: ModelRef,
    },
    /// Universal non-NVIDIA CPU OCR using embedded `lege-ocr` and `exprim`.
    DocumentCpuOcr {
        /// Language hint (e.g., `"eng"`, `"spa"`).
        #[serde(default = "default_ocr_language")]
        language: String,
        /// Rasterization DPI for PDF pages requiring OCR (defaults to 300).
        #[serde(default = "default_ocr_dpi")]
        dpi: u32,
        /// Optional 1-based page numbers to OCR (empty = all pages needing OCR / standalone image).
        #[serde(default)]
        pages: Vec<u32>,
    },
    /// Audio transcription and deterministic signal observations.
    Audio {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Speech-recognition model pack. Durable requests written before the
        /// Whisper default was retired still name this field `whisper`.
        #[serde(alias = "whisper")]
        speech: ModelRef,
        /// Optional anonymous speaker diarization pack (`speaker-turns`).
        #[serde(default)]
        diarization: Option<ModelRef>,
        /// Language hint.
        language: String,
        /// Apply telephone band limiting to the working copy.
        phone_band: bool,
        /// Emit near/far level observations.
        level_split: bool,
        /// Minimum recording hole retained as a gap.
        gap_ms: u64,
    },
    /// Video scene, soundtrack and optional overnight visual processing.
    Video {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Selected processing tier.
        tier: VideoTier,
        /// Optional clock OCR model (`None` on CPU-only installations).
        #[serde(default)]
        ocr: Option<ModelRef>,
        /// Optional soundtrack speech-recognition model (`whisper` in older requests).
        #[serde(default, alias = "whisper")]
        speech: Option<ModelRef>,
        /// Optional anonymous speaker diarization pack (`speaker-turns`).
        #[serde(default)]
        diarization: Option<ModelRef>,
        /// Embedding model for the scoped overnight visual finder pass.
        #[serde(default)]
        embedding: Option<ModelRef>,
        /// Optional detector model (retired from default overnight scope; kept for backward compatibility).
        #[serde(default)]
        detector: Option<ModelRef>,
        /// Optional caption model (retired from default overnight scope; kept for backward compatibility).
        #[serde(default)]
        caption: Option<ModelRef>,
        /// Language hint for OCR and speech.
        language: String,
        /// ffmpeg scene-cut threshold.
        threshold: f64,
        /// Minimum recording gap.
        gap_ms: u64,
        /// Minimum sustained PCM audio silence while video continues (`0` disables).
        #[serde(default = "default_video_mute_gap_ms")]
        mute_gap_ms: u64,
        /// Longest interval between retained finder frames.
        sample_gap_ms: u64,
        /// Deduplication interval for adjacent samples.
        sample_dedup_ms: u64,
        /// Minimum detector confidence (legacy/optional).
        #[serde(default = "default_detector_confidence")]
        detector_confidence: f64,
        /// Bounded caption instruction (legacy/optional).
        #[serde(default)]
        caption_prompt: String,
    },
    /// Cross-source multi-camera audio alignment (pure-Rust FFT, zero models).
    VideoSync {
        /// Candidate audio/video recordings to correlate pairwise (at least 2).
        sources: Vec<SyncCandidate>,
        /// Ordered `(from_source_id, to_source_id)` pairs already linked by
        /// `temporally_overlaps` in the case and skipped on this run.
        #[serde(default)]
        skip_pairs: Vec<(String, String)>,
        /// Initial working mono sample rate in Hz (auto-stepped down for long files).
        #[serde(default = "default_sync_work_rate_hz")]
        work_rate_hz: u32,
        /// Optional lag cap in milliseconds; `None` searches the full overlap.
        #[serde(default)]
        max_lag_ms: Option<u64>,
        /// Minimum normalized cross-correlation coefficient.
        #[serde(default = "default_sync_min_peak")]
        min_peak: f64,
        /// Minimum peak prominence over background RMS.
        #[serde(default = "default_sync_min_prominence")]
        min_prominence: f64,
    },
    /// Additive visual finder indexing over already-extracted derived still JPEGs.
    VideoEmbed {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Checksum-pinned visual embedding model pack (`siglip2-base-patch16-384`).
        embedding: ModelRef,
        /// Retained derived still JPEGs to embed (already imported via Tier 1).
        stills: Vec<EmbedStillCandidate>,
    },
    /// Additive anonymous speaker diarization (`SPEAKER_nn`) aligned onto
    /// already-imported audio or video transcript statements.
    AudioDiarize {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Checksum-pinned diarization model pack (`speaker-turns`).
        diarization: ModelRef,
        /// Already-transcribed audio/video recordings and their statement segments.
        targets: Vec<DiarizeTarget>,
    },
    /// Additive full-frame scene-text OCR over already-extracted Tier 1 video
    /// stills (street signs, cruiser numbers, storefronts, readable plates),
    /// reusing the installed `turbo-ocr` broker pack.
    VideoSceneOcr {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Checksum-pinned OCR model pack (`turbo-ocr`).
        ocr: ModelRef,
        /// Language hint for OCR recognition.
        language: String,
        /// Retained derived still JPEGs anchored to their parent video scenes.
        stills: Vec<StillObservationTarget>,
    },
    /// Additive non-speech acoustic event tagging (sirens, gunshots, shouting,
    /// glass breaking, alarms, crying) over already-imported audio/video originals.
    AudioEvents {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Checksum-pinned acoustic event model pack (`acoustic-events`).
        acoustic: ModelRef,
        /// Existing audio/video recordings to scan.
        targets: Vec<AcousticTarget>,
        /// Minimum model confidence required to emit a suggested observation.
        #[serde(default = "default_acoustic_min_confidence")]
        min_confidence: f64,
    },
    /// Additive bounded-vocabulary VLM scene skim captioning over already-extracted
    /// Tier 1 video stills (`point-never-assert` navigation hints indexed into FTS).
    VideoCaption {
        /// Local Evidence broker endpoint.
        broker_endpoint: String,
        /// Checksum-pinned multimodal VLM model pack (`vlm-scene`).
        caption: ModelRef,
        /// Bounded visible-feature prompt instruction.
        prompt: String,
        /// Retained derived still JPEGs anchored to their parent video scenes.
        stills: Vec<StillObservationTarget>,
    },
}

impl AdapterProfile {
    /// Whether this profile invokes any model served by the local inference broker.
    #[must_use]
    pub const fn requires_broker(&self) -> bool {
        match self {
            Self::Document { .. }
            | Self::Audio { .. }
            | Self::VideoEmbed { .. }
            | Self::AudioDiarize { .. }
            | Self::VideoSceneOcr { .. }
            | Self::AudioEvents { .. }
            | Self::VideoCaption { .. } => true,
            Self::Video {
                ocr,
                speech,
                diarization,
                embedding,
                detector,
                caption,
                ..
            } => {
                ocr.is_some()
                    || speech.is_some()
                    || diarization.is_some()
                    || embedding.is_some()
                    || detector.is_some()
                    || caption.is_some()
            }
            Self::VideoSync { .. } | Self::DocumentCpuOcr { .. } => false,
        }
    }

    /// Whether this profile produces an edges-only batch without new sources
    /// or source-location records (cross-source alignment on already-imported originals).
    #[must_use]
    pub const fn is_edges_only(&self) -> bool {
        matches!(self, Self::VideoSync { .. })
    }

    /// Whether this profile writes only keyframe finder vectors over already-imported
    /// derived stills (no new sources, segments, or edges).
    #[must_use]
    pub const fn is_index_only(&self) -> bool {
        matches!(self, Self::VideoEmbed { .. })
    }

    /// Whether this profile appends only `broker_diarize` observations and
    /// `speaker_candidate` edges onto already-imported transcript segments.
    #[must_use]
    pub const fn is_additive_diarize(&self) -> bool {
        matches!(self, Self::AudioDiarize { .. })
    }

    /// Whether this profile appends only suggested machine observations onto
    /// already-imported sources/segments without introducing new sources.
    #[must_use]
    pub const fn is_additive_observations(&self) -> bool {
        matches!(
            self,
            Self::VideoSceneOcr { .. } | Self::AudioEvents { .. } | Self::VideoCaption { .. }
        )
    }
}

/// One durable request consumed by an adapter executable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AdapterJobRequest {
    /// Must equal [`ADAPTER_PROTOCOL_VERSION`].
    pub schema_version: u32,
    /// Stable intake job identifier.
    pub job_id: String,
    /// Existing case identifier.
    pub case_id: String,
    /// Existing production identifier.
    pub production_id: String,
    /// Stable source identifier reserved for this import.
    pub source_id: String,
    /// Untouched original, referenced in place.
    pub original_path: PathBuf,
    /// SHA-256 computed before the job is queued.
    pub original_sha256: String,
    /// Byte length computed before the job is queued.
    pub original_byte_length: u64,
    /// Display name shown in the case.
    pub logical_name: String,
    /// Creation relationship selected by the operator.
    pub temporal_relation: TemporalRelationArg,
    /// Durable directory owned by this job attempt.
    pub artifacts_dir: PathBuf,
    /// Fully resolved modality profile.
    pub profile: AdapterProfile,
}

impl AdapterJobRequest {
    /// Validate identity and profile invariants before touching the original.
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != ADAPTER_PROTOCOL_VERSION {
            return Err(Error::IncompatibleVersion {
                expected: ADAPTER_PROTOCOL_VERSION,
                actual: self.schema_version,
            });
        }
        for (label, value) in [
            ("job id", self.job_id.as_str()),
            ("case id", self.case_id.as_str()),
            ("production id", self.production_id.as_str()),
            ("source id", self.source_id.as_str()),
            ("logical name", self.logical_name.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(Error::Invalid(format!("{label} is empty")));
            }
        }
        if !self.original_path.is_file() {
            return Err(Error::Invalid(format!(
                "original does not exist: {}",
                self.original_path.display()
            )));
        }
        validate_hash(&self.original_sha256)?;
        if self.original_byte_length == 0 {
            return Err(Error::Invalid("original is empty".to_owned()));
        }
        if self.artifacts_dir.as_os_str().is_empty() {
            return Err(Error::Invalid("artifact directory is empty".to_owned()));
        }
        validate_profile(&self.profile)
    }
}

/// Progress-event kind written as one JSON object per stdout line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterEventKind {
    /// A stage began.
    Started,
    /// Work advanced.
    Progress,
    /// A stage completed.
    Completed,
}

/// One machine-readable adapter progress event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterEvent {
    /// Protocol schema version.
    pub schema_version: u32,
    /// Matching job identifier.
    pub job_id: String,
    /// Stable stage name.
    pub stage: String,
    /// Event kind.
    pub kind: AdapterEventKind,
    /// Completed units, when measurable.
    pub completed: Option<u64>,
    /// Total units, when known.
    pub total: Option<u64>,
    /// Short operator-facing message.
    pub message: String,
}

/// A retained output associated with a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterArtifact {
    /// Stable artifact kind (`docir`, `qa`, `still`, `batch`, `index`, `log`).
    pub kind: String,
    /// Artifact path inside the attempt directory.
    pub path: PathBuf,
    /// Optional lowercase SHA-256.
    pub sha256: Option<String>,
}

/// A source path the application may reopen or relink by hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterSourceLocation {
    /// Imported source identifier.
    pub source_id: String,
    /// Referenced original or managed derived artifact.
    pub path: PathBuf,
    /// SHA-256 matching the imported source.
    pub sha256: String,
    /// Byte length matching the imported source.
    pub byte_length: u64,
}

/// Atomic result descriptor written after all adapter outputs are durable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterResultManifest {
    /// Protocol schema version.
    pub schema_version: u32,
    /// Matching job identifier.
    pub job_id: String,
    /// Normalized batch JSON inside the attempt directory.
    pub batch_path: PathBuf,
    /// Optional keyframe finder index inside the attempt directory.
    pub keyframe_index_path: Option<PathBuf>,
    /// Paths for originals and derived source artifacts.
    pub source_locations: Vec<AdapterSourceLocation>,
    /// Retained processing artifacts.
    pub artifacts: Vec<AdapterArtifact>,
}

impl AdapterResultManifest {
    /// Validate version, job correlation and artifact confinement.
    pub fn validate_for(&self, request: &AdapterJobRequest) -> Result<()> {
        if self.schema_version != ADAPTER_PROTOCOL_VERSION {
            return Err(Error::IncompatibleVersion {
                expected: ADAPTER_PROTOCOL_VERSION,
                actual: self.schema_version,
            });
        }
        if self.job_id != request.job_id {
            return Err(Error::Invalid(format!(
                "result job `{}` does not match request `{}`",
                self.job_id, request.job_id
            )));
        }
        require_confined_file(&request.artifacts_dir, &self.batch_path)?;
        if let Some(index) = &self.keyframe_index_path {
            require_confined_file(&request.artifacts_dir, index)?;
        }
        for artifact in &self.artifacts {
            if artifact.kind.trim().is_empty() {
                return Err(Error::Invalid("artifact kind is empty".to_owned()));
            }
            require_confined_file(&request.artifacts_dir, &artifact.path)?;
        }
        if request.profile.is_index_only() && self.keyframe_index_path.is_none() {
            return Err(Error::Invalid(
                "visual indexing result is missing keyframe_index_path".to_owned(),
            ));
        }
        if !request.profile.is_edges_only()
            && !request.profile.is_index_only()
            && !request.profile.is_additive_diarize()
            && !request.profile.is_additive_observations()
            && !self
                .source_locations
                .iter()
                .any(|location| location.source_id == request.source_id)
        {
            return Err(Error::Invalid(
                "result does not locate the requested original source".to_owned(),
            ));
        }
        for location in &self.source_locations {
            validate_hash(&location.sha256)?;
            if !location.path.is_file() {
                return Err(Error::Invalid(format!(
                    "source location does not exist: {}",
                    location.path.display()
                )));
            }
        }
        Ok(())
    }

    /// Write a manifest via a sibling temporary file and atomic rename.
    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        let parent = path
            .parent()
            .ok_or_else(|| Error::Invalid("manifest has no parent directory".to_owned()))?;
        std::fs::create_dir_all(parent)?;
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, path)?;
        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
fn validate_profile(profile: &AdapterProfile) -> Result<()> {
    let validate_model = |model: &ModelRef| {
        if model.id.trim().is_empty() || model.revision.trim().is_empty() {
            Err(Error::Invalid(
                "model id and revision are required".to_owned(),
            ))
        } else {
            Ok(())
        }
    };
    match profile {
        AdapterProfile::Document { ocr, .. } => validate_model(ocr),
        AdapterProfile::DocumentCpuOcr { language, dpi, .. } => {
            if language.trim().is_empty() {
                return Err(Error::Invalid(
                    "document cpu ocr language may not be empty".to_owned(),
                ));
            }
            if !(72..=600).contains(dpi) {
                return Err(Error::Invalid(format!(
                    "document cpu ocr dpi `{dpi}` must be between 72 and 600"
                )));
            }
            Ok(())
        }
        AdapterProfile::Audio {
            speech,
            diarization,
            language,
            gap_ms,
            ..
        } => {
            validate_model(speech)?;
            if let Some(model) = diarization {
                validate_model(model)?;
            }
            if language.trim().is_empty() || *gap_ms == 0 {
                return Err(Error::Invalid(
                    "audio language and nonzero gap are required".to_owned(),
                ));
            }
            Ok(())
        }
        AdapterProfile::Video {
            tier,
            ocr,
            speech,
            diarization,
            embedding,
            detector,
            caption,
            threshold,
            gap_ms,
            sample_gap_ms,
            detector_confidence,
            ..
        } => {
            if let Some(model) = ocr {
                validate_model(model)?;
            }
            if let Some(model) = speech {
                validate_model(model)?;
            }
            if let Some(model) = diarization {
                validate_model(model)?;
            }
            if let Some(model) = embedding {
                validate_model(model)?;
            }
            if let Some(model) = detector {
                validate_model(model)?;
            }
            if let Some(model) = caption {
                validate_model(model)?;
            }
            if *tier == VideoTier::Overnight && embedding.is_none() {
                return Err(Error::Invalid(
                    "overnight video requires an embedding model".to_owned(),
                ));
            }
            if !(0.0..=1.0).contains(threshold)
                || !(0.0..=1.0).contains(detector_confidence)
                || *gap_ms == 0
                || *sample_gap_ms == 0
            {
                return Err(Error::Invalid("invalid video thresholds".to_owned()));
            }
            Ok(())
        }
        AdapterProfile::VideoSync {
            sources,
            work_rate_hz,
            min_peak,
            min_prominence,
            ..
        } => validate_video_sync_profile(sources, *work_rate_hz, *min_peak, *min_prominence),
        AdapterProfile::VideoEmbed {
            broker_endpoint,
            embedding,
            stills,
        } => {
            if broker_endpoint.trim().is_empty() {
                return Err(Error::Invalid(
                    "visual indexing broker endpoint is empty".to_owned(),
                ));
            }
            validate_model(embedding)?;
            validate_video_embed_stills(stills)
        }
        AdapterProfile::AudioDiarize {
            broker_endpoint,
            diarization,
            targets,
        } => {
            if broker_endpoint.trim().is_empty() {
                return Err(Error::Invalid(
                    "diarization broker endpoint is empty".to_owned(),
                ));
            }
            validate_model(diarization)?;
            validate_diarize_targets(targets)
        }
        AdapterProfile::VideoSceneOcr {
            broker_endpoint,
            ocr,
            language,
            stills,
        } => {
            if broker_endpoint.trim().is_empty() || language.trim().is_empty() {
                return Err(Error::Invalid(
                    "scene-text OCR broker endpoint and language are required".to_owned(),
                ));
            }
            validate_model(ocr)?;
            validate_still_observation_targets(stills, "scene-text OCR")
        }
        AdapterProfile::AudioEvents {
            broker_endpoint,
            acoustic,
            targets,
            min_confidence,
        } => {
            if broker_endpoint.trim().is_empty() {
                return Err(Error::Invalid(
                    "acoustic event broker endpoint is empty".to_owned(),
                ));
            }
            if !(0.0..=1.0).contains(min_confidence) {
                return Err(Error::Invalid(
                    "acoustic event min_confidence must be in 0..=1".to_owned(),
                ));
            }
            validate_model(acoustic)?;
            validate_acoustic_targets(targets)
        }
        AdapterProfile::VideoCaption {
            broker_endpoint,
            caption,
            prompt,
            stills,
        } => {
            if broker_endpoint.trim().is_empty() || prompt.trim().is_empty() {
                return Err(Error::Invalid(
                    "VLM scene caption broker endpoint and prompt are required".to_owned(),
                ));
            }
            validate_model(caption)?;
            validate_still_observation_targets(stills, "VLM scene captioning")
        }
    }
}

fn validate_still_observation_targets(
    stills: &[StillObservationTarget],
    label: &str,
) -> Result<()> {
    if stills.is_empty() {
        return Err(Error::Invalid(format!(
            "{label} requires at least one retained still"
        )));
    }
    let mut seen = std::collections::HashSet::with_capacity(stills.len());
    for still in stills {
        if still.still_source_id.trim().is_empty()
            || still.video_source_id.trim().is_empty()
            || still.production_id.trim().is_empty()
            || still.segment_id.trim().is_empty()
            || still.locator.trim().is_empty()
        {
            return Err(Error::Invalid(format!(
                "{label} target is missing required source or segment identifiers"
            )));
        }
        if !seen.insert((still.still_source_id.as_str(), still.segment_id.as_str())) {
            return Err(Error::Invalid(format!(
                "duplicate {label} target `{}` on segment `{}`",
                still.still_source_id, still.segment_id
            )));
        }
        if still.end_ms < still.start_ms {
            return Err(Error::Invalid(format!(
                "{label} target `{}` has invalid interval {}..{}",
                still.still_source_id, still.start_ms, still.end_ms
            )));
        }
        if !still.path.is_file() {
            return Err(Error::Invalid(format!(
                "{label} still does not exist: {}",
                still.path.display()
            )));
        }
        validate_hash(&still.sha256)?;
        if still.byte_length == 0 {
            return Err(Error::Invalid(format!(
                "{label} still `{}` is empty",
                still.still_source_id
            )));
        }
    }
    Ok(())
}

fn validate_acoustic_targets(targets: &[AcousticTarget]) -> Result<()> {
    if targets.is_empty() {
        return Err(Error::Invalid(
            "acoustic event tagging requires at least one recording".to_owned(),
        ));
    }
    let mut seen_sources = std::collections::HashSet::with_capacity(targets.len());
    for target in targets {
        if target.source_id.trim().is_empty()
            || target.production_id.trim().is_empty()
            || target.logical_name.trim().is_empty()
        {
            return Err(Error::Invalid(
                "acoustic target source id, production id, and logical name are required"
                    .to_owned(),
            ));
        }
        if !matches!(target.source_kind.as_str(), "audio" | "video") {
            return Err(Error::Invalid(format!(
                "acoustic target `{}` has unsupported source_kind `{}`",
                target.source_id, target.source_kind
            )));
        }
        if !seen_sources.insert(target.source_id.as_str()) {
            return Err(Error::Invalid(format!(
                "duplicate acoustic target source id `{}`",
                target.source_id
            )));
        }
        if !target.path.is_file() {
            return Err(Error::Invalid(format!(
                "acoustic target does not exist: {}",
                target.path.display()
            )));
        }
        validate_hash(&target.sha256)?;
        if target.byte_length == 0 {
            return Err(Error::Invalid(format!(
                "acoustic target `{}` is empty",
                target.source_id
            )));
        }
    }
    Ok(())
}

fn validate_diarize_targets(targets: &[DiarizeTarget]) -> Result<()> {
    if targets.is_empty() {
        return Err(Error::Invalid(
            "speaker diarization requires at least one recording".to_owned(),
        ));
    }
    let mut seen_sources = std::collections::HashSet::with_capacity(targets.len());
    for target in targets {
        if target.source_id.trim().is_empty()
            || target.production_id.trim().is_empty()
            || target.logical_name.trim().is_empty()
        {
            return Err(Error::Invalid(
                "diarize target source id, production id, and logical name are required".to_owned(),
            ));
        }
        if !matches!(target.source_kind.as_str(), "audio" | "video") {
            return Err(Error::Invalid(format!(
                "diarize target `{}` has unsupported source_kind `{}`",
                target.source_id, target.source_kind
            )));
        }
        if !seen_sources.insert(target.source_id.as_str()) {
            return Err(Error::Invalid(format!(
                "duplicate diarize target source id `{}`",
                target.source_id
            )));
        }
        if !target.path.is_file() {
            return Err(Error::Invalid(format!(
                "diarize target does not exist: {}",
                target.path.display()
            )));
        }
        validate_hash(&target.sha256)?;
        if target.byte_length == 0 {
            return Err(Error::Invalid(format!(
                "diarize target `{}` is empty",
                target.source_id
            )));
        }
        if target.segments.is_empty() {
            return Err(Error::Invalid(format!(
                "diarize target `{}` has no transcript segments to align",
                target.source_id
            )));
        }
        for seg in &target.segments {
            if seg.segment_id.trim().is_empty()
                || seg.statement_content_id.trim().is_empty()
                || seg.end_ms <= seg.start_ms
            {
                return Err(Error::Invalid(format!(
                    "diarize target `{}` has invalid transcript segment `{}`",
                    target.source_id, seg.segment_id
                )));
            }
        }
    }
    Ok(())
}

fn validate_video_embed_stills(stills: &[EmbedStillCandidate]) -> Result<()> {
    if stills.is_empty() {
        return Err(Error::Invalid(
            "visual indexing requires at least one retained still".to_owned(),
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(stills.len());
    for still in stills {
        if still.source_id.trim().is_empty() {
            return Err(Error::Invalid("still source id is empty".to_owned()));
        }
        if !seen.insert(still.source_id.as_str()) {
            return Err(Error::Invalid(format!(
                "duplicate visual indexing still `{}`",
                still.source_id
            )));
        }
        if !still.path.is_file() {
            return Err(Error::Invalid(format!(
                "retained still does not exist: {}",
                still.path.display()
            )));
        }
        validate_hash(&still.sha256)?;
        if still.byte_length == 0 {
            return Err(Error::Invalid(format!(
                "retained still `{}` is empty",
                still.source_id
            )));
        }
    }
    Ok(())
}

fn validate_video_sync_profile(
    sources: &[SyncCandidate],
    work_rate_hz: u32,
    min_peak: f64,
    min_prominence: f64,
) -> Result<()> {
    if sources.len() < 2 {
        return Err(Error::Invalid(
            "multi-camera audio sync requires at least two recordings".to_owned(),
        ));
    }
    if work_rate_hz == 0 {
        return Err(Error::Invalid("sync work rate must be positive".to_owned()));
    }
    if !min_peak.is_finite()
        || !(0.0..=1.0).contains(&min_peak)
        || !min_prominence.is_finite()
        || min_prominence <= 0.0
    {
        return Err(Error::Invalid(
            "invalid audio sync peak or prominence floors".to_owned(),
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(sources.len());
    for candidate in sources {
        if candidate.source_id.trim().is_empty() || candidate.logical_name.trim().is_empty() {
            return Err(Error::Invalid(
                "sync candidate source id and logical name are required".to_owned(),
            ));
        }
        if !seen.insert(candidate.source_id.as_str()) {
            return Err(Error::Invalid(format!(
                "duplicate sync candidate source id `{}`",
                candidate.source_id
            )));
        }
        if !candidate.path.is_file() {
            return Err(Error::Invalid(format!(
                "sync candidate does not exist: {}",
                candidate.path.display()
            )));
        }
        validate_hash(&candidate.sha256)?;
        if candidate.byte_length == 0 {
            return Err(Error::Invalid(format!(
                "sync candidate `{}` is empty",
                candidate.source_id
            )));
        }
    }
    Ok(())
}

fn validate_hash(hash: &str) -> Result<()> {
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::Invalid(format!("invalid SHA-256 `{hash}`")));
    }
    Ok(())
}

fn require_confined_file(root: &Path, candidate: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    let candidate = candidate.canonicalize()?;
    if !candidate.starts_with(&root) || !candidate.is_file() {
        return Err(Error::Invalid(format!(
            "artifact escapes job directory: {}",
            candidate.display()
        )));
    }
    Ok(())
}

/// Adapter process-contract failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An incompatible request or result version.
    #[error("adapter protocol version {actual} is incompatible; expected {expected}")]
    IncompatibleVersion {
        /// Supported version.
        expected: u32,
        /// Received version.
        actual: u32,
    },
    /// Invalid identity, profile, path or result.
    #[error("invalid adapter job: {0}")]
    Invalid(String),
    /// Filesystem failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// JSON failure.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Protocol result.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overnight_video_only_requires_embedding_not_retired_detector_or_caption() {
        let profile = AdapterProfile::Video {
            broker_endpoint: "evidence-trt".into(),
            tier: VideoTier::Overnight,
            ocr: None,
            speech: None,
            diarization: None,
            embedding: Some(model("siglip2-base-patch16-384")),
            detector: None,
            caption: None,
            language: "auto".into(),
            threshold: 0.3,
            gap_ms: 2_000,
            mute_gap_ms: DEFAULT_VIDEO_MUTE_GAP_MS,
            sample_gap_ms: 5_000,
            sample_dedup_ms: 250,
            detector_confidence: 0.25,
            caption_prompt: String::new(),
        };
        validate_profile(&profile).expect("overnight video with embedding alone is valid");
        assert!(profile.requires_broker());

        let mut missing_embedding = profile;
        if let AdapterProfile::Video { embedding, .. } = &mut missing_embedding {
            *embedding = None;
        }
        assert!(validate_profile(&missing_embedding).is_err());
    }

    #[test]
    fn cpu_tier1_video_profile_allows_omitting_clock_ocr_and_speech() {
        let profile = AdapterProfile::Video {
            broker_endpoint: "evidence-trt".into(),
            tier: VideoTier::Tier1,
            ocr: None,
            speech: Some(model(DEFAULT_SPEECH_MODEL)),
            diarization: None,
            embedding: None,
            detector: None,
            caption: None,
            language: "auto".into(),
            threshold: 0.3,
            gap_ms: 2_000,
            mute_gap_ms: DEFAULT_VIDEO_MUTE_GAP_MS,
            sample_gap_ms: 5_000,
            sample_dedup_ms: 250,
            detector_confidence: 0.25,
            caption_prompt: String::new(),
        };
        validate_profile(&profile).expect("CPU Tier1 video with speech and no OCR is valid");
        assert!(profile.requires_broker());

        let mut scenes_only = profile;
        if let AdapterProfile::Video { speech, .. } = &mut scenes_only {
            *speech = None;
        }
        validate_profile(&scenes_only).expect("scenes-only video without models is valid");
        assert!(!scenes_only.requires_broker());
    }

    #[test]
    fn video_sync_profile_validates_candidates_and_requires_no_broker() {
        let temp = tempfile::tempdir().expect("temp");
        let a = temp.path().join("cam_a.mp4");
        let b = temp.path().join("cam_b.mp4");
        std::fs::write(&a, b"camera-a").expect("cam a");
        std::fs::write(&b, b"camera-b").expect("cam b");

        let profile = AdapterProfile::VideoSync {
            sources: vec![
                SyncCandidate {
                    source_id: "src-a".into(),
                    logical_name: "cam_a.mp4".into(),
                    path: a.clone(),
                    sha256: "a".repeat(64),
                    byte_length: 8,
                },
                SyncCandidate {
                    source_id: "src-b".into(),
                    logical_name: "cam_b.mp4".into(),
                    path: b,
                    sha256: "b".repeat(64),
                    byte_length: 8,
                },
            ],
            skip_pairs: Vec::new(),
            work_rate_hz: DEFAULT_SYNC_WORK_RATE_HZ,
            max_lag_ms: None,
            min_peak: DEFAULT_SYNC_MIN_PEAK,
            min_prominence: DEFAULT_SYNC_MIN_PROMINENCE,
        };
        validate_profile(&profile).expect("valid two-camera sync profile");
        assert!(!profile.requires_broker());
        assert!(profile.is_edges_only());

        let too_few = AdapterProfile::VideoSync {
            sources: vec![SyncCandidate {
                source_id: "src-a".into(),
                logical_name: "cam_a.mp4".into(),
                path: a,
                sha256: "a".repeat(64),
                byte_length: 8,
            }],
            skip_pairs: Vec::new(),
            work_rate_hz: DEFAULT_SYNC_WORK_RATE_HZ,
            max_lag_ms: None,
            min_peak: DEFAULT_SYNC_MIN_PEAK,
            min_prominence: DEFAULT_SYNC_MIN_PROMINENCE,
        };
        assert!(validate_profile(&too_few).is_err());
    }

    #[test]
    fn video_embed_profile_validates_stills_and_requires_broker() {
        let temp = tempfile::tempdir().expect("temp");
        let still = temp.path().join("scene-0001.jpg");
        std::fs::write(&still, b"jpeg-bytes").expect("still");

        let profile = AdapterProfile::VideoEmbed {
            broker_endpoint: "evidence-trt".into(),
            embedding: model(DEFAULT_EMBED_MODEL),
            stills: vec![EmbedStillCandidate {
                source_id: "vid-still-0001".into(),
                path: still,
                sha256: "c".repeat(64),
                byte_length: 10,
            }],
        };
        validate_profile(&profile).expect("valid video embed profile");
        assert!(profile.requires_broker());
        assert!(profile.is_index_only());
        assert!(!profile.is_edges_only());

        let empty = AdapterProfile::VideoEmbed {
            broker_endpoint: "evidence-trt".into(),
            embedding: model(DEFAULT_EMBED_MODEL),
            stills: Vec::new(),
        };
        assert!(validate_profile(&empty).is_err());
    }

    fn model(id: &str) -> ModelRef {
        ModelRef {
            id: id.into(),
            revision: "revision".into(),
        }
    }

    #[test]
    fn request_round_trip_and_version_rejection_are_fail_closed() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let original = temporary.path().join("recording.wav");
        std::fs::write(&original, b"audio").expect("original");
        let request = AdapterJobRequest {
            schema_version: ADAPTER_PROTOCOL_VERSION,
            job_id: "job".into(),
            case_id: "case".into(),
            production_id: "production".into(),
            source_id: "source".into(),
            original_path: original,
            original_sha256: "a".repeat(64),
            original_byte_length: 5,
            logical_name: "recording.wav".into(),
            temporal_relation: TemporalRelationArg::Unknown,
            artifacts_dir: temporary.path().join("artifacts"),
            profile: AdapterProfile::Audio {
                broker_endpoint: "evidence-trt".into(),
                speech: model(DEFAULT_SPEECH_MODEL),
                diarization: None,
                language: "en".into(),
                phone_band: false,
                level_split: false,
                gap_ms: 2_000,
            },
        };
        let decoded: AdapterJobRequest =
            serde_json::from_slice(&serde_json::to_vec(&request).expect("encode")).expect("decode");
        assert_eq!(decoded, request);
        decoded.validate().expect("current request");
        let mut incompatible = decoded;
        incompatible.schema_version += 1;
        assert!(matches!(
            incompatible.validate(),
            Err(Error::IncompatibleVersion { .. })
        ));
    }

    #[test]
    fn a_queued_request_that_still_says_whisper_reads_as_the_speech_model() {
        let legacy = serde_json::json!({
            "modality": "audio",
            "broker_endpoint": "evidence-trt",
            "whisper": {"id": "whisper-large-v3", "revision": "export-1"},
            "language": "en",
            "phone_band": false,
            "level_split": false,
            "gap_ms": 2000
        });
        let profile: AdapterProfile = serde_json::from_value(legacy).expect("legacy audio profile");
        let AdapterProfile::Audio { speech, .. } = &profile else {
            panic!("not an audio profile");
        };
        assert_eq!(speech.id, "whisper-large-v3");
        let current = serde_json::to_value(&profile).expect("encode");
        assert!(current.get("speech").is_some());
        assert!(current.get("whisper").is_none());
    }

    #[test]
    fn audio_diarize_profile_validates_targets_and_requires_broker() {
        let temp = tempfile::tempdir().expect("temp");
        let audio = temp.path().join("call_911.wav");
        std::fs::write(&audio, b"wav-bytes").expect("write");
        let profile = AdapterProfile::AudioDiarize {
            broker_endpoint: "evidence-trt".into(),
            diarization: model(DEFAULT_DIARIZATION_MODEL),
            targets: vec![DiarizeTarget {
                source_id: "src-call".into(),
                production_id: "prod-1".into(),
                path: audio,
                sha256: "d".repeat(64),
                byte_length: 9,
                logical_name: "call_911.wav".into(),
                source_kind: "audio".into(),
                segments: vec![DiarizeSegmentRef {
                    segment_id: "src-call-seg-0000".into(),
                    statement_content_id: "src-call-stmt-0000".into(),
                    locator: "00:00:00.000-00:00:03.000".into(),
                    start_ms: 0,
                    end_ms: 3_000,
                }],
            }],
        };
        validate_profile(&profile).expect("valid diarize profile");
        assert!(profile.requires_broker());
        assert!(profile.is_additive_diarize());
        assert!(!profile.is_edges_only());
        assert!(!profile.is_index_only());

        let empty = AdapterProfile::AudioDiarize {
            broker_endpoint: "evidence-trt".into(),
            diarization: model(DEFAULT_DIARIZATION_MODEL),
            targets: Vec::new(),
        };
        assert!(validate_profile(&empty).is_err());
    }
}
