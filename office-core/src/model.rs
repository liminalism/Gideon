//! The office layer's vocabulary.
//!
//! Every enum here has an `as_str` returning the **stable database
//! representation**, mirrored by a `CHECK(... IN (...))` constraint in the
//! migration that owns the column. Adding a variant means editing both the enum
//! and the SQL constraint, exactly as it does in the evidence kernel.

use serde::{Deserialize, Serialize};

/// Where a matter stands in the office, not in the case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterStatus {
    /// Actively being worked on the trial docket.
    Open,
    /// Awaiting formal appointment or conflict clearance.
    PendingAppointment,
    /// In active diversion, deferred prosecution, or probation compliance.
    DiversionSupervision,
    /// Post-conviction proceedings (motions, resentencing, collateral review).
    PostConviction,
    /// Pending direct appeal.
    OnAppeal,
    /// Disposed; kept for the record rather than deleted.
    Closed,
    /// Moved to another office or another defender.
    Transferred,
    /// The office withdrew.
    Withdrawn,
}

impl MatterStatus {
    /// Every status, for a chooser.
    pub const ALL: [Self; 8] = [
        Self::Open,
        Self::PendingAppointment,
        Self::DiversionSupervision,
        Self::PostConviction,
        Self::OnAppeal,
        Self::Closed,
        Self::Transferred,
        Self::Withdrawn,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::PendingAppointment => "pending_appointment",
            Self::DiversionSupervision => "diversion_supervision",
            Self::PostConviction => "post_conviction",
            Self::OnAppeal => "on_appeal",
            Self::Closed => "closed",
            Self::Transferred => "transferred",
            Self::Withdrawn => "withdrawn",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "pending_appointment" => Some(Self::PendingAppointment),
            "diversion_supervision" => Some(Self::DiversionSupervision),
            "post_conviction" => Some(Self::PostConviction),
            "on_appeal" => Some(Self::OnAppeal),
            "closed" => Some(Self::Closed),
            "transferred" => Some(Self::Transferred),
            "withdrawn" => Some(Self::Withdrawn),
            _ => None,
        }
    }

    /// Human-readable label for UI and exports.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::PendingAppointment => "Pending Appointment",
            Self::DiversionSupervision => "Diversion / Supervision",
            Self::PostConviction => "Post-Conviction",
            Self::OnAppeal => "On Appeal",
            Self::Closed => "Closed",
            Self::Transferred => "Transferred",
            Self::Withdrawn => "Withdrawn",
        }
    }

    /// Returns whether a matter in this state still belongs on an active trial docket.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Open | Self::PendingAppointment)
    }

    /// Returns whether a matter is in a post-disposition posture rather than open trial or closed.
    pub const fn is_post_disposition(self) -> bool {
        matches!(
            self,
            Self::DiversionSupervision | Self::PostConviction | Self::OnAppeal
        )
    }
}

/// Where the client is, which decides how urgent everything else is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustodyState {
    /// Nobody has recorded it. Distinct from knowing the client is out.
    Unknown,
    /// At liberty.
    Out,
    /// Held on this matter.
    InCustody,
    /// Released on bond or recognizance.
    ReleasedOnBond,
    /// Held on another authority's detainer.
    DetainedHold,
}

impl CustodyState {
    /// Every custody state, for a chooser.
    pub const ALL: [Self; 5] = [
        Self::Unknown,
        Self::Out,
        Self::InCustody,
        Self::ReleasedOnBond,
        Self::DetainedHold,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Out => "out",
            Self::InCustody => "in_custody",
            Self::ReleasedOnBond => "released_on_bond",
            Self::DetainedHold => "detained_hold",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "unknown" => Some(Self::Unknown),
            "out" => Some(Self::Out),
            "in_custody" => Some(Self::InCustody),
            "released_on_bond" => Some(Self::ReleasedOnBond),
            "detained_hold" => Some(Self::DetainedHold),
            _ => None,
        }
    }

    /// Returns whether the client is being held.
    ///
    /// Reported, never scored: this says where the person is, not how bad the
    /// case is.
    pub const fn is_held(self) -> bool {
        matches!(self, Self::InCustody | Self::DetainedHold)
    }
}

