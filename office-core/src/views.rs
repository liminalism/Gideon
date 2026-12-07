//! Serializable read models for the Court and Office surfaces.
//!
//! These are the stable contract the native workspace consumes, the same way
//! the kernel's `views` module is. Enum-valued database columns surface as
//! plain `String`, because they are the stable vocabulary a reader may quote
//! back into a write.
//!
//! Nothing here scores anything. A docket row reports what is scheduled, what
//! is owed, and where the client is; it never ranks a caseload or predicts an
//! outcome. The evidence-posture summary a Court row also carries is composed
//! one layer up, by the application layer that can see both databases, and it
//! obeys the same rule.

use serde::{Deserialize, Serialize};

/// Every court setting on one day, in the order they are called.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocketDay {
    /// The day, in `YYYY-MM-DD`.
    pub date: String,
    /// The day's name, so a reader knows a Monday from a Friday at a glance.
    pub weekday: String,
    /// One entry per setting, never one per matter.
    pub settings: Vec<DocketEntry>,
    /// Deadlines falling on this same day, which a settings list would hide.
    pub deadlines_due: Vec<DeadlineRow>,
}

/// One court setting, spanning every matter of one client that it covers.
///
/// This is the row the Court pane renders. A client called on three related
/// matters at 9:00 produces one of these with three [`DocketMatterLine`]s — not
/// three rows, which is the duplicate-setting error the office layer exists in
/// part to prevent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocketEntry {
    /// Appearance identifier.
    pub id: String,
    /// The day, in `YYYY-MM-DD`.
    pub date: String,
    /// The time in 24-hour `HH:MM`, absent when the docket gives none.
    pub time: Option<String>,
    /// What the setting is for.
    pub appearance_type: String,
    /// The court sitting.
    pub court: Option<String>,
    /// The courtroom, when recorded.
    pub room: Option<String>,
    /// The judge, when the office knows which one.
    pub judge: Option<String>,
    /// Client identifier.
    pub client_id: String,
    /// The client's name.
    pub client: String,
    /// Every matter this setting covers.
    pub matters: Vec<DocketMatterLine>,
    /// The most recent client contact across the covered matters.
    pub last_contact: Option<String>,
    /// Open deadlines across the covered matters, however far out.
    pub open_deadlines: u32,
    /// Notes written on this setting, current versions only.
    pub notes: u32,
    /// What was recorded as having happened, once the setting is past.
    pub outcome: Option<String>,
    /// The client's live alerts, in the words of whoever raised them.
    pub alerts: Vec<String>,
}

/// One matter inside a setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocketMatterLine {
    /// Matter identifier.
    pub id: String,
    /// How the matter is captioned.
    pub caption: String,
    /// The court's own number, which is what gets read aloud.
    pub court_number: Option<String>,
    /// The charges, summarized.
    pub charge_summary: Option<String>,
    /// Where the matter stands in the office.
    pub status: String,
    /// Where the client is.
    pub custody_state: String,
    /// Where negotiation stands.
    pub offer_state: String,
    /// The offer in the defender's own words.
    pub offer_summary: Option<String>,
    /// How this matter is being handled differently inside a shared setting.
    pub override_note: Option<String>,
    /// Bond as the defender wrote it.
    pub bond: Option<String>,
    /// Days actually spent held on this matter, both ends counted.
    pub credit_days: u32,
    /// The kernel case holding this matter's discovery, when one exists.
    ///
    /// A bare identifier: this crate never resolves it, and holds nothing else
    /// about the evidence.
    pub evidence_case_id: Option<String>,
}

/// Deadlines coming up, nearest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpcomingDeadlines {
    /// The date the window was measured from, in `YYYY-MM-DD`.
    pub as_of: String,
    /// How many days ahead the window reaches.
    pub within_days: u32,
    /// Deadlines already past and still unsatisfied, oldest first.
    pub overdue: Vec<DeadlineRow>,
    /// Deadlines inside the window, nearest first.
    pub upcoming: Vec<DeadlineRow>,
}

