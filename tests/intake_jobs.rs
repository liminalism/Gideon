//! Persistent intake queue and atomic manifest import.

#![allow(missing_docs)]

use evidence_adapter_protocol::{
    ADAPTER_PROTOCOL_VERSION, AcousticTarget, AdapterArtifact, AdapterJobRequest, AdapterProfile,
    AdapterResultManifest, AdapterSourceLocation, DEFAULT_ACOUSTIC_MODEL, DEFAULT_CAPTION_MODEL,
    DEFAULT_DIARIZATION_MODEL, DEFAULT_EMBED_MODEL, DEFAULT_SPEECH_MODEL, EmbedStillCandidate,
    ModelRef, StillObservationTarget, TemporalRelationArg, VideoTier,
};
use gideon::{
    CaseId, ContentKind, EdgeKind, ExtractionProvenance, IndexedKeyframe, IntakeJobState,
    KeyframeIndex, NewIntakeJob, NodeKind, NormalizedBatch, NormalizedContent, NormalizedEdge,
    NormalizedSegment, NormalizedSource, ProposedCase, ReviewDecision, ReviewState, ReviewTarget,
    SourceKind, Store, SuggestionKind, TemporalRelation,
};
use sha2::{Digest, Sha256};

fn open_case(store: &mut Store) -> (CaseId, String) {
    let opened = store
        .open_case(&ProposedCase {
            id: Some("case-intake".to_owned()),
            name: "State v. Queue".to_owned(),
            reference: None,
            jurisdiction: None,
            production: Some("Production 1".to_owned()),
        })
        .expect("open case");
    (CaseId(opened.id), opened.production.id)
}

fn request(root: &std::path::Path, production: &str, job: &str) -> AdapterJobRequest {
    let original = root.join("original.wav");
    std::fs::write(&original, b"synthetic original").expect("write original");
    let bytes = std::fs::read(&original).expect("read original");
    AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job.to_owned(),
        case_id: "case-intake".to_owned(),
        production_id: production.to_owned(),
        source_id: format!("source-{job}"),
        original_path: original,
        original_sha256: hex::encode(Sha256::digest(&bytes)),
        original_byte_length: bytes.len() as u64,
        logical_name: "original.wav".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: root.join(job).join("attempt-0001"),
        profile: AdapterProfile::Audio {
            broker_endpoint: "evidence-trt".to_owned(),
            speech: ModelRef {
                id: DEFAULT_SPEECH_MODEL.to_owned(),
                revision: "revision".to_owned(),
            },
            diarization: None,
            language: "en".to_owned(),
            phone_band: false,
            level_split: false,
            gap_ms: 2_000,
        },
    }
}

fn batch(request: &AdapterJobRequest) -> NormalizedBatch {
    NormalizedBatch {
        case_id: CaseId(request.case_id.clone()),
        sources: vec![NormalizedSource {
            id: request.source_id.clone(),
            production_id: request.production_id.clone(),
            logical_name: request.logical_name.clone(),
            media_type: "audio/wav".to_owned(),
            source_kind: SourceKind::Audio,
            temporal_relation: TemporalRelation::Unknown,
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

fn enqueue(store: &mut Store, request: &AdapterJobRequest) {
    store
        .enqueue_intake_job(&NewIntakeJob {
            request_json: serde_json::to_string_pretty(request).expect("request JSON"),
        })
        .expect("enqueue");
}

#[test]
fn result_manifest_commits_source_location_artifacts_and_terminal_state_together() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("case.sqlite");
    let mut store = Store::open(&database).expect("store");
    let (_, production) = open_case(&mut store);
    let request = request(temp.path(), &production, "job-complete");
    enqueue(&mut store, &request);
    assert_eq!(
        store
            .claim_next_intake_job()
            .expect("claim")
            .expect("job")
            .state,
        IntakeJobState::Running
    );
    store
        .mark_intake_importing(&request.job_id)
        .expect("importing");
    std::fs::create_dir_all(&request.artifacts_dir).expect("artifact directory");
    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    std::fs::write(
        &batch_path,
        serde_json::to_vec_pretty(&batch(&request)).expect("batch JSON"),
    )
    .expect("write batch");
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: vec![AdapterSourceLocation {
            source_id: request.source_id.clone(),
            path: request.original_path.clone(),
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
        }],
        artifacts: vec![AdapterArtifact {
            kind: "normalized_batch".to_owned(),
            path: batch_path,
            sha256: None,
        }],
    };
    store
        .commit_intake_result(&request.job_id, &manifest)
        .expect("atomic commit");

    assert_eq!(
        store.intake_job(&request.job_id).expect("job").state,
        IntakeJobState::Completed
    );
    assert_eq!(
        store
            .source_location(&request.source_id)
            .expect("location")
            .path,
        request.original_path
    );
    assert_ne!(
        store
            .intake_artifacts(&request.job_id)
            .expect("artifacts")
            .len(),
        0
    );
}

#[test]
fn duplicate_preflight_and_restart_recovery_happen_before_model_work() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("case.sqlite");
    let mut store = Store::open(&database).expect("store");
    let (_, production) = open_case(&mut store);
    let first = request(temp.path(), &production, "job-first");
    enqueue(&mut store, &first);

    let mut duplicate = first.clone();
    duplicate.job_id = "job-duplicate".to_owned();
    duplicate.source_id = "source-duplicate".to_owned();
    duplicate.artifacts_dir = temp.path().join("job-duplicate").join("attempt-0001");
    let error = store
        .enqueue_intake_job(&NewIntakeJob {
            request_json: serde_json::to_string(&duplicate).expect("JSON"),
        })
        .expect_err("duplicate original");
    assert!(error.to_string().contains("source hash"), "{error}");

    store.claim_next_intake_job().expect("claim").expect("job");
    drop(store);
    let mut store = Store::open(&database).expect("reopen");
    assert_eq!(store.recover_interrupted_intake_jobs().expect("recover"), 1);
    assert_eq!(
        store.intake_job(&first.job_id).expect("job").state,
        IntakeJobState::Interrupted
    );
}

#[test]
fn retry_uses_a_new_attempt_directory_and_relink_requires_the_same_bytes() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("case.sqlite")).expect("store");
    let (_, production) = open_case(&mut store);
    let request = request(temp.path(), &production, "job-retry");
    enqueue(&mut store, &request);
    store.claim_next_intake_job().expect("claim").expect("job");
    store
        .fail_intake_job(&request.job_id, "synthetic crash")
        .expect("fail");

    let mut retry = request.clone();
    retry.artifacts_dir = temp.path().join("job-retry").join("attempt-0002");
    let retried = store
        .retry_intake_job(
            &request.job_id,
            &serde_json::to_string_pretty(&retry).expect("retry JSON"),
        )
        .expect("retry");
    assert_eq!(retried.attempt, 2);
    assert_eq!(retried.artifact_dir, retry.artifacts_dir);

    // Relinking is exercised after a direct import, independent of queue state.
    let mut direct = request.clone();
    direct.source_id = "source-direct".to_owned();
    store
        .import_normalized(&batch(&direct))
        .expect("direct import");
    let moved = temp.path().join("moved.wav");
    std::fs::copy(&direct.original_path, &moved).expect("move copy");
    assert_eq!(
        store
            .relink_source(&direct.source_id, &moved)
            .expect("matching relink")
            .path,
        moved
    );
    let changed = temp.path().join("changed.wav");
    std::fs::write(&changed, b"changed").expect("changed file");
    assert!(store.relink_source(&direct.source_id, &changed).is_err());
}

#[test]
fn escaped_artifact_path_is_rejected_without_partial_import() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("case.sqlite")).expect("store");
    let (_, production) = open_case(&mut store);
    let request = request(temp.path(), &production, "job-escape");
    enqueue(&mut store, &request);
    store.claim_next_intake_job().expect("claim").expect("job");
    store
        .mark_intake_importing(&request.job_id)
        .expect("importing");
    std::fs::create_dir_all(&request.artifacts_dir).expect("artifact directory");
    let escaped = temp.path().join("escaped.json");
    std::fs::write(
        &escaped,
        serde_json::to_vec(&batch(&request)).expect("batch JSON"),
    )
    .expect("write batch");
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: escaped,
        keyframe_index_path: None,
        source_locations: vec![AdapterSourceLocation {
            source_id: request.source_id.clone(),
            path: request.original_path.clone(),
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
        }],
        artifacts: Vec::new(),
    };
    assert!(
        store
            .commit_intake_result(&request.job_id, &manifest)
            .is_err()
    );
    assert!(store.source_location(&request.source_id).is_err());
    assert_eq!(
        store.intake_job(&request.job_id).expect("job").state,
        IntakeJobState::Importing
    );
}

