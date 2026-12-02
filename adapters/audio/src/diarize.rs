//! Anonymous speaker diarization backends and majority-overlap alignment.
//!
//! Diarization answers "which spans were the same voice"; it never answers
//! "whose." Every speaker label crossing the broker or JSON boundary is checked
//! against `^SPEAKER_[0-9]+$`, and transcript segments that do not achieve
//! strict majority overlap (`>= 50%`, beating any runner-up) receive no label.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use evidence_adapter_protocol::DiarizeTarget;
use evidence_trt::{Client, InputMetadata, Operation, Request, ResultBody};
use gideon::{
    CaseId, ContentKind, EdgeKind, ExtractionProvenance, NodeKind, NormalizedBatch,
    NormalizedContent, NormalizedEdge, NormalizedSegment, NormalizedSource, ReviewState,
    SourceKind, TemporalRelation,
};
use serde::{Deserialize, Serialize};

use crate::decode::decode_wav;
use crate::map::EXTRACTOR_DIARIZE;
use crate::trt::ASR_RATE;
use crate::whisperx::WhisperxTranscript;
use crate::{Error, Result};

/// One anonymous speaker turn on the original PCM timeline.
///
/// Carries no score, cluster distance, or total speaker count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerTurn {
    /// Turn start on the original timeline, in milliseconds.
    pub start_ms: u64,
    /// Turn end on the original timeline, in milliseconds.
    pub end_ms: u64,
    /// Anonymous speaker label (`SPEAKER_00`, `SPEAKER_01`, ...).
    pub speaker: String,
}

/// Producer of anonymous `SPEAKER_nn` voice turns over a working WAV.
pub trait DiarizationBackend {
    /// Stable extractor version stamped on `broker_diarize` observations.
    fn version(&self) -> String;

    /// Diarize `wav` into anonymous, unscored `SPEAKER_nn` turns on the
    /// original PCM timeline.
    fn turns(&self, wav: &Path) -> Result<Vec<SpeakerTurn>>;
}

/// Diarization backend served by the local Evidence inference broker.
#[derive(Debug, Clone)]
pub struct TrtDiarizeBackend {
    /// Local broker endpoint.
    pub endpoint: String,
    /// Checksum-pinned model-pack identifier, normally `speaker-turns`.
    pub model: String,
    /// Immutable model/export revision.
    pub revision: String,
}

impl DiarizationBackend for TrtDiarizeBackend {
    fn version(&self) -> String {
        format!("{EXTRACTOR_DIARIZE}@{}/{}", self.model, self.revision)
    }

    fn turns(&self, wav: &Path) -> Result<Vec<SpeakerTurn>> {
        let decoded = decode_wav(wav)?;
        let mono = decoded.mix_mono();
        let pcm = if mono.sample_rate == ASR_RATE {
            mono
        } else {
            crate::resample_to(&mono, ASR_RATE)?
        };
        let mut payload = Vec::with_capacity(pcm.samples.len() * size_of::<f32>());
        for sample in pcm.samples {
            payload.extend_from_slice(&sample.to_le_bytes());
        }
        let mut client = Client::connect(&self.endpoint)
            .map_err(|error| Error::Backend(format!("inference broker: {error}")))?;
        let result = client
            .request(
                Request::Infer {
                    model: self.model.clone(),
                    revision: self.revision.clone(),
                    operation: Operation::DiarizeAudio,
                    input: InputMetadata {
                        media_type: Some("audio/x-f32le".to_owned()),
                        sample_rate: Some(ASR_RATE),
                        channels: Some(1),
                        ..InputMetadata::default()
                    },
                },
                &payload,
            )
            .map_err(|error| Error::Backend(format!("inference broker: {error}")))?;
        let ResultBody::SpeakerTurns { turns } = result else {
            return Err(Error::Backend(
                "inference broker returned a non-diarization result".to_owned(),
            ));
        };
        turns
            .into_iter()
            .map(|turn| {
                let speaker = validate_anonymous_speaker_label(&turn.speaker)?;
                Ok(SpeakerTurn {
                    start_ms: turn.start_ms,
                    end_ms: turn.end_ms,
                    speaker,
                })
            })
            .collect()
    }
}

