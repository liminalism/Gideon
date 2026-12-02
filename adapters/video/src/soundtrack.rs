//! Route the original container's audio through the audio adapter and merge
//! the resulting statements into the same batch as the scenes.
//!
//! The audio adapter already accepts a video container: it hashes the original
//! container bytes as a video source and lets ffmpeg pull the soundtrack, so
//! the times it returns address the original video timeline. This module only
//! has to prove the two adapters looked at the *same* original and then fold
//! one source's segments into the other.
//!
//! Speaker labels stay anonymous. Diarization arrives as a `SPEAKER_nn`
//! observation next to the statement; tying that label to a person is
//! authoring work, never adapter output.

use std::collections::HashSet;
use std::path::Path;

use evidence_audio::{DecodedAudio, DiarizationBackend, IntakeRequest, TranscriptBackend};
use gideon::{
    ContentKind, ExtractionProvenance, NormalizedBatch, NormalizedContent, NormalizedSegment,
    ReviewState,
};

use crate::map::{ANALYSIS_VERSION, VideoIdentity};
use crate::{Error, Result, SceneRequest};

/// Extractor name stamped on container-level soundtrack observations.
pub const EXTRACTOR_VIDEO_SOUNDTRACK: &str = "video_soundtrack";
/// Extractor name stamped on deterministic PCM audio silence / BWC mute spans.
pub const EXTRACTOR_VIDEO_AUDIO_SILENCE: &str = "video_audio_silence";

/// Default silence, in milliseconds, that becomes a `recording_gap`.
pub const DEFAULT_SPEECH_GAP_MS: u64 = 2_000;
/// Default sustained near-digital audio silence while video continues (`3.0 s`).
pub const DEFAULT_MUTE_GAP_MS: u64 = 3_000;
/// RMS threshold (`-60 dBFS`) below which a 100 ms audio window counts as muted/silent.
pub const MUTE_SILENCE_RMS: f64 = 1.0e-3;
/// Window size in milliseconds used to scan mono PCM energy for BWC mute spans.
const SILENCE_WINDOW_MS: u64 = 100;

/// One contiguous span of sustained near-digital audio silence on the original timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceSpan {
    /// Inclusive start on the original timeline, in milliseconds.
    pub start_ms: u64,
    /// Exclusive end on the original timeline, in milliseconds.
    pub end_ms: u64,
    /// Mean RMS level across the silent span.
    pub rms: f64,
}

/// Deterministic summary of sustained audio silence found in a video's audio stream.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSilenceReport {
    /// Contiguous near-silent spans meeting `min_duration_ms`.
    pub spans: Vec<SilenceSpan>,
    /// True when every scanned window in the audio stream fell below the silence floor.
    pub entirely_silent: bool,
}

/// How the audio adapter should treat the soundtrack it pulls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SoundtrackOptions {
    /// Apply the telephone band-pass to the working copy before ASR.
    pub phone_band: bool,
    /// Emit the opt-in near/far level observations.
    pub level_split: bool,
    /// Minimum silence between ASR statements, in milliseconds, that becomes a `recording_gap`.
    pub gap_ms: u64,
    /// Minimum sustained PCM audio silence while video continues (`0` disables).
    pub mute_gap_ms: u64,
}

impl Default for SoundtrackOptions {
    fn default() -> Self {
        Self {
            phone_band: false,
            level_split: false,
            gap_ms: DEFAULT_SPEECH_GAP_MS,
            mute_gap_ms: DEFAULT_MUTE_GAP_MS,
        }
    }
}

/// Where the spoken words come from during [`crate::analyze`].
#[derive(Clone, Copy)]
pub enum SoundtrackInput<'a> {
    /// Skip the soundtrack entirely.
    None,
    /// Map an already-produced WhisperX JSON document against the original.
    Json {
        /// Path to the WhisperX JSON document.
        path: &'a Path,
        /// Version stamped on every mapped statement.
        version: &'a str,
    },
    /// Run a live transcription backend on the pulled soundtrack.
    Live(&'a dyn TranscriptBackend),
    /// Run a live transcription backend plus an anonymous speaker diarization backend.
    LiveDiarized {
        /// Speech recognition backend.
        speech: &'a dyn TranscriptBackend,
        /// Anonymous `SPEAKER_nn` diarization backend.
        diarize: &'a dyn DiarizationBackend,
    },
}

