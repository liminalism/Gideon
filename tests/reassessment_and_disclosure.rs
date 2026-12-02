//! Integration tests for Phase 2 kernel refinements:
//! - `Store::append_extractions_to_source`
//! - Append-only `element_links` re-assessment trail
//! - Protective-order / counsel-only `DisclosureRestriction` flags and export banners

use gideon::{
    CaseId, ContentKind, DemoFixture, DisclosureRestriction, EdgeKind, ElementAssessment,
    ExportAudience, ExtractionProvenance, IntegrityStatus, NodeKind, NormalizedBatch,
    NormalizedContent, NormalizedEdge, NormalizedSegment, NormalizedSource, ProposedCase,
    ProposedElementMapping, ProposedProduction, ReviewState, RevisedElementMapping,
    SourceExtractionAppend, SourceKind, Store, TemporalRelation, render_disclosable_html,
};

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[test]
fn append_extractions_to_source_permits_multi_pass_and_refuses_mismatch_or_reused_ids() {
    let mut store = Store::in_memory().expect("in-memory store");
    let case = store
        .open_case(&ProposedCase {
            id: Some("case-multipass".to_owned()),
            name: "State v. Multipass".to_owned(),
            reference: None,
            jurisdiction: None,
            production: None,
        })
        .expect("open case");
    let case_id = CaseId(case.id);
    let prod = store
        .open_production(
            &case_id,
            &ProposedProduction {
                id: Some("prod-1".to_owned()),
                label: "Discovery 01".to_owned(),
                received_at: Some("2026-08-15".to_owned()),
                producing_party: Some("State".to_owned()),
                notes: None,
            },
        )
        .expect("open production");

    // Pass 1: fast metadata + scene cut import.
    store
        .import_normalized(&NormalizedBatch {
            case_id: case_id.clone(),
            sources: vec![NormalizedSource {
                id: "src-bwc-1".to_owned(),
                production_id: prod.id.clone(),
                logical_name: "bwc_001.mp4".to_owned(),
                media_type: "video/mp4".to_owned(),
                source_kind: SourceKind::Video,
                temporal_relation: TemporalRelation::Contemporaneous,
                sha256: SHA_A.to_owned(),
                byte_length: 12_345,
                integrity_status: IntegrityStatus::Available,
                disclosure_restriction: DisclosureRestriction::Unrestricted,
                segments: vec![NormalizedSegment {
                    id: "seg-scene-1".to_owned(),
                    locator: "scene 1, 00:00:00.000–00:00:10.000".to_owned(),
                    page: None,
                    start_ms: Some(0),
                    end_ms: Some(10_000),
                    bounding_box: None,
                    content: vec![NormalizedContent {
                        id: "c-scene-1".to_owned(),
                        kind: ContentKind::Observation,
                        text: "Scene 1".to_owned(),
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
                            extractor: "video_scene".to_owned(),
                            version: "1".to_owned(),
                            machine_generated: true,
                            confidence: None,
                            review_state: ReviewState::Suggested,
                        },
                    }],
                }],
            }],
            edges: Vec::new(),
        })
        .expect("pass 1 import");

    // Refused: wrong SHA-256.
    assert!(
        store
            .append_extractions_to_source(&SourceExtractionAppend {
                case_id: case_id.clone(),
                source_id: "src-bwc-1".to_owned(),
                production_id: prod.id.clone(),
                sha256: SHA_B.to_owned(),
                byte_length: 12_345,
                segments: vec![NormalizedSegment {
                    id: "seg-asr-bad".to_owned(),
                    locator: "00:00:01.000–00:00:05.000".to_owned(),
                    page: None,
                    start_ms: Some(1_000),
                    end_ms: Some(5_000),
                    bounding_box: None,
                    content: Vec::new(),
                }],
                edges: Vec::new(),
            })
            .is_err(),
        "hash mismatch must be refused"
    );

    // Refused: wrong byte length.
    assert!(
        store
            .append_extractions_to_source(&SourceExtractionAppend {
                case_id: case_id.clone(),
                source_id: "src-bwc-1".to_owned(),
                production_id: prod.id.clone(),
                sha256: SHA_A.to_owned(),
                byte_length: 99_999,
                segments: vec![NormalizedSegment {
                    id: "seg-asr-bad-len".to_owned(),
                    locator: "00:00:01.000–00:00:05.000".to_owned(),
                    page: None,
                    start_ms: Some(1_000),
                    end_ms: Some(5_000),
                    bounding_box: None,
                    content: Vec::new(),
                }],
                edges: Vec::new(),
            })
            .is_err(),
        "byte length mismatch must be refused"
    );

    // Refused: reused segment ID.
    assert!(
        store
            .append_extractions_to_source(&SourceExtractionAppend {
                case_id: case_id.clone(),
                source_id: "src-bwc-1".to_owned(),
                production_id: prod.id.clone(),
                sha256: SHA_A.to_owned(),
                byte_length: 12_345,
                segments: vec![NormalizedSegment {
                    id: "seg-scene-1".to_owned(),
                    locator: "00:00:01.000–00:00:05.000".to_owned(),
                    page: None,
                    start_ms: Some(1_000),
                    end_ms: Some(5_000),
                    bounding_box: None,
                    content: Vec::new(),
                }],
                edges: Vec::new(),
            })
            .is_err(),
        "reused segment id must be refused"
    );

    // Allowed: pass 2 speech transcription with exact identity and strictly new IDs.
    store
        .append_extractions_to_source(&SourceExtractionAppend {
            case_id: case_id.clone(),
            source_id: "src-bwc-1".to_owned(),
            production_id: prod.id.clone(),
            sha256: SHA_A.to_uppercase(),
            byte_length: 12_345,
            segments: vec![NormalizedSegment {
                id: "seg-asr-1".to_owned(),
                locator: "00:00:01.000–00:00:05.000".to_owned(),
                page: None,
                start_ms: Some(1_000),
                end_ms: Some(5_000),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: "c-asr-1".to_owned(),
                    kind: ContentKind::Statement,
                    text: "Step out of the vehicle".to_owned(),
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
                        extractor: "broker_asr@parakeet-tdt-0.6b-v3/r1".to_owned(),
                        version: "1".to_owned(),
                        machine_generated: true,
                        confidence: None,
                        review_state: ReviewState::Suggested,
                    },
                }],
            }],
            edges: vec![NormalizedEdge {
                id: "edge-asr-ref".to_owned(),
                from_kind: NodeKind::Content,
                from_id: "c-asr-1".to_owned(),
                relation: EdgeKind::RefersTo,
                to_kind: NodeKind::Source,
                to_id: "src-bwc-1".to_owned(),
                rationale: "Transcript aligned to original BWC stream".to_owned(),
                extraction: ExtractionProvenance {
                    extractor: "broker_asr@parakeet-tdt-0.6b-v3/r1".to_owned(),
                    version: "1".to_owned(),
                    machine_generated: true,
                    confidence: None,
                    review_state: ReviewState::Suggested,
                },
            }],
        })
        .expect("pass 2 append succeeds");

    let hits = store
        .search(&case_id, "vehicle", 10)
        .expect("search appended transcript");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "c-asr-1");

    // Pass 3: another modality reuses the exact same (source_id, locator) with matching coordinates.
    store
        .append_extractions_to_source(&SourceExtractionAppend {
            case_id: case_id.clone(),
            source_id: "src-bwc-1".to_owned(),
            production_id: prod.id.clone(),
            sha256: SHA_A.to_owned(),
            byte_length: 12_345,
            segments: vec![NormalizedSegment {
                id: "seg-acoustic-alias".to_owned(),
                locator: "00:00:01.000–00:00:05.000".to_owned(),
                page: None,
                start_ms: Some(1_000),
                end_ms: Some(5_000),
                bounding_box: None,
                content: vec![NormalizedContent {
                    id: "c-acoustic-1".to_owned(),
                    kind: ContentKind::Observation,
                    text: "Car door slam audible".to_owned(),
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
                        extractor: "broker_acoustic".to_owned(),
                        version: "1".to_owned(),
                        machine_generated: true,
                        confidence: Some(0.8),
                        review_state: ReviewState::Suggested,
                    },
                }],
            }],
            edges: Vec::new(),
        })
        .expect("matching locator+coordinates reuses existing segment");

    let slam_hits = store
        .search(&case_id, "slam", 10)
        .expect("search acoustic observation");
    assert_eq!(slam_hits.len(), 1);
    assert_eq!(slam_hits[0].id, "c-acoustic-1");

    // Pass 4: claiming the same locator with mismatched coordinates must abort.
    let bad_coords = store.append_extractions_to_source(&SourceExtractionAppend {
        case_id,
        source_id: "src-bwc-1".to_owned(),
        production_id: prod.id,
        sha256: SHA_A.to_owned(),
        byte_length: 12_345,
        segments: vec![NormalizedSegment {
            id: "seg-bad-coords".to_owned(),
            locator: "00:00:01.000–00:00:05.000".to_owned(),
            page: None,
            start_ms: Some(1_000),
            end_ms: Some(6_500),
            bounding_box: None,
            content: vec![NormalizedContent {
                id: "c-bad-1".to_owned(),
                kind: ContentKind::Observation,
                text: "Mismatched span".to_owned(),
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
                    extractor: "broker_acoustic".to_owned(),
                    version: "1".to_owned(),
                    machine_generated: true,
                    confidence: None,
                    review_state: ReviewState::Suggested,
                },
            }],
        }],
        edges: Vec::new(),
    });
    assert!(
        bad_coords.is_err(),
        "reusing a locator with mismatched coordinates must fail closed"
    );
}

