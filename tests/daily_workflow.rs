//! Integration tests for the daily-driver public defender workspace flows.

use std::fs;
use std::path::Path;

use gideon::gui::{
    ClientDraft, CourtOutcomeDraft, EvidenceLink, LogDraft, MatterDraft, NoteDraft, SettingDraft,
    Workspace, parse_log_line,
};
use gideon::{
    AdvocacyKind, CaseId, DemoFixture, DropModality, EdgeKind, ElementAssessment, ExportAudience,
    NodeKind, NodeRef, ReviewState, SheetCitationState, SheetEvidence,
};
use office_core::{
    AppearanceType, ClientField, CustodyState, DeadlineOrigin, MatterField, MatterStatus, NoteKind,
    NoteScope, OfferState,
};
use tempfile::tempdir;

fn make_minimal_text_pdf(text: &str) -> Vec<u8> {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)");
    let content = format!("BT /F1 14 Tf 40 700 Td ({escaped}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

fn workspace_with_user() -> Workspace {
    let mut ws = Workspace::in_memory().expect("in-memory workspace");
    ws.set_acting_user("A. Reyes", "attorney")
        .expect("set acting user");
    ws
}

#[test]
fn courtroom_outcome_and_continue_updates_posture_and_schedules_next_setting() {
    let mut ws = workspace_with_user();
    ws.create_client(&ClientDraft {
        display_name: "Jordan Patel".to_owned(),
        phone: Some("555-0199".to_owned()),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();

    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Patel".to_owned(),
        court_number: Some("26-CR-0412".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::InCustody,
        offer_state: OfferState::None,
        charge_summary: Some("DUI 1st".to_owned()),
        evidence: EvidenceLink::OpenNewCase,
    })
    .expect("open matter");
    let matter_id = ws.office_matters().expect("matters")[0].0.clone();

    ws.schedule_setting(&SettingDraft {
        client_id: client_id.clone(),
        matter_ids: vec![matter_id.clone()],
        court_id: None,
        judge: Some("Judge Lin".to_owned()),
        date: "2026-11-23".to_owned(),
        time: Some("09:00".to_owned()),
        appearance_type: AppearanceType::Arraignment,
        notes: None,
    })
    .expect("schedule setting");

    ws.set_docket_date("2026-11-23").expect("set docket date");
    let detail = ws.court_detail_view(0).expect("court detail");
    assert_eq!(detail.client.display_name, "Jordan Patel");
    assert_eq!(detail.matters.len(), 1);

    let outcome = ws
        .record_outcome_and_continue(&CourtOutcomeDraft {
            appearance_id: detail.appearance_id.clone(),
            client_id: client_id.clone(),
            matter_ids: vec![matter_id.clone()],
            per_matter: Vec::new(),
            outcome: "Released on PR bond; continued for pretrial".to_owned(),
            new_custody: Some(CustodyState::ReleasedOnBond),
            new_offer: Some(OfferState::Extended),
            offer_summary: Some("Diversion pending discovery".to_owned()),
            mark_contacted_today: true,
            note: Some("Client confirmed updated phone number".to_owned()),
            next_date: Some("2026-12-10".to_owned()),
            next_time: Some("09:30".to_owned()),
            next_type: Some(AppearanceType::Pretrial),
            next_court_id: None,
            next_judge: Some("Judge Lin".to_owned()),
        })
        .expect("record outcome and continue");
    assert!(outcome.next_appearance_id.is_some());

    // Matter posture updated in place and note appears in unified stream.
    let matter_view = ws.matter_workspace(&matter_id).expect("matter workspace");
    assert_eq!(matter_view.matter.custody_state, "released_on_bond");
    assert_eq!(matter_view.matter.offer_state, "extended");
    assert!(
        matter_view
            .unified_notes
            .iter()
            .any(|item| item.note.body.contains("updated phone number"))
    );

    // Next setting appears on target date.
    ws.set_docket_date("2026-12-10").expect("move to next date");
    let next_rows = ws.docket_rows();
    assert_eq!(next_rows.len(), 1);
    assert_eq!(next_rows[0].client, "Jordan Patel");
    assert_eq!(next_rows[0].custody, "Released on bond");
}

#[test]
fn office_search_surfaces_clients_matters_notes_and_conservative_conflict_mentions() {
    let mut ws = workspace_with_user();
    ws.seed(DemoFixture::HitAndRun).expect("seed hit and run");
    ws.create_client(&ClientDraft {
        display_name: "Casey Morgan".to_owned(),
        phone: Some("555-0144".to_owned()),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();
    ws.write_office_note(&NoteDraft {
        scope: NoteScope::Client,
        subject_id: client_id,
        body: "Met at jail; follow up on hatchback repair receipt.".to_owned(),
    })
    .expect("write note");

    let results = ws.office_search("Morgan", 25).expect("office search");
    assert!(
        !results.office_hits.is_empty(),
        "office FTS5 should surface Casey Morgan"
    );
    assert!(
        !results.conflict_mentions.is_empty(),
        "conservative conflict search should surface mentions inside evidence cases without merging"
    );
}

#[test]
fn global_search_view_pins_docket_omits_notes_and_matches_standalone_cases() {
    let mut ws = workspace_with_user();
    ws.seed_office().expect("seed office");
    let hit_case = ws.seed(DemoFixture::HitAndRun).expect("seed hit and run");
    ws.open_case_json(r#"{"name":"Unlinked Suppression Case"}"#)
        .expect("open standalone case");
    let standalone_id = ws.active_case().expect("standalone active case").0.clone();
    ws.create_client(&ClientDraft {
        display_name: "Casey Morgan".to_owned(),
        phone: Some("555-0144".to_owned()),
        ..ClientDraft::default()
    })
    .expect("create client");
    let morgan_id = ws
        .office_clients()
        .expect("clients")
        .into_iter()
        .find(|(_, name)| name == "Casey Morgan")
        .expect("Casey Morgan client")
        .0;
    ws.write_office_note(&NoteDraft {
        scope: NoteScope::Client,
        subject_id: morgan_id,
        body: "UniqueNoteTokenXyz987 about hatchback receipt.".to_owned(),
    })
    .expect("write note");

    // Zero-query: Today's docket is pinned, matters & clients are listed,
    // linked cases are NOT duplicated as standalone cases, and truly unlinked
    // cases appear in standalone_cases.
    let zero = ws.global_search_view("", 25);
    assert!(
        !zero.docket_today.is_empty(),
        "today's docket should be pinned at top of global zero-query view"
    );
    assert!(!zero.matters.is_empty(), "office matters should be listed");
    assert!(
        !zero.standalone_cases.iter().any(|(id, _)| id == &hit_case),
        "office-linked Hit-and-Run case must not duplicate into standalone_cases"
    );
    assert!(
        zero.standalone_cases
            .iter()
            .any(|(id, _)| id == &standalone_id),
        "unlinked standalone evidence case should appear in standalone_cases"
    );
    assert!(
        zero.clients
            .iter()
            .any(|c| c.display_name == "Casey Morgan"),
        "clients should appear in global zero-query view"
    );

    // Typed query omits office notes from global search.
    let note_hits = ws.global_search_view("UniqueNoteTokenXyz987", 25);
    assert!(
        note_hits.office_hits.is_empty(),
        "office notes must be omitted from global search"
    );

    // Prefix typing matches client + conservative cross-case entity mention.
    let person_hits = ws.global_search_view("Morg", 25);
    assert!(
        person_hits
            .office_hits
            .iter()
            .any(|h| h.kind == "client" && h.title == "Casey Morgan"),
        "prefix query should match Casey Morgan"
    );
    assert!(
        !person_hits.conflict_mentions.is_empty(),
        "cross-case entity mentions should surface for Morg"
    );

    // Standalone evidence case is searchable by case name.
    let case_hits = ws.global_search_view("Unlinked Suppression", 25);
    assert!(
        case_hits
            .standalone_cases
            .iter()
            .any(|(id, _)| id == &standalone_id),
        "standalone evidence case should be searchable by case name"
    );
}

#[test]
fn case_search_view_searches_open_case_and_preserves_isolation() {
    let mut ws = workspace_with_user();
    let vehicle_case = ws
        .seed(DemoFixture::VehicleStop)
        .expect("seed vehicle stop");
    let _hit_case = ws.seed(DemoFixture::HitAndRun).expect("seed hit and run");

    // Zero-query on Vehicle Stop returns its own sources, entities, and issues.
    let zero = ws.case_search_view(None, Some(&vehicle_case), "", 25);
    assert!(
        !zero.sources.is_empty(),
        "case quick-jump lists discovery files"
    );
    assert!(
        !zero.entities.is_empty(),
        "case quick-jump lists people/entities"
    );
    assert!(
        !zero.analysis.is_empty(),
        "case quick-jump lists privileged issues"
    );
    assert!(
        zero.passages.is_empty(),
        "zero-query should not run full-text passage search"
    );

    // Prefix query inside Vehicle Stop finds passages, timeline/issues, and never leaks Hit-and-Run.
    let search = ws.case_search_view(None, Some(&vehicle_case), "consen", 25);
    assert!(
        !search.passages.is_empty(),
        "prefix query should match consent passages inside Vehicle Stop"
    );
    assert!(
        !search.analysis.is_empty(),
        "case search should surface matching propositions/charges/issues"
    );

    // Searching for a Hit-and-Run entity inside Vehicle Stop must stay isolated.
    let leaked = ws.case_search_view(None, Some(&vehicle_case), "Morgan", 25);
    assert!(
        leaked.entities.is_empty() && leaked.passages.is_empty(),
        "in-case search must never leak entities or passages from another case"
    );

    // An unlinked office matter must search its own client sheet/notes without leaking active_case discovery.
    ws.create_client(&ClientDraft {
        display_name: "Jordan Ellis".to_owned(),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws
        .office_clients()
        .expect("clients")
        .into_iter()
        .find(|(_, name)| name == "Jordan Ellis")
        .expect("client")
        .0;
    ws.open_matter(&MatterDraft {
        client_id,
        caption: "State v. Ellis".to_owned(),
        court_number: Some("CR-2026-909".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::Out,
        offer_state: OfferState::None,
        charge_summary: Some("Trespass".to_owned()),
        evidence: EvidenceLink::None,
    })
    .expect("open unlinked matter");
    let unlinked_mid = ws
        .office_matters()
        .expect("matters")
        .into_iter()
        .find(|(_, label)| label.contains("CR-2026-909"))
        .expect("Ellis matter")
        .0;
    ws.write_office_note(&NoteDraft {
        scope: NoteScope::Matter,
        subject_id: unlinked_mid.clone(),
        body: "Discussed diversion eligibility with client.".to_owned(),
    })
    .expect("write matter note");

    let unlinked = ws.case_search_view(Some(&unlinked_mid), None, "diversion", 25);
    assert!(
        !unlinked.sheet_items.is_empty(),
        "case search should surface client sheet / case log notes on the matter"
    );
    let no_leak = ws.case_search_view(Some(&unlinked_mid), None, "consent", 25);
    assert!(
        no_leak.passages.is_empty(),
        "unlinked matter must not leak discovery passages from another active_case"
    );
}

#[test]
fn verify_in_context_requires_verified_preview_and_records_exact_locator() {
    let mut ws = workspace_with_user();
    ws.seed(DemoFixture::HitAndRun).expect("seed hit and run");
    let sources = ws.enrichment_sources().expect("sources");
    let first_source = &sources[0];
    let passages = ws
        .source_passages(&first_source.source_id)
        .expect("passages");
    let content_id = passages[0].content_id.clone();

    // Without a hash-verified preview, Verify must be refused (Rule 17).
    let refused = ws.review_content_in_context(&content_id, ReviewState::Verified, None, false);
    assert!(refused.is_err());

    // With a verified preview open, Verify succeeds and records the exact verbatim locator.
    let event = ws
        .review_content_in_context(
            &content_id,
            ReviewState::Verified,
            Some("Checked directly against rendered original".to_owned()),
            true,
        )
        .expect("verify in context");
    assert_eq!(event.to_state, "verified");
    assert_eq!(
        event.verified_against_locator.as_deref(),
        Some(format!("{} @ {}", passages[0].source_name, passages[0].locator).as_str())
    );

    // Typed proposition + link + element mapping work without JSON.
    let prop = ws
        .author_proposition("Driver did not perceive contact at the curb.")
        .expect("author proposition");
    let link = ws
        .link_evidence_typed(
            NodeRef::new(NodeKind::Content, &content_id),
            EdgeKind::Supports,
            NodeRef::new(NodeKind::Proposition, &prop.id),
            "Passage records the contemporaneous statement.",
        )
        .expect("link evidence");
    assert_eq!(link.relation, "supports");

    let elements = ws.case_elements().expect("elements");
    assert_ne!(elements.len(), 0);
    let mapping = ws
        .map_element_typed(
            &elements[0].0,
            &prop.id,
            ElementAssessment::Opposes,
            Some("Contests knowledge element."),
        )
        .expect("map element");
    assert_eq!(mapping.assessment, "opposes");
}

#[test]
fn disclosable_html_export_carries_no_privileged_material() {
    let mut ws = workspace_with_user();
    ws.seed(DemoFixture::HitAndRun).expect("seed hit and run");
    let secret_phrase = "CONFIDENTIAL_SUPPRESSION_STRATEGY_DO_NOT_DISCLOSE";
    ws.author_advocacy_typed(
        AdvocacyKind::LegalIssue,
        "Fourth Amendment suppression memo",
        secret_phrase,
    )
    .expect("author privileged item");

    let disclosable = ws
        .export_html(ExportAudience::Disclosable)
        .expect("disclosable html");
    assert!(
        !disclosable.contains(secret_phrase),
        "disclosable HTML must structurally omit all privileged work product"
    );
    assert!(disclosable.contains("Disclosable Source-Linked Case File"));

    let work_file = ws
        .export_html(ExportAudience::WorkFile)
        .expect("work-file html");
    assert!(work_file.contains(secret_phrase));
    assert!(work_file.contains("PRIVILEGED DEFENSE WORK FILE"));
}

#[test]
fn drop_folder_intake_extracts_native_pdf_text_and_registers_audio_without_gpu() {
    let dir = tempdir().expect("tempdir");
    let drop_dir = dir.path().join("State_v_Hall_Discovery_1");
    fs::create_dir_all(&drop_dir).expect("create drop dir");

    let pdf_path = drop_dir.join("officer_ruiz_report.pdf");
    fs::write(
        &pdf_path,
        make_minimal_text_pdf(
            "Officer Ruiz observed a silver hatchback turning north on Elm Street.",
        ),
    )
    .expect("write pdf");
    let wav_path = drop_dir.join("dispatch_911.wav");
    fs::write(&wav_path, b"RIFF0000WAVEfmt ").expect("write wav stub");
    fs::write(drop_dir.join("scratch.bin"), b"unrecognized non-media").expect("write bin");
    fs::write(drop_dir.join("Thumbs.db"), b"os junk").expect("write os junk");

    let mut ws = workspace_with_user();
    ws.open_case_json(r#"{"name":"State v. Hall"}"#)
        .expect("open case");
    let plan = ws
        .plan_discovery_drop(std::slice::from_ref(&drop_dir))
        .expect("plan drop");
    assert_eq!(plan.counts(), (1, 1, 0));
    assert_eq!(plan.skipped.len(), 1);
    assert!(
        plan.suggested_production_label
            .contains("State_v_Hall_Discovery_1")
    );

    let outcome = ws
        .ingest_dropped_plan("", None, &plan)
        .expect("ingest dropped plan");
    assert_eq!(outcome.files.len(), 3);
    assert!(
        outcome
            .files
            .iter()
            .any(|report| report.modality == DropModality::CatalogOnly
                && report.logical_name == "scratch.bin"
                && report.source_id.is_some())
    );
    assert!(
        outcome
            .files
            .iter()
            .any(|report| report.modality == DropModality::Audio && report.source_id.is_some())
    );

    #[cfg(feature = "gui-liminal")]
    {
        assert!(
            outcome.extracted_passages >= 1,
            "exprim fast path should extract native PDF text immediately without a GPU"
        );
        let hits = ws.search_hits("hatchback", 10).expect("search hits");
        assert!(
            !hits.is_empty(),
            "extracted native PDF text must be immediately full-text searchable"
        );
        assert_eq!(hits[0].review_state, "suggested");
        assert!(hits[0].machine_generated);
    }

    // Deadlines and note revision also work through Workspace lifecycle APIs.
    let db_check = Path::new("evidence.sqlite");
    assert_eq!(Workspace::default_database_path(), db_check);

    ws.create_client(&ClientDraft {
        display_name: "Sam Hall".to_owned(),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();
    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Hall".to_owned(),
        court_number: Some("26-CR-0900".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::ReleasedOnBond,
        offer_state: OfferState::None,
        charge_summary: Some("Leaving the scene".to_owned()),
        evidence: EvidenceLink::None,
    })
    .expect("open matter");
    let matter_id = ws.office_matters().expect("matters")[0].0.clone();
    ws.record_office_deadline(&gideon::gui::DeadlineDraft {
        matter_id: matter_id.clone(),
        description: "File motion to suppress".to_owned(),
        due_date: "2026-12-01".to_owned(),
        origin: DeadlineOrigin::CourtOrdered,
    })
    .expect("record deadline");
    let matter_view = ws.matter_workspace(&matter_id).expect("matter workspace");
    let deadline_id = matter_view.matter.deadlines[0].id.clone();
    ws.satisfy_deadline(&deadline_id).expect("satisfy deadline");
    let after = ws.matter_workspace(&matter_id).expect("matter after");
    assert!(after.matter.deadlines[0].satisfied);

    ws.write_office_note(&NoteDraft {
        scope: NoteScope::Matter,
        subject_id: matter_id.clone(),
        body: "Initial note v1".to_owned(),
    })
    .expect("write note");
    let before_rev = ws.matter_workspace(&matter_id).expect("before rev");
    let note_id = before_rev.matter.notes[0].id.clone();
    let revised = ws
        .revise_office_note(&note_id, "Updated note v2")
        .expect("revise note");
    assert_eq!(revised.version, 2);
    assert_eq!(revised.body, "Updated note v2");
}

#[cfg(feature = "gui-liminal")]
#[test]
fn exprim_pdf_viewer_renders_page_to_prepared_image() {
    let pdf_bytes = make_minimal_text_pdf("Exhibit A: bodycam sync check 21:07");
    let session = exprim::RenderSession::open(pdf_bytes.into(), None).expect("open synthetic pdf");
    let image =
        gideon::gui::liminal::pdf_viewer::render_pdf_page(&session, 0, 480).expect("render page");
    assert_eq!(image.width(), 480);
    assert!(image.height() > 500);
}

#[cfg(feature = "gui-liminal")]
#[test]
fn hybrid_drop_routes_scanned_pdfs_to_ocr_queue_without_placeholder_collision() {
    let dir = tempdir().expect("tempdir");
    let drop_dir = dir.path().join("Mixed_Discovery");
    fs::create_dir_all(&drop_dir).expect("create drop dir");

    // 1. Pure native-text PDF -> extracted immediately on CPU.
    let digital_pdf = drop_dir.join("digital_report.pdf");
    fs::write(
        &digital_pdf,
        make_minimal_text_pdf("Officer Ruiz noted the vehicle arrived at 21:07."),
    )
    .expect("write digital pdf");

    // 2. Scanned/blank PDF (no text layer) -> routed straight to GPU OCR queue when ready.
    let scanned_pdf = drop_dir.join("scanned_booking.pdf");
    fs::write(&scanned_pdf, make_minimal_text_pdf("")).expect("write blank pdf");

    let ocr_profile = gideon::DocumentOcrProfile {
        lege_ocr: dir.path().join("lege-ocr.exe"),
        broker_bridge: dir.path().join("evidence-trt-lege-ocr-bridge.exe"),
        broker_endpoint: gideon::DEFAULT_BROKER_ENDPOINT.to_owned(),
        model_id: gideon::DEFAULT_OCR_MODEL_ID.to_owned(),
        model_revision: "rev-test-1".to_owned(),
        artifacts_root: dir.path().join("intake-artifacts"),
    };

    let mut ws = workspace_with_user();
    ws.open_case_json(r#"{"name":"State v. Hybrid"}"#)
        .expect("open case");
    let plan = ws
        .plan_discovery_drop(std::slice::from_ref(&drop_dir))
        .expect("plan drop");
    assert_eq!(plan.counts(), (2, 0, 0));

    let outcome = ws
        .ingest_dropped_plan_with_ocr("Discovery 1", None, &plan, Some(&ocr_profile))
        .expect("hybrid ingest");
    assert_eq!(outcome.native_text_pdfs, 1);
    assert_eq!(outcome.queued_ocr_jobs, 1);
    assert!(outcome.extracted_passages >= 1);

    let jobs = ws.intake_jobs().expect("intake jobs");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].modality, "document");
    assert_eq!(jobs[0].state, gideon::IntakeJobState::Queued);
    assert_eq!(jobs[0].logical_name, "scanned_booking.pdf");

    // Scanned PDF was registered immediately with zero placeholder passages so it is viewable while OCR runs.
    let sources = ws.enrichment_sources().expect("sources");
    assert_eq!(sources.len(), 2);
    let scanned = sources
        .iter()
        .find(|s| s.name == "scanned_booking.pdf")
        .expect("scanned source visible immediately");
    assert_eq!(scanned.passages, 0);
}

#[cfg(feature = "gui-liminal")]
#[test]
fn multi_modality_drop_registers_immediately_and_queues_document_audio_and_video_jobs() {
    let dir = tempdir().expect("tempdir");
    let drop_dir = dir.path().join("Mixed_All_Three");
    fs::create_dir_all(&drop_dir).expect("create drop dir");

    fs::write(drop_dir.join("scan.pdf"), make_minimal_text_pdf("")).expect("write scan pdf");
    fs::write(drop_dir.join("call.wav"), b"RIFF0000WAVEfmt ").expect("write wav");
    fs::write(drop_dir.join("bodycam.mp4"), b"synthetic-mp4-bytes").expect("write mp4");

    let profiles = gideon::IntakeProfiles {
        document_ocr: Some(gideon::DocumentOcrProfile {
            lege_ocr: dir.path().join("lege-ocr.exe"),
            broker_bridge: dir.path().join("evidence-trt-lege-ocr-bridge.exe"),
            broker_endpoint: gideon::DEFAULT_BROKER_ENDPOINT.to_owned(),
            model_id: gideon::DEFAULT_OCR_MODEL_ID.to_owned(),
            model_revision: "ocr-rev".to_owned(),
            artifacts_root: dir.path().join("artifacts"),
        }),
        audio: Some(gideon::AudioIntakeProfile {
            broker_endpoint: gideon::DEFAULT_BROKER_ENDPOINT.to_owned(),
            model_id: gideon::DEFAULT_SPEECH_MODEL_ID.to_owned(),
            model_revision: "speech-rev".to_owned(),
            artifacts_root: dir.path().join("artifacts"),
            ffmpeg_available: true,
        }),
        video: Some(gideon::VideoIntakeProfile {
            broker_endpoint: gideon::DEFAULT_BROKER_ENDPOINT.to_owned(),
            ocr: None, // CPU-edition video: scenes + transcript, no clock OCR
            speech: Some((
                gideon::DEFAULT_SPEECH_MODEL_ID.to_owned(),
                "speech-rev".to_owned(),
            )),
            artifacts_root: dir.path().join("artifacts"),
        }),
    };

    let mut ws = workspace_with_user();
    ws.open_case_json(r#"{"name":"State v. AllThree"}"#)
        .expect("open case");
    let plan = ws
        .plan_discovery_drop(std::slice::from_ref(&drop_dir))
        .expect("plan drop");
    assert_eq!(plan.counts(), (1, 1, 1));

    let outcome = ws
        .ingest_dropped_plan_with_profiles("Discovery 1", None, &plan, &profiles)
        .expect("multi-modality ingest");
    assert_eq!(outcome.queued_ocr_jobs, 1);
    assert_eq!(outcome.queued_audio_jobs, 1);
    assert_eq!(outcome.queued_video_jobs, 1);
    assert_eq!(outcome.total_queued_jobs(), 3);

    let sources = ws.enrichment_sources().expect("sources");
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().all(|s| s.passages == 0));

    let jobs = ws.intake_jobs().expect("jobs");
    assert_eq!(jobs.len(), 3);
    let mut modalities: Vec<&str> = jobs.iter().map(|j| j.modality.as_str()).collect();
    modalities.sort_unstable();
    assert_eq!(modalities, vec!["audio", "document", "video"]);
}

#[cfg(feature = "gui-liminal")]
#[test]
fn redropping_existing_video_skips_active_and_requeues_failed_without_orphan_production() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("redrop-case.sqlite");
    let drop_dir = dir.path().join("evidence-examples");
    fs::create_dir_all(&drop_dir).expect("create drop dir");
    fs::write(drop_dir.join("bodycam.mp4"), b"FAKE-MP4-REDROP-TEST-BYTES").expect("write mp4");

    let profiles = gideon::IntakeProfiles {
        document_ocr: None,
        audio: None,
        video: Some(gideon::VideoIntakeProfile {
            broker_endpoint: gideon::DEFAULT_BROKER_ENDPOINT.to_owned(),
            ocr: None,
            speech: None,
            artifacts_root: dir.path().join("artifacts"),
        }),
    };

    let mut ws = Workspace::open(&db_path).expect("open workspace");
    ws.set_acting_user("Ada Defense", "attorney")
        .expect("set acting user");
    ws.open_case_json(r#"{"name":"State v. Redrop"}"#)
        .expect("open case");
    let plan = ws
        .plan_discovery_drop(std::slice::from_ref(&drop_dir))
        .expect("plan drop");

    let first = ws
        .ingest_dropped_plan_with_profiles("Discovery — Day 1", None, &plan, &profiles)
        .expect("first drop");
    assert_eq!(first.queued_video_jobs, 1);
    assert_eq!(first.duplicate_skipped, 0);
    let first_source_id = first.files[0].source_id.clone().expect("source id");
    let first_job_id = first.files[0].queued_job_id.clone().expect("job id");

    // Re-dropping while the first job is still queued skips cleanly and reuses
    // the original production rather than creating an empty orphan production.
    let while_active = ws
        .ingest_dropped_plan_with_profiles("Discovery — Day 2", None, &plan, &profiles)
        .expect("redrop while active");
    assert_eq!(while_active.queued_video_jobs, 0);
    assert_eq!(while_active.duplicate_skipped, 1);
    assert_eq!(while_active.production_id, first.production_id);
    assert!(while_active.files[0].already_in_case);

    // Simulate the first job failing before commit (source remains at 0 segments).
    {
        let mut store = gideon::Store::open(&db_path).expect("open store");
        let claimed = store
            .claim_next_intake_job()
            .expect("claim")
            .expect("first job");
        assert_eq!(claimed.id, first_job_id);
        store
            .fail_intake_job(&first_job_id, "synthetic failure")
            .expect("fail job");
    }

    // Re-dropping after failure re-queues a fresh video job on the same source
    // and production instead of failing with UNIQUE(case_id, sha256).
    let retry = ws
        .ingest_dropped_plan_with_profiles("Discovery — Day 3", None, &plan, &profiles)
        .expect("redrop after failure");
    assert_eq!(retry.queued_video_jobs, 1);
    assert_eq!(retry.duplicate_skipped, 0);
    assert_eq!(retry.production_id, first.production_id);
    assert_eq!(
        retry.files[0].source_id.as_deref(),
        Some(first_source_id.as_str())
    );
    assert!(retry.files[0].already_in_case);
    assert_ne!(
        retry.files[0].queued_job_id.as_deref(),
        Some(first_job_id.as_str())
    );
    assert_eq!(ws.enrichment_sources().expect("sources").len(), 1);
    assert_eq!(ws.intake_jobs().expect("jobs").len(), 2);
}

#[cfg(feature = "gui-liminal")]
#[test]
fn workspace_enqueues_zero_broker_video_sync_across_dropped_recordings() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("sync-case.sqlite");
    let drop_dir = dir.path().join("BWC_Drop");
    fs::create_dir_all(&drop_dir).expect("create drop dir");

    fs::write(drop_dir.join("officer_a.wav"), b"RIFF0000WAVEfmt AAAA").expect("write a");
    fs::write(drop_dir.join("officer_b.wav"), b"RIFF0000WAVEfmt BBBB").expect("write b");

    let mut ws = Workspace::open(&db_path).expect("open persisted workspace");
    ws.set_acting_user("Ada Defense", "attorney")
        .expect("set acting user");
    ws.open_case_json(r#"{"name":"State v. MultiCam"}"#)
        .expect("open case");

    let plan = ws
        .plan_discovery_drop(std::slice::from_ref(&drop_dir))
        .expect("plan drop");
    ws.ingest_dropped_plan("BWC Production 1", None, &plan)
        .expect("ingest");

    let candidates = ws.sync_candidates(None).expect("sync candidates");
    assert_eq!(candidates.len(), 2);
    let ids: Vec<String> = candidates.iter().map(|c| c.source_id.clone()).collect();

    let job = ws
        .enqueue_video_sync(None, &ids)
        .expect("enqueue multi-camera audio sync");
    assert_eq!(job.modality, "video");
    assert_eq!(job.profile, "audio_sync");
    assert_eq!(job.state, gideon::IntakeJobState::Queued);

    let parsed: evidence_adapter_protocol::AdapterJobRequest =
        serde_json::from_str(&job.request_json).expect("parse sync request");
    assert!(!parsed.profile.requires_broker());
    assert!(parsed.profile.is_edges_only());
}

// ----- the client sheet ------------------------------------------------------

#[test]
fn a_typed_log_line_gives_up_its_date_and_code_and_nothing_else() {
    const TODAY: &str = "2026-11-28";
    let cases: [(&str, Option<&str>, Option<NoteKind>, &str); 10] = [
        (
            "9/3 APT: Met with client at jail.",
            Some("2026-09-03"),
            Some(NoteKind::Client),
            "APT: Met with client at jail.",
        ),
        (
            "2026-09-21 COURT: Appeared with client.",
            Some("2026-09-21"),
            Some(NoteKind::Court),
            "Appeared with client.",
        ),
        (
            "8/18/26 IH: Video from jail.",
            Some("2026-08-18"),
            Some(NoteKind::Court),
            "IH: Video from jail.",
        ),
        (
            "10/5/2026 Court: Appeared with client. Pled.",
            Some("2026-10-05"),
            Some(NoteKind::Court),
            "Appeared with client. Pled.",
        ),
        // A day that has not come yet this year was last year's.
        (
            "12/30 call: left voicemail",
            Some("2025-12-30"),
            Some(NoteKind::Client),
            "call: left voicemail",
        ),
        (
            "dpa: counter sent",
            None,
            Some(NoteKind::Prosecutor),
            "dpa: counter sent",
        ),
        // No colon, no code: prose is never read as an instruction.
        (
            "Client called the office.",
            None,
            None,
            "Client called the office.",
        ),
        ("Emailed DPA Robbins.", None, None, "Emailed DPA Robbins."),
        // Not a day, so not a date.
        (
            "13/45 was the page count",
            None,
            None,
            "13/45 was the page count",
        ),
        ("   ", None, None, ""),
    ];
    for (line, date, kind, body) in cases {
        let parsed = parse_log_line(line, TODAY);
        assert_eq!(parsed.occurred_on.as_deref(), date, "{line:?}");
        assert_eq!(parsed.kind, kind, "{line:?}");
        assert_eq!(parsed.body, body, "{line:?}");
    }
}

/// The page this feature is modelled on, entered the way its author keeps it:
/// a client, two cause numbers, the flags, and eight log lines typed as
/// `date CODE: what happened`.
#[test]
fn the_pd_example_is_entered_line_by_line_and_prints_as_one_sheet() {
    let mut ws = workspace_with_user();
    ws.create_client(&ClientDraft {
        display_name: "Pooh, Winnie".to_owned(),
        phone: Some("867-5309".to_owned()),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();
    for (number, charges) in [
        ("30C01-2608-F5-653", "Burglary-F5"),
        ("30C01-2607-CM-345", "DWS-A"),
    ] {
        ws.open_matter(&MatterDraft {
            client_id: client_id.clone(),
            caption: format!("State v. Pooh ({charges})"),
            court_number: Some(number.to_owned()),
            court_id: None,
            status: MatterStatus::Open,
            custody_state: CustodyState::InCustody,
            offer_state: OfferState::None,
            charge_summary: Some(charges.to_owned()),
            evidence: EvidenceLink::None,
        })
        .expect("open matter");
    }
    let matters = ws.office_matters_of_client(&client_id).expect("matters");
    let matter = |number: &str| {
        matters
            .iter()
            .find(|(_, label)| label.contains(number))
            .unwrap_or_else(|| panic!("matter {number}"))
            .0
            .clone()
    };
    let (felony, misdemeanor) = (matter("F5-653"), matter("CM-345"));

    // The red band.
    ws.edit_client_field(&client_id, ClientField::Uncharged, "Trespassing")
        .expect("uncharged");
    ws.edit_client_field(
        &client_id,
        ClientField::History,
        "Prior Burglary cases 2021 through 2024.",
    )
    .expect("history");
    ws.add_alert(&client_id, "Habitual eligible")
        .expect("alert");
    ws.add_alert(&client_id, "Immigration").expect("alert");

    // One block per cause.
    ws.edit_matter_field(&felony, MatterField::Bond, "$10k")
        .expect("bond");
    ws.open_custody_period(&felony, "2026-08-18", Some("2026-10-05"))
        .expect("credit");
    ws.edit_matter_field(
        &felony,
        MatterField::FactsSummary,
        "August 5, 2026. PC is report of burglary by Rabbit. Officers respond and find Deft in \
         home. Deft claims his name is Piglet and he owned home. Officers find broken window.",
    )
    .expect("facts");
    ws.edit_matter_field(&misdemeanor, MatterField::Bond, "NA")
        .expect("bond");
    ws.edit_matter_field(
        &misdemeanor,
        MatterField::FactsSummary,
        "July 08, 2026. FLOCK alert. License comes back as suspended. Car towed (inventory \
         search). Summons.",
    )
    .expect("facts");

    // The log, typed out of order the way a week of notes gets caught up.
    let today = "2026-11-28";
    for line in [
        "9/3/2026 APT: Met with client at jail. Reviewed discovery and discussed the offer.",
        "8/18/2026 IH: Client appeared by video from jail. Bond continued.",
        "8/25/2026 COURT: Appeared with client. Court continued matter.",
        "9/10/2026 PTC: Appeared with client. Defense requested continuance. Matter continued.",
        "9/17/2026 Emailed DPA Robbins. Asked that plea be reduced to Probation only. Agreed.",
        "9/17/2026 APT: Advised client that subpoena would not require production of vegetables.",
        "9/21/2026 COURT: Client entered plea of guilty. Sentencing set for 10/5/2026.",
        "10/5/2026 Court: Appeared with client. Pled.",
    ] {
        let parsed = parse_log_line(line, today);
        ws.log_entry(&LogDraft {
            client_id: client_id.clone(),
            matter_id: None,
            // The one line with no code is the one a person picks a kind for.
            kind: parsed.kind.unwrap_or(NoteKind::Prosecutor),
            occurred_on: parsed.occurred_on,
            body: parsed.body,
        })
        .expect("log line");
    }
    ws.set_coverage_note(
        &client_id,
        "Plea entered 9/21; sentencing 10/5. Probation only.",
    )
    .expect("coverage note");

    let sheet = ws.client_sheet(&client_id).expect("client sheet");
    assert_eq!(sheet.matters.len(), 2);
    let block = |id: &str| {
        sheet
            .matters
            .iter()
            .find(|block| block.matter.id == id)
            .expect("matter block")
    };
    assert_eq!(
        block(&felony).credit.as_deref(),
        Some("2026-08-18 to 2026-10-05 [49 actual]")
    );
    assert_eq!(block(&misdemeanor).credit, None);
    assert_eq!(block(&felony).evidence, SheetEvidence::NotLinked);
    for id in [&felony, &misdemeanor] {
        assert_eq!(
            block(id).matter.last_contact_on.as_deref(),
            Some("2026-09-17"),
            "the two jail visits are the contact; nothing else was clicked"
        );
    }

    let dates: Vec<&str> = sheet.log.iter().map(|entry| entry.date.as_str()).collect();
    assert_eq!(
        dates,
        [
            "2026-10-05",
            "2026-09-21",
            "2026-09-17",
            "2026-09-17",
            "2026-09-10",
            "2026-09-03",
            "2026-08-25",
            "2026-08-18"
        ],
        "newest first, by the day it happened"
    );
    let labels: Vec<&str> = sheet.log.iter().map(|entry| entry.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "COURT", "COURT", "STATE", "CLIENT", "COURT", "CLIENT", "COURT", "COURT"
        ]
    );

    let html = ws.client_sheet_html(&client_id).expect("printable sheet");
    for expected in [
        "Attorney Work Product",
        "30C01-2608-F5-653",
        "30C01-2607-CM-345",
        "Uncharged: Trespassing",
        "Alerts: Habitual eligible; Immigration",
        "Contact: 867-5309",
        "Plea entered 9/21; sentencing 10/5. Probation only.",
        "(Burglary-F5)",
        "$10k",
        "[49 actual]",
        "inventory search",
        "no discovery case linked",
        "production of vegetables",
    ] {
        assert!(html.contains(expected), "the sheet is missing {expected:?}");
    }
    let first = html.find("2026-08-18</td>").expect("the first hearing");
    let last = html.find("2026-10-05</td>").expect("the last hearing");
    assert!(first < last, "the printed log reads forward, oldest first");
}

#[test]
fn citing_a_passage_checks_the_linked_case_and_is_not_review() {
    let mut ws = workspace_with_user();
    ws.seed(DemoFixture::HitAndRun)
        .expect("seed the kernel case");
    ws.create_client(&ClientDraft {
        display_name: "Dana Rivera".to_owned(),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();
    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Rivera".to_owned(),
        court_number: Some("26-CR-0001".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::Out,
        offer_state: OfferState::None,
        charge_summary: None,
        evidence: EvidenceLink::Existing(CaseId("case-hit-run-001".to_owned())),
    })
    .expect("open matter");
    let matter_id = ws.office_matters().expect("matters")[0].0.clone();

    let passage = NodeRef::new(NodeKind::Content, "hr-content-video-plate");
    let review_queue = |ws: &Workspace| ws.search_hits("plate", 20).expect("search the case");
    let before = review_queue(&ws);
    assert!(
        before.iter().any(|hit| hit.id == passage.id),
        "the passage is in the case: {before:#?}"
    );
    ws.cite_passage(&matter_id, &passage).expect("cite");
    assert_eq!(
        review_queue(&ws),
        before,
        "citing a passage decides nothing about it"
    );
    assert!(
        ws.cite_passage(
            &matter_id,
            &NodeRef::new(NodeKind::Content, "content-from-somewhere-else")
        )
        .is_err(),
        "a passage the linked case does not hold is refused at the door"
    );
    assert!(
        ws.cite_passage(
            &matter_id,
            &NodeRef::new(NodeKind::Proposition, "hr-prop-1")
        )
        .is_err(),
        "only a passage or an original has one place to point at"
    );

    let sheet = ws.client_sheet(&client_id).expect("client sheet");
    let block = &sheet.matters[0];
    assert_eq!(block.citations.len(), 1);
    assert!(
        matches!(
            block.citations[0].state,
            SheetCitationState::Resolved { .. }
        ),
        "the citation resolves: {:#?}",
        block.citations[0]
    );
    let html = ws.client_sheet_html(&client_id).expect("printable sheet");
    assert!(
        html.contains(&gideon_escape(&block.citations[0].line())),
        "{html}"
    );
}

/// The escaping the printable sheet applies, for comparing against its output.
fn gideon_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[test]
fn global_plea_outcome_resolves_one_matter_while_continuing_another() {
    let mut ws = workspace_with_user();
    ws.create_client(&ClientDraft {
        display_name: "Elena Morales".to_owned(),
        date_of_birth: Some("1991-03-14".to_owned()),
        preferred_language: Some("Spanish".to_owned()),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();

    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Morales (Count A)".to_owned(),
        court_number: Some("CR-26-1001".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::InCustody,
        offer_state: OfferState::None,
        charge_summary: Some("Assault M1".to_owned()),
        evidence: EvidenceLink::None,
    })
    .expect("m1");
    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Morales (Count B)".to_owned(),
        court_number: Some("CR-26-1002".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::InCustody,
        offer_state: OfferState::None,
        charge_summary: Some("Trespass M2".to_owned()),
        evidence: EvidenceLink::None,
    })
    .expect("m2");
    let matters = ws.office_matters().expect("matters");
    let m1 = matters
        .iter()
        .find(|(_, label)| label.contains("Count A"))
        .expect("m1 id")
        .0
        .clone();
    let m2 = matters
        .iter()
        .find(|(_, label)| label.contains("Count B"))
        .expect("m2 id")
        .0
        .clone();

    ws.open_custody_period(&m1, "2026-11-10", None)
        .expect("open custody on m1");
    ws.schedule_setting(&SettingDraft {
        client_id: client_id.clone(),
        matter_ids: vec![m1.clone(), m2.clone()],
        date: "2026-11-23".to_owned(),
        time: Some("09:00".to_owned()),
        appearance_type: AppearanceType::Plea,
        court_id: None,
        judge: Some("Judge Lin".to_owned()),
        notes: None,
    })
    .expect("schedule shared plea setting");
    ws.set_docket_date("2026-11-23").expect("set date");
    let app_id = ws.court_detail_view(0).expect("detail").appearance_id;

    let res = ws
        .record_outcome_and_continue(&CourtOutcomeDraft {
            appearance_id: app_id,
            client_id: client_id.clone(),
            matter_ids: vec![m1.clone(), m2.clone()],
            per_matter: vec![
                gideon::gui::MatterOutcomeAction {
                    matter_id: m1.clone(),
                    override_note: None,
                    new_custody: Some(CustodyState::Out),
                    new_offer: Some(OfferState::Accepted),
                    offer_summary: Some("Time served".to_owned()),
                    continue_to_next_setting: false,
                    resolve: Some(office_core::MatterResolutionDraft {
                        status: office_core::MatterStatus::Closed,
                        disposed_on: "2026-11-23".to_owned(),
                        disposition_summary: Some("Guilty plea; time served".to_owned()),
                        judgment: None,
                        close_open_custody: true,
                        cancel_future_appearances: true,
                        deadlines: vec![office_core::ProposedDeadline {
                            id: None,
                            matter_id: m1.clone(),
                            description: "Notice of Appeal due".to_owned(),
                            due_date: "2026-12-23".to_owned(),
                            origin: office_core::DeadlineOrigin::Statutory,
                            author_user_id: String::new(),
                        }],
                        author_user_id: String::new(),
                    }),
                },
                gideon::gui::MatterOutcomeAction {
                    matter_id: m2.clone(),
                    override_note: Some("Severed for pretrial".to_owned()),
                    new_custody: Some(CustodyState::ReleasedOnBond),
                    new_offer: None,
                    offer_summary: None,
                    continue_to_next_setting: true,
                    resolve: None,
                },
            ],
            outcome: "Plea entered on CR-26-1001; CR-26-1002 continued".to_owned(),
            new_custody: None,
            new_offer: None,
            offer_summary: None,
            mark_contacted_today: true,
            note: None,
            next_date: Some("2026-12-15".to_owned()),
            next_time: Some("09:00".to_owned()),
            next_type: Some(AppearanceType::Pretrial),
            next_court_id: None,
            next_judge: Some("Judge Lin".to_owned()),
        })
        .expect("global plea outcome");

    assert_eq!(res.resolved_matters.len(), 1);
    assert!(res.resolved_matters[0].closed_custody_period);
    assert!(res.next_appearance_id.is_some());

    let p1 = ws.matter_workspace(&m1).expect("m1 profile");
    assert_eq!(p1.matter.status, "closed");
    assert_eq!(p1.matter.disposed_on.as_deref(), Some("2026-11-23"));
    assert_eq!(
        p1.matter.custody_periods[0].ended_on.as_deref(),
        Some("2026-11-23")
    );
    // Continued setting only covers m2, not resolved m1.
    let p2 = ws.matter_workspace(&m2).expect("m2 profile");
    assert_eq!(p2.matter.status, "open");
    assert!(p2.matter.settings.iter().any(|s| s.date == "2026-12-15"));
    assert!(!p1.matter.settings.iter().any(|s| s.date == "2026-12-15"));
}

#[test]
fn charges_can_be_amended_and_disposed_in_kernel_views() {
    let mut ws = workspace_with_user();
    ws.seed(DemoFixture::HitAndRun).expect("seed");
    let cases = ws.cases().to_vec();
    let idx = cases
        .iter()
        .position(|(id, _)| id.0 == "case-hit-run-001")
        .expect("hit and run case");
    ws.select_case(idx).expect("select case");

    let standing = ws.case_standing_data().expect("standing");
    let first_charge_id = standing.charges[0].id.clone();
    ws.dispose_charge(
        &first_charge_id,
        gideon::ChargePosture::Dismissed,
        Some("Nolle pros per plea agreement"),
        Some("46.2-896"),
        Some("M1"),
    )
    .expect("dispose charge");

    let updated = ws.case_standing_data().expect("updated");
    let disposed = updated
        .charges
        .iter()
        .find(|c| c.id == first_charge_id)
        .expect("find disposed charge");
    assert_eq!(disposed.posture, "dismissed");
    assert_eq!(
        disposed.disposition.as_deref(),
        Some("Nolle pros per plea agreement")
    );
    assert_eq!(disposed.citation.as_deref(), Some("46.2-896"));
    assert_eq!(disposed.grade.as_deref(), Some("M1"));
}

#[test]
fn case_context_isolation() {
    let mut ws = workspace_with_user();
    ws.create_client(&ClientDraft {
        display_name: "Miller, Jordan".to_owned(),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();

    // Matter A has a linked evidence case.
    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Miller (Linked)".to_owned(),
        court_number: Some("26-CR-1001".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::Out,
        offer_state: OfferState::None,
        charge_summary: None,
        evidence: EvidenceLink::OpenNewCase,
    })
    .expect("open matter A");

    // Matter B has NO linked evidence case.
    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Miller (Unlinked)".to_owned(),
        court_number: Some("26-CR-1002".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::Out,
        offer_state: OfferState::None,
        charge_summary: None,
        evidence: EvidenceLink::None,
    })
    .expect("open matter B");

    let matters = ws.office_matters_of_client(&client_id).expect("matters");
    let matter_a = matters
        .iter()
        .find(|(_, label)| label.contains("26-CR-1001"))
        .expect("matter A")
        .0
        .clone();
    let matter_b = matters
        .iter()
        .find(|(_, label)| label.contains("26-CR-1002"))
        .expect("matter B")
        .0
        .clone();
    let case_a = ws
        .matter_workspace(&matter_a)
        .expect("matter A workspace")
        .matter
        .evidence_case_id
        .expect("case A id");

    // Opening Matter A selects Case A.
    let ctx_a = ws.select_matter_context(&matter_a).expect("select A");
    assert_eq!(
        ctx_a.evidence_case_id.as_ref().map(|c| c.0.as_str()),
        Some(case_a.as_str())
    );
    assert_eq!(
        ws.active_case().map(|(c, _)| c.0.as_str()),
        Some(case_a.as_str())
    );

    // Switching to unlinked Matter B MUST clear active_case so Case A cannot leak.
    let ctx_b = ws.select_matter_context(&matter_b).expect("select B");
    assert_eq!(ctx_b.matter_id.as_deref(), Some(matter_b.as_str()));
    assert_eq!(ctx_b.evidence_case_id, None);
    assert_eq!(
        ws.active_case(),
        None,
        "switching to an unlinked matter must clear the previous matter's active_case"
    );

    // Even legacy select_matter() on an unlinked matter clears prior active_case.
    ws.select_matter(&matter_a).expect("re-select A");
    assert!(ws.active_case().is_some());
    assert!(ws.select_matter(&matter_b).is_err());
    assert_eq!(
        ws.active_case(),
        None,
        "failed select_matter must never leave the previous case selected"
    );

    // Creating & linking discovery on Matter B allocates a brand-new CaseId distinct from Case A.
    let case_b = ws
        .open_and_link_case_for_matter(&matter_b)
        .expect("link discovery on B");
    assert_ne!(case_b.0, case_a);
    assert_eq!(
        ws.active_case().map(|(c, _)| c.0.as_str()),
        Some(case_b.0.as_str())
    );
}

#[test]
fn cross_db_reconciliation_journal() {
    use office_core::{
        CountDispositionManner, ProposedCountDisposition, ProposedJudgment, SentenceConcurrency,
    };

    let mut ws = workspace_with_user();
    ws.create_client(&ClientDraft {
        display_name: "Wilson, Alex".to_owned(),
        ..ClientDraft::default()
    })
    .expect("create client");
    let client_id = ws.office_clients().expect("clients")[0].0.clone();

    ws.open_matter(&MatterDraft {
        client_id: client_id.clone(),
        caption: "State v. Wilson".to_owned(),
        court_number: Some("26-CR-2001".to_owned()),
        court_id: None,
        status: MatterStatus::Open,
        custody_state: CustodyState::Out,
        offer_state: OfferState::None,
        charge_summary: None,
        evidence: EvidenceLink::OpenNewCase,
    })
    .expect("open matter with new case");
    let matter_id = ws
        .office_matters_of_client(&client_id)
        .expect("matters")[0]
        .0
        .clone();

    // Journaled matter+case creation should finish with zero unresolved ops.
    assert!(
        ws.unresolved_cross_db_operations()
            .expect("unresolved ops")
            .is_empty()
    );

    // Recording a judgment naming a charge that does not yet exist in evidence.sqlite
    // MUST NOT silently discard the failure: it errors and persists a failed journal op.
    let missing_charge_id = "charge-delayed-sync-001".to_owned();
    let judgment = ProposedJudgment {
        id: None,
        matter_id: matter_id.clone(),
        entered_on: "2026-12-01".to_owned(),
        summary: Some("Dismissed on motion".to_owned()),
        incarceration_imposed: None,
        incarceration_suspended: None,
        sentence_concurrency: SentenceConcurrency::NotApplicable,
        concurrent_with_matter_id: None,
        credit_granted_days: None,
        supervision_term: None,
        supervision_ends_on: None,
        fines_and_costs: None,
        restitution: None,
        diversion_review_on: None,
        collateral_terms: None,
        appeal_rights_advised_on: None,
        appeal_client_election: None,
        appeal_advice_notes: None,
        counts: vec![ProposedCountDisposition {
            count_ordinal: 1,
            count_label: "Count 1 — Trespass".to_owned(),
            original_statute: Some("18.2-119".to_owned()),
            original_grade: Some("M1".to_owned()),
            amended_statute: Some("18.2-119".to_owned()),
            amended_grade: Some("M1".to_owned()),
            manner: CountDispositionManner::DismissedPreTrial,
            sentence_terms: Some("Dismissed on motion".to_owned()),
            notes: None,
            evidence_charge_id: Some(missing_charge_id.clone()),
        }],
        author_user_id: String::new(),
    };
    let err = ws
        .record_judgment(&judgment)
        .expect_err("syncing against missing evidence charge must surface error");
    assert!(
        err.to_string().contains("queued for retry"),
        "unexpected error: {err}"
    );
    let unresolved = ws.unresolved_cross_db_operations().expect("unresolved");
    assert_eq!(unresolved.len(), 1);
    assert_eq!(unresolved[0].kind, "sync_judgment_counts");
    assert_eq!(unresolved[0].status, "failed");

    // Once the charge exists in evidence.sqlite, reconciliation retries and clears the journal.
    ws.select_matter(&matter_id).expect("select matter");
    let charge_payload = serde_json::json!({
        "id": missing_charge_id,
        "label": "Trespass",
        "citation": "18.2-119",
        "posture": "charged",
        "grade": "M1",
        "elements": [{ "text": "Unlawful entry" }]
    })
    .to_string();
    ws.author_json(gideon::gui::AuthorKind::Charge, &charge_payload)
        .expect("author charge");

    let report = ws
        .reconcile_cross_db_operations()
        .expect("reconcile pending cross-db ops");
    assert_eq!(report.completed, 1);
    assert!(report.remaining_failures.is_empty());
    assert!(
        ws.unresolved_cross_db_operations()
            .expect("unresolved after reconcile")
            .is_empty()
    );
    let standing = ws.case_standing_data().expect("standing");
    let synced = standing
        .charges
        .iter()
        .find(|c| c.id == "charge-delayed-sync-001")
        .expect("synced charge");
    assert_eq!(synced.posture, "dismissed");
}
