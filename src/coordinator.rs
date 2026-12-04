//! Background process coordinator for durable adapter jobs and bulk intake batches.
//!
//! One worker drains the persistent `intake_batch_items` queue and the
//! `intake_jobs` adapter queue. Batch items are claimed one at a time, so a
//! pause, a cancel, or a crash only interrupts the item in flight; committed
//! work is never repeated. Pause and concurrency are shared atomics, so a
//! frontend can change them without waiting for the worker.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use evidence_adapter_protocol::{AdapterEvent, AdapterJobRequest, AdapterResultManifest};

use crate::{
    BrokerSupervisor, CaseId, Error, IntakeJob, IntakeProfiles, Result, Store,
    default_broker_endpoint, default_data_dir,
};

/// Requested CPU parallelism for bulk discovery intake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinatorConcurrency {
    /// One item at a time, for a low-power laptop.
    Low,
    /// Half of the available cores, clamped to 1..=4.
    Balanced,
    /// All but one core, clamped to 1..=8.
    Fast,
}

impl CoordinatorConcurrency {
    /// Resolves this level to a concrete worker budget on this machine.
    #[must_use]
    pub fn worker_count(self) -> usize {
        let cores = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(4);
        match self {
            Self::Low => 1,
            Self::Balanced => (cores / 2).clamp(1, 4),
            Self::Fast => cores.saturating_sub(1).clamp(1, 8),
        }
    }

    /// Stable index stored in the shared atomic.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Low => 0,
            Self::Balanced => 1,
            Self::Fast => 2,
        }
    }

    /// Rebuilds a level from [`Self::index`], defaulting to `Balanced`.
    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        match index {
            0 => Self::Low,
            2 => Self::Fast,
            _ => Self::Balanced,
        }
    }
}

enum CoordinatorCommand {
    Wake,
    Shutdown,
    Pause,
    Resume,
    CancelBatch(String),
    RetryFailed(String),
}

#[derive(Default)]
struct SharedState {
    paused: AtomicBool,
    concurrency: AtomicUsize,
}

/// Cloneable signal handle for one database's local queue worker.
#[derive(Clone)]
pub struct IntakeCoordinator {
    sender: Sender<CoordinatorCommand>,
    shared: Arc<SharedState>,
}

impl std::fmt::Debug for IntakeCoordinator {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IntakeCoordinator")
            .field("paused", &self.is_paused())
            .field("concurrency", &self.concurrency())
            .finish()
    }
}

impl IntakeCoordinator {
    /// Recover stale states and start the coordinator worker.
    pub fn start(database: impl AsRef<Path>) -> Result<Self> {
        let database = database.as_ref().to_path_buf();
        let data_dir = database
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(default_data_dir, Path::to_path_buf);
        let mut store = Store::open(&database)?;
        store.recover_interrupted_intake_jobs()?;
        store.recover_interrupted_batch_items()?;
        drop(store);

        let shared = Arc::new(SharedState::default());
        shared
            .concurrency
            .store(CoordinatorConcurrency::Balanced.index(), Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("gideon-coordinator".to_owned())
            .spawn(move || {
                let Ok(mut store) = Store::open(&database) else {
                    return;
                };
                let mut broker = BrokerSupervisor::new(data_dir, default_broker_endpoint());
                loop {
                    if !worker_shared.paused.load(Ordering::SeqCst) {
                        let budget = CoordinatorConcurrency::from_index(
                            worker_shared.concurrency.load(Ordering::SeqCst),
                        )
                        .worker_count();
                        for _ in 0..budget {
                            if worker_shared.paused.load(Ordering::SeqCst) {
                                break;
                            }
                            match drain_one_batch_item(&mut store) {
                                Ok(true) => {}
                                Ok(false) => break,
                                Err(error) => eprintln!("intake coordinator batch: {error}"),
                            }
                        }
                        if let Err(error) = drain_queue(&mut store, &mut broker, &worker_shared) {
                            eprintln!("intake coordinator: {error}");
                        }
                    }
                    match receiver.recv_timeout(Duration::from_secs(2)) {
                        Ok(CoordinatorCommand::Wake | CoordinatorCommand::Resume) => {}
                        Ok(CoordinatorCommand::Pause) => {}
                        Ok(CoordinatorCommand::CancelBatch(batch_id)) => {
                            if let Err(error) = store.cancel_intake_batch(&batch_id) {
                                eprintln!("intake coordinator cancel: {error}");
                            }
                        }
                        Ok(CoordinatorCommand::RetryFailed(batch_id)) => {
                            if let Err(error) = store.retry_failed_batch_items(&batch_id) {
                                eprintln!("intake coordinator retry: {error}");
                            }
                        }
                        Ok(CoordinatorCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                            broker.stop();
                            return;
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                }
            })
            .map_err(Error::Io)?;
        Ok(Self { sender, shared })
    }

    /// Wake the worker after one or more jobs are queued.
    pub fn wake(&self) {
        let _ = self.sender.send(CoordinatorCommand::Wake);
    }

    /// Stop claiming new work; the item in flight may still finish.
    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::SeqCst);
        let _ = self.sender.send(CoordinatorCommand::Pause);
    }

    /// Resume claiming work.
    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::SeqCst);
        let _ = self.sender.send(CoordinatorCommand::Resume);
    }

    /// Whether the worker is currently paused.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::SeqCst)
    }

    /// Changes the requested CPU parallelism.
    pub fn set_concurrency(&self, concurrency: CoordinatorConcurrency) {
        self.shared
            .concurrency
            .store(concurrency.index(), Ordering::SeqCst);
        let _ = self.sender.send(CoordinatorCommand::Wake);
    }

    /// Current requested CPU parallelism.
    #[must_use]
    pub fn concurrency(&self) -> CoordinatorConcurrency {
        CoordinatorConcurrency::from_index(self.shared.concurrency.load(Ordering::SeqCst))
    }

    /// Cancels one batch and its still-pending items.
    pub fn cancel_batch(&self, batch_id: &str) {
        let _ = self
            .sender
            .send(CoordinatorCommand::CancelBatch(batch_id.to_owned()));
    }

    /// Requeues the failed items of one batch.
    pub fn retry_failed(&self, batch_id: &str) {
        let _ = self
            .sender
            .send(CoordinatorCommand::RetryFailed(batch_id.to_owned()));
    }

    /// Ask the coordinator thread and any supervised broker to shut down cleanly.
    pub fn shutdown(&self) {
        let _ = self.sender.send(CoordinatorCommand::Shutdown);
    }
}

