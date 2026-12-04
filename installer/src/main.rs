//! Gideon Windows per-user installer built with `liminalkit`.
//!
//! Installs Gideon to `%LOCALAPPDATA%\Programs\Gideon` (no UAC), initializes
//! case databases in `%LOCALAPPDATA%\Gideon` (preserving any existing data),
//! detects an NVIDIA GPU via `nvidia-smi` when the NVIDIA `TensorRT` OCR pack is
//! bundled, downloads the `TensorRT` runtime for that GPU from NVIDIA when the
//! payload pins it instead of carrying it (see `gideon_installer::tensorrt_fetch`),
//! compiles & caches the `TensorRT` engines via `evidence-trt-broker doctor`,
//! creates Desktop/Start Menu shortcuts, and registers the safe uninstaller.

#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gideon::gui::liminal::theme::{self, BadgeTone, MONO_FONT, UI_FONT, palette};
use gideon::{
    AcousticRuntimeLock, CaptionRuntimeLock, DiarizationRuntimeLock, NvidiaGpuInfo, RuntimeLayout,
    SpeechRuntimeLock, TensorRtRuntimeLock, VisualRuntimeLock, ensure_databases_initialized,
    probe_nvidia_gpu, run_acoustic_doctor, run_caption_doctor, run_diarization_doctor,
    run_ocr_doctor, run_speech_doctor, run_visual_doctor,
};
use gideon_installer::speech_fetch;
use gideon_installer::tensorrt_fetch::{self, FetchProgress};
use gideon_installer::{INSTALL_MARKER, is_safe_install_root};
use liminalkit::prelude::*;
use liminalkit::text::TextStyle;
use liminalkit::windowing::{Waker, WindowConfig, WindowIcon};

const PAYLOAD_7Z: &[u8] = include_bytes!(env!("GIDEON_PAYLOAD_PATH"));
const UNINSTALLER_EXE: &[u8] = include_bytes!(env!("GIDEON_UNINSTALLER_PATH"));
const SHORTCUT_ICON: &[u8] = include_bytes!(env!("GIDEON_ICON_ICO"));
const EXPECTED_VERSION: &str = env!("EXPECTED_GIDEON_VERSION");
const FLAVOR: &str = env!("GIDEON_INSTALLER_FLAVOR");
const TRT_LOCK_JSON: &str = include_str!(env!("GIDEON_TRT_LOCK_PATH"));
const SPEECH_LOCK_JSON: &str = include_str!(env!("GIDEON_SPEECH_LOCK_PATH"));
const VISUAL_LOCK_JSON: &str = include_str!(env!("GIDEON_VISUAL_LOCK_PATH"));
const DIARIZATION_LOCK_JSON: &str = include_str!(env!("GIDEON_DIARIZATION_LOCK_PATH"));
const ACOUSTIC_LOCK_JSON: &str = include_str!(env!("GIDEON_ACOUSTIC_LOCK_PATH"));
const CAPTION_LOCK_JSON: &str = include_str!(env!("GIDEON_CAPTION_LOCK_PATH"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Installing,
    Complete,
    Failed,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
struct InstallRequest {
    install_path: PathBuf,
    data_path: PathBuf,
    desktop_shortcut: bool,
    start_menu_shortcut: bool,
    compile_trt: bool,
    /// Fetch the `TensorRT` runtime from NVIDIA when the payload pins one.
    download_trt: bool,
    /// Fetch the pinned speech weights when the payload carries `speech-runtime-lock.json`.
    download_speech: bool,
    /// Fetch the pinned visual finder weights when the payload carries `visual-runtime-lock.json`.
    download_visual: bool,
    /// Fetch the pinned speaker diarization weights when the payload carries `diarization-runtime-lock.json`.
    download_diarization: bool,
    /// Fetch the pinned acoustic event weights when the payload carries `acoustic-runtime-lock.json`.
    download_acoustic: bool,
    /// Fetch the pinned VLM scene caption weights when the payload carries `caption-runtime-lock.json`.
    download_caption: bool,
    register_uninstaller: bool,
}

/// What speech or visual model setup this installer will do on this PC.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelDownloadPlan {
    /// Model weights are bundled directly inside the installer.
    Bundled,
    /// Model weights are downloaded once during Setup against a SHA-256 lock.
    Download {
        /// Approximate download size in MB.
        megabytes: u64,
    },
}

fn embedded_speech_lock() -> Option<SpeechRuntimeLock> {
    let json = SPEECH_LOCK_JSON.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return None;
    }
    serde_json::from_str::<SpeechRuntimeLock>(json)
        .ok()
        .filter(|lock| lock.validate().is_ok())
}

fn embedded_visual_lock() -> Option<VisualRuntimeLock> {
    let json = VISUAL_LOCK_JSON.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return None;
    }
    serde_json::from_str::<VisualRuntimeLock>(json)
        .ok()
        .filter(|lock| lock.validate().is_ok())
}

fn embedded_diarization_lock() -> Option<DiarizationRuntimeLock> {
    let json = DIARIZATION_LOCK_JSON.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return None;
    }
    serde_json::from_str::<DiarizationRuntimeLock>(json)
        .ok()
        .filter(|lock| lock.validate().is_ok())
}

fn embedded_acoustic_lock() -> Option<AcousticRuntimeLock> {
    let json = ACOUSTIC_LOCK_JSON.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return None;
    }
    serde_json::from_str::<AcousticRuntimeLock>(json)
        .ok()
        .filter(|lock| lock.validate().is_ok())
}

fn embedded_caption_lock() -> Option<CaptionRuntimeLock> {
    let json = CAPTION_LOCK_JSON.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return None;
    }
    serde_json::from_str::<CaptionRuntimeLock>(json)
        .ok()
        .filter(|lock| lock.validate().is_ok())
}

fn plan_model_download(lock: Option<&SpeechRuntimeLock>) -> ModelDownloadPlan {
    match lock {
        Some(lock) => ModelDownloadPlan::Download {
            megabytes: (lock.total_bytes() / (1024 * 1024)).max(1),
        },
        None => ModelDownloadPlan::Bundled,
    }
}

/// Fetches the pinned `parakeet-tdt-0.6b-v3` speech weights, verifies every
/// SHA-256, and adds them to the speech pack's checksummed manifest.
fn download_speech_weights(
    install_path: &Path,
    lock: &SpeechRuntimeLock,
    send_step: &dyn Fn(&str, f32),
    send_progress: &dyn Fn(&str, f32, f32),
    send_log: &dyn Fn(String),
) -> Result<(), String> {
    let megabytes = (lock.total_bytes() / (1024 * 1024)).max(1);
    send_step(
        &format!(
            "Preparing speech model `{}` (~{megabytes} MB)...",
            lock.model_id
        ),
        0.63,
    );
    send_log(format!(
        "Fetching native CPU speech model `{}` ({}, {}); verified by SHA-256.",
        lock.model_id, lock.license, lock.license_url
    ));
    #[cfg(windows)]
    {
        let source = speech_fetch::HttpFileSource::new();
        let mut on_progress = report_download("Speech transcription", 0.63, 0.68, send_progress);
        let mut on_log = |line: String| send_log(line);
        speech_fetch::fetch_speech_weights(
            &source,
            lock,
            install_path,
            &mut on_progress,
            &mut on_log,
        )?;
        speech_fetch::record_fetched_speech_files(install_path, lock)?;
        send_log("Speech model downloaded, verified, and added to the speech pack.".to_owned());
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (
            install_path,
            send_progress,
            speech_fetch::fetch_speech_weights,
        );
        Err("downloading speech weights is supported on Windows only".to_owned())
    }
}

/// Fetches the pinned `siglip2-base-patch16-384` visual finder weights, verifies
/// every SHA-256, and adds them to the visual pack's checksummed manifest.
fn download_visual_weights(
    install_path: &Path,
    lock: &VisualRuntimeLock,
    send_step: &dyn Fn(&str, f32),
    send_progress: &dyn Fn(&str, f32, f32),
    send_log: &dyn Fn(String),
) -> Result<(), String> {
    let megabytes = (lock.total_bytes() / (1024 * 1024)).max(1);
    send_step(
        &format!(
            "Preparing visual search model `{}` (~{megabytes} MB)...",
            lock.model_id
        ),
        0.69,
    );
    send_log(format!(
        "Fetching native CPU visual finder model `{}` ({}, {}); verified by SHA-256.",
        lock.model_id, lock.license, lock.license_url
    ));
    #[cfg(windows)]
    {
        let source = speech_fetch::HttpFileSource::new();
        let mut on_progress = report_download("Visual search", 0.69, 0.73, send_progress);
        let mut on_log = |line: String| send_log(line);
        speech_fetch::fetch_speech_weights(
            &source,
            lock,
            install_path,
            &mut on_progress,
            &mut on_log,
        )?;
        speech_fetch::record_fetched_speech_files(install_path, lock)?;
        send_log("Visual search model downloaded, verified, and added to the pack.".to_owned());
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (
            install_path,
            send_progress,
            speech_fetch::fetch_speech_weights,
        );
        Err("downloading visual search weights is supported on Windows only".to_owned())
    }
}

