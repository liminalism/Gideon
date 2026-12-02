//! Integration tests for office charge templates, Amsterdam stage checklists,
//! holistic `@mention` triage, and appellate handoff metadata.

use office_core::{
    CHARGE_TEMPLATE_PACK_SCHEMA, CHECKLIST_PACK_SCHEMA, ChargeTemplatePack, ChecklistItemStatus,
    ChecklistStageEntry, ChecklistStageItemEntry, ChecklistStagePack, MatterLinkRelation,
    MentionTag, OfficeStore, ProposedChecklistItem, ProposedClient, ProposedMatter, ProposedNote,
    ProposedUser,
};

fn seed_user_and_matter(store: &mut OfficeStore) -> (String, String, String) {
    let user = store
        .create_user(&ProposedUser {
            id: None,
            display_name: "A. Defender".to_owned(),
            role: "attorney".to_owned(),
            email: None,
        })
        .expect("create user");
    let client = store
        .create_client(&ProposedClient {
            id: None,
            display_name: "Jordan Ellis".to_owned(),
            date_of_birth: Some("1991-06-15".to_owned()),
            sex: None,
            preferred_language: Some("Spanish".to_owned()),
            notes: None,
            aliases: Vec::new(),
            contacts: Vec::new(),
            author_user_id: user.clone(),
        })
        .expect("create client");
    let matter = store
        .open_matter(&ProposedMatter {
            id: None,
            client_id: client.id.clone(),
            caption: "State v. Ellis".to_owned(),
            court_number: Some("26-CR-104".to_owned()),
            court_id: None,
            status: None,
            custody_state: None,
            offer_state: None,
            offer_summary: None,
            charge_summary: Some("DUI".to_owned()),
            opened_on: Some("2026-11-01".to_owned()),
            last_contact_on: None,
            evidence_case_id: Some("case-ellis-001".to_owned()),
            author_user_id: user.clone(),
        })
        .expect("open matter");
    (user, client.id, matter)
}

#[test]
fn charge_templates_start_empty_and_round_trip_v1_json_pack() {
    let mut store = OfficeStore::in_memory().expect("office store");
    let (user, _, _) = seed_user_and_matter(&mut store);

    assert!(
        store
            .list_charge_templates(None)
            .expect("list empty")
            .is_empty(),
        "real offices must start with an empty charge template library"
    );

    let pack: ChargeTemplatePack =
        serde_json::from_str(include_str!("../../examples/wa-sample-charge-pack.json"))
            .expect("parse sample charge pack");
    assert_eq!(pack.schema, CHARGE_TEMPLATE_PACK_SCHEMA);

    let imported = store
        .import_charge_template_pack(&pack, &user)
        .expect("import pack");
    assert_eq!(imported, 2);

    let wa_templates = store
        .list_charge_templates(Some("wa"))
        .expect("list WA templates");
    assert_eq!(wa_templates.len(), 2);
    assert_eq!(wa_templates[0].elements.len(), 3);
    assert_eq!(
        wa_templates[0].pattern_instruction_ref.as_deref(),
        Some("WPIC 92.02")
    );

    let exported = store
        .export_charge_template_pack(Some("WA"), "WA Export")
        .expect("export pack");
    assert_eq!(exported.schema, CHARGE_TEMPLATE_PACK_SCHEMA);
    assert_eq!(exported.templates.len(), 2);
    assert_eq!(exported.templates[0].elements.len(), 3);

    // Re-importing the same pack updates in place without duplicating.
    let reimported = store
        .import_charge_template_pack(&exported, &user)
        .expect("reimport pack");
    assert_eq!(reimported, 2);
    assert_eq!(
        store
            .list_charge_templates(Some("WA"))
            .expect("list after reimport")
            .len(),
        2
    );
}

