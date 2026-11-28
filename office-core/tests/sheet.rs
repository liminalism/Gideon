//! The client sheet: flags, bond and credit, and one dated case log.
//!
//! The model is a working public defender's own file — one page per client,
//! a block per cause number, one log across all of them. These tests enter
//! that page through the store and assert what it reads back.

use office_core::{
    ALERT_SUGGESTIONS, AppearanceType, CivilDate, ClientField, MatterField, NoteKind, OfficeStore,
    ProposedAppearance, ProposedClient, ProposedMatter, ProposedNote,
};

/// A client with a felony and a misdemeanor, as on the page this models.
struct Sheet {
    store: OfficeStore,
    author: String,
    client: String,
    felony: String,
    misdemeanor: String,
}

fn sheet() -> Sheet {
    let mut store = OfficeStore::in_memory().expect("in-memory store");
    let author = store.user_named("A. Reyes", "attorney").expect("user");
    let client = store
        .create_client(&ProposedClient {
            id: Some("client-pooh".to_owned()),
            display_name: "Pooh, Winnie".to_owned(),
            date_of_birth: None,
            sex: None,
            preferred_language: None,
            notes: None,
            aliases: Vec::new(),
            contacts: Vec::new(),
            author_user_id: author.clone(),
        })
        .expect("client")
        .id;
    let matter = |store: &OfficeStore, id: &str, number: &str, charges: &str| {
        store
            .open_matter(&ProposedMatter {
                id: Some(id.to_owned()),
                client_id: "client-pooh".to_owned(),
                caption: format!("State v. Pooh ({charges})"),
                court_number: Some(number.to_owned()),
                court_id: None,
                status: None,
                custody_state: None,
                offer_state: None,
                offer_summary: None,
                charge_summary: Some(charges.to_owned()),
                opened_on: None,
                last_contact_on: None,
                evidence_case_id: None,
                author_user_id: author.clone(),
            })
            .expect("matter")
    };
    let felony = matter(&store, "matter-f5", "30C01-2608-F5-653", "Burglary-F5");
    let misdemeanor = matter(&store, "matter-cm", "30C01-2607-CM-345", "DWS-A");
    Sheet {
        store,
        author,
        client,
        felony,
        misdemeanor,
    }
}

impl Sheet {
    fn log(&mut self, kind: NoteKind, on: &str, body: &str) -> String {
        self.store
            .write_note(&ProposedNote {
                id: None,
                client_id: Some(self.client.clone()),
                matter_id: None,
                appearance_id: None,
                body: body.to_owned(),
                kind: Some(kind),
                occurred_on: Some(on.to_owned()),
                author_user_id: self.author.clone(),
            })
            .expect("log entry")
            .id
    }

    fn setting(&mut self, on: &str, kind: AppearanceType) -> String {
        self.store
            .schedule_appearance(&ProposedAppearance {
                id: None,
                client_id: self.client.clone(),
                matter_ids: vec![self.felony.clone(), self.misdemeanor.clone()],
                court_id: None,
                judge_id: None,
                appearance_date: on.to_owned(),
                appearance_time: None,
                appearance_type: kind,
                notes: None,
                author_user_id: self.author.clone(),
            })
            .expect("setting")
    }

    fn last_contact(&self, matter: &str) -> Option<String> {
        self.store
            .matter_profile(matter)
            .expect("matter")
            .last_contact_on
    }
}

#[test]
fn the_log_is_ordered_by_when_it_happened_not_when_it_was_typed() {
    let mut sheet = sheet();
    // Typed in this order, a week late and out of sequence.
    sheet.log(
        NoteKind::Prosecutor,
        "2026-09-17",
        "Emailed DPA. Asked for probation only.",
    );
    sheet.log(NoteKind::Client, "2026-09-03", "Met with client at jail.");
    sheet.log(NoteKind::Memo, "2026-09-10", "Reviewed discovery.");

    let log = sheet.store.client_log(&sheet.client).expect("log");
    let dates: Vec<&str> = log.iter().map(|entry| entry.date.as_str()).collect();
    assert_eq!(dates, ["2026-09-17", "2026-09-10", "2026-09-03"]);
    let labels: Vec<&str> = log.iter().map(|entry| entry.label.as_str()).collect();
    assert_eq!(labels, ["STATE", "MEMO", "CLIENT"]);

    let written = log[2].note.as_ref().expect("a written line keeps its note");
    assert_eq!(written.occurred_on.as_deref(), Some("2026-09-03"));
    assert_ne!(
        &written.created_at[..10],
        "2026-09-03",
        "when it was written is kept beside when it happened, not replaced by it"
    );
}