/// One thing owed by a date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeadlineRow {
    /// Deadline identifier.
    pub id: String,
    /// The matter it falls on.
    pub matter_id: String,
    /// How that matter is captioned.
    pub matter: String,
    /// The court's own number for the matter.
    pub court_number: Option<String>,
    /// Whose matter it is.
    pub client: String,
    /// What is owed.
    pub description: String,
    /// When, in `YYYY-MM-DD`.
    pub due_date: String,
    /// Days from the measuring date, negative when already past.
    pub days_remaining: i64,
    /// `statutory`, `court_ordered`, or `self_imposed`.
    pub origin: String,
    /// Whether it has been met.
    pub satisfied: bool,
}

/// A person, and everything the office knows about them across matters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientProfile {
    /// Client identifier.
    pub id: String,
    /// The person's name as the office records it.
    pub display_name: String,
    /// Date of birth in `YYYY-MM-DD`, when known.
    pub date_of_birth: Option<String>,
    /// `female`, `male`, or `another`, when recorded.
    pub sex: Option<String>,
    /// The language they ask to be spoken to in, when recorded.
    pub preferred_language: Option<String>,
    /// Anything recorded about the person rather than a case.
    pub notes: Option<String>,
    /// Where the person is, when recorded.
    pub location: Option<String>,
    /// Conduct known to the office that has not been charged.
    pub uncharged: Option<String>,
    /// Prior record, in the defender's words.
    pub history: Option<String>,
    /// Live alerts, oldest first. A cleared alert is not here.
    pub alerts: Vec<AlertRow>,
    /// Other names the person goes by.
    pub aliases: Vec<String>,
    /// How to reach them.
    pub contacts: Vec<ClientContactRow>,
    /// Every matter, open ones first.
    pub matters: Vec<MatterSummary>,
    /// The next setting across all of their matters.
    pub next_setting: Option<AppearanceSummary>,
    /// Who opened the record.
    pub opened_by: String,
    /// When it was opened.
    pub created_at: String,
}

/// One way of reaching a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientContactRow {
    /// Contact identifier.
    pub id: String,
    /// `phone`, `email`, `address`, `emergency`, or `other`.
    pub kind: String,
    /// The value as a person wrote it down, punctuation and all.
    pub value: String,
    /// What this particular one is, for example `mother` or `work`.
    pub label: Option<String>,
    /// Whether this is the one to try first for its kind.
    pub is_primary: bool,
}

/// A matter reduced to the line a list shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatterSummary {
    /// Matter identifier.
    pub id: String,
    /// Whose matter it is.
    pub client: String,
    /// How the matter is captioned.
    pub caption: String,
    /// The court's own number for it.
    pub court_number: Option<String>,
    /// The court hearing it.
    pub court: Option<String>,
    /// Where it stands in the office.
    pub status: String,
    /// Where the client is.
    pub custody_state: String,
    /// Where negotiation stands.
    pub offer_state: String,
    /// The charges, summarized.
    pub charge_summary: Option<String>,
    /// The next setting on this matter.
    pub next_setting: Option<String>,
    /// Open deadlines on it.
    pub open_deadlines: u32,
    /// The kernel case holding its discovery, when one exists.
    pub evidence_case_id: Option<String>,
}

