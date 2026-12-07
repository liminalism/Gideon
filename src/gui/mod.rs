//! Platform-neutral application layer for native evidence workspaces.
//!
//! Frontends own widgets and event loops; this module owns case selection and
//! translates user operations into the kernel's typed API. The cross-platform
//! `liminalkit` desktop shell is available behind `gui-liminal`.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};

use evidence_adapter_protocol::{AdapterJobRequest, AdapterResultManifest};
use office_core::{
    AppearanceType, COMMON_LANGUAGES, CaseDocumentCategory, CaseDocumentRevisionRow,
    CaseDocumentSearchHit, CaseDocumentView, ChargeTemplatePack, ChargeTemplateView,
    ChecklistItemStatus, ChecklistStageTemplateView, CivilDate, ClientField, ClientProfile,
    ContactKind, CountDispositionManner, CrossDbOperation, CustodyState, DeadlineOrigin,
    DeadlineRow, DocumentStorageMode, JudgmentView, MatterChecklistItemRow, MatterField,
    MatterLinkRelation, MatterProfile, MatterResolutionDraft, MatterStatus, MentionTag,
    MentionTriageRow, NoteEntry, NoteKind, NoteScope, OfferState, OfficeFixture, OfficeSearchHit,
    PossiblePerson, ProposedAppearance, ProposedCaseDocument, ProposedCaseDocumentRevision,
    ProposedChargeTemplate, ProposedChecklistItem, ProposedClient, ProposedClientContact,
    ProposedCourt, ProposedDeadline, ProposedJudgment, ProposedMatter, ProposedNote,
    ResolutionResult, Sex, UpcomingDeadlines, office_vault_root_beside,
};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    AcousticEventCandidateRow, AcousticReadiness, AdvocacyKind, AuthoredCharge,
    AuthoredElementMapping, AuthoredEntity, AuthoredLink, AuthoredProposition, CaptionCandidateRow,
    CaptionReadiness, CaseDigest, CaseId, CaseStanding, ClientSheet, CollationEntry,
    CollationIndex, ContentForm, ContentInterpretation, CourtDocket, CrossCaseEntityMatch,
    DemoFixture, DiarizationReadiness, DiarizeCandidateRow, DisclosureRestriction,
    DiscoveryDropPlan, DiscoveryItem, DocketRow, DropIntakeOutcome, EdgeKind, ElementAssessment,
    ElementRow, EnrichmentField, EnrichmentPassage, EnrichmentSession, EnrichmentSource,
    EnrichmentValue, EntityCandidate, EntityKind, ExportAudience, IntakeArtifact,
    IntakeBatchItemRecord, IntakeBatchSummary, IntakeJob, InterpretationBatch,
    InterpretationTarget, IssueWorkspace, KeyframeHit, Materiality, NewIntakeJob, NodeKind,
    NodeRef, NormalizedBatch, OcrReadiness, OfficeDesk, OpenedProduction, Overview, PendingInput,
    PerceptionBasis, PreviewDescriptor, ProductionArrivalSummary,
    ProposedAdvocacyItem, ProposedAnnotation, ProposedBrief, ProposedCase, ProposedCharge,
    ProposedContentGroup, ProposedElementMapping, ProposedEntity, ProposedInterpretation,
    ProposedLink, ProposedOccurrence, ProposedProduction, ProposedProposition,
    ProposedSourceProfile, PropositionPacket, ReviewDecision, ReviewEvent, ReviewQueueItem,
    ReviewState, ReviewTarget, IndexCoverage, SceneOcrCandidateRow, SearchHit, SearchPage,
    SearchRequest, SourceAlignmentSummary, SourceLocation, SourceProfile, Store,
    SuggestionKind, SyncCandidateRow, TemporalStance, TimeEntry, TimelineEntry,
    VisualIndexCandidate, VisualReadiness, VisualSearchHit, WitnessStatement, WorkProductVersion,
    enqueue_audio_diarize_job, enqueue_audio_events_job, enqueue_source_processing,
    enqueue_video_caption_job, enqueue_video_embed_job, enqueue_video_scene_ocr_job,
    enqueue_video_sync_job, existing_drop_production, ingest_drop_plan, ingest_drop_plan_with_ocr,
    ingest_drop_plan_with_profiles, intake_artifacts_root, render_disclosable_html,
    render_work_file_html, scan_discovery_paths,
};

#[cfg(feature = "gui-liminal")]
pub mod liminal;

/// Result returned by the frontend-neutral application layer.
pub type GuiResult<T> = std::result::Result<T, GuiError>;

/// A user-facing GUI operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiError {
    message: String,
}

impl GuiError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for GuiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message.fmt(formatter)
    }
}

impl std::error::Error for GuiError {}

impl From<crate::Error> for GuiError {
    fn from(error: crate::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<office_core::Error> for GuiError {
    fn from(error: office_core::Error) -> Self {
        Self::new(error.to_string())
    }
}

impl From<serde_json::Error> for GuiError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(format!("JSON error: {error}"))
    }
}

impl From<std::io::Error> for GuiError {
    fn from(error: std::io::Error) -> Self {
        Self::new(format!("file error: {error}"))
    }
}

/// Case read models available from every native frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceView {
    /// Counts and workflow state.
    Overview,
    /// Element-by-element structural standing.
    Standing,
    /// Production and completeness ledger.
    Discovery,
    /// Charge-element evidence matrix.
    Elements,
    /// Lane-preserving contested timeline.
    Timeline,
    /// Source-grounded time and location collation index.
    Collation,
    /// Privileged issue workspaces.
    Issues,
    /// Charged and alternative offense comparison.
    Offenses,
    /// Records waiting for a named reviewer.
    ReviewQueue,
    /// Append-only review decisions.
    ReviewHistory,
    /// Fixed source-linked workspace around each contested proposition.
    Packets,
    /// Deterministic, template-rendered, source-linked layered digest.
    Digest,
}

impl WorkspaceView {
    /// Every view, in the order a case is usually read.
    pub const ALL: [Self; 12] = [
        Self::Overview,
        Self::Standing,
        Self::Discovery,
        Self::Elements,
        Self::Timeline,
        Self::Collation,
        Self::Issues,
        Self::Offenses,
        Self::ReviewQueue,
        Self::ReviewHistory,
        Self::Packets,
        Self::Digest,
    ];

    /// Stable label used by native navigation controls.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Standing => "Case standing",
            Self::Discovery => "Discovery ledger",
            Self::Elements => "Element matrix",
            Self::Timeline => "Contested timeline",
            Self::Collation => "Time & Place Index",
            Self::Issues => "Issue workspaces",
            Self::Offenses => "Offense comparison",
            Self::ReviewQueue => "Review queue",
            Self::ReviewHistory => "Review history",
            Self::Packets => "Proposition packets",
            Self::Digest => "Case digest",
        }
    }
}

/// Typed authoring operations exposed by the compact JSON authoring panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorKind {
    /// Contested factual proposition.
    Proposition,
    /// Typed relationship between two case nodes.
    Link,
    /// Person, organization, object, or location.
    Entity,
    /// Charge with ordered statutory elements.
    Charge,
    /// Privileged advocacy/work-product item.
    WorkProduct,
    /// Privileged annotation on a case node.
    Note,
    /// Posture-specific client decision brief.
    Brief,
    /// Proposition-to-element assessment.
    ElementMapping,
    /// Accounts of one occurrence, assembled into a single event.
    Occurrence,
}

impl AuthorKind {
    /// All authoring kinds in the order shown by native frontends.
    pub const ALL: [Self; 9] = [
        Self::Proposition,
        Self::Link,
        Self::Entity,
        Self::Charge,
        Self::WorkProduct,
        Self::Note,
        Self::Brief,
        Self::ElementMapping,
        Self::Occurrence,
    ];

    /// Stable label used by the authoring-kind selector.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Proposition => "proposition",
            Self::Link => "link",
            Self::Entity => "entity",
            Self::Charge => "charge",
            Self::WorkProduct => "work product",
            Self::Note => "note",
            Self::Brief => "brief",
            Self::ElementMapping => "element mapping",
            Self::Occurrence => "occurrence",
        }
    }

    /// Finds a kind from its stable frontend label.
    pub fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.label() == label)
    }

    /// Returns an editable JSON template for this operation.
    pub fn template(self) -> &'static str {
        match self {
            Self::Proposition => {
                r#"{
  "text": "State the contested proposition",
  "author": "Reviewer name"
}"#
            }
            Self::Link => {
                r#"{
  "from": { "kind": "content", "id": "content-id" },
  "relation": "supports",
  "to": { "kind": "proposition", "id": "proposition-id" },
  "rationale": "Why this relationship holds",
  "author": "Reviewer name"
}"#
            }
            Self::Entity => {
                r#"{
  "kind": "person",
  "display_name": "Full name",
  "is_client": false,
  "notes": null
}"#
            }
            Self::Charge => {
                r#"{
  "label": "Offense label",
  "citation": "citation",
  "posture": "charged",
  "grade": null,
  "elements": [
    { "text": "First statutory element" }
  ]
}"#
            }
            Self::WorkProduct => {
                r#"{
  "kind": "legal_issue",
  "title": "Issue title",
  "body": "Privileged analysis",
  "status": "open",
  "author": "Attorney name"
}"#
            }
            Self::Note => {
                r#"{
  "target": { "kind": "content", "id": "content-id" },
  "body": "Privileged note",
  "author": "Attorney name"
}"#
            }
            Self::Brief => {
                r#"{
  "posture": "motions",
  "summary": "Summary",
  "strengths": "Structural support to discuss",
  "risks": "Material risks",
  "unresolved_questions": "Open questions",
  "client_topics": "Topics for the client",
  "author": "Attorney name"
}"#
            }
            Self::ElementMapping => {
                r#"{
  "element_id": "element-id",
  "proposition_id": "proposition-id",
  "assessment": "uncertain",
  "notes": "Why it bears this way",
  "author": "Attorney name"
}"#
            }
            Self::Occurrence => {
                r#"{
  "label": "What happened, neutrally",
  "lane": "recorded",
  "raw_time": null,
  "normalized_start": null,
  "time_basis": null,
  "location_text": null,
  "passage_ids": ["content-id-one", "content-id-two"],
  "rationale": "Why these accounts describe one occurrence",
  "author": "Reviewer name"
}"#
            }
        }
    }
}

/// Platform-neutral state and operations for one database-backed workspace.
///
/// Single authoritative context for the currently open matter or standalone
/// evidence case.
///
/// Every case-scoped viewer, search, citation, note, and discovery import
/// binds explicitly to this context so switching to an unlinked matter can
/// never expose or import into a previous matter's evidence case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseContext {
    /// Owning client identifier when an office matter is open.
    pub client_id: Option<String>,
    /// Open office matter identifier, if any.
    pub matter_id: Option<String>,
    /// Display caption of the open matter or standalone evidence case.
    pub label: String,
    /// Linked evidence case identifier when present and valid in `evidence.sqlite`.
    pub evidence_case_id: Option<CaseId>,
    /// Named `evidence_case_id` that `office.sqlite` references when that case
    /// is missing from `evidence.sqlite`.
    pub missing_evidence_case_id: Option<String>,
}

