//! Integration tests for Phase 3 media, folder-drop, clock sync, and Bates/boilerplate refinements.

use gideon::{
    CaseId, ContentKind, DisclosureRestriction, DropModality, ExtractionProvenance, IntakeProfiles,
    IntegrityStatus, Materiality, NormalizedBatch, NormalizedContent, NormalizedSegment,
    NormalizedSource, ProposedCase, ProposedProduction, ReviewState, SourceKind, Store,
    SuggestionKind, TemporalRelation, detect_bates_stamp, ingest_drop_plan_with_profiles,
    language_code_from_preferred, scan_discovery_paths,
};

#[test]
fn folder_drop_catalogs_proprietary_cctv_as_unreadable_and_csv_as_structured_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("camera_01.dav"), b"proprietary-dahua-bytes").unwrap();
    std::fs::write(dir.path().join("Axon_Player.exe"), b"MZ-player-wrapper").unwrap();
    std::fs::write(
        dir.path().join("evidence_metadata.csv"),
        b"clip,officer,started_at\ncam1,Smith,2026-08-14T21:00:00Z\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("Thumbs.db"), b"os-junk").unwrap();

    let plan = scan_discovery_paths(&[dir.path().to_path_buf()], "2026-08-18").expect("scan");
    assert_eq!(plan.files.len(), 3, "files: {:?}", plan.files);
    assert!(
        plan.files
            .iter()
            .any(|f| f.logical_name == "camera_01.dav"
                && f.modality == DropModality::ProprietaryMedia)
    );
    assert!(plan.files.iter().any(
        |f| f.logical_name == "Axon_Player.exe" && f.modality == DropModality::ProprietaryMedia
    ));
    assert!(
        plan.files
            .iter()
            .any(|f| f.logical_name == "evidence_metadata.csv"
                && f.modality == DropModality::SidecarData)
    );
    assert!(
        plan.skipped.iter().any(|p| p.ends_with("Thumbs.db")),
        "OS junk is skipped"
    );

    let mut store = Store::in_memory().expect("store");
    let case = store
        .open_case(&ProposedCase {
            id: Some("case-drop-trap".to_owned()),
            name: "State v. FolderDrop".to_owned(),
            reference: None,
            jurisdiction: None,
            production: None,
        })
        .expect("case");
    let case_id = CaseId(case.id);
    let prod = store
        .open_production(
            &case_id,
            &ProposedProduction {
                id: Some("prod-drop".to_owned()),
                label: "Discovery Drop".to_owned(),
                received_at: Some("2026-08-18".to_owned()),
                producing_party: Some("State".to_owned()),
                notes: None,
            },
        )
        .expect("prod");

    let outcome = ingest_drop_plan_with_profiles(
        &mut store,
        &case_id,
        &prod.id,
        &prod.label,
        &plan,
        &IntakeProfiles::default(),
    )
    .expect("ingest drop plan");
    assert_eq!(outcome.files.len(), 3);

    let ledger = store.discovery_ledger(&case_id).expect("ledger");
    assert_eq!(ledger.len(), 3);
    let dav = ledger
        .iter()
        .find(|item| item.source == "camera_01.dav")
        .expect("dav in inventory");
    assert_eq!(dav.integrity_status, "unreadable");
    let csv = ledger
        .iter()
        .find(|item| item.source == "evidence_metadata.csv")
        .expect("csv in inventory");
    assert_eq!(csv.source_kind, "structured_data");
    assert_eq!(csv.integrity_status, "available");
}

