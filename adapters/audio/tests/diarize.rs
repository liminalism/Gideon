//! Diarization alignment and fail-closed anonymous label rules.

#![allow(missing_docs)]

use std::collections::HashMap;
use std::path::Path;

use evidence_adapter_protocol::{DiarizeSegmentRef, DiarizeTarget};
use evidence_audio::{
    DecodedAudio, DiarizationBackend, EXTRACTOR_CHANNEL, EXTRACTOR_DIARIZE, IntakeRequest,
    JsonFileDiarizeBackend, SpeakerTurn, TranscriptBackend, WhisperxSegment, WhisperxTranscript,
    align_turns_to_segments, build_additive_diarization_batch, map_json_file_with_diarization,
    transcribe_with_diarization, validate_anonymous_speaker_label, write_wav,
};
use gideon::{CaseId, ContentKind, EdgeKind, ReviewState, TemporalRelation};
use sha2::{Digest, Sha256};

struct StubSpeech(WhisperxTranscript);
impl TranscriptBackend for StubSpeech {
    fn transcribe(&self, _wav: &Path) -> evidence_audio::Result<WhisperxTranscript> {
        Ok(self.0.clone())
    }
    fn version(&self) -> String {
        "stub-speech@1".to_owned()
    }
}

struct StubDiarize(Vec<SpeakerTurn>, String);
impl DiarizationBackend for StubDiarize {
    fn version(&self) -> String {
        self.1.clone()
    }
    fn turns(&self, _wav: &Path) -> evidence_audio::Result<Vec<SpeakerTurn>> {
        Ok(self.0.clone())
    }
}

fn turn(start_ms: u64, end_ms: u64, speaker: &str) -> SpeakerTurn {
    SpeakerTurn {
        start_ms,
        end_ms,
        speaker: speaker.to_owned(),
    }
}

#[test]
fn overlapping_speech_gets_no_label() {
    // Both speakers cover 100% of [1000, 3000) -> tie -> no label invented.
    let aligned = align_turns_to_segments(
        &[(1_000, 3_000)],
        &[
            turn(1_000, 3_000, "SPEAKER_00"),
            turn(1_000, 3_000, "SPEAKER_01"),
        ],
    );
    assert_eq!(aligned, vec![None]);

    // 50/50 split across [0, 2000) -> tie -> no label invented.
    let split = align_turns_to_segments(
        &[(0, 2_000)],
        &[
            turn(0, 1_000, "SPEAKER_00"),
            turn(1_000, 2_000, "SPEAKER_01"),
        ],
    );
    assert_eq!(split, vec![None]);
}

#[test]
fn segment_under_half_covered_gets_no_label() {
    // 499 ms of 1000 ms (< 50%) -> None; 500 ms of 1000 ms (>= 50%) -> SPEAKER_00.
    let aligned = align_turns_to_segments(
        &[(0, 1_000), (2_000, 3_000)],
        &[turn(0, 499, "SPEAKER_00"), turn(2_000, 2_500, "SPEAKER_00")],
    );
    assert_eq!(aligned, vec![None, Some("SPEAKER_00".to_owned())]);
}

#[test]
fn a_label_that_names_a_person_is_refused() {
    assert!(validate_anonymous_speaker_label("SPEAKER_00").is_ok());
    assert!(validate_anonymous_speaker_label("SPEAKER_12").is_ok());
    assert!(validate_anonymous_speaker_label("Officer Smith").is_err());
    assert!(validate_anonymous_speaker_label("SPEAKER_").is_err());
    assert!(validate_anonymous_speaker_label("speaker_00").is_err());
}

#[test]
fn turns_json_and_backend_produce_identical_batches() {
    let temp = tempfile::tempdir().expect("temp");
    let wav_path = temp.path().join("call.wav");
    let samples = vec![0.1_f32; 48_000 * 3];
    let decoded = DecodedAudio {
        sample_rate: 48_000,
        channels: 1,
        samples,
        sha256: String::new(),
        byte_length: 0,
        media_type: "audio/wav".to_owned(),
    };
    write_wav(&wav_path, &decoded).expect("write wav");

    let transcript = WhisperxTranscript {
        language: Some("en".to_owned()),
        segments: vec![
            WhisperxSegment {
                start: 0.0,
                end: 1.5,
                text: "First speaker line.".to_owned(),
                words: Vec::new(),
                speaker: None,
                avg_logprob: None,
            },
            WhisperxSegment {
                start: 1.5,
                end: 3.0,
                text: "Second speaker line.".to_owned(),
                words: Vec::new(),
                speaker: None,
                avg_logprob: None,
            },
        ],
    };
    let transcript_json = temp.path().join("transcript.json");
    std::fs::write(
        &transcript_json,
        serde_json::to_vec(&transcript).expect("transcript json"),
    )
    .expect("write transcript");

    let turns = vec![
        turn(0, 1_400, "SPEAKER_00"),
        turn(1_600, 3_000, "SPEAKER_01"),
    ];
    let turns_json = temp.path().join("turns.json");
    std::fs::write(&turns_json, serde_json::to_vec(&turns).expect("turns json"))
        .expect("write turns");

    let req = IntakeRequest {
        case_id: CaseId("case-1".to_owned()),
        production_id: "prod-1".to_owned(),
        source_id: "src-1".to_owned(),
        path: wav_path,
        logical_name: Some("call.wav".to_owned()),
        temporal_relation: TemporalRelation::Contemporaneous,
        phone_band: false,
        level_split: false,
        gap_ms: 2_000,
    };

    let from_json = map_json_file_with_diarization(
        &req,
        &transcript_json,
        "stub-speech@1",
        Some(&JsonFileDiarizeBackend {
            path: turns_json,
            version: "broker_diarize@speaker-turns/rev1".to_owned(),
        }),
    )
    .expect("from json");

    let from_live = transcribe_with_diarization(
        &req,
        &StubSpeech(transcript),
        Some(&StubDiarize(
            turns,
            "broker_diarize@speaker-turns/rev1".to_owned(),
        )),
    )
    .expect("from live");

    assert_eq!(from_json.edges, from_live.edges);
    assert_eq!(from_json.edges.len(), 2);
    assert!(
        from_json
            .edges
            .iter()
            .all(|e| e.relation == EdgeKind::SpeakerCandidate
                && e.extraction.extractor == EXTRACTOR_DIARIZE
                && e.extraction.review_state == ReviewState::Suggested)
    );
    let diarize_texts: Vec<&str> = from_live.sources[0]
        .segments
        .iter()
        .flat_map(|s| &s.content)
        .filter(|c| c.extraction.extractor == EXTRACTOR_DIARIZE)
        .map(|c| {
            assert!(c.speaker_entity_id.is_none());
            assert_eq!(c.kind, ContentKind::Observation);
            c.text.as_str()
        })
        .collect();
    assert_eq!(
        diarize_texts,
        vec![
            "Diarization label SPEAKER_00.",
            "Diarization label SPEAKER_01."
        ]
    );
}

