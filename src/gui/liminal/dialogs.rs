//! Typed modal overlays for the `liminalkit` daily-driver workspace.
//!
//! Every dialog uses explicit fields (`TextFieldState`, `TextAreaState`,
//! `Dropdown`, checkboxes) and calls the typed methods on [`Workspace`] —
//! never raw JSON templates and never manual UUID entry.

use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::ui::Overlay;
use office_core::{
    AppearanceType, CustodyState, DeadlineOrigin, MatterStatus, NoteScope, OfferState,
    PossiblePerson, ProposedClientContact, USER_ROLES,
};

use crate::gui::{
    ClientDraft, CourtDetailView, CourtOutcomeDraft, DeadlineDraft, EvidenceLink,
    GlobalSearchResults, MatterDraft, NoteDraft, SettingDraft, Workspace,
};
use crate::{
    AdvocacyKind, CaseId, ChargePosture, DiscoveryDropPlan, EdgeKind, NodeKind, NodeRef,
    ProposedCharge, ProposedElement,
};

use super::theme::{self, BadgeTone, MONO_FONT, UI_FONT, palette};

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
    },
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
    /// Seed demonstration office caseload and demo cases.
    SeedDemo,
}

const QUICK_COMMANDS: [(&str, QuickCommand); 9] = [
    ("Import Media Files...", QuickCommand::AddDiscoveryFiles),
    ("Import Media Folder...", QuickCommand::AddDiscoveryFolder),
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
        });
        self.error = None;
        self.overlay.open_dialog((460, 340));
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
            Some(ActiveModal::SwitchUser { .. }) => "Acting As",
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
                                ui.label(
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
                                ui.label(
                                    cols[1],
                                    &theme::truncate_chars(&text, 76),
                                    palette::WARN_TEXT,
                                    Align::Left,
                                );
                            }
                            PaletteRow::Command(i) => {
                                theme::status_badge(ui, cols[0], "Action", BadgeTone::Ok);
                                ui.label(cols[1], matching_cmds[i].0, palette::INK, Align::Left);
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
                                    "matter" => action = ModalAction::OpenMatter(hit.subject_id.clone()),
                                    "client" => action = ModalAction::OpenClient(hit.subject_id.clone()),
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
                        ui.label(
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
                    let enter_pressed = ui.input.keys().contains(&KeyInput::Enter);
                    claim_initial_focus(ui, rows[1]);
                    ui.text_field(name, rows[1], "Full name", false, false);

                    let role_row = hstack(
                        rows[2],
                        gap,
                        &[Length::Px(ui.px(70)), Length::FILL],
                    );
                    ui.label(role_row[0], "Role", palette::MUTED, Align::Left);
                    if let Some(i) = ui.segmented(
                        role_row[1],
                        &USER_ROLES,
                        *role_idx,
                        mono,
                        neutral,
                        2,
                    ) {
                        *role_idx = i;
                    }

                    let btns = hstack(
                        rows[3],
                        gap,
                        &[Length::FILL, Length::Px(ui.px(96)), Length::Px(ui.px(110))],
                    );
                    if theme::btn(ui, btns[1], "Cancel", body_style, neutral) {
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
                        ui.label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(st, cols[1], ph, false, false);
                    }

                    let note_rect = flow.take(ui.px(76));
                    let note_cols = hstack(note_rect, gap, &[Length::Px(ui.px(96)), Length::FILL]);
                    ui.label(note_cols[0], "Notes", palette::MUTED, Align::Left);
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
                        ui.label(
                            warn_rect.inset(ui.px(6)),
                            &format!("Possible match: {summary}"),
                            palette::WARN_TEXT,
                            Align::Left,
                        );
                    }

                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(flow.take(ui.px(18)), "Select client:", palette::MUTED, Align::Left);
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
                        ui.label(r.inset(ui.px(3)), &clients[i].1, palette::INK, Align::Left);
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
                        ui.label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }

                    let cust_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(cust_row[0], "Custody", palette::MUTED, Align::Left);
                    let cust_labels = ["Unknown", "Out", "In Custody", "Bond", "Hold"];
                    if let Some(i) = ui.segmented(cust_row[1], &cust_labels, *custody_idx, mono, neutral, 2) {
                        *custody_idx = i;
                    }

                    let offer_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(offer_row[0], "Offer", palette::MUTED, Align::Left);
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
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(crow[0], "Client", palette::MUTED, Align::Left);
                    let cname = clients
                        .get(*client_idx)
                        .map_or("(no clients)", |(_, n)| n.as_str());
                    ui.label(crow[1], cname, palette::INK, Align::Left);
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

                    ui.label(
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
                    ui.label(dt_row[0], "Date *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, dt_row[1]);
                    ui.text_field(date, dt_row[1], "YYYY-MM-DD", false, false);
                    ui.label(dt_row[2], "Time", palette::MUTED, Align::Left);
                    ui.text_field(time, dt_row[3], "HH:MM", false, false);

                    let type_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(type_row[0], "For", palette::MUTED, Align::Left);
                    let type_labels = ["Arraign", "Pretrial", "Motions", "Plea", "Trial", "Sentencing"];
                    if let Some(i) = ui.segmented(type_row[1], &type_labels, *type_idx, mono, neutral, 2) {
                        *type_idx = i;
                    }

                    for (lbl, field, ph) in [
                        ("Judge", &mut *judge, "Judge"),
                        ("Notes", &mut *notes, "Notes"),
                    ] {
                        let cols = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                        ui.label(cols[0], lbl, palette::MUTED, Align::Left);
                        ui.text_field(field, cols[1], ph, false, false);
                    }

                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(flow.take(ui.px(18)), "Matter:", palette::MUTED, Align::Left);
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
                        ui.label(r.inset(ui.px(3)), &matters[i].1, palette::INK, Align::Left);
                    });
                    for (idx, (lbl, field, ph)) in [
                        ("Description *", &mut *what, "Description"),
                        ("Due date *", &mut *due, "YYYY-MM-DD"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let cols = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                        ui.label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }
                    let orow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                    ui.label(orow[0], "Origin", palette::MUTED, Align::Left);
                    let origins = ["Statutory", "Court Ordered", "Self Imposed"];
                    if let Some(i) = ui.segmented(orow[1], &origins, *origin_idx, mono, neutral, 2) {
                        *origin_idx = i;
                    }
                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(
                        flow.take(ui.px(20)),
                        &format!("{client_name} | {} covered matter(s)", matter_ids.len()),
                        palette::INK,
                        Align::Left,
                    );

                    let orow = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(orow[0], "Outcome *", palette::MUTED, Align::Left);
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
                        ui.label(srow[0], "Offer terms", palette::MUTED, Align::Left);
                        ui.text_field(offer_summary, srow[1], "Offer terms", false, false);
                    }

                    ui.checkbox(flow.take(ui.px(22)), contacted_today, "Contacted today");

                    let nrect = flow.take(ui.px(74));
                    let ncols = hstack(nrect, gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(ncols[0], "Note", palette::MUTED, Align::Left);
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
                        ui.label(nrow[0], "Next date", palette::MUTED, Align::Left);
                        ui.text_field(next_date, nrow[1], "YYYY-MM-DD", false, false);
                        ui.text_field(next_time, nrow[2], "HH:MM", false, false);
                        ui.text_field(next_judge, nrow[3], "Judge", false, false);

                        let trow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                        ui.label(trow[0], "Next type", palette::MUTED, Align::Left);
                        let tl = ["Arraign", "Pretrial", "Motions", "Plea", "Trial", "Sentencing"];
                        if let Some(i) = ui.segmented(trow[1], &tl, *next_type_idx, mono, neutral, 2) {
                            *next_type_idx = i;
                        }
                    }

                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(rows[0], subject_label, palette::MUTED, Align::Left);
                    let ctrl_enter = ui.input.modifiers().control
                        && ui.input.keys().contains(&KeyInput::Enter);
                    claim_initial_focus(ui, rows[1]);
                    ui.text_area(body, rows[1], "Write a note...", false);
                    if let Some(err) = &error_out {
                        ui.label(rows[2], err, palette::DANGER_TEXT, Align::Left);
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
                        ui.label(crow[0], "New Case *", palette::MUTED, Align::Left);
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
                        ui.label(crow[0], "Target Case", palette::MUTED, Align::Left);
                        let cname = cases
                            .get(*case_idx % cases.len())
                            .map_or("Case", |(_, n)| n.as_str());
                        ui.label(crow[1], cname, palette::INK, Align::Left);
                        if ui.button(crow[2], "<") {
                            *case_idx = (*case_idx + cases.len() - 1) % cases.len();
                        }
                        if ui.button(crow[3], ">") {
                            *case_idx = (*case_idx + 1) % cases.len();
                        }
                    }

                    // Production label row
                    let lrow = hstack(rows[1], gap, &[Length::Px(ui.px(96)), Length::FILL]);
                    ui.label(lrow[0], "Production", palette::MUTED, Align::Left);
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
                        ui.label(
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
                            ui.label(cols[1], &file.logical_name, palette::INK, Align::Left);
                            let kb = (file.byte_length / 1024).max(1);
                            ui.label(cols[2], &format!("{kb} KB"), palette::MUTED, Align::Right);
                        });
                    }

                    if let Some(err) = &error_out {
                        ui.label(rows[4], err, palette::DANGER_TEXT, Align::Left);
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
                        match workspace.ingest_dropped_plan(production_label.text(), None, plan) {
                            Ok(outcome) => {
                                let msg = format!(
                                    "Imported {} file(s) ({} passages indexed) into '{}'.",
                                    outcome.files.len(),
                                    outcome.extracted_passages,
                                    outcome.production_label
                                );
                                action = ModalAction::DiscoveryIngested {
                                    case_id,
                                    message: msg,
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
                    ui.label(
                        flow.take(ui.px(22)),
                        &format!("Passage: {}", theme::truncate_chars(passage_preview, 72)),
                        palette::INK,
                        Align::Left,
                    );
                    let rel_row = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(rel_row[0], "Relation", palette::MUTED, Align::Left);
                    let rlabels = LINK_RELATIONS.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(rel_row[1], &rlabels, *relation_idx, mono, neutral, 2) {
                        *relation_idx = i;
                    }

                    ui.label(flow.take(ui.px(18)), "Proposition", palette::MUTED, Align::Left);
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
                        ui.label(
                            r.inset(ui.px(3)),
                            &theme::truncate_chars(&propositions[i].1, 70),
                            palette::INK,
                            Align::Left,
                        );
                    });

                    let nrow = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                    ui.label(nrow[0], "New prop.", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, nrow[1]);
                    ui.text_field(new_proposition, nrow[1], "New proposition", false, false);

                    let rat_row = hstack(flow.take(ui.px(84)), gap, &[Length::Px(ui.px(108)), Length::FILL]);
                    ui.label(rat_row[0], "Rationale *", palette::MUTED, Align::Left);
                    ui.text_area(rationale, rat_row[1], "Rationale", false);

                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                        ui.label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }
                    let prow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(88)), Length::FILL]);
                    ui.label(prow[0], "Posture", palette::MUTED, Align::Left);
                    let plabels = CHARGE_POSTURES.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(prow[1], &plabels, *posture_idx, mono, neutral, 2) {
                        *posture_idx = i;
                    }
                    ui.label(flow.take(ui.px(18)), "Elements (one per line)", palette::MUTED, Align::Left);
                    let er = flow.take(ui.px(160));
                    ui.text_area(elements, er, "One element per line", false);
                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(krow[0], "Kind", palette::MUTED, Align::Left);
                    let klabels = ADVOCACY_KINDS.map(|(l, _)| l);
                    if let Some(i) = ui.segmented(krow[1], &klabels, *kind_idx, mono, neutral, 2) {
                        *kind_idx = i;
                    }
                    let trow = hstack(flow.take(ui.px(28)), gap, &[Length::Px(ui.px(74)), Length::FILL]);
                    ui.label(trow[0], "Title *", palette::MUTED, Align::Left);
                    claim_initial_focus(ui, trow[1]);
                    ui.text_field(title, trow[1], "Title", false, false);

                    let br = flow.take(ui.px(180));
                    ui.text_area(body, br, "Analysis / notes", false);
                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                    ui.label(flow.take(ui.px(20)), client_name, palette::INK, Align::Left);
                    let krow = hstack(flow.take(ui.px(26)), gap, &[Length::Px(ui.px(74)), Length::FILL]);
                    ui.label(krow[0], "Type", palette::MUTED, Align::Left);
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
                        ui.label(cols[0], lbl, palette::MUTED, Align::Left);
                        if idx == 0 {
                            claim_initial_focus(ui, cols[1]);
                        }
                        ui.text_field(field, cols[1], ph, false, false);
                    }
                    if let Some(err) = &error_out {
                        ui.label(flow.take(ui.px(20)), err, palette::DANGER_TEXT, Align::Left);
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
                        ui.label(rows[1], err, palette::DANGER_TEXT, Align::Left);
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