/// One matter and everything hanging off it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatterProfile {
    /// Matter identifier.
    pub id: String,
    /// Client identifier.
    pub client_id: String,
    /// The client's name.
    pub client: String,
    /// How the matter is captioned.
    pub caption: String,
    /// The court's own number for it.
    pub court_number: Option<String>,
    /// The court hearing it.
    pub court: Option<String>,
    /// Where it stands in the office.
    pub status: String,
    /// Where the client is.
    pub custody_state: String,
    /// Where negotiation stands.
    pub offer_state: String,
    /// The offer in the defender's own words.
    pub offer_summary: Option<String>,
    /// The charges, summarized.
    pub charge_summary: Option<String>,
    /// Bond as the defender wrote it.
    pub bond: Option<String>,
    /// The short account of what is alleged.
    pub facts_summary: Option<String>,
    /// How it ended, in the defender's words.
    pub disposition: Option<String>,
    /// When it ended.
    pub disposed_on: Option<String>,
    /// Every stretch the client was held on this matter, earliest first.
    pub custody_periods: Vec<CustodyPeriodRow>,
    /// Days actually spent held, both ends counted, across every period.
    pub credit_days: u32,
    /// Passages of the linked case cited under the facts, oldest first.
    pub citations: Vec<CitationRow>,
    /// When the office took it.
    pub opened_on: Option<String>,
    /// When the client was last spoken to.
    pub last_contact_on: Option<String>,
    /// The kernel case holding its discovery, when one exists.
    pub evidence_case_id: Option<String>,
    /// Who is staffed on it.
    pub assignments: Vec<MatterAssignmentRow>,
    /// Other matters of the same client this one is tied to.
    pub related: Vec<MatterLinkRow>,
    /// Every setting, soonest first.
    pub settings: Vec<AppearanceSummary>,
    /// Everything owed, nearest first.
    pub deadlines: Vec<DeadlineRow>,
    /// Notes on the matter, current versions only, newest first.
    pub notes: Vec<NoteEntry>,
    /// Current structured judgment (count dispositions, sentence, appeal advice), if recorded.
    pub current_judgment: Option<JudgmentView>,
    /// Explicit arithmetic comparison of actual custody periods vs. judgment credit granted.
    pub credit_comparison: CustodyCreditComparison,
    /// Who opened it.
    pub opened_by: String,
}

/// Somebody staffed onto a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatterAssignmentRow {
    /// The person staffed on.
    pub user: String,
    /// What they are doing on it.
    pub role: String,
    /// Who staffed them.
    pub assigned_by: String,
    /// When.
    pub assigned_at: String,
}

/// Another matter of the same client, and how it is tied to this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatterLinkRow {
    /// The related matter's identifier.
    pub matter_id: String,
    /// How it is captioned.
    pub caption: String,
    /// The court's own number for it.
    pub court_number: Option<String>,
    /// `related`, `consolidated`, `probation_violation`, `companion`, `refiled`,
    /// `appeal_of`, `remanded_from`, or `post_conviction_of`.
    pub relation: String,
    /// Appellate or post-conviction court docket number, when recorded.
    pub appellate_court_number: Option<String>,
    /// Date the trial record was transmitted (`YYYY-MM-DD`), when recorded.
    pub record_transmitted_on: Option<String>,
}

/// A setting reduced to the line a list shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppearanceSummary {
    /// Appearance identifier.
    pub id: String,
    /// The day, in `YYYY-MM-DD`.
    pub date: String,
    /// The time in 24-hour `HH:MM`, when the docket gives one.
    pub time: Option<String>,
    /// What the setting is for.
    pub appearance_type: String,
    /// The court sitting.
    pub court: Option<String>,
    /// How many of the client's matters this one setting covers.
    pub matters_covered: u32,
    /// What was recorded as having happened, once it is past.
    pub outcome: Option<String>,
}

/// One note, as its current version.
///
/// A superseded version never appears in a view. It is still in the database —
/// nothing deletes a note — and reachable through the history, which is what
/// makes an edit visible rather than silent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteEntry {
    /// Note identifier, which changes with every revision.
    pub id: String,
    /// `client`, `matter`, or `appearance`.
    pub scope: String,
    /// The identifier of whatever it is attached to.
    pub subject_id: String,
    /// What the note says.
    pub body: String,
    /// Which revision this is, counting from one.
    pub version: u32,
    /// The version this one replaced, when it replaced one.
    pub supersedes_note_id: Option<String>,
    /// Who wrote this version. Immutable.
    pub author: String,
    /// When this version was written. Immutable.
    pub created_at: String,
    /// What kind of log entry it is; absent on a note written before the log.
    pub kind: Option<String>,
    /// The day the thing happened, when that was recorded separately.
    pub occurred_on: Option<String>,
    /// Roles the note calls on, read out of its own text.
    pub mentions: Vec<String>,
}

/// One office-wide search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfficeSearchHit {
    /// `client`, `matter`, `note`, `user`, or `court`.
    pub kind: String,
    /// The identifier of the record found.
    pub subject_id: String,
    /// The record's name or caption.
    pub title: String,
    /// The matching text, with the matched terms marked.
    pub excerpt: String,
    /// Whose record it is, when the kind has an owner.
    pub client: Option<String>,
}