/// Summary returned by [`Workspace::reconcile_cross_db_operations`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconciliationReport {
    /// Number of pending/failed operations reconciled successfully.
    pub completed: usize,
    /// Operations that still could not be reconciled, with their latest error.
    pub remaining_failures: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum CrossDbPayload {
    EnsureEvidenceCase {
        matter_id: String,
        case_id: String,
        name: String,
        reference: Option<String>,
        jurisdiction: Option<String>,
    },
    SyncJudgmentCounts {
        matter_id: String,
        entered_on: String,
        counts: Vec<SyncedJudgmentCount>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SyncedJudgmentCount {
    evidence_charge_id: String,
    posture: String,
    disposition: String,
    amended_statute: Option<String>,
    amended_grade: Option<String>,
}

/// A workspace holds both halves of the product: the evidence kernel, and the
/// office beside it. They never share a transaction and there is no foreign key
/// between them — this struct is simply the place that has both open, the same
/// way [`OfficeDesk`](crate::OfficeDesk) is one level down.
pub struct Workspace {
    database: Option<PathBuf>,
    store: Store,
    cases: Vec<(CaseId, String)>,
    active_case: Option<usize>,
    active_context: Option<CaseContext>,
    enrichment: Option<EnrichmentSession>,
    office: Option<OfficeDesk>,
    acting_user: Option<ActingUser>,
    pane: Pane,
    docket_date: String,
    docket: Option<CourtDocket>,
    deadlines: Option<UpcomingDeadlines>,
}

impl Workspace {
    /// Opens (and, when absent, initializes) a case database with its sibling office store.
    pub fn open(path: impl AsRef<Path>) -> GuiResult<Self> {
        let path = path.as_ref();
        let store = Store::open(path)?;
        Self::with_store(Some(path.to_path_buf()), store, true)
    }

    /// Opens ONLY the evidence database (used by standalone `gideon-intake`),
    /// never opening or creating `office.sqlite`.
    pub fn open_evidence_only(path: impl AsRef<Path>) -> GuiResult<Self> {
        let path = path.as_ref();
        let store = Store::open(path)?;
        Self::with_store(Some(path.to_path_buf()), store, false)
    }

    /// Creates an in-memory workspace, primarily for fixtures and tests.
    pub fn in_memory() -> GuiResult<Self> {
        Self::with_store(None, Store::in_memory()?, true)
    }

    fn with_store(database: Option<PathBuf>, store: Store, open_office: bool) -> GuiResult<Self> {
        let cases = docket_pairs(&store)?;
        let active_case = (!cases.is_empty()).then_some(0);
        // The office is a separate file beside the case database, and its
        // absence is not fatal: every evidence surface still reads, and the
        // Court pane says why it is empty rather than refusing to open.
        let office = if !open_office {
            None
        } else {
            match &database {
                Some(path) => OfficeDesk::open(OfficeDesk::beside(path)).ok(),
                None => OfficeDesk::in_memory().ok(),
            }
        };
        let docket_date = office
            .as_ref()
            .and_then(|desk| desk.today().ok())
            .unwrap_or_default();
        let mut workspace = Self {
            database,
            store,
            cases,
            active_case,
            active_context: None,
            enrichment: None,
            office,
            acting_user: None,
            pane: Pane::Court,
            docket_date,
            docket: None,
            deadlines: None,
        };
        // Retry any interrupted cross-database operations automatically on open.
        let _ = workspace.reconcile_cross_db_operations();
        Ok(workspace)
    }

    /// Database path, absent only for an in-memory workspace.
    pub fn database(&self) -> Option<&Path> {
        self.database.as_deref()
    }

    /// Cases as `(stable identifier, display name)` pairs.
    pub fn cases(&self) -> &[(CaseId, String)] {
        &self.cases
    }

    /// Index of the active case.
    pub const fn active_case_index(&self) -> Option<usize> {
        self.active_case
    }

    /// Active case as its stable identifier and display name.
    pub fn active_case(&self) -> Option<&(CaseId, String)> {
        self.active_case.and_then(|index| self.cases.get(index))
    }

    /// Authoritative context for the currently open matter or standalone case.
    pub fn active_context(&self) -> Option<&CaseContext> {
        self.active_context.as_ref()
    }

    /// Clears the active evidence case selection without discarding the open
    /// office matter, preventing stale cross-case display or import leakage.
    pub fn clear_active_case(&mut self) {
        self.active_case = None;
        self.enrichment = None;
    }

    /// Clears both the authoritative context and active evidence selection
    /// (for example when returning to the caseload list or Today docket).
    pub fn clear_context(&mut self) {
        self.active_context = None;
        self.clear_active_case();
    }

    /// Selects a case by its index in [`Self::cases`].
    pub fn select_case(&mut self, index: usize) -> GuiResult<()> {
        if index >= self.cases.len() {
            return Err(GuiError::new(format!("case index {index} does not exist")));
        }
        self.active_case = Some(index);
        self.enrichment = None;
        Ok(())
    }

    /// Selects a standalone evidence case (no office matter) as the
    /// authoritative workspace context.
    pub fn select_standalone_case_context(&mut self, case_id: &CaseId) -> GuiResult<CaseContext> {
        self.refresh_cases()?;
        let index = self
            .cases
            .iter()
            .position(|(id, _)| id == case_id)
            .ok_or_else(|| GuiError::new(format!("evidence case `{}` does not exist", case_id.0)))?;
        let label = self.cases[index].1.clone();
        self.select_case(index)?;
        let ctx = CaseContext {
            client_id: None,
            matter_id: None,
            label,
            evidence_case_id: Some(case_id.clone()),
            missing_evidence_case_id: None,
        };
        self.active_context = Some(ctx.clone());
        Ok(ctx)
    }

    /// Opens a new empty case from a JSON payload and selects it.
    ///
    /// An empty payload opens an untitled case with an initial production so
    /// intake can attach originals without a fixture.
    pub fn open_case_json(&mut self, payload: &str) -> GuiResult<String> {
        let proposal = if payload.trim().is_empty() {
            ProposedCase {
                id: None,
                name: "Untitled case".to_owned(),
                reference: None,
                jurisdiction: None,
                production: None,
            }
        } else {
            serde_json::from_str(payload)?
        };
        let opened = self.store.open_case(&proposal)?;
        self.refresh_cases()?;
        if let Some(index) = self
            .cases
            .iter()
            .position(|(candidate, _)| candidate.0 == opened.id)
        {
            self.active_case = Some(index);
        }
        self.enrichment = None;
        formatted(&opened)
    }

    /// Seeds one curated demonstration case and selects it.
    pub fn seed(&mut self, fixture: DemoFixture) -> GuiResult<CaseId> {
        let id = fixture.seed(&mut self.store)?;
        self.refresh_cases()?;
        self.active_case = self
            .cases
            .iter()
            .position(|(candidate, _)| candidate == &id);
        self.enrichment = None;
        Ok(id)
    }

    /// Imports one already-normalized adapter batch from JSON.
    pub fn import_json(&mut self, json: &str) -> GuiResult<String> {
        let batch: NormalizedBatch = serde_json::from_str(json)?;
        self.store.import_normalized(&batch)?;
        self.refresh_cases()?;
        if let Some(index) = self
            .cases
            .iter()
            .position(|(candidate, _)| candidate == &batch.case_id)
        {
            self.active_case = Some(index);
        }
        Ok(format!(
            "Imported {} source(s) into {}.",
            batch.sources.len(),
            batch.case_id
        ))
    }

    /// Imports a human-authored interpretation batch from JSON.
    pub fn import_interpretations_json(&mut self, json: &str) -> GuiResult<String> {
        let batch: InterpretationBatch = serde_json::from_str(json)?;
        if &batch.case_id != self.active_case_id()? {
            return Err(GuiError::new(
                "interpretation batch belongs to a different case",
            ));
        }
        self.store.import_interpretations(&batch)?;
        Ok(format!(
            "Imported {} source profile(s), {} group(s), and {} interpretation(s).",
            batch.source_profiles.len(),
            batch.content_groups.len(),
            batch.interpretations.len()
        ))
    }

    /// Lists the case's originals with how much of each has been read.
    pub fn enrichment_sources(&self) -> GuiResult<Vec<EnrichmentSource>> {
        Ok(self.store.enrichment_sources(self.active_case_id()?)?)
    }

    /// Reads the current source profile, when one has been written.
    pub fn source_profile(&self, source_id: &str) -> GuiResult<Option<SourceProfile>> {
        Ok(self
            .store
            .current_source_profile(self.active_case_id()?, source_id)?)
    }

    /// Writes one source-profile version and refreshes any open sweep.
    ///
    /// This is the decide-once screen: the role, author, creation date and
    /// default reading entered here are inherited by every passage in the
    /// source, so a sweep only has to touch the exceptions.
    ///
    /// Profiles are versioned by superseding rather than overwriting, and the
    /// screen edits "the profile of this source" rather than one version of
    /// it, so a save that names no predecessor supersedes whichever version is
    /// current. The earlier version stays readable.
    pub fn save_source_profile(&mut self, profile: &ProposedSourceProfile) -> GuiResult<String> {
        let case_id = self.active_case_id()?.clone();
        if profile.created_by.trim().is_empty() || profile.created_by.starts_with("suggest:") {
            return Err(GuiError::new(
                "a source profile must name the person who decided it",
            ));
        }
        let mut profile = profile.clone();
        if profile.supersedes_profile_id.is_none() {
            profile.supersedes_profile_id = self
                .store
                .current_source_profile(&case_id, &profile.source_id)?
                .map(|current| current.id);
        }
        let profile = &profile;
        let written = self.store.append_source_profile(&case_id, profile)?;
        if let Some(session) = self.enrichment.as_mut()
            && session.source_id == profile.source_id
        {
            session.rows = self
                .store
                .enrichment_passages(&case_id, &session.source_id)?;
            session.cursor = session.cursor.min(session.rows.len().saturating_sub(1));
        }
        json(&written)
    }

    /// Offers the case's entities for `@` autocomplete, nearest match first.
    pub fn entity_candidates(&self, prefix: &str, limit: u32) -> GuiResult<Vec<EntityCandidate>> {
        Ok(self
            .store
            .entity_candidates(self.active_case_id()?, prefix, limit)?)
    }

    /// Creates one entity from inside `@` autocomplete.
    ///
    /// `possibly_same_as` records the reviewer's doubt rather than resolving
    /// it: the two records stay two records, joined by an unreviewed
    /// `possibly_same_person` edge that says a person raised the question.
    pub fn create_entity(
        &mut self,
        display_name: &str,
        kind: EntityKind,
        actor: &str,
        possibly_same_as: Option<&str>,
    ) -> GuiResult<AuthoredEntity> {
        let case_id = self.active_case_id()?.clone();
        let actor = actor.trim();
        if actor.is_empty() || actor.starts_with("suggest:") {
            return Err(GuiError::new(
                "creating an entity requires the name of the person making the decision",
            ));
        }
        let entity = self.store.record_entity(
            &case_id,
            &ProposedEntity {
                id: None,
                kind,
                display_name: display_name.to_owned(),
                is_client: false,
                notes: None,
            },
        )?;
        if let Some(other) = possibly_same_as.map(str::trim).filter(|id| !id.is_empty()) {
            self.store.link_evidence(
                &case_id,
                &ProposedLink {
                    id: None,
                    from: NodeRef {
                        kind: NodeKind::Entity,
                        id: entity.id.clone(),
                    },
                    relation: crate::EdgeKind::PossiblySamePerson,
                    to: NodeRef {
                        kind: NodeKind::Entity,
                        id: other.to_owned(),
                    },
                    rationale: format!(
                        "Entered as a separate record during enrichment; `{}` may be the same \
                         person and the two are not merged.",
                        entity.display_name
                    ),
                    author: actor.to_owned(),
                },
            )?;
        }
        Ok(entity)
    }

    /// Runs only the deterministic enrichment rules over the active case.
    ///
    /// Candidates cost one key to accept and one to refuse, so they are worth
    /// producing before a sweep rather than during it.
    pub fn suggest_enrichment(&mut self) -> GuiResult<String> {
        let case_id = self.active_case_id()?.clone();
        let kinds = SuggestionKind::ALL
            .into_iter()
            .filter(|kind| kind.is_enrichment())
            .collect::<Vec<_>>();
        json(&self.store.suggest(&case_id, &kinds)?)
    }

    /// Opens one source in the platform-neutral keyboard enrichment workspace.
    pub fn open_enrichment(&mut self, source_id: &str, actor: &str) -> GuiResult<()> {
        let actor = actor.trim();
        if actor.is_empty() || actor.starts_with("suggest:") {
            return Err(GuiError::new(
                "enrichment requires the name of the person making decisions",
            ));
        }
        let case_id = self.active_case_id()?.clone();
        let rows = self.store.enrichment_passages(&case_id, source_id)?;
        if rows.is_empty() {
            return Err(GuiError::new(format!(
                "source `{source_id}` has no active passages"
            )));
        }
        self.enrichment = Some(EnrichmentSession {
            source_id: source_id.to_owned(),
            actor: actor.to_owned(),
            field: EnrichmentField::ContentForm,
            rows,
            cursor: 0,
            visual_mark: None,
            last_value: None,
            sticky_time_basis: None,
            pending_input: None,
            command_mode: false,
            keystrokes: 0,
        });
        Ok(())
    }

    /// Current enrichment session for native frontends and test harnesses.
    pub const fn enrichment_session(&self) -> Option<&EnrichmentSession> {
        self.enrichment.as_ref()
    }

    /// Locator-synchronized preview for the selected enrichment passage.
    pub fn enrichment_preview(&self) -> GuiResult<PreviewDescriptor> {
        let session = self
            .enrichment
            .as_ref()
            .ok_or_else(|| GuiError::new("No enrichment source is open."))?;
        let passage = session
            .selected()
            .ok_or_else(|| GuiError::new("The enrichment source has no selected passage."))?;
        Ok(self
            .store
            .preview_descriptor(self.active_case_id()?, passage)?)
    }

    /// Applies one physical key from the enrichment grammar.
    pub fn enrichment_key(&mut self, key: &str) -> GuiResult<String> {
        self.with_enrichment(|store, case_id, session| {
            session.keystrokes = session.keystrokes.saturating_add(1);
            session.pending_input = None;
            match key {
                "j" | "Down" => session.move_by(1),
                "k" | "Up" => session.move_by(-1),
                "J" => session.move_to_work(true),
                "K" => session.move_to_work(false),
                "F2" => session.field = EnrichmentField::ContentForm,
                "F3" => session.field = EnrichmentField::Speaker,
                "F4" => session.field = EnrichmentField::AttributedPerson,
                "F5" => session.field = EnrichmentField::TemporalStance,
                "F6" => session.field = EnrichmentField::Time,
                "F7" => session.field = EnrichmentField::Location,
                "F8" => session.field = EnrichmentField::PerceptionBasis,
                "Esc" => session.command_mode = true,
                "v" => session.visual_mark = Some(session.cursor),
                "Enter" => accept_candidate(store, case_id, session)?,
                "x" => reject_candidate(store, case_id, session)?,
                "." => {
                    let value = session.last_value.clone().ok_or_else(|| {
                        GuiError::new("No enrichment value has been entered yet.")
                    })?;
                    apply_value(store, case_id, session, value, ApplyRange::One)?;
                }
                "n" => apply_value(
                    store,
                    case_id,
                    session,
                    EnrichmentValue::Materiality(Materiality::Boilerplate),
                    ApplyRange::One,
                )?,
                "@" => session.pending_input = Some(PendingInput::Entity),
                "t" => session.pending_input = Some(PendingInput::Time),
                "s" => session.pending_input = Some(PendingInput::Span),
                "/" => session.pending_input = Some(PendingInput::Search),
                "g" => group_with_next(store, case_id, session)?,
                "p" => set_nearest_reporting_parent(store, case_id, session)?,
                "u" if session.command_mode => undo_last(store, case_id, session)?,
                "?" => {}
                candidate => {
                    let is_shifted = candidate.chars().count() == 1
                        && candidate.chars().next().is_some_and(char::is_uppercase);
                    let lowered = candidate.to_ascii_lowercase();
                    let value = value_for_key(session.field, &lowered).ok_or_else(|| {
                        GuiError::new(format!(
                            "Key `{candidate}` has no value in the {:?} sweep.",
                            session.field
                        ))
                    })?;
                    let range = if let Some(mark) = session.visual_mark.take() {
                        ApplyRange::Between(mark, session.cursor)
                    } else if is_shifted {
                        ApplyRange::PageToEnd
                    } else {
                        ApplyRange::One
                    };
                    apply_value(store, case_id, session, value, range)?;
                }
            }
            json(session)
        })
    }

    /// Completes an `@` entity selection for the current speaker/attribution/location field.
    pub fn enrichment_submit_entity(&mut self, entity_id: &str) -> GuiResult<String> {
        self.with_enrichment(|store, case_id, session| {
            session.keystrokes = session.keystrokes.saturating_add(1);
            if session.pending_input != Some(PendingInput::Entity) {
                return Err(GuiError::new("The enrichment workspace is not awaiting an entity."));
            }
            let value = match session.field {
                EnrichmentField::Speaker => EnrichmentValue::Speaker(entity_id.to_owned()),
                EnrichmentField::AttributedPerson => {
                    EnrichmentValue::AttributedPerson(entity_id.to_owned())
                }
                EnrichmentField::Location => EnrichmentValue::LocationEntity(entity_id.to_owned()),
                _ => {
                    return Err(GuiError::new(
                        "Entity selection is available only for speaker, attributed person, or location.",
                    ));
                }
            };
            session.pending_input = None;
            apply_value(store, case_id, session, value, ApplyRange::One)?;
            json(session)
        })
    }

    /// Completes a `t` time entry, reusing the session's sticky basis when omitted.
    pub fn enrichment_submit_time(&mut self, entry: &TimeEntry) -> GuiResult<String> {
        self.with_enrichment(|store, case_id, session| {
            session.keystrokes = session.keystrokes.saturating_add(1);
            if session.pending_input != Some(PendingInput::Time) {
                return Err(GuiError::new(
                    "The enrichment workspace is not awaiting a time.",
                ));
            }
            let value = entry.value.trim();
            if value.is_empty() {
                return Err(GuiError::new("Time entry is empty."));
            }
            let selected = session
                .selected()
                .ok_or_else(|| GuiError::new("No passage is selected."))?;
            let mut proposal = snapshot(selected, &session.actor);
            let value = if entry.approximate {
                format!("~{value}")
            } else {
                value.to_owned()
            };
            if entry.asserted {
                proposal.asserted_start = Some(value);
                proposal
                    .field_provenance
                    .insert("asserted_start".to_owned(), "entered".to_owned());
            } else {
                let basis = entry
                    .basis
                    .as_deref()
                    .map(str::trim)
                    .filter(|basis| !basis.is_empty())
                    .map(str::to_owned)
                    .or_else(|| session.sticky_time_basis.clone())
                    .ok_or_else(|| {
                        GuiError::new("Normalized time requires an alignment basis for this sweep.")
                    })?;
                proposal.normalized_start = Some(value);
                proposal.time_alignment_basis = Some(basis.clone());
                proposal
                    .field_provenance
                    .insert("normalized_start".to_owned(), "entered".to_owned());
                session.sticky_time_basis = Some(basis);
            }
            store.append_interpretation(case_id, &proposal)?;
            refresh_enrichment(store, case_id, session)?;
            session.pending_input = None;
            session.advance();
            json(session)
        })
    }

    /// Completes a location entry with the wording the source used.
    pub fn enrichment_submit_location(&mut self, text: &str) -> GuiResult<String> {
        let value = EnrichmentValue::Location(text.to_owned());
        self.with_enrichment(|store, case_id, session| {
            session.keystrokes = session.keystrokes.saturating_add(1);
            if session.field != EnrichmentField::Location {
                return Err(GuiError::new(
                    "Location text belongs to the location sweep (F7).",
                ));
            }
            session.pending_input = None;
            apply_value(store, case_id, session, value, ApplyRange::One)?;
            json(session)
        })
    }

    /// Moves the sweep cursor to one row, as a click or a find does.
    ///
    /// It costs a keystroke like `j` does: reaching a passage is work whether
    /// the reviewer walked to it or pointed at it, and the throughput budget
    /// would flatter itself if pointing were free.
    pub fn enrichment_select(&mut self, index: usize) -> GuiResult<String> {
        self.with_enrichment(|_, _, session| {
            if index >= session.rows.len() {
                return Err(GuiError::new("That passage is not in this source."));
            }
            session.keystrokes = session.keystrokes.saturating_add(1);
            session.pending_input = None;
            session.cursor = index;
            json(session)
        })
    }

    /// Renders the open sweep as grid rows for a native frontend.
    pub fn enrichment_rows(&self) -> GuiResult<Vec<EnrichmentRow>> {
        let session = self
            .enrichment
            .as_ref()
            .ok_or_else(|| GuiError::new("No enrichment source is open."))?;
        Ok(session
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| EnrichmentRow::of(index, row, session.field))
            .collect())
    }

    /// Completes an `s` sub-span selection using UTF-8 byte offsets.
    pub fn enrichment_submit_span(&mut self, start: u32, end: u32) -> GuiResult<String> {
        self.with_enrichment(|store, case_id, session| {
            session.keystrokes = session.keystrokes.saturating_add(1);
            if session.pending_input != Some(PendingInput::Span) {
                return Err(GuiError::new(
                    "The enrichment workspace is not awaiting a span.",
                ));
            }
            let selected = session
                .selected()
                .ok_or_else(|| GuiError::new("No passage is selected."))?;
            let target = InterpretationTarget::Content {
                id: selected.content_id.clone(),
            };
            let current = store.current_interpretation(case_id, &target, Some(start), Some(end))?;
            let mut proposal = snapshot(selected, &session.actor);
            proposal.char_start = Some(start);
            proposal.char_end = Some(end);
            proposal.supersedes_interpretation_id = current.map(|item| item.id);
            store.append_interpretation(case_id, &proposal)?;
            refresh_enrichment(store, case_id, session)?;
            session.pending_input = None;
            json(session)
        })
    }

    fn with_enrichment<T>(
        &mut self,
        operation: impl FnOnce(&mut Store, &CaseId, &mut EnrichmentSession) -> GuiResult<T>,
    ) -> GuiResult<T> {
        let case_id = self.active_case_id()?.clone();
        let mut session = self
            .enrichment
            .take()
            .ok_or_else(|| GuiError::new("No enrichment source is open."))?;
        let result = operation(&mut self.store, &case_id, &mut session);
        self.enrichment = Some(session);
        result
    }

    /// Productions available to receive intake for the selected case.
    pub fn productions(&self) -> GuiResult<Vec<OpenedProduction>> {
        Ok(self.store.productions(self.active_case_id()?)?)
    }

    /// Open a production on the selected case.
    pub fn open_production(&mut self, label: &str) -> GuiResult<OpenedProduction> {
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.open_production(
            &case_id,
            &ProposedProduction {
                id: None,
                label: label.to_owned(),
                received_at: None,
                producing_party: None,
                notes: None,
            },
        )?)
    }

    /// Persist one fully resolved adapter request.
    pub fn queue_intake(&mut self, request: &AdapterJobRequest) -> GuiResult<IntakeJob> {
        if request.case_id != self.active_case_id()?.0 {
            return Err(GuiError::new("intake request belongs to a different case"));
        }
        let request_json = serde_json::to_string_pretty(request)?;
        Ok(self
            .store
            .enqueue_intake_job(&NewIntakeJob { request_json })?)
    }

    /// Queue rows for the selected case.
    pub fn intake_jobs(&self) -> GuiResult<Vec<IntakeJob>> {
        Ok(self.store.intake_jobs(self.active_case_id()?)?)
    }

    /// Retained artifacts for one queue row.
    pub fn intake_artifacts(&self, job_id: &str) -> GuiResult<Vec<IntakeArtifact>> {
        Ok(self.store.intake_artifacts(job_id)?)
    }

    /// Retry a failed/interrupted row with its new immutable attempt request.
    pub fn retry_intake(
        &mut self,
        job_id: &str,
        request: &AdapterJobRequest,
    ) -> GuiResult<IntakeJob> {
        Ok(self
            .store
            .retry_intake_job(job_id, &serde_json::to_string_pretty(request)?)?)
    }

    /// Whether switching away would hide an actively running process/import.
    pub fn has_active_intake(&self) -> GuiResult<bool> {
        Ok(self.store.has_active_intake()?)
    }

    /// Commit an adapter manifest, exposed for platform coordinators/tests.
    pub fn commit_intake(
        &mut self,
        job_id: &str,
        manifest: &AdapterResultManifest,
    ) -> GuiResult<()> {
        self.store.commit_intake_result(job_id, manifest)?;
        Ok(())
    }

    /// Score-free chronological finder hits selected with a caller-provided
    /// text embedding in the exact stored model space.
    pub fn search_frames(
        &self,
        model: &str,
        vector: &[f32],
        limit: u32,
    ) -> GuiResult<Vec<KeyframeHit>> {
        Ok(self
            .store
            .search_keyframes(self.active_case_id()?, model, vector, limit)?)
    }

    /// Stored visual finder model spaces for the selected case.
    pub fn keyframe_models(&self) -> GuiResult<Vec<String>> {
        Ok(self.store.keyframe_models(self.active_case_id()?)?)
    }

    /// Current hash-verified path record for one source.
    pub fn source_location(&self, source_id: &str) -> GuiResult<SourceLocation> {
        Ok(self.store.source_location(source_id)?)
    }

    /// Registered SHA-256 of one source's untouched original, when known.
    pub fn source_sha256(&self, source_id: &str) -> GuiResult<Option<String>> {
        let case_id = self.active_case_id()?.clone();
        Ok(self
            .store
            .source_identity(&case_id, source_id)
            .ok()
            .map(|(_, _, _, sha256, _)| sha256))
    }

    /// One ranked, faceted full-text search page over the selected case.
    pub fn search_page(&self, request: &SearchRequest) -> GuiResult<SearchPage> {
        Ok(self.store.search_page(self.active_case_id()?, request)?)
    }

    /// How much of the selected case the search index actually covers.
    pub fn index_coverage(&self) -> GuiResult<IndexCoverage> {
        Ok(self.store.index_coverage(self.active_case_id()?)?)
    }

    /// Renders one case read model as presentation-ready text.
    pub fn render(&self, view: WorkspaceView) -> GuiResult<String> {
        let case_id = self.active_case_id()?;
        match view {
            WorkspaceView::Overview => formatted(&self.store.overview(case_id)?),
            WorkspaceView::Standing => formatted(&self.store.case_standing(case_id)?),
            WorkspaceView::Discovery => formatted(&self.store.discovery_ledger(case_id)?),
            WorkspaceView::Elements => formatted(&self.store.element_matrix(case_id)?),
            WorkspaceView::Timeline => formatted(&self.store.contested_timeline(case_id)?),
            WorkspaceView::Collation => Ok(collation_text(&self.store.collation_index(case_id)?)),
            WorkspaceView::Issues => formatted(&self.store.issue_workspaces(case_id)?),
            WorkspaceView::Offenses => formatted(&self.store.offense_comparison(case_id)?),
            WorkspaceView::ReviewQueue => formatted(&self.store.review_queue(case_id)?),
            WorkspaceView::ReviewHistory => formatted(&self.store.review_history(case_id, None)?),
            WorkspaceView::Packets => Ok(packets_text(&self.store.proposition_packets(case_id)?)),
            WorkspaceView::Digest => Ok(digest_text(
                &self.store.case_digest(case_id, ExportAudience::WorkFile)?,
            )),
        }
    }

    /// Searches source-grounded case content.
    pub fn search(&self, query: &str, limit: u32) -> GuiResult<String> {
        formatted(&self.store.search(self.active_case_id()?, query, limit)?)
    }

    /// Runs every deterministic analyzer and returns proposals plus findings.
    pub fn suggest_all(&mut self) -> GuiResult<String> {
        let case_id = self.active_case_id()?.clone();
        formatted(&self.store.suggest(&case_id, &SuggestionKind::ALL)?)
    }

    /// Applies one named human review decision.
    pub fn review(
        &mut self,
        target: ReviewTarget,
        target_id: String,
        to_state: ReviewState,
        actor: String,
        basis: Option<String>,
        locator: Option<String>,
    ) -> GuiResult<String> {
        let case_id = self.active_case_id()?.clone();
        let decision = ReviewDecision {
            target,
            target_id,
            to_state,
            actor,
            basis,
            verified_against_locator: locator,
        };
        formatted(&self.store.apply_review(&case_id, &decision)?)
    }

    /// Parses a typed authoring payload and writes it through the kernel API.
    pub fn author_json(&mut self, kind: AuthorKind, payload: &str) -> GuiResult<String> {
        let case_id = self.active_case_id()?.clone();
        match kind {
            AuthorKind::Proposition => {
                let value: ProposedProposition = serde_json::from_str(payload)?;
                formatted(&self.store.author_proposition(&case_id, &value)?)
            }
            AuthorKind::Link => {
                let value: ProposedLink = serde_json::from_str(payload)?;
                formatted(&self.store.link_evidence(&case_id, &value)?)
            }
            AuthorKind::Entity => {
                let value: ProposedEntity = serde_json::from_str(payload)?;
                formatted(&self.store.record_entity(&case_id, &value)?)
            }
            AuthorKind::Charge => {
                let value: ProposedCharge = serde_json::from_str(payload)?;
                formatted(&self.store.record_charge(&case_id, &value)?)
            }
            AuthorKind::WorkProduct => {
                let value: ProposedAdvocacyItem = serde_json::from_str(payload)?;
                formatted(&self.store.author_advocacy_item(&case_id, &value)?)
            }
            AuthorKind::Note => {
                let value: ProposedAnnotation = serde_json::from_str(payload)?;
                formatted(&self.store.annotate(&case_id, &value)?)
            }
            AuthorKind::Brief => {
                let value: ProposedBrief = serde_json::from_str(payload)?;
                formatted(&self.store.record_brief(&case_id, &value)?)
            }
            AuthorKind::ElementMapping => {
                let value: ProposedElementMapping = serde_json::from_str(payload)?;
                formatted(&self.store.map_element(&case_id, &value)?)
            }
            AuthorKind::Occurrence => {
                let value: ProposedOccurrence = serde_json::from_str(payload)?;
                formatted(&self.store.author_occurrence(&case_id, &value)?)
            }
        }
    }

    /// Produces a source-linked export as JSON.
    pub fn export(&self, audience: ExportAudience) -> GuiResult<String> {
        json(&self.store.export_case(self.active_case_id()?, audience)?)
    }

    /// Renders an export as readable text for an on-screen preview.
    ///
    /// The artifact written to disk stays JSON — [`Self::export`] and
    /// [`Self::save_export`] are the contract; this is only how a screen shows
    /// what that file will hold.
    pub fn export_preview(&self, audience: ExportAudience) -> GuiResult<String> {
        formatted(&self.store.export_case(self.active_case_id()?, audience)?)
    }

    /// Writes an export to a caller-selected path.
    pub fn save_export(&self, path: impl AsRef<Path>, audience: ExportAudience) -> GuiResult<()> {
        fs::write(path, self.export(audience)?)?;
        Ok(())
    }

    fn refresh_cases(&mut self) -> GuiResult<()> {
        let selected_id = self
            .active_case
            .and_then(|index| self.cases.get(index))
            .map(|(id, _)| id.clone());
        self.cases = docket_pairs(&self.store)?;
        self.active_case = selected_id
            .as_ref()
            .and_then(|selected| self.cases.iter().position(|(id, _)| id == selected))
            .or_else(|| (!self.cases.is_empty()).then_some(0));
        Ok(())
    }

    fn active_case_id(&self) -> GuiResult<&CaseId> {
        self.active_case
            .and_then(|index| self.cases.get(index))
            .map(|(id, _)| id)
            .ok_or_else(|| {
                GuiError::new("No case is selected. Open a case, or seed a demonstration case.")
            })
    }

    // ----- the Court pane ---------------------------------------------------

    /// Which half of the workspace is on screen.
    pub const fn pane(&self) -> Pane {
        self.pane
    }

    /// Switches panes. Nothing is reloaded here; the frontend asks for what the
    /// pane it is showing needs.
    pub const fn set_pane(&mut self, pane: Pane) {
        self.pane = pane;
    }

    /// Whether an office database is open beside the case database.
    pub const fn has_office(&self) -> bool {
        self.office.is_some()
    }

    /// The day the Court pane is showing, in `YYYY-MM-DD`.
    pub fn docket_date(&self) -> &str {
        &self.docket_date
    }

    /// The day's name, so a reader knows a Monday from a Friday at a glance.
    pub fn docket_weekday(&self) -> String {
        self.docket
            .as_ref()
            .map_or_else(String::new, |docket| docket.day.weekday.clone())
    }

    /// Reloads the day on screen: its settings, and what is owed from it.
    pub fn refresh_court(&mut self) -> GuiResult<()> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        if self.docket_date.is_empty() {
            self.docket_date = office.today()?;
        }
        self.docket = Some(office.court_docket(&self.store, &self.docket_date)?);
        self.deadlines = Some(office.upcoming_deadlines(&self.docket_date, DEADLINE_WINDOW_DAYS)?);
        Ok(())
    }

    /// Moves the Court pane to today.
    pub fn docket_today(&mut self) -> GuiResult<()> {
        self.docket_date = self.office.as_ref().ok_or_else(no_office)?.today()?;
        self.refresh_court()
    }

    /// Moves the Court pane a number of days, forward or back.
    pub fn docket_shift_days(&mut self, days: i64) -> GuiResult<()> {
        self.docket_date = self.civil_date()?.add_days(days).to_text();
        self.refresh_court()
    }

    /// Moves the Court pane a number of weeks, forward or back.
    pub fn docket_shift_weeks(&mut self, weeks: i64) -> GuiResult<()> {
        self.docket_date = self.civil_date()?.add_weeks(weeks).to_text();
        self.refresh_court()
    }

    /// Moves the Court pane to a typed day.
    ///
    /// A day that is not a real date is refused here rather than reaching the
    /// office database, which validates the shape of a date string but cannot
    /// tell February the thirtieth from a day that exists.
    pub fn set_docket_date(&mut self, date: &str) -> GuiResult<()> {
        let date = date.trim();
        let parsed = if date.is_empty() || date.eq_ignore_ascii_case("today") {
            return self.docket_today();
        } else {
            CivilDate::parse(date).ok_or_else(|| {
                GuiError::new(format!(
                    "{date:?} is not a day. Dates are written 2026-08-31."
                ))
            })?
        };
        self.docket_date = parsed.to_text();
        self.refresh_court()
    }

    fn civil_date(&self) -> GuiResult<CivilDate> {
        let held = if self.docket_date.is_empty() {
            self.office.as_ref().ok_or_else(no_office)?.today()?
        } else {
            self.docket_date.clone()
        };
        CivilDate::parse(&held)
            .ok_or_else(|| GuiError::new(format!("{held:?} is not a day the calendar can move.")))
    }

    /// The docket, flattened to what a grid paints.
    pub fn docket_rows(&self) -> Vec<DocketGridRow> {
        self.docket
            .as_ref()
            .map(|docket| docket.rows.iter().map(DocketGridRow::of).collect())
            .unwrap_or_default()
    }

    /// What is owed from the day on screen, overdue first.
    pub fn deadline_rows(&self) -> Vec<DeadlineGridRow> {
        let Some(deadlines) = self.deadlines.as_ref() else {
            return Vec::new();
        };
        deadlines
            .overdue
            .iter()
            .chain(deadlines.upcoming.iter())
            .map(DeadlineGridRow::of)
            .collect()
    }

    /// One line summarizing the day, for the Court pane's status.
    pub fn docket_summary(&self) -> String {
        let Some(docket) = self.docket.as_ref() else {
            return String::new();
        };
        let settings = docket.rows.len();
        let deadlines = self
            .deadlines
            .as_ref()
            .map_or(0, |owed| owed.overdue.len() + owed.upcoming.len());

        let settings_part = match settings {
            0 => "No court settings".to_owned(),
            1 => "1 setting".to_owned(),
            n => format!("{n} settings"),
        };
        if deadlines == 0 {
            format!("{}  |  {settings_part}", docket.day.weekday)
        } else {
            let dl_word = if deadlines == 1 {
                "deadline"
            } else {
                "deadlines"
            };
            format!(
                "{}  |  {settings_part}  |  {deadlines} upcoming {dl_word}",
                docket.day.weekday
            )
        }
    }

    /// Everything behind one docket row, for the detail pane.
    ///
    /// This is the "show context, edit in place" rule made concrete: selecting
    /// a setting expands what is already on screen rather than navigating away
    /// from it. Privileged analysis is not here — advocacy items, annotations
    /// and decision briefs are never read by this path.
    pub fn court_detail(&self, index: usize) -> GuiResult<String> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let docket = self
            .docket
            .as_ref()
            .ok_or_else(|| GuiError::new("No day is loaded."))?;
        let row = docket
            .rows
            .get(index)
            .ok_or_else(|| GuiError::new(format!("row {index} is not on this docket")))?;

        let client = office.store().client_profile(&row.entry.client_id)?;
        let linked = office.store().linked_entities(&row.entry.client_id)?;
        let mut matters = Vec::with_capacity(row.entry.matters.len());
        for line in &row.entry.matters {
            let profile = office.store().matter_profile(&line.id)?;
            let evidence = match profile.evidence_case_id.as_deref() {
                Some(case_id) => self.matter_evidence(case_id, &linked)?,
                None => None,
            };
            matters.push(MatterDetail {
                matter: profile,
                evidence,
            });
        }

        formatted(&CourtDetail {
            setting: SettingHead {
                date: row.entry.date.clone(),
                weekday: docket.day.weekday.clone(),
                time: row.entry.time.clone(),
                what_for: row.entry.appearance_type.clone(),
                court: row.entry.court.clone(),
                room: row.entry.room.clone(),
                judge: row.entry.judge.clone(),
                outcome: row.entry.outcome.clone(),
                evidence_posture: row.posture_line(),
            },
            client,
            matters,
        })
    }

    /// The kernel's own reading of one matter's case: what it rests on, the
    /// competing accounts of when, and what the client's linked witnesses said.
    ///
    /// `None` when the kernel does not hold the case, which is reported as the
    /// broken link it is rather than as an empty case.
    fn matter_evidence(
        &self,
        case_id: &str,
        linked: &[(String, String)],
    ) -> GuiResult<Option<MatterEvidence>> {
        let case = CaseId(case_id.to_owned());
        let standing = match self.store.case_standing(&case) {
            Ok(standing) => standing,
            Err(crate::Error::NotFound { .. }) => return Ok(None),
            Err(other) => return Err(other.into()),
        };
        let mut witnesses = Vec::new();
        for entity_id in linked
            .iter()
            .filter(|(linked_case, _)| linked_case == case_id)
            .map(|(_, entity_id)| entity_id)
        {
            witnesses.extend(self.store.witness_dossier(&case, entity_id)?);
        }
        Ok(Some(MatterEvidence {
            standing,
            timeline: self.store.contested_timeline(&case)?,
            witnesses,
        }))
    }

    // ----- reaching evidence through a matter -------------------------------

    /// Matters as `(identifier, display label)`, for the Office pane's chooser.
    ///
    /// The Office pane reaches a case *through* a matter rather than through a
    /// bare case list, because a matter is what an office actually carries and
    /// what a court number belongs to.
    pub fn office_matters(&self) -> GuiResult<Vec<(String, String)>> {
        let Some(office) = self.office.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(office
            .store()
            .matters()?
            .into_iter()
            .map(|matter| {
                // The person first: a defender looks for a client, and two
                // causes of one client then sit together in the list.
                let label = match (&matter.court_number, &matter.evidence_case_id) {
                    (Some(number), Some(_)) => format!("{number} — {}", matter.caption),
                    (Some(number), None) => format!("{number} — {} (no case)", matter.caption),
                    (None, Some(_)) => matter.caption.clone(),
                    (None, None) => format!("{} (no case)", matter.caption),
                };
                (matter.id, format!("{} — {label}", matter.client))
            })
            .collect())
    }

    /// Selects the evidence case a matter points at.
    ///
    /// Fails loudly rather than silently doing nothing — AND always clears any
    /// previous active evidence selection first so an unlinked or broken-link
    /// matter can never expose or import into a previous matter's case.
    pub fn select_matter(&mut self, matter_id: &str) -> GuiResult<CaseId> {
        let ctx = self.select_matter_context(matter_id)?;
        if let Some(case_id) = ctx.evidence_case_id {
            return Ok(case_id);
        }
        if let Some(missing) = ctx.missing_evidence_case_id {
            return Err(GuiError::new(format!(
                "{} names case {missing}, which this evidence database does not hold.",
                ctx.label
            )));
        }
        Err(GuiError::new(format!(
            "{} has no evidence case linked. Link one before reading its discovery.",
            ctx.label
        )))
    }

    /// Establishes an authoritative [`CaseContext`] for `matter_id`.
    ///
    /// Unlike [`Self::select_matter`], opening an unlinked matter succeeds and
    /// explicitly clears `active_case` so no prior matter's discovery can leak
    /// into searches, viewers, or imports.
    pub fn select_matter_context(&mut self, matter_id: &str) -> GuiResult<CaseContext> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let matter = office.store().matter_profile(matter_id)?;
        let _ = self.refresh_cases();
        let (evidence_case_id, missing_evidence_case_id) = match matter.evidence_case_id {
            Some(cid) => {
                if let Some(index) = self.cases.iter().position(|(id, _)| id.0 == cid) {
                    self.active_case = Some(index);
                    self.enrichment = None;
                    (Some(CaseId(cid)), None)
                } else {
                    self.clear_active_case();
                    (None, Some(cid))
                }
            }
            None => {
                self.clear_active_case();
                (None, None)
            }
        };
        let ctx = CaseContext {
            client_id: Some(matter.client_id),
            matter_id: Some(matter.id),
            label: matter.caption,
            evidence_case_id,
            missing_evidence_case_id,
        };
        self.active_context = Some(ctx.clone());
        Ok(ctx)
    }

    /// Seeds the office fixture, anchored on today so it is worth looking at.
    pub fn seed_office(&mut self) -> GuiResult<String> {
        let office = self.office.as_mut().ok_or_else(no_office)?;
        let anchor = office.today()?;
        let seeded = OfficeFixture::MisdemeanorDocket.seed_from(office.store_mut(), &anchor)?;
        self.refresh_court()?;
        Ok(seeded)
    }

    // ----- office data entry ------------------------------------------------

    /// Users the office knows, as `(id, name, role)`, for the acting-as picker.
    pub fn office_users(&self) -> GuiResult<Vec<(String, String, String)>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().users()?)
    }

    /// Who office writes in this session are attributed to, once chosen.
    pub fn acting_user(&self) -> Option<&ActingUser> {
        self.acting_user.as_ref()
    }

    /// Names the person entering records, finding or creating the user row.
    ///
    /// Asked once and reused: an office record with no author is not a record,
    /// and a per-dialog author box is a per-dialog chance to typo a new one.
    pub fn set_acting_user(&mut self, display_name: &str, role: &str) -> GuiResult<String> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let name = display_name.trim();
        if name.is_empty() {
            return Err(GuiError::new("Somebody needs a name to act as."));
        }
        let id = office.store().user_named(name, role)?;
        self.acting_user = Some(ActingUser {
            id,
            display_name: name.to_owned(),
            role: role.to_owned(),
        });
        Ok(format!("Acting as {name} ({role})."))
    }

    fn acting_user_id(&self) -> GuiResult<String> {
        self.acting_user
            .as_ref()
            .map(|user| user.id.clone())
            .ok_or_else(no_acting_user)
    }

    /// Clients as `(id, name)`, for a chooser.
    pub fn office_clients(&self) -> GuiResult<Vec<(String, String)>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().clients()?)
    }

    /// Courts as `(id, name)`, for a chooser.
    pub fn office_courts(&self) -> GuiResult<Vec<(String, String)>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().courts()?)
    }

    /// One client's matters as `(id, label)`, for a setting's matter list.
    pub fn office_matters_of_client(&self, client_id: &str) -> GuiResult<Vec<(String, String)>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office
            .store()
            .client_profile(client_id)?
            .matters
            .into_iter()
            .map(|matter| {
                let label = match &matter.court_number {
                    Some(number) => format!("{number} — {}", matter.caption),
                    None => matter.caption.clone(),
                };
                (matter.id, label)
            })
            .collect())
    }

    /// Languages for the client form's chooser: the office's own answers
    /// first, then the common ones it has not met yet. A list to pick from,
    /// never a limit — any typed language is accepted.
    pub fn office_languages(&self) -> GuiResult<Vec<String>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let mut languages = office.store().client_languages()?;
        for candidate in COMMON_LANGUAGES {
            if !languages.iter().any(|known| known == candidate) {
                languages.push(candidate.to_owned());
            }
        }
        Ok(languages)
    }

    /// Settings on one day as `(id, label)`, for filing a note under one.
    pub fn office_settings_on(&self, date: &str) -> GuiResult<Vec<(String, String)>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office
            .store()
            .docket_day(date)?
            .settings
            .into_iter()
            .map(|entry| {
                let time = entry.time.as_deref().unwrap_or("time not set");
                let label = format!("{time} · {} · {}", entry.appearance_type, entry.client);
                (entry.id, label)
            })
            .collect())
    }

    /// People the office may already know under this name or these contacts.
    ///
    /// Advisory only: nothing is merged and nothing is written, whatever this
    /// returns. The caller shows the candidates and a named person decides.
    pub fn client_duplicates(
        &self,
        name: &str,
        contacts: &[String],
    ) -> GuiResult<Vec<PossiblePerson>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office
            .store()
            .possible_client_duplicates(name, contacts, None)?)
    }

    /// Opens a client record from the entry form.
    pub fn create_client(&mut self, draft: &ClientDraft) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_mut().ok_or_else(no_office)?;
        let mut contacts = Vec::new();
        for (kind, value) in [
            (ContactKind::Phone, &draft.phone),
            (ContactKind::Email, &draft.email),
            (ContactKind::Address, &draft.address),
        ] {
            if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                contacts.push(ProposedClientContact {
                    kind,
                    value: value.to_owned(),
                    label: None,
                    is_primary: true,
                });
            }
        }
        let profile = office.store_mut().create_client(&ProposedClient {
            id: None,
            display_name: draft.display_name.clone(),
            date_of_birth: draft.date_of_birth.clone(),
            sex: draft.sex,
            preferred_language: draft.preferred_language.clone(),
            notes: draft.notes.clone(),
            aliases: draft.aliases.clone(),
            contacts,
            author_user_id: author,
        })?;
        formatted(&profile)
    }

    /// Opens a matter, and its evidence case in the same flow, backed by the
    /// persistent cross-database operation journal so a partial write between
    /// `office.sqlite` and `evidence.sqlite` reconciles automatically rather
    /// than leaving an orphaned case.
    pub fn open_matter(&mut self, draft: &MatterDraft) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        if self.office.is_none() {
            return Err(no_office());
        }
        let court_name = match draft.court_id.as_deref() {
            Some(court_id) => {
                let office = self.office.as_ref().ok_or_else(no_office)?;
                office
                    .store()
                    .courts()?
                    .into_iter()
                    .find(|(id, _)| id == court_id)
                    .map(|(_, name)| name)
            }
            None => None,
        };
        let planned_new_case_id = match &draft.evidence {
            EvidenceLink::OpenNewCase => Some(format!("case-{}", Uuid::now_v7())),
            _ => None,
        };
        let evidence_case_id = match &draft.evidence {
            EvidenceLink::None => None,
            EvidenceLink::Existing(case) => Some(case.0.clone()),
            EvidenceLink::OpenNewCase => planned_new_case_id.clone(),
        };
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let today = office.today()?;
        let matter_id = office.store().open_matter(&ProposedMatter {
            id: None,
            client_id: draft.client_id.clone(),
            caption: draft.caption.clone(),
            court_number: draft.court_number.clone(),
            court_id: draft.court_id.clone(),
            status: Some(draft.status),
            custody_state: Some(draft.custody_state),
            offer_state: Some(draft.offer_state),
            offer_summary: None,
            charge_summary: draft.charge_summary.clone(),
            opened_on: Some(today),
            last_contact_on: None,
            evidence_case_id: evidence_case_id.clone(),
            author_user_id: author,
        })?;
        if let Some(new_case_id) = planned_new_case_id {
            let payload = CrossDbPayload::EnsureEvidenceCase {
                matter_id: matter_id.clone(),
                case_id: new_case_id,
                name: draft.caption.clone(),
                reference: draft.court_number.clone(),
                jurisdiction: court_name,
            };
            let op_id = self.record_cross_db_op("ensure_evidence_case", &payload)?;
            self.execute_cross_db_op(&op_id, &payload)?;
        }
        let profile = self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .matter_profile(&matter_id)?;
        self.refresh_cases()?;
        let _ = self.select_matter_context(&matter_id);
        self.refresh_court().ok();
        formatted(&profile)
    }

    /// Records a court by name, for the matter form's "New court" row.
    pub fn create_court_named(&mut self, name: &str) -> GuiResult<String> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().create_court(&ProposedCourt {
            id: None,
            name: name.to_owned(),
            division: None,
            address: None,
            room: None,
        })?)
    }

    /// Schedules one setting covering every named matter of one client.
    pub fn schedule_setting(&mut self, draft: &SettingDraft) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_mut().ok_or_else(no_office)?;
        let judge_id = match draft.judge.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => Some(
                office
                    .store()
                    .judge_named(draft.court_id.as_deref(), name)?,
            ),
            _ => None,
        };
        let scheduled = office
            .store_mut()
            .schedule_appearance(&ProposedAppearance {
                id: None,
                client_id: draft.client_id.clone(),
                matter_ids: draft.matter_ids.clone(),
                court_id: draft.court_id.clone(),
                judge_id,
                appearance_date: draft.date.clone(),
                appearance_time: draft.time.clone(),
                appearance_type: draft.appearance_type,
                notes: draft.notes.clone(),
                author_user_id: author,
            })?;
        let day = office.store().docket_day(&draft.date)?;
        let entry = day.settings.into_iter().find(|entry| entry.id == scheduled);
        self.refresh_court().ok();
        match entry {
            Some(entry) => formatted(&entry),
            None => Ok(format!("Setting scheduled for {}.", draft.date)),
        }
    }

    /// Records what is owed on a matter and when.
    pub fn record_office_deadline(&mut self, draft: &DeadlineDraft) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().record_deadline(&ProposedDeadline {
            id: None,
            matter_id: draft.matter_id.clone(),
            description: draft.description.clone(),
            due_date: draft.due_date.clone(),
            origin: draft.origin,
            author_user_id: author,
        })?;
        self.refresh_court().ok();
        Ok(format!(
            "Deadline recorded — {} due {}.",
            draft.description, draft.due_date
        ))
    }

    /// Files a note under exactly one client, matter, or setting.
    pub fn write_office_note(&mut self, draft: &NoteDraft) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_mut().ok_or_else(no_office)?;
        let subject = draft.subject_id.clone();
        let (client_id, matter_id, appearance_id) = match draft.scope {
            NoteScope::Client => (Some(subject), None, None),
            NoteScope::Matter => (None, Some(subject), None),
            NoteScope::Appearance => (None, None, Some(subject)),
        };
        let note = office.store_mut().write_note(&ProposedNote {
            id: None,
            client_id,
            matter_id,
            appearance_id,
            body: draft.body.clone(),
            kind: None,
            occurred_on: None,
            author_user_id: author,
        })?;
        formatted(&note)
    }

    // ----- daily-driver lifecycle & structured read models ------------------

    /// Default database path shared by the CLI and desktop shells.
    pub fn default_database_path() -> PathBuf {
        PathBuf::from("evidence.sqlite")
    }

    /// Active user display name, required for attributed writes.
    pub fn require_acting_name(&self) -> GuiResult<String> {
        self.acting_user
            .as_ref()
            .map(|user| user.display_name.clone())
            .ok_or_else(no_acting_user)
    }

    /// Selects the single known office user automatically if exactly one exists
    /// and no acting user has been set yet, reducing per-session ceremony.
    pub fn auto_select_single_user(&mut self) -> GuiResult<Option<ActingUser>> {
        if let Some(user) = &self.acting_user {
            return Ok(Some(user.clone()));
        }
        let users = self.office_users().unwrap_or_default();
        if users.len() == 1 {
            let (id, display_name, role) = users[0].clone();
            let active = ActingUser {
                id,
                display_name,
                role,
            };
            self.acting_user = Some(active.clone());
            return Ok(Some(active));
        }
        Ok(None)
    }

    /// Returns the loaded court docket for the selected day.
    pub fn docket(&self) -> Option<&CourtDocket> {
        self.docket.as_ref()
    }

    /// Returns the loaded overdue and upcoming deadlines for the selected day.
    pub fn upcoming_deadlines(&self) -> Option<&UpcomingDeadlines> {
        self.deadlines.as_ref()
    }

    /// Returns structured detail behind one docket row for interactive UIs.
    ///
    /// Privileged analysis is never read by this path.
    pub fn court_detail_view(&self, index: usize) -> GuiResult<CourtDetailView> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let docket = self
            .docket
            .as_ref()
            .ok_or_else(|| GuiError::new("No day is loaded."))?;
        let row = docket
            .rows
            .get(index)
            .ok_or_else(|| GuiError::new(format!("row {index} is not on this docket")))?;

        let client = office.store().client_profile(&row.entry.client_id)?;
        let linked = office.store().linked_entities(&row.entry.client_id)?;
        let setting_notes = office
            .store()
            .notes_for(NoteScope::Appearance, &row.entry.id)?;
        let mut matters = Vec::with_capacity(row.entry.matters.len());
        for line in &row.entry.matters {
            let matter = office.store().matter_profile(&line.id)?;
            let standing = match matter.evidence_case_id.as_deref() {
                Some(case_id) => match self.store.case_standing(&CaseId(case_id.to_owned())) {
                    Ok(standing) => Some(standing),
                    Err(crate::Error::NotFound { .. }) => None,
                    Err(other) => return Err(other.into()),
                },
                None => None,
            };
            let mut witnesses = Vec::new();
            if let Some(case_id) = matter.evidence_case_id.as_deref() {
                let case = CaseId(case_id.to_owned());
                for entity_id in linked
                    .iter()
                    .filter(|(linked_case, _)| linked_case == case_id)
                    .map(|(_, entity_id)| entity_id)
                {
                    if let Ok(rows) = self.store.witness_dossier(&case, entity_id) {
                        witnesses.extend(rows);
                    }
                }
            }
            matters.push(MatterDetailView {
                matter,
                standing,
                witnesses,
            });
        }

        Ok(CourtDetailView {
            appearance_id: row.entry.id.clone(),
            date: row.entry.date.clone(),
            weekday: docket.day.weekday.clone(),
            time: row.entry.time.clone(),
            appearance_type: row.entry.appearance_type.clone(),
            court: row.entry.court.clone(),
            room: row.entry.room.clone(),
            judge: row.entry.judge.clone(),
            outcome: row.entry.outcome.clone(),
            evidence_posture: row.posture_line(),
            client,
            matters,
            setting_notes,
        })
    }

    /// Loads a client's complete office profile.
    pub fn client_profile(&self, client_id: &str) -> GuiResult<ClientProfile> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().client_profile(client_id)?)
    }

    /// Loads one matter's complete daily-driver workspace: office profile,
    /// client profile, unified chronological notes across client/matter/settings,
    /// and optional linked evidence standing.
    pub fn matter_workspace(&self, matter_id: &str) -> GuiResult<MatterWorkspaceView> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let matter = office.store().matter_profile(matter_id)?;
        let client = office.store().client_profile(&matter.client_id)?;
        let client_notes = office.store().notes_for(NoteScope::Client, &client.id)?;

        let mut unified_notes = Vec::new();
        for note in client_notes {
            unified_notes.push(UnifiedNote {
                scope_label: "Client".to_owned(),
                note,
            });
        }
        for note in &matter.notes {
            unified_notes.push(UnifiedNote {
                scope_label: "Matter".to_owned(),
                note: note.clone(),
            });
        }
        for setting in &matter.settings {
            let setting_notes = office
                .store()
                .notes_for(NoteScope::Appearance, &setting.id)?;
            for note in setting_notes {
                unified_notes.push(UnifiedNote {
                    scope_label: format!("Setting ({})", setting.date),
                    note,
                });
            }
        }
        unified_notes.sort_by(|left, right| right.note.created_at.cmp(&left.note.created_at));

        let standing = match matter.evidence_case_id.as_deref() {
            Some(case_id) => match self.store.case_standing(&CaseId(case_id.to_owned())) {
                Ok(standing) => Some(standing),
                Err(crate::Error::NotFound { .. }) => None,
                Err(other) => return Err(other.into()),
            },
            None => None,
        };

        Ok(MatterWorkspaceView {
            matter,
            client,
            unified_notes,
            standing,
        })
    }

    // ----- the client sheet ------------------------------------------------

    /// Today on the office's one local clock, in `YYYY-MM-DD`.
    pub fn office_today(&self) -> GuiResult<String> {
        Ok(self.office.as_ref().ok_or_else(no_office)?.today()?)
    }

    /// One client's sheet: flags, every matter, and one log across them.
    ///
    /// The sheet is work product. It is the one office surface that shows the
    /// titles of privileged issues, so it is read here, where both databases
    /// are open, and never stored.
    pub fn client_sheet(&self, client_id: &str) -> GuiResult<ClientSheet> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.client_sheet(&self.store, client_id)?)
    }

    /// The sheet of whoever a matter belongs to.
    pub fn client_sheet_for_matter(&self, matter_id: &str) -> GuiResult<ClientSheet> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let client_id = office.store().matter_profile(matter_id)?.client_id;
        self.client_sheet(&client_id)
    }

    /// Writes one line of a client's case log.
    ///
    /// Filed under the client unless the draft names one matter. A meeting
    /// with the client is contact, and the store raises last contact from the
    /// line itself, so nothing else has to be clicked.
    pub fn log_entry(&mut self, draft: &LogDraft) -> GuiResult<NoteEntry> {
        let author = self.acting_user_id()?;
        let office = self.office.as_mut().ok_or_else(no_office)?;
        let (client_id, matter_id) = match draft.matter_id.as_deref() {
            Some(matter) => (None, Some(matter.to_owned())),
            None => (Some(draft.client_id.clone()), None),
        };
        let note = office.store_mut().write_note(&ProposedNote {
            id: None,
            client_id,
            matter_id,
            appearance_id: None,
            body: draft.body.clone(),
            kind: Some(draft.kind),
            occurred_on: draft.occurred_on.clone(),
            author_user_id: author,
        })?;
        self.refresh_court().ok();
        Ok(note)
    }

    /// Writes the standing instruction for whoever covers this client.
    pub fn set_coverage_note(&mut self, client_id: &str, body: &str) -> GuiResult<NoteEntry> {
        let author = self.acting_user_id()?;
        let office = self.office.as_mut().ok_or_else(no_office)?;
        Ok(office
            .store_mut()
            .set_coverage_note(client_id, body, &author)?)
    }

    /// Corrects one field of a matter; a blank value clears it.
    pub fn edit_matter_field(
        &mut self,
        matter_id: &str,
        field: MatterField,
        value: &str,
    ) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().set_matter_field(matter_id, field, value)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Corrects one field of a client record; a blank value clears it.
    pub fn edit_client_field(
        &mut self,
        client_id: &str,
        field: ClientField,
        value: &str,
    ) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().set_client_field(client_id, field, value)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Raises an alert on a client, in the acting person's words.
    pub fn add_alert(&mut self, client_id: &str, text: &str) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let id = office.store().add_alert(client_id, text, &author)?;
        self.refresh_court().ok();
        Ok(id)
    }

    /// Clears an alert that no longer applies. It is kept, with who cleared it.
    pub fn clear_alert(&mut self, alert_id: &str) -> GuiResult<()> {
        let author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().clear_alert(alert_id, &author)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Records a stretch the client was held on a matter.
    pub fn open_custody_period(
        &mut self,
        matter_id: &str,
        began_on: &str,
        ended_on: Option<&str>,
    ) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let id = office
            .store()
            .open_custody_period(matter_id, began_on, ended_on, &author)?;
        self.refresh_court().ok();
        Ok(id)
    }

    /// Records the last day of a custody period still open.
    pub fn close_custody_period(&mut self, period_id: &str, ended_on: &str) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().close_custody_period(period_id, ended_on)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Removes a custody period recorded by mistake.
    pub fn remove_custody_period(&mut self, period_id: &str) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().remove_custody_period(period_id)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Cites a passage, or an original, of the matter's linked case under its
    /// facts.
    ///
    /// Checked against the kernel first: a citation is only worth writing if
    /// it points at something in the case the matter is linked to. Citing is
    /// not review — the passage's review state is untouched.
    pub fn cite_passage(&mut self, matter_id: &str, node: &NodeRef) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        if !matches!(node.kind, NodeKind::Content | NodeKind::Source) {
            return Err(GuiError::new(
                "Only a passage or an original can be cited on the sheet.",
            ));
        }
        let matter = office.store().matter_profile(matter_id)?;
        let Some(case_id) = matter.evidence_case_id.as_deref() else {
            return Err(GuiError::new(
                "Link a discovery case to this matter before citing a passage.",
            ));
        };
        if self
            .store
            .located(&CaseId(case_id.to_owned()), node)?
            .is_none()
        {
            return Err(GuiError::new(format!(
                "{node} is not in the case this matter is linked to."
            )));
        }
        Ok(office
            .store()
            .cite(matter_id, node.kind.as_str(), &node.id, &author)?)
    }

    /// Removes a citation from a matter's facts.
    pub fn remove_citation(&mut self, citation_id: &str) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().remove_citation(citation_id)?;
        Ok(())
    }

    /// Writes one field of the sheet, whichever record it lives on.
    ///
    /// One entry point for every in-place edit, so a form holds a
    /// [`SheetField`] and never has to know which store method is behind it.
    pub fn edit_sheet_field(&mut self, field: &SheetField, value: &str) -> GuiResult<()> {
        match field {
            SheetField::Client(client_id, which) => {
                self.edit_client_field(client_id, *which, value)
            }
            SheetField::Matter(matter_id, which) => {
                self.edit_matter_field(matter_id, *which, value)
            }
            SheetField::Coverage(client_id) => self.set_coverage_note(client_id, value).map(|_| ()),
        }
    }

    /// The client's sheet as one printable page of HTML.
    pub fn client_sheet_html(&self, client_id: &str) -> GuiResult<String> {
        let sheet = self.client_sheet(client_id)?;
        let today = self.office.as_ref().ok_or_else(no_office)?.today()?;
        Ok(crate::export_html::render_client_sheet_html(&sheet, &today))
    }

    /// Updates a matter's office status in place.
    pub fn update_matter_status(
        &mut self,
        matter_id: &str,
        status: MatterStatus,
    ) -> GuiResult<MatterProfile> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().update_matter_status(matter_id, status)?;
        let profile = office.store().matter_profile(matter_id)?;
        self.refresh_court().ok();
        Ok(profile)
    }

    /// Updates a matter's custody state in place.
    pub fn update_custody_state(
        &mut self,
        matter_id: &str,
        custody: CustodyState,
    ) -> GuiResult<MatterProfile> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().update_custody_state(matter_id, custody)?;
        let profile = office.store().matter_profile(matter_id)?;
        self.refresh_court().ok();
        Ok(profile)
    }

    /// Updates a matter's plea offer state and optional summary in place.
    pub fn update_offer_state(
        &mut self,
        matter_id: &str,
        offer: OfferState,
        summary: Option<&str>,
    ) -> GuiResult<MatterProfile> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office
            .store()
            .update_offer_state(matter_id, offer, summary)?;
        let profile = office.store().matter_profile(matter_id)?;
        self.refresh_court().ok();
        Ok(profile)
    }

    /// Records the most recent date the client was spoken to on a matter.
    pub fn record_client_contact(&mut self, matter_id: &str, on: &str) -> GuiResult<MatterProfile> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().record_client_contact(matter_id, on)?;
        let profile = office.store().matter_profile(matter_id)?;
        self.refresh_court().ok();
        Ok(profile)
    }

    /// Marks an open deadline as satisfied as of today.
    pub fn satisfy_deadline(&mut self, deadline_id: &str) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let today = office.today()?;
        office.store().satisfy_deadline(deadline_id, &today)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Revises an existing office note by writing an append-only superseding
    /// version attributed to the active user.
    pub fn revise_office_note(&mut self, note_id: &str, new_body: &str) -> GuiResult<NoteEntry> {
        let author = self.acting_user_id()?;
        let office = self.office.as_mut().ok_or_else(no_office)?;
        let current = office.store().note(note_id)?;
        let (client_id, matter_id, appearance_id) = match current.scope.as_str() {
            "client" => (Some(current.subject_id), None, None),
            "matter" => (None, Some(current.subject_id), None),
            "appearance" => (None, None, Some(current.subject_id)),
            other => {
                return Err(GuiError::new(format!("unknown note scope `{other}`")));
            }
        };
        Ok(office.store_mut().revise_note(
            note_id,
            &ProposedNote {
                id: None,
                client_id,
                matter_id,
                appearance_id,
                body: new_body.to_owned(),
                kind: None,
                occurred_on: None,
                author_user_id: author,
            },
        )?)
    }

    /// Adds a contact channel to an existing client.
    pub fn add_client_contact(
        &mut self,
        client_id: &str,
        contact: &ProposedClientContact,
    ) -> GuiResult<ClientProfile> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().add_client_contact(client_id, contact)?;
        Ok(office.store().client_profile(client_id)?)
    }

    /// Adds an alias to an existing client.
    pub fn add_client_alias(&mut self, client_id: &str, alias: &str) -> GuiResult<ClientProfile> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().add_client_alias(client_id, alias)?;
        Ok(office.store().client_profile(client_id)?)
    }

    /// Links an existing evidence case to a matter and selects that case.
    pub fn link_matter_to_case(&mut self, matter_id: &str, case_id: &CaseId) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        self.store.overview(case_id)?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        office.store().link_evidence_case(matter_id, &case_id.0)?;
        self.refresh_cases()?;
        self.select_matter(matter_id)?;
        self.refresh_court().ok();
        Ok(())
    }

    /// Opens a fresh evidence case prefilled from a matter that has none yet,
    /// links it via the cross-DB journal, and selects it.
    pub fn open_and_link_case_for_matter(&mut self, matter_id: &str) -> GuiResult<CaseId> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let matter = office.store().matter_profile(matter_id)?;
        if let Some(existing) = matter.evidence_case_id {
            let id = CaseId(existing);
            self.select_matter(matter_id)?;
            return Ok(id);
        }
        let new_case_id = format!("case-{}", Uuid::now_v7());
        let payload = CrossDbPayload::EnsureEvidenceCase {
            matter_id: matter_id.to_owned(),
            case_id: new_case_id.clone(),
            name: matter.caption,
            reference: matter.court_number,
            jurisdiction: matter.court,
        };
        let op_id = self.record_cross_db_op("ensure_evidence_case", &payload)?;
        self.execute_cross_db_op(&op_id, &payload)?;
        self.refresh_cases()?;
        let ctx = self.select_matter_context(matter_id)?;
        self.refresh_court().ok();
        ctx.evidence_case_id.ok_or_else(|| {
            GuiError::new("Evidence case was created but could not be selected for the matter.")
        })
    }

    /// Records what happened at a court setting, supports per-matter resolution
    /// (global plea / partial dismissal) or continuance, appends an optional
    /// setting note, and schedules the next court setting only for matters that
    /// remain open.
    pub fn record_outcome_and_continue(
        &mut self,
        draft: &CourtOutcomeDraft,
    ) -> GuiResult<CourtOutcomeResult> {
        let author = self.acting_user_id()?;
        let outcome = draft.outcome.trim();
        if outcome.is_empty() {
            return Err(GuiError::new("Record what happened at the setting."));
        }
        let today = self.office.as_ref().ok_or_else(no_office)?.today()?;
        let mut resolved_matters: Vec<ResolutionResult> = Vec::new();
        let mut continued_matter_ids: Vec<String> = Vec::new();

        {
            let office = self.office.as_mut().ok_or_else(no_office)?;
            office
                .store()
                .record_appearance_outcome(&draft.appearance_id, outcome)?;

            if draft.per_matter.is_empty() {
                for matter_id in &draft.matter_ids {
                    if let Some(custody) = draft.new_custody {
                        office.store().update_custody_state(matter_id, custody)?;
                    }
                    if let Some(offer) = draft.new_offer {
                        office.store().update_offer_state(
                            matter_id,
                            offer,
                            draft.offer_summary.as_deref(),
                        )?;
                    }
                    if draft.mark_contacted_today {
                        office.store().record_client_contact(matter_id, &today)?;
                    }
                    continued_matter_ids.push(matter_id.clone());
                }
            } else {
                for item in &draft.per_matter {
                    if let Some(override_note) = item.override_note.as_deref() {
                        office.store().set_appearance_override_note(
                            &draft.appearance_id,
                            &item.matter_id,
                            Some(override_note),
                        )?;
                    }
                    let custody = item.new_custody.or(draft.new_custody);
                    if let Some(custody) = custody {
                        office
                            .store()
                            .update_custody_state(&item.matter_id, custody)?;
                    }
                    let offer = item.new_offer.or(draft.new_offer);
                    if let Some(offer) = offer {
                        let summary = item
                            .offer_summary
                            .as_deref()
                            .or(draft.offer_summary.as_deref());
                        office
                            .store()
                            .update_offer_state(&item.matter_id, offer, summary)?;
                    }
                    if draft.mark_contacted_today {
                        office
                            .store()
                            .record_client_contact(&item.matter_id, &today)?;
                    }
                    if let Some(resolution) = &item.resolve {
                        let mut resolution_draft = resolution.clone();
                        if resolution_draft.author_user_id.trim().is_empty() {
                            resolution_draft.author_user_id.clone_from(&author);
                        }
                        if let Some(judgment) = resolution_draft.judgment.as_mut()
                            && judgment.author_user_id.trim().is_empty()
                        {
                            judgment.author_user_id.clone_from(&author);
                        }
                        for deadline in &mut resolution_draft.deadlines {
                            if deadline.author_user_id.trim().is_empty() {
                                deadline.author_user_id.clone_from(&author);
                            }
                        }
                        let res = office
                            .store_mut()
                            .resolve_matter(&item.matter_id, &resolution_draft)?;
                        resolved_matters.push(res);
                    } else if item.continue_to_next_setting {
                        continued_matter_ids.push(item.matter_id.clone());
                    }
                }
            }

            if let Some(note_body) = draft
                .note
                .as_deref()
                .map(str::trim)
                .filter(|body| !body.is_empty())
            {
                office.store_mut().write_note(&ProposedNote {
                    id: None,
                    client_id: None,
                    matter_id: None,
                    appearance_id: Some(draft.appearance_id.clone()),
                    body: note_body.to_owned(),
                    kind: Some(NoteKind::Court),
                    occurred_on: None,
                    author_user_id: author.clone(),
                })?;
            }
        }
        let next_appearance_id = if !continued_matter_ids.is_empty()
            && let Some(next_date) = draft
                .next_date
                .as_deref()
                .map(str::trim)
                .filter(|date| !date.is_empty())
        {
            let office = self.office.as_mut().ok_or_else(no_office)?;
            let judge_id = match draft.next_judge.as_deref().map(str::trim) {
                Some(name) if !name.is_empty() => Some(
                    office
                        .store()
                        .judge_named(draft.next_court_id.as_deref(), name)?,
                ),
                _ => None,
            };
            let scheduled = office
                .store_mut()
                .schedule_appearance(&ProposedAppearance {
                    id: None,
                    client_id: draft.client_id.clone(),
                    matter_ids: continued_matter_ids,
                    court_id: draft.next_court_id.clone(),
                    judge_id,
                    appearance_date: next_date.to_owned(),
                    appearance_time: draft.next_time.clone(),
                    appearance_type: draft.next_type.unwrap_or(AppearanceType::Pretrial),
                    notes: None,
                    author_user_id: author,
                })?;
            Some(scheduled)
        } else {
            None
        };
        self.refresh_court().ok();
        Ok(CourtOutcomeResult {
            appearance_id: draft.appearance_id.clone(),
            next_appearance_id,
            resolved_matters,
        })
    }

    /// Resolves or disposes a matter directly (outside a docket outcome flow).
    pub fn resolve_matter(
        &mut self,
        matter_id: &str,
        draft: &MatterResolutionDraft,
    ) -> GuiResult<ResolutionResult> {
        let author = self.acting_user_id()?;
        let mut owned = draft.clone();
        if owned.author_user_id.trim().is_empty() {
            owned.author_user_id.clone_from(&author);
        }
        if let Some(judgment) = owned.judgment.as_mut()
            && judgment.author_user_id.trim().is_empty()
        {
            judgment.author_user_id.clone_from(&author);
        }
        for deadline in &mut owned.deadlines {
            if deadline.author_user_id.trim().is_empty() {
                deadline.author_user_id.clone_from(&author);
            }
        }
        let result = self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .resolve_matter(matter_id, &owned)?;
        if let Some(judgment) = &owned.judgment
            && let Err(err) = self.journal_and_sync_judgment_counts(matter_id, judgment)
        {
            self.refresh_court().ok();
            return Err(err);
        }
        self.refresh_court().ok();
        Ok(result)
    }

    /// Records or amends a structured judgment on a matter, syncing any linked
    /// `evidence_charge_id` counts back to `evidence.sqlite`.
    pub fn record_judgment(&mut self, proposal: &ProposedJudgment) -> GuiResult<JudgmentView> {
        let author = self.acting_user_id()?;
        let mut owned = proposal.clone();
        if owned.author_user_id.trim().is_empty() {
            owned.author_user_id = author;
        }
        let view = self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .record_judgment(&owned)?;
        if let Err(err) = self.journal_and_sync_judgment_counts(&owned.matter_id, &owned) {
            self.refresh_court().ok();
            return Err(err);
        }
        self.refresh_court().ok();
        Ok(view)
    }

    /// Lists any unresolved (`pending` or `failed`) cross-database operations
    /// persisted in `office.sqlite`.
    pub fn unresolved_cross_db_operations(&self) -> GuiResult<Vec<CrossDbOperation>> {
        let Some(office) = self.office.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(office.store().unresolved_cross_db_operations()?)
    }

    /// Managed office document vault directory sibling to `office.sqlite`.
    fn office_vault_root(&self) -> Option<PathBuf> {
        self.database
            .as_deref()
            .map(|db| office_vault_root_beside(&OfficeDesk::beside(db)))
    }

    /// Attaches an ordinary (non-evidence) case document to `matter_id`,
    /// defaulting to privileged and automatically extracting native searchable
    /// text when `gui-liminal` is enabled.
    pub fn attach_case_document(
        &mut self,
        matter_id: &str,
        source_path: &Path,
        title: Option<&str>,
        category: CaseDocumentCategory,
        is_privileged: bool,
        storage_mode: DocumentStorageMode,
        notes: Option<&str>,
    ) -> GuiResult<CaseDocumentView> {
        let author = self.acting_user_id()?;
        let vault = self.office_vault_root();
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let mut proposal = ProposedCaseDocument::new_privileged(
            matter_id,
            source_path.to_path_buf(),
            category,
            author,
        );
        if let Some(custom) = title.map(str::trim).filter(|s| !s.is_empty()) {
            proposal.title = custom.to_owned();
        }
        proposal.is_privileged = is_privileged;
        proposal.storage_mode = storage_mode;
        proposal.notes = notes
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        #[cfg(feature = "gui-liminal")]
        {
            let extracted = desktop_common::pdf_search::extract_document_text(source_path);
            if extracted.has_text {
                proposal.extracted_text = Some(extracted.text);
            }
            proposal.page_count = extracted.page_count;
            proposal.image_only_pages = extracted.image_only_pages;
        }
        Ok(office
            .store()
            .attach_case_document(&proposal, vault.as_deref())?)
    }

    /// Appends a new versioned revision to an existing ordinary case document.
    pub fn add_case_document_revision(
        &mut self,
        document_id: &str,
        source_path: &Path,
        storage_mode: DocumentStorageMode,
    ) -> GuiResult<CaseDocumentView> {
        let author = self.acting_user_id()?;
        let vault = self.office_vault_root();
        let office = self.office.as_ref().ok_or_else(no_office)?;
        #[cfg(feature = "gui-liminal")]
        let (extracted_text, page_count, image_only_pages) = {
            let ext = desktop_common::pdf_search::extract_document_text(source_path);
            (
                ext.has_text.then_some(ext.text),
                ext.page_count,
                ext.image_only_pages,
            )
        };
        #[cfg(not(feature = "gui-liminal"))]
        let (extracted_text, page_count, image_only_pages) = (None, None, 0_u32);
        Ok(office.store().add_case_document_revision(
            &ProposedCaseDocumentRevision {
                document_id: document_id.to_owned(),
                source_path: source_path.to_path_buf(),
                storage_mode,
                extracted_text,
                page_count,
                image_only_pages,
                author_user_id: author,
            },
            vault.as_deref(),
        )?)
    }

    /// Lists every ordinary case document attached to `matter_id`.
    pub fn matter_documents(&self, matter_id: &str) -> GuiResult<Vec<CaseDocumentView>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().matter_documents(matter_id)?)
    }

    /// Lists all historical revisions for one ordinary case document.
    pub fn case_document_revisions(
        &self,
        document_id: &str,
    ) -> GuiResult<Vec<CaseDocumentRevisionRow>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().case_document_revisions(document_id)?)
    }

    /// Searches ordinary case documents via FTS5 (scoped to `matter_id` when given).
    pub fn search_case_documents(
        &self,
        matter_id: Option<&str>,
        query: &str,
        limit: u32,
    ) -> GuiResult<Vec<CaseDocumentSearchHit>> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office
            .store()
            .search_case_documents(matter_id, query, limit)?)
    }

    /// Updates the privilege classification of an ordinary case document.
    pub fn update_case_document_privilege(
        &mut self,
        document_id: &str,
        is_privileged: bool,
    ) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office
            .store()
            .update_case_document_privilege(document_id, is_privileged)?)
    }

    /// Updates the category of an ordinary case document.
    pub fn update_case_document_category(
        &mut self,
        document_id: &str,
        category: CaseDocumentCategory,
    ) -> GuiResult<()> {
        let _author = self.acting_user_id()?;
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office
            .store()
            .update_case_document_category(document_id, category)?)
    }

    /// Verifies the stored SHA-256 hash of one case document revision on disk.
    pub fn verify_case_document_hash(&self, revision_id: &str) -> GuiResult<bool> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        Ok(office.store().verify_case_document_hash(revision_id)?)
    }

    /// Retries all unresolved cross-database operations recorded in
    /// `office.sqlite` against `evidence.sqlite`.
    pub fn reconcile_cross_db_operations(&mut self) -> GuiResult<ReconciliationReport> {
        let ops = self.unresolved_cross_db_operations()?;
        let mut report = ReconciliationReport::default();
        for op in ops {
            match serde_json::from_str::<CrossDbPayload>(&op.payload_json) {
                Ok(payload) => match self.execute_cross_db_op(&op.id, &payload) {
                    Ok(()) => report.completed += 1,
                    Err(err) => report.remaining_failures.push((op.id, err.to_string())),
                },
                Err(err) => {
                    let message = format!("corrupt cross-db operation payload: {err}");
                    if let Some(office) = self.office.as_ref() {
                        let _ = office.store().mark_cross_db_operation_failed(&op.id, &message);
                    }
                    report.remaining_failures.push((op.id, message));
                }
            }
        }
        if report.completed > 0 {
            let _ = self.refresh_cases();
        }
        Ok(report)
    }

    fn record_cross_db_op(&self, kind: &str, payload: &CrossDbPayload) -> GuiResult<String> {
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let json = serde_json::to_string(payload)?;
        Ok(office.store().record_cross_db_operation(kind, &json)?.id)
    }

    fn execute_cross_db_op(&mut self, op_id: &str, payload: &CrossDbPayload) -> GuiResult<()> {
        let result = match payload {
            CrossDbPayload::EnsureEvidenceCase {
                matter_id,
                case_id,
                name,
                reference,
                jurisdiction,
            } => self.apply_ensure_evidence_case(
                matter_id,
                case_id,
                name,
                reference.as_deref(),
                jurisdiction.as_deref(),
            ),
            CrossDbPayload::SyncJudgmentCounts {
                matter_id,
                counts,
                ..
            } => self.apply_sync_judgment_counts(matter_id, counts),
        };
        match result {
            Ok(()) => {
                if let Some(office) = self.office.as_ref() {
                    office.store().mark_cross_db_operation_completed(op_id)?;
                }
                Ok(())
            }
            Err(err) => {
                if let Some(office) = self.office.as_ref() {
                    let _ = office
                        .store()
                        .mark_cross_db_operation_failed(op_id, &err.to_string());
                }
                Err(err)
            }
        }
    }

    fn apply_ensure_evidence_case(
        &mut self,
        matter_id: &str,
        case_id: &str,
        name: &str,
        reference: Option<&str>,
        jurisdiction: Option<&str>,
    ) -> GuiResult<()> {
        self.refresh_cases()?;
        let exists = self.cases.iter().any(|(id, _)| id.0 == case_id);
        if !exists {
            self.store.open_case(&ProposedCase {
                id: Some(case_id.to_owned()),
                name: name.to_owned(),
                reference: reference.map(str::to_owned),
                jurisdiction: jurisdiction.map(str::to_owned),
                production: None,
            })?;
        }
        let office = self.office.as_ref().ok_or_else(no_office)?;
        let matter = office.store().matter_profile(matter_id)?;
        if matter.evidence_case_id.as_deref() != Some(case_id) {
            office.store().link_evidence_case(matter_id, case_id)?;
        }
        self.refresh_cases()?;
        Ok(())
    }

    fn journal_and_sync_judgment_counts(
        &mut self,
        matter_id: &str,
        judgment: &ProposedJudgment,
    ) -> GuiResult<()> {
        let mut counts = Vec::new();
        for count in &judgment.counts {
            let Some(charge_id) = count
                .evidence_charge_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let posture = match count.manner {
                CountDispositionManner::DismissedPreTrial
                | CountDispositionManner::NollePros
                | CountDispositionManner::DiversionDeferred
                | CountDispositionManner::BenchAcquittal
                | CountDispositionManner::JuryAcquittal => "dismissed",
                _ => "charged",
            };
            let mut disp = format!("{}: {}", judgment.entered_on, count.manner.label());
            if let Some(terms) = count
                .sentence_terms
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                disp.push_str(" — ");
                disp.push_str(terms);
            }
            counts.push(SyncedJudgmentCount {
                evidence_charge_id: charge_id.to_owned(),
                posture: posture.to_owned(),
                disposition: disp,
                amended_statute: count.amended_statute.clone(),
                amended_grade: count.amended_grade.clone(),
            });
        }
        if counts.is_empty() {
            return Ok(());
        }
        let payload = CrossDbPayload::SyncJudgmentCounts {
            matter_id: matter_id.to_owned(),
            entered_on: judgment.entered_on.clone(),
            counts,
        };
        let op_id = self.record_cross_db_op("sync_judgment_counts", &payload)?;
        self.execute_cross_db_op(&op_id, &payload)
    }

    fn apply_sync_judgment_counts(
        &mut self,
        matter_id: &str,
        counts: &[SyncedJudgmentCount],
    ) -> GuiResult<()> {
        let evidence_case_id = self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .matter_profile(matter_id)?
            .evidence_case_id;
        let Some(case_id) = evidence_case_id.map(CaseId) else {
            return Ok(());
        };
        let mut failures = Vec::new();
        for count in counts {
            let posture = if count.posture == "dismissed" {
                crate::ChargePosture::Dismissed
            } else {
                crate::ChargePosture::Charged
            };
            if let Err(err) = self.store.dispose_charge(
                &case_id,
                &count.evidence_charge_id,
                posture,
                Some(&count.disposition),
                count.amended_statute.as_deref(),
                count.amended_grade.as_deref(),
            ) {
                failures.push(format!("{}: {err}", count.evidence_charge_id));
            }
        }
        if !failures.is_empty() {
            return Err(GuiError::new(format!(
                "Judgment saved in office.sqlite, but syncing {} charge disposition(s) to evidence.sqlite failed (queued for retry): {}",
                failures.len(),
                failures.join("; ")
            )));
        }
        Ok(())
    }

    /// Links two matters of the same client with a typed relation and optional
    /// appellate docket metadata.
    pub fn link_matters_with_appellate_details(
        &mut self,
        matter_id: &str,
        related_matter_id: &str,
        relation: MatterLinkRelation,
        appellate_court_number: Option<&str>,
        record_transmitted_on: Option<&str>,
    ) -> GuiResult<String> {
        let id = self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .link_matters_with_appellate_details(
                matter_id,
                related_matter_id,
                relation,
                appellate_court_number,
                record_transmitted_on,
            )?;
        self.refresh_court().ok();
        Ok(id)
    }

    // ----- Office charge templates & Amsterdam checklists -------------------

    /// Lists saved office charge templates, optionally filtered by jurisdiction.
    pub fn list_charge_templates(
        &self,
        jurisdiction: Option<&str>,
    ) -> GuiResult<Vec<ChargeTemplateView>> {
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .list_charge_templates(jurisdiction)?)
    }

    /// Saves or updates one office charge template under the acting user.
    pub fn save_charge_template(&mut self, proposal: &ProposedChargeTemplate) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let mut owned = proposal.clone();
        if owned.author_user_id.trim().is_empty() {
            owned.author_user_id = author;
        }
        Ok(self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .save_charge_template(&owned)?)
    }

    /// Imports a `gideon-charge-pack/v1` JSON pack into the office store.
    pub fn import_charge_template_pack(&mut self, pack: &ChargeTemplatePack) -> GuiResult<usize> {
        let author = self.acting_user_id()?;
        Ok(self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .import_charge_template_pack(pack, &author)?)
    }

    /// Exports saved office charge templates as a `gideon-charge-pack/v1` document.
    pub fn export_charge_template_pack(
        &self,
        jurisdiction: Option<&str>,
        pack_name: &str,
    ) -> GuiResult<ChargeTemplatePack> {
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .export_charge_template_pack(jurisdiction, pack_name)?)
    }

    /// Ensures default Amsterdam/NLADA procedural stage templates exist when
    /// an office has not yet loaded any checklist stages.
    pub fn ensure_default_checklist_templates(&mut self) -> GuiResult<usize> {
        let author = self.acting_user_id()?;
        Ok(self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .seed_default_checklist_templates(&author)?)
    }

    /// Lists configured procedural checklist stage templates.
    pub fn list_checklist_templates(&self) -> GuiResult<Vec<ChecklistStageTemplateView>> {
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .list_checklist_templates()?)
    }

    /// Returns procedural checklist items attached to a matter.
    pub fn matter_checklist(&self, matter_id: &str) -> GuiResult<Vec<MatterChecklistItemRow>> {
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .matter_checklist(matter_id)?)
    }

    /// Applies one procedural checklist stage template to a matter (opt-in).
    pub fn apply_checklist_stage(&mut self, matter_id: &str, stage_key: &str) -> GuiResult<usize> {
        let author = self.acting_user_id()?;
        Ok(self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .apply_checklist_stage_to_matter(matter_id, stage_key, &author)?)
    }

    /// Updates a procedural checklist item status (`open`, `done`, `not_applicable`).
    pub fn set_checklist_item_status(
        &mut self,
        item_id: &str,
        status: ChecklistItemStatus,
        note: Option<&str>,
    ) -> GuiResult<()> {
        let author = self.acting_user_id()?;
        self.office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .set_checklist_item_status(item_id, status, note, &author)?;
        Ok(())
    }

    /// Adds a custom procedural checklist item to a matter.
    pub fn add_checklist_item(&mut self, proposal: &ProposedChecklistItem) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let mut owned = proposal.clone();
        if owned.actor_user_id.trim().is_empty() {
            owned.actor_user_id = author;
        }
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .add_checklist_item(&owned)?)
    }

    /// Lists current office notes carrying holistic role `@mentions` for triage.
    pub fn open_mention_triage(
        &self,
        tag: Option<MentionTag>,
        active_matters_only: bool,
    ) -> GuiResult<Vec<MentionTriageRow>> {
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .open_mention_triage(tag, active_matters_only)?)
    }

    // ----- Local Reference Binder (zero DB changes) -------------------------

    /// Returns the workstation-local Reference Binder folder path, if configured.
    #[must_use]
    pub fn reference_binder_dir(&self) -> Option<PathBuf> {
        let db = self.database()?;
        crate::load_local_prefs(db).reference_binder_dir
    }

    /// Loads one office matter profile by identifier.
    pub fn office_matter_profile(&self, matter_id: &str) -> GuiResult<MatterProfile> {
        Ok(self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .matter_profile(matter_id)?)
    }

    /// Opens a linked Direct Appeal matter for a client and ties it to `trial_matter_id`
    /// with `MatterLinkRelation::AppealOf` and optional appellate docket metadata.
    pub fn open_appeal_matter_linked(
        &mut self,
        trial_matter_id: &str,
        client_id: &str,
        caption: &str,
        appellate_court_number: Option<&str>,
        entered_on: &str,
    ) -> GuiResult<String> {
        let author = self.acting_user_id()?;
        let appeal_id = self
            .office
            .as_mut()
            .ok_or_else(no_office)?
            .store_mut()
            .open_matter(&ProposedMatter {
                id: None,
                client_id: client_id.to_owned(),
                caption: caption.to_owned(),
                court_number: appellate_court_number
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                court_id: None,
                status: Some(MatterStatus::OnAppeal),
                custody_state: None,
                offer_state: None,
                offer_summary: None,
                charge_summary: Some("Direct Appeal".to_owned()),
                opened_on: Some(entered_on.to_owned()),
                last_contact_on: None,
                evidence_case_id: None,
                author_user_id: author,
            })?;
        self.link_matters_with_appellate_details(
            &appeal_id,
            trial_matter_id,
            MatterLinkRelation::AppealOf,
            appellate_court_number,
            None,
        )?;
        Ok(appeal_id)
    }

    /// Builds a Witness Cross / Impeachment Sheet read model for one person entity.
    pub fn witness_impeachment_sheet(
        &self,
        entity_id: &str,
        audience: ExportAudience,
    ) -> GuiResult<crate::WitnessImpeachmentSheet> {
        let case_id = self.active_case_id()?;
        Ok(self
            .store
            .witness_impeachment_sheet(case_id, entity_id, audience)?)
    }

    /// Persists the workstation-local Reference Binder folder path.
    pub fn set_reference_binder_dir(&self, dir: Option<PathBuf>) -> GuiResult<()> {
        let Some(db) = self.database() else {
            return Err(GuiError::new(
                "open a workspace database before pinning a reference folder",
            ));
        };
        let mut prefs = crate::load_local_prefs(db);
        prefs.reference_binder_dir = dir;
        crate::save_local_prefs(db, &prefs)
            .map_err(|e| GuiError::new(format!("could not save local preferences: {e}")))
    }

    /// Lists `.pdf` files in the workstation-local Reference Binder folder.
    #[must_use]
    pub fn reference_binder_pdfs(&self) -> Vec<crate::ReferenceBinderEntry> {
        self.reference_binder_dir()
            .map(|dir| crate::list_reference_pdfs(&dir))
            .unwrap_or_default()
    }

    // ----- Privileged Cross Chapter Builder & Proof Outline -----------------

    /// Loads the Pozner & Dodd § 10.08 prepared Cross-Examination Plan for one witness.
    pub fn cross_examination_plan(
        &self,
        witness_entity_id: &str,
    ) -> GuiResult<crate::WitnessCrossPlan> {
        let case_id = self.active_case_id()?;
        Ok(self
            .store
            .cross_examination_plan(case_id, witness_entity_id)?)
    }

    /// Creates one editable Pozner & Dodd cross-examination chapter for a witness.
    pub fn create_cross_chapter(
        &mut self,
        witness_entity_id: &str,
        title: &str,
        goal: Option<&str>,
    ) -> GuiResult<String> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.create_cross_chapter(
            &case_id,
            &crate::ProposedCrossChapter {
                witness_entity_id: witness_entity_id.to_owned(),
                title: title.to_owned(),
                goal: goal.map(str::to_owned),
                author,
            },
        )?)
    }

    /// Appends one leading-fact line to a cross-examination chapter.
    pub fn add_cross_chapter_line(
        &mut self,
        chapter_id: &str,
        leading_statement: &str,
        content_id: Option<&str>,
        tactic_note: Option<&str>,
    ) -> GuiResult<String> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.add_cross_chapter_line(
            &case_id,
            chapter_id,
            &crate::ProposedCrossLine {
                leading_statement: leading_statement.to_owned(),
                content_id: content_id.map(str::to_owned),
                tactic_note: tactic_note.map(str::to_owned),
                author,
            },
        )?)
    }

    /// Deletes one cross-examination chapter (leaving underlying evidence untouched).
    pub fn delete_cross_chapter(&mut self, chapter_id: &str) -> GuiResult<()> {
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.delete_cross_chapter(&case_id, chapter_id)?)
    }

    /// Deletes one cross-examination leading-fact line (leaving evidence untouched).
    pub fn delete_cross_chapter_line(&mut self, line_id: &str) -> GuiResult<()> {
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.delete_cross_chapter_line(&case_id, line_id)?)
    }

    /// Reorders chapters for a witness.
    pub fn reorder_cross_chapters(
        &mut self,
        witness_entity_id: &str,
        ordered_ids: &[String],
    ) -> GuiResult<()> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self
            .store
            .reorder_cross_chapters(&case_id, witness_entity_id, ordered_ids, &author)?)
    }

    /// Renders a print-ready HTML Pozner & Dodd § 10.08 prepared Cross Plan.
    pub fn export_cross_plan_html(&self, witness_entity_id: &str) -> GuiResult<String> {
        let plan = self.cross_examination_plan(witness_entity_id)?;
        Ok(crate::render_cross_plan_html(&plan))
    }

    /// Builds the plain-language courtroom Proof Outline for the active case.
    pub fn proof_outline(&self, audience: ExportAudience) -> GuiResult<crate::ProofOutline> {
        let case_id = self.active_case_id()?;
        Ok(self.store.proof_outline(case_id, audience)?)
    }

    /// Renders a print-ready HTML courtroom Proof Outline for the active case.
    pub fn export_proof_outline_html(&self, audience: ExportAudience) -> GuiResult<String> {
        let outline = self.proof_outline(audience)?;
        Ok(crate::render_proof_outline_html(&outline))
    }

    /// Links two matters of the same client with a typed relation (including appellate links).
    pub fn link_matters(
        &mut self,
        matter_id: &str,
        related_matter_id: &str,
        relation: MatterLinkRelation,
    ) -> GuiResult<String> {
        let id = self
            .office
            .as_ref()
            .ok_or_else(no_office)?
            .store()
            .link_matters_typed(matter_id, related_matter_id, relation)?;
        self.refresh_court().ok();
        Ok(id)
    }

    /// Updates a charge's posture in the active evidence case.
    pub fn update_charge_posture(
        &mut self,
        charge_id: &str,
        posture: crate::ChargePosture,
    ) -> GuiResult<()> {
        let case_id = self.active_case_id()?.clone();
        self.store
            .update_charge_posture(&case_id, charge_id, posture)?;
        Ok(())
    }

    /// Records a charge's disposition (and optional amended citation/grade) in the active case.
    pub fn dispose_charge(
        &mut self,
        charge_id: &str,
        posture: crate::ChargePosture,
        disposition: Option<&str>,
        amended_citation: Option<&str>,
        amended_grade: Option<&str>,
    ) -> GuiResult<()> {
        let case_id = self.active_case_id()?.clone();
        self.store.dispose_charge(
            &case_id,
            charge_id,
            posture,
            disposition,
            amended_citation,
            amended_grade,
        )?;
        Ok(())
    }

    /// Re-assesses an existing element mapping in the active case by superseding it.
    pub fn revise_element_mapping(
        &mut self,
        element_link_id: &str,
        assessment: ElementAssessment,
        notes: Option<String>,
    ) -> GuiResult<AuthoredElementMapping> {
        let case_id = self.active_case_id()?.clone();
        let author = self
            .acting_user()
            .map(|u| u.display_name.clone())
            .ok_or_else(|| GuiError::new("Choose an acting user first."))?;
        Ok(self.store.revise_element_mapping(
            &case_id,
            element_link_id,
            &crate::RevisedElementMapping {
                id: None,
                assessment,
                notes,
                author,
            },
        )?)
    }

    /// Sets the protective-order / redaction flag on a source in the active case.
    pub fn set_source_disclosure_restriction(
        &mut self,
        source_id: &str,
        restriction: crate::DisclosureRestriction,
    ) -> GuiResult<()> {
        let case_id = self.active_case_id()?.clone();
        self.store
            .set_source_disclosure_restriction(&case_id, source_id, restriction)?;
        Ok(())
    }

    /// Sets the protective-order / redaction flag on a production in the active case.
    pub fn set_production_disclosure_restriction(
        &mut self,
        production_id: &str,
        restriction: crate::DisclosureRestriction,
    ) -> GuiResult<()> {
        let case_id = self.active_case_id()?.clone();
        self.store
            .set_production_disclosure_restriction(&case_id, production_id, restriction)?;
        Ok(())
    }

    /// Renders a print-ready HTML Witness Cross / Impeachment Sheet for one witness entity.
    pub fn witness_impeachment_html(
        &self,
        entity_id: &str,
        audience: ExportAudience,
    ) -> GuiResult<String> {
        let case_id = self.active_case_id()?;
        let sheet = self
            .store
            .witness_impeachment_sheet(case_id, entity_id, audience)?;
        Ok(crate::render_witness_impeachment_html(&sheet))
    }

    /// Renders a print-ready HTML Suppression / Motion Timeline across the requested lanes.
    pub fn motion_timeline_html(
        &self,
        lanes: &[crate::TimelineLane],
        audience: ExportAudience,
    ) -> GuiResult<String> {
        let case_id = self.active_case_id()?;
        let export = self
            .store
            .motion_timeline_export(case_id, lanes, audience)?;
        Ok(crate::render_motion_timeline_html(&export))
    }

    /// Returns `(entity_id, display_name)` for person entities in the active case.
    pub fn case_person_entities(&self) -> GuiResult<Vec<(String, String)>> {
        let case_id = self.active_case_id()?;
        let candidates = self.store.entity_candidates(case_id, "", 200)?;
        Ok(candidates
            .into_iter()
            .filter(|e| e.kind == "person")
            .map(|e| (e.id, e.display_name))
            .collect())
    }

    /// Suggested jurisdiction-editable statutory post-judgment deadlines computed
    /// from `entered_on` (`YYYY-MM-DD`). Defenders review and adjust each date
    /// before saving.
    pub fn statutory_post_judgment_deadlines(entered_on: &str) -> Vec<(String, String)> {
        let base = CivilDate::parse(entered_on);
        let add_days =
            |days: i64| base.map_or_else(|| entered_on.to_owned(), |d| d.add_days(days).to_text());
        vec![
            ("Notice of Appeal due".to_owned(), add_days(30)),
            (
                "Motion for New Trial / Reconsider Sentence due".to_owned(),
                add_days(14),
            ),
            (
                "Appellate Counsel Appointment / Trial File Transfer".to_owned(),
                add_days(14),
            ),
            (
                "Expungement / Sealing eligibility review".to_owned(),
                add_days(365),
            ),
        ]
    }

    /// Global office search paired with conservative cross-case entity mention
    /// hits for conflict checking. Never merges records.
    pub fn office_search(&self, query: &str, limit: u32) -> GuiResult<GlobalSearchResults> {
        let office_hits = match self.office.as_ref() {
            Some(office) => office.store().search(query, limit)?,
            None => Vec::new(),
        };
        let conflict_mentions = self.store.cross_case_entity_matches(query, limit)?;
        Ok(GlobalSearchResults {
            office_hits,
            conflict_mentions,
        })
    }

    /// Global **All Cases & Names** search view for the top-bar search dropdown.
    ///
    /// - When `query` is blank, returns today's docket pinned at the top, followed
    ///   by all office matters, unlinked standalone evidence cases, and clients.
    /// - When `query` is non-empty, returns matching matters, clients (including
    ///   aliases, contacts, DOB, alerts), standalone evidence cases, and
    ///   conservative cross-case person/entity mentions. Office notes are omitted
    ///   to keep global navigation focused on cases and names, and evidence
    ///   passages remain strictly case-isolated.
    pub fn global_search_view(&self, query: &str, limit: u32) -> GlobalSearchView {
        let trimmed = query.trim();
        let cap = limit as usize;

        let all_matters = self
            .office
            .as_ref()
            .and_then(|office| office.store().matters().ok())
            .unwrap_or_default();
        let all_clients = self
            .office
            .as_ref()
            .and_then(|office| office.store().clients().ok())
            .unwrap_or_default();

        let linked_case_ids: std::collections::HashSet<String> = all_matters
            .iter()
            .filter_map(|m| m.evidence_case_id.clone())
            .collect();

        if trimmed.is_empty() {
            let docket_today = self
                .docket
                .as_ref()
                .map(|docket| {
                    docket
                        .rows
                        .iter()
                        .map(|row| {
                            let matter_id = row.entry.matters.first().map(|m| m.id.clone());
                            let time = row.entry.time.as_deref().unwrap_or("Docket");
                            let kind = row.entry.appearance_type.as_str();
                            let cause_list = row
                                .entry
                                .matters
                                .iter()
                                .map(|m| m.court_number.as_deref().unwrap_or(&m.caption))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let subtitle = if cause_list.is_empty() {
                                format!("{time} · {kind}")
                            } else {
                                format!("{time} · {kind} · {cause_list}")
                            };
                            GlobalDocketItem {
                                matter_id,
                                client_id: row.entry.client_id.clone(),
                                client_name: row.entry.client.clone(),
                                subtitle,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();

            let matters = all_matters
                .into_iter()
                .map(|m| GlobalMatterItem {
                    matter_id: m.id,
                    client_name: m.client,
                    caption: m.caption,
                    court_number: m.court_number,
                    charge_summary: m.charge_summary,
                    evidence_case_id: m.evidence_case_id,
                })
                .collect();

            let standalone_cases = self
                .cases
                .iter()
                .filter(|(cid, _)| !linked_case_ids.contains(cid.0.as_str()))
                .cloned()
                .collect();

            let clients = all_clients
                .into_iter()
                .map(|(client_id, display_name)| GlobalClientItem {
                    client_id,
                    display_name,
                })
                .collect();

            return GlobalSearchView {
                query: String::new(),
                docket_today,
                matters,
                standalone_cases,
                clients,
                office_hits: Vec::new(),
                conflict_mentions: Vec::new(),
            };
        }

        let q_lower = trimmed.to_ascii_lowercase();
        let mut office_hits: Vec<OfficeSearchHit> = Vec::new();
        let mut seen: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();

        if let Some(office) = self.office.as_ref() {
            let mut try_queries = vec![trimmed.to_owned()];
            let prefix_q = live_office_prefix_query(trimmed);
            if prefix_q != trimmed {
                try_queries.push(prefix_q);
            }
            for candidate in try_queries {
                if let Ok(hits) = office.store().search(&candidate, limit) {
                    for hit in hits {
                        // Omit office notes from global search per design.
                        if hit.kind == "note" {
                            continue;
                        }
                        if seen.insert((hit.kind.clone(), hit.subject_id.clone())) {
                            office_hits.push(hit);
                            if office_hits.len() >= cap {
                                break;
                            }
                        }
                    }
                }
                if office_hits.len() >= cap {
                    break;
                }
            }
        }

        // Substring fallback for partial words, court numbers, and linked case names.
        let case_names_by_id: std::collections::HashMap<&str, &str> = self
            .cases
            .iter()
            .map(|(id, name)| (id.0.as_str(), name.as_str()))
            .collect();
        for m in &all_matters {
            if office_hits.len() >= cap {
                break;
            }
            let linked_name = m
                .evidence_case_id
                .as_deref()
                .and_then(|cid| case_names_by_id.get(cid).copied())
                .unwrap_or("");
            let matches = m.client.to_ascii_lowercase().contains(&q_lower)
                || m.caption.to_ascii_lowercase().contains(&q_lower)
                || m.court_number
                    .as_deref()
                    .is_some_and(|n| n.to_ascii_lowercase().contains(&q_lower))
                || m.charge_summary
                    .as_deref()
                    .is_some_and(|c| c.to_ascii_lowercase().contains(&q_lower))
                || linked_name.to_ascii_lowercase().contains(&q_lower);
            if matches && seen.insert(("matter".to_owned(), m.id.clone())) {
                let excerpt = match (&m.court_number, &m.charge_summary) {
                    (Some(num), Some(ch)) => format!("{num} · {ch}"),
                    (Some(num), None) => num.clone(),
                    (None, Some(ch)) => ch.clone(),
                    (None, None) => m.status.clone(),
                };
                office_hits.push(OfficeSearchHit {
                    kind: "matter".to_owned(),
                    subject_id: m.id.clone(),
                    title: m.caption.clone(),
                    excerpt,
                    client: Some(m.client.clone()),
                });
            }
        }
        for (client_id, display_name) in &all_clients {
            if office_hits.len() >= cap {
                break;
            }
            if display_name.to_ascii_lowercase().contains(&q_lower)
                && seen.insert(("client".to_owned(), client_id.clone()))
            {
                office_hits.push(OfficeSearchHit {
                    kind: "client".to_owned(),
                    subject_id: client_id.clone(),
                    title: display_name.clone(),
                    excerpt: "Client".to_owned(),
                    client: None,
                });
            }
        }

        let standalone_cases = self
            .cases
            .iter()
            .filter(|(cid, name)| {
                !linked_case_ids.contains(cid.0.as_str())
                    && name.to_ascii_lowercase().contains(&q_lower)
            })
            .take(cap)
            .cloned()
            .collect();

        let conflict_mentions = self
            .store
            .cross_case_entity_matches(trimmed, limit)
            .unwrap_or_default();

        GlobalSearchView {
            query: trimmed.to_owned(),
            docket_today: Vec::new(),
            matters: Vec::new(),
            standalone_cases,
            clients: Vec::new(),
            office_hits,
            conflict_mentions,
        }
    }

    /// **Current Case** search view for the top-bar search dropdown.
    ///
    /// - When `query` is blank, returns a quick-jump index for the open case:
    ///   discovery files/sources, people/entities, open deadlines, and privileged
    ///   issues.
    /// - When `query` is non-empty, searches all text-based content in the case:
    ///   discovery passages (FTS5), discovery sources, people/entities, client
    ///   sheet fields & case log notes, deadlines, charges/elements, timeline
    ///   events, propositions, and privileged issues.
    pub fn case_search_view(
        &self,
        matter_id: Option<&str>,
        case_id: Option<&CaseId>,
        query: &str,
        limit: u32,
    ) -> CaseSearchView {
        let trimmed = query.trim();
        let q_lower = trimmed.to_ascii_lowercase();
        let cap = limit as usize;

        let sheet = matter_id.and_then(|mid| self.client_sheet_for_matter(mid).ok());
        let resolved_case_id: Option<CaseId> = case_id.cloned().or_else(|| {
            matter_id.and_then(|mid| {
                self.office
                    .as_ref()
                    .and_then(|office| office.store().matter_profile(mid).ok())
                    .and_then(|profile| profile.evidence_case_id)
                    .map(CaseId)
                    .filter(|cid| self.cases.iter().any(|(known, _)| known == cid))
            })
        });

        let mut passages = Vec::new();
        let mut sources = Vec::new();
        let mut entities = Vec::new();
        let mut sheet_items = Vec::new();
        let mut deadlines = Vec::new();
        let mut analysis = Vec::new();

        if let Some(cid) = resolved_case_id.as_ref() {
            // Discovery sources.
            if let Ok(all_sources) = self.store.enrichment_sources(cid) {
                for src in all_sources {
                    let matches = trimmed.is_empty()
                        || src.name.to_ascii_lowercase().contains(&q_lower)
                        || src.kind.to_ascii_lowercase().contains(&q_lower)
                        || src
                            .profile_role
                            .as_deref()
                            .is_some_and(|r| r.to_ascii_lowercase().contains(&q_lower));
                    if matches {
                        let subtitle = match src.profile_role.as_deref() {
                            Some(role) => {
                                format!("{} · {} · {} passages", src.kind, role, src.passages)
                            }
                            None => format!("{} · {} passages", src.kind, src.passages),
                        };
                        sources.push(CaseSearchItem {
                            kind: CaseSearchItemKind::Source {
                                source_id: src.source_id,
                                modality: src.kind,
                                passages: src.passages,
                            },
                            title: src.name,
                            subtitle,
                        });
                        if sources.len() >= cap {
                            break;
                        }
                    }
                }
            }

            // People / entities in the case.
            if let Ok(all_entities) = self.store.entity_candidates(cid, "", 200) {
                for ent in all_entities {
                    let matches = trimmed.is_empty()
                        || ent.display_name.to_ascii_lowercase().contains(&q_lower)
                        || ent.kind.to_ascii_lowercase().contains(&q_lower)
                        || ent
                            .notes
                            .as_deref()
                            .is_some_and(|n| n.to_ascii_lowercase().contains(&q_lower));
                    if matches {
                        let subtitle = match ent.notes.as_deref() {
                            Some(n) if !n.trim().is_empty() => format!("{} · {n}", ent.kind),
                            _ => ent.kind.clone(),
                        };
                        entities.push(CaseSearchItem {
                            kind: CaseSearchItemKind::Entity {
                                entity_id: ent.id,
                                kind: ent.kind,
                                display_name: ent.display_name.clone(),
                            },
                            title: ent.display_name,
                            subtitle,
                        });
                        if entities.len() >= cap {
                            break;
                        }
                    }
                }
            }

            // Full-text discovery passages (only when typing).
            if !trimmed.is_empty() {
                let hits = self.live_case_passage_search(cid, trimmed, limit);
                for hit in hits {
                    let subtitle =
                        format!("{} @ {} [{}]", hit.source, hit.locator, hit.review_state);
                    passages.push(CaseSearchItem {
                        kind: CaseSearchItemKind::Passage {
                            content_id: hit.id,
                            source_name: hit.source,
                            locator: hit.locator,
                            review_state: hit.review_state,
                        },
                        title: hit.excerpt,
                        subtitle,
                    });
                }
            }

            // Privileged issues (shown in both zero-query quick-jump and query search).
            if let Ok(issues) = self.store.issue_workspaces(cid) {
                for issue in issues {
                    let matches = trimmed.is_empty()
                        || issue.title.to_ascii_lowercase().contains(&q_lower)
                        || issue.body.to_ascii_lowercase().contains(&q_lower)
                        || issue.status.to_ascii_lowercase().contains(&q_lower);
                    if matches {
                        let subtitle = if issue.body.trim().is_empty() {
                            issue.status.clone()
                        } else {
                            format!("{} · {}", issue.status, issue.body.trim())
                        };
                        analysis.push(CaseSearchItem {
                            kind: CaseSearchItemKind::PrivilegedIssue,
                            title: issue.title,
                            subtitle,
                        });
                    }
                }
            }

            // Deeper analysis records (charges, timeline, propositions) when typing.
            if !trimmed.is_empty() {
                if let Ok(standing) = self.store.case_standing(cid) {
                    for ch in standing.charges {
                        let elem_hit = ch
                            .elements
                            .iter()
                            .find(|e| e.element.to_ascii_lowercase().contains(&q_lower));
                        let charge_hit = ch.charge.to_ascii_lowercase().contains(&q_lower)
                            || ch
                                .citation
                                .as_deref()
                                .is_some_and(|c| c.to_ascii_lowercase().contains(&q_lower));
                        if charge_hit || elem_hit.is_some() {
                            let subtitle = match elem_hit {
                                Some(el) => format!("Element {}: {}", el.ordinal, el.element),
                                None => ch.citation.unwrap_or_else(|| ch.posture.clone()),
                            };
                            analysis.push(CaseSearchItem {
                                kind: CaseSearchItemKind::Charge,
                                title: ch.charge,
                                subtitle,
                            });
                        }
                    }
                }
                if let Ok(timeline) = self.store.contested_timeline(cid) {
                    for ev in timeline {
                        let matches = ev.label.to_ascii_lowercase().contains(&q_lower)
                            || ev
                                .location
                                .as_deref()
                                .is_some_and(|l| l.to_ascii_lowercase().contains(&q_lower))
                            || ev
                                .raw_time
                                .as_deref()
                                .is_some_and(|t| t.to_ascii_lowercase().contains(&q_lower))
                            || ev
                                .proposition
                                .as_deref()
                                .is_some_and(|p| p.to_ascii_lowercase().contains(&q_lower));
                        if matches {
                            let time = ev
                                .raw_time
                                .or(ev.normalized_start)
                                .unwrap_or_else(|| ev.lane.clone());
                            let subtitle = match ev.location {
                                Some(loc) => format!("{time} · {loc}"),
                                None => time,
                            };
                            analysis.push(CaseSearchItem {
                                kind: CaseSearchItemKind::TimelineEvent,
                                title: ev.label,
                                subtitle,
                            });
                        }
                    }
                }
                if let Ok(packets) = self.store.proposition_packets(cid) {
                    for pkt in packets {
                        if pkt.proposition.to_ascii_lowercase().contains(&q_lower)
                            || pkt.status.to_ascii_lowercase().contains(&q_lower)
                        {
                            analysis.push(CaseSearchItem {
                                kind: CaseSearchItemKind::Proposition,
                                title: pkt.proposition,
                                subtitle: pkt.status,
                            });
                        }
                    }
                }
            }
        }

        // Client Sheet: open deadlines (zero-query & query) + notes/fields (query).
        if let Some(sheet) = sheet {
            for sm in &sheet.matters {
                for dl in &sm.matter.deadlines {
                    let matches = trimmed.is_empty()
                        || dl.description.to_ascii_lowercase().contains(&q_lower)
                        || dl.due_date.to_ascii_lowercase().contains(&q_lower)
                        || dl.origin.to_ascii_lowercase().contains(&q_lower);
                    if matches {
                        let cause = sm
                            .matter
                            .court_number
                            .as_deref()
                            .unwrap_or(&sm.matter.caption);
                        deadlines.push(CaseSearchItem {
                            kind: CaseSearchItemKind::Deadline {
                                due_date: dl.due_date.clone(),
                                overdue: dl.days_remaining < 0,
                            },
                            title: dl.description.clone(),
                            subtitle: format!("Due {} · {cause}", dl.due_date),
                        });
                    }
                }
            }

            if !trimmed.is_empty() {
                for alert in &sheet.client.alerts {
                    if alert.text.to_ascii_lowercase().contains(&q_lower) {
                        sheet_items.push(CaseSearchItem {
                            kind: CaseSearchItemKind::SheetNote {
                                label: "Alert".to_owned(),
                            },
                            title: alert.text.clone(),
                            subtitle: "Client Alert".to_owned(),
                        });
                    }
                }
                if let Some(cov) = &sheet.coverage
                    && cov.body.to_ascii_lowercase().contains(&q_lower)
                {
                    sheet_items.push(CaseSearchItem {
                        kind: CaseSearchItemKind::SheetNote {
                            label: "Coverage".to_owned(),
                        },
                        title: cov.body.clone(),
                        subtitle: "Disposition / Coverage Note".to_owned(),
                    });
                }
                for (label, text) in [
                    ("Location", sheet.client.location.as_deref()),
                    ("Uncharged", sheet.client.uncharged.as_deref()),
                    ("History", sheet.client.history.as_deref()),
                    ("Client Notes", sheet.client.notes.as_deref()),
                ] {
                    if let Some(val) = text
                        && val.to_ascii_lowercase().contains(&q_lower)
                    {
                        sheet_items.push(CaseSearchItem {
                            kind: CaseSearchItemKind::SheetNote {
                                label: label.to_owned(),
                            },
                            title: val.to_owned(),
                            subtitle: format!("Client Sheet · {label}"),
                        });
                    }
                }
                for sm in &sheet.matters {
                    let cause = sm
                        .matter
                        .court_number
                        .as_deref()
                        .unwrap_or(&sm.matter.caption);
                    for (field, val) in [
                        ("Facts", sm.matter.facts_summary.as_deref()),
                        ("Offer", sm.matter.offer_summary.as_deref()),
                        ("Bond", sm.matter.bond.as_deref()),
                        ("Charges", sm.matter.charge_summary.as_deref()),
                        ("Disposition", sm.matter.disposition.as_deref()),
                    ] {
                        if let Some(text) = val
                            && text.to_ascii_lowercase().contains(&q_lower)
                        {
                            sheet_items.push(CaseSearchItem {
                                kind: CaseSearchItemKind::SheetNote {
                                    label: field.to_owned(),
                                },
                                title: text.to_owned(),
                                subtitle: format!("{cause} · {field}"),
                            });
                        }
                    }
                }
                for entry in &sheet.log {
                    if entry.body.to_ascii_lowercase().contains(&q_lower)
                        || entry.label.to_ascii_lowercase().contains(&q_lower)
                        || entry.date.to_ascii_lowercase().contains(&q_lower)
                    {
                        sheet_items.push(CaseSearchItem {
                            kind: CaseSearchItemKind::SheetNote {
                                label: entry.label.clone(),
                            },
                            title: entry.body.clone(),
                            subtitle: format!("{} · {}", entry.date, entry.label),
                        });
                        if sheet_items.len() >= cap {
                            break;
                        }
                    }
                }
            }
        }

        analysis.truncate(cap);
        deadlines.truncate(cap);

        CaseSearchView {
            query: trimmed.to_owned(),
            passages,
            sources,
            entities,
            sheet_items,
            deadlines,
            analysis,
        }
    }

    /// Runs live FTS5 passage search inside one case, supporting prefix typing
    /// and graceful fallback when a user is mid-way through punctuation/quotes.
    fn live_case_passage_search(
        &self,
        case_id: &CaseId,
        query: &str,
        limit: u32,
    ) -> Vec<SearchHit> {
        let prefix_q = live_evidence_fts_query(query);
        if !prefix_q.is_empty()
            && let Ok(hits) = self.store.search(case_id, &prefix_q, limit)
            && !hits.is_empty()
        {
            return hits;
        }
        if let Ok(hits) = self.store.search(case_id, query, limit) {
            return hits;
        }
        let safe = live_evidence_safe_fallback(query);
        if !safe.is_empty()
            && let Ok(hits) = self.store.search(case_id, &safe, limit)
        {
            return hits;
        }
        Vec::new()
    }

    // ----- structured evidence read models & typed non-JSON writes ----------

    /// Structured overview of the selected case.
    pub fn case_overview(&self) -> GuiResult<Overview> {
        Ok(self.store.overview(self.active_case_id()?)?)
    }

    /// Structured element-by-element standing of the selected case.
    pub fn case_standing_data(&self) -> GuiResult<CaseStanding> {
        Ok(self.store.case_standing(self.active_case_id()?)?)
    }

    /// Structured discovery ledger of the selected case.
    pub fn discovery_ledger_data(&self) -> GuiResult<Vec<DiscoveryItem>> {
        Ok(self.store.discovery_ledger(self.active_case_id()?)?)
    }

    /// Structured charge-element matrix of the selected case.
    pub fn element_matrix_data(&self) -> GuiResult<Vec<ElementRow>> {
        Ok(self.store.element_matrix(self.active_case_id()?)?)
    }

    /// Structured lane-preserving timeline of the selected case.
    pub fn contested_timeline_data(&self) -> GuiResult<Vec<TimelineEntry>> {
        Ok(self.store.contested_timeline(self.active_case_id()?)?)
    }

    /// Structured proposition packets of the selected case.
    pub fn proposition_packets_data(&self) -> GuiResult<Vec<PropositionPacket>> {
        Ok(self.store.proposition_packets(self.active_case_id()?)?)
    }

    /// Structured deterministic digest of the selected case.
    pub fn case_digest_data(&self, audience: ExportAudience) -> GuiResult<CaseDigest> {
        Ok(self.store.case_digest(self.active_case_id()?, audience)?)
    }

    /// Structured review queue of the selected case.
    pub fn review_queue_data(&self) -> GuiResult<Vec<ReviewQueueItem>> {
        Ok(self.store.review_queue(self.active_case_id()?)?)
    }

    /// Structured full-text search hits in the selected case.
    pub fn search_hits(&self, query: &str, limit: u32) -> GuiResult<Vec<SearchHit>> {
        Ok(self.store.search(self.active_case_id()?, query, limit)?)
    }

    /// Prefix-friendly, syntax-tolerant full-text search hits in the selected
    /// case for live UI syncing.
    pub fn live_search_hits(&self, query: &str, limit: u32) -> Vec<SearchHit> {
        let Ok(case_id) = self.active_case_id() else {
            return Vec::new();
        };
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        self.live_case_passage_search(case_id, trimmed, limit)
    }

    /// Finds the office matter linked to an evidence case, if one exists.
    pub fn matter_id_for_case(&self, case_id: &CaseId) -> Option<String> {
        self.office
            .as_ref()
            .and_then(|office| office.store().matters().ok())
            .and_then(|matters| {
                matters
                    .into_iter()
                    .find(|m| m.evidence_case_id.as_deref() == Some(case_id.0.as_str()))
                    .map(|m| m.id)
            })
    }

    /// Structured privileged issue workspaces of the selected case.
    pub fn issue_workspaces_data(&self) -> GuiResult<Vec<IssueWorkspace>> {
        Ok(self.store.issue_workspaces(self.active_case_id()?)?)
    }

    /// Passages inside one source of the selected case, in original order.
    pub fn source_passages(&self, source_id: &str) -> GuiResult<Vec<EnrichmentPassage>> {
        Ok(self
            .store
            .enrichment_passages(self.active_case_id()?, source_id)?)
    }

    /// Preview descriptor for any passage in the selected case (not only an
    /// active enrichment sweep).
    pub fn passage_preview(&self, passage: &EnrichmentPassage) -> GuiResult<PreviewDescriptor> {
        Ok(self
            .store
            .preview_descriptor(self.active_case_id()?, passage)?)
    }

    /// Propositions in the selected case as `(id, text)` for typed pickers.
    pub fn case_propositions(&self) -> GuiResult<Vec<(String, String)>> {
        Ok(self.store.propositions(self.active_case_id()?)?)
    }

    /// Charge elements in the selected case as `(element_id, charge, text)`.
    pub fn case_elements(&self) -> GuiResult<Vec<(String, String, String)>> {
        Ok(self.store.elements(self.active_case_id()?)?)
    }

    /// Deterministic arrival summary for every production in the selected case.
    pub fn production_summaries(&self) -> GuiResult<Vec<ProductionArrivalSummary>> {
        let case_id = self.active_case_id()?;
        let productions = self.store.productions(case_id)?;
        let mut summaries = Vec::with_capacity(productions.len());
        for production in productions {
            summaries.push(self.store.production_summary(case_id, &production.id)?);
        }
        Ok(summaries)
    }

    /// Records a review decision on a content passage directly from an
    /// interactive viewer without making the user copy UUIDs or locators.
    ///
    /// Rule 17 holds structurally: reaching `Verified` requires
    /// `preview_verified == true` (the viewer confirmed a hash-verified
    /// original is open) and looks up the passage's stored verbatim locator.
    pub fn review_content_in_context(
        &mut self,
        content_id: &str,
        to_state: ReviewState,
        basis: Option<String>,
        preview_verified: bool,
    ) -> GuiResult<ReviewEvent> {
        let actor = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        let locator = if to_state == ReviewState::Verified {
            if !preview_verified {
                return Err(GuiError::new(
                    "Verify requires viewing the hash-verified original alongside the passage.",
                ));
            }
            Some(self.store.content_locator(&case_id, content_id)?)
        } else {
            None
        };
        Ok(self.store.apply_review(
            &case_id,
            &ReviewDecision {
                target: ReviewTarget::Content,
                target_id: content_id.to_owned(),
                to_state,
                actor,
                basis,
                verified_against_locator: locator,
            },
        )?)
    }

    /// Authors a contested proposition under the active user (no JSON).
    pub fn author_proposition(&mut self, text: &str) -> GuiResult<AuthoredProposition> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.author_proposition(
            &case_id,
            &ProposedProposition {
                id: None,
                text: text.to_owned(),
                author,
            },
        )?)
    }

    /// Links two case nodes with a required rationale under the active user.
    pub fn link_evidence_typed(
        &mut self,
        from: NodeRef,
        relation: EdgeKind,
        to: NodeRef,
        rationale: &str,
    ) -> GuiResult<AuthoredLink> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.link_evidence(
            &case_id,
            &ProposedLink {
                id: None,
                from,
                relation,
                to,
                rationale: rationale.to_owned(),
                author,
            },
        )?)
    }

    /// Records a charge and its ordered statutory elements (no JSON).
    pub fn author_charge_typed(&mut self, charge: &ProposedCharge) -> GuiResult<AuthoredCharge> {
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.record_charge(&case_id, charge)?)
    }

    /// Maps a proposition to a statutory element under the active user.
    pub fn map_element_typed(
        &mut self,
        element_id: &str,
        proposition_id: &str,
        assessment: ElementAssessment,
        notes: Option<&str>,
    ) -> GuiResult<AuthoredElementMapping> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.map_element(
            &case_id,
            &ProposedElementMapping {
                id: None,
                element_id: element_id.to_owned(),
                proposition_id: proposition_id.to_owned(),
                assessment,
                notes: notes.map(str::to_owned),
                author,
            },
        )?)
    }

    /// Authors a privileged work-product item under the active user.
    pub fn author_advocacy_typed(
        &mut self,
        kind: AdvocacyKind,
        title: &str,
        body: &str,
    ) -> GuiResult<WorkProductVersion> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.author_advocacy_item(
            &case_id,
            &ProposedAdvocacyItem {
                id: None,
                kind,
                title: title.to_owned(),
                body: body.to_owned(),
                status: Some("open".to_owned()),
                author,
            },
        )?)
    }

    /// Attaches a privileged annotation to a case node under the active user.
    pub fn annotate_typed(&mut self, target: NodeRef, body: &str) -> GuiResult<WorkProductVersion> {
        let author = self.require_acting_name()?;
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.annotate(
            &case_id,
            &ProposedAnnotation {
                id: None,
                target,
                body: body.to_owned(),
                author,
            },
        )?)
    }

    /// Scans dropped files/folders into a classified [`DiscoveryDropPlan`].
    pub fn plan_discovery_drop(&self, paths: &[PathBuf]) -> GuiResult<DiscoveryDropPlan> {
        let today = self
            .office
            .as_ref()
            .and_then(|desk| desk.today().ok())
            .unwrap_or_default();
        Ok(scan_discovery_paths(paths, &today)?)
    }

    /// Opens a production (when not targeting an existing one) and ingests a
    /// [`DiscoveryDropPlan`] immediately into the active case.
    pub fn ingest_dropped_plan(
        &mut self,
        production_label: &str,
        existing_production_id: Option<&str>,
        plan: &DiscoveryDropPlan,
    ) -> GuiResult<DropIntakeOutcome> {
        self.ingest_dropped_plan_with_ocr(production_label, existing_production_id, plan, None)
    }

    fn resolve_or_open_drop_production(
        &mut self,
        case_id: &CaseId,
        production_label: &str,
        existing_production_id: Option<&str>,
        plan: &DiscoveryDropPlan,
    ) -> GuiResult<(String, String)> {
        if let Some(id) = existing_production_id {
            return Ok((id.to_owned(), production_label.to_owned()));
        }
        if let Some((existing_id, existing_label)) =
            existing_drop_production(&self.store, case_id, plan)?
        {
            return Ok((existing_id, existing_label));
        }
        let label = if production_label.trim().is_empty() {
            plan.suggested_production_label.clone()
        } else {
            production_label.trim().to_owned()
        };
        let opened = self.store.open_production(
            case_id,
            &ProposedProduction {
                id: None,
                label,
                producing_party: None,
                received_at: None,
                notes: None,
            },
        )?;
        Ok((opened.id, opened.label))
    }

    /// Hybrid drop intake that routes scanned PDFs into the brokered GPU OCR
    /// queue when `ocr_profile` is available.
    pub fn ingest_dropped_plan_with_ocr(
        &mut self,
        production_label: &str,
        existing_production_id: Option<&str>,
        plan: &DiscoveryDropPlan,
        ocr_profile: Option<&crate::DocumentOcrProfile>,
    ) -> GuiResult<DropIntakeOutcome> {
        let case_id = self.active_case_id()?.clone();
        let (production_id, label) = self.resolve_or_open_drop_production(
            &case_id,
            production_label,
            existing_production_id,
            plan,
        )?;
        let outcome = if ocr_profile.is_some() {
            ingest_drop_plan_with_ocr(
                &mut self.store,
                &case_id,
                &production_id,
                &label,
                plan,
                ocr_profile,
            )?
        } else {
            ingest_drop_plan(&mut self.store, &case_id, &production_id, &label, plan)?
        };
        self.refresh_court().ok();
        Ok(outcome)
    }

    /// Ingests a dropped batch using all available adapter profiles (document
    /// GPU OCR, native CPU speech, and Tier-1 video).
    pub fn ingest_dropped_plan_with_profiles(
        &mut self,
        production_label: &str,
        existing_production_id: Option<&str>,
        plan: &DiscoveryDropPlan,
        profiles: &crate::IntakeProfiles,
    ) -> GuiResult<DropIntakeOutcome> {
        let case_id = self.active_case_id()?.clone();
        let (production_id, label) = self.resolve_or_open_drop_production(
            &case_id,
            production_label,
            existing_production_id,
            plan,
        )?;
        let outcome = ingest_drop_plan_with_profiles(
            &mut self.store,
            &case_id,
            &production_id,
            &label,
            plan,
            profiles,
        )?;
        self.refresh_court().ok();
        Ok(outcome)
    }

    /// Persists a discovery batch into the background intake queue and returns
    /// immediately without hashing or extracting on the GUI thread.
    pub fn enqueue_dropped_plan_async(
        &mut self,
        production_label: &str,
        existing_production_id: Option<&str>,
        plan: &DiscoveryDropPlan,
        storage_mode: crate::StorageMode,
    ) -> GuiResult<crate::IntakeBatchSummary> {
        let case_id = self.active_case_id()?.clone();
        let (production_id, _label) = self.resolve_or_open_drop_production(
            &case_id,
            production_label,
            existing_production_id,
            plan,
        )?;
        let summary =
            self.store
                .enqueue_intake_batch(&case_id, &production_id, plan, storage_mode)?;
        self.refresh_court().ok();
        Ok(summary)
    }

    /// Lists persistent bulk intake batches for the active case.
    pub fn intake_batches(&self) -> GuiResult<Vec<IntakeBatchSummary>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.intake_batches(case_id)?)
    }

    /// Returns one intake batch by identifier.
    pub fn intake_batch(&self, batch_id: &str) -> GuiResult<IntakeBatchSummary> {
        Ok(self.store.intake_batch(batch_id)?)
    }

    /// Returns every item of one intake batch, including per-item errors.
    pub fn intake_batch_items(&self, batch_id: &str) -> GuiResult<Vec<IntakeBatchItemRecord>> {
        Ok(self.store.intake_batch_items(batch_id)?)
    }

    /// Returns the permanent production receipt for one production in the active case.
    pub fn production_receipt(&self, production_id: &str) -> GuiResult<crate::ProductionReceipt> {
        let case_id = self.active_case_id()?;
        Ok(self.store.production_receipt(case_id, production_id)?)
    }

    /// Pauses a queued or running bulk intake batch.
    pub fn pause_intake_batch(&mut self, batch_id: &str) -> GuiResult<()> {
        self.store.pause_intake_batch(batch_id)?;
        Ok(())
    }

    /// Resumes a paused bulk intake batch.
    pub fn resume_intake_batch(&mut self, batch_id: &str) -> GuiResult<()> {
        self.store.resume_intake_batch(batch_id)?;
        Ok(())
    }

    /// Cancels pending items in a bulk intake batch.
    pub fn cancel_intake_batch(&mut self, batch_id: &str) -> GuiResult<()> {
        self.store.cancel_intake_batch(batch_id)?;
        Ok(())
    }

    /// Re-queues failed items in a bulk intake batch.
    pub fn retry_failed_batch_items(&mut self, batch_id: &str) -> GuiResult<u32> {
        Ok(self.store.retry_failed_batch_items(batch_id)?)
    }

    /// Returns the production that holds one source in the active case.
    pub fn source_production_id(&self, source_id: &str) -> GuiResult<String> {
        let case_id = self.active_case_id()?.clone();
        Ok(self.store.source_identity(&case_id, source_id)?.0)
    }

    /// Reads the restriction recorded directly on one source.
    pub fn source_disclosure_restriction(
        &self,
        source_id: &str,
    ) -> GuiResult<DisclosureRestriction> {
        let case_id = self.active_case_id()?;
        let value: String = self
            .store
            .connection
            .query_row(
                "SELECT disclosure_restriction FROM sources WHERE id = ?1 AND case_id = ?2",
                params![source_id, case_id.0],
                |row| row.get(0),
            )
            .map_err(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => {
                    GuiError::new(format!("source `{source_id}` not found"))
                }
                other => GuiError::new(other.to_string()),
            })?;
        Ok(DisclosureRestriction::from_db(&value).unwrap_or_default())
    }

    /// Reads the restriction recorded directly on one production.
    pub fn production_disclosure_restriction(
        &self,
        production_id: &str,
    ) -> GuiResult<DisclosureRestriction> {
        let case_id = self.active_case_id()?;
        let value: String = self
            .store
            .connection
            .query_row(
                "SELECT COALESCE(disclosure_restriction, 'unrestricted')
                 FROM productions WHERE id = ?1 AND case_id = ?2",
                params![production_id, case_id.0],
                |row| row.get(0),
            )
            .map_err(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => {
                    GuiError::new(format!("production `{production_id}` not found"))
                }
                other => GuiError::new(other.to_string()),
            })?;
        Ok(DisclosureRestriction::from_db(&value).unwrap_or_default())
    }

    /// Returns the effective restriction for a source: the stricter of the
    /// source's own flag and its production's flag.
    pub fn effective_source_disclosure(
        &self,
        source_id: &str,
    ) -> GuiResult<DisclosureRestriction> {
        let case_id = self.active_case_id()?.clone();
        let (production_id, _, _, _, _) = self.store.source_identity(&case_id, source_id)?;
        let source = self.source_disclosure_restriction(source_id)?;
        let production = self.production_disclosure_restriction(&production_id)?;
        Ok(source.stricter(production))
    }

    /// Creates a coordinated portable `.zip` backup of this workspace's databases
    /// and managed originals vault.
    pub fn create_backup_archive(
        &self,
        archive_path: &Path,
        options: &crate::backup::BackupOptions,
    ) -> GuiResult<crate::backup::BackupManifest> {
        let evidence_db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("backup requires a persisted database on disk"))?;
        let office_db = evidence_db.with_file_name("office.sqlite");
        let office_opt = office_db.is_file().then_some(office_db.as_path());
        let vault_root = crate::storage_vault::default_vault_root();
        let artifacts_root = intake_artifacts_root(evidence_db);
        Ok(crate::backup::create_backup_archive(
            evidence_db,
            office_opt,
            vault_root.is_dir().then_some(vault_root.as_path()),
            artifacts_root.is_dir().then_some(artifacts_root.as_path()),
            archive_path,
            options,
        )?)
    }

    /// Restores a portable backup archive into a fresh data directory and
    /// vault root, returning what was actually placed on disk.
    ///
    /// The caller owns destination safety: this backend verifies every archive
    /// entry against the manifest and removes partially extracted files on
    /// failure, but it does not decide whether overwriting a destination is
    /// acceptable.
    pub fn restore_backup_archive(
        &self,
        archive_path: &Path,
        target_data_dir: &Path,
        target_vault_root: &Path,
    ) -> GuiResult<crate::backup::RestoreReport> {
        Ok(crate::backup::restore_backup_archive(
            archive_path,
            target_data_dir,
            target_vault_root,
        )?)
    }

    /// Queues background OCR, transcription, or video indexing for an
    /// already-imported source in the active case.
    pub fn enqueue_processing_for_source(&mut self, source_id: &str) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let profiles = self.hardware_status().intake_profiles(db);
        Ok(enqueue_source_processing(
            &mut self.store,
            &case_id,
            source_id,
            &profiles,
        )?)
    }

    /// Lists audio and video sources in the active case eligible for
    /// multi-camera audio cross-correlation sync.
    pub fn sync_candidates(&self, production_id: Option<&str>) -> GuiResult<Vec<SyncCandidateRow>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.sync_candidates(case_id, production_id)?)
    }

    /// Queues a zero-model multi-camera audio sync job across the selected
    /// audio/video sources in the active case.
    pub fn enqueue_video_sync(
        &mut self,
        production_id: Option<&str>,
        selected_source_ids: &[String],
    ) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let artifacts_root = intake_artifacts_root(db);
        Ok(enqueue_video_sync_job(
            &mut self.store,
            &case_id,
            production_id,
            selected_source_ids,
            &artifacts_root,
        )?)
    }

    /// Returns `temporally_overlaps` source alignments touching `source_id`.
    pub fn source_sync_alignments(
        &self,
        source_id: &str,
    ) -> GuiResult<Vec<SourceAlignmentSummary>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.source_sync_alignments(case_id, source_id)?)
    }

    /// Lists video sources in the active case with their Tier 1 retained still
    /// counts and how many stills are already indexed for visual search.
    pub fn visual_index_candidates(
        &self,
        production_id: Option<&str>,
    ) -> GuiResult<Vec<VisualIndexCandidate>> {
        let case_id = self.active_case_id()?;
        let model = match &self.hardware_status().visual_readiness {
            VisualReadiness::Ready { model_id, .. }
            | VisualReadiness::NeedsRuntime { model_id, .. } => model_id.clone(),
            VisualReadiness::NotInstalled => crate::DEFAULT_EMBED_MODEL_ID.to_owned(),
        };
        Ok(self
            .store
            .visual_index_candidates(case_id, &model, production_id)?)
    }

    /// Queues an additive visual finder indexing pass over already-extracted
    /// Tier 1 stills for the selected videos.
    pub fn enqueue_visual_index(&mut self, video_source_ids: &[String]) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let status = self.hardware_status();
        let profile = status.visual_intake_profile(db).ok_or_else(|| match status.visual_readiness {
            VisualReadiness::NeedsRuntime { reason, .. } => GuiError::new(reason),
            _ => GuiError::new(
                "Visual finder model (siglip2-base-patch16-384) is not installed; check Tools -> Setup & Hardware.",
            ),
        })?;
        Ok(enqueue_video_embed_job(
            &mut self.store,
            &case_id,
            &profile,
            video_source_ids,
        )?)
    }

    /// Lists audio and video recordings in the active case with their timed
    /// transcript counts and how many statements already have a diarization
    /// candidate observation.
    pub fn diarize_candidates(
        &self,
        production_id: Option<&str>,
    ) -> GuiResult<Vec<DiarizeCandidateRow>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.diarize_candidates(case_id, production_id)?)
    }

    /// Queues an additive anonymous speaker diarization pass (`SPEAKER_nn`)
    /// over already-transcribed audio and video recordings.
    pub fn enqueue_speaker_diarization(&mut self, source_ids: &[String]) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let status = self.hardware_status();
        let profile = status
            .diarization_intake_profile(db)
            .ok_or_else(|| match status.diarization_readiness {
                DiarizationReadiness::NeedsRuntime { reason, .. } => GuiError::new(reason),
                _ => GuiError::new(
                    "Speaker diarization pack (speaker-turns) is not installed; check Tools -> Setup & Hardware.",
                ),
            })?;
        Ok(enqueue_audio_diarize_job(
            &mut self.store,
            &case_id,
            &profile,
            source_ids,
        )?)
    }

    /// Returns `statement_content_id -> "SPEAKER_nn"` for unrejected anonymous
    /// speaker candidate edges on `source_id`.
    pub fn source_speaker_candidates(&self, source_id: &str) -> GuiResult<HashMap<String, String>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.source_speaker_candidates(case_id, source_id)?)
    }

    /// Lists videos in the active case with their full-frame scene-text OCR status.
    pub fn scene_ocr_candidates(
        &self,
        production_id: Option<&str>,
    ) -> GuiResult<Vec<SceneOcrCandidateRow>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.scene_ocr_candidates(case_id, production_id)?)
    }

    /// Queues an additive full-frame scene-text OCR pass (`turbo-ocr`) over
    /// pending Tier 1 keyframes.
    pub fn enqueue_scene_ocr(&mut self, video_source_ids: &[String]) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let status = self.hardware_status();
        let profile = status
            .scene_ocr_intake_profile(db)
            .ok_or_else(|| match status.readiness {
                OcrReadiness::NeedsRuntime { reason, .. } => GuiError::new(reason),
                OcrReadiness::NeedsCompile { .. } => GuiError::new(
                    "GPU OCR needs one-time engine setup; open Tools -> Setup & Hardware.",
                ),
                _ => GuiError::new(
                    "GPU OCR (turbo-ocr) is not ready on this machine; scene-text OCR requires GPU OCR.",
                ),
            })?;
        Ok(enqueue_video_scene_ocr_job(
            &mut self.store,
            &case_id,
            &profile,
            video_source_ids,
        )?)
    }

    /// Lists audio and video recordings in the active case with their acoustic event status.
    pub fn acoustic_event_candidates(
        &self,
        production_id: Option<&str>,
    ) -> GuiResult<Vec<AcousticEventCandidateRow>> {
        let case_id = self.active_case_id()?;
        Ok(self
            .store
            .acoustic_event_candidates(case_id, production_id)?)
    }

    /// Queues an additive non-speech acoustic event tagging pass (`acoustic-events`).
    pub fn enqueue_acoustic_events(&mut self, source_ids: &[String]) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let status = self.hardware_status();
        let profile = status
            .acoustic_intake_profile(db)
            .ok_or_else(|| match status.acoustic_readiness {
                AcousticReadiness::NeedsRuntime { reason, .. } => GuiError::new(reason),
                _ => GuiError::new(
                    "Acoustic event pack (acoustic-events) is not installed; run Gideon Setup to install it.",
                ),
            })?;
        Ok(enqueue_audio_events_job(
            &mut self.store,
            &case_id,
            &profile,
            source_ids,
        )?)
    }

    /// Lists videos in the active case with their bounded VLM scene skim status.
    pub fn caption_candidates(
        &self,
        production_id: Option<&str>,
    ) -> GuiResult<Vec<CaptionCandidateRow>> {
        let case_id = self.active_case_id()?;
        Ok(self.store.caption_candidates(case_id, production_id)?)
    }

    /// Queues an additive bounded VLM scene skim captioning pass (`vlm-scene`).
    pub fn enqueue_video_caption(&mut self, video_source_ids: &[String]) -> GuiResult<IntakeJob> {
        let case_id = self.active_case_id()?.clone();
        let db = self
            .database
            .as_deref()
            .ok_or_else(|| GuiError::new("background processing requires a persisted database"))?;
        let status = self.hardware_status();
        let profile = status
            .caption_intake_profile(db)
            .ok_or_else(|| match status.caption_readiness {
                CaptionReadiness::NeedsRuntime { reason, .. } => GuiError::new(reason),
                _ => GuiError::new(
                    "VLM scene caption pack (vlm-scene) is not installed; run Gideon Setup to install it.",
                ),
            })?;
        Ok(enqueue_video_caption_job(
            &mut self.store,
            &case_id,
            &profile,
            video_source_ids,
        )?)
    }

    /// Queues all ready, pending overnight passes for the selected production
    /// scope in a single click: Audio Sync -> Visual Finder -> Speaker
    /// Diarization -> Scene-Text OCR -> Acoustic Events -> VLM Scene Skim.
    ///
    /// Returns the human-readable names of the passes that were queued.
    pub fn enqueue_overnight_suite(
        &mut self,
        production_id: Option<&str>,
        sync_source_ids: &[String],
    ) -> GuiResult<Vec<String>> {
        let mut queued = Vec::new();
        if sync_source_ids.len() >= 2
            && self
                .enqueue_video_sync(production_id, sync_source_ids)
                .is_ok()
        {
            queued.push("Audio Sync".to_owned());
        }
        let visual_ids: Vec<String> = self
            .visual_index_candidates(production_id)?
            .into_iter()
            .filter(|row| row.unindexed_stills > 0)
            .map(|row| row.video_source_id)
            .collect();
        if !visual_ids.is_empty() && self.enqueue_visual_index(&visual_ids).is_ok() {
            queued.push("Visual Finder".to_owned());
        }
        let diarize_ids: Vec<String> = self
            .diarize_candidates(production_id)?
            .into_iter()
            .filter(|row| row.statement_count > row.diarized_count)
            .map(|row| row.source_id)
            .collect();
        if !diarize_ids.is_empty() && self.enqueue_speaker_diarization(&diarize_ids).is_ok() {
            queued.push("Speaker Diarization".to_owned());
        }
        let scene_ocr_ids: Vec<String> = self
            .scene_ocr_candidates(production_id)?
            .into_iter()
            .filter(|row| row.pending_stills > 0)
            .map(|row| row.video_source_id)
            .collect();
        if !scene_ocr_ids.is_empty() && self.enqueue_scene_ocr(&scene_ocr_ids).is_ok() {
            queued.push("Scene-Text OCR".to_owned());
        }
        let acoustic_ids: Vec<String> = self
            .acoustic_event_candidates(production_id)?
            .into_iter()
            .filter(|row| !row.scanned)
            .map(|row| row.source_id)
            .collect();
        if !acoustic_ids.is_empty() && self.enqueue_acoustic_events(&acoustic_ids).is_ok() {
            queued.push("Acoustic Events".to_owned());
        }
        let caption_ids: Vec<String> = self
            .caption_candidates(production_id)?
            .into_iter()
            .filter(|row| row.pending_stills > 0)
            .map(|row| row.video_source_id)
            .collect();
        if !caption_ids.is_empty() && self.enqueue_video_caption(&caption_ids).is_ok() {
            queued.push("VLM Scene Skim".to_owned());
        }
        if queued.is_empty() {
            return Err(GuiError::new(
                "No pending overnight passes are ready to queue in this scope.",
            ));
        }
        Ok(queued)
    }

    /// Runs a local text-to-frame visual search across indexed video keyframes,
    /// returning strictly unscored hits in chronological order enriched with
    /// local still paths for inline preview.
    pub fn search_visual(&self, query: &str, limit: u32) -> GuiResult<Vec<VisualSearchHit>> {
        #[derive(serde::Deserialize)]
        struct QueryVectorPayload {
            vector: Vec<f32>,
        }
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let case_id = self.active_case_id()?;
        let models = self.store.keyframe_models(case_id)?;
        if models.is_empty() {
            return Err(GuiError::new(
                "No video frames are indexed yet. Open Deep Analysis -> Index Frames first.",
            ));
        }
        let status = self.hardware_status();
        let VisualReadiness::Ready { model_id, revision } = status.visual_readiness else {
            return Err(GuiError::new(
                "Visual finder model is not ready; check Tools -> Setup & Hardware.",
            ));
        };
        if !models.iter().any(|m| m == &model_id) {
            return Err(GuiError::new(format!(
                "No frames are indexed for `{model_id}` yet. Open Deep Analysis -> Index Frames."
            )));
        }
        let video_bin = status.layout.video_adapter_bin.ok_or_else(|| {
            GuiError::new("evidence-video executable is not installed beside the application")
        })?;
        let endpoint = crate::default_broker_endpoint();
        let mut broker = crate::BrokerSupervisor::new(self.data_dir(), endpoint);
        let _ = broker.ensure_running();

        let mut command = std::process::Command::new(&video_bin);
        command
            .arg("embed-query")
            .arg("--trt-endpoint")
            .arg(endpoint)
            .arg("--model")
            .arg(&model_id)
            .arg("--revision")
            .arg(&revision)
            .arg(query)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().map_err(|error| {
            GuiError::new(format!(
                "could not run {} embed-query: {error}",
                video_bin.display()
            ))
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(GuiError::new(if stderr.is_empty() {
                format!("visual query embedding failed ({})", output.status)
            } else {
                stderr
            }));
        }
        let parsed: QueryVectorPayload = serde_json::from_slice(&output.stdout)
            .map_err(|error| GuiError::new(format!("invalid visual query vector JSON: {error}")))?;
        let hits = self
            .store
            .search_keyframes(case_id, &model_id, &parsed.vector, limit)?;
        Ok(self.store.enrich_keyframe_hits(case_id, hits)?)
    }

    /// Returns a preview descriptor for a source even before any passages exist
    /// so freshly dropped PDFs, audio, and video can be viewed/played right away.
    pub fn source_preview(
        &self,
        source_id: &str,
        source_kind: &str,
    ) -> GuiResult<PreviewDescriptor> {
        let location = self.store.source_location(source_id)?;
        let path = location.path;
        if !path.is_file() {
            return Ok(PreviewDescriptor::Unavailable {
                locator: source_id.to_owned(),
                reason: format!("original missing at {}", path.display()),
            });
        }
        // A file merely existing at the recorded path proves nothing: the bytes
        // on disk are re-hashed against the source row before any preview is
        // allowed to call itself verified context.
        let verified = self
            .store
            .source_identity(&location.case_id, source_id)
            .ok()
            .and_then(|(_, _, _, sha256, _)| {
                crate::storage_vault::verify_file_sha256(&path, &sha256).ok()
            })
            .unwrap_or(false);
        Ok(match source_kind {
            "document" => PreviewDescriptor::Document {
                original_path: Some(path),
                page: 1,
                bounding_box: None,
                page_image: None,
                verified_context: verified,
            },
            "audio" => PreviewDescriptor::Audio {
                original_path: Some(path),
                start_ms: 0,
                end_ms: 0,
                waveform: None,
                verified_context: verified,
            },
            "video" => PreviewDescriptor::Video {
                original_path: Some(path),
                start_ms: 0,
                end_ms: 0,
                frames: Vec::new(),
                verified_context: verified,
            },
            _ => PreviewDescriptor::Unavailable {
                locator: source_id.to_owned(),
                reason: "no embedded preview for this source kind".to_owned(),
            },
        })
    }

    /// Resolves the user data directory backing this workspace.
    pub fn data_dir(&self) -> PathBuf {
        self.database
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(crate::default_data_dir, Path::to_path_buf)
    }

    /// Inspects local installation paths, NVIDIA GPU hardware, and `TensorRT` OCR readiness.
    pub fn hardware_status(&self) -> crate::HardwareStatus {
        crate::HardwareStatus::detect(&self.data_dir())
    }

    /// Renders a print-ready HTML export for the active case.
    ///
    /// Disclosable HTML never queries privileged tables.
    pub fn export_html(&self, audience: ExportAudience) -> GuiResult<String> {
        let case_id = self.active_case_id()?;
        let export = self.store.export_case(case_id, audience)?;
        match audience {
            ExportAudience::Disclosable => Ok(render_disclosable_html(&export)?),
            ExportAudience::WorkFile => {
                let digest = self.store.case_digest(case_id, audience).ok();
                Ok(render_work_file_html(&export, digest.as_ref()))
            }
        }
    }

    /// Saves a print-ready HTML export to disk.
    pub fn save_export_html(
        &self,
        path: impl AsRef<Path>,
        audience: ExportAudience,
    ) -> GuiResult<()> {
        let html = self.export_html(audience)?;
        fs::write(path, html)?;
        Ok(())
    }
}

