//! Cross-platform `liminalkit` + `exprim` + `rodio` desktop workspace.
//!
//! Built behind `--features gui-liminal` (`gideon-desktop`).
//!
//! - Zero `WebView` / browser memory overhead; 0% CPU when idle.
//! - Batched multi-file/folder OS drag-and-drop matching `lege-process`
//!   (`on_file_drop` buffers a burst of drops and flushes as one batch on the
//!   next frame).
//! - Non-blocking native file/folder dialogs via vendored `rfd` on a worker
//!   thread waking the window through [`Waker`].
//! - Embedded `exprim` pure-CPU PDF viewer with locator highlight boxes and
//!   embedded `rodio` (Symphonia) audio player with millisecond seeking.

#![allow(
    clippy::unreadable_literal,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

pub mod audio_player;
pub mod court;
pub mod dialogs;
pub mod matter;
pub mod pdf_viewer;
pub mod search_bar;
pub mod sweep;
pub mod theme;
pub mod video_player;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use desktop_common::lock::InactivityLock;
use desktop_common::pdf_folder_search::{PdfFolderSearchAction, PdfFolderSearchPane};
use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::ui::Menu;
use liminalkit::windowing::{Waker, WindowConfig, WindowIcon};
use office_core::{CaseDocumentCategory, DocumentStorageMode, NoteScope};

use crate::gui::Workspace;
use crate::{DemoFixture, ExportAudience, HardwareStatus, IntakeCoordinator};

use court::{CourtAction, CourtScreen};
use dialogs::{ModalAction, ModalHost};
use matter::{MatterAction, MatterScreen};
use search_bar::{OpenCaseContext, SearchBar, SearchBarAction};
use sweep::{SweepAction, SweepView};
use theme::{DesktopLabels as _, MONO_FONT, UI_FONT, palette};

