//! Screen 2: Clients & Cases — caseload browser plus the unified 4-tab
//! Client & Matter workspace.
//!
//! Tabs:
//! 1. **Client Sheet** — one person's whole file on one page: flags, the
//!    coverage note, a block per cause number (bond, credit, facts, cited
//!    passages, discovery, issues, deadlines), and the dated case log with a
//!    one-line entry. Every field is optional and edited in place.
//! 2. **Discovery & Viewer** — drop-folder intake, production arrival cards,
//!    case search, clickable passages, embedded `exprim` PDF viewer with
//!    locator highlight box, embedded `rodio` audio player with millisecond
//!    seek, and 1-click Review / Verify / Reject / Link / Privileged Note.
//! 3. **Analysis** — structured clickable Standing & Gaps, Competing Timelines,
//!    Charges & Proposition Packets, and Privileged Issues.
//! 4. **Brief & Export** — deterministic Case Digest, printable HTML exports
//!    (Disclosable vs. Privileged Work File), and canonical JSON export.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use desktop_common::pdf_search::extract_plain_text;
use liminalkit::prelude::*;
use liminalkit::raster::{Bitmap, Fit, PreparedImage};
use liminalkit::text::TextStyle;
use office_core::{
    CaseDocumentCategory, CaseDocumentView, ClientField, MatterField, NoteKind,
};

use crate::gui::{LogDraft, SheetField, Workspace, parse_log_line};
use crate::{
    CaseId, ClientSheet, DisclosureRestriction, EnrichmentPassage, ExportAudience, NodeKind,
    NodeRef, PreviewDescriptor, ReviewState, SearchHit, SearchPage, SearchRequest,
    SheetCitationState, SheetEvidence, SheetMatter, VisualSearchHit,
};

use super::audio_player::{AudioPlayerAction, EmbeddedAudioPlayer, format_ms};
use super::dialogs::LegalStatePickerKind;
use super::pdf_viewer::{EmbeddedPdfViewer, PdfViewerAction};
use super::search_bar::OpenCaseContext;
use super::theme::{self, BadgeTone, DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Number of ranked discovery hits shown per search page.
const SEARCH_PAGE_SIZE: u32 = 50;

/// Actions bubbled from the Matter workspace up to the root shell.
#[derive(Debug, Clone)]
pub enum MatterAction {
    /// Nothing to bubble.
    None,
    /// Show a status toast.
    Toast(String),
    /// Open `rfd` file picker for discovery files.
    PickDiscoveryFiles,
    /// Open `rfd` folder picker for a discovery folder.
    PickDiscoveryFolder,
    /// Open New Client modal.
    NewClient,
    /// Open New Matter modal.
    NewMatter,
    /// Open New Deadline modal for a matter.
    NewDeadline(String),
    /// Open Add Client Contact modal.
    AddContact {
        /// Client id.
        client_id: String,
        /// Client name.
        client_name: String,
    },
    /// Open Revise Note modal.
    ReviseNote {
        /// Note id.
        note_id: String,
        /// Current body.
        body: String,
    },
    /// Open the in-place editor for one field of the client sheet.
    EditField {
        /// Which field.
        target: SheetField,
        /// What it says now.
        current: String,
    },
    /// Open the Add Alert modal for a client.
    AddAlert(String),
    /// Open the custody-period modal for a matter.
    CustodyPeriod {
        /// Matter id.
        matter_id: String,
        /// `(period id, first day held)` when a period is still open.
        open_period: Option<(String, String)>,
    },
    /// Open the client's printable sheet in the browser.
    PrintSheet(String),
    /// Open Link Evidence modal for a passage.
    LinkPassage {
        /// Content id.
        content_id: String,
        /// Short text preview.
        preview: String,
    },
    /// Open New Charge modal.
    NewCharge,
    /// Open New Privileged Issue modal (optional title prefill).
    NewIssue,
    /// Open New Privileged Issue modal with a prefilled title (from Proof Outline).
    NewIssuePrefilled(String),
    /// Open in-place Add Proposition modal mapped to one statutory element.
    NewPropositionForElement {
        /// Element identifier.
        element_id: String,
        /// Element wording.
        element_label: String,
    },
    /// Open dedicated count-by-count Record Judgment modal for a matter.
    RecordJudgment(String),
    /// Open Amsterdam procedural stage checklists for a matter.
    OpenMatterChecklist {
        /// Matter identifier.
        matter_id: String,
        /// Matter display label.
        matter_label: String,
        /// Client identifier.
        client_id: String,
        /// Whether an evidence case is linked.
        has_evidence_case: bool,
    },
    /// Open privileged Pozner & Dodd Cross-Examination Chapter Builder for a witness.
    OpenCrossChapters {
        /// Witness entity identifier.
        witness_entity_id: String,
        /// Witness display name.
        witness_name: String,
    },
    /// Enter keyboard Deep Enrichment Sweep for the active case.
    OpenSweep(Option<String>),
    /// Open modular Deep Analysis / Overnight modal (audio sync, visual finder, diarization).
    OpenDeepAnalysis,
    /// Save HTML export via `rfd` or open in browser.
    PrintHtml(ExportAudience),
    /// Save canonical JSON export.
    SaveJson(ExportAudience),
    /// Wake the background intake coordinator after queueing/retrying a job.
    WakeCoordinator,
    /// Open the background intake queue, per-item errors, and receipts.
    OpenIntakeQueue,
    /// Load the demo docket and discovery fixtures from an empty caseload.
    SeedDemo,
    /// Open the explicit selection dialog for Custody, Offer, or Case Status.
    PickLegalState {
        /// Owning matter identifier.
        matter_id: String,
        /// Human caption shown in the dialog header.
        matter_label: String,
        /// Which substantive legal status is being changed.
        kind: LegalStatePickerKind,
        /// Current stored enum value.
        current: String,
        /// Current optional offer summary (only populated for `Offer`).
        summary: Option<String>,
    },
    /// Open `rfd` file picker to attach an ordinary (non-evidence) case document.
    PickCaseDocument {
        /// Target matter identifier.
        matter_id: String,
        /// Selected default category.
        category: CaseDocumentCategory,
    },
}

/// Saved per-case UI working position restored cleanly when reopening a case.
#[derive(Debug, Clone)]
struct MatterSession {
    active_tab: usize,
    selected_doc_id: Option<String>,
    selected_source_id: Option<String>,
    selected_content_id: Option<String>,
    pdf_page: u32,
    pdf_scroll_y: i32,
    search_query: String,
    analysis_subtab: usize,
}

/// Navigation history entry for Back / Forward switching between cases.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NavTarget {
    Client(String),
    Matter(String),
    StandaloneCase(CaseId),
}

/// Persistent state for the Clients & Cases / Matter Workspace screen.
pub struct MatterScreen {
    /// When true (`gideon-intake` standalone), hides Office Case File & Documents tabs.
    intake_only: bool,
    selected_client_id: Option<String>,
    selected_matter_id: Option<String>,
    /// Standalone evidence case opened directly (e.g., seeded demo case with no office matter).
    standalone_case_id: Option<CaseId>,
    active_tab: usize,
    caseload_filter: TextFieldState,
    caseload_scroll: ScrollState,
    client_overview_scroll: ScrollState,

    // Per-case working session memory & navigation history
    sessions: HashMap<String, MatterSession>,
    nav_history: Vec<NavTarget>,
    nav_cursor: Option<usize>,

    // Ordinary Case Documents tab
    doc_search_field: TextFieldState,
    doc_category_idx: usize,
    selected_doc_id: Option<String>,
    doc_list_scroll: ScrollState,
    doc_text_preview: Option<String>,
    doc_pdf_viewer: EmbeddedPdfViewer,

    // Client Sheet tab
    log_line: TextFieldState,
    log_long: TextAreaState,
    log_is_long: bool,
    log_kind_idx: usize,  // index into NoteKind::LOGGED
    log_scope_idx: usize, // 0=All causes, 1=This cause
    log_filter: usize,    // 0=All, then NoteKind::LOGGED
    file_left_scroll: ScrollState,
    notes_scroll: ScrollState,

    // Discovery & Viewer tab
    search_field: TextFieldState,
    visual_search_mode: bool,
    search_results: Option<Vec<SearchHit>>,
    visual_results: Option<Vec<VisualSearchHit>>,
    /// Faceted, paginated discovery search page for the active text query.
    search_page: Option<SearchPage>,
    /// Ranked offset of the current `SearchPage`.
    search_offset: u32,
    /// Whether hits are grouped under expandable document headers.
    group_by_doc: bool,
    /// Whether the search is restricted to the selected source.
    this_doc_only: bool,
    /// Selected media-type facet keys (empty keeps every media type).
    media_filter: Vec<String>,
    /// Selected production facet key, if any.
    production_filter: Option<String>,
    /// Selected review-state filter, if any.
    review_filter: Option<String>,
    /// Document groups the reviewer has expanded.
    expanded_groups: std::collections::HashSet<String>,
    /// Scroll state for the left-hand filter/inventory column.
    filter_scroll: ScrollState,
    selected_source_id: Option<String>,
    selected_content_id: Option<String>,
    sources_scroll: ScrollState,
    passages_scroll: ScrollState,
    current_preview: Option<PreviewDescriptor>,
    still_idx: usize,
    still_preview_cache: Option<(PathBuf, u32, u32, PreparedImage)>,
    pdf_viewer: EmbeddedPdfViewer,
    audio_player: EmbeddedAudioPlayer,

    // Analysis tab
    analysis_subtab: usize, // 0=Standing & Gaps, 1=Timeline, 2=Charges & Packets, 3=Privileged Issues
    analysis_scroll: ScrollState,

    // Brief & Export tab
    brief_scroll: ScrollState,
}

impl MatterScreen {
    /// Creates the screen with its embedded PDF worker and audio player.
    pub fn new() -> Self {
        Self {
            intake_only: false,
            selected_client_id: None,
            selected_matter_id: None,
            standalone_case_id: None,
            active_tab: 0,
            caseload_filter: TextFieldState::new(),
            caseload_scroll: ScrollState::default(),
            client_overview_scroll: ScrollState::default(),
            sessions: HashMap::new(),
            nav_history: Vec::new(),
            nav_cursor: None,
            doc_search_field: TextFieldState::new(),
            doc_category_idx: 5, // AttorneyWorkProduct default
            selected_doc_id: None,
            doc_list_scroll: ScrollState::default(),
            doc_text_preview: None,
            doc_pdf_viewer: EmbeddedPdfViewer::new(),
            log_line: TextFieldState::new(),
            log_long: TextAreaState::new(),
            log_is_long: false,
            // A memo is the kind that claims nothing about who was dealt with.
            log_kind_idx: NoteKind::LOGGED.len() - 1,
            log_scope_idx: 0,
            log_filter: 0,
            file_left_scroll: ScrollState::default(),
            notes_scroll: ScrollState::default(),
            search_field: TextFieldState::new(),
            visual_search_mode: false,
            search_results: None,
            visual_results: None,
            search_page: None,
            search_offset: 0,
            group_by_doc: true,
            this_doc_only: false,
            media_filter: Vec::new(),
            production_filter: None,
            review_filter: None,
            expanded_groups: std::collections::HashSet::new(),
            filter_scroll: ScrollState::default(),
            selected_source_id: None,
            selected_content_id: None,
            sources_scroll: ScrollState::default(),
            passages_scroll: ScrollState::default(),
            current_preview: None,
            still_idx: 0,
            still_preview_cache: None,
            pdf_viewer: EmbeddedPdfViewer::new(),
            audio_player: EmbeddedAudioPlayer::new(),
            analysis_subtab: 0,
            analysis_scroll: ScrollState::default(),
            brief_scroll: ScrollState::default(),
        }
    }

    /// Configures whether the screen runs in standalone `gideon-intake` mode.
    pub fn set_intake_only(&mut self, intake_only: bool) {
        self.intake_only = intake_only;
    }

    /// Attaches the window waker to the embedded PDF raster workers.
    pub fn attach_waker(&self, waker: liminalkit::windowing::Waker) {
        self.pdf_viewer.attach_waker(waker.clone());
        self.doc_pdf_viewer.attach_waker(waker);
    }

    /// Whether the embedded audio player is currently playing.
    pub const fn is_audio_playing(&self) -> bool {
        self.audio_player.is_playing()
    }

    /// Mutable access to both embedded viewers for evidence review sweep.
    pub fn viewers_mut(&mut self) -> (&mut EmbeddedPdfViewer, &mut EmbeddedAudioPlayer) {
        (&mut self.pdf_viewer, &mut self.audio_player)
    }

    const fn discovery_tab_idx(&self) -> usize {
        if self.intake_only { 0 } else { 2 }
    }

    const fn preparation_tab_idx(&self) -> usize {
        if self.intake_only { 1 } else { 3 }
    }

    fn current_session_key(&self) -> Option<String> {
        if let Some(mid) = &self.selected_matter_id {
            Some(format!("matter:{mid}"))
        } else {
            self.standalone_case_id
                .as_ref()
                .map(|cid| format!("case:{}", cid.0))
        }
    }

    fn save_current_session(&mut self) {
        let Some(key) = self.current_session_key() else {
            return;
        };
        let session = MatterSession {
            active_tab: self.active_tab,
            selected_doc_id: self.selected_doc_id.clone(),
            selected_source_id: self.selected_source_id.clone(),
            selected_content_id: self.selected_content_id.clone(),
            pdf_page: self.pdf_viewer.page(),
            pdf_scroll_y: self.pdf_viewer.scroll_y(),
            search_query: self.search_field.text().to_owned(),
            analysis_subtab: self.analysis_subtab,
        };
        self.sessions.insert(key, session);
    }

    fn push_nav(&mut self, target: NavTarget) {
        if let Some(cur) = self.nav_cursor {
            if self.nav_history.get(cur) == Some(&target) {
                return;
            }
            self.nav_history.truncate(cur + 1);
        }
        self.nav_history.push(target);
        if self.nav_history.len() > 32 {
            self.nav_history.remove(0);
        }
        self.nav_cursor = Some(self.nav_history.len() - 1);
    }

    fn navigate_step(&mut self, workspace: &mut Workspace, delta: isize) {
        let Some(cur) = self.nav_cursor else {
            return;
        };
        let next = cur as isize + delta;
        if next < 0 || (next as usize) >= self.nav_history.len() {
            return;
        }
        let target = self.nav_history[next as usize].clone();
        self.nav_cursor = Some(next as usize);
        match target {
            NavTarget::Client(cid) => self.open_client_overview_inner(workspace, &cid, false),
            NavTarget::Matter(mid) => self.open_matter_inner(workspace, &mid, false),
            NavTarget::StandaloneCase(cid) => self.open_evidence_case_inner(workspace, cid, false),
        }
    }

    /// Opens the dedicated Client Overview screen showing the client's details,
    /// contacts, alerts, and every matter instead of jumping to an arbitrary first matter.
    pub fn open_client_overview(&mut self, workspace: &mut Workspace, client_id: &str) {
        self.open_client_overview_inner(workspace, client_id, true);
    }

    fn open_client_overview_inner(
        &mut self,
        workspace: &mut Workspace,
        client_id: &str,
        record_history: bool,
    ) {
        self.save_current_session();
        self.selected_client_id = Some(client_id.to_owned());
        self.selected_matter_id = None;
        self.standalone_case_id = None;
        self.pdf_viewer.clear();
        self.doc_pdf_viewer.clear();
        self.audio_player.stop();
        workspace.clear_context();
        if record_history {
            self.push_nav(NavTarget::Client(client_id.to_owned()));
        }
    }

    /// Opens a specific office matter, establishes an authoritative
    /// [`crate::gui::CaseContext`], clears all prior preview state, and restores
    /// any previously saved working position after validating ownership.
    pub fn open_matter(&mut self, workspace: &mut Workspace, matter_id: &str) {
        self.open_matter_inner(workspace, matter_id, true);
    }

    fn open_matter_inner(
        &mut self,
        workspace: &mut Workspace,
        matter_id: &str,
        record_history: bool,
    ) {
        self.save_current_session();
        self.selected_client_id = None;
        self.selected_matter_id = Some(matter_id.to_owned());
        self.standalone_case_id = None;
        self.search_results = None;
        self.visual_results = None;
        self.search_page = None;
        self.search_offset = 0;
        self.selected_source_id = None;
        self.selected_content_id = None;
        self.selected_doc_id = None;
        self.doc_text_preview = None;
        self.current_preview = None;
        self.still_preview_cache = None;
        self.pdf_viewer.clear();
        self.doc_pdf_viewer.clear();
        self.audio_player.stop();
        let ctx = workspace.select_matter_context(matter_id).ok();
        if ctx.is_none() {
            workspace.clear_active_case();
        }
        if record_history {
            self.push_nav(NavTarget::Matter(matter_id.to_owned()));
        }
        // Restore per-case session only after validating that objects belong to this matter.
        let key = format!("matter:{matter_id}");
        if let Some(saved) = self.sessions.get(&key).cloned() {
            self.active_tab = saved.active_tab.min(3);
            self.analysis_subtab = saved.analysis_subtab.min(5);
            self.search_field.set_text(saved.search_query);
            if let Some(doc_id) = saved.selected_doc_id
                && let Ok(docs) = workspace.matter_documents(matter_id)
                && let Some(doc) = docs.iter().find(|d| d.id == doc_id)
            {
                self.select_case_document(workspace, doc);
            }
            if workspace.active_case().is_some()
                && let Some(src_id) = saved.selected_source_id
                && let Ok(sources) = workspace.enrichment_sources()
                && let Some(src) = sources.iter().find(|s| s.source_id == src_id)
            {
                self.selected_source_id = Some(src.source_id.clone());
                self.selected_content_id = saved.selected_content_id;
                self.sync_preview_for_source(workspace, &src.source_id, &src.kind);
                if saved.pdf_page > 1
                    && let Some(path) = self.pdf_viewer.path().map(Path::to_path_buf)
                {
                    let sha = workspace
                        .source_sha256(&src.source_id)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    self.pdf_viewer
                        .show_identified(&src.source_id, &sha, path, saved.pdf_page, None, true);
                    self.pdf_viewer.set_scroll_y(saved.pdf_scroll_y);
                }
            }
        } else {
            self.active_tab = 0;
            self.search_field.set_text("");
        }
    }

    /// Opens a standalone evidence case directly on the Discovery tab.
    pub fn open_evidence_case(&mut self, workspace: &mut Workspace, case_id: CaseId) {
        self.open_evidence_case_inner(workspace, case_id, true);
    }

    fn open_evidence_case_inner(
        &mut self,
        workspace: &mut Workspace,
        case_id: CaseId,
        record_history: bool,
    ) {
        self.save_current_session();
        if workspace.select_standalone_case_context(&case_id).is_err() {
            workspace.clear_active_case();
        }
        self.selected_client_id = None;
        self.selected_matter_id = None;
        self.standalone_case_id = Some(case_id.clone());
        self.active_tab = if self.intake_only { 0 } else { 2 }; // Discovery
        self.search_results = None;
        self.visual_results = None;
        self.search_page = None;
        self.search_offset = 0;
        self.selected_source_id = None;
        self.selected_content_id = None;
        self.selected_doc_id = None;
        self.doc_text_preview = None;
        self.current_preview = None;
        self.still_preview_cache = None;
        self.pdf_viewer.clear();
        self.doc_pdf_viewer.clear();
        self.audio_player.stop();
        if record_history {
            self.push_nav(NavTarget::StandaloneCase(case_id));
        }
    }

    /// Selects and previews an ordinary case document in the `DOCUMENTS` tab.
    pub fn select_case_document(&mut self, workspace: &Workspace, doc: &CaseDocumentView) {
        self.selected_doc_id = Some(doc.id.clone());
        let path = PathBuf::from(&doc.stored_path);
        if doc.mime_type == "application/pdf" {
            self.doc_text_preview = None;
            let verified = workspace
                .verify_case_document_hash(&doc.latest_revision_id)
                .unwrap_or(false);
            self.doc_pdf_viewer
                .show_identified(&doc.id, &doc.sha256, path, 1, None, verified);
        } else {
            self.doc_pdf_viewer.clear();
            self.doc_text_preview = extract_plain_text(&path).ok().map(|s| {
                if s.chars().count() > 6000 {
                    format!("{}...", s.chars().take(6000).collect::<String>())
                } else {
                    s
                }
            });
        }
    }