#[test]
fn channel_split_and_diarization_observations_coexist() {
    let temp = tempfile::tempdir().expect("temp");
    let wav_path = temp.path().join("stereo_911.wav");
    // 2 seconds of stereo 48 kHz: channel 0 loud, channel 1 silent.
    let mut samples = Vec::with_capacity(48_000 * 2 * 2);
    for i in 0..(48_000 * 2) {
        let tone = (i as f32 * 0.05).sin() * 0.5;
        samples.push(tone);
        samples.push(0.0);
    }
    write_wav(
        &wav_path,
        &DecodedAudio {
            sample_rate: 48_000,
            channels: 2,
            samples,
            sha256: String::new(),
            byte_length: 0,
            media_type: "audio/wav".to_owned(),
        },
    )
    .expect("write stereo");

    let transcript = WhisperxTranscript {
        language: Some("en".to_owned()),
        segments: vec![WhisperxSegment {
            start: 0.0,
            end: 2.0,
            text: "911 what is your emergency?".to_owned(),
            words: Vec::new(),
            speaker: None,
            avg_logprob: None,
        }],
    };
    let req = IntakeRequest {
        case_id: CaseId("case-911".to_owned()),
        production_id: "prod-1".to_owned(),
        source_id: "src-911".to_owned(),
        path: wav_path.clone(),
        logical_name: Some("stereo_911.wav".to_owned()),
        temporal_relation: TemporalRelation::Contemporaneous,
        phone_band: false,
        level_split: false,
        gap_ms: 2_000,
    };
    let batch = transcribe_with_diarization(
        &req,
        &StubSpeech(transcript),
        Some(&StubDiarize(
            vec![turn(0, 2_000, "SPEAKER_00")],
            "broker_diarize@speaker-turns/rev1".to_owned(),
        )),
    )
    .expect("transcribe");
    let extractors: Vec<&str> = batch.sources[0].segments[0]
        .content
        .iter()
        .map(|c| c.extraction.extractor.as_str())
        .collect();
    assert!(extractors.contains(&EXTRACTOR_CHANNEL));
    assert!(extractors.contains(&EXTRACTOR_DIARIZE));

    // Also verify additive batch builder omits unlabeled segments cleanly.
    let bytes = std::fs::read(&wav_path).expect("read");
    let target = DiarizeTarget {
        source_id: "src-911".to_owned(),
        production_id: "prod-1".to_owned(),
        path: wav_path,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        byte_length: bytes.len() as u64,
        logical_name: "stereo_911.wav".to_owned(),
        source_kind: "audio".to_owned(),
        segments: vec![
            DiarizeSegmentRef {
                segment_id: "seg-0".to_owned(),
                statement_content_id: "stmt-0".to_owned(),
                locator: "00:00:00.000-00:00:02.000".to_owned(),
                start_ms: 0,
                end_ms: 2_000,
            },
            DiarizeSegmentRef {
                segment_id: "seg-1".to_owned(),
                statement_content_id: "stmt-1".to_owned(),
                locator: "00:00:02.000-00:00:04.000".to_owned(),
                start_ms: 2_000,
                end_ms: 4_000,
            },
        ],
    };
    let turns_map = HashMap::from([("src-911".to_owned(), vec![turn(0, 1_800, "SPEAKER_00")])]);
    let additive = build_additive_diarization_batch(
        &CaseId("case-911".to_owned()),
        &[target],
        &turns_map,
        "broker_diarize@speaker-turns/rev1",
    )
    .expect("additive batch");
    assert_eq!(additive.sources.len(), 1);
    assert_eq!(additive.sources[0].segments.len(), 1);
    assert_eq!(additive.sources[0].segments[0].id, "seg-0");
    assert_eq!(additive.edges.len(), 1);
    assert_eq!(additive.edges[0].from_id, "stmt-0");
    assert_eq!(additive.edges[0].to_id, "stmt-0-spk");
}
