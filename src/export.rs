//! Source-linked case exports.
//!
//! An export is the point at which the collation leaves the tool: a chronology
//! for a client meeting, an attachment to a discovery letter, the factual
//! predicate of a motion. Two rules govern it, and they are the reason this is a
//! separate audience-aware read model rather than another view.
//!
//! Every factual line resolves to an exact original locator. A sentence that
//! cannot be traced back to something a reader could open is not exported as a
//! bare assertion; the proposition is reported as unsupported instead.
//!
//! Privileged work product never leaves in a disclosable export. That is
//! enforced structurally — a disclosable export does not read the advocacy,
//! annotation, or brief tables at all — rather than by filtering on a flag that
//! some future writer could set wrongly.

use serde::{Deserialize, Serialize};

use crate::{DiscoveryItem, PropositionEvidence};

/// Who an export is being produced for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportAudience {
    /// Anything that may leave the defense team: an exhibit list, a chronology
    /// attached to a filing, a letter. The privileged tables are never read.
    Disclosable,
    /// The defense team's own complete file, privileged analysis included.
    /// Never produce one of these in response to a discovery obligation.
    WorkFile,
}

impl ExportAudience {
    /// Returns the stable representation used in the export header.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disclosable => "disclosable",
            Self::WorkFile => "work_file",
        }
    }

    /// Returns whether privileged material may be read for this audience.
    pub const fn includes_privileged(self) -> bool {
        matches!(self, Self::WorkFile)
    }
}

/// A case as it leaves the tool, with every factual line traceable.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaseExport {
    /// Case identifier.
    pub case_id: String,
    /// Human-readable case name.
    pub case_name: String,
    /// Who this export was produced for.
    pub audience: String,
    /// Whether privileged work product is present. False for a disclosable
    /// export, always, and stated so a reader never has to infer it.
    pub includes_privileged: bool,
    /// The production and completeness ledger.
    pub productions: Vec<DiscoveryItem>,
    /// Contested propositions and the exact material bearing on each.
    pub propositions: Vec<ExportedProposition>,
    /// Propositions with no source-grounded evidence, named rather than
    /// exported as assertions nobody can check.
    pub unsupported: Vec<UnsupportedProposition>,
    /// Privileged analysis. Always empty for a disclosable export.
    pub privileged: Vec<ExportedWorkProduct>,
    /// Evidence omitted because a reviewer rejected it, counted so that nothing
    /// leaves the tool silently reduced.
    pub rejected_evidence_omitted: u32,
    /// Exported evidence that no person has reviewed — either the extraction or
    /// the relationship is still in an intake state.
    ///
    /// Unreviewed evidence included in the export.
    pub unreviewed_evidence_included: u32,
    /// Sources in this case carrying a protective-order or client-redaction flag.
    pub disclosure_warnings: Vec<DisclosureWarning>,
}

/// A source carrying a protective-order or statutory redaction warning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DisclosureWarning {
    /// Source identifier.
    pub source_id: String,
    /// Source logical name.
    pub source: String,
    /// Owning production label.
    pub production: String,
    /// Effective restriction (`redact_before_client_copy` or `counsel_only_protective_order`).
    pub restriction: String,
}

/// One contested proposition and the material bearing on it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExportedProposition {
    /// Stable proposition identifier.
    pub id: String,
    /// The proposition as a person stated it.
    pub text: String,
    /// `contested`, `undisputed`, or `withdrawn`.
    pub status: String,
    /// Human review state of the proposition itself.
    pub review_state: String,
    /// Every item bearing on it, each carrying its own exact locator.
    pub evidence: Vec<PropositionEvidence>,
}

/// A proposition that resolves to no source-grounded evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnsupportedProposition {
    /// Stable proposition identifier.
    pub id: String,
    /// The proposition as a person stated it.
    pub text: String,
    /// Why it is listed here rather than in the body of the export.
    pub reason: String,
}

/// One privileged work-product item, present only in a work-file export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportedWorkProduct {
    /// Stable identifier of the current version.
    pub id: String,
    /// Which kind of work product this is.
    pub kind: String,
    /// Title, or the posture for a brief.
    pub title: String,
    /// The analysis itself.
    pub body: String,
    /// Which version this is.
    pub version: u32,
    /// The named person who wrote this version.
    pub author: String,
}

