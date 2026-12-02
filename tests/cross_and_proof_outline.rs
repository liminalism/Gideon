//! Integration tests for Pozner & Dodd Cross-Examination Sheets & Chapter Builder
//! (Track B) and Anderson Plain-Language Proof Outline & Rule 29 Readiness (Track D).

use std::collections::BTreeMap;

use gideon::{
    CaseId, ChargePosture, ContentKind, DemoFixture, EdgeKind, ElementAssessment, EntityKind,
    ExportAudience, ExtractionProvenance, InterpretationTarget, Materiality, NodeKind, NodeRef,
    NormalizedBatch, NormalizedContent, NormalizedSegment, NormalizedSource, PerceptionBasis,
    ProposedCase, ProposedCharge, ProposedCrossChapter, ProposedCrossLine, ProposedElement,
    ProposedElementMapping, ProposedEntity, ProposedInterpretation, ProposedLink,
    ProposedProposition, ReviewDecision, ReviewState, ReviewTarget, SourceKind, Store,
    TemporalRelation, render_cross_plan_html, render_proof_outline_html,
    render_witness_impeachment_html,
};

#[test]
fn cross_chapter_builder_edits_in_place_enforces_isolation_and_stays_out_of_disclosable_and_fts() {
    let mut store = Store::in_memory().expect("store");
    DemoFixture::HitAndRun
        .seed(&mut store)
        .expect("seed hit and run");
    let case_id = CaseId("case-hit-run-001".to_owned());

    // Open a second isolated case to test same-case triggers.
    let other_case = store
        .open_case(&ProposedCase {
            id: Some("case-other-iso".to_owned()),
            name: "State v. Other".to_owned(),
            reference: None,
            jurisdiction: None,
            production: None,
        })
        .expect("open other case");
    let other_witness = store
        .record_entity(
            &CaseId(other_case.id),
            &ProposedEntity {
                id: None,
                kind: EntityKind::Person,
                display_name: "Unrelated Witness".to_owned(),
                notes: None,
                is_client: false,
            },
        )
        .expect("other witness");

    let witness = store
        .entity_candidates(&case_id, "", 200)
        .expect("entities")
        .into_iter()
        .find(|e| e.kind == "person")
        .expect("seeded person");
    let hits = store.search(&case_id, "red", 10).expect("search");
    let anchor_id = hits.first().map(|h| h.id.clone()).expect("anchor passage");

    // Cross-case witness must be refused by SQL trigger.
    assert!(
        store
            .create_cross_chapter(
                &case_id,
                &ProposedCrossChapter {
                    witness_entity_id: other_witness.id,
                    title: "Cross-case leak".to_owned(),
                    goal: None,
                    author: "A. Defender".to_owned(),
                },
            )
            .is_err(),
        "same-case trigger must reject witness from another case"
    );

    let ch1 = store
        .create_cross_chapter(
            &case_id,
            &ProposedCrossChapter {
                witness_entity_id: witness.id.clone(),
                title: "Lighting & Observation Distance".to_owned(),
                goal: Some("Establish poor visibility at intersection".to_owned()),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("create ch1");
    let ch2 = store
        .create_cross_chapter(
            &case_id,
            &ProposedCrossChapter {
                witness_entity_id: witness.id.clone(),
                title: "Delay Before Calling 911".to_owned(),
                goal: None,
                author: "A. Defender".to_owned(),
            },
        )
        .expect("create ch2");

    // Framing line (content_id = None) + source-pinned line.
    let secret_tactic = "PRIVILEGED_PODIUM_TRAP_DO_NOT_DISCLOSE_8821";
    let l1 = store
        .add_cross_chapter_line(
            &case_id,
            &ch1,
            &ProposedCrossLine {
                leading_statement: "It was already dark outside when you looked out?".to_owned(),
                content_id: None,
                tactic_note: Some(secret_tactic.to_owned()),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("add framing line");
    let l2 = store
        .add_cross_chapter_line(
            &case_id,
            &ch1,
            &ProposedCrossLine {
                leading_statement: "You told dispatch the car looked red?".to_owned(),
                content_id: Some(anchor_id),
                tactic_note: Some("Loop back if witness hedges".to_owned()),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("add pinned line");

    // Reorder chapters and lines in place.
    store
        .reorder_cross_chapters(
            &case_id,
            &witness.id,
            &[ch2.clone(), ch1.clone()],
            "B. TrialLead",
        )
        .expect("reorder chapters");
    store
        .reorder_cross_chapter_lines(&case_id, &ch1, &[l2.clone(), l1.clone()], "B. TrialLead")
        .expect("reorder lines");
    store
        .update_cross_chapter_line(
            &case_id,
            &l1,
            &ProposedCrossLine {
                leading_statement: "No streetlights were on across that block?".to_owned(),
                content_id: None,
                tactic_note: Some(secret_tactic.to_owned()),
                author: "B. TrialLead".to_owned(),
            },
        )
        .expect("update line");

    let plan = store
        .cross_examination_plan(&case_id, &witness.id)
        .expect("cross plan");
    assert_eq!(plan.chapters.len(), 2);
    assert_eq!(plan.chapters[0].id, ch2);
    assert_eq!(plan.chapters[1].id, ch1);
    assert_eq!(plan.chapters[1].lines[0].id, l2);
    assert!(plan.chapters[1].lines[0].source.is_some());
    assert!(plan.chapters[1].lines[1].content_id.is_none());

    let html = render_cross_plan_html(&plan);
    assert!(html.contains("PRIVILEGED DEFENSE WORK PRODUCT"));
    assert!(html.contains("Lighting &amp; Observation Distance"));
    assert!(html.contains("Framing / setup question"));

    // Structural privilege isolation: never appears in FTS5 search or Disclosable case export.
    let fts_hits = store
        .search(&case_id, "PRIVILEGED_PODIUM_TRAP_DO_NOT_DISCLOSE_8821", 10)
        .expect("fts search");
    assert_eq!(fts_hits.len(), 0);
    let disclosable = store
        .export_case(&case_id, ExportAudience::Disclosable)
        .expect("disclosable export");
    let disclosable_json = serde_json::to_string(&disclosable).expect("serialize");
    assert!(!disclosable_json.contains(secret_tactic));

    // Deleting a line/chapter succeeds without touching underlying content.
    store
        .delete_cross_chapter_line(&case_id, &l1)
        .expect("delete line");
    store
        .delete_cross_chapter(&case_id, &ch2)
        .expect("delete chapter");
    let after = store
        .cross_examination_plan(&case_id, &witness.id)
        .expect("plan after delete");
    assert_eq!(after.chapters.len(), 1);
    assert_eq!(after.chapters[0].lines.len(), 1);
}

#[test]
fn proof_outline_surfaces_sole_lineage_secondhand_only_and_collapses_dismissed_charges() {
    let mut store = Store::in_memory().expect("store");
    let opened = store
        .open_case(&ProposedCase {
            id: Some("case-proof-001".to_owned()),
            name: "State v. Proof Outline".to_owned(),
            reference: Some("26-CR-555".to_owned()),
            jurisdiction: Some("WA".to_owned()),
            production: Some("Discovery 1".to_owned()),
        })
        .expect("open case");
    let case_id = CaseId(opened.id);

    // Import two echoing police reports where report B `reports` report A (so 2 citations -> 1 lineage).
    let hash_a = "a".repeat(64);
    let hash_b = "b".repeat(64);
    store
        .import_normalized(&NormalizedBatch {
            case_id: case_id.clone(),
            sources: vec![
                NormalizedSource {
                    id: "src-rep-a".to_owned(),
                    production_id: opened.production.id.clone(),
                    logical_name: "Officer_A_Report.pdf".to_owned(),
                    media_type: "application/pdf".to_owned(),
                    source_kind: SourceKind::Document,
                    temporal_relation: TemporalRelation::Unknown,
                    sha256: hash_a,
                    byte_length: 1200,
                    integrity_status: gideon::IntegrityStatus::Available,
                    disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                    segments: vec![NormalizedSegment {
                        id: "seg-a-1".to_owned(),
                        locator: "page 1, line 4".to_owned(),
                        page: Some(1),
                        start_ms: None,
                        end_ms: None,
                        bounding_box: None,
                        content: vec![NormalizedContent {
                            id: "cnt-a-1".to_owned(),
                            kind: ContentKind::DocumentAssertion,
                            text: "Dispatch told me the driver smelled of alcohol.".to_owned(),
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
                                extractor: "test".to_owned(),
                                version: "1".to_owned(),
                                machine_generated: false,
                                confidence: None,
                                review_state: ReviewState::Reviewed,
                            },
                        }],
                    }],
                },
                NormalizedSource {
                    id: "src-rep-b".to_owned(),
                    production_id: opened.production.id,
                    logical_name: "Sgt_B_Supplement.pdf".to_owned(),
                    media_type: "application/pdf".to_owned(),
                    source_kind: SourceKind::Document,
                    temporal_relation: TemporalRelation::Unknown,
                    sha256: hash_b,
                    byte_length: 900,
                    integrity_status: gideon::IntegrityStatus::Available,
                    disclosure_restriction: gideon::DisclosureRestriction::Unrestricted,
                    segments: vec![NormalizedSegment {
                        id: "seg-b-1".to_owned(),
                        locator: "page 2, line 1".to_owned(),
                        page: Some(2),
                        start_ms: None,
                        end_ms: None,
                        bounding_box: None,
                        content: vec![NormalizedContent {
                            id: "cnt-b-1".to_owned(),
                            kind: ContentKind::DocumentAssertion,
                            text: "Per Officer A's report, the driver smelled of alcohol."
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
                                extractor: "test".to_owned(),
                                version: "1".to_owned(),
                                machine_generated: false,
                                confidence: None,
                                review_state: ReviewState::Reviewed,
                            },
                        }],
                    }],
                },
            ],
            edges: Vec::new(),
        })
        .expect("import echoing reports");

    // Mark both passages as `told_by_person` (secondhand) via reviewed interpretations.
    for cid in ["cnt-a-1", "cnt-b-1"] {
        store
            .append_interpretation(
                &case_id,
                &ProposedInterpretation {
                    id: None,
                    target: InterpretationTarget::Content { id: cid.to_owned() },
                    char_start: None,
                    char_end: None,
                    content_form: None,
                    perception_basis: Some(PerceptionBasis::ToldByPerson),
                    temporal_stance: None,
                    speaker_entity_id: None,
                    attributed_entity_id: None,
                    reporting_parent_interpretation_id: None,
                    content_created_at: None,
                    asserted_start: None,
                    asserted_end: None,
                    normalized_start: None,
                    normalized_end: None,
                    time_alignment_basis: None,
                    location_text: None,
                    location_entity_id: None,
                    materiality: Materiality::Material,
                    field_provenance: BTreeMap::new(),
                    basis: Some("Both repeat secondhand report".to_owned()),
                    review_state: ReviewState::Reviewed,
                    created_by: "A. Defender".to_owned(),
                    supersedes_interpretation_id: None,
                },
            )
            .expect("record interpretation");
    }

    // Link cnt-b-1 --reports--> cnt-a-1 and review the dependency edge so lineage collapses to 1.
    let rep_edge = store
        .link_evidence(
            &case_id,
            &ProposedLink {
                id: None,
                from: NodeRef::new(NodeKind::Content, "cnt-b-1".to_owned()),
                relation: EdgeKind::Reports,
                to: NodeRef::new(NodeKind::Content, "cnt-a-1".to_owned()),
                rationale: "Supplement merely repeats Officer A's report".to_owned(),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("link reports");
    store
        .apply_review(
            &case_id,
            &ReviewDecision {
                target: ReviewTarget::Edge,
                target_id: rep_edge.id,
                to_state: ReviewState::Reviewed,
                actor: "A. Defender".to_owned(),
                basis: Some("Verified dependency".to_owned()),
                verified_against_locator: None,
            },
        )
        .expect("review reports edge");

    // Author one active charge (2 elements: one sole-lineage/secondhand, one unsupported)
    // and one dismissed charge.
    let active = store
        .record_charge(
            &case_id,
            &ProposedCharge {
                id: None,
                label: "DUI".to_owned(),
                citation: Some("RCW 46.61.502".to_owned()),
                grade: Some("GM".to_owned()),
                posture: ChargePosture::Charged,
                elements: vec![
                    ProposedElement {
                        id: None,
                        text: "Drove while under the influence".to_owned(),
                    },
                    ProposedElement {
                        id: None,
                        text: "Driving occurred within venue".to_owned(),
                    },
                ],
            },
        )
        .expect("author active charge");

    let dismissed = store
        .record_charge(
            &case_id,
            &ProposedCharge {
                id: None,
                label: "Reckless Driving".to_owned(),
                citation: Some("RCW 46.61.500".to_owned()),
                grade: Some("GM".to_owned()),
                posture: ChargePosture::Charged,
                elements: vec![ProposedElement {
                    id: None,
                    text: "Willful or wanton disregard".to_owned(),
                }],
            },
        )
        .expect("author dismissed charge");
    store
        .dispose_charge(
            &case_id,
            &dismissed.id,
            ChargePosture::Dismissed,
            Some("Dismissed on defense motion"),
            None,
            None,
        )
        .expect("dispose charge");

    let prop = store
        .author_proposition(
            &case_id,
            &ProposedProposition {
                id: None,
                text: "Driver was impaired by alcohol".to_owned(),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("author prop");
    for cid in ["cnt-a-1", "cnt-b-1"] {
        store
            .link_evidence(
                &case_id,
                &ProposedLink {
                    id: None,
                    from: NodeRef::new(NodeKind::Content, cid.to_owned()),
                    relation: EdgeKind::Supports,
                    to: NodeRef::new(NodeKind::Proposition, prop.id.clone()),
                    rationale: "Prosecution relies on report text".to_owned(),
                    author: "A. Defender".to_owned(),
                },
            )
            .expect("link content to prop");
    }
    store
        .map_element(
            &case_id,
            &ProposedElementMapping {
                id: None,
                element_id: active.elements[0].id.clone(),
                proposition_id: prop.id,
                assessment: ElementAssessment::Supports,
                notes: Some("Mapped to impairment element".to_owned()),
                author: "A. Defender".to_owned(),
            },
        )
        .expect("map prop to element");

    let outline = store
        .proof_outline(&case_id, ExportAudience::Disclosable)
        .expect("proof outline");
    assert_eq!(outline.active_charges.len(), 1);
    assert_eq!(outline.dismissed_charges.len(), 1);
    assert_eq!(
        outline.dismissed_charges[0].disposition.as_deref(),
        Some("Dismissed on defense motion")
    );

    let elem1 = &outline.active_charges[0].elements[0];
    assert_eq!(elem1.supporting_citation_count, 2);
    assert_eq!(elem1.supporting_original_files, 2);
    assert_eq!(elem1.supporting_independent_lineages, 1);
    assert!(elem1.flags.sole_reporting_lineage);
    assert!(elem1.flags.secondhand_only);
    assert_eq!(elem1.flags.unverified_supporting_locators, 2);
    assert!(!elem1.flags.no_mapped_support);

    let elem2 = &outline.active_charges[0].elements[1];
    assert!(elem2.flags.no_mapped_support);

    let html = render_proof_outline_html(&outline);
    assert!(html.contains("SOLE LINEAGE: 2 citations collapse to 1 independent lineage"));
    assert!(html.contains("SECONDHAND / INFERRED ONLY"));
    assert!(html.contains("RULE 29: NO MAPPED PROSECUTION SUPPORT"));
    assert!(html.contains("Dismissed / Disposed Charges"));
    assert!(!html.contains("Wigmore"));
}

#[test]
fn witness_impeachment_sheet_reads_interpretations_contested_chapters_and_rule17_warnings() {
    let mut store = Store::in_memory().expect("store");
    DemoFixture::HitAndRun
        .seed(&mut store)
        .expect("seed hit and run");
    let case_id = CaseId("case-hit-run-001".to_owned());

    let witness = store
        .entity_candidates(&case_id, "", 200)
        .expect("entities")
        .into_iter()
        .find(|e| {
            !store
                .witness_dossier(&case_id, &e.id)
                .unwrap_or_default()
                .is_empty()
        })
        .expect("witness with statements");

    let sheet = store
        .witness_impeachment_sheet(&case_id, &witness.id, ExportAudience::WorkFile)
        .expect("impeachment sheet");
    assert_ne!(sheet.rows.len(), 0);
    let html = render_witness_impeachment_html(&sheet);
    assert!(html.contains("All Prior Statements &amp; Direct Impeachment Pinpoints"));
    if sheet.unverified_citations > 0 {
        assert!(html.contains("RULE 17 CHECK WARNING"));
        assert!(html.contains("UNVERIFIED — CHECK ORIGINAL"));
    }
}