/// A person the office may already know, offered for a human to judge.
///
/// This is a question, never an answer. Nothing acts on one of these until a
/// named person resolves it, and declining leaves both records untouched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PossiblePerson {
    /// The existing client's identifier.
    pub client_id: String,
    /// That client's name.
    pub display_name: String,
    /// That client's date of birth, when recorded.
    pub date_of_birth: Option<String>,
    /// Why the prompt is being raised, in words a person can check.
    pub matched_on: Vec<String>,
    /// How many matters the existing record already carries.
    pub matters: u32,
}

/// Every version of one note, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteHistory {
    /// The identifier of the current version.
    pub current_id: String,
    /// Every version, oldest first, so an edit is visible rather than silent.
    pub versions: Vec<NoteEntry>,
}

/// A flag on a person, in the words of whoever raised it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlertRow {
    /// Alert identifier.
    pub id: String,
    /// What it says.
    pub text: String,
    /// Who raised it.
    pub raised_by: String,
    /// When it was raised.
    pub raised_at: String,
}

/// One stretch a client was held on a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustodyPeriodRow {
    /// Period identifier.
    pub id: String,
    /// The first day held.
    pub began_on: String,
    /// The last day held; absent while the client is still in.
    pub ended_on: Option<String>,
    /// Days in the period, both ends counted; an open one runs to today.
    pub days: u32,
}

/// A pointer from a matter to a passage in its discovery.
///
/// Both identifiers are bare. This crate stores them and never resolves them;
/// the excerpt and locator are read by whoever holds the evidence open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CitationRow {
    /// Citation identifier.
    pub id: String,
    /// The kernel case the passage belongs to.
    pub evidence_case_id: String,
    /// `content` or `source`.
    pub node_kind: String,
    /// The kernel's identifier for the passage or original.
    pub node_id: String,
    /// Who cited it.
    pub cited_by: String,
    /// When.
    pub cited_at: String,
}

/// One line of a client's case log.
///
/// The log is one dated list across every matter the person has. A line is
/// either something somebody wrote, or a court setting with a recorded outcome
/// — which is derived, so what happened in court is never typed twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogEntry {
    /// The day it happened, in `YYYY-MM-DD`.
    pub date: String,
    /// `court`, `client`, `prosecutor`, `contact`, or `memo`.
    pub kind: String,
    /// The short code the line leads with: `PRETRIAL`, `CLIENT`, `STATE`.
    pub label: String,
    /// What it says.
    pub body: String,
    /// Court numbers of the matters it concerns; empty means all of them.
    pub matters: Vec<String>,
    /// The setting behind a derived line, or the one a note is filed under.
    pub setting_id: Option<String>,
    /// The note behind a written line; absent on a derived one.
    pub note: Option<NoteEntry>,
}

/// One count's disposition inside a structured judgment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CountDispositionRow {
    /// Row identifier.
    pub id: String,
    /// 1-based count ordinal.
    pub count_ordinal: u32,
    /// Count label.
    pub count_label: String,
    /// Original charged statute citation.
    pub original_statute: Option<String>,
    /// Original offense grade.
    pub original_grade: Option<String>,
    /// Amended statute citation.
    pub amended_statute: Option<String>,
    /// Amended offense grade.
    pub amended_grade: Option<String>,
    /// Stable database manner string (`plea_guilty`, `nolle_pros`, etc.).
    pub manner: String,
    /// Sentence or restitution terms specific to this count.
    pub sentence_terms: Option<String>,
    /// Free-text notes.
    pub notes: Option<String>,
    /// Optional bare link to `charges.id` in `evidence.sqlite`.
    pub evidence_charge_id: Option<String>,
}