/// Operating mode of the `liminalkit` desktop shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopMode {
    /// Unified Case Management + Evidence Intake (`gideon-desktop`).
    Unified,
    /// Standalone Discovery Companion / Evidence Intake (`gideon-intake`),
    /// never opening or creating `office.sqlite` and with zero interop with `gideon-office`.
    IntakeOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopScreen {
    Today,
    Cases,
    Deadlines,
    PdfSearch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolsCommand {
    NewClient,
    NewMatter,
    NewSetting,
    SwitchUser,
    AddDiscoveryFiles,
    AddDiscoveryFolder,
    ReferenceBinder,
    MentionTriage,
    ImportChargePack,
    HardwareSetup,
    IntakeQueue,
    ToggleCoordinator,
    CycleConcurrency,
    BackupWorkspace,
    RestoreWorkspace,
    SeedDemo,
}

#[derive(Debug, Clone)]
enum PickerRequest {
    DiscoveryFiles,
    DiscoveryFolder,
    CaseDocumentFile {
        matter_id: String,
        category: CaseDocumentCategory,
    },
    PdfSearchFolder,
    ReferenceBinderFolder,
    ChargePackJson,
    SaveJson(ExportAudience),
    BackupArchive,
    RestoreArchive,
    RestoreDestination(PathBuf),
}

enum PickerResult {
    DiscoveryPaths(Vec<PathBuf>),
    CaseDocumentFile {
        matter_id: String,
        category: CaseDocumentCategory,
        path: PathBuf,
    },
    PdfSearchFolder(PathBuf),
    ReferenceBinderFolder(PathBuf),
    ChargePackJson(PathBuf),
    SaveJsonPath(ExportAudience, PathBuf),
    BackupArchivePath(PathBuf),
    RestoreArchivePath(PathBuf),
    RestoreDestination { archive: PathBuf, folder: PathBuf },
}

enum OcrCompileEvent {
    Log(String),
    Finished(std::result::Result<String, String>),
}

struct GideonDesktop {
    mode: DesktopMode,
    workspace: Workspace,
    coordinator: Option<IntakeCoordinator>,
    hardware: HardwareStatus,
    ocr_compile_running: bool,
    ocr_compile_logs: Vec<String>,
    ocr_rx: Option<Receiver<OcrCompileEvent>>,
    active_screen: TopScreen,
    lock: InactivityLock,
    court: CourtScreen,
    matter: MatterScreen,
    pdf_folder_search: PdfFolderSearchPane,
    sweep: SweepView,
    search_bar: SearchBar,
    modals: ModalHost,
    tools_menu: Menu,
    deadlines_scroll: ScrollState,
    /// Multi-file/folder drops buffered between frames (exact `lege-process` pattern).
    dropped: Vec<PathBuf>,
    picker_tx: Sender<PickerRequest>,
    picker_rx: Receiver<PickerResult>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
    toast: String,
    last_title: String,
}

impl Drop for GideonDesktop {
    fn drop(&mut self) {
        if let Some(coordinator) = &self.coordinator {
            coordinator.shutdown();
        }
    }
}

impl GideonDesktop {
    fn new(database: &Path, mode: DesktopMode) -> Self {
        let mut workspace = match mode {
            DesktopMode::Unified => Workspace::open(database),
            DesktopMode::IntakeOnly => Workspace::open_evidence_only(database),
        }
        .or_else(|_| Workspace::in_memory())
        .expect("open workspace");
        if mode == DesktopMode::Unified {
            let _ = workspace.auto_select_single_user();
            let _ = workspace.refresh_court();
        }
        let coordinator = workspace
            .database()
            .and_then(|path| IntakeCoordinator::start(path).ok());
        let hardware = workspace.hardware_status();

        let (picker_tx, worker_rx) = mpsc::channel::<PickerRequest>();
        let (worker_tx, picker_rx) = mpsc::channel::<PickerResult>();
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let worker_waker = Arc::clone(&waker_slot);

        let _ = std::thread::Builder::new()
            .name("evidence-file-dialog".to_owned())
            .spawn(move || file_dialog_worker(&worker_rx, &worker_tx, &worker_waker));

        let court = CourtScreen::new(&workspace);
        let mut modals = ModalHost::new();
        if mode == DesktopMode::Unified
            && workspace.acting_user().is_none()
            && workspace.office_users().unwrap_or_default().is_empty()
        {
            modals.open_first_run_welcome(&workspace);
        }
        let mut matter = MatterScreen::new();
        matter.set_intake_only(mode == DesktopMode::IntakeOnly);
        let active_screen = if mode == DesktopMode::IntakeOnly {
            TopScreen::Cases
        } else {
            TopScreen::Today
        };
        let initial_toast = if mode == DesktopMode::IntakeOnly {
            "Gideon Evidence Intake — Discovery Companion (video, audio & document processing)."
                .to_owned()
        } else {
            String::new()
        };

        Self {
            mode,
            workspace,
            coordinator,
            hardware,
            ocr_compile_running: false,
            ocr_compile_logs: Vec::new(),
            ocr_rx: None,
            active_screen,
            lock: InactivityLock::new(),
            court,
            matter,
            pdf_folder_search: PdfFolderSearchPane::new(),
            sweep: SweepView::new(),
            search_bar: SearchBar::new(),
            modals,
            tools_menu: Menu::new(),
            deadlines_scroll: ScrollState::default(),
            dropped: Vec::new(),
            picker_tx,
            picker_rx,
            waker_slot,
            toast: initial_toast,
            last_title: String::new(),
        }
    }

    fn poll_ocr_compile(&mut self) {
        let mut finished = None;
        if let Some(rx) = &self.ocr_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    OcrCompileEvent::Log(line) => {
                        self.ocr_compile_logs.push(line);
                        if self.ocr_compile_logs.len() > 250 {
                            let overflow = self.ocr_compile_logs.len() - 250;
                            self.ocr_compile_logs.drain(0..overflow);
                        }
                    }
                    OcrCompileEvent::Finished(result) => {
                        finished = Some(result);
                    }
                }
            }
        }
        if let Some(result) = finished {
            self.ocr_compile_running = false;
            self.ocr_rx = None;
            self.hardware = self.workspace.hardware_status();
            match result {
                Ok(msg) => self.toast = msg,
                Err(err) => self.toast = format!("GPU OCR setup failed: {err}"),
            }
        }
        self.modals.sync_hardware_setup(
            &self.hardware,
            self.ocr_compile_running,
            &self.ocr_compile_logs,
        );
    }

    fn start_ocr_compile(&mut self) {
        if self.ocr_compile_running {
            return;
        }
        self.ocr_compile_running = true;
        self.ocr_compile_logs.clear();
        self.ocr_compile_logs
            .push("Starting TensorRT OCR engine compilation...".to_owned());
        let install_root = self.hardware.install_root.clone();
        let data_dir = self.workspace.data_dir();
        let (tx, rx) = mpsc::channel::<OcrCompileEvent>();
        self.ocr_rx = Some(rx);
        let waker_slot = Arc::clone(&self.waker_slot);
        let wake = move || {
            if let Ok(slot) = waker_slot.lock()
                && let Some(waker) = slot.as_ref()
            {
                waker.wake();
            }
        };
        let _ = std::thread::Builder::new()
            .name("gideon-ocr-doctor".to_owned())
            .spawn(move || {
                let outcome = crate::run_ocr_doctor(&install_root, &data_dir, |line| {
                    let _ = tx.send(OcrCompileEvent::Log(line.to_owned()));
                    wake();
                });
                let message = outcome.map(|record| {
                    format!(
                        "GPU OCR ready on {} (driver {}).",
                        record.gpu_name, record.driver_version
                    )
                });
                let _ = tx.send(OcrCompileEvent::Finished(message));
                wake();
            });
    }

    /// Processes a multi-file/folder drop as one batch (`lege-process` pattern).
    fn check_dropped(&mut self) {
        if self.dropped.is_empty() {
            return;
        }
        let paths = std::mem::take(&mut self.dropped);
        self.handle_incoming_discovery_paths(&paths);
    }

    fn poll_file_dialogs(&mut self) {
        while let Ok(res) = self.picker_rx.try_recv() {
            match res {
                PickerResult::DiscoveryPaths(paths) if !paths.is_empty() => {
                    self.handle_incoming_discovery_paths(&paths);
                }
                PickerResult::CaseDocumentFile {
                    matter_id,
                    category,
                    path,
                } => {
                    if self.require_user_or_prompt() {
                        match self.workspace.attach_case_document(
                            &matter_id,
                            &path,
                            None,
                            category,
                            true,
                            DocumentStorageMode::Copy,
                            None,
                        ) {
                            Ok(doc) => {
                                self.matter.after_case_document_attached(&self.workspace, &doc);
                                self.toast = format!(
                                    "Attached `{}` (privileged, SHA-256 verified).",
                                    doc.title
                                );
                            }
                            Err(err) => self.toast = err.to_string(),
                        }
                    }
                }
                PickerResult::PdfSearchFolder(folder) => {
                    self.pdf_folder_search.set_folder(folder);
                }
                PickerResult::SaveJsonPath(audience, path) => {
                    match self.workspace.save_export(&path, audience) {
                        Ok(()) => {
                            self.toast =
                                format!("Saved canonical JSON export to {}", path.display());
                        }
                        Err(err) => self.toast = err.to_string(),
                    }
                }
                PickerResult::ReferenceBinderFolder(folder) => {
                    match self
                        .workspace
                        .set_reference_binder_dir(Some(folder.clone()))
                    {
                        Ok(()) => {
                            self.modals.refresh_reference_binder(&self.workspace);
                            self.toast =
                                format!("Pinned local Reference Binder: {}", folder.display());
                        }
                        Err(err) => self.toast = err.to_string(),
                    }
                }
                PickerResult::ChargePackJson(path) => {
                    if self.require_user_or_prompt() {
                        match std::fs::read_to_string(&path)
                            .map_err(|e| e.to_string())
                            .and_then(|raw| {
                                serde_json::from_str::<office_core::ChargeTemplatePack>(&raw)
                                    .map_err(|e| e.to_string())
                            })
                            .and_then(|pack| {
                                self.workspace
                                    .import_charge_template_pack(&pack)
                                    .map(|n| (n, pack.pack_name))
                                    .map_err(|e| e.to_string())
                            }) {
                            Ok((n, name)) => {
                                self.toast =
                                    format!("Imported {n} charge template(s) from '{name}'.");
                            }
                            Err(err) => {
                                self.toast = format!("Charge pack import failed: {err}");
                            }
                        }
                    }
                }
                PickerResult::BackupArchivePath(path) => {
                    match self.workspace.create_backup_archive(
                        &path,
                        &crate::backup::BackupOptions::default(),
                    ) {
                        Ok(manifest) => {
                            self.toast = format!(
                                "Backup written to {} ({} original(s), {} artifact(s)).",
                                path.display(),
                                manifest.managed_originals.len(),
                                manifest.artifacts.len()
                            );
                        }
                        Err(err) => self.toast = format!("Backup failed: {err}"),
                    }
                }
                PickerResult::RestoreArchivePath(archive) => {
                    let _ = self
                        .picker_tx
                        .send(PickerRequest::RestoreDestination(archive));
                }
                PickerResult::RestoreDestination { archive, folder } => {
                    self.restore_workspace_archive(&archive, &folder);
                }
                PickerResult::DiscoveryPaths(_) => {}
            }
        }
    }

    /// Restores an archive into a brand-new location.
    ///
    /// The destination is deliberately strict: it must be an empty directory
    /// (or not exist yet) and its vault must be empty as well. The backend
    /// tracks what it extracts and removes it on failure; allowing a populated
    /// destination would let that cleanup delete files Gideon did not create.
    /// It also must not overlap the workspace or vault currently open in this
    /// process, so a restore can never disturb live work.
    fn restore_workspace_archive(&mut self, archive: &Path, folder: &Path) {
        let current_data_dir = self.workspace.database().and_then(|path| {
            path.parent().map(|parent| {
                if parent.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    parent.to_path_buf()
                }
            })
        });
        let active_vault = crate::storage_vault::default_vault_root();
        let vault = folder.join("gideon-files");
        if let Err(message) = check_restore_destination(
            folder,
            &vault,
            current_data_dir.as_deref(),
            &active_vault,
        ) {
            self.toast = format!("Restore refused: {message}");
            return;
        }
        match self
            .workspace
            .restore_backup_archive(archive, folder, &vault)
        {
            Ok(report) => {
                self.toast = format!(
                    "Restored {} ({} original(s), {} relinked). Open {} to use it.",
                    report.restored_evidence_db.display(),
                    report.restored_originals_count,
                    report.relinked_managed_locations,
                    folder.display()
                );
            }
            Err(err) => self.toast = format!("Restore failed: {err}"),
        }
    }

    fn handle_incoming_discovery_paths(&mut self, paths: &[PathBuf]) {
        let today = theme::today_date();
        match crate::scan_discovery_paths(paths, &today) {
            Ok(plan) if plan.files.is_empty() => {
                self.toast = format!(
                    "No supported PDF, audio, or video files found ({} skipped).",
                    plan.skipped.len()
                );
            }
            Ok(plan) => {
                if !self.modals.append_import_plan(plan.clone()) {
                    self.modals.open_import_media(&self.workspace, Some(plan));
                }
            }
            Err(err) => self.toast = err.to_string(),
        }
    }

    fn require_user_or_prompt(&mut self) -> bool {
        if self.workspace.acting_user().is_some() {
            return true;
        }
        self.modals.open_switch_user(&self.workspace);
        "Set your name first.".clone_into(&mut self.toast);
        false
    }

    fn current_open_case_context(&self) -> Option<OpenCaseContext> {
        if self.sweep.is_active() || self.active_screen == TopScreen::Cases {
            if let Some(ctx) = self.matter.open_case_context(&self.workspace) {
                return Some(ctx);
            }
            if self.sweep.is_active()
                && let Some((cid, name)) = self.workspace.active_case()
            {
                return Some(OpenCaseContext {
                    matter_id: None,
                    case_id: Some(cid.clone()),
                    label: name.clone(),
                });
            }
        }
        None
    }

    fn run_tools_command(&mut self, cmd: ToolsCommand) {
        self.search_bar.close();
        match cmd {
            ToolsCommand::NewClient => {
                if self.require_user_or_prompt() {
                    self.modals.open_new_client();
                }
            }
            ToolsCommand::NewMatter => {
                if self.require_user_or_prompt() {
                    self.modals.open_new_matter(&self.workspace);
                }
            }
            ToolsCommand::NewSetting => {
                if self.require_user_or_prompt() {
                    self.modals.open_new_setting(&self.workspace);
                }
            }
            ToolsCommand::SwitchUser => {
                self.modals.open_switch_user(&self.workspace);
            }
            ToolsCommand::AddDiscoveryFiles => {
                let _ = self.picker_tx.send(PickerRequest::DiscoveryFiles);
            }
            ToolsCommand::AddDiscoveryFolder => {
                let _ = self.picker_tx.send(PickerRequest::DiscoveryFolder);
            }
            ToolsCommand::ReferenceBinder => {
                let waker = self.waker_slot.lock().ok().and_then(|s| s.clone());
                self.modals.open_reference_binder(&self.workspace, waker);
            }
            ToolsCommand::MentionTriage => {
                self.modals.open_mention_triage();
            }
            ToolsCommand::ImportChargePack => {
                if self.require_user_or_prompt() {
                    let _ = self.picker_tx.send(PickerRequest::ChargePackJson);
                }
            }
            ToolsCommand::HardwareSetup => {
                if !self.ocr_compile_running {
                    self.hardware = self.workspace.hardware_status();
                }
                self.modals.open_hardware_setup(
                    self.hardware.clone(),
                    self.ocr_compile_running,
                    self.ocr_compile_logs.clone(),
                );
            }
            ToolsCommand::IntakeQueue => {
                self.modals.open_intake_queue(&self.workspace);
            }
            ToolsCommand::ToggleCoordinator => {
                if let Some(coordinator) = &self.coordinator {
                    if coordinator.is_paused() {
                        coordinator.resume();
                        "Intake coordinator resumed.".clone_into(&mut self.toast);
                    } else {
                        coordinator.pause();
                        "Intake coordinator paused (item in flight may finish)."
                            .clone_into(&mut self.toast);
                    }
                } else {
                    "No background intake coordinator for this workspace."
                        .clone_into(&mut self.toast);
                }
            }
            ToolsCommand::CycleConcurrency => {
                if let Some(coordinator) = &self.coordinator {
                    let next = match coordinator.concurrency() {
                        crate::CoordinatorConcurrency::Low => {
                            crate::CoordinatorConcurrency::Balanced
                        }
                        crate::CoordinatorConcurrency::Balanced => {
                            crate::CoordinatorConcurrency::Fast
                        }
                        crate::CoordinatorConcurrency::Fast => {
                            crate::CoordinatorConcurrency::Low
                        }
                    };
                    coordinator.set_concurrency(next);
                    self.toast = format!(
                        "Intake concurrency: {next:?} ({} worker(s)).",
                        next.worker_count()
                    );
                } else {
                    "No background intake coordinator for this workspace."
                        .clone_into(&mut self.toast);
                }
            }
            ToolsCommand::BackupWorkspace => {
                let _ = self.picker_tx.send(PickerRequest::BackupArchive);
            }
            ToolsCommand::RestoreWorkspace => {
                let _ = self.picker_tx.send(PickerRequest::RestoreArchive);
            }
            ToolsCommand::SeedDemo => {
                let _ = self.workspace.seed_office();
                let _ = self.workspace.seed(DemoFixture::HitAndRun);
                let _ = self.workspace.seed(DemoFixture::VehicleStop);
                let _ = self.workspace.auto_select_single_user();
                if self.workspace.acting_user().is_none() {
                    let _ = self.workspace.set_acting_user("A. Defender", "attorney");
                }
                let _ = self.workspace.refresh_court();
                self.search_bar.invalidate();
                "Demo docket & discovery loaded (acting as A. Defender)."
                    .clone_into(&mut self.toast);
            }
        }
    }

    fn handle_search_action(&mut self, action: SearchBarAction) {
        match action {
            SearchBarAction::None => {}
            SearchBarAction::OpenMatter(mid) => {
                self.sweep.close();
                self.matter.open_matter(&mut self.workspace, &mid);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::OpenClient(cid) => {
                self.sweep.close();
                self.matter.open_client_overview(&mut self.workspace, &cid);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::OpenEvidenceCase(cid) => {
                self.sweep.close();
                self.matter.open_evidence_case(&mut self.workspace, cid);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::OpenCaseWithPersonSearch {
                case_id,
                person_name,
            } => {
                self.sweep.close();
                self.matter
                    .open_case_or_linked_matter(&mut self.workspace, case_id);
                self.matter
                    .jump_to_person_search(&self.workspace, &person_name);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::JumpToSource { source_id } => {
                self.sweep.close();
                self.matter.jump_to_source(&self.workspace, &source_id);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::JumpToPassage {
                content_id,
                source_name,
                query,
            } => {
                self.sweep.close();
                self.matter
                    .jump_to_passage(&self.workspace, &content_id, &source_name, &query);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::JumpToCasePerson { display_name } => {
                self.sweep.close();
                self.matter
                    .jump_to_person_search(&self.workspace, &display_name);
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::JumpToClientSheet => {
                self.sweep.close();
                self.matter.jump_to_client_sheet();
                self.active_screen = TopScreen::Cases;
            }
            SearchBarAction::JumpToAnalysis { subtab } => {
                self.sweep.close();
                self.matter.jump_to_analysis(subtab);
                self.active_screen = TopScreen::Cases;
            }
        }
    }

    fn draw_deadlines_screen(&mut self, ui: &mut Ui<'_>, area: Rect) {
        let gap = ui.px(8);
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let primary = theme::primary_button();

        let rows = vstack(area, gap, &[Length::Px(ui.px(34)), Length::FILL]);
        let bar = hstack(rows[0], gap, &[Length::FILL, Length::Px(ui.px(130))]);
        ui.desktop_label(bar[0], "Deadlines", palette::INK, Align::Left);
        if theme::btn(ui, bar[1], "+ New Deadline", body, primary) && self.require_user_or_prompt()
        {
            self.modals.open_new_deadline(&self.workspace, None);
        }

        let panel = ui.flat_panel(rows[1], palette::PANEL, palette::EDGE, false);
        let items: Vec<office_core::DeadlineRow> = self
            .workspace
            .upcoming_deadlines()
            .map(|u| u.overdue.iter().chain(u.upcoming.iter()).cloned().collect())
            .unwrap_or_default();

        if items.is_empty() {
            ui.desktop_label(
                panel.inset(ui.px(16)),
                "No open deadlines.",
                palette::MUTED,
                Align::Left,
            );
            return;
        }
        let heights = vec![ui.px(32); items.len()];
        let mut satisfy = None;
        let mut open_mid = None;
        ui.scroll_list(&mut self.deadlines_scroll, panel, &heights, |ui, i, r| {
            let dl = &items[i];
            let cols = hstack(
                r.inset(ui.px(4)),
                ui.px(8),
                &[
                    Length::Px(ui.px(96)),
                    Length::Px(ui.px(150)),
                    Length::Px(ui.px(150)),
                    Length::FILL,
                    Length::Px(ui.px(96)),
                    Length::Px(ui.px(70)),
                ],
            );
            let tone = if dl.days_remaining < 0 {
                theme::BadgeTone::Danger
            } else if dl.days_remaining <= 2 {
                theme::BadgeTone::Warn
            } else {
                theme::BadgeTone::Neutral
            };
            theme::status_badge(ui, cols[0], &dl.due_date, tone);
            ui.desktop_label(cols[1], &dl.client, palette::ACCENT, Align::Left);
            if ui.input.take_click(cols[1]) || ui.input.take_click(cols[2]) {
                open_mid = Some(dl.matter_id.clone());
            }
            ui.desktop_label(
                cols[2],
                dl.court_number.as_deref().unwrap_or(&dl.matter),
                palette::INK,
                Align::Left,
            );
            ui.desktop_label(cols[3], &dl.description, palette::INK, Align::Left);
            ui.desktop_label(
                cols[4],
                &theme::pretty_enum(&dl.origin),
                palette::MUTED,
                Align::Left,
            );
            if ui.button(cols[5], "Done") {
                satisfy = Some(dl.id.clone());
            }
        });
        if let Some(id) = satisfy {
            match self.workspace.satisfy_deadline(&id) {
                Ok(()) => "Deadline marked satisfied.".clone_into(&mut self.toast),
                Err(err) => self.toast = err.to_string(),
            }
        } else if let Some(mid) = open_mid {
            self.matter.open_matter(&mut self.workspace, &mid);
            self.active_screen = TopScreen::Cases;
        }
    }
}

const TOOLS_ITEMS: [&str; 16] = [
    "Import Discovery Files...",
    "Import Discovery Folder...",
    "Reference Binder (Local PDFs)...",
    "Follow-ups & Referrals...",
    "Import Charge Template Pack (JSON)...",
    "Setup & Processing...",
    "Background Processing Queue...",
    "Pause/Resume Background Processing",
    "Change Processing Speed",
    "Back Up Workspace...",
    "Restore Workspace...",
    "Load Demo Caseload",
    "New Client",
    "New Matter",
    "New Setting",
    "Switch Acting User",
];

const INTAKE_TOOLS_ITEMS: [&str; 9] = [
    "Import Discovery Files...",
    "Import Discovery Folder...",
    "Reference Binder (Local PDFs)...",
    "Setup & Processing...",
    "Background Processing Queue...",
    "Pause/Resume Background Processing",
    "Change Processing Speed",
    "Back Up Workspace...",
    "Restore Workspace...",
];

impl Screen for GideonDesktop {
    fn title(&self) -> &'static str {
        match self.mode {
            DesktopMode::Unified => "Gideon",
            DesktopMode::IntakeOnly => "Gideon Evidence Intake",
        }
    }

    fn attach(&mut self, waker: Waker) {
        self.matter.attach_waker(waker.clone());
        self.pdf_folder_search.attach_waker(waker.clone());
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    fn on_file_drop(&mut self, path: PathBuf) {
        // Multi-file/folder drop arrives one path per call before the next frame.
        self.dropped.push(path);
    }

    fn animation_interval(&self) -> Option<Duration> {
        if self.matter.is_audio_playing() {
            Some(Duration::from_millis(120))
        } else if self.ocr_compile_running || self.workspace.has_active_intake().unwrap_or(false) {
            Some(Duration::from_millis(400))
        } else {
            None
        }
    }

    fn on_key(&mut self, key: &KeyInput, modifiers: Modifiers) -> bool {
        if modifiers.control && matches!(key, KeyInput::Character('k' | 'K')) {
            if self.modals.is_open() {
                self.modals.close();
            } else {
                self.tools_menu.close();
                let open_case = self.current_open_case_context();
                self.search_bar.toggle_from_shortcut(open_case.as_ref());
            }
            return true;
        }
        if !self.modals.is_open() && !self.search_bar.is_open() && self.sweep.is_active() {
            return self.sweep.handle_key(&mut self.workspace, key, modifiers);
        }
        false
    }

    fn before_frame(&mut self, input: &mut Input, bounds: Rect, ctx: &Context) {
        let had_input = !input.keys().is_empty() || input.press_position().is_some();
        self.lock.tick(had_input);
        if self.lock.is_locked() {
            return;
        }
        let row_h = ctx.scale.px(theme::desktop_theme().row_height);
        self.tools_menu.handle_input(input, bounds, row_h);
        self.modals.handle_input(input, bounds, ctx.scale);
        if !self.modals.is_open() && !self.tools_menu.is_open() {
            self.search_bar.before_frame(input, bounds, ctx.scale);
        }
    }

    fn draw(&mut self, ui: &mut Ui<'_>, ctx: &mut Context) {
        ui.set_smooth_edges(true);
        self.check_dropped();
        self.poll_file_dialogs();
        self.poll_ocr_compile();

        let bounds = ui.painter.bounds();
        let app_brand = match (self.mode, crate::is_dev_runtime()) {
            (DesktopMode::Unified, true) => "Gideon [DEV]",
            (DesktopMode::Unified, false) => "Gideon",
            (DesktopMode::IntakeOnly, true) => "Gideon Evidence Intake [DEV]",
            (DesktopMode::IntakeOnly, false) => "Gideon Evidence Intake",
        };
        if self.lock.draw_if_locked(ui, bounds, app_brand) {
            return;
        }

        let title = match self.workspace.active_case() {
            Some((_, name)) => format!("{app_brand} - {name}"),
            None => app_brand.to_owned(),
        };
        if title != self.last_title {
            self.last_title.clone_from(&title);
            ctx.title = Some(title);
        }

        ui.painter.clear(palette::BG);
        let outer = Insets::uniform(10).scaled(ui.scale).apply(bounds);
        let gap = ui.px(8);
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let neutral = theme::neutral_button();

        let shell = vstack(
            outer,
            gap,
            &[Length::Px(ui.px(38)), Length::FILL, Length::Px(ui.px(20))],
        );
        let (topbar_rect, main_rect, status_rect) = (shell[0], shell[1], shell[2]);

        // --- Compact Top Navigation Bar ---
        let primary = theme::primary_button();
        let topbar = ui.flat_panel(topbar_rect, palette::PANEL, palette::EDGE, false);
        let tcols = hstack(
            topbar,
            ui.px(6),
            &[
                Length::Px(ui.px(if self.mode == DesktopMode::IntakeOnly {
                    210
                } else {
                    340
                })),
                Length::FILL,
                Length::Px(ui.px(124)),
                Length::Px(ui.px(126)),
                Length::Px(ui.px(56)),
                Length::Px(ui.px(64)),
            ],
        );
        if self.mode == DesktopMode::IntakeOnly {
            let screen_idx = match self.active_screen {
                TopScreen::PdfSearch => 1,
                _ => 0,
            };
            if let Some(i) = ui.segmented(
                tcols[0],
                &["Discovery Cases", "PDF Search"],
                screen_idx,
                body,
                neutral,
                2,
            ) {
                self.sweep.close();
                self.search_bar.close();
                ctx.reset_focus = true;
                self.active_screen = if i == 0 {
                    TopScreen::Cases
                } else {
                    TopScreen::PdfSearch
                };
            }
        } else {
            let screen_idx = match self.active_screen {
                TopScreen::Today => 0,
                TopScreen::Cases => 1,
                TopScreen::Deadlines => 2,
                TopScreen::PdfSearch => 3,
            };
            if let Some(i) = ui.segmented(
                tcols[0],
                &["Today", "Cases", "Deadlines", "PDF Search"],
                screen_idx,
                body,
                neutral,
                2,
            ) {
                self.sweep.close();
                self.search_bar.close();
                ctx.reset_focus = true;
                self.active_screen = match i {
                    0 => {
                        let _ = self.workspace.refresh_court();
                        TopScreen::Today
                    }
                    1 => TopScreen::Cases,
                    2 => {
                        let _ = self.workspace.refresh_court();
                        TopScreen::Deadlines
                    }
                    _ => TopScreen::PdfSearch,
                };
            }
        }

        let open_case = self.current_open_case_context();
        self.search_bar.draw_field(ui, tcols[1], open_case.as_ref());

        if theme::btn(ui, tcols[2], "+ Import Media", body, primary) {
            self.search_bar.close();
            self.modals.open_import_media(&self.workspace, None);
        }

        if self.mode == DesktopMode::Unified {
            let user_label = match self.workspace.acting_user() {
                Some(u) => theme::truncate_chars(&u.display_name, 14),
                None => "Acting As".to_owned(),
            };
            if theme::btn(ui, tcols[3], &user_label, body, neutral) {
                self.search_bar.close();
                self.modals.open_switch_user(&self.workspace);
            }
        } else {
            ui.label_styled(
                tcols[3],
                "Standalone Intake",
                mono,
                palette::MUTED,
                Align::Centre,
            );
        }

        if theme::btn(ui, tcols[4], "Lock", body, neutral) {
            self.search_bar.close();
            self.tools_menu.close();
            self.lock.lock_now();
            return;
        }

        if theme::btn(ui, tcols[5], "Tools", body, neutral) {
            self.search_bar.close();
            let items: &[&str] = if self.mode == DesktopMode::IntakeOnly {
                &INTAKE_TOOLS_ITEMS
            } else {
                &TOOLS_ITEMS
            };
            let w = ui.menu_width(items);
            let x = (tcols[5].right() - w).max(bounds.x);
            self.tools_menu.open_at(x, tcols[5].bottom(), w, items);
        }

        // --- Main Active Screen ---
        if self.sweep.is_active() {
            let (pdf_viewer, audio_player) = self.matter.viewers_mut();
            match self
                .sweep
                .draw(ui, main_rect, &mut self.workspace, pdf_viewer, audio_player)
            {
                SweepAction::None | SweepAction::Close => {}
                SweepAction::Toast(msg) => self.toast = msg,
            }
        } else {
            match self.active_screen {
                TopScreen::Today => match self.court.draw(ui, main_rect, &mut self.workspace) {
                    CourtAction::None => {}
                    CourtAction::OpenMatter(mid) => {
                        self.matter.open_matter(&mut self.workspace, &mid);
                        self.active_screen = TopScreen::Cases;
                    }
                    CourtAction::OpenLogOutcome(detail) => {
                        if self.require_user_or_prompt() {
                            self.modals.open_log_outcome(&detail);
                        }
                    }
                    CourtAction::OpenQuickNote {
                        appearance_id,
                        label,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_quick_note(
                                NoteScope::Appearance,
                                appearance_id,
                                label,
                            );
                        }
                    }
                    CourtAction::NewSetting => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_setting(&self.workspace);
                        }
                    }
                    CourtAction::NewClient => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_client();
                        }
                    }
                    CourtAction::SeedDemo => self.run_tools_command(ToolsCommand::SeedDemo),
                    CourtAction::PickLegalState {
                        matter_id,
                        matter_label,
                        kind,
                        current,
                    } => {
                        if self.require_user_or_prompt() {
                            let summary = self
                                .workspace
                                .matter_workspace(&matter_id)
                                .ok()
                                .and_then(|mv| mv.matter.offer_summary);
                            self.modals.open_legal_state_picker(
                                matter_id,
                                matter_label,
                                kind,
                                &current,
                                summary.as_deref(),
                            );
                        }
                    }
                    CourtAction::Toast(msg) => self.toast = msg,
                },
                TopScreen::Cases => match self.matter.draw(ui, main_rect, &mut self.workspace) {
                    MatterAction::None => {}
                    MatterAction::Toast(msg) => self.toast = msg,
                    MatterAction::PickDiscoveryFiles => {
                        let _ = self.picker_tx.send(PickerRequest::DiscoveryFiles);
                    }
                    MatterAction::PickDiscoveryFolder => {
                        let _ = self.picker_tx.send(PickerRequest::DiscoveryFolder);
                    }
                    MatterAction::NewClient => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_client();
                        }
                    }
                    MatterAction::NewMatter => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_matter(&self.workspace);
                        }
                    }
                    MatterAction::NewDeadline(mid) => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_deadline(&self.workspace, Some(&mid));
                        }
                    }
                    MatterAction::AddContact {
                        client_id,
                        client_name,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_add_contact(client_id, client_name);
                        }
                    }
                    MatterAction::ReviseNote { note_id, body } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_revise_note(note_id, body);
                        }
                    }
                    MatterAction::EditField { target, current } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_edit_field(target, current);
                        }
                    }
                    MatterAction::AddAlert(client_id) => {
                        if self.require_user_or_prompt() {
                            self.modals.open_add_alert(client_id);
                        }
                    }
                    MatterAction::CustodyPeriod {
                        matter_id,
                        open_period,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_custody_period(matter_id, open_period);
                        }
                    }
                    MatterAction::PrintSheet(client_id) => {
                        match matter::open_printable_sheet(&self.workspace, &client_id) {
                            Ok(path) => {
                                self.toast = format!(
                                    "Opened the client sheet ({}) - press Ctrl+P to print or save PDF.",
                                    path.display()
                                );
                            }
                            Err(err) => self.toast = err,
                        }
                    }
                    MatterAction::LinkPassage {
                        content_id,
                        preview,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals
                                .open_link_evidence(&self.workspace, content_id, preview);
                        }
                    }
                    MatterAction::NewCharge => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_charge(&self.workspace);
                        }
                    }
                    MatterAction::NewIssue => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_issue();
                        }
                    }
                    MatterAction::NewIssuePrefilled(title_prefill) => {
                        if self.require_user_or_prompt() {
                            self.modals.open_new_issue_prefilled(title_prefill);
                        }
                    }
                    MatterAction::NewPropositionForElement {
                        element_id,
                        element_label,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals
                                .open_new_proposition_for_element(element_id, element_label);
                        }
                    }
                    MatterAction::RecordJudgment(matter_id) => {
                        if self.require_user_or_prompt() {
                            self.modals
                                .open_record_judgment(&self.workspace, &matter_id);
                        }
                    }
                    MatterAction::OpenMatterChecklist {
                        matter_id,
                        matter_label,
                        client_id,
                        has_evidence_case,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_matter_checklist(
                                &mut self.workspace,
                                matter_id,
                                matter_label,
                                client_id,
                                has_evidence_case,
                            );
                        }
                    }
                    MatterAction::OpenCrossChapters {
                        witness_entity_id,
                        witness_name,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_cross_chapters(
                                &self.workspace,
                                witness_entity_id,
                                witness_name,
                            );
                        }
                    }
                    MatterAction::OpenSweep(source_id) => {
                        if self.require_user_or_prompt() {
                            let sid = source_id.or_else(|| {
                                self.workspace
                                    .enrichment_sources()
                                    .ok()
                                    .and_then(|list| list.first().map(|s| s.source_id.clone()))
                            });
                            if let Some(sid) = sid {
                                if let Err(err) = self.sweep.open(&mut self.workspace, &sid) {
                                    self.toast = err;
                                }
                            } else {
                                "No extracted sources available to sweep yet."
                                    .clone_into(&mut self.toast);
                            }
                        }
                    }
                    MatterAction::OpenDeepAnalysis => {
                        if self.workspace.active_case().is_some() {
                            self.modals.open_deep_analysis(&self.workspace);
                        } else {
                            "Link a discovery case before running deep analysis."
                                .clone_into(&mut self.toast);
                        }
                    }
                    MatterAction::PrintHtml(audience) => {
                        match matter::open_printable_html(&self.workspace, audience) {
                            Ok(path) => {
                                self.toast = format!(
                                    "Opened printable brief ({}) - press Ctrl+P to print or save PDF.",
                                    path.display()
                                );
                            }
                            Err(err) => self.toast = err,
                        }
                    }
                    MatterAction::SaveJson(audience) => {
                        let _ = self.picker_tx.send(PickerRequest::SaveJson(audience));
                    }
                    MatterAction::WakeCoordinator => {
                        if let Some(coordinator) = &self.coordinator {
                            coordinator.wake();
                        }
                    }
                    MatterAction::OpenIntakeQueue => {
                        self.modals.open_intake_queue(&self.workspace);
                    }
                    MatterAction::SeedDemo => {
                        self.run_tools_command(ToolsCommand::SeedDemo);
                    }
                    MatterAction::PickLegalState {
                        matter_id,
                        matter_label,
                        kind,
                        current,
                        summary,
                    } => {
                        if self.require_user_or_prompt() {
                            self.modals.open_legal_state_picker(
                                matter_id,
                                matter_label,
                                kind,
                                &current,
                                summary.as_deref(),
                            );
                        }
                    }
                    MatterAction::PickCaseDocument {
                        matter_id,
                        category,
                    } => {
                        let _ = self
                            .picker_tx
                            .send(PickerRequest::CaseDocumentFile { matter_id, category });
                    }
                },
                TopScreen::Deadlines => self.draw_deadlines_screen(ui, main_rect),
                TopScreen::PdfSearch => match self.pdf_folder_search.draw(ui, main_rect) {
                    PdfFolderSearchAction::None => {}
                    PdfFolderSearchAction::PickFolder => {
                        let _ = self.picker_tx.send(PickerRequest::PdfSearchFolder);
                    }
                    PdfFolderSearchAction::OpenExternal(path) => {
                        let _ = theme::open_external(&path);
                        self.toast = format!(
                            "Opened `{}` in an external OS application (outside Gideon).",
                            path.display()
                        );
                    }
                    PdfFolderSearchAction::Toast(msg) => self.toast = msg,
                },
            }
        }

        // --- Status Footer ---
        let db_name = self
            .workspace
            .database()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("in-memory");
        let footer = hstack(status_rect, gap, &[Length::FILL, Length::Px(ui.px(180))]);
        ui.label_styled(footer[0], &self.toast, mono, palette::MUTED, Align::Left);
        ui.label_styled(footer[1], db_name, mono, palette::MUTED, Align::Right);

        // --- Floating Popups & Modals (drawn last) ---
        if !self.modals.is_open() && !self.tools_menu.is_open() {
            let search_action =
                self.search_bar
                    .draw_popover(ui, bounds, &self.workspace, open_case.as_ref());
            self.handle_search_action(search_action);
        }

        if let Some(picked) = self.tools_menu.draw(ui, bounds) {
            if self.mode == DesktopMode::IntakeOnly {
                match picked {
                    0 => self.run_tools_command(ToolsCommand::AddDiscoveryFiles),
                    1 => self.run_tools_command(ToolsCommand::AddDiscoveryFolder),
                    2 => self.run_tools_command(ToolsCommand::ReferenceBinder),
                    3 => self.run_tools_command(ToolsCommand::HardwareSetup),
                    4 => self.run_tools_command(ToolsCommand::IntakeQueue),
                    5 => self.run_tools_command(ToolsCommand::ToggleCoordinator),
                    6 => self.run_tools_command(ToolsCommand::CycleConcurrency),
                    7 => self.run_tools_command(ToolsCommand::BackupWorkspace),
                    _ => self.run_tools_command(ToolsCommand::RestoreWorkspace),
                }
            } else {
                match picked {
                    0 => self.run_tools_command(ToolsCommand::AddDiscoveryFiles),
                    1 => self.run_tools_command(ToolsCommand::AddDiscoveryFolder),
                    2 => self.run_tools_command(ToolsCommand::ReferenceBinder),
                    3 => self.run_tools_command(ToolsCommand::MentionTriage),
                    4 => self.run_tools_command(ToolsCommand::ImportChargePack),
                    5 => self.run_tools_command(ToolsCommand::HardwareSetup),
                    6 => self.run_tools_command(ToolsCommand::IntakeQueue),
                    7 => self.run_tools_command(ToolsCommand::ToggleCoordinator),
                    8 => self.run_tools_command(ToolsCommand::CycleConcurrency),
                    9 => self.run_tools_command(ToolsCommand::BackupWorkspace),
                    10 => self.run_tools_command(ToolsCommand::RestoreWorkspace),
                    11 => self.run_tools_command(ToolsCommand::SeedDemo),
                    12 => self.run_tools_command(ToolsCommand::NewClient),
                    13 => self.run_tools_command(ToolsCommand::NewMatter),
                    14 => self.run_tools_command(ToolsCommand::NewSetting),
                    _ => self.run_tools_command(ToolsCommand::SwitchUser),
                }
            }
        }

        let was_modal_open = self.modals.is_open();
        match self.modals.draw(ui, bounds, &mut self.workspace) {
            ModalAction::None => {}
            ModalAction::Toast(msg) => {
                self.search_bar.invalidate();
                self.toast = msg;
            }
            ModalAction::OpenMatter(mid) => {
                self.matter.open_matter(&mut self.workspace, &mid);
                self.active_screen = TopScreen::Cases;
                self.search_bar.invalidate();
            }
            ModalAction::PickDiscoveryFiles => {
                let _ = self.picker_tx.send(PickerRequest::DiscoveryFiles);
            }
            ModalAction::PickDiscoveryFolder => {
                let _ = self.picker_tx.send(PickerRequest::DiscoveryFolder);
            }
            ModalAction::DiscoveryIngested {
                case_id,
                message,
                queued_jobs,
            } => {
                if queued_jobs > 0
                    && let Some(coordinator) = &self.coordinator
                {
                    coordinator.wake();
                }
                if self.workspace.active_case().map(|(id, _)| id) != Some(&case_id)
                    || self.matter.is_caseload_view()
                {
                    self.matter.open_evidence_case(&mut self.workspace, case_id);
                }
                self.matter.after_discovery_ingested();
                self.search_bar.invalidate();
                self.active_screen = TopScreen::Cases;
                self.toast = message;
            }
            ModalAction::StartOcrCompile => self.start_ocr_compile(),
            ModalAction::RefreshHardware => {
                self.hardware = self.workspace.hardware_status();
                self.modals.sync_hardware_setup(
                    &self.hardware,
                    self.ocr_compile_running,
                    &self.ocr_compile_logs,
                );
                "Hardware status refreshed.".clone_into(&mut self.toast);
            }
            ModalAction::WakeWithToast(msg) => {
                if let Some(coordinator) = &self.coordinator {
                    coordinator.wake();
                }
                self.toast = msg;
            }
            ModalAction::SeedDemo => {
                self.run_tools_command(ToolsCommand::SeedDemo);
            }
            ModalAction::PickReferenceFolder => {
                let _ = self.picker_tx.send(PickerRequest::ReferenceBinderFolder);
            }
            ModalAction::PickChargePackJson => {
                let _ = self.picker_tx.send(PickerRequest::ChargePackJson);
            }
            ModalAction::OpenNewDeadline(matter_id) => {
                if self.require_user_or_prompt() {
                    self.modals
                        .open_new_deadline(&self.workspace, Some(&matter_id));
                }
            }
            ModalAction::OpenAddAlert(client_id) => {
                if self.require_user_or_prompt() {
                    self.modals.open_add_alert(client_id);
                }
            }
            ModalAction::OpenQuickNote {
                scope,
                subject_id,
                subject_label,
                prefill,
            } => {
                if self.require_user_or_prompt() {
                    self.modals.open_quick_note_prefilled(
                        scope,
                        subject_id,
                        subject_label,
                        prefill,
                    );
                }
            }
            ModalAction::OpenNewIssue { title_prefill } => {
                if self.require_user_or_prompt() {
                    self.modals.open_new_issue_prefilled(title_prefill);
                }
            }
        }
        if (was_modal_open && !self.modals.is_open()) || self.search_bar.take_reset_focus() {
            ctx.reset_focus = true;
        }
    }
}