/// Offline JSON turns backend used by `--turns-json` and model-free tests.
///
/// Accepts either a bare JSON array of [`SpeakerTurn`] or `{"turns": [...]}`.
#[derive(Debug, Clone)]
pub struct JsonFileDiarizeBackend {
    /// Path to the turns JSON file.
    pub path: PathBuf,
    /// Version stamped on diarization observations.
    pub version: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TurnsDocument {
    Array(Vec<SpeakerTurn>),
    Object { turns: Vec<SpeakerTurn> },
}

impl DiarizationBackend for JsonFileDiarizeBackend {
    fn version(&self) -> String {
        self.version.clone()
    }

    fn turns(&self, _wav: &Path) -> Result<Vec<SpeakerTurn>> {
        let bytes = std::fs::read(&self.path)?;
        let doc: TurnsDocument = serde_json::from_slice(&bytes)?;
        let raw = match doc {
            TurnsDocument::Array(turns) | TurnsDocument::Object { turns } => turns,
        };
        raw.into_iter()
            .map(|turn| {
                let speaker = validate_anonymous_speaker_label(&turn.speaker)?;
                Ok(SpeakerTurn {
                    start_ms: turn.start_ms,
                    end_ms: turn.end_ms,
                    speaker,
                })
            })
            .collect()
    }
}

/// Validates that a diarization label is strictly anonymous (`SPEAKER_<digits>`).
///
/// Any human name, free text, or non-matching identifier is refused fail-closed.
pub fn validate_anonymous_speaker_label(label: &str) -> Result<String> {
    let trimmed = label.trim();
    let Some(digits) = trimmed.strip_prefix("SPEAKER_") else {
        return Err(Error::Backend(format!(
            "diarization returned non-anonymous speaker label `{label}`"
        )));
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::Backend(format!(
            "diarization returned invalid speaker label `{label}`"
        )));
    }
    Ok(trimmed.to_owned())
}

/// Aligns anonymous speaker turns to timed transcript segments by strict
/// majority overlap.
///
/// For each segment `[seg_start, seg_end)`:
/// - Sums overlapping milliseconds per distinct `SPEAKER_nn` label across turns
///   that intersect the segment.
/// - Assigns the winning label **only if** it covers at least half of the
///   segment (`best * 2 >= duration`) **and** strictly beats the runner-up
///   (`best > second`).
/// - Overlapping speech with no strict majority or segments with `< 50%`
///   coverage receive `None`.
pub fn align_turns_to_segments(
    segments: &[(u64, u64)],
    turns: &[SpeakerTurn],
) -> Vec<Option<String>> {
    segments
        .iter()
        .map(|&(seg_start, seg_end)| {
            if seg_end <= seg_start {
                return None;
            }
            let duration = seg_end - seg_start;
            let mut overlap_by_speaker: BTreeMap<&str, u64> = BTreeMap::new();
            for turn in turns {
                if turn.end_ms <= seg_start || turn.start_ms >= seg_end {
                    continue;
                }
                let start = turn.start_ms.max(seg_start);
                let end = turn.end_ms.min(seg_end);
                if end > start {
                    *overlap_by_speaker.entry(turn.speaker.as_str()).or_insert(0) += end - start;
                }
            }
            let mut ranked: Vec<(&str, u64)> = overlap_by_speaker.into_iter().collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let (best_speaker, best_overlap) = *ranked.first()?;
            let second_overlap = ranked.get(1).map_or(0, |pair| pair.1);
            if best_overlap.saturating_mul(2) >= duration && best_overlap > second_overlap {
                Some(best_speaker.to_owned())
            } else {
                None
            }
        })
        .collect()
}

