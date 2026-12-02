//! Audio intake adapter for the evidence collation kernel.
//!
//! Decode a discovery recording, form channel/level hypotheses from the
//! original PCM, clean a working copy, transcribe it, and emit a
//! [`NormalizedBatch`](gideon::NormalizedBatch) whose locators address
//! the original timeline. The kernel crate never depends on this one.
//!
//! Live transcription goes through the Evidence inference broker. The default
//! pack is NVIDIA `parakeet-tdt-0.6b-v3` (int8 ONNX via `sherpa-onnx-offline`
//! inside `evidence-trt-speech-worker`): 25 European languages including
//! English and Spanish, word-timed, CPU-native with zero Python. An optional
//! secondary `whisper-multilingual` ONNX pack (served by the same worker) adds
//! 99-language coverage for non-European languages and explicit language
//! forcing. Speaker hypotheses come from deterministic channel/level analysis
//! and the optional `speaker-turns` diarization pack.

mod acoustic;
mod backend;
mod channel;
mod clean;
mod decode;
mod diarize;
mod error;
mod map;
mod media;
mod trt;
mod whisperx;

pub use acoustic::{
    AcousticEventHit, EXTRACTOR_ACOUSTIC_EVENTS, TrtAcousticBackend,
    build_additive_acoustic_events_batch,
};

pub use backend::{JsonFileBackend, TranscriptBackend};
pub use channel::{
    CHANNEL_RATIO, ChannelSide, ChannelSplit, DUAL_MONO_BALANCE, LEVEL_RATIO, LevelSplit,
    SILENCE_RMS, channel_split, file_rms, level_split,
};
pub use clean::{PHONE_HIGH_HZ, PHONE_LOW_HZ, WORKING_RATE, prepare_working_copy, resample_to};
pub use decode::{DecodedAudio, decode_wav, write_wav};
pub use diarize::{
    DiarizationBackend, JsonFileDiarizeBackend, SpeakerTurn, TrtDiarizeBackend,
    align_turns_to_segments, apply_diarization_to_transcript, build_additive_diarization_batch,
    validate_anonymous_speaker_label,
};
pub use error::{Error, Result};
pub use map::{
    ANALYSIS_VERSION, EXTRACTOR_CHANNEL, EXTRACTOR_DIARIZE, EXTRACTOR_LEVEL, EXTRACTOR_NO_SPEECH,
    EXTRACTOR_WHISPERX, MappingOptions, SourceIdentity, format_clock, format_locator,
    transcript_to_batch,
};
pub use media::{MediaClass, OpenedMedia, classify, ffmpeg_available, media_type, open_media};
pub use trt::{
    ASR_RATE, EXTRACTOR_BROKER_ASR, EXTRACTOR_TRT_WHISPER, TrtSpeechBackend,
    transcript_from_segments,
};
pub use whisperx::{WhisperxSegment, WhisperxTranscript, WhisperxWord};

use std::path::Path;

use gideon::{CaseId, NormalizedBatch, TemporalRelation};

/// Inputs for one recording → one [`NormalizedBatch`].
#[derive(Debug, Clone)]
pub struct IntakeRequest {
    /// Existing case.
    pub case_id: CaseId,
    /// Existing production that will own the source.
    pub production_id: String,
    /// Adapter-assigned source identifier.
    pub source_id: String,
    /// Path to the untouched original.
    pub path: std::path::PathBuf,
    /// Display name; the file name when omitted by the caller.
    pub logical_name: Option<String>,
    /// Whether the recording is contemporaneous. Default is `unknown`.
    pub temporal_relation: TemporalRelation,
    /// Apply the telephone band-pass on the working copy.
    pub phone_band: bool,
    /// Emit near/far level observations. Off by default.
    pub level_split: bool,
    /// Minimum hole, in milliseconds, that becomes a `recording_gap`.
    pub gap_ms: u64,
}

/// Decode, analyse, optionally clean, transcribe, and map one file.
///
/// Accepts a wav or a local video/audio container. Video is hashed as video;
/// ffmpeg pulls the soundtrack for analysis and ASR. `backend` sees a cleaned
/// 48 kHz mono wav. Times it returns address the original timeline because
/// cleanup never time-stretches.
pub fn transcribe(
    request: &IntakeRequest,
    backend: &dyn TranscriptBackend,
) -> Result<NormalizedBatch> {
    transcribe_with_diarization(request, backend, None)
}