#[test]
fn video_clock_offset_and_boilerplate_analyzers_propose_suggested_records() {
    let mut store = Store::in_memory().expect("store");
    let case = store
        .open_case(&ProposedCase {
            id: Some("case-enrichment-p3".to_owned()),
            name: "State v. Enrichment".to_owned(),
            reference: None,
            jurisdiction: None,
            production: None,
        })
        .expect("case");
    let case_id = CaseId(case.id);
    let prod = store
        .open_production(
            &case_id,
            &ProposedProduction {
                id: Some("prod-p3".to_owned()),
                label: "Prod 1".to_owned(),
                received_at: None,
                producing_party: None,
                notes: None,
            },
        )
        .expect("prod");

    // 1. Video source with frame-0 Axon burn-in clock overlay.
    // 2. Document source with repeated header across 3 pages + standalone Bates stamp.
    store
        .import_normalized(&NormalizedBatch {
            case_id: case_id.clone(),
            sources: vec![
                NormalizedSource {
                    id: "src-bwc".to_owned(),
                    production_id: prod.id.clone(),
                    logical_name: "Axon_Body_3_Video.mp4".to_owned(),
                    media_type: "video/mp4".to_owned(),
                    source_kind: SourceKind::Video,
                    temporal_relation: TemporalRelation::Contemporaneous,
                    sha256: "11".repeat(32),
                    byte_length: 1000,
                    integrity_status: IntegrityStatus::Available,
                    disclosure_restriction: DisclosureRestriction::Unrestricted,
                    segments: vec![NormalizedSegment {
                        id: "seg-clock-0".to_owned(),
                        locator: "scene 1, 00:00:00.000–00:00:05.000".to_owned(),
                        page: None,
                        start_ms: Some(0),
                        end_ms: Some(5_000),
                        bounding_box: None,
                        content: vec![NormalizedContent {
                            id: "c-clock-0".to_owned(),
                            kind: ContentKind::Observation,
                            text: "Burned-in clock overlay reads 2026-08-14 21:07:12Z".to_owned(),
                            speaker_entity_id: None,
                            attributed_to_entity_id: None,
                            parent_content_id: None,
                            raw_time: Some("overlay 2026-08-14 21:07:12Z".to_owned()),
                            content_created_at: None,
                            asserted_time: None,
                            normalized_start: None,
                            normalized_end: None,
                            time_basis: None,
                            location_text: None,
                            extraction: ExtractionProvenance {
                                extractor: "clock_overlay_ocr".to_owned(),
                                version: "1".to_owned(),
                                machine_generated: true,
                                confidence: None,
                                review_state: ReviewState::Suggested,
                            },
                        }],
                    }],
                },
                NormalizedSource {
                    id: "src-pdf".to_owned(),
                    production_id: prod.id,
                    logical_name: "police_report.pdf".to_owned(),
                    media_type: "application/pdf".to_owned(),
                    source_kind: SourceKind::Document,
                    temporal_relation: TemporalRelation::Unknown,
                    sha256: "22".repeat(32),
                    byte_length: 2000,
                    integrity_status: IntegrityStatus::Available,
                    disclosure_restriction: DisclosureRestriction::Unrestricted,
                    segments: vec![1u32, 2, 3]
                        .into_iter()
                        .flat_map(|page| {
                            vec![
                                NormalizedSegment {
                                    id: format!("seg-hdr-{page}"),
                                    locator: format!(
                                        "Bates STATE_00010{page} (page {page}, region 0)"
                                    ),
                                    page: Some(page),
                                    start_ms: None,
                                    end_ms: None,
                                    bounding_box: None,
                                    content: vec![NormalizedContent {
                                        id: format!("c-hdr-{page}"),
                                        kind: ContentKind::Statement,
                                        text: "METRO POLICE DEPARTMENT — INCIDENT REPORT"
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
                                            extractor: "lege_document_ocr".to_owned(),
                                            version: "1".to_owned(),
                                            machine_generated: true,
                                            confidence: None,
                                            review_state: ReviewState::Suggested,
                                        },
                                    }],
                                },
                                NormalizedSegment {
                                    id: format!("seg-bates-{page}"),
                                    locator: format!(
                                        "Bates STATE_00010{page} (page {page}, region 9)"
                                    ),
                                    page: Some(page),
                                    start_ms: None,
                                    end_ms: None,
                                    bounding_box: None,
                                    content: vec![NormalizedContent {
                                        id: format!("c-bates-{page}"),
                                        kind: ContentKind::Statement,
                                        text: format!("STATE_00010{page}"),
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
                                            extractor: "lege_document_ocr".to_owned(),
                                            version: "1".to_owned(),
                                            machine_generated: true,
                                            confidence: None,
                                            review_state: ReviewState::Suggested,
                                        },
                                    }],
                                },
                            ]
                        })
                        .collect(),
                },
            ],
            edges: Vec::new(),
        })
        .expect("import");

    let run = store
        .suggest(
            &case_id,
            &[
                SuggestionKind::VideoClockOffset,
                SuggestionKind::BoilerplateCandidate,
            ],
        )
        .expect("run analyzers");

    let clock_report = &run.analyzers[0];
    assert_eq!(clock_report.proposed_profiles.len(), 1);
    let clock_profile = &clock_report.proposed_profiles[0];
    assert_eq!(clock_profile.review_state, ReviewState::Suggested);
    assert_eq!(clock_profile.clock_offset_ms, Some(0));
    assert!(
        clock_profile
            .clock_offset_basis
            .as_deref()
            .is_some_and(|b| b.contains("2026-08-14 21:07:12Z"))
    );

    let boiler_report = &run.analyzers[1];
    assert_eq!(
        boiler_report.proposed_interpretations.len(),
        6,
        "3 repeated headers + 3 standalone Bates stamps flagged as boilerplate"
    );
    assert!(
        boiler_report
            .proposed_interpretations
            .iter()
            .all(|interp| interp.materiality == Materiality::Boilerplate
                && interp.review_state == ReviewState::Suggested)
    );
}

#[test]
fn bates_stamp_and_preferred_language_helpers_work_deterministically() {
    assert_eq!(
        detect_bates_stamp("STATE_000142").as_deref(),
        Some("STATE_000142")
    );
    assert_eq!(
        detect_bates_stamp("Page 4   DISC-0045").as_deref(),
        Some("DISC-0045")
    );
    assert_eq!(
        detect_bates_stamp("BATES 001234").as_deref(),
        Some("001234")
    );
    assert_eq!(detect_bates_stamp("Witness stated he ran at 21:07."), None);

    assert_eq!(language_code_from_preferred(Some("Spanish")), "es");
    assert_eq!(language_code_from_preferred(Some("Español")), "es");
    assert_eq!(language_code_from_preferred(Some("Mandarin")), "zh");
    assert_eq!(language_code_from_preferred(Some("Vietnamese")), "vi");
    assert_eq!(language_code_from_preferred(Some("Arabic")), "ar");
    assert_eq!(language_code_from_preferred(None), "auto");
}