/// Structured context behind one docket row for interactive frontends.
#[derive(Debug, Clone, Serialize)]
pub struct CourtDetailView {
    /// Appearance identifier.
    pub appearance_id: String,
    /// Setting date in `YYYY-MM-DD`.
    pub date: String,
    /// Weekday label.
    pub weekday: String,
    /// Optional 24-hour time.
    pub time: Option<String>,
    /// Appearance type vocabulary value.
    pub appearance_type: String,
    /// Court name.
    pub court: Option<String>,
    /// Room.
    pub room: Option<String>,
    /// Judge name.
    pub judge: Option<String>,
    /// Recorded outcome, if any.
    pub outcome: Option<String>,
    /// Folded evidence posture line (never a score).
    pub evidence_posture: String,
    /// Client profile across all matters.
    pub client: ClientProfile,
    /// Each covered matter with its optional evidence standing.
    pub matters: Vec<MatterDetailView>,
    /// Notes filed on this setting.
    pub setting_notes: Vec<NoteEntry>,
}

/// One matter inside [`CourtDetailView`].
#[derive(Debug, Clone, Serialize)]
pub struct MatterDetailView {
    /// Matter profile.
    pub matter: MatterProfile,
    /// Evidence standing when linked to a kernel case.
    pub standing: Option<CaseStanding>,
    /// Linked client witness statements, if any.
    pub witnesses: Vec<WitnessStatement>,
}

