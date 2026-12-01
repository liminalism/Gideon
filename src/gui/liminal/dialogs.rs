//! Typed modal overlays for the `liminalkit` daily-driver workspace.
//!
//! Every dialog uses explicit fields (`TextFieldState`, `TextAreaState`,
//! `Dropdown`, checkboxes) and calls the typed methods on [`Workspace`] —
//! never raw JSON templates and never manual UUID entry.

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::ui::Overlay;
use office_core::{
    ALERT_SUGGESTIONS, AppearanceType, CustodyState, DeadlineOrigin, MatterStatus, NoteScope,
    OfferState, PossiblePerson, ProposedClientContact, USER_ROLES,
};

use crate::gui::{
    ClientDraft, CourtDetailView, CourtOutcomeDraft, DeadlineDraft, EvidenceLink,
    GlobalSearchResults, MatterDraft, NoteDraft, SettingDraft, SheetField, Workspace,
};
use crate::{
    AcousticEventCandidateRow, AcousticReadiness, AdvocacyKind, CaptionCandidateRow,
    CaptionReadiness, CaseId, ChargePosture, DiarizationReadiness, DiarizeCandidateRow,
    DiscoveryDropPlan, EdgeKind, HardwareStatus, NodeKind, NodeRef, OcrReadiness, ProposedCharge,
    ProposedElement, SceneOcrCandidateRow, SpeechReadiness, SyncCandidateRow, VisualIndexCandidate,
    VisualReadiness,
};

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
    /// Jump straight to a client's first matter (or caseload filter).
    OpenClient(String),
    /// Jump straight to an evidence case in Discovery.
    OpenEvidenceCase(CaseId),
    /// Trigger one of the quick commands from `Ctrl+K`.
    RunCommand(QuickCommand),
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
}

/// Quick actions reachable from the `Ctrl+K` command palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickCommand {
    /// Open New Client modal.
    NewClient,
    /// Open New Matter modal.
    NewMatter,
    /// Open New Court Setting modal.
    NewSetting,
    /// Open New Deadline modal.
    NewDeadline,
    /// Switch the active user identity.
    SwitchUser,
    /// Open file picker to add discovery to the active case.
    AddDiscoveryFiles,
    /// Open folder picker to add discovery to the active case.
    AddDiscoveryFolder,
    /// Run deterministic tensions-and-gaps collation on the active case.
    RunSuggestions,
    /// Open modular Deep Analysis / Overnight passes modal.
    DeepAnalysis,
    /// Open GPU OCR & hardware setup status dialog.
    HardwareSetup,
    /// Seed demonstration office caseload and demo cases.
    SeedDemo,
}

const QUICK_COMMANDS: [(&str, QuickCommand); 11] = [
    ("Import Media Files...", QuickCommand::AddDiscoveryFiles),
    ("Import Media Folder...", QuickCommand::AddDiscoveryFolder),
    ("Deep Analysis / Audio Sync...", QuickCommand::DeepAnalysis),
    ("Setup & Hardware...", QuickCommand::HardwareSetup),
    ("New Client", QuickCommand::NewClient),
    ("New Matter", QuickCommand::NewMatter),
    ("New Court Setting", QuickCommand::NewSetting),
    ("New Deadline", QuickCommand::NewDeadline),
    ("Switch Acting User", QuickCommand::SwitchUser),
    ("Find Tensions & Gaps", QuickCommand::RunSuggestions),
    ("Load Demo Caseload", QuickCommand::SeedDemo),
];

/// Modal controller owned by the root screen.
pub struct ModalHost {
    overlay: Overlay,
    active: Option<ActiveModal>,
    error: Option<String>,
    focused_once: bool,
}