#[test]
fn committing_job_appends_segments_to_already_registered_zero_segment_source() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("case.sqlite")).expect("store");
    let (case_id, production) = open_case(&mut store);
    let request = request(temp.path(), &production, "job-append");

    // 1. Register the untouched original immediately with zero segments and its location.
    store
        .import_normalized(&batch(&request))
        .expect("initial zero-segment registration");
    store
        .relink_source(&request.source_id, &request.original_path)
        .expect("initial location");

    // 2. Queue and commit an adapter result carrying real transcript segments on the same source_id.
    enqueue(&mut store, &request);
    store.claim_next_intake_job().expect("claim").expect("job");
    store
        .mark_intake_importing(&request.job_id)
        .expect("importing");
    std::fs::create_dir_all(&request.artifacts_dir).expect("artifact directory");

    let mut populated = batch(&request);
    populated.sources[0].segments.push(NormalizedSegment {
        id: "seg-spoken-1".to_owned(),
        locator: "00:00:00.500-00:00:02.000".to_owned(),
        page: None,
        start_ms: Some(500),
        end_ms: Some(2_000),
        bounding_box: None,
        content: vec![NormalizedContent {
            id: "cnt-spoken-1".to_owned(),
            kind: ContentKind::Statement,
            text: "Dispatch, copy.".to_owned(),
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
                extractor: "broker_asr".to_owned(),
                version: "broker_asr@parakeet-tdt-0.6b-v3/rev".to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            },
        }],
    });
    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    std::fs::write(
        &batch_path,
        serde_json::to_vec_pretty(&populated).expect("batch JSON"),
    )
    .expect("write batch");
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: vec![AdapterSourceLocation {
            source_id: request.source_id.clone(),
            path: request.original_path.clone(),
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
        }],
        artifacts: vec![AdapterArtifact {
            kind: "normalized_batch".to_owned(),
            path: batch_path,
            sha256: None,
        }],
    };
    store
        .commit_intake_result(&request.job_id, &manifest)
        .expect("append commit onto existing source");

    assert_eq!(
        store.intake_job(&request.job_id).expect("job").state,
        IntakeJobState::Completed
    );
    let hits = store.search(&case_id, "Dispatch", 10).expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].source, request.logical_name);
}

#[test]
fn video_sync_edges_only_job_commits_and_rejects_undeclared_sources() {
    use evidence_adapter_protocol::{
        DEFAULT_SYNC_MIN_PEAK, DEFAULT_SYNC_MIN_PROMINENCE, DEFAULT_SYNC_WORK_RATE_HZ,
        SyncCandidate,
    };
    use gideon::{EdgeKind, NodeKind, NormalizedEdge};

    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("case.sqlite");
    let mut store = Store::open(&database).expect("store");
    let (case_id, production) = open_case(&mut store);

    let file_a = temp.path().join("cam_a.wav");
    let file_b = temp.path().join("cam_b.wav");
    std::fs::write(&file_a, b"camera-a-bytes").expect("write a");
    std::fs::write(&file_b, b"camera-b-bytes").expect("write b");
    let hash_a = hex::encode(Sha256::digest(b"camera-a-bytes"));
    let hash_b = hex::encode(Sha256::digest(b"camera-b-bytes"));

    store
        .import_normalized(&NormalizedBatch {
            case_id: case_id.clone(),
            sources: vec![
                NormalizedSource {
                    id: "src-a".to_owned(),
                    production_id: production.clone(),
                    logical_name: "cam_a.wav".to_owned(),
                    media_type: "audio/wav".to_owned(),
                    source_kind: SourceKind::Audio,
                    temporal_relation: TemporalRelation::Contemporaneous,
                    sha256: hash_a.clone(),
                    byte_length: 14,
                    integrity_status: gideon::IntegrityStatus::Available,
                    disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                    segments: Vec::new(),
                },
                NormalizedSource {
                    id: "src-b".to_owned(),
                    production_id: production.clone(),
                    logical_name: "cam_b.wav".to_owned(),
                    media_type: "audio/wav".to_owned(),
                    source_kind: SourceKind::Audio,
                    temporal_relation: TemporalRelation::Contemporaneous,
                    sha256: hash_b.clone(),
                    byte_length: 14,
                    integrity_status: gideon::IntegrityStatus::Available,
                    disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                    segments: Vec::new(),
                },
            ],
            edges: Vec::new(),
        })
        .expect("import two sources");
    store.relink_source("src-a", &file_a).expect("loc a");
    store.relink_source("src-b", &file_b).expect("loc b");

    // Enqueue a VideoSync job on the two registered sources.
    let sync_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-sync-1".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "src-a".to_owned(),
        original_path: file_a.clone(),
        original_sha256: hash_a.clone(),
        original_byte_length: 14,
        logical_name: "Audio sync (2 recordings)".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: temp.path().join("job-sync-1"),
        profile: AdapterProfile::VideoSync {
            sources: vec![
                SyncCandidate {
                    source_id: "src-a".to_owned(),
                    logical_name: "cam_a.wav".to_owned(),
                    path: file_a.clone(),
                    sha256: hash_a.clone(),
                    byte_length: 14,
                },
                SyncCandidate {
                    source_id: "src-b".to_owned(),
                    logical_name: "cam_b.wav".to_owned(),
                    path: file_b.clone(),
                    sha256: hash_b.clone(),
                    byte_length: 14,
                },
            ],
            skip_pairs: Vec::new(),
            work_rate_hz: DEFAULT_SYNC_WORK_RATE_HZ,
            max_lag_ms: None,
            min_peak: DEFAULT_SYNC_MIN_PEAK,
            min_prominence: DEFAULT_SYNC_MIN_PROMINENCE,
        },
    };
    enqueue(&mut store, &sync_req);
    store.claim_next_intake_job().expect("claim").expect("job");
    store
        .mark_intake_importing(&sync_req.job_id)
        .expect("importing");
    std::fs::create_dir_all(&sync_req.artifacts_dir).expect("artifacts dir");

    // 1. An edge pointing to an undeclared source must be refused.
    let bad_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: Vec::new(),
        edges: vec![NormalizedEdge {
            id: "sync-bad".to_owned(),
            from_kind: NodeKind::Source,
            from_id: "src-a".to_owned(),
            relation: EdgeKind::TemporallyOverlaps,
            to_kind: NodeKind::Source,
            to_id: "src-undeclared".to_owned(),
            rationale: "bad".to_owned(),
            extraction: ExtractionProvenance {
                extractor: "audio_cross_correlation".to_owned(),
                version: "0.1.0".to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            },
        }],
    };
    let batch_path = sync_req.artifacts_dir.join("normalized-batch.json");
    std::fs::write(&batch_path, serde_json::to_vec(&bad_batch).expect("json")).expect("write");
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: sync_req.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: Vec::new(),
        artifacts: vec![AdapterArtifact {
            kind: "normalized_batch".to_owned(),
            path: batch_path.clone(),
            sha256: None,
        }],
    };
    assert!(
        store
            .commit_intake_result(&sync_req.job_id, &manifest)
            .is_err()
    );

    // 2. A valid edges-only batch commits cleanly and surfaces in source_sync_alignments.
    let good_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: Vec::new(),
        edges: vec![NormalizedEdge {
            id: "sync-src-a-src-b".to_owned(),
            from_kind: NodeKind::Source,
            from_id: "src-a".to_owned(),
            relation: EdgeKind::TemporallyOverlaps,
            to_kind: NodeKind::Source,
            to_id: "src-b".to_owned(),
            rationale: "audio cross-correlation: `cam_b.wav` lags `cam_a.wav` by 1500 ms"
                .to_owned(),
            extraction: ExtractionProvenance {
                extractor: "audio_cross_correlation".to_owned(),
                version: "0.1.0".to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            },
        }],
    };
    std::fs::write(&batch_path, serde_json::to_vec(&good_batch).expect("json")).expect("write");
    store
        .commit_intake_result(&sync_req.job_id, &manifest)
        .expect("commit edges-only sync batch");

    assert_eq!(
        store.intake_job(&sync_req.job_id).expect("job").state,
        IntakeJobState::Completed
    );
    let alignments_a = store
        .source_sync_alignments(&case_id, "src-a")
        .expect("alignments a");
    assert_eq!(alignments_a.len(), 1);
    assert_eq!(alignments_a[0].partner_source_id, "src-b");
    let alignments_b = store
        .source_sync_alignments(&case_id, "src-b")
        .expect("alignments b");
    assert_eq!(alignments_b.len(), 1);
    assert_eq!(alignments_b[0].partner_source_id, "src-a");

    // 3. A second additive job with a different profile on src-a is admitted after migration.
    let transcript_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-audio-a".to_owned(),
        case_id: case_id.0,
        production_id: production,
        source_id: "src-a".to_owned(),
        original_path: file_a,
        original_sha256: hash_a,
        original_byte_length: 14,
        logical_name: "cam_a.wav".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: temp.path().join("job-audio-a"),
        profile: AdapterProfile::Audio {
            broker_endpoint: "evidence-trt".to_owned(),
            speech: ModelRef {
                id: DEFAULT_SPEECH_MODEL.to_owned(),
                revision: "rev-1".to_owned(),
            },
            diarization: None,
            language: "auto".to_owned(),
            phone_band: false,
            level_split: false,
            gap_ms: 2_000,
        },
    };
    enqueue(&mut store, &transcript_req);
    assert_eq!(
        store.intake_job("job-audio-a").expect("audio job").state,
        IntakeJobState::Queued
    );
}