/// Processes at most one claimed batch item; returns whether one was claimed.
fn drain_one_batch_item(store: &mut Store) -> Result<bool> {
    let Some(item) = store.claim_next_intake_batch_item()? else {
        return Ok(false);
    };
    let file = crate::intake_drop::ScannedDropFile {
        path: item.original_path.clone(),
        logical_name: item.logical_name.clone(),
        modality: crate::intake_drop::DropModality::from_db_str(&item.modality),
        byte_length: item.byte_length,
    };
    let profiles = IntakeProfiles::default();
    let vault_root = crate::storage_vault::default_vault_root();
    match crate::intake_drop::ingest_one_file(
        store,
        &CaseId(item.case_id.clone()),
        &item.production_id,
        &file,
        &profiles,
        &vault_root,
    ) {
        Ok(report) => {
            let state = if report.queued_job_id.is_some() {
                "queued_adapter"
            } else if report.extracted_passages > 0 {
                "indexed"
            } else {
                "cataloged_only"
            };
            let pages = report
                .source_id
                .as_deref()
                .and_then(|source_id| {
                    store
                        .document_pages(&CaseId(item.case_id.clone()), source_id)
                        .ok()
                })
                .map(|pages| u32::try_from(pages.len()).unwrap_or(u32::MAX));
            store.complete_intake_batch_item(
                &item.id,
                state,
                report.source_id.as_deref(),
                None,
                None,
                pages,
            )?;
        }
        Err(error) => {
            store.fail_intake_batch_item(&item.id, &error.to_string())?;
        }
    }
    Ok(true)
}

fn drain_queue(
    store: &mut Store,
    broker: &mut BrokerSupervisor,
    shared: &SharedState,
) -> Result<()> {
    while !shared.paused.load(Ordering::SeqCst) {
        let Some(job) = store.claim_next_intake_job()? else {
            break;
        };
        if let Err(error) = execute_job(store, broker, &job) {
            let log = job.artifact_dir.join("adapter.log");
            if log.is_file() {
                let _ = store.register_intake_artifact(&job.id, "log", &log, None);
            }
            let _ = store.fail_intake_job(&job.id, &error.to_string());
        }
    }
    Ok(())
}

