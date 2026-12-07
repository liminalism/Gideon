//! Typed modal overlays for the `liminalkit` daily-driver workspace.
//!
//! Every dialog uses explicit fields (`TextFieldState`, `TextAreaState`,
//! `Dropdown`, checkboxes) and calls the typed methods on [`Workspace`] —
//! never raw JSON templates and never manual UUID entry.

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::ui::Overlay;
use office_core::{
    ALERT_SUGGESTIONS, AppealClientElection, AppearanceType, ChargeTemplateView,
    ChecklistItemStatus, ChecklistStageTemplateView, CountDispositionManner, CustodyState,
    DeadlineOrigin, MatterResolutionDraft, MatterStatus, MentionTag, NoteScope, OfferState,
    PossiblePerson, ProposedChargeTemplate, ProposedChecklistItem, ProposedClientContact,
    ProposedCountDisposition, ProposedDeadline, ProposedJudgment, SentenceConcurrency, USER_ROLES,
};

use crate::gui::{
    ClientDraft, CourtDetailView, CourtOutcomeDraft, DeadlineDraft, EvidenceLink, MatterDraft,
    MatterOutcomeAction, NoteDraft, SettingDraft, SheetField, Workspace,
};
use crate::{
    AcousticEventCandidateRow, AcousticReadiness, AdvocacyKind, CaptionCandidateRow,
    CaptionReadiness, CaseId, ChargePosture, DiarizationReadiness, DiarizeCandidateRow,
    DiscoveryDropPlan, EdgeKind, ElementAssessment, HardwareStatus, NodeKind, NodeRef,
    OcrReadiness, ProposedCharge, ProposedElement, ReferenceBinderEntry, SceneOcrCandidateRow,
    SpeechReadiness, SyncCandidateRow, VisualIndexCandidate, VisualReadiness,
};

use super::pdf_viewer::EmbeddedPdfViewer;
use super::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Events emitted by a modal dialog back to the root screen.
#[derive(Debug, Clone)]
pub enum ModalAction {
    /// No state transition needed.
    None,
    /// Status banner / toast feedback.
    Toast(String),
    /// Jump straight to an office matter workspace.
    OpenMatter(String),
    /// Open native file picker to add files into the media importer.
    PickDiscoveryFiles,
    /// Open native folder picker to add a folder into the media importer.
    PickDiscoveryFolder,
    /// Discovery drop finished ingesting.
    DiscoveryIngested {
        /// Case into which discovery was imported.
        case_id: CaseId,
        /// Status toast text.
        message: String,
        /// Number of background adapter jobs queued (OCR, audio, video).
        queued_jobs: usize,
    },
    /// Trigger background `TensorRT` OCR engine compilation / verification.
    StartOcrCompile,
    /// Re-probe local GPU hardware and OCR readiness.
    RefreshHardware,
    /// Wake the background intake coordinator and display a status toast.
    WakeWithToast(String),
    /// Load the demo misdemeanor docket and both discovery fixtures.
    SeedDemo,
    /// Open native folder picker for the local Reference Binder.
    PickReferenceFolder,
    /// Open native file picker to import a `gideon-charge-pack/v1` JSON pack.
    PickChargePackJson,
    /// Open New Deadline modal for one matter (spawned from a checklist item).
    OpenNewDeadline(String),
    /// Open Add Alert modal for one client (spawned from a checklist item).
    OpenAddAlert(String),
    /// Open Quick Note modal with optional `@mention` prefill text.
    OpenQuickNote {
        /// Note scope.
        scope: NoteScope,
        /// Subject identifier.
        subject_id: String,
        /// Display label.
        subject_label: String,
        /// Optional prefill text.
        prefill: String,
    },
    /// Open New Privileged Issue modal (spawned from Proof Outline or Checklist).
    OpenNewIssue {
        /// Optional title prefill.
        title_prefill: String,
    },
}

/// Modal controller owned by the root screen.
pub struct ModalHost {
    overlay: Overlay,
    active: Option<ActiveModal>,
    error: Option<String>,
    focused_once: bool,
}

#[allow(clippy::large_enum_variant, clippy::type_complexity)]
/// Substantive legal status field edited through an explicit chooser modal
/// rather than accidental single-click cycling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegalStatePickerKind {
    /// Client custody status on a matter.
    Custody,
    /// Plea offer status (with optional offer summary) on a matter.
    Offer,
    /// Overall matter posture / status.
    MatterStatus,
}

enum ActiveModal {
    SwitchUser {
        users: Vec<(String, String, String)>,
        name: TextFieldState,
        role_idx: usize,
        scroll: ScrollState,
        first_run: bool,
    },
    HardwareSetup {
        status: Box<HardwareStatus>,
        compiling: bool,
        logs: Vec<String>,
        log_scroll: ScrollState,
    },
    NewClient {
        name: TextFieldState,
        dob: TextFieldState,
        phone: TextFieldState,
        email: TextFieldState,
        address: TextFieldState,
        aliases: TextFieldState,
        notes: TextAreaState,
        duplicates: Vec<PossiblePerson>,
        confirmed_duplicates: bool,
    },
    NewMatter {
        clients: Vec<(String, String)>,
        client_idx: usize,
        caption: TextFieldState,
        court_number: TextFieldState,
        charges: TextFieldState,
        custody_idx: usize,
        offer_idx: usize,
        open_case: bool,
        client_scroll: ScrollState,
    },
    NewSetting {
        clients: Vec<(String, String)>,
        client_idx: usize,
        matters: Vec<(String, String, bool)>,
        date: TextFieldState,
        time: TextFieldState,
        type_idx: usize,
        judge: TextFieldState,
        notes: TextFieldState,
        matter_scroll: ScrollState,
    },
    NewDeadline {
        matters: Vec<(String, String)>,
        matter_idx: usize,
        what: TextFieldState,
        due: TextFieldState,
        origin_idx: usize,
        matter_scroll: ScrollState,
    },
    LogOutcome {
        appearance_id: String,
        appearance_date: String,
        client_id: String,
        client_name: String,
        /// Per-matter rows: `(matter_id, label, resolve_now, target_status_idx, manner_idx, disposition, override_note)`.
        matters: Vec<(
            String,
            String,
            bool,
            usize,
            usize,
            TextFieldState,
            TextFieldState,
        )>,
        outcome: TextFieldState,
        update_custody: bool,
        custody_idx: usize,
        update_offer: bool,
        offer_idx: usize,
        offer_summary: TextFieldState,
        contacted_today: bool,
        close_open_custody: bool,
        cancel_future_settings: bool,
        credit_granted: TextFieldState,
        appeal_election_idx: usize,
        /// Statutory post-judgment deadlines: `(enabled, description, due_date)`.
        statutory_deadlines: Vec<(bool, String, TextFieldState)>,
        note: TextAreaState,
        schedule_next: bool,
        next_date: TextFieldState,
        next_time: TextFieldState,
        next_type_idx: usize,
        next_judge: TextFieldState,
        scroll: ScrollState,
    },
    QuickNote {
        scope: NoteScope,
        subject_id: String,
        subject_label: String,
        body: TextAreaState,
    },
    DropDiscovery {
        /// When an office matter is currently visible, binds the import
        /// explicitly to `(matter_id, display_label)` so files can never land
        /// in another matter's evidence case.
        bound_matter: Option<(String, String)>,
        /// Explicit evidence case already linked to `bound_matter` (or
        /// standalone open case), if any.
        bound_case_id: Option<CaseId>,
        cases: Vec<(CaseId, String)>,
        case_idx: usize,
        new_case_name: TextFieldState,
        plan: DiscoveryDropPlan,
        production_label: TextFieldState,
        storage_mode: crate::StorageMode,
        file_scroll: ScrollState,
    },
    LegalStatePicker {
        matter_id: String,
        matter_label: String,
        kind: LegalStatePickerKind,
        selected_idx: usize,
        summary: TextFieldState,
    },
    LinkEvidence {
        content_id: String,
        passage_preview: String,
        propositions: Vec<(String, String)>,
        selected_prop: Option<usize>,
        new_proposition: TextFieldState,
        relation_idx: usize,
        rationale: Box<TextAreaState>,
        prop_scroll: ScrollState,
    },
    NewCharge {
        templates: Vec<ChargeTemplateView>,
        selected_template: Option<usize>,
        template_notice: Option<String>,
        label: TextFieldState,
        citation: TextFieldState,
        grade: TextFieldState,
        posture_idx: usize,
        elements: TextAreaState,
        save_as_template: bool,
        tpl_jurisdiction: TextFieldState,
        tpl_pattern_ref: TextFieldState,
        scroll: ScrollState,
    },
    NewPropositionForElement {
        element_id: String,
        element_label: String,
        text: TextFieldState,
        assessment_idx: usize,
        notes: TextFieldState,
    },
    RecordJudgment {
        matter_id: String,
        matter_label: String,
        client_id: String,
        entered_on: TextFieldState,
        status_idx: usize,
        /// Per-count rows: `(evidence_charge_id, label, original_statute, amended_statute, amended_grade, manner_idx, sentence_terms)`.
        counts: Vec<(
            Option<String>,
            TextFieldState,
            TextFieldState,
            TextFieldState,
            TextFieldState,
            usize,
            TextFieldState,
        )>,
        incarceration_imposed: TextFieldState,
        incarceration_suspended: TextFieldState,
        supervision_term: TextFieldState,
        fines_and_costs: TextFieldState,
        restitution: TextFieldState,
        calculated_credit_days: u32,
        credit_granted: TextFieldState,
        close_open_custody: bool,
        cancel_future_settings: bool,
        appeal_election_idx: usize,
        statutory_deadlines: Vec<(bool, String, TextFieldState)>,
        open_appeal_matter: bool,
        appellate_court_number: TextFieldState,
        scroll: ScrollState,
    },
    CrossChapters {
        witness_entity_id: String,
        witness_name: String,
        new_title: TextFieldState,
        new_goal: TextFieldState,
        selected_chapter_id: Option<String>,
        new_line_statement: TextFieldState,
        new_line_tactic: TextFieldState,
        /// Anchor options: `(Option<content_id>, short label)`.
        anchor_options: Vec<(Option<String>, String)>,
        anchor_idx: usize,
        scroll: ScrollState,
    },
    MatterChecklist {
        matter_id: String,
        matter_label: String,
        client_id: String,
        has_evidence_case: bool,
        stage_templates: Vec<ChecklistStageTemplateView>,
        stage_idx: usize,
        custom_label: TextFieldState,
        scroll: ScrollState,
    },
    MentionTriage {
        /// 0=All, 1=@investigator, 2=@socialwork, 3=@immigration, 4=@supervisor
        tag_idx: usize,
        active_only: bool,
        scroll: ScrollState,
    },
    ReferenceBinder {
        folder: Option<std::path::PathBuf>,
        entries: Vec<ReferenceBinderEntry>,
        filter: TextFieldState,
        selected_idx: Option<usize>,
        viewer: Box<EmbeddedPdfViewer>,
        list_scroll: ScrollState,
    },
    NewIssue {
        kind_idx: usize,
        title: TextFieldState,
        body: TextAreaState,
    },
    AddContact {
        client_id: String,
        client_name: String,
        kind_idx: usize,
        value: TextFieldState,
        label: TextFieldState,
    },
    ReviseNote {
        note_id: String,
        body: TextAreaState,
    },
    /// One field of the client sheet, edited in place.
    EditField {
        target: SheetField,
        line: TextFieldState,
        prose: TextAreaState,
    },
    /// A new alert on a client, typed or picked.
    AddAlert {
        client_id: String,
        text: TextFieldState,
    },
    /// A custody period: a new one, or the release date of the open one.
    CustodyPeriod {
        matter_id: String,
        /// `(period id, first day held)` when the matter has a period still open.
        open_period: Option<(String, String)>,
        began: TextFieldState,
        ended: TextFieldState,
    },
    DeepAnalysis {
        /// `(Option<production_id>, label)` filter options (`None` = All productions).
        productions: Vec<(Option<String>, String)>,
        production_idx: usize,
        /// `(candidate, selected)` rows for the active production filter (Audio Sync).
        candidates: Vec<(SyncCandidateRow, bool)>,
        /// Video still indexing status rows for the active production filter (Visual Finder).
        visual_candidates: Vec<VisualIndexCandidate>,
        /// Readiness of the local visual finder pack.
        visual_readiness: VisualReadiness,
        /// Transcribed audio/video diarization status rows for the active production filter.
        diarize_candidates: Vec<DiarizeCandidateRow>,
        /// Readiness of the local anonymous speaker diarization pack.
        diarization_readiness: DiarizationReadiness,
        /// Full-frame scene-text OCR status rows (`turbo-ocr`).
        scene_ocr_candidates: Vec<SceneOcrCandidateRow>,
        /// Readiness of the local GPU OCR pack (used for scene-text OCR).
        ocr_readiness: OcrReadiness,
        /// Non-speech acoustic event tagging status rows (`acoustic-events`).
        acoustic_candidates: Vec<AcousticEventCandidateRow>,
        /// Readiness of the local acoustic event pack.
        acoustic_readiness: AcousticReadiness,
        /// Bounded VLM scene skim status rows (`vlm-scene`).
        caption_candidates: Vec<CaptionCandidateRow>,
        /// Readiness of the local VLM scene skim pack.
        caption_readiness: CaptionReadiness,
        scroll: ScrollState,
    },
    /// Background discovery intake batches, per-item state, and receipts.
    IntakeQueue {
        batches: Vec<crate::IntakeBatchSummary>,
        selected: usize,
        items: Vec<crate::IntakeBatchItemRecord>,
        items_batch_id: String,
        receipt: Option<crate::ProductionReceipt>,
        receipt_production: Option<String>,
        batch_scroll: ScrollState,
        item_scroll: ScrollState,
    },
}

const LINK_RELATIONS: [(&str, EdgeKind); 5] = [
    ("Supports", EdgeKind::Supports),
    ("Contradicts", EdgeKind::Contradicts),
    ("Qualifies", EdgeKind::Qualifies),
    ("Impeaches", EdgeKind::Impeaches),
    ("Consistent with", EdgeKind::ConsistentWith),
];

const ADVOCACY_KINDS: [(&str, AdvocacyKind); 5] = [
    ("Legal Issue", AdvocacyKind::LegalIssue),
    ("Defense Theory", AdvocacyKind::DefenseTheory),
    ("Cross-Exam", AdvocacyKind::CrossExaminationPoint),
    ("Investigation", AdvocacyKind::InvestigationTask),
    ("Mitigation", AdvocacyKind::MitigationTheme),
];

const CHARGE_POSTURES: [(&str, ChargePosture); 4] = [
    ("Charged", ChargePosture::Charged),
    ("Lesser Candidate", ChargePosture::LesserCandidate),
    ("Alternative", ChargePosture::Alternative),
    ("Dismissed", ChargePosture::Dismissed),
];

const RESOLUTION_STATUSES: [(&str, MatterStatus); 5] = [
    ("Closed", MatterStatus::Closed),
    ("Diversion", MatterStatus::DiversionSupervision),
    ("Post-Conv.", MatterStatus::PostConviction),
    ("On Appeal", MatterStatus::OnAppeal),
    ("Withdrawn", MatterStatus::Withdrawn),
];

const APPEAL_ELECTIONS: [(&str, Option<AppealClientElection>); 4] = [
    ("None", None),
    ("Requested", Some(AppealClientElection::RequestedAppeal)),
    ("Declined", Some(AppealClientElection::DeclinedInWriting)),
    ("Undecided", Some(AppealClientElection::Undecided)),
];

const CONTACT_KINDS: [(&str, office_core::ContactKind); 4] = [
    ("Phone", office_core::ContactKind::Phone),
    ("Email", office_core::ContactKind::Email),
    ("Address", office_core::ContactKind::Address),
    ("Emergency", office_core::ContactKind::Emergency),
];

impl ModalHost {
    /// Creates a closed modal host.
    pub fn new() -> Self {
        Self {
            overlay: Overlay::new(),
            active: None,
            error: None,
            focused_once: false,
        }
    }

    /// Whether any modal overlay is currently open.
    pub fn is_open(&self) -> bool {
        self.overlay.is_open() && self.active.is_some()
    }

    /// Closes the current modal.
    pub fn close(&mut self) {
        self.overlay.close();
        self.active = None;
        self.error = None;
        self.focused_once = false;
    }

    /// Claims input before the background screen draws.
    pub fn handle_input(&mut self, input: &mut Input, bounds: Rect, scale: Scale) {
        self.overlay.handle_input(input, bounds, scale);
    }

    /// Opens the Acting User switcher.
    pub fn open_switch_user(&mut self, workspace: &Workspace) {
        self.open_user_prompt(workspace, false);
    }

    /// Opens the minimal first-run Name & Role prompt on a fresh database.
    pub fn open_first_run_welcome(&mut self, workspace: &Workspace) {
        self.open_user_prompt(workspace, true);
    }

    fn open_user_prompt(&mut self, workspace: &Workspace, first_run: bool) {
        let users = workspace.office_users().unwrap_or_default();
        let current_name = workspace
            .acting_user()
            .map(|u| u.display_name.clone())
            .unwrap_or_default();
        self.active = Some(ActiveModal::SwitchUser {
            users,
            name: TextFieldState::with_text(current_name),
            role_idx: 0,
            scroll: ScrollState::default(),
            first_run,
        });
        self.error = None;
        self.focused_once = false;
        self.overlay
            .open_dialog((560, if first_run { 290 } else { 390 }));
    }

    /// Opens the `Tools -> Setup & Hardware` dialog for GPU OCR status and compilation.
    pub fn open_hardware_setup(
        &mut self,
        status: HardwareStatus,
        compiling: bool,
        logs: Vec<String>,
    ) {
        self.active = Some(ActiveModal::HardwareSetup {
            status: Box::new(status),
            compiling,
            logs,
            log_scroll: ScrollState::default(),
        });
        self.error = None;
        self.focused_once = false;
        self.overlay.open_dialog((620, 470));
    }

    /// Updates live state inside an already-open `HardwareSetup` modal.
    pub fn sync_hardware_setup(
        &mut self,
        new_status: &HardwareStatus,
        is_compiling: bool,
        new_logs: &[String],
    ) {
        if let Some(ActiveModal::HardwareSetup {
            status,
            compiling,
            logs,
            ..
        }) = self.active.as_mut()
        {
            **status = new_status.clone();
            *compiling = is_compiling;
            if logs.len() != new_logs.len() {
                logs.clear();
                logs.extend(new_logs.iter().cloned());
            }
        }
    }

    /// Opens New Client dialog.
    pub fn open_new_client(&mut self) {
        self.active = Some(ActiveModal::NewClient {
            name: TextFieldState::new(),
            dob: TextFieldState::new(),
            phone: TextFieldState::new(),
            email: TextFieldState::new(),
            address: TextFieldState::new(),
            aliases: TextFieldState::new(),
            notes: TextAreaState::new(),
            duplicates: Vec::new(),
            confirmed_duplicates: false,
        });
        self.error = None;
        self.overlay.open_dialog((540, 520));
    }

