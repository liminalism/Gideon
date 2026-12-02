//! Input types for office writes.
//!
//! The types here carry no behavior; the rules live with the store that has to
//! enforce them, exactly as they do in the evidence kernel's `authoring` module.
//! Every one of them names the person doing the writing, because the office
//! layer has no anonymous mutations.

use serde::{Deserialize, Serialize};

use crate::model::{
    AppealClientElection, AppearanceType, AssignmentRole, ChecklistItemStatus, ContactKind,
    CountDispositionManner, CustodyState, DeadlineOrigin, IdentityLinkState, MatterStatus,
    MentionTag, NoteKind, OfferState, SentenceConcurrency, Sex,
};

/// Somebody who can author office records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedUser {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The name colleagues know them by.
    pub display_name: String,
    /// What they do in the office.
    pub role: String,
    /// Work email, when there is one.
    #[serde(default)]
    pub email: Option<String>,
}

/// A person the office represents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedClient {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The person's name as the office records it.
    pub display_name: String,
    /// Date of birth in `YYYY-MM-DD`, when known.
    #[serde(default)]
    pub date_of_birth: Option<String>,
    /// How the office records the person's sex. Absent means not recorded.
    #[serde(default)]
    pub sex: Option<Sex>,
    /// The language they ask to be spoken to in, as they name it.
    #[serde(default)]
    pub preferred_language: Option<String>,
    /// Anything worth recording about the person rather than a case.
    #[serde(default)]
    pub notes: Option<String>,
    /// Other names the person goes by.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// How to reach them.
    #[serde(default)]
    pub contacts: Vec<ProposedClientContact>,
    /// The user opening the record.
    pub author_user_id: String,
}

/// One way of reaching a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedClientContact {
    /// Telephone, email, address, emergency contact, or other.
    pub kind: ContactKind,
    /// The value as a person would write it down.
    pub value: String,
    /// What this particular one is, for example `mother` or `work`.
    #[serde(default)]
    pub label: Option<String>,
    /// Whether this is the one to try first for its kind.
    #[serde(default)]
    pub is_primary: bool,
}

/// A case, as the office rather than the evidence kernel understands it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedMatter {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The client this matter belongs to.
    pub client_id: String,
    /// How the matter is captioned on the docket.
    pub caption: String,
    /// The court's own number for it.
    #[serde(default)]
    pub court_number: Option<String>,
    /// The court hearing it.
    #[serde(default)]
    pub court_id: Option<String>,
    /// Where the matter stands in the office. Defaults to open.
    #[serde(default)]
    pub status: Option<MatterStatus>,
    /// Where the client is. Defaults to unknown, which is not the same as out.
    #[serde(default)]
    pub custody_state: Option<CustodyState>,
    /// Where negotiation stands. Defaults to none.
    #[serde(default)]
    pub offer_state: Option<OfferState>,
    /// The offer in the defender's own words.
    #[serde(default)]
    pub offer_summary: Option<String>,
    /// The charges, summarized for a docket line.
    #[serde(default)]
    pub charge_summary: Option<String>,
    /// When the office took it, in `YYYY-MM-DD`.
    #[serde(default)]
    pub opened_on: Option<String>,
    /// When the client was last spoken to, in `YYYY-MM-DD`.
    #[serde(default)]
    pub last_contact_on: Option<String>,
    /// The kernel case holding this matter's discovery, when one exists.
    ///
    /// A bare identifier. Nothing in this crate resolves it; the application
    /// layer that holds both databases does.
    #[serde(default)]
    pub evidence_case_id: Option<String>,
    /// The user opening the matter.
    pub author_user_id: String,
}

/// Somebody staffed onto a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedAssignment {
    /// The matter being staffed.
    pub matter_id: String,
    /// The person being staffed onto it.
    pub user_id: String,
    /// What they are doing on it.
    pub role: AssignmentRole,
    /// The user making the assignment.
    pub assigned_by_user_id: String,
}

/// A court setting, which spans every matter of one client that it covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedAppearance {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// Whose setting it is. Matters from any other client are refused.
    pub client_id: String,
    /// Every matter this one setting covers. At least one is required.
    pub matter_ids: Vec<String>,
    /// The court sitting.
    #[serde(default)]
    pub court_id: Option<String>,
    /// The judge, when the office knows which one.
    #[serde(default)]
    pub judge_id: Option<String>,
    /// The day, in `YYYY-MM-DD`.
    pub appearance_date: String,
    /// The time, in 24-hour `HH:MM`, when the docket gives one.
    #[serde(default)]
    pub appearance_time: Option<String>,
    /// What the setting is for.
    pub appearance_type: AppearanceType,
    /// Anything worth recording about the setting itself.
    #[serde(default)]
    pub notes: Option<String>,
    /// The user scheduling it.
    pub author_user_id: String,
}