#[test]
fn what_happened_in_court_is_written_once_and_read_in_the_log() {
    let mut sheet = sheet();
    let hearing = sheet.setting("2026-08-25", AppearanceType::Pretrial);
    sheet
        .store
        .record_appearance_outcome(&hearing, "Continued for discovery review.")
        .expect("outcome");
    // A setting nobody has recorded an outcome on is not a log line yet.
    sheet.setting("2026-10-05", AppearanceType::Sentencing);

    let log = sheet.store.client_log(&sheet.client).expect("log");
    assert_eq!(log.len(), 1, "{log:#?}");
    let line = &log[0];
    assert_eq!(line.label, "PRETRIAL");
    assert_eq!(line.kind, "court");
    assert_eq!(line.body, "Continued for discovery review.");
    assert_eq!(line.setting_id.as_deref(), Some(hearing.as_str()));
    assert!(line.note.is_none(), "derived from the setting, not a copy");
    assert_eq!(
        line.matters,
        ["30C01-2607-CM-345", "30C01-2608-F5-653"],
        "one line for the one setting, naming both causes it covered"
    );
}

#[test]
fn a_note_on_a_setting_is_dated_the_day_of_the_setting() {
    let mut sheet = sheet();
    let hearing = sheet.setting("2026-08-18", AppearanceType::Arraignment);
    sheet
        .store
        .write_note(&ProposedNote {
            id: None,
            client_id: None,
            matter_id: None,
            appearance_id: Some(hearing),
            body: "Client appeared by video from jail.".to_owned(),
            kind: None,
            occurred_on: None,
            author_user_id: sheet.author.clone(),
        })
        .expect("setting note");

    let log = sheet.store.client_log(&sheet.client).expect("log");
    assert_eq!(log[0].date, "2026-08-18");
    assert_eq!(log[0].label, "ARRAIGNMENT");
    assert_eq!(log[0].kind, "court");
}

#[test]
fn a_client_meeting_raises_last_contact_and_never_lowers_it() {
    let mut sheet = sheet();
    assert_eq!(sheet.last_contact(&sheet.felony), None);

    sheet.log(NoteKind::Client, "2026-09-17", "Discussed the offer.");
    assert_eq!(
        sheet.last_contact(&sheet.felony).as_deref(),
        Some("2026-09-17")
    );
    assert_eq!(
        sheet.last_contact(&sheet.misdemeanor).as_deref(),
        Some("2026-09-17"),
        "a meeting with the person is contact on every open cause"
    );

    // An earlier meeting logged afterwards does not undo the newer one.
    sheet.log(NoteKind::Client, "2026-09-03", "First jail visit.");
    assert_eq!(
        sheet.last_contact(&sheet.felony).as_deref(),
        Some("2026-09-17")
    );

    // Dealing with the State is not talking to the client.
    sheet.log(NoteKind::Prosecutor, "2026-09-20", "Offer confirmed.");
    assert_eq!(
        sheet.last_contact(&sheet.felony).as_deref(),
        Some("2026-09-17")
    );
}

#[test]
fn credit_counts_both_ends_and_an_open_period_runs_to_today() {
    let sheet = sheet();
    let matter = sheet.store.matter_profile(&sheet.felony).expect("matter");
    assert_eq!(
        matter.credit_line(),
        None,
        "no period recorded is not the same as zero days"
    );

    sheet
        .store
        .open_custody_period(
            &sheet.felony,
            "2026-08-18",
            Some("2026-10-05"),
            &sheet.author,
        )
        .expect("period");
    let matter = sheet.store.matter_profile(&sheet.felony).expect("matter");
    assert_eq!(matter.credit_days, 49);
    assert_eq!(
        matter.credit_line().as_deref(),
        Some("2026-08-18 to 2026-10-05 [49 actual]")
    );

    // Still held on the other cause since three days ago: four days, counting
    // both the day booked and today.
    let today = CivilDate::require(&sheet.store.today().expect("today")).expect("a date");
    let began = today.add_days(-3).to_text();
    sheet
        .store
        .open_custody_period(&sheet.misdemeanor, &began, None, &sheet.author)
        .expect("open period");
    let matter = sheet
        .store
        .matter_profile(&sheet.misdemeanor)
        .expect("matter");
    assert_eq!(matter.credit_days, 4);
    assert_eq!(
        matter.credit_line(),
        Some(format!("{began} to today [4 actual]"))
    );
}