/// Builds the audio adapter's request from the video job.
///
/// Same case, production, source identifier, and file: both adapters are
/// looking at one original, which is what lets the batches be merged.
pub fn soundtrack_request(request: &SceneRequest, options: SoundtrackOptions) -> IntakeRequest {
    IntakeRequest {
        case_id: request.case_id.clone(),
        production_id: request.production_id.clone(),
        source_id: request.source_id.clone(),
        path: request.path.clone(),
        logical_name: request.logical_name.clone(),
        temporal_relation: request.temporal_relation,
        phone_band: options.phone_band,
        level_split: options.level_split,
        gap_ms: options.gap_ms,
    }
}

/// Runs the audio adapter over the video's soundtrack.
///
/// Returns `None` for [`SoundtrackInput::None`]. Both other arms hash the
/// original container themselves, inside the audio adapter, so
/// [`merge_soundtrack`] can check the two hashes against each other.
pub fn soundtrack_batch(
    request: &SceneRequest,
    input: SoundtrackInput<'_>,
    options: SoundtrackOptions,
) -> Result<Option<NormalizedBatch>> {
    let intake = soundtrack_request(request, options);
    let mut batch = match input {
        SoundtrackInput::None => return Ok(None),
        SoundtrackInput::Json { path, version } => {
            evidence_audio::map_json_file(&intake, path, version)?
        }
        SoundtrackInput::Live(backend) => evidence_audio::transcribe(&intake, backend)?,
        SoundtrackInput::LiveDiarized { speech, diarize } => {
            evidence_audio::transcribe_with_diarization(&intake, speech, Some(diarize))?
        }
    };
    if let Some(offset_ms) = probe_audio_pts_offset_ms(&request.path)
        && offset_ms != 0
    {
        shift_soundtrack_timestamps(&mut batch, &request.source_id, offset_ms);
    }
    Ok(Some(batch))
}

/// Probes `ffprobe` for the audio-vs-video stream `start_time` delta in
/// milliseconds (`audio_start_ms - video_start_ms`).
///
/// Returns `None` when `ffprobe` is unavailable, either stream lacks a finite
/// `start_time`, or the container has no video/audio pair.
#[must_use]
pub fn probe_audio_pts_offset_ms(path: &Path) -> Option<i64> {
    let mut command = std::process::Command::new(crate::scene::resolve_media_tool("ffprobe"));
    command
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,start_time",
            "-of",
            "json",
        ])
        .arg(path);
    crate::scene::hide_console_window(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let streams = parsed.get("streams")?.as_array()?;
    let mut video_start: Option<f64> = None;
    let mut audio_start: Option<f64> = None;
    for stream in streams {
        let codec_type = stream
            .get("codec_type")
            .and_then(serde_json::Value::as_str)?;
        let start_secs = stream
            .get("start_time")
            .and_then(|value| {
                value
                    .as_str()
                    .and_then(|text| text.parse::<f64>().ok())
                    .or_else(|| value.as_f64())
            })
            .filter(|value| value.is_finite());
        match codec_type {
            "video" if video_start.is_none() => video_start = start_secs,
            "audio" if audio_start.is_none() => audio_start = start_secs,
            _ => {}
        }
    }
    let delta_secs = audio_start? - video_start?;
    if !delta_secs.is_finite() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let delta_ms = (delta_secs * 1000.0).round() as i64;
    Some(delta_ms)
}