    /// Opens New Matter dialog.
    pub fn open_new_matter(&mut self, workspace: &Workspace) {
        let clients = workspace.office_clients().unwrap_or_default();
        self.active = Some(ActiveModal::NewMatter {
            clients,
            client_idx: 0,
            caption: TextFieldState::new(),
            court_number: TextFieldState::new(),
            charges: TextFieldState::new(),
            custody_idx: 1, // Out
            offer_idx: 0,   // None
            open_case: true,
            client_scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((540, 510));
    }

    /// Opens New Court Setting dialog.
    pub fn open_new_setting(&mut self, workspace: &Workspace) {
        let clients = workspace.office_clients().unwrap_or_default();
        let matters = clients
            .first()
            .map(|(id, _)| {
                workspace
                    .office_matters_of_client(id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(mid, label)| (mid, label, true))
                    .collect()
            })
            .unwrap_or_default();
        let date = workspace.docket_date().to_owned();
        self.active = Some(ActiveModal::NewSetting {
            clients,
            client_idx: 0,
            matters,
            date: TextFieldState::with_text(date),
            time: TextFieldState::with_text("09:00"),
            type_idx: 1, // Pretrial
            judge: TextFieldState::new(),
            notes: TextFieldState::new(),
            matter_scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((560, 530));
    }

    /// Opens New Deadline dialog (optionally preselected to `matter_id`).
    pub fn open_new_deadline(&mut self, workspace: &Workspace, preselect_matter: Option<&str>) {
        let matters = workspace.office_matters().unwrap_or_default();
        let matter_idx = preselect_matter
            .and_then(|target| matters.iter().position(|(id, _)| id == target))
            .unwrap_or(0);
        let due = workspace.docket_date().to_owned();
        self.active = Some(ActiveModal::NewDeadline {
            matters,
            matter_idx,
            what: TextFieldState::new(),
            due: TextFieldState::with_text(due),
            origin_idx: 1, // CourtOrdered
            matter_scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((520, 400));
    }

    /// Opens the courtroom Outcome & Continue / Resolve dialog for a docket setting.
    pub fn open_log_outcome(&mut self, detail: &CourtDetailView) {
        let matters = detail
            .matters
            .iter()
            .map(|m| {
                let label = m.matter.court_number.as_deref().map_or_else(
                    || m.matter.caption.clone(),
                    |num| format!("{num} — {}", m.matter.caption),
                );
                (
                    m.matter.id.clone(),
                    label,
                    false,
                    0usize,
                    3usize, // default PleaGuilty when resolved
                    TextFieldState::new(),
                    TextFieldState::new(),
                )
            })
            .collect::<Vec<_>>();
        let custody_idx = detail
            .matters
            .first()
            .and_then(|m| {
                CustodyState::ALL
                    .iter()
                    .position(|c| c.as_str() == m.matter.custody_state)
            })
            .unwrap_or(0);
        let offer_idx = detail
            .matters
            .first()
            .and_then(|m| {
                OfferState::ALL
                    .iter()
                    .position(|o| o.as_str() == m.matter.offer_state)
            })
            .unwrap_or(0);
        let offer_summary = detail
            .matters
            .first()
            .and_then(|m| m.matter.offer_summary.clone())
            .unwrap_or_default();
        let next_date = office_core::CivilDate::parse(&detail.date)
            .map_or_else(|| detail.date.clone(), |d| d.add_weeks(2).to_text());
        let statutory_deadlines = Workspace::statutory_post_judgment_deadlines(&detail.date)
            .into_iter()
            .enumerate()
            .map(|(i, (desc, due))| (i < 2, desc, TextFieldState::with_text(due)))
            .collect();

        self.active = Some(ActiveModal::LogOutcome {
            appearance_id: detail.appearance_id.clone(),
            appearance_date: detail.date.clone(),
            client_id: detail.client.id.clone(),
            client_name: detail.client.display_name.clone(),
            matters,
            outcome: TextFieldState::with_text(detail.outcome.as_deref().unwrap_or("")),
            update_custody: false,
            custody_idx,
            update_offer: false,
            offer_idx,
            offer_summary: TextFieldState::with_text(offer_summary),
            contacted_today: true,
            close_open_custody: true,
            cancel_future_settings: true,
            credit_granted: TextFieldState::new(),
            appeal_election_idx: 0,
            statutory_deadlines,
            note: TextAreaState::new(),
            schedule_next: true,
            next_date: TextFieldState::with_text(next_date),
            next_time: TextFieldState::with_text(detail.time.as_deref().unwrap_or("09:00")),
            next_type_idx: 2, // Pretrial in AppearanceType::ALL
            next_judge: TextFieldState::with_text(detail.judge.as_deref().unwrap_or("")),
            scroll: ScrollState::new(),
        });
        self.error = None;
        self.overlay.open_dialog((680, 620));
    }

    /// Opens Quick Note modal pre-bound to a client, matter, or setting.
    pub fn open_quick_note(&mut self, scope: NoteScope, subject_id: String, subject_label: String) {
        self.active = Some(ActiveModal::QuickNote {
            scope,
            subject_id,
            subject_label,
            body: TextAreaState::new(),
        });
        self.error = None;
        self.overlay.open_dialog((520, 340));
    }

    /// Opens an explicit selection dialog for a substantive legal status
    /// (`CustodyState`, `OfferState`, or `MatterStatus`) so an accidental click
    /// can never silently mutate a legal record.
    pub fn open_legal_state_picker(
        &mut self,
        matter_id: String,
        matter_label: String,
        kind: LegalStatePickerKind,
        current_value: &str,
        current_summary: Option<&str>,
    ) {
        let selected_idx = match kind {
            LegalStatePickerKind::Custody => CustodyState::ALL
                .iter()
                .position(|c| c.as_str() == current_value)
                .unwrap_or(0),
            LegalStatePickerKind::Offer => OfferState::ALL
                .iter()
                .position(|o| o.as_str() == current_value)
                .unwrap_or(0),
            LegalStatePickerKind::MatterStatus => MatterStatus::ALL
                .iter()
                .position(|s| s.as_str() == current_value)
                .unwrap_or(0),
        };
        self.active = Some(ActiveModal::LegalStatePicker {
            matter_id,
            matter_label,
            kind,
            selected_idx,
            summary: TextFieldState::with_text(current_summary.unwrap_or_default()),
        });
        self.error = None;
        self.focused_once = false;
        let h = match kind {
            LegalStatePickerKind::MatterStatus => 390,
            LegalStatePickerKind::Offer => 380,
            LegalStatePickerKind::Custody => 320,
        };
        self.overlay.open_dialog((440, h));
    }

    /// Opens the Media / Discovery Importer modal (optionally pre-populated
    /// with dropped or picked files), explicitly bound to the visible
    /// [`crate::gui::CaseContext`] when a matter or case is open.
    pub fn open_import_media(&mut self, workspace: &Workspace, plan: Option<DiscoveryDropPlan>) {
        let cases = workspace.cases().to_vec();
        let active_ctx = workspace.active_context().cloned();
        let bound_matter = active_ctx
            .as_ref()
            .and_then(|ctx| ctx.matter_id.clone().map(|mid| (mid, ctx.label.clone())));
        let bound_case_id = active_ctx
            .as_ref()
            .and_then(|ctx| ctx.evidence_case_id.clone());
        let active_id = bound_case_id
            .clone()
            .or_else(|| workspace.active_case().map(|(id, _)| id.clone()));
        let case_idx = active_id
            .as_ref()
            .and_then(|aid| cases.iter().position(|(id, _)| id == aid))
            .unwrap_or(0);
        let plan = plan.unwrap_or(DiscoveryDropPlan {
            suggested_production_label: "Initial Discovery".to_owned(),
            files: Vec::new(),
            skipped: Vec::new(),
        });
        let label = plan.suggested_production_label.clone();
        self.active = Some(ActiveModal::DropDiscovery {
            bound_matter,
            bound_case_id,
            cases,
            case_idx,
            new_case_name: TextFieldState::with_text(if label.is_empty() {
                "New Case".to_owned()
            } else {
                label.clone()
            }),
            plan,
            production_label: TextFieldState::with_text(label),
            storage_mode: crate::StorageMode::Copy,
            file_scroll: ScrollState::default(),
        });
        self.error = None;
        self.focused_once = false;
        self.overlay.open_dialog((620, 490));
    }

    /// Merges newly picked or dropped files into an already-open Import Media
    /// modal, returning `true` if the modal absorbed them.
    pub fn append_import_plan(&mut self, incoming: DiscoveryDropPlan) -> bool {
        let Some(ActiveModal::DropDiscovery {
            plan,
            production_label,
            ..
        }) = self.active.as_mut()
        else {
            return false;
        };
        if plan.files.is_empty() && !incoming.suggested_production_label.is_empty() {
            production_label.set_text(incoming.suggested_production_label.clone());
            plan.suggested_production_label = incoming.suggested_production_label;
        }
        for file in incoming.files {
            if !plan.files.iter().any(|f| f.path == file.path) {
                plan.files.push(file);
            }
        }
        for skip in incoming.skipped {
            if !plan.skipped.contains(&skip) {
                plan.skipped.push(skip);
            }
        }
        self.error = None;
        true
    }

    /// Opens typed Link Evidence modal for one passage.
    pub fn open_link_evidence(
        &mut self,
        workspace: &Workspace,
        content_id: String,
        passage_preview: String,
    ) {
        let propositions = workspace.case_propositions().unwrap_or_default();
        let selected_prop = (!propositions.is_empty()).then_some(0);
        self.active = Some(ActiveModal::LinkEvidence {
            content_id,
            passage_preview,
            propositions,
            selected_prop,
            new_proposition: TextFieldState::new(),
            relation_idx: 0,
            rationale: Box::new(TextAreaState::new()),
            prop_scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((580, 490));
    }

    /// Opens typed Add Charge & Elements dialog with Office Charge Template picker.
    pub fn open_new_charge(&mut self, workspace: &Workspace) {
        let templates = workspace.list_charge_templates(None).unwrap_or_default();
        self.active = Some(ActiveModal::NewCharge {
            templates,
            selected_template: None,
            template_notice: None,
            label: TextFieldState::new(),
            citation: TextFieldState::new(),
            grade: TextFieldState::new(),
            posture_idx: 0,
            elements: TextAreaState::new(),
            save_as_template: false,
            tpl_jurisdiction: TextFieldState::with_text("LOCAL".to_owned()),
            tpl_pattern_ref: TextFieldState::new(),
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((640, 560));
    }

    /// Opens Quick Note modal with optional initial body text (for `@mention` spawns).
    pub fn open_quick_note_prefilled(
        &mut self,
        scope: NoteScope,
        subject_id: String,
        subject_label: String,
        prefill: String,
    ) {
        self.active = Some(ActiveModal::QuickNote {
            scope,
            subject_id,
            subject_label,
            body: TextAreaState::with_text(prefill),
        });
        self.error = None;
        self.overlay.open_dialog((520, 340));
    }

    /// Opens in-place `+ Proposition` modal mapped directly to one element in Proof Outline.
    pub fn open_new_proposition_for_element(&mut self, element_id: String, element_label: String) {
        self.active = Some(ActiveModal::NewPropositionForElement {
            element_id,
            element_label,
            text: TextFieldState::new(),
            assessment_idx: 0,
            notes: TextFieldState::new(),
        });
        self.error = None;
        self.overlay.open_dialog((560, 320));
    }

    /// Opens dedicated count-by-count `RecordJudgment` modal auto-seeded from linked
    /// `evidence.sqlite` charges (with live calculated custody credit sanity check).
    pub fn open_record_judgment(&mut self, workspace: &Workspace, matter_id: &str) {
        let Ok(profile) = workspace.office_matter_profile(matter_id) else {
            return;
        };
        let today = workspace
            .office_today()
            .unwrap_or_else(|_| theme::today_date());
        let mut counts = Vec::new();
        if profile.evidence_case_id.is_some()
            && let Ok(outline) = workspace.proof_outline(crate::ExportAudience::Disclosable)
        {
            for ch in outline.active_charges {
                counts.push((
                    Some(ch.charge_id),
                    TextFieldState::with_text(ch.label),
                    TextFieldState::with_text(ch.citation.unwrap_or_default()),
                    TextFieldState::new(),
                    TextFieldState::with_text(ch.grade.unwrap_or_default()),
                    3usize, // Guilty Plea default
                    TextFieldState::new(),
                ));
            }
        }
        if counts.is_empty() {
            let label = profile
                .charge_summary
                .clone()
                .unwrap_or_else(|| profile.caption.clone());
            counts.push((
                None,
                TextFieldState::with_text(label),
                TextFieldState::new(),
                TextFieldState::new(),
                TextFieldState::new(),
                3usize,
                TextFieldState::new(),
            ));
        }
        let statutory_deadlines = Workspace::statutory_post_judgment_deadlines(&today)
            .into_iter()
            .map(|(desc, due)| (false, desc, TextFieldState::with_text(due)))
            .collect();
        let matter_label = profile.court_number.as_deref().map_or_else(
            || profile.caption.clone(),
            |num| format!("{num} — {}", profile.caption),
        );
        let calculated_credit_days = profile.credit_days;
        let close_open_custody = profile.custody_periods.iter().any(|p| p.ended_on.is_none());
        self.active = Some(ActiveModal::RecordJudgment {
            matter_id: profile.id,
            matter_label,
            client_id: profile.client_id,
            entered_on: TextFieldState::with_text(today),
            status_idx: 0,
            counts,
            incarceration_imposed: TextFieldState::new(),
            incarceration_suspended: TextFieldState::new(),
            supervision_term: TextFieldState::new(),
            fines_and_costs: TextFieldState::new(),
            restitution: TextFieldState::new(),
            calculated_credit_days,
            credit_granted: TextFieldState::new(),
            close_open_custody,
            cancel_future_settings: true,
            appeal_election_idx: 0,
            statutory_deadlines,
            open_appeal_matter: false,
            appellate_court_number: TextFieldState::new(),
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((780, 640));
    }

    /// Opens the privileged Pozner & Dodd § 10.08 Cross-Examination Chapter Builder.
    pub fn open_cross_chapters(
        &mut self,
        workspace: &Workspace,
        witness_entity_id: String,
        witness_name: String,
    ) {
        let mut anchor_options: Vec<(Option<String>, String)> = vec![(
            None,
            "Framing / setup question (no pinned source)".to_owned(),
        )];
        if let Ok(sheet) =
            workspace.witness_impeachment_sheet(&witness_entity_id, crate::ExportAudience::WorkFile)
        {
            for row in sheet.rows {
                anchor_options.push((
                    Some(row.statement_id),
                    format!(
                        "{} @ {} — {}",
                        row.source,
                        row.locator,
                        theme::truncate_chars(&row.text, 44)
                    ),
                ));
            }
        }
        let selected_chapter_id = workspace
            .cross_examination_plan(&witness_entity_id)
            .ok()
            .and_then(|p| p.chapters.first().map(|c| c.id.clone()));
        self.active = Some(ActiveModal::CrossChapters {
            witness_entity_id,
            witness_name,
            new_title: TextFieldState::new(),
            new_goal: TextFieldState::new(),
            selected_chapter_id,
            new_line_statement: TextFieldState::new(),
            new_line_tactic: TextFieldState::new(),
            anchor_options,
            anchor_idx: 0,
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((780, 600));
    }

    /// Opens Amsterdam / NLADA non-blocking procedural stage checklists for one matter.
    pub fn open_matter_checklist(
        &mut self,
        workspace: &mut Workspace,
        matter_id: String,
        matter_label: String,
        client_id: String,
        has_evidence_case: bool,
    ) {
        let _ = workspace.ensure_default_checklist_templates();
        let stage_templates = workspace.list_checklist_templates().unwrap_or_default();
        self.active = Some(ActiveModal::MatterChecklist {
            matter_id,
            matter_label,
            client_id,
            has_evidence_case,
            stage_templates,
            stage_idx: 0,
            custom_label: TextFieldState::new(),
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((760, 580));
    }

    /// Opens the holistic `@Mention` Triage queue across the office.
    pub fn open_mention_triage(&mut self) {
        self.active = Some(ActiveModal::MentionTriage {
            tag_idx: 0,
            active_only: true,
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((760, 560));
    }

    /// Opens the background discovery intake queue: batch state, per-item
    /// errors, pause/resume/cancel/retry, and permanent production receipts.
    pub fn open_intake_queue(&mut self, workspace: &Workspace) {
        let batches = workspace.intake_batches().unwrap_or_default();
        let (items, items_batch_id) = batches.first().map_or_else(
            || (Vec::new(), String::new()),
            |batch| {
                (
                    workspace.intake_batch_items(&batch.id).unwrap_or_default(),
                    batch.id.clone(),
                )
            },
        );
        self.active = Some(ActiveModal::IntakeQueue {
            batches,
            selected: 0,
            items,
            items_batch_id,
            receipt: None,
            receipt_production: None,
            batch_scroll: ScrollState::default(),
            item_scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((880, 620));
    }

    /// Opens the workstation-local Reference Binder PDF drawer (powered by `exprim`).
    pub fn open_reference_binder(
        &mut self,
        workspace: &Workspace,
        waker: Option<liminalkit::windowing::Waker>,
    ) {
        let folder = workspace.reference_binder_dir();
        let entries = workspace.reference_binder_pdfs();
        let viewer = Box::new(EmbeddedPdfViewer::new());
        if let Some(w) = waker {
            viewer.attach_waker(w);
        }
        self.active = Some(ActiveModal::ReferenceBinder {
            folder,
            entries,
            filter: TextFieldState::new(),
            selected_idx: None,
            viewer,
            list_scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((920, 660));
    }

    /// Refreshes the open Reference Binder modal after the user picks a new folder.
    pub fn refresh_reference_binder(&mut self, workspace: &Workspace) {
        if let Some(ActiveModal::ReferenceBinder {
            folder,
            entries,
            selected_idx,
            viewer,
            ..
        }) = self.active.as_mut()
        {
            *folder = workspace.reference_binder_dir();
            *entries = workspace.reference_binder_pdfs();
            *selected_idx = None;
            viewer.clear();
        }
    }

    /// Opens typed Add Privileged Issue dialog, with optional title prefill.
    pub fn open_new_issue(&mut self) {
        self.open_new_issue_prefilled(String::new());
    }

    /// Opens typed Add Privileged Issue dialog prefilled with a title.
    pub fn open_new_issue_prefilled(&mut self, title_prefill: String) {
        self.active = Some(ActiveModal::NewIssue {
            kind_idx: 0,
            title: TextFieldState::with_text(title_prefill),
            body: TextAreaState::new(),
        });
        self.error = None;
        self.overlay.open_dialog((540, 400));
    }

    /// Opens Add Client Contact dialog.
    pub fn open_add_contact(&mut self, client_id: String, client_name: String) {
        self.active = Some(ActiveModal::AddContact {
            client_id,
            client_name,
            kind_idx: 0,
            value: TextFieldState::new(),
            label: TextFieldState::new(),
        });
        self.error = None;
        self.overlay.open_dialog((460, 290));
    }

    /// Opens Revise Office Note dialog (append-only revision).
    pub fn open_revise_note(&mut self, note_id: String, current_body: String) {
        self.active = Some(ActiveModal::ReviseNote {
            note_id,
            body: TextAreaState::with_text(current_body),
        });
        self.error = None;
        self.overlay.open_dialog((520, 340));
    }

    /// Opens the in-place editor for one field of the client sheet.
    ///
    /// Prose fields get a text area and everything else a single line, so the
    /// common edit — a bond, a location — is type, Enter, done.
    pub fn open_edit_field(&mut self, target: SheetField, current: String) {
        let size = if target.is_prose() {
            (560, 320)
        } else {
            (520, 170)
        };
        self.active = Some(ActiveModal::EditField {
            target,
            line: TextFieldState::with_text(current.clone()),
            prose: TextAreaState::with_text(current),
        });
        self.error = None;
        self.focused_once = false;
        self.overlay.open_dialog(size);
    }

    /// Opens the Add Alert dialog for a client.
    pub fn open_add_alert(&mut self, client_id: String) {
        self.active = Some(ActiveModal::AddAlert {
            client_id,
            text: TextFieldState::new(),
        });
        self.error = None;
        self.focused_once = false;
        self.overlay.open_dialog((520, 250));
    }

    /// Opens the custody-period dialog for a matter.
    ///
    /// With a period still open it asks only for the release date; otherwise
    /// it records a new period, whose end may be left blank while the client
    /// is still held.
    pub fn open_custody_period(
        &mut self,
        matter_id: String,
        open_period: Option<(String, String)>,
    ) {
        let began = if open_period.is_some() {
            String::new()
        } else {
            theme::today_date()
        };
        self.active = Some(ActiveModal::CustodyPeriod {
            matter_id,
            open_period,
            began: TextFieldState::with_text(began),
            ended: TextFieldState::new(),
        });
        self.error = None;
        self.focused_once = false;
        self.overlay.open_dialog((460, 230));
    }

    /// Opens the modular Deep Analysis / Overnight modal for the active case.
    pub fn open_deep_analysis(&mut self, workspace: &Workspace) {
        let mut productions = vec![(None, "All productions".to_owned())];
        if let Ok(summaries) = workspace.production_summaries() {
            for summary in summaries {
                productions.push((Some(summary.production_id), summary.label));
            }
        }
        let candidates = workspace
            .sync_candidates(None)
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row, true))
            .collect();
        let visual_candidates = workspace.visual_index_candidates(None).unwrap_or_default();
        let diarize_candidates = workspace.diarize_candidates(None).unwrap_or_default();
        let scene_ocr_candidates = workspace.scene_ocr_candidates(None).unwrap_or_default();
        let acoustic_candidates = workspace
            .acoustic_event_candidates(None)
            .unwrap_or_default();
        let caption_candidates = workspace.caption_candidates(None).unwrap_or_default();
        let hw = workspace.hardware_status();
        self.active = Some(ActiveModal::DeepAnalysis {
            productions,
            production_idx: 0,
            candidates,
            visual_candidates,
            visual_readiness: hw.visual_readiness,
            diarize_candidates,
            diarization_readiness: hw.diarization_readiness,
            scene_ocr_candidates,
            ocr_readiness: hw.readiness,
            acoustic_candidates,
            acoustic_readiness: hw.acoustic_readiness,
            caption_candidates,
            caption_readiness: hw.caption_readiness,
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.focused_once = false;
        self.overlay.open_dialog((700, 720));
    }

    /// Draws the active modal overlay (if any) and executes submitted actions.
    pub fn draw(
        &mut self,
        ui: &mut Ui<'_>,
        bounds: Rect,
        workspace: &mut Workspace,
    ) -> ModalAction {
        if !self.is_open() {
            return ModalAction::None;
        }
        let title = match self.active.as_ref() {
            Some(ActiveModal::SwitchUser {
                first_run: true, ..
            }) => "Welcome to Gideon",
            Some(ActiveModal::SwitchUser {
                first_run: false, ..
            }) => "Acting As",
            Some(ActiveModal::HardwareSetup { .. }) => "Setup & Hardware",
            Some(ActiveModal::NewClient { .. }) => "New Client",
            Some(ActiveModal::NewMatter { .. }) => "New Matter",
            Some(ActiveModal::NewSetting { .. }) => "New Setting",
            Some(ActiveModal::NewDeadline { .. }) => "New Deadline",
            Some(ActiveModal::LogOutcome { .. }) => "Log Outcome",
            Some(ActiveModal::QuickNote { .. }) => "Note",
            Some(ActiveModal::DropDiscovery { .. }) => "Import Media & Discovery",
            Some(ActiveModal::LegalStatePicker { kind, .. }) => match kind {
                LegalStatePickerKind::Custody => "Update Custody Status",
                LegalStatePickerKind::Offer => "Update Plea Offer Status",
                LegalStatePickerKind::MatterStatus => "Update Case Status",
            },
            Some(ActiveModal::LinkEvidence { .. }) => "Link Evidence",
            Some(ActiveModal::NewCharge { .. }) => "Add Charge & Office Templates",
            Some(ActiveModal::NewPropositionForElement { .. }) => "Add Proposition to Element",
            Some(ActiveModal::RecordJudgment { .. }) => "Record Judgment & Count Dispositions",
            Some(ActiveModal::CrossChapters { witness_name, .. }) => {
                // Static fallback title; witness name is rendered in header inside modal.
                let _ = witness_name;
                "Cross-Examination Chapters (Privileged)"
            }
            Some(ActiveModal::MatterChecklist { .. }) => "Defense Procedural Checklists",
            Some(ActiveModal::MentionTriage { .. }) => "Office @Mention Triage",
            Some(ActiveModal::ReferenceBinder { .. }) => "Local Reference Binder (PDF)",
            Some(ActiveModal::NewIssue { .. }) => "Privileged Issue",
            Some(ActiveModal::AddContact { .. }) => "Add Contact",
            Some(ActiveModal::ReviseNote { .. }) => "Revise Note",
            Some(ActiveModal::EditField { target, .. }) => target.label(),
            Some(ActiveModal::AddAlert { .. }) => "Add Alert",
            Some(ActiveModal::CustodyPeriod {
                open_period: Some(_),
                ..
            }) => "Release Date",
            Some(ActiveModal::CustodyPeriod { .. }) => "Custody Period",
            Some(ActiveModal::DeepAnalysis { .. }) => "Deep Analysis & Overnight Passes",
            Some(ActiveModal::IntakeQueue { .. }) => "Discovery Intake Queue & Receipts",
            None => "",
        };

        let mut close_now = false;
        let mut action = ModalAction::None;
        let mut error_out = self.error.clone();
        let mut focus_first = !self.focused_once;
        self.focused_once = true;
        let active = self.active.as_mut();

        let outcome = self.overlay.draw(ui, bounds, title, |ui, inner, _focus| {
            let Some(modal) = active else { return };
            let primary = theme::primary_button();
            let neutral = theme::neutral_button();
            let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
            let body_style = ui.text_style(TextStyle::new(UI_FONT, 13.0));
            let gap = ui.px(8);
            let mut claim_initial_focus = |ui: &mut Ui<'_>, rect: Rect| {
                if focus_first {
                    focus_first = false;
                    ui.input.focus_at(rect.x + 2, rect.y + 2);
                }
            };

            match modal {
                ActiveModal::SwitchUser {
                    users,
                    name,
                    role_idx,
                    scroll,
                    first_run,
                } => {
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::FILL,
                            Length::Px(ui.px(28)),
                            Length::Px(ui.px(18)),
                            Length::Px(ui.px(66)),
                            Length::Px(ui.px(32)),
                        ],
                    );
                    if *first_run && users.is_empty() {
                        ui.desktop_label(
                            rows[0],
                            "Enter your name and role so notes, reviews, and findings are attributed to you.",
                            palette::MUTED,
                            Align::Left,
                        );
                    } else {
                        let heights = vec![ui.px(26); users.len()];
                        let mut picked_user = None;
                        ui.scroll_list(scroll, rows[0], &heights, |ui, i, rect| {
                            if ui.input.hovering(rect) {
                                ui.painter.fill_rect(rect, palette::HOVER);
                            }
                            if ui.input.take_click(rect) {
                                picked_user = Some(i);
                            }
                            let (_, uname, urole) = &users[i];
                            ui.desktop_label(
                                rect.inset(ui.px(4)),
                                &format!("{uname}  ({})", theme::pretty_enum(urole)),
                                palette::INK,
                                Align::Left,
                            );
                        });
                        if let Some(i) = picked_user {
                            name.set_text(&users[i].1);
                            if let Some(pos) = USER_ROLES.iter().position(|r| *r == users[i].2) {
                                *role_idx = pos;
                            }
                        }
                    }
                    let enter_pressed = ui.input.keys().contains(&KeyInput::Enter);
                    claim_initial_focus(ui, rows[1]);
                    ui.text_field(name, rows[1], "Full name", false, false);

                    ui.desktop_label(rows[2], "Account Role", palette::MUTED, Align::Left);
                    let role_grid =
                        vstack(rows[3], ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0)]);
                    for (row_idx, chunk) in USER_ROLES.chunks(3).enumerate() {
                        let Some(&row_rect) = role_grid.get(row_idx) else {
                            break;
                        };
                        let cols = hstack(
                            row_rect,
                            ui.px(6),
                            &[Length::Flex(1.0), Length::Flex(1.0), Length::Flex(1.0)],
                        );
                        for (col_idx, &role) in chunk.iter().enumerate() {
                            let idx = row_idx * 3 + col_idx;
                            let style = if *role_idx == idx { primary } else { neutral };
                            let label = theme::pretty_enum(role);
                            if theme::btn(ui, cols[col_idx], &label, body_style, style) {
                                *role_idx = idx;
                            }
                        }
                    }

                    let btns = if *first_run && users.is_empty() {
                        hstack(
                            rows[4],
                            gap,
                            &[
                                Length::Px(ui.px(195)),
                                Length::FILL,
                                Length::Px(ui.px(84)),
                                Length::Px(ui.px(110)),
                            ],
                        )
                    } else {
                        hstack(
                            rows[4],
                            gap,
                            &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(110))],
                        )
                    };
                    let (cancel_rect, ok_rect) = if *first_run && users.is_empty() {
                        if theme::btn(ui, btns[0], "Load Demo Docket", body_style, neutral) {
                            action = ModalAction::SeedDemo;
                            close_now = true;
                        }
                        (btns[2], btns[3])
                    } else {
                        (btns[1], btns[2])
                    };
                    let cancel_label = if *first_run { "Skip" } else { "Cancel" };
                    if theme::btn(ui, cancel_rect, cancel_label, body_style, neutral) {
                        close_now = true;
                    }
                    if enter_pressed || theme::btn(ui, ok_rect, "Continue", body_style, primary) {
                        let role = USER_ROLES[*role_idx % USER_ROLES.len()];
                        match workspace.set_acting_user(name.text(), role) {
                            Ok(msg) => {
                                action = ModalAction::Toast(msg);
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::HardwareSetup {
                    status,
                    compiling,
                    logs,
                    log_scroll,
                } => {
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::Px(ui.px(24)),
                            Length::Px(ui.px(24)),
                            Length::Px(ui.px(24)),
                            Length::Px(ui.px(24)),
                            Length::Px(ui.px(22)),
                            Length::Px(ui.px(22)),
                            Length::Px(ui.px(22)),
                            Length::Px(ui.px(22)),
                            Length::Px(ui.px(22)),
                            Length::FILL,
                            Length::Px(ui.px(32)),
                        ],
                    );
                    let (badge_text, badge_tone, detail_line) = if *compiling {
                        (
                            "COMPILING",
                            BadgeTone::Warn,
                            "Compiling TensorRT OCR engines (5-10 min first time)...",
                        )
                    } else {
                        match &status.readiness {
                            OcrReadiness::Ready { .. } => (
                                "GPU OCR READY",
                                BadgeTone::Ok,
                                "Scanned PDFs and video clocks route automatically to TensorRT OCR.",
                            ),
                            OcrReadiness::NeedsCompile { reason, .. } => {
                                ("NEEDS COMPILE", BadgeTone::Warn, reason.as_str())
                            }
                            OcrReadiness::NeedsRuntime { reason, .. } => {
                                ("NEEDS DOWNLOAD", BadgeTone::Warn, reason.as_str())
                            }
                            OcrReadiness::Failed { error, .. } => {
                                ("OCR FAILED", BadgeTone::Danger, error.as_str())
                            }
                            OcrReadiness::NoNvidiaGpu => (
                                "CPU MODE",
                                BadgeTone::Neutral,
                                "No NVIDIA GPU detected via nvidia-smi. Typed PDFs, audio & video run on CPU.",
                            ),
                            // A CPU install on a PC that has an NVIDIA GPU is
                            // the one case where the user can gain scanned-PDF
                            // OCR by installing something; say so.
                            OcrReadiness::CpuOnly if status.gpu.is_some() => (
                                "CPU EDITION",
                                BadgeTone::Neutral,
                                "This PC's NVIDIA GPU can OCR scans: install the NVIDIA edition.",
                            ),
                            OcrReadiness::CpuOnly => (
                                "CPU EDITION",
                                BadgeTone::Neutral,
                                "Typed PDFs, audio transcription & video scenes run on CPU.",
                            ),
                        }
                    };
                    let head = hstack(rows[0], gap, &[Length::Px(ui.px(126)), Length::FILL]);
                    theme::status_badge(ui, head[0], badge_text, badge_tone);
                    ui.desktop_label(
                        head[1],
                        &theme::truncate_chars(detail_line, 64),
                        palette::INK,
                        Align::Left,
                    );

                    let (speech_badge, speech_tone, speech_detail) = match &status.speech_readiness {
                        SpeechReadiness::Ready { model_id, .. } => (
                            "SPEECH READY",
                            BadgeTone::Ok,
                            format!("Native CPU speech ({model_id}, 25 languages) ready."),
                        ),
                        SpeechReadiness::NeedsRuntime { reason, .. } => {
                            ("NEEDS SPEECH", BadgeTone::Warn, reason.clone())
                        }
                        SpeechReadiness::NotInstalled => (
                            "NO SPEECH PACK",
                            BadgeTone::Neutral,
                            "Speech pack not installed beside Gideon.".to_owned(),
                        ),
                    };
                    let speech_head = hstack(rows[1], gap, &[Length::Px(ui.px(126)), Length::FILL]);
                    theme::status_badge(ui, speech_head[0], speech_badge, speech_tone);
                    ui.desktop_label(
                        speech_head[1],
                        &theme::truncate_chars(&speech_detail, 64),
                        palette::INK,
                        Align::Left,
                    );

                    let (visual_badge, visual_tone, visual_detail) = match &status.visual_readiness
                    {
                        VisualReadiness::Ready { model_id, .. } => (
                            "VISUAL READY",
                            BadgeTone::Ok,
                            format!("Visual finder ({model_id}) ready for frame search."),
                        ),
                        VisualReadiness::NeedsRuntime { reason, .. } => {
                            ("NEEDS VISUAL", BadgeTone::Warn, reason.clone())
                        }
                        VisualReadiness::NotInstalled => (
                            "NO VISUAL PACK",
                            BadgeTone::Neutral,
                            "Visual finder pack not installed beside Gideon.".to_owned(),
                        ),
                    };
                    let visual_head = hstack(rows[2], gap, &[Length::Px(ui.px(126)), Length::FILL]);
                    theme::status_badge(ui, visual_head[0], visual_badge, visual_tone);
                    ui.desktop_label(
                        visual_head[1],
                        &theme::truncate_chars(&visual_detail, 64),
                        palette::INK,
                        Align::Left,
                    );

                    let (diarize_badge, diarize_tone, diarize_detail) =
                        match &status.diarization_readiness {
                            DiarizationReadiness::Ready { model_id, .. } => (
                                "DIARIZE READY",
                                BadgeTone::Ok,
                                format!(
                                    "Anonymous speaker diarization ({model_id}, SPEAKER_nn) ready on CPU."
                                ),
                            ),
                            DiarizationReadiness::NeedsRuntime { reason, .. } => {
                                ("NEEDS DIARIZE", BadgeTone::Warn, reason.clone())
                            }
                            DiarizationReadiness::NotInstalled => (
                                "NO DIARIZE PACK",
                                BadgeTone::Neutral,
                                "Speaker diarization pack not installed beside Gideon.".to_owned(),
                            ),
                        };
                    let diarize_head = hstack(rows[3], gap, &[Length::Px(ui.px(126)), Length::FILL]);
                    theme::status_badge(ui, diarize_head[0], diarize_badge, diarize_tone);
                    ui.desktop_label(
                        diarize_head[1],
                        &theme::truncate_chars(&diarize_detail, 64),
                        palette::INK,
                        Align::Left,
                    );

                    let media_line = if status.media_tools_ready {
                        "Media Tools: ffmpeg + ffprobe ready (compressed audio & video scenes enabled)"
                    } else {
                        "Media Tools: ffmpeg / ffprobe not found (WAV audio only; video indexing disabled)"
                    };
                    ui.label_styled(
                        rows[4],
                        media_line,
                        mono,
                        if status.media_tools_ready {
                            palette::INK
                        } else {
                            palette::WARN_TEXT
                        },
                        Align::Left,
                    );

                    let gpu_line = match &status.gpu {
                        Some(gpu) => format!(
                            "GPU: {} ({} MiB VRAM, driver {})",
                            gpu.name, gpu.total_vram_mib, gpu.driver_version
                        ),
                        None => "GPU: No NVIDIA GPU detected (CUDA Toolkit is not required)".to_owned(),
                    };
                    ui.label_styled(rows[5], &gpu_line, mono, palette::INK, Align::Left);

                    let pack_line = match &status.layout.ocr_model {
                        Some((id, rev)) => format!(
                            "OCR Pack: {id} ({})",
                            theme::truncate_chars(rev, 16)
                        ),
                        None => "OCR Pack: Not installed (install Gideon NVIDIA Edition for GPU OCR)".to_owned(),
                    };
                    ui.label_styled(rows[6], &pack_line, mono, palette::MUTED, Align::Left);
                    ui.label_styled(
                        rows[7],
                        &format!("Install Dir: {}", status.install_root.display()),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    ui.label_styled(
                        rows[8],
                        &format!("Case Data Dir: {}", status.data_dir.display()),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );

                    let log_panel = ui.flat_panel(rows[9], palette::BG, palette::EDGE, false);
                    if logs.is_empty() {
                        ui.desktop_label(
                            log_panel.inset(ui.px(10)),
                            "Click 'Compile / Re-verify GPU OCR' to build and cache TensorRT engines for this PC.",
                            palette::MUTED,
                            Align::Left,
                        );
                    } else {
                        let heights = vec![ui.px(18); logs.len()];
                        ui.scroll_list(log_scroll, log_panel.inset(ui.px(4)), &heights, |ui, i, r| {
                            ui.label_styled(
                                r,
                                &theme::truncate_chars(&logs[i], 92),
                                mono,
                                palette::INK,
                                Align::Left,
                            );
                        });
                    }

                    // Compiling cannot succeed until the TensorRT runtime is
                    // downloaded (or the driver updated); the badge says which.
                    let can_compile = !*compiling
                        && status.layout.has_ocr_payload()
                        && status.gpu.is_some()
                        && !matches!(status.readiness, OcrReadiness::NeedsRuntime { .. });
                    let btns = hstack(
                        rows[10],
                        gap,
                        &[
                            Length::Px(ui.px(110)),
                            Length::FILL,
                            Length::Px(ui.px(210)),
                            Length::Px(ui.px(92)),
                        ],
                    );
                    if !*compiling && theme::btn(ui, btns[0], "Refresh", body_style, neutral) {
                        action = ModalAction::RefreshHardware;
                    }
                    if can_compile
                        && theme::btn(
                            ui,
                            btns[2],
                            "Compile / Re-verify GPU OCR",
                            body_style,
                            primary,
                        )
                    {
                        action = ModalAction::StartOcrCompile;
                    }
                    if theme::btn(ui, btns[3], "Close", body_style, neutral) {
                        close_now = true;
                    }
                }

                ActiveModal::NewClient {
                    name,
                    dob,
                    phone,
                    email,
                    address,
                    aliases,
                    notes,
                    duplicates,
                    confirmed_duplicates,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    let field_h = ui.px(28);
                    for (idx, (lbl, st, ph)) in [
                        ("Full name *", &mut *name, "Full name"),
                        ("Birth date", &mut *dob, "YYYY-MM-DD"),
                        ("Phone", &mut *phone, "Phone"),
                        ("Email", &mut *email, "Email"),
                        ("Address", &mut *address, "Address"),
                        ("Aliases", &mut *aliases, "Separated by ;"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let cols = hstack(flow.take(field_h), gap, &[Length::Px(ui.px(96)), Length::FILL]);
                        ui.desktop_label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(st, cols[1], ph, false, false);
                    }

                    let note_rect = flow.take(ui.px(76));
                    let note_cols = hstack(note_rect, gap, &[Length::Px(ui.px(96)), Length::FILL]);
                    ui.desktop_label(note_cols[0], "Notes", palette::MUTED, Align::Left);
                    ui.text_area(notes, note_cols[1], "Notes", false);

                    if !duplicates.is_empty() {
                        let warn_rect = flow.take(ui.px(56));
                        ui.flat_panel(warn_rect, palette::WARN_FILL, palette::WARN_EDGE, false);
                        let summary = duplicates
                            .iter()
                            .take(2)
                            .map(|p| {
                                format!(
                                    "{} ({} matters, {})",
                                    p.display_name,
                                    p.matters,
                                    p.matched_on.join("/")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" | ");
                        ui.desktop_label(
                            warn_rect.inset(ui.px(6)),
                            &format!("Possible match: {summary}"),
                            palette::WARN_TEXT,
                            Align::Left,
                        );
                    }

                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }

                    let btn_row = flow.take(ui.px(32));
                    let btns = hstack(
                        btn_row,
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(136))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    let create_caption = if !duplicates.is_empty() && !*confirmed_duplicates {
                        "Create Anyway"
                    } else {
                        "Create Client"
                    };
                    if theme::btn(ui, btns[2], create_caption, body_style, primary) {
                        let draft = ClientDraft {
                            display_name: name.text().trim().to_owned(),
                            date_of_birth: opt(dob.text()),
                            sex: None,
                            preferred_language: None,
                            aliases: aliases
                                .text()
                                .split(';')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect(),
                            phone: opt(phone.text()),
                            email: opt(email.text()),
                            address: opt(address.text()),
                            notes: opt(notes.text()),
                        };
                        if draft.display_name.is_empty() {
                            error_out = Some("Client name is required.".to_owned());
                        } else if duplicates.is_empty() && !*confirmed_duplicates {
                            let found = workspace
                                .client_duplicates(&draft.display_name, &draft.contact_values())
                                .unwrap_or_default();
                            if !found.is_empty() {
                                *duplicates = found;
                                return;
                            }
                            *confirmed_duplicates = true;
                        } else {
                            *confirmed_duplicates = true;
                        }
                        if *confirmed_duplicates {
                            match workspace.create_client(&draft) {
                                Ok(_) => {
                                    action = ModalAction::Toast(format!(
                                        "Client {} created.",
                                        draft.display_name
                                    ));
                                    close_now = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                    }
                }

                ActiveModal::NewMatter {
                    clients,
                    client_idx,
                    caption,
                    court_number,
                    charges,
                    custody_idx,
                    offer_idx,
                    open_case,
                    client_scroll,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    ui.desktop_label(flow.take(ui.px(18)), "Select client:", palette::MUTED, Align::Left);
                    let list_rect = flow.take(ui.px(90));
                    ui.flat_panel(list_rect, palette::PANEL, palette::EDGE, false);
                    let heights = vec![ui.px(22); clients.len()];
                    ui.scroll_list(client_scroll, list_rect.inset(ui.px(2)), &heights, |ui, i, r| {
                        if i == *client_idx {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            *client_idx = i;
                        }
                        ui.desktop_label(r.inset(ui.px(3)), &clients[i].1, palette::INK, Align::Left);
                    });

                    let field_h = ui.px(28);
                    for (idx, (lbl, field, ph)) in [
                        ("Caption *", &mut *caption, "State v. ..."),
                        ("Docket #", &mut *court_number, "Docket #"),
                        ("Charges", &mut *charges, "Charges"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let cols = hstack(flow.take(field_h), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                        ui.desktop_label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }

                    let cust_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(cust_row[0], "Custody", palette::MUTED, Align::Left);
                    let cust_labels = ["Unknown", "Out", "In Custody", "Bond", "Hold"];
                    if let Some(i) = ui.segmented(cust_row[1], &cust_labels, *custody_idx, mono, neutral, 2) {
                        *custody_idx = i;
                    }

                    let offer_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(offer_row[0], "Offer", palette::MUTED, Align::Left);
                    let offer_labels = ["None", "Extended", "Advisement", "Rejected", "Accepted", "Expired"];
                    if let Some(i) = ui.segmented(offer_row[1], &offer_labels, *offer_idx, mono, neutral, 2) {
                        *offer_idx = i;
                    }

                    ui.checkbox(
                        flow.take(ui.px(24)),
                        open_case,
                        "Link discovery case",
                    );

                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Open Matter", body_style, primary) {
                        let Some((client_id, _)) = clients.get(*client_idx) else {
                            error_out = Some("Create a client first.".to_owned());
                            return;
                        };
                        let cap = caption.text().trim().to_owned();
                        if cap.is_empty() {
                            error_out = Some("Matter caption is required.".to_owned());
                            return;
                        }
                        let draft = MatterDraft {
                            client_id: client_id.clone(),
                            caption: cap.clone(),
                            court_number: opt(court_number.text()),
                            court_id: None,
                            status: MatterStatus::Open,
                            custody_state: CustodyState::ALL[*custody_idx % CustodyState::ALL.len()],
                            offer_state: OfferState::ALL[*offer_idx % OfferState::ALL.len()],
                            charge_summary: opt(charges.text()),
                            evidence: if *open_case {
                                EvidenceLink::OpenNewCase
                            } else {
                                EvidenceLink::None
                            },
                        };
                        match workspace.open_matter(&draft) {
                            Ok(_) => {
                                if let Some((mid, _)) = workspace
                                    .office_matters()
                                    .unwrap_or_default()
                                    .into_iter()
                                    .find(|(_, lbl)| lbl.contains(&cap))
                                {
                                    action = ModalAction::OpenMatter(mid);
                                } else {
                                    action = ModalAction::Toast(format!("Opened {cap}."));
                                }
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::NewSetting {
                    clients,
                    client_idx,
                    matters,
                    date,
                    time,
                    type_idx,
                    judge,
                    notes,
                    matter_scroll,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    let crow = hstack(
                        flow.take(ui.px(26)),
                        gap,
                        &[Length::Px(ui.px(88)), Length::FILL, Length::Px(ui.px(32)), Length::Px(ui.px(32))],
                    );
                    ui.desktop_label(crow[0], "Client", palette::MUTED, Align::Left);
                    let cname = clients
                        .get(*client_idx)
                        .map_or("(no clients)", |(_, n)| n.as_str());
                    ui.desktop_label(crow[1], cname, palette::INK, Align::Left);
                    let mut changed_client = false;
                    if ui.button(crow[2], "<") && !clients.is_empty() {
                        *client_idx = (*client_idx + clients.len() - 1) % clients.len();
                        changed_client = true;
                    }
                    if ui.button(crow[3], ">") && !clients.is_empty() {
                        *client_idx = (*client_idx + 1) % clients.len();
                        changed_client = true;
                    }
                    if changed_client && let Some((cid, _)) = clients.get(*client_idx) {
                        *matters = workspace
                            .office_matters_of_client(cid)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(mid, lbl)| (mid, lbl, true))
                            .collect();
                    }

                    ui.desktop_label(
                        flow.take(ui.px(18)),
                        "Matters",
                        palette::MUTED,
                        Align::Left,
                    );
                    let mrect = flow.take(ui.px(92));
                    ui.flat_panel(mrect, palette::PANEL, palette::EDGE, false);
                    let mheights = vec![ui.px(24); matters.len()];
                    ui.scroll_list(matter_scroll, mrect.inset(ui.px(3)), &mheights, |ui, i, r| {
                        let (_, lbl, checked) = &mut matters[i];
                        ui.checkbox(r, checked, lbl);
                    });

                    let dt_row = hstack(
                        flow.take(ui.px(28)),
                        gap,
                        &[
                            Length::Px(ui.px(88)),
                            Length::Px(ui.px(130)),
                            Length::Px(ui.px(44)),
                            Length::Px(ui.px(90)),
                            Length::FILL,
                        ],
                    );
                    ui.desktop_label(dt_row[0], "Date *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, dt_row[1]);
                    ui.text_field(date, dt_row[1], "YYYY-MM-DD", false, false);
                    ui.desktop_label(dt_row[2], "Time", palette::MUTED, Align::Left);
                    ui.text_field(time, dt_row[3], "HH:MM", false, false);

                    let type_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(type_row[0], "For", palette::MUTED, Align::Left);
                    let type_labels = ["Arraign", "Pretrial", "Motions", "Plea", "Trial", "Sentencing"];
                    if let Some(i) = ui.segmented(type_row[1], &type_labels, *type_idx, mono, neutral, 2) {
                        *type_idx = i;
                    }

                    for (lbl, field, ph) in [
                        ("Judge", &mut *judge, "Judge"),
                        ("Notes", &mut *notes, "Notes"),
                    ] {
                        let cols = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                        ui.desktop_label(cols[0], lbl, palette::MUTED, Align::Left);
                        ui.text_field(field, cols[1], ph, false, false);
                    }

                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Schedule", body_style, primary) {
                        let Some((client_id, _)) = clients.get(*client_idx) else {
                            error_out = Some("Create a client first.".to_owned());
                            return;
                        };
                        let matter_ids: Vec<String> = matters
                            .iter()
                            .filter(|(_, _, checked)| *checked)
                            .map(|(id, _, _)| id.clone())
                            .collect();
                        if matter_ids.is_empty() {
                            error_out = Some("Check at least one matter.".to_owned());
                            return;
                        }
                        let appearance_type = [
                            AppearanceType::Arraignment,
                            AppearanceType::Pretrial,
                            AppearanceType::Motion,
                            AppearanceType::Plea,
                            AppearanceType::Trial,
                            AppearanceType::Sentencing,
                        ][*type_idx % 6];
                        let draft = SettingDraft {
                            client_id: client_id.clone(),
                            matter_ids,
                            court_id: None,
                            judge: opt(judge.text()),
                            date: date.text().trim().to_owned(),
                            time: opt(time.text()),
                            appearance_type,
                            notes: opt(notes.text()),
                        };
                        match workspace.schedule_setting(&draft) {
                            Ok(_) => {
                                action = ModalAction::Toast(format!("Setting scheduled for {}.", draft.date));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::NewDeadline {
                    matters,
                    matter_idx,
                    what,
                    due,
                    origin_idx,
                    matter_scroll,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    ui.desktop_label(flow.take(ui.px(18)), "Matter:", palette::MUTED, Align::Left);
                    let mrect = flow.take(ui.px(90));
                    ui.flat_panel(mrect, palette::PANEL, palette::EDGE, false);
                    let heights = vec![ui.px(22); matters.len()];
                    ui.scroll_list(matter_scroll, mrect.inset(ui.px(2)), &heights, |ui, i, r| {
                        if i == *matter_idx {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            *matter_idx = i;
                        }
                        ui.desktop_label(r.inset(ui.px(3)), &matters[i].1, palette::INK, Align::Left);
                    });
                    for (idx, (lbl, field, ph)) in [
                        ("Description *", &mut *what, "Description"),
                        ("Due date *", &mut *due, "YYYY-MM-DD"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let cols = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                        ui.desktop_label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }
                    let orow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                    ui.desktop_label(orow[0], "Origin", palette::MUTED, Align::Left);
                    let origins = ["Statutory", "Court Ordered", "Self Imposed"];
                    if let Some(i) = ui.segmented(orow[1], &origins, *origin_idx, mono, neutral, 2) {
                        *origin_idx = i;
                    }
                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Record", body_style, primary) {
                        let Some((matter_id, _)) = matters.get(*matter_idx) else {
                            error_out = Some("Open a matter first.".to_owned());
                            return;
                        };
                        let draft = DeadlineDraft {
                            matter_id: matter_id.clone(),
                            description: what.text().trim().to_owned(),
                            due_date: due.text().trim().to_owned(),
                            origin: DeadlineOrigin::ALL[*origin_idx % DeadlineOrigin::ALL.len()],
                        };
                        match workspace.record_office_deadline(&draft) {
                            Ok(msg) => {
                                action = ModalAction::Toast(msg);
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::LogOutcome {
                    appearance_id,
                    appearance_date,
                    client_id,
                    client_name,
                    matters,
                    outcome,
                    update_custody,
                    custody_idx,
                    update_offer,
                    offer_idx,
                    offer_summary,
                    contacted_today,
                    close_open_custody,
                    cancel_future_settings,
                    credit_granted,
                    appeal_election_idx,
                    statutory_deadlines,
                    note,
                    schedule_next,
                    next_date,
                    next_time,
                    next_type_idx,
                    next_judge,
                    scroll,
                } => {
                    let any_resolved = matters.iter().any(|m| m.2);
                    let any_continued = matters.iter().any(|m| !m.2);
                    let footer_h = ui.px(56);
                    let body_rect = Rect::new(
                        inner.x,
                        inner.y,
                        inner.w,
                        (inner.h - footer_h).max(ui.px(100)),
                    );
                    let footer_rect = Rect::new(
                        inner.x,
                        body_rect.bottom() + ui.px(4),
                        inner.w,
                        (inner.h - body_rect.h - ui.px(4)).max(ui.px(32)),
                    );

                    let content_h = ui.px(310)
                        + ui.px(matters.len() as i32 * 56)
                        + if any_resolved { ui.px(220) } else { 0 }
                        + if any_continued && *schedule_next {
                            ui.px(96)
                        } else {
                            0
                        };
                    ui.scroll_area(
                        scroll,
                        body_rect,
                        (body_rect.w, content_h),
                        |ui, content_rect, _| {
                            let mut flow = Flow::down(content_rect, ui.px(6));

                    ui.desktop_label(
                        flow.take(ui.px(20)),
                        &format!("{client_name} | {} covered matter(s)", matters.len()),
                        palette::INK,
                        Align::Left,
                    );

                    let orow = hstack(
                        flow.take(ui.px(28)),
                        gap,
                        &[Length::Px(ui.px(96)), Length::FILL],
                    );
                    ui.desktop_label(orow[0], "Outcome *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, orow[1]);
                    ui.text_field(outcome, orow[1], "What happened in court", false, false);

                    // Per-matter controls (continue vs. resolve/dispose)
                    ui.desktop_label(
                        flow.take(ui.px(18)),
                        "Matters on this setting (check Resolve / Dispose per case for global pleas):",
                        palette::MUTED,
                        Align::Left,
                    );
                    for (
                        _mid,
                        label,
                        resolve_now,
                        status_idx,
                        manner_idx,
                        disp_field,
                        override_field,
                    ) in matters.iter_mut()
                    {
                        let mrow = hstack(
                            flow.take(ui.px(24)),
                            gap,
                            &[Length::Px(ui.px(150)), Length::FILL],
                        );
                        ui.checkbox(mrow[0], resolve_now, "Resolve / Dispose");
                        ui.desktop_label(mrow[1], label, palette::INK, Align::Left);

                        if *resolve_now {
                            let srow = hstack(
                                flow.take(ui.px(24)),
                                gap,
                                &[Length::Px(ui.px(96)), Length::FILL],
                            );
                            ui.desktop_label(srow[0], "New status", palette::MUTED, Align::Left);
                            let sl: Vec<&str> =
                                RESOLUTION_STATUSES.iter().map(|(l, _)| *l).collect();
                            if let Some(i) = ui.segmented(srow[1], &sl, *status_idx, mono, neutral, 2)
                            {
                                *status_idx = i;
                            }

                            let drow = hstack(
                                flow.take(ui.px(26)),
                                gap,
                                &[Length::Px(ui.px(170)), Length::FILL],
                            );
                            let manner =
                                CountDispositionManner::ALL[*manner_idx % CountDispositionManner::ALL.len()];
                            if theme::btn(ui, drow[0], manner.label(), mono, neutral) {
                                *manner_idx = (*manner_idx + 1) % CountDispositionManner::ALL.len();
                            }
                            ui.text_field(
                                disp_field,
                                drow[1],
                                "Disposition / amended charge & sentence terms",
                                false,
                                false,
                            );
                        } else {
                            let ov_row = hstack(
                                flow.take(ui.px(24)),
                                gap,
                                &[Length::Px(ui.px(96)), Length::FILL],
                            );
                            ui.desktop_label(ov_row[0], "Override note", palette::MUTED, Align::Left);
                            ui.text_field(
                                override_field,
                                ov_row[1],
                                "Per-matter docket note (optional)",
                                false,
                                false,
                            );
                        }
                    }

                    if any_resolved {
                        let r_opts = hstack(
                            flow.take(ui.px(22)),
                            gap,
                            &[Length::FILL, Length::FILL],
                        );
                        ui.checkbox(r_opts[0], close_open_custody, "Close open custody periods");
                        ui.checkbox(
                            r_opts[1],
                            cancel_future_settings,
                            "Cancel/unlink future settings",
                        );

                        let cred_row = hstack(
                            flow.take(ui.px(26)),
                            gap,
                            &[Length::Px(ui.px(130)), Length::Px(ui.px(90)), Length::FILL],
                        );
                        ui.desktop_label(
                            cred_row[0],
                            "Credit granted (days)",
                            palette::MUTED,
                            Align::Left,
                        );
                        ui.text_field(credit_granted, cred_row[1], "e.g. 14", false, false);
                        let al: Vec<&str> = APPEAL_ELECTIONS.iter().map(|(l, _)| *l).collect();
                        if let Some(i) =
                            ui.segmented(cred_row[2], &al, *appeal_election_idx, mono, neutral, 2)
                        {
                            *appeal_election_idx = i;
                        }

                        ui.desktop_label(
                            flow.take(ui.px(18)),
                            "Statutory post-judgment deadlines (edit dates for your jurisdiction):",
                            palette::MUTED,
                            Align::Left,
                        );
                        for (enabled, desc, due_field) in statutory_deadlines.iter_mut() {
                            let dl_row = hstack(
                                flow.take(ui.px(24)),
                                gap,
                                &[Length::FILL, Length::Px(ui.px(110))],
                            );
                            ui.checkbox(dl_row[0], enabled, desc);
                            ui.text_field(due_field, dl_row[1], "YYYY-MM-DD", false, false);
                        }
                    }

                    let crow = hstack(
                        flow.take(ui.px(24)),
                        gap,
                        &[Length::Px(ui.px(130)), Length::FILL],
                    );
                    ui.checkbox(crow[0], update_custody, "Update custody");
                    if *update_custody {
                        let cl = ["Unknown", "Out", "In Custody", "Bond", "Hold"];
                        if let Some(i) = ui.segmented(crow[1], &cl, *custody_idx, mono, neutral, 2)
                        {
                            *custody_idx = i;
                        }
                    }

                    let off_row = hstack(
                        flow.take(ui.px(24)),
                        gap,
                        &[Length::Px(ui.px(130)), Length::FILL],
                    );
                    ui.checkbox(off_row[0], update_offer, "Update offer");
                    if *update_offer {
                        let ol = [
                            "None",
                            "Extended",
                            "Advisement",
                            "Rejected",
                            "Accepted",
                            "Expired",
                        ];
                        if let Some(i) =
                            ui.segmented(off_row[1], &ol, *offer_idx, mono, neutral, 2)
                        {
                            *offer_idx = i;
                        }
                    }
                    if *update_offer {
                        let srow = hstack(
                            flow.take(ui.px(26)),
                            gap,
                            &[Length::Px(ui.px(130)), Length::FILL],
                        );
                        ui.desktop_label(srow[0], "Offer terms", palette::MUTED, Align::Left);
                        ui.text_field(offer_summary, srow[1], "Offer terms", false, false);
                    }

                    ui.checkbox(flow.take(ui.px(22)), contacted_today, "Contacted today");

                    let nrect = flow.take(ui.px(64));
                    let ncols = hstack(nrect, gap, &[Length::Px(ui.px(96)), Length::FILL]);
                    ui.desktop_label(ncols[0], "Note", palette::MUTED, Align::Left);
                    ui.text_area(note, ncols[1], "Court note", false);

                    if any_continued {
                        ui.checkbox(
                            flow.take(ui.px(24)),
                            schedule_next,
                            "Schedule next setting (continued matters)",
                        );
                        if *schedule_next {
                            let nrow = hstack(
                                flow.take(ui.px(28)),
                                gap,
                                &[
                                    Length::Px(ui.px(96)),
                                    Length::Px(ui.px(120)),
                                    Length::Px(ui.px(72)),
                                    Length::FILL,
                                ],
                            );
                            ui.desktop_label(nrow[0], "Next date", palette::MUTED, Align::Left);
                            ui.text_field(next_date, nrow[1], "YYYY-MM-DD", false, false);
                            ui.text_field(next_time, nrow[2], "HH:MM", false, false);
                            ui.text_field(next_judge, nrow[3], "Judge", false, false);

                            let trow = hstack(
                                flow.take(ui.px(26)),
                                gap,
                                &[Length::Px(ui.px(96)), Length::FILL],
                            );
                            ui.desktop_label(trow[0], "Next type", palette::MUTED, Align::Left);
                            let selected_type =
                                AppearanceType::ALL[*next_type_idx % AppearanceType::ALL.len()];
                            if theme::btn(
                                ui,
                                trow[1],
                                &format!("{} (click to cycle)", theme::pretty_enum(selected_type.as_str())),
                                mono,
                                neutral,
                            ) {
                                *next_type_idx = (*next_type_idx + 1) % AppearanceType::ALL.len();
                            }
                        }
                    }
                        },
                    );

                    let mut fflow = Flow::down(footer_rect, ui.px(4));
                    if let Some(err) = &error_out {
                        ui.desktop_label(
                            fflow.take(ui.px(18)),
                            err,
                            palette::DANGER_TEXT,
                            Align::Left,
                        );
                    }
                    let btns = hstack(
                        fflow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(160))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save Outcome", body_style, primary) {
                        let parsed_credit = match opt(credit_granted.text()) {
                            Some(raw) => {
                                if let Ok(days) = raw.parse::<u32>() {
                                    Some(days)
                                } else {
                                    error_out = Some(
                                        "Credit granted must be a whole number of days.".to_owned(),
                                    );
                                    None
                                }
                            }
                            None => None,
                        };
                        if error_out.is_none() {
                            let next_type =
                                AppearanceType::ALL[*next_type_idx % AppearanceType::ALL.len()];
                            let appeal_election =
                                APPEAL_ELECTIONS[*appeal_election_idx % APPEAL_ELECTIONS.len()].1;
                            let per_matter: Vec<MatterOutcomeAction> = matters
                                .iter()
                                .map(
                                    |(
                                        mid,
                                        label,
                                        resolve_now,
                                        status_idx,
                                        manner_idx,
                                        disp_field,
                                        override_field,
                                    )| {
                                        let resolve = resolve_now.then(|| {
                                            let status = RESOLUTION_STATUSES
                                                [*status_idx % RESOLUTION_STATUSES.len()]
                                            .1;
                                            let manner = CountDispositionManner::ALL
                                                [*manner_idx % CountDispositionManner::ALL.len()];
                                            let disp_text = opt(disp_field.text())
                                                .or_else(|| Some(manner.label().to_owned()));
                                            let deadlines: Vec<ProposedDeadline> =
                                                statutory_deadlines
                                                    .iter()
                                                    .filter(|(on, _, due)| {
                                                        *on && !due.text().trim().is_empty()
                                                    })
                                                    .map(|(_, desc, due)| ProposedDeadline {
                                                        id: None,
                                                        matter_id: mid.clone(),
                                                        description: desc.clone(),
                                                        due_date: due.text().trim().to_owned(),
                                                        origin: DeadlineOrigin::Statutory,
                                                        author_user_id: String::new(),
                                                    })
                                                    .collect();
                                            MatterResolutionDraft {
                                                status,
                                                disposed_on: appearance_date.clone(),
                                                disposition_summary: disp_text.clone(),
                                                judgment: Some(ProposedJudgment {
                                                    id: None,
                                                    matter_id: mid.clone(),
                                                    entered_on: appearance_date.clone(),
                                                    summary: disp_text.clone(),
                                                    incarceration_imposed: None,
                                                    incarceration_suspended: None,
                                                    sentence_concurrency:
                                                        SentenceConcurrency::NotApplicable,
                                                    concurrent_with_matter_id: None,
                                                    credit_granted_days: parsed_credit,
                                                    supervision_term: None,
                                                    supervision_ends_on: None,
                                                    fines_and_costs: None,
                                                    restitution: None,
                                                    diversion_review_on: None,
                                                    collateral_terms: None,
                                                    appeal_rights_advised_on: appeal_election
                                                        .map(|_| appearance_date.clone()),
                                                    appeal_client_election: appeal_election,
                                                    appeal_advice_notes: None,
                                                    counts: vec![ProposedCountDisposition {
                                                        count_ordinal: 1,
                                                        count_label: label.clone(),
                                                        original_statute: None,
                                                        original_grade: None,
                                                        amended_statute: None,
                                                        amended_grade: None,
                                                        manner,
                                                        sentence_terms: disp_text,
                                                        notes: None,
                                                        evidence_charge_id: None,
                                                    }],
                                                    author_user_id: String::new(),
                                                }),
                                                close_open_custody: *close_open_custody,
                                                cancel_future_appearances: *cancel_future_settings,
                                                deadlines,
                                                author_user_id: String::new(),
                                            }
                                        });
                                        MatterOutcomeAction {
                                            matter_id: mid.clone(),
                                            override_note: opt(override_field.text()),
                                            new_custody: None,
                                            new_offer: None,
                                            offer_summary: None,
                                            continue_to_next_setting: !*resolve_now,
                                            resolve,
                                        }
                                    },
                                )
                                .collect();
                            let draft = CourtOutcomeDraft {
                                appearance_id: appearance_id.clone(),
                                client_id: client_id.clone(),
                                matter_ids: matters.iter().map(|m| m.0.clone()).collect(),
                                per_matter,
                                outcome: outcome.text().trim().to_owned(),
                                new_custody: update_custody.then(|| {
                                    CustodyState::ALL[*custody_idx % CustodyState::ALL.len()]
                                }),
                                new_offer: update_offer
                                    .then(|| OfferState::ALL[*offer_idx % OfferState::ALL.len()]),
                                offer_summary: update_offer
                                    .then(|| opt(offer_summary.text()))
                                    .flatten(),
                                mark_contacted_today: *contacted_today,
                                note: opt(note.text()),
                                next_date: (*schedule_next && any_continued)
                                    .then(|| opt(next_date.text()))
                                    .flatten(),
                                next_time: (*schedule_next && any_continued)
                                    .then(|| opt(next_time.text()))
                                    .flatten(),
                                next_type: (*schedule_next && any_continued).then_some(next_type),
                                next_court_id: None,
                                next_judge: (*schedule_next && any_continued)
                                    .then(|| opt(next_judge.text()))
                                    .flatten(),
                            };
                            match workspace.record_outcome_and_continue(&draft) {
                                Ok(res) => {
                                    let resolved_n = res.resolved_matters.len();
                                    let msg = match (resolved_n, res.next_appearance_id.is_some()) {
                                        (n, true) if n > 0 => format!(
                                            "Outcome logged: {n} matter(s) resolved; remaining continued to {}.",
                                            next_date.text().trim()
                                        ),
                                        (n, false) if n > 0 => {
                                            format!("Outcome logged: {n} matter(s) resolved.")
                                        }
                                        (0, true) => format!(
                                            "Outcome logged and next setting scheduled for {}.",
                                            next_date.text().trim()
                                        ),
                                        _ => "Court outcome recorded.".to_owned(),
                                    };
                                    action = ModalAction::Toast(msg);
                                    close_now = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                    }
                }

                ActiveModal::QuickNote {
                    scope,
                    subject_id,
                    subject_label,
                    body,
                } => {
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::Px(ui.px(20)),
                            Length::FILL,
                            Length::Px(ui.px(20)),
                            Length::Px(ui.px(32)),
                        ],
                    );
                    ui.desktop_label(rows[0], subject_label, palette::MUTED, Align::Left);
                    let ctrl_enter = ui.input.modifiers().control
                        && ui.input.keys().contains(&KeyInput::Enter);
                    claim_initial_focus(ui, rows[1]);
                    ui.text_area(body, rows[1], "Write a note...", false);
                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[2], err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        rows[3],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if ctrl_enter || theme::btn(ui, btns[2], "Save Note", body_style, primary) {
                        let text = body.text().trim().to_owned();
                        if text.is_empty() {
                            error_out = Some("Note cannot be empty.".to_owned());
                        } else {
                            match workspace.write_office_note(&NoteDraft {
                                scope: *scope,
                                subject_id: subject_id.clone(),
                                body: text,
                            }) {
                                Ok(_) => {
                                    action = ModalAction::Toast("Note saved.".to_owned());
                                    close_now = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                    }
                }

                ActiveModal::DropDiscovery {
                    bound_matter,
                    bound_case_id,
                    cases,
                    case_idx,
                    new_case_name,
                    plan,
                    production_label,
                    storage_mode,
                    file_scroll,
                } => {
                    let (docs, audio, video) = plan.counts();
                    let total_bytes: u64 = plan.files.iter().map(|f| f.byte_length).sum();
                    let preflight = crate::storage_vault::preflight_batch_storage(
                        total_bytes,
                        plan.files.len(),
                        *storage_mode,
                    );
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::Px(ui.px(28)),
                            Length::Px(ui.px(28)),
                            Length::Px(ui.px(28)),
                            Length::Px(ui.px(30)),
                            Length::FILL,
                            Length::Px(ui.px(20)),
                            Length::Px(ui.px(32)),
                        ],
                    );

                    // Target Case row: explicitly locked when an office matter is visible.
                    if let Some((_, matter_label)) = bound_matter {
                        let crow = hstack(rows[0], gap, &[Length::Px(ui.px(96)), Length::FILL]);
                        ui.desktop_label(crow[0], "Destination", palette::MUTED, Align::Left);
                        let target_desc = if bound_case_id.is_some() {
                            format!("{matter_label} (linked discovery)")
                        } else {
                            format!("{matter_label} (will create & link discovery)")
                        };
                        ui.desktop_label(
                            crow[1],
                            &theme::truncate_chars(&target_desc, 64),
                            palette::ACCENT,
                            Align::Left,
                        );
                    } else if cases.is_empty() {
                        let crow = hstack(rows[0], gap, &[Length::Px(ui.px(96)), Length::FILL]);
                        ui.desktop_label(crow[0], "New Case *", palette::MUTED, Align::Left);
                        ui.text_field(new_case_name, crow[1], "Case name", false, false);
                    } else {
                        let crow = hstack(
                            rows[0],
                            gap,
                            &[
                                Length::Px(ui.px(96)),
                                Length::FILL,
                                Length::Px(ui.px(32)),
                                Length::Px(ui.px(32)),
                            ],
                        );
                        ui.desktop_label(crow[0], "Target Case", palette::MUTED, Align::Left);
                        let cname = cases
                            .get(*case_idx % cases.len())
                            .map_or("Case", |(_, n)| n.as_str());
                        ui.desktop_label(crow[1], cname, palette::INK, Align::Left);
                        if ui.button(crow[2], "<") {
                            *case_idx = (*case_idx + cases.len() - 1) % cases.len();
                        }
                        if ui.button(crow[3], ">") {
                            *case_idx = (*case_idx + 1) % cases.len();
                        }
                    }

                    // Production label row
                    let lrow = hstack(rows[1], gap, &[Length::Px(ui.px(96)), Length::FILL]);
                    ui.desktop_label(lrow[0], "Production", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, lrow[1]);
                    ui.text_field(production_label, lrow[1], "Production label", false, false);

                    // Storage mode selector (Copy / Move / Reference into ~/gideon-files)
                    let srow = hstack(
                        rows[2],
                        gap,
                        &[
                            Length::Px(ui.px(96)),
                            Length::Flex(1.0),
                            Length::Flex(1.0),
                            Length::Flex(1.0),
                        ],
                    );
                    ui.desktop_label(srow[0], "Storage", palette::MUTED, Align::Left);
                    if theme::btn(
                        ui,
                        srow[1],
                        "Keep Local Copy",
                        body_style,
                        if *storage_mode == crate::StorageMode::Copy {
                            primary
                        } else {
                            neutral
                        },
                    ) {
                        *storage_mode = crate::StorageMode::Copy;
                    }
                    if theme::btn(
                        ui,
                        srow[2],
                        "Move to Vault",
                        body_style,
                        if *storage_mode == crate::StorageMode::Move {
                            primary
                        } else {
                            neutral
                        },
                    ) {
                        *storage_mode = crate::StorageMode::Move;
                    }
                    if theme::btn(
                        ui,
                        srow[3],
                        "Reference Only",
                        body_style,
                        if *storage_mode == crate::StorageMode::Reference {
                            primary
                        } else {
                            neutral
                        },
                    ) {
                        *storage_mode = crate::StorageMode::Reference;
                    }

                    // Picker bar + counts
                    let prow = hstack(
                        rows[3],
                        gap,
                        &[
                            Length::Px(ui.px(116)),
                            Length::Px(ui.px(124)),
                            Length::FILL,
                        ],
                    );
                    if theme::btn(ui, prow[0], "+ Pick Files...", body_style, neutral) {
                        action = ModalAction::PickDiscoveryFiles;
                    }
                    if theme::btn(ui, prow[1], "+ Pick Folder...", body_style, neutral) {
                        action = ModalAction::PickDiscoveryFolder;
                    }
                    let summary = format!(
                        "{} files ({docs} PDF | {audio} audio | {video} video; {} skipped)",
                        plan.files.len(),
                        plan.skipped.len()
                    );
                    ui.label_styled(prow[2], &summary, mono, palette::MUTED, Align::Right);

                    ui.flat_panel(rows[4], palette::PANEL, palette::EDGE, false);
                    if plan.files.is_empty() {
                        ui.desktop_label(
                            rows[4].inset(ui.px(12)),
                            "Pick files/folder above or drag-and-drop discovery files or folders onto this window.",
                            palette::MUTED,
                            Align::Centre,
                        );
                    } else {
                        let heights = vec![ui.px(24); plan.files.len()];
                        ui.scroll_list(file_scroll, rows[4].inset(ui.px(3)), &heights, |ui, i, r| {
                            let file = &plan.files[i];
                            let cols = hstack(
                                r,
                                ui.px(6),
                                &[Length::Px(ui.px(88)), Length::FILL, Length::Px(ui.px(76))],
                            );
                            let tag = format!("{:?}", file.modality);
                            theme::status_badge(ui, cols[0], &tag, BadgeTone::Neutral);
                            ui.desktop_label(cols[1], &file.logical_name, palette::INK, Align::Left);
                            let kb = (file.byte_length / 1024).max(1);
                            ui.desktop_label(cols[2], &format!("{kb} KB"), palette::MUTED, Align::Right);
                        });
                    }

                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[5], err, palette::DANGER_TEXT, Align::Left);
                    } else if let Some(warn) = &preflight.large_batch_warning {
                        ui.desktop_label(rows[5], warn, palette::WARN_TEXT, Align::Left);
                    }

                    let btns = hstack(
                        rows[6],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(140))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Import Media", body_style, primary) {
                        if plan.files.is_empty() {
                            error_out = Some("Pick or drop at least one discovery file.".to_owned());
                            return;
                        }
                        let target_case_id = if let Some((mid, _)) = bound_matter.as_ref() {
                            match workspace.open_and_link_case_for_matter(mid) {
                                Ok(cid) => Some(cid),
                                Err(err) => {
                                    error_out = Some(err.to_string());
                                    return;
                                }
                            }
                        } else if cases.is_empty() {
                            let cname = new_case_name.text().trim();
                            let cname = if cname.is_empty() { "New Case" } else { cname };
                            let json = serde_json::json!({ "name": cname }).to_string();
                            if let Err(err) = workspace.open_case_json(&json) {
                                error_out = Some(err.to_string());
                                return;
                            }
                            workspace.active_case().map(|(id, _)| id.clone())
                        } else {
                            let idx = *case_idx % cases.len();
                            let cid = cases[idx].0.clone();
                            let _ = workspace.select_case(idx);
                            Some(cid)
                        };
                        let Some(case_id) = target_case_id else {
                            error_out = Some("Could not select target case.".to_owned());
                            return;
                        };
                        if workspace.database().is_some() {
                            match workspace.enqueue_dropped_plan_async(
                                production_label.text(),
                                None,
                                plan,
                                *storage_mode,
                            ) {
                                Ok(batch) => {
                                    let count = batch.total_files;
                                    action = ModalAction::DiscoveryIngested {
                                        case_id,
                                        message: format!(
                                            "Queued {count} file(s) for background import ({:?}). You can keep working while Gideon indexes them.",
                                            *storage_mode
                                        ),
                                        queued_jobs: count.max(1) as usize,
                                    };
                                    close_now = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                            return;
                        }
                        let profiles = workspace
                            .database()
                            .map(|db| workspace.hardware_status().intake_profiles(db))
                            .unwrap_or_default();
                        match workspace.ingest_dropped_plan_with_profiles(
                            production_label.text(),
                            None,
                            plan,
                            &profiles,
                        ) {
                            Ok(outcome) => {
                                let total_queued = outcome.total_queued_jobs();
                                let all_existing = !outcome.files.is_empty()
                                    && outcome.files.iter().all(|file| file.already_in_case);
                                let msg = if total_queued > 0 {
                                    let mut parts = Vec::new();
                                    if outcome.queued_ocr_jobs > 0 {
                                        parts.push(format!("{} OCR", outcome.queued_ocr_jobs));
                                    }
                                    if outcome.queued_audio_jobs > 0 {
                                        parts.push(format!("{} audio", outcome.queued_audio_jobs));
                                    }
                                    if outcome.queued_video_jobs > 0 {
                                        parts.push(format!("{} video", outcome.queued_video_jobs));
                                    }
                                    if all_existing {
                                        format!(
                                            "Re-queued {} on existing source(s) in '{}'.",
                                            parts.join(", "),
                                            outcome.production_label
                                        )
                                    } else if outcome.duplicate_skipped > 0 {
                                        format!(
                                            "Imported {} file(s) ({} passages indexed; queued {}; {} already in case) into '{}'.",
                                            outcome.files.len() - outcome.duplicate_skipped,
                                            outcome.extracted_passages,
                                            parts.join(", "),
                                            outcome.duplicate_skipped,
                                            outcome.production_label
                                        )
                                    } else {
                                        format!(
                                            "Imported {} file(s) ({} passages indexed; queued {}) into '{}'.",
                                            outcome.files.len(),
                                            outcome.extracted_passages,
                                            parts.join(", "),
                                            outcome.production_label
                                        )
                                    }
                                } else if outcome.duplicate_skipped == outcome.files.len()
                                    && outcome.duplicate_skipped > 0
                                {
                                    format!(
                                        "{} file(s) already registered in '{}' (nothing new queued).",
                                        outcome.duplicate_skipped, outcome.production_label
                                    )
                                } else if outcome.duplicate_skipped > 0 {
                                    format!(
                                        "Imported {} file(s) ({} passages indexed; {} already in case) into '{}'.",
                                        outcome.files.len() - outcome.duplicate_skipped,
                                        outcome.extracted_passages,
                                        outcome.duplicate_skipped,
                                        outcome.production_label
                                    )
                                } else {
                                    format!(
                                        "Imported {} file(s) ({} passages indexed) into '{}'.",
                                        outcome.files.len(),
                                        outcome.extracted_passages,
                                        outcome.production_label
                                    )
                                };
                                action = ModalAction::DiscoveryIngested {
                                    case_id,
                                    message: msg,
                                    queued_jobs: total_queued,
                                };
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::LinkEvidence {
                    content_id,
                    passage_preview,
                    propositions,
                    selected_prop,
                    new_proposition,
                    relation_idx,
                    rationale,
                    prop_scroll,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    ui.desktop_label(
                        flow.take(ui.px(22)),
                        &format!("Passage: {}", theme::truncate_chars(passage_preview, 72)),
                        palette::INK,
                        Align::Left,
                    );
                    let rel_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(rel_row[0], "Relation", palette::MUTED, Align::Left);
                    let rlabels = LINK_RELATIONS.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(rel_row[1], &rlabels, *relation_idx, mono, neutral, 2) {
                        *relation_idx = i;
                    }

                    ui.desktop_label(flow.take(ui.px(18)), "Proposition", palette::MUTED, Align::Left);
                    let prect = flow.take(ui.px(108));
                    ui.flat_panel(prect, palette::PANEL, palette::EDGE, false);
                    let heights = vec![ui.px(24); propositions.len()];
                    ui.scroll_list(prop_scroll, prect.inset(ui.px(3)), &heights, |ui, i, r| {
                        if *selected_prop == Some(i) {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            *selected_prop = Some(i);
                        }
                        ui.desktop_label(
                            r.inset(ui.px(3)),
                            &theme::truncate_chars(&propositions[i].1, 70),
                            palette::INK,
                            Align::Left,
                        );
                    });

                    let nrow = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                    ui.desktop_label(nrow[0], "New prop.", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, nrow[1]);
                    ui.text_field(new_proposition, nrow[1], "New proposition", false, false);

                    let rat_row = hstack(flow.take(ui.px(84)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                    ui.desktop_label(rat_row[0], "Rationale *", palette::MUTED, Align::Left);
                    ui.text_area(rationale, rat_row[1], "Rationale", false);

                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save Link", body_style, primary) {
                        let prop_id = if !new_proposition.text().trim().is_empty() {
                            match workspace.author_proposition(new_proposition.text().trim()) {
                                Ok(p) => p.id,
                                Err(err) => {
                                    error_out = Some(err.to_string());
                                    return;
                                }
                            }
                        } else if let Some(idx) = *selected_prop
                            && let Some((id, _)) = propositions.get(idx)
                        {
                            id.clone()
                        } else {
                            error_out = Some("Pick a proposition or type a new one.".to_owned());
                            return;
                        };
                        let relation = LINK_RELATIONS[*relation_idx % LINK_RELATIONS.len()].1;
                        match workspace.link_evidence_typed(
                            NodeRef::new(NodeKind::Content, content_id.as_str()),
                            relation,
                            NodeRef::new(NodeKind::Proposition, prop_id),
                            rationale.text().trim(),
                        ) {
                            Ok(_) => {
                                action = ModalAction::Toast("Evidence link recorded (enters review queue).".to_owned());
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::NewCharge {
                    templates,
                    selected_template,
                    template_notice,
                    label,
                    citation,
                    grade,
                    posture_idx,
                    elements,
                    save_as_template,
                    tpl_jurisdiction,
                    tpl_pattern_ref,
                    scroll,
                } => {
                    let body_h = (inner.h - ui.px(44)).max(ui.px(120));
                    let body_rect = Rect::new(inner.x, inner.y, inner.w, body_h);
                    let footer_rect =
                        Rect::new(inner.x, inner.y + body_h + ui.px(6), inner.w, ui.px(34));
                    let content_h = ui.px(560);
                    ui.scroll_area(scroll, body_rect, (body_rect.w, content_h), |ui, cr, _| {
                        let mut flow = Flow::down(cr, ui.px(6));
                        let tpl_bar = hstack(
                            flow.take(ui.px(26)),
                            gap,
                            &[Length::FILL, Length::Px(ui.px(164))],
                        );
                        ui.desktop_label(
                            tpl_bar[0],
                            &format!("Office Charge Templates ({} saved)", templates.len()),
                            palette::MUTED,
                            Align::Left,
                        );
                        if theme::btn(ui, tpl_bar[1], "Import JSON Pack...", body_style, neutral) {
                            action = ModalAction::PickChargePackJson;
                        }
                        if !templates.is_empty() {
                            let trow = hstack(
                                flow.take(ui.px(28)),
                                gap,
                                &[Length::Px(ui.px(92)), Length::FILL, Length::Px(ui.px(110))],
                            );
                            ui.desktop_label(trow[0], "Template", palette::MUTED, Align::Left);
                            let idx = selected_template.unwrap_or(0) % templates.len();
                            let tpl = &templates[idx];
                            let tpl_summary = format!(
                                "[{}] {} ({})",
                                tpl.jurisdiction,
                                tpl.label,
                                tpl.citation.as_deref().unwrap_or("no cite")
                            );
                            if theme::btn(ui, trow[1], &tpl_summary, mono, neutral) {
                                *selected_template = Some((idx + 1) % templates.len());
                            }
                            if theme::btn(ui, trow[2], "Apply", body_style, primary) {
                                let chosen = &templates[idx];
                                label.set_text(chosen.label.clone());
                                citation.set_text(chosen.citation.clone().unwrap_or_default());
                                grade.set_text(chosen.default_grade.clone().unwrap_or_default());
                                let joined = chosen
                                    .elements
                                    .iter()
                                    .map(|e| e.text.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                elements.set_text(joined);
                                let eff = match (
                                    chosen.effective_from.as_deref(),
                                    chosen.effective_until.as_deref(),
                                ) {
                                    (Some(f), Some(u)) => format!(" (effective {f} to {u})"),
                                    (Some(f), None) => format!(" (effective from {f})"),
                                    _ => String::new(),
                                };
                                let pat = chosen
                                    .pattern_instruction_ref
                                    .as_deref()
                                    .map(|r| format!(" [{r}]"))
                                    .unwrap_or_default();
                                *template_notice = Some(format!(
                                    "OFFENSE-DATE CHECK{pat}{eff}: Verify statute & pattern jury instructions effective on the alleged offense date."
                                ));
                            }
                        }
                        if let Some(notice) = template_notice.as_deref() {
                            ui.label_styled(
                                flow.take(ui.px(22)),
                                notice,
                                mono,
                                palette::WARN_TEXT,
                                Align::Left,
                            );
                        }

                        let off_row = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::Px(ui.px(92)), Length::FILL],
                        );
                        ui.desktop_label(off_row[0], "Offense *", palette::MUTED, Align::Left);
                        claim_initial_focus(ui, off_row[1]);
                        ui.text_field(label, off_row[1], "Offense", false, false);

                        let cite_link = crate::statute_link::resolve_statute_url(citation.text());
                        let cite_row = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[
                                Length::Px(ui.px(92)),
                                Length::FILL,
                                Length::Px(ui.px(124)),
                            ],
                        );
                        ui.desktop_label(cite_row[0], "Citation", palette::MUTED, Align::Left);
                        ui.text_field(
                            citation,
                            cite_row[1],
                            "e.g. RCW 46.61.502 or 18 U.S.C. § 922(g)(1)",
                            false,
                            false,
                        );
                        if let Some(link) = cite_link
                            && theme::btn(ui, cite_row[2], "Open Statute", mono, neutral)
                        {
                            match crate::statute_link::open_statute_in_browser(&link.url) {
                                Ok(()) => {
                                    action = ModalAction::Toast(format!(
                                        "Opened {} in browser.",
                                        link.source_label
                                    ));
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }

                        let grade_row = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::Px(ui.px(92)), Length::FILL],
                        );
                        ui.desktop_label(grade_row[0], "Grade", palette::MUTED, Align::Left);
                        ui.text_field(grade, grade_row[1], "e.g. Gross Misdemeanor / F5", false, false);

                        let prow = hstack(
                            flow.take(ui.px(26)),
                            gap,
                            &[Length::Px(ui.px(92)), Length::FILL],
                        );
                        ui.desktop_label(prow[0], "Posture", palette::MUTED, Align::Left);
                        let plabels = CHARGE_POSTURES.map(|(l, _)| l);
                        if let Some(i) = ui.segmented(prow[1], &plabels, *posture_idx, mono, neutral, 2)
                        {
                            *posture_idx = i;
                        }
                        ui.desktop_label(
                            flow.take(ui.px(18)),
                            "Elements (one per line)",
                            palette::MUTED,
                            Align::Left,
                        );
                        let er = flow.take(ui.px(140));
                        ui.text_area(elements, er, "One statutory / pattern-instruction element per line", false);

                        ui.checkbox(
                            flow.take(ui.px(24)),
                            save_as_template,
                            "Save charge & elements to Office Charge Templates",
                        );
                        if *save_as_template {
                            let tr = hstack(
                                flow.take(ui.px(28)),
                                gap,
                                &[
                                    Length::Px(ui.px(92)),
                                    Length::Px(ui.px(100)),
                                    Length::Px(ui.px(96)),
                                    Length::FILL,
                                ],
                            );
                            ui.desktop_label(tr[0], "Jurisdiction", palette::MUTED, Align::Left);
                            ui.text_field(tpl_jurisdiction, tr[1], "WA / US", false, false);
                            ui.desktop_label(tr[2], "Pattern Ref", palette::MUTED, Align::Left);
                            ui.text_field(tpl_pattern_ref, tr[3], "e.g. WPIC 92.02", false, false);
                        }
                        if let Some(err) = &error_out {
                            ui.desktop_label(
                                flow.take(ui.px(20)),
                                err,
                                palette::DANGER_TEXT,
                                Align::Left,
                            );
                        }
                    });
                    let btns = hstack(
                        footer_rect,
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Add Charge", body_style, primary) {
                        let parsed_elements: Vec<ProposedElement> = elements
                            .text()
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .map(|line| ProposedElement {
                                id: None,
                                text: line.to_owned(),
                            })
                            .collect();
                        let proposal = ProposedCharge {
                            id: None,
                            label: label.text().trim().to_owned(),
                            citation: opt(citation.text()),
                            posture: CHARGE_POSTURES[*posture_idx % CHARGE_POSTURES.len()].1,
                            grade: opt(grade.text()),
                            elements: parsed_elements.clone(),
                        };
                        match workspace.author_charge_typed(&proposal) {
                            Ok(ch) => {
                                let mut note_msg = format!("Recorded charge '{}'.", ch.label);
                                if *save_as_template && !parsed_elements.is_empty() {
                                    let _ = workspace.save_charge_template(
                                        &ProposedChargeTemplate {
                                            id: None,
                                            jurisdiction: opt(tpl_jurisdiction.text())
                                                .unwrap_or_else(|| "OFFICE".to_owned()),
                                            label: proposal.label.clone(),
                                            citation: proposal.citation.clone(),
                                            default_grade: proposal.grade.clone(),
                                            pattern_instruction_ref: opt(tpl_pattern_ref.text()),
                                            effective_from: None,
                                            effective_until: None,
                                            notes: None,
                                            elements: parsed_elements
                                                .into_iter()
                                                .map(|e| e.text)
                                                .collect(),
                                            author_user_id: String::new(),
                                        },
                                    );
                                    note_msg.push_str(" Saved to Office Charge Templates.");
                                }
                                action = ModalAction::Toast(note_msg);
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::NewPropositionForElement {
                    element_id,
                    element_label,
                    text,
                    assessment_idx,
                    notes,
                } => {
                    let mut flow = Flow::down(inner, ui.px(8));
                    ui.label_styled(
                        flow.take(ui.px(22)),
                        &format!("Element: {}", theme::truncate_chars(element_label, 72)),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    let trow = hstack(
                        flow.take(ui.px(28)),
                        gap,
                        &[Length::Px(ui.px(96)), Length::FILL],
                    );
                    ui.desktop_label(trow[0], "Proposition *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, trow[1]);
                    ui.text_field(
                        text,
                        trow[1],
                        "Factual proposition bearing on this element",
                        false,
                        false,
                    );
                    let arow = hstack(
                        flow.take(ui.px(26)),
                        gap,
                        &[Length::Px(ui.px(96)), Length::FILL],
                    );
                    ui.desktop_label(arow[0], "Direction", palette::MUTED, Align::Left);
                    let assessments = [
                        ("Supports", ElementAssessment::Supports),
                        ("Opposes", ElementAssessment::Opposes),
                        ("Uncertain", ElementAssessment::Uncertain),
                        ("Excluded", ElementAssessment::Excluded),
                    ];
                    let alabels = assessments.map(|(l, _)| l);
                    if let Some(i) =
                        ui.segmented(arow[1], &alabels, *assessment_idx, mono, neutral, 2)
                    {
                        *assessment_idx = i;
                    }
                    let nrow = hstack(
                        flow.take(ui.px(28)),
                        gap,
                        &[Length::Px(ui.px(96)), Length::FILL],
                    );
                    ui.desktop_label(nrow[0], "Rationale", palette::MUTED, Align::Left);
                    ui.text_field(notes, nrow[1], "Optional mapping rationale", false, false);
                    if let Some(err) = &error_out {
                        ui.desktop_label(
                            flow.take(ui.px(20)),
                            err,
                            palette::DANGER_TEXT,
                            Align::Left,
                        );
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(148))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save & Map", body_style, primary) {
                        let prop_text = text.text().trim().to_owned();
                        if prop_text.is_empty() {
                            error_out = Some("Proposition text is required.".to_owned());
                        } else {
                            match workspace.author_proposition(&prop_text) {
                                Ok(prop) => {
                                    let assessment =
                                        assessments[*assessment_idx % assessments.len()].1;
                                    match workspace.map_element_typed(
                                        element_id,
                                        &prop.id,
                                        assessment,
                                        opt(notes.text()).as_deref(),
                                    ) {
                                        Ok(_) => {
                                            action = ModalAction::Toast(
                                                "Proposition recorded and mapped to element."
                                                    .to_owned(),
                                            );
                                            close_now = true;
                                        }
                                        Err(err) => error_out = Some(err.to_string()),
                                    }
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                    }
                }

                ActiveModal::RecordJudgment {
                    matter_id,
                    matter_label,
                    client_id,
                    entered_on,
                    status_idx,
                    counts,
                    incarceration_imposed,
                    incarceration_suspended,
                    supervision_term,
                    fines_and_costs,
                    restitution,
                    calculated_credit_days,
                    credit_granted,
                    close_open_custody,
                    cancel_future_settings,
                    appeal_election_idx,
                    statutory_deadlines,
                    open_appeal_matter,
                    appellate_court_number,
                    scroll,
                } => {
                    let body_h = (inner.h - ui.px(44)).max(ui.px(160));
                    let body_rect = Rect::new(inner.x, inner.y, inner.w, body_h);
                    let footer_rect =
                        Rect::new(inner.x, inner.y + body_h + ui.px(6), inner.w, ui.px(34));
                    let content_h = ui.px(520 + (counts.len() as i32 * 64));
                    let mut add_count_clicked = false;
                    ui.scroll_area(scroll, body_rect, (body_rect.w, content_h), |ui, cr, _| {
                        let mut flow = Flow::down(cr, ui.px(6));
                        ui.desktop_label(
                            flow.take(ui.px(22)),
                            matter_label,
                            palette::INK,
                            Align::Left,
                        );
                        let top = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[
                                Length::Px(ui.px(84)),
                                Length::Px(ui.px(116)),
                                Length::Px(ui.px(68)),
                                Length::FILL,
                            ],
                        );
                        ui.desktop_label(top[0], "Entered *", palette::MUTED, Align::Left);
                        claim_initial_focus(ui, top[1]);
                        ui.text_field(entered_on, top[1], "YYYY-MM-DD", false, false);
                        ui.desktop_label(top[2], "Status", palette::MUTED, Align::Left);
                        let slabels = RESOLUTION_STATUSES.map(|(l, _)| l);
                        if let Some(i) =
                            ui.segmented(top[3], &slabels, *status_idx, mono, neutral, 2)
                        {
                            *status_idx = i;
                        }

                        // Count-by-count grid
                        let hdr = hstack(
                            flow.take(ui.px(24)),
                            gap,
                            &[Length::FILL, Length::Px(ui.px(108))],
                        );
                        ui.desktop_label(
                            hdr[0],
                            &format!("Count-by-Count Dispositions ({})", counts.len()),
                            palette::MUTED,
                            Align::Left,
                        );
                        if theme::btn(ui, hdr[1], "+ Add Count", mono, neutral) {
                            add_count_clicked = true;
                        }
                        for (
                            idx,
                            (
                                ev_id,
                                clabel,
                                orig_stat,
                                amend_stat,
                                amend_grade,
                                manner_idx,
                                terms,
                            ),
                        ) in counts.iter_mut().enumerate()
                        {
                            let r1 = hstack(
                                flow.take(ui.px(26)),
                                ui.px(4),
                                &[
                                    Length::Px(ui.px(46)),
                                    Length::Flex(1.4),
                                    Length::Flex(1.0),
                                    Length::Px(ui.px(164)),
                                ],
                            );
                            let tag = if ev_id.is_some() {
                                format!("Ct {}*", idx + 1)
                            } else {
                                format!("Ct {}", idx + 1)
                            };
                            ui.label_styled(r1[0], &tag, mono, palette::MUTED, Align::Left);
                            ui.text_field(clabel, r1[1], "Count offense", false, false);
                            ui.text_field(orig_stat, r1[2], "Original statute", false, false);
                            let manner =
                                CountDispositionManner::ALL[*manner_idx % CountDispositionManner::ALL.len()];
                            if theme::btn(ui, r1[3], manner.label(), mono, neutral) {
                                *manner_idx = (*manner_idx + 1) % CountDispositionManner::ALL.len();
                            }
                            let r2 = hstack(
                                flow.take(ui.px(26)),
                                ui.px(4),
                                &[
                                    Length::Px(ui.px(46)),
                                    Length::Flex(1.0),
                                    Length::Px(ui.px(88)),
                                    Length::Flex(1.5),
                                ],
                            );
                            ui.label_styled(r2[0], "Amend", mono, palette::MUTED, Align::Left);
                            ui.text_field(amend_stat, r2[1], "Amended statute", false, false);
                            ui.text_field(amend_grade, r2[2], "Grade", false, false);
                            ui.text_field(terms, r2[3], "Count sentence / notes", false, false);
                        }

                        // Aggregate sentence & live custody credit check
                        let s1 = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[
                                Length::Px(ui.px(74)),
                                Length::FILL,
                                Length::Px(ui.px(82)),
                                Length::FILL,
                            ],
                        );
                        ui.desktop_label(s1[0], "Imposed", palette::MUTED, Align::Left);
                        ui.text_field(incarceration_imposed, s1[1], "e.g. 12m jail", false, false);
                        ui.desktop_label(s1[2], "Suspended", palette::MUTED, Align::Left);
                        ui.text_field(incarceration_suspended, s1[3], "e.g. 10m susp", false, false);

                        let s2 = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[
                                Length::Px(ui.px(74)),
                                Length::FILL,
                                Length::Px(ui.px(82)),
                                Length::FILL,
                            ],
                        );
                        ui.desktop_label(s2[0], "Supervision", palette::MUTED, Align::Left);
                        ui.text_field(supervision_term, s2[1], "e.g. 24m prob", false, false);
                        ui.desktop_label(s2[2], "Fines/Rest.", palette::MUTED, Align::Left);
                        ui.text_field(fines_and_costs, s2[3], "Fines & costs", false, false);

                        let r_rest = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::Px(ui.px(74)), Length::FILL],
                        );
                        ui.desktop_label(r_rest[0], "Restitution", palette::MUTED, Align::Left);
                        ui.text_field(restitution, r_rest[1], "Restitution amount / terms", false, false);

                        // Live Custody Credit Sanity Check
                        let cred = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[
                                Length::Px(ui.px(110)),
                                Length::Px(ui.px(92)),
                                Length::FILL,
                            ],
                        );
                        ui.desktop_label(cred[0], "Credit Granted", palette::MUTED, Align::Left);
                        ui.text_field(credit_granted, cred[1], "days", false, false);
                        let calc_text = match opt(credit_granted.text()).and_then(|s| s.parse::<u32>().ok()) {
                            Some(g) if g < *calculated_credit_days => format!(
                                "SHORTCHANGE WARNING: Granted {g}d vs Calculated {}d actual ({}d short!)",
                                *calculated_credit_days,
                                *calculated_credit_days - g
                            ),
                            Some(g) => format!(
                                "Calculated Custody Credit: {}d actual (delta {:+}d)",
                                *calculated_credit_days,
                                i64::from(g) - i64::from(*calculated_credit_days)
                            ),
                            None => format!(
                                "Calculated Custody Credit: {} actual day(s) from custody periods",
                                *calculated_credit_days
                            ),
                        };
                        let calc_color = match opt(credit_granted.text()).and_then(|s| s.parse::<u32>().ok()) {
                            Some(g) if g < *calculated_credit_days => palette::DANGER_TEXT,
                            _ => palette::OK_TEXT,
                        };
                        ui.label_styled(cred[2], &calc_text, mono, calc_color, Align::Left);

                        let flags_row = hstack(
                            flow.take(ui.px(24)),
                            gap,
                            &[Length::FILL, Length::FILL],
                        );
                        ui.checkbox(
                            flags_row[0],
                            close_open_custody,
                            "Close open custody period on entered date",
                        );
                        ui.checkbox(
                            flags_row[1],
                            cancel_future_settings,
                            "Cancel/unlink future settings",
                        );

                        // Flores-Ortega Appeal Election & Statutory Deadlines
                        let arow = hstack(
                            flow.take(ui.px(26)),
                            gap,
                            &[Length::Px(ui.px(110)), Length::FILL],
                        );
                        ui.desktop_label(arow[0], "Appeal Election", palette::MUTED, Align::Left);
                        let alabels = APPEAL_ELECTIONS.map(|(l, _)| l);
                        if let Some(i) =
                            ui.segmented(arow[1], &alabels, *appeal_election_idx, mono, neutral, 2)
                        {
                            *appeal_election_idx = i;
                        }
                        for (enabled, desc, due_field) in statutory_deadlines.iter_mut() {
                            let drow = hstack(
                                flow.take(ui.px(24)),
                                gap,
                                &[Length::FILL, Length::Px(ui.px(114))],
                            );
                            ui.checkbox(drow[0], enabled, desc);
                            ui.text_field(due_field, drow[1], "YYYY-MM-DD", false, false);
                        }
                        let ap_row = hstack(
                            flow.take(ui.px(26)),
                            gap,
                            &[Length::Px(ui.px(240)), Length::FILL],
                        );
                        ui.checkbox(
                            ap_row[0],
                            open_appeal_matter,
                            "Open linked Direct Appeal matter",
                        );
                        if *open_appeal_matter {
                            ui.text_field(
                                appellate_court_number,
                                ap_row[1],
                                "Appellate docket # (optional)",
                                false,
                                false,
                            );
                        }
                        if let Some(err) = &error_out {
                            ui.desktop_label(
                                flow.take(ui.px(20)),
                                err,
                                palette::DANGER_TEXT,
                                Align::Left,
                            );
                        }
                    });
                    if add_count_clicked {
                        counts.push((
                            None,
                            TextFieldState::new(),
                            TextFieldState::new(),
                            TextFieldState::new(),
                            TextFieldState::new(),
                            3usize,
                            TextFieldState::new(),
                        ));
                    }
                    let btns = hstack(
                        footer_rect,
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(164))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Record Judgment", body_style, primary) {
                        let parsed_credit = match opt(credit_granted.text()) {
                            Some(raw) => {
                                if let Ok(days) = raw.parse::<u32>() {
                                    Some(days)
                                } else {
                                    error_out = Some(
                                        "Credit granted must be a whole number of days.".to_owned(),
                                    );
                                    None
                                }
                            }
                            None => None,
                        };
                        if error_out.is_none() {
                            let entered = entered_on.text().trim().to_owned();
                            let target_status =
                                RESOLUTION_STATUSES[*status_idx % RESOLUTION_STATUSES.len()].1;
                            let appeal_election =
                                APPEAL_ELECTIONS[*appeal_election_idx % APPEAL_ELECTIONS.len()].1;
                            let mut prop_counts = Vec::new();
                            let mut summary_parts = Vec::new();
                            for (
                                idx,
                                (
                                    ev_id,
                                    clabel,
                                    orig_stat,
                                    amend_stat,
                                    amend_grade,
                                    manner_idx,
                                    terms,
                                ),
                            ) in counts.iter().enumerate()
                            {
                                let name = clabel.text().trim();
                                if name.is_empty() {
                                    continue;
                                }
                                let manner = CountDispositionManner::ALL
                                    [*manner_idx % CountDispositionManner::ALL.len()];
                                summary_parts.push(format!("Ct {}: {}", idx + 1, manner.label()));
                                prop_counts.push(ProposedCountDisposition {
                                    count_ordinal: u32::try_from(idx + 1).unwrap_or(1),
                                    count_label: name.to_owned(),
                                    original_statute: opt(orig_stat.text()),
                                    original_grade: None,
                                    amended_statute: opt(amend_stat.text()),
                                    amended_grade: opt(amend_grade.text()),
                                    manner,
                                    sentence_terms: opt(terms.text()),
                                    notes: None,
                                    evidence_charge_id: ev_id.clone(),
                                });
                            }
                            let summary = if summary_parts.is_empty() {
                                None
                            } else {
                                Some(summary_parts.join("; "))
                            };
                            let deadlines: Vec<ProposedDeadline> = statutory_deadlines
                                .iter()
                                .filter(|(en, _, due)| *en && !due.text().trim().is_empty())
                                .map(|(_, desc, due)| ProposedDeadline {
                                    id: None,
                                    matter_id: matter_id.clone(),
                                    description: desc.clone(),
                                    due_date: due.text().trim().to_owned(),
                                    origin: DeadlineOrigin::Statutory,
                                    author_user_id: String::new(),
                                })
                                .collect();
                            let draft = MatterResolutionDraft {
                                status: target_status,
                                disposed_on: entered.clone(),
                                disposition_summary: summary.clone(),
                                judgment: Some(ProposedJudgment {
                                    id: None,
                                    matter_id: matter_id.clone(),
                                    entered_on: entered.clone(),
                                    summary,
                                    incarceration_imposed: opt(incarceration_imposed.text()),
                                    incarceration_suspended: opt(incarceration_suspended.text()),
                                    sentence_concurrency: SentenceConcurrency::NotApplicable,
                                    concurrent_with_matter_id: None,
                                    credit_granted_days: parsed_credit,
                                    supervision_term: opt(supervision_term.text()),
                                    supervision_ends_on: None,
                                    fines_and_costs: opt(fines_and_costs.text()),
                                    restitution: opt(restitution.text()),
                                    diversion_review_on: None,
                                    collateral_terms: None,
                                    appeal_rights_advised_on: appeal_election
                                        .map(|_| entered.clone()),
                                    appeal_client_election: appeal_election,
                                    appeal_advice_notes: None,
                                    counts: prop_counts,
                                    author_user_id: String::new(),
                                }),
                                close_open_custody: *close_open_custody,
                                cancel_future_appearances: *cancel_future_settings,
                                deadlines,
                                author_user_id: String::new(),
                            };
                            match workspace.resolve_matter(matter_id, &draft) {
                                Ok(_) => {
                                    if *open_appeal_matter {
                                        let _ = workspace.open_appeal_matter_linked(
                                            matter_id,
                                            client_id,
                                            &format!("Appeal — {matter_label}"),
                                            opt(appellate_court_number.text()).as_deref(),
                                            &entered,
                                        );
                                    }
                                    action = ModalAction::Toast(
                                        "Judgment & count dispositions recorded (linked kernel counts synced)."
                                            .to_owned(),
                                    );
                                    close_now = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                    }
                }

                ActiveModal::CrossChapters {
                    witness_entity_id,
                    witness_name,
                    new_title,
                    new_goal,
                    selected_chapter_id,
                    new_line_statement,
                    new_line_tactic,
                    anchor_options,
                    anchor_idx,
                    scroll,
                } => {
                    let plan = workspace.cross_examination_plan(witness_entity_id).ok();
                    let body_h = (inner.h - ui.px(44)).max(ui.px(160));
                    let body_rect = Rect::new(inner.x, inner.y, inner.w, body_h);
                    let footer_rect =
                        Rect::new(inner.x, inner.y + body_h + ui.px(6), inner.w, ui.px(34));
                    let total_lines: usize = plan
                        .as_ref()
                        .map_or(0, |p| p.chapters.iter().map(|c| c.lines.len()).sum());
                    let total_ch = plan.as_ref().map_or(0, |p| p.chapters.len());
                    let content_h = ui.px(260 + (total_ch as i32 * 56) + (total_lines as i32 * 30));

                    ui.scroll_area(scroll, body_rect, (body_rect.w, content_h), |ui, cr, _| {
                        let mut flow = Flow::down(cr, ui.px(6));
                        ui.desktop_label(
                            flow.take(ui.px(22)),
                            &format!(
                                "Witness: {witness_name} — Pozner & Dodd § 10.08 Chapters (Privileged)"
                            ),
                            palette::DANGER_TEXT,
                            Align::Left,
                        );
                        // Add chapter bar
                        let add_ch = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::Flex(1.2), Length::Flex(1.4), Length::Px(ui.px(110))],
                        );
                        ui.text_field(new_title, add_ch[0], "New chapter title", false, false);
                        ui.text_field(new_goal, add_ch[1], "Chapter goal (optional)", false, false);
                        if theme::btn(ui, add_ch[2], "+ Chapter", body_style, primary) {
                            match workspace.create_cross_chapter(
                                witness_entity_id,
                                new_title.text(),
                                opt(new_goal.text()).as_deref(),
                            ) {
                                Ok(cid) => {
                                    *selected_chapter_id = Some(cid);
                                    new_title.clear();
                                    new_goal.clear();
                                    error_out = None;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }

                        if let Some(plan) = &plan {
                            let all_ids: Vec<String> =
                                plan.chapters.iter().map(|c| c.id.clone()).collect();
                            for (cidx, ch) in plan.chapters.iter().enumerate() {
                                let is_sel = selected_chapter_id.as_deref() == Some(ch.id.as_str());
                                let crow = hstack(
                                    flow.take(ui.px(28)),
                                    ui.px(4),
                                    &[
                                        Length::FILL,
                                        Length::Px(ui.px(44)),
                                        Length::Px(ui.px(52)),
                                        Length::Px(ui.px(56)),
                                    ],
                                );
                                let ch_btn_style = if is_sel { primary } else { neutral };
                                if theme::btn(
                                    ui,
                                    crow[0],
                                    &format!(
                                        "Ch {}: {} ({} lines)",
                                        ch.ordinal,
                                        ch.title,
                                        ch.lines.len()
                                    ),
                                    body_style,
                                    ch_btn_style,
                                ) {
                                    *selected_chapter_id = Some(ch.id.clone());
                                }
                                if cidx > 0 && theme::btn(ui, crow[1], "Up", mono, neutral) {
                                    let mut reordered = all_ids.clone();
                                    reordered.swap(cidx - 1, cidx);
                                    let _ = workspace
                                        .reorder_cross_chapters(witness_entity_id, &reordered);
                                }
                                if cidx + 1 < all_ids.len()
                                    && theme::btn(ui, crow[2], "Down", mono, neutral)
                                {
                                    let mut reordered = all_ids.clone();
                                    reordered.swap(cidx, cidx + 1);
                                    let _ = workspace
                                        .reorder_cross_chapters(witness_entity_id, &reordered);
                                }
                                if theme::btn(ui, crow[3], "Del", mono, theme::danger_button()) {
                                    let _ = workspace.delete_cross_chapter(&ch.id);
                                    if is_sel {
                                        *selected_chapter_id = None;
                                    }
                                }
                                for line in &ch.lines {
                                    let lrow = hstack(
                                        flow.take(ui.px(24)),
                                        ui.px(4),
                                        &[Length::FILL, Length::Px(ui.px(44))],
                                    );
                                    let anchor = match (&line.source, &line.locator) {
                                        (Some(s), Some(l)) => format!(" [{s} @ {l}]"),
                                        _ => " [framing]".to_owned(),
                                    };
                                    ui.label_styled(
                                        lrow[0],
                                        &format!(
                                            "  {}. {}{anchor}",
                                            line.ordinal,
                                            theme::truncate_chars(&line.leading_statement, 64)
                                        ),
                                        mono,
                                        palette::INK,
                                        Align::Left,
                                    );
                                    if theme::btn(ui, lrow[1], "x", mono, neutral) {
                                        let _ = workspace.delete_cross_chapter_line(&line.id);
                                    }
                                }
                            }
                        }

                        // Add leading-fact line to selected chapter
                        if let Some(ch_id) = selected_chapter_id.clone() {
                            ui.desktop_label(
                                flow.take(ui.px(20)),
                                "Add Leading-Fact Line to Selected Chapter",
                                palette::MUTED,
                                Align::Left,
                            );
                            let lr1 = hstack(
                                flow.take(ui.px(28)),
                                gap,
                                &[Length::Flex(1.5), Length::Flex(1.0)],
                            );
                            ui.text_field(
                                new_line_statement,
                                lr1[0],
                                "One short leading statement...",
                                false,
                                false,
                            );
                            ui.text_field(
                                new_line_tactic,
                                lr1[1],
                                "Tactic / loop cue (optional)",
                                false,
                                false,
                            );
                            let lr2 = hstack(
                                flow.take(ui.px(28)),
                                gap,
                                &[Length::FILL, Length::Px(ui.px(110))],
                            );
                            let a_idx = *anchor_idx % anchor_options.len().max(1);
                            let a_label = anchor_options
                                .get(a_idx)
                                .map_or("Framing (no source)", |(_, lbl)| lbl.as_str());
                            if theme::btn(ui, lr2[0], &format!("Source: {a_label}"), mono, neutral) {
                                *anchor_idx = (a_idx + 1) % anchor_options.len().max(1);
                            }
                            if theme::btn(ui, lr2[1], "+ Add Line", body_style, primary) {
                                let cid = anchor_options
                                    .get(a_idx)
                                    .and_then(|(id, _)| id.as_deref());
                                match workspace.add_cross_chapter_line(
                                    &ch_id,
                                    new_line_statement.text(),
                                    cid,
                                    opt(new_line_tactic.text()).as_deref(),
                                ) {
                                    Ok(_) => {
                                        new_line_statement.clear();
                                        new_line_tactic.clear();
                                        error_out = None;
                                    }
                                    Err(err) => error_out = Some(err.to_string()),
                                }
                            }
                        }
                        if let Some(err) = &error_out {
                            ui.desktop_label(
                                flow.take(ui.px(20)),
                                err,
                                palette::DANGER_TEXT,
                                Align::Left,
                            );
                        }
                    });

                    let btns = hstack(
                        footer_rect,
                        gap,
                        &[Length::Px(ui.px(210)), Length::FILL, Length::Px(ui.px(96))],
                    );
                    if theme::btn(ui, btns[0], "Print § 10.08 Cross Plan", body_style, primary) {
                        match super::matter::open_printable_cross_plan(workspace, witness_entity_id)
                        {
                            Ok(path) => {
                                action = ModalAction::Toast(format!(
                                    "Opened cross plan: {}",
                                    path.display()
                                ));
                            }
                            Err(err) => error_out = Some(err),
                        }
                    }
                    if theme::btn(ui, btns[2], "Close", body_style, neutral) {
                        close_now = true;
                    }
                }

                ActiveModal::MatterChecklist {
                    matter_id,
                    matter_label,
                    client_id,
                    has_evidence_case,
                    stage_templates,
                    stage_idx,
                    custom_label,
                    scroll,
                } => {
                    let items = workspace.matter_checklist(matter_id).unwrap_or_default();
                    let body_h = (inner.h - ui.px(44)).max(ui.px(160));
                    let body_rect = Rect::new(inner.x, inner.y, inner.w, body_h);
                    let footer_rect =
                        Rect::new(inner.x, inner.y + body_h + ui.px(6), inner.w, ui.px(34));
                    let content_h = ui.px(180 + (items.len() as i32 * 56));
                    ui.scroll_area(scroll, body_rect, (body_rect.w, content_h), |ui, cr, _| {
                        let mut flow = Flow::down(cr, ui.px(6));
                        ui.desktop_label(
                            flow.take(ui.px(22)),
                            &format!(
                                "{matter_label} — Opt-In Procedural Memory Aids (Zero Scores)"
                            ),
                            palette::INK,
                            Align::Left,
                        );
                        if !stage_templates.is_empty() {
                            let srow = hstack(
                                flow.take(ui.px(28)),
                                gap,
                                &[Length::FILL, Length::Px(ui.px(136))],
                            );
                            let idx = *stage_idx % stage_templates.len();
                            let st = &stage_templates[idx];
                            if theme::btn(
                                ui,
                                srow[0],
                                &format!("Stage: {} ({} items)", st.stage_label, st.items.len()),
                                body_style,
                                neutral,
                            ) {
                                *stage_idx = (idx + 1) % stage_templates.len();
                            }
                            if theme::btn(ui, srow[1], "+ Apply Stage", body_style, primary) {
                                match workspace.apply_checklist_stage(matter_id, &st.stage_key) {
                                    Ok(n) => {
                                        action = ModalAction::Toast(format!(
                                            "Added {n} procedural item(s) from '{}'.",
                                            st.stage_label
                                        ));
                                    }
                                    Err(err) => error_out = Some(err.to_string()),
                                }
                            }
                        }
                        let crow = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::FILL, Length::Px(ui.px(116))],
                        );
                        ui.text_field(
                            custom_label,
                            crow[0],
                            "Add custom procedural step...",
                            false,
                            false,
                        );
                        if theme::btn(ui, crow[1], "+ Custom Step", body_style, neutral) {
                            match workspace.add_checklist_item(&ProposedChecklistItem {
                                matter_id: matter_id.clone(),
                                stage_key: "custom".to_owned(),
                                stage_label: "Custom Procedural Steps".to_owned(),
                                label: custom_label.text().trim().to_owned(),
                                status: ChecklistItemStatus::Open,
                                note: None,
                                suggested_mention: None,
                                actor_user_id: String::new(),
                                updated_on: None,
                            }) {
                                Ok(_) => {
                                    custom_label.clear();
                                    error_out = None;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }

                        if items.is_empty() {
                            ui.desktop_label(
                                flow.take(ui.px(24)),
                                "No checklist stages applied to this matter yet. Pick a stage above to opt in.",
                                palette::MUTED,
                                Align::Left,
                            );
                        } else {
                            for item in &items {
                                let r1 = hstack(
                                    flow.take(ui.px(24)),
                                    ui.px(4),
                                    &[
                                        Length::FILL,
                                        Length::Px(ui.px(52)),
                                        Length::Px(ui.px(52)),
                                        Length::Px(ui.px(46)),
                                    ],
                                );
                                let color = match item.status.as_str() {
                                    "done" => palette::OK_TEXT,
                                    "not_applicable" => palette::MUTED,
                                    _ => palette::INK,
                                };
                                ui.label_styled(
                                    r1[0],
                                    &format!("[{}] {}", item.stage_label, item.label),
                                    mono,
                                    color,
                                    Align::Left,
                                );
                                let st_btn = |cur: bool| if cur { primary } else { neutral };
                                if theme::btn(
                                    ui,
                                    r1[1],
                                    "Open",
                                    mono,
                                    st_btn(item.status == "open"),
                                ) {
                                    let _ = workspace.set_checklist_item_status(
                                        &item.id,
                                        ChecklistItemStatus::Open,
                                        None,
                                    );
                                }
                                if theme::btn(
                                    ui,
                                    r1[2],
                                    "Done",
                                    mono,
                                    st_btn(item.status == "done"),
                                ) {
                                    let _ = workspace.set_checklist_item_status(
                                        &item.id,
                                        ChecklistItemStatus::Done,
                                        None,
                                    );
                                }
                                if theme::btn(
                                    ui,
                                    r1[3],
                                    "N/A",
                                    mono,
                                    st_btn(item.status == "not_applicable"),
                                ) {
                                    let _ = workspace.set_checklist_item_status(
                                        &item.id,
                                        ChecklistItemStatus::NotApplicable,
                                        None,
                                    );
                                }

                                // One-click spawn actions
                                let r2 = hstack(
                                    flow.take(ui.px(22)),
                                    ui.px(4),
                                    &[
                                        Length::Px(ui.px(88)),
                                        Length::Px(ui.px(70)),
                                        Length::Px(ui.px(110)),
                                        Length::Px(ui.px(96)),
                                        Length::FILL,
                                    ],
                                );
                                if theme::btn(ui, r2[0], "+ Deadline", mono, neutral) {
                                    action = ModalAction::OpenNewDeadline(matter_id.clone());
                                    close_now = true;
                                }
                                if theme::btn(ui, r2[1], "+ Alert", mono, neutral) {
                                    action = ModalAction::OpenAddAlert(client_id.clone());
                                    close_now = true;
                                }
                                let note_btn = item
                                    .suggested_mention
                                    .as_deref()
                                    .map_or_else(|| "+ Note".to_owned(), |m| format!("+ @{m}"));
                                if theme::btn(ui, r2[2], &note_btn, mono, neutral) {
                                    let prefill = match item.suggested_mention.as_deref() {
                                        Some(m) => format!("@{m} {}", item.label),
                                        None => item.label.clone(),
                                    };
                                    action = ModalAction::OpenQuickNote {
                                        scope: NoteScope::Matter,
                                        subject_id: matter_id.clone(),
                                        subject_label: matter_label.clone(),
                                        prefill,
                                    };
                                    close_now = true;
                                }
                                if *has_evidence_case
                                    && theme::btn(ui, r2[3], "+ Case Issue", mono, neutral)
                                {
                                    action = ModalAction::OpenNewIssue {
                                        title_prefill: item.label.clone(),
                                    };
                                    close_now = true;
                                }
                                ui.label_styled(
                                    r2[4],
                                    &format!("{} ({})", item.updated_by, item.updated_on),
                                    mono,
                                    palette::MUTED,
                                    Align::Right,
                                );
                            }
                        }
                        if let Some(err) = &error_out {
                            ui.desktop_label(
                                flow.take(ui.px(20)),
                                err,
                                palette::DANGER_TEXT,
                                Align::Left,
                            );
                        }
                    });
                    let btns = hstack(footer_rect, gap, &[Length::FILL, Length::Px(ui.px(96))]);
                    if theme::btn(ui, btns[1], "Close", body_style, neutral) {
                        close_now = true;
                    }
                }

                ActiveModal::MentionTriage {
                    tag_idx,
                    active_only,
                    scroll,
                } => {
                    let tags: [(&str, Option<MentionTag>); 5] = [
                        ("All", None),
                        ("@investigator", Some(MentionTag::Investigator)),
                        ("@socialwork", Some(MentionTag::SocialWork)),
                        ("@immigration", Some(MentionTag::Immigration)),
                        ("@supervisor", Some(MentionTag::Supervisor)),
                    ];
                    let top = hstack(
                        Rect::new(inner.x, inner.y, inner.w, ui.px(28)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(164))],
                    );
                    let tlabels = tags.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(top[0], &tlabels, *tag_idx, mono, neutral, 2) {
                        *tag_idx = i;
                    }
                    ui.checkbox(top[1], active_only, "Active matters only");

                    let rows = workspace
                        .open_mention_triage(tags[*tag_idx % tags.len()].1, *active_only)
                        .unwrap_or_default();
                    let list_rect = Rect::new(
                        inner.x,
                        inner.y + ui.px(36),
                        inner.w,
                        (inner.h - ui.px(78)).max(ui.px(100)),
                    );
                    let heights = vec![ui.px(44); rows.len().max(1)];
                    ui.scroll_list(scroll, list_rect, &heights, |ui, i, r| {
                        if rows.is_empty() {
                            ui.desktop_label(
                                r,
                                "No open @mention notes match this filter.",
                                palette::MUTED,
                                Align::Left,
                            );
                            return;
                        }
                        let item = &rows[i];
                        let cols = hstack(r.inset(ui.px(2)), gap, &[Length::FILL, Length::Px(ui.px(88))]);
                        let who = item
                            .matter_caption
                            .as_deref()
                            .map_or_else(
                                || item.client_name.clone(),
                                |cap| format!("{} — {cap}", item.client_name),
                            );
                        let line = format!(
                            "@{} [{}] {} ({}) — {}",
                            item.tag,
                            item.date,
                            who,
                            item.author,
                            theme::truncate_chars(&item.body, 88)
                        );
                        ui.label_styled(cols[0], &line, mono, palette::INK, Align::Left);
                        if let Some(mid) = &item.matter_id
                            && theme::btn(ui, cols[1], "Open", mono, neutral)
                        {
                            action = ModalAction::OpenMatter(mid.clone());
                            close_now = true;
                        }
                    });
                    let footer = hstack(
                        Rect::new(inner.x, inner.bottom() - ui.px(32), inner.w, ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96))],
                    );
                    if theme::btn(ui, footer[1], "Close", body_style, neutral) {
                        close_now = true;
                    }
                }

                ActiveModal::ReferenceBinder {
                    folder,
                    entries,
                    filter,
                    selected_idx,
                    viewer,
                    list_scroll,
                } => {
                    viewer.poll();
                    let top = hstack(
                        Rect::new(inner.x, inner.y, inner.w, ui.px(28)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(132))],
                    );
                    let folder_text = folder.as_ref().map_or_else(
                        || "No local reference folder pinned yet (never touches evidence.sqlite)".to_owned(),
                        |p| format!("Reference Folder: {}", p.display()),
                    );
                    ui.label_styled(top[0], &folder_text, mono, palette::MUTED, Align::Left);
                    if theme::btn(ui, top[1], "Choose Folder...", body_style, primary) {
                        action = ModalAction::PickReferenceFolder;
                    }

                    let split_rect = Rect::new(
                        inner.x,
                        inner.y + ui.px(34),
                        inner.w,
                        (inner.h - ui.px(74)).max(ui.px(160)),
                    );
                    let cols = hstack(split_rect, gap, &[Length::Px(ui.px(260)), Length::FILL]);
                    let left_rows = vstack(cols[0], ui.px(6), &[Length::Px(ui.px(28)), Length::FILL]);
                    ui.text_field(filter, left_rows[0], "Filter reference PDFs...", false, false);
                    let q = filter.text().trim().to_ascii_lowercase();
                    let visible: Vec<(usize, &ReferenceBinderEntry)> = entries
                        .iter()
                        .enumerate()
                        .filter(|(_, e)| {
                            q.is_empty() || e.relative_label.to_ascii_lowercase().contains(&q)
                        })
                        .collect();
                    let heights = vec![ui.px(28); visible.len().max(1)];
                    ui.scroll_list(list_scroll, left_rows[1], &heights, |ui, i, r| {
                        if visible.is_empty() {
                            ui.desktop_label(
                                r,
                                "No PDFs in pinned folder.",
                                palette::MUTED,
                                Align::Left,
                            );
                            return;
                        }
                        let (orig_idx, entry) = visible[i];
                        let st = if *selected_idx == Some(orig_idx) {
                            primary
                        } else {
                            neutral
                        };
                        if theme::btn(ui, r, &entry.relative_label, mono, st) {
                            *selected_idx = Some(orig_idx);
                            viewer.show(entry.path.clone(), 1, None, false);
                        }
                    });
                    let pdf_panel = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);
                    if let super::pdf_viewer::PdfViewerAction::OpenExternal =
                        viewer.draw(ui, pdf_panel)
                        && let Some(p) = viewer.path()
                    {
                        let _ = theme::open_external(p);
                    }

                    let footer = hstack(
                        Rect::new(inner.x, inner.bottom() - ui.px(32), inner.w, ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96))],
                    );
                    if theme::btn(ui, footer[1], "Close", body_style, neutral) {
                        close_now = true;
                    }
                }

                ActiveModal::NewIssue {
                    kind_idx,
                    title,
                    body,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    let krow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(74)), Length::FILL]);
                    ui.desktop_label(krow[0], "Kind", palette::MUTED, Align::Left);
                    let klabels = ADVOCACY_KINDS.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(krow[1], &klabels, *kind_idx, mono, neutral, 2) {
                        *kind_idx = i;
                    }
                    let trow = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(74)), Length::FILL]);
                    ui.desktop_label(trow[0], "Title *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, trow[1]);
                    ui.text_field(title, trow[1], "Title", false, false);

                    let br = flow.take(ui.px(180));
                    ui.text_area(body, br, "Analysis / notes", false);
                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(136))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save", body_style, primary) {
                        let kind = ADVOCACY_KINDS[*kind_idx % ADVOCACY_KINDS.len()].1;
                        match workspace.author_advocacy_typed(kind, title.text().trim(), body.text().trim()) {
                            Ok(_) => {
                                action = ModalAction::Toast("Privileged issue saved.".to_owned());
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::AddContact {
                    client_id,
                    client_name,
                    kind_idx,
                    value,
                    label,
                } => {
                    let mut flow = Flow::down(inner, ui.px(8));
                    ui.desktop_label(flow.take(ui.px(20)), client_name, palette::INK, Align::Left);
                    let krow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(74)), Length::FILL]);
                    ui.desktop_label(krow[0], "Type", palette::MUTED, Align::Left);
                    let klabels = CONTACT_KINDS.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(krow[1], &klabels, *kind_idx, mono, neutral, 2) {
                        *kind_idx = i;
                    }
                    for (idx, (lbl, field, ph)) in [
                        ("Value *", &mut *value, "Phone, email, or address"),
                        ("Label", &mut *label, "Label"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let cols = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(74)), Length::FILL]);
                        ui.desktop_label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }
                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(120))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Add Contact", body_style, primary) {
                        let kind = CONTACT_KINDS[*kind_idx % CONTACT_KINDS.len()].1;
                        match workspace.add_client_contact(
                            client_id,
                            &ProposedClientContact {
                                kind,
                                value: value.text().trim().to_owned(),
                                label: opt(label.text()),
                                is_primary: false,
                            },
                        ) {
                            Ok(_) => {
                                action = ModalAction::Toast("Client contact added.".to_owned());
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::ReviseNote { note_id, body } => {
                    let rows = vstack(
                        inner,
                        gap,
                        &[Length::FILL, Length::Px(ui.px(20)), Length::Px(ui.px(32))],
                    );
                    claim_initial_focus(ui, rows[0]);
                    ui.text_area(body, rows[0], "Note", false);
                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[1], err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        rows[2],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(132))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save Revision", body_style, primary) {
                        match workspace.revise_office_note(note_id, body.text().trim()) {
                            Ok(rev) => {
                                action = ModalAction::Toast(format!("Saved note revision v{}.", rev.version));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::EditField {
                    target,
                    line,
                    prose,
                } => {
                    let is_prose = target.is_prose();
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::FILL,
                            Length::Px(ui.px(20)),
                            Length::Px(ui.px(20)),
                            Length::Px(ui.px(32)),
                        ],
                    );
                    claim_initial_focus(ui, rows[0]);
                    // Enter saves a one-line field. In prose it is a line
                    // break, so prose saves on Ctrl+Enter like every note.
                    let enter = ui.input.keys().contains(&KeyInput::Enter);
                    let submit_key = if is_prose {
                        enter && ui.input.modifiers().control
                    } else {
                        enter
                    };
                    if is_prose {
                        ui.text_area(prose, rows[0], target.label(), false);
                    } else {
                        let field = vstack(rows[0], 0, &[Length::Px(ui.px(28)), Length::FILL])[0];
                        ui.text_field(line, field, target.label(), false, false);
                    }
                    ui.desktop_label(
                        rows[1],
                        "Leave it blank to clear the field.",
                        palette::MUTED,
                        Align::Left,
                    );
                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[2], err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        rows[3],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(96))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if submit_key || theme::btn(ui, btns[2], "Save", body_style, primary) {
                        let value = if is_prose { prose.text() } else { line.text() };
                        match workspace.edit_sheet_field(target, value.trim()) {
                            Ok(()) => {
                                action = ModalAction::Toast(format!("{} saved.", target.label()));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::AddAlert { client_id, text } => {
                    let mut flow = Flow::down(inner, ui.px(8));
                    let field = flow.take(ui.px(28));
                    claim_initial_focus(ui, field);
                    let enter = ui.input.keys().contains(&KeyInput::Enter);
                    ui.text_field(text, field, "What should be seen first?", false, false);
                    // Quick-picks fill the field; they are a starting list,
                    // and anything typed is just as much an alert.
                    for chunk in ALERT_SUGGESTIONS.chunks(3) {
                        let cols = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::Flex(1.0), Length::Flex(1.0), Length::Flex(1.0)],
                        );
                        for (slot, suggestion) in chunk.iter().enumerate() {
                            if theme::btn(ui, cols[slot], suggestion, body_style, neutral) {
                                text.set_text(*suggestion);
                            }
                        }
                    }
                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(110))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if enter || theme::btn(ui, btns[2], "Add Alert", body_style, primary) {
                        match workspace.add_alert(client_id, text.text()) {
                            Ok(_) => {
                                action = ModalAction::Toast("Alert added.".to_owned());
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::CustodyPeriod {
                    matter_id,
                    open_period,
                    began,
                    ended,
                } => {
                    let mut flow = Flow::down(inner, ui.px(8));
                    let enter = ui.input.keys().contains(&KeyInput::Enter);
                    if let Some((_, since)) = open_period {
                        ui.desktop_label(
                            flow.take(ui.px(20)),
                            &format!("Held since {since}."),
                            palette::INK,
                            Align::Left,
                        );
                    } else {
                        let cols = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[Length::Px(ui.px(110)), Length::FILL],
                        );
                        ui.desktop_label(cols[0], "First day held", palette::MUTED, Align::Left);
                        claim_initial_focus(ui, cols[1]);
                        ui.text_field(began, cols[1], "YYYY-MM-DD", false, false);
                    }
                    let cols = hstack(
                        flow.take(ui.px(28)),
                        gap,
                        &[Length::Px(ui.px(110)), Length::FILL],
                    );
                    ui.desktop_label(cols[0], "Last day held", palette::MUTED, Align::Left);
                    if open_period.is_some() {
                        claim_initial_focus(ui, cols[1]);
                    }
                    ui.text_field(ended, cols[1], "YYYY-MM-DD, or blank if still in", false, false);
                    ui.desktop_label(
                        flow.take(ui.px(20)),
                        "Credit counts the days actually held, both ends included.",
                        palette::MUTED,
                        Align::Left,
                    );
                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(96))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if enter || theme::btn(ui, btns[2], "Save", body_style, primary) {
                        let saved = match open_period {
                            Some((period_id, _)) => {
                                workspace.close_custody_period(period_id, ended.text())
                            }
                            None => workspace
                                .open_custody_period(matter_id, began.text(), opt(ended.text()).as_deref())
                                .map(|_| ()),
                        };
                        match saved {
                            Ok(()) => {
                                action = ModalAction::Toast("Custody period saved.".to_owned());
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }

                ActiveModal::DeepAnalysis {
                    productions,
                    production_idx,
                    candidates,
                    visual_candidates,
                    visual_readiness,
                    diarize_candidates,
                    diarization_readiness,
                    scene_ocr_candidates,
                    ocr_readiness,
                    acoustic_candidates,
                    acoustic_readiness,
                    caption_candidates,
                    caption_readiness,
                    scroll,
                } => {
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::Px(ui.px(36)), // Top one-click Run All Overnight bar
                            Length::Px(ui.px(24)), // Section 1 header (Audio Sync)
                            Length::Px(ui.px(28)), // Production cycle + All/None buttons
                            Length::FILL,          // Candidate checklist
                            Length::Px(ui.px(30)), // Run Audio Sync row
                            Length::Px(ui.px(62)), // Section 2: Visual Finder indexing
                            Length::Px(ui.px(62)), // Section 3: Anonymous Speaker Diarization
                            Length::Px(ui.px(62)), // Section 4: Scene-Text OCR
                            Length::Px(ui.px(62)), // Section 5: Acoustic Events
                            Length::Px(ui.px(62)), // Section 6: VLM Scene Skim
                            Length::Px(ui.px(18)), // Error line
                            Length::Px(ui.px(32)), // Footer
                        ],
                    );

                    // Top bar: One-Click Run All Overnight Passes
                    let all_bar = hstack(rows[0], gap, &[Length::FILL, Length::Px(ui.px(210))]);
                    ui.desktop_label(
                        all_bar[0],
                        "Queue all ready overnight passes in sequence for the selected scope:",
                        palette::MUTED,
                        Align::Left,
                    );
                    if theme::btn(
                        ui,
                        all_bar[1],
                        "Run All Overnight Passes",
                        body_style,
                        primary,
                    ) {
                        let filter_id = productions
                            .get(*production_idx)
                            .and_then(|(id, _)| id.as_deref());
                        let sync_ids: Vec<String> = candidates
                            .iter()
                            .filter(|(_, checked)| *checked)
                            .map(|(row, _)| row.source_id.clone())
                            .collect();
                        match workspace.enqueue_overnight_suite(filter_id, &sync_ids) {
                            Ok(passes) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued overnight passes: {}",
                                    passes.join(", ")
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    // Section 1: Multi-Camera Audio Sync (Zero Models)
                    let hdr = hstack(rows[1], gap, &[Length::Px(ui.px(110)), Length::FILL]);
                    theme::status_badge(ui, hdr[0], "READY (CPU)", BadgeTone::Ok);
                    ui.desktop_label(
                        hdr[1],
                        "Multi-Camera Audio Sync (full-overlap FFT, zero neural models)",
                        palette::INK,
                        Align::Left,
                    );

                    let prod_label = productions
                        .get(*production_idx)
                        .map_or("All productions", |(_, label)| label.as_str());
                    let controls = hstack(
                        rows[2],
                        ui.px(6),
                        &[
                            Length::FILL,
                            Length::Px(ui.px(82)),
                            Length::Px(ui.px(82)),
                        ],
                    );
                    if theme::btn(
                        ui,
                        controls[0],
                        &format!("Scope: {}", theme::truncate_chars(prod_label, 38)),
                        body_style,
                        neutral,
                    ) && !productions.is_empty()
                    {
                        *production_idx = (*production_idx + 1) % productions.len();
                        let filter_id = productions[*production_idx].0.as_deref();
                        *candidates = workspace
                            .sync_candidates(filter_id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|row| (row, true))
                            .collect();
                        *visual_candidates = workspace
                            .visual_index_candidates(filter_id)
                            .unwrap_or_default();
                        *diarize_candidates = workspace
                            .diarize_candidates(filter_id)
                            .unwrap_or_default();
                        *scene_ocr_candidates = workspace
                            .scene_ocr_candidates(filter_id)
                            .unwrap_or_default();
                        *acoustic_candidates = workspace
                            .acoustic_event_candidates(filter_id)
                            .unwrap_or_default();
                        *caption_candidates = workspace
                            .caption_candidates(filter_id)
                            .unwrap_or_default();
                        error_out = None;
                    }
                    if theme::btn(ui, controls[1], "Select All", body_style, neutral) {
                        for (_, checked) in candidates.iter_mut() {
                            *checked = true;
                        }
                    }
                    if theme::btn(ui, controls[2], "None", body_style, neutral) {
                        for (_, checked) in candidates.iter_mut() {
                            *checked = false;
                        }
                    }

                    let list_panel = ui.flat_panel(rows[3], palette::PANEL, palette::EDGE, false);
                    if candidates.is_empty() {
                        ui.desktop_label(
                            list_panel.inset(ui.px(10)),
                            "No audio or video recordings with local paths in this scope.",
                            palette::MUTED,
                            Align::Left,
                        );
                    } else {
                        let heights = vec![ui.px(32); candidates.len()];
                        let mut toggled: Option<usize> = None;
                        ui.scroll_list(scroll, list_panel, &heights, |ui, i, r| {
                            let (row, checked) = &candidates[i];
                            if ui.input.hovering(r) {
                                ui.painter.fill_rect(r, palette::HOVER);
                            }
                            if ui.input.take_click(r) {
                                toggled = Some(i);
                            }
                            let cols = hstack(
                                r.inset(ui.px(4)),
                                ui.px(6),
                                &[
                                    Length::Px(ui.px(28)),
                                    Length::Px(ui.px(64)),
                                    Length::FILL,
                                    Length::Px(ui.px(130)),
                                ],
                            );
                            ui.label_styled(
                                cols[0],
                                if *checked { "[x]" } else { "[ ]" },
                                mono,
                                if *checked {
                                    palette::ACCENT
                                } else {
                                    palette::MUTED
                                },
                                Align::Left,
                            );
                            theme::status_badge(ui, cols[1], &row.source_kind, BadgeTone::Neutral);
                            ui.desktop_label(
                                cols[2],
                                &theme::truncate_chars(&row.logical_name, 42),
                                palette::INK,
                                Align::Left,
                            );
                            ui.label_styled(
                                cols[3],
                                &theme::truncate_chars(&row.production_label, 18),
                                mono,
                                palette::MUTED,
                                Align::Right,
                            );
                        });
                        if let Some(i) = toggled
                            && let Some((_, checked)) = candidates.get_mut(i)
                        {
                            *checked = !*checked;
                        }
                    }

                    let selected_ids: Vec<String> = candidates
                        .iter()
                        .filter(|(_, checked)| *checked)
                        .map(|(row, _)| row.source_id.clone())
                        .collect();
                    let pair_count = selected_ids.len().saturating_mul(selected_ids.len().saturating_sub(1)) / 2;
                    let sync_bar = hstack(
                        rows[4],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(164))],
                    );
                    ui.label_styled(
                        sync_bar[0],
                        &format!(
                            "{} recording(s) selected ({pair_count} pair(s); skips already-synced & silent)",
                            selected_ids.len()
                        ),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    if theme::btn(ui, sync_bar[1], "Run Audio Sync", body_style, primary) {
                        let filter_id = productions
                            .get(*production_idx)
                            .and_then(|(id, _)| id.as_deref());
                        match workspace.enqueue_video_sync(filter_id, &selected_ids) {
                            Ok(_) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued multi-camera audio sync across {} recordings.",
                                    selected_ids.len()
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    // Section 2: Visual Finder Indexing (SigLIP 2 base 384)
                    let vf_panel = ui.flat_panel(rows[5], palette::PANEL, palette::EDGE, false);
                    let vf_rows = vstack(
                        vf_panel.inset(ui.px(6)),
                        ui.px(4),
                        &[Length::Px(ui.px(22)), Length::Px(ui.px(32))],
                    );
                    let (vf_badge, vf_tone, vf_ready) = match visual_readiness {
                        VisualReadiness::Ready { .. } => ("READY (CPU)", BadgeTone::Ok, true),
                        VisualReadiness::NeedsRuntime { .. } => {
                            ("NEEDS MODEL", BadgeTone::Warn, false)
                        }
                        VisualReadiness::NotInstalled => {
                            ("NOT INSTALLED", BadgeTone::Neutral, false)
                        }
                    };
                    let vf_hdr = hstack(vf_rows[0], gap, &[Length::Px(ui.px(110)), Length::FILL]);
                    theme::status_badge(ui, vf_hdr[0], vf_badge, vf_tone);
                    ui.desktop_label(
                        vf_hdr[1],
                        "Visual Finder (SigLIP 2 base 384 — search frames by text, chronological & unscored)",
                        palette::INK,
                        Align::Left,
                    );
                    let total_stills: u32 =
                        visual_candidates.iter().map(|v| v.total_stills).sum();
                    let indexed_stills: u32 =
                        visual_candidates.iter().map(|v| v.indexed_stills).sum();
                    let unindexed_stills: u32 =
                        visual_candidates.iter().map(|v| v.unindexed_stills).sum();
                    let vf_summary = if !vf_ready {
                        match visual_readiness {
                            VisualReadiness::NeedsRuntime { reason, .. } => reason.clone(),
                            _ => "Install Visual Finder pack via Gideon Setup to enable frame search."
                                .to_owned(),
                        }
                    } else if visual_candidates.is_empty() {
                        "No videos in this scope.".to_owned()
                    } else if total_stills == 0 {
                        format!(
                            "{} video(s) awaiting Tier 1 scene extraction first.",
                            visual_candidates.len()
                        )
                    } else if unindexed_stills == 0 {
                        format!(
                            "All {indexed_stills}/{total_stills} stills indexed — use Visual search in Discovery."
                        )
                    } else {
                        format!(
                            "{indexed_stills}/{total_stills} stills indexed across {} video(s) ({unindexed_stills} ready to index).",
                            visual_candidates.len()
                        )
                    };
                    let vf_bar =
                        hstack(vf_rows[1], gap, &[Length::FILL, Length::Px(ui.px(164))]);
                    ui.label_styled(
                        vf_bar[0],
                        &theme::truncate_chars(&vf_summary, 74),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    let vf_btn_style = if vf_ready && unindexed_stills > 0 {
                        primary
                    } else {
                        neutral
                    };
                    if theme::btn(ui, vf_bar[1], "Index Frames", body_style, vf_btn_style) {
                        let video_ids: Vec<String> = visual_candidates
                            .iter()
                            .filter(|v| v.unindexed_stills > 0)
                            .map(|v| v.video_source_id.clone())
                            .collect();
                        match workspace.enqueue_visual_index(&video_ids) {
                            Ok(_) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued visual finder indexing for {unindexed_stills} keyframe(s)."
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    // Section 3: Anonymous Speaker Diarization (speaker-turns)
                    let spk_panel = ui.flat_panel(rows[6], palette::PANEL, palette::EDGE, false);
                    let spk_rows = vstack(
                        spk_panel.inset(ui.px(6)),
                        ui.px(4),
                        &[Length::Px(ui.px(22)), Length::Px(ui.px(32))],
                    );
                    let (spk_badge, spk_tone, spk_ready) = match diarization_readiness {
                        DiarizationReadiness::Ready { .. } => ("READY (CPU)", BadgeTone::Ok, true),
                        DiarizationReadiness::NeedsRuntime { .. } => {
                            ("NEEDS MODEL", BadgeTone::Warn, false)
                        }
                        DiarizationReadiness::NotInstalled => {
                            ("NOT INSTALLED", BadgeTone::Neutral, false)
                        }
                    };
                    let spk_hdr = hstack(spk_rows[0], gap, &[Length::Px(ui.px(110)), Length::FILL]);
                    theme::status_badge(ui, spk_hdr[0], spk_badge, spk_tone);
                    ui.desktop_label(
                        spk_hdr[1],
                        "Anonymous Speaker Diarization (SPEAKER_nn turns on transcripts — never names people)",
                        palette::INK,
                        Align::Left,
                    );
                    let pending_diarize: Vec<String> = diarize_candidates
                        .iter()
                        .filter(|row| row.statement_count > row.diarized_count)
                        .map(|row| row.source_id.clone())
                        .collect();
                    let total_stmts: u32 =
                        diarize_candidates.iter().map(|r| r.statement_count).sum();
                    let diarized_stmts: u32 =
                        diarize_candidates.iter().map(|r| r.diarized_count).sum();
                    let spk_summary = if !spk_ready {
                        match diarization_readiness {
                            DiarizationReadiness::NeedsRuntime { reason, .. } => reason.clone(),
                            _ => "Install speaker-turns pack via Gideon Setup to enable diarization."
                                .to_owned(),
                        }
                    } else if diarize_candidates.is_empty() {
                        "No transcribed audio or video recordings in this scope yet.".to_owned()
                    } else if pending_diarize.is_empty() {
                        format!(
                            "All {} transcribed recording(s) diarized ({diarized_stmts}/{total_stmts} statements labeled).",
                            diarize_candidates.len()
                        )
                    } else {
                        format!(
                            "{} of {} transcribed recording(s) ready to diarize ({diarized_stmts}/{total_stmts} statements labeled).",
                            pending_diarize.len(),
                            diarize_candidates.len()
                        )
                    };
                    let spk_bar =
                        hstack(spk_rows[1], gap, &[Length::FILL, Length::Px(ui.px(164))]);
                    ui.label_styled(
                        spk_bar[0],
                        &theme::truncate_chars(&spk_summary, 74),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    let spk_btn_style = if spk_ready && !pending_diarize.is_empty() {
                        primary
                    } else {
                        neutral
                    };
                    if theme::btn(ui, spk_bar[1], "Diarize Speakers", body_style, spk_btn_style) {
                        let count = pending_diarize.len();
                        match workspace.enqueue_speaker_diarization(&pending_diarize) {
                            Ok(_) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued anonymous speaker diarization for {count} recording(s)."
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    // Section 4: Full-Frame Scene-Text OCR (reuses turbo-ocr)
                    let socr_panel = ui.flat_panel(rows[7], palette::PANEL, palette::EDGE, false);
                    let socr_rows = vstack(
                        socr_panel.inset(ui.px(5)),
                        ui.px(3),
                        &[Length::Px(ui.px(20)), Length::Px(ui.px(28))],
                    );
                    let (socr_badge, socr_tone, socr_ready) = match ocr_readiness {
                        OcrReadiness::Ready { .. } => ("READY (GPU)", BadgeTone::Ok, true),
                        OcrReadiness::NeedsCompile { .. }
                        | OcrReadiness::NeedsRuntime { .. } => ("SETUP NEEDED", BadgeTone::Warn, false),
                        _ => ("GPU OCR ONLY", BadgeTone::Neutral, false),
                    };
                    let socr_hdr = hstack(socr_rows[0], gap, &[Length::Px(ui.px(110)), Length::FILL]);
                    theme::status_badge(ui, socr_hdr[0], socr_badge, socr_tone);
                    ui.desktop_label(
                        socr_hdr[1],
                        "Scene-Text OCR (street signs, plates, cruiser numbers — reuses turbo-ocr)",
                        palette::INK,
                        Align::Left,
                    );
                    let pending_socr_stills: u32 =
                        scene_ocr_candidates.iter().map(|r| r.pending_stills).sum();
                    let socr_summary = if !socr_ready {
                        "Requires GPU OCR (turbo-ocr); check Tools -> Setup & Hardware.".to_owned()
                    } else if pending_socr_stills == 0 {
                        "No pending keyframes for scene-text OCR in this scope.".to_owned()
                    } else {
                        format!(
                            "{pending_socr_stills} keyframe(s) ready across {} video(s).",
                            scene_ocr_candidates.len()
                        )
                    };
                    let socr_bar = hstack(socr_rows[1], gap, &[Length::FILL, Length::Px(ui.px(164))]);
                    ui.label_styled(
                        socr_bar[0],
                        &theme::truncate_chars(&socr_summary, 74),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    let socr_btn_style = if socr_ready && pending_socr_stills > 0 {
                        primary
                    } else {
                        neutral
                    };
                    if theme::btn(ui, socr_bar[1], "Scan Scene Text", body_style, socr_btn_style) {
                        let video_ids: Vec<String> = scene_ocr_candidates
                            .iter()
                            .filter(|r| r.pending_stills > 0)
                            .map(|r| r.video_source_id.clone())
                            .collect();
                        match workspace.enqueue_scene_ocr(&video_ids) {
                            Ok(_) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued scene-text OCR for {pending_socr_stills} keyframe(s)."
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    // Section 5: Non-Speech Acoustic Events (acoustic-events)
                    let ac_panel = ui.flat_panel(rows[8], palette::PANEL, palette::EDGE, false);
                    let ac_rows = vstack(
                        ac_panel.inset(ui.px(5)),
                        ui.px(3),
                        &[Length::Px(ui.px(20)), Length::Px(ui.px(28))],
                    );
                    let (ac_badge, ac_tone, ac_ready) = match acoustic_readiness {
                        AcousticReadiness::Ready { .. } => ("READY (CPU)", BadgeTone::Ok, true),
                        AcousticReadiness::NeedsRuntime { .. } => ("NEEDS MODEL", BadgeTone::Warn, false),
                        AcousticReadiness::NotInstalled => ("NOT INSTALLED", BadgeTone::Neutral, false),
                    };
                    let ac_hdr = hstack(ac_rows[0], gap, &[Length::Px(ui.px(110)), Length::FILL]);
                    theme::status_badge(ui, ac_hdr[0], ac_badge, ac_tone);
                    ui.desktop_label(
                        ac_hdr[1],
                        "Acoustic Events (sirens, gunshots, shouting, glass breaking — CPU ONNX)",
                        palette::INK,
                        Align::Left,
                    );
                    let pending_acoustic: Vec<String> = acoustic_candidates
                        .iter()
                        .filter(|r| !r.scanned)
                        .map(|r| r.source_id.clone())
                        .collect();
                    let ac_summary = if !ac_ready {
                        match acoustic_readiness {
                            AcousticReadiness::NeedsRuntime { reason, .. } => reason.clone(),
                            _ => "Install acoustic-events pack via Gideon Setup to enable audio event tagging.".to_owned(),
                        }
                    } else if pending_acoustic.is_empty() {
                        format!(
                            "All {} recording(s) scanned for acoustic events.",
                            acoustic_candidates.len()
                        )
                    } else {
                        format!(
                            "{} of {} recording(s) ready for acoustic event tagging.",
                            pending_acoustic.len(),
                            acoustic_candidates.len()
                        )
                    };
                    let ac_bar = hstack(ac_rows[1], gap, &[Length::FILL, Length::Px(ui.px(164))]);
                    ui.label_styled(
                        ac_bar[0],
                        &theme::truncate_chars(&ac_summary, 74),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    let ac_btn_style = if ac_ready && !pending_acoustic.is_empty() {
                        primary
                    } else {
                        neutral
                    };
                    if theme::btn(ui, ac_bar[1], "Tag Audio Events", body_style, ac_btn_style) {
                        let count = pending_acoustic.len();
                        match workspace.enqueue_acoustic_events(&pending_acoustic) {
                            Ok(_) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued acoustic event tagging for {count} recording(s)."
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    // Section 6: Bounded VLM Scene Skim (vlm-scene)
                    let cap_panel = ui.flat_panel(rows[9], palette::PANEL, palette::EDGE, false);
                    let cap_rows = vstack(
                        cap_panel.inset(ui.px(5)),
                        ui.px(3),
                        &[Length::Px(ui.px(20)), Length::Px(ui.px(28))],
                    );
                    let (cap_badge, cap_tone, cap_ready) = match caption_readiness {
                        CaptionReadiness::Ready { .. } => ("READY (VLM)", BadgeTone::Ok, true),
                        CaptionReadiness::NeedsRuntime { .. } => ("NEEDS MODEL", BadgeTone::Warn, false),
                        CaptionReadiness::NotInstalled => ("NOT INSTALLED", BadgeTone::Neutral, false),
                    };
                    let cap_hdr = hstack(cap_rows[0], gap, &[Length::Px(ui.px(110)), Length::FILL]);
                    theme::status_badge(ui, cap_hdr[0], cap_badge, cap_tone);
                    ui.desktop_label(
                        cap_hdr[1],
                        "Bounded VLM Scene Skim (Qwen2.5-VL-3B — visible-feature navigation notes)",
                        palette::INK,
                        Align::Left,
                    );
                    let pending_cap_stills: u32 =
                        caption_candidates.iter().map(|r| r.pending_stills).sum();
                    let cap_summary = if !cap_ready {
                        match caption_readiness {
                            CaptionReadiness::NeedsRuntime { reason, .. } => reason.clone(),
                            _ => "Install vlm-scene pack via Gideon Setup to enable scene skim captions.".to_owned(),
                        }
                    } else if pending_cap_stills == 0 {
                        "No pending keyframes for VLM scene skim in this scope.".to_owned()
                    } else {
                        format!(
                            "{pending_cap_stills} keyframe(s) ready across {} video(s).",
                            caption_candidates.len()
                        )
                    };
                    let cap_bar = hstack(cap_rows[1], gap, &[Length::FILL, Length::Px(ui.px(164))]);
                    ui.label_styled(
                        cap_bar[0],
                        &theme::truncate_chars(&cap_summary, 74),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                    let cap_btn_style = if cap_ready && pending_cap_stills > 0 {
                        primary
                    } else {
                        neutral
                    };
                    if theme::btn(ui, cap_bar[1], "Skim Scenes (VLM)", body_style, cap_btn_style) {
                        let video_ids: Vec<String> = caption_candidates
                            .iter()
                            .filter(|r| r.pending_stills > 0)
                            .map(|r| r.video_source_id.clone())
                            .collect();
                        match workspace.enqueue_video_caption(&video_ids) {
                            Ok(_) => {
                                action = ModalAction::WakeWithToast(format!(
                                    "Queued VLM scene skim for {pending_cap_stills} keyframe(s)."
                                ));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }

                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[10], err, palette::DANGER_TEXT, Align::Left);
                    }
                    let footer = hstack(rows[11], gap, &[Length::FILL, Length::Px(ui.px(96))]);
                    if theme::btn(ui, footer[1], "Close", body_style, neutral) {
                        close_now = true;
                    }
                }

                ActiveModal::IntakeQueue {
                    batches,
                    selected,
                    items,
                    items_batch_id,
                    receipt,
                    receipt_production,
                    batch_scroll,
                    item_scroll,
                } => {
                    let body_rect = Rect::new(
                        inner.x,
                        inner.y,
                        inner.w,
                        (inner.h - ui.px(38)).max(ui.px(200)),
                    );
                    let split = hstack(
                        body_rect,
                        gap,
                        &[Length::Px(ui.px(300)), Length::FILL],
                    );

                    // --- Left: batches ---
                    let heights = vec![ui.px(46); batches.len().max(1)];
                    let mut picked_batch = None;
                    ui.scroll_list(batch_scroll, split[0], &heights, |ui, i, r| {
                        if batches.is_empty() {
                            ui.desktop_label(
                                r,
                                "No intake batches for this case yet.",
                                palette::MUTED,
                                Align::Left,
                            );
                            return;
                        }
                        let batch = &batches[i];
                        if *selected == i {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            picked_batch = Some(i);
                        }
                        let card = r.inset(ui.px(3));
                        let rows = vstack(
                            card,
                            ui.px(2),
                            &[Length::Px(ui.px(18)), Length::FILL],
                        );
                        let head = hstack(
                            rows[0],
                            ui.px(4),
                            &[Length::Px(ui.px(72)), Length::FILL, Length::Px(ui.px(22))],
                        );
                        let tone = match batch.state.as_str() {
                            "completed" => BadgeTone::Ok,
                            "failed" | "cancelled" => BadgeTone::Danger,
                            "paused" => BadgeTone::Warn,
                            _ => BadgeTone::Neutral,
                        };
                        theme::status_badge(ui, head[0], &batch.state, tone);
                        ui.label_styled(
                            head[1],
                            &theme::truncate_chars(&batch.production_id, 18),
                            mono,
                            palette::MUTED,
                            Align::Left,
                        );
                        ui.label_styled(
                            head[2],
                            &format!("{}/{}", batch.indexed_files + batch.queued_files
                                + batch.cataloged_only_files + batch.failed_files,
                                batch.total_files),
                            mono,
                            palette::MUTED,
                            Align::Right,
                        );
                        let detail = format!(
                            "{} indexed | {} adap. | {} cataloged | {} failed",
                            batch.indexed_files,
                            batch.queued_files,
                            batch.cataloged_only_files,
                            batch.failed_files
                        );
                        ui.label_styled(rows[1], &detail, mono, palette::INK, Align::Left);
                    });
                    if let Some(index) = picked_batch {
                        *selected = index;
                        *items_batch_id = batches[index].id.clone();
                        *items = workspace
                            .intake_batch_items(items_batch_id.as_str())
                            .unwrap_or_default();
                        *receipt = None;
                        *receipt_production = None;
                    }

                    // --- Right: batch controls, items, receipt ---
                    let receipt_height = if receipt.is_some() {
                        ui.px(116)
                    } else {
                        0
                    };
                    let right = vstack(
                        split[1],
                        ui.px(6),
                        &[
                            Length::Px(ui.px(28)),
                            Length::FILL,
                            Length::Px(receipt_height),
                        ],
                    );
                    let selected_batch = batches.get(*selected).cloned();
                    let mut refresh = false;
                    let mut toast = None;
                    if let Some(batch) = &selected_batch {
                        let controls = hstack(
                            right[0],
                            ui.px(6),
                            &[
                                Length::FILL,
                                Length::Px(ui.px(66)),
                                Length::Px(ui.px(66)),
                                Length::Px(ui.px(66)),
                                Length::Px(ui.px(88)),
                                Length::Px(ui.px(74)),
                            ],
                        );
                        ui.label_styled(
                            controls[0],
                            &theme::truncate_chars(&batch.id, 24),
                            mono,
                            palette::MUTED,
                            Align::Left,
                        );
                        if theme::btn(ui, controls[1], "Pause", mono, neutral) {
                            match workspace.pause_intake_batch(&batch.id) {
                                Ok(()) => {
                                    toast = Some("Batch paused.".to_owned());
                                    refresh = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                        if theme::btn(ui, controls[2], "Resume", mono, neutral) {
                            match workspace.resume_intake_batch(&batch.id) {
                                Ok(()) => {
                                    toast = Some("Batch resumed.".to_owned());
                                    refresh = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                        if theme::btn(ui, controls[3], "Cancel", mono, neutral) {
                            match workspace.cancel_intake_batch(&batch.id) {
                                Ok(()) => {
                                    toast = Some("Batch cancelled.".to_owned());
                                    refresh = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                        if theme::btn(ui, controls[4], "Retry Failed", mono, neutral) {
                            match workspace.retry_failed_batch_items(&batch.id) {
                                Ok(count) => {
                                    toast = Some(format!("{count} failed item(s) requeued."));
                                    refresh = true;
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                        if theme::btn(ui, controls[5], "Receipt", mono, primary) {
                            match workspace.production_receipt(&batch.production_id) {
                                Ok(found) => {
                                    *receipt_production = Some(batch.production_id.clone());
                                    *receipt = Some(found);
                                }
                                Err(err) => error_out = Some(err.to_string()),
                            }
                        }
                    }

                    if refresh {
                        *batches = workspace.intake_batches().unwrap_or_default();
                        if *selected >= batches.len() {
                            *selected = batches.len().saturating_sub(1);
                        }
                        if let Some(batch) = batches.get(*selected) {
                            *items_batch_id = batch.id.clone();
                            *items = workspace
                                .intake_batch_items(items_batch_id.as_str())
                                .unwrap_or_default();
                        }
                    }
                    if let Some(message) = toast {
                        action = ModalAction::WakeWithToast(message);
                    }

                    let item_heights = vec![ui.px(38); items.len().max(1)];
                    ui.scroll_list(item_scroll, right[1], &item_heights, |ui, i, r| {
                        if items.is_empty() {
                            ui.desktop_label(
                                r,
                                "No items recorded for this batch.",
                                palette::MUTED,
                                Align::Left,
                            );
                            return;
                        }
                        let item = &items[i];
                        let card = r.inset(ui.px(2));
                        let rows = vstack(
                            card,
                            ui.px(1),
                            &[Length::Px(ui.px(17)), Length::FILL],
                        );
                        let head = hstack(
                            rows[0],
                            ui.px(4),
                            &[Length::FILL, Length::Px(ui.px(84))],
                        );
                        ui.desktop_label(
                            head[0],
                            &theme::truncate_chars(&item.logical_name, 44),
                            palette::INK,
                            Align::Left,
                        );
                        let tone = match item.state.as_str() {
                            "indexed" | "queued_adapter" | "cataloged_only" => BadgeTone::Ok,
                            "failed" | "cancelled" => BadgeTone::Danger,
                            "processing" => BadgeTone::Warn,
                            _ => BadgeTone::Neutral,
                        };
                        theme::status_badge(ui, head[1], &item.state, tone);
                        let detail = item.error.as_ref().map_or_else(
                            || {
                                let pages = item
                                    .pdf_page_count
                                    .map_or_else(|| String::new(), |pages| {
                                        format!(" | {pages} pg")
                                    });
                                let source =
                                    item.source_id.as_deref().map_or_else(
                                        || String::new(),
                                        |id| {
                                            format!(
                                                " | {}",
                                                theme::truncate_chars(id, 18)
                                            )
                                        },
                                    );
                                format!("{}{pages}{source}", item.modality)
                            },
                            |error| error.clone(),
                        );
                        let color = if item.error.is_some() {
                            palette::DANGER_TEXT
                        } else {
                            palette::MUTED
                        };
                        ui.label_styled(rows[1], &detail, mono, color, Align::Left);
                    });

                    if let Some(found) = receipt.as_ref() {
                        let panel =
                            ui.flat_panel(right[2], palette::PANEL, palette::EDGE, false);
                        let rows = vstack(
                            panel.inset(ui.px(5)),
                            ui.px(1),
                            &[
                                Length::Px(ui.px(17)),
                                Length::Px(ui.px(17)),
                                Length::Px(ui.px(17)),
                                Length::Px(ui.px(17)),
                                Length::FILL,
                            ],
                        );
                        let head = hstack(
                            rows[0],
                            ui.px(6),
                            &[Length::FILL, Length::Px(ui.px(96))],
                        );
                        ui.desktop_label(
                            head[0],
                            &format!(
                                "Production receipt: {}",
                                theme::truncate_chars(&found.production_label, 40)
                            ),
                            palette::INK,
                            Align::Left,
                        );
                        ui.label_styled(
                            head[1],
                            receipt_production.as_deref().unwrap_or(""),
                            mono,
                            palette::MUTED,
                            Align::Right,
                        );
                        ui.label_styled(
                            rows[1],
                            &format!(
                                "{} delivery(s) | {} bytes | {} PDF page(s)",
                                found.files_received, found.total_bytes, found.pdf_pages
                            ),
                            mono,
                            palette::INK,
                            Align::Left,
                        );
                        ui.label_styled(
                            rows[2],
                            &format!(
                                "{} searchable | {} queued | {} cataloged",
                                found.indexed_searchable,
                                found.processing_queued,
                                found.cataloged_without_text
                            ),
                            mono,
                            palette::MUTED,
                            Align::Left,
                        );
                        ui.label_styled(
                            rows[3],
                            &format!(
                                "{} failed | hashes recorded: {}",
                                found.failed,
                                if found.hashes_recorded { "yes" } else { "no" }
                            ),
                            mono,
                            if found.failed > 0 {
                                palette::DANGER_TEXT
                            } else {
                                palette::MUTED
                            },
                            Align::Left,
                        );
                    }
                }
                ActiveModal::LegalStatePicker {
                    matter_id,
                    matter_label,
                    kind,
                    selected_idx,
                    summary,
                } => {
                    let labels: Vec<&'static str> = match kind {
                        LegalStatePickerKind::Custody => {
                            CustodyState::ALL.iter().map(|v| v.as_str()).collect()
                        }
                        LegalStatePickerKind::Offer => {
                            OfferState::ALL.iter().map(|v| v.as_str()).collect()
                        }
                        LegalStatePickerKind::MatterStatus => {
                            MatterStatus::ALL.iter().map(|v| v.as_str()).collect()
                        }
                    };
                    let has_summary = matches!(kind, LegalStatePickerKind::Offer);
                    let mut lengths = vec![Length::Px(ui.px(22))];
                    for _ in &labels {
                        lengths.push(Length::Px(ui.px(28)));
                    }
                    if has_summary {
                        lengths.push(Length::Px(ui.px(28)));
                    }
                    lengths.push(Length::FILL);
                    lengths.push(Length::Px(ui.px(20)));
                    lengths.push(Length::Px(ui.px(32)));
                    let rows = vstack(inner, ui.px(5), &lengths);

                    ui.desktop_label(
                        rows[0],
                        &theme::truncate_chars(matter_label, 52),
                        palette::MUTED,
                        Align::Left,
                    );
                    for (idx, raw) in labels.iter().enumerate() {
                        let style = if *selected_idx == idx {
                            primary
                        } else {
                            neutral
                        };
                        let label = if *selected_idx == idx {
                            format!("[x] {}", theme::pretty_enum(raw))
                        } else {
                            format!("[ ] {}", theme::pretty_enum(raw))
                        };
                        if theme::btn(ui, rows[1 + idx], &label, body_style, style) {
                            *selected_idx = idx;
                        }
                    }
                    let next_row = 1 + labels.len();
                    if has_summary {
                        let srow =
                            hstack(rows[next_row], gap, &[Length::Px(ui.px(74)), Length::FILL]);
                        ui.desktop_label(srow[0], "Summary", palette::MUTED, Align::Left);
                        ui.text_field(
                            summary,
                            srow[1],
                            "Optional offer terms / expiration...",
                            false,
                            false,
                        );
                    }
                    let err_row = rows.len() - 2;
                    let btn_row = rows.len() - 1;
                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[err_row], err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        rows[btn_row],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(92)), Length::Px(ui.px(124))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save Change", body_style, primary) {
                        let save_res = match kind {
                            LegalStatePickerKind::Custody => {
                                let chosen =
                                    CustodyState::ALL[*selected_idx % CustodyState::ALL.len()];
                                workspace.update_custody_state(matter_id, chosen).map(|_| {
                                    format!(
                                        "Custody updated to {}.",
                                        theme::pretty_enum(chosen.as_str())
                                    )
                                })
                            }
                            LegalStatePickerKind::Offer => {
                                let chosen = OfferState::ALL[*selected_idx % OfferState::ALL.len()];
                                workspace
                                    .update_offer_state(
                                        matter_id,
                                        chosen,
                                        opt(summary.text()).as_deref(),
                                    )
                                    .map(|_| {
                                        format!(
                                            "Offer updated to {}.",
                                            theme::pretty_enum(chosen.as_str())
                                        )
                                    })
                            }
                            LegalStatePickerKind::MatterStatus => {
                                let chosen =
                                    MatterStatus::ALL[*selected_idx % MatterStatus::ALL.len()];
                                workspace.update_matter_status(matter_id, chosen).map(|_| {
                                    format!(
                                        "Case status updated to {}.",
                                        theme::pretty_enum(chosen.as_str())
                                    )
                                })
                            }
                        };
                        match save_res {
                            Ok(msg) => {
                                action = ModalAction::Toast(msg);
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
                    }
                }
            }
        });

        self.error = error_out;
        if outcome.dismissed || close_now {
            self.close();
        }
        action
    }
}

impl Default for ModalHost {
    fn default() -> Self {
        Self::new()
    }
}

fn opt(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