/// Where the plea negotiation stands, as a matter of record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfferState {
    /// None has been made.
    None,
    /// Made and outstanding.
    Extended,
    /// With the client for a decision.
    UnderAdvisement,
    /// Declined by the client.
    Rejected,
    /// Accepted.
    Accepted,
    /// Withdrawn or lapsed.
    Expired,
}

impl OfferState {
    /// Every offer state, for a chooser.
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Extended,
        Self::UnderAdvisement,
        Self::Rejected,
        Self::Accepted,
        Self::Expired,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Extended => "extended",
            Self::UnderAdvisement => "under_advisement",
            Self::Rejected => "rejected",
            Self::Accepted => "accepted",
            Self::Expired => "expired",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "extended" => Some(Self::Extended),
            "under_advisement" => Some(Self::UnderAdvisement),
            "rejected" => Some(Self::Rejected),
            "accepted" => Some(Self::Accepted),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }
}

/// How somebody is staffed onto a matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentRole {
    /// Attorney of record.
    Attorney,
    /// Second chair.
    SecondChair,
    /// Investigator.
    Investigator,
    /// Paralegal.
    Paralegal,
    /// Social worker or mitigation specialist.
    SocialWorker,
    /// Supervising attorney.
    Supervisor,
}

impl AssignmentRole {
    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attorney => "attorney",
            Self::SecondChair => "second_chair",
            Self::Investigator => "investigator",
            Self::Paralegal => "paralegal",
            Self::SocialWorker => "social_worker",
            Self::Supervisor => "supervisor",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "attorney" => Some(Self::Attorney),
            "second_chair" => Some(Self::SecondChair),
            "investigator" => Some(Self::Investigator),
            "paralegal" => Some(Self::Paralegal),
            "social_worker" => Some(Self::SocialWorker),
            "supervisor" => Some(Self::Supervisor),
            _ => None,
        }
    }
}

/// What a court setting is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceType {
    /// First appearance and plea.
    Arraignment,
    /// Status or docket call.
    Status,
    /// Pretrial conference.
    Pretrial,
    /// Motion hearing.
    Motion,
    /// Change of plea.
    Plea,
    /// Trial setting.
    Trial,
    /// Sentencing.
    Sentencing,
    /// Post-disposition review.
    Review,
    /// Probation or supervision violation.
    Violation,
    /// Anything the vocabulary does not name.
    Other,
}

impl AppearanceType {
    /// Every appearance type, for a chooser.
    pub const ALL: [Self; 10] = [
        Self::Arraignment,
        Self::Status,
        Self::Pretrial,
        Self::Motion,
        Self::Plea,
        Self::Trial,
        Self::Sentencing,
        Self::Review,
        Self::Violation,
        Self::Other,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Arraignment => "arraignment",
            Self::Status => "status",
            Self::Pretrial => "pretrial",
            Self::Motion => "motion",
            Self::Plea => "plea",
            Self::Trial => "trial",
            Self::Sentencing => "sentencing",
            Self::Review => "review",
            Self::Violation => "violation",
            Self::Other => "other",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "arraignment" => Some(Self::Arraignment),
            "status" => Some(Self::Status),
            "pretrial" => Some(Self::Pretrial),
            "motion" => Some(Self::Motion),
            "plea" => Some(Self::Plea),
            "trial" => Some(Self::Trial),
            "sentencing" => Some(Self::Sentencing),
            "review" => Some(Self::Review),
            "violation" => Some(Self::Violation),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Where a deadline comes from, which decides whether it can move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadlineOrigin {
    /// Fixed by statute or rule. Not negotiable.
    Statutory,
    /// Set by the court in this case.
    CourtOrdered,
    /// The defender's own working target.
    SelfImposed,
}

impl DeadlineOrigin {
    /// Every origin, for a chooser.
    pub const ALL: [Self; 3] = [Self::Statutory, Self::CourtOrdered, Self::SelfImposed];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Statutory => "statutory",
            Self::CourtOrdered => "court_ordered",
            Self::SelfImposed => "self_imposed",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "statutory" => Some(Self::Statutory),
            "court_ordered" => Some(Self::CourtOrdered),
            "self_imposed" => Some(Self::SelfImposed),
            _ => None,
        }
    }
}