/// Shifts soundtrack segment `start_ms`, `end_ms`, and timeline locators on
/// `source_id` by `offset_ms` (clamped at 0) so audio timestamps align to the
/// video stream's zero reference.
pub fn shift_soundtrack_timestamps(batch: &mut NormalizedBatch, source_id: &str, offset_ms: i64) {
    if offset_ms == 0 {
        return;
    }
    for source in &mut batch.sources {
        if source.id != source_id {
            continue;
        }
        for segment in &mut source.segments {
            if let (Some(start), Some(end)) = (segment.start_ms, segment.end_ms) {
                let shifted_start = shift_u64_ms(start, offset_ms);
                let shifted_end = shift_u64_ms(end, offset_ms).max(shifted_start);
                let old_start_clock = evidence_audio::format_clock(start);
                let old_end_clock = evidence_audio::format_clock(end);
                let new_start_clock = evidence_audio::format_clock(shifted_start);
                let new_end_clock = evidence_audio::format_clock(shifted_end);
                segment.start_ms = Some(shifted_start);
                segment.end_ms = Some(shifted_end);
                segment.locator = evidence_audio::format_locator(shifted_start, shifted_end);
                for content in &mut segment.content {
                    if content.extraction.extractor == evidence_audio::EXTRACTOR_NO_SPEECH {
                        content.text = content
                            .text
                            .replace(&old_start_clock, &new_start_clock)
                            .replace(&old_end_clock, &new_end_clock);
                    }
                }
            }
        }
    }
}

fn shift_u64_ms(value: u64, offset_ms: i64) -> u64 {
    if offset_ms >= 0 {
        value.saturating_add(offset_ms.unsigned_abs())
    } else {
        value.saturating_sub(offset_ms.unsigned_abs())
    }
}

/// Folds a soundtrack batch into the video batch under one source.
///
/// Refuses when the two batches are not about the same original: a different
/// case, no matching source, or a hash or length the video adapter did not
/// compute. That check is the whole guarantee — a statement is only allowed to
/// address the video timeline if the audio adapter read the same bytes.
/// Colliding segment identifiers are refused too, since the store would take
/// the second one as a rewrite of the first.
///
/// Nothing is rewritten on the way in. Review states, extractor names, raw
/// time, and `speaker_entity_id` (which stays `None`; the anonymous
/// `SPEAKER_nn` label lives in the diarization observation's text) pass
/// through exactly as the audio adapter wrote them.
pub fn merge_soundtrack(
    batch: &mut NormalizedBatch,
    identity: &VideoIdentity,
    soundtrack: NormalizedBatch,
) -> Result<()> {
    if soundtrack.case_id != batch.case_id {
        return Err(Error::Mapping(format!(
            "soundtrack is for case `{}` but the scenes are for case `{}`",
            soundtrack.case_id, batch.case_id
        )));
    }

    let mut spoken = None;
    let mut others = Vec::new();
    for source in soundtrack.sources {
        if source.id == identity.source_id {
            spoken = Some(source);
        } else {
            others.push(source);
        }
    }
    let spoken = spoken.ok_or_else(|| {
        Error::Mapping(format!(
            "soundtrack has no source `{}` to merge onto",
            identity.source_id
        ))
    })?;

    if spoken.sha256 != identity.sha256 {
        return Err(Error::Mapping(format!(
            "soundtrack hashed a different original: {} is not {}",
            spoken.sha256, identity.sha256
        )));
    }
    if spoken.byte_length != identity.byte_length {
        return Err(Error::Mapping(format!(
            "soundtrack hashed a different original: {} bytes is not {}",
            spoken.byte_length, identity.byte_length
        )));
    }
    if let Some(named) = spoken
        .segments
        .iter()
        .flat_map(|segment| &segment.content)
        .find(|content| content.speaker_entity_id.is_some())
    {
        return Err(Error::Mapping(format!(
            "soundtrack content `{}` names a speaker; speaker labels stay anonymous",
            named.id
        )));
    }

    let video = batch
        .sources
        .iter_mut()
        .find(|source| source.id == identity.source_id)
        .ok_or_else(|| Error::Mapping("batch has no original video source".to_owned()))?;

    let held: HashSet<&str> = video
        .segments
        .iter()
        .map(|segment| segment.id.as_str())
        .collect();
    if let Some(clash) = spoken
        .segments
        .iter()
        .find(|segment| held.contains(segment.id.as_str()))
    {
        return Err(Error::Mapping(format!(
            "soundtrack segment `{}` collides with a segment already on the video",
            clash.id
        )));
    }

    video.segments.extend(spoken.segments);
    batch.sources.extend(others);
    batch.edges.extend(soundtrack.edges);
    Ok(())
}