/// Courtroom-ready Witness Cross-Examination / Impeachment Sheet ("Take It to the Podium").
///
/// Groups a witness's recorded statements alongside contradicting, impeaching,
/// qualifying, or consistent records from other originals with exact verbatim
/// text and Bates/timestamp locators. Privileged `cross_examination_points` are
/// structurally omitted when `audience == ExportAudience::Disclosable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WitnessImpeachmentSheet {
    /// Case identifier.
    pub case_id: String,
    /// Case name.
    pub case_name: String,
    /// Witness entity identifier.
    pub entity_id: String,
    /// Witness display name.
    pub witness_name: String,
    /// Optional witness identification notes from `entities.notes`.
    pub witness_notes: Option<String>,
    /// `disclosable` or `work_file`.
    pub audience: String,
    /// Whether privileged cross-examination points were queried.
    pub includes_privileged: bool,
    /// Count of cited passages not yet marked `verified` against their original
    /// locator (Rule 17 courtroom check warning).
    pub unverified_citations: u32,
    /// Pozner & Dodd topic chapters built around contested propositions where
    /// this witness's statements appear alongside contrary record evidence.
    pub contested_chapters: Vec<ContestedCrossChapter>,
    /// Statement-by-statement impeachment comparison rows.
    pub rows: Vec<ImpeachmentRow>,
    /// Privileged cross-examination advocacy items (always empty when `Disclosable`).
    pub cross_examination_points: Vec<ExportedWorkProduct>,
    /// Unreviewed statements or edges included in this sheet (Rule 29).
    pub unreviewed_items_included: u32,
    /// Rejected edges omitted from this sheet (Rule 29).
    pub rejected_links_omitted: u32,
    /// Sources carrying protective-order or client-redaction flags.
    pub disclosure_warnings: Vec<DisclosureWarning>,
}

/// One Pozner & Dodd topic chapter built automatically from a contested proposition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContestedCrossChapter {
    /// Contested proposition identifier.
    pub proposition_id: String,
    /// Contested proposition text (chapter heading).
    pub proposition_text: String,
    /// Passages by or attributed to this witness bearing on the proposition.
    pub witness_commitments: Vec<ImpeachmentContrast>,
    /// Contrasting or competing passages from other sources on the same proposition.
    pub contrary_anchors: Vec<ImpeachmentContrast>,
}

/// One witness statement paired with contrasting / impeaching records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpeachmentRow {
    /// Statement content identifier.
    pub statement_id: String,
    /// Whether the witness spoke/authored directly or was quoted/reported by another.
    pub role: String,
    /// Person who recorded/reported the statement when different from this witness.
    pub reported_by: Option<String>,
    /// Linked proposition / topic text when this statement bears on a proposition.
    pub topics: Vec<String>,
    /// Original source name containing this witness statement.
    pub source: String,
    /// Exact original locator (Bates / PDF page / audio or video timestamp).
    pub locator: String,
    /// When the statement/report was made, if present.
    pub statement_time: Option<String>,
    /// Time the statement claims the underlying event occurred, if present.
    pub asserted_time: Option<String>,
    /// Verbatim statement text.
    pub text: String,
    /// Review state of the statement.
    pub review_state: String,
    /// Contrasting, impeaching, qualifying, or corroborating records.
    pub contrasts: Vec<ImpeachmentContrast>,
}

/// One record standing in tension with (or corroborating) a witness statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImpeachmentContrast {
    /// Edge relation (`impeaches`, `contradicts`, `qualifies`, `consistent_with`, etc.).
    pub relation: String,
    /// True when the contrasting statement is another statement by the *same*
    /// witness (Pozner & Dodd internal inconsistency vs. external contradiction).
    pub internal_inconsistency: bool,
    /// Source name of the contrasting record.
    pub source: String,
    /// Exact original locator of the contrasting record.
    pub locator: String,
    /// Verbatim text of the contrasting record.
    pub text: String,
    /// Written rationale explaining the tension or comparison.
    pub rationale: Option<String>,
    /// Review state of the contrasting record.
    pub review_state: String,
    /// Review state of the link edge.
    pub link_review_state: String,
}

/// Privileged Pozner & Dodd § 10.08 prepared Cross-Examination Plan for one witness.
///
/// Strictly attorney work product: never queried by `ExportAudience::Disclosable`
/// and always rendered with the red privileged courtroom banner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WitnessCrossPlan {
    /// Case identifier.
    pub case_id: String,
    /// Case display name.
    pub case_name: String,
    /// Witness entity identifier.
    pub witness_entity_id: String,
    /// Witness display name.
    pub witness_name: String,
    /// Optional witness notes.
    pub witness_notes: Option<String>,
    /// Count of pinned source anchors not yet `verified` (Rule 17 courtroom warning).
    pub unverified_citations: u32,
    /// Ordered prepared cross-examination chapters.
    pub chapters: Vec<CrossChapterView>,
    /// Sources carrying protective-order or client-redaction flags.
    pub disclosure_warnings: Vec<DisclosureWarning>,
}