/// Aligns `turns` onto `transcript.segments` in place, writing winning
/// `SPEAKER_nn` labels into `WhisperxSegment.speaker` and clearing unlabeled
/// segments.
pub fn apply_diarization_to_transcript(transcript: &mut WhisperxTranscript, turns: &[SpeakerTurn]) {
    let spans: Vec<(u64, u64)> = transcript
        .segments
        .iter()
        .map(|seg| {
            let start = if seg.start.is_finite() && seg.start >= 0.0 {
                (seg.start * 1_000.0).round() as u64
            } else {
                0
            };
            let end = if seg.end.is_finite() && seg.end >= 0.0 {
                (seg.end * 1_000.0).round() as u64
            } else {
                start
            };
            (start, end)
        })
        .collect();
    let aligned = align_turns_to_segments(&spans, turns);
    for (segment, label) in transcript.segments.iter_mut().zip(aligned) {
        segment.speaker = label;
    }
}

/// Builds an additive [`NormalizedBatch`] attaching `broker_diarize`
/// observations and `speaker_candidate` edges onto already-imported transcript
/// segments without duplicating or modifying existing statement rows.
pub fn build_additive_diarization_batch<S: std::hash::BuildHasher>(
    case_id: &CaseId,
    targets: &[DiarizeTarget],
    turns_by_source: &HashMap<String, Vec<SpeakerTurn>, S>,
    diarize_version: &str,
) -> Result<NormalizedBatch> {
    let mut sources = Vec::new();
    let mut edges = Vec::new();

    for target in targets {
        let Some(turns) = turns_by_source.get(&target.source_id) else {
            continue;
        };
        let spans: Vec<(u64, u64)> = target
            .segments
            .iter()
            .map(|seg| (seg.start_ms, seg.end_ms))
            .collect();
        let aligned = align_turns_to_segments(&spans, turns);

        let mut segments = Vec::new();
        for (seg_ref, maybe_label) in target.segments.iter().zip(aligned) {
            let Some(label) = maybe_label else {
                continue;
            };
            let label = validate_anonymous_speaker_label(&label)?;
            let obs_id = format!("{}-spk", seg_ref.statement_content_id);
            let edge_id = format!("{}-speaker-candidate", seg_ref.statement_content_id);
            let provenance = ExtractionProvenance {
                extractor: EXTRACTOR_DIARIZE.to_owned(),
                version: diarize_version.to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            };
            segments.push(NormalizedSegment {
                id: seg_ref.segment_id.clone(),
                locator: seg_ref.locator.clone(),
                page: None,
                start_ms: Some(seg_ref.start_ms),
                end_ms: Some(seg_ref.end_ms),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: obs_id.clone(),
                    kind: ContentKind::Observation,
                    text: format!("Diarization label {label}."),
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
                    extraction: provenance.clone(),
                }],
            });
            edges.push(NormalizedEdge {
                id: edge_id,
                from_kind: NodeKind::Content,
                from_id: seg_ref.statement_content_id.clone(),
                relation: EdgeKind::SpeakerCandidate,
                to_kind: NodeKind::Content,
                to_id: obs_id,
                rationale: format!(
                    "The diarization adapter aligned `{label}` to this exact transcript segment. The label is a speaker candidate, not a person identification."
                ),
                extraction: provenance,
            });
        }

        if !segments.is_empty() {
            let source_kind = if target.source_kind == "video" {
                SourceKind::Video
            } else {
                SourceKind::Audio
            };
            sources.push(NormalizedSource {
                id: target.source_id.clone(),
                production_id: target.production_id.clone(),
                logical_name: target.logical_name.clone(),
                media_type: crate::media_type(&target.path).to_owned(),
                source_kind,
                temporal_relation: TemporalRelation::Unknown,
                sha256: target.sha256.clone(),
                byte_length: target.byte_length,
                integrity_status: gideon::IntegrityStatus::Available,
                disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                segments,
            });
        }
    }

    Ok(NormalizedBatch {
        case_id: case_id.clone(),
        sources,
        edges,
    })
}