/// Fetches the pinned `speaker-turns` diarization weights, verifies every
/// SHA-256, and adds them to the diarization pack's checksummed manifest.
fn download_diarization_weights(
    install_path: &Path,
    lock: &DiarizationRuntimeLock,
    send_step: &dyn Fn(&str, f32),
    send_progress: &dyn Fn(&str, f32, f32),
    send_log: &dyn Fn(String),
) -> Result<(), String> {
    let megabytes = (lock.total_bytes() / (1024 * 1024)).max(1);
    send_step(
        &format!(
            "Preparing speaker diarization model `{}` (~{megabytes} MB)...",
            lock.model_id
        ),
        0.75,
    );
    send_log(format!(
        "Fetching native CPU speaker diarization model `{}` ({}, {}); verified by SHA-256.",
        lock.model_id, lock.license, lock.license_url
    ));
    #[cfg(windows)]
    {
        let source = speech_fetch::HttpFileSource::new();
        let mut on_progress = report_download("Speaker diarization", 0.75, 0.78, send_progress);
        let mut on_log = |line: String| send_log(line);
        speech_fetch::fetch_speech_weights(
            &source,
            lock,
            install_path,
            &mut on_progress,
            &mut on_log,
        )?;
        speech_fetch::record_fetched_speech_files(install_path, lock)?;
        send_log(
            "Speaker diarization model downloaded, verified, and added to the pack.".to_owned(),
        );
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (
            install_path,
            send_progress,
            speech_fetch::fetch_speech_weights,
        );
        Err("downloading speaker diarization weights is supported on Windows only".to_owned())
    }
}

/// Fetches the pinned `acoustic-events` ONNX weights, verifies every SHA-256,
/// and adds them to the acoustic pack's checksummed manifest.
fn download_acoustic_weights(
    install_path: &Path,
    lock: &AcousticRuntimeLock,
    send_step: &dyn Fn(&str, f32),
    send_progress: &dyn Fn(&str, f32, f32),
    send_log: &dyn Fn(String),
) -> Result<(), String> {
    let megabytes = (lock.total_bytes() / (1024 * 1024)).max(1);
    send_step(
        &format!(
            "Preparing acoustic event model `{}` (~{megabytes} MB)...",
            lock.model_id
        ),
        0.79,
    );
    send_log(format!(
        "Fetching native CPU acoustic event model `{}` ({}, {}); verified by SHA-256.",
        lock.model_id, lock.license, lock.license_url
    ));
    #[cfg(windows)]
    {
        let source = speech_fetch::HttpFileSource::new();
        let mut on_progress = report_download("Acoustic events", 0.79, 0.81, send_progress);
        let mut on_log = |line: String| send_log(line);
        speech_fetch::fetch_speech_weights(
            &source,
            lock,
            install_path,
            &mut on_progress,
            &mut on_log,
        )?;
        speech_fetch::record_fetched_speech_files(install_path, lock)?;
        send_log("Acoustic event model downloaded, verified, and added to the pack.".to_owned());
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (
            install_path,
            send_progress,
            speech_fetch::fetch_speech_weights,
        );
        Err("downloading acoustic event weights is supported on Windows only".to_owned())
    }
}

/// Fetches the pinned `vlm-scene` GGUF + mmproj weights, verifies every
/// SHA-256, and adds them to the VLM scene caption pack's checksummed manifest.
fn download_caption_weights(
    install_path: &Path,
    lock: &CaptionRuntimeLock,
    send_step: &dyn Fn(&str, f32),
    send_progress: &dyn Fn(&str, f32, f32),
    send_log: &dyn Fn(String),
) -> Result<(), String> {
    let megabytes = (lock.total_bytes() / (1024 * 1024)).max(1);
    send_step(
        &format!(
            "Preparing VLM scene skim model `{}` (~{megabytes} MB)...",
            lock.model_id
        ),
        0.82,
    );
    send_log(format!(
        "Fetching bounded VLM scene caption model `{}` ({}, {}); verified by SHA-256.",
        lock.model_id, lock.license, lock.license_url
    ));
    #[cfg(windows)]
    {
        let source = speech_fetch::HttpFileSource::new();
        let mut on_progress = report_download("VLM scene skim", 0.82, 0.86, send_progress);
        let mut on_log = |line: String| send_log(line);
        speech_fetch::fetch_speech_weights(
            &source,
            lock,
            install_path,
            &mut on_progress,
            &mut on_log,
        )?;
        speech_fetch::record_fetched_speech_files(install_path, lock)?;
        send_log("VLM scene skim model downloaded, verified, and added to the pack.".to_owned());
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (
            install_path,
            send_progress,
            speech_fetch::fetch_speech_weights,
        );
        Err("downloading VLM scene caption weights is supported on Windows only".to_owned())
    }
}

/// What GPU OCR setup this installer can do on this PC, decided at start so the
/// window can say it before anything is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum GpuOcrPlan {
    /// No GPU OCR in this installer (CPU edition).
    Unavailable,
    /// The OCR pack installs in standby: no NVIDIA GPU was found.
    Standby,
    /// The runtime ships inside the installer; only engines need compiling.
    Compile,
    /// The runtime is downloaded from NVIDIA first.
    DownloadAndCompile {
        /// Size on the wire for this PC's GPU.
        megabytes: u64,
    },
    /// GPU OCR cannot be set up here; the reason says why and what to do.
    Blocked(String),
}

/// The `TensorRT` runtime lock embedded at build time, when the payload
/// fetches its runtime from NVIDIA rather than carrying it.
fn embedded_runtime_lock() -> Option<TensorRtRuntimeLock> {
    let json = TRT_LOCK_JSON.trim_start_matches('\u{feff}').trim();
    if json.is_empty() {
        return None;
    }
    serde_json::from_str::<TensorRtRuntimeLock>(json)
        .ok()
        .filter(|lock| lock.validate().is_ok())
}

fn plan_gpu_ocr(gpu: Option<&NvidiaGpuInfo>, lock: Option<&TensorRtRuntimeLock>) -> GpuOcrPlan {
    if !is_nvidia_flavor() {
        return GpuOcrPlan::Unavailable;
    }
    let Some(gpu) = gpu else {
        return GpuOcrPlan::Standby;
    };
    let Some(lock) = lock else {
        return GpuOcrPlan::Compile;
    };
    if !lock.driver_supported(&gpu.driver_version) {
        return GpuOcrPlan::Blocked(format!(
            "NVIDIA driver {} is too old for GPU OCR (needs {} or newer). Update it, then run Setup again.",
            gpu.driver_version, lock.minimum_driver_major
        ));
    }
    let capabilities: Vec<String> = gpu.compute_capability.iter().cloned().collect();
    match lock.files_for(&capabilities) {
        Ok(files) => GpuOcrPlan::DownloadAndCompile {
            megabytes: files.iter().map(|file| file.compressed_size).sum::<u64>() / (1024 * 1024),
        },
        Err(reason) => GpuOcrPlan::Blocked(format!("GPU OCR cannot be set up: {reason}.")),
    }
}

/// Fetches the pinned `TensorRT` runtime this GPU needs from NVIDIA, verifies
/// every file, and adds them to the OCR pack's checksummed manifest.
fn download_tensorrt_runtime(
    install_path: &Path,
    lock: &TensorRtRuntimeLock,
    gpu: &NvidiaGpuInfo,
    send_step: &dyn Fn(&str, f32),
    send_progress: &dyn Fn(&str, f32, f32),
    send_log: &dyn Fn(String),
) -> Result<(), String> {
    if !lock.driver_supported(&gpu.driver_version) {
        return Err(format!(
            "NVIDIA driver {} is too old for TensorRT {} (needs {} or newer)",
            gpu.driver_version, lock.tensorrt_version, lock.minimum_driver_major
        ));
    }
    let capabilities: Vec<String> = gpu.compute_capability.iter().cloned().collect();
    let files = lock.files_for(&capabilities)?;
    let megabytes = files.iter().map(|file| file.compressed_size).sum::<u64>() / (1024 * 1024);
    send_step(
        &format!(
            "Downloading NVIDIA TensorRT {} (~{megabytes} MB)...",
            lock.tensorrt_version
        ),
        0.79,
    );
    send_log(format!(
        "Fetching the TensorRT runtime for compute capability {} from NVIDIA's package index ({}); NVIDIA's licence: {}",
        capabilities.join(", "),
        lock.source.url,
        lock.license_url
    ));
    #[cfg(windows)]
    {
        let source = tensorrt_fetch::HttpRangeSource::new(&lock.source.url);
        let mut on_progress = report_download("NVIDIA TensorRT", 0.79, 0.85, send_progress);
        let mut on_log = |line: String| send_log(line);
        tensorrt_fetch::fetch_runtime(
            &source,
            lock,
            &files,
            install_path,
            &mut on_progress,
            &mut on_log,
        )?;
        tensorrt_fetch::record_fetched_files(install_path, lock, &files)?;
        send_log("TensorRT runtime downloaded, verified and added to the OCR pack.".to_owned());
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (install_path, send_progress, FetchProgress::clone);
        Err("downloading the TensorRT runtime is supported on Windows only".to_owned())
    }
}