/// Something owed by a date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedDeadline {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The matter it falls on.
    pub matter_id: String,
    /// What is owed.
    pub description: String,
    /// When, in `YYYY-MM-DD`.
    pub due_date: String,
    /// Where it comes from, which decides whether the date can move.
    pub origin: DeadlineOrigin,
    /// The user recording it.
    pub author_user_id: String,
}

/// A note on a client, a matter, or a setting.
///
/// Exactly one of the three scopes may be filled. A note carrying two of them
/// is refused rather than silently filed under the first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedNote {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The person this note follows, across every matter they have.
    #[serde(default)]
    pub client_id: Option<String>,
    /// The matter this note stays with.
    #[serde(default)]
    pub matter_id: Option<String>,
    /// The setting this note belongs to.
    #[serde(default)]
    pub appearance_id: Option<String>,
    /// What the note says. Mentions are read out of this text.
    pub body: String,
    /// What kind of log entry this is. Absent reads as a memo; on a revision,
    /// absent keeps the kind the note already has.
    #[serde(default)]
    pub kind: Option<NoteKind>,
    /// The day the thing happened, in `YYYY-MM-DD`, when that is not the day
    /// it was written down. On a revision, absent keeps the date it has.
    #[serde(default)]
    pub occurred_on: Option<String>,
    /// The user writing it. Immutable once written.
    pub author_user_id: String,
}

/// A named person's decision about a possible identity match.
///
/// There is no way to express "maybe" here, and that is the point: a candidate
/// is shown, and either a person links it or a person dismisses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedIdentityLinkDecision {
    /// The office's record of the person.
    pub client_id: String,
    /// The kernel case the entity lives in.
    pub evidence_case_id: String,
    /// The kernel entity being considered.
    pub evidence_entity_id: String,
    /// What the person decided.
    pub state: IdentityLinkState,
    /// Why the prompt was raised, in the words shown when it was offered.
    #[serde(default)]
    pub matched_on: Option<String>,
    /// The user deciding.
    pub author_user_id: String,
}

/// A court the office appears in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedCourt {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The court's name.
    pub name: String,
    /// Division or department, when the court has them.
    #[serde(default)]
    pub division: Option<String>,
    /// Street address.
    #[serde(default)]
    pub address: Option<String>,
    /// Courtroom.
    #[serde(default)]
    pub room: Option<String>,
}

/// Disposition of a single count attached to a structured judgment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedCountDisposition {
    /// 1-based count ordinal within the charging instrument.
    pub count_ordinal: u32,
    /// Count label (for example `"Count 1 — Theft"`).
    pub count_label: String,
    /// Original charged statute citation, when recorded.
    #[serde(default)]
    pub original_statute: Option<String>,
    /// Original offense grade (for example `"F3"` or `"M1"`).
    #[serde(default)]
    pub original_grade: Option<String>,
    /// Amended statute citation when resolved to a lesser or amended charge.
    #[serde(default)]
    pub amended_statute: Option<String>,
    /// Amended offense grade.
    #[serde(default)]
    pub amended_grade: Option<String>,
    /// How this count resolved.
    pub manner: CountDispositionManner,
    /// Sentence or restitution terms specific to this count.
    #[serde(default)]
    pub sentence_terms: Option<String>,
    /// Free-text notes (for example `"read-in for restitution"`).
    #[serde(default)]
    pub notes: Option<String>,
    /// Optional bare link to `charges.id` in `evidence.sqlite` (resolved only by
    /// the application layer so `office-core` never opens the evidence store).
    #[serde(default)]
    pub evidence_charge_id: Option<String>,
}