#[test]
fn a_day_is_never_counted_twice_toward_credit() {
    let sheet = sheet();
    let first = sheet
        .store
        .open_custody_period(&sheet.felony, "2026-08-18", None, &sheet.author)
        .expect("open period");

    for (began, ended) in [
        ("2026-09-01", Some("2026-09-02")),
        ("2026-08-01", None),
        ("2027-01-01", Some("2027-01-02")),
    ] {
        let error = sheet
            .store
            .open_custody_period(&sheet.felony, began, ended, &sheet.author)
            .expect_err("an open period reaches forward until it is closed");
        assert!(error.to_string().contains("overlaps"), "{error}");
    }
    let error = sheet
        .store
        .open_custody_period(
            &sheet.misdemeanor,
            "2026-09-02",
            Some("2026-09-01"),
            &sheet.author,
        )
        .expect_err("a period cannot end before it begins");
    assert!(error.to_string().contains("on or after"), "{error}");

    sheet
        .store
        .close_custody_period(&first, "2026-08-20")
        .expect("released");
    sheet
        .store
        .open_custody_period(
            &sheet.felony,
            "2026-09-01",
            Some("2026-09-02"),
            &sheet.author,
        )
        .expect("re-arrested later");
    let matter = sheet.store.matter_profile(&sheet.felony).expect("matter");
    assert_eq!(matter.credit_days, 5);
    assert_eq!(
        matter.credit_line().as_deref(),
        Some("2026-08-18 to 2026-08-20; 2026-09-01 to 2026-09-02 [5 actual]")
    );
}

#[test]
fn an_alert_is_a_persons_words_and_is_cleared_rather_than_deleted() {
    let sheet = sheet();
    let habitual = sheet
        .store
        .add_alert(&sheet.client, ALERT_SUGGESTIONS[0], &sheet.author)
        .expect("a suggested alert");
    sheet
        .store
        .add_alert(
            &sheet.client,
            "Rabbit has a no-contact order",
            &sheet.author,
        )
        .expect("an alert nobody anticipated is just as valid");

    let profile = sheet.store.client_profile(&sheet.client).expect("client");
    let texts: Vec<&str> = profile
        .alerts
        .iter()
        .map(|alert| alert.text.as_str())
        .collect();
    assert_eq!(
        texts,
        ["Habitual eligible", "Rabbit has a no-contact order"]
    );
    assert_eq!(profile.alerts[0].raised_by, "A. Reyes");

    let supervisor = sheet
        .store
        .user_named("S. Park", "supervisor")
        .expect("user");
    sheet
        .store
        .clear_alert(&habitual, &supervisor)
        .expect("clear");
    let profile = sheet.store.client_profile(&sheet.client).expect("client");
    assert_eq!(profile.alerts.len(), 1, "a cleared alert leaves the sheet");

    let error = sheet
        .store
        .clear_alert(&habitual, &supervisor)
        .expect_err("it is cleared once");
    assert!(error.to_string().contains("already cleared"), "{error}");
    assert!(
        sheet
            .store
            .add_alert(&sheet.client, "   ", &sheet.author)
            .is_err(),
        "an alert says something"
    );
}

#[test]
fn a_client_is_found_by_a_live_alert_and_a_matter_by_its_facts() {
    let sheet = sheet();
    let alert = sheet
        .store
        .add_alert(&sheet.client, "Immigration", &sheet.author)
        .expect("alert");
    sheet
        .store
        .set_matter_field(
            &sheet.misdemeanor,
            MatterField::FactsSummary,
            "FLOCK alert. Car towed (inventory search). Summons.",
        )
        .expect("facts");

    let found = |query: &str| -> Vec<String> {
        sheet
            .store
            .search(query, 10)
            .expect("search")
            .into_iter()
            .map(|hit| format!("{}:{}", hit.kind, hit.subject_id))
            .collect()
    };
    assert_eq!(found("immigration"), ["client:client-pooh"]);
    assert_eq!(found("inventory"), ["matter:matter-cm"]);

    sheet
        .store
        .clear_alert(&alert, &sheet.author)
        .expect("clear");
    assert!(
        found("immigration").is_empty(),
        "a cleared alert no longer finds the client"
    );
}