#[test]
fn legacy_unique_source_id_intake_jobs_table_migrates_cleanly() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("legacy.sqlite");
    {
        let mut store = Store::open(&database).expect("initial open");
        let (_, production) = open_case(&mut store);
        let first = request(temp.path(), &production, "job-legacy");
        enqueue(&mut store, &first);
    }
    // Simulate a pre-v13 database whose intake_jobs table carries UNIQUE(case_id, source_id).
    {
        let conn = rusqlite::Connection::open(&database).expect("raw sqlite");
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             BEGIN;
             CREATE TABLE intake_jobs_old (
                 id TEXT PRIMARY KEY,
                 case_id TEXT NOT NULL REFERENCES cases(id),
                 production_id TEXT NOT NULL REFERENCES productions(id),
                 source_id TEXT NOT NULL,
                 modality TEXT NOT NULL CHECK(modality IN ('document','audio','video')),
                 profile TEXT NOT NULL,
                 original_path TEXT NOT NULL,
                 original_sha256 TEXT NOT NULL CHECK(length(original_sha256) = 64),
                 original_byte_length INTEGER NOT NULL CHECK(original_byte_length > 0),
                 logical_name TEXT NOT NULL,
                 request_json TEXT NOT NULL CHECK(json_valid(request_json)),
                 artifact_dir TEXT NOT NULL,
                 state TEXT NOT NULL CHECK(state IN ('queued','running','importing','completed','failed','interrupted')),
                 attempt INTEGER NOT NULL DEFAULT 1 CHECK(attempt > 0),
                 stage TEXT,
                 progress_completed INTEGER CHECK(progress_completed IS NULL OR progress_completed >= 0),
                 progress_total INTEGER CHECK(progress_total IS NULL OR progress_total >= 0),
                 message TEXT,
                 error TEXT,
                 created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                 started_at TEXT,
                 finished_at TEXT,
                 UNIQUE(case_id, source_id)
             ) STRICT;
             INSERT INTO intake_jobs_old SELECT * FROM intake_jobs;
             DROP TABLE intake_jobs;
             ALTER TABLE intake_jobs_old RENAME TO intake_jobs;
             COMMIT;
             PRAGMA user_version = 12;
             PRAGMA foreign_keys = ON;",
        )
        .expect("simulate v12 schema");
    }

    // Reopening via Store::open migrates to v13 and preserves existing jobs.
    let store = Store::open(&database).expect("reopen and migrate");
    assert_eq!(
        store.intake_job("job-legacy").expect("preserved job").state,
        IntakeJobState::Queued
    );
}