/// What a note is attached to. Exactly one of the three, never two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteScope {
    /// Follows the person across every matter they have.
    Client,
    /// Stays with one case.
    Matter,
    /// Belongs to one court setting.
    Appearance,
}

impl NoteScope {
    /// Every scope, for a chooser.
    pub const ALL: [Self; 3] = [Self::Client, Self::Matter, Self::Appearance];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Matter => "matter",
            Self::Appearance => "appearance",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "client" => Some(Self::Client),
            "matter" => Some(Self::Matter),
            "appearance" => Some(Self::Appearance),
            _ => None,
        }
    }
}

/// What a named person decided about a possible identity match.
///
/// There is no `proposed` variant, and its absence is the rule: a candidate is
/// computed and shown, never stored. Only a decision becomes a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityLinkState {
    /// A person confirmed the client and the evidence entity are the same human.
    Linked,
    /// A person declined the match. Both records are left exactly as they were.
    Dismissed,
}

impl IdentityLinkState {
    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linked => "linked",
            Self::Dismissed => "dismissed",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "linked" => Some(Self::Linked),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

/// How to reach a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactKind {
    /// Telephone number.
    Phone,
    /// Email address.
    Email,
    /// Mailing or residential address.
    Address,
    /// Somebody who can reach the client when the client cannot be reached.
    Emergency,
    /// Anything the vocabulary does not name.
    Other,
}

impl ContactKind {
    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Email => "email",
            Self::Address => "address",
            Self::Emergency => "emergency",
            Self::Other => "other",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "phone" => Some(Self::Phone),
            "email" => Some(Self::Email),
            "address" => Some(Self::Address),
            "emergency" => Some(Self::Emergency),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    /// Returns whether a value of this kind is worth reducing to bare digits.
    ///
    /// The office search index carries both forms of a phone number, because a
    /// tokenizer that splits on punctuation cannot match an unpunctuated query
    /// against a punctuated record.
    pub const fn is_dialable(self) -> bool {
        matches!(self, Self::Phone | Self::Emergency)
    }
}

/// How the office records a client's sex, as an intake sheet asks it.
///
/// Absence is a value: a client with no recorded sex is one nobody asked,
/// which is not the same as one who answered. `Another` is the honest third
/// row for every answer the two-value form does not name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sex {
    /// Recorded as female.
    Female,
    /// Recorded as male.
    Male,
    /// Recorded as something the two-value form does not name.
    Another,
}

impl Sex {
    /// Every value, for a chooser. The three differ in their first letter, so
    /// a dropdown list is quick-selected by typing `f`, `m`, or `a`.
    pub const ALL: [Self; 3] = [Self::Female, Self::Male, Self::Another];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Female => "female",
            Self::Male => "male",
            Self::Another => "another",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sex| sex.as_str() == value)
    }
}

/// A mention riding on a note, addressed to a role rather than a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MentionTag {
    /// `@investigator`
    Investigator,
    /// `@socialwork`
    SocialWork,
    /// `@immigration`
    Immigration,
    /// `@supervisor`
    Supervisor,
}

impl MentionTag {
    /// Every tag a note may carry.
    pub const ALL: [Self; 4] = [
        Self::Investigator,
        Self::SocialWork,
        Self::Immigration,
        Self::Supervisor,
    ];

    /// Returns the stable database representation, which is also the text that
    /// follows `@` in a note body.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Investigator => "investigator",
            Self::SocialWork => "socialwork",
            Self::Immigration => "immigration",
            Self::Supervisor => "supervisor",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tag| tag.as_str() == value)
    }
}