#[cfg(windows)]
fn report_download<'a>(
    module: &'a str,
    start: f32,
    end: f32,
    send_progress: &'a dyn Fn(&str, f32, f32),
) -> impl FnMut(&FetchProgress) + 'a {
    let mut last_update = None;
    move |progress| {
        let now = std::time::Instant::now();
        let state = if !progress.receiving {
            "connecting"
        } else if progress.done_bytes >= progress.total_bytes {
            "checking download"
        } else {
            "receiving"
        };
        if progress.receiving
            && last_update.is_some_and(|(previous_state, time)| {
                previous_state == state && now.duration_since(time) < Duration::from_millis(200)
            })
        {
            return;
        }
        last_update = Some((state, now));
        let fraction =
            (progress.done_bytes as f32 / progress.total_bytes.max(1) as f32).clamp(0.0, 1.0);
        let filename = progress.file.rsplit('/').next().unwrap_or(&progress.file);
        let mib = 1_048_576.0;
        send_progress(
            &format!(
                "{module} ({state}, attempt {})  {:.1} / {:.1} MiB  {filename}",
                progress.attempt,
                progress.done_bytes as f64 / mib,
                progress.total_bytes as f64 / mib,
            ),
            fraction,
            start + (end - start) * fraction,
        );
    }
}

#[derive(Debug)]
enum InstallEvent {
    Step(String, f32),
    Download(String, f32, f32),
    Log(String),
    Done(Result<InstallSummary, String>),
}

#[derive(Debug, Clone)]
struct InstallSummary {
    install_path: PathBuf,
    data_path: PathBuf,
    ocr_note: String,
}

fn default_install_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        gideon_installer::win_utils::default_install_path()
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME")
            .map(|h| {
                PathBuf::from(h)
                    .join(".local")
                    .join("share")
                    .join("gideon-app")
            })
            .unwrap_or_else(|| PathBuf::from("./gideon-install"))
    }
}

fn default_data_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        gideon_installer::win_utils::default_data_path()
    }
    #[cfg(not(target_os = "windows"))]
    {
        gideon::default_data_dir()
    }
}

fn is_nvidia_flavor() -> bool {
    FLAVOR.eq_ignore_ascii_case("nvidia")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--quiet") {
        std::process::exit(run_quiet(&args));
    }

    #[cfg(target_os = "windows")]
    let Some(_single_instance) = gideon_installer::win_utils::try_single_instance() else {
        eprintln!("Gideon Setup is already running.");
        std::process::exit(0);
    };

    let screen = InstallerScreen::new();
    let title = format!("Gideon Setup ({EXPECTED_VERSION})");
    let mut config = WindowConfig::new(&title, 620.0, 644.0);
    #[cfg(target_os = "windows")]
    {
        config = config.icon(WindowIcon::WindowsResource(1));
    }
    let app = App::new(screen, theme::desktop_fonts()).theme(theme::desktop_theme());
    if let Err(error) = app.run(config) {
        eprintln!("Gideon Setup error: {error}");
        std::process::exit(1);
    }
}

fn run_quiet(args: &[String]) -> i32 {
    let install_path =
        option_value(args, "--install-dir").map_or_else(default_install_path, PathBuf::from);
    let data_path = option_value(args, "--data-dir").map_or_else(default_data_path, PathBuf::from);
    let no_shortcuts = args.iter().any(|arg| arg == "--no-shortcuts");
    let skip_trt = args.iter().any(|arg| arg == "--skip-trt-compile");
    let request = InstallRequest {
        install_path,
        data_path,
        desktop_shortcut: !no_shortcuts,
        start_menu_shortcut: !no_shortcuts,
        compile_trt: is_nvidia_flavor() && !skip_trt,
        download_trt: is_nvidia_flavor() && !args.iter().any(|arg| arg == "--skip-trt-download"),
        download_speech: !args.iter().any(|arg| arg == "--skip-speech-download"),
        download_visual: !args.iter().any(|arg| arg == "--skip-visual-download"),
        download_diarization: !args.iter().any(|arg| arg == "--skip-diarization-download"),
        download_acoustic: !args.iter().any(|arg| arg == "--skip-acoustic-download"),
        download_caption: !args.iter().any(|arg| arg == "--skip-caption-download"),
        register_uninstaller: !args.iter().any(|arg| arg == "--no-register"),
    };
    let (tx, rx) = mpsc::channel();
    let result = install_impl(&request, &tx, &|| {});
    for event in rx.try_iter() {
        match event {
            InstallEvent::Step(label, _) | InstallEvent::Log(label) => println!("{label}"),
            InstallEvent::Download(..) | InstallEvent::Done(_) => {}
        }
    }
    match result {
        Ok(summary) => {
            println!(
                "Installed Gideon {} to {} (case data: {}). {}",
                EXPECTED_VERSION,
                summary.install_path.display(),
                summary.data_path.display(),
                summary.ocr_note
            );
            0
        }
        Err(error) => {
            eprintln!("Install failed: {error}");
            1
        }
    }
}

fn option_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].clone())
}

#[allow(clippy::struct_excessive_bools)]
struct InstallerScreen {
    phase: Phase,
    install_field: TextFieldState,
    data_path: PathBuf,
    gpu: Option<NvidiaGpuInfo>,
    gpu_plan: GpuOcrPlan,
    speech_plan: ModelDownloadPlan,
    visual_plan: ModelDownloadPlan,
    diarization_plan: ModelDownloadPlan,
    acoustic_plan: ModelDownloadPlan,
    caption_plan: ModelDownloadPlan,
    desktop_shortcut: bool,
    start_menu_shortcut: bool,
    download_speech: bool,
    download_visual: bool,
    download_diarization: bool,
    download_acoustic: bool,
    download_caption: bool,
    compile_trt: bool,
    step_text: String,
    progress: f32,
    module_progress: Option<(String, f32)>,
    logs: Vec<String>,
    advanced_open: bool,
    adv_scroll: ScrollState,
    summary: Option<InstallSummary>,
    event_rx: Option<Receiver<InstallEvent>>,
    picker_tx: Sender<()>,
    picker_rx: Receiver<PathBuf>,
    waker_slot: Arc<Mutex<Option<Waker>>>,
}

impl InstallerScreen {
    fn new() -> Self {
        let gpu = probe_nvidia_gpu();
        let gpu_plan = plan_gpu_ocr(gpu.as_ref(), embedded_runtime_lock().as_ref());
        let speech_plan = plan_model_download(embedded_speech_lock().as_ref());
        let visual_plan = plan_model_download(embedded_visual_lock().as_ref());
        let diarization_plan = plan_model_download(embedded_diarization_lock().as_ref());
        let acoustic_plan = plan_model_download(embedded_acoustic_lock().as_ref());
        let caption_plan = plan_model_download(embedded_caption_lock().as_ref());
        let download_speech = matches!(speech_plan, ModelDownloadPlan::Download { .. });
        let download_visual = matches!(visual_plan, ModelDownloadPlan::Download { .. });
        let download_diarization = matches!(diarization_plan, ModelDownloadPlan::Download { .. });
        let download_acoustic = matches!(acoustic_plan, ModelDownloadPlan::Download { .. });
        let download_caption = matches!(caption_plan, ModelDownloadPlan::Download { .. });
        let compile_trt = matches!(
            gpu_plan,
            GpuOcrPlan::Compile | GpuOcrPlan::DownloadAndCompile { .. }
        );
        let install_default = default_install_path();
        let data_path = default_data_path();
        let (picker_tx, picker_worker_rx) = mpsc::channel::<()>();
        let (picker_worker_tx, picker_rx) = mpsc::channel::<PathBuf>();
        let waker_slot: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let worker_waker = Arc::clone(&waker_slot);

        let _ = std::thread::Builder::new()
            .name("gideon-installer-picker".to_owned())
            .spawn(move || {
                while picker_worker_rx.recv().is_ok() {
                    if let Some(folder) = rfd::FileDialog::new()
                        .set_title("Choose Gideon Install Folder")
                        .pick_folder()
                    {
                        let _ = picker_worker_tx.send(folder);
                        if let Ok(slot) = worker_waker.lock()
                            && let Some(waker) = slot.as_ref()
                        {
                            waker.wake();
                        }
                    }
                }
            });

        Self {
            phase: Phase::Ready,
            install_field: TextFieldState::with_text(install_default.display().to_string()),
            data_path,
            gpu,
            gpu_plan,
            speech_plan,
            visual_plan,
            diarization_plan,
            acoustic_plan,
            caption_plan,
            desktop_shortcut: true,
            start_menu_shortcut: true,
            download_speech,
            download_visual,
            download_diarization,
            download_acoustic,
            download_caption,
            compile_trt,
            step_text: "Ready to install Gideon.".to_owned(),
            progress: 0.0,
            module_progress: None,
            logs: Vec::new(),
            advanced_open: false,
            adv_scroll: ScrollState::default(),
            summary: None,
            event_rx: None,
            picker_tx,
            picker_rx,
            waker_slot,
        }
    }