#[test]
fn amsterdam_checklists_are_customizable_opt_in_and_never_scored() {
    let mut store = OfficeStore::in_memory().expect("office store");
    let (user, _, matter) = seed_user_and_matter(&mut store);

    // Seed default Amsterdam/NLADA stages, then customize via JSON pack.
    let seeded = store
        .seed_default_checklist_templates(&user)
        .expect("seed default checklists");
    assert!(seeded >= 20);
    assert_eq!(
        store
            .seed_default_checklist_templates(&user)
            .expect("second seed is idempotent"),
        0
    );

    let custom_pack = ChecklistStagePack {
        schema: CHECKLIST_PACK_SCHEMA.to_owned(),
        pack_name: "County PD Custom Pretrial".to_owned(),
        stages: vec![ChecklistStageEntry {
            stage_key: "local_arraignment".to_owned(),
            stage_label: "Local Lockup & Bail".to_owned(),
            items: vec![
                ChecklistStageItemEntry {
                    label: "Confirm county pretrial services risk interview waiver".to_owned(),
                    suggested_mention: Some(MentionTag::SocialWork),
                },
                ChecklistStageItemEntry {
                    label: "Verify immigration detainer status".to_owned(),
                    suggested_mention: Some(MentionTag::Immigration),
                },
            ],
        }],
    };
    assert_eq!(
        store
            .import_checklist_template_pack(&custom_pack, &user)
            .expect("import custom checklist pack"),
        2
    );

    // Matters start with zero checklist items until counsel opts in.
    assert_eq!(
        store
            .matter_checklist(&matter)
            .expect("empty checklist")
            .len(),
        0
    );

    let added = store
        .apply_checklist_stage_to_matter(&matter, "local_arraignment", &user)
        .expect("apply stage");
    assert_eq!(added, 2);
    assert_eq!(
        store
            .apply_checklist_stage_to_matter(&matter, "local_arraignment", &user)
            .expect("re-applying stage is idempotent"),
        0
    );

    let items = store.matter_checklist(&matter).expect("matter checklist");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].status, "open");

    store
        .set_checklist_item_status(
            &items[0].id,
            ChecklistItemStatus::Done,
            Some("Verified at initial jail visit"),
            &user,
        )
        .expect("mark done");
    store
        .set_checklist_item_status(
            &items[1].id,
            ChecklistItemStatus::NotApplicable,
            None,
            &user,
        )
        .expect("mark N/A");

    let custom_id = store
        .add_checklist_item(&ProposedChecklistItem {
            matter_id: matter.clone(),
            stage_key: "local_arraignment".to_owned(),
            stage_label: "Local Lockup & Bail".to_owned(),
            label: "Request 911 CAD preservation letter".to_owned(),
            status: ChecklistItemStatus::Open,
            note: None,
            suggested_mention: Some(MentionTag::Investigator),
            actor_user_id: user.clone(),
            updated_on: None,
        })
        .expect("add custom item");

    let updated = store.matter_checklist(&matter).expect("updated checklist");
    assert_eq!(updated.len(), 3);
    assert_eq!(updated[0].status, "done");
    assert_eq!(
        updated[0].note.as_deref(),
        Some("Verified at initial jail visit")
    );
    assert_eq!(updated[1].status, "not_applicable");
    assert_eq!(updated[2].id, custom_id);
}

#[test]
fn mention_triage_and_appellate_handoff_metadata_work() {
    let mut store = OfficeStore::in_memory().expect("office store");
    let (user, client, matter) = seed_user_and_matter(&mut store);

    let v1 = store
        .write_note(&ProposedNote {
            id: None,
            client_id: None,
            matter_id: Some(matter.clone()),
            appearance_id: None,
            body: "Need @immigration consult before plea and @investigator for CCTV.".to_owned(),
            kind: None,
            occurred_on: Some("2026-11-05".to_owned()),
            author_user_id: user.clone(),
        })
        .expect("write note");
    let _v2 = store
        .revise_note(
            &v1.id,
            &ProposedNote {
                id: None,
                client_id: None,
                matter_id: Some(matter.clone()),
                appearance_id: None,
                body: "Updated: @immigration screening still open; CCTV received.".to_owned(),
                kind: None,
                occurred_on: Some("2026-11-05".to_owned()),
                author_user_id: user.clone(),
            },
        )
        .expect("revise note");

    // Only current version's mentions appear in triage (the superseded @investigator disappears).
    let imm = store
        .open_mention_triage(Some(MentionTag::Immigration), true)
        .expect("immigration triage");
    assert_eq!(imm.len(), 1);
    assert_eq!(imm[0].client_id, client);
    assert_eq!(imm[0].matter_id.as_deref(), Some(matter.as_str()));

    let inv = store
        .open_mention_triage(Some(MentionTag::Investigator), true)
        .expect("investigator triage");
    assert!(inv.is_empty(), "superseded @investigator must not appear");

    // Appellate handoff metadata on matter_links.
    let appeal_matter = store
        .open_matter(&ProposedMatter {
            id: None,
            client_id: client,
            caption: "State v. Ellis (Direct Appeal)".to_owned(),
            court_number: Some("26-AP-009".to_owned()),
            court_id: None,
            status: None,
            custody_state: None,
            offer_state: None,
            offer_summary: None,
            charge_summary: Some("Direct Appeal".to_owned()),
            opened_on: Some("2026-12-01".to_owned()),
            last_contact_on: None,
            evidence_case_id: None,
            author_user_id: user,
        })
        .expect("open appeal matter");

    store
        .link_matters_with_appellate_details(
            &appeal_matter,
            &matter,
            MatterLinkRelation::AppealOf,
            Some("COA-26-8812"),
            Some("2026-12-02"),
        )
        .expect("link appeal");

    let profile = store
        .matter_profile(&appeal_matter)
        .expect("appeal profile");
    assert_eq!(profile.related.len(), 1);
    assert_eq!(
        profile.related[0].appellate_court_number.as_deref(),
        Some("COA-26-8812")
    );
    assert_eq!(
        profile.related[0].record_transmitted_on.as_deref(),
        Some("2026-12-02")
    );
}