#[test]
fn video_embed_job_commits_index_only_rejects_undeclared_stills_and_skips_indexed() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("embed.sqlite")).expect("open");
    let (case_id, production) = open_case(&mut store);

    let video_path = temp.path().join("bwc_001.mp4");
    let still_1_path = temp.path().join("still_001.jpg");
    let still_2_path = temp.path().join("still_002.jpg");
    std::fs::write(&video_path, b"video-bytes").expect("write video");
    std::fs::write(&still_1_path, b"fake-jpeg-still-one").expect("write still 1");
    std::fs::write(&still_2_path, b"fake-jpeg-still-two").expect("write still 2");
    let hash_vid = hex::encode(Sha256::digest(b"video-bytes"));
    let hash_1 = hex::encode(Sha256::digest(b"fake-jpeg-still-one"));
    let hash_2 = hex::encode(Sha256::digest(b"fake-jpeg-still-two"));

    // Tier 1 video job commits the parent video, two derived still sources,
    // derived_from edges, and retained still source_locations.
    let tier1_dir = temp.path().join("job-video-t1");
    std::fs::create_dir_all(&tier1_dir).expect("mkdir t1");
    let tier1_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-video-t1".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "vid-1".to_owned(),
        original_path: video_path,
        original_sha256: hash_vid.clone(),
        original_byte_length: 11,
        logical_name: "bwc_001.mp4".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: tier1_dir.clone(),
        profile: AdapterProfile::Video {
            broker_endpoint: "evidence-trt".to_owned(),
            tier: VideoTier::Tier1,
            ocr: None,
            speech: None,
            diarization: None,
            embedding: None,
            detector: None,
            caption: None,
            language: "auto".to_owned(),
            threshold: 0.35,
            gap_ms: 2_000,
            mute_gap_ms: 0,
            sample_gap_ms: 10_000,
            sample_dedup_ms: 1_500,
            detector_confidence: 0.5,
            caption_prompt: String::new(),
        },
    };
    enqueue(&mut store, &tier1_req);
    store.claim_next_intake_job().expect("claim t1");
    store
        .mark_intake_importing(&tier1_req.job_id)
        .expect("importing t1");

    let derived_prov = ExtractionProvenance {
        extractor: "evidence-video".to_owned(),
        version: "0.1.0".to_owned(),
        machine_generated: true,
        confidence: None,
        review_state: ReviewState::Suggested,
    };
    let still_content = |id: &str, text: &str| NormalizedContent {
        id: id.to_owned(),
        kind: ContentKind::Observation,
        text: text.to_owned(),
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
        extraction: derived_prov.clone(),
    };
    let tier1_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![
            NormalizedSource {
                id: "vid-1".to_owned(),
                production_id: production.clone(),
                logical_name: "bwc_001.mp4".to_owned(),
                media_type: "video/mp4".to_owned(),
                source_kind: SourceKind::Video,
                temporal_relation: TemporalRelation::Unknown,
                sha256: hash_vid.clone(),
                byte_length: 11,
                integrity_status: gideon::IntegrityStatus::Available,
                disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                segments: Vec::new(),
            },
            NormalizedSource {
                id: "still-1".to_owned(),
                production_id: production.clone(),
                logical_name: "bwc_001_0005s.jpg".to_owned(),
                media_type: "image/jpeg".to_owned(),
                source_kind: SourceKind::Other,
                temporal_relation: TemporalRelation::Unknown,
                sha256: hash_1.clone(),
                byte_length: 19,
                integrity_status: gideon::IntegrityStatus::Available,
                disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                segments: vec![NormalizedSegment {
                    id: "seg-still-1".to_owned(),
                    locator: "00:00:05.000".to_owned(),
                    page: None,
                    start_ms: Some(5_000),
                    end_ms: Some(5_000),
                    bounding_box: None,
                    content: vec![still_content("cnt-still-1", "keyframe at 00:00:05.000")],
                }],
            },
            NormalizedSource {
                id: "still-2".to_owned(),
                production_id: production.clone(),
                logical_name: "bwc_001_0015s.jpg".to_owned(),
                media_type: "image/jpeg".to_owned(),
                source_kind: SourceKind::Other,
                temporal_relation: TemporalRelation::Unknown,
                sha256: hash_2.clone(),
                byte_length: 19,
                integrity_status: gideon::IntegrityStatus::Available,
                disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                segments: vec![NormalizedSegment {
                    id: "seg-still-2".to_owned(),
                    locator: "00:00:15.000".to_owned(),
                    page: None,
                    start_ms: Some(15_000),
                    end_ms: Some(15_000),
                    bounding_box: None,
                    content: vec![still_content("cnt-still-2", "keyframe at 00:00:15.000")],
                }],
            },
        ],
        edges: vec![
            NormalizedEdge {
                id: "der-still-1".to_owned(),
                from_kind: NodeKind::Source,
                from_id: "still-1".to_owned(),
                relation: EdgeKind::DerivedFrom,
                to_kind: NodeKind::Source,
                to_id: "vid-1".to_owned(),
                rationale: "scene keyframe".to_owned(),
                extraction: derived_prov.clone(),
            },
            NormalizedEdge {
                id: "der-still-2".to_owned(),
                from_kind: NodeKind::Source,
                from_id: "still-2".to_owned(),
                relation: EdgeKind::DerivedFrom,
                to_kind: NodeKind::Source,
                to_id: "vid-1".to_owned(),
                rationale: "scene keyframe".to_owned(),
                extraction: derived_prov,
            },
        ],
    };
    let t1_batch_path = tier1_dir.join("normalized-batch.json");
    std::fs::write(
        &t1_batch_path,
        serde_json::to_vec(&tier1_batch).expect("json"),
    )
    .expect("write t1");
    let t1_manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: tier1_req.job_id.clone(),
        batch_path: t1_batch_path,
        keyframe_index_path: None,
        source_locations: vec![
            AdapterSourceLocation {
                source_id: "vid-1".to_owned(),
                path: tier1_req.original_path.clone(),
                sha256: hash_vid,
                byte_length: 11,
            },
            AdapterSourceLocation {
                source_id: "still-1".to_owned(),
                path: still_1_path.clone(),
                sha256: hash_1.clone(),
                byte_length: 19,
            },
            AdapterSourceLocation {
                source_id: "still-2".to_owned(),
                path: still_2_path,
                sha256: hash_2,
                byte_length: 19,
            },
        ],
        artifacts: Vec::new(),
    };
    store
        .commit_intake_result(&tier1_req.job_id, &t1_manifest)
        .expect("commit tier1 video");

    let candidates = store
        .visual_index_candidates(&case_id, DEFAULT_EMBED_MODEL, None)
        .expect("candidates");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].video_source_id, "vid-1");
    assert_eq!(candidates[0].total_stills, 2);
    assert_eq!(candidates[0].indexed_stills, 0);
    assert_eq!(candidates[0].unindexed_stills, 2);

    let unindexed = store
        .unindexed_stills(&case_id, DEFAULT_EMBED_MODEL, &[])
        .expect("unindexed");
    assert_eq!(unindexed.len(), 2);

    // Enqueue a VideoEmbed job covering only still-1 first.
    let job_dir = temp.path().join("job-embed-1");
    std::fs::create_dir_all(&job_dir).expect("mkdir");
    let embed_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-embed-1".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "vid-1".to_owned(),
        original_path: still_1_path.clone(),
        original_sha256: hash_1.clone(),
        original_byte_length: 19,
        logical_name: "Visual index (1 frame)".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: job_dir.clone(),
        profile: AdapterProfile::VideoEmbed {
            broker_endpoint: "evidence-trt".to_owned(),
            embedding: ModelRef {
                id: DEFAULT_EMBED_MODEL.to_owned(),
                revision: "rev-siglip2".to_owned(),
            },
            stills: vec![EmbedStillCandidate {
                source_id: "still-1".to_owned(),
                path: still_1_path,
                sha256: hash_1,
                byte_length: 19,
            }],
        },
    };
    enqueue(&mut store, &embed_req);
    store.claim_next_intake_job().expect("claim embed");
    store
        .mark_intake_importing(&embed_req.job_id)
        .expect("importing embed");

    let empty_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: Vec::new(),
        edges: Vec::new(),
    };
    let batch_path = job_dir.join("normalized-batch.json");
    std::fs::write(&batch_path, serde_json::to_vec(&empty_batch).expect("json")).expect("write");

    let index_path = job_dir.join("keyframe-index.json");
    let bad_index = KeyframeIndex {
        case_id: case_id.clone(),
        embeddings: vec![IndexedKeyframe {
            source_id: "still-2".to_owned(), // NOT declared in embed_req.stills!
            model: DEFAULT_EMBED_MODEL.to_owned(),
            extractor: "evidence-video".to_owned(),
            version: "0.1.0".to_owned(),
            vector: vec![0.0, 1.0, 0.0, 0.0],
        }],
    };
    std::fs::write(&index_path, serde_json::to_vec(&bad_index).expect("json")).expect("write");

    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: embed_req.job_id.clone(),
        batch_path,
        keyframe_index_path: Some(index_path.clone()),
        source_locations: Vec::new(),
        artifacts: Vec::new(),
    };
    assert!(
        store
            .commit_intake_result(&embed_req.job_id, &manifest)
            .is_err(),
        "VideoEmbed must refuse undeclared still source IDs"
    );

    // Fix the index to reference the declared still-1 and commit cleanly.
    let good_index = KeyframeIndex {
        case_id: case_id.clone(),
        embeddings: vec![IndexedKeyframe {
            source_id: "still-1".to_owned(),
            model: DEFAULT_EMBED_MODEL.to_owned(),
            extractor: "evidence-video".to_owned(),
            version: "0.1.0".to_owned(),
            vector: vec![1.0, 0.0, 0.0, 0.0],
        }],
    };
    std::fs::write(&index_path, serde_json::to_vec(&good_index).expect("json")).expect("write");
    store
        .commit_intake_result(&embed_req.job_id, &manifest)
        .expect("commit valid VideoEmbed index");
    assert_eq!(
        store.intake_job(&embed_req.job_id).expect("job").state,
        IntakeJobState::Completed
    );

    // Incremental check: only still-2 remains unindexed.
    let remaining = store
        .unindexed_stills(&case_id, DEFAULT_EMBED_MODEL, &[])
        .expect("remaining");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].source_id, "still-2");

    // Visual search retrieves still-1 and enriches it with parent video + local still path.
    let raw_hits = store
        .search_keyframes(&case_id, DEFAULT_EMBED_MODEL, &[1.0, 0.0, 0.0, 0.0], 10)
        .expect("search keyframes");
    assert_eq!(raw_hits.len(), 1);
    assert_eq!(raw_hits[0].source_id, "still-1");
    let enriched = store
        .enrich_keyframe_hits(&case_id, raw_hits)
        .expect("enrich hits");
    assert_eq!(enriched.len(), 1);
    assert_eq!(enriched[0].video_source_id, "vid-1");
    assert_eq!(enriched[0].hit.source, "bwc_001.mp4");
    assert_eq!(enriched[0].start_ms, Some(5_000));
    assert!(enriched[0].still_path.is_some());
}