    /// Switches to the `DOCUMENTS` tab and selects a newly attached document.
    pub fn after_case_document_attached(&mut self, workspace: &Workspace, doc: &CaseDocumentView) {
        if !self.intake_only {
            self.active_tab = 1;
        }
        self.select_case_document(workspace, doc);
    }

    /// Whether the caseload browser (rather than an open matter/case) is shown.
    pub const fn is_caseload_view(&self) -> bool {
        self.selected_matter_id.is_none() && self.standalone_case_id.is_none()
    }

    /// Returns the currently opened matter/case context for the top-bar search,
    /// or `None` when viewing the caseload browser.
    pub fn open_case_context(&self, workspace: &Workspace) -> Option<OpenCaseContext> {
        if let Some(mid) = self.selected_matter_id.as_deref() {
            let label = workspace.matter_workspace(mid).map_or_else(
                |_| "Current Matter".to_owned(),
                |mv| match mv.matter.court_number.as_deref() {
                    Some(num) => format!("{} ({num})", mv.client.display_name),
                    None => mv.client.display_name,
                },
            );
            return Some(OpenCaseContext {
                matter_id: Some(mid.to_owned()),
                case_id: None, // Resolved from the matter itself so unlinked matters stay isolated.
                label,
            });
        }
        if let Some(cid) = self.standalone_case_id.as_ref() {
            let label = workspace
                .cases()
                .iter()
                .find(|(id, _)| id == cid)
                .map_or_else(|| "Current Case".to_owned(), |(_, name)| name.clone());
            return Some(OpenCaseContext {
                matter_id: None,
                case_id: Some(cid.clone()),
                label,
            });
        }
        None
    }

    /// Opens an evidence case via its linked office matter when one exists, or
    /// as a standalone evidence case otherwise.
    pub fn open_case_or_linked_matter(&mut self, workspace: &mut Workspace, case_id: CaseId) {
        if let Some(mid) = workspace.matter_id_for_case(&case_id) {
            self.open_matter(workspace, &mid);
        } else {
            self.open_evidence_case(workspace, case_id);
        }
    }

    /// Jumps straight to one discovery source in `Discovery`.
    pub fn jump_to_source(&mut self, workspace: &Workspace, source_id: &str) {
        self.active_tab = self.discovery_tab_idx();
        self.visual_search_mode = false;
        self.visual_results = None;
        self.search_results = None;
        self.search_page = None;
        self.search_offset = 0;
        self.selected_source_id = Some(source_id.to_owned());
        self.selected_content_id = None;
        self.current_preview = None;
        self.still_preview_cache = None;
        self.pdf_viewer.clear();
        self.audio_player.stop();
        if let Ok(passages) = workspace.source_passages(source_id)
            && let Some(first) = passages.first()
        {
            self.selected_content_id = Some(first.content_id.clone());
            self.sync_preview_for_passage(workspace, first);
        } else if let Ok(sources) = workspace.enrichment_sources()
            && let Some(src) = sources.iter().find(|s| s.source_id == source_id)
        {
            self.sync_preview_for_source(workspace, &src.source_id, &src.kind);
        }
    }

    /// Jumps straight to a specific passage in `Discovery & Viewer`, syncing
    /// both the embedded viewer and the local Discovery hit list.
    pub fn jump_to_passage(
        &mut self,
        workspace: &Workspace,
        content_id: &str,
        source_name: &str,
        query: &str,
    ) {
        self.active_tab = self.discovery_tab_idx();
        self.visual_search_mode = false;
        self.visual_results = None;
        self.selected_content_id = Some(content_id.to_owned());
        if !query.trim().is_empty() {
            self.search_field.set_text(query.trim());
            let hits = workspace.live_search_hits(query, 100);
            self.search_results = (!hits.is_empty()).then_some(hits);
        }
        let sources = workspace.enrichment_sources().unwrap_or_default();
        for src in &sources {
            if src.name == source_name
                && let Ok(passages) = workspace.source_passages(&src.source_id)
                && let Some(found) = passages.into_iter().find(|p| p.content_id == content_id)
            {
                self.selected_source_id = Some(src.source_id.clone());
                self.sync_preview_for_passage(workspace, &found);
                return;
            }
        }
        // Fallback: scan all sources if the display name was non-unique.
        for src in &sources {
            if let Ok(passages) = workspace.source_passages(&src.source_id)
                && let Some(found) = passages.into_iter().find(|p| p.content_id == content_id)
            {
                self.selected_source_id = Some(src.source_id.clone());
                self.sync_preview_for_passage(workspace, &found);
                return;
            }
        }
    }

    /// Jumps to `Discovery & Viewer` pre-searched for a person/entity name so
    /// every passage mentioning them in this case is immediately listed.
    pub fn jump_to_person_search(&mut self, workspace: &Workspace, name: &str) {
        self.active_tab = self.discovery_tab_idx();
        self.visual_search_mode = false;
        self.visual_results = None;
        self.search_field.set_text(name.trim());
        let hits = workspace.live_search_hits(name, 100);
        let first_hit = hits.first().cloned();
        self.search_results = Some(hits);
        if let Some(hit) = first_hit {
            self.selected_content_id = Some(hit.id.clone());
            let sources = workspace.enrichment_sources().unwrap_or_default();
            for src in &sources {
                if src.name == hit.source
                    && let Ok(passages) = workspace.source_passages(&src.source_id)
                    && let Some(found) = passages.into_iter().find(|p| p.content_id == hit.id)
                {
                    self.selected_source_id = Some(src.source_id.clone());
                    self.sync_preview_for_passage(workspace, &found);
                    break;
                }
            }
        } else {
            self.selected_content_id = None;
            self.current_preview = None;
            self.still_preview_cache = None;
            self.pdf_viewer.clear();
            self.audio_player.stop();
        }
    }

    /// Jumps to the `Case File` tab of the open matter.
    pub fn jump_to_client_sheet(&mut self) {
        self.active_tab = 0;
    }

    /// Jumps to `Preparation` on a specific subtab (`0`=Proof Outline,
    /// `1`=Evidence & Gaps, `2`=Timeline, `3`=Witnesses & Cross, `4`=Privileged Issues, `5`=Digest & Export).
    pub fn jump_to_analysis(&mut self, subtab: usize) {
        self.active_tab = self.preparation_tab_idx();
        self.analysis_subtab = subtab.min(5);
    }

    /// Refreshes discovery state after a drop-folder ingestion.
    pub fn after_discovery_ingested(&mut self) {
        self.active_tab = self.discovery_tab_idx();
        self.search_results = None;
        self.search_page = None;
        self.search_offset = 0;
        self.selected_source_id = None;
        self.selected_content_id = None;
    }

    /// Draws the Caseload Browser, dedicated Client Overview, or open Matter/Case Workspace.
    pub fn draw(&mut self, ui: &mut Ui<'_>, area: Rect, workspace: &mut Workspace) -> MatterAction {
        if self.selected_matter_id.is_none() && self.standalone_case_id.is_none() {
            if let Some(cid) = self.selected_client_id.clone() {
                return self.draw_client_overview(ui, area, workspace, &cid);
            }
            return self.draw_caseload(ui, area, workspace);
        }
        self.draw_workspace(ui, area, workspace)
    }

    fn draw_client_overview(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        client_id: &str,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let Ok(profile) = workspace.client_profile(client_id) else {
            self.selected_client_id = None;
            return MatterAction::None;
        };

        let rows = vstack(area, gap, &[Length::Px(ui.px(40)), Length::FILL]);
        let header = ui.flat_panel(rows[0], palette::PANEL, palette::EDGE, false);
        let hcols = hstack(
            header,
            ui.px(6),
            &[
                Length::Px(ui.px(88)),
                Length::Px(ui.px(28)),
                Length::Px(ui.px(28)),
                Length::FILL,
                Length::Px(ui.px(116)),
                Length::Px(ui.px(116)),
            ],
        );
        if theme::btn(ui, hcols[0], "< Caseload", body, neutral) {
            self.selected_client_id = None;
            return MatterAction::None;
        }
        if ui.button(hcols[1], "<") {
            self.navigate_step(workspace, -1);
            return MatterAction::None;
        }
        if ui.button(hcols[2], ">") {
            self.navigate_step(workspace, 1);
            return MatterAction::None;
        }
        ui.desktop_label(
            hcols[3],
            &format!("Client Overview — {}", profile.display_name),
            palette::INK,
            Align::Left,
        );
        if theme::btn(ui, hcols[4], "+ Contact", body, neutral) {
            action = MatterAction::AddContact {
                client_id: profile.id.clone(),
                client_name: profile.display_name.clone(),
            };
        }
        if theme::btn(ui, hcols[5], "+ New Matter", body, primary) {
            action = MatterAction::NewMatter;
        }

        let cols = hstack(rows[1], gap, &[Length::Flex(2.0), Length::Flex(3.0)]);
        let left = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let lrows = vstack(
            left.inset(ui.px(12)),
            ui.px(6),
            &[
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::Px(ui.px(22)),
                Length::FILL,
            ],
        );
        ui.desktop_label(lrows[0], "CLIENT PROFILE", palette::ACCENT, Align::Left);
        ui.label_styled(
            lrows[1],
            &format!(
                "Date of birth: {}",
                profile.date_of_birth.as_deref().unwrap_or("Not recorded")
            ),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            lrows[2],
            &format!(
                "Language: {}",
                profile
                    .preferred_language
                    .as_deref()
                    .unwrap_or("Not recorded")
            ),
            mono,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            lrows[3],
            &format!("Contacts: {}", profile.contacts.len()),
            mono,
            palette::MUTED,
            Align::Left,
        );
        let contact_summary = profile
            .contacts
            .iter()
            .map(|c| format!("{}: {}", theme::pretty_enum(&c.kind), c.value))
            .collect::<Vec<_>>()
            .join("  |  ");
        ui.desktop_label(
            lrows[4],
            if contact_summary.is_empty() {
                "No contacts recorded yet."
            } else {
                &contact_summary
            },
            palette::INK,
            Align::Left,
        );

        let right = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);
        let rrows = vstack(
            right.inset(ui.px(10)),
            ui.px(6),
            &[Length::Px(ui.px(24)), Length::FILL],
        );
        ui.desktop_label(
            rrows[0],
            &format!("MATTERS ({})", profile.matters.len()),
            palette::ACCENT,
            Align::Left,
        );
        if profile.matters.is_empty() {
            ui.desktop_label(
                rrows[1].inset(ui.px(10)),
                "No matters open for this client yet. Use + New Matter above to open one.",
                palette::MUTED,
                Align::Left,
            );
        } else {
            let heights = vec![ui.px(52); profile.matters.len()];
            let mut open_mid = None;
            ui.scroll_list(
                &mut self.client_overview_scroll,
                rrows[1],
                &heights,
                |ui, i, r| {
                    let m = &profile.matters[i];
                    let card = ui.flat_panel(r.inset(ui.px(2)), 0xf8f7f3, palette::EDGE, false);
                    let mc = hstack(
                        card.inset(ui.px(6)),
                        gap,
                        &[Length::FILL, Length::Px(ui.px(88))],
                    );
                    let ml = vstack(mc[0], ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                    ui.desktop_label(ml[0], &m.caption, palette::INK, Align::Left);
                    let sub = format!(
                        "{}  |  {}  |  {}",
                        m.court_number.as_deref().unwrap_or("No docket #"),
                        theme::pretty_enum(&m.status),
                        theme::pretty_enum(&m.custody_state)
                    );
                    ui.label_styled(ml[1], &sub, mono, palette::MUTED, Align::Left);
                    if theme::btn(ui, mc[1], "Open", body, primary) {
                        open_mid = Some(m.id.clone());
                    }
                },
            );
            if let Some(mid) = open_mid {
                self.open_matter(workspace, &mid);
            }
        }
        action
    }