/// Current or historical structured judgment on a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JudgmentView {
    /// Judgment identifier (changes on each amended version).
    pub id: String,
    /// Matter identifier.
    pub matter_id: String,
    /// Date entered, `YYYY-MM-DD`.
    pub entered_on: String,
    /// Plain-language summary.
    pub summary: Option<String>,
    /// Imposed incarceration term.
    pub incarceration_imposed: Option<String>,
    /// Suspended incarceration term.
    pub incarceration_suspended: Option<String>,
    /// `not_applicable`, `concurrent`, `consecutive`, or `mixed`.
    pub sentence_concurrency: String,
    /// Related matter this sentence runs with, when recorded.
    pub concurrent_with_matter_id: Option<String>,
    /// Days of jail credit granted on the judgment.
    pub credit_granted_days: Option<u32>,
    /// Supervision/probation term.
    pub supervision_term: Option<String>,
    /// Supervision end date, `YYYY-MM-DD`.
    pub supervision_ends_on: Option<String>,
    /// Fines and court costs.
    pub fines_and_costs: Option<String>,
    /// Restitution ordered.
    pub restitution: Option<String>,
    /// Deferred/diversion review date, `YYYY-MM-DD`.
    pub diversion_review_on: Option<String>,
    /// Collateral terms.
    pub collateral_terms: Option<String>,
    /// Date counsel advised client of appeal rights, `YYYY-MM-DD`.
    pub appeal_rights_advised_on: Option<String>,
    /// `requested_appeal`, `declined_in_writing`, or `undecided`.
    pub appeal_client_election: Option<String>,
    /// Appeal-rights consultation notes.
    pub appeal_advice_notes: Option<String>,
    /// Revision number counting from one.
    pub version: u32,
    /// Prior judgment replaced by this version, if amended.
    pub supersedes_judgment_id: Option<String>,
    /// Author who recorded this version.
    pub author: String,
    /// UTC timestamp when recorded.
    pub created_at: String,
    /// Count-by-count breakdown, ordered by `count_ordinal`.
    pub counts: Vec<CountDispositionRow>,
}

/// Pure arithmetic comparison between actual custody periods and credit granted on a judgment.
///
/// Upholds Rule 47: `actual_days_recorded` counts only recorded actual custody
/// days (never earned or good-time credit), and `delta_days` is simply
/// `judgment_credit_days - actual_days_recorded` so discrepancies jump out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CustodyCreditComparison {
    /// Sum of recorded `custody_periods` days (`None` when no periods recorded).
    pub actual_days_recorded: Option<u32>,
    /// Credit days stated on the current judgment (`None` when not recorded).
    pub judgment_credit_days: Option<u32>,
    /// `judgment_credit_days - actual_days_recorded` when both are present.
    pub delta_days: Option<i64>,
}

/// Summary returned by [`crate::OfficeStore::resolve_matter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolutionResult {
    /// Matter identifier.
    pub matter_id: String,
    /// Identifier of the newly recorded judgment, if one was supplied.
    pub judgment_id: Option<String>,
    /// Whether an open custody period was closed.
    pub closed_custody_period: bool,
    /// Count of future single-matter appearances cancelled.
    pub cancelled_appearances: u32,
    /// Count of future multi-matter appearances from which this matter was unlinked.
    pub unlinked_appearances: u32,
    /// Identifiers of recorded post-judgment deadlines.
    pub deadline_ids: Vec<String>,
}

/// One saved office charge template and its ordered pattern-instruction elements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChargeTemplateView {
    /// Template identifier.
    pub id: String,
    /// Jurisdiction code (for example `"WA"` or `"US"`).
    pub jurisdiction: String,
    /// Offense label.
    pub label: String,
    /// Statutory citation.
    pub citation: Option<String>,
    /// Default offense grade.
    pub default_grade: Option<String>,
    /// Pattern criminal jury instruction reference.
    pub pattern_instruction_ref: Option<String>,
    /// Optional effective start date (`YYYY-MM-DD`).
    pub effective_from: Option<String>,
    /// Optional effective end date (`YYYY-MM-DD`).
    pub effective_until: Option<String>,
    /// Practice notes.
    pub notes: Option<String>,
    /// Ordered elements.
    pub elements: Vec<ChargeTemplateElementRow>,
    /// Who saved the template.
    pub author: String,
}

/// One element line inside a [`ChargeTemplateView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChargeTemplateElementRow {
    /// 1-based ordinal.
    pub ordinal: u32,
    /// Element wording.
    pub text: String,
}