#[test]
fn audio_diarize_job_appends_observations_without_touching_reviewed_statements() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("diarize.sqlite")).expect("open");
    let (case_id, production) = open_case(&mut store);

    let audio_path = temp.path().join("bwc_interview.wav");
    std::fs::write(&audio_path, b"synthetic-wav-payload").expect("write wav");
    let hash_audio = hex::encode(Sha256::digest(b"synthetic-wav-payload"));

    let asr_prov = ExtractionProvenance {
        extractor: "broker_asr".to_owned(),
        version: "parakeet-tdt-0.6b-v3@rev".to_owned(),
        machine_generated: true,
        confidence: None,
        review_state: ReviewState::Suggested,
    };
    let legacy_diarize_prov = ExtractionProvenance {
        extractor: "whisperx_diarize".to_owned(),
        version: "0.1.0".to_owned(),
        machine_generated: true,
        confidence: None,
        review_state: ReviewState::Suggested,
    };
    let initial = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: "aud-1".to_owned(),
            production_id: production.clone(),
            logical_name: "bwc_interview.wav".to_owned(),
            media_type: "audio/wav".to_owned(),
            source_kind: SourceKind::Audio,
            temporal_relation: TemporalRelation::Contemporaneous,
            sha256: hash_audio.clone(),
            byte_length: 21,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: vec![
                NormalizedSegment {
                    id: "aud-1-seg-0000".to_owned(),
                    locator: "00:00:00.000-00:00:03.000".to_owned(),
                    page: None,
                    start_ms: Some(0),
                    end_ms: Some(3_000),
                    bounding_box: None,
                    content: vec![NormalizedContent {
                        id: "aud-1-stmt-0000".to_owned(),
                        kind: ContentKind::Statement,
                        text: "State your name for the record.".to_owned(),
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
                        extraction: asr_prov.clone(),
                    }],
                },
                NormalizedSegment {
                    id: "aud-1-seg-legacy".to_owned(),
                    locator: "00:00:03.500-00:00:06.000".to_owned(),
                    page: None,
                    start_ms: Some(3_500),
                    end_ms: Some(6_000),
                    bounding_box: None,
                    content: vec![
                        NormalizedContent {
                            id: "aud-1-stmt-legacy".to_owned(),
                            kind: ContentKind::Statement,
                            text: "Legacy diarized statement.".to_owned(),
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
                            extraction: asr_prov,
                        },
                        NormalizedContent {
                            id: "aud-1-spk-legacy".to_owned(),
                            kind: ContentKind::Observation,
                            text: "Diarization label SPEAKER_09.".to_owned(),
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
                            extraction: legacy_diarize_prov,
                        },
                    ],
                },
            ],
        }],
        edges: Vec::new(),
    };
    store.import_normalized(&initial).expect("import audio");
    store
        .relink_source("aud-1", &audio_path)
        .expect("record audio location");

    // Mark the first statement reviewed by a human before running diarization.
    store
        .apply_review(
            &case_id,
            &ReviewDecision {
                target: ReviewTarget::Content,
                target_id: "aud-1-stmt-0000".to_owned(),
                to_state: ReviewState::Reviewed,
                actor: "defender-test".to_owned(),
                basis: Some("Verified against audio".to_owned()),
                verified_against_locator: None,
            },
        )
        .expect("review statement");

    // Legacy whisperx_diarize observation still proposes a speaker_candidate edge!
    let legacy_suggest = store
        .suggest(&case_id, &[SuggestionKind::DiarizationSpeaker])
        .expect("suggest legacy");
    assert_eq!(legacy_suggest.proposed, 1);

    // diarize_targets must select ONLY the un-diarized segment `aud-1-seg-0000`.
    let targets = store
        .diarize_targets(&case_id, &[])
        .expect("diarize targets");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].segments.len(), 1);
    assert_eq!(targets[0].segments[0].segment_id, "aud-1-seg-0000");

    let job_dir = temp.path().join("job-diarize-1");
    std::fs::create_dir_all(&job_dir).expect("mkdir");
    let diarize_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-diarize-1".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "aud-1".to_owned(),
        original_path: audio_path,
        original_sha256: hash_audio.clone(),
        original_byte_length: 21,
        logical_name: "Speaker diarization (1 recording)".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: job_dir.clone(),
        profile: AdapterProfile::AudioDiarize {
            broker_endpoint: "evidence-trt".to_owned(),
            diarization: ModelRef {
                id: DEFAULT_DIARIZATION_MODEL.to_owned(),
                revision: "rev-diarize".to_owned(),
            },
            targets: targets.clone(),
        },
    };
    enqueue(&mut store, &diarize_req);
    store.claim_next_intake_job().expect("claim");
    store
        .mark_intake_importing(&diarize_req.job_id)
        .expect("importing");

    let diarize_prov = ExtractionProvenance {
        extractor: "broker_diarize".to_owned(),
        version: "broker_diarize@speaker-turns/rev-diarize".to_owned(),
        machine_generated: true,
        confidence: None,
        review_state: ReviewState::Suggested,
    };
    let good_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: "aud-1".to_owned(),
            production_id: production,
            logical_name: "bwc_interview.wav".to_owned(),
            media_type: "audio/wav".to_owned(),
            source_kind: SourceKind::Audio,
            temporal_relation: TemporalRelation::Unknown,
            sha256: hash_audio,
            byte_length: 21,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: vec![NormalizedSegment {
                id: "aud-1-seg-0000".to_owned(),
                locator: "00:00:00.000-00:00:03.000".to_owned(),
                page: None,
                start_ms: Some(0),
                end_ms: Some(3_000),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: "aud-1-stmt-0000-spk".to_owned(),
                    kind: ContentKind::Observation,
                    text: "Diarization label SPEAKER_00.".to_owned(),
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
                    extraction: diarize_prov.clone(),
                }],
            }],
        }],
        edges: vec![NormalizedEdge {
            id: "aud-1-stmt-0000-speaker-candidate".to_owned(),
            from_kind: NodeKind::Content,
            from_id: "aud-1-stmt-0000".to_owned(),
            relation: EdgeKind::SpeakerCandidate,
            to_kind: NodeKind::Content,
            to_id: "aud-1-stmt-0000-spk".to_owned(),
            rationale:
                "The diarization adapter aligned `SPEAKER_00` to this exact transcript segment."
                    .to_owned(),
            extraction: diarize_prov,
        }],
    };
    let batch_path = job_dir.join("normalized-batch.json");
    std::fs::write(&batch_path, serde_json::to_vec(&good_batch).expect("json")).expect("write");
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: diarize_req.job_id.clone(),
        batch_path,
        keyframe_index_path: None,
        source_locations: Vec::new(),
        artifacts: Vec::new(),
    };
    store
        .commit_intake_result(&diarize_req.job_id, &manifest)
        .expect("commit additive diarization");
    assert_eq!(
        store.intake_job(&diarize_req.job_id).expect("job").state,
        IntakeJobState::Completed
    );

    // Reviewed statement remains reviewed, and speaker_candidates surfaces SPEAKER_00.
    let passages = store
        .enrichment_passages(&case_id, "aud-1")
        .expect("passages");
    let stmt = passages
        .iter()
        .find(|p| p.content_id == "aud-1-stmt-0000")
        .expect("statement still present");
    assert_eq!(stmt.content_review_state, "reviewed");
    assert!(stmt.effective.speaker_entity_id.is_none());

    let candidates = store
        .source_speaker_candidates(&case_id, "aud-1")
        .expect("speaker candidates");
    assert_eq!(
        candidates.get("aud-1-stmt-0000").map(String::as_str),
        Some("SPEAKER_00")
    );
    assert_eq!(
        candidates.get("aud-1-stmt-legacy").map(String::as_str),
        Some("SPEAKER_09")
    );

    // Re-querying diarize_targets now returns empty (all statements diarized).
    assert_eq!(
        store
            .diarize_targets(&case_id, &[])
            .expect("after diarize")
            .len(),
        0
    );
}

#[test]
fn commit_intake_result_allows_artifacts_already_registered_before_commit() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("case.sqlite");
    let mut store = Store::open(&database).expect("store");
    let (_, production) = open_case(&mut store);
    let request = request(temp.path(), &production, "job-preregistered-log");
    enqueue(&mut store, &request);
    assert_eq!(
        store
            .claim_next_intake_job()
            .expect("claim")
            .expect("job")
            .state,
        IntakeJobState::Running
    );
    std::fs::create_dir_all(&request.artifacts_dir).expect("artifact directory");
    let log_path = request.artifacts_dir.join("adapter.log");
    std::fs::write(&log_path, b"").expect("write log");
    // Mirrors the coordinator registering adapter.log right after child exit
    // before committing the result manifest.
    store
        .register_intake_artifact(&request.job_id, "log", &log_path, None)
        .expect("pre-register log artifact");

    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    std::fs::write(
        &batch_path,
        serde_json::to_vec_pretty(&batch(&request)).expect("batch JSON"),
    )
    .expect("write batch");
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: vec![AdapterSourceLocation {
            source_id: request.source_id.clone(),
            path: request.original_path.clone(),
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
        }],
        artifacts: vec![
            AdapterArtifact {
                kind: "normalized_batch".to_owned(),
                path: batch_path,
                sha256: None,
            },
            AdapterArtifact {
                kind: "log".to_owned(),
                path: log_path.clone(),
                sha256: None,
            },
        ],
    };
    store
        .mark_intake_importing(&request.job_id)
        .expect("importing");
    store
        .commit_intake_result(&request.job_id, &manifest)
        .expect("commit succeeds when log artifact was already registered");

    assert_eq!(
        store.intake_job(&request.job_id).expect("job").state,
        IntakeJobState::Completed
    );
    let artifacts = store
        .intake_artifacts(&request.job_id)
        .expect("intake artifacts");
    assert_eq!(
        artifacts
            .iter()
            .filter(|artifact| artifact.kind == "log" && artifact.path == log_path)
            .count(),
        1
    );
}