/// Structured judgment, sentence terms, and appellate-rights consultation record.
///
/// Recording a new judgment on a matter that already has one appends a new
/// version superseding the prior current judgment rather than overwriting it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedJudgment {
    /// Stable identifier. A generated one is used when this is absent.
    #[serde(default)]
    pub id: Option<String>,
    /// The matter this judgment resolves or amends.
    pub matter_id: String,
    /// Date judgment or sentence was entered, in `YYYY-MM-DD`.
    pub entered_on: String,
    /// Plain-language summary of the judgment.
    #[serde(default)]
    pub summary: Option<String>,
    /// Active/imposed incarceration term (for example `"12 months jail"`).
    #[serde(default)]
    pub incarceration_imposed: Option<String>,
    /// Suspended incarceration term (for example `"10 months suspended"`).
    #[serde(default)]
    pub incarceration_suspended: Option<String>,
    /// Concurrent vs. consecutive structure.
    #[serde(default)]
    pub sentence_concurrency: SentenceConcurrency,
    /// Related matter this sentence runs concurrent or consecutive to, if any.
    #[serde(default)]
    pub concurrent_with_matter_id: Option<String>,
    /// Days of jail credit granted on the face of the judgment, for explicit
    /// comparison against actual `custody_periods` arithmetic.
    #[serde(default)]
    pub credit_granted_days: Option<u32>,
    /// Probation, parole, or supervision length/type.
    #[serde(default)]
    pub supervision_term: Option<String>,
    /// Date supervision is scheduled to end, in `YYYY-MM-DD`.
    #[serde(default)]
    pub supervision_ends_on: Option<String>,
    /// Fines, court costs, and fees assessed.
    #[serde(default)]
    pub fines_and_costs: Option<String>,
    /// Restitution ordered.
    #[serde(default)]
    pub restitution: Option<String>,
    /// Deferred/diversion review or dismissal date, in `YYYY-MM-DD`.
    #[serde(default)]
    pub diversion_review_on: Option<String>,
    /// Collateral consequences or conditions (license, registration, no-contact, etc.).
    #[serde(default)]
    pub collateral_terms: Option<String>,
    /// Date counsel advised client of appeal rights, in `YYYY-MM-DD`.
    #[serde(default)]
    pub appeal_rights_advised_on: Option<String>,
    /// Client's election after consultation on appeal rights.
    #[serde(default)]
    pub appeal_client_election: Option<AppealClientElection>,
    /// Notes documenting the appeal-rights consultation.
    #[serde(default)]
    pub appeal_advice_notes: Option<String>,
    /// Count-by-count disposition breakdown.
    #[serde(default)]
    pub counts: Vec<ProposedCountDisposition>,
    /// The user recording this judgment.
    pub author_user_id: String,
}

/// Transactional payload to resolve or dispose a matter from court or the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterResolutionDraft {
    /// Target status (`Closed`, `DiversionSupervision`, `PostConviction`, `OnAppeal`, etc.).
    pub status: MatterStatus,
    /// Date the matter resolved, in `YYYY-MM-DD`.
    pub disposed_on: String,
    /// Short disposition line stored on `matters.disposition`.
    #[serde(default)]
    pub disposition_summary: Option<String>,
    /// Optional structured judgment, count breakdown, sentence & appeal advice.
    #[serde(default)]
    pub judgment: Option<ProposedJudgment>,
    /// Close any open `custody_periods` on this matter with `ended_on = disposed_on`.
    #[serde(default)]
    pub close_open_custody: bool,
    /// Cancel future uncancelled single-matter appearances after `disposed_on`
    /// (and unlink this matter from multi-matter future appearances).
    #[serde(default)]
    pub cancel_future_appearances: bool,
    /// Post-judgment deadlines (typically `DeadlineOrigin::Statutory`) to record atomically.
    #[serde(default)]
    pub deadlines: Vec<ProposedDeadline>,
    /// The user recording the resolution.
    pub author_user_id: String,
}

/// Schema version tag required by [`ChargeTemplatePack`].
pub const CHARGE_TEMPLATE_PACK_SCHEMA: &str = "gideon-charge-pack/v1";

/// Schema version tag required by [`ChecklistStagePack`].
pub const CHECKLIST_PACK_SCHEMA: &str = "gideon-checklist-pack/v1";

/// A shareable office pack of pattern-jury-instruction charge templates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeTemplatePack {
    /// Must equal [`CHARGE_TEMPLATE_PACK_SCHEMA`] (`"gideon-charge-pack/v1"`).
    pub schema: String,
    /// State or federal jurisdiction code (for example `"WA"`, `"IN"`, `"US"`).
    pub jurisdiction: String,
    /// Human-readable name for the pack.
    pub pack_name: String,
    /// Optional compilation date, in `YYYY-MM-DD`.
    #[serde(default)]
    pub compiled_on: Option<String>,
    /// Optional offense-date / verification disclaimer carried with the pack.
    #[serde(default)]
    pub disclaimer: Option<String>,
    /// Charge definitions in the pack.
    pub templates: Vec<ChargeTemplateEntry>,
}