#[test]
fn a_blank_value_clears_a_field_but_a_name_is_never_blank() {
    let sheet = sheet();
    let store = &sheet.store;
    store
        .set_matter_field(&sheet.felony, MatterField::Bond, " $10k ")
        .expect("bond");
    store
        .set_matter_field(&sheet.felony, MatterField::Disposition, "Pled; probation.")
        .expect("disposition");
    store
        .set_matter_field(&sheet.felony, MatterField::DisposedOn, "2026-10-05")
        .expect("disposed on");
    store
        .set_client_field(&sheet.client, ClientField::Uncharged, "Trespassing")
        .expect("uncharged");
    store
        .set_client_field(&sheet.client, ClientField::History, "Burglary '21-'24")
        .expect("history");

    let matter = store.matter_profile(&sheet.felony).expect("matter");
    assert_eq!(matter.bond.as_deref(), Some("$10k"));
    assert_eq!(matter.disposed_on.as_deref(), Some("2026-10-05"));
    let client = store.client_profile(&sheet.client).expect("client");
    assert_eq!(client.uncharged.as_deref(), Some("Trespassing"));
    assert_eq!(
        client.location, None,
        "nobody wrote it, so it is not recorded"
    );

    store
        .set_matter_field(&sheet.felony, MatterField::Bond, "")
        .expect("clear the bond");
    assert_eq!(
        store.matter_profile(&sheet.felony).expect("matter").bond,
        None
    );

    assert!(
        store
            .set_matter_field(&sheet.felony, MatterField::Caption, " ")
            .is_err()
    );
    assert!(
        store
            .set_client_field(&sheet.client, ClientField::DisplayName, "")
            .is_err()
    );
    assert!(
        store
            .set_matter_field(&sheet.felony, MatterField::DisposedOn, "2026-02-30")
            .is_err(),
        "a date is a real day, not just the right shape"
    );
}

#[test]
fn revising_a_log_entry_keeps_its_day_and_kind() {
    let mut sheet = sheet();
    let first = sheet.log(NoteKind::Client, "2026-09-03", "Met with clinet at jail.");
    let revised = sheet
        .store
        .revise_note(
            &first,
            &ProposedNote {
                id: None,
                client_id: None,
                matter_id: None,
                appearance_id: None,
                body: "Met with client at jail.".to_owned(),
                kind: None,
                occurred_on: None,
                author_user_id: sheet.author.clone(),
            },
        )
        .expect("revision");
    assert_eq!(revised.kind.as_deref(), Some("client"));
    assert_eq!(revised.occurred_on.as_deref(), Some("2026-09-03"));

    let log = sheet.store.client_log(&sheet.client).expect("log");
    assert_eq!(log.len(), 1, "the superseded version is not a second line");
    assert_eq!(log[0].body, "Met with client at jail.");
}

#[test]
fn a_note_with_no_kind_reads_as_a_memo_dated_the_day_it_was_written() {
    let mut sheet = sheet();
    let note = sheet
        .store
        .write_note(&ProposedNote {
            id: None,
            client_id: None,
            matter_id: Some(sheet.felony.clone()),
            appearance_id: None,
            body: "Plain note, as they were before the log.".to_owned(),
            kind: None,
            occurred_on: None,
            author_user_id: sheet.author.clone(),
        })
        .expect("note");
    assert_eq!(note.kind, None);

    let log = sheet.store.client_log(&sheet.client).expect("log");
    assert_eq!(log[0].kind, "memo");
    assert_eq!(log[0].label, "MEMO");
    assert_eq!(log[0].date, sheet.store.today().expect("today"));
    assert_eq!(log[0].matters, ["30C01-2608-F5-653"]);
}