/// One ordered Pozner & Dodd cross-examination chapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrossChapterView {
    /// Chapter identifier.
    pub id: String,
    /// 1-based chapter order.
    pub ordinal: u32,
    /// Chapter title (for example `"Porch Lighting & Sightline"`).
    pub title: String,
    /// Optional goal or closing-argument point.
    pub goal: Option<String>,
    /// Ordered leading-fact statements.
    pub lines: Vec<CrossLineView>,
    /// Last editor name.
    pub updated_by: String,
    /// Last update timestamp (UTC).
    pub updated_at: String,
}

/// One leading-fact line inside a [`CrossChapterView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrossLineView {
    /// Line identifier.
    pub id: String,
    /// 1-based line ordinal within the chapter.
    pub ordinal: u32,
    /// Short leading factual statement.
    pub leading_statement: String,
    /// Optional pinned `content.id` in the same case (`None` for framing/setup lines).
    pub content_id: Option<String>,
    /// Resolved original source name when pinned.
    pub source: Option<String>,
    /// Resolved exact locator when pinned.
    pub locator: Option<String>,
    /// Resolved verbatim text of the pinned passage.
    pub verbatim_text: Option<String>,
    /// Resolved review state of the pinned passage (`verified`, `reviewed`, `suggested`, etc.).
    pub review_state: Option<String>,
    /// Optional podium tactic or loop note.
    pub tactic_note: Option<String>,
}

/// Filtered multi-lane Suppression / Motion Timeline export (for example
/// Fourth Amendment *Rodriguez* stop timelines comparing `recorded` vs.
/// `police_narrative` with exact arithmetic elapsed deltas).
///
/// Upholds Rule 11 (lanes never collapse into one authoritative sequence),
/// Rule 12 (every factual line carries exact source locators), and Rules 34/35
/// (pure arithmetic deltas, zero tolerance windows, zero verdicts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MotionTimelineExport {
    /// Case identifier.
    pub case_id: String,
    /// Case name.
    pub case_name: String,
    /// `disclosable` or `work_file`.
    pub audience: String,
    /// Lanes included in this export.
    pub lanes: Vec<String>,
    /// Ordered timeline entries across the requested lanes.
    pub entries: Vec<MotionTimelineRow>,
    /// Sources carrying protective-order or client-redaction flags.
    pub disclosure_warnings: Vec<DisclosureWarning>,
}

/// One event row on a [`MotionTimelineExport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MotionTimelineRow {
    /// Event identifier.
    pub event_id: String,
    /// Separate timeline lane (`recorded`, `police_narrative`, `witness_account`, etc.).
    pub lane: String,
    /// Event label.
    pub label: String,
    /// Raw unmodified device or text time expression.
    pub raw_time: Option<String>,
    /// Proposed normalized ISO-8601 start timestamp, if anchored.
    pub normalized_start: Option<String>,
    /// Human-reviewable basis for time normalization.
    pub time_basis: Option<String>,
    /// Elapsed milliseconds since the previous anchored entry, when both parse as ISO timestamps.
    pub delta_from_previous_ms: Option<i64>,
    /// Elapsed milliseconds since the first anchored entry in this export.
    pub delta_from_start_ms: Option<i64>,
    /// Formatted elapsed delta from previous (`+00:00:42.500`), if computed.
    pub delta_from_previous_display: Option<String>,
    /// Location text, if recorded.
    pub location: Option<String>,
    /// Linked proposition text, if any.
    pub proposition: Option<String>,
    /// Exact original source locators backing this event (`"Source [locator]"`).
    pub locators: Vec<String>,
}

/// Plain-language courtroom Proof Outline organizing every charge into
/// `Charge -> Element -> Proposition -> Source Passages`, with independent
/// reporting-lineage counts, perception/hearsay transparency, ancillary
/// impeachment/qualification links, and Rule 29 / directed-verdict flags.
///
/// Never computes numeric scores, probabilities, or weights.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofOutline {
    /// Case identifier.
    pub case_id: String,
    /// Case display name.
    pub case_name: String,
    /// `disclosable` or `work_file`.
    pub audience: String,
    /// Active charges (`charged`, `lesser_candidate`, `alternative`).
    pub active_charges: Vec<ProofChargeSection>,
    /// Dismissed or disposed charges collapsed out of active trial exposure.
    pub dismissed_charges: Vec<ProofChargeSection>,
    /// Sources carrying protective-order or client-redaction flags.
    pub disclosure_warnings: Vec<DisclosureWarning>,
}