/// Records an explicit observation when soundtrack transcription was requested
/// on a silent video container (for example CCTV or muted dashcam footage).
pub fn attach_no_audio_observation(
    batch: &mut NormalizedBatch,
    identity: &VideoIdentity,
    duration_ms: u64,
) -> Result<()> {
    let video = batch
        .sources
        .iter_mut()
        .find(|source| source.id == identity.source_id)
        .ok_or_else(|| Error::Mapping("batch has no original video source".to_owned()))?;
    video.segments.push(NormalizedSegment {
        id: format!("{}-no-audio", identity.source_id),
        locator: format!("00:00:00.000-{}", format_hms(duration_ms)),
        page: None,
        start_ms: Some(0),
        end_ms: Some(duration_ms),
        bounding_box: None,
        content: vec![NormalizedContent {
            id: format!("{}-no-audio-obs", identity.source_id),
            kind: ContentKind::Observation,
            text: "Video container has no audio stream; soundtrack transcription skipped."
                .to_owned(),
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
                extractor: EXTRACTOR_VIDEO_SOUNDTRACK.to_owned(),
                version: ANALYSIS_VERSION.to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            },
        }],
    });
    Ok(())
}

/// Scans mono PCM energy in fixed 100 ms windows and merges contiguous spans
/// at or below `rms_threshold` lasting at least `min_duration_ms`.
///
/// Pure deterministic signal measurement: reports where the audio stream is
/// effectively digital silence while the video continues (for example BWC
/// pre-event silent buffers or mid-recording mic mutes), without asserting why.
#[must_use]
pub fn detect_audio_silence_spans(
    audio: &DecodedAudio,
    min_duration_ms: u64,
    rms_threshold: f64,
) -> AudioSilenceReport {
    if audio.sample_rate == 0 || audio.samples.is_empty() {
        return AudioSilenceReport {
            spans: Vec::new(),
            entirely_silent: true,
        };
    }
    let channels = usize::from(audio.channels).max(1);
    let total_frames = audio.frames();
    if total_frames == 0 {
        return AudioSilenceReport {
            spans: Vec::new(),
            entirely_silent: true,
        };
    }
    let window_frames =
        usize::try_from((u64::from(audio.sample_rate) * SILENCE_WINDOW_MS / 1_000).max(1))
            .unwrap_or(1);
    let mut spans = Vec::new();
    let mut run_start_frame: Option<usize> = None;
    let mut run_sq_sum = 0.0_f64;
    let mut run_sample_count = 0_usize;
    let mut any_audible = false;

    let mut frame = 0_usize;
    while frame < total_frames {
        let end_frame = (frame + window_frames).min(total_frames);
        let mut sq_sum = 0.0_f64;
        let mut count = 0_usize;
        for f in frame..end_frame {
            let base = f * channels;
            let mut mono = 0.0_f64;
            for c in 0..channels {
                mono += f64::from(audio.samples[base + c]);
            }
            mono /= channels as f64;
            sq_sum += mono * mono;
            count += 1;
        }
        let rms = if count == 0 {
            0.0
        } else {
            (sq_sum / count as f64).sqrt()
        };
        if rms <= rms_threshold {
            if run_start_frame.is_none() {
                run_start_frame = Some(frame);
                run_sq_sum = 0.0;
                run_sample_count = 0;
            }
            run_sq_sum += sq_sum;
            run_sample_count += count;
        } else {
            any_audible = true;
            if let Some(start_frame) = run_start_frame.take() {
                push_silence_span(
                    &mut spans,
                    start_frame,
                    frame,
                    audio.sample_rate,
                    min_duration_ms,
                    run_sq_sum,
                    run_sample_count,
                );
            }
        }
        frame = end_frame;
    }
    if let Some(start_frame) = run_start_frame {
        push_silence_span(
            &mut spans,
            start_frame,
            total_frames,
            audio.sample_rate,
            min_duration_ms,
            run_sq_sum,
            run_sample_count,
        );
    }

    AudioSilenceReport {
        spans,
        entirely_silent: !any_audible,
    }
}