    fn draw_caseload(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
    ) -> MatterAction {
        enum CaseloadRow {
            Matter(String, String),
            StandaloneCase(CaseId, String),
        }
        let mut action = MatterAction::None;
        let gap = ui.px(10);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let bar = hstack(
            rows[0],
            ui.px(6),
            &[Length::FILL, Length::Px(ui.px(110)), Length::Px(ui.px(116))],
        );
        ui.text_field(&mut self.caseload_filter, bar[0], "Filter...", false, false);
        if theme::btn(ui, bar[1], "+ New Client", body, neutral) {
            action = MatterAction::NewClient;
        }
        if theme::btn(ui, bar[2], "+ New Matter", body, primary) {
            action = MatterAction::NewMatter;
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let filter = self.caseload_filter.text().trim().to_ascii_lowercase();

        let mut entries = Vec::new();
        for (id, label) in workspace.office_matters().unwrap_or_default() {
            if filter.is_empty() || label.to_ascii_lowercase().contains(&filter) {
                entries.push(CaseloadRow::Matter(id, label));
            }
        }
        for (cid, cname) in workspace.cases() {
            if filter.is_empty() || cname.to_ascii_lowercase().contains(&filter) {
                entries.push(CaseloadRow::StandaloneCase(cid.clone(), cname.clone()));
            }
        }

        if entries.is_empty() {
            let empty_area = panel.inset(ui.px(16));
            let erows = vstack(
                empty_area,
                ui.px(10),
                &[Length::Px(ui.px(24)), Length::Px(ui.px(32)), Length::FILL],
            );
            ui.desktop_label(erows[0], "No matters yet.", palette::MUTED, Align::Left);
            if filter.is_empty()
                && theme::btn(
                    ui,
                    Rect::new(erows[1].x, erows[1].y, ui.px(260), erows[1].h),
                    "Load Demo Docket & Discovery",
                    body,
                    theme::primary_button(),
                )
            {
                action = MatterAction::SeedDemo;
            }
            return action;
        }

        let heights = vec![ui.px(32); entries.len()];
        let mut open_matter_id = None;
        let mut open_case_id = None;
        ui.scroll_list(&mut self.caseload_scroll, panel, &heights, |ui, i, r| {
            if ui.input.hovering(r) {
                ui.painter.fill_rect(r, palette::HOVER);
            }
            if ui.input.take_click(r) {
                match &entries[i] {
                    CaseloadRow::Matter(id, _) => open_matter_id = Some(id.clone()),
                    CaseloadRow::StandaloneCase(cid, _) => open_case_id = Some(cid.clone()),
                }
            }
            let cols = hstack(
                r.inset(ui.px(4)),
                ui.px(8),
                &[Length::Px(ui.px(110)), Length::FILL, Length::Px(ui.px(74))],
            );
            match &entries[i] {
                CaseloadRow::Matter(_, label) => {
                    theme::status_badge(ui, cols[0], "Office Matter", BadgeTone::Ok);
                    ui.desktop_label(cols[1], label, palette::INK, Align::Left);
                    ui.desktop_label(cols[2], "Open >", palette::ACCENT, Align::Right);
                }
                CaseloadRow::StandaloneCase(_, name) => {
                    theme::status_badge(ui, cols[0], "Evidence Case", BadgeTone::Neutral);
                    ui.desktop_label(cols[1], name, palette::INK, Align::Left);
                    ui.desktop_label(cols[2], "Review >", palette::ACCENT, Align::Right);
                }
            }
        });

        if let Some(mid) = open_matter_id {
            self.open_matter(workspace, &mid);
        } else if let Some(cid) = open_case_id {
            self.open_evidence_case(workspace, cid);
        }
        action
    }

    fn draw_workspace(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let matter_view = self
            .selected_matter_id
            .as_deref()
            .and_then(|mid| workspace.matter_workspace(mid).ok());

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(40)), Length::Px(ui.px(32)), Length::FILL],
        );
        let (header_rect, tabs_rect, content_rect) = (rows[0], rows[1], rows[2]);

        // --- Persistent Matter Header with Back / Forward navigation ---
        let header = ui.flat_panel(header_rect, palette::PANEL, palette::EDGE, false);
        let hcols = hstack(
            header,
            ui.px(6),
            &[
                Length::Px(ui.px(88)),
                Length::Px(ui.px(26)),
                Length::Px(ui.px(26)),
                Length::FILL,
                Length::Px(ui.px(112)),
                Length::Px(ui.px(112)),
                Length::Px(ui.px(108)),
                Length::Px(ui.px(112)),
            ],
        );
        if theme::btn(ui, hcols[0], "< Caseload", body, neutral) {
            self.save_current_session();
            self.selected_matter_id = None;
            self.standalone_case_id = None;
            self.selected_client_id = None;
            self.pdf_viewer.clear();
            self.doc_pdf_viewer.clear();
            self.audio_player.stop();
            workspace.clear_context();
            return MatterAction::None;
        }
        if ui.button(hcols[1], "<") {
            self.navigate_step(workspace, -1);
            return MatterAction::None;
        }
        if ui.button(hcols[2], ">") {
            self.navigate_step(workspace, 1);
            return MatterAction::None;
        }

        if let Some(mv) = &matter_view {
            let num = mv.matter.court_number.as_deref().unwrap_or("No docket #");
            let title = format!(
                "{}  |  {}  ({})",
                mv.client.display_name, mv.matter.caption, num
            );
            ui.desktop_label(
                hcols[3],
                &theme::truncate_chars(&title, 60),
                palette::INK,
                Align::Left,
            );
            if ui.button(
                hcols[4],
                &format!("{} v", theme::pretty_enum(&mv.matter.custody_state)),
            ) {
                action = MatterAction::PickLegalState {
                    matter_id: mv.matter.id.clone(),
                    matter_label: title.clone(),
                    kind: LegalStatePickerKind::Custody,
                    current: mv.matter.custody_state.clone(),
                    summary: None,
                };
            }
            if ui.button(
                hcols[5],
                &format!("{} v", theme::pretty_enum(&mv.matter.offer_state)),
            ) {
                action = MatterAction::PickLegalState {
                    matter_id: mv.matter.id.clone(),
                    matter_label: title,
                    kind: LegalStatePickerKind::Offer,
                    current: mv.matter.offer_state.clone(),
                    summary: mv.matter.offer_summary.clone(),
                };
            }
        } else if let Some((_, case_name)) = workspace.active_case() {
            ui.desktop_label(
                hcols[3],
                &format!("Discovery Case: {case_name}"),
                palette::INK,
                Align::Left,
            );
        }

        if theme::btn(ui, hcols[6], "+ Add Files", body, neutral) {
            action = MatterAction::PickDiscoveryFiles;
        }
        if theme::btn(ui, hcols[7], "+ Add Folder", body, primary) {
            action = MatterAction::PickDiscoveryFolder;
        }

        // --- Symmetric Tabs (4 in Unified, 2 in standalone IntakeOnly) ---
        let sub_action = if self.intake_only {
            let tab_labels = ["DISCOVERY", "PREPARATION"];
            self.active_tab = self.active_tab.min(1);
            ui.underline_tabs(
                &mut self.active_tab,
                tabs_rect,
                &tab_labels,
                mono,
                palette::INK,
                palette::MUTED,
                palette::ACCENT,
                3,
            );
            match self.active_tab {
                0 => self.draw_discovery_and_viewer_tab(
                    ui,
                    content_rect,
                    workspace,
                    matter_view.as_ref(),
                ),
                _ => self.draw_analysis_tab(ui, content_rect, workspace),
            }
        } else {
            let tab_labels = ["CASE FILE", "DOCUMENTS", "DISCOVERY", "PREPARATION"];
            self.active_tab = self.active_tab.min(3);
            ui.underline_tabs(
                &mut self.active_tab,
                tabs_rect,
                &tab_labels,
                mono,
                palette::INK,
                palette::MUTED,
                palette::ACCENT,
                3,
            );
            match self.active_tab {
                0 => self.draw_client_sheet_tab(ui, content_rect, workspace, matter_view.as_ref()),
                1 => self.draw_documents_tab(ui, content_rect, workspace, matter_view.as_ref()),
                2 => self.draw_discovery_and_viewer_tab(
                    ui,
                    content_rect,
                    workspace,
                    matter_view.as_ref(),
                ),
                _ => self.draw_analysis_tab(ui, content_rect, workspace),
            }
        };
        if !matches!(sub_action, MatterAction::None) {
            action = sub_action;
        }
        action
    }

    /// Tab 2: Ordinary non-evidence case documents (motions, court orders,
    /// correspondence, memos, attorney work product) — privileged by default,
    /// SHA-256 vaulted, FTS5 searchable, and structurally separate from discovery.
    fn draw_documents_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        matter_view: Option<&crate::gui::MatterWorkspaceView>,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let Some(mv) = matter_view else {
            let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
            ui.desktop_label(
                panel.inset(ui.px(16)),
                "Standalone discovery case (no linked office matter for case documents).",
                palette::MUTED,
                Align::Left,
            );
            return MatterAction::None;
        };
        let matter_id = mv.matter.id.clone();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let toolbar = hstack(
            rows[0],
            ui.px(6),
            &[
                Length::FILL,
                Length::Px(ui.px(184)),
                Length::Px(ui.px(148)),
            ],
        );
        ui.text_field(
            &mut self.doc_search_field,
            toolbar[0],
            "Search case documents (motions, orders, correspondence, notes)...",
            false,
            false,
        );
        let cat = CaseDocumentCategory::ALL[self.doc_category_idx % CaseDocumentCategory::ALL.len()];
        if theme::btn(ui, toolbar[1], &format!("Type: {}", cat.label()), body, neutral) {
            self.doc_category_idx = (self.doc_category_idx + 1) % CaseDocumentCategory::ALL.len();
        }
        if theme::btn(ui, toolbar[2], "+ Attach Document", body, primary) {
            return MatterAction::PickCaseDocument {
                matter_id,
                category: cat,
            };
        }

        let docs = workspace.matter_documents(&matter_id).unwrap_or_default();
        let query = self.doc_search_field.text().trim().to_owned();
        let matched_ids: Option<Vec<String>> = if query.is_empty() {
            None
        } else {
            workspace
                .search_case_documents(Some(&matter_id), &query, 100)
                .ok()
                .map(|hits| hits.into_iter().map(|h| h.document_id).collect())
        };
        let filtered: Vec<CaseDocumentView> = docs
            .into_iter()
            .filter(|d| {
                matched_ids
                    .as_ref()
                    .is_none_or(|ids| ids.iter().any(|id| id == &d.id))
            })
            .collect();

        let panes = if self.doc_pdf_viewer.is_maximized() {
            vec![Rect::new(0, 0, 0, 0), rows[1]]
        } else {
            hstack(rows[1], gap, &[Length::Flex(2.0), Length::Flex(3.0)])
        };

        if panes[0].w > 0 {
            let left = ui.flat_panel(panes[0], palette::PANEL, palette::EDGE, false);
            if filtered.is_empty() {
                ui.desktop_label(
                    left.inset(ui.px(14)),
                    "No ordinary case documents attached yet. Motions, court orders, correspondence, and memos default to Privileged (excluded from disclosable exports).",
                    palette::MUTED,
                    Align::Left,
                );
            } else {
                let heights = vec![ui.px(58); filtered.len()];
                let selected_id = self.selected_doc_id.clone();
                let mut picked_idx = None;
                let mut toggle_priv: Option<(String, bool)> = None;
                ui.scroll_list(
                    &mut self.doc_list_scroll,
                    left.inset(ui.px(6)),
                    &heights,
                    |ui, i, r| {
                        let doc = &filtered[i];
                        let card = r.inset(ui.px(2));
                        if selected_id.as_deref() == Some(doc.id.as_str()) {
                            ui.painter.fill_rect(card, palette::SELECTION);
                        } else if ui.input.hovering(card) {
                            ui.painter.fill_rect(card, palette::HOVER);
                        }
                        let dlines = vstack(
                            card.inset(ui.px(4)),
                            ui.px(2),
                            &[Length::Px(ui.px(20)), Length::FILL],
                        );
                        let dhead = hstack(
                            dlines[0],
                            ui.px(4),
                            &[Length::FILL, Length::Px(ui.px(88)), Length::Px(ui.px(74))],
                        );
                        if ui.input.take_click(dhead[0]) || ui.input.take_click(dlines[1]) {
                            picked_idx = Some(i);
                        }
                        ui.desktop_label(
                            dhead[0],
                            &theme::truncate_chars(&doc.title, 34),
                            palette::INK,
                            Align::Left,
                        );
                        theme::status_badge(
                            ui,
                            dhead[1],
                            if doc.is_privileged {
                                "Privileged"
                            } else {
                                "Non-priv."
                            },
                            if doc.is_privileged {
                                BadgeTone::Danger
                            } else {
                                BadgeTone::Ok
                            },
                        );
                        if ui.button(
                            dhead[2],
                            if doc.is_privileged {
                                "Mark File"
                            } else {
                                "Restrict"
                            },
                        ) {
                            toggle_priv = Some((doc.id.clone(), !doc.is_privileged));
                        }
                        let scan_note = if doc.image_only_pages > 0 {
                            format!(" | {} scan pg", doc.image_only_pages)
                        } else if doc.has_searchable_text {
                            " | searchable".to_owned()
                        } else {
                            String::new()
                        };
                        let meta = format!(
                            "{} | rev {}{scan_note}",
                            CaseDocumentCategory::parse(&doc.category).label(),
                            doc.revision_number
                        );
                        ui.label_styled(dlines[1], &meta, mono, palette::MUTED, Align::Left);
                    },
                );
                if let Some((doc_id, next_priv)) = toggle_priv {
                    match workspace.update_case_document_privilege(&doc_id, next_priv) {
                        Ok(()) => {
                            action = MatterAction::Toast(if next_priv {
                                "Marked privileged (excluded from disclosable exports).".to_owned()
                            } else {
                                "Marked non-privileged.".to_owned()
                            });
                        }
                        Err(err) => action = MatterAction::Toast(err.to_string()),
                    }
                } else if let Some(idx) = picked_idx {
                    self.select_case_document(workspace, &filtered[idx]);
                }
            }
        }

        let right = ui.flat_panel(panes[1], palette::PANEL, palette::EDGE, false);
        let active_doc = self
            .selected_doc_id
            .as_deref()
            .and_then(|id| filtered.iter().find(|d| d.id == id));
        if let Some(doc) = active_doc {
            if doc.mime_type == "application/pdf" {
                match self.doc_pdf_viewer.draw(ui, right) {
                    PdfViewerAction::OpenExternal | PdfViewerAction::OpenExternalAtPage(_) => {
                        let _ = theme::open_external(Path::new(&doc.stored_path));
                        action = MatterAction::Toast(format!(
                            "Opened `{}` in an external OS application (outside Gideon).",
                            doc.original_filename
                        ));
                    }
                    PdfViewerAction::CopyPageText => {
                        theme::copy_text(&doc.stored_path);
                        action = MatterAction::Toast("Copied document path.".to_owned());
                    }
                    PdfViewerAction::None | PdfViewerAction::ToggleMaximize => {}
                }
            } else {
                let vrows = vstack(
                    right.inset(ui.px(10)),
                    gap,
                    &[Length::Px(ui.px(30)), Length::FILL],
                );
                let top = hstack(vrows[0], gap, &[Length::FILL, Length::Px(ui.px(196))]);
                ui.desktop_label(top[0], &doc.original_filename, palette::INK, Align::Left);
                if theme::btn(ui, top[1], "Open in External App", body, neutral) {
                    let _ = theme::open_external(Path::new(&doc.stored_path));
                    action = MatterAction::Toast(format!(
                        "Opened `{}` in an external OS application (outside Gideon).",
                        doc.original_filename
                    ));
                }
                let text = self.doc_text_preview.as_deref().unwrap_or(
                    "External document format — click 'Open in External App' to open in your default editor.",
                );
                ui.desktop_label(vrows[1], text, palette::MUTED, Align::Left);
            }
        } else {
            ui.desktop_label(
                right.inset(ui.px(16)),
                "Select a case document to preview (PDFs support Ctrl+F search).",
                palette::MUTED,
                Align::Centre,
            );
        }

        action
    }

    /// The client sheet: one person's whole file on one page.
    ///
    /// Left is the page a defender keeps — flags, the coverage note, a block
    /// per cause number. Right is the case log and the one line that adds to
    /// it. Every field is optional and edited in place; nothing here has to be
    /// filled in before anything else can be.
    fn draw_client_sheet_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        matter_view: Option<&crate::gui::MatterWorkspaceView>,
    ) -> MatterAction {
        let Some(mv) = matter_view else {
            let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
            ui.desktop_label(
                panel.inset(ui.px(16)),
                "Standalone evidence case (no linked office matter).",
                palette::MUTED,
                Align::Left,
            );
            return MatterAction::None;
        };
        let sheet = match workspace.client_sheet(&mv.client.id) {
            Ok(sheet) => sheet,
            Err(err) => {
                let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
                ui.desktop_label(
                    panel.inset(ui.px(16)),
                    &err.to_string(),
                    palette::DANGER_TEXT,
                    Align::Left,
                );
                return MatterAction::None;
            }
        };

        let cols = hstack(area, ui.px(10), &[Length::Flex(2.0), Length::Flex(3.0)]);
        let left = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let right = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);

        let page = self.draw_sheet_page(ui, left, workspace, &sheet, &mv.matter.id);
        let log = self.draw_sheet_log(ui, right, workspace, &sheet, &mv.matter.id);
        if matches!(page, MatterAction::None) {
            log
        } else {
            page
        }
    }

    /// The left half of the sheet: flags, coverage, and a block per matter.
    fn draw_sheet_page(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        sheet: &ClientSheet,
        selected_matter: &str,
    ) -> MatterAction {
        // Prose wraps to the panel: about six pixels a character at this
        // size, less the column the row's button takes.
        let room = (area.w - ui.px(76)) / ui.px(6).max(1);
        let wrap = usize::try_from(room).unwrap_or(0).max(SHEET_WRAP_MIN);
        let rows = sheet_rows(sheet, selected_matter, wrap);
        let heights: Vec<i32> = rows
            .iter()
            .map(|row| match row {
                SheetRow::Band(..) | SheetRow::MatterHead { .. } => ui.px(30),
                SheetRow::Line(_) => ui.px(20),
                _ => ui.px(26),
            })
            .collect();

        let mut pending: Option<SheetCommand> = None;
        ui.scroll_list(&mut self.file_left_scroll, area, &heights, |ui, i, r| {
            if let Some(command) = draw_sheet_row(ui, r, &rows[i], wrap) {
                pending = Some(command);
            }
        });
        let Some(command) = pending else {
            return MatterAction::None;
        };
        self.run_sheet_command(workspace, sheet, command)
    }

    /// Carries out what a click on the sheet asked for.
    ///
    /// Anything that needs more than one value opens a dialog and is returned
    /// as an action for the root shell; everything else is done here and
    /// reported as a toast.
    fn run_sheet_command(
        &mut self,
        workspace: &mut Workspace,
        sheet: &ClientSheet,
        command: SheetCommand,
    ) -> MatterAction {
        let done = |result: crate::gui::GuiResult<()>, said: &str| match result {
            Ok(()) => MatterAction::Toast(said.to_owned()),
            Err(err) => MatterAction::Toast(err.to_string()),
        };
        match command {
            SheetCommand::Edit(target, current) => MatterAction::EditField { target, current },
            SheetCommand::AddAlert => MatterAction::AddAlert(sheet.client.id.clone()),
            SheetCommand::ClearAlert(id) => done(workspace.clear_alert(&id), "Alert cleared."),
            SheetCommand::AddContact => MatterAction::AddContact {
                client_id: sheet.client.id.clone(),
                client_name: sheet.client.display_name.clone(),
            },
            SheetCommand::Copy(value) => {
                theme::copy_text(&value);
                MatterAction::Toast(format!("Copied {value}"))
            }
            SheetCommand::OpenMatter(matter_id) => {
                self.open_matter(workspace, &matter_id);
                MatterAction::None
            }
            SheetCommand::PickStatus(matter_id, matter_label, current) => {
                MatterAction::PickLegalState {
                    matter_id,
                    matter_label,
                    kind: LegalStatePickerKind::MatterStatus,
                    current,
                    summary: None,
                }
            }
            SheetCommand::Custody(matter_id, open_period) => MatterAction::CustodyPeriod {
                matter_id,
                open_period,
            },
            SheetCommand::OpenCitation(node_kind, node_id) => {
                match self.jump_to_citation(workspace, &node_kind, &node_id) {
                    Ok(()) => MatterAction::None,
                    Err(why) => MatterAction::Toast(why),
                }
            }
            SheetCommand::RemoveCitation(id) => {
                done(workspace.remove_citation(&id), "Citation removed.")
            }
            SheetCommand::LinkCase(matter_id) => done(
                workspace
                    .open_and_link_case_for_matter(&matter_id)
                    .map(|_| ()),
                "Discovery case linked.",
            ),
            SheetCommand::FlagIssue => MatterAction::NewIssue,
            SheetCommand::SatisfyDeadline(id) => {
                done(workspace.satisfy_deadline(&id), "Deadline satisfied.")
            }
            SheetCommand::AddDeadline(matter_id) => MatterAction::NewDeadline(matter_id),
            SheetCommand::OpenChecklist(matter_id, matter_label, has_evidence) => {
                MatterAction::OpenMatterChecklist {
                    matter_id,
                    matter_label,
                    client_id: sheet.client.id.clone(),
                    has_evidence_case: has_evidence,
                }
            }
            SheetCommand::RecordJudgment(matter_id) => MatterAction::RecordJudgment(matter_id),
        }
    }

    /// Opens a cited passage in the Discovery tab, in the original.
    fn jump_to_citation(
        &mut self,
        workspace: &Workspace,
        node_kind: &str,
        node_id: &str,
    ) -> Result<(), String> {
        let sources = workspace
            .enrichment_sources()
            .map_err(|err| err.to_string())?;
        if node_kind == "source" {
            let source = sources
                .iter()
                .find(|source| source.source_id == node_id)
                .ok_or_else(|| "That original is not in this case.".to_owned())?;
            self.selected_source_id = Some(source.source_id.clone());
            self.selected_content_id = None;
            self.search_results = None;
            self.active_tab = self.discovery_tab_idx();
            return Ok(());
        }
        for source in &sources {
            let Ok(passages) = workspace.source_passages(&source.source_id) else {
                continue;
            };
            let Some(passage) = passages
                .into_iter()
                .find(|passage| passage.content_id == node_id)
            else {
                continue;
            };
            self.selected_source_id = Some(source.source_id.clone());
            self.selected_content_id = Some(passage.content_id.clone());
            self.search_results = None;
            self.sync_preview_for_passage(workspace, &passage);
            self.active_tab = self.discovery_tab_idx();
            return Ok(());
        }
        Err("That passage is not in this case.".to_owned())
    }

    /// The right half of the sheet: one line to add to the log, and the log.
    fn draw_sheet_log(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        sheet: &ClientSheet,
        selected_matter: &str,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();
        let gap = ui.px(6);

        let entry_height = if self.log_is_long { 96 } else { 28 };
        let rows = vstack(
            area,
            gap,
            &[
                Length::Px(ui.px(entry_height)),
                Length::Px(ui.px(26)),
                Length::Px(ui.px(18)),
                Length::Px(ui.px(26)),
                Length::FILL,
            ],
        );

        // --- one line in, or a longer note when the line is not enough ---
        let entry = hstack(
            rows[0],
            gap,
            &[Length::FILL, Length::Px(ui.px(64)), Length::Px(ui.px(64))],
        );
        let enter = ui.input.keys().contains(&KeyInput::Enter);
        let submit_key = if self.log_is_long {
            ui.text_area(&mut self.log_long, entry[0], "A longer entry...", false);
            // In a text area Enter is a line break, so a long entry saves on
            // Ctrl+Enter — and only while the long form is the one showing.
            enter && ui.input.modifiers().control
        } else {
            let (_, focused) = ui.text_field_input(&mut self.log_line, entry[0], false, false);
            ui.paint_text_field(
                &mut self.log_line,
                entry[0],
                "9/3 APT: Met with client at jail.",
                focused,
                false,
            );
            focused && enter
        };
        let toggle = if self.log_is_long { "Line" } else { "Long" };
        let entry_button = vstack(entry[1], 0, &[Length::Px(ui.px(28)), Length::FILL])[0];
        if theme::btn(ui, entry_button, toggle, body, neutral) {
            // Carry the words across so switching form never loses them.
            if self.log_is_long {
                let text = self.log_long.text().replace('\n', " ");
                self.log_line.set_text(text);
            } else {
                let text = self.log_line.text().to_owned();
                self.log_long.set_text(text);
            }
            self.log_is_long = !self.log_is_long;
        }
        let log_button = vstack(entry[2], 0, &[Length::Px(ui.px(28)), Length::FILL])[0];
        let submit = theme::btn(ui, log_button, "Log", body, primary) || submit_key;

        // --- who it was with, and whether it is about one cause or all ---
        let choose = hstack(rows[1], gap, &[Length::Flex(3.0), Length::Flex(2.0)]);
        let kind_labels = NoteKind::LOGGED.map(NoteKind::code);
        if let Some(i) = ui.segmented(choose[0], &kind_labels, self.log_kind_idx, mono, neutral, 2)
        {
            self.log_kind_idx = i;
        }
        if let Some(i) = ui.segmented(
            choose[1],
            &["All causes", "This cause"],
            self.log_scope_idx,
            mono,
            neutral,
            2,
        ) {
            self.log_scope_idx = i;
        }

        // --- what the line will be saved as, before it is saved ---
        let today = workspace
            .office_today()
            .unwrap_or_else(|_| theme::today_date());
        let typed = if self.log_is_long {
            self.log_long.text().to_owned()
        } else {
            self.log_line.text().to_owned()
        };
        let parsed = parse_log_line(&typed, &today);
        let kind = parsed
            .kind
            .unwrap_or(NoteKind::LOGGED[self.log_kind_idx % NoteKind::LOGGED.len()]);
        let about_one_cause = self.log_scope_idx == 1;
        let preview = if parsed.body.is_empty() {
            "A leading date (9/3) and code (APT:, COURT:, DPA:) are read from the line; both are optional."
                .to_owned()
        } else {
            format!(
                "Saves as {} | {} | {}",
                parsed.occurred_on.as_deref().unwrap_or(&today),
                kind.code(),
                if about_one_cause {
                    "this cause"
                } else {
                    "all causes"
                }
            )
        };
        ui.label_styled(rows[2], &preview, mono, palette::MUTED, Align::Left);

        if submit && !parsed.body.is_empty() {
            match workspace.log_entry(&LogDraft {
                client_id: sheet.client.id.clone(),
                matter_id: about_one_cause.then(|| selected_matter.to_owned()),
                kind,
                occurred_on: parsed.occurred_on,
                body: parsed.body,
            }) {
                Ok(_) => {
                    self.log_line.set_text("");
                    self.log_long.set_text("");
                    action = MatterAction::Toast("Logged.".to_owned());
                }
                Err(err) => action = MatterAction::Toast(err.to_string()),
            }
        }

        // --- filter, and the printed page ---
        let tools = hstack(rows[3], gap, &[Length::FILL, Length::Px(ui.px(104))]);
        let mut filter_labels = vec!["All"];
        filter_labels.extend(kind_labels);
        if let Some(i) = ui.segmented(tools[0], &filter_labels, self.log_filter, mono, neutral, 2) {
            self.log_filter = i;
        }
        if theme::btn(ui, tools[1], "Print Sheet", body, neutral) {
            action = MatterAction::PrintSheet(sheet.client.id.clone());
        }

        // --- the log, newest first ---
        let wanted = self
            .log_filter
            .checked_sub(1)
            .and_then(|index| NoteKind::LOGGED.get(index))
            .map(|kind| kind.as_str());
        let shown: Vec<&office_core::LogEntry> = sheet
            .log
            .iter()
            .filter(|entry| wanted.is_none_or(|kind| entry.kind == kind))
            .collect();
        if shown.is_empty() {
            ui.desktop_label(
                rows[4].inset(ui.px(10)),
                "Nothing logged yet.",
                palette::MUTED,
                Align::Left,
            );
            return action;
        }

        let heights = vec![ui.px(56); shown.len()];
        let mut revise = None;
        ui.scroll_list(&mut self.notes_scroll, rows[4], &heights, |ui, i, r| {
            let entry = shown[i];
            let card = ui.flat_panel(r.inset(ui.px(2)), 0xf8f7f3, palette::EDGE, false);
            let lines = vstack(card, ui.px(2), &[Length::Px(ui.px(20)), Length::FILL]);
            let head = hstack(
                lines[0],
                ui.px(6),
                &[
                    Length::Px(ui.px(78)),
                    Length::Px(ui.px(96)),
                    Length::FILL,
                    Length::Px(ui.px(60)),
                ],
            );
            ui.label_styled(head[0], &entry.date, mono, palette::INK, Align::Left);
            let tone = match entry.kind.as_str() {
                "court" => BadgeTone::Warn,
                "client" => BadgeTone::Ok,
                _ => BadgeTone::Neutral,
            };
            theme::status_badge(ui, head[1], &entry.label, tone);
            let about = if entry.matters.is_empty() {
                "all causes".to_owned()
            } else {
                entry.matters.join(", ")
            };
            let meta = match &entry.note {
                Some(note) => format!("{about} | {} | v{}", note.author, note.version),
                None => format!("{about} | from the setting"),
            };
            ui.label_styled(
                head[2],
                &theme::truncate_chars(&meta, 64),
                mono,
                palette::MUTED,
                Align::Left,
            );
            // A line read off a setting is corrected on the setting.
            if let Some(note) = &entry.note
                && ui.button(head[3], "Revise")
            {
                revise = Some((note.id.clone(), note.body.clone()));
            }
            ui.desktop_label(
                lines[1],
                &theme::truncate_chars(&entry.body, 110),
                palette::INK,
                Align::Left,
            );
        });
        if let Some((note_id, body)) = revise {
            action = MatterAction::ReviseNote { note_id, body };
        }
        action
    }

    fn draw_discovery_and_viewer_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
        matter_view: Option<&crate::gui::MatterWorkspaceView>,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        if workspace.active_case().is_none() {
            let panel = ui.flat_panel(area, palette::PANEL, palette::EDGE, false);
            let stack = vstack(
                panel.inset(ui.px(20)),
                gap,
                &[
                    Length::Px(ui.px(26)),
                    Length::Px(ui.px(24)),
                    Length::Px(ui.px(32)),
                    Length::FILL,
                ],
            );
            let missing_msg = workspace
                .active_context()
                .and_then(|ctx| ctx.missing_evidence_case_id.as_deref())
                .map(|cid| {
                    format!(
                        "Linked discovery case ({cid}) is not present in this evidence database."
                    )
                });
            ui.desktop_label(
                stack[0],
                missing_msg
                    .as_deref()
                    .unwrap_or("No discovery has been added to this case."),
                palette::INK,
                Align::Left,
            );
            ui.desktop_label(
                stack[1],
                "Add files or drop a discovery folder to begin.",
                palette::MUTED,
                Align::Left,
            );
            let btns = hstack(
                stack[2],
                gap,
                &[
                    Length::Px(ui.px(140)),
                    Length::Px(ui.px(150)),
                    Length::Px(ui.px(180)),
                    Length::FILL,
                ],
            );
            if theme::btn(ui, btns[0], "+ Add Files", body, primary) {
                return MatterAction::PickDiscoveryFiles;
            }
            if theme::btn(ui, btns[1], "+ Add Folder", body, neutral) {
                return MatterAction::PickDiscoveryFolder;
            }
            if let Some(mv) = matter_view
                && theme::btn(ui, btns[2], "Create Empty Discovery", body, neutral)
            {
                match workspace.open_and_link_case_for_matter(&mv.matter.id) {
                    Ok(_) => {
                        action = MatterAction::Toast("Discovery case linked.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            return action;
        }

        // --- Full-width search bar spanning all three columns ---
        let rows = vstack(area, gap, &[Length::Px(ui.px(30)), Length::FILL]);
        let top_panel = ui.flat_panel(rows[0], palette::PANEL, palette::EDGE, false);
        let tcols = hstack(
            top_panel,
            ui.px(4),
            &[
                Length::FILL,
                Length::Px(ui.px(84)),
                Length::Px(ui.px(50)),
                Length::Px(ui.px(72)),
                Length::Px(ui.px(84)),
                Length::Px(ui.px(46)),
                Length::Px(ui.px(46)),
                Length::Px(ui.px(58)),
                Length::Px(ui.px(64)),
            ],
        );
        let search_enter = ui.input.keys().contains(&KeyInput::Enter);
        let (_, sf) = ui.text_field_input(&mut self.search_field, tcols[0], false, false);
        let placeholder = if self.visual_search_mode {
            "Visual frame..."
        } else {
            "consent to search"
        };
        ui.paint_text_field(&mut self.search_field, tcols[0], placeholder, sf, false);
        let counter = self
            .search_page
            .as_ref()
            .map_or_else(String::new, |page| format!("{} matches", page.total_hits));
        ui.desktop_label(tcols[1], &counter, palette::MUTED, Align::Right);
        let mode_label = if self.visual_search_mode {
            "Visual"
        } else {
            "Text"
        };
        if theme::btn(
            ui,
            tcols[2],
            mode_label,
            body,
            if self.visual_search_mode {
                primary
            } else {
                neutral
            },
        ) {
            self.visual_search_mode = !self.visual_search_mode;
            self.clear_search();
        }
        if theme::btn(
            ui,
            tcols[3],
            if self.this_doc_only {
                "This doc"
            } else {
                "All docs"
            },
            body,
            if self.this_doc_only {
                primary
            } else {
                neutral
            },
        ) {
            self.this_doc_only = !self.this_doc_only;
            self.search_offset = 0;
            if let Some(err) = self.run_text_search(workspace) {
                action = MatterAction::Toast(err);
            }
        }
        if theme::btn(
            ui,
            tcols[4],
            if self.group_by_doc {
                "Group by doc"
            } else {
                "Flat list"
            },
            body,
            if self.group_by_doc {
                primary
            } else {
                neutral
            },
        ) {
            self.group_by_doc = !self.group_by_doc;
        }
        let run_search = (sf && search_enter) || ui.button(tcols[5], "Find");
        if run_search {
            if self.visual_search_mode {
                let q = self.search_field.text().trim().to_owned();
                match workspace.search_visual(&q, 24) {
                    Ok(hits) => {
                        self.search_page = None;
                        self.search_results = None;
                        self.visual_results = Some(hits);
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            } else {
                self.search_offset = 0;
                if let Some(err) = self.run_text_search(workspace) {
                    action = MatterAction::Toast(err);
                }
            }
        }
        if ui.button(tcols[6], "Clear") {
            self.search_field.set_text("");
            self.clear_search();
        }
        if theme::btn(ui, tcols[7], "+ Files", body, neutral) {
            action = MatterAction::PickDiscoveryFiles;
        }
        if theme::btn(ui, tcols[8], "+ Folder", body, primary) {
            action = MatterAction::PickDiscoveryFolder;
        }

        // 3-column Discovery layout (the viewer takes everything when maximized):
        // Col 0 (23%): Filters or inventory + index coverage
        // Col 1 (32%): Matching passages / source passages
        // Col 2 (45%): Embedded PDF / Audio / Video Viewer + 1-click Action Bar
        let maximized = self.pdf_viewer.is_maximized();
        let cols = if maximized {
            hstack(
                rows[1],
                gap,
                &[Length::Px(1), Length::Px(1), Length::FILL],
            )
        } else {
            hstack(
                rows[1],
                gap,
                &[Length::Flex(23.0), Length::Flex(32.0), Length::Flex(45.0)],
            )
        };
        let left_panel = ui.flat_panel(cols[0], palette::PANEL, palette::EDGE, false);
        let mid_panel = ui.flat_panel(cols[1], palette::PANEL, palette::EDGE, false);
        let right_panel = ui.flat_panel(cols[2], palette::PANEL, palette::EDGE, false);

        let sources = workspace.enrichment_sources().unwrap_or_default();
        let summaries = workspace.production_summaries().unwrap_or_default();
        let intake_jobs = workspace.intake_jobs().unwrap_or_default();
        let active_jobs = intake_jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.state,
                    crate::IntakeJobState::Queued
                        | crate::IntakeJobState::Running
                        | crate::IntakeJobState::Importing
                )
            })
            .count();
        let failed_jobs = intake_jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.state,
                    crate::IntakeJobState::Failed | crate::IntakeJobState::Interrupted
                )
            })
            .count();
        let header_line = if active_jobs > 0 {
            format!(
                "{} sources | {active_jobs} intake job(s) running...",
                sources.len()
            )
        } else if failed_jobs > 0 {
            format!(
                "{} sources | {failed_jobs} intake job(s) failed",
                sources.len()
            )
        } else if summaries.is_empty() {
            "No sources".to_owned()
        } else {
            let total_passages: u32 = summaries.iter().map(|s| s.passages).sum();
            let total_unrev: u32 = summaries.iter().map(|s| s.unreviewed).sum();
            format!(
                "{} sources | {total_passages} passages ({total_unrev} unrev)",
                sources.len()
            )
        };
        let header_color = if failed_jobs > 0 {
            palette::DANGER_TEXT
        } else if active_jobs > 0 {
            palette::WARN_TEXT
        } else {
            palette::MUTED
        };
        if self.selected_source_id.is_none()
            && let Some(first) = sources.first()
        {
            self.selected_source_id = Some(first.source_id.clone());
        }

        let coverage = workspace.index_coverage().ok();
        if maximized {
            // Viewer maximized: the sidebar is collapsed behind the viewer.
        } else if let Some(page) = self.search_page.clone() {
            if let Some(err) =
                self.draw_search_filters(ui, left_panel, &page, coverage.as_ref(), workspace)
            {
                action = MatterAction::Toast(err);
            }
        } else {
            let lstack = vstack(
                left_panel,
                ui.px(6),
                &[
                    Length::Px(ui.px(20)),
                    Length::Px(ui.px(20)),
                    Length::FILL,
                    Length::Px(ui.px(28)),
                    Length::Px(ui.px(64)),
                    Length::Px(ui.px(26)),
                    Length::Px(ui.px(26)),
                    Length::Px(ui.px(28)),
                ],
            );
            ui.label_styled(lstack[0], "DISCOVERY INVENTORY", mono, palette::ACCENT, Align::Left);
            ui.label_styled(lstack[1], &header_line, mono, header_color, Align::Left);

            if sources.is_empty() {
                ui.desktop_label(
                    lstack[2].inset(ui.px(8)),
                    "Drop files or folders to add discovery.",
                    palette::MUTED,
                    Align::Left,
                );
            } else {
                let sheights = vec![ui.px(42); sources.len()];
                let mut picked_source = None;
                ui.scroll_list(
                    &mut self.sources_scroll,
                    lstack[2],
                    &sheights,
                    |ui, i, r| {
                        let src = &sources[i];
                        let selected = self.selected_source_id.as_deref()
                            == Some(src.source_id.as_str())
                            && self.search_page.is_none();
                        if selected {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            picked_source = Some(src.source_id.clone());
                        }
                        let srows = vstack(
                            r.inset(ui.px(4)),
                            ui.px(2),
                            &[Length::Px(ui.px(18)), Length::FILL],
                        );
                        ui.desktop_label(
                            srows[0],
                            &theme::truncate_chars(&src.name, 30),
                            palette::INK,
                            Align::Left,
                        );
                        let meta = format!("{} | {} passages", src.kind, src.passages);
                        ui.label_styled(srows[1], &meta, mono, palette::MUTED, Align::Left);
                    },
                );
                if let Some(sid) = picked_source {
                    self.selected_source_id = Some(sid);
                    self.search_page = None;
                    self.search_results = None;
                    self.visual_results = None;
                    self.selected_content_id = None;
                    self.current_preview = None;
                }
            }

            let imp_row = hstack(lstack[3], ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0)]);
            if theme::btn(ui, imp_row[0], "+ Files", body, neutral) {
                action = MatterAction::PickDiscoveryFiles;
            }
            if theme::btn(ui, imp_row[1], "+ Folder", body, primary) {
                action = MatterAction::PickDiscoveryFolder;
            }

            draw_index_coverage(ui, lstack[4], coverage.as_ref());

            // Per-source and per-production disclosure restrictions. The
            // effective value is the stricter of the two, so a production-wide
            // protective order can never be undone from one source.
            if let Some((source_id, production_id, source_res, production_res)) =
                self.selected_source_id.as_deref().and_then(|source_id| {
                    let production_id = workspace.source_production_id(source_id).ok()?;
                    let source_res = workspace
                        .source_disclosure_restriction(source_id)
                        .unwrap_or_default();
                    let production_res = workspace
                        .production_disclosure_restriction(&production_id)
                        .unwrap_or_default();
                    Some((
                        source_id.to_owned(),
                        production_id,
                        source_res,
                        production_res,
                    ))
                })
            {
                let effective = source_res.stricter(production_res);
                let srow = hstack(lstack[5], ui.px(4), &[Length::Px(ui.px(42)), Length::FILL]);
                ui.label_styled(srow[0], "Source", mono, palette::MUTED, Align::Left);
                if theme::btn(
                    ui,
                    srow[1],
                    source_res.label(),
                    body,
                    if source_res.is_restricted() {
                        primary
                    } else {
                        neutral
                    },
                ) {
                    match workspace.set_source_disclosure_restriction(
                        &source_id,
                        next_disclosure(source_res),
                    ) {
                        Ok(()) => {
                            action = MatterAction::Toast(format!(
                                "Source disclosure set to {}.",
                                next_disclosure(source_res).label()
                            ));
                        }
                        Err(err) => action = MatterAction::Toast(err.to_string()),
                    }
                }
                let prow = hstack(
                    lstack[6],
                    ui.px(4),
                    &[
                        Length::Px(ui.px(42)),
                        Length::FILL,
                        Length::Px(ui.px(78)),
                    ],
                );
                ui.label_styled(prow[0], "Prod", mono, palette::MUTED, Align::Left);
                if theme::btn(
                    ui,
                    prow[1],
                    production_res.label(),
                    body,
                    if production_res.is_restricted() {
                        primary
                    } else {
                        neutral
                    },
                ) {
                    match workspace.set_production_disclosure_restriction(
                        &production_id,
                        next_disclosure(production_res),
                    ) {
                        Ok(()) => {
                            action = MatterAction::Toast(format!(
                                "Production disclosure set to {}.",
                                next_disclosure(production_res).label()
                            ));
                        }
                        Err(err) => action = MatterAction::Toast(err.to_string()),
                    }
                }
                let (badge, tone) = match effective {
                    DisclosureRestriction::Unrestricted => ("Eff: Open", BadgeTone::Neutral),
                    DisclosureRestriction::RedactBeforeClientCopy => {
                        ("Eff: Redact", BadgeTone::Warn)
                    }
                    DisclosureRestriction::CounselOnlyProtectiveOrder => {
                        ("Eff: Counsel", BadgeTone::Danger)
                    }
                };
                theme::status_badge(ui, prow[2], badge, tone);
            }

            let bottom_row =
                hstack(lstack[7], ui.px(6), &[Length::Flex(1.0), Length::Flex(1.0), Length::Flex(1.0)]);
            if theme::btn(ui, bottom_row[0], "Enrichment Sweep", body, neutral) {
                action = MatterAction::OpenSweep(self.selected_source_id.clone());
            }
            if theme::btn(ui, bottom_row[1], "Deep Analysis...", body, neutral) {
                action = MatterAction::OpenDeepAnalysis;
            }
            if theme::btn(ui, bottom_row[2], "Intake Queue...", body, neutral) {
                action = MatterAction::OpenIntakeQueue;
            }
        }

        // --- Column 1: Passages or Search Hits ---
        let mut active_passage: Option<EnrichmentPassage> = None;
        let mut clicked_passage: Option<EnrichmentPassage> = None;

        if let Some(vhits) = self.visual_results.clone() {
            let mstack = vstack(mid_panel, ui.px(6), &[Length::Px(ui.px(24)), Length::FILL]);
            let hbar = hstack(mstack[0], ui.px(6), &[Length::FILL, Length::Px(ui.px(68))]);
            ui.desktop_label(
                hbar[0],
                &format!("Visual frames ({}, chronological)", vhits.len()),
                palette::INK,
                Align::Left,
            );
            if ui.button(hbar[1], "Clear") {
                self.visual_results = None;
            }
            if vhits.is_empty() {
                ui.desktop_label(
                    mstack[1].inset(ui.px(10)),
                    "No indexed keyframes matched.",
                    palette::MUTED,
                    Align::Left,
                );
            } else {
                let pheights = vec![ui.px(56); vhits.len()];
                let mut picked_vhit: Option<usize> = None;
                ui.scroll_list(
                    &mut self.passages_scroll,
                    mstack[1],
                    &pheights,
                    |ui, i, r| {
                        let item = &vhits[i];
                        let selected = self.selected_content_id.as_deref()
                            == Some(item.hit.source_id.as_str());
                        if selected {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            picked_vhit = Some(i);
                        }
                        let card = r.inset(ui.px(4));
                        let prows = vstack(card, ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                        ui.label_styled(
                            prows[0],
                            &format!(
                                "{} @ {} [{}]",
                                item.hit.source, item.hit.locator, item.hit.review_state
                            ),
                            mono,
                            palette::ACCENT,
                            Align::Left,
                        );
                        let sub = item.still_path.as_ref().map_or_else(
                            || "Derived still locator (click to open video)".to_owned(),
                            |_| {
                                "Click to preview retained keyframe still & open original video"
                                    .to_owned()
                            },
                        );
                        ui.desktop_label(prows[1], &sub, palette::MUTED, Align::Left);
                    },
                );
                if let Some(idx) = picked_vhit {
                    let item = &vhits[idx];
                    self.selected_content_id = Some(item.hit.source_id.clone());
                    if !item.video_source_id.is_empty() {
                        self.selected_source_id = Some(item.video_source_id.clone());
                    }
                    let original_path = workspace
                        .source_location(&item.video_source_id)
                        .ok()
                        .map(|loc| loc.path);
                    self.current_preview = Some(PreviewDescriptor::Video {
                        original_path,
                        start_ms: item.start_ms.unwrap_or(0),
                        end_ms: item.end_ms.unwrap_or(0),
                        frames: item.still_path.iter().cloned().collect(),
                        verified_context: true,
                    });
                }
            }
        } else if let Some(page) = self.search_page.clone() {
            let mstack = vstack(
                mid_panel,
                ui.px(6),
                &[
                    Length::Px(ui.px(22)),
                    Length::FILL,
                    Length::Px(ui.px(26)),
                ],
            );
            ui.desktop_label(
                mstack[0],
                &format!("Matching passages ({})", page.total_hits),
                palette::INK,
                Align::Left,
            );
            let mut picked_hit: Option<SearchHit> = None;
            let mut toggle_group: Option<String> = None;
            if page.total_hits == 0 {
                let coverage = &page.coverage;
                let message = if coverage.is_complete() {
                    format!(
                        "No matches found across all {} indexed files.",
                        coverage.indexed_sources
                    )
                } else {
                    format!(
                        "No matches found among {} indexed files — {} files / {} pages are still incomplete or unindexed.",
                        coverage.indexed_sources,
                        coverage.incomplete_sources + coverage.failed_sources,
                        coverage.pending_pages + coverage.failed_pages
                    )
                };
                ui.desktop_label(
                    mstack[1].inset(ui.px(10)),
                    &message,
                    palette::WARN_TEXT,
                    Align::Left,
                );
            } else {
                enum HitRow {
                    Group(String, String, usize, bool),
                    Hit(SearchHit),
                }
                let mut hit_rows: Vec<HitRow> = Vec::new();
                if self.group_by_doc {
                    for group in &page.grouped {
                        let expanded = self.expanded_groups.contains(&group.source_id);
                        hit_rows.push(HitRow::Group(
                            group.source_id.clone(),
                            group.source.clone(),
                            group.hit_count,
                            expanded,
                        ));
                        if expanded {
                            for hit in &group.hits {
                                hit_rows.push(HitRow::Hit(hit.clone()));
                            }
                        }
                    }
                } else {
                    for hit in &page.hits {
                        hit_rows.push(HitRow::Hit(hit.clone()));
                    }
                }
                let heights: Vec<i32> = hit_rows
                    .iter()
                    .map(|row| match row {
                        HitRow::Group(..) => ui.px(26),
                        HitRow::Hit(_) => ui.px(74),
                    })
                    .collect();
                ui.scroll_list(
                    &mut self.passages_scroll,
                    mstack[1],
                    &heights,
                    |ui, i, r| match &hit_rows[i] {
                        HitRow::Group(source_id, source, count, expanded) => {
                            if ui.input.hovering(r) {
                                ui.painter.fill_rect(r, palette::HOVER);
                            }
                            if ui.input.take_click(r) {
                                toggle_group = Some(source_id.clone());
                            }
                            let glyph = if *expanded { "v" } else { ">" };
                            ui.label_styled(
                                r,
                                &format!("{glyph} {source} ({count})"),
                                mono,
                                palette::ACCENT,
                                Align::Left,
                            );
                        }
                        HitRow::Hit(hit) => {
                            let selected =
                                self.selected_content_id.as_deref() == Some(hit.id.as_str());
                            if selected {
                                ui.painter.fill_rect(r, palette::SELECTION);
                            } else if ui.input.hovering(r) {
                                ui.painter.fill_rect(r, palette::HOVER);
                            }
                            if ui.input.take_click(r) {
                                picked_hit = Some(hit.clone());
                            }
                            let card = r.inset(ui.px(4));
                            let crows = vstack(
                                card,
                                ui.px(2),
                                &[
                                    Length::Px(ui.px(18)),
                                    Length::Px(ui.px(14)),
                                    Length::FILL,
                                ],
                            );
                            ui.label_styled(
                                crows[0],
                                &hit.source,
                                mono,
                                palette::INK,
                                Align::Left,
                            );
                            let subtitle = match (hit.page, hit.start_ms) {
                                (Some(page_no), _) => format!("Page {page_no} · {}", hit.locator),
                                (None, Some(start)) => format_ms(start),
                                _ => hit.locator.clone(),
                            };
                            ui.desktop_label(crows[1], &subtitle, palette::MUTED, Align::Left);
                            draw_excerpt(ui, crows[2], &hit.excerpt, mono);
                        }
                    },
                );
                if let Some(source_id) = toggle_group {
                    if !self.expanded_groups.remove(&source_id) {
                        self.expanded_groups.insert(source_id);
                    }
                }
                if let Some(hit) = picked_hit {
                    self.navigate_to_hit(workspace, &hit);
                }
            }
            // Pagination bar: 50 ranked hits per page.
            let shown = page.hits.len() as u64;
            let start = if shown == 0 {
                0
            } else {
                u64::from(page.offset) + 1
            };
            let end = u64::from(page.offset) + shown;
            let pcols = hstack(
                mstack[2],
                ui.px(6),
                &[
                    Length::FILL,
                    Length::Px(ui.px(48)),
                    Length::Px(ui.px(48)),
                ],
            );
            ui.label_styled(
                pcols[0],
                &format!("Showing {start}–{end} of {}", page.total_hits),
                mono,
                palette::MUTED,
                Align::Left,
            );
            if ui.button(pcols[1], "Prev") && self.search_offset >= SEARCH_PAGE_SIZE {
                self.search_offset -= SEARCH_PAGE_SIZE;
                if let Some(err) = self.run_text_search(workspace) {
                    action = MatterAction::Toast(err);
                }
            }
            if ui.button(pcols[2], "Next") && end < page.total_hits {
                self.search_offset += SEARCH_PAGE_SIZE;
                if let Some(err) = self.run_text_search(workspace) {
                    action = MatterAction::Toast(err);
                }
            }
        } else if let Some(hits) = self.search_results.clone() {
            let mstack = vstack(mid_panel, ui.px(6), &[Length::Px(ui.px(24)), Length::FILL]);
            let hbar = hstack(mstack[0], ui.px(6), &[Length::FILL, Length::Px(ui.px(68))]);
            ui.desktop_label(
                hbar[0],
                &format!("Search hits ({})", hits.len()),
                palette::INK,
                Align::Left,
            );
            if ui.button(hbar[1], "Clear") {
                self.search_results = None;
            }
            let pheights = vec![ui.px(62); hits.len()];
            let mut picked_hit: Option<usize> = None;
            ui.scroll_list(
                &mut self.passages_scroll,
                mstack[1],
                &pheights,
                |ui, i, r| {
                    let hit = &hits[i];
                    let selected = self.selected_content_id.as_deref() == Some(hit.id.as_str());
                    if selected {
                        ui.painter.fill_rect(r, palette::SELECTION);
                    } else if ui.input.hovering(r) {
                        ui.painter.fill_rect(r, palette::HOVER);
                    }
                    if ui.input.take_click(r) {
                        picked_hit = Some(i);
                    }
                    let card = r.inset(ui.px(4));
                    let prows = vstack(card, ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                    ui.label_styled(
                        prows[0],
                        &format!("{} @ {} [{}]", hit.source, hit.locator, hit.review_state),
                        mono,
                        palette::ACCENT,
                        Align::Left,
                    );
                    ui.desktop_label(
                        prows[1],
                        &theme::truncate_chars(&hit.text, 84),
                        palette::INK,
                        Align::Left,
                    );
                },
            );
            if let Some(idx) = picked_hit {
                let hit = &hits[idx];
                self.selected_content_id = Some(hit.id.clone());
                // Find the owning source to load full passage + preview descriptor.
                for src in &sources {
                    if src.name == hit.source
                        && let Ok(passages) = workspace.source_passages(&src.source_id)
                        && let Some(found) = passages.into_iter().find(|p| p.content_id == hit.id)
                    {
                        self.selected_source_id = Some(src.source_id.clone());
                        clicked_passage = Some(found);
                        break;
                    }
                }
            }
        } else {
            let passages = self
                .selected_source_id
                .as_deref()
                .and_then(|sid| workspace.source_passages(sid).ok())
                .unwrap_or_default();
            if self.selected_content_id.is_none()
                && let Some(first) = passages.first()
            {
                self.selected_content_id = Some(first.content_id.clone());
                clicked_passage = Some(first.clone());
            }
            active_passage = self
                .selected_content_id
                .as_deref()
                .and_then(|cid| passages.iter().find(|p| p.content_id == cid).cloned());

            let selected_src = self
                .selected_source_id
                .as_deref()
                .and_then(|sid| sources.iter().find(|s| s.source_id == sid));
            if passages.is_empty()
                && self.current_preview.is_none()
                && let Some(src) = selected_src
            {
                self.sync_preview_for_source(workspace, &src.source_id, &src.kind);
            }

            let alignments = self
                .selected_source_id
                .as_deref()
                .and_then(|sid| workspace.source_sync_alignments(sid).ok())
                .unwrap_or_default();
            let align_height = if alignments.is_empty() {
                0
            } else {
                ui.px(24) + ui.px(24) * (alignments.len().min(3) as i32) + ui.px(8)
            };
            let mstack = if alignments.is_empty() {
                vstack(mid_panel, ui.px(6), &[Length::Px(ui.px(22)), Length::FILL])
            } else {
                vstack(
                    mid_panel,
                    ui.px(6),
                    &[
                        Length::Px(ui.px(22)),
                        Length::Px(align_height),
                        Length::FILL,
                    ],
                )
            };
            ui.desktop_label(
                mstack[0],
                &format!("Passages ({})", passages.len()),
                palette::INK,
                Align::Left,
            );
            let mut jump_to_partner: Option<String> = None;
            let content_area = if alignments.is_empty() {
                mstack[1]
            } else {
                let banner = ui.flat_panel(mstack[1], palette::BG, palette::EDGE, false);
                let visible = alignments.len().min(3);
                let mut row_lens = vec![Length::Px(ui.px(18))];
                row_lens.extend(std::iter::repeat_n(Length::Px(ui.px(22)), visible));
                let brows = vstack(banner.inset(ui.px(4)), ui.px(2), &row_lens);
                ui.label_styled(
                    brows[0],
                    &format!("Synced cameras ({})", alignments.len()),
                    mono,
                    palette::ACCENT,
                    Align::Left,
                );
                for (idx, align) in alignments.iter().take(visible).enumerate() {
                    let row_rect = brows[idx + 1];
                    if ui.input.hovering(row_rect) {
                        ui.painter.fill_rect(row_rect, palette::HOVER);
                    }
                    if ui.input.take_click(row_rect) {
                        jump_to_partner = Some(align.partner_source_id.clone());
                    }
                    let cols = hstack(row_rect, ui.px(4), &[Length::FILL, Length::Px(ui.px(74))]);
                    let summary = format!(
                        "{} — {}",
                        align.partner_name,
                        align
                            .rationale
                            .strip_prefix("audio cross-correlation: ")
                            .unwrap_or(&align.rationale)
                    );
                    ui.label_styled(
                        cols[0],
                        &theme::truncate_chars(&summary, 58),
                        mono,
                        palette::INK,
                        Align::Left,
                    );
                    let tone = match align.review_state.as_str() {
                        "verified" => BadgeTone::Ok,
                        "reviewed" => BadgeTone::Neutral,
                        _ => BadgeTone::Warn,
                    };
                    theme::status_badge(ui, cols[1], &align.review_state, tone);
                }
                mstack[2]
            };
            if let Some(partner_id) = jump_to_partner {
                self.selected_source_id = Some(partner_id);
                self.search_results = None;
                self.selected_content_id = None;
                self.current_preview = None;
            }
            if passages.is_empty()
                && let Some(src) = selected_src
            {
                let latest_job = intake_jobs
                    .iter()
                    .find(|job| job.source_id == src.source_id);
                let empty_rows = vstack(
                    content_area.inset(ui.px(10)),
                    ui.px(8),
                    &[
                        Length::Px(ui.px(22)),
                        Length::Px(ui.px(44)),
                        Length::Px(ui.px(32)),
                        Length::FILL,
                    ],
                );
                if let Some(job) = latest_job {
                    let (status_label, tone, detail) = match job.state {
                        crate::IntakeJobState::Queued => (
                            "QUEUED",
                            BadgeTone::Warn,
                            format!("Waiting to run {} adapter...", job.modality),
                        ),
                        crate::IntakeJobState::Running | crate::IntakeJobState::Importing => (
                            "PROCESSING",
                            BadgeTone::Warn,
                            job.message
                                .clone()
                                .unwrap_or_else(|| format!("Running {} adapter...", job.modality)),
                        ),
                        crate::IntakeJobState::Failed | crate::IntakeJobState::Interrupted => (
                            "FAILED",
                            BadgeTone::Danger,
                            job.error
                                .clone()
                                .or_else(|| job.message.clone())
                                .unwrap_or_else(|| "Adapter job failed.".to_owned()),
                        ),
                        crate::IntakeJobState::Completed => (
                            "COMPLETED",
                            BadgeTone::Ok,
                            "Adapter completed with no extracted passages.".to_owned(),
                        ),
                    };
                    let badge_row = hstack(
                        empty_rows[0],
                        ui.px(8),
                        &[Length::Px(ui.px(96)), Length::FILL],
                    );
                    theme::status_badge(ui, badge_row[0], status_label, tone);
                    ui.desktop_label(badge_row[1], &job.modality, palette::MUTED, Align::Left);
                    ui.label_styled(
                        empty_rows[1],
                        &theme::truncate_chars(&detail, 120),
                        mono,
                        palette::INK,
                        Align::Left,
                    );
                    if matches!(
                        job.state,
                        crate::IntakeJobState::Failed | crate::IntakeJobState::Interrupted
                    ) && theme::btn(
                        ui,
                        Rect::new(
                            empty_rows[2].x,
                            empty_rows[2].y,
                            ui.px(140),
                            empty_rows[2].h,
                        ),
                        "Retry Processing",
                        body,
                        primary,
                    ) {
                        match workspace.enqueue_processing_for_source(&src.source_id) {
                            Ok(_) => action = MatterAction::WakeCoordinator,
                            Err(err) => action = MatterAction::Toast(err.to_string()),
                        }
                    }
                } else {
                    ui.desktop_label(
                        empty_rows[0],
                        "No passages extracted yet.",
                        palette::MUTED,
                        Align::Left,
                    );
                    ui.desktop_label(
                        empty_rows[1],
                        "The original file is viewable/playable on the right. Queue background extraction when ready.",
                        palette::MUTED,
                        Align::Left,
                    );
                    if matches!(src.kind.as_str(), "document" | "audio" | "video")
                        && theme::btn(
                            ui,
                            Rect::new(
                                empty_rows[2].x,
                                empty_rows[2].y,
                                ui.px(156),
                                empty_rows[2].h,
                            ),
                            "Run Processing Now",
                            body,
                            primary,
                        )
                    {
                        match workspace.enqueue_processing_for_source(&src.source_id) {
                            Ok(_) => action = MatterAction::WakeCoordinator,
                            Err(err) => action = MatterAction::Toast(err.to_string()),
                        }
                    }
                }
            } else {
                let speaker_candidates = self
                    .selected_source_id
                    .as_deref()
                    .and_then(|sid| workspace.source_speaker_candidates(sid).ok())
                    .unwrap_or_default();
                let pheights = vec![ui.px(60); passages.len()];
                ui.scroll_list(
                    &mut self.passages_scroll,
                    content_area,
                    &pheights,
                    |ui, i, r| {
                        let p = &passages[i];
                        let selected =
                            self.selected_content_id.as_deref() == Some(p.content_id.as_str());
                        if selected {
                            ui.painter.fill_rect(r, palette::SELECTION);
                        } else if ui.input.hovering(r) {
                            ui.painter.fill_rect(r, palette::HOVER);
                        }
                        if ui.input.take_click(r) {
                            clicked_passage = Some(p.clone());
                        }
                        let card = r.inset(ui.px(4));
                        let prows = vstack(card, ui.px(2), &[Length::Px(ui.px(18)), Length::FILL]);
                        let speaker_tag = if p.effective.speaker_entity_id.is_none() {
                            speaker_candidates.get(&p.content_id)
                        } else {
                            None
                        };
                        if let Some(label) = speaker_tag {
                            let h = hstack(
                                prows[0],
                                ui.px(4),
                                &[Length::FILL, Length::Px(ui.px(108)), Length::Px(ui.px(78))],
                            );
                            ui.label_styled(h[0], &p.locator, mono, palette::MUTED, Align::Left);
                            theme::status_badge(
                                ui,
                                h[1],
                                &format!("{label} ?"),
                                BadgeTone::Neutral,
                            );
                            let tone = match p.content_review_state.as_str() {
                                "verified" => BadgeTone::Ok,
                                "reviewed" => BadgeTone::Neutral,
                                "rejected" => BadgeTone::Danger,
                                _ => BadgeTone::Warn,
                            };
                            theme::status_badge(ui, h[2], &p.content_review_state, tone);
                        } else {
                            let h =
                                hstack(prows[0], ui.px(4), &[Length::FILL, Length::Px(ui.px(78))]);
                            ui.label_styled(h[0], &p.locator, mono, palette::MUTED, Align::Left);
                            let tone = match p.content_review_state.as_str() {
                                "verified" => BadgeTone::Ok,
                                "reviewed" => BadgeTone::Neutral,
                                "rejected" => BadgeTone::Danger,
                                _ => BadgeTone::Warn,
                            };
                            theme::status_badge(ui, h[1], &p.content_review_state, tone);
                        }
                        ui.desktop_label(
                            prows[1],
                            &theme::truncate_chars(&p.text, 84),
                            palette::INK,
                            Align::Left,
                        );
                    },
                );
            }
        }

        if let Some(p) = clicked_passage {
            self.selected_content_id = Some(p.content_id.clone());
            self.sync_preview_for_passage(workspace, &p);
            active_passage = Some(p);
        }

        // --- Column 2: Embedded Viewer + 1-Click Contextual Action Bar ---
        let rstack = vstack(
            right_panel,
            ui.px(8),
            &[Length::FILL, Length::Px(ui.px(74))],
        );
        let (viewer_rect, action_bar_rect) = (rstack[0], rstack[1]);

        match self.current_preview.clone() {
            Some(PreviewDescriptor::Document { original_path, .. }) => {
                match self.pdf_viewer.draw(ui, viewer_rect) {
                    PdfViewerAction::OpenExternal => {
                        if let Some(path) = original_path.as_deref() {
                            let _ = theme::open_external(path);
                        }
                    }
                    PdfViewerAction::OpenExternalAtPage(page) => {
                        if let Some(path) = original_path.as_deref() {
                            let _ = theme::open_external(path);
                        }
                        action = MatterAction::Toast(format!("Opened original at page {page}"));
                    }
                    PdfViewerAction::CopyPageText => {
                        let text = active_passage
                            .as_ref()
                            .map(|p| p.text.clone())
                            .or_else(|| {
                                self.selected_content_id.as_deref().and_then(|cid| {
                                    self.search_page.as_ref().and_then(|page| {
                                        page.hits
                                            .iter()
                                            .find(|hit| hit.id == cid)
                                            .map(|hit| hit.excerpt.clone())
                                    })
                                })
                            })
                            .unwrap_or_default();
                        if text.is_empty() {
                            action = MatterAction::Toast("Nothing to copy on this page.".to_owned());
                        } else {
                            theme::copy_text(&text);
                            action = MatterAction::Toast("Copied page text.".to_owned());
                        }
                    }
                    PdfViewerAction::ToggleMaximize | PdfViewerAction::None => {}
                }
            }
            Some(PreviewDescriptor::Audio { original_path, .. }) => {
                if self.audio_player.draw(ui, viewer_rect) == AudioPlayerAction::OpenExternal
                    && let Some(path) = original_path
                {
                    let _ = theme::open_external(&path);
                }
            }
            Some(PreviewDescriptor::Video {
                original_path,
                start_ms,
                end_ms,
                frames,
                ..
            }) => {
                let vstack_area = vstack(
                    viewer_rect.inset(ui.px(8)),
                    ui.px(8),
                    &[
                        Length::Px(ui.px(24)),
                        Length::Px(ui.px(22)),
                        Length::Px(ui.px(32)),
                        Length::FILL,
                    ],
                );
                let name = original_path
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("Video recording");
                ui.desktop_label(vstack_area[0], name, palette::INK, Align::Left);
                ui.label_styled(
                    vstack_area[1],
                    &format!(
                        "Interval {} - {} | {} retained still(s)",
                        format_ms(start_ms),
                        format_ms(end_ms),
                        frames.len()
                    ),
                    mono,
                    palette::MUTED,
                    Align::Left,
                );
                let mut controls = Vec::new();
                if original_path.is_some() {
                    controls.push(Length::Px(ui.px(220)));
                }
                if frames.len() > 1 {
                    controls.push(Length::Px(ui.px(76)));
                    controls.push(Length::Px(ui.px(76)));
                    controls.push(Length::Px(ui.px(92)));
                }
                controls.push(Length::FILL);
                let cbar = hstack(vstack_area[2], ui.px(6), &controls);
                let mut col_i = 0;
                if let Some(path) = original_path {
                    let play_label = format!(
                        "Play at {}",
                        super::video_player::format_timestamp(start_ms)
                    );
                    if theme::btn(ui, cbar[col_i], &play_label, body, primary) {
                        match super::video_player::open_video_at(&path, Some(start_ms)) {
                            Ok(msg) => action = MatterAction::Toast(msg),
                            Err(err) => {
                                action = MatterAction::Toast(format!(
                                    "Could not launch video player: {err}"
                                ));
                            }
                        }
                    }
                    col_i += 1;
                }
                if frames.len() > 1 {
                    if theme::btn(ui, cbar[col_i], "< Prev", body, neutral) {
                        self.still_idx = if self.still_idx == 0 {
                            frames.len() - 1
                        } else {
                            self.still_idx - 1
                        };
                    }
                    if theme::btn(ui, cbar[col_i + 1], "Next >", body, neutral) {
                        self.still_idx = (self.still_idx + 1) % frames.len();
                    }
                    let shown_idx = self.still_idx % frames.len();
                    ui.label_styled(
                        cbar[col_i + 2],
                        &format!("Still {}/{}", shown_idx + 1, frames.len()),
                        mono,
                        palette::MUTED,
                        Align::Centre,
                    );
                }
                let selected_still = if frames.is_empty() {
                    None
                } else {
                    frames.get(self.still_idx % frames.len())
                };
                if let Some(still_path) = selected_still
                    && vstack_area[3].w > 24
                    && vstack_area[3].h > 24
                {
                    let target_w = vstack_area[3].w as u32;
                    let target_h = vstack_area[3].h as u32;
                    let cache_hit =
                        self.still_preview_cache
                            .as_ref()
                            .is_some_and(|(p, w, h, _)| {
                                p == still_path && *w == target_w && *h == target_h
                            });
                    if !cache_hit
                        && let Some(prepared) = load_still_preview(still_path, target_w, target_h)
                    {
                        self.still_preview_cache =
                            Some((still_path.clone(), target_w, target_h, prepared));
                    }
                    if let Some((_, _, _, image)) = &self.still_preview_cache {
                        let draw_x = vstack_area[3].x
                            + ((vstack_area[3].w - image.width() as i32) / 2).max(0);
                        let draw_y = vstack_area[3].y
                            + ((vstack_area[3].h - image.height() as i32) / 2).max(0);
                        ui.painter.push_clip(vstack_area[3]);
                        ui.painter.draw_image(image, draw_x, draw_y);
                        ui.painter.pop_clip();
                    }
                }
            }
            Some(PreviewDescriptor::Unavailable { locator, reason }) => {
                let urows = vstack(
                    viewer_rect.inset(ui.px(12)),
                    ui.px(6),
                    &[Length::Px(ui.px(22)), Length::Px(ui.px(22)), Length::FILL],
                );
                ui.label_styled(
                    urows[0],
                    &format!("Locator: {locator}"),
                    mono,
                    palette::INK,
                    Align::Left,
                );
                ui.desktop_label(
                    urows[1],
                    &format!("File unavailable ({reason})"),
                    palette::WARN_TEXT,
                    Align::Left,
                );
            }
            None => {
                ui.desktop_label(
                    viewer_rect.inset(ui.px(16)),
                    "No passage selected",
                    palette::MUTED,
                    Align::Centre,
                );
            }
        }

        // Contextual Action Bar (zero JSON, zero UUIDs!)
        let abox = ui.flat_panel(action_bar_rect, 0xf7f6f2, palette::EDGE, false);
        let arows = vstack(
            abox,
            ui.px(4),
            &[Length::Px(ui.px(20)), Length::Px(ui.px(30))],
        );
        if let Some(p) = &active_passage {
            // A PDF may only be verified once the exact page is rendered from a
            // hash-verified original; unrendered or tampered files stay blocked.
            let preview_verified = match &self.current_preview {
                Some(PreviewDescriptor::Document { .. }) => {
                    let sha256 = workspace
                        .source_sha256(&p.source_id)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    self.pdf_viewer.is_verified_for(
                        &p.source_id,
                        &sha256,
                        self.pdf_viewer.page(),
                    )
                }
                Some(preview) => preview.verified_context(),
                None => false,
            };
            ui.label_styled(
                arows[0],
                &format!(
                    "Selected: {} @ {}  [{}]",
                    p.source_name, p.locator, p.content_review_state
                ),
                mono,
                palette::MUTED,
                Align::Left,
            );
            let btns = hstack(
                arows[1],
                ui.px(5),
                &[
                    Length::Px(ui.px(74)),
                    Length::Px(ui.px(66)),
                    Length::Px(ui.px(62)),
                    Length::Px(ui.px(108)),
                    Length::Px(ui.px(98)),
                    Length::Px(ui.px(96)),
                    Length::FILL,
                ],
            );
            // Citing is not review: it points the sheet's facts at this passage
            // and leaves the passage's own state exactly as it was.
            if let Some(matter_id) = self.selected_matter_id.as_deref()
                && theme::btn(ui, btns[4], "Cite on Sheet", body, neutral)
            {
                match workspace
                    .cite_passage(matter_id, &NodeRef::new(NodeKind::Content, &p.content_id))
                {
                    Ok(_) => action = MatterAction::Toast("Cited on the client sheet.".to_owned()),
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[0], "Reviewed", body, neutral) {
                match workspace.review_content_in_context(
                    &p.content_id,
                    ReviewState::Reviewed,
                    None,
                    preview_verified,
                ) {
                    Ok(_) => action = MatterAction::Toast("Marked reviewed.".to_owned()),
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[1], "Verify", body, primary) {
                match workspace.review_content_in_context(
                    &p.content_id,
                    ReviewState::Verified,
                    Some("Checked directly against original in embedded viewer".to_owned()),
                    preview_verified,
                ) {
                    Ok(_) => {
                        action = MatterAction::Toast("Verified.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[2], "Reject", body, theme::danger_button()) {
                match workspace.review_content_in_context(
                    &p.content_id,
                    ReviewState::Rejected,
                    Some("Rejected during defender review".to_owned()),
                    preview_verified,
                ) {
                    Ok(_) => action = MatterAction::Toast("Marked rejected.".to_owned()),
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[3], "Link to Fact", body, neutral) {
                action = MatterAction::LinkPassage {
                    content_id: p.content_id.clone(),
                    preview: p.text.clone(),
                };
            }
            if theme::btn(ui, btns[5], "+ Note", body, neutral) {
                match workspace.annotate_typed(
                    NodeRef::new(NodeKind::Content, &p.content_id),
                    &format!("Flagged for defense follow-up ({})", p.locator),
                ) {
                    Ok(_) => {
                        action = MatterAction::Toast("Privileged note added.".to_owned());
                    }
                    Err(err) => action = MatterAction::Toast(err.to_string()),
                }
            }
            if theme::btn(ui, btns[6], "+ Issue", body, neutral) {
                action = MatterAction::NewIssue;
            }
        } else {
            ui.desktop_label(
                arows[0],
                "No passage selected.",
                palette::MUTED,
                Align::Left,
            );
        }

        action
    }

    fn sync_preview_for_source(
        &mut self,
        workspace: &Workspace,
        source_id: &str,
        source_kind: &str,
    ) {
        let preview = workspace.source_preview(source_id, source_kind).ok();
        let sha256 = workspace.source_sha256(source_id).ok().flatten();
        self.apply_preview(preview, source_id, sha256.as_deref());
    }

    fn sync_preview_for_passage(&mut self, workspace: &Workspace, passage: &EnrichmentPassage) {
        let preview = workspace.passage_preview(passage).ok();
        let sha256 = workspace.source_sha256(&passage.source_id).ok().flatten();
        self.apply_preview(preview, &passage.source_id, sha256.as_deref());
    }

    fn apply_preview(
        &mut self,
        preview: Option<PreviewDescriptor>,
        source_id: &str,
        source_sha256: Option<&str>,
    ) {
        match &preview {
            Some(PreviewDescriptor::Document {
                original_path: Some(path),
                page,
                bounding_box,
                verified_context,
                ..
            }) => {
                self.audio_player.stop();
                self.pdf_viewer.show_identified(
                    source_id,
                    source_sha256.unwrap_or_default(),
                    path.clone(),
                    *page,
                    *bounding_box,
                    *verified_context,
                );
            }
            Some(PreviewDescriptor::Audio {
                original_path: Some(path),
                start_ms,
                end_ms,
                ..
            }) => {
                self.pdf_viewer.clear();
                self.audio_player.select(path, *start_ms, Some(*end_ms));
            }
            _ => {
                self.pdf_viewer.clear();
                self.audio_player.stop();
            }
        }
        self.current_preview = preview;
    }

    /// Runs the active text search into a faceted [`SearchPage`].
    ///
    /// Returns a user-facing error message when the query could not run.
    fn run_text_search(&mut self, workspace: &Workspace) -> Option<String> {
        let query = self.search_field.text().trim().to_owned();
        if query.is_empty() {
            self.clear_search();
            return None;
        }
        let request = SearchRequest {
            query,
            media_types: self.media_filter.clone(),
            production_id: self.production_filter.clone(),
            source_id: if self.this_doc_only {
                self.selected_source_id.clone()
            } else {
                None
            },
            review_state: self.review_filter.clone(),
            offset: self.search_offset,
            limit: SEARCH_PAGE_SIZE,
            ..SearchRequest::default()
        };
        match workspace.search_page(&request) {
            Ok(page) => {
                self.search_page = Some(page);
                self.search_results = None;
                self.visual_results = None;
                None
            }
            Err(error) => {
                self.search_page = None;
                self.search_offset = 0;
                Some(error.to_string())
            }
        }
    }

    /// Clears every active search result list without touching the query text.
    fn clear_search(&mut self) {
        self.search_page = None;
        self.search_results = None;
        self.visual_results = None;
        self.search_offset = 0;
        self.expanded_groups.clear();
    }

    /// Opens one ranked search hit directly by its stored identifiers.
    fn navigate_to_hit(&mut self, workspace: &Workspace, hit: &SearchHit) {
        self.selected_source_id = Some(hit.source_id.clone());
        self.selected_content_id = Some(hit.id.clone());
        let mut preview = workspace.source_preview(&hit.source_id, &hit.source_kind).ok();
        match preview.as_mut() {
            Some(PreviewDescriptor::Document {
                page,
                bounding_box,
                ..
            }) => {
                *page = hit.page.unwrap_or(1);
                *bounding_box = hit.bounding_box;
            }
            Some(PreviewDescriptor::Audio {
                start_ms, end_ms, ..
            })
            | Some(PreviewDescriptor::Video {
                start_ms, end_ms, ..
            }) => {
                *start_ms = hit.start_ms.unwrap_or(0);
                *end_ms = hit.end_ms.unwrap_or(*start_ms);
            }
            _ => {}
        }
        let sha256 = workspace.source_sha256(&hit.source_id).ok().flatten();
        self.apply_preview(preview, &hit.source_id, sha256.as_deref());
    }

    /// Draws the FILTER RESULTS sidebar for an active search page.
    ///
    /// Returns a user-facing error when a filter change could not re-run the
    /// search.
    fn draw_search_filters(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        page: &SearchPage,
        coverage: Option<&crate::IndexCoverage>,
        workspace: &Workspace,
    ) -> Option<String> {
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(
            area,
            ui.px(4),
            &[
                Length::Px(ui.px(20)),
                Length::Px(ui.px(18)),
                Length::Px(ui.px(18) * 6),
                Length::Px(ui.px(18)),
                Length::Px(ui.px(84)),
                Length::Px(ui.px(24)),
                Length::Px(ui.px(18)),
                Length::Px(ui.px(48)),
                Length::FILL,
            ],
        );

        ui.label_styled(rows[0], "FILTER RESULTS", mono, palette::ACCENT, Align::Left);
        ui.label_styled(rows[1], "Media type", mono, palette::MUTED, Align::Left);

        let mut toggled_media: Option<String> = None;
        for (i, facet) in page.media_facets.iter().take(6).enumerate() {
            let r = Rect::new(
                rows[2].x,
                rows[2].y + ui.px(18) * i as i32,
                rows[2].w,
                ui.px(18),
            );
            let active = self.media_filter.iter().any(|key| key == &facet.key);
            if active {
                ui.painter.fill_rect(r, palette::SELECTION);
            } else if ui.input.hovering(r) {
                ui.painter.fill_rect(r, palette::HOVER);
            }
            if ui.input.take_click(r) {
                toggled_media = Some(facet.key.clone());
            }
            let label = format!(
                "{} {} ({})",
                if active { "[x]" } else { "[ ]" },
                facet.label,
                facet.count
            );
            ui.desktop_label(
                r,
                &theme::truncate_chars(&label, 34),
                palette::INK,
                Align::Left,
            );
        }
        if let Some(key) = toggled_media {
            if let Some(pos) = self.media_filter.iter().position(|k| k == &key) {
                self.media_filter.remove(pos);
            } else {
                self.media_filter.push(key);
            }
            self.search_offset = 0;
            return self.run_text_search(workspace);
        }

        ui.label_styled(rows[3], "Production", mono, palette::MUTED, Align::Left);
        let mut productions: Vec<(String, String, u64)> =
            vec![(String::new(), "All productions".to_owned(), page.total_hits)];
        for facet in &page.production_facets {
            productions.push((
                facet.key.clone(),
                if facet.label.is_empty() {
                    facet.key.clone()
                } else {
                    facet.label.clone()
                },
                facet.count,
            ));
        }
        let active_production = self.production_filter.clone();
        let mut picked_production: Option<String> = None;
        let prod_heights = vec![ui.px(20); productions.len()];
        ui.scroll_list(
            &mut self.filter_scroll,
            rows[4],
            &prod_heights,
            |ui, i, r| {
                let (key, label, count) = &productions[i];
                let active = if key.is_empty() {
                    active_production.is_none()
                } else {
                    active_production.as_deref() == Some(key.as_str())
                };
                if active {
                    ui.painter.fill_rect(r, palette::SELECTION);
                } else if ui.input.hovering(r) {
                    ui.painter.fill_rect(r, palette::HOVER);
                }
                if ui.input.take_click(r) {
                    picked_production = Some(key.clone());
                }
                ui.desktop_label(
                    r,
                    &theme::truncate_chars(&format!("{label} ({count})"), 32),
                    if active { palette::INK } else { palette::MUTED },
                    Align::Left,
                );
            },
        );
        if let Some(key) = picked_production {
            self.production_filter = if key.is_empty() { None } else { Some(key) };
            self.search_offset = 0;
            return self.run_text_search(workspace);
        }

        let review_row = hstack(
            rows[5],
            ui.px(4),
            &[
                Length::Flex(1.0),
                Length::Flex(1.0),
                Length::Flex(1.0),
                Length::Flex(1.0),
            ],
        );
        let review_options: [(&str, Option<&str>); 4] = [
            ("All", None),
            ("Suggested", Some("suggested")),
            ("Verified", Some("verified")),
            ("Unreviewed", Some("unreviewed")),
        ];
        let mut picked_review: Option<Option<String>> = None;
        for (i, (label, value)) in review_options.iter().enumerate() {
            let active = self.review_filter.as_deref() == *value;
            if theme::btn(
                ui,
                review_row[i],
                label,
                body,
                if active { primary } else { neutral },
            ) {
                picked_review = Some(value.map(str::to_owned));
            }
        }
        if let Some(value) = picked_review {
            self.review_filter = value;
            self.search_offset = 0;
            return self.run_text_search(workspace);
        }

        ui.label_styled(
            rows[6],
            "INDEX COVERAGE",
            mono,
            palette::ACCENT,
            Align::Left,
        );
        draw_index_coverage(ui, rows[7], coverage);
        None
    }

    fn draw_analysis_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &mut Workspace,
    ) -> MatterAction {
        enum AnalysisRow {
            Text(String, BadgeTone),
            ChargeWithStatute {
                text: String,
                url: String,
                portal: String,
            },
            ElementWithActions {
                text: String,
                tone: BadgeTone,
                element_id: String,
                element_label: String,
            },
            PassageJump {
                text: String,
                tone: BadgeTone,
                content_id: String,
                source: String,
            },
            WitnessCross {
                entity_id: String,
                name: String,
                summary: String,
                has_chapters: bool,
            },
        }

        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(32)), Length::FILL]);
        let bar = hstack(
            rows[0],
            ui.px(6),
            &[
                Length::FILL,
                Length::Px(ui.px(96)),
                Length::Px(ui.px(110)),
                Length::Px(ui.px(138)),
                Length::Px(ui.px(122)),
            ],
        );
        let sub_labels = [
            "Proof Outline",
            "Evidence & Gaps",
            "Timeline",
            "Witnesses & Cross",
            "Privileged Issues",
            "Digest & Export",
        ];
        if let Some(i) = ui.segmented(bar[0], &sub_labels, self.analysis_subtab, mono, neutral, 2) {
            self.analysis_subtab = i;
        }
        if theme::btn(ui, bar[1], "+ Charge", body, neutral) {
            action = MatterAction::NewCharge;
        }
        if theme::btn(ui, bar[2], "+ Priv. Issue", body, neutral) {
            action = MatterAction::NewIssue;
        }
        if theme::btn(ui, bar[3], "Print Proof Outline", body, neutral) {
            match open_printable_proof_outline(workspace) {
                Ok(path) => {
                    action =
                        MatterAction::Toast(format!("Opened proof outline: {}", path.display()));
                }
                Err(err) => action = MatterAction::Toast(err),
            }
        }
        if theme::btn(ui, bar[4], "Find Tensions", body, primary) {
            match workspace.suggest_all() {
                Ok(_) => {
                    action = MatterAction::Toast("Tensions & gaps updated.".to_owned());
                }
                Err(err) => action = MatterAction::Toast(err.to_string()),
            }
        }

        if self.analysis_subtab == 5 {
            return self.draw_brief_and_export_tab(ui, rows[1], workspace);
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let mut items: Vec<AnalysisRow> = Vec::new();
        match self.analysis_subtab {
            0 => {
                // Plain-language courtroom Proof Outline (Anderson architecture, zero Wigmorean jargon, zero scores)
                if let Ok(outline) = workspace.proof_outline(ExportAudience::WorkFile) {
                    items.push(AnalysisRow::Text(
                        format!(
                            "{} | {} active charge(s) | {} dismissed/disposed",
                            outline.case_name,
                            outline.active_charges.len(),
                            outline.dismissed_charges.len()
                        ),
                        BadgeTone::Neutral,
                    ));
                    if outline.active_charges.is_empty() {
                        items.push(AnalysisRow::Text(
                            "No active charges recorded yet. Click '+ Charge' to add a charge from Office Templates or scratch."
                                .to_owned(),
                            BadgeTone::Neutral,
                        ));
                    }
                    for ch in &outline.active_charges {
                        let cite_part = ch
                            .citation
                            .as_deref()
                            .map(|c| format!(" [{c}]"))
                            .unwrap_or_default();
                        let ch_line = format!("CHARGE: {}{cite_part} ({})", ch.label, ch.posture);
                        if let Some(link) = ch
                            .citation
                            .as_deref()
                            .and_then(crate::statute_link::resolve_statute_url)
                        {
                            items.push(AnalysisRow::ChargeWithStatute {
                                text: ch_line,
                                url: link.url,
                                portal: link.source_label,
                            });
                        } else {
                            items.push(AnalysisRow::Text(ch_line, BadgeTone::Neutral));
                        }
                        for el in &ch.elements {
                            let mut flag_bits = Vec::new();
                            if el.flags.no_mapped_support {
                                flag_bits.push("RULE 29: NO MAPPED SUPPORT".to_owned());
                            }
                            if el.flags.sole_reporting_lineage {
                                flag_bits.push(format!(
                                    "SOLE LINEAGE ({} -> {})",
                                    el.supporting_citation_count,
                                    el.supporting_independent_lineages
                                ));
                            }
                            if el.flags.secondhand_only {
                                flag_bits.push("SECONDHAND ONLY".to_owned());
                            }
                            if el.flags.unverified_supporting_locators > 0 {
                                flag_bits.push(format!(
                                    "{} UNVERIFIED",
                                    el.flags.unverified_supporting_locators
                                ));
                            }
                            let tone = if el.flags.no_mapped_support
                                || el.flags.sole_reporting_lineage
                                || el.flags.secondhand_only
                            {
                                BadgeTone::Danger
                            } else if el.flags.unverified_supporting_locators > 0 {
                                BadgeTone::Warn
                            } else {
                                BadgeTone::Ok
                            };
                            let flag_suffix = if flag_bits.is_empty() {
                                String::new()
                            } else {
                                format!("  |  {}", flag_bits.join(" · "))
                            };
                            items.push(AnalysisRow::ElementWithActions {
                                text: format!(
                                    "  Element {}: {}  [{} citation(s) -> {} independent lineage(s)]{flag_suffix}",
                                    el.ordinal,
                                    theme::truncate_chars(&el.text, 64),
                                    el.supporting_citation_count,
                                    el.supporting_independent_lineages
                                ),
                                tone,
                                element_id: el.element_id.clone(),
                                element_label: el.text.clone(),
                            });
                            for prop in &el.propositions {
                                let p_tone = match prop.assessment.as_str() {
                                    "opposes" | "excluded" => BadgeTone::Ok,
                                    "uncertain" => BadgeTone::Warn,
                                    _ => BadgeTone::Neutral,
                                };
                                items.push(AnalysisRow::Text(
                                    format!(
                                        "    [{}] {} ({} file(s) -> {} lineage(s))",
                                        prop.assessment.to_uppercase(),
                                        theme::truncate_chars(&prop.text, 76),
                                        prop.original_files,
                                        prop.independent_lineages
                                    ),
                                    p_tone,
                                ));
                                for p in &prop.passages {
                                    let perc = p
                                        .perception_basis
                                        .as_deref()
                                        .map(|b| format!(" [{b}]"))
                                        .unwrap_or_default();
                                    let depth = if p.lineage_depth > 1 {
                                        format!(" [depth {}]", p.lineage_depth)
                                    } else {
                                        String::new()
                                    };
                                    let anc = if p.ancillary_links.is_empty() {
                                        String::new()
                                    } else {
                                        format!(
                                            " [{} impeachment/credibility link(s)]",
                                            p.ancillary_links.len()
                                        )
                                    };
                                    let v_tag = if p.review_state == "verified" {
                                        "VERIFIED"
                                    } else {
                                        "UNVERIFIED"
                                    };
                                    let passage_tone = if p.review_state == "verified" {
                                        BadgeTone::Neutral
                                    } else {
                                        BadgeTone::Warn
                                    };
                                    items.push(AnalysisRow::PassageJump {
                                        text: format!(
                                            "      -> {} @ {} ({v_tag}){perc}{depth}{anc}: {}",
                                            p.source,
                                            p.locator,
                                            theme::truncate_chars(&p.text, 64)
                                        ),
                                        tone: passage_tone,
                                        content_id: p.content_id.clone(),
                                        source: p.source.clone(),
                                    });
                                }
                            }
                        }
                    }
                    if !outline.dismissed_charges.is_empty() {
                        items.push(AnalysisRow::Text(
                            "--- DISMISSED / DISPOSED CHARGES (collapsed from active exposure) ---"
                                .to_owned(),
                            BadgeTone::Neutral,
                        ));
                        for ch in &outline.dismissed_charges {
                            let disp = ch.disposition.as_deref().unwrap_or("dismissed");
                            items.push(AnalysisRow::Text(
                                format!("  [DISMISSED] {} — {disp}", ch.label),
                                BadgeTone::Neutral,
                            ));
                        }
                    }
                } else {
                    items.push(AnalysisRow::Text(
                        "No linked evidence case selected.".to_owned(),
                        BadgeTone::Neutral,
                    ));
                }
            }
            1 => {
                if let Ok(standing) = workspace.case_standing_data() {
                    items.push(AnalysisRow::Text(
                        format!(
                            "{} | {} charges | {} disputes | {} gaps",
                            standing.case_name,
                            standing.charges.len(),
                            standing.live_disputes.len(),
                            standing.open_gaps.len()
                        ),
                        BadgeTone::Neutral,
                    ));
                    for ch in &standing.charges {
                        items.push(AnalysisRow::Text(
                            format!("CHARGE: {} ({})", ch.charge, ch.posture),
                            BadgeTone::Neutral,
                        ));
                        for el in &ch.elements {
                            let tone = if el.sole_source.is_some() || el.unchecked_support > 0 {
                                BadgeTone::Warn
                            } else {
                                BadgeTone::Ok
                            };
                            items.push(AnalysisRow::Text(
                                format!(
                                    "  {}. {} - {} supporting / {} opposing | {} file(s) | {} unchecked",
                                    el.ordinal,
                                    el.element,
                                    el.supporting,
                                    el.opposing,
                                    el.sources_behind_support,
                                    el.unchecked_support
                                ),
                                tone,
                            ));
                        }
                    }
                    for dispute in &standing.live_disputes {
                        items.push(AnalysisRow::Text(
                            format!(
                                "DISPUTE: {} ({} supporting vs {} contradicting)",
                                dispute.proposition,
                                dispute.supporting_evidence,
                                dispute.contradicting_evidence
                            ),
                            BadgeTone::Warn,
                        ));
                    }
                    for g in &standing.open_gaps {
                        items.push(AnalysisRow::Text(
                            format!("GAP [{}]: {} - {}", g.analyzer, g.subject, g.summary),
                            BadgeTone::Danger,
                        ));
                    }
                } else {
                    items.push(AnalysisRow::Text(
                        "No linked evidence case selected.".to_owned(),
                        BadgeTone::Neutral,
                    ));
                }
            }
            2 => {
                if let Ok(entries) = workspace.contested_timeline_data() {
                    items.push(AnalysisRow::Text(
                        format!("Timeline ({} entries)", entries.len()),
                        BadgeTone::Neutral,
                    ));
                    for e in &entries {
                        let time = e
                            .normalized_start
                            .as_deref()
                            .or(e.raw_time.as_deref())
                            .unwrap_or("time unset");
                        let basis = e.time_basis.as_deref().unwrap_or("alignment not set");
                        items.push(AnalysisRow::Text(
                            format!("[{}] {} - {} ({basis})", e.lane, time, e.label),
                            BadgeTone::Neutral,
                        ));
                    }
                }
            }
            3 => {
                // Pozner & Dodd Witnesses & Cross-Examination surface
                if let Ok(people) = workspace.case_person_entities() {
                    items.push(AnalysisRow::Text(
                        format!(
                            "Case Witnesses & Person Entities ({}) — Print Cross Sheet or Build § 10.08 Chapters",
                            people.len()
                        ),
                        BadgeTone::Neutral,
                    ));
                    for (eid, name) in people {
                        let stmt_count = workspace
                            .witness_impeachment_sheet(&eid, ExportAudience::WorkFile)
                            .map_or(0, |s| s.rows.len());
                        let ch_count = workspace
                            .cross_examination_plan(&eid)
                            .map_or(0, |p| p.chapters.len());
                        items.push(AnalysisRow::WitnessCross {
                            entity_id: eid,
                            name: name.clone(),
                            summary: format!(
                                "{name}  ({stmt_count} statement(s) | {ch_count} prepared chapter(s))"
                            ),
                            has_chapters: ch_count > 0,
                        });
                    }
                } else {
                    items.push(AnalysisRow::Text(
                        "No linked evidence case selected.".to_owned(),
                        BadgeTone::Neutral,
                    ));
                }
            }
            _ => {
                items.push(AnalysisRow::Text(
                    "Privileged Work Product".to_owned(),
                    BadgeTone::Danger,
                ));
                if let Ok(issues) = workspace.issue_workspaces_data() {
                    for iss in &issues {
                        items.push(AnalysisRow::Text(
                            format!(
                                "[{}] {} - {}",
                                iss.status,
                                iss.title,
                                theme::truncate_chars(&iss.body, 92)
                            ),
                            BadgeTone::Danger,
                        ));
                    }
                }
            }
        }

        let mut jump_target: Option<(String, String)> = None;
        let heights = vec![ui.px(28); items.len()];
        ui.scroll_list(&mut self.analysis_scroll, panel, &heights, |ui, i, r| {
            let color_for = |tone: BadgeTone| match tone {
                BadgeTone::Danger => palette::DANGER_TEXT,
                BadgeTone::Warn => palette::WARN_TEXT,
                BadgeTone::Ok => palette::OK_TEXT,
                BadgeTone::Neutral => palette::INK,
            };
            match &items[i] {
                AnalysisRow::Text(text, tone) => {
                    ui.desktop_label(r.inset(ui.px(3)), text, color_for(*tone), Align::Left);
                }
                AnalysisRow::ChargeWithStatute { text, url, portal } => {
                    let cols = hstack(
                        r.inset(ui.px(2)),
                        ui.px(6),
                        &[Length::FILL, Length::Px(ui.px(116))],
                    );
                    ui.desktop_label(cols[0], text, palette::INK, Align::Left);
                    if theme::btn(ui, cols[1], "Open Statute", mono, neutral) {
                        match crate::statute_link::open_statute_in_browser(url) {
                            Ok(()) => {
                                action =
                                    MatterAction::Toast(format!("Opened {portal} in browser."));
                            }
                            Err(err) => action = MatterAction::Toast(err.to_string()),
                        }
                    }
                }
                AnalysisRow::ElementWithActions {
                    text,
                    tone,
                    element_id,
                    element_label,
                } => {
                    let cols = hstack(
                        r.inset(ui.px(2)),
                        ui.px(4),
                        &[Length::FILL, Length::Px(ui.px(74)), Length::Px(ui.px(76))],
                    );
                    ui.label_styled(cols[0], text, mono, color_for(*tone), Align::Left);
                    if theme::btn(ui, cols[1], "+ Prop", mono, neutral) {
                        action = MatterAction::NewPropositionForElement {
                            element_id: element_id.clone(),
                            element_label: element_label.clone(),
                        };
                    }
                    if theme::btn(ui, cols[2], "+ Issue", mono, neutral) {
                        action = MatterAction::NewIssuePrefilled(format!(
                            "Rule 29 / Proof gap: {}",
                            theme::truncate_chars(element_label, 48)
                        ));
                    }
                }
                AnalysisRow::PassageJump {
                    text,
                    tone,
                    content_id,
                    source,
                } => {
                    let cols = hstack(
                        r.inset(ui.px(2)),
                        ui.px(4),
                        &[Length::FILL, Length::Px(ui.px(68))],
                    );
                    ui.label_styled(cols[0], text, mono, color_for(*tone), Align::Left);
                    if theme::btn(ui, cols[1], "Open", mono, neutral) {
                        jump_target = Some((content_id.clone(), source.clone()));
                    }
                }
                AnalysisRow::WitnessCross {
                    entity_id,
                    name,
                    summary,
                    has_chapters,
                } => {
                    let cols = hstack(
                        r.inset(ui.px(2)),
                        ui.px(4),
                        &[
                            Length::FILL,
                            Length::Px(ui.px(122)),
                            Length::Px(ui.px(118)),
                            Length::Px(ui.px(116)),
                        ],
                    );
                    ui.desktop_label(cols[0], summary, palette::INK, Align::Left);
                    if theme::btn(ui, cols[1], "Print Cross Sheet", mono, neutral) {
                        match open_printable_impeachment_sheet_for(workspace, entity_id) {
                            Ok(path) => {
                                action = MatterAction::Toast(format!(
                                    "Opened cross sheet for {name}: {}",
                                    path.display()
                                ));
                            }
                            Err(err) => action = MatterAction::Toast(err),
                        }
                    }
                    if theme::btn(ui, cols[2], "Cross Chapters", mono, primary) {
                        action = MatterAction::OpenCrossChapters {
                            witness_entity_id: entity_id.clone(),
                            witness_name: name.clone(),
                        };
                    }
                    if *has_chapters && theme::btn(ui, cols[3], "Print Cross Plan", mono, neutral) {
                        match open_printable_cross_plan(workspace, entity_id) {
                            Ok(path) => {
                                action = MatterAction::Toast(format!(
                                    "Opened cross plan for {name}: {}",
                                    path.display()
                                ));
                            }
                            Err(err) => action = MatterAction::Toast(err),
                        }
                    }
                }
            }
        });
        if let Some((cid, src)) = jump_target {
            self.jump_to_passage(workspace, &cid, &src, "");
        }

        action
    }

    fn draw_brief_and_export_tab(
        &mut self,
        ui: &mut Ui<'_>,
        area: Rect,
        workspace: &Workspace,
    ) -> MatterAction {
        let mut action = MatterAction::None;
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();
        let primary = theme::primary_button();

        let rows = vstack(
            area,
            gap,
            &[Length::Px(ui.px(34)), Length::Px(ui.px(32)), Length::FILL],
        );
        let bar = hstack(
            rows[0],
            ui.px(8),
            &[
                Length::Px(ui.px(192)),
                Length::Px(ui.px(192)),
                Length::Px(ui.px(154)),
                Length::Px(ui.px(154)),
                Length::FILL,
            ],
        );
        if theme::btn(ui, bar[0], "Print Disclosable (HTML)", body, primary) {
            action = MatterAction::PrintHtml(ExportAudience::Disclosable);
        }
        if theme::btn(
            ui,
            bar[1],
            "Print Work File (Priv.)",
            body,
            theme::danger_button(),
        ) {
            action = MatterAction::PrintHtml(ExportAudience::WorkFile);
        }
        if theme::btn(ui, bar[2], "Save Disclosable JSON", body, neutral) {
            action = MatterAction::SaveJson(ExportAudience::Disclosable);
        }
        if theme::btn(ui, bar[3], "Save Work File JSON", body, neutral) {
            action = MatterAction::SaveJson(ExportAudience::WorkFile);
        }

        // Courtroom podium exports: Motion Timeline + Witness Cross + Proof Outline
        let court_bar = hstack(
            rows[1],
            ui.px(8),
            &[
                Length::Px(ui.px(192)),
                Length::Px(ui.px(224)),
                Length::Px(ui.px(184)),
                Length::FILL,
            ],
        );
        if theme::btn(ui, court_bar[0], "Print Motion Timeline", body, neutral) {
            match open_printable_motion_timeline(workspace) {
                Ok(path) => {
                    action =
                        MatterAction::Toast(format!("Opened motion timeline: {}", path.display()));
                }
                Err(err) => action = MatterAction::Toast(err),
            }
        }
        if theme::btn(
            ui,
            court_bar[1],
            "Print Witness Impeachment Sheet",
            body,
            neutral,
        ) {
            match open_printable_impeachment_sheet(workspace) {
                Ok(path) => {
                    action = MatterAction::Toast(format!(
                        "Opened witness impeachment sheet: {}",
                        path.display()
                    ));
                }
                Err(err) => action = MatterAction::Toast(err),
            }
        }
        if theme::btn(ui, court_bar[2], "Print Proof Outline", body, neutral) {
            match open_printable_proof_outline(workspace) {
                Ok(path) => {
                    action =
                        MatterAction::Toast(format!("Opened proof outline: {}", path.display()));
                }
                Err(err) => action = MatterAction::Toast(err),
            }
        }

        let panel = ui.flat_panel(rows[2], palette::PANEL, palette::EDGE, false);
        let mut lines = Vec::new();
        match workspace.case_digest_data(ExportAudience::WorkFile) {
            Ok(digest) => {
                lines.push(format!("Digest - {}", digest.case_name));
                for sec in &digest.sections {
                    lines.push(format!("=== {} ===", sec.title));
                    for s in &sec.sentences {
                        let locs = s
                            .locators
                            .iter()
                            .map(|l| format!("{} [{}]", l.original, l.locator))
                            .collect::<Vec<_>>()
                            .join("; ");
                        lines.push(format!("  - {} ({locs})", s.text));
                    }
                }
            }
            Err(err) => lines.push(err.to_string()),
        }
        let heights = vec![ui.px(24); lines.len()];
        ui.scroll_list(&mut self.brief_scroll, panel, &heights, |ui, i, r| {
            ui.desktop_label(r.inset(ui.px(3)), &lines[i], palette::INK, Align::Left);
        });
        action
    }
}

impl Default for MatterScreen {
    fn default() -> Self {
        Self::new()
    }
}

/// The fewest characters a sheet row is ever wrapped to.
const SHEET_WRAP_MIN: usize = 28;

/// The band colours of the page a defender keeps by hand: red for what must be
/// seen first, blue for the note to whoever covers, violet for each cause.
const BAND_FLAGS: u32 = 0xf8dcd4;
const BAND_COVERAGE: u32 = 0xdbe8f4;
const BAND_CAUSE: u32 = 0xe6e0ee;
const BAND_CAUSE_SELECTED: u32 = 0xd3c8e6;

/// One row of the sheet's left half.
enum SheetRow {
    /// A coloured section heading.
    Band(String, u32),
    /// A continuation or read-only line.
    Line(String),
    /// A labelled value that is edited in place. `None` is "not recorded".
    Field {
        label: &'static str,
        shown: String,
        current: String,
        target: SheetField,
    },
    /// One live alert, with the way to clear it.
    Alert { id: String, text: String },
    /// Where a new alert or contact is added.
    AddAlertOrContact,
    /// A contact value worth copying.
    Copyable { text: String, value: String },
    /// A cause number's heading: status, and a way to make it the open one.
    MatterHead {
        matter_id: String,
        title: String,
        status: String,
        selected: bool,
        has_evidence: bool,
    },
    /// Credit for time held, and the way to record a period or a release.
    Credit {
        matter_id: String,
        line: String,
        open_period: Option<(String, String)>,
    },
    /// A passage cited under the facts.
    Citation {
        id: String,
        line: String,
        node_kind: String,
        node_id: String,
        broken: bool,
        can_open: bool,
    },
    /// What discovery the cause holds, or the way to link a case to it.
    Discovery {
        matter_id: String,
        line: String,
        can_link: bool,
    },
    /// Issues flagged on the linked case. Privileged.
    Issues { line: String, can_flag: bool },
    /// Something owed on the cause.
    Deadline {
        id: String,
        text: String,
        satisfied: bool,
    },
    /// Where a deadline is added to a cause.
    AddDeadline(String),
}

/// What a click on a sheet row asks for.
enum SheetCommand {
    Edit(SheetField, String),
    AddAlert,
    ClearAlert(String),
    AddContact,
    Copy(String),
    OpenMatter(String),
    PickStatus(String, String, String),
    Custody(String, Option<(String, String)>),
    OpenCitation(String, String),
    RemoveCitation(String),
    LinkCase(String),
    FlagIssue,
    SatisfyDeadline(String),
    AddDeadline(String),
    OpenChecklist(String, String, bool),
    RecordJudgment(String),
}

/// Lays the sheet out as rows, top to bottom, the way the page reads.
fn sheet_rows(sheet: &ClientSheet, selected_matter: &str, wrap: usize) -> Vec<SheetRow> {
    let client = &sheet.client;
    let mut rows = Vec::new();

    rows.push(SheetRow::Band(
        format!("ATTORNEY WORK PRODUCT  |  {}", client.display_name),
        BAND_FLAGS,
    ));
    for alert in &client.alerts {
        rows.push(SheetRow::Alert {
            id: alert.id.clone(),
            text: alert.text.clone(),
        });
    }
    for field in [
        ClientField::Uncharged,
        ClientField::Location,
        ClientField::History,
    ] {
        let value = match field {
            ClientField::Uncharged => &client.uncharged,
            ClientField::Location => &client.location,
            _ => &client.history,
        };
        push_field(
            &mut rows,
            SheetField::Client(client.id.clone(), field),
            value.as_deref(),
            wrap,
        );
    }
    for contact in &client.contacts {
        rows.push(SheetRow::Copyable {
            text: format!("{}: {}", theme::pretty_enum(&contact.kind), contact.value),
            value: contact.value.clone(),
        });
    }
    rows.push(SheetRow::AddAlertOrContact);

    rows.push(SheetRow::Band(
        "DISPOSITION / COVERAGE NOTES".to_owned(),
        BAND_COVERAGE,
    ));
    push_field(
        &mut rows,
        SheetField::Coverage(client.id.clone()),
        sheet.coverage.as_ref().map(|note| note.body.as_str()),
        wrap,
    );

    for block in &sheet.matters {
        push_matter(&mut rows, block, block.matter.id == selected_matter, wrap);
    }
    rows
}

/// One cause number's block.
fn push_matter(rows: &mut Vec<SheetRow>, block: &SheetMatter, selected: bool, wrap: usize) {
    let matter = &block.matter;
    let number = matter.court_number.as_deref().unwrap_or(&matter.caption);
    let title = match matter.charge_summary.as_deref() {
        Some(charges) => format!("CASE: {number} ({charges})"),
        None => format!("CASE: {number}"),
    };
    rows.push(SheetRow::MatterHead {
        matter_id: matter.id.clone(),
        title,
        status: matter.status.clone(),
        selected,
        has_evidence: matter.evidence_case_id.is_some(),
    });
    let field = |which| SheetField::Matter(matter.id.clone(), which);
    push_field(rows, field(MatterField::Bond), matter.bond.as_deref(), wrap);
    rows.push(SheetRow::Credit {
        matter_id: matter.id.clone(),
        line: block
            .credit
            .clone()
            .unwrap_or_else(|| "no custody period recorded".to_owned()),
        open_period: matter
            .custody_periods
            .iter()
            .find(|period| period.ended_on.is_none())
            .map(|period| (period.id.clone(), period.began_on.clone())),
    });
    push_field(
        rows,
        field(MatterField::FactsSummary),
        matter.facts_summary.as_deref(),
        wrap,
    );
    for citation in &block.citations {
        rows.push(SheetRow::Citation {
            id: citation.id.clone(),
            line: citation.line(),
            node_kind: citation.node_kind.clone(),
            node_id: citation.node_id.clone(),
            broken: citation.state == SheetCitationState::Broken,
            can_open: selected,
        });
    }
    match &block.evidence {
        SheetEvidence::NotLinked => rows.push(SheetRow::Discovery {
            matter_id: matter.id.clone(),
            line: "no discovery case linked".to_owned(),
            can_link: true,
        }),
        SheetEvidence::CaseNotFound { evidence_case_id } => rows.push(SheetRow::Discovery {
            matter_id: matter.id.clone(),
            line: format!("case {evidence_case_id} is linked but not found"),
            can_link: false,
        }),
        SheetEvidence::Linked {
            discovery, issues, ..
        } => {
            let mut discovery = wrapped(&discovery.line(), wrap.saturating_sub(11));
            rows.push(SheetRow::Discovery {
                matter_id: matter.id.clone(),
                line: first_line(&mut discovery),
                can_link: false,
            });
            rows.extend(discovery.into_iter().map(SheetRow::Line));

            let titles: Vec<&str> = issues.iter().map(|issue| issue.title.as_str()).collect();
            let flagged = if titles.is_empty() {
                "none flagged".to_owned()
            } else {
                titles.join("; ")
            };
            let mut flagged = wrapped(&flagged, wrap.saturating_sub(18));
            rows.push(SheetRow::Issues {
                line: first_line(&mut flagged),
                // An issue is written on the open case, so it is flagged from
                // the cause that is open.
                can_flag: selected,
            });
            rows.extend(flagged.into_iter().map(SheetRow::Line));
        }
    }
    if matter.offer_summary.is_some() || matter.offer_state != "none" {
        push_field(
            rows,
            field(MatterField::OfferSummary),
            matter.offer_summary.as_deref(),
            wrap,
        );
    }
    push_field(
        rows,
        field(MatterField::Disposition),
        matter.disposition.as_deref(),
        wrap,
    );
    if matter.disposition.is_some() || matter.disposed_on.is_some() {
        push_field(
            rows,
            field(MatterField::DisposedOn),
            matter.disposed_on.as_deref(),
            wrap,
        );
    }
    if let Some(judgment) = &matter.current_judgment {
        rows.push(SheetRow::Line(format!(
            "Judgment v{} ({}) — {}",
            judgment.version,
            judgment.entered_on,
            judgment.summary.as_deref().unwrap_or("Recorded")
        )));
        if let Some(granted) = judgment.credit_granted_days {
            let delta = match matter.credit_comparison.delta_days {
                Some(0) => " (matches recorded periods)".to_owned(),
                Some(d) if d < 0 => format!(
                    " (DISCREPANCY: {}d short of {}d actual)",
                    d.abs(),
                    matter.credit_comparison.actual_days_recorded.unwrap_or(0)
                ),
                Some(d) => format!(" (+{d}d vs actual)"),
                None => String::new(),
            };
            rows.push(SheetRow::Line(format!(
                "Credit on judgment: {granted}d{delta}"
            )));
        }
        if judgment.appeal_rights_advised_on.is_some() || judgment.appeal_client_election.is_some()
        {
            rows.push(SheetRow::Line(format!(
                "Appeal advice: {} | {}",
                judgment.appeal_rights_advised_on.as_deref().unwrap_or("—"),
                judgment
                    .appeal_client_election
                    .as_deref()
                    .map_or_else(|| "Unrecorded".to_owned(), theme::pretty_enum)
            )));
        }
        for count in &judgment.counts {
            rows.push(SheetRow::Line(format!(
                "  Ct {}: {} — {}",
                count.count_ordinal,
                count.count_label,
                theme::pretty_enum(&count.manner)
            )));
        }
    }
    for deadline in &matter.deadlines {
        rows.push(SheetRow::Deadline {
            id: deadline.id.clone(),
            text: format!("Due {} | {}", deadline.due_date, deadline.description),
            satisfied: deadline.satisfied,
        });
    }
    rows.push(SheetRow::AddDeadline(matter.id.clone()));
    for setting in &matter.settings {
        let outcome = setting
            .outcome
            .as_deref()
            .map_or(String::new(), |outcome| format!(" - {outcome}"));
        rows.push(SheetRow::Line(format!(
            "{} {} | {}{outcome}",
            setting.date,
            setting.time.as_deref().unwrap_or(""),
            theme::pretty_enum(&setting.appearance_type)
        )));
    }
}

/// A field row, and as many continuation lines as its prose needs.
///
/// A field nobody has written shows as not recorded rather than as blank: the
/// absence is information, and it is still one click to fill in.
fn push_field(rows: &mut Vec<SheetRow>, target: SheetField, value: Option<&str>, wrap: usize) {
    // The band above the coverage note already names it.
    let label = if matches!(target, SheetField::Coverage(_)) {
        "Note"
    } else {
        target.label()
    };
    let mut lines = wrapped(value.unwrap_or(""), wrap.saturating_sub(label.len() + 2));
    let first = if lines.is_empty() {
        "not recorded".to_owned()
    } else {
        lines.remove(0)
    };
    rows.push(SheetRow::Field {
        label,
        shown: first,
        current: value.unwrap_or("").to_owned(),
        target,
    });
    // The remainder wraps at the full width; rejoin and re-wrap so the first
    // line's narrower measure does not ragged the rest.
    let rest = lines.join(" ");
    rows.extend(wrapped(&rest, wrap + 8).into_iter().map(SheetRow::Line));
}

/// Takes the first of some wrapped lines, leaving the continuation behind.
fn first_line(lines: &mut Vec<String>) -> String {
    if lines.is_empty() {
        String::new()
    } else {
        lines.remove(0)
    }
}

/// Breaks prose into lines of at most `width` characters, at word boundaries.
fn wrapped(text: &str, width: usize) -> Vec<String> {
    let width = width.max(12);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let needed = line.chars().count() + usize::from(!line.is_empty()) + word.chars().count();
        if needed > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Paints one sheet row and reports what was clicked on it, if anything.
fn draw_sheet_row(ui: &mut Ui<'_>, r: Rect, row: &SheetRow, wrap: usize) -> Option<SheetCommand> {
    let small = ui.px(58);
    let gap = ui.px(6);
    match row {
        SheetRow::Band(title, fill) => {
            let band = ui.flat_panel(r.inset(ui.px(1)), *fill, palette::EDGE, false);
            ui.desktop_label(band, title, palette::INK, Align::Left);
            None
        }
        SheetRow::Line(text) => {
            ui.desktop_label(r, text, palette::MUTED, Align::Left);
            None
        }
        SheetRow::Field {
            label,
            shown,
            current,
            target,
        } => {
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(small)]);
            let colour = if current.is_empty() {
                palette::MUTED
            } else {
                palette::INK
            };
            ui.desktop_label(cols[0], &format!("{label}: {shown}"), colour, Align::Left);
            ui.button(cols[1], "Edit")
                .then(|| SheetCommand::Edit(target.clone(), current.clone()))
        }
        SheetRow::Alert { id, text } => {
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(small)]);
            theme::status_badge(ui, cols[0], text, BadgeTone::Danger);
            ui.button(cols[1], "Clear")
                .then(|| SheetCommand::ClearAlert(id.clone()))
        }
        SheetRow::AddAlertOrContact => {
            let cols = hstack(r, gap, &[Length::Flex(1.0), Length::Flex(1.0)]);
            if ui.button(cols[0], "+ Alert") {
                return Some(SheetCommand::AddAlert);
            }
            ui.button(cols[1], "+ Contact")
                .then_some(SheetCommand::AddContact)
        }
        SheetRow::Copyable { text, value } => {
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(small)]);
            ui.desktop_label(cols[0], text, palette::INK, Align::Left);
            ui.button(cols[1], "Copy")
                .then(|| SheetCommand::Copy(value.clone()))
        }
        SheetRow::MatterHead {
            matter_id,
            title,
            status,
            selected,
            has_evidence,
        } => {
            let fill = if *selected {
                BAND_CAUSE_SELECTED
            } else {
                BAND_CAUSE
            };
            let band = ui.flat_panel(r.inset(ui.px(1)), fill, palette::EDGE, false);
            let cols = hstack(
                band,
                gap,
                &[
                    Length::FILL,
                    Length::Px(ui.px(78)),
                    Length::Px(ui.px(74)),
                    Length::Px(ui.px(124)),
                    Length::Px(ui.px(60)),
                ],
            );
            ui.desktop_label(
                cols[0],
                &theme::truncate_chars(title, wrap.saturating_sub(32)),
                palette::INK,
                Align::Left,
            );
            if ui.button(cols[1], "Checklists") {
                return Some(SheetCommand::OpenChecklist(
                    matter_id.clone(),
                    title.clone(),
                    *has_evidence,
                ));
            }
            if ui.button(cols[2], "Judgment") {
                return Some(SheetCommand::RecordJudgment(matter_id.clone()));
            }
            if ui.button(cols[3], &format!("Status: {} v", theme::pretty_enum(status))) {
                return Some(SheetCommand::PickStatus(
                    matter_id.clone(),
                    title.clone(),
                    status.clone(),
                ));
            }
            if *selected {
                theme::status_badge(ui, cols[4], "Current", BadgeTone::Ok);
                return None;
            }
            ui.button(cols[4], "Switch")
                .then(|| SheetCommand::OpenMatter(matter_id.clone()))
        }
        SheetRow::Credit {
            matter_id,
            line,
            open_period,
        } => {
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(ui.px(84))]);
            ui.desktop_label(
                cols[0],
                &format!("Credit: {line}"),
                palette::INK,
                Align::Left,
            );
            let caption = if open_period.is_some() {
                "Released"
            } else {
                "+ Period"
            };
            ui.button(cols[1], caption)
                .then(|| SheetCommand::Custody(matter_id.clone(), open_period.clone()))
        }
        SheetRow::Citation {
            id,
            line,
            node_kind,
            node_id,
            broken,
            can_open,
        } => {
            let cols = hstack(
                r,
                gap,
                &[Length::FILL, Length::Px(small), Length::Px(ui.px(30))],
            );
            let colour = if *broken {
                palette::DANGER_TEXT
            } else {
                palette::ACCENT
            };
            ui.desktop_label(
                cols[0],
                &format!(
                    "Cited: {}",
                    theme::truncate_chars(line, wrap.saturating_sub(12))
                ),
                colour,
                Align::Left,
            );
            if !*broken && *can_open && ui.button(cols[1], "Open") {
                return Some(SheetCommand::OpenCitation(
                    node_kind.clone(),
                    node_id.clone(),
                ));
            }
            ui.button(cols[2], "x")
                .then(|| SheetCommand::RemoveCitation(id.clone()))
        }
        SheetRow::Discovery {
            matter_id,
            line,
            can_link,
        } => {
            if !*can_link {
                ui.desktop_label(
                    r,
                    &format!("Discovery: {}", theme::truncate_chars(line, wrap)),
                    palette::INK,
                    Align::Left,
                );
                return None;
            }
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(ui.px(84))]);
            ui.desktop_label(
                cols[0],
                &format!("Discovery: {line}"),
                palette::MUTED,
                Align::Left,
            );
            ui.button(cols[1], "Link Case")
                .then(|| SheetCommand::LinkCase(matter_id.clone()))
        }
        SheetRow::Issues { line, can_flag } => {
            if !*can_flag {
                ui.desktop_label(
                    r,
                    &format!("Issues: {}", theme::truncate_chars(line, wrap)),
                    palette::INK,
                    Align::Left,
                );
                return None;
            }
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(ui.px(84))]);
            ui.desktop_label(
                cols[0],
                &format!(
                    "Issues: {}",
                    theme::truncate_chars(line, wrap.saturating_sub(10))
                ),
                palette::INK,
                Align::Left,
            );
            ui.button(cols[1], "+ Flag")
                .then_some(SheetCommand::FlagIssue)
        }
        SheetRow::Deadline {
            id,
            text,
            satisfied,
        } => {
            let cols = hstack(r, gap, &[Length::FILL, Length::Px(small)]);
            let colour = if *satisfied {
                palette::OK_TEXT
            } else {
                palette::INK
            };
            ui.desktop_label(
                cols[0],
                &theme::truncate_chars(text, 50),
                colour,
                Align::Left,
            );
            if *satisfied {
                theme::status_badge(ui, cols[1], "Done", BadgeTone::Ok);
                return None;
            }
            ui.button(cols[1], "Done")
                .then(|| SheetCommand::SatisfyDeadline(id.clone()))
        }
        SheetRow::AddDeadline(matter_id) => {
            let cols = hstack(r, gap, &[Length::Px(ui.px(120)), Length::FILL]);
            ui.button(cols[0], "+ Deadline")
                .then(|| SheetCommand::AddDeadline(matter_id.clone()))
        }
    }
}