/// Rejects a restore destination unless it is fresh and disjoint from the
/// workspace and vault currently open in this process.
fn check_restore_destination(
    folder: &Path,
    vault: &Path,
    active_data_dir: Option<&Path>,
    active_vault: &Path,
) -> std::result::Result<(), String> {
    if let Some(active_data_dir) = active_data_dir
        && paths_overlap(folder, active_data_dir)
    {
        return Err(
            "choose a fresh folder outside the workspace currently open in Gideon.".to_owned(),
        );
    }
    if paths_overlap(vault, active_vault) {
        return Err(
            "choose a folder whose `gideon-files` vault is not the vault currently in use."
                .to_owned(),
        );
    }
    // Check the vault before its parent folder: a populated vault also makes
    // the folder non-empty, and the vault-specific message is the actionable
    // one. Both are still rejected, so the safety guarantee is unchanged.
    if !directory_is_fresh(vault).map_err(|error| {
        format!("cannot inspect {}: {error}", vault.display())
    })? {
        return Err(format!(
            "{} is not empty; choose a folder with a fresh vault.",
            vault.display()
        ));
    }
    if !directory_is_fresh(folder).map_err(|error| {
        format!("cannot inspect {}: {error}", folder.display())
    })? {
        return Err(format!(
            "{} is not empty; choose a new or empty folder.",
            folder.display()
        ));
    }
    Ok(())
}