/// One reusable procedural checklist stage template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChecklistStageTemplateView {
    /// Stable stage key.
    pub stage_key: String,
    /// Stage display heading.
    pub stage_label: String,
    /// Ordered stage position.
    pub stage_ordinal: u32,
    /// Ordered procedural reminder items.
    pub items: Vec<ChecklistStageItemTemplateRow>,
}

/// One item inside a [`ChecklistStageTemplateView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChecklistStageItemTemplateRow {
    /// Template row identifier.
    pub id: String,
    /// 1-based item ordinal within the stage.
    pub item_ordinal: u32,
    /// Procedural item label.
    pub label: String,
    /// Optional suggested holistic `@mention` tag.
    pub suggested_mention: Option<String>,
}

/// One non-blocking procedural checklist item recorded on a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MatterChecklistItemRow {
    /// Checklist item identifier.
    pub id: String,
    /// Owning matter identifier.
    pub matter_id: String,
    /// Stage key.
    pub stage_key: String,
    /// Stage heading.
    pub stage_label: String,
    /// 1-based ordinal within the stage.
    pub ordinal: u32,
    /// Procedural label.
    pub label: String,
    /// `open`, `done`, or `not_applicable`.
    pub status: String,
    /// Optional short procedural note.
    pub note: Option<String>,
    /// Optional suggested holistic `@mention` tag.
    pub suggested_mention: Option<String>,
    /// Display name of the user who last updated this item.
    pub updated_by: String,
    /// Local date (`YYYY-MM-DD`) last updated.
    pub updated_on: String,
}

/// One current office note carrying a holistic role `@mention`, for cross-office triage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MentionTriageRow {
    /// Current note identifier.
    pub note_id: String,
    /// Mention tag (`investigator`, `socialwork`, `immigration`, or `supervisor`).
    pub tag: String,
    /// Note scope (`client`, `matter`, or `appearance`).
    pub scope: String,
    /// Client identifier when resolvable.
    pub client_id: String,
    /// Client display name.
    pub client_name: String,
    /// Matter identifier when scoped to a matter.
    pub matter_id: Option<String>,
    /// Matter caption when scoped to a matter.
    pub matter_caption: Option<String>,
    /// Matter court number when scoped to a matter.
    pub court_number: Option<String>,
    /// Matter status when scoped to a matter.
    pub matter_status: Option<String>,
    /// Appearance identifier when scoped to an appearance.
    pub appearance_id: Option<String>,
    /// Effective date (`occurred_on` or note creation date).
    pub date: String,
    /// Note body containing the `@mention`.
    pub body: String,
    /// Author display name.
    pub author: String,
}

/// One persisted cross-database coordination operation recorded in `office.sqlite`.
///
/// The office layer never opens or knows the schema of a sibling database; it
/// simply stores durable intent so the unified workspace layer can execute,
/// verify, and retry cross-database reconciliations on startup without
/// silently dropping failures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossDbOperation {
    /// Unique operation identifier (UUID v7).
    pub id: String,
    /// Stable operation kind token (e.g. `sync_judgment_counts`).
    pub kind: String,
    /// Opaque JSON payload owned by the coordinating application layer.
    pub payload_json: String,
    /// Current status: `pending`, `completed`, or `failed`.
    pub status: String,
    /// Number of execution attempts recorded so far.
    pub attempts: i64,
    /// Last error reported by the coordinator, if any.
    pub last_error: Option<String>,
    /// UTC creation timestamp.
    pub created_at: String,
    /// UTC last-updated timestamp.
    pub updated_at: String,
}

impl MatterProfile {
    /// Credit as one line: each period, then the days actually served.
    ///
    /// `None` when nobody recorded a period, which is not the same as zero
    /// days. Actual days only — earned credit is a lawyer's calculation.
    pub fn credit_line(&self) -> Option<String> {
        if self.custody_periods.is_empty() {
            return None;
        }
        let spans: Vec<String> = self
            .custody_periods
            .iter()
            .map(|period| match &period.ended_on {
                Some(end) => format!("{} to {end}", period.began_on),
                None => format!("{} to today", period.began_on),
            })
            .collect();
        Some(format!(
            "{} [{} actual]",
            spans.join("; "),
            self.credit_days
        ))
    }
}