    fn poll_background(&mut self) {
        while let Ok(folder) = self.picker_rx.try_recv() {
            if matches!(self.phase, Phase::Ready | Phase::Failed) {
                self.install_field.set_text(folder.display().to_string());
            }
        }
        let mut finished = None;
        if let Some(rx) = &self.event_rx {
            loop {
                match rx.try_recv() {
                    Ok(InstallEvent::Step(text, pct)) => {
                        self.step_text = text;
                        self.progress = self.progress.max(pct);
                        self.module_progress = None;
                    }
                    Ok(InstallEvent::Download(label, fraction, pct)) => {
                        self.module_progress = Some((label, fraction));
                        self.progress = self.progress.max(pct);
                    }
                    Ok(InstallEvent::Log(line)) => {
                        self.logs.push(line);
                        if self.logs.len() > 300 {
                            let overflow = self.logs.len() - 300;
                            self.logs.drain(0..overflow);
                        }
                    }
                    Ok(InstallEvent::Done(result)) => {
                        finished = Some(result);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished = Some(Err(
                            "The installation worker stopped unexpectedly.".to_owned()
                        ));
                        break;
                    }
                }
            }
        }
        if let Some(result) = finished {
            self.event_rx = None;
            self.module_progress = None;
            match result {
                Ok(summary) => {
                    self.phase = Phase::Complete;
                    self.progress = 1.0;
                    self.step_text = format!("Gideon {EXPECTED_VERSION} is ready.");
                    self.logs.push(summary.ocr_note.clone());
                    self.summary = Some(summary);
                }
                Err(error) => {
                    self.phase = Phase::Failed;
                    self.step_text = format!("Install failed: {error}");
                    self.logs.push(format!("ERROR: {error}"));
                }
            }
        }
    }

    fn start_install(&mut self) {
        if self.phase == Phase::Installing {
            return;
        }
        let install_path = PathBuf::from(self.install_field.text().trim());
        let request = InstallRequest {
            install_path,
            data_path: self.data_path.clone(),
            desktop_shortcut: self.desktop_shortcut,
            start_menu_shortcut: self.start_menu_shortcut,
            compile_trt: self.compile_trt && is_nvidia_flavor() && self.gpu.is_some(),
            download_trt: self.compile_trt
                && matches!(self.gpu_plan, GpuOcrPlan::DownloadAndCompile { .. }),
            download_speech: self.download_speech,
            download_visual: self.download_visual,
            download_diarization: self.download_diarization,
            download_acoustic: self.download_acoustic,
            download_caption: self.download_caption,
            register_uninstaller: true,
        };
        self.phase = Phase::Installing;
        self.progress = 0.02;
        self.module_progress = None;
        "Starting installation...".clone_into(&mut self.step_text);
        self.logs.clear();
        self.summary = None;

        let (tx, rx) = mpsc::channel();
        self.event_rx = Some(rx);
        let waker_slot = Arc::clone(&self.waker_slot);
        let wake = move || {
            if let Ok(slot) = waker_slot.lock()
                && let Some(waker) = slot.as_ref()
            {
                waker.wake();
            }
        };
        let _ = std::thread::Builder::new()
            .name("gideon-installer-worker".to_owned())
            .spawn(move || {
                let result = install_impl(&request, &tx, &wake);
                let _ = tx.send(InstallEvent::Done(result));
                wake();
            });
    }

    /// Whether the single top-level media checkbox is on: every pack that
    /// needs a download has been opted into.
    fn media_enabled(&self) -> bool {
        let plans = [
            (self.download_speech, &self.speech_plan),
            (self.download_visual, &self.visual_plan),
            (self.download_diarization, &self.diarization_plan),
            (self.download_acoustic, &self.acoustic_plan),
            (self.download_caption, &self.caption_plan),
        ];
        for (enabled, plan) in plans {
            if matches!(plan, ModelDownloadPlan::Download { .. }) && !enabled {
                return false;
            }
        }
        true
    }

    /// Applies the single top-level media checkbox to every downloadable pack.
    fn set_media(&mut self, enabled: bool) {
        if matches!(self.speech_plan, ModelDownloadPlan::Download { .. }) {
            self.download_speech = enabled;
        }
        if matches!(self.visual_plan, ModelDownloadPlan::Download { .. }) {
            self.download_visual = enabled;
        }
        if matches!(self.diarization_plan, ModelDownloadPlan::Download { .. }) {
            self.download_diarization = enabled;
        }
        if matches!(self.acoustic_plan, ModelDownloadPlan::Download { .. }) {
            self.download_acoustic = enabled;
        }
        if matches!(self.caption_plan, ModelDownloadPlan::Download { .. }) {
            self.download_caption = enabled;
        }
    }

    fn launch_installed(&self) {
        let Some(summary) = &self.summary else {
            return;
        };
        let exe = summary.install_path.join("bin").join(if cfg!(windows) {
            "gideon-desktop.exe"
        } else {
            "gideon-desktop"
        });
        let _ = Command::new(exe).current_dir(&summary.data_path).spawn();
    }
}