/// One note inside a matter's unified chronological stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnifiedNote {
    /// Human-readable origin scope (`Client`, `Matter`, or `Setting (date)`).
    pub scope_label: String,
    /// Current version of the note.
    pub note: NoteEntry,
}

/// Complete daily-driver view of one matter and its client.
#[derive(Debug, Clone, Serialize)]
pub struct MatterWorkspaceView {
    /// Matter profile (settings, deadlines, matter notes, related matters).
    pub matter: MatterProfile,
    /// Owning client profile (contacts, aliases, all matters).
    pub client: ClientProfile,
    /// Client, matter, and setting notes merged newest-first with scope labels.
    pub unified_notes: Vec<UnifiedNote>,
    /// Linked evidence standing, when an evidence case exists.
    pub standing: Option<CaseStanding>,
}

/// Per-matter instruction inside [`CourtOutcomeDraft`] supporting global pleas,
/// partial dismissals, and mixed resolve/continue outcomes at one setting.
#[derive(Debug, Clone)]
pub struct MatterOutcomeAction {
    /// Matter identifier attached to this appearance.
    pub matter_id: String,
    /// Optional per-matter override note saved on `appearance_matters.override_note`.
    pub override_note: Option<String>,
    /// Optional per-matter custody override (falls back to draft-level `new_custody`).
    pub new_custody: Option<CustodyState>,
    /// Optional per-matter offer override (falls back to draft-level `new_offer`).
    pub new_offer: Option<OfferState>,
    /// Optional per-matter offer summary override.
    pub offer_summary: Option<String>,
    /// Whether this matter carries forward to the next scheduled setting when not resolved.
    pub continue_to_next_setting: bool,
    /// When `Some`, resolves/disposes this matter instead of continuing it.
    pub resolve: Option<MatterResolutionDraft>,
}