/// Whether `path` is absent or an existing empty directory.
fn directory_is_fresh(path: &Path) -> std::io::Result<bool> {
    match std::fs::read_dir(path) {
        Ok(mut entries) => Ok(entries.next().is_none()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

/// Whether two paths are equal or one contains the other, comparing
/// canonicalized components so relative paths and symlinks cannot hide an
/// overlap.
fn paths_overlap(left: &Path, right: &Path) -> bool {
    let left = normalize_path(left);
    let right = normalize_path(right);
    path_starts_with(&left, &right) || path_starts_with(&right, &left)
}

fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if let Some(parent) = path.parent()
        && let Ok(canonical_parent) = std::fs::canonicalize(parent)
        && let Some(name) = path.file_name()
    {
        return canonical_parent.join(name);
    }
    path.to_path_buf()
}

fn path_starts_with(path: &Path, base: &Path) -> bool {
    let mut path = path.components();
    for base_component in base.components() {
        match path.next() {
            Some(component) if components_equal(component.as_os_str(), base_component.as_os_str()) => {}
            _ => return false,
        }
    }
    true
}

fn components_equal(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

fn file_dialog_worker(
    rx: &Receiver<PickerRequest>,
    tx: &Sender<PickerResult>,
    waker_slot: &Arc<Mutex<Option<Waker>>>,
) {
    while let Ok(req) = rx.recv() {
        let result = match req {
            PickerRequest::DiscoveryFiles => rfd::FileDialog::new()
                .set_title("Add Discovery Files")
                .add_filter(
                    "Discovery Media & PDFs",
                    &[
                        "pdf", "wav", "wave", "mp3", "m4a", "flac", "ogg", "opus", "aac", "wma",
                        "mp4", "mov", "mkv", "avi", "webm", "m4v", "ts", "mts", "wmv", "dav",
                        "asf", "bvr", "csv", "xml", "json", "txt",
                    ],
                )
                .pick_files()
                .map(PickerResult::DiscoveryPaths),
            PickerRequest::DiscoveryFolder => rfd::FileDialog::new()
                .set_title("Choose Discovery Folder")
                .pick_folder()
                .map(|folder| PickerResult::DiscoveryPaths(vec![folder])),
            PickerRequest::CaseDocumentFile {
                matter_id,
                category,
            } => rfd::FileDialog::new()
                .set_title("Attach Ordinary Case Document (Privileged by default)")
                .pick_file()
                .map(|path| PickerResult::CaseDocumentFile {
                    matter_id,
                    category,
                    path,
                }),
            PickerRequest::PdfSearchFolder => rfd::FileDialog::new()
                .set_title("Choose PDF Folder to Search")
                .pick_folder()
                .map(PickerResult::PdfSearchFolder),
            PickerRequest::ReferenceBinderFolder => rfd::FileDialog::new()
                .set_title("Choose Local Reference Binder Folder (PDFs)")
                .pick_folder()
                .map(PickerResult::ReferenceBinderFolder),
            PickerRequest::ChargePackJson => rfd::FileDialog::new()
                .set_title("Import Office Charge Template Pack (gideon-charge-pack/v1)")
                .add_filter("JSON Charge Pack", &["json"])
                .pick_file()
                .map(PickerResult::ChargePackJson),
            PickerRequest::SaveJson(audience) => {
                let default_name = match audience {
                    ExportAudience::Disclosable => "case-export-disclosable.json",
                    ExportAudience::WorkFile => "case-export-work-file.json",
                };
                rfd::FileDialog::new()
                    .set_title("Save Source-Linked JSON Export")
                    .add_filter("JSON", &["json"])
                    .set_file_name(default_name)
                    .save_file()
                    .map(|path| PickerResult::SaveJsonPath(audience, path))
            }
            PickerRequest::BackupArchive => rfd::FileDialog::new()
                .set_title("Save Gideon Workspace Backup")
                .add_filter("Gideon Backup", &["zip"])
                .set_file_name("gideon-backup.zip")
                .save_file()
                .map(PickerResult::BackupArchivePath),
            PickerRequest::RestoreArchive => rfd::FileDialog::new()
                .set_title("Choose Gideon Backup to Restore")
                .add_filter("Gideon Backup", &["zip"])
                .pick_file()
                .map(PickerResult::RestoreArchivePath),
            PickerRequest::RestoreDestination(archive) => rfd::FileDialog::new()
                .set_title("Choose a New Folder for the Restored Workspace")
                .pick_folder()
                .map(|folder| PickerResult::RestoreDestination { archive, folder }),
        };
        if let Some(res) = result {
            let _ = tx.send(res);
            if let Ok(slot) = waker_slot.lock()
                && let Some(waker) = slot.as_ref()
            {
                waker.wake();
            }
        }
    }
}

/// The reverse-DNS application id: Wayland `app_id`, X11 `WM_CLASS`, the
/// freedesktop desktop-entry and icon name, and the macOS bundle identifier.
/// `packaging/` and `scripts/` repeat it; change them together.
pub const APP_ID: &str = "io.github.liminalism.Gideon";

/// The window icon `build.rs` derived from `icon/gideon.png` for this target.
///
/// Windows loads icon resource 1 from the executable at the exact sizes it
/// draws; X11 takes raw pixels; Wayland and macOS read the icon from the
/// installed desktop entry or app bundle instead, so there is none to give.
#[allow(clippy::unnecessary_wraps)] // `None` on macOS, `Some` everywhere else.
fn window_icon() -> Option<WindowIcon> {
    #[cfg(target_os = "windows")]
    {
        Some(WindowIcon::WindowsResource(1))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        const EDGE: u32 = 128; // build.rs: X11_WINDOW_ICON
        let rgba = include_bytes!(concat!(env!("OUT_DIR"), "/gideon-window.rgba"));
        Some(WindowIcon::Rgba {
            rgba: rgba.to_vec(),
            width: EDGE,
            height: EDGE,
        })
    }
    #[cfg(not(any(target_os = "windows", all(unix, not(target_os = "macos")))))]
    {
        None
    }
}

/// Starts the unified cross-platform `liminalkit` desktop workspace (`gideon-desktop`).
pub fn run(database: &Path) {
    run_with_mode(database, DesktopMode::Unified);
}

/// Starts the standalone Discovery Companion / Evidence Intake desktop (`gideon-intake`),
/// opening only `evidence.sqlite` with zero `office.sqlite` coupling.
pub fn run_intake_only(database: &Path) {
    run_with_mode(database, DesktopMode::IntakeOnly);
}

fn run_with_mode(database: &Path, mode: DesktopMode) {
    let screen = GideonDesktop::new(database, mode);
    let initial_title = match (mode, crate::is_dev_runtime()) {
        (DesktopMode::Unified, true) => "Gideon [DEV]",
        (DesktopMode::Unified, false) => "Gideon",
        (DesktopMode::IntakeOnly, true) => "Gideon Evidence Intake [DEV]",
        (DesktopMode::IntakeOnly, false) => "Gideon Evidence Intake",
    };
    let mut config = WindowConfig::new(initial_title, 1280.0, 820.0).corner_resize();
    // Names the window to Wayland and X11 so the taskbar groups it with the
    // desktop entry `scripts/install_linux.sh` installs under the same id.
    config.app_id = Some(APP_ID.to_owned());
    if let Some(icon) = window_icon() {
        config = config.icon(icon);
    }
    let app = App::new(screen, theme::desktop_fonts()).theme(theme::desktop_theme());
    if let Err(error) = app.run(config) {
        eprintln!("Gideon Desktop error: {error}");
    }
}

#[cfg(test)]
mod restore_destination_tests {
    use super::check_restore_destination;
    use std::fs;
    use std::path::Path;

    fn check(
        folder: &Path,
        active_data_dir: Option<&Path>,
        active_vault: &Path,
    ) -> Result<(), String> {
        check_restore_destination(
            folder,
            &folder.join("gideon-files"),
            active_data_dir,
            active_vault,
        )
    }

    #[test]
    fn accepts_missing_and_empty_destinations() {
        let root = tempfile::tempdir().expect("temp dir");
        let active_vault = root.path().join("active-vault");

        let missing = root.path().join("missing");
        assert!(check(&missing, None, &active_vault).is_ok());

        let empty = root.path().join("empty");
        fs::create_dir(&empty).expect("create destination");
        assert!(check(&empty, None, &active_vault).is_ok());
    }

    #[test]
    fn rejects_preexisting_files_cleanup_could_delete() {
        let root = tempfile::tempdir().expect("temp dir");
        let destination = root.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let office = destination.join("office.sqlite");
        fs::write(&office, b"keep me").expect("write office database");
        let active_vault = root.path().join("active-vault");

        let error = check(&destination, None, &active_vault).expect_err("must refuse");
        assert!(error.contains("not empty"), "{error}");
        assert_eq!(fs::read(&office).expect("read office database"), b"keep me");
    }

    #[test]
    fn rejects_nonempty_vault() {
        let root = tempfile::tempdir().expect("temp dir");
        let destination = root.path().join("destination");
        let vault = destination.join("gideon-files");
        fs::create_dir_all(&vault).expect("create vault");
        fs::write(vault.join("kept"), b"keep me").expect("write vault file");
        let active_vault = root.path().join("active-vault");

        let error = check(&destination, None, &active_vault).expect_err("must refuse");
        assert!(error.contains("vault"), "{error}");
        assert!(vault.join("kept").exists());
    }

    #[test]
    fn rejects_overlap_with_active_workspace_and_vault() {
        let root = tempfile::tempdir().expect("temp dir");
        let active_data = root.path().join("active");
        fs::create_dir_all(&active_data).expect("create active workspace");
        let other_vault = root.path().join("other-vault");

        assert!(check(&active_data, Some(&active_data), &other_vault).is_err());
        assert!(check(root.path(), Some(&active_data), &other_vault).is_err());
        assert!(
            check(&active_data.join("child"), Some(&active_data), &other_vault).is_err()
        );

        let destination = root.path().join("destination");
        let active_vault = destination.join("gideon-files");
        assert!(check(&destination, None, &active_vault).is_err());
    }
}