/// Writes the client's sheet to a temporary file and opens it for printing.
///
/// The page is work product and is written beside the privileged work-file
/// export, in the same place and for the same reason: so it can be printed.
pub fn open_printable_sheet(workspace: &Workspace, client_id: &str) -> Result<PathBuf, String> {
    let html = workspace
        .client_sheet_html(client_id)
        .map_err(|err| err.to_string())?;
    let path = crate::temp_export::write_private_temp_html(&workspace.data_dir(), &html)
        .map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Writes an HTML export to a temporary file and opens it in the system browser
/// for immediate printing or Save-as-PDF.
pub fn open_printable_html(
    workspace: &Workspace,
    audience: ExportAudience,
) -> Result<PathBuf, String> {
    let html = workspace
        .export_html(audience)
        .map_err(|err| err.to_string())?;
    let path = crate::temp_export::write_private_temp_html(&workspace.data_dir(), &html)
        .map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Writes the multi-lane Suppression / Motion Timeline HTML export and opens it for printing.
pub fn open_printable_motion_timeline(workspace: &Workspace) -> Result<PathBuf, String> {
    let html = workspace
        .motion_timeline_html(
            &[
                crate::TimelineLane::Recorded,
                crate::TimelineLane::PoliceNarrative,
                crate::TimelineLane::WitnessAccount,
                crate::TimelineLane::ClientAccount,
            ],
            ExportAudience::Disclosable,
        )
        .map_err(|err| err.to_string())?;
    let path = crate::temp_export::write_private_temp_html(&workspace.data_dir(), &html)
        .map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Writes the Witness Cross / Impeachment Sheet HTML export for the first witness
/// entity in the active case and opens it for printing.
pub fn open_printable_impeachment_sheet(workspace: &Workspace) -> Result<PathBuf, String> {
    let people = workspace
        .case_person_entities()
        .map_err(|err| err.to_string())?;
    let (entity_id, _) = people
        .first()
        .ok_or_else(|| "No person entities recorded in this case yet.".to_owned())?;
    open_printable_impeachment_sheet_for(workspace, entity_id)
}

/// Writes the Witness Cross / Impeachment Sheet HTML export for one specific
/// witness entity and opens it for printing.
pub fn open_printable_impeachment_sheet_for(
    workspace: &Workspace,
    entity_id: &str,
) -> Result<PathBuf, String> {
    let html = workspace
        .witness_impeachment_html(entity_id, ExportAudience::WorkFile)
        .map_err(|err| err.to_string())?;
    let path = crate::temp_export::write_private_temp_html(&workspace.data_dir(), &html)
        .map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Writes the privileged Pozner & Dodd § 10.08 Cross-Examination Plan HTML for
/// one witness and opens it for printing.
pub fn open_printable_cross_plan(
    workspace: &Workspace,
    witness_entity_id: &str,
) -> Result<PathBuf, String> {
    let html = workspace
        .export_cross_plan_html(witness_entity_id)
        .map_err(|err| err.to_string())?;
    let path = crate::temp_export::write_private_temp_html(&workspace.data_dir(), &html)
        .map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Writes the plain-language courtroom Proof Outline HTML and opens it for printing.
pub fn open_printable_proof_outline(workspace: &Workspace) -> Result<PathBuf, String> {
    let html = workspace
        .export_proof_outline_html(ExportAudience::WorkFile)
        .map_err(|err| err.to_string())?;
    let path = crate::temp_export::write_private_temp_html(&workspace.data_dir(), &html)
        .map_err(|err| err.to_string())?;
    theme::open_external(&path).map_err(|err| err.to_string())?;
    Ok(path)
}

/// Draws the three-line index-coverage summary in green/amber/red tones.
fn draw_index_coverage(
    ui: &mut Ui<'_>,
    area: Rect,
    coverage: Option<&crate::IndexCoverage>,
) {
    let rows = vstack(
        area,
        ui.px(2),
        &[
            Length::Px(ui.px(14)),
            Length::Px(ui.px(14)),
            Length::Px(ui.px(14)),
        ],
    );
    let Some(coverage) = coverage else {
        ui.desktop_label(
            rows[0],
            "Index coverage unavailable",
            palette::MUTED,
            Align::Left,
        );
        return;
    };
    ui.desktop_label(
        rows[0],
        &format!("{} files indexed", coverage.indexed_sources),
        0x166534,
        Align::Left,
    );
    ui.desktop_label(
        rows[1],
        &format!("{} incomplete", coverage.incomplete_sources),
        0x92400e,
        Align::Left,
    );
    ui.desktop_label(
        rows[2],
        &format!("{} failed", coverage.failed_sources),
        0x991b1b,
        Align::Left,
    );
}

/// Draws a FTS excerpt across up to `area`'s lines, centred on the first
/// `[matched]` term and tinting every bracketed span.
///
/// The excerpt is never truncated from the start of the stored text: the
/// visible window is chosen around the first match so the reason the row
/// matched is always on screen.
fn draw_excerpt(ui: &mut Ui<'_>, area: Rect, excerpt: &str, style: TextStyle) {
    if area.w <= 0 || area.h <= 0 {
        return;
    }
    // Parse the `[matched]` markers into characters carrying a match flag.
    let mut chars: Vec<(char, bool)> = Vec::new();
    let mut matched = false;
    for ch in excerpt.chars() {
        match ch {
            '[' => matched = true,
            ']' => matched = false,
            '\n' | '\r' => {
                if chars.last().is_some_and(|(c, _)| *c != ' ') {
                    chars.push((' ', matched));
                }
            }
            _ => chars.push((ch, matched)),
        }
    }
    if chars.is_empty() {
        return;
    }

    let char_w = ui.px(6).max(4);
    let capacity = (area.w / char_w).max(8) as usize;
    let line_h = ui.px(14);
    let lines = (area.h / line_h).max(1) as usize;
    let total = chars.len();
    let window = capacity * lines;
    let first_match = chars.iter().position(|(_, m)| *m).unwrap_or(0);
    let start = if total <= window {
        0
    } else {
        first_match
            .saturating_sub(window / 3)
            .min(total - window)
    };

    for line in 0..lines {
        let from = start + line * capacity;
        if from >= total {
            break;
        }
        let to = (from + capacity).min(total);
        let y = area.y + line_h * line as i32;
        // Group runs of equal match state.
        let mut runs: Vec<(usize, usize, bool)> = Vec::new();
        let mut i = from;
        while i < to {
            let is_match = chars[i].1;
            let mut j = i;
            while j < to && chars[j].1 == is_match {
                j += 1;
            }
            runs.push((i, j, is_match));
            i = j;
        }
        // Tints first, then text, so a later run never covers earlier glyphs.
        for (a, b, is_match) in &runs {
            if *is_match {
                let x = area.x + (*a - from) as i32 * char_w;
                let w = (*b - *a) as i32 * char_w;
                ui.painter.fill_rect(Rect::new(x, y, w, line_h), 0xfde68a);
            }
        }
        for (a, b, is_match) in runs {
            let text: String = chars[a..b].iter().map(|(c, _)| *c).collect();
            let x = area.x + (a - from) as i32 * char_w;
            let rect = Rect::new(x, y, (area.right() - x).max(char_w), line_h);
            ui.label_styled(
                rect,
                &text,
                style,
                if is_match {
                    palette::INK
                } else {
                    palette::MUTED
                },
                Align::Left,
            );
        }
    }
}

/// Cycles a disclosure restriction least -> most -> least restrictive.
fn next_disclosure(current: DisclosureRestriction) -> DisclosureRestriction {
    let position = DisclosureRestriction::ALL
        .iter()
        .position(|candidate| *candidate == current)
        .unwrap_or(0);
    DisclosureRestriction::ALL[(position + 1) % DisclosureRestriction::ALL.len()]
}

/// Decodes a retained keyframe JPEG/PNG into a `PreparedImage` scaled to fit
/// within `max_w x max_h` for inline rendering inside the video preview panel.
fn load_still_preview(path: &std::path::Path, max_w: u32, max_h: u32) -> Option<PreparedImage> {
    let decoded = image::open(path).ok()?.to_rgb8();
    let width = decoded.width();
    let height = decoded.height();
    if width == 0 || height == 0 {
        return None;
    }
    let raw = decoded.as_raw();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for chunk in raw.as_chunks::<3>().0 {
        let pixel = 0xff00_0000
            | (u32::from(chunk[0]) << 16)
            | (u32::from(chunk[1]) << 8)
            | u32::from(chunk[2]);
        pixels.push(pixel);
    }
    let bitmap = Bitmap {
        width,
        height,
        pixels,
    };
    Some(PreparedImage::from_bitmap(
        &bitmap,
        max_w.max(1),
        max_h.max(1),
        Fit::Contain,
        0.0,
    ))
}
