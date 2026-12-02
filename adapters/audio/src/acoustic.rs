//! Non-speech acoustic event tagging backend and additive batch builder.
//!
//! Sends 16 kHz mono f32le PCM to `Operation::TagAudioEvents` on the local
//! Evidence inference broker and maps returned acoustic events (`siren`,
//! `gunshot_or_explosion`, `shouting_or_screaming`, `glass_breaking`, `alarm`,
//! `crying`, `dog_barking`) into suggested `observation` rows on the original
//! recording timeline.

use std::collections::HashMap;
use std::path::Path;

use evidence_adapter_protocol::AcousticTarget;
use evidence_trt::{Client, InputMetadata, Operation, Request, ResultBody};
use gideon::{
    CaseId, ContentKind, ExtractionProvenance, NormalizedBatch, NormalizedContent,
    NormalizedSegment, NormalizedSource, ReviewState, SourceKind, TemporalRelation,
};

use crate::decode::decode_wav;
use crate::map::format_locator;
use crate::trt::ASR_RATE;
use crate::{Error, Result};

/// Extractor name stamped on non-speech acoustic event observations.
pub const EXTRACTOR_ACOUSTIC_EVENTS: &str = "audio_events";

/// One acoustic event observation on the original PCM timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct AcousticEventHit {
    /// Start on the original timeline, in milliseconds.
    pub start_ms: u64,
    /// End on the original timeline, in milliseconds.
    pub end_ms: u64,
    /// Curated acoustic event category.
    pub label: String,
    /// Peak window confidence in `0.0..=1.0`.
    pub confidence: f64,
}

/// Non-speech acoustic event backend served by the local Evidence inference broker.
#[derive(Debug, Clone)]
pub struct TrtAcousticBackend {
    /// Local broker endpoint.
    pub endpoint: String,
    /// Checksum-pinned model-pack identifier (`acoustic-events`).
    pub model: String,
    /// Immutable model/export revision.
    pub revision: String,
    /// Minimum confidence required to retain an event.
    pub min_confidence: f64,
}

impl TrtAcousticBackend {
    /// Extractor version string stamped on emitted `audio_events` observations.
    #[must_use]
    pub fn version(&self) -> String {
        format!(
            "{EXTRACTOR_ACOUSTIC_EVENTS}@{}/{}",
            self.model, self.revision
        )
    }

    /// Scans `wav` for non-speech acoustic events via `Operation::TagAudioEvents`.
    pub fn detect(&self, wav: &Path) -> Result<Vec<AcousticEventHit>> {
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
                    operation: Operation::TagAudioEvents,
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
        let ResultBody::AcousticEvents { events } = result else {
            return Err(Error::Backend(
                "inference broker returned a non-acoustic-event result".to_owned(),
            ));
        };
        Ok(events
            .into_iter()
            .filter(|ev| f64::from(ev.confidence) >= self.min_confidence)
            .map(|ev| AcousticEventHit {
                start_ms: ev.start_ms,
                end_ms: ev.end_ms,
                label: ev.label,
                confidence: f64::from(ev.confidence),
            })
            .collect())
    }
}

/// Formats a human-readable observation label for a curated acoustic category.
fn format_event_label(category: &str) -> String {
    match category {
        "siren" => "Acoustic event: siren".to_owned(),
        "gunshot_or_explosion" => "Acoustic event: gunshot or loud bang".to_owned(),
        "shouting_or_screaming" => "Acoustic event: shouting or screaming".to_owned(),
        "glass_breaking" => "Acoustic event: glass breaking".to_owned(),
        "alarm" => "Acoustic event: alarm".to_owned(),
        "crying" => "Acoustic event: crying".to_owned(),
        "dog_barking" => "Acoustic event: dog barking".to_owned(),
        other => format!("Acoustic event: {other}"),
    }
}

/// Builds an additive [`NormalizedBatch`] containing only suggested
/// `audio_events` observations on the declared recordings.
pub fn build_additive_acoustic_events_batch<S: std::hash::BuildHasher>(
    case_id: &CaseId,
    targets: &[AcousticTarget],
    events_by_source: &HashMap<String, Vec<AcousticEventHit>, S>,
    extractor_version: &str,
) -> NormalizedBatch {
    let mut sources = Vec::new();
    for target in targets {
        let Some(hits) = events_by_source.get(&target.source_id) else {
            continue;
        };
        if hits.is_empty() {
            continue;
        }
        let segments = hits
            .iter()
            .enumerate()
            .map(|(idx, hit)| {
                let seg_id = format!(
                    "{}-acoustic-{:04}-{}-{}",
                    target.source_id,
                    idx + 1,
                    hit.start_ms,
                    hit.end_ms
                );
                let content_id = format!("{seg_id}-obs");
                NormalizedSegment {
                    id: seg_id,
                    locator: format_locator(hit.start_ms, hit.end_ms),
                    page: None,
                    start_ms: Some(hit.start_ms),
                    end_ms: Some(hit.end_ms),
                    bounding_box: None,
                    content: vec![NormalizedContent {
                        id: content_id,
                        kind: ContentKind::Observation,
                        text: format_event_label(&hit.label),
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
                            extractor: EXTRACTOR_ACOUSTIC_EVENTS.to_owned(),
                            version: extractor_version.to_owned(),
                            machine_generated: true,
                            confidence: Some(hit.confidence.clamp(0.0, 1.0)),
                            review_state: ReviewState::Suggested,
                        },
                    }],
                }
            })
            .collect();
        let source_kind = if target.source_kind == "video" {
            SourceKind::Video
        } else {
            SourceKind::Audio
        };
        sources.push(NormalizedSource {
            id: target.source_id.clone(),
            production_id: target.production_id.clone(),
            logical_name: target.logical_name.clone(),
            media_type: if source_kind == SourceKind::Video {
                "video/mp4".to_owned()
            } else {
                "audio/wav".to_owned()
            },
            source_kind,
            temporal_relation: TemporalRelation::Unknown,
            sha256: target.sha256.clone(),
            byte_length: target.byte_length,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments,
        });
    }
    NormalizedBatch {
        case_id: case_id.clone(),
        sources,
        edges: Vec::new(),
    }
}