/// One charge template inside a [`ChargeTemplatePack`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeTemplateEntry {
    /// Offense display label (for example `"Driving Under the Influence (DUI)"`).
    pub label: String,
    /// Statutory citation (for example `"RCW 46.61.502"`).
    #[serde(default)]
    pub citation: Option<String>,
    /// Default offense grade (for example `"Gross Misdemeanor"` or `"Level 5 Felony"`).
    #[serde(default)]
    pub default_grade: Option<String>,
    /// Pattern criminal jury instruction reference (for example `"WPIC 92.02"`).
    #[serde(default)]
    pub pattern_instruction_ref: Option<String>,
    /// Optional effective start date (`YYYY-MM-DD`) to guard offense-date accuracy.
    #[serde(default)]
    pub effective_from: Option<String>,
    /// Optional effective end date (`YYYY-MM-DD`) when superseded by amendment.
    #[serde(default)]
    pub effective_until: Option<String>,
    /// Practice notes (mandatory minimums, lesser-included comparisons, etc.).
    #[serde(default)]
    pub notes: Option<String>,
    /// Ordered statutory/pattern-instruction elements.
    pub elements: Vec<String>,
}

/// Input for saving one office charge template directly from the UI or CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedChargeTemplate {
    /// Stable identifier. Generated when absent.
    #[serde(default)]
    pub id: Option<String>,
    /// State or federal jurisdiction code (for example `"WA"` or `"US"`).
    pub jurisdiction: String,
    /// Offense display label.
    pub label: String,
    /// Statutory citation.
    #[serde(default)]
    pub citation: Option<String>,
    /// Default offense grade.
    #[serde(default)]
    pub default_grade: Option<String>,
    /// Pattern jury instruction reference.
    #[serde(default)]
    pub pattern_instruction_ref: Option<String>,
    /// Effective start date (`YYYY-MM-DD`), if known.
    #[serde(default)]
    pub effective_from: Option<String>,
    /// Effective end date (`YYYY-MM-DD`), if known.
    #[serde(default)]
    pub effective_until: Option<String>,
    /// Practice notes.
    #[serde(default)]
    pub notes: Option<String>,
    /// Ordered element statements.
    pub elements: Vec<String>,
    /// The user saving this template.
    pub author_user_id: String,
}

/// A shareable, editable JSON pack of procedural defense checklist stages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistStagePack {
    /// Must equal [`CHECKLIST_PACK_SCHEMA`] (`"gideon-checklist-pack/v1"`).
    pub schema: String,
    /// Human-readable name for the checklist pack.
    pub pack_name: String,
    /// Ordered procedural stages.
    pub stages: Vec<ChecklistStageEntry>,
}

/// One procedural stage inside a [`ChecklistStagePack`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistStageEntry {
    /// Stable stage key (for example `"initial_interview_bail"`).
    pub stage_key: String,
    /// Human-readable stage heading (for example `"Initial Interview & Bail"`).
    pub stage_label: String,
    /// Ordered procedural reminder items in this stage.
    pub items: Vec<ChecklistStageItemEntry>,
}

/// One procedural reminder item inside a [`ChecklistStageEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistStageItemEntry {
    /// Procedural reminder label (never substantive defense theory).
    pub label: String,
    /// Optional holistic role mention suggested for one-click note spawning.
    #[serde(default)]
    pub suggested_mention: Option<MentionTag>,
}

/// Input for adding a single custom procedural checklist item to a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedChecklistItem {
    /// Target matter identifier.
    pub matter_id: String,
    /// Stage key (for example `"discovery_brady"` or `"custom"`).
    pub stage_key: String,
    /// Stage display heading.
    pub stage_label: String,
    /// Procedural item label.
    pub label: String,
    /// Initial status (defaults to `Open`).
    #[serde(default)]
    pub status: ChecklistItemStatus,
    /// Optional procedural note.
    #[serde(default)]
    pub note: Option<String>,
    /// Optional suggested `@mention` role for quick handoff.
    #[serde(default)]
    pub suggested_mention: Option<MentionTag>,
    /// The user adding this checklist item.
    pub actor_user_id: String,
    /// Local date (`YYYY-MM-DD`); defaults to today when omitted.
    #[serde(default)]
    pub updated_on: Option<String>,
}