#[test]
fn additive_overnight_observations_commit_scene_ocr_acoustic_events_and_vlm_caption() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("case.sqlite");
    let mut store = Store::open(&database).expect("store");
    let (case_id, production) = open_case(&mut store);

    let video_path = temp.path().join("bwc-01.mp4");
    std::fs::write(&video_path, b"synthetic bwc mp4 bytes").expect("write video");
    let video_bytes = std::fs::read(&video_path).expect("read video");
    let video_sha = hex::encode(Sha256::digest(&video_bytes));

    let still_path = temp.path().join("scene-0001.jpg");
    std::fs::write(&still_path, b"synthetic jpeg bytes").expect("write still");
    let still_bytes = std::fs::read(&still_path).expect("read still");
    let still_sha = hex::encode(Sha256::digest(&still_bytes));

    // Seed an imported video source + derived still + scene segment.
    let seed_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![
            NormalizedSource {
                id: "vid-1".to_owned(),
                production_id: production.clone(),
                logical_name: "bwc-01.mp4".to_owned(),
                media_type: "video/mp4".to_owned(),
                source_kind: SourceKind::Video,
                temporal_relation: TemporalRelation::Contemporaneous,
                sha256: video_sha.clone(),
                byte_length: video_bytes.len() as u64,
                integrity_status: gideon::IntegrityStatus::Available,
                disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                segments: vec![NormalizedSegment {
                    id: "vid-1-scene-0001".to_owned(),
                    locator: "00:00.000 - 00:05.000".to_owned(),
                    page: None,
                    start_ms: Some(0),
                    end_ms: Some(5_000),
                    bounding_box: None,
                    content: Vec::new(),
                }],
            },
            NormalizedSource {
                id: "vid-1-still-0001".to_owned(),
                production_id: production.clone(),
                logical_name: "scene-0001.jpg".to_owned(),
                media_type: "image/jpeg".to_owned(),
                source_kind: SourceKind::Other,
                temporal_relation: TemporalRelation::Contemporaneous,
                sha256: still_sha.clone(),
                byte_length: still_bytes.len() as u64,
                integrity_status: gideon::IntegrityStatus::Available,
                disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                segments: vec![NormalizedSegment {
                    id: "vid-1-still-0001-seg".to_owned(),
                    locator: "00:00.000 - 00:05.000".to_owned(),
                    page: None,
                    start_ms: Some(0),
                    end_ms: Some(5_000),
                    bounding_box: None,
                    content: Vec::new(),
                }],
            },
        ],
        edges: vec![NormalizedEdge {
            id: "edge-der-1".to_owned(),
            from_kind: NodeKind::Source,
            from_id: "vid-1-still-0001".to_owned(),
            relation: EdgeKind::DerivedFrom,
            to_kind: NodeKind::Source,
            to_id: "vid-1".to_owned(),
            rationale: "Derived scene keyframe".to_owned(),
            extraction: ExtractionProvenance {
                extractor: "video_scene".to_owned(),
                version: "v1".to_owned(),
                machine_generated: true,
                confidence: None,
                review_state: ReviewState::Suggested,
            },
        }],
    };
    store.import_normalized(&seed_batch).expect("seed video");
    store
        .relink_source("vid-1", &video_path)
        .expect("relink video");
    store
        .relink_source("vid-1-still-0001", &still_path)
        .expect("relink still");

    let still_target = StillObservationTarget {
        still_source_id: "vid-1-still-0001".to_owned(),
        video_source_id: "vid-1".to_owned(),
        production_id: production.clone(),
        segment_id: "vid-1-scene-0001".to_owned(),
        locator: "00:00.000 - 00:05.000".to_owned(),
        start_ms: 0,
        end_ms: 5_000,
        path: still_path.clone(),
        sha256: still_sha.clone(),
        byte_length: still_bytes.len() as u64,
    };

    // 1. Scene-Text OCR pass
    let socr_dir = temp.path().join("job-socr");
    std::fs::create_dir_all(&socr_dir).expect("dir");
    let socr_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-socr".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "vid-1-still-0001".to_owned(),
        original_path: still_path.clone(),
        original_sha256: still_sha.clone(),
        original_byte_length: still_bytes.len() as u64,
        logical_name: "Scene-text OCR".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: socr_dir.clone(),
        profile: AdapterProfile::VideoSceneOcr {
            broker_endpoint: "evidence-trt".to_owned(),
            ocr: ModelRef {
                id: "turbo-ocr".to_owned(),
                revision: "rev-1".to_owned(),
            },
            language: "en".to_owned(),
            stills: vec![still_target.clone()],
        },
    };
    enqueue(&mut store, &socr_req);
    let _ = store.claim_next_intake_job().expect("claim socr");
    store.mark_intake_importing("job-socr").expect("importing");
    let socr_batch_path = socr_dir.join("normalized-batch.json");
    let socr_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: "vid-1".to_owned(),
            production_id: production.clone(),
            logical_name: "bwc-01.mp4".to_owned(),
            media_type: "video/mp4".to_owned(),
            source_kind: SourceKind::Video,
            temporal_relation: TemporalRelation::Unknown,
            sha256: video_sha.clone(),
            byte_length: video_bytes.len() as u64,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: vec![NormalizedSegment {
                id: "vid-1-scene-0001".to_owned(),
                locator: "00:00.000 - 00:05.000".to_owned(),
                page: None,
                start_ms: Some(0),
                end_ms: Some(5_000),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: "vid-1-scene-0001-ocr".to_owned(),
                    kind: ContentKind::Observation,
                    text: "Scene text: OAK ST 1420".to_owned(),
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
                        extractor: "scene_ocr".to_owned(),
                        version: "turbo-ocr@rev-1".to_owned(),
                        machine_generated: true,
                        confidence: None,
                        review_state: ReviewState::Suggested,
                    },
                }],
            }],
        }],
        edges: Vec::new(),
    };
    std::fs::write(
        &socr_batch_path,
        serde_json::to_vec(&socr_batch).expect("json"),
    )
    .expect("write");
    store
        .commit_intake_result(
            "job-socr",
            &AdapterResultManifest {
                schema_version: ADAPTER_PROTOCOL_VERSION,
                job_id: "job-socr".to_owned(),
                batch_path: socr_batch_path,
                keyframe_index_path: None,
                source_locations: Vec::new(),
                artifacts: Vec::new(),
            },
        )
        .expect("commit scene_ocr");

    // 2. Acoustic Events pass (creates a new timeline segment on vid-1)
    let ac_dir = temp.path().join("job-acoustic");
    std::fs::create_dir_all(&ac_dir).expect("dir");
    let ac_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-acoustic".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "vid-1".to_owned(),
        original_path: video_path.clone(),
        original_sha256: video_sha.clone(),
        original_byte_length: video_bytes.len() as u64,
        logical_name: "Acoustic events".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: ac_dir.clone(),
        profile: AdapterProfile::AudioEvents {
            broker_endpoint: "evidence-trt".to_owned(),
            acoustic: ModelRef {
                id: DEFAULT_ACOUSTIC_MODEL.to_owned(),
                revision: "rev-1".to_owned(),
            },
            targets: vec![AcousticTarget {
                source_id: "vid-1".to_owned(),
                production_id: production.clone(),
                path: video_path.clone(),
                sha256: video_sha.clone(),
                byte_length: video_bytes.len() as u64,
                logical_name: "bwc-01.mp4".to_owned(),
                source_kind: "video".to_owned(),
            }],
            min_confidence: 0.35,
        },
    };
    enqueue(&mut store, &ac_req);
    let _ = store.claim_next_intake_job().expect("claim acoustic");
    store
        .mark_intake_importing("job-acoustic")
        .expect("importing");
    let ac_batch_path = ac_dir.join("normalized-batch.json");
    let ac_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: "vid-1".to_owned(),
            production_id: production.clone(),
            logical_name: "bwc-01.mp4".to_owned(),
            media_type: "video/mp4".to_owned(),
            source_kind: SourceKind::Video,
            temporal_relation: TemporalRelation::Unknown,
            sha256: video_sha.clone(),
            byte_length: video_bytes.len() as u64,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: vec![NormalizedSegment {
                id: "vid-1-acoustic-0001-1000-3000".to_owned(),
                locator: "00:01.000 - 00:03.000".to_owned(),
                page: None,
                start_ms: Some(1_000),
                end_ms: Some(3_000),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: "vid-1-acoustic-0001-obs".to_owned(),
                    kind: ContentKind::Observation,
                    text: "Acoustic event: siren".to_owned(),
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
                        extractor: "audio_events".to_owned(),
                        version: "audio_events@acoustic-events/rev-1".to_owned(),
                        machine_generated: true,
                        confidence: Some(0.85),
                        review_state: ReviewState::Suggested,
                    },
                }],
            }],
        }],
        edges: Vec::new(),
    };
    std::fs::write(&ac_batch_path, serde_json::to_vec(&ac_batch).expect("json")).expect("write");
    store
        .commit_intake_result(
            "job-acoustic",
            &AdapterResultManifest {
                schema_version: ADAPTER_PROTOCOL_VERSION,
                job_id: "job-acoustic".to_owned(),
                batch_path: ac_batch_path,
                keyframe_index_path: None,
                source_locations: Vec::new(),
                artifacts: Vec::new(),
            },
        )
        .expect("commit audio_events");

    // 3. Bounded VLM Scene Skim pass
    let cap_dir = temp.path().join("job-vlm");
    std::fs::create_dir_all(&cap_dir).expect("dir");
    let cap_req = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: "job-vlm".to_owned(),
        case_id: case_id.0.clone(),
        production_id: production.clone(),
        source_id: "vid-1-still-0001".to_owned(),
        original_path: still_path,
        original_sha256: still_sha,
        original_byte_length: still_bytes.len() as u64,
        logical_name: "VLM scene skim".to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir: cap_dir.clone(),
        profile: AdapterProfile::VideoCaption {
            broker_endpoint: "evidence-trt".to_owned(),
            caption: ModelRef {
                id: DEFAULT_CAPTION_MODEL.to_owned(),
                revision: "rev-1".to_owned(),
            },
            prompt: "Describe visible features only.".to_owned(),
            stills: vec![still_target],
        },
    };
    enqueue(&mut store, &cap_req);
    let _ = store.claim_next_intake_job().expect("claim vlm");
    store.mark_intake_importing("job-vlm").expect("importing");
    let cap_batch_path = cap_dir.join("normalized-batch.json");
    let cap_batch = NormalizedBatch {
        case_id: case_id.clone(),
        sources: vec![NormalizedSource {
            id: "vid-1".to_owned(),
            production_id: production,
            logical_name: "bwc-01.mp4".to_owned(),
            media_type: "video/mp4".to_owned(),
            source_kind: SourceKind::Video,
            temporal_relation: TemporalRelation::Unknown,
            sha256: video_sha,
            byte_length: video_bytes.len() as u64,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: vec![NormalizedSegment {
                id: "vid-1-scene-0001".to_owned(),
                locator: "00:00.000 - 00:05.000".to_owned(),
                page: None,
                start_ms: Some(0),
                end_ms: Some(5_000),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: "vid-1-scene-0001-vlm".to_owned(),
                    kind: ContentKind::Observation,
                    text: "Outdoors at night near a dark sedan and paved roadway.".to_owned(),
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
                        extractor: "vlm_scene".to_owned(),
                        version: "vlm-scene@rev-1".to_owned(),
                        machine_generated: true,
                        confidence: None,
                        review_state: ReviewState::Suggested,
                    },
                }],
            }],
        }],
        edges: Vec::new(),
    };
    std::fs::write(
        &cap_batch_path,
        serde_json::to_vec(&cap_batch).expect("json"),
    )
    .expect("write");
    store
        .commit_intake_result(
            "job-vlm",
            &AdapterResultManifest {
                schema_version: ADAPTER_PROTOCOL_VERSION,
                job_id: "job-vlm".to_owned(),
                batch_path: cap_batch_path,
                keyframe_index_path: None,
                source_locations: Vec::new(),
                artifacts: Vec::new(),
            },
        )
        .expect("commit vlm_scene");

    // Verify all three passes are searchable via FTS and candidate queries show 0 pending.
    for word in ["OAK", "siren", "sedan"] {
        let hits = store.search(&case_id, word, 10).expect("search");
        assert_ne!(hits.len(), 0, "nothing found for {word}");
    }
    assert_eq!(
        store
            .pending_still_observation_targets(&case_id, "scene_ocr", &[])
            .expect("pending socr")
            .len(),
        0
    );
    assert_eq!(
        store
            .pending_still_observation_targets(&case_id, "vlm_scene", &[])
            .expect("pending vlm")
            .len(),
        0
    );
    let ac_rows = store
        .acoustic_event_candidates(&case_id, None)
        .expect("ac rows");
    assert_eq!(ac_rows.len(), 1);
    assert!(ac_rows[0].scanned);
    assert_eq!(ac_rows[0].event_count, 1);
}

