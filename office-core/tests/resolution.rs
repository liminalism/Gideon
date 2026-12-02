//! Integration tests for case resolution, structured judgments, count
//! dispositions, appellate links, custody credit comparisons, and immediate
//! FTS5 indexing on insert.

use office_core::{
    AppealClientElection, AppearanceType, CountDispositionManner, DeadlineOrigin,
    MatterLinkRelation, MatterResolutionDraft, MatterStatus, OfficeFixture, OfficeStore,
    ProposedAppearance, ProposedClient, ProposedCountDisposition, ProposedDeadline,
    ProposedJudgment, ProposedMatter, SentenceConcurrency,
};

const ANCHOR: &str = "2026-08-18";

fn seeded() -> OfficeStore {
    let mut store = OfficeStore::in_memory().expect("in-memory office store");
    OfficeFixture::MisdemeanorDocket
        .seed_from(&mut store, ANCHOR)
        .expect("seed misdemeanor docket");
    store
}

#[test]
fn resolution_records_count_dispositions_judgment_and_appeal_advice() {
    let mut store = seeded();
    let users = store.users().expect("users");
    let author = users[0].0.clone();

    let draft = MatterResolutionDraft {
        status: MatterStatus::PostConviction,
        disposed_on: "2026-08-20".to_owned(),
        disposition_summary: Some("Ct 1 plea to lesser M1; Ct 2 nolle pros".to_owned()),
        judgment: Some(ProposedJudgment {
            id: None,
            matter_id: "matter-rivera-1".to_owned(),
            entered_on: "2026-08-20".to_owned(),
            summary: Some("Global plea resolution".to_owned()),
            incarceration_imposed: Some("90 days jail".to_owned()),
            incarceration_suspended: Some("60 days suspended".to_owned()),
            sentence_concurrency: SentenceConcurrency::Concurrent,
            concurrent_with_matter_id: Some("matter-rivera-2".to_owned()),
            credit_granted_days: Some(12),
            supervision_term: Some("12 months supervised probation".to_owned()),
            supervision_ends_on: Some("2027-08-20".to_owned()),
            fines_and_costs: Some("$250 court costs".to_owned()),
            restitution: Some("$400 bumper repair".to_owned()),
            diversion_review_on: None,
            collateral_terms: Some("6-month license restriction".to_owned()),
            appeal_rights_advised_on: Some("2026-08-20".to_owned()),
            appeal_client_election: Some(AppealClientElection::DeclinedInWriting),
            appeal_advice_notes: Some("Signed waiver of appeal rights in lockup".to_owned()),
            counts: vec![
                ProposedCountDisposition {
                    count_ordinal: 1,
                    count_label: "Count 1 — Leaving Scene".to_owned(),
                    original_statute: Some("46.2-894 (F5)".to_owned()),
                    original_grade: Some("F5".to_owned()),
                    amended_statute: Some("46.2-896 (M1)".to_owned()),
                    amended_grade: Some("M1".to_owned()),
                    manner: CountDispositionManner::PleaGuilty,
                    sentence_terms: Some("90d / 60d susp, 12m prob".to_owned()),
                    notes: None,
                    evidence_charge_id: None,
                },
                ProposedCountDisposition {
                    count_ordinal: 2,
                    count_label: "Count 2 — Reckless Driving".to_owned(),
                    original_statute: Some("46.2-852".to_owned()),
                    original_grade: Some("M1".to_owned()),
                    amended_statute: None,
                    amended_grade: None,
                    manner: CountDispositionManner::NollePros,
                    sentence_terms: None,
                    notes: Some("Dismissed per plea agreement".to_owned()),
                    evidence_charge_id: None,
                },
            ],
            author_user_id: author.clone(),
        }),
        close_open_custody: false,
        cancel_future_appearances: false,
        deadlines: vec![ProposedDeadline {
            id: None,
            matter_id: "matter-rivera-1".to_owned(),
            description: "Notice of Appeal due".to_owned(),
            due_date: "2026-09-19".to_owned(),
            origin: DeadlineOrigin::Statutory,
            author_user_id: author,
        }],
        author_user_id: users[0].0.clone(),
    };

    let result = store
        .resolve_matter("matter-rivera-1", &draft)
        .expect("resolve matter");
    assert!(result.judgment_id.is_some());
    assert_eq!(result.deadline_ids.len(), 1);

    let profile = store.matter_profile("matter-rivera-1").expect("profile");
    assert_eq!(profile.status, "post_conviction");
    assert_eq!(profile.disposed_on.as_deref(), Some("2026-08-20"));
    let judgment = profile.current_judgment.expect("current judgment");
    assert_eq!(judgment.version, 1);
    assert_eq!(judgment.counts.len(), 2);
    assert_eq!(judgment.counts[0].manner, "plea_guilty");
    assert_eq!(judgment.counts[1].manner, "nolle_pros");
    assert_eq!(
        judgment.appeal_client_election.as_deref(),
        Some("declined_in_writing")
    );
    assert_eq!(judgment.credit_granted_days, Some(12));
    assert!(
        profile
            .deadlines
            .iter()
            .any(|d| d.description == "Notice of Appeal due" && d.origin == "statutory")
    );
}