#[test]
fn element_links_reassessment_supersedes_preserving_history_and_rule_22() {
    let mut store = Store::in_memory().expect("in-memory store");
    DemoFixture::VehicleStop
        .seed(&mut store)
        .expect("seed vehicle stop");
    let case_id = CaseId("case-vehicle-stop-001".to_owned());

    // Find an existing current mapping in the element matrix.
    let matrix = store.element_matrix(&case_id).expect("element matrix");
    let initial = matrix
        .iter()
        .find(|row| row.element_link_id.is_some())
        .expect("seeded element mapping");
    let first_id = initial.element_link_id.clone().expect("link id");

    // Re-assess it from its initial direction to `excluded` (e.g., after suppression).
    let revised = store
        .revise_element_mapping(
            &case_id,
            &first_id,
            &RevisedElementMapping {
                id: None,
                assessment: ElementAssessment::Excluded,
                notes: Some("Excluded after court granted motion to suppress".to_owned()),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("revise element mapping");
    assert_eq!(revised.assessment, "excluded");

    // Attempting to revise the already-superseded first version is refused.
    assert!(
        store
            .revise_element_mapping(
                &case_id,
                &first_id,
                &RevisedElementMapping {
                    id: None,
                    assessment: ElementAssessment::Opposes,
                    notes: None,
                    author: "A. Defender".to_owned(),
                },
            )
            .is_err(),
        "superseded element mapping cannot be revised again"
    );

    // Attempting to map the same (element, proposition) a second time without superseding is refused (Rule 22).
    assert!(
        store
            .map_element(
                &case_id,
                &ProposedElementMapping {
                    id: None,
                    element_id: revised.element_id.clone(),
                    proposition_id: revised.proposition_id.clone(),
                    assessment: ElementAssessment::Supports,
                    notes: None,
                    author: "A. Defender".to_owned(),
                },
            )
            .is_err(),
        "Rule 22: cannot hold two current assessments for one (element, proposition)"
    );

    // History preserves both revisions; element_matrix shows only the current one.
    let history = store
        .element_link_history(&case_id, &revised.element_id, &revised.proposition_id)
        .expect("history");
    assert_eq!(history.len(), 2);
    assert!(!history[0].is_current);
    assert!(history[1].is_current);
    assert_eq!(history[1].assessment, "excluded");
    assert_eq!(
        history[1].supersedes_element_link_id.as_deref(),
        Some(first_id.as_str())
    );

    let updated_matrix = store.element_matrix(&case_id).expect("updated matrix");
    assert!(
        updated_matrix
            .iter()
            .any(
                |row| row.element_link_id.as_deref() == Some(revised.id.as_str())
                    && row.assessment.as_deref() == Some("excluded")
            )
    );
    assert!(
        !updated_matrix
            .iter()
            .any(|row| row.element_link_id.as_deref() == Some(first_id.as_str())),
        "superseded mapping must not appear in current element matrix"
    );

    // Disclosable export never exposes element-link re-assessment notes.
    let disclosable = store
        .export_case(&case_id, ExportAudience::Disclosable)
        .expect("disclosable export");
    let json = serde_json::to_string(&disclosable).expect("serialize");
    assert!(!json.contains("motion to suppress"));
}

#[test]
fn disclosure_restriction_surfaces_warning_banner_in_disclosable_export() {
    let mut store = Store::in_memory().expect("in-memory store");
    DemoFixture::HitAndRun
        .seed(&mut store)
        .expect("seed hit and run");
    let case_id = CaseId("case-hit-run-001".to_owned());

    store
        .set_source_disclosure_restriction(
            &case_id,
            "hr-src-911",
            DisclosureRestriction::CounselOnlyProtectiveOrder,
        )
        .expect("set source protective order");

    let export = store
        .export_case(&case_id, ExportAudience::Disclosable)
        .expect("disclosable export");
    assert_eq!(export.disclosure_warnings.len(), 1);
    assert_eq!(
        export.disclosure_warnings[0].restriction,
        "counsel_only_protective_order"
    );

    let html = render_disclosable_html(&export).expect("render disclosable html");
    assert!(html.contains("PROTECTIVE ORDER / REDACTION WARNING"));
    assert!(html.contains("Counsel-Only Protective Order"));
}