fn execute_job(store: &mut Store, broker: &mut BrokerSupervisor, job: &IntakeJob) -> Result<()> {
    let parsed_request: AdapterJobRequest = serde_json::from_str(&job.request_json)?;
    // Start the packaged local inference broker on demand only when the job
    // profile actually invokes a broker-backed model. Zero-model passes such
    // as multi-camera audio FFT sync and CPU OCR run with no broker process.
    if parsed_request.profile.requires_broker()
        && let Err(error) = broker.ensure_running()
    {
        return Err(Error::InvalidIntake(format!(
            "could not start local inference broker for job `{}`: {error}",
            job.id
        )));
    }
    std::fs::create_dir_all(&job.artifact_dir)?;
    let request_path = job.artifact_dir.join("request.json");
    write_atomic(&request_path, job.request_json.as_bytes())?;
    let log_path = job.artifact_dir.join("adapter.log");
    let log = File::create(&log_path)?;
    let executable = adapter_executable(&job.modality)?;
    let mut child = Command::new(&executable)
        .arg("job")
        .arg("--request")
        .arg(&request_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(|error| {
            Error::InvalidIntake(format!(
                "could not start {} for job `{}`: {error}",
                executable.display(),
                job.id
            ))
        })?;
    let stdout = child.stdout.take().ok_or_else(|| {
        Error::InvalidIntake(format!(
            "adapter stdout was unavailable for job `{}`",
            job.id
        ))
    })?;
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        let event: AdapterEvent = match serde_json::from_str(&line) {
            Ok(event) => event,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::InvalidIntake(format!(
                    "adapter emitted malformed progress JSON: {error}"
                )));
            }
        };
        if event.job_id != job.id {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::InvalidIntake(format!(
                "adapter progress named job `{}`, expected `{}`",
                event.job_id, job.id
            )));
        }
        if let Err(error) = store.update_intake_progress(&event) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    let status = child.wait()?;
    store.register_intake_artifact(&job.id, "log", &log_path, None)?;
    if !status.success() {
        let diagnostic = std::fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("adapter exited without a diagnostic")
            .to_owned();
        return Err(Error::InvalidIntake(format!(
            "adapter exited with {status}: {diagnostic}"
        )));
    }
    let result_path = job.artifact_dir.join("result.json");
    let manifest: AdapterResultManifest = serde_json::from_slice(&std::fs::read(&result_path)?)?;
    store.mark_intake_importing(&job.id)?;
    store.commit_intake_result(&job.id, &manifest)?;
    if matches!(
        parsed_request.profile,
        evidence_adapter_protocol::AdapterProfile::Document { .. }
            | evidence_adapter_protocol::AdapterProfile::DocumentCpuOcr { .. }
    ) {
        mark_ocr_complete(store, &parsed_request)?;
    }
    Ok(())
}

/// Marks the pending pages of an OCR'd source as completed after import.
fn mark_ocr_complete(store: &mut Store, request: &AdapterJobRequest) -> Result<()> {
    let case_id = CaseId(request.case_id.clone());
    let pages = store.document_pages(&case_id, &request.source_id)?;
    for mut page in pages {
        if page.extraction_state == "pending" {
            page.extraction_state = "ocr_complete".to_owned();
            page.extraction_method = Some("ocr".to_owned());
            page.processed_at = None;
            store.upsert_document_page(&case_id, &page)?;
        }
    }
    Ok(())
}

fn adapter_executable(modality: &str) -> Result<PathBuf> {
    let (environment, filename) = match modality {
        "document" => ("EVIDENCE_DOCUMENT_ADAPTER", "evidence-document"),
        "audio" => ("EVIDENCE_AUDIO_ADAPTER", "evidence-audio"),
        "video" => ("EVIDENCE_VIDEO_ADAPTER", "evidence-video"),
        other => {
            return Err(Error::InvalidIntake(format!(
                "unknown intake modality `{other}`"
            )));
        }
    };
    if let Some(path) = std::env::var_os(environment).map(PathBuf::from) {
        return Ok(path);
    }
    let directory = std::env::current_exe()?
        .parent()
        .ok_or_else(|| Error::InvalidIntake("application executable has no directory".to_owned()))?
        .to_path_buf();
    Ok(directory.join(if cfg!(windows) {
        format!("{filename}.exe")
    } else {
        filename.to_owned()
    }))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrency_levels_map_to_bounded_worker_counts() {
        assert_eq!(CoordinatorConcurrency::Low.worker_count(), 1);
        let balanced = CoordinatorConcurrency::Balanced.worker_count();
        assert!((1..=4).contains(&balanced));
        let fast = CoordinatorConcurrency::Fast.worker_count();
        assert!((1..=8).contains(&fast));
        for level in [
            CoordinatorConcurrency::Low,
            CoordinatorConcurrency::Balanced,
            CoordinatorConcurrency::Fast,
        ] {
            assert_eq!(CoordinatorConcurrency::from_index(level.index()), level);
        }
    }
}