#[test]
fn custody_credit_comparison_reports_delta_without_altering_actual_days() {
    let mut store = seeded();
    let author = store.users().expect("users")[0].0.clone();

    // 2026-08-01 through 2026-08-10 inclusive = 10 actual days held.
    store
        .open_custody_period("matter-rivera-1", "2026-08-01", Some("2026-08-10"), &author)
        .expect("record custody period");

    // Judgment mistakenly grants only 7 days credit.
    store
        .record_judgment(&ProposedJudgment {
            id: None,
            matter_id: "matter-rivera-1".to_owned(),
            entered_on: "2026-08-20".to_owned(),
            summary: Some("Sentencing order".to_owned()),
            incarceration_imposed: Some("30 days".to_owned()),
            incarceration_suspended: None,
            sentence_concurrency: SentenceConcurrency::NotApplicable,
            concurrent_with_matter_id: None,
            credit_granted_days: Some(7),
            supervision_term: None,
            supervision_ends_on: None,
            fines_and_costs: None,
            restitution: None,
            diversion_review_on: None,
            collateral_terms: None,
            appeal_rights_advised_on: None,
            appeal_client_election: None,
            appeal_advice_notes: None,
            counts: Vec::new(),
            author_user_id: author,
        })
        .expect("record judgment");

    let profile = store.matter_profile("matter-rivera-1").expect("profile");
    assert_eq!(profile.credit_days, 10);
    assert_eq!(profile.credit_comparison.actual_days_recorded, Some(10));
    assert_eq!(profile.credit_comparison.judgment_credit_days, Some(7));
    assert_eq!(profile.credit_comparison.delta_days, Some(-3));
}

#[test]
fn resolving_matter_closes_open_custody_and_cancels_or_unlinks_future_settings() {
    let mut store = seeded();
    let author = store.users().expect("users")[0].0.clone();

    store
        .open_custody_period("matter-rivera-1", "2026-08-10", None, &author)
        .expect("open custody");

    // Schedule one future single-matter setting and one future multi-matter setting.
    let single_id = store
        .schedule_appearance(&ProposedAppearance {
            id: None,
            client_id: "client-rivera".to_owned(),
            matter_ids: vec!["matter-rivera-1".to_owned()],
            court_id: None,
            judge_id: None,
            appearance_date: "2026-09-10".to_owned(),
            appearance_time: Some("09:00".to_owned()),
            appearance_type: AppearanceType::Trial,
            notes: None,
            author_user_id: author.clone(),
        })
        .expect("schedule single");
    let multi_id = store
        .schedule_appearance(&ProposedAppearance {
            id: None,
            client_id: "client-rivera".to_owned(),
            matter_ids: vec!["matter-rivera-1".to_owned(), "matter-rivera-2".to_owned()],
            court_id: None,
            judge_id: None,
            appearance_date: "2026-09-15".to_owned(),
            appearance_time: Some("10:00".to_owned()),
            appearance_type: AppearanceType::Pretrial,
            notes: None,
            author_user_id: author.clone(),
        })
        .expect("schedule multi");

    let res = store
        .resolve_matter(
            "matter-rivera-1",
            &MatterResolutionDraft {
                status: MatterStatus::Closed,
                disposed_on: "2026-08-20".to_owned(),
                disposition_summary: Some("Dismissed".to_owned()),
                judgment: None,
                close_open_custody: true,
                cancel_future_appearances: true,
                deadlines: Vec::new(),
                author_user_id: author,
            },
        )
        .expect("resolve");

    assert!(res.closed_custody_period);
    assert!(res.cancelled_appearances >= 1);
    assert!(res.unlinked_appearances >= 1);

    let m1 = store.matter_profile("matter-rivera-1").expect("m1");
    assert_eq!(
        m1.custody_periods[0].ended_on.as_deref(),
        Some("2026-08-20")
    );
    assert!(
        !m1.settings
            .iter()
            .any(|s| s.id == single_id || s.id == multi_id)
    );

    let m2 = store.matter_profile("matter-rivera-2").expect("m2");
    assert!(
        m2.settings.iter().any(|s| s.id == multi_id),
        "multi-matter future setting survives for the remaining open matter"
    );
}