/// Input for the one-step courtroom outcome-and-continue action.
#[derive(Debug, Clone)]
pub struct CourtOutcomeDraft {
    /// Appearance being completed.
    pub appearance_id: String,
    /// Owning client.
    pub client_id: String,
    /// Covered matters (used uniformly when `per_matter` is empty).
    pub matter_ids: Vec<String>,
    /// Optional per-matter actions for global pleas, partial dismissals, or mixed continuances.
    pub per_matter: Vec<MatterOutcomeAction>,
    /// What happened in court.
    pub outcome: String,
    /// Optional updated custody state for covered matters.
    pub new_custody: Option<CustodyState>,
    /// Optional updated offer state for covered matters.
    pub new_offer: Option<OfferState>,
    /// Optional updated offer summary.
    pub offer_summary: Option<String>,
    /// Whether to stamp today as last client contact.
    pub mark_contacted_today: bool,
    /// Optional courtroom note attached to this setting.
    pub note: Option<String>,
    /// Optional next court date (`YYYY-MM-DD`) to schedule across remaining continued matters.
    pub next_date: Option<String>,
    /// Optional next setting time (`HH:MM`).
    pub next_time: Option<String>,
    /// Optional next appearance type.
    pub next_type: Option<AppearanceType>,
    /// Optional next court identifier.
    pub next_court_id: Option<String>,
    /// Optional next judge name.
    pub next_judge: Option<String>,
}