/// What a case-log entry records.
///
/// A defender's log is one dated list, and what distinguishes its lines is who
/// was dealt with: the court, the client, the prosecutor, somebody else. A note
/// with no kind — every note written before the log existed — reads as a memo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// Something that happened in front of a judge.
    Court,
    /// A meeting or call with the client. Counts as contact.
    Client,
    /// Dealings with the State: an offer, a counter, an email.
    Prosecutor,
    /// Anybody else: family, a witness, an investigator, probation.
    Contact,
    /// The defender's own note to the file.
    Memo,
    /// The standing instruction for whoever covers this client's hearing.
    Coverage,
}

impl NoteKind {
    /// Every kind, mirroring the trigger in migration 0007.
    pub const ALL: [Self; 6] = [
        Self::Court,
        Self::Client,
        Self::Prosecutor,
        Self::Contact,
        Self::Memo,
        Self::Coverage,
    ];

    /// The kinds a log line may be given; coverage is written in its own place.
    pub const LOGGED: [Self; 5] = [
        Self::Court,
        Self::Client,
        Self::Prosecutor,
        Self::Contact,
        Self::Memo,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Court => "court",
            Self::Client => "client",
            Self::Prosecutor => "prosecutor",
            Self::Contact => "contact",
            Self::Memo => "memo",
            Self::Coverage => "coverage",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The short code a log line leads with.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Court => "COURT",
            Self::Client => "CLIENT",
            Self::Prosecutor => "STATE",
            Self::Contact => "CONTACT",
            Self::Memo => "MEMO",
            Self::Coverage => "COVERAGE",
        }
    }
}

/// A field of a client record that may be corrected after it is opened.
///
/// Who opened the record, and when, are not here: those never change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientField {
    /// The person's name as the office records it. Never blank.
    DisplayName,
    /// Date of birth, `YYYY-MM-DD`.
    DateOfBirth,
    /// Where the person is: a facility, an address, a program.
    Location,
    /// Conduct known to the office that has not been charged.
    Uncharged,
    /// Prior record, in the defender's words.
    History,
    /// Anything else about the person rather than a case.
    Notes,
}

impl ClientField {
    /// Every correctable field.
    pub const ALL: [Self; 6] = [
        Self::DisplayName,
        Self::DateOfBirth,
        Self::Location,
        Self::Uncharged,
        Self::History,
        Self::Notes,
    ];

    /// The column, which is also the name the command line takes.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DisplayName => "display_name",
            Self::DateOfBirth => "date_of_birth",
            Self::Location => "location",
            Self::Uncharged => "uncharged",
            Self::History => "history",
            Self::Notes => "notes",
        }
    }

    /// Parses the name the command line takes.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.as_str() == value)
    }

    /// What a form calls it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::DisplayName => "Name",
            Self::DateOfBirth => "Date of birth",
            Self::Location => "Location",
            Self::Uncharged => "Uncharged",
            Self::History => "History",
            Self::Notes => "Other",
        }
    }
}

/// A field of a matter that may be corrected after it is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterField {
    /// How the matter is captioned. Never blank.
    Caption,
    /// The court's own number for it.
    CourtNumber,
    /// The charges, summarized, level included ("Burglary-F5").
    ChargeSummary,
    /// Bond as the defender writes it: "$10k", "OR", "NA".
    Bond,
    /// The short account of what is alleged.
    FactsSummary,
    /// The offer in the defender's own words.
    OfferSummary,
    /// How it ended, in the defender's words.
    Disposition,
    /// When it ended, `YYYY-MM-DD`.
    DisposedOn,
}

impl MatterField {
    /// Every correctable field.
    pub const ALL: [Self; 8] = [
        Self::Caption,
        Self::CourtNumber,
        Self::ChargeSummary,
        Self::Bond,
        Self::FactsSummary,
        Self::OfferSummary,
        Self::Disposition,
        Self::DisposedOn,
    ];

    /// The column, which is also the name the command line takes.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Caption => "caption",
            Self::CourtNumber => "court_number",
            Self::ChargeSummary => "charge_summary",
            Self::Bond => "bond",
            Self::FactsSummary => "facts_summary",
            Self::OfferSummary => "offer_summary",
            Self::Disposition => "disposition",
            Self::DisposedOn => "disposed_on",
        }
    }

    /// Parses the name the command line takes.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.as_str() == value)
    }

    /// What a form calls it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Caption => "Caption",
            Self::CourtNumber => "Docket #",
            Self::ChargeSummary => "Charges",
            Self::Bond => "Bond",
            Self::FactsSummary => "Facts",
            Self::OfferSummary => "Offer terms",
            Self::Disposition => "Disposition",
            Self::DisposedOn => "Disposed on",
        }
    }
}