/// Decode, analyse, optionally clean, transcribe, optionally diarize, and map one file.
pub fn transcribe_with_diarization(
    request: &IntakeRequest,
    backend: &dyn TranscriptBackend,
    diarization: Option<&dyn DiarizationBackend>,
) -> Result<NormalizedBatch> {
    let opened = open_media(&request.path)?;
    let working = prepare_working_copy(&opened.audio, request.phone_band)?;
    let working_file = tempfile::Builder::new()
        .prefix("evidence-audio-")
        .suffix(".wav")
        .tempfile()?;
    write_wav(working_file.path(), &working)?;

    let mut transcript = backend.transcribe(working_file.path())?;
    let diarize_version = if let Some(diarizer) = diarization {
        let turns = diarizer.turns(working_file.path())?;
        apply_diarization_to_transcript(&mut transcript, &turns);
        Some(diarizer.version())
    } else {
        None
    };
    let identity = source_identity(request, &opened);
    let mut options = analysis_options(
        request,
        &opened.audio,
        &transcript,
        backend.extractor(),
        backend.version(),
    );
    options.diarize_version = diarize_version;
    transcript_to_batch(&identity, &transcript, &options)
}

/// Map an already-produced WhisperX JSON document against an original file.
///
/// Used when the operator ran WhisperX themselves (`--from-json`) and when
/// tests exercise the mapper without a model.
pub fn map_json_file(
    request: &IntakeRequest,
    json_path: &Path,
    version: impl Into<String>,
) -> Result<NormalizedBatch> {
    map_json_file_with_diarization(request, json_path, version, None)
}

/// Map an already-produced transcript JSON document with optional speaker turns.
pub fn map_json_file_with_diarization(
    request: &IntakeRequest,
    json_path: &Path,
    version: impl Into<String>,
    diarization: Option<&dyn DiarizationBackend>,
) -> Result<NormalizedBatch> {
    let opened = open_media(&request.path)?;
    let backend = JsonFileBackend {
        path: json_path.to_path_buf(),
        version: version.into(),
    };
    let mut transcript = backend.transcribe(&request.path)?;
    let diarize_version = if let Some(diarizer) = diarization {
        let turns = diarizer.turns(&request.path)?;
        apply_diarization_to_transcript(&mut transcript, &turns);
        Some(diarizer.version())
    } else {
        None
    };
    let identity = source_identity(request, &opened);
    let mut options = analysis_options(
        request,
        &opened.audio,
        &transcript,
        EXTRACTOR_WHISPERX,
        backend.version(),
    );
    options.diarize_version = diarize_version;
    transcript_to_batch(&identity, &transcript, &options)
}

fn source_identity(request: &IntakeRequest, opened: &OpenedMedia) -> SourceIdentity {
    let logical_name = request.logical_name.clone().unwrap_or_else(|| {
        request
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("audio.wav")
            .to_owned()
    });
    SourceIdentity {
        case_id: request.case_id.clone(),
        production_id: request.production_id.clone(),
        source_id: request.source_id.clone(),
        logical_name,
        media_type: opened.media_type.clone(),
        temporal_relation: request.temporal_relation,
        source_kind: opened.source_kind,
        sha256: opened.sha256.clone(),
        byte_length: opened.byte_length,
    }
}

fn analysis_options(
    request: &IntakeRequest,
    original: &DecodedAudio,
    transcript: &WhisperxTranscript,
    extractor: &str,
    extractor_version: String,
) -> MappingOptions {
    let file = file_rms(original);
    let mut channel_splits = Vec::new();
    let mut level_splits = Vec::new();
    for segment in &transcript.segments {
        if !segment.start.is_finite() || !segment.end.is_finite() {
            continue;
        }
        let start_ms = (segment.start * 1_000.0).round() as u64;
        let end_ms = (segment.end * 1_000.0).round() as u64;
        if let Some(split) = channel_split(original, start_ms, end_ms) {
            channel_splits.push(split);
        }
        if request.level_split
            && let Some(split) = level_split(original, start_ms, end_ms, file)
        {
            level_splits.push(split);
        }
    }
    MappingOptions {
        extractor: extractor.to_owned(),
        extractor_version,
        gap_ms: request.gap_ms,
        channel_splits,
        level_splits,
        diarize_version: None,
    }
}
