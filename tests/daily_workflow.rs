//! Integration tests for the daily-driver public defender workspace flows.

use std::fs;
use std::path::Path;

use evidence_intake::gui::{
    ClientDraft, CourtOutcomeDraft, EvidenceLink, MatterDraft, NoteDraft, SettingDraft, Workspace,
};
use evidence_intake::{
    AdvocacyKind, DemoFixture, DropModality, EdgeKind, ElementAssessment, ExportAudience, NodeKind,
    NodeRef, ReviewState,
};
use office_core::{
    AppearanceType, CustodyState, DeadlineOrigin, MatterStatus, NoteScope, OfferState,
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
    fs::write(drop_dir.join("notes.txt"), b"ignored non-media").expect("write txt");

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
    assert_eq!(outcome.files.len(), 2);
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
    ws.record_office_deadline(&evidence_intake::gui::DeadlineDraft {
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
    let image = evidence_intake::gui::liminal::pdf_viewer::render_pdf_page(&session, 0, 480)
        .expect("render page");
    assert_eq!(image.width(), 480);
    assert!(image.height() > 500);
}