/// A video with `count` five-second scenes and one retained still per scene.
fn seed_video_with_stills(
    store: &mut Store,
    root: &std::path::Path,
    case_id: &CaseId,
    production: &str,
    count: u64,
) -> Vec<StillObservationTarget> {
    let video_path = root.join("bwc-02.mp4");
    std::fs::write(&video_path, b"synthetic bwc mp4 bytes").expect("write video");
    let video_bytes = std::fs::read(&video_path).expect("read video");
    let provenance = ExtractionProvenance {
        extractor: "video_scene".to_owned(),
        version: "v1".to_owned(),
        machine_generated: true,
        confidence: None,
        review_state: ReviewState::Suggested,
    };
    let scene = |id: String, index: u64| NormalizedSegment {
        id,
        locator: format!("scene {index}"),
        page: None,
        start_ms: Some(index * 5_000),
        end_ms: Some((index + 1) * 5_000),
        bounding_box: None,
        content: Vec::new(),
    };

    let mut sources = vec![NormalizedSource {
        id: "vid-2".to_owned(),
        production_id: production.to_owned(),
        logical_name: "bwc-02.mp4".to_owned(),
        media_type: "video/mp4".to_owned(),
        source_kind: SourceKind::Video,
        temporal_relation: TemporalRelation::Contemporaneous,
        sha256: hex::encode(Sha256::digest(&video_bytes)),
        byte_length: video_bytes.len() as u64,
        integrity_status: gideon::IntegrityStatus::Available,
        disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
        segments: (0..count)
            .map(|index| scene(format!("vid-2-scene-{index}"), index))
            .collect(),
    }];
    let mut edges = Vec::new();
    let mut targets = Vec::new();
    for index in 0..count {
        let still_id = format!("vid-2-still-{index}");
        let path = root.join(format!("{still_id}.jpg"));
        std::fs::write(&path, format!("synthetic jpeg {index}")).expect("write still");
        let bytes = std::fs::read(&path).expect("read still");
        let sha256 = hex::encode(Sha256::digest(&bytes));
        sources.push(NormalizedSource {
            id: still_id.clone(),
            production_id: production.to_owned(),
            logical_name: format!("{still_id}.jpg"),
            media_type: "image/jpeg".to_owned(),
            source_kind: SourceKind::Other,
            temporal_relation: TemporalRelation::Contemporaneous,
            sha256: sha256.clone(),
            byte_length: bytes.len() as u64,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments: vec![scene(format!("{still_id}-seg"), index)],
        });
        edges.push(NormalizedEdge {
            id: format!("edge-der-2-{index}"),
            from_kind: NodeKind::Source,
            from_id: still_id.clone(),
            relation: EdgeKind::DerivedFrom,
            to_kind: NodeKind::Source,
            to_id: "vid-2".to_owned(),
            rationale: "Derived scene keyframe".to_owned(),
            extraction: provenance.clone(),
        });
        targets.push(StillObservationTarget {
            still_source_id: still_id,
            video_source_id: "vid-2".to_owned(),
            production_id: production.to_owned(),
            segment_id: format!("vid-2-scene-{index}"),
            locator: format!("scene {index}"),
            start_ms: index * 5_000,
            end_ms: (index + 1) * 5_000,
            path,
            sha256,
            byte_length: bytes.len() as u64,
        });
    }
    store
        .import_normalized(&NormalizedBatch {
            case_id: case_id.clone(),
            sources,
            edges,
        })
        .expect("seed video and stills");
    store
        .relink_source("vid-2", &video_path)
        .expect("relink video");
    for target in &targets {
        store
            .relink_source(&target.still_source_id, &target.path)
            .expect("relink still");
    }
    targets
}