#[test]
fn amended_judgment_supersedes_prior_version_and_appeal_links_work() {
    let mut store = seeded();
    let author = store.users().expect("users")[0].0.clone();

    let v1 = store
        .record_judgment(&ProposedJudgment {
            id: None,
            matter_id: "matter-rivera-1".to_owned(),
            entered_on: "2026-08-20".to_owned(),
            summary: Some("Initial sentencing".to_owned()),
            incarceration_imposed: Some("60 days".to_owned()),
            incarceration_suspended: None,
            sentence_concurrency: SentenceConcurrency::NotApplicable,
            concurrent_with_matter_id: None,
            credit_granted_days: Some(5),
            supervision_term: None,
            supervision_ends_on: None,
            fines_and_costs: None,
            restitution: None,
            diversion_review_on: None,
            collateral_terms: None,
            appeal_rights_advised_on: Some("2026-08-20".to_owned()),
            appeal_client_election: Some(AppealClientElection::Undecided),
            appeal_advice_notes: None,
            counts: Vec::new(),
            author_user_id: author.clone(),
        })
        .expect("v1");
    let v2 = store
        .record_judgment(&ProposedJudgment {
            id: None,
            matter_id: "matter-rivera-1".to_owned(),
            entered_on: "2026-08-25".to_owned(),
            summary: Some("Amended sentencing correcting credit".to_owned()),
            incarceration_imposed: Some("60 days".to_owned()),
            incarceration_suspended: None,
            sentence_concurrency: SentenceConcurrency::NotApplicable,
            concurrent_with_matter_id: None,
            credit_granted_days: Some(10),
            supervision_term: None,
            supervision_ends_on: None,
            fines_and_costs: None,
            restitution: None,
            diversion_review_on: None,
            collateral_terms: None,
            appeal_rights_advised_on: Some("2026-08-25".to_owned()),
            appeal_client_election: Some(AppealClientElection::RequestedAppeal),
            appeal_advice_notes: Some("Client requested direct appeal".to_owned()),
            counts: Vec::new(),
            author_user_id: author.clone(),
        })
        .expect("v2");

    assert_eq!(v1.version, 1);
    assert_eq!(v2.version, 2);
    assert_eq!(v2.supersedes_judgment_id.as_deref(), Some(v1.id.as_str()));

    let history = store
        .judgment_history("matter-rivera-1")
        .expect("judgment history");
    assert_eq!(history.len(), 2);

    // Open appellate matter and link with AppealOf.
    let appeal_matter = store
        .open_matter(&ProposedMatter {
            id: None,
            client_id: "client-rivera".to_owned(),
            caption: "Rivera v. Commonwealth (Appeal)".to_owned(),
            court_number: Some("APP-2026-0412".to_owned()),
            court_id: None,
            status: Some(MatterStatus::OnAppeal),
            custody_state: None,
            offer_state: None,
            offer_summary: None,
            charge_summary: None,
            opened_on: Some("2026-08-26".to_owned()),
            last_contact_on: None,
            evidence_case_id: Some("case-hit-run-001".to_owned()),
            author_user_id: author,
        })
        .expect("open appeal matter");

    store
        .link_matters_typed(
            &appeal_matter,
            "matter-rivera-1",
            MatterLinkRelation::AppealOf,
        )
        .expect("link appeal_of");
    let appeal_profile = store
        .matter_profile(&appeal_matter)
        .expect("appeal profile");
    assert_eq!(appeal_profile.status, "on_appeal");
    assert!(
        appeal_profile
            .related
            .iter()
            .any(|link| link.matter_id == "matter-rivera-1" && link.relation == "appeal_of")
    );
}

#[test]
fn office_search_indexes_sheet_fields_immediately_on_insert_without_update() {
    let mut store = seeded();
    let author = store.users().expect("users")[0].0.clone();

    let client = store
        .create_client(&ProposedClient {
            id: None,
            display_name: "Mateo Alvarez".to_owned(),
            date_of_birth: Some("1994-05-12".to_owned()),
            sex: None,
            preferred_language: Some("Spanish".to_owned()),
            notes: Some("Works night shift".to_owned()),
            aliases: Vec::new(),
            contacts: Vec::new(),
            author_user_id: author.clone(),
        })
        .expect("create client");

    // Search immediately on insert without any subsequent update.
    let hits = store.search("Spanish", 10).expect("search Spanish");
    assert!(
        hits.iter().any(|h| h.subject_id == client.id),
        "preferred_language indexed immediately on client insert"
    );

    let matter_id = store
        .open_matter(&ProposedMatter {
            id: None,
            client_id: client.id.clone(),
            caption: "State v. Alvarez".to_owned(),
            court_number: Some("CR-2026-7788".to_owned()),
            court_id: None,
            status: Some(MatterStatus::DiversionSupervision),
            custody_state: None,
            offer_state: None,
            offer_summary: None,
            charge_summary: Some("Trespass-M2".to_owned()),
            opened_on: Some("2026-08-18".to_owned()),
            last_contact_on: None,
            evidence_case_id: None,
            author_user_id: author,
        })
        .expect("open matter");

    // Updating client display name refreshes the matter search document too.
    store
        .set_client_field(
            &client.id,
            office_core::ClientField::DisplayName,
            "Mateo Alvarez-Cruz",
        )
        .expect("rename client");
    let renamed_hits = store
        .search("Alvarez-Cruz", 10)
        .expect("search renamed client");
    assert!(
        renamed_hits
            .iter()
            .any(|h| h.kind == "matter" && h.subject_id == matter_id),
        "renaming client refreshes matter search documents"
    );
}