/// Result of [`Workspace::record_outcome_and_continue`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CourtOutcomeResult {
    /// Appearance whose outcome was recorded.
    pub appearance_id: String,
    /// Newly scheduled next appearance identifier, when requested for remaining open matters.
    pub next_appearance_id: Option<String>,
    /// Matters resolved/disposed during this outcome.
    pub resolved_matters: Vec<ResolutionResult>,
}

/// Combined global office search and conservative cross-case conflict hints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GlobalSearchResults {
    /// Office-wide FTS5 hits across clients, matters, notes, users, courts.
    pub office_hits: Vec<OfficeSearchHit>,
    /// Case-scoped entity mentions across evidence cases (never merged).
    pub conflict_mentions: Vec<CrossCaseEntityMatch>,
}

/// One row from today's docket pinned at the top of the global search directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GlobalDocketItem {
    /// First matter covered by this setting, when present.
    pub matter_id: Option<String>,
    /// Owning client identifier.
    pub client_id: String,
    /// Client display name.
    pub client_name: String,
    /// Compact time, setting type, and cause summary.
    pub subtitle: String,
}

/// One office matter shown in the global search directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GlobalMatterItem {
    /// Office matter identifier.
    pub matter_id: String,
    /// Client display name.
    pub client_name: String,
    /// Matter caption.
    pub caption: String,
    /// Court/docket number, when assigned.
    pub court_number: Option<String>,
    /// Short charge summary, when recorded.
    pub charge_summary: Option<String>,
    /// Linked evidence case identifier, when present.
    pub evidence_case_id: Option<String>,
}

/// One client shown in the global search directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GlobalClientItem {
    /// Client identifier.
    pub client_id: String,
    /// Client display name.
    pub display_name: String,
}

/// Global **All Cases & Names** search/directory payload for the top-bar dropdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GlobalSearchView {
    /// Trimmed query string (empty in zero-query directory mode).
    pub query: String,
    /// Today's docket appearances pinned at the top in zero-query mode.
    pub docket_today: Vec<GlobalDocketItem>,
    /// All office matters in zero-query mode.
    pub matters: Vec<GlobalMatterItem>,
    /// Unlinked standalone evidence cases (matching query, or all in zero-query mode).
    pub standalone_cases: Vec<(CaseId, String)>,
    /// All clients in zero-query mode.
    pub clients: Vec<GlobalClientItem>,
    /// Matching office matters and clients (office notes excluded) when typing.
    pub office_hits: Vec<OfficeSearchHit>,
    /// Conservative cross-case entity mentions across evidence cases (never merged).
    pub conflict_mentions: Vec<CrossCaseEntityMatch>,
}

/// Classification and navigation payload for one **Current Case** search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum CaseSearchItemKind {
    /// An imported discovery file / source in the open case.
    Source {
        /// Immutable source identifier.
        source_id: String,
        /// Source modality (`document`, `audio`, `video`).
        modality: String,
        /// Number of non-rejected passages extracted.
        passages: u32,
    },
    /// One full-text passage match inside the open case's discovery.
    Passage {
        /// Matching content identifier.
        content_id: String,
        /// Owning source display name.
        source_name: String,
        /// Exact source locator (page, timestamp, etc.).
        locator: String,
        /// Human review state.
        review_state: String,
    },
    /// A person or entity known in the open case.
    Entity {
        /// Entity identifier.
        entity_id: String,
        /// Entity kind (`person`, `organization`, `location`, etc.).
        kind: String,
        /// Name as shown in the case.
        display_name: String,
    },
    /// A Client Sheet field, alert, coverage note, or case log entry.
    SheetNote {
        /// Short label for the section or log entry kind.
        label: String,
    },
    /// An open deadline on this client's matter(s).
    Deadline {
        /// Due date in `YYYY-MM-DD`.
        due_date: String,
        /// Whether the due date is already past.
        overdue: bool,
    },
    /// A charge or statutory element match (Analysis -> Standing & Gaps).
    Charge,
    /// A timeline event match (Analysis -> Timeline).
    TimelineEvent,
    /// A proposition packet match (Analysis -> Charges & Packets).
    Proposition,
    /// A privileged advocacy issue match (Analysis -> Privileged Issues).
    PrivilegedIssue,
}

/// One row inside the **Current Case** search dropdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseSearchItem {
    /// Category and navigation metadata.
    pub kind: CaseSearchItemKind,
    /// Primary display text.
    pub title: String,
    /// Secondary context line (source/locator, date, status, etc.).
    pub subtitle: String,
}

/// Structured **Current Case** search/quick-jump payload for the top-bar dropdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CaseSearchView {
    /// Trimmed query string (empty in zero-query quick-jump mode).
    pub query: String,
    /// Matching full-text discovery passages (populated when typing).
    pub passages: Vec<CaseSearchItem>,
    /// Matching (or all, in zero-query mode) discovery sources.
    pub sources: Vec<CaseSearchItem>,
    /// Matching (or all, in zero-query mode) people/entities in the case.
    pub entities: Vec<CaseSearchItem>,
    /// Matching Client Sheet fields and case log entries (populated when typing).
    pub sheet_items: Vec<CaseSearchItem>,
    /// Matching (or open, in zero-query mode) deadlines.
    pub deadlines: Vec<CaseSearchItem>,
    /// Matching analysis items (privileged issues in zero-query; charges, timeline, propositions, issues when typing).
    pub analysis: Vec<CaseSearchItem>,
}

/// Turns plain words into prefix terms for live office FTS5 lookup while
/// leaving explicit boolean/phrase queries untouched.
fn live_office_prefix_query(raw: &str) -> String {
    if raw.contains('"') || raw.contains('*') {
        return raw.to_owned();
    }
    let mut parts = Vec::new();
    for token in raw.split_whitespace() {
        if matches!(token, "AND" | "OR" | "NOT") {
            return raw.to_owned();
        }
        let clean = token.trim_matches('"');
        if !clean.is_empty() {
            parts.push(format!("{clean}*"));
        }
    }
    parts.join(" ")
}

/// Builds a prefix-friendly SQLite FTS5 query for live typing inside a case.
fn live_evidence_fts_query(raw: &str) -> String {
    if raw.contains('"') || raw.contains('*') {
        return raw.to_owned();
    }
    let mut terms = Vec::new();
    for token in raw.split_whitespace() {
        if matches!(token, "AND" | "OR" | "NOT") {
            return raw.to_owned();
        }
        let clean: String = token
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '\'')
            .collect();
        if !clean.is_empty() {
            terms.push(format!("\"{clean}\"*"));
        }
    }
    terms.join(" ")
}

/// Strips FTS punctuation as a safe fallback when a user is mid-way through
/// typing quotes or special characters.
fn live_evidence_safe_fallback(raw: &str) -> String {
    raw.split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| format!("\"{tok}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// How far ahead the Court pane looks for what is owed.
///
/// A fortnight: far enough that a continuance set for next week is already
/// visible, near enough that the list stays something a person reads rather
/// than scrolls past.
const DEADLINE_WINDOW_DAYS: u32 = 14;

fn no_office() -> GuiError {
    GuiError::new(
        "No office database is open beside this case database. \
         Open a database on disk, or seed the office caseload.",
    )
}

fn no_acting_user() -> GuiError {
    GuiError::new("Nobody is acting. Choose who is entering records before writing.")
}

/// The named person every office write in this session is attributed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActingUser {
    /// User identifier.
    pub id: String,
    /// The name they act under.
    pub display_name: String,
    /// The role the office knows them by.
    pub role: String,
}

/// What the client entry form collected. Carries no author: the workspace
/// supplies the acting person, so a dialog cannot write anonymously.
#[derive(Debug, Clone, Default)]
pub struct ClientDraft {
    /// The person's name as the office records it.
    pub display_name: String,
    /// Date of birth in `YYYY-MM-DD`, when known.
    pub date_of_birth: Option<String>,
    /// How the office records the person's sex. Absent means not recorded.
    pub sex: Option<Sex>,
    /// The language they ask to be spoken to in.
    pub preferred_language: Option<String>,
    /// Other names they go by.
    pub aliases: Vec<String>,
    /// A telephone number, when given.
    pub phone: Option<String>,
    /// An email address, when given.
    pub email: Option<String>,
    /// A postal address, when given.
    pub address: Option<String>,
    /// Anything worth recording about the person rather than a case.
    pub notes: Option<String>,
}

impl ClientDraft {
    /// The values the duplicate check compares on.
    pub fn contact_values(&self) -> Vec<String> {
        [&self.phone, &self.email, &self.address]
            .into_iter()
            .filter_map(|value| value.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// What a new matter does about discovery. One flow, three honest answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceLink {
    /// Open a kernel case prefilled from the matter, and link it.
    OpenNewCase,
    /// Link a case the kernel already holds.
    Existing(CaseId),
    /// No discovery yet; the matter says "(no case)" until one is linked.
    None,
}

/// What the matter entry form collected.
#[derive(Debug, Clone)]
pub struct MatterDraft {
    /// The client the matter belongs to.
    pub client_id: String,
    /// How the matter is captioned.
    pub caption: String,
    /// The court's own number for it, when known.
    pub court_number: Option<String>,
    /// The court hearing it, when known.
    pub court_id: Option<String>,
    /// Where it stands in the office.
    pub status: MatterStatus,
    /// Where the client is.
    pub custody_state: CustodyState,
    /// Where negotiation stands.
    pub offer_state: OfferState,
    /// The charges, summarized.
    pub charge_summary: Option<String>,
    /// What the matter does about discovery.
    pub evidence: EvidenceLink,
}

/// What the setting entry form collected.
#[derive(Debug, Clone)]
pub struct SettingDraft {
    /// The client called.
    pub client_id: String,
    /// Every matter the one setting covers; at least one.
    pub matter_ids: Vec<String>,
    /// The court sitting, when known.
    pub court_id: Option<String>,
    /// The judge's name, found or recorded on the way in.
    pub judge: Option<String>,
    /// The day, in `YYYY-MM-DD`.
    pub date: String,
    /// The time in 24-hour `HH:MM`, when the docket gives one.
    pub time: Option<String>,
    /// What the setting is for.
    pub appearance_type: AppearanceType,
    /// Anything the calendar should carry.
    pub notes: Option<String>,
}

/// What the deadline entry form collected.
#[derive(Debug, Clone)]
pub struct DeadlineDraft {
    /// The matter it is owed on.
    pub matter_id: String,
    /// What is owed.
    pub description: String,
    /// When, in `YYYY-MM-DD`.
    pub due_date: String,
    /// Where the obligation comes from.
    pub origin: DeadlineOrigin,
}

/// What the note entry form collected.
#[derive(Debug, Clone)]
pub struct NoteDraft {
    /// What the note is filed under: a client, a matter, or a setting.
    pub scope: NoteScope,
    /// The one subject's identifier.
    pub subject_id: String,
    /// The note itself.
    pub body: String,
}

/// One editable place on the client sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SheetField {
    /// A field of the client record, by client identifier.
    Client(String, ClientField),
    /// A field of one matter, by matter identifier.
    Matter(String, MatterField),
    /// The client's coverage note, which is revised rather than overwritten.
    Coverage(String),
}

impl SheetField {
    /// What a form calls the field.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Client(_, field) => field.label(),
            Self::Matter(_, field) => field.label(),
            Self::Coverage(_) => "Disposition / Coverage",
        }
    }

    /// Whether the field is prose that wants more than one line.
    pub const fn is_prose(&self) -> bool {
        matches!(
            self,
            Self::Coverage(_)
                | Self::Client(_, ClientField::History | ClientField::Notes)
                | Self::Matter(
                    _,
                    MatterField::FactsSummary
                        | MatterField::Disposition
                        | MatterField::OfferSummary
                )
        )
    }
}

/// One line of the case log, as a person entered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogDraft {
    /// Whose log it is.
    pub client_id: String,
    /// The one matter it concerns; absent files it under the client.
    pub matter_id: Option<String>,
    /// Who was dealt with.
    pub kind: NoteKind,
    /// The day it happened, in `YYYY-MM-DD`; absent means today.
    pub occurred_on: Option<String>,
    /// What happened.
    pub body: String,
}

/// What one typed log line says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLogLine {
    /// The day the line leads with, when it leads with one.
    pub occurred_on: Option<String>,
    /// The kind its leading code names, when it has one.
    pub kind: Option<NoteKind>,
    /// Everything else, exactly as typed.
    pub body: String,
}