#[test]
fn there_is_one_coverage_note_and_it_is_revised_by_superseding() {
    let mut sheet = sheet();
    assert_eq!(
        sheet.store.coverage_note(&sheet.client).expect("read"),
        None
    );

    let first = sheet
        .store
        .set_coverage_note(&sheet.client, "Continue; offer pending.", &sheet.author)
        .expect("coverage note");
    let second = sheet
        .store
        .set_coverage_note(
            &sheet.client,
            "Plea set 9/21. Probation only.",
            &sheet.author,
        )
        .expect("revised coverage note");
    assert_eq!(
        second.supersedes_note_id.as_deref(),
        Some(first.id.as_str())
    );
    assert_eq!(second.version, 2);

    let current = sheet
        .store
        .coverage_note(&sheet.client)
        .expect("read")
        .expect("a coverage note");
    assert_eq!(current.body, "Plea set 9/21. Probation only.");
    assert!(
        sheet
            .store
            .client_log(&sheet.client)
            .expect("log")
            .is_empty(),
        "the standing instruction is pinned, not a line in the log"
    );

    let error = sheet
        .store
        .write_note(&ProposedNote {
            id: None,
            client_id: None,
            matter_id: Some(sheet.felony.clone()),
            appearance_id: None,
            body: "Cover this one cause.".to_owned(),
            kind: Some(NoteKind::Coverage),
            occurred_on: None,
            author_user_id: sheet.author.clone(),
        })
        .expect_err("coverage follows the person");
    assert!(
        error.to_string().contains("filed under the client"),
        "{error}"
    );
}

#[test]
fn a_matter_cites_only_into_the_case_it_is_linked_to() {
    let sheet = sheet();
    let error = sheet
        .store
        .cite(
            &sheet.felony,
            "content",
            "content-pc-affidavit-3",
            &sheet.author,
        )
        .expect_err("no linked case");
    assert!(error.to_string().contains("nothing to cite"), "{error}");

    sheet
        .store
        .link_evidence_case(&sheet.felony, "case-pooh-burglary")
        .expect("link");
    let first = sheet
        .store
        .cite(
            &sheet.felony,
            "content",
            "content-pc-affidavit-3",
            &sheet.author,
        )
        .expect("cite");
    let again = sheet
        .store
        .cite(
            &sheet.felony,
            "content",
            "content-pc-affidavit-3",
            &sheet.author,
        )
        .expect("cite again");
    assert_eq!(
        first, again,
        "citing the same passage twice is one citation"
    );
    assert!(
        sheet
            .store
            .cite(&sheet.felony, "advocacy_item", "adv-1", &sheet.author)
            .is_err(),
        "only a passage or an original can be cited"
    );

    let matter = sheet.store.matter_profile(&sheet.felony).expect("matter");
    assert_eq!(matter.citations.len(), 1);
    assert_eq!(matter.citations[0].evidence_case_id, "case-pooh-burglary");
    assert_eq!(matter.citations[0].node_id, "content-pc-affidavit-3");

    sheet.store.remove_citation(&first).expect("remove");
    assert_eq!(
        sheet
            .store
            .matter_profile(&sheet.felony)
            .expect("matter")
            .citations,
        Vec::new(),
        "a removed citation is gone"
    );
}

#[test]
fn the_enum_and_the_schema_agree_on_log_entry_kinds() {
    let mut sheet = sheet();
    for kind in NoteKind::ALL {
        assert_eq!(NoteKind::from_db(kind.as_str()), Some(kind));
        sheet.log(kind, "2026-09-01", "One of each.");
    }
    let log = sheet.store.client_log(&sheet.client).expect("log");
    assert_eq!(log.len(), NoteKind::LOGGED.len());
}

#[test]
fn the_docket_row_carries_the_alerts_bond_and_credit() {
    let mut sheet = sheet();
    sheet.setting("2026-09-10", AppearanceType::Pretrial);
    sheet
        .store
        .add_alert(&sheet.client, "Habitual eligible", &sheet.author)
        .expect("alert");
    sheet
        .store
        .set_matter_field(&sheet.felony, MatterField::Bond, "$10k")
        .expect("bond");
    sheet
        .store
        .open_custody_period(
            &sheet.felony,
            "2026-08-18",
            Some("2026-10-05"),
            &sheet.author,
        )
        .expect("period");

    let day = sheet.store.docket_day("2026-09-10").expect("docket");
    let entry = &day.settings[0];
    assert_eq!(entry.alerts, ["Habitual eligible"]);
    let felony = entry
        .matters
        .iter()
        .find(|line| line.id == sheet.felony)
        .expect("the felony line");
    assert_eq!(felony.bond.as_deref(), Some("$10k"));
    assert_eq!(felony.credit_days, 49);
}
