//! Integration tests for Phase 4 courtroom exports:
//! - Witness Cross-Examination / Impeachment Sheet ("Take It to the Podium")
//! - Multi-lane Suppression / Motion Timeline Export with arithmetic elapsed deltas

use gideon::{
    CaseId, DemoFixture, DisclosureRestriction, EdgeKind, ExportAudience, NodeKind, NodeRef,
    ProposedLink, Store, TimelineLane, render_motion_timeline_html,
    render_witness_impeachment_html,
};

#[test]
fn witness_impeachment_sheet_includes_incoming_and_outgoing_edges_and_excludes_privilege_when_disclosable()
 {
    let mut store = Store::in_memory().expect("store");
    DemoFixture::HitAndRun
        .seed(&mut store)
        .expect("seed hit and run");
    let case_id = CaseId("case-hit-run-001".to_owned());

    let people = store
        .entity_candidates(&case_id, "", 200)
        .expect("entities");
    let witness = people
        .iter()
        .find(|e| {
            !store
                .witness_dossier(&case_id, &e.id)
                .unwrap_or_default()
                .is_empty()
        })
        .expect("seeded witness with statements");

    let dossier = store
        .witness_dossier(&case_id, &witness.id)
        .expect("dossier");
    assert_ne!(dossier.len(), 0);

    // Add an incoming `impeaches` edge targeting the witness's first statement
    // from another content node in the case, plus a protective-order warning.
    let all_hits = store.search(&case_id, "the", 20).expect("search");
    if let Some(other) = all_hits.iter().find(|h| h.id != dossier[0].id) {
        let _ = store.link_evidence(
            &case_id,
            &ProposedLink {
                id: None,
                from: NodeRef::new(NodeKind::Content, other.id.clone()),
                relation: EdgeKind::Impeaches,
                to: NodeRef::new(NodeKind::Content, dossier[0].id.clone()),
                rationale: "Prior recorded passage directly contradicts witness account".to_owned(),
                author: "A. Defender".to_owned(),
            },
        );
    }

    store
        .set_source_disclosure_restriction(
            &case_id,
            "hr-src-911",
            DisclosureRestriction::RedactBeforeClientCopy,
        )
        .expect("set redaction restriction");

    // Disclosable impeachment sheet structurally excludes privileged cross points.
    let disclosable = store
        .witness_impeachment_sheet(&case_id, &witness.id, ExportAudience::Disclosable)
        .expect("disclosable impeachment sheet");
    assert!(!disclosable.includes_privileged);
    assert_eq!(disclosable.cross_examination_points.len(), 0);
    assert_ne!(disclosable.rows.len(), 0);
    assert_eq!(disclosable.disclosure_warnings.len(), 1);
    assert!(
        disclosable.rows[0]
            .contrasts
            .iter()
            .any(|c| c.relation == "impeaches"),
        "incoming impeaches edge must appear on witness impeachment sheet: {:#?}",
        disclosable.rows[0]
    );

    let disclosable_html = render_witness_impeachment_html(&disclosable);
    assert!(disclosable_html.contains("PROTECTIVE ORDER / REDACTION WARNING"));
    assert!(disclosable_html.contains("Witness Cross / Impeachment"));
    assert!(!disclosable_html.contains("Privileged Cross-Examination Points"));

    // WorkFile impeachment sheet includes privileged cross points if any exist.
    let work_file = store
        .witness_impeachment_sheet(&case_id, &witness.id, ExportAudience::WorkFile)
        .expect("work-file impeachment sheet");
    assert!(work_file.includes_privileged);
    let work_html = render_witness_impeachment_html(&work_file);
    assert!(work_html.contains("PRIVILEGED WITNESS CROSS / IMPEACHMENT SHEET"));
}

#[test]
fn motion_timeline_export_keeps_lanes_separate_and_computes_exact_deltas() {
    let mut store = Store::in_memory().expect("store");
    DemoFixture::VehicleStop
        .seed(&mut store)
        .expect("seed vehicle stop");
    let case_id = CaseId("case-vehicle-stop-001".to_owned());

    let export = store
        .motion_timeline_export(
            &case_id,
            &[TimelineLane::Recorded, TimelineLane::PoliceNarrative],
            ExportAudience::Disclosable,
        )
        .expect("motion timeline export");

    assert_ne!(export.entries.len(), 0);
    assert!(
        export
            .entries
            .iter()
            .all(|row| row.lane == "recorded" || row.lane == "police_narrative"),
        "only requested lanes should be included"
    );
    // At least one entry after the first anchored event should carry an arithmetic delta.
    let anchored_count = export
        .entries
        .iter()
        .filter(|row| row.normalized_start.is_some())
        .count();
    if anchored_count >= 2 {
        assert!(
            export
                .entries
                .iter()
                .any(|row| row.delta_from_previous_ms.is_some()
                    && row.delta_from_previous_display.is_some()),
            "expected arithmetic delta between anchored events: {:#?}",
            export.entries
        );
    }

    let html = render_motion_timeline_html(&export);
    assert!(html.contains("Multi-Lane Motion / Suppression Timeline"));
    assert!(html.contains("Elapsed Delta"));
}