/// Queues a visual pass over `stills` and claims it, as the coordinator would.
fn start_still_pass(
    store: &mut Store,
    root: &std::path::Path,
    job: &str,
    stills: &[StillObservationTarget],
    captioning: bool,
) -> AdapterJobRequest {
    let anchor = &stills[0];
    let model = |id: &str| ModelRef {
        id: id.to_owned(),
        revision: "rev-1".to_owned(),
    };
    let profile = if captioning {
        AdapterProfile::VideoCaption {
            broker_endpoint: "evidence-trt".to_owned(),
            caption: model(DEFAULT_CAPTION_MODEL),
            prompt: "Describe what is visible.".to_owned(),
            stills: stills.to_vec(),
        }
    } else {
        AdapterProfile::VideoSceneOcr {
            broker_endpoint: "evidence-trt".to_owned(),
            ocr: model("turbo-ocr"),
            language: "en".to_owned(),
            stills: stills.to_vec(),
        }
    };
    let artifacts_dir = root.join(job);
    std::fs::create_dir_all(&artifacts_dir).expect("job dir");
    let request = AdapterJobRequest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: job.to_owned(),
        case_id: "case-intake".to_owned(),
        production_id: anchor.production_id.clone(),
        source_id: anchor.still_source_id.clone(),
        original_path: anchor.path.clone(),
        original_sha256: anchor.sha256.clone(),
        original_byte_length: anchor.byte_length,
        logical_name: job.to_owned(),
        temporal_relation: TemporalRelationArg::Unknown,
        artifacts_dir,
        profile,
    };
    enqueue(store, &request);
    let _ = store.claim_next_intake_job().expect("claim");
    request
}

/// Commits what a visual pass found: one observation per `(still, text)`, and
/// nothing at all for every other still it was handed.
fn finish_still_pass(
    store: &mut Store,
    request: &AdapterJobRequest,
    extractor: &str,
    found: &[(&StillObservationTarget, &str)],
) {
    let segments = found
        .iter()
        .map(|(still, text)| NormalizedSegment {
            id: still.segment_id.clone(),
            locator: still.locator.clone(),
            page: None,
            start_ms: Some(still.start_ms),
            end_ms: Some(still.end_ms),
            bounding_box: None,
            content: vec![NormalizedContent {
                id: format!("{}-{extractor}", still.segment_id),
                kind: ContentKind::Observation,
                text: (*text).to_owned(),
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
                    version: "rev-1".to_owned(),
                    machine_generated: true,
                    confidence: None,
                    review_state: ReviewState::Suggested,
                },
            }],
        })
        .collect::<Vec<_>>();
    let sources = if segments.is_empty() {
        Vec::new()
    } else {
        vec![NormalizedSource {
            id: "vid-2".to_owned(),
            production_id: request.production_id.clone(),
            logical_name: "bwc-02.mp4".to_owned(),
            media_type: "video/mp4".to_owned(),
            source_kind: SourceKind::Video,
            temporal_relation: TemporalRelation::Unknown,
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
            integrity_status: gideon::IntegrityStatus::Available,
            disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
            segments,
        }]
    };
    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    let batch = NormalizedBatch {
        case_id: CaseId(request.case_id.clone()),
        sources,
        edges: Vec::new(),
    };
    std::fs::write(&batch_path, serde_json::to_vec(&batch).expect("json")).expect("write batch");
    store
        .mark_intake_importing(&request.job_id)
        .expect("importing");
    store
        .commit_intake_result(
            &request.job_id,
            &AdapterResultManifest {
                schema_version: ADAPTER_PROTOCOL_VERSION,
                job_id: request.job_id.clone(),
                batch_path,
                keyframe_index_path: None,
                source_locations: Vec::new(),
                artifacts: Vec::new(),
            },
        )
        .expect("commit visual pass");
}

fn pending_stills(store: &Store, case_id: &CaseId, extractor: &str) -> usize {
    store
        .pending_still_observation_targets(case_id, extractor, &[])
        .expect("pending stills")
        .len()
}

#[test]
fn a_still_examined_without_a_finding_is_not_offered_again() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("case.sqlite")).expect("store");
    let (case_id, production) = open_case(&mut store);
    let stills = seed_video_with_stills(&mut store, temp.path(), &case_id, &production, 3);
    assert_eq!(pending_stills(&store, &case_id, "scene_ocr"), 3);

    // Only the first still holds readable text; the other two are examined
    // and yield nothing.
    let request = start_still_pass(&mut store, temp.path(), "job-socr-2", &stills, false);
    finish_still_pass(
        &mut store,
        &request,
        "scene_ocr",
        &[(&stills[0], "Scene text: ELM AVE")],
    );

    assert_eq!(pending_stills(&store, &case_id, "scene_ocr"), 0);
    let row = &store
        .scene_ocr_candidates(&case_id, None)
        .expect("candidates")[0];
    assert_eq!(
        (row.total_stills, row.scanned_stills, row.pending_stills),
        (3, 3, 0)
    );
    // Examining a still wrote nothing about it: one observation, not three.
    assert_eq!(store.search(&case_id, "ELM", 10).expect("search").len(), 1);
    assert_eq!(
        store.search(&case_id, "scene", 10).expect("search").len(),
        1,
        "a still with no text must not gain an observation saying so"
    );

    // One pass says nothing about another: the captioner has seen none of them.
    assert_eq!(pending_stills(&store, &case_id, "vlm_scene"), 3);
    let request = start_still_pass(&mut store, temp.path(), "job-vlm-2", &stills, true);
    finish_still_pass(&mut store, &request, "vlm_scene", &[]);
    assert_eq!(pending_stills(&store, &case_id, "vlm_scene"), 0);
    let row = &store.caption_candidates(&case_id, None).expect("captions")[0];
    assert_eq!((row.captioned_stills, row.pending_stills), (3, 0));
}

#[test]
fn a_pass_that_failed_leaves_its_stills_pending() {
    let temp = tempfile::tempdir().expect("temp");
    let mut store = Store::open(temp.path().join("case.sqlite")).expect("store");
    let (case_id, production) = open_case(&mut store);
    let stills = seed_video_with_stills(&mut store, temp.path(), &case_id, &production, 2);

    let request = start_still_pass(&mut store, temp.path(), "job-socr-fail", &stills, false);
    store
        .fail_intake_job(&request.job_id, "broker went away")
        .expect("fail job");

    assert_eq!(pending_stills(&store, &case_id, "scene_ocr"), 2);
}

#[test]
fn passes_finished_before_the_examined_record_existed_are_read_back_from_their_jobs() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("case.sqlite");
    let case_id = {
        let mut store = Store::open(&database).expect("store");
        let (case_id, production) = open_case(&mut store);
        let stills = seed_video_with_stills(&mut store, temp.path(), &case_id, &production, 2);
        let request = start_still_pass(&mut store, temp.path(), "job-vlm-old", &stills, true);
        finish_still_pass(&mut store, &request, "vlm_scene", &[]);
        case_id
    };
    // A database from before the migration: the finished job is there, the
    // record of what it examined is not.
    {
        let conn = rusqlite::Connection::open(&database).expect("raw sqlite");
        conn.execute_batch("DROP TABLE still_passes; PRAGMA user_version = 13;")
            .expect("rewind");
    }

    let store = Store::open(&database).expect("reopen");
    assert_eq!(pending_stills(&store, &case_id, "vlm_scene"), 0);
    assert_eq!(pending_stills(&store, &case_id, "scene_ocr"), 2);
}