enum ActiveModal {
    CommandPalette {
        query: TextFieldState,
        last_query: String,
        results: GlobalSearchResults,
        scroll: ScrollState,
    },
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
        client_id: String,
        client_name: String,
        matter_ids: Vec<String>,
        outcome: TextFieldState,
        update_custody: bool,
        custody_idx: usize,
        update_offer: bool,
        offer_idx: usize,
        offer_summary: TextFieldState,
        contacted_today: bool,
        note: TextAreaState,
        schedule_next: bool,
        next_date: TextFieldState,
        next_time: TextFieldState,
        next_type_idx: usize,
        next_judge: TextFieldState,
    },
    QuickNote {
        scope: NoteScope,
        subject_id: String,
        subject_label: String,
        body: TextAreaState,
    },
    DropDiscovery {
        cases: Vec<(CaseId, String)>,
        case_idx: usize,
        new_case_name: TextFieldState,
        plan: DiscoveryDropPlan,
        production_label: TextFieldState,
        file_scroll: ScrollState,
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
        label: TextFieldState,
        citation: TextFieldState,
        posture_idx: usize,
        elements: TextAreaState,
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

const CHARGE_POSTURES: [(&str, ChargePosture); 3] = [
    ("Charged", ChargePosture::Charged),
    ("Lesser Candidate", ChargePosture::LesserCandidate),
    ("Alternative", ChargePosture::Alternative),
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

    /// Opens the `Ctrl+K` Global Office & Conflict Search Palette.
    pub fn open_command_palette(&mut self, workspace: &Workspace) {
        let results = workspace
            .office_search("", 20)
            .unwrap_or(GlobalSearchResults {
                office_hits: Vec::new(),
                conflict_mentions: Vec::new(),
            });
        self.active = Some(ActiveModal::CommandPalette {
            query: TextFieldState::new(),
            last_query: String::new(),
            results,
            scroll: ScrollState::default(),
        });
        self.error = None;
        self.overlay.open_dialog((640, 480));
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
            .open_dialog((460, if first_run { 240 } else { 340 }));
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

    /// Opens the courtroom Outcome & Continue dialog for a docket setting.
    pub fn open_log_outcome(&mut self, detail: &CourtDetailView) {
        let matter_ids = detail
            .matters
            .iter()
            .map(|m| m.matter.id.clone())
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

        self.active = Some(ActiveModal::LogOutcome {
            appearance_id: detail.appearance_id.clone(),
            client_id: detail.client.id.clone(),
            client_name: detail.client.display_name.clone(),
            matter_ids,
            outcome: TextFieldState::with_text(detail.outcome.as_deref().unwrap_or("")),
            update_custody: false,
            custody_idx,
            update_offer: false,
            offer_idx,
            offer_summary: TextFieldState::with_text(offer_summary),
            contacted_today: true,
            note: TextAreaState::new(),
            schedule_next: true,
            next_date: TextFieldState::with_text(next_date),
            next_time: TextFieldState::with_text(detail.time.as_deref().unwrap_or("09:00")),
            next_type_idx: 1,
            next_judge: TextFieldState::with_text(detail.judge.as_deref().unwrap_or("")),
        });
        self.error = None;
        self.overlay.open_dialog((600, 560));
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

    /// Opens the Media / Discovery Importer modal (optionally pre-populated
    /// with dropped or picked files).
    pub fn open_import_media(&mut self, workspace: &Workspace, plan: Option<DiscoveryDropPlan>) {
        let cases = workspace.cases().to_vec();
        let active_id = workspace.active_case().map(|(id, _)| id.clone());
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
            cases,
            case_idx,
            new_case_name: TextFieldState::with_text(if label.is_empty() {
                "New Case".to_owned()
            } else {
                label.clone()
            }),
            plan,
            production_label: TextFieldState::with_text(label),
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

    /// Opens typed Add Charge & Elements dialog.
    pub fn open_new_charge(&mut self) {
        self.active = Some(ActiveModal::NewCharge {
            label: TextFieldState::new(),
            citation: TextFieldState::new(),
            posture_idx: 0,
            elements: TextAreaState::new(),
        });
        self.error = None;
        self.overlay.open_dialog((540, 420));
    }

    /// Opens typed Add Privileged Issue dialog.
    pub fn open_new_issue(&mut self) {
        self.active = Some(ActiveModal::NewIssue {
            kind_idx: 0,
            title: TextFieldState::new(),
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
            Some(ActiveModal::CommandPalette { .. }) => "Search  (Ctrl+K)",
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
            Some(ActiveModal::LinkEvidence { .. }) => "Link Evidence",
            Some(ActiveModal::NewCharge { .. }) => "Add Charge",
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
                ActiveModal::CommandPalette {
                    query,
                    last_query,
                    results,
                    scroll,
                } => {
                    enum PaletteRow {
                        Office(usize),
                        Conflict(usize),
                        Command(usize),
                    }
                    let rows = vstack(inner, gap, &[Length::Px(ui.px(30)), Length::FILL]);
                    let enter_pressed = ui.input.keys().contains(&KeyInput::Enter);
                    claim_initial_focus(ui, rows[0]);
                    ui.text_field(
                        query,
                        rows[0],
                        "Client, docket #, phone, or action...",
                        false,
                        false,
                    );
                    if query.text() != last_query.as_str() {
                        query.text().clone_into(last_query);
                        *results = workspace
                            .office_search(last_query, 20)
                            .unwrap_or(GlobalSearchResults {
                                office_hits: Vec::new(),
                                conflict_mentions: Vec::new(),
                            });
                    }

                    // Build combined list of rows.
                    let q_lower = query.text().trim().to_ascii_lowercase();
                    let matching_cmds: Vec<(&str, QuickCommand)> = QUICK_COMMANDS
                        .iter()
                        .copied()
                        .filter(|(label, _)| {
                            q_lower.is_empty() || label.to_ascii_lowercase().contains(&q_lower)
                        })
                        .collect();

                    let mut items = Vec::new();
                    for i in 0..results.office_hits.len() {
                        items.push(PaletteRow::Office(i));
                    }
                    for i in 0..results.conflict_mentions.len() {
                        items.push(PaletteRow::Conflict(i));
                    }
                    for i in 0..matching_cmds.len() {
                        items.push(PaletteRow::Command(i));
                    }

                    let row_h = ui.px(30);
                    let heights = vec![row_h; items.len()];
                    let mut picked: Option<usize> = None;
                    ui.scroll_list(scroll, rows[1], &heights, |ui, idx, rect| {
                        let hovered = ui.input.hovering(rect);
                        if hovered {
                            ui.painter.fill_rect(rect, palette::HOVER);
                        }
                        if ui.input.take_click(rect) {
                            picked = Some(idx);
                        }
                        let cols = hstack(
                            rect.inset(ui.px(3)),
                            ui.px(6),
                            &[Length::Px(ui.px(110)), Length::FILL],
                        );
                        match items[idx] {
                            PaletteRow::Office(i) => {
                                let hit = &results.office_hits[i];
                                theme::status_badge(
                                    ui,
                                    cols[0],
                                    &theme::pretty_enum(&hit.kind),
                                    BadgeTone::Neutral,
                                );
                                let text = match &hit.client {
                                    Some(c) => format!("{} - {} ({c})", hit.title, hit.excerpt),
                                    None => format!("{} - {}", hit.title, hit.excerpt),
                                };
                                ui.desktop_label(
                                    cols[1],
                                    &theme::truncate_chars(&text, 76),
                                    palette::INK,
                                    Align::Left,
                                );
                            }
                            PaletteRow::Conflict(i) => {
                                let hit = &results.conflict_mentions[i];
                                theme::status_badge(ui, cols[0], "CONFLICT HINT", BadgeTone::Warn);
                                let role = if hit.is_client { "client" } else { &hit.kind };
                                let text = format!(
                                    "{} ({role}) in {}",
                                    hit.display_name, hit.case_name
                                );
                                ui.desktop_label(
                                    cols[1],
                                    &theme::truncate_chars(&text, 76),
                                    palette::WARN_TEXT,
                                    Align::Left,
                                );
                            }
                            PaletteRow::Command(i) => {
                                theme::status_badge(ui, cols[0], "Action", BadgeTone::Ok);
                                ui.desktop_label(
                                    cols[1],
                                    matching_cmds[i].0,
                                    palette::INK,
                                    Align::Left,
                                );
                            }
                        }
                    });

                    if picked.is_none() && enter_pressed && !items.is_empty() {
                        picked = Some(0);
                    }

                    if let Some(idx) = picked {
                        match items[idx] {
                            PaletteRow::Office(i) => {
                                let hit = &results.office_hits[i];
                                match hit.kind.as_str() {
                                    "matter" => {
                                        action = ModalAction::OpenMatter(hit.subject_id.clone());
                                    }
                                    "client" => {
                                        action = ModalAction::OpenClient(hit.subject_id.clone());
                                    }
                                    _ => {
                                        action = ModalAction::Toast(format!(
                                            "{}: {}",
                                            hit.kind, hit.title
                                        ));
                                    }
                                }
                                close_now = true;
                            }
                            PaletteRow::Conflict(i) => {
                                action = ModalAction::OpenEvidenceCase(
                                    results.conflict_mentions[i].case_id.clone(),
                                );
                                close_now = true;
                            }
                            PaletteRow::Command(i) => {
                                action = ModalAction::RunCommand(matching_cmds[i].1);
                                close_now = true;
                            }
                        }
                    }
                }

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
                            Length::Px(ui.px(28)),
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
                                &format!("{uname}  ({urole})"),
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

                    let role_row = hstack(rows[2], gap, &[Length::Px(ui.px(70)), Length::FILL]);
                    ui.desktop_label(role_row[0], "Role", palette::MUTED, Align::Left);
                    if let Some(i) =
                        ui.segmented(role_row[1], &USER_ROLES, *role_idx, mono, neutral, 2)
                    {
                        *role_idx = i;
                    }

                    let btns = hstack(
                        rows[3],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(110))],
                    );
                    let cancel_label = if *first_run { "Skip" } else { "Cancel" };
                    if theme::btn(ui, btns[1], cancel_label, body_style, neutral) {
                        close_now = true;
                    }
                    if enter_pressed || theme::btn(ui, btns[2], "Continue", body_style, primary) {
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
                    client_id,
                    client_name,
                    matter_ids,
                    outcome,
                    update_custody,
                    custody_idx,
                    update_offer,
                    offer_idx,
                    offer_summary,
                    contacted_today,
                    note,
                    schedule_next,
                    next_date,
                    next_time,
                    next_type_idx,
                    next_judge,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    ui.desktop_label(
                        flow.take(ui.px(20)),
                        &format!("{client_name} | {} covered matter(s)", matter_ids.len()),
                        palette::INK,
                        Align::Left,
                    );

                    let orow = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(orow[0], "Outcome *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, orow[1]);
                    ui.text_field(outcome, orow[1], "Outcome", false, false);

                    let crow = hstack(flow.take(ui.px(24)), gap, &[Length::Px(ui.px(130)), Length::FILL]);
                    ui.checkbox(crow[0], update_custody, "Update custody");
                    if *update_custody {
                        let cl = ["Unknown", "Out", "In Custody", "Bond", "Hold"];
                        if let Some(i) = ui.segmented(crow[1], &cl, *custody_idx, mono, neutral, 2) {
                            *custody_idx = i;
                        }
                    }

                    let off_row = hstack(flow.take(ui.px(24)), gap, &[Length::Px(ui.px(130)), Length::FILL]);
                    ui.checkbox(off_row[0], update_offer, "Update offer");
                    if *update_offer {
                        let ol = ["None", "Extended", "Advisement", "Rejected", "Accepted", "Expired"];
                        if let Some(i) = ui.segmented(off_row[1], &ol, *offer_idx, mono, neutral, 2) {
                            *offer_idx = i;
                        }
                    }
                    if *update_offer {
                        let srow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(130)), Length::FILL]);
                        ui.desktop_label(srow[0], "Offer terms", palette::MUTED, Align::Left);
                        ui.text_field(offer_summary, srow[1], "Offer terms", false, false);
                    }

                    ui.checkbox(flow.take(ui.px(22)), contacted_today, "Contacted today");

                    let nrect = flow.take(ui.px(74));
                    let ncols = hstack(nrect, gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(ncols[0], "Note", palette::MUTED, Align::Left);
                    ui.text_area(note, ncols[1], "Court note", false);

                    ui.checkbox(flow.take(ui.px(24)), schedule_next, "Schedule next setting");
                    if *schedule_next {
                        let nrow = hstack(
                            flow.take(ui.px(28)),
                            gap,
                            &[
                                Length::Px(ui.px(88)),
                                Length::Px(ui.px(120)),
                                Length::Px(ui.px(72)),
                                Length::FILL,
                            ],
                        );
                        ui.desktop_label(nrow[0], "Next date", palette::MUTED, Align::Left);
                        ui.text_field(next_date, nrow[1], "YYYY-MM-DD", false, false);
                        ui.text_field(next_time, nrow[2], "HH:MM", false, false);
                        ui.text_field(next_judge, nrow[3], "Judge", false, false);

                        let trow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                        ui.desktop_label(trow[0], "Next type", palette::MUTED, Align::Left);
                        let tl = ["Arraign", "Pretrial", "Motions", "Plea", "Trial", "Sentencing"];
                        if let Some(i) = ui.segmented(trow[1], &tl, *next_type_idx, mono, neutral, 2) {
                            *next_type_idx = i;
                        }
                    }

                    if let Some(err) = &error_out {
                        ui.desktop_label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
                    }
                    let btns = hstack(
                        flow.take(ui.px(32)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(150))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Save Outcome", body_style, primary) {
                        let next_type = [
                            AppearanceType::Arraignment,
                            AppearanceType::Pretrial,
                            AppearanceType::Motion,
                            AppearanceType::Plea,
                            AppearanceType::Trial,
                            AppearanceType::Sentencing,
                        ][*next_type_idx % 6];
                        let draft = CourtOutcomeDraft {
                            appearance_id: appearance_id.clone(),
                            client_id: client_id.clone(),
                            matter_ids: matter_ids.clone(),
                            outcome: outcome.text().trim().to_owned(),
                            new_custody: update_custody
                                .then(|| CustodyState::ALL[*custody_idx % CustodyState::ALL.len()]),
                            new_offer: update_offer
                                .then(|| OfferState::ALL[*offer_idx % OfferState::ALL.len()]),
                            offer_summary: update_offer.then(|| opt(offer_summary.text())).flatten(),
                            mark_contacted_today: *contacted_today,
                            note: opt(note.text()),
                            next_date: schedule_next.then(|| opt(next_date.text())).flatten(),
                            next_time: schedule_next.then(|| opt(next_time.text())).flatten(),
                            next_type: schedule_next.then_some(next_type),
                            next_court_id: None,
                            next_judge: schedule_next.then(|| opt(next_judge.text())).flatten(),
                        };
                        match workspace.record_outcome_and_continue(&draft) {
                            Ok(res) => {
                                let msg = if res.next_appearance_id.is_some() {
                                    format!("Outcome logged and next setting scheduled for {}.", next_date.text().trim())
                                } else {
                                    "Court outcome recorded.".to_owned()
                                };
                                action = ModalAction::Toast(msg);
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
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
                    cases,
                    case_idx,
                    new_case_name,
                    plan,
                    production_label,
                    file_scroll,
                } => {
                    let (docs, audio, video) = plan.counts();
                    let rows = vstack(
                        inner,
                        gap,
                        &[
                            Length::Px(ui.px(28)),
                            Length::Px(ui.px(28)),
                            Length::Px(ui.px(30)),
                            Length::FILL,
                            Length::Px(ui.px(20)),
                            Length::Px(ui.px(32)),
                        ],
                    );

                    // Target Case row (existing case selector or new case name)
                    if cases.is_empty() {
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

                    // Picker bar + counts
                    let prow = hstack(
                        rows[2],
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
                        "{docs} PDF | {audio} audio | {video} video ({} skipped)",
                        plan.skipped.len()
                    );
                    ui.label_styled(prow[2], &summary, mono, palette::MUTED, Align::Right);

                    ui.flat_panel(rows[3], palette::PANEL, palette::EDGE, false);
                    if plan.files.is_empty() {
                        ui.desktop_label(
                            rows[3].inset(ui.px(12)),
                            "Pick files/folder above or drag-and-drop PDFs, audio, or video onto this window.",
                            palette::MUTED,
                            Align::Centre,
                        );
                    } else {
                        let heights = vec![ui.px(24); plan.files.len()];
                        ui.scroll_list(file_scroll, rows[3].inset(ui.px(3)), &heights, |ui, i, r| {
                            let file = &plan.files[i];
                            let cols = hstack(
                                r,
                                ui.px(6),
                                &[Length::Px(ui.px(74)), Length::FILL, Length::Px(ui.px(76))],
                            );
                            let tag = format!("{:?}", file.modality);
                            theme::status_badge(ui, cols[0], &tag, BadgeTone::Neutral);
                            ui.desktop_label(cols[1], &file.logical_name, palette::INK, Align::Left);
                            let kb = (file.byte_length / 1024).max(1);
                            ui.desktop_label(cols[2], &format!("{kb} KB"), palette::MUTED, Align::Right);
                        });
                    }

                    if let Some(err) = &error_out {
                        ui.desktop_label(rows[4], err, palette::DANGER_TEXT, Align::Left);
                    }

                    let btns = hstack(
                        rows[5],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(140))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
                        close_now = true;
                    }
                    if theme::btn(ui, btns[2], "Import Media", body_style, primary) {
                        if plan.files.is_empty() {
                            error_out = Some("Pick or drop at least one PDF, audio, or video file.".to_owned());
                            return;
                        }
                        let target_case_id = if cases.is_empty() {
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
                    label,
                    citation,
                    posture_idx,
                    elements,
                } => {
                    let mut flow = Flow::down(inner, ui.px(6));
                    for (idx, (lbl, field, ph)) in [
                        ("Offense *", &mut *label, "Offense"),
                        ("Citation", &mut *citation, "Statute citation"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let cols = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                        ui.desktop_label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }
                    let prow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.desktop_label(prow[0], "Posture", palette::MUTED, Align::Left);
                    let plabels = CHARGE_POSTURES.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(prow[1], &plabels, *posture_idx, mono, neutral, 2) {
                        *posture_idx = i;
                    }
                    ui.desktop_label(flow.take(ui.px(18)), "Elements (one per line)", palette::MUTED, Align::Left);
                    let er = flow.take(ui.px(160));
                    ui.text_area(elements, er, "One element per line", false);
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
                            grade: None,
                            elements: parsed_elements,
                        };
                        match workspace.author_charge_typed(&proposal) {
                            Ok(ch) => {
                                action = ModalAction::Toast(format!("Recorded charge '{}'.", ch.label));
                                close_now = true;
                            }
                            Err(err) => error_out = Some(err.to_string()),
                        }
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