/// How two matters of the same client are tied together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterLinkRelation {
    /// Generally related cases.
    Related,
    /// Consolidated for hearing or trial.
    Consolidated,
    /// Probation or supervision violation tied to an underlying conviction.
    ProbationViolation,
    /// Companion case arising from the same incident or term.
    Companion,
    /// Refiled after dismissal or nolle pros.
    Refiled,
    /// Direct appeal arising from the target trial matter.
    AppealOf,
    /// Remanded back to the trial court from the target appellate matter.
    RemandedFrom,
    /// Post-conviction / collateral proceeding arising from the target trial matter.
    PostConvictionOf,
}

impl MatterLinkRelation {
    /// Every relation, for a chooser.
    pub const ALL: [Self; 8] = [
        Self::Related,
        Self::Consolidated,
        Self::ProbationViolation,
        Self::Companion,
        Self::Refiled,
        Self::AppealOf,
        Self::RemandedFrom,
        Self::PostConvictionOf,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Related => "related",
            Self::Consolidated => "consolidated",
            Self::ProbationViolation => "probation_violation",
            Self::Companion => "companion",
            Self::Refiled => "refiled",
            Self::AppealOf => "appeal_of",
            Self::RemandedFrom => "remanded_from",
            Self::PostConvictionOf => "post_conviction_of",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == value)
    }

    /// Human-readable label for UI and exports.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Related => "Related",
            Self::Consolidated => "Consolidated",
            Self::ProbationViolation => "Probation Violation",
            Self::Companion => "Companion",
            Self::Refiled => "Refiled",
            Self::AppealOf => "Appeal Of",
            Self::RemandedFrom => "Remanded From",
            Self::PostConvictionOf => "Post-Conviction Of",
        }
    }
}

/// How an individual count in a charging instrument resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountDispositionManner {
    /// Dismissed prior to trial (motion, court order, or defect).
    DismissedPreTrial,
    /// Nolle prosequi / dismissed by prosecutor (including plea-agreement dismissal).
    NollePros,
    /// Placed on diversion or deferred adjudication/prosecution.
    DiversionDeferred,
    /// Guilty plea (as charged or amended).
    PleaGuilty,
    /// Nolo contendere / no contest plea.
    PleaNoContest,
    /// Alford plea (maintaining innocence while acknowledging sufficient evidence).
    AlfordPlea,
    /// Acquitted after a bench trial.
    BenchAcquittal,
    /// Convicted after a bench trial.
    BenchConviction,
    /// Acquitted by jury verdict.
    JuryAcquittal,
    /// Convicted by jury verdict.
    JuryConviction,
    /// Declared a mistrial.
    Mistrial,
}