impl Screen for InstallerScreen {
    fn title(&self) -> &'static str {
        "Gideon Setup"
    }

    fn attach(&mut self, waker: Waker) {
        if let Ok(mut slot) = self.waker_slot.lock() {
            *slot = Some(waker);
        }
    }

    fn animation_interval(&self) -> Option<Duration> {
        (self.phase == Phase::Installing).then_some(Duration::from_millis(200))
    }

    fn draw(&mut self, ui: &mut Ui<'_>, ctx: &mut Context) {
        ui.set_smooth_edges(true);
        self.poll_background();

        ui.painter.clear(palette::BG);
        let bounds = ui.painter.bounds();
        let outer = Insets::uniform(16).scaled(ui.scale).apply(bounds);
        let gap = ui.px(8);
        let heading = ui.text_style(TextStyle::new(UI_FONT, 18.0));
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let small = ui.text_style(TextStyle::new(UI_FONT, 12.0));
        let primary = theme::primary_button();
        let neutral = theme::neutral_button();
        let editable = matches!(self.phase, Phase::Ready | Phase::Failed);

        let rows = vstack(
            outer,
            gap,
            &[
                Length::Px(ui.px(26)), // 0 Welcome title
                Length::Px(ui.px(18)), // 1 Subtitle
                Length::Px(ui.px(22)), // 2 Trust banner
                Length::Px(ui.px(62)), // 3 Standard installation
                Length::Px(ui.px(50)), // 4 Optional media processing
                Length::Px(ui.px(50)), // 5 Optional NVIDIA acceleration
                Length::Px(ui.px(22)), // 6 Advanced drawer header
                Length::FILL,          // 7 Advanced drawer body
                Length::Px(ui.px(18)), // 8 Step label
                Length::Px(ui.px(12)), // 9 Progress bar
                Length::Px(ui.px(12)), // 10 Module label
                Length::Px(ui.px(8)),  // 11 Module bar
                Length::Px(ui.px(34)), // 12 Action bar
            ],
        );

        // Welcome header
        ui.label_styled(
            rows[0],
            "Welcome to Gideon",
            heading,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            rows[1],
            "Local case and evidence management",
            body,
            palette::MUTED,
            Align::Left,
        );
        let trust = ui.flat_panel(rows[2], palette::OK_FILL, palette::OK_EDGE, false);
        ui.label_styled(
            trust.inset(ui.px(4)),
            "Your files and case information remain on your computer.",
            small,
            palette::OK_TEXT,
            Align::Left,
        );

        // Tier 1: standard installation, always included.
        let standard_card = ui.flat_panel(rows[3], palette::PANEL, palette::EDGE, false);
        let standard_lines = vstack(
            standard_card.inset(ui.px(8)),
            ui.px(2),
            &[
                Length::Px(ui.px(18)),
                Length::Px(ui.px(16)),
                Length::Px(ui.px(16)),
            ],
        );
        ui.label_styled(
            standard_lines[0],
            "1.  Standard installation (always included)",
            body,
            palette::INK,
            Align::Left,
        );
        ui.label_styled(
            standard_lines[1],
            "Case management, court calendar, embedded PDF viewer, document search,",
            small,
            palette::MUTED,
            Align::Left,
        );
        ui.label_styled(
            standard_lines[2],
            "and built-in CPU OCR. No graphics card required.",
            small,
            palette::MUTED,
            Align::Left,
        );

        // Tier 2: optional media processing, one clean checkbox.
        let mut media = self.media_enabled();
        let media_before = media;
        let media_card = ui.flat_panel(rows[4], palette::PANEL, palette::EDGE, false);
        let media_lines = vstack(
            media_card.inset(ui.px(8)),
            ui.px(2),
            &[Length::Px(ui.px(18)), Length::Px(ui.px(16))],
        );
        draw_choice(
            ui,
            media_lines[0],
            &mut media,
            "2.  Optional media processing",
            editable,
            body,
        );
        if media != media_before {
            self.set_media(media);
        }
        ui.label_styled(
            media_lines[1],
            "Offline audio transcription, speaker separation, and video indexing.",
            small,
            palette::MUTED,
            Align::Left,
        );

        // Tier 3: optional NVIDIA GPU acceleration, only when relevant.
        if is_nvidia_flavor() {
            let gpu_card = ui.flat_panel(rows[5], palette::PANEL, palette::EDGE, false);
            let gpu_lines = vstack(
                gpu_card.inset(ui.px(8)),
                ui.px(2),
                &[Length::Px(ui.px(18)), Length::Px(ui.px(16))],
            );
            if matches!(
                self.gpu_plan,
                GpuOcrPlan::Compile | GpuOcrPlan::DownloadAndCompile { .. }
            ) {
                draw_choice(
                    ui,
                    gpu_lines[0],
                    &mut self.compile_trt,
                    "3.  Optional NVIDIA GPU acceleration",
                    editable,
                    body,
                );
                ui.label_styled(
                    gpu_lines[1],
                    "Faster OCR on supported NVIDIA hardware.",
                    small,
                    palette::MUTED,
                    Align::Left,
                );
            } else {
                let note = match &self.gpu_plan {
                    GpuOcrPlan::Standby => {
                        "Activates when an NVIDIA GPU and driver are present."
                    }
                    GpuOcrPlan::Blocked(reason) => reason.as_str(),
                    _ => "Not available in this edition.",
                };
                ui.label_styled(
                    gpu_lines[0],
                    "3.  NVIDIA GPU acceleration",
                    body,
                    palette::MUTED,
                    Align::Left,
                );
                ui.label_styled(
                    gpu_lines[1],
                    &theme::truncate_chars(note, 84),
                    small,
                    palette::MUTED,
                    Align::Left,
                );
            }
        }

        // Advanced settings drawer: every technical knob lives in here, and it
        // starts collapsed so a standard install is just three clean choices.
        let advanced_header = ui.flat_panel(rows[6], palette::PANEL, palette::EDGE, false);
        if ui.input.take_click(advanced_header) {
            self.advanced_open = !self.advanced_open;
        }
        let caret = if self.advanced_open { "[-]" } else { "[+]" };
        ui.label_styled(
            advanced_header.inset(ui.px(4)),
            &format!("{caret}  Advanced settings & diagnostics"),
            small,
            palette::MUTED,
            Align::Left,
        );
        if self.advanced_open {
            self.draw_advanced(ui, rows[7], editable);
        } else {
            let hint = vstack(
                rows[7],
                ui.px(6),
                &[
                    Length::Px(ui.px(18)),
                    Length::Px(ui.px(16)),
                    Length::Px(ui.px(16)),
                    Length::Px(ui.px(16)),
                ],
            );
            ui.label_styled(
                hint[0],
                "A standard install needs no choices:",
                small,
                palette::INK,
                Align::Left,
            );
            ui.label_styled(
                hint[1],
                "- Installed for this Windows user, with no administrator prompt.",
                small,
                palette::MUTED,
                Align::Left,
            );
            ui.label_styled(
                hint[2],
                "- Existing cases, databases, and your files are preserved.",
                small,
                palette::MUTED,
                Align::Left,
            );
            ui.label_styled(
                hint[3],
                "- Change any detail under Advanced settings before installing.",
                small,
                palette::MUTED,
                Align::Left,
            );
        }

        // Step label + progress bar
        let step_color = if self.phase == Phase::Failed {
            palette::DANGER_TEXT
        } else if self.phase == Phase::Complete {
            palette::OK_TEXT
        } else {
            palette::INK
        };
        ui.label(rows[8], &self.step_text, step_color, Align::Left);

        let bar = ui.flat_panel(rows[9], palette::PANEL, palette::EDGE, false);
        let fill_w = ((bar.w as f32) * self.progress.clamp(0.0, 1.0)).round() as i32;
        if fill_w > 0 {
            let fill_color = if self.phase == Phase::Failed {
                palette::DANGER_TEXT
            } else if self.phase == Phase::Complete {
                palette::OK_TEXT
            } else {
                palette::ACCENT
            };
            ui.painter.fill_rect(
                Rect::new(bar.x, bar.y, fill_w.min(bar.w), bar.h),
                fill_color,
            );
        }

        if let Some((label, fraction)) = &self.module_progress {
            ui.label(rows[10], label, palette::INK, Align::Left);
            let module_bar = ui.flat_panel(rows[11], palette::PANEL, palette::EDGE, false);
            let width = (module_bar.w as f32 * fraction).round() as i32;
            if width > 0 {
                ui.painter.fill_rect(
                    Rect::new(module_bar.x, module_bar.y, width, module_bar.h),
                    palette::ACCENT,
                );
            }
        }

        // Action bar
        let btns = hstack(
            rows[12],
            gap,
            &[Length::FILL, Length::Px(ui.px(110)), Length::Px(ui.px(150))],
        );
        match self.phase {
            Phase::Ready => {
                if theme::btn(ui, btns[1], "Cancel", body, neutral) {
                    ctx.exit = true;
                }
                if theme::btn(ui, btns[2], "Install Gideon", body, primary) {
                    self.start_install();
                }
            }
            Phase::Installing => {
                ui.label(btns[2], "Installing...", palette::MUTED, Align::Right);
            }
            Phase::Complete => {
                if theme::btn(ui, btns[1], "Close", body, neutral) {
                    ctx.exit = true;
                }
                if theme::btn(ui, btns[2], "Launch Gideon", body, primary) {
                    self.launch_installed();
                    ctx.exit = true;
                }
            }
            Phase::Failed => {
                if theme::btn(ui, btns[1], "Close", body, neutral) {
                    ctx.exit = true;
                }
                if theme::btn(ui, btns[2], "Retry Install", body, primary) {
                    self.start_install();
                }
            }
        }
    }
}