/// Reads the date and code a defender leads a log line with.
///
/// The habit this follows is `9/3 APT: Met with client at jail.` — a date, a
/// code ending in a colon, then the entry. Both are optional and nothing is
/// guessed from the prose: a code counts only with its colon, so a line that
/// begins "Client called" is not mistaken for one. A date with no year is this
/// year's, unless that day has not come yet, in which case it was last year's —
/// a log records what happened.
///
/// A code that is only the name of the kind (`court:`, `client:`) is dropped
/// from the body, because the log already shows it. A more specific one
/// (`IH:`, `PTC:`, `APT:`) stays, because it says which hearing.
pub fn parse_log_line(line: &str, today: &str) -> ParsedLogLine {
    let mut rest = line.trim();
    let mut occurred_on = None;
    if let Some((first, tail)) = split_first_word(rest)
        && let Some(date) = leading_date(first, today)
    {
        occurred_on = Some(date);
        rest = tail;
    }
    let mut kind = None;
    if let Some((first, tail)) = split_first_word(rest)
        && let Some(code) = first.strip_suffix(':')
        && let Some((found, generic)) = log_code(code)
    {
        kind = Some(found);
        if generic {
            rest = tail;
        }
    }
    ParsedLogLine {
        occurred_on,
        kind,
        body: rest.trim().to_owned(),
    }
}

fn split_first_word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    if text.is_empty() {
        return None;
    }
    Some(match text.find(char::is_whitespace) {
        Some(end) => (&text[..end], text[end..].trim_start()),
        None => (text, ""),
    })
}

/// A leading `YYYY-MM-DD`, `M/D/YYYY`, `M/D/YY`, or `M/D`, as a stored date.
fn leading_date(word: &str, today: &str) -> Option<String> {
    let word = word.trim_end_matches([':', ',']);
    if let Some(date) = CivilDate::parse(word) {
        return Some(date.to_text());
    }
    let today = CivilDate::parse(today)?;
    let parts: Vec<&str> = word.split('/').collect();
    let number = |text: &str| text.parse::<u32>().ok().filter(|_| text.len() <= 4);
    match parts.as_slice() {
        [month, day] => {
            let (month, day) = (number(month)?, number(day)?);
            let this_year = CivilDate::new(today.year(), month, day)?;
            if this_year <= today {
                return Some(this_year.to_text());
            }
            Some(CivilDate::new(today.year() - 1, month, day)?.to_text())
        }
        [month, day, year] => {
            let (month, day, year) = (number(month)?, number(day)?, number(year)?);
            let year = if year < 100 { 2000 + year } else { year };
            Some(CivilDate::new(i32::try_from(year).ok()?, month, day)?.to_text())
        }
        _ => None,
    }
}

/// The kind a leading code names, and whether the code is only the kind's name.
fn log_code(code: &str) -> Option<(NoteKind, bool)> {
    Some(match code.to_ascii_lowercase().as_str() {
        "court" | "ct" => (NoteKind::Court, true),
        "ih" | "ptc" | "hrg" | "arr" | "trial" | "sent" | "plea" => (NoteKind::Court, false),
        "client" => (NoteKind::Client, true),
        "apt" | "jail" | "visit" | "call" => (NoteKind::Client, false),
        "state" | "prosecutor" => (NoteKind::Prosecutor, true),
        "dpa" | "da" | "ada" => (NoteKind::Prosecutor, false),
        "contact" => (NoteKind::Contact, true),
        "fam" | "wit" | "inv" | "po" => (NoteKind::Contact, false),
        "memo" | "note" => (NoteKind::Memo, true),
        _ => return None,
    })
}

/// Which half of the workspace is on screen.
///
/// Court opens first. The first question of a defender's day is where they
/// have to be and for whom, not what is in one case file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    /// Today's settings, what is owed, and the posture of the linked cases.
    Court,
    /// The case file itself: intake, review, collation, authoring, export.
    Office,
}

impl Pane {
    /// Both panes, in the order the switch shows them.
    pub const ALL: [Self; 2] = [Self::Court, Self::Office];

    /// The caption on the pane switch.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Court => "Court",
            Self::Office => "Office",
        }
    }
}

/// Which Court list is being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CourtView {
    /// Settings on the day on screen.
    Docket,
    /// What is owed, counted from the day on screen.
    Deadlines,
}

/// One docket row, reduced to what a grid paints.
///
/// One row is one setting, however many matters it covers — the whole reason
/// the office layer models a setting separately from a matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocketGridRow {
    /// When it is called, or `—` when the docket gives no time.
    pub time: String,
    /// What the setting is for.
    pub what_for: String,
    /// Court and room.
    pub court: String,
    /// Whose setting it is.
    pub client: String,
    /// Court numbers of every matter it covers, in the order they are called.
    pub matters: String,
    /// The charges, summarized.
    pub charges: String,
    /// Where the client is.
    pub custody: String,
    /// Where negotiation stands.
    pub offer: String,
    /// When the client was last spoken to.
    pub last_contact: String,
    /// What the linked cases rest on. Counts and absences, never a score.
    pub posture: String,
    /// What is open on the covered matters.
    pub open_work: String,
    /// The client's live alerts, in the words of whoever raised them.
    pub alerts: String,
    /// The row as one copyable line, so a number never has to be retyped.
    pub copy_text: String,
}

impl DocketGridRow {
    fn of(row: &DocketRow) -> Self {
        let entry = &row.entry;
        let matters = joined(entry.matters.iter().map(|line| {
            line.court_number
                .clone()
                .unwrap_or_else(|| line.caption.clone())
        }));
        let charges = joined(
            entry
                .matters
                .iter()
                .filter_map(|line| line.charge_summary.clone()),
        );
        let custody = distinct(
            entry
                .matters
                .iter()
                .map(|line| readable_key(&line.custody_state)),
        );
        let offer = distinct(
            entry
                .matters
                .iter()
                .map(|line| readable_key(&line.offer_state)),
        );
        let last_contact = entry
            .last_contact
            .clone()
            .unwrap_or_else(|| "not recorded".to_owned());
        let posture = row.posture_line();
        let open_work = format!("{} owed · {} notes", entry.open_deadlines, entry.notes);
        let time = entry.time.clone().unwrap_or_else(|| "—".to_owned());
        let court = match (&entry.court, &entry.room) {
            (Some(court), Some(room)) => format!("{court} · {room}"),
            (Some(court), None) => court.clone(),
            (None, _) => "not recorded".to_owned(),
        };
        let copy_text = format!(
            "{time} {}  {}  {matters}  {charges}  {custody}  {court}",
            readable_key(&entry.appearance_type),
            entry.client
        );
        Self {
            time,
            what_for: readable_key(&entry.appearance_type),
            court,
            client: entry.client.clone(),
            matters,
            charges,
            custody,
            offer,
            last_contact,
            posture,
            open_work,
            alerts: entry.alerts.join(" · "),
            copy_text,
        }
    }
}

/// One owed thing, reduced to what a grid paints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeadlineGridRow {
    /// When it is owed, in `YYYY-MM-DD`.
    pub due: String,
    /// How long there is, or how long it has been overdue.
    pub within: String,
    /// The matter it falls on, by its court number where there is one.
    pub matter: String,
    /// Whose matter it is.
    pub client: String,
    /// What is owed.
    pub what: String,
    /// Where it comes from, which decides whether the date can move.
    pub origin: String,
    /// The row as one copyable line.
    pub copy_text: String,
}

impl DeadlineGridRow {
    fn of(row: &DeadlineRow) -> Self {
        let within = match row.days_remaining {
            0 => "today".to_owned(),
            1 => "tomorrow".to_owned(),
            -1 => "1 day overdue".to_owned(),
            days if days < 0 => format!("{} days overdue", -days),
            days => format!("in {days} days"),
        };
        let matter = row
            .court_number
            .clone()
            .unwrap_or_else(|| row.matter.clone());
        Self {
            copy_text: format!(
                "{} {matter} {} — {} ({})",
                row.due_date,
                row.client,
                row.description,
                readable_key(&row.origin)
            ),
            due: row.due_date.clone(),
            within,
            matter,
            client: row.client.clone(),
            what: row.description.clone(),
            origin: readable_key(&row.origin),
        }
    }
}

/// Everything behind one docket row.
#[derive(Debug, Clone, Serialize)]
struct CourtDetail {
    /// The setting itself.
    setting: SettingHead,
    /// The person, across every matter they have.
    client: ClientProfile,
    /// Each covered matter, and what its case rests on.
    matters: Vec<MatterDetail>,
}

/// The setting, as the head of its own detail.
#[derive(Debug, Clone, Serialize)]
struct SettingHead {
    date: String,
    weekday: String,
    time: Option<String>,
    what_for: String,
    court: Option<String>,
    room: Option<String>,
    judge: Option<String>,
    outcome: Option<String>,
    evidence_posture: String,
}

/// One matter under a setting, with its case when it has one.
#[derive(Debug, Clone, Serialize)]
struct MatterDetail {
    matter: MatterProfile,
    evidence: Option<MatterEvidence>,
}

/// The kernel's reading of one matter's case.
#[derive(Debug, Clone, Serialize)]
struct MatterEvidence {
    standing: CaseStanding,
    timeline: Vec<TimelineEntry>,
    witnesses: Vec<WitnessStatement>,
}

/// Joins values with a middle dot, or says nothing is recorded.
fn joined(values: impl Iterator<Item = String>) -> String {
    let collected = values.collect::<Vec<_>>();
    if collected.is_empty() {
        "not recorded".to_owned()
    } else {
        collected.join(" · ")
    }
}

/// Joins the distinct values, in the order they first appear.
fn distinct(values: impl Iterator<Item = String>) -> String {
    let mut seen: Vec<String> = Vec::new();
    for value in values {
        if !seen.contains(&value) {
            seen.push(value);
        }
    }
    joined(seen.into_iter())
}

#[derive(Debug, Clone, Copy)]
enum ApplyRange {
    One,
    PageToEnd,
    Between(usize, usize),
}

fn value_for_key(field: EnrichmentField, key: &str) -> Option<EnrichmentValue> {
    match (field, key) {
        (EnrichmentField::ContentForm, "u") => {
            Some(EnrichmentValue::ContentForm(ContentForm::RecordedUtterance))
        }
        (EnrichmentField::ContentForm, "a") => {
            Some(EnrichmentValue::ContentForm(ContentForm::AuthoredAssertion))
        }
        (EnrichmentField::ContentForm, "q") => {
            Some(EnrichmentValue::ContentForm(ContentForm::QuotedStatement))
        }
        (EnrichmentField::ContentForm, "r") => {
            Some(EnrichmentValue::ContentForm(ContentForm::ReportedStatement))
        }
        (EnrichmentField::ContentForm, "o") => {
            Some(EnrichmentValue::ContentForm(ContentForm::VisualObservation))
        }
        (EnrichmentField::ContentForm, "m") => {
            Some(EnrichmentValue::ContentForm(ContentForm::MeasuredResult))
        }
        (EnrichmentField::ContentForm, "e") => {
            Some(EnrichmentValue::ContentForm(ContentForm::EvidenceReference))
        }
        (EnrichmentField::ContentForm, "c") => Some(EnrichmentValue::ContentForm(
            ContentForm::OfficialCharacterization,
        )),
        (EnrichmentField::ContentForm, "b") => {
            Some(EnrichmentValue::ContentForm(ContentForm::Boilerplate))
        }
        (EnrichmentField::TemporalStance, "c") => Some(EnrichmentValue::TemporalStance(
            TemporalStance::ContemporaneousCapture,
        )),
        (EnrichmentField::TemporalStance, "a") => Some(EnrichmentValue::TemporalStance(
            TemporalStance::ContemporaneousAccount,
        )),
        (EnrichmentField::TemporalStance, "r") => Some(EnrichmentValue::TemporalStance(
            TemporalStance::RetrospectiveRecollection,
        )),
        (EnrichmentField::TemporalStance, "h") => Some(EnrichmentValue::TemporalStance(
            TemporalStance::ReportOfPriorStatement,
        )),
        (EnrichmentField::TemporalStance, "m") => Some(EnrichmentValue::TemporalStance(
            TemporalStance::LaterMeasurement,
        )),
        (EnrichmentField::TemporalStance, "l") => Some(EnrichmentValue::TemporalStance(
            TemporalStance::LaterAnalysis,
        )),
        (EnrichmentField::TemporalStance, "u") => {
            Some(EnrichmentValue::TemporalStance(TemporalStance::Unknown))
        }
        (EnrichmentField::PerceptionBasis, "s") => {
            Some(EnrichmentValue::PerceptionBasis(PerceptionBasis::Saw))
        }
        (EnrichmentField::PerceptionBasis, "h") => {
            Some(EnrichmentValue::PerceptionBasis(PerceptionBasis::Heard))
        }
        (EnrichmentField::PerceptionBasis, "m") => {
            Some(EnrichmentValue::PerceptionBasis(PerceptionBasis::Measured))
        }
        (EnrichmentField::PerceptionBasis, "r") => {
            Some(EnrichmentValue::PerceptionBasis(PerceptionBasis::Recorded))
        }
        (EnrichmentField::PerceptionBasis, "d") => Some(EnrichmentValue::PerceptionBasis(
            PerceptionBasis::ReadInSource,
        )),
        (EnrichmentField::PerceptionBasis, "t") => Some(EnrichmentValue::PerceptionBasis(
            PerceptionBasis::ToldByPerson,
        )),
        (EnrichmentField::PerceptionBasis, "i") => Some(EnrichmentValue::PerceptionBasis(
            PerceptionBasis::InferredOrCharacterized,
        )),
        (EnrichmentField::PerceptionBasis, "u") => {
            Some(EnrichmentValue::PerceptionBasis(PerceptionBasis::Unknown))
        }
        _ => None,
    }
}

fn apply_value(
    store: &mut Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
    value: EnrichmentValue,
    range: ApplyRange,
) -> GuiResult<()> {
    let indices = range_indices(session, range)?;
    let mut interpretations = Vec::with_capacity(indices.len());
    for index in &indices {
        let row = session
            .rows
            .get(*index)
            .ok_or_else(|| GuiError::new("Enrichment range left the source."))?;
        let mut proposal = snapshot(row, &session.actor);
        apply_to_snapshot(&mut proposal, &value)?;
        interpretations.push(proposal);
    }
    if interpretations.len() == 1 {
        store.append_interpretation(case_id, &interpretations[0])?;
    } else {
        store.import_interpretations(&InterpretationBatch {
            case_id: case_id.clone(),
            source_profiles: Vec::new(),
            content_groups: Vec::new(),
            interpretations,
        })?;
    }
    session.last_value = Some(value);
    let last = indices.last().copied().unwrap_or(session.cursor);
    refresh_enrichment(store, case_id, session)?;
    session.cursor = last.min(session.rows.len().saturating_sub(1));
    session.advance();
    Ok(())
}

fn range_indices(session: &EnrichmentSession, range: ApplyRange) -> GuiResult<Vec<usize>> {
    if session.rows.is_empty() {
        return Err(GuiError::new("The enrichment source has no passages."));
    }
    match range {
        ApplyRange::One => Ok(vec![session.cursor]),
        ApplyRange::Between(left, right) => {
            let start = left.min(right);
            let end = left.max(right).min(session.rows.len() - 1);
            Ok((start..=end).collect())
        }
        ApplyRange::PageToEnd => {
            let page = session.rows[session.cursor].page;
            let end = session.rows[session.cursor..]
                .iter()
                .position(|row| row.page != page)
                .map_or(session.rows.len(), |offset| session.cursor + offset);
            Ok((session.cursor..end).collect())
        }
    }
}

fn apply_to_snapshot(
    proposal: &mut ProposedInterpretation,
    value: &EnrichmentValue,
) -> GuiResult<()> {
    let (field, provenance) = match value {
        EnrichmentValue::ContentForm(value) => {
            proposal.content_form = Some(*value);
            ("content_form", "entered")
        }
        EnrichmentValue::Speaker(value) => {
            proposal.speaker_entity_id = Some(value.clone());
            ("speaker_entity_id", "entered")
        }
        EnrichmentValue::AttributedPerson(value) => {
            proposal.attributed_entity_id = Some(value.clone());
            ("attributed_entity_id", "entered")
        }
        EnrichmentValue::TemporalStance(value) => {
            proposal.temporal_stance = Some(*value);
            ("temporal_stance", "entered")
        }
        EnrichmentValue::PerceptionBasis(value) => {
            proposal.perception_basis = Some(*value);
            ("perception_basis", "entered")
        }
        EnrichmentValue::Location(value) => {
            if value.trim().is_empty() {
                return Err(GuiError::new("Location text is empty."));
            }
            proposal.location_text = Some(value.trim().to_owned());
            ("location_text", "entered")
        }
        EnrichmentValue::LocationEntity(value) => {
            proposal.location_entity_id = Some(value.clone());
            ("location_entity_id", "entered")
        }
        EnrichmentValue::Materiality(value) => {
            proposal.materiality = *value;
            ("materiality", "entered")
        }
    };
    proposal
        .field_provenance
        .insert(field.to_owned(), provenance.to_owned());
    Ok(())
}

fn snapshot(row: &EnrichmentPassage, actor: &str) -> ProposedInterpretation {
    if let Some(current) = &row.current {
        return proposal_from(current, actor, Some(current.id.clone()));
    }
    ProposedInterpretation {
        id: None,
        target: InterpretationTarget::Content {
            id: row.content_id.clone(),
        },
        char_start: None,
        char_end: None,
        content_form: row.effective.content_form,
        perception_basis: row.effective.perception_basis,
        temporal_stance: row.effective.temporal_stance,
        speaker_entity_id: row.effective.speaker_entity_id.clone(),
        attributed_entity_id: None,
        reporting_parent_interpretation_id: None,
        content_created_at: row.effective.content_created_at.clone(),
        asserted_start: None,
        asserted_end: None,
        normalized_start: None,
        normalized_end: None,
        time_alignment_basis: None,
        location_text: None,
        location_entity_id: None,
        materiality: Materiality::Unknown,
        field_provenance: row.effective.field_provenance.clone(),
        basis: None,
        review_state: ReviewState::Reviewed,
        created_by: actor.to_owned(),
        supersedes_interpretation_id: None,
    }
}

fn proposal_from(
    current: &ContentInterpretation,
    actor: &str,
    supersedes: Option<String>,
) -> ProposedInterpretation {
    ProposedInterpretation {
        id: None,
        target: current.target.clone(),
        char_start: current.char_start,
        char_end: current.char_end,
        content_form: current.content_form,
        perception_basis: current.perception_basis,
        temporal_stance: current.temporal_stance,
        speaker_entity_id: current.speaker_entity_id.clone(),
        attributed_entity_id: current.attributed_entity_id.clone(),
        reporting_parent_interpretation_id: current.reporting_parent_interpretation_id.clone(),
        content_created_at: current.content_created_at.clone(),
        asserted_start: current.asserted_start.clone(),
        asserted_end: current.asserted_end.clone(),
        normalized_start: current.normalized_start.clone(),
        normalized_end: current.normalized_end.clone(),
        time_alignment_basis: current.time_alignment_basis.clone(),
        location_text: current.location_text.clone(),
        location_entity_id: current.location_entity_id.clone(),
        materiality: current.materiality,
        field_provenance: current.field_provenance.clone(),
        basis: current.basis.clone(),
        review_state: ReviewState::Reviewed,
        created_by: actor.to_owned(),
        supersedes_interpretation_id: supersedes,
    }
}

fn accept_candidate(
    store: &mut Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
) -> GuiResult<()> {
    let row = session
        .selected()
        .ok_or_else(|| GuiError::new("No passage is selected."))?;
    let candidate = row
        .current
        .as_ref()
        .filter(|item| item.review_state == ReviewState::Suggested)
        .ok_or_else(|| GuiError::new("The selected passage has no candidate to accept."))?;
    let mut proposal = proposal_from(candidate, &session.actor, Some(candidate.id.clone()));
    let accepted = format!(
        "accepted:{}",
        candidate.created_by.trim_start_matches("suggest:")
    );
    for field in populated_fields(candidate) {
        proposal
            .field_provenance
            .insert(field.to_owned(), accepted.clone());
    }
    proposal.basis = Some(format!("Accepted {}", candidate.created_by));
    store.append_interpretation(case_id, &proposal)?;
    refresh_enrichment(store, case_id, session)?;
    session.advance();
    Ok(())
}

fn reject_candidate(
    store: &mut Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
) -> GuiResult<()> {
    let row = session
        .selected()
        .ok_or_else(|| GuiError::new("No passage is selected."))?;
    let candidate = row
        .current
        .as_ref()
        .filter(|item| item.review_state == ReviewState::Suggested)
        .ok_or_else(|| GuiError::new("The selected passage has no candidate to reject."))?;
    let mut proposal = proposal_from(candidate, &session.actor, Some(candidate.id.clone()));
    proposal.review_state = ReviewState::Rejected;
    proposal.basis = Some(format!("Rejected {}", candidate.created_by));
    store.append_interpretation(case_id, &proposal)?;
    refresh_enrichment(store, case_id, session)?;
    session.advance();
    Ok(())
}

fn populated_fields(item: &ContentInterpretation) -> Vec<&'static str> {
    let mut fields = Vec::new();
    if item.content_form.is_some() {
        fields.push("content_form");
    }
    if item.perception_basis.is_some() {
        fields.push("perception_basis");
    }
    if item.temporal_stance.is_some() {
        fields.push("temporal_stance");
    }
    if item.speaker_entity_id.is_some() {
        fields.push("speaker_entity_id");
    }
    if item.attributed_entity_id.is_some() {
        fields.push("attributed_entity_id");
    }
    if item.asserted_start.is_some() {
        fields.push("asserted_start");
    }
    if item.normalized_start.is_some() {
        fields.push("normalized_start");
    }
    if item.location_text.is_some() {
        fields.push("location_text");
    }
    fields
}

fn group_with_next(
    store: &mut Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
) -> GuiResult<()> {
    let Some(next) = session.cursor.checked_add(1) else {
        return Err(GuiError::new(
            "The selected passage has no following passage.",
        ));
    };
    if next >= session.rows.len() {
        return Err(GuiError::new(
            "The selected passage has no following passage.",
        ));
    }
    store.append_content_group(
        case_id,
        &ProposedContentGroup {
            id: None,
            label: None,
            content_ids: vec![
                session.rows[session.cursor].content_id.clone(),
                session.rows[next].content_id.clone(),
            ],
            review_state: ReviewState::Reviewed,
            created_by: session.actor.clone(),
            supersedes_group_id: None,
        },
    )?;
    Ok(())
}

fn set_nearest_reporting_parent(
    store: &mut Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
) -> GuiResult<()> {
    let selected = session
        .selected()
        .ok_or_else(|| GuiError::new("No passage is selected."))?;
    let speaker = selected
        .effective
        .speaker_entity_id
        .as_deref()
        .ok_or_else(|| GuiError::new("Set the passage speaker before its reporting parent."))?;
    let parent_index = (0..session.cursor)
        .rev()
        .find(|index| session.rows[*index].effective.speaker_entity_id.as_deref() == Some(speaker))
        .ok_or_else(|| GuiError::new("No preceding passage has the same author."))?;
    let parent_row = &session.rows[parent_index];
    let mut batch_rows = Vec::new();
    let parent_id = match parent_row.current.as_ref() {
        Some(current)
            if matches!(
                current.review_state,
                ReviewState::Reviewed | ReviewState::Verified
            ) =>
        {
            current.id.clone()
        }
        _ => {
            let id = uuid::Uuid::now_v7().to_string();
            let mut parent = snapshot(parent_row, &session.actor);
            parent.id = Some(id.clone());
            batch_rows.push(parent);
            id
        }
    };
    let mut child = snapshot(selected, &session.actor);
    child.reporting_parent_interpretation_id = Some(parent_id);
    child.field_provenance.insert(
        "reporting_parent_interpretation_id".to_owned(),
        "entered".to_owned(),
    );
    batch_rows.push(child);
    store.import_interpretations(&InterpretationBatch {
        case_id: case_id.clone(),
        source_profiles: Vec::new(),
        content_groups: Vec::new(),
        interpretations: batch_rows,
    })?;
    refresh_enrichment(store, case_id, session)?;
    session.advance();
    Ok(())
}

fn undo_last(
    store: &mut Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
) -> GuiResult<()> {
    let selected = session
        .selected()
        .ok_or_else(|| GuiError::new("No passage is selected."))?;
    let current = selected
        .current
        .as_ref()
        .ok_or_else(|| GuiError::new("The selected passage has no interpretation to undo."))?;
    let history = store.interpretation_history(
        case_id,
        &current.target,
        current.char_start,
        current.char_end,
    )?;
    let predecessor = history
        .iter()
        .rev()
        .nth(1)
        .ok_or_else(|| GuiError::new("The selected interpretation has no predecessor."))?;
    let mut proposal = proposal_from(predecessor, &session.actor, Some(current.id.clone()));
    proposal.basis = Some(format!("Undo of {}", current.id));
    for provenance in proposal.field_provenance.values_mut() {
        "undo".clone_into(provenance);
    }
    store.append_interpretation(case_id, &proposal)?;
    refresh_enrichment(store, case_id, session)?;
    session.command_mode = false;
    Ok(())
}

fn refresh_enrichment(
    store: &Store,
    case_id: &CaseId,
    session: &mut EnrichmentSession,
) -> GuiResult<()> {
    session.rows = store.enrichment_passages(case_id, &session.source_id)?;
    session.cursor = session.cursor.min(session.rows.len().saturating_sub(1));
    Ok(())
}

fn docket_pairs(store: &Store) -> GuiResult<Vec<(CaseId, String)>> {
    Ok(store
        .cases()?
        .into_iter()
        .map(|summary| (CaseId(summary.id), summary.name))
        .collect())
}

fn json(value: &impl Serialize) -> GuiResult<String> {
    Ok(serde_json::to_string_pretty(value)?)
}

/// Renders one read model as indented text a reader can scan, rather than as
/// serialized JSON. The machine contract is unchanged — the CLI and the saved
/// export files still speak JSON; this is only how a screen presents it.
fn formatted(value: &impl Serialize) -> GuiResult<String> {
    Ok(readable_text(&serde_json::to_value(value)?))
}

/// Turns presentation JSON into indented, human-readable text.
///
/// Keys become sentence-cased labels; values are kept verbatim, because they
/// are the stable database vocabulary and a reader may quote them back into a
/// review decision. Lists render as bullets, nested records indent, and an
/// empty or null slot says `none` rather than disappearing — an absent value
/// is information in this workspace.
pub fn readable_text(value: &serde_json::Value) -> String {
    let mut output = String::new();
    match value {
        serde_json::Value::Array(items) if items.is_empty() => {
            output.push_str("Nothing to show.\n");
        }
        _ => write_readable(&mut output, value, 0, false),
    }
    output
}

fn write_readable(output: &mut String, value: &serde_json::Value, indent: usize, bullet: bool) {
    match value {
        serde_json::Value::Object(map) => {
            let mut first = true;
            for (key, item) in map {
                let pad = readable_pad(indent, bullet && first);
                first = false;
                match item {
                    serde_json::Value::Object(inner) if inner.is_empty() => {
                        let _ = writeln!(output, "{pad}{}: none", readable_key(key));
                    }
                    serde_json::Value::Array(inner) if inner.is_empty() => {
                        let _ = writeln!(output, "{pad}{}: none", readable_key(key));
                    }
                    serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
                        let _ = writeln!(output, "{pad}{}:", readable_key(key));
                        write_readable(output, item, indent + 1, false);
                    }
                    scalar => {
                        let _ = writeln!(
                            output,
                            "{pad}{}: {}",
                            readable_key(key),
                            readable_scalar(scalar)
                        );
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                match item {
                    serde_json::Value::Object(_) => {
                        write_readable(output, item, indent + 1, true);
                    }
                    serde_json::Value::Array(_) => {
                        let _ = writeln!(output, "{}-", readable_pad(indent, false));
                        write_readable(output, item, indent + 1, false);
                    }
                    scalar => {
                        let _ = writeln!(
                            output,
                            "{}- {}",
                            readable_pad(indent, false),
                            readable_scalar(scalar)
                        );
                    }
                }
            }
        }
        scalar => {
            let _ = writeln!(
                output,
                "{}{}",
                readable_pad(indent, false),
                readable_scalar(scalar)
            );
        }
    }
}

/// A list element's first line carries the bullet in place of two pad spaces,
/// so its fields line up under each other.
fn readable_pad(indent: usize, bullet: bool) -> String {
    if bullet {
        format!("{}- ", "  ".repeat(indent.saturating_sub(1)))
    } else {
        "  ".repeat(indent)
    }
}

fn readable_key(key: &str) -> String {
    let spaced = key.replace('_', " ");
    let mut characters = spaced.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + characters.as_str()
    })
}

fn readable_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "none".to_owned(),
        serde_json::Value::Bool(true) => "yes".to_owned(),
        serde_json::Value::Bool(false) => "no".to_owned(),
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn collation_text(index: &CollationIndex) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "TIME & PLACE INDEX");
    let _ = writeln!(output, "Case: {}", index.case_id);
    let _ = writeln!(
        output,
        "{} date groups | {} exact-location groups | {} shared-anchor groups",
        index.by_date.len(),
        index.by_location.len(),
        index.shared_anchor_unconfirmed.len()
    );
    let _ = writeln!(
        output,
        "{} passages lack a normalized date | {} lack location\n",
        index.without_normalized_date, index.without_location
    );

    let _ = writeln!(output, "SOURCE ANCHOR COVERAGE");
    for source in &index.source_coverage {
        let _ = writeln!(
            output,
            "- {} [{}] — {} passages; raw {}, created {}, asserted {}, normalized-date {}, location {}",
            source.source,
            source.source_kind,
            source.passages,
            source.with_raw_time,
            source.with_content_created_at,
            source.with_asserted_time,
            source.with_normalized_date,
            source.with_location
        );
    }

    let _ = writeln!(
        output,
        "\nSHARED REVIEWED DATE/LOCATION ANCHOR — RELATIONSHIP NOT ESTABLISHED"
    );
    if index.shared_anchor_unconfirmed.is_empty() {
        let _ = writeln!(output, "- None. No relationship was inferred.");
    }
    for group in &index.shared_anchor_unconfirmed {
        let _ = writeln!(output, "- {}", group.rationale);
        for entry in &group.entries {
            write_collation_entry(&mut output, entry, "  ");
        }
    }

    let _ = writeln!(output, "\nNEEDS PLACEMENT");
    if index.needs_placement.is_empty() {
        let _ = writeln!(output, "- None.");
    }
    for gap in &index.needs_placement {
        let _ = writeln!(
            output,
            "- Missing {}",
            gap.missing_anchors.join(" and ").replace('_', " ")
        );
        write_collation_entry(&mut output, &gap.entry, "  ");
    }

    let _ = writeln!(output, "\nBY NORMALIZED DATE");
    for group in &index.by_date {
        let _ = writeln!(
            output,
            "{} — {} passages across {} original files",
            group.normalized_date.as_deref().unwrap_or("unplaced"),
            group.entries.len(),
            group.distinct_originals
        );
        for entry in &group.entries {
            write_collation_entry(&mut output, entry, "  ");
        }
    }

    let _ = writeln!(output, "\nEXACT LOCATION GROUPS");
    for group in &index.by_location {
        let _ = writeln!(
            output,
            "- {} — {} passages across {} original files",
            group.location.as_deref().unwrap_or("unplaced"),
            group.entries.len(),
            group.distinct_originals
        );
    }
    output
}