impl CountDispositionManner {
    /// Every count disposition manner, for a chooser.
    pub const ALL: [Self; 11] = [
        Self::DismissedPreTrial,
        Self::NollePros,
        Self::DiversionDeferred,
        Self::PleaGuilty,
        Self::PleaNoContest,
        Self::AlfordPlea,
        Self::BenchAcquittal,
        Self::BenchConviction,
        Self::JuryAcquittal,
        Self::JuryConviction,
        Self::Mistrial,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DismissedPreTrial => "dismissed_pre_trial",
            Self::NollePros => "nolle_pros",
            Self::DiversionDeferred => "diversion_deferred",
            Self::PleaGuilty => "plea_guilty",
            Self::PleaNoContest => "plea_no_contest",
            Self::AlfordPlea => "alford_plea",
            Self::BenchAcquittal => "bench_acquittal",
            Self::BenchConviction => "bench_conviction",
            Self::JuryAcquittal => "jury_acquittal",
            Self::JuryConviction => "jury_conviction",
            Self::Mistrial => "mistrial",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == value)
    }

    /// Human-readable label for UI and exports.
    pub const fn label(self) -> &'static str {
        match self {
            Self::DismissedPreTrial => "Dismissed (Pre-Trial)",
            Self::NollePros => "Nolle Pros / Dismissed",
            Self::DiversionDeferred => "Diversion / Deferred",
            Self::PleaGuilty => "Guilty Plea",
            Self::PleaNoContest => "No Contest Plea",
            Self::AlfordPlea => "Alford Plea",
            Self::BenchAcquittal => "Bench Acquittal",
            Self::BenchConviction => "Bench Conviction",
            Self::JuryAcquittal => "Jury Acquittal",
            Self::JuryConviction => "Jury Conviction",
            Self::Mistrial => "Mistrial",
        }
    }

    /// Returns whether this manner results in a conviction triggering appeal/post-trial advice.
    pub const fn is_conviction(self) -> bool {
        matches!(
            self,
            Self::PleaGuilty
                | Self::PleaNoContest
                | Self::AlfordPlea
                | Self::BenchConviction
                | Self::JuryConviction
        )
    }
}

/// How a sentence runs relative to other sentences or matters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentenceConcurrency {
    /// Not applicable (single count/matter or non-custodial disposition).
    #[default]
    NotApplicable,
    /// Runs at the same time as another count or matter.
    Concurrent,
    /// Runs back-to-back after another count or matter.
    Consecutive,
    /// Some counts concurrent, others consecutive (see count terms).
    Mixed,
}

impl SentenceConcurrency {
    /// Every concurrency option, for a chooser.
    pub const ALL: [Self; 4] = [
        Self::NotApplicable,
        Self::Concurrent,
        Self::Consecutive,
        Self::Mixed,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::Concurrent => "concurrent",
            Self::Consecutive => "consecutive",
            Self::Mixed => "mixed",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == value)
    }

    /// Human-readable label for UI and exports.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NotApplicable => "N/A",
            Self::Concurrent => "Concurrent",
            Self::Consecutive => "Consecutive",
            Self::Mixed => "Mixed",
        }
    }
}

/// Client's recorded decision after consultation on appellate rights (*Roe v. Flores-Ortega*).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppealClientElection {
    /// Client directed counsel to file a notice of appeal.
    RequestedAppeal,
    /// Client declined appeal in writing after consultation.
    DeclinedInWriting,
    /// Client has not yet decided; counsel must follow up before deadline.
    Undecided,
}

impl AppealClientElection {
    /// Every election option, for a chooser.
    pub const ALL: [Self; 3] = [
        Self::RequestedAppeal,
        Self::DeclinedInWriting,
        Self::Undecided,
    ];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RequestedAppeal => "requested_appeal",
            Self::DeclinedInWriting => "declined_in_writing",
            Self::Undecided => "undecided",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == value)
    }

    /// Human-readable label for UI and exports.
    pub const fn label(self) -> &'static str {
        match self {
            Self::RequestedAppeal => "Requested Appeal",
            Self::DeclinedInWriting => "Declined in Writing",
            Self::Undecided => "Undecided (Follow Up)",
        }
    }
}

/// Non-blocking status of one procedural checklist memory aid on a matter.
///
/// Strictly an opt-in memory aid: never scored, never turned into a readiness
/// percentage, and never allowed to block a courtroom action.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecklistItemStatus {
    /// Step has not yet been addressed or noted.
    #[default]
    Open,
    /// Step was addressed by counsel or defense staff.
    Done,
    /// Step does not apply to this matter.
    NotApplicable,
}

impl ChecklistItemStatus {
    /// Every status, for a chooser.
    pub const ALL: [Self; 3] = [Self::Open, Self::Done, Self::NotApplicable];

    /// Returns the stable database representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
            Self::NotApplicable => "not_applicable",
        }
    }

    /// Parses the stable database representation.
    pub fn from_db(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.as_str() == value)
    }

    /// Human-readable label for UI and exports.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Done => "Done",
            Self::NotApplicable => "N/A",
        }
    }
}