fn push_silence_span(
    spans: &mut Vec<SilenceSpan>,
    start_frame: usize,
    end_frame: usize,
    sample_rate: u32,
    min_duration_ms: u64,
    sq_sum: f64,
    sample_count: usize,
) {
    if min_duration_ms == 0 {
        return;
    }
    let start_ms = (start_frame as u64).saturating_mul(1_000) / u64::from(sample_rate);
    let end_ms = (end_frame as u64).saturating_mul(1_000) / u64::from(sample_rate);
    if end_ms.saturating_sub(start_ms) >= min_duration_ms {
        let rms = if sample_count == 0 {
            0.0
        } else {
            (sq_sum / sample_count as f64).sqrt()
        };
        spans.push(SilenceSpan {
            start_ms,
            end_ms,
            rms,
        });
    }
}

/// Appends one suggested `Observation` segment per sustained near-silent audio
/// span onto the original video source (without shifting PTS).
pub fn attach_audio_silence_gaps(
    batch: &mut NormalizedBatch,
    identity: &VideoIdentity,
    spans: &[SilenceSpan],
) -> Result<()> {
    attach_audio_silence_gaps_with_offset(batch, identity, spans, 0, false)
}

/// Appends one suggested `Observation` segment per sustained near-silent audio
/// span onto the original video source, shifting timestamps by `pts_offset_ms`
/// and flagging leading silence (`start_ms == 0` when audio activates later) as
/// a pre-event video buffer (Rule 8: silence is an observation, not proof of
/// recording loss).
pub fn attach_audio_silence_gaps_with_offset(
    batch: &mut NormalizedBatch,
    identity: &VideoIdentity,
    spans: &[SilenceSpan],
    pts_offset_ms: i64,
    entirely_silent: bool,
) -> Result<()> {
    if spans.is_empty() {
        return Ok(());
    }
    let video = batch
        .sources
        .iter_mut()
        .find(|source| source.id == identity.source_id)
        .ok_or_else(|| Error::Mapping("batch has no original video source".to_owned()))?;
    for (index, span) in spans.iter().enumerate() {
        let start_ms = shift_u64_ms(span.start_ms, pts_offset_ms);
        let end_ms = shift_u64_ms(span.end_ms, pts_offset_ms).max(start_ms);
        let duration_s = (end_ms.saturating_sub(start_ms)) as f64 / 1_000.0;
        let locator = format!("{}-{}", format_hms(start_ms), format_hms(end_ms));
        let is_pre_event_buffer = index == 0 && span.start_ms == 0 && !entirely_silent;
        let text = if is_pre_event_buffer {
            format!(
                "Pre-event video buffer (audio track inactive from {} to {}, {duration_s:.1} s, RMS {:.4}); verify audio activation on the original.",
                format_hms(start_ms),
                format_hms(end_ms),
                span.rms
            )
        } else {
            format!(
                "Sustained audio silence while video continues ({locator}, {duration_s:.1} s, RMS {:.4}); verify whether audio was muted or inactive on the original — this does not establish recording loss.",
                span.rms
            )
        };
        video.segments.push(NormalizedSegment {
            id: format!("{}-mute-{index:04}", identity.source_id),
            locator: locator.clone(),
            page: None,
            start_ms: Some(start_ms),
            end_ms: Some(end_ms),
            bounding_box: None,
            content: vec![NormalizedContent {
                id: format!("{}-mute-gap-{index:04}", identity.source_id),
                kind: ContentKind::Observation,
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
                    extractor: EXTRACTOR_VIDEO_AUDIO_SILENCE.to_owned(),
                    version: ANALYSIS_VERSION.to_owned(),
                    machine_generated: true,
                    confidence: None,
                    review_state: ReviewState::Suggested,
                },
            }],
        });
    }
    Ok(())
}

fn format_hms(ms: u64) -> String {
    let total_secs = ms / 1_000;
    let millis = ms % 1_000;
    let hours = total_secs / 3_600;
    let minutes = (total_secs % 3_600) / 60;
    let seconds = total_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}