impl InstallerScreen {
    /// The collapsible drawer body: install paths, hardware, shortcuts, each
    /// model pack, and the diagnostics log, all in one scrollable list.
    fn draw_advanced(&mut self, ui: &mut Ui<'_>, area: Rect, editable: bool) {
        let body = ui.text_style(TextStyle::new(UI_FONT, 13.0));
        let small = ui.text_style(TextStyle::new(UI_FONT, 12.0));
        let mono = ui.text_style(TextStyle::new(MONO_FONT, 11.0));
        let neutral = theme::neutral_button();

        let mut rows = vec![
            AdvRow::InstallLabel,
            AdvRow::InstallPath,
            AdvRow::DataPath,
            AdvRow::Hardware,
            AdvRow::DesktopShortcut,
            AdvRow::StartMenuShortcut,
        ];
        if is_nvidia_flavor() {
            rows.push(AdvRow::GpuToggle);
            rows.push(AdvRow::GpuNote);
        }
        rows.extend([
            AdvRow::Speech,
            AdvRow::Visual,
            AdvRow::Diarization,
            AdvRow::Acoustic,
            AdvRow::Caption,
            AdvRow::LogHeader,
        ]);
        if self.logs.is_empty() {
            rows.push(AdvRow::LogEmpty);
        } else {
            rows.extend((0..self.logs.len()).map(AdvRow::LogLine));
        }

        let heights: Vec<i32> = rows.iter().map(|row| ui.px(row.height())).collect();
        let mut scroll = std::mem::take(&mut self.adv_scroll);
        ui.scroll_list(&mut scroll, area, &heights, |ui, i, rect| {
            self.draw_advanced_row(ui, rows[i], rect, editable, body, small, mono, neutral);
        });
        self.adv_scroll = scroll;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_advanced_row(
        &mut self,
        ui: &mut Ui<'_>,
        row: AdvRow,
        area: Rect,
        editable: bool,
        body: TextStyle,
        small: TextStyle,
        mono: TextStyle,
        neutral: ButtonStyle,
    ) {
        match row {
            AdvRow::InstallLabel => ui.label(
                area,
                "Program folder (per-user, no administrator prompt required):",
                palette::MUTED,
                Align::Left,
            ),
            AdvRow::InstallPath => {
                let cols = hstack(area, ui.px(8), &[Length::FILL, Length::Px(ui.px(86))]);
                ui.text_field(
                    &mut self.install_field,
                    cols[0],
                    "Install directory",
                    !editable,
                    false,
                );
                if editable && theme::btn(ui, cols[1], "Browse...", body, neutral) {
                    let _ = self.picker_tx.send(());
                }
            }
            AdvRow::DataPath => ui.label_styled(
                area,
                &format!(
                    "Case data: {} (preserved on upgrade and uninstall)",
                    self.data_path.display()
                ),
                mono,
                palette::MUTED,
                Align::Left,
            ),
            AdvRow::Hardware => {
                let cols = hstack(area, ui.px(8), &[Length::Px(ui.px(100)), Length::FILL]);
                if let Some(gpu) = &self.gpu {
                    theme::status_badge(ui, cols[0], "NVIDIA GPU", BadgeTone::Ok);
                    ui.label_styled(
                        cols[1],
                        &format!(
                            "{} ({} MiB VRAM, driver {})",
                            gpu.name, gpu.total_vram_mib, gpu.driver_version
                        ),
                        mono,
                        palette::INK,
                        Align::Left,
                    );
                } else {
                    theme::status_badge(ui, cols[0], "CPU MODE", BadgeTone::Neutral);
                    ui.label_styled(
                        cols[1],
                        "No NVIDIA GPU detected via nvidia-smi",
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                }
            }
            AdvRow::DesktopShortcut => draw_toggle(
                ui,
                area,
                &mut self.desktop_shortcut,
                "Create Desktop shortcut",
                editable,
                body,
            ),
            AdvRow::StartMenuShortcut => draw_toggle(
                ui,
                area,
                &mut self.start_menu_shortcut,
                "Create Start Menu shortcut",
                editable,
                body,
            ),
            AdvRow::GpuToggle => match &self.gpu_plan {
                GpuOcrPlan::Compile => draw_toggle(
                    ui,
                    area,
                    &mut self.compile_trt,
                    "Compile GPU OCR engine now (~5-10 min, one-time per GPU/driver)",
                    editable,
                    body,
                ),
                GpuOcrPlan::DownloadAndCompile { .. } => draw_toggle(
                    ui,
                    area,
                    &mut self.compile_trt,
                    "Set up GPU OCR now (download, then a 5-10 min engine compile)",
                    editable,
                    body,
                ),
                GpuOcrPlan::Standby => ui.label(
                    area,
                    "GPU OCR pack installs in standby until an NVIDIA GPU & driver are present.",
                    palette::MUTED,
                    Align::Left,
                ),
                GpuOcrPlan::Blocked(reason) => ui.label_styled(
                    area,
                    &theme::truncate_chars(reason, 84),
                    mono,
                    palette::DANGER_TEXT,
                    Align::Left,
                ),
                GpuOcrPlan::Unavailable => ui.label(
                    area,
                    "GPU OCR is not included in this edition.",
                    palette::MUTED,
                    Align::Left,
                ),
            },
            AdvRow::GpuNote => {
                if let GpuOcrPlan::DownloadAndCompile { megabytes } = &self.gpu_plan {
                    // TensorRT comes from NVIDIA under NVIDIA's licence, not from us.
                    ui.label_styled(
                        area,
                        &format!("Downloads NVIDIA TensorRT (~{megabytes} MB) from NVIDIA."),
                        mono,
                        palette::MUTED,
                        Align::Left,
                    );
                }
            }
            AdvRow::Speech => match &self.speech_plan {
                ModelDownloadPlan::Download { megabytes } => draw_toggle(
                    ui,
                    area,
                    &mut self.download_speech,
                    &format!("Speech transcription model (~{megabytes} MB, CPU)"),
                    editable,
                    body,
                ),
                ModelDownloadPlan::Bundled => ui.label(
                    area,
                    "Speech transcription model is bundled.",
                    palette::MUTED,
                    Align::Left,
                ),
            },
            AdvRow::Visual => match &self.visual_plan {
                ModelDownloadPlan::Download { megabytes } => draw_toggle(
                    ui,
                    area,
                    &mut self.download_visual,
                    &format!("Visual video search model (~{megabytes} MB, SigLIP 2, CPU)"),
                    editable,
                    body,
                ),
                ModelDownloadPlan::Bundled => ui.label(
                    area,
                    "Visual video search model (SigLIP 2, CPU) is bundled.",
                    palette::MUTED,
                    Align::Left,
                ),
            },
            AdvRow::Diarization => match &self.diarization_plan {
                ModelDownloadPlan::Download { megabytes } => draw_toggle(
                    ui,
                    area,
                    &mut self.download_diarization,
                    &format!("Speaker diarization model (~{megabytes} MB, CPU)"),
                    editable,
                    body,
                ),
                ModelDownloadPlan::Bundled => ui.label(
                    area,
                    "Speaker diarization model (CPU) is bundled.",
                    palette::MUTED,
                    Align::Left,
                ),
            },
            AdvRow::Acoustic => match &self.acoustic_plan {
                ModelDownloadPlan::Download { megabytes } => draw_toggle(
                    ui,
                    area,
                    &mut self.download_acoustic,
                    &format!("Acoustic event tagger (~{megabytes} MB, CPU)"),
                    editable,
                    body,
                ),
                ModelDownloadPlan::Bundled => ui.label(
                    area,
                    "Acoustic event tagger (CPU) is bundled.",
                    palette::MUTED,
                    Align::Left,
                ),
            },
            AdvRow::Caption => match &self.caption_plan {
                ModelDownloadPlan::Download { megabytes } => draw_toggle(
                    ui,
                    area,
                    &mut self.download_caption,
                    &format!("VLM scene skim model (~{megabytes} MB, GPU/CPU)"),
                    editable,
                    body,
                ),
                ModelDownloadPlan::Bundled => ui.label(
                    area,
                    "VLM scene skim model is bundled.",
                    palette::MUTED,
                    Align::Left,
                ),
            },
            AdvRow::LogHeader => ui.label_styled(
                area,
                "Diagnostics log",
                small,
                palette::INK,
                Align::Left,
            ),
            AdvRow::LogEmpty => ui.label(
                area,
                "No diagnostics yet. Messages appear here during installation.",
                palette::MUTED,
                Align::Left,
            ),
            AdvRow::LogLine(index) => ui.label_styled(
                area,
                &theme::truncate_chars(&self.logs[index], 84),
                mono,
                palette::INK,
                Align::Left,
            ),
        }
    }
}

/// One line in the advanced drawer.
#[derive(Debug, Clone, Copy)]
enum AdvRow {
    InstallLabel,
    InstallPath,
    DataPath,
    Hardware,
    DesktopShortcut,
    StartMenuShortcut,
    GpuToggle,
    GpuNote,
    Speech,
    Visual,
    Diarization,
    Acoustic,
    Caption,
    LogHeader,
    LogEmpty,
    LogLine(usize),
}

impl AdvRow {
    /// Unscaled row height in logical pixels.
    const fn height(self) -> i32 {
        match self {
            Self::InstallLabel | Self::DataPath | Self::GpuNote | Self::LogHeader => 18,
            Self::InstallPath => 26,
            Self::Hardware => 20,
            Self::DesktopShortcut
            | Self::StartMenuShortcut
            | Self::GpuToggle
            | Self::Speech
            | Self::Visual
            | Self::Diarization
            | Self::Acoustic
            | Self::Caption => 24,
            Self::LogEmpty => 18,
            Self::LogLine(_) => 16,
        }
    }
}

fn draw_choice(
    ui: &mut Ui<'_>,
    area: Rect,
    checked: &mut bool,
    label: &str,
    enabled: bool,
    style: TextStyle,
) {
    if enabled {
        ui.checkbox(area, checked, label);
    } else {
        let mark = if *checked { "[x]" } else { "[ ]" };
        ui.label_styled(
            area,
            &format!("{mark}  {label}"),
            style,
            palette::MUTED,
            Align::Left,
        );
    }
}

fn draw_toggle(
    ui: &mut Ui<'_>,
    area: Rect,
    checked: &mut bool,
    label: &str,
    enabled: bool,
    style: TextStyle,
) {
    if enabled && ui.input.take_click(area) {
        *checked = !*checked;
    }
    let mark = if *checked { "[x]" } else { "[ ]" };
    let color = if enabled {
        palette::INK
    } else {
        palette::MUTED
    };
    ui.label_styled(area, &format!("{mark}  {label}"), style, color, Align::Left);
}

fn install_impl(
    request: &InstallRequest,
    tx: &Sender<InstallEvent>,
    wake: &dyn Fn(),
) -> Result<InstallSummary, String> {
    if PAYLOAD_7Z.is_empty() || UNINSTALLER_EXE.is_empty() {
        return Err(
            "development installer shell has no embedded payload; build with scripts/build_windows_installer.ps1"
                .to_owned(),
        );
    }

    let send_step = |label: &str, progress: f32| {
        let _ = tx.send(InstallEvent::Step(label.to_owned(), progress));
        wake();
    };
    let send_log = |label: String| {
        let _ = tx.send(InstallEvent::Log(label));
        wake();
    };
    let send_progress = |label: &str, fraction: f32, progress: f32| {
        let _ = tx.send(InstallEvent::Download(label.to_owned(), fraction, progress));
        wake();
    };

    send_step("Validating install location...", 0.04);
    validate_install_path(&request.install_path)?;
    if request.install_path.is_dir()
        && request
            .install_path
            .read_dir()
            .is_ok_and(|mut e| e.next().is_some())
        && !is_safe_install_root(&request.install_path)
    {
        return Err(format!(
            "refusing to overwrite non-Gideon directory {}",
            request.install_path.display()
        ));
    }

    fs::create_dir_all(&request.install_path)
        .map_err(|e| format!("creating {}: {e}", request.install_path.display()))?;

    send_step("Extracting Gideon program files...", 0.12);
    send_log(format!(
        "Extracting embedded archive ({:.1} MiB) into {}",
        PAYLOAD_7Z.len() as f64 / (1024.0 * 1024.0),
        request.install_path.display()
    ));
    extract_payload_archive(&request.install_path)?;

    send_step("Validating extracted binaries...", 0.50);
    let desktop_rel = if cfg!(windows) {
        "bin/gideon-desktop.exe"
    } else {
        "bin/gideon-desktop"
    };
    let cli_rel = if cfg!(windows) {
        "bin/gideon.exe"
    } else {
        "bin/gideon"
    };
    for required in [desktop_rel, cli_rel, "package-manifest.json"] {
        let path = request.install_path.join(required);
        if !path.is_file() {
            return Err(format!(
                "payload archive did not produce {}",
                path.display()
            ));
        }
    }

    let icon_path = request.install_path.join("Gideon.ico");
    fs::write(&icon_path, SHORTCUT_ICON)
        .map_err(|e| format!("writing {}: {e}", icon_path.display()))?;

    send_step("Deploying safe uninstaller...", 0.56);
    let uninstaller_path = request.install_path.join("gideon-uninstaller.exe");
    fs::write(&uninstaller_path, UNINSTALLER_EXE)
        .map_err(|e| format!("writing {}: {e}", uninstaller_path.display()))?;

    fs::write(
        request.install_path.join(INSTALL_MARKER),
        format!("Gideon {EXPECTED_VERSION} ({FLAVOR})\n"),
    )
    .map_err(|e| format!("writing install marker: {e}"))?;

    send_step("Initializing local case databases...", 0.62);
    fs::create_dir_all(&request.data_path)
        .map_err(|e| format!("creating {}: {e}", request.data_path.display()))?;
    let evidence_db = request.data_path.join("evidence.sqlite");
    ensure_databases_initialized(&evidence_db).map_err(|e| {
        format!(
            "initializing databases in {}: {e}",
            request.data_path.display()
        )
    })?;
    send_log(format!(
        "Case databases ready in {} (existing data preserved).",
        request.data_path.display()
    ));

    let layout = RuntimeLayout::discover_from(&request.install_path);
    let gpu = probe_nvidia_gpu();

    // Download & probe the native CPU speech pack (both CPU and NVIDIA editions).
    let mut speech_note = String::new();
    if layout.has_speech_payload() {
        let mut speech_ready = true;
        if let Some(lock) = &layout.speech_runtime_lock {
            if request.download_speech {
                if let Err(error) = download_speech_weights(
                    &request.install_path,
                    lock,
                    &send_step,
                    &send_progress,
                    &send_log,
                ) {
                    send_log(format!("WARNING: Speech model not downloaded: {error}"));
                    speech_note = format!(
                        "Speech transcription deferred ({error}; re-run Setup to download). "
                    );
                    speech_ready = false;
                }
            } else {
                send_log("Skipped downloading speech transcription model as requested.".to_owned());
                "Speech model download skipped (re-run Setup to enable audio transcription). "
                    .clone_into(&mut speech_note);
                speech_ready = false;
            }
        }
        if speech_ready {
            send_step("Verifying native CPU speech engine...", 0.68);
            match run_speech_doctor(&request.install_path, &request.data_path, |line| {
                send_log(line.to_owned());
            }) {
                Ok((model_id, _)) => {
                    speech_note = format!("Speech ready ({model_id}, CPU). ");
                }
                Err(error) => {
                    send_log(format!("WARNING: Speech verification failed: {error}"));
                    speech_note = format!("Speech probe failed ({error}). ");
                }
            }
        }
    }

    // Download & probe the native CPU visual finder pack (both CPU and NVIDIA editions).
    let mut visual_note = String::new();
    if layout.has_visual_payload() {
        let mut visual_ready = true;
        if let Some(lock) = &layout.visual_runtime_lock {
            if request.download_visual {
                if let Err(error) = download_visual_weights(
                    &request.install_path,
                    lock,
                    &send_step,
                    &send_progress,
                    &send_log,
                ) {
                    send_log(format!(
                        "WARNING: Visual search model not downloaded: {error}"
                    ));
                    visual_note =
                        format!("Visual search deferred ({error}; re-run Setup to download). ");
                    visual_ready = false;
                }
            } else {
                send_log("Skipped downloading visual search model as requested.".to_owned());
                "Visual search download skipped (re-run Setup to enable visual video search). "
                    .clone_into(&mut visual_note);
                visual_ready = false;
            }
        }
        if visual_ready {
            send_step("Verifying native CPU visual search engine...", 0.74);
            match run_visual_doctor(&request.install_path, &request.data_path, |line| {
                send_log(line.to_owned());
            }) {
                Ok((model_id, _)) => {
                    visual_note = format!("Visual search ready ({model_id}, CPU). ");
                }
                Err(error) => {
                    send_log(format!(
                        "WARNING: Visual search verification failed: {error}"
                    ));
                    visual_note = format!("Visual search probe failed ({error}). ");
                }
            }
        }
    }

    // Download & probe the native CPU speaker diarization pack (both CPU and NVIDIA editions).
    let mut diarize_note = String::new();
    if layout.has_diarization_payload() {
        let mut diarize_ready = true;
        if let Some(lock) = &layout.diarization_runtime_lock {
            if request.download_diarization {
                if let Err(error) = download_diarization_weights(
                    &request.install_path,
                    lock,
                    &send_step,
                    &send_progress,
                    &send_log,
                ) {
                    send_log(format!(
                        "WARNING: Speaker diarization model not downloaded: {error}"
                    ));
                    diarize_note = format!(
                        "Speaker diarization deferred ({error}; re-run Setup to download). "
                    );
                    diarize_ready = false;
                }
            } else {
                send_log("Skipped downloading speaker diarization model as requested.".to_owned());
                "Speaker diarization download skipped (re-run Setup to enable speaker turns). "
                    .clone_into(&mut diarize_note);
                diarize_ready = false;
            }
        }
        if diarize_ready {
            send_step("Verifying native CPU speaker diarization engine...", 0.78);
            match run_diarization_doctor(&request.install_path, &request.data_path, |line| {
                send_log(line.to_owned());
            }) {
                Ok((model_id, _)) => {
                    diarize_note = format!("Speaker diarization ready ({model_id}, CPU). ");
                }
                Err(error) => {
                    send_log(format!(
                        "WARNING: Speaker diarization verification failed: {error}"
                    ));
                    diarize_note = format!("Speaker diarization probe failed ({error}). ");
                }
            }
        }
    }

    // Download & probe the native CPU acoustic event pack (both CPU and NVIDIA editions).
    let mut acoustic_note = String::new();
    if layout.has_acoustic_payload() {
        let mut acoustic_ready = true;
        if let Some(lock) = &layout.acoustic_runtime_lock {
            if request.download_acoustic {
                if let Err(error) = download_acoustic_weights(
                    &request.install_path,
                    lock,
                    &send_step,
                    &send_progress,
                    &send_log,
                ) {
                    send_log(format!(
                        "WARNING: Acoustic event model not downloaded: {error}"
                    ));
                    acoustic_note =
                        format!("Acoustic events deferred ({error}; re-run Setup to download). ");
                    acoustic_ready = false;
                }
            } else {
                send_log("Skipped downloading acoustic event model as requested.".to_owned());
                "Acoustic events download skipped (re-run Setup to enable audio event tagging). "
                    .clone_into(&mut acoustic_note);
                acoustic_ready = false;
            }
        }
        if acoustic_ready {
            send_step("Verifying native CPU acoustic event engine...", 0.81);
            match run_acoustic_doctor(&request.install_path, &request.data_path, |line| {
                send_log(line.to_owned());
            }) {
                Ok((model_id, _)) => {
                    acoustic_note = format!("Acoustic events ready ({model_id}, CPU). ");
                }
                Err(error) => {
                    send_log(format!(
                        "WARNING: Acoustic event verification failed: {error}"
                    ));
                    acoustic_note = format!("Acoustic events probe failed ({error}). ");
                }
            }
        }
    }

    // Download & probe the bounded VLM scene skim pack (both CPU and NVIDIA editions).
    let mut caption_note = String::new();
    if layout.has_caption_payload() {
        let mut caption_ready = true;
        if let Some(lock) = &layout.caption_runtime_lock {
            if request.download_caption {
                if let Err(error) = download_caption_weights(
                    &request.install_path,
                    lock,
                    &send_step,
                    &send_progress,
                    &send_log,
                ) {
                    send_log(format!(
                        "WARNING: VLM scene skim model not downloaded: {error}"
                    ));
                    caption_note =
                        format!("VLM scene skim deferred ({error}; re-run Setup to download). ");
                    caption_ready = false;
                }
            } else {
                send_log("Skipped downloading VLM scene skim model as requested.".to_owned());
                "VLM scene skim download skipped (re-run Setup to enable scene captions). "
                    .clone_into(&mut caption_note);
                caption_ready = false;
            }
        }
        if caption_ready {
            send_step("Verifying bounded VLM scene skim engine...", 0.87);
            match run_caption_doctor(&request.install_path, &request.data_path, |line| {
                send_log(line.to_owned());
            }) {
                Ok((model_id, _)) => {
                    caption_note = format!("VLM scene skim ready ({model_id}). ");
                }
                Err(error) => {
                    send_log(format!(
                        "WARNING: VLM scene skim verification failed: {error}"
                    ));
                    caption_note = format!("VLM scene skim probe failed ({error}). ");
                }
            }
        }
    }

    // A download-edition payload pins its TensorRT runtime instead of carrying
    // it: fetch it for this GPU before anything is compiled. Without it, GPU
    // OCR waits, and the program says so under Tools -> Setup & Hardware.
    let mut runtime_note = None;
    if layout.has_ocr_payload()
        && let (Some(lock), Some(gpu)) = (&layout.tensorrt_runtime_lock, &gpu)
    {
        if request.download_trt {
            if let Err(error) = download_tensorrt_runtime(
                &request.install_path,
                lock,
                gpu,
                &send_step,
                &send_progress,
                &send_log,
            ) {
                send_log(format!("WARNING: GPU OCR runtime not installed: {error}"));
                runtime_note = Some(format!(
                    "Installed without GPU OCR ({error}). Run Gideon Setup again to retry."
                ));
            }
        } else {
            send_log("Skipped downloading the GPU OCR runtime as requested.".to_owned());
            runtime_note = Some(
                "GPU OCR not set up: its runtime was not downloaded. Run Gideon Setup again to set it up."
                    .to_owned(),
            );
        }
    }
    let ocr_note = if let Some(note) = runtime_note {
        note
    } else if layout.has_ocr_payload() {
        match gpu {
            Some(gpu) if request.compile_trt => {
                send_step(
                    "Compiling TensorRT OCR engines (5-10 min first time)...",
                    0.85,
                );
                send_log(format!(
                    "Detected {} ({} MiB VRAM, driver {}).",
                    gpu.name, gpu.total_vram_mib, gpu.driver_version
                ));
                match run_ocr_doctor(&request.install_path, &request.data_path, |line| {
                    send_log(line.to_owned());
                }) {
                    Ok(record) => format!(
                        "GPU OCR ready on {} (driver {}).",
                        record.gpu_name, record.driver_version
                    ),
                    Err(err) => {
                        send_log(format!(
                            "WARNING: GPU OCR compilation failed ({err}). Continuing in CPU mode; retry later under Tools -> Setup & Hardware."
                        ));
                        format!(
                            "Installed in CPU mode (GPU OCR compile failed: {err}; retry in Tools -> Setup & Hardware)."
                        )
                    }
                }
            }
            Some(gpu) => {
                send_log(format!(
                    "Detected {} — skipped TensorRT compilation as requested. Compile later under Tools -> Setup & Hardware.",
                    gpu.name
                ));
                format!(
                    "GPU OCR deferred on {} — compile later under Tools -> Setup & Hardware.",
                    gpu.name
                )
            }
            None => {
                send_log(
                    "No NVIDIA GPU detected via nvidia-smi; Gideon is ready in CPU mode (native-text PDFs via exprim)."
                        .to_owned(),
                );
                "Installed in CPU mode (no NVIDIA GPU detected).".to_owned()
            }
        }
    } else {
        "Installed CPU Edition (native-text PDFs ready via exprim).".to_owned()
    };

    #[cfg(target_os = "windows")]
    {
        send_step("Creating shortcuts...", 0.92);
        let desktop_exe = request.install_path.join("bin").join("gideon-desktop.exe");
        if request.desktop_shortcut
            && let Some(shortcut) = gideon_installer::win_utils::desktop_shortcut_path()
        {
            gideon_installer::win_utils::create_windows_shortcut(
                &desktop_exe,
                "",
                &shortcut,
                &request.data_path,
                &icon_path,
            )?;
            send_log(format!("Desktop shortcut: {}", shortcut.display()));
        }
        if request.start_menu_shortcut
            && let Some(shortcut) = gideon_installer::win_utils::start_menu_shortcut_path()
        {
            if let Some(folder) = shortcut.parent() {
                fs::create_dir_all(folder)
                    .map_err(|e| format!("creating Start Menu folder: {e}"))?;
            }
            gideon_installer::win_utils::create_windows_shortcut(
                &desktop_exe,
                "",
                &shortcut,
                &request.data_path,
                &icon_path,
            )?;
            send_log(format!("Start Menu shortcut: {}", shortcut.display()));
        }
        if request.register_uninstaller {
            send_step("Registering uninstaller...", 0.97);
            gideon_installer::win_utils::write_uninstall_entry(
                &request.install_path,
                EXPECTED_VERSION,
            );
        }
    }

    send_step("Installation complete.", 1.0);
    Ok(InstallSummary {
        install_path: request.install_path.clone(),
        data_path: request.data_path.clone(),
        ocr_note: format!(
            "{speech_note}{visual_note}{diarize_note}{acoustic_note}{caption_note}{ocr_note}"
        ),
    })
}

fn extract_payload_archive(install_path: &Path) -> Result<(), String> {
    let archive_path = install_path.join(".gideon-payload.7z");
    fs::write(&archive_path, PAYLOAD_7Z)
        .map_err(|e| format!("writing temporary payload {}: {e}", archive_path.display()))?;
    let result = sevenz_rust::decompress_file(&archive_path, install_path)
        .map_err(|e| format!("extracting payload archive: {e}"));
    let _ = fs::remove_file(&archive_path);
    result
}

fn validate_install_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("install path is empty".to_owned());
    }
    if !path.is_absolute() {
        return Err(format!("install path must be absolute: {}", path.display()));
    }
    let parent = path
        .parent()
        .ok_or_else(|| "install path has no parent directory".to_owned())?;
    if parent.exists() {
        let probe = parent.join(format!(".gideon-write-test-{}", std::process::id()));
        fs::create_dir(&probe)
            .map_err(|e| format!("parent directory {} is not writable: {e}", parent.display()))?;
        fs::remove_dir(&probe).map_err(|e| format!("cleaning write probe: {e}"))?;
    } else {
        fs::create_dir_all(parent)
            .map_err(|e| format!("creating parent directory {}: {e}", parent.display()))?;
    }
    Ok(())
}