/// One charge in a [`ProofOutline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofChargeSection {
    /// Charge identifier.
    pub charge_id: String,
    /// Offense display label.
    pub label: String,
    /// Statutory citation, if recorded.
    pub citation: Option<String>,
    /// Offense grade, if recorded.
    pub grade: Option<String>,
    /// Posture (`charged`, `lesser_candidate`, `alternative`, `dismissed`).
    pub posture: String,
    /// Recorded disposition text, if any.
    pub disposition: Option<String>,
    /// Ordered statutory elements.
    pub elements: Vec<ProofElementSection>,
}

/// One statutory element inside a [`ProofChargeSection`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofElementSection {
    /// Element identifier.
    pub element_id: String,
    /// 1-based element ordinal.
    pub ordinal: u32,
    /// Element text.
    pub text: String,
    /// Propositions mapped to this element (`Supports`, `Opposes`, `Uncertain`, `Excluded`).
    pub propositions: Vec<ProofPropositionBranch>,
    /// Total supporting passage citations across mapped supporting propositions.
    pub supporting_citation_count: u32,
    /// Distinct original files backing supporting passages.
    pub supporting_original_files: u32,
    /// Independent reporting lineages backing supporting passages (`Store::structural_count`).
    pub supporting_independent_lineages: u32,
    /// Non-evaluative Rule 29 / Trial Readiness structural flags.
    pub flags: ProofElementFlags,
}

/// Non-evaluative structural readiness flags for one statutory element.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ProofElementFlags {
    /// True when no non-rejected supporting proposition is mapped to this element.
    pub no_mapped_support: bool,
    /// True when two or more supporting citations collapse to 1 independent reporting lineage.
    pub sole_reporting_lineage: bool,
    /// True when supporting passages exist and all have secondhand/inferred perception
    /// (`told_by_person`, `read_in_source`, `inferred_or_characterized`) with zero firsthand anchors.
    pub secondhand_only: bool,
    /// Count of supporting passages not yet human-`verified` (Rule 17).
    pub unverified_supporting_locators: u32,
}

/// One proposition mapped to an element inside a [`ProofElementSection`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofPropositionBranch {
    /// Proposition identifier.
    pub proposition_id: String,
    /// Proposition statement.
    pub text: String,
    /// Element assessment (`supports`, `opposes`, `uncertain`, `excluded`).
    pub assessment: String,
    /// Proposition status (`contested`, `undisputed`, `withdrawn`).
    pub status: String,
    /// Rationale for mapping this proposition to the element.
    pub mapping_rationale: Option<String>,
    /// Distinct original files backing this proposition's passages.
    pub original_files: u32,
    /// Independent reporting lineages backing this proposition's passages.
    pub independent_lineages: u32,
    /// Source-grounded passages bearing on this proposition.
    pub passages: Vec<ProofPassageAnchor>,
}

/// One source-grounded passage inside a [`ProofPropositionBranch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofPassageAnchor {
    /// Content identifier (clickable jump target).
    pub content_id: String,
    /// Source identifier (for viewer jump).
    pub source_id: String,
    /// Edge relation linking this passage to the proposition.
    pub relation: String,
    /// Original source logical name.
    pub source: String,
    /// Exact original locator.
    pub locator: String,
    /// Optional 1-indexed PDF page for jump-to-viewer.
    pub page: Option<u32>,
    /// Optional audio/video start offset in milliseconds for jump-to-viewer.
    pub start_ms: Option<u64>,
    /// Verbatim passage text.
    pub text: String,
    /// Human review state of the passage.
    pub review_state: String,
    /// Effective perception basis (`saw`, `heard`, `measured`, `recorded`, `told_by_person`, etc.).
    pub perception_basis: Option<String>,
    /// Depth of reviewed reporting/derivation lineage (`1` = direct original, `>1` = hearsay/echo chain).
    pub lineage_depth: u32,
    /// Attached ancillary credibility/impeachment/qualification links bearing on this passage.
    pub ancillary_links: Vec<ProofAncillaryLink>,
}

/// One ancillary credibility or qualification edge attached to a passage in a [`ProofOutline`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofAncillaryLink {
    /// Edge relation (`impeaches`, `contradicts`, `qualifies`, `explains`, etc.).
    pub relation: String,
    /// Source logical name of the contrasting/qualifying passage.
    pub source: String,
    /// Exact locator of the contrasting/qualifying passage.
    pub locator: String,
    /// Verbatim text or summary of the contrasting/qualifying passage.
    pub text: String,
    /// Written rationale, if any.
    pub rationale: Option<String>,
    /// Review state of the contrasting passage.
    pub review_state: String,
}