fn write_collation_entry(output: &mut String, entry: &CollationEntry, indent: &str) {
    let text = entry.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let _ = writeln!(
        output,
        "{indent}[{}] {} @ {} | {}",
        badge(entry),
        entry.source,
        entry.locator,
        entry.review_state
    );
    for label in time_labels(entry) {
        let _ = writeln!(output, "{indent}{label}");
    }
    let _ = writeln!(output, "{indent}{text}");
}

fn time_labels(entry: &CollationEntry) -> Vec<String> {
    let mut labels = Vec::new();
    if let Some(start) = entry.normalized_start.as_deref() {
        let interval = entry
            .normalized_end
            .as_deref()
            .map_or_else(|| start.to_owned(), |end| format!("{start} – {end}"));
        labels.push(format!("Normalized case time: {interval}"));
        labels.push(format!(
            "Alignment: {}",
            entry.time_basis.as_deref().unwrap_or("basis not recorded")
        ));
    } else {
        labels.push("Alignment: not set".to_owned());
    }
    if let Some(value) = entry.asserted_time.as_deref() {
        labels.push(format!("Alleged event time: {value}"));
    }
    if let Some(value) = entry.content_created_at.as_deref() {
        labels.push(format!("Report created: {value}"));
    }
    if let Some(value) = entry.raw_time.as_deref() {
        labels.push(format!("Recording time: {value}"));
    }
    labels
}

/// Whether an extractor name denotes machine speech recognition: the broker
/// speech packs (`broker_asr`, Phonon-2 by default), the retired
/// `tensorrt_whisper` stamp older databases carry, `WhisperX` reference JSON,
/// and the adapter's own `asr-no-speech` intervals.
pub fn is_transcript_extractor(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("asr") || name.contains("whisper") || name.contains("phonon")
}

fn badge(entry: &CollationEntry) -> &'static str {
    if entry.machine_generated && entry.review_state == "suggested" {
        return "MACHINE SUGGESTION";
    }
    if entry
        .extractor
        .as_deref()
        .is_some_and(is_transcript_extractor)
    {
        return if entry.review_state == "verified" {
            "HUMAN-VERIFIED TRANSCRIPT"
        } else {
            "RAW TRANSCRIPT"
        };
    }
    if entry.content_kind == "observation"
        && matches!(entry.review_state.as_str(), "reviewed" | "verified")
    {
        return "REVIEWED OBSERVATION";
    }
    if entry.content_kind == "statement" && entry.source_kind == "document" {
        return "DOCUMENT ASSERTION";
    }
    if entry.content_kind == "recording_gap" {
        return "RECORDING LOSS";
    }
    "SOURCE PASSAGE"
}

/// One enrichment grid row, already reduced to what a frontend paints.
///
/// The sweep field decides the value column, which is the whole point of the
/// grid: attention stays on one question down the page instead of on one
/// passage across a form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnrichmentRow {
    /// One-based row number as shown.
    pub number: u32,
    /// Immutable content identifier.
    pub content_id: String,
    /// Exact original locator.
    pub locator: String,
    /// Passage text on a single line.
    pub passage: String,
    /// Current value of the sweep field.
    pub value: String,
    /// Where that value came from.
    pub provenance: String,
    /// Fixed provenance badge for the underlying extraction.
    pub badge: String,
    /// Whether the sweep field still needs a person.
    pub needs: bool,
    /// Whether a deterministic rule is waiting for an answer.
    pub candidate: bool,
}

impl EnrichmentRow {
    fn of(index: usize, row: &EnrichmentPassage, field: EnrichmentField) -> Self {
        Self {
            number: u32::try_from(index + 1).unwrap_or(u32::MAX),
            content_id: row.content_id.clone(),
            locator: row.locator.clone(),
            passage: one_line(&row.text),
            value: field_value(row, field),
            provenance: field_provenance(row, field),
            badge: passage_badge(row).to_owned(),
            needs: row.needs(field),
            candidate: row.has_candidate(),
        }
    }
}

/// Single-key values available in one sweep, for the `?` key sheet.
pub fn key_sheet(field: EnrichmentField) -> Vec<(&'static str, &'static str)> {
    match field {
        EnrichmentField::ContentForm => vec![
            ("u", "recorded utterance"),
            ("a", "authored assertion"),
            ("q", "quoted statement"),
            ("r", "reported statement"),
            ("o", "visual observation"),
            ("m", "measured result"),
            ("e", "evidence reference"),
            ("c", "official characterization"),
            ("b", "boilerplate"),
        ],
        EnrichmentField::TemporalStance => vec![
            ("c", "contemporaneous capture"),
            ("a", "contemporaneous account"),
            ("r", "retrospective recollection"),
            ("h", "report of a prior statement"),
            ("m", "later measurement"),
            ("l", "later analysis"),
            ("u", "unknown"),
        ],
        EnrichmentField::PerceptionBasis => vec![
            ("s", "saw"),
            ("h", "heard"),
            ("m", "measured"),
            ("r", "recorded"),
            ("d", "read in the source"),
            ("t", "told by a person"),
            ("i", "inferred or characterized"),
            ("u", "unknown"),
        ],
        EnrichmentField::Speaker | EnrichmentField::AttributedPerson => {
            vec![("@", "choose or create the person")]
        }
        EnrichmentField::Time => vec![("t", "enter a time, then a basis")],
        EnrichmentField::Location => vec![
            ("t", "type the wording the source used"),
            ("@", "choose a location entity"),
        ],
    }
}

/// Commands that mean the same thing in every sweep.
pub const COMMAND_SHEET: [(&str, &str); 12] = [
    ("j / k", "next / previous passage"),
    ("J / K", "next / previous passage still needing this field"),
    ("F2-F8", "switch the sweep field"),
    ("Enter", "accept the candidate under the cursor"),
    ("x", "reject the candidate, recording the rule as the basis"),
    (".", "repeat the last entered value"),
    ("Shift+letter", "apply the value to the rest of the page"),
    ("v then letter", "apply the value to the marked range"),
    ("s", "split a sub-span out of this passage"),
    ("g", "group this passage with the next"),
    (
        "p",
        "reporting parent = nearest preceding same-author passage",
    ),
    ("n", "boilerplate: leave this passage out of later sweeps"),
];

fn one_line(text: &str) -> String {
    let flattened = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flattened.chars().count() <= 160 {
        return flattened;
    }
    let mut clipped = flattened.chars().take(157).collect::<String>();
    clipped.push_str("...");
    clipped
}

fn field_value(row: &EnrichmentPassage, field: EnrichmentField) -> String {
    let current = row.current.as_ref();
    match field {
        EnrichmentField::ContentForm => row
            .effective
            .content_form
            .map(|value| value.as_str().to_owned()),
        EnrichmentField::Speaker => row.effective.speaker_entity_id.clone(),
        EnrichmentField::AttributedPerson => {
            current.and_then(|item| item.attributed_entity_id.clone())
        }
        EnrichmentField::TemporalStance => row
            .effective
            .temporal_stance
            .map(|value| value.as_str().to_owned()),
        EnrichmentField::Time => current.and_then(|item| {
            item.asserted_start
                .clone()
                .or_else(|| item.normalized_start.clone())
        }),
        EnrichmentField::Location => current.and_then(|item| {
            item.location_text
                .clone()
                .or_else(|| item.location_entity_id.clone())
        }),
        EnrichmentField::PerceptionBasis => row
            .effective
            .perception_basis
            .map(|value| value.as_str().to_owned()),
    }
    .unwrap_or_else(|| "not set".to_owned())
}

fn field_provenance(row: &EnrichmentPassage, field: EnrichmentField) -> String {
    let key = match field {
        EnrichmentField::ContentForm => "content_form",
        EnrichmentField::Speaker => "speaker_entity_id",
        EnrichmentField::AttributedPerson => "attributed_entity_id",
        EnrichmentField::TemporalStance => "temporal_stance",
        EnrichmentField::Time => "asserted_start",
        EnrichmentField::Location => "location_text",
        EnrichmentField::PerceptionBasis => "perception_basis",
    };
    if row.has_candidate() {
        return row
            .current
            .as_ref()
            .map_or_else(|| "candidate".to_owned(), |item| item.created_by.clone());
    }
    row.effective
        .field_provenance
        .get(key)
        .cloned()
        .unwrap_or_else(|| "-".to_owned())
}

/// The badge an enrichment row carries, in the vocabulary the views use.
fn passage_badge(row: &EnrichmentPassage) -> &'static str {
    if row.has_candidate() {
        return "MACHINE SUGGESTION";
    }
    if row
        .extractor
        .as_deref()
        .is_some_and(is_transcript_extractor)
    {
        return if row.content_review_state == "verified" {
            "HUMAN-VERIFIED TRANSCRIPT"
        } else {
            "RAW TRANSCRIPT"
        };
    }
    match row.effective.content_form {
        Some(ContentForm::ReportedStatement) => "REPORT OF STATEMENT",
        Some(ContentForm::AuthoredAssertion) if row.source_kind == "document" => {
            "DOCUMENT ASSERTION"
        }
        Some(ContentForm::VisualObservation)
            if matches!(row.content_review_state.as_str(), "reviewed" | "verified") =>
        {
            "REVIEWED OBSERVATION"
        }
        _ if row.machine_generated => "MACHINE EXTRACTION",
        _ => "SOURCE PASSAGE",
    }
}

fn packets_text(packets: &[PropositionPacket]) -> String {
    let mut output = String::new();
    if packets.is_empty() {
        return "No contested proposition has a packet yet.\r\n".to_owned();
    }
    for packet in packets {
        let _ = writeln!(output, "{}", packet.proposition);
        let _ = writeln!(output, "  status: {}", packet.status);
        let _ = writeln!(output, "  {}", packet.count);
        for section in &packet.sections {
            let _ = writeln!(output, "\r\n  {} — {}", section.title, section.count);
            for item in &section.items {
                let _ = writeln!(
                    output,
                    "    [{}] {} ({})",
                    item.relation, item.original, item.locator
                );
                let _ = writeln!(output, "      {}", one_line(&item.text));
                let form = item.content_form.as_deref().unwrap_or("form not entered");
                let stance = item
                    .temporal_stance
                    .as_deref()
                    .unwrap_or("stance not entered");
                let _ = writeln!(
                    output,
                    "      {form} · {stance} · passage {} · link {}",
                    item.interpretation_state, item.relation_state
                );
            }
            for note in &section.notes {
                let _ = writeln!(output, "    note: {note}");
            }
        }
        output.push_str("\r\n");
    }
    output
}

fn digest_text(digest: &CaseDigest) -> String {
    let mut output = String::new();
    let _ = writeln!(output, "{} — {}", digest.case_name, digest.audience);
    let _ = writeln!(
        output,
        "{} typed sentence(s) withheld for missing or unreviewed slots.",
        digest.omitted_sentences
    );
    for section in &digest.sections {
        let _ = writeln!(output, "\r\n{}", section.title);
        for sentence in &section.sentences {
            let _ = writeln!(output, "  {}", sentence.text);
            for locator in &sentence.locators {
                let _ = writeln!(output, "    {} ({})", locator.original, locator.locator);
            }
        }
        for line in &section.analysis {
            let _ = writeln!(output, "  {line}");
        }
        for omitted in &section.omitted {
            let _ = writeln!(
                output,
                "  withheld {}: {}",
                omitted.template_id, omitted.reason
            );
        }
        if section.sentences.is_empty() && section.analysis.is_empty() && section.omitted.is_empty()
        {
            let _ = writeln!(output, "  nothing reviewed for this layer yet");
        }
    }
    output
}

/// Parses the stable review target label used by native controls.
pub fn review_target(label: &str) -> Option<ReviewTarget> {
    match label {
        "content" => Some(ReviewTarget::Content),
        "source" => Some(ReviewTarget::Source),
        "edge" => Some(ReviewTarget::Edge),
        "proposition" => Some(ReviewTarget::Proposition),
        "event" => Some(ReviewTarget::Event),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_opens_an_empty_case_without_a_fixture() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        let opened = workspace
            .open_case_json(r#"{"name":"State v. Hall","reference":"PD-2026-0900"}"#)
            .expect("open case");
        assert!(opened.contains("State v. Hall"));
        assert!(opened.contains("Initial production"));
        let overview = workspace.render(WorkspaceView::Overview).expect("overview");
        assert!(overview.contains("State v. Hall"));
        assert!(overview.contains("Productions: 1"));
        assert!(
            !overview.contains('{') && !overview.contains('"'),
            "a read model presents as text, not serialized JSON: {overview}"
        );
    }

    #[test]
    fn read_models_present_as_indented_text_rather_than_json() {
        let value = serde_json::json!({
            "case_id": "case-1",
            "counts": { "sources": 2 },
            "items": [{ "kind": "edge", "flagged": true, "notes": null }],
            "gaps": []
        });
        assert_eq!(
            readable_text(&value),
            "Case id: case-1\nCounts:\n  Sources: 2\nItems:\n  - Kind: edge\n    Flagged: yes\n    \
             Notes: none\nGaps: none\n"
        );
        assert_eq!(readable_text(&serde_json::json!([])), "Nothing to show.\n");
    }

    #[test]
    fn workspace_selects_seeded_case_and_renders_views() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        assert!(workspace.render(WorkspaceView::Overview).is_err());

        let case_id = workspace.seed(DemoFixture::VehicleStop).expect("seed");
        assert_eq!(case_id.0, "case-vehicle-stop-001");
        let overview = workspace.render(WorkspaceView::Overview).expect("overview");
        assert!(overview.contains("case-vehicle-stop-001"));
        assert!(workspace.render(WorkspaceView::ReviewQueue).is_ok());
        let collation = workspace
            .render(WorkspaceView::Collation)
            .expect("collation");
        assert!(collation.starts_with("TIME & PLACE INDEX"));
        assert!(collation.contains("SOURCE ANCHOR COVERAGE"));
        assert!(collation.contains("NEEDS PLACEMENT"));
        assert!(collation.contains("Chen BWC 0042.mp4"));
    }

    #[test]
    fn authoring_panel_writes_a_proposition_through_the_kernel() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed(DemoFixture::VehicleStop).expect("seed");
        let written = workspace
            .author_json(
                AuthorKind::Proposition,
                r#"{"text":"The cruiser clock was wrong","author":"A. Defender"}"#,
            )
            .expect("author proposition");
        assert!(written.contains("The cruiser clock was wrong"));
        assert!(written.contains("unreviewed"));
    }

    #[test]
    fn frontend_labels_round_trip_to_typed_operations() {
        for kind in AuthorKind::ALL {
            assert_eq!(AuthorKind::from_label(kind.label()), Some(kind));
            assert!(serde_json::from_str::<serde_json::Value>(kind.template()).is_ok());
        }
        assert_eq!(review_target("edge"), Some(ReviewTarget::Edge));
        assert_eq!(review_target("advocacy"), None);
    }

    /// The Court pane renders a day with no widgets involved, which is what
    /// makes the docket testable at all. One setting covering three matters is
    /// one row here exactly as it is on screen.
    #[test]
    fn the_court_pane_renders_a_docket_without_a_frontend() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        assert_eq!(workspace.pane(), Pane::Court, "Court opens first");
        assert!(workspace.has_office());
        workspace.seed_office().expect("seed the office caseload");

        // The fixture anchors on today's week, so walk to the Tuesday that
        // carries the consolidated setting rather than assuming a weekday.
        let anchor = CivilDate::parse(workspace.docket_date()).expect("a real day");
        workspace
            .set_docket_date(&anchor.week_start().add_days(1).to_text())
            .expect("tuesday");

        let rows = workspace.docket_rows();
        assert_ne!(rows.len(), 0, "the seeded week has settings on it");
        let consolidated = rows
            .iter()
            .find(|row| row.client == "Alex Rivera")
            .expect("the client called on three related matters");
        assert_eq!(
            consolidated.matters.matches(" · ").count(),
            2,
            "three court numbers on one row: {}",
            consolidated.matters
        );
        assert!(
            rows.iter()
                .filter(|row| row.client == "Alex Rivera")
                .count()
                == 1,
            "one setting is one row, however many matters it covers"
        );
        assert_ne!(
            consolidated.copy_text.len(),
            0,
            "every row can be lifted without retyping"
        );

        // A row says what its cases rest on, and never how they are going.
        for row in &rows {
            let posture = row.posture.to_lowercase();
            for verdict in ["strong", "weak", "likely", "score", "recommend"] {
                assert!(!posture.contains(verdict), "{}", row.posture);
            }
        }

        let index = rows
            .iter()
            .position(|row| row.client == "Alex Rivera")
            .expect("the row is on the docket");
        let detail = workspace.court_detail(index).expect("the detail");
        assert!(detail.contains("Alex Rivera"));
        assert!(detail.contains("CR-2026-491"), "{detail}");
        for privileged in ["advocacy", "annotation", "decision brief"] {
            assert!(
                !detail.to_lowercase().contains(privileged),
                "the Court detail reads no privileged table, but found {privileged:?}"
            );
        }
    }

    /// Date navigation is arithmetic on a civil date, not a string edit, and a
    /// day that does not exist is refused before it reaches the database.
    #[test]
    fn court_date_navigation_moves_by_days_and_weeks() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed");
        workspace.set_docket_date("2026-02-27").expect("a real day");

        workspace.docket_shift_days(1).expect("forward one day");
        assert_eq!(workspace.docket_date(), "2026-02-28");
        workspace.docket_shift_days(1).expect("into March");
        assert_eq!(
            workspace.docket_date(),
            "2026-03-01",
            "2026 is not a leap year"
        );
        workspace.docket_shift_weeks(-1).expect("back a week");
        assert_eq!(workspace.docket_date(), "2026-02-22");

        let refused = workspace
            .set_docket_date("2026-02-30")
            .expect_err("a day that does not exist is refused");
        assert!(refused.to_string().contains("is not a day"));
        assert_eq!(
            workspace.docket_date(),
            "2026-02-22",
            "and the pane does not move"
        );

        workspace.docket_today().expect("today");
        assert!(CivilDate::parse(workspace.docket_date()).is_some());
    }

    /// The Office pane reaches a case through a matter, and says plainly when
    /// a matter cannot get there.
    #[test]
    fn the_office_pane_reaches_a_case_through_its_matter() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");

        // The fixture's first Rivera matter names the hit-and-run case, which
        // this evidence database does not hold yet. That is a broken link, and
        // it reads differently from a matter that was never linked at all.
        let dangling = workspace
            .select_matter("matter-rivera-1")
            .expect_err("the case is not in this database");
        assert!(dangling.to_string().contains("does not hold"), "{dangling}");

        let never_linked = workspace
            .select_matter("matter-rivera-2")
            .expect_err("this one has no case of its own");
        assert!(
            never_linked.to_string().contains("no evidence case linked"),
            "{never_linked}"
        );

        let case = workspace.seed(DemoFixture::HitAndRun).expect("seed a case");
        let reached = workspace
            .select_matter("matter-rivera-1")
            .expect("the matter reaches its case");
        assert_eq!(reached, case);
        assert_eq!(workspace.active_case().map(|(id, _)| id), Some(&case));

        let matters = workspace.office_matters().expect("matters");
        assert!(
            matters
                .iter()
                .any(|(id, label)| id == "matter-rivera-1" && label.contains("CR-2026-491")),
            "a matter is chosen by the number the court calls it by"
        );
        assert!(
            matters.iter().any(|(_, label)| label.contains("(no case)")),
            "and a matter with no discovery says so in the chooser"
        );
    }

    fn acting(workspace: &mut Workspace) {
        workspace
            .set_acting_user("A. Defender", "attorney")
            .expect("name the acting person");
    }

    fn client_draft(name: &str) -> ClientDraft {
        ClientDraft {
            display_name: name.to_owned(),
            ..ClientDraft::default()
        }
    }

    #[test]
    fn office_writes_refuse_to_be_written_by_nobody() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");

        let error = workspace
            .create_client(&client_draft("Nameless Entry"))
            .expect_err("no acting person has been named");
        assert!(error.to_string().contains("Nobody is acting"), "{error}");
    }

    #[test]
    fn the_acting_person_is_found_once_and_reused() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        let before = workspace.office_users().expect("users").len();

        // The fixture already has A. Defender; naming them twice more must
        // not mint two more user rows.
        acting(&mut workspace);
        acting(&mut workspace);

        assert_eq!(workspace.office_users().expect("users").len(), before);
        assert_eq!(
            workspace
                .acting_user()
                .map(|user| user.display_name.as_str()),
            Some("A. Defender")
        );
    }

    #[test]
    fn a_client_form_records_sex_and_the_language_they_speak() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let rendered = workspace
            .create_client(&ClientDraft {
                sex: Some(office_core::Sex::Female),
                preferred_language: Some("Somali".to_owned()),
                phone: Some("(555) 210-8891".to_owned()),
                ..client_draft("Hodan Warsame")
            })
            .expect("open the client");

        assert!(rendered.contains("female"), "{rendered}");
        assert!(rendered.contains("Somali"), "{rendered}");
        assert!(
            workspace
                .office_languages()
                .expect("languages")
                .first()
                .is_some_and(|first| first == "Spanish" || first == "Somali"),
            "the office's own answers head the chooser"
        );
    }

    #[test]
    fn a_second_client_with_the_same_number_is_offered_as_a_question_not_a_merge() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let draft = ClientDraft {
            phone: Some("555-481-2290".to_owned()),
            ..client_draft("Alexander Rivera")
        };
        let candidates = workspace
            .client_duplicates(&draft.display_name, &draft.contact_values())
            .expect("the advisory check");
        assert!(
            candidates
                .iter()
                .any(|person| person.display_name == "Alex Rivera"),
            "the fixture's Rivera shares that number: {candidates:?}"
        );

        // The question is advisory: the record is still written when a named
        // person decides to write it, and nothing is merged either way.
        let before = workspace.office_clients().expect("clients").len();
        workspace.create_client(&draft).expect("create anyway");
        assert_eq!(
            workspace.office_clients().expect("clients").len(),
            before + 1
        );
    }

    #[test]
    fn a_new_matter_opens_its_evidence_case_in_one_step() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let rendered = workspace
            .open_matter(&MatterDraft {
                client_id: "client-okonkwo".to_owned(),
                caption: "State v. Okonkwo".to_owned(),
                court_number: Some("CR-2026-733".to_owned()),
                court_id: None,
                status: office_core::MatterStatus::Open,
                custody_state: office_core::CustodyState::InCustody,
                offer_state: office_core::OfferState::None,
                charge_summary: Some("Obstruction".to_owned()),
                evidence: EvidenceLink::OpenNewCase,
            })
            .expect("one flow opens both");
        assert!(rendered.contains("State v. Okonkwo"), "{rendered}");

        // The kernel case was prefilled from the matter and selected.
        let (case_id, name) = workspace.active_case().expect("a case is selected");
        assert_eq!(name, "State v. Okonkwo");
        let case_id = case_id.clone();

        // And the matter reaches it: the round trip the flow exists for.
        let matters = workspace.office_matters().expect("matters");
        let (matter_id, label) = matters
            .iter()
            .find(|(_, label)| label.contains("CR-2026-733"))
            .expect("the new matter is on the chooser");
        assert!(!label.contains("(no case)"), "{label}");
        let reached = workspace
            .select_matter(matter_id)
            .expect("the matter reaches the case it opened");
        assert_eq!(reached, case_id);
    }

    #[test]
    fn a_new_matter_can_point_at_a_case_the_kernel_already_holds() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);
        let case = workspace.seed(DemoFixture::HitAndRun).expect("seed a case");
        let cases_before = workspace.cases().len();

        workspace
            .open_matter(&MatterDraft {
                client_id: "client-okonkwo".to_owned(),
                caption: "State v. Okonkwo (refiled)".to_owned(),
                court_number: Some("CR-2026-734".to_owned()),
                court_id: None,
                status: office_core::MatterStatus::Open,
                custody_state: office_core::CustodyState::Unknown,
                offer_state: office_core::OfferState::None,
                charge_summary: None,
                evidence: EvidenceLink::Existing(case.clone()),
            })
            .expect("link the case that exists");

        assert_eq!(
            workspace.cases().len(),
            cases_before,
            "no second case appears"
        );
        let matters = workspace.office_matters().expect("matters");
        let (matter_id, _) = matters
            .iter()
            .find(|(_, label)| label.contains("CR-2026-734"))
            .expect("the new matter is on the chooser");
        assert_eq!(
            workspace.select_matter(matter_id).expect("reaches it"),
            case
        );
    }

    #[test]
    fn a_matter_with_no_case_says_so_rather_than_inventing_one() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);
        let cases_before = workspace.cases().len();

        workspace
            .open_matter(&MatterDraft {
                client_id: "client-okonkwo".to_owned(),
                caption: "State v. Okonkwo (no discovery yet)".to_owned(),
                court_number: Some("CR-2026-735".to_owned()),
                court_id: None,
                status: office_core::MatterStatus::PendingAppointment,
                custody_state: office_core::CustodyState::Unknown,
                offer_state: office_core::OfferState::None,
                charge_summary: None,
                evidence: EvidenceLink::None,
            })
            .expect("open the matter alone");

        assert_eq!(
            workspace.cases().len(),
            cases_before,
            "no case was invented"
        );
        let matters = workspace.office_matters().expect("matters");
        let (matter_id, label) = matters
            .iter()
            .find(|(_, label)| label.contains("CR-2026-735"))
            .expect("the new matter is on the chooser");
        assert!(label.contains("(no case)"), "{label}");
        let error = workspace
            .select_matter(matter_id)
            .expect_err("nothing to reach");
        assert!(
            error.to_string().contains("no evidence case linked"),
            "{error}"
        );
    }

    #[test]
    fn a_setting_covers_every_matter_of_one_client_it_names() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let matters = workspace
            .office_matters_of_client("client-rivera")
            .expect("Rivera's matters");
        assert!(matters.len() >= 2, "{matters:?}");
        let named: Vec<String> = matters.iter().take(2).map(|(id, _)| id.clone()).collect();

        let date = workspace.docket_date().to_owned();
        let rendered = workspace
            .schedule_setting(&SettingDraft {
                client_id: "client-rivera".to_owned(),
                matter_ids: named,
                court_id: None,
                judge: Some("Hon. T. Alvarez".to_owned()),
                date: date.clone(),
                time: Some("09:00".to_owned()),
                appearance_type: office_core::AppearanceType::Status,
                notes: None,
            })
            .expect("schedule the setting");
        assert!(rendered.contains("09:00"), "{rendered}");

        // One row on the docket, both matters on it.
        let row = workspace
            .docket_rows()
            .into_iter()
            .find(|row| row.time.contains("09:00") && row.client.contains("Rivera"))
            .expect("the setting is one docket row");
        assert!(
            row.matters.contains("·") || row.matters.contains("CR-"),
            "{}",
            row.matters
        );
    }

    #[test]
    fn a_setting_refuses_a_matter_belonging_to_somebody_else() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let date = workspace.docket_date().to_owned();
        let error = workspace
            .schedule_setting(&SettingDraft {
                client_id: "client-okonkwo".to_owned(),
                matter_ids: vec!["matter-rivera-1".to_owned()],
                court_id: None,
                judge: None,
                date,
                time: None,
                appearance_type: office_core::AppearanceType::Status,
                notes: None,
            })
            .expect_err("that matter is Rivera's");
        assert_ne!(error.to_string(), "");
    }

    #[test]
    fn what_is_owed_appears_on_the_day_it_falls() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let matters = workspace
            .office_matters_of_client("client-rivera")
            .expect("Rivera's matters");
        let matter_id = matters
            .first()
            .map(|(id, _)| id.clone())
            .expect("one matter");
        let due = workspace.docket_date().to_owned();

        workspace
            .record_office_deadline(&DeadlineDraft {
                matter_id,
                description: "File the suppression motion".to_owned(),
                due_date: due,
                origin: office_core::DeadlineOrigin::CourtOrdered,
            })
            .expect("record what is owed");

        assert!(
            workspace
                .deadline_rows()
                .iter()
                .any(|row| row.what.contains("suppression")),
            "the deadline is on the Court pane"
        );
    }

    #[test]
    fn a_note_is_filed_under_exactly_one_thing() {
        let mut workspace = Workspace::in_memory().expect("workspace");
        workspace.seed_office().expect("seed the office");
        acting(&mut workspace);

        let rendered = workspace
            .write_office_note(&NoteDraft {
                scope: office_core::NoteScope::Client,
                subject_id: "client-rivera".to_owned(),
                body: "Prefers Spanish for anything technical.".to_owned(),
            })
            .expect("file the note");
        assert!(rendered.contains("Spanish"), "{rendered}");

        let error = workspace
            .write_office_note(&NoteDraft {
                scope: office_core::NoteScope::Matter,
                subject_id: "client-rivera".to_owned(),
                body: "Filed under the wrong thing.".to_owned(),
            })
            .expect_err("a client id is not a matter");
        assert_ne!(error.to_string(), "");
    }
}
